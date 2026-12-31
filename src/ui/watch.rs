//! Built-in anime video player screen: full-window video surface, WebVTT subtitle overlay,
//! floating Skip Intro / Skip Outro pill, top bar (Sub/Dub, quality/server picker, player
//! settings popover, mpv escape hatch, fullscreen), bottom transport bar (play/pause, seek
//! timeline with skip markers, volume up to 200%), live sync stats overlay, and shortcuts.

use rune::{Cx, Drag, El, Key, KeyEvent, SurfaceFit, Tx, col, el, oklch, row};
use rune_kit::{ButtonVariant, IconButton, IconButtonVariant, Kit, Spinner, Switch};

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
        let fit = if s.settings.anime_fill { SurfaceFit::Fill } else { SurfaceFit::Fit };
        let mut stage = el()
            .key("video-stage")
            .w_full()
            .h_full()
            .center()
            .on_press(|s: &mut State| {
                if s.menu.take().is_some() {
                    return;
                }
                s.watch_bars = !s.watch_bars;
            })
            .child(el().w_full().h_full().pixels_fit(&pixels, fit));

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

    // Optional live stats & A/V sync overlay in the top-left corner.
    if s.settings.anime_stats {
        if let Some(player) = &w.player {
            let st = player.stats();
            let top_offset = if s.watch_bars { 68.0 } else { 14.0 };
            let line1 = format!(
                "{}x{} @ {:.2} fps · {:.2}× · {}",
                st.width, st.height, st.fps, st.speed, st.source_kind
            );
            let line2 = format!(
                "Drift: {:+.1} ms · Cache: -{:.1}s / +{:.1}s · Audio buf: {:.0} ms · Drops: {} · Underruns: {} · Resyncs: {}",
                st.drift_ms, st.cache_back_secs, st.cache_ahead_secs, st.audio_buf_ms, st.dropped_frames, st.underruns, st.resync_count
            );
            whole = whole.child(
                col()
                    .key("watch-stats")
                    .pin(Some(16.0), Some(top_offset), None, None)
                    .px(12.0)
                    .py(8.0)
                    .gap(2.0)
                    .radius(8.0)
                    .fill(rune::Color::BLACK.alpha(0.72))
                    .inert()
                    .child(words(line1, 11.5, 600.0, rune::Color::WHITE))
                    .child(words(line2, 11.0, 480.0, rune::Color::WHITE.alpha(0.84))),
            );
        }
    }

    // WebVTT subtitle overlay above the bottom bar.
    if let Some(sub) = w.active_subtitle(s.settings.anime_sub_offset) {
        let base_bottom: f32 = if s.watch_bars { 92.0 } else { 32.0 };
        let extra: f32 = match s.settings.anime_sub_pos {
            0 => -12.0,
            2 => 44.0,
            _ => 0.0,
        };
        let bottom_offset = (base_bottom + extra).max(16.0);
        let bg_alpha = match s.settings.anime_sub_bg {
            0 => 0.0,
            2 => 0.92,
            _ => 0.72,
        };
        let font_size = s.settings.anime_sub_size.clamp(12.0, 32.0);
        let mut pill = el()
            .px(14.0)
            .py(6.0)
            .radius(8.0)
            .max_w((room[0] - 96.0).max(320.0));
        if bg_alpha > 0.0 {
            pill = pill.fill(rune::Color::BLACK.alpha(bg_alpha));
        }
        whole = whole.child(
            row()
                .key("subtitles")
                .pin(Some(24.0), None, Some(24.0), Some(bottom_offset))
                .justify_center()
                .inert()
                .child(
                    pill.child(
                        words(sub, font_size, 600.0, rune::Color::WHITE)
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
        if s.menu == Some("watch-settings") {
            whole = whole.child(settings_menu(s, k, w));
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

/// Control bar container: consumes clicks on empty space so they close open popovers
/// without hiding the controls themselves.
fn bar_panel(k: &Kit, bar: El) -> El {
    bar.fill(k.c.bg_deep.alpha(0.92))
        .hit()
        .on_press(|s: &mut State| {
            s.menu = None;
        })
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
        .child(
            IconButton::new(&icons::SETTINGS)
                .variant(if s.menu == Some("watch-settings") {
                    IconButtonVariant::Contrast
                } else {
                    IconButtonVariant::Ghost
                })
                .control_size(rune_kit::ControlSize::Large)
                .label("Player settings")
                .help("Player settings (speed, 1080p, subtitles, boost, sync)")
                .on_press(|s: &mut State| s.toggle_menu("watch-settings"))
                .build(k)
                .key("watch-settings-btn"),
        )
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
    let vol_pct = if muted { 0 } else { (vol * 100.0).round() as u32 };
    let speed_badge = ((s.settings.anime_speed - 1.0).abs() > 0.01)
        .then(|| format!("{:.2}×", s.settings.anime_speed));

    let mut controls = row()
        .w_full()
        .items_center()
        .gap(10.0)
        .child(tool(
            k,
            "watch-play",
            if paused { &icons::PLAY } else { &icons::PAUSE },
            if paused { "Play (Space / F8)" } else { "Pause (Space / F8)" },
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
        .child(words(time_text, 12.5, 560.0, k.c.text_base));

    if let Some(badge) = speed_badge {
        controls = controls.child(
            el().px(7.0)
                .py(2.0)
                .radius(6.0)
                .fill(k.c.bg_accent.alpha(0.22))
                .child(words(badge, 11.5, 620.0, k.c.text_base)),
        );
    }

    controls = controls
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
        .child(volume_slider(k, if muted { 0.0 } else { vol }))
        .child(words(format!("{vol_pct}%"), 11.5, 540.0, k.c.text_muted).w(38.0));

    let bar = col()
        .pin(Some(0.0), None, Some(0.0), Some(0.0))
        .px(18.0)
        .pt(8.0)
        .pb(12.0)
        .gap(6.0)
        .child(timeline(k, w, pos, dur, player.cache_range()))
        .child(controls);

    bar_panel(k, bar.key("watch-bottom"))
}

fn timeline(k: &Kit, w: &Watching, pos: f64, dur: f64, cache_range: (f64, f64)) -> El {
    let share = if dur > 0.0 { (pos / dur).clamp(0.0, 1.0) as f32 } else { 0.0 };
    let mut track = el().w_full().h(6.0).radius(3.0).fill(k.c.border_strong);

    // Draw cached rollback + lookahead window on the timeline.
    if dur > 1.0 && cache_range.1 > cache_range.0 + 0.2 {
        let c_left = (cache_range.0 / dur).clamp(0.0, 1.0) as f32;
        let c_right = (cache_range.1 / dur).clamp(0.0, 1.0) as f32;
        if c_right > c_left {
            track = track.child(
                row()
                    .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                    .child(el().h_full().grow(c_left.max(0.0001)))
                    .child(
                        el().h_full()
                            .grow((c_right - c_left).max(0.001))
                            .radius(3.0)
                            .fill(rune::Color::WHITE.alpha(0.28)),
                    )
                    .child(el().h_full().grow((1.0 - c_right).max(0.0001))),
            );
        }
    }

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
    // 0.0..=2.0 mapped onto the slider track, with a subtle marker at 100% (midpoint).
    let share = (vol / 2.0).clamp(0.0, 1.0);
    let fill_color = if vol > 1.01 { oklch(0.75, 0.16, 60.0) } else { k.c.bg_accent };
    let track = el()
        .w_full()
        .h(4.0)
        .radius(2.0)
        .fill(k.c.border_strong)
        .child(
            row()
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .child(el().h_full().grow(share.max(0.001)).radius(2.0).fill(fill_color))
                .child(el().h_full().grow((1.0 - share).max(0.001))),
        );

    el().key("watch-volume")
        .role("slider")
        .label("Volume (up to 200%)")
        .w(110.0)
        .h(24.0)
        .center_y()
        .cursor(rune::Cursor::Pointer)
        .on_drag(|s: &mut State, d: &mut Drag, tx: &mut Tx| {
            tx.instant();
            let v = ((d.x / d.w.max(1.0)).clamp(0.0, 1.0)) * 2.0;
            // Gently snap near 100% so it's easy to hit unity gain.
            let v = if (v - 1.0).abs() < 0.05 { 1.0 } else { v };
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
        .on_press(|_: &mut State| {})
        .children(items)
}

fn pill_btn(k: &Kit, key: String, label: &str, active: bool, on_press: impl Fn(&mut State) + Send + Sync + 'static) -> El {
    rune_kit::Button::new(label)
        .variant(if active { ButtonVariant::Contrast } else { ButtonVariant::default() })
        .on_press(on_press)
        .build(k)
        .key(key)
}

fn menu_section(k: &Kit, title: &str) -> El {
    words(title, 11.0, 650.0, k.c.text_muted).pt(4.0)
}

fn menu_switch(
    k: &Kit,
    key: &'static str,
    label: &'static str,
    on: bool,
    on_toggle: fn(&mut State),
) -> El {
    row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(10.0)
        .child(words(label, 12.5, 500.0, k.c.text_base))
        .child(
            Switch::new(on)
                .standard()
                .label(label)
                .hide_label()
                .on_toggle(on_toggle)
                .build(k)
                .key(key),
        )
}

fn settings_menu(s: &State, k: &Kit, _w: &Watching) -> El {
    let set = &s.settings;

    // Playback speed pills
    let speeds: [(f32, &str); 6] = [
        (0.5, "0.5×"),
        (0.75, "0.75×"),
        (1.0, "1×"),
        (1.25, "1.25×"),
        (1.5, "1.5×"),
        (2.0, "2×"),
    ];
    let speed_row = row()
        .w_full()
        .flex_wrap()
        .gaps(5.0, 5.0)
        .children(
            speeds
                .into_iter()
                .map(|(val, lbl)| {
                    let on = (set.anime_speed - val).abs() < 0.02;
                    pill_btn(k, format!("spd-{lbl}"), lbl, on, move |s: &mut State| {
                        s.settings.anime_speed = val;
                        s.apply_watch_options();
                    })
                })
                .collect::<Vec<_>>(),
        );

    // Decode resolution cap & fit mode
    let video_row = row()
        .w_full()
        .gap(6.0)
        .items_center()
        .child(pill_btn(k, "res-720".into(), "720p", set.anime_max_height < 1080, |s| {
            s.settings.anime_max_height = 720;
            s.apply_watch_options();
        }))
        .child(pill_btn(k, "res-1080".into(), "1080p", set.anime_max_height >= 1080, |s| {
            s.settings.anime_max_height = 1080;
            s.apply_watch_options();
        }))
        .child(el().grow(1.0))
        .child(pill_btn(k, "fit-fit".into(), "Fit", !set.anime_fill, |s| {
            s.settings.anime_fill = false;
            s.save_settings();
        }))
        .child(pill_btn(k, "fit-fill".into(), "Fill", set.anime_fill, |s| {
            s.settings.anime_fill = true;
            s.save_settings();
        }));

    // Volume boost presets
    let cur_vol = s
        .watching
        .as_ref()
        .and_then(|w| w.player.as_ref())
        .map_or(set.anime_volume, |p| p.volume());
    let vol_row = row()
        .w_full()
        .gap(6.0)
        .items_center()
        .children(
            [(1.0f32, "100%"), (1.5, "150%"), (2.0, "200%")]
                .into_iter()
                .map(|(v, lbl)| {
                    let on = (cur_vol - v).abs() < 0.05;
                    pill_btn(k, format!("vol-{lbl}"), lbl, on, move |s: &mut State| {
                        s.settings.anime_volume = v;
                        s.save_settings();
                        if let Some(p) = s.watching.as_ref().and_then(|w| w.player.as_ref()) {
                            p.set_volume(v);
                        }
                    })
                })
                .collect::<Vec<_>>(),
        );

    // Subtitle size, bg, position, timing offset
    let sub_size_row = row()
        .w_full()
        .gap(5.0)
        .children(
            [(14.0f32, "S"), (18.0, "M"), (22.0, "L"), (26.0, "XL")]
                .into_iter()
                .map(|(sz, lbl)| {
                    let on = (set.anime_sub_size - sz).abs() < 1.0;
                    pill_btn(k, format!("sub-sz-{lbl}"), lbl, on, move |s: &mut State| {
                        s.settings.anime_sub_size = sz;
                        s.save_settings();
                    })
                })
                .collect::<Vec<_>>(),
        );

    let sub_style_row = row()
        .w_full()
        .gap(5.0)
        .items_center()
        .children(
            [(0u8, "None"), (1, "Dim"), (2, "Solid")]
                .into_iter()
                .map(|(bg, lbl)| {
                    pill_btn(k, format!("sub-bg-{bg}"), lbl, set.anime_sub_bg == bg, move |s: &mut State| {
                        s.settings.anime_sub_bg = bg;
                        s.save_settings();
                    })
                })
                .collect::<Vec<_>>(),
        )
        .child(el().grow(1.0))
        .children(
            [(0u8, "Low"), (1, "Mid"), (2, "High")]
                .into_iter()
                .map(|(pos, lbl)| {
                    pill_btn(k, format!("sub-pos-{pos}"), lbl, set.anime_sub_pos == pos, move |s: &mut State| {
                        s.settings.anime_sub_pos = pos;
                        s.save_settings();
                    })
                })
                .collect::<Vec<_>>(),
        );

    let offset_label = format!("{:+.2}s", set.anime_sub_offset);
    let sub_offset_row = row()
        .w_full()
        .gap(6.0)
        .items_center()
        .child(words("Sub sync", 12.0, 500.0, k.c.text_muted).grow(1.0))
        .child(
            rune_kit::Button::new("-0.25s")
                .on_press(|s: &mut State| {
                    s.settings.anime_sub_offset = ((s.settings.anime_sub_offset - 0.25) * 100.0).round() / 100.0;
                    s.settings.anime_sub_offset = s.settings.anime_sub_offset.clamp(-5.0, 5.0);
                    s.save_settings();
                })
                .build(k)
                .key("sub-off-minus"),
        )
        .child(
            rune_kit::Button::new(offset_label)
                .help("Reset subtitle offset to 0s")
                .on_press(|s: &mut State| {
                    s.settings.anime_sub_offset = 0.0;
                    s.save_settings();
                })
                .build(k)
                .key("sub-off-reset"),
        )
        .child(
            rune_kit::Button::new("+0.25s")
                .on_press(|s: &mut State| {
                    s.settings.anime_sub_offset = ((s.settings.anime_sub_offset + 0.25) * 100.0).round() / 100.0;
                    s.settings.anime_sub_offset = s.settings.anime_sub_offset.clamp(-5.0, 5.0);
                    s.save_settings();
                })
                .build(k)
                .key("sub-off-plus"),
        );

    // Sync & diagnostics
    let sync_row = row()
        .w_full()
        .gap(8.0)
        .items_center()
        .child(
            button("Resync A/V", &icons::RELOAD)
                .on_press(|s: &mut State| {
                    if let Some(p) = s.watching.as_ref().and_then(|w| w.player.as_ref()) {
                        p.resync_now();
                    }
                    s.menu = None;
                })
                .build(k)
                .key("watch-resync-now"),
        )
        .child(el().grow(1.0))
        .child(pill_btn(k, "watch-stats-toggle".into(), "Stats", set.anime_stats, |s| {
            s.settings.anime_stats = !s.settings.anime_stats;
            s.save_settings();
        }));

    col()
        .key("watch-settings-menu")
        .pin(None, Some(64.0), Some(18.0), None)
        .w(330.0)
        .padding(14.0)
        .gap(8.0)
        .radius(13.0)
        .fill(k.c.surface_base)
        .border(1.0, k.c.border_strong)
        .shadow(8.0, 30.0, rune::Color::BLACK.alpha(0.55))
        .hit()
        .on_press(|_: &mut State| {})
        .child(menu_section(k, "SPEED"))
        .child(speed_row)
        .child(menu_section(k, "VIDEO"))
        .child(video_row)
        .child(menu_section(k, "AUDIO"))
        .child(vol_row)
        .child(menu_switch(k, "ws-night", "Night mode (balance loudness)", set.anime_night_mode, |s| {
            s.settings.anime_night_mode = !s.settings.anime_night_mode;
            s.apply_watch_options();
        }))
        .child(menu_section(k, "SUBTITLES"))
        .child(sub_size_row)
        .child(sub_style_row)
        .child(sub_offset_row)
        .child(menu_section(k, "PLAYBACK"))
        .child(menu_switch(k, "ws-autoskip", "Auto-skip intros & outros", set.anime_auto_skip, |s| {
            s.settings.anime_auto_skip = !s.settings.anime_auto_skip;
            s.save_settings();
        }))
        .child(menu_switch(k, "ws-autonext", "Auto-play next episode", set.anime_auto_next, |s| {
            s.settings.anime_auto_next = !s.settings.anime_auto_next;
            s.save_settings();
        }))
        .child(menu_section(k, "SYNC"))
        .child(sync_row)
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
        Key::Left => {
            let step = s.settings.anime_seek_secs.max(1) as f64;
            seek_by(s, -step);
        }
        Key::Right => {
            let step = s.settings.anime_seek_secs.max(1) as f64;
            seek_by(s, step);
        }
        Key::Function(8) => {
            if let Some(p) = s.watching.as_ref().and_then(|w| w.player.as_ref()) {
                p.toggle_pause();
            }
        }
        Key::Up => {
            let v = (s.settings.anime_volume + 0.1).clamp(0.0, 2.0);
            s.settings.anime_volume = v;
            if let Some(p) = s.watching.as_ref().and_then(|w| w.player.as_ref()) {
                p.set_volume(v);
            }
        }
        Key::Down => {
            let v = (s.settings.anime_volume - 0.1).clamp(0.0, 2.0);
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
