//! AniList's public catalogue: anime to look up and keep track of, and, for anime and manga alike,
//! what else people who liked them like, and where they can be watched or read legally.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::bridge::Trouble;
use crate::stats::day_number;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Medium {
    #[default]
    Anime,
    Manga,
}

/// Somewhere a title can be watched or read.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Link {
    pub site: String,
    pub url: String,
}

/// An anime or a manga, as AniList knows it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Title {
    pub id: i64,
    pub medium: Medium,
    pub title: String,
    /// Its other names, in every language AniList has.
    #[serde(default)]
    pub names: Vec<String>,
    #[serde(default)]
    pub cover: String,
    #[serde(default)]
    pub format: String,
    #[serde(default)]
    pub status: String,
    /// Episodes or chapters, or 0 when not known yet.
    #[serde(default)]
    pub count: u32,
    #[serde(default)]
    pub year: u32,
    /// Out of 100, or 0.
    #[serde(default)]
    pub score: u32,
    #[serde(default)]
    pub genres: Vec<String>,
    #[serde(default)]
    pub country: String,
    /// When its last episode or chapter came out, in seconds, or 0.
    #[serde(default)]
    pub ended: u64,
    /// Only for adults.
    #[serde(default)]
    pub adult: bool,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub links: Vec<Link>,
    /// The next episode's number and when it airs, in seconds since the epoch.
    #[serde(default)]
    pub next: Option<(u32, u64)>,
    /// How each related title is related, and the title.
    #[serde(default)]
    pub relations: Vec<(String, Title)>,
    #[serde(default)]
    pub similar: Vec<Title>,
}

impl Title {
    /// How many episodes are out, going by when this was asked, or `None` when that isn't known.
    pub fn aired(&self) -> Option<u32> {
        match self.next {
            Some((episode, _)) => Some(episode.saturating_sub(1)),
            None if self.status == "NOT_YET_RELEASED" => Some(0),
            None if self.status == "FINISHED" && self.count > 0 => Some(self.count),
            None => None,
        }
    }

    /// When the last episode came out, in milliseconds, or `None` when that isn't known. AniList only
    /// dates the next one, which most often comes a week after the last.
    pub fn last_aired(&self, now: u64) -> Option<u64> {
        const WEEK: u64 = 7 * 86_400_000;
        let at = match self.next {
            Some((_, at)) if at * 1000 <= now => at * 1000,
            Some((episode, at)) if episode > 1 => at * 1000 - WEEK,
            Some(_) => return None,
            None => self.ended * 1000,
        };
        (at > 0 && at <= now).then_some(at)
    }

    pub fn kind_label(&self) -> &'static str {
        match (self.format.as_str(), self.country.as_str()) {
            ("TV", _) => "TV",
            ("TV_SHORT", _) => "TV short",
            ("MOVIE", _) => "Film",
            ("OVA", _) => "OVA",
            ("ONA", _) => "Web series",
            ("SPECIAL", _) => "Special",
            ("MUSIC", _) => "Music",
            ("NOVEL", _) => "Novel",
            ("ONE_SHOT", _) => "One-shot",
            ("MANGA", "KR") => "Manhwa",
            ("MANGA", "CN" | "TW") => "Manhua",
            ("MANGA", _) => "Manga",
            _ if self.medium == Medium::Anime => "Anime",
            _ => "Manga",
        }
    }

    pub fn status_label(&self) -> &'static str {
        match self.status.as_str() {
            "FINISHED" => "Finished",
            "RELEASING" if self.medium == Medium::Anime => "Airing",
            "RELEASING" => "Ongoing",
            "NOT_YET_RELEASED" => "Not out yet",
            "CANCELLED" => "Cancelled",
            "HIATUS" => "On hiatus",
            _ => "",
        }
    }
}

const SHORT: &str = "id type format status episodes chapters countryOfOrigin averageScore seasonYear \
     startDate{year} endDate{year month day} siteUrl isAdult genres title{romaji english native} synonyms coverImage{large}";

fn query(rest: &str) -> String {
    let full = format!(
        "{SHORT} description(asHtml:false) externalLinks{{site url type}} \
         nextAiringEpisode{{episode airingAt}} \
         relations{{edges{{relationType node{{{SHORT}}}}}}} \
         recommendations(perPage:18,sort:RATING_DESC){{nodes{{mediaRecommendation{{{SHORT}}}}}}}"
    );
    rest.replace("$FULL", &full).replace("$SHORT", SHORT)
}

/// Titles that match some words, best first.
pub fn search(medium: Medium, words: &str) -> Result<Vec<Title>, Trouble> {
    let q = "query($s:String,$t:MediaType){Page(perPage:30){media(search:$s,type:$t,isAdult:false,\
             sort:SEARCH_MATCH){$SHORT}}}";
    ask(&query(q), json!({"s": words, "t": type_name(medium)})).map(|data| page(&data))
}

/// What is popular right now.
pub fn trending(medium: Medium) -> Result<Vec<Title>, Trouble> {
    let q = "query($t:MediaType){Page(perPage:40){media(type:$t,isAdult:false,sort:TRENDING_DESC){$SHORT}}}";
    ask(&query(q), json!({"t": type_name(medium)})).map(|data| page(&data))
}

/// How titles stand now, with the next episode of the ones that are airing.
pub fn standing(ids: &[i64]) -> Result<Vec<Title>, Trouble> {
    let q = "query($ids:[Int]){Page(perPage:50){media(id_in:$ids){$SHORT nextAiringEpisode{episode airingAt}}}}";
    let mut titles = Vec::new();
    // AniList gives at most 50 at a time.
    for ids in ids.chunks(50) {
        titles.extend(page(&ask(&query(q), json!({"ids": ids}))?));
    }
    Ok(titles)
}

/// Everything about one title.
pub fn details(id: i64) -> Result<Title, Trouble> {
    ask(&query("query($id:Int){Media(id:$id){$FULL}}"), json!({"id": id}))
        .map(|data| parse(&data["Media"]))
}

/// Everything about the best match for a series' name, if one is close enough to be it.
pub fn find(medium: Medium, names: &[String]) -> Result<Option<Title>, Trouble> {
    for name in names.iter().filter(|n| !n.trim().is_empty()).take(2) {
        let q = "query($s:String,$t:MediaType){Page(perPage:6){media(search:$s,type:$t,sort:SEARCH_MATCH){$FULL}}}";
        let found = page(&ask(&query(q), json!({"s": name, "t": type_name(medium)}))?);
        let best = found
            .into_iter()
            .map(|title| {
                let likeness = names
                    .iter()
                    .flat_map(|a| title.names.iter().map(move |b| crate::model::likeness(a, b)))
                    .fold(0.0, f64::max);
                (likeness, title)
            })
            .max_by(|a, b| a.0.total_cmp(&b.0));
        if let Some((likeness, title)) = best {
            if likeness >= 0.75 {
                return Ok(Some(title));
            }
        }
    }
    Ok(None)
}

fn type_name(medium: Medium) -> &'static str {
    match medium {
        Medium::Anime => "ANIME",
        Medium::Manga => "MANGA",
    }
}

fn page(data: &Value) -> Vec<Title> {
    data["Page"]["media"].as_array().into_iter().flatten().map(parse).collect()
}

fn parse(v: &Value) -> Title {
    let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
    let number = |v: &Value| v.as_u64().unwrap_or_default() as u32;
    let list = |v: &Value| -> Vec<String> {
        v.as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect()
    };
    let medium = if v["type"] == "MANGA" { Medium::Manga } else { Medium::Anime };
    let mut names: Vec<String> = ["english", "romaji", "native"]
        .iter()
        .filter_map(|k| v["title"][k].as_str())
        .map(str::to_string)
        .collect();
    names.extend(list(&v["synonyms"]));
    let count = if medium == Medium::Anime { &v["episodes"] } else { &v["chapters"] };
    let next = &v["nextAiringEpisode"];
    Title {
        id: v["id"].as_i64().unwrap_or_default(),
        medium,
        title: names.first().cloned().unwrap_or_default(),
        names,
        cover: text(&v["coverImage"]["large"]),
        format: text(&v["format"]),
        status: text(&v["status"]),
        count: number(count),
        year: number(&v["seasonYear"]).max(number(&v["startDate"]["year"])),
        score: number(&v["averageScore"]),
        genres: list(&v["genres"]),
        country: text(&v["countryOfOrigin"]),
        ended: v["endDate"]["year"].as_i64().map_or(0, |year| {
            let part = |name: &str| v["endDate"][name].as_i64().unwrap_or(1);
            (day_number(year, part("month"), part("day")) * 86_400).max(0) as u64
        }),
        adult: v["isAdult"].as_bool().unwrap_or_default(),
        description: plain(v["description"].as_str().unwrap_or_default()),
        url: text(&v["siteUrl"]),
        links: v["externalLinks"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|l| l["type"] == "STREAMING")
            .map(|l| Link { site: text(&l["site"]), url: text(&l["url"]) })
            .filter(|l| l.url.starts_with("https://"))
            .collect(),
        next: next["episode"]
            .as_u64()
            .zip(next["airingAt"].as_u64())
            .map(|(episode, at)| (episode as u32, at)),
        relations: v["relations"]["edges"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|e| (text(&e["relationType"]), parse(&e["node"])))
            .collect(),
        similar: v["recommendations"]["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|n| &n["mediaRecommendation"])
            .filter(|n| n.is_object())
            .map(parse)
            .collect(),
    }
}

/// AniList's descriptions hold a little HTML.
fn plain(html: &str) -> String {
    let mut out = String::new();
    let mut rest = html;
    while let Some(at) = rest.find('<') {
        out.push_str(&rest[..at]);
        let Some(end) = rest[at..].find('>') else { break };
        if rest[at..].to_lowercase().starts_with("<br") {
            out.push('\n');
        }
        rest = &rest[at + end + 1..];
    }
    out.push_str(rest);
    for (entity, c) in [("&quot;", "\""), ("&#039;", "'"), ("&lt;", "<"), ("&gt;", ">"), ("&amp;", "&")] {
        out = out.replace(entity, c);
    }
    let lines: Vec<&str> = out.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    lines.join("\n")
}

/// AniList allows 30 questions a minute, so they are spread out, and asked again if it says no.
fn ask(query: &str, variables: Value) -> Result<Value, Trouble> {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let body = json!({"query": query, "variables": variables}).to_string();
    for attempt in 0..3 {
        {
            let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(since) = last.map(|at| at.elapsed()) {
                std::thread::sleep(Duration::from_millis(700).saturating_sub(since));
            }
            *last = Some(Instant::now());
        }
        let answer = ureq::post("https://graphql.anilist.co")
            .timeout(Duration::from_secs(20))
            .set("Content-Type", "application/json")
            .set("Accept", "application/json")
            .send_string(&body);
        return match answer {
            Ok(answer) => {
                let text = answer.into_string().map_err(|e| Trouble::new("network", e.to_string()))?;
                let mut value: Value = serde_json::from_str(&text)
                    .map_err(|_| Trouble::new("parse", "AniList sent something unexpected"))?;
                Ok(value["data"].take())
            }
            Err(ureq::Error::Status(429, answer)) if attempt < 2 => {
                let wait = answer.header("retry-after").and_then(|s| s.parse().ok()).unwrap_or(20u64);
                std::thread::sleep(Duration::from_secs(wait.min(60)));
                continue;
            }
            Err(ureq::Error::Status(429, _)) => Err(Trouble::new("rate", "AniList asks to slow down")),
            Err(ureq::Error::Status(code, _)) => {
                Err(Trouble::new("network", format!("AniList answered with error {code}")))
            }
            Err(e) => Err(Trouble::new("offline", format!("AniList can't be reached: {e}"))),
        };
    }
    Err(Trouble::new("rate", "AniList asks to slow down"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_is_read_with_all_its_names() {
        let title = parse(&json!({
            "id": 1, "type": "MANGA", "format": "MANGA", "countryOfOrigin": "KR", "chapters": 201,
            "status": "RELEASING", "title": {"romaji": "Na Honjaman", "english": "Solo Leveling"},
            "synonyms": ["I Level Up Alone"], "startDate": {"year": 2018}, "endDate": {"year": 1970, "month": 1, "day": 3},
            "description": "One.<br><br>\n<i>Two</i> &amp; three",
            "externalLinks": [
                {"site": "Shop", "url": "https://shop.test", "type": "INFO"},
                {"site": "Reader", "url": "https://read.test", "type": "STREAMING"},
            ],
            "recommendations": {"nodes": [{"mediaRecommendation": null}, {"mediaRecommendation": {"id": 2}}]},
        }));
        assert_eq!(title.title, "Solo Leveling");
        assert_eq!(title.names.len(), 3);
        assert_eq!((title.kind_label(), title.status_label()), ("Manhwa", "Ongoing"));
        assert_eq!((title.count, title.year, title.ended), (201, 2018, 2 * 86_400));
        assert_eq!(title.description, "One.\nTwo & three");
        assert_eq!(title.links.len(), 1);
        assert_eq!(title.similar.len(), 1);
    }

    #[test]
    fn the_last_episode_came_a_week_before_the_next() {
        let day = 86_400;
        let now = 100 * day * 1000;
        let next = |episode, at: u64| Title { next: Some((episode, at * day)), ..Default::default() }.last_aired(now);
        assert_eq!(next(5, 103), Some(96 * day * 1000));
        assert_eq!(next(5, 99), Some(99 * day * 1000), "it came out since that was asked");
        assert_eq!(next(5, 120), None, "it takes a break");
        assert_eq!(next(1, 103), None);
        assert_eq!(Title { ended: 50 * day, ..Default::default() }.last_aired(now), Some(50 * day * 1000));
    }

    /// Needs the network: `cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn finds_a_real_title() {
        let found = find(Medium::Manga, &["Solo Leveling".to_string()]).unwrap().expect("it is there");
        assert!(!found.similar.is_empty() && found.kind_label() == "Manhwa");
        let popular = trending(Medium::Anime).unwrap();
        assert!(!popular.is_empty());
        let ids: Vec<i64> = popular.iter().map(|t| t.id).collect();
        let now = standing(&ids).unwrap();
        assert_eq!(now.len(), ids.len());
        assert!(now.iter().any(|t| t.next.is_some()), "something popular is airing");
    }
}
