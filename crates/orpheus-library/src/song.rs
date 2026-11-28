//! The canonical song index's normalisation (04 §6.4, owner 2026-11-28):
//! when two tracks are "the same song".
//!
//! A song is its artist and title, each **normalised**: case folded as
//! the library's collation folds it (`orpheus_apps::browse::fold`: simple
//! lower case, ё as е, final ς as σ — so the spelling the library kept of
//! a folded-equal group matches the others), punctuation and spaces
//! dropped (only letters and digits count), `&` read as "and". Nothing else is removed: "feat."
//! parts, "& Other" parts and bracketed notes ("(Radio Edit)", "[Remix]")
//! stay part of the name, so a remix or an edit is a different song from
//! the original, and "Artist feat. X" a different artist from "Artist".
//!
//! [`key`] hashes the normalised pair into the 64-bit key of the library's
//! `SONGKEY` order and the additions journal; [`same`] compares two pairs
//! exactly (a key match is confirmed with it, so a hash collision cannot
//! make two songs one).

/// The normalised characters of `s` (see the module documentation).
pub fn norm(s: &str) -> impl Iterator<Item = char> + '_ {
    s.chars()
        .flat_map(|c| {
            // `&` → "and"; anything else folded.
            let (a, n) =
                if c == '&' { (['a', 'n', 'd'], 3) } else { ([orpheus_apps::browse::fold(c), ' ', ' '], 1) };
            a.into_iter().take(n)
        })
        .filter(|c| c.is_alphanumeric())
}

/// The normalised names are equal.
#[must_use]
pub fn same_name(a: &str, b: &str) -> bool {
    norm(a).eq(norm(b))
}

/// The two (artist, title) pairs are the same song.
#[must_use]
pub fn same(a_artist: &str, a_title: &str, b_artist: &str, b_title: &str) -> bool {
    same_name(a_title, b_title) && same_name(a_artist, b_artist)
}

/// A title that normalises to nothing (only punctuation): no song.
#[must_use]
pub fn is_empty(s: &str) -> bool {
    norm(s).next().is_none()
}

/// The 64-bit song key: FNV-1a over the normalised artist, a separator,
/// the normalised title.
#[must_use]
pub fn key(artist: &str, title: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut put = |c: char| {
        let mut b = [0u8; 4];
        for &x in c.encode_utf8(&mut b).as_bytes() {
            h = (h ^ u64::from(x)).wrapping_mul(0x0100_0000_01b3);
        }
    };
    norm(artist).for_each(&mut put);
    put('\u{0}');
    norm(title).for_each(&mut put);
    h
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::string::String;

    fn n(s: &str) -> String {
        norm(s).collect()
    }

    #[test]
    fn case_punctuation_and_ampersand() {
        assert_eq!(n("Don't Stop Me Now!"), "dontstopmenow");
        assert_eq!(n("AC/DC"), n("ac dc"));
        assert_eq!(n("Simon & Garfunkel"), n("simon and garfunkel"));
        assert_eq!(n("Björk"), "björk");
        assert_eq!(n("ÉCLAT"), "éclat");
        assert_eq!(n("Ёлка"), n("Елка"));
        assert!(is_empty(" - ! "));
        assert!(!is_empty("1999"));
    }

    #[test]
    fn remix_edit_and_feat_are_other_songs() {
        assert!(same("Artist", "Song", "ARTIST", "song"));
        assert!(same("Artist", "Hello, World", "Artist", "Hello World"));
        assert!(!same("Artist", "Song", "Artist", "Song (Remix)"));
        assert!(!same("Artist", "Song", "Artist", "Song [Radio Edit]"));
        assert!(!same("Artist", "Song", "Artist feat. Guest", "Song"));
        assert!(!same("Artist", "Song", "Artist & Other", "Song"));
        assert!(!same("A", "Song", "B", "Song"));
    }

    #[test]
    fn key_follows_normalisation() {
        assert_eq!(key("The Band", "It's Over"), key("the band", "its over"));
        assert_ne!(key("The Band", "Song"), key("The Band", "Song (Live)"));
        // The separator keeps "ab"+"c" apart from "a"+"bc".
        assert_ne!(key("ab", "c"), key("a", "bc"));
    }
}
