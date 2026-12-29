//! What was read, day by day.

use std::rc::Rc;

use rune::{El, GrowthSpec, LocalTime, Tx, col, el, row};
use rune_kit::{Kit, SegmentedControl};

use super::{EDGE, button, cover, day, empty, header, icon_button, icons, primary, scroll, section, words};
use crate::app::{Act, Screen, State};
use crate::store::Record;

enum Line {
    Day(String),
    Series(i64),
}

/// The screens there are about what was read, to go from one to another.
pub fn parts(k: &Kit, now: &Screen) -> El {
    const PARTS: [Screen; 3] = [Screen::History, Screen::Marks, Screen::Stats];
    SegmentedControl::new(&["Read", "Bookmarks", "Stats"], PARTS.iter().position(|p| p == now))
        .label("Part of the history")
        .fit()
        .on_pick(|s: &mut State, i: usize, _: &mut Tx| s.tab(PARTS[i].clone()))
        .build(k)
        .key("history-parts")
}

pub fn view(s: &State, k: &Kit) -> El {
    let history = s.history();
    let clear = button("Clear history", &icons::TRASH)
        .disabled(history.is_empty())
        .on_press(|s: &mut State| {
            s.ask(
                "Clear the history?",
                "This forgets when and where you stopped in every series. Your library, the \
                 chapters marked as read, and downloads stay.",
                "Clear history",
                Act::ClearHistory,
            );
        })
        .build(k)
        .key("clear-history");
    let page = col().w_full().h_full().child(header(s, k, "History", "", row().child(clear).child(parts(k, &Screen::History))));
    if history.is_empty() {
        return page.child(empty(
            k,
            &icons::HISTORY,
            "Nothing read yet",
            "Every series you read shows up here, with the place you stopped at.",
            Some(
                primary("Find something to read")
                    .on_press(|s: &mut State| s.tab(Screen::Browse))
                    .build(k)
                    .key("history-browse"),
            ),
        ));
    }
    let mut lines = Vec::new();
    let mut today = String::new();
    for r in history {
        let when = day(r.last.as_ref().map_or(0, |p| p.at));
        if when != today {
            lines.push(Line::Day(when.clone()));
            today = when;
        }
        lines.push(Line::Series(r.manga.id));
    }
    let lines = Rc::new(lines);
    let (keys, kit) = (Rc::clone(&lines), k.clone());
    let list = col().key("history-rows").w_full().px(EDGE - 10.0).pb(30.0).growth(GrowthSpec::default()).virtual_rows(
        lines.len(),
        84.0,
        move |_: &State, i| match &keys[i] {
            Line::Day(day) => format!("day-{day}").into(),
            Line::Series(id) => format!("read-{id}").into(),
        },
        move |s: &State, i| match &lines[i] {
            Line::Day(day) => el().px(10.0).pt(18.0).pb(8.0).child(section(&kit, day.clone())),
            Line::Series(id) => s.record(*id).map_or_else(el, |r| entry(s, &kit, r)),
        },
    );
    page.child(scroll(k, "history", list))
}

fn entry(s: &State, k: &Kit, r: &Record) -> El {
    let id = r.manga.id;
    let place = r.last.clone().unwrap_or_default();
    let t = LocalTime::at(place.at as i64);
    let reached = if place.done {
        "finished".to_string()
    } else if place.pages > 1 {
        format!("page {} of {}", place.page + 1, place.pages)
    } else {
        format!("{:.0}%", place.fraction() * 100.0)
    };
    row()
        .w_full()
        .items_center()
        .gap(14.0)
        .px(10.0)
        .py(8.0)
        .radius(10.0)
        .hover(k.c.hover)
        .role("button")
        .label(format!("Open {}", r.manga.title))
        .focusable(true)
        .on_press(move |s: &mut State| s.open_series(id))
        .child(cover(s, &r.manga.source, &r.manga.cover, &r.manga.title, 46.0, 66.0))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(3.0)
                .child(words(r.manga.title.clone(), 14.0, 580.0, k.c.text_base).truncate())
                .child(words(format!("{} · {reached}", place.label), 12.5, 400.0, k.c.text_muted).truncate())
                .child(words(
                    format!("{:02}:{:02} · {}", t.hour, t.minute, s.source_title(&r.manga.source)),
                    12.0,
                    400.0,
                    k.c.text_faint,
                )),
        )
        .children((!r.in_library).then(|| {
            button("Add to library", &icons::HEART)
                .on_press(move |s: &mut State| s.toggle_library(id))
                .build(k)
                .key("keep")
        }))
        .child(
            button("Continue", &icons::PLAY)
                .on_press(move |s: &mut State| s.continue_reading(id))
                .build(k)
                .key("go-on"),
        )
        .child(
            icon_button(&icons::CLOSE, "Remove from history")
                .on_press(move |s: &mut State| s.forget_place(id))
                .build(k)
                .key("forget"),
        )
}
