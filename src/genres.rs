//! What a series is about, and which playlist goes with that.
//!
//! Every site writes its genres in its own way, so they are compared in one plain form. A series
//! whose site names none gets AniList's, and the reader can add genres of their own.

use std::collections::HashMap;

use rune::TextEdit;

use crate::anilist::{self, Medium};
use crate::app::State;
use crate::music::Playlist;
use crate::store::Record;

/// Offered for a playlist besides the genres of the series that are there.
const COMMON: [&str; 26] = [
    "action", "adventure", "comedy", "crime", "drama", "fantasy", "game", "historical", "horror", "isekai",
    "magic", "martial arts", "mecha", "military", "music", "mystery", "psychological", "romance",
    "school life", "sci-fi", "slice of life", "sports", "supernatural", "survival", "thriller", "tragedy",
];
/// Tags that say how a series is made, not what it is about.
const FORMS: [&str; 12] = [
    "manga", "manhwa", "manhua", "comics", "webtoon", "long strip", "full color", "award winning", "adaptation",
    "episodic", "our translation", "live action",
];
/// Genres so many series have that they say little.
const BROAD: [&str; 10] =
    ["action", "adventure", "comedy", "drama", "fantasy", "shounen", "seinen", "shoujo", "josei", "mature"];
/// Other names of the same genre.
const SAME: [(&str, &str); 39] = [
    ("science fiction", "sci-fi"),
    ("sci fi", "sci-fi"),
    ("scifi", "sci-fi"),
    ("school", "school life"),
    ("shonen", "shounen"),
    ("shojo", "shoujo"),
    ("sport", "sports"),
    ("comic", "comics"),
    ("webtoons", "webtoon"),
    ("historic", "historical"),
    ("history", "historical"),
    ("demon", "demons"),
    ("monster", "monsters"),
    ("zombie", "zombies"),
    ("vampire", "vampires"),
    ("games", "game"),
    ("video games", "game"),
    ("gang", "gangs"),
    ("dungeons", "dungeon"),
    ("romantic", "romance"),
    ("psychology", "psychological"),
    ("post apocalyptic", "apocalypse"),
    ("боевик", "action"),
    ("приключения", "adventure"),
    ("комедия", "comedy"),
    ("драма", "drama"),
    ("фэнтези", "fantasy"),
    ("романтика", "romance"),
    ("ужасы", "horror"),
    ("школа", "school life"),
    ("научная фантастика", "sci-fi"),
    ("сверхъестественное", "supernatural"),
    ("триллер", "thriller"),
    ("детектив", "mystery"),
    ("психология", "psychological"),
    ("сёнэн", "shounen"),
    ("трагедия", "tragedy"),
    ("повседневность", "slice of life"),
    ("игра", "game"),
];

/// A genre as it is compared: "theme:School_Life" and "School life" are the same.
pub fn plain(tag: &str) -> String {
    let name = tag.rsplit(':').next().unwrap_or_default().to_lowercase();
    let words: Vec<&str> = name.split(|c: char| c.is_whitespace() || c == '_' || c == '-').filter(|w| !w.is_empty()).collect();
    let name = words.join(" ");
    SAME.iter().find(|(other, _)| *other == name).map_or(name, |(_, genre)| genre.to_string())
}

/// A genre as it is shown.
pub fn shown(genre: &str) -> String {
    let mut letters = genre.chars();
    letters.next().map_or(String::new(), |first| first.to_uppercase().chain(letters).collect())
}

/// Whether a genre says how a series is made, not what it is about.
pub fn is_form(genre: &str) -> bool {
    FORMS.contains(&genre)
}

fn weight(genre: &str) -> u32 {
    match genre {
        g if FORMS.contains(&g) || BROAD.contains(&g) => 1,
        "romance" | "supernatural" => 2,
        _ => 3,
    }
}

/// The genres of a series: its site's or else AniList's, and those the reader added.
pub fn genres_of(record: &Record) -> Vec<String> {
    let tags = record.manga.tags.iter().map(|t| &t.title);
    let mut all: Vec<String> = Vec::new();
    for tag in record.genres.iter().chain(tags).chain(record.found_genres.iter().flatten()) {
        let genre = plain(tag);
        if !genre.is_empty() && !all.contains(&genre) {
            all.push(genre);
        }
    }
    all
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Of {
    Playlist(u64),
    Series(i64),
}

/// Picking the genres of a playlist or a series.
pub struct Tagging {
    pub of: Of,
    pub name: TextEdit,
}

impl State {
    /// The playlist that shares most with a series, and the genres they share, the most telling
    /// first. One horror counts for more than an action or a fantasy.
    pub fn playlist_by_genre(&self, record: &Record) -> Option<(&Playlist, Vec<String>)> {
        let genres = genres_of(record);
        let mut best: Option<(u32, &Playlist, Vec<String>)> = None;
        for list in self.music.saved.playlists.iter().filter(|p| !p.songs.is_empty()) {
            let mut shared: Vec<String> = genres.iter().filter(|g| list.genres.contains(g)).cloned().collect();
            let score = shared.iter().map(|g| weight(g)).sum();
            if score > best.as_ref().map_or(0, |b| b.0) {
                shared.sort_by_key(|g| std::cmp::Reverse(weight(g)));
                best = Some((score, list, shared));
            }
        }
        best.map(|(_, list, shared)| (list, shared))
    }

    /// Asks AniList for the genres of a series whose site doesn't tell them. When it had none, it
    /// is only asked again after a refresh.
    pub fn find_genres(&mut self, id: i64) {
        let Some(record) = self.record(id).filter(|r| r.found_genres.is_none()) else { return };
        if self.handle.is_none() || genres_of(record).iter().any(|g| !FORMS.contains(&g.as_str())) {
            return;
        }
        let names: Vec<String> = std::iter::once(&record.manga.title).chain(&record.manga.alt_titles).cloned().collect();
        self.task(
            move |_| anilist::find(Medium::Manga, &names),
            move |s, answer| {
                // Without an answer it is asked again the next time.
                if let Ok(title) = answer {
                    s.genres_found(id, title.map_or(Vec::new(), |t| t.genres));
                }
            },
        );
    }

    fn genres_found(&mut self, id: i64, genres: Vec<String>) {
        let Some(record) = self.records.get_mut(&id) else { return };
        record.found_genres = Some(genres);
        self.save_record(id);
        if self.reading.as_ref().is_some_and(|r| r.series == id) {
            self.play_for_reading();
        }
    }

    pub fn pick_genres(&mut self, of: Of) {
        self.menu = None;
        self.tagging = Some(Tagging { of, name: TextEdit::new("") });
    }

    /// The genres that were picked for something by hand.
    pub fn picked_genres(&self, of: Of) -> &[String] {
        match of {
            Of::Playlist(id) => self.music.playlist(id).map_or(&[], |p| &p.genres),
            Of::Series(id) => self.record(id).map_or(&[], |r| &r.genres),
        }
    }

    /// The genres to pick from: those of the series here, the most common first, then others.
    pub fn genres_to_pick(&self) -> Vec<String> {
        let mut counts: HashMap<String, usize> = HashMap::new();
        for record in self.records.values().filter(|r| r.is_kept()) {
            genres_of(record).into_iter().for_each(|g| *counts.entry(g).or_default() += 1);
        }
        let picked = self.music.saved.playlists.iter().flat_map(|p| &p.genres);
        for genre in COMMON.iter().map(|g| g.to_string()).chain(picked.cloned()) {
            counts.entry(genre).or_default();
        }
        let find = self.tagging.as_ref().map_or(String::new(), |t| plain(&t.name.text));
        let mut all: Vec<(String, usize)> = counts.into_iter().filter(|(g, _)| g.contains(&find)).collect();
        all.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        all.into_iter().map(|(genre, _)| genre).collect()
    }

    pub fn toggle_genre(&mut self, of: Of, genre: &str) {
        let genre = plain(genre);
        if genre.is_empty() {
            return;
        }
        let flip = |all: &mut Vec<String>| match all.iter().position(|g| *g == genre) {
            Some(at) => drop(all.remove(at)),
            None => all.push(genre),
        };
        match of {
            Of::Playlist(id) => self.change_playlist(id, |p| flip(&mut p.genres)),
            Of::Series(id) => {
                let Some(record) = self.records.get_mut(&id) else { return };
                flip(&mut record.genres);
                self.save_record(id);
            }
        }
    }

    /// Adds the genre that was typed, whether or not any series has it.
    pub fn genre_typed(&mut self) {
        let Some(tagging) = &mut self.tagging else { return };
        let (of, genre) = (tagging.of, plain(&tagging.name.text));
        tagging.name = TextEdit::new("");
        if !self.picked_genres(of).contains(&genre) {
            self.toggle_genre(of, &genre);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Manga, Tag};

    fn series(tags: &[&str]) -> Record {
        let tags = tags.iter().map(|t| Tag { title: t.to_string(), key: t.to_string() }).collect();
        Record::new(Manga { id: 1, tags, ..Default::default() })
    }

    fn list(id: u64, genres: &[&str]) -> Playlist {
        let genres = genres.iter().map(|g| g.to_string()).collect();
        Playlist { id, name: format!("P{id}"), genres, songs: vec!["a".into()], ..Default::default() }
    }

    #[test]
    fn genres_are_the_same_however_they_are_written() {
        for (written, genre) in [
            ("theme:school_life", "school life"),
            ("School", "school life"),
            ("Sci-Fi", "sci-fi"),
            ("Science Fiction", "sci-fi"),
            (" Slice  of Life ", "slice of life"),
            ("Боевик", "action"),
        ] {
            assert_eq!(plain(written), genre);
            assert_eq!(plain(genre), genre, "the plain form stays as it is");
        }
        assert!(COMMON.iter().chain(&BROAD).chain(&FORMS).all(|g| plain(g) == *g));
        assert_eq!(shown("sci-fi"), "Sci-fi");
    }

    #[test]
    fn the_telling_genre_decides() {
        let mut s = State::empty();
        s.music.saved.playlists =
            vec![list(1, &["action", "shounen"]), list(2, &["fantasy", "adventure"]), list(3, &["horror"])];
        let pick = |s: &State, tags: &[&str]| s.playlist_by_genre(&series(tags)).map(|(p, _)| p.id);
        assert_eq!(pick(&s, &["Action", "Fantasy", "Adventure"]), Some(2));
        assert_eq!(pick(&s, &["Action", "Fantasy", "Adventure", "Horror"]), Some(3));
        assert_eq!(pick(&s, &["Action", "Fantasy"]), Some(1), "the first of two as good");
        assert_eq!(pick(&s, &["Cooking"]), None);
        s.music.saved.playlists[2].songs.clear();
        assert_eq!(pick(&s, &["Horror"]), None, "one without songs doesn't count");
    }

    #[test]
    fn own_genres_are_added_and_taken_off() {
        let mut s = State::empty();
        s.records.insert(1, series(&["Action"]));
        s.music.saved.playlists = vec![list(1, &[])];
        for of in [Of::Playlist(1), Of::Series(1)] {
            s.pick_genres(of);
            for _ in 0..2 {
                s.tagging.as_mut().unwrap().name = TextEdit::new("Tower Climbing");
                s.genre_typed();
            }
            assert_eq!(s.picked_genres(of), ["tower climbing"], "typing it twice doesn't take it off");
        }
        assert_eq!(s.playlist_by_genre(&s.records[&1]).unwrap().0.id, 1);
        assert!(s.records[&1].is_kept(), "what was added by hand isn't lost");
        s.toggle_genre(Of::Series(1), "tower climbing");
        assert!(s.playlist_by_genre(&s.records[&1]).is_none());
    }

    #[test]
    fn genres_from_elsewhere_count_too() {
        let mut s = State::empty();
        s.records.insert(1, series(&["Manhwa"]));
        s.music.saved.playlists = vec![list(1, &["horror"])];
        s.genres_found(1, vec!["Horror".into()]);
        assert_eq!(s.playlist_by_genre(&s.records[&1]).unwrap().1, ["horror"]);
    }
}
