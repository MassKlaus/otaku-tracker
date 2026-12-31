//! What the screens are made of: the app's colours, and the pieces more than one screen uses.

pub mod anime;
pub mod browse;
pub mod downloads;
pub mod history;
pub mod home;
pub mod icons;
pub mod library;
pub mod marks;
pub mod music;
pub mod reader;
pub mod series;
pub mod settings;
pub mod shell;
pub mod stats;
#[cfg(test)]
mod tests;
pub mod watch;

use rune::{
    Align, Color, Cx, El, GrowthSpec, Icon, LocalTime, ScrollSpec, SurfaceFit, TextEdit, TextStyle, Tx, col,
    el, oklch, row, text,
};
use rune_kit::{Button, ButtonVariant, IconButton, IconButtonVariant, Kit, PaletteSeed, TextInput};

use crate::app::State;
use crate::bridge::Trouble;
use crate::cache::now_ms;
use crate::model::Manga;
use crate::settings::Side;
use crate::store::{CoverEffect, Record};

pub const GAP: f32 = 18.0;
/// The space between the edge of a screen and what is on it.
pub const EDGE: f32 = 28.0;
/// How much taller than wide a cover is.
const COVER_SHAPE: f32 = 1.45;

pub fn kit(dark: bool) -> Kit {
    let mut k = Kit::from_palette(if dark {
        PaletteSeed {
            bg: oklch(0.17, 0.006, 270.0),
            fg: oklch(0.96, 0.003, 270.0),
            accent: oklch(0.68, 0.16, 262.0),
        }
    } else {
        PaletteSeed {
            bg: oklch(0.985, 0.002, 270.0),
            fg: oklch(0.22, 0.01, 270.0),
            accent: oklch(0.55, 0.19, 262.0),
        }
    });
    k.radius.md = 8.0;
    k
}

pub fn style(size: f32, weight: f32) -> TextStyle {
    TextStyle::new(size, weight)
}

pub fn words(s: impl Into<String>, size: f32, weight: f32, color: Color) -> El {
    text(s).font(style(size, weight)).color(color)
}

pub fn quiet(k: &Kit, s: impl Into<String>) -> El {
    words(s, 12.5, 400.0, k.c.text_muted)
}

pub fn section(k: &Kit, s: impl Into<String>) -> El {
    words(s, 15.0, 620.0, k.c.text_base)
}

/// The top of a screen: a way back if there is one, what this is, and what can be done with it.
pub fn header(s: &State, k: &Kit, title: impl Into<String>, about: impl Into<String>, actions: El) -> El {
    let (title, about) = (title.into(), about.into());
    let mut names = col().gap(3.0).min_w(0.0).grow(1.0).child(
        words(title, 22.0, 660.0, k.c.text_base).truncate(),
    );
    if !about.is_empty() {
        names = names.child(quiet(k, about).truncate());
    }
    row()
        .w_full()
        .items_center()
        .gap(12.0)
        .px(EDGE)
        .pt(22.0)
        .pb(16.0)
        .children((!s.trail.is_empty()).then(|| {
            IconButton::new(&icons::BACK)
                .variant(IconButtonVariant::Ghost)
                .label("Back")
                .help("Back (Esc)")
                .on_press(State::back)
                .build(k)
                .key("back")
        }))
        .child(names)
        .child(actions.items_center().gap(8.0))
}

pub fn button(label: impl Into<String>, icon: &'static Icon) -> Button {
    Button::new(label).icon(icon)
}

pub fn primary(label: impl Into<String>) -> Button {
    Button::new(label).variant(ButtonVariant::Contrast)
}

pub fn icon_button(icon: &'static Icon, label: &'static str) -> IconButton {
    IconButton::new(icon).variant(IconButtonVariant::GhostMuted).label(label).help(label)
}

/// A small round choice among others, such as a shelf or a tag.
pub fn chip(k: &Kit, key: String, label: String, on: bool) -> El {
    el().key(key)
        .role("button")
        .label(label.clone())
        .checked(on)
        .focusable(true)
        .px(12.0)
        .py(6.0)
        .radius(14.0)
        .fill(if on { k.c.text_base } else { k.c.surface_base })
        .hover(k.c.hover)
        .press_scale(0.97)
        .child(words(label, 12.5, 520.0, if on { k.c.bg_base } else { k.c.text_muted }))
}

/// The choice between the manga and the anime side of a screen that has both.
pub fn sides(k: &Kit, prefix: &str, now: Side, pick: fn(&mut State, Side)) -> El {
    let tabs = Side::ALL.into_iter().map(|side| {
        chip(k, format!("{prefix}-tab-{}", side.label()), side.label().to_string(), now == side)
            .on_press(move |s: &mut State| pick(s, side))
    });
    row().px(EDGE).pb(18.0).gap(8.0).children(tabs.collect::<Vec<_>>())
}

/// Small buttons over the corner of a cover.
pub fn corner(buttons: Vec<El>) -> El {
    let plates = buttons.into_iter().map(|b| el().radius(8.0).fill(Color::BLACK.alpha(0.6)).child(b));
    row().pin(None, Some(6.0), Some(6.0), None).gap(6.0).children(plates.collect::<Vec<_>>())
}

/// A field to type in, with something to do when Return is pressed.
pub fn field(
    k: &Kit,
    key: &'static str,
    edit: &TextEdit,
    placeholder: &str,
    icon: &'static Icon,
    of: impl for<'a> Fn(&'a mut State) -> &'a mut TextEdit + 'static,
    submit: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    TextInput::new(edit)
        .large()
        .width(None)
        .leading_icon(icon)
        .placeholder(placeholder)
        .label(placeholder)
        .on_edit(of)
        .on_submit(submit)
        .build(k)
        .key(key)
}

/// A screen's scrolling part.
pub fn scroll(k: &Kit, key: impl Into<String>, content: El) -> El {
    k.scroll_bar(
        col()
            .key(key)
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec { stick_bottom: false })
            .child(content),
    )
}

/// How wide the part of the window beside the navigation is.
pub fn room(cx: &Cx<State>) -> f32 {
    cx.window_layout("main").map_or(980.0, |r| r[2]).max(320.0)
}

/// How many covers fit side by side in some width, and how wide each is.
pub fn columns(width: f32) -> (usize, f32) {
    let inner = width - 2.0 * EDGE;
    let count = (((inner + GAP) / (158.0 + GAP)).floor() as usize).max(2);
    (count, ((inner - GAP * (count - 1) as f32) / count as f32).floor())
}

/// A grid of covers of any length: only what is near the screen is built.
pub fn grid(
    k: &Kit,
    key: &str,
    count: usize,
    width: f32,
    build: impl Fn(&State, usize, f32) -> Option<El> + 'static,
    near_end: impl Fn(&mut State) + 'static,
) -> El {
    let (across, card) = columns(width);
    let rows = count.div_ceil(across);
    let name = format!("{key}-rows");
    let list = col()
        .key(name)
        .w_full()
        .px(EDGE)
        .growth(GrowthSpec::default())
        .virtual_rows(
            rows,
            card * COVER_SHAPE + 78.0,
            move |_: &State, i| format!("row-{across}-{i}").into(),
            move |s: &State, i| {
                let cards = (i * across..((i + 1) * across).min(count)).filter_map(|at| build(s, at, card));
                row().w_full().gap(GAP).pb(GAP).items_start().children(cards.collect::<Vec<_>>())
            },
        )
        .on_visible_rows(move |s: &mut State, seen| {
            if seen.end + 2 >= rows {
                near_end(s);
                return true;
            }
            false
        });
    scroll(k, key.to_string(), list)
}

/// A cover, or its title's first letter on a colour of its own while there is none.
pub fn cover(s: &State, source: &str, url: &str, title: &str, width: f32, height: f32) -> El {
    cover_styled(s, None, source, url, title, CoverEffect::Normal, width, height)
}

/// A series' cover respecting its custom image, display name, and visual effect.
pub fn record_cover(s: &State, r: &Record, large: bool, width: f32, height: f32) -> El {
    let url = if large && !r.manga.large_cover.is_empty() {
        let large_url = &r.manga.large_cover;
        if s.images.cover_with_effect(&r.manga.source, large_url, r.cover_effect).is_some() {
            large_url
        } else {
            &r.manga.cover
        }
    } else {
        &r.manga.cover
    };
    cover_styled(
        s,
        r.custom_cover.then_some(r.manga.id),
        &r.manga.source,
        url,
        r.display_title(),
        r.cover_effect,
        width,
        height,
    )
}

pub fn cover_styled(
    s: &State,
    custom_id: Option<i64>,
    source: &str,
    url: &str,
    title: &str,
    effect: CoverEffect,
    width: f32,
    height: f32,
) -> El {
    let frame = el().size(width, height).radius(8.0);
    let pixels = if effect == CoverEffect::Hidden {
        None
    } else if let Some(id) = custom_id {
        s.images.custom_cover(id, effect)
    } else {
        s.images.cover_with_effect(source, url, effect)
    };
    match pixels {
        Some(pixels) => frame.pixels_fit(&pixels, SurfaceFit::Fill),
        None => {
            let hue = title.bytes().fold(7u32, |h, b| h.wrapping_mul(31).wrapping_add(u32::from(b))) % 360;
            let letter = title.chars().find(|c| c.is_alphanumeric()).unwrap_or('?');
            let (top, bot) = if effect == CoverEffect::Hidden {
                (oklch(0.28, 0.03, hue as f32), oklch(0.20, 0.02, hue as f32))
            } else {
                (oklch(0.46, 0.07, hue as f32), oklch(0.3, 0.05, hue as f32))
            };
            frame
                .gradient(top, bot)
                .center()
                .child(words(letter.to_uppercase().to_string(), width * 0.3, 700.0, Color::WHITE.alpha(0.75)))
        }
    }
}

/// What a cover in a grid says besides its picture.
#[derive(Default)]
pub struct Card<'a> {
    pub key: String,
    pub source: &'a str,
    pub cover: &'a str,
    pub title: &'a str,
    pub about: String,
    /// Shown on the opposite (right) side of `about`, such as a chapter count.
    pub about_right: String,
    /// If set, loads the series' local custom cover instead of the site's cover.
    pub custom_cover: Option<i64>,
    /// Visual effect applied to this cover.
    pub effect: CoverEffect,
    /// How many chapters or episodes came out and are still to be read or watched. It is said in
    /// the corner in place of the badge.
    pub fresh: usize,
    /// Said on the cover's corner.
    pub badge: Option<String>,
    /// A share, 0 to 1, drawn along the cover's foot.
    pub progress: Option<f32>,
}

/// The mark of something that came out and wasn't read or watched yet.
pub fn new_mark(k: &Kit, say: String) -> El {
    el().px(7.0).py(3.0).radius(7.0).fill(k.c.success.icon).child(words(say, 11.0, 700.0, Color::BLACK))
}

/// The same over the top left corner of a cover.
pub fn fresh_corner(k: &Kit, n: usize) -> El {
    el().pin(Some(8.0), Some(8.0), None, None).child(new_mark(k, format!("{n} new")))
}

/// When something was updated, for covers that are in that order.
pub fn updated(at: u64) -> String {
    if at > 0 { ago(at) } else { String::new() }
}

/// A menu with the orders covers can be in.
pub fn order_menu<T: Copy + PartialEq + 'static>(
    s: &State,
    k: &Kit,
    key: &'static str,
    orders: Vec<(T, &'static str)>,
    now: T,
    pick: fn(&mut State, T),
    layer: &mut Vec<El>,
) -> El {
    let labels: Vec<&str> = orders.iter().map(|(_, label)| *label).collect();
    let current = orders.iter().find(|(order, _)| *order == now).map(|(_, label)| *label);
    rune_kit::Select::new(key, &labels)
        .label("Order")
        .width(150.0)
        .current(current)
        .open(s.menu == Some(key))
        .on_toggle(move |s: &mut State| s.toggle_menu(key))
        .on_close(|s: &mut State| s.menu = None)
        .on_choose(move |s: &mut State, label: &str, _: &mut rune::Tx| {
            s.menu = None;
            if let Some((order, _)) = orders.iter().find(|(_, l)| *l == label) {
                pick(s, *order);
                s.save_settings();
            }
        })
        .build(k, layer)
}

pub fn card(s: &State, k: &Kit, width: f32, card: Card) -> El {
    let height = (width * COVER_SHAPE).round();
    let mut picture = el().size(width, height).child(cover_styled(
        s,
        card.custom_cover,
        card.source,
        card.cover,
        card.title,
        card.effect,
        width,
        height,
    ));
    if card.fresh > 0 {
        picture = picture.child(fresh_corner(k, card.fresh));
    } else if let Some(badge) = card.badge {
        picture = picture.child(
            el().pin(Some(8.0), Some(8.0), None, None)
                .px(7.0)
                .py(3.0)
                .radius(7.0)
                .fill(k.c.bg_accent)
                .child(words(badge, 11.0, 650.0, Color::WHITE)),
        );
    }
    if let Some(share) = card.progress {
        picture = picture.child(
            el().pin(Some(8.0), None, Some(8.0), Some(8.0)).child(bar(k, width - 16.0, share, 4.0)),
        );
    }
    let subtitle = if card.about_right.is_empty() {
        words(card.about, 12.0, 400.0, k.c.text_muted).truncate().w_full()
    } else {
        row()
            .w_full()
            .items_center()
            .justify_between()
            .gap(6.0)
            .child(words(card.about, 12.0, 400.0, k.c.text_muted).truncate().grow(1.0).min_w(0.0))
            .child(words(card.about_right, 12.0, 520.0, k.c.text_muted))
    };
    col()
        .key(card.key)
        .role("button")
        .label(card.title.to_string())
        .focusable(true)
        .w(width)
        .gap(8.0)
        .radius(8.0)
        .press_scale(0.98)
        .cursor(rune::Cursor::Pointer)
        .child(picture)
        .child(
            col()
                .w_full()
                .gap(2.0)
                .child(words(card.title.to_string(), 13.0, 560.0, k.c.text_base).max_lines(2).w_full())
                .child(subtitle),
        )
}

/// A cover for a series found on some source.
pub fn found(s: &State, k: &Kit, width: f32, prefix: &str, manga: &Manga, about: String) -> El {
    let record = s.record(manga.id);
    let kept = record.is_some_and(|r| r.in_library);
    let fresh = record.map_or(0, Record::news);
    let title = record.map_or(manga.title.as_str(), Record::display_title);
    let custom_cover = record.filter(|r| r.custom_cover).map(|_| manga.id);
    let effect = record.map_or(CoverEffect::Normal, |r| r.cover_effect);
    let chapters = if !manga.chapters.is_empty() {
        manga.chapters.len()
    } else if let Some(n) = record.map(|r| r.chapters().len()).filter(|n| *n > 0) {
        n
    } else {
        s.search.as_ref().and_then(|search| search.chapter_counts.get(&manga.id).copied()).unwrap_or(0)
    };
    let about_right = if chapters > 0 { format!("{chapters} ch") } else { String::new() };
    let (open, keep) = (manga.clone(), manga.clone());
    let add = (!kept).then(|| {
        icon_button(&icons::HEART, "Add to your library")
            .on_press(move |s: &mut State| s.keep_found(keep.clone()))
            .build(k)
            .key(format!("{prefix}-add-{}", manga.id))
    });
    card(
        s,
        k,
        width,
        Card {
            key: format!("{prefix}-{}", manga.id),
            source: &manga.source,
            cover: &manga.cover,
            title,
            about,
            about_right,
            custom_cover,
            effect,
            fresh,
            badge: kept.then(|| "In library".to_string()),
            progress: None,
        },
    )
    .on_press(move |s: &mut State| s.open_found(open.clone()))
    .child(corner(add.into_iter().collect()))
}

/// How much of something is done.
pub fn bar(k: &Kit, width: f32, share: f32, height: f32) -> El {
    el().size(width, height).radius(height / 2.0).fill(Color::BLACK.alpha(0.35)).child(
        el().size((width * share.clamp(0.0, 1.0)).max(height), height).radius(height / 2.0).fill(k.c.bg_accent),
    )
}

/// What a screen says when it has nothing to show.
pub fn empty(k: &Kit, icon: &'static Icon, title: &str, body: &str, action: Option<El>) -> El {
    col()
        .w_full()
        .grow(1.0)
        .center()
        .gap(8.0)
        .padding(40.0)
        .child(
            el().size(56.0, 56.0)
                .radius(28.0)
                .fill(k.c.surface_base)
                .center()
                .mb(6.0)
                .child(rune::icon(icon, 24.0).color(k.c.icon_muted)),
        )
        .child(words(title, 16.0, 620.0, k.c.text_base))
        .child(quiet(k, body).wrap().align(Align::Center).max_w(420.0))
        .children(action.map(|a| el().pt(10.0).child(a)))
}

pub fn busy(k: &Kit, what: &str) -> El {
    col()
        .w_full()
        .grow(1.0)
        .center()
        .gap(12.0)
        .padding(40.0)
        .child(rune_kit::Spinner::new().size(22.0).build(k))
        .child(quiet(k, what))
}

/// What went wrong, and what can be done about it. `more` are buttons that fit the place it
/// went wrong in.
pub fn trouble(k: &Kit, e: &Trouble, retry: impl Fn(&mut State) + 'static, more: Vec<El>) -> El {
    let url = e.url.clone();
    let mut actions = row().gap(8.0).pt(10.0).child(
        button("Try again", &icons::RELOAD).on_press(retry).build(k).key("trouble-retry"),
    );
    if url.starts_with("http") {
        actions = actions.child(open_link(k, "Open in browser", url).key("trouble-open"));
    }
    col()
        .w_full()
        .grow(1.0)
        .center()
        .gap(8.0)
        .padding(40.0)
        .child(rune::icon(&icons::WARNING, 26.0).color(k.c.warning.icon))
        .child(words(e.message.clone(), 15.0, 600.0, k.c.text_base).wrap().align(Align::Center).max_w(520.0))
        .child(quiet(k, e.advice()).wrap().align(Align::Center).max_w(460.0))
        .child(actions.children(more))
}

/// A button that opens an address in the person's own browser.
pub fn open_link(k: &Kit, label: &str, url: String) -> El {
    button(label, &icons::OUTSIDE)
        .on_press_tx(move |s: &mut State, tx: &mut Tx| {
            if tx.open_url(&url).is_err() {
                s.say("The browser couldn't be opened");
            }
        })
        .build(k)
}

/// The icon of a site, or its first letter.
pub fn site_icon(s: &State, k: &Kit, domain: &str, title: &str, size: f32) -> El {
    let frame = el().size(size, size).radius(size * 0.24);
    match s.images.icon(domain) {
        Some(pixels) => frame.pixels_fit(&pixels, SurfaceFit::Fit),
        None => frame.fill(k.c.surface_raised).center().child(words(
            title.chars().next().unwrap_or('?').to_uppercase().to_string(),
            size * 0.5,
            650.0,
            k.c.text_muted,
        )),
    }
}

/// `just now`, `5 min ago`, `3 days ago`, then the date.
pub fn ago(ms: u64) -> String {
    let seconds = now_ms().saturating_sub(ms) / 1000;
    match seconds {
        0..60 => "just now".to_string(),
        60..3600 => format!("{} min ago", seconds / 60),
        3600..86_400 => format!("{} h ago", seconds / 3600),
        86_400..172_800 => "yesterday".to_string(),
        172_800..604_800 => format!("{} days ago", seconds / 86_400),
        _ => date(ms as i64),
    }
}

const MONTHS: [&str; 12] =
    ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

pub fn date(ms: i64) -> String {
    let t = LocalTime::at(ms);
    let month = MONTHS[(t.month as usize - 1).min(11)];
    if t.year == LocalTime::at(now_ms() as i64).year {
        format!("{} {month}", t.day)
    } else {
        format!("{} {month} {}", t.day, t.year)
    }
}

/// The day something happened, as a heading: `Today`, `Yesterday`, `3 Mar`.
pub fn day(ms: u64) -> String {
    let same = |a: u64, b: u64| {
        let (a, b) = (LocalTime::at(a as i64), LocalTime::at(b as i64));
        (a.year, a.month, a.day) == (b.year, b.month, b.day)
    };
    let now = now_ms();
    if same(ms, now) {
        "Today".to_string()
    } else if same(ms, now.saturating_sub(86_400_000)) {
        "Yesterday".to_string()
    } else {
        date(ms as i64)
    }
}

pub fn size_label(bytes: u64) -> String {
    let mb = bytes as f64 / 1_048_576.0;
    if mb >= 1024.0 {
        format!("{:.1} GB", mb / 1024.0)
    } else if mb >= 10.0 || bytes == 0 {
        format!("{mb:.0} MB")
    } else {
        format!("{mb:.1} MB")
    }
}

/// Joins what is known with dots, leaving out what isn't.
pub fn facts<const N: usize>(parts: [&str; N]) -> String {
    parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" · ")
}

#[cfg(test)]
mod pieces {
    use super::*;

    #[test]
    fn covers_fill_the_width() {
        let (count, card) = columns(980.0);
        assert_eq!(count, 5);
        assert!(card * 5.0 + GAP * 4.0 <= 980.0 - 2.0 * EDGE);
        assert_eq!(columns(100.0).0, 2);
    }

    #[test]
    fn sizes_and_facts_read_well() {
        assert_eq!(size_label(0), "0 MB");
        assert_eq!(size_label(5 * 1_048_576 + 524_288), "5.5 MB");
        assert_eq!(size_label(3 << 30), "3.0 GB");
        assert_eq!(facts(["a", "", "b"]), "a · b");
    }

    #[test]
    fn times_are_told_the_short_way() {
        assert_eq!(ago(now_ms()), "just now");
        assert_eq!(ago(now_ms() - 3 * 86_400_000), "3 days ago");
        assert_eq!(day(now_ms()), "Today");
        assert_eq!(day(now_ms() - 86_400_000), "Yesterday");
    }
}
