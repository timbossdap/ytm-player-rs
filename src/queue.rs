//! Playback queue with shuffle, repeat and occurrence-level entry ids.
//!
//! Behaviour mirrors ytm-player's QueueManager: shuffle keeps the current
//! track first, adding under shuffle inserts into a random future slot,
//! "play next" inserts immediately after the current occurrence, and repeat
//! one is handled by the playback layer.

use std::collections::HashSet;

use rand::Rng;
use serde::{Deserialize, Serialize};

use crate::model::Track;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RepeatMode {
    #[default]
    Off,
    All,
    One,
}

impl RepeatMode {
    pub fn cycle(self) -> Self {
        match self {
            RepeatMode::Off => RepeatMode::All,
            RepeatMode::All => RepeatMode::One,
            RepeatMode::One => RepeatMode::Off,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            RepeatMode::Off => "off",
            RepeatMode::All => "all",
            RepeatMode::One => "one",
        }
    }
}

#[derive(Clone, Debug)]
pub struct QueueEntry {
    pub id: u64,
    pub track: Track,
    pub autoplay: bool,
}

#[derive(Clone, Debug)]
pub struct Queue {
    entries: Vec<QueueEntry>,
    /// Indices into `entries` in visible playback order.
    order: Vec<usize>,
    /// Position in `order` of the current track, if any.
    pos: Option<usize>,
    pub shuffle: bool,
    pub repeat: RepeatMode,
    next_id: u64,
    pub context_id: Option<String>,
    dismissed_autoplay: HashSet<String>,
}

impl Default for Queue {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            order: Vec::new(),
            pos: None,
            shuffle: false,
            repeat: RepeatMode::Off,
            next_id: 0,
            context_id: None,
            dismissed_autoplay: HashSet::new(),
        }
    }
}

impl Queue {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn mint_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    pub fn context_id(&self) -> Option<&str> {
        self.context_id.as_deref()
    }

    pub fn set_context(&mut self, id: Option<String>) {
        self.context_id = id;
    }

    pub fn current_index(&self) -> Option<usize> {
        self.pos
    }

    pub fn current_real_index(&self) -> Option<usize> {
        self.pos.and_then(|p| self.order.get(p).copied())
    }

    pub fn current_track(&self) -> Option<&Track> {
        self.current_real_index()
            .and_then(|real| self.entries.get(real))
            .map(|e| &e.track)
    }

    pub fn current_entry_id(&self) -> Option<u64> {
        self.current_real_index()
            .and_then(|real| self.entries.get(real))
            .map(|e| e.id)
    }

    pub fn tracks(&self) -> Vec<Track> {
        self.order
            .iter()
            .filter_map(|&i| self.entries.get(i))
            .map(|e| e.track.clone())
            .collect()
    }

    pub fn visible_entries(&self) -> Vec<(u64, Track, bool)> {
        self.order
            .iter()
            .filter_map(|&i| self.entries.get(i))
            .map(|e| (e.id, e.track.clone(), e.autoplay))
            .collect()
    }

    pub fn add(&mut self, track: Track) {
        self.add_with_autoplay(track, false);
    }

    pub fn add_with_autoplay(&mut self, track: Track, autoplay: bool) {
        let id = self.mint_id();
        let real = self.entries.len();
        self.entries.push(QueueEntry {
            id,
            track,
            autoplay,
        });
        if self.shuffle {
            let start = self.pos.map(|p| p + 1).unwrap_or(0);
            let end = self.order.len();
            let insert_at = if start < end {
                rand::thread_rng().gen_range(start..=end)
            } else {
                end
            };
            self.order.insert(insert_at, real);
        } else {
            self.order.push(real);
        }
    }

    pub fn add_multiple(&mut self, tracks: impl IntoIterator<Item = Track>) {
        for track in tracks {
            self.add(track);
        }
    }

    pub fn add_multiple_autoplay(&mut self, tracks: impl IntoIterator<Item = Track>) {
        for track in tracks {
            self.add_with_autoplay(track, true);
        }
    }

    /// Replace the queue with `tracks` and start at `start`, preserving the
    /// shuffle preference: the chosen track plays first, the rest shuffle.
    pub fn replace(&mut self, tracks: Vec<Track>, start: usize) {
        let want_shuffle = self.shuffle;
        self.shuffle = false;
        self.clear();
        self.add_multiple(tracks);
        self.jump_to_visible(start);
        if want_shuffle {
            self.shuffle = false;
            self.toggle_shuffle();
        }
    }

    /// Insert immediately after the current occurrence. With no current
    /// track, inserts at the front.
    pub fn add_next(&mut self, track: Track) {
        self.add_next_multiple([track]);
    }

    pub fn add_next_multiple(&mut self, tracks: impl IntoIterator<Item = Track>) {
        let tracks: Vec<Track> = tracks.into_iter().collect();
        if tracks.is_empty() {
            return;
        }
        let start = self.pos.map(|p| p + 1).unwrap_or(0);
        if self.shuffle {
            // Append storage, then splice into the playback order.
            let mut reals = Vec::with_capacity(tracks.len());
            for track in tracks {
                let id = self.mint_id();
                let real = self.entries.len();
                self.entries.push(QueueEntry {
                    id,
                    track,
                    autoplay: false,
                });
                reals.push(real);
            }
            let len = self.order.len();
            let at = start.min(len);
            for (offset, real) in reals.into_iter().enumerate() {
                self.order.insert(at + offset, real);
            }
        } else {
            // Insert storage at the real start position and rebuild order.
            let mut stored = Vec::new();
            for track in tracks {
                let id = self.mint_id();
                stored.push(QueueEntry {
                    id,
                    track,
                    autoplay: false,
                });
            }
            let real_start = self
                .pos
                .and_then(|p| self.order.get(p).copied())
                .map(|r| r + 1)
                .unwrap_or(0);
            self.entries.splice(real_start..real_start, stored);
            self.rebuild_linear_order();
            // Inserting after the current occurrence leaves its position as-is.
        }
    }

    fn rebuild_linear_order(&mut self) {
        self.order = (0..self.entries.len()).collect();
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
        self.pos = None;
        self.context_id = None;
        self.dismissed_autoplay.clear();
    }

    pub fn remove_visible(&mut self, visible: usize) -> bool {
        if visible >= self.order.len() {
            return false;
        }
        let real = self.order[visible];
        let entry = &self.entries[real];
        if entry.autoplay {
            self.dismissed_autoplay.insert(entry.track.video_id.clone());
        }
        let current_id = self.current_entry_id();
        let removing_current = self.pos == Some(visible);

        if self.shuffle {
            self.order.remove(visible);
            self.entries.remove(real);
            for idx in self.order.iter_mut() {
                if *idx > real {
                    *idx -= 1;
                }
            }
        } else {
            self.entries.remove(real);
            self.order.remove(visible);
            for idx in self.order.iter_mut() {
                if *idx > real {
                    *idx -= 1;
                }
            }
        }

        if self.entries.is_empty() {
            self.pos = None;
            return true;
        }
        match (removing_current, current_id) {
            (true, _) => {
                if let Some(p) = self.pos {
                    if p >= self.order.len() {
                        self.pos = Some(self.order.len() - 1);
                    }
                }
            }
            (false, Some(cid)) => {
                self.pos = self.order.iter().position(|&r| self.entries[r].id == cid);
            }
            _ => {
                self.pos = self.pos.map(|p| p.min(self.order.len() - 1));
            }
        }
        true
    }

    pub fn remove_entry(&mut self, entry_id: u64) -> bool {
        let Some(visible) = self
            .order
            .iter()
            .position(|&r| self.entries[r].id == entry_id)
        else {
            return false;
        };
        self.remove_visible(visible)
    }

    /// Move a row within the visible playback order, keeping the current
    /// track selected by occurrence.
    pub fn move_visible(&mut self, from: usize, to: usize) -> bool {
        if from == to || from >= self.order.len() || self.order.is_empty() {
            return false;
        }
        let to = to.min(self.order.len() - 1);
        let current_id = self.current_entry_id();
        let item = self.order.remove(from);
        self.order.insert(to, item);
        if let Some(cid) = current_id {
            self.pos = self.order.iter().position(|&r| self.entries[r].id == cid);
        }
        true
    }

    pub fn jump_to_visible(&mut self, visible: usize) {
        if visible < self.order.len() {
            self.pos = Some(visible);
        }
    }

    /// Advance to the next track. Returns false when the queue ended and
    /// repeat does not wrap.
    pub fn advance(&mut self) -> bool {
        if self.order.is_empty() {
            return false;
        }
        let next = match self.pos {
            Some(p) if p + 1 < self.order.len() => p + 1,
            Some(_) => {
                if self.repeat == RepeatMode::All {
                    0
                } else {
                    return false;
                }
            }
            None => 0,
        };
        self.pos = Some(next);
        true
    }

    pub fn retreat(&mut self) -> bool {
        if self.order.is_empty() {
            return false;
        }
        let next = match self.pos {
            Some(p) if p > 0 => p - 1,
            Some(_) => {
                if self.repeat == RepeatMode::All {
                    self.order.len() - 1
                } else {
                    0
                }
            }
            None => 0,
        };
        self.pos = Some(next);
        true
    }

    pub fn toggle_repeat(&mut self) -> RepeatMode {
        self.repeat = self.repeat.cycle();
        self.repeat
    }

    pub fn toggle_shuffle(&mut self) -> bool {
        let current_id = self.current_entry_id();
        self.shuffle = !self.shuffle;
        if self.shuffle {
            let mut order: Vec<usize> = (0..self.entries.len()).collect();
            let kept = current_id.and_then(|cid| {
                order
                    .iter()
                    .position(|&r| self.entries[r].id == cid)
                    .map(|p| order.remove(p))
            });
            let mut rng = rand::thread_rng();
            for i in (1..order.len()).rev() {
                let j = rng.gen_range(0..=i);
                order.swap(i, j);
            }
            self.order = match kept {
                Some(current) => {
                    let mut o = vec![current];
                    o.extend(order);
                    self.pos = Some(0);
                    o
                }
                None => {
                    self.pos = None;
                    order
                }
            };
        } else {
            self.rebuild_linear_order();
            self.pos = current_id
                .and_then(|cid| self.order.iter().position(|&r| self.entries[r].id == cid));
        }
        self.shuffle
    }

    pub fn is_dismissed_autoplay(&self, video_id: &str) -> bool {
        self.dismissed_autoplay.contains(video_id)
    }

    pub fn remaining(&self) -> usize {
        match self.pos {
            Some(p) => self.order.len().saturating_sub(p + 1),
            None => self.order.len(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(id: &str) -> Track {
        Track::new(id, format!("Song {id}"), "Artist")
    }

    #[test]
    fn linear_navigation_and_repeat() {
        let mut q = Queue::new();
        q.add_multiple([t("a"), t("b"), t("c")]);
        assert_eq!(q.current_track().map(|x| x.video_id.as_str()), None);
        assert!(q.advance());
        assert_eq!(q.current_track().unwrap().video_id, "a");
        assert!(q.advance());
        assert_eq!(q.current_track().unwrap().video_id, "b");
        q.repeat = RepeatMode::Off;
        assert!(q.advance());
        assert_eq!(q.current_track().unwrap().video_id, "c");
        assert!(!q.advance());
        q.repeat = RepeatMode::All;
        assert!(q.advance());
        assert_eq!(q.current_track().unwrap().video_id, "a");
        assert!(q.retreat());
        assert_eq!(q.current_track().unwrap().video_id, "c");
    }

    #[test]
    fn add_next_keeps_order() {
        let mut q = Queue::new();
        q.add_multiple([t("a"), t("b")]);
        q.jump_to_visible(0);
        q.add_next_multiple([t("x"), t("y")]);
        let ids: Vec<String> = q.tracks().into_iter().map(|x| x.video_id).collect();
        assert_eq!(ids, ["a", "x", "y", "b"]);
        assert_eq!(q.current_track().unwrap().video_id, "a");
        q.advance();
        assert_eq!(q.current_track().unwrap().video_id, "x");
    }

    #[test]
    fn removing_current_moves_playhead_to_successor() {
        let mut q = Queue::new();
        q.add_multiple([t("a"), t("b"), t("c")]);
        q.jump_to_visible(1);
        assert_eq!(q.current_track().unwrap().video_id, "b");
        q.remove_visible(1);
        assert_eq!(q.current_track().unwrap().video_id, "c");
        q.remove_visible(0);
        assert_eq!(q.current_track().unwrap().video_id, "c");
    }

    #[test]
    fn shuffle_keeps_current_first_and_add_next() {
        let mut q = Queue::new();
        q.add_multiple((0..10).map(|i| t(&format!("{i}"))));
        q.jump_to_visible(4);
        let current = q.current_track().unwrap().video_id.clone();
        q.toggle_shuffle();
        assert_eq!(q.current_index(), Some(0));
        assert_eq!(q.current_track().unwrap().video_id, current);
        q.add_next(t("next"));
        assert_eq!(q.tracks()[1].video_id, "next");
        q.toggle_shuffle();
        assert_eq!(q.current_track().unwrap().video_id, current);
    }

    #[test]
    fn move_and_remove_keep_current_identified() {
        let mut q = Queue::new();
        q.add_multiple([t("a"), t("b"), t("c"), t("d")]);
        q.jump_to_visible(2);
        q.move_visible(2, 0);
        let ids: Vec<String> = q.tracks().into_iter().map(|x| x.video_id).collect();
        assert_eq!(ids, ["c", "a", "b", "d"]);
        assert_eq!(q.current_track().unwrap().video_id, "c");
        q.remove_visible(0);
        assert_eq!(q.current_track().unwrap().video_id, "a");
    }

    #[test]
    fn replace_keeps_selected_track_first_under_shuffle() {
        let mut q = Queue::new();
        q.shuffle = true;
        let tracks = (0..8).map(|i| t(&format!("{i}"))).collect();
        q.replace(tracks, 3);
        assert_eq!(q.current_track().unwrap().video_id, "3");
        assert_eq!(q.current_index(), Some(0));
        assert!(q.shuffle);
    }

    #[test]
    fn autoplay_entries_are_dismissible() {
        let mut q = Queue::new();
        q.add_multiple_autoplay([t("a"), t("b")]);
        let entries = q.visible_entries();
        assert!(entries[0].2);
        let id = entries[0].0;
        q.remove_entry(id);
        assert!(q.is_dismissed_autoplay("a"));
        assert_eq!(q.len(), 1);
    }
}
