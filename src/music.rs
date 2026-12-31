//! Music while reading: playlists of local songs, what they sound like, and which of them goes
//! with which series.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rune::{TextEdit, Tx};
use serde::{Deserialize, Serialize};

use crate::app::{Act, Screen, State};
use crate::audio::{self, Cue, EXTENSIONS, Event, Player, SongInfo, Sound};
use crate::cache::now_ms;
use crate::store::{ReadMode, Record};

/// What a series can choose instead of a playlist.
pub const SILENCE: u64 = 0;
/// Songs measured at the same time.
const SCANS: usize = 3;

/// What a series is, as far as its music goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    Manga,
    Manhwa,
    Manhua,
    Comics,
}

impl Kind {
    pub const ALL: [Kind; 4] = [Kind::Manga, Kind::Manhwa, Kind::Manhua, Kind::Comics];

    pub fn label(self) -> &'static str {
        match self {
            Kind::Manga => "Manga",
            Kind::Manhwa => "Manhwa",
            Kind::Manhua => "Manhua",
            Kind::Comics => "Comics",
        }
    }
}

/// Ready-made tones: a name, then bass, middle and treble.
pub const TONES: [(&str, [f32; 3]); 5] = [
    ("Flat", [0.0, 0.0, 0.0]),
    ("Warm", [3.0, 0.0, -3.0]),
    ("Soft", [-1.0, -3.0, -5.0]),
    ("Clear", [-2.0, 1.0, 3.0]),
    ("Deep", [6.0, -1.0, 0.0]),
];

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Playlist {
    pub id: u64,
    pub name: String,
    /// The files, in the order they were added.
    pub songs: Vec<String>,
    pub sound: Sound,
    pub shuffle: bool,
    /// How long one song overlaps the next, in seconds.
    pub blend: f32,
    /// What it plays for by itself.
    pub kinds: Vec<Kind>,
    /// The genres it plays for, in their plain form (see `genres`).
    pub genres: Vec<String>,
    /// The song it stopped in, and where.
    pub place: Option<(String, f64)>,
}

/// What is remembered of the music.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Saved {
    pub playlists: Vec<Playlist>,
    pub songs: HashMap<String, SongInfo>,
    /// 0 to 1.
    pub volume: f32,
    /// Starts with a chapter, and stops when it is closed.
    pub with_reading: bool,
    /// Doesn't stop when a chapter is closed.
    pub keeps_on: bool,
}

/// What music does by itself when a chapter is opened and closed, whatever the playlist.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Follow {
    StartAndStop,
    Start,
    Never,
}

impl Follow {
    pub const ALL: [Follow; 3] = [Follow::StartAndStop, Follow::Start, Follow::Never];
    pub const LABELS: [&'static str; 3] = ["Start and stop", "Only start", "Neither"];

    pub fn about(self) -> &'static str {
        match self {
            Follow::StartAndStop => "Starts with a chapter, stops when you close it.",
            Follow::Start => "Starts with a chapter, then keeps playing.",
            Follow::Never => "Plays and stops only when you press.",
        }
    }
}

impl Default for Saved {
    fn default() -> Self {
        Saved {
            playlists: Vec::new(),
            songs: HashMap::new(),
            volume: 0.7,
            with_reading: true,
            keeps_on: false,
        }
    }
}

/// The song that is on.
#[derive(Clone, Debug, PartialEq)]
pub struct Now {
    pub cue: u64,
    pub playlist: u64,
    pub song: String,
}

pub struct Music {
    pub saved: Saved,
    pub player: Player,
    pub now: Option<Now>,
    next: Option<Now>,
    pub playing: bool,
    /// Stopped by hand while reading, so the next chapter doesn't start it again.
    held: bool,
    /// The songs of the playlist that is on, in the order they come.
    order: Vec<String>,
    failures: usize,
    /// The playlist on the music screen.
    pub open: Option<u64>,
    pub name: TextEdit,
    /// The small music panel in the reader.
    pub panel: bool,
    /// The list of series to pick for the open playlist is up, and what is looked for in it.
    pub picking: bool,
    pub find: TextEdit,
    /// Files are being dragged over the songs.
    pub dropping: bool,
    scanning: HashSet<String>,
}

impl Music {
    pub fn new(saved: Saved, tell: Option<Arc<dyn Fn(Event) + Send + Sync>>) -> Self {
        let open = saved.playlists.first();
        Music {
            player: Player::new(tell, saved.volume),
            now: None,
            next: None,
            playing: false,
            held: false,
            order: Vec::new(),
            failures: 0,
            name: TextEdit::new(open.map_or("", |p| p.name.as_str())),
            open: open.map(|p| p.id),
            panel: false,
            picking: false,
            find: TextEdit::new(""),
            dropping: false,
            scanning: HashSet::new(),
            saved,
        }
    }

    pub fn playlist(&self, id: u64) -> Option<&Playlist> {
        self.saved.playlists.iter().find(|p| p.id == id)
    }

    fn playlist_mut(&mut self, id: u64) -> Option<&mut Playlist> {
        self.saved.playlists.iter_mut().find(|p| p.id == id)
    }

    /// A song's title and artist, or what its file is called while that isn't known.
    pub fn title(&self, song: &str) -> (String, String) {
        match self.saved.songs.get(song) {
            Some(info) => (info.title.clone(), info.artist.clone()),
            None => (audio::name_of(Path::new(song)), String::new()),
        }
    }

    /// How many songs still have to be read and measured.
    pub fn unmeasured(&self) -> usize {
        let songs = self.saved.playlists.iter().flat_map(|p| &p.songs);
        songs.filter(|song| !self.saved.songs.contains_key(*song)).collect::<HashSet<_>>().len()
    }

    /// The song that is `by` places from one, going round at the ends.
    fn beside(&self, song: &str, by: isize) -> Option<String> {
        let count = self.order.len() as isize;
        let at = self.order.iter().position(|s| s == song).map_or(-1, |at| at as isize);
        (count > 0).then(|| self.order[(at + by).rem_euclid(count) as usize].clone())
    }
}

/// Mixes up a list, differently for each seed.
fn shuffled(mut songs: Vec<String>, seed: u64) -> Vec<String> {
    let mut x = seed | 1;
    for n in (1..songs.len()).rev() {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        songs.swap(n, (x % (n as u64 + 1)) as usize);
    }
    songs
}

/// The songs in what was picked: files as they are, folders with all that is in them.
fn songs_in(paths: &[PathBuf]) -> Vec<String> {
    fn look(path: &Path, depth: usize, out: &mut Vec<PathBuf>) {
        if path.is_dir() {
            let inside = std::fs::read_dir(path).into_iter().flatten().flatten().map(|e| e.path());
            let mut inside: Vec<PathBuf> = inside.collect();
            inside.sort_by_key(|p| p.to_string_lossy().to_lowercase());
            if depth < 8 {
                inside.iter().for_each(|p| look(p, depth + 1, out));
            }
        } else if path.extension().is_some_and(|e| EXTENSIONS.iter().any(|known| e.eq_ignore_ascii_case(known))) {
            out.push(path.to_path_buf());
        }
    }
    let mut out = Vec::new();
    paths.iter().for_each(|p| look(p, 0, &mut out));
    out.iter().map(|p| p.to_string_lossy().into_owned()).collect()
}

impl State {
    pub fn save_music(&self) {
        self.store.save("music.json", &self.music.saved);
    }

    // --- which playlist ------------------------------------------------------------------------

    /// What a series is: by what it says of itself, else by what its source has.
    pub fn kind_of(&self, record: &Record) -> Kind {
        let manga = &record.manga;
        for kind in [Kind::Manhwa, Kind::Manhua, Kind::Manga, Kind::Comics] {
            if manga.tags.iter().any(|t| t.title.eq_ignore_ascii_case(kind.label())) {
                return kind;
            }
        }
        let source = self.source(&manga.source).map_or("", |s| s.kind.as_str());
        let mut letters = std::iter::once(&manga.title).chain(&manga.alt_titles).flat_map(|t| t.chars());
        let (mut korean, mut japanese) = (false, false);
        letters.by_ref().for_each(|c| {
            korean |= ('\u{ac00}'..='\u{d7a3}').contains(&c);
            japanese |= ('\u{3041}'..='\u{30fa}').contains(&c);
        });
        match source {
            "COMICS" => Kind::Comics,
            "MANHUA" => Kind::Manhua,
            // Names in many languages say nothing, names in one of the two do.
            _ if korean != japanese => if korean { Kind::Manhwa } else { Kind::Manga },
            "MANHWA" => Kind::Manhwa,
            _ if record.mode.is_some_and(ReadMode::is_strip) => Kind::Manhwa,
            _ => Kind::Manga,
        }
    }

    /// The playlist that goes with a kind of series.
    pub fn playlist_for(&self, kind: Kind) -> Option<&Playlist> {
        self.music.saved.playlists.iter().find(|p| p.kinds.contains(&kind))
    }

    /// What a series is read to: its own choice, or what its genres or its kind have. `SILENCE` is a choice too.
    pub fn music_of(&self, series: i64) -> Option<u64> {
        let record = self.record(series)?;
        let counts = |id: &u64| *id == SILENCE || self.music.playlist(*id).is_some_and(|p| !p.songs.is_empty());
        let own = record.music.filter(counts);
        // The same series from another source is still the same series.
        let same = || {
            let title = record.manga.title.to_lowercase();
            let mut others = self.records.values().filter(|r| r.manga.title.to_lowercase() == title);
            others.find_map(|r| r.music.filter(counts))
        };
        let by_genre = || self.playlist_by_genre(record).map(|(p, _)| p.id);
        own.or_else(same).or_else(by_genre).or_else(|| self.playlist_for(self.kind_of(record)).map(|p| p.id))
    }

    pub fn choose_music(&mut self, series: i64, choice: Option<u64>) {
        let Some(record) = self.records.get_mut(&series) else { return };
        record.music = choice;
        self.save_record(series);
        self.menu = None;
        if self.reading.as_ref().is_some_and(|r| r.series == series) {
            self.music.held = false;
            match self.music_of(series) {
                None => {}
                Some(SILENCE) => self.pause_music(),
                Some(id) => self.play_playlist(id),
            }
        }
    }

    /// The series that picked a playlist, by title.
    pub fn series_of(&self, playlist: u64) -> Vec<&Record> {
        let mut all: Vec<&Record> = self.records.values().filter(|r| r.music == Some(playlist)).collect();
        all.sort_by_key(|r| r.manga.title.to_lowercase());
        all
    }

    /// The series a playlist can be picked for: those with something kept, the last read first.
    pub fn series_to_pick(&self) -> Vec<&Record> {
        let find = self.music.find.text.trim().to_lowercase();
        let named = |r: &Record| {
            let mut names = std::iter::once(&r.manga.title).chain(&r.manga.alt_titles);
            names.any(|name| name.to_lowercase().contains(&find))
        };
        let mut all: Vec<&Record> = self.records.values().filter(|r| r.is_kept() && named(r)).collect();
        all.sort_by_key(|r| (std::cmp::Reverse(r.last.as_ref().map(|l| l.at)), r.manga.title.to_lowercase()));
        all
    }

    /// Makes a playlist for one series and opens it, to put songs in.
    pub fn playlist_for_series(&mut self, series: i64) {
        let Some(title) = self.record(series).map(|r| r.manga.title.clone()) else { return };
        if self.reading.is_some() {
            self.close_reader();
        }
        let id = self.new_playlist();
        self.change_playlist(id, |p| {
            p.name = title;
            p.kinds.clear();
        });
        self.show_playlist(id);
        self.choose_music(series, Some(id));
        self.go(Screen::Music);
    }

    /// Starts what the open series is read to. What plays already isn't disturbed.
    pub fn play_for_reading(&mut self) {
        let Some(series) = self.reading.as_ref().map(|r| r.series) else { return };
        if !self.music.saved.with_reading || self.music.held {
            return;
        }
        match self.music_of(series) {
            None => {}
            Some(SILENCE) => self.pause_music(),
            Some(id) => self.play_playlist(id),
        }
    }

    pub fn stop_with_reading(&mut self) {
        self.music.panel = false;
        self.music.held = false;
        if self.music.saved.with_reading && !self.music.saved.keeps_on {
            self.pause_music();
        }
    }

    pub fn follow(&self) -> Follow {
        match (self.music.saved.with_reading, self.music.saved.keeps_on) {
            (true, false) => Follow::StartAndStop,
            (true, true) => Follow::Start,
            (false, _) => Follow::Never,
        }
    }

    pub fn set_follow(&mut self, follow: Follow) {
        self.music.saved.with_reading = follow != Follow::Never;
        self.music.saved.keeps_on = follow == Follow::Start;
        self.save_music();
    }

    // --- playing -------------------------------------------------------------------------------

    /// Goes on with a playlist where it was left.
    pub fn play_playlist(&mut self, id: u64) {
        if self.music.now.as_ref().is_some_and(|now| now.playlist == id) {
            self.resume_music();
            return;
        }
        let Some(list) = self.music.playlist(id) else { return };
        let place = list.place.clone().filter(|(song, _)| list.songs.contains(song));
        let first = if list.shuffle { None } else { list.songs.first().cloned() };
        match place {
            Some((song, at)) => self.play_song(id, Some(song), at),
            None => self.play_song(id, first, 0.0),
        }
    }

    /// Plays a song of a playlist, or any of them.
    pub fn play_song(&mut self, id: u64, song: Option<String>, from: f64) {
        self.note_song_place();
        let Some(list) = self.music.playlist(id) else { return };
        if list.songs.is_empty() {
            return;
        }
        let (songs, shuffle, blend) = (list.songs.clone(), list.shuffle, list.blend);
        self.music.order = if shuffle { shuffled(songs, now_ms()) } else { songs };
        let song = song.unwrap_or_else(|| self.music.order[0].clone());
        if shuffle {
            // The rest comes after the one that was asked for, so all get their turn.
            if let Some(at) = self.music.order.iter().position(|s| *s == song) {
                self.music.order.swap(0, at);
            }
        }
        let fade = if self.music.playing { 1.5 } else { 0.0 };
        let now = Now { cue: self.next_id(), playlist: id, song };
        let Some(cue) = self.cue(&now, from) else { return };
        self.music.next = None;
        self.music.now = Some(now);
        self.music.playing = true;
        self.music.player.play(cue, fade);
        self.music.player.set_blend(blend);
        self.music.player.go(true);
    }

    fn cue(&self, now: &Now, from: f64) -> Option<Cue> {
        let list = self.music.playlist(now.playlist)?;
        let loudness = self.music.saved.songs.get(&now.song).and_then(|i| i.loudness);
        Some(Cue { id: now.cue, path: now.song.clone(), sound: list.sound, loudness, from })
    }

    fn resume_music(&mut self) {
        if !self.music.playing {
            self.music.playing = true;
            self.music.player.go(true);
        }
    }

    fn pause_music(&mut self) {
        if self.music.playing {
            self.music.playing = false;
            self.music.player.go(false);
            self.note_song_place();
            self.save_music();
        }
    }

    /// Remembers where the playlist that is on has got to.
    pub fn note_song_place(&mut self) {
        let Some(now) = self.music.now.clone() else { return };
        let position = self.music.player.position();
        let at = if position.id == now.cue { position.at } else { 0.0 };
        if let Some(list) = self.music.playlist_mut(now.playlist) {
            list.place = Some((now.song, at));
        }
    }

    pub fn toggle_music(&mut self) {
        if self.music.playing {
            self.pause_music();
            self.music.held = self.reading.is_some();
            return;
        }
        // What was stopped here goes on, even when this series would play something else.
        let held = std::mem::take(&mut self.music.held);
        let reading = self.reading.as_ref().filter(|_| !held || self.music.now.is_none()).map(|r| r.series);
        let wanted = reading.and_then(|id| self.music_of(id)).filter(|id| *id != SILENCE);
        let first = || self.music.open.or_else(|| self.music.saved.playlists.first().map(|p| p.id));
        let on = self.music.now.as_ref().map(|now| now.playlist);
        if let Some(id) = wanted.or(on).or_else(first) {
            self.play_playlist(id);
        }
    }

    pub fn skip_song(&mut self, by: isize) {
        let Some(now) = self.music.now.clone() else { return };
        if by < 0 && self.music.player.position().at > 4.0 {
            self.seek_song(0.0);
            return;
        }
        let Some(song) = self.music.beside(&now.song, by) else { return };
        let next = Now { cue: self.next_id(), playlist: now.playlist, song };
        let Some(cue) = self.cue(&next, 0.0) else { return };
        let fade = if self.music.playing { 0.4 } else { 0.0 };
        self.music.next = None;
        self.music.now = Some(next);
        self.music.playing = true;
        self.music.player.play(cue, fade);
        self.music.player.go(true);
    }

    /// Goes to a share of the song, 0 to 1.
    pub fn seek_song(&mut self, share: f64) {
        let position = self.music.player.position();
        self.music.next = None;
        self.music.player.seek(position.seconds * share.clamp(0.0, 1.0));
    }

    pub fn set_music_volume(&mut self, volume: f32) {
        self.music.saved.volume = volume.clamp(0.0, 1.0);
        self.music.player.set_volume(self.music.saved.volume);
        self.save_music();
    }

    /// Hears what the thread that plays has to say.
    pub fn music_event(&mut self, event: Event) {
        match event {
            Event::Tick => {}
            Event::WantsNext(cue) => {
                if self.music.now.as_ref().is_some_and(|now| now.cue == cue) {
                    self.line_up_next(1);
                }
            }
            Event::Started(cue) => {
                self.music.failures = 0;
                if self.music.next.as_ref().is_some_and(|next| next.cue == cue) {
                    self.music.now = self.music.next.take();
                    self.note_song_place();
                    self.save_music();
                }
            }
            Event::Failed(cue, why) => {
                let is = |now: &&Now| now.cue == cue;
                let failed = self.music.next.as_ref().filter(is).or(self.music.now.as_ref().filter(is)).cloned();
                let Some(failed) = failed else { return };
                let title = self.music.title(&failed.song).0;
                self.music.saved.songs.entry(failed.song.clone()).or_default().trouble = why.clone();
                self.music.failures += 1;
                if self.music.failures >= self.music.order.len() {
                    self.music.playing = false;
                    self.music.now = None;
                    self.music.next = None;
                    self.music.failures = 0;
                    self.say(format!("{title} can't be played: {why}"));
                    return;
                }
                let skipped = self.music.failures as isize + 1;
                if self.music.now.as_ref().is_some_and(|now| now.cue == cue) {
                    self.skip_song(1);
                } else {
                    self.line_up_next(skipped);
                }
            }
            Event::NoSound(why) => self.say(format!("No sound: {why}")),
        }
    }

    fn line_up_next(&mut self, by: isize) {
        let Some(now) = self.music.now.clone() else { return };
        let Some(song) = self.music.beside(&now.song, by) else { return };
        let next = Now { cue: self.next_id(), playlist: now.playlist, song };
        if let Some(cue) = self.cue(&next, 0.0) {
            self.music.next = Some(next);
            self.music.player.follow_with(cue);
        }
    }

    // --- playlists -----------------------------------------------------------------------------

    pub fn new_playlist(&mut self) -> u64 {
        self.settle_name();
        let list = &self.music.saved.playlists;
        let id = list.iter().map(|p| p.id).max().unwrap_or(SILENCE) + 1;
        let taken = |name: &String| list.iter().any(|p| p.name == *name);
        let free = (1..).map(|n| format!("Playlist {n}")).find(|name| !taken(name)).unwrap_or_default();
        // The first one plays for everything, so that music comes on without setting it up.
        let kinds = if list.is_empty() { Kind::ALL.to_vec() } else { Vec::new() };
        let new = Playlist { id, name: free, kinds, shuffle: true, blend: 4.0, ..Default::default() };
        self.music.saved.playlists.push(new);
        self.show_playlist(id);
        self.save_music();
        id
    }

    pub fn show_playlist(&mut self, id: u64) {
        self.settle_name();
        self.music.open = Some(id);
        self.music.picking = false;
        let name = self.music.playlist(id).map_or(String::new(), |p| p.name.clone());
        self.music.name = TextEdit::new(&name);
    }

    /// Takes over what was typed as the open playlist's name.
    pub fn settle_name(&mut self) {
        let name = self.music.name.text.trim().to_string();
        let Some(list) = self.music.open.and_then(|id| self.music.playlist_mut(id)) else { return };
        if !name.is_empty() && list.name != name {
            list.name = name;
            self.save_music();
        }
    }

    pub fn change_playlist(&mut self, id: u64, change: impl FnOnce(&mut Playlist)) {
        let Some(list) = self.music.playlist_mut(id) else { return };
        let before = list.clone();
        change(list);
        let after = list.clone();
        if self.music.now.as_ref().is_some_and(|now| now.playlist == id) {
            if after.sound != before.sound {
                self.music.player.set_sound(after.sound);
            }
            if after.blend != before.blend {
                self.music.player.set_blend(after.blend);
            }
            if after.shuffle != before.shuffle || after.songs != before.songs {
                let songs = after.songs.clone();
                self.music.order = if after.shuffle { shuffled(songs, now_ms()) } else { songs };
            }
        }
        self.save_music();
    }

    /// Lets a playlist go with a kind of series, or no longer. Each kind has one at most.
    pub fn toggle_kind(&mut self, id: u64, kind: Kind) {
        for list in &mut self.music.saved.playlists {
            let had = list.kinds.contains(&kind);
            list.kinds.retain(|k| *k != kind);
            if list.id == id && !had {
                list.kinds.push(kind);
            }
        }
        self.save_music();
    }

    pub fn ask_delete_playlist(&mut self, id: u64) {
        let Some(name) = self.music.playlist(id).map(|p| p.name.clone()) else { return };
        let body = "The songs stay where they are on this computer.";
        self.ask(format!("Delete {name}?"), body, "Delete", Act::DeletePlaylist(id));
    }

    pub fn delete_playlist(&mut self, id: u64) {
        if self.music.now.as_ref().is_some_and(|now| now.playlist == id) {
            self.pause_music();
            self.music.now = None;
            self.music.next = None;
        }
        self.music.saved.playlists.retain(|p| p.id != id);
        // Its number may be given out again.
        let had: Vec<i64> = self.records.iter().filter(|(_, r)| r.music == Some(id)).map(|(id, _)| *id).collect();
        for series in had {
            self.choose_music(series, None);
        }
        self.music.open = None;
        if let Some(first) = self.music.saved.playlists.first().map(|p| p.id) {
            self.show_playlist(first);
        }
        self.save_music();
    }

    pub fn remove_song(&mut self, id: u64, song: &str) {
        let playing = self.music.now.as_ref().is_some_and(|now| now.playlist == id && now.song == song);
        if playing {
            self.skip_song(1);
        }
        self.change_playlist(id, |list| list.songs.retain(|s| s != song));
        if self.music.playlist(id).is_some_and(|p| p.songs.is_empty()) && playing {
            self.pause_music();
            self.music.now = None;
        }
    }

    /// Looks through what was picked or dropped and adds the songs that are new to the playlist.
    pub fn add_songs(&mut self, id: u64, paths: Vec<PathBuf>) {
        self.task(move |_| songs_in(&paths), move |s, songs| s.songs_found(id, songs));
    }

    fn songs_found(&mut self, id: u64, songs: Vec<String>) {
        let Some(list) = self.music.playlist(id) else { return };
        let known: HashSet<&String> = list.songs.iter().collect();
        let new: Vec<String> = songs.iter().filter(|s| !known.contains(s)).cloned().collect();
        self.say(match (new.len(), songs.len()) {
            (_, 0) => "No songs that can be played in there".to_string(),
            (0, _) => "Those songs are in it already".to_string(),
            (1, _) => "Added 1 song".to_string(),
            (n, _) => format!("Added {n} songs"),
        });
        // One that failed before may work now.
        for song in &new {
            if self.music.saved.songs.get(song).is_some_and(|i| !i.trouble.is_empty()) {
                self.music.saved.songs.remove(song);
            }
        }
        self.change_playlist(id, |list| list.songs.extend(new));
        self.measure_songs();
    }

    /// Reads the songs that weren't yet, a few at a time: their names, and how loud they are.
    pub fn measure_songs(&mut self) {
        let music = &mut self.music;
        while music.scanning.len() < SCANS {
            let songs = music.saved.playlists.iter().flat_map(|p| &p.songs);
            let mut left = songs.filter(|s| !music.saved.songs.contains_key(*s) && !music.scanning.contains(*s));
            let Some(song) = left.next().cloned() else { break };
            music.scanning.insert(song.clone());
            let Some(handle) = self.handle.clone() else { return };
            std::thread::spawn(move || {
                let info = audio::inspect(Path::new(&song));
                handle.update(move |s: &mut State, _: &mut Tx| s.song_measured(song, info));
            });
        }
    }

    fn song_measured(&mut self, song: String, info: SongInfo) {
        self.music.scanning.remove(&song);
        self.music.saved.songs.insert(song, info);
        if self.music.scanning.is_empty() || self.music.saved.songs.len() % 25 == 0 {
            self.save_music();
        }
        self.measure_songs();
    }

    /// Takes over other playlists, with nothing playing.
    pub fn replace_music(&mut self, saved: Saved) {
        self.music.player.go(false);
        self.music.playing = false;
        self.music.now = None;
        self.music.next = None;
        self.music.open = None;
        self.music.player.set_volume(saved.volume);
        self.music.saved = saved;
        if let Some(first) = self.music.saved.playlists.first().map(|p| p.id) {
            self.show_playlist(first);
        }
        self.save_music();
        self.measure_songs();
    }

    pub fn close_music(&mut self) {
        self.settle_name();
        self.note_song_place();
        self.music.player.go(false);
        self.save_music();
    }

    /// Opens the music screen with the playlist that is on.
    pub fn show_music(&mut self) {
        if let Some(id) = self.music.now.as_ref().map(|now| now.playlist) {
            self.show_playlist(id);
        }
        self.go(Screen::Music);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Manga, Tag};

    fn list(id: u64, songs: &[&str], kinds: &[Kind]) -> Playlist {
        let songs = songs.iter().map(|s| s.to_string()).collect();
        Playlist { id, name: format!("P{id}"), songs, kinds: kinds.to_vec(), ..Default::default() }
    }

    fn state() -> State {
        let mut s = State::empty();
        s.music.saved.playlists =
            vec![list(1, &["a", "b", "c"], &[Kind::Manga]), list(2, &["x", "y"], &[Kind::Manhwa]), list(3, &["z"], &[])];
        for (id, tag) in [(1, "Manga"), (2, "Manhwa"), (3, "Comics")] {
            let tags = vec![Tag { title: tag.into(), key: tag.into() }];
            s.records.insert(id, Record::new(Manga { id, tags, ..Default::default() }));
        }
        s
    }

    fn read(s: &mut State, series: i64) {
        let chapter = crate::model::Chapter { id: series * 10, ..Default::default() };
        s.records.get_mut(&series).unwrap().manga.chapters = vec![chapter];
        s.open_chapter(series, series * 10, crate::reader::Start::Page(0, 0.0));
    }

    fn on(s: &State) -> Option<(u64, &str)> {
        s.music.now.as_ref().filter(|_| s.music.playing).map(|now| (now.playlist, now.song.as_str()))
    }

    #[test]
    fn each_kind_of_series_has_its_music() {
        let mut s = state();
        read(&mut s, 1);
        assert_eq!(on(&s), Some((1, "a")));
        s.skip_song(1);
        s.close_reader();
        assert_eq!(on(&s), None, "it stops with the chapter");
        read(&mut s, 2);
        assert_eq!(on(&s), Some((2, "x")));
        s.close_reader();
        read(&mut s, 1);
        assert_eq!(on(&s), Some((1, "b")), "it goes on where it was");
        s.close_reader();
        read(&mut s, 3);
        assert_eq!(on(&s), None, "comics have none");
    }

    #[test]
    fn a_series_can_have_its_own_or_none() {
        let mut s = state();
        read(&mut s, 1);
        s.choose_music(1, Some(3));
        assert_eq!(on(&s), Some((3, "z")));
        s.choose_music(1, Some(SILENCE));
        assert_eq!(on(&s), None);
        s.choose_music(1, None);
        assert_eq!(on(&s), Some((1, "a")));
        s.records.get_mut(&1).unwrap().music = Some(99);
        assert_eq!(s.music_of(1), Some(1), "one that was deleted no longer counts");
    }

    #[test]
    fn stopped_by_hand_it_stays_off_until_the_reader_closes() {
        let mut s = state();
        read(&mut s, 1);
        s.toggle_music();
        read(&mut s, 1);
        assert_eq!(on(&s), None, "the next chapter doesn't start it");
        s.close_reader();
        read(&mut s, 1);
        assert_eq!(on(&s), Some((1, "a")));
        s.set_follow(Follow::Start);
        s.close_reader();
        assert_eq!(on(&s), Some((1, "a")));
        s.toggle_music();
        s.set_follow(Follow::Never);
        read(&mut s, 1);
        assert_eq!(on(&s), None, "it waits to be asked");
        s.toggle_music();
        s.close_reader();
        assert_eq!(on(&s), Some((1, "a")), "and isn't stopped either");
        Follow::ALL.into_iter().for_each(|follow| {
            s.set_follow(follow);
            assert_eq!(s.follow(), follow);
        });
    }

    #[test]
    fn songs_follow_each_other_and_broken_ones_are_passed_over() {
        let mut s = state();
        s.play_playlist(1);
        let cue = s.music.now.as_ref().unwrap().cue;
        s.music_event(Event::WantsNext(cue));
        let next = s.music.next.clone().unwrap();
        assert_eq!(next.song, "b");
        s.music_event(Event::Failed(next.cue, "gone".into()));
        let next = s.music.next.clone().unwrap();
        assert_eq!(next.song, "c");
        assert_eq!(s.music.saved.songs["b"].trouble, "gone");
        s.music_event(Event::Started(next.cue));
        assert_eq!(on(&s), Some((1, "c")));
        for _ in 0..3 {
            let cue = s.music.now.as_ref().unwrap().cue;
            s.music_event(Event::Failed(cue, "gone".into()));
        }
        assert_eq!(on(&s), None, "when none can be played it gives up");
    }

    #[test]
    fn a_playlist_is_made_for_one_series() {
        let mut s = state();
        read(&mut s, 1);
        s.playlist_for_series(1);
        let id = s.music.open.unwrap();
        assert!(s.reading.is_none() && s.music.playlist(id).unwrap().kinds.is_empty());
        assert_eq!(s.music_of(1), Some(1), "without songs it doesn't count yet");
        s.change_playlist(id, |p| p.songs.push("own".into()));
        read(&mut s, 1);
        assert_eq!(on(&s), Some((id, "own")));
        assert_eq!(s.series_of(id).len(), 1);
        s.close_reader();
        s.delete_playlist(id);
        assert_eq!(s.records[&1].music, None, "a later playlist with its number isn't mistaken for it");
    }

    #[test]
    fn a_series_keeps_its_music_on_another_source() {
        let mut s = state();
        s.records.get_mut(&1).unwrap().manga.title = "Overgeared".into();
        s.records.get_mut(&2).unwrap().manga.title = "OVERGEARED".into();
        s.choose_music(1, Some(3));
        assert_eq!((s.music_of(1), s.music_of(2)), (Some(3), Some(3)));
    }

    #[test]
    fn a_genre_goes_before_a_kind_and_a_choice_before_both() {
        let mut s = state();
        s.music.playlist_mut(3).unwrap().genres = vec!["horror".into()];
        s.records.get_mut(&1).unwrap().manga.tags.push(Tag { title: "Horror".into(), key: "9".into() });
        assert_eq!((s.music_of(1), s.music_of(2)), (Some(3), Some(2)));
        s.choose_music(1, Some(2));
        assert_eq!(s.music_of(1), Some(2));
    }

    #[test]
    fn a_kind_goes_with_one_playlist() {
        let mut s = state();
        s.toggle_kind(3, Kind::Manga);
        assert_eq!(s.playlist_for(Kind::Manga).unwrap().id, 3);
        assert!(s.music.playlist(1).unwrap().kinds.is_empty());
        s.toggle_kind(3, Kind::Manga);
        assert!(s.playlist_for(Kind::Manga).is_none());
    }

    #[test]
    fn a_series_says_what_it_is() {
        let s = state();
        let kind = |title: &str, alt: &str| {
            let manga = Manga { title: title.into(), alt_titles: vec![alt.into()], ..Default::default() };
            s.kind_of(&Record::new(manga))
        };
        assert_eq!(kind("Solo Leveling", "나 혼자만 레벨업"), Kind::Manhwa);
        assert_eq!(kind("Frieren", "葬送のフリーレン"), Kind::Manga);
        assert_eq!(kind("Unknown", ""), Kind::Manga);
    }

    #[test]
    fn shuffling_keeps_every_song() {
        let songs: Vec<String> = (0..50).map(|n| n.to_string()).collect();
        let mut mixed = shuffled(songs.clone(), 7);
        assert_ne!(mixed, songs);
        assert_ne!(mixed, shuffled(songs.clone(), 8));
        mixed.sort_by_key(|s| s.parse::<u32>().unwrap());
        assert_eq!(mixed, songs);
    }

    #[test]
    fn a_folder_gives_its_songs() {
        let dir = std::env::temp_dir().join(format!("otaku-songs-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Album")).unwrap();
        for name in ["b.mp3", "A.FLAC", "cover.jpg", "Album/one.ogg"] {
            std::fs::write(dir.join(name), "").unwrap();
        }
        let names: Vec<String> = songs_in(&[dir]).iter().map(|s| audio::name_of(Path::new(s))).collect();
        assert_eq!(names, ["A", "one", "b"]);
    }
}
