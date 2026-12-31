//! The series that are kept.

use std::rc::Rc;

use rune::{Cx, El, col, row};
use rune_kit::{ButtonVariant, Dialog, Kit};

use super::{EDGE, chip, empty, field, grid, header, home, icons, order_menu, primary, room};
use crate::app::{Screen, State};
use crate::categories::Naming;
use crate::library::count;
use crate::settings::LibrarySort;
use crate::store::Shelf;

pub fn view(s: &State, cx: &Cx<State>, k: &Kit, layer: &mut Vec<El>) -> El {
    let kept = s.records.values().filter(|r| r.in_library).count();
    let visible = s.records.values().filter(|r| r.in_library && !r.hide_from_library).count();
    let hidden = kept.saturating_sub(visible);
    let mut page = col().w_full().h_full().child(header(
        s,
        k,
        "Library",
        if visible > 0 { count(visible, "series") } else { String::new() },
        row().child(home::check_button(s, k, false)),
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
    let orders = LibrarySort::ALL.iter().map(|sort| (*sort, sort.label())).collect();
    let sort =
        order_menu(s, k, "library-sort", orders, s.settings.sort, |s, sort| s.settings.sort = sort, layer);
    let all = chip(k, "shelf-all".into(), format!("All {visible}"), !s.show_hidden && s.shelf.is_none())
        .on_press(|s: &mut State| {
            s.show_hidden = false;
            s.shelf = None;
        });
    let shelves = s.shelves().into_iter().map(|shelf| {
        let n = s.records.values().filter(|r| r.in_library && !r.hide_from_library && r.shelf == shelf).count();
        chip(
            k,
            format!("shelf-{shelf:?}"),
            format!("{} {n}", s.shelf_label(shelf)),
            !s.show_hidden && s.shelf == Some(shelf),
        )
        .on_press(move |s: &mut State| {
            s.show_hidden = false;
            s.shelf = Some(shelf);
        })
    });
    let mut shelves: Vec<El> = shelves.collect();
    if hidden > 0 {
        shelves.push(
            chip(k, "shelf-hidden".into(), format!("Hidden {hidden}"), s.show_hidden)
                .on_press(|s: &mut State| {
                    s.show_hidden = true;
                    s.shelf = None;
                }),
        );
    }
    if !s.show_hidden {
        if let Some(Shelf::Own(id)) = s.shelf {
            shelves.push(
                rune_kit::Button::new("Rename or delete")
                    .on_press_tx(move |s: &mut State, tx: &mut rune::Tx| {
                        s.name_category(Some(id), None);
                        tx.focus("category-name", true);
                    })
                    .build(k)
                    .key("category-edit"),
            );
        }
    }
    shelves.push(
        super::button("New category", &icons::PLUS)
            .on_press_tx(|s: &mut State, tx: &mut rune::Tx| {
                s.name_category(None, None);
                tx.focus("category-name", true);
            })
            .build(k)
            .key("category-new"),
    );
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
        let body = if s.library_query.text.trim().is_empty() {
            "Put series here from the menu under their cover."
        } else {
            "No series matches that."
        };
        return page.child(empty(k, &icons::SEARCH, "Nothing here", body, None));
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

/// The small window to name a category in.
pub fn naming(k: &Kit, naming: &Naming, layer: &mut Vec<El>) {
    let name = rune_kit::TextInput::new(&naming.name)
        .large()
        .width(None)
        .label("Name of the category")
        .placeholder("Name")
        .on_edit(|s: &mut State| match &mut s.naming {
            Some(naming) => &mut naming.name,
            // The field goes away with the window, so this is never typed into.
            None => &mut s.library_query,
        })
        .on_submit(|s: &mut State, _: &mut rune::Tx| s.category_named())
        .build(k)
        .key("category-name");
    let mut buttons = row().w_full().gap(8.0).items_center();
    if let Some(id) = naming.category {
        buttons = buttons.child(
            rune_kit::Button::new("Delete")
                .variant(ButtonVariant::Danger)
                .on_press(move |s: &mut State| s.ask_delete_category(id))
                .build(k)
                .key("category-delete"),
        );
    }
    let save = primary(if naming.category.is_some() { "Rename" } else { "Add" })
        .disabled(naming.name.text.trim().is_empty())
        .on_press(State::category_named)
        .build(k)
        .key("category-save");
    let title = if naming.category.is_some() { "Category" } else { "New category" };
    Dialog::new("category", title)
        .open(true)
        .fit()
        .on_close(|s: &mut State| s.naming = None)
        .child(
            col()
                .w_full()
                .px(16.0)
                .pb(16.0)
                .gap(16.0)
                .child(name)
                .child(buttons.child(rune::el().grow(1.0)).child(save)),
        )
        .build(k, layer);
}
