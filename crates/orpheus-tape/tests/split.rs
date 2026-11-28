//! The splitter on synthetic programmes (05 §7.3.1 acceptance): songs
//! with gaps (cut within 50 ms of the real boundary), crossfades and talk
//! over the fade (cut at the RDS edge with a fade), jingles, adverts and
//! talk between songs, a live set (parts), a station without RDS (quiet
//! gaps), a pattern song interrupted once, a station change, pause.

mod common;

use common::*;
use orpheus_tape::deck::{Deck, Keep, Plan, Why};
use orpheus_tape::split::{Kind, Piece, Search, Source};

const R: u32 = 16_000;

fn songs(p: &[Piece]) -> Vec<&Piece> {
    p.iter().filter(|p| p.kind == Kind::Song).collect()
}

fn near(rate: u32, got: u64, want: u64, tol_ms: i64) -> bool {
    (ms(rate, got) - ms(rate, want)).abs() <= tol_ms
}

#[test]
fn zz_sizes() {
    eprintln!(
        "SIZES live={} split={} piece={} deck={} card={}",
        std::mem::size_of::<orpheus_tape::Live>(),
        std::mem::size_of::<orpheus_tape::split::Splitter>(),
        std::mem::size_of::<Piece>(),
        std::mem::size_of::<orpheus_tape::Deck>(),
        std::mem::size_of::<orpheus_tape::Card<&mut [i16]>>()
    );
}

#[test]
fn songs_with_gaps_are_cut_within_50_ms() {
    let mut p = Prog::new(R);
    // The song on air when the tape starts.
    p.rtplus(0, true, "Before", "Z", 0);
    p.music(20_000, -18.0, 9);
    p.silence(1_500, Some(-75.0));
    // Lags of 1–7 s: inside the start window (−8 s); gaps of 0.4–2 s.
    for (i, (lag, gap)) in
        [(1_000, 1_500), (4_000, 800), (7_000, 400), (2_500, 2_000), (5_500, 1_200)].into_iter().enumerate()
    {
        p.song(&format!("Song {i}"), "Artist", 95_000 + i as u64 * 7_000, lag, gap, i as u32);
    }
    p.rtplus(p.frames(), false, "", "", 0);
    p.talk(15_000);
    let pieces = p.run(cfg(R), 15);
    let s = songs(&pieces);
    let complete: Vec<_> = s.iter().filter(|p| !p.incomplete()).collect();
    assert_eq!(complete.len(), 5, "{pieces:#?}");
    for (got, want) in complete.iter().zip(&p.truth) {
        assert_eq!(got.title.as_str(), want.title);
        assert!(
            near(R, got.start, want.start, 50),
            "{}: start {} vs {}",
            want.title,
            ms(R, got.start),
            ms(R, want.start)
        );
        assert!(
            near(R, got.end, want.end, 50),
            "{}: end {} vs {}",
            want.title,
            ms(R, got.end),
            ms(R, want.end)
        );
        assert!(!got.fade_in && !got.fade_out);
        assert_eq!(got.artist.as_str(), "Artist");
    }
    // The song on air at the start missed its start.
    assert!(pieces[0].missed_start);
}

#[test]
fn search_windows_follow_the_setting() {
    // The toggle 6.5 s after the real start: Normal (−8 s) and Looser find
    // the gap; Tighter (−5 s) cuts at the edge with a fade.
    let mut p = Prog::new(R);
    p.talk(20_000);
    p.rtplus(p.frames(), false, "", "", 0);
    p.talk(10_000);
    p.silence(1_000, Some(-75.0));
    p.song("Late", "Toggle", 120_000, 6_500, 1_000, 3);
    p.talk(20_000);
    for (search, gap) in [(Search::Tighter, false), (Search::Normal, true), (Search::Looser, true)] {
        let pieces = p.run(orpheus_tape::Config { search, ..cfg(R) }, 15);
        let s = songs(&pieces);
        let late = s.iter().find(|p| p.title.as_str() == "Late").unwrap();
        let t = &p.truth[0];
        if gap {
            assert!(
                near(R, late.start, t.start, 50),
                "{search:?}: {} vs {}",
                ms(R, late.start),
                ms(R, t.start)
            );
            assert!(!late.fade_in);
        } else {
            assert!(late.fade_in, "{search:?}");
            assert!(near(R, late.start, t.start + p.ms_frames(6_500), 40));
        }
    }
}

#[test]
fn crossfades_and_talk_over_cut_at_the_edge_with_a_fade() {
    let mut p = Prog::new(R);
    p.talk(5_000);
    p.rtplus(p.frames(), false, "", "", 0);
    p.talk(5_000);
    // Song A, crossfading into song B (no gap).
    let a = p.frames();
    p.rtplus(a + p.ms_frames(2_000), true, "A", "X", 6_000);
    p.music(100_000, -18.0, 1);
    p.crossfade(4_000, -18.0, 1, 2);
    let edge_b = p.frames() + p.ms_frames(2_000);
    p.rtplus(edge_b, true, "B", "Y", 6_000);
    p.music(100_000, -18.0, 2);
    // A DJ talks over B's fade and on over a bed (no pause within the end
    // window), then talk.
    p.talk_over(6_000, 2);
    let edge_talk = p.frames() + p.ms_frames(1_000);
    p.rtplus(edge_talk, false, "", "", 0);
    p.talk_over(12_000, 5);
    p.talk(30_000);
    let pieces = p.run(cfg(R), 15);
    let s = songs(&pieces);
    assert_eq!(s.len(), 2, "{pieces:#?}");
    let (pa, pb) = (s[0], s[1]);
    assert_eq!((pa.title.as_str(), pb.title.as_str()), ("A", "B"));
    // The crossfade: one cut at B's toggle, both faded.
    assert_eq!(pa.end, pb.start);
    assert!(pa.fade_out && pb.fade_in);
    assert!(near(R, pb.start, edge_b, 40), "{} vs {}", ms(R, pb.start), ms(R, edge_b));
    // Talk over the fade: no gap, the edge, faded.
    assert!(pb.fade_out);
    assert!(near(R, pb.end, edge_talk, 40));
    // The talk between is talk.
    assert!(pieces.iter().filter(|p| p.kind == Kind::Talk).count() >= 2);
}

#[test]
fn jingles_adverts_and_talk_are_not_songs() {
    let mut p = Prog::new(R);
    p.rtplus(0, false, "", "", 0);
    p.talk(10_000);
    p.silence(500, Some(-75.0));
    p.song("First", "A", 100_000, 2_000, 800, 1);
    // A jingle (an RT+ item running 8 s), adverts (not running), talk.
    p.song("Jingle", "Station", 8_000, 1_000, 500, 4);
    p.rtplus(p.frames(), false, "Buy now", "", 2_000);
    p.music(30_000, -16.0, 5);
    p.talk(20_000);
    p.silence(600, Some(-75.0));
    p.song("Second", "B", 100_000, 3_000, 800, 2);
    p.rtplus(p.frames(), false, "", "", 0);
    p.talk(10_000);
    let pieces = p.run(cfg(R), 15);
    let mut deck = Deck::new(cfg(R), None);
    let kept: Vec<String> = pieces
        .iter()
        .filter(|x| deck.plan(x, false) == Plan::Check)
        .map(|x| x.title.as_str().to_string())
        .collect();
    assert_eq!(kept, ["First", "Second"]);
    let jingle = pieces.iter().find(|x| x.title.as_str() == "Jingle").unwrap();
    assert_eq!(Deck::new(cfg(R), None).plan(jingle, false), Plan::Drop(Why::Short));
    let advert = pieces.iter().find(|x| x.title.as_str() == "Buy now").unwrap();
    assert_eq!(advert.kind, Kind::Talk);
    // Keep = Everything keeps talk and adverts as pieces.
    let mut all = Deck::new(orpheus_tape::Config { keep: Keep::Everything, ..cfg(R) }, None);
    assert_eq!(all.plan(advert, false), Plan::Keep);
}

#[test]
fn a_live_set_is_cut_into_parts() {
    let mut p = Prog::new(R);
    p.talk(5_000);
    p.rtplus(p.frames(), false, "", "", 0);
    p.talk(5_000);
    p.song("Live Set", "Band", 31 * 60_000, 2_000, 1_000, 6);
    p.talk(5_000);
    p.rtplus(p.frames(), false, "", "", 0);
    p.talk(15_000);
    let pieces = p.run(cfg(R), 15);
    let parts: Vec<_> = pieces.iter().filter(|x| x.title.as_str() == "Live Set").collect();
    assert!(parts.len() >= 3, "{pieces:#?}");
    for (i, x) in parts.iter().enumerate() {
        assert_eq!(usize::from(x.part), i + 1);
        assert!(ms(R, x.frames()) <= 15 * 60_000);
    }
    // Contiguous.
    for w in parts.windows(2) {
        assert_eq!(w[0].end, w[1].start);
    }
    let deck = Deck::new(cfg(R), None);
    assert_eq!(deck.names(parts[1]).0.as_str(), "Live Set (part 2)");
}

#[test]
fn a_station_without_rds_is_cut_at_quiet_gaps() {
    let mut p = Prog::new(R);
    // Songs of 100 s with 1 s gaps at −60 dBFS; a talk part with short
    // pauses (120 ms) never splits; a 0.3 s dip does not either.
    let mut bounds = Vec::new();
    p.music(100_000, -18.0, 1);
    for i in 0..3 {
        bounds.push(p.frames());
        p.silence(1_000, Some(-60.0));
        bounds.push(p.frames());
        p.music(50_000, -18.0, i);
        p.silence(300, Some(-60.0));
        p.music(50_000, -18.0, i);
    }
    p.talk(120_000);
    let pieces = p.run(cfg(R), 15);
    assert!(pieces.iter().all(|x| x.kind == Kind::Unnamed), "{pieces:#?}");
    assert_eq!(pieces.len(), 4, "{pieces:#?}");
    for (i, x) in pieces.iter().enumerate().skip(1) {
        assert!(near(R, x.start, bounds[2 * i - 1], 50));
        assert!(near(R, pieces[i - 1].end, bounds[2 * i - 2], 50));
    }
    let deck = Deck::new(cfg(R), None);
    let (t, a) = deck.names(&pieces[1]);
    assert_eq!((t.as_str(), a.as_str()), ("TEST FM", "TEST FM"));
}

#[test]
fn a_pattern_song_interrupted_once_comes_back_whole() {
    let mut p = Prog::new(R);
    p.pattern(0, 9, "Earlier", "Someone");
    p.music(10_000, -18.0, 7);
    p.silence(800, Some(-75.0));
    let a = p.frames();
    p.pattern(a + p.ms_frames(3_000), 1, "Song", "Pattern");
    p.music(60_000, -18.0, 1);
    // A text not yet learnt as a slogan, for 12 s; then the song again.
    let i = p.frames();
    p.pattern(i, 2, "Best Hits", "Radio X");
    p.music(12_000, -18.0, 1);
    p.pattern(p.frames(), 1, "Song", "Pattern");
    p.music(60_000, -18.0, 1);
    p.silence(1_000, Some(-75.0));
    let b = p.frames();
    p.pattern(b + p.ms_frames(2_000), 3, "Next", "Other");
    p.music(90_000, -18.0, 2);
    let pieces = p.run(cfg(R), 15);
    let s = songs(&pieces);
    let song = s.iter().find(|x| x.title.as_str() == "Song").unwrap();
    assert!(near(R, song.start, a, 50), "{} vs {}", ms(R, song.start), ms(R, a));
    assert!(near(R, song.end, b - p.ms_frames(1_000), 50));
    assert!(song.confident);
    assert!(!s.iter().any(|x| x.title.as_str() == "Best Hits"), "{pieces:#?}");
    assert_eq!(song.source, Source::Pattern);
}

#[test]
fn station_change_and_pause() {
    let mut p = Prog::new(R);
    p.talk(3_000);
    p.rtplus(p.frames(), false, "", "", 0);
    p.talk(3_000);
    p.song("Kept", "A", 80_000, 2_000, 800, 1);
    // A song cut by a station change.
    let s = p.frames();
    p.rtplus(s + p.ms_frames(1_000), true, "Cut", "B", 4_000);
    p.music(50_000, -18.0, 2);
    p.ev(p.frames(), Ev::Station(94_700));
    p.music(20_000, -18.0, 3);
    // On the new station: talk, then a song paused at its end.
    p.rtplus(p.frames(), false, "", "", 0);
    p.talk(10_000);
    p.silence(600, Some(-75.0));
    let s2 = p.frames();
    p.rtplus(s2 + p.ms_frames(1_000), true, "Paused", "C", 4_000);
    p.music(70_000, -18.0, 4);
    p.ev(p.frames(), Ev::Pause(true));
    p.music(20_000, -18.0, 4);
    p.silence(800, Some(-75.0));
    p.rtplus(p.frames(), false, "", "", 0);
    p.talk(15_000);
    let pieces = p.run(cfg(R), 15);
    let get = |t: &str| pieces.iter().find(|x| x.title.as_str() == t).unwrap();
    assert!(!get("Kept").incomplete());
    assert!(get("Cut").missed_end);
    assert_eq!(get("Cut").khz, 101_900);
    assert!(get("Paused").paused);
    assert_eq!(get("Paused").khz, 94_700);
    let mut deck = Deck::new(cfg(R), None);
    assert_eq!(deck.plan(get("Cut"), false), Plan::Drop(Why::Partial));
    assert_eq!(deck.plan(get("Paused"), false), Plan::Drop(Why::Paused));
    let mut partial = Deck::new(orpheus_tape::Config { partial: true, ..cfg(R) }, None);
    assert_eq!(partial.plan(get("Cut"), false), Plan::Check);
}

/// UI-5e on the player (2026-11-28, 92.9 MHz): tapes named "Tape ansits
/// (FM 92.90)" and "Tape seenna (FM 92.90)" — the station's name (PS)
/// scrolls through words ("DURAN AN", "ELECTRIC", …) and the folder took
/// whichever fragment was on air when the first song ended. A name that
/// keeps changing is not a name: the pieces carry none (the folder and the
/// comment use the frequency), while a steady name stays.
#[test]
fn regress_tape_scrolling_station_name_does_not_name_the_tape() {
    let mut steady = Prog::new(R);
    steady.ev(0, Ev::Ps("RADIO 1".into()));
    steady.talk(3_000);
    steady.song("Kept", "A", 80_000, 2_000, 800, 1);
    steady.rtplus(steady.frames(), false, "", "", 0);
    steady.talk(10_000);
    let pieces = steady.run(cfg(R), 15);
    let kept = pieces.iter().find(|x| x.title.as_str() == "Kept").unwrap();
    assert_eq!(kept.ps.as_str(), "RADIO 1");

    let mut scrolling = Prog::new(R);
    scrolling.talk(3_000);
    let s = scrolling.frames();
    scrolling.song("Kept", "A", 80_000, 2_000, 800, 1);
    for (i, w) in ["DURAN AN", "ELECTRIC", "LIGHT OR", "ansits", "seenna"].iter().enumerate() {
        scrolling.ev(s + scrolling.ms_frames(4_000 * i as u64), Ev::Ps((*w).into()));
    }
    scrolling.rtplus(scrolling.frames(), false, "", "", 0);
    scrolling.talk(10_000);
    let pieces = scrolling.run(cfg(R), 15);
    let kept = pieces.iter().find(|x| x.title.as_str() == "Kept").unwrap();
    assert_eq!(kept.ps.as_str(), "", "a scrolling name names nothing");
    let deck = Deck::new(cfg(R), None);
    assert_eq!(deck.folder_name(kept.ps.as_str(), kept.khz).as_str(), "Tape FM 101.90");
}

/// UI-5e on the player (2026-11-28, 92.9 MHz): "My Life" came out as a
/// 99.7 s song, a 12 s "unnamed" piece and a 92.8 s song that the deck
/// refused as already in the library — the station dropped the song's RT+
/// tags for 12 s (a new item, running, no names) and sent them again. A
/// song whose tags come back within 30 s is resumed: one piece, whole.
#[test]
fn regress_tape_rtplus_song_with_tags_dropped_briefly_comes_back_whole() {
    let mut p = Prog::new(R);
    p.rtplus(0, false, "", "", 0);
    p.talk(6_000);
    p.silence(800, Some(-75.0));
    let start = p.frames();
    p.rtplus(start + p.ms_frames(2_000), true, "My Life", "BILLY JOEL", 3_000);
    p.music(100_000, -18.0, 7);
    // The tags go: a new item, running, no names, for 12 s.
    p.rtplus(p.frames(), true, "", "", 0);
    p.music(12_000, -18.0, 7);
    // And come back.
    p.rtplus(p.frames(), true, "My Life", "BILLY JOEL", 2_000);
    p.music_fade_out(90_000, 2_000, -18.0, 7);
    let end = p.frames();
    p.silence(800, Some(-75.0));
    p.rtplus(p.frames(), false, "", "", 0);
    p.talk(40_000);
    let pieces = p.run(cfg(R), 15);
    let s = songs(&pieces);
    assert_eq!(
        s.len(),
        1,
        "{:?}",
        pieces.iter().map(|x| (x.kind, x.title.as_str(), ms(R, x.frames()))).collect::<Vec<_>>()
    );
    assert_eq!(s[0].title.as_str(), "My Life");
    assert!(!s[0].incomplete());
    assert!(near(R, s[0].start, start, 50), "start {} ms off", ms(R, s[0].start) - ms(R, start));
    assert!(near(R, s[0].end, end, 1_000), "end {} ms off", ms(R, s[0].end) - ms(R, end));
    // Nothing between was kept as a piece of its own that the deck would save.
    let mut deck = Deck::new(cfg(R), None);
    let kept: Vec<_> = pieces.iter().filter(|x| deck.plan(x, false) != Plan::Drop(Why::Talk)).collect();
    assert!(kept.iter().all(|x| x.kind == Kind::Song || deck.plan(x, false) != Plan::Keep), "{kept:?}");
}

/// UI-5e on the player (2026-11-28): 70 s of a station that sends RT+, an
/// item running without names, saved as the song "FM 92.90 – 2026-11-28
/// 21-48". On a station that names its items, an unnamed stretch is talk;
/// only a station that names nothing gets unnamed pieces (cut at quiet
/// gaps).
#[test]
fn regress_tape_unnamed_stretch_of_a_naming_station_is_talk() {
    let mut p = Prog::new(R);
    p.rtplus(0, false, "", "", 0);
    p.talk(6_000);
    p.silence(800, Some(-75.0));
    p.song("Named", "A", 80_000, 2_000, 800, 1);
    p.rtplus(p.frames(), true, "", "", 0);
    p.music(70_000, -18.0, 3);
    p.silence(800, Some(-75.0));
    p.rtplus(p.frames(), false, "", "", 0);
    p.talk(40_000);
    let pieces = p.run(cfg(R), 15);
    assert!(
        pieces.iter().all(|x| x.kind != Kind::Unnamed),
        "{:?}",
        pieces.iter().map(|x| (x.kind, ms(R, x.frames()))).collect::<Vec<_>>()
    );
    let mut deck = Deck::new(cfg(R), None);
    let kept: Vec<_> = pieces.iter().filter(|x| !matches!(deck.plan(x, false), Plan::Drop(_))).collect();
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(kept[0].title.as_str(), "Named");
}
