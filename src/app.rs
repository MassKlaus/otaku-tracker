//! The app's state: what is on screen, what is known, and how work off the window's thread
//! reports back.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use rune::{AppHandle, TextEdit, Tx};

use crate::anilist::{self, Medium, Title};
use crate::anime::{Anime, Watching};
use crate::bridge::{Bridge, Plugins, Trouble};
use crate::browse::{Alternatives, Feed, Search};
use crate::cache::{self, CacheSnapshot};
use crate::download::{DownloadManager, Order, QueueSnapshot, SavedQueue};
use crate::images::Images;
use crate::library::{Customizing, Picker, Selection};
use crate::model::{Manga, SourceInfo};
use crate::music::{self, Music};
use crate::backup::Saved;
use crate::categories::Naming;
use crate::genres::Tagging;
use crate::auto_scroll::Auto;
use crate::marks::Noting;
use crate::reader::Reading;
use crate::settings::{Side, Settings};
use crate::stats::Log;
use crate::store::{self, Record, Shelf, Store};
use crate::suggest::Suggestions;
use crate::{audio, debug, migrate};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Screen {
    Home,
    Library,
    Browse,
    Anime,
    History,
    /// The bookmarks, which belong to the history as the statistics do.
    Marks,
    Stats,
    Downloads,
    Music,
    Settings,
    /// Every source there is, to pin and search in.
    Sources,
    /// One source's own series.
    Source(String),
    Series(i64),
    /// The same series elsewhere, and others like it.
    Alternatives(i64),
    /// An anime, by its AniList id.
    Title(i64),
    Reader,
    /// Built-in anime video player.
    Watch,
}

/// The process that reads the sources.
#[derive(Clone, Debug, PartialEq)]
pub enum Engine {
    Starting,
    Ready,
    Failed(Trouble),
}

/// A line at the bottom of the window that goes away by itself.
#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    pub id: u64,
    pub text: String,
}

/// Something that can't be undone, waiting for a yes.
#[derive(Clone, Debug, PartialEq)]
pub struct Confirm {
    pub title: String,
    pub body: String,
    pub yes: &'static str,
    pub act: Act,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    DeleteDownloads(Vec<String>),
    /// Episodes of an anime.
    DeleteEpisodes(i64, Vec<(String, crate::miruro::AudioMode)>),
    ClearHistory,
    InstallPlugin,
    RemovePlugin(String),
    DeletePlaylist(u64),
    DeleteCategory(u64),
    /// A series and its bookmark.
    RemoveMark(i64, u64),
    Restore,
}

pub struct State {
    pub handle: Option<AppHandle<State>>,
    pub bridge: Bridge,
    pub store: Store,
    pub settings: Settings,
    pub images: Arc<Images>,

    pub screen: Screen,
    /// The screens behind this one, for going back.
    pub trail: Vec<Screen>,
    pub note: Option<Note>,
    /// The key of the small menu that is open.
    pub menu: Option<&'static str>,
    pub confirm: Option<Confirm>,

    pub engine: Engine,
    pub sources: Vec<SourceInfo>,
    /// How each source did when it was last asked: empty when well, else the kind of trouble.
    pub health: HashMap<String, String>,
    pub plugins: Option<Plugins>,
    /// What is being done to the plugins, if anything.
    pub plugin_work: Option<&'static str>,
    pub plugin_from: TextEdit,
    pub source_filter: TextEdit,

    /// Every series seen in this run, and every one remembered from before.
    pub records: HashMap<i64, Record>,
    pub loading: HashSet<i64>,
    pub troubles: HashMap<i64, Trouble>,
    pub shelf: Option<Shelf>,
    /// Whether the library is showing series marked `hide_from_library`.
    pub show_hidden: bool,
    pub library_query: TextEdit,
    pub history_query: TextEdit,
    /// Checking for new chapters: how many series are done, and how many there are.
    pub checking: Option<(usize, usize)>,
    /// How many of the series from a phone have been read from their sites.
    pub bringing: Option<(usize, usize)>,
    pub picker: Option<Picker>,
    pub customizing: Option<Customizing>,
    pub naming: Option<Naming>,
    pub tagging: Option<Tagging>,
    pub noting: Option<Noting>,
    /// A backup that was read, waiting for a yes to take its place.
    pub restoring: Option<Saved>,
    /// The file name of the newest backup.
    pub last_backup: Option<String>,
    pub selection: Option<Selection>,

    pub query: TextEdit,
    pub search: Option<Search>,
    /// Search all sources rather than the pinned ones.
    pub everywhere: bool,
    pub feed: Option<Feed>,
    pub alternatives: Option<Alternatives>,

    pub downloads: DownloadManager,
    pub queue: QueueSnapshot,
    pub cache: CacheSnapshot,
    scanning: bool,
    scan_again: bool,

    /// Series whose downloaded chapters are listed on the downloads screen.
    pub unfolded: HashSet<i64>,
    /// Titles from AniList that a source is being looked for, to add them to the library.
    pub adding: Vec<crate::browse::Adding>,
    /// What people read right now, for the home screen.
    pub popular: Vec<Title>,
    pub suggestions: Suggestions,
    pub suggesting: bool,

    pub reading: Option<Reading>,
    pub auto: Option<Auto>,
    /// What was read on which day.
    pub log: Log,
    /// When the reader last moved through a chapter, or 0.
    pub active_at: u64,
    /// The bars around the page being read.
    pub reader_bars: bool,
    /// The list of layouts is open in the reader.
    pub layouts: bool,
    pub strip_width: Cell<f32>,
    pub strip_max: Cell<f32>,
    pub strip_height: Cell<f32>,

    pub anime: Anime,
    pub watching: Option<Watching>,
    pub watch_bars: bool,
    pub music: Music,
    pub update_checking: bool,
    pub update_status: Option<String>,
    pub update_ready: Option<crate::updater::ReadyUpdate>,
    next_id: u64,
}

impl State {
    /// A state with nothing behind it: no disk, no network, no threads.
    pub fn empty() -> Self {
        Self::build(None, Settings::default(), Vec::new(), SavedQueue::default(), Anime::default())
    }

    /// The real one, with everything remembered from before.
    pub fn open(handle: AppHandle<State>) -> Self {
        crate::updater::apply_pending_on_boot();
        let first_run = !store::data_dir().join("library").exists();
        let settings = store::load("settings.json").or_else(migrate::old_settings).unwrap_or_default();
        let records = if first_run { migrate::old_library() } else { store::load_records() };
        let queue = store::load("queue.json").unwrap_or_default();
        let mut anime = store::load("anime.json").map(Anime::with_list).unwrap_or_default();
        anime.places = store::load("episodes.json").unwrap_or_default();
        let mut s = Self::build(Some(handle), settings, records, queue, anime);
        if first_run {
            let _ = std::fs::create_dir_all(store::data_dir().join("library"));
            s.records.values().for_each(|r| s.store.save_record(r));
            s.save_settings();
        }
        s.sources = store::load("sources.json").unwrap_or_default();
        s.health = store::load("health.json").unwrap_or_default();
        s.log = store::load("log.json").unwrap_or_default();
        s.suggestions = store::load("suggestions.json").unwrap_or_default();
        s.measure_songs();
        s.back_up_if_due();
        s.start_engine();
        s.rescan_cache();
        if s.settings.home == Side::Anime {
            s.load_trending();
        }
        if s.settings.auto_update {
            s.check_for_app_update(false);
        }
        s.task(
            |_| anilist::trending(Medium::Manga),
            |s, answer| s.popular = answer.unwrap_or_default(),
        );
        let days = s.settings.read_cache_days;
        s.task(
            move |_| {
                cache::prune_expired(days);
                cache::prune_covers(60);
            },
            |_, ()| {},
        );
        s
    }

    fn build(
        handle: Option<AppHandle<State>>,
        settings: Settings,
        records: Vec<Record>,
        queue: SavedQueue,
        anime: Anime,
    ) -> Self {
        let tell = handle.clone().map(|handle| -> Arc<dyn Fn(audio::Event) + Send + Sync> {
            Arc::new(move |event| handle.update(move |s: &mut State, _: &mut Tx| s.music_event(event)))
        });
        let saved = if handle.is_some() { store::load("music.json").unwrap_or_default() } else { music::Saved::default() };
        let music = Music::new(saved, tell);
        let bridge = Bridge::new(store::data_dir().join("bridge"), handle.is_some());
        let downloads =
            DownloadManager::new(handle.clone(), bridge.clone(), settings.download_config(), queue);
        State {
            images: Images::new(handle.clone(), bridge.clone()),
            store: Store::new(handle.is_some()),
            queue: downloads.snapshot(),
            downloads,
            bridge,
            handle,
            settings,
            screen: Screen::Home,
            trail: Vec::new(),
            note: None,
            menu: None,
            confirm: None,
            engine: Engine::Starting,
            sources: Vec::new(),
            health: HashMap::new(),
            plugins: None,
            plugin_work: None,
            plugin_from: TextEdit::new(""),
            source_filter: TextEdit::new(""),
            records: records.into_iter().map(|r| (r.manga.id, r)).collect(),
            loading: HashSet::new(),
            troubles: HashMap::new(),
            shelf: None,
            show_hidden: false,
            library_query: TextEdit::new(""),
            history_query: TextEdit::new(""),
            checking: None,
            bringing: None,
            picker: None,
            customizing: None,
            naming: None,
            tagging: None,
            noting: None,
            restoring: None,
            last_backup: None,
            selection: None,
            query: TextEdit::new(""),
            search: None,
            everywhere: false,
            feed: None,
            alternatives: None,
            cache: CacheSnapshot::default(),
            scanning: false,
            scan_again: false,
            unfolded: HashSet::new(),
            adding: Vec::new(),
            popular: Vec::new(),
            suggestions: Suggestions::default(),
            suggesting: false,
            reading: None,
            auto: None,
            log: Log::default(),
            active_at: 0,
            reader_bars: true,
            layouts: false,
            strip_width: Cell::new(700.0),
            strip_max: Cell::new(0.0),
            strip_height: Cell::new(700.0),
            anime,
            watching: None,
            watch_bars: true,
            music,
            update_checking: false,
            update_status: None,
            update_ready: None,
            next_id: 0,
        }
    }

    /// A number no other request, search or note of this run has.
    pub fn next_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    /// Runs something slow on its own thread, then hands what it found to the window's.
    pub fn task<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Bridge) -> T + Send + 'static,
        then: impl FnOnce(&mut State, T) + Send + 'static,
    ) {
        let Some(handle) = self.handle.clone() else { return };
        let bridge = self.bridge.clone();
        std::thread::spawn(move || {
            let found = work(&bridge);
            handle.update(move |s: &mut State, _: &mut Tx| then(s, found));
        });
    }

    // --- getting around ------------------------------------------------------------------------

    /// Opens a screen, with this one behind it.
    pub fn go(&mut self, to: Screen) {
        if self.screen == to {
            return;
        }
        let from = std::mem::replace(&mut self.screen, to);
        // The reader and video player are left by closing them, never gone back to.
        if from != Screen::Reader && from != Screen::Watch {
            self.trail.push(from);
            if self.trail.len() > 50 {
                self.trail.remove(0);
            }
        }
        self.arrived();
    }

    /// Turns the home screen to its manga or its anime side.
    pub fn show_home(&mut self, tab: Side) {
        self.settings.home = tab;
        self.save_settings();
        if tab == Side::Anime {
            self.load_trending();
        }
    }

    pub fn show_downloads(&mut self, side: Side) {
        self.settings.downloads = side;
        self.save_settings();
    }

    /// Opens one of the main screens, with nothing behind it.
    pub fn tab(&mut self, to: Screen) {
        if self.screen == Screen::Watch {
            self.close_watch();
        }
        self.trail.clear();
        self.screen = to;
        self.arrived();
    }

    pub fn toggle_menu(&mut self, key: &'static str) {
        self.menu = if self.menu == Some(key) { None } else { Some(key) };
    }

    pub fn ask(&mut self, title: impl Into<String>, body: impl Into<String>, yes: &'static str, act: Act) {
        self.menu = None;
        self.confirm = Some(Confirm { title: title.into(), body: body.into(), yes, act });
    }

    /// The person said yes.
    pub fn confirmed(&mut self) {
        let Some(confirm) = self.confirm.take() else { return };
        match confirm.act {
            Act::DeleteDownloads(keys) => self.delete_downloads(keys),
            Act::DeleteEpisodes(id, episodes) => self.delete_episodes(id, episodes),
            Act::ClearHistory => {
                let ids: Vec<i64> = self.history().iter().map(|r| r.manga.id).collect();
                ids.into_iter().for_each(|id| self.forget_place(id));
            }
            Act::InstallPlugin => self.install_plugin(),
            Act::RemovePlugin(id) => self.remove_plugin(id),
            Act::DeletePlaylist(id) => self.delete_playlist(id),
            Act::DeleteCategory(id) => self.delete_category(id),
            Act::RemoveMark(series, mark) => self.remove_mark(series, mark),
            Act::Restore => self.restore(),
        }
    }

    pub fn back(&mut self) {
        if self.customizing.take().is_some()
            || self.noting.take().is_some()
            || self.confirm.take().is_some()
            || self.menu.take().is_some()
            || self.selection.take().is_some()
        {
            return;
        }
        if self.screen == Screen::Reader {
            self.close_reader();
            return;
        }
        if self.screen == Screen::Watch {
            self.close_watch();
            return;
        }
        if let Some(screen) = self.trail.pop() {
            self.screen = screen;
            self.arrived();
        }
    }

    pub(crate) fn arrived(&mut self) {
        self.settle_name();
        self.menu = None;
        self.customizing = None;
        self.noting = None;
        self.picker = None;
        self.selection = None;
        match &self.screen {
            Screen::Downloads => {
                self.rescan_cache();
                self.rescan_episodes();
            }
            Screen::Settings => self.rescan_cache(),
            Screen::Anime => self.load_trending(),
            Screen::Home if self.settings.home == Side::Anime => self.load_trending(),
            Screen::Browse => self.suggest_if_due(),
            _ => {}
        }
        if self.screen == Screen::Settings && self.plugins.is_none() {
            self.load_plugins();
        }
        if let Screen::Source(name) = &self.screen {
            let name = name.clone();
            if self.feed.as_ref().is_none_or(|f| f.source != name) {
                self.open_feed(&name, crate::bridge::Query::default());
            }
        }
        if let Screen::Alternatives(id) = self.screen {
            if self.alternatives.as_ref().is_none_or(|a| a.of != id) {
                self.find_alternatives(id);
            }
        }
    }

    /// What was picked in a dialog. Says so when the dialog couldn't be shown.
    pub fn chosen_path(&mut self, answer: rune::FileDialogResult) -> Option<std::path::PathBuf> {
        answer.unwrap_or_else(|why| {
            self.say(format!("The window to choose from didn't open: {why}"));
            None
        })
    }

    /// Says something at the bottom of the window for a few seconds.
    pub fn say(&mut self, text: impl Into<String>) {
        let id = self.next_id();
        self.note = Some(Note { id, text: text.into() });
        self.task(
            |_| std::thread::sleep(Duration::from_secs(5)),
            move |s, ()| {
                if s.note.as_ref().is_some_and(|n| n.id == id) {
                    s.note = None;
                }
            },
        );
    }

    // --- sources -------------------------------------------------------------------------------

    /// Starts the process that reads the sources, and learns which there are.
    pub fn start_engine(&mut self) {
        self.engine = Engine::Starting;
        self.check_episodes_if_due();
        self.task(Bridge::sources, |s, answer| match answer {
            Ok(sources) => {
                let first = s.engine != Engine::Ready;
                s.engine = Engine::Ready;
                s.sources = sources;
                s.sort_sources();
                s.store.save("sources.json", &s.sources);
                if first {
                    s.images.retry_missing();
                    s.refresh_stale_feed();
                    s.check_if_due();
                }
            }
            Err(e) => {
                debug::event("engine_failed", serde_json::json!({"kind": e.kind, "error": e.message}));
                s.engine = Engine::Failed(e);
            }
        });
    }

    pub fn sort_sources(&mut self) {
        self.sources.sort_by_cached_key(|s| (s.broken, s.title.to_lowercase()));
    }

    pub fn source(&self, name: &str) -> Option<&SourceInfo> {
        self.sources.iter().find(|s| s.name == name)
    }

    pub fn source_title(&self, name: &str) -> String {
        self.source(name).map_or_else(|| name.to_string(), |s| s.title.clone())
    }

    /// Whether series for adults are shown from a source: when asked for, or when that is what
    /// the whole source is for and it was opened anyway.
    pub fn shows_adult(&self, source: &str) -> bool {
        self.settings.adult || self.source(source).is_some_and(SourceInfo::is_adult)
    }

    /// Whether a series has no chapters in the languages that were picked. Only sites with
    /// several languages say which one a chapter is in.
    pub fn is_foreign(&self, manga: &Manga) -> bool {
        let languages = &self.settings.languages;
        !languages.is_empty()
            && !manga.chapters.is_empty()
            && self.source(&manga.source).is_some_and(|s| s.locale.is_empty())
            && manga.chapters.iter().all(|c| !c.branch.is_empty())
            && manga.branch_in(languages).is_none()
    }

    /// Whether a source is one to show: in a language that was picked, and suitable.
    pub fn shows(&self, source: &SourceInfo) -> bool {
        let languages = &self.settings.languages;
        (self.settings.adult || !source.is_adult())
            && (languages.is_empty() || source.locale.is_empty() || languages.contains(&source.locale))
    }

    /// Remembers whether a source answered, so those that don't can be shown last.
    pub fn note_health(&mut self, source: &str, trouble: Option<&Trouble>) {
        let kind = match trouble {
            None => "",
            // These say nothing about the source itself.
            Some(e) if matches!(e.kind.as_str(), "cancelled" | "unsupported" | "engine" | "off") => return,
            Some(e) => e.kind.as_str(),
        };
        if self.health.get(source).map(String::as_str) != Some(kind) {
            self.health.insert(source.to_string(), kind.to_string());
        }
    }

    pub fn is_ailing(&self, source: &str) -> bool {
        self.health.get(source).is_some_and(|kind| !kind.is_empty())
    }

    pub fn toggle_pin(&mut self, source: &str) {
        if self.settings.is_pinned(source) {
            self.settings.pinned.retain(|p| p != source);
        } else {
            self.settings.pinned.push(source.to_string());
        }
        self.save_settings();
    }

    fn load_plugins(&mut self) {
        self.task(Bridge::plugins, |s, answer| s.plugins = answer.ok());
    }

    fn change_plugins(
        &mut self,
        what: &'static str,
        work: impl FnOnce(&Bridge) -> Result<Plugins, Trouble> + Send + 'static,
    ) {
        if self.plugin_work.is_some() {
            return;
        }
        self.plugin_work = Some(what);
        self.task(work, |s, answer| {
            s.plugin_work = None;
            match answer {
                Ok(plugins) => {
                    let changed = plugins.changed;
                    s.plugins = Some(plugins);
                    if changed {
                        s.health.clear();
                        s.feed = None;
                        s.start_engine();
                        s.say("Sources changed");
                    } else {
                        s.say("Your sources are up to date");
                    }
                }
                Err(e) => s.say(e.message),
            }
        });
    }

    pub fn update_plugins(&mut self) {
        self.change_plugins("Updating the sources…", Bridge::plugin_update);
    }

    pub fn install_plugin(&mut self) {
        let from = self.plugin_from.text.trim().to_string();
        if !from.is_empty() {
            self.plugin_from.replace_text("");
            self.change_plugins("Installing…", move |b| b.plugin_install(&from));
        }
    }

    pub fn remove_plugin(&mut self, id: String) {
        self.change_plugins("Removing…", move |b| b.plugin_remove(&id));
    }

    pub fn check_for_app_update(&mut self, manual: bool) {
        if self.update_checking {
            return;
        }
        self.update_checking = true;
        if manual {
            self.update_status = Some("Checking GitHub for updates…".to_string());
        }
        self.task(
            |_| crate::updater::check_and_apply(),
            move |s, answer| {
                s.update_checking = false;
                match answer {
                    Ok(crate::updater::Outcome::Updated(ready)) => {
                        s.update_status = Some(ready.summary());
                        s.update_ready = Some(ready);
                    }
                    Ok(crate::updater::Outcome::UpToDate { version }) => {
                        s.update_status = Some(format!("Up to date (v{version})"));
                        if manual {
                            s.say(format!("Otaku Tracker is up to date (v{version})"));
                        }
                    }
                    Ok(crate::updater::Outcome::SkippedDev) => {
                        if manual {
                            s.update_status = Some("Skipped in dev build".to_string());
                            s.say("Running a dev build — updates are skipped.");
                        }
                    }
                    Err(e) => {
                        crate::debug::always_event("app_update_error", serde_json::json!({"error": e}));
                        if manual {
                            s.update_status = Some(format!("Update check failed: {e}"));
                            s.say(format!("Could not check for updates: {e}"));
                        }
                    }
                }
            },
        );
    }

    pub fn restart_for_update(&mut self) {
        self.close();
        if let Err(e) = crate::updater::relaunch_now() {
            self.say(e);
        }
    }

    // --- keeping things ------------------------------------------------------------------------

    pub fn save_settings(&self) {
        self.downloads.set_config(self.settings.download_config());
        self.store.save("settings.json", &self.settings);
    }

    pub fn save_queue(&self) {
        self.store.save("queue.json", &self.downloads.saved());
    }

    /// Writes what has only been kept in memory, before the app ends.
    pub fn close(&mut self) {
        self.record_place();
        self.close_watch();
        self.close_music();
        self.save_queue();
        self.save_log();
        self.store.save("health.json", &self.health);
        self.store.flush();
    }

    pub fn order(&mut self, order: Order) {
        self.downloads.order(order);
        self.queue = self.downloads.snapshot();
        self.save_queue();
    }

    /// Looks at the cache again on another thread; once more if asked while it was looking.
    pub fn rescan_cache(&mut self) {
        let days = self.settings.read_cache_days;
        if self.handle.is_none() {
            self.cache = cache::scan(days);
            return;
        }
        if self.scanning {
            self.scan_again = true;
            return;
        }
        self.scanning = true;
        self.task(
            move |_| cache::scan(days),
            |s, found| {
                s.scanning = false;
                s.cache = found;
                s.note_downloads();
                if std::mem::take(&mut s.scan_again) {
                    s.rescan_cache();
                }
            },
        );
    }

    /// Series with chapters on disk are remembered, and those without need not be.
    fn note_downloads(&mut self) {
        let with: HashSet<i64> = self.cache.downloaded.iter().map(|c| c.series_id).collect();
        for record in self.records.values_mut() {
            let has = with.contains(&record.manga.id);
            if record.downloads != has {
                record.downloads = has;
                self.store.save_record(record);
            }
        }
    }

    pub fn clear_read_cache(&mut self) {
        self.task(|_| cache::clear_read_cache(), |s, _| {
            s.rescan_cache();
            s.say("Temporary pages cleared. Downloads are still here");
        });
    }

    /// Keeps a series that was found somewhere, without losing what is known about it already.
    pub fn remember(&mut self, manga: Manga) -> i64 {
        let id = manga.id;
        match self.records.get_mut(&id) {
            None => {
                self.records.insert(id, Record::new(manga));
            }
            Some(known) if known.fetched == 0 && !manga.cover.is_empty() => {
                known.manga.refresh(manga);
            }
            Some(_) => {}
        }
        id
    }

    pub fn record(&self, id: i64) -> Option<&Record> {
        self.records.get(&id)
    }

    pub fn save_record(&self, id: i64) {
        if let Some(record) = self.records.get(&id) {
            self.store.save_record(record);
        }
    }
}
