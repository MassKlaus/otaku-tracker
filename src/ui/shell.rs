//! The window around every screen: the navigation, and what floats above it all.

use rune::{Cx, El, Icon, Key, KeyEvent, Tx, col, el, row, text};
use rune_kit::{ButtonVariant, Dialog, Kit, Spinner};

use super::{icons, quiet, style, words};
use crate::app::{Engine, Screen, State};
use crate::settings::{Appearance, Side};
use crate::{episodes, ui};

const TABS: [(&str, &str, &Icon, Screen); 8] = [
    ("tab-home", "Home", &icons::HOME, Screen::Home),
    ("tab-library", "Library", &icons::LIBRARY, Screen::Library),
    ("tab-browse", "Browse", &icons::BROWSE, Screen::Browse),
    ("tab-anime", "Anime", &icons::ANIME, Screen::Anime),
    ("tab-history", "History", &icons::HISTORY, Screen::History),
    ("tab-downloads", "Downloads", &icons::DOWNLOAD, Screen::Downloads),
    ("tab-music", "Music", &icons::MUSIC, Screen::Music),
    ("tab-settings", "Settings", &icons::SETTINGS, Screen::Settings),
];

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    let dark = match s.settings.appearance {
        Appearance::System => cx.system_dark(),
        Appearance::Dark => true,
        Appearance::Light => false,
    };
    // Pages and anime are viewed in the dark, whatever the rest of the app looks like.
    let k = &ui::kit(dark || matches!(s.screen, Screen::Reader | Screen::Watch));
    let mut layer: Vec<El> = ui::music::floating(s, k).into_iter().collect();
    let body = if s.screen == Screen::Reader {
        ui::reader::view(s, cx, k, &mut layer)
    } else if s.screen == Screen::Watch {
        ui::watch::view(s, cx, k)
    } else {
        let screen = match &s.screen {
            Screen::Home => ui::home::view(s, cx, k, &mut layer),
            Screen::Library => ui::library::view(s, cx, k, &mut layer),
            Screen::Browse => ui::browse::view(s, cx, k),
            Screen::Sources => ui::browse::sources(s, k, &mut layer),
            Screen::Source(name) => ui::browse::source(s, cx, k, name, &mut layer),
            Screen::Anime => ui::anime::view(s, cx, k, &mut layer),
            Screen::Title(id) => ui::anime::title(s, cx, k, *id, &mut layer),
            Screen::History => ui::history::view(s, k),
            Screen::Marks => ui::marks::view(s, cx, k),
            Screen::Stats => ui::stats::view(s, cx, k),
            Screen::Downloads => ui::downloads::view(s, k),
            Screen::Music => ui::music::view(s, k, &mut layer),
            Screen::Settings => ui::settings::view(s, k),
            Screen::Series(id) => ui::series::view(s, k, *id, &mut layer),
            Screen::Alternatives(id) => ui::browse::alternatives(s, cx, k, *id),
            Screen::Reader | Screen::Watch => el(),
        };
        row()
            .w_full()
            .h_full()
            .fill(k.c.bg_base)
            .child(navigation(s, k))
            .child(col().key("main").grow(1.0).min_w(0.0).h_full().child(screen))
    };
    if let Some(ready) = &s.update_ready {
        let bottom = if s.note.is_some() { 76.0 } else { 26.0 };
        layer.push(
            row()
                .key("update-ready-place")
                .pin(Some(0.0), None, Some(0.0), Some(bottom))
                .justify_center()
                .child(
                    row()
                        .key("update-ready-banner")
                        .role("status")
                        .px(14.0)
                        .py(9.0)
                        .gap(12.0)
                        .items_center()
                        .radius(12.0)
                        .fill(k.c.surface_base)
                        .border(1.0, k.c.border_strong)
                        .shadow(8.0, 28.0, rune::Color::BLACK.alpha(0.35))
                        .hit()
                        .child(words(ready.summary(), 13.0, 560.0, k.c.text_base))
                        .child(
                            rune_kit::Button::new("Restart now")
                                .variant(ButtonVariant::Contrast)
                                .on_press(State::restart_for_update)
                                .build(k)
                                .key("update-restart-now"),
                        )
                        .child(
                            rune_kit::Button::new("Later")
                                .variant(ButtonVariant::Ghost)
                                .on_press(|s: &mut State| s.update_ready = None)
                                .build(k)
                                .key("update-restart-later"),
                        ),
                ),
        );
    }
    if let Some(note) = &s.note {
        layer.push(
            row().key("note-place").pin(Some(0.0), None, Some(0.0), Some(26.0)).justify_center().inert().child(
                el().key(format!("note-{}", note.id))
                    .role("status")
                    .px(16.0)
                    .py(10.0)
                    .radius(10.0)
                    .fill(k.c.bg_inverse)
                    .shadow(6.0, 24.0, rune::Color::BLACK.alpha(0.28))
                    .child(words(note.text.clone(), 13.0, 520.0, k.c.text_inverse)),
            ),
        );
    }
    if let Some(tagging) = &s.tagging {
        ui::music::genre_picker(s, k, tagging, &mut layer);
    }
    if let Some(naming) = &s.naming {
        ui::library::naming(k, naming, &mut layer);
    }
    if let Some(customizing) = &s.customizing {
        ui::series::customizing(s, k, customizing, &mut layer);
    }
    if let Some(noting) = &s.noting {
        ui::marks::noting(k, noting, &mut layer);
    }
    if let Some(confirm) = &s.confirm {
        Dialog::new("confirm", confirm.title.clone())
            .open(true)
            .fit()
            .on_close(|s: &mut State| s.confirm = None)
            .child(
                col()
                    .w_full()
                    .px(16.0)
                    .pb(16.0)
                    .gap(18.0)
                    .child(words(confirm.body.clone(), 13.5, 420.0, k.c.text_muted).wrap().w_full())
                    .child(
                        row()
                            .w_full()
                            .justify_end()
                            .gap(8.0)
                            .child(
                                rune_kit::Button::new("Cancel")
                                    .variant(ButtonVariant::Ghost)
                                    .on_press(|s: &mut State| s.confirm = None)
                                    .build(k)
                                    .key("confirm-no"),
                            )
                            .child(
                                rune_kit::Button::new(confirm.yes)
                                    .variant(ButtonVariant::Danger)
                                    .on_press(State::confirmed)
                                    .build(k)
                                    .key("confirm-yes"),
                            ),
                    ),
            )
            .build(k, &mut layer);
    }
    rune_kit::root(body, layer)
}

/// The tab a screen belongs to.
fn tab_of(s: &State) -> Screen {
    let main = |screen: &Screen| match screen {
        Screen::Marks | Screen::Stats => Some(Screen::History),
        screen => TABS.iter().any(|(.., tab)| tab == screen).then(|| screen.clone()),
    };
    if matches!(s.screen, Screen::Source(_) | Screen::Sources) {
        return Screen::Browse;
    }
    std::iter::once(&s.screen).chain(s.trail.iter().rev()).find_map(main).unwrap_or(Screen::Home)
}

fn navigation(s: &State, k: &Kit) -> El {
    let active = tab_of(s);
    let new: usize = s.with_new().iter().map(|r| r.news()).sum();
    let episodes_new: u32 = s.anime.list.iter().map(|w| w.fresh).sum();
    let [fetching, waiting, failed, _] = episodes::tally(&s.anime.jobs);
    let coming = s.queue.active + s.queue.queued + fetching + waiting;
    let tabs = TABS.iter().enumerate().map(|(n, (key, label, icon, screen))| {
        let on = active == *screen;
        let count = match screen {
            Screen::Library if new > 0 => new.to_string(),
            Screen::Anime if episodes_new > 0 => episodes_new.to_string(),
            Screen::Downloads if coming > 0 => coming.to_string(),
            Screen::Downloads if s.queue.failed + failed > 0 => "!".to_string(),
            _ => String::new(),
        };
        let ink = if on { k.c.text_base } else { k.c.text_muted };
        let mut tab = row()
            .key(*key)
            .role("tab")
            .label(*label)
            .checked(on)
            .focusable(true)
            .w_full()
            .items_center()
            .gap(11.0)
            .px(12.0)
            .py(9.0)
            .radius(9.0)
            .hover(k.c.hover)
            .help_side(rune::Side::Right)
            .help(format!("Ctrl+{}", n + 1))
            .on_press(move |s: &mut State| s.tab(screen.clone()))
            .child(rune::icon(icon, 17.0).color(if on { k.c.icon_accent } else { k.c.icon_muted }))
            .child(text(*label).font(style(13.5, if on { 600.0 } else { 500.0 })).color(ink).grow(1.0));
        if on {
            tab = tab.fill(k.c.surface_base);
        }
        if !count.is_empty() {
            tab = tab.child(
                el().px(7.0)
                    .py(2.0)
                    .radius(8.0)
                    .fill(k.c.bg_accent)
                    .child(words(count, 11.0, 650.0, rune::Color::WHITE)),
            );
        }
        tab
    });
    col()
        .w(204.0)
        .h_full()
        .px(12.0)
        .pt(20.0)
        .pb(16.0)
        .gap(3.0)
        .fill(k.c.bg_deep)
        .border_sides([0.0, 1.0, 0.0, 0.0], k.c.border_muted)
        .child(el().px(12.0).pb(14.0).child(words("Otaku Tracker", 15.5, 680.0, k.c.text_base)))
        .children(tabs.collect::<Vec<_>>())
        .child(el().grow(1.0))
        .children(doing(s, k))
}

/// What is going on behind the screens, at the foot of the navigation.
fn doing(s: &State, k: &Kit) -> Vec<El> {
    let line = |words: String| {
        row()
            .px(12.0)
            .py(5.0)
            .gap(9.0)
            .items_center()
            .child(Spinner::new().size(13.0).build(k))
            .child(quiet(k, words).truncate())
    };
    let mut lines = Vec::new();
    match &s.engine {
        Engine::Starting => lines.push(line("Starting sources…".to_string())),
        Engine::Ready => {}
        Engine::Failed(e) => lines.push(
            col()
                .key("engine-failed")
                .padding(12.0)
                .gap(6.0)
                .radius(9.0)
                .fill(k.c.warning.bg)
                .child(words(e.message.clone(), 12.0, 600.0, k.c.warning.fg).wrap())
                .child(words(e.advice(), 11.5, 400.0, k.c.text_muted).wrap())
                .child(
                    rune_kit::Button::new("Try again")
                        .on_press(State::start_engine)
                        .build(k)
                        .key("engine-retry"),
                ),
        ),
    }
    if let Some((done, all)) = s.checking {
        lines.push(line(format!("New chapters: {done} of {all}")));
    }
    if s.anime.checking {
        lines.push(line("Looking for new episodes".to_string()));
    }
    if let Some((done, all)) = s.bringing {
        lines.push(line(format!("From your phone: {done} of {all}")));
    }
    if let Some(what) = s.plugin_work {
        lines.push(line(what.to_string()));
    }
    lines
}

/// Keys that work anywhere. Reading has its own on top.
pub fn on_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if matches!(ev.key, Key::Function(11)) {
        tx.toggle_full_screen();
        return true;
    }
    if let Key::Command(c) = ev.key {
        if let Some((.., screen)) = c.to_digit(10).and_then(|n| TABS.get((n as usize).checked_sub(1)?)) {
            if s.screen == Screen::Reader {
                s.close_reader();
            }
            if s.screen == Screen::Watch {
                s.close_watch();
            }
            s.tab(screen.clone());
            return true;
        }
        if (c == 'k' || c == 'f') && !matches!(s.screen, Screen::Reader | Screen::Watch) {
            let field = match s.screen {
                Screen::Library => "library-search",
                Screen::Anime => "anime-search",
                Screen::Sources => "sources-filter",
                Screen::Source(_) => "feed-search",
                _ => {
                    if s.screen != Screen::Browse {
                        s.tab(Screen::Browse);
                    }
                    "search"
                }
            };
            tx.focus(field, true);
            return true;
        }
    }
    if s.screen == Screen::Reader && s.confirm.is_none() && s.noting.is_none() {
        return ui::reader::on_key(s, ev, tx);
    }
    if s.screen == Screen::Watch && s.confirm.is_none() {
        return ui::watch::on_key(s, ev, tx);
    }
    match ev.key {
        Key::Escape => s.back(),
        Key::Left if ev.mods.alt => s.back(),
        Key::Function(5) => match s.screen {
            Screen::Series(id) => s.load_series(id),
            Screen::Source(_) => s.refine_feed(|_| {}),
            Screen::Home if s.settings.home == Side::Anime => s.check_for_episodes(),
            Screen::Home => s.check_for_new(true, true),
            Screen::Library => s.check_for_new(true, false),
            _ => return false,
        },
        _ => return false,
    }
    true
}
