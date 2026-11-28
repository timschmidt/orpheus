//! Radio › Recording settings… → the tape (VER-13 differential tests for
//! the context `radio-tape` of `tests/settings/effects.toml`): each
//! setting through `Config::from_settings`, the same tape with the value
//! under test and with the default; the oracle differs as declared, the
//! rest stays equal.

mod common;

use common::card::*;
use common::*;
use orpheus_apps::services::SettingsService;
use orpheus_apps::settings::{SettingId, SettingsCache, id};
use orpheus_fs::FsKind;
use orpheus_tape::deck::{Deck, Plan};
use orpheus_tape::split::{Kind, Piece};
use orpheus_tape::{Config, io::End};

struct Set(SettingsCache);

impl SettingsService for Set {
    fn setting(&self, id: SettingId) -> i16 {
        self.0.get(id)
    }
    fn set_setting(&mut self, id: SettingId, value: i16) {
        self.0.set(id, value);
    }
    fn factory_reset(&mut self) {}
}

/// The tape's settings with `k` at `v` (16 kHz unless `k` is Quality:
/// the tests' images are small).
fn cfg_with(k: SettingId, v: i16) -> Config {
    let mut s = Set(SettingsCache::new());
    if k != id::TAPE_QUALITY {
        s.set_setting(id::TAPE_QUALITY, 0);
    }
    s.set_setting(k, v);
    Config::from_settings(&s)
}

fn default_of(k: SettingId) -> i16 {
    orpheus_apps::settings::def(k).unwrap().default
}

/// What a tape left on the card: per file (name, rate, channels, the
/// encoded size bucket), the playlist.
#[derive(Debug, PartialEq)]
struct Files {
    names: Vec<String>,
    rates: Vec<(u32, u8)>,
    loudness: Vec<u64>,
    m3u: String,
}

fn files_of(vol: &mut Vol<'_>) -> Files {
    let dir = "/Recordings/Radio/2026-11-28 TEST FM (FM 101.90)";
    let mut names = Vec::new();
    let mut rates = Vec::new();
    let mut loudness = Vec::new();
    let mut m3u = String::new();
    for (n, _) in list(vol, dir) {
        let bytes = read_file(vol, &format!("{dir}/{n}"));
        if n.ends_with(".m3u8") {
            m3u = String::from_utf8_lossy(&bytes).into_owned();
            continue;
        }
        // Rate and channels from the header (WAV `fmt `, FLAC STREAMINFO).
        let (rate, ch) = if bytes.starts_with(b"fLaC") {
            let r = (u32::from(bytes[18]) << 12) | (u32::from(bytes[19]) << 4) | (u32::from(bytes[20]) >> 4);
            (r, ((bytes[20] >> 1) & 7) + 1)
        } else {
            (u32::from_le_bytes([bytes[24], bytes[25], bytes[26], bytes[27]]), bytes[22])
        };
        rates.push((rate, ch));
        // Loudness of a WAV's PCM (the AGC test uses WAV).
        if bytes.starts_with(b"RIFF") && bytes[20] == 1 {
            let pcm = &bytes[44..bytes.len().min(44 + 200_000)];
            let sum: u64 =
                pcm.chunks_exact(2).map(|c| u64::from(i16::from_le_bytes([c[0], c[1]]).unsigned_abs())).sum();
            loudness.push(sum / (pcm.len() as u64 / 2).max(1) / 256);
        }
        names.push(n.rsplit_once('.').map_or(n.clone(), |(s, _)| s.to_string()));
    }
    Files { names, rates, loudness, m3u }
}

/// The scripted programme: talk, two songs (quiet: −30 dBFS, for the
/// AGC), talk between them; with `mid_song`, the tape begins in a song.
fn programme(rate: u32, mid_song: bool) -> Prog {
    let mut p = Prog::new(rate);
    if mid_song {
        p.rtplus(0, true, "Torn", "Early", 0);
        p.music(50_000, -30.0, 9);
        p.silence(800, Some(-75.0));
    }
    p.rtplus(p.frames(), false, "", "", 0);
    p.talk(8_000);
    p.silence(800, Some(-75.0));
    let s = p.frames();
    p.rtplus(s + p.ms_frames(2_000), true, "One", "A", 6_000);
    p.music(50_000, -30.0, 1);
    p.silence(1_000, Some(-75.0));
    p.rtplus(p.frames(), false, "", "", 0);
    p.talk(10_000);
    p.silence(800, Some(-75.0));
    let s = p.frames();
    p.rtplus(s + p.ms_frames(2_000), true, "Two", "B", 6_000);
    p.music(50_000, -30.0, 2);
    p.silence(1_000, Some(-75.0));
    p.rtplus(p.frames(), false, "", "", 0);
    p.talk(8_000);
    p
}

fn tape(cfg: Config, mid_song: bool) -> Files {
    let mut cache = vec![orpheus_fs::CacheSlot::EMPTY; 16];
    let mut vol = mount(image(96, FsKind::Fat32), &mut cache);
    let p = programme(cfg.rate, mid_song);
    let t =
        record(&mut vol, &p, cfg, &mut Lib::default(), Run { ring_min: cfg.buffer_min, ..Run::default() });
    assert_eq!(t.map(|t| t.end).ok(), Some(End::Stopped));
    files_of(&mut vol)
}

/// The pieces of the programme with `cfg` (no card).
fn pieces(cfg: Config, p: &Prog) -> Vec<Piece> {
    p.run(cfg, cfg.buffer_min)
}

mod effects {
    use super::*;

    #[test]
    fn format() {
        let k = id::TAPE_FORMAT;
        let base = tape(cfg_with(k, default_of(k)), false);
        assert!(base.rates.iter().all(|r| *r == (16_000, 2)));
        for v in [0, 1] {
            let f = tape(cfg_with(k, v), false);
            assert_eq!(f.names, base.names, "the same songs");
            assert_eq!(f.rates, base.rates);
            assert_ne!(f.m3u, base.m3u, "{v}: the files' extension");
            assert!(f.m3u.contains(".wav") && !f.m3u.contains(".flac"));
        }
    }

    #[test]
    fn quality() {
        let k = id::TAPE_QUALITY;
        let base = tape(cfg_with(k, default_of(k)), false);
        for (v, rate) in [(0, 16_000), (2, 48_000)] {
            let f = tape(cfg_with(k, v), false);
            assert_eq!(f.names, base.names);
            assert!(f.rates.iter().all(|r| *r == (rate, 2)), "{v}: {:?}", f.rates);
            assert_ne!(f.rates, base.rates);
        }
        assert!(base.rates.iter().all(|r| *r == (44_100, 2)));
    }

    #[test]
    fn automatic_gain() {
        let k = id::TAPE_AGC;
        let wav = |c: Config| Config { format: orpheus_rec::Format::Wav, ..c };
        let base = tape(wav(cfg_with(k, 0)), false);
        let f = tape(wav(cfg_with(k, 1)), false);
        assert_eq!(f.names, base.names);
        assert_eq!(f.m3u, base.m3u);
        for (a, b) in f.loudness.iter().zip(&base.loudness) {
            assert!(a > &(b * 2), "the AGC raised the quiet songs: {a} vs {b}");
        }
    }

    #[test]
    fn keep() {
        let k = id::TAPE_KEEP;
        let base = tape(cfg_with(k, 0), false);
        let f = tape(cfg_with(k, 1), false);
        assert_eq!(base.names, ["01 A - One", "02 B - Two"]);
        assert!(f.names.len() > base.names.len(), "{:?}", f.names);
        assert!(f.names.iter().any(|n| n.contains("talk")), "{:?}", f.names);
    }

    #[test]
    fn partial_songs() {
        let k = id::TAPE_PARTIAL;
        let base = tape(cfg_with(k, 0), true);
        let f = tape(cfg_with(k, 1), true);
        assert_eq!(base.names, ["01 A - One", "02 B - Two"]);
        assert_eq!(f.names, ["01 Early - Torn", "02 A - One", "03 B - Two"]);
    }

    #[test]
    fn tape_length() {
        // Songs of 11 minutes: where the deck turns the tape (and whether
        // it has sides at all).
        let k = id::TAPE_LENGTH;
        let side_of = |v: i16| -> Vec<Option<u8>> {
            let cfg = cfg_with(k, v);
            let mut d = Deck::new(cfg, None);
            (0..5u32)
                .map(|i| {
                    let mut p = test_song(i);
                    p.start = u64::from(i) * cfg.frames(11 * 60_000);
                    p.end = p.start + cfg.frames(11 * 60_000);
                    d.decide(&p, None, true).ok().map(|s| s.side)
                })
                .collect()
        };
        let base = side_of(default_of(k));
        assert_eq!(base, [Some(0), Some(0), Some(0), Some(0), Some(1)], "C90: 45 min a side");
        assert_eq!(side_of(0), [Some(0), Some(0), Some(1), Some(1), None], "C60: 30 min a side, then full");
        assert_eq!(side_of(2), [Some(0); 5], "C120: 60 min a side");
        let unlimited = side_of(3);
        assert_eq!(unlimited, [Some(0); 5]);
        // Unlimited: no sides in the playlist either (the card test of
        // `tape.rs` shows the `# Side` lines of the others).
        assert_eq!(orpheus_tape::Length::from_index(3).side_min(), None);
    }

    /// A complete song piece named "Song i" (its span set by the caller).
    fn test_song(i: u32) -> Piece {
        let mut q = Prog::new(16_000);
        q.rtplus(0, false, "", "", 0);
        q.talk(2_000);
        q.song("x", "y", 50_000, 1_000, 500, 1);
        q.rtplus(q.frames(), false, "", "", 0);
        q.talk(2_000);
        let mut x = q.run(cfg(16_000), 15).into_iter().find(|p| p.kind == Kind::Song).unwrap();
        x.title = orpheus_tape::split::Name::of(&format!("Song {i}"));
        x
    }

    #[test]
    fn buffer() {
        // A live set of 20 minutes: cut into parts that fit the ring.
        let k = id::TAPE_BUFFER;
        let mut p = Prog::new(16_000);
        p.rtplus(0, false, "", "", 0);
        p.talk(5_000);
        p.silence(800, Some(-75.0));
        p.song("Set", "Band", 20 * 60_000, 2_000, 1_000, 3);
        p.rtplus(p.frames(), false, "", "", 0);
        p.talk(10_000);
        let parts = |v: i16| -> Vec<i64> {
            let c = cfg_with(k, v);
            pieces(c, &p)
                .iter()
                .filter(|x| x.title.as_str() == "Set")
                .map(|x| ms(16_000, x.frames()) / 1000)
                .collect()
        };
        let base = parts(default_of(k));
        assert_eq!(base.len(), 2, "15 min: parts of 13 min: {base:?}");
        let short = parts(2);
        assert!(short.len() >= 8, "2 min: parts of 1.5 min: {short:?}");
        let long = parts(60);
        assert_eq!(long.len(), 2, "60 min: parts of 15 min: {long:?}");
        assert_ne!(long, base);
    }

    #[test]
    fn split_search() {
        // The toggle 6.5 s after the real start: Normal and Looser find the
        // gap, Tighter cuts at the edge with a fade.
        let k = id::TAPE_SPLIT;
        let mut p = Prog::new(16_000);
        p.rtplus(0, false, "", "", 0);
        p.talk(10_000);
        p.silence(1_000, Some(-75.0));
        p.song("Late", "Toggle", 60_000, 6_500, 1_000, 3);
        p.rtplus(p.frames(), false, "", "", 0);
        p.talk(10_000);
        let cut = |v: i16| -> (i64, bool) {
            let x = pieces(cfg_with(k, v), &p).into_iter().find(|x| x.title.as_str() == "Late").unwrap();
            (ms(16_000, x.start), x.fade_in)
        };
        let base = cut(default_of(k));
        assert!(!base.1, "Normal: the gap");
        assert_eq!(cut(2), base, "Looser finds the same gap");
        let tight = cut(0);
        assert!(tight.1 && tight.0 > base.0 + 6_000, "Tighter: the edge, faded: {tight:?} vs {base:?}");
        // Looser differs where Normal cannot reach: a toggle 10 s late.
        let mut q = Prog::new(16_000);
        q.rtplus(0, false, "", "", 0);
        q.talk(10_000);
        q.silence(1_000, Some(-75.0));
        q.song("Later", "Toggle", 60_000, 10_000, 1_000, 3);
        q.rtplus(q.frames(), false, "", "", 0);
        q.talk(10_000);
        let later =
            |v: i16| pieces(cfg_with(k, v), &q).into_iter().find(|x| x.title.as_str() == "Later").unwrap();
        assert!(later(1).fade_in && !later(2).fade_in);
    }

    /// Nothing else reads the tape's settings: the deck's other rules are
    /// the same whatever they are (a piece the deck drops for being short
    /// is dropped under every value).
    #[test]
    fn nothing_else() {
        let mut p = Prog::new(16_000);
        p.rtplus(0, false, "", "", 0);
        p.talk(3_000);
        p.song("Jingle", "Station", 8_000, 1_000, 500, 4);
        p.rtplus(p.frames(), false, "", "", 0);
        p.talk(3_000);
        let jingle = |c: Config| {
            let x = pieces(c, &p).into_iter().find(|x| x.title.as_str() == "Jingle").unwrap();
            Deck::new(c, None).plan(&x, false)
        };
        for k in [id::TAPE_FORMAT, id::TAPE_AGC, id::TAPE_PARTIAL, id::TAPE_LENGTH, id::TAPE_SPLIT] {
            assert!(matches!(jingle(cfg_with(k, 0)), Plan::Drop(_)), "{k:?}");
        }
    }
}
