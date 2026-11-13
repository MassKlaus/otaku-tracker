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
}
