mod api;
mod app;
mod art;
mod auth;
mod config;
mod history_sync;
mod ipc;
mod keymap;
mod lyrics;
mod model;
mod mpv;
mod queue;
mod store;
mod stream;
mod ui;
mod util;

use std::io::{self, IsTerminal, Write};
use std::path::Path;
use std::process::Command as ProcessCommand;
use std::sync::mpsc;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use serde_json::{json, Value};

use api::{Api, SearchFilter};
use app::{App, Event};
use auth::Auth;
use config::Settings;

#[derive(Parser, Debug)]
#[command(
    name = "ytm",
    version,
    about = "YouTube Music in your terminal — Rust port of ytm-player"
)]
struct Cli {
    #[arg(long, help = "Verbose logging")]
    debug: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Configure a YouTube Music session from browser cookies
    Setup {
        #[arg(
            long,
            help = "Paste a raw Cookie header instead of detecting a browser"
        )]
        manual: bool,
        #[arg(long, help = "Browser to import cookies from (firefox, zen, ...)")]
        browser: Option<String>,
        #[arg(long, help = "Cookie header string")]
        cookie: Option<String>,
        #[arg(long, help = "Path to a Netscape cookies.txt file")]
        cookies_file: Option<String>,
        #[arg(long, default_value_t = 10, hide = true)]
        slots: u32,
    },
    /// Search YouTube Music and print JSON
    Search {
        #[arg(required = true, num_args = 1..)]
        query: Vec<String>,
        #[arg(short = 'f', long = "filter")]
        filter: Option<String>,
        #[arg(short = 'l', long, default_value_t = 20)]
        limit: usize,
        #[arg(long = "json")]
        compact: bool,
    },
    /// Print your yearly YouTube Music Recap as JSON
    Recap {
        #[arg(long = "json")]
        compact: bool,
    },
    /// Resume playback in the running TUI
    Play,
    /// Pause playback in the running TUI
    Pause,
    /// Skip to the next track
    Next,
    /// Go back to the previous track
    Prev,
    /// Seek within the current track (+10, -5, 1:30)
    Seek { offset: String },
    /// Print the current track as JSON
    Now {
        #[arg(long = "json")]
        compact: bool,
    },
    /// Print player status as JSON
    Status {
        #[arg(long = "json")]
        compact: bool,
    },
    /// Like the current track
    Like,
    /// Dislike the current track
    Dislike,
    /// Remove like/dislike from the current track
    Unlike,
    /// Show or manage the playback queue
    Queue {
        #[arg(long = "json")]
        compact: bool,
        #[command(subcommand)]
        command: Option<QueueCommand>,
    },
    /// Play a zero-based index in the current queue
    PlayIndex { index: i64 },
    /// Show recent play or search history
    History {
        #[arg(short = 'l', long, default_value_t = 50)]
        limit: usize,
        #[arg(long = "json")]
        compact: bool,
        #[command(subcommand)]
        command: Option<HistoryCommand>,
    },
    /// Show listening statistics
    Stats {
        #[arg(long = "json")]
        compact: bool,
    },
    /// Manage the audio cache
    Cache {
        #[command(subcommand)]
        command: Option<CacheCommand>,
    },
    /// Open config.toml in $EDITOR
    Config,
    /// Print a diagnostics report safe to share
    Report,
    /// Print diagnostics (same as report)
    Doctor {
        #[arg(long)]
        local: bool,
    },
    /// Spotify playlist import (not ported)
    Import { url: String },
}

#[derive(Subcommand, Debug)]
enum QueueCommand {
    /// Add a track to the queue by video ID
    Add { video_id: String },
    /// Clear the playback queue
    Clear,
}

#[derive(Subcommand, Debug)]
enum HistoryCommand {
    /// Show recent search history
    Search {
        #[arg(short = 'l', long, default_value_t = 50)]
        limit: usize,
        #[arg(long = "json")]
        compact: bool,
    },
}

#[derive(Subcommand, Debug)]
enum CacheCommand {
    /// Show cache size and statistics
    Status {
        #[arg(long = "json")]
        compact: bool,
    },
    /// Delete cached audio files
    Clear {
        #[arg(long, help = "Skip the confirmation prompt")]
        yes: bool,
    },
}

fn main() {
    let cli = Cli::parse();
    if let Err(err) = run(cli) {
        eprintln!("Error: {err}");
        std::process::exit(1);
    }
}

fn run(cli: Cli) -> Result<()> {
    match cli.command {
        None => run_tui(),
        Some(Command::Setup {
            manual,
            browser,
            cookie,
            cookies_file,
            slots,
        }) => setup(manual, browser, cookie, cookies_file, slots),
        Some(Command::Search {
            query,
            filter,
            limit,
            compact,
        }) => search(&query.join(" "), filter.as_deref(), limit, compact),
        Some(Command::Recap { compact }) => recap(compact),
        Some(Command::Play) => ipc_action("play", "Resumed.", json!({})),
        Some(Command::Pause) => ipc_action("pause", "Paused.", json!({})),
        Some(Command::Next) => ipc_action("next", "Skipped to next.", json!({})),
        Some(Command::Prev) => ipc_action("prev", "Went to previous.", json!({})),
        Some(Command::Seek { offset }) => ipc_action(
            "seek",
            &format!("Seeked to {offset}."),
            json!({"offset": offset}),
        ),
        Some(Command::Now { compact }) => {
            require_tui()?;
            let response = ipc::request("now", json!({}), Duration::from_secs(10))?;
            if response.get("ok").and_then(|v| v.as_bool()) == Some(true) {
                print_json(
                    response.get("data").cloned().unwrap_or(Value::Null),
                    compact,
                );
                Ok(())
            } else {
                bail!(error_of(&response));
            }
        }
        Some(Command::Status { compact }) => {
            require_tui()?;
            let response = ipc::request("status", json!({}), Duration::from_secs(10))?;
            if response.get("ok").and_then(|v| v.as_bool()) == Some(true) {
                print_json(
                    response.get("data").cloned().unwrap_or(Value::Null),
                    compact,
                );
                Ok(())
            } else {
                bail!(error_of(&response));
            }
        }
        Some(Command::Like) => ipc_action("like", "Liked current track.", json!({})),
        Some(Command::Dislike) => ipc_action("dislike", "Disliked current track.", json!({})),
        Some(Command::Unlike) => ipc_action(
            "unlike",
            "Removed like/dislike from current track.",
            json!({}),
        ),
        Some(Command::Queue {
            command: None,
            compact,
        }) => {
            require_tui()?;
            let response = ipc::request("queue", json!({}), Duration::from_secs(10))?;
            if response.get("ok").and_then(|v| v.as_bool()) == Some(true) {
                print_json(
                    response.get("data").cloned().unwrap_or(Value::Null),
                    compact,
                );
                Ok(())
            } else {
                bail!(error_of(&response));
            }
        }
        Some(Command::Queue {
            command: Some(QueueCommand::Add { video_id }),
            ..
        }) => ipc_action(
            "queue_add",
            &format!("Added {video_id} to queue."),
            json!({"video_id": video_id}),
        ),
        Some(Command::Queue {
            command: Some(QueueCommand::Clear),
            ..
        }) => ipc_action("queue_clear", "Queue cleared.", json!({})),
        Some(Command::PlayIndex { index }) => ipc_action(
            "play_index",
            &format!("Playing track at index {index}."),
            json!({"index": index}),
        ),
        Some(Command::History {
            limit,
            compact,
            command,
        }) => match command {
            Some(HistoryCommand::Search { limit, compact }) => {
                print_json(Value::Array(store::history_rows(limit, true)), compact);
                Ok(())
            }
            None => {
                print_json(Value::Array(store::history_rows(limit, false)), compact);
                Ok(())
            }
        },
        Some(Command::Stats { compact }) => {
            print_json(store::stats_from_db(), compact);
            Ok(())
        }
        Some(Command::Cache { command }) => match command {
            Some(CacheCommand::Status { compact }) => {
                let settings = Settings::load();
                let data = store::cache_status_standalone(&settings);
                if compact {
                    print_json(data, true);
                } else {
                    println!(
                        "Cache directory: {}",
                        data["cache_dir"].as_str().unwrap_or("")
                    );
                    println!("Cached files:    {}", data["file_count"]);
                    println!(
                        "Total size:      {}",
                        data["total_human"].as_str().unwrap_or("")
                    );
                    println!(
                        "Database size:   {}",
                        data["db_size_human"].as_str().unwrap_or("")
                    );
                }
                Ok(())
            }
            Some(CacheCommand::Clear { yes }) => cache_clear(yes),
            None => {
                let settings = Settings::load();
                let data = store::cache_status_standalone(&settings);
                println!(
                    "Cache directory: {}",
                    data["cache_dir"].as_str().unwrap_or("")
                );
                println!("Cached files:    {}", data["file_count"]);
                println!(
                    "Total size:      {}",
                    data["total_human"].as_str().unwrap_or("")
                );
                Ok(())
            }
        },
        Some(Command::Config) => config::open_config(),
        Some(Command::Report) => {
            println!("{}", report(false));
            Ok(())
        }
        Some(Command::Doctor { local }) => {
            println!("{}", report(local));
            Ok(())
        }
        Some(Command::Import { url }) => {
            bail!("Spotify import is not ported yet ({url}). Use `ytm search` and add tracks from the TUI.");
        }
    }
}

// ── Setup ──────────────────────────────────────────────────────────────

fn setup(
    manual: bool,
    browser: Option<String>,
    cookie: Option<String>,
    cookies_file: Option<String>,
    _slots: u32,
) -> Result<()> {
    config::ensure_dirs()?;
    let settings = Settings::load();
    let cookie_header = if let Some(cookie) = cookie {
        cookie
    } else if let Some(path) = cookies_file.or_else(|| {
        if settings.yt_dlp.cookies_file.trim().is_empty() {
            None
        } else {
            Some(settings.yt_dlp.cookies_file.clone())
        }
    }) {
        auth::cookie_from_netscape(Path::new(&path))?
    } else if manual {
        prompt_cookie()?
    } else {
        let requested = browser
            .as_deref()
            .map(|b| b.to_ascii_lowercase())
            .or_else(|| {
                if settings.yt_dlp.cookie_browser.trim().is_empty() {
                    None
                } else {
                    Some(settings.yt_dlp.cookie_browser.to_ascii_lowercase())
                }
            });
        match requested.as_deref() {
            Some("firefox") | Some("zen") => auth::cookie_from_firefox()?,
            Some("chrome") | Some("chromium") | Some("brave") | Some("vivaldi") | Some("edge")
            | Some("opera") | Some("helium") => {
                auth::cookie_from_chromium(requested.as_deref().unwrap_or("chrome"))?
            }
            Some(other) => {
                eprintln!("Unknown browser {other}; trying Firefox.");
                auth::cookie_from_firefox()?
            }
            None => auth::detect_cookie()?,
        }
    };
    let auth = auth::import_cookie(&cookie_header)?;
    println!("Saved session to {}", config::auth_file().display());
    let api = Api::new(auth, settings.playback.api_timeout);
    match api.library_playlists() {
        Ok(playlists) => println!(
            "Signed in — {} playlist{} in your library.",
            playlists.len(),
            if playlists.len() == 1 { "" } else { "s" }
        ),
        Err(err) => eprintln!("Session saved, but verification failed: {err}"),
    }
    println!("Run `ytm` to launch the player.");
    Ok(())
}

fn prompt_cookie() -> Result<String> {
    if !io::stdin().is_terminal() {
        bail!("No cookie provided. Use `ytm setup --cookie 'SAPISID=...'`.");
    }
    println!("Paste the Cookie header from music.youtube.com (or a SAPISID value):");
    print!("> ");
    io::stdout().flush()?;
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    if line.trim().is_empty() {
        bail!("empty cookie");
    }
    Ok(line)
}

// ── CLI helpers ────────────────────────────────────────────────────────

fn print_json(value: Value, compact: bool) {
    if compact {
        println!("{}", serde_json::to_string(&value).unwrap_or_default());
    } else {
        println!(
            "{}",
            serde_json::to_string_pretty(&value).unwrap_or_default()
        );
    }
}

fn error_of(value: &Value) -> String {
    value
        .get("error")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown error")
        .to_string()
}

fn require_tui() -> Result<()> {
    if store::running_pid().is_none() {
        bail!("No running ytm-player instance found. Start `ytm` first.");
    }
    Ok(())
}

fn ipc_action(command: &str, success: &str, args: Value) -> Result<()> {
    require_tui()?;
    let response = ipc::request(command, args, Duration::from_secs(10))?;
    if response.get("ok").and_then(|v| v.as_bool()) == Some(true) {
        println!("{success}");
        Ok(())
    } else {
        bail!(error_of(&response));
    }
}

fn parse_filter(input: Option<&str>) -> Option<SearchFilter> {
    match input?.to_ascii_lowercase().as_str() {
        "songs" | "song" => Some(SearchFilter::Songs),
        "videos" | "video" => Some(SearchFilter::Videos),
        "albums" | "album" => Some(SearchFilter::Albums),
        "artists" | "artist" => Some(SearchFilter::Artists),
        "playlists" | "playlist" => Some(SearchFilter::Playlists),
        _ => None,
    }
}

fn search(query: &str, filter: Option<&str>, limit: usize, compact: bool) -> Result<()> {
    let settings = Settings::load();
    let auth = Auth::load_fresh();
    let api = Api::new(auth, settings.playback.api_timeout);
    let items = api
        .search(query, parse_filter(filter), limit)
        .with_context(|| format!("search failed for {query:?}"))?;
    let out: Vec<Value> = items
        .iter()
        .map(|item| {
            if let Some(track) = &item.track {
                track_json(track)
            } else {
                let kind = match item.kind {
                    Some(model::ItemKind::Album) => "album",
                    Some(model::ItemKind::Artist) => "artist",
                    Some(model::ItemKind::Playlist) => "playlist",
                    Some(model::ItemKind::Video) => "video",
                    _ => "unknown",
                };
                json!({
                    "resultType": kind,
                    "title": item.title,
                    "artist": item.subtitle,
                    "browseId": item.browse_id,
                    "playlistId": item.playlist_id,
                })
            }
        })
        .collect();
    print_json(Value::Array(out), compact);
    Ok(())
}

fn track_json(track: &model::Track) -> Value {
    json!({
        "videoId": track.video_id,
        "title": track.title,
        "artists": track.artists.iter().map(|a| json!({"name": a.name, "id": a.id})).collect::<Vec<_>>(),
        "album": track.album.as_ref().map(|name| json!({"name": name, "id": track.album_id})),
        "duration": track.duration.map(format_duration_json),
        "duration_seconds": track.duration,
        "resultType": if track.is_video { "video" } else { "song" },
        "isVideo": track.is_video,
    })
}

fn recap(compact: bool) -> Result<()> {
    let settings = Settings::load();
    let api = Api::new(Auth::load_fresh(), settings.playback.api_timeout);
    let page = api.recap()?;
    let tracks: Vec<Value> = page.tracks.iter().map(track_json).collect();
    print_json(
        json!({
            "title": page.title,
            "subtitle": page.subtitle,
            "playlistId": page.context_id,
            "tracks": tracks,
        }),
        compact,
    );
    Ok(())
}

fn format_duration_json(seconds: u32) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn cache_clear(yes: bool) -> Result<()> {
    if store::running_pid().is_some() {
        bail!("ytm-player is running. Quit it before clearing the cache.");
    }
    if !yes {
        if !io::stdin().is_terminal() {
            bail!("Pass --yes to clear without prompting.");
        }
        print!("Are you sure you want to clear the audio cache? [y/N] ");
        io::stdout().flush()?;
        let mut line = String::new();
        io::stdin().read_line(&mut line)?;
        if !matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
            println!("Cancelled.");
            return Ok(());
        }
    }
    let removed = store::cache_clear_standalone()?;
    println!("Cache cleared ({removed} file(s) removed).");
    Ok(())
}

fn report(local: bool) -> String {
    let mut out = String::new();
    out.push_str(&format!("ytm-player-rs {}\n", config::VERSION));
    out.push_str("port of ytm-player 2.3.0 (Python/Textual original)\n");
    out.push_str(&format!(
        "OS: {} {}\n",
        std::env::consts::OS,
        std::env::consts::ARCH
    ));
    out.push_str(&format!("Config: {}\n", config::config_dir().display()));
    out.push_str(&format!("Cache: {}\n", config::cache_dir().display()));
    out.push_str(&format!(
        "Auth: {}\n",
        if Auth::load().is_signed_in() {
            "signed in"
        } else {
            "not signed in"
        }
    ));
    out.push_str(&format!(
        "Log: {}\n",
        config::log_dir().join("ytm.log").display()
    ));
    match ProcessCommand::new("mpv").arg("--version").output() {
        Ok(output) => {
            let line = String::from_utf8_lossy(&output.stdout)
                .lines()
                .next()
                .unwrap_or("mpv (unknown version)")
                .to_string();
            out.push_str(&format!("mpv: {line}\n"));
        }
        Err(_) => out.push_str("mpv: not found on PATH\n"),
    }
    out.push_str(&format!(
        "TUI running: {}\n",
        store::running_pid()
            .map(|pid| pid.to_string())
            .unwrap_or_else(|| "no".into())
    ));
    if local {
        out.push_str("\nLocal details (review before sharing):\n");
        if let Ok(meta) = std::fs::metadata(config::history_db()) {
            out.push_str(&format!("history.db: {} bytes\n", meta.len()));
        }
        if let Ok(text) = std::fs::read_to_string(config::log_dir().join("ytm.log")) {
            out.push_str("Recent log:\n");
            for line in text
                .lines()
                .rev()
                .take(20)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
            {
                out.push_str(line);
                out.push('\n');
            }
        }
    }
    out
}

// ── TUI bootstrap ──────────────────────────────────────────────────────

fn run_tui() -> Result<()> {
    config::ensure_dirs()?;
    if let Some(pid) = store::running_pid() {
        bail!(
            "ytm-player is already running (pid {pid}). Use the `ytm` CLI commands to control it."
        );
    }
    if !io::stdin().is_terminal() {
        bail!("The TUI needs an interactive terminal. Run one of `ytm search`, `ytm setup`, or `ytm --help`.");
    }
    store::claim_pid()?;
    let settings = Settings::load();
    let (tx, rx) = mpsc::channel::<Event>();
    let (ipc_tx, ipc_rx) = mpsc::channel::<ipc::IpcRequest>();
    let mut app = App::new(settings, tx, rx, ipc_rx);
    if let Err(err) = ipc::start(ipc_tx) {
        eprintln!("Warning: IPC unavailable: {err}");
    }

    let original_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = crossterm::terminal::disable_raw_mode();
        let _ = crossterm::execute!(
            io::stdout(),
            crossterm::terminal::LeaveAlternateScreen,
            crossterm::event::DisableMouseCapture,
            crossterm::cursor::Show
        );
        original_hook(info);
    }));

    crossterm::terminal::enable_raw_mode()?;
    let mut stdout = io::stdout();
    crossterm::execute!(
        stdout,
        crossterm::terminal::EnterAlternateScreen,
        crossterm::event::EnableMouseCapture,
        crossterm::cursor::Hide
    )?;
    let backend = ratatui::backend::CrosstermBackend::new(stdout);
    let mut terminal = ratatui::Terminal::new(backend)?;

    let result = tui_loop(&mut terminal, &mut app);

    let mut out = io::stdout();
    let _ = crossterm::execute!(
        out,
        crossterm::terminal::LeaveAlternateScreen,
        crossterm::event::DisableMouseCapture,
        crossterm::cursor::Show
    );
    let _ = crossterm::terminal::disable_raw_mode();
    app.shutdown();
    drop(app.mpv.take());
    ipc::remove_socket();
    store::remove_pid_if_ours();
    result
}

fn tui_loop(
    terminal: &mut ratatui::Terminal<ratatui::backend::CrosstermBackend<io::Stdout>>,
    app: &mut App,
) -> Result<()> {
    let mut dirty = true;
    loop {
        if dirty {
            terminal.draw(|frame| ui::draw(frame, app))?;
            dirty = false;
        }
        if crossterm::event::poll(app.poll_interval())? {
            match crossterm::event::read()? {
                crossterm::event::Event::Key(key) => {
                    app.handle_event(Event::Key(key));
                    dirty = true;
                }
                crossterm::event::Event::Mouse(mouse) => {
                    app.handle_event(Event::Mouse(mouse));
                    dirty = true;
                }
                crossterm::event::Event::Resize(_, _) => dirty = true,
                _ => {}
            }
        }
        while let Ok(event) = app.rx.try_recv() {
            app.handle_event(event);
            dirty = true;
        }
        while let Ok(request) = app.ipc_rx.try_recv() {
            app.handle_event(Event::Ipc(request));
            dirty = true;
        }
        if app.should_quit {
            break;
        }
        app.tick();
    }
    Ok(())
}
