//! A card image, the tape run through `Live` + `Card` as the firmware runs
//! it, and the library as the deck's catalogue.

#![allow(dead_code)]

use std::cell::RefCell;
use std::task::Poll;

use orpheus_fs::host::{RamDisk, block_on};
use orpheus_fs::{CacheSlot, DirEntry, FsKind, MountOptions, OpenMode, Volume};
use orpheus_index::card::{CardIo, Handles, Mode};
use orpheus_library::card::{CardTags, TagState};
use orpheus_library::{Builder, LIBRARY_DIR, Library, Progress, Song};
use orpheus_rec::encoder::{BUF_SAMPLES, MAX_BLOCK_BYTES};
use orpheus_rec::name::Stamp;
use orpheus_tape::deck::{Config, Deck, Told};
use orpheus_tape::io::{Activity, Card, Catalog, End, READ_BYTES, Stage, Work};
use orpheus_tape::live::Live;
use orpheus_tape::split::Rds;

use super::{Ev, Prog};

pub type Vol<'c> = Volume<'c, RamDisk>;

/// A formatted image of `mib` MiB.
pub fn image(mib: u32, kind: FsKind) -> RamDisk {
    let mut d = RamDisk::new(mib * 2048);
    let mut buf = vec![[0u8; 512]; 64];
    block_on(orpheus_fs::format::format(&mut d, Some(kind), 0x5EED, &mut buf)).expect("format");
    d
}

/// Mounted as the player mounts it (writes only under `/.orpheus`).
pub fn mount(disk: RamDisk, cache: &mut [CacheSlot]) -> Vol<'_> {
    let opts = MountOptions { read_only: false, write_prefix: Some("/.orpheus"), partition: None };
    block_on(Volume::mount(disk, cache, opts)).expect("mount")
}

pub fn stamp() -> Stamp {
    Stamp { year: 2026, month: 11, day: 28, hour: 14, minute: 5, second: 0 }
}

/// The library (if built) and its journal, as `orpheus_library::find_song`
/// answers.
#[derive(Default)]
pub struct Lib {
    pub lib: Option<Library>,
    pub asked: Vec<(String, String)>,
}

impl<'c> Catalog<'c, RamDisk> for Lib {
    fn has_library(&self) -> bool {
        self.lib.is_some()
    }

    async fn find(&mut self, vol: &mut Vol<'c>, artist: &str, title: &str) -> Option<Song> {
        self.asked.push((artist.into(), title.into()));
        let lib = self.lib;
        let mut h = Handles::new();
        std::future::poll_fn(|cx| {
            let io = CardIo::new_in(vol, cx, &mut h, Mode::Read, LIBRARY_DIR);
            let r = orpheus_library::find_song(lib.as_ref(), &mut io.store(), artist, title).ok().flatten();
            let _ = io.close_all();
            Poll::Ready(r)
        })
        .await
    }
}

/// Build (or update) the library on the volume.
pub fn build_library(vol: &mut Vol<'_>) -> Library {
    let mut scratch = vec![0u8; 16 * 1024];
    let mut h = Handles::new();
    let mut e = DirEntry::new();
    let mut tags = TagState::new();
    let cfg = orpheus_library::Config { serial: vol.serial(), ..orpheus_library::Config::default() };
    let l = block_on(std::future::poll_fn(|cx| {
        let io = CardIo::new_in(vol, cx, &mut h, Mode::Write { alt: false }, LIBRARY_DIR);
        let mut b = Builder::new(&mut scratch, cfg).unwrap();
        let mut out = None;
        for _ in 0..1_000_000 {
            let mut src = CardTags::new(&io, &mut tags, &mut e);
            if let Progress::Done(l) = b.step(&mut io.store(), &mut src, 64).unwrap() {
                out = Some(l);
                break;
            }
        }
        io.close_all().unwrap();
        Poll::Ready(out)
    }));
    l.expect("library built")
}

struct VecStage<'a>(&'a [u8]);

impl Stage for VecStage<'_> {
    fn bytes(&self, at: usize, len: usize) -> &[u8] {
        &self.0[at..at + len]
    }
}

/// What a tape did.
pub struct Taped {
    pub end: End,
    pub deck: Deck,
    pub notes: Vec<Told>,
    pub lost_frames: u64,
}

/// Options of a run.
#[derive(Clone, Copy, Default)]
pub struct Run {
    /// Minutes of ring.
    pub ring_min: u32,
    /// Frames during which the card does only the ring (a slow card).
    pub slow: Option<(u64, u64)>,
    /// Frames during which the card does nothing (a stalled card).
    pub stall: Option<(u64, u64)>,
    /// Frames during which a song being extracted makes no progress (the
    /// player's extraction slower than the radio): the rest of the card
    /// work goes on.
    pub hold_extract: Option<(u64, u64)>,
    pub no_clock: bool,
}

/// Record `prog` onto the volume.
pub fn record(vol: &mut Vol<'_>, prog: &Prog, cfg: Config, cat: &mut Lib, run: Run) -> Result<Taped, End> {
    let deck = Deck::new(cfg, if run.no_clock { None } else { Some(stamp()) });
    let want = Live::ring_frames_for(&cfg, run.ring_min.max(1));
    let (mut card, frames) =
        block_on(Card::start(vol, deck, want, vec![0i16; BUF_SAMPLES])).map_err(|(e, _)| e)?;
    let stage_bytes = 32 * 1024;
    let live = RefCell::new(Live::new(cfg, stage_bytes, frames, 101_900));
    live.borrow_mut().station_info("TEST FM", 10);
    let mut stage = vec![0u8; stage_bytes];
    let mut read = vec![0u8; READ_BYTES];
    let mut out = vec![0u8; MAX_BLOCK_BYTES];
    let mut notes = Vec::new();
    let mut ev = prog.events.clone();
    ev.sort_by_key(|(f, _)| *f);
    let mut next = 0;
    let block = 1024usize;
    let mut buf = vec![0i16; block * 2];
    let total = prog.frames();
    let mut f = 0u64;
    let mut end = None;
    let mut pump = |card: &mut Card<Vec<i16>>, stage: &[u8], f: u64, notes: &mut Vec<Told>| -> Option<End> {
        let within = |r: Option<(u64, u64)>| r.is_some_and(|(a, b)| (a..b).contains(&f));
        if within(run.stall) {
            return None;
        }
        for _ in 0..64 {
            if within(run.hold_extract) && card.work(&live) == Work::Extract {
                return None;
            }
            let a = if within(run.slow) {
                if block_on(card.ring_step(vol, &live, &VecStage(stage), &mut read)) {
                    Activity::Ring
                } else {
                    Activity::Idle
                }
            } else {
                block_on(card.step(vol, &live, &VecStage(stage), cat, &mut read, &mut out))
            };
            while let Some(n) = card.deck.take_note() {
                notes.push(n);
            }
            match a {
                Activity::Idle => return None,
                Activity::Finished(e) => return Some(e),
                _ => {}
            }
        }
        None
    };
    while f < total && end.is_none() {
        while next < ev.len() && ev[next].0 <= f {
            let mut l = live.borrow_mut();
            match &ev[next].1 {
                Ev::Rds { generation, running, source, title, artist } => {
                    l.rds(&Rds {
                        generation: *generation,
                        running: *running,
                        source: *source,
                        title,
                        artist,
                    });
                }
                Ev::Ps(ps) => l.station_info(ps, 10),
                Ev::Station(k) => l.station(*k),
                Ev::Pause(p) => l.pause(*p),
            }
            next += 1;
        }
        let n = (total - f).min(block as u64) as usize;
        buf[..n * 2].copy_from_slice(&prog.pcm[f as usize * 2..(f as usize + n) * 2]);
        live.borrow_mut().capture(&mut buf[..n * 2], &mut |at, b| stage[at..at + b.len()].copy_from_slice(b));
        f += n as u64;
        end = pump(&mut card, &stage, f, &mut notes);
    }
    live.borrow_mut().stop();
    let mut guard = 0;
    let end = loop {
        if let Some(e) = end {
            break e;
        }
        guard += 1;
        assert!(guard < 1_000_000, "the tape never finished");
        let a = block_on(card.step(vol, &live, &VecStage(&stage), cat, &mut read, &mut out));
        while let Some(n) = card.deck.take_note() {
            notes.push(n);
        }
        if let Activity::Finished(e) = a {
            break e;
        }
    };
    let (deck, _, _) = block_on(card.close(vol));
    let lost_frames = live.borrow().lost_frames();
    Ok(Taped { end, deck, notes, lost_frames })
}

/// Files of a folder (name, size), sorted.
pub fn list(vol: &mut Vol<'_>, dir: &str) -> Vec<(String, u64)> {
    let mut out = Vec::new();
    let Ok(mut c) = block_on(vol.open_dir(dir)) else { return out };
    let mut e = DirEntry::new();
    while block_on(vol.read_dir(&mut c, &mut e)).unwrap_or(false) {
        if !e.name().starts_with('.') {
            out.push((e.name().to_string(), e.size()));
        }
    }
    out.sort();
    out
}

pub fn read_file(vol: &mut Vol<'_>, path: &str) -> Vec<u8> {
    let mut f = block_on(vol.open(path, OpenMode::Read)).unwrap_or_else(|e| panic!("{path}: {e:?}"));
    let mut v = vec![0u8; f.size() as usize];
    let n = block_on(vol.read_exact_or_eof(&mut f, &mut v)).unwrap();
    v.truncate(n);
    v
}

/// A file deleted outside the player (no journal row).
pub fn delete_outside(vol: &mut Vol<'_>, path: &str) {
    vol.set_write_prefix(None);
    block_on(vol.remove(path)).unwrap();
    block_on(vol.flush()).unwrap();
    vol.set_write_prefix(Some("/.orpheus"));
}

/// An album track copied to the card: a short WAV with tags.
pub fn album_track(vol: &mut Vol<'_>, dir: &str, name: &str, artist: &str, title: &str) {
    use orpheus_rec::encoder::{Encoder, MAX_HEADER};
    let t = orpheus_tape::tags::Tags {
        title,
        artist,
        album: "An Album",
        track: 1,
        date: "2020",
        genre: "Pop",
        comment: "",
        album_artist: "",
        partial: false,
    };
    let mut trailer = vec![0u8; orpheus_tape::tags::MAX];
    let k = orpheus_tape::tags::wav_trailer(&t, &mut trailer);
    let p = orpheus_rec::Params { rate: 16_000, channels: 2, format: orpheus_rec::Format::Wav, level: 1 };
    let mut enc = Encoder::new(p, vec![0i16; BUF_SAMPLES]);
    let mut audio = Vec::new();
    let mut blk = vec![0u8; MAX_BLOCK_BYTES];
    let pcm = vec![1000i16; 16_000 * 2];
    let mut rest = &pcm[..];
    while !rest.is_empty() {
        let n = enc.push(rest);
        rest = &rest[n..];
        if enc.ready() {
            let m = enc.encode(&mut blk);
            audio.extend_from_slice(&blk[..m]);
        }
    }
    let m = enc.encode(&mut blk);
    audio.extend_from_slice(&blk[..m]);
    let mut h = [0u8; MAX_HEADER];
    let hn = enc.header(&mut h, k as u32);
    let mut file = h[..hn].to_vec();
    file.extend(audio);
    file.extend_from_slice(&trailer[..k]);
    vol.set_write_prefix(None);
    let mut d = String::new();
    for part in dir.split('/').filter(|s| !s.is_empty()) {
        d.push('/');
        d.push_str(part);
        let _ = block_on(vol.create_dir(&d));
    }
    let mut f = block_on(vol.open(&format!("{dir}/{name}"), OpenMode::CreateNew)).unwrap();
    block_on(vol.write(&mut f, &file)).unwrap();
    block_on(vol.close(f)).unwrap();
    block_on(vol.flush()).unwrap();
    vol.set_write_prefix(Some("/.orpheus"));
}
