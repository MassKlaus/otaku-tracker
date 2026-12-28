//! Sound: local songs decoded, made equally loud, shaped by their playlist, blended into one
//! another and sent to the sound card. All of it happens on a thread of its own, a fifth of a
//! second ahead, so a heavy page never makes the music stutter.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use serde::{Deserialize, Serialize};
use symphonia::core::codecs::audio::AudioDecoder;
use symphonia::core::codecs::registry::CodecRegistry;
use symphonia::core::errors::Error;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatReader, SeekMode, SeekTo, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::StandardTag;
use symphonia::core::units::Time;
use symphonia_adapter_libopus::OpusDecoder;

/// What the decoders can read, by the ends of file names.
pub const EXTENSIONS: [&str; 14] =
    ["mp3", "opus", "flac", "m4a", "ogg", "oga", "wav", "aac", "aif", "aiff", "mp4", "mka", "webm", "m4b"];

/// How loud every song is made, in LUFS. Low enough that nearly all songs only have to be turned
/// down, which costs them nothing.
const LEVEL: f32 = -18.0;
/// How far ahead of the sound card the mixing is, in seconds.
const AHEAD: f32 = 0.2;
const BLOCK: usize = 256;

/// The left and the right of one moment.
type Frame = [f32; 2];

fn gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// How a playlist sounds, in decibels.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Sound {
    pub volume: f32,
    pub bass: f32,
    pub middle: f32,
    pub treble: f32,
    /// Makes every song equally loud.
    pub level: bool,
}

impl Default for Sound {
    fn default() -> Self {
        Sound { volume: 0.0, bass: 0.0, middle: 0.0, treble: 0.0, level: true }
    }
}

/// How loud a song was measured to be.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Loudness {
    /// Over the whole song, the way broadcasters measure it, in LUFS.
    pub lufs: f32,
    /// Its loudest sample, where 1 is as loud as a file can be.
    pub peak: f32,
}

impl Loudness {
    /// What to multiply the song by. A quiet one is only raised as far as its peaks allow, so
    /// this alone never distorts.
    fn correction(&self) -> f32 {
        gain((LEVEL - self.lufs).clamp(-24.0, 12.0)).min(0.97 / self.peak.max(0.01)).max(gain(-24.0))
    }
}

/// Every decoder there is: the ones that come with symphonia, and Opus.
fn codecs() -> &'static CodecRegistry {
    static ALL: OnceLock<CodecRegistry> = OnceLock::new();
    ALL.get_or_init(|| {
        let mut all = CodecRegistry::new();
        symphonia::default::register_enabled_codecs(&mut all);
        all.register_audio_decoder::<OpusDecoder>();
        all
    })
}

// --- reading a song ------------------------------------------------------------------------------

struct Song {
    reader: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track: u32,
    rate: u32,
    seconds: Option<f64>,
    samples: Vec<f32>,
    ready: Vec<Frame>,
}

impl Song {
    fn open(path: &Path) -> Result<Song, String> {
        let file = std::fs::File::open(path).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => "The file is gone".to_string(),
            _ => e.to_string(),
        })?;
        let stream = MediaSourceStream::new(Box::new(file), Default::default());
        let mut hint = Hint::new();
        if let Some(end) = path.extension().and_then(|e| e.to_str()) {
            hint.with_extension(end);
        }
        let reader = symphonia::default::get_probe()
            .probe(&hint, stream, Default::default(), Default::default())
            .map_err(|_| "This kind of file can't be played".to_string())?;
        let track = reader.default_track(TrackType::Audio).ok_or("There is no sound in it")?;
        let params = track.codec_params.as_ref().and_then(|p| p.audio()).ok_or("There is no sound in it")?;
        let decoder = codecs()
            .make_audio_decoder(params, &Default::default())
            .map_err(|_| "Its sound is in a format that can't be played".to_string())?;
        let by_frames = track.num_frames.zip(params.sample_rate).map(|(n, rate)| n as f64 / f64::from(rate));
        let by_time = || Some(track.time_base?.calc_duration(track.duration?)?.as_secs_f64());
        let seconds = by_frames.or_else(by_time).filter(|s| *s > 0.0);
        let id = track.id;
        let mut song =
            Song { decoder, track: id, rate: 0, seconds, samples: Vec::new(), ready: Vec::new(), reader };
        // What the file says of its rate can be wrong; what comes out of it can't.
        while song.ready.is_empty() {
            if !song.more() {
                return Err("There is no sound in it".into());
            }
        }
        Ok(song)
    }

    /// Decodes a little further into `ready`; false at the end.
    fn more(&mut self) -> bool {
        loop {
            let packet = match self.reader.next_packet() {
                Ok(Some(packet)) => packet,
                Ok(None) | Err(_) => return false,
            };
            if packet.track_id != self.track {
                continue;
            }
            match self.decoder.decode(&packet) {
                Ok(sound) => {
                    let channels = sound.spec().channels().count().max(1);
                    self.rate = sound.spec().rate().max(1);
                    self.samples.clear();
                    sound.copy_to_vec_interleaved(&mut self.samples);
                    self.ready.extend(self.samples.chunks_exact(channels).map(to_stereo));
                    return true;
                }
                // A damaged spot is skipped, not the end of the song.
                Err(Error::DecodeError(_) | Error::IoError(_)) => {}
                Err(_) => return false,
            }
        }
    }

    /// Moves to a moment, and says which one it is.
    fn seek(&mut self, seconds: f64) -> f64 {
        let Some(time) = Time::try_from_secs_f64(seconds.max(0.0)) else { return 0.0 };
        let to = SeekTo::Time { time, track_id: Some(self.track) };
        let Ok(there) = self.reader.seek(SeekMode::Accurate, to) else { return 0.0 };
        self.decoder.reset();
        self.ready.clear();
        let base = self.reader.tracks().iter().find(|t| t.id == self.track).and_then(|t| t.time_base);
        base.and_then(|b| b.calc_time(there.actual_ts)).map_or(seconds, |t| t.as_secs_f64())
    }
}

fn to_stereo(sample: &[f32]) -> Frame {
    match *sample {
        [one] => [one, one],
        [left, right] => [left, right],
        [left, right, middle] => [(left + 0.7 * middle) / 1.7, (right + 0.7 * middle) / 1.7],
        // The fourth of six is the bass speaker, which a downmix leaves out.
        [left, right, middle, _, l, r, ..] => {
            [(left + 0.7 * middle + 0.7 * l) / 2.4, (right + 0.7 * middle + 0.7 * r) / 2.4]
        }
        [left, right, l, r, ..] => [(left + 0.7 * l) / 1.7, (right + 0.7 * r) / 1.7],
        [] => [0.0, 0.0],
    }
}

/// What a file says about its song, and how loud it is.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SongInfo {
    pub title: String,
    pub artist: String,
    pub seconds: f64,
    pub loudness: Option<Loudness>,
    /// Why it can't be played, if it can't.
    pub trouble: String,
}

/// Reads a song from start to end.
pub fn inspect(path: &Path) -> SongInfo {
    let mut info = SongInfo { title: name_of(path), ..Default::default() };
    let mut song = match Song::open(path) {
        Ok(song) => song,
        Err(trouble) => return SongInfo { trouble, ..info },
    };
    if let Some(tags) = song.reader.metadata().skip_to_latest() {
        let per_track = tags.per_track.iter().flat_map(|t| &t.metadata.tags);
        for tag in tags.media.tags.iter().chain(per_track) {
            match &tag.std {
                Some(StandardTag::TrackTitle(title)) if !title.trim().is_empty() => {
                    info.title = title.trim().to_string();
                }
                Some(StandardTag::Artist(artist)) => info.artist = artist.trim().to_string(),
                _ => {}
            }
        }
    }
    let mut meter = Meter::new(song.rate);
    let mut frames = 0;
    loop {
        frames += song.ready.len();
        song.ready.drain(..).for_each(|frame| meter.add(frame));
        if !song.more() {
            break;
        }
    }
    info.seconds = frames as f64 / f64::from(song.rate);
    info.loudness = meter.loudness();
    info
}

/// A song's name when nothing better is known: its file's.
pub fn name_of(path: &Path) -> String {
    path.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

// --- filters -------------------------------------------------------------------------------------

#[derive(Clone, Copy, Default)]
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    past: [[f64; 2]; 2],
}

impl Biquad {
    fn new(b: [f64; 3], a: [f64; 3]) -> Self {
        Biquad { b: b.map(|b| b / a[0]), a: [a[1] / a[0], a[2] / a[0]], past: [[0.0; 2]; 2] }
    }

    fn run(&mut self, side: usize, x: f64) -> f64 {
        let past = &mut self.past[side];
        let y = self.b[0] * x + past[0];
        past[0] = self.b[1] * x - self.a[0] * y + past[1];
        past[1] = self.b[2] * x - self.a[1] * y;
        y
    }
}

/// Bass, middle and treble, after the Audio EQ Cookbook.
struct Tone {
    rate: u32,
    sound: Sound,
    bands: [Option<Biquad>; 3],
}

impl Tone {
    fn new(rate: u32, sound: Sound) -> Self {
        let mut tone = Tone { rate, sound, bands: [None; 3] };
        tone.set(sound);
        tone
    }

    fn set(&mut self, sound: Sound) {
        self.sound = sound;
        let all = [(sound.bass, 110.0, -1.0), (sound.middle, 1200.0, 0.0), (sound.treble, 7000.0, 1.0)];
        for (band, (db, hertz, side)) in self.bands.iter_mut().zip(all) {
            let fresh = (db.abs() > 0.05).then(|| Self::band(self.rate, f64::from(db), hertz, side));
            // What the filter was in the middle of goes on, so that moving a slider doesn't click.
            *band = match (fresh, *band) {
                (Some(fresh), Some(old)) => Some(Biquad { past: old.past, ..fresh }),
                (fresh, _) => fresh,
            };
        }
    }

    /// A shelf below (-1) or above (1) a pitch, or a bell around it (0).
    fn band(rate: u32, db: f64, hertz: f64, side: f64) -> Biquad {
        let a = 10f64.powf(db / 40.0);
        let w = std::f64::consts::TAU * (hertz / f64::from(rate)).min(0.45);
        let (sin, cos) = w.sin_cos();
        if side == 0.0 {
            let alpha = sin / (2.0 * 0.7);
            return Biquad::new(
                [1.0 + alpha * a, -2.0 * cos, 1.0 - alpha * a],
                [1.0 + alpha / a, -2.0 * cos, 1.0 - alpha / a],
            );
        }
        let edge = 2.0 * a.sqrt() * sin / 2.0 * std::f64::consts::SQRT_2;
        let (up, down, turn) = (a + 1.0, a - 1.0, side * cos);
        Biquad::new(
            [a * (up + down * turn + edge), -2.0 * side * a * (down + up * turn), a * (up + down * turn - edge)],
            [up - down * turn + edge, 2.0 * side * (down - up * turn), up - down * turn - edge],
        )
    }

    fn run(&mut self, frame: Frame) -> Frame {
        let mut out = frame;
        for band in self.bands.iter_mut().flatten() {
            for (side, x) in out.iter_mut().enumerate() {
                *x = band.run(side, f64::from(*x)) as f32;
            }
        }
        out
    }
}

/// Loudness after ITU-R BS.1770: weighted as ears do, and without the silent parts.
struct Meter {
    weights: [Biquad; 2],
    step: usize,
    count: usize,
    power: f64,
    tenths: Vec<f64>,
    peak: f32,
}

impl Meter {
    fn new(rate: u32) -> Self {
        let turn = |hertz: f64| (std::f64::consts::PI * hertz / f64::from(rate)).tan();
        let (k, q) = (turn(1_681.974_450_955_533), 0.707_175_236_955_419_6);
        let high = 10f64.powf(3.999_843_853_973_347 / 20.0);
        let mid = high.powf(0.499_666_774_154_541_6);
        let head = Biquad::new(
            [high + mid * k / q + k * k, 2.0 * (k * k - high), high - mid * k / q + k * k],
            [1.0 + k / q + k * k, 2.0 * (k * k - 1.0), 1.0 - k / q + k * k],
        );
        let (k, q) = (turn(38.135_470_876_024_44), 0.500_327_037_323_877_3);
        let a = [1.0 + k / q + k * k, 2.0 * (k * k - 1.0), 1.0 - k / q + k * k];
        let low = Biquad::new([a[0], -2.0 * a[0], a[0]], a);
        let step = (rate as usize / 10).max(1);
        Meter { weights: [head, low], step, count: 0, power: 0.0, tenths: Vec::new(), peak: 0.0 }
    }

    fn add(&mut self, frame: Frame) {
        for (side, x) in frame.into_iter().enumerate() {
            self.peak = self.peak.max(x.abs());
            let weighted = self.weights.iter_mut().fold(f64::from(x), |x, w| w.run(side, x));
            self.power += weighted * weighted;
        }
        self.count += 1;
        if self.count == self.step {
            self.tenths.push(self.power / self.step as f64);
            (self.count, self.power) = (0, 0.0);
        }
    }

    /// None for silence, and for what is shorter than a moment.
    fn loudness(&self) -> Option<Loudness> {
        let lufs = |power: f64| -0.691 + 10.0 * power.log10();
        let blocks: Vec<f64> = self.tenths.windows(4).map(|w| w.iter().sum::<f64>() / 4.0).collect();
        let above = |floor: f64| {
            let loud: Vec<f64> = blocks.iter().copied().filter(|p| lufs(*p) > floor).collect();
            (!loud.is_empty()).then(|| loud.iter().sum::<f64>() / loud.len() as f64)
        };
        let power = above(lufs(above(-70.0)?) - 10.0)?;
        Some(Loudness { lufs: lufs(power) as f32, peak: self.peak })
    }
}

/// Changes a sound from one rate to another with a windowed sinc, which keeps what can be heard
/// and lets nothing fold back into it.
struct Resampler {
    from: u32,
    to: u32,
    up: usize,
    step: usize,
    taps: usize,
    table: Vec<f32>,
    past: Vec<Frame>,
    phase: usize,
}

impl Resampler {
    fn new(from: u32, to: u32) -> Self {
        let shared = {
            let (mut a, mut b) = (from, to);
            while b > 0 {
                (a, b) = (b, a % b);
            }
            a.max(1)
        };
        let (up, step) = ((to / shared) as usize, (from / shared) as usize);
        let squeeze = (f64::from(to) / f64::from(from)).min(1.0);
        let half = (48.0 / squeeze).ceil() as usize;
        let mut table = Vec::new();
        if from != to {
            table.reserve(up * half * 2);
            let bend = 9.0;
            let bessel = |x: f64| (1..40).fold((1.0, 1.0), |(sum, term): (f64, f64), n| {
                let term = term * (x / 2.0 / f64::from(n)).powi(2);
                (sum + term, term)
            }).0;
            for phase in 0..up {
                let at = |tap: usize| tap as f64 - (half as f64 - 1.0) - phase as f64 / up as f64;
                let row = (0..half * 2).map(|tap| {
                    let (t, cut) = (at(tap), 0.94 * squeeze);
                    let x = std::f64::consts::PI * t * cut;
                    let sinc = if x.abs() < 1e-9 { 1.0 } else { x.sin() / x };
                    let edge = (1.0 - (t / half as f64).powi(2)).max(0.0).sqrt();
                    sinc * bessel(bend * edge)
                });
                let row: Vec<f64> = row.collect();
                let sum: f64 = row.iter().sum();
                table.extend(row.iter().map(|x| (x / sum) as f32));
            }
        }
        Resampler { from, to, up, step, taps: half * 2, table, past: vec![[0.0; 2]; half - 1], phase: 0 }
    }

    fn run(&mut self, sound: &[Frame], out: &mut VecDeque<Frame>) {
        if self.from == self.to {
            out.extend(sound);
            return;
        }
        self.past.extend_from_slice(sound);
        let mut at = 0;
        while at + self.taps <= self.past.len() {
            let row = &self.table[self.phase * self.taps..][..self.taps];
            let mut sum = [0.0; 2];
            for (x, weight) in self.past[at..at + self.taps].iter().zip(row) {
                sum[0] += x[0] * weight;
                sum[1] += x[1] * weight;
            }
            out.push_back(sum);
            self.phase += self.step;
            at += self.phase / self.up;
            self.phase %= self.up;
        }
        self.past.drain(..at.min(self.past.len()));
    }

    fn finish(&mut self, out: &mut VecDeque<Frame>) {
        self.run(&vec![[0.0; 2]; self.taps / 2], out);
    }
}

/// Turns down just what would be too loud, starting a little before it comes.
struct Limiter {
    waiting: VecDeque<Frame>,
    length: usize,
    target: f32,
    hold: usize,
    now: f32,
    attack: f32,
    release: f32,
}

impl Limiter {
    const CEILING: f32 = 0.97;

    fn new(rate: u32) -> Self {
        let length = (rate / 200).max(8) as usize;
        Limiter {
            waiting: VecDeque::from(vec![[0.0; 2]; length]),
            length,
            target: 1.0,
            hold: 0,
            now: 1.0,
            attack: 1.0 - (-6.0 / length as f32).exp(),
            release: 1.0 - (-1.0 / (0.2 * rate as f32)).exp(),
        }
    }

    fn run(&mut self, frame: Frame) -> Frame {
        let peak = frame[0].abs().max(frame[1].abs());
        let wanted = if peak > Self::CEILING { Self::CEILING / peak } else { 1.0 };
        if wanted <= self.target {
            (self.target, self.hold) = (wanted, self.length);
        } else if self.hold > 0 {
            self.hold -= 1;
        } else {
            self.target = wanted;
        }
        let speed = if self.target < self.now { self.attack } else { self.release };
        self.now += (self.target - self.now) * speed;
        self.waiting.push_back(frame);
        self.waiting.pop_front().unwrap_or_default().map(|x| (x * self.now).clamp(-1.0, 1.0))
    }
}

// --- mixing --------------------------------------------------------------------------------------

/// A song to play, and how.
#[derive(Clone, Debug, PartialEq)]
pub struct Cue {
    /// Tells apart two times the same song is played.
    pub id: u64,
    pub path: String,
    pub sound: Sound,
    pub loudness: Option<Loudness>,
    /// Where to begin, in seconds.
    pub from: f64,
}

/// A song that is being heard, or about to be.
struct Voice {
    id: u64,
    song: Song,
    resampler: Resampler,
    tone: Tone,
    loudness: Option<Loudness>,
    ready: VecDeque<Frame>,
    /// Seconds into the song.
    at: f64,
    over: bool,
    /// How far it has come in, or gone out, 0 to 1.
    fade: f32,
    fade_step: f32,
    leaving: bool,
    volume: f32,
}

impl Voice {
    fn open(cue: &Cue, rate: u32) -> Result<Voice, String> {
        let mut song = Song::open(Path::new(&cue.path))?;
        let at = if cue.from > 0.5 { song.seek(cue.from) } else { 0.0 };
        let mut voice = Voice {
            id: cue.id,
            resampler: Resampler::new(song.rate, rate),
            tone: Tone::new(rate, cue.sound),
            loudness: cue.loudness,
            ready: VecDeque::new(),
            song,
            at,
            over: false,
            fade: 1.0,
            fade_step: 0.0,
            leaving: false,
            volume: 0.0,
        };
        voice.volume = voice.wanted_volume();
        Ok(voice)
    }

    fn wanted_volume(&self) -> f32 {
        let sound = &self.tone.sound;
        // One that wasn't measured yet is most likely a loud one.
        let level = self.loudness.map_or(gain(-6.0), |l| l.correction());
        gain(sound.volume) * if sound.level { level } else { 1.0 }
    }

    /// Seconds until its end, when its length is known.
    fn left(&self) -> Option<f64> {
        self.song.seconds.map(|all| (all - self.at).max(0.0))
    }

    fn fade_in(&mut self, seconds: f32, rate: u32) {
        self.leaving = false;
        self.fade = if seconds > 0.0 { 0.0 } else { 1.0 };
        self.fade_step = 1.0 / (seconds * rate as f32).max(1.0);
    }

    fn fade_out(&mut self, seconds: f32, rate: u32) {
        if !self.leaving {
            // Goes on from how loud it is, if it was still coming in.
            self.leaving = true;
            self.fade = 1.0 - self.fade;
        }
        self.fade_step = 1.0 / (seconds * rate as f32).max(1.0);
    }

    /// Adds its sound to what is there. Says how much there was of it.
    fn add(&mut self, out: &mut [Frame]) -> usize {
        while self.ready.len() < out.len() && !self.over {
            if self.song.ready.is_empty() && !self.song.more() {
                self.over = true;
                self.resampler.finish(&mut self.ready);
                break;
            }
            if self.song.rate != self.resampler.from {
                self.resampler = Resampler::new(self.song.rate, self.resampler.to);
            }
            self.resampler.run(&self.song.ready, &mut self.ready);
            self.song.ready.clear();
        }
        let count = out.len().min(self.ready.len());
        let wanted = self.wanted_volume();
        for (sum, frame) in out.iter_mut().zip(self.ready.drain(..count)) {
            let frame = self.tone.run(frame);
            self.fade = (self.fade + self.fade_step).min(1.0);
            // Both halves of a blend together stay as loud as either song alone.
            let turn = self.fade * std::f32::consts::FRAC_PI_2;
            let fade = if self.leaving { turn.cos() } else { turn.sin() };
            self.volume += (wanted - self.volume) * 0.001;
            sum[0] += frame[0] * fade * self.volume;
            sum[1] += frame[1] * fade * self.volume;
        }
        self.at += count as f64 / f64::from(self.resampler.to);
        count
    }

    fn is_gone(&self) -> bool {
        (self.leaving && self.fade >= 1.0) || (self.over && self.ready.is_empty())
    }
}

struct Mixer {
    rate: u32,
    now: Option<Voice>,
    next: Option<Voice>,
    leaving: Vec<Voice>,
    /// How long two songs of a playlist overlap, in seconds.
    blend: f32,
    volume: f32,
    wanted_volume: f32,
    playing: bool,
    /// Follows `playing` without a click, 0 to 1.
    gate: f32,
    limiter: Limiter,
}

impl Mixer {
    fn new(rate: u32) -> Self {
        Mixer {
            rate,
            now: None,
            next: None,
            leaving: Vec::new(),
            blend: 0.0,
            volume: 1.0,
            wanted_volume: 1.0,
            playing: false,
            gate: 0.0,
            limiter: Limiter::new(rate),
        }
    }

    fn set_rate(&mut self, rate: u32) {
        if rate == self.rate {
            return;
        }
        self.rate = rate;
        self.limiter = Limiter::new(rate);
        self.leaving.clear();
        for voice in self.now.iter_mut().chain(&mut self.next) {
            voice.resampler = Resampler::new(voice.song.rate, rate);
            voice.tone = Tone::new(rate, voice.tone.sound);
            voice.ready.clear();
        }
    }

    fn is_silent(&self) -> bool {
        self.gate <= 0.0 && !self.playing || self.now.is_none() && self.leaving.is_empty()
    }

    /// Goes over to a song right away, over some seconds.
    fn switch_to(&mut self, mut voice: Voice, seconds: f32) {
        if self.gate <= 0.0 {
            // Nothing is heard, so there is nothing to blend with.
            self.leaving.clear();
            self.now = None;
        }
        if let Some(mut old) = self.now.take() {
            old.fade_out(seconds, self.rate);
            self.leaving.push(old);
        }
        voice.fade_in(seconds, self.rate);
        self.now = Some(voice);
    }

    /// How long the blend out of this song is: short ones aren't all blend.
    fn overlap(&self, voice: &Voice) -> f64 {
        f64::from(self.blend).min(voice.song.seconds.unwrap_or(0.0) / 3.0)
    }

    fn mix(&mut self, out: &mut [Frame]) {
        out.fill([0.0; 2]);
        let due = self.now.as_ref().is_some_and(|v| {
            self.blend > 0.0 && v.left().is_some_and(|left| left <= self.overlap(v))
        });
        if due {
            if let Some(next) = self.next.take() {
                let seconds = self.now.as_ref().map_or(0.0, |v| self.overlap(v)) as f32;
                self.switch_to(next, seconds);
            }
        }
        let mut from = 0;
        while let Some(voice) = &mut self.now {
            from += voice.add(&mut out[from..]);
            if !voice.is_gone() {
                break;
            }
            // Without a blend the next song begins in the very moment this one ends.
            self.now = self.next.take();
            if from == out.len() {
                break;
            }
        }
        for voice in &mut self.leaving {
            voice.add(out);
        }
        self.leaving.retain(|v| !v.is_gone());
        let step = 1.0 / (0.3 * self.rate as f32);
        for frame in out {
            self.gate = (self.gate + if self.playing { step } else { -step }).clamp(0.0, 1.0);
            self.volume += (self.wanted_volume - self.volume) * 0.001;
            // Ears hear loudness by its order of magnitude, so a slider needs a curve.
            let volume = self.volume * self.volume * self.gate * self.gate;
            *frame = self.limiter.run(frame.map(|x| x * volume));
        }
    }
}

// --- the thread, and the sound card --------------------------------------------------------------

/// What the mixing thread leaves for the sound card to take, without either waiting.
struct Ring {
    slots: Vec<AtomicU64>,
    written: AtomicUsize,
    read: AtomicUsize,
}

impl Ring {
    fn new(size: usize) -> Self {
        let slots = (0..size).map(|_| AtomicU64::new(0)).collect();
        Ring { slots, written: AtomicUsize::new(0), read: AtomicUsize::new(0) }
    }

    fn len(&self) -> usize {
        self.written.load(Ordering::Acquire).wrapping_sub(self.read.load(Ordering::Acquire))
    }

    fn has_room(&self, count: usize) -> bool {
        self.len() + count <= self.slots.len()
    }

    fn push(&self, frame: Frame) {
        let at = self.written.load(Ordering::Relaxed);
        let both = u64::from(frame[0].to_bits()) << 32 | u64::from(frame[1].to_bits());
        self.slots[at % self.slots.len()].store(both, Ordering::Relaxed);
        self.written.store(at + 1, Ordering::Release);
    }

    fn pop(&self) -> Option<Frame> {
        let at = self.read.load(Ordering::Relaxed);
        if at == self.written.load(Ordering::Acquire) {
            return None;
        }
        let both = self.slots[at % self.slots.len()].load(Ordering::Relaxed);
        self.read.store(at + 1, Ordering::Release);
        Some([f32::from_bits((both >> 32) as u32), f32::from_bits(both as u32)])
    }
}

struct Output {
    stream: cpal::Stream,
    ring: Arc<Ring>,
    broken: Arc<AtomicBool>,
    rate: u32,
    running: bool,
}

impl Output {
    fn open(missed: &Arc<AtomicUsize>) -> Result<Output, String> {
        let device = cpal::default_host().default_output_device().ok_or("No speakers or headphones were found")?;
        let config = device.default_output_config().map_err(|e| e.to_string())?;
        let rate = config.sample_rate();
        let ring = Arc::new(Ring::new((rate as f32 * AHEAD) as usize + BLOCK));
        let broken = Arc::new(AtomicBool::new(false));
        let parts = (Arc::clone(&ring), Arc::clone(&broken), Arc::clone(missed));
        use cpal::SampleFormat as F;
        let stream = match config.sample_format() {
            F::F32 => Self::stream::<f32>(&device, config.into(), parts),
            F::F64 => Self::stream::<f64>(&device, config.into(), parts),
            F::I16 => Self::stream::<i16>(&device, config.into(), parts),
            F::I32 => Self::stream::<i32>(&device, config.into(), parts),
            F::U16 => Self::stream::<u16>(&device, config.into(), parts),
            F::U8 => Self::stream::<u8>(&device, config.into(), parts),
            other => Err(format!("The sound card wants {other}, which isn't supported")),
        }?;
        Ok(Output { stream, ring, broken, rate, running: false })
    }

    fn stream<T: cpal::SizedSample + cpal::FromSample<f32>>(
        device: &cpal::Device,
        config: cpal::StreamConfig,
        (ring, broken, missed): (Arc<Ring>, Arc<AtomicBool>, Arc<AtomicUsize>),
    ) -> Result<cpal::Stream, String> {
        let channels = config.channels.max(1) as usize;
        let fill = move |out: &mut [T], _: &cpal::OutputCallbackInfo| {
            for frame in out.chunks_mut(channels) {
                let [left, right] = ring.pop().unwrap_or_else(|| {
                    missed.fetch_add(1, Ordering::Relaxed);
                    [0.0; 2]
                });
                frame.fill(T::from_sample(0.0));
                if channels == 1 {
                    frame[0] = T::from_sample((left + right) / 2.0);
                } else {
                    frame[0] = T::from_sample(left);
                    frame[1] = T::from_sample(right);
                }
            }
        };
        let failed = move |e: cpal::Error| {
            // Headphones came or went. A late buffer, on the other hand, is over already.
            if !matches!(e.kind(), cpal::ErrorKind::Xrun | cpal::ErrorKind::RealtimeDenied) {
                broken.store(true, Ordering::Relaxed);
            }
        };
        device.build_output_stream(config, fill, failed, None).map_err(|e| e.to_string())
    }

    fn run(&mut self, on: bool) {
        if self.running != on {
            let done = if on { self.stream.play() } else { self.stream.pause() };
            if done.is_err() && on {
                self.broken.store(true, Ordering::Relaxed);
            }
            self.running = on;
        }
    }
}

enum Order {
    Play(Cue, f32),
    Next(Cue),
    Going(bool),
    Seek(f64),
    Sound(Sound),
    Blend(f32),
    Volume(f32),
}

/// What the thread has to say.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The song that is playing ends soon.
    WantsNext(u64),
    Started(u64),
    Failed(u64, String),
    /// The sound card can't be used, and why.
    NoSound(String),
    /// Some time went by, and somebody is looking.
    Tick,
}

/// Where the song that is heard is.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Position {
    pub id: u64,
    pub at: f64,
    pub seconds: f64,
}

#[derive(Default)]
struct Shared {
    position: Mutex<Position>,
    looked: AtomicBool,
    /// Moments the sound card wanted and didn't get, for looking into stutters.
    missed: Arc<AtomicUsize>,
}

/// The way to the thread that plays. It only starts with the first song.
pub struct Player {
    tell: Option<Arc<dyn Fn(Event) + Send + Sync>>,
    orders: Option<Sender<Order>>,
    shared: Arc<Shared>,
    volume: f32,
}

impl Player {
    /// One that reports to `tell`. Without it nothing is ever heard, as in tests.
    pub fn new(tell: Option<Arc<dyn Fn(Event) + Send + Sync>>, volume: f32) -> Self {
        Player { tell, orders: None, shared: Arc::default(), volume }
    }

    fn send(&mut self, order: Order) {
        if let Some(orders) = &self.orders {
            let _ = orders.send(order);
        }
    }

    pub fn play(&mut self, cue: Cue, fade: f32) {
        *self.shared.position.lock().unwrap_or_else(|e| e.into_inner()) =
            Position { id: cue.id, at: cue.from, seconds: 0.0 };
        if self.orders.is_none() {
            let Some(tell) = self.tell.clone() else { return };
            let (orders, inbox) = channel();
            let shared = Arc::clone(&self.shared);
            let volume = self.volume;
            let work = move || Worker::new(inbox, shared, tell, volume).run();
            if std::thread::Builder::new().name("music".into()).spawn(work).is_ok() {
                self.orders = Some(orders);
            }
        }
        self.send(Order::Play(cue, fade));
    }

    pub fn follow_with(&mut self, cue: Cue) {
        self.send(Order::Next(cue));
    }

    pub fn go(&mut self, on: bool) {
        self.send(Order::Going(on));
    }

    pub fn seek(&mut self, seconds: f64) {
        self.shared.position.lock().unwrap_or_else(|e| e.into_inner()).at = seconds;
        self.send(Order::Seek(seconds));
    }

    pub fn set_sound(&mut self, sound: Sound) {
        self.send(Order::Sound(sound));
    }

    pub fn set_blend(&mut self, seconds: f32) {
        self.send(Order::Blend(seconds));
    }

    pub fn set_volume(&mut self, volume: f32) {
        self.volume = volume;
        self.send(Order::Volume(volume));
    }

    pub fn missed(&self) -> usize {
        self.shared.missed.load(Ordering::Relaxed)
    }

    /// Where the song is. Asking keeps the ticks coming.
    pub fn position(&self) -> Position {
        self.shared.looked.store(true, Ordering::Relaxed);
        *self.shared.position.lock().unwrap_or_else(|e| e.into_inner())
    }
}

struct Worker {
    inbox: Receiver<Order>,
    shared: Arc<Shared>,
    tell: Arc<dyn Fn(Event) + Send + Sync>,
    mixer: Mixer,
    output: Option<Output>,
    tried: Option<Instant>,
    ticked: Instant,
    asked: u64,
    heard: u64,
}

impl Worker {
    fn new(
        inbox: Receiver<Order>,
        shared: Arc<Shared>,
        tell: Arc<dyn Fn(Event) + Send + Sync>,
        volume: f32,
    ) -> Self {
        let mut mixer = Mixer::new(48_000);
        (mixer.volume, mixer.wanted_volume) = (volume, volume);
        let ticked = Instant::now();
        Worker { inbox, shared, tell, mixer, output: None, tried: None, ticked, asked: 0, heard: 0 }
    }

    fn run(mut self) {
        loop {
            let resting = self.mixer.is_silent() && self.output.as_ref().is_none_or(|o| o.ring.len() == 0);
            let order = if resting {
                if let Some(output) = &mut self.output {
                    output.run(false);
                }
                self.inbox.recv().map_err(|_| RecvTimeoutError::Disconnected)
            } else {
                self.inbox.recv_timeout(Duration::from_millis(10))
            };
            match order {
                Ok(order) => {
                    self.obey(order);
                    while let Ok(order) = self.inbox.try_recv() {
                        self.obey(order);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            if self.connect() {
                self.fill();
            }
            self.report();
        }
    }

    fn obey(&mut self, order: Order) {
        match order {
            Order::Play(cue, fade) => {
                self.connect();
                self.mixer.next = None;
                self.mixer.playing = true;
                match Voice::open(&cue, self.mixer.rate) {
                    Ok(voice) => self.mixer.switch_to(voice, fade),
                    Err(e) => (self.tell)(Event::Failed(cue.id, e)),
                }
            }
            Order::Next(cue) => match Voice::open(&cue, self.mixer.rate) {
                Ok(voice) if self.mixer.now.is_some() => self.mixer.next = Some(voice),
                Ok(voice) => self.mixer.now = Some(voice),
                Err(e) => (self.tell)(Event::Failed(cue.id, e)),
            },
            Order::Going(on) => {
                self.mixer.playing = on;
                // A sound card that failed gets another chance.
                self.tried = None;
            }
            Order::Seek(seconds) => {
                self.mixer.next = None;
                self.asked = 0;
                if let Some(voice) = &mut self.mixer.now {
                    voice.at = voice.song.seek(seconds);
                    voice.over = false;
                    voice.ready.clear();
                    voice.resampler = Resampler::new(voice.song.rate, self.mixer.rate);
                    voice.fade_in(0.05, self.mixer.rate);
                }
            }
            Order::Sound(sound) => {
                for voice in self.mixer.now.iter_mut().chain(&mut self.mixer.next) {
                    voice.tone.set(sound);
                }
            }
            Order::Blend(seconds) => self.mixer.blend = seconds,
            Order::Volume(volume) => self.mixer.wanted_volume = volume,
        }
    }

    /// Makes sure there is a sound card to play on, which can change at any time.
    fn connect(&mut self) -> bool {
        if self.output.as_ref().is_some_and(|o| o.broken.load(Ordering::Relaxed)) {
            self.output = None;
        }
        if self.output.is_some() {
            return true;
        }
        if self.tried.is_some_and(|t| t.elapsed() < Duration::from_secs(1)) {
            return false;
        }
        let first = self.tried.is_none();
        self.tried = Some(Instant::now());
        match Output::open(&self.shared.missed) {
            Ok(output) => {
                self.mixer.set_rate(output.rate);
                self.output = Some(output);
                self.tried = None;
            }
            Err(e) if first => (self.tell)(Event::NoSound(e)),
            Err(_) => {}
        }
        self.output.is_some()
    }

    fn fill(&mut self) {
        let Some(output) = &mut self.output else { return };
        let mut block = [[0.0; 2]; BLOCK];
        while !self.mixer.is_silent() && output.ring.has_room(BLOCK) {
            self.mixer.mix(&mut block);
            block.iter().for_each(|frame| output.ring.push(*frame));
        }
        if output.ring.len() > 0 {
            output.run(true);
        }
    }

    fn report(&mut self) {
        let Some(voice) = &self.mixer.now else {
            // It ended with nothing to follow it.
            if self.heard != 0 && self.asked != self.heard {
                self.asked = self.heard;
                (self.tell)(Event::WantsNext(self.heard));
            }
            return;
        };
        let seconds = voice.song.seconds.unwrap_or(0.0);
        *self.shared.position.lock().unwrap_or_else(|e| e.into_inner()) =
            Position { id: voice.id, at: voice.at, seconds };
        if voice.id != self.heard {
            self.heard = voice.id;
            (self.tell)(Event::Started(voice.id));
        }
        let soon = voice.left().is_some_and(|left| left < f64::from(self.mixer.blend) + 4.0);
        if (soon || voice.over) && self.asked != voice.id && self.mixer.next.is_none() {
            self.asked = voice.id;
            (self.tell)(Event::WantsNext(voice.id));
        }
        if self.ticked.elapsed() > Duration::from_millis(500) && self.shared.looked.swap(false, Ordering::Relaxed) {
            self.ticked = Instant::now();
            (self.tell)(Event::Tick);
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    fn wave(hertz: f64, rate: u32, seconds: f64, loud: f32) -> Vec<Frame> {
        let count = (f64::from(rate) * seconds) as usize;
        let at = |n: usize| (std::f64::consts::TAU * hertz * n as f64 / f64::from(rate)).sin() as f32 * loud;
        (0..count).map(|n| [at(n); 2]).collect()
    }

    /// Writes a song as a WAV file with 16 bits.
    pub fn write_wav(path: &Path, hertz: f64, rate: u32, seconds: f64, loud: f32) {
        let frames = wave(hertz, rate, seconds, loud);
        let size = frames.len() as u32 * 4;
        let mut out = Vec::new();
        out.extend(b"RIFF");
        out.extend((36 + size).to_le_bytes());
        out.extend(b"WAVEfmt ");
        out.extend(16u32.to_le_bytes());
        out.extend(1u16.to_le_bytes());
        out.extend(2u16.to_le_bytes());
        out.extend(rate.to_le_bytes());
        out.extend((rate * 4).to_le_bytes());
        out.extend(4u16.to_le_bytes());
        out.extend(16u16.to_le_bytes());
        out.extend(b"data");
        out.extend(size.to_le_bytes());
        for x in frames.iter().flatten() {
            out.extend(((x * 32767.0) as i16).to_le_bytes());
        }
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, out).unwrap();
    }

    fn song(name: &str, hertz: f64, rate: u32, seconds: f64, loud: f32) -> String {
        let dir = std::env::temp_dir().join(format!("otaku-audio-{}", std::process::id()));
        let path = dir.join(format!("{name}.wav"));
        write_wav(&path, hertz, rate, seconds, loud);
        path.to_string_lossy().into_owned()
    }

    fn cue(id: u64, path: &str) -> Cue {
        let sound = Sound { level: false, ..Default::default() };
        Cue { id, path: path.into(), sound, loudness: None, from: 0.0 }
    }

    fn strength(sound: &[Frame]) -> f32 {
        (sound.iter().map(|f| f[0] * f[0]).sum::<f32>() / sound.len() as f32).sqrt()
    }

    #[test]
    fn another_rate_sounds_the_same() {
        for (from, to) in [(44_100, 48_000), (48_000, 44_100), (96_000, 48_000), (22_050, 48_000)] {
            for hertz in [100.0, 1000.0, 9000.0] {
                let mut out = VecDeque::new();
                let mut resampler = Resampler::new(from, to);
                // In uneven pieces, as decoders give it.
                wave(hertz, from, 0.5, 0.5).chunks(577).for_each(|piece| resampler.run(piece, &mut out));
                resampler.finish(&mut out);
                let ideal = wave(hertz, to, 0.5, 0.5);
                assert!(out.len().abs_diff(ideal.len()) <= 2, "{} for {}", out.len(), ideal.len());
                let inner = 2000..ideal.len() - 2000;
                let worst = inner.map(|n| (out[n][0] - ideal[n][0]).abs()).fold(0.0, f32::max);
                assert!(worst < 0.0002, "{from} to {to} at {hertz} Hz is off by {worst}");
            }
        }
    }

    #[test]
    fn what_a_lower_rate_cannot_hold_does_not_fold_back() {
        let mut out = VecDeque::new();
        Resampler::new(96_000, 44_100).run(&wave(30_000.0, 96_000, 0.5, 1.0), &mut out);
        let out: Vec<Frame> = out.into_iter().skip(2000).collect();
        assert!(strength(&out) < 0.0001, "{}", strength(&out));
    }

    #[test]
    fn loudness_is_what_the_standard_says() {
        for rate in [44_100, 48_000] {
            let mut meter = Meter::new(rate);
            wave(997.0, rate, 4.0, 0.1).into_iter().for_each(|f| meter.add(f));
            let found = meter.loudness().unwrap();
            assert!((found.lufs + 20.0).abs() < 0.05, "{}", found.lufs);
            // Silence doesn't count, but for the moments that are partly silent.
            (0..rate * 4).for_each(|_| meter.add([0.0; 2]));
            let found = meter.loudness().unwrap();
            assert!((found.lufs + 20.0).abs() < 0.2, "{}", found.lufs);
            assert!((found.peak - 0.1).abs() < 0.001);
        }
        assert_eq!(Meter::new(48_000).loudness(), None);
    }

    #[test]
    fn songs_are_made_equally_loud_without_going_over() {
        let loud = Loudness { lufs: -8.0, peak: 1.0 };
        let quiet = Loudness { lufs: -24.0, peak: 0.3 };
        assert!((loud.correction() - gain(-10.0)).abs() < 0.001);
        assert!((quiet.correction() - gain(6.0)).abs() < 0.001);
        let spiky = Loudness { lufs: -30.0, peak: 0.9 };
        assert!(spiky.correction() * spiky.peak <= 0.971);
    }

    #[test]
    fn the_tone_moves_its_own_part_of_the_sound() {
        let heard = |sound: Sound, hertz: f64| {
            let mut tone = Tone::new(48_000, sound);
            let out: Vec<Frame> = wave(hertz, 48_000, 0.5, 0.1).into_iter().map(|f| tone.run(f)).collect();
            20.0 * (strength(&out[8000..]) / (0.1 / 2f32.sqrt())).log10()
        };
        let near = |a: f32, b: f32| assert!((a - b).abs() < 0.8, "{a} is not {b}");
        let bass = Sound { bass: 6.0, ..Default::default() };
        near(heard(bass, 30.0), 6.0);
        near(heard(bass, 3000.0), 0.0);
        let treble = Sound { treble: -9.0, ..Default::default() };
        near(heard(treble, 18_000.0), -9.0);
        near(heard(treble, 300.0), 0.0);
        let middle = Sound { middle: 5.0, ..Default::default() };
        near(heard(middle, 1200.0), 5.0);
        near(heard(middle, 40.0), 0.0);
        near(heard(Sound::default(), 1200.0), 0.0);
    }

    #[test]
    fn too_loud_is_turned_down_and_the_rest_left_alone() {
        let run = |loud: f32| -> Vec<Frame> {
            let mut limiter = Limiter::new(48_000);
            wave(200.0, 48_000, 0.5, loud).into_iter().map(|f| limiter.run(f)).collect()
        };
        let high = run(2.0).iter().map(|f| f[0].abs()).fold(0.0, f32::max);
        assert!(high <= 0.99, "{high}");
        assert_eq!(run(0.5)[240..], wave(200.0, 48_000, 0.5, 0.5)[..24_000 - 240]);
    }

    #[test]
    fn a_file_is_read_and_measured() {
        let path = song("Artist - Some Song", 997.0, 44_100, 2.0, 0.1);
        let info = inspect(Path::new(&path));
        assert_eq!((info.title.as_str(), info.trouble.as_str()), ("Artist - Some Song", ""));
        assert!((info.seconds - 2.0).abs() < 0.01);
        assert!((info.loudness.unwrap().lufs + 20.0).abs() < 0.2);
        assert_eq!(inspect(Path::new("nowhere.mp3")).trouble, "The file is gone");
        let mut there = Song::open(Path::new(&path)).unwrap();
        assert!((there.seek(1.0) - 1.0).abs() < 0.1);
    }

    fn mixer(blend: f32) -> Mixer {
        let mut mixer = Mixer::new(48_000);
        (mixer.playing, mixer.gate, mixer.blend) = (true, 1.0, blend);
        mixer
    }

    fn mix(mixer: &mut Mixer, seconds: f64) -> Vec<Frame> {
        let mut out = vec![[0.0; 2]; (seconds * 48_000.0) as usize];
        out.chunks_mut(BLOCK).for_each(|block| mixer.mix(block));
        out
    }

    #[test]
    fn one_song_follows_another_without_a_gap_or_blended() {
        let (a, b) = (song("a", 480.0, 48_000, 2.0, 0.3), song("b", 480.0, 48_000, 2.0, 0.3));
        for blend in [0.0, 0.5] {
            let mut mixer = mixer(blend);
            let first = Voice::open(&cue(1, &a), 48_000).unwrap();
            mixer.switch_to(first, 0.0);
            mixer.next = Some(Voice::open(&cue(2, &b), 48_000).unwrap());
            let out = mix(&mut mixer, 3.0);
            assert_eq!(mixer.now.as_ref().unwrap().id, 2);
            assert!(mixer.leaving.is_empty() && mixer.next.is_none());
            let quietest = out[4800..].chunks(480).map(strength).fold(1.0, f32::min);
            assert!(quietest > 0.2, "with a blend of {blend} s it falls to {quietest}");
        }
    }

    #[test]
    fn a_pause_fades_and_holds_the_place() {
        let mut mixer = mixer(0.0);
        let path = song("c", 480.0, 48_000, 3.0, 0.3);
        mixer.switch_to(Voice::open(&cue(1, &path), 48_000).unwrap(), 0.0);
        mix(&mut mixer, 0.5);
        mixer.playing = false;
        let out = mix(&mut mixer, 0.4);
        assert!(mixer.is_silent());
        let jump = out.windows(2).map(|w| (w[1][0] - w[0][0]).abs()).fold(0.0, f32::max);
        assert!(jump < 0.03, "no click: {jump}");
        assert_eq!(out.last(), Some(&[0.0; 2]));
    }

    #[test]
    fn the_ring_gives_back_what_it_was_given() {
        let ring = Ring::new(4);
        for round in 0..5 {
            assert!(ring.has_room(4) && !ring.has_room(5));
            (0..4).for_each(|n| ring.push([n as f32, -(round as f32)]));
            assert!(!ring.has_room(1));
            (0..4).for_each(|n| assert_eq!(ring.pop(), Some([n as f32, -(round as f32)])));
            assert_eq!(ring.pop(), None);
        }
    }
}
