//! Folder, file and piece names (05 §7.3.1 "Files, tags and the library").
//!
//! * A tape is a folder named like a cassette label:
//!   `/Recordings/Radio/YYYY-MM-DD Station (FM 101.90)/` (`FM 101.90` alone
//!   without a station name; `Tape …` instead of the date while the clock
//!   is not set; ` 2`, ` 3`, … for a second tape of the same day and
//!   station).
//! * Its songs: `NN Artist - Title.ext` in recording order, characters a
//!   FAT name cannot hold replaced by `_`, the whole name at most 120
//!   bytes, the title kept (the artist is shortened first).
//! * Pieces RDS does not name: `Station – YYYY-MM-DD HH-MM`; talk kept with
//!   Keep = Everything: `Station – talk HH-MM`.

use orpheus_rec::name::Stamp;

use crate::text::Text;

/// Where the tapes go.
pub const RADIO_DIR: &str = "/Recordings/Radio";
/// The PCM ring on the card.
pub const RING_DIR: &str = "/.orpheus/radio";
pub const RING_PATH: &str = "/.orpheus/radio/tape.ring";
/// A tape's playlist.
pub const PLAYLIST: &str = "Tape.m3u8";
/// Longest file name.
pub const MAX_NAME: usize = 120;
/// The album artist of every tape.
pub const ALBUM_ARTIST: &str = "Radio mixtapes";

/// A path.
pub type Path = Text<192>;
/// A file or folder name.
pub type FileName = Text<128>;

/// "101.90".
pub fn push_mhz<const N: usize>(khz: u32, out: &mut Text<N>) {
    out.push_num(khz / 1000, 1);
    out.push(".");
    out.push_num((khz % 1000) / 10, 2);
}

/// Replace what a FAT long name cannot hold.
pub fn push_fat<const N: usize>(s: &str, out: &mut Text<N>) {
    for c in s.chars() {
        let c = match c {
            '"' | '*' | '/' | ':' | '<' | '>' | '?' | '\\' | '|' => '_',
            c if (c as u32) < 0x20 || c == '\u{7f}' => '_',
            c => c,
        };
        if !out.push_char(c) {
            return;
        }
    }
}

/// "Station (FM 101.90)", or "FM 101.90" without a name.
pub fn push_station<const N: usize>(ps: &str, khz: u32, out: &mut Text<N>) {
    let ps = ps.trim();
    if !ps.is_empty() {
        out.push(ps);
        out.push(" (");
    }
    out.push("FM ");
    push_mhz(khz, out);
    if !ps.is_empty() {
        out.push(")");
    }
}

/// The station as a name: its PS, else "FM 101.90".
pub fn push_station_short<const N: usize>(ps: &str, khz: u32, out: &mut Text<N>) {
    let ps = ps.trim();
    if ps.is_empty() {
        out.push("FM ");
        push_mhz(khz, out);
    } else {
        out.push(ps);
    }
}

/// "2026-11-28".
pub fn push_date<const N: usize>(t: &Stamp, out: &mut Text<N>) {
    out.push_num(u32::from(t.year), 4);
    out.push("-");
    out.push_num(u32::from(t.month), 2);
    out.push("-");
    out.push_num(u32::from(t.day), 2);
}

/// "14-05" (a name; FAT has no colon).
pub fn push_hm<const N: usize>(t: &Stamp, sep: &str, out: &mut Text<N>) {
    out.push_num(u32::from(t.hour), 2);
    out.push(sep);
    out.push_num(u32::from(t.minute), 2);
}

/// The tape's folder name (without the ` 2` of a second tape).
#[must_use]
pub fn folder(when: Option<&Stamp>, ps: &str, khz: u32) -> FileName {
    let mut f = FileName::new();
    let mut label = Text::<64>::new();
    push_station(ps, khz, &mut label);
    match when {
        Some(t) => push_date(t, &mut f),
        None => {
            f.push("Tape");
        }
    }
    f.push(" ");
    push_fat(label.as_str(), &mut f);
    f.trim_end_fat();
    f
}

/// `NN Artist - Title.ext`, at most [`MAX_NAME`] bytes, the title kept.
#[must_use]
pub fn song_file(no: u16, artist: &str, title: &str, ext: &str) -> FileName {
    let mut head = FileName::new();
    head.push_num(u32::from(no), 2);
    head.push(" ");
    let mut t = FileName::new();
    push_fat(title.trim(), &mut t);
    let mut a = FileName::new();
    push_fat(artist.trim(), &mut a);
    let fixed = head.len() + 1 + ext.len();
    let sep = if a.is_empty() { 0 } else { 3 };
    // The title first; the artist gets what is left.
    t.truncate(MAX_NAME - fixed);
    t.trim_end_fat();
    let room = MAX_NAME.saturating_sub(fixed + t.len() + sep);
    a.truncate(room);
    a.trim_end_fat();
    let mut f = head;
    if !a.is_empty() {
        f.push(a.as_str());
        f.push(" - ");
    }
    f.push(t.as_str());
    f.trim_end_fat();
    f.push(".");
    f.push(ext);
    f
}

/// The title of a piece RDS did not name: "Station – YYYY-MM-DD HH-MM".
#[must_use]
pub fn unnamed_title(ps: &str, khz: u32, when: Option<&Stamp>) -> Text<96> {
    let mut t = Text::new();
    push_station_short(ps, khz, &mut t);
    if let Some(w) = when {
        t.push(" – ");
        push_date(w, &mut t);
        t.push(" ");
        push_hm(w, "-", &mut t);
    }
    t
}

/// The title of talk kept with Keep = Everything: "Station – talk HH-MM".
#[must_use]
pub fn talk_title(ps: &str, khz: u32, when: Option<&Stamp>) -> Text<96> {
    let mut t = Text::new();
    push_station_short(ps, khz, &mut t);
    t.push(" – talk");
    if let Some(w) = when {
        t.push(" ");
        push_hm(w, "-", &mut t);
    }
    t
}

/// The parts of `NN Artist - Title.ext` (a tape's own folder read back
/// without a library): `(NN, artist, title)`.
#[must_use]
pub fn parse_song_file(name: &str) -> Option<(u16, &str, &str)> {
    let stem = name.rsplit_once('.').map_or(name, |(s, _)| s);
    let (no, rest) = stem.split_once(' ')?;
    let no: u16 = no.parse().ok()?;
    match rest.split_once(" - ") {
        Some((a, t)) => Some((no, a, t)),
        None => Some((no, "", rest)),
    }
}

fn leap(y: u16) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

fn days_in(y: u16, m: u8) -> u8 {
    match m {
        2 if leap(y) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// `t` plus `secs` seconds (the time a piece started, from the tape's).
#[must_use]
pub fn add_secs(t: &Stamp, secs: u64) -> Stamp {
    let mut s = *t;
    let total = u64::from(s.second) + u64::from(s.minute) * 60 + u64::from(s.hour) * 3600 + secs;
    let mut days = total / 86_400;
    let rest = total % 86_400;
    s.hour = (rest / 3600) as u8;
    s.minute = (rest / 60 % 60) as u8;
    s.second = (rest % 60) as u8;
    while days > 0 {
        days -= 1;
        s.day += 1;
        if s.day > days_in(s.year, s.month) {
            s.day = 1;
            s.month += 1;
            if s.month > 12 {
                s.month = 1;
                s.year += 1;
            }
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stamp() -> Stamp {
        Stamp { year: 2026, month: 11, day: 28, hour: 23, minute: 58, second: 30 }
    }

    #[test]
    fn folders_and_files() {
        assert_eq!(folder(Some(&stamp()), "RADIO 1", 101_900).as_str(), "2026-11-28 RADIO 1 (FM 101.90)");
        assert_eq!(folder(Some(&stamp()), "  ", 94_700).as_str(), "2026-11-28 FM 94.70");
        assert_eq!(folder(None, "A/B", 87_600).as_str(), "Tape A_B (FM 87.60)");
        assert_eq!(song_file(3, "AC/DC", "T.N.T.", "flac").as_str(), "03 AC_DC - T.N.T.flac");
        assert_eq!(song_file(12, "", "Title?", "wav").as_str(), "12 Title_.wav");
        assert_eq!(song_file(100, "A", "B", "wav").as_str(), "100 A - B.wav");
        // Long names: 120 bytes, the title kept whole when it fits.
        let artist = "Ä".repeat(80);
        let title = "Title of a song";
        let f = song_file(1, &artist, title, "flac");
        assert!(f.len() <= MAX_NAME, "{}", f.len());
        assert!(f.as_str().ends_with(" - Title of a song.flac"));
        let long_title = "x".repeat(200);
        let f = song_file(1, "Artist", &long_title, "flac");
        assert_eq!(f.len(), MAX_NAME);
        assert!(f.as_str().starts_with("01 xxx") && f.as_str().ends_with("x.flac"));
        assert_eq!(parse_song_file("03 AC_DC - T.N.T.flac"), Some((3, "AC_DC", "T.N.T")));
        assert_eq!(parse_song_file("12 Title.wav"), Some((12, "", "Title")));
        assert_eq!(parse_song_file("Tape.m3u8"), None);
    }

    #[test]
    fn pieces_and_time() {
        let t = add_secs(&stamp(), 95);
        assert_eq!((t.day, t.hour, t.minute, t.second), (29, 0, 0, 5));
        let y = add_secs(&Stamp { year: 2026, month: 12, day: 31, hour: 23, minute: 0, second: 0 }, 3600);
        assert_eq!((y.year, y.month, y.day, y.hour), (2027, 1, 1, 0));
        assert_eq!(unnamed_title("", 101_900, Some(&stamp())).as_str(), "FM 101.90 – 2026-11-28 23-58");
        assert_eq!(talk_title("JAZZ", 101_900, Some(&stamp())).as_str(), "JAZZ – talk 23-58");
    }
}
