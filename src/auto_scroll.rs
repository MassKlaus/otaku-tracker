//! Moving through a chapter by itself, at a speed the reader picks. It stops while the bars are
//! shown, waits a moment after the strip was moved by hand, and never runs past pages that are
//! still on their way.

use std::time::Duration;

use rune::Tx;

use crate::app::{Screen, State};
use crate::reader::Opening;

/// Points a second.
pub const SPEEDS: [f32; 9] = [20.0, 35.0, 50.0, 70.0, 95.0, 130.0, 180.0, 240.0, 320.0];
/// How long it waits after the strip was moved by hand, in seconds.
const HELD: f64 = 0.9;
/// Page by page, a page stays as long as a strip takes to move this far.
const PAGE: f32 = 900.0;
/// How often Windows is told that somebody is reading, in seconds.
const AWAKE: f64 = 30.0;

#[derive(Default)]
pub struct Auto {
    /// The window's clock at the last step.
    last: Option<f64>,
    held: f64,
    /// How far a strip would have moved since the page came up, and which page that is.
    travelled: f32,
    page: usize,
    awake: f64,
}

/// Run by the window for every frame while it is on.
pub fn poll(s: &mut State, clock: f64, tx: &mut Tx) -> bool {
    let mut moved = false;
    if s.watching.is_some() {
        moved |= s.watch_poll(clock, tx);
    }
    if s.auto.is_none() {
        return moved;
    }
    let auto_moved = s.auto_step(clock);
    if auto_moved {
        tx.instant();
    }
    let paused = s.reader_bars;
    tx.wake_after(if paused { Duration::from_millis(100) } else { Duration::ZERO });
    moved || auto_moved
}

impl State {
    pub fn toggle_auto(&mut self) {
        if self.auto.take().is_some() {
            self.say("Auto-scroll is off");
            return;
        }
        self.auto = Some(Auto::default());
        self.reader_bars = false;
        self.layouts = false;
        self.music.panel = false;
        self.say("Auto-scroll is on. Press the page to pause it");
    }

    pub fn auto_speed(&self) -> usize {
        self.settings.scroll_speed.clamp(1, SPEEDS.len())
    }

    pub fn step_auto_speed(&mut self, by: isize) {
        self.settings.scroll_speed = self.auto_speed().saturating_add_signed(by).clamp(1, SPEEDS.len());
        self.save_settings();
        self.say(format!("Auto-scroll speed {} of {}", self.auto_speed(), SPEEDS.len()));
    }

    /// The reader moved the page by hand, so it is left alone for a moment.
    pub fn hold_auto(&mut self) {
        if let Some(auto) = &mut self.auto {
            auto.held = HELD;
        }
    }

    /// Moves on by the time since the last step. Says whether anything moved.
    fn auto_step(&mut self, clock: f64) -> bool {
        let speed = SPEEDS[self.auto_speed() - 1];
        let (strip, pairs) = (self.mode().is_strip(), self.mode().is_pairs());
        let reach = self.strip_reach();
        let asking = self.confirm.is_some() || self.noting.is_some();
        let Some(auto) = &mut self.auto else { return false };
        // After the window was hidden it goes on from where it was, not from where it would be.
        let dt = (clock - auto.last.replace(clock).unwrap_or(clock)).clamp(0.0, 0.1);
        if self.screen != Screen::Reader || self.reader_bars || asking {
            return false;
        }
        if auto.held > 0.0 {
            auto.held -= dt;
            return false;
        }
        let Some(reading) = &self.reading else { return false };
        if !matches!(reading.opening, Opening::Ready) || reading.count() == 0 {
            return false;
        }
        auto.awake -= dt;
        if auto.awake <= 0.0 {
            auto.awake = AWAKE;
            stay_awake();
        }
        let far = speed * dt as f32;
        if strip {
            let width = self.strip_width.get();
            let offset = reading.strip_offset(width);
            // It goes on into the next chapter, and waits at the end while that isn't there.
            if far <= 0.0 || offset >= reach || !reading.is_drawn(width, self.strip_height.get()) {
                return false;
            }
            self.scroll_to((offset + far).min(reach));
            return true;
        }
        let (first, last) = reading.spread(pairs);
        if first >= reading.count() || !(first..=last).all(|page| reading.is_settled(page)) {
            return false;
        }
        if auto.page != first {
            (auto.page, auto.travelled) = (first, 0.0);
        }
        auto.travelled += far;
        if auto.travelled < PAGE {
            return false;
        }
        auto.travelled = 0.0;
        self.turn_page(1);
        true
    }
}

/// Keeps the screen from going dark while nobody touches anything.
#[cfg(all(windows, not(test)))]
pub(crate) fn stay_awake() {
    #[link(name = "kernel32")]
    extern "system" {
        fn SetThreadExecutionState(flags: u32) -> u32;
    }
    const DISPLAY_REQUIRED: u32 = 2;
    // SAFETY: it takes a flag and only starts the wait for a dark screen over.
    unsafe { SetThreadExecutionState(DISPLAY_REQUIRED) };
}

#[cfg(not(all(windows, not(test))))]
pub(crate) fn stay_awake() {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reader::tests::reading;
    use crate::reader::fill_tiles;
    use crate::store::ReadMode;

    /// Two tall pages in a strip, drawn, with the auto-scroll on.
    fn strip() -> State {
        let mut s = reading(&[(800, 3000), (800, 3000)], ReadMode::Webtoon);
        s.strip_width.set(800.0);
        s.strip_height.set(700.0);
        s.strip_max.set(5520.0);
        s.toggle_auto();
        s
    }

    fn draw(s: &State, page: usize) {
        let reading = s.reading.as_ref().unwrap();
        let (w, h) = reading.sizes[page];
        fill_tiles(&reading.pixels[page], w, h, &vec![0; (w * h * 4) as usize]);
    }

    fn offset(s: &State) -> f32 {
        s.reading.as_ref().unwrap().strip_offset(800.0)
    }

    fn run(s: &mut State, from: f64, seconds: f64) {
        for n in 0..=(seconds * 50.0).round() as usize {
            s.auto_step(from + n as f64 / 50.0);
        }
    }

    #[test]
    fn it_moves_at_its_speed_and_waits_for_pages() {
        let mut s = strip();
        run(&mut s, 0.0, 1.0);
        assert_eq!(offset(&s), 0.0, "nothing is drawn yet");
        draw(&s, 0);
        s.settings.scroll_speed = 9;
        run(&mut s, 1.0, 2.0);
        assert!((offset(&s) - 640.0).abs() < 1.0, "moved {}", offset(&s));
        run(&mut s, 3.0, 10.0);
        assert!(offset(&s) < 2320.0, "it waits before the second page, at {}", offset(&s));
        draw(&s, 1);
        run(&mut s, 13.0, 30.0);
        assert!((offset(&s) - 5520.0).abs() < 1.0);
        assert_eq!(s.reading.as_ref().unwrap().chapter.id, 2, "the next chapter isn't there yet");
        assert!(s.record(1).unwrap().is_read(2));
        crate::reader::tests::list_next(&mut s, &[(800, 3000)]);
        run(&mut s, 43.0, 5.0);
        assert_eq!(s.reading.as_ref().unwrap().chapter.id, 2, "it waits for its pages");
        let next = s.reading.as_ref().unwrap().below().unwrap();
        fill_tiles(&next.pixels[0], 800, 3000, &vec![0; 800 * 3000 * 4]);
        run(&mut s, 48.0, 5.0);
        assert_eq!(s.reading.as_ref().unwrap().chapter.id, 3, "it goes on by itself");
    }

    #[test]
    fn the_bars_and_the_hand_stop_it() {
        let mut s = strip();
        draw(&s, 0);
        s.reader_bars = true;
        run(&mut s, 0.0, 1.0);
        assert_eq!(offset(&s), 0.0);
        s.scroll_by(100.0);
        assert!(!s.reader_bars);
        run(&mut s, 1.0, 0.5);
        assert_eq!(offset(&s), 100.0);
        run(&mut s, 1.5, 1.0);
        assert!(offset(&s) > 101.0);
        s.close_reader();
        assert!(s.auto.is_none());
    }

    #[test]
    fn pages_are_turned_after_a_while() {
        let mut s = reading(&[(80, 120); 3], ReadMode::Manga);
        (0..3).for_each(|page| draw(&s, page));
        s.settings.scroll_speed = 9;
        s.toggle_auto();
        run(&mut s, 0.0, 2.0);
        assert_eq!(s.reading.as_ref().unwrap().page.get(), 0);
        run(&mut s, 2.0, 1.5);
        assert_eq!(s.reading.as_ref().unwrap().page.get(), 1);
        run(&mut s, 3.5, 30.0);
        assert_eq!(s.reading.as_ref().unwrap().page.get(), 3, "it ends at the card after the last page");
    }
}
