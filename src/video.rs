//! Built-in video player for anime episodes: decodes HLS streams and local `.mp4` files with
//! `ffmpeg`, plays stereo audio through `cpal` as the master clock, maintains a rolling A/V cache
//! (at least 15s behind for instant rollbacks + up to 30s ahead for smooth lookahead), and pushes
//! synchronized RGBA frames into a `rune::Pixels` texture.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use image::codecs::jpeg::JpegEncoder;
use image::{ColorType, ImageFormat};
use rune::{AppHandle, Pixels};
use serde_json::json;

use crate::app::State;
use crate::cache;
use crate::debug;
use crate::miruro::{self, StreamSource};

/// Default decoded video dimensions when `max_height` is 720 or 1080.
fn max_dims_for_height(max_height: u32) -> (u32, u32) {
    if max_height >= 1080 { (1920, 1080) } else { (1280, 720) }
}

/// Runtime decoder/audio options that can be changed live from the in-player settings menu.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlayerOptions {
    pub max_height: u32,
    pub speed: f32,
    pub night_mode: bool,
}

impl Default for PlayerOptions {
    fn default() -> Self {
        Self { max_height: 1080, speed: 1.0, night_mode: false }
    }
}

/// Live playback, cache, and A/V sync snapshot for the optional in-player stats overlay.
#[derive(Clone, Debug)]
pub struct PlayerStats {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub drift_ms: f64,
    pub audio_buf_ms: f64,
    pub cache_back_secs: f64,
    pub cache_ahead_secs: f64,
    pub dropped_frames: u64,
    pub underruns: u64,
    pub resync_count: u64,
    pub speed: f32,
    pub source_kind: &'static str,
}

/// Rolling cache window: keep at least 15 s behind the playhead (guarantees >= 10 s rollback)
/// and buffer up to 30 s ahead of the playhead.
const CACHE_BEHIND_SECS: f64 = 15.0;
const CACHE_AHEAD_SECS: f64 = 30.0;
/// Keep up to 12 raw RGBA frames right ahead of the playhead for zero-latency normal playback;
/// frames behind or further ahead are JPEG-compressed (~60–90 KB at 1080p) to keep RAM low.
const MAX_RAW_AHEAD_FRAMES: usize = 12;
const CACHE_JPEG_QUALITY: u8 = 85;

/// Drop a decoded video frame when video falls more than 65 ms behind the audio master clock.
const FRAME_DROP_THRESHOLD_S: f64 = -0.065;
/// Log a `video_desync` event whenever `|video_pts - audio_clock|` reaches this threshold.
const DESYNC_LOG_THRESHOLD_MS: f64 = 120.0;
/// Minimum interval between repeated `video_desync` log lines for the same drift episode.
const DESYNC_LOG_COOLDOWN: Duration = Duration::from_secs(2);
/// Sustained drift above this triggers an automatic A/V resync.
const SEVERE_DESYNC_MS: f64 = 350.0;
/// How long severe drift must persist before auto-resyncing (avoids reacting to brief spikes).
const SEVERE_DESYNC_HOLD: Duration = Duration::from_millis(1500);
/// Too many dropped frames in a 2-second window also triggers an auto-resync.
const EXCESSIVE_DROPS_WINDOW: Duration = Duration::from_secs(2);
const EXCESSIVE_DROPS_LIMIT: u64 = 18;
/// Cooldown between automatic resyncs so a broken stream can never resync in a tight loop.
const RESYNC_COOLDOWN_MS: u64 = 10_000;
const MAX_RESYNCS_PER_SESSION: u64 = 6;
/// Initial audio preroll before releasing playback after start or seek.
const PREROLL_TARGET_MS: f64 = 100.0;
const PREROLL_TIMEOUT: Duration = Duration::from_millis(1500);
/// Audio buffer level to reach before resuming after an underrun rebuffer.
const REBUFFER_RESUME_MS: f64 = 160.0;
const REBUFFER_TIMEOUT: Duration = Duration::from_secs(3);
/// Cap stderr log lines per ffmpeg process so a noisy stream cannot flood `log.jsonl`.
const MAX_STDERR_LINES: usize = 20;

#[derive(Clone, Debug)]
pub enum MediaInput {
    Stream(StreamSource),
    LocalFile(PathBuf),
}

impl MediaInput {
    fn source_kind(&self) -> &'static str {
        match self {
            MediaInput::LocalFile(_) => "local",
            MediaInput::Stream(src) if src.hls => "hls",
            MediaInput::Stream(_) => "http",
        }
    }

    fn separate_audio(&self) -> bool {
        matches!(self, MediaInput::Stream(src) if src.audio_url.is_some())
    }
}

#[derive(Clone, Debug)]
struct ProbeInfo {
    width: u32,
    height: u32,
    fps: f64,
    duration: f64,
}

/// Rolling stereo audio cache that retains `CACHE_BEHIND_SECS` of played audio for instant
/// rollbacks and buffers up to `CACHE_AHEAD_SECS` ahead of the playhead.
struct AudioCache {
    /// Interleaved stereo f32 samples (2 f32s per stereo frame).
    samples: VecDeque<f32>,
    /// Media timestamp (in seconds) of frame 0 in `samples`.
    start_secs: f64,
    /// Current playback read cursor in stereo frames (relative to `samples[0]`).
    cursor_frame: usize,
    /// Speed multiplier active when these samples were decoded.
    speed: f64,
}

impl AudioCache {
    fn new(start_secs: f64, speed: f64) -> Self {
        Self {
            samples: VecDeque::with_capacity(48_000 * 4),
            start_secs,
            cursor_frame: 0,
            speed: speed.clamp(0.5, 2.0),
        }
    }

    fn reset(&mut self, start_secs: f64, speed: f64) {
        self.samples.clear();
        self.start_secs = start_secs;
        self.cursor_frame = 0;
        self.speed = speed.clamp(0.5, 2.0);
    }

    fn total_frames(&self) -> usize {
        self.samples.len() / 2
    }

    fn current_secs(&self, sr: f64) -> f64 {
        self.start_secs + (self.cursor_frame as f64 / sr.max(1.0)) * self.speed
    }

    fn end_secs(&self, sr: f64) -> f64 {
        self.start_secs + (self.total_frames() as f64 / sr.max(1.0)) * self.speed
    }

    fn ahead_frames(&self) -> usize {
        self.total_frames().saturating_sub(self.cursor_frame)
    }

    fn ahead_ms(&self, sr: f64) -> f64 {
        (self.ahead_frames() as f64 / sr.max(1.0)) * 1000.0
    }

    fn ahead_media_secs(&self, sr: f64) -> f64 {
        (self.ahead_frames() as f64 / sr.max(1.0)) * self.speed
    }

    fn contains(&self, target_secs: f64, sr: f64) -> bool {
        self.total_frames() > 0 && target_secs >= self.start_secs - 0.05 && target_secs <= self.end_secs(sr) + 0.05
    }

    fn seek_to(&mut self, target_secs: f64, sr: f64) -> bool {
        if !self.contains(target_secs, sr) {
            return false;
        }
        let rel = ((target_secs - self.start_secs) / self.speed).max(0.0);
        let frame = (rel * sr.max(1.0)).round() as usize;
        self.cursor_frame = frame.min(self.total_frames());
        true
    }

    /// Drops samples older than `CACHE_BEHIND_SECS` behind `cursor_frame`.
    fn trim_behind(&mut self, sr: f64) {
        let keep_frames = ((CACHE_BEHIND_SECS / self.speed) * sr.max(1.0)).ceil() as usize;
        if self.cursor_frame > keep_frames + 4096 {
            let drop_frames = self.cursor_frame - keep_frames;
            self.samples.drain(..drop_frames * 2);
            self.cursor_frame -= drop_frames;
            self.start_secs += (drop_frames as f64 / sr.max(1.0)) * self.speed;
        }
    }
}

enum FrameData {
    Raw(Vec<u8>),
    Jpeg(Vec<u8>),
}

struct CachedFrame {
    pts: f64,
    w: u32,
    h: u32,
    data: FrameData,
}

impl CachedFrame {
    fn to_rgba(&self) -> Option<Vec<u8>> {
        match &self.data {
            FrameData::Raw(v) => Some(v.clone()),
            FrameData::Jpeg(bytes) => {
                let img = image::load_from_memory_with_format(bytes, ImageFormat::Jpeg).ok()?;
                Some(img.into_rgba8().into_raw())
            }
        }
    }
}

/// Rolling video frame cache: stores up to `CACHE_BEHIND_SECS` behind the playhead and up to
/// `CACHE_AHEAD_SECS` ahead, compressing non-immediate frames as JPEG to keep RAM compact.
struct VideoCache {
    frames: VecDeque<CachedFrame>,
    /// Index of the next frame to display in `frames`.
    cursor: usize,
    /// True once the video ffmpeg decoder reached EOF for the current generation.
    eof: bool,
}

impl VideoCache {
    fn new() -> Self {
        Self { frames: VecDeque::new(), cursor: 0, eof: false }
    }

    fn reset(&mut self) {
        self.frames.clear();
        self.cursor = 0;
        self.eof = false;
    }

    fn start_secs(&self) -> Option<f64> {
        self.frames.front().map(|f| f.pts)
    }

    fn end_secs(&self) -> Option<f64> {
        self.frames.back().map(|f| f.pts)
    }

    fn ahead_secs(&self) -> f64 {
        let Some(back) = self.frames.back() else { return 0.0 };
        let cur = self
            .frames
            .get(self.cursor)
            .or_else(|| self.frames.back())
            .map_or(back.pts, |f| f.pts);
        (back.pts - cur).max(0.0)
    }

    fn contains(&self, target_secs: f64) -> bool {
        let (Some(start), Some(end)) = (self.start_secs(), self.end_secs()) else { return false };
        target_secs >= start - 0.08 && target_secs <= end + 0.08
    }

    /// Moves `cursor` to the frame closest to `target_secs` and returns its decoded RGBA + dims + pts.
    fn seek_to(&mut self, target_secs: f64) -> Option<(u32, u32, f64, Vec<u8>)> {
        if !self.contains(target_secs) {
            return None;
        }
        // Binary search on monotonically increasing `pts`.
        let mut lo = 0usize;
        let mut hi = self.frames.len();
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if self.frames[mid].pts < target_secs {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let idx = if lo == 0 {
            0
        } else if lo >= self.frames.len() {
            self.frames.len() - 1
        } else if (self.frames[lo].pts - target_secs).abs() < (target_secs - self.frames[lo - 1].pts).abs() {
            lo
        } else {
            lo - 1
        };
        self.cursor = idx;
        let f = &self.frames[idx];
        let rgba = f.to_rgba()?;
        Some((f.w, f.h, f.pts, rgba))
    }

    /// Drops frames older than `CACHE_BEHIND_SECS` behind `cursor`.
    fn trim_behind(&mut self) {
        let Some(cur_pts) = self.frames.get(self.cursor).or_else(|| self.frames.back()).map(|f| f.pts) else {
            return;
        };
        let cutoff = cur_pts - CACHE_BEHIND_SECS;
        while self.cursor > 0 {
            let Some(front) = self.frames.front() else { break };
            if front.pts < cutoff {
                self.frames.pop_front();
                self.cursor -= 1;
            } else {
                break;
            }
        }
    }
}

fn encode_rgba_to_jpeg(rgba: &[u8], w: u32, h: u32) -> Option<Vec<u8>> {
    let pixel_count = (w as usize) * (h as usize);
    if rgba.len() < pixel_count * 4 {
        return None;
    }
    let mut rgb = Vec::with_capacity(pixel_count * 3);
    for px in rgba[..pixel_count * 4].chunks_exact(4) {
        rgb.push(px[0]);
        rgb.push(px[1]);
        rgb.push(px[2]);
    }
    let mut out = Vec::with_capacity(64 * 1024);
    let mut enc = JpegEncoder::new_with_quality(&mut out, CACHE_JPEG_QUALITY);
    enc.encode(&rgb, w, h, ColorType::Rgb8.into()).ok()?;
    Some(out)
}

struct SyncMeta {
    paused_at: Option<Instant>,
    pause_audio_clock: f64,
    pause_video_pts: f64,
    last_resume_at: Option<Instant>,
    last_seek_at: Instant,
    max_abs_drift_ms: f64,
}

impl SyncMeta {
    fn new() -> Self {
        Self {
            paused_at: None,
            pause_audio_clock: 0.0,
            pause_video_pts: 0.0,
            last_resume_at: None,
            last_seek_at: Instant::now(),
            max_abs_drift_ms: 0.0,
        }
    }
}

struct Shared {
    pixels: Pixels,
    source_kind: &'static str,
    separate_audio: bool,
    /// Incremented on every hard seek, resync, or stop; worker threads exit when their gen != current.
    gen: AtomicU64,
    /// Incremented on every in-cache seek so the playback loop re-anchors its wall clock cleanly.
    cache_seek_seq: AtomicU64,
    stopped: AtomicBool,
    paused: AtomicBool,
    buffering: AtomicBool,
    ended: AtomicBool,
    muted: AtomicBool,
    /// Volume 0..=2000 (representing 0.0..=2.0, up to 200% boost).
    volume: AtomicU32,
    /// Playback speed in thousandths (500..=2000 representing 0.5x..=2.0x).
    speed_milli: AtomicU32,
    /// Active decoded output dimensions and FPS (for live stats overlay).
    out_width: AtomicU32,
    out_height: AtomicU32,
    out_fps_milli: AtomicU32,
    /// Live runtime options (max_height, speed, night_mode).
    options: Mutex<PlayerOptions>,
    /// Total duration in milliseconds (0 if unknown).
    duration_ms: AtomicU64,
    /// Audio device sample rate and channel count.
    sample_rate: AtomicU32,
    channels: AtomicU32,
    /// True once audio samples have arrived for the current generation.
    has_audio: AtomicBool,
    /// True once the audio decoder reached EOF/error for the current generation.
    audio_eof: AtomicBool,
    /// Milliseconds from pipeline spawn until first audio sample arrived (0 if none yet).
    audio_first_ms: AtomicU64,
    /// Underrun diagnostics incremented by cpal when `audio_cache` runs dry during playback.
    audio_underruns: AtomicU64,
    audio_silence_frames: AtomicU64,
    /// Fallback wall-clock position in ms when no audio track/device is active.
    wall_pos_ms: AtomicU64,
    /// Last displayed/evaluated video PTS in ms, for pause/resume/seek diagnostics.
    last_video_pts_ms: AtomicU64,
    /// Video frames dropped in the current generation because video lagged behind audio.
    dropped_frames: AtomicU64,
    /// Session-wide counters for pause and auto-resync diagnostics.
    pause_count: AtomicU64,
    resync_count: AtomicU64,
    last_resync_at_ms: AtomicU64,
    /// Rolling stereo audio cache (lock BEFORE `video_cache` if taking both).
    audio_cache: Mutex<AudioCache>,
    /// Rolling video frame cache (15s behind + up to 30s ahead).
    video_cache: Mutex<VideoCache>,
    /// Active ffmpeg child processes so stop/seek can kill them immediately.
    children: Mutex<Vec<Child>>,
    /// Last playback error, if any.
    error: Mutex<Option<String>>,
    /// Probed video info (cached across seeks).
    probe: Mutex<Option<ProbeInfo>>,
    /// Pause/resume/seek timing and peak drift metadata.
    sync_meta: Mutex<SyncMeta>,
}

impl Shared {
    fn speed(&self) -> f64 {
        (self.speed_milli.load(Ordering::Relaxed) as f64 / 1000.0).clamp(0.5, 2.0)
    }

    fn current_seconds(&self) -> f64 {
        if self.has_audio.load(Ordering::Relaxed) {
            let sr = self.sample_rate.load(Ordering::Relaxed).max(1) as f64;
            if let Ok(ac) = self.audio_cache.lock() {
                return ac.current_secs(sr);
            }
        }
        self.wall_pos_ms.load(Ordering::Relaxed) as f64 / 1000.0
    }

    fn audio_buf_ms(&self) -> f64 {
        let sr = self.sample_rate.load(Ordering::Relaxed).max(1) as f64;
        self.audio_cache.lock().map_or(0.0, |ac| ac.ahead_ms(sr))
    }

    fn cache_range(&self) -> (f64, f64) {
        let pos = self.current_seconds();
        let v_range = self
            .video_cache
            .lock()
            .ok()
            .and_then(|vc| Some((vc.start_secs()?, vc.end_secs()?)));
        let Some((v_start, v_end)) = v_range else {
            return (pos, pos);
        };
        if self.has_audio.load(Ordering::Relaxed) {
            let sr = self.sample_rate.load(Ordering::Relaxed).max(1) as f64;
            if let Ok(ac) = self.audio_cache.lock() {
                if ac.total_frames() > 0 {
                    let start = v_start.max(ac.start_secs);
                    let end = v_end.min(ac.end_secs(sr));
                    if end >= start {
                        return (start, end);
                    }
                }
            }
        }
        (v_start, v_end)
    }

    fn last_video_pts(&self) -> f64 {
        self.last_video_pts_ms.load(Ordering::Relaxed) as f64 / 1000.0
    }

    fn kill_children(&self) {
        if let Ok(mut list) = self.children.lock() {
            for child in list.iter_mut() {
                let _ = child.kill();
                let _ = child.wait();
            }
            list.clear();
        }
    }

    fn clear_caches(&self, target_secs: f64) {
        let speed = self.speed();
        if let Ok(mut ac) = self.audio_cache.lock() {
            ac.reset(target_secs, speed);
        }
        if let Ok(mut vc) = self.video_cache.lock() {
            vc.reset();
        }
        self.has_audio.store(false, Ordering::SeqCst);
        self.audio_eof.store(false, Ordering::SeqCst);
        self.audio_first_ms.store(0, Ordering::Relaxed);
        self.audio_underruns.store(0, Ordering::Relaxed);
        self.audio_silence_frames.store(0, Ordering::Relaxed);
    }

    /// Transitions to a new generation and resets per-generation playback state before spawning.
    fn prepare_seek(&self, target_secs: f64) -> u64 {
        let new_gen = self.gen.fetch_add(1, Ordering::SeqCst) + 1;
        // Stop cpal from consuming before clearing the rolling cache.
        self.buffering.store(true, Ordering::SeqCst);
        self.kill_children();
        self.clear_caches(target_secs.max(0.0));
        self.ended.store(false, Ordering::Relaxed);
        let ms = (target_secs.max(0.0) * 1000.0) as u64;
        self.wall_pos_ms.store(ms, Ordering::Relaxed);
        self.last_video_pts_ms.store(ms, Ordering::Relaxed);
        self.dropped_frames.store(0, Ordering::Relaxed);
        if let Ok(mut err) = self.error.lock() {
            *err = None;
        }
        if let Ok(mut meta) = self.sync_meta.lock() {
            meta.last_seek_at = Instant::now();
        }
        new_gen
    }

    fn set_error(&self, msg: String) {
        if let Ok(mut err) = self.error.lock() {
            *err = Some(msg);
        }
    }
}

/// Handle owned by `State` while an anime episode is open in the built-in player.
pub struct VideoPlayer {
    input: MediaInput,
    shared: Arc<Shared>,
    handle: Option<AppHandle<State>>,
    /// Keeps the cpal audio output stream alive on its own thread.
    _audio_stream: Option<cpal::Stream>,
}

impl VideoPlayer {
    pub fn start(
        input: MediaInput,
        handle: Option<AppHandle<State>>,
        start_secs: f64,
        volume: f32,
        options: PlayerOptions,
    ) -> Self {
        let start = start_secs.max(0.0);
        let start_ms = (start * 1000.0) as u64;
        let opts = PlayerOptions {
            max_height: if options.max_height >= 1080 { 1080 } else { 720 },
            speed: options.speed.clamp(0.5, 2.0),
            night_mode: options.night_mode,
        };
        let shared = Arc::new(Shared {
            pixels: Pixels::new(),
            source_kind: input.source_kind(),
            separate_audio: input.separate_audio(),
            gen: AtomicU64::new(1),
            cache_seek_seq: AtomicU64::new(0),
            stopped: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            buffering: AtomicBool::new(true),
            ended: AtomicBool::new(false),
            muted: AtomicBool::new(false),
            volume: AtomicU32::new((volume.clamp(0.0, 2.0) * 1000.0) as u32),
            speed_milli: AtomicU32::new((opts.speed * 1000.0).round() as u32),
            out_width: AtomicU32::new(0),
            out_height: AtomicU32::new(0),
            out_fps_milli: AtomicU32::new(24_000),
            options: Mutex::new(opts),
            duration_ms: AtomicU64::new(0),
            sample_rate: AtomicU32::new(48_000),
            channels: AtomicU32::new(2),
            has_audio: AtomicBool::new(false),
            audio_eof: AtomicBool::new(false),
            audio_first_ms: AtomicU64::new(0),
            audio_underruns: AtomicU64::new(0),
            audio_silence_frames: AtomicU64::new(0),
            wall_pos_ms: AtomicU64::new(start_ms),
            last_video_pts_ms: AtomicU64::new(start_ms),
            dropped_frames: AtomicU64::new(0),
            pause_count: AtomicU64::new(0),
            resync_count: AtomicU64::new(0),
            last_resync_at_ms: AtomicU64::new(0),
            audio_cache: Mutex::new(AudioCache::new(start, opts.speed as f64)),
            video_cache: Mutex::new(VideoCache::new()),
            children: Mutex::new(Vec::new()),
            error: Mutex::new(None),
            probe: Mutex::new(None),
            sync_meta: Mutex::new(SyncMeta::new()),
        });

        let audio_stream = open_cpal_output(Arc::clone(&shared));

        let player = VideoPlayer { input, shared, handle, _audio_stream: audio_stream };
        spawn_pipeline_inner(player.input.clone(), Arc::clone(&player.shared), player.handle.clone(), start);
        player
    }

    pub fn pixels(&self) -> Pixels {
        self.shared.pixels.clone()
    }

    pub fn position(&self) -> f64 {
        self.shared.current_seconds()
    }

    pub fn duration(&self) -> f64 {
        self.shared.duration_ms.load(Ordering::Relaxed) as f64 / 1000.0
    }

    /// Cached `(start_secs, end_secs)` window currently available in RAM for instant seeks.
    pub fn cache_range(&self) -> (f64, f64) {
        self.shared.cache_range()
    }

    pub fn paused(&self) -> bool {
        self.shared.paused.load(Ordering::Relaxed)
    }

    pub fn buffering(&self) -> bool {
        self.shared.buffering.load(Ordering::Relaxed)
    }

    pub fn ended(&self) -> bool {
        self.shared.ended.load(Ordering::Relaxed)
    }

    pub fn muted(&self) -> bool {
        self.shared.muted.load(Ordering::Relaxed)
    }

    pub fn volume(&self) -> f32 {
        self.shared.volume.load(Ordering::Relaxed) as f32 / 1000.0
    }

    pub fn error(&self) -> Option<String> {
        self.shared.error.lock().ok().and_then(|e| e.clone())
    }

    pub fn toggle_pause(&self) {
        let was = self.shared.paused.load(Ordering::Relaxed);
        self.set_paused(!was);
    }

    pub fn set_paused(&self, paused: bool) {
        let prev = self.shared.paused.swap(paused, Ordering::SeqCst);
        if prev == paused {
            return;
        }
        let gen = self.shared.gen.load(Ordering::Relaxed);
        let audio_clock = self.shared.current_seconds();
        let video_pts = self.shared.last_video_pts();
        let drift_ms = round1((video_pts - audio_clock) * 1000.0);
        let audio_buf_ms = round1(self.shared.audio_buf_ms());
        let underruns = self.shared.audio_underruns.load(Ordering::Relaxed);
        let dropped = self.shared.dropped_frames.load(Ordering::Relaxed);

        if paused {
            let count = self.shared.pause_count.fetch_add(1, Ordering::Relaxed) + 1;
            if let Ok(mut meta) = self.shared.sync_meta.lock() {
                meta.paused_at = Some(Instant::now());
                meta.pause_audio_clock = audio_clock;
                meta.pause_video_pts = video_pts;
            }
            debug::always_event(
                "video_pause",
                json!({
                    "gen": gen,
                    "pause_count": count,
                    "audio_clock": round3(audio_clock),
                    "video_pts": round3(video_pts),
                    "drift_ms": drift_ms,
                    "audio_buf_ms": audio_buf_ms,
                    "underruns": underruns,
                    "dropped_frames": dropped,
                }),
            );
        } else {
            let count = self.shared.pause_count.load(Ordering::Relaxed);
            let (pause_dur_ms, clock_delta_ms) = if let Ok(mut meta) = self.shared.sync_meta.lock() {
                let dur = meta.paused_at.take().map_or(0, |t| t.elapsed().as_millis() as u64);
                let delta = round1((audio_clock - meta.pause_audio_clock) * 1000.0);
                meta.last_resume_at = Some(Instant::now());
                (dur, delta)
            } else {
                (0, 0.0)
            };
            debug::always_event(
                "video_resume",
                json!({
                    "gen": gen,
                    "pause_count": count,
                    "pause_duration_ms": pause_dur_ms,
                    "audio_clock": round3(audio_clock),
                    "video_pts": round3(video_pts),
                    "drift_ms": drift_ms,
                    "audio_clock_delta_during_pause_ms": clock_delta_ms,
                    "audio_buf_ms": audio_buf_ms,
                    "underruns": underruns,
                    "dropped_frames": dropped,
                }),
            );
            if clock_delta_ms.abs() > 50.0 {
                debug::always_event(
                    "video_desync",
                    json!({
                        "gen": gen,
                        "reason": "pause_resume_drift",
                        "drift_ms": drift_ms,
                        "audio_clock_delta_during_pause_ms": clock_delta_ms,
                        "pause_duration_ms": pause_dur_ms,
                        "audio_clock": round3(audio_clock),
                        "video_pts": round3(video_pts),
                        "audio_buf_ms": audio_buf_ms,
                        "source_kind": self.shared.source_kind,
                        "separate_audio": self.shared.separate_audio,
                        "action": "monitor",
                    }),
                );
            }
        }
        self.wake_ui();
    }

    pub fn toggle_mute(&self) {
        let was = self.shared.muted.load(Ordering::Relaxed);
        self.shared.muted.store(!was, Ordering::Relaxed);
        self.wake_ui();
    }

    pub fn set_volume(&self, v: f32) {
        self.shared.volume.store((v.clamp(0.0, 2.0) * 1000.0) as u32, Ordering::Relaxed);
        if v > 0.0 {
            self.shared.muted.store(false, Ordering::Relaxed);
        }
        self.wake_ui();
    }

    pub fn set_options(&self, options: PlayerOptions) {
        let opts = PlayerOptions {
            max_height: if options.max_height >= 1080 { 1080 } else { 720 },
            speed: options.speed.clamp(0.5, 2.0),
            night_mode: options.night_mode,
        };
        let changed = if let Ok(mut slot) = self.shared.options.lock() {
            let diff = *slot != opts;
            *slot = opts;
            diff
        } else {
            false
        };
        if changed {
            let pos = self.position();
            self.shared.speed_milli.store((opts.speed * 1000.0).round() as u32, Ordering::Relaxed);
            self.seek_hard(pos);
        }
    }

    pub fn resync_now(&self) {
        let pos = self.position();
        let drift_ms = round1((self.shared.last_video_pts() - pos) * 1000.0);
        let prev_gen = self.shared.gen.load(Ordering::Relaxed);
        let new_gen = self.shared.prepare_seek(pos);
        let count = self.shared.resync_count.fetch_add(1, Ordering::Relaxed) + 1;
        debug::always_event(
            "video_resync",
            json!({
                "prev_gen": prev_gen,
                "gen": new_gen,
                "target_secs": round3(pos),
                "reason": "manual",
                "drift_ms": drift_ms,
                "resync_count": count,
                "source_kind": self.shared.source_kind,
                "separate_audio": self.shared.separate_audio,
            }),
        );
        spawn_pipeline_inner(self.input.clone(), Arc::clone(&self.shared), self.handle.clone(), pos);
        self.wake_ui();
    }

    pub fn stats(&self) -> PlayerStats {
        let audio_clock = self.shared.current_seconds();
        let video_pts = self.shared.last_video_pts();
        let (c_start, c_end) = self.shared.cache_range();
        PlayerStats {
            width: self.shared.out_width.load(Ordering::Relaxed),
            height: self.shared.out_height.load(Ordering::Relaxed),
            fps: self.shared.out_fps_milli.load(Ordering::Relaxed) as f64 / 1000.0,
            drift_ms: round1((video_pts - audio_clock) * 1000.0),
            audio_buf_ms: round1(self.shared.audio_buf_ms()),
            cache_back_secs: round1((audio_clock - c_start).max(0.0)),
            cache_ahead_secs: round1((c_end - audio_clock).max(0.0)),
            dropped_frames: self.shared.dropped_frames.load(Ordering::Relaxed),
            underruns: self.shared.audio_underruns.load(Ordering::Relaxed),
            resync_count: self.shared.resync_count.load(Ordering::Relaxed),
            speed: self.shared.speed() as f32,
            source_kind: self.shared.source_kind,
        }
    }

    /// Seeks to `target_secs`. Uses the in-RAM rolling cache instantaneously when `target_secs`
    /// is inside `[cache_start .. cache_end]`, and falls back to respawning `ffmpeg` otherwise.
    pub fn seek(&self, target_secs: f64) {
        let dur = self.duration();
        let clamped = if dur > 1.0 { target_secs.clamp(0.0, (dur - 0.5).max(0.0)) } else { target_secs.max(0.0) };
        if self.try_cache_seek(clamped) {
            return;
        }
        self.seek_hard(clamped);
    }

    /// Attempts an instant O(1) seek within the in-memory rolling audio + video cache.
    fn try_cache_seek(&self, target_secs: f64) -> bool {
        let t0 = Instant::now();
        let sr = self.shared.sample_rate.load(Ordering::Relaxed).max(1) as f64;
        let has_audio = self.shared.has_audio.load(Ordering::Relaxed);
        let from_secs = self.shared.current_seconds();

        // Always lock `audio_cache` before `video_cache` to prevent any deadlock.
        let Ok(mut ac) = self.shared.audio_cache.lock() else { return false };
        let Ok(mut vc) = self.shared.video_cache.lock() else { return false };

        if !vc.contains(target_secs) {
            return false;
        }
        if has_audio && !ac.contains(target_secs, sr) {
            return false;
        }

        let Some((w, h, snapped_pts, rgba)) = vc.seek_to(target_secs) else {
            return false;
        };
        if has_audio {
            let _ = ac.seek_to(snapped_pts, sr);
        }
        let c_start = vc.start_secs().unwrap_or(snapped_pts);
        let c_end = vc.end_secs().unwrap_or(snapped_pts);
        drop(vc);
        drop(ac);

        let ms = (snapped_pts.max(0.0) * 1000.0) as u64;
        self.shared.wall_pos_ms.store(ms, Ordering::Relaxed);
        self.shared.last_video_pts_ms.store(ms, Ordering::Relaxed);
        self.shared.ended.store(false, Ordering::Relaxed);
        self.shared.buffering.store(false, Ordering::SeqCst);
        self.shared.cache_seek_seq.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut meta) = self.shared.sync_meta.lock() {
            meta.last_seek_at = Instant::now();
        }

        // Push the exact target frame immediately (works even while paused!).
        self.shared.pixels.set(w, h, rgba);
        self.wake_ui();

        debug::always_event(
            "video_cache_seek",
            json!({
                "gen": self.shared.gen.load(Ordering::Relaxed),
                "hit": true,
                "from_secs": round3(from_secs),
                "to_secs": round3(snapped_pts),
                "cache_start": round3(c_start),
                "cache_end": round3(c_end),
                "latency_ms": t0.elapsed().as_millis() as u64,
                "paused": self.paused(),
            }),
        );
        true
    }

    fn seek_hard(&self, clamped: f64) {
        let from_secs = self.shared.current_seconds();
        let (c_start, c_end) = self.shared.cache_range();
        let prev_drift_ms = round1((self.shared.last_video_pts() - from_secs) * 1000.0);
        let prev_underruns = self.shared.audio_underruns.load(Ordering::Relaxed);
        let prev_drops = self.shared.dropped_frames.load(Ordering::Relaxed);

        let new_gen = self.shared.prepare_seek(clamped);
        debug::always_event(
            "video_seek",
            json!({
                "gen": new_gen,
                "cache_hit": false,
                "from_secs": round3(from_secs),
                "to_secs": round3(clamped),
                "cache_start": round3(c_start),
                "cache_end": round3(c_end),
                "paused": self.paused(),
                "prev_drift_ms": prev_drift_ms,
                "prev_underruns": prev_underruns,
                "prev_dropped_frames": prev_drops,
            }),
        );
        spawn_pipeline_inner(self.input.clone(), Arc::clone(&self.shared), self.handle.clone(), clamped);
        self.wake_ui();
    }

    pub fn stop(&self) {
        if self.shared.stopped.swap(true, Ordering::SeqCst) {
            return;
        }
        let gen = self.shared.gen.fetch_add(1, Ordering::SeqCst);
        let pos = self.shared.current_seconds();
        let dur = self.duration();
        let max_drift = self.shared.sync_meta.lock().map_or(0.0, |m| m.max_abs_drift_ms);
        debug::always_event(
            "video_stop",
            json!({
                "gen": gen,
                "position": round3(pos),
                "duration": round3(dur),
                "dropped_frames": self.shared.dropped_frames.load(Ordering::Relaxed),
                "underruns": self.shared.audio_underruns.load(Ordering::Relaxed),
                "max_abs_drift_ms": round1(max_drift),
                "resync_count": self.shared.resync_count.load(Ordering::Relaxed),
                "pause_count": self.shared.pause_count.load(Ordering::Relaxed),
            }),
        );
        self.shared.kill_children();
        self.shared.clear_caches(0.0);
    }

    fn wake_ui(&self) {
        if let Some(h) = &self.handle {
            h.update(|_, _| {});
        }
    }
}

impl Drop for VideoPlayer {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Attempts an automatic resync if cooldown and session limits allow.
/// Returns `true` if a resync was triggered (caller should exit its loop immediately).
fn try_auto_resync(
    input: &MediaInput,
    shared: &Arc<Shared>,
    handle: &Option<AppHandle<State>>,
    gen: u64,
    reason: &'static str,
    drift_ms: f64,
) -> bool {
    if shared.stopped.load(Ordering::SeqCst) || shared.gen.load(Ordering::SeqCst) != gen {
        return false;
    }
    let count = shared.resync_count.load(Ordering::Relaxed);
    if count >= MAX_RESYNCS_PER_SESSION {
        return false;
    }
    let now = cache::now_ms();
    let last = shared.last_resync_at_ms.load(Ordering::Relaxed);
    if last > 0 && now.saturating_sub(last) < RESYNC_COOLDOWN_MS {
        return false;
    }
    shared.last_resync_at_ms.store(now, Ordering::Relaxed);
    let resync_num = shared.resync_count.fetch_add(1, Ordering::Relaxed) + 1;
    let target = shared.current_seconds().max(0.0);
    let new_gen = shared.prepare_seek(target);
    debug::always_event(
        "video_resync",
        json!({
            "prev_gen": gen,
            "gen": new_gen,
            "target_secs": round3(target),
            "reason": reason,
            "drift_ms": round1(drift_ms),
            "resync_count": resync_num,
            "source_kind": shared.source_kind,
            "separate_audio": shared.separate_audio,
        }),
    );
    if let Some(h) = handle {
        h.update(|_, _| {});
    }
    spawn_pipeline_inner(input.clone(), Arc::clone(shared), handle.clone(), target);
    true
}

fn spawn_pipeline_inner(
    input: MediaInput,
    shared: Arc<Shared>,
    handle: Option<AppHandle<State>>,
    start_secs: f64,
) {
    let gen = shared.gen.load(Ordering::SeqCst);

    let _ = std::thread::Builder::new().name("anime-video".into()).spawn(move || {
        let pipeline_start = Instant::now();
        let probe = {
            let cached = shared.probe.lock().ok().and_then(|p| p.clone());
            match cached {
                Some(p) => p,
                None => {
                    let probed = probe_media(&input);
                    if let Ok(mut slot) = shared.probe.lock() {
                        *slot = Some(probed.clone());
                    }
                    if probed.duration > 0.0 {
                        shared.duration_ms.store((probed.duration * 1000.0) as u64, Ordering::Relaxed);
                    }
                    probed
                }
            }
        };

        if shared.stopped.load(Ordering::SeqCst) || shared.gen.load(Ordering::SeqCst) != gen {
            return;
        }

        let opts = shared.options.lock().map(|o| *o).unwrap_or_default();
        let speed = opts.speed.clamp(0.5, 2.0) as f64;
        shared.speed_milli.store((speed * 1000.0).round() as u32, Ordering::Relaxed);
        let (max_w, max_h) = max_dims_for_height(opts.max_height);
        let (w, h) = fit_dimensions(probe.width, probe.height, max_w, max_h);
        let fps = quantize_fps(probe.fps);
        shared.out_width.store(w, Ordering::Relaxed);
        shared.out_height.store(h, Ordering::Relaxed);
        shared.out_fps_milli.store((fps * 1000.0).round() as u32, Ordering::Relaxed);
        let sr = shared.sample_rate.load(Ordering::Relaxed).max(8000);
        let ch = shared.channels.load(Ordering::Relaxed);

        if let Ok(mut ac) = shared.audio_cache.lock() {
            ac.reset(start_secs, speed);
        }
        if let Ok(mut vc) = shared.video_cache.lock() {
            vc.reset();
        }

        debug::always_event(
            "video_start",
            json!({
                "gen": gen,
                "source_kind": shared.source_kind,
                "separate_audio": shared.separate_audio,
                "start_secs": round3(start_secs),
                "fps": fps,
                "probed_fps": round3(probe.fps),
                "resolution": format!("{w}x{h}"),
                "speed": opts.speed,
                "night_mode": opts.night_mode,
                "sample_rate": sr,
                "channels": ch,
                "duration_secs": round3(probe.duration),
            }),
        );

        // 1. Spawn audio decoder thread (feeds rolling `AudioCache`).
        let mut audio_cmd = build_audio_cmd(&input, start_secs, sr, opts);
        match audio_cmd.spawn() {
            Ok(mut audio_child) => {
                if shared.stopped.load(Ordering::SeqCst) || shared.gen.load(Ordering::SeqCst) != gen {
                    let _ = audio_child.kill();
                    let _ = audio_child.wait();
                    return;
                }
                if let Some(stderr) = audio_child.stderr.take() {
                    spawn_stderr_logger("audio", gen, stderr);
                }
                if let Some(mut audio_stdout) = audio_child.stdout.take() {
                    if let Ok(mut list) = shared.children.lock() {
                        list.push(audio_child);
                    }
                    let audio_shared = Arc::clone(&shared);
                    let sr_f64 = sr as f64;
                    let _ = std::thread::Builder::new().name("anime-audio".into()).spawn(move || {
                        let mut chunk = vec![0u8; 4096 * 4]; // 2048 stereo f32 frames
                        let mut rem = [0u8; 8];
                        let mut rem_len = 0usize;
                        loop {
                            if audio_shared.stopped.load(Ordering::SeqCst)
                                || audio_shared.gen.load(Ordering::SeqCst) != gen
                            {
                                break;
                            }
                            // Backpressure once we have `CACHE_AHEAD_SECS` buffered ahead of playhead.
                            let ahead_s = audio_shared
                                .audio_cache
                                .lock()
                                .map_or(0.0, |ac| ac.ahead_media_secs(sr_f64));
                            if ahead_s >= CACHE_AHEAD_SECS {
                                std::thread::sleep(Duration::from_millis(20));
                                continue;
                            }
                            match audio_stdout.read(&mut chunk) {
                                Ok(0) => {
                                    if audio_shared.gen.load(Ordering::SeqCst) == gen {
                                        audio_shared.audio_eof.store(true, Ordering::SeqCst);
                                    }
                                    break;
                                }
                                Ok(n) => {
                                    let samples = decode_stereo_f32_aligned(&chunk[..n], &mut rem, &mut rem_len);
                                    if !samples.is_empty() {
                                        if let Ok(mut ac) = audio_shared.audio_cache.lock() {
                                            if audio_shared.stopped.load(Ordering::SeqCst)
                                                || audio_shared.gen.load(Ordering::SeqCst) != gen
                                            {
                                                break;
                                            }
                                            ac.samples.extend(samples);
                                            ac.trim_behind(sr_f64);
                                            if !audio_shared.has_audio.swap(true, Ordering::SeqCst) {
                                                audio_shared.audio_first_ms.store(
                                                    pipeline_start.elapsed().as_millis() as u64,
                                                    Ordering::Relaxed,
                                                );
                                            }
                                        }
                                    }
                                }
                                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                                Err(_) => {
                                    if audio_shared.gen.load(Ordering::SeqCst) == gen {
                                        audio_shared.audio_eof.store(true, Ordering::SeqCst);
                                    }
                                    break;
                                }
                            }
                        }
                    });
                } else {
                    let _ = audio_child.kill();
                    let _ = audio_child.wait();
                    shared.audio_eof.store(true, Ordering::SeqCst);
                }
            }
            Err(_) => {
                shared.audio_eof.store(true, Ordering::SeqCst);
            }
        }

        if shared.stopped.load(Ordering::SeqCst) || shared.gen.load(Ordering::SeqCst) != gen {
            return;
        }

        // 2. Spawn video decoder (RGBA rawvideo pipe -> dedicated feeder thread into `VideoCache`).
        let mut video_cmd = build_video_cmd(&input, start_secs, w, h, fps, opts);
        let mut video_child = match video_cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                shared.buffering.store(false, Ordering::Relaxed);
                shared.set_error(format!("Could not start ffmpeg for playback: {e}"));
                if let Some(h) = &handle {
                    h.update(|_, _| {});
                }
                return;
            }
        };
        if shared.stopped.load(Ordering::SeqCst) || shared.gen.load(Ordering::SeqCst) != gen {
            let _ = video_child.kill();
            let _ = video_child.wait();
            return;
        }
        if let Some(stderr) = video_child.stderr.take() {
            spawn_stderr_logger("video", gen, stderr);
        }
        let Some(mut video_stdout) = video_child.stdout.take() else {
            let _ = video_child.kill();
            let _ = video_child.wait();
            shared.buffering.store(false, Ordering::Relaxed);
            shared.set_error("ffmpeg produced no video output.".to_string());
            return;
        };
        if let Ok(mut list) = shared.children.lock() {
            list.push(video_child);
        }

        // Video decoder thread: reads ahead up to `CACHE_AHEAD_SECS` and keeps `CACHE_BEHIND_SECS`
        // compressed in RAM for instant rollbacks.
        let decode_shared = Arc::clone(&shared);
        let _ = std::thread::Builder::new().name("anime-video-dec".into()).spawn(move || {
            let frame_bytes = (w as usize) * (h as usize) * 4;
            let mut decoded_index: u64 = 0;
            loop {
                if decode_shared.stopped.load(Ordering::SeqCst)
                    || decode_shared.gen.load(Ordering::SeqCst) != gen
                {
                    break;
                }
                // Backpressure once we have `CACHE_AHEAD_SECS` buffered ahead of playhead.
                let (ahead_s, ahead_frames) = decode_shared
                    .video_cache
                    .lock()
                    .map_or((0.0, 0), |vc| (vc.ahead_secs(), vc.frames.len().saturating_sub(vc.cursor)));
                if ahead_s >= CACHE_AHEAD_SECS {
                    // Compress any raw frames sitting behind the playhead while waiting.
                    compress_old_raw_frames(&decode_shared, gen);
                    std::thread::sleep(Duration::from_millis(20));
                    continue;
                }

                let mut buf = vec![0u8; frame_bytes];
                if !read_exact_or_eof(&mut video_stdout, &mut buf) {
                    if let Ok(mut vc) = decode_shared.video_cache.lock() {
                        if decode_shared.gen.load(Ordering::SeqCst) == gen {
                            vc.eof = true;
                        }
                    }
                    break;
                }

                let pts = start_secs + ((decoded_index as f64) / fps) * speed;
                decoded_index += 1;

                // Keep frames right ahead of playhead raw for zero-latency display;
                // compress frames further ahead into compact JPEG (~60-90 KB at 1080p).
                let data = if ahead_frames >= MAX_RAW_AHEAD_FRAMES {
                    match encode_rgba_to_jpeg(&buf, w, h) {
                        Some(jpg) => FrameData::Jpeg(jpg),
                        None => FrameData::Raw(buf),
                    }
                } else {
                    FrameData::Raw(buf)
                };

                if let Ok(mut vc) = decode_shared.video_cache.lock() {
                    if decode_shared.stopped.load(Ordering::SeqCst)
                        || decode_shared.gen.load(Ordering::SeqCst) != gen
                    {
                        break;
                    }
                    vc.frames.push_back(CachedFrame { pts, w, h, data });
                    vc.trim_behind();
                }

                // Periodically compress played raw frames behind cursor so raw memory stays tiny.
                if decoded_index % 4 == 0 {
                    compress_old_raw_frames(&decode_shared, gen);
                }
            }
        });

        // 3. Video playback & A/V sync loop (reads from `VideoCache`, never stalls on ffmpeg IO).
        let mut wall_start = Instant::now();
        let mut wall_anchor_secs = start_secs;
        let mut wall_paused_at: Option<Instant> = None;
        let mut seen_cache_seek_seq = shared.cache_seek_seq.load(Ordering::SeqCst);
        let mut displayed_first = false;
        let mut frames_shown: u64 = 0;

        let mut last_seen_underruns: u64 = 0;
        let mut last_desync_log: Option<Instant> = None;
        let mut severe_drift_since: Option<Instant> = None;
        let mut recent_drop_times: VecDeque<Instant> = VecDeque::new();

        loop {
            if shared.stopped.load(Ordering::SeqCst) || shared.gen.load(Ordering::SeqCst) != gen {
                return;
            }

            // Re-anchor wall clock if an in-cache seek happened.
            let seq = shared.cache_seek_seq.load(Ordering::SeqCst);
            if seq != seen_cache_seek_seq {
                seen_cache_seek_seq = seq;
                wall_anchor_secs = shared.current_seconds();
                wall_start = Instant::now();
                if shared.paused.load(Ordering::Relaxed) {
                    wall_paused_at = Some(wall_start);
                }
                severe_drift_since = None;
                recent_drop_times.clear();
            }

            // Peek next frame from `VideoCache`.
            let next_info = {
                let Ok(vc) = shared.video_cache.lock() else {
                    std::thread::sleep(Duration::from_millis(8));
                    continue;
                };
                if let Some(f) = vc.frames.get(vc.cursor) {
                    Some((f.pts, f.w, f.h))
                } else if vc.eof {
                    break;
                } else {
                    None
                }
            };

            let Some((pts, fw, fh)) = next_info else {
                std::thread::sleep(Duration::from_millis(8));
                continue;
            };

            shared.last_video_pts_ms.store((pts * 1000.0) as u64, Ordering::Relaxed);

            // First frame after start/hard-seek: display immediately (even if paused),
            // wait briefly for audio preroll so A/V start in lockstep, then release buffering.
            if !displayed_first {
                displayed_first = true;
                let first_video_ms = pipeline_start.elapsed().as_millis() as u64;
                if let Some(rgba) = take_frame_rgba_and_advance(&shared, gen) {
                    shared.pixels.set(fw, fh, rgba);
                    frames_shown += 1;
                    if let Some(h) = &handle {
                        h.update(|_, _| {});
                    }
                }

                let preroll_start = Instant::now();
                while preroll_start.elapsed() < PREROLL_TIMEOUT {
                    if shared.stopped.load(Ordering::SeqCst) || shared.gen.load(Ordering::SeqCst) != gen {
                        return;
                    }
                    if shared.audio_eof.load(Ordering::SeqCst) || shared.audio_buf_ms() >= PREROLL_TARGET_MS {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(8));
                }

                if shared.stopped.load(Ordering::SeqCst) || shared.gen.load(Ordering::SeqCst) != gen {
                    return;
                }

                shared.buffering.store(false, Ordering::SeqCst);
                wall_anchor_secs = start_secs;
                wall_start = Instant::now();
                if shared.paused.load(Ordering::Relaxed) {
                    wall_paused_at = Some(wall_start);
                }

                debug::always_event(
                    "video_ready",
                    json!({
                        "gen": gen,
                        "start_secs": round3(start_secs),
                        "first_video_ms": first_video_ms,
                        "first_audio_ms": shared.audio_first_ms.load(Ordering::Relaxed),
                        "preroll_wait_ms": preroll_start.elapsed().as_millis() as u64,
                        "audio_buf_ms": round1(shared.audio_buf_ms()),
                        "has_audio": shared.has_audio.load(Ordering::Relaxed),
                        "audio_eof": shared.audio_eof.load(Ordering::Relaxed),
                        "paused": shared.paused.load(Ordering::Relaxed),
                    }),
                );

                if let Some(h) = &handle {
                    h.update(|_, _| {});
                }
                continue;
            }

            // Synchronize against audio master clock (or fallback wall clock).
            loop {
                if shared.stopped.load(Ordering::SeqCst) || shared.gen.load(Ordering::SeqCst) != gen {
                    return;
                }
                if shared.cache_seek_seq.load(Ordering::SeqCst) != seen_cache_seek_seq {
                    break;
                }
                if shared.paused.load(Ordering::Relaxed) {
                    if wall_paused_at.is_none() {
                        wall_paused_at = Some(Instant::now());
                    }
                    severe_drift_since = None;
                    std::thread::sleep(Duration::from_millis(16));
                    continue;
                } else if let Some(paused_at) = wall_paused_at.take() {
                    wall_start += paused_at.elapsed();
                }

                // Detect audio buffer underruns and cleanly rebuffer instead of stuttering.
                let has_audio = shared.has_audio.load(Ordering::Relaxed);
                if has_audio {
                    let underruns = shared.audio_underruns.load(Ordering::Relaxed);
                    if underruns > last_seen_underruns {
                        last_seen_underruns = underruns;
                        let buf_ms = shared.audio_buf_ms();
                        let audio_eof = shared.audio_eof.load(Ordering::Relaxed);
                        let should_rebuffer = buf_ms < 20.0 && !audio_eof;
                        let clock = shared.current_seconds();
                        let drift_ms = ((pts - clock) / speed) * 1000.0;
                        debug::always_event(
                            "video_underrun",
                            json!({
                                "gen": gen,
                                "audio_clock": round3(clock),
                                "video_pts": round3(pts),
                                "drift_ms": round1(drift_ms),
                                "audio_buf_ms": round1(buf_ms),
                                "underrun_callbacks": underruns,
                                "silence_frames": shared.audio_silence_frames.load(Ordering::Relaxed),
                                "rebuffered": should_rebuffer,
                            }),
                        );
                        if should_rebuffer {
                            shared.buffering.store(true, Ordering::SeqCst);
                            if let Some(h) = &handle {
                                h.update(|_, _| {});
                            }
                            let rebuf_start = Instant::now();
                            while rebuf_start.elapsed() < REBUFFER_TIMEOUT {
                                if shared.stopped.load(Ordering::SeqCst)
                                    || shared.gen.load(Ordering::SeqCst) != gen
                                {
                                    return;
                                }
                                if shared.audio_buf_ms() >= REBUFFER_RESUME_MS
                                    || shared.audio_eof.load(Ordering::Relaxed)
                                {
                                    break;
                                }
                                std::thread::sleep(Duration::from_millis(12));
                            }
                            wall_start += rebuf_start.elapsed();
                            if shared.audio_buf_ms() < 20.0 && !shared.audio_eof.load(Ordering::Relaxed) {
                                log_desync(
                                    &shared,
                                    gen,
                                    "audio_stall",
                                    "auto_resync",
                                    pts,
                                    clock,
                                    wall_anchor_secs + wall_start.elapsed().as_secs_f64() * speed,
                                    fps,
                                    frames_shown,
                                    recent_drop_times.len() as u64,
                                );
                                if try_auto_resync(&input, &shared, &handle, gen, "audio_stall", drift_ms) {
                                    return;
                                }
                            }
                            shared.buffering.store(false, Ordering::SeqCst);
                            if let Some(h) = &handle {
                                h.update(|_, _| {});
                            }
                            continue;
                        }
                    }
                }

                let wall_pos = wall_anchor_secs + wall_start.elapsed().as_secs_f64() * speed;
                let clock = if has_audio {
                    shared.current_seconds()
                } else {
                    shared.wall_pos_ms.store((wall_pos * 1000.0) as u64, Ordering::Relaxed);
                    wall_pos
                };

                // Convert media-time difference into real wall-clock seconds for pacing & drift.
                let ahead = (pts - clock) / speed;
                let drift_ms = ahead * 1000.0;

                if let Ok(mut meta) = shared.sync_meta.lock() {
                    if drift_ms.abs() > meta.max_abs_drift_ms {
                        meta.max_abs_drift_ms = drift_ms.abs();
                    }
                }

                // Track sustained severe drift for auto-resync.
                if has_audio && drift_ms.abs() >= SEVERE_DESYNC_MS {
                    let since = *severe_drift_since.get_or_insert_with(Instant::now);
                    if since.elapsed() >= SEVERE_DESYNC_HOLD {
                        let reason = if drift_ms < 0.0 { "video_behind" } else { "video_ahead" };
                        log_desync(
                            &shared,
                            gen,
                            reason,
                            "auto_resync",
                            pts,
                            clock,
                            wall_pos,
                            fps,
                            frames_shown,
                            recent_drop_times.len() as u64,
                        );
                        if try_auto_resync(&input, &shared, &handle, gen, reason, drift_ms) {
                            return;
                        }
                        severe_drift_since = None;
                    }
                } else {
                    severe_drift_since = None;
                }

                // If audio hit EOF early while video still has frames ahead, either resync or
                // gracefully fall back to wall-clock near the very end of the episode.
                if has_audio && ahead > 0.25 && shared.audio_eof.load(Ordering::Relaxed) && shared.audio_buf_ms() < 5.0 {
                    let dur = shared.duration_ms.load(Ordering::Relaxed) as f64 / 1000.0;
                    let near_end = dur > 5.0 && pts >= dur - 3.0;
                    if near_end {
                        shared.has_audio.store(false, Ordering::SeqCst);
                        wall_anchor_secs = clock;
                        wall_start = Instant::now();
                        continue;
                    } else {
                        log_desync(
                            &shared,
                            gen,
                            "audio_eof_early",
                            "auto_resync",
                            pts,
                            clock,
                            wall_pos,
                            fps,
                            frames_shown,
                            recent_drop_times.len() as u64,
                        );
                        if try_auto_resync(&input, &shared, &handle, gen, "audio_eof_early", drift_ms) {
                            return;
                        }
                        shared.has_audio.store(false, Ordering::SeqCst);
                        wall_anchor_secs = clock;
                        wall_start = Instant::now();
                        continue;
                    }
                }

                if ahead > 0.006 {
                    if has_audio
                        && drift_ms >= DESYNC_LOG_THRESHOLD_MS
                        && last_desync_log.is_none_or(|t| t.elapsed() >= DESYNC_LOG_COOLDOWN)
                    {
                        last_desync_log = Some(Instant::now());
                        log_desync(
                            &shared,
                            gen,
                            "video_ahead",
                            "wait_audio",
                            pts,
                            clock,
                            wall_pos,
                            fps,
                            frames_shown,
                            recent_drop_times.len() as u64,
                        );
                    }
                    std::thread::sleep(Duration::from_secs_f64(ahead.min(0.03)));
                    continue;
                }

                // Drop frame if we fell noticeably behind audio.
                if ahead < FRAME_DROP_THRESHOLD_S && frames_shown > 2 {
                    advance_video_cursor(&shared, gen);
                    shared.dropped_frames.fetch_add(1, Ordering::Relaxed);
                    let now = Instant::now();
                    recent_drop_times.push_back(now);
                    while recent_drop_times.front().is_some_and(|t| now.duration_since(*t) > EXCESSIVE_DROPS_WINDOW) {
                        recent_drop_times.pop_front();
                    }

                    if recent_drop_times.len() as u64 >= EXCESSIVE_DROPS_LIMIT && has_audio {
                        log_desync(
                            &shared,
                            gen,
                            "excessive_drops",
                            "auto_resync",
                            pts,
                            clock,
                            wall_pos,
                            fps,
                            frames_shown,
                            recent_drop_times.len() as u64,
                        );
                        if try_auto_resync(&input, &shared, &handle, gen, "excessive_drops", drift_ms) {
                            return;
                        }
                        recent_drop_times.clear();
                    } else if drift_ms.abs() >= DESYNC_LOG_THRESHOLD_MS
                        && last_desync_log.is_none_or(|t| t.elapsed() >= DESYNC_LOG_COOLDOWN)
                    {
                        last_desync_log = Some(Instant::now());
                        log_desync(
                            &shared,
                            gen,
                            "video_behind",
                            "drop_frames",
                            pts,
                            clock,
                            wall_pos,
                            fps,
                            frames_shown,
                            recent_drop_times.len() as u64,
                        );
                    }
                    break;
                }

                if let Some(rgba) = take_frame_rgba_and_advance(&shared, gen) {
                    shared.pixels.set(fw, fh, rgba);
                    frames_shown += 1;
                    if let Some(h) = &handle {
                        h.update(|_, _| {});
                    }
                }
                break;
            }
        }

        if !shared.stopped.load(Ordering::SeqCst) && shared.gen.load(Ordering::SeqCst) == gen {
            shared.buffering.store(false, Ordering::Relaxed);
            if frames_shown == 0 {
                shared.set_error("This stream could not be decoded. Try switching servers or quality.".to_string());
            } else {
                shared.ended.store(true, Ordering::Relaxed);
                let max_drift = shared.sync_meta.lock().map_or(0.0, |m| m.max_abs_drift_ms);
                debug::always_event(
                    "video_eof",
                    json!({
                        "gen": gen,
                        "position": round3(shared.current_seconds()),
                        "duration": round3(shared.duration_ms.load(Ordering::Relaxed) as f64 / 1000.0),
                        "frames_shown": frames_shown,
                        "dropped_frames": shared.dropped_frames.load(Ordering::Relaxed),
                        "underruns": shared.audio_underruns.load(Ordering::Relaxed),
                        "max_abs_drift_ms": round1(max_drift),
                        "resync_count": shared.resync_count.load(Ordering::Relaxed),
                        "pause_count": shared.pause_count.load(Ordering::Relaxed),
                    }),
                );
            }
            if let Some(h) = &handle {
                h.update(|_, _| {});
            }
        }
    });
}

/// Decodes the frame at `video_cache.cursor` to RGBA and advances `cursor` by 1.
fn take_frame_rgba_and_advance(shared: &Shared, gen: u64) -> Option<Vec<u8>> {
    // Extract raw bytes or JPEG bytes under lock, then decode JPEG outside the lock.
    let extracted = {
        let mut vc = shared.video_cache.lock().ok()?;
        if shared.gen.load(Ordering::SeqCst) != gen {
            return None;
        }
        let f = vc.frames.get(vc.cursor)?;
        let out = match &f.data {
            FrameData::Raw(v) => Ok(v.clone()),
            FrameData::Jpeg(j) => Err(j.clone()),
        };
        vc.cursor += 1;
        vc.trim_behind();
        out
    };
    match extracted {
        Ok(rgba) => Some(rgba),
        Err(jpg) => image::load_from_memory_with_format(&jpg, ImageFormat::Jpeg)
            .ok()
            .map(|img| img.into_rgba8().into_raw()),
    }
}

fn advance_video_cursor(shared: &Shared, gen: u64) {
    if let Ok(mut vc) = shared.video_cache.lock() {
        if shared.gen.load(Ordering::SeqCst) == gen && vc.cursor < vc.frames.len() {
            vc.cursor += 1;
            vc.trim_behind();
        }
    }
}

/// Compresses one `Raw` frame sitting behind `cursor` into `Jpeg` (outside the lock) to keep RAM low.
fn compress_old_raw_frames(shared: &Shared, gen: u64) {
    loop {
        let candidate = {
            let Ok(vc) = shared.video_cache.lock() else { return };
            if shared.gen.load(Ordering::SeqCst) != gen {
                return;
            }
            vc.frames
                .iter()
                .take(vc.cursor)
                .find_map(|f| match &f.data {
                    FrameData::Raw(raw) => Some((f.pts, f.w, f.h, raw.clone())),
                    FrameData::Jpeg(_) => None,
                })
        };
        let Some((pts, w, h, raw)) = candidate else { return };
        let Some(jpg) = encode_rgba_to_jpeg(&raw, w, h) else { return };
        if let Ok(mut vc) = shared.video_cache.lock() {
            if shared.gen.load(Ordering::SeqCst) != gen {
                return;
            }
            if let Some(f) = vc.frames.iter_mut().find(|f| (f.pts - pts).abs() < 1e-6) {
                f.data = FrameData::Jpeg(jpg);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn log_desync(
    shared: &Shared,
    gen: u64,
    reason: &'static str,
    action: &'static str,
    video_pts: f64,
    audio_clock: f64,
    wall_pos: f64,
    fps: f64,
    frame_index: u64,
    recent_drops: u64,
) {
    let sr = shared.sample_rate.load(Ordering::Relaxed).max(1) as f64;
    let silence_ms = (shared.audio_silence_frames.load(Ordering::Relaxed) as f64 / sr) * 1000.0;
    let (since_resume_ms, since_seek_ms) = if let Ok(meta) = shared.sync_meta.lock() {
        (
            meta.last_resume_at.map(|t| t.elapsed().as_millis() as u64),
            meta.last_seek_at.elapsed().as_millis() as u64,
        )
    } else {
        (None, 0)
    };
    debug::always_event(
        "video_desync",
        json!({
            "gen": gen,
            "reason": reason,
            "action": action,
            "drift_ms": round1((video_pts - audio_clock) * 1000.0),
            "audio_clock": round3(audio_clock),
            "video_pts": round3(video_pts),
            "wall_pos": round3(wall_pos),
            "audio_wall_drift_ms": round1((audio_clock - wall_pos) * 1000.0),
            "audio_buf_ms": round1(shared.audio_buf_ms()),
            "sample_rate": shared.sample_rate.load(Ordering::Relaxed),
            "fps": fps,
            "frame_index": frame_index,
            "dropped_frames": shared.dropped_frames.load(Ordering::Relaxed),
            "recent_drops": recent_drops,
            "underruns": shared.audio_underruns.load(Ordering::Relaxed),
            "silence_ms": round1(silence_ms),
            "pause_count": shared.pause_count.load(Ordering::Relaxed),
            "since_last_resume_ms": since_resume_ms,
            "since_last_seek_ms": since_seek_ms,
            "audio_eof": shared.audio_eof.load(Ordering::Relaxed),
            "source_kind": shared.source_kind,
            "separate_audio": shared.separate_audio,
        }),
    );
}

fn spawn_stderr_logger(stream: &'static str, gen: u64, stderr: impl Read + Send + 'static) {
    let _ = std::thread::Builder::new().name(format!("ffmpeg-err-{stream}")).spawn(move || {
        let reader = BufReader::new(stderr);
        for line in reader.lines().take(MAX_STDERR_LINES).flatten() {
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                debug::always_event(
                    "video_ffmpeg_stderr",
                    json!({
                        "gen": gen,
                        "stream": stream,
                        "message": trimmed,
                    }),
                );
            }
        }
    });
}

/// Decodes raw little-endian stereo `f32` bytes into complete `(L, R)` sample pairs,
/// preserving any trailing `0..7` bytes in `rem` across partial pipe reads.
fn decode_stereo_f32_aligned(chunk: &[u8], rem: &mut [u8; 8], rem_len: &mut usize) -> Vec<f32> {
    let total = *rem_len + chunk.len();
    let complete_frames = total / 8;
    let mut out = Vec::with_capacity(complete_frames * 2);
    let mut consumed = 0usize;

    if *rem_len > 0 {
        let need = 8 - *rem_len;
        if chunk.len() < need {
            rem[*rem_len..*rem_len + chunk.len()].copy_from_slice(chunk);
            *rem_len += chunk.len();
            return out;
        }
        rem[*rem_len..8].copy_from_slice(&chunk[..need]);
        out.push(f32::from_le_bytes([rem[0], rem[1], rem[2], rem[3]]));
        out.push(f32::from_le_bytes([rem[4], rem[5], rem[6], rem[7]]));
        *rem_len = 0;
        consumed = need;
    }

    let rest = &chunk[consumed..];
    let usable = rest.len() - (rest.len() % 8);
    for frame in rest[..usable].chunks_exact(8) {
        out.push(f32::from_le_bytes([frame[0], frame[1], frame[2], frame[3]]));
        out.push(f32::from_le_bytes([frame[4], frame[5], frame[6], frame[7]]));
    }

    let trailing = rest.len() - usable;
    if trailing > 0 {
        rem[..trailing].copy_from_slice(&rest[usable..]);
        *rem_len = trailing;
    }
    out
}

/// Quantizes probed FPS to 3 decimal places so Rust's `frame_index / fps` matches ffmpeg's `-r`.
fn quantize_fps(raw_fps: f64) -> f64 {
    (raw_fps.clamp(12.0, 60.0) * 1000.0).round() / 1000.0
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn read_exact_or_eof(reader: &mut impl Read, mut buf: &mut [u8]) -> bool {
    while !buf.is_empty() {
        match reader.read(buf) {
            Ok(0) => return false,
            Ok(n) => buf = &mut buf[n..],
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return false,
        }
    }
    true
}

fn open_cpal_output(shared: Arc<Shared>) -> Option<cpal::Stream> {
    let host = cpal::default_host();
    let device = host.default_output_device()?;
    let config = device.default_output_config().ok()?;
    let channels = config.channels() as usize;
    let rate = config.sample_rate();
    shared.sample_rate.store(rate, Ordering::Relaxed);
    shared.channels.store(channels as u32, Ordering::Relaxed);

    let stream_config: cpal::StreamConfig = config.into();
    let stream = device
        .build_output_stream(
            stream_config,
            move |data: &mut [f32], _| {
                if shared.stopped.load(Ordering::Relaxed)
                    || shared.paused.load(Ordering::Relaxed)
                    || shared.buffering.load(Ordering::Relaxed)
                {
                    data.fill(0.0);
                    return;
                }
                let muted = shared.muted.load(Ordering::Relaxed);
                let vol = if muted { 0.0 } else { shared.volume.load(Ordering::Relaxed) as f32 / 1000.0 };
                let Ok(mut ac) = shared.audio_cache.lock() else {
                    data.fill(0.0);
                    return;
                };
                let mut missing_frames = 0u64;
                let total_frames = ac.total_frames();
                for frame in data.chunks_mut(channels.max(1)) {
                    if ac.cursor_frame < total_frames {
                        let idx = ac.cursor_frame * 2;
                        let l = ac.samples[idx];
                        let r = ac.samples[idx + 1];
                        ac.cursor_frame += 1;
                        if channels == 1 {
                            frame[0] = ((l + r) * 0.5 * vol).clamp(-1.0, 1.0);
                        } else {
                            frame[0] = (l * vol).clamp(-1.0, 1.0);
                            frame[1] = (r * vol).clamp(-1.0, 1.0);
                            for extra in &mut frame[2..] {
                                *extra = 0.0;
                            }
                        }
                    } else {
                        missing_frames += 1;
                        frame.fill(0.0);
                    }
                }
                if missing_frames > 0
                    && shared.has_audio.load(Ordering::Relaxed)
                    && !shared.audio_eof.load(Ordering::Relaxed)
                {
                    shared.audio_underruns.fetch_add(1, Ordering::Relaxed);
                    shared.audio_silence_frames.fetch_add(missing_frames, Ordering::Relaxed);
                }
            },
            |_err| {},
            None,
        )
        .ok()?;
    stream.play().ok()?;
    Some(stream)
}

fn probe_media(input: &MediaInput) -> ProbeInfo {
    let default = ProbeInfo { width: 1280, height: 720, fps: 24.0, duration: 0.0 };
    let mut cmd = Command::new(miruro::ffprobe_exe());
    miruro::hide_window(&mut cmd);
    cmd.args(["-v", "error", "-print_format", "json", "-show_format", "-show_streams"]);
    match input {
        MediaInput::Stream(src) => {
            miruro::add_http_args(&mut cmd, src, src.hls);
            cmd.arg(&src.url);
        }
        MediaInput::LocalFile(path) => {
            cmd.arg(path);
        }
    }
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    let Ok(out) = cmd.output() else { return default };
    let Ok(val) = serde_json::from_slice::<serde_json::Value>(&out.stdout) else { return default };

    let mut info = default;
    if let Some(dur) = val.pointer("/format/duration").and_then(|v| v.as_str()).and_then(|s| s.parse::<f64>().ok()) {
        info.duration = dur;
    }
    if let Some(streams) = val.get("streams").and_then(|v| v.as_array()) {
        for st in streams {
            if st.get("codec_type").and_then(|v| v.as_str()) == Some("video") {
                if let Some(w) = st.get("width").and_then(|v| v.as_u64()) {
                    info.width = w as u32;
                }
                if let Some(h) = st.get("height").and_then(|v| v.as_u64()) {
                    info.height = h as u32;
                }
                if let Some(rate) = st
                    .get("avg_frame_rate")
                    .or_else(|| st.get("r_frame_rate"))
                    .and_then(|v| v.as_str())
                    .and_then(parse_fraction)
                {
                    if rate >= 10.0 && rate <= 120.0 {
                        info.fps = rate;
                    }
                }
                if info.duration <= 0.0 {
                    if let Some(dur) = st.get("duration").and_then(|v| v.as_str()).and_then(|s| s.parse::<f64>().ok()) {
                        info.duration = dur;
                    }
                }
                break;
            }
        }
    }
    info
}

fn parse_fraction(s: &str) -> Option<f64> {
    if let Some((a, b)) = s.split_once('/') {
        let num: f64 = a.parse().ok()?;
        let den: f64 = b.parse().ok()?;
        if den > 0.0 { Some(num / den) } else { None }
    } else {
        s.parse().ok()
    }
}

fn fit_dimensions(w: u32, h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    let (w, h) = (w.max(2), h.max(2));
    let scale = (max_w as f64 / w as f64).min(max_h as f64 / h as f64).min(1.0);
    let nw = (((w as f64 * scale).round() as u32) & !1).max(2);
    let nh = (((h as f64 * scale).round() as u32) & !1).max(2);
    (nw, nh)
}

fn add_stream_reconnect_args(cmd: &mut Command) {
    cmd.args([
        "-reconnect",
        "1",
        "-reconnect_streamed",
        "1",
        "-reconnect_on_network_error",
        "1",
        "-reconnect_delay_max",
        "5",
    ]);
}

fn build_video_cmd(
    input: &MediaInput,
    start_secs: f64,
    w: u32,
    h: u32,
    fps: f64,
    opts: PlayerOptions,
) -> Command {
    let mut cmd = Command::new(miruro::ffmpeg_exe());
    miruro::hide_window(&mut cmd);
    cmd.args(["-loglevel", "error", "-fflags", "+genpts+discardcorrupt"]);
    let seek = start_secs > 0.05;
    let ss = format!("{start_secs:.3}");
    if seek {
        cmd.args(["-ss", &ss]);
    }
    match input {
        MediaInput::Stream(src) => {
            add_stream_reconnect_args(&mut cmd);
            miruro::add_http_args(&mut cmd, src, src.hls);
            cmd.args(["-i", &src.url]);
        }
        MediaInput::LocalFile(path) => {
            cmd.arg("-i").arg(path);
        }
    }
    if seek {
        cmd.args(["-copyts", "-start_at_zero", "-ss", &ss]);
    }
    let speed = opts.speed.clamp(0.5, 2.0);
    let vf = if (speed - 1.0).abs() > 0.01 {
        format!("scale={w}:{h}:flags=fast_bilinear,setpts=(PTS-STARTPTS)/{speed:.3}")
    } else {
        format!("scale={w}:{h}:flags=fast_bilinear")
    };
    cmd.args([
        "-an",
        "-sn",
        "-dn",
        "-vf",
        &vf,
        "-fps_mode",
        "cfr",
        "-r",
        &format!("{fps:.3}"),
        "-pix_fmt",
        "rgba",
        "-f",
        "rawvideo",
        "pipe:1",
    ]);
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd
}

fn build_audio_cmd(input: &MediaInput, start_secs: f64, sample_rate: u32, opts: PlayerOptions) -> Command {
    let mut cmd = Command::new(miruro::ffmpeg_exe());
    miruro::hide_window(&mut cmd);
    cmd.args(["-loglevel", "error", "-fflags", "+genpts+discardcorrupt"]);
    let seek = start_secs > 0.05;
    let ss = format!("{start_secs:.3}");
    if seek {
        cmd.args(["-ss", &ss]);
    }
    match input {
        MediaInput::Stream(src) => {
            add_stream_reconnect_args(&mut cmd);
            miruro::add_http_args(&mut cmd, src, src.hls);
            let url = src.audio_url.as_deref().unwrap_or(&src.url);
            cmd.args(["-i", url]);
        }
        MediaInput::LocalFile(path) => {
            cmd.arg("-i").arg(path);
        }
    }
    if seek {
        cmd.args(["-copyts", "-start_at_zero", "-ss", &ss]);
    }
    let speed = opts.speed.clamp(0.5, 2.0);
    let mut af = String::from("aresample=async=1:first_pts=0");
    if (speed - 1.0).abs() > 0.01 {
        af.push_str(&format!(",atempo={speed:.3}"));
    }
    if opts.night_mode {
        af.push_str(",dynaudnorm=f=150:g=15");
    }
    cmd.args([
        "-vn",
        "-sn",
        "-dn",
        "-af",
        &af,
        "-ac",
        "2",
        "-ar",
        &sample_rate.to_string(),
        "-f",
        "f32le",
        "pipe:1",
    ]);
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd
}

/// Optional external `mpv` launcher (matching `ani-cli`'s exact flags).
pub fn launch_mpv(input: &MediaInput, title: &str, start_secs: f64) -> Result<(), String> {
    let exe = if cfg!(windows) { "mpv.exe" } else { "mpv" };
    let mut cmd = Command::new(exe);
    cmd.arg(format!("--force-media-title={title}"));
    if start_secs > 1.0 {
        cmd.arg(format!("--start={start_secs:.1}"));
    }
    match input {
        MediaInput::Stream(src) => {
            if !src.referer.is_empty() {
                cmd.arg(format!("--referrer={}", src.referer));
            }
            if !src.origin.is_empty() {
                cmd.arg(format!("--http-header-fields=Origin: {}", src.origin));
            }
            if src.hls && src.sub_url.is_none() {
                cmd.arg("--demuxer-lavf-format=hls");
            }
            if let Some(audio) = &src.audio_url {
                cmd.arg(format!("--audio-file={audio}"));
            }
            if let Some(sub) = &src.sub_url {
                cmd.arg(format!("--sub-file={sub}"));
            }
            cmd.arg(&src.url);
        }
        MediaInput::LocalFile(path) => {
            let sidecar = path.with_extension("vtt");
            if sidecar.exists() {
                cmd.arg(format!("--sub-file={}", sidecar.display()));
            }
            cmd.arg(path);
        }
    }
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    cmd.spawn().map_err(|e| format!("Could not launch mpv: {e}"))?;
    Ok(())
}

/// Formats seconds as `M:SS` or `H:MM:SS`.
pub fn format_time(secs: f64) -> String {
    let total = secs.max(0.0).floor() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_dimensions_even_and_capped() {
        assert_eq!(fit_dimensions(1920, 1080, 1280, 720), (1280, 720));
        assert_eq!(fit_dimensions(1920, 1080, 1920, 1080), (1920, 1080));
        assert_eq!(fit_dimensions(640, 360, 1280, 720), (640, 360));
        assert_eq!(fit_dimensions(1920, 800, 1280, 720), (1280, 532));
    }

    #[test]
    fn formats_timestamps() {
        assert_eq!(format_time(0.0), "0:00");
        assert_eq!(format_time(65.4), "1:05");
        assert_eq!(format_time(3661.0), "1:01:01");
    }

    #[test]
    fn quantizes_fps_to_match_ffmpeg_flag() {
        assert_eq!(quantize_fps(24000.0 / 1001.0), 23.976);
        assert_eq!(quantize_fps(30000.0 / 1001.0), 29.97);
        assert_eq!(quantize_fps(5.0), 12.0);
        assert_eq!(quantize_fps(120.0), 60.0);
    }

    #[test]
    fn decodes_stereo_f32_across_unaligned_pipe_reads() {
        let expected: Vec<f32> = vec![0.25, -0.5, 0.75, -1.0, 0.125, 0.5];
        let mut raw = Vec::new();
        for s in &expected {
            raw.extend_from_slice(&s.to_le_bytes());
        }
        let cuts = [3, 5, 11, 14, raw.len()];
        let mut rem = [0u8; 8];
        let mut rem_len = 0usize;
        let mut decoded = Vec::new();
        let mut prev = 0;
        for cut in cuts {
            decoded.extend(decode_stereo_f32_aligned(&raw[prev..cut], &mut rem, &mut rem_len));
            prev = cut;
        }
        assert_eq!(rem_len, 0);
        assert_eq!(decoded, expected);
    }

    #[test]
    fn audio_cache_seeks_backward_and_trims() {
        let sr = 1000.0;
        let mut ac = AudioCache::new(10.0, 1.0);
        // Push 25 seconds of stereo samples (10.0..35.0)
        ac.samples.extend(vec![0.0f32; 25_000 * 2]);
        ac.cursor_frame = 20_000; // at 30.0s
        assert!((ac.current_secs(sr) - 30.0).abs() < 1e-6);
        // Rollback 10s to 20.0s -> cache hit!
        assert!(ac.seek_to(20.0, sr));
        assert!((ac.current_secs(sr) - 20.0).abs() < 1e-6);
        // Outside cache (5.0s) -> miss
        assert!(!ac.seek_to(5.0, sr));
    }

    #[test]
    fn video_cache_seeks_and_jpeg_roundtrips() {
        let mut vc = VideoCache::new();
        let raw = vec![128u8; 16 * 16 * 4];
        let jpg = encode_rgba_to_jpeg(&raw, 16, 16).expect("jpeg encode");
        for i in 0..48 {
            vc.frames.push_back(CachedFrame {
                pts: 10.0 + (i as f64) * 0.5,
                w: 16,
                h: 16,
                data: FrameData::Jpeg(jpg.clone()),
            });
        }
        vc.cursor = 40; // at 30.0s
        // Seek back 10s to 20.0s
        let (w, h, pts, rgba) = vc.seek_to(20.0).expect("cache hit");
        assert_eq!((w, h), (16, 16));
        assert!((pts - 20.0).abs() < 1e-6);
        assert_eq!(rgba.len(), 16 * 16 * 4);
        assert_eq!(vc.cursor, 20);
        // Outside cache -> miss
        assert!(vc.seek_to(5.0).is_none());
    }
}
