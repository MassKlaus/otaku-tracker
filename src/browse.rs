//! Finding things to read: one source's lists, a search through many sources at once, and the
//! same series on other sources.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use rune::TextEdit;

use crate::anilist::{self, Medium, Title};
use crate::app::{Engine, Screen, State};
use crate::bridge::{Bridge, Filters, Listing, Query, SourceOption, Trouble};
use crate::cache::now_ms;
use crate::model::{Manga, likeness, series_likeness};

/// How many sources are asked at the same time.
const AT_ONCE: usize = 8;

/// Two series this alike are taken for the same one.
const SAME: f64 = 0.8;

/// One source's series, a page at a time.
pub struct Feed {
    pub id: u64,
    pub source: String,
    pub query: Query,
    /// The words in its search field, which count once they are submitted.
    pub words: TextEdit,
    pub items: Vec<Manga>,
    /// The series that came but aren't shown, being for adults.
    hidden: HashSet<i64>,
    pub next: usize,
    pub loading: bool,
    pub done: bool,
    pub trouble: Option<Trouble>,
    pub filters: Option<Filters>,
    pub show_tags: bool,
    /// The source's own settings, once asked for.
    pub options: Option<Vec<SourceOption>>,
    pub option_edit: Option<(String, TextEdit)>,
}

/// What one source said to a search.
#[derive(Clone, Debug, PartialEq)]
pub enum Hits {
    Waiting,
    Found(Vec<Manga>),
    Failed(Trouble),
}

pub struct Search {
    pub id: u64,
    pub words: String,
    pub results: Vec<(String, Hits)>,
    pub cancel: Arc<AtomicBool>,
}

impl Search {
    pub fn waiting(&self) -> usize {
        self.results.iter().filter(|(_, hits)| *hits == Hits::Waiting).count()
    }
}

impl Drop for Search {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// The same series on another source.
#[derive(Clone, Debug, PartialEq)]
pub struct Match {
    pub manga: Manga,
    pub likeness: f64,
    /// The highest chapter number it has.
    pub latest: f64,
    /// How many different chapters it has; several teams may have done the same one.
    pub chapters: usize,
    /// It has no chapters in the languages that were picked.
    pub foreign: bool,
}

impl Match {
    pub fn new(manga: Manga, likeness: f64) -> Match {
        Match { latest: 0.0, chapters: 0, foreign: false, likeness, manga }
    }

    /// Counts the chapters in the best of some languages, or all of them where a site doesn't
    /// say what language they are in.
    fn counted(mut self, languages: &[String], foreign: bool) -> Match {
        let branch = self.manga.branch_in(languages);
        let chapters = self.manga.chapters.iter().filter(|c| branch.as_ref().is_none_or(|b| c.branch == *b));
        let mut numbers: Vec<f64> = chapters.map(|c| c.real_number()).collect();
        numbers.sort_by(f64::total_cmp);
        // One chapter far past all others is a slip of whoever uploaded it.
        if matches!(numbers[..], [.., before, last] if numbers.len() > 20 && last - before > 10.0) {
            numbers.pop();
        }
        self.latest = numbers.last().copied().unwrap_or_default();
        numbers.dedup_by_key(|n| n.floor() as i64);
        self.chapters = numbers.len();
        self.foreign = foreign;
        self
    }

    /// Whether so many chapters are missing that it is no replacement. Sites that number their
    /// chapters oddly, from 10000 for a second season, look like this too.
    pub fn has_gaps(&self) -> bool {
        self.chapters > 0 && (self.chapters as f64) < self.latest * 0.6
    }

    /// Best first: ones that can be read, complete ones, then the furthest along.
    fn rank(&self, other: &Match) -> std::cmp::Ordering {
        (self.chapters == 0)
            .cmp(&(other.chapters == 0))
            .then(self.foreign.cmp(&other.foreign))
            .then(self.has_gaps().cmp(&other.has_gaps()))
            .then(other.latest.total_cmp(&self.latest))
            .then(other.chapters.cmp(&self.chapters))
    }
}

pub struct Alternatives {
    pub id: u64,
    pub of: i64,
    pub matches: Vec<Match>,
    pub asked: usize,
    pub answered: usize,
    /// What the source itself thinks is like it.
    pub related: Vec<Manga>,
    /// What AniList knows about it, with recommendations and adaptations.
    pub about: Option<Title>,
    pub searching: bool,
    pub cancel: Arc<AtomicBool>,
}

impl Drop for Alternatives {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl State {
    // --- one source ----------------------------------------------------------------------------

    pub fn open_source(&mut self, name: &str) {
        self.go(Screen::Source(name.to_string()));
    }

    pub fn open_feed(&mut self, source: &str, query: Query) {
        let id = self.next_id();
        let old = self.feed.take().filter(|f| f.source == source);
        let (filters, show_tags, options) =
            old.map_or((None, false, None), |f| (f.filters, f.show_tags, f.options));
        let asks_filters = filters.is_none();
        self.feed = Some(Feed {
            id,
            source: source.to_string(),
            words: TextEdit::new(&query.text),
            query,
            items: Vec::new(),
            hidden: HashSet::new(),
            next: 0,
            loading: false,
            done: false,
            trouble: None,
            filters,
            show_tags,
            options,
            option_edit: None,
        });
        self.load_more();
        if asks_filters {
            let name = source.to_string();
            self.task(
                move |b| b.filters(&name),
                move |s, answer| {
                    if let (Some(feed), Ok(filters)) = (s.feed.as_mut().filter(|f| f.id == id), answer) {
                        feed.filters = Some(filters);
                    }
                },
            );
        }
    }

    /// Changes what the open source is asked for.
    pub fn refine_feed(&mut self, change: impl FnOnce(&mut Query)) {
        let Some(feed) = &self.feed else { return };
        let (source, mut query) = (feed.source.clone(), feed.query.clone());
        change(&mut query);
        self.open_feed(&source, query);
    }

    pub fn load_more(&mut self) {
        let Some(feed) = self.feed.as_mut().filter(|f| !f.loading && !f.done) else { return };
        feed.loading = true;
        feed.trouble = None;
        let (id, source, query, offset) = (feed.id, feed.source.clone(), feed.query.clone(), feed.next);
        let source_name = source.clone();
        self.task(
            move |b| b.list(&source, &query, offset),
            move |s, answer| {
                let adult = s.shows_adult(&source_name);
                let Some(feed) = s.feed.as_mut().filter(|f| f.id == id) else { return };
                let source = feed.source.clone();
                feed.loading = false;
                match answer {
                    Ok(listing) => {
                        feed.take(listing, adult);
                        let more = feed.items.is_empty() && !feed.done;
                        s.note_health(&source, None);
                        if more {
                            s.load_more();
                        }
                    }
                    Err(e) => {
                        feed.trouble = Some(e.clone());
                        s.note_health(&source, Some(&e));
                    }
                }
            },
        );
    }

    /// Asks again for a list that failed because the sources weren't up yet.
    pub fn refresh_stale_feed(&mut self) {
        if self.feed.as_ref().is_some_and(|f| f.trouble.is_some()) {
            self.refine_feed(|_| {});
        }
    }

    pub fn load_source_options(&mut self) {
        let Some(feed) = &mut self.feed else { return };
        if feed.options.take().is_some() {
            return;
        }
        let (id, source) = (feed.id, feed.source.clone());
        self.task(move |b| b.config(&source), move |s, answer| s.options_arrived(id, answer));
    }

    pub fn set_source_option(&mut self, key: String, value: String) {
        let Some(feed) = &mut self.feed else { return };
        feed.option_edit = None;
        let (id, source) = (feed.id, feed.source.clone());
        self.task(
            move |b| b.configure(&source, &key, value.trim()),
            move |s, answer| {
                let went_well = answer.is_ok();
                s.options_arrived(id, answer);
                if went_well {
                    s.refine_feed(|_| {});
                }
            },
        );
    }

    fn options_arrived(&mut self, id: u64, answer: Result<Vec<SourceOption>, Trouble>) {
        match answer {
            Ok(options) => {
                if let Some(feed) = self.feed.as_mut().filter(|f| f.id == id) {
                    feed.options = Some(options);
                }
            }
            Err(e) => self.say(e.message),
        }
    }

    /// Opens a series that is in some list.
    pub fn open_found(&mut self, manga: Manga) {
        let id = self.remember(manga);
        self.open_series(id);
    }

    // --- all sources ---------------------------------------------------------------------------

    /// The sources a search goes to: the pinned ones, or all that are shown.
    fn searched_sources(&self, everywhere: bool) -> Vec<String> {
        let pinned = self.settings.pinned.iter().filter(|p| self.source(p).is_some()).cloned();
        let mut names: Vec<String> = pinned.collect();
        if everywhere || names.is_empty() {
            let rest = self.sources.iter().filter(|s| self.shows(s) && !s.broken);
            let rest = rest.filter(|s| !names.contains(&s.name) && !self.is_ailing(&s.name));
            let rest: Vec<String> = rest.map(|s| s.name.clone()).collect();
            names.extend(rest);
        }
        names
    }

    pub fn start_search(&mut self) {
        let words = self.query.text.trim().to_string();
        if words.is_empty() {
            self.search = None;
            return;
        }
        if words.starts_with("https://") || words.starts_with("http://") {
            self.open_address(words);
            return;
        }
        if self.engine != Engine::Ready {
            self.say("The sources are still starting. Try again in a moment");
            return;
        }
        self.settings.searches.retain(|w| !w.eq_ignore_ascii_case(&words));
        self.settings.searches.insert(0, words.clone());
        self.settings.searches.truncate(8);
        self.save_settings();
        let names = self.searched_sources(self.everywhere);
        let id = self.next_id();
        let cancel = Arc::new(AtomicBool::new(false));
        self.search = Some(Search {
            id,
            words: words.clone(),
            results: names.iter().map(|n| (n.clone(), Hits::Waiting)).collect(),
            cancel: Arc::clone(&cancel),
        });
        self.ask_sources(names, cancel, move |b, source| {
            let query = Query { text: words.clone(), ..Default::default() };
            b.list(source, &query, 0)
        }, move |s, source, answer| {
            s.note_health(&source, answer.as_ref().err());
            let adult = s.shows_adult(&source);
            let Some(search) = s.search.as_mut().filter(|f| f.id == id) else { return };
            let words = search.words.clone();
            let Some(slot) = search.results.iter_mut().find(|(name, _)| *name == source) else { return };
            slot.1 = match answer {
                Ok(mut listing) => {
                    listing.items.retain(|m| adult || !m.nsfw);
                    Hits::Found(best_first(&words, listing.items))
                }
                Err(e) => Hits::Failed(e),
            };
        });
    }

    /// Asks each source something, a few at a time, and reports each answer as it comes.
    fn ask_sources<T: Send + 'static>(
        &self,
        names: Vec<String>,
        cancel: Arc<AtomicBool>,
        ask: impl Fn(&Bridge, &str) -> T + Send + Sync + 'static,
        then: impl Fn(&mut State, String, T) + Send + Sync + 'static,
    ) {
        let Some(handle) = self.handle.clone() else { return };
        let bridge = self.bridge.clone();
        let then = Arc::new(then);
        std::thread::spawn(move || {
            let next = AtomicUsize::new(0);
            std::thread::scope(|scope| {
                for _ in 0..AT_ONCE.min(names.len()) {
                    scope.spawn(|| {
                        while !cancel.load(Ordering::Relaxed) {
                            let Some(name) = names.get(next.fetch_add(1, Ordering::Relaxed)) else { break };
                            let answer = ask(&bridge, name);
                            let (then, name) = (Arc::clone(&then), name.clone());
                            handle.update(move |s: &mut State, _| then(s, name, answer));
                        }
                    });
                }
            });
        });
    }

    /// Opens a series by the address of its page.
    fn open_address(&mut self, url: String) {
        self.say("Looking up that address…");
        self.task(
            move |b| b.resolve(&url),
            |s, answer| match answer {
                Ok(Some(manga)) => {
                    s.note = None;
                    s.query.replace_text("");
                    s.open_found(manga);
                }
                Ok(None) => s.say("No source reads that address"),
                Err(e) => s.say(e.message),
            },
        );
    }

    /// Searches all sources for a title from somewhere else, such as AniList.
    pub fn search_for(&mut self, words: &str) {
        self.query.replace_text(words);
        self.go(Screen::Browse);
        self.start_search();
    }

    // --- the same series elsewhere -------------------------------------------------------------

    pub fn find_alternatives(&mut self, of: i64) {
        let Some(manga) = self.record(of).map(|r| r.manga.seed()) else { return };
        let id = self.next_id();
        let cancel = Arc::new(AtomicBool::new(false));
        let names: Vec<String> =
            self.searched_sources(true).into_iter().filter(|n| *n != manga.source).collect();
        self.alternatives = Some(Alternatives {
            id,
            of,
            matches: Vec::new(),
            asked: names.len(),
            answered: 0,
            related: Vec::new(),
            about: None,
            searching: true,
            cancel: Arc::clone(&cancel),
        });
        let theirs = manga.clone();
        self.task(
            move |b| b.related(&theirs),
            move |s, answer| {
                let adult = s.settings.adult;
                if let (Some(found), Ok(mut items)) = (s.alternatives_of(id), answer) {
                    items.retain(|m| adult || !m.nsfw);
                    found.related = items;
                }
            },
        );
        // AniList knows the other names a series goes by, so it is asked before the sources are.
        self.task(
            {
                let mut titles = vec![manga.title.clone()];
                titles.extend(manga.alt_titles.iter().cloned());
                move |_| anilist::find(Medium::Manga, &titles).ok().flatten()
            },
            move |s, about| {
                let mut manga = manga;
                if let Some(about) = &about {
                    let new = about.names.iter().filter(|n| !manga.alt_titles.contains(n));
                    let new: Vec<String> = new.cloned().collect();
                    manga.alt_titles.extend(new);
                }
                let Some(found) = s.alternatives_of(id) else { return };
                let other_name = about.as_ref().map(|a| a.title.clone());
                found.about = about;
                s.search_same(id, manga, other_name, names, cancel);
            },
        );
    }

    fn alternatives_of(&mut self, id: u64) -> Option<&mut Alternatives> {
        self.alternatives.as_mut().filter(|a| a.id == id)
    }

    fn search_same(
        &mut self,
        id: u64,
        manga: Manga,
        other_name: Option<String>,
        names: Vec<String>,
        cancel: Arc<AtomicBool>,
    ) {
        if names.is_empty() {
            if let Some(found) = self.alternatives_of(id) {
                found.searching = false;
            }
            return;
        }
        let words = search_words(&manga, other_name.as_deref());
        let gone = Arc::clone(&cancel);
        self.ask_sources(
            names,
            cancel,
            move |b, source| {
                let mut trouble = None;
                for words in &words {
                    if gone.load(Ordering::Relaxed) {
                        return Err(Trouble::cancelled());
                    }
                    let query = Query { text: words.clone(), ..Default::default() };
                    match b.list(source, &query, 0) {
                        Ok(listing) => {
                            if let Some(found) = closest(&manga, listing.items) {
                                // Its chapters say whether it is worth switching to.
                                let full = b.details(&found.manga).unwrap_or(found.manga);
                                return Ok(Some(Match::new(full, found.likeness)));
                            }
                        }
                        Err(e) => {
                            trouble = Some(e);
                            break;
                        }
                    }
                }
                trouble.map_or(Ok(None), Err)
            },
            move |s, source, answer| {
                s.note_health(&source, answer.as_ref().err());
                let answer = answer.map(|found| {
                    found.map(|m| {
                        let foreign = s.is_foreign(&m.manga);
                        m.counted(&s.settings.languages, foreign)
                    })
                });
                let Some(found) = s.alternatives_of(id) else { return };
                found.answered += 1;
                found.searching = found.answered < found.asked;
                if let Ok(Some(new)) = answer {
                    found.matches.push(new);
                    found.matches.sort_by(Match::rank);
                }
            },
        );
    }

    /// Reads a series on another source from now on, with everything that was read marked there.
    pub fn switch_to(&mut self, from: i64, to: Manga) {
        let Some(old) = self.records.get(&from).cloned() else { return };
        let id = self.remember(to.clone());
        let Some(new) = self.records.get_mut(&id) else { return };
        if !to.chapters.is_empty() {
            new.absorb(to, now_ms());
        }
        old.migrate_to(new);
        new.fresh.clear();
        if let Some(old) = self.records.get_mut(&from) {
            old.in_library = false;
            old.last = None;
        }
        self.save_record(from);
        self.save_record(id);
        // Going back should not lead to the series that was just left.
        self.trail.retain(|s| *s != Screen::Series(from));
        self.screen = Screen::Series(id);
        let source = self.records.get(&id).map(|r| r.manga.source.clone()).unwrap_or_default();
        self.say(format!("Now reading it on {}", self.source_title(&source)));
    }
}

impl Feed {
    fn take(&mut self, listing: Listing, adult: bool) {
        let mut any = false;
        for manga in listing.items {
            if manga.nsfw && !adult {
                any |= self.hidden.insert(manga.id);
            } else if !self.items.iter().any(|m| m.id == manga.id) {
                self.items.push(manga);
                any = true;
            }
        }
        // A site that keeps sending the same page has no more.
        self.done = !any;
        self.next = listing.next;
    }
}

/// What to search a site for: the title as it is here, then the name most other sites use.
fn search_words(manga: &Manga, other_name: Option<&str>) -> Vec<String> {
    let mut words = vec![manga.title.clone()];
    for name in other_name.into_iter().chain(manga.alt_titles.iter().map(String::as_str)) {
        let latin = name.chars().filter(|c| c.is_alphabetic()).all(|c| c.is_ascii());
        if words.len() < 3 && latin && words.iter().all(|w| likeness(w, name) < 0.95) {
            words.push(name.to_string());
        }
    }
    words
}

fn closest(ours: &Manga, items: Vec<Manga>) -> Option<Match> {
    items
        .into_iter()
        .map(|manga| {
            let likeness = series_likeness(ours, &manga);
            Match::new(manga, likeness)
        })
        .filter(|m| m.likeness >= SAME && m.manga.id != ours.id)
        .max_by(|a, b| a.likeness.total_cmp(&b.likeness))
}

/// Sites order results in their own ways; the title that was typed should come first.
fn best_first(words: &str, mut items: Vec<Manga>) -> Vec<Manga> {
    let score = |m: &Manga| {
        std::iter::once(&m.title).chain(&m.alt_titles).map(|t| likeness(words, t)).fold(0.0, f64::max)
    };
    items.sort_by(|a, b| score(b).total_cmp(&score(a)));
    items
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Chapter;
    use crate::store::{Place, Shelf};

    fn manga(id: i64, title: &str) -> Manga {
        Manga { id, title: title.into(), source: format!("S{id}"), ..Default::default() }
    }

    #[test]
    fn the_typed_title_comes_first() {
        let items = vec![manga(1, "Solo Max Level Newbie"), manga(2, "Solo Leveling")];
        assert_eq!(best_first("solo leveling", items)[0].id, 2);
    }

    #[test]
    fn only_a_close_title_is_the_same_series() {
        let ours = Manga { alt_titles: vec!["Only I Level Up".into()], ..manga(1, "Solo Leveling") };
        let found = closest(&ours, vec![manga(2, "Solo Max Level Newbie"), manga(3, "Only I Level Up")]);
        assert_eq!(found.unwrap().manga.id, 3);
        assert!(closest(&ours, vec![manga(2, "Solo Max Level Newbie")]).is_none());
    }

    #[test]
    fn other_names_are_searched_when_they_differ() {
        let ours = Manga { alt_titles: vec!["나 혼자만 레벨업".into()], ..manga(1, "Solo Leveling") };
        assert_eq!(search_words(&ours, Some("I Level Up Alone")), ["Solo Leveling", "I Level Up Alone"]);
        assert_eq!(search_words(&ours, Some("Solo leveling!")), ["Solo Leveling"]);
    }

    #[test]
    fn a_list_ends_when_nothing_new_comes() {
        let mut s = State::empty();
        s.open_feed("X", Query::default());
        let feed = s.feed.as_mut().unwrap();
        feed.take(Listing { items: vec![manga(1, "a"), manga(2, "b")], next: 2 }, false);
        assert!(!feed.done && feed.items.len() == 2);
        let adult = Manga { nsfw: true, ..manga(3, "c") };
        feed.take(Listing { items: vec![adult.clone()], next: 3 }, false);
        assert!(!feed.done && feed.items.len() == 2, "what isn't shown is still a sign of more");
        feed.take(Listing { items: vec![manga(2, "b"), adult], next: 4 }, false);
        assert!(feed.done && feed.items.len() == 2);
    }

    #[test]
    fn complete_series_come_before_ones_with_gaps() {
        let with = |numbers: &[i64]| {
            let chapter = |n: &i64| Chapter { id: *n, number: *n as f64, ..Default::default() };
            Match::new(Manga { chapters: numbers.iter().map(chapter).collect(), ..manga(1, "a") }, 1.0)
                .counted(&[], false)
        };
        let (whole, odd) = (with(&[1, 2, 3, 3]), with(&[1, 2, 10_001]));
        assert_eq!((whole.latest, whole.chapters), (3.0, 3));
        let slip = with(&(1..=30).chain([90]).collect::<Vec<_>>());
        assert_eq!((slip.latest, slip.chapters), (30.0, 30), "a mistyped number doesn't count");
        assert!(odd.has_gaps() && !whole.has_gaps() && !with(&[]).has_gaps());
        assert!(whole.rank(&odd).is_lt() && with(&[1, 2, 3, 4]).rank(&whole).is_lt());
    }

    #[test]
    fn switching_sources_keeps_what_was_read() {
        let mut s = State::empty();
        let chapters = |from: i64| -> Vec<Chapter> {
            (1..=5)
                .map(|n| Chapter {
                    id: from + n,
                    number: n as f64,
                    url: format!("/{n}"),
                    ..Default::default()
                })
                .collect()
        };
        s.remember(Manga { chapters: chapters(10), ..manga(1, "A") });
        s.set_shelf(1, Some(Shelf::Paused));
        s.mark_up_to(1, 13);
        s.records.get_mut(&1).unwrap().last =
            Some(Place { chapter: 13, number: 3.0, page: 9, pages: 10, done: true, at: 5, ..Default::default() });
        s.go(Screen::Series(1));
        s.go(Screen::Alternatives(1));
        s.switch_to(1, Manga { chapters: chapters(20), ..manga(2, "A") });
        assert_eq!(s.screen, Screen::Series(2));
        let new = s.record(2).unwrap();
        assert!(new.in_library && new.shelf == Shelf::Paused);
        assert_eq!(new.read.iter().copied().collect::<Vec<_>>(), [21, 22, 23]);
        assert_eq!(new.resume(), Some((24, 0)));
        assert!(!s.record(1).unwrap().in_library);
        s.back();
        assert_eq!(s.screen, Screen::Home);
    }
}
