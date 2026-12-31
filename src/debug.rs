//! Opt-in debugging: an event log and a small control server on this computer only, both started
//! by `--debug`. They are for driving a real window from a terminal; without the flag nothing
//! here runs.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use rune::AppHandle;
use serde_json::{Value, json};

use crate::app::{Engine, Screen, State};
use crate::browse::Hits;
use crate::cache;
use crate::download::Order;
use crate::reader::{Opening, Start};
use crate::store::{ReadMode, Shelf};

static ENABLED: AtomicBool = AtomicBool::new(false);
static LOG_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub fn enable() {
    ENABLED.store(true, Ordering::Relaxed);
}

pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// Appends one event to `cache/debug/log.jsonl`. No-op unless `--debug` was given.
pub fn event(name: &str, fields: Value) {
    if !enabled() {
        return;
    }
    write_event(name, fields);
}

/// Appends one event to `cache/debug/log.jsonl` even when `--debug` was not passed, so
/// runtime issues like anime A/V desync are always captured for inspection.
pub fn always_event(name: &str, fields: Value) {
    write_event(name, fields);
}

fn write_event(name: &str, mut fields: Value) {
    if let Value::Object(map) = &mut fields {
        map.insert("at".into(), json!(cache::now_ms()));
        map.insert("event".into(), json!(name));
        map.insert(
            "thread".into(),
            json!(std::thread::current().name().unwrap_or("unnamed")),
        );
    }
    let text = fields.to_string();
    let _guard = LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = cache::debug_log_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{text}");
    }
}

/// Logs every panic (including the ones caught around a page fetch) with its thread and location.
pub fn install_panic_hook() {
    if !enabled() {
        return;
    }
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let location = info
            .location()
            .map(|l| format!("{}:{}", l.file(), l.line()))
            .unwrap_or_default();
        let message = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "panic".to_string()
        };
        event("panic", json!({ "message": message, "location": location }));
        default(info);
    }));
}

/// The text of a caught panic payload, for putting in a page's error.
pub fn panic_text(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "panic".to_string()
    }
}

/// Starts the control server on `127.0.0.1`, on `port` or a free one if it is taken.
pub fn start_server(handle: AppHandle<State>, port: u16) {
    std::thread::spawn(move || {
        let listener = TcpListener::bind(("127.0.0.1", port))
            .or_else(|_| TcpListener::bind(("127.0.0.1", 0)));
        let Ok(listener) = listener else {
            event("debug_server_failed", json!({ "port": port }));
            return;
        };
        let actual = listener.local_addr().map(|a| a.port()).unwrap_or(port);
        if let Some(parent) = cache::debug_port_path().parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(cache::debug_port_path(), actual.to_string());
        println!("[debug] control server: http://127.0.0.1:{actual}");
        event("debug_server", json!({ "port": actual }));
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let handle = handle.clone();
            std::thread::spawn(move || {
                let _ = handle_http(&mut stream, &handle);
            });
        }
    });
}

fn handle_http(stream: &mut TcpStream, handle: &AppHandle<State>) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let Some((method, path, body)) = read_request(stream)? else {
        return respond(stream, 400, &json!({"ok": false, "error": "bad request"}));
    };
    let (route, query) = path.split_once('?').unwrap_or((path.as_str(), ""));
    let body: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    let route = route.to_string();
    let answer = match (method.as_str(), route.as_str()) {
        ("GET", "/log") => json!({"ok": true, "lines": tail_log(query)}),
        ("GET", "/state") => with_state(handle, |s| json!({"ok": true, "state": state(s)})),
        ("POST", _) => with_state(handle, move |s| match act(s, &route[1..], &body) {
            Ok(()) => json!({"ok": true, "state": state(s)}),
            Err(e) => json!({"ok": false, "error": e}),
        }),
        _ => json!({"ok": false, "error": "no such thing"}),
    };
    respond(stream, if answer["ok"] == true { 200 } else { 400 }, &answer)
}

/// Does what a person could do with the mouse.
fn act(s: &mut State, what: &str, with: &Value) -> Result<(), String> {
    let id = || with["id"].as_i64().ok_or("which id?");
    let words = || with["words"].as_str().ok_or("which words?");
    let by = with["by"].as_f64().unwrap_or(1.0);
    match what {
        "tab" => {
            let tabs = [
                ("home", Screen::Home),
                ("library", Screen::Library),
                ("browse", Screen::Browse),
                ("anime", Screen::Anime),
                ("history", Screen::History),
                ("bookmarks", Screen::Marks),
                ("stats", Screen::Stats),
                ("downloads", Screen::Downloads),
                ("music", Screen::Music),
                ("settings", Screen::Settings),
                ("sources", Screen::Sources),
            ];
            let to = tabs.into_iter().find(|(name, _)| *name == words().unwrap_or_default());
            if s.screen == Screen::Reader {
                s.close_reader();
            }
            s.tab(to.ok_or("no such screen")?.1);
        }
        "back" => s.back(),
        "search" => {
            s.query.replace_text(words()?);
            s.tab(Screen::Browse);
            s.start_search();
        }
        "hit" => {
            let source = words()?;
            let hits = s.search.iter().flat_map(|f| &f.results).find(|(name, _)| name == source);
            let Some((_, Hits::Found(items))) = hits else { return Err("no hits there".into()) };
            let manga = items.first().cloned().ok_or("no hits there")?;
            s.open_found(manga);
        }
        "source" => s.open_source(words()?),
        "series" => s.open_series(id()?),
        "keep" => s.set_shelf(id()?, Some(Shelf::Reading)),
        "reload" => s.load_series(id()?),
        "alternatives" => s.go(Screen::Alternatives(id()?)),
        "switch" => {
            let source = words()?;
            let found = s.alternatives.as_ref().ok_or("nothing was looked for")?;
            let to = found.matches.iter().find(|m| m.manga.source == source).ok_or("not there")?;
            let (from, to) = (found.of, to.manga.clone());
            s.switch_to(from, to);
        }
        "continue" => s.continue_reading(id()?),
        "read" => {
            let (id, number) = (id()?, with["chapter"].as_f64().ok_or("which chapter?")?);
            let chapters = s.record(id).map(|r| r.chapters().into_iter().cloned().collect::<Vec<_>>());
            let mut chapters = chapters.ok_or("no such series")?.into_iter();
            let chapter = chapters.find(|c| c.real_number() == number).ok_or("no such chapter")?;
            let page = with["page"].as_u64().unwrap_or(0) as usize;
            s.open_chapter(id, chapter.id, Start::Page(page, 0.0));
        }
        "scroll" => s.scroll_by(by as f32),
        "share" => s.scroll_to_share(by as f32),
        "page" => s.turn_page(by as isize),
        "chapter" => s.turn_chapter(by as isize),
        "auto" => s.toggle_auto(),
        "faster" => s.step_auto_speed(by as isize),
        "mark" => s.toggle_mark(),
        "open mark" => {
            let mark = s.marks().first().map(|(r, m)| (r.manga.id, m.id)).ok_or("no bookmarks")?;
            s.open_mark(mark.0, mark.1);
        }
        "suggest" => s.suggest(true),
        "bars" => s.reader_bars = by > 0.0,
        "mode" => s.set_mode(match words()? {
            "manga" => ReadMode::Manga,
            "comic" => ReadMode::Comic,
            "manga pairs" => ReadMode::MangaPairs,
            "comic pairs" => ReadMode::ComicPairs,
            "down" => ReadMode::Down,
            "spaced" => ReadMode::Spaced,
            _ => ReadMode::Webtoon,
        }),
        "download" => {
            let (id, from) = (id()?, with["from"].as_f64().unwrap_or(f64::NEG_INFINITY));
            let to = with["to"].as_f64().unwrap_or(f64::INFINITY);
            let r = s.record(id).ok_or("no such series")?;
            let chapters = r.chapters().into_iter().filter(|c| (from..=to).contains(&c.real_number()));
            let chapters = chapters.cloned().collect();
            s.download(id, chapters, false);
        }
        "pause" => s.order(Order::PauseAll),
        "resume" => s.order(Order::ResumeAll),
        "cancel" => s.order(Order::CancelAll),
        "plugin" => {
            s.plugin_from.replace_text(words()?);
            s.tab(Screen::Settings);
        }
        "backup" => s.back_up(crate::backup::Why::Asked),
        "restore" => s.ask_restore(words()?.into()),
        "yes" => s.confirmed(),
        "check" => s.check_for_new(true, false),
        "watch" => s.watch_anime_episode(id()?, words()?.to_string()),
        "leave" => s.close_watch(),
        "check-episodes" => s.check_for_episodes(),
        "import" => s.import_backup(words()?.into()),
        "songs" => {
            let list = s.music.open.unwrap_or_else(|| s.new_playlist());
            s.add_songs(list, vec![words()?.into()]);
        }
        "music" => s.toggle_music(),
        "song" => s.skip_song(by as isize),
        "seek" => s.seek_song(by),
        "anime" => {
            s.anime.query.replace_text(words()?);
            s.tab(Screen::Anime);
            s.search_anime();
        }
        "title" => {
            let title = s.anime.title(id()?).cloned().ok_or("no such title")?;
            s.open_title(title);
        }
        other => return Err(format!("can't {other}")),
    }
    Ok(())
}

fn state(s: &State) -> Value {
    let totals = s.totals();
    json!({
        "screen": format!("{:?}", s.screen),
        "trail": s.trail.len(),
        "engine": match &s.engine {
            Engine::Starting => "starting".to_string(),
            Engine::Ready => "ready".to_string(),
            Engine::Failed(e) => format!("failed: {e}"),
        },
        "sources": s.sources.len(),
        "plugins": s.plugins.as_ref().map(|p| {
            let all = p.active.iter().map(|p| json!([p.id, p.sources, p.builtin, p.origin]));
            json!({"active": all.collect::<Vec<_>>(), "problems": p.problems})
        }),
        "plugin_work": s.plugin_work,
        "note": s.note.as_ref().map(|n| &n.text),
        "checking": s.checking,
        "bringing": s.bringing,
        "asking": s.confirm.as_ref().map(|c| &c.body),
        "last_backup": s.last_backup,
        "music": {
            "playing": s.music.playing,
            "song": s.music.now.as_ref().map(|now| s.music.title(&now.song).0),
            "playlist": s.music.now.as_ref().map(|now| now.playlist),
            "at": s.music.player.position().at,
            "of": s.music.player.position().seconds,
            "unmeasured": s.music.unmeasured(),
            "missed": s.music.player.missed(),
            "songs": s.music.saved.songs,
        },
        "watching": s.watching.as_ref().map(|w| json!({"episode": w.episode, "at": w.position()})),
        "places": s.anime.places,
        "episodes": s.anime.list.iter().map(|w| json!([w.title.title, w.seen, w.fresh])).collect::<Vec<_>>(),
        "loading": s.loading.len(),
        "troubles": s.troubles.iter().map(|(id, e)| (id.to_string(), json!(e.message))).collect::<serde_json::Map<_, _>>(),
        "records": s.records.values().filter(|r| r.is_kept()).map(|r| json!({
            "id": r.manga.id,
            "title": r.manga.title,
            "source": r.manga.source,
            "in_library": r.in_library,
            "chapters": r.manga.chapters.len(),
            "read": r.read.len(),
            "unread": r.unread(),
            "fresh": r.news(),
            "last": r.last,
            "genres": crate::genres::genres_of(r),
            "music": s.music_of(r.manga.id).and_then(|id| s.music.playlist(id)).map(|p| &p.name),
        })).collect::<Vec<_>>(),
        "search": s.search.as_ref().map(|f| f.results.iter().map(|(name, hits)| match hits {
            Hits::Waiting => json!([name, "waiting"]),
            Hits::Found(items) => json!([name, items.len(), items.first().map(|m| &m.title)]),
            Hits::Failed(e) => json!([name, e.message]),
        }).collect::<Vec<_>>()),
        "feed": s.feed.as_ref().map(|f| json!({
            "source": f.source, "items": f.items.len(), "loading": f.loading, "done": f.done,
            "trouble": f.trouble.as_ref().map(|e| &e.message),
            "filters": f.filters.as_ref().map(|f| f.tags.len()),
        })),
        "alternatives": s.alternatives.as_ref().map(|a| json!({
            "asked": a.asked, "answered": a.answered, "searching": a.searching,
            "matches": a.matches.iter().map(|m| json!([
                m.manga.source, m.manga.title, m.chapters, m.latest, m.has_gaps()
            ])).collect::<Vec<_>>(),
            "about": a.about.as_ref().map(|t| json!([t.title, t.similar.len(), t.relations.len()])),
            "related": a.related.len(),
        })),
        "reading": s.reading.as_ref().map(|r| json!({
            "series": r.series,
            "chapter": r.chapter.label(),
            "opening": match &r.opening {
                Opening::Listing => "listing".to_string(),
                Opening::Ready => "ready".to_string(),
                Opening::Failed(e) => format!("failed: {e}"),
            },
            "page": r.page.get(),
            "native": r.native.get(),
            "pages": r.count(),
            "at_end": r.at_end.get(),
            "next": r.after.as_ref().map(|n| json!({
                "chapter": n.chapter.label(),
                "pages": n.count(),
                "decoded": n.pixels.iter().filter(|p| p.ready()).count(),
            })),
            "decoded": r.pixels.iter().enumerate().filter(|(_, p)| p.ready()).map(|(i, _)| i).collect::<Vec<_>>(),
            "failed": r.failed,
            "strip": [s.strip_width.get(), s.strip_max.get(), s.strip_height.get()],
        })),
        "queue": {
            "paused": s.queue.paused, "active": s.queue.active, "queued": s.queue.queued,
            "held": s.queue.held, "failed": s.queue.failed, "completed": s.queue.completed,
            "jobs": s.queue.jobs.iter().map(|j| json!([j.label, format!("{:?}", j.status)])).collect::<Vec<_>>(),
        },
        "auto": s.auto.is_some(),
        "offset": s.reading.as_ref().filter(|r| r.count() > 0).map(|r| r.strip_offset(s.strip_width.get())),
        "marks": s.marks().iter().map(|(_, m)| m).collect::<Vec<_>>(),
        "suggesting": s.suggesting,
        "suggestions": s.suggestions.list.iter().map(|t| json!([t.title.title, t.because, t.title.genres])).collect::<Vec<_>>(),
        "log": s.log,
        "totals": [totals.chapters, totals.series, totals.genres.iter().take(8).collect::<Vec<_>>(), totals.most.iter().take(5).collect::<Vec<_>>()],
        "stored": s.cache.downloaded.len(),
        "anime": {"results": s.anime.results.len(), "list": s.anime.list.len(), "loading": s.anime.loading, "checking": s.anime.checking},
    })
}

fn with_state(
    handle: &AppHandle<State>,
    f: impl FnOnce(&mut State) -> Value + Send + 'static,
) -> Value {
    let (tx, rx) = std::sync::mpsc::channel();
    handle.update(move |s, _| {
        let _ = tx.send(f(s));
    });
    let late = json!({"ok": false, "error": "the app did not answer in time"});
    rx.recv_timeout(Duration::from_secs(5)).unwrap_or(late)
}

fn read_request(stream: &mut TcpStream) -> std::io::Result<Option<(String, String, String)>> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            return Ok(None);
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = find(&buf, b"\r\n\r\n") {
            break pos;
        }
        if buf.len() > 64 * 1024 {
            return Ok(None);
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut body = buf[header_end + 4..].to_vec();
    let length = head
        .lines()
        .find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().ok())
                .flatten()
        })
        .unwrap_or(0);
    while body.len() < length {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(length);
    let mut parts = head.lines().next().unwrap_or("").split_whitespace();
    let method = parts.next().unwrap_or("GET").to_ascii_uppercase();
    let path = parts.next().unwrap_or("/").to_string();
    Ok(Some((
        method,
        path,
        String::from_utf8_lossy(&body).to_string(),
    )))
}

fn respond(stream: &mut TcpStream, status: u16, body: &Value) -> std::io::Result<()> {
    let text = body.to_string();
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        _ => "Error",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        text.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(text.as_bytes())?;
    stream.flush()
}

fn tail_log(query: &str) -> Vec<Value> {
    let count = query
        .split('&')
        .find_map(|part| part.strip_prefix("n="))
        .and_then(|value| value.parse().ok())
        .unwrap_or(200);
    let text = std::fs::read_to_string(cache::debug_log_path()).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    lines
        .iter()
        .rev()
        .take(count)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}
