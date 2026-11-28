//! The fuzz target's committed corpus and regression inputs, replayed on
//! stable through the body the cargo-fuzz target runs (FM-2); and the seed
//! inputs (`ORPHEUS_WRITE_SEEDS=1 cargo test -p orpheus-fm --test
//! fuzz_corpus seeds` rewrites `tests/fuzz-corpus/fm_groups/seed-*`).

#[path = "../fuzz/src/lib.rs"]
mod bodies;
#[path = "../../../tests/replay.rs"]
mod replay;

use orpheus_fm::rds::{RT_LEN, group_0a, group_2a, group_2b, group_3a, group_4a, group_rtplus};

#[test]
fn fm_groups_corpus() {
    replay::replay("fm_groups", bodies::fm_groups);
}

/// A record: error levels and the four blocks.
fn rec(out: &mut Vec<u8>, g: [u16; 4], bler_a: u8, bler_b: u8) {
    out.push((bler_a & 3) | (bler_b & 3) << 2);
    for w in g {
        out.extend(w.to_be_bytes());
    }
}

fn rt64(s: &[u8]) -> [u8; RT_LEN] {
    let mut b = [b' '; RT_LEN];
    b[..s.len()].copy_from_slice(s);
    if s.len() < RT_LEN {
        b[s.len()] = 0x0D;
    }
    b
}

fn text(out: &mut Vec<u8>, pi: u16, s: &[u8], ab: bool, passes: usize) {
    let t = rt64(s);
    for p in 0..passes {
        for seg in 0..(s.len() + 1).min(RT_LEN).div_ceil(4) {
            rec(out, group_2a(pi, seg as u8, ab, &t), 0, 0);
            rec(out, group_0a(pi, ((seg + p) % 4) as u8, b"RADIO X "), 0, 0);
        }
    }
}

#[test]
fn seeds() {
    let pi = 0xD3C1;
    let mut v = Vec::new();
    // An RT+ station: 3A, the tags in 11A, two songs (toggle with an A/B
    // flip), then talk (not running) and a tune.
    let mut a = Vec::new();
    rec(&mut a, group_3a(pi, 22), 0, 0);
    for (toggle, ab, artist, title) in
        [(false, false, "Queen", "Innuendo"), (true, true, "Moby", "Porcelain")]
    {
        let s = format!("Now: {artist} - {title}");
        let tags = ((4, 5, artist.len() as u8), (1, 8 + artist.len() as u8, title.len() as u8));
        for _ in 0..2 {
            rec(&mut a, group_rtplus(pi, 22, toggle, true, tags.0, tags.1), 0, 0);
            text(&mut a, pi, s.as_bytes(), ab, 1);
        }
    }
    rec(&mut a, group_rtplus(pi, 22, false, false, (0, 0, 0), (0, 0, 0)), 0, 0);
    a.push(0xFF);
    a.extend([0; 8]);
    v.push(("rtplus-station".to_string(), a));
    // A station without RT+: songs alternating with a slogan.
    let mut b = Vec::new();
    let mut ab = false;
    for song in [&b"Queen - Innuendo"[..], b"Hello by Adele", b"NOW: Blur - Song 2"] {
        for s in [song, b"Radio X - Your number one hit station"] {
            ab = !ab;
            text(&mut b, pi, s, ab, 2);
        }
    }
    v.push(("pattern-station".to_string(), b));
    // A 2B text with RT+ in 12A, a clock time, lost groups and a new PI.
    let mut c = Vec::new();
    rec(&mut c, group_3a(pi, 24), 0, 0);
    let mut t = [b' '; RT_LEN / 2];
    t[..19].copy_from_slice(b"ABBA - Waterloo    ");
    for p in 0..3 {
        rec(&mut c, group_rtplus(pi, 24, false, true, (4, 0, 4), (1, 7, 8)), 0, if p == 1 { 2 } else { 0 });
        for seg in 0..16 {
            rec(&mut c, group_2b(pi, seg, false, &t), 0, if seg == 3 { 3 } else { 0 });
        }
        rec(&mut c, group_4a(pi, 1_795_595_400 + 60 * p as u64, 2), 0, 0);
    }
    rec(&mut c, group_0a(0x1234, 0, b"OTHER   "), 0, 0);
    v.push(("rtplus-2b-errors".to_string(), c));
    for (_, d) in &v {
        bodies::fm_groups(d);
    }
    replay::write_seeds("fm_groups", &v);
}
