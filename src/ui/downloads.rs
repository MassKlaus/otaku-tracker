//! What is on its way, and what is on the disk.

use std::collections::HashMap;
use std::rc::Rc;

use rune::{El, GrowthSpec, col, el, row};
use rune_kit::{Kit, ProgressCircle};

use super::{
    EDGE, button, cover, empty, facts, header, icon_button, icons, quiet, scroll, section, size_label, words,
};
use crate::app::{Act, State};
use crate::cache::CachedChapter;
use crate::download::{DownloadJob, JobStatus, Order};
use crate::library::count;

/// One row of the screen, by what it is about.
enum Line {
    Queue,
    Job(u64),
    Stored,
    Series(i64),
    Chapter(String),
}

/// The downloaded chapters of each series, in reading order, by title.
pub fn stored(s: &State) -> Vec<(i64, Vec<&CachedChapter>)> {
    let mut by_series: HashMap<i64, Vec<&CachedChapter>> = HashMap::new();
    for chapter in &s.cache.downloaded {
        by_series.entry(chapter.series_id).or_default().push(chapter);
    }
    let mut list: Vec<_> = by_series.into_iter().collect();
    for (_, chapters) in &mut list {
        let number = |c: &CachedChapter| c.chapter.as_ref().map_or(0.0, |c| c.real_number());
        chapters.sort_by(|a, b| number(a).total_cmp(&number(b)).then_with(|| a.label.cmp(&b.label)));
    }
    list.sort_by_cached_key(|(id, chapters)| (chapters[0].series.to_lowercase(), *id));
    list
}

pub fn view(s: &State, k: &Kit) -> El {
    let stored = stored(s);
    let chapters = s.cache.downloaded.len();
    let about = if chapters == 0 {
        String::new()
    } else {
        format!("{} · {}", count(chapters, "chapter"), size_label(s.cache.stats.downloads))
    };
    let page = col().w_full().h_full().child(header(s, k, "Downloads", about, row()));
    if s.queue.jobs.is_empty() && stored.is_empty() {
        return page.child(empty(
            k,
            &icons::DOWNLOAD,
            "Nothing downloaded",
            "Open a series and press Download to keep chapters on this computer and read them \
             without a connection.",
            None,
        ));
    }
    let mut lines = Vec::new();
    if !s.queue.jobs.is_empty() {
        lines.push(Line::Queue);
        lines.extend(s.queue.jobs.iter().map(|j| Line::Job(j.id)));
    }
    if !stored.is_empty() {
        lines.push(Line::Stored);
        for (id, chapters) in &stored {
            lines.push(Line::Series(*id));
            if s.unfolded.contains(id) {
                lines.extend(chapters.iter().map(|c| Line::Chapter(c.url.clone())));
            }
        }
    }
    let lines = Rc::new(lines);
    let (keys, kit) = (Rc::clone(&lines), k.clone());
    let list = col().key("download-rows").w_full().px(EDGE - 10.0).pb(30.0).growth(GrowthSpec::default()).virtual_rows(
        lines.len(),
        60.0,
        move |_: &State, i| match &keys[i] {
            Line::Queue => "queue".into(),
            Line::Job(id) => format!("job-{id}").into(),
            Line::Stored => "stored".into(),
            Line::Series(id) => format!("stored-{id}").into(),
            Line::Chapter(key) => format!("kept-{key}").into(),
        },
        move |s: &State, i| match &lines[i] {
            Line::Queue => queue_heading(s, &kit),
            Line::Job(id) => s.queue.jobs.iter().find(|j| j.id == *id).map_or_else(el, |j| job(s, &kit, j)),
            Line::Stored => el().px(10.0).pt(20.0).pb(8.0).child(section(&kit, "On this computer")),
            Line::Series(id) => series(s, &kit, *id),
            Line::Chapter(key) => chapter(s, &kit, key),
        },
    );
    page.child(scroll(k, "downloads", list))
}

fn queue_heading(s: &State, k: &Kit) -> El {
    let q = &s.queue;
    let mut parts = Vec::new();
    for (n, what) in [
        (q.active, "downloading"),
        (q.queued, "waiting"),
        (q.held, "paused"),
        (q.failed, "failed"),
        (q.completed, "done"),
    ] {
        if n > 0 {
            parts.push(format!("{n} {what}"));
        }
    }
    let act = |label: &str, icon, key: &'static str, order: Order| {
        button(label, icon).on_press(move |s: &mut State| s.order(order)).build(k).key(key)
    };
    let mut actions = row().gap(8.0);
    if q.is_busy() && !q.paused {
        actions = actions.child(act("Pause all", &icons::PAUSE, "pause-all", Order::PauseAll));
    } else if q.paused && q.queued + q.held > 0 || q.held > 0 {
        actions = actions.child(act("Resume all", &icons::PLAY, "resume-all", Order::ResumeAll));
    }
    if q.failed > 0 {
        actions = actions.child(act("Retry failed", &icons::RELOAD, "retry-failed", Order::RetryFailed));
    }
    if q.active + q.queued + q.held + q.failed > 0 {
        actions = actions.child(act("Cancel all", &icons::CLOSE, "cancel-all", Order::CancelAll));
    }
    if q.completed > 0 {
        actions = actions.child(act("Clear done", &icons::CHECK, "clear-done", Order::ClearCompleted));
    }
    row()
        .w_full()
        .items_center()
        .justify_between()
        .px(10.0)
        .pb(10.0)
        .child(col().gap(2.0).child(section(k, "Queue")).child(quiet(k, parts.join(" · "))))
        .child(actions)
}

fn job(s: &State, k: &Kit, j: &DownloadJob) -> El {
    let id = j.id;
    let of = |done: usize, total: usize| format!("{done} of {total} pages");
    let (state, ink) = match &j.status {
        JobStatus::Queued if s.queue.paused => ("Paused".to_string(), k.c.text_muted),
        JobStatus::Queued => ("Waiting".to_string(), k.c.text_muted),
        JobStatus::Listing => ("Looking up its pages".to_string(), k.c.text_muted),
        JobStatus::Downloading { done, total } => (of(*done, *total), k.c.text_muted),
        JobStatus::Paused { total: 0, .. } => ("Paused".to_string(), k.c.text_muted),
        JobStatus::Paused { done, total } => (format!("Paused at {}", of(*done, *total)), k.c.text_muted),
        JobStatus::Completed { pages } => (count(*pages, "page"), k.c.text_muted),
        JobStatus::Failed { error, .. } => (error.clone(), k.c.danger.fg),
    };
    let share = match j.status.progress() {
        Some((done, total)) if total > 0 => done as f32 / total as f32,
        _ => 0.0,
    };
    let sign = match &j.status {
        JobStatus::Completed { .. } => rune::icon(&icons::CHECK, 18.0).color(k.c.success.icon),
        JobStatus::Failed { .. } => rune::icon(&icons::WARNING, 18.0).color(k.c.danger.icon),
        JobStatus::Listing => rune_kit::Spinner::new().size(18.0).build(k),
        _ => ProgressCircle::new(share).size(18.0).label(j.label.clone()).build(k),
    };
    let act = |icon, label: &'static str, key: &'static str, order: Order| {
        icon_button(icon, label).on_press(move |s: &mut State| s.order(order)).build(k).key(key)
    };
    let mut actions = row().gap(2.0);
    match &j.status {
        JobStatus::Completed { .. } => {
            let key = j.wanted.key.clone();
            actions = actions.child(
                button("Read", &icons::PLAY)
                    .on_press(move |s: &mut State| s.read_download(&key))
                    .build(k)
                    .key("read"),
            );
        }
        JobStatus::Failed { .. } => {
            actions = actions.child(act(&icons::RELOAD, "Try again", "retry", Order::Retry(id)));
        }
        JobStatus::Paused { .. } => {
            actions = actions.child(act(&icons::PLAY, "Resume", "resume", Order::Resume(id)));
        }
        JobStatus::Queued => {
            actions = actions
                .child(act(&icons::TOP, "Download next", "first", Order::First(id)))
                .child(act(&icons::PAUSE, "Pause", "pause", Order::Pause(id)));
        }
        _ => actions = actions.child(act(&icons::PAUSE, "Pause", "pause", Order::Pause(id))),
    }
    let remove = if j.status.is_unfinished() { "Cancel" } else { "Remove from the list" };
    row()
        .w_full()
        .items_center()
        .gap(14.0)
        .px(10.0)
        .py(8.0)
        .radius(10.0)
        .hover(k.c.hover)
        .child(el().size(22.0, 22.0).center().child(sign))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(words(j.label.clone(), 13.5, 560.0, k.c.text_base).truncate())
                .child(quiet(k, j.wanted.series.clone()).truncate()),
        )
        .child(words(state, 12.5, 450.0, ink).truncate().max_w(360.0))
        .child(actions.child(act(&icons::CLOSE, remove, "cancel", Order::Cancel(id))))
}

fn series(s: &State, k: &Kit, id: i64) -> El {
    let chapters: Vec<&CachedChapter> = s.cache.downloaded.iter().filter(|c| c.series_id == id).collect();
    let Some(first) = chapters.first() else { return el() };
    let bytes: u64 = chapters.iter().filter_map(|c| s.cache.sizes.get(&c.url)).sum();
    let open = s.unfolded.contains(&id);
    let keys: Vec<String> = chapters.iter().map(|c| c.url.clone()).collect();
    let title = first.series.clone();
    let url = s.record(id).map_or("", |r| r.manga.cover.as_str());
    let about = facts([&count(chapters.len(), "chapter"), &size_label(bytes), &s.source_title(&first.source)]);
    let ask_title = format!("Delete {} of {title}?", count(keys.len(), "chapter"));
    let mut line = row()
        .w_full()
        .items_center()
        .gap(14.0)
        .px(10.0)
        .py(8.0)
        .radius(10.0)
        .hover(k.c.hover)
        .role("button")
        .label(format!("Chapters of {title}"))
        .expanded(open)
        .focusable(true)
        .on_press(move |s: &mut State| {
            if !s.unfolded.remove(&id) {
                s.unfolded.insert(id);
            }
        })
        .child(cover(s, &first.source, url, &title, 40.0, 58.0))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(3.0)
                .child(words(title, 14.0, 580.0, k.c.text_base).truncate())
                .child(quiet(k, about)),
        );
    if s.record(id).is_some() {
        line = line.child(
            button("Open series", &icons::LIBRARY)
                .on_press(move |s: &mut State| s.open_series(id))
                .build(k)
                .key("open"),
        );
    }
    line.child(
        icon_button(&icons::TRASH, "Delete all of these")
            .on_press(move |s: &mut State| {
                let body = "The files are removed from this computer. You can download them again \
                            while the site still has them.";
                s.ask(ask_title.clone(), body, "Delete", Act::DeleteDownloads(keys.clone()));
            })
            .build(k)
            .key("delete-all"),
    )
    .child(rune::icon(if open { &icons::MINUS } else { &icons::PLUS }, 14.0).color(k.c.icon_muted))
}

fn chapter(s: &State, k: &Kit, key: &str) -> El {
    let Some(c) = s.cache.downloaded.iter().find(|c| c.url == key) else { return el() };
    let read = c.chapter.as_ref().zip(s.record(c.series_id)).is_some_and(|(c, r)| r.is_read(c.id));
    let size = s.cache.sizes.get(key).copied().unwrap_or_default();
    let (open, drop) = (key.to_string(), key.to_string());
    row()
        .w_full()
        .items_center()
        .gap(12.0)
        .pl(64.0)
        .pr(10.0)
        .py(7.0)
        .radius(8.0)
        .hover(k.c.hover)
        .role("button")
        .label(format!("Read {}", c.label))
        .focusable(true)
        .on_press(move |s: &mut State| s.read_download(&open))
        .child(
            words(c.label.clone(), 13.0, 500.0, if read { k.c.text_faint } else { k.c.text_base })
                .truncate()
                .grow(1.0),
        )
        .child(quiet(k, facts([if read { "read" } else { "" }, &count(c.pages.len(), "page"), &size_label(size)])))
        .child(
            icon_button(&icons::TRASH, "Delete")
                .on_press(move |s: &mut State| s.delete_downloads(vec![drop.clone()]))
                .build(k)
                .key("delete"),
        )
}
