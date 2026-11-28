//! The simulator's radio tape (WP UI-5e, 05 §7.3.1): the firmware's own
//! live side and card side (`orpheus_tape::{Live, Card}`) over the
//! simulated card, fed in simulated time by a **scripted station**.
//!
//! The scripted station (`set:tapestation=on`, on 101.90 MHz) plays a
//! programme of songs with talk between them, a jingle and a repeat of the
//! first song, and sends what a station with RadioText Plus sends: the
//! fake tuner's 2A RadioText "Artist - Title", 11A RT+ tags with the item
//! toggle and running bit (`orpheus_fm::fake::Scripted`, built from FM-2's
//! `group_rtplus`/`group_3a`), a few seconds after each song starts, as a
//! real station lags. The audio is synthesised (a music-like mix per song,
//! a fade-out and a short gap at its end; speech-like bursts for the talk)
//! at the tape's rate; it reaches the tape through the same capture path
//! as the ADC's on the player. Other stations give the tape plain
//! music-like audio and whatever RDS they send.
//!
//! `set:tapestall=MS` makes the card answer nothing for a while.

use std::cell::RefCell;

use orpheus_apps::services::{TapeInfo, TapeNote, TapePhase, radio_event};
use orpheus_fm::fake::Scripted;
use orpheus_fs::Volume;
use orpheus_fs::host::{OverlayDisk, block_on};
use orpheus_library::Library;
use orpheus_rec::encoder::{BUF_SAMPLES, MAX_BLOCK_BYTES};
use orpheus_rec::name::Stamp;
use orpheus_tape::deck::{Config, Deck, Note};
use orpheus_tape::io::{Activity, Card, Catalog, End, READ_BYTES, Stage};
use orpheus_tape::live::Live;
use orpheus_tape::split::{Rds, Source};

use crate::media::Media;

/// The scripted station's frequency.
pub const STATION_KHZ: u32 = 101_900;
/// RT+ lags the music by this much.
const LAG_MS: u64 = 2_500;
const STAGE: usize = 32 * 1024;

/// One part of the programme.
#[derive(Clone, Copy, Debug)]
pub enum Seg {
    Talk { ms: u64, rt: &'static str },
    Song { artist: &'static str, title: &'static str, ms: u64 },
}

impl Seg {
    fn ms(&self) -> u64 {
        match *self {
            Seg::Talk { ms, .. } | Seg::Song { ms, .. } => ms,
        }
    }
}

/// The scripted station's programme (it loops).
pub const PROGRAMME: [Seg; 8] = [
    Seg::Talk { ms: 12_000, rt: "Radio Paradise - eclectic music" },
    Seg::Song { artist: "The Pines", title: "Dreamers", ms: 62_000 },
    Seg::Talk { ms: 9_000, rt: "Call us: 0800 123 456" },
    Seg::Song { artist: "Ana Ruiz", title: "Night Train", ms: 56_000 },
    Seg::Song { artist: "Paradise", title: "Station ID", ms: 6_000 },
    Seg::Talk { ms: 8_000, rt: "Radio Paradise - eclectic music" },
    Seg::Song { artist: "The Pines", title: "Dreamers", ms: 62_000 },
    Seg::Talk { ms: 15_000, rt: "News at the top of the hour" },
];

fn total_ms() -> u64 {
    PROGRAMME.iter().map(Seg::ms).sum()
}

/// Where the programme is at `t` ms: segment index (counting loops) and
/// the offset in it.
fn at(t: u64) -> (u64, u64) {
    let loops = t / total_ms();
    let mut r = t % total_ms();
    for (i, s) in PROGRAMME.iter().enumerate() {
        if r < s.ms() {
            return (loops * PROGRAMME.len() as u64 + i as u64, r);
        }
        r -= s.ms();
    }
    (0, 0)
}

fn seg(i: u64) -> Seg {
    PROGRAMME[(i % PROGRAMME.len() as u64) as usize]
}

/// The library and its journal as the deck asks them.
struct SimCatalog {
    lib: Option<Library>,
}

impl Catalog<'static, OverlayDisk<'static>> for SimCatalog {
    fn has_library(&self) -> bool {
        self.lib.is_some()
    }

    async fn find(
        &mut self,
        vol: &mut Volume<'static, OverlayDisk<'static>>,
        artist: &str,
        title: &str,
    ) -> Option<orpheus_library::Song> {
        let lib = self.lib;
        let mut h = orpheus_index::card::Handles::new();
        std::future::poll_fn(|cx| {
            let io = orpheus_index::card::CardIo::new_in(
                vol,
                cx,
                &mut h,
                orpheus_index::card::Mode::Read,
                orpheus_library::LIBRARY_DIR,
            );
            let r = orpheus_library::find_song(lib.as_ref(), &mut io.store(), artist, title).ok().flatten();
            let _ = io.close_all();
            std::task::Poll::Ready(r)
        })
        .await
    }
}

struct VecStage<'a>(&'a [u8]);

impl Stage for VecStage<'_> {
    fn bytes(&self, at: usize, len: usize) -> &[u8] {
        &self.0[at..at + len]
    }
}

/// The tape in the simulator.
pub struct SimTape {
    pub phase: TapePhase,
    live: Option<RefCell<Live>>,
    card: Option<Card<Vec<i16>>>,
    stage: Vec<u8>,
    read: Vec<u8>,
    out: Vec<u8>,
    cfg: Config,
    /// The scripted station is on the air.
    pub scripted: bool,
    /// The programme's clock (ms since the station went on air).
    prog_ms: u64,
    /// The programme's clock when the tape started; frames of audio made
    /// since and their noise state.
    prog_start: u64,
    made: u64,
    rng: u64,
    /// Sub-window time not yet captured (ms × rate).
    debt: u64,
    now: u64,
    /// `set:tapestall=MS`.
    pub stall_until: u64,
    khz: u32,
    ps: String,
    /// "Artist – Title" being taped.
    pub song: String,
    pub note: Option<TapeNote>,
    pub note_song: String,
    pub note_seq: u16,
    pub saved: u16,
    pub side: u8,
    /// Events for the screens (`radio_event::TAPE`).
    pub events: Vec<u32>,
    /// Requests, results and notes, in order (behaviour tests).
    pub log: Vec<String>,
    /// How the last tape ended.
    pub ended: Option<End>,
    /// The ring's frames of the last tape.
    pub ring_frames: u64,
}

impl Default for SimTape {
    fn default() -> Self {
        SimTape {
            phase: TapePhase::Off,
            live: None,
            card: None,
            stage: vec![0; STAGE],
            read: vec![0; READ_BYTES],
            out: vec![0; MAX_BLOCK_BYTES],
            cfg: Config::default(),
            scripted: false,
            prog_ms: 0,
            prog_start: 0,
            made: 0,
            rng: 0x9E37_79B9,
            debt: 0,
            now: 0,
            stall_until: 0,
            khz: 0,
            ps: String::new(),
            song: String::new(),
            note: None,
            note_song: String::new(),
            note_seq: 0,
            saved: 0,
            side: 0,
            events: Vec::new(),
            log: Vec::new(),
            ended: None,
            ring_frames: 0,
        }
    }
}

fn note_of(n: Note) -> Option<TapeNote> {
    Some(match n {
        Note::Saved => return None,
        Note::Already => TapeNote::Already,
        Note::Replaced => TapeNote::Replaced,
        Note::Lost => TapeNote::Lost,
        Note::Turned => TapeNote::Turned,
        Note::Full => TapeNote::Full,
        Note::TapeOnly => TapeNote::TapeOnly,
        Note::CardFull => TapeNote::CardFull,
        Note::CardError => TapeNote::CardError,
    })
}

impl SimTape {
    #[must_use]
    pub fn info(&self) -> TapeInfo {
        let elapsed = self.live.as_ref().map_or(0, |l| l.borrow().elapsed_ms());
        TapeInfo {
            phase: self.phase,
            elapsed_ms: u32::try_from(elapsed).unwrap_or(u32::MAX),
            side: self.side,
            saved: self.saved,
            song: !self.song.is_empty(),
            note: self.note,
            note_seq: self.note_seq,
        }
    }

    fn tell(&mut self, n: TapeNote, song: &str) {
        self.note = Some(n);
        self.note_song = song.to_string();
        self.note_seq = self.note_seq.wrapping_add(1);
        self.log.push(format!("note {n:?} {song}"));
        self.events.push(radio_event::TAPE);
    }

    /// Start a tape (the radio playing at `khz`, its name `ps`).
    pub fn start(&mut self, cfg: Config, media: &mut Media, when: Option<Stamp>, khz: u32, ps: &str) {
        if self.phase.is_on() {
            return;
        }
        self.ended = None;
        self.cfg = cfg;
        let deck = Deck::new(cfg, when);
        let want = Live::ring_frames_for(&cfg, cfg.buffer_min);
        let vol = media.volume();
        match block_on(Card::start(vol, deck, want, vec![0i16; BUF_SAMPLES])) {
            Ok((card, frames)) => {
                let mut live = Live::new(cfg, STAGE, frames, khz);
                live.station_info(ps, 0);
                self.ring_frames = frames;
                self.live = Some(RefCell::new(live));
                self.card = Some(card);
                self.khz = khz;
                self.ps = ps.to_string();
                self.saved = 0;
                self.side = 0;
                self.song.clear();
                self.debt = 0;
                self.made = 0;
                self.prog_start = self.prog_ms;
                self.phase = TapePhase::Recording;
                self.log.push(format!("tape start {khz} {:?} {} Hz", cfg.format, cfg.rate));
            }
            Err((e, _)) => {
                // No room for a minute of ring, or no card.
                self.tell(if e == End::CardFull { TapeNote::CardFull } else { TapeNote::NoCard }, "");
                self.log.push(format!("tape cannot start {e:?}"));
            }
        }
        self.events.push(radio_event::TAPE);
    }

    pub fn stop(&mut self) {
        if let Some(l) = self.live.as_ref() {
            l.borrow_mut().stop();
            self.phase = TapePhase::Stopping;
            self.log.push("tape stop".into());
            self.events.push(radio_event::TAPE);
        }
    }

    pub fn pause(&mut self, on: bool) {
        if let Some(l) = self.live.as_ref() {
            l.borrow_mut().pause(on);
            self.phase = if on { TapePhase::Paused } else { TapePhase::Recording };
            self.log.push(if on { "tape pause".into() } else { "tape resume".into() });
            self.events.push(radio_event::TAPE);
        }
    }

    /// The scripted station's RDS now (into the fake tuner).
    pub fn script(&self, chip: &mut orpheus_fm::fake::FakeChip) {
        if !self.scripted {
            chip.scripted = None;
            return;
        }
        let (i, off) = at(self.prog_ms.saturating_sub(LAG_MS));
        let s = seg(i);
        let (rt, running, tags) = match s {
            Seg::Talk { rt, .. } => (rt.to_string(), false, [(0, 0, 0), (0, 0, 0)]),
            Seg::Song { artist, title, .. } => {
                let rt = format!("{artist} - {title}");
                let a = u8::try_from(artist.len()).unwrap_or(0);
                let t = u8::try_from(title.len()).unwrap_or(0);
                (rt, true, [(4, 0, a), (1, a + 3, t)])
            }
        };
        let _ = off;
        chip.scripted = Some(Scripted {
            khz: STATION_KHZ,
            rt: rt.into_bytes(),
            ab: i % 2 == 1,
            toggle: i % 2 == 1,
            running,
            tags,
            plain: false,
        });
    }

    fn noise(&mut self) -> f64 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        (self.rng >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0
    }

    /// The programme's audio at frame `f` of the tape (`t_ms` on air).
    fn sample(&mut self, rate: u32, t_ms: u64, f: u64) -> i16 {
        let t = f as f64 / f64::from(rate);
        let tau = std::f64::consts::TAU;
        if !self.scripted || self.khz != STATION_KHZ {
            // Another station: steady music.
            let v = (tau * 220.0 * t).sin() * 0.5 + self.noise() * 0.2;
            return (v * 6000.0) as i16;
        }
        let (i, off) = at(t_ms);
        match seg(i) {
            Seg::Talk { .. } => {
                let on = off % 370 < 250;
                let v = if on {
                    (tau * 180.0 * t).sin() * 0.7 + self.noise() * 0.3
                } else {
                    self.noise() * 0.002
                };
                (v * if on { 3500.0 } else { 1.0 }) as i16
            }
            Seg::Song { title, ms, .. } => {
                // The last 0.8 s are a gap; a fade-out over the 2 s before.
                if off + 800 >= ms {
                    return 0;
                }
                let left = ms - 800 - off;
                let g = if left < 2000 { left as f64 / 2000.0 } else { 1.0 };
                let base = 110.0 + f64::from(title.bytes().map(u32::from).sum::<u32>() % 300);
                let beat = 0.75 + 0.25 * (tau * 2.0 * t).sin();
                let v =
                    (tau * base * t).sin() * 0.6 + (tau * base * 1.5 * t).sin() * 0.3 + self.noise() * 0.25;
                (v * beat * g * 7000.0) as i16
            }
        }
    }

    /// Let `ms` pass: the programme moves on; while taping, the capture
    /// and the card work (as the firmware's card task does).
    pub fn advance(
        &mut self,
        ms: u64,
        media: &mut Media,
        radio: &mut crate::radio::SimRadio,
        lib: Option<Library>,
    ) {
        if self.scripted {
            self.prog_ms += ms;
            self.script(&mut radio.chip);
        }
        self.now += ms;
        let Some(live) = self.live.take() else { return };
        let rate = self.cfg.rate;
        let win = u64::from(rate / 50);
        self.debt += ms * u64::from(rate);
        let mut buf = vec![0i16; (win * 2) as usize];
        let mut cat = SimCatalog { lib };
        let mut finished = None;
        while self.debt >= win * 1000 {
            self.debt -= win * 1000;
            // The station as the radio has it.
            let info = radio.radio.info();
            if info.khz != self.khz && info.khz != 0 {
                self.khz = info.khz;
                live.borrow_mut().station(info.khz);
            }
            let rds = radio.radio.rds();
            let ps = text(rds.ps());
            if ps != self.ps {
                self.ps = ps;
                live.borrow_mut().station_info(&self.ps, rds.pty());
            }
            let item = *rds.item();
            let (artist, title) = (text(item.performer()), text(item.title()));
            let source = match item.source() {
                orpheus_fm::item::Source::RtPlus => Source::RtPlus,
                orpheus_fm::item::Source::Pattern => Source::Pattern,
                orpheus_fm::item::Source::None => Source::None,
            };
            live.borrow_mut().rds(&Rds {
                generation: item.generation(),
                running: item.running(),
                source,
                title: &title,
                artist: &artist,
            });
            let song = live.borrow().split.current().and_then(|(a, t, song)| {
                (song && (!a.is_empty() || !t.is_empty()))
                    .then(|| if a.is_empty() { t.to_string() } else { format!("{a} – {t}") })
            });
            let song = song.unwrap_or_default();
            if song != self.song {
                self.song = song;
                self.events.push(radio_event::TAPE);
            }
            // A window of audio.
            let f0 = self.made;
            for k in 0..win {
                let t_ms = self.prog_start + (f0 + k) * 1000 / u64::from(rate);
                let v = self.sample(rate, t_ms, f0 + k);
                buf[2 * k as usize] = v;
                buf[2 * k as usize + 1] = v;
            }
            self.made += win;
            let stage = &mut self.stage;
            live.borrow_mut().capture(&mut buf, &mut |at, b| stage[at..at + b.len()].copy_from_slice(b));
            if self.now >= self.stall_until
                && let Some(e) = self.pump(&live, media, &mut cat)
            {
                finished = Some(e);
                break;
            }
        }
        if finished.is_none() && self.phase == TapePhase::Stopping {
            for _ in 0..100_000 {
                if let Some(e) = self.pump(&live, media, &mut cat) {
                    finished = Some(e);
                    break;
                }
            }
        }
        match finished {
            Some(e) => self.finish(e, live, media),
            None => self.live = Some(live),
        }
    }

    /// Card work until there is none for now; the end when the tape is over.
    fn pump(&mut self, live: &RefCell<Live>, media: &mut Media, cat: &mut SimCatalog) -> Option<End> {
        let card = self.card.as_mut()?;
        let vol = media.volume();
        for _ in 0..256 {
            let a =
                block_on(card.step(vol, live, &VecStage(&self.stage), cat, &mut self.read, &mut self.out));
            while let Some(t) = card.deck.take_note() {
                let song = if t.artist.is_empty() {
                    t.title.as_str().to_string()
                } else {
                    format!("{} – {}", t.artist.as_str(), t.title.as_str())
                };
                if t.note == Note::Saved {
                    self.saved = card.deck.counts.saved;
                    self.log.push(format!("saved {song}"));
                    self.events.push(radio_event::TAPE);
                } else if let Some(n) = note_of(t.note) {
                    self.note = Some(n);
                    self.note_song = song.clone();
                    self.note_seq = self.note_seq.wrapping_add(1);
                    self.log.push(format!("note {n:?} {song}"));
                    self.events.push(radio_event::TAPE);
                }
            }
            let (side, _) = card.deck.side();
            if side != self.side {
                self.side = side;
                self.events.push(radio_event::TAPE);
            }
            match a {
                Activity::Idle => return None,
                Activity::Finished(e) => return Some(e),
                _ => {}
            }
        }
        None
    }

    fn finish(&mut self, e: End, live: RefCell<Live>, media: &mut Media) {
        if let Some(card) = self.card.take() {
            let (deck, _, _) = block_on(card.close(media.volume()));
            self.saved = deck.counts.saved;
        }
        let _ = live;
        self.ended = Some(e);
        self.phase = TapePhase::Off;
        self.song.clear();
        self.log.push(format!("tape end {e:?} saved={}", self.saved));
        self.events.push(radio_event::TAPE);
        media.refresh();
        // The library learns the tape (the scan merges the journal).
        media.library_update();
    }
}

fn text(raw: &[u8]) -> String {
    let mut b = [0u8; 256];
    let n = orpheus_fm::rds::to_utf8(raw, &mut b);
    String::from_utf8_lossy(&b[..n]).trim().to_string()
}
