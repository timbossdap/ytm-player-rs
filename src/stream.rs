//! Native stream URL resolution through YouTube's ANDROID_VR Innertube client.
//! No Python, no yt-dlp process: one HTTPS request per track.

use std::path::PathBuf;
use std::sync::OnceLock;

use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};

use crate::auth::SharedAuth;
use crate::config;

const PLAYER_UA: &str = "com.google.android.apps.youtube.vr.oculus/1.62.27 (Linux; U; Android 12; en_US; Quest 3 Build/SQ3A.220605.009.A1) gzip";
const VISIONOS_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15";
const PLAYER_URL: &str = "https://www.youtube.com/youtubei/v1/player?prettyPrint=false";
const CONFIG_URL: &str = "https://www.youtube.com/youtubei/v1/config?prettyPrint=false&alt=json";

#[derive(Clone, Debug)]
pub struct StreamInfo {
    pub url: String,
    #[allow(dead_code)]
    pub itag: u64,
    pub bitrate: u64,
    pub mime: String,
}

#[derive(Clone, Debug, Default)]
pub struct YtdlpOptions {
    pub cookies_file: String,
    pub use_session_cookies: bool,
    pub cookie_browser: String,
    pub remote_components: String,
    pub js_runtimes: String,
}

pub struct StreamResolver {
    agent: ureq::Agent,
    auth: Option<SharedAuth>,
    quality: String,
    ytdlp: YtdlpOptions,
}

impl StreamResolver {
    pub fn new(
        auth: SharedAuth,
        quality: &str,
        timeout_secs: u64,
        use_cookies: bool,
        ytdlp: YtdlpOptions,
    ) -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout(std::time::Duration::from_secs(timeout_secs.clamp(5, 60)))
            .user_agent(PLAYER_UA)
            .build();
        Self {
            agent,
            auth: if use_cookies { Some(auth) } else { None },
            quality: quality.to_ascii_lowercase(),
            ytdlp,
        }
    }

    fn cookie(&self) -> Option<String> {
        self.auth.as_ref().and_then(|auth| {
            auth.read()
                .unwrap_or_else(|err| err.into_inner())
                .cookie
                .clone()
        })
    }

    /// Native resolution first (one small HTTPS request, no subprocess), then
    /// yt-dlp when it is installed and installed JS solvers can get past a
    /// per-video bot check.
    pub fn resolve_with_fallback(&self, video_id: &str) -> Result<StreamInfo> {
        match self.resolve(video_id) {
            Ok(info) => Ok(info),
            Err(native) => {
                if !ytdlp_available() {
                    return Err(native);
                }
                self.resolve_with_ytdlp(video_id)
                    .map_err(|fallback| anyhow!("{native}; yt-dlp fallback: {fallback}"))
            }
        }
    }

    fn resolve_with_ytdlp(&self, video_id: &str) -> Result<StreamInfo> {
        let mut cmd = std::process::Command::new("yt-dlp");
        cmd.args([
            "--no-warnings",
            "--no-playlist",
            "--no-progress",
            "-f",
            "bestaudio/best",
            "-g",
        ]);
        let cookie_file = if !self.ytdlp.cookies_file.trim().is_empty() {
            Some(PathBuf::from(config::shellexpand_home(
                &self.ytdlp.cookies_file,
            )))
        } else if self.ytdlp.use_session_cookies {
            Some(config::config_dir().join("stream_cookies.txt"))
        } else {
            None
        };
        if let Some(path) = cookie_file {
            if path.exists() {
                cmd.arg("--cookies").arg(path);
            }
        } else if !self.ytdlp.cookie_browser.trim().is_empty() {
            cmd.arg("--cookies-from-browser")
                .arg(self.ytdlp.cookie_browser.trim());
        }
        if !self.ytdlp.remote_components.trim().is_empty() {
            cmd.arg("--remote-components")
                .arg(self.ytdlp.remote_components.trim());
        }
        if !self.ytdlp.js_runtimes.trim().is_empty() {
            cmd.arg("--js-runtimes").arg(self.ytdlp.js_runtimes.trim());
        }
        cmd.arg(format!("https://music.youtube.com/watch?v={video_id}"));
        let output = cmd.output().map_err(|e| anyhow!("running yt-dlp: {e}"))?;
        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr);
            bail!(
                "yt-dlp failed: {}",
                err.lines().last().unwrap_or("unknown error")
            );
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let url = stdout
            .lines()
            .map(str::trim)
            .find(|line| line.starts_with("http"))
            .map(str::to_string)
            .ok_or_else(|| anyhow!("yt-dlp returned no stream URL"))?;
        let itag = url
            .split('&')
            .find_map(|part| part.strip_prefix("itag="))
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0);
        Ok(StreamInfo {
            url,
            itag,
            bitrate: 0,
            mime: "audio/webm".into(),
        })
    }

    /// Ask ANDROID_VR first. It is the cheapest client (one small request),
    /// but YouTube intermittently answers it with "Sign in to confirm you're
    /// not a bot". In that case retry once as VISIONOS, which still returns
    /// plain `url` formats. The failed response carries a `visitorData` token
    /// that VISIONOS needs, so no extra page fetch is involved.
    pub fn resolve(&self, video_id: &str) -> Result<StreamInfo> {
        let body = android_vr_body(video_id);
        match self.player_request(&body, PLAYER_UA, &[]) {
            Ok(value) => match ensure_playable(&value) {
                Ok(()) => select_stream(&value, &self.quality),
                Err(primary) => {
                    let visitor = visitor_from(&value);
                    self.resolve_visionos(video_id, visitor, primary)
                }
            },
            Err(primary) => self.resolve_visionos(video_id, None, primary),
        }
    }

    fn resolve_visionos(
        &self,
        video_id: &str,
        visitor: Option<String>,
        primary: anyhow::Error,
    ) -> Result<StreamInfo> {
        let Some(visitor) = visitor.or_else(|| self.fetch_visitor_data()) else {
            return Err(anyhow!("{primary}; VISIONOS fallback: no visitor data"));
        };
        let body = visionos_body(video_id, &visitor);
        let value =
            match self.player_request(&body, VISIONOS_UA, &[("X-Goog-Visitor-Id", &visitor)]) {
                Ok(value) => value,
                Err(err) => return Err(anyhow!("{primary}; VISIONOS fallback: {err}")),
            };
        if let Err(err) = ensure_playable(&value) {
            return Err(anyhow!("{primary}; VISIONOS fallback: {err}"));
        }
        select_stream(&value, &self.quality)
            .map_err(|err| anyhow!("{primary}; VISIONOS fallback: {err}"))
    }

    fn player_request(
        &self,
        body: &Value,
        user_agent: &str,
        extra_headers: &[(&str, &str)],
    ) -> Result<Value> {
        let mut req = self
            .agent
            .post(PLAYER_URL)
            .set("Content-Type", "application/json")
            .set("Origin", "https://www.youtube.com")
            .set("User-Agent", user_agent);
        if let Some(cookie) = self.cookie() {
            req = req.set("Cookie", &cookie);
        }
        for (name, value) in extra_headers {
            req = req.set(name, value);
        }
        let response = match req.send_json(body) {
            Ok(resp) => resp,
            Err(ureq::Error::Status(code, resp)) => {
                let text = resp.into_string().unwrap_or_default();
                bail!(
                    "stream API error {code}: {}",
                    text.chars().take(160).collect::<String>()
                );
            }
            Err(ureq::Error::Transport(err)) => return Err(anyhow!("network error: {err}")),
        };
        Ok(response.into_json()?)
    }

    /// Fetch a visitor token when the primary request failed before returning
    /// a JSON body (transport error or HTTP status error).
    fn fetch_visitor_data(&self) -> Option<String> {
        let body = json!({
            "context": {
                "client": {
                    "clientName": "WEB",
                    "clientVersion": "2.20260708.00.00",
                    "hl": "en",
                    "gl": "US"
                },
                "user": {}
            }
        });
        let mut req = self
            .agent
            .post(CONFIG_URL)
            .set("Content-Type", "application/json")
            .set("Origin", "https://www.youtube.com");
        if let Some(cookie) = self.cookie() {
            req = req.set("Cookie", &cookie);
        }
        let value: Value = req.send_json(&body).ok()?.into_json().ok()?;
        visitor_from(&value)
    }
}

fn android_vr_body(video_id: &str) -> Value {
    json!({
        "context": {
            "client": {
                "clientName": "ANDROID_VR",
                "clientVersion": "1.62.27",
                "androidSdkVersion": 32,
                "osName": "Android",
                "osVersion": "12",
                "deviceMake": "Oculus",
                "deviceModel": "Quest 3",
                "hl": "en",
                "gl": "US"
            },
            "user": { "lockedSafetyMode": false }
        },
        "videoId": video_id,
        "contentCheckOk": true,
        "racyCheckOk": true
    })
}

fn visionos_body(video_id: &str, visitor: &str) -> Value {
    json!({
        "context": {
            "client": {
                "clientName": "VISIONOS",
                "clientVersion": "1.02",
                "deviceMake": "Apple",
                "deviceModel": "RealityDevice17,1",
                "osName": "visionOS",
                "osVersion": "26.5.23O471",
                "hl": "en",
                "gl": "US",
                "visitorData": visitor
            },
            "user": {}
        },
        "videoId": video_id,
        "contentCheckOk": true,
        "racyCheckOk": true
    })
}

fn ensure_playable(value: &Value) -> Result<()> {
    let status = value
        .pointer("/playabilityStatus/status")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if status == "OK" {
        return Ok(());
    }
    let reason = value
        .pointer("/playabilityStatus/reason")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown");
    if reason.to_ascii_lowercase().contains("not a bot") {
        bail!("YouTube asked for sign-in verification (bot check): {reason}");
    }
    if status == "LOGIN_REQUIRED" {
        bail!("this track needs a signed-in session (`ytm setup`): {reason}");
    }
    bail!("track unavailable ({status}): {reason}");
}

fn visitor_from(value: &Value) -> Option<String> {
    value
        .pointer("/responseContext/visitorData")
        .and_then(|v| v.as_str())
        .map(percent_decode)
        .filter(|s| !s.is_empty())
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(high), Some(low)) = (hex_value(bytes[i + 1]), hex_value(bytes[i + 2])) {
                out.push(high * 16 + low);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn ytdlp_available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        std::process::Command::new("yt-dlp")
            .arg("--version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    })
}

pub fn select_stream(value: &Value, quality: &str) -> Result<StreamInfo> {
    let formats = value
        .pointer("/streamingData/adaptiveFormats")
        .and_then(|v| v.as_array())
        .ok_or_else(|| anyhow!("no adaptive audio formats returned"))?;
    let mut audio: Vec<StreamInfo> = formats
        .iter()
        .filter_map(|f| {
            let mime = f.get("mimeType")?.as_str()?;
            if !mime.starts_with("audio/") {
                return None;
            }
            let url = f.get("url")?.as_str()?.to_string();
            Some(StreamInfo {
                url,
                itag: f.get("itag").and_then(|v| v.as_u64()).unwrap_or(0),
                bitrate: f.get("bitrate").and_then(|v| v.as_u64()).unwrap_or(0),
                mime: mime.to_string(),
            })
        })
        .collect();
    if audio.is_empty() {
        bail!("no audio-only streams returned");
    }
    // Prefer Opus/WebM, which mpv decodes natively and which YouTube serves
    // at the highest audio quality.
    audio.sort_by_key(|f| f.bitrate);
    let choose = match quality {
        "low" => audio
            .iter()
            .filter(|f| f.bitrate <= 70_000)
            .max_by_key(|f| f.bitrate)
            .or_else(|| audio.first()),
        "medium" => audio
            .iter()
            .filter(|f| f.bitrate <= 165_000)
            .max_by_key(|f| f.bitrate)
            .or_else(|| audio.last()),
        _ => audio.last(),
    };
    choose
        .cloned()
        .ok_or_else(|| anyhow!("no suitable audio stream"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_quality_tiers() {
        let sample = json!({
            "streamingData": {"adaptiveFormats": [
                {"itag": 249, "mimeType": "audio/webm; codecs=opus", "bitrate": 50000, "url": "a"},
                {"itag": 140, "mimeType": "audio/mp4; codecs=mp4a.40.2", "bitrate": 129000, "url": "b"},
                {"itag": 251, "mimeType": "audio/webm; codecs=opus", "bitrate": 160000, "url": "c"},
                {"itag": 137, "mimeType": "video/mp4", "bitrate": 4000000, "url": "v"}
            ]}
        });
        assert_eq!(select_stream(&sample, "high").unwrap().itag, 251);
        assert_eq!(select_stream(&sample, "medium").unwrap().itag, 251);
        assert_eq!(select_stream(&sample, "low").unwrap().itag, 249);
    }

    #[test]
    fn decodes_percent_escaped_visitor_data() {
        assert_eq!(
            percent_decode("CgtmYVl2RU14dXRDdyi4wvXYBjIKCgJISxIEGgAgEQ%3D%3D"),
            "CgtmYVl2RU14dXRDdyi4wvXYBjIKCgJISxIEGgAgEQ=="
        );
        assert_eq!(percent_decode("plain"), "plain");
        assert_eq!(percent_decode("bad%2"), "bad%2");
    }

    #[test]
    fn visionos_body_carries_visitor_and_video() {
        let body = visionos_body("abc", "visitor-token");
        assert_eq!(
            body.pointer("/context/client/clientName").unwrap(),
            "VISIONOS"
        );
        assert_eq!(
            body.pointer("/context/client/visitorData").unwrap(),
            "visitor-token"
        );
        assert_eq!(body.pointer("/videoId").unwrap(), "abc");
    }

    #[test]
    fn rejects_missing_formats() {
        assert!(select_stream(&json!({}), "high").is_err());
        assert!(select_stream(
            &json!({"streamingData":{"adaptiveFormats":[{"itag":137,"mimeType":"video/mp4","url":"v"}]}}),
            "high"
        )
        .is_err());
    }
}
