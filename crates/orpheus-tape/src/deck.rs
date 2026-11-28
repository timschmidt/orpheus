//! The deck's rules: what is kept of a finished piece, under which name
//! and number, on which side, and what the user is told (05 §7.3.1
//! "What is kept" and "Files, tags and the library").
//!
//! * Songs only (the default): songs of at least 45 s. Everything: talk
//!   and pieces RDS did not name too. A station without RDS: its pieces
//!   of at least 45 s, named by station and time.
//! * Incomplete (the tape began, or the station changed, during it; it
//!   stopped before the end; the start was taped over while paused): kept
//!   only with Partial songs on, marked `ORPHEUS_PARTIAL`.
//! * A pattern song whose text did not stay for most of it: not trusted,
//!   dropped (Everything keeps it as talk).
//! * One copy of each song: the library's answer ([`orpheus_library::
//!   find_song`], the journal included) decides — already there: not saved
//!   ("Already in your library"); there but incomplete and this copy
//!   complete: this one replaces it (same name, same number, its tape);
//!   not there: saved.
//! * The ring overtook the piece's start before it could be extracted:
//!   lost ("Tape too short: one song lost").
//! * Sides: Tape length C60/C90/C120 gives sides of 30/45/60 minutes; a
//!   song that does not fit on side A turns the tape; one that does not
//!   fit on side B ends it ("The tape is full").

use orpheus_library::Song;
use orpheus_rec::Format;
use orpheus_rec::name::Stamp;

use crate::name::{self, FileName};
use crate::split::{Kind, MIN_SONG_MS, Name, Piece, Search};

/// Settings › Recording settings › Keep.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Keep {
    #[default]
    Songs,
    Everything,
}

/// Settings › Recording settings › Tape length.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Length {
    C60,
    #[default]
    C90,
    C120,
    Unlimited,
}

impl Length {
    #[must_use]
    pub const fn from_index(i: i16) -> Length {
        match i {
            0 => Length::C60,
            2 => Length::C120,
            3 => Length::Unlimited,
            _ => Length::C90,
        }
    }

    /// Minutes per side (`None`: no sides).
    #[must_use]
    pub const fn side_min(self) -> Option<u32> {
        match self {
            Length::C60 => Some(30),
            Length::C90 => Some(45),
            Length::C120 => Some(60),
            Length::Unlimited => None,
        }
    }

    /// "C90".
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Length::C60 => "C60",
            Length::C90 => "C90",
            Length::C120 => "C120",
            Length::Unlimited => "",
        }
    }
}

/// Everything the tape is set to (Radio › Recording settings…).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Config {
    pub format: Format,
    /// 16 000, 44 100 or 48 000 (stereo).
    pub rate: u32,
    pub agc: bool,
    pub keep: Keep,
    pub partial: bool,
    pub length: Length,
    /// Minutes of audio the ring holds (2–60).
    pub buffer_min: u32,
    pub search: Search,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            format: Format::Flac,
            rate: 44_100,
            agc: false,
            keep: Keep::Songs,
            partial: false,
            length: Length::C90,
            buffer_min: 15,
            search: Search::Normal,
        }
    }
}

/// Channels of the tape (the tuner's stereo).
pub const CHANNELS: u8 = 2;

impl Config {
    /// Radio › Recording settings… (the Radio group's `0x0704`–`0x070B`).
    #[must_use]
    pub fn from_settings<S: orpheus_apps::services::SettingsService + ?Sized>(s: &S) -> Config {
        use orpheus_apps::settings::id;
        Config {
            format: Format::from_index(s.setting(id::TAPE_FORMAT)),
            rate: orpheus_rec::Quality::from_index(s.setting(id::TAPE_QUALITY)).rate(),
            agc: s.setting(id::TAPE_AGC) != 0,
            keep: if s.setting(id::TAPE_KEEP) == 1 { Keep::Everything } else { Keep::Songs },
            partial: s.setting(id::TAPE_PARTIAL) != 0,
            length: Length::from_index(s.setting(id::TAPE_LENGTH)),
            buffer_min: u32::try_from(s.setting(id::TAPE_BUFFER).clamp(2, 60)).unwrap_or(15),
            search: Search::from_index(s.setting(id::TAPE_SPLIT)),
        }
    }

    #[must_use]
    pub fn params(&self) -> orpheus_rec::Params {
        orpheus_rec::Params { rate: self.rate, channels: CHANNELS, format: self.format, level: 1 }
    }

    /// Bytes per PCM frame in the ring.
    #[must_use]
    pub const fn frame_bytes(&self) -> u32 {
        2 * CHANNELS as u32
    }

    #[must_use]
    pub fn ms(&self, frames: u64) -> u64 {
        frames * 1000 / u64::from(self.rate.max(1))
    }

    #[must_use]
    pub fn frames(&self, ms: u64) -> u64 {
        ms * u64::from(self.rate) / 1000
    }
}

/// Why a piece was not kept (the deck's log and `tape status`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Why {
    /// Shorter than a song.
    Short,
    /// Talk, adverts, an unnamed piece (Keep = Songs only).
    Talk,
    /// It ended while the deck was paused.
    Paused,
    /// Incomplete, and Partial songs is off.
    Partial,
    /// A pattern song whose text did not stay.
    Unsure,
    /// The ring had already overwritten its start.
    Lost,
    /// Already in the library.
    Already,
    /// Both sides full.
    TapeFull,
}

/// What the deck tells the user (toasts).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Note {
    /// Saved: "● Artist – Title" (no toast; the status line).
    Saved,
    /// "Already in your library: Artist – Title".
    Already,
    /// "Replaced the incomplete copy: Artist – Title".
    Replaced,
    /// "Tape too short: one song lost".
    Lost,
    /// "Side B" (the deck turned the tape).
    Turned,
    /// "The tape is full" (the deck stops).
    Full,
    /// "Checking repeats in this tape only until the library is ready".
    TapeOnly,
    /// "Card full: the tape stopped" (finished songs kept).
    CardFull,
    /// "The tape stopped: the card could not be written".
    CardError,
}

/// A note and the names it is about.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Told {
    pub note: Note,
    pub artist: Name,
    pub title: Name,
}

/// What to do with a finished piece.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Plan {
    Drop(Why),
    /// Ask the library ([`Deck::decide`] with the answer).
    Check,
    /// Keep without asking (a piece the duplicate rule cannot apply to).
    Keep,
}

/// A piece to save.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Save {
    /// Its number in its tape.
    pub no: u16,
    pub title: Name,
    pub artist: Name,
    /// The file name (in the tape's folder, or the replaced file's).
    pub file: FileName,
    /// Incomplete (tagged `ORPHEUS_PARTIAL`).
    pub partial: bool,
    /// This copy replaces an incomplete one.
    pub replace: Option<Song>,
    /// Its side (0 A, 1 B).
    pub side: u8,
    /// When it started on air.
    pub when: Option<Stamp>,
}

/// Counts for the screen and `tape status`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Counts {
    pub saved: u16,
    pub already: u16,
    pub replaced: u16,
    pub lost: u16,
    pub dropped: u16,
}

const NOTES: usize = 2;

/// The deck.
#[derive(Clone, Debug)]
pub struct Deck {
    pub cfg: Config,
    /// When the tape started (the clock set), for names and dates.
    pub start: Option<Stamp>,
    /// The tape's folder name, once its first song is saved.
    pub folder: Option<FileName>,
    next_no: u16,
    side: u8,
    side_frames: u64,
    pub counts: Counts,
    told: [Option<Told>; NOTES],
    told_n: usize,
    /// "Checking repeats in this tape only" was said.
    tape_only_told: bool,
    /// The tape is over (both sides full).
    pub full: bool,
    /// The last piece [`Deck::plan`] looked at, and how many it has (the
    /// firmware's log).
    pub looked: Option<Looked>,
    pub looks: u32,
}

/// A piece the deck looked at: what it was and why it was dropped.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Looked {
    pub kind: Kind,
    pub ms: u64,
    pub missed_start: bool,
    pub missed_end: bool,
    pub confident: bool,
    pub dropped: Option<Why>,
}

impl Why {
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Why::Short => "short",
            Why::Talk => "talk",
            Why::Paused => "paused",
            Why::Partial => "partial",
            Why::Unsure => "unsure",
            Why::Lost => "lost",
            Why::Already => "already",
            Why::TapeFull => "tape-full",
        }
    }
}

impl Deck {
    #[must_use]
    pub fn new(cfg: Config, start: Option<Stamp>) -> Deck {
        Deck {
            cfg,
            start,
            folder: None,
            next_no: 1,
            side: 0,
            side_frames: 0,
            counts: Counts::default(),
            told: [None; NOTES],
            told_n: 0,
            looked: None,
            looks: 0,
            tape_only_told: false,
            full: false,
        }
    }

    /// The side being recorded (0 A, 1 B) and the minutes on it.
    #[must_use]
    pub fn side(&self) -> (u8, u64) {
        (self.side, self.cfg.ms(self.side_frames) / 60_000)
    }

    /// The next number in this tape.
    #[must_use]
    pub fn next_no(&self) -> u16 {
        self.next_no
    }

    /// Tell the user something (the oldest note goes if nobody looked).
    pub fn tell(&mut self, note: Note, artist: &str, title: &str) {
        if self.told_n == NOTES {
            self.told.copy_within(1.., 0);
            self.told_n -= 1;
        }
        self.told[self.told_n] = Some(Told { note, artist: Name::of(artist), title: Name::of(title) });
        self.told_n += 1;
    }

    /// The next note, oldest first.
    pub fn take_note(&mut self) -> Option<Told> {
        if self.told_n == 0 {
            return None;
        }
        let t = self.told[0].take();
        self.told.copy_within(1.., 0);
        self.told[NOTES - 1] = None;
        self.told_n -= 1;
        t
    }

    /// When a piece started on air.
    #[must_use]
    pub fn when(&self, p: &Piece) -> Option<Stamp> {
        self.start.map(|s| name::add_secs(&s, self.cfg.ms(p.start) / 1000))
    }

    /// The names a piece is saved under: RDS's for a song, station and
    /// time for the others, " (part N)" for parts.
    #[must_use]
    pub fn names(&self, p: &Piece) -> (Name, Name) {
        let when = self.when(p);
        let (mut title, artist) = match p.kind {
            Kind::Song => (p.title, p.artist),
            Kind::Unnamed => (name::unnamed_title(p.ps.as_str(), p.khz, when.as_ref()), station(p)),
            Kind::Talk => (name::talk_title(p.ps.as_str(), p.khz, when.as_ref()), station(p)),
        };
        if p.part > 0 {
            title.push(" (part ");
            title.push_num(u32::from(p.part), 1);
            title.push(")");
        }
        if title.is_empty() {
            title = name::unnamed_title(p.ps.as_str(), p.khz, when.as_ref());
        }
        (title, artist)
    }

    /// First look at a finished piece. `lost`: the ring no longer holds
    /// its start.
    pub fn plan(&mut self, p: &Piece, lost: bool) -> Plan {
        let why = self.drop_reason(p, lost);
        self.looks = self.looks.wrapping_add(1);
        self.looked = Some(Looked {
            kind: p.kind,
            ms: self.cfg.ms(p.frames()),
            missed_start: p.missed_start,
            missed_end: p.missed_end,
            confident: p.confident,
            dropped: why,
        });
        if let Some(w) = why {
            self.counts.dropped += 1;
            if w == Why::Lost {
                self.counts.lost += 1;
                let (t, a) = self.names(p);
                self.tell(Note::Lost, a.as_str(), t.as_str());
            }
            return Plan::Drop(w);
        }
        if p.kind == Kind::Song { Plan::Check } else { Plan::Keep }
    }

    fn drop_reason(&self, p: &Piece, lost: bool) -> Option<Why> {
        if self.full {
            return Some(Why::TapeFull);
        }
        if p.paused {
            return Some(Why::Paused);
        }
        let ms = self.cfg.ms(p.frames());
        let everything = self.cfg.keep == Keep::Everything;
        match p.kind {
            Kind::Song if !p.confident && !everything => return Some(Why::Unsure),
            Kind::Song | Kind::Unnamed if ms < u64::from(MIN_SONG_MS) && p.part == 0 => {
                if !everything {
                    return Some(Why::Short);
                }
            }
            Kind::Talk if !everything => return Some(Why::Talk),
            _ => {}
        }
        // Talk and unnamed bits of a few seconds are not worth a file.
        if ms < 5_000 {
            return Some(Why::Short);
        }
        if p.incomplete() && !self.cfg.partial {
            return Some(Why::Partial);
        }
        if lost {
            return Some(Why::Lost);
        }
        None
    }

    /// Decide a piece. `found`: the library's answer for a song (`None`
    /// otherwise or when it is not there); `library`: a library exists
    /// (without one the check covered the journal and the tapes' folders,
    /// and the first song says so).
    pub fn decide(&mut self, p: &Piece, found: Option<Song>, library: bool) -> Result<Save, Why> {
        let (title, artist) = self.names(p);
        if p.kind == Kind::Song && !library && !self.tape_only_told {
            self.tape_only_told = true;
            self.tell(Note::TapeOnly, "", "");
        }
        let partial = p.incomplete();
        let replace = match found {
            Some(f) if f.partial() && !partial => Some(f),
            Some(_) => {
                self.counts.already += 1;
                self.counts.dropped += 1;
                self.tell(Note::Already, artist.as_str(), title.as_str());
                return Err(Why::Already);
            }
            None => None,
        };
        let when = self.when(p);
        if let Some(r) = replace {
            self.counts.replaced += 1;
            self.tell(Note::Replaced, artist.as_str(), title.as_str());
            // The file name comes from the replaced file (the caller looks
            // it up); the number is the old one.
            return Ok(Save {
                no: r.track,
                title,
                artist,
                file: FileName::new(),
                partial,
                replace,
                side: self.side,
                when,
            });
        }
        // Sides.
        if let Some(min) = self.cfg.length.side_min() {
            let cap = self.cfg.frames(u64::from(min) * 60_000);
            if self.side_frames + p.frames() > cap {
                if self.side == 0 && p.frames() <= cap {
                    self.side = 1;
                    self.side_frames = 0;
                    self.tell(Note::Turned, "", "");
                } else {
                    self.full = true;
                    self.counts.dropped += 1;
                    self.tell(Note::Full, "", "");
                    return Err(Why::TapeFull);
                }
            }
            self.side_frames += p.frames();
        }
        let no = self.next_no;
        self.next_no += 1;
        self.counts.saved += 1;
        // Talk and unnamed pieces carry the station in their title: the
        // file name does not repeat it.
        let by = if p.kind == Kind::Song { artist.as_str() } else { "" };
        let file = name::song_file(no, by, title.as_str(), self.cfg.format.ext());
        Ok(Save { no, title, artist, file, partial, replace: None, side: self.side, when })
    }

    /// A save failed after [`Deck::decide`] (the file could not be made or
    /// written): its number is free again if it was the last.
    pub fn unsave(&mut self, s: &Save) {
        if s.replace.is_none() && s.no + 1 == self.next_no {
            self.next_no = s.no;
        }
        self.counts.saved = self.counts.saved.saturating_sub(1);
    }

    /// The tape's folder name for the first song (`ps`/`khz`: the
    /// station then).
    #[must_use]
    pub fn folder_name(&self, ps: &str, khz: u32) -> FileName {
        name::folder(self.start.as_ref(), ps, khz)
    }
}

fn station(p: &Piece) -> Name {
    let mut a = Name::new();
    name::push_station_short(p.ps.as_str(), p.khz, &mut a);
    a
}
