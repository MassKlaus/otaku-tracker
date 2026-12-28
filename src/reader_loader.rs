//! Loads the pages of the open chapter: the one being looked at first, then the ones ahead, then
//! the one behind. A page is never fetched twice at once, and closing the chapter stops it all.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;

use rune::{AppHandle, Tx};

use crate::fetch::Pages;
use crate::reader::{PagePixels, fill_tiles};
use crate::{State, cache, debug, picture};

struct QueueState {
    focus: usize,
    pending: HashSet<usize>,
    in_flight: HashSet<usize>,
    targets: HashMap<usize, PagePixels>,
}

struct Shared {
    cancelled: AtomicBool,
    queue: Mutex<QueueState>,
    wake: Condvar,
}

/// What a chapter's loader needs to know.
pub struct LoaderSpec {
    pub session: u64,
    /// The chapter's key in the cache.
    pub key: String,
    /// Where missing pages come from; `None` when the whole chapter is on disk.
    pub pages: Option<Pages>,
}

/// Handle owned by `Reading`. Dropping it cancels every in-flight fetch/decode and stops workers.
pub struct ReaderLoader {
    shared: Arc<Shared>,
    key: String,
}

impl ReaderLoader {
    pub fn start(spec: LoaderSpec, handle: Option<AppHandle<State>>) -> Self {
        let shared = Arc::new(Shared {
            cancelled: AtomicBool::new(false),
            queue: Mutex::new(QueueState {
                focus: 0,
                pending: HashSet::new(),
                in_flight: HashSet::new(),
                targets: HashMap::new(),
            }),
            wake: Condvar::new(),
        });

        let key = spec.key.clone();

        if let Some(app_handle) = handle {
            let worker_count = if spec.pages.is_none() { 2 } else { 4 };
            let spec = Arc::new(spec);
            for worker_idx in 0..worker_count {
                let shared_ref = Arc::clone(&shared);
                let spec_ref = Arc::clone(&spec);
                let handle_ref = app_handle.clone();
                let _ = std::thread::Builder::new()
                    .name(format!("reader-worker-{worker_idx}"))
                    .spawn(move || worker_loop(shared_ref, spec_ref, handle_ref));
            }
        }

        Self { shared, key }
    }

    /// Updates which page is currently at the top of the viewport so workers prioritize around it.
    pub fn set_focus(&self, page: usize) {
        let mut q = self.shared.queue.lock().unwrap_or_else(|e| e.into_inner());
        q.focus = page;
    }

    /// Enqueues a page unless it is already decoded, pending, or in flight. Returns `true` if newly
    /// queued.
    pub fn request(&self, page: usize, pixels: PagePixels) -> bool {
        if pixels.ready() {
            return false;
        }
        let mut q = self.shared.queue.lock().unwrap_or_else(|e| e.into_inner());
        if q.pending.contains(&page) || q.in_flight.contains(&page) {
            return false;
        }
        q.pending.insert(page);
        q.targets.insert(page, pixels);
        self.shared.wake.notify_one();
        true
    }

    /// Purges any potentially corrupt cached file for `page` and re-queues it with focus priority.
    pub fn retry(&self, page: usize, pixels: PagePixels) {
        cache::remove_page(&self.key, &cache::page_file(page));
        let mut q = self.shared.queue.lock().unwrap_or_else(|e| e.into_inner());
        q.focus = page;
        q.in_flight.remove(&page);
        q.pending.insert(page);
        q.targets.insert(page, pixels);
        self.shared.wake.notify_all();
    }

    #[cfg(test)]
    pub fn is_queued(&self, page: usize) -> bool {
        let q = self.shared.queue.lock().unwrap_or_else(|e| e.into_inner());
        q.pending.contains(&page) || q.in_flight.contains(&page)
    }
}

impl Drop for ReaderLoader {
    fn drop(&mut self) {
        self.shared.cancelled.store(true, Ordering::Relaxed);
        self.shared.wake.notify_all();
    }
}

/// Priority score for picking the next page to load:
/// 0 for `focus`, then `+1` (1), `-1` (2), `+2` (3), `-2` (4), `+3` (5)...
fn priority_key(page: usize, focus: usize) -> usize {
    if page == focus {
        0
    } else if page > focus {
        (page - focus) * 2 - 1
    } else {
        (focus - page) * 2
    }
}

fn worker_loop(shared: Arc<Shared>, spec: Arc<LoaderSpec>, handle: AppHandle<State>) {
    loop {
        let (page, pixels) = {
            let mut q = shared.queue.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if shared.cancelled.load(Ordering::Relaxed) {
                    return;
                }
                if !q.pending.is_empty() {
                    let focus = q.focus;
                    let best = *q
                        .pending
                        .iter()
                        .min_by_key(|&&p| (priority_key(p, focus), p))
                        .unwrap();
                    q.pending.remove(&best);
                    let Some(pixels) = q.targets.remove(&best) else {
                        continue;
                    };
                    if pixels.ready() {
                        continue;
                    }
                    q.in_flight.insert(best);
                    break (best, pixels);
                }
                q = shared.wake.wait(q).unwrap_or_else(|e| e.into_inner());
            }
        };

        let started = Instant::now();
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            load_one_page(&shared, &spec, page, &pixels)
        }));

        {
            let mut q = shared.queue.lock().unwrap_or_else(|e| e.into_inner());
            q.in_flight.remove(&page);
        }

        if shared.cancelled.load(Ordering::Relaxed) {
            return;
        }

        let (problem, dims) = match outcome {
            Ok(Ok(dims)) => (None, Some(dims)),
            Ok(Err(error)) => (Some(error), None),
            Err(payload) => {
                let message = debug::panic_text(payload.as_ref());
                debug::event(
                    "page_panic",
                    serde_json::json!({"page": page, "message": message}),
                );
                (Some(format!("the page worker panicked: {message}")), None)
            }
        };

        if debug::enabled() {
            debug::event(
                "page_end",
                serde_json::json!({
                    "page": page,
                    "ms": started.elapsed().as_millis(),
                    "error": problem,
                    "size": dims,
                }),
            );
        }

        let session = spec.session;
        handle.update(move |s: &mut State, _: &mut Tx| {
            if s.reading.as_ref().is_none_or(|r| r.session != session) {
                return;
            }
            match (problem, dims) {
                (None, Some((w, h))) => s.page_loaded(page, w, h),
                (problem, _) => s.page_failed(page, problem.unwrap_or_default()),
            }
        });
    }
}

fn load_one_page(
    shared: &Shared,
    spec: &LoaderSpec,
    page: usize,
    pixels: &PagePixels,
) -> Result<(u32, u32), String> {
    let file = cache::page_file(page);
    let stopped = || shared.cancelled.load(Ordering::Relaxed);
    // What is on disk may be damaged, so it gets one more chance from the site.
    for fetched in [false, true] {
        if fetched {
            let pages = spec.pages.as_ref().ok_or("this page is damaged; refresh the chapter")?;
            let (w, h) = pages.fetch(page, &shared.cancelled).map_err(|e| e.message)?;
            cache::note_page_size(&spec.key, page, w, h);
        }
        if stopped() {
            return Err("cancelled".to_string());
        }
        let Some(bytes) = cache::read_page(&spec.key, &file) else { continue };
        match picture::decode(&bytes) {
            Ok((w, h, rgba)) => {
                if stopped() {
                    return Err("cancelled".to_string());
                }
                fill_tiles(pixels, w, h, &rgba);
                return Ok((w, h));
            }
            Err(e) if fetched => return Err(e),
            Err(_) if spec.pages.is_some() => cache::remove_page(&spec.key, &file),
            Err(_) => {}
        }
    }
    Err("the page could not be read from disk".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn priority_puts_focus_first_then_ahead_then_behind() {
        let mut pages = vec![0, 1, 2, 3, 4, 5, 6, 7];
        pages.sort_by_key(|&p| priority_key(p, 3));
        assert_eq!(pages, [3, 4, 2, 5, 1, 6, 0, 7]);
    }

    #[test]
    fn loader_deduplicates_requests() {
        let loader = ReaderLoader::start(
            LoaderSpec { session: 1, key: "X|/1".into(), pages: None },
            None,
        );
        let px = PagePixels::new(100);
        assert!(loader.request(0, px.clone()));
        assert!(!loader.request(0, px.clone()), "duplicate request is ignored");
        assert!(loader.is_queued(0));
    }
}
