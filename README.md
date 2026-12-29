<img src="assets/icon.png" width="112" alt="Otaku Tracker icon">

# Otaku Tracker

A desktop reader for manga, manhwa, manhua and comics. It finds series on many sites, keeps a library
with your place in each, downloads chapters to read without a connection, finds the same series
elsewhere when a site falls behind, and keeps a list of the anime you watch.

> **This project was fully vibe coded.** The code, the icon and this page were written by an AI
> (Claude), steered by a person who asked for things and tried them out. Expect rough edges, and read
> the code before you rely on it.

![Home, with the series you read](demo/home.png)

## What it does

- **Sources and plugins.** The sites come from the parsers of
  [Kotatsu](https://github.com/Kotatsu-Redo/kotatsu-parsers-redo), the ones Futon builds on: about
  1400 sources, 320 of them English or in several languages and not only for adults. Newer parsers
  install from Settings, and so do other plugins made for Kotatsu or Futon.
- **Browse.** One search asks all your pinned sources at once. Each source also has its own lists,
  orders, genres and settings, such as another address when a site has moved. A pasted link to a
  series opens it. Below your sources is what people like who like what you read most, from AniList, and
  what is popular right now.
- **Library and Home.** Shelves, your own categories, sorting, and what is new since you last read. Home shows
  everything you read as covers, last read first, each going on where you stopped.
- **Reader.** A strip to scroll for webtoons, with or without gaps, or one or two pages at a time,
  turning right to left, left to right or downwards. Zoom,
  full screen, the next chapters fetched ahead, and your place kept to the page. Auto-scroll moves
  through a chapter at one of nine speeds, and stops at its end.
- **Downloads.** The next few unread chapters, all of them, or a range such as `20-25, 30-`. The queue
  can be paused, reordered and retried, and goes on after a restart.
- **History.** What you read, day by day. Bookmarks keep the pages you love, with a picture and a note.
  Stats count chapters, time, days in a row, and your genres. Days are counted from when you first read
  with a version that has them.
- **Find on other sources.** Looks for a series on every source in your languages, says which are ahead
  and which have gaps, and switches to one with your place and read chapters kept. It also shows
  similar series and the anime made from it.
- **Catch up with your phone.** A backup of Futon or Kotatsu brings over what you read there: the later
  place counts, and nothing read here is lost.
- **Backup.** Every day by itself, into a folder you pick, and put back from Settings. Downloads and
  plugins are not in it.
- **Music by genre.** A playlist can play for genres, such as horror or romance. They come from the
  series' site, or from AniList when a refresh finds none there, and you can add your own to a playlist or
  a series.
- **Music while you read.** Playlists of the songs on your computer, for manga, manhwa, manhua,
  comics, or only the series you pick. They start with a chapter, stop when it is closed, and go on
  where they were. Small floating controls stay on every screen, and fold into a button. Each has its own volume, bass, middle and treble, and blend between songs. Songs are measured
  once and made equally loud without squashing them. MP3, FLAC, M4A, OGG, Opus and WAV are read.
- **Anime.** Search, episodes seen, where to watch, and the manga behind it, from AniList. Anime
  isn't played in the app: its links open in your browser.

Some sites ask for a browser check. You can open them in a browser, try another source, or enable
[FlareSolverr](#optional-flaresolverr) for that source.

| | |
| --- | --- |
| ![A series and its chapters](demo/series.png) | ![Search results](demo/results.png) |
| ![The same series on other sources](demo/alternatives.png) | ![Downloads](demo/downloads.png) |
| ![Music while you read](demo/music.png) | ![Anime](demo/anime.png) |

## Optional FlareSolverr

Start [FlareSolverr](https://github.com/FlareSolverr/FlareSolverr) locally. With Docker running,
create the container once with this command.

```powershell
docker run -d --name otaku-flaresolverr -p 127.0.0.1:8191:8191 ghcr.io/flaresolverr/flaresolverr:latest
```

In **Browse**, open a source, click its settings gear, turn on **FlareSolverr**, and retry.
The switch defaults to off for each source. Use `docker stop otaku-flaresolverr` to stop the service
and `docker start otaku-flaresolverr` to start it again.

When an HTTPS GET encounters a recognized browser check, the app asks the local service to visit
the site root. It keeps the clearance cookie and browser user agent in memory for that source and
origin, then retries once. Sites that only challenge specific paths may not issue clearance at the
root. Logins, interactive CAPTCHAs and sources that need an embedded browser may still require
opening the website.

## Build and run

It needs Rust, Gradle, CMake, and a JDK of version 17 or newer. On Linux also the ALSA headers.

```powershell
pwsh scripts/build.ps1            # builds into dist/, and uses the Java that is installed
pwsh scripts/build.ps1 -Runtime   # puts a small Java of its own next to the app
```

`dist/` can be moved anywhere as a whole. To work on the app:

```powershell
cd bridge; gradle shadowJar; cd ..   # the source engine, once and after changing it
cargo run
cargo test
cargo run -- --snap demo/home.png --scene home   # draws a screen without a window
```

The scenes are listed in `src/scenes.rs`. They are made up, so they need no network.

## Keys

| Anywhere | |
| --- | --- |
| `Ctrl` and a number | Go to a tab |
| `Ctrl` `F` | Search |
| `F5` | Refresh |
| `F11` | Full screen, and back |
| `Esc`, `Alt` `Left` | Back |

| Reading | |
| --- | --- |
| `Space`, `Page Down`, arrows | On through the chapter |
| `N`, `P` | Next and previous chapter |
| `+`, `-`, `0`, `1` | Zoom in, out, to fit, and to the size of the original |
| `F` | Full screen |
| `M` | Pause the music, or go on |
| `B` | Bookmark the page |
| `S`, `[`, `]` | Auto-scroll on and off, slower and faster |
| `H`, or a press in the middle | Show or hide the bars |

## How it works

The window is a native [Rune](https://github.com/anomalyco/rune) app in Rust. Kotatsu's parsers are
Kotlin, so they run in a second process, the source engine in `bridge/`, which the app starts and stops
by itself. The two exchange a line of JSON for each question and answer. Published parsers are made
for Android, and the engine turns them back into classes a desktop Java can load.

Updates of the parsers are only installed when their signature is that of the parsers' project. Any
other plugin is a program that runs with your rights, and the app asks before it installs one.

| Place | What is there |
| --- | --- |
| `bridge/` | The source engine: plugins, sources, requests to sites |
| `src/bridge.rs` | Starts the engine and talks to it |
| `src/app.rs`, `library.rs`, `browse.rs`, `anime.rs`, `reader.rs` | The app's state and what can be done with it |
| `src/ui/` | The screens |
| `src/download.rs`, `reader_loader.rs`, `fetch.rs` | The queue, the pages of the open chapter, and getting a page |
| `src/backup.rs`, `import.rs` | Backups, and taking over those of Futon and Kotatsu |
| `src/auto_scroll.rs`, `marks.rs`, `stats.rs`, `suggest.rs` | Auto-scroll, bookmarks, what was read when, and what to read next |
| `src/music.rs`, `audio.rs` | Playlists and what plays when; decoding, levelling and mixing |
| `src/store.rs`, `cache.rs` | What is remembered, and the images on disk |
| `src/migrate.rs` | Brings over what the first version of the app kept |
| `assets/` | The icon: `icon.svg` is the original, the others are made from it |
| `scripts/survey.py` | Tries every English source and says which ones work |
| `vendor/` | The patched crates that Rune needs, as a dependency's patches don't reach the app using it |

Everything is kept in `%LOCALAPPDATA%\otaku-tracker`: `data` has the library, history, settings,
playlists and plugins, and `cache` has covers and pages, downloads included. `OTAKU_DATA` moves it, for trying things
without touching the real one.

## Debugging

`cargo run -- --debug` also starts a control server on `127.0.0.1`, on port 8765 or the next free one
(`--debug-port` picks another), and writes what happens to `cache\debug\log.jsonl`.

```powershell
curl.exe http://127.0.0.1:8765/state
curl.exe "http://127.0.0.1:8765/log?n=20"
curl.exe -X POST http://127.0.0.1:8765/search -d '{\"words\":\"frieren\"}'
```

What can be posted is in `act`, in `src/debug.rs`.

## License of the parsers

Kotatsu's parsers are under the GPL 3.0, and the source engine contains them. Whoever passes the built
app on has to follow that license.
