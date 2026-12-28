# ytm-player-rs

there's a story i keep coming back to. a collector had all these paintings, and he hung them under a bright lamp so he could check them every day. looked for scratches, dust, tears. ten years he did this. never once looked at the art itself.

by the end the color was gone. plain white canvas. the only parts still showing were the ones hidden under the brass plates.

leave a thing under a lamp long enough and it stops being what it was.

now look at most music apps. always awake, always polling, eating ram just to sit on a screen. i didn't want that from my player. i wanted something that sits in the dark, uses nothing, and wakes up when you actually want music.

so here's ytm-player-rs. it's a rust port of [ytm-player](https://github.com/ytm-player/ytm-player) 2.3.0, which was written in python with textual. same tui, same keys, same config paths, same cli. i didn't copy it line by line though. it calls youtube music directly instead of using ytmusicapi. it gets streams itself first and only falls back to yt-dlp if it has to. and it runs mpv as a child process over json ipc instead of pulling libmpv into the app.

## how small is it

i ran both on the same machine: linux aarch64, release build, 140x40 terminal, no account signed in, mpv 0.42, audio going to null.

| state | process | ram | cpu |
| --- | --- | ---: | ---: |
| sitting on the library | `ytm` | **7.1 MB** | **0.00%** |
| same screen | python `ytm` 2.3.0 | 155.5 MB | 1.0% |
| playing a track | `ytm` | 11.8 MB | 0.2% |
| playing a track | `mpv` child | 87.5 MB | 1.0% |

that's about 95% less idle ram and i couldn't get idle cpu to read anything above 0.00%. the python app closes right away if you're not signed in, so for its number i used a fake auth.json that let it reach the library screen. that number still counts python, textual and libmpv starting up. i never measured python playback since i didn't have valid credentials to test it with.

these are single runs. not a benchmark. network and terminal size will move the numbers.

mpv only starts the first time you play something. the ui redraws when something happens instead of running at a fixed frame rate, and mpv position updates are cut to 4 times a second.

## building it

you need:

- rust (edition 2021)
- mpv on your path
- linux (the ipc code uses unix sockets)
- optional: yt-dlp for tracks that won't give a stream without a signed in session

```sh
cargo build --release
./target/release/ytm
```

running `cargo test` will check the queue, key sequences, lrc parsing, title cleanup, stream quality picking, seek parsing, settings, session save/load, api parsing and some helpers.

## signing in

```sh
ytm setup
```

it can read cookies from firefox/zen, a netscape cookies.txt file, or a raw cookie header you paste in.

one thing that bit me: google rotates youtube cookies every so often. an old auth.json looks fine but youtube treats it as signed out. playlists just don't load, and then playback says it needs a signed in session. so the app checks if your browser cookie db is newer than auth.json. if it is, it pulls fresh cookies, saves them, and retries the request. the stream resolver shares the same cookies now too. no more restarting setup every two weeks.

## what works

- library, search (songs, albums, artists, playlists, videos), browse, queue, liked songs, recently played, recap and help
- playlist sidebar, lyrics sidebar, album art, mouse clicks
- progress, volume, repeat and shuffle
- the old keys and multi key combos like `g s`, `g L`, `g R`, plus counts like `15 J`
- keymap overrides in `~/.config/ytm-player/keymap.toml`
- playback through mpv json ipc: shuffle, repeat, autoplay/radio refill, next/prev, seek, volume/mute, resume last session, prefetch for upcoming tracks
- lyrics from lrclib, synced lines and manual scroll
- album art download and half block drawing
- offline cache using range chunks (googlevideo throttles one long request but serves ranges fine), lru cleanup, play from cache, `ytm cache status` and `ytm cache clear`
- sqlite play history, search history with counts, stats and resume position
- yearly recap with `g R` or `ytm recap [--json]`. only fetched when you ask, no polling
- cli and ipc: `play`, `pause`, `next`, `prev`, `seek`, `now`, `status`, `queue`, `queue add`, `queue clear`, `like`, `dislike`, `unlike`, `play-index`, plus `search`, `recap`, `history`, `stats`, `cache`, `config`, `report`/`doctor` and `setup`. json output and the old success/error wording are kept

## history sync

local `history.db` is always written. sending plays to your account is off by default. turn it on with:

```toml
[playback]
sync_history_to_ytmusic = true
```

then the app sends each play using the same `videostatsPlaybackUrl` and `videostatsWatchtimeUrl` calls the official player uses. plays show up in your account history, recommendations and recap. reports stop when you pause or the track ends, and nothing gets sent while idle. one worker thread sleeps between reports so it doesn't add idle cpu or ram. short plays under youtube's listening cutoff get ignored by the server anyway.

## what i didn't port

some things i just left out. where a command exists it says so instead of pretending:

- mpris and media keys, discord rich presence, last.fm scrobbling
- spotify playlist import (`ytm import` says it's not ported)
- lyrics transliteration, chart region picker
- chromium cookie import. use firefox/zen, netscape file or paste the header
- windows and macos. unix sockets and unix process handling are baked in

other stuff that can go wrong:

- youtube sometimes says "sign in to confirm you're not a bot", even if you are signed in. the resolver tries another client (visionos) first since it usually gives plain streams, then falls back to yt-dlp if installed. age restricted tracks still need a real signed in session
- without sign in, youtube often only gives back the seed track for radio/autoplay. the ui says "radio returned no additional tracks" instead of making up a queue. sign in if you want radio to work right
- mouse handling is there but i didn't test it much

## config and files

it uses the same paths as the python app, so existing files carry over:

- `~/.config/ytm-player/config.toml`
- `~/.config/ytm-player/auth.json`
- `~/.config/ytm-player/keymap.toml`
- `~/.config/ytm-player/theme.toml`
- `~/.config/ytm-player/session.json`
- `~/.config/ytm-player/history.db`
- `$XDG_CACHE_HOME/ytm-player/` for audio cache and `cache.db`
- `$XDG_RUNTIME_DIR/ytm-player.sock` for tui ipc

`XDG_CONFIG_HOME` and `XDG_CACHE_HOME` are respected. six themes come built in and `theme.toml` can override them. if you want your terminal's own colors and ansi palette set `ui.theme = "terminal"`. `C-p` cycles the presets.

## how it's laid out

- `main.rs`: clap cli, tui startup, terminal guard and panic hook, setup
- `app.rs`: state machine, event loop, pages, playback orchestration, ipc
- `ui.rs`: ratatui drawing and click areas
- `api.rs`: innertube client and response parsing
- `stream.rs`: native stream lookup (android_vr, then visionos if bot checked), quality pick, yt-dlp fallback
- `history_sync.rs`: optional playback reporting
- `mpv.rs`: mpv child process and json ipc reader
- `queue.rs`, `store.rs`, `lyrics.rs`, `art.rs`, `auth.rs`, `ipc.rs`, `config.rs`, `keymap.rs`, `model.rs`, `util.rs`

no async runtime. network, lyrics, art and downloads run on normal threads and send results back over one mpsc channel. the ui thread polls crossterm and that channel. keeps the dependency list and idle memory small.

## license

mit, same as upstream. see [LICENSE](LICENSE).
