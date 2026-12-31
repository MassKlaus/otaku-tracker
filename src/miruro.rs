//! Anime streaming sources, modelled after ani-cli (v5.2.4, miruro.cx).
//!
//! Resolves AniList titles to Miruro show IDs, lists available episodes, extracts HLS / direct
//! video streams, English WebVTT subtitles, intro/outro skip ranges, and downloads episodes via
//! `ffmpeg`.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::bridge::Trouble;

const MIRURO_BASE: &str = "https://miruro.cx";
pub const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AudioMode {
    #[default]
    Sub,
    Dub,
}

impl AudioMode {
    pub const ALL: [AudioMode; 2] = [AudioMode::Sub, AudioMode::Dub];

    pub fn label(self) -> &'static str {
        match self {
            AudioMode::Sub => "Sub",
            AudioMode::Dub => "Dub",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MiruroShow {
    pub id: String,
    pub anilist_id: Option<i64>,
    pub mal_id: Option<i64>,
    pub title: String,
    pub sub_count: u32,
    pub dub_count: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SkipKind {
    Intro,
    Outro,
}

impl SkipKind {
    pub fn label(self) -> &'static str {
        match self {
            SkipKind::Intro => "Skip Intro",
            SkipKind::Outro => "Skip Outro",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SkipRange {
    pub kind: SkipKind,
    pub start: f64,
    pub end: f64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamSource {
    pub quality: String,
    pub height: u32,
    pub server: String,
    pub provider: String,
    pub url: String,
    pub referer: String,
    pub origin: String,
    pub hls: bool,
    pub audio_url: Option<String>,
    pub sub_url: Option<String>,
}

impl StreamSource {
    pub fn label(&self) -> String {
        format!("{} · {}", self.quality, self.server)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct EpisodeMedia {
    pub sources: Vec<StreamSource>,
    pub skips: Vec<SkipRange>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SubtitleCue {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(15))
        .user_agent(USER_AGENT)
        .build()
}

fn fetch_text(url: &str, referer: Option<&str>, origin: Option<&str>) -> Result<String, Trouble> {
    let mut req = agent().get(url);
    if let Some(r) = referer.filter(|s| !s.is_empty()) {
        req = req.set("Referer", r);
    }
    if let Some(o) = origin.filter(|s| !s.is_empty()) {
        req = req.set("Origin", o);
    }
    let body = match req.call() {
        Ok(resp) => resp.into_string().map_err(|e| Trouble::new("stream", format!("Could not read response: {e}")))?,
        Err(ureq::Error::Status(code, _)) => {
            return Err(Trouble::new("stream", format!("Streaming source returned HTTP {code}")));
        }
        Err(ureq::Error::Transport(e)) => {
            return Err(Trouble {
                kind: "offline".to_string(),
                message: format!("Could not reach streaming source: {e}"),
                url: url.to_string(),
            });
        }
    };
    if body.to_ascii_lowercase().contains("<title>just a moment") {
        return Err(Trouble {
            kind: "protected".to_string(),
            message: "Miruro asked for a browser check (Cloudflare).".to_string(),
            url: url.to_string(),
        });
    }
    Ok(body)
}

fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Searches Miruro for anime matching `query`.
pub fn search(query: &str) -> Result<Vec<MiruroShow>, Trouble> {
    let url = format!("{MIRURO_BASE}/search?q={}", url_encode(query.trim()));
    let html = fetch_text(&url, None, None)?;
    Ok(parse_search(&html))
}

/// Resolves an AniList anime to its Miruro show ID using the AniList ID and title variants.
pub fn resolve_show(anilist_id: i64, names: &[String]) -> Result<MiruroShow, Trouble> {
    let mut first_error = None;
    let mut fallback: Option<MiruroShow> = None;
    let mut tried = Vec::new();
    for raw in names {
        let q = raw.trim();
        if q.is_empty() || tried.iter().any(|t: &String| t.eq_ignore_ascii_case(q)) {
            continue;
        }
        tried.push(q.to_string());
        if tried.len() > 3 {
            break;
        }
        match search(q) {
            Ok(shows) => {
                if let Some(exact) = shows.iter().find(|s| s.anilist_id == Some(anilist_id)) {
                    return Ok(exact.clone());
                }
                if fallback.is_none() {
                    let norm_q = normalize_title(q);
                    fallback = shows
                        .iter()
                        .find(|s| normalize_title(&s.title) == norm_q)
                        .or_else(|| shows.first())
                        .cloned();
                }
            }
            Err(e) => {
                if first_error.is_none() {
                    first_error = Some(e);
                }
            }
        }
    }
    if let Some(show) = fallback {
        return Ok(show);
    }
    Err(first_error.unwrap_or_else(|| Trouble::new("missing", "This anime was not found on the streaming source.")))
}

fn normalize_title(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(|c| c.to_lowercase()).collect()
}

/// Lists all available episode numbers for a Miruro show, sorted numerically.
pub fn episodes(miruro_id: &str) -> Result<Vec<String>, Trouble> {
    let url = format!("{MIRURO_BASE}/watch/{miruro_id}/x?ep=1");
    let html = fetch_text(&url, None, None)?;
    let eps = parse_episodes(&html);
    if eps.is_empty() {
        return Err(Trouble::new("missing", "No released episodes were found for this anime yet."));
    }
    Ok(eps)
}

/// Fetches all playable stream sources and skip ranges for a given episode and audio mode.
pub fn media(miruro_id: &str, episode: &str, mode: AudioMode) -> Result<EpisodeMedia, Trouble> {
    let url = format!("{MIRURO_BASE}/watch/{miruro_id}/x?ep={}", url_encode(episode));
    let html = fetch_text(&url, None, None)?;
    let raw = parse_watch_page(&html, mode);
    if raw.raw_streams.is_empty() {
        return Err(Trouble::new(
            "missing",
            format!("No {} streams were found for episode {episode}.", mode.label().to_lowercase()),
        ));
    }

    let mut sources = Vec::new();
    for item in raw.raw_streams {
        if item.is_hls {
            let playlist = match fetch_text(&item.url, Some(&item.referer), Some(&item.origin)) {
                Ok(text) => text,
                Err(_) => continue,
            };
            let variants = parse_m3u8(&playlist, &item.url);
            if variants.is_empty() {
                sources.push(StreamSource {
                    quality: "default".to_string(),
                    height: 0,
                    server: item.server.clone(),
                    provider: item.provider.clone(),
                    url: item.url,
                    referer: item.referer,
                    origin: item.origin,
                    hls: true,
                    audio_url: None,
                    sub_url: item.sub_url,
                });
            } else {
                for v in variants {
                    sources.push(StreamSource {
                        quality: v.quality,
                        height: v.height,
                        server: item.server.clone(),
                        provider: item.provider.clone(),
                        url: v.url,
                        referer: item.referer.clone(),
                        origin: item.origin.clone(),
                        hls: true,
                        audio_url: v.audio_url,
                        sub_url: item.sub_url.clone(),
                    });
                }
            }
        } else {
            let height = parse_height(&item.quality);
            sources.push(StreamSource {
                quality: if item.quality.is_empty() { "default".to_string() } else { item.quality },
                height,
                server: item.server,
                provider: item.provider,
                url: item.url,
                referer: item.referer,
                origin: item.origin,
                hls: false,
                audio_url: None,
                sub_url: item.sub_url,
            });
        }
    }

    // Highest resolution first; preserve server order on ties.
    sources.sort_by(|a, b| b.height.cmp(&a.height));
    if sources.is_empty() {
        return Err(Trouble::new("stream", "Found stream servers, but none returned a playable playlist."));
    }
    Ok(EpisodeMedia { sources, skips: raw.skips })
}

/// Picks the best matching source for a quality preference (`"best"`, `"worst"`, `"1080p"`, `"720p"`, etc.).
pub fn select_quality<'a>(sources: &'a [StreamSource], preferred: &str, mode: AudioMode) -> Option<&'a StreamSource> {
    if sources.is_empty() {
        return None;
    }
    let want_sub = mode == AudioMode::Sub;
    let pick = match preferred {
        "best" | "" => sources.first(),
        "worst" => sources.iter().rev().find(|s| s.height > 0).or_else(|| sources.last()),
        other => sources
            .iter()
            .find(|s| s.quality.eq_ignore_ascii_case(other))
            .or_else(|| {
                let target = parse_height(other);
                if target > 0 {
                    sources.iter().min_by_key(|s| s.height.abs_diff(target))
                } else {
                    sources.first()
                }
            }),
    }?;
    // If we want subtitles and the chosen server lacks them, prefer a same-quality source with subs.
    if want_sub && pick.sub_url.is_none() {
        if let Some(with_sub) = sources.iter().find(|s| s.quality == pick.quality && s.sub_url.is_some()) {
            return Some(with_sub);
        }
    }
    Some(pick)
}

/// Fetches and parses a WebVTT subtitle file.
pub fn fetch_subtitles(url: &str, referer: &str, origin: &str) -> Result<Vec<SubtitleCue>, String> {
    let text = fetch_text(url, Some(referer), Some(origin)).map_err(|e| e.message)?;
    if !text.contains("-->") {
        return Err("Subtitle host did not return a WebVTT file".to_string());
    }
    Ok(parse_vtt(&text))
}

/// Downloads an episode to `dest_mp4` using `ffmpeg` (with referer/origin headers and optional
/// external audio + WebVTT subtitles muxed in, matching `ani-cli -d`).
/// `stop` ends it early, and `progress` hears how many bytes there are so far.
pub fn download_episode(
    source: &StreamSource,
    dest_mp4: &Path,
    stop: &AtomicBool,
    progress: impl Fn(u64),
) -> Result<(), String> {
    if let Some(parent) = dest_mp4.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("Could not create download folder: {e}"))?;
    }
    let tmp_mp4 = dest_mp4.with_extension("part.mp4");
    let tmp_vtt = dest_mp4.with_extension("part.vtt");
    let _ = std::fs::remove_file(&tmp_mp4);
    let _ = std::fs::remove_file(&tmp_vtt);

    let has_vtt = if let Some(sub_url) = &source.sub_url {
        match fetch_text(sub_url, Some(&source.referer), Some(&source.origin)) {
            Ok(vtt) if vtt.contains("-->") => std::fs::write(&tmp_vtt, vtt).is_ok(),
            _ => false,
        }
    } else {
        false
    };

    let mut cmd = Command::new(ffmpeg_exe());
    hide_window(&mut cmd);
    cmd.args(["-y", "-loglevel", "error"]);
    add_http_args(&mut cmd, source, source.hls);
    cmd.args(["-i", &source.url]);
    if let Some(audio) = &source.audio_url {
        add_http_args(&mut cmd, source, source.hls);
        cmd.args(["-i", audio]);
    }
    if has_vtt {
        cmd.args(["-i", &tmp_vtt.to_string_lossy()]);
    }
    // Map video & audio (+ subtitles if present).
    if source.audio_url.is_some() {
        cmd.args(["-map", "0:v:0", "-map", "1:a:0"]);
        if has_vtt {
            cmd.args(["-map", "2:0", "-c:s", "mov_text"]);
        }
    } else if has_vtt {
        cmd.args(["-map", "0:v:0", "-map", "0:a?", "-map", "1:0", "-c:s", "mov_text"]);
    }
    cmd.args(["-c:v", "copy", "-c:a", "copy", "-movflags", "+faststart"]);
    cmd.arg(&tmp_mp4);
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());

    // An ffmpeg started through a launcher, as Scoop's is, ends a moment after the launcher does and
    // holds on to its files until then.
    let clean = || {
        for file in [&tmp_mp4, &tmp_vtt] {
            for _ in 0..30 {
                if std::fs::remove_file(file).is_ok() || !file.exists() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    };
    if stop.load(Ordering::Relaxed) {
        clean();
        return Err("Cancelled".to_string());
    }
    let mut child = cmd.spawn().map_err(|e| {
        clean();
        format!("Could not run ffmpeg: {e}")
    })?;
    // What it complains about is read all along, as it would stop when nobody listens.
    let complaints = child.stderr.take().map(|mut pipe| {
        std::thread::spawn(move || {
            let mut text = Vec::new();
            let _ = pipe.read_to_end(&mut text);
            String::from_utf8_lossy(&text).trim().to_string()
        })
    });
    let mut told = 0;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if !stop.load(Ordering::Relaxed) => {}
            gone => {
                let _ = child.kill();
                let _ = child.wait();
                clean();
                return Err(gone.map_or_else(|e| format!("ffmpeg was lost: {e}"), |_| "Cancelled".to_string()));
            }
        }
        std::thread::sleep(Duration::from_millis(250));
        let bytes = std::fs::metadata(&tmp_mp4).map_or(0, |m| m.len());
        if bytes >= told + (1 << 20) {
            told = bytes;
            progress(bytes);
        }
    };
    if !status.success() {
        clean();
        let said = complaints.and_then(|c| c.join().ok()).unwrap_or_default();
        return Err(format!("ffmpeg download failed: {said}"));
    }

    // Keep a sidecar .vtt next to the .mp4 so our built-in player can render crisp subtitles offline.
    if has_vtt {
        let sidecar = dest_mp4.with_extension("vtt");
        let _ = std::fs::rename(&tmp_vtt, &sidecar);
    }
    std::fs::rename(&tmp_mp4, dest_mp4).map_err(|e| format!("Could not save downloaded episode: {e}"))?;
    Ok(())
}

fn bundled_tool(name: &str) -> std::path::PathBuf {
    let file = if cfg!(windows) { format!("{name}.exe") } else { name.to_string() };
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for candidate in [dir.join("ffmpeg").join(&file), dir.join(&file)] {
                if candidate.is_file() {
                    return candidate;
                }
            }
        }
    }
    std::path::PathBuf::from(name)
}

pub fn ffmpeg_exe() -> std::path::PathBuf {
    bundled_tool("ffmpeg")
}

pub fn ffprobe_exe() -> std::path::PathBuf {
    bundled_tool("ffprobe")
}

pub fn add_http_args(cmd: &mut Command, source: &StreamSource, is_hls: bool) {
    if is_hls {
        cmd.args(["-extension_picky", "0"]);
    }
    cmd.args(["-user_agent", USER_AGENT]);
    if !source.referer.is_empty() {
        cmd.args(["-referer", &source.referer]);
    }
    if !source.origin.is_empty() {
        cmd.args(["-headers", &format!("Origin: {}\r\n", source.origin)]);
    }
}

#[cfg(windows)]
pub fn hide_window(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
pub fn hide_window(_cmd: &mut Command) {}

// --- HTML / JS payload parsers -------------------------------------------------------------------

pub fn parse_search(html: &str) -> Vec<MiruroShow> {
    let Some(start) = html.find("items:[") else { return Vec::new() };
    let rest = &html[start + "items:[".len()..];
    let end = rest.find("],entityItems:").or_else(|| find_matching_bracket(rest)).unwrap_or(rest.len());
    let slice = &rest[..end];

    let mut shows = Vec::new();
    for obj in split_top_level_objects(slice) {
        let Some(id) = extract_js_string(obj, "id:") else { continue };
        let anilist_id = extract_first_array_str(obj, "anilist:[").and_then(|s| s.parse::<i64>().ok());
        let mal_id = extract_first_array_str(obj, "mal:[").and_then(|s| s.parse::<i64>().ok());
        let title_block = extract_braced_after(obj, "title:").unwrap_or(obj);
        let title = extract_js_string(title_block, "english:")
            .filter(|s| !s.is_empty())
            .or_else(|| extract_js_string(title_block, "romaji:").filter(|s| !s.is_empty()))
            .or_else(|| extract_js_string(title_block, "native:"))
            .unwrap_or_default();
        if title.is_empty() {
            continue;
        }
        let counts_block = extract_braced_after(obj, "episode_counts:").unwrap_or("");
        let sub_count = extract_js_u32(counts_block, "sub:").unwrap_or(0);
        let dub_count = extract_js_u32(counts_block, "dub:").unwrap_or(0);
        shows.push(MiruroShow { id, anilist_id, mal_id, title, sub_count, dub_count });
    }
    shows
}

pub fn parse_episodes(html: &str) -> Vec<String> {
    let mut seen: BTreeMap<(u64, u64), String> = BTreeMap::new();
    let bytes = html.as_bytes();
    let needle = b"number";
    let mut i = 0;
    while i + needle.len() + 2 < bytes.len() {
        if let Some(pos) = html[i..].find("number") {
            let at = i + pos;
            i = at + needle.len();
            if at == 0 {
                continue;
            }
            let prev = bytes[at - 1];
            let sep = bytes.get(at + needle.len()).copied().unwrap_or(0);
            let valid = ((prev == b',' || prev == b'{' || prev == b';') && sep == b':')
                || (prev == b'.' && sep == b'=');
            if !valid {
                continue;
            }
            let num_start = at + needle.len() + 1;
            let mut end = num_start;
            let mut dot = false;
            while end < bytes.len() {
                let c = bytes[end];
                if c.is_ascii_digit() {
                    end += 1;
                } else if c == b'.' && !dot && end > num_start {
                    dot = true;
                    end += 1;
                } else {
                    break;
                }
            }
            if end > num_start && bytes[end - 1].is_ascii_digit() {
                let raw = &html[num_start..end];
                if let Some(key) = episode_sort_key(raw) {
                    if key.0 > 0 || key.1 > 0 {
                        seen.entry(key).or_insert_with(|| raw.to_string());
                    }
                }
            }
        } else {
            break;
        }
    }
    seen.into_values().collect()
}

fn episode_sort_key(s: &str) -> Option<(u64, u64)> {
    let mut parts = s.split('.');
    let whole: u64 = parts.next()?.parse().ok()?;
    let frac: u64 = match parts.next() {
        None => 0,
        Some(f) => f.parse().ok()?,
    };
    Some((whole, frac))
}

#[derive(Debug)]
struct RawStream {
    provider: String,
    server: String,
    url: String,
    referer: String,
    origin: String,
    is_hls: bool,
    quality: String,
    sub_url: Option<String>,
}

#[derive(Debug, Default)]
struct ParsedWatch {
    raw_streams: Vec<RawStream>,
    skips: Vec<SkipRange>,
}

fn parse_watch_page(html: &str, mode: AudioMode) -> ParsedWatch {
    let Some(tracks_pos) = html.find("tracks:[") else {
        return ParsedWatch::default();
    };
    // The hoisted variable definitions (a[0]=..., f[0]=...) live in the same IIFE right before `tracks:[`.
    let hoisted_start = html[..tracks_pos].rfind("function(").unwrap_or_else(|| tracks_pos.saturating_sub(16_000));
    let hoisted = &html[hoisted_start..tracks_pos];

    let after_tracks = &html[tracks_pos + "tracks:[".len()..];
    let tracks_end = after_tracks
        .find("],config:")
        .or_else(|| find_matching_bracket(after_tracks))
        .unwrap_or(after_tracks.len());
    let tracks_slice = &after_tracks[..tracks_end];

    let wanted: &[&str] = match mode {
        AudioMode::Sub => &["ssub", "sub"],
        AudioMode::Dub => &["dub"],
    };

    let mut result = ParsedWatch::default();

    for track_obj in split_top_level_objects(tracks_slice) {
        let Some(kind) = extract_js_string(track_obj, "track:") else { continue };
        if !wanted.contains(&kind.as_str()) {
            continue;
        }
        let Some(prov_pos) = track_obj.find("providers:[") else { continue };
        let prov_rest = &track_obj[prov_pos + "providers:[".len()..];
        let prov_end = find_matching_bracket(prov_rest).unwrap_or(prov_rest.len());
        let prov_slice = &prov_rest[..prov_end];

        for prov_obj in split_top_level_objects(prov_slice) {
            let provider = extract_js_string(prov_obj, "provider:").unwrap_or_default();

            // Skip times (inline or hoisted variable like `skipTimes:a`).
            if result.skips.is_empty() {
                result.skips = extract_skip_times(prov_obj, hoisted);
            }

            // English subtitles (inline array or hoisted variable like `subtitles:f`).
            let sub_url = extract_english_sub(prov_obj, hoisted);

            let Some(srv_pos) = prov_obj.find("servers:[") else { continue };
            let srv_rest = &prov_obj[srv_pos + "servers:[".len()..];
            let srv_end = find_matching_bracket(srv_rest).unwrap_or(srv_rest.len());
            let srv_slice = &srv_rest[..srv_end];

            for srv_obj in split_top_level_objects(srv_slice) {
                let Some(server) = extract_js_string(srv_obj, "server:") else { continue };
                if server.is_empty() {
                    continue;
                }
                let referer = extract_js_string(srv_obj, "Referer:").unwrap_or_default();
                let origin = extract_js_string(srv_obj, "Origin:")
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| origin_from_url(&referer));

                let Some(st_pos) = srv_obj.find("streams:[") else { continue };
                let st_rest = &srv_obj[st_pos + "streams:[".len()..];
                let st_end = find_matching_bracket(st_rest).unwrap_or(st_rest.len());
                let st_slice = &st_rest[..st_end];

                for st_obj in split_top_level_objects(st_slice) {
                    let Some(url) = extract_js_string(st_obj, "url:") else { continue };
                    if url.is_empty() {
                        continue;
                    }
                    let format = extract_js_string(st_obj, "format:").unwrap_or_default();
                    let is_hls = format.contains("hls") || url.contains(".m3u8");
                    let quality = extract_js_string(st_obj, "quality:").unwrap_or_default();
                    result.raw_streams.push(RawStream {
                        provider: provider.clone(),
                        server: server.clone(),
                        url,
                        referer: referer.clone(),
                        origin: origin.clone(),
                        is_hls,
                        quality,
                        sub_url: sub_url.clone(),
                    });
                }
            }
        }
        if !result.raw_streams.is_empty() {
            break;
        }
    }

    result
}

fn extract_skip_times(prov_obj: &str, hoisted: &str) -> Vec<SkipRange> {
    let mut skips = Vec::new();
    // Case 1: hoisted variable `skipTimes:a` -> `a[0]={kind:"intro",start:0,end:90.0};`
    if let Some(var) = extract_js_ident(prov_obj, "skipTimes:") {
        let prefix = format!("{var}[");
        let mut search_from = 0;
        while let Some(pos) = hoisted[search_from..].find(&prefix) {
            let at = search_from + pos + prefix.len();
            search_from = at;
            if let Some(brace) = hoisted[at..].find('{') {
                let obj_start = at + brace;
                if let Some(obj_end) = find_matching_brace(&hoisted[obj_start + 1..]) {
                    let obj = &hoisted[obj_start..=obj_start + 1 + obj_end];
                    if let Some(range) = parse_skip_obj(obj) {
                        skips.push(range);
                    }
                }
            }
        }
    }
    // Case 2: inline array `skipTimes:[{kind:"intro",start:...,end:...}]`
    if skips.is_empty() {
        if let Some(pos) = prov_obj.find("skipTimes:[") {
            let rest = &prov_obj[pos + "skipTimes:[".len()..];
            let end = find_matching_bracket(rest).unwrap_or(rest.len());
            for obj in split_top_level_objects(&rest[..end]) {
                if let Some(range) = parse_skip_obj(obj) {
                    skips.push(range);
                }
            }
        }
    }
    skips
}

fn parse_skip_obj(obj: &str) -> Option<SkipRange> {
    let kind = match extract_js_string(obj, "kind:")?.as_str() {
        "intro" | "op" => SkipKind::Intro,
        "outro" | "ed" => SkipKind::Outro,
        _ => return None,
    };
    let start = extract_js_f64(obj, "start:")?;
    let end = extract_js_f64(obj, "end:")?;
    if end > start { Some(SkipRange { kind, start, end }) } else { None }
}

fn consider_sub(best: &mut Option<(bool, String)>, obj: &str) {
    let lang = extract_js_string(obj, "language:").unwrap_or_default().to_ascii_lowercase();
    let label = extract_js_string(obj, "label:").unwrap_or_default().to_ascii_lowercase();
    let is_en = lang == "en"
        || lang == "eng"
        || lang.starts_with("en-")
        || lang == "english"
        || label.contains("english");
    if !is_en {
        return;
    }
    let Some(file) = extract_js_string(obj, "file:") else { return };
    if file.is_empty() {
        return;
    }
    let is_default = obj.contains("default:true");
    if best.is_none() || is_default {
        *best = Some((is_default, file));
    }
}

fn extract_english_sub(prov_obj: &str, hoisted: &str) -> Option<String> {
    let mut best: Option<(bool, String)> = None;

    // Case 1: inline `subtitles:[...]`
    if let Some(pos) = prov_obj.find("subtitles:[") {
        let rest = &prov_obj[pos + "subtitles:[".len()..];
        let end = find_matching_bracket(rest).unwrap_or(rest.len());
        for obj in split_top_level_objects(&rest[..end]) {
            consider_sub(&mut best, obj);
        }
    }
    // Case 2: hoisted variable `subtitles:f` -> `f[0]={language:"en",...};`
    if best.is_none() {
        if let Some(var) = extract_js_ident(prov_obj, "subtitles:") {
            let prefix = format!("{var}[");
            let mut from = 0;
            while let Some(pos) = hoisted[from..].find(&prefix) {
                let at = from + pos + prefix.len();
                from = at;
                if let Some(brace) = hoisted[at..].find('{') {
                    let obj_start = at + brace;
                    if let Some(obj_end) = find_matching_brace(&hoisted[obj_start + 1..]) {
                        let obj = &hoisted[obj_start..=obj_start + 1 + obj_end];
                        consider_sub(&mut best, obj);
                    }
                }
            }
        }
    }
    best.map(|(_, url)| url)
}

// --- M3U8 master playlist parser -----------------------------------------------------------------

#[derive(Debug, PartialEq, Eq)]
pub struct M3u8Variant {
    pub quality: String,
    pub height: u32,
    pub url: String,
    pub audio_url: Option<String>,
}

pub fn parse_m3u8(playlist: &str, base_url: &str) -> Vec<M3u8Variant> {
    if !playlist.contains("#EXTM3U") {
        return Vec::new();
    }
    let lines: Vec<&str> = playlist.lines().map(|l| l.trim()).collect();

    // Find default audio track URI if HLS separates audio and video.
    let mut audio_uri: Option<String> = None;
    for line in &lines {
        if line.starts_with("#EXT-X-MEDIA:") && line.contains("TYPE=AUDIO") {
            if let Some(uri) = extract_attr(line, "URI=\"", '"') {
                let resolved = resolve_url(base_url, uri);
                if line.contains("DEFAULT=YES") {
                    audio_uri = Some(resolved);
                    break;
                } else if audio_uri.is_none() {
                    audio_uri = Some(resolved);
                }
            }
        }
    }

    let mut variants = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        if line.starts_with("#EXT-X-STREAM-INF:") {
            let height = extract_resolution_height(line).unwrap_or(0);
            let quality = if height > 0 { format!("{height}p") } else { "default".to_string() };
            // Next non-empty, non-comment line is the stream URI.
            let mut j = i + 1;
            while j < lines.len() && (lines[j].is_empty() || lines[j].starts_with('#')) {
                j += 1;
            }
            if j < lines.len() {
                variants.push(M3u8Variant {
                    quality,
                    height,
                    url: resolve_url(base_url, lines[j]),
                    audio_url: audio_uri.clone(),
                });
                i = j;
            }
        }
        i += 1;
    }

    variants.sort_by(|a, b| b.height.cmp(&a.height));
    variants
}

fn extract_resolution_height(line: &str) -> Option<u32> {
    let pos = line.find("RESOLUTION=")?;
    let rest = &line[pos + "RESOLUTION=".len()..];
    let x = rest.find('x')?;
    let h_str: String = rest[x + 1..].chars().take_while(|c| c.is_ascii_digit()).collect();
    h_str.parse().ok()
}

fn extract_attr<'a>(line: &'a str, key: &str, quote: char) -> Option<&'a str> {
    let pos = line.find(key)?;
    let rest = &line[pos + key.len()..];
    let end = rest.find(quote)?;
    Some(&rest[..end])
}

pub fn resolve_url(base: &str, rel: &str) -> String {
    if rel.starts_with("http://") || rel.starts_with("https://") {
        return rel.to_string();
    }
    if rel.starts_with("//") {
        return format!("https:{rel}");
    }
    let clean_base = base.split('?').next().unwrap_or(base);
    if rel.starts_with('/') {
        let origin = origin_from_url(clean_base);
        return format!("{origin}{rel}");
    }
    match clean_base.rfind('/') {
        Some(slash) => format!("{}/{rel}", &clean_base[..slash]),
        None => rel.to_string(),
    }
}

fn origin_from_url(url: &str) -> String {
    if let Some(scheme_end) = url.find("://") {
        let after = &url[scheme_end + 3..];
        let host_end = after.find('/').unwrap_or(after.len());
        return format!("{}{}", &url[..scheme_end + 3], &after[..host_end]);
    }
    String::new()
}

fn parse_height(quality: &str) -> u32 {
    quality.chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse().unwrap_or(0)
}

// --- WebVTT subtitle parser ----------------------------------------------------------------------

pub fn parse_vtt(input: &str) -> Vec<SubtitleCue> {
    let mut cues = Vec::new();
    let cleaned = input.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = cleaned.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i].trim();
        if let Some((start, end)) = parse_vtt_timing(line) {
            i += 1;
            let mut text_lines = Vec::new();
            while i < lines.len() && !lines[i].trim().is_empty() {
                let stripped = strip_vtt_tags(lines[i].trim());
                if !stripped.is_empty() {
                    text_lines.push(stripped);
                }
                i += 1;
            }
            if !text_lines.is_empty() {
                cues.push(SubtitleCue { start, end, text: text_lines.join("\n") });
            }
        } else {
            i += 1;
        }
    }
    cues
}

fn parse_vtt_timing(line: &str) -> Option<(f64, f64)> {
    let (left, right) = line.split_once("-->")?;
    let start = parse_timestamp(left.trim())?;
    let end_tok = right.trim().split_whitespace().next()?;
    let end = parse_timestamp(end_tok)?;
    Some((start, end))
}

fn parse_timestamp(s: &str) -> Option<f64> {
    let s = s.replace(',', ".");
    let parts: Vec<&str> = s.split(':').collect();
    match parts.len() {
        2 => {
            let m: f64 = parts[0].parse().ok()?;
            let sec: f64 = parts[1].parse().ok()?;
            Some(m * 60.0 + sec)
        }
        3 => {
            let h: f64 = parts[0].parse().ok()?;
            let m: f64 = parts[1].parse().ok()?;
            let sec: f64 = parts[2].parse().ok()?;
            Some(h * 3600.0 + m * 60.0 + sec)
        }
        _ => None,
    }
}

fn strip_vtt_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&nbsp;", " ")
        .replace("&#39;", "'")
}

/// Active subtitle text at `seconds`, joining simultaneous cues if any overlap.
pub fn active_subtitle(cues: &[SubtitleCue], seconds: f64) -> Option<String> {
    let mut parts = Vec::new();
    for cue in cues {
        if seconds >= cue.start && seconds <= cue.end {
            parts.push(cue.text.as_str());
        }
    }
    if parts.is_empty() { None } else { Some(parts.join("\n")) }
}

// --- Minimal JS object literal helpers -----------------------------------------------------------

fn split_top_level_objects(slice: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let bytes = slice.as_bytes();
    let mut i = 0;
    let mut depth = 0usize;
    let mut start = None;
    let mut in_str = false;
    let mut escaped = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_str = false;
            }
        } else {
            match b {
                b'"' => in_str = true,
                b'{' => {
                    if depth == 0 {
                        start = Some(i);
                    }
                    depth += 1;
                }
                b'}' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        if let Some(s) = start.take() {
                            out.push(&slice[s..=i]);
                        }
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    out
}

fn find_matching_bracket(s: &str) -> Option<usize> {
    find_matching(s, b'[', b']')
}

fn find_matching_brace(s: &str) -> Option<usize> {
    find_matching(s, b'{', b'}')
}

fn find_matching(s: &str, open: u8, close: u8) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut depth = 1usize;
    let mut in_str = false;
    let mut escaped = false;
    for (i, &b) in bytes.iter().enumerate() {
        if in_str {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_str = false;
            }
        } else if b == b'"' {
            in_str = true;
        } else if b == open {
            depth += 1;
        } else if b == close {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}

fn extract_braced_after<'a>(s: &'a str, key: &str) -> Option<&'a str> {
    let pos = s.find(key)?;
    let rest = &s[pos + key.len()..];
    if !rest.starts_with('{') {
        return None;
    }
    let end = find_matching_brace(&rest[1..])?;
    Some(&rest[..=end + 1])
}

fn extract_js_string(s: &str, key: &str) -> Option<String> {
    let mut from = 0;
    while let Some(pos) = s[from..].find(key) {
        let abs = from + pos;
        from = abs + key.len();
        // Make sure `key` wasn't a suffix of another identifier (e.g. `source_url:` vs `url:`).
        if abs > 0 {
            let prev = s.as_bytes()[abs - 1];
            if prev.is_ascii_alphanumeric() || prev == b'_' {
                continue;
            }
        }
        let rest = &s[abs + key.len()..];
        if !rest.starts_with('"') {
            continue;
        }
        return parse_js_quoted(&rest[1..]);
    }
    None
}

fn extract_first_array_str(s: &str, key: &str) -> Option<String> {
    let pos = s.find(key)?;
    let rest = &s[pos + key.len()..];
    if !rest.starts_with('"') {
        return None;
    }
    parse_js_quoted(&rest[1..])
}

fn parse_js_quoted(rest: &str) -> Option<String> {
    let mut out = String::new();
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                '\\' => out.push('\\'),
                '"' => out.push('"'),
                '/' => out.push('/'),
                'u' => {
                    let hex: String = chars.by_ref().take(4).collect();
                    if let Ok(code) = u32::from_str_radix(&hex, 16) {
                        if let Some(ch) = char::from_u32(code) {
                            out.push(ch);
                        }
                    }
                }
                other => out.push(other),
            },
            other => out.push(other),
        }
    }
    None
}

fn extract_js_ident(s: &str, key: &str) -> Option<String> {
    let pos = s.find(key)?;
    let rest = &s[pos + key.len()..];
    let ident: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
    if ident.is_empty() || ident == "null" || ident == "undefined" { None } else { Some(ident) }
}

fn extract_js_u32(s: &str, key: &str) -> Option<u32> {
    let pos = s.find(key)?;
    let rest = &s[pos + key.len()..];
    let num: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    num.parse().ok()
}

fn extract_js_f64(s: &str, key: &str) -> Option<f64> {
    let pos = s.find(key)?;
    let rest = &s[pos + key.len()..];
    let num: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
    num.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_miruro_search_items() {
        let sample = r#"items:[{id:"wHWR9m4VQ8GLW4GP9_ZTblQXn9f0phB8",external_ids:{mal:["52991"],anilist:["154587"]},title:{romaji:"Sousou no Frieren",english:"Frieren: Beyond Journey's End"},episode_counts:{raw:28,sub:28,dub:28}}],entityItems:[]"#;
        let shows = parse_search(sample);
        assert_eq!(shows.len(), 1);
        assert_eq!(shows[0].id, "wHWR9m4VQ8GLW4GP9_ZTblQXn9f0phB8");
        assert_eq!(shows[0].anilist_id, Some(154587));
        assert_eq!(shows[0].mal_id, Some(52991));
        assert_eq!(shows[0].title, "Frieren: Beyond Journey's End");
        assert_eq!((shows[0].sub_count, shows[0].dub_count), (28, 28));
    }

    #[test]
    fn parses_and_sorts_episode_numbers() {
        let sample = r#"x.number=2;y.number=1;{number:10,title:"a"},{number:2.5,title:"b"},{number:1,title:"dup"}"#;
        assert_eq!(parse_episodes(sample), vec!["1", "2", "2.5", "10"]);
    }

    #[test]
    fn parses_watch_tracks_skips_and_hoisted_subs() {
        let sample = r#"function(a,f){a[0]={kind:"intro",start:0,end:90.5};a[1]={kind:"outro",start:1320,end:1410};f[0]={language:"en",label:"English",file:"https://subs.example/eng.vtt",format:"vtt",default:true};return [{episodeNumber:1,tracks:[{track:"ssub",providers:[{provider:"sun",skipTimes:a,subtitles:f,servers:[{server:"icarus-1",headers:{Origin:"https://ultracloud.cc",Referer:"https://ultracloud.cc/"},streams:[{url:"https://cdn.example/master.m3u8",format:"hls",quality:null}]}]}]}],config:{}}]}"#;
        let parsed = parse_watch_page(sample, AudioMode::Sub);
        assert_eq!(parsed.skips.len(), 2);
        assert_eq!(parsed.skips[0], SkipRange { kind: SkipKind::Intro, start: 0.0, end: 90.5 });
        assert_eq!(parsed.skips[1], SkipRange { kind: SkipKind::Outro, start: 1320.0, end: 1410.0 });
        assert_eq!(parsed.raw_streams.len(), 1);
        assert_eq!(parsed.raw_streams[0].server, "icarus-1");
        assert_eq!(parsed.raw_streams[0].sub_url.as_deref(), Some("https://subs.example/eng.vtt"));
        assert!(parsed.raw_streams[0].is_hls);
    }

    #[test]
    fn parses_m3u8_variants_and_audio() {
        let m3u8 = "#EXTM3U\n\
            #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",DEFAULT=YES,URI=\"audio/eng.m3u8\"\n\
            #EXT-X-STREAM-INF:BANDWIDTH=1200000,RESOLUTION=1280x720\n\
            720/index.m3u8\n\
            #EXT-X-STREAM-INF:BANDWIDTH=2800000,RESOLUTION=1920x1080\n\
            /abs/1080.m3u8\n";
        let variants = parse_m3u8(m3u8, "https://cdn.example/video/master.m3u8?tok=1");
        assert_eq!(variants.len(), 2);
        assert_eq!(variants[0].quality, "1080p");
        assert_eq!(variants[0].url, "https://cdn.example/abs/1080.m3u8");
        assert_eq!(variants[0].audio_url.as_deref(), Some("https://cdn.example/video/audio/eng.m3u8"));
        assert_eq!(variants[1].quality, "720p");
        assert_eq!(variants[1].url, "https://cdn.example/video/720/index.m3u8");
    }

    #[test]
    fn parses_webvtt_subtitles() {
        let vtt = "WEBVTT\n\n1\n00:00:01.500 --> 00:00:04.000 align:center\n<i>Hello</i> &amp; welcome\nSecond line\n\n01:02.000 --> 01:05.500\nNext cue\n";
        let cues = parse_vtt(vtt);
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[0].text, "Hello & welcome\nSecond line");
        assert_eq!(active_subtitle(&cues, 2.0).as_deref(), Some("Hello & welcome\nSecond line"));
        assert_eq!(active_subtitle(&cues, 63.0).as_deref(), Some("Next cue"));
        assert_eq!(active_subtitle(&cues, 10.0), None);
    }

    #[test]
    #[ignore]
    fn live_miruro_resolves_frieren_and_extracts_streams() {
        let show = resolve_show(154587, &["Frieren: Beyond Journey's End".to_string()]).expect("resolve show");
        assert_eq!(show.anilist_id, Some(154587));
        let eps = episodes(&show.id).expect("episodes");
        assert!(eps.len() >= 28, "expected >= 28 episodes, got {}", eps.len());
        let ep1 = media(&show.id, "1", AudioMode::Sub).expect("media");
        assert!(!ep1.sources.is_empty(), "expected playable streams");
        assert!(!ep1.skips.is_empty(), "expected intro/outro skip times");
        let chosen = select_quality(&ep1.sources, "best", AudioMode::Sub).expect("select quality");
        assert!(chosen.url.starts_with("http"), "expected resolved stream url, got {}", chosen.url);
    }

    /// Needs ffmpeg: `cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn an_episode_is_fetched_and_can_be_stopped() {
        use std::io::Write;
        let folder = std::env::temp_dir().join(format!("otaku-episode-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let film = folder.join("film.mkv");
        let made = Command::new(ffmpeg_exe())
            .args(["-y", "-loglevel", "error", "-f", "lavfi", "-i", "testsrc=d=4", "-f", "lavfi"])
            .args(["-i", "sine=d=4", "-c:v", "mpeg4", "-b:v", "20M", "-c:a", "aac"])
            .arg(&film)
            .status()
            .unwrap();
        assert!(made.success());
        let bytes = std::fs::read(&film).unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (mut stream, bytes) = (stream, bytes.clone());
                std::thread::spawn(move || {
                    let mut asked = [0; 2048];
                    let n = stream.read(&mut asked).unwrap_or(0);
                    // One that is slow never gets to its end.
                    let slow = String::from_utf8_lossy(&asked[..n]).starts_with("GET /slow");
                    let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", bytes.len());
                    let _ = stream.write_all(if slow { &bytes[..bytes.len() / 2] } else { &bytes });
                    if slow {
                        std::thread::sleep(Duration::from_secs(20));
                    }
                });
            }
        });
        let source = |path: &str| StreamSource {
            quality: String::new(),
            height: 0,
            server: String::new(),
            provider: String::new(),
            url: format!("http://127.0.0.1:{port}/{path}"),
            referer: String::new(),
            origin: String::new(),
            hls: false,
            audio_url: None,
            sub_url: None,
        };
        let whole = folder.join("ep-1-sub.mp4");
        download_episode(&source("film"), &whole, &AtomicBool::new(false), |_| {}).unwrap();
        assert!(std::fs::metadata(&whole).unwrap().len() > 10_000);

        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let later = std::sync::Arc::clone(&stop);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(1));
            later.store(true, Ordering::Relaxed);
        });
        let since = std::time::Instant::now();
        let ended = download_episode(&source("slow"), &folder.join("ep-2-sub.mp4"), &stop, |_| {});
        assert_eq!(ended, Err("Cancelled".to_string()));
        assert!(since.elapsed() < Duration::from_secs(5));
        let left: Vec<_> = std::fs::read_dir(&folder).unwrap().flatten().map(|f| f.file_name()).collect();
        assert_eq!(left.len(), 2, "nothing half done stays: {left:?}");
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
