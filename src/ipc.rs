//! Unix-socket IPC: control a running TUI from another terminal.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::mpsc::Sender;
use std::sync::mpsc::SyncSender;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

use crate::config;

pub struct IpcRequest {
    pub command: String,
    pub args: Value,
    pub reply: SyncSender<Value>,
}

pub fn start(handler: Sender<IpcRequest>) -> Result<()> {
    let path = config::socket_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    if path.exists() {
        let _ = fs::remove_file(&path);
    }
    let listener = UnixListener::bind(&path)
        .with_context(|| format!("binding IPC socket {}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
    }
    std::thread::Builder::new()
        .name("ipc-server".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let handler = handler.clone();
                std::thread::spawn(move || handle_client(stream, handler));
            }
            let _ = fs::remove_file(&path);
        })
        .context("spawning IPC server")?;
    Ok(())
}

fn handle_client(stream: UnixStream, handler: Sender<IpcRequest>) {
    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    });
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() {
        return;
    }
    let request: Value = serde_json::from_str(line.trim()).unwrap_or(Value::Null);
    let command = request
        .get("command")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let args = request.get("args").cloned().unwrap_or(json!({}));
    if !VALID_COMMANDS.contains(&command.as_str()) {
        respond(
            &stream,
            json!({"ok": false, "error": format!("unknown command: {command}")}),
        );
        return;
    }
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    if handler
        .send(IpcRequest {
            command,
            args,
            reply: tx,
        })
        .is_err()
    {
        respond(
            &stream,
            json!({"ok": false, "error": "ytm-player is shutting down"}),
        );
        return;
    }
    match rx.recv_timeout(Duration::from_secs(30)) {
        Ok(response) => respond(&stream, response),
        Err(_) => respond(
            &stream,
            json!({"ok": false, "error": "timed out waiting for the TUI"}),
        ),
    }
}

fn respond(mut stream: &UnixStream, value: Value) {
    let _ = stream.write_all(value.to_string().as_bytes());
    let _ = stream.write_all(b"\n");
    let _ = stream.flush();
}

pub const VALID_COMMANDS: &[&str] = &[
    "play",
    "pause",
    "next",
    "prev",
    "seek",
    "now",
    "status",
    "queue",
    "queue_add",
    "queue_clear",
    "like",
    "dislike",
    "unlike",
    "play_index",
];

pub fn request(command: &str, args: Value, timeout: Duration) -> Result<Value> {
    let path = config::socket_path();
    let mut stream = UnixStream::connect(&path)
        .map_err(|_| anyhow::anyhow!("No running ytm-player instance found. Start `ytm` first."))?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    let payload = json!({"command": command, "args": args});
    stream.write_all(payload.to_string().as_bytes())?;
    stream.write_all(b"\n")?;
    stream.flush()?;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    if line.trim().is_empty() {
        bail!("empty response from ytm-player");
    }
    Ok(serde_json::from_str(line.trim())?)
}

pub fn remove_socket() {
    let _ = fs::remove_file(config::socket_path());
}

#[allow(dead_code)]
fn read_all(mut stream: UnixStream) -> std::io::Result<Vec<u8>> {
    let mut out = Vec::new();
    stream.read_to_end(&mut out)?;
    Ok(out)
}
