//! Anime: what is popular, a list of what is being watched and how far, episode streaming via
//! Miruro (ani-cli backend), offline episode downloads, and built-in playback state.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::PathBuf;
use std::time::Duration;

use rune::{TextEdit, Tx};
use serde::{Deserialize, Serialize};

use crate::anilist::{self, Medium, Title};
use crate::app::{Screen, State};
use crate::auto_scroll::stay_awake;
use crate::bridge::Trouble;
use crate::cache::{self, now_ms};
use crate::episodes::{EpisodeJob, StoredAnime};
use crate::library::count;
use crate::settings::Order;
use crate::miruro::{self, AudioMode, EpisodeMedia, MiruroShow, SkipRange, StreamSource, SubtitleCue};
use crate::video::{MediaInput, VideoPlayer};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Watch {
    #[default]
    Watching,
    Planned,
    Finished,
    Dropped,
}

impl Watch {
    pub const ALL: [Watch; 4] = [Watch::Watching, Watch::Planned, Watch::Finished, Watch::Dropped];

    pub fn label(self) -> &'static str {
        match self {
            Watch::Watching => "Watching",
            Watch::Planned => "Planned",
            Watch::Finished => "Finished",
            Watch::Dropped => "Dropped",
        }
    }
}

/// An anime on the person's own list.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Watched {
    pub title: Title,
    pub state: Watch,
    /// Episodes seen.
    pub seen: u32,
    pub at: u64,
    /// Episodes that came out since the title was added, and weren't watched yet.
    #[serde(default)]
    pub fresh: u32,
    /// When new episodes were last found, for when AniList has no date.
    #[serde(default)]
    pub updated: u64,
}

impl Watched {
    /// When its newest episode came out or was found, or 0.
    pub fn latest(&self) -> u64 {
        self.title.last_aired(now_ms()).unwrap_or(self.updated)
    }

    /// What its covers are ordered by, highest first.
    pub fn rank(&self, order: Order) -> (u64, u64) {
        match order {
            Order::Last => (self.at, 0),
            Order::Updated => (self.latest(), self.at),
        }
    }

    /// Takes how the title stands now, and says how many episodes came out since.
    fn renew(&mut self, title: Title) -> u32 {
        let new = match (self.title.aired(), title.aired()) {
            (Some(before), Some(now)) => now.saturating_sub(before.max(self.seen)),
            _ => 0,
        };
        if new > 0 {
            self.updated = now_ms();
        }
        self.title = title;
        self.fresh += new;
        self.settle();
        new
    }

    /// Takes the mark off episodes that were watched, or that nobody waits for.
    fn settle(&mut self) {
        if matches!(self.state, Watch::Finished | Watch::Dropped) {
            self.fresh = 0;
        } else if let Some(aired) = self.title.aired() {
            self.fresh = self.fresh.min(aired.saturating_sub(self.seen));
        }
    }

    /// The episode to go on with, if there is one that is out.
    pub fn up_next(&self) -> Option<u32> {
        let t = &self.title;
        let next = self.seen + 1;
        let ended = t.count > 0 && self.seen >= t.count;
        let not_out = t.next.is_some_and(|(episode, at)| {
            next >= episode && at * 1000 > now_ms()
        });
        (!ended && !not_out && t.status != "NOT_YET_RELEASED").then_some(next)
    }
}

/// Where episodes were left, in seconds, by anime and episode.
pub type Places = HashMap<i64, HashMap<String, f64>>;

/// An episode that was only looked into starts over, and going on begins a little before the place.
const LOOKED_INTO: f64 = 20.0;
const STEP_BACK: f64 = 3.0;

/// Cached Miruro resolution and available episodes for one AniList anime.
#[derive(Clone, Debug, Default)]
pub struct MiruroCatalog {
    pub show: Option<MiruroShow>,
    pub episodes: Vec<String>,
    pub loading: bool,
    pub trouble: Option<Trouble>,
}

/// Active built-in video playback session.
pub struct Watching {
    pub id: i64,
    pub title: String,
    pub miruro_id: String,
    pub episodes: Vec<String>,
    pub episode: String,
    pub mode: AudioMode,
    pub media: EpisodeMedia,
    pub source_index: usize,
    pub local_file: Option<PathBuf>,
    pub player: Option<VideoPlayer>,
    pub subtitles: Vec<SubtitleCue>,
    pub subtitles_on: bool,
    pub loading: bool,
    pub trouble: Option<Trouble>,
    pub marked_seen: bool,
    /// Request token to ignore stale async responses.
    pub token: u64,
    /// Last skip range index that was auto-skipped so we don't loop.
    last_auto_skip: Option<usize>,
    /// Last poll clock for wake / stay_awake.
    last_clock: Option<f64>,
    awake: f64,
    /// How long until the place is written down again.
    keep_in: f64,
}

impl Watching {
    pub fn active_source(&self) -> Option<&StreamSource> {
        self.media.sources.get(self.source_index)
    }

    pub fn current_input(&self) -> Option<MediaInput> {
        if let Some(path) = &self.local_file {
            return Some(MediaInput::LocalFile(path.clone()));
        }
        self.active_source().cloned().map(MediaInput::Stream)
    }

    pub fn position(&self) -> f64 {
        self.player.as_ref().map_or(0.0, VideoPlayer::position)
    }

    pub fn duration(&self) -> f64 {
        self.player.as_ref().map_or(0.0, VideoPlayer::duration)
    }

    pub fn active_skip(&self) -> Option<(usize, &SkipRange)> {
        let pos = self.position();
        self.media
            .skips
            .iter()
            .enumerate()
            .find(|(_, r)| pos >= r.start && pos < r.end - 0.5)
    }

    pub fn active_subtitle(&self, offset_secs: f64) -> Option<String> {
        if !self.subtitles_on || self.subtitles.is_empty() {
            return None;
        }
        miruro::active_subtitle(&self.subtitles, (self.position() + offset_secs).max(0.0))
    }

    pub fn neighbour(&self, by: isize) -> Option<String> {
        let idx = self.episodes.iter().position(|e| e == &self.episode)?;
        let target = idx.checked_add_signed(by)?;
        self.episodes.get(target).cloned()
    }
}

#[derive(Default)]
pub struct Anime {
    pub list: Vec<Watched>,
    pub query: TextEdit,
    /// The words the results are for; empty when they are what is trending.
    pub shown_for: String,
    pub results: Vec<Title>,
    pub loading: bool,
    pub trouble: Option<Trouble>,
    /// Everything known about the titles that were opened.
    pub details: HashMap<i64, Title>,
    pub detail_trouble: Option<Trouble>,
    /// Miruro show & episode list per AniList ID.
    pub catalogs: HashMap<i64, MiruroCatalog>,
    /// The episodes that were asked for, and what became of them.
    pub jobs: Vec<EpisodeJob>,
    /// The anime with episodes on this computer.
    pub stored: Vec<StoredAnime>,
    /// Those of them whose episodes are shown.
    pub unfolded: HashSet<i64>,
    /// Where episodes were left, in seconds, by anime and episode.
    pub places: Places,
    /// Whether new episodes are being looked for.
    pub checking: bool,
    asked: u64,
}

impl Anime {
    pub fn with_list(list: Vec<Watched>) -> Self {
        Anime { list, ..Default::default() }
    }

    pub fn entry(&self, id: i64) -> Option<&Watched> {
        self.list.iter().find(|w| w.title.id == id)
    }

    /// The best description at hand of a title.
    pub fn title(&self, id: i64) -> Option<&Title> {
        self.details
            .get(&id)
            .or_else(|| self.results.iter().find(|t| t.id == id))
            .or_else(|| self.entry(id).map(|w| &w.title))
            .or_else(|| self.stored.iter().map(|a| &a.title).find(|t| t.id == id))
    }

    pub fn catalog(&self, id: i64) -> Option<&MiruroCatalog> {
        self.catalogs.get(&id)
    }

    /// Where to go on in an episode.
    pub fn place(&self, id: i64, episode: &str) -> f64 {
        let at = self.places.get(&id).and_then(|places| places.get(episode));
        at.map_or(0.0, |at| (at - STEP_BACK).max(0.0))
    }

    pub fn is_downloading(&self, id: i64, ep: &str, mode: AudioMode) -> bool {
        self.jobs.iter().any(|j| j.title.id == id && j.is_coming() && j.mode == mode && j.episode == ep)
    }
}

/// Local path where a downloaded anime episode `.mp4` is stored.
pub fn episode_download_path(anilist_id: i64, episode: &str, mode: AudioMode) -> PathBuf {
    let safe_ep: String = episode
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' })
        .collect();
    let mode_tag = match mode {
        AudioMode::Sub => "sub",
        AudioMode::Dub => "dub",
    };
    cache::dir().join("anime").join(anilist_id.to_string()).join(format!("ep-{safe_ep}-{mode_tag}.mp4"))
}

/// Which episodes of a title are on this computer. The folder is read once, so that asking about
/// every episode of a long series stays cheap.
pub struct Kept {
    id: i64,
    files: HashSet<OsString>,
}

impl Kept {
    pub fn of(id: i64) -> Self {
        let folder = std::fs::read_dir(cache::dir().join("anime").join(id.to_string()));
        let files = folder.map(|f| f.flatten().map(|e| e.file_name()).collect()).unwrap_or_default();
        Kept { id, files }
    }

    pub fn has(&self, episode: &str, mode: AudioMode) -> bool {
        let path = episode_download_path(self.id, episode, mode);
        path.file_name().is_some_and(|name| self.files.contains(name))
    }
}

/// Whether an episode is among the first `seen`. A prologue, episode 0, comes before the first.
pub fn is_seen(episode: &str, seen: u32) -> bool {
    seen > 0 && episode.split('.').next().and_then(|n| n.parse::<u32>().ok()).is_some_and(|n| n <= seen)
}

fn candidate_names(title: &Title) -> Vec<String> {
    let mut names = Vec::new();
    if !title.title.is_empty() {
        names.push(title.title.clone());
    }
    for n in &title.names {
        if !n.is_empty() && !names.iter().any(|x| x.eq_ignore_ascii_case(n)) {
            names.push(n.clone());
        }
    }
    names
}

impl State {
    pub fn load_trending(&mut self) {
        if self.anime.results.is_empty() && !self.anime.loading {
            self.search_anime();
        }
    }

    /// Looks up what is in the anime search field, or what is trending when it is empty.
    pub fn search_anime(&mut self) {
        let words = self.anime.query.text.trim().to_string();
        let asked = self.next_id();
        self.anime.asked = asked;
        self.anime.loading = true;
        self.anime.trouble = None;
        let query = words.clone();
        self.task(
            move |_| match query.as_str() {
                "" => anilist::trending(Medium::Anime),
                words => anilist::search(Medium::Anime, words),
            },
            move |s, answer| {
                if s.anime.asked != asked {
                    return;
                }
                s.anime.loading = false;
                s.anime.shown_for = words;
                match answer {
                    Ok(titles) => s.anime.results = titles,
                    Err(e) => s.anime.trouble = Some(e),
                }
            },
        );
    }

    /// Adds a title from anywhere in the app to the list, to be watched some day.
    pub fn plan_anime(&mut self, title: Title) {
        let (id, name) = (title.id, title.title.clone());
        self.anime.details.entry(id).or_insert(title);
        self.set_watch(id, Some(Watch::Planned));
        self.say(format!("Added {name} to your list"));
    }

    /// Looks for new episodes of what is being watched or planned.
    pub fn check_for_episodes(&mut self) {
        self.look_for_episodes(true);
    }

    /// Looks for new episodes if that wasn't done in the last few hours.
    pub fn check_episodes_if_due(&mut self) {
        let due = now_ms().saturating_sub(self.settings.episodes_checked_at) > 6 * 60 * 60 * 1000;
        if self.settings.check_updates && due {
            self.look_for_episodes(false);
        }
    }

    /// What was `asked` for gets an answer even when there is nothing to tell.
    fn look_for_episodes(&mut self, asked: bool) {
        if self.anime.checking {
            return;
        }
        let going = |w: &&Watched| matches!(w.state, Watch::Watching | Watch::Planned);
        let ids: Vec<i64> = self.anime.list.iter().filter(going).map(|w| w.title.id).collect();
        if ids.is_empty() {
            if asked {
                self.say("Add anime to your list to hear about new episodes");
            }
            return;
        }
        if self.handle.is_none() {
            return;
        }
        self.anime.checking = true;
        self.task(
            move |_| anilist::standing(&ids),
            move |s, answer| {
                s.anime.checking = false;
                match answer {
                    Ok(titles) => {
                        s.settings.episodes_checked_at = now_ms();
                        s.save_settings();
                        s.episodes_checked(titles, asked);
                    }
                    Err(_) if !asked => {}
                    Err(e) => s.say(format!("New episodes couldn't be looked for: {}", e.message)),
                }
            },
        );
    }

    fn episodes_checked(&mut self, titles: Vec<Title>, asked: bool) {
        let (mut episodes, mut series) = (0, 0);
        for title in titles {
            let Some(entry) = self.anime.list.iter_mut().find(|w| w.title.id == title.id) else { continue };
            // The short answer has no links.
            let links = std::mem::take(&mut entry.title.links);
            let new = entry.renew(Title { links, ..brief(&title) });
            episodes += new as usize;
            series += usize::from(new > 0);
        }
        self.save_anime();
        if episodes > 0 {
            self.say(format!("{} in {}", count(episodes, "new episode"), count(series, "series")));
        } else if asked {
            self.say("No new episodes");
        }
    }

    /// Opens an anime's page. A manga or novel is searched for in the sources instead.
    pub fn open_title(&mut self, title: Title) {
        if title.medium == Medium::Manga {
            self.search_for(&title.title);
            return;
        }
        let id = title.id;
        self.anime.details.entry(id).or_insert(title);
        self.go(Screen::Title(id));
        self.load_title(id);
        self.load_anime_episodes(id, false);
    }

    pub fn load_title(&mut self, id: i64) {
        self.anime.detail_trouble = None;
        self.task(
            move |_| anilist::details(id),
            move |s, answer| match answer {
                Ok(title) => {
                    if let Some(entry) = s.anime.list.iter_mut().find(|w| w.title.id == id) {
                        entry.renew(brief(&title));
                        s.save_anime();
                    }
                    s.anime.details.insert(id, title);
                    if s.anime.catalog(id).is_none_or(|c| c.show.is_none() && !c.loading) {
                        s.load_anime_episodes(id, false);
                    }
                }
                Err(e) if s.screen == Screen::Title(id) => s.anime.detail_trouble = Some(e),
                Err(_) => {}
            },
        );
    }

    /// Resolves this anime on Miruro and fetches its available episodes.
    pub fn load_anime_episodes(&mut self, id: i64, force: bool) {
        if !force && self.anime.catalogs.get(&id).is_some_and(|c| c.loading || !c.episodes.is_empty()) {
            return;
        }
        let Some(title) = self.anime.title(id).cloned() else { return };
        let names = candidate_names(&title);
        let entry = self.anime.catalogs.entry(id).or_default();
        entry.loading = true;
        entry.trouble = None;
        self.task(
            move |_| -> Result<(MiruroShow, Vec<String>), Trouble> {
                let show = miruro::resolve_show(id, &names)?;
                let eps = miruro::episodes(&show.id)?;
                Ok((show, eps))
            },
            move |s, answer| {
                let cat = s.anime.catalogs.entry(id).or_default();
                cat.loading = false;
                match answer {
                    Ok((show, episodes)) => {
                        cat.show = Some(show);
                        cat.episodes = episodes;
                        cat.trouble = None;
                    }
                    Err(e) => cat.trouble = Some(e),
                }
            },
        );
    }

    /// Quick-watches the next unseen episode for an anime (from Watching cards or its title page).
    pub fn watch_next_for(&mut self, id: i64) {
        let next_num = self.anime.entry(id).map_or(1, |w| w.seen + 1);
        let target = next_num.to_string();
        if let Some(cat) = self.anime.catalog(id) {
            if !cat.episodes.is_empty() {
                let ep = if cat.episodes.iter().any(|e| e == &target) {
                    target
                } else {
                    cat.episodes.last().cloned().unwrap_or(target)
                };
                self.watch_anime_episode(id, ep);
                return;
            }
        }
        // Not resolved yet: resolve on a background thread and launch straight into the player!
        let Some(title) = self.anime.title(id).cloned() else { return };
        let names = candidate_names(&title);
        let mode = self.settings.anime_mode;
        self.pause_music_for_video();
        let token = self.next_id();
        self.watching = Some(Watching {
            id,
            title: title.title.clone(),
            miruro_id: String::new(),
            episodes: Vec::new(),
            episode: target.clone(),
            mode,
            media: EpisodeMedia::default(),
            source_index: 0,
            local_file: None,
            player: None,
            subtitles: Vec::new(),
            subtitles_on: self.settings.anime_subtitles,
            loading: true,
            trouble: None,
            marked_seen: false,
            token,
            last_auto_skip: None,
            last_clock: None,
            awake: 0.0,
            keep_in: 10.0,
        });
        self.watch_bars = true;
        self.go(Screen::Watch);
        self.task(
            move |_| -> Result<(MiruroShow, Vec<String>), Trouble> {
                let show = miruro::resolve_show(id, &names)?;
                let eps = miruro::episodes(&show.id)?;
                Ok((show, eps))
            },
            move |s, answer| {
                if s.watching.as_ref().is_none_or(|w| w.token != token) {
                    return;
                }
                match answer {
                    Ok((show, episodes)) => {
                        let cat = s.anime.catalogs.entry(id).or_default();
                        cat.show = Some(show);
                        cat.episodes = episodes.clone();
                        cat.loading = false;
                        cat.trouble = None;
                        let ep = if episodes.iter().any(|e| e == &target) {
                            target
                        } else {
                            episodes.first().cloned().unwrap_or(target)
                        };
                        s.watch_anime_episode(id, ep);
                    }
                    Err(e) => {
                        if let Some(w) = &mut s.watching {
                            w.loading = false;
                            w.trouble = Some(e);
                        }
                    }
                }
            },
        );
    }

    /// Opens the built-in video player for a specific anime episode.
    pub fn watch_anime_episode(&mut self, id: i64, episode: String) {
        let mode = self.settings.anime_mode;
        let start = self.anime.place(id, &episode);
        self.watch_anime_episode_at(id, episode, mode, start);
    }

    pub fn watch_anime_episode_at(&mut self, id: i64, episode: String, mode: AudioMode, start_secs: f64) {
        self.pause_music_for_video();
        self.keep_episode_place();
        if let Some(old) = self.watching.take() {
            if let Some(p) = old.player {
                p.stop();
            }
        }

        let title = self.anime.title(id).map_or_else(|| "Anime".to_string(), |t| t.title.clone());
        let (miruro_id, episodes) = self
            .anime
            .catalog(id)
            .map(|c| (c.show.as_ref().map_or_else(String::new, |s| s.id.clone()), c.episodes.clone()))
            .unwrap_or_default();

        let token = self.next_id();
        let local = episode_download_path(id, &episode, mode);
        if local.is_file() {
            let sidecar_vtt = local.with_extension("vtt");
            let subtitles = std::fs::read_to_string(&sidecar_vtt)
                .map(|t| miruro::parse_vtt(&t))
                .unwrap_or_default();
            let vol = self.settings.anime_volume;
            let opts = self.anime_player_options();
            let player = VideoPlayer::start(MediaInput::LocalFile(local.clone()), self.handle.clone(), start_secs, vol, opts);
            self.watching = Some(Watching {
                id,
                title,
                miruro_id,
                episodes,
                episode,
                mode,
                media: EpisodeMedia::default(),
                source_index: 0,
                local_file: Some(local),
                player: Some(player),
                subtitles,
                subtitles_on: self.settings.anime_subtitles,
                loading: false,
                trouble: None,
                marked_seen: false,
                token,
                last_auto_skip: None,
                last_clock: None,
                awake: 0.0,
                keep_in: 10.0,
            });
            self.watch_bars = true;
            self.go(Screen::Watch);
            return;
        }

        self.watching = Some(Watching {
            id,
            title,
            miruro_id: miruro_id.clone(),
            episodes,
            episode: episode.clone(),
            mode,
            media: EpisodeMedia::default(),
            source_index: 0,
            local_file: None,
            player: None,
            subtitles: Vec::new(),
            subtitles_on: self.settings.anime_subtitles,
            loading: true,
            trouble: None,
            marked_seen: false,
            token,
            last_auto_skip: None,
            last_clock: None,
            awake: 0.0,
            keep_in: 10.0,
        });
        self.watch_bars = true;
        self.go(Screen::Watch);

        if miruro_id.is_empty() {
            if let Some(w) = &mut self.watching {
                w.loading = false;
                w.trouble = Some(Trouble::new("missing", "Could not resolve this anime on Miruro."));
            }
            return;
        }

        let preferred_quality = self.settings.anime_quality.clone();
        self.task(
            move |_| -> Result<(EpisodeMedia, usize, Vec<SubtitleCue>), Trouble> {
                let media = miruro::media(&miruro_id, &episode, mode)?;
                let chosen_idx = miruro::select_quality(&media.sources, &preferred_quality, mode)
                    .and_then(|src| media.sources.iter().position(|s| s == src))
                    .unwrap_or(0);
                let subs = media
                    .sources
                    .get(chosen_idx)
                    .and_then(|src| {
                        src.sub_url
                            .as_deref()
                            .and_then(|u| miruro::fetch_subtitles(u, &src.referer, &src.origin).ok())
                    })
                    .unwrap_or_default();
                Ok((media, chosen_idx, subs))
            },
            move |s, answer| {
                let handle = s.handle.clone();
                let vol = s.settings.anime_volume;
                let opts = s.anime_player_options();
                let Some(w) = &mut s.watching else { return };
                if w.token != token {
                    return;
                }
                w.loading = false;
                match answer {
                    Ok((media, idx, subs)) => {
                        w.media = media;
                        w.source_index = idx;
                        w.subtitles = subs;
                        w.trouble = None;
                        if let Some(src) = w.media.sources.get(idx).cloned() {
                            w.player = Some(VideoPlayer::start(
                                MediaInput::Stream(src),
                                handle,
                                start_secs,
                                vol,
                                opts,
                            ));
                        }
                    }
                    Err(e) => w.trouble = Some(e),
                }
            },
        );
    }

    pub fn reload_watch(&mut self) {
        let Some(w) = &self.watching else { return };
        let (id, ep, mode, pos) = (w.id, w.episode.clone(), w.mode, w.position());
        self.watch_anime_episode_at(id, ep, mode, pos);
    }

    pub fn anime_player_options(&self) -> crate::video::PlayerOptions {
        crate::video::PlayerOptions {
            max_height: self.settings.anime_max_height,
            speed: self.settings.anime_speed,
            night_mode: self.settings.anime_night_mode,
        }
    }

    pub fn apply_watch_options(&mut self) {
        let opts = self.anime_player_options();
        if let Some(p) = self.watching.as_ref().and_then(|w| w.player.as_ref()) {
            p.set_options(opts);
        }
        self.save_settings();
    }

    pub fn switch_watch_source(&mut self, index: usize) {
        let opts = self.anime_player_options();
        let Some(w) = &mut self.watching else { return };
        let Some(src) = w.media.sources.get(index).cloned() else { return };
        let pos = w.position();
        if let Some(old) = w.player.take() {
            old.stop();
        }
        w.source_index = index;
        w.local_file = None;
        w.trouble = None;
        let vol = self.settings.anime_volume;
        w.player = Some(VideoPlayer::start(MediaInput::Stream(src.clone()), self.handle.clone(), pos, vol, opts));
        let token = w.token;
        // Fetch subtitles for the new server if we don't have them yet.
        if w.subtitles.is_empty() {
            if let Some(sub_url) = src.sub_url {
                let (refr, origin) = (src.referer, src.origin);
                self.task(
                    move |_| miruro::fetch_subtitles(&sub_url, &refr, &origin).unwrap_or_default(),
                    move |s, cues| {
                        if let Some(w) = &mut s.watching {
                            if w.token == token && !cues.is_empty() {
                                w.subtitles = cues;
                            }
                        }
                    },
                );
            }
        }
        self.menu = None;
    }

    pub fn switch_watch_mode(&mut self, mode: AudioMode) {
        self.settings.anime_mode = mode;
        self.save_settings();
        let Some(w) = &self.watching else { return };
        if w.mode == mode {
            return;
        }
        let (id, ep, pos) = (w.id, w.episode.clone(), w.position());
        self.watch_anime_episode_at(id, ep, mode, pos);
    }

    pub fn step_watch_episode(&mut self, by: isize) {
        let Some(w) = &self.watching else { return };
        let Some(next_ep) = w.neighbour(by) else { return };
        let (id, mode) = (w.id, w.mode);
        let start = self.anime.place(id, &next_ep);
        self.watch_anime_episode_at(id, next_ep, mode, start);
    }

    pub fn skip_active_range(&mut self) {
        let Some(w) = &self.watching else { return };
        let Some((_, range)) = w.active_skip() else { return };
        let target = range.end;
        if let Some(p) = &w.player {
            p.seek(target);
        }
    }

    /// Writes down where the open episode is, to go on from there another time. One that was seen to
    /// its end starts over.
    fn keep_episode_place(&mut self) {
        let Some(w) = &self.watching else { return };
        let (id, episode, seen) = (w.id, w.episode.clone(), w.marked_seen);
        let at = w.position();
        if at < LOOKED_INTO && !seen {
            return;
        }
        let places = self.anime.places.entry(id).or_default();
        if seen {
            places.remove(&episode);
        } else {
            places.insert(episode, at);
        }
        self.anime.places.retain(|_, places| !places.is_empty());
        self.store.save("episodes.json", &self.anime.places);
    }

    pub fn open_watch_in_mpv(&mut self) {
        let Some(w) = &self.watching else { return };
        let Some(input) = w.current_input() else { return };
        let title = format!("{} — Episode {}", w.title, w.episode);
        let pos = w.position();
        if let Some(p) = &w.player {
            p.set_paused(true);
        }
        match crate::video::launch_mpv(&input, &title, pos) {
            Ok(()) => self.say("Opened in mpv"),
            Err(e) => self.say(e),
        }
    }

    pub fn close_watch(&mut self) {
        self.keep_episode_place();
        if let Some(w) = self.watching.take() {
            if let Some(p) = w.player {
                p.stop();
            }
        }
        crate::media_controls::clear();
        if self.screen == Screen::Watch {
            self.screen = self.trail.pop().unwrap_or(Screen::Anime);
            self.arrived();
        }
    }

    /// Called by Rune's `poll` loop while the built-in anime player is open.
    pub fn watch_poll(&mut self, clock: f64, tx: &mut Tx) -> bool {
        let auto_skip = self.settings.anime_auto_skip;
        let auto_next = self.settings.anime_auto_next;
        let media_controls_on = self.settings.anime_media_controls;
        // The app can be closed at any moment.
        if let Some(w) = self.watching.as_mut().filter(|w| w.keep_in <= 0.0) {
            w.keep_in = 10.0;
            self.keep_episode_place();
        }
        let (playing, pos, dur, ended, skip_action, mark_ep, next_ep, smtc) = {
            let Some(w) = &mut self.watching else { return false };
            let dt = (clock - w.last_clock.replace(clock).unwrap_or(clock)).clamp(0.0, 0.5);
            let Some(p) = &w.player else {
                tx.wake_after(Duration::from_millis(120));
                return false;
            };
            let playing = !p.paused() && !p.buffering() && !p.ended();
            if playing {
                w.awake -= dt;
                w.keep_in -= dt;
                if w.awake <= 0.0 {
                    w.awake = 30.0;
                    stay_awake();
                }
            }
            let pos = p.position();
            let dur = p.duration();
            let ended = p.ended();

            // Auto-skip intro/outro if enabled in settings.
            let active = if auto_skip && playing {
                w.active_skip().map(|(idx, r)| (idx, r.end))
            } else {
                None
            };
            let skip_action = active.and_then(|(idx, end)| {
                if w.last_auto_skip != Some(idx) {
                    w.last_auto_skip = Some(idx);
                    Some(end)
                } else {
                    None
                }
            });

            // Mark episode seen automatically at 85% progress or on completion.
            let mark_ep = if !w.marked_seen && ((dur > 60.0 && pos / dur >= 0.85) || ended) {
                w.marked_seen = true;
                w.episode.split('.').next().and_then(|s| s.parse::<u32>().ok()).map(|n| (w.id, n))
            } else {
                None
            };

            let next_ep = if ended && auto_next { w.neighbour(1).map(|ep| (w.id, ep, w.mode)) } else { None };
            let smtc = (w.title.clone(), w.episode.clone());
            (playing, pos, dur, ended, skip_action, mark_ep, next_ep, smtc)
        };

        crate::media_controls::update_anime(&smtc.0, &smtc.1, playing, pos, dur, media_controls_on);

        if let Some(target) = skip_action {
            if let Some(w) = &self.watching {
                if let Some(p) = &w.player {
                    p.seek(target);
                }
            }
        }
        if let Some((id, ep_num)) = mark_ep {
            self.mark_episode_seen(id, ep_num);
        }
        if let Some((id, ep, mode)) = next_ep {
            let start = self.anime.place(id, &ep);
            self.watch_anime_episode_at(id, ep, mode, start);
            return true;
        }

        let _ = (pos, dur, ended);
        tx.wake_after(Duration::from_millis(if playing { 250 } else { 500 }));
        playing
    }

    fn mark_episode_seen(&mut self, id: i64, ep_num: u32) {
        if self.anime.entry(id).is_none() {
            self.set_watch(id, Some(Watch::Watching));
        }
        let Some(entry) = self.anime.list.iter_mut().find(|w| w.title.id == id) else { return };
        if ep_num > entry.seen {
            let most = if entry.title.count > 0 { entry.title.count } else { u32::MAX };
            entry.seen = ep_num.min(most);
            entry.at = now_ms();
            entry.state = if entry.seen == most { Watch::Finished } else { Watch::Watching };
            self.save_anime();
        }
    }

    fn pause_music_for_video(&mut self) {
        if self.music.playing {
            self.toggle_music();
        }
    }

    pub fn set_watch(&mut self, id: i64, state: Option<Watch>) {
        let Some(title) = self.anime.title(id).map(brief) else { return };
        match state {
            None => self.anime.list.retain(|w| w.title.id != id),
            Some(state) => {
                let count = title.count;
                let entry = match self.anime.list.iter_mut().position(|w| w.title.id == id) {
                    Some(at) => &mut self.anime.list[at],
                    None => {
                        self.anime.list.push(Watched { title, ..Default::default() });
                        self.anime.list.last_mut().expect("it was just added")
                    }
                };
                entry.state = state;
                entry.at = now_ms();
                if state == Watch::Finished && count > 0 {
                    entry.seen = count;
                }
                entry.settle();
            }
        }
        self.save_anime();
    }

    /// Moves the count of episodes seen, and the title along with it.
    pub fn watch_episodes(&mut self, id: i64, by: i32) {
        if self.anime.entry(id).is_none() {
            self.set_watch(id, Some(Watch::Watching));
        }
        let Some(entry) = self.anime.list.iter_mut().find(|w| w.title.id == id) else { return };
        let most = if entry.title.count > 0 { entry.title.count } else { u32::MAX };
        entry.seen = entry.seen.saturating_add_signed(by).min(most);
        entry.at = now_ms();
        if entry.seen == most {
            entry.state = Watch::Finished;
        } else if by > 0 || entry.state == Watch::Finished {
            entry.state = Watch::Watching;
        }
        entry.settle();
        self.save_anime();
    }

    fn save_anime(&self) {
        self.store.save("anime.json", &self.anime.list);
    }
}

/// A title without the long lists only its own page shows.
pub fn brief(title: &Title) -> Title {
    Title { relations: Vec::new(), similar: Vec::new(), description: String::new(), ..title.clone() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn episodes_move_a_title_along() {
        let mut s = State::empty();
        s.anime.results = vec![Title { id: 1, count: 2, ..Default::default() }];
        s.watch_episodes(1, 1);
        assert_eq!((s.anime.entry(1).unwrap().seen, s.anime.entry(1).unwrap().state), (1, Watch::Watching));
        s.watch_episodes(1, 1);
        s.watch_episodes(1, 1);
        assert_eq!((s.anime.entry(1).unwrap().seen, s.anime.entry(1).unwrap().state), (2, Watch::Finished));
        s.watch_episodes(1, -1);
        assert_eq!(s.anime.entry(1).unwrap().state, Watch::Watching);
        s.set_watch(1, None);
        assert!(s.anime.list.is_empty());
    }

    #[test]
    fn an_episode_goes_on_where_it_was_left() {
        let mut a = Anime::default();
        a.places.entry(1).or_default().insert("4".into(), 840.0);
        assert_eq!(a.place(1, "4"), 837.0);
        assert_eq!((a.place(1, "5"), a.place(2, "4")), (0.0, 0.0));
    }

    #[test]
    fn a_check_tells_what_came_out_since() {
        let airing = |next| Title { id: 1, status: "RELEASING".into(), next: Some((next, 0)), ..Default::default() };
        let mut s = State::empty();
        s.anime.list = vec![Watched { title: airing(5), seen: 2, ..Default::default() }];
        s.episodes_checked(vec![airing(5)], true);
        assert_eq!(s.anime.entry(1).unwrap().fresh, 0);
        s.episodes_checked(vec![airing(7)], true);
        assert_eq!(s.anime.entry(1).unwrap().fresh, 2);
        // The last episode came out, and the check after that has nothing to add.
        let ended = Title { id: 1, status: "FINISHED".into(), count: 7, ..Default::default() };
        s.episodes_checked(vec![ended.clone()], true);
        s.episodes_checked(vec![ended], true);
        assert_eq!(s.anime.entry(1).unwrap().fresh, 3);
        s.watch_episodes(1, 1);
        assert_eq!(s.anime.entry(1).unwrap().fresh, 3, "the older ones come first");
        s.watch_episodes(1, 2);
        assert_eq!(s.anime.entry(1).unwrap().fresh, 2, "a new one was watched");
        s.watch_episodes(1, 2);
        assert_eq!(s.anime.entry(1).unwrap().fresh, 0);
    }

    #[test]
    fn what_is_up_next_is_out() {
        let soon = now_ms() / 1000 + 86_400;
        let mut w = Watched { title: Title { count: 12, ..Default::default() }, seen: 4, ..Default::default() };
        assert_eq!(w.up_next(), Some(5));
        w.title.next = Some((5, soon));
        assert_eq!(w.up_next(), None, "episode 5 has yet to air");
        w.seen = 3;
        assert_eq!(w.up_next(), Some(4));
        w.title.next = None;
        w.seen = 12;
        assert_eq!(w.up_next(), None);
    }

    #[test]
    fn a_manga_is_looked_for_in_the_sources() {
        let mut s = State::empty();
        s.open_title(Title { medium: Medium::Manga, title: "Frieren".into(), ..Default::default() });
        assert_eq!(s.screen, Screen::Browse);
        assert_eq!(s.query.text, "Frieren");
    }

    #[test]
    fn mark_episode_seen_advances_without_going_backwards() {
        let mut s = State::empty();
        s.anime.results = vec![Title { id: 7, count: 12, ..Default::default() }];
        s.mark_episode_seen(7, 3);
        assert_eq!(s.anime.entry(7).unwrap().seen, 3);
        s.mark_episode_seen(7, 2);
        assert_eq!(s.anime.entry(7).unwrap().seen, 3);
        s.mark_episode_seen(7, 12);
        assert_eq!(s.anime.entry(7).unwrap().state, Watch::Finished);
    }
}
