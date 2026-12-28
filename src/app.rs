//! Application state, event handling and playback orchestration.
//!
//! Everything runs on one UI thread. Network calls, lyrics, art and mpv
//! property observation run on worker threads and report back through the
//! event channel, so the idle process does no polling beyond a terminal poll
//! and never blocks on HTTP.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, SyncSender};
use std::sync::{Arc, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;
use serde_json::{json, Value};

use crate::api::{Api, SearchFilter};
use crate::art::{self, AlbumArt};
use crate::auth::Auth;
use crate::config::{theme_by_name, Settings, Theme, THEME_NAMES};
use crate::history_sync::HistorySync;
use crate::ipc::IpcRequest;
use crate::keymap::{Action, Key, KeyMap, ALL_ACTIONS};
use crate::lyrics::{self, LyricLine, LyricsFetcher};
use crate::model::{ItemKind, ListItem, PageData, Playlist, Track};
use crate::mpv::{Mpv, MpvEvent};
use crate::queue::{Queue, RepeatMode};
use crate::store::{CacheManager, History, Resume, Session};
use crate::stream::{StreamInfo, StreamResolver};
use crate::util::{parse_seek, SeekTarget};

// ── Events from workers ─────────────────────────────────────────────────

pub enum Event {
    Key(KeyEvent),
    Mouse(MouseEvent),
    Mpv(MpvEvent),
    Playlists(Result<Vec<Playlist>, String>),
    Page {
        id: u64,
        result: Result<PageData, String>,
    },
    Search {
        id: u64,
        result: Result<Vec<ListItem>, String>,
    },
    Stream {
        attempt: u64,
        video_id: String,
        result: Result<StreamInfo, String>,
    },
    Prefetch {
        video_id: String,
        result: Result<StreamInfo, String>,
    },
    Lyrics {
        video_id: String,
        lines: Vec<LyricLine>,
        source: String,
        error: Option<String>,
    },
    Art {
        video_id: String,
        art: Option<AlbumArt>,
    },
    Autoplay {
        generation: u64,
        result: Result<Vec<Track>, String>,
    },
    Radio {
        generation: u64,
        result: Result<Vec<Track>, String>,
    },
    Rate(Result<(), String>),
    Toast {
        message: String,
        error: bool,
    },
    Download {
        video_id: String,
        result: Result<PathBuf, String>,
    },
    QueueAdd {
        reply: SyncSender<Value>,
        result: Result<Track, String>,
    },
    Ipc(IpcRequest),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    Main,
    Sidebar,
    Lyrics,
    SearchInput,
    FilterInput,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageKind {
    Library,
    Search,
    Browse,
    Tracks,
    Queue,
    Help,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortKey {
    Title,
    Artist,
    Album,
    Duration,
}

#[derive(Clone, Debug)]
pub struct Page {
    pub id: u64,
    pub kind: PageKind,
    pub title: String,
    pub subtitle: String,
    pub description: String,
    pub items: Vec<ListItem>,
    pub sel: usize,
    pub offset: usize,
    pub loading: bool,
    pub error: Option<String>,
    pub filter: String,
    pub filter_editing: bool,
    pub filter_before: String,
    pub sort: Option<SortKey>,
    pub sort_reverse: bool,
    pub context_id: Option<String>,
    // Search-specific.
    pub query: String,
    pub search_filter: usize,
    pub search_editing: bool,
}

impl Page {
    pub fn new(id: u64, kind: PageKind, title: impl Into<String>) -> Self {
        Self {
            id,
            kind,
            title: title.into(),
            subtitle: String::new(),
            description: String::new(),
            items: Vec::new(),
            sel: 0,
            offset: 0,
            loading: false,
            error: None,
            filter: String::new(),
            filter_editing: false,
            filter_before: String::new(),
            sort: None,
            sort_reverse: false,
            context_id: None,
            query: String::new(),
            search_filter: 0,
            search_editing: false,
        }
    }

    pub fn track_page(&self) -> bool {
        !self.items.is_empty() && self.items.iter().all(|item| item.track.is_some())
    }

    pub fn matches_filter(&self, item: &ListItem) -> bool {
        if self.filter.is_empty() {
            return true;
        }
        let needle = self.filter.to_ascii_lowercase();
        let hay = format!(
            "{} {} {} {} {}",
            item.title,
            item.subtitle,
            item.track
                .as_ref()
                .map(|t| t.album.clone().unwrap_or_default())
                .unwrap_or_default(),
            item.section.clone().unwrap_or_default(),
            item.track
                .as_ref()
                .map(|t| t.artist.clone())
                .unwrap_or_default()
        )
        .to_ascii_lowercase();
        hay.contains(&needle)
    }

    pub fn visible(&self) -> Vec<usize> {
        let mut indices: Vec<usize> = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| self.matches_filter(item))
            .map(|(i, _)| i)
            .collect();
        if let Some(sort) = self.sort {
            indices.sort_by(|&a, &b| {
                let x = &self.items[a];
                let y = &self.items[b];
                let key = |item: &ListItem| -> (String, u32) {
                    match (&item.track, sort) {
                        (Some(t), SortKey::Title) => (t.title.to_ascii_lowercase(), 0),
                        (Some(t), SortKey::Artist) => (t.artist.to_ascii_lowercase(), 0),
                        (Some(t), SortKey::Album) => {
                            (t.album.clone().unwrap_or_default().to_ascii_lowercase(), 0)
                        }
                        (Some(t), SortKey::Duration) => (String::new(), t.duration.unwrap_or(0)),
                        _ => (item.title.to_ascii_lowercase(), 0),
                    }
                };
                key(x).cmp(&key(y))
            });
            if self.sort_reverse {
                indices.reverse();
            }
        }
        indices
    }

    pub fn selected_item(&self) -> Option<&ListItem> {
        let visible = self.visible();
        visible.get(self.sel).and_then(|&i| self.items.get(i))
    }

    pub fn selected_track(&self) -> Option<&Track> {
        self.selected_item().and_then(|item| item.track.as_ref())
    }

    pub fn clamp(&mut self) {
        let len = self.visible().len();
        if len == 0 {
            self.sel = 0;
            self.offset = 0;
        } else {
            self.sel = self.sel.min(len - 1);
            self.offset = self.offset.min(len.saturating_sub(1));
        }
    }

    pub fn move_sel(&mut self, delta: isize) {
        let len = self.visible().len();
        if len == 0 {
            self.sel = 0;
            return;
        }
        let target = self.sel as isize + delta;
        self.sel = target.clamp(0, len as isize - 1) as usize;
    }

    pub fn to_top(&mut self) {
        self.sel = 0;
    }

    pub fn to_bottom(&mut self) {
        self.sel = self.visible().len().saturating_sub(1);
    }

    pub fn ensure_visible(&mut self, height: usize) {
        let height = height.max(1);
        if self.sel < self.offset {
            self.offset = self.sel;
        } else if self.sel >= self.offset + height {
            self.offset = self.sel + 1 - height;
        }
        let len = self.visible().len();
        if self.offset + height > len {
            self.offset = len.saturating_sub(height);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PopupKind {
    Actions,
    Playlists,
}

#[derive(Clone, Debug)]
pub struct Popup {
    pub kind: PopupKind,
    pub sel: usize,
}

pub const ACTIONS: &[(&str, &str)] = &[
    ("Play", "Play the highlighted track"),
    ("Play next", "Insert after the current track"),
    ("Add to queue", "Append to the playback queue"),
    ("Start radio", "Build a radio queue from this track"),
    ("Toggle like", "Like or unlike on YouTube Music"),
    ("Add to playlist", "Add marked or highlighted track"),
    ("Download for offline", "Store in the local LRU cache"),
];

#[derive(Default, Clone)]
pub struct Hits {
    pub rows: Rect,
    pub row_offset: usize,
    pub row_step: u16,
    pub progress: Rect,
    pub heart: Rect,
    pub shuffle: Rect,
    pub repeat: Rect,
    pub volume: Rect,
    pub sidebar: Rect,
    pub sidebar_offset: usize,
    pub lyrics: Rect,
    pub header_back: Rect,
    pub header_forward: Rect,
    pub header_sidebar: Rect,
    pub header_lyrics: Rect,
    pub search_input: Rect,
    pub popup: Rect,
    pub lys_height: u16,
}

#[derive(Clone, Debug)]
struct CachedUrl {
    url: String,
    at: Instant,
}

pub struct App {
    pub settings: Settings,
    pub theme: Theme,
    pub theme_index: usize,
    pub keymap: KeyMap,
    pub api: Arc<Api>,
    pub resolver: Arc<StreamResolver>,
    pub lyrics_fetcher: Arc<LyricsFetcher>,
    pub tx: Sender<Event>,
    pub rx: Receiver<Event>,
    pub ipc_rx: Receiver<IpcRequest>,
    pub mpv: Option<Mpv>,
    pub queue: Queue,
    pub pages: Vec<Page>,
    pub page_idx: usize,
    pub page_counter: u64,
    pub playlists: Vec<Playlist>,
    pub playlist_sel: usize,
    pub playlist_status: String,
    pub focus: Focus,
    pub sidebar_visible: bool,
    pub lyrics_visible: bool,
    pub show_album_art: bool,
    pub hits: Hits,
    pub pending_keys: Vec<Key>,
    pub last_key: Instant,
    pub count: u32,
    pub current: Option<Track>,
    pub loaded: bool,
    pub loading: bool,
    pub paused: bool,
    pub position: f64,
    pub duration: f64,
    pub volume: u8,
    pub muted_volume: u8,
    pub rating: Option<String>,
    pub attempt: u64,
    pub resolve_retries: u8,
    stream_cache: HashMap<String, CachedUrl>,
    pub resolving: HashSet<String>,
    pub lyrics: Vec<LyricLine>,
    pub lyrics_source: String,
    pub lyrics_video: Option<String>,
    pub lyrics_pending: bool,
    pub lyrics_error: Option<String>,
    pub lyrics_scroll: usize,
    pub lyrics_follow: bool,
    pub art: Option<AlbumArt>,
    pub art_video: Option<String>,
    pub art_pending: bool,
    pub history: Option<History>,
    pub history_sync: Option<HistorySync>,
    pub cache: Option<CacheManager>,
    pub resume: Option<Resume>,
    pub pending_resume_position: Option<f64>,
    pub resume_on_next_load: bool,
    pub listened: f64,
    pub last_position: f64,
    pub logged_current: bool,
    pub autoplay_generation: u64,
    pub autoplay_pending: bool,
    pub radio_generation: u64,
    pub popup: Option<Popup>,
    pub marks: HashSet<String>,
    pub mark_anchor: Option<String>,
    pub should_quit: bool,
    pub toast: Option<(String, Instant)>,
    pub status_message: Option<String>,
    pub last_save: Instant,
    pub last_click: Option<(u16, u16, Instant)>,
    pub downloading: HashSet<String>,
}

impl App {
    pub fn new(
        settings: Settings,
        tx: Sender<Event>,
        rx: Receiver<Event>,
        ipc_rx: Receiver<IpcRequest>,
    ) -> Self {
        let auth = Arc::new(RwLock::new(Auth::load_fresh()));
        let api = Arc::new(Api::from_shared(
            Arc::clone(&auth),
            settings.playback.api_timeout,
        ));
        let resolver = Arc::new(StreamResolver::new(
            auth,
            &settings.playback.audio_quality,
            settings.playback.api_timeout,
            settings.yt_dlp.use_session_cookies,
            crate::stream::YtdlpOptions {
                cookies_file: settings.yt_dlp.cookies_file.clone(),
                use_session_cookies: settings.yt_dlp.use_session_cookies,
                cookie_browser: settings.yt_dlp.cookie_browser.clone(),
                remote_components: settings.yt_dlp.remote_components.clone(),
                js_runtimes: settings.yt_dlp.js_runtimes.clone(),
            },
        ));
        let lyrics_fetcher = Arc::new(LyricsFetcher::new());
        let theme_index = THEME_NAMES
            .iter()
            .position(|name| *name == settings.ui.theme)
            .unwrap_or(0);
        let theme = theme_by_name(THEME_NAMES[theme_index]);
        let session = Session::load();
        let mut queue = Queue::new();
        queue.repeat = session.repeat;
        queue.add_multiple(session.queue_tracks.clone());
        queue.jump_to_visible(session.queue_index.min(queue.len().saturating_sub(1)));
        if session.shuffle {
            queue.toggle_shuffle();
        }
        let history = History::open().ok();
        let cache = CacheManager::open(&settings).ok();
        if let Some(cache) = &cache {
            cache.clean_partials();
        }
        let volume = session.volume.min(100);
        let mut app = Self {
            theme,
            theme_index,
            keymap: KeyMap::load(),
            show_album_art: settings.ui.album_art,
            sidebar_visible: true,
            lyrics_visible: false,
            api,
            resolver,
            lyrics_fetcher,
            tx,
            rx,
            ipc_rx,
            mpv: None,
            queue,
            pages: Vec::new(),
            page_idx: 0,
            page_counter: 0,
            playlists: Vec::new(),
            playlist_sel: 0,
            playlist_status: String::new(),
            focus: Focus::Main,
            hits: Hits::default(),
            pending_keys: Vec::new(),
            last_key: Instant::now(),
            count: 0,
            current: None,
            loaded: false,
            loading: false,
            paused: false,
            position: 0.0,
            duration: 0.0,
            volume,
            muted_volume: volume.max(1),
            rating: None,
            attempt: 0,
            resolve_retries: 0,
            stream_cache: HashMap::new(),
            resolving: HashSet::new(),
            lyrics: Vec::new(),
            lyrics_source: String::new(),
            lyrics_video: None,
            lyrics_pending: false,
            lyrics_error: None,
            lyrics_scroll: 0,
            lyrics_follow: true,
            art: None,
            art_video: None,
            art_pending: false,
            history,
            history_sync: None,
            cache,
            resume: session.resume.clone(),
            pending_resume_position: None,
            resume_on_next_load: false,
            listened: 0.0,
            last_position: 0.0,
            logged_current: false,
            autoplay_generation: 0,
            autoplay_pending: false,
            radio_generation: 0,
            popup: None,
            marks: HashSet::new(),
            mark_anchor: None,
            should_quit: false,
            toast: None,
            status_message: None,
            last_save: Instant::now(),
            last_click: None,
            downloading: HashSet::new(),
            settings,
        };
        app.stage_resume();
        app.init_startup_page();
        app
    }

    // ── Setup ─────────────────────────────────────────────────────────

    fn stage_resume(&mut self) {
        if !self.settings.playback.resume_on_launch {
            return;
        }
        if let Some(resume) = self.resume.clone() {
            if let Some(track) = resume.track {
                self.current = Some(track.clone());
                self.position = resume.position;
                self.duration = track.duration.map(|d| d as f64).unwrap_or(0.0);
                self.paused = true;
                self.pending_resume_position = Some(resume.position);
                self.status_message = Some("Press space to resume".into());
                if self.queue.len() == 0 {
                    self.queue.add(track);
                    self.queue.jump_to_visible(0);
                }
            }
        }
    }

    fn init_startup_page(&mut self) {
        let startup = self.settings.general.startup_page.to_ascii_lowercase();
        let signed_in = self.api.is_signed_in();
        match startup.as_str() {
            "search" => self.open_search(),
            "browse" => self.open_browse(),
            "queue" => self.open_queue(),
            "liked_songs" => self.open_liked(),
            "recently_played" => self.open_recent(),
            "recap" => self.open_recap(),
            "help" => self.open_help(),
            _ => self.open_library(),
        }
        if signed_in {
            self.load_playlists();
        } else {
            self.playlist_status = "Run `ytm setup` to sign in".into();
        }
    }

    fn next_page_id(&mut self) -> u64 {
        self.page_counter += 1;
        self.page_counter
    }

    pub fn current_page(&self) -> &Page {
        &self.pages[self.page_idx]
    }

    pub fn current_page_mut(&mut self) -> &mut Page {
        &mut self.pages[self.page_idx]
    }

    fn push_page(&mut self, mut page: Page) {
        page.id = self.next_page_id();
        self.pages.truncate(self.page_idx + 1);
        if self.pages.len() >= 20 {
            self.pages.remove(0);
            self.page_idx = self.page_idx.saturating_sub(1);
        }
        self.pages.push(page);
        self.page_idx = self.pages.len() - 1;
    }

    fn update_page(&mut self, id: u64, f: impl FnOnce(&mut Page)) {
        if let Some(page) = self.pages.iter_mut().find(|p| p.id == id) {
            f(page);
        }
    }

    fn toast(&mut self, message: impl Into<String>) {
        self.toast = Some((message.into(), Instant::now() + Duration::from_secs(4)));
    }

    fn error_toast(&mut self, message: impl Into<String>) {
        let message = message.into();
        crate::config::log(&format!("error: {message}"));
        self.toast(message);
    }

    // ── Loading pages ─────────────────────────────────────────────────

    pub fn open_library(&mut self) {
        if let Some(idx) = self.pages.iter().rposition(|p| p.kind == PageKind::Library) {
            self.page_idx = idx;
            self.focus = Focus::Main;
            self.sidebar_visible = true;
            return;
        }
        let id = self.page_counter + 1;
        let mut page = Page::new(id, PageKind::Library, "Library");
        page.subtitle = "Select a playlist from the sidebar".into();
        self.push_page(page);
        self.sidebar_visible = true;
        self.focus = Focus::Main;
        // The page id is replaced by push_page; reload using the real id.
        let real_id = self.current_page().id;
        if self.playlists.is_empty() && self.api.is_signed_in() {
            self.load_playlists();
        } else if !self.playlists.is_empty() {
            self.load_playlist_into(real_id, 0);
        }
    }

    pub fn open_search(&mut self) {
        if let Some(idx) = self.pages.iter().rposition(|p| p.kind == PageKind::Search) {
            self.page_idx = idx;
            self.pages[idx].search_editing = true;
            self.focus = Focus::SearchInput;
            return;
        }
        let mut page = Page::new(self.page_counter + 1, PageKind::Search, "Search");
        page.subtitle = "Search YouTube Music".into();
        page.search_editing = true;
        self.push_page(page);
        self.focus = Focus::SearchInput;
        self.current_page_mut().search_editing = true;
        self.focus = Focus::SearchInput;
    }

    pub fn open_browse(&mut self) {
        if let Some(idx) = self.pages.iter().rposition(|p| p.kind == PageKind::Browse) {
            self.page_idx = idx;
            self.focus = Focus::Main;
            return;
        }
        let page = Page::new(self.page_counter + 1, PageKind::Browse, "Browse");
        self.push_page(page);
        self.focus = Focus::Main;
        let id = self.current_page().id;
        self.current_page_mut().loading = true;
        let api = Arc::clone(&self.api);
        let tx = self.tx.clone();
        let shelves = self.settings.ui.home_shelves.max(1);
        thread::spawn(move || {
            let result = api.home(shelves).map_err(|e| e.to_string());
            let _ = tx.send(Event::Page { id, result });
        });
    }

    pub fn open_queue(&mut self) {
        if let Some(idx) = self.pages.iter().rposition(|p| p.kind == PageKind::Queue) {
            self.page_idx = idx;
        } else {
            let page = Page::new(self.page_counter + 1, PageKind::Queue, "Queue");
            self.push_page(page);
        }
        self.focus = Focus::Main;
        self.refresh_queue_pages();
    }

    pub fn open_liked(&mut self) {
        let mut page = Page::new(self.page_counter + 1, PageKind::Tracks, "Liked Songs");
        page.subtitle = "Loading…".into();
        page.loading = true;
        page.context_id = Some("LM".into());
        self.push_page(page);
        self.focus = Focus::Main;
        let id = self.current_page().id;
        if !self.api.is_signed_in() {
            self.update_page(id, |p| {
                p.loading = false;
                p.error = Some("Sign in with `ytm setup` to see Liked Songs".into());
            });
            return;
        }
        let api = Arc::clone(&self.api);
        let tx = self.tx.clone();
        thread::spawn(move || {
            let result = api.liked_songs().map_err(|e| e.to_string());
            let _ = tx.send(Event::Page { id, result });
        });
    }

    pub fn open_recap(&mut self) {
        let mut page = Page::new(self.page_counter + 1, PageKind::Tracks, "Recap");
        page.subtitle = "Loading…".into();
        page.loading = true;
        self.push_page(page);
        self.focus = Focus::Main;
        let id = self.current_page().id;
        if !self.api.is_signed_in() {
            self.update_page(id, |p| {
                p.loading = false;
                p.error = Some("Sign in with `ytm setup` to see your yearly Recap".into());
            });
            return;
        }
        let api = Arc::clone(&self.api);
        let tx = self.tx.clone();
        thread::spawn(move || {
            let result = api.recap().map_err(|e| e.to_string());
            let _ = tx.send(Event::Page { id, result });
        });
    }

    pub fn open_recent(&mut self) {
        let tracks = self
            .history
            .as_ref()
            .map(|h| h.recent_tracks(100))
            .unwrap_or_default();
        let items: Vec<ListItem> = tracks.into_iter().map(ListItem::from_track).collect();
        let mut page = Page::new(self.page_counter + 1, PageKind::Tracks, "Recently Played");
        page.subtitle = if items.is_empty() {
            "Nothing played yet".into()
        } else {
            format!("{} tracks from this app", items.len())
        };
        page.items = items;
        self.push_page(page);
        self.focus = Focus::Main;
    }

    pub fn open_help(&mut self) {
        if let Some(idx) = self.pages.iter().rposition(|p| p.kind == PageKind::Help) {
            self.page_idx = idx;
            self.focus = Focus::Main;
            return;
        }
        let page = Page::new(self.page_counter + 1, PageKind::Help, "Keybindings");
        self.push_page(page);
        self.focus = Focus::Main;
    }

    pub fn back(&mut self) {
        if self.page_idx > 0 {
            self.page_idx -= 1;
            self.focus = Focus::Main;
        }
    }

    pub fn forward(&mut self) {
        if self.page_idx + 1 < self.pages.len() {
            self.page_idx += 1;
            self.focus = Focus::Main;
        }
    }

    pub fn load_playlists(&mut self) {
        if !self.api.is_signed_in() {
            return;
        }
        if self.playlist_status == "Loading…" {
            return;
        }
        self.playlist_status = "Loading…".into();
        let api = Arc::clone(&self.api);
        let tx = self.tx.clone();
        thread::spawn(move || {
            let result = api.library_playlists().map_err(|e| e.to_string());
            let _ = tx.send(Event::Playlists(result));
        });
    }

    fn load_playlist_into(&mut self, page_id: u64, playlist_index: usize) {
        let Some(playlist) = self.playlists.get(playlist_index).cloned() else {
            return;
        };
        self.update_page(page_id, |page| {
            page.loading = true;
            page.error = None;
            page.title = playlist.title.clone();
            page.subtitle = format!("Loading {}…", playlist.title);
            page.context_id = Some(playlist.id.clone());
        });
        let api = Arc::clone(&self.api);
        let tx = self.tx.clone();
        let id = playlist.id.clone();
        thread::spawn(move || {
            let result = api.playlist(&id, 500).map_err(|e| e.to_string());
            let _ = tx.send(Event::Page {
                id: page_id,
                result,
            });
        });
    }

    fn load_collection(&mut self, kind: ItemKind, browse_id: &str) {
        let mut page = Page::new(
            self.page_counter + 1,
            PageKind::Tracks,
            match kind {
                ItemKind::Album => "Album",
                ItemKind::Artist => "Artist",
                _ => "Playlist",
            },
        );
        page.subtitle = "Loading…".into();
        page.loading = true;
        page.context_id = Some(browse_id.to_string());
        self.push_page(page);
        self.focus = Focus::Main;
        let page_id = self.current_page().id;
        let api = Arc::clone(&self.api);
        let tx = self.tx.clone();
        let browse = browse_id.to_string();
        thread::spawn(move || {
            let result = match kind {
                ItemKind::Album => api.album(&browse),
                ItemKind::Artist => api.artist(&browse),
                _ => api.playlist(&browse, 500),
            };
            let _ = tx.send(Event::Page {
                id: page_id,
                result: result.map_err(|e| e.to_string()),
            });
        });
    }

    fn run_search(&mut self) {
        let page = self.current_page().clone();
        if page.query.trim().is_empty() {
            self.toast("Type a search query");
            return;
        }
        let filter = SearchFilter::all()[page.search_filter.min(SearchFilter::all().len() - 1)];
        self.update_page(page.id, |p| {
            p.loading = true;
            p.error = None;
            p.search_editing = false;
            p.subtitle = format!("Searching {}…", filter.label());
        });
        self.focus = Focus::Main;
        let id = page.id;
        let query = page.query.clone();
        let api = Arc::clone(&self.api);
        let tx = self.tx.clone();
        thread::spawn(move || {
            let result = api
                .search(&query, Some(filter), 50)
                .map_err(|e| e.to_string());
            let _ = tx.send(Event::Search { id, result });
        });
    }

    // ── Queue & playback ──────────────────────────────────────────────

    pub fn queue_replace_and_play(
        &mut self,
        tracks: Vec<Track>,
        start: usize,
        context: Option<String>,
    ) {
        if tracks.is_empty() {
            return;
        }
        self.queue.replace(tracks, start);
        self.queue.set_context(context);
        self.refresh_queue_pages();
        self.play_current();
    }

    pub fn play_selected(&mut self) {
        if self.focus == Focus::Sidebar {
            self.activate_sidebar();
            return;
        }
        let Some(page) = self.pages.get(self.page_idx) else {
            return;
        };
        if page.kind == PageKind::Search && page.search_editing {
            return;
        }
        let Some(item) = page.selected_item().cloned() else {
            if page.kind == PageKind::Search {
                self.focus = Focus::SearchInput;
                if let Some(page) = self.pages.get_mut(self.page_idx) {
                    page.search_editing = true;
                }
            }
            return;
        };
        if let Some(kind) = item.kind {
            if kind != ItemKind::Song && kind != ItemKind::Video {
                if let Some(browse) = item.browse_id.clone() {
                    let resolved = if kind == ItemKind::Playlist {
                        item.playlist_id.clone().unwrap_or(browse)
                    } else {
                        browse
                    };
                    self.load_collection(kind, &resolved);
                    return;
                }
            }
        }
        let Some(track) = item.track.clone() else {
            return;
        };
        if page.kind == PageKind::Queue {
            if let Some(entry_id) = item.entry_id {
                if let Some(index) = self
                    .queue
                    .visible_entries()
                    .iter()
                    .position(|(id, _, _)| *id == entry_id)
                {
                    self.queue.jump_to_visible(index);
                    self.play_current();
                }
            }
            return;
        }
        let visible = page.visible();
        let mut tracks = Vec::new();
        let mut start_index = 0;
        for &idx in &visible {
            if let Some(t) = &page.items[idx].track {
                if page.items[idx].entry_id.is_none() {
                    if page.items[idx].video_id.as_deref() == Some(track.video_id.as_str()) {
                        start_index = tracks.len();
                    }
                    tracks.push(t.clone());
                }
            }
        }
        let context = page.context_id.clone();
        if tracks.is_empty() {
            tracks.push(track);
        }
        self.queue_replace_and_play(tracks, start_index, context);
    }

    pub fn play_current(&mut self) {
        let Some(track) = self
            .queue
            .current_track()
            .cloned()
            .or_else(|| self.current.clone())
        else {
            self.toast("Queue is empty");
            return;
        };
        self.start_track(track, false);
    }

    fn play_pause(&mut self) {
        if self.loaded {
            let next = !self.paused;
            if let Some(mpv) = &self.mpv {
                let _ = mpv.set_pause(next);
            }
            self.paused = next;
            return;
        }
        if self.loading {
            return;
        }
        if let Some(track) = self.current.clone() {
            let resume_pos = if self.pending_resume_position.is_some() {
                self.pending_resume_position
            } else {
                None
            };
            self.resume_on_next_load = resume_pos.is_some();
            self.start_track(track, resume_pos.is_some());
            return;
        }
        if self.queue.current_track().is_some() {
            self.play_current();
        } else if !self.queue.is_empty() {
            self.queue.jump_to_visible(0);
            self.play_current();
        } else {
            self.toast("Queue is empty");
        }
    }

    fn start_track(&mut self, track: Track, resume_position: bool) {
        self.finalize_history();
        self.attempt += 1;
        let attempt = self.attempt;
        self.current = Some(track.clone());
        self.loaded = false;
        self.loading = true;
        self.paused = false;
        self.position = 0.0;
        self.last_position = 0.0;
        self.duration = track.duration.map(|d| d as f64).unwrap_or(0.0);
        self.listened = 0.0;
        self.logged_current = false;
        self.resolve_retries = 0;
        self.lyrics.clear();
        self.lyrics_source.clear();
        self.lyrics_error = None;
        self.lyrics_pending = true;
        self.lyrics_video = Some(track.video_id.clone());
        self.lyrics_scroll = 0;
        self.lyrics_follow = true;
        self.art = None;
        self.art_video = None;
        self.art_pending = false;
        self.rating = None;
        self.autoplay_pending = false;
        self.status_message = Some("Loading…".into());
        self.resume = None;
        if resume_position {
            self.pending_resume_position = self.pending_resume_position.or(Some(self.position));
        } else if self.pending_resume_position.is_some() && !self.resume_on_next_load {
            // Starting a different track abandons the staged resume point.
            self.pending_resume_position = None;
        }
        self.resume_on_next_load = false;

        if let Some(path) = self
            .cache
            .as_ref()
            .and_then(|c| c.cached_path(&track.video_id))
        {
            self.load_url(&path.to_string_lossy(), attempt);
            return;
        }
        if let Some(url) = self.fresh_cached_url(&track.video_id) {
            self.load_url(&url, attempt);
            return;
        }
        self.resolve_for(track, attempt);
    }

    fn fresh_cached_url(&self, video_id: &str) -> Option<String> {
        self.stream_cache
            .get(video_id)
            .filter(|c| c.at.elapsed() < Duration::from_secs(30 * 60))
            .map(|c| c.url.clone())
    }

    fn resolve_for(&mut self, track: Track, attempt: u64) {
        if !self.resolving.insert(track.video_id.clone()) {
            return;
        }
        let resolver = Arc::clone(&self.resolver);
        let tx = self.tx.clone();
        let video_id = track.video_id.clone();
        thread::spawn(move || {
            let result = resolver
                .resolve_with_fallback(&video_id)
                .map_err(|e| e.to_string());
            let _ = tx.send(Event::Stream {
                attempt,
                video_id,
                result,
            });
        });
    }

    fn load_url(&mut self, url: &str, attempt: u64) {
        if attempt != self.attempt {
            return;
        }
        if !self.ensure_mpv() {
            self.loading = false;
            return;
        }
        if let Some(mpv) = &self.mpv {
            if let Err(err) = mpv.load(url) {
                self.loading = false;
                self.error_toast(format!("mpv load failed: {err}"));
                return;
            }
            let _ = mpv.set_volume(self.volume);
        }
        self.loaded = true;
        self.loading = false;
        self.paused = false;
        self.status_message = None;
        if let Some(pos) = self.pending_resume_position {
            // Seeking immediately after loadfile races mpv's decoder and is
            // often dropped; the position is applied on the file-loaded event.
            self.position = pos;
            self.last_position = pos;
        }
        if let Some(track) = self.current.clone() {
            self.duration = self
                .duration
                .max(track.duration.map(|d| d as f64).unwrap_or(0.0));
            self.spawn_lyrics(track.clone());
            self.spawn_art(track.clone());
            self.prefetch_upcoming();
            self.record_resume();
        }
    }

    fn ensure_mpv(&mut self) -> bool {
        if self.mpv.is_some() {
            return true;
        }
        if !Mpv::available() {
            self.error_toast("mpv not found — install mpv to play audio");
            return false;
        }
        match Mpv::spawn(self.volume) {
            Ok((player, rx)) => {
                self.mpv = Some(player);
                let tx = self.tx.clone();
                thread::spawn(move || {
                    while let Ok(event) = rx.recv() {
                        if tx.send(Event::Mpv(event)).is_err() {
                            break;
                        }
                    }
                });
                true
            }
            Err(err) => {
                self.error_toast(format!("mpv failed to start: {err}"));
                false
            }
        }
    }

    fn spawn_lyrics(&mut self, track: Track) {
        let fetcher = Arc::clone(&self.lyrics_fetcher);
        let tx = self.tx.clone();
        let video_id = track.video_id.clone();
        thread::spawn(move || {
            let result = fetcher.fetch(&track.title, track.artist_name(), track.duration);
            match result {
                Ok((lines, source)) => {
                    let _ = tx.send(Event::Lyrics {
                        video_id,
                        lines,
                        source: source.to_string(),
                        error: None,
                    });
                }
                Err(err) => {
                    let _ = tx.send(Event::Lyrics {
                        video_id,
                        lines: Vec::new(),
                        source: String::new(),
                        error: Some(err.to_string()),
                    });
                }
            }
        });
    }

    fn spawn_art(&mut self, track: Track) {
        if !self.show_album_art {
            return;
        }
        let Some(url) = track.thumbnail_url.clone() else {
            return;
        };
        let tx = self.tx.clone();
        let video_id = track.video_id.clone();
        self.art_pending = true;
        let (w, h) = (8u16, 3u16);
        thread::spawn(move || {
            let art = art::fetch(&url, w, h);
            let _ = tx.send(Event::Art { video_id, art });
        });
    }

    fn prefetch_upcoming(&mut self) {
        let count = self.settings.prefetch_count();
        if count == 0 {
            return;
        }
        let tracks = self.queue.tracks();
        let Some(current) = self.current.as_ref() else {
            return;
        };
        let Some(pos) = tracks.iter().position(|t| t.video_id == current.video_id) else {
            return;
        };
        let cache_exists = |id: &str| {
            self.cache
                .as_ref()
                .map(|c| c.cached_path(id).is_some())
                .unwrap_or(false)
        };
        for track in tracks.into_iter().skip(pos + 1).take(count) {
            if self.fresh_cached_url(&track.video_id).is_some()
                || self.resolving.contains(&track.video_id)
                || cache_exists(&track.video_id)
            {
                continue;
            }
            let resolver = Arc::clone(&self.resolver);
            let tx = self.tx.clone();
            let video_id = track.video_id.clone();
            self.resolving.insert(video_id.clone());
            thread::spawn(move || {
                let result = resolver.resolve(&video_id).map_err(|e| e.to_string());
                let _ = tx.send(Event::Prefetch { video_id, result });
            });
        }
    }

    fn record_resume(&mut self) {
        if let Some(track) = self.current.clone() {
            self.resume = Some(Resume {
                video_id: track.video_id.clone(),
                position: self.position,
                track: Some(track),
            });
        }
    }

    pub fn shutdown(&mut self) {
        self.finalize_history();
        self.save_session();
    }

    pub fn save_session(&mut self) {
        let queue_tracks = self.queue.tracks();
        let resume = self.current.as_ref().map(|track| Resume {
            video_id: track.video_id.clone(),
            position: self.position.max(0.0),
            track: Some(track.clone()),
        });
        let session = Session {
            schema_version: 1,
            volume: self.volume,
            repeat: self.queue.repeat,
            shuffle: self.queue.shuffle,
            queue_tracks,
            queue_index: self.queue.current_index().unwrap_or(0),
            queue_context_id: self.queue.context_id().map(str::to_string),
            resume,
            sidebar_per_page: HashMap::new(),
        };
        if let Err(err) = session.save() {
            crate::config::log(&format!("session save failed: {err}"));
        }
        self.resume = session.resume;
        self.last_save = Instant::now();
    }

    /// Begin reporting the current track to YouTube Music, if the user opted
    /// in and a session is signed in. Called once mpv has actually loaded the
    /// track, so resume seeks are already applied.
    fn start_history_sync(&mut self) {
        if !self.settings.playback.sync_history_to_ytmusic || !self.api.is_signed_in() {
            return;
        }
        let Some(track) = self.current.clone() else {
            return;
        };
        self.stop_history_sync();
        self.history_sync = Some(HistorySync::start(
            Arc::clone(&self.api),
            self.api.auth(),
            track.video_id.clone(),
            self.position,
        ));
    }

    fn stop_history_sync(&mut self) {
        if let Some(mut sync) = self.history_sync.take() {
            sync.stop();
        }
    }

    fn finalize_history(&mut self) {
        self.stop_history_sync();
        if self.logged_current {
            return;
        }
        let Some(track) = self.current.clone() else {
            return;
        };
        let threshold = self.settings.playback.history_min_listen_seconds.max(1);
        let seconds = self.listened.max(0.0) as u64;
        if seconds >= threshold {
            if let Some(history) = &self.history {
                if let Err(err) = history.log_play(&track, seconds, "tui") {
                    crate::config::log(&format!("history log failed: {err}"));
                }
            } else {
                crate::config::log("history database is not open");
            }
            self.logged_current = true;
        } else {
            crate::config::log(&format!(
                "history skipped: listened {seconds}s < {threshold}s"
            ));
        }
    }

    fn seek(&mut self, target: SeekTarget) {
        if !self.loaded || self.mpv.is_none() {
            self.toast("Nothing is playing");
            return;
        }
        let seconds = match target {
            SeekTarget::Relative(delta) => (self.position + delta).max(0.0),
            SeekTarget::Absolute(value) => value.max(0.0),
        };
        let seconds = if self.duration > 0.0 {
            seconds.min(self.duration)
        } else {
            seconds
        };
        if let Some(mpv) = &self.mpv {
            let _ = mpv.seek_absolute(seconds);
        }
        self.position = seconds;
        self.last_position = seconds;
    }

    fn seek_by(&mut self, delta: f64) {
        self.seek(SeekTarget::Relative(delta));
    }

    fn set_volume(&mut self, volume: i32) {
        let volume = volume.clamp(0, 100) as u8;
        self.volume = volume;
        if volume > 0 {
            self.muted_volume = volume;
        }
        if let Some(mpv) = &self.mpv {
            let _ = mpv.set_volume(volume);
        }
    }

    fn toggle_mute(&mut self) {
        if self.volume == 0 {
            let restored = self.muted_volume.max(1);
            self.set_volume(restored as i32);
        } else {
            self.muted_volume = self.volume;
            self.set_volume(0);
        }
    }

    fn toggle_rating(&mut self) {
        let next = if self.rating.as_deref() == Some("LIKE") {
            "INDIFFERENT"
        } else {
            "LIKE"
        };
        self.rate(next);
    }

    fn rate(&mut self, rating: &str) {
        if !self.api.is_signed_in() {
            self.toast("Sign in with `ytm setup` to rate tracks");
            return;
        }
        let Some(track) = self.current.clone() else {
            self.toast("No track is playing");
            return;
        };
        self.rating = match rating {
            "LIKE" => Some("LIKE".into()),
            "DISLIKE" => Some("DISLIKE".into()),
            _ => None,
        };
        let message = match rating {
            "LIKE" => "Liked",
            "DISLIKE" => "Disliked",
            _ => "Rating removed",
        };
        self.toast(format!("{message}: {}", track.title));
        let api = Arc::clone(&self.api);
        let tx = self.tx.clone();
        let rating = rating.to_string();
        let video_id = track.video_id.clone();
        thread::spawn(move || {
            let result = api.rate(&video_id, &rating).map_err(|e| e.to_string());
            let _ = tx.send(Event::Rate(result));
        });
    }

    // ── Queue operations ──────────────────────────────────────────────

    fn context_track(&self) -> Option<Track> {
        self.current_page()
            .selected_track()
            .cloned()
            .or_else(|| self.current.clone())
    }

    fn add_to_queue(&mut self, next: bool) {
        let Some(track) = self.context_track() else {
            self.toast("No track selected");
            return;
        };
        if next {
            self.queue.add_next(track.clone());
            self.toast(format!("Playing next: {}", track.title));
        } else {
            self.queue.add(track.clone());
            self.toast(format!("Added to queue: {}", track.title));
        }
        self.refresh_queue_pages();
    }

    fn remove_selected_queue_entry(&mut self) {
        let page = self.current_page().clone();
        if page.kind != PageKind::Queue {
            self.toast("Remove only works in the queue");
            return;
        }
        let Some(item) = page.selected_item().cloned() else {
            return;
        };
        if let Some(entry_id) = item.entry_id {
            if self.queue.remove_entry(entry_id) {
                self.refresh_queue_pages();
                self.current_page_mut().clamp();
                self.toast("Removed from queue");
            }
        }
    }

    fn move_selected(&mut self, delta: isize) {
        let page = self.current_page().clone();
        if page.kind != PageKind::Queue {
            return;
        }
        let Some(item) = page.selected_item().cloned() else {
            return;
        };
        let Some(entry_id) = item.entry_id else {
            return;
        };
        let entries = self.queue.visible_entries();
        let Some(from) = entries.iter().position(|(id, _, _)| *id == entry_id) else {
            return;
        };
        let to = (from as isize + delta).clamp(0, entries.len() as isize - 1) as usize;
        if self.queue.move_visible(from, to) {
            if let Some(page) = self.pages.get_mut(self.page_idx) {
                page.sort = None;
            }
            self.refresh_queue_pages();
            self.current_page_mut().sel = to;
        }
    }

    pub fn refresh_queue_pages(&mut self) {
        let entries = self.queue.visible_entries();
        let mut items = Vec::with_capacity(entries.len());
        for (id, track, autoplay) in &entries {
            let mut item = ListItem::from_track(track.clone());
            item.entry_id = Some(*id);
            item.autoplay = *autoplay;
            items.push(item);
        }
        let subtitle = format!(
            "{} tracks • {} remaining",
            self.queue.len(),
            self.queue.remaining()
        );
        for page in self.pages.iter_mut().filter(|p| p.kind == PageKind::Queue) {
            page.items = items.clone();
            page.subtitle = subtitle.clone();
            page.clamp();
        }
    }

    fn start_radio(&mut self, seed: Track) {
        self.queue.replace(vec![seed.clone()], 0);
        self.queue.set_context(Some(format!("RD{}", seed.video_id)));
        self.refresh_queue_pages();
        self.start_track(seed.clone(), false);
        self.radio_generation += 1;
        let generation = self.radio_generation;
        let api = Arc::clone(&self.api);
        let tx = self.tx.clone();
        let video_id = seed.video_id.clone();
        self.toast("Starting radio…");
        thread::spawn(move || {
            let result = api.watch_queue(&video_id, None).map_err(|e| e.to_string());
            let _ = tx.send(Event::Radio { generation, result });
        });
    }

    fn autoplay_refill(&mut self) {
        if self.autoplay_pending {
            return;
        }
        let Some(track) = self.current.clone() else {
            return;
        };
        self.autoplay_pending = true;
        self.autoplay_generation += 1;
        let generation = self.autoplay_generation;
        let api = Arc::clone(&self.api);
        let tx = self.tx.clone();
        self.status_message = Some("Finding more music…".into());
        thread::spawn(move || {
            let result = api
                .watch_queue(&track.video_id, None)
                .map_err(|e| e.to_string());
            let _ = tx.send(Event::Autoplay { generation, result });
        });
    }

    fn discovery(&mut self) {
        if let Some(track) = self.context_track() {
            self.start_radio(track);
            return;
        }
        if let Some(history) = &self.history {
            let tracks = history.recent_tracks(20);
            if let Some(track) = tracks.get(rand_index(tracks.len())).cloned() {
                self.start_radio(track);
                return;
            }
        }
        self.toast("Play something first to start a discovery mix");
    }

    // ── Sidebar ───────────────────────────────────────────────────────

    pub fn activate_sidebar(&mut self) {
        let Some(playlist) = self.playlists.get(self.playlist_sel).cloned() else {
            return;
        };
        if self.current_page().kind == PageKind::Library {
            let id = self.current_page().id;
            self.load_playlist_into(id, self.playlist_sel);
        } else {
            let mut page = Page::new(
                self.page_counter + 1,
                PageKind::Tracks,
                playlist.title.clone(),
            );
            page.subtitle = "Loading…".into();
            page.loading = true;
            page.context_id = Some(playlist.id.clone());
            self.push_page(page);
            let id = self.current_page().id;
            self.load_playlist_into(id, self.playlist_sel);
        }
        self.focus = Focus::Main;
    }

    // ── Input ─────────────────────────────────────────────────────────

    pub fn on_key(&mut self, event: KeyEvent) {
        if self.popup.is_some() {
            self.handle_popup_key(event);
            return;
        }
        if self.focus == Focus::SearchInput || self.focus == Focus::FilterInput {
            self.handle_input_key(event);
            return;
        }
        if event.code == KeyCode::Esc && !self.pending_keys.is_empty() {
            self.pending_keys.clear();
            self.count = 0;
            return;
        }
        if let KeyCode::Char(c) = event.code {
            if c.is_ascii_digit()
                && !event.modifiers.contains(KeyModifiers::CONTROL)
                && !event.modifiers.contains(KeyModifiers::ALT)
                && !event.modifiers.contains(KeyModifiers::SHIFT)
            {
                self.count = (self.count * 10 + c.to_digit(10).unwrap_or(0)).min(999);
                return;
            }
        }
        if self.last_key.elapsed() > Duration::from_millis(900) {
            self.pending_keys.clear();
        }
        self.last_key = Instant::now();
        let key = Key::from_event(&event);
        let mut sequence = self.pending_keys.clone();
        sequence.push(key);
        if let Some(action) = self.keymap.lookup(&sequence) {
            self.pending_keys.clear();
            let count = self.count.max(1) as usize;
            self.count = 0;
            self.dispatch(action, count);
            return;
        }
        if self.keymap.is_prefix(&sequence) {
            self.pending_keys = sequence;
            return;
        }
        if !self.pending_keys.is_empty() {
            self.pending_keys.clear();
            let single = vec![key];
            if let Some(action) = self.keymap.lookup(&single) {
                let count = self.count.max(1) as usize;
                self.count = 0;
                self.dispatch(action, count);
                return;
            }
            if self.keymap.is_prefix(&single) {
                self.pending_keys = single;
            }
        }
    }

    fn handle_input_key(&mut self, event: KeyEvent) {
        let searching = self.focus == Focus::SearchInput;
        match event.code {
            KeyCode::Esc => {
                if let Some(page) = self.pages.get_mut(self.page_idx) {
                    if searching {
                        page.search_editing = false;
                    } else {
                        page.filter_editing = false;
                        page.filter = page.filter_before.clone();
                    }
                }
                self.focus = Focus::Main;
            }
            KeyCode::Enter => {
                if searching {
                    if let Some(page) = self.pages.get_mut(self.page_idx) {
                        page.search_editing = false;
                    }
                    self.run_search();
                } else {
                    if let Some(page) = self.pages.get_mut(self.page_idx) {
                        page.filter_editing = false;
                    }
                    self.focus = Focus::Main;
                }
            }
            KeyCode::Backspace => {
                let page = self.current_page_mut();
                let text = if searching {
                    &mut page.query
                } else {
                    &mut page.filter
                };
                text.pop();
                if !searching {
                    page.sel = 0;
                }
            }
            KeyCode::Tab => {
                if searching {
                    let page = self.current_page_mut();
                    page.search_editing = false;
                    self.focus = Focus::Main;
                    self.cycle_search_filter(1);
                }
            }
            KeyCode::Char(c)
                if !event.modifiers.contains(KeyModifiers::CONTROL)
                    && !event.modifiers.contains(KeyModifiers::ALT) =>
            {
                let page = self.current_page_mut();
                let text = if searching {
                    &mut page.query
                } else {
                    &mut page.filter
                };
                text.push(c);
                if !searching {
                    page.sel = 0;
                    page.offset = 0;
                }
            }
            _ => {}
        }
    }

    fn cycle_search_filter(&mut self, delta: isize) {
        if self.current_page().kind != PageKind::Search {
            return;
        }
        {
            let page = self.current_page_mut();
            let len = SearchFilter::all().len() as isize;
            page.search_filter = ((page.search_filter as isize + delta).rem_euclid(len)) as usize;
        }
        if !self.current_page().query.trim().is_empty() {
            self.run_search();
            self.focus = Focus::Main;
        }
    }

    fn begin_filter(&mut self) {
        let page = self.current_page_mut();
        page.filter_before = page.filter.clone();
        page.filter.clear();
        page.filter_editing = true;
        page.sel = 0;
        self.focus = Focus::FilterInput;
    }

    fn dispatch(&mut self, action: Action, count: usize) {
        self.status_message = None;
        match action {
            Action::Quit => self.should_quit = true,
            Action::PlayPause => self.play_pause(),
            Action::Next => {
                if self.queue.advance() {
                    self.play_current();
                } else {
                    self.toast("End of queue");
                }
            }
            Action::Previous => {
                if self.queue.retreat() {
                    self.play_current();
                }
            }
            Action::LikeToggle => self.toggle_rating(),
            Action::RandomTrack => {
                let len = self.queue.len();
                if len == 0 {
                    self.toast("Queue is empty");
                } else {
                    self.queue.jump_to_visible(rand_index(len));
                    self.play_current();
                }
            }
            Action::VolumeUp => self.set_volume(self.volume as i32 + 5 * count as i32),
            Action::VolumeDown => self.set_volume(self.volume as i32 - 5 * count as i32),
            Action::Mute => self.toggle_mute(),
            Action::SeekForward => {
                self.seek_by(self.settings.playback.seek_step as f64 * count as f64)
            }
            Action::SeekBack => {
                self.seek_by(-(self.settings.playback.seek_step as f64) * count as f64)
            }
            Action::SeekStart => self.seek(SeekTarget::Absolute(0.0)),
            Action::Down => self.move_selection(1, count),
            Action::Up => self.move_selection(-1, count),
            Action::PageDown => self.page_move(count.saturating_mul(10) as isize),
            Action::PageUp => self.page_move(-(count.saturating_mul(10) as isize)),
            Action::Top => self.move_top(),
            Action::Bottom => self.move_bottom(),
            Action::Select => self.play_selected(),
            Action::GoLibrary => self.open_library(),
            Action::GoSearch => self.open_search(),
            Action::GoBrowse => self.open_browse(),
            Action::GoLiked => self.open_liked(),
            Action::GoRecent => self.open_recent(),
            Action::GoRecap => self.open_recap(),
            Action::GoQueue => self.open_queue(),
            Action::GoAlbum => {
                if let Some(album) = self.current.as_ref().and_then(|t| t.album_id.clone()) {
                    self.load_collection(ItemKind::Album, &album);
                } else {
                    self.toast("No album for the current track");
                }
            }
            Action::GoCurrent => self.cursor_to_playing(),
            Action::ToggleLyrics => {
                self.lyrics_visible = !self.lyrics_visible;
                if self.lyrics_visible {
                    self.focus = Focus::Lyrics;
                } else if self.focus == Focus::Lyrics {
                    self.focus = Focus::Main;
                }
            }
            Action::ToggleSidebar => {
                self.sidebar_visible = !self.sidebar_visible;
                if !self.sidebar_visible && self.focus == Focus::Sidebar {
                    self.focus = Focus::Main;
                }
            }
            Action::ToggleAlbumArt => {
                self.show_album_art = !self.show_album_art;
                if self.show_album_art {
                    if let Some(track) = self.current.clone() {
                        if self.art_video.as_deref() != Some(track.video_id.as_str()) {
                            self.spawn_art(track);
                        }
                    }
                }
            }
            Action::ChangeTheme => {
                self.theme_index = (self.theme_index + 1) % THEME_NAMES.len();
                self.theme = theme_by_name(THEME_NAMES[self.theme_index]);
                self.toast(format!("Theme: {}", self.theme.name));
            }
            Action::Help => self.open_help(),
            Action::FocusSidebar => {
                self.sidebar_visible = true;
                self.focus = Focus::Sidebar;
            }
            Action::FocusMain => self.focus = Focus::Main,
            Action::CycleFocus => self.cycle_focus(1),
            Action::TabNext => {
                if self.current_page().kind == PageKind::Search {
                    self.cycle_search_filter(1);
                } else {
                    self.cycle_focus(1);
                }
            }
            Action::TabPrev => {
                if self.current_page().kind == PageKind::Search {
                    self.cycle_search_filter(-1);
                } else {
                    self.cycle_focus(-1);
                }
            }
            Action::PlayNext => self.add_to_queue(true),
            Action::AddQueue => self.add_to_queue(false),
            Action::Remove => self.remove_selected_queue_entry(),
            Action::MoveDown => self.move_selected(count as isize),
            Action::MoveUp => self.move_selected(-(count as isize)),
            Action::Discovery => self.discovery(),
            Action::ActionsMenu => self.open_actions(),
            Action::Filter => {
                if self.current_page().kind == PageKind::Search {
                    self.current_page_mut().search_editing = true;
                    self.focus = Focus::SearchInput;
                } else {
                    self.begin_filter();
                }
            }
            Action::Repeat => {
                let mode = self.queue.toggle_repeat();
                self.toast(format!("Repeat: {}", mode.label()));
            }
            Action::Shuffle => {
                let on = self.queue.toggle_shuffle();
                self.refresh_queue_pages();
                self.toast(format!("Shuffle: {}", if on { "on" } else { "off" }));
            }
            Action::Transliteration => {
                self.toast("Transliteration extra is not included in this build");
            }
            Action::SortTitle => self.set_sort(SortKey::Title),
            Action::SortArtist => self.set_sort(SortKey::Artist),
            Action::SortAlbum => self.set_sort(SortKey::Album),
            Action::SortDuration => self.set_sort(SortKey::Duration),
            Action::SortReverse => {
                let reverse = !self.current_page().sort_reverse;
                self.current_page_mut().sort_reverse = reverse;
                if self.current_page().sort.is_none() {
                    self.current_page_mut().sort = Some(SortKey::Title);
                }
                self.current_page_mut().sel = 0;
                self.toast(if reverse {
                    "Sort reversed"
                } else {
                    "Sort forward"
                });
            }
            Action::Back => self.back(),
            Action::Forward => self.forward(),
            Action::ChartRegion => self.toast("Chart region is Global in this build"),
            Action::Mark => self.toggle_mark(),
            Action::MarkRange => self.mark_range(),
            Action::ClearMarks => {
                if self.marks.is_empty() {
                    self.pending_keys.clear();
                } else {
                    self.marks.clear();
                    self.mark_anchor = None;
                    self.toast("Marks cleared");
                }
            }
            Action::AddPlaylist => self.open_playlist_picker(),
        }
    }

    fn cycle_focus(&mut self, delta: isize) {
        let mut order = vec![Focus::Main];
        if self.sidebar_visible {
            order.push(Focus::Sidebar);
        }
        if self.lyrics_visible {
            order.push(Focus::Lyrics);
        }
        let current = order.iter().position(|f| *f == self.focus).unwrap_or(0) as isize;
        let next = (current + delta).rem_euclid(order.len() as isize) as usize;
        self.focus = order[next];
    }

    fn set_sort(&mut self, key: SortKey) {
        let page = self.current_page_mut();
        if page.sort == Some(key) {
            page.sort_reverse = !page.sort_reverse;
        } else {
            page.sort = Some(key);
            page.sort_reverse = false;
        }
        page.sel = 0;
        self.toast(format!(
            "Sorted by {}",
            match key {
                SortKey::Title => "title",
                SortKey::Artist => "artist",
                SortKey::Album => "album",
                SortKey::Duration => "duration",
            }
        ));
    }

    fn move_selection(&mut self, direction: isize, count: usize) {
        match self.focus {
            Focus::Sidebar => {
                if self.playlists.is_empty() {
                    return;
                }
                let target = self.playlist_sel as isize + direction * count as isize;
                self.playlist_sel = target.clamp(0, self.playlists.len() as isize - 1) as usize;
            }
            Focus::Lyrics => {
                if direction > 0 {
                    self.lyrics_scroll = self.lyrics_scroll.saturating_add(count);
                } else {
                    self.lyrics_scroll = self.lyrics_scroll.saturating_sub(count);
                }
                self.lyrics_follow = false;
            }
            _ => {
                let height = self.hits.rows.height as usize;
                let help_max = self.help_max_offset();
                let page = self.current_page_mut();
                if page.kind == PageKind::Help {
                    let target = page.offset as isize + direction * count as isize;
                    page.offset = target.clamp(0, help_max as isize) as usize;
                    return;
                }
                page.move_sel(direction * count as isize);
                page.ensure_visible(height);
            }
        }
    }

    fn page_move(&mut self, delta: isize) {
        match self.focus {
            Focus::Lyrics => {
                self.lyrics_scroll = if delta > 0 {
                    self.lyrics_scroll.saturating_add(delta as usize)
                } else {
                    self.lyrics_scroll.saturating_sub((-delta) as usize)
                };
                self.lyrics_follow = false;
            }
            _ => {
                let height = self.hits.rows.height as usize;
                let help_max = self.help_max_offset();
                let page = self.current_page_mut();
                if page.kind == PageKind::Help {
                    let target = page.offset as isize + delta;
                    page.offset = target.clamp(0, help_max as isize) as usize;
                    return;
                }
                page.move_sel(delta);
                page.ensure_visible(height);
            }
        }
    }

    fn move_top(&mut self) {
        match self.focus {
            Focus::Lyrics => {
                self.lyrics_scroll = 0;
                self.lyrics_follow = false;
            }
            Focus::Sidebar => self.playlist_sel = 0,
            _ => {
                let height = self.hits.rows.height as usize;
                let idx = self.page_idx;
                if self.pages[idx].kind == PageKind::Help {
                    self.pages[idx].offset = 0;
                    return;
                }
                self.pages[idx].to_top();
                self.pages[idx].ensure_visible(height);
            }
        }
    }

    fn move_bottom(&mut self) {
        match self.focus {
            Focus::Sidebar => self.playlist_sel = self.playlists.len().saturating_sub(1),
            Focus::Lyrics => {
                self.lyrics_scroll = self.lyrics.len().saturating_sub(1);
                self.lyrics_follow = false;
            }
            _ => {
                let height = self.hits.rows.height as usize;
                let idx = self.page_idx;
                if self.pages[idx].kind == PageKind::Help {
                    self.pages[idx].offset = self.help_max_offset();
                    return;
                }
                self.pages[idx].to_bottom();
                self.pages[idx].ensure_visible(height);
            }
        }
    }

    fn cursor_to_playing(&mut self) {
        let Some(track) = self.current.clone() else {
            self.toast("Nothing is playing");
            return;
        };
        let page = self.current_page().clone();
        let visible = page.visible();
        if let Some(pos) = visible.iter().position(|&i| {
            page.items[i]
                .track
                .as_ref()
                .map(|t| t.video_id == track.video_id)
                .unwrap_or(false)
        }) {
            let height = self.hits.rows.height as usize;
            let idx = self.page_idx;
            self.pages[idx].sel = pos;
            self.pages[idx].ensure_visible(height);
        } else {
            self.toast("Playing track is not in this list");
        }
    }

    // ── Marks ─────────────────────────────────────────────────────────

    fn toggle_mark(&mut self) {
        let Some(item) = self.current_page().selected_item().cloned() else {
            return;
        };
        let Some(video_id) = item.video_id else {
            return;
        };
        if !self.marks.remove(&video_id) {
            self.marks.insert(video_id.clone());
        }
        self.mark_anchor = Some(video_id);
    }

    fn mark_range(&mut self) {
        let page = self.current_page().clone();
        let visible = page.visible();
        let sel_item = page.selected_item().cloned();
        let anchor = self.mark_anchor.clone();
        let (Some(anchor), Some(sel_item)) = (anchor, sel_item) else {
            self.toggle_mark();
            return;
        };
        let start = visible
            .iter()
            .position(|&i| page.items[i].video_id.as_deref() == Some(anchor.as_str()));
        let Some(start) = start else {
            self.toggle_mark();
            return;
        };
        let end = page.sel.min(visible.len().saturating_sub(1));
        let (lo, hi) = if start <= end {
            (start, end)
        } else {
            (end, start)
        };
        for &idx in &visible[lo..=hi] {
            let item = &page.items[idx];
            if let Some(id) = &item.video_id {
                if item.kind == Some(ItemKind::Song) || item.kind == Some(ItemKind::Video) {
                    self.marks.insert(id.clone());
                }
            }
        }
        let _ = sel_item;
    }

    fn marked_tracks(&self) -> Vec<Track> {
        let page = self.current_page();
        page.items
            .iter()
            .filter(|item| {
                item.video_id
                    .as_ref()
                    .map(|id| self.marks.contains(id))
                    .unwrap_or(false)
            })
            .filter_map(|item| item.track.clone())
            .collect()
    }

    // ── Popups ────────────────────────────────────────────────────────

    fn open_actions(&mut self) {
        if self.context_track().is_none() {
            self.toast("Nothing selected");
            return;
        }
        self.popup = Some(Popup {
            kind: PopupKind::Actions,
            sel: 0,
        });
    }

    fn open_playlist_picker(&mut self) {
        if !self.api.is_signed_in() {
            self.toast("Sign in with `ytm setup` to add to playlists");
            return;
        }
        if self.playlists.is_empty() {
            self.load_playlists();
            self.toast("Loading playlists…");
            return;
        }
        self.popup = Some(Popup {
            kind: PopupKind::Playlists,
            sel: 0,
        });
    }

    fn handle_popup_key(&mut self, event: KeyEvent) {
        let Some(popup) = self.popup.clone() else {
            return;
        };
        let len = match popup.kind {
            PopupKind::Actions => ACTIONS.len(),
            PopupKind::Playlists => self.playlists.len(),
        };
        match event.code {
            KeyCode::Esc | KeyCode::Char('q') => self.popup = None,
            KeyCode::Down | KeyCode::Char('j') => {
                if len > 0 {
                    if let Some(p) = self.popup.as_mut() {
                        p.sel = (p.sel + 1).min(len - 1);
                    }
                }
            }
            KeyCode::Up | KeyCode::Char('k') => {
                if let Some(p) = self.popup.as_mut() {
                    p.sel = p.sel.saturating_sub(1);
                }
            }
            KeyCode::Enter => {
                self.popup = None;
                match popup.kind {
                    PopupKind::Actions => self.run_action(popup.sel),
                    PopupKind::Playlists => self.add_marked_to_playlist(popup.sel),
                }
            }
            _ => {}
        }
    }

    fn run_action(&mut self, index: usize) {
        match index {
            0 => self.play_selected(),
            1 => self.add_to_queue(true),
            2 => self.add_to_queue(false),
            3 => {
                if let Some(track) = self.context_track() {
                    self.start_radio(track);
                }
            }
            4 => self.toggle_rating(),
            5 => self.open_playlist_picker(),
            6 => self.download_current(),
            _ => {}
        }
    }

    fn add_marked_to_playlist(&mut self, playlist_index: usize) {
        let Some(playlist) = self.playlists.get(playlist_index).cloned() else {
            return;
        };
        let mut tracks = self.marked_tracks();
        if tracks.is_empty() {
            if let Some(track) = self.context_track() {
                tracks.push(track);
            }
        }
        if tracks.is_empty() {
            return;
        }
        let ids: Vec<String> = tracks.into_iter().map(|t| t.video_id).collect();
        let count = ids.len();
        let api = Arc::clone(&self.api);
        let tx = self.tx.clone();
        let playlist_id = playlist.id.clone();
        self.toast(format!("Adding {count} track(s) to {}…", playlist.title));
        thread::spawn(move || {
            let result = api
                .add_playlist_items(&playlist_id, &ids)
                .map(|_| format!("Added {count} track(s) to playlist"))
                .map_err(|e| e.to_string());
            match result {
                Ok(message) => {
                    let _ = tx.send(Event::Toast {
                        message,
                        error: false,
                    });
                }
                Err(message) => {
                    let _ = tx.send(Event::Toast {
                        message,
                        error: true,
                    });
                }
            }
        });
        self.marks.clear();
    }

    fn download_current(&mut self) {
        let Some(track) = self.context_track() else {
            self.toast("No track selected");
            return;
        };
        if self.downloading.contains(&track.video_id) {
            return;
        }
        let settings = self.settings.clone();
        let resolver = Arc::clone(&self.resolver);
        let tx = self.tx.clone();
        let video_id = track.video_id.clone();
        self.downloading.insert(video_id.clone());
        self.toast(format!("Downloading {}…", track.title));
        thread::spawn(move || {
            let result = (|| -> Result<PathBuf, String> {
                let info = resolver
                    .resolve_with_fallback(&video_id)
                    .map_err(|e| e.to_string())?;
                let ext = if info.mime.contains("webm") {
                    "webm"
                } else {
                    "m4a"
                };
                let cache = CacheManager::open(&settings).map_err(|e| e.to_string())?;
                cache
                    .download(&video_id, &info.url, ext)
                    .map_err(|e| e.to_string())
            })();
            let _ = tx.send(Event::Download { video_id, result });
        });
    }

    // ── IPC ───────────────────────────────────────────────────────────

    fn handle_ipc(&mut self, req: IpcRequest) {
        match req.command.as_str() {
            "play" => {
                if self.loaded {
                    if let Some(mpv) = &self.mpv {
                        let _ = mpv.set_pause(false);
                    }
                    self.paused = false;
                } else {
                    self.play_pause();
                }
                let _ = req.reply.send(json!({"ok": true}));
            }
            "pause" => {
                if self.loaded {
                    if let Some(mpv) = &self.mpv {
                        let _ = mpv.set_pause(true);
                    }
                    self.paused = true;
                }
                let _ = req.reply.send(json!({"ok": true}));
            }
            "next" => {
                let ok = self.queue.advance();
                let _ = req.reply.send(json!({"ok": true}));
                if ok {
                    self.play_current();
                } else {
                    self.toast("End of queue");
                }
            }
            "prev" => {
                let ok = self.queue.retreat();
                let _ = req.reply.send(json!({"ok": true}));
                if ok {
                    self.play_current();
                }
            }
            "seek" => {
                let offset = req
                    .args
                    .get("offset")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                match parse_seek(offset) {
                    Some(target) => {
                        self.seek(target);
                        let _ = req.reply.send(json!({"ok": true}));
                    }
                    None => {
                        let _ = req.reply.send(
                            json!({"ok": false, "error": format!("invalid offset: {offset}")}),
                        );
                    }
                }
            }
            "now" => {
                let data = if let Some(track) = &self.current {
                    json!({
                        "track": track,
                        "position": self.position,
                        "duration": self.duration,
                        "is_playing": self.loaded && !self.paused,
                        "is_paused": self.paused,
                    })
                } else {
                    Value::Null
                };
                let _ = req.reply.send(json!({"ok": true, "data": data}));
            }
            "status" => {
                let _ = req.reply.send(json!({"ok": true, "data": {
                    "track": self.current,
                    "is_playing": self.loaded && !self.paused,
                    "is_paused": self.paused,
                    "volume": self.volume,
                    "position": self.position,
                    "duration": self.duration,
                    "repeat": self.queue.repeat.label(),
                    "shuffle": self.queue.shuffle,
                    "queue_length": self.queue.len(),
                }}));
            }
            "queue" => {
                let _ = req.reply.send(json!({"ok": true, "data": {
                    "tracks": self.queue.tracks(),
                    "current_index": self.queue.current_index().map(|i| i as i64).unwrap_or(-1),
                    "length": self.queue.len(),
                    "repeat": self.queue.repeat.label(),
                    "shuffle": self.queue.shuffle,
                }}));
            }
            "queue_add" => {
                let video_id = req
                    .args
                    .get("video_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if video_id.is_empty() {
                    let _ = req
                        .reply
                        .send(json!({"ok": false, "error": "missing video_id"}));
                    return;
                }
                let api = Arc::clone(&self.api);
                let tx = self.tx.clone();
                let reply = req.reply;
                thread::spawn(move || {
                    let result = api.track_by_id(&video_id).map_err(|e| e.to_string());
                    let _ = tx.send(Event::QueueAdd { reply, result });
                });
            }
            "queue_clear" => {
                self.queue.clear();
                self.refresh_queue_pages();
                let _ = req.reply.send(json!({"ok": true}));
            }
            "like" | "dislike" | "unlike" => {
                if !self.api.is_signed_in() {
                    let _ = req
                        .reply
                        .send(json!({"ok": false, "error": "not signed in"}));
                    return;
                }
                let rating = match req.command.as_str() {
                    "like" => "LIKE",
                    "dislike" => "DISLIKE",
                    _ => "INDIFFERENT",
                };
                self.rate(rating);
                let _ = req.reply.send(json!({"ok": true}));
            }
            "play_index" => {
                let Some(index) = req.args.get("index").and_then(|v| v.as_i64()) else {
                    let _ = req
                        .reply
                        .send(json!({"ok": false, "error": "invalid index"}));
                    return;
                };
                if index < 0 || index as usize >= self.queue.len() {
                    let _ = req
                        .reply
                        .send(json!({"ok": false, "error": format!("invalid index: {index}")}));
                    return;
                }
                self.queue.jump_to_visible(index as usize);
                let _ = req.reply.send(json!({"ok": true}));
                self.play_current();
            }
            _ => {
                let _ = req.reply.send(
                    json!({"ok": false, "error": format!("unknown command: {}", req.command)}),
                );
            }
        }
    }

    // ── Worker events ─────────────────────────────────────────────────

    pub fn handle_event(&mut self, event: Event) {
        match event {
            Event::Key(key) => self.on_key(key),
            Event::Mouse(mouse) => self.handle_mouse(mouse),
            Event::Mpv(event) => self.handle_mpv(event),
            Event::Playlists(result) => match result {
                Ok(playlists) => {
                    self.playlists = playlists;
                    self.playlist_status.clear();
                    self.playlist_sel = 0;
                    if self.current_page().kind == PageKind::Library
                        && self.current_page().items.is_empty()
                        && !self.playlists.is_empty()
                    {
                        let id = self.current_page().id;
                        self.load_playlist_into(id, 0);
                    }
                }
                Err(err) => {
                    crate::config::log(&format!("playlists failed: {err}"));
                    self.playlist_status = err;
                }
            },
            Event::Page { id, result } => {
                self.update_page(id, |page| {
                    page.loading = false;
                    match result {
                        Ok(data) => {
                            page.error = None;
                            if !data.title.is_empty() {
                                page.title = data.title;
                            }
                            page.subtitle = data.subtitle;
                            page.description = data.description;
                            page.context_id = data.context_id.or_else(|| page.context_id.clone());
                            if page.kind == PageKind::Queue {
                                return;
                            }
                            page.items = data.items;
                            if page.items.is_empty() {
                                page.error = Some("Nothing here".into());
                            }
                            page.sel = 0;
                            page.offset = 0;
                        }
                        Err(err) => {
                            page.error = Some(err);
                        }
                    }
                });
            }
            Event::Search { id, result } => {
                let mut result_count = 0usize;
                let mut succeeded = false;
                self.update_page(id, |page| {
                    page.loading = false;
                    match result {
                        Ok(items) => {
                            result_count = items.len();
                            succeeded = true;
                            page.error = if items.is_empty() {
                                Some("No results".into())
                            } else {
                                None
                            };
                            page.items = items;
                            page.sel = 0;
                            page.offset = 0;
                            page.subtitle = format!("{} results", page.items.len());
                        }
                        Err(err) => page.error = Some(err),
                    }
                });
                if succeeded {
                    if let Some(page) = self.pages.iter().find(|p| p.id == id) {
                        let filter = SearchFilter::all()
                            .get(page.search_filter)
                            .copied()
                            .unwrap_or(SearchFilter::Songs);
                        if let Some(history) = &self.history {
                            let _ = history.log_search(&page.query, filter.label(), result_count);
                        }
                    }
                }
            }
            Event::Stream {
                attempt,
                video_id,
                result,
            } => {
                self.resolving.remove(&video_id);
                if attempt != self.attempt {
                    return;
                }
                match result {
                    Ok(info) => {
                        self.stream_cache.insert(
                            video_id,
                            CachedUrl {
                                url: info.url.clone(),
                                at: Instant::now(),
                            },
                        );
                        self.load_url(&info.url, attempt);
                    }
                    Err(err) => {
                        if self.resolve_retries == 0 {
                            self.resolve_retries = 1;
                            if let Some(track) = self.current.clone() {
                                self.resolve_for(track, attempt);
                            }
                        } else {
                            self.loading = false;
                            self.status_message = Some(format!("Playback failed: {err}"));
                            self.error_toast(format!("Playback failed: {err}"));
                        }
                    }
                }
            }
            Event::Prefetch { video_id, result } => {
                self.resolving.remove(&video_id);
                if let Ok(info) = result {
                    self.stream_cache.insert(
                        video_id,
                        CachedUrl {
                            url: info.url,
                            at: Instant::now(),
                        },
                    );
                }
            }
            Event::Lyrics {
                video_id,
                lines,
                source,
                error,
            } => {
                if self.current.as_ref().map(|t| t.video_id.as_str()) != Some(video_id.as_str()) {
                    return;
                }
                self.lyrics_pending = false;
                self.lyrics = lines;
                self.lyrics_source = source;
                self.lyrics_error = error;
                self.lyrics_scroll = 0;
                self.lyrics_follow = true;
            }
            Event::Art { video_id, art } => {
                self.art_pending = false;
                if self.current.as_ref().map(|t| t.video_id.as_str()) == Some(video_id.as_str()) {
                    if art.is_some() {
                        self.art_for(video_id);
                    }
                    self.art = art;
                }
            }
            Event::Autoplay { generation, result } => {
                self.autoplay_pending = false;
                if generation != self.autoplay_generation {
                    return;
                }
                match result {
                    Ok(tracks) => {
                        self.append_autoplay(tracks);
                    }
                    Err(err) => {
                        self.status_message = Some("Queue ended".into());
                        self.error_toast(format!("Autoplay failed: {err}"));
                    }
                }
            }
            Event::Radio { generation, result } => {
                if generation != self.radio_generation {
                    return;
                }
                match result {
                    Ok(tracks) => {
                        let existing: HashSet<String> = self
                            .queue
                            .tracks()
                            .iter()
                            .map(|t| t.video_id.clone())
                            .collect();
                        let add: Vec<Track> = tracks
                            .into_iter()
                            .filter(|t| !existing.contains(&t.video_id))
                            .collect();
                        if add.is_empty() {
                            self.status_message =
                                Some("Radio returned no additional tracks".into());
                            self.error_toast("Radio returned no additional tracks");
                        } else {
                            self.queue.add_multiple_autoplay(add);
                            self.refresh_queue_pages();
                            self.toast("Radio queue ready");
                        }
                    }
                    Err(err) => self.error_toast(format!("Radio failed: {err}")),
                }
            }
            Event::Rate(result) => {
                if let Err(err) = result {
                    self.error_toast(format!("Rating failed: {err}"));
                }
            }
            Event::Toast { message, error } => {
                if !message.is_empty() {
                    if error {
                        self.error_toast(message);
                    } else {
                        self.toast(message);
                    }
                }
            }
            Event::Download { video_id, result } => {
                self.downloading.remove(&video_id);
                match result {
                    Ok(path) => self.toast(format!("Saved: {}", path.display())),
                    Err(err) => self.error_toast(format!("Download failed: {err}")),
                }
            }
            Event::QueueAdd { reply, result } => {
                match result {
                    Ok(track) => {
                        self.queue.add(track);
                        self.refresh_queue_pages();
                        let _ = reply.send(json!({"ok": true}));
                    }
                    Err(err) => {
                        let _ = reply.send(json!({"ok": false, "error": format!("failed to resolve track: {err}")}));
                    }
                }
            }
            Event::Ipc(req) => self.handle_ipc(req),
        }
    }

    fn append_autoplay(&mut self, tracks: Vec<Track>) {
        let existing: HashSet<String> = self
            .queue
            .tracks()
            .iter()
            .map(|t| t.video_id.clone())
            .collect();
        let now_playing = self.current.as_ref().map(|t| t.video_id.clone());
        let add: Vec<Track> = tracks
            .into_iter()
            .filter(|t| {
                !existing.contains(&t.video_id)
                    && Some(&t.video_id) != now_playing.as_ref()
                    && !self.queue.is_dismissed_autoplay(&t.video_id)
            })
            .take(25)
            .collect();
        if add.is_empty() {
            self.status_message = Some("Queue ended".into());
            return;
        }
        let first_new = add.first().map(|t| t.video_id.clone());
        self.queue.add_multiple_autoplay(add);
        self.refresh_queue_pages();
        if let Some(new_id) = first_new {
            if let Some(index) = self
                .queue
                .visible_entries()
                .iter()
                .position(|(_, track, _)| track.video_id == new_id)
            {
                self.queue.jump_to_visible(index);
                self.play_current();
            }
        }
    }

    fn help_max_offset(&self) -> usize {
        let rows = ALL_ACTIONS
            .iter()
            .filter(|action| !self.keymap.display_keys(**action).is_empty())
            .count();
        // Leave room for the footer hint line so the bottom of help shows a
        // full screen instead of a single trailing row.
        let height = self.hits.rows.height.max(1) as usize;
        rows.saturating_sub(height.saturating_sub(1))
    }

    fn handle_mpv(&mut self, event: MpvEvent) {
        match event {
            MpvEvent::Position(pos) => {
                if !self.loaded {
                    return;
                }
                let delta = pos - self.last_position;
                if delta > 0.0 && delta < 5.0 {
                    self.listened += delta;
                }
                self.last_position = pos;
                self.position = pos;
                if let Some(sync) = &self.history_sync {
                    sync.position(pos);
                }
                if self.lyrics_follow {
                    if let Some(current) = lyrics::current_line(&self.lyrics, pos) {
                        let height = self.hits.lys_height.max(1) as usize;
                        if current + 2 >= self.lyrics_scroll + height {
                            self.lyrics_scroll = (current + 3).saturating_sub(height);
                        } else if current < self.lyrics_scroll + 1 {
                            self.lyrics_scroll = current.saturating_sub(1);
                        }
                    }
                }
                if self.position as u64 % 15 == 0 {
                    self.record_resume();
                }
            }
            MpvEvent::Duration(duration) => {
                if duration > 0.0 {
                    self.duration = duration;
                }
            }
            MpvEvent::Pause(paused) => {
                if self.loaded {
                    self.paused = paused;
                    if let Some(sync) = &self.history_sync {
                        sync.set_paused(paused);
                    }
                }
            }
            MpvEvent::FileLoaded => {
                if let Some(pos) = self.pending_resume_position.take() {
                    if let Some(mpv) = &self.mpv {
                        let _ = mpv.seek_absolute(pos);
                    }
                }
                self.start_history_sync();
            }
            MpvEvent::Idle => {}
            MpvEvent::Volume(volume) => {
                self.volume = volume.clamp(0.0, 100.0) as u8;
            }
            MpvEvent::EndFile { reason } => {
                self.handle_track_end(&reason);
            }
            MpvEvent::Closed(message) => {
                self.stop_history_sync();
                self.mpv = None;
                self.loaded = false;
                self.loading = false;
                if self.current.is_some() {
                    self.error_toast(format!("Playback stopped: {message}"));
                }
            }
        }
    }

    fn handle_track_end(&mut self, reason: &str) {
        if !self.loaded {
            return;
        }
        if reason != "eof" && reason != "error" {
            return;
        }
        self.loaded = false;
        self.finalize_history();
        if reason == "error" {
            if self.resolve_retries == 0 {
                self.resolve_retries = 1;
                if let Some(track) = self.current.clone() {
                    self.stream_cache.remove(&track.video_id);
                    self.attempt += 1;
                    self.loading = true;
                    self.status_message = Some("Retrying…".into());
                    self.resolve_for(track, self.attempt);
                    return;
                }
            }
            self.toast("Stream error — skipping");
        }
        if self.queue.repeat == RepeatMode::One {
            if let Some(track) = self.current.clone() {
                self.start_track(track, false);
                return;
            }
        }
        if self.queue.advance() {
            self.play_current();
            return;
        }
        if self.settings.playback.autoplay && self.current.is_some() {
            self.autoplay_refill();
        } else {
            self.paused = true;
            self.status_message = Some("Queue ended".into());
        }
    }

    // ── Mouse ─────────────────────────────────────────────────────────

    fn handle_mouse(&mut self, mouse: MouseEvent) {
        let x = mouse.column;
        let y = mouse.row;
        let in_rect = |r: Rect| {
            r.width > 0
                && r.height > 0
                && x >= r.x
                && x < r.x + r.width
                && y >= r.y
                && y < r.y + r.height
        };
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                if in_rect(self.hits.header_back) {
                    self.back();
                } else if in_rect(self.hits.header_forward) {
                    self.forward();
                } else if in_rect(self.hits.header_sidebar) {
                    self.sidebar_visible = !self.sidebar_visible;
                } else if in_rect(self.hits.header_lyrics) {
                    self.lyrics_visible = !self.lyrics_visible;
                } else if in_rect(self.hits.progress) {
                    if self.duration > 0.0 && self.hits.progress.width > 1 {
                        let ratio = (x.saturating_sub(self.hits.progress.x)) as f64
                            / (self.hits.progress.width.saturating_sub(1)) as f64;
                        self.seek(SeekTarget::Absolute(ratio * self.duration));
                    }
                } else if in_rect(self.hits.heart) {
                    self.toggle_rating();
                } else if in_rect(self.hits.shuffle) {
                    self.dispatch(Action::Shuffle, 1);
                } else if in_rect(self.hits.repeat) {
                    self.dispatch(Action::Repeat, 1);
                } else if in_rect(self.hits.volume) {
                    if self.volume == 0 {
                        self.toggle_mute();
                    } else {
                        self.toggle_mute();
                    }
                } else if in_rect(self.hits.search_input) {
                    self.focus = Focus::SearchInput;
                    self.current_page_mut().search_editing = true;
                } else if in_rect(self.hits.rows) {
                    let row = ((y - self.hits.rows.y) / self.hits.row_step.max(1)) as usize;
                    let index = self.hits.row_offset + row;
                    let visible = self.current_page().visible();
                    if let Some(&item_index) = visible.get(index) {
                        self.current_page_mut().sel = index;
                        self.focus = Focus::Main;
                        let now = Instant::now();
                        let double = self
                            .last_click
                            .map(|(lx, ly, at)| {
                                lx == x && ly == y && at.elapsed() < Duration::from_millis(400)
                            })
                            .unwrap_or(false);
                        self.last_click = Some((x, y, now));
                        if double {
                            let _ = item_index;
                            self.play_selected();
                        }
                    }
                } else if in_rect(self.hits.sidebar) {
                    let row =
                        (y.saturating_sub(self.hits.sidebar.y)) as usize + self.hits.sidebar_offset;
                    if row < self.playlists.len() {
                        self.playlist_sel = row;
                        self.focus = Focus::Sidebar;
                    }
                }
            }
            MouseEventKind::ScrollDown => {
                if in_rect(self.hits.rows) {
                    self.move_selection(1, 3);
                } else if in_rect(self.hits.sidebar) {
                    self.playlist_sel =
                        (self.playlist_sel + 1).min(self.playlists.len().saturating_sub(1));
                } else if in_rect(self.hits.progress) {
                    self.seek_by(5.0);
                } else if in_rect(self.hits.volume) {
                    self.set_volume(self.volume as i32 - 5);
                }
            }
            MouseEventKind::ScrollUp => {
                if in_rect(self.hits.rows) {
                    self.move_selection(-1, 3);
                } else if in_rect(self.hits.sidebar) {
                    self.playlist_sel = self.playlist_sel.saturating_sub(1);
                } else if in_rect(self.hits.progress) {
                    self.seek_by(-5.0);
                } else if in_rect(self.hits.volume) {
                    self.set_volume(self.volume as i32 + 5);
                }
            }
            _ => {}
        }
    }

    // ── Periodic ──────────────────────────────────────────────────────

    pub fn tick(&mut self) {
        if let Some((_, until)) = &self.toast {
            if Instant::now() >= *until {
                self.toast = None;
            }
        }
        if self.last_save.elapsed() > Duration::from_secs(30) {
            self.save_session();
        }
    }

    pub fn poll_interval(&self) -> Duration {
        if self.loading || self.loaded {
            Duration::from_millis(80)
        } else {
            Duration::from_millis(350)
        }
    }

    fn art_for(&mut self, video_id: String) {
        self.art_video = Some(video_id);
    }
}

fn rand_index(len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as usize)
        .unwrap_or(0);
    (nanos ^ (nanos >> 16)) % len
}
