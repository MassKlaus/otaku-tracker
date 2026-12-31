//! Made-up states to draw each screen from, without a disk or a network:
//! `cargo run -- --snap out.png --scene library`.

use rune::TextEdit;

use crate::anilist::{Link, Medium, Title};
use crate::anime::{MiruroCatalog, Watch, Watched};
use crate::app::{Engine, Screen, State};
use crate::bridge::{Filters, Query, Trouble};
use crate::browse::{Alternatives, Hits, Match, Search};
use crate::cache::{self, CachedChapter, ChapterPage, now_ms};
use crate::library::Picker;
use crate::settings::{LibrarySort, Order, Side};
use crate::episodes::{EpisodeJob, EpisodeStatus, StoredAnime, StoredEpisode};
use crate::miruro::AudioMode;
use crate::marks::Mark;
use crate::stats::{Day, day_of};
use crate::suggest::Suggestion;
use crate::audio::SongInfo;
use crate::music::{Kind, Playlist};
use crate::model::{Chapter, Manga, SourceInfo, Tag};
use crate::reader::{self, Start};
use crate::store::{Place, ReadMode, Record, Shelf};

type Scene = (&'static str, fn(&mut State));

pub const ALL: &[Scene] = &[
    ("home", |s| filled(s)),
    ("home-anime", |s| {
        filled(s);
        s.settings.home = Side::Anime;
    }),
    ("home-anime-new", |s| {
        filled(s);
        s.settings.home = Side::Anime;
        s.anime.list.clear();
    }),
    ("home-new", |s| s.engine = Engine::Ready),
    ("light", light),
    ("library", |s| at(s, Screen::Library)),
    ("browse", |s| at(s, Screen::Browse)),
    ("results", results),
    ("sources", |s| at(s, Screen::Sources)),
    ("source", source),
    ("source-trouble", source_trouble),
    ("series", series),
    ("series-select", series_select),
    ("picker", picker),
    ("alternatives", alternatives),
    ("anime", |s| at(s, Screen::Anime)),
    ("title", title),
    ("title-download", |s| {
        title(s);
        s.picker = Some(Picker { series: 300, numbers: TextEdit::new("20-25") });
        s.anime.jobs.push(episode_job(9, EpisodeStatus::Fetching { bytes: 40 << 20 }));
    }),
    ("history", |s| at(s, Screen::History)),
    ("marks", marks),
    ("note", |s| {
        marks(s);
        s.open_note(1, 1);
    }),
    ("stats", |s| at(s, Screen::Stats)),
    ("stats-new", |s| at_only(s, Screen::Stats)),
    ("downloads", downloads),
    ("downloads-anime", downloads_anime),
    ("home-updated", |s| updated_first(s, Screen::Home, Side::Manga)),
    ("home-anime-updated", |s| updated_first(s, Screen::Home, Side::Anime)),
    ("library-updated", |s| updated_first(s, Screen::Library, Side::Manga)),
    ("anime-updated", |s| updated_first(s, Screen::Anime, Side::Anime)),
    ("confirm", confirm),
    ("music", music),
    ("music-series", music_series),
    ("music-genres", |s| {
        music(s);
        s.show_playlist(2);
        s.pick_genres(crate::genres::Of::Playlist(2));
    }),
    ("music-genre-list", |s| {
        music(s);
        s.show_playlist(2);
    }),
    ("floating", floating),
    ("floating-reader", |s| {
        reading(s, ReadMode::Webtoon);
        playlists(s);
    }),
    ("music-empty", |s| at(s, Screen::Music)),
    ("reader-music", reader_music),
    ("settings", |s| at(s, Screen::Settings)),
    ("home-add", |s| not_kept(s, Screen::Home)),
    ("history-add", |s| not_kept(s, Screen::History)),
    ("reader", |s| reading(s, ReadMode::Webtoon)),
    ("reader-auto", |s| {
        reading(s, ReadMode::Webtoon);
        s.toggle_mark();
        s.toggle_auto();
        s.note = None;
        s.reader_bars = true;
    }),
    ("reader-pairs", |s| reading(s, ReadMode::MangaPairs)),
    ("reader-spaced", |s| {
        reading(s, ReadMode::Spaced);
        s.layouts = true;
    }),
    ("categories", |s| {
        at(s, Screen::Library);
        s.shelf_for("Night reads");
        s.shelf_for("With a friend");
        s.set_shelf(3, Some(crate::store::Shelf::Own(1)));
        s.shelf = Some(crate::store::Shelf::Own(1));
    }),
    ("category-new", |s| {
        at(s, Screen::Library);
        s.name_category(None, None);
    }),
    ("reader-manga", |s| reading(s, ReadMode::Manga)),
    ("reader-end", reader_end),
    ("reader-flow", reader_flow),
    ("reader-trouble", reader_trouble),
];

const TITLES: [&str; 14] = [
    "The Lighthouse Keeper's Apprentice",
    "Iron Orchid",
    "Return of the Paper Knight",
    "My Neighbour Is a Retired Demon King",
    "Saltwater",
    "Level Zero Gardener",
    "The Cartographer of Lost Stairs",
    "Nine Tailed Courier",
    "Midnight Ramen Club",
    "Glass Dragon",
    "A Quiet Kind of Thunder",
    "Tower of Borrowed Names",
    "Second Life of a Swordsmith",
    "Hollow Crown Academy",
];

fn manga(n: usize) -> Manga {
    let id = n as i64 + 1;
    let hour = 3_600_000;
    let chapters = (1..=(40 + n as i64 * 7))
        .map(|c| Chapter {
            id: id * 10_000 + c,
            number: c as f64,
            title: if c % 5 == 0 { format!("The Long Way Down, Part {}", c / 5) } else { String::new() },
            url: format!("https://example.test/{id}/{c}"),
            scanlator: "Example Scans".into(),
            date: now_ms() as i64 - (40 + n as i64 * 7 - c) * 80 * hour,
            ..Default::default()
        })
        .collect();
    Manga {
        id,
        source: ["MANGADEX", "WEEBCENTRAL", "DEMONICSCANS"][n % 3].into(),
        title: TITLES[n % TITLES.len()].into(),
        alt_titles: vec!["Another Name for It".into(), "Its Name in Romaji".into()],
        url: format!("/{id}"),
        public_url: format!("https://example.test/{id}"),
        state: if n % 4 == 3 { "FINISHED" } else { "ONGOING" }.into(),
        authors: vec!["Example Author".into()],
        tags: ["Action", "Adventure", "Drama", "Fantasy", "Mystery"]
            .iter()
            .map(|t| Tag { title: (*t).into(), key: t.to_lowercase() })
            .collect(),
        description: "When the old keeper vanishes, his apprentice learns that the light was never \
                      meant for ships. Something under the harbour has been following it home, and \
                      tonight it is close enough to read the name on the door."
            .into(),
        chapters,
        ..Default::default()
    }
}

fn source_info(name: &str, title: &str, domain: &str, kind: &str) -> SourceInfo {
    SourceInfo {
        name: name.into(),
        title: title.into(),
        locale: "en".into(),
        kind: kind.into(),
        broken: false,
        domain: domain.into(),
    }
}

/// Some of what was read isn't in the library.
fn not_kept(s: &mut State, screen: Screen) {
    at(s, screen);
    let ids: Vec<i64> = s.history().iter().take(3).map(|r| r.manga.id).collect();
    ids.iter().for_each(|id| s.records.get_mut(id).unwrap().in_library = false);
}

/// A library that has been in use for a while.
fn filled(s: &mut State) {
    s.engine = Engine::Ready;
    s.sources = vec![
        source_info("MANGADEX", "MangaDex", "mangadex.org", "MANGA"),
        source_info("WEEBCENTRAL", "Weeb Central", "weebcentral.com", "MANGA"),
        source_info("DEMONICSCANS", "DemonicScans", "demonicscans.org", "MANHWA"),
        source_info("ASURASCANS", "AsuraComic", "asuracomic.net", "MANHWA"),
        source_info("WEBTOONS_EN", "Webtoons.com", "webtoons.com", "MANHWA"),
        source_info("BATCAVE", "BatCave", "batcave.biz", "COMICS"),
        source_info("ZZZ", "Some Other Source", "example.test", "MANGA"),
    ];
    s.health.insert("ASURASCANS".into(), "protected".into());
    s.settings.searches = vec!["paper knight".into(), "glass dragon".into()];
    for n in 0..12 {
        let mut r = Record::new(manga(n));
        r.in_library = true;
        r.shelf = [Shelf::Reading, Shelf::Reading, Shelf::Planned, Shelf::Finished][n % 4];
        r.fetched = now_ms();
        r.added = now_ms() - n as u64 * 86_400_000;
        let reached = 12 + n;
        if n < 8 {
            r.read = r.manga.chapters[..reached].iter().map(|c| c.id).collect();
            let c = &r.manga.chapters[reached];
            r.last = Some(Place {
                chapter: c.id,
                label: c.label(),
                number: c.number,
                page: 11,
                pages: 34,
                within: 0.3,
                done: n % 3 == 2,
                at: now_ms() - n as u64 * 31_000_000 - 1_200_000,
            });
        }
        if n % 5 == 1 {
            r.fresh = r.manga.chapters.iter().rev().take(2).map(|c| c.id).collect();
        }
        s.records.insert(r.manga.id, r);
    }
    s.popular = (0..12).map(|n| a_title(100 + n, Medium::Manga)).collect();
    let because = |n: usize| manga(n % 3).title;
    s.suggestions.list = (0..12)
        .map(|n| Suggestion { title: a_title(400 + n, Medium::Manga), because: because(n as usize) })
        .collect();
    s.suggestions.at = now_ms();
    let today = day_of(now_ms());
    for back in (0..80).filter(|n| n % 9 != 5) {
        let chapters = (back * 7 % 5 + back % 3) as u32;
        s.log.days.insert(today - back, Day { chapters, ms: u64::from(chapters) * 540_000 });
    }
    s.anime.results = (0..14).map(|n| a_title(200 + n, Medium::Anime)).collect();
    s.anime.list = (0..4)
        .map(|n| Watched {
            title: a_title(300 + n, Medium::Anime),
            state: if n < 3 { Watch::Watching } else { Watch::Planned },
            seen: n as u32 * 3,
            at: now_ms() - n as u64,
            fresh: u32::from(n == 1) * 2,
            ..Default::default()
        })
        .collect();
}

fn marks(s: &mut State) {
    at(s, Screen::Marks);
    for (n, note) in ["The harbour at night. Best page so far", "", "", "He knew all along!", ""].iter().enumerate() {
        let record = s.records.get_mut(&(n as i64 % 3 + 1)).expect("the first series are there");
        let chapter = record.manga.chapters[n * 2].clone();
        record.marks.push(Mark {
            id: n as u64 + 1,
            chapter: chapter.id,
            label: chapter.label(),
            number: chapter.number,
            page: n * 3,
            within: 0.0,
            note: (*note).into(),
        });
    }
}

fn at_only(s: &mut State, screen: Screen) {
    s.engine = Engine::Ready;
    s.screen = screen;
}

fn a_title(id: i64, medium: Medium) -> Title {
    let title = TITLES[id as usize % TITLES.len()].to_string();
    Title {
        id,
        medium,
        names: vec![title.clone()],
        title,
        format: if medium == Medium::Anime { "TV" } else { "MANGA" }.into(),
        country: if id % 2 == 0 { "KR" } else { "JP" }.into(),
        status: if id % 3 == 0 { "FINISHED" } else { "RELEASING" }.into(),
        count: if medium == Medium::Anime { 12 } else { 0 },
        year: 2024,
        score: 82,
        genres: vec!["Action".into(), "Fantasy".into()],
        ..Default::default()
    }
}

fn at(s: &mut State, screen: Screen) {
    filled(s);
    s.screen = screen;
}

/// Two playlists, one of them on.
fn playlists(s: &mut State) {
    const SONGS: [(&str, &str, f64); 9] = [
        ("Lanterns on the Water", "Northern Pier", 214.0),
        ("Slow Rain, Warm Kitchen", "June Okabe", 187.0),
        ("The Long Stairs", "Northern Pier", 301.0),
        ("Paper Boats", "Marlow and the Tide", 244.0),
        ("Night Bus", "", 176.0),
        ("Third Floor, No Lift", "Quiet Machines", 263.0),
        ("Harbour Lights", "Northern Pier", 229.0),
        ("A Field Before Snow", "Ines Valdr", 338.0),
        ("Last Page", "Quiet Machines", 205.0),
    ];
    let songs: Vec<String> = SONGS.iter().map(|(title, ..)| format!("C:/Music/{title}.flac")).collect();
    for (path, (title, artist, seconds)) in songs.iter().zip(SONGS) {
        let info = SongInfo { title: title.into(), artist: artist.into(), seconds, ..Default::default() };
        s.music.saved.songs.insert(path.clone(), info);
    }
    let calm = Playlist {
        id: 1,
        name: "Calm evenings".into(),
        kinds: vec![Kind::Manga],
        blend: 4.0,
        songs: songs.clone(),
        ..Default::default()
    };
    let fight = Playlist {
        id: 2,
        name: "Fight scenes".into(),
        kinds: vec![Kind::Manhwa],
        genres: vec!["action".into(), "martial arts".into()],
        songs: songs[3..].to_vec(),
        ..Default::default()
    };
    s.music.saved.playlists = vec![calm, fight];
    s.show_playlist(1);
    s.play_song(1, Some(songs[2].clone()), 97.0);
}

fn music(s: &mut State) {
    at(s, Screen::Music);
    playlists(s);
}

/// Picking the series of a playlist.
fn music_series(s: &mut State) {
    music(s);
    s.choose_music(2, Some(1));
    s.music.picking = true;
}

fn floating(s: &mut State) {
    at(s, Screen::Home);
    playlists(s);
}

fn reader_music(s: &mut State) {
    reading(s, ReadMode::Webtoon);
    playlists(s);
    s.reader_bars = true;
    s.music.panel = true;
}

fn light(s: &mut State) {
    filled(s);
    s.settings.appearance = crate::settings::Appearance::Light;
}

fn results(s: &mut State) {
    at(s, Screen::Browse);
    s.query = TextEdit::new("knight");
    s.search = Some(Search {
        id: 1,
        words: "knight".into(),
        results: vec![
            ("MANGADEX".into(), Hits::Found((0..9).map(manga).collect())),
            ("WEEBCENTRAL".into(), Hits::Found((3..5).map(manga).collect())),
            ("DEMONICSCANS".into(), Hits::Found(Vec::new())),
            ("ASURASCANS".into(), Hits::Failed(Trouble::new("protected", "The site asks for a browser check"))),
            ("BATCAVE".into(), Hits::Waiting),
        ],
        chapter_counts: Default::default(),
        cancel: Default::default(),
    });
}

fn source(s: &mut State) {
    filled(s);
    s.go(Screen::Browse);
    s.go(Screen::Source("MANGADEX".into()));
    let feed = s.feed.as_mut().expect("a source screen has a feed");
    feed.items = (0..14).map(manga).collect();
    feed.loading = false;
    feed.show_tags = true;
    feed.query = Query { tags: vec![("Drama".into(), "drama".into())], ..Default::default() };
    feed.filters = Some(Filters {
        orders: vec!["POPULARITY".into(), "UPDATED".into(), "ALPHABETICAL".into()],
        tags: manga(0).tags,
        search: true,
        many_tags: true,
    });
}

fn source_trouble(s: &mut State) {
    source(s);
    let feed = s.feed.as_mut().expect("a source screen has a feed");
    feed.items.clear();
    feed.show_tags = false;
    let mut e = Trouble::new("protected", "The site asks for a browser check");
    e.url = "https://example.test".into();
    feed.trouble = Some(e);
}

fn series(s: &mut State) {
    filled(s);
    let r = s.records.get_mut(&2).expect("the second series is there");
    r.fetched = now_ms();
    let key = |n: usize| cache::chapter_key(&manga(1).source, &manga(1).chapters[n]);
    s.cache.states.insert(key(46), cache::ChapterDiskState::Downloaded);
    s.cache.states.insert(key(45), cache::ChapterDiskState::Downloaded);
    s.go(Screen::Library);
    s.open_series(2);
}

fn series_select(s: &mut State) {
    series(s);
    s.tick(2, 20_045, false);
    s.tick(2, 20_042, true);
}

fn confirm(s: &mut State) {
    at(s, Screen::Settings);
    s.ask(
        "Install this plugin?",
        "C:/Users/someone/Downloads/a-rather-long-folder/another-one/plugin-with-a-long-name.jar\n\nA \
         plugin is a program that runs on this computer with your rights. Only install one from \
         people you trust.",
        "Install",
        crate::app::Act::InstallPlugin,
    );
}

fn picker(s: &mut State) {
    series(s);
    s.picker = Some(Picker { series: 2, numbers: TextEdit::new("20-25, 30-") });
}

fn alternatives(s: &mut State) {
    filled(s);
    s.go(Screen::Series(2));
    let mut about = a_title(9, Medium::Manga);
    about.relations = vec![("ADAPTATION".into(), a_title(20, Medium::Anime))];
    about.similar = (0..8).map(|n| a_title(30 + n, Medium::Manga)).collect();
    let on = |source: &str, chapters: usize| {
        let mut manga = manga(1);
        manga.source = source.into();
        manga.id = chapters as i64 + 900;
        manga.chapters.truncate(chapters);
        Match { latest: chapters as f64, chapters, ..Match::new(manga, 1.0) }
    };
    s.alternatives = Some(Alternatives {
        id: 1,
        of: 2,
        matches: vec![on("MANGADEX", 47), on("DEMONICSCANS", 40), on("BATCAVE", 0)],
        asked: 24,
        answered: 17,
        related: Vec::new(),
        about: Some(about),
        searching: true,
        cancel: Default::default(),
    });
    s.go(Screen::Alternatives(2));
}

fn title(s: &mut State) {
    filled(s);
    let mut t = a_title(300, Medium::Anime);
    t.description = manga(0).description;
    t.links = vec![
        Link { site: "Crunchyroll".into(), url: "https://example.test/a".into() },
        Link { site: "Netflix".into(), url: "https://example.test/b".into() },
    ];
    t.relations =
        vec![("SOURCE".into(), a_title(41, Medium::Manga)), ("SEQUEL".into(), a_title(42, Medium::Anime))];
    t.similar = (0..9).map(|n| a_title(50 + n, Medium::Anime)).collect();
    s.anime.details.insert(300, t);
    s.anime.list[0].seen = 5;
    let episodes = (1..=28).map(|n| n.to_string()).collect();
    s.anime.catalogs.insert(300, MiruroCatalog { episodes, ..Default::default() });
    s.go(Screen::Anime);
    s.go(Screen::Title(300));
}

fn downloads(s: &mut State) {
    filled(s);
    let (first, second) = (manga(0), manga(1));
    s.downloads.enqueue(&first, &first.chapters[14..19], false);
    s.queue = s.downloads.snapshot();
    use crate::download::JobStatus::*;
    let states = [
        Completed { pages: 31 },
        Downloading { done: 12, total: 34 },
        Failed { error: "3 of 40 pages missing: HTTP 404".into(), done: 37, total: 40 },
        Paused { done: 5, total: 28 },
        Queued,
    ];
    for (job, state) in s.queue.jobs.iter_mut().zip(states) {
        job.status = state;
    }
    (s.queue.active, s.queue.queued, s.queue.held, s.queue.failed, s.queue.completed) = (1, 1, 1, 1, 1);
    for (n, chapter) in second.chapters.iter().take(6).enumerate() {
        let url = cache::chapter_key(&second.source, chapter);
        s.cache.sizes.insert(url.clone(), (9 + n as u64) << 20);
        s.cache.downloaded.push(CachedChapter {
            url,
            label: chapter.label(),
            series: second.title.clone(),
            series_id: second.id,
            source: second.source.clone(),
            chapter: Some(chapter.clone()),
            pages: vec![ChapterPage { file: cache::page_file(0), w: 1, h: 1 }; 28],
            downloaded: true,
            ..Default::default()
        });
    }
    s.cache.stats.downloads = 69 << 20;
    s.unfolded.insert(second.id);
    s.screen = Screen::Downloads;
}

/// The covers with the latest update first.
fn updated_first(s: &mut State, screen: Screen, side: Side) {
    at(s, screen);
    s.settings.home = side;
    s.settings.home_order = Order::Updated;
    s.settings.anime_order = Order::Updated;
    s.settings.sort = LibrarySort::Updated;
    for (n, w) in s.anime.list.iter_mut().enumerate() {
        w.title.status = "RELEASING".into();
        let days = [6, 1, 5, 3][n % 4];
        w.title.next = Some((10, now_ms() / 1000 + days * 86_400));
    }
}

fn episode_job(n: u64, status: EpisodeStatus) -> EpisodeJob {
    EpisodeJob {
        number: n,
        title: a_title(300, Medium::Anime),
        show: String::new(),
        episode: n.to_string(),
        mode: AudioMode::Sub,
        status,
        stop: Default::default(),
    }
}

fn downloads_anime(s: &mut State) {
    downloads(s);
    s.settings.downloads = Side::Anime;
    s.anime.jobs = vec![
        episode_job(6, EpisodeStatus::Done),
        episode_job(7, EpisodeStatus::Fetching { bytes: 212 << 20 }),
        episode_job(8, EpisodeStatus::Failed("No playable stream found for download".into())),
        episode_job(9, EpisodeStatus::Waiting),
    ];
    let episode = |n: u64| StoredEpisode { episode: n.to_string(), mode: AudioMode::Sub, bytes: (300 + n) << 20 };
    s.anime.stored = vec![
        StoredAnime { title: a_title(301, Medium::Anime), episodes: (1..=5).map(episode).collect() },
        StoredAnime { title: a_title(300, Medium::Anime), episodes: vec![episode(6)] },
    ];
    s.anime.unfolded.insert(301);
}

/// A chapter with drawn pages: a grey sheet with panels on it.
fn reading(s: &mut State, mode: ReadMode) {
    filled(s);
    s.settings.mode = mode;
    s.open_chapter(1, 10_015, Start::Page(2, 0.0));
    let pages: Vec<ChapterPage> =
        (0..12).map(|i| ChapterPage { file: cache::page_file(i), w: 400, h: 580 }).collect();
    let session = s.reading.as_ref().map_or(0, |r| r.session);
    s.chapter_listed(session, None, &pages);
    draw_pages(s, session);
}

/// Gives the chapter of a session its pictures.
fn draw_pages(s: &mut State, session: u64) {
    for page in 0..12 {
        let mut rgba = Vec::with_capacity(400 * 580 * 4);
        for y in 0..580u32 {
            for x in 0..400u32 {
                let gutter = x % 190 < 12 || y % 185 < 12;
                let shade = 60 + ((x / 190 + y / 185 + page as u32) * 47 % 140) as u8;
                rgba.extend(if gutter { [245, 245, 245, 255] } else { [shade, shade, shade + 12, 255] });
            }
        }
        let after = s.reading.as_ref().and_then(|r| r.after.as_deref());
        if let Some(reading) = s.reading.as_ref().into_iter().chain(after).find(|r| r.session == session) {
            reader::fill_tiles(&reading.pixels[page], 400, 580, &rgba);
        }
        s.page_loaded(session, page, 400, 580);
    }
}

/// The end of a chapter in a strip, with the next one below it.
fn reader_flow(s: &mut State) {
    reading(s, ReadMode::Webtoon);
    s.go_to_page(11);
    let Some(session) = s.reading.as_ref().and_then(|r| r.after.as_ref()).map(|r| r.session) else { return };
    let pages: Vec<ChapterPage> =
        (0..12).map(|i| ChapterPage { file: cache::page_file(i), w: 400, h: 580 }).collect();
    s.chapter_listed(session, None, &pages);
    draw_pages(s, session);
    s.reader_bars = false;
    if let Some(reading) = &s.reading {
        reading.native.set(330.0);
    }
}

fn reader_end(s: &mut State) {
    reading(s, ReadMode::Manga);
    s.go_to_page(11);
    s.turn_page(1);
    s.reader_bars = true;
}

fn reader_trouble(s: &mut State) {
    filled(s);
    s.open_chapter(1, 10_015, Start::Page(0, 0.0));
    let mut e = Trouble::new("protected", "The site asks for a browser check");
    e.url = "https://example.test".into();
    if let Some(reading) = &mut s.reading {
        reading.opening = reader::Opening::Failed(e);
    }
}
