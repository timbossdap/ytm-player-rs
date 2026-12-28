# ytm-player-rs

## Leaving artwork under a light

At one time someone left artworks under a light and checked them both day and night for dirt and damage. Only those under brass covers maintained their lustre. I suggest doing the opposite. Turn off the light and sit still – using minimal resources – and only start when someone requests a song.

## This project

ytm-player-rs is a Rust re-implementation of the popular ytm-player 2.3.0 Python/Textual YouTube Music tool. Identical UI, keys and configuration locations are used – but with significantly reduced resource requirements.

## Not a line-for-line re-implementation

Rather than using `ytmusicapi` to communicate with YouTube Music, this project communicates directly with YouTube Music using Innertube. It also identifies streams itself and only invokes `yt-dlp` as an alternative. Furthermore, `mpv` is used as a sub-process and communicates with the application via JSON, rather than embedding libmpv.

## How lightweight?

On a Linux/aarch64 system, with a 140×40 terminal, not signed in and using mpv version 0.42 with audio sent to ‘null’, the application uses:

| State | Process | RAM | CPU |
| --- | --- | ---: | ---: |
| In library | `ytm` | 7.1MB | 0.00% |
| Same | Python `ytm` 2.3.0 | 155.5MB | 1.0% |
| Playing | `ytm` | 11.8MB | 0.2% |
| Playing | `mpv` child | 87.5MB | 1.0% |

Around 95% less RAM and no detectable CPU is used when not in use. Where I was not signed in I used a dummy `auth.json` file to allow me to open the library. Again, both Python, Textual and libmpv are initialised. I was unable to test Python music playing without being signed in. As mentioned, these are ad-hoc tests and your network and terminal dimensions will affect the results.

When you first play something mpv is initialised. The UI refreshes when changes occur (not at 60Hz) and mpv position information is updated four times a second.

## Build and use

To build and use you require:

- Rust (edition 2021)
- mpv (on your PATH)
- Linux (Unix sockets are used).
- [Optional] `yt-dlp` to play tracks which won’t play unless you are signed in.

```sh
cargo build --release
```

Then run: `./target/release/ytm`

Testing covers queue, key actions, LRC, titles, stream quality, seeking, settings, session and API processing plus some supporting functions.

## Signing in

Run: `ytm setup`

Cookies can be imported from Firefox or Zen and/or a Netscape `cookies.txt` file, or a raw Cookie header can be provided.

As noted earlier, Google periodically reissues YouTube cookies. Whilst an older `auth.json` may appear okay, YouTube regards it as an unsigned session. The application therefore compares the date of your browser’s cookie database with that of `auth.json` and, if the former is more recent, fetches new cookies and re-attempts. This ensures that playlists and music continue to play without prompting you to re-sign in every two weeks.

## What’s available

Library, Search (songs, albums, artists, playlists and videos), Browse, Queue, Liked Songs, Recently Played and Yearly Recap, Help, and both playlist and lyrics sidebars. Plus album artwork and controls (play, volume, repeat and shuffle) – and mouse support.

### Keys

Original keys, combined keys (for example `g s`, `g L` and `g R`) and user-defined keys in `~/.config/ytm-player/keymap.toml`.

### Music

MPV JSON communication, shuffle and repeat, auto/refill radio, next/previous and seek. Also volume/mute, session resumption and pre-loading of subsequent tracks.

### Lyrics

LRCLIB and manual scrolling.

### Album Art

Download and half-cell rendering in the terminal.

### Offline

Range-based downloading (googlevideo does slow a lengthy request but provides good range support), LRU management and playing from downloaded material. Plus information and clearing of ytm’s offline material.

### History

SQLite stored history of music played and searched (with counts etc.) plus resumption information. Optional (see below) synchronisation of this information with your YouTube Music account – which then displays it in both your history and suggested music, as well as in your Yearly Recap. By default this is disabled. A background process makes periodic reports so that neither CPU nor RAM are affected when the application is not in use.

### Yearly Recap

Either using key `g R` or the `ytm recap [--json]` command. Only loaded upon request – no automatic polling.

### CLI and IPC

Play, pause, next and previous; seek; now; status; queue (and add/clear); like/dislike/unlike; play-index and search. Plus recap, history, stats, cache and configuration. Both original success and error messages are retained.

## What has been omitted

Intentionally, where functionality is not present the application informs you rather than making up information. For example:

- MPRIS and media keys, and integration with Discord and Last.fm.
- Importing from Spotify – `ytm import` indicates that this is not ported.
- Lyric translation and chart region selection.
- Chromium cookie import – use Firefox/Zen, Netscape file or raw header instead.
- Windows and macOS – Unix sockets and processes are implemented.

As mentioned, YouTube occasionally returns a "Sign in to confirm you're not a bot" response even where you are signed in. A second client (VISIONOS) is then used to re-attempt and typically obtains standard streams. Should `yt-dlp` be installed, it is used as a final option. Again, age-restricted tracks require you to be signed in to play them.

Often, anonymous access to YouTube returns just the initial ‘seed’ track for radio and auto-play. The UI then displays "Radio returned no additional tracks" – rather than falsely indicating that there is a track list. To play radio, sign in. Mouse support is present but was not extensively tested.

## Files and settings

The same files as for the Python version are used so existing data continues to function:

- `~/.config/ytm-player/config.toml`
- `~/.config/ytm-player/auth.json`
- `~/.config/ytm-player/keymap.toml`
- `~/.config/ytm-player/theme.toml`
- `~/.config/ytm-player/session.json`
- `~/.config/ytm-player/history.db`
- `$XDG_CACHE_HOME/ytm-player/` for audio and `cache.db`
- `$XDG_RUNTIME_DIR/ytm-player.sock` for TUI communications.

Both `XDG_CONFIG_HOME` and `XDG_CACHE_HOME` are recognised. Six built-in themes are available and can be overridden using `theme.toml`. Set `ui.theme = "terminal"` to use your own terminal colours and ANSI colour scheme. Press `C-p` to switch between preset themes.

## Reporting music plays

Local machine `history.db` is always saved. Reporting to your account is optional – set:

```toml
[playback]
sync_history_to_ytmusic = true
```

With this enabled, the application reports each music play using identical calls to YouTube’s `videostatsPlaybackUrl` and `videostatsWatchtimeUrl` as are used by the official YouTube Music player. No reports are sent when the application is paused or has finished. Plays which occur before YouTube’s minimum play duration threshold are also ignored by the YouTube server regardless.

## Structure

- `main.rs` Initialises the command line interface (CLI) and UI. Also provides terminal protection and panic handling. And initialises setup.
- `app.rs` Manages the application state, and processes events. Pages and music processing are also handled here.
- `ui.rs` Renders and defines mouse regions for the UI.
- `api.rs` Communicates with and parses responses from YouTube Music (using Innertube).
- `stream.rs` Locates streams (first `ANDROID_VR` then `VISIONOS` if bot-checked), selects stream quality and provides a fallback to `yt-dlp`.
- `history_sync.rs` Provides optional music reporting.
- `mpv.rs` Manages the `mpv` sub-process and reads JSON communications from it.

Other modules include: `queue.rs`, `store.rs`, `lyrics.rs`, `art.rs`, `auth.rs`, `ipc.rs`, `config.rs`, `keymap.rs` and `model.rs`, plus `util.rs`.

No asynchronous framework is used. Networking, lyrics, artwork and downloads operate on standard threads and return information via a single `mpsc` communications channel. The UI thread checks both crossterm and this channel. As a result, the list of dependencies remains limited and the resource usage is minimised.

## License

MIT – same as original. See [LICENSE](LICENSE).
