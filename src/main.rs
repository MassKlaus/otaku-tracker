//! Otaku Tracker: a GUI-first personal tracker for anime, manga/webtoons and anything else
//! worth logging by hand, drawn entirely with Rune.
//!
//! `cargo run` opens the window. `cargo run -- --snap library.png --scene library` renders the
//! same view headlessly, which is how the layout gets checked without a display.

mod cache;
mod debug;
mod scrape;
mod sources;

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

/// Batch ids for chapter downloads, so a superseded batch's updates are ignored.
static NEXT_BATCH: AtomicU64 = AtomicU64::new(1);

use rune::tok::{self, type_};
use rune::{
    AppHandle, AppSpec, Color, Cx, El, Icon, Key, KeyEvent, Pixels, ScrollSpec, SurfaceFit, TextEdit,
    Tx, WheelEvent, col, el, row, text, text_input,
};

/// What kind of thing an entry is. Picks the cover tint and the label on the card.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Media {
    Anime,
    Manga,
    Manhwa,
    Manual,
}

impl Media {
    fn label(self) -> &'static str {
        match self {
            Media::Anime => "Anime",
            Media::Manga => "Manga",
            Media::Manhwa => "Manhwa",
            Media::Manual => "Manual",
        }
    }

    /// Which of Rune's accent tokens the cover is tinted with.
    fn accent(self) -> usize {
        match self {
            Media::Anime => 1,
            Media::Manga => 0,
            Media::Manhwa => 2,
            Media::Manual => 3,
        }
    }
}

/// Where an entry came from. Either a site from the generated catalog, or a free-form note for
/// anything the catalogs don't cover yet.
struct Source {
    name: &'static str,
    host: &'static str,
    /// `true` when the site was looked up in `sources::all()`.
    catalogued: bool,
}

impl Source {
    /// A site from `assets/sources.json`, found by its host.
    fn catalog(host: &str) -> Option<Self> {
        let site = sources::by_domain(host)?;
        Some(Self {
            name: site.title.as_str(),
            host: site.domain.as_str(),
            catalogued: true,
        })
    }

    const MANUAL: Self = Self {
        name: "Added by hand",
        host: "manual entry",
        catalogued: false,
    };

    /// The site's home page, when the host is a real domain.
    fn home(&self) -> Option<String> {
        self.host.contains('.').then(|| format!("https://{}", self.host))
    }
}

struct Entry {
    title: &'static str,
    description: &'static str,
    media: Media,
    source: Source,
    /// Stand-in for the manual's or volume's thumbnail until real cover art is wired up.
    cover_mark: &'static str,
}

/// What a source screen is showing: the scrape, in its three states, cached per site.
#[derive(Debug)]
enum Feed {
    Loading,
    Loaded(Vec<scrape::Listing>),
    Failed(String),
}

/// A series opened for reading: its cover (filled in from a worker thread) and the chapter scrape.
struct Reader {
    cover: Pixels,
    state: ReadState,
}

enum ReadState {
    Loading,
    Ready(Box<scrape::Series>),
    Failed(String),
}

/// Site icons for the catalog: four workers fetch and cache them, and the grid shows each one as
/// it lands. Headless runs (tests, snapshots) have no workers and no network.
struct FaviconCache {
    icons: Mutex<HashMap<String, Pixels>>,
    requested: Mutex<HashSet<String>>,
    /// Hosts with no icon on disk, so a render doesn't retry the read every frame.
    missing: Mutex<HashSet<String>>,
    jobs: Mutex<Vec<String>>,
    wake: std::sync::Condvar,
    enabled: bool,
}

impl FaviconCache {
    fn new(handle: Option<AppHandle<State>>) -> std::sync::Arc<Self> {
        let cache = std::sync::Arc::new(Self {
            icons: Mutex::new(HashMap::new()),
            requested: Mutex::new(HashSet::new()),
            missing: Mutex::new(HashSet::new()),
            jobs: Mutex::new(Vec::new()),
            wake: std::sync::Condvar::new(),
            enabled: handle.is_some(),
        });
        let Some(handle) = handle else { return cache };
        for _ in 0..4 {
            let store = std::sync::Arc::clone(&cache);
            let handle = handle.clone();
            std::thread::spawn(move || loop {
                let host = {
                    let mut jobs = store.jobs.lock().unwrap();
                    loop {
                        if let Some(job) = jobs.pop() {
                            break job;
                        }
                        jobs = store.wake.wait(jobs).unwrap();
                    }
                };
                if store.icons.lock().unwrap().contains_key(&host) {
                    continue;
                }
                let bytes = cache::load_favicon(&host)
                    .filter(|bytes| {
                        scrape::rgba_from_bytes(bytes)
                            .is_ok_and(|(w, h, _)| w >= 8 && h >= 8)
                    })
                    .or_else(|| fetch_favicon(&host));
                let Some(bytes) = bytes else { continue };
                let Ok((w, h, rgba)) = scrape::rgba_from_bytes(&bytes) else { continue };
                if w < 8 || h < 8 {
                    continue;
                }
                let pixels = Pixels::new();
                pixels.set(w, h, rgba);
                store.icons.lock().unwrap().insert(host, pixels);
                handle.update(|s: &mut State, _: &mut Tx| {
                    s.favicon_epoch = s.favicon_epoch.wrapping_add(1);
                });
            });
        }
        cache
    }

    /// The icon if it is already on disk or decoded; the caller falls back to an initial.
    fn icon(&self, host: &str) -> Option<Pixels> {
        if let Some(pixels) = self.icons.lock().unwrap().get(host) {
            return (pixels.size().0 > 0).then(|| pixels.clone());
        }
        if self.missing.lock().unwrap().contains(host) {
            return None;
        }
        let Some(bytes) = cache::load_favicon(host) else {
            self.missing.lock().unwrap().insert(host.to_string());
            return None;
        };
        let pixels = Pixels::new();
        show_cover(&pixels, &bytes);
        if pixels.size().0 < 8 || pixels.size().1 < 8 {
            self.missing.lock().unwrap().insert(host.to_string());
            return None;
        }
        self.icons.lock().unwrap().insert(host.to_string(), pixels.clone());
        Some(pixels)
    }

    /// Asks for a site's icon once; repeated calls (every frame) are free.
    fn ensure(&self, host: &str) {
        if !self.enabled || host.is_empty() {
            return;
        }
        if self.icons.lock().unwrap().contains_key(host) {
            return;
        }
        if !self.requested.lock().unwrap().insert(host.to_string()) {
            return;
        }
        self.jobs.lock().unwrap().push(host.to_string());
        self.wake.notify_one();
    }
}

/// The site's own `/favicon.ico`, or a 64 px copy from Google's favicon service.
fn fetch_favicon(host: &str) -> Option<Vec<u8>> {
    for url in [
        format!("https://{host}/favicon.ico"),
        format!("https://www.google.com/s2/favicons?domain={host}&sz=64"),
    ] {
        if let Ok(bytes) = scrape::icon_bytes(&url) {
            if let Ok((w, h, _)) = scrape::rgba_from_bytes(&bytes) {
                if w >= 8 && h >= 8 {
                    cache::save_favicon(host, &bytes);
                    return Some(bytes);
                }
            }
        }
    }
    None
}

/// A batch download running on a worker thread.
#[derive(Clone, Debug, Default)]
struct Downloads {
    /// Which batch this is, so updates from a superseded batch are dropped.
    id: u64,
    total_chapters: usize,
    done_chapters: usize,
    total_pages: usize,
    done_pages: usize,
    /// The chapter being fetched now.
    current: String,
    finished: bool,
    error: Option<String>,
}

/// Focus-mode zoom: a fraction of the window width, or 1:1 with the image's pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
enum ZoomMode {
    Factor(f32),
    /// One image pixel per device pixel, for full detail.
    Original,
}

/// The stops the zoom buttons move through, 10% to 300%.
const ZOOM_STOPS: [f32; 9] = [0.1, 0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 2.0, 3.0];

/// How long one page image may take before the reader marks it failed and moves on, instead of
/// letting a single dead image stall the whole chapter.
const PAGE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// How the reader lays a chapter out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum ReadMode {
    /// One page at a time, turning right to left.
    Manga,
    /// One page at a time, turning left to right.
    Comic,
    /// A vertical strip you scroll, as webtoons are drawn.
    #[default]
    Webtoon,
}

/// A page's image, cut into GPU-safe vertical tiles. Some sites serve a whole chapter page as a
/// single 20,000-pixel-tall image; one texture that tall exceeds the GPU's limit and the upload
/// dies, leaving the page on "loading" forever. Tiles keep every texture small and stack with no
/// seam in the strip.
#[derive(Clone)]
struct PagePixels {
    tiles: Vec<Pixels>,
    /// How many tiles the page actually uses; the rest are spare room for a page whose height is
    /// only learnt when its image arrives.
    needed: usize,
}

/// The tallest texture the reader uploads; 4096 is under every backend's 2D texture limit.
const MAX_TILE_HEIGHT: u32 = 4096;

/// Tiles made for a page whose height is not known yet: room for 64k pixels of strip.
const SPARE_TILES: usize = 16;

impl PagePixels {
    fn new(height: u32) -> Self {
        let needed = if height == 0 {
            1
        } else {
            (height as usize).div_ceil(MAX_TILE_HEIGHT as usize)
        };
        PagePixels {
            tiles: (0..needed).map(|_| Pixels::new()).collect(),
            needed,
        }
    }

    fn unknown() -> Self {
        PagePixels {
            tiles: (0..SPARE_TILES).map(|_| Pixels::new()).collect(),
            needed: SPARE_TILES,
        }
    }

    fn set_needed(&mut self, height: u32) {
        self.needed = ((height as usize).div_ceil(MAX_TILE_HEIGHT as usize))
            .clamp(1, self.tiles.len());
    }

    fn ready(&self) -> bool {
        self.tiles
            .iter()
            .take(self.needed)
            .all(|tile| tile.size().0 > 0)
    }

    fn clear(&mut self) {
        for tile in &mut self.tiles {
            *tile = Pixels::new();
        }
    }
}

/// Cuts a decoded page into vertical tiles and hands each one to its `Pixels`. `rgba` holds
/// `w * h * 4` bytes, rows top first.
fn fill_tiles(pixels: &PagePixels, w: u32, h: u32, rgba: &[u8]) {
    let stride = w as usize * 4;
    for (index, tile) in pixels.tiles.iter().enumerate() {
        let y0 = index * MAX_TILE_HEIGHT as usize;
        if y0 >= h as usize {
            break;
        }
        let rows = (h as usize - y0).min(MAX_TILE_HEIGHT as usize);
        let start = y0 * stride;
        let end = start + rows * stride;
        tile.set(w, rows as u32, rgba[start..end].to_vec());
    }
}

/// The chapter open in the reader: which page, and the pages decoded so far.
struct Reading {
    entry: usize,
    chapter: usize,
    page: usize,
    page_count: usize,
    /// Every page's pixel size, straight from the chapter manifest, so boxes can be laid out
    /// before any image is decoded.
    sizes: Vec<(u32, u32)>,
    /// One `PagePixels` per page, made up front: an element keeps its reference, so a page appears
    /// the moment the worker fills it, without rebuilding the view.
    pixels: HashMap<usize, PagePixels>,
    /// Pages already handed to the sequential worker.
    queued: HashSet<usize>,
    /// Pages that failed to decode, so they aren't requested again on every frame.
    failed: HashSet<usize>,
    /// Set when the current page failed to decode, so the reader never sits on Loading forever.
    page_error: Option<String>,
    /// Pages queued for the sequential preload worker.
    preload: Option<std::sync::mpsc::Sender<(usize, PagePixels)>>,
    /// The page at the top of the viewport, from the layout each build: the scroll position.
    scroll_page: std::cell::Cell<usize>,
    /// How far down that page the viewport starts, in the page image's own pixels. Keeping this
    /// in image pixels (not a fraction) is what stops the viewport moving when a streamed page's
    /// real height arrives: the same part of the image stays under the top edge.
    scroll_y: std::cell::Cell<f32>,
    /// The page the view last queued around, so a build only queues when the scroll crosses one.
    requested_from: std::cell::Cell<usize>,
    /// Whether the page list is still on its way, ready, or failed.
    status: ReadingStatus,
    /// Where to start once the page list arrives (resuming a series).
    resume_page: usize,
}

/// A chapter being opened: its page list arrives first, then its pages stream in as they are read.
enum ReadingStatus {
    Loading,
    Ready,
    Failed(String),
}

impl Reading {
    /// A chapter whose page list is still being fetched: the reader shows a notice meanwhile.
    fn waiting(entry: usize, chapter: usize) -> Self {
        Reading {
            entry,
            chapter,
            page: 0,
            page_count: 0,
            sizes: Vec::new(),
            pixels: HashMap::new(),
            queued: HashSet::new(),
            failed: HashSet::new(),
            page_error: None,
            preload: None,
            scroll_page: std::cell::Cell::new(0),
            scroll_y: std::cell::Cell::new(0.0),
            requested_from: std::cell::Cell::new(usize::MAX),
            status: ReadingStatus::Loading,
            resume_page: 0,
        }
    }
}

impl Reading {
    /// Asks the worker for a page, from the view (which only has `&State`).
    fn request(&self, page: usize) {
        if page >= self.page_count || self.failed.contains(&page) {
            return;
        }
        let Some(pixels) = self.pixels.get(&page) else { return };
        if pixels.ready() {
            return;
        }
        if let Some(sender) = &self.preload {
            let _ = sender.send((page, pixels.clone()));
        }
    }
}

/// Which screen is showing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Screen {
    /// Continue reading: what has progress.
    Recent,
    Library,
    Explore,
    Downloads,
    Settings,
    Entry(usize),
    /// A site's page, by catalog host.
    Source(&'static str),
    /// One chapter's pages, from State::reading.
    Reader,
}

/// System / pinned dark / pinned light.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum Appearance {
    #[default]
    System,
    Dark,
    Light,
}

/// The app's defaults, stored in the cache folder.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct Settings {
    appearance: Appearance,
    /// The layout every chapter opens in.
    mode: ReadMode,
    /// How many chapters a plain "Download" takes; 0 means all.
    download_count: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            appearance: Appearance::System,
            mode: ReadMode::Webtoon,
            download_count: 5,
        }
    }
}

/// Where a series was left off, stored per title.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct Progress {
    title: String,
    host: String,
    chapter: usize,
    label: String,
    page: usize,
    page_count: usize,
    /// Milliseconds since the epoch, for ordering.
    updated: u64,
}

/// How far a series has been read: every chapter numbered at or below `through` counts as read,
/// so a download can pick up right after the latest chapter the reader reached.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
struct ReadMark {
    title: String,
    host: String,
    /// The highest chapter number reached (`Chapter 137` → 137).
    through: f64,
    /// The chapter index that set the mark, for labels without a number.
    chapter: usize,
}

/// The chapter-range picker on an entry: two editable chapter numbers.
struct RangePicker {
    entry: usize,
    from: TextEdit,
    to: TextEdit,
}

/// What a range preset fills in.
#[derive(Clone, Copy)]
enum RangePreset {
    /// The next N unread chapters.
    Next(usize),
    /// Every unread chapter.
    Unread,
    /// Every chapter, read or not.
    All,
}

/// Explore's two display forms.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ExploreView {
    #[default]
    List,
    Grid,
}

struct State {
    entries: Vec<Entry>,
    selected: usize,
    /// The app's saved defaults.
    settings: Settings,
    screen: Screen,
    /// The explore screen's search field.
    query: TextEdit,
    /// Explore as a list of rows or a grid of icon tiles.
    explore_view: ExploreView,
    /// How far down the Explore list is scrolled, for loading only the icons in view.
    explore_scroll: std::rc::Rc<std::cell::Cell<f32>>,
    /// Site favicons, fetched and cached by background workers.
    favicons: std::sync::Arc<FaviconCache>,
    /// Bumped when a favicon lands so the screen that was waiting for it rebuilds.
    favicon_epoch: u64,
    /// Scraped pages, by host. `Loading` means a worker thread is on it.
    feeds: HashMap<String, Feed>,
    /// Series opened for reading, by entry index.
    readers: HashMap<usize, Reader>,
    /// Covers already decoded from the local cache or a finished read, by entry index.
    covers: HashMap<usize, Pixels>,
    /// Chapter downloads running or finished, by entry index.
    downloads: HashMap<usize, Downloads>,
    /// The chapter open in the reader.
    reading: Option<Reading>,
    /// The open chapter-range picker, if the entry has one.
    range: Option<RangePicker>,
    /// Reading progress, newest first.
    progress: Vec<Progress>,
    /// How far each series has been read, by title.
    read_marks: Vec<ReadMark>,
    /// Downloaded chapters, refreshed when the downloads screen opens.
    downloaded: Vec<cache::CachedChapter>,
    /// How far down the strip we are, as a fraction of its scrollable length, so a zoom or a
    /// layout switch keeps the same place.
    scroll_frac: std::cell::Cell<f32>,
    /// The width the webtoon strip was last laid out at, for turning wheel steps into pixels.
    strip_width: std::cell::Cell<f32>,
    /// The scrollable length in points, set by each build.
    scroll_max: std::cell::Cell<f32>,
    /// Reading zoom in focus mode: a fraction of the window, or the image's own pixel size.
    zoom: ZoomMode,
    /// The app handle, for waking the UI from a scrape. `None` in headless tests.
    handle: Option<AppHandle<State>>,
}

impl State {
    fn new(handle: Option<AppHandle<State>>) -> Self {
        let entries = vec![
                Entry {
                    title: "Frieren: Beyond Journey's End",
                    description: "A mage and her old party retrace a ten-year journey, one quiet \
                                  decade at a time.",
                    media: Media::Anime,
                    // Aniyomi's archived index only lists self-hosted extensions, so the anime
                    // catalog has no Crunchyroll to look up yet; this one stays free-form.
                    source: Source { name: "Crunchyroll", host: "crunchyroll.com", catalogued: false },
                    cover_mark: "F",
                },
                Entry {
                    title: "The Survival Story of the Sword King in Another World",
                    description: "Twenty years stuck in a tutorial, and the surface world is worse.",
                    media: Media::Manhwa,
                    source: Source::catalog("demonicscans.org")
                        .expect("DemonicScans ships in the generated Kotatsu catalog"),
                    cover_mark: "SK",
                },
                Entry {
                    title: "The Beginning After the End",
                    description: "A king reborn into a world of mana starts over, and the clock is \
                                  already running.",
                    media: Media::Manga,
                    source: Source::catalog("mangadex.org")
                        .expect("MangaDex ships in the generated Kotatsu catalog"),
                    cover_mark: "B",
                },
                Entry {
                    title: "BLAME! Master's Edition, vols. 1–6",
                    description: "Added by hand: the shelf copy, read twice. Notes and page counts \
                                  live in the entry.",
                    media: Media::Manual,
                    source: Source::MANUAL,
                    cover_mark: "BL",
                },
        ];

        // Covers decoded on an earlier run live in the cache; show them without any network.
        let mut covers = HashMap::new();
        for (index, entry) in entries.iter().enumerate() {
            if !entry.source.catalogued || !scrape::supported(entry.source.host) {
                continue;
            }
            if let Some(bytes) = cache::load_cover(entry.source.host, entry.title) {
                let pixels = Pixels::new();
                show_cover(&pixels, &bytes);
                if pixels.size().0 > 0 {
                    covers.insert(index, pixels);
                }
            }
        }

        // Headless runs (tests, snapshots) start from defaults: persisted state belongs to the app.
        let settings: Settings = if handle.is_some() {
            cache::load_json("settings", "app").unwrap_or_default()
        } else {
            Settings::default()
        };
        let mut progress: Vec<Progress> = if handle.is_some() { cache::load_all("progress") } else { Vec::new() };
        progress.sort_by(|a, b| b.updated.cmp(&a.updated));
        let read_marks: Vec<ReadMark> = if handle.is_some() {
            cache::load_all("read")
        } else {
            Vec::new()
        };
        let downloaded = cache::downloaded_chapters();

        Self {
            entries,
            selected: 0,
            settings,
            screen: Screen::Recent,
            query: TextEdit::new(""),
            explore_view: ExploreView::default(),
            explore_scroll: std::rc::Rc::new(std::cell::Cell::new(0.0)),
            favicons: FaviconCache::new(handle.clone()),
            favicon_epoch: 0,
            feeds: HashMap::new(),
            readers: HashMap::new(),
            covers,
            downloads: HashMap::new(),
            reading: None,
            range: None,
            progress,
            read_marks,
            downloaded,
            scroll_frac: std::cell::Cell::new(0.0),
            strip_width: std::cell::Cell::new(560.0),
            scroll_max: std::cell::Cell::new(0.0),
            zoom: ZoomMode::Factor(1.0),
            handle,
        }
    }

    /// Stores the defaults and writes them to the cache folder.
    fn save_settings(&self) {
        if self.handle.is_none() {
            return;
        }
        cache::save_json("settings", "app", &self.settings);
    }

    /// Records where a series was left off, newest first, and writes it to disk.
    fn record_progress(&mut self) {
        // Headless runs (tests, snapshots) leave the user's progress file alone.
        if self.handle.is_none() {
            return;
        }
        let Some(reading) = &self.reading else { return };
        let Some(entry) = self.entries.get(reading.entry) else { return };
        let Some(Reader { state: ReadState::Ready(series), .. }) = self.readers.get(&reading.entry)
        else {
            return;
        };
        let Some(chapter) = series.chapters.get(reading.chapter) else { return };
        let updated = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let page = if self.settings.mode == ReadMode::Webtoon {
            reading.scroll_page.get()
        } else {
            reading.page
        };
        let (entry_index, chapter_index) = (reading.entry, reading.chapter);
        let record = Progress {
            title: entry.title.to_string(),
            host: entry.source.host.to_string(),
            chapter: chapter_index,
            label: chapter.label.clone(),
            page,
            page_count: reading.page_count,
            updated,
        };
        self.progress.retain(|p| p.title != record.title || p.host != record.host);
        self.progress.insert(0, record);
        self.progress.truncate(50);
        let _ = &self.progress;
        if let Some(record) = self.progress.first() {
            cache::save_json("progress", &record.title, record);
        }
        self.note_read(entry_index, chapter_index);
    }

    /// The reading watermark for an entry, if it has been read.
    fn read_mark(&self, index: usize) -> Option<&ReadMark> {
        let entry = self.entries.get(index)?;
        self.read_marks
            .iter()
            .find(|m| m.title == entry.title && m.host == entry.source.host)
    }

    /// Raises a series' read watermark to the chapter now open, and stores it. Every chapter
    /// numbered at or below the watermark counts as read.
    fn note_read(&mut self, entry: usize, chapter: usize) {
        let Some(e) = self.entries.get(entry) else { return };
        let Some(Reader { state: ReadState::Ready(series), .. }) = self.readers.get(&entry) else {
            return;
        };
        let Some(ch) = series.chapters.get(chapter) else { return };
        let Some(number) = chapter_number(&ch.label) else { return };
        let (title, host) = (e.title.to_string(), e.source.host.to_string());

        let mark = match self
            .read_marks
            .iter_mut()
            .find(|m| m.title == title && m.host == host)
        {
            Some(m) => {
                if number <= m.through {
                    return;
                }
                m.through = number;
                m.chapter = chapter;
                m.clone()
            }
            None => {
                let mark = ReadMark { title: title.clone(), host: host.clone(), through: number, chapter };
                self.read_marks.push(mark.clone());
                mark
            }
        };
        cache::save_json("read", &format!("{host}\n{title}"), &mark);
    }

    /// Whether a chapter is at or below the series' reading watermark.
    fn is_read(&self, entry: usize, chapter: usize) -> bool {
        let Some(mark) = self.read_mark(entry) else { return false };
        let Some(Reader { state: ReadState::Ready(series), .. }) = self.readers.get(&entry) else {
            return false;
        };
        let Some(ch) = series.chapters.get(chapter) else { return false };
        match chapter_number(&ch.label) {
            Some(n) => n <= mark.through,
            None => chapter >= mark.chapter,
        }
    }

    /// Starts a batch for an explicit set of chapters, in the order given.
    fn start_download(&mut self, index: usize, chapters: Vec<scrape::Chapter>) {
        if chapters.is_empty() {
            return;
        }
        let Some(handle) = self.handle.clone() else { return };
        // One batch per entry: a second press while pages are still arriving would restart the
        // counters and leave two threads fighting over the same progress line.
        if let Some(running) = self.downloads.get(&index) {
            if !running.finished && running.error.is_none() {
                return;
            }
        }
        let Some(entry) = self.entries.get(index) else { return };
        let domain = entry.source.host;
        let title = entry.title.to_string();

        let id = NEXT_BATCH.fetch_add(1, Ordering::Relaxed);
        self.downloads.insert(
            index,
            Downloads {
                id,
                total_chapters: chapters.len(),
                current: chapters[0].label.clone(),
                ..Default::default()
            },
        );

        std::thread::spawn(move || {
            let mut done_pages = 0usize;
            let mut total_pages = 0usize;
            for (i, chapter) in chapters.iter().enumerate() {
                report(&handle, index, id, {
                    let label = chapter.label.clone();
                    move |d| d.current = label
                });

                match download_chapter(domain, &title, chapter, &|done: usize| {
                    report(&handle, index, id, move |d| d.done_pages = done_pages + done);
                }) {
                    Ok(pages) => {
                        done_pages += pages.len();
                        total_pages += pages.len();
                        report(&handle, index, id, move |d| {
                            d.done_pages = done_pages;
                            d.total_pages = total_pages;
                        });
                    }
                    Err(e) => {
                        report(&handle, index, id, move |d| d.error = Some(e));
                        break;
                    }
                }

                mark_downloaded(&handle, index, chapter.url.clone());
                let done = i + 1;
                report(&handle, index, id, move |d| d.done_chapters = done);
            }
            report(&handle, index, id, |d| d.finished = true);
        });
    }

    /// Opens the chapter-range picker on an entry, defaulting to the next five unread chapters.
    fn open_range(&mut self, index: usize) {
        let Some(Reader { state: ReadState::Ready(series), .. }) = self.readers.get(&index) else {
            return;
        };
        let through = self.read_mark(index).map(|m| m.through);
        let unread = unread_chapters(series, through);
        let numbers: Vec<f64> = unread.iter().filter_map(|c| chapter_number(&c.label)).collect();
        let all: Vec<f64> = series.chapters.iter().filter_map(|c| chapter_number(&c.label)).collect();
        let first = all.iter().copied().fold(f64::INFINITY, f64::min);
        let last = all.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let from = numbers.first().copied().unwrap_or(first);
        let span = if self.settings.download_count == 0 {
            numbers.len().max(1)
        } else {
            self.settings.download_count.max(1)
        };
        let to = numbers
            .get(span - 1)
            .copied()
            .or_else(|| numbers.last().copied())
            .unwrap_or(last);
        let mut from_field = TextEdit::new(number_label(from));
        from_field.set_caret(from_field.text.len());
        let mut to_field = TextEdit::new(number_label(to));
        to_field.set_caret(to_field.text.len());
        self.range = Some(RangePicker { entry: index, from: from_field, to: to_field });
    }

    /// Fills the open picker with a preset: the next N unread chapters, every unread chapter, or
    /// every chapter.
    fn fill_range(&mut self, index: usize, preset: RangePreset) {
        let Some(Reader { state: ReadState::Ready(series), .. }) = self.readers.get(&index) else {
            return;
        };
        let through = self.read_mark(index).map(|m| m.through);
        let unread = unread_chapters(series, through);
        let numbers: Vec<f64> = unread.iter().filter_map(|c| chapter_number(&c.label)).collect();
        let all: Vec<f64> = series.chapters.iter().filter_map(|c| chapter_number(&c.label)).collect();
        let (from, to) = match preset {
            RangePreset::Next(count) => {
                let Some(first) = numbers.first().copied() else { return };
                let last = numbers
                    .get(count.saturating_sub(1))
                    .copied()
                    .or_else(|| numbers.last().copied())
                    .unwrap_or(first);
                (first, last)
            }
            RangePreset::Unread => {
                let (Some(first), Some(last)) = (numbers.first().copied(), numbers.last().copied())
                else {
                    return;
                };
                (first, last)
            }
            RangePreset::All => {
                let first = all.iter().copied().fold(f64::INFINITY, f64::min);
                let last = all.iter().copied().fold(f64::NEG_INFINITY, f64::max);
                (first, last)
            }
        };
        if let Some(range) = self.range.as_mut().filter(|r| r.entry == index) {
            range.from.replace_text(number_label(from));
            range.to.replace_text(number_label(to));
        }
    }

    /// Downloads every chapter whose number falls inside the typed range (in either order).
    fn download_range(&mut self, index: usize) {
        let (from_text, to_text) = match self.range.as_ref().filter(|r| r.entry == index) {
            Some(range) => (range.from.text.clone(), range.to.text.clone()),
            None => return,
        };
        let (Some(a), Some(b)) = (parse_number(&from_text), parse_number(&to_text)) else {
            return;
        };
        if self.download_range_between(index, a, b) > 0 {
            self.range = None;
        }
    }

    /// Starts a batch for every chapter numbered from `from` to `to`, in reading order. Returns
    /// how many chapters the range covers (0 when none do).
    fn download_range_between(&mut self, index: usize, from: f64, to: f64) -> usize {
        let (from, to) = (from.min(to), from.max(to));
        let Some(Reader { state: ReadState::Ready(series), .. }) = self.readers.get(&index) else {
            return 0;
        };
        let mut chapters: Vec<scrape::Chapter> =
            chapters_in_range(series, from, to).into_iter().cloned().collect();
        chapters.sort_by(|a, b| {
            let key = |c: &scrape::Chapter| chapter_number(&c.label).unwrap_or(f64::MAX);
            key(a).partial_cmp(&key(b)).unwrap_or(std::cmp::Ordering::Equal)
        });
        let count = chapters.len();
        if count == 0 {
            return 0;
        }
        debug::event(
            "download_range",
            serde_json::json!({
                "entry": index, "from": from, "to": to, "chapters": count,
            }),
        );
        self.start_download(index, chapters);
        count
    }

    /// Opens a chapter in the reader. A chapter fetched within the last week reads straight from
    /// the local cache; anything else streams from the site, one page at a time, as it is read.
    fn open_chapter(&mut self, entry: usize, chapter: usize) {
        self.open_chapter_at(entry, chapter, 0);
    }

    /// Opens a chapter at `start_page` (a resumed read starts where it left off).
    fn open_chapter_at(&mut self, entry: usize, chapter: usize, start_page: usize) {
        let Some(Reader { state: ReadState::Ready(series), .. }) = self.readers.get(&entry) else {
            return;
        };
        let Some(ch) = series.chapters.get(chapter).cloned() else { return };
        let Some(host) = self.entries.get(entry).map(|e| e.source.host) else { return };
        let series_title = self.entries[entry].title.to_string();

        let fresh = cache::load_fresh_chapter(&ch.url);
        let manifest = if fresh.is_none() {
            cache::load_manifest(&ch.url)
        } else {
            None
        };
        if debug::enabled() {
            let state = if fresh.is_some() {
                "fresh"
            } else if let Some(manifest) = &manifest {
                if manifest.is_fresh() { "partial" } else { "stale" }
            } else {
                "none"
            };
            debug::event(
                "chapter_open",
                serde_json::json!({
                    "entry": entry,
                    "chapter": chapter,
                    "label": ch.label,
                    "url": ch.url,
                    "start_page": start_page,
                    "cache": state,
                    "pages": fresh.as_ref().or(manifest.as_ref()).map(|c| c.pages.len()),
                }),
            );
        }

        // A complete, fresh chapter reads from disk without touching the network.
        if let Some(cached) = fresh {
            self.read_cached(entry, chapter, cached, start_page);
            return;
        }

        // A half-read chapter resumes from its manifest while it is still inside the week. A
        // complete-but-stale chapter is dropped and fetched again.
        if let Some(cached) = manifest {
            if !cached.is_fresh() {
                cache::forget_chapter(&ch.url);
                debug::event("chapter_cache_stale", serde_json::json!({"url": ch.url}));
            } else if !cached.sources.is_empty() && cached.sources.len() == cached.pages.len() {
                let mut waiting = Reading::waiting(entry, chapter);
                waiting.page = start_page;
                waiting.resume_page = start_page;
                self.reading = Some(waiting);
                self.screen = Screen::Reader;
                self.begin_stream(
                    entry,
                    chapter,
                    series_title,
                    ch.label.clone(),
                    ch.url.clone(),
                    cached.sources.clone(),
                    cached.pages.clone(),
                );
                self.record_progress();
                return;
            }
        }
        self.stream_chapter(
            entry,
            chapter,
            host,
            series_title,
            ch.label.clone(),
            ch.url.clone(),
            start_page,
        );
        self.record_progress();
    }

    /// Drops the open chapter's cached pages and reads it again from the site, keeping the page.
    fn refresh_chapter(&mut self) {
        let Some(reading) = &self.reading else { return };
        let (entry, chapter, page) = (reading.entry, reading.chapter, reading.page);
        let Some(Reader { state: ReadState::Ready(series), .. }) = self.readers.get(&entry) else {
            return;
        };
        let Some(ch) = series.chapters.get(chapter) else { return };
        debug::event(
            "chapter_refresh",
            serde_json::json!({"entry": entry, "chapter": chapter, "url": ch.url, "page": page}),
        );
        cache::forget_chapter(&ch.url);
        self.reading = None;
        self.open_chapter_at(entry, chapter, page);
    }

    /// Reads a chapter that is complete on disk.
    fn read_cached(
        &mut self,
        entry: usize,
        chapter: usize,
        cached: cache::CachedChapter,
        start_page: usize,
    ) {
        // One sequential worker per reading session: it decodes the pages we ask for, in the order
        // we ask for them, one at a time. Dropping the sender when the reader closes ends it.
        let (preload, queue) = std::sync::mpsc::channel::<(usize, PagePixels)>();
        let url = cached.url.clone();
        let files: Vec<String> = cached.pages.iter().map(|p| p.file.clone()).collect();
        let worker = self.handle.clone();
        std::thread::spawn(move || {
            while let Ok((page, pixels)) = queue.recv() {
                let Some(file) = files.get(page) else { continue };
                if debug::enabled() {
                    debug::event("page_start", serde_json::json!({"page": page, "cached": true}));
                }
                let started = std::time::Instant::now();
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                    || -> Result<(), String> {
                        let bytes = cache::read_page(&url, file).ok_or_else(|| {
                            "the page file is missing from the cache".to_string()
                        })?;
                        let (w, h, rgba) = scrape::rgba_from_bytes(&bytes)?;
                        fill_tiles(&pixels, w, h, &rgba);
                        Ok(())
                    },
                ));
                let problem = match outcome {
                    Ok(Ok(())) => None,
                    Ok(Err(error)) => Some(error),
                    Err(payload) => {
                        let message = debug::panic_text(payload.as_ref());
                        debug::event(
                            "page_panic",
                            serde_json::json!({"page": page, "message": message}),
                        );
                        Some(format!("the page worker panicked: {message}"))
                    }
                };
                if debug::enabled() {
                    debug::event(
                        "page_end",
                        serde_json::json!({
                            "page": page,
                            "ms": started.elapsed().as_millis(),
                            "error": problem,
                        }),
                    );
                }
                if let Some(handle) = &worker {
                    handle.update(move |s: &mut State, _: &mut Tx| {
                        let still_here = s
                            .reading
                            .as_ref()
                            .is_some_and(|r| r.entry == entry && r.chapter == chapter);
                        if !still_here {
                            return;
                        }
                        match problem {
                            Some(error) => s.page_failed(page, error),
                            None => s.page_ready(page),
                        }
                    });
                }
            }
        });

        let sizes: Vec<(u32, u32)> = cached.pages.iter().map(|p| (p.w, p.h)).collect();
        let pixels = sizes
            .iter()
            .enumerate()
            .map(|(index, (_, height))| (index, PagePixels::new(*height)))
            .collect();
        let start_page = start_page.min(cached.pages.len().saturating_sub(1));
        self.reading = Some(Reading {
            entry,
            chapter,
            page: start_page,
            page_count: cached.pages.len(),
            sizes,
            pixels,
            queued: HashSet::new(),
            failed: HashSet::new(),
            page_error: None,
            preload: Some(preload),
            scroll_page: std::cell::Cell::new(start_page),
            scroll_y: std::cell::Cell::new(0.0),
            requested_from: std::cell::Cell::new(usize::MAX),
            status: ReadingStatus::Ready,
            resume_page: start_page,
        });
        self.scroll_frac.set(if cached.pages.is_empty() {
            0.0
        } else {
            start_page as f32 / cached.pages.len() as f32
        });
        self.screen = Screen::Reader;
        self.ensure_page();
        self.record_progress();
    }

    /// Shows the reader immediately, then asks the site for the chapter's page list.
    fn stream_chapter(
        &mut self,
        entry: usize,
        chapter: usize,
        domain: &'static str,
        series: String,
        label: String,
        url: String,
        start_page: usize,
    ) {
        let mut waiting = Reading::waiting(entry, chapter);
        waiting.page = start_page;
        waiting.resume_page = start_page;
        self.reading = Some(waiting);
        self.scroll_frac.set(0.0);
        self.screen = Screen::Reader;

        let Some(handle) = self.handle.clone() else { return };
        std::thread::spawn(move || {
            let fetch = url.clone();
            if debug::enabled() {
                debug::event(
                    "chapter_pages_start",
                    serde_json::json!({"url": fetch, "domain": domain}),
                );
            }
            let started = std::time::Instant::now();
            let result = scrape::chapter_pages(domain, &fetch);
            let elapsed = started.elapsed().as_millis();
            if debug::enabled() {
                let event = match &result {
                    Ok(urls) => serde_json::json!({
                        "url": fetch, "pages": urls.len(), "ms": elapsed,
                    }),
                    Err(error) => serde_json::json!({
                        "url": fetch, "error": error, "ms": elapsed,
                    }),
                };
                debug::event(
                    if result.is_ok() { "chapter_pages_ok" } else { "chapter_pages_error" },
                    event,
                );
            }
            handle.update(move |s: &mut State, _: &mut Tx| {
                // The reader may have moved on while the page was in flight.
                let still_here = s
                    .reading
                    .as_ref()
                    .is_some_and(|r| r.entry == entry && r.chapter == chapter);
                if !still_here {
                    return;
                }
                match result {
                    Ok(urls) => {
                        let pages = (0..urls.len())
                            .map(|i| cache::ChapterPage {
                                file: format!("{i:04}.img"),
                                w: 0,
                                h: 0,
                            })
                            .collect();
                        s.begin_stream(entry, chapter, series, label, url, urls, pages);
                    }
                    Err(e) => s.reading_failed(e),
                }
            });
        });
    }

    /// Starts reading a chapter whose page list is known. The worker fetches each page the reader
    /// asks for, writes it to the cache, and decodes it; pages already on disk are reused.
    fn begin_stream(
        &mut self,
        entry: usize,
        chapter: usize,
        series: String,
        label: String,
        url: String,
        urls: Vec<String>,
        pages: Vec<cache::ChapterPage>,
    ) {
        let count = urls.len();
        if count == 0 {
            self.reading_failed("the chapter lists no pages".to_string());
            return;
        }

        // Keep the dimensions a resumed manifest already knows; the rest arrive with each page.
        let mut pages = pages;
        pages.resize_with(count, || cache::ChapterPage { file: String::new(), w: 0, h: 0 });
        for (i, p) in pages.iter_mut().enumerate() {
            p.file = format!("{i:04}.img");
        }
        let sizes: Vec<(u32, u32)> = pages.iter().map(|p| (p.w, p.h)).collect();

        // Write the manifest straight away: a part-read chapter can then resume, and the reader
        // knows the page count and the image URLs before the first image arrives.
        cache::save_chapter(&cache::CachedChapter {
            url: url.clone(),
            label: label.clone(),
            series: series.clone(),
            pages: pages.clone(),
            sources: urls.clone(),
            fetched: cache::now_ms(),
            downloaded: false,
        });

        if debug::enabled() {
            debug::event(
                "stream_begin",
                serde_json::json!({
                    "entry": entry,
                    "chapter": chapter,
                    "label": label,
                    "url": url,
                    "pages": count,
                    "known_sizes": sizes.iter().filter(|(w, h)| *w > 0 && *h > 0).count(),
                }),
            );
        }

        let preload = match self.handle.clone() {
            Some(worker) => {
                let (preload, queue) = std::sync::mpsc::channel::<(usize, PagePixels)>();
                let sources = urls;
                let chapter_url = url.clone();
                std::thread::spawn(move || {
                    let mut manifest = pages;
                    while let Ok((page, pixels)) = queue.recv() {
                        let Some(file) = manifest.get(page).map(|p| p.file.clone()) else { continue };
                        if debug::enabled() {
                            debug::event(
                                "page_start",
                                serde_json::json!({
                                    "page": page,
                                    "url": sources.get(page),
                                    "cached": cache::page_path(&chapter_url, &file).is_file(),
                                }),
                            );
                        }
                        let started = std::time::Instant::now();
                        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                            || {
                                let bytes = match cache::read_page(&chapter_url, &file) {
                                    Some(bytes) => Some(bytes),
                                    None => sources.get(page).and_then(|url| {
                                        scrape::image_bytes_with_timeout(url, PAGE_TIMEOUT).ok()
                                    }),
                                };
                                let mut dims = None;
                                let problem = match bytes {
                                    Some(bytes) => {
                                        if !cache::page_path(&chapter_url, &file).is_file() {
                                            cache::write_page(&chapter_url, &file, &bytes);
                                            if debug::enabled() {
                                                debug::event(
                                                    "page_cached",
                                                    serde_json::json!({
                                                        "page": page, "bytes": bytes.len(),
                                                    }),
                                                );
                                            }
                                        }
                                        match scrape::rgba_from_bytes(&bytes) {
                                            Ok((w, h, rgba)) => {
                                                fill_tiles(&pixels, w, h, &rgba);
                                                dims = Some((w, h));
                                                if let Some(p) = manifest.get_mut(page) {
                                                    if p.w != w || p.h != h {
                                                        p.w = w;
                                                        p.h = h;
                                                    }
                                                }
                                                cache::save_chapter(&cache::CachedChapter {
                                                    url: chapter_url.clone(),
                                                    label: label.clone(),
                                                    series: series.clone(),
                                                    pages: manifest.clone(),
                                                    sources: sources.clone(),
                                                    fetched: cache::now_ms(),
                                                    downloaded: false,
                                                });
                                                None
                                            }
                                            Err(e) => Some(e),
                                        }
                                    }
                                    None => Some("couldn't fetch this page".to_string()),
                                };
                                (problem, dims)
                            },
                        ));
                        let (problem, dims) = match outcome {
                            Ok(done) => done,
                            Err(payload) => {
                                let message = debug::panic_text(payload.as_ref());
                                debug::event(
                                    "page_panic",
                                    serde_json::json!({"page": page, "message": message}),
                                );
                                (
                                    Some(format!("the page worker panicked: {message}")),
                                    None,
                                )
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
                        worker.update(move |s: &mut State, _: &mut Tx| {
                            let still_here = s
                                .reading
                                .as_ref()
                                .is_some_and(|r| r.entry == entry && r.chapter == chapter);
                            if !still_here {
                                return;
                            }
                            match (problem, dims) {
                                (Some(error), _) => s.page_failed(page, error),
                                (None, Some((w, h))) => s.page_loaded(page, w, h),
                                (None, None) => s.page_ready(page),
                            }
                        });
                    }
                });
                Some(preload)
            }
            // Headless (tests, snapshots): nothing can arrive, so leave the manifest for later.
            None => None,
        };

        let resume = self
            .reading
            .as_ref()
            .map(|r| r.resume_page)
            .unwrap_or(0)
            .min(count - 1);
        let pixels = sizes
            .iter()
            .enumerate()
            .map(|(index, (_, height))| {
                (
                    index,
                    if *height == 0 {
                        PagePixels::unknown()
                    } else {
                        PagePixels::new(*height)
                    },
                )
            })
            .collect();
        self.reading = Some(Reading {
            entry,
            chapter,
            page: resume,
            page_count: count,
            sizes,
            pixels,
            queued: HashSet::new(),
            failed: HashSet::new(),
            page_error: None,
            preload,
            scroll_page: std::cell::Cell::new(resume),
            scroll_y: std::cell::Cell::new(0.0),
            requested_from: std::cell::Cell::new(usize::MAX),
            status: ReadingStatus::Ready,
            resume_page: resume,
        });
        self.scroll_frac.set(resume as f32 / count as f32);
        self.ensure_page();
        self.record_progress();
    }

    /// The chapter's page list could not be read: the reader says so instead of spinning.
    fn reading_failed(&mut self, error: String) {
        if let Some(reading) = self.reading.as_mut() {
            reading.status = ReadingStatus::Failed(error);
        }
    }

    /// Tries the chapter in the reader again after its page list failed.
    fn retry_chapter(&mut self) {
        let Some(reading) = &self.reading else { return };
        let (entry, chapter) = (reading.entry, reading.chapter);
        self.reading = None;
        self.open_chapter(entry, chapter);
    }

    /// Queues one page for the worker unless it's already decoded, queued or failed.
    fn want_page(&mut self, page: usize) {
        let Some(reading) = &mut self.reading else { return };
        if page >= reading.page_count
            || reading.queued.contains(&page)
            || reading.failed.contains(&page)
        {
            return;
        }
        let Some(pixels) = reading.pixels.get(&page).cloned() else { return };
        if pixels.ready() {
            return;
        }
        reading.queued.insert(page);
        if let Some(sender) = &reading.preload {
            if sender.send((page, pixels)).is_err() {
                reading.queued.remove(&page);
            }
        }
    }

    /// Queues the current page and the pages just behind and ahead of it.
    fn preload(&mut self) {
        const AHEAD: usize = 8;
        let Some(reading) = &self.reading else { return };
        let current = reading.page;
        let last = (current + AHEAD).min(reading.page_count.saturating_sub(1));
        for page in current.saturating_sub(1)..=last {
            self.want_page(page);
        }
    }

    /// A page finished decoding: release pages far from the scroll position, never on screen.
    fn page_ready(&mut self, page: usize) {
        let Some(reading) = &mut self.reading else { return };
        reading.queued.remove(&page);
        reading.failed.remove(&page);

        // Only pages more than 15 above the page at the top of the viewport are released.
        // Pages at or below it are on screen or ahead, and blanking those is what made them
        // reload in a loop.
        let pos = if self.settings.mode == ReadMode::Webtoon {
            reading.scroll_page.get()
        } else {
            reading.page
        };
        let from = pos.saturating_sub(15);
        for (index, pixels) in reading.pixels.iter_mut() {
            if *index < from && pixels.ready() {
                // Off screen and far behind: blank it. Scrolling back queues it again.
                pixels.clear();
            }
        }
    }

    /// A streamed page arrived: remember its real size (the webtoon strip reflows) and mark it
    /// decoded.
    fn page_loaded(&mut self, page: usize, w: u32, h: u32) {
        if let Some(reading) = &mut self.reading {
            if let Some(slot) = reading.sizes.get_mut(page) {
                *slot = (w, h);
            }
            if let Some(pixels) = reading.pixels.get_mut(&page) {
                pixels.set_needed(h);
            }
        }
        self.page_ready(page);
    }

    /// A page failed to decode; the reader says so instead of spinning on a placeholder.
    fn page_failed(&mut self, page: usize, error: String) {
        if debug::enabled() {
            debug::event(
                "page_failed",
                serde_json::json!({"page": page, "error": error}),
            );
        }
        let Some(reading) = &mut self.reading else { return };
        reading.queued.remove(&page);
        reading.failed.insert(page);
        let current = if self.settings.mode == ReadMode::Webtoon {
            reading.scroll_page.get()
        } else {
            reading.page
        };
        if current == page {
            reading.page_error = Some(error);
        }
    }

    /// Forgets a failed page and asks for it again.
    fn retry_page(&mut self, page: usize) {
        if let Some(reading) = &mut self.reading {
            reading.failed.remove(&page);
            reading.queued.remove(&page);
            reading.page_error = None;
        }
        self.ensure_page();
        if let Some(reading) = &self.reading {
            reading.request(page);
        }
    }

    /// Makes sure the current page is queued and the pages around it are on their way.
    fn ensure_page(&mut self) {
        let Some(page) = self.reading.as_ref().map(|r| r.page) else { return };
        let decoded = self
            .reading
            .as_ref()
            .and_then(|r| r.pixels.get(&page))
            .is_some_and(|p| p.ready());
        if !decoded {
            if let Some(reading) = self.reading.as_mut() {
                reading.page_error = None;
            }
            self.want_page(page);
        }
        self.preload();
    }

    /// Turns the page, staying inside the chapter.
    fn turn_page(&mut self, delta: isize) {
        let Some(reading) = &mut self.reading else { return };
        let next = (reading.page as isize + delta).clamp(0, reading.page_count.saturating_sub(1) as isize);
        reading.page = next as usize;
        reading.page_error = None;
        self.ensure_page();
        self.record_progress();
    }

    /// Switches to the next or previous downloaded chapter.
    /// Switches to the next or previous chapter in reading order. The sites list newest first, so
    /// the index step is not the reading step: sort by chapter number and move through that.
    fn turn_chapter(&mut self, delta: isize) {
        let Some(reading) = &self.reading else { return };
        let (entry, chapter) = (reading.entry, reading.chapter);
        let Some(Reader { state: ReadState::Ready(series), .. }) = self.readers.get(&entry) else {
            return;
        };
        let mut order: Vec<usize> = (0..series.chapters.len()).collect();
        order.sort_by(|a, b| {
            let key = |index: &usize| {
                chapter_number(&series.chapters[*index].label).unwrap_or(f64::MAX)
            };
            key(a).partial_cmp(&key(b)).unwrap_or(std::cmp::Ordering::Equal)
        });
        let Some(position) = order.iter().position(|index| *index == chapter) else {
            return;
        };
        let next = (position as isize + delta).clamp(0, order.len() as isize - 1) as usize;
        self.open_chapter(entry, order[next]);
    }

    /// Opens an entry, and starts reading its chapters when the source has a scraper.
    fn open_entry(&mut self, index: usize) {
        if self.readers.contains_key(&index) {
            return;
        }
        let Some(entry) = self.entries.get(index) else { return };
        let domain = entry.source.host;
        if !entry.source.catalogued || !scrape::supported(domain) {
            return;
        }
        let Some(handle) = self.handle.clone() else { return };
        let title = entry.title.to_string();
        let cover = self.covers.get(&index).cloned().unwrap_or_else(Pixels::new);
        self.covers.insert(index, cover.clone());
        self.readers.insert(
            index,
            Reader { cover: cover.clone(), state: ReadState::Loading },
        );
        std::thread::spawn(move || {
            let outcome = read_series(domain, &title, &cover);
            handle.update(move |s: &mut State, _: &mut Tx| {
                if let Some(reader) = s.readers.get_mut(&index) {
                    reader.state = match outcome {
                        Ok(series) => ReadState::Ready(Box::new(series)),
                        Err(e) => ReadState::Failed(e),
                    };
                }
            });
        });
    }

    /// Drops the cached copy and reads the site again.
    fn refresh_entry(&mut self, index: usize) {
        if let Some(entry) = self.entries.get(index) {
            cache::forget(entry.source.host, entry.title);
        }
        self.readers.remove(&index);
        self.open_entry(index);
    }

    /// Builds a reader for an entry from the cached series, without touching the network.
    fn ensure_reader(&mut self, index: usize) {
        if self.readers.contains_key(&index) {
            return;
        }
        let Some(entry) = self.entries.get(index) else { return };
        let Some(series) = cache::load_series(entry.source.host, entry.title) else { return };
        let cover = self.covers.get(&index).cloned().unwrap_or_default();
        self.readers.insert(
            index,
            Reader { cover, state: ReadState::Ready(Box::new(series)) },
        );
    }

    /// Continues a series where it was left off.
    fn open_progress(&mut self, index: usize) {
        let Some(entry) = self.entries.get(index) else { return };
        let Some(record) = self
            .progress
            .iter()
            .find(|p| p.title == entry.title && p.host == entry.source.host)
            .cloned()
        else {
            self.screen = Screen::Entry(index);
            return;
        };
        self.ensure_reader(index);
        let Some(Reader { state: ReadState::Ready(series), .. }) = self.readers.get(&index) else {
            // No cached series yet: open the entry so its chapters can be fetched.
            self.screen = Screen::Entry(index);
            self.open_entry(index);
            return;
        };
        if series.chapters.get(record.chapter).is_none() {
            return;
        }
        // Read it wherever it lives: from disk when cached, else streamed as it is read.
        self.open_chapter_at(index, record.chapter, record.page);
        self.record_progress();
    }

    /// Opens a downloaded chapter from the downloads screen.
    fn open_download(&mut self, url: &str) {
        let index = self.entries.iter().position(|e| {
            cache::load_series(e.source.host, e.title)
                .is_some_and(|s| s.chapters.iter().any(|c| c.url == url))
        });
        let Some(index) = index else { return };
        self.ensure_reader(index);
        let Some(Reader { state: ReadState::Ready(series), .. }) = self.readers.get(&index) else {
            return;
        };
        let Some(chapter) = series.chapters.iter().position(|c| c.url == url) else { return };
        self.open_chapter(index, chapter);
    }

    /// Starts a scrape for `domain` unless one is cached or already running.
    fn load(&mut self, domain: &'static str) {
        if !scrape::supported(domain) {
            return;
        }
        if matches!(self.feeds.get(domain), Some(Feed::Loading) | Some(Feed::Loaded(_))) {
            return;
        }
        let Some(handle) = self.handle.clone() else { return };
        self.feeds.insert(domain.to_string(), Feed::Loading);
        std::thread::spawn(move || {
            let result = scrape::latest(domain);
            handle.update(move |s: &mut State, _: &mut Tx| {
                let feed = match result {
                    Ok(items) => Feed::Loaded(items),
                    Err(e) => Feed::Failed(e),
                };
                s.feeds.insert(domain.to_string(), feed);
            });
        });
    }

    /// Drops a cached page and fetches it again.
    fn reload(&mut self, domain: &'static str) {
        self.feeds.remove(domain);
        self.load(domain);
    }
}

/// Worker-thread body: the cached series first, then the site.
fn read_series(domain: &str, title: &str, cover: &Pixels) -> Result<scrape::Series, String> {
    if let Some(series) = cache::load_series(domain, title) {
        match cache::load_cover(domain, title) {
            Some(bytes) => show_cover(cover, &bytes),
            None => fetch_cover(domain, title, &series, cover),
        }
        return Ok(series);
    }
    let hit = scrape::search_best(domain, title)?
        .ok_or_else(|| format!("{domain} has no match for \"{title}\""))?;
    let series = scrape::series(domain, &hit.url)?;
    cache::save_series(domain, title, &series);
    fetch_cover(domain, title, &series, cover);
    Ok(series)
}

fn fetch_cover(domain: &str, title: &str, series: &scrape::Series, cover: &Pixels) {
    if series.cover.is_empty() {
        return;
    }
    if let Ok(bytes) = scrape::cover_bytes(&series.cover) {
        cache::save_cover(domain, title, &bytes);
        show_cover(cover, &bytes);
    }
}

fn show_cover(pixels: &Pixels, bytes: &[u8]) {
    if let Ok((w, h, rgba)) = scrape::rgba_from_bytes(bytes) {
        pixels.set(w, h, rgba);
    }
}

/// Applies a change to an entry's download progress from a worker thread.
fn report(
    handle: &AppHandle<State>,
    index: usize,
    id: u64,
    update: impl FnOnce(&mut Downloads) + Send + 'static,
) {
    handle.update(move |s: &mut State, _: &mut Tx| {
        let Some(d) = s.downloads.get_mut(&index) else { return };
        if d.id != id {
            return; // a newer batch owns this entry now
        }
        update(d);
    });
}

/// Refreshes the downloads list after a chapter lands on disk.
fn mark_downloaded(handle: &AppHandle<State>, _index: usize, _url: String) {
    handle.update(move |s: &mut State, _: &mut Tx| {
        s.downloaded = cache::downloaded_chapters();
    });
}

/// Downloads one chapter: its page list, then the pages four at a time, and writes the manifest.
/// Chapters already on disk are returned straight from the cache.
fn download_chapter(
    domain: &str,
    series: &str,
    chapter: &scrape::Chapter,
    progress: &(dyn Fn(usize) + Sync),
) -> Result<Vec<cache::ChapterPage>, String> {
    let existing = cache::load_manifest(&chapter.url);
    // A chapter already on disk is promoted to an explicit download, so it never expires.
    if let Some(cached) = &existing {
        let complete = !cached.pages.is_empty()
            && cached
                .pages
                .iter()
                .all(|p| cache::page_path(&chapter.url, &p.file).is_file());
        if complete {
            let mut pinned = cached.clone();
            pinned.downloaded = true;
            pinned.fetched = cache::now_ms();
            pinned.series = series.to_string();
            cache::save_chapter(&pinned);
            return Ok(pinned.pages);
        }
    }
    // A part-read chapter already knows its page URLs; only a fresh manifest has none.
    let urls = match existing
        .as_ref()
        .filter(|c| !c.sources.is_empty() && c.sources.len() == c.pages.len())
    {
        Some(cached) => cached.sources.clone(),
        None => scrape::chapter_pages(domain, &chapter.url)?,
    };
    let metas: Mutex<Vec<Option<cache::ChapterPage>>> =
        Mutex::new((0..urls.len()).map(|_| None).collect());
    let next = AtomicUsize::new(0);
    let done = AtomicUsize::new(0);
    let problem: Mutex<Option<String>> = Mutex::new(None);
    std::thread::scope(|scope| {
        for _ in 0..4usize.min(urls.len().max(1)) {
            scope.spawn(|| loop {
                if problem.lock().unwrap().is_some() {
                    break;
                }
                let i = next.fetch_add(1, Ordering::Relaxed);
                if i >= urls.len() {
                    break;
                }
                let file = format!("{i:04}.img");
                match cache::read_page(&chapter.url, &file).map(Ok).unwrap_or_else(|| {
                    scrape::image_bytes(&urls[i])
                }) {
                    Ok(bytes) => {
                        let (w, h) = image_dims(&bytes);
                        if !cache::page_path(&chapter.url, &file).is_file() {
                            cache::write_page(&chapter.url, &file, &bytes);
                        }
                        metas.lock().unwrap()[i] = Some(cache::ChapterPage { file, w, h });
                        progress(done.fetch_add(1, Ordering::Relaxed) + 1);
                    }
                    Err(e) => {
                        *problem.lock().unwrap() = Some(e);
                        break;
                    }
                }
            });
        }
    });
    if let Some(e) = problem.into_inner().unwrap() {
        return Err(e);
    }
    let pages: Vec<cache::ChapterPage> = metas
        .into_inner()
        .unwrap()
        .into_iter()
        .flatten()
        .collect();
    if pages.len() != urls.len() {
        return Err("some pages didn't download".to_string());
    }
    cache::save_chapter(&cache::CachedChapter {
        url: chapter.url.clone(),
        label: chapter.label.clone(),
        series: series.to_string(),
        pages: pages.clone(),
        sources: urls.clone(),
        fetched: cache::now_ms(),
        downloaded: true,
    });
    Ok(pages)
}

fn image_dims(bytes: &[u8]) -> (u32, u32) {    // Read the header only: a full decode just to learn the size made downloads crawl.
    image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()
        .and_then(|reader| reader.into_dimensions().ok())
        .unwrap_or((0, 0))
}

/// The chapter number in a label such as `Chapter 137` or `Ch. 1094.5`.
fn chapter_number(label: &str) -> Option<f64> {
    let lower = label.to_ascii_lowercase();
    let start = lower
        .find("chapter")
        .map(|i| i + "chapter".len())
        .or_else(|| lower.find("ch.").map(|i| i + "ch.".len()))
        .unwrap_or(0);
    let mut number = String::new();
    let mut started = false;
    for ch in label[start..].chars() {
        if ch.is_ascii_digit() {
            number.push(ch);
            started = true;
        } else if started {
            if ch == '.' && !number.contains('.') {
                number.push('.');
            } else {
                break;
            }
        }
    }
    number.trim_end_matches('.').parse().ok()
}

/// A chapter number for people: `137`, not `137.0`, but keeps halves like `137.5`.
fn number_label(n: f64) -> String {
    if (n.fract()).abs() < 0.000_001 {
        format!("{}", n as u64)
    } else {
        format!("{n}")
    }
}

/// The chapters after the read watermark, in reading order (lowest number first). A series that
/// has never been read returns all of them, starting at the first chapter.
fn unread_chapters<'a>(
    series: &'a scrape::Series,
    through: Option<f64>,
) -> Vec<&'a scrape::Chapter> {
    let mut chapters: Vec<&scrape::Chapter> = series
        .chapters
        .iter()
        .filter(|c| match (through, chapter_number(&c.label)) {
            (Some(through), Some(n)) => n > through,
            _ => true,
        })
        .collect();
    chapters.sort_by(|a, b| {
        let key = |c: &scrape::Chapter| chapter_number(&c.label).unwrap_or(f64::MAX);
        key(a).partial_cmp(&key(b)).unwrap_or(std::cmp::Ordering::Equal)
    });
    chapters
}

/// The chapters numbered from `from` to `to`, inclusive.
fn chapters_in_range<'a>(
    series: &'a scrape::Series,
    from: f64,
    to: f64,
) -> Vec<&'a scrape::Chapter> {
    series
        .chapters
        .iter()
        .filter(|c| chapter_number(&c.label).is_some_and(|n| n >= from && n <= to))
        .collect()
}

/// A chapter number typed into the range fields: `231`, `231.5`, or even `Chapter 231`.
fn parse_number(text: &str) -> Option<f64> {
    text.trim().parse().ok().or_else(|| chapter_number(text))
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let dark = match s.settings.appearance {
        Appearance::System => cx.system_dark(),
        Appearance::Dark => true,
        Appearance::Light => false,
    };
    let t = tok::theme(dark);

    // Reading takes the whole window: no tabs, no header, no settings chrome.
    if s.screen == Screen::Reader {
        return reading(s, cx, &t);
    }

    let body = match s.screen {
        Screen::Recent => recent(s, dark, &t),
        Screen::Library => library(s, dark, &t),
        Screen::Explore => explore(s, &t),
        Screen::Downloads => downloads(s, &t),
        Screen::Settings => settings(s, &t),
        Screen::Entry(i) => entry(s, i, dark, &t),
        Screen::Source(d) => source(s, d, &t),
        Screen::Reader => reading(s, cx, &t),
    };

    let base = row()
        .w_full()
        .h_full()
        .fill(t.bg)
        // A floating navigation rail, a small step in from the window edge.
        .child(el().w(12.0))
        .child(col().h_full().justify_center().child(tab_bar(s, dark, &t)))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .h_full()
                .padding(20.0)
                .gap(14.0)
                .child(top_bar(s, &t))
                .child(body),
        );

    base
}

/// Moves the zoom to the next or previous stop (10% to 300%). From 1:1, a step lands on 100%.
fn zoom_step(s: &mut State, dir: i32) {
    let current = match s.zoom {
        ZoomMode::Original => 1.0,
        ZoomMode::Factor(z) => z,
    };
    // The stop nearest the current factor, then one step from there.
    let nearest = ZOOM_STOPS
        .iter()
        .enumerate()
        .min_by(|a, b| {
            (a.1 - current)
                .abs()
                .partial_cmp(&(b.1 - current).abs())
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .map(|(i, _)| i)
        .unwrap_or(4);
    let next = (nearest as i32 + dir).clamp(0, ZOOM_STOPS.len() as i32 - 1) as usize;
    s.zoom = ZoomMode::Factor(ZOOM_STOPS[next]);
}

fn top_bar(s: &State, t: &tok::Theme) -> El {
    row()
        .w_full()
        .items_end()
        .justify_between()
        .child(
            col().gap(4.0)
                .child(
                    text("Otaku Tracker")
                        .font(tok::TextStyle::new(19.0, 600.0))
                        .color(t.text),
                )
                .child(text(subtitle(s)).font(type_::BODY).color(t.text_secondary)),
        )
        .child(
            row().gap(8.0).items_center()
                .child(small_chip(
                    "Settings",
                    "to-settings",
                    matches!(s.screen, Screen::Settings),
                    t,
                    |s: &mut State| s.screen = Screen::Settings,
                ))
                .child(appearance_toggle(s.settings.appearance, t)),
        )
}

fn subtitle(s: &State) -> String {
    match s.screen {
        Screen::Recent => format!(
            "{} in progress · {} in the library",
            s.progress.len(),
            s.entries.len()
        ),
        Screen::Library => format!(
            "{} entries · {} sites in the catalog",
            s.entries.len(),
            sources::len()
        ),
        Screen::Explore => format!("{} sites · {}", sources::len(), kind_summary()),
        Screen::Downloads => format!(
            "{} chapters stored · {:.1} MB",
            s.downloaded.len(),
            cache::size_on_disk() as f64 / 1_048_576.0
        ),
        Screen::Settings => "Defaults for the app".to_string(),
        Screen::Entry(i) => format!("Library · {}", s.entries[i].media.label()),
        Screen::Source(d) => format!("Explore · {d}"),
        Screen::Reader => "Reading".to_string(),
    }
}

/// Recent | Library | Explore | Downloads | Settings, as a floating vertical rail of icons.
fn tab_bar(s: &State, dark: bool, t: &tok::Theme) -> El {
    let active = match s.screen {
        Screen::Recent => 0,
        Screen::Library | Screen::Entry(_) | Screen::Reader => 1,
        Screen::Explore | Screen::Source(_) => 2,
        Screen::Downloads => 3,
        Screen::Settings => 4,
    };
    let tab = |icon: &'static Icon, label: &'static str, key: &'static str, index: usize, to: Screen| {
        let on = active == index;
        el()
            .key(key)
            .role("tab")
            .label(label)
            .help(label)
            .checked(on)
            .focusable(true)
            .size(38.0, 38.0)
            .radius(19.0)
            .center()
            .fill(if on { tok::accent(0, dark) } else { Color::TRANSPARENT })
            .hover(t.hover)
            .press_scale(0.94)
            .on_press(move |s: &mut State| {
                s.screen = to;
                if to == Screen::Downloads {
                    s.downloaded = cache::downloaded_chapters();
                }
            })
            .child(rune::icon(icon, 18.0).color(if on {
                rune::oklch(0.99, 0.0, 0.0)
            } else {
                t.text_secondary
            }))
    };

    col()
        .items_center()
        .gap(6.0)
        .padding(6.0)
        .radius(26.0)
        .fill(t.card)
        .border(1.0, t.card_border)
        .child(tab(&TAB_RECENT, "Recent", "tab-recent", 0, Screen::Recent))
        .child(tab(&TAB_LIBRARY, "Library", "tab-library", 1, Screen::Library))
        .child(tab(&TAB_EXPLORE, "Explore", "tab-explore", 2, Screen::Explore))
        .child(tab(&TAB_DOWNLOADS, "Downloads", "tab-downloads", 3, Screen::Downloads))
        .child(tab(&TAB_SETTINGS, "Settings", "tab-settings", 4, Screen::Settings))
}

/// Navigation icons, drawn on a 16-point grid and tinted by the tab.
static TAB_RECENT: Icon = Icon {
    name: "tab-recent",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="5.6" stroke="currentColor" stroke-width="1.4" fill="none"/><path d="M8 4.6V8L10.4 9.4" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

static TAB_LIBRARY: Icon = Icon {
    name: "tab-library",
    view: 16.0,
    body: r#"<path d="M3 2.75h7.1a1.3 1.3 0 0 1 1.3 1.3v9.2H4.3A1.3 1.3 0 0 1 3 11.95z" stroke="currentColor" stroke-width="1.4" fill="none" stroke-linejoin="round"/><path d="M3 11.95a1.3 1.3 0 0 1 1.3-1.3H11.4" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/>"#,
};

static TAB_EXPLORE: Icon = Icon {
    name: "tab-explore",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="5.6" stroke="currentColor" stroke-width="1.4" fill="none"/><path d="M10.2 5.8L9 9L5.8 10.2L7 7Z" stroke="currentColor" stroke-width="1.2" fill="none" stroke-linejoin="round"/>"#,
};

static TAB_DOWNLOADS: Icon = Icon {
    name: "tab-downloads",
    view: 16.0,
    body: r#"<path d="M8 2.75V9M5.5 6.75L8 9.25L10.5 6.75" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/><path d="M3.1 10.9v1.9a.7.7 0 0 0 .7.7h8.4a.7.7 0 0 0 .7-.7v-1.9" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/>"#,
};

static TAB_SETTINGS: Icon = Icon {
    name: "tab-settings",
    view: 16.0,
    body: r#"<path d="M2.6 4.6H13.4M2.6 8H13.4M2.6 11.4H13.4" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/><circle cx="6.2" cy="4.6" r="1.5" fill="currentColor"/><circle cx="10.2" cy="8" r="1.5" fill="currentColor"/><circle cx="5.2" cy="11.4" r="1.5" fill="currentColor"/>"#,
};

/// A quiet chip used for secondary actions.
fn small_chip(
    label: &'static str,
    key: &'static str,
    active: bool,
    t: &tok::Theme,
    f: fn(&mut State),
) -> El {
    el()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .px(10.0)
        .py(6.0)
        .radius(tok::radius::SM)
        .fill(if active { t.card } else { t.control_track })
        .hover(t.hover)
        .press_scale(0.97)
        .on_press(f)
        .child(
            text(label)
                .font(type_::LABEL)
                .color(if active { t.text } else { t.text_secondary }),
        )
}

/// Recent: what was being read, newest first.
fn recent(s: &State, dark: bool, t: &tok::Theme) -> El {
    if s.progress.is_empty() {
        return col()
            .w_full()
            .grow(1.0)
            .center()
            .gap(10.0)
            .child(
                text("Nothing in progress yet")
                    .font(tok::TextStyle::new(16.0, 600.0))
                    .color(t.text),
            )
            .child(
                text("Open something from your library, and where you stopped shows up here.")
                    .font(type_::BODY)
                    .color(t.text_secondary),
            )
            .child(small_chip("Go to library", "recent-to-library", false, t, |s: &mut State| {
                s.screen = Screen::Library
            }));
    }

    let rows = s.progress.iter().map(|p| {
        let index = s.entries.iter().position(|e| e.title == p.title);
        let entry = index.and_then(|i| s.entries.get(i));
        let media = entry.map(|e| e.media).unwrap_or(Media::Manual);
        let accent = tok::accent(media.accent(), dark);
        let cover = index
            .and_then(|i| s.covers.get(&i))
            .filter(|px| px.size().0 > 0)
            .map(|px| el().size(44.0, 60.0).radius(6.0).pixels_fit(px, SurfaceFit::Fill))
            .unwrap_or_else(|| {
                el().size(44.0, 60.0)
                    .radius(6.0)
                    .fill(accent)
                    .center()
                    .child(
                        text(entry.map(|e| e.cover_mark).unwrap_or("?"))
                            .font(tok::TextStyle::new(14.0, 700.0))
                            .color(rune::oklch(0.99, 0.0, 0.0)),
                    )
            });

        row()
            .key(format!("recent-{}", p.title))
            .role("button")
            .label(p.title.as_str())
            .focusable(true)
            .w_full()
            .padding(10.0)
            .gap(12.0)
            .items_center()
            .radius(tok::radius::MD)
            .fill(t.card)
            .border(1.0, t.card_border)
            .hover(t.hover)
            .press_scale(0.997)
            .on_press(move |s: &mut State| {
                if let Some(index) = index {
                    s.open_progress(index);
                }
            })
            .child(cover)
            .child(
                col()
                    .gap(3.0)
                    .grow(1.0)
                    .min_w(0.0)
                    .child(
                        text(p.title.as_str())
                            .font(tok::TextStyle::new(14.0, 600.0))
                            .color(t.text)
                            .truncate(),
                    )
                    .child(
                        text(format!(
                            "{} · page {} / {}",
                            p.label,
                            p.page + 1,
                            p.page_count
                        ))
                        .font(type_::BODY)
                        .color(t.text_secondary),
                    ),
            )
            .child(text("Continue").font(type_::LABEL).color(accent))
    });

    viewport(col().w_full().gap(8.0).children(rows))
}

/// The library: one card per entry, in a scroll column.
fn library(s: &State, dark: bool, t: &tok::Theme) -> El {
    let cards = s.entries.iter().enumerate().map(|(i, e)| {
        let cover = s.readers.get(&i).map(|r| &r.cover).or_else(|| s.covers.get(&i)).filter(|p| p.size().0 > 0);
        card(s, e, i, i == s.selected, dark, t, cover)
    });

    viewport(col().w_full().gap(10.0).children(cards))
}

/// Explore: every site in the catalog, filtered by the search field.
fn explore(s: &State, t: &tok::Theme) -> El {
    let found = filtered(&s.query.text, sources::all());

    let field = text_input(&s.query, type_::BODY.lh(22.0))
        .key("query")
        .single_line()
        .w_full()
        .color(t.text)
        .placeholder(
            format!("Search {} sites by name, host or kind", sources::len()),
            t.text_secondary,
        )
        .on_edit(|s: &mut State| {
            s.explore_scroll.set(0.0);
            &mut s.query
        });

    let search = el()
        .grow(1.0)
        .padding(10.0)
        .radius(tok::radius::SM)
        .fill(t.card)
        .border(1.0, t.card_border)
        .child(field);

    let views = el()
        .padding(2.0)
        .radius(tok::radius::MD)
        .fill(t.control_track)
        .child(
            row().gap(2.0)
                .child(choice_chip(
                    "List",
                    "view-list".into(),
                    s.explore_view == ExploreView::List,
                    t,
                    |s: &mut State| {
                        s.explore_view = ExploreView::List;
                        s.explore_scroll.set(0.0);
                    },
                ))
                .child(choice_chip(
                    "Icons",
                    "view-icons".into(),
                    s.explore_view == ExploreView::Grid,
                    t,
                    |s: &mut State| {
                        s.explore_view = ExploreView::Grid;
                        s.explore_scroll.set(0.0);
                    },
                )),
        );

    let mut stack = col().w_full().gap(10.0).child(
        row().w_full().gap(10.0).items_center().child(search).child(views),
    );
    if found.len() != sources::len() {
        stack = stack.child(
            text(format!("{} of {} sites", found.len(), sources::len()))
                .font(tok::TextStyle::new(11.5, 500.0))
                .color(t.text_secondary)
                .px(4.0)
                .py(4.0),
        );
    }
    // Load icons for what is on screen (plus a screenful of buffer), not all 658 at once.
    match s.explore_view {
        ExploreView::Grid => {
            let first = (s.explore_scroll.get().max(0.0) / 100.0) as usize;
            let start = first.saturating_sub(2) * 7;
            let end = (first + 10) * 7;
            for site in found.iter().skip(start).take(end.saturating_sub(start)) {
                s.favicons.ensure(&site.domain);
            }
        }
        ExploreView::List => {
            let first = (s.explore_scroll.get().max(0.0) / 50.0) as usize;
            let start = first.saturating_sub(10);
            for site in found.iter().skip(start).take(60) {
                s.favicons.ensure(&site.domain);
            }
        }
    }

    stack = match s.explore_view {
        ExploreView::List => stack.children(found.iter().map(|site| source_row(s, site, t))),
        ExploreView::Grid => {
            let tiles = found.chunks(7).map(|chunk| {
                row()
                    .w_full()
                    .gap(8.0)
                    .children(chunk.iter().map(|site| source_tile(s, site, t)))
            });
            stack.child(col().w_full().gap(8.0).children(tiles))
        }
    };

    let scroll = s.explore_scroll.clone();
    viewport(stack).on_scroll_offset(move |at| scroll.set(at.offset[1]))
}

/// One tile of the icon grid: the favicon, then the site's name under it.
fn source_tile(s: &State, site: &'static sources::Site, t: &tok::Theme) -> El {
    let domain: &'static str = site.domain.as_str();
    col()
        .key(format!("tile-{}", site.name))
        .role("button")
        .label(site.title.as_str())
        .focusable(true)
        .size(100.0, 92.0)
        .gap(6.0)
        .padding(6.0)
        .items_center()
        .radius(tok::radius::MD)
        .hover(t.hover)
        .press_scale(0.97)
        .on_press(move |s: &mut State| {
            s.screen = Screen::Source(domain);
            s.load(domain);
        })
        .child(site_badge(s, site, 40.0, t))
        .child(
            text(site.title.as_str())
                .font(tok::TextStyle::new(11.0, 500.0))
                .color(t.text)
                .align(rune::Align::Center)
                .truncate(),
        )
}

/// One row of the catalog: favicon, name, host, kind and locale. Pressing opens the site.
fn source_row(s: &State, site: &'static sources::Site, t: &tok::Theme) -> El {
    let domain: &'static str = site.domain.as_str();
    let mut tag = site.kind_label().to_string();
    if !site.locale.is_empty() {
        tag.push_str(" · ");
        tag.push_str(&site.locale);
    }

    row()
        .key(format!("site-{}-{}", site.family, site.name))
        .role("button")
        .label(site.title.as_str())
        .focusable(true)
        .w_full()
        .h(40.0)
        .px(10.0)
        .gap(10.0)
        .items_center()
        .radius(tok::radius::SM)
        .hover(t.hover)
        .on_press(move |s: &mut State| {
            s.screen = Screen::Source(domain);
            s.load(domain);
        })
        .child(site_badge(s, site, 22.0, t))
        .child(
            text(site.title.as_str())
                .font(tok::TextStyle::new(13.0, 500.0))
                .color(t.text),
        )
        .child(
            text(if site.domain.is_empty() { "no host listed" } else { site.domain.as_str() })
                .font(type_::BODY)
                .color(t.text_secondary),
        )
        .child(el().grow(1.0))
        .child(chip(tag, t))
}

/// A single entry, opened from the collection.
fn entry(s: &State, index: usize, dark: bool, t: &tok::Theme) -> El {
    let e = &s.entries[index];
    let accent = tok::accent(e.media.accent(), dark);
    let ink = rune::oklch(0.99, 0.0, 0.0);

    let cover_pixels = s
        .readers
        .get(&index)
        .map(|r| &r.cover)
        .or_else(|| s.covers.get(&index))
        .filter(|p| p.size().0 > 0);
    let cover = match cover_pixels {
        Some(pixels) => el()
            .size(170.0, 226.0)
            .radius(tok::radius::MD)
            .pixels_fit(pixels, SurfaceFit::Fill),
        None => el()
            .size(170.0, 226.0)
            .radius(tok::radius::MD)
            .fill(accent)
            .gradient(accent, rune::oklch(0.3, 0.02, 265.0))
            .center()
            .child(
                text(e.cover_mark)
                    .font(tok::TextStyle::new(44.0, 700.0))
                    .color(ink),
            ),
    };

    let open = match e.source.home() {
        Some(url) => el()
            .key("open-site")
            .role("button")
            .label("Open on site")
            .focusable(true)
            .self_start()
            .px(12.0)
            .py(7.0)
            .radius(tok::radius::SM)
            .fill(accent)
            .press_scale(0.97)
            .on_press_tx(move |_: &mut State, tx: &mut Tx| {
                let _ = tx.open_url(&url);
            })
            .child(text("Open on site").font(type_::LABEL).color(ink)),
        None => el(),
    };

    let source_line = row()
        .items_center()
        .gap(7.0)
        .child(host_badge(s, e.source.host, e.source.name, 18.0, t))
        .child(text(e.source.name).font(type_::LABEL).color(t.text))
        .child(
            text(e.source.host)
                .font(type_::BODY)
                .color(if e.source.catalogued { accent } else { t.text_secondary }),
        );

    let details = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(12.0)
        .child(
            text(e.title)
                .font(tok::TextStyle::new(24.0, 600.0))
                .color(t.text)
                .wrap(),
        )
        .child(
            row()
                .gap(10.0)
                .items_center()
                .child(chip(e.media.label().to_string(), t))
                .child(source_line),
        )
        .child(
            text(e.description)
                .font(tok::TextStyle::new(14.0, 400.0))
                .color(t.text_secondary)
                .wrap(),
        )
        .child(open)
        .child(el().grow(1.0));

    viewport(
        col()
            .w_full()
            .gap(18.0)
            .child(back_chip("Library", Screen::Library, t))
            .child(row().w_full().gap(20.0).items_start().child(cover).child(details))
            .child(chapters(s, index, t)),
    )
}

/// The chapter list for an entry, or the state of reading it.
fn chapters(s: &State, index: usize, t: &tok::Theme) -> El {
    let Some(reader) = s.readers.get(&index) else { return el() };
    match &reader.state {
        ReadState::Loading => notice(
            "Reading the chapters…".to_string(),
            format!(
                "Parsing {} and its chapter list. The result and the cover are kept in {}, so the \
                 next open needs no network.",
                s.entries[index].source.host,
                cache::location().display()
            ),
            t,
        ),
        ReadState::Failed(e) => col()
            .w_full()
            .gap(10.0)
            .child(notice("Couldn't read the chapters".to_string(), e.clone(), t))
            .child(
                row().gap(8.0).child(
                    el()
                        .key("retry-chapters")
                        .role("button")
                        .label("Try again")
                        .focusable(true)
                        .self_start()
                        .px(12.0)
                        .py(7.0)
                        .radius(tok::radius::SM)
                        .fill(t.control_track)
                        .hover(t.hover)
                        .press_scale(0.97)
                        .on_press(move |s: &mut State| s.refresh_entry(index))
                        .child(text("Try again").font(type_::LABEL).color(t.text)),
                ),
            ),
        ReadState::Ready(series) => {
            let mut header = row()
                .w_full()
                .items_center()
                .gap(10.0)
                .child(
                    text(format!("{} chapters", series.chapters.len()))
                        .font(tok::TextStyle::new(14.0, 600.0))
                        .color(t.text),
                );
            if let Some(mark) = s.read_mark(index) {
                header = header.child(
                    text(format!("read through {}", number_label(mark.through)))
                        .font(tok::TextStyle::new(11.5, 500.0))
                        .color(t.text_secondary),
                );
            }
            let header = header
                .child(el().grow(1.0))
                .child(
                    el()
                        .key("refresh-chapters")
                        .role("button")
                        .label("Refresh chapters")
                        .focusable(true)
                        .px(10.0)
                        .py(5.0)
                        .radius(tok::radius::SM)
                        .fill(t.control_track)
                        .hover(t.hover)
                        .press_scale(0.97)
                        .on_press(move |s: &mut State| s.refresh_entry(index))
                        .child(
                            text("Refresh")
                                .font(tok::TextStyle::new(11.5, 500.0))
                                .color(t.text_secondary),
                        ),
                );

            let download = row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(
                    text("Download")
                        .font(tok::TextStyle::new(11.5, 500.0))
                        .color(t.text_secondary),
                )
                .child(
                    el()
                        .key("download-range-open")
                        .role("button")
                        .label("Choose a chapter range to download")
                        .focusable(true)
                        .px(12.0)
                        .py(6.0)
                        .radius(tok::radius::SM)
                        .fill(t.control_track)
                        .hover(t.hover)
                        .press_scale(0.97)
                        .on_press(move |s: &mut State| s.open_range(index))
                        .child(
                            text("Choose chapters…")
                                .font(tok::TextStyle::new(11.5, 600.0))
                                .color(t.text),
                        ),
                );

            let mut stack = col().w_full().gap(6.0).child(header).child(download);
            if let Some(range) = s.range.as_ref().filter(|r| r.entry == index) {
                stack = stack.child(range_panel(range, series, t));
            }
            if let Some(d) = s.downloads.get(&index) {
                stack = stack.child(text(progress_line(d)).font(type_::BODY).color(t.text_secondary));
            }
            stack.children(
                series
                    .chapters
                    .iter()
                    .enumerate()
                    .map(|(i, c)| chapter_row(c, i, index, s.is_read(index, i), t)),
            )
        }
    }
}

/// The one-line progress readout for a download batch.
fn progress_line(d: &Downloads) -> String {
    if let Some(e) = &d.error {
        return format!("Stopped: {e} ({}/{} chapters kept)", d.done_chapters, d.total_chapters);
    }
    if d.finished {
        return format!(
            "Downloaded {} chapters · {} pages, stored locally",
            d.done_chapters, d.done_pages
        );
    }
    format!(
        "Downloading {} · {}/{} chapters · {}/{} pages",
        d.current, d.done_chapters, d.total_chapters, d.done_pages, d.total_pages
    )
}

/// The range picker: two chapter numbers, presets, a live count and the download action.
fn range_panel(range: &RangePicker, series: &scrape::Series, t: &tok::Theme) -> El {
    let entry = range.entry;
    let field = |edit: &TextEdit, key: &'static str, placeholder: &'static str| {
        el()
            .w(96.0)
            .padding(8.0)
            .radius(tok::radius::SM)
            .fill(t.control_track)
            .border(1.0, t.card_border)
            .child(
                text_input(edit, type_::BODY.lh(20.0))
                    .key(key)
                    .single_line()
                    .w_full()
                    .color(t.text)
                    .placeholder(placeholder, t.text_secondary)
                    .on_edit(move |s: &mut State| {
                        let picker = s.range.as_mut().expect("the range panel is open");
                        match key {
                            "range-from" => &mut picker.from,
                            _ => &mut picker.to,
                        }
                    }),
            )
    };

    let bounds = match (parse_number(&range.from.text), parse_number(&range.to.text)) {
        (Some(a), Some(b)) => Some((a.min(b), a.max(b))),
        _ => None,
    };
    let count = bounds
        .map(|(from, to)| chapters_in_range(series, from, to).len())
        .unwrap_or(0);
    let summary = match bounds {
        Some((from, to)) => format!(
            "{} → {} · {} chapter{}",
            number_label(from),
            number_label(to),
            count,
            if count == 1 { "" } else { "s" }
        ),
        None => "Type chapter numbers".to_string(),
    };

    let preset = |label: &'static str, key: &'static str, what: RangePreset| {
        el()
            .key(key)
            .role("button")
            .label(format!("Fill {label}"))
            .focusable(true)
            .px(8.0)
            .py(4.0)
            .radius(tok::radius::SM)
            .fill(t.control_track)
            .hover(t.hover)
            .press_scale(0.97)
            .on_press(move |s: &mut State| s.fill_range(entry, what))
            .child(
                text(label)
                    .font(tok::TextStyle::new(10.5, 500.0))
                    .color(t.text_secondary),
            )
    };

    let cancel = el()
        .key("range-cancel")
        .role("button")
        .label("Cancel")
        .focusable(true)
        .px(12.0)
        .py(5.0)
        .radius(tok::radius::SM)
        .fill(t.control_track)
        .hover(t.hover)
        .press_scale(0.97)
        .on_press(|s: &mut State| s.range = None)
        .child(text("Cancel").font(tok::TextStyle::new(11.5, 600.0)).color(t.text));

    let enabled = count > 0;
    let download = el()
        .key("range-download")
        .role("button")
        .label("Download this range")
        .focusable(true)
        .px(12.0)
        .py(5.0)
        .radius(tok::radius::SM)
        .fill(if enabled { tok::accent(0, true) } else { t.control_track })
        .hover(t.hover)
        .press_scale(0.97)
        .on_press(move |s: &mut State| s.download_range(entry))
        .child(
            text("Download range")
                .font(tok::TextStyle::new(11.5, 600.0))
                .color(if enabled {
                    rune::oklch(0.99, 0.0, 0.0)
                } else {
                    t.text_secondary
                }),
        );

    col()
        .w_full()
        .gap(10.0)
        .padding(12.0)
        .radius(tok::radius::MD)
        .fill(t.card)
        .border(1.0, t.card_border)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(
                    text("Download a range")
                        .font(tok::TextStyle::new(13.0, 600.0))
                        .color(t.text),
                )
                .child(text(summary).font(type_::BODY).color(t.text_secondary))
                .child(el().grow(1.0))
                .child(preset("Next 5", "range-next-5", RangePreset::Next(5)))
                .child(preset("Next 10", "range-next-10", RangePreset::Next(10)))
                .child(preset("Unread", "range-unread", RangePreset::Unread))
                .child(preset("All", "range-all", RangePreset::All)),
        )
        .child(
            row()
                .w_full()
                .h(36.0)
                .items_center()
                .gap(8.0)
                .child(text("From").font(type_::LABEL).color(t.text_secondary))
                .child(field(&range.from, "range-from", "100"))
                .child(text("to").font(type_::LABEL).color(t.text_secondary))
                .child(field(&range.to, "range-to", "120"))
                .child(el().grow(1.0))
                .child(cancel)
                .child(download),
        )
}

/// One chapter: press to read it — from the week's cache when it is there, else streamed from the
/// site page by page as it is read. Chapters at or below the read watermark are dimmed.
fn chapter_row(
    c: &scrape::Chapter,
    chapter_index: usize,
    entry_index: usize,
    read: bool,
    t: &tok::Theme,
) -> El {
    let base = row()
        .key(format!("chapter-{}", c.url))
        .role("button")
        .label(c.label.as_str())
        .focusable(true)
        .w_full()
        .h(34.0)
        .px(10.0)
        .gap(10.0)
        .items_center()
        .radius(tok::radius::SM)
        .hover(t.hover)
        .child(
            text(c.label.as_str())
                .font(tok::TextStyle::new(13.0, 500.0))
                .color(if read { t.text_secondary } else { t.text }),
        )
        .child(el().grow(1.0));

    base.on_press(move |s: &mut State| s.open_chapter(entry_index, chapter_index))
        .child(
            text(if read { "Re-read" } else { "Read" })
                .font(type_::LABEL)
                .color(if read { t.text_secondary } else { tok::accent(0, true) }),
        )
}


/// Webtoon layout: every page of the chapter, stacked, scrolling continuously. Each page is a box
/// of its real proportions holding a placeholder until its image is decoded, so the scroll length
/// is right before anything loads and you can see what's still coming.
/// A page's native size, or the placeholder while a streamed page's size is still unknown.
fn page_size(size: Option<&(u32, u32)>) -> (u32, u32) {
    match size {
        Some((w, h)) if *w > 0 && *h > 0 => (*w, *h),
        _ => (800, 1200),
    }
}

/// How tall a page is on screen at a given strip width.
fn display_height(size: &(u32, u32), width: f32) -> f32 {
    let (w, h) = page_size(Some(size));
    width * h as f32 / w as f32
}

/// The page at the top of the strip and how far down it the viewport starts, in the page's own
/// pixels, when the strip is scrolled by `offset` points.
fn page_at_offset_ex(sizes: &[(u32, u32)], offset: f32, width: f32) -> (usize, f32) {
    let mut y = 0.0f32;
    for (index, size) in sizes.iter().enumerate() {
        let (w, h) = page_size(Some(size));
        let height = width * h as f32 / w as f32;
        if offset < y + height {
            let native = (offset - y) * w as f32 / width;
            return (index, native.clamp(0.0, h as f32));
        }
        y += height;
    }
    let last = sizes.len().saturating_sub(1);
    let (_, h) = page_size(sizes.get(last));
    (last, h as f32)
}

/// Which page sits at the top of the strip when it is scrolled by `offset` points.
#[allow(dead_code)] // the page-mapping tests read it; the reader uses the `_ex` form
fn page_at_offset(sizes: &[(u32, u32)], offset: f32, width: f32) -> usize {
    page_at_offset_ex(sizes, offset, width).0
}

/// The strip offset of `native` image pixels down `anchor`, at a given strip width.
fn offset_for(sizes: &[(u32, u32)], anchor: usize, native: f32, width: f32) -> f32 {
    let count = sizes.len();
    if count == 0 {
        return 0.0;
    }
    let anchor = anchor.min(count - 1);
    let above: f32 = sizes
        .iter()
        .take(anchor)
        .map(|size| display_height(size, width))
        .sum();
    let (w, h) = page_size(sizes.get(anchor));
    above + native.clamp(0.0, h as f32) * width / w as f32
}

/// The strip offset of the reading anchor: the page under the top edge, and the image row there.
fn anchor_offset(reading: &Reading, width: f32) -> f32 {
    offset_for(
        &reading.sizes,
        reading.scroll_page.get(),
        reading.scroll_y.get(),
        width,
    )
}

/// Scrolls the strip by `dy` points, from a wheel, a button or a key. The position is anchored to
/// the page under the top edge and a row in that page's own pixels, so a page whose height arrives
/// later (or a zoom) keeps the same image under the top edge instead of jumping.
fn scroll_by(s: &mut State, dy: f32) {
    let max = s.scroll_max.get();
    let Some(reading) = &s.reading else {
        // No reader (unit tests): the plain fraction model.
        let step = if max > 0.0 { dy / max } else { 0.0 };
        s.scroll_frac
            .set((s.scroll_frac.get() + step).clamp(0.0, 1.0));
        return;
    };
    let width = s.strip_width.get().max(1.0);
    let next = (anchor_offset(reading, width) + dy).clamp(0.0, max);
    let (page, native) = page_at_offset_ex(&reading.sizes, next, width);
    reading.scroll_page.set(page);
    reading.scroll_y.set(native);
    s.scroll_frac.set(if max > 0.0 { next / max } else { 0.0 });
}

/// Handles wheel deltas over the reader's page area and scrolls the webtoon strip.
fn wheel_reader(s: &mut State, e: WheelEvent, _tx: &mut Tx) -> bool {
    if s.reading.is_none() {
        return false;
    }
    if s.settings.mode != ReadMode::Webtoon {
        return false;
    }
    // Wheel deltas arrive positive when the wheel turns *up*; our offset grows downward.
    scroll_by(s, -e.dy);
    true
}

fn webtoon_strip(
    s: &State,
    reading: &Reading,
    cx: &mut Cx<State>,
    t: &tok::Theme,
    width: f32,
    prefix: &str,
) -> El {
    let width = width;
    const AHEAD: usize = 8;

    // The scroll offset comes from the layout, not from a draw handler: the content column is
    // laid out after scrolling, the viewport box stays put, and the difference is the offset.
    let strip_key = format!("{prefix}-strip-{}", reading.chapter);
    let content_key = format!("{prefix}-content-{}", reading.chapter);
    // The strip is moved by our own offset: a clipped box with the content positioned inside it.
    // That keeps scrolling under the app's control (Rune's scroll requests didn't land here).
    let total: f32 = reading
        .sizes
        .iter()
        .map(|size| display_height(size, width))
        .sum();
    let viewport_h = cx.window_layout(&strip_key).map(|r| r[3]).unwrap_or(480.0);
    let max = (total - viewport_h).max(0.0);
    s.scroll_max.set(max);
    s.strip_width.set(width);
    let offset = anchor_offset(reading, width).clamp(0.0, max);
    let (visible, native) = page_at_offset_ex(&reading.sizes, offset, width);
    reading.scroll_page.set(visible);
    reading.scroll_y.set(native);
    s.scroll_frac
        .set(if max > 0.0 { offset / max } else { 0.0 });

    // Crossing into another page queues it and the pages after it.
    if reading.requested_from.get() != visible {
        reading.requested_from.set(visible);
        let last = (visible + AHEAD).min(reading.page_count.saturating_sub(1));
        for page in visible.saturating_sub(1)..=last {
            reading.request(page);
        }
    }

    let pages = (0..reading.page_count).map(|i| {
        let (w, h) = reading.sizes.get(i).copied().unwrap_or((800, 1200));
        let (w, h) = if w == 0 || h == 0 { (800, 1200) } else { (w, h) };
        let height = width * h as f32 / w as f32;
        let placeholder = col()
            .size(width, height)
            .fill(t.card)
            .border(1.0, t.card_border)
            .items_center()
            .padding(20.0)
            .gap(6.0)
            .child(
                text(format!("Page {}", i + 1))
                    .font(tok::TextStyle::new(13.0, 600.0))
                    .color(t.text_secondary),
            )
            .child(
                text(if reading.failed.contains(&i) { "couldn't load" } else { "loading…" })
                    .font(tok::TextStyle::new(11.5, 400.0))
                    .color(t.text_secondary),
            );

        let mut cell = el()
            .key(format!("{prefix}-page-{i}"))
            .size(width, height)
            .child(placeholder);
        if let Some(page_pixels) = reading.pixels.get(&i) {
            // Draw the page's tiles in one column, edge to edge. Empty tiles (spare room for a
            // page whose height wasn't known yet) are beyond `h` and never drawn.
            let mut y = 0u32;
            let mut column = col().w(width).h(height);
            for tile in &page_pixels.tiles {
                if y >= h {
                    break;
                }
                let rows = (h - y).min(MAX_TILE_HEIGHT);
                let tile_height = width * rows as f32 / w as f32;
                column = column.child(
                    el()
                        .w(width)
                        .h(tile_height)
                        .pixels_fit(tile, SurfaceFit::Fit),
                );
                y += rows;
            }
            cell = cell.child(column.absolute(0.0, 0.0));
        }
        cell
    });

    el()
        .key(strip_key)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .clip_rounded(tok::radius::MD)
        .on_wheel(wheel_reader)
        .child(
            col()
                .key(content_key)
                .w_full()
                .items_center()
                .absolute(0.0, -offset)
                .children(pages),
        )
}

/// A site page: what the scraper (or the catalog) knows about it.
fn source(s: &State, domain: &'static str, t: &tok::Theme) -> El {
    let site = sources::by_domain(domain);
    let title = site.map(|x| x.title.as_str()).unwrap_or(domain);
    if let Some(site) = site {
        s.favicons.ensure(&site.domain);
    }
    let mut meta = domain.to_string();
    if let Some(site) = site {
        meta.push_str(" · ");
        meta.push_str(site.kind_label());
        if !site.locale.is_empty() {
            meta.push_str(" · ");
            meta.push_str(&site.locale);
        }
    }

    let header = row()
        .w_full()
        .items_center()
        .gap(14.0)
        .child(match site {
            Some(site) => site_badge(s, site, 40.0, t),
            None => initial_badge(title, 40.0, t),
        })
        .child(
            col().gap(3.0).grow(1.0).min_w(0.0)
                .child(text(title).font(tok::TextStyle::new(20.0, 600.0)).color(t.text))
                .child(text(meta).font(type_::BODY).color(t.text_secondary)),
        )
        .child(back_chip("Explore", Screen::Explore, t));

    viewport(
        col()
            .w_full()
            .gap(16.0)
            .child(header)
            .child(feed(s, domain, t)),
    )
}

/// The scrape's three states, plus the "no rule for this site" case.
fn feed(s: &State, domain: &'static str, t: &tok::Theme) -> El {
    if !scrape::supported(domain) {
        return notice(
            "No scraper for this site yet".to_string(),
            "The catalog knows this site's name, host, kind and locale. Browsing it needs a \
             per-site rule, like the one DemonicScans has."
                .to_string(),
            t,
        );
    }

    match s.feeds.get(domain) {
        Some(Feed::Loaded(items)) if items.is_empty() => {
            notice("Nothing listed right now".to_string(), String::new(), t)
        }
        Some(Feed::Loaded(items)) => {
            let rows = items
                .iter()
                .map(|l| listing_row(l, t))
                .collect::<Vec<_>>();
            col()
                .w_full()
                .gap(2.0)
                .child(
                    text(format!("{} latest updates · newest chapter", items.len()))
                        .font(tok::TextStyle::new(11.5, 500.0))
                        .color(t.text_secondary)
                        .px(4.0)
                        .py(4.0),
                )
                .children(rows)
        }
        Some(Feed::Failed(e)) => col().w_full().gap(10.0).child(notice(
            "Couldn't read the site".to_string(),
            e.clone(),
            t,
        ))
        .child(
            row().gap(8.0).child(
                el()
                    .key("retry")
                    .role("button")
                    .label("Try again")
                    .focusable(true)
                    .px(12.0)
                    .py(7.0)
                    .radius(tok::radius::SM)
                    .fill(t.control_track)
                    .hover(t.hover)
                    .press_scale(0.97)
                    .on_press(move |s: &mut State| s.reload(domain))
                    .child(text("Try again").font(type_::LABEL).color(t.text)),
            ),
        ),
        Some(Feed::Loading) | None => notice(
            format!("Fetching latest updates from {domain}…"),
            "The page is read on a worker thread; the list lands when it arrives.".to_string(),
            t,
        ),
    }
}

/// One scraped series: title, newest chapter, and a press to open it on the site.
fn listing_row(l: &scrape::Listing, t: &tok::Theme) -> El {
    let url = l.url.clone();
    let key = format!("listing-{}", l.url);
    row()
        .key(key)
        .role("button")
        .label(l.title.as_str())
        .focusable(true)
        .w_full()
        .h(46.0)
        .px(10.0)
        .gap(10.0)
        .items_center()
        .radius(tok::radius::SM)
        .hover(t.hover)
        .on_press_tx(move |_: &mut State, tx: &mut Tx| {
            let _ = tx.open_url(&url);
        })
        .child(initial_badge(&l.title, 26.0, t))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(
                    text(l.title.as_str())
                        .font(tok::TextStyle::new(13.0, 500.0))
                        .color(t.text)
                        .truncate(),
                )
                .child(
                    text(l.chapter.as_str())
                        .font(tok::TextStyle::new(11.5, 400.0))
                        .color(t.text_secondary),
                ),
        )
        .child(text("Open").font(type_::LABEL).color(t.text_secondary))
}

fn notice(title: String, body: String, t: &tok::Theme) -> El {
    let mut box_ = col()
        .w_full()
        .padding(16.0)
        .gap(6.0)
        .radius(tok::radius::MD)
        .fill(t.card)
        .border(1.0, t.card_border)
        .child(text(title).font(tok::TextStyle::new(14.0, 600.0)).color(t.text));
    if !body.is_empty() {
        box_ = box_.child(text(body).font(type_::BODY).color(t.text_secondary).wrap());
    }
    box_
}

/// A rounded, tinted square with the name's first letter — the stand-in for a site icon.
fn initial_badge(name: &str, size: f32, t: &tok::Theme) -> El {
    el()
        .size(size, size)
        .radius(size / 2.0)
        .fill(t.control_track)
        .center()
        .child(
            text(initial(name))
                .font(tok::TextStyle::new(size * 0.44, 600.0))
                .color(t.text_secondary),
        )
}

/// A site's favicon on a light tile, falling back to its initial while it loads (or if it has
/// none). Favicons are square-ish and often transparent, so the tile gives them a neutral field.
fn site_badge(s: &State, site: &sources::Site, size: f32, t: &tok::Theme) -> El {
    host_badge(s, &site.domain, &site.title, size, t)
}

/// The same badge for a host the app knows by name alone (an entry's source, say).
fn host_badge(s: &State, host: &str, name: &str, size: f32, t: &tok::Theme) -> El {
    if !host.is_empty() {
        s.favicons.ensure(host);
        if let Some(pixels) = s.favicons.icon(host) {
            if pixels.size().0 > 0 {
                return el()
                    .size(size, size)
                    .radius(size * 0.24)
                    .padding(size * 0.11)
                    .fill(rune::oklch(0.98, 0.0, 0.0))
                    .child(el().w_full().h_full().pixels_fit(&pixels, SurfaceFit::Fit));
            }
        }
    }
    initial_badge(name, size, t)
}

/// A pill of muted text.
fn chip(label: String, t: &tok::Theme) -> El {
    el()
        .px(8.0)
        .py(3.0)
        .radius(4.0)
        .fill(t.control_track)
        .child(
            text(label)
                .font(tok::TextStyle::new(10.5, 500.0))
                .color(t.text_secondary),
        )
}

fn back_chip(label: &'static str, to: Screen, t: &tok::Theme) -> El {
    el()
        .key("back")
        .role("button")
        .label(format!("Back to {label}"))
        .focusable(true)
        .self_start()
        .px(10.0)
        .py(6.0)
        .radius(tok::radius::SM)
        .fill(t.control_track)
        .hover(t.hover)
        .press_scale(0.97)
        .on_press(move |s: &mut State| s.screen = to)
        .child(text("Back").font(type_::LABEL).color(t.text))
}

/// A scroll viewport around one stack, bounded so it can shrink.
fn viewport(content: El) -> El {
    col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .child(content)
}

/// Sites matching a query by name, host, kind, locale or catalog.
fn filtered<'a>(query: &str, sites: &'a [sources::Site]) -> Vec<&'a sources::Site> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return sites.iter().collect();
    }
    sites
        .iter()
        .filter(|site| {
            site.title.to_lowercase().contains(&q)
                || site.domain.to_lowercase().contains(&q)
                || site.kind.contains(&q)
                || site.locale.to_lowercase().contains(&q)
                || site.family.contains(&q)
        })
        .collect()
}

/// The letter a badge shows for a name.
fn initial(name: &str) -> String {
    match name.chars().next() {
        Some(c) => c.to_uppercase().to_string(),
        None => "·".to_string(),
    }
}

/// "638 manga · 9 comics · 5 other" — the widest three kinds.
fn kind_summary() -> String {
    sources::by_kind()
        .iter()
        .take(3)
        .map(|(kind, n)| format!("{n} {kind}"))
        .collect::<Vec<_>>()
        .join(" · ")
}

/// One library card: cover thumbnail, title, short description, and where it came from.
fn card(
    s: &State,
    e: &Entry,
    index: usize,
    selected: bool,
    dark: bool,
    t: &tok::Theme,
    cover_pixels: Option<&Pixels>,
) -> El {
    let accent = tok::accent(e.media.accent(), dark);
    let cover_ink = rune::oklch(0.99, 0.0, 0.0);

    let cover = match cover_pixels {
        Some(pixels) => el()
            .size(78.0, 104.0)
            .radius(tok::radius::SM)
            .pixels_fit(pixels, SurfaceFit::Fill),
        None => el()
            .size(78.0, 104.0)
            .radius(tok::radius::SM)
            .fill(accent)
            .gradient(accent, rune::oklch(0.3, 0.02, 265.0))
            .center()
            .child(
                text(e.cover_mark)
                    .font(tok::TextStyle::new(22.0, 700.0))
                    .color(cover_ink),
            ),
    };

    let footer = row()
        .w_full()
        .items_center()
        .gap(6.0)
        .child(host_badge(s, e.source.host, e.source.name, 16.0, t))
        .child(text(e.source.name).font(type_::LABEL).color(t.text))
        // A host the catalog knows is tinted: it's a site the tracker can pull from.
        .child(
            text(e.source.host)
                .font(type_::BODY)
                .color(if e.source.catalogued { accent } else { t.text_secondary }),
        )
        .child(el().grow(1.0))
        .child(text(e.media.label()).font(type_::LABEL).color(accent));

    let body = col()
        .grow(1.0)
        .min_w(0.0)
        .justify_between()
        .child(
            col().gap(5.0)
                .child(
                    text(e.title)
                        .font(tok::TextStyle::new(15.0, 600.0))
                        .color(t.text)
                        .truncate(),
                )
                .child(
                    text(e.description)
                        .font(type_::BODY)
                        .color(t.text_secondary)
                        .max_lines(2)
                        .truncate(),
                ),
        )
        .child(footer);

    row()
        .key(format!("card-{index}"))
        .role("button")
        .label(e.title)
        .focusable(true)
        .w_full()
        .padding(12.0)
        .gap(14.0)
        .radius(tok::radius::LG)
        .fill(t.card)
        .border(
            if selected { 1.5 } else { 1.0 },
            if selected { accent } else { t.card_border },
        )
        .shadow(1.0, 14.0, t.shadow_soft)
        .hover(t.hover)
        .press_scale(0.995)
        .on_press(move |s: &mut State| {
            s.selected = index;
            s.screen = Screen::Entry(index);
            s.open_entry(index);
        })
        .child(cover)
        .child(body)
}

/// Cycles the appearance: follow the system, dark, light.
fn appearance_toggle(current: Appearance, t: &tok::Theme) -> El {
    el()
        .key("appearance")
        .role("button")
        .label("Switch appearance")
        .focusable(true)
        .px(10.0)
        .py(6.0)
        .radius(tok::radius::SM)
        .fill(t.control_track)
        .hover(t.hover)
        .press_scale(0.97)
        .on_press(|s: &mut State| {
            s.settings.appearance = match s.settings.appearance {
                Appearance::System => Appearance::Dark,
                Appearance::Dark => Appearance::Light,
                Appearance::Light => Appearance::System,
            };
            s.save_settings();
        })
        .child(
            text(match current {
                Appearance::System => "Auto",
                Appearance::Dark => "Dark",
                Appearance::Light => "Light",
            })
            .font(type_::LABEL)
            .color(t.text),
        )
}

/// One option in a settings row.
fn choice_chip(
    label: &'static str,
    key: String,
    active: bool,
    t: &tok::Theme,
    f: fn(&mut State),
) -> El {
    el()
        .key(key)
        .role("radio")
        .label(label)
        .checked(active)
        .focusable(true)
        .px(10.0)
        .py(5.0)
        .radius(6.0)
        .fill(if active { t.card } else { Color::TRANSPARENT })
        .hover(t.hover)
        .press_scale(0.97)
        .on_press(f)
        .child(
            text(label)
                .font(tok::TextStyle::new(11.5, 500.0))
                .color(if active { t.text } else { t.text_secondary }),
        )
}

/// Settings: the defaults every screen starts from.
fn settings(s: &State, t: &tok::Theme) -> El {
    let row_of = |title: &'static str, note: &'static str, choices: El| {
        row()
            .w_full()
            .padding(12.0)
            .gap(16.0)
            .items_center()
            .radius(tok::radius::MD)
            .fill(t.card)
            .border(1.0, t.card_border)
            .child(
                col().gap(3.0).grow(1.0).min_w(0.0)
                    .child(
                        text(title)
                            .font(tok::TextStyle::new(13.0, 600.0))
                            .color(t.text),
                    )
                    .child(text(note).font(type_::BODY).color(t.text_secondary).wrap()),
            )
            .child(
                el()
                    .padding(2.0)
                    .radius(tok::radius::MD)
                    .fill(t.control_track)
                    .child(row().gap(2.0).child(choices)),
            )
    };

    let appearance = row().gap(2.0)
        .child(choice_chip("Auto", "set-appearance-auto".into(), s.settings.appearance == Appearance::System, t, |s: &mut State| {
            s.settings.appearance = Appearance::System;
            s.save_settings();
        }))
        .child(choice_chip("Dark", "set-appearance-dark".into(), s.settings.appearance == Appearance::Dark, t, |s: &mut State| {
            s.settings.appearance = Appearance::Dark;
            s.save_settings();
        }))
        .child(choice_chip("Light", "set-appearance-light".into(), s.settings.appearance == Appearance::Light, t, |s: &mut State| {
            s.settings.appearance = Appearance::Light;
            s.save_settings();
        }));

    let mode = row().gap(2.0)
        .child(choice_chip("Manga", "set-mode-manga".into(), s.settings.mode == ReadMode::Manga, t, |s: &mut State| {
            s.settings.mode = ReadMode::Manga;
            s.save_settings();
        }))
        .child(choice_chip("Comic", "set-mode-comic".into(), s.settings.mode == ReadMode::Comic, t, |s: &mut State| {
            s.settings.mode = ReadMode::Comic;
            s.save_settings();
        }))
        .child(choice_chip("Webtoon", "set-mode-webtoon".into(), s.settings.mode == ReadMode::Webtoon, t, |s: &mut State| {
            s.settings.mode = ReadMode::Webtoon;
            s.save_settings();
        }));

    let count = row().gap(2.0)
        .child(choice_chip("1", "set-download-1".into(), s.settings.download_count == 1, t, |s: &mut State| {
            s.settings.download_count = 1;
            s.save_settings();
        }))
        .child(choice_chip("5", "set-download-5".into(), s.settings.download_count == 5, t, |s: &mut State| {
            s.settings.download_count = 5;
            s.save_settings();
        }))
        .child(choice_chip("10", "set-download-10".into(), s.settings.download_count == 10, t, |s: &mut State| {
            s.settings.download_count = 10;
            s.save_settings();
        }))
        .child(choice_chip("All", "set-download-all".into(), s.settings.download_count == 0, t, |s: &mut State| {
            s.settings.download_count = 0;
            s.save_settings();
        }));

    viewport(
        col()
            .w_full()
            .gap(8.0)
            .child(row_of(
                "Appearance",
                "Follow the system, or pin the app to one look.",
                appearance,
            ))
            .child(row_of(
                "Reading layout",
                "The layout every chapter opens in; the reader can still switch it per chapter.",
                mode,
            ))
            .child(row_of(
                "Default download",
                "How many unread chapters a new download range starts with.",
                count,
            ))
            .child(
                row()
                    .w_full()
                    .padding(12.0)
                    .gap(16.0)
                    .items_center()
                    .radius(tok::radius::MD)
                    .fill(t.card)
                    .border(1.0, t.card_border)
                    .child(
                        col().gap(3.0).grow(1.0).min_w(0.0)
                            .child(
                                text("Storage")
                                    .font(tok::TextStyle::new(13.0, 600.0))
                                    .color(t.text),
                            )
                            .child(
                                text(cache::location().display().to_string())
                                    .font(tok::TextStyle::new(11.5, 400.0))
                                    .color(t.text_secondary)
                                    .wrap(),
                            ),
                    )
                    .child(
                        text(format!(
                            "{:.1} MB",
                            cache::size_on_disk() as f64 / 1_048_576.0
                        ))
                        .font(type_::LABEL)
                        .color(t.text_secondary),
                    ),
            ),
    )
}

/// Downloads: every chapter stored locally, ready to read offline.
fn downloads(s: &State, t: &tok::Theme) -> El {
    if s.downloaded.is_empty() {
        return col()
            .w_full()
            .grow(1.0)
            .center()
            .gap(10.0)
            .child(
                text("Nothing downloaded yet")
                    .font(tok::TextStyle::new(16.0, 600.0))
                    .color(t.text),
            )
            .child(
                text("Download chapters from an entry, and they show up here to read offline.")
                    .font(type_::BODY)
                    .color(t.text_secondary),
            );
    }

    let rows = s.downloaded.iter().map(|chapter| {
        let url = chapter.url.clone();
        let key = format!("download-{}", chapter.url);
        let series = if chapter.series.is_empty() {
            chapter.label.clone()
        } else {
            chapter.series.clone()
        };
        let size = cache::chapter_size(chapter) as f64 / 1_048_576.0;
        let delete_url = chapter.url.clone();

        row()
            .key(key)
            .role("button")
            .label(series.as_str())
            .focusable(true)
            .w_full()
            .padding(10.0)
            .gap(12.0)
            .items_center()
            .radius(tok::radius::MD)
            .fill(t.card)
            .border(1.0, t.card_border)
            .hover(t.hover)
            .press_scale(0.997)
            .on_press(move |s: &mut State| s.open_download(&url))
            .child(initial_badge(&series, 26.0, t))
            .child(
                col()
                    .gap(3.0)
                    .grow(1.0)
                    .min_w(0.0)
                    .child(
                        text(series.as_str())
                            .font(tok::TextStyle::new(13.0, 600.0))
                            .color(t.text)
                            .truncate(),
                    )
                    .child(
                        text(format!("{} · {} {} · {size:.1} MB", chapter.label, chapter.pages.len(), if chapter.pages.len() == 1 { "page" } else { "pages" }))
                            .font(type_::BODY)
                            .color(t.text_secondary),
                    ),
            )
            .child(
                el()
                    .key(format!("delete-{}", chapter.url))
                    .role("button")
                    .label(format!("Delete {}", chapter.label))
                    .focusable(true)
                    .px(10.0)
                    .py(5.0)
                    .radius(tok::radius::SM)
                    .fill(t.control_track)
                    .hover(t.hover)
                    .press_scale(0.97)
                    .on_press(move |s: &mut State| {
                        cache::forget_chapter(&delete_url);
                        s.downloaded = cache::downloaded_chapters();
                    })
                    .child(
                        text("Delete")
                            .font(tok::TextStyle::new(11.5, 500.0))
                            .color(t.text_secondary),
                    ),
            )
    });

    viewport(col().w_full().gap(8.0).children(rows))
}

/// The reader: a full-window page over a dark backdrop, with floating bubbles for the controls.
/// The app's chrome (tabs, header, settings) is gone while reading.
fn reading(s: &State, cx: &mut Cx<State>, _app: &tok::Theme) -> El {
    // Reading is always dark, whatever appearance the rest of the app uses.
    let t = &tok::theme(true);
    let Some(reading) = &s.reading else { return el() };
    let chapter_label = match s.readers.get(&reading.entry) {
        Some(Reader { state: ReadState::Ready(series), .. }) => series
            .chapters
            .get(reading.chapter)
            .map(|c| c.label.as_str())
            .unwrap_or("Chapter"),
        _ => "Chapter",
    };
    let shown_page = if s.settings.mode == ReadMode::Webtoon {
        reading.scroll_page.get()
    } else {
        reading.page
    };

    let page = if reading.page_count == 0 {
        match &reading.status {
            ReadingStatus::Failed(e) => col()
                .w_full()
                .h_full()
                .center()
                .gap(12.0)
                .child(
                    text("Couldn't open this chapter")
                        .font(tok::TextStyle::new(15.0, 600.0))
                        .color(t.text),
                )
                .child(text(e.clone()).font(type_::BODY).color(t.text_secondary))
                .child(
                    el()
                        .key("reader-retry")
                        .role("button")
                        .label("Try again")
                        .focusable(true)
                        .px(14.0)
                        .py(8.0)
                        .radius(tok::radius::SM)
                        .fill(t.control_track)
                        .hover(t.hover)
                        .press_scale(0.97)
                        .on_press(|s: &mut State| s.retry_chapter())
                        .child(text("Try again").font(type_::LABEL).color(t.text)),
                ),
            _ => col().w_full().h_full().center().gap(8.0).child(
                text("Fetching the chapter…")
                    .font(type_::BODY)
                    .color(t.text_secondary),
            ),
        }
    } else if s.settings.mode == ReadMode::Webtoon {
        let strip_key = format!("reader-strip-{}", reading.chapter);
        let viewport = cx.window_layout(&strip_key).map(|r| r[2]).unwrap_or(560.0);
        let width = match s.zoom {
            ZoomMode::Factor(z) => viewport * z,
            ZoomMode::Original => {
                let native = reading.sizes.first().map(|(w, _)| *w as f32).unwrap_or(800.0);
                native / cx.env().scale.max(0.5)
            }
        };
        webtoon_strip(s, reading, cx, t, width, "wt")
    } else {
        let error_page = reading.page;
        match reading.pixels.get(&reading.page).filter(|p| p.ready()) {
            Some(page_pixels) => {
                let (w, h) = reading
                    .sizes
                    .get(reading.page)
                    .copied()
                    .unwrap_or((800, 1200));
                let (w, h) = if w == 0 || h == 0 { (800, 1200) } else { (w, h) };
                let box_w = cx.window_layout("reader-page").map(|r| r[2]).unwrap_or(560.0);
                let box_h = cx.window_layout("reader-page").map(|r| r[3]).unwrap_or(640.0);
                let scale = (box_w / w as f32).min(box_h / h as f32);
                let draw_w = (w as f32 * scale).max(1.0);
                let mut column = col().w(draw_w);
                let mut y = 0u32;
                for tile in &page_pixels.tiles {
                    if y >= h {
                        break;
                    }
                    let rows = (h - y).min(MAX_TILE_HEIGHT);
                    let tile_height = draw_w * rows as f32 / w as f32;
                    column = column.child(
                        el()
                            .w(draw_w)
                            .h(tile_height)
                            .pixels_fit(tile, SurfaceFit::Fit),
                    );
                    y += rows;
                }
                el().w_full().h_full().center().child(column)
            }
            None => match &reading.page_error {
                Some(e) => col()
                    .w_full()
                    .h_full()
                    .center()
                    .gap(10.0)
                    .child(
                        text(format!("Couldn't load this page: {e}"))
                            .font(type_::BODY)
                            .color(t.text_secondary),
                    )
                    .child(
                        el()
                            .key("page-retry")
                            .role("button")
                            .label("Try again")
                            .focusable(true)
                            .px(14.0)
                            .py(8.0)
                            .radius(tok::radius::SM)
                            .fill(t.control_track)
                            .hover(t.hover)
                            .press_scale(0.97)
                            .on_press(move |s: &mut State| s.retry_page(error_page))
                            .child(text("Try again").font(type_::LABEL).color(t.text)),
                    ),
                None => el().w_full().h_full().center().child(
                    text("Loading page…")
                        .font(type_::BODY)
                        .color(t.text_secondary),
                ),
            },
        }
    };

    let index = reading.entry;
    let back = move |s: &mut State| {
        s.reading = None;
        s.screen = Screen::Entry(index);
    };

    let zoom_label = match s.zoom {
        ZoomMode::Original => "1:1".to_string(),
        ZoomMode::Factor(z) => format!("{}%", (z * 100.0).round() as i32),
    };

    let mut rail = col()
        .items_center()
        .gap(8.0)
        .child(bubble("‹", "chapter-prev", false, t, |s: &mut State| s.turn_chapter(-1)))
        .child(bubble("›", "chapter-next", false, t, |s: &mut State| s.turn_chapter(1)))
        .child(bubble("↺", "chapter-refresh", false, t, |s: &mut State| {
            s.refresh_chapter()
        }));

    if s.settings.mode == ReadMode::Webtoon {
        rail = rail
            .child(divider(t))
            .child(bubble("↑", "scroll-up", false, t, |s: &mut State| scroll_by(s, -420.0)))
            .child(bubble("↓", "scroll-down", false, t, |s: &mut State| scroll_by(s, 420.0)));
    } else {
        rail = rail
            .child(divider(t))
            .child(bubble("‹", "page-prev", false, t, |s: &mut State| s.turn_page(-1)))
            .child(bubble("›", "page-next", false, t, |s: &mut State| s.turn_page(1)));
    }

    if reading.page_count > 0
        && (reading.page_error.is_some() || reading.failed.contains(&shown_page))
    {
        let page = shown_page;
        rail = rail.child(bubble("↻", "page-retry-bubble", false, t, move |s: &mut State| {
            s.retry_page(page)
        }));
    }

    rail = rail
        .child(divider(t))
        .child(bubble("−", "zoom-out", false, t, |s: &mut State| zoom_step(s, -1)))
        .child(
            el()
                .key("zoom-label")
                .px(8.0)
                .py(6.0)
                .radius(10.0)
                .fill(t.control_track)
                .child(
                    text(zoom_label)
                        .font(tok::TextStyle::new(10.5, 500.0))
                        .color(t.text),
                ),
        )
        .child(bubble("+", "zoom-in", false, t, |s: &mut State| zoom_step(s, 1)))
        .child(bubble("1:1", "zoom-original", s.zoom == ZoomMode::Original, t, |s: &mut State| {
            s.zoom = ZoomMode::Original
        }))
        .child(divider(t))
        .child(bubble("M", "mode-Manga", s.settings.mode == ReadMode::Manga, t, |s: &mut State| {
            s.settings.mode = ReadMode::Manga;
        }))
        .child(bubble("C", "mode-Comic", s.settings.mode == ReadMode::Comic, t, |s: &mut State| {
            s.settings.mode = ReadMode::Comic;
        }))
        .child(bubble(
            "W",
            "mode-Webtoon",
            s.settings.mode == ReadMode::Webtoon,
            t,
            |s: &mut State| s.settings.mode = ReadMode::Webtoon,
        ));

    row()
        .w_full()
        .h_full()
        .padding(12.0)
        .gap(10.0)
        .fill(t.bg)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(8.0)
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .gap(10.0)
                        .child(bubble("‹", "reader-back", false, t, back))
                        .child(
                            text(if reading.page_count == 0 {
                                chapter_label.to_string()
                            } else {
                                format!(
                                    "{chapter_label} · {}/{}",
                                    shown_page + 1,
                                    reading.page_count
                                )
                            })
                            .font(tok::TextStyle::new(11.5, 500.0))
                            .color(t.text_secondary),
                        ),
                )
                .child(
                    el()
                        .key("reader-page")
                        .w_full()
                        .grow(1.0)
                        .min_h(0.0)
                        .clip_rounded(tok::radius::MD)
                        .child(page),
                ),
        )
        .child(col().items_center().justify_center().gap(6.0).child(rail))
}

/// A round floating control.
fn bubble<F: Fn(&mut State) + 'static>(
    label: &'static str,
    key: &'static str,
    active: bool,
    t: &tok::Theme,
    f: F,
) -> El {
    el()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .size(40.0, 40.0)
        .radius(20.0)
        .center()
        .fill(if active { tok::accent(0, true) } else { t.control_track })
        .hover(t.hover)
        .press_scale(0.94)
        .on_press(f)
        .child(
            text(label)
                .font(tok::TextStyle::new(13.0, 600.0))
                .color(if active { rune::oklch(0.99, 0.0, 0.0) } else { t.text }),
        )
}

fn divider(t: &tok::Theme) -> El {
    el().w(16.0).h(1.0).fill(t.separator)
}
// --- headless scenes ---------------------------------------------------------------------------

fn scene_collection(s: &mut State) {
    s.selected = 2;
    s.screen = Screen::Library;
}

fn scene_light(s: &mut State) {
    s.selected = 2;
    s.screen = Screen::Library;
    s.settings.appearance = Appearance::Light;
}

fn scene_recent(s: &mut State) {
    s.screen = Screen::Recent;
    s.progress = vec![Progress {
        title: "The Survival Story of the Sword King in Another World".to_string(),
        host: "demonicscans.org".to_string(),
        chapter: 0,
        label: "Chapter 308".to_string(),
        page: 4,
        page_count: 39,
        updated: 1,
    }];
}

fn scene_downloads(s: &mut State) {
    s.screen = Screen::Downloads;
    s.downloaded = cache::downloaded_chapters();
}

fn scene_settings(s: &mut State) {
    s.screen = Screen::Settings;
}

fn scene_explore_grid(s: &mut State) {
    s.screen = Screen::Explore;
    s.explore_view = ExploreView::Grid;
}

fn scene_entry(s: &mut State) {
    s.screen = Screen::Entry(1);
    let title = "The Survival Story of the Sword King in Another World";    let cover = Pixels::new();
    // A snapshot uses the cached cover when the ignored live test has fetched it.
    if let Some(bytes) = cache::load_cover("demonicscans.org", title) {
        show_cover(&cover, &bytes);
    }
    let chapter = |n: u32| scrape::Chapter {
        label: format!("Chapter {n}"),
        url: format!("https://demonicscans.org/chaptered.php?manga=1&chapter={n}"),
    };
    s.readers.insert(
        1,
        Reader {
            cover,
            state: ReadState::Ready(Box::new(scrape::Series {
                url: "https://demonicscans.org/manga/Survival-Story-of-a-Sword-King-in-a-Fantasy-World"
                    .to_string(),
                title: "Survival Story of a Sword King in a Fantasy World".to_string(),
                cover: String::new(),
                chapters: (228..=232).rev().map(chapter).collect(),
            })),
        },
    );
}

/// The entry screen with the download range picker open.
fn scene_entry_range(s: &mut State) {
    scene_entry(s);
    s.open_range(1);
}

fn scene_explore(s: &mut State) {
    s.screen = Screen::Explore;
}

fn scene_explore_search(s: &mut State) {
    s.screen = Screen::Explore;
    s.query = TextEdit::new("demonic");
}

/// The source screen with a pre-baked page, so the snapshot doesn't depend on the network.
fn scene_source(s: &mut State) {
    s.screen = Screen::Source("demonicscans.org");
    s.feeds.insert(
        "demonicscans.org".to_string(),
        Feed::Loaded(vec![
            scrape::Listing {
                title: "The Survival Story of the Sword King in Another World".to_string(),
                url: "https://demonicscans.org/manga/Survival-Story-of-a-Sword-King".to_string(),
                chapter: "Chapter 231".to_string(),
                cover: String::new(),
            },
            scrape::Listing {
                title: "Blade of the Discarded".to_string(),
                url: "https://demonicscans.org/manga/Blade-of-the-Discarded".to_string(),
                chapter: "Chapter 3".to_string(),
                cover: String::new(),
            },
            scrape::Listing {
                title: "Astral Pet Store".to_string(),
                url: "https://demonicscans.org/manga/Astral-Pet-Store".to_string(),
                chapter: "Chapter 118".to_string(),
                cover: String::new(),
            },
        ]),
    );
}

fn scene_source_unsupported(s: &mut State) {
    s.screen = Screen::Source("mangadex.org");
}

/// The reader, when a live download has put a chapter in the cache.
fn scene_reader(s: &mut State) {
    let title = "The Survival Story of the Sword King in Another World";
    if let Some(series) = cache::load_series("demonicscans.org", title) {
        if let Some(ch) = series.chapters.first() {
            if let Some(cached) = cache::load_chapter(&ch.url) {
                let cover = Pixels::new();
                if let Some(bytes) = cache::load_cover("demonicscans.org", title) {
                    show_cover(&cover, &bytes);
                }
                let mut pixels = HashMap::new();
                if let Some(meta) = cached.pages.first() {
                    let page = PagePixels::new(meta.h);
                    if let Some(bytes) = cache::read_page(&ch.url, &meta.file) {
                        if let Ok((w, h, rgba)) = scrape::rgba_from_bytes(&bytes) {
                            fill_tiles(&page, w, h, &rgba);
                        }
                    }
                    pixels.insert(0, page);
                }
                s.readers.insert(
                    1,
                    Reader {
                        cover,
                        state: ReadState::Ready(Box::new(series.clone())),
                    },
                );
                s.reading = Some(Reading {
                    entry: 1,
                    chapter: 0,
                    page: 0,
                    page_count: cached.pages.len(),
                    sizes: cached.pages.iter().map(|p| (p.w, p.h)).collect(),
                    pixels,
                    queued: HashSet::new(),
                    failed: HashSet::new(),
                    page_error: None,
                    preload: None,
                    scroll_page: std::cell::Cell::new(0),
                    scroll_y: std::cell::Cell::new(0.0),
                    requested_from: std::cell::Cell::new(usize::MAX),
                    status: ReadingStatus::Ready,
                    resume_page: 0,
                });
                s.screen = Screen::Reader;
                return;
            }
        }
    }
    scene_entry(s);
}

/// The reader in webtoon layout, whatever the saved default is.
fn scene_reader_webtoon(s: &mut State) {
    scene_reader(s);
    s.settings.mode = ReadMode::Webtoon;
}

/// The reader in manga layout: the whole page, right to left.
fn scene_reader_manga(s: &mut State) {
    scene_reader(s);
    s.settings.mode = ReadMode::Manga;
}

/// The webtoon strip before anything is decoded: placeholders with the pages' real heights.
fn scene_reader_loading(s: &mut State) {
    scene_reader(s);
    if let Some(reading) = s.reading.as_mut() {
        for pixels in reading.pixels.values_mut() {
            pixels.clear();
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let debugging = args.iter().any(|arg| arg == "--debug");
    if debugging {
        debug::enable();
        debug::install_panic_hook();
    }
    let debug_port = args
        .iter()
        .position(|arg| arg == "--debug-port")
        .and_then(|index| args.get(index + 1))
        .and_then(|port| port.parse::<u16>().ok())
        .unwrap_or(8765);
    let headless = args.iter().any(|arg| arg == "--snap" || arg == "--html");

    let app = rune::App::new(AppSpec::<State> {
        scenes: &[
            ("library", scene_collection),
            ("recent", scene_recent),
            ("downloads", scene_downloads),
            ("settings", scene_settings),
            ("explore-grid", scene_explore_grid),
            ("light", scene_light),
            ("entry", scene_entry),
            ("entry-range", scene_entry_range),
            ("explore", scene_explore),
            ("explore-search", scene_explore_search),
            ("source", scene_source),
            ("source-unsupported", scene_source_unsupported),
            ("reader", scene_reader),
            ("reader-webtoon", scene_reader_webtoon),
            ("reader-manga", scene_reader_manga),
            ("reader-loading", scene_reader_loading),
        ],
        on_key: Some(on_key),
        ..AppSpec::new("Otaku Tracker", (900.0, 720.0), || State::new(None), view)
    });
    let handle = app.handle();
    if debugging && !headless {
        debug::start_server(handle.clone(), debug_port);
    }
    app.init(move || State::new(Some(handle.clone()))).run();
}

/// Keyboard in the reader: arrows turn pages (right to left in manga mode), Escape closes it.
fn on_key(s: &mut State, ev: &KeyEvent, _tx: &mut Tx) -> bool {
    if s.screen != Screen::Reader {
        return false;
    }
    if matches!(ev.key, Key::Escape) {
        if let Some(reading) = s.reading.take() {
            s.screen = Screen::Entry(reading.entry);
        }
        return true;
    }
    // Webtoon mode is a vertical strip: arrows and page keys scroll it.
    if s.settings.mode == ReadMode::Webtoon {
        let step = match ev.key {
            Key::Down => Some(120.0),
            Key::Up => Some(-120.0),
            Key::PageDown => Some(420.0),
            Key::PageUp => Some(-420.0),
            _ => None,
        };
        if let Some(step) = step {
            if s.reading.is_some() {
                scroll_by(s, step);
                return true;
            }
        }
    }
    match ev.key {
        Key::Left => {
            s.turn_page(if s.settings.mode == ReadMode::Manga { 1 } else { -1 });
            true
        }
        Key::Right => {
            s.turn_page(if s.settings.mode == ReadMode::Manga { -1 } else { 1 });
            true
        }
        Key::Escape => {
            s.reading = None;
            s.screen = Screen::Library;
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};
    use std::sync::Mutex;

    /// Tests that write the shared cache folder take turns.
    static CACHE_LOCK: Mutex<()> = Mutex::new(());

    fn cache_guard() -> std::sync::MutexGuard<'static, ()> {
        CACHE_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn runtime() -> Runtime<State> {
        let mut rt = Runtime::new(
            State::new(None),
            view,
            (900.0, 720.0),
            Env { system_dark: true, scale: 2.0 },
        );
        rt.frame(0.0);
        rt
    }

    fn press(rt: &mut Runtime<State>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("{key} is on screen"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
    }

    #[test]
    fn every_entry_gets_a_card() {
        let mut rt = runtime();
        press(&mut rt, "tab-library");
        for i in 0..4 {
            assert!(rt.find(&format!("card-{i}")).is_some(), "card-{i} is on screen");
        }
    }

    #[test]
    fn pressing_a_card_opens_it() {
        let mut rt = runtime();
        press(&mut rt, "tab-library");
        press(&mut rt, "card-1");
        assert_eq!(rt.state.screen, Screen::Entry(1));
        assert!(rt.find("open-site").is_some(), "the entry offers a link to its site");
        assert!(rt.find("back").is_some());
        press(&mut rt, "back");
        assert_eq!(rt.state.screen, Screen::Library);
    }

    #[test]
    fn the_tabs_switch_between_collection_and_explore() {
        let mut rt = runtime();
        press(&mut rt, "tab-explore");
        assert_eq!(rt.state.screen, Screen::Explore);
        assert!(rt.find("query").is_some(), "explore has the search field");
        assert!(rt.find("card-0").is_none());

        press(&mut rt, "tab-library");
        assert_eq!(rt.state.screen, Screen::Library);
        assert!(rt.find("card-0").is_some());
    }

    #[test]
    fn pressing_a_source_opens_its_page() {
        // Filter first: DemonicScans sits far down the unfiltered list, outside the window.
        let mut state = State::new(None);
        scene_explore_search(&mut state);
        let mut rt = Runtime::new(
            state,
            view,
            (900.0, 720.0),
            Env { system_dark: true, scale: 2.0 },
        );
        rt.frame(0.0);
        assert_eq!(rt.state.screen, Screen::Explore);

        press(&mut rt, "site-kotatsu-DEMONICSCANS");
        assert_eq!(rt.state.screen, Screen::Source("demonicscans.org"));
        // Headless state has no app handle, so the scrape isn't started.
        assert!(!rt.state.feeds.contains_key("demonicscans.org"));
        assert!(rt.find("back").is_some());
    }

    #[test]
    fn a_source_without_a_scraper_says_so() {
        // Set the screen before the first frame: a direct state change doesn't dirty the view.
        let mut state = State::new(None);
        state.screen = Screen::Source("mangadex.org");
        let mut rt = Runtime::new(
            state,
            view,
            (900.0, 720.0),
            Env { system_dark: true, scale: 2.0 },
        );
        rt.frame(0.0);
        assert!(rt.find("back").is_some(), "the site page shows");
        assert!(rt.find("retry").is_none(), "and offers no retry without a scraper");
    }

    #[test]
    fn the_entry_screen_lists_chapters() {
        let mut state = State::new(None);
        scene_entry(&mut state);
        let mut rt = Runtime::new(
            state,
            view,
            (900.0, 720.0),
            Env { system_dark: true, scale: 2.0 },
        );
        rt.frame(0.0);
        assert!(rt.find("chapter-https://demonicscans.org/chaptered.php?manga=1&chapter=231").is_some());
        assert!(rt.find("refresh-chapters").is_some());
    }

    #[test]
    fn a_scraped_page_lists_its_rows() {        let mut state = State::new(None);
        scene_source(&mut state);
        let mut rt = Runtime::new(
            state,
            view,
            (900.0, 720.0),
            Env { system_dark: true, scale: 2.0 },
        );
        rt.frame(0.0);
        assert!(
            rt.find("listing-https://demonicscans.org/manga/Astral-Pet-Store").is_some(),
            "scraped rows are on screen"
        );
    }

    #[test]
    fn search_filters_the_catalog() {
        let all = sources::all();
        assert_eq!(filtered("", all).len(), all.len());
        let hits = filtered("demonic", all);
        assert!(hits.iter().any(|s| s.title == "DemonicScans"));
        assert!(filtered("no-such-site-anywhere.invalid", all).is_empty());
    }

    #[test]
    fn the_appearance_toggle_pins_a_theme() {
        let mut rt = runtime();
        press(&mut rt, "appearance");
        assert_eq!(rt.state.settings.appearance, Appearance::Dark, "one press pins dark");
    }

    /// Writes a tiny fake chapter into the cache, for tests that need one without the network.
    fn cache_fake_chapter(url: &str, count: usize) {
        cache::forget_chapter(url);
        let image = image::RgbaImage::from_pixel(40, 60, image::Rgba([20, 40, 80, 255]));
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(image)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let mut pages = Vec::new();
        for i in 0..count {
            let file = format!("{i:04}.img");
            cache::write_page(url, &file, &png);
            pages.push(cache::ChapterPage { file, w: 40, h: 60 });
        }
        cache::save_chapter(&cache::CachedChapter {
            url: url.to_string(),
            label: "Chapter 232".to_string(),
            series: "Test".to_string(),
            pages,
            sources: Vec::new(),
            fetched: cache::now_ms(),
            downloaded: true,
        });
    }

    #[test]
    fn the_five_tabs_navigate() {
        let mut rt = runtime();
        for (key, screen) in [
            ("tab-library", Screen::Library),
            ("tab-explore", Screen::Explore),
            ("tab-downloads", Screen::Downloads),
            ("tab-settings", Screen::Settings),
            ("tab-recent", Screen::Recent),
        ] {
            press(&mut rt, key);
            assert_eq!(rt.state.screen, screen, "{key}");
        }
    }

    #[test]
    fn the_tabs_are_a_vertical_icon_rail() {
        let rt = runtime();
        let recent = rt.find("tab-recent").expect("Recent is on the rail");
        let settings = rt.find("tab-settings").expect("Settings is on the rail");
        assert!(
            settings.1 > recent.1 + 100.0,
            "the tabs run down the side: {recent:?} -> {settings:?}"
        );
        assert!(
            (settings.0 - recent.0).abs() < 1.0,
            "and share a column: {recent:?} vs {settings:?}"
        );
    }

    #[test]
    fn the_settings_screen_lists_its_defaults() {
        let mut rt = runtime();
        press(&mut rt, "tab-settings");
        for key in [
            "set-appearance-auto",
            "set-appearance-dark",
            "set-mode-manga",
            "set-mode-webtoon",
            "set-download-1",
            "set-download-all",
        ] {
            assert!(rt.find(key).is_some(), "{key} is on the settings screen");
        }
    }

    #[test]
    fn the_downloads_screen_lists_what_is_stored() {
        let _guard = cache_guard();
        let url = "https://demonicscans.org/chaptered.php?manga=9&chapter=1";
        cache_fake_chapter(url, 2);
        let mut state = State::new(None);
        state.downloaded = cache::downloaded_chapters();
        state.screen = Screen::Downloads;
        let mut rt = Runtime::new(state, view, (900.0, 720.0), Env { system_dark: true, scale: 2.0 });
        rt.frame(0.0);
        assert!(rt.find(&format!("download-{url}")).is_some());
        assert!(rt.find(&format!("delete-{url}")).is_some());
        cache::forget_chapter(url);
    }

    fn fake_series() -> scrape::Series {
        scrape::Series {
            url: "https://demonicscans.org/manga/x".into(),
            title: "X".into(),
            cover: String::new(),
            // The site lists newest first.
            chapters: (228..=232)
                .rev()
                .map(|n| scrape::Chapter {
                    label: format!("Chapter {n}"),
                    url: format!("https://demonicscans.org/chaptered.php?manga=1&chapter={n}"),
                })
                .collect(),
        }
    }

    #[test]
    fn chapter_numbers_come_out_of_labels() {
        assert_eq!(chapter_number("Chapter 137"), Some(137.0));
        assert_eq!(chapter_number("Chapter 0"), Some(0.0));
        assert_eq!(chapter_number("Ch. 1094.5"), Some(1094.5));
        assert_eq!(chapter_number("Episode 12"), Some(12.0));
        assert_eq!(chapter_number("Special"), None);
        assert_eq!(number_label(137.0), "137");
        assert_eq!(number_label(137.5), "137.5");
    }

    #[test]
    fn the_read_watermark_marks_every_chapter_below_it() {
        let mut state = State::new(None);
        scene_entry(&mut state);
        // scene_entry's series runs 232, 231, 230, 229, 228.
        state.read_marks.push(ReadMark {
            title: state.entries[1].title.to_string(),
            host: state.entries[1].source.host.to_string(),
            through: 230.0,
            chapter: 2,
        });
        assert!(!state.is_read(1, 0), "232 is above the watermark");
        assert!(!state.is_read(1, 1), "231 is above the watermark");
        assert!(state.is_read(1, 2), "230 set the watermark");
        assert!(state.is_read(1, 3), "229 is below it");
        assert!(state.is_read(1, 4), "228 is below it");
    }

    #[test]
    fn downloads_start_after_the_read_watermark() {
        let series = fake_series();
        let labels = |chapters: Vec<&scrape::Chapter>| -> Vec<String> {
            chapters.iter().map(|c| c.label.clone()).collect()
        };
        assert_eq!(
            labels(unread_chapters(&series, None)),
            ["Chapter 228", "Chapter 229", "Chapter 230", "Chapter 231", "Chapter 232"],
            "a new series is read from its first chapter"
        );
        assert_eq!(
            labels(unread_chapters(&series, Some(230.0))),
            ["Chapter 231", "Chapter 232"],
            "the watermark skips what is already read"
        );
        assert!(unread_chapters(&series, Some(232.0)).is_empty(), "everything is read");
    }

    #[test]
    fn the_range_picker_starts_at_the_next_unread_chapter() {
        let mut state = State::new(None);
        scene_entry(&mut state);
        state.open_range(1);
        let range = state.range.as_ref().expect("the picker opens");
        assert_eq!(range.from.text, "228");
        assert_eq!(range.to.text, "232", "five unread chapters fit the default");

        state.read_marks.push(ReadMark {
            title: state.entries[1].title.to_string(),
            host: state.entries[1].source.host.to_string(),
            through: 230.0,
            chapter: 2,
        });
        state.open_range(1);
        let range = state.range.as_ref().expect("the picker reopens");
        assert_eq!(range.from.text, "231", "after the watermark");
        assert_eq!(range.to.text, "232");
    }

    #[test]
    fn a_typed_range_picks_every_chapter_between_its_numbers() {
        let series = fake_series();
        let picked: Vec<&str> = chapters_in_range(&series, 229.0, 231.0)
            .iter()
            .map(|c| c.label.as_str())
            .collect();
        assert_eq!(picked, ["Chapter 231", "Chapter 230", "Chapter 229"]);
        assert_eq!(chapters_in_range(&series, 230.0, 230.0).len(), 1);
        assert!(chapters_in_range(&series, 300.0, 400.0).is_empty());
        assert_eq!(parse_number(" Chapter 230 "), Some(230.0));
        assert_eq!(parse_number("230.5"), Some(230.5));
        assert_eq!(parse_number("soon"), None);
    }

    #[test]
    fn the_entry_offers_a_download_range_panel() {        let mut state = State::new(None);
        scene_entry(&mut state);
        let mut rt = Runtime::new(
            state,
            view,
            (900.0, 720.0),
            Env { system_dark: true, scale: 2.0 },
        );
        rt.frame(0.0);
        press(&mut rt, "download-range-open");
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }
        for key in [
            "range-from",
            "range-to",
            "range-next-5",
            "range-next-10",
            "range-unread",
            "range-all",
            "range-download",
            "range-cancel",
        ] {
            assert!(rt.find(key).is_some(), "{key} is in the range panel");
        }

        // The preset fills the two fields.
        press(&mut rt, "range-all");
        let range = rt.state.range.as_ref().expect("the picker is open");
        assert_eq!(range.from.text, "228");
        assert_eq!(range.to.text, "232");

        // Downloading the range closes the panel (headless: the batch itself cannot run).
        press(&mut rt, "range-download");
        assert!(rt.state.range.is_none());
        assert!(rt.find("range-from").is_none());
    }

    #[test]
    fn the_favicon_cache_decodes_a_site_icon_from_disk() {
        let _guard = cache_guard();
        let host = "favicon-test.invalid";
        cache::forget_favicon(host);
        let image = image::RgbaImage::from_pixel(16, 16, image::Rgba([200, 40, 80, 255]));
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(image)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        cache::save_favicon(host, &png);
        let store = FaviconCache::new(None);
        let pixels = store.icon(host).expect("the icon loads from disk");
        assert_eq!(pixels.size(), (16, 16));
        cache::forget_favicon(host);
    }

    #[test]
    fn a_tall_page_is_cut_into_gpu_safe_tiles() {
        let (w, h) = (2u32, 10_000u32);
        let pixels = PagePixels::new(h);
        assert_eq!(pixels.tiles.len(), 3, "4096 + 4096 + 1808");
        let rgba = vec![7u8; w as usize * h as usize * 4];
        fill_tiles(&pixels, w, h, &rgba);
        assert_eq!(pixels.tiles[0].size(), (w, 4096));
        assert_eq!(pixels.tiles[1].size(), (w, 4096));
        assert_eq!(pixels.tiles[2].size(), (w, 1808));
        assert!(pixels.ready());

        let mut unknown = PagePixels::unknown();
        assert_eq!(unknown.tiles.len(), SPARE_TILES);
        unknown.set_needed(26_708);
        fill_tiles(&unknown, w, 26_708, &vec![0u8; w as usize * 26_708 * 4]);
        assert_eq!(unknown.tiles[0].size(), (w, 4096));
        assert!(unknown.ready(), "the used tiles are all filled");
    }

    #[test]
    fn the_scroll_anchor_holds_still_when_a_page_grows() {
        // 420 points into a placeholder page: 540 of its 720-wide pixels.
        let (page, native) = page_at_offset_ex(&[(720, 1200)], 420.0, 560.0);
        assert_eq!(page, 0);
        assert!((native - 540.0).abs() < 0.01);
        // The page's real height arrives; the same image row stays under the top edge.
        let offset = offset_for(&[(720, 26_708)], 0, native, 560.0);
        assert!((offset - 420.0).abs() < 0.01, "offset {offset}");
    }

    #[test]
    fn chapter_turns_follow_reading_order() {
        let _guard = cache_guard();
        let mut state = State::new(None);
        scene_entry(&mut state);
        state.open_chapter(1, 2); // Chapter 230
        assert_eq!(state.reading.as_ref().unwrap().chapter, 2);
        state.turn_chapter(1); // next in the story is 231, at index 1
        assert_eq!(state.reading.as_ref().unwrap().chapter, 1);
        state.turn_chapter(-1); // and back to 230
        assert_eq!(state.reading.as_ref().unwrap().chapter, 2);
        state.open_chapter(1, 0); // Chapter 232 is the last in reading order
        state.turn_chapter(1);
        assert_eq!(
            state.reading.as_ref().unwrap().chapter,
            0,
            "nothing after the latest chapter"
        );
    }

    #[test]
    fn debug_state_reports_the_open_chapter() {        let _guard = cache_guard();
        let url = "https://demonicscans.org/chaptered.php?manga=1&chapter=229";
        cache_fake_chapter(url, 12);
        let mut state = State::new(None);
        scene_entry(&mut state);
        state.open_chapter(1, 3);
        let json = debug::state_json(&state);
        assert_eq!(json["screen"], "reader");
        assert_eq!(json["chapter"]["index"], 3);
        assert_eq!(json["chapter"]["label"], "Chapter 229");
        assert_eq!(json["reading"]["page_count"], 12);
        assert_eq!(json["reading"]["pages"].as_array().unwrap().len(), 12);
        cache::forget_chapter(url);
    }

    #[test]
    fn refreshing_a_chapter_drops_its_cache_and_reads_again() {
        let _guard = cache_guard();
        let url = "https://demonicscans.org/chaptered.php?manga=1&chapter=229";
        cache_fake_chapter(url, 3);
        let mut state = State::new(None);
        scene_entry(&mut state);
        state.open_chapter(1, 3);
        assert!(cache::load_manifest(url).is_some(), "the chapter is cached");
        state.refresh_chapter();
        assert!(cache::load_manifest(url).is_none(), "the cache was dropped");
        assert!(
            matches!(
                state.reading.as_ref().map(|r| &r.status),
                Some(ReadingStatus::Loading)
            ),
            "and the chapter is fetched again"
        );
        cache::forget_chapter(url);
    }

    #[test]
    fn download_range_between_counts_only_the_chapters_inside_it() {
        let mut state = State::new(None);
        scene_entry(&mut state);
        assert_eq!(state.download_range_between(1, 229.0, 231.0), 3);
        assert_eq!(state.download_range_between(1, 231.0, 229.0), 3, "either order");
        assert_eq!(state.download_range_between(1, 300.0, 400.0), 0);
    }

    #[test]
    #[ignore]
    fn fetches_a_real_site_favicon() {
        let _guard = cache_guard();
        let host = "demonicscans.org";
        let bytes = fetch_favicon(host).expect("the site has an icon");
        assert!(cache::load_favicon(host).is_some(), "saved for next time");
        let (w, h, _) = scrape::rgba_from_bytes(&bytes).expect("decodes");
        assert!(w >= 16 && h >= 16, "got {w}x{h}");
    }

    #[test]
    fn opening_an_uncached_chapter_streams_instead_of_refusing() {
        let _guard = cache_guard();
        let url = "https://demonicscans.org/chaptered.php?manga=1&chapter=229";
        cache::forget_chapter(url);
        let mut state = State::new(None);
        scene_entry(&mut state);
        state.open_chapter(1, 3);
        assert_eq!(state.screen, Screen::Reader, "the reader opens without a download");
        let reading = state.reading.as_ref().expect("a reading session");
        assert_eq!(reading.chapter, 3);
        assert_eq!(reading.page_count, 0, "the page list is on its way");
        assert!(matches!(reading.status, ReadingStatus::Loading));
    }

    #[test]
    fn a_stale_chapter_is_fetched_again() {
        let _guard = cache_guard();
        let url = "https://demonicscans.org/chaptered.php?manga=1&chapter=229";
        cache_fake_chapter(url, 4);
        let mut manifest = cache::load_manifest(url).expect("a manifest");
        manifest.downloaded = false;
        manifest.fetched = cache::now_ms() - cache::READ_CACHE_TTL.as_millis() as u64 - 1;
        cache::save_chapter(&manifest);

        let mut state = State::new(None);
        scene_entry(&mut state);
        state.open_chapter(1, 3);
        assert!(
            matches!(state.reading.as_ref().unwrap().status, ReadingStatus::Loading),
            "a week-old chapter is not shown from the cache"
        );
        assert!(cache::load_manifest(url).is_none(), "the stale copy is dropped");
        cache::forget_chapter(url);
    }

    #[test]
    fn a_part_read_chapter_resumes_its_page_list() {
        let _guard = cache_guard();
        let url = "https://demonicscans.org/chaptered.php?manga=1&chapter=229";
        cache_fake_chapter(url, 3);
        let mut manifest = cache::load_manifest(url).expect("a manifest");
        manifest.downloaded = false;
        manifest.fetched = cache::now_ms();
        manifest.sources = (0..3)
            .map(|i| format!("http://127.0.0.1:9/{i}.jpg"))
            .collect();
        cache::save_chapter(&manifest);
        std::fs::remove_file(cache::page_path(url, "0002.img")).unwrap();

        let mut state = State::new(None);
        scene_entry(&mut state);
        state.open_chapter(1, 3);
        let reading = state.reading.as_ref().expect("a reading session");
        assert_eq!(reading.page_count, 3, "the manifest supplies the page list");
        assert!(matches!(reading.status, ReadingStatus::Ready));
        assert!(reading.preload.is_none(), "headless reads do not fetch");
        cache::forget_chapter(url);
    }

    #[test]
    fn probe_plain_wheel() {
        fn v(_: &(), _: &mut Cx<()>) -> El {
            col().w_full().h_full().scroll(ScrollSpec { stick_bottom: false }).child(
                col().w_full().gap(4.0).children(
                    (0..50).map(|i| el().key(format!("row-{i}")).h(40.0).w_full().fill(Color::BLACK)),
                ),
            )
        }
        let mut rt = Runtime::new((), v, (400.0, 400.0), Env::new(true, 1.0));
        rt.frame(0.0);
        let before = rt.presented("row-0").unwrap().0[1];
        rt.pointer_move(200.0, 200.0);
        rt.frame(1.0 / 60.0);
        rt.wheel(200.0, 200.0, 300.0);
        for _ in 0..5 { rt.frame(1.0 / 60.0); }
        let after = rt.presented("row-0").unwrap().0[1];
        eprintln!("row-0 y: {before} -> {after}");
    }

    #[test]
    fn reading_hides_the_app_chrome_and_zooms() {
        let _guard = cache_guard();
        let url = "https://demonicscans.org/chaptered.php?manga=1&chapter=229";
        cache_fake_chapter(url, 20);
        let mut state = State::new(None);
        scene_entry(&mut state);
        state.open_chapter(1, 3);
        let mut rt = Runtime::new(state, view, (900.0, 720.0), Env { system_dark: true, scale: 2.0 });
        rt.frame(0.0);

        // While reading there is no app chrome, only the back bubble and the rail.
        assert!(rt.find("reader-back").is_some(), "a way back is always there");
        assert!(rt.find("tab-library").is_none(), "the tabs are hidden");
        assert!(rt.find("to-settings").is_none(), "the settings chip is hidden");
        let before = rt.presented("wt-page-0").expect("the page is drawn").0[2];

        press(&mut rt, "zoom-in");
        rt.frame(1.0 / 60.0);
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.zoom, ZoomMode::Factor(1.25));
        let after = rt.presented("wt-page-0").expect("the page is drawn").0[2];
        assert!(after > before, "zoom widens the page: {before} -> {after}");

        press(&mut rt, "zoom-original");
        rt.frame(1.0 / 60.0);
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.zoom, ZoomMode::Original);
        cache::forget_chapter(url);
    }

    #[test]
    fn the_scroll_buttons_move_the_strip() {
        let _guard = cache_guard();
        let url = "https://demonicscans.org/chaptered.php?manga=1&chapter=229";
        cache_fake_chapter(url, 20);
        let mut state = State::new(None);
        scene_entry(&mut state);
        state.open_chapter(1, 3);
        let mut rt = Runtime::new(state, view, (900.0, 720.0), Env { system_dark: true, scale: 2.0 });
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.scroll_frac.get(), 0.0);
        assert!(rt.state.scroll_max.get() > 0.0, "bounds known: {}", rt.state.scroll_max.get());

        let first = rt.presented("wt-page-0").expect("page 0 is drawn").0[1];

        // One press scrolls 420 pt; the fake pages are 840 pt tall, so the second crosses into
        // the next page.
        press(&mut rt, "scroll-down");
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.state.scroll_frac.get() > 0.0);
        press(&mut rt, "scroll-down");
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }

        let moved = rt.presented("wt-page-0").expect("page 0 is drawn").0[1];
        assert!(moved < first - 400.0, "the strip moved up: {first} -> {moved}");
        assert_eq!(rt.state.reading.as_ref().unwrap().scroll_page.get(), 1);
        assert!(rt.state.scroll_frac.get() > 0.0);
        cache::forget_chapter(url);
    }

    #[test]
    fn scrolling_down_moves_the_content_up() {
        let mut state = State::new(None);
        state.scroll_max.set(1000.0);
        scroll_by(&mut state, 500.0);
        assert!((state.scroll_frac.get() - 0.5).abs() < 0.001, "a downward step moves half way");
        scroll_by(&mut state, -200.0);
        assert!((state.scroll_frac.get() - 0.3).abs() < 0.001);
        scroll_by(&mut state, 5_000.0);
        assert_eq!(state.scroll_frac.get(), 1.0, "stops at the end");
    }

    #[test]
    fn the_scroll_position_maps_to_a_page() {
        let sizes = [(800u32, 1000u32); 3]; // 560 * 1000 / 800 = 700 pt per page
        assert_eq!(page_at_offset(&sizes, 0.0, 560.0), 0);
        assert_eq!(page_at_offset(&sizes, 699.0, 560.0), 0);
        assert_eq!(page_at_offset(&sizes, 700.0, 560.0), 1);
        assert_eq!(page_at_offset(&sizes, 1500.0, 560.0), 2);
        assert_eq!(page_at_offset(&sizes, 99_999.0, 560.0), 2, "past the end stays on the last page");
    }

    #[test]
    fn the_viewport_page_survives_decoding_around_it() {
        let _guard = cache_guard();
        let url = "https://demonicscans.org/chaptered.php?manga=1&chapter=232";
        cache_fake_chapter(url, 30);
        let mut state = State::new(None);
        scene_entry(&mut state);
        state.open_chapter(1, 0);
        // Scrolled to page 20, everything decoded.
        if let Some(reading) = state.reading.as_mut() {
            reading.scroll_page.set(20);
            for pixels in reading.pixels.values() {
                for tile in &pixels.tiles {
                    tile.set(1, 1, vec![10, 20, 30, 255]);
                }
            }
        }
        for page in 0..30 {
            state.page_ready(page);
        }
        let reading = state.reading.as_ref().expect("reading");
        for i in 5..30 {
            assert!(
                reading.pixels[&i].ready(),
                "page {i} is at or below the viewport and must stay decoded"
            );
        }
        assert!(!reading.pixels[&0].ready(), "pages far above are released");
        cache::forget_chapter(url);
    }

    #[test]
    fn a_rendered_strip_requests_its_first_pages() {
        let _guard = cache_guard();
        let url = "https://demonicscans.org/chaptered.php?manga=1&chapter=229";
        cache_fake_chapter(url, 20);
        let mut state = State::new(None);
        scene_entry(&mut state);
        state.open_chapter(1, 3);
        let mut rt = Runtime::new(state, view, (900.0, 720.0), Env { system_dark: true, scale: 2.0 });
        rt.frame(0.0);
        let reading = rt.state.reading.as_ref().expect("reading");
        assert_eq!(reading.scroll_page.get(), 0, "opens at the top of the strip");
        assert!(
            reading.queued.iter().filter(|p| **p <= 8).count() >= 8,
            "the first screenful is queued: {:?}",
            reading.queued
        );
        cache::forget_chapter(url);
    }
    /// End to end against the live site: search → series page → chapters → cover, then cache.
    #[test]
    #[ignore]
    fn reads_the_sword_king_from_the_site() {        let title = "The Survival Story of the Sword King in Another World";
        let cover = Pixels::new();
        let series = read_series("demonicscans.org", title, &cover).expect("reads the series");
        assert!(series.chapters.len() > 50, "got {} chapters", series.chapters.len());
        assert!(series.chapters[0].url.contains("chaptered.php"));
        assert!(cover.size().0 > 100, "the cover decodes: {:?}", cover.size());

        // Second read comes from the local cache, not the network.
        let again = read_series("demonicscans.org", title, &Pixels::new()).expect("reads the cache");
        assert_eq!(again.chapters, series.chapters);
    }

    /// Live: downloads the newest chapter through the same path the app uses, then reads it back.
    #[test]
    #[ignore]
    fn downloads_a_chapter_locally() {
        let _guard = cache_guard();
        let title = "The Survival Story of the Sword King in Another World";
        let series = read_series("demonicscans.org", title, &Pixels::new()).expect("series reads");
        let chapter = series.chapters[0].clone();

        cache::forget_chapter(&chapter.url);
        let started = std::time::Instant::now();
        let pages = download_chapter("demonicscans.org", &series.title, &chapter, &|_| {}).expect("downloads");
        eprintln!(
            "downloaded {} pages in {:.1} s",
            pages.len(),
            started.elapsed().as_secs_f64()
        );
        assert!(pages.len() > 20, "got {} pages", pages.len());
        assert!(pages.iter().all(|p| p.w > 100 && p.h > 100));

        let cached = cache::load_chapter(&chapter.url).expect("the chapter is on disk");
        assert_eq!(cached.pages.len(), pages.len());
        let bytes = cache::read_page(&chapter.url, &cached.pages[0].file).expect("page on disk");
        let (w, h, rgba) = scrape::rgba_from_bytes(&bytes).expect("page decodes");
        assert_eq!(rgba.len(), (w * h * 4) as usize);
    }

    /// Live-ish: every page already in the cache must decode, or the reader loops on it.
    #[test]
    #[ignore]
    fn every_cached_page_decodes() {
        let chapters = cache::downloaded_chapters();
        assert!(!chapters.is_empty(), "download something first");
        for chapter in chapters {
            for page in &chapter.pages {
                let bytes = cache::read_page(&chapter.url, &page.file)
                    .unwrap_or_else(|| panic!("{} missing on disk", page.file));
                let decoded = scrape::rgba_from_bytes(&bytes);
                assert!(
                    decoded.is_ok(),
                    "{} {} ({} KB) failed: {:?}",
                    chapter.label,
                    page.file,
                    bytes.len() / 1024,
                    decoded.err()
                );
            }
        }
    }

    /// Live measurement of what one real page costs to decode and draw.
    #[test]
    #[ignore]
    fn measure_page_decode() {
        let title = "The Survival Story of the Sword King in Another World";
        let series = read_series("demonicscans.org", title, &Pixels::new()).expect("series reads");
        let chapter = &series.chapters[0];
        let cached = cache::load_chapter(&chapter.url).expect("chapter cached");
        for (i, page) in cached.pages.iter().take(5).enumerate() {
            let bytes = cache::read_page(&chapter.url, &page.file).expect("page");
            let start = std::time::Instant::now();
            let (w, h, rgba) = scrape::rgba_from_bytes(&bytes).expect("decode");
            let ms = start.elapsed().as_secs_f64() * 1000.0;
            eprintln!(
                "page {i}: {} KB, {w}x{h}, decode {ms:.1} ms, rgba {} MB",
                bytes.len() / 1024,
                rgba.len() / (1024 * 1024)
            );
        }
    }

    /// The reader lays out a downloaded chapter without touching the network.
    #[test]
    fn the_reader_shows_a_downloaded_chapter() {
        let _guard = cache_guard();
        let url = "https://demonicscans.org/chaptered.php?manga=1&chapter=232";
        cache::forget_chapter(url);

        let image = image::RgbaImage::from_pixel(40, 60, image::Rgba([20, 40, 80, 255]));
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(image)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let mut pages = Vec::new();
        for i in 0..12 {
            let file = format!("{i:04}.img");
            cache::write_page(url, &file, &png);
            pages.push(cache::ChapterPage { file, w: 40, h: 60 });
        }
        cache::save_chapter(&cache::CachedChapter {
            url: url.to_string(),
            label: "Chapter 232".to_string(),
            series: "Test".to_string(),
            pages,
            sources: Vec::new(),
            fetched: cache::now_ms(),
            downloaded: true,
        });

        let mut state = State::new(None);
        scene_entry(&mut state);
        state.open_chapter(1, 0);
        assert_eq!(state.screen, Screen::Reader);

        let mut rt = Runtime::new(
            state,
            view,
            (900.0, 720.0),
            Env { system_dark: true, scale: 2.0 },
        );
        rt.frame(0.0);
        assert!(rt.find("reader-back").is_some());
        assert!(rt.find("chapter-prev").is_some());
        assert!(rt.find("page-next").is_none(), "webtoon scrolls instead of paging");
        assert!(rt.find("wt-page-0").is_some());
        assert!(rt.find("wt-page-11").is_some(), "every page gets a box to scroll through");

        let reading = rt.state.reading.as_ref().expect("reading");
        assert_eq!(reading.page_count, 12);
        assert_eq!(reading.pixels.len(), 12, "one Pixels per page, filled on demand");
        assert_eq!(reading.queued.len(), 9, "pages 0..=8 are queued");

        // Layout options: manga, comic, webtoon — and the picker remembers the choice.
        assert_eq!(rt.state.settings.mode, ReadMode::Webtoon);
        for (chip, mode) in [
            ("mode-Manga", ReadMode::Manga),
            ("mode-Comic", ReadMode::Comic),
            ("mode-Webtoon", ReadMode::Webtoon),
        ] {
            press(&mut rt, chip);
            assert_eq!(rt.state.settings.mode, mode, "{chip} selects {mode:?}");
            assert_eq!(
                rt.find("page-next").is_some(),
                mode != ReadMode::Webtoon,
                "{mode:?} pages or scrolls"
            );
        }

        // Turning a page slides the queue window.
        rt.state.turn_page(4);
        let reading = rt.state.reading.as_ref().expect("still reading");
        assert_eq!(reading.page, 4);
        assert!(reading.queued.contains(&10), "pages ahead are queued");
        cache::forget_chapter(url);
    }
}