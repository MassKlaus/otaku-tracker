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
cargo test          # headless view tests (presses, selection, theme toggle)
cargo run -- --snap demo/library.png --scene library    # render headlessly
cargo run -- --snap demo/library-light.png --scene light
```

Scenes live in `main()`'s `AppSpec`: `library` selects the second entry, `light` also pins the
light appearance.

## What's on screen

The first card is the unit everything else will be built from:

- **Thumbnail** — the manual cover / volume art, a tinted placeholder for now (`cover_mark`).
- **Title** and a **short description** (two lines, truncated).
- **Source** — the site's icon stand-in, its name, and its host, e.g. `MangaDex · mangadex.org`.
  Manual entries say `Added by hand` instead.

`Entry` and `Source` in `src/main.rs` are the shape the rest of the app (storage, sync, scrapers)
will read from; `Media` picks the accent tint and the label on the right of each card.

## Layout

```
src/main.rs   state, view, card, theme toggle, headless tests
demo/         stills rendered with `--snap`
vendor/       Rune's patched crates (wgpu-hal, winit, parley_engine, accesskit_windows)
```
