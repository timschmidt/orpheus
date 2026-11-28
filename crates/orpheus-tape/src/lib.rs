//! Radio mixtapes without hardware (WP UI-5e, 05 §7.3.1, 04 §5.3): the
//! cassette deck in the Radio app.
//!
//! ```text
//! ADC ─► [AGC] ─┬─► stage (RAM) ─► /.orpheus/radio/tape.ring (PCM ring on the card)
//!               └─► 20 ms levels ─┐                          │
//! RDS item (FM-2) ────────────────┴► Splitter ─► pieces ─► Deck (rules, library) ─► extraction
//!                                                         └► /Recordings/Radio/<tape>/NN Artist - Title.ext
//! ```
//!
//! * [`live`]: what runs on every captured block — the AGC, the window
//!   levels ([`level`]), the [`split::Splitter`], the stage that feeds the
//!   ring file.
//! * [`split`]: songs from RDS (RT+ or RadioText patterns), each end moved
//!   to the quietest stretch within the search windows; stations without
//!   RDS cut at quiet gaps; parts of long pieces.
//! * [`deck`]: what is kept (songs, everything, partial songs), one copy
//!   of each song against the library (`orpheus_library::find_song`),
//!   names and numbers, sides of C60/C90/C120, what the user is told.
//! * [`io`]: the card side, async over `orpheus-fs` for the firmware and
//!   the simulator alike: ring writes first, then the extraction and
//!   encoding of a finished song (the encoders of `orpheus-rec`), its tags
//!   ([`tags`]), the tape's `Tape.m3u8` and the library's journal.
//! * [`name`]: folder and file names; [`text`]: fixed strings.
//!
//! `no_std`, no allocation, no `unsafe`: every buffer is the caller's.

#![no_std]
#![forbid(unsafe_code)]

#[cfg(test)]
extern crate std;

pub mod deck;
pub mod io;
pub mod level;
pub mod live;
pub mod name;
pub mod split;
pub mod tags;
pub mod text;

pub use deck::{Config, Deck, Keep, Length, Note};
pub use io::{Activity, Card, Catalog, End, Stage};
pub use live::Live;
pub use split::{Piece, Rds, Search, Source};
