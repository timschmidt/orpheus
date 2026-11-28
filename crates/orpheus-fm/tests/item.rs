//! The item on air (FM-2, 05 §7.3.1) from recorded-style group sequences:
//! RadioText Plus (group 3A, then its tags in 11A beside the radio text in
//! 2A/2B) and, from stations without RT+, the RadioText patterns with
//! slogan learning. Groups are built as a station sends them, with other
//! groups (0A) in between, as on air.

use orpheus_fm::item::Source;
use orpheus_fm::pty;
use orpheus_fm::rds::{
    RT_LEN, Rds, Tag, changed, group_0a, group_2a, group_2b, group_3a, group_rtplus, to_utf8,
};
use orpheus_fm::region::Region;

const PI: u16 = 0xD3C1;
/// 11A, the usual carrier.
const CODE: u8 = 22;
const NONE: Tag = (0, 0, 0);

struct Air {
    r: Rds,
    pi: u16,
    n: u8,
    /// Every n-th group lost (block B in error); 0 = none.
    lose: u32,
    sent: u32,
}

fn rt64(s: &[u8]) -> [u8; RT_LEN] {
    let mut b = [b' '; RT_LEN];
    b[..s.len()].copy_from_slice(s);
    if s.len() < RT_LEN {
        b[s.len()] = 0x0D;
    }
    b
}

impl Air {
    fn new() -> Air {
        Air { r: Rds::new(), pi: PI, n: 0, lose: 0, sent: 0 }
    }

    fn send(&mut self, g: [u16; 4]) -> u8 {
        self.sent += 1;
        let bad = self.lose != 0 && self.sent % self.lose == 0;
        let ch = self.r.feed(g, 0, if bad { 3 } else { 0 });
        // Another group between (the service name), as on air.
        self.n = self.n.wrapping_add(1);
        self.r.feed(group_0a(self.pi, self.n % 4, b"RADIO X "), 0, 0);
        ch
    }

    /// One pass of a text (2A), every segment up to its end once.
    fn text(&mut self, s: &[u8], ab: bool) -> u8 {
        let t = rt64(s);
        let segs = (s.len() + 1).min(RT_LEN).div_ceil(4);
        let mut ch = 0;
        for seg in 0..segs {
            ch |= self.send(group_2a(self.pi, seg as u8, ab, &t));
        }
        ch
    }

    fn announce(&mut self) -> u8 {
        self.send(group_3a(self.pi, CODE))
    }

    fn tags(&mut self, toggle: bool, running: bool, t1: Tag, t2: Tag) -> u8 {
        self.send(group_rtplus(self.pi, CODE, toggle, running, t1, t2))
    }

    fn title(&self) -> String {
        utf8(self.r.item().title())
    }

    fn artist(&self) -> String {
        utf8(self.r.item().artist())
    }

    fn gen_(&self) -> u8 {
        self.r.item().generation()
    }
}

fn utf8(raw: &[u8]) -> String {
    let mut out = [0u8; 256];
    let n = to_utf8(raw, &mut out);
    String::from_utf8(out[..n].to_vec()).unwrap()
}

/// Tags of "Now: <artist> - <title>".
fn now_tags(artist: &str, title: &str) -> (Tag, Tag) {
    let a = 5u8;
    let t = a + artist.len() as u8 + 3;
    ((4, a, artist.len() as u8), (1, t, title.len() as u8))
}

fn now_text(artist: &str, title: &str) -> Vec<u8> {
    format!("Now: {artist} - {title}").into_bytes()
}

#[test]
fn rtplus_title_and_artist() {
    let mut air = Air::new();
    assert!(!air.r.rtplus());
    air.announce();
    assert!(air.r.rtplus());
    let (ta, tt) = now_tags("Queen", "Don't Stop Me Now");
    let text = now_text("Queen", "Don't Stop Me Now");
    let mut ch = air.tags(false, true, ta, tt);
    assert_ne!(ch & changed::ITEM, 0, "the first RT+ group starts an item");
    let g = air.gen_();
    assert_eq!(air.r.item().source(), Source::RtPlus);
    assert!(air.r.item().running() && !air.r.item().named());
    ch = air.text(&text, false);
    assert_eq!(air.title(), "", "the text once: not confirmed");
    ch |= air.tags(false, true, ta, tt);
    ch |= air.text(&text, false);
    assert_ne!(ch & changed::ITEM, 0);
    assert_eq!((air.artist().as_str(), air.title().as_str()), ("Queen", "Don't Stop Me Now"));
    assert_eq!(air.gen_(), g, "names fill in, same item");
    // Repeats change nothing.
    for _ in 0..3 {
        assert_eq!(air.text(&text, false) & changed::ITEM, 0);
        assert_eq!(air.tags(false, true, ta, tt) & changed::ITEM, 0);
    }
}

#[test]
fn tags_before_text_and_partial_text() {
    let mut air = Air::new();
    air.announce();
    let (ta, tt) = now_tags("Adele", "Hello");
    for _ in 0..3 {
        air.tags(false, true, ta, tt);
    }
    // Half the text, twice: not complete.
    let text = now_text("Adele", "Hello");
    let t = rt64(&text);
    for _ in 0..2 {
        for seg in 0..3 {
            air.send(group_2a(PI, seg, false, &t));
        }
    }
    assert_eq!(air.r.rt(), b"Now: Adele -");
    assert!(!air.r.item().named(), "partial text: no names");
    air.text(&text, false);
    air.text(&text, false);
    assert_eq!((air.artist().as_str(), air.title().as_str()), ("Adele", "Hello"));
}

/// A new item: the toggle flips with the new text (A/B flag flipped too).
/// The generation changes at the toggle; the old names never become the
/// new item's, and the new names come once its text is stable.
#[test]
fn toggle_starts_a_new_item() {
    let mut air = Air::new();
    air.announce();
    let (ta, tt) = now_tags("Queen", "Innuendo");
    for _ in 0..2 {
        air.tags(false, true, ta, tt);
        air.text(&now_text("Queen", "Innuendo"), false);
    }
    assert_eq!(air.title(), "Innuendo");
    let g = air.gen_();
    let (ta2, tt2) = now_tags("Moby", "Porcelain");
    let ch = air.tags(true, true, ta2, tt2);
    assert_ne!(ch & changed::ITEM, 0);
    assert_ne!(air.gen_(), g, "a new item at the toggle");
    assert!(!air.r.item().named(), "no names yet");
    air.text(&now_text("Moby", "Porcelain"), true);
    assert!(!air.r.item().named(), "the new text once");
    air.tags(true, true, ta2, tt2);
    air.text(&now_text("Moby", "Porcelain"), true);
    assert_eq!((air.artist().as_str(), air.title().as_str()), ("Moby", "Porcelain"));
}

/// A station that does not flip A/B: the new text overwrites the old in
/// place. Names come only from a text received whole after the change.
#[test]
fn toggle_without_ab_flip() {
    let mut air = Air::new();
    air.announce();
    let (ta, tt) = now_tags("Air", "Sexy Boy");
    for _ in 0..2 {
        air.tags(false, true, ta, tt);
        air.text(&now_text("Air", "Sexy Boy"), false);
    }
    assert_eq!(air.title(), "Sexy Boy");
    let (ta2, tt2) = now_tags("Blur", "Song 2");
    air.tags(true, true, ta2, tt2);
    air.tags(true, true, ta2, tt2);
    air.text(&now_text("Blur", "Song 2"), false);
    assert!(!air.r.item().named(), "the text changed: received once since");
    air.text(&now_text("Blur", "Song 2"), false);
    air.tags(true, true, ta2, tt2);
    air.tags(true, true, ta2, tt2);
    assert_eq!((air.artist().as_str(), air.title().as_str()), ("Blur", "Song 2"));
}

/// A toggle without new text: the station still sends the old song's text
/// and tags. The new item is not named after the old song; it is named
/// when its text comes.
#[test]
fn toggle_without_new_text() {
    let mut air = Air::new();
    air.announce();
    let (ta, tt) = now_tags("Muse", "Uprising");
    let old = now_text("Muse", "Uprising");
    for _ in 0..2 {
        air.tags(false, true, ta, tt);
        air.text(&old, false);
    }
    assert_eq!(air.title(), "Uprising");
    for _ in 0..4 {
        air.tags(true, true, ta, tt);
        air.text(&old, false);
    }
    assert!(!air.r.item().named(), "the old song's names on the new item");
    assert!(air.r.item().running());
    let (ta2, tt2) = now_tags("Nena", "99 Luftballons");
    for _ in 0..2 {
        air.tags(true, true, ta2, tt2);
        air.text(&now_text("Nena", "99 Luftballons"), true);
    }
    assert_eq!((air.artist().as_str(), air.title().as_str()), ("Nena", "99 Luftballons"));
}

/// Same item, the text alternates with a slogan whose tags are dummies:
/// the names stay; tags of the song are not applied to the slogan's text.
#[test]
fn slogan_text_keeps_the_names() {
    let mut air = Air::new();
    air.announce();
    let (ta, tt) = now_tags("Coldplay", "Yellow");
    let song = now_text("Coldplay", "Yellow");
    for _ in 0..2 {
        air.tags(false, true, ta, tt);
        air.text(&song, false);
    }
    let g = air.gen_();
    for _ in 0..3 {
        air.text(b"Radio X - the best hits of all time, all day", true);
        air.tags(false, true, NONE, NONE);
    }
    assert_eq!((air.artist().as_str(), air.title().as_str(), air.gen_()), ("Coldplay", "Yellow", g));
    // The old tags arrive once more with the slogan's text (late): not
    // cut from it.
    air.tags(false, true, ta, tt);
    air.tags(false, true, ta, tt);
    air.text(b"Radio X - the best hits of all time, all day", true);
    assert_eq!(air.title(), "Yellow");
}

#[test]
fn running_bit_and_talk() {
    let mut air = Air::new();
    air.announce();
    let (ta, tt) = now_tags("Daft Punk", "One More Time");
    for _ in 0..2 {
        air.tags(false, true, ta, tt);
        air.text(&now_text("Daft Punk", "One More Time"), false);
    }
    assert!(air.r.item().running());
    let g = air.gen_();
    let ch = air.tags(false, false, NONE, NONE);
    assert_ne!(ch & changed::ITEM, 0);
    assert!(!air.r.item().running(), "the item stopped (talk)");
    assert_eq!(air.gen_(), g);
    assert_eq!(air.title(), "One More Time", "the ended item keeps its names");
    // Talk is a new item that is not running.
    air.tags(true, false, NONE, NONE);
    assert!(!air.r.item().running() && !air.r.item().named());
    assert_ne!(air.gen_(), g);
}

#[test]
fn album_and_band_merge() {
    let mut air = Air::new();
    air.announce();
    // "Band: The Who - Title: Baba O'Riley - Album: Who's Next"
    let text = b"The Who / Baba O'Riley / Who's Next";
    let (band, title, album) = ((9, 0, 7), (1, 10, 12), (2, 25, 10));
    for _ in 0..2 {
        air.tags(false, true, band, title);
        air.text(text, false);
    }
    assert_eq!(utf8(air.r.item().band()), "The Who");
    assert_eq!(utf8(air.r.item().performer()), "The Who");
    assert_eq!(air.title(), "Baba O'Riley");
    assert_eq!(air.r.item().album(), b"");
    // The album in another group: added, the rest kept.
    for _ in 0..2 {
        air.tags(false, true, album, NONE);
    }
    air.text(text, false);
    assert_eq!(utf8(air.r.item().album()), "Who's Next");
    assert_eq!(air.title(), "Baba O'Riley");
}

/// Lost groups (block B in error) and a corrupted character (C/D carry
/// no error report): late, but never wrong.
#[test]
fn lost_and_corrupted_groups() {
    let mut air = Air::new();
    air.lose = 3;
    let (ta, tt) = now_tags("Prince", "1999");
    let text = now_text("Prince", "1999");
    for _ in 0..6 {
        air.announce();
        air.tags(false, true, ta, tt);
        air.text(&text, false);
    }
    assert_eq!((air.artist().as_str(), air.title().as_str()), ("Prince", "1999"));
    // A clean station; one segment arrives corrupted between good ones.
    let mut air = Air::new();
    air.announce();
    let mut bad = rt64(&text);
    bad[6] = b'X';
    air.tags(false, true, ta, tt);
    air.text(&text, false);
    air.send(group_2a(PI, 1, false, &bad));
    air.tags(false, true, ta, tt);
    air.text(&text, false);
    assert_eq!(air.artist(), "", "the corrupted character was confirmed by nobody");
    assert_ne!(air.artist(), "PrXnce");
    air.text(&text, false);
    air.tags(false, true, ta, tt);
    air.tags(false, true, ta, tt);
    assert_eq!(air.artist(), "Prince");
}

/// A new station (another PI, or the radio resetting the decoder on a
/// tune) forgets RT+, the item and the slogans; the generation moves on.
#[test]
fn station_change_resets() {
    let mut air = Air::new();
    air.announce();
    let (ta, tt) = now_tags("Queen", "Innuendo");
    for _ in 0..2 {
        air.tags(false, true, ta, tt);
        air.text(&now_text("Queen", "Innuendo"), false);
    }
    let g = air.gen_();
    air.pi = 0x1234;
    air.send(group_0a(0x1234, 0, b"OTHER   "));
    assert!(!air.r.rtplus());
    assert_eq!(air.r.item().source(), Source::None);
    assert!(!air.r.item().named());
    assert_ne!(air.gen_(), g);
    // RT+ groups of the new station's carrier are not taken until its 3A.
    air.tags(false, true, ta, tt);
    assert_eq!(air.r.item().source(), Source::None);
    let g2 = air.gen_();
    air.r.reset();
    assert_ne!(air.gen_(), g2);
}

/// A 64-character text without an end mark, tags at its end; a 2B text.
#[test]
fn long_text_and_version_b() {
    let mut air = Air::new();
    air.announce();
    let t: [u8; RT_LEN] = *b"Morning show with Sam Jones on Radio X: Fleetwood Mac, Landslide";
    let (artist, title) = ((4, 40, 13), (1, 55, 9));
    for _ in 0..2 {
        air.tags(false, true, artist, title);
        for seg in 0..16 {
            air.send(group_2a(PI, seg, false, &t));
        }
    }
    assert!(air.r.rt_stable());
    assert_eq!((air.artist().as_str(), air.title().as_str()), ("Fleetwood Mac", "Landslide"));
    // A 2B station: 32 characters.
    let mut air = Air::new();
    air.announce();
    let mut t = [b' '; RT_LEN / 2];
    t[..21].copy_from_slice(b"ABBA - Dancing Queen ");
    for _ in 0..2 {
        air.tags(false, true, (4, 0, 4), (1, 7, 13));
        for seg in 0..16 {
            air.send(group_2b(PI, seg, false, &t));
        }
    }
    assert_eq!((air.artist().as_str(), air.title().as_str()), ("ABBA", "Dancing Queen"));
    // Tags past the end of a 2B text are not taken.
    air.tags(false, true, (4, 40, 4), NONE);
    air.tags(false, true, (4, 40, 4), NONE);
    for seg in 0..16 {
        air.send(group_2b(PI, seg, false, &t));
    }
    assert_eq!(air.artist(), "ABBA");
}

/// Names in the RDS character set convert to UTF-8.
#[test]
fn charset() {
    let mut air = Air::new();
    air.announce();
    // "Now: Björk - Jóga" (ö 0x97, ó 0x86).
    let text = b"Now: Bj\x97rk - J\x86ga";
    for _ in 0..2 {
        air.tags(false, true, (4, 5, 5), (1, 13, 4));
        air.text(text, false);
    }
    assert_eq!((air.artist().as_str(), air.title().as_str()), ("Björk", "Jóga"));
}

/// Without RT+: the RadioText patterns, slogans learnt; RT+ announced
/// later ends the pattern item.
#[test]
fn pattern_station() {
    let mut air = Air::new();
    let slogan = b"Radio X - Your number one hit station";
    let songs: [&[u8]; 4] =
        [b"Now: Queen - Innuendo", b"Moby - Porcelain", b"Sexy Boy by Air", b"NOW: Blur - Song 2"];
    let want = [("Queen", "Innuendo"), ("Moby", "Porcelain"), ("Air", "Sexy Boy"), ("Blur", "Song 2")];
    let mut ab = false;
    let mut gens = Vec::new();
    for (song, (a, t)) in songs.iter().zip(want) {
        for _ in 0..3 {
            ab = !ab;
            air.text(song, ab);
            air.text(song, ab);
            assert_eq!(air.r.item().source(), Source::Pattern);
            assert_eq!((air.artist().as_str(), air.title().as_str()), (a, t));
            gens.push(air.gen_());
            ab = !ab;
            air.text(slogan, ab);
            air.text(slogan, ab);
        }
    }
    gens.dedup();
    assert_eq!(gens.len(), 4, "one generation per song");
    assert_eq!(air.r.patterns().slogans(), 1);
    assert!(air.r.item().running());
    // The station announces RT+: the pattern item ends.
    let ch = air.announce();
    assert_ne!(ch & changed::ITEM, 0);
    assert_eq!(air.r.item().source(), Source::None);
    ab = !ab;
    air.text(b"Muse - Uprising", ab);
    air.text(b"Muse - Uprising", ab);
    assert_eq!(air.r.item().source(), Source::None, "RT+ station: no patterns");
}

/// The programme type from block B, named by region (RDS or RBDS).
#[test]
fn programme_type() {
    let mut r = Rds::new();
    let mut g = group_0a(PI, 0, b"ROCK FM ");
    g[1] |= 10 << 5;
    assert_eq!(r.feed(g, 0, 0) & changed::PTY, changed::PTY);
    assert_eq!(r.pty(), 10);
    assert_eq!(pty::name(r.pty(), Region::Europe), "Pop music");
    assert_eq!(pty::name(r.pty(), Region::UnitedStates), "Country");
    g[3] ^= 1;
    assert_eq!(r.feed(g, 0, 0) & changed::PTY, 0, "unchanged");
    // A group dropped for block-B errors does not change it.
    g[1] = g[1] & !(0x1F << 5) | 1 << 5;
    r.feed(g, 0, 2);
    assert_eq!(r.pty(), 10);
}
