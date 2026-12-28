//! Vim-style keymap with multi-key sequences, count prefixes handled by the app,
//! and `keymap.toml` overrides compatible with the Python original.

use std::collections::HashMap;
use std::fs;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::config::keymap_file;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    Quit,
    PlayPause,
    Next,
    Previous,
    LikeToggle,
    RandomTrack,
    VolumeUp,
    VolumeDown,
    Mute,
    SeekForward,
    SeekBack,
    SeekStart,
    Down,
    Up,
    PageDown,
    PageUp,
    Top,
    Bottom,
    Select,
    GoLibrary,
    GoSearch,
    GoBrowse,
    GoLiked,
    GoRecent,
    GoRecap,
    GoQueue,
    GoAlbum,
    GoCurrent,
    ToggleLyrics,
    ToggleSidebar,
    ToggleAlbumArt,
    ChangeTheme,
    Help,
    FocusSidebar,
    FocusMain,
    CycleFocus,
    TabNext,
    TabPrev,
    PlayNext,
    AddQueue,
    Remove,
    MoveDown,
    MoveUp,
    Discovery,
    ActionsMenu,
    Filter,
    Repeat,
    Shuffle,
    Transliteration,
    SortTitle,
    SortArtist,
    SortAlbum,
    SortDuration,
    SortReverse,
    Back,
    Forward,
    ChartRegion,
    Mark,
    MarkRange,
    ClearMarks,
    AddPlaylist,
}

pub const ALL_ACTIONS: &[Action] = &[
    Action::Quit,
    Action::PlayPause,
    Action::Next,
    Action::Previous,
    Action::LikeToggle,
    Action::RandomTrack,
    Action::VolumeUp,
    Action::VolumeDown,
    Action::Mute,
    Action::SeekForward,
    Action::SeekBack,
    Action::SeekStart,
    Action::Down,
    Action::Up,
    Action::PageDown,
    Action::PageUp,
    Action::Top,
    Action::Bottom,
    Action::Select,
    Action::GoLibrary,
    Action::GoSearch,
    Action::GoBrowse,
    Action::GoLiked,
    Action::GoRecent,
    Action::GoRecap,
    Action::GoQueue,
    Action::GoAlbum,
    Action::GoCurrent,
    Action::ToggleLyrics,
    Action::ToggleSidebar,
    Action::ToggleAlbumArt,
    Action::ChangeTheme,
    Action::Help,
    Action::FocusSidebar,
    Action::FocusMain,
    Action::CycleFocus,
    Action::TabNext,
    Action::TabPrev,
    Action::PlayNext,
    Action::AddQueue,
    Action::Remove,
    Action::MoveDown,
    Action::MoveUp,
    Action::Discovery,
    Action::ActionsMenu,
    Action::Filter,
    Action::Repeat,
    Action::Shuffle,
    Action::Transliteration,
    Action::SortTitle,
    Action::SortArtist,
    Action::SortAlbum,
    Action::SortDuration,
    Action::SortReverse,
    Action::Back,
    Action::Forward,
    Action::ChartRegion,
    Action::Mark,
    Action::MarkRange,
    Action::ClearMarks,
    Action::AddPlaylist,
];

pub fn action_name(action: Action) -> &'static str {
    match action {
        Action::Quit => "quit",
        Action::PlayPause => "play_pause",
        Action::Next => "next",
        Action::Previous => "previous",
        Action::LikeToggle => "like_toggle",
        Action::RandomTrack => "random_track",
        Action::VolumeUp => "volume_up",
        Action::VolumeDown => "volume_down",
        Action::Mute => "mute",
        Action::SeekForward => "seek_forward",
        Action::SeekBack => "seek_back",
        Action::SeekStart => "seek_start",
        Action::Down => "down",
        Action::Up => "up",
        Action::PageDown => "page_down",
        Action::PageUp => "page_up",
        Action::Top => "top",
        Action::Bottom => "bottom",
        Action::Select => "select",
        Action::GoLibrary => "go_library",
        Action::GoSearch => "go_search",
        Action::GoBrowse => "go_browse",
        Action::GoLiked => "go_liked",
        Action::GoRecent => "go_recent",
        Action::GoRecap => "go_recap",
        Action::GoQueue => "go_queue",
        Action::GoAlbum => "go_album",
        Action::GoCurrent => "go_current",
        Action::ToggleLyrics => "toggle_lyrics",
        Action::ToggleSidebar => "toggle_sidebar",
        Action::ToggleAlbumArt => "toggle_album_art",
        Action::ChangeTheme => "change_theme",
        Action::Help => "help",
        Action::FocusSidebar => "focus_sidebar",
        Action::FocusMain => "focus_main",
        Action::CycleFocus => "cycle_focus",
        Action::TabNext => "tab_next",
        Action::TabPrev => "tab_prev",
        Action::PlayNext => "play_next",
        Action::AddQueue => "add_queue",
        Action::Remove => "remove",
        Action::MoveDown => "move_down",
        Action::MoveUp => "move_up",
        Action::Discovery => "discovery",
        Action::ActionsMenu => "actions_menu",
        Action::Filter => "filter",
        Action::Repeat => "repeat",
        Action::Shuffle => "shuffle",
        Action::Transliteration => "transliteration",
        Action::SortTitle => "sort_title",
        Action::SortArtist => "sort_artist",
        Action::SortAlbum => "sort_album",
        Action::SortDuration => "sort_duration",
        Action::SortReverse => "sort_reverse",
        Action::Back => "back",
        Action::Forward => "forward",
        Action::ChartRegion => "chart_region",
        Action::Mark => "mark",
        Action::MarkRange => "mark_range",
        Action::ClearMarks => "clear_marks",
        Action::AddPlaylist => "add_playlist",
    }
}

pub fn action_from_name(name: &str) -> Option<Action> {
    ALL_ACTIONS
        .iter()
        .copied()
        .find(|a| action_name(*a) == name)
}

pub fn action_label(action: Action) -> &'static str {
    match action {
        Action::Quit => "Quit",
        Action::PlayPause => "Play/Pause",
        Action::Next => "Next Track",
        Action::Previous => "Previous Track",
        Action::LikeToggle => "Like Toggle",
        Action::RandomTrack => "Random Track",
        Action::VolumeUp => "Volume Up",
        Action::VolumeDown => "Volume Down",
        Action::Mute => "Mute",
        Action::SeekForward => "Seek Forward",
        Action::SeekBack => "Seek Back",
        Action::SeekStart => "Seek to Start",
        Action::Down => "Move Down",
        Action::Up => "Move Up",
        Action::PageDown => "Page Down",
        Action::PageUp => "Page Up",
        Action::Top => "Go to Top",
        Action::Bottom => "Go to Bottom",
        Action::Select => "Select / Play",
        Action::GoLibrary => "Go to Library",
        Action::GoSearch => "Go to Search",
        Action::GoBrowse => "Go to Browse",
        Action::GoLiked => "Go to Liked Songs",
        Action::GoRecent => "Go to Recently Played",
        Action::GoRecap => "Go to Yearly Recap",
        Action::GoQueue => "Go to Queue",
        Action::GoAlbum => "Go to Playing Album",
        Action::GoCurrent => "Cursor to Playing Track",
        Action::ToggleLyrics => "Toggle Lyrics Sidebar",
        Action::ToggleSidebar => "Toggle Playlist Sidebar",
        Action::ToggleAlbumArt => "Toggle Album Art",
        Action::ChangeTheme => "Change Theme",
        Action::Help => "Help",
        Action::FocusSidebar => "Focus Playlists",
        Action::FocusMain => "Focus Content",
        Action::CycleFocus => "Cycle Focus",
        Action::TabNext => "Next Section",
        Action::TabPrev => "Previous Section",
        Action::PlayNext => "Play Next",
        Action::AddQueue => "Add to Queue",
        Action::Remove => "Remove from Queue",
        Action::MoveDown => "Move Queue Track Down",
        Action::MoveUp => "Move Queue Track Up",
        Action::Discovery => "Discovery Mix",
        Action::ActionsMenu => "Track Actions",
        Action::Filter => "Filter List",
        Action::Repeat => "Cycle Repeat",
        Action::Shuffle => "Toggle Shuffle",
        Action::Transliteration => "Toggle Transliteration",
        Action::SortTitle => "Sort by Title",
        Action::SortArtist => "Sort by Artist",
        Action::SortAlbum => "Sort by Album",
        Action::SortDuration => "Sort by Duration",
        Action::SortReverse => "Reverse Sort",
        Action::Back => "Go Back",
        Action::Forward => "Go Forward",
        Action::ChartRegion => "Chart Region",
        Action::Mark => "Mark Track",
        Action::MarkRange => "Mark Range",
        Action::ClearMarks => "Clear Marks",
        Action::AddPlaylist => "Add to Playlist",
    }
}

pub fn action_category(action: Action) -> &'static str {
    match action {
        Action::Quit | Action::Help | Action::Back | Action::Forward => "Navigate",
        Action::ChangeTheme
        | Action::ToggleLyrics
        | Action::ToggleSidebar
        | Action::ToggleAlbumArt
        | Action::Transliteration => "Display",
        _ => "Playback & Lists",
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Key {
    pub code: KeyCode,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

impl Key {
    pub fn from_event(event: &KeyEvent) -> Self {
        Self {
            code: event.code,
            ctrl: event.modifiers.contains(KeyModifiers::CONTROL),
            alt: event.modifiers.contains(KeyModifiers::ALT),
            // Terminals report printable keys inconsistently: Shift+L may
            // arrive as Char('L') with or without the SHIFT modifier. The
            // uppercase code already identifies the key, so ignore Shift for
            // character keys (named keys like BackTab still need it).
            shift: event.modifiers.contains(KeyModifiers::SHIFT)
                && !matches!(event.code, KeyCode::Char(_)),
        }
    }

    #[allow(dead_code)]
    fn plain(code: KeyCode) -> Self {
        Self {
            code,
            ctrl: false,
            alt: false,
            shift: false,
        }
    }

    #[cfg(test)]
    pub fn matches(&self, event: &KeyEvent) -> bool {
        if self.ctrl != event.modifiers.contains(KeyModifiers::CONTROL) {
            return false;
        }
        if self.alt != event.modifiers.contains(KeyModifiers::ALT) {
            return false;
        }
        // Terminals report Shift+Tab as BackTab but not always a shift modifier.
        let shift_ok = match (self.code, event.code) {
            (KeyCode::BackTab, KeyCode::BackTab) => true,
            (KeyCode::Char(c), KeyCode::Char(e)) if c.is_ascii_uppercase() => c == e,
            _ => self.shift == event.modifiers.contains(KeyModifiers::SHIFT),
        };
        if !shift_ok {
            return false;
        }
        match (self.code, event.code) {
            (KeyCode::Char(a), KeyCode::Char(b)) => {
                if self.ctrl {
                    a.eq_ignore_ascii_case(&b)
                } else {
                    a == b
                }
            }
            (a, b) => a == b,
        }
    }

    pub fn format(&self) -> String {
        let mut s = String::new();
        if self.ctrl {
            s.push_str("Ctrl+");
        }
        if self.alt {
            s.push_str("Alt+");
        }
        if self.shift {
            s.push_str("Shift+");
        }
        match self.code {
            KeyCode::Char(' ') => s.push_str("space"),
            KeyCode::Char(c) => s.push(c),
            KeyCode::Enter => s.push_str("enter"),
            KeyCode::Esc => s.push_str("esc"),
            KeyCode::Backspace => s.push_str("backspace"),
            KeyCode::BackTab => s.push_str("shift+tab"),
            KeyCode::Delete => s.push_str("delete"),
            KeyCode::Tab => s.push_str("tab"),
            KeyCode::Up => s.push_str("up"),
            KeyCode::Down => s.push_str("down"),
            KeyCode::Left => s.push_str("left"),
            KeyCode::Right => s.push_str("right"),
            KeyCode::Home => s.push_str("home"),
            KeyCode::End => s.push_str("end"),
            KeyCode::PageUp => s.push_str("pageup"),
            KeyCode::PageDown => s.push_str("pagedown"),
            KeyCode::Insert => s.push_str("insert"),
            _ => s.push('?'),
        }
        s
    }
}

pub fn parse_key(token: &str) -> Option<Key> {
    if token.is_empty() {
        return None;
    }
    let mut rest = token;
    let mut ctrl = false;
    let mut alt = false;
    let mut shift = false;
    loop {
        if let Some(r) = rest.strip_prefix("C-").or_else(|| rest.strip_prefix("c-")) {
            ctrl = true;
            rest = r;
        } else if let Some(r) = rest.strip_prefix("S-").or_else(|| rest.strip_prefix("s-")) {
            shift = true;
            rest = r;
        } else if let Some(r) = rest.strip_prefix("M-").or_else(|| rest.strip_prefix("m-")) {
            alt = true;
            rest = r;
        } else {
            break;
        }
    }
    if rest.is_empty() {
        return None;
    }
    let lower = rest.to_ascii_lowercase();
    let code = match lower.as_str() {
        "space" => KeyCode::Char(' '),
        "enter" | "return" => KeyCode::Enter,
        "escape" | "esc" => KeyCode::Esc,
        "backspace" => KeyCode::Backspace,
        "delete" | "del" => KeyCode::Delete,
        "tab" => KeyCode::Tab,
        "backtab" => KeyCode::BackTab,
        "up" => KeyCode::Up,
        "down" => KeyCode::Down,
        "left" => KeyCode::Left,
        "right" => KeyCode::Right,
        "home" => KeyCode::Home,
        "end" => KeyCode::End,
        "pageup" | "page_up" | "pgup" => KeyCode::PageUp,
        "pagedown" | "page_down" | "pgdown" => KeyCode::PageDown,
        "insert" => KeyCode::Insert,
        _ => {
            let mut chars = rest.chars();
            let c = chars.next()?;
            if chars.next().is_some() {
                return None;
            }
            KeyCode::Char(c)
        }
    };
    Some(Key {
        code,
        ctrl,
        alt,
        shift,
    })
}

pub fn parse_sequence(text: &str) -> Option<Vec<Key>> {
    let keys: Vec<Key> = text.split_whitespace().filter_map(parse_key).collect();
    if keys.is_empty() {
        None
    } else {
        Some(keys)
    }
}

#[derive(Debug, Clone)]
pub struct KeyMap {
    pub bindings: HashMap<Action, Vec<Vec<Key>>>,
}

impl Default for KeyMap {
    fn default() -> Self {
        let mut bindings = HashMap::new();
        for (action, seqs) in DEFAULT_BINDINGS {
            bindings.insert(
                *action,
                seqs.iter()
                    .filter_map(|s| parse_sequence(s))
                    .collect::<Vec<_>>(),
            );
        }
        Self { bindings }
    }
}

impl KeyMap {
    pub fn load() -> Self {
        let mut map = Self::default();
        let Ok(text) = fs::read_to_string(keymap_file()) else {
            return map;
        };
        let Ok(value) = toml::from_str::<toml::Value>(&text) else {
            return map;
        };
        let Some(keys) = value.get("keys").and_then(|v| v.as_table()) else {
            return map;
        };
        for (name, value) in keys {
            let Some(action) = action_from_name(name) else {
                continue;
            };
            let raw: Vec<String> = match value {
                toml::Value::String(s) => vec![s.clone()],
                toml::Value::Array(items) => items
                    .iter()
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect(),
                _ => continue,
            };
            let seqs: Vec<Vec<Key>> = raw.iter().filter_map(|s| parse_sequence(s)).collect();
            if !seqs.is_empty() {
                map.bindings.insert(action, seqs);
            }
        }
        map
    }

    pub fn keys_for(&self, action: Action) -> Vec<Vec<Key>> {
        self.bindings.get(&action).cloned().unwrap_or_default()
    }

    pub fn display_keys(&self, action: Action) -> String {
        let mut all: Vec<String> = self
            .keys_for(action)
            .iter()
            .map(|seq| seq.iter().map(|k| k.format()).collect::<Vec<_>>().join(" "))
            .collect();
        all.dedup();
        all.join(" / ")
    }

    /// Exact sequence match. Iterates in a stable order so duplicate bindings
    /// resolve deterministically.
    pub fn lookup(&self, sequence: &[Key]) -> Option<Action> {
        let mut best: Option<(usize, Action)> = None;
        for (action, seqs) in &self.bindings {
            for seq in seqs {
                if seq.as_slice() == sequence {
                    let priority = ALL_ACTIONS
                        .iter()
                        .position(|a| a == action)
                        .unwrap_or(usize::MAX);
                    if best.map(|(p, _)| priority < p).unwrap_or(true) {
                        best = Some((priority, *action));
                    }
                }
            }
        }
        best.map(|(_, a)| a)
    }

    pub fn is_prefix(&self, sequence: &[Key]) -> bool {
        if sequence.is_empty() {
            return false;
        }
        self.bindings.values().flatten().any(|seq| {
            seq.len() > sequence.len() && seq.iter().zip(sequence.iter()).all(|(a, b)| a == b)
        })
    }
}

static DEFAULT_BINDINGS: &[(Action, &[&str])] = &[
    (Action::Quit, &["q", "C-q"]),
    (Action::PlayPause, &["space"]),
    (Action::Next, &["n"]),
    (Action::Previous, &["p"]),
    (Action::LikeToggle, &["l"]),
    (Action::RandomTrack, &["."]),
    (Action::VolumeUp, &["+"]),
    (Action::VolumeDown, &["-"]),
    (Action::Mute, &["_"]),
    (Action::SeekForward, &[">"]),
    (Action::SeekBack, &["<"]),
    (Action::SeekStart, &["^"]),
    (Action::Down, &["j", "down", "C-n"]),
    (Action::Up, &["k", "up"]),
    (Action::PageDown, &["C-f", "pagedown"]),
    (Action::PageUp, &["C-b", "pageup"]),
    (Action::Top, &["g g", "home"]),
    (Action::Bottom, &["G", "end"]),
    (Action::Select, &["enter"]),
    (Action::GoLibrary, &["g l"]),
    (Action::GoSearch, &["g s"]),
    (Action::GoBrowse, &["g b"]),
    (Action::GoLiked, &["g y"]),
    (Action::GoRecent, &["g r"]),
    (Action::GoRecap, &["g R"]),
    (Action::GoQueue, &["z"]),
    (Action::GoAlbum, &["g space"]),
    (Action::GoCurrent, &["g c"]),
    (Action::ToggleLyrics, &["g L"]),
    (Action::ToggleSidebar, &["C-e"]),
    (Action::ToggleAlbumArt, &["C-a"]),
    (Action::ChangeTheme, &["C-p"]),
    (Action::Help, &["?", "C-h"]),
    (Action::FocusSidebar, &["C-w h"]),
    (Action::FocusMain, &["C-w l"]),
    (Action::CycleFocus, &["C-w w"]),
    (Action::TabNext, &["tab"]),
    (Action::TabPrev, &["S-tab"]),
    (Action::PlayNext, &["X", "C-x"]),
    (Action::AddQueue, &["Z", "C-z"]),
    (Action::Remove, &["delete", "d d"]),
    (Action::MoveDown, &["J"]),
    (Action::MoveUp, &["K"]),
    (Action::Discovery, &["D"]),
    (Action::ActionsMenu, &["a"]),
    (Action::Filter, &["/"]),
    (Action::Repeat, &["C-r"]),
    (Action::Shuffle, &["C-s"]),
    (Action::Transliteration, &["T"]),
    (Action::SortTitle, &["s t"]),
    (Action::SortArtist, &["s a"]),
    (Action::SortAlbum, &["s A"]),
    (Action::SortDuration, &["s d"]),
    (Action::SortReverse, &["s r"]),
    (Action::Back, &["backspace"]),
    (Action::Forward, &["S-backspace"]),
    (Action::ChartRegion, &["c"]),
    (Action::Mark, &["v"]),
    (Action::MarkRange, &["V"]),
    (Action::ClearMarks, &["escape"]),
    (Action::AddPlaylist, &["A"]),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sequences_and_modifiers() {
        let seq = parse_sequence("g l").unwrap();
        assert_eq!(seq.len(), 2);
        assert_eq!(seq[0].code, KeyCode::Char('g'));
        let ctrl = parse_key("C-r").unwrap();
        assert!(ctrl.ctrl);
        assert_eq!(ctrl.code, KeyCode::Char('r'));
        assert_eq!(parse_key("S-tab").unwrap().code, KeyCode::Tab);
        assert_eq!(parse_key("space").unwrap().code, KeyCode::Char(' '));
    }

    #[test]
    fn defaults_resolve_multi_key_sequences() {
        let map = KeyMap::default();
        let seq = parse_sequence("g s").unwrap();
        assert!(!map.is_prefix(&[]));
        assert!(map.is_prefix(&seq[..1]));
        assert_eq!(map.lookup(&seq), Some(Action::GoSearch));
        assert_eq!(
            map.lookup(&parse_sequence("g R").unwrap()),
            Some(Action::GoRecap)
        );
        assert_eq!(
            map.lookup(&parse_sequence("space").unwrap()),
            Some(Action::PlayPause)
        );
    }

    #[test]
    fn key_event_matching() {
        let key = parse_key("C-s").unwrap();
        let event = KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL);
        assert!(key.matches(&event));
        let plain = parse_key("s").unwrap();
        assert!(!plain.matches(&event));
        let upper = parse_key("G").unwrap();
        let shift_g = KeyEvent::new(KeyCode::Char('G'), KeyModifiers::SHIFT);
        assert!(upper.matches(&shift_g));
        assert_eq!(Key::from_event(&shift_g), upper);
        assert_eq!(
            Key::from_event(&KeyEvent::new(KeyCode::Char('L'), KeyModifiers::empty())),
            parse_key("L").unwrap()
        );
    }
}
