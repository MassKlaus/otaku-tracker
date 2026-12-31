//! Anime episodes on their way to this computer, and the ones that are on it.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use rune::Tx;

use crate::anilist::Title;
use crate::anime::{Kept, brief, episode_download_path, is_seen};
use crate::app::State;
use crate::cache;
use crate::library::{Pick, count, parse_ranges};
use crate::miruro::{self, AudioMode};

/// How many episodes are fetched at the same time.
const AT_ONCE: usize = 2;

/// Remembers what a folder of episodes is of, for when the anime is in no list.
const ABOUT: &str = "title.json";

#[derive(Clone, Debug, PartialEq)]
pub enum EpisodeStatus {
    Waiting,
    /// How much of it is here; how much there will be isn't known.
    Fetching { bytes: u64 },
    Done,
    Failed(String),
}

/// An episode that was asked for in this run of the app.
#[derive(Clone, Debug)]
pub struct EpisodeJob {
    pub number: u64,
    pub title: Title,
    /// What Miruro calls the anime.
    pub show: String,
    pub episode: String,
    pub mode: AudioMode,
    pub status: EpisodeStatus,
    pub stop: Arc<AtomicBool>,
}

impl EpisodeJob {
    pub fn is_coming(&self) -> bool {
        matches!(self.status, EpisodeStatus::Waiting | EpisodeStatus::Fetching { .. })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct StoredEpisode {
    pub episode: String,
    pub mode: AudioMode,
    pub bytes: u64,
}

/// An anime with episodes on this computer.
#[derive(Clone, Debug)]
pub struct StoredAnime {
    pub title: Title,
    pub episodes: Vec<StoredEpisode>,
}

fn folder() -> PathBuf {
    cache::dir().join("anime")
}

/// The episode and the audio in a file's name, such as `ep-12.5-sub.mp4`.
fn parse_name(name: &str) -> Option<(String, AudioMode)> {
    let (episode, mode) = name.strip_prefix("ep-")?.strip_suffix(".mp4")?.rsplit_once('-')?;
    let mode = match mode {
        "sub" => AudioMode::Sub,
        "dub" => AudioMode::Dub,
        // One that is still being fetched ends in `.part`.
        _ => return None,
    };
    Some((episode.to_string(), mode))
}

/// Every downloaded episode, by anime.
fn scan() -> Vec<StoredAnime> {
    let mut all = Vec::new();
    for entry in std::fs::read_dir(folder()).into_iter().flatten().flatten() {
        let Some(id) = entry.file_name().to_str().and_then(|n| n.parse::<i64>().ok()) else { continue };
        let mut episodes = Vec::new();
        for file in std::fs::read_dir(entry.path()).into_iter().flatten().flatten() {
            if let Some((episode, mode)) = file.file_name().to_str().and_then(parse_name) {
                let bytes = file.metadata().map_or(0, |m| m.len());
                episodes.push(StoredEpisode { episode, mode, bytes });
            }
        }
        if episodes.is_empty() {
            continue;
        }
        let number = |e: &StoredEpisode| e.episode.parse::<f64>().unwrap_or(f64::MAX);
        episodes.sort_by(|a, b| number(a).total_cmp(&number(b)).then(a.mode.label().cmp(b.mode.label())));
        let about = std::fs::read(entry.path().join(ABOUT)).ok();
        let title = about.and_then(|b| serde_json::from_slice(&b).ok());
        let title = title.unwrap_or_else(|| Title { id, title: format!("Anime {id}"), ..Default::default() });
        all.push(StoredAnime { title, episodes });
    }
    all.sort_by_cached_key(|a| (a.title.title.to_lowercase(), a.title.id));
    all
}

impl State {
    /// The episodes a choice in the download form means, without those that are downloaded or on
    /// their way.
    pub fn picked_episodes(&self, id: i64, pick: Pick) -> Vec<String> {
        let Some(catalog) = self.anime.catalog(id) else { return Vec::new() };
        let mode = self.settings.anime_mode;
        let seen = self.anime.entry(id).map_or(0, |w| w.seen);
        let ranges = match (pick, &self.picker) {
            (Pick::Numbers, Some(picker)) => parse_ranges(&picker.numbers.text.to_string()),
            _ => Vec::new(),
        };
        let wanted = |ep: &str| match pick {
            Pick::Everything => true,
            Pick::Unread | Pick::NextUnread(_) => !is_seen(ep, seen),
            Pick::Numbers => {
                ep.parse::<f64>().is_ok_and(|n| ranges.iter().any(|(a, b)| (*a..=*b).contains(&n)))
            }
        };
        let kept = Kept::of(id);
        let limit = if let Pick::NextUnread(n) = pick { n } else { usize::MAX };
        let missing = catalog.episodes.iter().filter(|ep| {
            wanted(ep) && !kept.has(ep, mode) && !self.anime.is_downloading(id, ep, mode)
        });
        missing.take(limit).cloned().collect()
    }

    /// Downloads episodes for offline playback, a few at a time and in the order given.
    pub fn download_episodes(&mut self, id: i64, episodes: Vec<String>) {
        let mode = self.settings.anime_mode;
        let show = self.anime.catalog(id).and_then(|c| c.show.as_ref()).map(|s| s.id.clone());
        let (Some(show), Some(title)) = (show, self.anime.title(id).map(brief)) else {
            self.say("Load the anime's episodes first");
            return;
        };
        let mut added = 0;
        for episode in episodes {
            if self.anime.is_downloading(id, &episode, mode) {
                continue;
            }
            // One that failed or was deleted since is asked for again.
            self.anime.jobs.retain(|j| !(j.title.id == id && j.episode == episode && j.mode == mode));
            let number = self.next_id();
            self.anime.jobs.push(EpisodeJob {
                number,
                title: title.clone(),
                show: show.clone(),
                episode,
                mode,
                status: EpisodeStatus::Waiting,
                stop: Arc::default(),
            });
            added += 1;
        }
        if added > 0 {
            self.say(format!("Downloading {} ({})", count(added, "episode"), mode.label()));
        }
        self.start_episode_downloads();
    }

    /// Starts waiting downloads while there is room for more.
    fn start_episode_downloads(&mut self) {
        let Some(handle) = self.handle.clone() else { return };
        loop {
            let fetching =
                self.anime.jobs.iter().filter(|j| matches!(j.status, EpisodeStatus::Fetching { .. })).count();
            if fetching >= AT_ONCE {
                return;
            }
            let Some(job) = self.anime.jobs.iter_mut().find(|j| j.status == EpisodeStatus::Waiting) else {
                return;
            };
            job.status = EpisodeStatus::Fetching { bytes: 0 };
            let (job, quality) = (job.clone(), self.settings.anime_quality.clone());
            let (number, handle) = (job.number, handle.clone());
            self.task(
                move |_| -> Result<(), String> {
                    let dest = episode_download_path(job.title.id, &job.episode, job.mode);
                    if let (Some(folder), Ok(about)) = (dest.parent(), serde_json::to_vec(&job.title)) {
                        cache::write_atomic(&folder.join(ABOUT), &about);
                    }
                    let media = miruro::media(&job.show, &job.episode, job.mode).map_err(|e| e.message)?;
                    let source = miruro::select_quality(&media.sources, &quality, job.mode)
                        .ok_or_else(|| "No playable stream found for download".to_string())?;
                    miruro::download_episode(source, &dest, &job.stop, |bytes| {
                        handle.update(move |s: &mut State, _: &mut Tx| {
                            if let Some(job) = s.anime.jobs.iter_mut().find(|j| j.number == number) {
                                job.status = EpisodeStatus::Fetching { bytes };
                            }
                        });
                    })
                },
                move |s, answer| s.episode_ended(number, answer),
            );
        }
    }

    fn episode_ended(&mut self, number: u64, answer: Result<(), String>) {
        // One that was cancelled is no longer there.
        if let Some(job) = self.anime.jobs.iter_mut().find(|j| j.number == number) {
            let episode = job.episode.clone();
            match answer {
                Ok(()) => {
                    job.status = EpisodeStatus::Done;
                    self.say(format!("Episode {episode} downloaded for offline watching"));
                }
                Err(e) => {
                    job.status = EpisodeStatus::Failed(e);
                    self.say(format!("Episode {episode} couldn't be downloaded"));
                }
            }
        }
        self.rescan_episodes();
        self.start_episode_downloads();
    }

    /// Stops a download, or takes one that ended out of the list.
    pub fn drop_episode_job(&mut self, number: u64) {
        self.drop_episode_jobs(|j| j.number == number);
    }

    pub fn drop_episode_jobs(&mut self, which: impl Fn(&EpisodeJob) -> bool) {
        self.anime.jobs.retain(|job| {
            let drop = which(job);
            if drop {
                job.stop.store(true, Ordering::Relaxed);
            }
            !drop
        });
        self.start_episode_downloads();
    }

    /// Tries failed downloads again: one of them, or all.
    pub fn retry_episodes(&mut self, number: Option<u64>) {
        for job in &mut self.anime.jobs {
            if matches!(job.status, EpisodeStatus::Failed(_)) && number.is_none_or(|n| n == job.number) {
                job.status = EpisodeStatus::Waiting;
            }
        }
        self.start_episode_downloads();
    }

    /// Puts a waiting download before the others.
    pub fn episode_first(&mut self, number: u64) {
        if let Some(at) = self.anime.jobs.iter().position(|j| j.number == number) {
            let job = self.anime.jobs.remove(at);
            let to = self.anime.jobs.iter().position(|j| j.status == EpisodeStatus::Waiting);
            self.anime.jobs.insert(to.unwrap_or(at).min(at), job);
        }
    }

    pub fn rescan_episodes(&mut self) {
        self.task(|_| scan(), |s, found| s.anime.stored = found);
    }

    /// Plays a downloaded episode, or any other, of an anime that may be in no list.
    pub fn play_episode_of(&mut self, title: Title, episode: String, mode: AudioMode) {
        let id = title.id;
        self.anime.details.entry(id).or_insert(title);
        let start = self.anime.place(id, &episode);
        self.watch_anime_episode_at(id, episode, mode, start);
    }

    pub fn delete_episodes(&mut self, id: i64, episodes: Vec<(String, AudioMode)>) {
        self.anime.jobs.retain(|j| {
            j.is_coming() || j.title.id != id || !episodes.iter().any(|(e, m)| *e == j.episode && *m == j.mode)
        });
        self.task(
            move |_| {
                let mut gone = 0;
                for (episode, mode) in &episodes {
                    let file = episode_download_path(id, episode, *mode);
                    if std::fs::remove_file(&file).is_ok() {
                        gone += 1;
                        let _ = std::fs::remove_file(file.with_extension("vtt"));
                    }
                }
                (gone, episodes.len())
            },
            |s, (gone, asked)| {
                s.rescan_episodes();
                s.say(if gone == asked {
                    format!("Deleted {}", count(gone, "episode"))
                } else {
                    format!("{} couldn't be deleted. Is it playing?", count(asked - gone, "episode"))
                });
            },
        );
    }
}

/// How many of the jobs are in each state: fetching, waiting, failed and done.
pub fn tally(jobs: &[EpisodeJob]) -> [usize; 4] {
    let mut n = HashMap::new();
    for job in jobs {
        let at = match job.status {
            EpisodeStatus::Fetching { .. } => 0,
            EpisodeStatus::Waiting => 1,
            EpisodeStatus::Failed(_) => 2,
            EpisodeStatus::Done => 3,
        };
        *n.entry(at).or_insert(0) += 1;
    }
    [0, 1, 2, 3].map(|at| n.get(&at).copied().unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::anime::MiruroCatalog;
    use crate::library::Picker;
    use crate::miruro::MiruroShow;
    use rune::TextEdit;

    #[test]
    fn episodes_are_picked_and_queued() {
        // An id no real title has, so that nothing of it is on the disk.
        let id = -77;
        let mut s = State::empty();
        s.anime.results = vec![Title { id, count: 12, ..Default::default() }];
        s.watch_episodes(id, 3);
        let episodes = (0..=12).map(|n| n.to_string()).collect();
        let show = Some(MiruroShow {
            id: "x".into(),
            anilist_id: None,
            mal_id: None,
            title: String::new(),
            sub_count: 0,
            dub_count: 0,
        });
        s.anime.catalogs.insert(id, MiruroCatalog { show, episodes, ..Default::default() });
        assert_eq!(s.picked_episodes(id, Pick::NextUnread(2)), ["4", "5"]);
        assert_eq!(s.picked_episodes(id, Pick::Unread).len(), 9);
        assert_eq!(s.picked_episodes(id, Pick::Everything).len(), 13);
        s.picker = Some(Picker { series: id, numbers: TextEdit::new("1-2, 11-") });
        assert_eq!(s.picked_episodes(id, Pick::Numbers), ["1", "2", "11", "12"]);

        s.download_episodes(id, s.picked_episodes(id, Pick::Unread));
        assert_eq!(tally(&s.anime.jobs), [0, 9, 0, 0]);
        assert!(s.picked_episodes(id, Pick::Unread).is_empty(), "what is on its way is left out");

        let last = s.anime.jobs[8].number;
        s.episode_first(last);
        assert_eq!(s.anime.jobs[0].episode, "12");
        s.episode_ended(last, Err("no".into()));
        assert_eq!(tally(&s.anime.jobs), [0, 8, 1, 0]);
        s.retry_episodes(None);
        let stop = Arc::clone(&s.anime.jobs[0].stop);
        s.drop_episode_job(last);
        assert!(stop.load(Ordering::Relaxed));
        assert_eq!(tally(&s.anime.jobs), [0, 8, 0, 0]);
    }

    #[test]
    fn files_say_what_they_are() {
        assert_eq!(parse_name("ep-12.5-dub.mp4"), Some(("12.5".into(), AudioMode::Dub)));
        assert_eq!(parse_name("ep-3-sub.part.mp4"), None);
        assert_eq!(parse_name("ep-3-sub.vtt"), None);
    }
}
