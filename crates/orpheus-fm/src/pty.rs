//! Programme type (PTY, block B bits 9–5 of every group): the 32 codes'
//! names. RDS (IEC 62106, Europe and most of the world) and RBDS (NRSC-4,
//! North America) give the same codes different meanings; the Region
//! setting chooses (United States: RBDS; every other region: RDS).
//!
//! The names are English, short enough for a genre tag (05 §7.3.1: Genre =
//! PTY name). Code 0 is "no programme type" and has no name.

use crate::region::Region;

/// The RDS table (IEC 62106 Annex F).
const RDS: [&str; 32] = [
    "",
    "News",
    "Current affairs",
    "Information",
    "Sport",
    "Education",
    "Drama",
    "Culture",
    "Science",
    "Varied",
    "Pop music",
    "Rock music",
    "Easy listening",
    "Light classical",
    "Serious classical",
    "Other music",
    "Weather",
    "Finance",
    "Children's programmes",
    "Social affairs",
    "Religion",
    "Phone-in",
    "Travel",
    "Leisure",
    "Jazz music",
    "Country music",
    "National music",
    "Oldies music",
    "Folk music",
    "Documentary",
    "Alarm test",
    "Alarm",
];

/// The RBDS table (NRSC-4-B, 2011; 27 and 28 unassigned).
const RBDS: [&str; 32] = [
    "",
    "News",
    "Information",
    "Sports",
    "Talk",
    "Rock",
    "Classic rock",
    "Adult hits",
    "Soft rock",
    "Top 40",
    "Country",
    "Oldies",
    "Soft",
    "Nostalgia",
    "Jazz",
    "Classical",
    "Rhythm and blues",
    "Soft rhythm and blues",
    "Language",
    "Religious music",
    "Religious talk",
    "Personality",
    "Public",
    "College",
    "Spanish talk",
    "Spanish music",
    "Hip hop",
    "",
    "",
    "Weather",
    "Emergency test",
    "Emergency",
];

/// Whether the region reads PTY codes as RBDS (North America).
#[must_use]
pub const fn rbds(region: Region) -> bool {
    matches!(region, Region::UnitedStates)
}

/// The name of programme type `code` in `region` ("" for 0, unassigned
/// codes and anything above 31).
#[must_use]
pub fn name(code: u8, region: Region) -> &'static str {
    let table = if rbds(region) { &RBDS } else { &RDS };
    table.get(usize::from(code)).copied().unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_differ_by_region() {
        assert_eq!(name(10, Region::Europe), "Pop music");
        assert_eq!(name(10, Region::UnitedStates), "Country");
        assert_eq!(name(5, Region::World), "Education");
        assert_eq!(name(5, Region::UnitedStates), "Rock");
        for r in [Region::Europe, Region::World, Region::Japan, Region::Wide] {
            assert!(!rbds(r));
            assert_eq!(name(24, r), "Jazz music");
        }
        assert_eq!(name(0, Region::Europe), "");
        assert_eq!(name(27, Region::UnitedStates), "");
        assert_eq!(name(32, Region::Europe), "");
        assert_eq!(name(255, Region::UnitedStates), "");
        // Every assigned name is ASCII and short enough for a genre tag.
        for t in [&RDS, &RBDS] {
            for n in t.iter() {
                assert!(n.is_ascii() && n.len() <= 24, "{n}");
            }
        }
        assert_eq!(name(31, Region::Europe), "Alarm");
        assert_eq!(name(31, Region::UnitedStates), "Emergency");
    }
}
