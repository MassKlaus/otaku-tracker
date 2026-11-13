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
cargo test          # headless view tests (screens, presses, search, theme toggle)
cargo run -- --snap demo/library.png --scene library            # render headlessly
cargo run -- --snap demo/library-light.png --scene light
cargo run -- --snap demo/sources.png --scene sources
cargo run -- --snap demo/sources-search.png --scene sources-search
```

Scenes live in `main()`'s `AppSpec`; `sources-search` renders the catalog with `demonic` typed in.

## Screens

**Library** — the cards. Click one to select it; the source line says where it came from and tints
hosts the catalog knows.

**Sources** — every site in the generated catalog, searchable by name, host, kind, locale or catalog
(`Sources` / `Library` in the top right switches). Rows are a directory, not buttons: pulling a
site's actual manga list needs a scraper layer, which isn't wired yet.

![The sources screen, dark](demo/sources.png)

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

## Layout

```
src/main.rs   state, view, card, theme toggle, headless tests
src/sources.rs catalog loader (all / len / by_domain / by_kind) + tests
assets/sources.json  generated catalog of sites
scripts/gen-sources.ps1  regenerates the catalog from upstream
demo/         stills rendered with `--snap`
vendor/       Rune's patched crates (wgpu-hal, winit, parley_engine, accesskit_windows)
```
