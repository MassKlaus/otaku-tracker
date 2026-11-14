//! Local cache for parsed series and their covers, so a series opens instantly and offline after
//! the first read.
//!
//! Files live in `%LOCALAPPDATA%\otaku-tracker\cache` on Windows, `~/.cache/otaku-tracker`
//! elsewhere. A series is keyed by its site and the entry's title, so a stale title still finds
//! its cache; the stored JSON carries the real page URL.

use std::path::PathBuf;

use crate::scrape::Series;

fn dir() -> PathBuf {
    if let Some(base) = std::env::var_os("LOCALAPPDATA") {
        return PathBuf::from(base).join("otaku-tracker").join("cache");
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join(".cache").join("otaku-tracker");
    }
    PathBuf::from(".cache").join("otaku-tracker")
}

/// FNV-1a, enough to name cache files.
fn hash(s: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:016x}")
}

fn key(domain: &str, title: &str) -> String {
    hash(&format!("{domain}\n{title}"))
}

fn series_path(domain: &str, title: &str) -> PathBuf {
    dir().join("series").join(format!("{}.json", key(domain, title)))
}

fn cover_path(domain: &str, title: &str) -> PathBuf {
    dir().join("covers").join(format!("{}.img", key(domain, title)))
}

pub fn load_series(domain: &str, title: &str) -> Option<Series> {
    let text = std::fs::read_to_string(series_path(domain, title)).ok()?;
    let series: Series = serde_json::from_str(&text).ok()?;
    (!series.chapters.is_empty()).then_some(series)
}

pub fn save_series(domain: &str, title: &str, series: &Series) {
    let path = series_path(domain, title);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string(series) {
        let _ = std::fs::write(path, json);
    }
}

pub fn load_cover(domain: &str, title: &str) -> Option<Vec<u8>> {
    let bytes = std::fs::read(cover_path(domain, title)).ok()?;
    (!bytes.is_empty()).then_some(bytes)
}

pub fn save_cover(domain: &str, title: &str, bytes: &[u8]) {
    let path = cover_path(domain, title);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, bytes);
}

/// Forgets a cached series (and its cover), so the next open re-reads the site.
pub fn forget(domain: &str, title: &str) {
    let _ = std::fs::remove_file(series_path(domain, title));
    let _ = std::fs::remove_file(cover_path(domain, title));
}

/// Where the cache lives, for the "cached locally" line in the UI.
pub fn location() -> PathBuf {
    dir()
}

/// One page image of a downloaded chapter.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ChapterPage {
    pub file: String,
    pub w: u32,
    pub h: u32,
}

/// A downloaded chapter: where it came from, and its pages on disk.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CachedChapter {
    pub url: String,
    pub label: String,
    pub pages: Vec<ChapterPage>,
}

fn chapter_dir(url: &str) -> PathBuf {
    dir().join("chapters").join(hash(url))
}

pub fn chapter_meta_path(url: &str) -> PathBuf {
    chapter_dir(url).join("index.json")
}

pub fn page_path(chapter_url: &str, file: &str) -> PathBuf {
    chapter_dir(chapter_url).join("pages").join(file)
}

pub fn has_chapter(url: &str) -> bool {
    load_chapter(url).is_some()
}

pub fn load_chapter(url: &str) -> Option<CachedChapter> {
    let text = std::fs::read_to_string(chapter_meta_path(url)).ok()?;
    let chapter: CachedChapter = serde_json::from_str(&text).ok()?;
    let complete = !chapter.pages.is_empty()
        && chapter.pages.iter().all(|p| page_path(url, &p.file).is_file());
    complete.then_some(chapter)
}

pub fn save_chapter(chapter: &CachedChapter) {
    let path = chapter_meta_path(&chapter.url);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string(chapter) {
        let _ = std::fs::write(path, json);
    }
}

pub fn write_page(chapter_url: &str, file: &str, bytes: &[u8]) {
    let path = page_path(chapter_url, file);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, bytes);
}

pub fn read_page(chapter_url: &str, file: &str) -> Option<Vec<u8>> {
    std::fs::read(page_path(chapter_url, file)).ok()
}

#[allow(dead_code)] // kept for the delete-download action
pub fn forget_chapter(url: &str) {
    let _ = std::fs::remove_dir_all(chapter_dir(url));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_stable_and_distinct() {
        assert_eq!(key("a.org", "Title"), key("a.org", "Title"));
        assert_ne!(key("a.org", "Title"), key("b.org", "Title"));
        assert_ne!(key("a.org", "Title"), key("a.org", "Other"));
        assert_eq!(hash("x").len(), 16);
    }

    #[test]
    fn series_round_trip() {
        let (d, t) = ("test.invalid", &format!("round-trip {}", std::process::id()));
        forget(d, t);
        assert!(load_series(d, t).is_none());
        let series = Series {
            url: "https://test.invalid/manga/x".into(),
            title: "X".into(),
            cover: "https://test.invalid/x.jpg".into(),
            chapters: vec![crate::scrape::Chapter { label: "Chapter 1".into(), url: "https://test.invalid/c/1".into() }],
        };
        save_series(d, t, &series);
        assert_eq!(load_series(d, t).as_ref(), Some(&series));
        forget(d, t);
        assert!(load_series(d, t).is_none());
    }

    #[test]
    fn chapter_round_trip_needs_its_pages() {
        let url = format!("https://test.invalid/c/{}", std::process::id());
        forget_chapter(&url);
        assert!(!has_chapter(&url));

        let chapter = CachedChapter {
            url: url.clone(),
            label: "Chapter 1".into(),
            pages: vec![ChapterPage { file: "0000.img".into(), w: 2, h: 2 }],
        };
        save_chapter(&chapter);
        assert!(!has_chapter(&url), "a manifest without its pages isn't a download");

        write_page(&url, "0000.img", &[1, 2, 3, 4]);
        assert!(has_chapter(&url));
        let loaded = load_chapter(&url).expect("the chapter loads");
        assert_eq!(loaded.pages.len(), 1);
        assert_eq!(read_page(&url, "0000.img").as_deref(), Some(&[1, 2, 3, 4][..]));

        forget_chapter(&url);
        assert!(load_chapter(&url).is_none());
    }
}
