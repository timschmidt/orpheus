//! The item on air (05 §7.3.1, FM-2): title, artist, album and band of the
//! song a station is playing, as RadioText Plus names it (exact, in
//! [`crate::rds`]) or as this module reads it from the RadioText itself
//! when the station sends no RT+ (lower confidence: [`parse`] and the
//! slogan learning of [`Patterns`]).
//!
//! * [`Item`]: the names as a stable copy (they outlive the RadioText they
//!   came from: a station alternates its text between the song and its
//!   slogans while the song plays), the item's generation (a new song is a
//!   new generation), whether it is running, and where it came from.
//! * [`parse`]: "Artist - Title", "Artist – Title", "Title by Artist",
//!   "Now playing: …", "NOW: …" and a few more; texts about other songs
//!   ("Next: …"), phone numbers and web addresses are not items.
//! * [`Patterns`]: a station's own repeating texts that look like songs
//!   ("Radio X - Your #1 hit station") are learnt and ignored: a text seen
//!   again after two other song texts were first seen since it was is a
//!   slogan, not a song. Eight texts per station, deterministic, no time.
//!
//! Text is bytes of the RDS character set (ASCII in 0x20–0x7E); the parser
//! folds ASCII case only, and also accepts the UTF-8 en and em dash so
//! that it works on UTF-8 text as well.

use core::ops::Range;

/// Bytes of an item's names together (they are parts of one RadioText of
/// at most 64 characters).
pub const ITEM_LEN: usize = 64;

/// The fields of an [`Item`].
pub mod field {
    pub const TITLE: usize = 0;
    pub const ARTIST: usize = 1;
    pub const ALBUM: usize = 2;
    pub const BAND: usize = 3;
    pub const COUNT: usize = 4;
}

/// Where an item's names came from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Source {
    /// No item (no RDS yet, a new station, or RT+ announced and nothing
    /// tagged yet).
    None,
    /// RadioText Plus (exact: the station tagged the names).
    RtPlus,
    /// A RadioText pattern (lower confidence).
    Pattern,
}

const SRC_MASK: u8 = 3;
const SRC_RTPLUS: u8 = 1;
const SRC_PATTERN: u8 = 2;
const RUNNING: u8 = 4;

/// The current item: its names (raw RDS bytes, trimmed; convert with
/// [`crate::rds::to_utf8`]), generation, running state and source.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Item {
    text: [u8; ITEM_LEN],
    len: [u8; field::COUNT],
    gen_: u8,
    flags: u8,
}

impl Default for Item {
    fn default() -> Self {
        Item::new()
    }
}

impl Item {
    #[must_use]
    pub const fn new() -> Item {
        Item { text: [0; ITEM_LEN], len: [0; field::COUNT], gen_: 0, flags: 0 }
    }

    /// One field ([`field`]); empty when the item has none.
    #[must_use]
    pub fn field(&self, f: usize) -> &[u8] {
        let start: usize = self.len.iter().take(f).map(|&l| usize::from(l)).sum();
        let n = self.len.get(f).map_or(0, |&l| usize::from(l));
        self.text.get(start..start + n).unwrap_or(&[])
    }

    #[must_use]
    pub fn title(&self) -> &[u8] {
        self.field(field::TITLE)
    }

    #[must_use]
    pub fn artist(&self) -> &[u8] {
        self.field(field::ARTIST)
    }

    #[must_use]
    pub fn album(&self) -> &[u8] {
        self.field(field::ALBUM)
    }

    #[must_use]
    pub fn band(&self) -> &[u8] {
        self.field(field::BAND)
    }

    /// Who performs it: the artist, or else the band.
    #[must_use]
    pub fn performer(&self) -> &[u8] {
        let a = self.artist();
        if a.is_empty() { self.band() } else { a }
    }

    /// The item has a title or a performer.
    #[must_use]
    pub fn named(&self) -> bool {
        !self.title().is_empty() || !self.performer().is_empty()
    }

    /// The generation: changes (wrapping) whenever a new item starts — an
    /// RT+ item toggle, a new pattern item, a new station — and stays the
    /// same while the names fill in or are corrected. A pattern item that
    /// was interrupted once by a text not yet known as a slogan comes back
    /// with its own generation.
    #[must_use]
    pub const fn generation(&self) -> u8 {
        self.gen_
    }

    /// Whether the item is on air: RT+ item running bit; a pattern item is
    /// running while it is the item; no item is not running.
    #[must_use]
    pub const fn running(&self) -> bool {
        self.flags & RUNNING != 0
    }

    #[must_use]
    pub const fn source(&self) -> Source {
        match self.flags & SRC_MASK {
            SRC_RTPLUS => Source::RtPlus,
            SRC_PATTERN => Source::Pattern,
            _ => Source::None,
        }
    }

    /// A new item (no names yet).
    pub(crate) fn begin(&mut self, src: Source, running: bool) {
        self.gen_ = self.gen_.wrapping_add(1);
        self.len = [0; field::COUNT];
        self.flags = match src {
            Source::None => 0,
            Source::RtPlus => SRC_RTPLUS,
            Source::Pattern => SRC_PATTERN,
        } | if running { RUNNING } else { 0 };
    }

    pub(crate) fn set_running(&mut self, on: bool) -> bool {
        if self.running() == on {
            return false;
        }
        self.flags ^= RUNNING;
        true
    }

    pub(crate) fn set_generation(&mut self, g: u8) {
        self.gen_ = g;
    }

    /// Set the names (each trimmed; later fields cut when they do not fit
    /// together). Returns whether anything changed.
    pub(crate) fn set_names(&mut self, f: [&[u8]; field::COUNT]) -> bool {
        let mut text = [0u8; ITEM_LEN];
        let mut len = [0u8; field::COUNT];
        let mut at = 0;
        for (l, s) in len.iter_mut().zip(f) {
            let s = trim(s);
            let n = s.len().min(ITEM_LEN - at);
            if let (Some(dst), Some(src)) = (text.get_mut(at..at + n), s.get(..n)) {
                dst.copy_from_slice(src);
            }
            *l = n as u8;
            at += n;
        }
        if len == self.len && text.get(..at) == self.text.get(..at) {
            return false;
        }
        self.text = text;
        self.len = len;
        true
    }

    /// Hash of title and artist (case and punctuation folded; 0 = none).
    #[must_use]
    pub fn names_hash(&self) -> u16 {
        if self.named() { names_hash(self.performer(), self.title()) } else { 0 }
    }
}

/// Spaces trimmed at both ends.
#[must_use]
pub fn trim(s: &[u8]) -> &[u8] {
    let start = s.iter().position(|&c| c != b' ').unwrap_or(s.len());
    let end = s.iter().rposition(|&c| c != b' ').map_or(start, |e| e + 1);
    s.get(start..end).unwrap_or(&[])
}

/// FNV-1a over the letters and digits of `parts` (ASCII case folded,
/// bytes ≥ 0x80 kept, everything else skipped), folded to 16 bits; never 0.
#[must_use]
pub fn names_hash(a: &[u8], b: &[u8]) -> u16 {
    let mut h: u32 = 0x811C_9DC5;
    for (i, part) in [a, b].into_iter().enumerate() {
        if i > 0 {
            h = (h ^ 0x1F).wrapping_mul(0x0100_0193);
        }
        for &c in part {
            if c.is_ascii_alphanumeric() || c >= 0x80 {
                h = (h ^ u32::from(c.to_ascii_lowercase())).wrapping_mul(0x0100_0193);
            }
        }
    }
    let v = (h ^ (h >> 16)) as u16;
    if v == 0 { 1 } else { v }
}

/// Artist and title of a song text, as ranges into it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Parsed {
    pub artist: Range<usize>,
    pub title: Range<usize>,
}

/// Lead-ins stripped before the names (ASCII, lower case; matched with
/// ASCII case folded).
const LEAD_INS: [&[u8]; 16] = [
    b"now playing:",
    b"now playing",
    b"nowplaying:",
    b"now on air:",
    b"on air now:",
    b"on air:",
    b"now:",
    b"playing now:",
    b"playing:",
    b"currently playing:",
    b"np:",
    b"you're listening to",
    b"you are listening to",
    b"listening to",
    b"jetzt:",
    b"en ce moment:",
];

/// Lead-ins of texts that are not about the song on air.
const NOT_ITEMS: [&[u8]; 14] = [
    b"next:",
    b"next up",
    b"up next",
    b"coming up",
    b"coming next",
    b"later:",
    b"previously",
    b"last song",
    b"last played",
    b"before:",
    b"news:",
    b"traffic:",
    b"weather:",
    b"danach:",
];

/// Separators between artist and title, the artist first.
const DASHES: [&[u8]; 4] = [b" - ", b" -- ", b" \xE2\x80\x93 ", b" \xE2\x80\x94 "];

fn lower(c: u8) -> u8 {
    c.to_ascii_lowercase()
}

fn starts_ci(s: &[u8], p: &[u8]) -> bool {
    s.len() >= p.len() && s.iter().zip(p).all(|(&a, &b)| lower(a) == b)
}

/// First (or last) position of `p` (lower case) in `s`, ASCII case folded.
fn find_ci(s: &[u8], p: &[u8], last: bool) -> Option<usize> {
    if p.is_empty() || s.len() < p.len() {
        return None;
    }
    let n = s.len() - p.len();
    let hit = |i: usize| s.get(i..).is_some_and(|t| starts_ci(t, p));
    if last { (0..=n).rev().find(|&i| hit(i)) } else { (0..=n).find(|&i| hit(i)) }
}

/// `r` with spaces and the given edge characters removed at both ends.
fn trim_range(s: &[u8], mut r: Range<usize>, edge: &[u8]) -> Range<usize> {
    let strip = |c: u8| c == b' ' || edge.contains(&c);
    while r.start < r.end && s.get(r.start).is_some_and(|&c| strip(c)) {
        r.start += 1;
    }
    while r.end > r.start && s.get(r.end - 1).is_some_and(|&c| strip(c)) {
        r.end -= 1;
    }
    r
}

/// A plausible name: a letter (or a digit, in a title: "1999"), at most
/// four digits, no web or mail address; no colon in an artist.
fn plausible(s: &[u8], artist: bool) -> bool {
    let letter = s.iter().any(|&c| c.is_ascii_alphabetic() || c >= 0x80 || (!artist && c.is_ascii_digit()));
    let digits = s.iter().filter(|c| c.is_ascii_digit()).count();
    let web =
        [b"www.".as_slice(), b"http", b"://", b".com", b"@"].iter().any(|p| find_ci(s, p, false).is_some());
    // An unknown lead-in ("Traffic: A1 - …") leaves a colon in the artist.
    letter && digits <= 4 && !web && !(artist && s.contains(&b':'))
}

/// Artist and title of a RadioText that names a song, or `None`.
#[must_use]
pub fn parse(text: &[u8]) -> Option<Parsed> {
    let mut r = trim_range(text, 0..text.len(), &[]);
    // "Artist - Title | Station" and "… // …": the first part.
    for cut in [b" | ".as_slice(), b" // "] {
        if let Some(i) = text.get(r.clone()).and_then(|s| find_ci(s, cut, false)) {
            r.end = r.start + i;
        }
    }
    let s = text.get(r.clone())?;
    if NOT_ITEMS.iter().any(|p| starts_ci(s, p)) {
        return None;
    }
    if let Some(p) = LEAD_INS.iter().find(|p| starts_ci(s, p)) {
        r.start += p.len();
        r = trim_range(text, r, b":-");
    }
    let s = text.get(r.clone())?;
    let (artist, title) =
        if let Some((i, n)) = DASHES.iter().find_map(|d| find_ci(s, d, false).map(|i| (i, d.len()))) {
            (r.start..r.start + i, r.start + i + n..r.end)
        } else {
            let i = find_ci(s, b" by ", true)?;
            (r.start + i + 4..r.end, r.start..r.start + i)
        };
    let quotes = b"\"'";
    let artist = trim_range(text, artist, b"\"");
    let title = trim_range(text, title, quotes);
    let ok = |r: &Range<usize>, a| text.get(r.clone()).is_some_and(|s| !s.is_empty() && plausible(s, a));
    (ok(&artist, true) && ok(&title, false)).then_some(Parsed { artist, title })
}

/// Texts remembered per station.
pub const SLOGANS: usize = 8;

/// RadioText pattern items and the station's slogans (state for one
/// station; [`crate::rds::Rds`] resets it with the station).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Patterns {
    /// Hash of each remembered song-like text (0 = free).
    hash: [u16; SLOGANS],
    /// [`Patterns::songs`] when the text was first seen.
    first: [u8; SLOGANS],
    /// Sighting stamp when last seen (least recently seen goes first).
    last: [u8; SLOGANS],
    /// Texts learnt as slogans.
    slogan: u8,
    /// New song-like texts seen (wrapping).
    songs: u8,
    stamp: u8,
    /// The current pattern item's hash, the one before it and its
    /// generation, and how often the current one was seen.
    cur: u16,
    prev: u16,
    prev_gen: u8,
    seen: u8,
    /// The generation of the newest pattern item (after an interruption
    /// the item's own is older: the next new item counts on from this).
    hi: u8,
}

impl Default for Patterns {
    fn default() -> Self {
        Patterns::new()
    }
}

impl Patterns {
    #[must_use]
    pub const fn new() -> Patterns {
        Patterns {
            hash: [0; SLOGANS],
            first: [0; SLOGANS],
            last: [0; SLOGANS],
            slogan: 0,
            songs: 0,
            stamp: 0,
            cur: 0,
            prev: 0,
            prev_gen: 0,
            seen: 0,
            hi: 0,
        }
    }

    /// Whether the text with hash `h` was learnt as a slogan.
    #[must_use]
    pub fn is_slogan(&self, h: u16) -> bool {
        self.find(h).is_some_and(|i| self.slogan & (1 << i) != 0)
    }

    /// Slogans learnt.
    #[must_use]
    pub fn slogans(&self) -> u32 {
        self.slogan.count_ones()
    }

    fn find(&self, h: u16) -> Option<usize> {
        if h == 0 { None } else { self.hash.iter().position(|&x| x == h) }
    }

    /// A free slot, or the least recently seen text (a slogan only when
    /// all are).
    fn victim(&self) -> usize {
        if let Some(i) = self.hash.iter().position(|&x| x == 0) {
            return i;
        }
        let age = |i: usize| self.last.get(i).map_or(0, |&l| self.stamp.wrapping_sub(l));
        let pick = |slogans: bool| {
            (0..SLOGANS)
                .filter(|&i| (self.slogan & (1 << i) != 0) == slogans)
                .max_by_key(|&i| (age(i), SLOGANS - i))
        };
        pick(false).or_else(|| pick(true)).unwrap_or(0)
    }

    /// A stable RadioText (complete and confirmed, seen once per change):
    /// updates `item` when it names a new song. Returns whether the item
    /// changed.
    pub fn on_text(&mut self, text: &[u8], item: &mut Item) -> bool {
        let Some(p) = parse(text) else { return false };
        let artist = text.get(p.artist).unwrap_or(&[]);
        let title = text.get(p.title).unwrap_or(&[]);
        let h = names_hash(artist, title);
        self.stamp = self.stamp.wrapping_add(1);
        let mine = item.source() == Source::Pattern;
        if let Some(i) = self.find(h) {
            if let Some(l) = self.last.get_mut(i) {
                *l = self.stamp;
            }
            if mine && h == self.cur {
                self.seen = self.seen.saturating_add(1);
                return false;
            }
            let bit = 1u8 << i;
            if self.slogan & bit != 0 {
                return false;
            }
            if self.first.get(i).is_some_and(|&f| self.songs.wrapping_sub(f) >= 2) {
                // Seen again after two other songs began: the station's own.
                self.slogan |= bit;
                return false;
            }
            if mine && h == self.prev && self.seen <= 1 {
                // The item before an interruption seen once: it goes on.
                let g = item.generation();
                item.set_generation(self.prev_gen);
                item.set_names([title, artist, &[], &[]]);
                self.prev_gen = g;
                self.prev = self.cur;
                self.cur = h;
                self.seen = 2;
                return true;
            }
            // A known text that is not the item does not take over.
            return false;
        }
        let i = self.victim();
        self.songs = self.songs.wrapping_add(1);
        let bit = 1u8 << i;
        self.slogan &= !bit;
        if let (Some(hh), Some(f), Some(l)) =
            (self.hash.get_mut(i), self.first.get_mut(i), self.last.get_mut(i))
        {
            *hh = h;
            *f = self.songs;
            *l = self.stamp;
        }
        self.prev = if mine { self.cur } else { 0 };
        self.prev_gen = item.generation();
        self.cur = h;
        self.seen = 1;
        if mine {
            item.set_generation(self.hi);
        }
        item.begin(Source::Pattern, true);
        self.hi = item.generation();
        item.set_names([title, artist, &[], &[]]);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::format;
    use std::string::String;
    use std::vec::Vec;

    fn p(s: &str) -> Option<(String, String)> {
        let b = s.as_bytes();
        parse(b).map(|r| {
            (
                String::from_utf8(b[r.artist].to_vec()).unwrap(),
                String::from_utf8(b[r.title].to_vec()).unwrap(),
            )
        })
    }

    fn some(a: &str, t: &str) -> Option<(String, String)> {
        Some((a.into(), t.into()))
    }

    #[test]
    fn song_texts() {
        assert_eq!(p("Queen - Bohemian Rhapsody"), some("Queen", "Bohemian Rhapsody"));
        assert_eq!(p("  QUEEN  -  Bohemian Rhapsody  "), some("QUEEN", "Bohemian Rhapsody"));
        assert_eq!(p("Daft Punk \u{2013} One More Time"), some("Daft Punk", "One More Time"));
        assert_eq!(p("Daft Punk \u{2014} Around the World"), some("Daft Punk", "Around the World"));
        assert_eq!(p("Moby -- Porcelain"), some("Moby", "Porcelain"));
        assert_eq!(p("Now playing: Adele - Hello"), some("Adele", "Hello"));
        assert_eq!(p("NOW PLAYING Adele - Hello"), some("Adele", "Hello"));
        assert_eq!(p("Now playing - Adele - Hello"), some("Adele", "Hello"));
        assert_eq!(p("NOW: Coldplay - Yellow"), some("Coldplay", "Yellow"));
        assert_eq!(p("On air: Muse - Uprising"), some("Muse", "Uprising"));
        assert_eq!(p("You're listening to Blur - Song 2"), some("Blur", "Song 2"));
        assert_eq!(p("Jetzt: Nena - 99 Luftballons"), some("Nena", "99 Luftballons"));
        assert_eq!(p("Hello by Adele"), some("Adele", "Hello"));
        assert_eq!(p("\"Stand by Me\" by Ben E. King"), some("Ben E. King", "Stand by Me"));
        assert_eq!(p("Stand By Me BY Ben E. King"), some("Ben E. King", "Stand By Me"));
        assert_eq!(p("Jay-Z - Empire State of Mind"), some("Jay-Z", "Empire State of Mind"));
        assert_eq!(p("Prince - 1999"), some("Prince", "1999"));
        assert_eq!(p("The Beatles - Hey Jude | Radio Gold"), some("The Beatles", "Hey Jude"));
        assert_eq!(p("Air - Sexy Boy // Radio X"), some("Air", "Sexy Boy"));
        assert_eq!(p("Artist - Title - Remix"), some("Artist", "Title - Remix"));
        assert_eq!(p("np: AC/DC - Thunderstruck"), some("AC/DC", "Thunderstruck"));
        assert_eq!(p("Weather Report - Birdland"), some("Weather Report", "Birdland"));
    }

    #[test]
    fn not_song_texts() {
        for s in [
            "",
            "   ",
            "Radio Paradise",
            "Your #1 hit station",
            "Next: Adele - Hello",
            "Up next Queen - Innuendo",
            "Coming up: Muse - Uprising",
            "Previously: Muse - Uprising",
            "News: Minister - resigns",
            "Traffic: A1 - jam near the bridge",
            "Call 0800 123 456 - free",
            "07:00 - 10:00 The Morning Show",
            "Visit www.example.fm - win",
            "Hotline - 0800 12345",
            "studio@example.com - write to us",
            " - ",
            "Artist - ",
            " - Title",
            "by Somebody",
            "Title by ",
            "-",
        ] {
            assert_eq!(p(s), None, "{s:?}");
        }
    }

    #[test]
    fn item_fields_pack_and_cut() {
        let mut it = Item::new();
        assert_eq!(it.source(), Source::None);
        assert!(!it.named() && !it.running());
        it.begin(Source::RtPlus, true);
        assert_eq!(it.generation(), 1);
        assert!(it.set_names([b" Title ", b"Artist", b"", b"Band"]));
        assert!(!it.set_names([b"Title", b"Artist", b"", b"Band"]), "the same names");
        assert_eq!(
            (it.title(), it.artist(), it.album(), it.band()),
            (&b"Title"[..], &b"Artist"[..], &b""[..], &b"Band"[..])
        );
        assert_eq!(it.performer(), b"Artist");
        it.set_names([b"T", b"", b"", b"Band"]);
        assert_eq!(it.performer(), b"Band");
        // More than 64 bytes together: the later fields are cut.
        let long = [b'x'; 60];
        it.set_names([&long, b"Artist", b"Album", b""]);
        assert_eq!(it.title().len(), 60);
        assert_eq!(it.artist(), b"Arti");
        assert_eq!(it.album(), b"");
        assert_eq!(it.field(9), b"");
        assert!(it.set_running(false) && !it.set_running(false));
        assert_eq!(names_hash(b"Queen", b"Innuendo"), names_hash(b"QUEEN ", b"innuendo!"));
        assert_ne!(names_hash(b"Queen", b"Innuendo"), names_hash(b"Queeninnuendo", b""));
    }

    struct Station {
        pat: Patterns,
        item: Item,
    }

    impl Station {
        fn new() -> Station {
            Station { pat: Patterns::new(), item: Item::new() }
        }
        fn show(&mut self, s: &str) -> bool {
            self.pat.on_text(s.as_bytes(), &mut self.item)
        }
        fn now(&self) -> (String, String, u8) {
            (
                String::from_utf8(self.item.performer().to_vec()).unwrap(),
                String::from_utf8(self.item.title().to_vec()).unwrap(),
                self.item.generation(),
            )
        }
    }

    /// A station alternating each song's text with a slogan that looks
    /// like a song: the first song is interrupted once, then the slogan is
    /// learnt by the third song and never becomes the item.
    #[test]
    fn slogans_are_learnt() {
        let mut st = Station::new();
        let slogan = "Radio X - Your #1 hit station";
        let songs =
            ["Queen - Innuendo", "Moby - Porcelain", "Air - Sexy Boy", "Blur - Song 2", "Muse - Uprising"];
        let mut gens = Vec::new();
        for (k, song) in songs.iter().enumerate() {
            for round in 0..4 {
                st.show(song);
                let (a, t, g) = st.now();
                assert_eq!(format!("{a} - {t}"), *song, "song {k} round {round}");
                if round == 0 {
                    gens.push(g);
                }
                st.show(slogan);
                if k >= 2 && round >= 1 {
                    assert!(st.pat.is_slogan(names_hash(b"Radio X", b"Your #1 hit station")));
                }
                if k >= 1 {
                    assert_eq!(st.now().2, g, "the slogan does not take over (song {k})");
                }
            }
        }
        // Every song its own generation; the first one's came back after
        // the slogan's first sighting.
        gens.dedup();
        assert_eq!(gens.len(), songs.len());
        assert_eq!(st.pat.slogans(), 1);
    }

    /// Tuned in during the slogan: it and the first song alternate
    /// symmetrically, and the slogan keeps the item until the next song
    /// (a known limit, 05 §7.3.1); from then on it is the second song's
    /// companion and is learnt by the third.
    #[test]
    fn slogan_first_names_the_first_song() {
        let mut st = Station::new();
        let slogan = "Radio X - Your #1 hit station";
        for _ in 0..3 {
            st.show(slogan);
            st.show("Queen - Innuendo");
        }
        assert_eq!(st.now().1, "Your #1 hit station");
        for song in ["Moby - Porcelain", "Air - Sexy Boy", "Blur - Song 2"] {
            for _ in 0..3 {
                st.show(song);
                st.show(slogan);
                assert_eq!(format!("{} - {}", st.now().0, st.now().1), song);
            }
        }
        assert_eq!(st.pat.slogans(), 1);
    }

    /// A text that does not parse never changes the item; the same song
    /// again with other case or punctuation is the same item.
    #[test]
    fn talk_keeps_the_item_and_case_is_folded() {
        let mut st = Station::new();
        assert!(st.show("Adele - Hello"));
        let g = st.now().2;
        assert!(!st.show("Call us on 0800 123 456"));
        assert!(!st.show("ADELE - HELLO!"));
        assert!(!st.show("Your #1 hit station"));
        assert_eq!(st.now().2, g);
        assert!(st.show("Muse - Uprising"));
        assert_ne!(st.now().2, g);
    }

    /// Bounded: more texts than slots evict the least recently seen; a
    /// learnt slogan seen all the time stays learnt.
    #[test]
    fn table_is_bounded() {
        let mut st = Station::new();
        let slogan = "Radio X - Hits all day";
        for k in 0..40 {
            let song = format!("Artist {k} - Title {k}");
            st.show(&song);
            st.show(slogan);
            st.show(&song);
            assert_eq!(st.now().1, format!("Title {k}"));
        }
        assert!(st.pat.is_slogan(names_hash(b"Radio X", b"Hits all day")));
        assert!(st.pat.hash.iter().all(|&h| h != 0));
        assert_eq!(st.pat.slogans(), 1);
    }
}
