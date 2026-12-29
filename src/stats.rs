//! How much was read. The days are counted from when this was added on; what was read before
//! shows in the totals, which come from the chapters marked as read.

use std::collections::{BTreeMap, HashMap};

use rune::LocalTime;
use serde::{Deserialize, Serialize};

use crate::app::State;
use crate::genres::{genres_of, is_form};
use crate::store::Record;
use crate::suggest::bare;

/// A page can be looked at this long before the reader counts as away.
const LONGEST_LOOK: u64 = 90_000;
/// After this long without moving, the time in between wasn't reading.
const AWAY: u64 = 600_000;
/// A day with this much reading is part of a streak, even without a finished chapter.
const SOME_READING: u64 = 60_000;
pub const WEEKS: usize = 12;

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Day {
    /// Chapters that were read to their end for the first time.
    pub chapters: u32,
    /// Time spent reading, in milliseconds.
    pub ms: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Log {
    /// By day, counted from 1 January 1970 where the reader is.
    pub days: BTreeMap<i64, Day>,
}

/// The number of a date, counted from 1 January 1970.
pub fn day_number(year: i64, month: i64, day: i64) -> i64 {
    // Years are taken to begin in March, so that a leap day is the last of its year.
    let year = if month <= 2 { year - 1 } else { year };
    let of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let era = year.div_euclid(400);
    let in_era = year.rem_euclid(400);
    era * 146_097 + in_era * 365 + in_era / 4 - in_era / 100 + of_year - 719_468
}

pub fn day_of(ms: u64) -> i64 {
    let t = LocalTime::at(ms as i64);
    day_number(i64::from(t.year), i64::from(t.month), i64::from(t.day))
}

/// The Monday of a day's week.
pub fn monday(day: i64) -> i64 {
    day - (day + 3).rem_euclid(7)
}

impl Log {
    /// The days in a row up to today, or to yesterday while today has none yet, and the most
    /// there ever were.
    pub fn streaks(&self, today: i64) -> (usize, usize) {
        let (mut run, mut most, mut before) = (0, 0, i64::MIN);
        for (day, _) in self.days.iter().filter(|(_, d)| d.chapters > 0 || d.ms >= SOME_READING) {
            run = if *day == before + 1 { run + 1 } else { 1 };
            most = most.max(run);
            before = *day;
        }
        (if before >= today - 1 { run } else { 0 }, most)
    }

    /// The chapters of the last weeks, by their Mondays, the oldest first.
    pub fn weeks(&self, today: i64) -> Vec<(i64, u32)> {
        let this = monday(today);
        let of = |from: i64| self.days.range(from..from + 7).map(|(_, d)| d.chapters).sum();
        (0..WEEKS as i64).rev().map(|back| this - back * 7).map(|from| (from, of(from))).collect()
    }

    pub fn ms(&self) -> u64 {
        self.days.values().map(|d| d.ms).sum()
    }
}

/// What the statistics screen shows besides the days.
pub struct Totals {
    pub chapters: usize,
    pub series: usize,
    /// Genres by the chapters read of them, the most first.
    pub genres: Vec<(String, usize)>,
    /// Series by the chapters read of them, the most first.
    pub most: Vec<(i64, usize)>,
}

impl State {
    /// The series that were read. One that was left for another source is counted there.
    pub fn read_series(&self) -> impl Iterator<Item = &Record> {
        self.records.values().filter(|r| r.last.is_some() || (r.in_library && !r.read.is_empty()))
    }

    pub fn totals(&self) -> Totals {
        let mut genres: HashMap<String, usize> = HashMap::new();
        // A series that was read on more than one source counts once, where most of it was read.
        let mut each: HashMap<String, &Record> = HashMap::new();
        for record in self.read_series() {
            let known = each.entry(bare(&record.manga.title)).or_insert(record);
            if (record.read.len(), record.manga.id) > (known.read.len(), known.manga.id) {
                *known = record;
            }
        }
        let mut most = Vec::new();
        for record in each.into_values() {
            let read = record.read.len();
            most.push((record.manga.id, read));
            for genre in genres_of(record).into_iter().filter(|g| !is_form(g)) {
                *genres.entry(genre).or_default() += read;
            }
        }
        let mut genres: Vec<_> = genres.into_iter().filter(|(_, n)| *n > 0).collect();
        genres.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let (series, chapters) = (most.len(), most.iter().map(|(_, n)| n).sum());
        most.retain(|(_, n)| *n > 0);
        most.sort_by_key(|(id, n)| (std::cmp::Reverse(*n), *id));
        Totals { chapters, series, genres, most }
    }

    /// The reader moved through a chapter at this moment.
    pub fn note_reading(&mut self, now: u64) {
        let gap = now.saturating_sub(std::mem::replace(&mut self.active_at, now));
        if gap < AWAY {
            self.log.days.entry(day_of(now)).or_default().ms += gap.min(LONGEST_LOOK);
        }
    }

    pub fn note_finished(&mut self, now: u64) {
        self.log.days.entry(day_of(now)).or_default().chapters += 1;
    }

    pub fn save_log(&self) {
        self.store.save("log.json", &self.log);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::now_ms;
    use crate::reader::tests::{list, reading};
    use crate::store::ReadMode;

    fn log(days: &[(i64, u32)]) -> Log {
        Log { days: days.iter().map(|(day, chapters)| (*day, Day { chapters: *chapters, ms: 0 })).collect() }
    }

    #[test]
    fn dates_have_numbers() {
        assert_eq!(day_number(1970, 1, 1), 0);
        assert_eq!(day_number(2000, 3, 1) - day_number(2000, 2, 28), 2);
        assert_eq!(day_number(2100, 3, 1) - day_number(2100, 2, 28), 1);
        assert_eq!(day_number(2026, 12, 29), 20_816);
        // 28 December 2026 is a Monday.
        assert_eq!(monday(20_816), 20_815);
        assert_eq!(monday(20_815), 20_815);
        assert_eq!(monday(20_814), 20_808);
    }

    #[test]
    fn a_streak_lasts_until_a_day_is_missed() {
        assert_eq!(log(&[]).streaks(100), (0, 0));
        assert_eq!(log(&[(90, 1), (91, 1), (92, 2), (99, 1), (100, 1)]).streaks(100), (2, 3));
        assert_eq!(log(&[(98, 1), (99, 1)]).streaks(100), (2, 2), "today can still come");
        assert_eq!(log(&[(97, 1), (98, 1)]).streaks(100), (0, 2));
        assert_eq!(log(&[(100, 0)]).streaks(100), (0, 0), "opening a chapter isn't reading");
    }

    #[test]
    fn weeks_begin_on_monday() {
        let weeks = log(&[(20_814, 5), (20_815, 1), (20_816, 2)]).weeks(20_816);
        assert_eq!(weeks.len(), WEEKS);
        assert_eq!(weeks[WEEKS - 2..], [(20_808, 5), (20_815, 3)]);
    }

    #[test]
    fn time_away_is_not_reading() {
        let mut s = State::empty();
        for at in [1_000_000_000, 1_000_020_000, 1_000_320_000, 1_009_000_000] {
            s.note_reading(at);
        }
        assert_eq!(s.log.ms(), 20_000 + LONGEST_LOOK);
    }

    #[test]
    fn a_series_on_two_sources_counts_once() {
        let mut s = State::empty();
        for (id, title, read) in [(1, "Iron Orchid", 5), (2, "Iron orchid!", 9), (3, "Saltwater", 2)] {
            s.remember(crate::model::Manga { id, title: title.into(), ..Default::default() });
            let record = s.records.get_mut(&id).unwrap();
            record.read = (0..read).collect();
            record.last = Some(Default::default());
        }
        let totals = s.totals();
        assert_eq!((totals.chapters, totals.series, totals.most), (11, 2, vec![(2, 9), (3, 2)]));
    }

    #[test]
    fn a_chapter_counts_once() {
        let mut s = reading(&[(800, 1200); 2], ReadMode::Manga);
        s.turn_page(1);
        s.turn_page(-1);
        s.turn_page(1);
        s.close_reader();
        s.read_chapter(1, 2);
        list(&mut s, &[(800, 1200); 2]);
        s.go_to_page(1);
        assert_eq!(s.log.days[&day_of(now_ms())].chapters, 1);
        let totals = s.totals();
        assert_eq!((totals.chapters, totals.series, totals.most), (1, 1, vec![(1, 1)]));
    }
}
