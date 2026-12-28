//! Images on disk: covers, site icons, and the pages of chapters, whether downloaded to keep or
//! only read.
//!
//! Every write goes to a temporary file first and is then renamed into place, so an interrupted
//! download or a parallel worker never leaves half a manifest or half an image behind.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::model::{Chapter, Page};

static TMP_COUNTER: AtomicU64 = AtomicU64::new(1);

const DAY_MS: u64 = 24 * 60 * 60 * 1000;

/// How long a chapter's list of pages is trusted: many sites sign their image addresses.
const LIST_TTL_MS: u64 = 30 * 60 * 1000;

pub fn dir() -> PathBuf {
    crate::store::base().join("cache")
}

/// What a chapter's folder is named after. A full address is used as it is, which is also what
/// older versions of the app did, so what they downloaded is still found.
pub fn chapter_key(source: &str, chapter: &Chapter) -> String {
    if chapter.url.starts_with("http") { chapter.url.clone() } else { format!("{source}|{}", chapter.url) }
}

/// Milliseconds since the epoch, for cache timestamps.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Writes `bytes` to a temp file in the same directory and atomically renames it into place.
pub fn write_atomic(path: &Path, bytes: &[u8]) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let n = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("file");
    let tmp = path.with_file_name(format!(".{file_name}.{pid}.{n}.tmp"));
    if std::fs::write(&tmp, bytes).is_ok() {
        if std::fs::rename(&tmp, path).is_err() {
            // Fallback if rename collided on Windows.
            let _ = std::fs::remove_file(path);
            if std::fs::rename(&tmp, path).is_err() {
                let _ = std::fs::write(path, bytes);
                let _ = std::fs::remove_file(&tmp);
            }
        }
    } else {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// Per-chapter mutex so parallel reader/download workers never clobber `index.json`.
fn chapter_lock(url: &str) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<String, Arc<Mutex<()>>>>> = OnceLock::new();
    let map = LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let key = hash(url);
    let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
    Arc::clone(guard.entry(key).or_insert_with(|| Arc::new(Mutex::new(()))))
}

/// FNV-1a, enough to name cache files.
pub fn hash(s: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:016x}")
}

/// Where a cover is kept, by its source and address.
pub fn cover_path(source: &str, url: &str) -> PathBuf {
    dir().join("covers").join(format!("{}.img", hash(&format!("{source}|{url}"))))
}

/// Where a site's icon is kept.
pub fn favicon_path(host: &str) -> PathBuf {
    dir().join("favicons").join(format!("{}.img", hash(host)))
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

/// Bytes on disk in one directory tree.
fn dir_size(dir: &Path) -> u64 {
    fn walk(dir: &Path, total: &mut u64) {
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
    walk(dir, &mut total);
    total
}

/// How a chapter currently exists on disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChapterDiskState {
    Partial { cached: usize, total: usize },
    /// Read before, and kept a while.
    Cached,
    Downloaded,
}

/// What the cache takes on disk, in bytes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StorageStats {
    pub downloads: u64,
    pub read_cache: u64,
    pub other: u64,
}

/// The cache at a glance, made off the window's thread so that drawing never waits for a disk.
#[derive(Clone, Debug, Default)]
pub struct CacheSnapshot {
    pub downloaded: Vec<CachedChapter>,
    pub sizes: HashMap<String, u64>,
    pub states: HashMap<String, ChapterDiskState>,
    pub stats: StorageStats,
}

fn chapter_folders() -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir().join("chapters")) else { return Vec::new() };
    entries.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect()
}

fn read_manifest(folder: &Path) -> Option<CachedChapter> {
    serde_json::from_slice(&std::fs::read(folder.join("index.json")).ok()?).ok()
}

/// Reads what the cache holds.
pub fn scan(ttl_days: u32) -> CacheSnapshot {
    let mut snapshot = CacheSnapshot::default();
    for folder in chapter_folders() {
        let bytes = dir_size(&folder);
        let Some(chapter) = read_manifest(&folder) else {
            snapshot.stats.read_cache += bytes;
            continue;
        };
        let total = chapter.pages.len();
        let present = chapter.pages_on_disk();
        let complete = total > 0 && present == total;
        let state = if complete && chapter.downloaded {
            Some(ChapterDiskState::Downloaded)
        } else if !chapter.is_fresh(ttl_days) || present == 0 {
            None
        } else if complete {
            Some(ChapterDiskState::Cached)
        } else {
            Some(ChapterDiskState::Partial { cached: present, total })
        };
        if let Some(state) = state {
            snapshot.states.insert(chapter.url.clone(), state);
        }
        if state == Some(ChapterDiskState::Downloaded) {
            snapshot.stats.downloads += bytes;
            snapshot.sizes.insert(chapter.url.clone(), bytes);
            snapshot.downloaded.push(chapter);
        } else {
            snapshot.stats.read_cache += bytes;
        }
    }
    snapshot.stats.other = ["covers", "favicons", "debug"].iter().map(|d| dir_size(&dir().join(d))).sum();
    snapshot.downloaded.sort_by(|a, b| {
        let number = |c: &CachedChapter| {
            c.chapter.as_ref().map(Chapter::real_number).or_else(|| crate::model::stated_number(&c.label))
        };
        a.series
            .to_lowercase()
            .cmp(&b.series.to_lowercase())
            .then_with(|| number(a).unwrap_or(f64::MAX).total_cmp(&number(b).unwrap_or(f64::MAX)))
            .then_with(|| a.label.cmp(&b.label))
    });
    snapshot
}

/// Deletes the chapters that were only read, keeping the downloaded ones. Returns how many went.
pub fn clear_read_cache() -> usize {
    remove_chapters(|chapter| chapter.is_none_or(|c| !(c.downloaded && c.is_complete())))
}

/// Deletes the read chapters that have been kept long enough.
pub fn prune_expired(ttl_days: u32) -> usize {
    remove_chapters(|chapter| chapter.is_some_and(|c| !c.is_fresh(ttl_days)))
}

fn remove_chapters(condemned: impl Fn(Option<&CachedChapter>) -> bool) -> usize {
    chapter_folders()
        .into_iter()
        .filter(|folder| condemned(read_manifest(folder).as_ref()))
        .filter(|folder| std::fs::remove_dir_all(folder).is_ok())
        .count()
}

/// Deletes covers nobody has looked at for a while, so browsing doesn't fill the disk.
pub fn prune_covers(days: u64) {
    let Ok(entries) = std::fs::read_dir(dir().join("covers")) else { return };
    for entry in entries.flatten() {
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|at| at.elapsed().ok())
            .is_some_and(|age| age.as_millis() as u64 > days * DAY_MS);
        if old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// One page of a chapter on disk.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ChapterPage {
    pub file: String,
    pub w: u32,
    pub h: u32,
}

/// A chapter on disk: where it came from, and its pages.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CachedChapter {
    /// The chapter's key: see [`chapter_key`].
    pub url: String,
    pub label: String,
    #[serde(default)]
    pub series: String,
    #[serde(default)]
    pub series_id: i64,
    /// The source it was read from, or empty in what older versions of the app wrote.
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub chapter: Option<Chapter>,
    pub pages: Vec<ChapterPage>,
    /// Where each page comes from, so half a chapter can go on where it stopped.
    #[serde(default)]
    pub refs: Vec<Page>,
    /// When it was fetched, in milliseconds since the epoch.
    #[serde(default)]
    pub fetched: u64,
    /// Kept until deleted. Manifests from before there was a reading cache don't say, and all of
    /// those were downloads.
    #[serde(default = "downloaded_by_default")]
    pub downloaded: bool,
}

fn downloaded_by_default() -> bool {
    true
}

impl CachedChapter {
    pub fn is_fresh(&self, ttl_days: u32) -> bool {
        self.downloaded
            || self.fetched == 0
            || now_ms().saturating_sub(self.fetched) < u64::from(ttl_days.max(1)) * DAY_MS
    }

    /// Whether the addresses of its pages can still be expected to work.
    pub fn has_live_refs(&self) -> bool {
        self.refs.len() == self.pages.len()
            && !self.refs.is_empty()
            && now_ms().saturating_sub(self.fetched) < LIST_TTL_MS
    }

    pub fn pages_on_disk(&self) -> usize {
        self.pages.iter().filter(|p| page_path(&self.url, &p.file).is_file()).count()
    }

    pub fn is_complete(&self) -> bool {
        !self.pages.is_empty() && self.pages_on_disk() == self.pages.len()
    }
}

/// The file a page is kept in.
pub fn page_file(index: usize) -> String {
    format!("{index:04}.img")
}

fn chapter_dir(key: &str) -> PathBuf {
    dir().join("chapters").join(hash(key))
}

pub fn page_path(key: &str, file: &str) -> PathBuf {
    chapter_dir(key).join("pages").join(file)
}

/// The manifest as written, even when only some of its pages are on disk.
pub fn load_manifest(key: &str) -> Option<CachedChapter> {
    read_manifest(&chapter_dir(key))
}

/// A chapter that can be read from disk alone.
pub fn load_complete(key: &str, ttl_days: u32) -> Option<CachedChapter> {
    load_manifest(key).filter(|c| c.is_complete() && c.is_fresh(ttl_days))
}

pub fn is_downloaded(key: &str) -> bool {
    load_manifest(key).is_some_and(|c| c.downloaded && c.is_complete())
}

fn write_manifest(chapter: &CachedChapter) {
    if let Ok(json) = serde_json::to_vec(chapter) {
        write_atomic(&chapter_dir(&chapter.url).join("index.json"), &json);
    }
}

pub fn save_chapter(chapter: &CachedChapter) {
    let lock = chapter_lock(&chapter.url);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    write_manifest(chapter);
}

/// Writes a manifest for reading, without turning a download into something that expires.
pub fn save_chapter_for_reading(chapter: &CachedChapter) {
    let lock = chapter_lock(&chapter.url);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    let downloaded = load_manifest(&chapter.url).is_some_and(|c| c.downloaded);
    write_manifest(&CachedChapter { downloaded: downloaded || chapter.downloaded, ..chapter.clone() });
}

/// Records the size of one page once it is known.
pub fn note_page_size(key: &str, page: usize, w: u32, h: u32) {
    let lock = chapter_lock(key);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    let Some(mut chapter) = load_manifest(key) else { return };
    let Some(slot) = chapter.pages.get_mut(page) else { return };
    if (slot.w, slot.h) != (w, h) {
        (slot.w, slot.h) = (w, h);
        write_manifest(&chapter);
    }
}

pub fn read_page(key: &str, file: &str) -> Option<Vec<u8>> {
    std::fs::read(page_path(key, file)).ok().filter(|bytes| !bytes.is_empty())
}

pub fn remove_page(key: &str, file: &str) {
    let _ = std::fs::remove_file(page_path(key, file));
}

pub fn forget_chapter(key: &str) {
    let lock = chapter_lock(key);
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    let _ = std::fs::remove_dir_all(chapter_dir(key));
}

/// Takes the page the bridge just wrote beside its final place: only a whole image moves there.
pub fn accept_page(key: &str, file: &str, arrived: &Path) -> Result<(u32, u32), String> {
    let checked = std::fs::read(arrived).map_err(|e| e.to_string()).and_then(|bytes| crate::picture::validate(&bytes));
    match checked {
        Ok(size) => {
            std::fs::rename(arrived, page_path(key, file)).map_err(|e| format!("could not save the page: {e}"))?;
            Ok(size)
        }
        Err(e) => {
            let _ = std::fs::remove_file(arrived);
            Err(e)
        }
    }
}

/// A name for a page on its way in, unlike any other download of the same page.
pub fn arriving_path(key: &str, file: &str) -> PathBuf {
    let n = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    page_path(key, &format!(".{file}.{}.{n}.new", std::process::id()))
}

#[cfg(test)]
pub fn write_page(key: &str, file: &str, bytes: &[u8]) {
    write_atomic(&page_path(key, file), bytes);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chapter(name: &str, pages: usize, downloaded: bool) -> CachedChapter {
        CachedChapter {
            url: format!("TEST|/{name}/{}", std::process::id()),
            label: name.into(),
            pages: (0..pages).map(|i| ChapterPage { file: page_file(i), w: 2, h: 2 }).collect(),
            fetched: now_ms(),
            downloaded,
            ..Default::default()
        }
    }

    #[test]
    fn a_manifest_without_its_pages_is_not_a_download() {
        let _dir = crate::testing::data_dir();
        let c = chapter("needs-pages", 1, true);
        save_chapter(&c);
        assert!(!is_downloaded(&c.url));
        write_page(&c.url, "0000.img", &[1, 2, 3, 4]);
        assert!(is_downloaded(&c.url));
        assert_eq!(load_complete(&c.url, 7), Some(c.clone()));
        forget_chapter(&c.url);
        assert!(load_manifest(&c.url).is_none());
    }

    #[test]
    fn read_chapters_expire_and_downloads_do_not() {
        let _dir = crate::testing::data_dir();
        let mut c = chapter("ttl", 1, false);
        write_page(&c.url, "0000.img", &[1]);
        c.fetched = now_ms() - 8 * DAY_MS;
        save_chapter(&c);
        assert!(load_complete(&c.url, 7).is_none());
        assert!(load_complete(&c.url, 30).is_some());
        c.downloaded = true;
        save_chapter(&c);
        assert!(load_complete(&c.url, 7).is_some());
        save_chapter_for_reading(&CachedChapter { downloaded: false, ..c.clone() });
        assert!(is_downloaded(&c.url), "reading a download keeps it one");
    }

    #[test]
    fn clearing_the_cache_keeps_downloads() {
        let _dir = crate::testing::data_dir();
        let (kept, gone) = (chapter("kept", 1, true), chapter("gone", 1, false));
        for c in [&kept, &gone] {
            write_page(&c.url, "0000.img", &[1]);
            save_chapter(c);
        }
        let before = scan(7);
        assert_eq!(before.states[&gone.url], ChapterDiskState::Cached);
        clear_read_cache();
        assert!(is_downloaded(&kept.url));
        assert!(load_manifest(&gone.url).is_none());
        assert_eq!(scan(7).downloaded, [kept]);
    }

    #[test]
    fn manifests_of_older_versions_are_downloads() {
        let old = r#"{"url":"https://x.test/1","label":"Chapter 1","series":"X","pages":[],"sources":["a"]}"#;
        let c: CachedChapter = serde_json::from_str(old).unwrap();
        assert!(c.downloaded && c.refs.is_empty() && !c.has_live_refs());
    }

    #[test]
    fn a_page_that_is_no_image_never_reaches_its_place() {
        let _dir = crate::testing::data_dir();
        let c = chapter("bad-page", 1, false);
        let arrived = arriving_path(&c.url, "0000.img");
        write_atomic(&arrived, b"<html>no</html>");
        assert!(accept_page(&c.url, "0000.img", &arrived).is_err());
        assert!(!arrived.exists() && !page_path(&c.url, "0000.img").exists());
    }

    #[test]
    fn full_addresses_are_their_own_key() {
        let mut c = Chapter { url: "https://x.test/1".into(), ..Default::default() };
        assert_eq!(chapter_key("X", &c), "https://x.test/1");
        c.url = "/1".into();
        assert_eq!(chapter_key("X", &c), "X|/1");
    }

    #[test]
    fn parallel_writers_never_leave_half_a_file() {
        let _dir = crate::testing::data_dir();
        let path = dir().join("race.bin");
        std::thread::scope(|scope| {
            for n in 0..8u8 {
                let path = path.clone();
                scope.spawn(move || (0..20).for_each(|_| write_atomic(&path, &[n; 4096])));
            }
        });
        let bytes = std::fs::read(&path).unwrap();
        assert!(bytes.len() == 4096 && bytes.iter().all(|b| *b == bytes[0]));
    }
}
