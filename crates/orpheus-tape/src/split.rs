//! Splitting the tape into pieces (05 §7.3.1 "Splitting"): live, from the
//! window levels ([`crate::level`]) and the RDS item (FM-2's `Item`:
//! generation, running, names, source).
//!
//! * A piece is a run of one RDS item state: a new generation (an RT+
//!   toggle, a new pattern item) or a change of the running bit is an
//!   **edge**. Names that fill in later under the same generation name the
//!   open piece.
//! * Each edge is then moved to the real boundary: the quietest stretch
//!   of 20 ms windows within the search window around it (start of a
//!   song −8 s … +3 s, since RDS lags; end −3 s … +8 s; a song-to-song
//!   toggle both: −8 s … +8 s; [`Search`] tightens or loosens them), a
//!   stretch at least 12 dB under the songs' own level. The piece before
//!   ends where the stretch starts, the next begins where it ends. With
//!   none (a crossfade, a DJ over the fade) both are cut at the edge with
//!   a 1 s fade. The search waits until the window after the edge has
//!   passed (a few seconds behind live), or is done at once with what is
//!   there when the next edge comes first.
//! * No RDS on the station: a piece is cut at a quiet stretch ≥ 0.6 s
//!   under −45 dBFS once it has run 90 s.
//! * Longer than the part length ([`Config::part_windows`]: 15 min, less
//!   with a short buffer): cut there, kept as parts.
//! * Tuning ends the piece in progress (cut by a station change: missed
//!   end); the piece on air when the tape starts or the station changes
//!   missed its start. Pause: a piece that ends while paused is dropped;
//!   one that started while paused missed its start.
//! * A pattern item interrupted once by a text not learnt as a slogan
//!   comes back with its own generation (FM-2): the song is held until the
//!   next piece has run 45 s, and an interruption that ends in the song's
//!   generation is folded back into it (its time counts as "away": a
//!   pattern song is trusted only if its text stayed for most of it).
//!
//! * An RT+ song whose tags go for a moment (a new item, running, no
//!   names) and come back with the same names within [`RESUME_MS`] is
//!   resumed: held at the queue's front meanwhile, the stretch between
//!   becomes part of it (UI-5e on the player, 2026-11-28).
//!
//! What a piece *is* (song, talk, unnamed) is decided at the end
//! ([`Kind`]); what is kept is the deck's business. Unnamed pieces are
//! those of a station that has named nothing since it was tuned; on one
//! that names its items, an unnamed stretch is talk.

use crate::level::{Level, of_db};
use crate::text::Text;

/// Windows of history kept (30.72 s at 20 ms: the widest search window
/// before and after an edge, 24 s, with room).
pub const HIST: usize = 1536;
/// Pieces shorter than this are not songs (jingles).
pub const MIN_SONG_MS: u32 = 45_000;
/// An RT+ song whose tags come back (same names) within this long after
/// they went is resumed, the stretch between taken as part of it.
pub const RESUME_MS: u32 = 30_000;
/// The no-RDS rule: a quiet stretch this long …
pub const QUIET_MS: u32 = 600;
/// … under this level …
pub const QUIET_DB: i32 = -45;
/// … after this much programme.
pub const QUIET_AFTER_MS: u32 = 90_000;
/// A gap is this far under the songs' level (dB).
pub const GAP_DB: u8 = 12;
/// The cut stretch: windows within this of the gap's quietest (dB).
pub const RUN_DB: u8 = 6;
/// The longest piece before it is cut into parts.
pub const MAX_PART_MS: u32 = 15 * 60_000;
/// After a tune (or the tape's start) the first item seen is the one on
/// air already: it missed its start.
pub const TUNE_SETTLE_MS: u32 = 30_000;

/// Where an item's names came from (FM-2's `item::Source`).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Source {
    #[default]
    None,
    RtPlus,
    Pattern,
}

/// The RDS item now.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rds<'a> {
    pub generation: u8,
    pub running: bool,
    pub source: Source,
    pub title: &'a str,
    pub artist: &'a str,
}

/// Split search (Settings › Recording settings › Split search).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Search {
    Tighter,
    #[default]
    Normal,
    Looser,
}

impl Search {
    #[must_use]
    pub const fn from_index(i: i16) -> Search {
        match i {
            0 => Search::Tighter,
            2 => Search::Looser,
            _ => Search::Normal,
        }
    }

    /// (start before, start after, end before, end after) in ms.
    #[must_use]
    pub const fn windows_ms(self) -> [u32; 4] {
        match self {
            Search::Tighter => [5_000, 2_000, 2_000, 5_000],
            Search::Normal => [8_000, 3_000, 3_000, 8_000],
            Search::Looser => [12_000, 4_000, 4_000, 12_000],
        }
    }
}

/// The splitter's settings.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Config {
    /// Frames per 20 ms window.
    pub window_frames: u32,
    pub search: Search,
    /// Longest piece, in windows.
    pub part_windows: u32,
}

impl Config {
    /// Parts of at most 15 min, and at most the ring less a margin (a
    /// part must still be in the ring when it is extracted).
    #[must_use]
    pub fn new(rate: u32, search: Search, ring_ms: u64) -> Config {
        let margin = (ring_ms / 8).max(20_000);
        let part = ring_ms.saturating_sub(margin).clamp(30_000, u64::from(MAX_PART_MS));
        Config {
            window_frames: crate::level::Meter::window_frames(rate),
            search,
            part_windows: (part / u64::from(crate::level::WINDOW_MS)) as u32,
        }
    }
}

const fn win(ms: u32) -> u64 {
    (ms / crate::level::WINDOW_MS) as u64
}

/// A name (RDS names are at most 64 characters together).
pub type Name = Text<96>;

/// What a piece is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// A named item that was running (RT+ running bit, or a pattern item).
    Song,
    /// Between songs: the RT+ item not running, or nothing named.
    Talk,
    /// No RDS item at all (a station without RDS): cut at quiet gaps.
    Unnamed,
}

/// A finished piece.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Piece {
    /// First and one past the last frame (tape frames since the start).
    pub start: u64,
    pub end: u64,
    pub kind: Kind,
    pub source: Source,
    pub title: Name,
    pub artist: Name,
    pub fade_in: bool,
    pub fade_out: bool,
    /// The tape began, or the station changed, during it; or it started
    /// while paused.
    pub missed_start: bool,
    /// The tape stopped, or the station changed, before its end.
    pub missed_end: bool,
    /// It ended while the deck was paused: not taped.
    pub paused: bool,
    /// Part number of a long piece (0: not cut into parts).
    pub part: u8,
    /// The station (kHz) and its name and programme type then.
    pub khz: u32,
    pub ps: Text<16>,
    pub pty: u8,
    /// A pattern song whose text stayed for most of it (RT+ and unnamed
    /// pieces: true).
    pub confident: bool,
    /// Its mean window level.
    pub level: Level,
}

impl Piece {
    /// Frames.
    #[must_use]
    pub fn frames(&self) -> u64 {
        self.end.saturating_sub(self.start)
    }

    /// Incomplete: missed start or end.
    #[must_use]
    pub fn incomplete(&self) -> bool {
        self.missed_start || self.missed_end
    }
}

#[derive(Clone, Copy, Debug)]
struct Open {
    start: u64,
    gen_: u8,
    running: bool,
    source: Source,
    title: Name,
    artist: Name,
    sum: u64,
    n: u32,
    away: u64,
    missed_start: bool,
    fade_in: bool,
    part: u8,
    khz: u32,
    ps: Text<16>,
    pty: u8,
    /// Made at a tune (or the start): a placeholder until RDS speaks.
    tuned: bool,
    /// Current run of quiet windows (the no-RDS rule).
    quiet: u32,
}

impl Open {
    fn named(&self) -> bool {
        !self.title.is_empty() || !self.artist.is_empty()
    }

    /// A stretch where a song's tags may only have gone for a moment: an
    /// item running without names, or no item at all. Not an item that
    /// stopped running (the station's own "this song is over").
    fn tags_gone(&self) -> bool {
        !self.named() && (self.source == Source::None || (self.running && self.source == Source::RtPlus))
    }

    fn song_like(&self) -> bool {
        self.running && self.source != Source::None
    }

    fn mean(&self) -> Option<u32> {
        (self.n > 0).then(|| (self.sum / u64::from(self.n)) as u32)
    }
}

#[derive(Clone, Copy, Debug)]
struct Closed {
    open: Open,
    end: u64,
    fade_out: bool,
    missed_end: bool,
    paused: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    /// Song to song: one stretch for both.
    Toggle,
    /// A song ends (talk follows).
    End,
    /// A song starts (after talk).
    Start,
}

#[derive(Clone, Copy, Debug)]
struct Pending {
    edge: u64,
    old: Open,
    mode: Mode,
    paused: bool,
}

const QUEUE: usize = 8;

/// The splitter. About 5 KiB (the history and the finished pieces).
#[derive(Clone, Debug)]
pub struct Splitter {
    cfg: Config,
    hist: [Level; HIST],
    /// Windows seen.
    w: u64,
    cur: Option<Open>,
    pending: Option<Pending>,
    /// Finished pieces, oldest first.
    q: [Option<Closed>; QUEUE],
    qn: usize,
    paused: bool,
    /// The tape stopped: nothing is held back.
    stopped: bool,
    khz: u32,
    ps: Text<16>,
    pty: u8,
    /// Changes of the station's name since it was tuned: a station whose
    /// name scrolls through words (dynamic PS: "DURAN AN", "ELECTRIC", …)
    /// has none to name a tape after.
    ps_changes: u8,
    /// The station has named an item (RT+ or a pattern) since it was
    /// tuned: its unnamed stretches are not songs.
    named: bool,
    /// Pieces lost because the queue was full (the deck could not keep up).
    pub overflow: u32,
}

/// Name changes after which a station's name is taken as scrolling text.
const PS_DYNAMIC: u8 = 2;

impl Splitter {
    #[must_use]
    pub fn new(cfg: Config, khz: u32) -> Splitter {
        let mut s = Splitter {
            cfg,
            hist: [0; HIST],
            w: 0,
            cur: None,
            pending: None,
            q: [None; QUEUE],
            qn: 0,
            paused: false,
            stopped: false,
            khz,
            ps: Text::new(),
            pty: 0,
            ps_changes: 0,
            named: false,
            overflow: 0,
        };
        s.cur = Some(s.placeholder());
        s
    }

    /// Windows seen so far.
    #[must_use]
    pub fn windows(&self) -> u64 {
        self.w
    }

    /// The piece in progress: (its RDS names, whether it is song-like).
    #[must_use]
    pub fn current(&self) -> Option<(&str, &str, bool)> {
        self.cur.as_ref().map(|c| (c.artist.as_str(), c.title.as_str(), c.song_like()))
    }

    fn placeholder(&self) -> Open {
        Open {
            start: self.w,
            gen_: 0,
            running: false,
            source: Source::None,
            title: Name::new(),
            artist: Name::new(),
            sum: 0,
            n: 0,
            away: 0,
            missed_start: true,
            fade_in: false,
            part: 0,
            khz: self.khz,
            ps: self.ps,
            pty: self.pty,
            tuned: true,
            quiet: 0,
        }
    }

    fn level_at(&self, w: u64) -> Level {
        self.hist[(w % HIST as u64) as usize]
    }

    /// The station's name and programme type (they arrive after a tune).
    pub fn station_info(&mut self, ps: &str, pty: u8) {
        let new = Text::of(ps.trim());
        if new != self.ps && !self.ps.is_empty() && !new.is_empty() {
            self.ps_changes = self.ps_changes.saturating_add(1);
        }
        // A scrolling name: the tape is named after the frequency (UI-5e
        // on the player, 2026-11-28: "Tape ansits (FM 92.90)", a fragment
        // of the station's scrolling text).
        self.ps = if self.ps_changes >= PS_DYNAMIC { Text::new() } else { new };
        self.pty = pty;
        if let Some(c) = self.cur.as_mut() {
            c.ps = self.ps;
            c.pty = pty;
        }
    }

    /// One more window.
    pub fn level(&mut self, l: Level) {
        let w = self.w;
        self.hist[(w % HIST as u64) as usize] = l;
        self.w += 1;
        if let Some(p) = self.pending
            && self.w >= p.edge + self.post(p.mode)
        {
            self.resolve();
        }
        let Some(mut c) = self.cur else { return };
        c.sum += u64::from(l);
        c.n += 1;
        // A station without RDS: cut at quiet gaps once a piece has run.
        if c.source == Source::None && !c.running && self.pending.is_none() {
            if l < of_db(QUIET_DB) {
                c.quiet += 1;
            } else {
                let quiet = u64::from(c.quiet);
                c.quiet = 0;
                let gap_at = w.saturating_sub(quiet);
                if quiet >= win(QUIET_MS) && gap_at >= c.start + win(QUIET_AFTER_MS) {
                    self.cur = Some(c);
                    self.close_at(gap_at, w, false);
                    return;
                }
            }
        }
        self.cur = Some(c);
        // A live set: parts.
        if self.w - c.start >= u64::from(self.cfg.part_windows) && self.pending.is_none() {
            self.split_part();
        }
    }

    fn post(&self, m: Mode) -> u64 {
        let [_, sa, _, ea] = self.cfg.search.windows_ms();
        win(match m {
            Mode::Toggle | Mode::End => ea,
            Mode::Start => sa,
        })
    }

    fn pre(&self, m: Mode) -> u64 {
        let [sb, _, eb, _] = self.cfg.search.windows_ms();
        win(match m {
            Mode::Toggle | Mode::Start => sb,
            Mode::End => eb,
        })
    }

    /// The RDS item now.
    pub fn rds(&mut self, r: &Rds<'_>) {
        let Some(mut c) = self.cur else { return };
        if r.source != Source::None && !(r.title.is_empty() && r.artist.is_empty()) {
            self.named = true;
        }
        if r.generation == c.gen_ && r.running == c.running && r.source == c.source {
            let was_named = c.named();
            if !r.title.is_empty() {
                c.title = Name::of(r.title);
            }
            if !r.artist.is_empty() {
                c.artist = Name::of(r.artist);
            }
            self.cur = Some(c);
            if !was_named && c.named() && c.running && c.source == Source::RtPlus {
                self.resume_rtplus();
            }
            return;
        }
        // The placeholder of a tune (or the tape's start): the first item
        // RDS names is the one already on air (it missed its start).
        // Within the settle time the placeholder simply becomes it; "no
        // item yet" changes nothing.
        if c.tuned {
            if r.source == Source::None {
                c.gen_ = r.generation;
                c.running = r.running;
                self.cur = Some(c);
                return;
            }
            c.tuned = false;
            if self.w - c.start <= win(TUNE_SETTLE_MS) {
                c.gen_ = r.generation;
                c.running = r.running;
                c.source = r.source;
                c.title = Name::of(r.title);
                c.artist = Name::of(r.artist);
                self.cur = Some(c);
                return;
            }
            self.cur = Some(c);
        }
        if self.pending.is_some() {
            self.resolve();
        }
        let Some(old) = self.cur.take() else { return };
        // A one-off interruption of a held pattern song ends in its own
        // generation: fold it back.
        if r.source == Source::Pattern
            && self.w - old.start < win(MIN_SONG_MS)
            && let Some(last) = self.qn.checked_sub(1)
            && let Some(h) = self.q[last]
            && h.open.source == Source::Pattern
            && h.open.gen_ == r.generation
            && !h.paused
        {
            self.q[last] = None;
            self.qn = last;
            let mut back = h.open;
            back.away += self.w.saturating_sub(h.end);
            self.cur = Some(back);
            return;
        }
        let new = Open {
            start: self.w,
            gen_: r.generation,
            running: r.running,
            source: r.source,
            title: Name::of(r.title),
            artist: Name::of(r.artist),
            sum: 0,
            n: 0,
            away: 0,
            missed_start: self.paused,
            fade_in: false,
            part: 0,
            khz: self.khz,
            ps: self.ps,
            pty: self.pty,
            tuned: false,
            quiet: 0,
        };
        let mode = match (old.song_like(), new.song_like()) {
            (true, true) => Some(Mode::Toggle),
            (true, false) => Some(Mode::End),
            (false, true) => Some(Mode::Start),
            (false, false) => None,
        };
        self.cur = Some(new);
        match mode {
            Some(mode) => self.pending = Some(Pending { edge: self.w, old, mode, paused: self.paused }),
            None => {
                // Talk to talk: cut where it changed.
                self.cur = Some(old);
                let w = self.w;
                self.close_with(w, w, false, false);
                self.cur = Some(new);
            }
        }
    }

    /// Resolve the pending edge with the windows seen so far.
    fn resolve(&mut self) {
        let Some(p) = self.pending.take() else { return };
        let lo = p
            .edge
            .saturating_sub(self.pre(p.mode))
            .max(p.old.start + 1)
            .max(self.w.saturating_sub(HIST as u64 - 1));
        let hi = (p.edge + self.post(p.mode)).min(self.w);
        let new_mean = self.cur.and_then(|c| c.mean());
        let reference = match (p.old.song_like().then(|| p.old.mean()).flatten(), new_mean) {
            (Some(a), Some(b)) => a.max(b),
            (Some(a), None) | (None, Some(a)) => a,
            (None, None) => p.old.mean().unwrap_or(0),
        };
        let gap = self.find_gap(lo, hi, reference, p.edge);
        let (end, start, fade) = match gap {
            Some((a, b)) => (a, b, false),
            None => (p.edge, p.edge, true),
        };
        let closed = Closed { open: p.old, end, fade_out: fade, missed_end: false, paused: p.paused };
        if let Some(c) = self.cur.as_mut()
            && c.start == p.edge
        {
            c.start = start;
            c.fade_in = fade;
        }
        self.push(closed);
    }

    /// The quietest stretch in `lo..hi` at least [`GAP_DB`] under
    /// `reference`: `(first window, one past the last)`.
    fn find_gap(&self, lo: u64, hi: u64, reference: u32, edge: u64) -> Option<(u64, u64)> {
        let limit = reference.checked_sub(u32::from(GAP_DB) * 2)?;
        let mut best: Option<(u8, u64)> = None;
        let mut w = lo;
        while w < hi {
            if u32::from(self.level_at(w)) > limit {
                w += 1;
                continue;
            }
            let mut m = u8::MAX;
            let mut at = w;
            while w < hi && u32::from(self.level_at(w)) <= limit {
                if self.level_at(w) < m {
                    m = self.level_at(w);
                    at = w;
                }
                w += 1;
            }
            let dist = edge.abs_diff(at);
            let better = match best {
                None => true,
                Some((bm, bat)) => m < bm || (m == bm && dist < edge.abs_diff(bat)),
            };
            if better {
                best = Some((m, at));
            }
        }
        let (m, at) = best?;
        // The stretch around the quietest window within RUN_DB of it.
        let near = u32::from(m) + u32::from(RUN_DB) * 2;
        let ok = |w: u64| u32::from(self.level_at(w)) <= near.min(limit);
        let mut a = at;
        while a > lo && ok(a - 1) {
            a -= 1;
        }
        let mut b = at + 1;
        while b < hi && ok(b) {
            b += 1;
        }
        Some((a, b))
    }

    fn push(&mut self, c: Closed) {
        if self.qn == QUEUE {
            // The deck is far behind: the oldest piece that is no song goes
            // (a station whose RadioText changes every few seconds makes
            // many short talk pieces: 19 lost in one 27-minute tape on the
            // player), else the oldest. The front stays: it may be a song
            // held for a resumption.
            let i = (1..self.qn).find(|&i| self.q[i].is_some_and(|q| !q.open.named())).unwrap_or(0);
            self.q.copy_within(i + 1.., i);
            self.q[QUEUE - 1] = None;
            self.qn -= 1;
            self.overflow += 1;
        }
        self.q[self.qn] = Some(c);
        self.qn += 1;
    }

    /// Close the current piece at `end`; the next starts at `next`.
    fn close_with(&mut self, end: u64, next: u64, missed_end: bool, fade: bool) {
        let Some(c) = self.cur.take() else { return };
        self.push(Closed { open: c, end, fade_out: fade, missed_end, paused: self.paused });
        let mut n = self.placeholder();
        n.start = next;
        n.missed_start = self.paused;
        n.tuned = false;
        self.cur = Some(n);
    }

    fn close_at(&mut self, end: u64, next: u64, missed_end: bool) {
        self.close_with(end, next, missed_end, false);
    }

    fn split_part(&mut self) {
        let Some(mut c) = self.cur else { return };
        let w = self.w;
        let part = c.part.max(1);
        c.part = part;
        self.push(Closed { open: c, end: w, fade_out: false, missed_end: false, paused: self.paused });
        c.start = w;
        c.part = part + 1;
        c.sum = 0;
        c.n = 0;
        c.away = 0;
        c.missed_start = self.paused;
        c.fade_in = false;
        self.cur = Some(c);
    }

    /// The current RT+ item has just been named the same as the last song
    /// in the queue, and only stretches whose tags were gone lie between
    /// (`Open::tags_gone`), all within
    /// [`RESUME_MS`]: the station dropped the song's tags for a moment
    /// (UI-5e on the player, 2026-11-28: "My Life" cut into 99.7 s, 12 s
    /// "unnamed" and 92.8 s, the second part refused as "already in the
    /// library"). The song resumes; the pieces between are part of it.
    fn resume_rtplus(&mut self) {
        let Some(c) = self.cur else { return };
        if self.pending.is_some() {
            self.resolve();
        }
        let Some(i) = (0..self.qn).rev().find(|&i| self.q[i].is_some_and(|h| h.open.named())) else {
            return;
        };
        let Some(h) = self.q[i] else { return };
        let gone_between = self.q[i + 1..self.qn].iter().flatten().all(|n| n.open.tags_gone());
        let same = gone_between
            && h.open.source == Source::RtPlus
            && h.open.running
            && !h.missed_end
            && !h.paused
            && h.open.title == c.title
            && h.open.artist == c.artist
            && c.start.saturating_sub(h.end) < win(RESUME_MS);
        if !same {
            return;
        }
        for q in &mut self.q[i..self.qn] {
            *q = None;
        }
        self.qn = i;
        let mut back = h.open;
        back.away += c.start.saturating_sub(h.end);
        back.gen_ = c.gen_;
        back.sum += c.sum;
        back.n += c.n;
        self.cur = Some(back);
    }

    /// The front piece is a pattern song kept back for a merge-back until
    /// the next piece has run long enough.
    fn front_held(&self) -> bool {
        let Some(Some(f)) = self.q.first() else { return false };
        if f.open.source == Source::RtPlus && f.open.running && f.open.named() && !f.missed_end {
            // An RT+ song: held while only stretches whose tags are gone
            // follow it (`Open::tags_gone`), for as long as a resumption can
            // still fold them back (`resume_rtplus`).
            let gone_after = self.q[1..self.qn].iter().flatten().all(|n| n.open.tags_gone());
            let cur_gone = self.cur.is_none_or(|c| c.tags_gone());
            return gone_after
                && cur_gone
                && self.pending.is_none_or(|p| p.old.tags_gone())
                && self.w.saturating_sub(f.end) < win(RESUME_MS);
        }
        if f.open.source != Source::Pattern || self.qn > 2 {
            return false;
        }
        let since = if self.qn == 2 { self.q[1].map_or(f.end, |n| n.open.start) } else { f.end };
        self.w.saturating_sub(since) < win(MIN_SONG_MS)
    }

    /// The station changed (or was tuned again): the piece in progress is
    /// cut (missed end); the next one is whatever is on air (missed start).
    pub fn station(&mut self, khz: u32) {
        if self.pending.is_some() {
            self.resolve();
        }
        let w = self.w;
        self.khz = khz;
        self.ps = Text::new();
        self.ps_changes = 0;
        self.named = false;
        self.pty = 0;
        if let Some(c) = self.cur.take() {
            self.push(Closed { open: c, end: w, fade_out: false, missed_end: true, paused: self.paused });
        }
        self.cur = Some(self.placeholder());
    }

    /// The deck's pause button.
    pub fn pause(&mut self, on: bool) {
        self.paused = on;
    }

    /// The tape stops: the piece in progress missed its end.
    pub fn stop(&mut self) {
        if self.pending.is_some() {
            self.resolve();
        }
        let w = self.w;
        if let Some(c) = self.cur.take() {
            self.push(Closed { open: c, end: w, fade_out: false, missed_end: true, paused: self.paused });
        }
        // Nothing is held back any more.
        self.stopped = true;
    }

    /// A finished piece can be popped.
    #[must_use]
    pub fn ready(&self) -> bool {
        self.qn > 0 && (self.stopped || !self.front_held())
    }

    /// The next finished piece, oldest first.
    pub fn pop(&mut self) -> Option<Piece> {
        if self.qn == 0 || (!self.stopped && self.front_held()) {
            return None;
        }
        let c = self.q[0].take()?;
        self.q.copy_within(1.., 0);
        self.q[QUEUE - 1] = None;
        self.qn -= 1;
        Some(self.piece(&c))
    }

    fn piece(&self, c: &Closed) -> Piece {
        let o = &c.open;
        let named = !o.title.is_empty() || !o.artist.is_empty();
        // A station that names its items: what it leaves unnamed is not a
        // song (UI-5e on the player: 70 s of a station sending RT+ saved as
        // "FM 92.90 – 2026-11-28 21-48"). Unnamed pieces are for stations
        // that name nothing (cut at quiet gaps).
        let unnamed = if self.named { Kind::Talk } else { Kind::Unnamed };
        let kind = if o.source == Source::None && !o.running {
            unnamed
        } else if o.running && named {
            Kind::Song
        } else if o.running && o.source == Source::RtPlus {
            unnamed
        } else {
            Kind::Talk
        };
        let len = c.end.saturating_sub(o.start);
        let f = u64::from(self.cfg.window_frames);
        Piece {
            start: o.start * f,
            end: c.end.max(o.start) * f,
            kind,
            source: o.source,
            title: o.title,
            artist: o.artist,
            fade_in: o.fade_in,
            fade_out: c.fade_out,
            missed_start: o.missed_start,
            missed_end: c.missed_end,
            paused: c.paused,
            part: o.part,
            khz: o.khz,
            ps: o.ps,
            pty: o.pty,
            confident: o.source != Source::Pattern || o.away * 2 < len.max(1),
            level: o.mean().unwrap_or(0).min(240) as Level,
        }
    }
}
