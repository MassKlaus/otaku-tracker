//! Built-in anime video player screen: full-window video surface, WebVTT subtitle overlay,
//! floating Skip Intro / Skip Outro pill, top bar (Sub/Dub, quality/server picker, mpv escape
//! hatch, fullscreen), bottom transport bar (play/pause, seek timeline with skip markers,
//! prev/next episode, volume), and keyboard shortcuts.

use rune::{Cx, Drag, El, Key, KeyEvent, SurfaceFit, Tx, col, el, oklch, row};
use rune_kit::{ButtonVariant, IconButton, IconButtonVariant, Kit, Spinner};

use super::{busy, button, icons, primary, quiet, trouble, words};
use crate::anime::Watching;
use crate::app::State;
use crate::miruro::{AudioMode, SkipKind};
use crate::video::format_time;

pub fn view(s: &State, cx: &mut Cx<State>, k: &Kit) -> El {
    let Some(w) = &s.watching else { return el() };
    let room = cx.window_layout("watch").map_or([1180.0, 800.0], |r| [r[2], r[3]]);

    let center: El = if w.loading {
        busy(k, &format!("Finding streams for episode {}…", w.episode))
    } else if let Some(e) = &w.trouble {
        trouble(k, e, State::reload_watch, Vec::new())
    } else if let Some(err) = w.player.as_ref().and_then(|p| p.error()) {
        col()
            .center()
            .gap(12.0)
            .padding(28.0)
            .child(rune::icon(&icons::WARNING, 26.0).color(k.c.warning.icon))
            .child(words("Playback failed", 16.0, 620.0, k.c.text_base))
            .child(quiet(k, err).wrap().max_w(460.0))
            .child(
                row()
                    .gap(10.0)
                    .child(primary("Try again").on_press(State::reload_watch).build(k).key("watch-retry"))
                    .child(
                        button("Open in mpv", &icons::OUTSIDE)
                            .on_press(State::open_watch_in_mpv)
                            .build(k)
                            .key("watch-err-mpv"),
                    ),
            )
    } else if let Some(player) = &w.player {
        let pixels = player.pixels();
        let mut stage = el()
            .key("video-stage")
            .w_full()
            .h_full()
            .center()
            .on_press(|s: &mut State| {
                s.menu = None;
                s.watch_bars = !s.watch_bars;
            })
            .child(el().w_full().h_full().pixels_fit(&pixels, SurfaceFit::Fit));

        if player.buffering() {
            stage = stage.child(
                row()
                    .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                    .center()
                    .inert()
                    .child(
                        row()
                            .px(16.0)
                            .py(10.0)
                            .gap(10.0)
                            .radius(10.0)
                            .fill(rune::Color::BLACK.alpha(0.72))
                            .items_center()
                            .child(Spinner::new().size(18.0).build(k))
                            .child(words("Buffering…", 13.5, 560.0, rune::Color::WHITE)),
                    ),
            );
        }
        stage
    } else {
        busy(k, "Starting player…")
    };

    let mut whole = el()
        .key("watch")
        .w_full()
        .h_full()
        .fill(oklch(0.06, 0.0, 0.0))
        .child(col().w_full().h_full().child(center));

    // WebVTT subtitle overlay above the bottom bar.
    if let Some(sub) = w.active_subtitle() {
        let bottom_offset = if s.watch_bars { 92.0 } else { 36.0 };
        whole = whole.child(
            row()
                .key("subtitles")
                .pin(Some(24.0), None, Some(24.0), Some(bottom_offset))
                .justify_center()
                .inert()
                .child(
                    el().px(14.0)
                        .py(6.0)
                        .radius(8.0)
                        .fill(rune::Color::BLACK.alpha(0.74))
                        .max_w((room[0] - 96.0).max(320.0))
                        .child(
                            words(sub, 18.0, 600.0, rune::Color::WHITE)
                                .wrap()
                                .align(rune::Align::Center),
                        ),
                ),
        );
    }

    // Floating Skip Intro / Skip Outro button when playback enters a skip window.
    if let Some((_, skip)) = w.active_skip() {
        let bottom_offset = if s.watch_bars { 96.0 } else { 34.0 };
        whole = whole.child(
            el().key("skip-pill")
                .pin(None, None, Some(28.0), Some(bottom_offset))
                .child(
                    primary(skip.kind.label())
                        .control_size(rune_kit::ControlSize::Large)
                        .on_press(State::skip_active_range)
                        .build(k)
                        .key("skip-btn"),
                ),
        );
    }

    let ready = !w.loading && w.trouble.is_none() && w.player.is_some();
    if s.watch_bars || !ready {
        whole = whole.child(top_bar(s, k, w));
        if ready {
            whole = whole.child(bottom_bar(s, k, w));
        }
        if s.menu == Some("watch-sources") && !w.media.sources.is_empty() {
            whole = whole.child(source_menu(k, w));
        }
    } else if let Some(player) = &w.player {
        let dur = player.duration();
        let share = if dur > 0.0 { (player.position() / dur).clamp(0.0, 1.0) as f32 } else { 0.0 };
        whole = whole.child(
            el().pin(Some(0.0), None, None, Some(0.0))
                .size((room[0] * share).max(2.0), 2.5)
                .fill(k.c.bg_accent)
                .inert(),
        );
    }

    whole
}

fn bar_panel(k: &Kit, bar: El) -> El {
    bar.fill(k.c.bg_deep.alpha(0.92)).hit()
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

fn top_bar(s: &State, k: &Kit, w: &Watching) -> El {
    let ep_label = if w.local_file.is_some() {
        format!("Episode {} · Offline ({})", w.episode, w.mode.label())
    } else {
        format!("Episode {} · {}", w.episode, w.mode.label())
    };
    let next_mode = match w.mode {
        AudioMode::Sub => AudioMode::Dub,
        AudioMode::Dub => AudioMode::Sub,
    };
    let source_label = w
        .active_source()
        .map(crate::miruro::StreamSource::label)
        .unwrap_or_else(|| if w.local_file.is_some() { "Offline".to_string() } else { "Quality".to_string() });

    let mut bar = row()
        .pin(Some(0.0), Some(0.0), Some(0.0), None)
        .h(58.0)
        .px(14.0)
        .gap(10.0)
        .items_center()
        .child(tool(k, "watch-back", &icons::BACK, "Close player (Esc)", State::close_watch))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(words(w.title.clone(), 14.0, 620.0, k.c.text_base).truncate())
                .child(quiet(k, ep_label).truncate()),
        );

    bar = bar
        .child(
            rune_kit::Button::new("Previous")
                .help("Previous episode (P)")
                .disabled(w.neighbour(-1).is_none())
                .on_press(|s: &mut State| s.step_watch_episode(-1))
                .build(k)
                .key("watch-prev"),
        )
        .child(
            rune_kit::Button::new("Next")
                .help("Next episode (N)")
                .disabled(w.neighbour(1).is_none())
                .on_press(|s: &mut State| s.step_watch_episode(1))
                .build(k)
                .key("watch-next"),
        )
        .child(
            rune_kit::Button::new(w.mode.label())
                .help(format!("Switch to {}", next_mode.label()))
                .on_press(move |s: &mut State| s.switch_watch_mode(next_mode))
                .build(k)
                .key("watch-mode"),
        );

    if !w.media.sources.is_empty() {
        bar = bar.child(
            rune_kit::Button::new(source_label)
                .help("Choose quality or server")
                .on_press(|s: &mut State| s.toggle_menu("watch-sources"))
                .build(k)
                .key("watch-source-btn"),
        );
    }

    if !w.subtitles.is_empty() {
        bar = bar.child(
            rune_kit::Button::new(if w.subtitles_on { "CC On" } else { "CC Off" })
                .variant(if w.subtitles_on { ButtonVariant::Contrast } else { ButtonVariant::default() })
                .help("Toggle subtitles (C)")
                .on_press(|s: &mut State| {
                    if let Some(w) = &mut s.watching {
                        w.subtitles_on = !w.subtitles_on;
                    }
                })
                .build(k)
                .key("watch-cc"),
        );
    }

    bar = bar
        .child(tool(k, "watch-mpv", &icons::OUTSIDE, "Open in external mpv", State::open_watch_in_mpv))
        .child(
            IconButton::new(&icons::FULL)
                .variant(IconButtonVariant::Ghost)
                .control_size(rune_kit::ControlSize::Large)
                .label("Full screen (F)")
                .help("Full screen (F)")
                .on_press_tx(|_: &mut State, tx: &mut Tx| tx.toggle_full_screen())
                .build(k)
                .key("watch-full"),
        );

    let _ = s;
    bar_panel(k, bar.key("watch-top"))
}

fn bottom_bar(s: &State, k: &Kit, w: &Watching) -> El {
    let Some(player) = &w.player else { return el() };
    let paused = player.paused();
    let muted = player.muted();
    let vol = player.volume();
    let pos = player.position();
    let dur = player.duration();
    let time_text = if dur > 0.0 {
        format!("{} / {}", format_time(pos), format_time(dur))
    } else {
        format_time(pos)
    };

    let bar = col()
        .pin(Some(0.0), None, Some(0.0), Some(0.0))
        .px(18.0)
        .pt(8.0)
        .pb(12.0)
        .gap(6.0)
        .child(timeline(k, w, pos, dur))
        .child(
            row()
                .w_full()
                .items_center()
                .gap(10.0)
                .child(tool(
                    k,
                    "watch-play",
                    if paused { &icons::PLAY } else { &icons::PAUSE },
                    if paused { "Play (Space)" } else { "Pause (Space)" },
                    |s| {
                        if let Some(p) = s.watching.as_ref().and_then(|w| w.player.as_ref()) {
                            p.toggle_pause();
                        }
                    },
                ))
                .child(
                    rune_kit::Button::new("-10s")
                        .help("Back 10 seconds (J)")
                        .on_press(|s: &mut State| seek_by(s, -10.0))
                        .build(k)
                        .key("watch-back-10"),
                )
                .child(
                    rune_kit::Button::new("+10s")
                        .help("Forward 10 seconds (L)")
                        .on_press(|s: &mut State| seek_by(s, 10.0))
                        .build(k)
                        .key("watch-fwd-10"),
                )
                .child(words(time_text, 12.5, 560.0, k.c.text_base))
                .child(el().grow(1.0))
                .child(tool(
                    k,
                    "watch-mute",
                    &icons::VOLUME,
                    if muted { "Unmute (M)" } else { "Mute (M)" },
                    |s| {
                        if let Some(p) = s.watching.as_ref().and_then(|w| w.player.as_ref()) {
                            p.toggle_mute();
                        }
                    },
                ))
                .child(volume_slider(k, if muted { 0.0 } else { vol })),
        );

    let _ = s;
    bar_panel(k, bar.key("watch-bottom"))
}

fn timeline(k: &Kit, w: &Watching, pos: f64, dur: f64) -> El {
    let share = if dur > 0.0 { (pos / dur).clamp(0.0, 1.0) as f32 } else { 0.0 };
    let mut track = el().w_full().h(6.0).radius(3.0).fill(k.c.border_strong);

    // Draw intro/outro skip segments on the timeline.
    if dur > 1.0 {
        for r in &w.media.skips {
            let left = (r.start / dur).clamp(0.0, 1.0) as f32;
            let right = (r.end / dur).clamp(0.0, 1.0) as f32;
            let color = match r.kind {
                SkipKind::Intro => oklch(0.75, 0.16, 150.0).alpha(0.7),
                SkipKind::Outro => oklch(0.75, 0.16, 60.0).alpha(0.7),
            };
            if right > left {
                track = track.child(
                    row()
                        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                        .child(el().h_full().grow(left.max(0.0001)))
                        .child(el().h_full().grow((right - left).max(0.001)).radius(3.0).fill(color))
                        .child(el().h_full().grow((1.0 - right).max(0.0001))),
                );
            }
        }
    }

    let progress = row()
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .child(el().h_full().grow(share.max(0.0001)).radius(3.0).fill(k.c.bg_accent))
        .child(el().h_full().grow((1.0 - share).max(0.0001)));
    track = track.child(progress);

    el().key("watch-timeline")
        .role("slider")
        .label("Episode timeline")
        .w_full()
        .h(22.0)
        .center_y()
        .cursor(rune::Cursor::Pointer)
        .on_drag(move |s: &mut State, d: &mut Drag, tx: &mut Tx| {
            tx.instant();
            if dur <= 0.0 {
                return;
            }
            let frac = (d.x / d.w.max(1.0)).clamp(0.0, 1.0) as f64;
            if let Some(p) = s.watching.as_ref().and_then(|w| w.player.as_ref()) {
                p.seek(frac * dur);
            }
        })
        .child(track)
}

fn volume_slider(k: &Kit, vol: f32) -> El {
    let share = vol.clamp(0.0, 1.0);
    let track = row()
        .w_full()
        .h(4.0)
        .radius(2.0)
        .fill(k.c.border_strong)
        .child(el().h_full().grow(share.max(0.001)).radius(2.0).fill(k.c.bg_accent))
        .child(el().h_full().grow((1.0 - share).max(0.001)));

    el().key("watch-volume")
        .role("slider")
        .label("Volume")
        .w(96.0)
        .h(24.0)
        .center_y()
        .cursor(rune::Cursor::Pointer)
        .on_drag(|s: &mut State, d: &mut Drag, tx: &mut Tx| {
            tx.instant();
            let v = (d.x / d.w.max(1.0)).clamp(0.0, 1.0);
            s.settings.anime_volume = v;
            if let Some(p) = s.watching.as_ref().and_then(|w| w.player.as_ref()) {
                p.set_volume(v);
            }
        })
        .child(track)
}

fn source_menu(k: &Kit, w: &Watching) -> El {
    let items: Vec<El> = w
        .media
        .sources
        .iter()
        .enumerate()
        .take(12)
        .map(|(idx, src)| {
            let on = idx == w.source_index;
            let mut item = row()
                .key(format!("src-{idx}"))
                .role("button")
                .label(src.label())
                .checked(on)
                .focusable(true)
                .w_full()
                .h(34.0)
                .px(12.0)
                .radius(8.0)
                .items_center()
                .hover(k.c.hover)
                .on_press(move |s: &mut State| s.switch_watch_source(idx))
                .child(words(src.label(), 12.5, if on { 640.0 } else { 480.0 }, k.c.text_base).grow(1.0));
            if on {
                item = item.child(rune::icon(&icons::CHECK, 14.0).color(k.c.icon_accent));
            }
            item
        })
        .collect();

    col()
        .key("watch-source-menu")
        .pin(None, Some(64.0), Some(18.0), None)
        .w(260.0)
        .padding(7.0)
        .radius(13.0)
        .fill(k.c.surface_base)
        .shadow(8.0, 30.0, rune::Color::BLACK.alpha(0.5))
        .hit()
        .children(items)
}

fn seek_by(s: &mut State, delta: f64) {
    if let Some(p) = s.watching.as_ref().and_then(|w| w.player.as_ref()) {
        p.seek(p.position() + delta);
    }
}

pub fn on_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    match &ev.key {
        Key::Escape => {
            if s.menu.take().is_some() {
                return true;
            }
            s.close_watch();
        }
        Key::Left => seek_by(s, -5.0),
        Key::Right => seek_by(s, 5.0),
        Key::Up => {
            let v = (s.settings.anime_volume + 0.1).clamp(0.0, 1.0);
            s.settings.anime_volume = v;
            if let Some(p) = s.watching.as_ref().and_then(|w| w.player.as_ref()) {
                p.set_volume(v);
            }
        }
        Key::Down => {
            let v = (s.settings.anime_volume - 0.1).clamp(0.0, 1.0);
            s.settings.anime_volume = v;
            if let Some(p) = s.watching.as_ref().and_then(|w| w.player.as_ref()) {
                p.set_volume(v);
            }
        }
        Key::Text(t) => match t.as_str() {
            " " | "k" | "K" => {
                if let Some(p) = s.watching.as_ref().and_then(|w| w.player.as_ref()) {
                    p.toggle_pause();
                }
            }
            "j" | "J" => seek_by(s, -10.0),
            "l" | "L" => seek_by(s, 10.0),
            "m" | "M" => {
                if let Some(p) = s.watching.as_ref().and_then(|w| w.player.as_ref()) {
                    p.toggle_mute();
                }
            }
            "c" | "C" => {
                if let Some(w) = &mut s.watching {
                    w.subtitles_on = !w.subtitles_on;
                }
            }
            "s" | "S" => s.skip_active_range(),
            "f" | "F" => tx.toggle_full_screen(),
            "h" | "H" => s.watch_bars = !s.watch_bars,
            "n" | "N" => s.step_watch_episode(1),
            "p" | "P" => s.step_watch_episode(-1),
            _ => return false,
        },
        _ => return false,
    }
    true
}
