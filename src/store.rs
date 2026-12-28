//! Persistent state: history/stats SQLite, session.json, LRU audio cache, PID file.

use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::config::{self, Settings};
use crate::model::Track;
use crate::queue::RepeatMode;

// ── History ─────────────────────────────────────────────────────────────

const HISTORY_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS search_history (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    query TEXT NOT NULL,
    filter_mode TEXT DEFAULT 'music',
    result_count INTEGER,
    search_count INTEGER DEFAULT 1,
    first_searched TEXT DEFAULT (datetime('now')),
    last_searched TEXT DEFAULT (datetime('now'))
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_search_query
    ON search_history(query, filter_mode);
CREATE TABLE IF NOT EXISTS play_history (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    video_id TEXT NOT NULL,
    title TEXT NOT NULL,
    artist TEXT,
    album TEXT,
    duration_seconds INTEGER,
    listened_seconds INTEGER,
    source TEXT,
    played_at TEXT DEFAULT (datetime('now'))
);
CREATE TABLE IF NOT EXISTS play_stats (
    video_id TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    artist TEXT,
    play_count INTEGER DEFAULT 0,
    total_listened_seconds INTEGER DEFAULT 0,
    last_played TEXT
);
";

pub struct History {
    conn: Connection,
}

impl History {
    pub fn open() -> Result<Self> {
        let path = config::history_db();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(&path)
            .with_context(|| format!("opening history database {}", path.display()))?;
        let _ = conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA busy_timeout=2000;");
        conn.execute_batch(HISTORY_SCHEMA)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
        }
        Ok(Self { conn })
    }

    pub fn log_play(&self, track: &Track, listened_seconds: u64, source: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO play_history
             (video_id, title, artist, album, duration_seconds, listened_seconds, source)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                track.video_id,
                track.title,
                track.artist_name(),
                track.album,
                track.duration.map(|d| d as i64),
                listened_seconds as i64,
                source
            ],
        )?;
        self.conn.execute(
            "INSERT INTO play_stats (video_id, title, artist, play_count, total_listened_seconds, last_played)
             VALUES (?1, ?2, ?3, 1, ?4, datetime('now'))
             ON CONFLICT(video_id) DO UPDATE SET
               play_count = play_count + 1,
               total_listened_seconds = total_listened_seconds + excluded.total_listened_seconds,
               last_played = datetime('now'),
               title = excluded.title,
               artist = excluded.artist",
            params![
                track.video_id,
                track.title,
                track.artist_name(),
                listened_seconds as i64
            ],
        )?;
        self.conn.execute(
            "DELETE FROM play_history WHERE rowid NOT IN
             (SELECT rowid FROM play_history ORDER BY played_at DESC LIMIT 10000)",
            [],
        )?;
        Ok(())
    }

    pub fn log_search(&self, query: &str, filter_mode: &str, result_count: usize) -> Result<()> {
        self.conn.execute(
            "INSERT INTO search_history (query, filter_mode, result_count)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(query, filter_mode) DO UPDATE SET
               search_count = search_count + 1,
               result_count = excluded.result_count,
               last_searched = datetime('now')",
            params![query, filter_mode, result_count as i64],
        )?;
        Ok(())
    }

    pub fn recent_tracks(&self, limit: usize) -> Vec<Track> {
        let mut out = Vec::new();
        let Ok(mut stmt) = self.conn.prepare(
            "SELECT video_id, title, artist, album, duration_seconds FROM play_history
             ORDER BY played_at DESC LIMIT ?1",
        ) else {
            return out;
        };
        let rows = stmt.query_map(params![limit as i64], |row| {
            Ok(Track {
                video_id: row.get(0)?,
                title: row.get(1)?,
                artist: row.get::<_, Option<String>>(2)?.unwrap_or_default(),
                album: row.get(3)?,
                duration: row.get::<_, Option<i64>>(4)?.map(|d| d as u32),
                ..Default::default()
            })
        });
        if let Ok(rows) = rows {
            for track in rows.flatten() {
                if !out.iter().any(|t: &Track| t.video_id == track.video_id) {
                    out.push(track);
                }
            }
        }
        out
    }

    pub fn stats(&self) -> Value {
        let total_plays: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM play_history", [], |r| r.get(0))
            .unwrap_or(0);
        let total_seconds: i64 = self
            .conn
            .query_row(
                "SELECT COALESCE(SUM(listened_seconds), 0) FROM play_history",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let unique_tracks: i64 = self
            .conn
            .query_row(
                "SELECT COUNT(DISTINCT video_id) FROM play_history",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let top = query_json(
            &self.conn,
            "SELECT video_id, title, artist, COUNT(*) AS play_count
             FROM play_history GROUP BY video_id ORDER BY play_count DESC LIMIT 10",
            (),
        )
        .unwrap_or_default();
        json!({
            "total_plays": total_plays,
            "total_seconds": total_seconds,
            "unique_tracks": unique_tracks,
            "top_tracks": top,
        })
    }
}

pub fn query_json<P: rusqlite::Params>(
    conn: &Connection,
    sql: &str,
    params: P,
) -> Result<Vec<Value>> {
    let mut stmt = conn.prepare(sql)?;
    let columns: Vec<String> = stmt.column_names().iter().map(|c| c.to_string()).collect();
    let mut rows = stmt.query(params)?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let mut obj = serde_json::Map::new();
        for (idx, name) in columns.iter().enumerate() {
            let value: Value = match row.get_ref(idx)? {
                rusqlite::types::ValueRef::Null => Value::Null,
                rusqlite::types::ValueRef::Integer(i) => json!(i),
                rusqlite::types::ValueRef::Real(f) => json!(f),
                rusqlite::types::ValueRef::Text(t) => {
                    Value::String(String::from_utf8_lossy(t).to_string())
                }
                rusqlite::types::ValueRef::Blob(_) => Value::Null,
            };
            obj.insert(name.clone(), value);
        }
        out.push(Value::Object(obj));
    }
    Ok(out)
}

/// Standalone stats for the CLI (works without opening the TUI).
pub fn stats_from_db() -> Value {
    let path = config::history_db();
    if !path.exists() {
        return json!({"total_plays": 0, "total_seconds": 0, "unique_tracks": 0});
    }
    match Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) {
        Ok(conn) => {
            let history = History { conn };
            // The CLI only reads; the history struct requires a connection
            // with tables, which exist in any file written by this app.
            history.stats()
        }
        Err(_) => json!({"total_plays": 0, "total_seconds": 0, "unique_tracks": 0}),
    }
}

pub fn history_rows(limit: usize, searches: bool) -> Vec<Value> {
    let path = config::history_db();
    if !path.exists() {
        return Vec::new();
    }
    let Ok(conn) = Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
    else {
        return Vec::new();
    };
    if searches {
        query_json(
            &conn,
            "SELECT id, query, filter_mode, result_count, search_count, first_searched, last_searched
             FROM search_history ORDER BY last_searched DESC LIMIT ?1",
            (limit as i64,),
        )
        .unwrap_or_default()
    } else {
        query_json(
            &conn,
            "SELECT id, video_id, title, artist, album, duration_seconds, listened_seconds,
                    source, played_at
             FROM play_history ORDER BY played_at DESC LIMIT ?1",
            (limit as i64,),
        )
        .unwrap_or_default()
    }
}

// ── Session ─────────────────────────────────────────────────────────────

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Resume {
    #[serde(default)]
    pub video_id: String,
    #[serde(default)]
    pub position: f64,
    #[serde(default)]
    pub track: Option<Track>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Session {
    #[serde(default = "session_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub volume: u8,
    #[serde(default)]
    pub repeat: RepeatMode,
    #[serde(default)]
    pub shuffle: bool,
    #[serde(default)]
    pub queue_tracks: Vec<Track>,
    #[serde(default)]
    pub queue_index: usize,
    #[serde(default)]
    pub queue_context_id: Option<String>,
    #[serde(default)]
    pub resume: Option<Resume>,
    #[serde(default)]
    pub sidebar_per_page: HashMap<String, Value>,
}

fn session_version() -> u32 {
    1
}

impl Default for Session {
    fn default() -> Self {
        Self {
            schema_version: 1,
            volume: 80,
            repeat: RepeatMode::Off,
            shuffle: false,
            queue_tracks: Vec::new(),
            queue_index: 0,
            queue_context_id: None,
            resume: None,
            sidebar_per_page: HashMap::new(),
        }
    }
}

impl Session {
    pub fn load() -> Self {
        let Ok(text) = fs::read_to_string(config::session_file()) else {
            return Self::default();
        };
        match serde_json::from_str::<Session>(&text) {
            Ok(session) if session.schema_version == 1 => session,
            _ => Self::default(),
        }
    }

    pub fn save(&self) -> Result<()> {
        fs::create_dir_all(config::config_dir())?;
        let text = serde_json::to_string_pretty(self)?;
        let tmp = config::session_file().with_extension("json.tmp");
        fs::write(&tmp, text)?;
        fs::rename(&tmp, config::session_file())?;
        Ok(())
    }
}

// ── Audio cache ─────────────────────────────────────────────────────────

const CACHE_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS cache_index (
    video_id TEXT PRIMARY KEY,
    file_path TEXT NOT NULL,
    file_size INTEGER NOT NULL,
    format TEXT,
    cached_at TEXT DEFAULT (datetime('now')),
    last_accessed TEXT DEFAULT (datetime('now'))
);
";

pub struct CacheManager {
    dir: PathBuf,
    max_mb: u64,
    conn: Connection,
}

impl CacheManager {
    pub fn open(settings: &Settings) -> Result<Self> {
        let dir = settings.cache_path();
        fs::create_dir_all(&dir)?;
        let db_path = config::cache_db();
        if let Some(parent) = db_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(&db_path)?;
        conn.execute_batch("PRAGMA journal_mode=WAL;")?;
        conn.execute_batch(CACHE_SCHEMA)?;
        Ok(Self {
            dir,
            max_mb: settings.cache.max_size_mb.max(1),
            conn,
        })
    }

    pub fn cached_path(&self, video_id: &str) -> Option<PathBuf> {
        let row: Option<String> = self
            .conn
            .query_row(
                "SELECT file_path FROM cache_index WHERE video_id = ?1",
                params![video_id],
                |r| r.get(0),
            )
            .optional()
            .ok()?;
        let path = PathBuf::from(row?);
        if path.exists() {
            let _ = self.conn.execute(
                "UPDATE cache_index SET last_accessed = datetime('now') WHERE video_id = ?1",
                params![video_id],
            );
            Some(path)
        } else {
            let _ = self.conn.execute(
                "DELETE FROM cache_index WHERE video_id = ?1",
                params![video_id],
            );
            None
        }
    }

    /// Download a resolved stream into the LRU cache. Runs on a worker thread
    /// with its own connection.
    pub fn download(&self, video_id: &str, url: &str, ext: &str) -> Result<PathBuf> {
        let agent = ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(120))
            .user_agent("ytm-player/1.0")
            .build();
        let tmp = self.dir.join(format!(".{video_id}.part"));
        {
            // googlevideo throttles one long response to a few tens of KB/s
            // but serves byte ranges at full speed. Fetch 1 MiB at a time.
            const CHUNK: u64 = 1024 * 1024;
            let mut file = fs::File::create(&tmp)?;
            let mut start = 0u64;
            loop {
                let end = start + CHUNK - 1;
                let resp = agent
                    .get(url)
                    .set("Range", &format!("bytes={start}-{end}"))
                    .call()
                    .map_err(|e| anyhow::anyhow!("{e}"))?;
                let partial = resp.status() == 206;
                let total = resp
                    .header("Content-Range")
                    .and_then(|v| v.rsplit('/').next())
                    .and_then(|v| v.parse::<u64>().ok());
                let expected = resp
                    .header("Content-Length")
                    .and_then(|v| v.parse::<u64>().ok());
                let copied = std::io::copy(&mut resp.into_reader(), &mut file)?;
                start = start.saturating_add(copied);
                if copied == 0 || !partial {
                    break;
                }
                if let Some(total) = total {
                    if start >= total {
                        break;
                    }
                }
                if let Some(expected) = expected {
                    if copied < expected {
                        break;
                    }
                }
            }
            if start == 0 {
                anyhow::bail!("download returned no data");
            }
        }
        let path = self.dir.join(format!("{video_id}.{ext}"));
        fs::rename(&tmp, &path)?;
        let size = fs::metadata(&path)?.len();
        self.conn.execute(
            "INSERT INTO cache_index (video_id, file_path, file_size, format)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(video_id) DO UPDATE SET
               file_path = excluded.file_path,
               file_size = excluded.file_size,
               format = excluded.format,
               cached_at = datetime('now'),
               last_accessed = datetime('now')",
            params![video_id, path.to_string_lossy(), size as i64, ext],
        )?;
        self.evict()?;
        Ok(path)
    }

    fn evict(&self) -> Result<()> {
        let limit = (self.max_mb * 1024 * 1024) as i64;
        let mut total: i64 = self
            .conn
            .query_row(
                "SELECT COALESCE(SUM(file_size), 0) FROM cache_index",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        if total <= limit {
            return Ok(());
        }
        let mut stmt = self.conn.prepare(
            "SELECT video_id, file_path, file_size FROM cache_index
             ORDER BY last_accessed ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })?;
        let mut remove = Vec::new();
        for row in rows.flatten() {
            if total <= limit {
                break;
            }
            let _ = fs::remove_file(&row.1);
            total -= row.2;
            remove.push(row.0);
        }
        for id in remove {
            let _ = self
                .conn
                .execute("DELETE FROM cache_index WHERE video_id = ?1", params![id]);
        }
        Ok(())
    }

    pub fn clear(&self) -> Result<usize> {
        let mut stmt = self.conn.prepare("SELECT file_path FROM cache_index")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut removed = 0;
        for row in rows.flatten() {
            if fs::remove_file(&row).is_ok() {
                removed += 1;
            }
        }
        self.conn.execute("DELETE FROM cache_index", [])?;
        removed += self.clean_partials();
        Ok(removed)
    }

    /// Drop half-written downloads left by a crash or a quit mid-transfer.
    pub fn clean_partials(&self) -> usize {
        let mut removed = 0;
        if let Ok(entries) = fs::read_dir(&self.dir) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if name.starts_with('.') && name.ends_with(".part") {
                    if fs::remove_file(entry.path()).is_ok() {
                        removed += 1;
                    }
                }
            }
        }
        removed
    }
}

pub fn cache_status_standalone(settings: &Settings) -> Value {
    let dir = settings.cache_path();
    let mut total = 0u64;
    let mut files = 0u64;
    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            if let Ok(meta) = entry.metadata() {
                if meta.is_file() {
                    total += meta.len();
                    files += 1;
                }
            }
        }
    }
    let db_size = fs::metadata(config::cache_db())
        .map(|m| m.len())
        .unwrap_or(0);
    json!({
        "cache_dir": dir.to_string_lossy(),
        "file_count": files,
        "total_bytes": total,
        "total_human": format_size(total),
        "db_size_bytes": db_size,
        "db_size_human": format_size(db_size),
    })
}

pub fn cache_clear_standalone() -> Result<usize> {
    let settings = Settings::load();
    let cache = CacheManager::open(&settings)?;
    cache.clear()
}

// ── PID file ────────────────────────────────────────────────────────────

fn pid_alive(pid: u32) -> bool {
    if cfg!(target_os = "linux") {
        Path::new("/proc").join(pid.to_string()).exists()
    } else {
        std::process::Command::new("kill")
            .arg("-0")
            .arg(pid.to_string())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
}

fn pid_looks_like_ytm(pid: u32) -> bool {
    let path = Path::new("/proc").join(pid.to_string()).join("cmdline");
    match fs::read(path) {
        Ok(bytes) => {
            let cmd = String::from_utf8_lossy(&bytes).replace('\0', " ");
            cmd.contains("ytm")
        }
        Err(_) => true,
    }
}

pub fn running_pid() -> Option<u32> {
    let raw = fs::read_to_string(config::pid_file()).ok()?;
    let pid: u32 = raw.trim().parse().ok()?;
    if pid_alive(pid) && pid_looks_like_ytm(pid) {
        Some(pid)
    } else {
        None
    }
}

pub fn claim_pid() -> Result<Option<u32>> {
    fs::create_dir_all(config::config_dir())?;
    let path = config::pid_file();
    if let Ok(raw) = fs::read_to_string(&path) {
        if let Ok(pid) = raw.trim().parse::<u32>() {
            if pid_alive(pid) && pid_looks_like_ytm(pid) {
                return Ok(Some(pid));
            }
        }
    }
    let ours = std::process::id();
    fs::write(&path, ours.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
    }
    Ok(None)
}

pub fn remove_pid_if_ours() {
    let path = config::pid_file();
    if let Ok(raw) = fs::read_to_string(&path) {
        if raw.trim().parse::<u32>().ok() == Some(std::process::id()) {
            let _ = fs::remove_file(&path);
        }
    }
}

// ── Helpers ─────────────────────────────────────────────────────────────

pub fn format_size(bytes: u64) -> String {
    const UNITS: &[&str] = &["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// Read a bytes payload without buffering surprises (used by cache tests).
#[allow(dead_code)]
pub fn read_all<R: Read>(mut reader: R) -> std::io::Result<Vec<u8>> {
    let mut out = Vec::new();
    reader.read_to_end(&mut out)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_formatting() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(1536), "1.5 KB");
        assert_eq!(format_size(1024 * 1024), "1.0 MB");
    }

    #[test]
    fn session_round_trip_shape() {
        let session = Session {
            volume: 55,
            repeat: RepeatMode::All,
            queue_tracks: vec![Track::new("a", "A", "B")],
            queue_index: 0,
            ..Default::default()
        };
        let text = serde_json::to_string(&session).unwrap();
        let parsed: Session = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed.volume, 55);
        assert_eq!(parsed.repeat, RepeatMode::All);
        assert_eq!(parsed.queue_tracks.len(), 1);
        let legacy: Session = serde_json::from_str(r#"{"schema_version":1,"volume":20}"#).unwrap();
        assert_eq!(legacy.volume, 20);
        assert!(legacy.queue_tracks.is_empty());
    }
}
