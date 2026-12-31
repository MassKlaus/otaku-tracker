//! A series: what it is on the left, its chapters on the right.

use std::rc::Rc;

use rune::{El, FileDialogOptions, FileDialogResult, GrowthSpec, TextEdit, Tx, col, el, row};
use rune_kit::{ButtonVariant, Dialog, Kit, Select, Switch, TextInput};

use super::{
    ago, busy, button, chip, cover_styled, date, empty, facts, field, header, icon_button, icons, open_link, primary,
    quiet, record_cover, scroll, section, trouble, words,
};
use crate::app::{Act, Screen, State};
use crate::cache::{self, ChapterDiskState};
use crate::download::{JobStatus, Order};
use crate::genres::{self, Of};
use crate::library::{Customizing, Pick, Picker, Selection, count};
use crate::model::{Chapter, language_name};
use crate::store::{CoverEffect, Record, Shelf};

const NOT_KEPT: &str = "Not in library";

pub fn view(s: &State, k: &Kit, id: i64, layer: &mut Vec<El>) -> El {
    let Some(r) = s.record(id) else {
        return col().h_full().child(header(s, k, "Series", "", row())).child(empty(
            k,
            &icons::LIBRARY,
            "This series is gone",
            "Go back and open it again.",
            None,
        ));
    };
    if s.picker.as_ref().is_some_and(|p| p.series == id) {
        picker(s, k, r, layer);
    }
    let url = r.manga.public_url.clone();
    let mut actions = row()
        .child(
            icon_button(&icons::PENCIL, "Customize appearance")
                .on_press_tx(move |s: &mut State, tx: &mut Tx| {
                    s.open_customize(id);
                    tx.focus("custom-title", true);
                })
                .build(k)
                .key("customize"),
        )
        .child(
            icon_button(&icons::SWAP, "Find on other sources")
                .on_press(move |s: &mut State| s.go(Screen::Alternatives(id)))
                .build(k)
                .key("alternatives"),
        )
        .child(
            icon_button(&icons::RELOAD, "Read the site again (F5)")
                .disabled(s.loading.contains(&id))
                .on_press(move |s: &mut State| s.load_series(id))
                .build(k)
                .key("reload"),
        );
    if url.starts_with("http") {
        actions = actions.child(open_link(k, "Open site", url).key("open-site"));
    }
    let about = facts([&s.source_title(&r.manga.source), r.manga.state_label(), &r.manga.authors.join(", ")]);
    col().w_full().h_full().child(header(s, k, r.display_title().to_string(), about, actions)).child(
        row()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .child(about_panel(s, k, r, layer))
            .child(col().grow(1.0).min_w(0.0).h_full().child(chapters(s, k, r, layer))),
    )
}

fn about_panel(s: &State, k: &Kit, r: &Record, layer: &mut Vec<El>) -> El {
    let id = r.manga.id;
    let place = r.last.as_ref();
    let next = r.resume().and_then(|(chapter, _)| r.manga.chapter(chapter));
    let mut panel = col().w_full().pl(28.0).pr(20.0).pb(30.0).gap(10.0).child(
        el().w_full().pb(6.0).child(record_cover(s, r, true, 232.0, 336.0)),
    );
    if !r.manga.chapters.is_empty() {
        let label = match (place, next) {
            (None, _) => "Start reading",
            (Some(_), None) => "Read it all",
            (Some(p), Some(_)) if p.done => "Next chapter",
            _ => "Continue",
        };
        panel = panel.child(
            primary(label)
                .control_size(rune_kit::ControlSize::Large)
                .disabled(place.is_some() && next.is_none())
                .on_press(move |s: &mut State| s.continue_reading(id))
                .build(k)
                .w_full()
                .key("continue"),
        );
        if let Some(next) = next.filter(|_| place.is_some()) {
            panel = panel.child(quiet(k, next.label()).truncate());
        }
    }
    const NEW_CATEGORY: &str = "New category";
    let labels: Vec<String> = s.shelves().into_iter().map(|shelf| s.shelf_label(shelf)).collect();
    let mut options = vec![NOT_KEPT];
    options.extend(labels.iter().map(String::as_str));
    options.push(NEW_CATEGORY);
    let current = s.shelf_label(r.shelf);
    let shelf = Select::new("series-shelf", &options)
        .label("Library shelf")
        .width(232.0)
        .current(Some(if r.in_library { current.as_str() } else { NOT_KEPT }))
        .open(s.menu == Some("series-shelf"))
        .on_toggle(|s: &mut State| s.toggle_menu("series-shelf"))
        .on_close(|s: &mut State| s.menu = None)
        .on_choose(move |s: &mut State, label: &str, tx: &mut Tx| {
            if label == NEW_CATEGORY {
                s.name_category(None, Some(id));
                tx.focus("category-name", true);
            } else {
                s.set_shelf(id, s.shelf_named(label));
            }
        });
    panel = panel.child(if r.in_library {
        shelf.build(k, layer)
    } else {
        button("Add to library", &icons::PLUS)
            .control_size(rune_kit::ControlSize::Large)
            .on_press(move |s: &mut State| s.set_shelf(id, Some(Shelf::Reading)))
            .build(k)
            .w_full()
            .key("add")
    });
    let choices = super::music::choices(s, id);
    if !choices.is_empty() {
        const NEW: &str = "New playlist for this series";
        let labels: Vec<&str> = choices.iter().map(|(label, _)| label.as_str()).chain([NEW]).collect();
        let picked = choices.iter().find(|(_, choice)| *choice == r.music).unwrap_or(&choices[0]);
        let music = Select::new("series-music", &labels)
            .label("Music")
            .width(232.0)
            .current(Some(&picked.0))
            .open(s.menu == Some("series-music"))
            .on_toggle(|s: &mut State| s.toggle_menu("series-music"))
            .on_close(|s: &mut State| s.menu = None);
        let of = choices.clone();
        panel = panel.child(
            music
                .on_choose(move |s: &mut State, label: &str, _: &mut Tx| {
                    if label == NEW {
                        s.playlist_for_series(id);
                    } else if let Some((_, choice)) = of.iter().find(|(l, _)| l == label) {
                        s.choose_music(id, *choice);
                    }
                })
                .build(k, layer),
        );
    }
    if !r.manga.description.is_empty() {
        panel = panel.child(
            words(r.manga.description.clone(), 13.0, 400.0, k.c.text_muted).wrap().w_full().pt(8.0),
        );
    }
    if !r.manga.alt_titles.is_empty() {
        let names = r.manga.alt_titles.iter().take(6).cloned().collect::<Vec<_>>().join("\n");
        panel = panel
            .child(words("Also called", 12.0, 600.0, k.c.text_base).pt(6.0))
            .child(quiet(k, names).wrap().w_full());
    }
    let source = r.manga.source.clone();
    let tags = r.manga.tags.iter().take(18).map(|tag| {
        let (source, tag) = (source.clone(), (tag.title.clone(), tag.key.clone()));
        chip(k, format!("tag-{}", tag.1), tag.0.clone(), false).on_press(move |s: &mut State| {
            let query = crate::bridge::Query { tags: vec![tag.clone()], ..Default::default() };
            s.open_feed(&source, query);
            s.open_source(&source);
        })
    });
    let own = r.genres.iter().map(|genre| {
        let off = genre.clone();
        super::music::removable(k, format!("genre-off-{genre}"), genres::shown(genre))
            .on_press(move |s: &mut State| s.toggle_genre(Of::Series(id), &off))
    });
    let mut tags: Vec<El> = tags.chain(own).collect();
    tags.push(super::music::add_genre(k, Of::Series(id)));
    panel = panel.child(row().w_full().pt(8.0).flex_wrap().gaps(6.0, 6.0).children(tags));
    if r.manga.tags.is_empty() {
        let found = r.found_genres.iter().flatten().cloned().collect::<Vec<_>>().join(", ");
        if !found.is_empty() {
            panel = panel.child(quiet(k, format!("On AniList: {found}")).wrap().w_full());
        }
    }
    col().w(280.0).h_full().child(scroll(k, "about", panel))
}

fn chapters(s: &State, k: &Kit, r: &Record, layer: &mut Vec<El>) -> El {
    let id = r.manga.id;
    let loading = s.loading.contains(&id);
    if r.manga.chapters.is_empty() {
        if let Some(e) = s.troubles.get(&id) {
            return trouble(k, e, move |s| s.load_series(id), vec![elsewhere(k, id)]);
        }
        if loading || r.fetched == 0 {
            return busy(k, "Reading the chapters…");
        }
        return empty(
            k,
            &icons::LIBRARY,
            "No chapters here",
            "This site lists the series but has no chapters of it. Another source may.",
            Some(elsewhere(k, id)),
        );
    }
    let mut order: Vec<i64> = r.chapters().iter().map(|c| c.id).collect();
    let all = order.len();
    if s.settings.newest_first {
        order.reverse();
    }
    let mut page = col().w_full().h_full().child(tools(s, k, r, all, layer));
    if let Some(e) = s.troubles.get(&id) {
        let words = format!("Couldn't refresh: {}. Last read from the site {}", e.message, ago(r.fetched));
        page = page.child(notice(k, words));
    }
    if s.is_foreign(&r.manga) {
        let languages = s.settings.languages.iter().map(|l| language_name(l)).collect::<Vec<_>>().join(" or ");
        let words = format!("{} doesn't have this in {languages}", s.source_title(&r.manga.source));
        page = page.child(notice(k, words).child(elsewhere(k, id)));
    }
    let ids = Rc::new(order);
    let (keys, kit) = (Rc::clone(&ids), k.clone());
    let list = col().key("chapter-rows").w_full().pr(20.0).pb(30.0).growth(GrowthSpec::default()).virtual_rows(
        ids.len(),
        46.0,
        move |_: &State, i| format!("chapter-{}", keys[i]).into(),
        move |s: &State, i| {
            let row = s.record(id).and_then(|r| Some(chapter(s, &kit, r, r.manga.chapter(ids[i])?)));
            row.unwrap_or_else(el)
        },
    );
    page.child(scroll(k, "chapters", list))
}

/// A line over the chapters about something that isn't as it should be.
fn notice(k: &Kit, about: String) -> El {
    row()
        .mr(28.0)
        .mb(10.0)
        .px(14.0)
        .py(9.0)
        .gap(10.0)
        .radius(9.0)
        .items_center()
        .fill(k.c.warning.bg)
        .child(rune::icon(&icons::WARNING, 16.0).color(k.c.warning.icon))
        .child(words(about, 12.5, 500.0, k.c.warning.fg).wrap().grow(1.0))
}

fn elsewhere(k: &Kit, id: i64) -> El {
    button("Find on other sources", &icons::SWAP)
        .on_press(move |s: &mut State| s.go(Screen::Alternatives(id)))
        .build(k)
        .key("trouble-alternatives")
}

/// The bar over the chapters: how many there are and what can be done with them, or with the
/// ticked ones.
fn tools(s: &State, k: &Kit, r: &Record, all: usize, layer: &mut Vec<El>) -> El {
    let id = r.manga.id;
    let bar = row().w_full().items_center().gap(8.0).pr(28.0).pb(12.0).min_h(44.0);
    if let Some(selection) = s.selection.as_ref().filter(|sel| sel.series == id) {
        return selected(s, k, r, selection, bar);
    }
    let unread = r.unread();
    let left = if unread == 0 { "all read".to_string() } else { format!("{unread} unread") };
    let mut bar = bar.child(section(k, count(all, "chapter"))).child(quiet(k, left).grow(1.0).truncate());
    let branches = r.manga.branches();
    if branches.len() > 1 {
        let name = |b: &str| if b.is_empty() { "Default".to_string() } else { b.to_string() };
        let names: Vec<String> = branches.iter().map(|b| name(b)).collect();
        bar = bar.child(
            Select::new("branch", &names)
                .label("Translation")
                .width(170.0)
                .current(Some(&name(&r.branch())))
                .open(s.menu == Some("branch"))
                .on_toggle(|s: &mut State| s.toggle_menu("branch"))
                .on_close(|s: &mut State| s.menu = None)
                .on_choose(move |s: &mut State, label: &str, _: &mut Tx| {
                    s.menu = None;
                    let label = if label == "Default" { "" } else { label };
                    s.set_branch(id, label.to_string());
                })
                .build(k, layer),
        );
    }
    bar.child(
        icon_button(&icons::SORT, if s.settings.newest_first { "Oldest first" } else { "Newest first" })
            .on_press(|s: &mut State| {
                s.settings.newest_first = !s.settings.newest_first;
                s.save_settings();
            })
            .build(k)
            .key("sort"),
    )
    .child(
        button("Select", &icons::SELECT)
            .on_press(move |s: &mut State| {
                s.selection = Some(Selection { series: id, chapters: Default::default(), last: None });
            })
            .build(k)
            .key("select"),
    )
    .child(
        button("Download", &icons::DOWNLOAD)
            .on_press(move |s: &mut State| {
                s.picker = Some(Picker { series: id, numbers: TextEdit::new("") });
            })
            .build(k)
            .key("download"),
    )
}

fn selected(s: &State, k: &Kit, r: &Record, selection: &Selection, bar: El) -> El {
    let id = r.manga.id;
    let ticked = s.ticked();
    let none = ticked.is_empty();
    let ids: Vec<i64> = ticked.iter().map(|c| c.id).collect();
    let (read_ids, unread_ids) = (ids.clone(), ids.clone());
    let missing: Vec<Chapter> =
        ticked.iter().filter(|c| state_of(s, r, c) != Some(ChapterDiskState::Downloaded)).cloned().collect();
    let kept: Vec<String> = ticked
        .iter()
        .filter(|c| state_of(s, r, c) == Some(ChapterDiskState::Downloaded))
        .map(|c| cache::chapter_key(&r.manga.source, c))
        .collect();
    let every: Vec<i64> = r.chapters().iter().map(|c| c.id).collect();
    let mut bar = bar
        .child(section(k, format!("{} selected", selection.chapters.len())).grow(1.0))
        .child(
            button("All", &icons::CHECK_ALL)
                .on_press(move |s: &mut State| {
                    if let Some(selection) = &mut s.selection {
                        let all = every.len() == selection.chapters.len();
                        selection.chapters = if all { Default::default() } else { every.iter().copied().collect() };
                    }
                })
                .build(k)
                .key("select-all"),
        );
    if let [only] = ids[..] {
        bar = bar.child(
            button("Up to here", &icons::CHECK_ALL)
                .help("Mark this chapter and every one before it as read")
                .on_press(move |s: &mut State| {
                    s.mark_up_to(id, only);
                    s.selection = None;
                })
                .build(k)
                .key("mark-up-to"),
        );
    }
    bar = bar
        .child(
            button("Read", &icons::CHECK)
                .help("Mark as read")
                .disabled(none)
                .on_press(move |s: &mut State| {
                    s.mark(id, &read_ids, true);
                    s.selection = None;
                })
                .build(k)
                .key("mark-read"),
        )
        .child(
            button("Unread", &icons::MINUS)
                .help("Mark as unread")
                .disabled(none)
                .on_press(move |s: &mut State| {
                    s.mark(id, &unread_ids, false);
                    s.selection = None;
                })
                .build(k)
                .key("mark-unread"),
        )
        .child(
            button("Download", &icons::DOWNLOAD)
                .disabled(missing.is_empty())
                .on_press(move |s: &mut State| {
                    s.download(id, missing.clone(), false);
                    s.selection = None;
                })
                .build(k)
                .key("download-selected"),
        );
    if !kept.is_empty() {
        let title = format!("Delete {}?", count(kept.len(), "downloaded chapter"));
        bar = bar.child(
            icon_button(&icons::TRASH, "Delete downloads")
                .on_press(move |s: &mut State| {
                    let body = "The files are removed from this computer.";
                    s.ask(title.clone(), body, "Delete", Act::DeleteDownloads(kept.clone()));
                })
                .build(k)
                .key("delete-selected"),
        );
    }
    bar.child(
        icon_button(&icons::CLOSE, "Stop selecting (Esc)")
            .on_press(|s: &mut State| s.selection = None)
            .build(k)
            .key("select-done"),
    )
}

fn state_of(s: &State, r: &Record, c: &Chapter) -> Option<ChapterDiskState> {
    s.cache.states.get(&cache::chapter_key(&r.manga.source, c)).copied()
}

fn chapter(s: &State, k: &Kit, r: &Record, c: &Chapter) -> El {
    let (id, chapter) = (r.manga.id, c.id);
    let selecting = s.selection.as_ref().filter(|sel| sel.series == id);
    let ticked = selecting.is_some_and(|sel| sel.chapters.contains(&chapter));
    let read = r.is_chapter_seen(chapter);
    let open = r.last.as_ref().filter(|p| p.chapter == chapter && !p.done);
    let faded = read && open.is_none();
    let ink = if faded { k.c.text_faint.alpha(0.55) } else { k.c.text_base };
    let mut line = row()
        .w_full()
        .min_h(44.0)
        .items_center()
        .gap(12.0)
        .px(12.0)
        .py(6.0)
        .radius(9.0)
        .hover(k.c.hover)
        .role("button")
        .label(c.label())
        .focusable(true)
        .on_press(move |s: &mut State| {
            if s.selection.is_some() {
                s.tick(id, chapter, false);
            } else {
                s.read_chapter(id, chapter);
            }
        })
        .on_secondary_press(move |s: &mut State, _, _: &mut Tx| {
            // A right click starts selecting, and then takes everything up to the last one.
            let span = s.selection.is_some();
            s.tick(id, chapter, span);
        });
    if ticked {
        line = line.fill(k.c.surface_base);
    }
    if selecting.is_some() {
        let icon = if ticked { &icons::SELECT } else { &icons::BOX };
        line = line.child(rune::icon(icon, 17.0).color(if ticked { k.c.icon_accent } else { k.c.icon_muted }));
    }
    let mut names = col().grow(1.0).min_w(0.0).gap(2.0).child(
        row()
            .gap(8.0)
            .items_center()
            .min_w(0.0)
            .child(words(c.label(), 13.5, if faded { 400.0 } else { 560.0 }, ink).truncate())
            .children((r.fresh.contains(&chapter) && !read).then(|| {
                super::new_mark(k, "New".to_string())
            })),
    );
    let reached = open.map(|p| match p.pages {
        0 | 1 => format!("{:.0}% read", p.fraction() * 100.0),
        _ => format!("page {} of {}", p.page + 1, p.pages),
    });
    let when = if c.date > 0 { date(c.date) } else { String::new() };
    let about = facts([reached.as_deref().unwrap_or(""), &when, &c.scanlator]);
    if !about.is_empty() {
        let meta_ink = if faded { k.c.text_faint.alpha(0.5) } else { k.c.text_faint };
        names = names.child(words(about, 12.0, 400.0, meta_ink).truncate());
    }
    line = line.child(names);
    if read {
        line = line.child(
            el().size(22.0, 22.0)
                .center()
                .help("Read")
                .child(rune::icon(&icons::CHECK, 15.0).color(k.c.success.icon.alpha(0.85))),
        );
    }
    if selecting.is_some() {
        return line;
    }
    line.child(disk_button(s, k, r, c))
}

/// Where a chapter stands on its way to the disk, and the one thing to do about it.
fn disk_button(s: &State, k: &Kit, r: &Record, c: &Chapter) -> El {
    let id = r.manga.id;
    let key = cache::chapter_key(&r.manga.source, c);
    let job = s.queue.jobs.iter().find(|j| j.wanted.key == key && j.status.is_unfinished());
    let place = el().size(30.0, 30.0).center();
    if let Some(job) = job {
        let number = job.id;
        return match &job.status {
            JobStatus::Failed { error, .. } => place.child(
                icon_button(&icons::WARNING, "Try the download again")
                    .help(format!("{error}. Press to try again"))
                    .on_press(move |s: &mut State| s.order(Order::Retry(number)))
                    .build(k)
                    .key("disk"),
            ),
            status => {
                let share = match status.progress() {
                    Some((done, total)) if total > 0 => done as f32 / total as f32,
                    _ => 0.0,
                };
                place
                    .key("disk")
                    .role("button")
                    .label("Cancel the download")
                    .help("Downloading. Press to cancel")
                    .focusable(true)
                    .radius(6.0)
                    .hover(k.c.hover)
                    .on_press(move |s: &mut State| s.order(Order::Cancel(number)))
                    .child(rune_kit::ProgressCircle::new(share).size(17.0).label("Downloading").build(k))
            }
        };
    }
    if s.cache.states.get(&key) == Some(&ChapterDiskState::Downloaded) {
        let title = format!("Delete the download of {}?", c.label());
        return place
            .key("disk")
            .role("button")
            .label("Delete the download")
            .help("Downloaded. Press to delete")
            .focusable(true)
            .radius(6.0)
            .hover(k.c.hover)
            .on_press(move |s: &mut State| {
                let body = "The files are removed from this computer.";
                s.ask(title.clone(), body, "Delete", Act::DeleteDownloads(vec![key.clone()]));
            })
            .child(rune::icon(&icons::DOWNLOAD, 16.0).color(k.c.success.icon));
    }
    let wanted = c.clone();
    place.child(
        icon_button(&icons::DOWNLOAD, "Download")
            .on_press(move |s: &mut State| s.download(id, vec![wanted.clone()], false))
            .build(k)
            .key("disk"),
    )
}

/// The dialog that asks which chapters to download.
fn picker(s: &State, k: &Kit, r: &Record, layer: &mut Vec<El>) {
    let id = r.manga.id;
    let form = DownloadForm {
        title: "Download chapters",
        description: "Chapters that are already here are left out.",
        left: "unread",
        numbers: "Chapters, such as 1-20, 25, 30-",
        extra: None,
    };
    download_form(s, k, form, |pick| s.picked(id, pick).len(), move |s, pick| take(s, id, pick), layer);
}

/// What a download form says about the things it downloads.
pub struct DownloadForm {
    pub title: &'static str,
    pub description: &'static str,
    /// What is still to be read or watched: `unread`, `unwatched`.
    pub left: &'static str,
    /// The hint in the field for numbers.
    pub numbers: &'static str,
    /// More to choose, over the rest.
    pub extra: Option<El>,
}

/// The dialog that asks how much to download: the next few, all that is left, or by number.
/// It is open while there is a `picker`.
pub fn download_form(
    s: &State,
    k: &Kit,
    form: DownloadForm,
    count: impl Fn(Pick) -> usize,
    take: impl Fn(&mut State, Pick) + Copy + 'static,
    layer: &mut Vec<El>,
) {
    let Some(picker) = &s.picker else { return };
    let choice = |key: &'static str, label: String, pick: Pick| {
        let n = count(pick);
        rune_kit::Button::new(format!("{label} ({n})"))
            .control_size(rune_kit::ControlSize::Large)
            .disabled(n == 0)
            .on_press(move |s: &mut State| take(s, pick))
            .build(k)
            .w_full()
            .key(key)
    };
    let left = form.left;
    let typed = count(Pick::Numbers);
    let mut choices = col().w_full().gap(8.0);
    for (key, n) in [("next-1", 1), ("next-5", 5), ("next-10", 10), ("next-25", 25)] {
        if count(Pick::NextUnread(n)) == n {
            let label = if n == 1 { format!("Next {left}") } else { format!("Next {n} {left}") };
            choices = choices.child(choice(key, label, Pick::NextUnread(n)));
        }
    }
    let choices = choices
        .child(choice("all-unread", format!("All {left}"), Pick::Unread))
        .child(choice("everything", "Everything".into(), Pick::Everything));
    let numbers = row()
        .w_full()
        .gap(8.0)
        .items_center()
        .child(
            field(
                k,
                "picker-numbers",
                &picker.numbers,
                form.numbers,
                &icons::SELECT,
                |s| match &mut s.picker {
                    Some(picker) => &mut picker.numbers,
                    // The field goes away with the picker, so this is never typed into.
                    None => &mut s.query,
                },
                move |s, _| take(s, Pick::Numbers),
            )
            .grow(1.0),
        )
        .child(
            rune_kit::Button::new(format!("Download ({typed})"))
                .variant(ButtonVariant::Contrast)
                .disabled(typed == 0)
                .on_press(move |s: &mut State| take(s, Pick::Numbers))
                .build(k)
                .key("picker-go"),
        );
    let body = col().w_full().px(16.0).pb(16.0).gap(14.0).children(form.extra).child(choices).child(numbers);
    Dialog::new("picker", form.title)
        .open(true)
        .fit()
        .description(form.description)
        .on_close(|s: &mut State| s.picker = None)
        .child(body)
        .build(k, layer);
}

fn take(s: &mut State, id: i64, pick: Pick) {
    let chapters = s.picked(id, pick);
    if !chapters.is_empty() {
        s.picker = None;
        s.download(id, chapters, false);
    }
}

/// The dialog to customize a series' display name, cover image, visual effect, and visibility.
pub fn customizing(s: &State, k: &Kit, c: &Customizing, layer: &mut Vec<El>) {
    let Some(r) = s.record(c.series) else { return };
    let id = r.manga.id;
    let typed = c.title.text.trim();
    let preview_title = if typed.is_empty() { r.manga.title.as_str() } else { typed };
    let preview_cover = cover_styled(
        s,
        r.custom_cover.then_some(id),
        &r.manga.source,
        &r.manga.cover,
        preview_title,
        r.cover_effect,
        132.0,
        191.0,
    );
    let preview = col()
        .w(132.0)
        .gap(8.0)
        .child(preview_cover)
        .child(words(preview_title.to_string(), 13.0, 560.0, k.c.text_base).max_lines(2).w_full())
        .child(quiet(k, r.cover_effect.label()));

    let name_input = TextInput::new(&c.title)
        .large()
        .width(None)
        .label("Display name")
        .placeholder(&r.manga.title)
        .on_edit(|s: &mut State| match &mut s.customizing {
            Some(c) => &mut c.title,
            None => &mut s.library_query,
        })
        .on_submit(|s: &mut State, _: &mut Tx| s.save_custom_title())
        .build(k)
        .key("custom-title");

    let mut cover_actions = row().gap(8.0).items_center().child(
        button("Choose image", &icons::PENCIL)
            .on_press_tx(move |_: &mut State, tx: &mut Tx| {
                let options = FileDialogOptions { title: "Choose a cover image".into(), ..Default::default() }
                    .filter("Images", &["png", "jpg", "jpeg", "webp", "gif", "bmp"]);
                tx.open_file(options, move |s: &mut State, answer: FileDialogResult, _: &mut Tx| {
                    if let Some(path) = s.chosen_path(answer) {
                        s.set_custom_cover(id, path);
                    }
                });
            })
            .build(k)
            .key("custom-cover-pick"),
    );
    if r.custom_cover {
        cover_actions = cover_actions.child(
            rune_kit::Button::new("Reset cover")
                .variant(ButtonVariant::Ghost)
                .on_press(move |s: &mut State| s.reset_custom_cover(id))
                .build(k)
                .key("custom-cover-reset"),
        );
    }

    let effects: Vec<El> = CoverEffect::ALL
        .into_iter()
        .map(|effect| {
            chip(k, format!("effect-{effect:?}"), effect.label().to_string(), r.cover_effect == effect)
                .on_press(move |s: &mut State| s.set_cover_effect(id, effect))
        })
        .collect();

    let hide_home = r.hide_from_home;
    let hide_library = r.hide_from_library;
    let visibility = col()
        .w_full()
        .gap(10.0)
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(12.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(words("Hide from Home", 13.0, 540.0, k.c.text_base))
                        .child(quiet(k, "Won't appear on the Home screen while keeping history.")),
                )
                .child(
                    Switch::new(hide_home)
                        .standard()
                        .label("Hide from Home")
                        .hide_label()
                        .on_toggle(move |s: &mut State| s.set_hide_from_home(id, !hide_home))
                        .build(k)
                        .key("custom-hide-home"),
                ),
        )
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(12.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(words("Hide from Library", 13.0, 540.0, k.c.text_base))
                        .child(quiet(k, "Hidden from normal shelves; reachable via the Hidden filter.")),
                )
                .child(
                    Switch::new(hide_library)
                        .standard()
                        .label("Hide from Library")
                        .hide_label()
                        .on_toggle(move |s: &mut State| s.set_hide_from_library(id, !hide_library))
                        .build(k)
                        .key("custom-hide-library"),
                ),
        );

    let controls = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(14.0)
        .child(
            col()
                .w_full()
                .gap(6.0)
                .child(words("Display name", 13.0, 560.0, k.c.text_base))
                .child(name_input),
        )
        .child(
            col()
                .w_full()
                .gap(6.0)
                .child(words("Cover image", 13.0, 560.0, k.c.text_base))
                .child(cover_actions),
        )
        .child(
            col()
                .w_full()
                .gap(6.0)
                .child(words("Cover effect", 13.0, 560.0, k.c.text_base))
                .child(quiet(k, "Shown on Home, Library, and History for this series."))
                .child(row().w_full().flex_wrap().gaps(6.0, 6.0).children(effects)),
        )
        .child(visibility);

    let mut footer = row().w_full().gap(8.0).items_center();
    if r.is_customized() || !typed.is_empty() {
        footer = footer.child(
            rune_kit::Button::new("Reset all")
                .variant(ButtonVariant::Ghost)
                .on_press(move |s: &mut State| s.reset_customization(id))
                .build(k)
                .key("customize-reset"),
        );
    }
    footer = footer.child(el().grow(1.0)).child(
        primary("Done")
            .on_press(State::close_customize)
            .build(k)
            .key("customize-done"),
    );

    Dialog::new("customize-series", "Customize appearance")
        .open(true)
        .width(560.0)
        .on_close(State::close_customize)
        .child(
            col()
                .w_full()
                .px(16.0)
                .pb(16.0)
                .gap(18.0)
                .child(row().w_full().gap(20.0).items_start().child(preview).child(controls))
                .child(footer),
        )
        .build(k, layer);
}
