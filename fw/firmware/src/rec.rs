//! Recording, a mode of the card task (WP AU-13 / UI-5b; 04 §5.2,
//! 05 §7.5).
//!
//! ```text
//! ADC ─DMA ch6 (reload)─► capture ring 16 KiB ─► Session::feed ─► write-behind ring ─► card
//!                         (arena)                 (chain, encoder)  (arena, ~37 KiB)
//! ```
//!
//! * No playback while recording: the card task runs [`run`] instead of
//!   its idle loop (the UI and the developer command stop the music
//!   first). The FM radio keeps playing through its analogue bypass.
//! * Two futures joined: capture (wait for a finished half of the DMA
//!   ring, process it in place, encode into the write-behind ring) and the
//!   writer (whole sectors to the card, the header every 10 s). While the
//!   card is slow the capture goes on; a block the ring cannot take is
//!   dropped whole, counted and marked (`orpheus_rec::session`).
//! * Buffers: all in the decoder arena (idle while recording): the
//!   capture ring, the encoder's block buffer, one encoded block, the
//!   write-behind ring. The session itself (≈ 500 B) is written into the
//!   arena too, so nothing large is on the stack or in the task's future.
//! * The state the UI and `rec status` read lives in SRAM3 after the
//!   radio's ([`SHARED_ADDR`], 02 §1), written by the card task, read by
//!   any task (atomics; the file name under a critical section).
//! * Files: `/Recordings/REC-YYYYMMDD-HHMMSS.ext` (the volume's write
//!   prefix is `/Recordings` for the length of the recording), or for the
//!   developer command under `/.orpheus/test/rec/` (CLAUDE.md rule 5).
//! * Developer commands ([`test_command`], from the USB task): `rec start
//!   <mic|line|fm> <wav|adpcm|flac> [secs] [sub-folder]`, `rec stop`,
//!   `rec status`, `rec raw` (the capture ring's words and the FIFO while
//!   capturing), `rec width [16|32]` and `rec mic [diff|se]` (capture
//!   options for U-AUD-12/13, from the next start; not stored), `rec
//!   meter <src>` (the meters without a file) and `rec fm A D I|off` (the
//!   FM front end by hand, AU-13b).
//!
//! Not built: monitoring the microphone in the headphones (the setting is
//! there; the radio is heard through its bypass anyway), pre-record,
//! pre-allocation, split on mark.

use core::cell::RefCell;
use core::sync::atomic::{AtomicU8, AtomicU32, Ordering::Relaxed};

use atj2157_hal::adc::{self, Input, Width};
use atj2157_hal::dma::{self, Channel as DmaCh};
use critical_section::Mutex;
use embassy_futures::join::join;
use embassy_futures::select::{Either, Either3, select, select3};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_sync::signal::Signal;
use embassy_time::{Instant, Timer};
use orpheus_apps::services::{FileRef, RecEnd, RecPhase, RecSettings, TapeInfo, TapeNote, TapePhase};
use orpheus_fs::{DirEntry, File, Locator, OpenMode, Volume};
use orpheus_rec::chain::Chain;
use orpheus_rec::encoder::{BUF_SAMPLES, MAX_BLOCK_BYTES, MAX_HEADER};
use orpheus_rec::name::{self, Path, Stamp};
use orpheus_rec::session::{Config, Session, State, StopReason};
use orpheus_rec::{Format, Params, Source};
use yoton_bsp::card::Card;

use crate::audio::reply;

macro_rules! t {
    ($s:literal) => {{
        static S: [u8; $s.len()] = *$s;
        let s: &'static [u8] = &S;
        s
    }};
}

type Vol = Volume<'static, Card>;

/// The ADC's DMA channel (01-hardware §6 plan).
const DMA_CH: usize = dma::RING_CH;
/// Capture ring: two halves.
pub(crate) const CAP_BYTES: usize = 16 * 1024;
/// Preferred card write and the latency bound.
const CHUNK: usize = 8 * 1024;
const MAX_WAIT_MS: u32 = 1000;
/// The meters stop when the app has not looked for this long.
const KEEPALIVE_MS: u32 = 3000;
/// The developer command's folder.
const TEST_DIR: &str = "/.orpheus/test/rec";

// ------------------------------------------------------------- shared

/// What the UI and `rec status` read (SRAM3, 02 §1).
#[repr(C)]
pub struct Shared {
    phase: AtomicU8,
    /// [`RecEnd`] code + 1 (0 none).
    ended: AtomicU8,
    /// Bit 0 clip, 1 voice activation waiting, 2 developer recording, 3
    /// the radio's tape runs (UI-5e): the block then reports the tape
    /// (`phase`, `elapsed_ms` the counter, `marks` the songs saved, `kind`
    /// the side, `ended` the last note + 1, `left_s` the note's number,
    /// `fm_khz` the station, `name` the song taped or a note's song).
    flags: AtomicU8,
    /// Source, format, channels: `src | fmt << 2 | ch << 4`.
    kind: AtomicU8,
    /// Bars and holds (dBFS, `i8` each): bar L, bar R, hold L, hold R.
    meters: AtomicU32,
    elapsed_ms: AtomicU32,
    rate: AtomicU32,
    written: AtomicU32,
    produced: AtomicU32,
    dropouts: AtomicU32,
    dropped_frames: AtomicU32,
    lost_frames: AtomicU32,
    /// Write-behind ring fill and highest fill (bytes).
    ring: AtomicU32,
    ring_peak: AtomicU32,
    /// Recording time left (s), marks, AGC gain (tenths of a dB, as i32),
    /// the station.
    left_s: AtomicU32,
    marks: AtomicU32,
    agc_db10: AtomicU32,
    fm_khz: AtomicU32,
    /// When the UI last looked (ms, low 32 bits).
    keepalive_ms: AtomicU32,
    /// `/Recordings`' first cluster (0: none yet).
    rec_dir: AtomicU32,
    /// `/Recordings`' own entry (its parent's first cluster, entry index):
    /// the Recordings screen and "Play folder" open the folder from it.
    /// Without it they were sent the root (2026-11-25: Recorder ›
    /// Recordings… listed the card's root folders).
    rec_ref_dir: AtomicU32,
    rec_ref_index: AtomicU32,
    /// Changes (the UI turns them into events).
    seq: AtomicU32,
    /// The file name (UTF-8, length first).
    name: Mutex<RefCell<[u8; 40]>>,
}

/// SRAM3 after the radio's RAM, below the card I/O counter.
pub const SHARED_ADDR: usize = orpheus_proto::mem::sram3_next(crate::fm::FM_END);
const _: () = assert!(SHARED_ADDR + core::mem::size_of::<Shared>() <= yoton_bsp::card::IO_ADDR);
const _: () = assert!(SHARED_ADDR % core::mem::align_of::<Shared>() == 0);

/// Once, from `audio::init_chain` before any task runs.
#[inline(never)]
pub fn init() {
    let s = Shared {
        phase: AtomicU8::new(0),
        ended: AtomicU8::new(0),
        flags: AtomicU8::new(0),
        kind: AtomicU8::new(0),
        meters: AtomicU32::new(0xC4C4_C4C4),
        elapsed_ms: AtomicU32::new(0),
        rate: AtomicU32::new(0),
        written: AtomicU32::new(0),
        produced: AtomicU32::new(0),
        dropouts: AtomicU32::new(0),
        dropped_frames: AtomicU32::new(0),
        lost_frames: AtomicU32::new(0),
        ring: AtomicU32::new(0),
        ring_peak: AtomicU32::new(0),
        left_s: AtomicU32::new(u32::MAX),
        marks: AtomicU32::new(0),
        agc_db10: AtomicU32::new(0),
        fm_khz: AtomicU32::new(0),
        keepalive_ms: AtomicU32::new(0),
        rec_dir: AtomicU32::new(0),
        rec_ref_dir: AtomicU32::new(0),
        rec_ref_index: AtomicU32::new(0),
        seq: AtomicU32::new(0),
        name: Mutex::new(RefCell::new([0; 40])),
    };
    // SAFETY: `SHARED_ADDR` is plain SRAM3 (enabled in crt0, inside the
    // MPU's RAM sub-region), aligned and below the I/O counter (asserted
    // above), used by nothing else; written once before any task runs.
    unsafe { core::ptr::write(SHARED_ADDR as *mut Shared, s) };
}

fn shared() -> &'static Shared {
    // SAFETY: initialised by `init` before any task runs; only atomics and
    // a critical-section mutex inside, so shared references are fine.
    unsafe { &*(SHARED_ADDR as *const Shared) }
}

fn now_ms() -> u64 {
    Instant::now().as_millis()
}

const fn phase_code(p: RecPhase) -> u8 {
    match p {
        RecPhase::Off => 0,
        RecPhase::Armed => 1,
        RecPhase::Recording => 2,
        RecPhase::Paused => 3,
        RecPhase::Waiting => 4,
        RecPhase::Saving => 5,
    }
}

const fn phase_of(c: u8) -> RecPhase {
    match c {
        1 => RecPhase::Armed,
        2 => RecPhase::Recording,
        3 => RecPhase::Paused,
        4 => RecPhase::Waiting,
        5 => RecPhase::Saving,
        _ => RecPhase::Off,
    }
}

fn set_phase(p: RecPhase) {
    let s = shared();
    if s.phase.swap(phase_code(p), Relaxed) != phase_code(p) {
        s.seq.fetch_add(1, Relaxed);
    }
}

fn set_ended(e: RecEnd) {
    let c = match e {
        RecEnd::Saved => 1,
        RecEnd::CardFull => 2,
        RecEnd::CardError => 3,
        RecEnd::NoCard => 4,
        RecEnd::NoSource => 5,
    };
    shared().ended.store(c, Relaxed);
    shared().seq.fetch_add(1, Relaxed);
}

/// What the UI shows (`services::Fw`).
pub struct View {
    pub phase: RecPhase,
    pub ended: Option<RecEnd>,
    pub clip: bool,
    pub meters: [i8; 4],
    pub elapsed_ms: u32,
    pub dropouts: u32,
    pub marks: u32,
    pub left_s: Option<u32>,
    pub agc_db10: i32,
    pub fm_khz: u32,
    pub seq: u32,
}

/// The Recorder app is looking: the meters keep running (they stop
/// [`KEEPALIVE_MS`] after the last call).
pub fn keepalive() {
    shared().keepalive_ms.store(now_ms() as u32, Relaxed);
}

/// The state for the UI.
pub fn view() -> View {
    let s = shared();
    let m = s.meters.load(Relaxed).to_le_bytes();
    let left = s.left_s.load(Relaxed);
    View {
        phase: phase_of(s.phase.load(Relaxed)),
        ended: match s.ended.load(Relaxed) {
            1 => Some(RecEnd::Saved),
            2 => Some(RecEnd::CardFull),
            3 => Some(RecEnd::CardError),
            4 => Some(RecEnd::NoCard),
            5 => Some(RecEnd::NoSource),
            _ => None,
        },
        clip: s.flags.load(Relaxed) & 1 != 0,
        meters: [m[0] as i8, m[1] as i8, m[2] as i8, m[3] as i8],
        elapsed_ms: s.elapsed_ms.load(Relaxed),
        dropouts: s.dropouts.load(Relaxed),
        marks: s.marks.load(Relaxed),
        left_s: (left != u32::MAX).then_some(left),
        agc_db10: s.agc_db10.load(Relaxed) as i32,
        fm_khz: s.fm_khz.load(Relaxed),
        seq: s.seq.load(Relaxed),
    }
}

/// Copy the file name (the part after the last `/`) into `out`.
pub fn file_name(out: &mut orpheus_ui::text::StrBuf<40>) {
    critical_section::with(|cs| {
        let b = shared().name.borrow(cs).borrow();
        let n = usize::from(b[0]).min(39);
        let s = core::str::from_utf8(b.get(1..1 + n).unwrap_or(&[])).unwrap_or("");
        out.clear();
        out.push_str(s.rsplit('/').next().unwrap_or(s));
    });
}

fn set_name(p: &str) {
    critical_section::with(|cs| {
        let mut b = shared().name.borrow(cs).borrow_mut();
        // The tail if it is long (the name matters, not the folder).
        let mut start = p.len().saturating_sub(39);
        while !p.is_char_boundary(start) {
            start += 1;
        }
        let t = &p.as_bytes()[start..];
        b[0] = t.len() as u8;
        b[1..1 + t.len()].copy_from_slice(t);
    });
}

/// A file is open (auto-off waits; the UI shows the red dot).
#[must_use]
pub fn active() -> bool {
    phase_of(shared().phase.load(Relaxed)).is_recording()
}

// ----------------------------------------------------------- the tape

const TAPE: u8 = 8;

/// The radio's tape runs (the block reports it).
#[must_use]
pub fn tape_on() -> bool {
    shared().flags.load(Relaxed) & TAPE != 0
}

/// The tape starts on `khz`.
pub fn tape_begin(khz: u32) {
    let s = shared();
    s.flags.store(TAPE, Relaxed);
    s.ring_peak.store(0, Relaxed);
    s.lost_frames.store(0, Relaxed);
    s.written.store(0, Relaxed);
    s.elapsed_ms.store(0, Relaxed);
    s.marks.store(0, Relaxed);
    s.kind.store(0, Relaxed);
    s.fm_khz.store(khz, Relaxed);
    set_name("");
    s.seq.fetch_add(1, Relaxed);
}

/// The tape is over: the block is the recorder's again.
pub fn tape_end() {
    let s = shared();
    s.flags.store(0, Relaxed);
    s.phase.store(phase_code(RecPhase::Off), Relaxed);
    set_name("");
    s.seq.fetch_add(1, Relaxed);
}

pub fn tape_set_phase(p: RecPhase) {
    set_phase(p);
}

pub fn tape_elapsed(ms: u64) {
    let s = shared();
    let v = ms.min(u64::from(u32::MAX)) as u32;
    // A change of the shown second is a change for the UI.
    if s.elapsed_ms.swap(v, Relaxed) / 1000 != v / 1000 {
        s.seq.fetch_add(1, Relaxed);
    }
}

/// The song being taped ("Artist – Title", `""` none).
pub fn tape_song(t: &str) {
    set_name(t);
    shared().seq.fetch_add(1, Relaxed);
}

/// Songs saved and the side.
pub fn tape_saved(n: u16, side: u8) {
    let s = shared();
    s.marks.store(u32::from(n), Relaxed);
    s.kind.store(side, Relaxed);
    s.seq.fetch_add(1, Relaxed);
}

/// A note of the deck (and the song it is about, in the name until the
/// next song).
pub fn tape_note(n: TapeNote, song: &str) {
    let s = shared();
    // Codes above the recorder's `RecEnd` ones (1–5), so that its view
    // never takes a tape's note for how a recording ended.
    let c = 0x10
        + match n {
            TapeNote::Already => 1,
            TapeNote::Replaced => 2,
            TapeNote::Lost => 3,
            TapeNote::Turned => 4,
            TapeNote::Full => 5,
            TapeNote::TapeOnly => 6,
            TapeNote::CardFull => 7,
            TapeNote::CardError => 8,
            TapeNote::NoCard => 9,
        };
    set_name(song);
    s.ended.store(c, Relaxed);
    s.left_s.fetch_add(1, Relaxed);
    s.seq.fetch_add(1, Relaxed);
}

/// The tape as the UI shows it.
#[must_use]
pub fn tape_view() -> TapeInfo {
    let s = shared();
    let on = tape_on();
    let phase = if on {
        match phase_of(s.phase.load(Relaxed)) {
            RecPhase::Waiting | RecPhase::Armed => TapePhase::Starting,
            RecPhase::Paused => TapePhase::Paused,
            RecPhase::Saving => TapePhase::Stopping,
            RecPhase::Recording => TapePhase::Recording,
            RecPhase::Off => TapePhase::Off,
        }
    } else {
        TapePhase::Off
    };
    let note = match s.ended.load(Relaxed) {
        0x11 => Some(TapeNote::Already),
        0x12 => Some(TapeNote::Replaced),
        0x13 => Some(TapeNote::Lost),
        0x14 => Some(TapeNote::Turned),
        0x15 => Some(TapeNote::Full),
        0x16 => Some(TapeNote::TapeOnly),
        0x17 => Some(TapeNote::CardFull),
        0x18 => Some(TapeNote::CardError),
        0x19 => Some(TapeNote::NoCard),
        _ => None,
    };
    TapeInfo {
        phase,
        elapsed_ms: if on { s.elapsed_ms.load(Relaxed) } else { 0 },
        side: if on { s.kind.load(Relaxed) } else { 0 },
        saved: if on { u16::try_from(s.marks.load(Relaxed)).unwrap_or(u16::MAX) } else { 0 },
        song: on,
        note,
        note_seq: s.left_s.load(Relaxed) as u16,
    }
}

/// The tape's counters for `tape status`: the stage's fill and its peak,
/// frames lost to a slow card, bytes written to songs.
pub fn tape_stats(stage: u32, lost: u64, song_bytes: u64) {
    let s = shared();
    s.ring.store(stage, Relaxed);
    s.ring_peak.fetch_max(stage, Relaxed);
    s.lost_frames.store(lost.min(u64::from(u32::MAX)) as u32, Relaxed);
    s.written.store(song_bytes.min(u64::from(u32::MAX)) as u32, Relaxed);
}

/// `tape status`: the tape as the UI sees it and its counters.
pub fn tape_status() {
    let s = shared();
    let v = tape_view();
    let mut name = orpheus_ui::text::StrBuf::<40>::new();
    file_name(&mut name);
    reply(|w| {
        w.s(t!(b"tape "))
            .s(match v.phase {
                TapePhase::Off => t!(b"off"),
                TapePhase::Starting => t!(b"starting"),
                TapePhase::Recording => t!(b"recording"),
                TapePhase::Paused => t!(b"paused"),
                TapePhase::Stopping => t!(b"stopping"),
            })
            .s(t!(b" ms="))
            .u(u64::from(v.elapsed_ms))
            .s(t!(b" saved="))
            .u(u64::from(v.saved))
            .s(t!(b" side="))
            .u(u64::from(v.side))
            .s(t!(b" note="))
            .u(u64::from(s.ended.load(Relaxed)))
            .s(t!(b"/"))
            .u(u64::from(v.note_seq))
            .s(t!(b" fm="))
            .u(u64::from(s.fm_khz.load(Relaxed)))
            .s(t!(b" stage="))
            .u(u64::from(s.ring.load(Relaxed)))
            .s(t!(b" stage_peak="))
            .u(u64::from(s.ring_peak.load(Relaxed)))
            .s(t!(b" lost_frames="))
            .u(u64::from(s.lost_frames.load(Relaxed)))
            .s(t!(b" song_bytes="))
            .u(u64::from(s.written.load(Relaxed)))
            .s(t!(b" song="))
            .s(name.as_str().as_bytes());
    });
}

/// The recorder's settings for the tape's capture: the tuner, stereo, at
/// `rate`, the ADC's own gain (the tape's AGC is in its live side).
#[must_use]
pub fn fm_settings(rate: u32) -> RecSettings {
    RecSettings {
        source: Source::Fm,
        params: Params { rate, channels: 2, format: Format::Wav, level: 1 },
        chain: orpheus_rec::chain::ChainConfig::default(),
        gain_db: 0,
        split_min: 0,
        monitor: false,
    }
}

/// `/Recordings`' first cluster (0: not there).
#[must_use]
pub fn rec_dir() -> u32 {
    shared().rec_dir.load(Relaxed)
}

// ------------------------------------------------------------ requests

/// A sub-folder name under [`TEST_DIR`] (developer command).
#[derive(Clone, Copy)]
pub struct Sub {
    len: u8,
    b: [u8; 24],
}

/// Requests to the card task.
#[derive(Clone, Copy)]
pub enum Cmd {
    /// Capture for the meters with these settings (the app is shown).
    Arm(RecSettings),
    /// Record: settings, the station when it is FM, the developer
    /// command's limit (s, 0 none) and folder.
    Start {
        s: RecSettings,
        fm_khz: u32,
        dev: Option<(u32, Option<Sub>)>,
    },
    Disarm,
    Stop,
    Pause,
    Resume,
    Mark,
    /// The manual input gain changed (dB from the source's default).
    Gain(i8),
    /// The radio's tape (UI-5e, `crate::tape`): start with these settings
    /// on this station (kHz; Pause, Resume and Stop are the recorder's).
    Tape(orpheus_tape::Config, u32),
}

pub static REQ: Channel<CriticalSectionRawMutex, Cmd, 2> = Channel::new();
/// Wakes the writer: bytes arrived or the capture ended.
static WRITER: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// Send a request (the UI: never blocks; a full queue drops it).
pub fn request(c: Cmd) -> bool {
    REQ.try_send(c).is_ok()
}

/// Power-off: stop and save a recording (at most 3 s).
pub async fn stop_for_power_off() {
    if phase_of(shared().phase.load(Relaxed)) == RecPhase::Off {
        return;
    }
    let _ = REQ.try_send(Cmd::Stop);
    let _ = REQ.try_send(Cmd::Disarm);
    for _ in 0..300 {
        if phase_of(shared().phase.load(Relaxed)) == RecPhase::Off {
            break;
        }
        Timer::after_millis(10).await;
    }
}

// ------------------------------------------------------------- capture

/// Capture options (developer `rec width`, `rec mic`; not stored): bit 0
/// 32-bit capture ([`Width::Bits32`]), bit 1 single-ended microphone.
/// 0 is the vendor's: 16-bit, differential (`RECORD_MIC_INPUT_MODE = 1`
/// in its `CONFIG.TXT`).
static OPTS: AtomicU8 = AtomicU8::new(0);
/// Developer FM front end (`rec fm A D I`, not stored): [`OVR_ON`] |
/// analogue index A | digital step D << 8 | AUX1 input resistor code I <<
/// 16; 0 the built-in values.
static FM_OVR: AtomicU32 = AtomicU32::new(0);
const OVR_ON: u32 = 1 << 31;
const OPT_W32: u8 = 1;
const OPT_MIC_SE: u8 = 2;
/// The running capture's ring (CPU address; bit 0 set for 32-bit words),
/// 0 when none runs: for `rec raw`.
static CAP_RING: AtomicU32 = AtomicU32::new(0);

fn width() -> Width {
    if OPTS.load(Relaxed) & OPT_W32 != 0 { Width::Bits32 } else { Width::Bits16 }
}

fn input_of(s: Source) -> Input {
    match s {
        Source::Mic => Input::Mic { differential: OPTS.load(Relaxed) & OPT_MIC_SE == 0 },
        Source::Line => Input::Line,
        Source::Fm => Input::Fm,
    }
}

/// The ADC running into the capture ring by DMA (also the radio tape's,
/// `crate::tape`).
pub(crate) struct Capture {
    ch: DmaCh,
    ring: *mut i16,
    base: u32,
    taken: u32,
    channels: usize,
    /// 32-bit FIFO words in the ring (narrowed in place per half).
    w32: bool,
    /// The FM input: the gain offset (dB) and the tuner volume its front
    /// end was set for (AU-13b: the gains follow the tuner's volume).
    fm: Option<(i8, u8)>,
}

/// Set the FM front end for tuner volume `vol` and the gain offset (or the
/// developer override, `rec fm`).
fn fm_front_end(vol: u8, offset_db: i8) -> orpheus_rec::fmgain::FrontEnd {
    let o = FM_OVR.load(Relaxed);
    let fe = if o & OVR_ON != 0 {
        orpheus_rec::fmgain::FrontEnd {
            irs: (o >> 16) as u8 & 3,
            analog: o as u8 & 15,
            digital: (o >> 8) as u8,
        }
    } else {
        orpheus_rec::fmgain::front_end(vol, offset_db)
    };
    adc::set_gain(fe.analog, fe.digital);
    adc::set_aux1_irs(fe.irs);
    fe
}

impl Capture {
    /// Start the converter, wait for it to settle, start the DMA.
    pub(crate) async fn start(s: &RecSettings, ring: *mut u8) -> Capture {
        let input = input_of(s.source);
        let offset = if s.chain.agc { 0 } else { s.gain_db };
        let w = width();
        let fm = if input == Input::Fm {
            // The vendor's sequence and preset first, then the front end
            // for the tuner's volume.
            let (a, d) = input.default_gain();
            adc::start(input, s.params.rate, a, d, w);
            let vol = crate::fm::tuner_volume();
            fm_front_end(vol, offset);
            Some((offset, vol))
        } else {
            let (analog, _) = input.default_gain();
            adc::start(input, s.params.rate, analog, adc::digital_for(input, offset), w);
            None
        };
        Timer::after_millis(adc::SETTLE_MS).await;
        // SAFETY: channel 6 is the ADC's (01-hardware §6); only this
        // module uses it, one `Capture` at a time.
        let ch = unsafe { DmaCh::steal(DMA_CH) };
        ch.enable_ring_irq();
        let base = dma::events(DMA_CH);
        ch.start(adc::dma_mode(w), adc::FIFO_ADDR, ring as u32, CAP_BYTES as u32);
        let w32 = w == Width::Bits32;
        CAP_RING.store(ring as u32 | u32::from(w32), Relaxed);
        Capture { ch, ring: ring.cast(), base, taken: 0, channels: usize::from(input.channels()), w32, fm }
    }

    /// The user's gain offset changed (dB from the source's default).
    fn set_offset(&mut self, input: Input, offset_db: i8) {
        if let Some((o, vol)) = &mut self.fm {
            *o = offset_db;
            fm_front_end(*vol, offset_db);
        } else {
            adc::set_gain(input.default_gain().0, adc::digital_for(input, offset_db));
        }
    }

    /// Frames in one half of the ring.
    fn frames_per_half(&self) -> usize {
        CAP_BYTES / 2 / if self.w32 { 4 } else { 2 } / self.channels
    }

    /// The next finished half and the frames lost before it (the DMA
    /// lapped this reader).
    pub(crate) async fn next(&mut self) -> (&mut [i16], u64) {
        let mut e = dma::events(DMA_CH).wrapping_sub(self.base);
        if e == self.taken {
            e = self.ch.wait_events(self.base.wrapping_add(self.taken)).await.wrapping_sub(self.base);
        }
        let half = CAP_BYTES / 4;
        let mut lost = 0;
        if e.wrapping_sub(self.taken) >= 2 {
            let skip = e.wrapping_sub(self.taken) - 1;
            lost = u64::from(skip) * self.frames_per_half() as u64;
            self.taken = e - 1;
        }
        let at = (self.taken % 2) as usize * half;
        self.taken = self.taken.wrapping_add(1);
        // The FM front end follows the tuner's volume (0: muted, nothing
        // to follow).
        if let Some((o, vol)) = &mut self.fm {
            let v = crate::fm::tuner_volume();
            if v != 0 && v != *vol {
                *vol = v;
                fm_front_end(v, *o);
            }
        }
        // SAFETY: the half the DMA finished; it writes the other one now
        // (a lap is detected at the next call and counted, the data then
        // is what it is).
        let s = unsafe { core::slice::from_raw_parts_mut(self.ring.add(at), half) };
        let s = if self.w32 { orpheus_rec::pcm::unpack_24in32(s) } else { s };
        (s, lost)
    }

    pub(crate) fn stop(self) {
        CAP_RING.store(0, Relaxed);
        self.ch.abort();
        self.ch.disable_irq();
        adc::stop();
    }
}

fn publish_levels(l: &orpheus_rec::meter::Levels) {
    let b = |v: i16| v.clamp(-60, 0) as i8 as u8;
    let m = u32::from_le_bytes([b(l.bar[0]), b(l.bar[1]), b(l.hold[0]), b(l.hold[1])]);
    let s = shared();
    s.meters.store(m, Relaxed);
    let f = s.flags.load(Relaxed);
    s.flags.store((f & !1) | u8::from(l.clip), Relaxed);
}

fn publish_kind(s: &RecSettings) {
    let src = match s.source {
        Source::Mic => 0u8,
        Source::Line => 1,
        Source::Fm => 2,
    };
    let fmt = match s.params.format {
        Format::Wav => 0u8,
        Format::Adpcm => 1,
        Format::Flac => 2,
    };
    shared().kind.store(src | fmt << 2 | s.params.channels << 4, Relaxed);
    shared().rate.store(s.params.rate, Relaxed);
}

fn looked_at_lately() -> bool {
    (now_ms() as u32).wrapping_sub(shared().keepalive_ms.load(Relaxed)) < KEEPALIVE_MS
}

/// Meters only, until a request that is not for the meters (returned).
async fn meter(s: RecSettings, ring: *mut u8) -> Cmd {
    publish_kind(&s);
    let mut cap = Capture::start(&s, ring).await;
    let mut chain = Chain::new(s.chain, s.params.rate, s.params.channels);
    set_phase(RecPhase::Armed);
    let next = loop {
        match select3(cap.next(), REQ.receive(), Timer::after_millis(500)).await {
            Either3::First((half, _)) => {
                chain.process(half);
                publish_levels(&chain.levels());
            }
            Either3::Second(Cmd::Arm(n)) if n.source == s.source && n.params.rate == s.params.rate => {
                chain.set_config(n.chain);
                publish_kind(&n);
            }
            Either3::Second(Cmd::Gain(g)) => cap.set_offset(input_of(s.source), g),
            Either3::Second(c @ (Cmd::Arm(_) | Cmd::Start { .. } | Cmd::Disarm)) => break c,
            Either3::Second(_) => {}
            Either3::Third(()) => {}
        }
        if !looked_at_lately() {
            break Cmd::Disarm;
        }
    };
    cap.stop();
    next
}

// ----------------------------------------------------------- recording

/// The arena, cut up for a recording.
struct Bufs {
    cap: *mut u8,
    enc: &'static mut [i16],
    scratch: &'static mut [u8],
    wb: *mut u8,
    wb_len: usize,
    session: *mut Session<&'static mut [i16], &'static mut [u8]>,
}

/// Cut `arena` (the card task's, idle while recording). `None` if too small.
fn carve(arena: &mut [u8]) -> Option<Bufs> {
    type S = Session<&'static mut [i16], &'static mut [u8]>;
    let base = arena.as_mut_ptr();
    let len = arena.len();
    let align = |o: usize, a: usize| (o + a - 1) & !(a - 1);
    let cap = align(base.align_offset(4), 4);
    let enc = align(cap + CAP_BYTES, 4);
    let scratch = enc + BUF_SAMPLES * 2;
    let sess = align(scratch + MAX_BLOCK_BYTES, core::mem::align_of::<S>().max(8));
    let wb = align(sess + core::mem::size_of::<S>(), 4);
    let wb_len = len.checked_sub(wb)? / 512 * 512;
    if wb_len < 4 * CHUNK {
        return None;
    }
    // SAFETY: disjoint, aligned pieces of `arena`, which the card task
    // does not touch otherwise while recording; 'static because the arena
    // is a static (the pieces are dropped before `run` returns).
    unsafe {
        Some(Bufs {
            cap: base.add(cap),
            enc: core::slice::from_raw_parts_mut(base.add(enc).cast::<i16>(), BUF_SAMPLES),
            scratch: core::slice::from_raw_parts_mut(base.add(scratch), MAX_BLOCK_BYTES),
            wb: base.add(wb),
            wb_len,
            session: base.add(sess).cast(),
        })
    }
}

pub(crate) fn stamp() -> Option<Stamp> {
    if !atj2157_hal::rtc_clock::running() {
        return None;
    }
    let n = atj2157_hal::rtc_clock::now();
    (n.year >= 2024).then_some(Stamp {
        year: n.year,
        month: n.month,
        day: n.day,
        hour: n.hour,
        minute: n.minute,
        second: n.second,
    })
}

/// Make the folders of `dir` (each step; existing ones are fine).
async fn make_dirs(vol: &mut Vol, dir: &str) {
    for (i, _) in dir.match_indices('/').skip(1) {
        let _ = vol.create_dir(&dir[..i]).await;
    }
    let _ = vol.create_dir(dir).await;
}

/// Create the file: a free name in `dir`.
async fn create(vol: &mut Vol, dir: &str, s: &RecSettings, fm_khz: u32) -> Option<(File, Path)> {
    make_dirs(vol, dir).await;
    let when = stamp();
    let fm = (s.source == Source::Fm).then_some(fm_khz);
    for k in 0..9999u32 {
        let (counter, suffix) = if when.is_some() { (0, k) } else { (k + 1, 0) };
        let p = name::path(dir, when, counter, fm, suffix, s.params.format.ext());
        if vol.exists(p.as_str()).await == Ok(false)
            && let Ok(f) = vol.open(p.as_str(), OpenMode::CreateNew).await
        {
            return Some((f, p));
        }
        if when.is_some() && k > 50 {
            break;
        }
    }
    None
}

/// The clock into the file system's time stamps.
pub(crate) fn fs_time(vol: &mut Vol) {
    if let Some(t) = stamp() {
        vol.set_time(orpheus_fs::DateTime {
            year: t.year,
            month: t.month,
            day: t.day,
            hour: t.hour,
            minute: t.minute,
            second: t.second,
            centis: 0,
        });
    }
}

/// Publish the session's state.
fn publish<B: AsRef<[i16]> + AsMut<[i16]>, S: AsRef<[u8]> + AsMut<[u8]>>(
    ss: &Session<B, S>,
    card_free: u64,
    bps: u32,
) {
    let st = ss.status();
    let s = shared();
    publish_levels(&st.levels);
    s.elapsed_ms.store(ss.elapsed_ms().min(u64::from(u32::MAX)) as u32, Relaxed);
    s.written.store(st.written.min(u64::from(u32::MAX)) as u32, Relaxed);
    s.produced.store(st.produced.min(u64::from(u32::MAX)) as u32, Relaxed);
    if s.dropouts.swap(st.dropouts, Relaxed) != st.dropouts {
        s.seq.fetch_add(1, Relaxed);
    }
    s.dropped_frames.store(st.dropped_frames.min(u64::from(u32::MAX)) as u32, Relaxed);
    s.lost_frames.store(st.lost_frames.min(u64::from(u32::MAX)) as u32, Relaxed);
    s.ring.store(st.ring_fill, Relaxed);
    s.ring_peak.store(st.ring_peak, Relaxed);
    s.marks.store(st.marks, Relaxed);
    s.agc_db10.store(i32::from(st.agc_db10) as u32, Relaxed);
    s.left_s.store(
        (card_free.saturating_sub(st.produced) / u64::from(bps.max(1))).min(u64::from(u32::MAX - 1)) as u32,
        Relaxed,
    );
    let f = s.flags.load(Relaxed);
    s.flags.store((f & !2) | (u8::from(st.waiting) << 1), Relaxed);
    let phase = match st.state {
        State::Paused => RecPhase::Paused,
        State::Closing | State::Done => RecPhase::Saving,
        State::Recording if st.waiting => RecPhase::Waiting,
        State::Recording => RecPhase::Recording,
    };
    set_phase(phase);
}

/// One file, from creation to close. Returns why it stopped and the next
/// request that is not about this recording (if one came).
async fn record(
    vol: &mut Vol,
    b: &mut Bufs,
    s: RecSettings,
    fm_khz: u32,
    dev: Option<(u32, Option<Sub>)>,
) -> (StopReason, Option<Cmd>) {
    // The folder and the write prefix.
    let mut dir = Path::of(if dev.is_some() { TEST_DIR } else { name::FOLDER });
    if let Some((_, Some(sub))) = dev {
        dir.push("/");
        dir.push(core::str::from_utf8(&sub.b[..usize::from(sub.len)]).unwrap_or(""));
    }
    if dev.is_none() {
        vol.set_write_prefix(Some(name::FOLDER));
    }
    fs_time(vol);
    let created = create(vol, dir.as_str(), &s, fm_khz).await;
    if dev.is_none() {
        let mut e = DirEntry::new();
        if vol.stat(name::FOLDER, &mut e).await.is_ok() {
            let l = e.locator();
            shared().rec_ref_dir.store(l.dir, Relaxed);
            shared().rec_ref_index.store(l.index, Relaxed);
            shared().rec_dir.store(e.first_cluster(), Relaxed);
        }
    }
    let Some((mut file, path)) = created else {
        vol.set_write_prefix(Some("/.orpheus"));
        set_ended(RecEnd::NoCard);
        reply(|w| {
            w.s(t!(b"rec: cannot create the file"));
        });
        return (StopReason::CardError, None);
    };
    set_name(path.as_str());
    let card_free = vol.free_bytes().await.unwrap_or(0);
    let cfg = Config {
        params: s.params,
        chain: s.chain,
        limit_ms: dev.and_then(|(secs, _)| (secs > 0).then_some(u64::from(secs) * 1000)),
        split_ms: (s.split_min > 0).then_some(u64::from(s.split_min) * 60_000),
        ring_bytes: b.wb_len,
        chunk: CHUNK,
        max_wait_ms: MAX_WAIT_MS,
    };
    // SAFETY: `session` is an aligned slot in the arena for exactly this
    // type (`carve`); written here, used only by this call, and never
    // dropped (it holds no resources).
    let ss: &mut Session<&'static mut [i16], &'static mut [u8]> = unsafe {
        let enc: &'static mut [i16] = &mut *core::ptr::from_mut(b.enc);
        let scratch: &'static mut [u8] = &mut *core::ptr::from_mut(b.scratch);
        b.session.write(Session::new(cfg, card_free, now_ms(), enc, scratch));
        &mut *b.session
    };
    let wb = b.wb;
    let mut sink = |at: usize, bytes: &[u8]| {
        // SAFETY: `at..at + len` is a free region of the write-behind ring
        // (`WriteBehind::put_at`), never the one a card write is reading.
        unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), wb.add(at), bytes.len()) };
    };
    ss.begin(now_ms(), &mut sink);
    shared().ended.store(0, Relaxed);
    let bps = s.params.bytes_per_second();
    publish_kind(&s);
    shared().fm_khz.store(if s.source == Source::Fm { fm_khz } else { 0 }, Relaxed);
    let f = shared().flags.load(Relaxed);
    shared().flags.store((f & !4) | (u8::from(dev.is_some()) << 2), Relaxed);
    publish(ss, card_free, bps);
    reply(|w| {
        w.s(t!(b"rec started ")).s(path.as_str().as_bytes());
    });
    crate::CLOCK_FLOOR.fetch_max(1, Relaxed);
    let cell = RefCell::new(ss);
    let mut pending: Option<Cmd> = None;
    let mut why = StopReason::User;
    let capture = async {
        let mut cap = Capture::start(&s, b.cap).await;
        let frames_per_half = cap.frames_per_half() as u64;
        loop {
            match select(cap.next(), REQ.receive()).await {
                Either::First((half, lost)) => {
                    let mut ss = cell.borrow_mut();
                    if lost > 0 {
                        ss.lost(lost.min(frames_per_half * 8));
                    }
                    ss.feed(half, now_ms(), &mut sink);
                    publish(&ss, card_free, bps);
                    if let Some(r) = ss.due_stop() {
                        why = r;
                        ss.finish(r, now_ms(), &mut sink);
                        break;
                    }
                }
                Either::Second(c) => {
                    let mut ss = cell.borrow_mut();
                    match c {
                        Cmd::Pause => ss.pause(),
                        Cmd::Resume => ss.resume(),
                        Cmd::Mark => ss.mark(),
                        Cmd::Gain(g) => cap.set_offset(input_of(s.source), g),
                        Cmd::Arm(n) => ss.set_chain(n.chain),
                        Cmd::Start { .. } | Cmd::Tape(..) => {}
                        Cmd::Stop | Cmd::Disarm => {
                            if matches!(c, Cmd::Disarm) {
                                pending = Some(Cmd::Disarm);
                            }
                            ss.finish(StopReason::User, now_ms(), &mut sink);
                            break;
                        }
                    }
                    publish(&ss, card_free, bps);
                }
            }
            WRITER.signal(());
        }
        cap.stop();
        WRITER.signal(());
    };
    let writer = async {
        let mut h = [0u8; MAX_HEADER];
        loop {
            let t = now_ms();
            let w = cell.borrow_mut().next_write(t);
            if let Some(w) = w {
                // SAFETY: the ring piece handed out for this write; the
                // producer does not touch it until `written`.
                let bytes = unsafe { core::slice::from_raw_parts(wb.add(w.at), w.len) };
                file.set_position(w.file_at);
                let ok = vol.write(&mut file, bytes).await.is_ok();
                cell.borrow_mut().written(ok, now_ms());
                continue;
            }
            let (state, drained, due) = {
                let ss = cell.borrow();
                (ss.state(), ss.drained(), ss.header_due(t))
            };
            if state == State::Done || (state == State::Closing && drained) {
                break;
            }
            if due {
                let n = cell.borrow_mut().header(&mut h, t);
                let end = file.position();
                file.set_position(0);
                let _ = vol.write(&mut file, &h[..n]).await;
                file.set_position(end);
                let _ = vol.flush_file(&mut file).await;
                continue;
            }
            let _ = select(WRITER.wait(), Timer::after_millis(100)).await;
        }
    };
    join(capture, writer).await;
    let ss = cell.into_inner();
    // `Done` before the final header: the writes kept failing.
    let failed = ss.state() == State::Done;
    let mut h = [0u8; MAX_HEADER];
    let n = if failed { 0 } else { ss.final_header(&mut h) };
    if n > 0 {
        file.set_position(0);
        let _ = vol.write(&mut file, &h[..n]).await;
    }
    let size = file.size();
    let closed = vol.close(file).await.is_ok() && vol.flush().await.is_ok();
    vol.set_write_prefix(Some("/.orpheus"));
    crate::CLOCK_FLOOR.store(0, Relaxed);
    let st = ss.status();
    let why = if failed || !closed { StopReason::CardError } else { why };
    set_ended(match why {
        StopReason::CardFull => RecEnd::CardFull,
        StopReason::CardError => RecEnd::CardError,
        _ => RecEnd::Saved,
    });
    reply(|w| {
        w.s(t!(b"rec saved "))
            .s(path.as_str().as_bytes())
            .s(t!(b" bytes="))
            .u(size)
            .s(t!(b" frames="))
            .u(st.frames)
            .s(t!(b" drops="))
            .u(u64::from(st.dropouts))
            .s(t!(b" dropped_frames="))
            .u(st.dropped_frames)
            .s(t!(b" lost_frames="))
            .u(st.lost_frames)
            .s(t!(b" ring_peak="))
            .u(u64::from(st.ring_peak))
            .s(t!(b" why="))
            .s(match why {
                StopReason::User => t!(b"stop"),
                StopReason::TimeLimit => t!(b"time"),
                StopReason::Split => t!(b"split"),
                StopReason::CardFull => t!(b"card-full"),
                StopReason::CardError => t!(b"card-error"),
            });
    });
    (why, pending)
}

/// Recording mode: from the first request until disarmed. Returns to the
/// card task's idle loop.
pub async fn run(vol: &mut Vol, arena: &mut [u8], first: Cmd) {
    let Some(mut b) = carve(arena) else {
        reply(|w| {
            w.s(t!(b"rec: no room"));
        });
        return;
    };
    let mut cmd = first;
    let mut armed: Option<RecSettings> = None;
    loop {
        cmd = match cmd {
            Cmd::Arm(s) => {
                armed = Some(s);
                meter(s, b.cap).await
            }
            Cmd::Start { s, fm_khz, dev } => {
                if s.source == Source::Fm && fm_khz == 0 {
                    set_ended(RecEnd::NoSource);
                    reply(|w| {
                        w.s(t!(b"rec: the radio is off (fm on first)"));
                    });
                } else if !adc::rate_supported(s.params.rate) {
                    set_ended(RecEnd::NoSource);
                } else {
                    let (mut why, mut next) = record(vol, &mut b, s, fm_khz, dev).await;
                    // Automatic split: the next file at once.
                    while why == StopReason::Split && next.is_none() {
                        (why, next) = record(vol, &mut b, s, fm_khz, dev).await;
                    }
                    if let Some(n) = next {
                        cmd = n;
                        continue;
                    }
                }
                match armed {
                    Some(a) if dev.is_none() && looked_at_lately() => Cmd::Arm(a),
                    _ => Cmd::Disarm,
                }
            }
            Cmd::Disarm => break,
            // Nothing to stop, pause or mark: wait for the next request.
            _ => {
                if !looked_at_lately() && armed.is_none() {
                    break;
                }
                REQ.receive().await
            }
        };
    }
    set_phase(RecPhase::Off);
    shared().meters.store(0xC4C4_C4C4, Relaxed);
}

// ------------------------------------------------------------- deleting

/// Delete a recording (Recorder › Recordings…, 05 §7.5): only a file in
/// `/Recordings`, with the write prefix moved there for the one remove.
pub async fn delete(vol: &mut Vol, f: FileRef) -> bool {
    // Run to completion in a frame of its own (`spin`, as the library's
    // sessions): the card task's future, which is `.bss`, does not hold
    // the walk of the tapes' folder (UI-5e).
    core::future::poll_fn(|cx| core::task::Poll::Ready(delete_now(vol, cx, f))).await
}

#[inline(never)]
fn delete_now(vol: &mut Vol, cx: &mut core::task::Context<'_>, f: FileRef) -> bool {
    use orpheus_index::card::spin;
    let dir = rec_dir();
    if dir == 0 {
        return false;
    }
    let mut e = DirEntry::new();
    if spin(cx, vol.open_locator(Locator { dir: f.dir, index: f.index }, &mut e)).is_err() || e.is_dir() {
        return false;
    }
    let file = orpheus_tape::name::FileName::of(e.name());
    // A recording in `/Recordings`, or a radio tape's song in its folder
    // under `/Recordings/Radio` (UI-5e).
    let mut p = orpheus_tape::name::Path::new();
    if f.dir == dir {
        p.push(name::FOLDER);
    } else {
        let Ok(mut c) = spin(cx, vol.open_dir(orpheus_tape::name::RADIO_DIR)) else { return false };
        let mut found = false;
        for _ in 0..1000 {
            match spin(cx, vol.read_dir(&mut c, &mut e)) {
                Ok(true) => {}
                _ => break,
            }
            if e.is_dir() && e.first_cluster() == f.dir {
                p.push(orpheus_tape::name::RADIO_DIR);
                p.push("/");
                p.push(e.name());
                found = true;
                break;
            }
        }
        if !found {
            return false;
        }
    }
    p.push("/");
    p.push(file.as_str());
    vol.set_write_prefix(Some(name::FOLDER));
    let ok = spin(cx, vol.remove(p.as_str())).is_ok() && spin(cx, vol.flush()).is_ok();
    vol.set_write_prefix(Some("/.orpheus"));
    if ok {
        // The library's journal (04 §6.4): it is gone before any rescan.
        let hash = orpheus_player::name_hash(file.as_str());
        let mut b = [0u8; orpheus_library::journal::FIXED];
        let n = orpheus_library::journal::Row::remove(Locator { dir: f.dir, index: f.index }, hash)
            .encode(&mut b);
        if let Ok(mut j) = spin(cx, vol.open(orpheus_library::journal::PATH, OpenMode::Create)) {
            j.set_position(j.size());
            let _ = spin(cx, vol.write(&mut j, &b[..n]));
            let _ = spin(cx, vol.close(j));
        }
    }
    ok
}

/// At mount: where `/Recordings` is (the UI's list).
pub async fn find_dir(vol: &mut Vol) {
    let mut e = DirEntry::new();
    let c = if vol.stat(name::FOLDER, &mut e).await.is_ok() && e.is_dir() { e.first_cluster() } else { 0 };
    let l = e.locator();
    shared().rec_ref_dir.store(if c == 0 { 0 } else { l.dir }, Relaxed);
    shared().rec_ref_index.store(l.index, Relaxed);
    shared().rec_dir.store(c, Relaxed);
}

/// `/Recordings`' own entry as `(parent cluster, entry index)`, when the
/// folder exists.
pub fn rec_entry() -> Option<(u32, u32)> {
    let s = shared();
    (s.rec_dir.load(Relaxed) != 0).then(|| (s.rec_ref_dir.load(Relaxed), s.rec_ref_index.load(Relaxed)))
}

// ------------------------------------------------------ developer channel

fn parse_u32(s: &str) -> Option<u32> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// `rec start|stop|status` from the developer channel (USB task, main
/// executor). `start` goes to the card task (music stops first); `stop`
/// asks it; `status` answers at once.
pub fn test_command(rest: &[u8]) -> bool {
    let text = core::str::from_utf8(rest).unwrap_or("");
    let mut words = text.split(' ').filter(|w| !w.is_empty());
    match words.next() {
        Some("start") => {
            let (Some(src), Some(fmt)) =
                (words.next().and_then(Source::parse), words.next().and_then(Format::parse))
            else {
                reply(|w| {
                    w.s(t!(b"usage: rec start <mic|line|fm> <wav|adpcm|flac> [secs] [sub-folder]"));
                });
                return true;
            };
            let mut secs = 0;
            let mut sub = None;
            for w in words {
                if let Some(n) = parse_u32(w) {
                    secs = n;
                } else if w.len() <= 24
                    && w.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                {
                    let mut b = [0u8; 24];
                    b[..w.len()].copy_from_slice(w.as_bytes());
                    sub = Some(Sub { len: w.len() as u8, b });
                } else {
                    reply(|w| {
                        w.s(t!(b"rec: the folder is a name of letters, digits, - and _"));
                    });
                    return true;
                }
            }
            let ch = src.channels();
            let s = RecSettings {
                source: src,
                params: Params { rate: 44_100, channels: ch, format: fmt, level: 1 },
                chain: orpheus_rec::chain::ChainConfig::default(),
                gain_db: 0,
                split_min: 0,
                monitor: false,
            };
            let fm_khz = crate::fm::with(|r| {
                let i = r.info();
                if matches!(i.phase, orpheus_fm::Phase::Playing) { i.khz } else { 0 }
            });
            // No playback while recording.
            crate::media::play(crate::media::PlayReq::Stop);
            crate::audio::request_stop();
            reply(|w| {
                w.s(t!(b"rec: starting"));
            });
            request(Cmd::Start { s, fm_khz, dev: Some((secs, sub)) })
        }
        Some("stop") => {
            if active() {
                reply(|w| {
                    w.s(t!(b"rec: stopping"));
                });
                request(Cmd::Stop)
            } else {
                reply(|w| {
                    w.s(t!(b"rec: not recording"));
                });
                true
            }
        }
        Some("status") => {
            // A developer meter (`rec meter`) runs while it is asked.
            if view().phase == RecPhase::Armed {
                keepalive();
            }
            status_reply();
            true
        }
        Some("meter") => {
            // `rec meter <mic|line|fm>` (AU-13b, suite `fm_level`): the
            // meters only, no file, as the Recorder app's ready screen;
            // they stop 3 s after the last `rec status`.
            let Some(src) = words.next().and_then(Source::parse) else {
                reply(|w| {
                    w.s(t!(b"usage: rec meter <mic|line|fm>"));
                });
                return true;
            };
            let s = RecSettings {
                source: src,
                params: Params { rate: 44_100, channels: src.channels(), format: Format::Wav, level: 1 },
                chain: orpheus_rec::chain::ChainConfig::default(),
                gain_db: 0,
                split_min: 0,
                monitor: false,
            };
            keepalive();
            reply(|w| {
                w.s(t!(b"rec: metering"));
            });
            request(Cmd::Arm(s))
        }
        Some("raw") => {
            raw_reply();
            true
        }
        Some("fm") => {
            // `rec fm A D I` (analogue index 0–15, digital step 0–59, AUX1
            // input resistor 0 120k … 3 6k), `rec fm off` (the front end
            // for the tuner's volume): from the next FM capture and at once
            // on a running one (gain measurements, AU-13b).
            let v: [Option<u32>; 3] = core::array::from_fn(|_| words.next().and_then(parse_u32));
            if let [Some(a), Some(d), Some(i)] = v {
                let (a, d, i) = (a.min(15), d.min(59), i.min(3));
                FM_OVR.store(OVR_ON | a | d << 8 | i << 16, Relaxed);
            } else {
                FM_OVR.store(0, Relaxed);
            }
            if CAP_RING.load(Relaxed) != 0 && (tape_on() || shared().kind.load(Relaxed) & 3 == 2) {
                // The capture's gain offset is not known here: 0 (the
                // developer recording's and the tape's).
                fm_front_end(crate::fm::tuner_volume(), 0);
            }
            reply(|w| {
                opts_text(w.s(t!(b"rec options (from the next start):")));
            });
            true
        }
        Some(c @ ("width" | "mic")) => {
            let (bit, on) = match (c, words.next()) {
                ("width", Some("32")) => (OPT_W32, Some(true)),
                ("width", Some("16")) => (OPT_W32, Some(false)),
                ("mic", Some("se")) => (OPT_MIC_SE, Some(true)),
                ("mic", Some("diff")) => (OPT_MIC_SE, Some(false)),
                (_, None) => (0, None),
                _ => {
                    reply(|w| {
                        w.s(t!(b"usage: rec width [16|32] | rec mic [diff|se]"));
                    });
                    return true;
                }
            };
            match on {
                Some(true) => OPTS.fetch_or(bit, Relaxed),
                Some(false) => OPTS.fetch_and(!bit, Relaxed),
                None => 0,
            };
            reply(|w| {
                opts_text(w.s(t!(b"rec options (from the next start):")));
            });
            true
        }
        _ => {
            reply(|w| {
                w.s(t!(b"rec start <mic|line|fm> <wav|adpcm|flac> [secs] [sub-folder] | rec stop | rec status | rec meter <mic|line|fm> | rec raw | rec width [16|32] | rec mic [diff|se] | rec fm A D I|off"));
            });
            true
        }
    }
}

/// ` width=16|32 mic=diff|se`.
fn opts_text(w: &mut crate::audio::Writer<'_>) {
    let o = OPTS.load(Relaxed);
    w.s(t!(b" width="))
        .s(if o & OPT_W32 != 0 { t!(b"32") } else { t!(b"16") })
        .s(t!(b" mic="))
        .s(if o & OPT_MIC_SE != 0 { t!(b"se") } else { t!(b"diff") });
    let f = FM_OVR.load(Relaxed);
    if f & OVR_ON != 0 {
        w.s(t!(b" fm="))
            .u(u64::from(f & 15))
            .s(b",")
            .u(u64::from((f >> 8) & 63))
            .s(b",")
            .u(u64::from((f >> 16) & 3));
    }
}

/// `rec raw` (U-AUD-12): while capturing, 16 words of the capture ring as
/// the DMA wrote them, the FIFO status and two words read from the FIFO
/// itself.
///
/// The words are the first 16 of the half the DMA is filling, read once
/// it is at least 64 bytes and at most 1 KiB short of that half's end, so
/// the reader has not touched them (it narrows 32-bit words in place when
/// the half is done). The two FIFO reads take two words from the
/// recording (a pair, so stereo keeps its L/R order).
fn raw_reply() {
    let r = CAP_RING.load(Relaxed);
    if r == 0 {
        reply(|w| {
            w.s(t!(b"rec raw: no capture running (rec start first)"));
        });
        return;
    }
    let base = (r & !3) as usize;
    let half = CAP_BYTES / 2;
    let mut left = 0;
    let mut pos = 0;
    let mut ok = false;
    for _ in 0..200_000 {
        left = dma::remaining_of(DMA_CH) as usize;
        pos = CAP_BYTES.saturating_sub(left);
        let into = pos % half;
        if (64..half - 1024).contains(&into) {
            ok = true;
            break;
        }
    }
    let at = (pos / half).min(1) * half;
    let mut words = [0u32; 16];
    for (i, v) in words.iter_mut().enumerate() {
        // SAFETY: `base` is the running capture's ring (the card task's
        // arena, a static), 4-aligned, `CAP_BYTES` long; `at + 64 ≤
        // CAP_BYTES`. A read only; the DMA writes elsewhere in it.
        *v = unsafe { core::ptr::read_volatile((base + at + 4 * i) as *const u32) };
    }
    let (sta, fifo) = adc::fifo_peek();
    reply(|w| {
        opts_text(w.s(t!(b"rec raw")));
        w.s(t!(b" ring=")).h(base as u32);
        w.s(t!(b" at=")).u(at as u64);
        w.s(t!(b" dma_left=")).u(left as u64);
        w.s(t!(b" settled=")).u(u64::from(ok));
        w.s(t!(b" fifosta=")).h(sta);
        w.s(t!(b" fifo=")).h(fifo[0]).s(b",").h(fifo[1]);
        w.s(t!(b" words="));
        for (i, v) in words.iter().enumerate() {
            if i > 0 {
                w.s(b" ");
            }
            w.h(*v);
        }
    });
}

/// `rec status`: state, level, written, drops, ring headroom.
pub fn status_reply() {
    let s = shared();
    let v = view();
    let kind = s.kind.load(Relaxed);
    let mut name = orpheus_ui::text::StrBuf::<40>::new();
    file_name(&mut name);
    let regs = adc::regs();
    reply(|w| {
        w.s(t!(b"rec "))
            .s(match v.phase {
                RecPhase::Off => t!(b"off"),
                RecPhase::Armed => t!(b"armed"),
                RecPhase::Recording => t!(b"recording"),
                RecPhase::Paused => t!(b"paused"),
                RecPhase::Waiting => t!(b"waiting"),
                RecPhase::Saving => t!(b"saving"),
            })
            .s(t!(b" src="))
            .s(match kind & 3 {
                1 => t!(b"line"),
                2 => t!(b"fm"),
                _ => t!(b"mic"),
            })
            .s(t!(b" fmt="))
            .s(match (kind >> 2) & 3 {
                1 => t!(b"adpcm"),
                2 => t!(b"flac"),
                _ => t!(b"wav"),
            })
            .s(t!(b" rate="))
            .u(u64::from(s.rate.load(Relaxed)))
            .s(t!(b" ch="))
            .u(u64::from(kind >> 4))
            .s(t!(b" ms="))
            .u(u64::from(v.elapsed_ms))
            .s(t!(b" level="))
            .i(i16::from(v.meters[0]))
            .s(b"/")
            .i(i16::from(v.meters[1]))
            .s(t!(b" peak="))
            .i(i16::from(v.meters[2]))
            .s(b"/")
            .i(i16::from(v.meters[3]))
            .s(t!(b" clip="))
            .u(u64::from(v.clip))
            .s(t!(b" written="))
            .u(u64::from(s.written.load(Relaxed)))
            .s(t!(b" produced="))
            .u(u64::from(s.produced.load(Relaxed)))
            .s(t!(b" drops="))
            .u(u64::from(v.dropouts))
            .s(t!(b" dropped_frames="))
            .u(u64::from(s.dropped_frames.load(Relaxed)))
            .s(t!(b" lost_frames="))
            .u(u64::from(s.lost_frames.load(Relaxed)))
            .s(t!(b" ring="))
            .u(u64::from(s.ring.load(Relaxed)))
            .s(t!(b" ring_peak="))
            .u(u64::from(s.ring_peak.load(Relaxed)))
            .s(t!(b" marks="))
            .u(u64::from(v.marks))
            .s(t!(b" fm="))
            .u(u64::from(v.fm_khz))
            .s(t!(b" file="))
            .s(name.as_str().as_bytes())
            .s(t!(b" adc="));
        for (i, r) in regs.iter().enumerate() {
            if i > 0 {
                w.s(b",");
            }
            w.h(*r);
        }
        w.s(t!(b" dma_events=")).u(u64::from(dma::events(DMA_CH)));
        opts_text(w);
    });
}
