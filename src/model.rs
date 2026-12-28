//! What a series, a chapter and a source are, as the bridge sends them and as the library keeps
//! them on disk.

use serde::{Deserialize, Serialize};

/// One site the app can read from.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SourceInfo {
    /// The id the parsers know it by, such as `MANGADEX`.
    pub name: String,
    pub title: String,
    /// A language code, or empty when the site has several.
    pub locale: String,
    #[serde(rename = "type")]
    pub kind: String,
    /// The parsers' own project marks it as not working.
    pub broken: bool,
    pub domain: String,
}

impl SourceInfo {
    pub fn is_adult(&self) -> bool {
        self.kind == "HENTAI"
    }

    pub fn kind_label(&self) -> &'static str {
        match self.kind.as_str() {
            "MANGA" => "Manga",
            "MANHWA" => "Manhwa",
            "MANHUA" => "Manhua",
            "COMICS" => "Comics",
            "HENTAI" => "18+",
            _ => "Other",
        }
    }

    pub fn language(&self) -> String {
        language_name(&self.locale)
    }

    pub fn home(&self) -> Option<String> {
        self.domain.contains('.').then(|| format!("https://{}/", self.domain))
    }
}

/// A language's name in English, for the codes the parsers use.
pub fn language_name(code: &str) -> String {
    let name = match code {
        "" => "Many languages",
        "en" => "English",
        "fr" => "French",
        "es" => "Spanish",
        "pt" => "Portuguese",
        "id" => "Indonesian",
        "tr" => "Turkish",
        "ar" => "Arabic",
        "vi" => "Vietnamese",
        "ru" => "Russian",
        "ja" => "Japanese",
        "zh" => "Chinese",
        "th" => "Thai",
        "it" => "Italian",
        "de" => "German",
        "pl" => "Polish",
        "uk" => "Ukrainian",
        "ko" => "Korean",
        "cs" => "Czech",
        "be" => "Belarusian",
        other => return other.to_uppercase(),
    };
    name.to_string()
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Tag {
    pub title: String,
    pub key: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Chapter {
    pub id: i64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub number: f64,
    #[serde(default)]
    pub volume: i32,
    pub url: String,
    #[serde(default)]
    pub scanlator: String,
    /// Milliseconds since the epoch, or 0 when the site doesn't say.
    #[serde(default)]
    pub date: i64,
    /// Which translation it belongs to, on sites that have several of one series.
    #[serde(default)]
    pub branch: String,
}

impl Chapter {
    /// What to call it: the site's own title, or its number.
    pub fn label(&self) -> String {
        let title = self.title.trim();
        if self.number <= 0.0 {
            return if title.is_empty() { "Chapter".to_string() } else { title.to_string() };
        }
        let number = number_label(self.number);
        if title.is_empty() {
            return if self.volume > 0 {
                format!("Vol. {} Chapter {number}", self.volume)
            } else {
                format!("Chapter {number}")
            };
        }
        if says_which(title, &number) {
            title.to_string()
        } else {
            format!("Chapter {number}: {title}")
        }
    }

    /// The number a reader would call it by. Some sources only count the chapters of the list, so
    /// a number the title states comes first.
    pub fn real_number(&self) -> f64 {
        stated_number(&self.title).unwrap_or(self.number)
    }
}

/// Whether a title already tells which chapter it is: `Ep. 12`, `#3`, `45 - The Gate`. The digits
/// of `The Long Way Down, Part 2` don't.
fn says_which(title: &str, number: &str) -> bool {
    let lower = title.to_lowercase();
    let mut words = lower.split(|c: char| !c.is_alphanumeric() && c != '#' && c != '.').peekable();
    let digit = |word: &str| word.starts_with(|c: char| c.is_ascii_digit());
    if digit(&lower) {
        return true;
    }
    while let Some(word) = words.next() {
        let name = word.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
        let counts = matches!(name, "chapter" | "chap" | "ch" | "episode" | "ep" | "issue" | "#");
        let own = word.len() > name.len() && word.ends_with(|c: char| c.is_ascii_digit());
        if word == number || counts && (own || words.peek().is_some_and(|next| digit(next))) {
            return true;
        }
    }
    false
}

/// The number in `Chapter 137` or `Ch. 1094.5`; only one the text itself calls a chapter.
pub fn stated_number(label: &str) -> Option<f64> {
    let lower = label.to_ascii_lowercase();
    let start = ["chapter", "episode", "ch.", "ep.", "#"]
        .iter()
        .find_map(|word| lower.find(word).map(|at| at + word.len()))
        .or_else(|| lower.trim_start().starts_with(|c: char| c.is_ascii_digit()).then_some(0))?;
    let rest = lower[start..].trim_start_matches([' ', '-', ':', '.', '#']);
    let end = rest
        .char_indices()
        .find(|(at, c)| !(c.is_ascii_digit() || *c == '.' && *at > 0))
        .map_or(rest.len(), |(at, _)| at);
    rest[..end].trim_end_matches('.').parse().ok()
}

pub fn number_label(n: f64) -> String {
    if n.fract().abs() < 1e-6 {
        format!("{n:.0}")
    } else {
        let text = format!("{n:.3}");
        text.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Page {
    pub id: i64,
    pub url: String,
    #[serde(default)]
    pub preview: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Manga {
    pub source: String,
    pub id: i64,
    pub title: String,
    #[serde(default)]
    pub alt_titles: Vec<String>,
    pub url: String,
    #[serde(default)]
    pub public_url: String,
    /// 0 to 1, or negative when unknown.
    #[serde(default = "unknown_rating")]
    pub rating: f64,
    #[serde(default)]
    pub nsfw: bool,
    #[serde(default)]
    pub cover: String,
    #[serde(default)]
    pub large_cover: String,
    #[serde(default)]
    pub tags: Vec<Tag>,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub authors: Vec<String>,
    #[serde(default)]
    pub description: String,
    /// Oldest first, as the parsers give them.
    #[serde(default)]
    pub chapters: Vec<Chapter>,
}

fn unknown_rating() -> f64 {
    -1.0
}

impl Manga {
    pub fn state_label(&self) -> &'static str {
        match self.state.as_str() {
            "ONGOING" => "Ongoing",
            "FINISHED" => "Completed",
            "ABANDONED" => "Dropped by its publisher",
            "PAUSED" => "On hiatus",
            "UPCOMING" => "Upcoming",
            "RESTRICTED" => "Restricted",
            _ => "",
        }
    }

    pub fn chapter(&self, id: i64) -> Option<&Chapter> {
        self.chapters.iter().find(|c| c.id == id)
    }

    /// The translations a series has, in the order they appear.
    pub fn branches(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for chapter in &self.chapters {
            if !out.contains(&chapter.branch) {
                out.push(chapter.branch.clone());
            }
        }
        out
    }

    /// The translation to show when nobody has picked one: English if there is one, else the one
    /// with the most chapters.
    pub fn default_branch(&self) -> String {
        let count = |branch: &String| self.chapters.iter().filter(|c| c.branch == *branch).count();
        let branches = self.branches();
        let english = branches
            .iter()
            .filter(|b| b.to_lowercase().starts_with("english"))
            .max_by_key(|b| count(b));
        english
            .or_else(|| branches.iter().max_by_key(|b| count(b)))
            .cloned()
            .unwrap_or_default()
    }

    /// The fullest translation into one of some languages, for a site that has it in several.
    pub fn branch_in(&self, languages: &[String]) -> Option<String> {
        let branches = self.branches();
        let count = |branch: &String| self.chapters.iter().filter(|c| c.branch == *branch).count();
        languages.iter().find_map(|code| {
            let name = language_name(code).to_lowercase();
            let ours = branches.iter().filter(|b| b.to_lowercase().starts_with(&name));
            ours.max_by_key(|b| count(b)).cloned()
        })
    }

    /// Everything but the chapters, which is all the bridge needs to know which series is meant.
    pub fn seed(&self) -> Manga {
        Manga { chapters: Vec::new(), description: String::new(), ..self.clone() }
    }

    /// Takes what a fresh read of the site says, keeping what it left out.
    pub fn refresh(&mut self, fresh: Manga) {
        let old = std::mem::replace(self, fresh);
        self.id = old.id;
        if self.title.trim().is_empty() {
            self.title = old.title;
        }
        if self.cover.is_empty() {
            self.cover = old.cover;
        }
        if self.large_cover.is_empty() {
            self.large_cover = old.large_cover;
        }
        if self.description.is_empty() {
            self.description = old.description;
        }
        if self.alt_titles.is_empty() {
            self.alt_titles = old.alt_titles;
        }
        if self.authors.is_empty() {
            self.authors = old.authors;
        }
        if self.tags.is_empty() {
            self.tags = old.tags;
        }
        if self.public_url.is_empty() {
            self.public_url = old.public_url;
        }
        if self.chapters.is_empty() {
            self.chapters = old.chapters;
        }
    }
}

/// The id the parsers give a url of a source, so a series saved by an older version of the app
/// becomes the same series they would find.
pub fn parser_id(source: &str, url: &str) -> i64 {
    source
        .encode_utf16()
        .chain(url.encode_utf16())
        .fold(1_125_899_906_842_597_i64, |h, c| h.wrapping_mul(31).wrapping_add(i64::from(c)))
}

/// A title reduced to the letters and digits that identify it, for comparing sites' spellings.
pub fn plain_title(title: &str) -> String {
    let mut out = String::new();
    let mut depth = 0;
    for c in title.chars() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth = (depth - 1).max(0),
            '’' | '\'' | '`' => {}
            _ if depth > 0 => {}
            c if c.is_alphanumeric() => out.extend(c.to_lowercase()),
            _ if out.ends_with(' ') || out.is_empty() => {}
            _ => out.push(' '),
        }
    }
    let out = out.trim().to_string();
    if out.is_empty() { title.trim().to_lowercase() } else { out }
}

/// How alike two titles are, 0 to 1, by the part of the longer one that they share. A word more
/// makes a short title another series: "Solo Leveling" is not "Solo Leveling: Ragnarok".
pub fn likeness(a: &str, b: &str) -> f64 {
    let (a, b) = (plain_title(a), plain_title(b));
    if a == b {
        return 1.0;
    }
    if a.replace(' ', "") == b.replace(' ', "") {
        return 0.98;
    }
    const SMALL: &[&str] = &["the", "a", "an", "of", "in", "to", "and", "no", "wa", "ga", "s"];
    let words = |s: &str| -> std::collections::HashSet<String> {
        s.split(' ').filter(|w| !SMALL.contains(w)).map(str::to_string).collect()
    };
    let (a, b) = (words(&a), words(&b));
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let shared = a.intersection(&b).count() as f64;
    shared / a.len().max(b.len()) as f64
}

/// How well a series found somewhere matches one we have, by any of the names of either.
pub fn series_likeness(ours: &Manga, found: &Manga) -> f64 {
    let names = |m: &Manga| -> Vec<String> {
        std::iter::once(m.title.clone()).chain(m.alt_titles.iter().cloned()).collect()
    };
    let theirs = names(found);
    names(ours)
        .iter()
        .flat_map(|a| theirs.iter().map(move |b| likeness(a, b)))
        .fold(0.0, f64::max)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_come_out_of_titles_that_state_them() {
        assert_eq!(stated_number("Chapter 137"), Some(137.0));
        assert_eq!(stated_number("Ch. 1094.5"), Some(1094.5));
        assert_eq!(stated_number("Episode 12: The 3 Kings"), Some(12.0));
        assert_eq!(stated_number("Batman (2025-) #1"), Some(1.0));
        assert_eq!(stated_number("12"), Some(12.0));
        assert_eq!(stated_number("Romance Dawn"), None);
        assert_eq!(stated_number("The 3 Kings"), None);
    }

    #[test]
    fn labels_are_readable_whatever_the_site_gives() {
        let mut chapter = Chapter { number: 7.0, ..Default::default() };
        assert_eq!(chapter.label(), "Chapter 7");
        chapter.volume = 2;
        assert_eq!(chapter.label(), "Vol. 2 Chapter 7");
        chapter.title = "Farewell".into();
        assert_eq!(chapter.label(), "Chapter 7: Farewell");
        chapter.title = "Chapter 6".into();
        assert_eq!(chapter.label(), "Chapter 6");
        assert_eq!(chapter.real_number(), 6.0);
        assert_eq!(number_label(10.5), "10.5");
        chapter.number = 45.0;
        for enough in ["[Season 2] Ep. 12", "Issue #3", "#3", "45 - The Gate", "S2 Episode 9", "ch.8 Rain"] {
            chapter.title = enough.into();
            assert_eq!(chapter.label(), enough);
        }
        chapter.title = "The Long Way Down, Part 2".into();
        assert_eq!(chapter.label(), "Chapter 45: The Long Way Down, Part 2");
    }

    #[test]
    fn the_translation_is_in_a_language_that_was_asked_for() {
        let chapter = |branch: &str| Chapter { branch: branch.into(), ..Default::default() };
        let manga = Manga {
            chapters: ["Czech", "Czech", "French (A)", "French (B)", "French (B)"].map(chapter).to_vec(),
            ..Default::default()
        };
        let within = |codes: &[&str]| manga.branch_in(&codes.iter().map(|c| c.to_string()).collect::<Vec<_>>());
        assert_eq!(within(&["en", "fr"]).as_deref(), Some("French (B)"));
        assert_eq!(within(&["en"]), None);
    }

    #[test]
    fn ids_match_the_parsers() {
        // Read from the bridge for this very chapter.
        assert_eq!(
            parser_id("DEMONICSCANS", "https://demonicscans.org/chaptered.php?manga=6&chapter=0"),
            2_355_385_409_874_106_139
        );
    }

    #[test]
    fn titles_compare_by_their_words() {
        assert_eq!(likeness("Solo Leveling", "SOLO LEVELING (Official)"), 1.0);
        assert!(likeness("Frieren: Beyond Journey's End", "Frieren - Beyond Journeys End") > 0.99);
        assert!(likeness("Solo Leveling", "Solo Max-Level Newbie") < 0.6);
        assert!(likeness("Solo Leveling", "Solo Leveling: Ragnarok") < 0.75);
        assert!(likeness("Sousou no Frieren", "Someone: Sousou no Frieren (43 photos)") < 0.75);
    }

    #[test]
    fn a_refresh_keeps_what_the_site_left_out() {
        let mut manga = Manga {
            id: 5,
            title: "A".into(),
            cover: "c".into(),
            chapters: vec![Chapter::default()],
            ..Default::default()
        };
        manga.refresh(Manga { id: 9, state: "ONGOING".into(), ..Default::default() });
        assert_eq!((manga.id, manga.title.as_str(), manga.cover.as_str()), (5, "A", "c"));
        assert_eq!(manga.chapters.len(), 1);
        assert_eq!(manga.state_label(), "Ongoing");
    }
}
