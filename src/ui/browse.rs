//! Finding series: the search through many sources, the sources themselves, and the same series
//! elsewhere.

use std::rc::Rc;

use rune::{Cx, El, GrowthSpec, Tx, col, el, row};
use rune_kit::{Kit, Select, Switch, TextInput};

use super::{
    Card, EDGE, busy, button, card, chip, columns, corner, cover, empty, facts, field, found, grid, header, home,
    icon_button, icons, open_link, primary, quiet, room, scroll, section, site_icon, trouble, words,
};
use crate::anilist::{Medium, Title};
use crate::app::{Engine, Screen, State};
use crate::browse::{Feed, Hits, Match, Search};
use crate::library::count;
use crate::model::{SourceInfo, language_name, number_label};

// --- searching everywhere ------------------------------------------------------------------------

pub fn view(s: &State, cx: &Cx<State>, k: &Kit) -> El {
    let width = room(cx);
    let everywhere = Switch::new(s.everywhere)
        .standard()
        .label("All sources")
        .on_toggle(|s: &mut State| {
            s.everywhere = !s.everywhere;
            if s.search.is_some() {
                s.start_search();
            }
        })
        .build(k)
        .key("everywhere");
    let page = col()
        .w_full()
        .h_full()
        .child(header(
            s,
            k,
            "Browse",
            if s.everywhere { "Searching every source" } else { "Searching your pinned sources" },
            row(),
        ))
        .child(
            row()
                .w_full()
                .px(EDGE)
                .pb(18.0)
                .gap(16.0)
                .items_center()
                .child(
                    field(
                        k,
                        "search",
                        &s.query,
                        "Search for a title, or paste a series' address",
                        &icons::SEARCH,
                        |s| &mut s.query,
                        |s, _| s.start_search(),
                    )
                    .grow(1.0),
                )
                .child(
                    primary("Search")
                        .on_press(State::start_search)
                        .build(k)
                        .key("search-go"),
                )
                .child(everywhere),
        );
    match &s.search {
        Some(search) => page.child(scroll(k, "results", results(s, k, search, width))),
        None => page.child(scroll(k, "browse", start(s, k, width))),
    }
}

fn results(s: &State, k: &Kit, search: &Search, width: f32) -> El {
    let (across, size) = columns(width);
    let waiting = search.waiting();
    let all = search.results.len();
    let mut page = col().w_full().px(EDGE).pb(36.0).gap(26.0);
    let state = if waiting > 0 {
        row()
            .gap(10.0)
            .items_center()
            .child(rune_kit::Spinner::new().size(14.0).build(k))
            .child(quiet(k, format!("Asked {} of {all} sources for \"{}\"", all - waiting, search.words)))
    } else {
        row().child(quiet(k, format!("Results for \"{}\"", search.words)))
    };
    page = page.child(
        state.w_full().child(el().grow(1.0)).child(
            button("Clear", &icons::CLOSE)
                .on_press(|s: &mut State| {
                    s.search = None;
                    s.query.replace_text("");
                })
                .build(k)
                .key("search-clear"),
        ),
    );
    let mut nothing = Vec::new();
    let mut failed = Vec::new();
    let mut any = false;
    for (source, hits) in &search.results {
        match hits {
            Hits::Waiting => {}
            Hits::Found(items) if items.is_empty() => nothing.push(s.source_title(source)),
            Hits::Failed(e) => failed.push((source.clone(), e)),
            Hits::Found(items) => {
                any = true;
                let cards = items.iter().take(across).map(|m| {
                    found(s, k, size, &format!("hit-{source}"), m, m.state_label().to_string())
                });
                let (name, words) = (source.clone(), search.words.clone());
                let more = move |s: &mut State| {
                    let query = crate::bridge::Query { text: words.clone(), ..Default::default() };
                    s.open_feed(&name, query);
                    s.open_source(&name);
                };
                page = page.child(
                    col()
                        .key(format!("hits-{source}"))
                        .w_full()
                        .gap(12.0)
                        .child(
                            row()
                                .w_full()
                                .items_center()
                                .gap(10.0)
                                .child(source_icon(s, k, source, 20.0))
                                .child(section(k, s.source_title(source)).grow(1.0))
                                .child(
                                    rune_kit::Button::new(if items.len() > across {
                                        format!("All {}", items.len())
                                    } else {
                                        "Open source".to_string()
                                    })
                                    .on_press(more)
                                    .build(k)
                                    .key("more"),
                                ),
                        )
                        .child(row().w_full().gap(super::GAP).items_start().children(cards.collect::<Vec<_>>())),
                );
            }
        }
    }
    if !any && waiting == 0 {
        page = page.child(empty(
            k,
            &icons::SEARCH,
            "No source has that",
            "Try fewer words, or another name of the series. Many go by an English and a Japanese \
             or Korean one.",
            (!s.everywhere).then(|| {
                primary("Search every source")
                    .on_press(|s: &mut State| {
                        s.everywhere = true;
                        s.start_search();
                    })
                    .build(k)
                    .key("search-everywhere")
            }),
        ));
    }
    if waiting == 0 && !nothing.is_empty() && any {
        page = page.child(quiet(k, format!("Nothing on {}.", nothing.join(", "))).wrap());
    }
    if !failed.is_empty() {
        let mut list = col().w_full().gap(4.0).child(words("Couldn't be searched", 13.0, 600.0, k.c.text_base));
        for (source, e) in failed {
            list = list.child(quiet(k, format!("{}: {}", s.source_title(&source), e.message)).wrap());
        }
        page = page.child(list);
    }
    page
}

/// Browse before anything was searched for: earlier searches, and the sources that are pinned.
fn start(s: &State, k: &Kit, width: f32) -> El {
    let mut page = col().w_full().px(EDGE).pb(36.0).gap(26.0);
    if !s.settings.searches.is_empty() {
        let chips = s.settings.searches.iter().map(|words| {
            let again = words.clone();
            chip(k, format!("again-{words}"), words.clone(), false).on_press(move |s: &mut State| {
                s.query.replace_text(&again);
                s.start_search();
            })
        });
        page = page.child(
            col()
                .w_full()
                .gap(10.0)
                .child(section(k, "Earlier searches"))
                .child(row().w_full().flex_wrap().gaps(6.0, 6.0).children(chips.collect::<Vec<_>>())),
        );
    }
    let pinned: Vec<&SourceInfo> = s.settings.pinned.iter().filter_map(|p| s.source(p)).collect();
    let across = ((width - 2.0 * EDGE + 12.0) / (230.0 + 12.0)).floor().max(1.0);
    let tile = ((width - 2.0 * EDGE - 12.0 * (across - 1.0)) / across).floor();
    let tiles = pinned.iter().map(|source| source_tile(s, k, source, tile));
    let shown = s.sources.iter().filter(|source| s.shows(source)).count();
    page = page.child(
        col()
            .w_full()
            .gap(12.0)
            .child(
                row().w_full().items_center().child(section(k, "Your sources").grow(1.0)).child(
                    rune_kit::Button::new(format!("All sources ({shown})"))
                        .on_press(|s: &mut State| s.go(Screen::Sources))
                        .build(k)
                        .key("all-sources"),
                ),
            )
            .child(if pinned.is_empty() {
                let words = match s.engine {
                    Engine::Starting => "The sources are starting…",
                    _ => "Pin the sources you like and they are searched first.",
                };
                quiet(k, words)
            } else {
                row().w_full().flex_wrap().gaps(12.0, 12.0).children(tiles.collect::<Vec<_>>())
            }),
    );
    page = page.children(suggested(s, k, width));
    if s.popular.is_empty() { page } else { page.child(popular(s, k, width)) }
}

/// What people like who like what is read here.
fn suggested(s: &State, k: &Kit, width: f32) -> Option<El> {
    let list = &s.suggestions.list;
    if list.is_empty() {
        return s.suggesting.then(|| {
            row()
                .key("suggesting")
                .gap(10.0)
                .items_center()
                .child(rune_kit::Spinner::new().size(14.0).build(k))
                .child(quiet(k, "Looking for series like the ones you read…"))
        });
    }
    let (across, size) = columns(width);
    let cards = list.iter().take(across * 2).map(|suggestion| {
        let id = suggestion.title.id;
        let hide = icon_button(&icons::CLOSE, "Not for me")
            .on_press(move |s: &mut State| s.hide_suggestion(id))
            .build(k)
            .key(format!("not-for-me-{id}"));
        let about = format!("Like {}", suggestion.because);
        title_card_with(s, k, size, "for-you", &suggestion.title, &about, Some(hide))
            .help(format!("Because you read {}", suggestion.because))
    });
    let again = rune_kit::Button::new(if s.suggesting { "Looking…" } else { "Look again" })
        .disabled(s.suggesting)
        .on_press(|s: &mut State| s.suggest(true))
        .build(k)
        .key("suggest-again");
    let cards = row().w_full().flex_wrap().items_start().gaps(super::GAP, super::GAP).children(cards.collect::<Vec<_>>());
    Some(
        col()
            .w_full()
            .gap(14.0)
            .child(row().w_full().items_center().child(section(k, "Picked for you").grow(1.0)).child(again))
            .child(cards),
    )
}

/// What people read right now, on any source.
fn popular(s: &State, k: &Kit, width: f32) -> El {
    let (across, size) = columns(width);
    let cards = s.popular.iter().take(across * 2).map(|title| {
        title_card(s, k, size, "popular", title, &facts([title.kind_label(), title.status_label()]))
    });
    home::shelf(k, "Popular right now", None, cards.collect())
}

fn source_icon(s: &State, k: &Kit, source: &str, size: f32) -> El {
    let domain = s.source(source).map_or("", |i| i.domain.as_str());
    site_icon(s, k, domain, &s.source_title(source), size)
}

fn health(s: &State, source: &str) -> &'static str {
    match s.health.get(source).map_or("", String::as_str) {
        "" => "",
        "protected" => "Needs a browser",
        "auth" => "Needs an account",
        "browser" => "Doesn't work here",
        _ => "Had trouble",
    }
}

fn source_tile(s: &State, k: &Kit, source: &SourceInfo, width: f32) -> El {
    let name = source.name.clone();
    let about = match health(s, &source.name) {
        "" => facts([&source.language(), source.kind_label()]),
        words => words.to_string(),
    };
    row()
        .key(format!("source-{name}"))
        .role("button")
        .label(source.title.clone())
        .focusable(true)
        .w(width)
        .items_center()
        .gap(12.0)
        .padding(12.0)
        .radius(11.0)
        .fill(k.c.surface_base)
        .hover(k.c.hover)
        .press_scale(0.985)
        .on_press(move |s: &mut State| s.open_source(&name))
        .child(site_icon(s, k, &source.domain, &source.title, 34.0))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(words(source.title.clone(), 13.5, 580.0, k.c.text_base).truncate())
                .child(quiet(k, about).truncate()),
        )
}

// --- the list of sources -------------------------------------------------------------------------

const EVERY_LANGUAGE: &str = "All languages";

pub fn sources(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    let filter = s.source_filter.text.trim().to_lowercase();
    let mut shown: Vec<&SourceInfo> = s
        .sources
        .iter()
        .filter(|i| s.shows(i))
        .filter(|i| i.title.to_lowercase().contains(&filter) || i.domain.contains(&filter))
        .collect();
    shown.sort_by_key(|i| (!s.settings.is_pinned(&i.name), i.broken));
    let mut locales: Vec<String> = s.sources.iter().map(|i| i.locale.clone()).filter(|l| !l.is_empty()).collect();
    locales.sort_by_cached_key(|l| (l != "en", language_name(l)));
    locales.dedup();
    let mut names = vec![EVERY_LANGUAGE.to_string()];
    names.extend(locales.iter().map(|l| language_name(l)));
    let current = match &s.settings.languages[..] {
        [] => EVERY_LANGUAGE.to_string(),
        [one, ..] => language_name(one),
    };
    let language = Select::new("language", &names)
        .label("Language")
        .width(170.0)
        .current(Some(&current))
        .open(s.menu == Some("language"))
        .on_toggle(|s: &mut State| s.toggle_menu("language"))
        .on_close(|s: &mut State| s.menu = None)
        .on_choose(move |s: &mut State, label: &str, _: &mut Tx| {
            s.menu = None;
            let locale = locales.iter().find(|l| language_name(l) == label).cloned();
            s.settings.languages = locale.into_iter().collect();
            s.save_settings();
        })
        .build(k, layer);
    let adult = Switch::new(s.settings.adult)
        .standard()
        .label("Show adult sources")
        .on_toggle(|s: &mut State| {
            s.settings.adult = !s.settings.adult;
            s.save_settings();
        })
        .build(k)
        .key("adult");
    let page = col()
        .w_full()
        .h_full()
        .child(header(s, k, "Sources", count(shown.len(), "source"), row().child(adult)))
        .child(
            row()
                .w_full()
                .px(EDGE)
                .pb(14.0)
                .gap(12.0)
                .child(
                    field(
                        k,
                        "sources-filter",
                        &s.source_filter,
                        "Filter by name or address",
                        &icons::SEARCH,
                        |s| &mut s.source_filter,
                        |_, _| {},
                    )
                    .grow(1.0),
                )
                .child(language),
        );
    if shown.is_empty() {
        return page.child(match &s.engine {
            Engine::Starting => busy(k, "The sources are starting…"),
            Engine::Failed(e) => trouble(k, e, State::start_engine, Vec::new()),
            Engine::Ready => empty(k, &icons::SEARCH, "No such source", "Try another name or language.", None),
        });
    }
    let names: Rc<Vec<String>> = Rc::new(shown.iter().map(|i| i.name.clone()).collect());
    let (keys, kit) = (Rc::clone(&names), k.clone());
    let list = col().key("source-rows").w_full().px(EDGE - 10.0).pb(30.0).growth(GrowthSpec::default()).virtual_rows(
        names.len(),
        56.0,
        move |_: &State, i| keys[i].as_str().to_string().into(),
        move |s: &State, i| s.source(&names[i]).map_or_else(el, |info| source_row(s, &kit, info)),
    );
    page.child(scroll(k, "sources", list))
}

fn source_row(s: &State, k: &Kit, source: &SourceInfo) -> El {
    let (open, pin) = (source.name.clone(), source.name.clone());
    let pinned = s.settings.is_pinned(&source.name);
    let state = if source.broken { "Marked as broken" } else { health(s, &source.name) };
    row()
        .w_full()
        .items_center()
        .gap(13.0)
        .px(10.0)
        .py(8.0)
        .radius(10.0)
        .hover(k.c.hover)
        .role("button")
        .label(source.title.clone())
        .focusable(true)
        .on_press(move |s: &mut State| s.open_source(&open))
        .child(site_icon(s, k, &source.domain, &source.title, 32.0))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(words(source.title.clone(), 13.5, 560.0, k.c.text_base).truncate())
                .child(quiet(k, facts([&source.language(), source.kind_label(), &source.domain])).truncate()),
        )
        .children((!state.is_empty()).then(|| words(state, 12.0, 500.0, k.c.warning.fg)))
        .child(
            icon_button(
                if pinned { &icons::PINNED } else { &icons::PIN },
                if pinned { "Unpin" } else { "Pin, to search it first" },
            )
            .on_press(move |s: &mut State| s.toggle_pin(&pin))
            .build(k)
            .key("pin"),
        )
}

// --- one source ----------------------------------------------------------------------------------

/// A sort order by the name the parsers give it. Each needs its own label, as the menu tells them
/// apart by it.
fn order_label(order: &str) -> String {
    let label = match order {
        "UPDATED" => "Latest updates",
        "UPDATED_ASC" => "Oldest updates",
        "POPULARITY" => "Popular",
        "POPULARITY_ASC" => "Least popular",
        "POPULARITY_HOUR" => "Popular this hour",
        "POPULARITY_TODAY" => "Popular today",
        "POPULARITY_WEEK" => "Popular this week",
        "POPULARITY_MONTH" => "Popular this month",
        "POPULARITY_YEAR" => "Popular this year",
        "RATING" => "Best rated",
        "RATING_ASC" => "Worst rated",
        "NEWEST" => "Newest",
        "NEWEST_ASC" => "Oldest",
        "ALPHABETICAL" => "A to Z",
        "ALPHABETICAL_DESC" => "Z to A",
        "ADDED" => "Recently added",
        "ADDED_ASC" => "First added",
        "RELEVANCE" => "Best match",
        // A newer plugin may know more of them.
        other => return other.to_lowercase().replace('_', " "),
    };
    label.to_string()
}

pub fn source(s: &State, cx: &Cx<State>, k: &Kit, name: &str, layer: &mut Vec<El>) -> El {
    let info = s.source(name);
    let pinned = s.settings.is_pinned(name);
    let pin = name.to_string();
    let mut actions = row().child(
        icon_button(if pinned { &icons::PINNED } else { &icons::PIN }, if pinned { "Unpin" } else { "Pin" })
            .on_press(move |s: &mut State| s.toggle_pin(&pin))
            .build(k)
            .key("pin"),
    );
    if s.feed.as_ref().is_some_and(|f| f.source == name) {
        actions = actions.child(
            icon_button(&icons::SETTINGS, "This source's settings")
                .on_press(State::load_source_options)
                .build(k)
                .key("source-options"),
        );
    }
    if let Some(home) = info.and_then(SourceInfo::home) {
        actions = actions.child(open_link(k, "Open site", home).key("open-site"));
    }
    let about = info.map_or_else(String::new, |i| facts([&i.language(), i.kind_label(), &i.domain]));
    let page = col().w_full().h_full().child(header(s, k, s.source_title(name), about, actions));
    let Some(feed) = s.feed.as_ref().filter(|f| f.source == name) else {
        return page.child(busy(k, "Opening…"));
    };
    let page = page.child(feed_tools(s, k, feed, layer)).children(source_options(k, feed));
    if feed.items.is_empty() {
        return page.child(match &feed.trouble {
            Some(e) => trouble(k, e, |s: &mut State| s.refine_feed(|_| {}), Vec::new()),
            None if feed.done => {
                empty(k, &icons::SEARCH, "Nothing found", "This source has nothing that matches.", None)
            }
            None => busy(k, "Reading the site…"),
        });
    }
    let kit = k.clone();
    let mut page = page.child(grid(
        k,
        &format!("feed-{}", feed.id),
        feed.items.len(),
        room(cx),
        move |s, i, width| {
            let manga = s.feed.as_ref()?.items.get(i)?;
            let author = manga.authors.first().map_or("", String::as_str);
            Some(found(s, &kit, width, "feed", manga, facts([manga.state_label(), author])))
        },
        |s| {
            // After a failure the button below asks again; scrolling shouldn't hammer the site.
            if s.feed.as_ref().is_some_and(|f| f.trouble.is_none()) {
                s.load_more();
            }
        },
    ));
    if let Some(e) = &feed.trouble {
        page = page.child(
            row()
                .w_full()
                .px(EDGE)
                .py(10.0)
                .gap(12.0)
                .items_center()
                .child(words(format!("Couldn't get more: {}", e.message), 12.5, 500.0, k.c.warning.fg).grow(1.0))
                .child(button("Try again", &icons::RELOAD).on_press(State::load_more).build(k).key("more-again")),
        );
    }
    page
}

fn feed_tools(s: &State, k: &Kit, feed: &Feed, layer: &mut Vec<El>) -> El {
    let filters = feed.filters.clone().unwrap_or_default();
    let mut bar = row().w_full().px(EDGE).pb(16.0).gap(10.0).items_center();
    if feed.filters.is_none() || filters.search {
        bar = bar.child(
            field(
                k,
                "feed-search",
                &feed.words,
                "Search this source",
                &icons::SEARCH,
                |s| match &mut s.feed {
                    Some(feed) => &mut feed.words,
                    // The field goes away with the feed, so this is never typed into.
                    None => &mut s.query,
                },
                |s, _| {
                    let words = s.feed.as_ref().map(|f| f.words.text.trim().to_string()).unwrap_or_default();
                    s.refine_feed(|q| q.text = words);
                },
            )
            .grow(1.0),
        );
    } else {
        bar = bar.child(quiet(k, "This source can't be searched, only browsed").grow(1.0));
    }
    if filters.orders.len() > 1 {
        let labels: Vec<String> = filters.orders.iter().map(|o| order_label(o)).collect();
        let current = if feed.query.order.is_empty() { &filters.orders[0] } else { &feed.query.order };
        let orders = filters.orders.clone();
        bar = bar.child(
            Select::new("feed-order", &labels)
                .label("Order")
                .current(Some(&order_label(current)))
                .open(s.menu == Some("feed-order"))
                .on_toggle(|s: &mut State| s.toggle_menu("feed-order"))
                .on_close(|s: &mut State| s.menu = None)
                .on_choose(move |s: &mut State, label: &str, _: &mut Tx| {
                    s.menu = None;
                    let order = orders.iter().find(|o| order_label(o) == label).cloned();
                    s.refine_feed(|q| q.order = order.unwrap_or_default());
                })
                .build(k, layer),
        );
    }
    if !filters.tags.is_empty() {
        let on = feed.query.tags.len();
        bar = bar.child(
            button(if on > 0 { format!("Genres ({on})") } else { "Genres".to_string() }, &icons::TAGS)
                .expanded(feed.show_tags)
                .on_press(|s: &mut State| {
                    if let Some(feed) = &mut s.feed {
                        feed.show_tags = !feed.show_tags;
                    }
                })
                .build(k)
                .key("genres"),
        );
    }
    if !feed.show_tags {
        return bar;
    }
    let many = filters.many_tags;
    let chips = filters.tags.iter().map(|tag| {
        let on = feed.query.tags.iter().any(|(_, key)| *key == tag.key);
        let tag = (tag.title.clone(), tag.key.clone());
        chip(k, format!("genre-{}", tag.1), tag.0.clone(), on).on_press(move |s: &mut State| {
            let tag = tag.clone();
            s.refine_feed(|q| {
                let had = q.tags.iter().any(|(_, key)| *key == tag.1);
                q.tags.retain(|(_, key)| many && *key != tag.1);
                if !had {
                    q.tags.push(tag);
                }
            });
        })
    });
    col().w_full().child(bar).child(
        el().w_full().max_h(190.0).pb(14.0).child(
            col()
                .key("genre-list")
                .w_full()
                .max_h(176.0)
                .scroll(rune::ScrollSpec { stick_bottom: false })
                .child(row().w_full().px(EDGE).flex_wrap().gaps(6.0, 6.0).children(chips.collect::<Vec<_>>())),
        ),
    )
}

/// The source's own settings: mostly the address it is read at, which sites change often.
fn source_options(k: &Kit, feed: &Feed) -> Option<El> {
    let options = feed.options.as_ref()?;
    let mut panel = col()
        .mx(EDGE)
        .mb(16.0)
        .padding(16.0)
        .gap(12.0)
        .radius(12.0)
        .fill(k.c.surface_base)
        .child(section(k, "This source's settings"));
    if options.is_empty() {
        panel = panel.child(quiet(k, "It has none."));
    }
    for option in options {
        let (name, about) = match option.key.as_str() {
            "flaresolverr" => ("FlareSolverr", "Retry browser checks using the local service on port 8191."),
            "domain" => ("Address", "Change this when the site has moved."),
            "user_agent" => ("User agent", "How the app introduces itself to the site."),
            "img_server" => ("Picture server", "Try another one when pages don't load."),
            "show_suspicious" => ("Suspicious content", "Show what the site marks as suspicious."),
            "split_translations" => ("Split translations", "List each team's chapters on their own."),
            // These are about Kotatsu's own browser and its own update checks.
            "intercept_cloudflare" | "disable_updates" => continue,
            key => (key, ""),
        };
        let key = option.key.clone();
        let line = row().w_full().items_center().gap(14.0).child(
            col()
                .w(230.0)
                .gap(2.0)
                .child(words(name.to_string(), 13.0, 560.0, k.c.text_base))
                .child(quiet(k, about).wrap()),
        );
        panel = panel.child(match option.value.as_str() {
            "true" | "false" => {
                let on = option.value == "true";
                line.child(
                    Switch::new(on)
                        .standard()
                        .label(name)
                        .hide_label()
                        .on_toggle(move |s: &mut State| s.set_source_option(key.clone(), (!on).to_string()))
                        .build(k),
                )
            }
            _ if !option.options.is_empty() => {
                let chips = option.options.iter().map(|value| {
                    let (key, value) = (key.clone(), value.clone());
                    chip(k, format!("set-{key}-{value}"), value.clone(), value == option.value)
                        .on_press(move |s: &mut State| s.set_source_option(key.clone(), value.clone()))
                });
                line.child(row().grow(1.0).min_w(0.0).flex_wrap().gaps(6.0, 6.0).children(chips.collect::<Vec<_>>()))
            }
            _ => match feed.option_edit.as_ref().filter(|(editing, _)| *editing == option.key) {
                None => {
                    let value = option.value.clone();
                    line.child(words(option.value.clone(), 13.0, 450.0, k.c.text_base).truncate().grow(1.0)).child(
                        rune_kit::Button::new("Change")
                            .on_press(move |s: &mut State| {
                                if let Some(feed) = &mut s.feed {
                                    feed.option_edit = Some((key.clone(), rune::TextEdit::new(&value)));
                                }
                            })
                            .build(k)
                            .key(format!("change-{}", option.key)),
                    )
                }
                Some((_, edit)) => {
                    let save = move |s: &mut State| {
                        let edit = s.feed.as_ref().and_then(|f| f.option_edit.as_ref());
                        if let Some(value) = edit.map(|(_, edit)| edit.text.to_string()) {
                            s.set_source_option(key.clone(), value);
                        }
                    };
                    let submit = save.clone();
                    line.child(
                        TextInput::new(edit)
                            .large()
                            .width(None)
                            .label(name)
                            .on_edit(|s: &mut State| match s.feed.as_mut().and_then(|f| f.option_edit.as_mut()) {
                                Some((_, edit)) => edit,
                                // The field goes away with the edit, so this is never typed into.
                                None => &mut s.query,
                            })
                            .on_submit(move |s: &mut State, _: &mut Tx| submit(s))
                            .build(k)
                            .key("option-field")
                            .grow(1.0),
                    )
                    .child(primary("Save").on_press(save).build(k).key("option-save"))
                }
            },
        });
    }
    Some(panel)
}

// --- the same series elsewhere -------------------------------------------------------------------

pub fn alternatives(s: &State, cx: &Cx<State>, k: &Kit, id: i64) -> El {
    let Some(r) = s.record(id) else { return el() };
    let again = button("Look again", &icons::RELOAD)
        .on_press(move |s: &mut State| s.find_alternatives(id))
        .build(k)
        .key("look-again");
    let about = format!("Now on {}", s.source_title(&r.manga.source));
    let page = col().w_full().h_full().child(header(s, k, r.display_title().to_string(), about, row().child(again)));
    let Some(found_by) = s.alternatives.as_ref().filter(|a| a.of == id) else {
        return page.child(busy(k, "Looking…"));
    };
    let (across, size) = columns(room(cx));
    let mut list = col().w_full().gap(8.0).child(
        row().w_full().items_center().gap(12.0).pb(4.0).child(section(k, "On other sources")).children(
            found_by.searching.then(|| {
                row()
                    .gap(9.0)
                    .items_center()
                    .child(rune_kit::Spinner::new().size(13.0).build(k))
                    .child(quiet(k, format!("{} of {} asked", found_by.answered, found_by.asked)))
            }),
        ),
    );
    let ours = r.manga.chapters.iter().map(|c| c.real_number()).fold(0.0, f64::max);
    for m in &found_by.matches {
        list = list.child(match_row(s, k, id, ours, m));
    }
    if found_by.matches.is_empty() {
        let words = match (found_by.searching, s.engine == Engine::Ready) {
            (_, false) => "The sources aren't running yet. Look again in a moment.",
            (true, _) => "Nothing yet.",
            _ => "None of your sources has it. Show more languages in Sources to widen the search.",
        };
        list = list.child(quiet(k, words));
    }
    let mut body = col().w_full().px(EDGE).pb(36.0).gap(32.0).child(list);
    if let Some(about) = &found_by.about {
        let related = |medium: Medium, prefix: &str| -> Vec<El> {
            let titles = about.relations.iter().filter(|(_, t)| t.medium == medium && t.format != "MUSIC");
            titles.take(across).map(|(how, t)| title_card(s, k, size, prefix, t, relation_label(how))).collect()
        };
        let anime = related(Medium::Anime, "anime");
        if !anime.is_empty() {
            body = body.child(home::shelf(k, "To watch", None, anime));
        }
        let manga = related(Medium::Manga, "manga");
        if !manga.is_empty() {
            body = body.child(home::shelf(k, "From the same story", None, manga));
        }
        if !about.similar.is_empty() {
            let cards = about.similar.iter().take(across * 2);
            let cards = cards.map(|t| title_card(s, k, size, "similar", t, t.kind_label())).collect();
            body = body.child(home::shelf(k, "People who like it also like", None, cards));
        }
    }
    if !found_by.related.is_empty() {
        let cards = found_by.related.iter().take(across * 2);
        let cards = cards.map(|m| found(s, k, size, "related", m, m.state_label().to_string())).collect();
        let title = format!("Similar on {}", s.source_title(&r.manga.source));
        body = body.child(home::shelf(k, &title, None, cards));
    }
    page.child(scroll(k, "alternatives", body))
}

pub fn relation_label(how: &str) -> &'static str {
    match how {
        "ADAPTATION" => "Adaptation",
        "SOURCE" => "Original",
        "PREQUEL" => "Prequel",
        "SEQUEL" => "Sequel",
        "SIDE_STORY" => "Side story",
        "SPIN_OFF" => "Spin-off",
        "PARENT" => "Main story",
        "ALTERNATIVE" => "Another version",
        "SUMMARY" => "Summary",
        _ => "Related",
    }
}

/// A title from AniList, which opens its page or a search for it. A heart adds it right away: an
/// anime to the list, anything else to the library.
pub fn title_card(s: &State, k: &Kit, width: f32, prefix: &str, title: &Title, about: &str) -> El {
    title_card_with(s, k, width, prefix, title, about, None)
}

/// The same with another button in the corner.
fn title_card_with(
    s: &State,
    k: &Kit,
    width: f32,
    prefix: &str,
    title: &Title,
    about: &str,
    more: Option<El>,
) -> El {
    let (open, keep, id) = (title.clone(), title.clone(), title.id);
    let anime = title.medium == Medium::Anime;
    let badge = if anime {
        s.anime.entry(id).map(|w| w.state.label().to_string())
    } else {
        s.has_title(title).then(|| "In library".to_string())
    };
    let add = if s.adding.iter().any(|a| a.title.id == id) {
        Some(el().size(24.0, 24.0).center().child(rune_kit::Spinner::new().size(13.0).build(k)))
    } else {
        badge.is_none().then(|| {
            icon_button(&icons::HEART, if anime { "Add to your list" } else { "Add to your library" })
                .on_press(move |s: &mut State| {
                    if anime {
                        s.plan_anime(keep.clone());
                    } else {
                        s.keep_title(keep.clone());
                    }
                })
                .build(k)
                .key(format!("{prefix}-add-{id}"))
        })
    };
    let about_right = if !anime && title.count > 0 {
        format!("{} ch", title.count)
    } else {
        String::new()
    };
    card(
        s,
        k,
        width,
        Card {
            key: format!("{prefix}-{id}"),
            cover: &title.cover,
            title: &title.title,
            about: about.to_string(),
            about_right,
            fresh: s.anime.entry(id).filter(|_| anime).map_or(0, |w| w.fresh as usize),
            badge,
            ..Default::default()
        },
    )
    .on_press(move |s: &mut State| s.open_title(open.clone()))
    .child(corner(add.into_iter().chain(more).collect()))
}

fn match_row(s: &State, k: &Kit, from: i64, ours: f64, m: &Match) -> El {
    let (open, switch) = (m.manga.clone(), m.manga.clone());
    let latest = m.latest;
    let ahead = latest - ours;
    let state = if m.manga.chapters.is_empty() {
        ("Chapters unknown".to_string(), k.c.text_faint)
    } else if m.foreign {
        ("Not in your language".to_string(), k.c.warning.fg)
    } else if m.has_gaps() {
        ("Many chapters missing".to_string(), k.c.warning.fg)
    } else if ahead >= 1.0 {
        (format!("{} ahead", number_label(ahead.floor())), k.c.success.fg)
    } else if ahead <= -1.0 {
        (format!("{} behind", number_label(-ahead.ceil())), k.c.text_faint)
    } else {
        ("As far as yours".to_string(), k.c.text_muted)
    };
    let chapters = if m.manga.chapters.is_empty() {
        String::new()
    } else {
        format!("{}, latest {}", count(m.chapters, "chapter"), number_label(latest))
    };
    row()
        .key(format!("match-{}", m.manga.id))
        .w_full()
        .items_center()
        .gap(14.0)
        .padding(12.0)
        .radius(12.0)
        .fill(k.c.surface_base)
        .child(cover(s, &m.manga.source, &m.manga.cover, &m.manga.title, 48.0, 68.0))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(4.0)
                .child(
                    row()
                        .gap(8.0)
                        .items_center()
                        .child(source_icon(s, k, &m.manga.source, 16.0))
                        .child(words(s.source_title(&m.manga.source), 14.0, 600.0, k.c.text_base)),
                )
                .child(quiet(k, m.manga.title.clone()).truncate())
                .child(quiet(k, facts([&chapters, m.manga.state_label()]))),
        )
        .child(words(state.0, 12.5, 560.0, state.1))
        .child(
            rune_kit::Button::new("Open")
                .on_press(move |s: &mut State| s.open_found(open.clone()))
                .build(k)
                .key("open"),
        )
        .child(
            button("Switch to this", &icons::SWAP)
                .help("Read it here from now on, with what you read marked")
                .disabled(m.manga.chapters.is_empty())
                .on_press(move |s: &mut State| s.switch_to(from, switch.clone()))
                .build(k)
                .key("switch"),
        )
}
