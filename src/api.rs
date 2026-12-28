//! Native YouTube Music (Innertube) client: search, library, playlists,
//! albums, artists, home and radio queues. Parsing follows ytmusicapi's
//! renderer shapes but only extracts what the player needs.

use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};

use crate::auth::{Auth, SharedAuth};
use crate::model::{Artist, ItemKind, ListItem, PageData, Playlist, Track};

/// A recent Innertube web client version. YouTube accepts date-like versions;
/// this is the value observed from music.youtube.com.
pub const CLIENT_VERSION: &str = "1.20261208.11.00";
const API_KEY: &str = "AIzaSyC9XL3ZjWddXya6X74dJoCTL-WEYFDNX30";
const BASE: &str = "https://music.youtube.com/youtubei/v1/";

pub struct Api {
    agent: ureq::Agent,
    auth: SharedAuth,
    visitor: Mutex<Option<String>>,
}

/// The endpoints the player response exposes for optional history reporting.
#[derive(Clone, Debug)]
pub struct PlaybackTracking {
    pub playback_url: String,
    pub watchtime_url: String,
    pub flushes: Vec<f64>,
    pub flush_interval: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchFilter {
    Songs,
    Videos,
    Albums,
    Artists,
    Playlists,
}

impl SearchFilter {
    pub fn label(self) -> &'static str {
        match self {
            SearchFilter::Songs => "Songs",
            SearchFilter::Videos => "Videos",
            SearchFilter::Albums => "Albums",
            SearchFilter::Artists => "Artists",
            SearchFilter::Playlists => "Playlists",
        }
    }
    pub fn all() -> &'static [SearchFilter] {
        &[
            SearchFilter::Songs,
            SearchFilter::Albums,
            SearchFilter::Artists,
            SearchFilter::Playlists,
            SearchFilter::Videos,
        ]
    }
    pub fn param(self) -> &'static str {
        match self {
            SearchFilter::Songs => "EgWKAQIIAWoMEA4QChADEAQQCRAF",
            SearchFilter::Videos => "EgWKAQIQAWoMEA4QChADEAQQCRAF",
            SearchFilter::Albums => "EgWKAQIYAWoMEA4QChADEAQQCRAF",
            SearchFilter::Artists => "EgWKAQIgAWoMEA4QChADEAQQCRAF",
            SearchFilter::Playlists => "Eg-KAQwIABAAGAAgACgBMABqChAEEAMQCRAFEAo%3D",
        }
    }
    pub fn kind(self) -> ItemKind {
        match self {
            SearchFilter::Songs => ItemKind::Song,
            SearchFilter::Videos => ItemKind::Video,
            SearchFilter::Albums => ItemKind::Album,
            SearchFilter::Artists => ItemKind::Artist,
            SearchFilter::Playlists => ItemKind::Playlist,
        }
    }
}

impl Api {
    pub fn new(auth: Auth, timeout_secs: u64) -> Self {
        Self::from_shared(Arc::new(RwLock::new(auth)), timeout_secs)
    }

    pub fn from_shared(auth: SharedAuth, timeout_secs: u64) -> Self {
        let timeout = Duration::from_secs(timeout_secs.clamp(3, 60));
        let user_agent = auth
            .read()
            .unwrap_or_else(|err| err.into_inner())
            .user_agent
            .clone();
        let agent = ureq::AgentBuilder::new()
            .timeout(timeout)
            .user_agent(&user_agent)
            .build();
        Self {
            agent,
            auth,
            visitor: Mutex::new(None),
        }
    }

    pub fn auth(&self) -> Auth {
        self.auth
            .read()
            .unwrap_or_else(|err| err.into_inner())
            .clone()
    }

    pub fn is_signed_in(&self) -> bool {
        self.auth().is_signed_in()
    }

    fn context(&self) -> Value {
        let visitor = self.visitor.lock().ok().and_then(|v| v.clone());
        let mut client = json!({
            "clientName": "WEB_REMIX",
            "clientVersion": CLIENT_VERSION,
            "hl": "en",
            "gl": "US",
        });
        if let Some(visitor) = visitor {
            client["visitorData"] = Value::String(visitor);
        }
        json!({ "context": { "client": client, "user": {} } })
    }

    fn call(&self, endpoint: &str, body: Value) -> Result<Value> {
        let response = self.send(endpoint, &body)?;
        if logged_in(&response) == Some(false) && self.is_signed_in() {
            let current = self.auth();
            if let Some(fresh) = current.refresh_from_browser_if_newer() {
                *self.auth.write().unwrap_or_else(|err| err.into_inner()) = fresh;
                return self.send(endpoint, &body);
            }
        }
        Ok(response)
    }

    fn send(&self, endpoint: &str, body: &Value) -> Result<Value> {
        let url = format!("{BASE}{endpoint}?prettyPrint=false&alt=json&key={API_KEY}");
        let mut req = self.agent.post(&url);
        for (key, value) in self.auth().headers() {
            req = req.set(&key, &value);
        }
        let response = match req.send_json(body) {
            Ok(resp) => resp,
            Err(ureq::Error::Status(code, resp)) => {
                let body = resp.into_string().unwrap_or_default();
                bail!("YouTube Music API error {code}: {}", truncate(&body, 200));
            }
            Err(ureq::Error::Transport(err)) => {
                return Err(anyhow!("network error: {err}"));
            }
        };
        let value: Value = response
            .into_json()
            .context("decoding YouTube Music response")?;
        if let Some(visitor) = value
            .get("responseContext")
            .and_then(|c| c.get("visitorData"))
            .and_then(|v| v.as_str())
        {
            if let Ok(mut slot) = self.visitor.lock() {
                if slot.is_none() {
                    *slot = Some(visitor.to_string());
                }
            }
        }
        Ok(value)
    }

    pub fn search(
        &self,
        query: &str,
        filter: Option<SearchFilter>,
        limit: usize,
    ) -> Result<Vec<ListItem>> {
        let mut body = self.context();
        body["query"] = Value::String(query.to_string());
        if let Some(filter) = filter {
            body["params"] = Value::String(filter.param().to_string());
        }
        let response = self.call("search", body)?;
        let mut items = Vec::new();
        if let Some(filter) = filter {
            let hint = filter.kind();
            for mrlir in find_all(&response, "musicResponsiveListItemRenderer") {
                if let Some(item) = parse_mrlir(mrlir, Some(hint)) {
                    items.push(item);
                }
            }
            if filter == SearchFilter::Playlists {
                for two in find_all(&response, "musicTwoRowItemRenderer") {
                    if let Some(item) = parse_two_row(two) {
                        items.push(item);
                    }
                }
            }
        } else {
            for mrlir in find_all(&response, "musicResponsiveListItemRenderer") {
                if let Some(item) = parse_mrlir(mrlir, None) {
                    items.push(item);
                }
            }
            for two in find_all(&response, "musicTwoRowItemRenderer") {
                if let Some(item) = parse_two_row(two) {
                    items.push(item);
                }
            }
        }
        dedupe(&mut items);
        items.truncate(limit);
        Ok(items)
    }

    pub fn library_playlists(&self) -> Result<Vec<Playlist>> {
        if !self.is_signed_in() {
            bail!("not signed in");
        }
        let mut body = self.context();
        body["browseId"] = Value::String("FEmusic_liked_playlists".into());
        let response = self.call("browse", body)?;
        if logged_in(&response) == Some(false) {
            bail!("YouTube Music treated the request as signed out; run `ytm setup` again");
        }
        let mut playlists = Vec::new();
        for item in find_all(&response, "musicTwoRowItemRenderer") {
            if let Some(playlist) = parse_playlist_card(item) {
                playlists.push(playlist);
            }
        }
        dedupe_playlists(&mut playlists);
        Ok(playlists)
    }

    /// The yearly listening Recap (`FEmusic_listening_review`). The page's
    /// header card links to a normal playlist, which we load so the user can
    /// play it like any other list.
    pub fn recap(&self) -> Result<PageData> {
        if !self.is_signed_in() {
            bail!("not signed in");
        }
        let mut body = self.context();
        body["browseId"] = Value::String("FEmusic_listening_review".into());
        let response = self.call("browse", body)?;
        if logged_in(&response) == Some(false) {
            bail!("YouTube Music treated the request as signed out; run `ytm setup` again");
        }
        let Some(playlist_id) = recap_playlist_id(&response) else {
            // The server answers 200 with a message when no Recap exists yet
            // (usually "Update YouTube Music" / "Get the latest version...").
            bail!("No yearly Recap is available for this account yet");
        };
        let mut page = self.playlist(&playlist_id, 500)?;
        if page.title.is_empty() {
            page.title = "Recap".into();
        }
        if page.subtitle.is_empty() {
            page.subtitle = "Your yearly Recap".into();
        }
        Ok(page)
    }

    /// Ask the player endpoint for the reporting URLs of one track. Used only
    /// by the optional history sync, so ordinary playback never pays for it.
    pub fn playback_tracking(&self, video_id: &str) -> Result<PlaybackTracking> {
        let mut body = self.context();
        body["videoId"] = Value::String(video_id.to_string());
        body["playbackContext"] = json!({
            "contentPlaybackContext": { "signatureTimestamp": signature_timestamp() }
        });
        let response = self.call("player", body)?;
        let tracking = response
            .get("playbackTracking")
            .ok_or_else(|| anyhow!("no playback tracking in the player response"))?;
        let playback_url = tracking
            .pointer("/videostatsPlaybackUrl/baseUrl")
            .and_then(Value::as_str)
            .context("playback tracking has no playback URL")?
            .to_string();
        let watchtime_url = tracking
            .pointer("/videostatsWatchtimeUrl/baseUrl")
            .and_then(Value::as_str)
            .context("playback tracking has no watchtime URL")?
            .to_string();
        let flushes = tracking
            .get("videostatsScheduledFlushWalltimeSeconds")
            .and_then(Value::as_array)
            .map(|values| values.iter().filter_map(Value::as_f64).collect())
            .unwrap_or_default();
        let flush_interval = tracking
            .get("videostatsDefaultFlushIntervalSeconds")
            .and_then(Value::as_f64)
            .unwrap_or(40.0);
        Ok(PlaybackTracking {
            playback_url,
            watchtime_url,
            flushes,
            flush_interval,
        })
    }

    pub fn playlist(&self, playlist_id: &str, limit: usize) -> Result<PageData> {
        let id = playlist_id.strip_prefix("VL").unwrap_or(playlist_id);
        let browse_id = format!("VL{id}");
        let mut body = self.context();
        body["browseId"] = Value::String(browse_id);
        let response = self.call("browse", body)?;
        let mut page = parse_collection(&response, ItemKind::Playlist);
        page.context_id = Some(id.to_string());
        let mut token = first_continuation(&response);
        let mut pages = 0;
        while let Some(current) = token.clone() {
            if page.tracks.len() >= limit || pages >= 20 {
                break;
            }
            pages += 1;
            let mut body = self.context();
            body["continuation"] = Value::String(current);
            let Ok(response) = self.call("browse", body) else {
                break;
            };
            let before = page.tracks.len();
            append_tracks(&mut page, &response);
            if page.tracks.len() == before {
                break;
            }
            token = first_continuation(&response);
        }
        let count = page.tracks.len().max(page.items.len());
        if page.subtitle.is_empty() {
            page.subtitle = format!("{count} songs");
        }
        Ok(page)
    }

    pub fn album(&self, album_id: &str) -> Result<PageData> {
        let mut body = self.context();
        body["browseId"] = Value::String(album_id.to_string());
        let response = self.call("browse", body)?;
        let mut page = parse_collection(&response, ItemKind::Album);
        page.context_id = Some(album_id.to_string());
        // Albums occasionally need a continuation for deluxe editions.
        let mut token = first_continuation(&response);
        let mut pages = 0;
        while let Some(current) = token.clone() {
            if pages >= 5 {
                break;
            }
            pages += 1;
            let mut body = self.context();
            body["continuation"] = Value::String(current);
            let Ok(response) = self.call("browse", body) else {
                break;
            };
            let before = page.tracks.len();
            append_tracks(&mut page, &response);
            if page.tracks.len() == before {
                break;
            }
            token = first_continuation(&response);
        }
        Ok(page)
    }

    pub fn artist(&self, channel_id: &str) -> Result<PageData> {
        let mut body = self.context();
        body["browseId"] = Value::String(channel_id.to_string());
        let response = self.call("browse", body)?;
        let (title, subtitle, thumb) = header_info(&response);
        let mut items = Vec::new();
        for mrlir in find_all(&response, "musicResponsiveListItemRenderer") {
            if let Some(item) = parse_mrlir(mrlir, Some(ItemKind::Song)) {
                items.push(item);
            }
        }
        for two in find_all(&response, "musicTwoRowItemRenderer") {
            if let Some(item) = parse_two_row(two) {
                items.push(item);
            }
        }
        dedupe(&mut items);
        let tracks: Vec<Track> = items.iter().filter_map(|i| i.track.clone()).collect();
        Ok(PageData {
            title: if title.is_empty() {
                "Artist".into()
            } else {
                title
            },
            subtitle,
            items,
            tracks,
            context_id: Some(channel_id.to_string()),
            thumbnail_url: thumb,
            ..Default::default()
        })
    }

    pub fn liked_songs(&self) -> Result<PageData> {
        if !self.is_signed_in() {
            bail!("not signed in");
        }
        self.playlist("LM", 1000)
    }

    pub fn home(&self, shelves: u32) -> Result<PageData> {
        let mut body = self.context();
        body["browseId"] = Value::String("FEmusic_home".into());
        let response = self.call("browse", body)?;
        let carousels = find_all(&response, "musicCarouselShelfRenderer");
        let mut items = Vec::new();
        for (idx, carousel) in carousels.iter().enumerate() {
            if idx >= shelves as usize {
                break;
            }
            let section = carousel
                .get("header")
                .map(runs_from_value)
                .unwrap_or_default();
            let contents = carousel
                .get("contents")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            let mut shelf_count = 0;
            for content in contents {
                let parsed = if content.get("musicTwoRowItemRenderer").is_some() {
                    parse_two_row(content.get("musicTwoRowItemRenderer").unwrap())
                } else if content.get("musicResponsiveListItemRenderer").is_some() {
                    parse_mrlir(
                        content.get("musicResponsiveListItemRenderer").unwrap(),
                        None,
                    )
                } else {
                    None
                };
                if let Some(mut item) = parsed {
                    if !section.is_empty() {
                        item.section = Some(section.clone());
                    }
                    items.push(item);
                    shelf_count += 1;
                    if shelf_count >= 20 {
                        break;
                    }
                }
            }
        }
        if items.is_empty() {
            bail!("no home content returned");
        }
        Ok(PageData {
            title: "Browse".into(),
            subtitle: "Made for you".into(),
            items,
            ..Default::default()
        })
    }

    /// Tracks that follow `video_id` in YouTube Music's radio queue.
    pub fn watch_queue(&self, video_id: &str, playlist_id: Option<&str>) -> Result<Vec<Track>> {
        let mut body = self.context();
        body["videoId"] = Value::String(video_id.to_string());
        body["isAudioOnly"] = Value::Bool(true);
        if let Some(playlist_id) = playlist_id {
            body["playlistId"] = Value::String(playlist_id.to_string());
        }
        let response = self.call("next", body)?;
        let mut tracks = Vec::new();
        for panel in find_all(&response, "playlistPanelVideoRenderer") {
            if let Some(track) = parse_panel_track(panel) {
                tracks.push(track);
            }
        }
        if tracks.is_empty() {
            for mrlir in find_all(&response, "musicResponsiveListItemRenderer") {
                if let Some(item) = parse_mrlir(mrlir, Some(ItemKind::Song)) {
                    if let Some(track) = item.track {
                        tracks.push(track);
                    }
                }
            }
        }
        if tracks.is_empty() {
            bail!("no related tracks returned");
        }
        Ok(tracks)
    }

    pub fn rate(&self, video_id: &str, rating: &str) -> Result<()> {
        if !self.is_signed_in() {
            bail!("not signed in");
        }
        let endpoint = match rating {
            "LIKE" => "like/like",
            "DISLIKE" => "like/dislike",
            _ => "like/removelike",
        };
        let mut body = self.context();
        body["target"] = json!({ "videoId": video_id });
        self.call(endpoint, body)?;
        Ok(())
    }

    pub fn add_playlist_items(&self, playlist_id: &str, video_ids: &[String]) -> Result<()> {
        if !self.is_signed_in() {
            bail!("not signed in");
        }
        if video_ids.is_empty() {
            return Ok(());
        }
        let actions: Vec<Value> = video_ids
            .iter()
            .map(|id| json!({ "action": "ACTION_ADD_VIDEO", "addedVideoId": id }))
            .collect();
        let mut body = self.context();
        body["playlistId"] = Value::String(playlist_id.to_string());
        body["actions"] = Value::Array(actions);
        self.call("browse/edit_playlist", body)?;
        Ok(())
    }

    /// Resolve one video to track metadata using the radio queue's first entry.
    pub fn track_by_id(&self, video_id: &str) -> Result<Track> {
        let tracks = self.watch_queue(video_id, None)?;
        tracks
            .into_iter()
            .find(|t| t.video_id == video_id)
            .or_else(|| {
                // Radio may begin with a different item; fall back to a
                // metadata-only track so playback can still be attempted.
                None
            })
            .ok_or_else(|| anyhow!("track not found: {video_id}"))
    }
}

// ── JSON helpers ────────────────────────────────────────────────────────

fn truncate(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

pub fn text_value(value: &Value) -> String {
    if let Some(s) = value.as_str() {
        return s.to_string();
    }
    if let Some(s) = value.get("simpleText").and_then(|v| v.as_str()) {
        return s.to_string();
    }
    if let Some(runs) = value.get("runs").and_then(|v| v.as_array()) {
        return runs
            .iter()
            .filter_map(|r| r.get("text").and_then(|v| v.as_str()))
            .collect::<Vec<_>>()
            .join("");
    }
    String::new()
}

pub fn runs_from_value(value: &Value) -> String {
    if let Some(runs) = value.get("runs").and_then(|v| v.as_array()) {
        return runs
            .iter()
            .filter_map(|r| r.get("text").and_then(|v| v.as_str()))
            .collect::<Vec<_>>()
            .join("");
    }
    text_value(value)
}

pub fn find_all<'a>(value: &'a Value, key: &str) -> Vec<&'a Value> {
    let mut out = Vec::new();
    collect_key(value, key, &mut out);
    out
}

fn collect_key<'a>(value: &'a Value, key: &str, out: &mut Vec<&'a Value>) {
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                if k == key {
                    out.push(v);
                }
                collect_key(v, key, out);
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_key(item, key, out);
            }
        }
        _ => {}
    }
}

fn find_first<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    collect_first(value, key)
}

fn collect_first<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    match value {
        Value::Object(map) => {
            if let Some(v) = map.get(key) {
                return Some(v);
            }
            for v in map.values() {
                if let Some(found) = collect_first(v, key) {
                    return Some(found);
                }
            }
            None
        }
        Value::Array(items) => items.iter().find_map(|v| collect_first(v, key)),
        _ => None,
    }
}

/// The player endpoint expects the signature timestamp of a recent player
/// build, in days since the Unix epoch. A few days behind "now" is accepted
/// and avoids depending on a hard-coded build date.
fn signature_timestamp() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() / 86_400)
        .unwrap_or(0)
        .saturating_sub(3)
}

/// Innertube reports whether the request was authenticated in
/// `responseContext.serviceTrackingParams`. Used to catch cookie imports that
/// parse fine but are treated as anonymous.
fn logged_in(response: &Value) -> Option<bool> {
    for params in find_all(response, "serviceTrackingParams") {
        let Some(entries) = params.as_array() else {
            continue;
        };
        for entry in entries {
            if entry.get("service").and_then(Value::as_str) != Some("GFEEDBACK") {
                continue;
            }
            let Some(pairs) = entry.get("params").and_then(Value::as_array) else {
                continue;
            };
            for pair in pairs {
                if pair.get("key").and_then(Value::as_str) == Some("logged_in") {
                    return pair.get("value").and_then(Value::as_str).map(|v| v == "1");
                }
            }
        }
    }
    None
}

/// Extract the recap playlist ID from `FEmusic_listening_review`. The header's
/// highlight panel is the canonical link; fall back to any playlist card or
/// browse endpoint in the response.
fn recap_playlist_id(response: &Value) -> Option<String> {
    if let Some(carousel) = find_first(response, "highlightsCarousel")
        .or_else(|| find_first(response, "highlightsCarouselRenderer"))
    {
        let carousel = carousel
            .get("highlightsCarousel")
            .or_else(|| carousel.get("highlightsCarouselRenderer"))
            .unwrap_or(carousel);
        if let Some(panel) = carousel
            .get("panels")
            .and_then(Value::as_array)
            .and_then(|panels| panels.first())
        {
            for endpoint in [
                panel.get("textOnTap"),
                panel.get("thumbnail").and_then(|t| t.get("onTap")),
                panel.get("cta").and_then(|c| c.get("onTap")),
            ]
            .into_iter()
            .flatten()
            {
                if let Some(id) = endpoint_playlist_id(endpoint) {
                    return Some(id);
                }
            }
        }
    }
    for card in find_all(response, "musicTwoRowItemRenderer") {
        if let Some(item) = parse_two_row(card) {
            if let Some(id) = item.playlist_id.or_else(|| {
                item.browse_id
                    .as_deref()
                    .and_then(|b| b.strip_prefix("VL"))
                    .map(str::to_string)
            }) {
                return Some(id);
            }
        }
    }
    for endpoint in find_all(response, "browseEndpoint") {
        if let Some(id) = endpoint.get("browseId").and_then(Value::as_str) {
            if let Some(playlist) = id.strip_prefix("VL") {
                if !playlist.is_empty() && !playlist.starts_with("FEmusic") {
                    return Some(playlist.to_string());
                }
            }
        }
    }
    None
}

fn endpoint_playlist_id(endpoint: &Value) -> Option<String> {
    let inner = endpoint
        .get("innertubeCommand")
        .or_else(|| endpoint.get("command"))
        .unwrap_or(endpoint);
    if let Some(browse) = inner
        .pointer("/browseEndpoint/browseId")
        .and_then(Value::as_str)
    {
        let playlist = browse.strip_prefix("VL").unwrap_or(browse);
        if !playlist.is_empty() && !playlist.starts_with("FEmusic") {
            return Some(playlist.to_string());
        }
    }
    if let Some(playlist) = inner
        .pointer("/watchEndpoint/playlistId")
        .and_then(Value::as_str)
    {
        if !playlist.is_empty() {
            return Some(playlist.to_string());
        }
    }
    None
}

fn parse_runs(value: Option<&Value>) -> Vec<(String, Option<String>, Option<String>)> {
    let Some(runs) = value.and_then(|v| v.get("runs")).and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    runs.iter()
        .map(|run| {
            let text = run
                .get("text")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let browse = run
                .get("navigationEndpoint")
                .and_then(|v| v.get("browseEndpoint"))
                .and_then(|v| v.get("browseId"))
                .and_then(|v| v.as_str())
                .map(str::to_string);
            let page_type = run
                .get("navigationEndpoint")
                .and_then(|v| v.get("browseEndpoint"))
                .and_then(|v| v.get("browseEndpointContextSupportedConfigs"))
                .and_then(|v| v.get("browseEndpointContextMusicConfig"))
                .and_then(|v| v.get("pageType"))
                .and_then(|v| v.as_str())
                .map(str::to_string);
            (text, browse, page_type)
        })
        .collect()
}

fn is_duration(text: &str) -> bool {
    let t = text.trim();
    !t.is_empty() && t.contains(':') && t.chars().all(|c| c.is_ascii_digit() || c == ':')
}

pub fn parse_duration(text: &str) -> Option<u32> {
    let parts: Vec<u32> = text
        .trim()
        .split(':')
        .map(|p| p.parse::<u32>().ok())
        .collect::<Option<Vec<_>>>()?;
    match parts.as_slice() {
        [m, s] => Some(m * 60 + s),
        [h, m, s] => Some(h * 3600 + m * 60 + s),
        _ => None,
    }
}

fn upgrade_thumbnail(url: &str) -> String {
    // yt3/ggpht URLs carry size hints in the final query segment.
    if let Some(idx) = url.rfind("=w") {
        let tail = &url[idx..];
        if tail.contains("-h") {
            return format!("{}=w544-h544-l90-rj", &url[..idx]);
        }
    }
    url.to_string()
}

fn best_thumbnail(value: &Value) -> Option<String> {
    let mut best: Option<(u64, String)> = None;
    for thumbnails in find_all(value, "thumbnails") {
        if let Some(items) = thumbnails.as_array() {
            for item in items {
                let url = item.get("url").and_then(|v| v.as_str())?;
                let width = item.get("width").and_then(|v| v.as_u64()).unwrap_or(0);
                if best.as_ref().map(|(w, _)| width >= *w).unwrap_or(true) {
                    best = Some((width, upgrade_thumbnail(url)));
                }
            }
        }
    }
    best.map(|(_, url)| url)
}

fn first_video_id(value: &Value) -> Option<String> {
    for endpoint in find_all(value, "watchEndpoint") {
        if let Some(id) = endpoint.get("videoId").and_then(|v| v.as_str()) {
            return Some(id.to_string());
        }
    }
    for data in find_all(value, "playlistItemData") {
        if let Some(id) = data.get("videoId").and_then(|v| v.as_str()) {
            return Some(id.to_string());
        }
    }
    None
}

fn music_video_type(value: &Value) -> Option<String> {
    find_first(value, "musicVideoType")
        .and_then(|v| v.as_str())
        .map(str::to_string)
}

fn is_video_renderer(value: &Value) -> bool {
    music_video_type(value)
        .map(|t| t != "MUSIC_VIDEO_TYPE_ATV")
        .unwrap_or(false)
}

fn flex_columns(item: &Value) -> Vec<Vec<(String, Option<String>, Option<String>)>> {
    let mut columns = Vec::new();
    let mut renderers = Vec::new();
    collect_key(
        item,
        "musicResponsiveListItemFlexColumnRenderer",
        &mut renderers,
    );
    for renderer in renderers {
        let runs = renderer
            .get("text")
            .map(|text| parse_runs(Some(text)))
            .unwrap_or_default();
        columns.push(runs);
    }
    columns
}

fn first_browse_id(item: &Value) -> Option<String> {
    for endpoint in find_all(item, "browseEndpoint") {
        if let Some(id) = endpoint.get("browseId").and_then(|v| v.as_str()) {
            return Some(id.to_string());
        }
    }
    None
}

fn infer_kind(browse_id: Option<&str>, video_id: Option<&str>, is_video: bool) -> Option<ItemKind> {
    if let Some(id) = browse_id {
        if id.starts_with("MPRE") {
            return Some(ItemKind::Album);
        }
        if id.starts_with("VL") || id.starts_with("RD") || id.starts_with("VM") {
            return Some(ItemKind::Playlist);
        }
        if id.starts_with("UC") || id.starts_with("MPLA") {
            return Some(ItemKind::Artist);
        }
    }
    if video_id.is_some() {
        return Some(if is_video {
            ItemKind::Video
        } else {
            ItemKind::Song
        });
    }
    None
}

fn playlist_id_from(browse: Option<&str>, item: &Value) -> Option<String> {
    if let Some(id) = browse {
        if let Some(stripped) = id.strip_prefix("VL") {
            return Some(stripped.to_string());
        }
        if id.starts_with("RD") || id.starts_with("VM") {
            return Some(id.to_string());
        }
    }
    for key in ["watchPlaylistId", "playlistId"] {
        if let Some(id) = find_first(item, key).and_then(|v| v.as_str()) {
            return Some(id.to_string());
        }
    }
    None
}

pub fn parse_mrlir(item: &Value, hint: Option<ItemKind>) -> Option<ListItem> {
    let columns = flex_columns(item);
    let title = columns
        .first()
        .and_then(|c| c.first())
        .map(|(t, _, _)| t.clone())
        .unwrap_or_default();
    if title.is_empty() {
        return None;
    }
    let subtitle_runs: Vec<(String, Option<String>, Option<String>)> = columns
        .iter()
        .skip(1)
        .flat_map(|c| c.iter().cloned())
        .collect();
    // Runs usually include their own " • " separators, but some columns
    // (for example duration followed by play count) do not. Add one only
    // where neither side already supplies spacing.
    let mut subtitle = String::new();
    for (text, _, _) in &subtitle_runs {
        if text.is_empty() {
            continue;
        }
        if !subtitle.is_empty() && !subtitle.ends_with([' ', '•']) && !text.starts_with([' ', '•'])
        {
            subtitle.push_str(" • ");
        }
        subtitle.push_str(text);
    }

    let mut artists: Vec<Artist> = Vec::new();
    for (text, browse, page_type) in &subtitle_runs {
        if browse.is_some()
            && page_type
                .as_deref()
                .map(|p| p.contains("ARTIST"))
                .unwrap_or(false)
        {
            let name = text.trim().to_string();
            if !name.is_empty() && !artists.iter().any(|a| a.name == name) {
                artists.push(Artist {
                    name,
                    id: browse.clone(),
                });
            }
        }
    }
    let album = subtitle_runs
        .iter()
        .find(|(_, browse, _)| {
            browse
                .as_deref()
                .map(|b| b.starts_with("MPRE"))
                .unwrap_or(false)
        })
        .map(|(text, browse, _)| (text.trim().to_string(), browse.clone()));
    let duration = subtitle_runs
        .iter()
        .rev()
        .find(|(text, _, _)| is_duration(text))
        .and_then(|(text, _, _)| parse_duration(text));

    let video_id = first_video_id(item);
    let browse = first_browse_id(item);
    let is_video = is_video_renderer(item);
    let kind = hint.or_else(|| {
        if video_id.is_some() {
            Some(if is_video {
                ItemKind::Video
            } else {
                ItemKind::Song
            })
        } else {
            infer_kind(browse.as_deref(), None, false)
        }
    });
    let thumbnail_url = best_thumbnail(item);

    let mut artist_flat = artists
        .iter()
        .map(|a| a.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    if artist_flat.is_empty() {
        // Fall back to the first subtitle segment before the bullet.
        if let Some(first) = subtitle.split('•').next() {
            artist_flat = first.trim().to_string();
        }
    }
    let playlist_id = playlist_id_from(browse.as_deref(), item);

    let track = video_id.as_ref().map(|id| Track {
        video_id: id.clone(),
        title: title.clone(),
        artist: artist_flat.clone(),
        artists: if artists.is_empty() {
            vec![Artist {
                name: artist_flat.clone(),
                id: None,
            }]
        } else {
            artists.clone()
        },
        album: album.as_ref().map(|(name, _)| name.clone()),
        album_id: album.as_ref().and_then(|(_, id)| id.clone()),
        duration,
        thumbnail_url: thumbnail_url.clone(),
        is_video: matches!(kind, Some(ItemKind::Video)),
    });

    Some(ListItem {
        kind,
        title,
        subtitle,
        browse_id: browse,
        playlist_id,
        video_id,
        duration,
        thumbnail_url,
        is_video,
        track,
        ..Default::default()
    })
}

fn parse_two_row(item: &Value) -> Option<ListItem> {
    let title_value = item.get("title")?;
    let title = runs_from_value(title_value);
    if title.is_empty() {
        return None;
    }
    let title_nav = title_value
        .get("runs")
        .and_then(|r| r.get(0))
        .and_then(|r| r.get("navigationEndpoint"));
    let browse = title_nav
        .and_then(|n| n.get("browseEndpoint"))
        .and_then(|b| b.get("browseId"))
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .or_else(|| {
            item.get("navigationEndpoint")
                .and_then(|n| n.get("browseEndpoint"))
                .and_then(|b| b.get("browseId"))
                .and_then(|v| v.as_str())
                .map(str::to_string)
        })
        .or_else(|| first_browse_id(item));
    let subtitle = item
        .get("subtitle")
        .map(runs_from_value)
        .filter(|s| !s.is_empty())
        .or_else(|| item.get("subtitle2").map(runs_from_value))
        .unwrap_or_default();
    let video_id = title_nav
        .and_then(|n| n.get("watchEndpoint"))
        .and_then(|w| w.get("videoId"))
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .or_else(|| first_video_id(item));
    let is_video = is_video_renderer(item);
    let kind = if video_id.is_some() {
        Some(if is_video {
            ItemKind::Video
        } else {
            ItemKind::Song
        })
    } else {
        infer_kind(browse.as_deref(), None, false)
    };
    let thumbnail_url = best_thumbnail(item);
    let playlist_id = playlist_id_from(browse.as_deref(), item);
    let duration = find_first(item, "lengthText")
        .map(text_value)
        .and_then(|t| parse_duration(&t));

    let track = video_id.as_ref().map(|id| Track {
        video_id: id.clone(),
        title: title.clone(),
        artist: subtitle.split('•').next().unwrap_or("").trim().to_string(),
        artists: Vec::new(),
        album: None,
        album_id: None,
        duration,
        thumbnail_url: thumbnail_url.clone(),
        is_video,
    });

    Some(ListItem {
        kind,
        title,
        subtitle,
        browse_id: browse,
        playlist_id,
        video_id,
        duration,
        thumbnail_url,
        is_video,
        track,
        ..Default::default()
    })
}

fn parse_playlist_card(item: &Value) -> Option<Playlist> {
    let item = parse_two_row(item)?;
    if item.kind != Some(ItemKind::Playlist) {
        return None;
    }
    let id = item.playlist_id.clone().or_else(|| {
        item.browse_id
            .as_deref()
            .and_then(|b| b.strip_prefix("VL"))
            .map(str::to_string)
    })?;
    let count = item
        .subtitle
        .split('•')
        .find_map(|part| part.trim().split_whitespace().next())
        .and_then(|n| n.parse::<u32>().ok());
    Some(Playlist {
        id,
        title: item.title,
        author: item.subtitle,
        count,
        thumbnail_url: item.thumbnail_url,
        description: String::new(),
    })
}

fn header_info(response: &Value) -> (String, String, Option<String>) {
    let Some(header) = find_first(response, "musicDetailHeaderRenderer") else {
        return (String::new(), String::new(), None);
    };
    let title = header.get("title").map(runs_from_value).unwrap_or_default();
    let mut subtitle_parts = Vec::new();
    for key in ["subtitle", "secondSubtitle"] {
        if let Some(value) = header.get(key) {
            let text = runs_from_value(value);
            if !text.is_empty() {
                subtitle_parts.push(text);
            }
        }
    }
    let description = header
        .get("description")
        .map(runs_from_value)
        .unwrap_or_default();
    let mut subtitle = subtitle_parts.join(" • ");
    if subtitle.is_empty() {
        subtitle = description;
    }
    let thumb = best_thumbnail(header);
    (title, subtitle, thumb)
}

fn parse_collection(response: &Value, kind: ItemKind) -> PageData {
    let (title, subtitle, thumb) = header_info(response);
    let mut items = Vec::new();
    for mrlir in find_all(response, "musicResponsiveListItemRenderer") {
        if let Some(item) = parse_mrlir(mrlir, Some(ItemKind::Song)) {
            if item.track.is_some() {
                items.push(item);
            }
        }
    }
    let tracks: Vec<Track> = items.iter().filter_map(|i| i.track.clone()).collect();
    PageData {
        title: if title.is_empty() {
            match kind {
                ItemKind::Album => "Album".into(),
                _ => "Playlist".into(),
            }
        } else {
            title
        },
        subtitle,
        items,
        tracks,
        thumbnail_url: thumb,
        ..Default::default()
    }
}

fn append_tracks(page: &mut PageData, response: &Value) {
    let mut seen: std::collections::HashSet<String> =
        page.tracks.iter().map(|t| t.video_id.clone()).collect();
    for mrlir in find_all(response, "musicResponsiveListItemRenderer") {
        if let Some(mut item) = parse_mrlir(mrlir, Some(ItemKind::Song)) {
            if let Some(track) = &item.track {
                if seen.insert(track.video_id.clone()) {
                    page.tracks.push(track.clone());
                    if item.title.is_empty() {
                        item.title = track.title.clone();
                    }
                    page.items.push(item);
                }
            }
        }
    }
}

fn first_continuation(response: &Value) -> Option<String> {
    let command = find_first(response, "continuationCommand")?;
    command
        .get("token")
        .and_then(|v| v.as_str())
        .map(str::to_string)
}

fn parse_panel_track(panel: &Value) -> Option<Track> {
    let video_id = panel
        .get("videoId")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .or_else(|| first_video_id(panel))?;
    let title = panel.get("title").map(runs_from_value).unwrap_or_default();
    if title.is_empty() {
        return None;
    }
    let artist = panel
        .get("longBylineText")
        .or_else(|| panel.get("shortBylineText"))
        .map(runs_from_value)
        .unwrap_or_default();
    let artist = artist.split('•').next().unwrap_or("").trim().to_string();
    let duration = panel
        .get("lengthText")
        .map(text_value)
        .and_then(|t| parse_duration(&t));
    let thumbnail_url = best_thumbnail(panel);
    Some(Track {
        video_id,
        title,
        artist: artist.clone(),
        artists: vec![Artist {
            name: artist,
            id: None,
        }],
        duration,
        thumbnail_url,
        ..Default::default()
    })
}

fn dedupe(items: &mut Vec<ListItem>) {
    let mut seen = std::collections::HashSet::new();
    items.retain(|item| {
        let key = item
            .video_id
            .clone()
            .or_else(|| item.browse_id.clone())
            .unwrap_or_else(|| item.title.clone());
        seen.insert(key)
    });
}

fn dedupe_playlists(playlists: &mut Vec<Playlist>) {
    let mut seen = std::collections::HashSet::new();
    playlists.retain(|p| seen.insert(p.id.clone()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duration_parsing() {
        assert_eq!(parse_duration("3:42"), Some(222));
        assert_eq!(parse_duration("1:02:03"), Some(3723));
        assert_eq!(parse_duration("hello"), None);
        assert!(is_duration("0:00"));
        assert!(!is_duration("1999"));
    }

    #[test]
    fn parses_search_renderer() {
        let item: Value = serde_json::from_str(
            r#"{
              "thumbnail": {"musicThumbnailRenderer": {"thumbnail": {"thumbnails": [
                {"url": "https://img/x=w60-h60", "width": 60},
                {"url": "https://img/x=w120-h120", "width": 120}
              ]}}},
              "flexColumns": [
                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [
                  {"text": "Get Lucky", "navigationEndpoint": {"watchEndpoint": {"videoId": "abc", "watchEndpointMusicSupportedConfigs": {"watchEndpointMusicConfig": {"musicVideoType": "MUSIC_VIDEO_TYPE_ATV"}}}}}
                ]}}},
                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [
                  {"text": "Daft Punk", "navigationEndpoint": {"browseEndpoint": {"browseId": "UCartist", "browseEndpointContextSupportedConfigs": {"browseEndpointContextMusicConfig": {"pageType": "MUSIC_PAGE_TYPE_ARTIST"}}}}},
                  {"text": " • "},
                  {"text": "Random Access Memories", "navigationEndpoint": {"browseEndpoint": {"browseId": "MPREalbum"}}},
                  {"text": " • "},
                  {"text": "4:08"}
                ]}}}
              ]
            }"#,
        )
        .unwrap();
        let parsed = parse_mrlir(&item, None).unwrap();
        assert_eq!(parsed.title, "Get Lucky");
        assert_eq!(parsed.track.as_ref().unwrap().artist, "Daft Punk");
        assert_eq!(
            parsed.track.as_ref().unwrap().album.as_deref(),
            Some("Random Access Memories")
        );
        assert_eq!(parsed.duration, Some(248));
        assert_eq!(
            parsed.thumbnail_url.as_deref(),
            Some("https://img/x=w544-h544-l90-rj")
        );
        assert_eq!(parsed.kind, Some(ItemKind::Song));
    }

    #[test]
    fn infers_browse_kinds() {
        assert_eq!(
            infer_kind(Some("MPREb_x"), None, false),
            Some(ItemKind::Album)
        );
        assert_eq!(
            infer_kind(Some("VLPL123"), None, false),
            Some(ItemKind::Playlist)
        );
        assert_eq!(
            infer_kind(Some("UCabc"), None, false),
            Some(ItemKind::Artist)
        );
    }

    #[test]
    fn detects_logged_out_responses() {
        let anon: Value = serde_json::from_str(
            r#"{"responseContext":{"serviceTrackingParams":[
                 {"service":"GFEEDBACK","params":[
                   {"key":"browse_id","value":"x"},{"key":"logged_in","value":"0"}]}]}}"#,
        )
        .unwrap();
        assert_eq!(logged_in(&anon), Some(false));
        assert_eq!(logged_in(&json!({})), None);
    }

    #[test]
    fn extracts_recap_playlist_from_header_and_cards() {
        let header: Value = serde_json::from_str(
            r#"{"header":{"musicElementHeaderRenderer":{"elementRenderer":{"newElement":{
                 "type":{"componentType":{"model":{"highlightsCarouselRenderer":{"panels":[
                   {"textOnTap":{"innertubeCommand":{"browseEndpoint":{"browseId":"VLPLrecap2026"}}}}
                 ]}}}}}}}}}"#,
        )
        .unwrap();
        assert_eq!(recap_playlist_id(&header).as_deref(), Some("PLrecap2026"));

        // Fallback: a plain playlist card in a recap section.
        let card: Value = serde_json::from_str(
            r#"{"contents":[{"musicTwoRowItemRenderer":{
                 "title":{"runs":[{"text":"2026 Recap"}]},
                 "navigationEndpoint":{"browseEndpoint":{"browseId":"VLPLfromCard"}},
                 "thumbnail":{"musicThumbnailRenderer":{}}}}]}"#,
        )
        .unwrap();
        assert_eq!(recap_playlist_id(&card).as_deref(), Some("PLfromCard"));

        // A recap message (no data) yields nothing.
        let message: Value = serde_json::from_str(
            r#"{"contents":{"itemSectionRenderer":{"contents":[{"messageRenderer":{
                 "text":{"runs":[{"text":"Get the latest version of the app to see your Recap"}]}}}]}}}"#,
        )
        .unwrap();
        assert_eq!(recap_playlist_id(&message), None);
    }
}
