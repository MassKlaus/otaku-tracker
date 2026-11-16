# Otaku Tracker

A personal tracker for anime, webtoons/manhwa/manga, and anything else I want to log by hand — all kept in sync in one place.

![The library card list, dark](demo/library.png)

## Goals

- **Unified library**: anime + webtoons + manuals/other media in one collection, with progress (episodes/chapters), status, ratings, notes, tags.
- **Sync**: one source of truth across devices; pull/merge data from external trackers instead of re-entering it.
- **Site integration**: pull from scanlation sites (latest chapters, read links) and anime streaming sites so episodes/chapters can be opened and watched/read directly from the tracker.
- **Manual mode**: add anything by hand when there's no site or API to pull from.

## Constraints / open questions

- Which external trackers to sync with (AniList, MAL, Kitsu, Mangaupdates, ...)?
- Desktop-first (OpenCode desktop app) vs. also mobile?
- Local-first storage (SQLite) with optional cloud sync, vs. hosted backend?
- Legal/practical limits around scraping streaming and scanlation sites: prefer RSS/API/legitimate sources, store links only, no hosting of content.

## Stack

GUI first: the app is a native [Rune](https://github.com/anomalyco/rune) window, not a web app in a shell.
Rune draws, lays out, animates and renders everything itself (GPU), so there is no HTML or CSS layer —
`src/main.rs` is the whole UI, built from `col()`, `row()`, `el()` and `text()`.

- Rune is pre-release, so `Cargo.toml` pins a `dev` rev; `dev` is never rewritten, so the pin stays valid.
- Rune builds against patched copies of four published crates. A dependency's `[patch]` doesn't apply
  to the workspace that depends on it, so this repo carries `vendor/` (the copies from the pinned
  rev, with their `.patch` files) and the matching `[patch.crates-io]` block.

## Run

```sh
cargo run           # open the window
cargo test          # headless view + parser tests
cargo test -- --ignored   # the three tests that hit demonicscans.org live
cargo run -- --snap demo/library.png --scene library        # render headlessly
cargo run -- --snap demo/recent.png --scene recent
cargo run -- --snap demo/downloads.png --scene downloads
cargo run -- --snap demo/settings.png --scene settings
cargo run -- --snap demo/explore-grid.png --scene explore-grid
cargo run -- --snap demo/entry.png --scene entry
cargo run -- --snap demo/explore.png --scene explore
cargo run -- --snap demo/source.png --scene source

cargo run -- --snap demo/reader.png --scene reader
```

Scenes live in `main()`'s `AppSpec`, one per screen; the `source` scene fakes its page so the
snapshot doesn't depend on the network, and `entry` uses the cached cover when the live test has
downloaded it.

## Screens

A floating vertical rail of icons on the left — **Recent**, **Library**, **Explore**, **Downloads**,
**Settings** — a rounded card a small step in from the window edge, with the settings chip and the
appearance toggle at the top right of the content.

**Recent** — where you left off: one row per series in progress (cover, chapter, page), pressing it
resumes at that page. Progress is written to the cache folder as you read.

**Library** — your entries as cards. Pressing a card opens the entry: cover, title, media,
description, where it came from, **Open on site**, and — for a source with a scraper — the whole
**chapter list**, parsed from the series page.

**Read** opens any chapter, downloaded or not. The reader first fetches the chapter's page list,
then streams the images one at a time as you reach them, writing each page to the local cache; a
chapter fetched this way is kept for a week and fetched again once it is older. **Choose chapters…**
opens the download range panel: type a **From** and **To** chapter number (in either order), with
**Next 5**, **Next 10**, **Unread** and **All** presets, a live count of the chapters the range
covers, and **Cancel** / **Download range**. Everything at or below your read watermark counts as
read (rows below it are dimmed and say **Re-read**), so the **Unread** preset starts at the next
chapter you have not reached. Page images are fetched four at a time on worker threads, written
under the local cache, and the progress line counts chapters and pages. One batch runs per entry (a
second press is ignored while it runs), so progress never restarts mid-batch. Explicit downloads are
kept until deleted. **Chapter next/previous follow reading order** (lowest chapter number first),
not the site's newest-first list order, and a downloaded next chapter opens from its cache instead
of the network. The reader offers three layouts: **Manga** (one whole page, right to left),
**Comic** (one whole page, left to right) and **Webtoon** (the default): every page of the chapter in
one continuous vertical scroll. Each page is a box of its real proportions with a Page N - loading...
placeholder, so the scroll length is right before anything decodes and you can see what is still
coming. The strip is a clipped box whose content the app positions itself: wheel deltas, the **Scroll
up** / **Scroll down** buttons and Up/Down/Page keys move an offset (clamped to the content), and the
page at that offset is what queues the next eight pages, fetched and decoded one at a time. The
scroll position is anchored to the page under the top edge and the **same row in that page's own
pixels**, so when a streamed page's real height arrives the viewport stays on the same part of the
image instead of jumping; it is recalculated instantly, with no animation. Pages more than fifteen
behind are released. Arrow keys turn pages, `Left` is next in manga mode, and `Escape` closes the
reader. **Refresh** re-reads the series from the site.

Reading is its own full-window mode: the app's tabs, header and settings are hidden, and the page sits
on a dark backdrop with a **‹** back bubble top-left and a floating rail of round buttons on the right
— chapter prev/next, **↺** clear this chapter's cache and fetch it again, scroll up/down, zoom
**− / % / +**, **1:1**, and the Manga / Comic / Webtoon switches (the active one is filled). `Escape`
also goes back. Zoom steps through fixed stops from 10% to 300%, and **1:1** shows the page at its own
pixel size for full detail. The scroll position is kept as a fraction of the strip, so zooming in or
out holds your place.

**Explore** — all 658 catalog sites, searchable by name, host, kind, locale or catalog, in two
display forms: a **List** of rows, or **Icons** — a grid of site favicons with the name underneath.
Each site's `/favicon.ico` (or a 64 px copy from Google's favicon service) is fetched by one of four
workers, cached under `favicons/`, and shown as it lands; a letter stands in until then. Only the
icons on screen (plus a screenful of buffer) are fetched, so scrolling the catalog doesn't request
all 658 at once. Pressing a site opens its page:

- With a scraper (DemonicScans today) it fetches the site's **latest updates** on a worker thread
  and lists them — title, newest chapter, and a press to open the series on the site. Retry is
  offered when the fetch fails.
- Without one it says so, and shows what the catalog knows instead of pretending.

**Downloads** — every chapter stored locally: series, chapter, page count, size, with **Delete** per
row and a press to read it. The header totals what the cache holds.

**Settings** — the defaults every screen starts from: appearance (auto/dark/light), reading layout,
default download count, and the cache folder with its size. Saved to the cache folder.

## Debugging

`cargo run -- --debug` starts the app and a small control server on loopback (port 8765, or the next
free one; `--debug-port N` picks another). The port is printed at startup and written to
`%LOCALAPPDATA%\otaku-tracker\cache\debug\port`. The server is off unless `--debug` is given and
never listens on anything but `127.0.0.1`.

The same flag writes `cache/debug/log.jsonl`: chapter opens, the page-list fetch, every page fetch
(URL, cache hit, bytes, milliseconds, error), decodes, cache writes, failures, panics and control
commands. A panic in the page worker is logged and turns into `couldn't load` on that page instead
of killing the worker. Every page fetch has a **10 s timeout**, so one dead image cannot stall the
rest of the chapter — the reader marks it failed and moves on.

| Request | Does |
| --- | --- |
| `GET /health` | Is the server up |
| `GET /state` | Screen, entry, chapter, page count, per-page state, mode, zoom, download progress |
| `GET /log?n=200` | The last N log events, as JSON |
| `POST /goto {"screen":"library"}` | `recent`, `library`, `explore`, `downloads`, `settings`, or `entry` with `"entry":1` |
| `POST /open {"entry":1,"chapter":294}` | Opens a chapter by number (or `"index":3`), optionally `"page":0` |
| `POST /turn {"delta":1}` | Next chapter in reading order (`-1` previous) |
| `POST /scroll {"dy":300}` | Scroll the webtoon strip by points |
| `POST /retry-page {"page":0}` | Forgets a failed page and asks for it again |
| `POST /clear-chapter` | Clears the open chapter's cache and reads it again; or pass `"entry"` + `"chapter"` |
| `POST /download-range {"entry":1,"from":294,"to":300}` | Starts a range download |

```pwsh
curl.exe http://127.0.0.1:8765/state
curl.exe -X POST http://127.0.0.1:8765/open -d '{"entry":1,"chapter":294}'
curl.exe http://127.0.0.1:8765/log?n=20
```

Scenes live in `main()`'s `AppSpec`: one per screen, so `recent`, `downloads`, `settings`,
`explore-grid` and `entry-range` all render headlessly. `source` fakes its page so snapshots don't
depend on the network, and `entry` uses the cached cover when the live test has downloaded it.

## What's on screen

The card is the unit everything else is built from:

- **Thumbnail** — the manual cover / volume art, a tinted placeholder for now (`cover_mark`).
- **Title** and a **short description** (two lines, truncated).
- **Source** — the site's favicon (a letter until it loads), its name, and its host, e.g. `MangaDex
  · mangadex.org`. Manual entries say `Added by hand` instead. A host the source catalog knows is
  tinted (MangaDex above); a free-form one stays muted.
- **Media** — Anime / Manga / Manhwa / Manual, which also picks the cover tint.

The four demo entries: Frieren (Crunchyroll, free-form), *The Survival Story of the Sword King in
Another World* (DemonicScans, from the catalog), *The Beginning After the End* (MangaDex, from the
catalog), and BLAME! (manual).

## Sources

The tracker keeps a catalog of the sites it can pull from, generated from the two upstream
catalogs into `assets/sources.json`:

| Catalog | Upstream | What it gives us |
| --- | --- | --- |
| Kotatsu | `KotatsuApp/kotatsu-parsers` | manga/manhwa/manhua/comics/novel sites — name, title, locale, content type, base host |
| Aniyomi | `aniyomiorg/aniyomi-extensions` (`repo` index) | anime extensions — name, base host |

```sh
pwsh -File scripts/gen-sources.ps1    # regenerate assets/sources.json
```

That currently yields **658 sites**, 653 from Kotatsu and 5 from Aniyomi, with a host for 640-odd of
them. Both upstream repos are archived, so this is a snapshot of their last state:

- Kotatsu's parsers stopped in late 2025.
- Aniyomi's `repo` branch now lists only its three self-hosted extensions (Google Drive,
  GoogleDriveIndex, Jellyfin ×3); the streaming extensions were removed upstream. The anime side is
  therefore thin, and the demo anime card (Crunchyroll) deliberately uses a free-form source instead.

`src/sources.rs` parses the JSON once and exposes `sources::all()`, `sources::len()`,
`sources::by_domain(host)` and `sources::by_kind()`. Cards resolve their source through
`Source::catalog(host)`, so a site that appears in the catalog is a site the app already knows how to
show. NSFW-typed Kotatsu entries are dropped at generation time.

## Scrapers

`src/scrape.rs` holds the per-site rules, all for **DemonicScans** so far:

| Call | Reads |
| --- | --- |
| `latest(domain)` | `lastupdates.php` → recent series (`Listing { title, url, chapter, cover }`) |
| `search(domain, q)` | `search.php?manga=` → hits (`Hit { title, url, cover }`) |
| `series(domain, url)` | a series page → cover URL + every chapter (`Series { chapters }`) |
| `chapter_pages(domain, url)` | a chapter page → its page images (`img.imgholder` on the CDN) |
| `cover_bytes(url)` / `image_bytes(url)` | the cover and the page images, encoded |
| `rgba_from_bytes(..)` | any of those, decoded to straight-alpha RGBA |

The site's search matches a *substring*, so a whole title finds nothing. `search_best` therefore
queries the title's most distinctive words (longest first) and picks the hit with the most word
overlap — that's how the entry's title resolves to
`/manga/Survival-Story-of-a-Sword-King-in-a-Fantasy-World`.

Everything blocking runs on a worker thread (`State::load`, `State::open_entry`, `State::download`,
`State::ensure_page`) and lands through `AppHandle::update`; images are handed over as `Pixels`,
which can be written from that thread and wakes the window itself.

## Local cache

`src/cache.rs` keeps what a read produced, so the second open needs no network:

```
%LOCALAPPDATA%\otaku-tracker\cache\settings\*.json              appearance, layout, download count
%LOCALAPPDATA%\otaku-tracker\cache\progress\*.json              where each series was left off
%LOCALAPPDATA%\otaku-tracker\cache\read\*.json                  the read watermark per series
%LOCALAPPDATA%\otaku-tracker\cache\series\<hash>.json           parsed series (cover URL, chapters)
%LOCALAPPDATA%\otaku-tracker\cache\covers\<hash>.img            the cover image, as downloaded
%LOCALAPPDATA%\otaku-tracker\cache\favicons\<hash>.img          a site's favicon, as downloaded
%LOCALAPPDATA%\otaku-tracker\cache\chapters\<hash>\index.json   page files + their pixel sizes
%LOCALAPPDATA%\otaku-tracker\cache\chapters\<hash>\pages\*.img  the page images, as downloaded
%LOCALAPPDATA%\otaku-tracker\cache\debug\log.jsonl              --debug events and errors
```

Series are keyed by site + the entry's title (the JSON carries the real page URL); chapters by their
page URL. The reader holds only the pages around the current one in memory (a decoded page is ~15 MB)
and turns failures into a visible error with **Try again** instead of a loading state that never
ends. A chapter only counts as downloaded when its manifest is complete and every page file is
there, so an interrupted read or batch resumes instead of believing itself finished. A chapter
fetched for reading (rather than downloaded) is fresh for seven days; after that its manifest is
dropped and the next read fetches it again. Explicit downloads never expire. `Refresh` drops the
series; the reader decodes page files off disk on a worker and streams missing pages from the site
one at a time.

Some sites serve a whole chapter page as one very tall strip image (20,000+ pixels). A single GPU
texture that tall exceeds the backend's limit and its upload dies, which used to leave the page on
`loading…` forever. Every page is now cut into 4096-pixel vertical tiles before upload; the tiles
stack with no seam and each is under the texture limit.

Adding a site means adding its rules here and its domain to `supported`. The archived Kotatsu parsers
are Kotlin, so nothing is imported from them — the catalog only tells us which sites exist.

## Layout

```
src/main.rs   state, screens (collection/entry/explore/source), cards, chapters, tests
src/debug.rs  opt-in JSONL log and localhost control server
src/sources.rs catalog loader (all / len / by_domain / by_kind) + tests
src/scrape.rs per-site scrapers (search / series / covers) + parser tests
src/cache.rs  local series + cover cache
assets/sources.json  generated catalog of sites
scripts/gen-sources.ps1  regenerates the catalog from upstream
demo/         stills rendered with `--snap`
vendor/       Rune's patched crates (wgpu-hal, winit, parley_engine, accesskit_windows)
```
