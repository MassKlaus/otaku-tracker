//! Anime: the person's own list, what is popular, and one title's page.

use rune::{Cx, El, TextEdit, Tx, col, el, row};
use rune_kit::{Kit, Select, Spinner};

use super::browse::{relation_label, title_card};
use super::series::{DownloadForm, download_form};
use super::{
    Card, EDGE, ago, busy, button, card, chip, columns, corner, cover, day, empty, facts, field, header, home,
    icon_button, icons, open_link, order_menu, primary, quiet, room, scroll, trouble, updated, words,
};
use crate::anilist::{Medium, Title};
use crate::anime::{Kept, Watch, Watched, is_seen};
use crate::app::State;
use crate::cache::now_ms;
use crate::library::Picker;
use crate::miruro::AudioMode;
use crate::settings::{Order, Side};

const NOT_KEPT: &str = "Not in your list";
/// The narrowest an episode's tile gets, how tall it is, and the space between two.
const TILE: f32 = 68.0;
const TILE_HEIGHT: f32 = 46.0;
const TILE_GAP: f32 = 8.0;

pub fn view(s: &State, cx: &Cx<State>, k: &Kit, layer: &mut Vec<El>) -> El {
    let orders = Order::ALL.iter().map(|order| (*order, order.label(Side::Anime))).collect();
    let order = order_menu(
        s,
        k,
        "anime-order",
        orders,
        s.settings.anime_order,
        |s, order| s.settings.anime_order = order,
        layer,
    );
    let (_, size) = columns(room(cx));
    let a = &s.anime;
    let page = col().w_full().h_full().child(header(s, k, "Anime", "", row())).child(
        row()
            .w_full()
            .px(EDGE)
            .pb(18.0)
            .gap(12.0)
            .items_center()
            .child(
                field(
                    k,
                    "anime-search",
                    &a.query,
                    "Search for an anime",
                    &icons::SEARCH,
                    |s| &mut s.anime.query,
                    |s, _| s.search_anime(),
                )
                .grow(1.0),
            )
            .child(primary("Search").on_press(State::search_anime).build(k).key("anime-go"))
            .child(order),
    );
    let mut body = col().w_full().px(EDGE).pb(36.0).gap(30.0);
    if a.shown_for.is_empty() {
        for watch in Watch::ALL {
            let mut list: Vec<&Watched> = a.list.iter().filter(|w| w.state == watch).collect();
            if list.is_empty() {
                continue;
            }
            list.sort_by_key(|w| std::cmp::Reverse(w.rank(s.settings.anime_order)));
            let cards = list.iter().map(|w| list_card(s, k, size, w)).collect();
            body = body.child(home::shelf(k, watch.label(), None, cards));
        }
    }
    body = body.child(found(s, k, size));
    page.child(scroll(k, "anime", body))
}

/// What AniList found, or what is popular while nothing was searched for.
fn found(s: &State, k: &Kit, size: f32) -> El {
    let a = &s.anime;
    if let Some(e) = &a.trouble {
        return trouble(k, e, State::search_anime, Vec::new());
    }
    if a.loading {
        return busy(k, "Asking AniList…");
    }
    if a.results.is_empty() {
        return empty(k, &icons::ANIME, "Nothing found", "Try fewer words or another name.", None);
    }
    let title = if a.shown_for.is_empty() {
        "Popular right now".to_string()
    } else {
        format!("Results for \"{}\"", a.shown_for)
    };
    let cards = a.results.iter().map(|t| {
        let year = if t.year > 0 { t.year.to_string() } else { String::new() };
        title_card(s, k, size, "result", t, &facts([t.kind_label(), &year, t.status_label()]))
    });
    home::shelf(k, &title, None, cards.collect())
}

/// The anime side of the home screen: what to go on with, what is planned, and more to add.
pub fn home(s: &State, cx: &Cx<State>, k: &Kit, layer: &mut Vec<El>) -> El {
    let (_, size) = columns(room(cx));
    let find = field(
        k,
        "home-anime-search",
        &s.anime.query,
        "Filter, or Enter to find more",
        &icons::SEARCH,
        |s| &mut s.anime.query,
        |s, _| s.search_anime(),
    );
    let typed = s.anime.query.text.trim().to_lowercase();
    let mut list: Vec<&Watched> =
        s.anime.list.iter().filter(|w| w.title.title.to_lowercase().contains(&typed)).collect();
    let order = s.settings.home_order;
    list.sort_by_key(|w| std::cmp::Reverse(w.rank(order)));
    let watching = s.anime.list.iter().filter(|w| w.state == Watch::Watching).count();
    let about = if watching > 0 {
        format!("{watching} being watched, {} first", order.label(Side::Anime).to_lowercase())
    } else {
        "Nothing being watched yet".to_string()
    };
    let check = button("Check for new episodes", &icons::RELOAD)
        .disabled(s.anime.checking)
        .on_press(State::check_for_episodes)
        .build(k)
        .key("check-episodes");
    let page = col().w_full().h_full().child(home::top(s, k, about, find, check, layer));

    let mut body = col().w_full().px(EDGE).pb(36.0).gap(30.0);
    // The last one watched stands out in any order, except among what was filtered.
    let going = |w: &Watched| w.state == Watch::Watching && w.up_next().is_some();
    let last = (0..list.len()).filter(|at| going(list[*at])).max_by_key(|at| list[*at].at);
    if let Some(at) = last.filter(|_| typed.is_empty()) {
        body = body.child(now_watching(s, k, list.remove(at)));
    } else if s.anime.list.is_empty() {
        body = body.child(quiet(
            k,
            "Press the heart on an anime to add it to your list. It will be here to go on with.",
        ));
    }
    for watch in Watch::ALL {
        // What is over with is only looked for by name.
        if typed.is_empty() && matches!(watch, Watch::Finished | Watch::Dropped) {
            continue;
        }
        let cards: Vec<El> =
            list.iter().filter(|w| w.state == watch).map(|w| place_card(s, k, size, w)).collect();
        if !cards.is_empty() {
            let title = if watch == Watch::Watching { "Continue watching" } else { watch.label() };
            body = body.child(home::shelf(k, title, None, cards));
        }
    }
    page.child(scroll(k, "home-anime", body.child(found(s, k, size))))
}

/// When the next episode airs, for a title that was watched as far as it goes.
fn airs(w: &Watched) -> Option<String> {
    let (episode, at) = w.title.next.filter(|(_, at)| at * 1000 > now_ms())?;
    Some(format!("Episode {episode} airs {}", day(at * 1000)))
}

/// The anime that was watched last, one press away from its next episode.
fn now_watching(s: &State, k: &Kit, w: &Watched) -> El {
    let id = w.title.id;
    let next = w.up_next().unwrap_or(1);
    let left = s.anime.place(id, &next.to_string());
    let open = w.title.clone();
    let actions = row()
        .gap(12.0)
        .items_center()
        .child(
            primary(if left > 0.0 { format!("Continue episode {next}") } else { format!("Watch episode {next}") })
                .icon(&icons::PLAY)
                .on_press(move |s: &mut State| s.watch_next_for(id))
                .build(k)
                .key("continue-anime"),
        )
        .child(
            button("Mark as seen", &icons::CHECK)
                .on_press(move |s: &mut State| s.watch_episodes(id, 1))
                .build(k)
                .key("now-seen"),
        );
    let now = home::Now {
        cover: cover(s, "", &w.title.cover, &w.title.title, 124.0, 180.0),
        fresh: w.fresh as usize,
        when: format!("{} {}", if w.seen > 0 { "Last watched" } else { "Added" }, ago(w.at)),
        title: w.title.title.clone(),
        about: facts([
            &if w.title.count > 0 { format!("{} seen", episodes(w)) } else { episodes(w) },
            &if left > 0.0 { format!("episode {next} left at {:.0}:{:02.0}", (left / 60.0).floor(), (left % 60.0).floor()) } else { String::new() },
        ]),
        share: if w.title.count > 0 { w.seen as f32 / w.title.count as f32 } else { 0.0 },
        actions,
    };
    home::now_card(k, now, "Open the anime", move |s| s.open_title(open.clone()))
}

/// An anime that plays its next episode, with its page and a tick for that episode in the corner.
/// With nothing left to play it opens its page.
fn place_card(s: &State, k: &Kit, width: f32, w: &Watched) -> El {
    let id = w.title.id;
    let next = w.up_next();
    let (open, page) = (w.title.clone(), w.title.clone());
    let what = match next {
        Some(n) if s.anime.place(id, &n.to_string()) > 0.0 => format!("Continue episode {n}"),
        Some(n) => format!("Watch episode {n}"),
        None => airs(w).unwrap_or_else(|| w.title.status_label().to_string()),
    };
    let tick = next.map(|_| {
        icon_button(&icons::CHECK, "Mark next episode seen")
            .on_press(move |s: &mut State| s.watch_episodes(id, 1))
            .build(k)
            .key(format!("home-seen-{id}"))
    });
    let details = icon_button(&icons::INFO, "Open the anime")
        .on_press(move |s: &mut State| s.open_title(page.clone()))
        .build(k)
        .key(format!("home-anime-info-{id}"));
    card(
        s,
        k,
        width,
        Card {
            key: format!("home-anime-{id}"),
            cover: &w.title.cover,
            title: &w.title.title,
            about: if s.settings.home_order == Order::Updated {
                facts([what.as_str(), &updated(w.latest())])
            } else {
                what
            },
            fresh: w.fresh as usize,
            progress: (w.title.count > 0).then(|| w.seen as f32 / w.title.count as f32),
            ..Default::default()
        },
    )
    .on_press(move |s: &mut State| match next {
        Some(_) => s.watch_next_for(id),
        None => s.open_title(open.clone()),
    })
    .child(corner(tick.into_iter().chain([details]).collect()))
}

fn episodes(w: &Watched) -> String {
    match w.title.count {
        0 => format!("{} seen", w.seen),
        n => format!("{} of {n}", w.seen),
    }
}

fn list_card(s: &State, k: &Kit, width: f32, w: &Watched) -> El {
    let (open, id) = (w.title.clone(), w.title.id);
    let when = if s.settings.anime_order == Order::Updated { updated(w.latest()) } else { String::new() };
    let more = w.title.count == 0 || w.seen < w.title.count;
    let picture = card(
        s,
        k,
        width,
        Card {
            key: format!("list-{id}"),
            source: "",
            cover: &w.title.cover,
            title: &w.title.title,
            about: facts([&format!("Episode {}", episodes(w)), &when]),
            fresh: w.fresh as usize,
            badge: None,
            progress: (w.title.count > 0).then(|| w.seen as f32 / w.title.count as f32),
            ..Default::default()
        },
    )
    .on_press(move |s: &mut State| s.open_title(open.clone()));
    let mut whole = col().w(width).gap(8.0).child(picture);
    if more && w.state != Watch::Dropped {
        let next_ep = w.seen + 1;
        whole = whole.child(
            row()
                .w_full()
                .gap(6.0)
                .items_center()
                .child(
                    primary(format!("Watch ep {next_ep}"))
                        .icon(&icons::PLAY)
                        .on_press(move |s: &mut State| s.watch_next_for(id))
                        .build(k)
                        .grow(1.0)
                        .key(format!("play-{id}")),
                )
                .child(
                    icon_button(&icons::CHECK, "Mark next episode seen")
                        .on_press(move |s: &mut State| s.watch_episodes(id, 1))
                        .build(k)
                        .key(format!("seen-{id}")),
                ),
        );
    }
    whole
}

pub fn title(s: &State, cx: &Cx<State>, k: &Kit, id: i64, layer: &mut Vec<El>) -> El {
    let Some(t) = s.anime.title(id) else {
        return col().h_full().child(header(s, k, "Anime", "", row())).child(busy(k, "Asking AniList…"));
    };
    let year = if t.year > 0 { t.year.to_string() } else { String::new() };
    let score = if t.score > 0 { format!("{}%", t.score) } else { String::new() };
    let episodes = if t.count > 0 { crate::library::count(t.count as usize, "episode") } else { String::new() };
    let about = facts([t.kind_label(), &year, &episodes, t.status_label(), &score]);
    let page = col().w_full().h_full().child(header(
        s,
        k,
        t.title.clone(),
        about,
        row().children((!t.url.is_empty()).then(|| open_link(k, "AniList", t.url.clone()).key("anilist"))),
    ));
    // The panel at the side takes its width off the covers' room.
    let (across, size) = columns(room(cx) - 280.0);
    let mut body = col().w_full().pr(EDGE).pb(36.0).gap(28.0);
    if let Some(e) = &s.anime.detail_trouble {
        body = body.child(trouble(k, e, move |s: &mut State| s.load_title(id), Vec::new()));
    }
    if !t.description.is_empty() {
        body = body.child(words(t.description.clone(), 13.5, 400.0, k.c.text_muted).wrap().max_w(720.0));
    }
    if t.status != "NOT_YET_RELEASED" {
        body = body.child(episodes_section(s, k, id, room(cx) - 280.0 - EDGE, layer));
    }
    if !t.links.is_empty() {
        let links = t.links.iter().map(|l| open_link(k, &l.site, l.url.clone()).key(format!("watch-{}", l.url)));
        body = body.child(
            col()
                .w_full()
                .gap(10.0)
                .child(super::section(k, "Where to watch"))
                .child(row().w_full().flex_wrap().gaps(8.0, 8.0).children(links.collect::<Vec<_>>())),
        );
    }
    let related = |medium: Medium, prefix: &str| -> Vec<El> {
        let titles = t.relations.iter().filter(|(_, r)| r.medium == medium && r.format != "MUSIC");
        titles.map(|(how, r)| title_card(s, k, size, prefix, r, relation_label(how))).collect()
    };
    let read = related(Medium::Manga, "read");
    if !read.is_empty() {
        body = body.child(home::shelf(k, "To read", None, read));
    }
    let watch = related(Medium::Anime, "watch");
    if !watch.is_empty() {
        body = body.child(home::shelf(k, "From the same story", None, watch));
    }
    if !t.similar.is_empty() {
        let cards = t.similar.iter().take(across * 3);
        let cards = cards.map(|t| title_card(s, k, size, "similar", t, t.kind_label())).collect();
        body = body.child(home::shelf(k, "People who like it also like", None, cards));
    }
    page.child(
        row()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .child(panel(s, k, t, layer))
            .child(col().grow(1.0).min_w(0.0).h_full().child(scroll(k, "title", body))),
    )
}

fn panel(s: &State, k: &Kit, t: &Title, layer: &mut Vec<El>) -> El {
    let id = t.id;
    let entry = s.anime.entry(id);
    let mut options = vec![NOT_KEPT];
    options.extend(Watch::ALL.iter().map(|w| w.label()));
    let mut panel = col()
        .w_full()
        .pl(EDGE)
        .pr(20.0)
        .pb(30.0)
        .gap(10.0)
        .child(el().pb(6.0).child(cover(s, "", &t.cover, &t.title, 232.0, 336.0)));
    panel = panel.child(match entry {
        None => primary("Add to your list")
            .control_size(rune_kit::ControlSize::Large)
            .on_press(move |s: &mut State| s.set_watch(id, Some(Watch::Planned)))
            .build(k)
            .w_full()
            .key("add"),
        Some(entry) => Select::new("watch-state", &options)
            .label("List")
            .width(232.0)
            .current(Some(entry.state.label()))
            .open(s.menu == Some("watch-state"))
            .on_toggle(|s: &mut State| s.toggle_menu("watch-state"))
            .on_close(|s: &mut State| s.menu = None)
            .on_choose(move |s: &mut State, label: &str, _: &mut Tx| {
                s.menu = None;
                s.set_watch(id, Watch::ALL.into_iter().find(|w| w.label() == label));
            })
            .build(k, layer),
    });
    if t.status != "NOT_YET_RELEASED" {
        let seen = entry.map_or(0, |e| e.seen);
        let next_ep = seen + 1;
        let total = t.count;
        let watch_label = if seen == 0 {
            "Watch episode 1".to_string()
        } else if total > 0 && seen >= total {
            "Rewatch episode 1".to_string()
        } else {
            format!("Watch episode {next_ep}")
        };
        panel = panel.child(
            primary(watch_label)
                .icon(&icons::PLAY)
                .control_size(rune_kit::ControlSize::Large)
                .on_press(move |s: &mut State| {
                    if total > 0 && seen >= total {
                        s.watch_anime_episode(id, "1".to_string());
                    } else {
                        s.watch_next_for(id);
                    }
                })
                .build(k)
                .w_full()
                .key("watch-next"),
        );
        let label = match t.count {
            0 => format!("{seen} seen"),
            n => format!("{seen} of {n} seen"),
        };
        panel = panel.child(
            row()
                .w_full()
                .items_center()
                .child(
                    icon_button(&icons::MINUS, "One episode less")
                        .disabled(seen == 0)
                        .on_press(move |s: &mut State| s.watch_episodes(id, -1))
                        .build(k)
                        .key("less"),
                )
                .child(row().grow(1.0).justify_center().child(words(label, 13.5, 560.0, k.c.text_base)))
                .child(
                    icon_button(&icons::PLUS, "One episode more")
                        .disabled(t.count > 0 && seen >= t.count)
                        .on_press(move |s: &mut State| s.watch_episodes(id, 1))
                        .build(k)
                        .key("more"),
                ),
        );
    }
    if let Some((episode, at)) = t.next.filter(|(_, at)| at * 1000 > now_ms()) {
        panel = panel.child(quiet(k, format!("Episode {episode} airs {}", day(at * 1000))));
    }
    if !t.genres.is_empty() {
        panel = panel.child(quiet(k, t.genres.join(", ")).wrap());
    }
    let title = t.title.clone();
    panel = panel.child(
        button("Find the manga", &icons::SEARCH)
            .control_size(rune_kit::ControlSize::Large)
            .on_press(move |s: &mut State| s.search_for(&title))
            .build(k)
            .w_full()
            .key("find-manga"),
    );
    col().w(280.0).h_full().child(scroll(k, "title-panel", panel))
}

/// How many episode tiles fit side by side in some width, and how wide each is.
fn episode_columns(width: f32) -> (usize, f32) {
    let count = (((width + TILE_GAP) / (TILE + TILE_GAP)).floor() as usize).max(1);
    (count, ((width - TILE_GAP * (count - 1) as f32) / count as f32).floor())
}

/// One episode in the grid: tinted when it was watched, outlined when it is the next one, and with
/// a mark in its corner when it is on this computer or on its way.
fn episode_tile(s: &State, k: &Kit, id: i64, ep: &str, seen: u32, kept: &Kept, width: f32) -> El {
    let mode = s.settings.anime_mode;
    let watched = is_seen(ep, seen);
    let next = ep == (seen + 1).to_string();
    let downloading = s.anime.is_downloading(id, ep, mode);
    let downloaded = !downloading && kept.has(ep, mode);
    let mut about = format!("Watch episode {ep}");
    for (so, what) in [(watched, "watched"), (downloading, "downloading"), (downloaded, "downloaded")] {
        if so {
            about.push_str(&format!(" · {what}"));
        }
    }
    let (fill, line, ink) = if watched {
        (k.c.surface_base.alpha(0.5), k.c.border_muted.alpha(0.5), k.c.text_faint.alpha(0.58))
    } else if next {
        (k.c.surface_base, k.c.bg_accent, k.c.text_base)
    } else {
        (k.c.surface_base, k.c.border_base, k.c.text_base)
    };
    let mark = if downloading {
        Some(Spinner::new().size(11.0).build(k))
    } else {
        downloaded.then(|| rune::icon(&icons::DOWNLOAD, 12.0).color(k.c.success.icon))
    };
    let play = ep.to_string();
    el().key(format!("ep-{ep}"))
        .role("button")
        .label(about.clone())
        .help(about)
        .focusable(true)
        .size(width, TILE_HEIGHT)
        .radius(8.0)
        .fill(fill)
        .border(1.0, line)
        .hover(k.c.hover)
        .press_scale(0.97)
        .cursor(rune::Cursor::Pointer)
        .center()
        .child(words(ep.to_string(), 14.0, 600.0, ink))
        .children(mark.map(|m| el().pin(None, Some(5.0), Some(5.0), None).child(m)))
        .on_press(move |s: &mut State| s.watch_anime_episode(id, play.clone()))
}

/// The choice between subtitles and a dub.
fn mode_chips(s: &State, k: &Kit, prefix: &str) -> El {
    row().gap(6.0).children(
        AudioMode::ALL
            .into_iter()
            .map(|m| {
                let key = format!("{prefix}-{}", m.label());
                chip(k, key, m.label().to_string(), s.settings.anime_mode == m).on_press(move |s: &mut State| {
                    s.settings.anime_mode = m;
                    s.save_settings();
                })
            })
            .collect::<Vec<_>>(),
    )
}

/// The dialog that asks which episodes to download.
fn episode_picker(s: &State, k: &Kit, id: i64, layer: &mut Vec<El>) {
    let audio = row()
        .w_full()
        .items_center()
        .child(words("Audio", 13.5, 560.0, k.c.text_base).grow(1.0))
        .child(mode_chips(s, k, "picker-mode"));
    let form = DownloadForm {
        title: "Download episodes",
        description: "Episodes that are already here are left out.",
        left: "unwatched",
        numbers: "Episodes, such as 1-12, 15, 20-",
        extra: Some(audio),
    };
    let take = move |s: &mut State, pick| {
        let episodes = s.picked_episodes(id, pick);
        if !episodes.is_empty() {
            s.picker = None;
            s.download_episodes(id, episodes);
        }
    };
    download_form(s, k, form, |pick| s.picked_episodes(id, pick).len(), take, layer);
}

fn episodes_section(s: &State, k: &Kit, id: i64, width: f32, layer: &mut Vec<El>) -> El {
    let seen = s.anime.entry(id).map_or(0, |e| e.seen);
    let listed = s.anime.catalog(id).is_some_and(|c| !c.loading && c.trouble.is_none() && !c.episodes.is_empty());
    if listed && s.picker.as_ref().is_some_and(|p| p.series == id) {
        episode_picker(s, k, id, layer);
    }
    let header_row = row()
        .w_full()
        .items_center()
        .gap(10.0)
        .child(super::section(k, "Episodes"))
        .child(mode_chips(s, k, "anime-mode"))
        .child(el().grow(1.0))
        .children(listed.then(|| {
            button("Download", &icons::DOWNLOAD)
                .on_press(move |s: &mut State| {
                    s.picker = Some(Picker { series: id, numbers: TextEdit::default() });
                })
                .build(k)
                .key("episodes-download")
        }))
        .child(
            icon_button(&icons::RELOAD, "Refresh episodes")
                .on_press(move |s: &mut State| s.load_anime_episodes(id, true))
                .build(k)
                .key("episodes-reload"),
        );

    let mut box_el = col().w_full().gap(12.0).child(header_row);
    match s.anime.catalog(id) {
        None => {
            box_el = box_el.child(busy(k, "Finding episodes on Miruro…"));
        }
        Some(cat) if cat.loading => {
            box_el = box_el.child(busy(k, "Finding episodes on Miruro…"));
        }
        Some(cat) if cat.trouble.is_some() => {
            if let Some(e) = &cat.trouble {
                box_el = box_el.child(trouble(k, e, move |s: &mut State| s.load_anime_episodes(id, true), Vec::new()));
            }
        }
        Some(cat) if cat.episodes.is_empty() => {
            box_el = box_el.child(quiet(k, "No released episodes found yet."));
        }
        Some(cat) => {
            let kept = Kept::of(id);
            let (_, size) = episode_columns(width);
            let tiles = cat.episodes.iter().map(|ep| episode_tile(s, k, id, ep, seen, &kept, size));
            let tiles = tiles.collect::<Vec<_>>();
            box_el = box_el.child(row().w_full().flex_wrap().gaps(TILE_GAP, TILE_GAP).children(tiles));
        }
    }
    box_el
}
