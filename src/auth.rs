//! YouTube Music sign-in: cookie parsing, SAPISIDHASH signing, auth.json I/O,
//! and import from Firefox profiles or Netscape cookie files.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use anyhow::{bail, Context, Result};
use serde_json::{Map, Value};
use sha1::{Digest, Sha1};

use crate::config::{auth_file, config_dir, home_dir};

pub type SharedAuth = Arc<RwLock<Auth>>;

pub const ORIGIN: &str = "https://music.youtube.com";
pub const USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

#[derive(Clone, Debug)]
pub struct Auth {
    pub cookie: Option<String>,
    pub sapisid: Option<String>,
    pub auth_user: String,
    pub user_agent: String,
}

impl Default for Auth {
    fn default() -> Self {
        Self {
            cookie: None,
            sapisid: None,
            auth_user: "0".into(),
            user_agent: USER_AGENT.into(),
        }
    }
}

impl Auth {
    pub fn load() -> Self {
        let Ok(text) = fs::read_to_string(auth_file()) else {
            return Self::default();
        };
        let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&text) else {
            return Self::default();
        };
        let get = |key: &str| -> Option<String> {
            map.iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(key))
                .and_then(|(_, v)| v.as_str())
                .map(str::to_string)
        };
        let cookie = get("Cookie").or_else(|| get("cookie"));
        let sapisid = cookie
            .as_deref()
            .and_then(extract_sapisid)
            .or_else(|| get("SAPISID"));
        let auth_user = get("X-Goog-AuthUser").unwrap_or_else(|| "0".into());
        let user_agent = get("User-Agent").unwrap_or_else(|| USER_AGENT.into());
        Self {
            cookie,
            sapisid,
            auth_user,
            user_agent,
        }
    }

    /// Load auth.json, refreshing it from a browser cookie store first when the
    /// browser has updated its cookies since the snapshot was saved. Google
    /// reissues session cookies periodically; an old snapshot is treated as
    /// signed out even though the browser session is still valid.
    pub fn load_fresh() -> Self {
        let current = Self::load();
        if !current.is_signed_in() {
            return current;
        }
        current.refresh_from_browser_if_newer().unwrap_or(current)
    }

    /// Re-import YouTube cookies from Firefox/Zen when the browser's cookie
    /// database changed after auth.json was saved.
    pub fn refresh_from_browser_if_newer(&self) -> Option<Self> {
        if !browser_cookie_store_newer_than_auth() {
            return None;
        }
        self.refresh_from_browser()
    }

    /// Re-import YouTube cookies from Firefox/Zen when they differ from the
    /// current session, saving the refreshed snapshot to auth.json.
    pub fn refresh_from_browser(&self) -> Option<Self> {
        let cookie = cookie_from_firefox().ok()?;
        let fresh = auth_from_cookie(&cookie).ok()?;
        if self.cookie.as_deref() == fresh.cookie.as_deref()
            && self.sapisid.as_deref() == fresh.sapisid.as_deref()
        {
            return None;
        }
        if let Err(err) = fresh.save() {
            crate::config::log(&format!("auth refresh: could not save auth.json: {err}"));
        }
        crate::config::log("auth: refreshed session cookies from browser");
        Some(fresh)
    }

    pub fn is_signed_in(&self) -> bool {
        self.cookie.is_some() && self.sapisid.is_some()
    }

    /// Headers for one request. The SAPISIDHASH is minted per call because it
    /// embeds the current Unix timestamp.
    pub fn headers(&self) -> Vec<(String, String)> {
        let mut headers = vec![
            ("User-Agent".to_string(), self.user_agent.clone()),
            ("Accept".to_string(), "*/*".to_string()),
            ("Content-Type".to_string(), "application/json".to_string()),
            ("Origin".to_string(), ORIGIN.to_string()),
            ("Referer".to_string(), format!("{ORIGIN}/")),
            ("X-Origin".to_string(), ORIGIN.to_string()),
            ("X-Goog-AuthUser".to_string(), self.auth_user.clone()),
        ];
        if let (Some(cookie), Some(sapisid)) = (&self.cookie, &self.sapisid) {
            headers.push(("Cookie".to_string(), cookie.clone()));
            headers.push(("Authorization".to_string(), sapisid_hash(sapisid, ORIGIN)));
        }
        headers
    }

    pub fn save(&self) -> Result<()> {
        let cookie = self
            .cookie
            .as_deref()
            .context("no cookie to save; run `ytm setup` first")?;
        fs::create_dir_all(config_dir())?;
        let mut map = Map::new();
        map.insert("Accept".into(), Value::String("*/*".into()));
        map.insert(
            "Authorization".into(),
            Value::String(sapisid_hash(
                &self
                    .sapisid
                    .clone()
                    .context("cookie has no SAPISID value")?,
                ORIGIN,
            )),
        );
        map.insert("Cookie".into(), Value::String(cookie.to_string()));
        map.insert("User-Agent".into(), Value::String(self.user_agent.clone()));
        map.insert(
            "X-Goog-AuthUser".into(),
            Value::String(self.auth_user.clone()),
        );
        map.insert("x-origin".into(), Value::String(ORIGIN.into()));
        let text = serde_json::to_string_pretty(&Value::Object(map))?;
        let path = auth_file();
        fs::write(&path, text).with_context(|| format!("writing {}", path.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }
}

pub fn sapisid_hash(sapisid: &str, origin: &str) -> String {
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut hasher = Sha1::new();
    hasher.update(format!("{timestamp} {sapisid} {origin}").as_bytes());
    let digest = hasher.finalize();
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    format!("SAPISIDHASH {timestamp}_{hex}")
}

pub fn extract_sapisid(cookie_header: &str) -> Option<String> {
    let mut fallback = None;
    for part in cookie_header.split(';') {
        let Some((name, value)) = part.trim().split_once('=') else {
            continue;
        };
        let name = name.trim();
        let value = value.trim().trim_matches('"');
        if name == "__Secure-3PAPISID" {
            return Some(value.to_string());
        }
        if name == "SAPISID" || name == "__Secure-1PAPISID" {
            fallback.get_or_insert(value.to_string());
        }
    }
    fallback
}

pub fn normalize_cookie_input(input: &str) -> Result<String> {
    let mut text = input.trim().to_string();
    if text.is_empty() {
        bail!("empty cookie input");
    }
    if let Some(pos) = text.to_ascii_lowercase().find("cookie:") {
        text = text[pos + 7..].trim().to_string();
    }
    if let Some((_, after)) = text.split_once("\n\n") {
        text = after.trim().to_string();
    }
    if !text.contains('=') {
        // A bare SAPISID value is accepted for convenience.
        let value = text.trim_matches('"');
        return Ok(format!(
            "__Secure-3PAPISID={value}; SAPISID={value}; __Secure-1PAPISID={value}"
        ));
    }
    let cleaned = text
        .replace("\r", "")
        .replace('\n', "; ")
        .trim_end_matches(';')
        .to_string();
    if extract_sapisid(&cleaned).is_none() {
        bail!("cookie header has no SAPISID / __Secure-3PAPISID value");
    }
    Ok(cleaned)
}

pub fn auth_from_cookie(cookie_header: &str) -> Result<Auth> {
    let cookie = normalize_cookie_input(cookie_header)?;
    let sapisid = extract_sapisid(&cookie).context("no SAPISID in cookie")?;
    Ok(Auth {
        cookie: Some(cookie),
        sapisid: Some(sapisid),
        ..Default::default()
    })
}

// ── Cookie imports ──────────────────────────────────────────────────────

pub fn cookie_from_netscape(path: &Path) -> Result<String> {
    let text = fs::read_to_string(path)
        .with_context(|| format!("reading cookie file {}", path.display()))?;
    let mut pairs: Vec<(String, String)> = Vec::new();
    for raw in text.lines() {
        // Netscape exports prefix HttpOnly cookies (SAPISID lives there) with
        // `#HttpOnly_`; strip that before the comment check or they get lost.
        let line = raw.trim();
        let line = line.strip_prefix("#HttpOnly_").unwrap_or(line);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let fields: Vec<&str> = line.split('\t').collect();
        if fields.len() < 7 {
            continue;
        }
        let domain = fields[0];
        let name = fields[5];
        let value = fields[6];
        // Only youtube.com cookies authenticate music.youtube.com. Google
        // properties reuse the same cookie names with different values, so
        // mixing them in a single header makes YouTube treat the request as
        // signed out.
        if !domain.contains("youtube.com") {
            continue;
        }
        if !pairs.iter().any(|(n, _)| n == name) {
            pairs.push((name.to_string(), value.to_string()));
        }
    }
    if pairs.is_empty() {
        bail!("no YouTube cookies found in {}", path.display());
    }
    let cookie = pairs
        .iter()
        .map(|(n, v)| format!("{n}={v}"))
        .collect::<Vec<_>>()
        .join("; ");
    if extract_sapisid(&cookie).is_none() {
        bail!("cookie file has no signed-in YouTube session (SAPISID missing)");
    }
    Ok(cookie)
}

fn browser_cookie_store_newer_than_auth() -> bool {
    let Some(auth_mtime) = fs::metadata(auth_file())
        .ok()
        .and_then(|meta| meta.modified().ok())
    else {
        return false;
    };
    firefox_profile_dirs().into_iter().any(|profile| {
        fs::metadata(profile.join("cookies.sqlite"))
            .and_then(|meta| meta.modified())
            .map(|mtime| mtime > auth_mtime)
            .unwrap_or(false)
    })
}

/// Directories that may hold Gecko-style profile stores (`profiles.ini` +
/// per-profile `cookies.sqlite`). Zen and Firefox both use this layout but
/// pick different roots depending on distro, packaging and Flatpak, so check
/// every known location instead of only `~/.mozilla/firefox`.
fn firefox_profile_roots() -> Vec<PathBuf> {
    let home = home_dir();
    let xdg_config = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"));

    let mut roots = vec![
        home.join(".mozilla").join("firefox"),
        xdg_config.join("mozilla").join("firefox"),
        home.join(".zen"),
        xdg_config.join("zen"),
        // Flatpak installs keep the whole browser home under ~/.var/app.
        home.join(".var/app/app.zen_browser.zen/.zen"),
        home.join(".var/app/app.zen_browser.zen/.config/zen"),
        home.join(".var/app/org.mozilla.firefox/.mozilla/firefox"),
    ];

    // Some packages (e.g. Zen from the AUR) nest the profile store under a
    // differently-named config directory. Pick up any sibling that has a
    // profiles.ini or a cookies.sqlite one level down.
    for base in [&xdg_config, &home] {
        if let Ok(entries) = fs::read_dir(base) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir()
                    && (path.join("profiles.ini").exists() || path.join("cookies.sqlite").exists())
                {
                    roots.push(path);
                }
            }
        }
    }

    roots.sort();
    roots.dedup();
    roots
}

fn firefox_profile_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for base in firefox_profile_roots() {
        for dir in profiles_in(&base) {
            if !dirs.contains(&dir) {
                dirs.push(dir);
            }
        }
    }
    // Profiles are tried in order, so prefer the most recently used store
    // (e.g. the actively used Zen profile over an old Firefox one).
    dirs.sort_by_key(|dir| {
        fs::metadata(dir.join("cookies.sqlite"))
            .and_then(|m| m.modified())
            .ok()
            .map(std::cmp::Reverse)
    });
    dirs
}

/// Read `profiles.ini` under `base` (falling back to any subdirectory that
/// holds a `cookies.sqlite`) and return the existing profile directories.
fn profiles_in(base: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(text) = fs::read_to_string(base.join("profiles.ini")) {
        let mut current_path: Option<String> = None;
        let mut is_relative = true;
        for line in text.lines() {
            let line = line.trim();
            if let Some(path) = line.strip_prefix("Path=") {
                current_path = Some(path.to_string());
            } else if let Some(rel) = line.strip_prefix("IsRelative=") {
                is_relative = rel.trim() != "0";
            } else if line.starts_with('[') {
                if let Some(path) = current_path.take() {
                    let p = if is_relative {
                        base.join(path)
                    } else {
                        PathBuf::from(path)
                    };
                    if p.is_dir() && !dirs.contains(&p) {
                        dirs.push(p);
                    }
                }
                is_relative = true;
            }
        }
        if let Some(path) = current_path {
            let p = if is_relative {
                base.join(path)
            } else {
                PathBuf::from(path)
            };
            if p.is_dir() && !dirs.contains(&p) {
                dirs.push(p);
            }
        }
    }
    if dirs.is_empty() {
        if let Ok(entries) = fs::read_dir(base) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() && path.join("cookies.sqlite").exists() {
                    dirs.push(path);
                }
            }
        }
    }
    dirs
}

pub fn cookie_from_firefox() -> Result<String> {
    let profiles = firefox_profile_dirs();
    if profiles.is_empty() {
        bail!(
            "no Firefox/Zen profile found (looked in ~/.mozilla/firefox, \
             ~/.config/mozilla/firefox, ~/.zen and ~/.config/zen)"
        );
    }
    for profile in profiles {
        let db = profile.join("cookies.sqlite");
        if !db.exists() {
            continue;
        }
        if let Ok(cookie) = cookie_from_firefox_db(&db) {
            return Ok(cookie);
        }
    }
    bail!("Firefox/Zen is installed but no signed-in YouTube cookies were found")
}

fn cookie_from_firefox_db(db: &Path) -> Result<String> {
    // Copy first: Firefox may hold a WAL lock while running. Recent cookies
    // can still live in the -wal file, so copy it (and -shm) alongside the
    // main database and let SQLite replay it on open.
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmpdir = std::env::temp_dir().join(format!("ytm-cookies-{}-{stamp}", std::process::id()));
    fs::create_dir_all(&tmpdir).with_context(|| format!("creating {}", tmpdir.display()))?;
    let tmp = tmpdir.join("cookies.sqlite");
    fs::copy(db, &tmp).with_context(|| format!("copying {}", db.display()))?;
    for ext in ["-wal", "-shm"] {
        let src = PathBuf::from(format!("{}{ext}", db.display()));
        if src.exists() {
            let _ = fs::copy(&src, format!("{}{ext}", tmp.display()));
        }
    }
    let result = read_cookies_db(&tmp);
    let _ = fs::remove_dir_all(&tmpdir);
    result
}

fn read_cookies_db(db: &Path) -> Result<String> {
    let conn = rusqlite::Connection::open(db)?;
    // Only youtube.com cookies authenticate music.youtube.com. The same cookie
    // names also exist for google.com with different values; sending both makes
    // YouTube treat the request as anonymous. `ST-*` are large tracking cookies
    // unrelated to auth and can push the header past server limits.
    let mut stmt =
        conn.prepare("SELECT host, name, value FROM moz_cookies WHERE host LIKE '%youtube.com'")?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
        ))
    })?;
    let mut pairs: Vec<(String, String)> = Vec::new();
    for row in rows.flatten() {
        let (_, name, value) = row;
        if name.starts_with("ST-") {
            continue;
        }
        if !pairs.iter().any(|(n, _)| *n == name) {
            pairs.push((name, value));
        }
    }
    let cookie = pairs
        .iter()
        .map(|(n, v)| format!("{n}={v}"))
        .collect::<Vec<_>>()
        .join("; ");
    if extract_sapisid(&cookie).is_none() {
        bail!("no signed-in YouTube session in this Firefox profile");
    }
    Ok(cookie)
}

pub fn cookie_from_chromium(browser: &str) -> Result<String> {
    let base = home_dir().join(".config");
    let candidates = match browser {
        "chrome" | "google-chrome" => vec![base.join("google-chrome")],
        "chromium" => vec![base.join("chromium")],
        "brave" | "brave-browser" => vec![base.join("BraveSoftware").join("Brave-Browser")],
        "vivaldi" => vec![base.join("vivaldi")],
        "edge" | "microsoft-edge" => vec![base.join("microsoft-edge")],
        "opera" => vec![base.join("opera")],
        other => bail!("unsupported browser: {other}"),
    };
    for dir in candidates {
        if dir.is_dir() {
            // Chromium encrypts cookie values with an OS keyring key on modern
            // versions. Reading that safely is out of scope; point the user at
            // a cookie export instead of silently importing nothing.
            bail!(
                "{} cookies are encrypted; export a Netscape cookies.txt and run \
                 `ytm setup --cookies-file <path>`",
                browser
            );
        }
    }
    bail!("no {browser} profile found")
}

pub fn import_cookie(cookie: &str) -> Result<Auth> {
    let auth = auth_from_cookie(cookie)?;
    auth.save()?;
    Ok(auth)
}

pub fn detect_cookie() -> Result<String> {
    if let Ok(cookie) = cookie_from_firefox() {
        return Ok(cookie);
    }
    if let Ok(cookie) = cookie_from_netscape(&config_dir().join("stream_cookies.txt")) {
        return Ok(cookie);
    }
    bail!("no browser session detected; pass --cookie or --cookies-file, or sign in with Firefox")
}

#[cfg(test)]
mod tests {
    use super::*;

    const COOKIE: &str = "PREF=f1=50000000; __Secure-3PAPISID=abc123; SAPISID=def; SID=xyz";

    #[test]
    fn extracts_secure_sapisid_first() {
        assert_eq!(extract_sapisid(COOKIE).as_deref(), Some("abc123"));
        assert_eq!(
            extract_sapisid("SAPISID=plain; SID=x").as_deref(),
            Some("plain")
        );
    }

    #[test]
    fn authorization_has_timestamp_and_40_hex_digits() {
        let value = sapisid_hash("abc", ORIGIN);
        let (_, hash) = value.split_once('_').unwrap();
        assert_eq!(hash.len(), 40);
        assert!(value.starts_with("SAPISIDHASH "));
    }

    #[test]
    fn bare_sapisid_is_accepted() {
        let cookie = normalize_cookie_input("abc123").unwrap();
        assert!(cookie.contains("__Secure-3PAPISID=abc123"));
        assert_eq!(extract_sapisid(&cookie).as_deref(), Some("abc123"));
    }

    #[test]
    fn rejects_cookie_without_auth() {
        assert!(auth_from_cookie("PREF=x; SID=y").is_err());
    }

    #[test]
    fn netscape_import_reads_httponly_and_skips_google_domain() {
        let path = std::env::temp_dir().join(format!(
            "ytm-netscape-test-{}-{:?}.txt",
            std::process::id(),
            std::thread::current().id()
        ));
        fs::write(
            &path,
            "# Netscape HTTP Cookie File\n\
             #HttpOnly_.youtube.com\tTRUE\t/\tTRUE\t0\t__Secure-3PAPISID\tabc123\n\
             .google.com\tTRUE\t/\tFALSE\t0\tSAPISID\tgoogle-value\n\
             .youtube.com\tTRUE\t/\tFALSE\t0\tSAPISID\tyoutube-value\n",
        )
        .unwrap();
        let cookie = cookie_from_netscape(&path).unwrap();
        assert!(cookie.contains("__Secure-3PAPISID=abc123"));
        assert!(cookie.contains("SAPISID=youtube-value"));
        assert!(!cookie.contains("google-value"));
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn finds_profiles_from_ini_and_cookie_dirs() {
        let base = std::env::temp_dir().join(format!(
            "ytm-profiles-test-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let profile = base.join("abc.default");
        fs::create_dir_all(&profile).unwrap();
        fs::write(
            base.join("profiles.ini"),
            "[General]\nStartWithLastProfile=1\n\n[Profile0]\nName=default\nIsRelative=1\nPath=abc.default\n",
        )
        .unwrap();
        assert_eq!(profiles_in(&base), vec![profile]);

        // Without a profiles.ini, subdirectories that hold a cookie database
        // are still discovered (some Zen builds do this).
        let other = base.join("nested");
        fs::create_dir_all(&other).unwrap();
        fs::write(other.join("cookies.sqlite"), b"").unwrap();
        fs::remove_file(base.join("profiles.ini")).unwrap();
        assert_eq!(profiles_in(&base), vec![other]);

        let _ = fs::remove_dir_all(&base);
    }
}
