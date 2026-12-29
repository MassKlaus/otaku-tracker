//! Built-in video player for anime episodes: decodes HLS streams and local `.mp4` files with
//! `ffmpeg`, plays stereo audio through `cpal` as the master clock, and pushes synchronized RGBA
//! frames into a `rune::Pixels` texture.

use std::collections::VecDeque;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use rune::{AppHandle, Pixels};

use crate::app::State;
use crate::miruro::{self, StreamSource};

/// Maximum decoded video dimensions pushed to the GPU texture (16:9 720p keeps RGBA pipe fast).
const MAX_VIDEO_W: u32 = 1280;
const MAX_VIDEO_H: u32 = 720;

#[derive(Clone, Debug)]
pub enum MediaInput {
    Stream(StreamSource),
    LocalFile(PathBuf),
}

#[derive(Clone, Debug)]
struct ProbeInfo {
    width: u32,
    height: u32,
    fps: f64,
    duration: f64,
}

struct Shared {
    pixels: Pixels,
    /// Incremented on every seek or stop; worker threads exit when their gen != current.
    gen: AtomicU64,
    stopped: AtomicBool,
    paused: AtomicBool,
    buffering: AtomicBool,
    ended: AtomicBool,
    muted: AtomicBool,
    /// Volume 0..=1000 (representing 0.0..=1.0).
    volume: AtomicU32,
    /// Seek base in milliseconds.
    seek_base_ms: AtomicU64,
    /// Total duration in milliseconds (0 if unknown).
    duration_ms: AtomicU64,
    /// Stereo sample frames played by cpal since the last seek.
    audio_frames_played: AtomicU64,
    /// Audio device sample rate.
    sample_rate: AtomicU32,
    /// True once cpal has started consuming audio for the current generation.
    has_audio: AtomicBool,
    /// Fallback wall-clock position in ms when no audio track/device is active.
    wall_pos_ms: AtomicU64,
    /// Ring buffer of interleaved stereo f32 samples fed by ffmpeg audio pipe.
    audio_buf: Mutex<VecDeque<f32>>,
    /// Active ffmpeg child processes so stop/seek can kill them immediately.
    children: Mutex<Vec<Child>>,
    /// Last playback error, if any.
    error: Mutex<Option<String>>,
    /// Probed video info (cached across seeks).
    probe: Mutex<Option<ProbeInfo>>,
}

impl Shared {
    fn current_seconds(&self) -> f64 {
        let base = self.seek_base_ms.load(Ordering::Relaxed) as f64 / 1000.0;
        if self.has_audio.load(Ordering::Relaxed) {
            let sr = self.sample_rate.load(Ordering::Relaxed).max(1) as f64;
            let frames = self.audio_frames_played.load(Ordering::Relaxed) as f64;
            base + frames / sr
        } else {
            self.wall_pos_ms.load(Ordering::Relaxed) as f64 / 1000.0
        }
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

    fn clear_audio(&self) {
        if let Ok(mut buf) = self.audio_buf.lock() {
            buf.clear();
        }
        self.audio_frames_played.store(0, Ordering::Relaxed);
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
    pub fn start(input: MediaInput, handle: Option<AppHandle<State>>, start_secs: f64, volume: f32) -> Self {
        let shared = Arc::new(Shared {
            pixels: Pixels::new(),
            gen: AtomicU64::new(1),
            stopped: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            buffering: AtomicBool::new(true),
            ended: AtomicBool::new(false),
            muted: AtomicBool::new(false),
            volume: AtomicU32::new((volume.clamp(0.0, 1.0) * 1000.0) as u32),
            seek_base_ms: AtomicU64::new((start_secs.max(0.0) * 1000.0) as u64),
            duration_ms: AtomicU64::new(0),
            audio_frames_played: AtomicU64::new(0),
            sample_rate: AtomicU32::new(48_000),
            has_audio: AtomicBool::new(false),
            wall_pos_ms: AtomicU64::new((start_secs.max(0.0) * 1000.0) as u64),
            audio_buf: Mutex::new(VecDeque::with_capacity(48_000 * 2)),
            children: Mutex::new(Vec::new()),
            error: Mutex::new(None),
            probe: Mutex::new(None),
        });

        let audio_stream = open_cpal_output(Arc::clone(&shared));

        let player = VideoPlayer { input, shared, handle, _audio_stream: audio_stream };
        player.spawn_pipeline(start_secs.max(0.0));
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
        self.shared.paused.store(!was, Ordering::Relaxed);
        self.wake_ui();
    }

    pub fn set_paused(&self, paused: bool) {
        self.shared.paused.store(paused, Ordering::Relaxed);
        self.wake_ui();
    }

    pub fn toggle_mute(&self) {
        let was = self.shared.muted.load(Ordering::Relaxed);
        self.shared.muted.store(!was, Ordering::Relaxed);
        self.wake_ui();
    }

    pub fn set_volume(&self, v: f32) {
        self.shared.volume.store((v.clamp(0.0, 1.0) * 1000.0) as u32, Ordering::Relaxed);
        if v > 0.0 {
            self.shared.muted.store(false, Ordering::Relaxed);
        }
        self.wake_ui();
    }

    pub fn seek(&self, target_secs: f64) {
        let dur = self.duration();
        let clamped = if dur > 1.0 { target_secs.clamp(0.0, (dur - 0.5).max(0.0)) } else { target_secs.max(0.0) };
        self.shared.gen.fetch_add(1, Ordering::SeqCst);
        self.shared.kill_children();
        self.shared.clear_audio();
        self.shared.ended.store(false, Ordering::Relaxed);
        self.shared.buffering.store(true, Ordering::Relaxed);
        self.shared.seek_base_ms.store((clamped * 1000.0) as u64, Ordering::Relaxed);
        self.shared.wall_pos_ms.store((clamped * 1000.0) as u64, Ordering::Relaxed);
        if let Ok(mut err) = self.shared.error.lock() {
            *err = None;
        }
        self.spawn_pipeline(clamped);
        self.wake_ui();
    }

    pub fn stop(&self) {
        self.shared.stopped.store(true, Ordering::SeqCst);
        self.shared.gen.fetch_add(1, Ordering::SeqCst);
        self.shared.kill_children();
        self.shared.clear_audio();
    }

    fn wake_ui(&self) {
        if let Some(h) = &self.handle {
            h.update(|_, _| {});
        }
    }

    fn spawn_pipeline(&self, start_secs: f64) {
        let gen = self.shared.gen.load(Ordering::SeqCst);
        let shared = Arc::clone(&self.shared);
        let input = self.input.clone();
        let handle = self.handle.clone();

        let _ = std::thread::Builder::new().name("anime-video".into()).spawn(move || {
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

            let (w, h) = fit_dimensions(probe.width, probe.height, MAX_VIDEO_W, MAX_VIDEO_H);
            let fps = probe.fps.clamp(12.0, 60.0);
            let sr = shared.sample_rate.load(Ordering::Relaxed).max(8000);

            // 1. Spawn audio decoder thread (feeds cpal ring buffer).
            let mut audio_cmd = build_audio_cmd(&input, start_secs, sr);
            if let Ok(mut audio_child) = audio_cmd.spawn() {
                if let Some(mut audio_stdout) = audio_child.stdout.take() {
                    if let Ok(mut list) = shared.children.lock() {
                        list.push(audio_child);
                    }
                    let audio_shared = Arc::clone(&shared);
                    let _ = std::thread::Builder::new().name("anime-audio".into()).spawn(move || {
                        let mut chunk = vec![0u8; 4096 * 4]; // 2048 stereo f32 frames
                        let max_samples = (sr as usize) * 2; // ~1 second buffer
                        loop {
                            if audio_shared.stopped.load(Ordering::SeqCst)
                                || audio_shared.gen.load(Ordering::SeqCst) != gen
                            {
                                break;
                            }
                            // Backpressure so ffmpeg doesn't read way ahead while paused.
                            let queued = audio_shared.audio_buf.lock().map_or(0, |b| b.len());
                            if queued >= max_samples {
                                std::thread::sleep(Duration::from_millis(12));
                                continue;
                            }
                            match audio_stdout.read(&mut chunk) {
                                Ok(0) => break,
                                Ok(n) => {
                                    let usable = n - (n % 4);
                                    if usable > 0 {
                                        if let Ok(mut buf) = audio_shared.audio_buf.lock() {
                                            for bytes in chunk[..usable].chunks_exact(4) {
                                                buf.push_back(f32::from_le_bytes([
                                                    bytes[0], bytes[1], bytes[2], bytes[3],
                                                ]));
                                            }
                                        }
                                        audio_shared.has_audio.store(true, Ordering::Relaxed);
                                    }
                                }
                                Err(_) => break,
                            }
                        }
                    });
                }
            }

            // 2. Spawn video decoder (RGBA rawvideo pipe).
            let mut video_cmd = build_video_cmd(&input, start_secs, w, h, fps);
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
            let Some(mut video_stdout) = video_child.stdout.take() else {
                shared.buffering.store(false, Ordering::Relaxed);
                shared.set_error("ffmpeg produced no video output.".to_string());
                return;
            };
            if let Ok(mut list) = shared.children.lock() {
                list.push(video_child);
            }

            let frame_bytes = (w as usize) * (h as usize) * 4;
            let mut buf = vec![0u8; frame_bytes];
            let mut frame_index: u64 = 0;
            let mut wall_start = Instant::now();
            let mut wall_paused_at: Option<Instant> = None;

            loop {
                if shared.stopped.load(Ordering::SeqCst) || shared.gen.load(Ordering::SeqCst) != gen {
                    return;
                }
                if !read_exact_or_eof(&mut video_stdout, &mut buf) {
                    break;
                }

                if frame_index == 0 {
                    shared.buffering.store(false, Ordering::Relaxed);
                    wall_start = Instant::now();
                }

                let pts = start_secs + (frame_index as f64) / fps;
                frame_index += 1;

                // Synchronize against audio master clock (or fallback wall clock).
                loop {
                    if shared.stopped.load(Ordering::SeqCst) || shared.gen.load(Ordering::SeqCst) != gen {
                        return;
                    }
                    if shared.paused.load(Ordering::Relaxed) {
                        if wall_paused_at.is_none() {
                            wall_paused_at = Some(Instant::now());
                        }
                        std::thread::sleep(Duration::from_millis(16));
                        continue;
                    } else if let Some(paused_at) = wall_paused_at.take() {
                        wall_start += paused_at.elapsed();
                    }

                    let clock = if shared.has_audio.load(Ordering::Relaxed) {
                        shared.current_seconds()
                    } else {
                        let pos = start_secs + wall_start.elapsed().as_secs_f64();
                        shared.wall_pos_ms.store((pos * 1000.0) as u64, Ordering::Relaxed);
                        pos
                    };

                    let ahead = pts - clock;
                    if ahead > 0.006 {
                        std::thread::sleep(Duration::from_secs_f64(ahead.min(0.03)));
                        continue;
                    }
                    // Drop frame if we fell noticeably behind audio.
                    if ahead < -0.14 && frame_index > 2 {
                        break;
                    }

                    shared.pixels.set(w, h, buf.clone());
                    if let Some(h) = &handle {
                        h.update(|_, _| {});
                    }
                    break;
                }
            }

            if !shared.stopped.load(Ordering::SeqCst) && shared.gen.load(Ordering::SeqCst) == gen {
                shared.buffering.store(false, Ordering::Relaxed);
                if frame_index == 0 {
                    shared.set_error("This stream could not be decoded. Try switching servers or quality.".to_string());
                } else {
                    shared.ended.store(true, Ordering::Relaxed);
                }
                if let Some(h) = &handle {
                    h.update(|_, _| {});
                }
            }
        });
    }
}

impl Drop for VideoPlayer {
    fn drop(&mut self) {
        self.stop();
    }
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
                let Ok(mut buf) = shared.audio_buf.lock() else {
                    data.fill(0.0);
                    return;
                };
                let mut played_frames = 0u64;
                for frame in data.chunks_mut(channels.max(1)) {
                    if let (Some(l), Some(r)) = (buf.pop_front(), buf.pop_front()) {
                        played_frames += 1;
                        if channels == 1 {
                            frame[0] = (l + r) * 0.5 * vol;
                        } else {
                            frame[0] = l * vol;
                            frame[1] = r * vol;
                            for extra in &mut frame[2..] {
                                *extra = 0.0;
                            }
                        }
                    } else {
                        frame.fill(0.0);
                    }
                }
                if played_frames > 0 {
                    shared.audio_frames_played.fetch_add(played_frames, Ordering::Relaxed);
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

fn build_video_cmd(input: &MediaInput, start_secs: f64, w: u32, h: u32, fps: f64) -> Command {
    let mut cmd = Command::new(miruro::ffmpeg_exe());
    miruro::hide_window(&mut cmd);
    cmd.args(["-loglevel", "error"]);
    if start_secs > 0.05 {
        cmd.args(["-ss", &format!("{start_secs:.3}")]);
    }
    match input {
        MediaInput::Stream(src) => {
            miruro::add_http_args(&mut cmd, src, src.hls);
            cmd.args(["-i", &src.url]);
        }
        MediaInput::LocalFile(path) => {
            cmd.arg("-i").arg(path);
        }
    }
    cmd.args([
        "-an",
        "-sn",
        "-dn",
        "-vf",
        &format!("scale={w}:{h}:flags=fast_bilinear"),
        "-r",
        &format!("{fps:.3}"),
        "-pix_fmt",
        "rgba",
        "-f",
        "rawvideo",
        "pipe:1",
    ]);
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    cmd
}

fn build_audio_cmd(input: &MediaInput, start_secs: f64, sample_rate: u32) -> Command {
    let mut cmd = Command::new(miruro::ffmpeg_exe());
    miruro::hide_window(&mut cmd);
    cmd.args(["-loglevel", "error"]);
    if start_secs > 0.05 {
        cmd.args(["-ss", &format!("{start_secs:.3}")]);
    }
    match input {
        MediaInput::Stream(src) => {
            miruro::add_http_args(&mut cmd, src, src.hls);
            let url = src.audio_url.as_deref().unwrap_or(&src.url);
            cmd.args(["-i", url]);
        }
        MediaInput::LocalFile(path) => {
            cmd.arg("-i").arg(path);
        }
    }
    cmd.args([
        "-vn",
        "-sn",
        "-dn",
        "-ac",
        "2",
        "-ar",
        &sample_rate.to_string(),
        "-f",
        "f32le",
        "pipe:1",
    ]);
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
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
        assert_eq!(fit_dimensions(640, 360, 1280, 720), (640, 360));
        assert_eq!(fit_dimensions(1920, 800, 1280, 720), (1280, 532));
    }

    #[test]
    fn formats_timestamps() {
        assert_eq!(format_time(0.0), "0:00");
        assert_eq!(format_time(65.4), "1:05");
        assert_eq!(format_time(3661.0), "1:01:01");
    }
}
