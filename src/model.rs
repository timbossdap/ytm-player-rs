//! Shared data model. Field names mirror ytm-player's normalized track dict so
//! session files, IPC payloads and CLI JSON stay familiar.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Artist {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub id: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Track {
    #[serde(default)]
    pub video_id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub artist: String,
    #[serde(default)]
    pub artists: Vec<Artist>,
    #[serde(default)]
    pub album: Option<String>,
    #[serde(default)]
    pub album_id: Option<String>,
    #[serde(default)]
    pub duration: Option<u32>,
    #[serde(default)]
    pub thumbnail_url: Option<String>,
    #[serde(default)]
    pub is_video: bool,
}

impl Track {
    #[cfg(test)]
    pub fn new(
        video_id: impl Into<String>,
        title: impl Into<String>,
        artist: impl Into<String>,
    ) -> Self {
        let artist = artist.into();
        Self {
            video_id: video_id.into(),
            title: title.into(),
            artist: artist.clone(),
            artists: vec![Artist {
                name: artist,
                id: None,
            }],
            ..Default::default()
        }
    }

    /// Display artist, preferring the flat field and falling back to the list.
    pub fn artist_name(&self) -> &str {
        if !self.artist.is_empty() {
            return &self.artist;
        }
        self.artists.first().map(|a| a.name.as_str()).unwrap_or("")
    }

    pub fn duration_text(&self) -> String {
        match self.duration {
            Some(d) if d > 0 => format_duration(d as f64),
            _ => "--:--".to_string(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Playlist {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub count: Option<u32>,
    #[serde(default)]
    pub thumbnail_url: Option<String>,
    #[serde(default)]
    pub description: String,
}

impl Playlist {
    pub fn subtitle(&self) -> String {
        let mut parts = Vec::new();
        if !self.author.is_empty() {
            parts.push(self.author.clone());
        }
        if let Some(c) = self.count {
            parts.push(format!("{} songs", c));
        }
        parts.join(" • ")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemKind {
    Song,
    Album,
    Artist,
    Playlist,
    Video,
}

#[derive(Clone, Debug, Default)]
pub struct ListItem {
    pub kind: Option<ItemKind>,
    pub title: String,
    pub subtitle: String,
    pub browse_id: Option<String>,
    pub playlist_id: Option<String>,
    pub video_id: Option<String>,
    pub duration: Option<u32>,
    pub thumbnail_url: Option<String>,
    #[allow(dead_code)]
    pub is_video: bool,
    pub track: Option<Track>,
    pub section: Option<String>,
    pub entry_id: Option<u64>,
    pub autoplay: bool,
}

impl ListItem {
    pub fn from_track(track: Track) -> Self {
        Self {
            kind: Some(ItemKind::Song),
            title: track.title.clone(),
            subtitle: track.artist_name().to_string(),
            video_id: Some(track.video_id.clone()),
            duration: track.duration,
            thumbnail_url: track.thumbnail_url.clone(),
            is_video: track.is_video,
            track: Some(track),
            ..Default::default()
        }
    }
}

/// Content page returned by the API layer, already flattened for display.
#[derive(Clone, Debug, Default)]
pub struct PageData {
    pub title: String,
    pub subtitle: String,
    pub description: String,
    pub items: Vec<ListItem>,
    pub tracks: Vec<Track>,
    pub context_id: Option<String>,
    #[allow(dead_code)]
    pub thumbnail_url: Option<String>,
}

pub fn format_duration(seconds: f64) -> String {
    let total = seconds.max(0.0) as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duration_formatting() {
        assert_eq!(format_duration(0.0), "0:00");
        assert_eq!(format_duration(62.9), "1:02");
        assert_eq!(format_duration(3725.0), "1:02:05");
    }

    #[test]
    fn track_deserializes_partial_session_shape() {
        let t: Track = serde_json::from_str(
            r#"{"video_id":"abc","title":"Song","artist":"A","artists":[{"name":"A","id":null}],"duration":123}"#,
        )
        .unwrap();
        assert_eq!(t.video_id, "abc");
        assert_eq!(t.duration_text(), "2:03");
        assert!(!t.is_video);
    }
}
