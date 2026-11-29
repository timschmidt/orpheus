//! The radio's tape (WP UI-5e, 05 §7.3.1): a mode of the card task, next
//! to the recorder's (`rec`), running `orpheus_tape`'s live side and card
//! side over the ADC's FM capture.
//!
//! ```text
//! ADC (FM, stereo) ─DMA ch6─► capture ring 16 KiB ─► Live (AGC, levels, splitter, RDS) ─► stage
//! stage ─► /.orpheus/radio/tape.ring (chunks of 8 KiB, one sequential stream)
//! finished pieces ─► Deck (library: find_song) ─► extract + encode ─► /Recordings/Radio/<tape>/…
//! ```
//!
//! * Two futures joined, as the recorder's: the **capture** (each finished
//!   DMA half through `Live::capture`; the RDS item, the station's name and
//!   tuning read from the fm task's `Radio` at every half) and the **card
//!   loop** (`Card::step`: the ring's chunk first, then a step of the song
//!   being extracted, then the next finished piece). The capture never
//!   waits for the card; a stage the card could not empty in time leaves a
//!   hole (silence in the song, counted).
//! * Everything large lives in the card task's arena (idle while the tape
//!   runs: no playback): the capture ring, the stage, `Live` (≈ 5 KiB),
//!   `Card` (≈ 2.5 KiB), the encoder's block buffer, the read and output
//!   buffers. Nothing is added to `.bss`.
//! * What the UI shows goes through the recorder's shared block in SRAM3
//!   (`rec::Shared`, its `TAPE` flag): the two modes are exclusive.
//! * Requests come through `rec::REQ` (`Cmd::Tape`, `Pause`, `Resume`,
//!   `Stop`). The radio stopping (music, the Recorder, a USB personality)
//!   stops the tape; what is finished is kept.
//! * When the tape ends, the music library is updated (the scan merges the
//!   songs the journal holds) so the tape shows in Music as an album.

use core::cell::RefCell;

use embassy_futures::join::join;
use embassy_futures::select::{Either, select};
use embassy_sync::blocking_mutex::raw::NoopRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::Timer;
use orpheus_apps::services::{RecPhase, TapeNote};
use orpheus_fs::Volume;
use orpheus_index::card::Mode;
use orpheus_library::Song;
use orpheus_rec::encoder::{BUF_SAMPLES, MAX_BLOCK_BYTES};
use orpheus_tape::deck::{Deck, Note};
use orpheus_tape::io::{Card as TapeCard, Catalog, End, Stage, Work};
use orpheus_tape::live::{CHUNK, Live};
use orpheus_tape::split::{Rds, Source};
use yoton_bsp::card::Card;

use crate::audio::reply;
use crate::rec::{Capture, Cmd, REQ};

type Vol = Volume<'static, Card>;

macro_rules! t {
    ($s:literal) => {{
        static S: [u8; $s.len()] = *$s;
        let s: &'static [u8] = &S;
        s
    }};
}

/// As `t!`, as a `&str` (a plain literal would be resident: the log lines'
/// words took 68 B of SRAM0 and with them a 256-B step of the stack).
macro_rules! ts {
    ($s:literal) => {
        match core::str::from_utf8(t!($s)) {
            Ok(s) => s,
            Err(_) => "",
        }
    };
}

/// The stage in the arena.
struct ArenaStage {
    p: *mut u8,
    len: usize,
}

impl Stage for ArenaStage {
    fn bytes(&self, at: usize, len: usize) -> &[u8] {
        let n = len.min(self.len.saturating_sub(at));
        // SAFETY: `at..at + n` lies in the stage (a slice of the arena the
        // tape owns); it is a range `Live::next_write` handed out, which
        // the capture does not write until it is `written`.
        unsafe { core::slice::from_raw_parts(self.p.add(at), n) }
    }
}

/// The library and its journal (`orpheus_library::find_song`).
struct Lib {
    lib: Option<orpheus_library::Library>,
}

impl Catalog<'static, Card> for Lib {
    fn has_library(&self) -> bool {
        self.lib.is_some()
    }

    async fn find(&mut self, vol: &mut Vol, artist: &str, title: &str) -> Option<Song> {
        let lib = self.lib;
        let f = |io: &crate::media::Io<'_, '_>| {
            orpheus_library::find_song(lib.as_ref(), &mut io.store(), artist, title).ok().flatten()
        };
        match lib {
            Some(l) => crate::library::with_lib(vol, &l, f).await,
            None => crate::library::with_lib_io(vol, Mode::Read, f).await,
        }
    }
}

fn utf8<'a>(raw: &[u8], b: &'a mut [u8; 128]) -> &'a str {
    let n = orpheus_fm::rds::to_utf8(raw, b);
    core::str::from_utf8(b.get(..n).unwrap_or(&[])).unwrap_or("").trim()
}

/// The radio's state for the live side: its station, name and item (the
/// fm task's copy, `fm::TAPE_VIEW`); whether the radio still plays.
#[inline(never)]
fn feed_radio(live: &mut Live, view: *const crate::fm::TapeView, khz: &mut u32, hash: &mut [u32; 2]) -> bool {
    // SAFETY: the tape's place for the view (`run` set it up and clears
    // the pointer before the arena is reused); read under the critical
    // section the fm task writes it under.
    let v = critical_section::with(|_| unsafe { *view });
    if v.khz != *khz && v.khz != 0 {
        *khz = v.khz;
        live.station(v.khz);
    }
    let ps = &v.ps[..usize::from(v.ps_len).min(8)];
    let h = fnv(fnv(FNV0, ps), &[v.pty]);
    let mut b = [0u8; 128];
    if h != hash[0] {
        hash[0] = h;
        live.station_info(utf8(ps, &mut b), v.pty);
    }
    let it = &v.item;
    // The item only when it changed (the splitter's `rds` is the same for
    // the same item; converting and copying both names at every half was
    // a tenth of the tape's time on the player, 2026-11-28).
    let h = fnv(
        fnv(fnv(FNV0, &[it.generation(), u8::from(it.running()), it.source() as u8]), it.title()),
        it.performer(),
    );
    if h == hash[1] {
        return v.on;
    }
    hash[1] = h;
    let mut a = [0u8; 128];
    let source = match it.source() {
        orpheus_fm::item::Source::RtPlus => Source::RtPlus,
        orpheus_fm::item::Source::Pattern => Source::Pattern,
        orpheus_fm::item::Source::None => Source::None,
    };
    live.rds(&Rds {
        generation: it.generation(),
        running: it.running(),
        source,
        title: utf8(it.title(), &mut b),
        artist: utf8(it.performer(), &mut a),
    });
    v.on
}

const FNV0: u32 = 0x811C_9DC5;

/// FNV-1a over `bytes`, from `h`.
fn fnv(h: u32, bytes: &[u8]) -> u32 {
    bytes.iter().fold(h, |h, &b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193))
}

/// "Artist – Title" of the song being taped (empty while RDS names none).
fn song_text(live: &Live, out: &mut orpheus_ui::text::StrBuf<40>) {
    out.clear();
    if let Some((a, t, song)) = live.split.current()
        && song
        && !(a.is_empty() && t.is_empty())
    {
        if !a.is_empty() {
            out.push_str_or_ellipsis(a);
            out.push_str(" – ");
        }
        out.push_str_or_ellipsis(t);
    }
}

// ------------------------------------------------------------ futures

/// Bytes of the arena for the tape's futures: its own (`run`), the
/// capture's, the card loop's, and one at a time of the card side's small
/// steps (`orpheus_tape::io::Card::{ring,extract,look,open}_step`). A
/// future lives where it is written (`place`, built in place) and is
/// polled in a frame of its own (`poll_at`): neither its state nor its
/// construction goes through the card task's storage (`.bss`) or the
/// stack (an earlier version had a 14.7 KB frame in the idle loop).
///
/// Measured in the firmware (2026-11-28, `llvm-dwarfdump` of the
/// `{async_fn_env#0}` types): `run` 648 B, capture 200 B, card loop
/// 168 B; the largest leaf `finish_step` 3,672 B (then `open_step` 3,568,
/// `look_step` 3,168, `start_in` 2,896). `in_slot` refuses to build a
/// future larger than its slot.
const RUN: usize = 1024;
const CAPTURE: usize = 512;
const LOOP: usize = 512;
const LEAF: usize = 4 * 1024;
const FUTURES: usize = RUN + CAPTURE + LOOP + LEAF;
const _: () = assert!(FUTURES % SLOT_ALIGN == 0 && RUN % SLOT_ALIGN == 0 && CAPTURE % SLOT_ALIGN == 0);
const _: () = assert!(LOOP % SLOT_ALIGN == 0);

/// Alignment of every slot.
const SLOT_ALIGN: usize = 8;

/// A region of the arena, `N` bytes aligned to [`SLOT_ALIGN`], for one
/// future at a time.
#[derive(Clone, Copy)]
struct Slot<const N: usize> {
    p: *mut u8,
}

/// The tape's slots.
#[derive(Clone, Copy)]
struct Slots {
    run: Slot<RUN>,
    capture: Slot<CAPTURE>,
    card_loop: Slot<LOOP>,
    leaf: Slot<LEAF>,
}

/// Write the future where it lives (a function of its own: the future is
/// built straight into `p`).
#[inline(never)]
fn place<F>(p: *mut F, make: impl FnOnce() -> F) {
    // SAFETY: the caller's: `p` is aligned and has room for an `F`.
    unsafe { p.write(make()) };
}

/// Poll the future at `p` in a frame of its own.
#[inline(never)]
fn poll_at<F: core::future::Future>(
    p: *mut F,
    cx: &mut core::task::Context<'_>,
) -> core::task::Poll<F::Output> {
    // SAFETY: the future `in_slot` wrote at `p` and never moves until it
    // is dropped there.
    unsafe { core::pin::Pin::new_unchecked(&mut *p) }.poll(cx)
}

/// Run the future `make` builds inside `slot`.
///
/// That it fits is checked when the firmware is built, for the firmware's
/// own future sizes (they depend on the target and the opt-level, so a
/// host build does not show them): UI-5e's first run on the player
/// (2026-11-28) ended every tape at its first chunk because the ring
/// step's future was 6,408 B against a 4 KiB slot, a check made only at
/// run time (`regress_tape_step_futures_fit_the_arena_slot` keeps the
/// host's side of it).
async fn in_slot<const N: usize, F: core::future::Future>(
    slot: Slot<N>,
    make: impl FnOnce() -> F,
) -> F::Output {
    const {
        assert!(
            core::mem::size_of::<F>() <= N && core::mem::align_of::<F>() <= SLOT_ALIGN,
            "a tape future does not fit its arena slot (fw/firmware/src/tape.rs RUN/CAPTURE/LOOP/LEAF)"
        );
    }
    // SAFETY: the slot is `N` bytes aligned to `SLOT_ALIGN` (`run_in_arena`)
    // and an `F` fits (checked above, at compile time); the slot is the
    // caller's for this whole call, so the future stays where it is
    // written until it is dropped below.
    let p = slot.p.cast::<F>();
    place(p, make);
    let out = core::future::poll_fn(|cx| poll_at(p, cx)).await;
    // SAFETY: done; nothing refers to it any more.
    unsafe { core::ptr::drop_in_place(p) };
    out
}

/// The tape, its future in the arena (not in the card task's storage, which
/// is `.bss`). Returns to the card task's idle loop.
pub async fn run_in_arena(
    vol: &mut Vol,
    arena: &mut [u8],
    srv: &mut crate::media::Server,
    cfg: orpheus_tape::Config,
    khz: u32,
) {
    // The slots at the arena's end, aligned (`FUTURES` is a multiple of
    // `SLOT_ALIGN`).
    let end_pad = (arena.as_ptr() as usize + arena.len()) % SLOT_ALIGN;
    let Some(split) = arena.len().checked_sub(FUTURES + end_pad) else {
        crate::rec::tape_note(TapeNote::CardError, "");
        return;
    };
    let (main, futs) = arena.split_at_mut(split);
    let base = futs.as_mut_ptr();
    // SAFETY: four disjoint regions of `futs` (which this call owns), each
    // aligned to `SLOT_ALIGN` and as long as its type says.
    let slots = unsafe {
        Slots {
            run: Slot { p: base },
            capture: Slot { p: base.add(RUN) },
            card_loop: Slot { p: base.add(RUN + CAPTURE) },
            leaf: Slot { p: base.add(RUN + CAPTURE + LOOP) },
        }
    };
    in_slot(slots.run, || run(vol, main, srv, cfg, khz, slots)).await;
}

// ------------------------------------------------------------ the tape

/// Read buffer of the extraction (PCM read from the ring at a time).
const READ: usize = 4 * 1024;
/// The stage: at least two chunks, the rest of the arena when there is
/// more.
const STAGE_MIN: usize = 2 * CHUNK;

type TCard = TapeCard<&'static mut [i16]>;

/// The arena, cut up for the tape.
struct Bufs {
    cap: *mut u8,
    stage: *mut u8,
    stage_len: usize,
    /// Bytes of the arena past the stage (less than a chunk).
    spare: usize,
    live: *mut Live,
    card: *mut Option<TCard>,
    view: *mut crate::fm::TapeView,
    times: *mut Times,
    enc: &'static mut [i16],
    read: &'static mut [u8],
    out: &'static mut [u8],
}

fn carve(arena: &mut [u8]) -> Option<Bufs> {
    type C = Option<TCard>;
    let base = arena.as_mut_ptr();
    let len = arena.len();
    let align = |o: usize, a: usize| (o + a - 1) & !(a - 1);
    let cap = align(base.align_offset(4), 4);
    let enc = align(cap + crate::rec::CAP_BYTES, 4);
    let read = enc + BUF_SAMPLES * 2;
    let out = read + READ;
    let live = align(out + MAX_BLOCK_BYTES, core::mem::align_of::<Live>().max(8));
    let card = align(live + core::mem::size_of::<Live>(), core::mem::align_of::<C>().max(8));
    let view = align(card + core::mem::size_of::<C>(), core::mem::align_of::<crate::fm::TapeView>().max(4));
    let times =
        align(view + core::mem::size_of::<crate::fm::TapeView>(), core::mem::align_of::<Times>().max(4));
    let stage = align(times + core::mem::size_of::<Times>(), 4);
    let stage_len = len.checked_sub(stage)? / CHUNK * CHUNK;
    if stage_len < STAGE_MIN {
        return None;
    }
    // SAFETY: disjoint, aligned pieces of `arena`, which the card task does
    // not touch otherwise while the tape runs; 'static because the arena is
    // a static (the pieces are dropped before `run` returns).
    unsafe {
        Some(Bufs {
            cap: base.add(cap),
            stage: base.add(stage),
            stage_len,
            spare: len - stage - stage_len,
            live: base.add(live).cast(),
            card: base.add(card).cast(),
            view: base.add(view).cast(),
            times: base.add(times).cast(),
            enc: core::slice::from_raw_parts_mut(base.add(enc).cast::<i16>(), BUF_SAMPLES),
            read: core::slice::from_raw_parts_mut(base.add(read), READ),
            out: core::slice::from_raw_parts_mut(base.add(out), MAX_BLOCK_BYTES),
        })
    }
}

/// The tape: from `Cmd::Tape` until it is over (stopped, card full, tape
/// full, the radio off).
async fn run(
    vol: &mut Vol,
    arena: &mut [u8],
    srv: &mut crate::media::Server,
    cfg: orpheus_tape::Config,
    khz0: u32,
    slots: Slots,
) {
    let Some(b) = carve(arena) else {
        crate::rec::tape_note(TapeNote::CardError, "");
        reply(|w| {
            w.s(t!(b"tape: no room"));
        });
        return;
    };
    if khz0 == 0 || !atj2157_hal::adc::rate_supported(cfg.rate) {
        crate::rec::tape_note(TapeNote::NoCard, "");
        return;
    }
    // SAFETY: an aligned slot for it (`carve`), the tape's until the
    // pointer is cleared below.
    unsafe { b.times.write(Times::new()) };
    TIMES.store(b.times, core::sync::atomic::Ordering::Release);
    crate::rec::tape_begin(khz0);
    crate::rec::tape_set_phase(RecPhase::Waiting);
    let when = crate::rec::stamp();
    crate::rec::fs_time(vol);
    let want = Live::ring_frames_for(&cfg, cfg.buffer_min);
    // SAFETY: `card` is an aligned slot in the arena for exactly this type
    // (`carve`), written here and emptied before `run` returns.
    let card_slot = unsafe {
        b.card.write(None);
        &mut *b.card
    };
    let enc: &'static mut [i16] = b.enc;
    let started =
        in_slot(slots.leaf, || TCard::start_in(card_slot, vol, Deck::new(cfg, when), want, enc)).await;
    let frames = match started {
        Ok(frames) => frames,
        Err((e, _)) => {
            let mut l = atj2157_hal::log::LineBuf::new();
            l.push_str(ts!(b"tape: cannot start: "))
                .push_str(end_name(e))
                .push_str(ts!(b" want="))
                .push_u32(want as u32);
            l.emit();
            crate::rec::tape_note(if e == End::CardFull { TapeNote::CardFull } else { TapeNote::NoCard }, "");
            crate::rec::tape_end();
            reply(|w| {
                w.s(t!(b"tape: cannot start (card)"));
            });
            return;
        }
    };
    place(b.live, || Live::new(cfg, b.stage_len, frames, khz0));
    // The radio's state, copied in by the fm task from now on.
    // SAFETY: an aligned slot for it (`carve`), the tape's until the
    // pointer is cleared below.
    unsafe { b.view.write(crate::fm::TapeView::new(khz0)) };
    critical_section::with(|_| crate::fm::TAPE_VIEW.store(b.view, core::sync::atomic::Ordering::Relaxed));
    // SAFETY: written just above; the arena's, for this call.
    let live = RefCell::new(unsafe { &mut *b.live });
    let stage = ArenaStage { p: b.stage, len: b.stage_len };
    let mut cat = Lib { lib: srv.lib.lib };
    crate::CLOCK_FLOOR.fetch_max(1, core::sync::atomic::Ordering::Relaxed);
    crate::rec::tape_set_phase(RecPhase::Recording);
    let wake: Signal<NoopRawMutex, ()> = Signal::new();
    let end = {
        let view = b.view.cast_const();
        let capture = in_slot(slots.capture, || {
            capture(&live, b.cap, b.stage, b.stage_len, cfg.rate, khz0, view, &wake)
        });
        let card_loop = in_slot(slots.card_loop, || {
            card_loop(card_slot, vol, &live, &stage, &mut cat, b.read, b.out, slots.leaf, &wake)
        });
        join(capture, card_loop).await.1
    };
    critical_section::with(|_| {
        crate::fm::TAPE_VIEW.store(core::ptr::null_mut(), core::sync::atomic::Ordering::Relaxed);
    });
    let lost = live.borrow().lost_frames();
    let saved = card_slot.as_ref().map_or(0, |c| c.deck.counts.saved);
    let fail = card_slot.as_ref().and_then(|c| c.fail).map_or(ts!(b"-"), fail_name);
    log_end(end, frames, (b.stage_len, b.spare), &live.borrow(), saved, fail);
    log_times();
    TIMES.store(core::ptr::null_mut(), core::sync::atomic::Ordering::Release);
    if let Some(card) = card_slot.as_mut() {
        let _ = in_slot(slots.leaf, || card.shut(vol)).await;
    }
    *card_slot = None;
    // SAFETY: the `Live` written above; nothing refers to it any more.
    unsafe { core::ptr::drop_in_place(b.live) };
    crate::CLOCK_FLOOR.store(0, core::sync::atomic::Ordering::Relaxed);
    match end {
        End::CardFull => crate::rec::tape_note(TapeNote::CardFull, ""),
        End::CardError => crate::rec::tape_note(TapeNote::CardError, ""),
        End::TapeFull => crate::rec::tape_note(TapeNote::Full, ""),
        End::Stopped => {}
    }
    crate::rec::tape_end();
    // The library learns the tape (the scan merges its journal).
    crate::library::rebuild(srv);
    reply(|w| {
        w.s(t!(b"tape ended saved="))
            .u(u64::from(saved))
            .s(t!(b" lost_frames="))
            .u(lost)
            .s(t!(b" why="))
            .s(end_name(end).as_bytes());
    });
}

fn end_name(e: End) -> &'static str {
    match e {
        End::Stopped => ts!(b"stop"),
        End::CardFull => ts!(b"card-full"),
        End::CardError => ts!(b"card-error"),
        End::TapeFull => ts!(b"tape-full"),
    }
}

/// The tape's end in the log: why, songs saved, the ring (frames) and the
/// stage (bytes; the arena's bytes left past it), frames lost, the ring's
/// failed writes.
#[inline(never)]
fn log_end(end: End, frames: u64, (stage, spare): (usize, usize), live: &Live, saved: u16, fail: &str) {
    let mut l = atj2157_hal::log::LineBuf::new();
    l.push_str(ts!(b"tape: end "))
        .push_str(end_name(end))
        .push_str(ts!(b" saved="))
        .push_u32(u32::from(saved))
        .push_str(ts!(b" ring="))
        .push_u32(frames as u32)
        .push_str(ts!(b" stage="))
        .push_u32(stage as u32)
        .push_str(ts!(b"+"))
        .push_u32(spare as u32)
        .push_str(ts!(b" lost="))
        .push_u32(live.lost_frames() as u32)
        .push_str(ts!(b" werr="))
        .push_u32(live.write_errors())
        .push_str(ts!(b" qlost="))
        .push_u32(live.split.overflow)
        .push_str(ts!(b" fail="))
        .push_str(fail);
    l.emit();
}

/// The capture: each finished DMA half into the live side, the radio's
/// state with it; the requests (pause, stop).
#[allow(clippy::too_many_arguments)]
async fn capture(
    live: &RefCell<&mut Live>,
    ring: *mut u8,
    stage_p: *mut u8,
    stage_len: usize,
    rate: u32,
    khz0: u32,
    view: *const crate::fm::TapeView,
    wake: &Signal<NoopRawMutex, ()>,
) {
    let rs = crate::rec::fm_settings(rate);
    let mut cap = Capture::start(&rs, ring).await;
    let mut khz = khz0;
    let mut hash = [0u32; 2];
    let mut shown = orpheus_ui::text::StrBuf::<40>::new();
    loop {
        match select(cap.next(), REQ.receive()).await {
            Either::First((half, _lost)) => {
                let t0 = embassy_time::Instant::now();
                let stop =
                    capture_half(live, half, stage_p, stage_len, view, &mut khz, &mut hash, &mut shown);
                count(K_CAPTURE, t0);
                if stop {
                    break;
                }
            }
            Either::Second(c) => {
                let mut l = live.borrow_mut();
                match c {
                    Cmd::Pause => {
                        l.pause(true);
                        crate::rec::tape_set_phase(RecPhase::Paused);
                    }
                    Cmd::Resume => {
                        l.pause(false);
                        crate::rec::tape_set_phase(RecPhase::Recording);
                    }
                    Cmd::Stop | Cmd::Disarm => {
                        l.stop();
                        break;
                    }
                    _ => {}
                }
            }
        }
        wake.signal(());
    }
    cap.stop();
    crate::rec::tape_set_phase(RecPhase::Saving);
    wake.signal(());
}

/// One captured half; whether the tape is stopping.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn capture_half(
    live: &RefCell<&mut Live>,
    half: &mut [i16],
    stage_p: *mut u8,
    stage_len: usize,
    view: *const crate::fm::TapeView,
    khz: &mut u32,
    hash: &mut [u32; 2],
    shown: &mut orpheus_ui::text::StrBuf<40>,
) -> bool {
    let mut l = live.borrow_mut();
    let on = feed_radio(&mut l, view, khz, hash);
    let mut put = |at: usize, bytes: &[u8]| {
        let n = bytes.len().min(stage_len.saturating_sub(at));
        // SAFETY: `at..at + n` is a free part of the stage (`Live::capture`
        // never writes over bytes not yet written to the card).
        unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), stage_p.add(at), n) };
    };
    l.capture(half, &mut put);
    crate::rec::tape_elapsed(l.elapsed_ms());
    let mut song = orpheus_ui::text::StrBuf::<40>::new();
    song_text(&l, &mut song);
    if song.as_str() != shown.as_str() {
        *shown = song;
        crate::rec::tape_song(shown.as_str());
    }
    if !on {
        // The radio stopped (music, the Recorder, USB): the tape with it.
        l.stop();
    }
    l.stopping()
}

// ------------------------------------------------------------ step times

const K_RING: usize = 0;
const K_EXTRACT: usize = 1;
const K_FINISH: usize = 2;
const K_ABORT: usize = 3;
const K_LOOK: usize = 4;
const K_OPEN: usize = 5;
const K_BEGIN: usize = 6;
const K_CAPTURE: usize = 7;
const KINDS: usize = 8;

/// Per kind of work (the card loop's steps, wall time including what the
/// capture does meanwhile; the capture's halves, CPU time): how many, µs in
/// all, the longest. `tape steps`, and the log when the tape ends. In the
/// tape's arena (`TIMES` points at it while the tape runs: 96 B of `.bss`
/// were the stack margin's, `xtask stack --check`).
struct Times {
    n: [core::sync::atomic::AtomicU32; KINDS],
    us: [core::sync::atomic::AtomicU32; KINDS],
    max: [core::sync::atomic::AtomicU32; KINDS],
}

impl Times {
    const fn new() -> Times {
        Times {
            n: [const { core::sync::atomic::AtomicU32::new(0) }; KINDS],
            us: [const { core::sync::atomic::AtomicU32::new(0) }; KINDS],
            max: [const { core::sync::atomic::AtomicU32::new(0) }; KINDS],
        }
    }
}

static TIMES: core::sync::atomic::AtomicPtr<Times> =
    core::sync::atomic::AtomicPtr::new(core::ptr::null_mut());

fn times() -> Option<&'static Times> {
    // SAFETY: set by `run` to its `Times` in the arena and cleared before
    // the arena is used for anything else; only atomics are read.
    unsafe { TIMES.load(core::sync::atomic::Ordering::Acquire).as_ref() }
}

#[inline(never)]
fn count(k: usize, t0: embassy_time::Instant) {
    use core::sync::atomic::Ordering::Relaxed;
    let us = t0.elapsed().as_micros().min(u64::from(u32::MAX)) as u32;
    let Some(t) = times() else { return };
    if let (Some(n), Some(s), Some(m)) = (t.n.get(k), t.us.get(k), t.max.get(k)) {
        n.fetch_add(1, Relaxed);
        s.fetch_add(us, Relaxed);
        m.fetch_max(us, Relaxed);
    }
}

fn kind_name(k: usize) -> &'static str {
    match k {
        K_RING => ts!(b"ring"),
        K_EXTRACT => ts!(b"extract"),
        K_FINISH => ts!(b"finish"),
        K_ABORT => ts!(b"abort"),
        K_LOOK => ts!(b"look"),
        K_OPEN => ts!(b"open"),
        K_BEGIN => ts!(b"begin"),
        _ => ts!(b"cap"),
    }
}

fn fail_name(f: orpheus_tape::io::Fail) -> &'static str {
    match f {
        orpheus_tape::io::Fail::RingWrite => ts!(b"ring-write"),
        orpheus_tape::io::Fail::RingRead => ts!(b"ring-read"),
        orpheus_tape::io::Fail::SongWrite => ts!(b"song-write"),
    }
}

fn why_name(w: orpheus_tape::deck::Why) -> &'static str {
    use orpheus_tape::deck::Why;
    match w {
        Why::Short => ts!(b"short"),
        Why::Talk => ts!(b"talk"),
        Why::Paused => ts!(b"paused"),
        Why::Partial => ts!(b"partial"),
        Why::Unsure => ts!(b"unsure"),
        Why::Lost => ts!(b"lost"),
        Why::Already => ts!(b"already"),
        Why::TapeFull => ts!(b"tape-full"),
    }
}

/// `name=count/total ms/longest ms` of kind `k` (nothing when it never ran).
fn push_times(k: usize, mut s: impl FnMut(&str), mut u: impl FnMut(u32)) {
    use core::sync::atomic::Ordering::Relaxed;
    let Some(t) = times() else { return };
    let name = kind_name(k);
    let (Some(n), Some(us), Some(m)) = (t.n.get(k), t.us.get(k), t.max.get(k)) else {
        return;
    };
    let n = n.load(Relaxed);
    if n == 0 {
        return;
    }
    s(ts!(b" "));
    s(name);
    s(ts!(b"="));
    u(n);
    s(ts!(b"/"));
    u(us.load(Relaxed) / 1000);
    s(ts!(b"/"));
    u(m.load(Relaxed) / 1000);
}

/// The step times in the log (two lines).
#[inline(never)]
fn log_times() {
    for ks in [[K_RING, K_EXTRACT, K_FINISH, K_CAPTURE], [K_ABORT, K_LOOK, K_OPEN, K_BEGIN]] {
        let mut l = atj2157_hal::log::LineBuf::new();
        l.push_str(ts!(b"tape: times"));
        for k in ks {
            let l = core::cell::RefCell::new(&mut l);
            push_times(
                k,
                |s| {
                    l.borrow_mut().push_str(s);
                },
                |v| {
                    l.borrow_mut().push_u32(v);
                },
            );
        }
        l.emit();
    }
}

/// The card loop: one small step of the card side at a time, each future
/// in the leaf slot.
#[allow(clippy::too_many_arguments)]
async fn card_loop(
    card_slot: &mut Option<TCard>,
    vol: &mut Vol,
    live: &RefCell<&mut Live>,
    stage: &ArenaStage,
    cat: &mut Lib,
    read: &mut [u8],
    out: &mut [u8],
    leaf: Slot<LEAF>,
    wake: &Signal<NoopRawMutex, ()>,
) -> End {
    let Some(card) = card_slot.as_mut() else { return End::CardError };
    let mut looks = 0;
    loop {
        let (fill, lost) = {
            let l = live.borrow();
            (l.stage_fill() as u32, l.lost_frames())
        };
        crate::rec::tape_stats(fill, lost, card.song_bytes);
        let work = card.work(live);
        let t0 = embassy_time::Instant::now();
        match work {
            Work::Ring => {
                in_slot(leaf, || card.ring_step(vol, live, stage, read)).await;
            }
            Work::Extract => in_slot(leaf, || card.extract_step(vol, live, read, out)).await,
            Work::Finish => in_slot(leaf, || card.finish_step(vol, out, read)).await,
            Work::Abort => in_slot(leaf, || card.abort_step(vol)).await,
            Work::Look => in_slot(leaf, || card.look_step(vol, live, cat)).await,
            Work::Open => in_slot(leaf, || card.open_step(vol, live)).await,
            Work::Begin => in_slot(leaf, || card.begin_step(vol, read)).await,
            Work::Idle => {
                let _ = select(wake.wait(), Timer::after_millis(50)).await;
            }
            Work::Finished(e) => break e,
        }
        let kind = match work {
            Work::Ring => Some(K_RING),
            Work::Extract => Some(K_EXTRACT),
            Work::Finish => Some(K_FINISH),
            Work::Abort => Some(K_ABORT),
            Work::Look => Some(K_LOOK),
            Work::Open => Some(K_OPEN),
            Work::Begin => Some(K_BEGIN),
            Work::Idle | Work::Finished(_) => None,
        };
        if let Some(k) = kind {
            count(k, t0);
        }
        if card.deck.looks != looks {
            looks = card.deck.looks;
            log_piece(&card.deck);
        }
        while let Some(t) = card.deck.take_note() {
            notify(&t, card);
        }
        embassy_futures::yield_now().await;
    }
}

/// A piece the deck looked at, in the log: `tape: piece song 213450 ms
/// [start] [end] [unsure] kept|drop=why` (the splitter's results on air).
#[inline(never)]
fn log_piece(deck: &Deck) {
    let Some(p) = deck.looked else { return };
    let mut l = atj2157_hal::log::LineBuf::new();
    l.push_str(ts!(b"tape: piece "))
        .push_str(match p.kind {
            orpheus_tape::split::Kind::Song => "song ",
            orpheus_tape::split::Kind::Talk => "talk ",
            orpheus_tape::split::Kind::Unnamed => "unnamed ",
        })
        .push_u32(p.ms.min(u64::from(u32::MAX)) as u32)
        .push_str(ts!(b" ms"));
    if p.missed_start {
        l.push_str(ts!(b" missed-start"));
    }
    if p.missed_end {
        l.push_str(ts!(b" missed-end"));
    }
    if !p.confident {
        l.push_str(ts!(b" unsure"));
    }
    match p.dropped {
        Some(w) => l.push_str(ts!(b" drop=")).push_str(why_name(w)),
        None => l.push_str(ts!(b" kept")),
    };
    l.emit();
}

/// A note of the deck to the UI (with the song it is about).
#[inline(never)]
fn notify(t: &orpheus_tape::deck::Told, card: &TCard) {
    let n = match t.note {
        Note::Saved => {
            crate::rec::tape_saved(card.deck.counts.saved, card.deck.side().0);
            return;
        }
        Note::Already => TapeNote::Already,
        Note::Replaced => TapeNote::Replaced,
        Note::Lost => TapeNote::Lost,
        Note::Turned => TapeNote::Turned,
        Note::Full => TapeNote::Full,
        Note::TapeOnly => TapeNote::TapeOnly,
        Note::CardFull => TapeNote::CardFull,
        Note::CardError => TapeNote::CardError,
    };
    let mut s = orpheus_ui::text::StrBuf::<40>::new();
    if !t.artist.is_empty() {
        s.push_str_or_ellipsis(t.artist.as_str());
        s.push_str(" – ");
    }
    s.push_str_or_ellipsis(t.title.as_str());
    crate::rec::tape_note(n, s.as_str());
    crate::rec::tape_saved(card.deck.counts.saved, card.deck.side().0);
}

// ------------------------------------------------------ developer channel

/// `tape start [wav|adpcm|flac] [16000|44100|48000] [buffer min]
/// [everything]` (the radio must play; `everything` keeps the talk too,
/// AU-13b: a tape's level checked while a station names no songs; the
/// rest are the defaults: songs only, partial songs off, C90, normal
/// search), `tape stop`, `tape pause`, `tape resume`,
/// `tape status`.
pub fn test_command(rest: &[u8]) {
    let text = core::str::from_utf8(rest).unwrap_or("");
    let mut words = text.split(' ').filter(|w| !w.is_empty());
    let c = match words.next() {
        Some("start") => {
            let mut cfg = orpheus_tape::Config::default();
            for w in words {
                if let Some(f) = orpheus_rec::Format::parse(w) {
                    cfg.format = f;
                } else if w == "everything" {
                    cfg.keep = orpheus_tape::Keep::Everything;
                } else if let Ok(n) = w.parse::<u32>() {
                    if n >= 8_000 {
                        cfg.rate = n;
                    } else {
                        cfg.buffer_min = n.clamp(2, 60);
                    }
                }
            }
            let khz = crate::fm::with(|r| {
                let i = r.info();
                if matches!(i.phase, orpheus_fm::Phase::Playing) { i.khz } else { 0 }
            });
            Some(Cmd::Tape(cfg, khz))
        }
        Some("stop") => Some(Cmd::Stop),
        Some("pause") => Some(Cmd::Pause),
        Some("resume") => Some(Cmd::Resume),
        Some("status") => {
            crate::rec::tape_status();
            None
        }
        Some("steps") => {
            reply(|w| {
                w.s(t!(b"tape steps (n/ms/max ms):"));
                for k in 0..KINDS {
                    let w = core::cell::RefCell::new(&mut *w);
                    push_times(
                        k,
                        |s| {
                            w.borrow_mut().s(s.as_bytes());
                        },
                        |v| {
                            w.borrow_mut().u(u64::from(v));
                        },
                    );
                }
            });
            None
        }
        _ => {
            reply(|w| {
                w.s(t!(b"tape start [wav|adpcm|flac] [rate] [buffer min] | tape stop | tape pause | tape resume | tape status"));
            });
            None
        }
    };
    if let Some(c) = c {
        let ok = crate::rec::request(c);
        reply(|w| {
            w.s(if ok { t!(b"tape: asked") } else { t!(b"tape: busy") });
        });
    }
}
