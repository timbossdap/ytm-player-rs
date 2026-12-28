//! Configuration, XDG paths and theming.
//!
//! Uses the same `~/.config/ytm-player` layout as the Python original, so an
//! existing auth.json / config.toml / theme.toml carries over.

use std::env;
use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};
use ratatui::style::Color;
use serde::Deserialize;

pub const APP_NAME: &str = "ytm-player";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn home_dir() -> PathBuf {
    env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

pub fn config_dir() -> PathBuf {
    if let Some(xdg) = env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        PathBuf::from(xdg).join(APP_NAME)
    } else {
        home_dir().join(".config").join(APP_NAME)
    }
}

pub fn cache_dir() -> PathBuf {
    if let Some(xdg) = env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty()) {
        PathBuf::from(xdg).join(APP_NAME)
    } else {
        home_dir().join(".cache").join(APP_NAME)
    }
}

pub fn config_file() -> PathBuf {
    config_dir().join("config.toml")
}
pub fn auth_file() -> PathBuf {
    config_dir().join("auth.json")
}
pub fn keymap_file() -> PathBuf {
    config_dir().join("keymap.toml")
}
pub fn theme_file() -> PathBuf {
    config_dir().join("theme.toml")
}
pub fn session_file() -> PathBuf {
    config_dir().join("session.json")
}
pub fn history_db() -> PathBuf {
    config_dir().join("history.db")
}
pub fn cache_db() -> PathBuf {
    cache_dir().join("cache.db")
}
pub fn audio_cache_dir() -> PathBuf {
    cache_dir().join("audio")
}
pub fn log_dir() -> PathBuf {
    config_dir().join("logs")
}
pub fn pid_file() -> PathBuf {
    config_dir().join("ytm.pid")
}

pub fn socket_path() -> PathBuf {
    if let Some(runtime) = env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
        PathBuf::from(runtime).join("ytm-player.sock")
    } else {
        config_dir().join("ytm.sock")
    }
}

pub fn ensure_dirs() -> Result<()> {
    for dir in [config_dir(), cache_dir(), audio_cache_dir(), log_dir()] {
        fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for dir in [config_dir(), cache_dir(), log_dir()] {
            let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
        }
    }
    Ok(())
}

pub fn log(msg: &str) {
    use std::io::Write;
    let _ = fs::create_dir_all(log_dir());
    if let Ok(mut f) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_dir().join("ytm.log"))
    {
        let _ = writeln!(f, "[{}] {}", now_stamp(), msg);
    }
}

fn now_stamp() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("unix:{secs}")
}

// ── Settings ────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub general: General,
    pub playback: Playback,
    pub cache: Cache,
    pub ui: Ui,
    pub lyrics: Lyrics,
    pub search: Search,
    pub yt_dlp: YtDlp,
    pub notifications: Notifications,
    pub mpris: Mpris,
    pub logging: Logging,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            general: General::default(),
            playback: Playback::default(),
            cache: Cache::default(),
            ui: Ui::default(),
            lyrics: Lyrics::default(),
            search: Search::default(),
            yt_dlp: YtDlp::default(),
            notifications: Notifications::default(),
            mpris: Mpris::default(),
            logging: Logging::default(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct General {
    pub startup_page: String,
    pub brand_account_id: String,
    pub check_for_updates: bool,
}
impl Default for General {
    fn default() -> Self {
        Self {
            startup_page: "library".into(),
            brand_account_id: String::new(),
            check_for_updates: false,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Playback {
    pub audio_quality: String,
    pub default_volume: u8,
    pub autoplay: bool,
    pub gapless: bool,
    pub seek_step: i64,
    pub api_timeout: u64,
    pub resume_on_launch: bool,
    pub history_min_listen_seconds: u64,
    pub sync_history_to_ytmusic: bool,
}
impl Default for Playback {
    fn default() -> Self {
        Self {
            audio_quality: "high".into(),
            default_volume: 80,
            autoplay: true,
            gapless: true,
            seek_step: 5,
            api_timeout: 15,
            resume_on_launch: true,
            history_min_listen_seconds: 5,
            // Opt-in: reporting plays to the account needs a signed-in session
            // and sends requests the plain local player never makes.
            sync_history_to_ytmusic: false,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Cache {
    pub enabled: bool,
    pub max_size_mb: u64,
    pub prefetch_next: Prefetch,
    pub location: String,
}
impl Default for Cache {
    fn default() -> Self {
        Self {
            enabled: true,
            max_size_mb: 1024,
            prefetch_next: Prefetch::Count(1),
            location: String::new(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum Prefetch {
    Bool(bool),
    Count(u8),
}
impl Prefetch {
    pub fn count(&self) -> u8 {
        match self {
            Prefetch::Bool(true) => 1,
            Prefetch::Bool(false) => 0,
            Prefetch::Count(n) => (*n).min(5),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Ui {
    pub theme: String,
    pub album_art: bool,
    pub progress_style: String,
    pub sidebar_width: u16,
    pub col_index: u16,
    pub col_title: u16,
    pub col_artist: u16,
    pub col_album: u16,
    pub col_duration: u16,
    pub region: String,
    pub home_shelves: u32,
    pub show_selection_info: bool,
    pub sidebar_overflow: String,
    pub show_queue_source: bool,
    pub bidi_mode: String,
}
impl Default for Ui {
    fn default() -> Self {
        Self {
            theme: "ytm-dark".into(),
            album_art: true,
            progress_style: "block".into(),
            sidebar_width: 30,
            col_index: 4,
            col_title: 0,
            col_artist: 0,
            col_album: 0,
            col_duration: 8,
            region: "ZZ".into(),
            home_shelves: 3,
            show_selection_info: true,
            sidebar_overflow: "truncate".into(),
            show_queue_source: true,
            bidi_mode: "auto".into(),
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Lyrics {
    pub transliteration: bool,
}
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Search {
    pub default_mode: String,
    pub max_history: u32,
    pub predictive: bool,
}
impl Default for Search {
    fn default() -> Self {
        Self {
            default_mode: "music".into(),
            max_history: 500,
            predictive: true,
        }
    }
}
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct YtDlp {
    pub cookies_file: String,
    pub use_session_cookies: bool,
    pub cookie_browser: String,
    pub ca_bundle: String,
    pub remote_components: String,
    pub js_runtimes: String,
}
impl Default for YtDlp {
    fn default() -> Self {
        Self {
            cookies_file: String::new(),
            use_session_cookies: false,
            cookie_browser: String::new(),
            ca_bundle: String::new(),
            remote_components: String::new(),
            js_runtimes: String::new(),
        }
    }
}
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Notifications {
    pub enabled: bool,
    pub timeout_seconds: u64,
    pub format: String,
}
impl Default for Notifications {
    fn default() -> Self {
        Self {
            enabled: true,
            timeout_seconds: 5,
            format: "{title} — {artist}".into(),
        }
    }
}
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Mpris {
    pub enabled: bool,
}
impl Default for Mpris {
    fn default() -> Self {
        Self { enabled: true }
    }
}
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Logging {
    pub level: String,
    pub max_bytes: u64,
    pub backup_count: u32,
    pub keep_crashes: u32,
}
impl Default for Logging {
    fn default() -> Self {
        Self {
            level: "WARNING".into(),
            max_bytes: 5 * 1024 * 1024,
            backup_count: 3,
            keep_crashes: 10,
        }
    }
}

impl Settings {
    pub fn load() -> Self {
        let path = config_file();
        match fs::read_to_string(&path) {
            Ok(text) => match toml::from_str::<Settings>(&text) {
                Ok(mut s) => {
                    s.playback.default_volume = s.playback.default_volume.min(100);
                    s.playback.history_min_listen_seconds =
                        s.playback.history_min_listen_seconds.min(3600);
                    s
                }
                Err(e) => {
                    log(&format!("config.toml parse error: {e}"));
                    Settings::default()
                }
            },
            Err(_) => Settings::default(),
        }
    }

    pub fn cache_path(&self) -> PathBuf {
        if self.cache.location.trim().is_empty() {
            audio_cache_dir()
        } else {
            PathBuf::from(shellexpand_home(self.cache.location.trim()))
        }
    }

    pub fn prefetch_count(&self) -> usize {
        self.cache.prefetch_next.count() as usize
    }
}

pub fn shellexpand_home(input: &str) -> String {
    if let Some(rest) = input.strip_prefix("~/") {
        return home_dir().join(rest).to_string_lossy().into_owned();
    }
    input.to_string()
}

// ── Theme ───────────────────────────────────────────────────────────────

#[derive(Clone, Debug)]
pub struct Theme {
    pub name: &'static str,
    pub background: Color,
    pub surface: Color,
    pub foreground: Color,
    pub primary: Color,
    pub secondary: Color,
    pub accent: Color,
    #[allow(dead_code)]
    pub success: Color,
    pub warning: Color,
    pub error: Color,
    pub muted: Color,
    pub border: Color,
    pub playback_bar_bg: Color,
    pub selected_item: Color,
    pub progress_filled: Color,
    pub progress_empty: Color,
    pub lyrics_played: Color,
    pub lyrics_current: Color,
    pub lyrics_upcoming: Color,
}

pub const THEME_NAMES: &[&str] = &[
    "ytm-dark",
    "ytm-light",
    "catppuccin-mocha",
    "gruvbox",
    "nord",
    "terminal",
];

pub fn theme_by_name(name: &str) -> Theme {
    let n = name.to_ascii_lowercase();
    let mut theme = match n.as_str() {
        "ytm-light" | "textual-light" | "light" => Theme {
            name: "ytm-light",
            background: rgb(0xfa, 0xfa, 0xfa),
            surface: rgb(0xe9, 0xe9, 0xe9),
            foreground: rgb(0x0f, 0x0f, 0x0f),
            primary: rgb(0xcc, 0x00, 0x00),
            secondary: rgb(0x44, 0x44, 0x44),
            accent: rgb(0xff, 0x00, 0x00),
            success: rgb(0x18, 0x80, 0x38),
            warning: rgb(0xb3, 0x6b, 0x00),
            error: rgb(0xc0, 0x39, 0x2b),
            muted: rgb(0x66, 0x66, 0x66),
            border: rgb(0xcc, 0xcc, 0xcc),
            playback_bar_bg: rgb(0xee, 0xee, 0xee),
            selected_item: rgb(0xd8, 0xd8, 0xd8),
            progress_filled: rgb(0xff, 0x00, 0x00),
            progress_empty: rgb(0xbb, 0xbb, 0xbb),
            lyrics_played: rgb(0x77, 0x77, 0x77),
            lyrics_current: rgb(0xff, 0x00, 0x00),
            lyrics_upcoming: rgb(0x22, 0x22, 0x22),
        },
        "catppuccin-mocha" | "catppuccin" => Theme {
            name: "catppuccin-mocha",
            background: rgb(0x1e, 0x1e, 0x2e),
            surface: rgb(0x31, 0x32, 0x44),
            foreground: rgb(0xcd, 0xd6, 0xf4),
            primary: rgb(0xf3, 0x8b, 0xa8),
            secondary: rgb(0xba, 0xc2, 0xde),
            accent: rgb(0xcb, 0xa6, 0xf7),
            success: rgb(0xa6, 0xe3, 0xa1),
            warning: rgb(0xf9, 0xe2, 0xaf),
            error: rgb(0xf3, 0x8b, 0xa8),
            muted: rgb(0x7f, 0x84, 0x9c),
            border: rgb(0x58, 0x5b, 0x70),
            playback_bar_bg: rgb(0x18, 0x18, 0x25),
            selected_item: rgb(0x45, 0x47, 0x5a),
            progress_filled: rgb(0xcb, 0xa6, 0xf7),
            progress_empty: rgb(0x58, 0x5b, 0x70),
            lyrics_played: rgb(0x7f, 0x84, 0x9c),
            lyrics_current: rgb(0xcb, 0xa6, 0xf7),
            lyrics_upcoming: rgb(0xba, 0xc2, 0xde),
        },
        "gruvbox" => Theme {
            name: "gruvbox",
            background: rgb(0x28, 0x28, 0x28),
            surface: rgb(0x3c, 0x38, 0x36),
            foreground: rgb(0xeb, 0xdb, 0xb2),
            primary: rgb(0xfb, 0x49, 0x34),
            secondary: rgb(0xa8, 0x99, 0x84),
            accent: rgb(0xfe, 0x80, 0x19),
            success: rgb(0xb8, 0xbb, 0x26),
            warning: rgb(0xfa, 0xbd, 0x2f),
            error: rgb(0xfb, 0x49, 0x34),
            muted: rgb(0x92, 0x83, 0x74),
            border: rgb(0x50, 0x49, 0x45),
            playback_bar_bg: rgb(0x32, 0x30, 0x2f),
            selected_item: rgb(0x50, 0x49, 0x45),
            progress_filled: rgb(0xfa, 0xbd, 0x2f),
            progress_empty: rgb(0x50, 0x49, 0x45),
            lyrics_played: rgb(0x92, 0x83, 0x74),
            lyrics_current: rgb(0xfa, 0xbd, 0x2f),
            lyrics_upcoming: rgb(0xeb, 0xdb, 0xb2),
        },
        "nord" => Theme {
            name: "nord",
            background: rgb(0x2e, 0x34, 0x40),
            surface: rgb(0x3b, 0x42, 0x52),
            foreground: rgb(0xd8, 0xde, 0xe9),
            primary: rgb(0x88, 0xc0, 0xd0),
            secondary: rgb(0xb8, 0xc3, 0xd3),
            accent: rgb(0x8f, 0xbc, 0xbb),
            success: rgb(0xa3, 0xbe, 0x8c),
            warning: rgb(0xeb, 0xcb, 0x8b),
            error: rgb(0xbf, 0x61, 0x6a),
            muted: rgb(0x7b, 0x88, 0xa1),
            border: rgb(0x4c, 0x56, 0x6a),
            playback_bar_bg: rgb(0x2b, 0x30, 0x39),
            selected_item: rgb(0x43, 0x4c, 0x5e),
            progress_filled: rgb(0x88, 0xc0, 0xd0),
            progress_empty: rgb(0x4c, 0x56, 0x6a),
            lyrics_played: rgb(0x7b, 0x88, 0xa1),
            lyrics_current: rgb(0x88, 0xc0, 0xd0),
            lyrics_upcoming: rgb(0xd8, 0xde, 0xe9),
        },
        // The terminal's own colors. `Reset` leaves the default foreground and
        // background untouched (including transparent backgrounds), and the
        // rest are ANSI palette slots, so the terminal theme decides the exact
        // shades. Secondary text is not dimmed because a dim ANSI color can
        // blend into the selected-row background on some palettes.
        "terminal" | "default" | "auto" | "ansi" => Theme {
            name: "terminal",
            background: Color::Reset,
            surface: Color::Reset,
            foreground: Color::Reset,
            primary: Color::Red,
            secondary: Color::Reset,
            accent: Color::Cyan,
            success: Color::Green,
            warning: Color::Yellow,
            error: Color::Red,
            muted: Color::Reset,
            border: Color::DarkGray,
            playback_bar_bg: Color::Reset,
            selected_item: Color::DarkGray,
            progress_filled: Color::Cyan,
            progress_empty: Color::DarkGray,
            lyrics_played: Color::DarkGray,
            lyrics_current: Color::Cyan,
            lyrics_upcoming: Color::Reset,
        },
        _ => Theme {
            name: "ytm-dark",
            background: rgb(0x0f, 0x0f, 0x0f),
            surface: rgb(0x1a, 0x1a, 0x1a),
            foreground: rgb(0xff, 0xff, 0xff),
            primary: rgb(0xff, 0x00, 0x00),
            secondary: rgb(0xaa, 0xaa, 0xaa),
            accent: rgb(0xff, 0x4e, 0x45),
            success: rgb(0x2e, 0xcc, 0x71),
            warning: rgb(0xf3, 0x9c, 0x12),
            error: rgb(0xe7, 0x4c, 0x3c),
            muted: rgb(0x99, 0x99, 0x99),
            border: rgb(0x33, 0x33, 0x33),
            playback_bar_bg: rgb(0x1a, 0x1a, 0x1a),
            selected_item: rgb(0x2a, 0x2a, 0x2a),
            progress_filled: rgb(0xff, 0x00, 0x00),
            progress_empty: rgb(0x55, 0x55, 0x55),
            lyrics_played: rgb(0x99, 0x99, 0x99),
            lyrics_current: rgb(0xff, 0x4e, 0x45),
            lyrics_upcoming: rgb(0xaa, 0xaa, 0xaa),
        },
    };
    apply_theme_overrides(&mut theme);
    theme
}

fn apply_theme_overrides(theme: &mut Theme) {
    let Ok(text) = fs::read_to_string(theme_file()) else {
        return;
    };
    let Ok(value) = toml::from_str::<toml::Value>(&text) else {
        return;
    };
    let Some(colors) = value.get("colors").and_then(|v| v.as_table()) else {
        return;
    };
    let get = |key: &str| colors.get(key).and_then(|v| v.as_str()).and_then(parse_hex);
    if let Some(c) = get("playback_bar_bg") {
        theme.playback_bar_bg = c;
    }
    if let Some(c) = get("selected_item") {
        theme.selected_item = c;
    }
    if let Some(c) = get("progress_filled") {
        theme.progress_filled = c;
    }
    if let Some(c) = get("progress_empty") {
        theme.progress_empty = c;
    }
    if let Some(c) = get("lyrics_played") {
        theme.lyrics_played = c;
    }
    if let Some(c) = get("lyrics_current") {
        theme.lyrics_current = c;
    }
    if let Some(c) = get("lyrics_upcoming") {
        theme.lyrics_upcoming = c;
    }
    if let Some(c) = get("active_tab") {
        theme.foreground = c;
    }
    if let Some(c) = get("inactive_tab") {
        theme.muted = c;
    }
}

pub fn rgb(r: u8, g: u8, b: u8) -> Color {
    Color::Rgb(r, g, b)
}

pub fn parse_hex(s: &str) -> Option<Color> {
    let s = s.trim().trim_start_matches('#');
    match s.len() {
        6 => {
            let r = u8::from_str_radix(&s[0..2], 16).ok()?;
            let g = u8::from_str_radix(&s[2..4], 16).ok()?;
            let b = u8::from_str_radix(&s[4..6], 16).ok()?;
            Some(Color::Rgb(r, g, b))
        }
        3 => {
            let r = u8::from_str_radix(&s[0..1].repeat(2), 16).ok()?;
            let g = u8::from_str_radix(&s[1..2].repeat(2), 16).ok()?;
            let b = u8::from_str_radix(&s[2..3].repeat(2), 16).ok()?;
            Some(Color::Rgb(r, g, b))
        }
        _ => None,
    }
}

/// Open `config.toml` in $EDITOR, matching `ytm config`.
pub fn open_config() -> Result<()> {
    ensure_dirs()?;
    let path = config_file();
    if !path.exists() {
        fs::write(&path, DEFAULT_CONFIG_COMMENT).ok();
    }
    let editor = env::var("EDITOR").ok().filter(|s| !s.trim().is_empty());
    if let Some(editor) = editor {
        let status = std::process::Command::new(editor).arg(&path).status()?;
        if !status.success() {
            anyhow::bail!("editor exited with {status}");
        }
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    {
        let _ = std::process::Command::new("xdg-open")
            .arg(config_dir())
            .status();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open")
            .arg(config_dir())
            .status();
    }
    Ok(())
}

const DEFAULT_CONFIG_COMMENT: &str =
    "# ytm-player-rs configuration\n# Every section is optional; defaults apply.\n";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_settings_sections() {
        let s: Settings = toml::from_str(
            r#"
[playback]
default_volume = 73
seek_step = 10
[cache]
prefetch_next = 3
[ui]
theme = "nord"
sidebar_width = 34
"#,
        )
        .unwrap();
        assert_eq!(s.playback.default_volume, 73);
        assert_eq!(s.playback.seek_step, 10);
        assert_eq!(s.prefetch_count(), 3);
        assert_eq!(s.ui.sidebar_width, 34);
    }

    #[test]
    fn theme_hex_and_presets() {
        assert_eq!(parse_hex("#ff4e45"), Some(Color::Rgb(255, 78, 69)));
        assert_eq!(theme_by_name("nord").name, "nord");
        assert_eq!(theme_by_name("terminal").name, "terminal");
        assert_eq!(theme_by_name("terminal").background, Color::Reset);
        assert_eq!(theme_by_name("unknown-preset").name, "ytm-dark");
    }
}
