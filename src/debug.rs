//! Opt-in debugging: a JSONL event log and a tiny localhost control server, both started by
//! `--debug`. Nothing here runs unless the flag is given, so the normal app pays one atomic load
//! per logged point and nothing else.
//!
//! The control server is deliberately small: plain HTTP/1.1 over a loopback socket, one request
//! per connection, JSON in and out. It is a tool for driving a real window from a terminal, not
//! an API for other software.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use rune::AppHandle;
use serde_json::{Value, json};

use crate::{
    ReadMode, ReadState, Reader, ReadingStatus, Screen, State, ZoomMode, anchor_offset, cache,
    chapter_number,
};

static ENABLED: AtomicBool = AtomicBool::new(false);
static LOG_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub(crate) fn enable() {
    ENABLED.store(true, Ordering::Relaxed);
}

pub(crate) fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// Appends one event to `cache/debug/log.jsonl`. No-op unless `--debug` was given.
pub(crate) fn event(name: &str, fields: Value) {
    if !enabled() {
        return;
    }
    let mut line = fields;
    if let Value::Object(map) = &mut line {
        map.insert("at".into(), json!(cache::now_ms()));
        map.insert("event".into(), json!(name));
        map.insert(
            "thread".into(),
            json!(std::thread::current().name().unwrap_or("unnamed")),
        );
    }
    let text = line.to_string();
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
pub(crate) fn install_panic_hook() {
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
pub(crate) fn panic_text(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "panic".to_string()
    }
}

/// Starts the control server on `127.0.0.1`, on `port` or a free one if it is taken.
pub(crate) fn start_server(handle: AppHandle<State>, port: u16) {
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
    let Some((method, path, raw_body)) = read_request(stream)? else {
        return respond(stream, 400, &json!({"ok": false, "error": "bad request"}));
    };
    let (route, query) = path.split_once('?').unwrap_or((path.as_str(), ""));
    let body: Value = if raw_body.trim().is_empty() {
        Value::Null
    } else {
        serde_json::from_str(&raw_body).unwrap_or(Value::Null)
    };
    let response = match (method.as_str(), route) {
        ("GET", "/health") => json!({"ok": true, "app": "otaku-tracker"}),
        ("GET", "/state") => {
            with_state(handle, |s| ok(s)).unwrap_or_else(not_in_time)
        }
        ("GET", "/log") => json!({"ok": true, "lines": tail_log(query)}),
        ("POST", "/goto") => goto(handle, &body),
        ("POST", "/open") => open(handle, &body),
        ("POST", "/turn") => turn(handle, &body),
        ("POST", "/scroll") => scroll(handle, &body),
        ("POST", "/retry-page") => retry_page(handle, &body),
        ("POST", "/clear-chapter") => clear_chapter(handle, &body),
        ("POST", "/download-range") => download_range(handle, &body),
        _ => json!({"ok": false, "error": format!("unknown route {method} {route}")}),
    };
    let status = if response["ok"].as_bool().unwrap_or(false) {
        200
    } else {
        400
    };
    respond(stream, status, &response)
}

fn ok(s: &State) -> Value {
    json!({"ok": true, "state": state_json(s)})
}

fn not_in_time() -> Value {
    json!({"ok": false, "error": "the app did not answer in time"})
}

fn goto(handle: &AppHandle<State>, body: &Value) -> Value {
    let screen = body["screen"].as_str().unwrap_or("").to_string();
    let entry = body["entry"].as_u64().unwrap_or(0) as usize;
    with_state(handle, move |s| {
        match screen.as_str() {
            "recent" => s.screen = Screen::Recent,
            "library" => s.screen = Screen::Library,
            "explore" => s.screen = Screen::Explore,
            "downloads" => {
                s.downloaded = cache::downloaded_chapters();
                s.screen = Screen::Downloads;
            }
            "settings" => s.screen = Screen::Settings,
            "entry" => {
                s.ensure_reader(entry);
                s.screen = Screen::Entry(entry);
            }
            other => return json!({"ok": false, "error": format!("unknown screen {other}")}),
        }
        event("debug_goto", json!({"screen": screen}));
        ok(s)
    })
    .unwrap_or_else(not_in_time)
}

fn open(handle: &AppHandle<State>, body: &Value) -> Value {
    let entry = body["entry"].as_u64().unwrap_or(0) as usize;
    let chapter = body["chapter"].as_f64();
    let index = body["index"].as_u64().map(|i| i as usize);
    let page = body["page"].as_u64().unwrap_or(0) as usize;
    with_state(handle, move |s| {
        s.ensure_reader(entry);
        let picked = {
            let Some(Reader { state: ReadState::Ready(series), .. }) = s.readers.get(&entry)
            else {
                return json!({"ok": false, "error": "no cached series for that entry"});
            };
            let picked = match (index, chapter) {
                (Some(i), _) => Some(i),
                (_, Some(n)) => series
                    .chapters
                    .iter()
                    .position(|c| chapter_number(&c.label) == Some(n)),
                _ => None,
            };
            match picked.filter(|i| *i < series.chapters.len()) {
                Some(i) => (i, series.chapters[i].label.clone()),
                None => return json!({"ok": false, "error": "chapter not found"}),
            }
        };
        event(
            "debug_open",
            json!({"entry": entry, "chapter": picked.0, "label": picked.1, "page": page}),
        );
        s.open_chapter_at(entry, picked.0, page);
        json!({"ok": true, "chapter": picked.0, "state": state_json(s)})
    })
    .unwrap_or_else(not_in_time)
}

fn turn(handle: &AppHandle<State>, body: &Value) -> Value {
    let delta = body["delta"].as_i64().unwrap_or(1) as isize;
    with_state(handle, move |s| {
        s.turn_chapter(delta);
        json!({"ok": true, "state": state_json(s)})
    })
    .unwrap_or_else(not_in_time)
}

fn scroll(handle: &AppHandle<State>, body: &Value) -> Value {
    let dy = body["dy"].as_f64().unwrap_or(0.0) as f32;
    with_state(handle, move |s| {
        crate::scroll_by(s, dy);
        json!({"ok": true, "state": state_json(s)})
    })
    .unwrap_or_else(not_in_time)
}

fn retry_page(handle: &AppHandle<State>, body: &Value) -> Value {    let asked = body["page"].as_u64().map(|p| p as usize);
    with_state(handle, move |s| {
        let page = asked.or_else(|| {
            s.reading.as_ref().map(|r| {
                if s.settings.mode == ReadMode::Webtoon {
                    r.scroll_page.get()
                } else {
                    r.page
                }
            })
        });
        match page {
            Some(page) => {
                s.retry_page(page);
                json!({"ok": true, "page": page, "state": state_json(s)})
            }
            None => json!({"ok": false, "error": "not reading"}),
        }
    })
    .unwrap_or_else(not_in_time)
}

fn clear_chapter(handle: &AppHandle<State>, body: &Value) -> Value {
    let entry = body["entry"].as_u64().map(|i| i as usize);
    let chapter = body["chapter"].as_f64();
    let index = body["index"].as_u64().map(|i| i as usize);
    with_state(handle, move |s| {
        if entry.is_none() && chapter.is_none() && index.is_none() {
            if s.reading.is_none() {
                return json!({"ok": false, "error": "not reading"});
            }
            s.refresh_chapter();
            return json!({"ok": true, "cleared": "the open chapter"});
        }
        let entry = entry.unwrap_or(0);
        s.ensure_reader(entry);
        let picked = {
            let Some(Reader { state: ReadState::Ready(series), .. }) = s.readers.get(&entry)
            else {
                return json!({"ok": false, "error": "no cached series for that entry"});
            };
            let picked = match (index, chapter) {
                (Some(i), _) => Some(i),
                (_, Some(n)) => series
                    .chapters
                    .iter()
                    .position(|c| chapter_number(&c.label) == Some(n)),
                _ => None,
            };
            match picked.filter(|i| *i < series.chapters.len()) {
                Some(i) => series.chapters[i].url.clone(),
                None => return json!({"ok": false, "error": "chapter not found"}),
            }
        };
        cache::forget_chapter(&picked);
        event("chapter_cache_cleared", json!({"url": picked}));
        json!({"ok": true, "url": picked})
    })
    .unwrap_or_else(not_in_time)
}

fn download_range(handle: &AppHandle<State>, body: &Value) -> Value {
    let entry = body["entry"].as_u64().unwrap_or(0) as usize;
    let from = body["from"].as_f64();
    let to = body["to"].as_f64();
    with_state(handle, move |s| {
        let (Some(from), Some(to)) = (from, to) else {
            return json!({"ok": false, "error": "from and to are required"});
        };
        let (from, to) = (from.min(to), from.max(to));
        let count = s.download_range_between(entry, from, to);
        json!({
            "ok": count > 0,
            "chapters": count,
            "error": if count == 0 { Some("no chapters in that range") } else { None },
            "state": state_json(s),
        })
    })
    .unwrap_or_else(not_in_time)
}

fn with_state<T: Send + 'static>(
    handle: &AppHandle<State>,
    f: impl FnOnce(&mut State) -> T + Send + 'static,
) -> Option<T> {
    let (tx, rx) = std::sync::mpsc::channel();
    handle.update(move |s, _| {
        let _ = tx.send(f(s));
    });
    rx.recv_timeout(Duration::from_secs(5)).ok()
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

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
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

pub(crate) fn state_json(s: &State) -> Value {
    let entry_index = match s.screen {
        Screen::Entry(index) => Some(index),
        Screen::Reader => s.reading.as_ref().map(|r| r.entry),
        _ => None,
    };
    let entry = entry_index
        .and_then(|index| s.entries.get(index).map(|entry| (index, entry)))
        .map(|(index, entry)| {
            json!({
                "index": index,
                "title": entry.title,
                "source": entry.source.name,
                "host": entry.source.host,
            })
        });
    let chapter = s.reading.as_ref().map(|reading| {
        let (label, url, number) = s
            .readers
            .get(&reading.entry)
            .and_then(|reader| match &reader.state {
                ReadState::Ready(series) => series.chapters.get(reading.chapter).map(|chapter| {
                    (
                        chapter.label.clone(),
                        chapter.url.clone(),
                        chapter_number(&chapter.label),
                    )
                }),
                _ => None,
            })
            .unwrap_or_else(|| (String::new(), String::new(), None));
        json!({
            "index": reading.chapter,
            "label": label,
            "url": url,
            "number": number,
        })
    });
    let reading = s.reading.as_ref().map(|reading| {
        let pages: Vec<Value> = (0..reading.page_count)
            .map(|index| {
                let state = if reading.failed.contains(&index) {
                    "failed"
                } else if reading
                    .pixels
                    .get(&index)
                    .is_some_and(|pixels| pixels.ready())
                {
                    "ready"
                } else if reading.queued.contains(&index) {
                    "queued"
                } else {
                    "idle"
                };
                json!({
                    "index": index,
                    "state": state,
                    "size": reading.sizes.get(index).copied().unwrap_or((0, 0)),
                })
            })
            .collect();
        let status = match &reading.status {
            ReadingStatus::Loading => "loading".to_string(),
            ReadingStatus::Ready => "ready".to_string(),
            ReadingStatus::Failed(error) => format!("failed: {error}"),
        };
        json!({
            "entry": reading.entry,
            "chapter": reading.chapter,
            "page": reading.page,
            "scroll_page": reading.scroll_page.get(),
            "scroll_y": reading.scroll_y.get(),
            "page_count": reading.page_count,
            "status": status,
            "error": reading.page_error,
            "scroll_frac": s.scroll_frac.get(),
            "scroll_max": s.scroll_max.get(),
            "offset": anchor_offset(reading, s.strip_width.get().max(1.0)),
            "pages": pages,
        })
    });
    let mode = match s.settings.mode {
        ReadMode::Manga => "Manga",
        ReadMode::Comic => "Comic",
        ReadMode::Webtoon => "Webtoon",
    };
    let zoom = match s.zoom {
        ZoomMode::Original => "1:1".to_string(),
        ZoomMode::Factor(factor) => format!("{:.0}%", factor * 100.0),
    };
    let download = entry_index
        .and_then(|index| s.downloads.get(&index))
        .map(|download| {
            json!({
                "running": !download.finished && download.error.is_none(),
                "current": download.current,
                "chapters": download.done_chapters,
                "chapters_total": download.total_chapters,
                "pages": download.done_pages,
                "pages_total": download.total_pages,
                "finished": download.finished,
                "error": download.error,
            })
        });
    let range = s.range.as_ref().map(|range| {
        json!({
            "entry": range.entry,
            "from": range.from.text,
            "to": range.to.text,
        })
    });

    json!({
        "screen": screen_name(s.screen),
        "entry": entry,
        "chapter": chapter,
        "reading": reading,
        "mode": mode,
        "zoom": zoom,
        "range": range,
        "download": download,
        "cache": {
            "dir": cache::location().display().to_string(),
            "debug_log": cache::debug_log_path().display().to_string(),
        },
    })
}

fn screen_name(screen: Screen) -> &'static str {
    match screen {
        Screen::Recent => "recent",
        Screen::Library => "library",
        Screen::Explore => "explore",
        Screen::Downloads => "downloads",
        Screen::Settings => "settings",
        Screen::Entry(_) => "entry",
        Screen::Source(_) => "source",
        Screen::Reader => "reader",
    }
}
