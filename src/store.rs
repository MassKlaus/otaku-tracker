//! What the app remembers: the library with its reading progress, the settings, the anime list and
//! the download queue.
//!
//! Everything lives in `%LOCALAPPDATA%\otaku-tracker\data` (`~/.local/share/otaku-tracker/data`
//! elsewhere), one JSON file per series, written by one thread so that no frame waits for a disk.
//! The cache folder beside it can be deleted at any time without losing any of this, apart from
//! the downloaded chapters it holds.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::mpsc::{Sender, channel};

use serde::{Deserialize, Serialize};
use serde::de::DeserializeOwned;

use crate::cache;
use crate::marks::Mark;
use crate::model::{Chapter, Manga};

#[cfg(test)]
pub fn base() -> PathBuf {
    crate::testing::dir()
}

/// The app's own folder. `OTAKU_DATA` moves it, for trying things without touching the real one.
#[cfg(not(test))]
pub fn base() -> PathBuf {
    if let Some(dir) = std::env::var_os("OTAKU_DATA") {
        return PathBuf::from(dir);
    }
    if let Some(dir) = std::env::var_os("LOCALAPPDATA") {
        return PathBuf::from(dir).join("otaku-tracker");
    }
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    home.join(".local").join("share").join("otaku-tracker")
}

pub fn data_dir() -> PathBuf {
    base().join("data")
}

/// Where a series' custom cover image is stored on disk.
pub fn custom_cover_path(id: i64) -> PathBuf {
    data_dir().join("covers").join(format!("{id}.jpg"))
}

/// How a series' cover is styled on the home screen, library, and elsewhere.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CoverEffect {
    #[default]
    Normal,
    /// Soft frosted blur.
    Blur,
    /// Strong blur so artwork details cannot be made out.
    HeavyBlur,
    /// Retro mosaic pixelation.
    Pixelate,
    /// Darkened and desaturated stealth look.
    Dim,
    /// Clean black and white.
    Grayscale,
    /// Hides the cover artwork completely, showing only a monogram tile.
    Hidden,
}

impl CoverEffect {
    pub const ALL: [CoverEffect; 7] = [
        CoverEffect::Normal,
        CoverEffect::Blur,
        CoverEffect::HeavyBlur,
        CoverEffect::Pixelate,
        CoverEffect::Dim,
        CoverEffect::Grayscale,
        CoverEffect::Hidden,
    ];

    pub fn label(self) -> &'static str {
        match self {
            CoverEffect::Normal => "Normal",
            CoverEffect::Blur => "Blur",
            CoverEffect::HeavyBlur => "Heavy blur",
            CoverEffect::Pixelate => "Pixelate",
            CoverEffect::Dim => "Dim",
            CoverEffect::Grayscale => "Grayscale",
            CoverEffect::Hidden => "Hidden",
        }
    }
}

/// How a chapter is laid out while reading.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReadMode {
    /// One page at a time, turning right to left.
    Manga,
    /// One page at a time, turning left to right.
    Comic,
    /// One long strip to scroll, as webtoons are drawn.
    #[default]
    Webtoon,
    /// Two pages side by side, turning right to left.
    MangaPairs,
    /// Two pages side by side, turning left to right.
    ComicPairs,
    /// One page at a time, turning downwards.
    Down,
    /// A strip with some room between its pages.
    Spaced,
}

impl ReadMode {
    pub const ALL: [ReadMode; 7] = [
        ReadMode::Manga,
        ReadMode::Comic,
        ReadMode::MangaPairs,
        ReadMode::ComicPairs,
        ReadMode::Down,
        ReadMode::Webtoon,
        ReadMode::Spaced,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ReadMode::Manga => "Right to left",
            ReadMode::Comic => "Left to right",
            ReadMode::MangaPairs => "Two pages, right to left",
            ReadMode::ComicPairs => "Two pages, left to right",
            ReadMode::Down => "Top to bottom",
            ReadMode::Webtoon => "Strip",
            ReadMode::Spaced => "Strip with gaps",
        }
    }

    /// Scrolled, rather than turned page by page.
    pub fn is_strip(self) -> bool {
        matches!(self, ReadMode::Webtoon | ReadMode::Spaced)
    }

    /// Begins at the right.
    pub fn is_leftward(self) -> bool {
        matches!(self, ReadMode::Manga | ReadMode::MangaPairs)
    }

    pub fn is_pairs(self) -> bool {
        matches!(self, ReadMode::MangaPairs | ReadMode::ComicPairs)
    }
}

/// Where a series stands for the reader.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Shelf {
    #[default]
    Reading,
    Planned,
    Paused,
    Finished,
    Dropped,
    /// One of the reader's own, by its number in the settings.
    Own(u64),
}

impl Shelf {
    pub const ALL: [Shelf; 5] =
        [Shelf::Reading, Shelf::Planned, Shelf::Paused, Shelf::Finished, Shelf::Dropped];

    pub fn label(self) -> &'static str {
        match self {
            Shelf::Reading => "Reading",
            Shelf::Planned => "Planned",
            Shelf::Paused => "On hold",
            Shelf::Finished => "Finished",
            Shelf::Dropped => "Dropped",
            // `State::shelf_label` knows its name.
            Shelf::Own(_) => "Category",
        }
    }
}

/// Where reading stopped.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Place {
    pub chapter: i64,
    /// The chapter's name, for when the site no longer lists it.
    pub label: String,
    #[serde(default)]
    pub number: f64,
    pub page: usize,
    pub pages: usize,
    /// How far down that page, 0 to 1: one image can be a whole chapter tall.
    #[serde(default)]
    pub within: f32,
    /// The end of the chapter was seen.
    #[serde(default)]
    pub done: bool,
    /// Milliseconds since the epoch.
    pub at: u64,
}

impl Place {
    pub fn fraction(&self) -> f32 {
        if self.done {
            1.0
        } else if self.pages == 0 {
            0.0
        } else {
            ((self.page as f32 + self.within) / self.pages as f32).clamp(0.0, 1.0)
        }
    }
}

/// A series and everything the reader did with it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub manga: Manga,
    #[serde(default)]
    pub in_library: bool,
    #[serde(default)]
    pub shelf: Shelf,
    #[serde(default)]
    pub added: u64,
    #[serde(default)]
    pub last: Option<Place>,
    #[serde(default)]
    pub read: BTreeSet<i64>,
    /// Chapters that came out since the series was added or first read, and weren't opened yet.
    #[serde(default)]
    pub fresh: BTreeSet<i64>,
    /// When new chapters were last found, for sites that don't date them.
    #[serde(default)]
    pub updated: u64,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub mode: Option<ReadMode>,
    /// When the chapter list was last read from the site; 0 when only a listing is known.
    #[serde(default)]
    pub fetched: u64,
    /// Chapters of it are downloaded, so it is remembered even outside the library.
    #[serde(default)]
    pub downloads: bool,
    /// The playlist it is read to, when that isn't the one of its kind (see `music`).
    #[serde(default)]
    pub music: Option<u64>,
    /// Genres the reader added, besides those of its site.
    #[serde(default)]
    pub genres: Vec<String>,
    /// AniList's genres, once asked for because the site has none.
    #[serde(default)]
    pub found_genres: Option<Vec<String>>,
    /// Where it was read to on a phone, until the chapters are known (see `import`).
    #[serde(default)]
    pub reached: Option<Place>,
    /// Its bookmarks, the oldest first.
    #[serde(default)]
    pub marks: Vec<Mark>,
    /// A custom display name chosen by the reader, shown instead of the site's title.
    #[serde(default)]
    pub custom_title: Option<String>,
    /// Whether the reader set a local custom cover image (`data/covers/<id>.jpg`).
    #[serde(default)]
    pub custom_cover: bool,
    /// Visual effect applied to this series' cover on Home, Library, and elsewhere.
    #[serde(default)]
    pub cover_effect: CoverEffect,
    /// Hides this series from the Home screen without losing reading history.
    #[serde(default)]
    pub hide_from_home: bool,
    /// Hides this series from normal Library shelves (still reachable via the Hidden filter).
    #[serde(default)]
    pub hide_from_library: bool,
}

impl Record {
    pub fn new(manga: Manga) -> Self {
        Record { manga, ..Default::default() }
    }

    /// The title to display to the reader: their custom name if set, else the site's title.
    pub fn display_title(&self) -> &str {
        self.custom_title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .unwrap_or(&self.manga.title)
    }

    /// Whether the reader customized this series' name, cover, effect, or visibility.
    pub fn is_customized(&self) -> bool {
        self.custom_title.as_deref().is_some_and(|t| !t.trim().is_empty())
            || self.custom_cover
            || self.cover_effect != CoverEffect::Normal
            || self.hide_from_home
            || self.hide_from_library
    }

    /// Whether it is worth a file: a series that was only looked at is not.
    pub fn is_kept(&self) -> bool {
        self.in_library
            || self.last.is_some()
            || self.downloads
            || self.music.is_some()
            || !self.genres.is_empty()
            || !self.read.is_empty()
            || !self.marks.is_empty()
            || self.is_customized()
    }

    pub fn branch(&self) -> String {
        self.branch
            .clone()
            .filter(|b| self.manga.chapters.iter().any(|c| c.branch == *b))
            .unwrap_or_else(|| self.manga.default_branch())
    }

    /// The chapters of the chosen translation, in reading order.
    pub fn chapters(&self) -> Vec<&Chapter> {
        let branch = self.branch();
        self.manga.chapters.iter().filter(|c| c.branch == branch).collect()
    }

    pub fn is_read(&self, chapter: i64) -> bool {
        self.read.contains(&chapter)
    }

    /// Whether a chapter should be shown as read in the chapter list: either explicitly marked
    /// read, finished, at or before the latest read chapter, or before the chapter currently open.
    pub fn is_chapter_seen(&self, chapter: i64) -> bool {
        if self.is_read(chapter) || self.last.as_ref().is_some_and(|p| p.chapter == chapter && p.done) {
            return true;
        }
        let chapters = self.chapters();
        let Some(pos) = chapters.iter().position(|c| c.id == chapter) else {
            return false;
        };
        let reached = chapters.iter().rposition(|c| {
            self.is_read(c.id) || self.last.as_ref().is_some_and(|p| p.chapter == c.id && p.done)
        });
        if reached.is_some_and(|at| pos <= at) {
            return true;
        }
        if let Some(open_pos) = self.last.as_ref().and_then(|p| chapters.iter().position(|c| c.id == p.chapter)) {
            if pos < open_pos {
                return true;
            }
        }
        false
    }

    /// The chapter to open when the reader says "continue", and the page to open it on.
    pub fn resume(&self) -> Option<(i64, usize)> {
        let chapters = self.chapters();
        if let Some(place) = &self.last {
            let at = chapters.iter().position(|c| c.id == place.chapter);
            if at.is_some() && !place.done {
                return Some((place.chapter, place.page));
            }
            if let Some(next) = at.and_then(|at| chapters.get(at + 1)) {
                return Some((next.id, 0));
            }
            if at.is_none() {
                // The site renamed its chapters; the first one past the number we reached is next.
                return chapters.iter().find(|c| c.real_number() > place.number).map(|c| (c.id, 0));
            }
            return None;
        }
        chapters.iter().find(|c| !self.is_read(c.id)).map(|c| (c.id, 0))
    }

    /// How many chapters come after the furthest one read.
    pub fn unread(&self) -> usize {
        let chapters = self.chapters();
        let reached = chapters.iter().rposition(|c| {
            self.is_read(c.id) || self.last.as_ref().is_some_and(|p| p.chapter == c.id && p.done)
        });
        chapters.len() - reached.map_or(0, |at| at + 1)
    }

    /// The new chapters that are still to be read: not the ones that were read past.
    pub fn news(&self) -> usize {
        if self.fresh.is_empty() {
            return 0;
        }
        let chapters = self.chapters();
        chapters[chapters.len() - self.unread()..].iter().filter(|c| self.fresh.contains(&c.id)).count()
    }

    /// When its newest chapter came out, or was found if the site doesn't say. 0 when not known.
    pub fn latest(&self) -> u64 {
        let newest = self.chapters().iter().map(|c| c.date).max().unwrap_or(0);
        if newest > 0 { newest as u64 } else { self.updated }
    }

    /// Takes a fresh read of the site, and notes which chapters are new.
    pub fn absorb(&mut self, manga: Manga, now: u64) -> usize {
        let known: BTreeSet<i64> = self.manga.chapters.iter().map(|c| c.id).collect();
        let numbers: Vec<(String, f64)> =
            self.manga.chapters.iter().map(|c| (c.branch.clone(), c.real_number())).collect();
        self.manga.refresh(manga);
        self.fetched = now;
        if known.is_empty() || !(self.in_library || self.last.is_some()) {
            return 0;
        }
        let branch = self.branch();
        let new: Vec<i64> = self
            .manga
            .chapters
            .iter()
            .filter(|c| c.branch == branch && !known.contains(&c.id))
            // A chapter that only moved to another address is not a new one.
            .filter(|c| !numbers.iter().any(|(b, n)| *b == c.branch && *n == c.real_number()))
            .map(|c| c.id)
            .collect();
        if !new.is_empty() {
            self.updated = now;
        }
        self.fresh.extend(&new);
        new.len()
    }

    /// Carries the place in this series over to the same one on another source.
    pub fn migrate_to(&self, other: &mut Record) {
        other.in_library = true;
        other.shelf = self.shelf;
        other.added = self.added;
        other.mode = self.mode;
        other.music = self.music;
        other.genres = self.genres.clone();
        other.custom_title = self.custom_title.clone();
        other.cover_effect = self.cover_effect;
        other.hide_from_home = self.hide_from_home;
        other.hide_from_library = self.hide_from_library;
        if self.custom_cover {
            let from = custom_cover_path(self.manga.id);
            let to = custom_cover_path(other.manga.id);
            if let Ok(bytes) = std::fs::read(&from) {
                cache::write_atomic(&to, &bytes);
                other.custom_cover = true;
            }
        }
        let reached = self
            .chapters()
            .iter()
            .filter(|c| self.is_read(c.id))
            .map(|c| c.real_number())
            .fold(f64::NEG_INFINITY, f64::max);
        let theirs: Vec<Chapter> = other.chapters().into_iter().cloned().collect();
        for chapter in &theirs {
            if chapter.real_number() <= reached {
                other.read.insert(chapter.id);
            }
        }
        let Some(place) = &self.last else { return };
        let number = self.manga.chapter(place.chapter).map_or(place.number, Chapter::real_number);
        let same = theirs
            .iter()
            .find(|c| (c.real_number() - number).abs() < 1e-6)
            .or_else(|| theirs.iter().rev().find(|c| c.real_number() < number));
        if let Some(chapter) = same {
            let exact = (chapter.real_number() - number).abs() < 1e-6;
            other.last = Some(Place {
                chapter: chapter.id,
                label: chapter.label(),
                number: chapter.real_number(),
                // Another site cuts a chapter into other pages, so it starts over if it was open.
                done: !exact || place.done,
                at: place.at,
                ..Default::default()
            });
        }
    }
}

enum Job {
    Write(PathBuf, Vec<u8>),
    Remove(PathBuf),
    Flush(Sender<()>),
}

/// Writes what is given to it, in order, off the window's thread. A store without a thread (tests
/// and snapshots) keeps nothing.
pub struct Store {
    jobs: Option<Sender<Job>>,
}

impl Store {
    pub fn new(enabled: bool) -> Self {
        if !enabled {
            return Store { jobs: None };
        }
        let (tx, rx) = channel();
        let started = std::thread::Builder::new().name("store".into()).spawn(move || {
            for job in rx {
                match job {
                    Job::Write(path, bytes) => cache::write_atomic(&path, &bytes),
                    Job::Remove(path) => drop(std::fs::remove_file(path)),
                    Job::Flush(done) => drop(done.send(())),
                }
            }
        });
        Store { jobs: started.is_ok().then_some(tx) }
    }

    fn send(&self, job: Job) {
        if let Some(jobs) = &self.jobs {
            let _ = jobs.send(job);
        }
    }

    pub fn save<T: Serialize>(&self, name: &str, value: &T) {
        if self.jobs.is_none() {
            return;
        }
        if let Ok(bytes) = serde_json::to_vec(value) {
            self.send(Job::Write(data_dir().join(name), bytes));
        }
    }

    pub fn save_record(&self, record: &Record) {
        let name = record_name(record.manga.id);
        if record.is_kept() {
            self.save(&name, record);
        } else {
            self.send(Job::Remove(data_dir().join(name)));
        }
    }

    /// Waits until everything so far is on disk, for when the app is about to end.
    pub fn flush(&self) {
        let (tx, rx) = channel();
        self.send(Job::Flush(tx));
        if self.jobs.is_some() {
            let _ = rx.recv_timeout(std::time::Duration::from_secs(5));
        }
    }
}

fn record_name(id: i64) -> String {
    format!("library/{id}.json")
}

pub fn load<T: DeserializeOwned>(name: &str) -> Option<T> {
    serde_json::from_slice(&std::fs::read(data_dir().join(name)).ok()?).ok()
}

/// Every remembered series. A file that can't be read is left alone and skipped.
pub fn load_records() -> Vec<Record> {
    let Ok(files) = std::fs::read_dir(data_dir().join("library")) else { return Vec::new() };
    files
        .flatten()
        .filter(|file| file.path().extension().is_some_and(|e| e == "json"))
        .filter_map(|file| serde_json::from_slice(&std::fs::read(file.path()).ok()?).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn record(count: i64) -> Record {
        let chapters = (1..=count)
            .map(|n| Chapter { id: n, number: n as f64, url: format!("/{n}"), ..Default::default() })
            .collect();
        Record::new(Manga { id: 1, title: "T".into(), chapters, ..Default::default() })
    }

    fn place(chapter: i64, page: usize, pages: usize) -> Option<Place> {
        Some(Place { chapter, number: chapter as f64, page, pages, ..Default::default() })
    }

    fn finished(chapter: i64) -> Option<Place> {
        place(chapter, 9, 10).map(|p| Place { done: true, ..p })
    }

    #[test]
    fn continuing_goes_to_the_open_chapter_then_the_next() {
        let mut r = record(3);
        assert_eq!(r.resume(), Some((1, 0)));
        r.last = place(1, 4, 10);
        assert_eq!(r.resume(), Some((1, 4)));
        r.last = finished(1);
        assert_eq!(r.resume(), Some((2, 0)));
        r.last = finished(3);
        assert_eq!(r.resume(), None, "caught up");
        r.last = Some(Place { chapter: 99, number: 2.0, done: true, ..Default::default() });
        assert_eq!(r.resume(), Some((3, 0)), "a chapter the site dropped still has a next one");
    }

    #[test]
    fn unread_counts_from_the_furthest_chapter() {
        let mut r = record(10);
        assert_eq!(r.unread(), 10);
        r.read.insert(7);
        assert_eq!(r.unread(), 3);
    }

    #[test]
    fn new_chapters_are_noticed_once() {
        let mut r = record(3);
        r.in_library = true;
        assert_eq!(r.absorb(record(5).manga, 9), 2);
        assert_eq!(r.fresh, BTreeSet::from([4, 5]));
        assert_eq!(r.absorb(record(5).manga, 10), 0);
        let mut moved = record(5).manga;
        moved.chapters.iter_mut().for_each(|c| c.id += 100);
        assert_eq!(r.absorb(moved, 11), 0, "new addresses are not new chapters");
    }

    #[test]
    fn a_new_chapter_is_news_until_it_is_read() {
        let mut r = record(3);
        r.in_library = true;
        r.absorb(record(6).manga, 9);
        assert_eq!((r.news(), r.latest()), (3, 9), "without dates, it is when they were found");
        r.read.insert(4);
        assert_eq!(r.news(), 2);
        r.read.insert(6);
        assert_eq!(r.news(), 0, "one that was read past is no news");
        r.manga.chapters[5].date = 5;
        assert_eq!(r.latest(), 5, "the site knows better");
    }

    #[test]
    fn moving_to_another_source_keeps_the_place() {
        let mut ours = record(10);
        ours.read.extend([1, 2, 3, 4]);
        ours.last = place(5, 3, 20);
        ours.in_library = true;
        let mut theirs = record(12);
        theirs.manga.chapters.iter_mut().for_each(|c| c.id += 100);
        ours.migrate_to(&mut theirs);
        assert!(theirs.in_library && theirs.is_read(104) && !theirs.is_read(105));
        assert_eq!(theirs.resume(), Some((105, 0)));
        ours.last = finished(5);
        ours.migrate_to(&mut theirs);
        assert_eq!(theirs.resume(), Some((106, 0)));
    }

    #[test]
    fn only_series_that_matter_are_kept() {
        let mut r = record(1);
        assert!(!r.is_kept());
        r.last = place(1, 0, 3);
        assert!(r.is_kept());
    }

    #[test]
    fn the_chosen_translation_decides_the_chapters() {
        let mut r = record(4);
        r.manga.chapters[2].branch = "French".into();
        r.manga.chapters[3].branch = "French".into();
        r.manga.chapters[0].branch = "English".into();
        r.manga.chapters[1].branch = "English".into();
        assert_eq!(r.chapters().iter().map(|c| c.id).collect::<Vec<_>>(), [1, 2]);
        r.branch = Some("French".into());
        assert_eq!(r.chapters().iter().map(|c| c.id).collect::<Vec<_>>(), [3, 4]);
        r.branch = Some("Gone".into());
        assert_eq!(r.chapters().len(), 2, "a translation that is gone falls back");
    }

    #[test]
    fn customization_overrides_title_keeps_record_and_migrates() {
        let mut r = record(2);
        assert_eq!(r.display_title(), "T");
        assert!(!r.is_kept());
        r.custom_title = Some("  Discreet Name  ".into());
        r.cover_effect = CoverEffect::HeavyBlur;
        r.hide_from_home = true;
        r.hide_from_library = true;
        assert_eq!(r.display_title(), "Discreet Name");
        assert!(r.is_customized() && r.is_kept());
        let mut other = record(2);
        other.manga.id = 99;
        r.migrate_to(&mut other);
        assert_eq!(other.display_title(), "Discreet Name");
        assert_eq!(other.cover_effect, CoverEffect::HeavyBlur);
        assert!(other.hide_from_home && other.hide_from_library);
    }

    #[test]
    fn chapters_below_the_latest_read_or_open_count_as_seen() {
        let mut r = record(10);
        r.last = place(5, 2, 10);
        assert!(r.is_chapter_seen(1) && r.is_chapter_seen(4));
        assert!(!r.is_chapter_seen(5) && !r.is_chapter_seen(6));
        r.read.insert(7);
        assert!(r.is_chapter_seen(6) && r.is_chapter_seen(7));
        assert!(!r.is_chapter_seen(8));
    }
}
