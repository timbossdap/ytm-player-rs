//! Synced lyrics: title sanitization for LRCLIB matching and LRC parsing.

use anyhow::Result;
use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub struct LyricLine {
    pub ms: u64,
    pub text: String,
}

const NOISE_MARKERS: &[&str] = &[
    "official",
    "music video",
    "video",
    "audio",
    "lyric",
    "lyrics",
    "visualizer",
    "hd",
    "hq",
    "4k",
    "8d",
    "remaster",
    "remastered",
    "live",
    "deluxe",
    "edition",
    "acoustic",
    "instrumental",
    "demo",
    "mono",
    "stereo",
    "explicit",
    "clean",
    "feat",
    "ft.",
    "with",
    "prod.",
    "m/v",
    "mv",
    "from the",
    "soundtrack",
];

/// Strip `(Official Music Video)`, `[Lyrics]`, `(feat. X)`, `(Remastered)`
/// and similar annotations that hurt LRCLIB lookups. Mirrors the Python
/// `sanitize_title_for_lyric_lookup()` behavior.
pub fn sanitize_title(title: &str, artist: &str) -> String {
    if title.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(title.len());
    let mut depth = 0i32;
    let mut group = String::new();
    let mut group_is_noise = false;
    for ch in title.chars() {
        match ch {
            '(' | '[' | '{' => {
                if depth == 0 {
                    group.clear();
                    group_is_noise = false;
                }
                depth += 1;
            }
            ')' | ']' | '}' => {
                depth = (depth - 1).max(0);
                if depth == 0 {
                    let lower = group.to_ascii_lowercase();
                    let noise = group_is_noise
                        || NOISE_MARKERS.iter().any(|m| lower.contains(m))
                        || lower
                            .trim()
                            .split_whitespace()
                            .next()
                            .map(|w| w.chars().all(|c| c.is_ascii_digit()))
                            .unwrap_or(false);
                    if !noise {
                        out.push('(');
                        out.push_str(&group);
                        out.push(')');
                    } else {
                        out.push(' ');
                    }
                }
                group.push(ch);
            }
            _ => {
                if depth > 0 {
                    group.push(ch);
                } else {
                    out.push(ch);
                }
            }
        }
    }
    // Unterminated bracket: keep the rest rather than dropping it.
    if depth > 0 {
        out.push('(');
        out.push_str(&group);
    }
    let mut cleaned = collapse_spaces(&out);
    if !artist.is_empty() {
        let prefix = format!("{} - ", artist.to_ascii_lowercase());
        if cleaned.to_ascii_lowercase().starts_with(&prefix) {
            cleaned = cleaned[prefix.len()..].trim().to_string();
        }
    }
    if cleaned.is_empty() {
        title.to_string()
    } else {
        cleaned
    }
}

fn collapse_spaces(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut space = false;
    for ch in input.chars() {
        if ch.is_whitespace() {
            if !space {
                out.push(' ');
            }
            space = true;
        } else {
            out.push(ch);
            space = false;
        }
    }
    out.trim().to_string()
}

/// Parse LRC. Multiple timestamps per line are supported; metadata tags are
/// ignored. Lines without timestamps are skipped (LRCLIB's synced field is
/// what this parses).
pub fn parse_lrc(text: &str) -> Vec<LyricLine> {
    let mut lines = Vec::new();
    for raw in text.lines() {
        let mut rest = raw.trim();
        let mut stamps: Vec<u64> = Vec::new();
        loop {
            if !rest.starts_with('[') {
                break;
            }
            let Some(end) = rest.find(']') else { break };
            let tag = &rest[1..end];
            if let Some(ms) = parse_timestamp(tag) {
                stamps.push(ms);
            }
            rest = rest[end + 1..].trim_start();
        }
        if stamps.is_empty() {
            continue;
        }
        let text = rest.trim().to_string();
        if text.is_empty() {
            continue;
        }
        for ms in stamps {
            lines.push(LyricLine {
                ms,
                text: text.clone(),
            });
        }
    }
    lines.sort_by_key(|l| l.ms);
    lines.dedup_by(|a, b| a.ms == b.ms && a.text == b.text);
    lines
}

fn parse_timestamp(tag: &str) -> Option<u64> {
    if tag.contains("offset") || tag.contains(':') && !tag.chars().next()?.is_ascii_digit() {
        return None;
    }
    let parts: Vec<&str> = tag.split(':').collect();
    let (minutes, secs) = match parts.as_slice() {
        [m, s] => (m.parse::<u64>().ok()?, *s),
        [h, m, s] => (h.parse::<u64>().ok()? * 60 + m.parse::<u64>().ok()?, *s),
        _ => return None,
    };
    let secs = secs.trim();
    let (whole, frac) = match secs.split_once('.') {
        Some((w, f)) => (w, f),
        None => (secs, ""),
    };
    let seconds = whole.parse::<u64>().ok()?;
    let millis = if frac.is_empty() {
        0
    } else {
        let digits: String = frac.chars().take(3).collect();
        let padded = format!("{digits:0<3}");
        padded.parse::<u64>().ok()?
    };
    Some(((minutes * 60) + seconds) * 1000 + millis)
}

pub fn current_line(lines: &[LyricLine], position_secs: f64) -> Option<usize> {
    if lines.is_empty() {
        return None;
    }
    let ms = (position_secs.max(0.0) * 1000.0) as u64;
    match lines.binary_search_by(|line| line.ms.cmp(&ms)) {
        Ok(index) => Some(index),
        Err(0) => None,
        Err(index) => Some(index - 1),
    }
}

pub struct LyricsFetcher {
    agent: ureq::Agent,
}

impl LyricsFetcher {
    pub fn new() -> Self {
        Self {
            agent: ureq::AgentBuilder::new()
                .timeout(std::time::Duration::from_secs(6))
                .user_agent("ytm-player/1.0")
                .build(),
        }
    }

    /// LRCLIB lookup. Returns `(lines, source)`; empty lines means no synced
    /// lyrics were found.
    pub fn fetch(
        &self,
        title: &str,
        artist: &str,
        duration: Option<u32>,
    ) -> Result<(Vec<LyricLine>, &'static str)> {
        let clean = sanitize_title(title, artist);
        let mut req = self
            .agent
            .get("https://lrclib.net/api/get")
            .query("track_name", &clean)
            .query("artist_name", artist);
        if let Some(duration) = duration {
            req = req.query("duration", &duration.to_string());
        }
        let resp = req.call().map_err(|e| anyhow::anyhow!("{e}"))?;
        let data: Value = resp.into_json()?;
        let synced = data
            .get("syncedLyrics")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let lines = parse_lrc(synced);
        Ok((lines, "LRCLIB"))
    }
}

impl Default for LyricsFetcher {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_common_noise() {
        assert_eq!(
            sanitize_title("Get Lucky (Official Music Video)", "Daft Punk"),
            "Get Lucky"
        );
        assert_eq!(
            sanitize_title("Song (feat. Bob) [Lyrics]", "Artist"),
            "Song"
        );
        assert_eq!(
            sanitize_title("Artist - Real Title (Remastered 2011)", "Artist"),
            "Real Title"
        );
        assert_eq!(sanitize_title("Song (Part 2)", "Artist"), "Song (Part 2)");
        assert_eq!(sanitize_title("(Official Video)", "A"), "(Official Video)");
    }

    #[test]
    fn parses_lrc_timestamps() {
        let text = "[ar:Artist]\n[00:12.50]Hello\n[00:15.00][01:20.10]Again\n[bad]x\nplain line\n[01:03.5]Last";
        let lines = parse_lrc(text);
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[0].ms, 12_500);
        assert_eq!(lines[1].text, "Again");
        assert_eq!(lines[2].ms, 63_500);
        assert_eq!(lines[3].ms, 80_100);
    }

    #[test]
    fn finds_current_line() {
        let lines = vec![
            LyricLine {
                ms: 1000,
                text: "a".into(),
            },
            LyricLine {
                ms: 2000,
                text: "b".into(),
            },
            LyricLine {
                ms: 3000,
                text: "c".into(),
            },
        ];
        assert_eq!(current_line(&lines, 0.5), None);
        assert_eq!(current_line(&lines, 1.5), Some(0));
        assert_eq!(current_line(&lines, 2.0), Some(1));
        assert_eq!(current_line(&lines, 10.0), Some(2));
    }
}
