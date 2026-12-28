//! Music: the playlists, how each sounds and what it plays for, and the song that is on.

use std::path::PathBuf;
use std::rc::Rc;

use rune::{Drag, El, FileDialogOptions, FileDialogResult, GrowthSpec, Tx, col, el, row};
use rune_kit::{Dialog, IconButton, IconButtonVariant, Kit, SegmentedControl, Switch, TextInput};

use super::{EDGE, button, chip, empty, facts, header, icon_button, icons, primary, quiet, scroll, section, words};
use crate::app::{Screen, State};
use crate::audio::{EXTENSIONS, Sound};
use crate::genres::{self, Of, Tagging};
use crate::library::count;
use crate::music::{Kind, Playlist, SILENCE, TONES};

pub fn view(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    if s.music.picking {
        series_picker(s, k, layer);
    }
    let new = button("New playlist", &icons::PLUS)
        .on_press(|s: &mut State| {
            s.new_playlist();
        })
        .build(k)
        .key("playlist-new");
    let lists = &s.music.saved.playlists;
    let whole = col().w_full().h_full();
    if lists.is_empty() {
        let start = primary("Choose a folder of songs")
            .on_press_tx(|s: &mut State, tx: &mut Tx| {
                pick_folder(tx, s.music.saved.playlists.first().map(|p| p.id));
            })
            .build(k)
            .key("music-start");
        let body = "Pick the songs on this computer that you like to read to. They start with a chapter and \
                    stop when you close it, and manga, manhwa or a single series can each have their own.";
        return whole
            .child(header(s, k, "Music", "", new))
            .child(empty(k, &icons::MUSIC, "Music while you read", body, Some(start)));
    }
    let left = s.music.unmeasured();
    let about = if left > 0 { format!("Listening to how loud {} is", count(left, "song")) } else { String::new() };
    let tabs = lists.iter().map(|p| {
        let id = p.id;
        let on = s.music.now.as_ref().is_some_and(|now| now.playlist == id) && s.music.playing;
        let label = if on { format!("♪ {}", p.name) } else { p.name.clone() };
        chip(k, format!("playlist-{id}"), label, s.music.open == Some(id))
            .on_press(move |s: &mut State| s.show_playlist(id))
    });
    let open = s.music.open.and_then(|id| s.music.playlist(id)).or(lists.first());
    let body = open.map_or_else(el, |list| {
        row()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .child(col().w(400.0).h_full().child(scroll(k, "playlist-sound", settings(s, k, list))))
            .child(col().grow(1.0).min_w(0.0).h_full().child(songs(s, k, list)))
    });
    whole
        .child(header(s, k, "Music", about, new))
        .child(row().w_full().px(EDGE).pb(14.0).flex_wrap().gaps(6.0, 6.0).children(tabs.collect::<Vec<_>>()))
        .child(body)
        .children(s.music.now.as_ref().map(|_| player(s, k)))
}

fn pick_folder(tx: &mut Tx, list: Option<u64>) {
    let options = FileDialogOptions { title: "Choose a folder of songs".into(), ..Default::default() };
    tx.open_folder(options, move |s: &mut State, answer: FileDialogResult, _: &mut Tx| {
        if let Some(path) = s.chosen_path(answer) {
            let id = list.unwrap_or_else(|| s.new_playlist());
            s.add_songs(id, vec![path]);
        }
    });
}

fn pick_song(tx: &mut Tx, list: u64) {
    let options = FileDialogOptions { title: "Choose a song".into(), ..Default::default() }
        .filter("Songs", &EXTENSIONS);
    tx.open_file(options, move |s: &mut State, answer: FileDialogResult, _: &mut Tx| {
        if let Some(path) = s.chosen_path(answer) {
            s.add_songs(list, vec![path]);
        }
    });
}

/// A line to press or drag along. `share` is where it is, 0 to 1, and `from` where its colour
/// starts: at its left, or in its middle.
pub fn slide(
    k: &Kit,
    key: &'static str,
    label: &'static str,
    share: f32,
    from: f32,
    set: impl Fn(&mut State, f32) + 'static,
) -> El {
    let share = share.clamp(0.0, 1.0);
    let (low, high) = (share.min(from), share.max(from));
    let part = |grow: f32| el().h_full().grow(grow.max(0.0001));
    let knob = row()
        .absolute(0.0, 8.0)
        .w_full()
        .h(12.0)
        .child(el().grow(share.max(0.0001)))
        .child(el().size(12.0, 12.0).radius(6.0).fill(k.c.text_base))
        .child(el().grow((1.0 - share).max(0.0001)));
    el().key(key)
        .role("slider")
        .label(label)
        .grow(1.0)
        .h(28.0)
        .center_y()
        .cursor(rune::Cursor::Pointer)
        .on_drag(move |s: &mut State, d: &mut Drag, tx: &mut Tx| {
            tx.instant();
            set(s, ((d.x - 6.0) / (d.w - 12.0).max(1.0)).clamp(0.0, 1.0));
        })
        .child(
            row()
                .w_full()
                .h(4.0)
                .radius(2.0)
                .fill(k.c.border_strong)
                .child(part(low))
                .child(part(high - low).radius(2.0).fill(k.c.bg_accent))
                .child(part(1.0 - high)),
        )
        .child(knob)
}

/// One part of a playlist's sound, from 12 dB less to 12 more.
fn level(k: &Kit, id: u64, key: &'static str, label: &'static str, now: f32, of: fn(&mut Sound) -> &mut f32) -> El {
    let value = if now.abs() < 0.25 { "0 dB".to_string() } else { format!("{now:+.0} dB") };
    row()
        .w_full()
        .h(32.0)
        .gap(12.0)
        .items_center()
        .child(row().w(58.0).child(words(label, 13.0, 520.0, k.c.text_base)))
        .child(slide(k, key, label, (now + 12.0) / 24.0, 0.5, move |s, share| {
            // The slider stops at whole steps, so that the middle is easy to find again.
            s.change_playlist(id, |p| *of(&mut p.sound) = (share * 24.0 - 12.0).round());
        }))
        .child(row().w(46.0).justify_end().child(quiet(k, value)))
}

fn switch(k: &Kit, key: &'static str, name: &'static str, about: &str, on: bool, flip: fn(&mut State)) -> El {
    let control = Switch::new(on).standard().label(name).hide_label().on_toggle(flip).build(k).key(key);
    row()
        .w_full()
        .gap(14.0)
        .items_center()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(words(name, 13.0, 540.0, k.c.text_base))
                .child(quiet(k, about).wrap()),
        )
        .child(control)
}

fn with_open(s: &mut State, change: impl FnOnce(&mut Playlist)) {
    if let Some(id) = s.music.open {
        s.change_playlist(id, change);
    }
}

/// Something that was picked, which a press takes off again.
pub fn removable(k: &Kit, key: String, label: String) -> El {
    row()
        .key(key)
        .role("button")
        .label(format!("Take off {label}"))
        .help("Take it off")
        .focusable(true)
        .max_w(300.0)
        .px(12.0)
        .py(6.0)
        .gap(8.0)
        .radius(14.0)
        .items_center()
        .fill(k.c.text_base)
        .child(words(label, 12.5, 520.0, k.c.bg_base).truncate().shrink().min_w(0.0))
        .child(rune::icon(&icons::CLOSE, 11.0).color(k.c.bg_base))
}

pub fn add_genre(k: &Kit, of: Of) -> El {
    button("Add genre", &icons::PLUS)
        .on_press_tx(move |s: &mut State, tx: &mut Tx| {
            s.pick_genres(of);
            tx.focus("genre-name", true);
        })
        .build(k)
        .key("genre-add")
}

/// The window to pick the genres of a playlist or a series in.
pub fn genre_picker(s: &State, k: &Kit, tagging: &Tagging, layer: &mut Vec<El>) {
    let of = tagging.of;
    let done = |s: &mut State| s.tagging = None;
    let name = super::field(
        k,
        "genre-name",
        &tagging.name,
        "Find a genre, or type your own",
        &icons::TAGS,
        |s| match &mut s.tagging {
            Some(tagging) => &mut tagging.name,
            // The field goes away with the window, so this is never typed into.
            None => &mut s.library_query,
        },
        |s, _| s.genre_typed(),
    );
    let picked = s.picked_genres(of);
    let chips = s.genres_to_pick().into_iter().take(80).map(|genre| {
        let on = picked.contains(&genre);
        chip(k, format!("genre-{genre}"), genres::shown(&genre), on)
            .on_press(move |s: &mut State| s.toggle_genre(of, &genre))
    });
    let chips = row().w_full().pr(8.0).flex_wrap().gaps(6.0, 6.0).children(chips.collect::<Vec<_>>());
    let typed = genres::plain(&tagging.name.text);
    let mut buttons = row().w_full().gap(8.0).items_center();
    if !typed.is_empty() && !picked.contains(&typed) {
        buttons = buttons.child(
            button(format!("Add \"{}\"", genres::shown(&typed)), &icons::PLUS)
                .on_press(State::genre_typed)
                .build(k)
                .key("genre-own"),
        );
    }
    let ready = primary("Done").on_press(done).build(k).key("genre-done");
    let (title, about) = match of {
        Of::Playlist(id) => (
            format!("Genres for {}", s.music.playlist(id).map_or("", |p| p.name.as_str())),
            "Series with these genres are read to this playlist.",
        ),
        Of::Series(id) => (
            format!("Genres of {}", s.record(id).map_or("", |r| r.manga.title.as_str())),
            "Yours are added to the ones its site has.",
        ),
    };
    Dialog::new("genre-picker", title)
        .open(true)
        .fit()
        .description(about)
        .on_close(done)
        .child(
            col()
                .w_full()
                .px(16.0)
                .pb(16.0)
                .gap(12.0)
                .child(name)
                .child(col().w_full().h(300.0).child(scroll(k, "genre-list", chips)))
                .child(buttons.child(el().grow(1.0)).child(ready)),
        )
        .build(k, layer);
}

fn settings(s: &State, k: &Kit, list: &Playlist) -> El {
    let id = list.id;
    let name = TextInput::new(&s.music.name)
        .large()
        .width(None)
        .label("Name of the playlist")
        .on_edit(|s: &mut State| &mut s.music.name)
        .on_change(|s: &mut State, _: &mut Tx| s.settle_name())
        .build(k)
        .key("playlist-name")
        .grow(1.0);
    let delete = icon_button(&icons::TRASH, "Delete the playlist")
        .on_press(move |s: &mut State| s.ask_delete_playlist(id))
        .build(k)
        .key("playlist-delete");
    let kinds = Kind::ALL.iter().map(|kind| {
        chip(k, format!("kind-{}", kind.label()), kind.label().to_string(), list.kinds.contains(kind))
            .on_press(move |s: &mut State| s.toggle_kind(id, *kind))
    });
    let own = s.series_of(id).into_iter().map(|r| {
        let series = r.manga.id;
        removable(k, format!("series-off-{series}"), r.manga.title.clone())
            .on_press(move |s: &mut State| s.choose_music(series, None))
    });
    let genres = list.genres.iter().map(|genre| {
        let off = genre.clone();
        removable(k, format!("genre-off-{genre}"), genres::shown(genre))
            .on_press(move |s: &mut State| s.toggle_genre(Of::Playlist(id), &off))
    });
    let mut genres: Vec<El> = genres.collect();
    genres.push(add_genre(k, Of::Playlist(id)));
    let mut own: Vec<El> = own.collect();
    own.push(
        button("Add series", &icons::PLUS)
            .on_press_tx(|s: &mut State, tx: &mut Tx| {
                s.music.picking = true;
                s.music.find = rune::TextEdit::new("");
                tx.focus("series-find", true);
            })
            .build(k)
            .key("series-add"),
    );
    let sound = list.sound;
    let tones = TONES.iter().map(|(name, [bass, middle, treble])| {
        let on = (sound.bass, sound.middle, sound.treble) == (*bass, *middle, *treble);
        chip(k, format!("tone-{name}"), name.to_string(), on).on_press(move |s: &mut State| {
            s.change_playlist(id, |p| {
                (p.sound.bass, p.sound.middle, p.sound.treble) = (*bass, *middle, *treble);
            });
        })
    });
    let blends = [0.0, 2.0, 4.0, 8.0];
    let blend = SegmentedControl::new(&["Off", "2 s", "4 s", "8 s"], blends.iter().position(|b| *b == list.blend))
        .label("Blend songs")
        .fit()
        .on_pick(move |s: &mut State, i: usize, _: &mut Tx| s.change_playlist(id, |p| p.blend = blends[i]))
        .build(k)
        .key("blend");
    let card = || col().w_full().px(16.0).py(14.0).gap(12.0).radius(13.0).fill(k.c.surface_base);
    let chips = |all: Vec<El>| row().w_full().flex_wrap().gaps(6.0, 6.0).children(all);
    let raised = |k: &Kit, all: Vec<El>| chips(all).padding(4.0).radius(18.0).fill(k.c.bg_deep);
    col()
        .w_full()
        .pl(EDGE)
        .pr(18.0)
        .pb(28.0)
        .gap(18.0)
        .child(row().w_full().gap(6.0).items_center().child(name).child(delete))
        .child(
            card()
                .child(section(k, "Plays for"))
                .child(chips(own))
                .child(quiet(k, "Then series with one of these genres"))
                .child(chips(genres))
                .child(quiet(k, "And every other series that is"))
                .child(raised(k, kinds.collect())),
        )
        .child(
            card()
                .child(section(k, "Sound"))
                .child(raised(k, tones.collect()))
                .child(
                    col()
                        .w_full()
                        .child(level(k, id, "sound-volume", "Volume", sound.volume, |s| &mut s.volume))
                        .child(level(k, id, "sound-bass", "Bass", sound.bass, |s| &mut s.bass))
                        .child(level(k, id, "sound-middle", "Middle", sound.middle, |s| &mut s.middle))
                        .child(level(k, id, "sound-treble", "Treble", sound.treble, |s| &mut s.treble)),
                )
                .child(switch(
                    k,
                    "sound-level",
                    "Even out loudness",
                    "Every song is as loud as the others. Its quiet and loud parts stay as they are.",
                    sound.level,
                    |s| with_open(s, |p| p.sound.level = !p.sound.level),
                )),
        )
        .child(
            card()
                .child(section(k, "Order"))
                .child(switch(k, "shuffle", "Shuffle", "", list.shuffle, |s| {
                    with_open(s, |p| p.shuffle = !p.shuffle);
                }))
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .child(words("Blend songs", 13.0, 540.0, k.c.text_base).grow(1.0))
                        .child(blend),
                ),
        )
        .child(
            card()
                .child(section(k, "All playlists"))
                .child(switch(
                    k,
                    "with-reading",
                    "Start with a chapter",
                    "And stop when it is closed.",
                    s.music.saved.with_reading,
                    |s| {
                        s.music.saved.with_reading = !s.music.saved.with_reading;
                        s.save_music();
                    },
                ))
                .child(switch(
                    k,
                    "keeps-on",
                    "Keep playing after reading",
                    "Goes on in the rest of the app.",
                    s.music.saved.keeps_on,
                    |s| {
                        s.music.saved.keeps_on = !s.music.saved.keeps_on;
                        s.save_music();
                    },
                )),
        )
}

fn songs(s: &State, k: &Kit, list: &Playlist) -> El {
    let id = list.id;
    let seconds: f64 = list.songs.iter().filter_map(|song| s.music.saved.songs.get(song)).map(|i| i.seconds).sum();
    let minutes = (seconds / 60.0).round() as u64;
    let length = match minutes {
        0 => String::new(),
        1..60 => format!("{minutes} min"),
        _ => format!("{} h {} min", minutes / 60, minutes % 60),
    };
    let here = s.music.playing && s.music.now.as_ref().is_some_and(|now| now.playlist == id);
    let top = row()
        .w_full()
        .pr(EDGE)
        .pb(10.0)
        .gap(8.0)
        .items_center()
        .child(
            col().grow(1.0).min_w(0.0).child(quiet(k, facts([&count(list.songs.len(), "song"), &length])).truncate()),
        )
        .child(
            button("Add song", &icons::PLUS)
                .on_press_tx(move |_: &mut State, tx: &mut Tx| pick_song(tx, id))
                .build(k)
                .key("add-song"),
        )
        .child(
            button("Add folder", &icons::PLUS)
                .on_press_tx(move |_: &mut State, tx: &mut Tx| pick_folder(tx, Some(id)))
                .build(k)
                .key("add-folder"),
        )
        .child(
            primary(if here { "Pause" } else { "Play" })
                .disabled(list.songs.is_empty())
                .on_press(move |s: &mut State| if here { s.toggle_music() } else { s.play_playlist(id) })
                .build(k)
                .key("playlist-play"),
        );
    let rest = if list.songs.is_empty() {
        let body = "Add a folder or a song, or drop them here. MP3, FLAC, M4A, OGG, Opus and WAV can be played.";
        empty(k, &icons::MUSIC, "No songs yet", body, None)
    } else {
        let all = Rc::new(list.songs.clone());
        let (keys, kit) = (Rc::clone(&all), k.clone());
        let rows = col().key(format!("songs-{id}")).w_full().pr(20.0).pb(24.0).growth(GrowthSpec::default());
        scroll(
            k,
            "songs",
            rows.virtual_rows(
                all.len(),
                48.0,
                move |_: &State, i| format!("song-{}", keys[i]).into(),
                move |s: &State, i| song(s, &kit, id, &all[i]),
            ),
        )
    };
    let mut whole = col()
        .key("songs-place")
        .w_full()
        .h_full()
        .on_drop_files(move |s: &mut State, files: &[PathBuf], _: &mut Tx| {
            s.music.dropping = false;
            s.add_songs(id, files.to_vec());
        })
        .on_drop_hover(|s: &mut State, over: bool, _: &mut Tx| s.music.dropping = over);
    if s.music.dropping {
        whole = whole.fill(k.c.hover);
    }
    whole.child(top).child(rest)
}

fn song(s: &State, k: &Kit, list: u64, song: &str) -> El {
    let (title, artist) = s.music.title(song);
    let info = s.music.saved.songs.get(song);
    let on = s.music.now.as_ref().is_some_and(|now| now.playlist == list && now.song == *song);
    let trouble = info.map_or("", |i| i.trouble.as_str());
    let (play, gone) = (song.to_string(), song.to_string());
    let ink = if on { k.c.icon_accent } else { k.c.text_base };
    let title_line = words(title.clone(), 13.5, if on { 620.0 } else { 520.0 }, ink).truncate();
    let mut names = col().grow(1.0).min_w(0.0).gap(1.0).child(title_line);
    // An empty second line would push the title above the play button.
    if !trouble.is_empty() {
        names = names.child(words(trouble, 12.5, 400.0, k.c.warning.fg).truncate());
    } else if !artist.is_empty() {
        names = names.child(quiet(k, artist).truncate());
    }
    row()
        .w_full()
        .h(48.0)
        .px(10.0)
        .gap(12.0)
        .radius(9.0)
        .items_center()
        .hover(k.c.hover)
        .role("button")
        .label(format!("Play {title}"))
        .focusable(true)
        .on_press(move |s: &mut State| s.play_song(list, Some(play.clone()), 0.0))
        .child(rune::icon(if on { &icons::MUSIC } else { &icons::PLAY }, 14.0).color(if on {
            k.c.icon_accent
        } else {
            k.c.icon_muted
        }))
        .child(names)
        .child(quiet(k, info.filter(|i| i.seconds > 0.0).map_or(String::new(), |i| clock(i.seconds))))
        .child(
            icon_button(&icons::CLOSE, "Take it off the playlist")
                .on_press(move |s: &mut State| s.remove_song(list, &gone))
                .build(k)
                .key("song-remove"),
        )
}

fn clock(seconds: f64) -> String {
    let all = seconds.max(0.0) as u64;
    format!("{}:{:02}", all / 60, all % 60)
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

fn buttons(s: &State, k: &Kit) -> El {
    let (icon, label) = if s.music.playing { (&icons::PAUSE, "Pause") } else { (&icons::PLAY, "Play") };
    row()
        .items_center()
        .gap(2.0)
        .child(tool(k, "song-prev", &icons::PREVIOUS, "Previous song", |s| s.skip_song(-1)))
        .child(tool(k, "song-play", icon, label, State::toggle_music))
        .child(tool(k, "song-next", &icons::NEXT, "Next song", |s| s.skip_song(1)))
}

fn volume(s: &State, k: &Kit) -> El {
    row()
        .items_center()
        .gap(9.0)
        .child(rune::icon(&icons::VOLUME, 16.0).color(k.c.icon_muted))
        .child(slide(k, "music-volume", "Volume", s.music.saved.volume, 0.0, |s, share| s.set_music_volume(share)))
}

/// Where the song is, with its times.
fn progress(s: &State, k: &Kit) -> El {
    let mut place = s.music.player.position();
    if place.seconds <= 0.0 {
        let info = s.music.now.as_ref().and_then(|now| s.music.saved.songs.get(&now.song));
        place.seconds = info.map_or(0.0, |i| i.seconds);
    }
    let share = if place.seconds > 0.0 { (place.at / place.seconds) as f32 } else { 0.0 };
    row()
        .grow(1.0)
        .min_w(0.0)
        .gap(10.0)
        .items_center()
        .child(row().w(38.0).justify_end().child(quiet(k, clock(place.at))))
        .child(slide(k, "song-place", "Place in the song", share, 0.0, |s, share| s.seek_song(f64::from(share))))
        .child(row().w(38.0).child(quiet(k, clock(place.seconds))))
}

fn playing(s: &State, k: &Kit) -> El {
    let Some(now) = &s.music.now else { return quiet(k, "Nothing is on") };
    let (title, artist) = s.music.title(&now.song);
    let list = s.music.playlist(now.playlist).map_or("", |p| p.name.as_str());
    col()
        .min_w(0.0)
        .gap(2.0)
        .child(words(title, 13.5, 620.0, k.c.text_base).truncate())
        .child(quiet(k, facts([&artist, list])).truncate())
}

/// The bar at the foot of the music screen.
fn player(s: &State, k: &Kit) -> El {
    row()
        .key("player")
        .w_full()
        .h(68.0)
        .px(EDGE)
        .gap(18.0)
        .items_center()
        .fill(k.c.bg_deep)
        .border_sides([1.0, 0.0, 0.0, 0.0], k.c.border_muted)
        .child(col().w(210.0).child(playing(s, k)))
        .child(buttons(s, k))
        .child(progress(s, k))
        .child(volume(s, k).w(130.0))
}

/// The list to pick the open playlist's series from.
fn series_picker(s: &State, k: &Kit, layer: &mut Vec<El>) {
    let Some(list) = s.music.open.and_then(|id| s.music.playlist(id)) else { return };
    let id = list.id;
    let done = |s: &mut State| s.music.picking = false;
    let found: Vec<i64> = s.series_to_pick().iter().map(|r| r.manga.id).collect();
    let search = super::field(
        k,
        "series-find",
        &s.music.find,
        "Find a series",
        &icons::SEARCH,
        |s| &mut s.music.find,
        |_, _| {},
    );
    let rows = if found.is_empty() {
        let body = "Series you read or have in your library are listed here.";
        col().w_full().h(380.0).child(empty(k, &icons::LIBRARY, "No series found", body, None))
    } else {
        let all = Rc::new(found);
        let (keys, kit) = (Rc::clone(&all), k.clone());
        let rows = col().key("series-rows").w_full().pr(8.0).growth(GrowthSpec::default()).virtual_rows(
            all.len(),
            58.0,
            move |_: &State, i| format!("pick-{}", keys[i]).into(),
            move |s: &State, i| pick_row(s, &kit, id, all[i]),
        );
        col().w_full().h(380.0).child(scroll(k, "series-list", rows))
    };
    let ready = primary("Done").on_press(done).build(k).key("series-done");
    Dialog::new("series-picker", format!("Series for {}", list.name))
        .open(true)
        .fit()
        .description("The playlist starts when you read one of them.")
        .on_close(done)
        .child(
            col()
                .w_full()
                .px(16.0)
                .pb(16.0)
                .gap(12.0)
                .child(search)
                .child(rows)
                .child(row().w_full().justify_end().child(ready)),
        )
        .build(k, layer);
}

fn pick_row(s: &State, k: &Kit, list: u64, series: i64) -> El {
    let Some(r) = s.record(series) else { return el() };
    let on = r.music == Some(list);
    let other = r.music.filter(|_| !on).and_then(|id| s.music.playlist(id));
    let source = s.source(&r.manga.source).map_or("", |s| s.title.as_str());
    let about = facts([source, &other.map_or(String::new(), |p| format!("now read to {}", p.name))]);
    let mut whole = row()
        .w_full()
        .h(58.0)
        .px(10.0)
        .gap(12.0)
        .radius(9.0)
        .items_center()
        .hover(k.c.hover)
        .role("checkbox")
        .label(r.manga.title.clone())
        .checked(on)
        .focusable(true)
        .on_press(move |s: &mut State| s.choose_music(series, if on { None } else { Some(list) }))
        .child(super::cover(s, &r.manga.source, &r.manga.cover, &r.manga.title, 32.0, 46.0))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(words(r.manga.title.clone(), 13.5, 540.0, k.c.text_base).truncate())
                .child(quiet(k, about).truncate()),
        );
    if on {
        whole = whole.child(rune::icon(&icons::CHECK, 16.0).color(k.c.icon_accent));
    }
    whole
}

/// The controls that float over every screen while there is a song, or the button they fold into.
pub fn floating(s: &State, k: &Kit) -> Option<El> {
    let now = s.music.now.as_ref()?;
    let reading = s.screen == Screen::Reader;
    if s.screen == Screen::Music || (reading && s.reader_bars && s.layouts) || (reading && s.reader_bars && s.music.panel) {
        return None;
    }
    let ink = if s.music.playing { k.c.icon_accent } else { k.c.icon_muted };
    let place = row()
        .key("floating-music")
        .pin(None, None, Some(18.0), Some(if reading && s.reader_bars { 76.0 } else { 18.0 }))
        .items_center()
        .fill(k.c.surface_base)
        .border(1.0, k.c.border_muted)
        .shadow(6.0, 24.0, rune::Color::BLACK.alpha(0.35))
        .hit();
    let fold = |s: &mut State| {
        s.music.saved.folded = !s.music.saved.folded;
        s.save_music();
    };
    let (title, artist) = s.music.title(&now.song);
    if s.music.saved.folded {
        return Some(
            place
                .size(44.0, 44.0)
                .radius(22.0)
                .center()
                .role("button")
                .label("Show the music controls")
                .help(title)
                .focusable(true)
                .on_press(fold)
                .child(rune::icon(&icons::MUSIC, 18.0).color(ink)),
        );
    }
    let list = s.music.playlist(now.playlist).map_or("", |p| p.name.as_str());
    let open = row()
        .key("floating-open")
        .role("button")
        .label("Open the music")
        .focusable(true)
        .w(180.0)
        .h(44.0)
        .px(8.0)
        .gap(10.0)
        .radius(9.0)
        .items_center()
        .hover(k.c.hover)
        .on_press(|s: &mut State| {
            if s.screen == Screen::Reader {
                s.reader_bars = true;
                s.music.panel = true;
            } else {
                s.show_music();
            }
        })
        .child(rune::icon(&icons::MUSIC, 16.0).color(ink))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(words(title, 13.0, 600.0, k.c.text_base).truncate())
                .child(quiet(k, if artist.is_empty() { list.to_string() } else { artist }).truncate()),
        );
    Some(
        place
            .h(56.0)
            .px(8.0)
            .gap(8.0)
            .radius(15.0)
            .child(open)
            .child(buttons(s, k))
            .child(volume(s, k).w(112.0))
            .child(tool(k, "floating-fold", &icons::MINUS, "Make it small", fold)),
    )
}

/// The panel in the reader: the song, and what this series is read to.
pub fn panel(s: &State, k: &Kit, series: i64) -> El {
    let whole = col()
        .key("music-panel")
        .pin(None, Some(66.0), Some(14.0), None)
        .w(340.0)
        .padding(16.0)
        .gap(12.0)
        .radius(13.0)
        .fill(k.c.surface_base)
        .shadow(8.0, 30.0, rune::Color::BLACK.alpha(0.5))
        .hit();
    let choices = choices(s, series);
    if choices.is_empty() {
        return whole.child(words("Music while you read", 14.0, 620.0, k.c.text_base)).child(
            button("Set it up", &icons::MUSIC)
                .on_press(|s: &mut State| {
                    s.close_reader();
                    s.show_music();
                })
                .build(k)
                .key("music-set-up"),
        );
    }
    let picked = s.record(series).and_then(|r| r.music);
    let chips = choices.into_iter().map(|(label, choice)| {
        chip(k, format!("music-{}", choice.map_or("auto".to_string(), |id| id.to_string())), label, choice == picked)
            .on_press(move |s: &mut State| s.choose_music(series, choice))
    });
    whole
        .child(playing(s, k))
        .child(row().w_full().child(progress(s, k)))
        .child(row().w_full().gap(14.0).items_center().child(buttons(s, k)).child(volume(s, k).grow(1.0)))
        .child(el().w_full().h(1.0).fill(k.c.border_muted))
        .child(quiet(k, "This series is read to"))
        .child(row().w_full().flex_wrap().gaps(6.0, 6.0).children(chips.collect::<Vec<_>>()))
        .child(new_list(k, series))
}

fn new_list(k: &Kit, series: i64) -> El {
    button("New playlist for this series", &icons::PLUS)
        .on_press(move |s: &mut State| s.playlist_for_series(series))
        .build(k)
        .key("music-new")
}

/// What a series can be read to, as labels and what they stand for. Empty without playlists.
pub fn choices(s: &State, series: i64) -> Vec<(String, Option<u64>)> {
    let lists = &s.music.saved.playlists;
    let Some(record) = s.record(series).filter(|_| !lists.is_empty()) else { return Vec::new() };
    let kind = s.kind_of(record);
    let auto = match (s.playlist_by_genre(record), s.playlist_for(kind)) {
        (Some((list, shared)), _) => format!("By genre, {}: {}", shared[0], list.name),
        (_, Some(list)) => format!("As all {}: {}", kind.label().to_lowercase(), list.name),
        _ => format!("As all {}: nothing", kind.label().to_lowercase()),
    };
    let mut all = vec![(auto, None), ("No music".to_string(), Some(SILENCE))];
    all.extend(lists.iter().map(|p| (p.name.clone(), Some(p.id))));
    all
}
