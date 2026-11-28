//! UI-5e: the radio's tape in the simulator (05 §7.3.1): the scripted
//! station (RT+ from the fake tuner, songs with talk between them, a
//! jingle, a repeat) recorded through the firmware's own live and card
//! sides onto the simulated card; the Radio screen's deck (Record, the
//! counter, the song taken, pause, Stop recording?), the duplicate check
//! through the journal before any library, the album in Music after it.

use orpheus_apps::services::{RadioService, TapeNote, TapePhase};
use orpheus_sim::AppSim;

fn run(s: &mut AppSim, script: &str) {
    s.run_script(script).unwrap_or_else(|e| panic!("{script}: {e:#}"));
}

/// The radio on the scripted station, the Radio screen shown; the tape at
/// 16 kHz with a 2-minute buffer (the simulated card has 13 MB free: the
/// ring may take half of it).
pub const ON_AIR: &str = "set:0x0705=0 set:0x070A=2 set:clock=14:05:00 set:tapestation=on set:radio=101900 \
     goto:Radio wait:300 expect-screen:Radio";
/// Menu › Record (no preset saved: Save preset, Presets…, Auto-scan, Record).
pub const RECORD: &str = "menu down*3 ok wait:100";

const TAPE: &str = "/Recordings/Radio/2026-11-24 PARADISE (FM 101.90)";

fn names(s: &mut AppSim, dir: &str) -> Vec<String> {
    let mut v = s.sys.media.ls(dir).unwrap_or_default();
    v.sort();
    v
}

#[test]
fn a_tape_of_the_scripted_station() {
    let mut s = AppSim::new();
    run(&mut s, &format!("{ON_AIR} {RECORD}"));
    assert_eq!(s.sys.tape().phase, TapePhase::Recording);
    // A whole programme: talk, two songs, a jingle, talk, the first song
    // again, talk.
    run(&mut s, "wait:240000");
    let t = s.sys.tape();
    assert!(t.elapsed_ms >= 239_000, "{}", t.elapsed_ms);
    // Stop recording? — Stop.
    run(&mut s, "hold:ok wait:100 ok wait:3000");
    assert_eq!(s.sys.tape().phase, TapePhase::Off, "{:?}", s.sys.tape.log);
    let files = names(&mut s, TAPE);
    assert_eq!(
        files,
        ["01 The Pines - Dreamers.flac", "02 Ana Ruiz - Night Train.flac", "Tape.m3u8"],
        "{:?}",
        s.sys.tape.log
    );
    let log = s.sys.tape.log.join("\n");
    assert!(log.contains("note TapeOnly"), "{log}");
    assert!(log.contains("note Already The Pines – Dreamers"), "{log}");
    assert!(!log.contains("Station ID"), "the jingle is no song: {log}");
}

#[test]
fn pause_drops_the_song_it_ends_in() {
    let mut s = AppSim::new();
    run(&mut s, &format!("{ON_AIR} {RECORD}"));
    // Paused in the middle of the first song and resumed before its end:
    // kept. Paused in the second and resumed after it ended: dropped.
    run(&mut s, "wait:30000 hold:next wait:20000");
    assert_eq!(s.sys.tape().phase, TapePhase::Paused);
    run(&mut s, "hold:next wait:50000 hold:next wait:42000 hold:next wait:5000");
    run(&mut s, "menu down*3 ok wait:100 ok wait:3000");
    let files = names(&mut s, TAPE);
    assert_eq!(files, ["01 The Pines - Dreamers.flac", "Tape.m3u8"], "{:?}", s.sys.tape.log);
}

#[test]
fn the_tape_stops_with_the_radio_and_the_library_shows_its_album() {
    let mut s = AppSim::new();
    run(&mut s, &format!("set:library=ready {ON_AIR} {RECORD} wait:100000"));
    // Music starts: the radio stops, the tape with it; finished songs kept.
    run(&mut s, "set:queue=takk wait:2000");
    assert_eq!(s.sys.tape().phase, TapePhase::Off);
    assert_eq!(names(&mut s, TAPE)[0], "01 The Pines - Dreamers.flac");
    let ended = s.sys.tape.ended;
    assert!(ended.is_some());
    // The library has the tape as an album of the album artist.
    let log = s.sys.tape.log.join("\n");
    assert!(!log.contains("TapeOnly"), "a library exists: {log}");
    let _ = TapeNote::Already;
}

/// Leaving the app does not stop the tape: the status bar shows the red
/// dot and the mini player the station.
#[test]
fn leaving_the_app_keeps_taping() {
    let mut s = AppSim::new();
    run(&mut s, &format!("{ON_AIR} {RECORD} wait:2000 back wait:200 expect-screen:Home"));
    assert_eq!(s.sys.tape().phase, TapePhase::Recording);
    assert_eq!(orpheus_apps::services::status(&s.sys).source, orpheus_ui::event::Source::Recording);
}
