//! What to read next: AniList is asked what else people like who liked the series that are read
//! most here, and what several of those lead to comes first.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::anilist::{self, Medium, Title};
use crate::app::State;
use crate::cache::now_ms;
use crate::genres::plain;
use crate::model::plain_title;
use crate::store::Record;

const DAY_MS: u64 = 86_400_000;
/// How old suggestions get before new ones are looked for.
const FRESH_DAYS: u64 = 3;
/// How many series are asked about. AniList is asked one or two questions for each.
const ASKED: usize = 10;
const KEPT: usize = 40;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Suggestion {
    pub title: Title,
    /// The series it was mostly suggested for.
    pub because: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Suggestions {
    pub at: u64,
    pub list: Vec<Suggestion>,
    /// Titles the reader doesn't want to see, by their AniList ids.
    pub hidden: Vec<i64>,
}

/// A series that is read here, and how much it says about what the reader likes.
#[derive(Clone, Debug)]
struct Liked {
    title: String,
    names: Vec<String>,
    weight: f64,
}

/// A name with everything taken out that sites write differently.
pub fn bare(name: &str) -> String {
    plain_title(name).replace(' ', "")
}

fn names_of(record: &Record) -> impl Iterator<Item = &String> {
    std::iter::once(&record.manga.title).chain(&record.manga.alt_titles)
}

/// Many chapters say a lot, and so does having read them lately.
fn weight(record: &Record, now: u64) -> f64 {
    let days = record.last.as_ref().map_or(90.0, |p| now.saturating_sub(p.at) as f64 / DAY_MS as f64);
    (1.0 + record.read.len() as f64).ln() * 0.5f64.powf(days / 60.0)
}

/// Puts what was found for each series together, the best first.
fn rank(
    found: Vec<(Liked, Vec<Title>)>,
    known: &HashSet<String>,
    hidden: &[i64],
    genres: &[String],
    adult: bool,
) -> Vec<Suggestion> {
    struct Tally {
        title: Title,
        score: f64,
        most: f64,
        because: String,
    }
    let mut all: HashMap<i64, Tally> = HashMap::new();
    for (liked, titles) in found {
        for (place, title) in titles.into_iter().enumerate() {
            let unwanted = hidden.contains(&title.id)
                || (title.adult && !adult)
                || title.medium != Medium::Manga
                || title.format == "NOVEL"
                || title.names.iter().any(|name| known.contains(&bare(name)));
            if unwanted {
                continue;
            }
            // The further down people put it, the less it says.
            let score = liked.weight / (1.0 + place as f64 * 0.2);
            let tally = all.entry(title.id).or_insert_with(|| Tally {
                title,
                score: 0.0,
                most: 0.0,
                because: String::new(),
            });
            tally.score += score;
            if score > tally.most {
                (tally.most, tally.because) = (score, liked.title.clone());
            }
        }
    }
    let mut all: Vec<Tally> = all.into_values().collect();
    for tally in &mut all {
        let own = &tally.title.genres;
        let shared = own.iter().filter(|g| genres.contains(&plain(g))).count();
        tally.score *= 1.0 + shared as f64 / own.len().max(1) as f64;
    }
    all.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.title.id.cmp(&b.title.id)));
    all.truncate(KEPT);
    all.into_iter().map(|t| Suggestion { title: t.title, because: t.because }).collect()
}

impl State {
    /// The series to ask about, those that say most first.
    fn liked(&self) -> Vec<Liked> {
        let now = now_ms();
        let read = self.read_series().filter(|r| !r.read.is_empty() || r.last.is_some());
        let mut all: Vec<Liked> = read
            .map(|r| Liked {
                title: r.manga.title.clone(),
                names: names_of(r).cloned().collect(),
                weight: weight(r, now).max(0.01),
            })
            .collect();
        all.sort_by(|a, b| b.weight.total_cmp(&a.weight).then_with(|| a.title.cmp(&b.title)));
        // The same series may be read on more than one source.
        let mut seen = HashSet::new();
        all.retain(|l| seen.insert(bare(&l.title)));
        all.truncate(ASKED);
        all
    }

    pub fn suggest_if_due(&mut self) {
        if now_ms().saturating_sub(self.suggestions.at) > FRESH_DAYS * DAY_MS {
            self.suggest(false);
        }
    }

    pub fn suggest(&mut self, asked: bool) {
        let liked = self.liked();
        if self.suggesting || self.handle.is_none() || liked.is_empty() {
            return;
        }
        self.suggesting = true;
        self.task(
            move |_| {
                let mut found = Vec::new();
                let mut trouble = None;
                for mut liked in liked {
                    match anilist::find(Medium::Manga, &liked.names) {
                        Ok(title) => {
                            let title = title.unwrap_or_default();
                            // Another series may lead back to it under a name its site doesn't tell.
                            liked.names.extend(title.names);
                            found.push((liked, title.similar));
                        }
                        // Without a connection the others fail the same way.
                        Err(e) => {
                            trouble = Some(e);
                            break;
                        }
                    }
                }
                (found, trouble)
            },
            move |s, (found, trouble)| {
                s.suggesting = false;
                if let Some(e) = trouble {
                    if asked {
                        s.say(e.message);
                    }
                    // A few answers would push out the good list there already is.
                    if found.is_empty() || !s.suggestions.list.is_empty() {
                        return;
                    }
                }
                s.suggested(found);
            },
        );
    }

    fn suggested(&mut self, found: Vec<(Liked, Vec<Title>)>) {
        let kept = self.records.values().filter(|r| r.is_kept());
        let names = kept.flat_map(names_of).chain(found.iter().flat_map(|(liked, _)| &liked.names));
        let known = names.map(|name| bare(name)).filter(|name| !name.is_empty()).collect();
        let genres: Vec<String> = self.totals().genres.into_iter().take(6).map(|(genre, _)| genre).collect();
        self.suggestions.list = rank(found, &known, &self.suggestions.hidden, &genres, self.settings.adult);
        self.suggestions.at = now_ms();
        self.save_suggestions();
    }

    /// Takes a title out of the suggestions for good.
    pub fn hide_suggestion(&mut self, id: i64) {
        self.suggestions.list.retain(|s| s.title.id != id);
        self.suggestions.hidden.push(id);
        self.save_suggestions();
        self.say("It won't be suggested again");
    }

    fn save_suggestions(&self) {
        self.store.save("suggestions.json", &self.suggestions);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Manga;
    use crate::store::Place;

    fn liked(title: &str, weight: f64) -> Liked {
        Liked { title: title.into(), names: vec![title.into()], weight }
    }

    fn title(id: i64, name: &str) -> Title {
        Title { id, medium: Medium::Manga, title: name.into(), names: vec![name.into()], ..Default::default() }
    }

    fn ids(list: &[Suggestion]) -> Vec<i64> {
        list.iter().map(|s| s.title.id).collect()
    }

    #[test]
    fn what_several_series_lead_to_comes_first() {
        let found = vec![
            (liked("A", 2.0), vec![title(1, "One"), title(2, "Two")]),
            (liked("B", 1.5), vec![title(2, "Two"), title(3, "Three")]),
        ];
        let list = rank(found, &HashSet::new(), &[], &[], false);
        assert_eq!(ids(&list), [2, 1, 3]);
        assert_eq!((list[0].because.as_str(), list[1].because.as_str()), ("A", "A"));
    }

    #[test]
    fn known_hidden_and_unsuitable_titles_are_left_out() {
        let mut adult = title(4, "Four");
        adult.adult = true;
        let mut novel = title(5, "Five");
        novel.format = "NOVEL".into();
        let titles = vec![title(1, "Solo Leveling"), title(2, "Two"), title(3, "Three"), adult, novel];
        let known = HashSet::from([bare("solo-leveling!")]);
        let list = rank(vec![(liked("A", 1.0), titles)], &known, &[2], &[], false);
        assert_eq!(ids(&list), [3]);
    }

    #[test]
    fn genres_that_are_read_count() {
        let mut fits = title(2, "Two");
        fits.genres = vec!["Action".into()];
        let list = rank(vec![(liked("A", 1.0), vec![title(1, "One"), fits])], &HashSet::new(), &[], &["action".into()], false);
        assert_eq!(ids(&list), [2, 1]);
    }

    #[test]
    fn what_is_read_much_and_lately_is_asked_about_first() {
        let mut s = State::empty();
        for (id, read, days) in [(1, 5, 0), (2, 200, 1), (3, 200, 400)] {
            let id = s.remember(Manga { id, title: format!("T{id}"), ..Default::default() });
            let record = s.records.get_mut(&id).unwrap();
            record.read = (0..read).collect();
            record.last = Some(Place { at: now_ms() - days * DAY_MS, ..Default::default() });
        }
        let order: Vec<String> = s.liked().into_iter().map(|l| l.title).collect();
        assert_eq!(order, ["T2", "T1", "T3"]);
        let mut asked = liked("T2", 1.0);
        asked.names.push("The Second".into());
        s.suggested(vec![(asked, vec![title(9, "T1"), title(7, "The second!"), title(8, "New")])]);
        assert_eq!(ids(&s.suggestions.list), [8]);
        s.hide_suggestion(8);
        assert!(s.suggestions.list.is_empty() && s.suggestions.hidden == [8]);
    }
}
