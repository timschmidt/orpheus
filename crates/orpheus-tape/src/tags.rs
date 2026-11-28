//! Tags of a taped song, in the format's own place (05 §7.3.1): a FLAC
//! `VORBIS_COMMENT` block after STREAMINFO; for WAV a `LIST`/`INFO` chunk
//! (Latin-1, what other players read) and an `id3 ` chunk (ID3v2.4,
//! UTF-8, which `orpheus-meta` prefers) after the audio.
//!
//! Title, Artist, Album = the tape's folder name, Track number, Date (the
//! recording date), Genre = the PTY name, Comment = "Recorded from FM
//! 101.90 Station on YYYY-MM-DD HH:MM", Album artist = "Radio mixtapes",
//! and `ORPHEUS_PARTIAL=1` for an incomplete recording (also said in the
//! INFO comment).

use crate::text::Text;

/// What a song's tags say.
#[derive(Clone, Copy, Debug)]
pub struct Tags<'a> {
    pub title: &'a str,
    pub artist: &'a str,
    pub album: &'a str,
    pub track: u16,
    /// "YYYY-MM-DD" (empty: the clock was not set).
    pub date: &'a str,
    pub genre: &'a str,
    pub comment: &'a str,
    pub album_artist: &'a str,
    pub partial: bool,
}

/// Largest tag block written here (five names of at most 128 bytes, a
/// comment of 256, the headers).
pub const MAX: usize = 2048;

struct W<'o> {
    out: &'o mut [u8],
    n: usize,
}

impl W<'_> {
    fn put(&mut self, b: &[u8]) {
        if let Some(d) = self.out.get_mut(self.n..self.n + b.len()) {
            d.copy_from_slice(b);
        }
        self.n += b.len();
    }
    fn u32le(&mut self, v: u32) {
        self.put(&v.to_le_bytes());
    }
    fn at32le(&mut self, at: usize, v: u32) {
        if let Some(d) = self.out.get_mut(at..at + 4) {
            d.copy_from_slice(&v.to_le_bytes());
        }
    }
}

/// Every chunk and frame id and key, in one constant: the player keeps
/// constants of at most 32 bytes resident (in the 61 KB of always-loaded
/// RAM), larger ones are paged.
static IDS: &[u8; 107] = b"LISTINFOINAMIARTIPRDITRKICRDIGNRICMTid3 TIT2TPE1TALBTRCKTDRCTCONTPE2COMMTXXXeng\0ID3\x04ORPHEUS_PARTIAL\0Orpheus";

/// Four bytes of [`IDS`] at `i` (in fours).
fn id(i: usize) -> &'static [u8] {
    IDS.get(4 * i..4 * i + 4).unwrap_or(&[])
}

/// The Vorbis keys, in the order of [`fields`].
static KEYS: &str = "TITLE ARTIST ALBUM TRACKNUMBER DATE GENRE COMMENT ALBUMARTIST ORPHEUS_PARTIAL";

fn track_text(n: u16) -> Text<8> {
    let mut t = Text::new();
    t.push_num(u32::from(n), 1);
    t
}

/// The fields' values, in the order of [`KEYS`] (empty: left out).
fn fields<'a>(t: &'a Tags<'a>, track: &'a str) -> [&'a str; 9] {
    [
        t.title,
        t.artist,
        t.album,
        if t.track == 0 { "" } else { track },
        t.date,
        t.genre,
        t.comment,
        t.album_artist,
        if t.partial { "1" } else { "" },
    ]
}

/// A FLAC `VORBIS_COMMENT` metadata block (header included, marked the
/// last block); returns its length.
pub fn vorbis_block(t: &Tags<'_>, out: &mut [u8]) -> usize {
    let track = track_text(t.track);
    let f = fields(t, track.as_str());
    let mut w = W { out, n: 4 };
    let vendor = &IDS[100..107];
    w.u32le(vendor.len() as u32);
    w.put(vendor);
    let count = f.iter().filter(|v| !v.is_empty()).count();
    w.u32le(count as u32);
    for (k, v) in KEYS.split(' ').zip(f) {
        if v.is_empty() {
            continue;
        }
        w.u32le((k.len() + 1 + v.len()) as u32);
        w.put(k.as_bytes());
        w.put(b"=");
        w.put(v.as_bytes());
    }
    let body = w.n - 4;
    let n = w.n;
    if let Some(h) = w.out.get_mut(..4) {
        h.copy_from_slice(&[0x80 | 4, (body >> 16) as u8, (body >> 8) as u8, body as u8]);
    }
    n
}

/// An INFO text: Latin-1 (`?` for what it cannot hold), NUL-terminated,
/// padded to an even length.
fn info_sub(w: &mut W<'_>, id: &[u8], s: &str) {
    if s.is_empty() {
        return;
    }
    let n = s.chars().count().min(254);
    w.put(id);
    w.u32le(n as u32 + 1);
    for c in s.chars().take(n) {
        w.put(&[u8::try_from(u32::from(c)).unwrap_or(b'?')]);
    }
    w.put(&[0]);
    if (n + 1) % 2 == 1 {
        w.put(&[0]);
    }
}

fn syncsafe(n: usize) -> [u8; 4] {
    [(n >> 21) as u8 & 0x7F, (n >> 14) as u8 & 0x7F, (n >> 7) as u8 & 0x7F, n as u8 & 0x7F]
}

fn id3_frame(w: &mut W<'_>, id: &[u8], prefix: &[u8], s: &str) {
    if s.is_empty() {
        return;
    }
    w.put(id);
    w.put(&syncsafe(1 + prefix.len() + s.len()));
    w.put(&[0, 0, 3]);
    w.put(prefix);
    w.put(s.as_bytes());
}

/// The chunks after a WAV file's audio: `LIST`/`INFO` and `id3 `; returns
/// their length (even).
pub fn wav_trailer(t: &Tags<'_>, out: &mut [u8]) -> usize {
    let track = track_text(t.track);
    let mut cmt = Text::<320>::new();
    cmt.push(t.comment);
    if t.partial {
        if !cmt.is_empty() {
            cmt.push(" ");
        }
        cmt.push("(incomplete: ORPHEUS_PARTIAL=1)");
    }
    let mut w = W { out, n: 0 };
    // LIST/INFO.
    w.put(id(0));
    let size_at = w.n;
    w.u32le(0);
    w.put(id(1));
    let info = [
        t.title,
        t.artist,
        t.album,
        if t.track == 0 { "" } else { track.as_str() },
        t.date,
        t.genre,
        cmt.as_str(),
    ];
    for (i, v) in info.into_iter().enumerate() {
        info_sub(&mut w, id(2 + i), v);
    }
    let list = w.n - size_at - 4;
    w.at32le(size_at, list as u32);
    // id3 (v2.4, UTF-8 frames).
    w.put(id(9));
    let chunk_at = w.n;
    w.u32le(0);
    let tag_at = w.n;
    w.put(id(20));
    w.put(&[0, 0, 0, 0, 0, 0]);
    let frames_at = w.n;
    let frames = [
        t.title,
        t.artist,
        t.album,
        if t.track == 0 { "" } else { track.as_str() },
        t.date,
        t.genre,
        t.album_artist,
    ];
    for (i, v) in frames.into_iter().enumerate() {
        id3_frame(&mut w, id(10 + i), &[], v);
    }
    id3_frame(&mut w, id(17), id(19), t.comment);
    if t.partial {
        // "ORPHEUS_PARTIAL" and its NUL: the key, then the value.
        id3_frame(&mut w, id(18), &IDS[84..100], "1");
    }
    let frames = w.n - frames_at;
    let ss = syncsafe(frames);
    if let Some(d) = w.out.get_mut(tag_at + 6..tag_at + 10) {
        d.copy_from_slice(&ss);
    }
    let chunk = w.n - chunk_at - 4;
    w.at32le(chunk_at, chunk as u32);
    if chunk % 2 == 1 {
        w.put(&[0]);
    }
    w.n
}
