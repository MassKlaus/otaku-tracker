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
cargo test -- --ignored   # the one test that hits demonicscans.org
cargo run -- --snap demo/library.png --scene collection     # render headlessly
cargo run -- --snap demo/entry.png --scene entry
cargo run -- --snap demo/explore.png --scene explore
cargo run -- --snap demo/source.png --scene source
```

Scenes live in `main()`'s `AppSpec`, one per screen; the `source` scene fakes its page so the
snapshot doesn't depend on the network.

## Screens

Two tabs, top left, plus the appearance toggle on the right:

**Collection** — your entries as cards. Pressing a card opens the entry: big cover, title, media,
description, where it came from, and **Open on site** (opens the host in the browser). Favorites,
status, progress and lists aren't modelled yet — this is where they'll live.

**Explore** — all 658 catalog sites, searchable by name, host, kind, locale or catalog. Pressing a
site opens its page:

- With a scraper (DemonicScans today) it fetches the site's **latest updates** on a worker thread
  and lists them — title, newest chapter, and a press to open the series on the site. Retry is
  offered when the fetch fails.
- Without one it says so, and shows what the catalog knows instead of pretending.

Site badges are initial letters for now (the catalogs carry no icon URLs); real favicons are a
follow-up.

Scenes live in `main()`'s `AppSpec`: `library` selects the second entry, `light` also pins the
light appearance.

## What's on screen

The card is the unit everything else is built from:

- **Thumbnail** — the manual cover / volume art, a tinted placeholder for now (`cover_mark`).
- **Title** and a **short description** (two lines, truncated).
- **Source** — the site's icon stand-in, its name, and its host, e.g. `MangaDex · mangadex.org`.
  Manual entries say `Added by hand` instead. A host the source catalog knows is tinted (MangaDex
  above); a free-form one stays muted.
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

`src/scrape.rs` holds the per-site rules. `scrape::supported(domain)` says whether a site has one;
`scrape::latest(domain)` returns its newest series as `Listing { title, url, chapter, cover }`.

Only **DemonicScans** is wired: it splits `lastupdates.php` on `updates-element border-box` blocks and
reads the series link, `<h2>` title, `chplinks` chapter and cover `img` from each. It runs on a
worker thread (`State::load`), and the result lands through `AppHandle::update`; pages are cached per
host, with a Retry button on failure.

Adding a site means adding its rule here and its domain to `supported`. The archived Kotatsu parsers
are Kotlin, so nothing is imported from them — the catalog only tells us which sites exist.

## Layout

```
src/main.rs   state, screens (collection/entry/explore/source), cards, scraped rows, tests
src/sources.rs catalog loader (all / len / by_domain / by_kind) + tests
src/scrape.rs per-site scrapers (DemonicScans) + parser tests
assets/sources.json  generated catalog of sites
scripts/gen-sources.ps1  regenerates the catalog from upstream
demo/         stills rendered with `--snap`
vendor/       Rune's patched crates (wgpu-hal, winit, parley_engine, accesskit_windows)
```
