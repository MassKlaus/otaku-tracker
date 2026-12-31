//! The app's defaults, as the settings screen shows them.

use serde::{Deserialize, Serialize};

use crate::categories::Category;
use crate::download::DownloadConfig;
use crate::miruro::AudioMode;
use crate::store::ReadMode;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Appearance {
    #[default]
    System,
    Dark,
    Light,
}

/// How large a page is drawn: a share of what fits, or one image pixel to one of the screen's.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Zoom {
    Factor(f32),
    Original,
}

impl Default for Zoom {
    fn default() -> Self {
        Zoom::Factor(1.0)
    }
}

impl Zoom {
    const STOPS: [f32; 10] = [0.25, 0.5, 0.65, 0.8, 1.0, 1.25, 1.5, 1.75, 2.0, 3.0];

    pub fn step(self, by: i32) -> Self {
        let now = match self {
            Zoom::Original => 1.0,
            Zoom::Factor(z) => z,
        };
        let nearest = Self::STOPS
            .iter()
            .enumerate()
            .min_by(|a, b| (a.1 - now).abs().total_cmp(&(b.1 - now).abs()))
            .map_or(0, |(at, _)| at);
        let next = (nearest as i32 + by).clamp(0, Self::STOPS.len() as i32 - 1);
        Zoom::Factor(Self::STOPS[next as usize])
    }

    pub fn label(self) -> String {
        match self {
            Zoom::Original => "1:1".to_string(),
            Zoom::Factor(z) => format!("{:.0}%", z * 100.0),
        }
    }
}

/// Which half of a screen is shown, where it has one for each.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Side {
    #[default]
    Manga,
    Anime,
}

impl Side {
    pub const ALL: [Side; 2] = [Side::Manga, Side::Anime];

    pub fn label(self) -> &'static str {
        match self {
            Side::Manga => "Manga",
            Side::Anime => "Anime",
        }
    }
}

/// How the covers of the home screen and of the anime list are ordered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Order {
    /// What was read or watched last.
    #[default]
    Last,
    /// What has the newest chapter or episode.
    Updated,
}

impl Order {
    pub const ALL: [Order; 2] = [Order::Last, Order::Updated];

    pub fn label(self, side: Side) -> &'static str {
        match (self, side) {
            (Order::Last, Side::Manga) => "Last read",
            (Order::Last, Side::Anime) => "Last watched",
            (Order::Updated, _) => "Latest update",
        }
    }
}

/// How the library is ordered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LibrarySort {
    #[default]
    LastRead,
    Updated,
    Title,
    Unread,
    Added,
}

impl LibrarySort {
    pub const ALL: [LibrarySort; 5] = [
        LibrarySort::LastRead,
        LibrarySort::Updated,
        LibrarySort::Title,
        LibrarySort::Unread,
        LibrarySort::Added,
    ];

    pub fn label(self) -> &'static str {
        match self {
            LibrarySort::LastRead => "Last read",
            LibrarySort::Updated => "Latest update",
            LibrarySort::Title => "Title",
            LibrarySort::Unread => "Most unread",
            LibrarySort::Added => "Last added",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub appearance: Appearance,
    /// The side of the home screen that was open last.
    pub home: Side,
    /// The same for the downloads.
    pub downloads: Side,
    /// The layout a series opens in until another is picked for it.
    pub mode: ReadMode,
    pub zoom: Zoom,
    /// How fast the auto-scroll is, from 1 on (see `auto_scroll::SPEEDS`).
    pub scroll_speed: usize,
    #[serde(alias = "page_concurrency")]
    pub pages_at_once: usize,
    #[serde(alias = "chapter_concurrency")]
    pub chapters_at_once: usize,
    #[serde(alias = "max_retries")]
    pub retries: usize,
    #[serde(alias = "polite_delay_ms")]
    pub delay_ms: u64,
    /// Chapters to download ahead while reading.
    #[serde(alias = "auto_download_ahead")]
    pub download_ahead: usize,
    pub read_cache_days: u32,
    /// Delete a downloaded chapter once the next one is opened.
    pub auto_delete_read: bool,
    /// The sources searched first and shown on top.
    pub pinned: Vec<String>,
    /// The languages of the sources to show; none means all.
    pub languages: Vec<String>,
    pub adult: bool,
    /// Look for new chapters when the app starts.
    pub check_updates: bool,
    pub checked_at: u64,
    pub episodes_checked_at: u64,
    pub sort: LibrarySort,
    /// The order of both sides of the home screen.
    pub home_order: Order,
    /// The order of the anime list.
    pub anime_order: Order,
    pub newest_first: bool,
    pub searches: Vec<String>,
    /// The library's shelves besides the ones that come with the app.
    pub categories: Vec<Category>,
    /// Make a backup once a day.
    pub backups: bool,
    /// Where backups go; empty means beside the app's data.
    pub backup_folder: String,
    /// Preferred anime audio track (Sub or Dub).
    pub anime_mode: AudioMode,
    /// Preferred anime stream quality ("best", "1080p", "720p", "480p", "360p", "worst").
    pub anime_quality: String,
    /// Maximum decoded video height in the built-in player (720 or 1080).
    pub anime_max_height: u32,
    /// Automatically skip anime intros and outros when skip times are available.
    pub anime_auto_skip: bool,
    /// Automatically advance to the next episode when the current one finishes.
    pub anime_auto_next: bool,
    /// Start episodes with subtitles enabled by default.
    pub anime_subtitles: bool,
    /// Subtitle font size in pixels (14, 18, 22, 26).
    pub anime_sub_size: f32,
    /// Subtitle timing offset in seconds (-5.0 to +5.0).
    pub anime_sub_offset: f64,
    /// Subtitle background style (0 = Minimal, 1 = Dim box, 2 = Solid box).
    pub anime_sub_bg: u8,
    /// Subtitle vertical position (0 = Low, 1 = Normal, 2 = High).
    pub anime_sub_pos: u8,
    /// Playback speed multiplier (0.5 to 2.0).
    pub anime_speed: f32,
    /// Fill/crop video to window instead of letterboxing.
    pub anime_fill: bool,
    /// Dynamic loudness normalization (night mode) for anime audio.
    pub anime_night_mode: bool,
    /// Show live playback & A/V sync stats overlay in the player.
    pub anime_stats: bool,
    /// How many seconds Left/Right arrow keys seek in the anime player.
    pub anime_seek_secs: u32,
    /// Integrate anime playback with Windows System Media Transport Controls (F8, media keys, overlay).
    pub anime_media_controls: bool,
    /// Built-in anime player volume (0.0 to 2.0, supporting up to 200% boost).
    pub anime_volume: f32,
    /// Check GitHub Releases on bootup and download changed components automatically.
    pub auto_update: bool,
}

/// English sources that read well from start to end when they were last tried (see
/// `scripts/survey.py`).
pub const FIRST_PINNED: [&str; 10] = [
    "MANGADEX",
    "WEEBCENTRAL",
    "DEMONICSCANS",
    "ASURASCANS",
    "MANGAPILL",
    "ATSUMOE",
    "MANGAKATANA",
    "FLAMECOMICS",
    "WEBTOONS_EN",
    "BATCAVE",
];

impl Default for Settings {
    fn default() -> Self {
        Settings {
            appearance: Appearance::System,
            home: Side::default(),
            downloads: Side::default(),
            mode: ReadMode::Webtoon,
            zoom: Zoom::default(),
            scroll_speed: 4,
            pages_at_once: 4,
            chapters_at_once: 1,
            retries: 3,
            delay_ms: 0,
            download_ahead: 0,
            read_cache_days: 7,
            auto_delete_read: false,
            pinned: FIRST_PINNED.iter().map(ToString::to_string).collect(),
            languages: vec!["en".to_string()],
            adult: false,
            check_updates: true,
            checked_at: 0,
            episodes_checked_at: 0,
            sort: LibrarySort::LastRead,
            home_order: Order::default(),
            anime_order: Order::default(),
            newest_first: true,
            searches: Vec::new(),
            categories: Vec::new(),
            backups: true,
            backup_folder: String::new(),
            anime_mode: AudioMode::Sub,
            anime_quality: "best".to_string(),
            anime_max_height: 1080,
            anime_auto_skip: false,
            anime_auto_next: true,
            anime_subtitles: true,
            anime_sub_size: 18.0,
            anime_sub_offset: 0.0,
            anime_sub_bg: 1,
            anime_sub_pos: 1,
            anime_speed: 1.0,
            anime_fill: false,
            anime_night_mode: false,
            anime_stats: false,
            anime_seek_secs: 5,
            anime_media_controls: true,
            anime_volume: 1.0,
            auto_update: true,
        }
    }
}

impl Settings {
    pub fn download_config(&self) -> DownloadConfig {
        DownloadConfig {
            pages_at_once: self.pages_at_once.clamp(1, 8),
            chapters_at_once: self.chapters_at_once.clamp(1, 2),
            retries: self.retries.clamp(1, 5),
            delay_ms: self.delay_ms,
        }
    }

    pub fn is_pinned(&self, source: &str) -> bool {
        self.pinned.iter().any(|p| p == source)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_of_the_first_version_are_understood() {
        let old = r#"{"appearance":"Dark","mode":"Manga","download_count":5,"max_retries":5}"#;
        let settings: Settings = serde_json::from_str(old).unwrap();
        assert_eq!((settings.appearance, settings.mode), (Appearance::Dark, ReadMode::Manga));
        assert_eq!(settings.retries, 5);
        assert_eq!(settings.pinned.len(), FIRST_PINNED.len());
    }

    #[test]
    fn zoom_moves_between_stops() {
        assert_eq!(Zoom::Factor(1.0).step(1), Zoom::Factor(1.25));
        assert_eq!(Zoom::Original.step(-1), Zoom::Factor(0.8));
        assert_eq!(Zoom::Factor(3.0).step(1), Zoom::Factor(3.0));
    }
}
