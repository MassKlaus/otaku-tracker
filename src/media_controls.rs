//! Windows System Media Transport Controls (SMTC) integration for anime playback.
//!
//! Connects global media keys (Play/Pause, F8 media key, Stop, Next, Previous, Seek) and the
//! Windows media overlay to the built-in anime video player.

use rune::AppHandle;

use crate::app::State;

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::sync::{Mutex, OnceLock};
    use std::time::Duration;

    use rune::AppHandle;
    use souvlaki::{
        MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition,
        PlatformConfig, SeekDirection,
    };

    use crate::app::State;

    type Handle = *mut c_void;

    #[link(name = "user32")]
    extern "system" {
        fn EnumThreadWindows(
            thread: u32,
            each: extern "system" fn(Handle, isize) -> i32,
            with: isize,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentThreadId() -> u32;
    }

    struct Controller {
        controls: MediaControls,
        last_title: String,
        last_episode: String,
        last_playing: Option<bool>,
        last_dur_s: u64,
    }

    static CONTROLS: OnceLock<Mutex<Option<Controller>>> = OnceLock::new();

    extern "system" fn first_window(hwnd: Handle, out: isize) -> i32 {
        if !hwnd.is_null() && out != 0 {
            // SAFETY: `out` points to a local `Handle` on the caller's stack in `find_window`.
            unsafe { *(out as *mut Handle) = hwnd };
            0 // stop enumeration
        } else {
            1
        }
    }

    fn find_window() -> Option<Handle> {
        let mut hwnd: Handle = std::ptr::null_mut();
        let ptr = (&mut hwnd as *mut Handle) as isize;
        // SAFETY: `EnumThreadWindows` invokes `first_window` synchronously on this thread.
        unsafe { EnumThreadWindows(GetCurrentThreadId(), first_window, ptr) };
        if hwnd.is_null() { None } else { Some(hwnd) }
    }

    pub fn init(handle: AppHandle<State>) {
        let Some(hwnd) = find_window() else { return };
        let config = PlatformConfig {
            dbus_name: "otaku_tracker",
            display_name: "Otaku Tracker",
            hwnd: Some(hwnd),
        };
        let Ok(mut controls) = MediaControls::new(config) else { return };

        let h = handle.clone();
        if controls
            .attach(move |event: MediaControlEvent| {
                h.update(move |s: &mut State, _| {
                    if !s.settings.anime_media_controls {
                        return;
                    }
                    let has_watch = s.watching.is_some();
                    if !has_watch {
                        return;
                    }
                    match event {
                        MediaControlEvent::Play => {
                            if let Some(p) = s.watching.as_ref().and_then(|w| w.player.as_ref()) {
                                p.set_paused(false);
                            }
                        }
                        MediaControlEvent::Pause => {
                            if let Some(p) = s.watching.as_ref().and_then(|w| w.player.as_ref()) {
                                p.set_paused(true);
                            }
                        }
                        MediaControlEvent::Toggle => {
                            if let Some(p) = s.watching.as_ref().and_then(|w| w.player.as_ref()) {
                                p.toggle_pause();
                            }
                        }
                        MediaControlEvent::Stop => {
                            s.close_watch();
                        }
                        MediaControlEvent::Next => {
                            s.step_watch_episode(1);
                        }
                        MediaControlEvent::Previous => {
                            s.step_watch_episode(-1);
                        }
                        MediaControlEvent::Seek(dir) => {
                            let step = s.settings.anime_seek_secs.max(1) as f64;
                            let delta = match dir {
                                SeekDirection::Forward => step,
                                SeekDirection::Backward => -step,
                            };
                            if let Some(p) = s.watching.as_ref().and_then(|w| w.player.as_ref()) {
                                p.seek(p.position() + delta);
                            }
                        }
                        MediaControlEvent::SeekBy(dir, dur) => {
                            let delta = match dir {
                                SeekDirection::Forward => dur.as_secs_f64(),
                                SeekDirection::Backward => -dur.as_secs_f64(),
                            };
                            if let Some(p) = s.watching.as_ref().and_then(|w| w.player.as_ref()) {
                                p.seek(p.position() + delta);
                            }
                        }
                        MediaControlEvent::SetPosition(MediaPosition(dur)) => {
                            if let Some(p) = s.watching.as_ref().and_then(|w| w.player.as_ref()) {
                                p.seek(dur.as_secs_f64());
                            }
                        }
                        _ => {}
                    }
                });
            })
            .is_err()
        {
            return;
        }

        let _ = controls.set_playback(MediaPlayback::Stopped);
        let slot = CONTROLS.get_or_init(|| Mutex::new(None));
        if let Ok(mut guard) = slot.lock() {
            *guard = Some(Controller {
                controls,
                last_title: String::new(),
                last_episode: String::new(),
                last_playing: None,
                last_dur_s: 0,
            });
        }
    }

    pub fn update_anime(
        title: &str,
        episode: &str,
        playing: bool,
        pos_secs: f64,
        dur_secs: f64,
        enabled: bool,
    ) {
        if !enabled {
            clear();
            return;
        }
        let Some(slot) = CONTROLS.get() else { return };
        let Ok(mut guard) = slot.lock() else { return };
        let Some(ctrl) = guard.as_mut() else { return };

        let dur_s = dur_secs.max(0.0).round() as u64;
        if ctrl.last_title != title || ctrl.last_episode != episode || ctrl.last_dur_s != dur_s {
            let ep_label = format!("Episode {episode}");
            let meta = MediaMetadata {
                title: Some(title),
                artist: Some(&ep_label),
                album: Some("Otaku Tracker"),
                duration: (dur_s > 0).then(|| Duration::from_secs(dur_s)),
                cover_url: None,
            };
            let _ = ctrl.controls.set_metadata(meta);
            ctrl.last_title = title.to_string();
            ctrl.last_episode = episode.to_string();
            ctrl.last_dur_s = dur_s;
        }

        let progress = Some(MediaPosition(Duration::from_secs_f64(pos_secs.max(0.0))));
        let state = if playing {
            MediaPlayback::Playing { progress }
        } else {
            MediaPlayback::Paused { progress }
        };
        if ctrl.last_playing != Some(playing) {
            ctrl.last_playing = Some(playing);
        }
        let _ = ctrl.controls.set_playback(state);
    }

    pub fn clear() {
        let Some(slot) = CONTROLS.get() else { return };
        let Ok(mut guard) = slot.lock() else { return };
        let Some(ctrl) = guard.as_mut() else { return };
        if ctrl.last_playing.is_some() || !ctrl.last_title.is_empty() {
            let _ = ctrl.controls.set_playback(MediaPlayback::Stopped);
            ctrl.last_title.clear();
            ctrl.last_episode.clear();
            ctrl.last_playing = None;
            ctrl.last_dur_s = 0;
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use rune::AppHandle;
    use crate::app::State;

    pub fn init(_handle: AppHandle<State>) {}
    pub fn update_anime(_title: &str, _episode: &str, _playing: bool, _pos_secs: f64, _dur_secs: f64, _enabled: bool) {}
    pub fn clear() {}
}

pub fn init(handle: AppHandle<State>) {
    imp::init(handle);
}

pub fn update_anime(
    title: &str,
    episode: &str,
    playing: bool,
    pos_secs: f64,
    dur_secs: f64,
    enabled: bool,
) {
    imp::update_anime(title, episode, playing, pos_secs, dur_secs, enabled);
}

pub fn clear() {
    imp::clear();
}
