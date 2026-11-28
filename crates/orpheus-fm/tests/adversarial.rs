//! Adversarial radio data (VER-3, 07 §3.7): RDS groups arrive over the
//! air from any transmitter (or noise the tuner's error flags miss), and
//! the preset list is read back from the settings store. Any group
//! sequence keeps the service name and radio text within their lengths
//! and the clock plausible; text converts to UTF-8 into any buffer whole
//! characters only; a preset list of any bytes loads only plausible
//! entries. The item on air (FM-2): hostile RT+ tags (past the text, over
//! each other, toggling every group), any RadioText through the pattern
//! parser, and the fuzz target's seeds swept through its body
//! (`fuzz/src/lib.rs`, whose oracles hold here too).

#[path = "../../../tests/adversarial.rs"]
mod adversarial;
#[path = "../fuzz/src/lib.rs"]
#[allow(dead_code)]
mod bodies;

use adversarial::{config, seeds, sweep};
use orpheus_fm::item::{ITEM_LEN, Item, Patterns, parse};
use orpheus_fm::presets::{BYTES, MAX, NAME, Presets};
use orpheus_fm::rds::{PS_LEN, RT_LEN, Rds, group_0a, group_2a, group_3a, group_4a, group_rtplus, to_utf8};
use proptest::prelude::*;

/// Head bytes swept for `fm_groups` (seven records).
const HEAD_FM_GROUPS: usize = 63;

#[test]
fn fm_groups_seeds_swept() {
    for (name, s) in seeds("fm_groups") {
        eprintln!("{name}");
        sweep(&s, 0, HEAD_FM_GROUPS, bodies::fm_groups);
    }
}

fn item_len(i: &Item) -> usize {
    i.title().len() + i.artist().len() + i.album().len() + i.band().len()
}

/// RT+ tags at every start and length (past the end, overlapping, the
/// whole text), toggling and not, over a 64-character text and a short
/// one: the names stay inside the text and within the item's room.
#[test]
fn hostile_rtplus_tags() {
    let mut long = [b'w'; RT_LEN];
    for i in (0..RT_LEN).step_by(5) {
        long[i] = b' ';
    }
    let mut short = [b' '; RT_LEN];
    short[..3].copy_from_slice(b"a b");
    short[3] = 0x0D;
    for (k, text) in [long, short].iter().enumerate() {
        let mut r = Rds::new();
        r.feed(group_3a(7, 22), 0, 0);
        let mut n = 0u32;
        for start in (0..64u8).step_by(3) {
            for len in [1u8, 2, 5, 31, 32, 33, 63, 64] {
                for ct in [1u8, 2, 4, 9, 0, 63] {
                    n += 1;
                    let toggle = n % 7 == 0;
                    for _ in 0..2 {
                        r.feed(
                            group_rtplus(
                                7,
                                22,
                                toggle,
                                n % 3 != 0,
                                (ct, start, len),
                                (4, start / 2, len / 2),
                            ),
                            0,
                            0,
                        );
                        r.feed(group_0a(7, (n % 4) as u8, b"X       "), 0, 0);
                    }
                    for seg in 0..16 {
                        r.feed(group_2a(7, seg, false, text), 0, 0);
                    }
                    let it = r.item();
                    assert!(item_len(it) <= ITEM_LEN, "text {k}");
                    let shown = r.rt();
                    for f in [it.title(), it.artist(), it.album(), it.band()] {
                        assert!(f.is_empty() || shown.windows(f.len()).any(|w| w == f), "text {k}: {f:?}");
                    }
                }
            }
        }
    }
}

proptest! {
    #![proptest_config(config("fm-item", 256))]

    /// Any bytes through the fuzz body (its oracles).
    #[test]
    fn any_group_bytes(data in prop::collection::vec(any::<u8>(), 0..2000)) {
        bodies::fm_groups(&data);
    }

    /// Any RadioText: the parser's ranges lie inside it and are not empty;
    /// the patterns keep their bounds.
    #[test]
    fn any_radio_text(texts in prop::collection::vec(prop::collection::vec(any::<u8>(), 0..70), 1..40)) {
        let mut pat = Patterns::new();
        let mut item = Item::new();
        for t in &texts {
            if let Some(p) = parse(t) {
                prop_assert!(p.artist.start < p.artist.end && p.artist.end <= t.len());
                prop_assert!(p.title.start < p.title.end && p.title.end <= t.len());
            }
            pat.on_text(t, &mut item);
            prop_assert!(item_len(&item) <= ITEM_LEN);
            prop_assert!(pat.slogans() <= 8);
        }
    }
}

fn check(r: &Rds) {
    assert!(r.ps().len() <= PS_LEN);
    assert!(r.rt().len() <= RT_LEN);
    if let Some(t) = r.clock() {
        // MJD limits: after 1970, before the 17-bit MJD runs out.
        assert!(t < (1 << 17) * 86_400);
    }
    for n in [0usize, 1, 2, 3, 7, 200] {
        let mut out = vec![0u8; n];
        let w = to_utf8(r.rt(), &mut out);
        assert!(w <= n);
        assert!(core::str::from_utf8(&out[..w]).is_ok(), "cut inside a character");
        let w = to_utf8(r.ps(), &mut out);
        assert!(core::str::from_utf8(&out[..w]).is_ok());
    }
}

#[test]
fn hostile_groups() {
    let mut r = Rds::default();
    // Every group type and version with extreme payloads.
    for b in (0..=0xFFFFu16).step_by(97) {
        for (c, d) in [(0u16, 0u16), (0xFFFF, 0xFFFF), (0x0D0D, 0x0D0D), (0x8080, 0xFFFE)] {
            for bler in [0u8, 1, 2, 3, 0xFF] {
                r.feed([0x1234, b, c, d], bler, bler & 1);
                check(&r);
            }
        }
    }
    // The station changing every group, the text A/B flag flipping every
    // segment, clock groups at every edge.
    for i in 0..4000u32 {
        let pi = if i % 3 == 0 { 0x1234 } else { (i as u16).wrapping_mul(7919) };
        r.feed(group_0a(pi, (i % 4) as u8, b"\xFF\x0D\x00 \x7FABC"), 0, 0);
        r.feed(group_2a(pi, (i % 16) as u8, i % 2 == 0, &[0xFF; RT_LEN]), 0, 0);
        r.feed(group_4a(pi, u64::from(i) * 86_400 * 4000, (i % 48) as i8 - 24), 0, 0);
        r.feed(group_4a(pi, u64::MAX, i8::MIN), 0, 0);
        check(&r);
    }
    r.reset();
    check(&r);
}

#[test]
fn preset_list_of_any_bytes() {
    for fill in [0x00u8, 0x01, 0x7F, 0xFF] {
        for n in [0usize, 1, 2, 3, BYTES - 1, BYTES] {
            let mut p = Presets::new();
            p.raw_mut().fill(fill);
            p.raw_mut()[0] = 1;
            p.raw_mut()[1] = fill;
            p.loaded(n);
            assert!(p.len() <= MAX);
            for i in 0..=MAX {
                if let Some(e) = p.get(i) {
                    assert!((64_000..=108_000).contains(&e.khz) && e.name().len() <= NAME);
                }
            }
        }
    }
}

proptest! {
    #![proptest_config(config("fm-rds-groups", 256))]

    /// Any groups with any error levels.
    #[test]
    fn any_groups(groups in prop::collection::vec((prop::array::uniform4(any::<u16>()), 0u8..4, 0u8..4), 0..300)) {
        let mut r = Rds::default();
        for (g, a, b) in groups {
            r.feed(g, a, b);
            check(&r);
        }
    }

    /// Any preset bytes.
    #[test]
    fn any_presets(data in prop::collection::vec(any::<u8>(), BYTES), n in 0usize..=BYTES) {
        let mut p = Presets::new();
        p.raw_mut().copy_from_slice(&data);
        p.loaded(n);
        prop_assert!(p.len() <= MAX);
        for i in 0..p.len() {
            let e = p.get(i).unwrap();
            prop_assert!((64_000..=108_000).contains(&e.khz) && e.name().len() <= NAME);
        }
        let _ = p.neighbour(87_500, true);
        let _ = p.find(100_000);
        prop_assert!(p.save(99_900, b"x").is_some() || p.len() == MAX);
    }
}
