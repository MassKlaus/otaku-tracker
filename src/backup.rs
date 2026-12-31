//! Copies of what the app remembers: made by itself once a day, before anything that changes a
//! lot, or when asked, and put back from a file.
//!
//! A backup is a zip of the files in the data folder. Downloads, plugins and pages aren't in it.

use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use rune::LocalTime;
use serde::de::DeserializeOwned;

use crate::anime::{Places, Watched};
use crate::app::{Act, State};
use crate::cache::{self, now_ms};
use crate::library::count;
use crate::music;
use crate::settings::Settings;
use crate::stats::Log;
use crate::store::{self, Record};
use crate::suggest::Suggestions;

/// The file that tells a backup of this app from any other zip.
pub const MARK: &str = "otaku-tracker.json";
const LISTS: [&str; 6] =
    ["settings.json", "music.json", "anime.json", "episodes.json", "log.json", "suggestions.json"];
/// No file in a backup is near this size.
const MOST: u64 = 256 * 1024 * 1024;

/// What a backup is made for, which decides its name and how many are kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    Daily,
    /// Something is about to change a lot at once.
    Change,
    Asked,
}

impl Why {
    fn prefix(self) -> &'static str {
        match self {
            Why::Daily => "daily",
            Why::Change => "before-change",
            Why::Asked => "otaku",
        }
    }

    /// Those that were asked for are never thrown away.
    fn kept(self) -> usize {
        match self {
            Why::Daily => 14,
            Why::Change => 5,
            Why::Asked => usize::MAX,
        }
    }
}

/// What a backup holds.
pub struct Saved {
    pub records: Vec<Record>,
    pub settings: Option<Settings>,
    pub music: Option<music::Saved>,
    pub anime: Option<Vec<Watched>>,
    pub places: Option<Places>,
    pub log: Option<Log>,
    pub suggestions: Option<Suggestions>,
    /// The pictures of the bookmarks, by the names of their files.
    pub pictures: Vec<(String, Vec<u8>)>,
    /// Custom series covers, by the names of their files.
    pub covers: Vec<(String, Vec<u8>)>,
}

/// Writes a backup and throws away the oldest of its sort. Gives the name of the file.
fn write(data: &Path, folder: &Path, why: Why, stamp: &str) -> Result<String, String> {
    let failed = |e: std::io::Error| format!("The backup couldn't be made: {e}");
    std::fs::create_dir_all(folder).map_err(failed)?;
    let name = format!("{}-{stamp}.zip", why.prefix());
    // Under another name until it is whole, so a half of one never passes for a backup.
    let unfinished = folder.join(format!("{name}.part"));
    let made = pack(data, &unfinished).and_then(|()| std::fs::rename(&unfinished, folder.join(&name)));
    if let Err(e) = made {
        let _ = std::fs::remove_file(&unfinished);
        return Err(failed(e));
    }
    let ours = made_for(folder, why);
    for old in ours.iter().take(ours.len().saturating_sub(why.kept())) {
        let _ = std::fs::remove_file(folder.join(old));
    }
    Ok(name)
}

fn pack(data: &Path, to: &Path) -> std::io::Result<()> {
    let mut zip = zip::ZipWriter::new(File::create(to)?);
    let options = zip::write::SimpleFileOptions::default();
    zip.start_file(MARK, options)?;
    write!(zip, "{{\"version\":1,\"made\":{}}}", now_ms())?;
    for name in LISTS {
        if let Ok(bytes) = std::fs::read(data.join(name)) {
            zip.start_file(name, options)?;
            zip.write_all(&bytes)?;
        }
    }
    for file in std::fs::read_dir(data.join("library")).into_iter().flatten().flatten() {
        let name = file.file_name().to_string_lossy().into_owned();
        if name.ends_with(".json") {
            zip.start_file(format!("library/{name}"), options)?;
            zip.write_all(&std::fs::read(file.path())?)?;
        }
    }
    for file in std::fs::read_dir(data.join("marks")).into_iter().flatten().flatten() {
        let name = file.file_name().to_string_lossy().into_owned();
        if is_picture(&name) {
            zip.start_file(format!("marks/{name}"), options)?;
            zip.write_all(&std::fs::read(file.path())?)?;
        }
    }
    for file in std::fs::read_dir(data.join("covers")).into_iter().flatten().flatten() {
        let name = file.file_name().to_string_lossy().into_owned();
        if is_cover_picture(&name) {
            zip.start_file(format!("covers/{name}"), options)?;
            zip.write_all(&std::fs::read(file.path())?)?;
        }
    }
    zip.finish()?.sync_all()
}

/// Whether this is what the app calls a bookmark's picture, which leaves no room for a path.
fn is_picture(name: &str) -> bool {
    name.strip_suffix(".jpg").is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
}

/// Whether this is a series' custom cover file (`<i64>.jpg`), which may have a leading `-`.
fn is_cover_picture(name: &str) -> bool {
    name.strip_suffix(".jpg").is_some_and(|id| {
        let digits = id.strip_prefix('-').unwrap_or(id);
        !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
    })
}

/// The backups of one sort in a folder, oldest first. Only names this app gives are listed.
fn made_for(folder: &Path, why: Why) -> Vec<String> {
    let start = format!("{}-", why.prefix());
    let files = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let names = files.map(|f| f.file_name().to_string_lossy().into_owned());
    let stamp = |name: &str| {
        let middle = name.strip_prefix(&start).and_then(|rest| rest.strip_suffix(".zip"));
        middle.is_some_and(|m| m.len() >= 10 && m.chars().all(|c| c.is_ascii_digit() || c == '-'))
    };
    let mut names: Vec<String> = names.filter(|name| stamp(name)).collect();
    names.sort();
    names
}

/// Reads a whole backup. One with a damaged file is refused rather than put back in part.
pub fn read(path: &Path) -> Result<Saved, String> {
    let file = File::open(path).map_err(|e| format!("The backup can't be opened: {e}"))?;
    let other = "This isn't a backup of Otaku Tracker".to_string();
    let mut zip = zip::ZipArchive::new(file).map_err(|_| other.clone())?;
    if zip.by_name(MARK).is_err() {
        return Err(other);
    }
    let mut saved = Saved {
        records: Vec::new(),
        settings: None,
        music: None,
        anime: None,
        places: None,
        log: None,
        suggestions: None,
        pictures: Vec::new(),
        covers: Vec::new(),
    };
    for at in 0..zip.len() {
        let damaged = |_| "The backup is damaged".to_string();
        let mut entry = zip.by_index(at).map_err(|_| "The backup is damaged".to_string())?;
        let name = entry.name().map_err(|_| "The backup is damaged".to_string())?.into_owned();
        let mut bytes = Vec::new();
        entry.by_ref().take(MOST).read_to_end(&mut bytes).map_err(damaged)?;
        match name.as_str() {
            "settings.json" => saved.settings = Some(parse(&bytes)?),
            "music.json" => saved.music = Some(parse(&bytes)?),
            "anime.json" => saved.anime = Some(parse(&bytes)?),
            "episodes.json" => saved.places = Some(parse(&bytes)?),
            "log.json" => saved.log = Some(parse(&bytes)?),
            "suggestions.json" => saved.suggestions = Some(parse(&bytes)?),
            name if name.strip_prefix("marks/").is_some_and(is_picture) => {
                saved.pictures.push((name["marks/".len()..].to_string(), bytes));
            }
            name if name.strip_prefix("covers/").is_some_and(is_cover_picture) => {
                saved.covers.push((name["covers/".len()..].to_string(), bytes));
            }
            name if name.starts_with("library/") => saved.records.push(parse(&bytes)?),
            _ => {}
        }
    }
    Ok(saved)
}

fn parse<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, String> {
    serde_json::from_slice(bytes).map_err(|_| "The backup is damaged".to_string())
}

impl State {
    pub fn backup_folder(&self) -> PathBuf {
        match self.settings.backup_folder.as_str() {
            "" => store::base().join("backups"),
            folder => PathBuf::from(folder),
        }
    }

    /// The work of making a backup of how things are now, for another thread.
    pub fn backup_job(&self, why: Why) -> impl FnOnce() -> Result<String, String> + Send + 'static {
        self.store.flush();
        let t = LocalTime::at(now_ms() as i64);
        let mut stamp = format!("{:04}-{:02}-{:02}", t.year, t.month, t.day);
        if why != Why::Daily {
            stamp += &format!("-{:02}{:02}{:02}", t.hour, t.minute, t.second);
        }
        let (data, folder) = (store::data_dir(), self.backup_folder());
        move || write(&data, &folder, why, &stamp)
    }

    pub fn back_up(&mut self, why: Why) {
        let job = self.backup_job(why);
        self.task(move |_| job(), move |s, answer| match answer {
            Ok(name) => {
                if why == Why::Asked {
                    s.say(format!("Saved {name}"));
                }
                s.last_backup = Some(name);
            }
            Err(why) => s.say(why),
        });
    }

    /// Makes today's backup, unless there is one.
    pub fn back_up_if_due(&mut self) {
        let made = made_for(&self.backup_folder(), Why::Daily);
        self.last_backup = made.last().cloned();
        let t = LocalTime::at(now_ms() as i64);
        let today = format!("daily-{:04}-{:02}-{:02}.zip", t.year, t.month, t.day);
        // An empty library is nothing to keep, and must not push out the backups of a full one.
        let anything = self.records.values().any(Record::is_kept);
        if self.settings.backups && anything && !made.contains(&today) {
            self.back_up(Why::Daily);
        }
    }

    pub fn ask_restore(&mut self, path: PathBuf) {
        self.task(move |_| read(&path), |s, answer| match answer {
            Ok(saved) => s.restore_read(saved),
            Err(why) => s.say(why),
        });
    }

    pub fn restore_read(&mut self, saved: Saved) {
        let there = count(saved.records.len(), "series");
        let here = count(self.records.values().filter(|r| r.is_kept()).count(), "series");
        self.restoring = Some(saved);
        self.ask(
            "Go back to this backup?",
            format!(
                "It has {there}, and takes the place of the {here} here, with your history, playlists, anime \
                 list and settings. Downloads stay. How things are now is backed up first."
            ),
            "Restore",
            Act::Restore,
        );
    }

    /// Puts the backup in place that was asked about, once how things are is safe.
    pub fn restore(&mut self) {
        let Some(saved) = self.restoring.take() else { return };
        let job = self.backup_job(Why::Change);
        self.task(move |_| job(), move |s, answer| match answer {
            Ok(_) => s.put_back(saved),
            Err(why) => s.say(format!("Nothing was changed. {why}")),
        });
    }

    pub fn put_back(&mut self, saved: Saved) {
        if self.reading.is_some() {
            self.close_reader();
        }
        // Emptied first, so that what isn't in the backup goes from the disk too.
        for (_, record) in std::mem::take(&mut self.records) {
            self.store.save_record(&Record::new(record.manga));
        }
        for record in saved.records {
            self.store.save_record(&record);
            self.records.insert(record.manga.id, record);
        }
        if let Some(settings) = saved.settings {
            // The folder of another computer may not be here.
            let folder = std::mem::take(&mut self.settings.backup_folder);
            self.settings = Settings { backup_folder: folder, ..settings };
            self.save_settings();
        }
        if let Some(music) = saved.music {
            self.replace_music(music);
        }
        if let Some(list) = saved.anime {
            self.anime.list = list;
            self.store.save("anime.json", &self.anime.list);
        }
        if let Some(places) = saved.places {
            self.anime.places = places;
            self.store.save("episodes.json", &self.anime.places);
        }
        // Older backups have neither; then what is here stays.
        if let Some(log) = saved.log {
            self.log = log;
            self.save_log();
        }
        if let Some(suggestions) = saved.suggestions {
            self.suggestions = suggestions;
            self.store.save("suggestions.json", &self.suggestions);
        }
        let pictures = saved.pictures;
        let covers = saved.covers;
        self.task(
            move |_| {
                let folder = store::data_dir().join("marks");
                pictures.iter().for_each(|(name, bytes)| cache::write_atomic(&folder.join(name), bytes));
                let covers_dir = store::data_dir().join("covers");
                covers.iter().for_each(|(name, bytes)| cache::write_atomic(&covers_dir.join(name), bytes));
            },
            |s, ()| s.images.retry_missing(),
        );
        self.shelf = None;
        self.selection = None;
        self.tab(crate::app::Screen::Home);
        self.say("Restored the backup");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Manga;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("otaku-backup-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("library")).unwrap();
        dir
    }

    fn series(id: i64) -> Record {
        Record { in_library: true, ..Record::new(Manga { id, title: format!("S{id}"), ..Default::default() }) }
    }

    #[test]
    fn what_was_backed_up_comes_back() {
        let data = folder("data");
        std::fs::write(data.join("library/-5.json"), serde_json::to_vec(&series(-5)).unwrap()).unwrap();
        let settings = Settings { adult: true, backup_folder: "Z:/gone".into(), ..Default::default() };
        std::fs::write(data.join("settings.json"), serde_json::to_vec(&settings).unwrap()).unwrap();
        std::fs::create_dir_all(data.join("marks")).unwrap();
        std::fs::write(data.join("marks/77.jpg"), "a picture").unwrap();
        std::fs::write(data.join("marks/other.jpg"), "not ours").unwrap();
        std::fs::create_dir_all(data.join("covers")).unwrap();
        std::fs::write(data.join("covers/-5.jpg"), "custom cover").unwrap();
        std::fs::write(data.join("covers/bad.jpg"), "not ours").unwrap();
        std::fs::write(data.join("log.json"), r#"{"days":{"20816":{"chapters":3,"ms":5}}}"#).unwrap();
        let name = write(&data, &data.join("backups"), Why::Asked, "2026-01-02-030405").unwrap();
        let saved = read(&data.join("backups").join(name)).unwrap();
        let mut s = State::empty();
        s.records.insert(9, series(9));
        s.restore_read(saved);
        assert_eq!(s.confirm.as_ref().unwrap().act, Act::Restore);
        let saved = s.restoring.take().unwrap();
        assert_eq!(saved.pictures, [("77.jpg".to_string(), b"a picture".to_vec())]);
        assert_eq!(saved.covers, [("-5.jpg".to_string(), b"custom cover".to_vec())]);
        s.put_back(saved);
        assert_eq!(s.log.days[&20_816].chapters, 3);
        assert_eq!(s.records.keys().collect::<Vec<_>>(), [&-5]);
        assert!(s.settings.adult && s.settings.backup_folder.is_empty());
    }

    #[test]
    fn only_the_newest_daily_ones_are_kept() {
        let data = folder("many");
        let to = data.join("backups");
        std::fs::create_dir_all(&to).unwrap();
        std::fs::write(to.join("daily-photos.zip"), "mine").unwrap();
        write(&data, &to, Why::Asked, "2020-01-01-000000").unwrap();
        for day in 1..=20 {
            write(&data, &to, Why::Daily, &format!("2026-01-{day:02}")).unwrap();
        }
        let left = made_for(&to, Why::Daily);
        assert_eq!((left.len(), left[0].as_str()), (14, "daily-2026-01-07.zip"));
        assert!(to.join("daily-photos.zip").exists(), "files of others are left alone");
        assert_eq!(made_for(&to, Why::Asked).len(), 1);
    }

    #[test]
    fn other_and_damaged_files_are_refused() {
        let data = folder("bad");
        std::fs::write(data.join("a.zip"), "not a zip").unwrap();
        assert!(read(&data.join("a.zip")).is_err());
        std::fs::write(data.join("library/1.json"), "{broken").unwrap();
        let name = write(&data, &data, Why::Asked, "2026-01-02-030405").unwrap();
        assert!(read(&data.join(name)).is_err());
    }
}
