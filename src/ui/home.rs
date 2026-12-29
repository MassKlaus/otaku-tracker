//! What was read, as covers, each going on where it was left.

use std::rc::Rc;

use rune::{Cx, El, GrowthSpec, col, el, row};
use rune_kit::Kit;

use super::{
    COVER_SHAPE, Card, EDGE, GAP, ago, bar, button, card, columns, corner, cover, empty, facts, field, header,
    icon_button, icons, primary, quiet, room, scroll, section, sides, words,
};
use crate::app::{Screen, State};
use crate::library::count;
use crate::settings::Side;
use crate::store::Record;

/// A line of the home screen.
#[derive(Clone)]
enum Line {
    Last(i64),
    Covers(Vec<i64>),
}

pub fn view(s: &State, cx: &Cx<State>, k: &Kit) -> El {
    match s.settings.home {
        Side::Manga => manga(s, cx, k),
        Side::Anime => super::anime::home(s, cx, k),
    }
}

/// How wide what is in the corner of the home screen is, the same on both sides so that nothing
/// moves between them.
const FIND: f32 = 236.0;
const CHECK: f32 = 200.0;

/// The top of the home screen, with the choice between its two sides. `about` is never empty: its
/// line is what keeps the rest at the same height.
pub fn top(s: &State, k: &Kit, about: String, find: El, check: El) -> El {
    let tools = row().gap(12.0).items_center().child(find.w(FIND)).child(check.w(CHECK));
    col()
        .w_full()
        .child(header(s, k, "Home", about, tools))
        .child(sides(k, "home", s.settings.home, State::show_home))
}

fn manga(s: &State, cx: &Cx<State>, k: &Kit) -> El {
    let history = s.history();
    let page = col().w_full().h_full();
    let find = field(
        k,
        "home-search",
        &s.history_query,
        "Filter what you read",
        &icons::SEARCH,
        |s| &mut s.history_query,
        |_, _| {},
    );
    let about = if history.is_empty() {
        "Nothing read yet".to_string()
    } else {
        format!("{}, last read first", count(history.len(), "series"))
    };
    let page = page.child(top(s, k, about, find, check_button(s, k, true)));
    if history.is_empty() {
        return page.child(scroll(k, "home", col().w_full().px(EDGE).pb(36.0).child(welcome(k))));
    }

    let words = s.history_query.text.trim().to_lowercase();
    let ids: Vec<i64> = history
        .iter()
        .filter(|r| r.manga.title.to_lowercase().contains(&words))
        .map(|r| r.manga.id)
        .collect();
    if ids.is_empty() {
        return page.child(empty(k, &icons::SEARCH, "Nothing here", "Nothing you read matches that.", None));
    }
    let (across, size) = columns(room(cx));
    // The last one read stands out, except among what was filtered.
    let large = usize::from(words.is_empty());
    let mut lines: Vec<Line> = ids[..large].iter().map(|id| Line::Last(*id)).collect();
    lines.extend(ids[large..].chunks(across).map(|ids| Line::Covers(ids.to_vec())));
    let lines = Rc::new(lines);
    let (keys, kit) = (Rc::clone(&lines), k.clone());
    let list = col().key("home-rows").w_full().px(EDGE).pb(20.0).growth(GrowthSpec::default()).virtual_rows(
        lines.len(),
        size * COVER_SHAPE + 78.0,
        move |_: &State, i| match &keys[i] {
            Line::Last(_) => "last".to_string().into(),
            Line::Covers(_) => format!("row-{across}-{i}").into(),
        },
        move |s: &State, i| match &lines[i] {
            Line::Last(id) => {
                s.record(*id).map_or_else(el, |r| el().w_full().pb(26.0).child(now_reading(s, &kit, r)))
            }
            Line::Covers(ids) => {
                let cards = ids.iter().filter_map(|id| Some(place_card(s, &kit, size, s.record(*id)?)));
                row().w_full().gap(GAP).pb(GAP).items_start().children(cards.collect::<Vec<_>>())
            }
        },
    );
    page.child(scroll(k, "home", list))
}

/// Looks for new chapters in the library and, `with_history`, in all that was read.
pub fn check_button(s: &State, k: &Kit, with_history: bool) -> El {
    button("Check for new chapters", &icons::RELOAD)
        .disabled(s.checking.is_some())
        .help(if with_history { "For your library and everything you read" } else { "For the series in your library" })
        .on_press(move |s: &mut State| s.check_for_new(true, with_history))
        .build(k)
        .key("check-new")
}

/// A heading over some covers.
pub fn shelf(k: &Kit, title: &str, more: Option<Screen>, cards: Vec<El>) -> El {
    let mut heading = row().w_full().items_center().justify_between().child(section(k, title));
    if let Some(to) = more {
        heading = heading.child(
            el().key(format!("more-{title}"))
                .role("button")
                .label(format!("All of {title}"))
                .focusable(true)
                .px(8.0)
                .py(4.0)
                .radius(6.0)
                .hover(k.c.hover)
                .on_press(move |s: &mut State| s.tab(to.clone()))
                .child(words("See all", 12.5, 520.0, k.c.text_muted)),
        );
    }
    col()
        .w_full()
        .gap(14.0)
        .child(heading)
        .child(row().w_full().flex_wrap().items_start().gaps(GAP, GAP).children(cards))
}

fn welcome(k: &Kit) -> El {
    col()
        .w_full()
        .gap(8.0)
        .padding(26.0)
        .radius(14.0)
        .fill(k.c.surface_base)
        .child(words("Find something to read", 19.0, 640.0, k.c.text_base))
        .child(
            quiet(
                k,
                "Search many sites at once, add what you like to your library, and it will be here \
                 to go on with.",
            )
            .wrap()
            .max_w(560.0),
        )
        .child(
            row().pt(10.0).child(
                primary("Search for a series")
                    .on_press_tx(|s: &mut State, tx| {
                        s.tab(Screen::Browse);
                        tx.focus("search", false);
                    })
                    .build(k)
                    .key("welcome-search"),
            ),
        )
}

/// The series that was read last, one press away from going on.
fn now_reading(s: &State, k: &Kit, r: &Record) -> El {
    let id = r.manga.id;
    let place = r.last.clone().unwrap_or_default();
    let next = r.resume().and_then(|(chapter, _)| r.manga.chapter(chapter)).map(|c| c.label());
    let (say, about) = match &next {
        Some(label) if place.done => {
            ("Read next chapter", format!("Next: {label}"))
        }
        Some(_) if place.pages > 1 => {
            ("Continue", format!("{} · page {} of {}", place.label, place.page + 1, place.pages))
        }
        Some(_) => ("Continue", place.label.clone()),
        None => ("Open", format!("{} · you are up to date", place.label)),
    };
    let unread = r.unread();
    let left = if unread > 0 { format!("{} to read", count(unread, "chapter")) } else { String::new() };
    let actions = row()
        .gap(12.0)
        .items_center()
        .child(
            primary(say)
                .on_press(move |s: &mut State| s.continue_reading(id))
                .build(k)
                .key("continue"),
        )
        .children((!r.in_library).then(|| {
            button("Add to library", &icons::HEART)
                .on_press(move |s: &mut State| s.toggle_library(id))
                .build(k)
                .key("now-add")
        }))
        .child(quiet(k, left));
    let picture = cover(s, &r.manga.source, &r.manga.cover, &r.manga.title, 124.0, 180.0);
    let now = Now {
        cover: picture,
        when: format!("Last read {}", ago(place.at)),
        title: r.manga.title.clone(),
        about,
        share: place.fraction(),
        actions,
    };
    now_card(k, now, "Open the series", move |s| s.open_series(id))
}

/// What the large card at the top of the home screen says.
pub struct Now {
    pub cover: El,
    pub when: String,
    pub title: String,
    pub about: String,
    pub share: f32,
    pub actions: El,
}

/// The large card at the top of the home screen. Its cover opens the page of what it shows.
pub fn now_card(k: &Kit, now: Now, open_label: &'static str, open: impl Fn(&mut State) + 'static) -> El {
    row()
        .w_full()
        .gap(22.0)
        .padding(18.0)
        .radius(14.0)
        .fill(k.c.surface_base)
        .child(
            el().key("now-cover")
                .role("button")
                .label(open_label)
                .on_press(open)
                .press_scale(0.98)
                .child(now.cover),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .justify_center()
                .gap(7.0)
                .child(quiet(k, now.when))
                .child(words(now.title, 21.0, 660.0, k.c.text_base).max_lines(2).w_full())
                .child(words(now.about, 14.0, 500.0, k.c.text_muted).truncate())
                .child(bar(k, 300.0, now.share, 5.0).my(4.0))
                .child(now.actions),
        )
}

/// A series that opens where it was left, with a way to its page in the corner.
fn place_card(s: &State, k: &Kit, width: f32, r: &Record) -> El {
    let id = r.manga.id;
    let place = r.last.clone().unwrap_or_default();
    let left = match r.unread() {
        0 => "up to date".to_string(),
        n => format!("{n} to read"),
    };
    let details = icon_button(&icons::INFO, "Open the series")
        .on_press(move |s: &mut State| s.open_series(id))
        .build(k)
        .key(format!("home-info-{id}"));
    let add = (!r.in_library).then(|| {
        icon_button(&icons::HEART, "Add to your library")
            .on_press(move |s: &mut State| s.toggle_library(id))
            .build(k)
            .key(format!("home-add-{id}"))
    });
    card(
        s,
        k,
        width,
        Card {
            key: format!("home-{id}"),
            source: &r.manga.source,
            cover: &r.manga.cover,
            title: &r.manga.title,
            about: facts([place.label.as_str(), left.as_str()]),
            badge: (!r.fresh.is_empty()).then(|| format!("{} new", r.fresh.len())),
            progress: Some(place.fraction()),
        },
    )
    .on_press(move |s: &mut State| s.continue_reading(id))
    .child(corner(add.into_iter().chain([details]).collect()))
}

/// A series that opens its page.
pub fn series_card(s: &State, k: &Kit, width: f32, prefix: &str, r: &Record) -> El {
    let id = r.manga.id;
    let unread = r.unread();
    let about = match (r.fresh.len(), unread) {
        (0, 0) => "Up to date".to_string(),
        (0, n) => format!("{n} unread"),
        (new, _) => count(new, "new chapter"),
    };
    card(
        s,
        k,
        width,
        Card {
            key: format!("{prefix}-{id}"),
            source: &r.manga.source,
            cover: &r.manga.cover,
            title: &r.manga.title,
            about,
            badge: (!r.fresh.is_empty()).then(|| format!("{} new", r.fresh.len())),
            progress: None,
        },
    )
    .on_press(move |s: &mut State| s.open_series(id))
}
