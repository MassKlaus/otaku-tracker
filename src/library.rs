//! What a person does with series: open them, keep them, mark chapters, download chapters, and
//! hear about new ones.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use rune::TextEdit;

use crate::app::{Screen, State};
use crate::bridge::Trouble;
use crate::cache::{self, ChapterDiskState, now_ms};
use crate::download::JobStatus;
use crate::model::{Chapter, Manga};
use crate::picture;
use crate::settings::LibrarySort;
use crate::store::{self, CoverEffect, Record, Shelf};

const HOUR_MS: u64 = 60 * 60 * 1000;

/// Editing a series' custom name, cover, effect, and visibility.
pub struct Customizing {
    pub series: i64,
    pub title: TextEdit,
}

/// Choosing which chapters of a series to download, by a rule or by their numbers.
pub struct Picker {
    pub series: i64,
    pub numbers: TextEdit,
}

/// Which chapters a button in the picker stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    NextUnread(usize),
    Unread,
    Everything,
    Numbers,
}

/// Chapters ticked in the list, to do something with all of them.
pub struct Selection {
    pub series: i64,
    pub chapters: HashSet<i64>,
    /// The chapter ticked last, where "up to here" starts.
    pub last: Option<i64>,
}

impl State {
    /// Opens a series' page, and reads its chapters if they aren't known or are old.
    pub fn open_series(&mut self, id: i64) {
        if self.record(id).is_none() {
            return;
        }
        self.go(Screen::Series(id));
        let stale = self.record(id).is_some_and(|r| now_ms().saturating_sub(r.fetched) > HOUR_MS);
        if stale {
            self.load_series(id);
        }
    }

    /// Reads a series from its site again.
    pub fn load_series(&mut self, id: i64) {
        let Some(manga) = self.records.get(&id).map(|r| r.manga.seed()) else { return };
        if !self.loading.insert(id) {
            return;
        }
        self.troubles.remove(&id);
        self.task(move |b| b.details(&manga), move |s, answer| s.series_loaded(id, answer));
    }

    pub fn series_loaded(&mut self, id: i64, answer: Result<Manga, Trouble>) {
        self.loading.remove(&id);
        let Some(record) = self.records.get_mut(&id) else { return };
        match answer {
            Ok(manga) => {
                let source = manga.source.clone();
                record.absorb(manga, now_ms());
                record.catch_up();
                if record.branch.is_none() {
                    record.branch = record.manga.branch_in(&self.settings.languages);
                }
                self.note_health(&source, None);
                self.save_record(id);
            }
            Err(e) => {
                let source = record.manga.source.clone();
                self.note_health(&source, Some(&e));
                self.troubles.insert(id, e);
            }
        }
        if let Some(record) = self.records.get_mut(&id) {
            record.found_genres.take_if(|found| found.is_empty());
        }
        self.find_genres(id);
    }

    pub fn set_shelf(&mut self, id: i64, shelf: Option<Shelf>) {
        let Some(record) = self.records.get_mut(&id) else { return };
        let title = record.display_title().to_string();
        let was = record.in_library;
        match shelf {
            Some(shelf) => {
                record.shelf = shelf;
                if !was {
                    record.in_library = true;
                    record.added = now_ms();
                }
            }
            None => record.in_library = false,
        }
        self.menu = None;
        self.save_record(id);
        match (was, shelf) {
            (false, Some(_)) => self.say(format!("Added {title} to your library")),
            (true, None) => self.say(format!("Removed {title} from your library")),
            _ => {}
        }
    }

    /// Adds a series to the library, or takes it out. It comes back to the shelf it was on.
    pub fn toggle_library(&mut self, id: i64) {
        let Some(record) = self.record(id) else { return };
        let to = (!record.in_library).then_some(record.shelf);
        self.set_shelf(id, to);
    }

    pub fn set_branch(&mut self, id: i64, branch: String) {
        if let Some(record) = self.records.get_mut(&id) {
            record.branch = Some(branch);
            self.selection = None;
            self.save_record(id);
        }
    }

    pub fn mark(&mut self, id: i64, chapters: &[i64], read: bool) {
        let Some(record) = self.records.get_mut(&id) else { return };
        for chapter in chapters {
            if read {
                record.read.insert(*chapter);
            } else {
                record.read.remove(chapter);
                // An unread chapter is not where to go on from.
                if record.last.as_ref().is_some_and(|p| p.chapter == *chapter) {
                    record.last = None;
                }
            }
        }
        self.save_record(id);
    }

    /// Marks a chapter and every one before it as read.
    pub fn mark_up_to(&mut self, id: i64, chapter: i64) {
        let Some(record) = self.records.get(&id) else { return };
        let chapters: Vec<i64> = record.chapters().iter().map(|c| c.id).collect();
        let Some(at) = chapters.iter().position(|c| *c == chapter) else { return };
        self.mark(id, &chapters[..=at], true);
    }

    /// Forgets when and where a series was read, but not which chapters were.
    pub fn forget_place(&mut self, id: i64) {
        if let Some(record) = self.records.get_mut(&id) {
            record.last = None;
            if !record.in_library && !record.downloads {
                record.read.clear();
            }
            self.save_record(id);
        }
    }

    // --- per-series customization --------------------------------------------------------------

    pub fn open_customize(&mut self, id: i64) {
        let Some(current) = self.record(id).map(|r| r.custom_title.clone().unwrap_or_default()) else { return };
        self.menu = None;
        self.customizing = Some(Customizing { series: id, title: TextEdit::new(&current) });
    }

    /// Saves the custom display name typed in the customize dialog.
    pub fn save_custom_title(&mut self) {
        let Some(customizing) = &self.customizing else { return };
        let id = customizing.series;
        let typed = customizing.title.text.trim().to_string();
        let Some(record) = self.records.get_mut(&id) else { return };
        record.custom_title = if typed.is_empty() || typed == record.manga.title {
            None
        } else {
            Some(typed)
        };
        self.save_record(id);
    }

    /// Closes the customize dialog, applying any pending title edit first.
    pub fn close_customize(&mut self) {
        self.save_custom_title();
        self.customizing = None;
    }

    /// Sets a local image file as the custom cover for a series.
    pub fn set_custom_cover(&mut self, id: i64, path: PathBuf) {
        if self.record(id).is_none() {
            return;
        }
        let apply = move |s: &mut State, answer: Result<Vec<u8>, String>| match answer {
            Ok(encoded) => {
                cache::write_atomic(&store::custom_cover_path(id), &encoded);
                if let Some(record) = s.records.get_mut(&id) {
                    record.custom_cover = true;
                }
                s.images.invalidate_custom_cover(id);
                s.save_record(id);
                s.say("Cover updated");
            }
            Err(why) => s.say(format!("Couldn't use that image: {why}")),
        };
        let work = move || {
            let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
            picture::encode_cover(&bytes, 680)
        };
        if self.handle.is_none() {
            apply(self, work());
            return;
        }
        self.task(move |_| work(), apply);
    }

    /// Restores the site's original cover for a series.
    pub fn reset_custom_cover(&mut self, id: i64) {
        let Some(record) = self.records.get_mut(&id) else { return };
        record.custom_cover = false;
        self.images.invalidate_custom_cover(id);
        self.save_record(id);
        let path = store::custom_cover_path(id);
        if self.handle.is_none() {
            let _ = std::fs::remove_file(path);
        } else {
            self.task(move |_| drop(std::fs::remove_file(path)), |_, ()| {});
        }
        self.say("Original cover restored");
    }

    pub fn set_cover_effect(&mut self, id: i64, effect: CoverEffect) {
        let Some(record) = self.records.get_mut(&id) else { return };
        record.cover_effect = effect;
        self.save_record(id);
    }

    pub fn set_hide_from_home(&mut self, id: i64, hide: bool) {
        let Some(record) = self.records.get_mut(&id) else { return };
        record.hide_from_home = hide;
        self.save_record(id);
    }

    pub fn set_hide_from_library(&mut self, id: i64, hide: bool) {
        let Some(record) = self.records.get_mut(&id) else { return };
        record.hide_from_library = hide;
        self.save_record(id);
        if !hide && self.show_hidden && !self.records.values().any(|r| r.in_library && r.hide_from_library) {
            self.show_hidden = false;
        }
    }

    /// Resets custom title, custom cover, cover effect, and visibility toggles for a series.
    pub fn reset_customization(&mut self, id: i64) {
        let Some(record) = self.records.get_mut(&id) else { return };
        let had_cover = record.custom_cover;
        record.custom_title = None;
        record.custom_cover = false;
        record.cover_effect = CoverEffect::Normal;
        record.hide_from_home = false;
        record.hide_from_library = false;
        if let Some(c) = &mut self.customizing {
            if c.series == id {
                c.title = TextEdit::new("");
            }
        }
        if had_cover {
            self.images.invalidate_custom_cover(id);
            let path = store::custom_cover_path(id);
            if self.handle.is_none() {
                let _ = std::fs::remove_file(path);
            } else {
                self.task(move |_| drop(std::fs::remove_file(path)), |_, ()| {});
            }
        }
        self.save_record(id);
        if self.show_hidden && !self.records.values().any(|r| r.in_library && r.hide_from_library) {
            self.show_hidden = false;
        }
        self.say("Appearance reset to default");
    }

    // --- lists ---------------------------------------------------------------------------------

    /// The library as the library screen shows it.
    pub fn shelf_view(&self) -> Vec<&Record> {
        let words = self.library_query.text.trim().to_lowercase();
        let matches = |r: &&Record| {
            words.is_empty()
                || r.display_title().to_lowercase().contains(&words)
                || r.manga.title.to_lowercase().contains(&words)
                || r.manga.alt_titles.iter().any(|t| t.to_lowercase().contains(&words))
        };
        let mut list: Vec<&Record> = self
            .records
            .values()
            .filter(|r| {
                if !r.in_library {
                    return false;
                }
                if self.show_hidden {
                    r.hide_from_library
                } else {
                    !r.hide_from_library && self.shelf.is_none_or(|shelf| r.shelf == shelf)
                }
            })
            .filter(matches)
            .collect();
        list.sort_by_cached_key(|r| r.display_title().to_lowercase());
        match self.settings.sort {
            LibrarySort::Title => {}
            LibrarySort::LastRead => list.sort_by_cached_key(|r| {
                std::cmp::Reverse(r.last.as_ref().map_or(0, |p| p.at).max(r.added))
            }),
            LibrarySort::Updated => list.sort_by_cached_key(|r| std::cmp::Reverse(r.latest())),
            LibrarySort::Unread => list.sort_by_cached_key(|r| std::cmp::Reverse(r.unread())),
            LibrarySort::Added => list.sort_by_key(|r| std::cmp::Reverse(r.added)),
        }
        list
    }

    /// What was read, latest first.
    pub fn history(&self) -> Vec<&Record> {
        let mut list: Vec<&Record> = self.records.values().filter(|r| r.last.is_some()).collect();
        list.sort_by_key(|r| (std::cmp::Reverse(r.last.as_ref().map_or(0, |p| p.at)), r.manga.id));
        list
    }

    /// Series in the library with new chapters that are still to be read.
    pub fn with_new(&self) -> Vec<&Record> {
        let mut list: Vec<&Record> =
            self.records.values().filter(|r| r.in_library && r.news() > 0).collect();
        list.sort_by_cached_key(|r| {
            let newest = r.manga.chapters.iter().filter(|c| r.fresh.contains(&c.id)).map(|c| c.date).max();
            (std::cmp::Reverse(newest), r.manga.title.clone())
        });
        list
    }

    // --- new chapters --------------------------------------------------------------------------

    /// Looks for new chapters if that wasn't done in the last few hours.
    pub fn check_if_due(&mut self) {
        let due = now_ms().saturating_sub(self.settings.checked_at) > 6 * HOUR_MS;
        if self.settings.check_updates && due {
            self.check_for_new(false, false);
        }
    }

    /// Looks for new chapters in the library and, `with_history`, in everything else that was read.
    pub fn check_for_new(&mut self, asked: bool, with_history: bool) {
        if self.checking.is_some() {
            return;
        }
        let series: Vec<Manga> = self
            .records
            .values()
            .filter(|r| match r.in_library {
                true => !matches!(r.shelf, Shelf::Finished | Shelf::Dropped),
                false => with_history && r.last.is_some(),
            })
            .map(|r| r.manga.seed())
            .collect();
        if series.is_empty() {
            if asked {
                self.say(if with_history {
                    "Read something first to hear about its new chapters"
                } else {
                    "Add series to your library to hear about new chapters"
                });
            }
            return;
        }
        if self.handle.is_none() {
            return;
        }
        // What is new since an earlier check is not told again.
        let before: Vec<_> =
            series.iter().filter_map(|m| Some((m.id, self.record(m.id)?.fresh.clone()))).collect();
        self.checking = Some((0, series.len()));
        self.settings.checked_at = now_ms();
        self.save_settings();
        self.read_all_series(series, |s| &mut s.checking, move |s| {
            s.checking = None;
            let (mut series, mut chapters) = (0, 0);
            for (id, before) in &before {
                let new = s.record(*id).map_or(0, |r| r.fresh.difference(before).count());
                series += usize::from(new > 0);
                chapters += new;
            }
            if chapters > 0 {
                s.say(format!("{} in {}", count(chapters, "new chapter"), count(series, "series")));
            } else if asked {
                s.say("No new chapters");
            }
        });
    }

    /// Reads many series from their sites, a few at a time, and counts them off.
    pub fn read_all_series(
        &mut self,
        series: Vec<Manga>,
        progress: fn(&mut State) -> &mut Option<(usize, usize)>,
        done: impl FnOnce(&mut State) + Send + 'static,
    ) {
        let Some(handle) = self.handle.clone() else { return };
        let bridge = self.bridge.clone();
        std::thread::spawn(move || {
            let next = AtomicUsize::new(0);
            std::thread::scope(|scope| {
                for _ in 0..4 {
                    scope.spawn(|| {
                        while let Some(manga) = series.get(next.fetch_add(1, Ordering::Relaxed)) {
                            let id = manga.id;
                            let answer = bridge.details(manga);
                            handle.update(move |s: &mut State, _| {
                                s.series_loaded(id, answer);
                                if let Some((done, _)) = progress(s) {
                                    *done += 1;
                                }
                            });
                        }
                    });
                }
            });
            handle.update(move |s: &mut State, _| done(s));
        });
    }

    // --- downloading ---------------------------------------------------------------------------

    pub fn download(&mut self, id: i64, chapters: Vec<Chapter>, overwrite: bool) {
        let Some(record) = self.records.get_mut(&id) else { return };
        if chapters.is_empty() {
            self.say("Nothing to download: those chapters are already here");
            return;
        }
        record.downloads = true;
        let manga = record.manga.seed();
        self.save_record(id);
        let added = self.downloads.enqueue(&manga, &chapters, overwrite);
        self.queue = self.downloads.snapshot();
        self.save_queue();
        self.say(if added > 0 {
            format!("Downloading {}", count(added, "chapter"))
        } else {
            "Those chapters are already here or on their way".to_string()
        });
    }

    /// The chapters a choice in the picker means, without those that are downloaded or queued.
    pub fn picked(&self, id: i64, pick: Pick) -> Vec<Chapter> {
        let Some(record) = self.records.get(&id) else { return Vec::new() };
        let chapters = record.chapters();
        let unread_from = chapters.len() - record.unread();
        let wanted: Vec<&Chapter> = match pick {
            Pick::Everything => chapters,
            Pick::Unread | Pick::NextUnread(_) => chapters[unread_from..].to_vec(),
            Pick::Numbers => {
                let text = self.picker.as_ref().map(|p| p.numbers.text.to_string()).unwrap_or_default();
                let ranges = parse_ranges(&text);
                let inside = |c: &&Chapter| {
                    ranges.iter().any(|(a, b)| (*a..=*b).contains(&c.real_number()))
                };
                chapters.into_iter().filter(inside).collect()
            }
        };
        let missing = wanted.into_iter().filter(|c| !self.is_here_or_coming(record, c));
        let limit = if let Pick::NextUnread(n) = pick { n } else { usize::MAX };
        missing.take(limit).cloned().collect()
    }

    fn is_here_or_coming(&self, record: &Record, chapter: &Chapter) -> bool {
        let key = cache::chapter_key(&record.manga.source, chapter);
        self.cache.states.get(&key) == Some(&ChapterDiskState::Downloaded)
            || self.queue.by_key.get(&key).is_some_and(|j| {
                j.is_active() || matches!(j, JobStatus::Queued | JobStatus::Paused { .. })
            })
    }

    pub fn delete_downloads(&mut self, keys: Vec<String>) {
        let n = keys.len();
        let held: Vec<u64> = self
            .queue
            .jobs
            .iter()
            .filter(|j| keys.contains(&j.wanted.key))
            .map(|j| j.id)
            .collect();
        for id in held {
            self.order(crate::download::Order::Cancel(id));
        }
        if self.handle.is_none() {
            keys.iter().for_each(|k| cache::forget_chapter(k));
            self.rescan_cache();
            return;
        }
        self.task(
            move |_| keys.iter().for_each(|k| cache::forget_chapter(k)),
            move |s, ()| {
                s.rescan_cache();
                s.say(format!("Deleted {}", count(n, "download")));
            },
        );
    }

    // --- ticking chapters ----------------------------------------------------------------------

    pub fn tick(&mut self, series: i64, chapter: i64, span: bool) {
        let order: Vec<i64> =
            self.records.get(&series).map(|r| r.chapters().iter().map(|c| c.id).collect()).unwrap_or_default();
        let ticked = self.selection.get_or_insert_with(|| Selection {
            series,
            chapters: HashSet::new(),
            last: None,
        });
        let from = ticked.last.and_then(|last| order.iter().position(|c| *c == last));
        let to = order.iter().position(|c| *c == chapter);
        if let (true, Some(from), Some(to)) = (span, from, to) {
            ticked.chapters.extend(&order[from.min(to)..=from.max(to)]);
        } else if !ticked.chapters.insert(chapter) {
            ticked.chapters.remove(&chapter);
        }
        ticked.last = Some(chapter);
    }

    /// The ticked chapters, in reading order.
    pub fn ticked(&self) -> Vec<Chapter> {
        let Some(selection) = &self.selection else { return Vec::new() };
        let Some(record) = self.records.get(&selection.series) else { return Vec::new() };
        record.chapters().into_iter().filter(|c| selection.chapters.contains(&c.id)).cloned().collect()
    }
}

/// `1 chapter`, `3 chapters`, `2 series`.
pub fn count(n: usize, what: &str) -> String {
    let plural = if n == 1 || what.ends_with('s') { "" } else { "s" };
    format!("{n} {what}{plural}")
}

/// The numbers in `1-20, 25, 30-`, as ranges.
pub fn parse_ranges(text: &str) -> Vec<(f64, f64)> {
    let number = |s: &str| s.trim().parse::<f64>().ok();
    text.replace(['\u{2013}', '\u{2014}'], "-")
        .split([',', ';'])
        .filter_map(|part| {
            let part = part.trim();
            if let Some((a, b)) = part.split_once('-') {
                let from = if a.trim().is_empty() { Some(f64::NEG_INFINITY) } else { number(a) }?;
                let to = if b.trim().is_empty() { Some(f64::INFINITY) } else { number(b) }?;
                return (part != "-").then_some((from.min(to), from.max(to)));
            }
            number(part).map(|n| (n, n))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shelf() -> State {
        let mut s = State::empty();
        for (id, title) in [(1, "Beta"), (2, "Alpha")] {
            let chapters = (1..=5)
                .map(|n| Chapter {
                    id: id * 100 + n,
                    number: n as f64,
                    url: format!("/{id}/{n}"),
                    ..Default::default()
                })
                .collect();
            let manga =
                Manga { id, title: title.into(), source: "X".into(), chapters, ..Default::default() };
            s.remember(manga);
            s.set_shelf(id, Some(Shelf::Reading));
        }
        s
    }

    #[test]
    fn numbers_are_typed_as_people_write_them() {
        assert_eq!(parse_ranges("1-3, 7"), [(1.0, 3.0), (7.0, 7.0)]);
        assert_eq!(parse_ranges("30 -"), [(30.0, f64::INFINITY)]);
        assert_eq!(parse_ranges("9-2"), [(2.0, 9.0)]);
        assert!(parse_ranges("abc, -, ").is_empty());
    }

    #[test]
    fn the_picker_leaves_out_what_is_read_or_queued() {
        let _dir = crate::testing::data_dir();
        let mut s = shelf();
        s.mark_up_to(1, 102);
        let ids = |chapters: Vec<Chapter>| chapters.iter().map(|c| c.id).collect::<Vec<_>>();
        assert_eq!(ids(s.picked(1, Pick::NextUnread(2))), [103, 104]);
        let next = s.picked(1, Pick::NextUnread(2));
        s.download(1, next, false);
        assert_eq!(ids(s.picked(1, Pick::Unread)), [105]);
        assert_eq!(ids(s.picked(1, Pick::Everything)), [101, 102, 105]);
        s.picker = Some(Picker { series: 1, numbers: TextEdit::new("1-2") });
        assert_eq!(ids(s.picked(1, Pick::Numbers)), [101, 102]);
    }

    #[test]
    fn the_library_filters_and_sorts() {
        let mut s = shelf();
        s.settings.sort = LibrarySort::Title;
        let titles = |s: &State| s.shelf_view().iter().map(|r| r.manga.title.clone()).collect::<Vec<_>>();
        assert_eq!(titles(&s), ["Alpha", "Beta"]);
        s.mark_up_to(2, 204);
        s.settings.sort = LibrarySort::Unread;
        assert_eq!(titles(&s), ["Beta", "Alpha"]);
        s.settings.sort = LibrarySort::Updated;
        s.records.get_mut(&1).unwrap().updated = 9;
        s.records.get_mut(&2).unwrap().updated = 5;
        let dated = s.records.values().any(|r| r.manga.chapters.iter().any(|c| c.date > 0));
        assert!(!dated && titles(&s) == ["Beta", "Alpha"]);
        s.library_query = TextEdit::new("alp");
        assert_eq!(titles(&s), ["Alpha"]);
        s.library_query = TextEdit::new("");
        s.shelf = Some(Shelf::Finished);
        assert!(titles(&s).is_empty());
    }

    #[test]
    fn ticking_with_a_span_takes_everything_between() {
        let mut s = shelf();
        s.tick(1, 102, false);
        s.tick(1, 104, true);
        assert_eq!(s.ticked().iter().map(|c| c.id).collect::<Vec<_>>(), [102, 103, 104]);
        s.tick(1, 103, false);
        assert_eq!(s.ticked().len(), 2);
    }

    #[test]
    fn counts_read_as_english() {
        assert_eq!(count(1, "chapter"), "1 chapter");
        assert_eq!(count(2, "chapter"), "2 chapters");
        assert_eq!(count(2, "series"), "2 series");
    }
}
