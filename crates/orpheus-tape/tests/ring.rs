//! The ring's writes stay bounded, also after a hole (the player's card
//! task spins for every card transfer: one long step is one long stall).

mod common;

use std::cell::RefCell;

use common::card::*;
use orpheus_fs::FsKind;
use orpheus_fs::host::block_on;
use orpheus_rec::Format;
use orpheus_rec::encoder::BUF_SAMPLES;
use orpheus_tape::deck::{Config, Deck};
use orpheus_tape::io::{Card, Stage};
use orpheus_tape::live::{CHUNK, Live};

struct VecStage(Vec<u8>);

impl Stage for VecStage {
    fn bytes(&self, at: usize, len: usize) -> &[u8] {
        &self.0[at..at + len]
    }
}

/// UI-5e's first WAV tape on the player (2026-11-28, `3c769519`): 140 s of
/// radio lost in holes, one ring step 59 s long (`tape: times
/// ring=…/58936`). A hole in the ring's first pass left the next chunk's
/// place beyond the file's end; `orpheus-fs` zero-fills such a gap in one
/// write call, one sector per device write (≈ 20 ms each on the test
/// card), so a hole of seconds took longer than itself to fill and opened
/// a longer one. Now the ring step fills the gap itself, at most the
/// scratch buffer per step, and the radio's own chunk follows.
#[test]
fn regress_tape_hole_in_the_first_pass_is_filled_in_bounded_steps() {
    let rate = 16_000;
    let mut cache = vec![orpheus_fs::CacheSlot::EMPTY; 16];
    let mut vol = mount(image(64, FsKind::Fat32), &mut cache);
    let cfg = Config { rate, format: Format::Wav, ..Config::default() };
    let want = Live::ring_frames_for(&cfg, 3);
    let (mut card, frames) =
        block_on(Card::start(&mut vol, Deck::new(cfg, Some(stamp())), want, vec![0i16; BUF_SAMPLES]))
            .map_err(|(e, _)| e)
            .unwrap();
    let stage_bytes = 2 * CHUNK;
    let live = RefCell::new(Live::new(cfg, stage_bytes, frames, 101_900));
    let mut stage = VecStage(vec![0u8; stage_bytes]);
    let mut zeros = vec![0u8; 4096];
    let mut block = vec![1000i16; 512 * 2];
    let mut capture = |live: &RefCell<Live>, stage: &mut VecStage, frames: u64| {
        for _ in 0..frames / 512 {
            live.borrow_mut().capture(&mut block, &mut |at, b| stage.0[at..at + b.len()].copy_from_slice(b));
        }
    };
    // Ten seconds while the card keeps up.
    let worst = std::cell::Cell::new(0u64);
    let step = |card: &mut Card<Vec<i16>>, vol: &mut Vol<'_>, stage: &VecStage, zeros: &mut [u8]| {
        let before = vol.device().writes;
        let wrote = block_on(card.ring_step(vol, &live, stage, zeros));
        worst.set(worst.get().max(vol.device().writes - before));
        wrote
    };
    for _ in 0..20 {
        capture(&live, &mut stage, u64::from(rate) / 2);
        while step(&mut card, &mut vol, &stage, &mut zeros) {}
    }
    let before_hole = worst.get();
    // Three seconds while the card does nothing: a hole.
    capture(&live, &mut stage, 3 * u64::from(rate));
    assert!(live.borrow().lost_frames() > 2 * u64::from(rate));
    // The card back: a second of radio at a time, the steps between.
    for _ in 0..20 {
        capture(&live, &mut stage, u64::from(rate) / 4);
        for _ in 0..64 {
            if !step(&mut card, &mut vol, &stage, &mut zeros) {
                break;
            }
        }
    }
    // Every step wrote at most a chunk or the scratch, plus the allocation
    // table when the file grows (up to 28 sectors on this small-cluster
    // image, as before the hole): the 3 s gap (384 sectors without the fix)
    // never in one.
    let bound = (CHUNK.max(zeros.len()) / 512) as u64 + 32;
    let worst = worst.get();
    assert!(
        worst <= bound,
        "a ring step wrote {worst} sectors (bound {bound}; before the hole {before_hole})"
    );
    // The radio after the hole reached the card: the stage drained.
    assert_eq!(live.borrow().stage_fill() % CHUNK as u64, live.borrow().stage_fill());
    assert!(live.borrow().view().on_card > 13 * u64::from(rate), "{:?}", live.borrow().view());
}
