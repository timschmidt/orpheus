//! RDS group decoding (IEC 62106 / EN 50067): the programme service name
//! (group 0A/0B, 8 characters), radio text (group 2A: 64 characters,
//! 2B: 32) and clock time (group 4A, UTC to the minute), from the four
//! blocks the tuner reports (registers 0Ch–0Fh).
//!
//! The RDA5807M class reports block errors only for blocks A and B
//! (register 0Bh `BLERA`/`BLERB`): a group is used when B has at most 1–2
//! corrected bits. C and D carry no error report, so the service name is
//! taken character pair by character pair only after the same pair was
//! received twice. Radio text is shown as far as it has arrived
//! contiguously; its A/B flag starting a new text clears it. Consecutive
//! identical groups count once (the status is read twice per group). The
//! clock time, sent once a minute, is taken only when a second group 4A
//! agrees with the first (the same minute, or the next one): a corrupted
//! C or D block cannot set the player's clock.
//!
//! Characters are bytes of the RDS character set: 0x20–0x7E are taken as
//! ASCII; [`to_utf8`] maps the upper half from the basic table of the
//! standard (Annex E), as far as this crate knows it **[inferred]**.
//!
//! **The item on air** (FM-2, 05 §7.3.1): [`Rds::item`].
//!
//! * Each radio text character is *confirmed* once it has been received
//!   twice alike since the last *restart* (a received character equal to
//!   the one shown counts as the second). The text is *stable* when every
//!   character up to its end (the end mark, else 64 for 2A and 32 for 2B)
//!   is confirmed. A character that changes the text, an end mark that
//!   moves, the A/B flag or the group version changing, and an RT+ item
//!   toggle restart: nothing is confirmed and no RT+ tag is known until
//!   received again. So a stable text was received whole after the last
//!   change, and names are never cut from a text half old, half new.
//! * **RadioText Plus** (ODA `0x4BD7`): group 3A names the group type that
//!   carries it; each of those groups has the item toggle and running
//!   bits (block B) and two tags (content type, start, length) into the
//!   radio text. A tag is taken when the same tag arrives twice. Title (1),
//!   album (2), artist (4) and band (9) are kept. A new toggle value is a
//!   new item (a new [`Item::generation`], no names); names are cut from
//!   the stable text by the tags taken since the restart and merged into
//!   the item's (a later text tagging only the album keeps title and
//!   artist). Right after a toggle, names equal to the previous item's are
//!   not taken until the text has changed: a toggle sent before the new
//!   text must not name the new song after the old one.
//! * Without RT+ (no 3A announcing it), a stable text is offered once to
//!   [`Patterns`] (patterns and slogan learning). A 3A that announces RT+
//!   ends a pattern item.
//! * The programme type ([`Rds::pty`]) comes from block B of every group
//!   used; its names are in [`crate::pty`].

use crate::item::{Item, Patterns, Source, field, trim};

/// Programme service name length.
pub const PS_LEN: usize = 8;
/// Radio text length (group 2A).
pub const RT_LEN: usize = 64;

/// What a group changed.
pub mod changed {
    pub const PS: u8 = 1;
    pub const RT: u8 = 2;
    /// A confirmed clock time ([`Rds::clock`]).
    pub const CT: u8 = 4;
    /// The item: a new one, its names or its running state
    /// ([`super::Rds::item`]).
    pub const ITEM: u8 = 8;
    /// The programme type ([`super::Rds::pty`]).
    pub const PTY: u8 = 16;
}

/// RadioText Plus's application id (ODA AID in group 3A block D).
pub const RTPLUS_AID: u16 = 0x4BD7;

/// `Rds::flags` bits.
mod flag {
    /// The radio text came in version B groups (32 characters).
    pub const RT_2B: u8 = 1;
    /// A 3A group announced RT+ (`Rds::rtplus`).
    pub const RTP: u8 = 2;
    /// An RT+ group gave the item toggle (`TOG` holds it).
    pub const TOG_SET: u8 = 4;
    pub const TOG: u8 = 8;
    /// The text changed since the last item toggle.
    pub const CHANGED: u8 = 16;
    /// The stable text was offered to the patterns.
    pub const OFFERED: u8 = 32;
    /// RT+ names are to be cut again (a tag or the text changed).
    pub const DIRTY: u8 = 64;
}

/// Modified Julian Day of 1970-01-01.
const MJD_UNIX: u32 = 40_587;
/// Clock times before 2020-01-01 (MJD 58849) are taken as corrupted.
const MJD_MIN: u32 = 58_849;

/// Decoder state (256 bytes, of which [`Item`] 70 and [`Patterns`] 42).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rds {
    pi: u16,
    last: [u16; 4],
    ps_cand: [u8; PS_LEN],
    ps: [u8; PS_LEN],
    /// Segments (character pairs) of `ps` confirmed.
    ps_ok: u8,
    rt: [u8; RT_LEN],
    /// Character positions of `rt` received.
    rt_seen: u64,
    /// Text A/B flag (2 = none seen yet).
    rt_ab: u8,
    /// Position of the end-of-text mark (`RT_LEN` = none).
    rt_end: u8,
    /// Groups used, and groups dropped for block-B errors (wrapping:
    /// 16 bits keep the decoder inside the radio's SRAM3 block).
    pub groups: u16,
    pub bad: u16,
    /// The confirmed clock time (minutes since 1970, UTC; 0 = none).
    ct: u32,
    /// The low 16 bits of the last group 4A's minute, not yet confirmed
    /// (0xFFFF none).
    ct_cand: u16,
    /// Character positions of `rt` confirmed since the last restart.
    rt_ok: u64,
    /// `flag` bits.
    flags: u8,
    pty: u8,
    /// The group type code carrying RT+ (block B bits 15–11; 0 = none).
    rtp_group: u8,
    /// The previous RT+ item's [`Item::names_hash`].
    prev_names: u16,
    /// Per item field: candidate start and length, then the taken ones
    /// (length 0 = none).
    tags: [[u8; 4]; field::COUNT],
    item: Item,
    pat: Patterns,
}

impl Default for Rds {
    fn default() -> Self {
        Rds::new()
    }
}

impl Rds {
    #[must_use]
    pub const fn new() -> Rds {
        Rds {
            pi: 0,
            last: [0; 4],
            ps_cand: [0; PS_LEN],
            ps: [b' '; PS_LEN],
            ps_ok: 0,
            rt: [b' '; RT_LEN],
            rt_seen: 0,
            rt_ab: 2,
            rt_end: RT_LEN as u8,
            groups: 0,
            bad: 0,
            ct: 0,
            ct_cand: 0xFFFF,
            rt_ok: 0,
            flags: 0,
            pty: 0,
            rtp_group: 0,
            prev_names: 0,
            tags: [[0; 4]; field::COUNT],
            item: Item::new(),
            pat: Patterns::new(),
        }
    }

    /// A new station: forget everything but the counters; the item is a
    /// new (empty) one, its generation counting on.
    pub fn reset(&mut self) {
        let (g, b) = (self.groups, self.bad);
        let mut item = self.item;
        *self = Rds::new();
        self.groups = g;
        self.bad = b;
        item.begin(Source::None, false);
        self.item = item;
    }

    /// The programme identification of the station (0 = none yet).
    #[must_use]
    pub const fn pi(&self) -> u16 {
        self.pi
    }

    fn clear_rt(&mut self) {
        self.rt = [b' '; RT_LEN];
        self.rt_seen = 0;
        self.rt_end = RT_LEN as u8;
        self.restart();
        self.flags |= flag::CHANGED;
    }

    /// Nothing confirmed, no RT+ tag known (see the module's notes).
    fn restart(&mut self) {
        self.rt_ok = 0;
        // A tag is taken again when received once more after this (its
        // candidate stays: tags often arrive before the text they tag).
        for t in &mut self.tags {
            t[2] = 0;
            t[3] = 0;
        }
        self.flags = self.flags & !flag::OFFERED | flag::DIRTY;
    }

    /// Feed one group: blocks A–D and the error levels of A and B.
    /// Returns [`changed`] bits.
    pub fn feed(&mut self, blocks: [u16; 4], bler_a: u8, bler_b: u8) -> u8 {
        if bler_b > 1 {
            self.bad = self.bad.wrapping_add(1);
            return 0;
        }
        if blocks == self.last {
            return 0;
        }
        self.last = blocks;
        self.groups = self.groups.wrapping_add(1);
        let [a, b, c, d] = blocks;
        let mut ch = 0;
        if bler_a <= 1 && a != 0 && a != self.pi {
            if self.pi != 0 {
                // Another station: its text is not this one's.
                let had = self.ps_ok != 0 || self.rt_seen != 0;
                self.reset();
                // A new item too (its generation moved on).
                ch = changed::ITEM;
                self.last = blocks;
                if had {
                    ch |= changed::PS | changed::RT;
                }
            }
            self.pi = a;
        }
        let pty = ((b >> 5) & 0x1F) as u8;
        if pty != self.pty {
            self.pty = pty;
            ch |= changed::PTY;
        }
        let version_b = b & 0x0800 != 0;
        if self.rtp_group != 0 && (b >> 11) as u8 == self.rtp_group {
            return ch | self.rtplus_group(b, c, d);
        }
        match b >> 12 {
            0 => ch |= self.ps_pair(usize::from(b & 3), d.to_be_bytes()),
            2 => {
                let ab = ((b >> 4) & 1) as u8;
                let was_2b = self.flags & flag::RT_2B != 0;
                if self.rt_seen != 0 && ((self.rt_ab != 2 && ab != self.rt_ab) || was_2b != version_b) {
                    // A new text: the A/B flag, or the other version.
                    self.clear_rt();
                    ch |= changed::RT;
                }
                self.rt_ab = ab;
                self.flags = self.flags & !flag::RT_2B | if version_b { flag::RT_2B } else { 0 };
                let seg = usize::from(b & 15);
                if version_b {
                    let [d0, d1] = d.to_be_bytes();
                    ch |= self.rt_chars(seg * 2, &[d0, d1]);
                } else {
                    let [c0, c1] = c.to_be_bytes();
                    let [d0, d1] = d.to_be_bytes();
                    ch |= self.rt_chars(seg * 4, &[c0, c1, d0, d1]);
                }
                ch |= self.settle();
            }
            3 if !version_b => ch |= self.oda(b, d),
            4 if !version_b => ch |= self.clock_group(b, c, d),
            _ => {}
        }
        ch
    }

    /// Group 3A (IEC 62106 §3.1.5.4): an open data application, its id in
    /// block D and the group type code carrying it in block B bits 4–0.
    /// Only RT+ is used. Codes 0 (none) and 31 (temporary fault) and the
    /// groups this decoder reads itself (0A/0B, 2A/2B, 3A, 4A) are not taken.
    fn oda(&mut self, b: u16, d: u16) -> u8 {
        let code = (b & 0x1F) as u8;
        if d != RTPLUS_AID || matches!(code, 0 | 1 | 4 | 5 | 6 | 8 | 31) {
            return 0;
        }
        self.rtp_group = code;
        if self.flags & flag::RTP != 0 {
            return 0;
        }
        self.flags |= flag::RTP;
        if self.item.source() == Source::Pattern {
            self.item.begin(Source::None, false);
            return changed::ITEM;
        }
        0
    }

    /// An RT+ group (RT+ specification §4.2): block B bit 4 item toggle,
    /// bit 3 item running, bits 2–0 and C bits 15–13 content type 1, C
    /// bits 12–7 start 1, 6–1 length 1 (less one), C bit 0 and D bits
    /// 15–11 content type 2, D bits 10–5 start 2, 4–0 length 2 (less one).
    fn rtplus_group(&mut self, b: u16, c: u16, d: u16) -> u8 {
        let toggle = b & 0x10 != 0;
        let running = b & 0x08 != 0;
        let mut ch = 0;
        let had = self.flags & flag::TOG_SET != 0;
        if !had || toggle != (self.flags & flag::TOG != 0) {
            if had {
                // A new item: whatever was confirmed belongs to the old.
                self.prev_names = self.item.names_hash();
                self.restart();
                self.flags &= !flag::CHANGED;
            }
            self.flags = (self.flags | flag::TOG_SET) & !flag::TOG | if toggle { flag::TOG } else { 0 };
            self.item.begin(Source::RtPlus, running);
            ch = changed::ITEM;
        }
        if self.item.set_running(running) {
            ch = changed::ITEM;
        }
        let tags = [
            (((b & 7) << 3 | c >> 13) as u8, ((c >> 7) & 0x3F) as u8, ((c >> 1) & 0x3F) as u8),
            (((c & 1) << 5 | d >> 11) as u8, ((d >> 5) & 0x3F) as u8, (d & 0x1F) as u8),
        ];
        for (ct, start, len) in tags {
            let f = match ct {
                1 => field::TITLE,
                2 => field::ALBUM,
                4 => field::ARTIST,
                9 => field::BAND,
                _ => continue,
            };
            let Some(t) = self.tags.get_mut(f) else { continue };
            let tag = [start, len + 1];
            if t[..2] != tag {
                t[..2].copy_from_slice(&tag);
            } else if t[2..] != tag {
                if t[3] != 0 {
                    // Another tag for this field: the text it points into
                    // may not have arrived yet; it must be received again.
                    self.rt_ok = 0;
                    self.flags &= !flag::OFFERED;
                }
                t[2..].copy_from_slice(&tag);
                self.flags |= flag::DIRTY;
            }
        }
        ch | self.settle()
    }

    /// The text's length when complete (the end mark, else the version's).
    fn rt_len(&self) -> usize {
        if usize::from(self.rt_end) < RT_LEN {
            usize::from(self.rt_end)
        } else if self.flags & flag::RT_2B != 0 {
            RT_LEN / 2
        } else {
            RT_LEN
        }
    }

    /// Whether the radio text is stable: every character up to its end
    /// confirmed since the last restart (see the module's notes).
    #[must_use]
    pub fn rt_stable(&self) -> bool {
        let n = self.rt_len();
        let want = if n >= 64 { u64::MAX } else { (1u64 << n) - 1 };
        n > 0 && self.rt_ok & want == want
    }

    /// The whole stable text (empty when it is not stable).
    fn stable_text(&self) -> &[u8] {
        if !self.rt_stable() {
            return &[];
        }
        self.rt.get(..self.rt_len()).unwrap_or(&[])
    }

    /// After radio text or RT+ tags arrived: once the text is stable, the
    /// RT+ names (again whenever a tag or the text changed), or else the
    /// patterns (once per stable text). The work itself is out of line
    /// (cold code, `resident.toml`): it runs a few times a minute.
    fn settle(&mut self) -> u8 {
        let rtp = self.flags & flag::RTP != 0;
        let due = if rtp { self.flags & flag::DIRTY != 0 } else { self.flags & flag::OFFERED == 0 };
        if !due || !self.rt_stable() {
            return 0;
        }
        if rtp {
            self.flags &= !flag::DIRTY;
            self.resolve()
        } else {
            self.flags |= flag::OFFERED;
            self.offer()
        }
    }

    /// The stable text to the patterns.
    #[inline(never)]
    fn offer(&mut self) -> u8 {
        let n = self.rt_len();
        let text = trim(self.rt.get(..n).unwrap_or(&[]));
        if self.pat.on_text(text, &mut self.item) { changed::ITEM } else { 0 }
    }

    /// Names from the RT+ tags taken since the restart, cut from the stable
    /// text, into the item.
    #[inline(never)]
    fn resolve(&mut self) -> u8 {
        if self.item.source() != Source::RtPlus || !self.rt_stable() {
            return 0;
        }
        let text = self.stable_text();
        let mut names: [&[u8]; field::COUNT] = [&[]; field::COUNT];
        let mut any = false;
        for (f, (name, t)) in names.iter_mut().zip(&self.tags).enumerate() {
            let (start, len) = (usize::from(t[2]), usize::from(t[3]));
            let cut = if len == 0 { None } else { tagged(text, start, len) };
            *name = match cut {
                Some(s) => {
                    any = true;
                    s
                }
                None => self.item.field(f),
            };
        }
        if !any {
            return 0;
        }
        let [title, artist, _, band] = names;
        let performer = if artist.is_empty() { band } else { artist };
        if self.flags & flag::CHANGED == 0
            && self.prev_names != 0
            && crate::item::names_hash(performer, title) == self.prev_names
        {
            // A toggle before the new text: these are the old song's.
            return 0;
        }
        let mut item = self.item;
        if item.set_names(names) {
            self.item = item;
            return changed::ITEM;
        }
        0
    }

    /// Group 4A (IEC 62106 §3.1.5.6): the Modified Julian Day in B bits 1–0
    /// and C bits 15–1, the UTC hour in C bit 0 and D bits 15–12, the
    /// minute in D bits 11–6 (the local offset in D bits 5–0 is not used:
    /// the player has its own time zone setting).
    fn clock_group(&mut self, b: u16, c: u16, d: u16) -> u8 {
        let mjd = u32::from(b & 3) << 15 | u32::from(c >> 1);
        let hour = u32::from(c & 1) << 4 | u32::from(d >> 12);
        let minute = u32::from((d >> 6) & 0x3F);
        if mjd < MJD_MIN || hour > 23 || minute > 59 {
            self.ct_cand = 0xFFFF;
            return 0;
        }
        let t = (mjd - MJD_UNIX) * 1440 + hour * 60 + minute;
        let low = t as u16;
        let agrees = self.ct_cand != 0xFFFF && (low == self.ct_cand || low == self.ct_cand.wrapping_add(1));
        self.ct_cand = low;
        if agrees && t != self.ct {
            self.ct = t;
            return changed::CT;
        }
        0
    }

    /// Whether this station sent a plausible clock-time group (4A) since it
    /// was tuned, confirmed or not (`fm status` diagnostics, 2026-11-27;
    /// the decoder has no room for a counter).
    #[must_use]
    pub const fn clock_heard(&self) -> bool {
        self.ct != 0 || self.ct_cand != 0xFFFF
    }

    /// The last confirmed clock time, seconds since 1970 UTC (to the
    /// minute: the group is sent at the start of the minute it gives).
    #[must_use]
    pub const fn clock(&self) -> Option<u64> {
        if self.ct == 0 { None } else { Some(self.ct as u64 * 60) }
    }

    fn ps_pair(&mut self, seg: usize, pair: [u8; 2]) -> u8 {
        let i = seg * 2;
        let (Some(cand), Some(cur)) = (self.ps_cand.get_mut(i..i + 2), self.ps.get_mut(i..i + 2)) else {
            return 0;
        };
        if *cand != pair {
            cand.copy_from_slice(&pair);
            return 0;
        }
        let was_ok = self.ps_ok & (1 << seg) != 0;
        self.ps_ok |= 1 << seg;
        if *cur != pair || !was_ok {
            cur.copy_from_slice(&pair);
            if self.ps_ok == 0xF {
                return changed::PS;
            }
        }
        0
    }

    fn rt_chars(&mut self, at: usize, chars: &[u8]) -> u8 {
        let mut ch = 0;
        let mut modified = false;
        // Positions received in this group, and those equal to the shown.
        let (mut got, mut same) = (0u64, 0u64);
        for (k, &c) in chars.iter().enumerate() {
            let pos = at + k;
            let Some(slot) = self.rt.get_mut(pos) else { break };
            let bit = 1u64 << pos;
            if c == 0x0D {
                let end = usize::from(self.rt_end);
                if end != pos {
                    // A moved mark, or one inside text already shown.
                    modified |= end < RT_LEN || self.rt_seen >> pos != 0;
                    self.rt_end = pos as u8;
                    ch = changed::RT;
                }
                break;
            }
            if pos == usize::from(self.rt_end) {
                // A character where the end mark was: the text grew (a
                // station that does not flip A/B; FM-2, 2026-11-28).
                self.rt_end = RT_LEN as u8;
                modified = true;
                ch = changed::RT;
            }
            got |= bit;
            let seen = self.rt_seen & bit != 0;
            if seen && *slot == c {
                same |= bit;
            } else {
                // Characters after the end mark are not the text.
                modified |= seen && pos < usize::from(self.rt_end);
                *slot = c;
                self.rt_seen |= bit;
                ch = changed::RT;
            }
        }
        if modified {
            self.restart();
            self.flags |= flag::CHANGED;
        } else {
            self.rt_ok |= same;
        }
        self.rt_ok &= !(got & !same);
        ch
    }

    /// The service name once all four pairs are confirmed, spaces trimmed.
    #[must_use]
    pub fn ps(&self) -> &[u8] {
        if self.ps_ok != 0xF {
            return &[];
        }
        trim(&self.ps)
    }

    /// The programme type code (0–31; 0 = none or not yet received).
    #[must_use]
    pub const fn pty(&self) -> u8 {
        self.pty
    }

    /// Whether the station announced RadioText Plus (group 3A).
    #[must_use]
    pub const fn rtplus(&self) -> bool {
        self.flags & flag::RTP != 0
    }

    /// The item on air (see the module's notes).
    #[must_use]
    pub const fn item(&self) -> &Item {
        &self.item
    }

    /// The pattern state (slogans learnt), for diagnostics and tests.
    #[must_use]
    pub const fn patterns(&self) -> &Patterns {
        &self.pat
    }

    /// The radio text received so far (from the start, contiguous, up to
    /// the end mark), spaces trimmed.
    #[must_use]
    pub fn rt(&self) -> &[u8] {
        let mut n = 0;
        while n < usize::from(self.rt_end) && n < RT_LEN && self.rt_seen & (1 << n) != 0 {
            n += 1;
        }
        trim(self.rt.get(..n).unwrap_or(&[]))
    }
}

/// The text an RT+ tag points to, trimmed: inside the text, not blank,
/// and whole words (no letter or digit just outside either end). Tags
/// always delimit whole names; one that cuts a word belongs to another
/// text (FM-2: a late tag of the song cut "st hit" from the slogan's
/// "best hits").
fn tagged(text: &[u8], start: usize, len: usize) -> Option<&[u8]> {
    let word = |i: Option<usize>| {
        i.and_then(|i| text.get(i)).is_some_and(|&c| c.is_ascii_alphanumeric() || c >= 0x80)
    };
    if word(start.checked_sub(1)) || word(Some(start + len)) {
        return None;
    }
    text.get(start..start + len).map(trim).filter(|s| !s.is_empty())
}

/// The upper half of the RDS basic character table (0x80–0xFF), Annex E
/// **[inferred]**; `'\0'` = not mapped (shown as a space).
const HIGH: [char; 128] = [
    'á', 'à', 'é', 'è', 'í', 'ì', 'ó', 'ò', 'ú', 'ù', 'Ñ', 'Ç', 'Ş', 'ß', '¡', 'Ĳ', // 0x80
    'â', 'ä', 'ê', 'ë', 'î', 'ï', 'ô', 'ö', 'û', 'ü', 'ñ', 'ç', 'ş', 'ğ', 'ı', 'ĳ', // 0x90
    'ª', 'α', '©', '‰', 'Ğ', 'ě', 'ň', 'ő', 'π', '€', '£', '$', '←', '↑', '→', '↓', // 0xA0
    'º', '¹', '²', '³', '±', 'İ', 'ń', 'ű', 'µ', '¿', '÷', '°', '¼', '½', '¾', '§', // 0xB0
    'Á', 'À', 'É', 'È', 'Í', 'Ì', 'Ó', 'Ò', 'Ú', 'Ù', 'Ř', 'Č', 'Š', 'Ž', 'Ð', 'Ŀ', // 0xC0
    'Â', 'Ä', 'Ê', 'Ë', 'Î', 'Ï', 'Ô', 'Ö', 'Û', 'Ü', 'ř', 'č', 'š', 'ž', 'đ', 'ŀ', // 0xD0
    'Ã', 'Å', 'Æ', 'Œ', 'ŷ', 'Ý', 'Õ', 'Ø', 'Þ', 'Ŋ', 'Ŕ', 'Ć', 'Ś', 'Ź', 'Ŧ', 'ð', // 0xE0
    'ã', 'å', 'æ', 'œ', 'ŵ', 'ý', 'õ', 'ø', 'þ', 'ŋ', 'ŕ', 'ć', 'ś', 'ź', 'ŧ', '\0', // 0xF0
];

/// One RDS character as Unicode (control characters become spaces).
#[must_use]
pub fn char_of(b: u8) -> char {
    match b {
        0x20..=0x7E => char::from(b),
        0x80..=0xFF => match HIGH.get(usize::from(b - 0x80)).copied() {
            Some('\0') | None => ' ',
            Some(c) => c,
        },
        _ => ' ',
    }
}

/// RDS text as UTF-8 into `out`; returns the bytes written (whole
/// characters only). Encoded by hand: `char::encode_utf8` has a panic
/// path that brings `core::fmt` into the firmware.
pub fn to_utf8(raw: &[u8], out: &mut [u8]) -> usize {
    let mut n = 0;
    for &b in raw {
        let c = u32::from(char_of(b));
        // The table holds Basic Multilingual Plane characters only.
        let (len, bytes) = if c < 0x80 {
            (1, [c as u8, 0, 0])
        } else if c < 0x800 {
            (2, [0xC0 | (c >> 6) as u8, 0x80 | (c & 0x3F) as u8, 0])
        } else {
            (3, [0xE0 | (c >> 12) as u8, 0x80 | ((c >> 6) & 0x3F) as u8, 0x80 | (c & 0x3F) as u8])
        };
        let Some(dst) = out.get_mut(n..n + len) else { break };
        for (d, s) in dst.iter_mut().zip(bytes) {
            *d = s;
        }
        n += len;
    }
    n
}

/// Encode one group of type 0A (service name pair `seg`) — for fakes and
/// tests.
#[must_use]
pub fn group_0a(pi: u16, seg: u8, ps: &[u8; PS_LEN]) -> [u16; 4] {
    let i = usize::from(seg & 3) * 2;
    let pair = [ps.get(i).copied().unwrap_or(b' '), ps.get(i + 1).copied().unwrap_or(b' ')];
    [pi, u16::from(seg & 3), 0xE0CD, u16::from_be_bytes(pair)]
}

/// Encode one group of type 4A (clock time, `unix` seconds UTC, local
/// offset `half_hours`) — for fakes and tests.
#[must_use]
pub fn group_4a(pi: u16, unix: u64, half_hours: i8) -> [u16; 4] {
    let min = unix / 60;
    let mjd = (min / 1440) as u32 + MJD_UNIX;
    let (hour, minute) = (((min % 1440) / 60) as u16, (min % 60) as u16);
    let off = u16::from(half_hours.unsigned_abs() & 0x1F) | if half_hours < 0 { 0x20 } else { 0 };
    [
        pi,
        0x4000 | ((mjd >> 15) & 3) as u16,
        ((mjd & 0x7FFF) as u16) << 1 | (hour >> 4),
        (hour & 15) << 12 | minute << 6 | off,
    ]
}

/// Encode one group of type 2A (radio text segment `seg`, flag `ab`) from
/// a 64-byte text — for fakes and tests.
#[must_use]
pub fn group_2a(pi: u16, seg: u8, ab: bool, rt: &[u8; RT_LEN]) -> [u16; 4] {
    let i = usize::from(seg & 15) * 4;
    let c = |k: usize| rt.get(i + k).copied().unwrap_or(b' ');
    [
        pi,
        0x2000 | if ab { 0x10 } else { 0 } | u16::from(seg & 15),
        u16::from_be_bytes([c(0), c(1)]),
        u16::from_be_bytes([c(2), c(3)]),
    ]
}

/// Encode one group of type 2B (radio text segment `seg` of a 32-byte
/// text, flag `ab`) — for fakes and tests.
#[must_use]
pub fn group_2b(pi: u16, seg: u8, ab: bool, rt: &[u8; RT_LEN / 2]) -> [u16; 4] {
    let i = usize::from(seg & 15) * 2;
    let c = |k: usize| rt.get(i + k).copied().unwrap_or(b' ');
    [pi, 0x2800 | if ab { 0x10 } else { 0 } | u16::from(seg & 15), pi, u16::from_be_bytes([c(0), c(1)])]
}

/// Encode one group of type 3A announcing RT+ in group type code `code`
/// (type × 2 + version: 11A = 22, 12A = 24) — for fakes and tests.
#[must_use]
pub fn group_3a(pi: u16, code: u8) -> [u16; 4] {
    [pi, 0x3000 | u16::from(code & 0x1F), 0x0000, RTPLUS_AID]
}

/// One RT+ tag: content type (1 title, 2 album, 4 artist, 9 band; 0
/// none), start and length (1–64; the second tag's at most 32).
pub type Tag = (u8, u8, u8);

/// Encode one RT+ group in group type code `code` — for fakes and tests.
#[must_use]
pub fn group_rtplus(pi: u16, code: u8, toggle: bool, running: bool, t1: Tag, t2: Tag) -> [u16; 4] {
    let (c1, s1, l1) =
        (u16::from(t1.0 & 0x3F), u16::from(t1.1 & 0x3F), u16::from(t1.2.saturating_sub(1) & 0x3F));
    let (c2, s2, l2) =
        (u16::from(t2.0 & 0x3F), u16::from(t2.1 & 0x3F), u16::from(t2.2.saturating_sub(1) & 0x1F));
    [
        pi,
        u16::from(code & 0x1F) << 11
            | if toggle { 0x10 } else { 0 }
            | if running { 0x08 } else { 0 }
            | c1 >> 3,
        (c1 & 7) << 13 | s1 << 7 | l1 << 1 | c2 >> 5,
        (c2 & 0x1F) << 11 | s2 << 5 | l2,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ps8(s: &str) -> [u8; PS_LEN] {
        let mut b = [b' '; PS_LEN];
        b[..s.len()].copy_from_slice(s.as_bytes());
        b
    }

    fn rt64(s: &str) -> [u8; RT_LEN] {
        let mut b = [b' '; RT_LEN];
        b[..s.len()].copy_from_slice(s.as_bytes());
        if s.len() < RT_LEN {
            b[s.len()] = 0x0D;
        }
        b
    }

    #[test]
    fn service_name_needs_each_pair_twice() {
        let mut r = Rds::new();
        let ps = ps8("ROCK FM");
        for seg in 0..4 {
            assert_eq!(r.feed(group_0a(0xD123, seg, &ps), 0, 0), 0);
        }
        assert_eq!(r.ps(), b"", "seen once: not yet");
        let mut ch = 0;
        for seg in 0..4 {
            ch |= r.feed(group_0a(0xD123, seg, &ps), 0, 0);
        }
        assert_eq!(ch, changed::PS);
        assert_eq!(r.ps(), b"ROCK FM");
        assert_eq!(r.pi(), 0xD123);
    }

    #[test]
    fn corrupt_pairs_and_block_b_errors_are_not_shown() {
        let mut r = Rds::new();
        let ps = ps8("KLASSIK");
        let bad = ps8("KLAXXIK");
        // B with errors: dropped.
        assert_eq!(r.feed(group_0a(1, 0, &ps), 0, 2), 0);
        assert_eq!(r.bad, 1);
        for seg in 0..4 {
            r.feed(group_0a(1, seg, &ps), 0, 0);
            // A corrupt copy in between resets the candidate.
            r.feed(group_0a(1, seg, &bad), 0, 1);
            r.feed(group_0a(1, seg, &ps), 0, 0);
        }
        assert_eq!(r.ps(), b"", "no pair arrived twice in a row");
        for _ in 0..2 {
            for seg in 0..4 {
                r.feed(group_0a(1, seg, &ps), 0, 0);
                // Another group type between repeats (ignored).
                r.feed([0, 0x1000 | u16::from(seg), 0, 0], 3, 1);
            }
        }
        assert_eq!(r.ps(), b"KLASSIK");
    }

    #[test]
    fn radio_text_contiguous_and_ab_flag_clears() {
        let mut r = Rds::new();
        let t = rt64("Now: Queen - Don't Stop Me Now");
        r.feed(group_2a(7, 0, false, &t), 0, 0);
        r.feed(group_2a(7, 2, false, &t), 0, 0);
        assert_eq!(r.rt(), b"Now:", "segment 1 missing: only the first");
        r.feed(group_2a(7, 1, false, &t), 0, 0);
        assert_eq!(r.rt(), b"Now: Queen -");
        for seg in 3..9 {
            r.feed(group_2a(7, seg, false, &t), 0, 0);
        }
        assert_eq!(r.rt(), b"Now: Queen - Don't Stop Me Now");
        // A new text (flag B).
        let t2 = rt64("News");
        let ch = r.feed(group_2a(7, 0, true, &t2), 0, 0);
        assert_eq!(ch, changed::RT);
        assert_eq!(r.rt(), b"News");
    }

    #[test]
    fn a_new_station_clears_and_duplicates_count_once() {
        let mut r = Rds::new();
        let ps = ps8("ONE");
        for _ in 0..2 {
            for seg in 0..4 {
                r.feed(group_0a(0x1111, seg, &ps), 0, 0);
            }
        }
        assert_eq!(r.ps(), b"ONE");
        let g = r.groups;
        let x = group_0a(0x1111, 0, &ps);
        r.feed(x, 0, 0);
        r.feed(x, 0, 0);
        assert_eq!(r.groups, g + 1);
        let ch = r.feed(group_0a(0x2222, 0, &ps8("TWO")), 0, 0);
        assert_eq!(ch, changed::PS | changed::RT | changed::ITEM);
        assert_eq!(r.ps(), b"");
        assert_eq!(r.pi(), 0x2222);
    }

    #[test]
    fn text_of_version_b_groups() {
        let mut r = Rds::new();
        // 2B: two characters in block D.
        r.feed([5, 0x2800, 0, u16::from_be_bytes(*b"Hi")], 0, 0);
        r.feed([5, 0x2801, 0, u16::from_be_bytes([b'!', 0x0D])], 0, 0);
        assert_eq!(r.rt(), b"Hi!");
    }

    /// Regression (FM-2, 2026-11-28, found reading the decoder): a station
    /// that does not flip the A/B flag replaced a text that had an end
    /// mark with a longer one without (padded to 64): the old mark stayed
    /// and the new text was shown cut at the old one's length ("Short"
    /// then "Longe" instead of the whole new text).
    #[test]
    fn regress_rt_end_mark_kept_after_text_grew() {
        let mut r = Rds::new();
        let t1 = rt64("Short");
        for seg in 0..2 {
            r.feed(group_2a(9, seg, false, &t1), 0, 0);
        }
        assert_eq!(r.rt(), b"Short");
        let mut t2 = [b' '; RT_LEN];
        t2[..23].copy_from_slice(b"Longer text without end");
        for seg in 0..16 {
            r.feed(group_2a(9, seg, false, &t2), 0, 0);
        }
        assert_eq!(r.rt(), b"Longer text without end");
    }

    /// Regression (FM-2, 2026-11-28, found reading the decoder): a station
    /// switching from 2A (64 characters) to 2B (32) with the same A/B
    /// flag kept the 2A text's characters 32–63 after the new text.
    #[test]
    fn regress_rt_version_change_kept_the_old_tail() {
        let mut r = Rds::new();
        let mut t1 = [b'x'; RT_LEN];
        t1[..5].copy_from_slice(b"Long ");
        for seg in 0..16 {
            r.feed(group_2a(9, seg, false, &t1), 0, 0);
        }
        assert_eq!(r.rt().len(), RT_LEN);
        let mut t2 = [b' '; RT_LEN / 2];
        t2[..5].copy_from_slice(b"Short");
        for seg in 0..16 {
            r.feed(group_2b(9, seg, false, &t2), 0, 0);
        }
        assert_eq!(r.rt(), b"Short");
    }

    #[test]
    fn utf8_matches_the_standard_encoder() {
        for b in 0..=255u8 {
            let mut ours = [0u8; 4];
            let n = to_utf8(&[b], &mut ours);
            let mut std_ = [0u8; 4];
            let s = char_of(b).encode_utf8(&mut std_);
            assert_eq!(&ours[..n], s.as_bytes(), "byte {b:#04x}");
        }
    }

    #[test]
    fn utf8_mapping() {
        let mut out = [0u8; 32];
        let n = to_utf8(&[b'C', b'a', b'f', 0x82, 0x01, 0x91], &mut out);
        assert_eq!(core::str::from_utf8(&out[..n]).unwrap(), "Café ä");
        // Never cuts a character.
        let mut small = [0u8; 4];
        let n = to_utf8(&[b'a', b'b', b'c', 0x82], &mut small);
        assert_eq!(&small[..n], b"abc");
        assert_eq!(char_of(0xFF), ' ');
    }

    /// Diagnostics (2026-11-27): `fm status` shows whether this station
    /// sends clock time at all: one plausible group is heard before it is
    /// confirmed, and a new station starts unheard.
    #[test]
    fn clock_heard_per_station() {
        let t = 1_795_595_400u64;
        let mut r = Rds::new();
        assert!(!r.clock_heard());
        r.feed(group_4a(0xD123, t, 2), 0, 0);
        assert!(r.clock_heard() && r.clock().is_none());
        r.feed(group_4a(0xD123, t + 60, 2), 0, 0);
        assert!(r.clock_heard() && r.clock().is_some());
        r.reset();
        assert!(!r.clock_heard(), "a new station starts unheard");
    }

    /// Group 4A (VER-13, Settings › Date & time › Set from RDS): the clock
    /// time is taken when the next minute's group agrees, at the minute;
    /// a corrupted or implausible group, or one that disagrees, is not.
    #[test]
    fn clock_time_needs_two_agreeing_minutes() {
        // 2026-11-25 08:30 UTC.
        let t = 1_795_595_400u64;
        let g = group_4a(0xD123, t, 2);
        // MJD 61369 = 2026-11-25; hour 8; minute 30; +1 h.
        assert_eq!(g[1] & 0xF800, 0x4000);
        assert_eq!(u32::from(g[1] & 3) << 15 | u32::from(g[2] >> 1), 61_369);
        assert_eq!((g[3] >> 12, (g[3] >> 6) & 0x3F, g[3] & 0x3F), (8, 30, 2));
        let mut r = Rds::new();
        assert_eq!(r.feed(g, 0, 0), 0, "one group is not enough");
        assert_eq!(r.clock(), None);
        // Another group in between (as on air), then the next minute.
        r.feed(group_0a(0xD123, 0, &ps8("ROCK FM")), 0, 0);
        assert_eq!(r.feed(group_4a(0xD123, t + 60, 2), 0, 0), changed::CT);
        assert_eq!(r.clock(), Some(t + 60));
        assert_eq!(r.feed(group_4a(0xD123, t + 120, 2), 0, 0), changed::CT);
        assert_eq!(r.clock(), Some(t + 120));
        // A group that jumps (a corrupted C or D block) is not taken, nor
        // is the one after it unless it follows it.
        let mut r = Rds::new();
        r.feed(group_4a(1, t, 0), 0, 0);
        assert_eq!(r.feed(group_4a(1, t + 3 * 3600, 0), 0, 0), 0);
        assert_eq!(r.clock(), None);
        // Implausible: before 2020, hour 24, minute 60.
        let mut r = Rds::new();
        let old = group_4a(1, 1_500_000_000, 0);
        r.feed(old, 0, 0);
        r.feed(group_0a(1, 0, &ps8("X")), 0, 0);
        assert_eq!(r.feed(old, 0, 0), 0);
        let mut bad = g;
        bad[3] = (bad[3] & 0x0FFF) | 0x8000;
        bad[2] |= 1;
        r.feed(bad, 0, 0);
        bad[3] ^= 0x0040;
        assert_eq!(r.feed(bad, 0, 0), 0, "hour 24");
        assert_eq!(r.clock(), None);
        // The decoder lives in the radio's SRAM3 block (fw fm.rs), whose
        // window is full (2,044 of 2,044 B measured 2026-11-28): the clock
        // time took no room. FM-2 (2026-11-28) grew it 112 -> 256 B (the
        // item's names 70, the patterns 42, RT+ tags 16, confirmations 8);
        // the UI's radio text (155 B) left the block for SRAM0 to make the
        // room, so the radio's block stays 520 B (`Radio` 360 -> 504 B).
        assert_eq!(core::mem::size_of::<Rds>(), 256);
        assert_eq!(core::mem::size_of::<crate::item::Item>(), 70);
        assert_eq!(core::mem::size_of::<crate::item::Patterns>(), 42);
        // Block B in error: the group is not used at all.
        let mut r = Rds::new();
        r.feed(group_4a(1, t, 0), 0, 0);
        assert_eq!(r.feed(group_4a(1, t + 60, 0), 0, 2), 0);
        assert_eq!(r.clock(), None);
    }
}
