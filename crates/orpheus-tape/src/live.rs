//! The live side of the tape: what runs on every captured block (05
//! §7.3.1 "Buffer on the card").
//!
//! ```text
//! ADC ─► [AGC] ─► Meter ─► Splitter (with RDS) ─► finished pieces
//!            └──► stage (RAM) ─► ring file on the card (one sequential stream)
//! ```
//!
//! * The stage is the caller's RAM (index arithmetic only here): captured
//!   PCM is copied in ([`Live::capture`]'s sink) and handed to the card
//!   loop in chunks of [`CHUNK`] ([`Live::next_write`]); the ring file
//!   offset of frame `f` is `(f mod ring frames) × 4`, so the ring wraps
//!   on chunk boundaries and every write is whole sectors.
//! * The ring holds the last [`Live::ring_frames`] frames: a piece is
//!   extracted while its frames are still there ([`RingView::holds`]).
//! * When the card falls behind for longer than the stage lasts, the new
//!   audio is the one lost (until the stage has drained): a **hole** the
//!   extraction reads as silence, counted ([`Live::lost_frames`]); the
//!   radio itself never glitches.

use orpheus_rec::chain::{Chain, ChainConfig};

use crate::deck::{CHANNELS, Config};
use crate::level::Meter;
use crate::split::{Piece, Rds, Splitter};

/// Card write size of the ring (and the stage's unit).
pub const CHUNK: usize = 8 * 1024;
/// Frames per chunk.
pub const CHUNK_FRAMES: u64 = (CHUNK / (2 * CHANNELS as usize)) as u64;
/// Holes remembered.
pub const HOLES: usize = 4;

/// A write of the stage to the ring file.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Write {
    /// Offset in the stage and length.
    pub at: usize,
    pub len: usize,
    /// Offset in the ring file.
    pub file_at: u64,
}

/// What the ring file holds now (for the extraction).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct RingView {
    /// Frames on the card: `[on_card − frames, on_card)`.
    pub on_card: u64,
    pub frames: u64,
    /// Ranges of frames never written (the card was too slow).
    pub holes: [(u64, u64); HOLES],
}

impl RingView {
    /// Oldest frame still in the ring.
    #[must_use]
    pub fn oldest(&self) -> u64 {
        self.on_card.saturating_sub(self.frames)
    }

    /// Frames `from..to` can be read now.
    #[must_use]
    pub fn holds(&self, from: u64, to: u64) -> bool {
        from >= self.oldest() && to <= self.on_card
    }

    /// Ring file offset of frame `f`.
    #[must_use]
    pub fn offset(&self, f: u64) -> u64 {
        (f % self.frames.max(1)) * 2 * u64::from(CHANNELS)
    }

    /// The part of `from..to` that lies in a hole (frames relative to
    /// `from`), if any.
    #[must_use]
    pub fn hole_in(&self, from: u64, to: u64) -> Option<(u64, u64)> {
        self.holes.iter().find_map(|&(a, b)| {
            let (s, e) = (a.max(from), b.min(to));
            (s < e).then(|| (s - from, e - from))
        })
    }
}

/// The live state: about 6 KiB (the splitter's history and queue).
#[derive(Clone, Debug)]
pub struct Live {
    pub cfg: Config,
    chain: Chain,
    meter: Meter,
    pub split: Splitter,
    stage_cap: u64,
    ring_frames: u64,
    /// Frames captured (the tape's clock).
    captured: u64,
    /// Bytes put into the stage, and written from it.
    staged: u64,
    written: u64,
    /// The frame the next write starts with.
    write_frame: u64,
    in_flight: Option<Write>,
    /// The stage overflowed: frames are dropped until it has drained.
    overflow: bool,
    holes: [(u64, u64); HOLES],
    next_hole: usize,
    lost: u64,
    /// Frames captured while not paused (the tape counter).
    taped: u64,
    paused: bool,
    stopping: bool,
    failed_writes: u8,
    write_errors: u32,
}

impl Live {
    /// `stage_bytes`: the stage's size (a multiple of [`CHUNK`], at least
    /// two); `ring_frames`: the ring's (a multiple of [`CHUNK_FRAMES`]).
    #[must_use]
    pub fn new(cfg: Config, stage_bytes: usize, ring_frames: u64, khz: u32) -> Live {
        let ring_ms = cfg.ms(ring_frames);
        let chain = ChainConfig { lowcut: false, agc: cfg.agc, vox_db: 0 };
        Live {
            cfg,
            chain: Chain::new(chain, cfg.rate, CHANNELS),
            meter: Meter::new(cfg.rate, CHANNELS),
            split: Splitter::new(crate::split::Config::new(cfg.rate, cfg.search, ring_ms), khz),
            stage_cap: (stage_bytes / CHUNK * CHUNK) as u64,
            ring_frames: ring_frames / CHUNK_FRAMES * CHUNK_FRAMES,
            captured: 0,
            staged: 0,
            written: 0,
            write_frame: 0,
            in_flight: None,
            overflow: false,
            holes: [(0, 0); HOLES],
            next_hole: 0,
            lost: 0,
            taped: 0,
            paused: false,
            stopping: false,
            failed_writes: 0,
            write_errors: 0,
        }
    }

    /// The ring's length in frames for `minutes` at the tape's rate.
    #[must_use]
    pub fn ring_frames_for(cfg: &Config, minutes: u32) -> u64 {
        cfg.frames(u64::from(minutes) * 60_000) / CHUNK_FRAMES * CHUNK_FRAMES
    }

    #[must_use]
    pub fn ring_frames(&self) -> u64 {
        self.ring_frames
    }

    #[must_use]
    pub fn captured(&self) -> u64 {
        self.captured
    }

    /// The tape counter (ms recorded, pauses not counted).
    #[must_use]
    pub fn elapsed_ms(&self) -> u64 {
        self.cfg.ms(self.taped)
    }

    #[must_use]
    pub fn lost_frames(&self) -> u64 {
        self.lost
    }

    #[must_use]
    pub fn write_errors(&self) -> u32 {
        self.write_errors
    }

    /// Stage fill (bytes).
    #[must_use]
    pub fn stage_fill(&self) -> u64 {
        self.staged - self.written
    }

    #[must_use]
    pub fn paused(&self) -> bool {
        self.paused
    }

    /// A captured block (interleaved stereo, processed in place: the AGC
    /// when it is on). `put(at, bytes)` copies bytes into the stage at
    /// `at` (never across its end, never over bytes not yet written).
    pub fn capture(&mut self, pcm: &mut [i16], put: &mut impl FnMut(usize, &[u8])) {
        if self.stopping {
            return;
        }
        self.chain.process(pcm);
        let split = &mut self.split;
        self.meter.push(pcm, |l| split.level(l));
        let fb = u64::from(self.cfg.frame_bytes());
        let n = pcm.len() as u64 / u64::from(CHANNELS);
        let c = self.captured;
        self.captured += n;
        if !self.paused {
            self.taped += n;
        }
        if self.overflow {
            if self.staged == self.written && self.in_flight.is_none() {
                self.overflow = false;
                self.write_frame = c;
                if let Some(h) = self.holes.get_mut((self.next_hole + HOLES - 1) % HOLES) {
                    h.1 = c;
                }
            } else {
                self.lost += n;
                return;
            }
        }
        if self.stage_fill() + n * fb > self.stage_cap {
            self.overflow = true;
            self.lost += n;
            self.holes[self.next_hole] = (c, u64::MAX);
            self.next_hole = (self.next_hole + 1) % HOLES;
            return;
        }
        let mut b = [0u8; 512];
        for chunk in pcm.chunks(256) {
            for (d, s) in b.chunks_exact_mut(2).zip(chunk) {
                d.copy_from_slice(&s.to_le_bytes());
            }
            let mut bytes = &b[..chunk.len() * 2];
            while !bytes.is_empty() {
                let at = (self.staged % self.stage_cap) as usize;
                let k = bytes.len().min(self.stage_cap as usize - at);
                put(at, &bytes[..k]);
                self.staged += k as u64;
                bytes = &bytes[k..];
            }
        }
    }

    /// The RDS item now.
    pub fn rds(&mut self, r: &Rds<'_>) {
        self.split.rds(r);
    }

    /// The station's name and programme type.
    pub fn station_info(&mut self, ps: &str, pty: u8) {
        self.split.station_info(ps, pty);
    }

    /// Tuned to another station.
    pub fn station(&mut self, khz: u32) {
        self.split.station(khz);
    }

    pub fn pause(&mut self, on: bool) {
        self.paused = on;
        self.split.pause(on);
    }

    /// Stop capturing: the piece in progress ends, the stage is flushed.
    pub fn stop(&mut self) {
        if !self.stopping {
            self.stopping = true;
            self.split.stop();
        }
    }

    #[must_use]
    pub fn stopping(&self) -> bool {
        self.stopping
    }

    /// A write of the stage is due ([`Live::next_write`] would hand one
    /// out).
    #[must_use]
    pub fn write_due(&self) -> bool {
        let pending = self.stage_fill();
        self.in_flight.is_none()
            && self.ring_frames > 0
            && pending > 0
            && (pending >= CHUNK as u64 || self.stopping)
    }

    /// A finished piece waits ([`Live::pop`] would hand it out).
    #[must_use]
    pub fn piece_ready(&self) -> bool {
        self.split.ready()
    }

    /// The next write of the stage to the ring file: a whole chunk, or
    /// the rest when stopping.
    pub fn next_write(&mut self) -> Option<Write> {
        if self.in_flight.is_some() || self.ring_frames == 0 {
            return None;
        }
        let pending = self.stage_fill();
        if pending == 0 || (pending < CHUNK as u64 && !self.stopping) {
            return None;
        }
        let fb = u64::from(self.cfg.frame_bytes());
        let at = self.written % self.stage_cap;
        let to_ring_end = (self.ring_frames - self.write_frame % self.ring_frames) * fb;
        let len = pending.min(CHUNK as u64).min(self.stage_cap - at).min(to_ring_end);
        let w =
            Write { at: at as usize, len: len as usize, file_at: (self.write_frame % self.ring_frames) * fb };
        self.in_flight = Some(w);
        Some(w)
    }

    /// The write handed out by [`Live::next_write`] is done. Three failures
    /// in a row stop the tape (the caller sees [`Live::failed`]).
    pub fn written(&mut self, ok: bool) {
        let Some(w) = self.in_flight.take() else { return };
        if ok {
            self.failed_writes = 0;
        } else {
            self.failed_writes += 1;
            self.write_errors += 1;
            if self.failed_writes < 3 {
                // Try again.
                return;
            }
            self.stop();
        }
        self.written += w.len as u64;
        self.write_frame += w.len as u64 / u64::from(self.cfg.frame_bytes());
    }

    /// The write handed out by [`Live::next_write`] was not made (the card
    /// side wrote something else first): it is handed out again.
    pub fn put_back(&mut self) {
        self.in_flight = None;
    }

    /// Writing the ring failed three times running.
    #[must_use]
    pub fn failed(&self) -> bool {
        self.failed_writes >= 3
    }

    /// Everything staged is on the card (after a stop).
    #[must_use]
    pub fn drained(&self) -> bool {
        self.stage_fill() == 0 && self.in_flight.is_none()
    }

    #[must_use]
    pub fn view(&self) -> RingView {
        RingView { on_card: self.write_frame, frames: self.ring_frames, holes: self.holes }
    }

    /// The next finished piece.
    pub fn pop(&mut self) -> Option<Piece> {
        self.split.pop()
    }
}
