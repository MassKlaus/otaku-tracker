//! Otaku Tracker: a GUI-first personal tracker for anime, manga/webtoons and anything else
//! worth logging by hand, drawn entirely with Rune.
//!
//! `cargo run` opens the window. `cargo run -- --snap library.png --scene library` renders the
//! same view headlessly, which is how the layout gets checked without a display.

mod sources;

use rune::tok::{self, type_};
use rune::{AppSpec, Cx, El, ScrollSpec, TextEdit, col, el, row, text, text_input};

/// What kind of thing an entry is. Picks the cover tint and the label on the card.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Media {
    Anime,
    Manga,
    Manhwa,
    Manual,
}

impl Media {
    fn label(self) -> &'static str {
        match self {
            Media::Anime => "Anime",
            Media::Manga => "Manga",
            Media::Manhwa => "Manhwa",
            Media::Manual => "Manual",
        }
    }

    /// Which of Rune's accent tokens the cover is tinted with.
    fn accent(self) -> usize {
        match self {
            Media::Anime => 1,
            Media::Manga => 0,
            Media::Manhwa => 2,
            Media::Manual => 3,
        }
    }
}

/// Where an entry came from. Either a site from the generated catalog, or a free-form note for
/// anything the catalogs don't cover yet.
struct Source {
    name: &'static str,
    host: &'static str,
    /// `true` when the site was looked up in `sources::all()`.
    catalogued: bool,
}

impl Source {
    /// A site from `assets/sources.json`, found by its host.
    fn catalog(host: &str) -> Option<Self> {
        let site = sources::by_domain(host)?;
        Some(Self {
            name: site.title.as_str(),
            host: site.domain.as_str(),
            catalogued: true,
        })
    }

    const MANUAL: Self = Self {
        name: "Added by hand",
        host: "manual entry",
        catalogued: false,
    };
}

struct Entry {
    title: &'static str,
    description: &'static str,
    media: Media,
    source: Source,
    /// Stand-in for the manual's or volume's thumbnail until real cover art is wired up.
    cover_mark: &'static str,
}

/// Which screen is showing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Screen {
    Library,
    Sources,
}

struct State {
    entries: Vec<Entry>,
    selected: usize,
    /// `None` follows the system appearance; `Some(dark)` pins the app to one.
    dark: Option<bool>,
    screen: Screen,
    /// The sources screen's search field.
    query: TextEdit,
}

impl State {
    fn new() -> Self {
        Self {
            entries: vec![
                Entry {
                    title: "Frieren: Beyond Journey's End",
                    description: "A mage and her old party retrace a ten-year journey, one quiet \
                                  decade at a time.",
                    media: Media::Anime,
                    // Aniyomi's archived index only lists self-hosted extensions, so the anime
                    // catalog has no Crunchyroll to look up yet; this one stays free-form.
                    source: Source { name: "Crunchyroll", host: "crunchyroll.com", catalogued: false },
                    cover_mark: "F",
                },
                Entry {
                    title: "The Survival Story of the Sword King in Another World",
                    description: "Twenty years stuck in a tutorial, and the surface world is worse.",
                    media: Media::Manhwa,
                    source: Source::catalog("demonicscans.org")
                        .expect("DemonicScans ships in the generated Kotatsu catalog"),
                    cover_mark: "SK",
                },
                Entry {
                    title: "The Beginning After the End",
                    description: "A king reborn into a world of mana starts over, and the clock is \
                                  already running.",
                    media: Media::Manga,
                    source: Source::catalog("mangadex.org")
                        .expect("MangaDex ships in the generated Kotatsu catalog"),
                    cover_mark: "B",
                },
                Entry {
                    title: "BLAME! Master's Edition, vols. 1–6",
                    description: "Added by hand: the shelf copy, read twice. Notes and page counts \
                                  live in the entry.",
                    media: Media::Manual,
                    source: Source::MANUAL,
                    cover_mark: "BL",
                },
            ],
            selected: 0,
            dark: None,
            screen: Screen::Library,
            query: TextEdit::new(""),
        }
    }
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let dark = s.dark.unwrap_or_else(|| cx.system_dark());
    let t = tok::theme(dark);

    let body = match s.screen {
        Screen::Library => library(s, dark, &t),
        Screen::Sources => sources_screen(s, &t),
    };

    col()
        .w_full()
        .h_full()
        .padding(20.0)
        .gap(16.0)
        .fill(t.bg)
        .child(header(s, dark, &t))
        .child(body)
}

fn header(s: &State, dark: bool, t: &tok::Theme) -> El {
    let (title, subtitle) = match s.screen {
        Screen::Library => (
            "Otaku Tracker",
            format!(
                "{} entries · {} sites in the source catalog",
                s.entries.len(),
                sources::len()
            ),
        ),
        Screen::Sources => ("Sources", format!("{} sites · {}", sources::len(), kind_summary())),
    };

    let nav = |label: &'static str, key: &'static str, to: Screen| {
        el()
            .key(key)
            .role("button")
            .label(label)
            .focusable(true)
            .px(10.0)
            .py(6.0)
            .radius(tok::radius::SM)
            .fill(t.control_track)
            .hover(t.hover)
            .press_scale(0.97)
            .on_press(move |s: &mut State| s.screen = to)
            .child(text(label).font(type_::LABEL).color(t.text))
    };

    row()
        .w_full()
        .items_end()
        .justify_between()
        .child(
            col().gap(4.0)
                .child(text(title).font(tok::TextStyle::new(19.0, 600.0)).color(t.text))
                .child(text(subtitle).font(type_::BODY).color(t.text_secondary)),
        )
        .child(
            row().gap(8.0).items_center()
                .child(match s.screen {
                    Screen::Library => nav("Sources", "to-sources", Screen::Sources),
                    Screen::Sources => nav("Library", "to-library", Screen::Library),
                })
                .child(appearance_toggle(dark, t)),
        )
}

/// The library: one card per entry, in a scroll column.
fn library(s: &State, dark: bool, t: &tok::Theme) -> El {
    let cards = s
        .entries
        .iter()
        .enumerate()
        .map(|(i, e)| card(e, i, i == s.selected, dark, t));

    // The viewport gets one child (the stack); `grow` inside a full-height column keeps it
    // bounded, and `min_h(0.0)` lets it shrink instead of overflowing.
    col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .child(col().w_full().gap(10.0).children(cards))
}

/// The catalog: every site the trackers can pull from, filtered by the search field.
fn sources_screen(s: &State, t: &tok::Theme) -> El {
    let found = filtered(&s.query.text, sources::all());

    let field = text_input(&s.query, type_::BODY.lh(22.0))
        .key("query")
        .single_line()
        .w_full()
        .color(t.text)
        .placeholder(
            format!("Search {} sites by name, host or kind", sources::len()),
            t.text_secondary,
        )
        .on_edit(|s: &mut State| &mut s.query);

    let search = el()
        .w_full()
        .padding(10.0)
        .radius(tok::radius::SM)
        .fill(t.card)
        .border(1.0, t.card_border)
        .child(field);

    let mut stack = col().w_full().gap(2.0).child(search);
    if found.len() != sources::len() {
        stack = stack.child(
            text(format!("{} of {} sites", found.len(), sources::len()))
                .font(tok::TextStyle::new(11.5, 500.0))
                .color(t.text_secondary)
                .px(4.0)
                .py(4.0),
        );
    }
    stack = stack.children(found.iter().map(|site| source_row(site, t)));

    col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .child(stack)
}

/// One row of the catalog: badge, name, host, kind and locale.
fn source_row(site: &sources::Site, t: &tok::Theme) -> El {
    let badge = el()
        .size(22.0, 22.0)
        .radius(11.0)
        .fill(t.control_track)
        .center()
        .child(
            text(initial(&site.title))
                .font(tok::TextStyle::new(10.0, 600.0))
                .color(t.text_secondary),
        );

    let mut tag = site.kind_label().to_string();
    if !site.locale.is_empty() {
        tag.push_str(" · ");
        tag.push_str(&site.locale);
    }

    row()
        .key(format!("site-{}-{}", site.family, site.name))
        .w_full()
        .h(38.0)
        .px(10.0)
        .gap(10.0)
        .items_center()
        .radius(tok::radius::SM)
        .hover(t.hover)
        .child(badge)
        .child(
            text(site.title.as_str())
                .font(tok::TextStyle::new(13.0, 500.0))
                .color(t.text),
        )
        .child(
            text(if site.domain.is_empty() { "no host listed" } else { site.domain.as_str() })
                .font(type_::BODY)
                .color(t.text_secondary),
        )
        .child(el().grow(1.0))
        .child(
            el()
                .px(8.0)
                .py(3.0)
                .radius(4.0)
                .fill(t.control_track)
                .child(
                    text(tag)
                        .font(tok::TextStyle::new(10.5, 500.0))
                        .color(t.text_secondary),
                ),
        )
}

/// Sites matching a query by name, host, kind, locale or catalog.
fn filtered<'a>(query: &str, sites: &'a [sources::Site]) -> Vec<&'a sources::Site> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return sites.iter().collect();
    }
    sites
        .iter()
        .filter(|site| {
            site.title.to_lowercase().contains(&q)
                || site.domain.to_lowercase().contains(&q)
                || site.kind.contains(&q)
                || site.locale.to_lowercase().contains(&q)
                || site.family.contains(&q)
        })
        .collect()
}

/// The letter a source badge shows for a site name.
fn initial(name: &str) -> String {
    match name.chars().next() {
        Some(c) => c.to_uppercase().to_string(),
        None => "·".to_string(),
    }
}

/// "638 manga · 9 comics · 5 other" — the widest three kinds.
fn kind_summary() -> String {
    let kinds = sources::by_kind();
    kinds
        .iter()
        .take(3)
        .map(|(kind, n)| format!("{n} {kind}"))
        .collect::<Vec<_>>()
        .join(" · ")
}

/// One library card: cover thumbnail, title, short description, and where it came from.
fn card(e: &Entry, index: usize, selected: bool, dark: bool, t: &tok::Theme) -> El {
    let accent = tok::accent(e.media.accent(), dark);
    let cover_ink = rune::oklch(0.99, 0.0, 0.0);

    let cover = el()
        .size(78.0, 104.0)
        .radius(tok::radius::SM)
        .fill(accent)
        .gradient(accent, rune::oklch(0.3, 0.02, 265.0))
        .center()
        .child(
            text(e.cover_mark)
                .font(tok::TextStyle::new(22.0, 700.0))
                .color(cover_ink),
        );

    let source_icon = el()
        .size(16.0, 16.0)
        .radius(8.0)
        .fill(t.control_track)
        .center()
        .child(
            text(initial(e.source.name))
                .font(tok::TextStyle::new(9.0, 600.0))
                .color(t.text_secondary),
        );

    let footer = row()
        .w_full()
        .items_center()
        .gap(6.0)
        .child(source_icon)
        .child(text(e.source.name).font(type_::LABEL).color(t.text))
        // A host the catalog knows is tinted: it's a site the tracker can pull from.
        .child(
            text(e.source.host)
                .font(type_::BODY)
                .color(if e.source.catalogued { accent } else { t.text_secondary }),
        )
        .child(el().grow(1.0))
        .child(text(e.media.label()).font(type_::LABEL).color(accent));

    let body = col()
        .grow(1.0)
        .min_w(0.0)
        .justify_between()
        .child(
            col().gap(5.0)
                .child(
                    text(e.title)
                        .font(tok::TextStyle::new(15.0, 600.0))
                        .color(t.text)
                        .truncate(),
                )
                .child(
                    text(e.description)
                        .font(type_::BODY)
                        .color(t.text_secondary)
                        .max_lines(2)
                        .truncate(),
                ),
        )
        .child(footer);

    row()
        .key(format!("card-{index}"))
        .role("button")
        .label(e.title)
        .focusable(true)
        .w_full()
        .padding(12.0)
        .gap(14.0)
        .radius(tok::radius::LG)
        .fill(t.card)
        .border(
            if selected { 1.5 } else { 1.0 },
            if selected { accent } else { t.card_border },
        )
        .shadow(1.0, 14.0, t.shadow_soft)
        .hover(t.hover)
        .press_scale(0.995)
        .on_press(move |s: &mut State| s.selected = index)
        .child(cover)
        .child(body)
}

/// Flips the appearance the app pins, without needing the system setting.
fn appearance_toggle(dark: bool, t: &tok::Theme) -> El {
    el()
        .key("appearance")
        .role("button")
        .label("Switch appearance")
        .focusable(true)
        .px(10.0)
        .py(6.0)
        .radius(tok::radius::SM)
        .fill(t.control_track)
        .hover(t.hover)
        .press_scale(0.97)
        .on_press(move |s: &mut State| s.dark = Some(!dark))
        .child(
            text(if dark { "Light mode" } else { "Dark mode" })
                .font(type_::LABEL)
                .color(t.text),
        )
}

fn main() {
    rune::run(AppSpec::<State> {
        scenes: &[
            ("library", |s: &mut State| s.selected = 2),
            ("light", |s: &mut State| {
                s.selected = 2;
                s.dark = Some(false);
            }),
            ("sources", |s: &mut State| s.screen = Screen::Sources),
            ("sources-search", |s: &mut State| {
                s.screen = Screen::Sources;
                s.query = TextEdit::new("demonic");
            }),
        ],
        ..AppSpec::new("Otaku Tracker", (860.0, 640.0), State::new, view)
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};

    fn runtime() -> Runtime<State> {
        let mut rt = Runtime::new(
            State::new(),
            view,
            (860.0, 640.0),
            Env { system_dark: true, scale: 2.0 },
        );
        rt.frame(0.0);
        rt
    }

    #[test]
    fn every_entry_gets_a_card() {
        let rt = runtime();
        for i in 0..4 {
            assert!(rt.find(&format!("card-{i}")).is_some(), "card-{i} is on screen");
        }
    }

    #[test]
    fn the_sword_king_entry_comes_from_the_catalog() {
        let state = State::new();
        let entry = state
            .entries
            .iter()
            .find(|e| e.title.starts_with("The Survival Story of the Sword King"))
            .expect("the entry exists");
        assert_eq!(entry.source.name, "DemonicScans");
        assert_eq!(entry.source.host, "demonicscans.org");
        assert!(entry.source.catalogued);
    }

    #[test]
    fn search_filters_the_catalog() {
        let all = sources::all();
        assert_eq!(filtered("", all).len(), all.len());
        let hits = filtered("demonic", all);
        assert!(hits.iter().any(|s| s.title == "DemonicScans"));
        assert!(hits.iter().all(|s| {
            let haystack = format!("{} {} {} {} {}", s.title, s.domain, s.kind, s.locale, s.family);
            haystack.to_lowercase().contains("demonic")
        }));
        assert!(filtered("no-such-site-anywhere.invalid", all).is_empty());
    }

    #[test]
    fn pressing_a_card_selects_it() {
        let mut rt = runtime();
        let (x, y) = rt.find("card-1").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.selected, 1);
    }

    #[test]
    fn the_sources_button_switches_screens() {
        let mut rt = runtime();
        let (x, y) = rt.find("to-sources").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.screen, Screen::Sources);
        // The catalog is on screen and the library is not.
        assert!(rt.find("query").is_some());
        assert!(rt.find("card-0").is_none());
    }

    #[test]
    fn the_appearance_toggle_pins_a_theme() {
        let mut rt = runtime();
        let (x, y) = rt.find("appearance").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.dark, Some(false), "dark follows the system until pinned");
    }
}
