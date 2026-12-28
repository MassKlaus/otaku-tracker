//! Anime: what is popular, a list of what is being watched and how far, and where each can be
//! watched.

use std::collections::HashMap;

use rune::TextEdit;
use serde::{Deserialize, Serialize};

use crate::anilist::{self, Medium, Title};
use crate::app::{Screen, State};
use crate::bridge::Trouble;
use crate::cache::now_ms;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Watch {
    #[default]
    Watching,
    Planned,
    Finished,
    Dropped,
}

impl Watch {
    pub const ALL: [Watch; 4] = [Watch::Watching, Watch::Planned, Watch::Finished, Watch::Dropped];

    pub fn label(self) -> &'static str {
        match self {
            Watch::Watching => "Watching",
            Watch::Planned => "Planned",
            Watch::Finished => "Finished",
            Watch::Dropped => "Dropped",
        }
    }
}

/// An anime on the person's own list.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Watched {
    pub title: Title,
    pub state: Watch,
    /// Episodes seen.
    pub seen: u32,
    pub at: u64,
}

#[derive(Default)]
pub struct Anime {
    pub list: Vec<Watched>,
    pub query: TextEdit,
    /// The words the results are for; empty when they are what is trending.
    pub shown_for: String,
    pub results: Vec<Title>,
    pub loading: bool,
    pub trouble: Option<Trouble>,
    /// Everything known about the titles that were opened.
    pub details: HashMap<i64, Title>,
    pub detail_trouble: Option<Trouble>,
    asked: u64,
}

impl Anime {
    pub fn with_list(list: Vec<Watched>) -> Self {
        Anime { list, ..Default::default() }
    }

    pub fn entry(&self, id: i64) -> Option<&Watched> {
        self.list.iter().find(|w| w.title.id == id)
    }

    /// The best description at hand of a title.
    pub fn title(&self, id: i64) -> Option<&Title> {
        self.details
            .get(&id)
            .or_else(|| self.results.iter().find(|t| t.id == id))
            .or_else(|| self.entry(id).map(|w| &w.title))
    }
}

impl State {
    pub fn load_trending(&mut self) {
        if self.anime.results.is_empty() && !self.anime.loading {
            self.search_anime();
        }
    }

    /// Looks up what is in the anime search field, or what is trending when it is empty.
    pub fn search_anime(&mut self) {
        let words = self.anime.query.text.trim().to_string();
        let asked = self.next_id();
        self.anime.asked = asked;
        self.anime.loading = true;
        self.anime.trouble = None;
        let query = words.clone();
        self.task(
            move |_| match query.as_str() {
                "" => anilist::trending(Medium::Anime),
                words => anilist::search(Medium::Anime, words),
            },
            move |s, answer| {
                if s.anime.asked != asked {
                    return;
                }
                s.anime.loading = false;
                s.anime.shown_for = words;
                match answer {
                    Ok(titles) => s.anime.results = titles,
                    Err(e) => s.anime.trouble = Some(e),
                }
            },
        );
    }

    /// Opens an anime's page. A manga or novel is searched for in the sources instead.
    pub fn open_title(&mut self, title: Title) {
        if title.medium == Medium::Manga {
            self.search_for(&title.title);
            return;
        }
        let id = title.id;
        self.anime.details.entry(id).or_insert(title);
        self.go(Screen::Title(id));
        self.load_title(id);
    }

    pub fn load_title(&mut self, id: i64) {
        self.anime.detail_trouble = None;
        self.task(
            move |_| anilist::details(id),
            move |s, answer| match answer {
                Ok(title) => {
                    if let Some(entry) = s.anime.list.iter_mut().find(|w| w.title.id == id) {
                        entry.title = brief(&title);
                        s.save_anime();
                    }
                    s.anime.details.insert(id, title);
                }
                Err(e) if s.screen == Screen::Title(id) => s.anime.detail_trouble = Some(e),
                Err(_) => {}
            },
        );
    }

    pub fn set_watch(&mut self, id: i64, state: Option<Watch>) {
        let Some(title) = self.anime.title(id).map(brief) else { return };
        match state {
            None => self.anime.list.retain(|w| w.title.id != id),
            Some(state) => {
                let count = title.count;
                let entry = match self.anime.list.iter_mut().position(|w| w.title.id == id) {
                    Some(at) => &mut self.anime.list[at],
                    None => {
                        self.anime.list.push(Watched { title, ..Default::default() });
                        self.anime.list.last_mut().expect("it was just added")
                    }
                };
                entry.state = state;
                entry.at = now_ms();
                if state == Watch::Finished && count > 0 {
                    entry.seen = count;
                }
            }
        }
        self.save_anime();
    }

    /// Moves the count of episodes seen, and the title along with it.
    pub fn watch_episodes(&mut self, id: i64, by: i32) {
        if self.anime.entry(id).is_none() {
            self.set_watch(id, Some(Watch::Watching));
        }
        let Some(entry) = self.anime.list.iter_mut().find(|w| w.title.id == id) else { return };
        let most = if entry.title.count > 0 { entry.title.count } else { u32::MAX };
        entry.seen = entry.seen.saturating_add_signed(by).min(most);
        entry.at = now_ms();
        if entry.seen == most {
            entry.state = Watch::Finished;
        } else if by > 0 || entry.state == Watch::Finished {
            entry.state = Watch::Watching;
        }
        self.save_anime();
    }

    fn save_anime(&self) {
        self.store.save("anime.json", &self.anime.list);
    }
}

/// A title without the long lists only its own page shows.
fn brief(title: &Title) -> Title {
    Title { relations: Vec::new(), similar: Vec::new(), description: String::new(), ..title.clone() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn episodes_move_a_title_along() {
        let mut s = State::empty();
        s.anime.results = vec![Title { id: 1, count: 2, ..Default::default() }];
        s.watch_episodes(1, 1);
        assert_eq!((s.anime.entry(1).unwrap().seen, s.anime.entry(1).unwrap().state), (1, Watch::Watching));
        s.watch_episodes(1, 1);
        s.watch_episodes(1, 1);
        assert_eq!((s.anime.entry(1).unwrap().seen, s.anime.entry(1).unwrap().state), (2, Watch::Finished));
        s.watch_episodes(1, -1);
        assert_eq!(s.anime.entry(1).unwrap().state, Watch::Watching);
        s.set_watch(1, None);
        assert!(s.anime.list.is_empty());
    }

    #[test]
    fn a_manga_is_looked_for_in_the_sources() {
        let mut s = State::empty();
        s.open_title(Title { medium: Medium::Manga, title: "Frieren".into(), ..Default::default() });
        assert_eq!(s.screen, Screen::Browse);
        assert_eq!(s.query.text, "Frieren");
    }
}
