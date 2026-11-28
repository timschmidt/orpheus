//! Synthetic radio programmes: music-like signals, gaps, crossfades, talk,
//! and the RDS item a station would send with them (RT+ toggles that lag
//! the music, names that arrive later still).

#![allow(dead_code)]

pub mod card;

use orpheus_tape::deck::Config;
use orpheus_tape::live::Live;
use orpheus_tape::split::{Piece, Rds, Source};

/// What happens on air at a frame.
#[derive(Clone, Debug)]
pub enum Ev {
    Rds { generation: u8, running: bool, source: Source, title: String, artist: String },
    Ps(String),
    Station(u32),
    Pause(bool),
}

/// Where a song really is.
#[derive(Clone, Debug, PartialEq)]
pub struct Truth {
    pub title: String,
    pub start: u64,
    pub end: u64,
}

pub struct Prog {
    pub rate: u32,
    /// Interleaved stereo.
    pub pcm: Vec<i16>,
    pub events: Vec<(u64, Ev)>,
    pub truth: Vec<Truth>,
    rng: u64,
    pub generation: u8,
}

fn amp_of(db: f64) -> f64 {
    32_768.0 * 10f64.powf(db / 20.0)
}

impl Prog {
    pub fn new(rate: u32) -> Prog {
        Prog { rate, pcm: Vec::new(), events: Vec::new(), truth: Vec::new(), rng: 0x1234_5678, generation: 0 }
    }

    pub fn frames(&self) -> u64 {
        self.pcm.len() as u64 / 2
    }

    pub fn ms_frames(&self, ms: u64) -> u64 {
        ms * u64::from(self.rate) / 1000
    }

    fn noise(&mut self) -> f64 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        (self.rng >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0
    }

    /// The sample of a music-like signal at frame `i` of a piece (`seed`
    /// picks its notes), RMS about `db` dBFS.
    fn music_at(&mut self, i: u64, db: f64, seed: u32) -> f64 {
        let t = i as f64 / f64::from(self.rate);
        let f = [110.0, 220.0, 330.0, 440.0, 550.0];
        let a = f[(seed % 5) as usize] * (1.0 + 0.01 * f64::from(seed % 7));
        let beat = 0.75 + 0.25 * (2.0 * std::f64::consts::PI * 2.0 * t).sin();
        let s = (2.0 * std::f64::consts::PI * a * t).sin() * 0.6
            + (2.0 * std::f64::consts::PI * a * 1.5 * t).sin() * 0.3
            + self.noise() * 0.25;
        // RMS of the mix ≈ 0.5.
        s * beat * amp_of(db) * 1.6
    }

    fn push(&mut self, l: f64, r: f64) {
        self.pcm.push(l.clamp(-32_768.0, 32_767.0) as i16);
        self.pcm.push(r.clamp(-32_768.0, 32_767.0) as i16);
    }

    /// Music for `ms`.
    pub fn music(&mut self, ms: u64, db: f64, seed: u32) {
        for i in 0..self.ms_frames(ms) {
            let v = self.music_at(i, db, seed);
            self.push(v, v * 0.9);
        }
    }

    /// A song fading out over its last `fade_ms`.
    pub fn music_fade_out(&mut self, ms: u64, fade_ms: u64, db: f64, seed: u32) {
        let n = self.ms_frames(ms);
        let fade = self.ms_frames(fade_ms);
        for i in 0..n {
            let g = if n - i < fade { (n - i) as f64 / fade as f64 } else { 1.0 };
            let v = self.music_at(i, db, seed) * g;
            self.push(v, v * 0.9);
        }
    }

    /// Two songs crossfading over `ms` (`a` fades out, `b` fades in).
    pub fn crossfade(&mut self, ms: u64, db: f64, a: u32, b: u32) {
        let n = self.ms_frames(ms);
        for i in 0..n {
            let g = i as f64 / n as f64;
            let v = self.music_at(i + 1000, db, a) * (1.0 - g) + self.music_at(i, db, b) * g;
            self.push(v, v * 0.9);
        }
    }

    /// Silence (`None`: digital) or a noise floor at `db`.
    pub fn silence(&mut self, ms: u64, db: Option<f64>) {
        for _ in 0..self.ms_frames(ms) {
            let v = db.map_or(0.0, |d| self.noise() * amp_of(d) * 1.7);
            self.push(v, v);
        }
    }

    /// Speech-like: 250 ms bursts and 120 ms pauses around −24 dBFS.
    pub fn talk(&mut self, ms: u64) {
        let n = self.ms_frames(ms);
        let burst = self.ms_frames(250);
        let pause = self.ms_frames(120);
        for i in 0..n {
            let on = i % (burst + pause) < burst;
            let t = i as f64 / f64::from(self.rate);
            let v = if on {
                ((2.0 * std::f64::consts::PI * 180.0 * t).sin() * 0.7 + self.noise() * 0.3)
                    * amp_of(-24.0)
                    * 1.6
            } else {
                self.noise() * amp_of(-62.0)
            };
            self.push(v, v);
        }
    }

    /// Talk over music (a DJ over the fade): no gap.
    pub fn talk_over(&mut self, ms: u64, seed: u32) {
        let n = self.ms_frames(ms);
        for i in 0..n {
            let t = i as f64 / f64::from(self.rate);
            let g = 1.0 - i as f64 / n as f64;
            let v = self.music_at(i, -20.0, seed) * g * 0.8
                + (2.0 * std::f64::consts::PI * 180.0 * t).sin() * amp_of(-26.0) * 1.4;
            self.push(v, v);
        }
    }

    pub fn ev(&mut self, frame: u64, e: Ev) {
        self.events.push((frame, e));
    }

    /// An RT+ item starting at frame `at` (the toggle), names after
    /// `names_ms`.
    pub fn rtplus(&mut self, at: u64, running: bool, title: &str, artist: &str, names_ms: u64) {
        self.generation = self.generation.wrapping_add(1);
        let g = self.generation;
        self.ev(
            at,
            Ev::Rds {
                generation: g,
                running,
                source: Source::RtPlus,
                title: String::new(),
                artist: String::new(),
            },
        );
        if !title.is_empty() || !artist.is_empty() {
            let n = at + self.ms_frames(names_ms);
            self.ev(
                n,
                Ev::Rds {
                    generation: g,
                    running,
                    source: Source::RtPlus,
                    title: title.into(),
                    artist: artist.into(),
                },
            );
        }
    }

    /// A pattern item (names at once) with generation `g`.
    pub fn pattern(&mut self, at: u64, g: u8, title: &str, artist: &str) {
        self.ev(
            at,
            Ev::Rds {
                generation: g,
                running: true,
                source: Source::Pattern,
                title: title.into(),
                artist: artist.into(),
            },
        );
    }

    /// A song of `ms` (it fades out over its last 2 s), the RT+ toggle
    /// `lag_ms` after its start, then `gap_ms` of silence.
    pub fn song(&mut self, title: &str, artist: &str, ms: u64, lag_ms: u64, gap_ms: u64, seed: u32) {
        let start = self.frames();
        let lag = self.ms_frames(lag_ms);
        self.rtplus(start + lag, true, title, artist, 8_000);
        self.music_fade_out(ms, 2_000, -18.0, seed);
        let end = self.frames();
        self.truth.push(Truth { title: title.into(), start, end });
        self.silence(gap_ms, Some(-75.0));
    }

    /// Feed the programme to a deck's live side with `cfg`; the pieces.
    pub fn run(&self, cfg: Config, ring_min: u32) -> Vec<Piece> {
        let ring = Live::ring_frames_for(&cfg, ring_min);
        let mut live = Live::new(cfg, 64 * 1024, ring, 101_900);
        live.station_info("TEST FM", 10);
        let mut out = Vec::new();
        let mut ev = self.events.clone();
        ev.sort_by_key(|(f, _)| *f);
        let mut next_ev = 0;
        let block = 512usize;
        let mut buf = vec![0i16; block * 2];
        let frames = self.frames();
        let mut f = 0u64;
        while f < frames {
            while next_ev < ev.len() && ev[next_ev].0 <= f {
                match &ev[next_ev].1 {
                    Ev::Rds { generation, running, source, title, artist } => live.rds(&Rds {
                        generation: *generation,
                        running: *running,
                        source: *source,
                        title,
                        artist,
                    }),
                    Ev::Ps(ps) => live.station_info(ps, 10),
                    Ev::Station(k) => live.station(*k),
                    Ev::Pause(p) => live.pause(*p),
                }
                next_ev += 1;
            }
            let n = (frames - f).min(block as u64) as usize;
            buf[..n * 2].copy_from_slice(&self.pcm[f as usize * 2..(f as usize + n) * 2]);
            live.capture(&mut buf[..n * 2], &mut |_, _| {});
            while live.next_write().is_some() {
                live.written(true);
            }
            while let Some(p) = live.pop() {
                out.push(p);
            }
            f += n as u64;
        }
        live.stop();
        while let Some(p) = live.pop() {
            out.push(p);
        }
        out
    }
}

/// The tape's settings for a test (`rate`, everything else default).
pub fn cfg(rate: u32) -> Config {
    Config { rate, ..Config::default() }
}

pub fn ms(rate: u32, frames: u64) -> i64 {
    (frames * 1000 / u64::from(rate)) as i64
}
