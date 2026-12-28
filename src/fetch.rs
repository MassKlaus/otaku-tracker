//! Getting a chapter's pages from its source to the disk, for the reader and the download queue
//! alike: what is there already is used, what fails is tried again, and addresses that have
//! expired are asked for anew.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::bridge::{Bridge, Trouble};
use crate::cache::{self, CachedChapter, ChapterPage};
use crate::model::{Chapter, Manga, Page};

/// One chapter to get.
#[derive(Clone, Debug, PartialEq)]
pub struct Wanted {
    pub source: String,
    pub series: String,
    pub series_id: i64,
    pub chapter: Chapter,
    pub key: String,
}

impl Wanted {
    pub fn new(manga: &Manga, chapter: &Chapter) -> Self {
        Wanted {
            source: manga.source.clone(),
            series: manga.title.clone(),
            series_id: manga.id,
            chapter: chapter.clone(),
            key: cache::chapter_key(&manga.source, chapter),
        }
    }
}

/// A chapter whose pages are known, and where to get the ones that aren't on disk yet.
pub struct Pages {
    pub wanted: Wanted,
    bridge: Bridge,
    retries: usize,
    /// How often the list was asked for, and what it said last.
    refs: Mutex<(u32, Vec<Page>)>,
}

impl Pages {
    /// Finds out which pages a chapter has, from the disk if it can.
    pub fn list(
        bridge: &Bridge,
        wanted: Wanted,
        retries: usize,
        cancel: Option<&AtomicBool>,
    ) -> Result<(Self, Vec<ChapterPage>), Trouble> {
        let on_disk = cache::load_manifest(&wanted.key);
        let refs = match on_disk.as_ref().filter(|c| c.has_live_refs()) {
            Some(known) => known.refs.clone(),
            None => ask(bridge, &wanted, retries, cancel)?,
        };
        if refs.is_empty() {
            return Err(Trouble::new("missing", "The site lists no pages for this chapter"));
        }
        // Pages kept from before belong to this chapter only if it still has as many.
        let old = on_disk.filter(|c| c.pages.len() == refs.len());
        let pages: Vec<ChapterPage> = (0..refs.len())
            .map(|i| {
                let size = old.as_ref().map_or((0, 0), |c| (c.pages[i].w, c.pages[i].h));
                ChapterPage { file: cache::page_file(i), w: size.0, h: size.1 }
            })
            .collect();
        let known = old.is_some();
        let pages_of = Pages { wanted, bridge: bridge.clone(), retries, refs: Mutex::new((0, refs)) };
        if !known {
            for page in &pages {
                cache::remove_page(&pages_of.wanted.key, &page.file);
            }
        }
        cache::save_chapter_for_reading(&pages_of.manifest(pages.clone(), false));
        Ok((pages_of, pages))
    }

    pub fn manifest(&self, pages: Vec<ChapterPage>, downloaded: bool) -> CachedChapter {
        CachedChapter {
            url: self.wanted.key.clone(),
            label: self.wanted.chapter.label(),
            series: self.wanted.series.clone(),
            series_id: self.wanted.series_id,
            source: self.wanted.source.clone(),
            chapter: Some(self.wanted.chapter.clone()),
            pages,
            refs: self.refs.lock().unwrap_or_else(|e| e.into_inner()).1.clone(),
            fetched: cache::now_ms(),
            downloaded,
        }
    }

    /// Brings one page to the disk and gives its size.
    pub fn fetch(&self, index: usize, cancel: &AtomicBool) -> Result<(u32, u32), Trouble> {
        let file = cache::page_file(index);
        let mut trouble = Trouble::new("missing", "The chapter has no such page");
        for attempt in 0..self.retries.max(1) {
            if attempt > 0 {
                let base = if trouble.kind == "rate" { 2000 } else { 400 };
                pause(Duration::from_millis((base << attempt.min(3)).min(8000)), cancel)?;
            }
            let (asked, page) = {
                let refs = self.refs.lock().unwrap_or_else(|e| e.into_inner());
                let Some(page) = refs.1.get(index) else { return Err(trouble) };
                (refs.0, page.clone())
            };
            match self.fetch_once(&page, &file, cancel) {
                Ok(size) => return Ok(size),
                Err(e) if e.kind == "cancelled" => return Err(e),
                Err(e) => trouble = e,
            }
            if let Some(mirror) = mirror(&page.url) {
                if let Ok(size) = self.fetch_once(&Page { url: mirror, ..page }, &file, cancel) {
                    return Ok(size);
                }
            }
            if refused(&trouble) {
                self.renew(asked, cancel);
            } else if !trouble.may_pass() && trouble.kind != "image" {
                break;
            }
        }
        Err(trouble)
    }

    fn fetch_once(&self, page: &Page, file: &str, cancel: &AtomicBool) -> Result<(u32, u32), Trouble> {
        let arriving = cache::arriving_path(&self.wanted.key, file);
        self.bridge.page(&self.wanted.source, page, &arriving, Some(cancel))?;
        cache::accept_page(&self.wanted.key, file, &arriving).map_err(|e| Trouble::new("image", e))
    }

    /// Asks for the page addresses again, unless another thread just did.
    fn renew(&self, asked: u32, cancel: &AtomicBool) {
        let mut refs = self.refs.lock().unwrap_or_else(|e| e.into_inner());
        if refs.0 != asked || refs.0 >= 3 {
            return;
        }
        refs.0 += 1;
        let answer = self.bridge.pages(&self.wanted.source, &self.wanted.chapter, Some(cancel));
        if let Ok(new) = answer {
            if new.len() == refs.1.len() {
                refs.1 = new;
            }
        }
    }
}

/// The site won't give the page at this address, which is how an expired one looks.
fn refused(trouble: &Trouble) -> bool {
    ["HTTP 403", "HTTP 404", "HTTP 410", "HTTP 401"].iter().any(|code| trouble.message.contains(code))
}

fn ask(
    bridge: &Bridge,
    wanted: &Wanted,
    retries: usize,
    cancel: Option<&AtomicBool>,
) -> Result<Vec<Page>, Trouble> {
    let never = AtomicBool::new(false);
    let mut answer = bridge.pages(&wanted.source, &wanted.chapter, cancel);
    for attempt in 1..retries.max(1) {
        match &answer {
            Err(e) if e.may_pass() => {}
            _ => break,
        }
        pause(Duration::from_millis(600 << attempt.min(3)), cancel.unwrap_or(&never))?;
        answer = bridge.pages(&wanted.source, &wanted.chapter, cancel);
    }
    answer
}

/// Waits, unless told to stop meanwhile.
pub fn pause(delay: Duration, cancel: &AtomicBool) -> Result<(), Trouble> {
    let until = Instant::now() + delay;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(Trouble::cancelled());
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(());
        }
        std::thread::sleep(left.min(Duration::from_millis(50)));
    }
}

/// DemonicScans serves the same images from two hosts, and one of them is often down.
fn mirror(url: &str) -> Option<String> {
    let (a, b) = ("demoniclibs.com", "librarydm.com");
    if url.contains(a) {
        Some(url.replace(a, b))
    } else if url.contains(b) {
        Some(url.replace(b, a))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pause_ends_when_told_to() {
        let started = Instant::now();
        assert!(pause(Duration::from_secs(9), &AtomicBool::new(true)).is_err());
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(pause(Duration::from_millis(5), &AtomicBool::new(false)).is_ok());
    }

    #[test]
    fn expired_addresses_are_told_from_other_troubles() {
        assert!(refused(&Trouble::new("network", "HTTP 403")));
        assert!(!refused(&Trouble::new("timeout", "The site took too long to answer")));
    }

    #[test]
    fn known_pages_need_no_source() {
        let _dir = crate::testing::data_dir();
        let manga = Manga { source: "X".into(), title: "T".into(), id: 3, ..Default::default() };
        let chapter = Chapter { id: 1, url: "/1".into(), ..Default::default() };
        let wanted = Wanted::new(&manga, &chapter);
        let off = Bridge::new(std::env::temp_dir(), false);
        assert!(Pages::list(&off, wanted.clone(), 1, None).is_err());
        cache::save_chapter(&CachedChapter {
            url: wanted.key.clone(),
            pages: vec![ChapterPage { file: cache::page_file(0), w: 4, h: 9 }],
            refs: vec![Page { id: 1, url: "u".into(), preview: String::new() }],
            fetched: cache::now_ms(),
            ..Default::default()
        });
        let (pages, sizes) = Pages::list(&off, wanted, 1, None).ok().expect("the list is on disk");
        assert_eq!((sizes[0].w, sizes[0].h), (4, 9));
        assert_eq!(pages.manifest(sizes, true).series_id, 3);
    }
}
