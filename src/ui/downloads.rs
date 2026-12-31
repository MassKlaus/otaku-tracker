//! What is on its way, and what is on the disk.

use std::collections::HashMap;
use std::rc::Rc;

use rune::{Color, El, GrowthSpec, col, el, row};
use rune_kit::{Kit, ProgressCircle};

use super::{
    EDGE, button, cover, empty, facts, header, icon_button, icons, quiet, scroll, section, sides,
    size_label, words,
};
use crate::anime::is_seen;
use crate::app::{Act, State};
use crate::cache::CachedChapter;
use crate::download::{DownloadJob, JobStatus, Order};
use crate::episodes::{EpisodeJob, EpisodeStatus, StoredAnime, tally};
use crate::library::count;
use crate::miruro::AudioMode;
use crate::settings::Side;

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
    match s.settings.downloads {
        Side::Manga => manga(s, k),
        Side::Anime => anime(s, k),
    }
}

/// The top of the screen. `about` is never empty, so that nothing moves between the two sides.
fn top(s: &State, k: &Kit, about: String) -> El {
    col()
        .w_full()
        .child(header(s, k, "Downloads", about, row()))
        .child(sides(k, "downloads", s.settings.downloads, State::show_downloads))
}

fn manga(s: &State, k: &Kit) -> El {
    let stored = stored(s);
    let chapters = s.cache.downloaded.len();
    let about = if chapters == 0 {
        "No chapters on this computer".to_string()
    } else {
        format!("{} · {}", count(chapters, "chapter"), size_label(s.cache.stats.downloads))
    };
    let page = col().w_full().h_full().child(top(s, k, about));
    if s.queue.jobs.is_empty() && stored.is_empty() {
        return page.child(empty(
            k,
            &icons::DOWNLOAD,
            "No chapters downloaded",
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
            Line::Stored => stored_heading(&kit),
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
    queue_line(k, &parts, actions)
}

fn queue_line(k: &Kit, parts: &[String], actions: El) -> El {
    row()
        .w_full()
        .items_center()
        .justify_between()
        .px(10.0)
        .pb(10.0)
        .child(col().gap(2.0).child(section(k, "Queue")).child(quiet(k, parts.join(" · "))))
        .child(actions)
}

fn stored_heading(k: &Kit) -> El {
    el().px(10.0).pt(20.0).pb(8.0).child(section(k, "On this computer"))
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
    let actions = actions.child(act(&icons::CLOSE, remove, "cancel", Order::Cancel(id)));
    job_row(k, sign, &j.label, &j.wanted.series, (state, ink), actions)
}

/// One thing in the queue: how it stands, what it is and what it is of, and what can be done.
fn job_row(k: &Kit, sign: El, label: &str, of: &str, (state, ink): (String, Color), actions: El) -> El {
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
                .child(words(label.to_string(), 13.5, 560.0, k.c.text_base).truncate())
                .child(quiet(k, of.to_string()).truncate()),
        )
        .child(words(state, 12.5, 450.0, ink).truncate().max_w(360.0))
        .child(actions)
}

fn series(s: &State, k: &Kit, id: i64) -> El {
    let chapters: Vec<&CachedChapter> = s.cache.downloaded.iter().filter(|c| c.series_id == id).collect();
    let Some(first) = chapters.first() else { return el() };
    let bytes: u64 = chapters.iter().filter_map(|c| s.cache.sizes.get(&c.url)).sum();
    let open = s.unfolded.contains(&id);
    let keys: Vec<String> = chapters.iter().map(|c| c.url.clone()).collect();
    let title = s.record(id).map_or_else(|| first.series.clone(), |r| r.display_title().to_string());
    let about = facts([&count(chapters.len(), "chapter"), &size_label(bytes), &s.source_title(&first.source)]);
    let ask_title = format!("Delete {} of {title}?", count(keys.len(), "chapter"));
    let picture = match s.record(id) {
        Some(r) => super::record_cover(s, r, false, 40.0, 58.0),
        None => cover(s, &first.source, "", &title, 40.0, 58.0),
    };
    let page = s.record(id).is_some().then(|| {
        button("Open series", &icons::LIBRARY).on_press(move |s: &mut State| s.open_series(id)).build(k).key("open")
    });
    let toggle = move |s: &mut State| {
        if !s.unfolded.remove(&id) {
            s.unfolded.insert(id);
        }
    };
    let row = Fold { picture, label: format!("Chapters of {title}"), title, about, open, page };
    fold_row(k, row, toggle, move |s| {
        let body = "The files are removed from this computer. You can download them again \
                    while the site still has them.";
        s.ask(ask_title.clone(), body, "Delete", Act::DeleteDownloads(keys.clone()));
    })
}

/// A series or an anime with what is here of it.
struct Fold {
    picture: El,
    label: String,
    title: String,
    about: String,
    open: bool,
    /// The way to its page.
    page: Option<El>,
}

fn fold_row(
    k: &Kit,
    fold: Fold,
    toggle: impl Fn(&mut State) + 'static,
    delete: impl Fn(&mut State) + 'static,
) -> El {
    row()
        .w_full()
        .items_center()
        .gap(14.0)
        .px(10.0)
        .py(8.0)
        .radius(10.0)
        .hover(k.c.hover)
        .role("button")
        .label(fold.label)
        .expanded(fold.open)
        .focusable(true)
        .on_press(toggle)
        .child(fold.picture)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(3.0)
                .child(words(fold.title, 14.0, 580.0, k.c.text_base).truncate())
                .child(quiet(k, fold.about)),
        )
        .children(fold.page)
        .child(icon_button(&icons::TRASH, "Delete all of these").on_press(delete).build(k).key("delete-all"))
        .child(rune::icon(if fold.open { &icons::MINUS } else { &icons::PLUS }, 14.0).color(k.c.icon_muted))
}

fn chapter(s: &State, k: &Kit, key: &str) -> El {
    let Some(c) = s.cache.downloaded.iter().find(|c| c.url == key) else { return el() };
    let read = c.chapter.as_ref().zip(s.record(c.series_id)).is_some_and(|(c, r)| r.is_read(c.id));
    let size = s.cache.sizes.get(key).copied().unwrap_or_default();
    let (open, drop) = (key.to_string(), key.to_string());
    let about = facts([if read { "read" } else { "" }, &count(c.pages.len(), "page"), &size_label(size)]);
    kept_row(
        k,
        format!("Read {}", c.label),
        (c.label.clone(), read),
        about,
        move |s| s.read_download(&open),
        move |s| s.delete_downloads(vec![drop.clone()]),
    )
}

/// One chapter or episode that is here. It is faint once it was read or watched.
fn kept_row(
    k: &Kit,
    say: String,
    (label, done): (String, bool),
    about: String,
    open: impl Fn(&mut State) + 'static,
    delete: impl Fn(&mut State) + 'static,
) -> El {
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
        .label(say)
        .focusable(true)
        .on_press(open)
        .child(words(label, 13.0, 500.0, if done { k.c.text_faint } else { k.c.text_base }).truncate().grow(1.0))
        .child(quiet(k, about))
        .child(icon_button(&icons::TRASH, "Delete").on_press(delete).build(k).key("delete"))
}

// --- anime ---------------------------------------------------------------------------------------

/// One row of the anime side.
enum Part {
    Queue,
    Job(u64),
    Stored,
    Anime(i64),
    Episode(i64, String, AudioMode),
}

fn anime(s: &State, k: &Kit) -> El {
    let (jobs, stored) = (&s.anime.jobs, &s.anime.stored);
    let here: Vec<u64> = stored.iter().flat_map(|a| a.episodes.iter().map(|e| e.bytes)).collect();
    let about = if here.is_empty() {
        "No episodes on this computer".to_string()
    } else {
        format!("{} · {}", count(here.len(), "episode"), size_label(here.iter().sum()))
    };
    let page = col().w_full().h_full().child(top(s, k, about));
    if jobs.is_empty() && stored.is_empty() {
        return page.child(empty(
            k,
            &icons::DOWNLOAD,
            "No episodes downloaded",
            "Open an anime and press Download to keep episodes on this computer and watch them \
             without a connection.",
            None,
        ));
    }
    let mut parts = Vec::new();
    if !jobs.is_empty() {
        parts.push(Part::Queue);
        parts.extend(jobs.iter().map(|j| Part::Job(j.number)));
    }
    if !stored.is_empty() {
        parts.push(Part::Stored);
        for a in stored {
            let id = a.title.id;
            parts.push(Part::Anime(id));
            if s.anime.unfolded.contains(&id) {
                parts.extend(a.episodes.iter().map(|e| Part::Episode(id, e.episode.clone(), e.mode)));
            }
        }
    }
    let parts = Rc::new(parts);
    let (keys, kit) = (Rc::clone(&parts), k.clone());
    let list = col().key("episode-rows").w_full().px(EDGE - 10.0).pb(30.0).growth(GrowthSpec::default()).virtual_rows(
        parts.len(),
        60.0,
        move |_: &State, i| match &keys[i] {
            Part::Queue => "queue".into(),
            Part::Job(number) => format!("episode-job-{number}").into(),
            Part::Stored => "stored".into(),
            Part::Anime(id) => format!("stored-anime-{id}").into(),
            Part::Episode(id, episode, mode) => format!("kept-{id}-{episode}-{}", mode.label()).into(),
        },
        move |s: &State, i| match &parts[i] {
            Part::Queue => episode_heading(s, &kit),
            Part::Job(number) => {
                s.anime.jobs.iter().find(|j| j.number == *number).map_or_else(el, |j| episode_job(&kit, j))
            }
            Part::Stored => stored_heading(&kit),
            Part::Anime(id) => {
                s.anime.stored.iter().find(|a| a.title.id == *id).map_or_else(el, |a| stored_anime(s, &kit, a))
            }
            Part::Episode(id, episode, mode) => stored_episode(s, &kit, *id, episode, *mode),
        },
    );
    page.child(scroll(k, "episode-downloads", list))
}

fn episode_heading(s: &State, k: &Kit) -> El {
    let [fetching, waiting, failed, done] = tally(&s.anime.jobs);
    let named = [(fetching, "downloading"), (waiting, "waiting"), (failed, "failed"), (done, "done")];
    let parts: Vec<String> =
        named.into_iter().filter(|(n, _)| *n > 0).map(|(n, what)| format!("{n} {what}")).collect();
    let mut actions = row().gap(8.0);
    if failed > 0 {
        actions = actions.child(
            button("Retry failed", &icons::RELOAD)
                .on_press(|s: &mut State| s.retry_episodes(None))
                .build(k)
                .key("retry-failed"),
        );
    }
    if fetching + waiting + failed > 0 {
        actions = actions.child(
            button("Cancel all", &icons::CLOSE)
                .on_press(|s: &mut State| s.drop_episode_jobs(|j| j.status != EpisodeStatus::Done))
                .build(k)
                .key("cancel-all"),
        );
    }
    if done > 0 {
        actions = actions.child(
            button("Clear done", &icons::CHECK)
                .on_press(|s: &mut State| s.drop_episode_jobs(|j| j.status == EpisodeStatus::Done))
                .build(k)
                .key("clear-done"),
        );
    }
    queue_line(k, &parts, actions)
}

fn episode_job(k: &Kit, j: &EpisodeJob) -> El {
    let number = j.number;
    let state = match &j.status {
        EpisodeStatus::Waiting => ("Waiting".to_string(), k.c.text_muted),
        EpisodeStatus::Fetching { bytes: 0 } => ("Looking up its stream".to_string(), k.c.text_muted),
        EpisodeStatus::Fetching { bytes } => (format!("{} so far", size_label(*bytes)), k.c.text_muted),
        EpisodeStatus::Done => ("Downloaded".to_string(), k.c.text_muted),
        EpisodeStatus::Failed(e) => (e.clone(), k.c.danger.fg),
    };
    let sign = match &j.status {
        EpisodeStatus::Done => rune::icon(&icons::CHECK, 18.0).color(k.c.success.icon),
        EpisodeStatus::Failed(_) => rune::icon(&icons::WARNING, 18.0).color(k.c.danger.icon),
        EpisodeStatus::Fetching { .. } => rune_kit::Spinner::new().size(18.0).build(k),
        EpisodeStatus::Waiting => ProgressCircle::new(0.0).size(18.0).label("Waiting").build(k),
    };
    let first = match &j.status {
        EpisodeStatus::Done => {
            let (title, episode, mode) = (j.title.clone(), j.episode.clone(), j.mode);
            Some(
                button("Watch", &icons::PLAY)
                    .on_press(move |s: &mut State| s.play_episode_of(title.clone(), episode.clone(), mode))
                    .build(k)
                    .key("watch"),
            )
        }
        EpisodeStatus::Failed(_) => Some(
            icon_button(&icons::RELOAD, "Try again")
                .on_press(move |s: &mut State| s.retry_episodes(Some(number)))
                .build(k)
                .key("retry"),
        ),
        EpisodeStatus::Waiting => Some(
            icon_button(&icons::TOP, "Download next")
                .on_press(move |s: &mut State| s.episode_first(number))
                .build(k)
                .key("first"),
        ),
        EpisodeStatus::Fetching { .. } => None,
    };
    let cancel = icon_button(&icons::CLOSE, if j.is_coming() { "Cancel" } else { "Remove from the list" })
        .on_press(move |s: &mut State| s.drop_episode_job(number))
        .build(k)
        .key("cancel");
    let label = format!("Episode {} · {}", j.episode, j.mode.label());
    job_row(k, sign, &label, &j.title.title, state, row().gap(2.0).children(first).child(cancel))
}

fn stored_anime(s: &State, k: &Kit, a: &StoredAnime) -> El {
    let id = a.title.id;
    // The list knows more than what was written beside the files.
    let t = s.anime.title(id).unwrap_or(&a.title).clone();
    let about = facts([
        &count(a.episodes.len(), "episode"),
        &size_label(a.episodes.iter().map(|e| e.bytes).sum()),
        t.kind_label(),
    ]);
    let all: Vec<(String, AudioMode)> = a.episodes.iter().map(|e| (e.episode.clone(), e.mode)).collect();
    let ask_title = format!("Delete {} of {}?", count(all.len(), "episode"), t.title);
    let open_page = t.clone();
    let row = Fold {
        picture: cover(s, "", &t.cover, &t.title, 40.0, 58.0),
        label: format!("Episodes of {}", t.title),
        title: t.title,
        about,
        open: s.anime.unfolded.contains(&id),
        page: Some(
            button("Open anime", &icons::ANIME)
                .on_press(move |s: &mut State| s.open_title(open_page.clone()))
                .build(k)
                .key("open"),
        ),
    };
    let toggle = move |s: &mut State| {
        if !s.anime.unfolded.remove(&id) {
            s.anime.unfolded.insert(id);
        }
    };
    fold_row(k, row, toggle, move |s| {
        let body = "The files are removed from this computer. You can download them again \
                    while the site still has them.";
        s.ask(ask_title.clone(), body, "Delete", Act::DeleteEpisodes(id, all.clone()));
    })
}

fn stored_episode(s: &State, k: &Kit, id: i64, episode: &str, mode: AudioMode) -> El {
    let Some(a) = s.anime.stored.iter().find(|a| a.title.id == id) else { return el() };
    let Some(e) = a.episodes.iter().find(|e| e.episode == episode && e.mode == mode) else { return el() };
    let watched = is_seen(episode, s.anime.entry(id).map_or(0, |w| w.seen));
    let (title, play, drop) = (a.title.clone(), episode.to_string(), episode.to_string());
    kept_row(
        k,
        format!("Watch episode {episode}"),
        (format!("Episode {episode}"), watched),
        facts([if watched { "watched" } else { "" }, mode.label(), &size_label(e.bytes)]),
        move |s| s.play_episode_of(title.clone(), play.clone(), mode),
        move |s| s.delete_episodes(id, vec![(drop.clone(), mode)]),
    )
}
