//! The bookmarks, as pictures of the places they lead to, and the window to write a note in.

use rune::{Color, Cx, El, SurfaceFit, Tx, col, el, row};
use rune_kit::{ButtonVariant, Dialog, Kit, TextInput};

use super::history::parts;
use super::{COVER_SHAPE, cover, empty, grid, header, icon_button, icons, primary, room, words};
use crate::app::{Screen, State};
use crate::library::count;
use crate::marks::{Mark, Noting};
use crate::store::Record;

pub fn view(s: &State, cx: &Cx<State>, k: &Kit) -> El {
    let marks: Vec<(i64, u64)> = s.marks().iter().map(|(r, m)| (r.manga.id, m.id)).collect();
    let about = if marks.is_empty() { String::new() } else { count(marks.len(), "bookmark") };
    let page = col().w_full().h_full().child(header(s, k, "Bookmarks", about, row().child(parts(k, &Screen::Marks))));
    if marks.is_empty() {
        return page.child(empty(
            k,
            &icons::MARK,
            "No bookmarks yet",
            "Press B while you read to keep a page you love. It is here with a picture, and you can add a note.",
            None,
        ));
    }
    let kit = k.clone();
    let rows = move |s: &State, at: usize, width: f32| {
        let (series, mark) = *marks.get(at)?;
        Some(card(s, &kit, width, s.record(series)?, s.mark_of(series, mark)?))
    };
    let all = s.marks().len();
    page.child(grid(k, "marks", all, room(cx), rows, |_| {}))
}

fn card(s: &State, k: &Kit, width: f32, r: &Record, mark: &Mark) -> El {
    let (series, id) = (r.manga.id, mark.id);
    let height = (width * COVER_SHAPE).round();
    let picture = match s.images.mark(id) {
        Some(pixels) => el().size(width, height).radius(8.0).pixels_fit(&pixels, SurfaceFit::Fill),
        None => cover(s, &r.manga.source, &r.manga.cover, &r.manga.title, width, height),
    };
    let edit = icon_button(&icons::PENCIL, "Note, or remove")
        .on_press(move |s: &mut State| s.open_note(series, id))
        .build(k)
        .key(format!("mark-edit-{id}"));
    let mut names = col()
        .w_full()
        .gap(2.0)
        .child(words(r.manga.title.clone(), 13.0, 560.0, k.c.text_base).max_lines(2).w_full())
        .child(
            words(format!("Page {} · {}", mark.page + 1, mark.label), 12.0, 400.0, k.c.text_muted).truncate().w_full(),
        );
    if !mark.note.is_empty() {
        names = names.child(words(mark.note.clone(), 12.5, 450.0, k.c.text_base).max_lines(3).w_full().pt(3.0));
    }
    col()
        .key(format!("mark-{id}"))
        .role("button")
        .label(format!("Open {}, {}", r.manga.title, mark.label))
        .focusable(true)
        .w(width)
        .gap(8.0)
        .radius(8.0)
        .press_scale(0.98)
        .cursor(rune::Cursor::Pointer)
        .on_press(move |s: &mut State| s.open_mark(series, id))
        .child(
            el().size(width, height).child(picture).child(
                el().pin(None, Some(6.0), Some(6.0), None).radius(8.0).fill(Color::BLACK.alpha(0.6)).child(edit),
            ),
        )
        .child(names)
}

pub fn noting(k: &Kit, noting: &Noting, layer: &mut Vec<El>) {
    let (series, mark) = (noting.series, noting.mark);
    let text = TextInput::new(&noting.text)
        .large()
        .width(None)
        .label("Note")
        .placeholder("What is worth remembering here?")
        .on_edit(|s: &mut State| match &mut s.noting {
            Some(noting) => &mut noting.text,
            // The field goes away with the window, so this is never typed into.
            None => &mut s.library_query,
        })
        .on_submit(|s: &mut State, _: &mut Tx| s.note_written())
        .build(k)
        .key("note-text");
    let buttons = row()
        .w_full()
        .gap(8.0)
        .items_center()
        .child(
            rune_kit::Button::new("Remove bookmark")
                .variant(ButtonVariant::Danger)
                .on_press(move |s: &mut State| s.ask_remove_mark(series, mark))
                .build(k)
                .key("mark-remove"),
        )
        .child(el().grow(1.0))
        .child(primary("Save").on_press(State::note_written).build(k).key("note-save"));
    Dialog::new("note", "Bookmark")
        .open(true)
        .fit()
        .on_close(|s: &mut State| s.noting = None)
        .child(col().w_full().px(16.0).pb(16.0).gap(16.0).child(text).child(buttons))
        .build(k, layer);
}
