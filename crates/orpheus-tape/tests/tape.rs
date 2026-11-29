//! Whole tapes onto a card image (05 §7.3.1 acceptance, host): the files,
//! their names, tags read back by `orpheus-meta`, the audio decoded by the
//! project's decoders and checked by `ffprobe`, `Tape.m3u8` with its sides;
//! the duplicate rule against the library (a song from an album, a repeat
//! in one tape before any rescan, incomplete then complete, a remix, a
//! file deleted outside the player, no library yet); ring overrun; card
//! full at 1 MiB; the library building Artists and Albums from a tape.

mod common;

use common::card::*;
use common::*;
use orpheus_audio::{ContainerInfo, Decoder, PcmBlock, SliceSource, Step};
use orpheus_fs::FsKind;
use orpheus_fs::host::block_on;
use orpheus_library::{List, flags};
use orpheus_rec::Format;
use orpheus_tape::deck::{Keep, Length, Note};
use orpheus_tape::io::End;

const TAPE: &str = "/Recordings/Radio/2026-11-28 TEST FM (FM 101.90)";

/// Talk, then songs of `ms` with 1 s gaps (RT+ toggles 3 s late), talk.
fn programme(rate: u32, songs: &[(&str, &str)], ms: u64) -> Prog {
    let mut p = Prog::new(rate);
    p.rtplus(0, false, "", "", 0);
    p.talk(6_000);
    p.silence(800, Some(-75.0));
    for (i, (a, t)) in songs.iter().enumerate() {
        p.song(t, a, ms, 3_000, 1_000, i as u32);
    }
    p.rtplus(p.frames(), false, "", "", 0);
    p.talk(12_000);
    p
}

fn decode(format: Format, file: &[u8]) -> (u32, u8, usize) {
    fn run<'a, D: Decoder<'a>>(file: &[u8], arena: &'a mut Vec<u8>) -> (u32, u8, usize) {
        let mut src = SliceSource::new(file);
        let hint = ContainerInfo::default();
        let plan = D::inspect(&src, &hint).expect("inspect");
        arena.resize(plan.arena, 0);
        let (mut d, info) = D::open(&mut src, arena, &hint).expect("open");
        let mut n = 0;
        loop {
            match d.decode(&mut src).expect("decode") {
                Step::Pcm(PcmBlock::I16(s)) => n += s.len(),
                Step::Pcm(PcmBlock::I32(s)) => n += s.len(),
                Step::NeedData(_) => panic!("all data was there"),
                Step::EndOfStream => return (info.rate, info.channels, n / usize::from(info.channels)),
            }
        }
    }
    let mut arena = Vec::new();
    match format {
        Format::Flac => run::<orpheus_codec_flac::FlacDecoder<'_>>(file, &mut arena),
        _ => run::<orpheus_codec_wav::WavDecoder<'_>>(file, &mut arena),
    }
}

fn meta_format(f: Format) -> orpheus_audio::Format {
    match f {
        Format::Flac => orpheus_audio::Format::Flac,
        _ => orpheus_audio::Format::Wav,
    }
}

fn ffprobe(bytes: &[u8], name: &str) -> Option<String> {
    let have = std::process::Command::new("sh").arg("-c").arg("command -v ffprobe").output().ok()?;
    if !have.status.success() {
        eprintln!("ffprobe missing: skipped");
        return None;
    }
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("orpheus-tape");
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join(name);
    std::fs::write(&p, bytes).unwrap();
    let o = std::process::Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "stream=codec_name,sample_rate,channels:format=duration",
            "-of",
            "csv=p=0",
        ])
        .arg(&p)
        .output()
        .unwrap();
    assert!(
        o.status.success() && o.stderr.is_empty(),
        "ffprobe {name}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    Some(String::from_utf8_lossy(&o.stdout).into_owned())
}

#[test]
fn a_tape_in_every_format_with_tags_audio_and_playlist() {
    let songs = [("Artist One", "First Song"), ("Ärtist Twö", "Second: Song?"), ("AC/DC", "Third")];
    for (format, rate) in [(Format::Flac, 44_100), (Format::Wav, 48_000), (Format::Adpcm, 16_000)] {
        let p = programme(rate, &songs, 50_000);
        let mut cache = vec![orpheus_fs::CacheSlot::EMPTY; 16];
        let mut vol = mount(image(64, FsKind::Fat32), &mut cache);
        let mut lib = Lib::default();
        let cfg = orpheus_tape::Config { format, rate, length: Length::Unlimited, ..cfg(rate) };
        let t = record(&mut vol, &p, cfg, &mut lib, Run { ring_min: 3, ..Run::default() }).unwrap();
        assert_eq!(t.end, End::Stopped);
        assert_eq!(t.deck.counts.saved, 3, "{format:?}");
        let ext = format.ext();
        let files = list(&mut vol, TAPE);
        let names: Vec<&str> = files.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(
            names,
            [
                format!("01 Artist One - First Song.{ext}").as_str(),
                format!("02 Ärtist Twö - Second_ Song_.{ext}").as_str(),
                format!("03 AC_DC - Third.{ext}").as_str(),
                "Tape.m3u8"
            ],
            "{format:?}"
        );
        for (i, ((a, title), want)) in songs.iter().zip(&p.truth).enumerate() {
            let path = format!("{TAPE}/{}", names[i]);
            let bytes = read_file(&mut vol, &path);
            // Tags read back.
            let mut src = SliceSource::new(&bytes);
            let tags =
                orpheus_meta::read_all(&mut src, meta_format(format), orpheus_meta::Opts::default()).unwrap();
            assert_eq!(tags.title.as_str(), *title);
            assert_eq!(tags.artist.as_str(), *a);
            assert_eq!(tags.album.as_str(), "2026-11-28 TEST FM (FM 101.90)");
            assert_eq!(tags.album_artist.as_str(), "Radio mixtapes");
            assert_eq!(tags.track, i as u16 + 1);
            assert_eq!(tags.year, 2026);
            assert_eq!(tags.genre.as_str(), "Pop music");
            assert!(!tags.partial);
            // The audio: the song's length to within 50 ms.
            let (r, ch, frames) = decode(format, &bytes);
            assert_eq!((r, ch), (rate, 2));
            let want_ms = ms(rate, want.end - want.start);
            assert!((ms(rate, frames as u64) - want_ms).abs() <= 60, "{format:?} {title}: {frames} frames");
            if let Some(out) = ffprobe(&bytes, &format!("tape-{i}.{ext}")) {
                assert!(out.contains(&rate.to_string()) && out.contains(",2"), "{out}");
            }
        }
        let m3u = String::from_utf8(read_file(&mut vol, &format!("{TAPE}/Tape.m3u8"))).unwrap();
        assert!(m3u.starts_with("#EXTM3U\n#PLAYLIST:2026-11-28 TEST FM (FM 101.90)\n"), "{m3u}");
        assert!(
            m3u.contains(&format!("#EXTINF:50,Artist One - First Song\n01 Artist One - First Song.{ext}\n"))
        );
        assert!(!m3u.contains("Side"), "unlimited: no sides");
        // The ring stays under /.orpheus.
        assert!(list(&mut vol, "/.orpheus/radio").iter().any(|(n, _)| n == "tape.ring"));
    }
}

#[test]
fn sides_turn_and_the_tape_fills() {
    // C60: 30 min a side; songs of 11 min: two on side A, two on B, the
    // fifth does not fit (the tape is full).
    let songs: Vec<(String, String)> = (0..5).map(|i| (format!("A{i}"), format!("Long {i}"))).collect();
    let refs: Vec<(&str, &str)> = songs.iter().map(|(a, t)| (a.as_str(), t.as_str())).collect();
    let p = programme(8_000, &refs, 11 * 60_000);
    let mut cache = vec![orpheus_fs::CacheSlot::EMPTY; 16];
    let mut vol = mount(image(128, FsKind::Fat32), &mut cache);
    let cfg = orpheus_tape::Config { format: Format::Adpcm, rate: 8_000, length: Length::C60, ..cfg(8_000) };
    let t = record(&mut vol, &p, cfg, &mut Lib::default(), Run { ring_min: 15, ..Run::default() }).unwrap();
    assert_eq!(t.end, End::TapeFull);
    assert_eq!(t.deck.counts.saved, 4);
    assert!(t.notes.iter().any(|n| n.note == Note::Turned));
    assert!(t.notes.iter().any(|n| n.note == Note::Full));
    let m3u = String::from_utf8(read_file(&mut vol, &format!("{TAPE}/Tape.m3u8"))).unwrap();
    let a = m3u.find("# Side A").unwrap();
    let b = m3u.find("# Side B").unwrap();
    assert!(
        a < m3u.find("01 A0").unwrap() && m3u.find("02 A1").unwrap() < b && b < m3u.find("03 A2").unwrap()
    );
}

#[test]
fn one_copy_of_each_song() {
    let mut cache = vec![orpheus_fs::CacheSlot::EMPTY; 16];
    let mut vol = mount(image(96, FsKind::Fat32), &mut cache);
    let rate = 16_000;
    let cfg = orpheus_tape::Config { rate, ..cfg(rate) };
    let run = Run { ring_min: 3, ..Run::default() };

    // No library yet: a repeat inside one tape is caught by the journal;
    // a remix is another song; the first song says so.
    let p = programme(rate, &[("Band", "Hit"), ("Band", "Hit (Remix)"), ("BAND", "hit!")], 50_000);
    let mut lib = Lib::default();
    let t = record(&mut vol, &p, cfg, &mut lib, run).unwrap();
    assert_eq!((t.deck.counts.saved, t.deck.counts.already), (2, 1));
    assert_eq!(t.notes.iter().filter(|n| n.note == Note::TapeOnly).count(), 1);
    let already: Vec<_> = t.notes.iter().filter(|n| n.note == Note::Already).collect();
    assert_eq!(already.len(), 1);
    assert_eq!((already[0].artist.as_str(), already[0].title.as_str()), ("BAND", "hit!"));
    let names: Vec<String> = list(&mut vol, TAPE).into_iter().map(|(n, _)| n).collect();
    assert_eq!(names, ["01 Band - Hit.flac", "02 Band - Hit (Remix).flac", "Tape.m3u8"]);

    // An album copied to the card, then a library: a song from it is
    // already there.
    album_track(&mut vol, "/Music/Album", "05 Song.wav", "Old Artist", "Old Song");
    lib.lib = Some(build_library(&mut vol));
    assert_eq!(
        block_on(orpheus_tape::io::Catalog::find(&mut lib, &mut vol, "old artist", "OLD SONG"))
            .map(|s| s.track),
        Some(1)
    );
    let p = programme(rate, &[("Old Artist", "Old Song"), ("Band", "Hit"), ("New", "One")], 50_000);
    let t = record(&mut vol, &p, cfg, &mut lib, run).unwrap();
    assert_eq!((t.deck.counts.saved, t.deck.counts.already), (1, 2));
    assert!(!t.notes.iter().any(|n| n.note == Note::TapeOnly));
    let tape2 = format!("{TAPE} 2");
    let names: Vec<String> = list(&mut vol, &tape2).into_iter().map(|(n, _)| n).collect();
    assert_eq!(names, ["01 New - One.flac", "Tape.m3u8"]);

    // Incomplete, then complete: the tape begins mid-song (Partial songs
    // on: kept, marked); a later complete copy replaces it in place.
    let mut p = Prog::new(rate);
    p.rtplus(0, true, "Torn", "Partial", 0);
    p.music(50_000, -18.0, 5);
    p.silence(1_000, Some(-75.0));
    p.rtplus(p.frames(), false, "", "", 0);
    p.talk(10_000);
    let partial = orpheus_tape::Config { partial: true, ..cfg };
    let t = record(&mut vol, &p, partial, &mut lib, run).unwrap();
    assert_eq!(t.deck.counts.saved, 1);
    let tape3 = format!("{TAPE} 3");
    let torn = format!("{tape3}/01 Partial - Torn.flac");
    let bytes = read_file(&mut vol, &torn);
    let mut src = SliceSource::new(&bytes);
    let tags = orpheus_meta::read_all(&mut src, orpheus_audio::Format::Flac, Default::default()).unwrap();
    assert!(tags.partial);
    let first_len = bytes.len();
    // The library learns it is incomplete (journal now; a scan later).
    let f = block_on(orpheus_tape::io::Catalog::find(&mut lib, &mut vol, "Partial", "Torn")).unwrap();
    assert!(f.partial());
    let p = programme(rate, &[("Partial", "Torn")], 70_000);
    let t = record(&mut vol, &p, cfg, &mut lib, run).unwrap();
    assert_eq!((t.deck.counts.saved, t.deck.counts.replaced), (0, 1));
    assert!(t.notes.iter().any(|n| n.note == Note::Replaced));
    let bytes = read_file(&mut vol, &torn);
    assert!(bytes.len() > first_len, "the complete copy is longer");
    let mut src = SliceSource::new(&bytes);
    let tags = orpheus_meta::read_all(&mut src, orpheus_audio::Format::Flac, Default::default()).unwrap();
    assert!(!tags.partial);
    assert_eq!(tags.track, 1);
    assert_eq!(tags.album.as_str(), "2026-11-28 TEST FM (FM 101.90) 3");
    // No fourth tape folder was made for it.
    assert!(list(&mut vol, "/Recordings/Radio").iter().all(|(n, _)| !n.ends_with(" 4")));
    assert!(
        !block_on(orpheus_tape::io::Catalog::find(&mut lib, &mut vol, "Partial", "Torn")).unwrap().partial()
    );

    // A file deleted on a computer drops out at the next scan: taped again.
    delete_outside(&mut vol, &format!("{TAPE} 2/01 New - One.flac"));
    lib.lib = Some(build_library(&mut vol));
    let p = programme(rate, &[("New", "One")], 50_000);
    let t = record(&mut vol, &p, cfg, &mut lib, run).unwrap();
    assert_eq!(t.deck.counts.saved, 1);
}

#[test]
fn the_library_builds_artists_and_albums_from_a_tape() {
    let mut cache = vec![orpheus_fs::CacheSlot::EMPTY; 16];
    let mut vol = mount(image(64, FsKind::Fat32), &mut cache);
    let rate = 16_000;
    let mut p = programme(rate, &[("Zed", "Alpha"), ("Ann", "Beta")], 50_000);
    // Talk between songs (complete: it starts and ends on air), a song.
    p.silence(800, Some(-75.0));
    p.song("Gamma", "Zed", 50_000, 3_000, 1_000, 3);
    p.rtplus(p.frames(), false, "", "", 0);
    p.talk(8_000);
    let cfg = orpheus_tape::Config { rate, keep: Keep::Everything, ..cfg(rate) };
    let t = record(&mut vol, &p, cfg, &mut Lib::default(), Run { ring_min: 3, ..Run::default() }).unwrap();
    // Everything: the talk between the songs too (not the talk the tape
    // began or ended in: incomplete).
    assert_eq!(t.deck.counts.saved, 4, "{:?}", t.deck.counts);
    let names: Vec<String> = list(&mut vol, TAPE).into_iter().map(|(n, _)| n).collect();
    assert_eq!(names[2], "03 TEST FM – talk 14-06.flac", "{names:?}");
    let lib = build_library(&mut vol);
    let mut h = orpheus_index::card::Handles::new();
    let (albums, artists, flags_seen) = block_on(std::future::poll_fn(|cx| {
        let io = orpheus_index::card::CardIo::new_in(
            &mut vol,
            cx,
            &mut h,
            orpheus_index::card::Mode::Read,
            orpheus_library::LIBRARY_DIR,
        );
        let mut st = io.store();
        let text = |st: &mut _, r| {
            let mut b = [0u8; 128];
            lib.text(st, r, &mut b).unwrap().to_string()
        };
        let mut items = vec![orpheus_library::Item::default(); 16];
        let n = lib.rows(&mut st, List::Albums, 0, &mut items).unwrap();
        let albums: Vec<(String, String, u32)> =
            items[..n].iter().map(|i| (text(&mut st, i.name), text(&mut st, i.sub), i.tracks)).collect();
        let n = lib.rows(&mut st, List::Artists, 0, &mut items).unwrap();
        let artists: Vec<String> = items[..n].iter().map(|i| text(&mut st, i.name)).collect();
        let n = lib.rows(&mut st, List::Songs, 0, &mut items).unwrap();
        let fl: Vec<u8> = items[..n].iter().map(|i| i.flags).collect();
        let _ = st;
        io.close_all().unwrap();
        std::task::Poll::Ready((albums, artists, fl))
    }));
    assert_eq!(albums.len(), 1, "{albums:?}");
    assert_eq!(albums[0].0, "2026-11-28 TEST FM (FM 101.90)");
    assert_eq!(albums[0].1, "Radio mixtapes");
    assert_eq!(albums[0].2, u32::from(t.deck.counts.saved));
    assert_eq!(artists, ["Radio mixtapes"], "the album artist groups the tape");
    assert!(flags_seen.iter().all(|f| f & flags::PARTIAL == 0));
}

#[test]
fn the_ring_overtaking_a_song_loses_it_not_the_radio() {
    // A 2-minute ring and a card that writes only the ring for 3 minutes
    // after the first song: that song's start is overwritten before it can
    // be extracted ("Tape too short: one song lost"); the next is kept.
    let rate = 16_000;
    let p = programme(rate, &[("A", "Lost One"), ("B", "Kept One")], 60_000);
    let start = p.truth[0].end;
    let slow = (start, start + p.ms_frames(150_000));
    let mut cache = vec![orpheus_fs::CacheSlot::EMPTY; 16];
    let mut vol = mount(image(64, FsKind::Fat32), &mut cache);
    let cfg = orpheus_tape::Config { rate, ..cfg(rate) };
    let t = record(
        &mut vol,
        &p,
        cfg,
        &mut Lib::default(),
        Run { ring_min: 2, slow: Some(slow), ..Run::default() },
    )
    .unwrap();
    assert_eq!(t.deck.counts.lost, 1);
    assert!(t.notes.iter().any(|n| n.note == Note::Lost && n.title.as_str() == "Lost One"));
    let names: Vec<String> = list(&mut vol, TAPE).into_iter().map(|(n, _)| n).collect();
    assert_eq!(names, ["01 B - Kept One.flac", "Tape.m3u8"]);
    // The ring writes kept up: nothing of the radio was lost.
    assert_eq!(t.lost_frames, 0);
}

#[test]
fn a_stalled_card_leaves_a_silent_hole_counted() {
    let rate = 16_000;
    let p = programme(rate, &[("A", "Song")], 60_000);
    let at = p.truth[0].start + p.ms_frames(20_000);
    let mut cache = vec![orpheus_fs::CacheSlot::EMPTY; 16];
    let mut vol = mount(image(64, FsKind::Fat32), &mut cache);
    let cfg = orpheus_tape::Config { rate, format: Format::Wav, ..cfg(rate) };
    let run = Run { ring_min: 3, stall: Some((at, at + p.ms_frames(3_000))), ..Run::default() };
    let t = record(&mut vol, &p, cfg, &mut Lib::default(), run).unwrap();
    assert!(t.lost_frames > 0 && t.lost_frames < p.ms_frames(4_000), "{}", t.lost_frames);
    assert_eq!(t.deck.counts.saved, 1);
}

#[test]
fn card_full_stops_the_tape_cleanly_finished_songs_kept() {
    // 40 MiB: the ring takes half of what is free, songs the rest; the
    // tape stops with about 1 MiB left and the volume stays clean.
    let rate = 48_000;
    let songs: Vec<(String, String)> = (0..12).map(|i| (format!("Art {i}"), format!("Song {i}"))).collect();
    let refs: Vec<(&str, &str)> = songs.iter().map(|(a, t)| (a.as_str(), t.as_str())).collect();
    let p = programme(rate, &refs, 50_000);
    let mut cache = vec![orpheus_fs::CacheSlot::EMPTY; 16];
    let mut vol = mount(image(40, FsKind::Fat32), &mut cache);
    let cfg = orpheus_tape::Config { rate, format: Format::Wav, length: Length::Unlimited, ..cfg(rate) };
    let t = record(&mut vol, &p, cfg, &mut Lib::default(), Run { ring_min: 3, ..Run::default() }).unwrap();
    assert_eq!(t.end, End::CardFull);
    assert!(t.notes.iter().any(|n| n.note == Note::CardFull));
    let saved = t.deck.counts.saved;
    assert!((1..12).contains(&saved), "{saved}");
    let files = list(&mut vol, TAPE);
    assert_eq!(files.len(), usize::from(saved) + 1, "{files:?}");
    for (n, _) in &files[..usize::from(saved)] {
        let bytes = read_file(&mut vol, &format!("{TAPE}/{n}"));
        let (_, _, frames) = decode(Format::Wav, &bytes);
        assert!(frames > 0);
    }
    let free = block_on(vol.free_bytes()).unwrap();
    assert!((1 << 20..8 << 20).contains(&free), "{free}");
    // Clean (fsck.fat -n, when the tool is there).
    let (disk, r) = block_on(vol.unmount());
    r.unwrap();
    let ok = std::process::Command::new("sh").arg("-c").arg("command -v fsck.fat").output();
    if ok.is_ok_and(|o| o.status.success()) {
        let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("orpheus-tape");
        std::fs::create_dir_all(&dir).unwrap();
        let img = dir.join("card-full.img");
        std::fs::write(&img, &disk.data).unwrap();
        let o = std::process::Command::new("fsck.fat").arg("-n").arg(&img).output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
    }
}

#[test]
fn without_a_clock_tapes_are_numbered() {
    let rate = 16_000;
    let p = programme(rate, &[("A", "B")], 50_000);
    let mut cache = vec![orpheus_fs::CacheSlot::EMPTY; 16];
    let mut vol = mount(image(64, FsKind::Fat32), &mut cache);
    let cfg = orpheus_tape::Config { rate, ..cfg(rate) };
    record(&mut vol, &p, cfg, &mut Lib::default(), Run { ring_min: 3, no_clock: true, ..Run::default() })
        .unwrap();
    let dirs: Vec<String> = list(&mut vol, "/Recordings/Radio").into_iter().map(|(n, _)| n).collect();
    assert_eq!(dirs, ["Tape TEST FM (FM 101.90)"]);
}

/// UI-5e on the player (2026-11-28): a 29-minute tape saved 2 songs of 5
/// named ones. While a song was extracted (FLAC, slower than the radio:
/// 13 minutes for "Total Eclipse Of The Heart") the deck looked at no
/// piece, the splitter's queue (4) filled with short talk pieces and the
/// next songs were pushed out of it ("Radioactive", "Enjoy The Silence",
/// "Cruel Summer" never looked at). Now the deck looks at pieces while a
/// song is extracted (talk is dropped at once), the queue holds 8 and,
/// full, lets a talk piece go before a song (the second run: 19 pieces
/// lost from the queue in 27 minutes).
#[test]
fn regress_tape_talk_while_a_song_is_extracted_does_not_push_songs_out() {
    let rate = 16_000;
    let mut p = Prog::new(rate);
    p.rtplus(0, false, "", "", 0);
    p.talk(6_000);
    p.silence(800, Some(-75.0));
    p.song("First", "A", 60_000, 2_000, 800, 1);
    let hold_from = p.frames();
    for (i, title) in ["Second", "Third", "Fourth"].iter().enumerate() {
        // Talk with its RadioText changing: a piece at each change.
        for _ in 0..12 {
            p.rtplus(p.frames(), false, "", "", 0);
            p.talk(2_000);
        }
        p.silence(800, Some(-75.0));
        p.song(title, "B", 60_000, 2_000, 800, i as u32 + 2);
    }
    p.rtplus(p.frames(), false, "", "", 0);
    p.talk(20_000);
    let hold_to = p.frames() - p.ms_frames(15_000);
    let mut cache = vec![orpheus_fs::CacheSlot::EMPTY; 16];
    let mut vol = mount(image(96, FsKind::Fat32), &mut cache);
    let cfg = orpheus_tape::Config { rate, format: Format::Wav, ..cfg(rate) };
    let run = Run { ring_min: 10, hold_extract: Some((hold_from, hold_to)), ..Run::default() };
    let t = record(&mut vol, &p, cfg, &mut Lib::default(), run).unwrap();
    let names: Vec<String> = list(&mut vol, TAPE).into_iter().map(|(n, _)| n).collect();
    assert_eq!(t.deck.counts.saved, 4, "{names:?}");
    assert_eq!(
        names,
        ["01 A - First.wav", "02 B - Second.wav", "03 B - Third.wav", "04 B - Fourth.wav", "Tape.m3u8"]
    );
}
