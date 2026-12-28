//! Optional playback reporting to YouTube Music.
//!
//! With `playback.sync_history_to_ytmusic = true` and a signed-in session,
//! plays in the TUI are reported to the same `videostats*` endpoints the
//! official player uses. That is what makes them appear in the account's
//! YouTube Music history (and therefore in Recaps and recommendations).
//!
//! It is off by default. When enabled it costs one player request per track
//! plus a handful of tiny HTTP GETs while the track plays; one worker thread
//! sleeps between reports, so idle CPU stays at zero. The UI thread only
//! forwards position/pause updates over a channel.

use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use rand::Rng;

use crate::api::{Api, PlaybackTracking};
use crate::auth::Auth;
use crate::config;

/// What the UI tells the reporter. Only a few small messages per playback.
pub enum SyncMsg {
    Position(f64),
    Paused(bool),
    Stop,
}

/// Handle to the reporter thread for the current track.
pub struct HistorySync {
    tx: Sender<SyncMsg>,
}

impl HistorySync {
    /// Start reporting a freshly loaded track. The thread fetches the
    /// tracking URLs itself, so this never blocks the UI.
    pub fn start(api: Arc<Api>, auth: Auth, video_id: String, position: f64) -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        let spawned = thread::Builder::new()
            .name("ytm-history".into())
            .spawn(move || run(api, auth, video_id, position, rx));
        if let Err(err) = spawned {
            config::log(&format!("history sync: could not start worker: {err}"));
        }
        Self { tx }
    }

    pub fn position(&self, position: f64) {
        let _ = self.tx.send(SyncMsg::Position(position));
    }

    pub fn set_paused(&self, paused: bool) {
        let _ = self.tx.send(SyncMsg::Paused(paused));
    }

    /// Ask the worker to send its final report and exit.
    pub fn stop(&mut self) {
        let _ = self.tx.send(SyncMsg::Stop);
    }
}

fn run(api: Arc<Api>, auth: Auth, video_id: String, position: f64, rx: Receiver<SyncMsg>) {
    let tracking = match api.playback_tracking(&video_id) {
        Ok(tracking) => tracking,
        Err(err) => {
            config::log(&format!("history sync: no tracking for {video_id}: {err}"));
            return;
        }
    };
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(10))
        .user_agent(&auth.user_agent)
        .build();
    let cpn = nonce();
    if let Err(err) = send(&agent, &auth, &playback_url(&tracking.playback_url, &cpn)) {
        config::log(&format!("history sync: start beacon failed: {err}"));
        return;
    }
    config::log(&format!("history sync: reporting {video_id}"));

    let started = Instant::now();
    let every = flush_interval(&tracking);
    let gaps = report_gaps(&tracking);
    let mut position = position.max(0.0);
    let mut last_cmt = position;
    let mut last_report = started;
    let mut paused = false;
    let mut index = 0usize;
    let mut next = started + Duration::from_secs_f64(gaps.first().copied().unwrap_or(every));

    loop {
        if paused {
            match rx.recv() {
                Ok(SyncMsg::Position(pos)) => position = pos.max(0.0),
                Ok(SyncMsg::Paused(false)) => {
                    paused = false;
                    index = 0;
                    let elapsed = started.elapsed().as_secs_f64();
                    let gap = gaps.first().copied().unwrap_or(every);
                    let _ = report(
                        &agent,
                        &auth,
                        &tracking,
                        &cpn,
                        Report {
                            position,
                            heard: (position, position),
                            elapsed,
                            next_in: gap,
                            paused: false,
                            final_report: false,
                        },
                    );
                    last_cmt = position;
                    last_report = Instant::now();
                    next = last_report + Duration::from_secs_f64(gap);
                }
                Ok(SyncMsg::Paused(true)) => {}
                Ok(SyncMsg::Stop) | Err(_) => {
                    finalize(
                        &agent,
                        &auth,
                        &tracking,
                        &cpn,
                        started,
                        position,
                        last_cmt,
                        last_report,
                    );
                    return;
                }
            }
            continue;
        }

        let now = Instant::now();
        if now >= next {
            let elapsed = started.elapsed().as_secs_f64();
            let since_last = now.saturating_duration_since(last_report).as_secs_f64();
            index += 1;
            let gap = gaps.get(index).copied().unwrap_or(every);
            let _ = report(
                &agent,
                &auth,
                &tracking,
                &cpn,
                Report {
                    position,
                    heard: heard(last_cmt, position, since_last),
                    elapsed,
                    next_in: gap,
                    paused: false,
                    final_report: false,
                },
            );
            last_cmt = position;
            last_report = now;
            next = now + Duration::from_secs_f64(gap);
            continue;
        }

        let wait = next.saturating_duration_since(now);
        match rx.recv_timeout(wait) {
            Ok(SyncMsg::Position(pos)) => position = pos.max(0.0),
            Ok(SyncMsg::Paused(true)) => {
                paused = true;
                let elapsed = started.elapsed().as_secs_f64();
                let since_last = Instant::now()
                    .saturating_duration_since(last_report)
                    .as_secs_f64();
                let _ = report(
                    &agent,
                    &auth,
                    &tracking,
                    &cpn,
                    Report {
                        position,
                        heard: heard(last_cmt, position, since_last),
                        elapsed,
                        next_in: 0.0,
                        paused: true,
                        final_report: false,
                    },
                );
                last_cmt = position;
                last_report = Instant::now();
            }
            Ok(SyncMsg::Paused(false)) => {}
            Ok(SyncMsg::Stop) | Err(RecvTimeoutError::Disconnected) => {
                finalize(
                    &agent,
                    &auth,
                    &tracking,
                    &cpn,
                    started,
                    position,
                    last_cmt,
                    last_report,
                );
                return;
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

fn finalize(
    agent: &ureq::Agent,
    auth: &Auth,
    tracking: &PlaybackTracking,
    cpn: &str,
    started: Instant,
    position: f64,
    last_cmt: f64,
    last_report: Instant,
) {
    let elapsed = started.elapsed().as_secs_f64();
    let since_last = Instant::now()
        .saturating_duration_since(last_report)
        .as_secs_f64();
    let _ = report(
        agent,
        auth,
        tracking,
        cpn,
        Report {
            position,
            heard: heard(last_cmt, position, since_last),
            elapsed,
            next_in: 0.0,
            paused: true,
            final_report: true,
        },
    );
}

struct Report {
    position: f64,
    heard: (f64, f64),
    elapsed: f64,
    next_in: f64,
    paused: bool,
    final_report: bool,
}

fn report(
    agent: &ureq::Agent,
    auth: &Auth,
    tracking: &PlaybackTracking,
    cpn: &str,
    report: Report,
) -> Result<()> {
    let mut params = vec![
        ("ver", "2".to_string()),
        ("c", "WEB_REMIX".to_string()),
        ("cpn", cpn.to_string()),
        ("cmt", seconds(report.position)),
        ("st", seconds(report.heard.0)),
        ("et", seconds(report.heard.1)),
        ("rt", seconds(report.elapsed)),
        (
            "state",
            if report.paused { "paused" } else { "playing" }.to_string(),
        ),
    ];
    if report.next_in > 0.0 && !report.paused && !report.final_report {
        params.push(("rtn", seconds(report.next_in)));
    }
    if report.final_report {
        params.push(("final", "1".to_string()));
    }
    send(agent, auth, &with_params(&tracking.watchtime_url, &params))
}

fn playback_url(base: &str, cpn: &str) -> String {
    with_params(
        base,
        &[
            ("ver", "2".to_string()),
            ("c", "WEB_REMIX".to_string()),
            ("cpn", cpn.to_string()),
        ],
    )
}

/// The stretch heard since the previous report. A backward jump or a forward
/// seek (a delta much larger than wall-clock time) reports no listening, so a
/// skip never inflates the watch time.
fn heard(last_cmt: f64, position: f64, since_last: f64) -> (f64, f64) {
    if position > last_cmt && position - last_cmt <= since_last + 5.0 {
        (last_cmt, position)
    } else {
        (position, position)
    }
}

/// Gaps between reports: the player's scheduled flushes (10, 20, 30 seconds
/// by default), then one every flush interval (40 seconds).
fn report_gaps(tracking: &PlaybackTracking) -> Vec<f64> {
    let every = flush_interval(tracking);
    let mut flushes: Vec<f64> = tracking
        .flushes
        .iter()
        .copied()
        .filter(|seconds| *seconds > 0.0)
        .collect();
    flushes.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    if flushes.is_empty() {
        flushes = vec![10.0, 20.0, 30.0];
    }
    let mut gaps = Vec::with_capacity(flushes.len() + 1);
    let mut previous = 0.0;
    for flush in flushes {
        if flush > previous {
            gaps.push(flush - previous);
            previous = flush;
        }
    }
    gaps.push(every);
    gaps
}

fn flush_interval(tracking: &PlaybackTracking) -> f64 {
    if tracking.flush_interval > 0.0 {
        tracking.flush_interval
    } else {
        40.0
    }
}

fn with_params(base: &str, params: &[(&str, String)]) -> String {
    if params.is_empty() {
        return base.to_string();
    }
    let separator = if base.contains('?') { '&' } else { '?' };
    let query = params
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join("&");
    format!("{base}{separator}{query}")
}

fn send(agent: &ureq::Agent, auth: &Auth, url: &str) -> Result<()> {
    let mut request = agent.get(url);
    for (key, value) in auth.headers() {
        request = request.set(&key, &value);
    }
    match request.call() {
        Ok(_) => Ok(()),
        Err(ureq::Error::Status(code, _)) => Err(anyhow!("HTTP {code}")),
        Err(ureq::Error::Transport(err)) => Err(anyhow!("network error: {err}")),
    }
}

/// Seconds as the player writes them: up to millisecond precision, without
/// trailing zeros ("10", "12.5").
fn seconds(value: f64) -> String {
    let mut text = format!("{value:.3}");
    while text.ends_with('0') {
        text.pop();
    }
    if text.ends_with('.') {
        text.pop();
    }
    if text == "-0" {
        text = "0".into();
    }
    text
}

/// The 16 URL-safe characters that identify one playback.
fn nonce() -> String {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-_";
    let mut rng = rand::thread_rng();
    (0..16)
        .map(|_| ALPHABET[rng.gen_range(0..ALPHABET.len())] as char)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tracking() -> PlaybackTracking {
        PlaybackTracking {
            playback_url: "https://s.youtube.com/api/stats/playback?docid=x".into(),
            watchtime_url: "https://s.youtube.com/api/stats/watchtime?docid=x".into(),
            flushes: vec![10.0, 20.0, 30.0],
            flush_interval: 40.0,
        }
    }

    #[test]
    fn builds_report_schedule() {
        assert_eq!(report_gaps(&tracking()), vec![10.0, 10.0, 10.0, 40.0]);
    }

    #[test]
    fn falls_back_to_default_schedule() {
        let mut t = tracking();
        t.flushes.clear();
        assert_eq!(report_gaps(&t), vec![10.0, 10.0, 10.0, 40.0]);
    }

    #[test]
    fn appends_parameters_to_existing_query() {
        let url = playback_url("https://s.youtube.com/api/stats/playback?docid=x", "abc");
        assert!(url.starts_with("https://s.youtube.com/api/stats/playback?docid=x&"));
        assert!(url.contains("cpn=abc"));
        assert!(url.contains("ver=2"));
    }

    #[test]
    fn skips_are_not_counted_as_listening() {
        // A normal 10-second interval is heard.
        assert_eq!(heard(0.0, 10.0, 10.0), (0.0, 10.0));
        // Jumping forward by a minute is a seek, not listening.
        assert_eq!(heard(10.0, 70.0, 10.0), (70.0, 70.0));
        // Seeking backwards reports no stretch.
        assert_eq!(heard(50.0, 5.0, 10.0), (5.0, 5.0));
    }

    #[test]
    fn seconds_are_trimmed() {
        assert_eq!(seconds(10.0), "10");
        assert_eq!(seconds(12.5), "12.5");
        assert_eq!(seconds(12.3456), "12.346");
    }
}
