//! Brings what the first version of the app kept into the library: it knew one source, filed
//! everything under a site's host and a title, and had no library on disk.
//!
//! The old files are only read, never changed, except that each downloaded chapter is told which
//! series it belongs to.

use std::collections::HashMap;

use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::cache;
use crate::model::{Chapter, Manga, parser_id, stated_number};
use crate::store::{Place, Record};

#[derive(Deserialize)]
struct OldChapter {
    label: String,
    url: String,
}

#[derive(Deserialize)]
struct OldSeries {
    url: String,
    title: String,
    #[serde(default)]
    cover: String,
    /// Newest first.
    chapters: Vec<OldChapter>,
}

#[derive(Deserialize)]
struct OldProgress {
    title: String,
    host: String,
    label: String,
    #[serde(default)]
    chapter_url: String,
    page: usize,
    page_count: usize,
    updated: u64,
}

#[derive(Deserialize)]
struct OldMark {
    title: String,
    host: String,
    through: f64,
}

/// The parsers' name for the one site the first version could read.
fn source_of(host: &str) -> Option<&'static str> {
    (host == "demonicscans.org").then_some("DEMONICSCANS")
}

fn read_all<T: DeserializeOwned>(folder: &str) -> Vec<T> {
    let Ok(files) = std::fs::read_dir(cache::dir().join(folder)) else { return Vec::new() };
    files
        .flatten()
        .filter_map(|f| serde_json::from_slice(&std::fs::read(f.path()).ok()?).ok())
        .collect()
}

/// The old app's settings, for the ones that still mean the same.
pub fn old_settings<T: DeserializeOwned>() -> Option<T> {
    let path = cache::dir().join("settings").join(format!("{}.json", cache::hash("app")));
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// Every series the old app had progress or downloads for.
pub fn old_library() -> Vec<Record> {
    let progress: Vec<OldProgress> = read_all("progress");
    let marks: Vec<OldMark> = read_all("read");
    let mut records: HashMap<(String, String), Record> = HashMap::new();
    let known = progress
        .iter()
        .map(|p| (p.host.clone(), p.title.clone()))
        .chain(marks.iter().map(|m| (m.host.clone(), m.title.clone())));
    for (host, title) in known {
        if records.contains_key(&(host.clone(), title.clone())) {
            continue;
        }
        if let Some(record) = old_record(&host, &title) {
            records.insert((host, title), record);
        }
    }
    for mark in &marks {
        let Some(record) = records.get_mut(&(mark.host.clone(), mark.title.clone())) else { continue };
        let read = record.manga.chapters.iter().filter(|c| c.real_number() <= mark.through);
        record.read = read.map(|c| c.id).collect();
    }
    for old in &progress {
        let Some(record) = records.get_mut(&(old.host.clone(), old.title.clone())) else { continue };
        let number = stated_number(&old.label);
        let chapter = record
            .manga
            .chapters
            .iter()
            .find(|c| c.url == old.chapter_url)
            .or_else(|| record.manga.chapters.iter().find(|c| c.title == old.label));
        record.last = Some(Place {
            chapter: chapter.map_or(0, |c| c.id),
            label: old.label.clone(),
            number: number.unwrap_or_default(),
            page: old.page,
            pages: old.page_count,
            within: 0.0,
            done: old.page_count > 0 && old.page + 1 >= old.page_count,
            at: old.updated,
        });
        record.added = old.updated;
    }
    let mut records: Vec<Record> = records.into_values().collect();
    records.iter_mut().for_each(claim_downloads);
    records
}

fn old_record(host: &str, title: &str) -> Option<Record> {
    let source = source_of(host)?;
    let name = cache::hash(&format!("{host}\n{title}"));
    let path = cache::dir().join("series").join(format!("{name}.json"));
    let old: OldSeries = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    let chapters = old
        .chapters
        .iter()
        .rev()
        .enumerate()
        .map(|(at, c)| Chapter {
            id: parser_id(source, &c.url),
            title: c.label.clone(),
            number: (at + 1) as f64,
            url: c.url.clone(),
            ..Default::default()
        })
        .collect();
    let mut record = Record::new(Manga {
        source: source.to_string(),
        id: parser_id(source, &old.url),
        title: old.title,
        alt_titles: vec![title.to_string()],
        public_url: old.url.clone(),
        url: old.url,
        rating: -1.0,
        cover: old.cover,
        chapters,
        ..Default::default()
    });
    record.in_library = true;
    Some(record)
}

fn claim_downloads(record: &mut Record) {
    let manga = &record.manga;
    for chapter in &manga.chapters {
        let Some(mut kept) = cache::load_manifest(&cache::chapter_key(&manga.source, chapter)) else {
            continue;
        };
        record.downloads |= kept.downloaded;
        kept.series = manga.title.clone();
        kept.series_id = manga.id;
        kept.source = manga.source.clone();
        kept.chapter = Some(chapter.clone());
        cache::save_chapter(&kept);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_versions_shelf_becomes_the_library() {
        let _dir = crate::testing::data_dir();
        let (host, title) = ("demonicscans.org", "The Sword King");
        let write = |folder: &str, json: String| {
            let name = cache::hash(&format!("{host}\n{title}"));
            cache::write_atomic(&cache::dir().join(folder).join(format!("{name}.json")), json.as_bytes());
        };
        let link = |n: u32| format!("https://demonicscans.org/chaptered.php?manga=64&chapter={n}");
        let chapters: Vec<String> =
            (1..=5).rev().map(|n| format!(r#"{{"label":"Chapter {n}","url":"{}"}}"#, link(n))).collect();
        write("series", format!(
            r#"{{"url":"https://demonicscans.org/manga/x","title":"Sword King","cover":"c","chapters":[{}]}}"#,
            chapters.join(",")
        ));
        write("read", format!(r#"{{"title":"{title}","host":"{host}","through":4.0,"chapter":1}}"#));
        write("progress", format!(
            r#"{{"title":"{title}","host":"{host}","chapter":3,"label":"Chapter 2","page":0,"page_count":34,"updated":77}}"#
        ));
        cache::write_page(&link(3), "0000.img", &[1]);
        cache::write_atomic(
            &cache::page_path(&link(3), "0000.img").parent().unwrap().with_file_name("index.json"),
            format!(r#"{{"url":"{}","label":"Chapter 3","pages":[{{"file":"0000.img","w":1,"h":1}}]}}"#, link(3)).as_bytes(),
        );

        let records = old_library();
        assert_eq!(records.len(), 1);
        let record = &records[0];
        assert!(record.in_library && record.downloads);
        assert_eq!(record.manga.source, "DEMONICSCANS");
        assert_eq!(record.read.len(), 4);
        let second = record.manga.chapters[1].id;
        assert_eq!(record.resume(), Some((second, 0)), "it goes on in the chapter that was open");
        assert_eq!(cache::load_manifest(&link(3)).unwrap().series_id, record.manga.id);
    }
}
