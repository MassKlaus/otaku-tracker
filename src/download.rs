//! The download queue: chapters of any series, one or two at a time, each with several pages at
//! once. It can be paused, reordered and retried, it survives a restart, and a page that fails
//! never costs the pages that didn't.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use rune::{AppHandle, Tx};
use serde::{Deserialize, Serialize};

use crate::bridge::{Bridge, Trouble};
use crate::cache;
use crate::fetch::{self, Pages, Wanted};
use crate::model::{Chapter, Manga};
use crate::{State, debug};

/// How the queue works, from the settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DownloadConfig {
    pub pages_at_once: usize,
    pub chapters_at_once: usize,
    pub retries: usize,
    /// A pause after each page, for sites that mind being hurried.
    pub delay_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JobStatus {
    Queued,
    Listing,
    Downloading { done: usize, total: usize },
    Paused { done: usize, total: usize },
    Completed { pages: usize },
    Failed { error: String, done: usize, total: usize },
}

impl JobStatus {
    pub fn is_active(&self) -> bool {
        matches!(self, JobStatus::Listing | JobStatus::Downloading { .. })
    }

    pub fn is_failed(&self) -> bool {
        matches!(self, JobStatus::Failed { .. })
    }

    /// Still has something to do, now or once it is resumed.
    pub fn is_unfinished(&self) -> bool {
        !matches!(self, JobStatus::Completed { .. })
    }

    pub fn progress(&self) -> Option<(usize, usize)> {
        match self {
            JobStatus::Downloading { done, total }
            | JobStatus::Paused { done, total }
            | JobStatus::Failed { done, total, .. } => Some((*done, *total)),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct DownloadJob {
    pub id: u64,
    pub wanted: Wanted,
    pub label: String,
    pub status: JobStatus,
    /// Get every page again, even those on disk.
    pub overwrite: bool,
}

/// The queue at one moment, for drawing.
#[derive(Clone, Debug, Default)]
pub struct QueueSnapshot {
    pub paused: bool,
    pub jobs: Vec<DownloadJob>,
    pub by_key: HashMap<String, JobStatus>,
    pub active: usize,
    pub queued: usize,
    pub held: usize,
    pub failed: usize,
    pub completed: usize,
}

impl QueueSnapshot {
    pub fn is_busy(&self) -> bool {
        self.active + self.queued > 0
    }
}

/// What the queue looks like on disk.
#[derive(Default, Serialize, Deserialize)]
pub struct SavedQueue {
    paused: bool,
    jobs: Vec<SavedJob>,
}

#[derive(Serialize, Deserialize)]
struct SavedJob {
    source: String,
    series: String,
    series_id: i64,
    chapter: Chapter,
    held: bool,
}

struct Control {
    stop: Arc<AtomicBool>,
    /// It was stopped to go on later, not to be dropped.
    hold: Arc<AtomicBool>,
}

struct Queue {
    paused: bool,
    config: DownloadConfig,
    jobs: Vec<DownloadJob>,
    running: HashMap<u64, Control>,
    next_id: u64,
}

impl Queue {
    fn snapshot(&self) -> QueueSnapshot {
        let mut snap = QueueSnapshot { paused: self.paused, jobs: self.jobs.clone(), ..Default::default() };
        for job in &self.jobs {
            snap.by_key.insert(job.wanted.key.clone(), job.status.clone());
            *match job.status {
                JobStatus::Listing | JobStatus::Downloading { .. } => &mut snap.active,
                JobStatus::Queued => &mut snap.queued,
                JobStatus::Paused { .. } => &mut snap.held,
                JobStatus::Failed { .. } => &mut snap.failed,
                JobStatus::Completed { .. } => &mut snap.completed,
            } += 1;
        }
        snap
    }

    fn saved(&self) -> SavedQueue {
        let unfinished = self.jobs.iter().filter(|j| j.status.is_unfinished());
        SavedQueue {
            paused: self.paused,
            jobs: unfinished
                .map(|j| SavedJob {
                    source: j.wanted.source.clone(),
                    series: j.wanted.series.clone(),
                    series_id: j.wanted.series_id,
                    chapter: j.wanted.chapter.clone(),
                    held: matches!(j.status, JobStatus::Paused { .. }),
                })
                .collect(),
        }
    }

    fn add(&mut self, wanted: Wanted, status: JobStatus, overwrite: bool) {
        self.next_id += 1;
        let label = wanted.chapter.label();
        self.jobs.push(DownloadJob { id: self.next_id, wanted, label, status, overwrite });
    }

    fn job(&mut self, id: u64) -> Option<&mut DownloadJob> {
        self.jobs.iter_mut().find(|j| j.id == id)
    }

    fn stop(&self, id: u64, hold: bool) -> bool {
        let Some(control) = self.running.get(&id) else { return false };
        control.hold.store(hold, Ordering::Relaxed);
        control.stop.store(true, Ordering::Relaxed);
        true
    }
}

struct Shared {
    queue: Mutex<Queue>,
    wake: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// What to do with one job, or with all of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    PauseAll,
    ResumeAll,
    CancelAll,
    RetryFailed,
    ClearCompleted,
    Pause(u64),
    Resume(u64),
    Cancel(u64),
    Retry(u64),
    First(u64),
}

pub struct DownloadManager {
    shared: Arc<Shared>,
}

impl DownloadManager {
    pub fn new(handle: Option<AppHandle<State>>, bridge: Bridge, config: DownloadConfig, saved: SavedQueue) -> Self {
        let mut queue =
            Queue { paused: saved.paused, config, jobs: Vec::new(), running: HashMap::new(), next_id: 0 };
        for job in saved.jobs {
            let status = if job.held { JobStatus::Paused { done: 0, total: 0 } } else { JobStatus::Queued };
            let manga = Manga {
                source: job.source,
                title: job.series,
                id: job.series_id,
                ..Default::default()
            };
            queue.add(Wanted::new(&manga, &job.chapter), status, false);
        }
        let shared = Arc::new(Shared { queue: Mutex::new(queue), wake: Condvar::new() });
        if let Some(handle) = handle {
            for n in 0..2 {
                let (shared, handle, bridge) = (Arc::clone(&shared), handle.clone(), bridge.clone());
                let _ = std::thread::Builder::new()
                    .name(format!("download-{n}"))
                    .spawn(move || work(&shared, &handle, &bridge));
            }
        }
        DownloadManager { shared }
    }

    pub fn snapshot(&self) -> QueueSnapshot {
        self.shared.lock().snapshot()
    }

    pub fn saved(&self) -> SavedQueue {
        self.shared.lock().saved()
    }

    pub fn set_config(&self, config: DownloadConfig) {
        self.shared.lock().config = config;
        self.shared.wake.notify_all();
    }

    /// Adds chapters to the queue, leaving out those it has and those on disk. Returns how many
    /// were added.
    pub fn enqueue(&self, manga: &Manga, chapters: &[Chapter], overwrite: bool) -> usize {
        let mut queue = self.shared.lock();
        let mut added = 0;
        for chapter in chapters {
            let wanted = Wanted::new(manga, chapter);
            let waiting = queue
                .jobs
                .iter()
                .any(|j| j.wanted.key == wanted.key && j.status.is_unfinished() && !j.status.is_failed());
            if waiting || !overwrite && cache::is_downloaded(&wanted.key) {
                continue;
            }
            queue.jobs.retain(|j| j.wanted.key != wanted.key);
            queue.add(wanted, JobStatus::Queued, overwrite);
            added += 1;
        }
        if added > 0 {
            queue.paused = false;
        }
        drop(queue);
        self.shared.wake.notify_all();
        added
    }

    pub fn order(&self, order: Order) {
        let mut queue = self.shared.lock();
        match order {
            Order::PauseAll => {
                queue.paused = true;
                let running: Vec<u64> = queue.running.keys().copied().collect();
                for id in running {
                    queue.stop(id, true);
                }
            }
            Order::ResumeAll => {
                queue.paused = false;
                for job in &mut queue.jobs {
                    if matches!(job.status, JobStatus::Paused { .. }) {
                        job.status = JobStatus::Queued;
                    }
                }
            }
            Order::CancelAll => {
                let running: Vec<u64> = queue.running.keys().copied().collect();
                for id in running {
                    queue.stop(id, false);
                }
                queue.jobs.retain(|j| !j.status.is_unfinished());
                queue.paused = false;
            }
            Order::RetryFailed => {
                queue.paused = false;
                for job in &mut queue.jobs {
                    if job.status.is_failed() {
                        job.status = JobStatus::Queued;
                    }
                }
            }
            Order::ClearCompleted => queue.jobs.retain(|j| j.status.is_unfinished()),
            Order::Pause(id) => {
                if !queue.stop(id, true) {
                    if let Some(job) = queue.job(id).filter(|j| j.status == JobStatus::Queued) {
                        job.status = JobStatus::Paused { done: 0, total: 0 };
                    }
                }
            }
            Order::Resume(id) | Order::Retry(id) => {
                queue.paused = false;
                if let Some(job) = queue.job(id).filter(|j| !j.status.is_active() && j.status.is_unfinished()) {
                    job.status = JobStatus::Queued;
                }
            }
            Order::Cancel(id) => {
                queue.stop(id, false);
                queue.jobs.retain(|j| j.id != id);
            }
            Order::First(id) => {
                let first = queue.jobs.iter().position(|j| j.status == JobStatus::Queued);
                let at = queue.jobs.iter().position(|j| j.id == id);
                if let (Some(first), Some(at)) = (first, at) {
                    if at > first {
                        let job = queue.jobs.remove(at);
                        queue.jobs.insert(first, job);
                    }
                }
            }
        }
        drop(queue);
        debug::event("download_order", serde_json::json!({"order": format!("{order:?}")}));
        self.shared.wake.notify_all();
    }
}

fn show(shared: &Shared, handle: &AppHandle<State>, settled: bool) {
    let snap = shared.lock().snapshot();
    handle.update(move |s: &mut State, _: &mut Tx| {
        s.queue = snap;
        if settled {
            s.save_queue();
            s.rescan_cache();
        }
    });
}

fn work(shared: &Shared, handle: &AppHandle<State>, bridge: &Bridge) {
    loop {
        let (job, config, stop, hold) = next(shared);
        show(shared, handle, false);
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run(shared, handle, bridge, &job, config, &stop)
        }))
        .unwrap_or_else(|panic| Err((Trouble::new("bug", debug::panic_text(panic.as_ref())), 0, 0)));
        {
            let mut queue = shared.lock();
            queue.running.remove(&job.id);
            let status = match outcome {
                Ok(pages) => Some(JobStatus::Completed { pages }),
                Err((e, done, total)) if e.kind == "cancelled" => {
                    hold.load(Ordering::Relaxed).then_some(JobStatus::Paused { done, total })
                }
                Err((e, done, total)) => {
                    debug::event(
                        "download_failed",
                        serde_json::json!({"key": job.wanted.key, "kind": e.kind, "error": e.message}),
                    );
                    Some(JobStatus::Failed { error: e.message, done, total })
                }
            };
            match status {
                Some(status) => {
                    // Held by "pause all" is only waiting: "resume" is one button for all of them.
                    if let Some(slot) = queue.job(job.id) {
                        slot.status = status;
                    }
                }
                None => queue.jobs.retain(|j| j.id != job.id),
            }
        }
        show(shared, handle, true);
        shared.wake.notify_all();
    }
}

type Next = (DownloadJob, DownloadConfig, Arc<AtomicBool>, Arc<AtomicBool>);

/// Waits for a job this thread may start.
fn next(shared: &Shared) -> Next {
    let mut queue = shared.lock();
    loop {
        if !queue.paused && queue.running.len() < queue.config.chapters_at_once.clamp(1, 2) {
            let config = queue.config;
            if let Some(job) = queue.jobs.iter_mut().find(|j| j.status == JobStatus::Queued) {
                job.status = JobStatus::Listing;
                let job = job.clone();
                let (stop, hold) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
                queue.running.insert(job.id, Control { stop: Arc::clone(&stop), hold: Arc::clone(&hold) });
                return (job, config, stop, hold);
            }
        }
        queue = shared.wake.wait(queue).unwrap_or_else(|e| e.into_inner());
    }
}

/// Gets one chapter. An error comes with how many pages there are and how many made it.
fn run(
    shared: &Shared,
    handle: &AppHandle<State>,
    bridge: &Bridge,
    job: &DownloadJob,
    config: DownloadConfig,
    stop: &AtomicBool,
) -> Result<usize, (Trouble, usize, usize)> {
    let key = &job.wanted.key;
    if job.overwrite {
        cache::forget_chapter(key);
    }
    // A chapter that was read from start to end only has to be kept.
    if let Some(mut whole) = cache::load_manifest(key).filter(|c| c.is_complete()) {
        whole.downloaded = true;
        whole.series = job.wanted.series.clone();
        whole.series_id = job.wanted.series_id;
        whole.source = job.wanted.source.clone();
        whole.chapter = Some(job.wanted.chapter.clone());
        cache::save_chapter(&whole);
        return Ok(whole.pages.len());
    }
    let (pages, sizes) = Pages::list(bridge, job.wanted.clone(), config.retries, Some(stop))
        .map_err(|e| (e, 0, 0))?;
    let total = sizes.len();
    let (next, done) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let sizes = Mutex::new(sizes);
    let trouble: Mutex<Option<Trouble>> = Mutex::new(None);
    let shown = Mutex::new(Instant::now() - Duration::from_secs(1));
    let report = |count: usize| {
        let mut shown = shown.lock().unwrap_or_else(|e| e.into_inner());
        if count < total && shown.elapsed() < Duration::from_millis(100) {
            return;
        }
        *shown = Instant::now();
        if let Some(slot) = shared.lock().job(job.id) {
            slot.status = JobStatus::Downloading { done: count, total };
        }
        show(shared, handle, false);
    };
    report(0);
    std::thread::scope(|scope| {
        for _ in 0..config.pages_at_once.clamp(1, 8).min(total) {
            scope.spawn(|| {
                while !stop.load(Ordering::Relaxed) {
                    let page = next.fetch_add(1, Ordering::Relaxed);
                    if page >= total {
                        break;
                    }
                    let on_disk = cache::read_page(key, &cache::page_file(page))
                        .and_then(|bytes| crate::picture::validate(&bytes).ok());
                    let fetched = on_disk.is_none();
                    match on_disk.map_or_else(|| pages.fetch(page, stop), Ok) {
                        Ok((w, h)) => {
                            let mut sizes = sizes.lock().unwrap_or_else(|e| e.into_inner());
                            (sizes[page].w, sizes[page].h) = (w, h);
                            drop(sizes);
                            report(done.fetch_add(1, Ordering::Relaxed) + 1);
                            if fetched && config.delay_ms > 0 {
                                let _ = fetch::pause(Duration::from_millis(config.delay_ms), stop);
                            }
                        }
                        Err(e) => {
                            trouble.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert(e);
                        }
                    }
                }
            });
        }
    });
    let done = done.into_inner();
    let sizes = sizes.into_inner().unwrap_or_else(|e| e.into_inner());
    if done == total {
        cache::save_chapter(&pages.manifest(sizes, true));
        return Ok(total);
    }
    cache::save_chapter_for_reading(&pages.manifest(sizes, false));
    if stop.load(Ordering::Relaxed) {
        return Err((Trouble::cancelled(), done, total));
    }
    let mut trouble = trouble
        .into_inner()
        .unwrap_or_else(|e| e.into_inner())
        .unwrap_or_else(|| Trouble::new("network", "Some pages didn't arrive"));
    let missing = total - done;
    trouble.message = format!("{missing} of {total} pages missing: {}", trouble.message);
    Err((trouble, done, total))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manager() -> DownloadManager {
        let config = DownloadConfig { pages_at_once: 4, chapters_at_once: 1, retries: 1, delay_ms: 0 };
        let off = Bridge::new(std::env::temp_dir(), false);
        DownloadManager::new(None, off, config, SavedQueue::default())
    }

    fn series(chapters: i64) -> (Manga, Vec<Chapter>) {
        let manga = Manga { source: "X".into(), title: "Series".into(), id: 1, ..Default::default() };
        let chapters = (1..=chapters)
            .map(|n| Chapter { id: n, number: n as f64, url: format!("/{n}"), ..Default::default() })
            .collect();
        (manga, chapters)
    }

    #[test]
    fn a_chapter_is_queued_once() {
        let _dir = crate::testing::data_dir();
        let queue = manager();
        let (manga, chapters) = series(3);
        assert_eq!(queue.enqueue(&manga, &chapters[..2], false), 2);
        assert_eq!(queue.enqueue(&manga, &chapters, false), 1);
        assert_eq!(queue.snapshot().queued, 3);
    }

    #[test]
    fn downloaded_chapters_are_left_out_unless_asked_for() {
        let _dir = crate::testing::data_dir();
        let queue = manager();
        let (manga, chapters) = series(1);
        let key = Wanted::new(&manga, &chapters[0]).key;
        cache::write_page(&key, "0000.img", &[1]);
        cache::save_chapter(&cache::CachedChapter {
            url: key,
            pages: vec![cache::ChapterPage { file: "0000.img".into(), w: 1, h: 1 }],
            downloaded: true,
            ..Default::default()
        });
        assert_eq!(queue.enqueue(&manga, &chapters, false), 0);
        assert_eq!(queue.enqueue(&manga, &chapters, true), 1);
    }

    #[test]
    fn jobs_can_be_held_moved_and_dropped() {
        let _dir = crate::testing::data_dir();
        let queue = manager();
        let (manga, chapters) = series(3);
        queue.enqueue(&manga, &chapters, false);
        let ids: Vec<u64> = queue.snapshot().jobs.iter().map(|j| j.id).collect();
        queue.order(Order::First(ids[2]));
        assert_eq!(queue.snapshot().jobs[0].id, ids[2]);
        queue.order(Order::Pause(ids[0]));
        assert_eq!(queue.snapshot().held, 1);
        queue.order(Order::ResumeAll);
        assert_eq!(queue.snapshot().queued, 3);
        queue.order(Order::Cancel(ids[1]));
        assert_eq!(queue.snapshot().jobs.len(), 2);
        queue.order(Order::PauseAll);
        assert!(queue.snapshot().paused);
        queue.order(Order::CancelAll);
        assert!(queue.snapshot().jobs.is_empty() && !queue.snapshot().paused);
    }

    #[test]
    fn the_queue_survives_a_restart() {
        let _dir = crate::testing::data_dir();
        let queue = manager();
        let (manga, chapters) = series(2);
        queue.enqueue(&manga, &chapters, false);
        let second = queue.snapshot().jobs[1].id;
        queue.order(Order::Pause(second));
        let saved = serde_json::from_str(&serde_json::to_string(&queue.saved()).unwrap()).unwrap();
        let config = DownloadConfig { pages_at_once: 4, chapters_at_once: 1, retries: 1, delay_ms: 0 };
        let again =
            DownloadManager::new(None, Bridge::new(std::env::temp_dir(), false), config, saved).snapshot();
        assert_eq!((again.queued, again.held), (1, 1));
        assert_eq!(again.jobs[0].wanted, queue.snapshot().jobs[0].wanted);
    }
}
