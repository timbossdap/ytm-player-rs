# ytm-player-rs

A collector once left his paintings under a bright lamp, day and night, checking every inch for dust and scratches. The colours faded. Only the parts tucked under the brass plates kept their shine.

I think a player should work the other way round. Don't leave the lamp on. Sit quiet, use almost nothing, and wake up when someone asks for a song.

That's what this is. ytm-player-rs is a Rust port of [ytm-player](https://github.com/ytm-player/ytm-player) 2.3.0, the Python/Textual YouTube Music client. Same TUI, same keys, same config paths, same CLI. Just much lighter.

It is not a line-by-line copy. It talks to YouTube Music directly with Innertube, not ytmusicapi. It finds streams itself first and only calls yt-dlp as a fallback. It runs mpv as a child process over JSON IPC instead of linking libmpv into the app.

## How light is it?

One run on a Linux/aarch64 box, release build, 140x40 terminal, not signed in, mpv 0.42, audio going to `null`:

| State | Process | RAM | CPU |
| --- | --- | ---: | ---: |
| Sitting in the library | `ytm` | **7.1 MB** | **0.00%** |
| Same screen | Python `ytm` 2.3.0 | 155.5 MB | 1.0% |
| Playing a track | `ytm` | 11.8 MB | 0.2% |
| Playing a track | `mpv` child | 87.5 MB | 1.0% |

About 95% less idle RAM and no idle CPU I can measure. The Python app quits right away if you are not signed in, so that number used a placeholder `auth.json` just to get it to the library screen. That includes Python, Textual and libmpv starting up. I could not test Python playback without a real account. These are single runs, not a benchmark setup. Your network and terminal size will move the numbers a bit.

mpv only starts when you first play something. The UI redraws when something changes, not at 60 fps, and mpv position updates are cut down to 4 per second.

## Build it and run it

You need:

- Rust, edition 2021.
- `mpv` on your `PATH`.
- Linux. The IPC code uses Unix sockets.
- Optional: `yt-dlp`, for tracks that refuse to play without a signed-in session.

```sh
cargo build --release
./target/release/ytm
```

`cargo test` covers the queue, key sequences, LRC parsing, title cleanup, stream quality picks, seek parsing, settings, session save/load, API parsing and small helpers.

## Signing in

Run:

```sh
ytm setup
```

It can pull cookies from Firefox or Zen, read a Netscape `cookies.txt`, or take a raw Cookie header.

One thing I ran into: Google rotates YouTube cookies every so often. An old `auth.json` looks fine on disk, but YouTube treats it as signed out. So the app now checks if your browser cookie DB is newer than `auth.json`. If it is, it grabs fresh cookies and retries. That keeps playlists showing up and playback from asking you to sign in again every two weeks.

## What you get

- **The TUI**: Library, Search (Songs, Albums, Artists, Playlists, Videos), Browse, Queue, Liked Songs, Recently Played, Yearly Recap, Help, playlist sidebar, lyrics sidebar, album art, progress/volume/repeat/shuffle, and mouse clicks.
- **Keys**: the old defaults, multi-key moves like `g s`, `g L` and `g R`, counts like `15 J`, and your own `~/.config/ytm-player/keymap.toml`.
- **Playback**: mpv JSON IPC, shuffle and repeat, autoplay/radio refill, next/prev, seek, volume and mute, session resume, and prefetch for the next tracks.
- **Lyrics**: LRCLIB lookup, synced lines, manual scroll.
- **Album art**: thumbnail download and half-block drawing in the terminal.
- **Offline cache**: chunked range downloads (googlevideo slows down one long request but serves ranges fine), LRU cleanup, play from cache, `ytm cache status` and `ytm cache clear`.
- **History**: SQLite play history, search history with counts, stats, and resume points.
- **History sync (opt-in)**: set `playback.sync_history_to_ytmusic = true` and the app reports plays through YouTube's own `videostats*` endpoints. They show up in your account history, recommendations and Recap. Off by default. One worker sleeps between reports, so idle CPU and RAM stay where they are.
- **Recap**: `g R`, or `ytm recap [--json]`. Loaded only when you ask for it. No polling.
- **CLI and IPC**: `play`, `pause`, `next`, `prev`, `seek`, `now`, `status`, `queue`, `queue add`, `queue clear`, `like`, `dislike`, `unlike`, `play-index`, plus `search`, `recap`, `history`, `stats`, `cache`, `config`, `report`/`doctor` and `setup`. JSON output and the old success/error messages are kept.

## What is not here

I left some stuff out on purpose. If a command exists, it says so instead of pretending:

- MPRIS and media keys, Discord Rich Presence, Last.fm scrobbling.
- Spotify playlist import. `ytm import` just says it is not ported.
- Lyrics transliteration and the chart region picker.
- Chromium cookie import. Use Firefox/Zen, a Netscape file or a raw header.
- Windows and macOS. Unix sockets and Unix process handling are wired in.

A few other limits:

- YouTube sometimes answers with "Sign in to confirm you're not a bot", even when you are signed in. The resolver retries with a second client (VISIONOS), which usually gives plain streams, then falls back to `yt-dlp` if it is installed. Age-restricted tracks still need a signed-in session.
- Anonymous YouTube often gives back only the seed track for radio/autoplay. The UI says "Radio returned no additional tracks" instead of lying about a queue. Sign in for radio that works.
- Mouse handling is in there, but I did not test it much.

## Files and config

It reads and writes the same paths as the Python app, so your old files just work:

- `~/.config/ytm-player/config.toml`
- `~/.config/ytm-player/auth.json`
- `~/.config/ytm-player/keymap.toml`
- `~/.config/ytm-player/theme.toml`
- `~/.config/ytm-player/session.json`
- `~/.config/ytm-player/history.db`
- `$XDG_CACHE_HOME/ytm-player/` for audio cache and `cache.db`
- `$XDG_RUNTIME_DIR/ytm-player.sock` for TUI IPC

`XDG_CONFIG_HOME` and `XDG_CACHE_HOME` work too. Six themes ship in the box, and `theme.toml` can override them. Set `ui.theme = "terminal"` if you want your terminal's own colours and ANSI palette. `C-p` cycles presets.

### Sending plays to your account

Your local `history.db` is always written. Account history is opt-in:

```toml
[playback]
sync_history_to_ytmusic = true
```

When it is on, the app sends each play with the same `videostatsPlaybackUrl` and `videostatsWatchtimeUrl` calls the official player uses. It stops on pause or end, and sends nothing while idle. Plays skipped before YouTube's short listening cutoff are ignored by the server anyway.

## How it is put together

- `main.rs`: clap CLI, TUI startup, terminal guard/panic hook, setup.
- `app.rs`: state machine, event loop, pages, playback flow, IPC.
- `ui.rs`: ratatui drawing and click areas.
- `api.rs`: Innertube client and response parsing.
- `stream.rs`: native stream lookup (ANDROID_VR, then VISIONOS if bot-checked), quality choice, yt-dlp fallback.
- `history_sync.rs`: optional playback reporting.
- `mpv.rs`: mpv child process and JSON IPC reader.
- `queue.rs`, `store.rs`, `lyrics.rs`, `art.rs`, `auth.rs`, `ipc.rs`, `config.rs`, `keymap.rs`, `model.rs`, `util.rs`.

No async runtime. Network, lyrics, art and downloads run on plain threads and send results back through one `mpsc` channel. The UI thread polls crossterm and that channel. Keeps the dependency list and idle footprint small.

## License

MIT, same as upstream. See [LICENSE](LICENSE).
