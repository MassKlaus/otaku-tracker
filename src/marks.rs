//! Bookmarks: places in chapters worth finding again, each with a picture and maybe a note.
//!
//! They are kept with their series. The pictures are small copies in `data/marks`, as the pages
//! themselves are let go after some days.

use std::path::PathBuf;

use rune::TextEdit;
use serde::{Deserialize, Serialize};

use crate::app::{Act, State};
use crate::cache::{self, now_ms};
use crate::picture;
use crate::reader::{Opening, Start};
use crate::store::{self, Record};

/// How much taller than wide a bookmark's picture is, as covers are.
const SHAPE: f32 = 1.45;
const WIDTH: u32 = 340;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Mark {
    /// When it was made, in milliseconds since the epoch; no two are the same.
    pub id: u64,
    pub chapter: i64,
    /// The chapter's name, for when the site no longer lists it.
    pub label: String,
    #[serde(default)]
    pub number: f64,
    pub page: usize,
    /// How far down that page, 0 to 1.
    #[serde(default)]
    pub within: f32,
    #[serde(default)]
    pub note: String,
}

/// Writing the note of a bookmark.
pub struct Noting {
    pub series: i64,
    pub mark: u64,
    pub text: TextEdit,
}

pub fn picture_path(mark: u64) -> PathBuf {
    store::data_dir().join("marks").join(format!("{mark}.jpg"))
}

impl State {
    /// Every bookmark and its series, the newest first.
    pub fn marks(&self) -> Vec<(&Record, &Mark)> {
        let mut all: Vec<_> = self.records.values().flat_map(|r| r.marks.iter().map(move |m| (r, m))).collect();
        all.sort_by_key(|(_, m)| std::cmp::Reverse(m.id));
        all
    }

    pub fn mark_of(&self, series: i64, mark: u64) -> Option<&Mark> {
        self.record(series)?.marks.iter().find(|m| m.id == mark)
    }

    /// The bookmark of what is on screen, if there is one.
    pub fn mark_here(&self) -> Option<&Mark> {
        let reading = self.reading.as_ref()?;
        let strip = self.mode().is_strip();
        let (first, last) = reading.spread(self.mode().is_pairs());
        let width = self.strip_width.get();
        self.record(reading.series)?.marks.iter().filter(|m| m.chapter == reading.chapter.id).find(|m| {
            if strip {
                // The same screenful, give or take, also across the edge of a page.
                let apart = reading.offset_of(m.page, m.within, width) - reading.strip_offset(width);
                apart.abs() < self.strip_height.get() * 0.4
            } else {
                (first..=last).contains(&m.page)
            }
        })
    }

    /// Bookmarks what is on screen, or takes the bookmark off. One with a note is opened instead,
    /// so that a key pressed by accident doesn't lose it.
    pub fn toggle_mark(&mut self) {
        let Some(reading) = self.reading.as_ref().filter(|r| matches!(r.opening, Opening::Ready) && r.count() > 0)
        else {
            return;
        };
        let series = reading.series;
        if let Some((id, noted)) = self.mark_here().map(|m| (m.id, !m.note.is_empty())) {
            if noted {
                self.open_note(series, id);
            } else {
                self.remove_mark(series, id);
            }
            return;
        }
        let page = reading.page.get().min(reading.count() - 1);
        let within = if self.mode().is_strip() { reading.within() } else { 0.0 };
        let newest = self.marks().first().map_or(0, |(_, m)| m.id);
        let mark = Mark {
            id: now_ms().max(newest + 1),
            chapter: reading.chapter.id,
            label: reading.chapter.label(),
            number: reading.chapter.real_number(),
            page,
            within,
            note: String::new(),
        };
        let (id, key) = (mark.id, reading.key.clone());
        if let Some(record) = self.records.get_mut(&series) {
            record.marks.push(mark);
        }
        self.save_record(series);
        self.say("Bookmarked. They are all under History");
        self.task(
            move |_| {
                let Some(bytes) = cache::read_page(&key, &cache::page_file(page)) else { return };
                if let Ok(small) = picture::part(&bytes, within, SHAPE, WIDTH) {
                    cache::write_atomic(&picture_path(id), &small);
                }
            },
            |s, ()| s.images.retry_missing(),
        );
    }

    pub fn open_note(&mut self, series: i64, mark: u64) {
        let Some(note) = self.mark_of(series, mark).map(|m| m.note.clone()) else { return };
        self.menu = None;
        self.noting = Some(Noting { series, mark, text: TextEdit::new(&note) });
    }

    pub fn note_written(&mut self) {
        let Some(noting) = self.noting.take() else { return };
        let marks = self.records.get_mut(&noting.series).map(|r| &mut r.marks);
        if let Some(mark) = marks.and_then(|all| all.iter_mut().find(|m| m.id == noting.mark)) {
            mark.note = noting.text.text.trim().to_string();
        }
        self.save_record(noting.series);
    }

    /// Takes a bookmark off, after asking if there is a note to lose.
    pub fn ask_remove_mark(&mut self, series: i64, mark: u64) {
        self.noting = None;
        if self.mark_of(series, mark).is_some_and(|m| m.note.is_empty()) {
            self.remove_mark(series, mark);
        } else {
            self.ask("Remove this bookmark?", "Its note goes with it.", "Remove", Act::RemoveMark(series, mark));
        }
    }

    pub fn remove_mark(&mut self, series: i64, mark: u64) {
        let Some(record) = self.records.get_mut(&series) else { return };
        record.marks.retain(|m| m.id != mark);
        self.save_record(series);
        self.task(move |_| drop(std::fs::remove_file(picture_path(mark))), |_, ()| {});
        self.say("Bookmark removed");
    }

    /// Opens a chapter at a bookmark. Looking at an old one doesn't move the place the series is
    /// read to.
    pub fn open_mark(&mut self, series: i64, mark: u64) {
        let Some((mark, record)) = self.mark_of(series, mark).cloned().zip(self.record(series)) else { return };
        let chapters = &record.manga.chapters;
        let same = |c: &&crate::model::Chapter| (c.real_number() - mark.number).abs() < 1e-6;
        let known = chapters.iter().find(|c| c.id == mark.chapter);
        let Some(chapter) = known.or_else(|| chapters.iter().find(same)).map(|c| c.id) else {
            self.say("The site no longer lists that chapter");
            return;
        };
        let elsewhere = record.last.as_ref().is_some_and(|p| p.chapter != chapter);
        self.open_chapter(series, chapter, Start::Page(mark.page, mark.within));
        if let Some(reading) = &mut self.reading {
            reading.visiting = elsewhere;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reader::tests::{list, reading};
    use crate::store::{Place, ReadMode};

    #[test]
    fn a_place_is_bookmarked_once_and_taken_off() {
        let mut s = reading(&[(800, 3000), (800, 3000)], ReadMode::Webtoon);
        s.strip_width.set(800.0);
        s.strip_height.set(700.0);
        s.strip_max.set(5520.0);
        s.scroll_by(2900.0);
        s.toggle_mark();
        let mark = s.mark_here().expect("it is bookmarked").clone();
        assert_eq!((mark.chapter, mark.page), (2, 0));
        s.scroll_by(200.0);
        assert_eq!(s.mark_here().map(|m| m.id), Some(mark.id), "a little further is the same place");
        s.scroll_by(700.0);
        assert!(s.mark_here().is_none());
        s.toggle_mark();
        assert_eq!(s.marks().len(), 2);
        assert!(s.marks()[0].1.id > mark.id);
        s.toggle_mark();
        assert_eq!(s.marks().len(), 1);
        assert!(s.record(1).unwrap().is_kept());
    }

    #[test]
    fn a_note_is_not_lost_by_accident() {
        let mut s = reading(&[(800, 1200); 3], ReadMode::Manga);
        s.toggle_mark();
        let id = s.mark_here().unwrap().id;
        s.open_note(1, id);
        s.noting.as_mut().unwrap().text = TextEdit::new("  The best page ");
        s.note_written();
        assert_eq!(s.mark_of(1, id).unwrap().note, "The best page");
        s.toggle_mark();
        assert!(s.noting.is_some() && s.marks().len() == 1);
        s.ask_remove_mark(1, id);
        assert_eq!(s.marks().len(), 1, "it asks first");
        s.confirmed();
        assert!(s.marks().is_empty());
    }

    #[test]
    fn looking_at_a_bookmark_keeps_the_place() {
        let mut s = reading(&[(800, 1200); 3], ReadMode::Manga);
        s.go_to_page(1);
        s.toggle_mark();
        let id = s.mark_here().unwrap().id;
        s.close_reader();
        let far = Place { chapter: 3, number: 3.0, page: 2, pages: 9, ..Default::default() };
        s.records.get_mut(&1).unwrap().last = Some(far.clone());
        s.open_mark(1, id);
        list(&mut s, &[(800, 1200); 3]);
        assert_eq!(s.reading.as_ref().unwrap().page.get(), 1);
        s.turn_page(1);
        s.close_reader();
        assert_eq!(s.record(1).unwrap().last, Some(far));
        s.open_mark(1, id);
        list(&mut s, &[(800, 1200); 3]);
        s.turn_chapter(1);
        list(&mut s, &[(800, 1200); 3]);
        assert_eq!(s.record(1).unwrap().last.as_ref().unwrap().page, 0, "another chapter is reading again");
    }
}
