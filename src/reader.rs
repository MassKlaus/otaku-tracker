//! The open chapter: which page is on screen, the pages that are ready, and moving through them.
//!
//! The reader keeps its place as a page and a distance down that page's own image, never as a
//! distance down the strip, so nothing jumps when a page above turns out taller than expected or
//! the zoom changes.

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use rune::Pixels;

use crate::app::{Screen, State};
use crate::bridge::Trouble;
use crate::cache::{self, ChapterPage, now_ms};
use crate::debug;
use crate::fetch::{Pages, Wanted};
use crate::model::{Chapter, Manga};
use crate::reader_loader::{LoaderSpec, ReaderLoader};
use crate::settings::Zoom;
use crate::store::{Place, ReadMode};

/// The tallest texture the reader makes; every graphics card takes 4096.
pub const TILE_HEIGHT: u32 = 4096;

/// Tiles made for a page whose height is not known yet: room for 98,000 pixels.
const SPARE_TILES: usize = 24;

/// The height of what comes after the last page of a strip.
pub const STRIP_END: f32 = 220.0;

/// The widest a strip is at 100%. Webtoons are drawn about this wide.
const STRIP_WIDTH: f32 = 800.0;

/// How much picture is kept decoded ahead of the page on screen, and behind it.
const AHEAD_BYTES: u64 = 320 << 20;
const BEHIND_BYTES: u64 = 120 << 20;
const AHEAD_PAGES: usize = 10;
/// The same for the chapter after the open one, while it waits below it.
const WAITING_BYTES: u64 = 96 << 20;

/// The next chapter is fetched once this few pages are left, or this few screens of a strip.
const PAGES_LEFT: usize = 5;
const SCREENS_LEFT: f32 = 6.0;

/// A page's picture, cut into tiles small enough for any graphics card. Some sites serve a whole
/// chapter as one image 20,000 pixels tall.
#[derive(Clone)]
pub struct PagePixels {
    pub tiles: Vec<Pixels>,
    /// How many tiles the page uses; the rest are spare for when its height wasn't known.
    needed: usize,
}

impl PagePixels {
    pub fn new(height: u32) -> Self {
        let needed = if height == 0 { SPARE_TILES } else { height.div_ceil(TILE_HEIGHT) as usize };
        PagePixels { tiles: (0..needed).map(|_| Pixels::new()).collect(), needed }
    }

    fn set_needed(&mut self, height: u32) {
        self.needed = (height.div_ceil(TILE_HEIGHT) as usize).clamp(1, self.tiles.len());
    }

    pub fn ready(&self) -> bool {
        self.tiles.iter().take(self.needed).all(|tile| tile.size().0 > 0)
    }
}

/// Hands a decoded page to its tiles. `rgba` holds `w * h * 4` bytes, top row first.
pub fn fill_tiles(pixels: &PagePixels, w: u32, h: u32, rgba: &[u8]) {
    let rows_of_tile = TILE_HEIGHT as usize * w as usize * 4;
    for (tile, rows) in pixels.tiles.iter().zip(rgba.chunks(rows_of_tile)) {
        tile.set(w, (rows.len() / (w as usize * 4)) as u32, rows.to_vec());
    }
    debug_assert_eq!(rgba.len(), w as usize * h as usize * 4);
}

pub enum Opening {
    /// Its list of pages is on its way.
    Listing,
    Ready,
    Failed(Trouble),
}

/// Where to start in a chapter.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Start {
    Page(usize, f32),
    LastPage,
}

pub struct Reading {
    pub session: u64,
    pub series: i64,
    pub chapter: Chapter,
    pub key: String,
    pub opening: Opening,
    start: Start,
    /// The page on screen, or the one at the top of it in a strip. One past the last page is the
    /// card that ends a chapter read page by page.
    pub page: Cell<usize>,
    /// How far down that page the screen starts, in the image's own pixels.
    pub native: Cell<f32>,
    /// How far down to go once the page's height is known, 0 to 1.
    within: f32,
    /// The bottom of the strip is on screen.
    pub at_end: Cell<bool>,
    /// The room between the pages of a strip, in points.
    pub gap: Cell<f32>,
    /// The size of each page, or zeros until it is known.
    pub sizes: Vec<(u32, u32)>,
    pub pixels: Vec<PagePixels>,
    pub failed: HashMap<usize, String>,
    loader: Option<ReaderLoader>,
    /// The page the loader was last asked for pages around.
    asked_around: Cell<usize>,
    /// How far an enlarged page is moved, in points.
    pub pan: [f32; 2],
    /// Wheel travel that hasn't turned a page yet, and when a page was last turned.
    turning: f32,
    turned: u64,
    saved: Option<(usize, f32, bool)>,
    /// The chapter that was scrolled out of into this one, and the one that is ready to go on to.
    /// In a strip they are drawn above and below this one, so scrolling never stops between them.
    pub before: Option<Box<Reading>>,
    pub after: Option<Box<Reading>>,
    /// It isn't the open chapter yet, but waits below it.
    waiting: bool,
    /// The strip this chapter is part of, and how far down that strip it begins. Chapters that are
    /// scrolled through share one, so what moves on screen goes on moving from one to the next.
    pub run: u64,
    pub base: f32,
    /// How wide the pictures of the strip are, for showing them at their own size.
    pub native_width: Cell<u32>,
    /// It was opened to look at a bookmark, so the series is still read to where it was.
    pub visiting: bool,
    cancel: Arc<AtomicBool>,
}

impl Drop for Reading {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl Reading {
    fn new(session: u64, series: i64, chapter: Chapter, key: String, start: Start) -> Self {
        Reading {
            session,
            series,
            chapter,
            key,
            opening: Opening::Listing,
            start,
            page: Cell::new(0),
            native: Cell::new(0.0),
            within: 0.0,
            at_end: Cell::new(false),
            gap: Cell::new(0.0),
            sizes: Vec::new(),
            pixels: Vec::new(),
            failed: HashMap::new(),
            loader: None,
            asked_around: Cell::new(usize::MAX),
            pan: [0.0; 2],
            turning: 0.0,
            turned: 0,
            saved: None,
            before: None,
            after: None,
            waiting: false,
            run: session,
            base: 0.0,
            native_width: Cell::new(0),
            visiting: false,
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn count(&self) -> usize {
        self.sizes.len()
    }

    /// The size of a page, or a guess while it isn't known.
    pub fn size(&self, page: usize) -> (u32, u32) {
        size_or_guess(self.sizes.get(page))
    }

    fn bytes(&self, page: usize) -> u64 {
        let (w, h) = self.size(page);
        u64::from(w) * u64::from(h) * 4
    }

    /// The pages worth keeping decoded: a few either side, fewer when they are huge.
    fn wanted(&self) -> std::ops::RangeInclusive<usize> {
        let last = self.count().saturating_sub(1);
        let page = self.page.get().min(last);
        let (mut from, mut to) = (page, page);
        let mut bytes = 0;
        let most = if self.waiting { WAITING_BYTES } else { AHEAD_BYTES };
        while to < last && to < page + AHEAD_PAGES && (to == page || bytes < most) {
            to += 1;
            bytes += self.bytes(to);
        }
        bytes = 0;
        while from > 0 && (from == page || bytes < BEHIND_BYTES) {
            from -= 1;
            bytes += self.bytes(from);
        }
        from..=to
    }

    /// Asks for the pages around the one on screen, once for each page that is reached. The view
    /// may call it: it changes nothing the view shows.
    pub fn ask_around(&self) {
        let page = self.page.get();
        if self.asked_around.replace(page) != page {
            self.ask();
        }
    }

    fn ask(&self) {
        let Some(loader) = &self.loader else { return };
        loader.set_focus(self.page.get().min(self.count().saturating_sub(1)));
        for page in self.wanted() {
            if !self.failed.contains_key(&page) {
                loader.request(page, self.pixels[page].clone());
            }
        }
    }

    fn drop_far_pages(&mut self) {
        let wanted = self.wanted();
        for page in 0..self.count() {
            let near = page + 2 >= *wanted.start() && page <= wanted.end() + 2;
            if !near && self.pixels[page].ready() {
                self.pixels[page] = PagePixels::new(self.sizes[page].1);
            }
        }
    }

    /// How far down the strip the screen starts, at a strip `width` points wide.
    pub fn strip_offset(&self, width: f32) -> f32 {
        self.offset_at(self.page.get(), self.native.get(), width)
    }

    /// How far down the strip a place is, `within` being a share of its page.
    pub fn offset_of(&self, page: usize, within: f32, width: f32) -> f32 {
        self.offset_at(page, within * self.size(page).1 as f32, width)
    }

    fn offset_at(&self, page: usize, native: f32, width: f32) -> f32 {
        let page = page.min(self.count().saturating_sub(1));
        let above: f32 = self.sizes[..page].iter().map(|s| display_height(s, width)).sum();
        let (w, h) = self.size(page);
        let gap = self.gap.get();
        // Past the last page is the chapter's end, which is scrolled through as well.
        let end = if page + 1 >= self.count() { STRIP_END } else { 0.0 };
        let most = width * h as f32 / w as f32 + gap + end;
        above + gap * page as f32 + (native * width / w as f32).clamp(0.0, most)
    }

    /// How long the chapter is in a strip `width` points wide, with its end.
    pub fn strip_length(&self, width: f32) -> f32 {
        let pages: f32 = self.sizes.iter().map(|size| display_height(size, width) + self.gap.get()).sum();
        pages + STRIP_END
    }

    pub fn is_ready(&self) -> bool {
        matches!(self.opening, Opening::Ready) && self.count() > 0
    }

    /// The chapter below this one, once its pages are known.
    pub fn below(&self) -> Option<&Reading> {
        self.after.as_deref().filter(|after| after.is_ready())
    }

    /// Whether a page is drawn, or won't be.
    pub fn is_settled(&self, page: usize) -> bool {
        self.pixels[page].ready() || self.failed.contains_key(&page)
    }

    /// Whether everything on a screen `height` points tall is drawn, in a strip `width` wide.
    pub fn is_drawn(&self, width: f32, height: f32) -> bool {
        let bottom = self.strip_offset(width) + height;
        let first = self.page.get().min(self.count().saturating_sub(1));
        let own = (first..self.count())
            .take_while(|page| *page == first || self.offset_at(*page, 0.0, width) < bottom)
            .all(|page| self.is_settled(page));
        let left = bottom - self.strip_length(width);
        own && self.below().is_none_or(|below| {
            (0..below.count())
                .take_while(|page| below.offset_at(*page, 0.0, width) < left)
                .all(|page| below.is_settled(page))
        })
    }

    /// Puts the top of the screen `offset` points down the strip.
    pub fn place_at(&self, offset: f32, width: f32) {
        let mut y = 0.0;
        for (page, size) in self.sizes.iter().enumerate() {
            let height = display_height(size, width) + self.gap.get();
            let last = page + 1 == self.count();
            if offset < y + height || last {
                let (w, _) = size_or_guess(Some(size));
                let most = if last { height + STRIP_END } else { height };
                self.page.set(page);
                self.native.set((offset - y).clamp(0.0, most) * w as f32 / width);
                return;
            }
            y += height;
        }
    }

    /// Notes whether the strip is at its end, for a strip that scrolls as far as `max`. While the
    /// height of the last page is only guessed, there is no telling.
    pub fn note_end(&self, offset: f32, max: f32) {
        let last = self.count().saturating_sub(1);
        let known = self.sizes.last().is_some_and(|size| size.0 > 0) || self.failed.contains_key(&last);
        self.at_end.set(known && offset + STRIP_END >= max);
    }

    pub fn within(&self) -> f32 {
        (self.native.get() / self.size(self.page.get()).1 as f32).min(1.0)
    }

    /// The first and the last page on screen, reading page by page. In `pairs` the cover is alone,
    /// and so is a picture that is drawn over two pages.
    pub fn spread(&self, pairs: bool) -> (usize, usize) {
        let page = self.page.get();
        if !pairs || page == 0 || page >= self.count() {
            return (page, page);
        }
        let wide = |page: usize| self.size(page).0 > self.size(page).1;
        let mut first = 1;
        loop {
            let last = if wide(first) || first + 1 >= self.count() || wide(first + 1) { first } else { first + 1 };
            if page <= last {
                return (first, last);
            }
            first = last + 1;
        }
    }
}

fn size_or_guess(size: Option<&(u32, u32)>) -> (u32, u32) {
    match size {
        Some((w, h)) if *w > 0 && *h > 0 => (*w, *h),
        _ => (800, 1200),
    }
}

/// How tall a page is on screen in a strip `width` points wide.
pub fn display_height(size: &(u32, u32), width: f32) -> f32 {
    let (w, h) = size_or_guess(Some(size));
    width * h as f32 / w as f32
}

/// How wide a strip is, in a window with `room` points for it.
pub fn strip_width(zoom: Zoom, room: f32, native: u32, scale: f32) -> f32 {
    match zoom {
        Zoom::Factor(z) => (room.min(STRIP_WIDTH) * z).clamp(120.0, room.max(120.0)),
        Zoom::Original => (native as f32 / scale.max(0.5)).clamp(120.0, room.max(120.0)),
    }
}

impl State {
    /// The layout the open series is read in.
    pub fn mode(&self) -> ReadMode {
        let series = self.reading.as_ref().map(|r| r.series);
        series.and_then(|id| self.record(id)).and_then(|r| r.mode).unwrap_or(self.settings.mode)
    }

    /// Opens a series where it was left, or at its first chapter.
    pub fn continue_reading(&mut self, series: i64) {
        let Some(record) = self.records.get(&series) else { return };
        let Some((chapter, page)) = record.resume() else {
            let first = record.chapters().first().map(|c| c.id);
            match first {
                Some(_) if record.last.is_some() => {
                    self.open_series(series);
                    self.say("You have read every chapter that is out");
                }
                Some(chapter) => self.open_chapter(series, chapter, Start::Page(0, 0.0)),
                None => self.open_series(series),
            }
            return;
        };
        let within = record.last.as_ref().filter(|p| p.chapter == chapter && !p.done);
        let within = within.map_or(0.0, |p| p.within);
        self.open_chapter(series, chapter, Start::Page(page, within));
    }

    /// Opens a chapter where it was left if it is the one last read, else at its start.
    pub fn read_chapter(&mut self, series: i64, chapter: i64) {
        let place = self.record(series).and_then(|r| r.last.as_ref());
        let start = match place.filter(|p| p.chapter == chapter && !p.done) {
            Some(place) => Start::Page(place.page, place.within),
            None => Start::Page(0, 0.0),
        };
        self.open_chapter(series, chapter, start);
    }

    pub fn open_chapter(&mut self, series: i64, chapter: i64, start: Start) {
        let Some(reading) = self.begin_chapter(series, chapter, start) else { return };
        if let Some(before) = self.reading.take().and_then(|mut r| r.before.take()) {
            self.leave_chapter(*before);
        }
        self.reading = Some(reading);
        self.go(Screen::Reader);
        self.play_for_reading();
        self.find_genres(series);
        self.fetch_ahead();
    }

    /// Queues the chapters after the open one, when the settings ask for some.
    fn fetch_ahead(&mut self) {
        let Some((series, chapter)) = self.reading.as_ref().map(|r| (r.series, r.chapter.id)) else { return };
        let ahead = self.chapters_ahead(series, chapter);
        if !ahead.is_empty() {
            self.download_quietly(series, &ahead);
        }
    }

    /// The open chapter or one beside it, by its session.
    fn reading_of(&mut self, session: u64) -> Option<&mut Reading> {
        let open = self.reading.as_mut()?;
        if open.session == session {
            return Some(open);
        }
        let beside = [open.before.as_deref_mut(), open.after.as_deref_mut()];
        beside.into_iter().flatten().find(|r| r.session == session)
    }

    /// Starts getting a chapter. What arrives finds it by its session.
    fn begin_chapter(&mut self, series: i64, chapter: i64, start: Start) -> Option<Reading> {
        let record = self.records.get(&series)?;
        let chapter = record.manga.chapter(chapter).cloned()?;
        let wanted = Wanted::new(&record.manga, &chapter);
        let session = self.next_id();
        let reading = Reading::new(session, series, chapter, wanted.key.clone(), start);
        let cancel = Arc::clone(&reading.cancel);
        debug::event("chapter_open", serde_json::json!({"key": wanted.key, "session": session}));
        let (days, retries) = (self.settings.read_cache_days, self.settings.retries);
        self.task(
            move |bridge| {
                let key = wanted.key.clone();
                if let Some(whole) = cache::load_complete(&key, days) {
                    return Ok((None, whole.pages));
                }
                match Pages::list(bridge, wanted, retries, Some(&cancel)) {
                    Ok((source, pages)) => Ok((Some(source), pages)),
                    // An old copy is better than none, such as when there is no connection.
                    Err(e) => match cache::load_manifest(&key).filter(|c| c.is_complete()) {
                        Some(old) => Ok((None, old.pages)),
                        None => Err(e),
                    },
                }
            },
            move |s, answer| {
                match answer {
                    Ok((source, pages)) => s.chapter_listed(session, source, &pages),
                    Err(e) => {
                        if let Some(reading) = s.reading_of(session) {
                            reading.opening = Opening::Failed(e);
                        }
                    }
                }
            },
        );
        Some(reading)
    }

    /// The pages of a chapter are known, and start arriving.
    pub fn chapter_listed(&mut self, session: u64, source: Option<Pages>, pages: &[ChapterPage]) {
        let handle = self.handle.clone();
        let Some(reading) = self.reading_of(session) else { return };
        reading.sizes = pages.iter().map(|p| (p.w, p.h)).collect();
        reading.pixels = pages.iter().map(|p| PagePixels::new(p.h)).collect();
        reading.failed.clear();
        reading.opening = Opening::Ready;
        reading.asked_around.set(usize::MAX);
        let last = pages.len().saturating_sub(1);
        let (page, within) = match reading.start {
            Start::Page(page, within) => (page.min(last), within),
            Start::LastPage => (last, 0.0),
        };
        reading.page.set(page);
        reading.within = within;
        if reading.sizes[page].1 > 0 {
            reading.native.set(within * reading.sizes[page].1 as f32);
            reading.within = 0.0;
        }
        let spec = LoaderSpec { session: reading.session, key: reading.key.clone(), pages: source };
        reading.loader = handle.map(|handle| ReaderLoader::start(spec, Some(handle)));
        reading.ask();
        if !reading.waiting {
            self.record_place();
        }
    }

    /// A page is decoded and in its tiles.
    pub fn page_loaded(&mut self, session: u64, page: usize, w: u32, h: u32) {
        let Some(reading) = self.reading_of(session) else { return };
        if page >= reading.count() {
            return;
        }
        reading.failed.remove(&page);
        reading.sizes[page] = (w, h);
        reading.pixels[page].set_needed(h);
        if page == reading.page.get() && reading.within > 0.0 {
            reading.native.set(reading.within * h as f32);
            reading.within = 0.0;
        }
        reading.drop_far_pages();
        reading.ask();
    }

    pub fn page_failed(&mut self, session: u64, page: usize, error: String) {
        debug::event("page_failed", serde_json::json!({"page": page, "error": error}));
        if let Some(reading) = self.reading_of(session) {
            reading.failed.insert(page, error);
        }
    }

    pub fn retry_page(&mut self, session: u64, page: usize) {
        let Some(reading) = self.reading_of(session).filter(|r| page < r.count()) else { return };
        reading.failed.remove(&page);
        if let Some(loader) = &reading.loader {
            loader.retry(page, reading.pixels[page].clone());
        }
    }

    /// Drops what is stored of the open chapter and gets it again, or tries again after it
    /// couldn't be opened.
    pub fn reload_chapter(&mut self) {
        let mode = self.mode();
        let Some(mut reading) = self.reading.take() else { return };
        if let Some(before) = reading.before.take() {
            self.leave_chapter(*before);
        }
        let start = match reading.opening {
            Opening::Ready if mode.is_strip() => {
                Start::Page(reading.page.get(), reading.within())
            }
            Opening::Ready => Start::Page(reading.page.get(), 0.0),
            _ => reading.start,
        };
        if matches!(reading.opening, Opening::Ready) {
            cache::forget_chapter(&reading.key);
        }
        let visiting = reading.visiting;
        self.open_chapter(reading.series, reading.chapter.id, start);
        if let Some(reading) = &mut self.reading {
            reading.visiting = visiting;
        }
    }

    pub fn close_reader(&mut self) {
        self.record_place();
        self.stop_with_reading();
        self.auto = None;
        // What is done until the next chapter is opened isn't reading.
        self.active_at = 0;
        self.save_log();
        let series = self.reading.take().map(|mut r| {
            if let Some(before) = r.before.take() {
                self.leave_chapter(*before);
            }
            r.series
        });
        // The series' own page is what is behind a chapter, wherever it was opened from.
        self.screen = self.trail.pop().unwrap_or(Screen::Home);
        if let Some(id) = series {
            self.save_record(id);
        }
        self.rescan_cache();
    }

    /// Remembers where reading is, and that the chapter is read once its end was on screen.
    pub fn record_place(&mut self) {
        let (strip, pairs) = (self.mode().is_strip(), self.mode().is_pairs());
        let Some(reading) = &mut self.reading else { return };
        if !matches!(reading.opening, Opening::Ready) || reading.count() == 0 {
            return;
        }
        self.prepare_next();
        let now = now_ms();
        self.note_reading(now);
        let Some(reading) = &mut self.reading else { return };
        if reading.visiting {
            return;
        }
        let last = reading.count() - 1;
        let page = reading.page.get().min(last);
        let done = if strip { reading.at_end.get() } else { reading.spread(pairs).1 >= last };
        let within = if strip && !done { reading.within() } else { 0.0 };
        let place = (page, within, done);
        // Moving less than a screen or so within a tall page isn't worth a write.
        let tall = reading.size(page).1 as f32;
        let same = |old: (usize, f32, bool)| {
            old.0 == page && old.2 == done && (old.1 - within).abs() * tall < 600.0
        };
        if reading.saved.is_some_and(same) {
            return;
        }
        reading.saved = Some(place);
        let (series, chapter) = (reading.series, reading.chapter.clone());
        let pages = reading.count();
        let Some(record) = self.records.get_mut(&series) else { return };
        // Looking back at a chapter that was read doesn't undo having read it.
        let was_done = record.last.as_ref().is_some_and(|p| p.chapter == chapter.id && p.done);
        record.last = Some(Place {
            chapter: chapter.id,
            label: chapter.label(),
            number: chapter.real_number(),
            page,
            pages,
            within,
            done: done || (was_done && page == last),
            at: now,
        });
        record.fresh.remove(&chapter.id);
        if done && record.read.insert(chapter.id) {
            self.note_finished(now);
        }
        self.save_record(series);
        self.save_log();
    }

    /// Gets the next chapter once the end of this one is near, so it is there to go on to.
    fn prepare_next(&mut self) {
        let strip = self.mode().is_strip();
        let Some(reading) = &self.reading else { return };
        if reading.after.is_some() {
            return;
        }
        let few = reading.page.get() + PAGES_LEFT >= reading.count();
        let width = self.strip_width.get();
        let left = || reading.strip_length(width) - reading.strip_offset(width);
        if !few && !(strip && left() < (SCREENS_LEFT + 1.0) * self.strip_height.get()) {
            return;
        }
        let series = reading.series;
        let Some(next) = self.neighbour(1) else { return };
        let Some(mut after) = self.begin_chapter(series, next.id, Start::Page(0, 0.0)) else { return };
        after.waiting = true;
        if let Some(reading) = &mut self.reading {
            after.gap.set(reading.gap.get());
            reading.after = Some(Box::new(after));
        }
    }

    /// Deletes a chapter that is behind the reader now, when the settings say so.
    fn leave_chapter(&mut self, left: Reading) {
        let was_read = self.record(left.series).is_some_and(|r| r.is_read(left.chapter.id));
        if was_read && self.settings.auto_delete_read {
            let key = left.key.clone();
            self.task(move |_| cache::forget_chapter(&key), |s, ()| s.rescan_cache());
        }
    }

    /// Scrolls out of the open chapter into the one below it.
    fn flow_on(&mut self) {
        let width = self.strip_width.get();
        if let Some(reading) = &self.reading {
            // It was scrolled through to its very end.
            reading.place_at(f32::MAX, width);
            reading.at_end.set(true);
        }
        self.record_place();
        let Some(mut old) = self.reading.take() else { return };
        let Some(mut next) = old.after.take() else {
            self.reading = Some(old);
            return;
        };
        let left = old.before.take();
        next.waiting = false;
        next.run = old.run;
        next.base = old.base + old.strip_length(width);
        next.native_width.set(old.native_width.get());
        next.asked_around.set(usize::MAX);
        old.saved = None;
        next.before = Some(Box::new(old));
        debug::event("chapter_flow", serde_json::json!({"key": next.key, "session": next.session}));
        self.reading = Some(*next);
        if let Some(left) = left {
            self.leave_chapter(*left);
        }
        self.fetch_ahead();
    }

    /// Scrolls back up into the chapter above the open one.
    fn flow_back(&mut self) {
        let width = self.strip_width.get();
        let Some(mut old) = self.reading.take() else { return };
        let Some(mut above) = old.before.take() else {
            self.reading = Some(old);
            return;
        };
        above.base = old.base - above.strip_length(width);
        above.native_width.set(old.native_width.get());
        above.asked_around.set(usize::MAX);
        old.after = None;
        old.waiting = true;
        old.saved = None;
        old.page.set(0);
        old.native.set(0.0);
        above.after = Some(Box::new(old));
        self.reading = Some(*above);
    }

    // --- moving --------------------------------------------------------------------------------

    /// The chapter before (-1) or after (1) the open one.
    pub fn neighbour(&self, by: isize) -> Option<Chapter> {
        self.neighbour_of(self.reading.as_ref()?, by)
    }

    pub fn neighbour_of(&self, reading: &Reading, by: isize) -> Option<Chapter> {
        let record = self.record(reading.series)?;
        // The open chapter may be of another translation than the one that is chosen.
        let list = record.manga.chapters.iter().filter(|c| c.branch == reading.chapter.branch);
        let list: Vec<&Chapter> = list.collect();
        let at = list.iter().position(|c| c.id == reading.chapter.id)?;
        list.get(at.checked_add_signed(by)?).map(|c| (*c).clone())
    }

    pub fn turn_chapter(&mut self, by: isize) {
        let Some(next) = self.neighbour(by) else {
            self.say(if by > 0 { "That was the latest chapter" } else { "This is the first chapter" });
            return;
        };
        self.record_place();
        let Some(series) = self.reading.as_ref().map(|r| r.series) else { return };
        if by > 0 {
            let waits = |r: &Reading| r.chapter.id == next.id && !matches!(r.opening, Opening::Failed(_));
            let Some(mut old) = self.reading.take() else { return };
            let ready = old.after.take().filter(|r| waits(r));
            if let Some(before) = old.before.take() {
                self.leave_chapter(*before);
            }
            self.leave_chapter(old);
            if let Some(mut ready) = ready {
                ready.waiting = false;
                ready.asked_around.set(usize::MAX);
                self.reading = Some(*ready);
                self.play_for_reading();
                self.fetch_ahead();
                self.record_place();
                return;
            }
        }
        let start = if by < 0 && !self.mode().is_strip() {
            Start::LastPage
        } else {
            Start::Page(0, 0.0)
        };
        self.open_chapter(series, next.id, start);
    }

    /// Goes a page forward or back, and on to the next chapter past the end.
    pub fn turn_page(&mut self, by: isize) {
        let pairs = self.mode().is_pairs();
        let Some(reading) = &mut self.reading else { return };
        if !matches!(reading.opening, Opening::Ready) {
            return;
        }
        reading.pan = [0.0; 2];
        reading.turning = 0.0;
        self.reader_bars = false;
        // Two pages side by side are turned together.
        let (first, last) = reading.spread(pairs);
        let next = if by > 0 { Some(last + 1) } else { first.checked_sub(1) };
        match next {
            // One past the last page is the card that ends the chapter.
            Some(next) if next <= reading.count() => {
                reading.page.set(next);
                reading.native.set(0.0);
                reading.ask_around();
                self.record_place();
            }
            Some(_) => self.turn_chapter(1),
            None => self.turn_chapter(-1),
        }
    }

    pub fn go_to_page(&mut self, page: usize) {
        let Some(reading) = &mut self.reading else { return };
        reading.page.set(page.min(reading.count().saturating_sub(1)));
        reading.native.set(0.0);
        reading.pan = [0.0; 2];
        reading.ask_around();
        self.record_place();
    }

    /// Moves the strip by some points.
    pub fn scroll_by(&mut self, dy: f32) {
        let width = self.strip_width.get();
        let Some(reading) = self.reading.as_ref().filter(|r| r.count() > 0) else { return };
        let least = reading.before.as_ref().map_or(0.0, |above| -above.strip_length(width));
        let to = (reading.strip_offset(width) + dy).clamp(least, self.strip_reach().max(least));
        self.scroll_to(to);
        self.reader_bars = false;
        self.hold_auto();
    }

    /// Moves the strip to a share of its length.
    pub fn scroll_to_share(&mut self, share: f32) {
        self.scroll_to(share.clamp(0.0, 1.0) * self.strip_max.get());
    }

    /// How far down the strip goes: to the end of the open chapter, or on into the next one once
    /// that is there.
    pub fn strip_reach(&self) -> f32 {
        let max = self.strip_max.get();
        let Some(reading) = &self.reading else { return max };
        let (width, height) = (self.strip_width.get(), self.strip_height.get());
        reading.below().map_or(max, |below| {
            reading.strip_length(width) + (below.strip_length(width) - height).max(0.0)
        })
    }

    /// Puts the top of the screen `offset` points down the open chapter. Past its end that is in
    /// the next chapter, and above its start in the one before, which is then the open one.
    pub fn scroll_to(&mut self, offset: f32) {
        let (width, height) = (self.strip_width.get(), self.strip_height.get());
        let Some(reading) = self.reading.as_ref().filter(|r| r.count() > 0) else { return };
        let length = reading.strip_length(width);
        let mut offset = offset;
        if offset >= length && reading.below().is_some() {
            offset -= length;
            self.flow_on();
        } else if let Some(above) = reading.before.as_ref().filter(|_| offset < 0.0) {
            offset += above.strip_length(width);
            self.flow_back();
        }
        let Some(reading) = &self.reading else { return };
        // The view works this out as well, but the open chapter may just have become another.
        if reading.before.is_some() || reading.after.is_some() {
            self.strip_max.set((reading.strip_length(width) - height).max(0.0));
        }
        reading.place_at(offset, self.strip_width.get());
        reading.note_end(offset, self.strip_max.get());
        reading.ask_around();
        self.record_place();
    }

    /// Moves an enlarged page, and turns it once its edge is reached. `x` and `y` are the least
    /// and the most it can be moved.
    pub fn pan_or_turn(&mut self, dx: f32, dy: f32, x: [f32; 2], y: [f32; 2]) {
        const TO_TURN: f32 = 80.0;
        let Some(reading) = &mut self.reading else { return };
        let old = reading.pan;
        reading.pan[0] = (old[0] + dx).clamp(x[0], x[1]);
        reading.pan[1] = (old[1] + dy).clamp(y[0], y[1]);
        if reading.pan != old || dy == 0.0 {
            reading.turning = 0.0;
            return;
        }
        // One flick of a trackpad is many small events, and should turn one page.
        if now_ms() - reading.turned < 280 {
            return;
        }
        if reading.turning * dy > 0.0 {
            reading.turning = 0.0;
        }
        reading.turning -= dy;
        if reading.turning.abs() >= TO_TURN {
            let by = if reading.turning > 0.0 { 1 } else { -1 };
            reading.turned = now_ms();
            self.turn_page(by);
        }
    }

    pub fn set_mode(&mut self, mode: ReadMode) {
        if self.mode() == mode {
            return;
        }
        if let Some(reading) = &mut self.reading {
            let last = reading.count().saturating_sub(1);
            reading.page.set(reading.page.get().min(last));
            reading.pan = [0.0; 2];
            reading.at_end.set(false);
        }
        // What is above only means something in a strip that was scrolled there.
        if let Some(before) = self.reading.as_mut().and_then(|r| r.before.take()) {
            self.leave_chapter(*before);
        }
        // A series keeps the layout it was given; the settings hold the one for new series.
        let series = self.reading.as_ref().map(|r| r.series);
        if let Some(record) = series.and_then(|id| self.records.get_mut(&id)) {
            record.mode = Some(mode);
        }
    }

    pub fn set_zoom(&mut self, zoom: Zoom) {
        self.settings.zoom = zoom;
        if let Some(reading) = &mut self.reading {
            reading.pan = [0.0; 2];
        }
        self.save_settings();
    }

    fn chapters_ahead(&self, series: i64, chapter: i64) -> Vec<Chapter> {
        let ahead = self.settings.download_ahead;
        let Some(record) = self.record(series).filter(|_| ahead > 0) else { return Vec::new() };
        let chapters = record.chapters();
        let at = chapters.iter().position(|c| c.id == chapter).map_or(chapters.len(), |at| at + 1);
        chapters.into_iter().skip(at).take(ahead).cloned().collect()
    }

    /// Adds chapters to the queue without a word about it.
    fn download_quietly(&mut self, series: i64, chapters: &[Chapter]) {
        let Some(manga) = self.record(series).map(|r| r.manga.seed()) else { return };
        if self.downloads.enqueue(&manga, chapters, false) > 0 {
            if let Some(record) = self.records.get_mut(&series) {
                record.downloads = true;
            }
            self.queue = self.downloads.snapshot();
            self.save_queue();
        }
    }

    /// Reads a downloaded chapter, even when its series is no longer known.
    pub fn read_download(&mut self, key: &str) {
        let Some(stored) = self.cache.downloaded.iter().find(|c| c.url == key).cloned() else { return };
        let Some(chapter) = stored.chapter.clone() else { return };
        let id = stored.series_id;
        let record = self.records.entry(id).or_insert_with(|| {
            crate::store::Record::new(Manga {
                id,
                source: stored.source.clone(),
                title: stored.series.clone(),
                ..Default::default()
            })
        });
        if record.manga.chapter(chapter.id).is_none() {
            record.manga.chapters.push(chapter.clone());
            record.manga.chapters.sort_by(|a, b| a.real_number().total_cmp(&b.real_number()));
        }
        self.read_chapter(id, chapter.id);
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A state with a series of `chapters` chapters, and the second open with some pages.
    pub fn reading(sizes: &[(u32, u32)], mode: ReadMode) -> State {
        let mut s = State::empty();
        let chapters = (1..=3)
            .map(|n| Chapter { id: n, number: n as f64, url: format!("/{n}"), ..Default::default() })
            .collect();
        s.remember(Manga { id: 1, source: "X".into(), title: "T".into(), chapters, ..Default::default() });
        s.settings.mode = mode;
        s.open_chapter(1, 2, Start::Page(0, 0.0));
        list(&mut s, sizes);
        s
    }

    pub fn list(s: &mut State, sizes: &[(u32, u32)]) {
        let pages: Vec<ChapterPage> = sizes
            .iter()
            .enumerate()
            .map(|(i, (w, h))| ChapterPage { file: cache::page_file(i), w: *w, h: *h })
            .collect();
        let session = s.reading.as_ref().unwrap().session;
        s.chapter_listed(session, None, &pages);
    }

    fn loaded(s: &mut State, page: usize, w: u32, h: u32) {
        let session = s.reading.as_ref().unwrap().session;
        s.page_loaded(session, page, w, h);
    }

    /// The pages of the chapter that waits below the open one are known.
    pub fn list_next(s: &mut State, sizes: &[(u32, u32)]) {
        let session = s.reading.as_ref().unwrap().after.as_ref().expect("the next one is on its way").session;
        let page = |(i, (w, h)): (usize, &(u32, u32))| ChapterPage { file: cache::page_file(i), w: *w, h: *h };
        let pages: Vec<ChapterPage> = sizes.iter().enumerate().map(page).collect();
        s.chapter_listed(session, None, &pages);
    }

    /// The open chapter, and how far down it the screen is.
    fn at(s: &State) -> (i64, f32) {
        let reading = s.reading.as_ref().unwrap();
        (reading.chapter.id, reading.strip_offset(s.strip_width.get()))
    }

    #[test]
    fn a_strip_goes_on_into_the_next_chapter_and_back() {
        let mut s = reading(&[(800, 1000); 20], ReadMode::Webtoon);
        s.strip_width.set(800.0);
        s.strip_height.set(700.0);
        s.strip_max.set(19_520.0);
        s.scroll_by(5000.0);
        assert!(s.reading.as_ref().unwrap().after.is_none(), "the end is far off");
        s.scroll_by(10_500.0);
        assert!(s.reading.as_ref().unwrap().after.is_some(), "it is fetched before the end");
        s.scroll_by(9000.0);
        assert_eq!(at(&s), (2, 19_520.0), "it stops while the next isn't there");
        assert_eq!(s.record(1).unwrap().last.as_ref().unwrap().chapter, 2);
        list_next(&mut s, &[(800, 1000); 20]);
        assert_eq!(at(&s), (2, 19_520.0));
        s.scroll_by(600.0);
        assert_eq!(at(&s), (2, 20_120.0), "the end is scrolled through");
        s.scroll_by(200.0);
        assert_eq!(at(&s), (3, 100.0));
        let open = s.reading.as_ref().unwrap();
        assert_eq!((open.base, open.before.as_ref().unwrap().chapter.id), (20_220.0, 2));
        let record = s.record(1).unwrap();
        assert!(record.is_read(2) && !record.is_read(3));
        assert_eq!(record.resume(), Some((3, 0)));
        s.scroll_by(-300.0);
        assert_eq!(at(&s), (2, 20_020.0));
        assert_eq!(s.reading.as_ref().unwrap().base, 0.0);
        s.scroll_by(300.0);
        assert_eq!(at(&s), (3, 100.0));
        s.scroll_by(f32::MAX);
        assert_eq!(at(&s), (3, 19_520.0), "nothing comes after the latest");
        assert!(s.reading.as_ref().unwrap().after.is_none());
        s.close_reader();
        assert!(s.record(1).unwrap().is_read(3));
    }

    #[test]
    fn a_page_of_the_waiting_chapter_is_its_own() {
        let mut s = reading(&[(800, 1000); 2], ReadMode::Webtoon);
        list_next(&mut s, &[(0, 0); 2]);
        let next = s.reading.as_ref().unwrap().after.as_ref().unwrap().session;
        s.page_loaded(next, 0, 800, 3000);
        s.page_failed(next, 1, "gone".into());
        let open = s.reading.as_ref().unwrap();
        assert!(open.sizes[0] == (800, 1000) && open.failed.is_empty());
        let after = open.after.as_ref().unwrap();
        assert!(after.sizes[0] == (800, 3000) && after.failed.contains_key(&1));
        assert_eq!(s.record(1).unwrap().last.as_ref().unwrap().chapter, 2);
    }

    #[test]
    fn a_button_opens_the_chapter_that_waits() {
        for mode in [ReadMode::Webtoon, ReadMode::Manga] {
            let mut s = reading(&[(800, 1000); 2], mode);
            list_next(&mut s, &[(800, 1000); 3]);
            let next = s.reading.as_ref().unwrap().after.as_ref().unwrap().session;
            s.turn_chapter(1);
            let open = s.reading.as_ref().unwrap();
            assert_eq!((open.session, open.count(), open.page.get()), (next, 3, 0));
            assert!(open.before.is_none() && open.base == 0.0);
            assert_eq!(s.record(1).unwrap().last.as_ref().unwrap().chapter, 3);
        }
    }

    #[test]
    fn a_tall_page_is_cut_into_tiles_a_graphics_card_takes() {
        let pixels = PagePixels::new(9000);
        assert_eq!(pixels.tiles.len(), 3);
        assert!(!pixels.ready());
        fill_tiles(&pixels, 1, 9000, &vec![7; 9000 * 4]);
        assert!(pixels.ready());
        assert_eq!(pixels.tiles[2].size(), (1, 9000 - 2 * 4096));
    }

    #[test]
    fn a_page_of_unknown_height_is_ready_once_its_height_is_known() {
        let mut pixels = PagePixels::new(0);
        fill_tiles(&pixels, 1, 5000, &vec![7; 5000 * 4]);
        assert!(!pixels.ready());
        pixels.set_needed(5000);
        assert!(pixels.ready());
    }

    #[test]
    fn the_strip_holds_still_when_a_page_above_grows() {
        let mut s = reading(&[(0, 0), (800, 1000), (800, 1000)], ReadMode::Webtoon);
        s.strip_width.set(400.0);
        s.strip_max.set(5000.0);
        s.scroll_by(600.0 + 100.0);
        let reading = s.reading.as_ref().unwrap();
        assert_eq!((reading.page.get(), reading.native.get()), (1, 200.0));
        loaded(&mut s, 0, 800, 4000);
        let reading = s.reading.as_ref().unwrap();
        assert_eq!((reading.page.get(), reading.native.get()), (1, 200.0));
        assert_eq!(reading.strip_offset(400.0), 2100.0);
    }

    #[test]
    fn two_pages_are_turned_together_but_not_wide_ones() {
        let tall = (800, 1200);
        let mut s = reading(&[tall, tall, tall, (1600, 1200), tall, tall, tall], ReadMode::MangaPairs);
        let mut seen = Vec::new();
        for _ in 0..5 {
            seen.push(s.reading.as_ref().unwrap().spread(true));
            s.turn_page(1);
        }
        assert_eq!(seen, [(0, 0), (1, 2), (3, 3), (4, 5), (6, 6)]);
        assert!(s.record(1).unwrap().last.as_ref().unwrap().done);
        s.turn_page(-1);
        s.turn_page(-1);
        assert_eq!(s.reading.as_ref().unwrap().spread(true), (4, 5));
    }

    #[test]
    fn a_strip_with_gaps_scrolls_through_them() {
        let mut s = reading(&[(800, 800), (800, 800), (800, 800)], ReadMode::Spaced);
        s.strip_width.set(400.0);
        s.strip_max.set(1500.0);
        s.reading.as_ref().unwrap().gap.set(20.0);
        for step in 1..=100 {
            s.scroll_by(5.0);
            let at = s.reading.as_ref().unwrap().strip_offset(400.0);
            assert!((at - 5.0 * step as f32).abs() < 0.1, "{at} after {step} steps");
        }
        (0..100).for_each(|_| s.scroll_by(-5.0));
        assert!(s.reading.as_ref().unwrap().strip_offset(400.0) < 0.1);
    }

    #[test]
    fn a_chapter_in_one_tall_image_is_not_read_until_its_end() {
        let mut s = reading(&[(800, 20_000)], ReadMode::Webtoon);
        s.strip_width.set(400.0);
        s.strip_max.set(9600.0);
        s.scroll_by(4000.0);
        let place = s.record(1).unwrap().last.clone().unwrap();
        assert!(!place.done && (place.within - 0.4).abs() < 0.01);
        assert_eq!(s.record(1).unwrap().resume(), Some((2, 0)));
        s.scroll_by(9000.0);
        assert!(s.record(1).unwrap().last.as_ref().unwrap().done);
        assert!(s.record(1).unwrap().is_read(2));
        assert_eq!(s.record(1).unwrap().resume(), Some((3, 0)));
    }

    #[test]
    fn a_place_within_a_page_is_found_again() {
        let mut s = reading(&[(800, 20_000)], ReadMode::Webtoon);
        s.strip_width.set(400.0);
        s.strip_max.set(9600.0);
        s.scroll_by(4000.0);
        s.close_reader();
        s.continue_reading(1);
        list(&mut s, &[(0, 0)]);
        loaded(&mut s, 0, 800, 20_000);
        assert_eq!(s.reading.as_ref().unwrap().native.get().round(), 8000.0);
    }

    #[test]
    fn pages_turn_into_the_next_chapter_and_back() {
        let mut s = reading(&[(8, 12); 2], ReadMode::Manga);
        s.turn_page(1);
        assert!(s.record(1).unwrap().is_read(2));
        s.turn_page(1);
        assert_eq!(s.reading.as_ref().unwrap().page.get(), 2, "the card after the last page");
        s.turn_page(1);
        assert_eq!(s.reading.as_ref().unwrap().chapter.id, 3);
        list(&mut s, &[(8, 12); 2]);
        s.turn_page(-1);
        assert_eq!(s.reading.as_ref().unwrap().chapter.id, 2);
        list(&mut s, &[(8, 12); 2]);
        assert_eq!(s.reading.as_ref().unwrap().page.get(), 1, "back at its last page");
    }

    #[test]
    fn closing_the_reader_goes_back_to_where_it_was_opened() {
        let mut s = reading(&[(8, 12)], ReadMode::Comic);
        s.close_reader();
        assert_eq!(s.screen, Screen::Home);
        s.go(Screen::Series(1));
        s.read_chapter(1, 3);
        s.turn_chapter(-1);
        s.back();
        assert_eq!(s.screen, Screen::Series(1));
    }

    #[test]
    fn huge_pages_are_kept_in_smaller_numbers() {
        let s = reading(&[(800, 25_000); 30], ReadMode::Webtoon);
        s.reading.as_ref().unwrap().page.set(10);
        let wanted = s.reading.as_ref().unwrap().wanted();
        assert!(*wanted.end() <= 15 && *wanted.start() >= 7, "{wanted:?}");
        let s = reading(&[(800, 1200); 30], ReadMode::Webtoon);
        assert_eq!(*s.reading.as_ref().unwrap().wanted().end(), 10);
    }

    #[test]
    fn a_wheel_flick_turns_one_page() {
        let mut s = reading(&[(8, 12); 9], ReadMode::Comic);
        for _ in 0..6 {
            s.pan_or_turn(0.0, -40.0, [0.0; 2], [0.0; 2]);
        }
        assert_eq!(s.reading.as_ref().unwrap().page.get(), 1);
        s.pan_or_turn(0.0, -40.0, [0.0; 2], [-100.0, 0.0]);
        assert_eq!(s.reading.as_ref().unwrap().pan, [0.0, -40.0]);
    }

    #[test]
    fn a_strip_is_a_comfortable_width() {
        assert_eq!(strip_width(Zoom::Factor(1.0), 1200.0, 800, 1.0), 800.0);
        assert_eq!(strip_width(Zoom::Factor(2.0), 1200.0, 800, 1.0), 1200.0);
        assert_eq!(strip_width(Zoom::Factor(1.0), 600.0, 800, 1.0), 600.0);
        assert_eq!(strip_width(Zoom::Original, 1200.0, 1000, 2.0), 500.0);
    }
}
