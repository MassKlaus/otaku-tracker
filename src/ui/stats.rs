//! How much was read: totals, the last weeks, and what it was.

use rune::{Cx, El, col, el, row};
use rune_kit::Kit;

use super::history::parts;
use super::{EDGE, GAP, cover, date, empty, header, icons, primary, quiet, room, scroll, section, words};
use crate::app::{Screen, State};
use crate::cache::now_ms;
use crate::genres::shown;
use crate::library::count;
use crate::stats::{Totals, WEEKS, day_of};

const DAY_MS: i64 = 86_400_000;
const PLOT: f32 = 130.0;

pub fn view(s: &State, cx: &Cx<State>, k: &Kit) -> El {
    let page = col().w_full().h_full().child(header(s, k, "Stats", "", row().child(parts(k, &Screen::Stats))));
    let totals = s.totals();
    if totals.series == 0 {
        return page.child(empty(
            k,
            &icons::STATS,
            "Nothing to count yet",
            "Read a chapter, and this fills up by itself.",
            Some(
                primary("Find something to read")
                    .on_press(|s: &mut State| s.tab(Screen::Browse))
                    .build(k)
                    .key("stats-browse"),
            ),
        ));
    }
    let inner = room(cx) - 2.0 * EDGE;
    let half = ((inner - GAP) / 2.0).floor();
    let body = col()
        .key("stats-body")
        .w_full()
        .px(EDGE)
        .pb(36.0)
        .gap(GAP)
        .child(tiles(s, k, &totals, inner))
        .child(weeks(s, k, inner))
        .child(row().w_full().gap(GAP).items_start().child(genres(k, &totals, half)).child(most(s, k, &totals, half)));
    page.child(scroll(k, "stats", body))
}

fn grouped(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

fn time(ms: u64) -> String {
    match ms / 60_000 {
        minutes @ 0..60 => format!("{minutes} min"),
        minutes @ 60..6000 => format!("{} h {} min", minutes / 60, minutes % 60),
        minutes => format!("{} h", grouped(minutes as usize / 60)),
    }
}

fn tiles(s: &State, k: &Kit, totals: &Totals, width: f32) -> El {
    let (streak, best) = s.log.streaks(day_of(now_ms()));
    let since = s.log.days.keys().next().map_or("Counted from now on".to_string(), |day| {
        format!("Since {}", day_date(*day))
    });
    let tile = |name: &str, value: String, about: String| {
        col()
            .w(((width - 3.0 * 12.0) / 4.0).floor())
            .gap(3.0)
            .padding(16.0)
            .radius(13.0)
            .fill(k.c.surface_base)
            .child(quiet(k, name).truncate())
            .child(words(value, 23.0, 660.0, k.c.text_base).truncate())
            .child(words(about, 12.0, 400.0, k.c.text_muted).truncate())
    };
    row()
        .w_full()
        .gap(12.0)
        .child(tile("Chapters read", grouped(totals.chapters), "All time".to_string()))
        .child(tile("Series read", grouped(totals.series), "Everything in your history".to_string()))
        .child(tile("Days in a row", grouped(streak), format!("Most so far: {best}")))
        .child(tile("Time reading", time(s.log.ms()), since))
}

/// A day of the log as a date. Noon keeps it on that day wherever the reader is.
fn day_date(day: i64) -> String {
    let now = now_ms() as i64;
    date(now - (day_of(now as u64) - day) * DAY_MS)
}

fn card(k: &Kit, title: &str, about: &str) -> El {
    col()
        .padding(18.0)
        .gap(14.0)
        .radius(13.0)
        .fill(k.c.surface_base)
        .child(col().gap(2.0).child(section(k, title)).child(quiet(k, about)))
}

fn weeks(s: &State, k: &Kit, width: f32) -> El {
    let weeks = s.log.weeks(day_of(now_ms()));
    let most = weeks.iter().map(|(_, n)| *n).max().unwrap_or(0).max(1);
    let slot = ((width - 36.0) / WEEKS as f32).floor();
    let last = weeks.len() - 1;
    let bars = weeks.iter().enumerate().map(|(at, (monday, n))| {
        let height = (PLOT * *n as f32 / most as f32).max(if *n > 0 { 4.0 } else { 0.0 });
        let name = if at == last { "This week".to_string() } else { day_date(*monday) };
        let mut plot = col().w(slot).h(PLOT + 18.0).justify_end().items_center().gap(4.0);
        // Only the best week and this one are labelled; the others say theirs when pointed at.
        if *n > 0 && (*n == most || at == last) {
            plot = plot.child(words(n.to_string(), 12.0, 600.0, k.c.text_base));
        }
        plot = plot.child(el().size((slot - 14.0).min(38.0), height).radius(4.0).fill(k.c.bg_accent));
        col()
            .key(format!("week-{at}"))
            .w(slot)
            .items_center()
            .radius(6.0)
            .hover(k.c.hover)
            .help(format!("Week of {}: {}", day_date(*monday), count(*n as usize, "chapter")))
            .child(plot)
            .child(el().w(slot).h(1.0).fill(k.c.border_strong))
            .child(el().pt(6.0).child(words(name, 11.0, 400.0, k.c.text_muted)))
    });
    card(k, "Chapters a week", "Chapters finished in this app, over the last 12 weeks")
        .w_full()
        .child(row().w_full().children(bars.collect::<Vec<_>>()))
}

fn share_bar(k: &Kit, width: f32, share: f32) -> El {
    el().w(width).h(8.0).child(el().size((width * share).max(4.0), 8.0).radius(4.0).fill(k.c.bg_accent))
}

fn genres(k: &Kit, totals: &Totals, width: f32) -> El {
    let card = card(k, "What you read", "Genres by chapters read. A series counts for each of its genres").w(width);
    let most = totals.genres.first().map_or(1, |(_, n)| *n) as f32;
    if totals.genres.is_empty() {
        return card.child(quiet(k, "The series you read name no genres."));
    }
    let bar = width - 36.0 - 112.0 - 58.0 - 20.0;
    let lines = totals.genres.iter().take(8).map(|(genre, n)| {
        row()
            .key(format!("stat-genre-{genre}"))
            .w_full()
            .h(26.0)
            .gap(10.0)
            .items_center()
            .child(words(shown(genre), 13.0, 500.0, k.c.text_base).truncate().w(112.0))
            .child(share_bar(k, bar, *n as f32 / most))
            .child(row().w(58.0).justify_end().child(quiet(k, grouped(*n))))
    });
    card.child(col().w_full().gap(4.0).children(lines.collect::<Vec<_>>()))
}

fn most(s: &State, k: &Kit, totals: &Totals, width: f32) -> El {
    let card = card(k, "Read the most", "Series by chapters read").w(width);
    if totals.most.is_empty() {
        return card.child(quiet(k, "No chapter was read to its end yet."));
    }
    let top = totals.most[0].1 as f32;
    let bar = width - 36.0 - 34.0 - 12.0;
    let lines = totals.most.iter().take(5).filter_map(|(id, n)| {
        let (r, id) = (s.record(*id)?, *id);
        Some(
            row()
                .key(format!("stat-series-{id}"))
                .w_full()
                .gap(12.0)
                .items_center()
                .radius(8.0)
                .hover(k.c.hover)
                .role("button")
                .label(format!("Open {}", r.manga.title))
                .focusable(true)
                .on_press(move |s: &mut State| s.open_series(id))
                .child(cover(s, &r.manga.source, &r.manga.cover, &r.manga.title, 34.0, 46.0))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(6.0)
                        .child(
                            row()
                                .w_full()
                                .gap(10.0)
                                .child(
                                    words(r.manga.title.clone(), 13.0, 540.0, k.c.text_base)
                                        .truncate()
                                        .grow(1.0)
                                        .min_w(0.0),
                                )
                                .child(quiet(k, grouped(*n))),
                        )
                        .child(share_bar(k, bar, *n as f32 / top)),
                ),
        )
    });
    card.child(col().w_full().gap(10.0).children(lines.collect::<Vec<_>>()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_times_read_well() {
        assert_eq!((grouped(7).as_str(), grouped(3476).as_str(), grouped(1_234_567).as_str()), ("7", "3,476", "1,234,567"));
        assert_eq!((time(59_000).as_str(), time(3_900_000).as_str()), ("0 min", "1 h 5 min"));
        assert_eq!(time(6_000 * 60_000), "100 h");
        let today = day_of(now_ms());
        assert_eq!(day_date(today), date(now_ms() as i64));
    }
}
