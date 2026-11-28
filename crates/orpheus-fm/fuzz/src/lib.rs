//! Fuzz-target body of `orpheus-fm` (FM-2), shared by the cargo-fuzz
//! target in `fuzz_targets/` (nightly) and the stable replay of the
//! committed corpus (`tests/fuzz_corpus.rs`, every `cargo test`).
//!
//! [`fm_groups`] — arbitrary RDS group sequences with any error levels,
//! steered towards the groups the item decoder reads (2A/2B radio text,
//! 3A announcing RT+, RT+ groups in 11A/12A). Oracles: no panic; service
//! name and radio text within their lengths; the item's fields fit one
//! RadioText together; a field that changes is part of the radio text
//! shown at that moment (RT+ and patterns both cut names from it); the
//! generation changes only with `changed::ITEM`; an item is RT+ only
//! after RT+ was announced, and a pattern item only while it is not; the
//! slogan table holds at most its eight texts; every text converts to
//! UTF-8 whole characters only.

#![forbid(unsafe_code)]

use orpheus_fm::item::{ITEM_LEN, SLOGANS, Source, field};
use orpheus_fm::rds::{PS_LEN, RT_LEN, RTPLUS_AID, Rds, changed, to_utf8};

/// Group type codes (type × 2 + version) a steered record uses.
const STEER: [u16; 8] = [0, 4, 5, 6, 8, 22, 24, 1];

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    needle.is_empty() || hay.windows(needle.len()).any(|w| w == needle)
}

fn utf8_whole(raw: &[u8]) {
    for n in [0usize, 1, 2, 5, 200] {
        let mut out = vec![0u8; n];
        let w = to_utf8(raw, &mut out);
        assert!(w <= n);
        assert!(core::str::from_utf8(&out[..w]).is_ok(), "cut inside a character");
    }
}

/// Input: 9-byte records. Byte 0: bits 1–0 block A's error level, bits
/// 3–2 block B's; bit 4 steers: block B's group type from [`STEER`] (bits
/// 7–5), and a 3A then carries RT+'s id. Bytes 1–8: blocks A–D, big
/// endian. A record whose byte 0 is 0xFF resets the decoder (a tune).
pub fn fm_groups(data: &[u8]) {
    let mut r = Rds::new();
    for rec in data.chunks_exact(9).take(8192) {
        let k = rec[0];
        let w = |i: usize| u16::from_be_bytes([rec[1 + 2 * i], rec[2 + 2 * i]]);
        let (a, mut b, c, mut d) = (w(0), w(1), w(2), w(3));
        if k == 0xFF {
            let g = r.item().generation();
            r.reset();
            assert_ne!(r.item().generation(), g, "a tune is a new item");
            assert_eq!(r.item().source(), Source::None);
            assert!(!r.rtplus() && r.ps().is_empty() && r.rt().is_empty());
            continue;
        }
        if k & 0x10 != 0 {
            let code = STEER[usize::from(k >> 5)];
            b = (b & 0x07FF) | code << 11;
            if code == 6 {
                d = RTPLUS_AID;
            }
        }
        let before = *r.item();
        let ch = r.feed([a, b, c, d], k & 3, (k >> 2) & 3);
        let it = r.item();
        assert!(r.ps().len() <= PS_LEN && r.rt().len() <= RT_LEN);
        assert!(r.pty() < 32);
        let total: usize = (0..field::COUNT).map(|f| it.field(f).len()).sum();
        assert!(total <= ITEM_LEN, "the item's names outgrew one text");
        if it.generation() != before.generation() || it.running() != before.running() {
            assert_ne!(ch & changed::ITEM, 0, "an item change not reported");
        }
        match it.source() {
            Source::RtPlus => assert!(r.rtplus(), "RT+ item without RT+ announced"),
            Source::Pattern => assert!(!r.rtplus(), "a pattern item on an RT+ station"),
            Source::None => assert!(!it.named(), "names without an item"),
        }
        if ch & changed::ITEM != 0 && it.source() != Source::None {
            for f in 0..field::COUNT {
                let new = it.field(f);
                if new != before.field(f) || it.generation() != before.generation() {
                    assert!(contains(r.rt(), new), "field {f} {new:?} is not in the text {:?}", r.rt());
                }
            }
        }
        assert!(r.patterns().slogans() as usize <= SLOGANS);
        for f in 0..field::COUNT {
            utf8_whole(it.field(f));
        }
        utf8_whole(r.rt());
        utf8_whole(r.ps());
    }
}
