//! Anime: the person's own list, what is popular, and one title's page.

use rune::{Cx, El, Tx, col, el, row};
use rune_kit::{Kit, Select};

use super::browse::{relation_label, title_card};
use super::{
    Card, EDGE, busy, button, card, columns, cover, day, empty, facts, field, header, home, icon_button,
    icons, open_link, primary, quiet, room, scroll, trouble, words,
};
use crate::anilist::{Medium, Title};
use crate::anime::{Watch, Watched};
use crate::app::State;
use crate::cache::now_ms;

const NOT_KEPT: &str = "Not in your list";

pub fn view(s: &State, cx: &Cx<State>, k: &Kit) -> El {
    let (across, size) = columns(room(cx));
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
            .child(primary("Search").on_press(State::search_anime).build(k).key("anime-go")),
    );
    let mut body = col().w_full().px(EDGE).pb(36.0).gap(30.0);
    if a.shown_for.is_empty() {
        for watch in Watch::ALL {
            let mut list: Vec<&Watched> = a.list.iter().filter(|w| w.state == watch).collect();
            if list.is_empty() {
                continue;
            }
            list.sort_by_key(|w| std::cmp::Reverse(w.at));
            let cards = list.iter().map(|w| list_card(s, k, size, w)).collect();
            body = body.child(home::shelf(k, watch.label(), None, cards));
        }
    }
    let title = if a.shown_for.is_empty() {
        "Popular right now".to_string()
    } else {
        format!("Results for \"{}\"", a.shown_for)
    };
    if let Some(e) = &a.trouble {
        body = body.child(trouble(k, e, State::search_anime, Vec::new()));
    } else if a.loading {
        body = body.child(busy(k, "Asking AniList…"));
    } else if a.results.is_empty() {
        body = body.child(empty(k, &icons::ANIME, "Nothing found", "Try fewer words or another name.", None));
    } else {
        let cards = a.results.iter().map(|t| {
            let year = if t.year > 0 { t.year.to_string() } else { String::new() };
            title_card(s, k, size, "result", t, &facts([t.kind_label(), &year, t.status_label()]))
        });
        body = body.child(home::shelf(k, &title, None, cards.collect()));
    }
    let _ = across;
    page.child(scroll(k, "anime", body))
}

fn episodes(w: &Watched) -> String {
    match w.title.count {
        0 => format!("{} seen", w.seen),
        n => format!("{} of {n}", w.seen),
    }
}

fn list_card(s: &State, k: &Kit, width: f32, w: &Watched) -> El {
    let (open, id) = (w.title.clone(), w.title.id);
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
            about: format!("Episode {}", episodes(w)),
            badge: None,
            progress: (w.title.count > 0).then(|| w.seen as f32 / w.title.count as f32),
        },
    )
    .on_press(move |s: &mut State| s.open_title(open.clone()));
    let mut whole = col().w(width).gap(8.0).child(picture);
    if more && w.state != Watch::Dropped {
        whole = whole.child(
            button(format!("Seen episode {}", w.seen + 1), &icons::CHECK)
                .on_press(move |s: &mut State| s.watch_episodes(id, 1))
                .build(k)
                .w_full()
                .key(format!("seen-{id}")),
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
