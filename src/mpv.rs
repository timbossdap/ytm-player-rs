//! mpv subprocess wrapper over JSON IPC.
//!
//! Running mpv as a separate process (rather than embedding libmpv) keeps the
//! TUI's memory tiny and lets mpv own audio decoding/caching. The reader
//! thread throttles position events so the UI never wakes at frame rate.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

use crate::config;

#[derive(Clone, Debug)]
pub enum MpvEvent {
    Position(f64),
    Duration(f64),
    Pause(bool),
    Idle,
    Volume(f64),
    FileLoaded,
    EndFile { reason: String },
    Closed(String),
}

pub struct Mpv {
    child: Child,
    writer: UnixStream,
    socket: PathBuf,
}

impl Mpv {
    pub fn available() -> bool {
        Command::new("mpv")
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }

    pub fn spawn(volume: u8) -> Result<(Self, Receiver<MpvEvent>)> {
        let mut socket = config::socket_path();
        socket.set_file_name("ytm-mpv.sock");
        if socket.to_string_lossy().len() > 100 {
            socket = PathBuf::from(format!("/tmp/ytm-mpv-{}.sock", std::process::id()));
        }
        let _ = std::fs::remove_file(&socket);
        let mut args = vec![
            "--no-config".to_string(),
            "--idle=yes".to_string(),
            "--no-video".to_string(),
            "--audio-display=no".to_string(),
            "--no-terminal".to_string(),
            format!("--input-ipc-server={}", socket.display()),
            format!("--volume={}", volume.min(100)),
            "--gapless-audio=yes".to_string(),
            "--cache=yes".to_string(),
            "--demuxer-max-bytes=64MiB".to_string(),
            "--demuxer-max-back-bytes=16MiB".to_string(),
            "--stream-lavf-o=request_size=10485760,multiple_requests=1".to_string(),
            "--msg-level=all=warn".to_string(),
            "--input-default-bindings=no".to_string(),
            "--input-vo-keyboard=no".to_string(),
        ];
        if let Ok(ao) = std::env::var("YTM_MPV_AO") {
            args.push(format!("--ao={ao}"));
        }
        let child = Command::new("mpv")
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("starting mpv (is mpv installed?)")?;

        let deadline = Instant::now() + Duration::from_secs(4);
        let stream = loop {
            match UnixStream::connect(&socket) {
                Ok(stream) => break stream,
                Err(err) => {
                    if Instant::now() > deadline {
                        let _ = std::fs::remove_file(&socket);
                        bail!("mpv IPC socket did not appear: {err}");
                    }
                    thread::sleep(Duration::from_millis(40));
                }
            }
        };
        let reader = stream.try_clone()?;
        let (tx, rx) = mpsc::channel();
        thread::Builder::new()
            .name("mpv-events".into())
            .spawn(move || read_events(reader, tx))
            .context("spawning mpv event reader")?;

        let player = Self {
            child,
            writer: stream,
            socket,
        };
        // Observe only what the UI consumes; mpv's defaults already cover
        // seeking and gapless transitions.
        for (id, prop) in [
            (1, "time-pos"),
            (2, "pause"),
            (3, "duration"),
            (4, "idle-active"),
            (5, "volume"),
        ] {
            let _ = player.command(json!(["observe_property", id, prop]));
        }
        Ok((player, rx))
    }

    pub fn command(&self, command: Value) -> Result<()> {
        // mpv's JSON IPC protocol expects {"command": [...]}; a bare array is
        // silently ignored. Accept either form at the call site.
        let payload = if command.is_array() {
            json!({ "command": command })
        } else {
            command
        };
        let mut guard = &self.writer;
        let line = payload.to_string();
        guard.write_all(line.as_bytes())?;
        guard.write_all(b"\n")?;
        guard.flush()?;
        Ok(())
    }

    pub fn load(&self, url: &str) -> Result<()> {
        self.command(json!(["loadfile", url, "replace"]))?;
        self.command(json!(["set_property", "pause", false]))?;
        Ok(())
    }

    pub fn set_pause(&self, paused: bool) -> Result<()> {
        self.command(json!(["set_property", "pause", paused]))
    }

    pub fn set_volume(&self, volume: u8) -> Result<()> {
        self.command(json!(["set_property", "volume", volume.min(100)]))
    }

    pub fn seek_absolute(&self, seconds: f64) -> Result<()> {
        self.command(json!(["seek", seconds, "absolute"]))
    }
}

impl Drop for Mpv {
    fn drop(&mut self) {
        let _ = self.command(json!(["quit"]));
        for _ in 0..10 {
            if let Ok(Some(_)) = self.child.try_wait() {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = std::fs::remove_file(&self.socket);
    }
}

fn read_events(stream: UnixStream, tx: Sender<MpvEvent>) {
    let reader = BufReader::new(stream);
    let mut last_position = Instant::now() - Duration::from_secs(1);
    for line in reader.lines() {
        let Ok(line) = line else { break };
        let Ok(value): std::result::Result<Value, _> = serde_json::from_str(&line) else {
            continue;
        };
        let Some(event) = value.get("event").and_then(|v| v.as_str()) else {
            continue;
        };
        match event {
            "property-change" => {
                let name = value.get("name").and_then(|v| v.as_str()).unwrap_or("");
                let data = value.get("data").cloned().unwrap_or(Value::Null);
                let out = match name {
                    "time-pos" => {
                        // Throttle to ~4 Hz: enough for lyrics and progress,
                        // far below mpv's per-frame callbacks.
                        if last_position.elapsed() < Duration::from_millis(250) {
                            continue;
                        }
                        last_position = Instant::now();
                        data.as_f64().map(MpvEvent::Position)
                    }
                    "duration" => data.as_f64().map(MpvEvent::Duration),
                    "pause" => data.as_bool().map(MpvEvent::Pause),
                    "idle-active" => data.as_bool().map(|_| MpvEvent::Idle),
                    "volume" => data.as_f64().map(MpvEvent::Volume),
                    _ => None,
                };
                if let Some(event) = out {
                    if tx.send(event).is_err() {
                        break;
                    }
                }
            }
            "file-loaded" => {
                if tx.send(MpvEvent::FileLoaded).is_err() {
                    break;
                }
            }
            "end-file" => {
                let reason = value
                    .pointer("/reason")
                    .and_then(|v| v.as_str())
                    .unwrap_or("eof")
                    .to_string();
                if tx.send(MpvEvent::EndFile { reason }).is_err() {
                    break;
                }
            }
            "shutdown" => {
                let _ = tx.send(MpvEvent::Closed("mpv shut down".into()));
                break;
            }
            _ => {}
        }
    }
    let _ = tx.send(MpvEvent::Closed("mpv exited".into()));
}
