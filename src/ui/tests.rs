//! The screens, worked with a mouse and a keyboard on made-up libraries.

use rune::{Env, Key, KeyEvent, Mods, Runtime, WheelEvent};

use crate::app::{Screen, State};
use crate::scenes;
use crate::store::ReadMode;
use crate::ui;

const SIZE: (f32, f32) = (1240.0, 820.0);

fn open(scene: &str) -> Runtime<State> {
    let mut state = State::empty();
    let (_, fill) = scenes::ALL.iter().find(|(name, _)| *name == scene).expect("there is such a scene");
    fill(&mut state);
    let mut rt = Runtime::new(state, ui::shell::view, SIZE, Env { system_dark: true, scale: 1.0 });
    rt.on_key = Some(ui::shell::on_key);
    rt.poll = Some(crate::auto_scroll::poll);
    settle(&mut rt);
    rt
}

/// Runs frames until what moves has come to rest.
fn settle(rt: &mut Runtime<State>) {
    for _ in 0..90 {
        rt.frame(1.0 / 60.0);
    }
}

fn click(rt: &mut Runtime<State>, x: f32, y: f32) {
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(rt);
}

fn press(rt: &mut Runtime<State>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("{key} is on screen"));
    click(rt, x, y);
}

fn wheel(rt: &mut Runtime<State>, dy: f32) {
    rt.pointer_move(620.0, 400.0);
    rt.wheel_event(WheelEvent::new(0.0, dy).at(620.0, 400.0));
    settle(rt);
}

/// What the app's key handler does with a key.
fn key(rt: &mut Runtime<State>, key: Key) {
    rt.key(KeyEvent { key, mods: Mods::default() });
    settle(rt);
}

fn page(rt: &Runtime<State>) -> usize {
    rt.state.reading.as_ref().expect("a chapter is open").page.get()
}

fn offset(rt: &Runtime<State>) -> f32 {
    let reading = rt.state.reading.as_ref().expect("a chapter is open");
    reading.strip_offset(rt.state.strip_width.get())
}

#[test]
fn every_scene_draws() {
    for (scene, _) in scenes::ALL {
        let rt = open(scene);
        let place = if rt.state.screen == Screen::Reader { "reader" } else { "main" };
        assert!(rt.find(place).is_some(), "{scene} has its {place}");
    }
}

#[test]
fn the_tabs_lead_everywhere_and_back_leads_home() {
    let mut rt = open("home");
    for (tab, screen) in [
        ("tab-library", Screen::Library),
        ("tab-browse", Screen::Browse),
        ("tab-anime", Screen::Anime),
        ("tab-history", Screen::History),
        ("tab-downloads", Screen::Downloads),
        ("tab-music", Screen::Music),
        ("tab-settings", Screen::Settings),
        ("tab-library", Screen::Library),
    ] {
        press(&mut rt, tab);
        assert_eq!(rt.state.screen, screen);
    }
    press(&mut rt, "library-1");
    assert_eq!(rt.state.screen, Screen::Series(1));
    press(&mut rt, "alternatives");
    assert_eq!(rt.state.screen, Screen::Alternatives(1));
    press(&mut rt, "back");
    press(&mut rt, "back");
    assert_eq!(rt.state.screen, Screen::Library);
}

#[test]
fn a_wheel_moves_the_strip_and_a_press_brings_the_bars() {
    let mut rt = open("reader");
    let before = offset(&rt);
    for _ in 0..3 {
        wheel(&mut rt, -100.0);
    }
    assert!((offset(&rt) - before - 300.0).abs() < 1.0, "moved by {}", offset(&rt) - before);
    assert!(!rt.state.reader_bars, "the bars get out of the way");
    click(&mut rt, 620.0, 400.0);
    assert!(rt.state.reader_bars);
    assert!(rt.find("reader-back").is_some());
}

#[test]
fn the_strip_moves_by_itself_until_it_is_pressed() {
    let mut rt = open("reader");
    let before = offset(&rt);
    key(&mut rt, Key::Text("s".into()));
    let after = offset(&rt);
    // A second and a half at 70 points a second.
    assert!((60.0..130.0).contains(&(after - before)), "moved by {}", after - before);
    click(&mut rt, 620.0, 400.0);
    assert!(rt.state.reader_bars && rt.state.auto.is_some());
    let paused = offset(&rt);
    settle(&mut rt);
    assert_eq!(offset(&rt), paused);
    press(&mut rt, "auto-faster");
    assert_eq!(rt.state.auto_speed(), 5);
    click(&mut rt, 620.0, 400.0);
    assert!(offset(&rt) > paused, "it goes on when the bars go");
    key(&mut rt, Key::Text("s".into()));
    assert!(rt.state.auto.is_none());
}

#[test]
fn a_bookmark_is_made_noted_and_opened() {
    let mut rt = open("reader");
    key(&mut rt, Key::Text("b".into()));
    let mark = rt.state.mark_here().expect("it is bookmarked").id;
    press(&mut rt, "reader-note");
    rt.update(|s, _| s.noting.as_mut().unwrap().text = rune::TextEdit::new("Look at this"));
    settle(&mut rt);
    press(&mut rt, "note-save");
    press(&mut rt, "reader-back");
    press(&mut rt, "tab-history");
    rt.update(|s, _| s.tab(Screen::Marks));
    settle(&mut rt);
    press(&mut rt, &format!("mark-{mark}"));
    assert_eq!(rt.state.screen, Screen::Reader);
    press(&mut rt, "reader-back");
    assert_eq!(rt.state.screen, Screen::Marks);
    press(&mut rt, &format!("mark-edit-{mark}"));
    key(&mut rt, Key::Escape);
    assert!(rt.state.noting.is_none() && rt.state.screen == Screen::Marks);
    press(&mut rt, &format!("mark-edit-{mark}"));
    press(&mut rt, "mark-remove");
    press(&mut rt, "confirm-yes");
    assert!(rt.state.marks().is_empty());
}

#[test]
fn suggestions_are_searched_for_or_put_away() {
    let mut rt = open("browse");
    let ids: Vec<i64> = rt.state.suggestions.list.iter().map(|s| s.title.id).collect();
    rt.update(|s, _| s.settings.pinned.clear());
    settle(&mut rt);
    press(&mut rt, &format!("not-for-me-{}", ids[0]));
    assert!(rt.state.suggestions.hidden == [ids[0]] && rt.state.search.is_none());
    press(&mut rt, &format!("for-you-{}", ids[1]));
    assert!(rt.state.search.is_some());
}

#[test]
fn the_end_of_a_strip_leads_to_the_next_chapter() {
    let mut rt = open("reader");
    key(&mut rt, Key::End);
    wheel(&mut rt, -10.0);
    settle(&mut rt);
    assert!(rt.state.reading.as_ref().unwrap().at_end.get());
    let last = rt.state.record(1).unwrap().last.clone().unwrap();
    assert!(last.done && last.number == 15.0);
    press(&mut rt, "end-next");
    assert_eq!(rt.state.reading.as_ref().unwrap().chapter.number, 16.0);
}

#[test]
fn a_wheel_goes_on_into_the_next_chapter_and_back() {
    let mut rt = open("reader-flow");
    let chapter = |rt: &Runtime<State>| rt.state.reading.as_ref().unwrap().chapter.number;
    assert_eq!(chapter(&rt), 15.0);
    for _ in 0..12 {
        wheel(&mut rt, -100.0);
    }
    assert_eq!(chapter(&rt), 16.0);
    let down = offset(&rt);
    assert!((1.0..1200.0).contains(&down), "it is at {down}");
    wheel(&mut rt, -100.0);
    assert!((offset(&rt) - down - 100.0).abs() < 1.0);
    for _ in 0..13 {
        wheel(&mut rt, 100.0);
    }
    assert_eq!(chapter(&rt), 15.0);
}

#[test]
fn pages_turn_the_way_the_book_is_read() {
    let mut rt = open("reader-manga");
    assert_eq!(page(&rt), 2);
    click(&mut rt, 100.0, 400.0);
    assert_eq!(page(&rt), 3, "right to left, the left side goes on");
    click(&mut rt, 1140.0, 400.0);
    assert_eq!(page(&rt), 2);
    key(&mut rt, Key::Left);
    assert_eq!(page(&rt), 3);
    rt.update(|s, _| s.set_mode(ReadMode::Comic));
    settle(&mut rt);
    click(&mut rt, 1140.0, 400.0);
    assert_eq!(page(&rt), 4, "left to right, the right side does");
    click(&mut rt, 620.0, 400.0);
    assert!(rt.state.reader_bars && page(&rt) == 4, "the middle is for the bars");
}

#[test]
fn chapters_are_ticked_and_marked() {
    let mut rt = open("series");
    let unread = rt.state.record(2).unwrap().unread();
    press(&mut rt, "select");
    press(&mut rt, "chapter-20047");
    press(&mut rt, "chapter-20046");
    assert_eq!(rt.state.selection.as_ref().unwrap().chapters.len(), 2);
    key(&mut rt, Key::Escape);
    assert!(rt.state.selection.is_none(), "Escape stops selecting before it goes back");
    assert_eq!(rt.state.screen, Screen::Series(2));
    press(&mut rt, "select");
    press(&mut rt, "chapter-20045");
    press(&mut rt, "mark-read");
    let r = rt.state.record(2).unwrap();
    assert!(r.is_read(20_045) && r.unread() < unread);
}

#[test]
fn downloads_are_picked_by_number() {
    let mut rt = open("picker");
    press(&mut rt, "picker-go");
    assert!(rt.state.picker.is_none());
    // 20 to 25 and 30 to 47, without the two that are here already.
    assert_eq!(rt.state.downloads.snapshot().jobs.len(), 22);
}

#[test]
fn deleting_asks_first() {
    let mut rt = open("downloads");
    press(&mut rt, "delete-all");
    assert!(rt.state.confirm.is_some());
    press(&mut rt, "confirm-no");
    assert!(rt.state.confirm.is_none());
    assert!(!rt.state.cache.downloaded.is_empty());
}

#[test]
fn the_settings_scroll_to_their_end() {
    let mut rt = open("settings");
    for _ in 0..40 {
        wheel(&mut rt, -200.0);
    }
    let (_, y) = rt.find("plugin-install").expect("the last setting is there");
    assert!(y > 0.0 && y < SIZE.1, "at {y}");
}

#[test]
fn a_source_can_be_sorted() {
    let mut rt = open("source");
    press(&mut rt, "feed-order-trigger");
    assert_eq!(rt.state.menu, Some("feed-order"));
    press(&mut rt, "option1");
    assert_eq!(rt.state.menu, None);
    assert_eq!(rt.state.feed.as_ref().unwrap().query.order, "UPDATED");
}

#[test]
fn a_playlist_is_named_shaped_and_played() {
    let mut rt = open("music");
    let list = |rt: &Runtime<State>| rt.state.music.playlist(rt.state.music.open.unwrap()).unwrap().clone();
    press(&mut rt, "tone-Warm");
    assert_eq!((list(&rt).sound.bass, list(&rt).sound.treble), (3.0, -3.0));
    press(&mut rt, "sound-bass");
    assert_eq!(list(&rt).sound.bass, 0.0, "the middle of the slider is no change");
    press(&mut rt, "kind-Comics");
    assert!(list(&rt).kinds.contains(&crate::music::Kind::Comics));
    let was = rt.state.music.playing;
    press(&mut rt, "song-play");
    assert_ne!(rt.state.music.playing, was);
    press(&mut rt, "playlist-new");
    assert_eq!(rt.state.music.name.text, "Playlist 1");
    press(&mut rt, "playlist-delete");
    press(&mut rt, "confirm-yes");
    assert_eq!(rt.state.music.saved.playlists.len(), 2);
}

#[test]
fn music_is_chosen_in_the_reader() {
    let mut rt = open("reader-music");
    let series = rt.state.reading.as_ref().unwrap().series;
    // Switching playlists from the reader dropdown works even when auto-start with chapters is off.
    rt.update(|s, _| s.music.saved.with_reading = false);
    press(&mut rt, "reader-playlist-trigger");
    assert_eq!(rt.state.menu, Some("reader-playlist"));
    // Options: 0 = Auto, 1 = No music, 2 = playlist 1, 3 = playlist 2.
    press(&mut rt, "option3");
    assert_eq!(rt.state.menu, None);
    assert_eq!(rt.state.record(series).unwrap().music, Some(2));
    assert_eq!(rt.state.music.now.as_ref().unwrap().playlist, 2);
    key(&mut rt, Key::Text("m".into()));
    assert!(!rt.state.music.playing);
    press(&mut rt, "reader-music");
    assert!(!rt.state.music.panel);
}

#[test]
fn a_playlist_gets_its_series() {
    let mut rt = open("music");
    press(&mut rt, "series-add");
    assert!(rt.state.music.picking);
    let series = rt.state.series_to_pick()[0].manga.id;
    press(&mut rt, &format!("pick-{series}"));
    assert_eq!(rt.state.record(series).unwrap().music, Some(1));
    press(&mut rt, "series-done");
    press(&mut rt, &format!("series-off-{series}"));
    assert_eq!(rt.state.record(series).unwrap().music, None);
}

#[test]
fn music_is_controlled_from_any_screen() {
    for scene in ["floating", "floating-reader"] {
        let mut rt = open(scene);
        let (screen, bars) = (rt.state.screen.clone(), rt.state.reader_bars);
        let song = rt.state.music.now.clone();
        press(&mut rt, "floating-music");
        assert!(!rt.state.music.playing);
        press(&mut rt, "floating-music");
        assert!(rt.state.music.playing);
        assert_eq!(rt.state.music.now.as_ref().map(|n| &n.song), song.as_ref().map(|n| &n.song));
        assert!(!rt.state.music.panel && rt.state.reader_bars == bars && rt.state.screen == screen);
    }
}

#[test]
fn the_layout_is_picked_in_the_reader() {
    let mut rt = open("reader");
    press(&mut rt, "mode");
    press(&mut rt, "mode-MangaPairs");
    assert!(rt.state.mode() == ReadMode::MangaPairs && !rt.state.layouts);
    settle(&mut rt);
    rt.update(|s, _| s.go_to_page(1));
    settle(&mut rt);
    click(&mut rt, 100.0, 400.0);
    assert_eq!(page(&rt), 3, "both pages are turned");
    rt.update(|s, _| s.set_mode(ReadMode::Down));
    settle(&mut rt);
    click(&mut rt, 620.0, 760.0);
    assert_eq!(page(&rt), 4, "the lower part goes on");
}

#[test]
fn a_category_is_added_from_the_library() {
    let mut rt = open("library");
    press(&mut rt, "category-new");
    rt.update(|s, _| s.naming.as_mut().unwrap().name = rune::TextEdit::new("Night reads"));
    settle(&mut rt);
    press(&mut rt, "category-save");
    assert!(rt.state.naming.is_none());
    assert_eq!(rt.state.shelf, Some(crate::store::Shelf::Own(1)));
    press(&mut rt, "category-edit");
    press(&mut rt, "category-delete");
    press(&mut rt, "confirm-yes");
    assert!(rt.state.settings.categories.is_empty());
}

#[test]
fn home_lists_what_was_read_and_goes_on_from_there() {
    let mut rt = open("home");
    assert!(rt.find("popular-100").is_none(), "what is popular is under Browse");
    let ids: Vec<i64> = rt.state.history().iter().map(|r| r.manga.id).collect();
    assert!(rt.find("continue").is_some());
    press(&mut rt, &format!("home-info-{}", ids[1]));
    assert_eq!(rt.state.screen, Screen::Series(ids[1]));
    press(&mut rt, "back");
    press(&mut rt, &format!("home-{}", ids[1]));
    assert_eq!(rt.state.screen, Screen::Reader);
    assert_eq!(rt.state.reading.as_ref().unwrap().series, ids[1]);

    let mut rt = open("home");
    let title = rt.state.record(ids[2]).unwrap().manga.title.clone();
    rt.update(move |s, _| s.history_query = rune::TextEdit::new(&title));
    settle(&mut rt);
    assert!(rt.find(&format!("home-{}", ids[2])).is_some());
    assert!(rt.find(&format!("home-{}", ids[1])).is_none() && rt.find("continue").is_none());
    press(&mut rt, "tab-browse");
    assert!(rt.find("popular-100").is_some());
}

#[test]
fn what_is_read_is_added_to_the_library() {
    let mut rt = open("reader");
    let series = rt.state.reading.as_ref().unwrap().series;
    let kept = |rt: &Runtime<State>| rt.state.record(series).unwrap().in_library;
    rt.state.records.get_mut(&series).unwrap().shelf = crate::store::Shelf::Paused;
    let was = kept(&rt);
    press(&mut rt, "reader-library");
    assert_eq!(kept(&rt), !was);
    key(&mut rt, Key::Text("l".into()));
    assert_eq!(kept(&rt), was);
    assert_eq!(rt.state.record(series).unwrap().shelf, crate::store::Shelf::Paused, "it keeps its shelf");

    for (scene, add) in [("home-add", None), ("history-add", Some("keep"))] {
        let mut rt = open(scene);
        let ids: Vec<i64> = rt.state.history().iter().take(2).map(|r| r.manga.id).collect();
        assert!(ids.iter().all(|id| !rt.state.record(*id).unwrap().in_library));
        press(&mut rt, add.unwrap_or("now-add"));
        if add.is_none() {
            press(&mut rt, &format!("home-add-{}", ids[1]));
            assert!(rt.state.record(ids[1]).unwrap().in_library);
        }
        assert!(ids.iter().any(|id| rt.state.record(*id).unwrap().in_library));
        assert!(rt.state.screen != Screen::Reader, "adding doesn't open it");
    }
}

#[test]
fn a_playlist_gets_its_genres() {
    let mut rt = open("music-genre-list");
    press(&mut rt, "genre-off-action");
    press(&mut rt, "genre-add");
    press(&mut rt, "genre-horror");
    rt.update(|s, _| s.tagging.as_mut().unwrap().name = rune::TextEdit::new("Tower climbing"));
    settle(&mut rt);
    press(&mut rt, "genre-own");
    press(&mut rt, "genre-done");
    assert!(rt.state.tagging.is_none());
    assert_eq!(rt.state.music.playlist(2).unwrap().genres, ["martial arts", "horror", "tower climbing"]);
}

#[test]
fn episodes_are_downloaded_from_the_form_and_played_from_the_grid() {
    let mut rt = open("title");
    press(&mut rt, "episodes-download");
    assert!(rt.state.picker.is_some());
    // Pressing a choice closes the form. No show was resolved here, so nothing is fetched.
    press(&mut rt, "next-5");
    assert!(rt.state.picker.is_none());
    assert_eq!(rt.state.screen, Screen::Title(300));
    press(&mut rt, "ep-7");
    assert_eq!(rt.state.screen, Screen::Watch);
    assert_eq!(rt.state.watching.as_ref().expect("an episode is open").episode, "7");
}

#[test]
fn home_has_an_anime_side_to_go_on_from_and_add_to() {
    let mut rt = open("home");
    press(&mut rt, "home-tab-Anime");
    assert!(rt.find("continue-anime").is_some() && rt.find("continue").is_none());
    // The one watched last has seen nothing yet.
    press(&mut rt, "now-seen");
    assert_eq!(rt.state.anime.entry(300).unwrap().seen, 1);
    press(&mut rt, "home-anime-301");
    assert_eq!(rt.state.screen, Screen::Watch);
    assert_eq!(rt.state.watching.as_ref().expect("an episode is open").id, 301);

    let mut rt = open("home-anime-new");
    press(&mut rt, "result-add-200");
    assert_eq!(rt.state.anime.entry(200).unwrap().state, crate::anime::Watch::Planned);
    assert_eq!(rt.state.screen, Screen::Home, "adding does not open it");
    assert!(rt.find("result-add-200").is_none());
    press(&mut rt, "home-anime-info-200");
    assert_eq!(rt.state.screen, Screen::Title(200));
}

#[test]
fn nothing_at_the_top_of_home_moves_between_its_sides() {
    for scene in ["home", "home-new", "home-anime-new"] {
        let mut rt = open(scene);
        let mut top = |side: &str, find: &str, check: &str| {
            press(&mut rt, &format!("home-tab-{side}"));
            ["home-tab-Manga", "home-tab-Anime", find, check].map(|key| rt.find(key).expect("it is on screen"))
        };
        let manga = top("Manga", "home-search", "check-new");
        let anime = top("Anime", "home-anime-search", "check-episodes");
        assert_eq!(manga, anime, "{scene}");
    }
}

#[test]
fn browse_adds_without_opening() {
    let mut rt = open("results");
    let (id, title) = (1, rt.state.record(1).unwrap().manga.title.clone());
    rt.update(move |s, _| s.records.get_mut(&id).unwrap().in_library = false);
    settle(&mut rt);
    press(&mut rt, "hit-MANGADEX-add-1");
    assert!(rt.state.record(id).unwrap().in_library, "{title} was added");
    assert_eq!(rt.state.screen, Screen::Browse);

    let mut rt = open("browse");
    // Titles from AniList are looked for on the sources first, with a sign that it goes on.
    let list = &rt.state.suggestions.list;
    let new = list.iter().find(|s| !rt.state.has_title(&s.title)).expect("one isn't in the library").title.id;
    let heart = format!("for-you-add-{new}");
    press(&mut rt, &heart);
    assert_eq!(rt.state.adding.len(), 1);
    assert!(rt.find(&heart).is_none());
}

#[test]
fn downloads_have_a_side_for_each() {
    let mut rt = open("downloads");
    let tab = rt.find("downloads-tab-Manga");
    press(&mut rt, "downloads-tab-Anime");
    assert_eq!(rt.find("downloads-tab-Manga"), tab, "the tabs stay where they are");

    let mut rt = open("downloads-anime");
    press(&mut rt, "retry-failed");
    assert_eq!(crate::episodes::tally(&rt.state.anime.jobs), [1, 2, 0, 1]);
    press(&mut rt, "clear-done");
    press(&mut rt, "cancel-all");
    assert!(rt.state.anime.jobs.is_empty());
    press(&mut rt, "stored-anime-301");
    assert!(rt.state.anime.unfolded.is_empty());
    press(&mut rt, "delete-all");
    assert!(rt.state.confirm.is_some(), "deleting all of an anime asks first");
    press(&mut rt, "confirm-no");
    press(&mut rt, "stored-anime-301");
    press(&mut rt, "kept-301-2-Sub");
    assert_eq!(rt.state.screen, Screen::Watch);
}

#[test]
fn covers_can_have_the_latest_update_first() {
    let order = |rt: &Runtime<State>, prefix: &str, ids: &[i64]| {
        let mut at: Vec<_> =
            ids.iter().filter_map(|id| rt.find(&format!("{prefix}-{id}")).map(|(x, y)| (y as i32, x as i32, *id))).collect();
        at.sort_unstable();
        at.into_iter().map(|(_, _, id)| id).collect::<Vec<_>>()
    };
    // The next episodes come in 6, 1, 5 and 3 days, so their last ones came in this order.
    let mut rt = open("home-anime-updated");
    assert!(rt.find("continue-anime").is_some(), "the last one watched stays on top");
    assert_eq!(order(&rt, "home-anime", &[301, 302]), [302, 301]);
    rt.update(|s, _| s.settings.home_order = crate::settings::Order::Last);
    settle(&mut rt);
    assert_eq!(order(&rt, "home-anime", &[301, 302]), [301, 302]);
}

#[test]
fn a_new_chapter_stays_marked_until_it_is_read() {
    let mut rt = open("library");
    let (id, new) = rt.state.with_new().first().map(|r| (r.manga.id, r.news())).expect("one has news");
    rt.update(move |s, _| s.open_series(id));
    settle(&mut rt);
    assert_eq!(rt.state.record(id).unwrap().news(), new, "looking at the series is not reading it");
    let last = rt.state.record(id).unwrap().chapters().last().unwrap().id;
    rt.update(move |s, _| s.mark_up_to(id, last));
    assert_eq!(rt.state.record(id).unwrap().news(), 0);
}

#[test]
fn history_can_be_removed_from_home() {
    let mut rt = open("home");
    let before: Vec<i64> = rt.state.history().iter().map(|r| r.manga.id).collect();
    assert!(before.len() >= 2);
    let second = before[1];
    press(&mut rt, &format!("home-forget-{second}"));
    assert!(rt.state.record(second).unwrap().last.is_none());
    let first = before[0];
    press(&mut rt, "now-forget");
    assert!(rt.state.record(first).unwrap().last.is_none());
}

#[test]
fn series_appearance_and_visibility_can_be_customized() {
    let mut rt = open("series");
    press(&mut rt, "customize");
    assert!(rt.state.customizing.is_some());
    rt.update(|s, _| {
        s.customizing.as_mut().unwrap().title = rune::TextEdit::new("Secret Study Notes");
    });
    settle(&mut rt);
    press(&mut rt, "effect-HeavyBlur");
    press(&mut rt, "custom-hide-home");
    press(&mut rt, "custom-hide-library");
    press(&mut rt, "customize-done");
    assert!(rt.state.customizing.is_none());
    let r = rt.state.record(2).unwrap();
    assert_eq!(r.display_title(), "Secret Study Notes");
    assert_eq!(r.cover_effect, crate::store::CoverEffect::HeavyBlur);
    assert!(r.hide_from_home && r.hide_from_library);

    // Hidden from Home screen even though it has history.
    press(&mut rt, "tab-home");
    assert!(rt.find("home-2").is_none());

    // Hidden from normal Library shelves, but reachable under the Hidden chip.
    press(&mut rt, "tab-library");
    assert!(rt.find("library-2").is_none());
    press(&mut rt, "shelf-hidden");
    assert!(rt.find("library-2").is_some());

    // Resetting restores defaults.
    press(&mut rt, "library-2");
    press(&mut rt, "customize");
    press(&mut rt, "customize-reset");
    press(&mut rt, "customize-done");
    let r = rt.state.record(2).unwrap();
    assert!(!r.is_customized());
    assert_eq!(r.cover_effect, crate::store::CoverEffect::Normal);
}

#[test]
fn reader_can_jump_to_series_page() {
    let mut rt = open("home");
    let first = rt.state.history()[0].manga.id;
    press(&mut rt, "continue");
    assert_eq!(rt.state.screen, Screen::Reader);
    press(&mut rt, "reader-series");
    assert_eq!(rt.state.screen, Screen::Series(first));
}
