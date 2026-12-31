//! The page being read, and the bars around it that come and go with a press on the page.

use rune::{
    Cx, Drag, El, Key, KeyEvent, Spring, SurfaceFit, Tx, WheelEvent, col, el, oklch, row,
};
use rune_kit::{IconButton, IconButtonVariant, Kit, Spinner};

use super::{busy, button, icons, open_link, primary, quiet, trouble, words};
use crate::app::{Screen, State};
use crate::reader::{Opening, PagePixels, Reading, STRIP_END, TILE_HEIGHT, display_height, strip_width};
use crate::settings::Zoom;
use crate::store::ReadMode;

/// The room between pages in `ReadMode::Spaced`.
const GAP: f32 = 16.0;

pub fn view(s: &State, cx: &mut Cx<State>, k: &Kit, layer: &mut Vec<El>) -> El {
    let Some(reading) = &s.reading else { return el() };
    let strip = s.mode().is_strip();
    let room = cx.window_layout("reader").map_or([1180.0, 800.0], |r| [r[2], r[3]]);
    let page = match &reading.opening {
        Opening::Listing => busy(k, "Opening the chapter…"),
        Opening::Failed(e) => {
            let id = reading.series;
            let more = button("Find on other sources", &icons::SWAP)
                .on_press(move |s: &mut State| {
                    s.close_reader();
                    s.go(Screen::Alternatives(id));
                })
                .build(k)
                .key("reader-alternatives");
            trouble(k, e, State::reload_chapter, vec![more])
        }
        Opening::Ready if strip => strip_view(s, cx, k, reading, room),
        Opening::Ready => paged_view(s, cx, k, reading, room),
    };
    let mut whole = el()
        .key("reader")
        .w_full()
        .h_full()
        .fill(oklch(0.09, 0.0, 0.0))
        .child(col().w_full().h_full().child(page));
    let ready = matches!(reading.opening, Opening::Ready);
    if s.reader_bars || !ready {
        whole = whole.child(top_bar(s, k, reading));
        if ready {
            whole = whole.child(bottom_bar(s, k, reading, strip));
        }
        if s.layouts && ready {
            whole = whole.child(layouts(s, k));
        }
        if s.music.panel {
            whole = whole.child(super::music::panel(s, k, reading.series, layer));
        }
    } else {
        // How far along the chapter is, without the bars.
        let share = share(s, reading, strip);
        whole = whole.child(
            el().pin(Some(0.0), None, None, Some(0.0))
                .size((room[0] * share).max(2.0), 2.0)
                .fill(k.c.bg_accent)
                .inert(),
        );
    }
    whole
}

/// How far through the chapter the screen is, 0 to 1.
fn share(s: &State, reading: &Reading, strip: bool) -> f32 {
    if strip {
        let max = s.strip_max.get();
        if max > 0.0 { (reading.strip_offset(s.strip_width.get()) / max).clamp(0.0, 1.0) } else { 0.0 }
    } else {
        ((reading.spread(s.mode().is_pairs()).1 + 1) as f32 / reading.count().max(1) as f32).min(1.0)
    }
}

fn tool(k: &Kit, key: &'static str, icon: &'static rune::Icon, label: &'static str, f: fn(&mut State)) -> El {
    IconButton::new(icon)
        .variant(IconButtonVariant::Ghost)
        .control_size(rune_kit::ControlSize::Large)
        .label(label)
        .help(label)
        .on_press(f)
        .build(k)
        .key(key)
}

fn panel(k: &Kit, bar: El) -> El {
    bar.fill(k.c.bg_deep.alpha(0.96)).hit()
}

fn top_bar(s: &State, k: &Kit, reading: &Reading) -> El {
    let title = s.record(reading.series).map_or("", |r| r.display_title());
    let mut bar = row()
        .pin(Some(0.0), Some(0.0), Some(0.0), None)
        .h(58.0)
        .px(14.0)
        .gap(10.0)
        .items_center()
        .child(tool(k, "reader-back", &icons::BACK, "Close the chapter (Esc)", State::close_reader))
        .child(
            col()
                .key("reader-title")
                .role("button")
                .label(format!("Open {title}"))
                .help("Open series page")
                .focusable(true)
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .px(8.0)
                .py(4.0)
                .radius(8.0)
                .hover(k.c.hover)
                .cursor(rune::Cursor::Pointer)
                .on_press(open_series_from_reader)
                .child(words(reading.chapter.label(), 14.0, 620.0, k.c.text_base).truncate())
                .child(quiet(k, title).truncate()),
        );
    let step = |key: &'static str, label: &'static str, help: &'static str, by: isize| {
        rune_kit::Button::new(label)
            .help(help)
            .disabled(s.neighbour(by).is_none())
            .on_press(move |s: &mut State| s.turn_chapter(by))
            .build(k)
            .key(key)
    };
    let series = reading.series;
    let kept = s.record(series).is_some_and(|r| r.in_library);
    let (heart, keep) = match kept {
        true => (&icons::HEARTED, "In your library. Press to take it out (L)"),
        false => (&icons::HEART, "Add to your library (L)"),
    };
    let here = s.mark_here().map(|m| (m.id, m.note.is_empty()));
    let marked = here.is_some();
    if let Some((mark, blank)) = here {
        bar = bar.child(
            button(if blank { "Add a note" } else { "Your note" }, &icons::PENCIL)
                .on_press(move |s: &mut State| s.open_note(series, mark))
                .build(k)
                .key("reader-note"),
        );
    }
    bar = bar
        .child(step("chapter-prev", "Previous", "Previous chapter (P)", -1))
        .child(step("chapter-next", "Next chapter", "Next chapter (N)", 1))
        .child(tool(k, "reader-series", &icons::INFO, "Open series page", open_series_from_reader))
        .child(tool(k, "reader-library", heart, keep, keep_series))
        .child(tool(k, "reader-mark", if marked { &icons::MARKED } else { &icons::MARK }, "Bookmark this page (B)", State::toggle_mark))
        .child(tool(k, "reader-music", &icons::MUSIC, "Music (M to pause it)", |s| s.music.panel = !s.music.panel))
        .child(tool(k, "reader-reload", &icons::RELOAD, "Get this chapter again", State::reload_chapter));
    let url = &reading.chapter.url;
    if url.starts_with("http") {
        bar = bar.child(open_link(k, "Open in browser", url.clone()).key("reader-open"));
    }
    panel(k, bar.key("reader-top"))
}

fn keep_series(s: &mut State) {
    if let Some(series) = s.reading.as_ref().map(|r| r.series) {
        s.toggle_library(series);
    }
}

fn open_series_from_reader(s: &mut State) {
    let Some(series) = s.reading.as_ref().map(|r| r.series) else { return };
    s.close_reader();
    s.open_series(series);
}

fn bottom_bar(s: &State, k: &Kit, reading: &Reading, strip: bool) -> El {
    let count = reading.count();
    let (first, last) = reading.spread(s.mode().is_pairs());
    let page = match (first + 1, last + 1) {
        (first, last) if last > first => format!("{first}-{last} / {count}"),
        (first, _) => format!("{} / {count}", first.min(count)),
    };
    let zoom = s.settings.zoom;
    let bar = row()
        .pin(Some(0.0), None, Some(0.0), Some(0.0))
        .h(62.0)
        .px(18.0)
        .gap(14.0)
        .items_center()
        .child(
            row().w(76.0).child(
                words(page, 13.0, 560.0, k.c.text_base).key("page-number"),
            ),
        )
        .child(slider(s, k, reading, strip))
        .child(auto(s, k))
        .child(
            rune_kit::Button::new(s.mode().label())
                .help("Change the layout")
                .on_press(|s: &mut State| s.layouts = !s.layouts)
                .build(k)
                .key("mode"),
        )
        .child(
            row()
                .items_center()
                .child(tool(k, "zoom-out", &icons::MINUS, "Smaller (-)", |s| s.set_zoom(s.settings.zoom.step(-1))))
                .child(
                    el().key("zoom")
                        .role("button")
                        .label("Reset the size")
                        .help("Back to 100% (0)")
                        .focusable(true)
                        .w(52.0)
                        .py(6.0)
                        .radius(6.0)
                        .hover(k.c.hover)
                        .center()
                        .on_press(|s: &mut State| s.set_zoom(Zoom::default()))
                        .child(words(zoom.label(), 12.5, 560.0, k.c.text_base)),
                )
                .child(tool(k, "zoom-in", &icons::PLUS, "Larger (+)", |s| s.set_zoom(s.settings.zoom.step(1)))),
        )
        .child(
            IconButton::new(&icons::FULL)
                .variant(IconButtonVariant::Ghost)
                .control_size(rune_kit::ControlSize::Large)
                .label("Full screen (F)")
                .help("Full screen (F)")
                .on_press_tx(|_: &mut State, tx: &mut Tx| tx.toggle_full_screen())
                .build(k)
                .key("full-screen"),
        );
    panel(k, bar.key("reader-bottom"))
}

/// Turning the auto-scroll on and off, and its speed while it is on.
fn auto(s: &State, k: &Kit) -> El {
    let on = s.auto.is_some();
    let label = if on { "Stop auto-scroll (S)" } else { "Auto-scroll (S)" };
    let toggle = IconButton::new(&icons::AUTO)
        .variant(if on { IconButtonVariant::Contrast } else { IconButtonVariant::Ghost })
        .control_size(rune_kit::ControlSize::Large)
        .label(label)
        .help(label)
        .on_press(State::toggle_auto)
        .build(k)
        .key("auto");
    let all = row().items_center().child(toggle);
    if !on {
        return all;
    }
    all.child(tool(k, "auto-slower", &icons::MINUS, "Slower ([)", |s| s.step_auto_speed(-1)))
        .child(row().w(20.0).justify_center().child(words(s.auto_speed().to_string(), 12.5, 560.0, k.c.text_base)))
        .child(tool(k, "auto-faster", &icons::PLUS, "Faster (])", |s| s.step_auto_speed(1)))
}

/// The ways to lay out a chapter, to pick one for this series.
fn layouts(s: &State, k: &Kit) -> El {
    let now = s.mode();
    let ways = ReadMode::ALL.iter().map(|mode| {
        let on = *mode == now;
        let mut way = row()
            .key(format!("mode-{mode:?}"))
            .role("button")
            .label(mode.label())
            .checked(on)
            .focusable(true)
            .w_full()
            .h(36.0)
            .px(12.0)
            .radius(8.0)
            .items_center()
            .hover(k.c.hover)
            .on_press(move |s: &mut State| {
                s.layouts = false;
                s.set_mode(*mode);
            })
            .child(words(mode.label(), 13.0, if on { 640.0 } else { 500.0 }, k.c.text_base).grow(1.0));
        if on {
            way = way.child(rune::icon(&icons::CHECK, 15.0).color(k.c.icon_accent));
        }
        way
    });
    col()
        .key("layouts")
        .pin(None, None, Some(18.0), Some(72.0))
        .w(250.0)
        .padding(7.0)
        .radius(13.0)
        .fill(k.c.surface_base)
        .shadow(8.0, 30.0, rune::Color::BLACK.alpha(0.5))
        .hit()
        .children(ways.collect::<Vec<_>>())
}

/// Where in the chapter the screen is; pressing or dragging along it moves there.
fn slider(s: &State, k: &Kit, reading: &Reading, strip: bool) -> El {
    // Right to left, a chapter begins at the right.
    let mirrored = s.mode().is_leftward();
    let share = share(s, reading, strip);
    let count = reading.count();
    let mut track = row().w_full().h(4.0).radius(2.0).fill(k.c.border_strong);
    let done = el().h_full().grow(share.max(0.001)).radius(2.0).fill(k.c.bg_accent);
    let left = el().h_full().grow((1.0 - share).max(0.001));
    track = if mirrored { track.child(left).child(done) } else { track.child(done).child(left) };
    el().key("page-slider")
        .role("slider")
        .label("Place in the chapter")
        .grow(1.0)
        .h(28.0)
        .center_y()
        .cursor(rune::Cursor::Pointer)
        .on_drag(move |s: &mut State, d: &mut Drag, tx: &mut Tx| {
            tx.instant();
            let mut share = (d.x / d.w.max(1.0)).clamp(0.0, 1.0);
            if mirrored {
                share = 1.0 - share;
            }
            if strip {
                s.scroll_to_share(share);
            } else {
                s.go_to_page((share * count as f32) as usize);
            }
        })
        .child(track)
}

/// A page's picture, tile under tile.
fn picture(pixels: &PagePixels, size: (u32, u32), width: f32) -> El {
    let (w, h) = size;
    let tiles = pixels.tiles.iter().enumerate().map_while(|(n, tile)| {
        let y = n as u32 * TILE_HEIGHT;
        let rows = h.checked_sub(y).filter(|left| *left > 0)?.min(TILE_HEIGHT);
        let points = |rows: u32| width * rows as f32 / w as f32;
        Some(el().absolute(0.0, points(y)).size(width, points(rows)).pixels_fit(tile, SurfaceFit::Fill))
    });
    el().size(width, width * h as f32 / w as f32).children(tiles.collect::<Vec<_>>())
}

/// What stands in for a page that isn't there: that it is coming, or why it isn't.
fn stand_in(k: &Kit, reading: &Reading, page: usize) -> El {
    let session = reading.session;
    let number = words(format!("{}", page + 1), 15.0, 650.0, k.c.text_faint);
    match reading.failed.get(&page) {
        None => col().center().gap(12.0).child(Spinner::new().size(20.0).build(k)).child(number),
        Some(error) => col()
            .center()
            .gap(10.0)
            .padding(24.0)
            .child(rune::icon(&icons::WARNING, 22.0).color(k.c.warning.icon))
            .child(words(format!("Page {} didn't load", page + 1), 14.0, 600.0, k.c.text_base))
            .child(quiet(k, error.clone()).wrap().max_w(420.0))
            .child(
                button("Try again", &icons::RELOAD)
                    .on_press(move |s: &mut State| s.retry_page(session, page))
                    .build(k)
                    .key(format!("retry-{page}")),
            ),
    }
}

/// What comes after the last page: that the chapter is over, and the way to the next.
fn chapter_end(s: &State, k: &Kit) -> El {
    let label = s.reading.as_ref().map_or(String::new(), |r| r.chapter.label());
    let card = col().center().gap(12.0).child(quiet(k, format!("End of {label}")));
    match s.neighbour(1) {
        Some(next) => card.child(
            primary(format!("Next: {}", next.label()))
                .control_size(rune_kit::ControlSize::Large)
                .on_press(|s: &mut State| s.turn_chapter(1))
                .build(k)
                .key("end-next"),
        ),
        None => card
            .child(words("You are up to date", 17.0, 620.0, k.c.text_base))
            .child(
                primary("Back to the series")
                    .control_size(rune_kit::ControlSize::Large)
                    .on_press(State::close_reader)
                    .build(k)
                    .key("end-close"),
            ),
    }
}

/// What is between two chapters that are scrolled through without stopping.
fn passage(s: &State, k: &Kit, reading: &Reading) -> El {
    let card = col().center().gap(8.0).child(quiet(k, format!("End of {}", reading.chapter.label())));
    match s.neighbour_of(reading, 1) {
        Some(next) => card.child(words(next.label(), 17.0, 620.0, k.c.text_base)),
        None => card,
    }
}

// --- one long strip ------------------------------------------------------------------------------

fn strip_view(s: &State, cx: &mut Cx<State>, k: &Kit, reading: &Reading, room: [f32; 2]) -> El {
    // Chapters scrolled through in one go stay as wide as the first of them.
    if reading.native_width.get() == 0 {
        reading.native_width.set(reading.sizes.iter().map(|(w, _)| *w).find(|w| *w > 0).unwrap_or(0));
    }
    let native = match reading.native_width.get() {
        0 => 800,
        native => native,
    };
    let width = strip_width(s.settings.zoom, room[0], native, cx.env().scale);
    // Moving slowly, a whole point at a time would be seen as steps.
    let scale = cx.env().scale.max(0.5);
    let gap = if s.mode() == ReadMode::Spaced { GAP } else { 0.0 };
    let (above, below) = (reading.before.as_deref(), reading.below());
    [Some(reading), above, below].into_iter().flatten().for_each(|r| r.gap.set(gap));
    let length = reading.strip_length(width);
    let max = (length - room[1]).max(0.0);
    s.strip_width.set(width);
    s.strip_max.set(max);
    s.strip_height.set(room[1]);
    let offset = reading.strip_offset(width).clamp(0.0, s.strip_reach());
    reading.note_end(offset, max);
    reading.ask_around();
    // Only what is near the screen is built; a chapter can be hundreds of thousands of points.
    let (from, to) = (offset - room[1], offset + 2.0 * room[1]);
    let left = ((room[0] - width) / 2.0).max(0.0).floor();
    let base = reading.base;
    let mut cells = Vec::new();
    // Where each chapter begins, counted from where the open one does.
    let above = above.map(|r| (r, -r.strip_length(width)));
    for (reading, start) in [above, Some((reading, 0.0)), below.map(|r| (r, length))].into_iter().flatten() {
        let mut y = start;
        for page in 0..reading.count() {
            let height = display_height(&reading.sizes[page], width);
            if y + height >= from && y <= to {
                let pixels = &reading.pixels[page];
                let failed = reading.failed.contains_key(&page);
                let key = format!("page-{}-{page}", reading.session);
                let mut cell = el().key(key).absolute(left, base + y).size(width, height);
                if !pixels.ready() || failed {
                    // On a tall page the notice has to be where the screen is.
                    let top = (offset - y).clamp(0.0, (height - room[1]).max(0.0));
                    let seen = height.min(room[1]);
                    cell = cell.fill(oklch(0.13, 0.0, 0.0)).child(
                        col().absolute(0.0, top).size(width, seen).center().child(stand_in(k, reading, page)),
                    );
                }
                if !failed {
                    cell = cell.child(picture(pixels, reading.size(page), width).absolute(0.0, 0.0));
                }
                cells.push(cell);
            }
            y += height + gap;
        }
        if y + STRIP_END >= from && y <= to {
            let key = format!("strip-end-{}", reading.session);
            let card = if start == 0.0 && below.is_none() { chapter_end(s, k) } else { passage(s, k, reading) };
            cells.push(col().key(key).absolute(0.0, base + y).size(room[0], STRIP_END).center().child(card));
        }
    }
    let below = below.map_or(0.0, |r| r.strip_length(width));
    el().key("strip")
        .w_full()
        .h_full()
        .clip_rounded(0.0)
        .on_wheel(|s: &mut State, e: WheelEvent, tx: &mut Tx| {
            if e.mods.cmd || e.mods.ctrl {
                s.set_zoom(s.settings.zoom.step(if e.dy > 0.0 { 1 } else { -1 }));
                return true;
            }
            // A trackpad already moves smoothly; a wheel's notches are eased.
            if e.precise {
                tx.instant();
            }
            s.scroll_by(-e.dy);
            true
        })
        .on_press(|s: &mut State| s.reader_bars = !s.reader_bars)
        .no_focus_ring()
        .child(
            el().key(format!("strip-{}", reading.run))
                .absolute(0.0, 0.0)
                .size(room[0], base + length + below)
                .offset(0.0, -((base + offset) * scale).round() / scale)
                .offset_motion(Spring::new(0.2, 0.0))
                .children(cells),
        )
}

// --- page by page --------------------------------------------------------------------------------

fn paged_view(s: &State, cx: &mut Cx<State>, k: &Kit, reading: &Reading, room: [f32; 2]) -> El {
    let page = reading.page.get();
    reading.ask_around();
    if page >= reading.count() {
        return turning(s, col().w_full().h_full().center().child(chapter_end(s, k)), [0.0; 2]);
    }
    let (first, last) = reading.spread(s.mode().is_pairs());
    // Pages side by side are drawn equally tall.
    let h = (first..=last).map(|page| reading.size(page).1).max().unwrap_or(1);
    let wide = |page: usize| {
        let (w, own) = reading.size(page);
        w as f32 * h as f32 / own as f32
    };
    let w: f32 = (first..=last).map(wide).sum();
    let fit = (room[0] / w).min(room[1] / h as f32);
    let scale = match s.settings.zoom {
        Zoom::Factor(z) => fit * z,
        Zoom::Original => 1.0 / cx.env().scale.max(0.5),
    };
    let (width, height) = ((w * scale).max(1.0), (h as f32 * scale).max(1.0));
    let over = [((width - room[0]) / 2.0).max(0.0), ((height - room[1]) / 2.0).max(0.0)];
    // An enlarged page starts at its top, on the side reading starts from.
    let side = if s.mode().is_leftward() { -over[0] } else { over[0] };
    let shift = [side + reading.pan[0], over[1] + reading.pan[1]];
    let ready = |page: usize| reading.pixels[page].ready() && !reading.failed.contains_key(&page);
    let sheet = if first == last && !ready(first) {
        col().w_full().h_full().center().child(stand_in(k, reading, first))
    } else {
        let mut pages: Vec<usize> = (first..=last).collect();
        if s.mode().is_leftward() {
            pages.reverse();
        }
        let mut x = 0.0;
        let pages = pages.into_iter().map(|page| {
            let own = wide(page) * scale;
            let drawn = if ready(page) {
                picture(&reading.pixels[page], reading.size(page), own)
            } else {
                col().size(own, height).center().child(stand_in(k, reading, page))
            };
            x += own;
            drawn.absolute(x - own, 0.0)
        });
        el().size(width, height).children(pages.collect::<Vec<_>>()).absolute(
            ((room[0] - width) / 2.0 + shift[0].clamp(-over[0], over[0])).round(),
            ((room[1] - height) / 2.0 + shift[1].clamp(-over[1], over[1])).round(),
        )
    };
    turning(s, sheet.key(format!("sheet-{first}")), over)
}

/// A page with its left and right thirds to press for turning, and its middle for the bars.
fn turning(s: &State, sheet: El, over: [f32; 2]) -> El {
    let manga = s.mode().is_leftward();
    let pairs = s.mode().is_pairs();
    let zone = |key: &'static str, label: &'static str, grow: f32, by: isize| {
        el().key(key).role("button").label(label).w_full().h_full().grow(grow).no_focus_ring().on_press_tx(
            move |s: &mut State, tx: &mut Tx| {
                tx.instant();
                match by {
                    0 => s.reader_bars = !s.reader_bars,
                    by => s.turn_page(by),
                }
            },
        )
    };
    let failed = s.reading.as_ref().is_some_and(|r| {
        let (first, last) = r.spread(pairs);
        first >= r.count() || (first..=last).any(|page| r.failed.contains_key(&page))
    });
    let forward = if manga { -1 } else { 1 };
    let zones = if s.mode() == ReadMode::Down { col() } else { row() };
    let zones = zones
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .child(zone("zone-left", "Turn left", 1.0, -forward))
        .child(zone("zone-middle", "Show or hide the bars", 1.1, 0))
        .child(zone("zone-right", "Turn right", 1.0, forward));
    let whole = el()
        .key("sheet")
        .w_full()
        .h_full()
        .clip_rounded(0.0)
        .on_wheel(move |s: &mut State, e: WheelEvent, tx: &mut Tx| {
            tx.instant();
            if e.mods.cmd || e.mods.ctrl {
                s.set_zoom(s.settings.zoom.step(if e.dy > 0.0 { 1 } else { -1 }));
            } else {
                pan(s, e.dx, e.dy, over);
            }
            true
        });
    // A sheet with a button on it goes over the zones, so the button can be pressed.
    if failed { whole.child(zones).child(sheet) } else { whole.child(sheet).child(zones) }
}

/// Moves an enlarged page within what of it is off the screen: it starts at one corner, so it
/// can go twice the overhang one way and none the other.
fn pan(s: &mut State, dx: f32, dy: f32, over: [f32; 2]) {
    let x = if s.mode().is_leftward() { [0.0, 2.0 * over[0]] } else { [-2.0 * over[0], 0.0] };
    s.pan_or_turn(dx, dy, x, [-2.0 * over[1], 0.0]);
}

pub fn on_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let strip = s.mode().is_strip();
    let screenful = s.strip_height.get() * 0.85;
    // In a strip, going on from its end goes to the next chapter, or scrolls into it.
    let on = |s: &mut State| {
        if s.reading.as_ref().is_some_and(|r| r.at_end.get() && r.below().is_none()) {
            s.turn_chapter(1);
        } else {
            s.scroll_by(screenful);
        }
    };
    let left = if s.mode().is_leftward() { 1 } else { -1 };
    if !strip {
        tx.instant();
    }
    match &ev.key {
        Key::Escape if s.layouts => s.layouts = false,
        Key::Escape => s.close_reader(),
        Key::Down if strip => s.scroll_by(140.0),
        Key::Up if strip => s.scroll_by(-140.0),
        Key::PageDown if strip => on(s),
        Key::PageUp if strip => s.scroll_by(-screenful),
        Key::Home if strip => s.scroll_to_share(0.0),
        Key::End if strip => s.scroll_to_share(1.0),
        Key::Left if strip => s.turn_chapter(-1),
        Key::Right if strip => s.turn_chapter(1),
        Key::Left => s.turn_page(left),
        Key::Right => s.turn_page(-left),
        Key::Down | Key::PageDown => s.turn_page(1),
        Key::Up | Key::PageUp => s.turn_page(-1),
        Key::Home => s.go_to_page(0),
        Key::End => s.go_to_page(usize::MAX),
        Key::Text(t) => match t.as_str() {
            " " if strip && ev.mods.shift => s.scroll_by(-screenful),
            " " if strip => on(s),
            " " => s.turn_page(if ev.mods.shift { -1 } else { 1 }),
            "+" | "=" => s.set_zoom(s.settings.zoom.step(1)),
            "-" => s.set_zoom(s.settings.zoom.step(-1)),
            "0" => s.set_zoom(Zoom::default()),
            "1" => s.set_zoom(Zoom::Original),
            "n" | "N" => s.turn_chapter(1),
            "p" | "P" => s.turn_chapter(-1),
            "f" | "F" => tx.toggle_full_screen(),
            "m" | "M" => s.toggle_music(),
            "b" | "B" => s.toggle_mark(),
            "l" | "L" => keep_series(s),
            "s" | "S" => s.toggle_auto(),
            "[" => s.step_auto_speed(-1),
            "]" => s.step_auto_speed(1),
            "h" | "H" => s.reader_bars = !s.reader_bars,
            _ => return false,
        },
        _ => return false,
    }
    true
}
