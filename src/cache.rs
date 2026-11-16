//! Local cache for parsed series and their covers, so a series opens instantly and offline after
//! the first read.
//!
//! Files live in `%LOCALAPPDATA%\otaku-tracker\cache` on Windows, `~/.cache/otaku-tracker`
//! elsewhere. A series is keyed by its site and the entry's title, so a stale title still finds
//! its cache; the stored JSON carries the real page URL.

use std::path::PathBuf;

use crate::scrape::Series;

/// How long a chapter fetched for reading stays usable before it is fetched again. Explicit
/// downloads are kept until deleted and never expire.
pub const READ_CACHE_TTL: std::time::Duration =
    std::time::Duration::from_secs(7 * 24 * 60 * 60);

fn dir() -> PathBuf {
    if let Some(base) = std::env::var_os("LOCALAPPDATA") {
        return PathBuf::from(base).join("otaku-tracker").join("cache");
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join(".cache").join("otaku-tracker");
    }
    PathBuf::from(".cache").join("otaku-tracker")
}

/// Milliseconds since the epoch, for cache timestamps.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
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

fn favicon_path(host: &str) -> PathBuf {
    dir().join("favicons").join(format!("{}.img", hash(host)))
}

/// A site's icon, as downloaded (PNG, ICO or whatever the site serves).
pub fn load_favicon(host: &str) -> Option<Vec<u8>> {
    let bytes = std::fs::read(favicon_path(host)).ok()?;
    (!bytes.is_empty()).then_some(bytes)
}

pub fn save_favicon(host: &str, bytes: &[u8]) {
    let path = favicon_path(host);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, bytes);
}

/// Forgets a cached favicon, so the next load fetches it again.
#[allow(dead_code)]
pub fn forget_favicon(host: &str) {
    let _ = std::fs::remove_file(favicon_path(host));
}

/// Where the cache lives, for the "cached locally" line in the UI.
pub fn location() -> PathBuf {
    dir()
}

/// Where the debug log and the control port live, when the app runs with `--debug`.
pub fn debug_dir() -> PathBuf {
    dir().join("debug")
}

pub fn debug_log_path() -> PathBuf {
    debug_dir().join("log.jsonl")
}

pub fn debug_port_path() -> PathBuf {
    debug_dir().join("port")
}

/// Bytes on disk in the cache.
pub fn size_on_disk() -> u64 {
    fn walk(dir: &std::path::Path, total: &mut u64) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                walk(&entry.path(), total);
            } else {
                *total += meta.len();
            }
        }
    }
    let mut total = 0;
    walk(&dir(), &mut total);
    total
}

fn json_path(folder: &str, key: &str) -> PathBuf {
    dir().join(folder).join(format!("{}.json", hash(key)))
}

/// Writes an app value (settings, progress) as JSON.
pub fn save_json<T: serde::Serialize>(folder: &str, key: &str, value: &T) {
    let path = json_path(folder, key);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(value) {
        let _ = std::fs::write(path, json);
    }
}

/// Reads an app value back, ignoring anything unreadable.
pub fn load_json<T: serde::de::DeserializeOwned>(folder: &str, key: &str) -> Option<T> {
    let text = std::fs::read_to_string(json_path(folder, key)).ok()?;
    serde_json::from_str(&text).ok()
}

/// Every value in one of the app's JSON folders.
pub fn load_all<T: serde::de::DeserializeOwned>(folder: &str) -> Vec<T> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir().join(folder)) else { return out };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Ok(value) = serde_json::from_str(&text) {
                out.push(value);
            }
        }
    }
    out
}

/// Every downloaded chapter manifest on disk.
pub fn downloaded_chapters() -> Vec<CachedChapter> {
    let mut out = Vec::new();
    // Each chapter lives in its own folder (`chapters/<hash>/index.json`).
    let Ok(entries) = std::fs::read_dir(dir().join("chapters")) else {
        return out;
    };
    for entry in entries.flatten() {
        let Ok(text) = std::fs::read_to_string(entry.path().join("index.json")) else {
            continue;
        };
        if let Ok(chapter) = serde_json::from_str::<CachedChapter>(&text) {
            out.push(chapter);
        }
    }
    // Only what is actually complete: a manifest without its pages isn't a download.
    out.retain(|c| {
        c.downloaded && !c.pages.is_empty() && c.pages.iter().all(|p| page_path(&c.url, &p.file).is_file())
    });
    // Older manifests predate the series field; the cached series pages know it.
    let series: Vec<Series> = load_all("series");
    for chapter in &mut out {
        if !chapter.series.is_empty() {
            continue;
        }
        if let Some(found) = series.iter().find(|s| s.chapters.iter().any(|c| c.url == chapter.url)) {
            chapter.series = found.title.clone();
        }
    }
    out.sort_by(|a, b| a.series.cmp(&b.series).then_with(|| a.label.cmp(&b.label)));
    out
}

/// Bytes one downloaded chapter takes on disk.
pub fn chapter_size(chapter: &CachedChapter) -> u64 {
    chapter
        .pages
        .iter()
        .filter_map(|p| std::fs::metadata(page_path(&chapter.url, &p.file)).ok())
        .map(|m| m.len())
        .sum()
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
    /// The series it belongs to; empty for manifests written before it was recorded.
    #[serde(default)]
    pub series: String,
    pub pages: Vec<ChapterPage>,
    /// The page image URLs, in order, so a half-read chapter can resume without re-reading the
    /// chapter page. Empty for manifests written before streaming.
    #[serde(default)]
    pub sources: Vec<String>,
    /// When the pages were fetched, in milliseconds since the epoch. Explicit downloads ignore it.
    #[serde(default)]
    pub fetched: u64,
    /// An explicit download: kept until deleted, never expired by the reading cache. Older
    /// manifests predate the reading cache, so they default to downloaded.
    #[serde(default = "downloaded_by_default")]
    pub downloaded: bool,
}

fn downloaded_by_default() -> bool {
    true
}

impl CachedChapter {
    /// Whether this manifest is still usable: an explicit download, or fetched within the week.
    pub fn is_fresh(&self) -> bool {
        self.downloaded
            || self.fetched == 0
            || now_ms().saturating_sub(self.fetched) < READ_CACHE_TTL.as_millis() as u64
    }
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

#[allow(dead_code)] // the tests use it to check completeness
pub fn has_chapter(url: &str) -> bool {
    load_chapter(url).is_some()
}

/// The manifest as written, even when only some of its pages are on disk.
pub fn load_manifest(url: &str) -> Option<CachedChapter> {
    let text = std::fs::read_to_string(chapter_meta_path(url)).ok()?;
    serde_json::from_str(&text).ok()
}

pub fn load_chapter(url: &str) -> Option<CachedChapter> {
    let chapter = load_manifest(url)?;
    let complete = !chapter.pages.is_empty()
        && chapter.pages.iter().all(|p| page_path(url, &p.file).is_file());
    complete.then_some(chapter)
}

/// A complete chapter still inside the reading cache's week (or an explicit download).
pub fn load_fresh_chapter(url: &str) -> Option<CachedChapter> {
    let chapter = load_chapter(url)?;
    chapter.is_fresh().then_some(chapter)
}

#[allow(dead_code)] // handy when filtering chapters by what is already cached
pub fn has_fresh_chapter(url: &str) -> bool {
    load_fresh_chapter(url).is_some()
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
            series: "Test".into(),
            pages: vec![ChapterPage { file: "0000.img".into(), w: 2, h: 2 }],
            sources: vec!["https://test.invalid/c/1/0000.jpg".into()],
            fetched: now_ms(),
            downloaded: false,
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

    #[test]
    fn read_cache_expires_after_a_week_but_downloads_do_not() {
        let url = format!("https://test.invalid/ttl/{}", std::process::id());
        forget_chapter(&url);
        write_page(&url, "0000.img", &[1, 2, 3, 4]);
        let page = ChapterPage { file: "0000.img".into(), w: 2, h: 2 };

        let fresh = CachedChapter {
            url: url.clone(),
            label: "Chapter 1".into(),
            series: "Test".into(),
            pages: vec![page.clone()],
            sources: Vec::new(),
            fetched: now_ms(),
            downloaded: false,
        };
        save_chapter(&fresh);
        assert!(load_fresh_chapter(&url).is_some(), "a just-read chapter is cached");

        let stale = CachedChapter {
            fetched: now_ms() - READ_CACHE_TTL.as_millis() as u64 - 1,
            ..fresh.clone()
        };
        save_chapter(&stale);
        assert!(load_chapter(&url).is_some(), "the files are still there");
        assert!(load_fresh_chapter(&url).is_none(), "but they are a week old");

        let download = CachedChapter { downloaded: true, ..stale };
        save_chapter(&download);
        assert!(load_fresh_chapter(&url).is_some(), "an explicit download never expires");

        forget_chapter(&url);
    }
}
