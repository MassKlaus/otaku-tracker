//! Brings over what was read on a phone, from a backup of Futon, Kotatsu or this app's own phone
//! version. All use the same
//! parsers as this app, so their series and chapters have the same ids here.

use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::app::State;
use crate::backup::{self, Why};
use crate::cache;
use crate::categories::Category;
use crate::library::count;
use crate::model::{Manga, Tag};
use crate::store::{self, Place, Record, Shelf};

/// No list in a backup is near this size, so a file that claims to be is not one.
const MOST: u64 = 256 * 1024 * 1024;

#[derive(Deserialize)]
struct TheirTag {
    title: String,
    key: String,
}

#[derive(Deserialize)]
struct TheirManga {
    id: i64,
    title: String,
    #[serde(default)]
    alt_title: Option<String>,
    url: String,
    #[serde(default)]
    public_url: String,
    #[serde(default)]
    nsfw: bool,
    #[serde(default)]
    cover_url: Option<String>,
    #[serde(default)]
    large_cover_url: Option<String>,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    author: Option<String>,
    source: String,
    #[serde(default)]
    tags: Vec<TheirTag>,
}

#[derive(Deserialize)]
struct TheirHistory {
    created_at: u64,
    updated_at: u64,
    chapter_id: i64,
    page: i64,
    /// How far through the whole series, 0 to 1, or negative when that isn't known.
    percent: f64,
    #[serde(default)]
    chapters: i64,
    manga: TheirManga,
}

#[derive(Deserialize)]
struct TheirCategory {
    category_id: i64,
    title: String,
}

#[derive(Deserialize)]
struct TheirFavourite {
    category_id: i64,
    #[serde(default)]
    created_at: u64,
    manga: TheirManga,
}

/// What a backup has that is of use here.
#[derive(Default)]
pub struct Backup {
    /// Series with the place reading stopped at, and when it was begun.
    pub history: Vec<(Manga, Place, u64)>,
    /// With the category each is in.
    pub favourites: Vec<(Manga, String, u64)>,
    /// From this app on a phone, which knows everything about a series.
    pub records: Vec<Record>,
    /// The names of that phone's own categories.
    pub categories: Vec<Category>,
    pub pictures: Vec<(String, Vec<u8>)>,
}

fn series(m: TheirManga) -> Manga {
    let names = |text: Option<String>| text.into_iter().filter(|t| !t.trim().is_empty()).collect();
    Manga {
        source: m.source,
        id: m.id,
        title: m.title,
        alt_titles: names(m.alt_title),
        url: m.url,
        public_url: m.public_url,
        rating: -1.0,
        nsfw: m.nsfw,
        cover: m.cover_url.unwrap_or_default(),
        large_cover: m.large_cover_url.unwrap_or_default(),
        tags: m.tags.into_iter().map(|t| Tag { title: t.title, key: t.key }).collect(),
        state: m.state.unwrap_or_default(),
        authors: names(m.author),
        ..Default::default()
    }
}

/// Futon counts how far the whole series is: the chapters before this one, and the share of its
/// pages that were seen. This takes that apart again.
fn place(h: &TheirHistory) -> Place {
    let page = h.page.max(0) as usize;
    let mut place = Place { chapter: h.chapter_id, page, at: h.updated_at, ..Default::default() };
    place.label = "A chapter from your phone".into();
    if h.percent > 0.0 && h.chapters > 0 {
        let through = h.percent.min(1.0) * h.chapters as f64;
        let before = ((through - 1e-3).ceil() - 1.0).max(0.0);
        let seen = (through - before).clamp(0.0, 1.0);
        place.number = before + 1.0;
        place.label = format!("Chapter {} or so", place.number);
        place.done = seen > 0.998;
        place.pages = ((page + 1) as f64 / seen.max(1e-3)).round() as usize;
    }
    place
}

/// Reads a backup without changing anything.
pub fn read(path: &Path) -> Result<Backup, String> {
    let file = File::open(path).map_err(|e| format!("The backup can't be opened: {e}"))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|_| "This isn't a backup of Futon or Kotatsu".to_string())?;
    if zip.by_name(backup::MARK).is_ok() {
        let saved = backup::read(path)?;
        return Ok(Backup {
            records: saved.records,
            categories: saved.settings.map_or(Vec::new(), |s| s.categories),
            pictures: saved.pictures,
            ..Default::default()
        });
    }
    let mut list = |name: &str| -> Option<Vec<u8>> {
        let mut bytes = Vec::new();
        zip.by_name(name).ok()?.take(MOST).read_to_end(&mut bytes).ok()?;
        Some(bytes)
    };
    let history = list("history");
    let favourites = list("favourites");
    if history.is_none() && favourites.is_none() {
        return Err("This isn't a backup of Futon or Kotatsu".into());
    }
    let categories: HashMap<i64, String> =
        entries::<TheirCategory>(list("categories"))?.into_iter().map(|c| (c.category_id, c.title)).collect();
    let mut backup = Backup::default();
    for h in entries::<TheirHistory>(history)? {
        let place = place(&h);
        backup.history.push((series(h.manga), place, h.created_at));
    }
    for f in entries::<TheirFavourite>(favourites)? {
        let category = categories.get(&f.category_id).cloned().unwrap_or_default();
        backup.favourites.push((series(f.manga), category, f.created_at));
    }
    Ok(backup)
}

fn entries<T: DeserializeOwned>(bytes: Option<Vec<u8>>) -> Result<Vec<T>, String> {
    let Some(bytes) = bytes else { return Ok(Vec::new()) };
    serde_json::from_slice(&bytes).map_err(|e| format!("The backup can't be read: {e}"))
}

impl Record {
    /// Takes what the same series has on another device. Nothing gets unread or lost by it.
    fn join(&mut self, other: Record) {
        if other.in_library && !self.in_library {
            (self.in_library, self.shelf, self.added) = (true, other.shelf, other.added);
        }
        if other.fetched > self.fetched && !other.manga.chapters.is_empty() {
            self.manga.refresh(other.manga);
            self.fetched = other.fetched;
        }
        let at = |last: &Option<Place>| last.as_ref().map_or(0, |p| p.at);
        if at(&other.last) > at(&self.last) {
            self.last = other.last;
        }
        self.read.extend(other.read);
        self.fresh.extend(other.fresh);
        self.fresh.retain(|id| !self.read.contains(id));
        self.updated = self.updated.max(other.updated);
        for mark in other.marks {
            if self.marks.iter().all(|m| m.id != mark.id) {
                self.marks.push(mark);
            }
        }
        self.marks.sort_by_key(|m| m.id);
        for genre in other.genres {
            if !self.genres.contains(&genre) {
                self.genres.push(genre);
            }
        }
    }

    /// Marks what was read elsewhere, once the chapters are known. Nothing gets unread by it.
    pub fn catch_up(&mut self) {
        if self.manga.chapters.is_empty() {
            return;
        }
        let Some(reached) = self.reached.take() else { return };
        let here = self.manga.chapter(reached.chapter).cloned();
        if let Some(chapter) = &here {
            if self.read.is_empty() || self.branch.is_none() {
                self.branch = Some(chapter.branch.clone());
            }
        }
        // A site that gave its chapters new addresses still has as many of them.
        let list: Vec<_> = match &here {
            Some(chapter) => self.manga.chapters.iter().filter(|c| c.branch == chapter.branch).cloned().collect(),
            None => self.chapters().into_iter().cloned().collect(),
        };
        let at = match &here {
            Some(chapter) => list.iter().position(|c| c.id == chapter.id),
            None if reached.number >= 1.0 => Some((reached.number as usize - 1).min(list.len().saturating_sub(1))),
            None => None,
        };
        let Some(at) = at.filter(|at| *at < list.len()) else { return };
        let through = if reached.done { at + 1 } else { at };
        self.read.extend(list[..through].iter().map(|c| c.id));
        self.fresh.retain(|id| !self.read.contains(id));
        if let Some(last) = self.last.as_mut().filter(|p| p.chapter == reached.chapter) {
            last.chapter = list[at].id;
            last.label = list[at].label();
            last.number = list[at].real_number();
        }
    }
}

impl State {
    pub fn import_backup(&mut self, path: PathBuf) {
        self.say("Reading the backup…");
        // How things are is kept first, and nothing is taken over if that fails.
        let keep = self.backup_job(Why::Change);
        self.task(move |_| read(&path).and_then(|found| keep().map(|_| found)), |s, answer| match answer {
            Ok(backup) => s.take_backup(backup),
            Err(why) => s.say(why),
        });
    }

    /// Adds what a backup has. Where both sides read a series, the later place counts.
    pub fn take_backup(&mut self, backup: Backup) {
        let (mut new, mut ahead) = (0, 0);
        let mut touched = Vec::new();
        for (manga, place, begun) in backup.history {
            let id = manga.id;
            let known = self.records.get(&id).is_some_and(Record::is_kept);
            let record = self.records.entry(id).or_insert_with(|| Record::new(manga));
            if record.last.as_ref().is_none_or(|last| last.at < place.at) {
                record.last = Some(place.clone());
                if record.added == 0 {
                    record.added = begun;
                }
                if known { ahead += 1 } else { new += 1 }
            }
            record.reached = Some(place);
            record.catch_up();
            touched.push(id);
        }
        for (manga, category, added) in backup.favourites {
            let shelf = if category.trim().is_empty() { Shelf::Reading } else { self.shelf_for(&category) };
            let id = manga.id;
            let known = self.records.get(&id).is_some_and(Record::is_kept);
            let record = self.records.entry(id).or_insert_with(|| Record::new(manga));
            if !record.in_library {
                record.in_library = true;
                record.shelf = shelf;
                record.added = added;
                if !known { new += 1 }
            }
            touched.push(id);
        }
        for mut theirs in backup.records.into_iter().filter(Record::is_kept) {
            // The phone counts its own categories and playlists; only the names mean something here.
            if let Shelf::Own(own) = theirs.shelf {
                let name = backup.categories.iter().find(|c| c.id == own).map(|c| c.name.clone());
                theirs.shelf = name.map_or(Shelf::Reading, |name| self.shelf_for(&name));
            }
            (theirs.music, theirs.downloads) = (None, false);
            let id = theirs.manga.id;
            match self.records.get_mut(&id).filter(|r| r.is_kept()) {
                Some(ours) => {
                    let before = ours.last.as_ref().map_or(0, |p| p.at);
                    ours.join(theirs);
                    ahead += usize::from(ours.last.as_ref().map_or(0, |p| p.at) > before);
                }
                None => {
                    self.records.insert(id, theirs);
                    new += 1;
                }
            }
            touched.push(id);
        }
        let pictures = backup.pictures;
        self.task(
            move |_| {
                let folder = store::data_dir().join("marks");
                let new = pictures.iter().filter(|(name, _)| !folder.join(name).exists());
                new.for_each(|(name, bytes)| cache::write_atomic(&folder.join(name), bytes));
            },
            |_, ()| {},
        );
        touched.sort_unstable();
        touched.dedup();
        touched.iter().for_each(|id| self.save_record(*id));
        self.say(match (new, ahead) {
            (0, 0) => "Everything in the backup is here already".to_string(),
            (new, 0) => format!("Added {} from your phone", count(new, "series")),
            (0, ahead) => format!("Your phone was ahead in {}", count(ahead, "series")),
            (new, ahead) => format!("Added {}, and your phone was ahead in {ahead}", count(new, "series")),
        });
        self.fetch_reached();
    }

    /// Reads the chapters of series that came from a phone, to mark the ones read there.
    pub fn fetch_reached(&mut self) {
        if self.bringing.is_some() {
            return;
        }
        let mut left: Vec<&Record> = self.records.values().filter(|r| r.reached.is_some()).collect();
        left.sort_by_key(|r| std::cmp::Reverse(r.last.as_ref().map(|p| p.at)));
        let left: Vec<Manga> = left.into_iter().map(|r| r.manga.seed()).collect();
        if left.is_empty() || self.handle.is_none() {
            return;
        }
        self.bringing = Some((0, left.len()));
        self.read_all_series(left, |s| &mut s.bringing, |s| {
            s.bringing = None;
            let missing = s.records.values().filter(|r| r.reached.is_some()).count();
            s.say(if missing == 0 {
                "You are up to date with your phone".to_string()
            } else {
                format!("Up to date, but {} couldn't be reached on their sites", count(missing, "series"))
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;
    use crate::model::Chapter;

    const HISTORY: &str = r#"[{"manga_id":5,"created_at":100,"updated_at":900,"chapter_id":53,"page":4,"scroll":12.0,
        "percent":0.625,"chapters":4,"manga":{"id":5,"title":"Overgeared","alt_title":"","url":"/o","public_url":"p",
        "rating":-1.0,"nsfw":false,"content_rating":null,"cover_url":"c","large_cover_url":null,"state":"ONGOING",
        "author":"A","source":"S","tags":[{"id":1,"title":"Action","key":"a","source":"S","pinned":false}]}}]"#;

    fn backup(files: &[(&str, &str)]) -> PathBuf {
        let path = std::env::temp_dir().join(format!("otaku-phone-{}-{:?}.zip", std::process::id(), std::thread::current().id()));
        let mut zip = zip::ZipWriter::new(File::create(&path).unwrap());
        for (name, text) in files {
            zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        path
    }

    fn chapters() -> Vec<Chapter> {
        (51..=55).map(|id| Chapter { id, number: (id - 50) as f64, ..Default::default() }).collect()
    }

    #[test]
    fn a_backup_says_where_reading_stopped() {
        let found = read(&backup(&[("history", HISTORY)])).unwrap();
        let (manga, place, _) = &found.history[0];
        assert_eq!((manga.title.as_str(), manga.tags[0].title.as_str()), ("Overgeared", "Action"));
        // 2.5 of 4 chapters: half through the third, whose fifth page of ten was seen.
        assert_eq!((place.number, place.page, place.pages, place.done), (3.0, 4, 10, false));
        assert!(read(&backup(&[("index", "[]"), ("other", "[]")])).is_err());
    }

    #[test]
    fn the_later_place_counts_and_nothing_gets_unread() {
        let mut s = State::empty();
        s.take_backup(read(&backup(&[("history", HISTORY)])).unwrap());
        let r = s.records.get_mut(&5).unwrap();
        assert!(r.read.is_empty() && !r.in_library);
        r.manga.chapters = chapters();
        r.catch_up();
        assert_eq!(r.read.iter().copied().collect::<Vec<_>>(), [51, 52]);
        assert_eq!(r.last.as_ref().unwrap().label, "Chapter 3");
        assert_eq!(r.resume(), Some((53, 4)));
        // Read further here since: an old backup changes nothing.
        r.last = Some(Place { chapter: 55, at: 5000, ..Default::default() });
        r.read.insert(54);
        let before = r.clone();
        s.take_backup(read(&backup(&[("history", HISTORY)])).unwrap());
        assert_eq!(s.records[&5], before);
    }

    #[test]
    fn the_phone_version_of_this_app_is_joined() {
        let mut s = State::empty();
        let base = Record { manga: Manga { id: 5, chapters: chapters(), ..Default::default() }, ..Default::default() };
        let place = |chapter, at| Some(Place { chapter, at, ..Default::default() });
        let ours = Record { in_library: true, last: place(52, 10), read: [51].into(), ..base.clone() };
        s.records.insert(5, ours);
        let theirs = Record {
            in_library: true,
            shelf: Shelf::Own(7),
            last: place(54, 20),
            read: [51, 52, 53].into(),
            music: Some(3),
            ..base.clone()
        };
        let other = Record { manga: Manga { id: 6, ..base.manga.clone() }, ..theirs.clone() };
        let categories = vec![Category { id: 7, name: "On the train".into() }];
        let take = |s: &mut State| {
            let records = vec![theirs.clone(), other.clone()];
            s.take_backup(Backup { records, categories: categories.clone(), ..Default::default() });
        };
        take(&mut s);
        let r = s.records[&5].clone();
        assert_eq!((r.last.as_ref().unwrap().chapter, r.read.len(), r.shelf), (54, 3, Shelf::Reading));
        assert_eq!(s.shelf_label(s.records[&6].shelf), "On the train");
        assert_eq!(s.records[&6].music, None);
        s.records.get_mut(&5).unwrap().last = place(55, 30);
        take(&mut s);
        assert_eq!(s.records[&5].last.as_ref().unwrap().chapter, 55, "the later place stays");
    }

    #[test]
    fn a_site_with_new_addresses_is_matched_by_count() {
        let place = Place { chapter: 999, number: 4.0, done: true, at: 1, ..Default::default() };
        let mut r = Record { last: Some(place.clone()), reached: Some(place), ..Default::default() };
        r.manga.chapters = chapters();
        r.catch_up();
        assert_eq!(r.read.len(), 4);
        assert_eq!(r.resume(), Some((55, 0)));
    }
}
