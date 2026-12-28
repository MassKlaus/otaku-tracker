//! What to read now: what was being read, what came out, and what others read.

use rune::{Cx, El, col, el, row};
use rune_kit::Kit;

use super::{
    Card, EDGE, GAP, ago, bar, button, card, columns, cover, facts, header, icons, primary, quiet, room,
    scroll, section, words,
};
use crate::app::{Screen, State};
use crate::library::count;
use crate::store::Record;

pub fn view(s: &State, cx: &Cx<State>, k: &Kit) -> El {
    let width = room(cx);
    let (across, size) = columns(width);
    let history = s.history();
    let new = s.with_new();
    let mut page = col().w_full().px(EDGE).pb(36.0).gap(30.0);
    if history.is_empty() && new.is_empty() {
        page = page.child(welcome(k));
    }
    if let Some(last) = history.first() {
        page = page.child(now_reading(s, k, last));
    }
    if history.len() > 1 {
        let cards = history[1..].iter().take(across).map(|r| place_card(s, k, size, "home", r));
        page = page.child(shelf(k, "Keep reading", Some(Screen::History), cards.collect()));
    }
    if !new.is_empty() {
        let cards = new.iter().take(across).map(|r| series_card(s, k, size, "new", r));
        page = page.child(shelf(k, "New chapters", Some(Screen::Library), cards.collect()));
    }
    if !s.popular.is_empty() {
        let cards = s.popular.iter().take(across * 2).map(|title| {
            let open = title.clone();
            let about = facts([title.kind_label(), title.status_label()]);
            card(
                s,
                k,
                size,
                Card {
                    key: format!("popular-{}", title.id),
                    source: "",
                    cover: &title.cover,
                    title: &title.title,
                    about,
                    ..Default::default()
                },
            )
            .on_press(move |s: &mut State| s.open_title(open.clone()))
        });
        page = page.child(shelf(k, "Popular right now", None, cards.collect()));
    }
    let library = s.records.values().filter(|r| r.in_library).count();
    let about = if library == 0 { String::new() } else { format!("{} in your library", count(library, "series")) };
    col()
        .w_full()
        .h_full()
        .child(header(s, k, "Home", about, row().child(check_button(s, k))))
        .child(scroll(k, "home", page))
}

pub fn check_button(s: &State, k: &Kit) -> El {
    button("Check for new chapters", &icons::RELOAD)
        .disabled(s.checking.is_some())
        .on_press(|s: &mut State| s.check_for_new(true))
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
    row()
        .w_full()
        .gap(22.0)
        .padding(18.0)
        .radius(14.0)
        .fill(k.c.surface_base)
        .child(
            el().key("now-cover")
                .role("button")
                .label("Open the series")
                .on_press(move |s: &mut State| s.open_series(id))
                .press_scale(0.98)
                .child(cover(s, &r.manga.source, &r.manga.cover, &r.manga.title, 124.0, 180.0)),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .justify_center()
                .gap(7.0)
                .child(quiet(k, format!("Last read {}", ago(place.at))))
                .child(words(r.manga.title.clone(), 21.0, 660.0, k.c.text_base).max_lines(2).w_full())
                .child(words(about, 14.0, 500.0, k.c.text_muted).truncate())
                .child(bar(k, 300.0, place.fraction(), 5.0).my(4.0))
                .child(
                    row()
                        .gap(12.0)
                        .items_center()
                        .child(
                            primary(say)
                                .on_press(move |s: &mut State| s.continue_reading(id))
                                .build(k)
                                .key("continue"),
                        )
                        .child(quiet(k, left)),
                ),
        )
}

/// A series that opens where it was left.
fn place_card(s: &State, k: &Kit, width: f32, prefix: &str, r: &Record) -> El {
    let id = r.manga.id;
    let place = r.last.clone().unwrap_or_default();
    card(
        s,
        k,
        width,
        Card {
            key: format!("{prefix}-{id}"),
            source: &r.manga.source,
            cover: &r.manga.cover,
            title: &r.manga.title,
            about: place.label.clone(),
            badge: None,
            progress: Some(place.fraction()),
        },
    )
    .on_press(move |s: &mut State| s.continue_reading(id))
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
