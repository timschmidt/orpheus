//! The card side's step futures stay small (the firmware builds each one in
//! a 4 KiB slot of the card task's arena; `fw/firmware/src/tape.rs` checks
//! that at compile time for its own build).

mod common;

use std::cell::RefCell;

use common::card::*;
use orpheus_fs::FsKind;
use orpheus_fs::host::block_on;
use orpheus_rec::encoder::{BUF_SAMPLES, MAX_BLOCK_BYTES};
use orpheus_tape::deck::{Config, Deck};
use orpheus_tape::io::{Card, READ_BYTES, Stage};
use orpheus_tape::live::Live;

struct VecStage(Vec<u8>);

impl Stage for VecStage {
    fn bytes(&self, at: usize, len: usize) -> &[u8] {
        &self.0[at..at + len]
    }
}

/// The host's bound for one step future. The firmware's slot is 4 KiB on a
/// 32-bit target at opt-level "z"/"s"; the host build (64-bit pointers,
/// debug) measured 5–15 % larger (2026-11-28: finish 4,008 B here, 3,672 B
/// in the firmware), so 4.5 KiB here keeps the same rule: no step awaits
/// another step or holds a copy of the extraction.
const HOST_STEP_MAX: usize = 4608;

/// UI-5e's first run on the player (2026-11-28, main `f519c6a5`): `tape
/// start` ended at once with `why=card-error` and an empty
/// `/.orpheus/radio/tape.ring`. The ring step's future (6,408 B in the
/// firmware: it awaited the card-full abort, which held the extraction by
/// value) did not fit its 4 KiB arena slot, nor did `shut`'s (6,352 B) or
/// the extraction step's (10,464 B: the song's end and abort inline, the
/// extraction moved into the future). Now each is a step of its own
/// (`Work::Finish`, `Work::Abort`) working on the extraction in place.
#[test]
fn regress_tape_step_futures_fit_the_arena_slot() {
    let mut cache = vec![orpheus_fs::CacheSlot::EMPTY; 16];
    let mut vol = mount(image(64, FsKind::Fat32), &mut cache);
    let cfg = Config::default();
    let deck = Deck::new(cfg, Some(stamp()));
    let want = Live::ring_frames_for(&cfg, 2);
    let (mut card, frames) =
        block_on(Card::start(&mut vol, deck, want, vec![0i16; BUF_SAMPLES])).map_err(|(e, _)| e).unwrap();
    let live = RefCell::new(Live::new(cfg, 32 * 1024, frames, 101_900));
    let stage = VecStage(vec![0u8; 32 * 1024]);
    let mut cat = Lib::default();
    let mut read = vec![0u8; READ_BYTES];
    let mut out = vec![0u8; MAX_BLOCK_BYTES];
    // One future at a time (each borrows the card side).
    let ring = size_of_val(&card.ring_step(&mut vol, &live, &stage, &mut read));
    let extract = size_of_val(&card.extract_step(&mut vol, &live, &mut read, &mut out));
    let finish = size_of_val(&card.finish_step(&mut vol, &mut out, &mut read));
    let abort = size_of_val(&card.abort_step(&mut vol));
    let look = size_of_val(&card.look_step(&mut vol, &live, &mut cat));
    let open = size_of_val(&card.open_step(&mut vol, &live));
    let begin = size_of_val(&card.begin_step(&mut vol, &mut read));
    let shut = size_of_val(&card.shut(&mut vol));
    let sizes = [
        ("ring", ring),
        ("extract", extract),
        ("finish", finish),
        ("abort", abort),
        ("look", look),
        ("open", open),
        ("begin", begin),
        ("shut", shut),
    ];
    println!("{sizes:?}");
    for (what, n) in sizes {
        assert!(n <= HOST_STEP_MAX, "the {what} step's future is {n} B (bound {HOST_STEP_MAX} B)");
    }
}
