//! The additions journal, `/.orpheus/library/library.add` (04 §6.4, owner
//! 2026-11-28): what the player itself saved or deleted since the last
//! library scan.
//!
//! A file the player writes (a radio tape's song, UI-5e) is appended at
//! once as an **add** row with its names; a delete through Files or
//! Recordings appends a **remove** row. [`crate::find_song`] reads the
//! journal after the library (a few hundred rows, scanned linearly), so a
//! song taped twice in one tape is caught before any rescan and a deleted
//! recording no longer counts. The next library build scans the files
//! themselves and empties the journal when it completes (a row whose file
//! is gone simply has no file to scan).
//!
//! Rows, little endian:
//!
//! | off | size | field |
//! |---|---|---|
//! | 0 | 2 | row length |
//! | 2 | 1 | op: 1 add, 2 remove |
//! | 3 | 1 | flags ([`crate::flags`]) |
//! | 4 | 4 | locator `dir` |
//! | 8 | 4 | locator `index` |
//! | 12 | 4 | name hash ([`orpheus_player::name_hash`]) |
//! | 16 | 8 | song key ([`crate::song::key`]; 0 for a removal) |
//! | 24 | 4 | duration ms |
//! | 28 | 2 | track number |
//! | 30 | 2 | reserved |
//! | 32 | … | artist, title, album: `[length u8][UTF-8]` each (adds) |
//!
//! Writers append whole rows (the firmware through the volume, the host
//! tests through [`append`]); a row cut by a power loss (its length
//! running past the file's end) ends the journal there.

use orpheus_fs::Locator;
use orpheus_index::{Error, FileName, Storage};
/// The name hash of a row (the file name's; as `TrackRef`s carry it).
pub use orpheus_player::name_hash;

use crate::format::{rd16, rd32, rd64, wr16, wr32};

/// The journal's file name in [`crate::LIBRARY_DIR`].
pub const FILE: FileName = match FileName::new("library.add") {
    Some(f) => f,
    None => panic!("journal name"),
};

/// Its path, for writers that go through the volume.
pub const PATH: &str = "/.orpheus/library/library.add";

/// Fixed part of a row.
pub const FIXED: usize = 32;
/// Longest row (three names of at most 127 bytes).
pub const MAX_ROW: usize = FIXED + 3 * 128;
/// Rows a reader looks at, at most (the journal is emptied by every scan;
/// a runaway one is not read to its end).
pub const MAX_ROWS: u32 = 4096;

/// What a row records.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Op {
    Add,
    Remove,
}

/// One row.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Row<'a> {
    pub op: Op,
    pub flags: u8,
    pub loc: Locator,
    pub name_hash: u32,
    pub duration_ms: u32,
    pub track: u16,
    pub artist: &'a str,
    pub title: &'a str,
    pub album: &'a str,
}

impl<'a> Row<'a> {
    /// An add row for a file the player saved.
    #[must_use]
    pub fn add(loc: Locator, name_hash: u32, artist: &'a str, title: &'a str, album: &'a str) -> Row<'a> {
        Row { op: Op::Add, flags: 0, loc, name_hash, duration_ms: 0, track: 0, artist, title, album }
    }

    /// A remove row for a file the player deleted.
    #[must_use]
    pub fn remove(loc: Locator, name_hash: u32) -> Row<'static> {
        Row {
            op: Op::Remove,
            flags: 0,
            loc,
            name_hash,
            duration_ms: 0,
            track: 0,
            artist: "",
            title: "",
            album: "",
        }
    }

    /// Encode into `out` (at least [`MAX_ROW`]); returns the row's length.
    /// Names longer than 127 bytes are cut at a character boundary.
    pub fn encode(&self, out: &mut [u8]) -> usize {
        out[..FIXED].fill(0);
        out[2] = match self.op {
            Op::Add => 1,
            Op::Remove => 2,
        };
        out[3] = self.flags;
        wr32(out, 4, self.loc.dir);
        wr32(out, 8, self.loc.index);
        wr32(out, 12, self.name_hash);
        let key = if self.op == Op::Add { crate::song::key(self.artist, self.title) } else { 0 };
        out[16..24].copy_from_slice(&key.to_le_bytes());
        wr32(out, 24, self.duration_ms);
        wr16(out, 28, self.track);
        let mut o = FIXED;
        if self.op == Op::Add {
            for s in [self.artist, self.title, self.album] {
                let s = cut(s, 127);
                out[o] = s.len() as u8;
                out[o + 1..o + 1 + s.len()].copy_from_slice(s.as_bytes());
                o += 1 + s.len();
            }
        }
        wr16(out, 0, o as u16);
        o
    }
}

fn cut(s: &str, n: usize) -> &str {
    if s.len() <= n {
        return s;
    }
    let mut e = n;
    while !s.is_char_boundary(e) {
        e -= 1;
    }
    &s[..e]
}

/// A decoded row (names in the caller's buffer).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Read {
    pub op: Op,
    pub flags: u8,
    pub loc: Locator,
    pub name_hash: u32,
    pub key: u64,
    pub track: u16,
}

fn names(row: &[u8]) -> [&str; 3] {
    let mut out = [""; 3];
    let mut o = FIXED;
    for f in &mut out {
        let n = usize::from(*row.get(o).unwrap_or(&0));
        let end = (o + 1 + n).min(row.len());
        *f = core::str::from_utf8(row.get(o + 1..end).unwrap_or(&[])).unwrap_or("");
        o = end;
    }
    out
}

/// Walk the journal: `f(row, [artist, title, album])` for each complete
/// row, oldest first, until it returns `false`.
pub fn for_each<S: Storage>(
    store: &mut S,
    mut f: impl FnMut(&Read, [&str; 3]) -> bool,
) -> Result<(), Error<S::Error>> {
    let len = store.len(FILE)?.unwrap_or(0);
    let mut buf = [0u8; MAX_ROW];
    let mut at = 0u32;
    for _ in 0..MAX_ROWS {
        if at + FIXED as u32 > len {
            break;
        }
        let n = store.read_at(FILE, at, &mut buf[..FIXED])?;
        if n < FIXED {
            break;
        }
        let rl = usize::from(rd16(&buf, 0));
        if !(FIXED..=MAX_ROW).contains(&rl) || at + rl as u32 > len {
            break;
        }
        if rl > FIXED && store.read_at(FILE, at + FIXED as u32, &mut buf[FIXED..rl])? < rl - FIXED {
            break;
        }
        let op = match buf[2] {
            1 => Op::Add,
            2 => Op::Remove,
            _ => break,
        };
        let r = Read {
            op,
            flags: buf[3],
            loc: Locator { dir: rd32(&buf, 4), index: rd32(&buf, 8) },
            name_hash: rd32(&buf, 12),
            key: rd64(&buf, 16),
            track: rd16(&buf, 28),
        };
        let row = &buf[..rl];
        if !f(&r, names(row)) {
            break;
        }
        at += rl as u32;
    }
    Ok(())
}

/// Append a row through [`Storage`] (host tests and tools; the firmware
/// appends through the volume with [`Row::encode`]).
pub fn append<S: Storage>(store: &mut S, row: &Row<'_>) -> Result<(), S::Error> {
    let mut buf = [0u8; MAX_ROW];
    let n = row.encode(&mut buf);
    let len = store.len(FILE)?.unwrap_or(0);
    store.write_at(FILE, len, &buf[..n])
}

/// Whether the journal's last row for `loc` (with this name hash) is a
/// removal: the library's row for that file no longer counts.
pub fn removed<S: Storage>(store: &mut S, loc: Locator, name_hash: u32) -> Result<bool, Error<S::Error>> {
    let mut gone = false;
    for_each(store, |r, _| {
        if r.loc == loc && r.name_hash == name_hash {
            gone = r.op == Op::Remove;
        }
        true
    })?;
    Ok(gone)
}

/// Empty the journal (a library build merged it).
pub fn clear<S: Storage>(store: &mut S) -> Result<(), S::Error> {
    store.remove(FILE)
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::collections::HashMap;
    use std::vec::Vec;

    #[derive(Default)]
    struct Mem(HashMap<FileName, Vec<u8>>);
    impl Storage for Mem {
        type Error = ();
        fn len(&mut self, f: FileName) -> Result<Option<u32>, ()> {
            Ok(self.0.get(&f).map(|v| v.len() as u32))
        }
        fn read_at(&mut self, f: FileName, o: u32, b: &mut [u8]) -> Result<usize, ()> {
            let v = self.0.get(&f).map_or(&[][..], |v| &v[..]);
            let o = (o as usize).min(v.len());
            let n = b.len().min(v.len() - o);
            b[..n].copy_from_slice(&v[o..o + n]);
            Ok(n)
        }
        fn write_at(&mut self, f: FileName, o: u32, d: &[u8]) -> Result<(), ()> {
            let v = self.0.entry(f).or_default();
            let end = o as usize + d.len();
            if v.len() < end {
                v.resize(end, 0);
            }
            v[o as usize..end].copy_from_slice(d);
            Ok(())
        }
        fn truncate(&mut self, f: FileName, l: u32) -> Result<(), ()> {
            self.0.entry(f).or_default().truncate(l as usize);
            Ok(())
        }
    }

    #[test]
    fn rows_round_trip_and_a_cut_row_ends_the_journal() {
        let mut m = Mem::default();
        let a = Locator { dir: 7, index: 3 };
        append(
            &mut m,
            &Row { flags: crate::flags::PARTIAL, track: 4, ..Row::add(a, 99, "Artist", "Title", "Tape") },
        )
        .unwrap();
        append(&mut m, &Row::remove(a, 99)).unwrap();
        let mut seen = Vec::new();
        for_each(&mut m, |r, n| {
            seen.push((r.op, r.flags, r.track, n.map(std::string::String::from)));
            true
        })
        .unwrap();
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0].0, Op::Add);
        assert_eq!(seen[0].1, crate::flags::PARTIAL);
        assert_eq!(seen[0].2, 4);
        assert_eq!(seen[0].3, ["Artist", "Title", "Tape"]);
        assert_eq!(seen[1].0, Op::Remove);
        assert!(removed(&mut m, a, 99).unwrap());
        assert!(!removed(&mut m, a, 98).unwrap());
        // A power cut in the middle of a third row.
        let mut b = [0u8; MAX_ROW];
        let n = Row::add(Locator { dir: 1, index: 1 }, 1, "X", "Y", "Z").encode(&mut b);
        let len = m.len(FILE).unwrap().unwrap();
        m.write_at(FILE, len, &b[..n - 3]).unwrap();
        let mut count = 0;
        for_each(&mut m, |_, _| {
            count += 1;
            true
        })
        .unwrap();
        assert_eq!(count, 2);
        clear(&mut m).unwrap();
        assert_eq!(m.len(FILE).unwrap(), Some(0));
    }
}
