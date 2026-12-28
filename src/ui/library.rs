//! The series that are kept.

use std::rc::Rc;

use rune::{Cx, El, col, row};
use rune_kit::{Kit, Select};

use super::{EDGE, chip, empty, field, grid, header, home, icons, primary, room};
use crate::app::{Screen, State};
use crate::library::count;
use crate::settings::LibrarySort;
use crate::store::Shelf;

pub fn view(s: &State, cx: &Cx<State>, k: &Kit, layer: &mut Vec<El>) -> El {
    let kept = s.records.values().filter(|r| r.in_library).count();
    let mut page = col().w_full().h_full().child(header(
        s,
        k,
        "Library",
        if kept > 0 { count(kept, "series") } else { String::new() },
        row().child(home::check_button(s, k)),
    ));
    if kept == 0 {
        return page.child(empty(
            k,
            &icons::LIBRARY,
            "Your library is empty",
            "Series you add are kept here, with their unread chapters counted and new ones pointed out.",
            Some(
                primary("Find something to read")
                    .on_press(|s: &mut State| s.tab(Screen::Browse))
                    .build(k)
                    .key("library-browse"),
            ),
        ));
    }
    let labels: Vec<&str> = LibrarySort::ALL.iter().map(|sort| sort.label()).collect();
    let sort = Select::new("library-sort", &labels)
        .label("Order")
        .current(Some(s.settings.sort.label()))
        .open(s.menu == Some("library-sort"))
        .on_toggle(|s: &mut State| s.toggle_menu("library-sort"))
        .on_close(|s: &mut State| s.menu = None)
        .on_choose(|s: &mut State, label: &str, _: &mut rune::Tx| {
            s.menu = None;
            if let Some(sort) = LibrarySort::ALL.iter().find(|sort| sort.label() == label) {
                s.settings.sort = *sort;
                s.save_settings();
            }
        })
        .build(k, layer);
    let all = chip(k, "shelf-all".into(), format!("All {kept}"), s.shelf.is_none())
        .on_press(|s: &mut State| s.shelf = None);
    let shelves = Shelf::ALL.iter().filter_map(|shelf| {
        let n = s.records.values().filter(|r| r.in_library && r.shelf == *shelf).count();
        let on = s.shelf == Some(*shelf);
        (n > 0 || on).then(|| {
            chip(k, format!("shelf-{shelf:?}"), format!("{} {n}", shelf.label()), on)
                .on_press(move |s: &mut State| s.shelf = Some(*shelf))
        })
    });
    let shelves: Vec<El> = shelves.collect();
    page = page.child(
        row()
            .w_full()
            .px(EDGE)
            .pb(16.0)
            .gap(12.0)
            .items_center()
            .child(row().grow(1.0).min_w(0.0).flex_wrap().gaps(6.0, 6.0).child(all).children(shelves))
            .child(
                field(
                    k,
                    "library-search",
                    &s.library_query,
                    "Filter your library",
                    &icons::SEARCH,
                    |s| &mut s.library_query,
                    |_, _| {},
                )
                .w(220.0),
            )
            .child(sort),
    );
    let ids: Rc<Vec<i64>> = Rc::new(s.shelf_view().iter().map(|r| r.manga.id).collect());
    if ids.is_empty() {
        return page.child(empty(k, &icons::SEARCH, "Nothing here", "No series matches that.", None));
    }
    let kit = k.clone();
    let shown = Rc::clone(&ids);
    page.child(grid(
        k,
        "library",
        ids.len(),
        room(cx),
        move |s, i, width| Some(home::series_card(s, &kit, width, "library", s.record(*shown.get(i)?)?)),
        |_| {},
    ))
}
