//! Host implementation of the `orpheus-apps` service traits: plain state with
//! scriptable fakes (`set:battery=8`, `set:card=absent`, `set:usb=host` …)
//! and a log of everything the screens asked for.

use std::cell::Cell;

use anyhow::{Result, bail};
use orpheus_apps::screens::{self, AppScreen};
use orpheus_apps::services::{
    self, BatteryInfo, BluetoothService, CardInfo, CardState, ClockService, DateTime, DrainLog, FsKind,
    PlaybackService, Playing, PowerRequest, PowerService, SettingsService, StorageOutcome, StorageRequest,
    StorageService, SystemService, UsbMode, UsbService, UsbState,
};
use orpheus_apps::services::{AuthEntry, AuthOutcome, AuthRequest, AuthService, Code, VaultState};
use orpheus_apps::services::{
    Bookmark, BrowseFilter, BrowseService, DirId, Entry, FileOp, FileRef, Levels, LibList, LibListing,
    LibNow, LibRow, LibraryService, LibraryState, Listing, LyricLine, PicReq, PicState, PictureService,
    PlayerCmd, PlayerService, PlayerState, QueueEntry, TextService, TrackInfo,
};
use orpheus_apps::services::{BootSlot, UpdateFile, UpdateInfo, UpdateRequest, UpdateService};
use orpheus_apps::services::{BtDevice, BtList, BtPhase, BtRequest, StepsInfo, StepsService, ToolsService};
use orpheus_apps::services::{DriveInfo, DriveRequest, UsbDriveService};
use orpheus_apps::services::{PresetOp, Presets, RadioInfo, RadioRequest, RadioService, Region};
use orpheus_apps::services::{RecInfo, RecRequest, RecorderService, rec_settings};
use orpheus_apps::settings::{SettingId, SettingsCache, id, lang_code};
use orpheus_apps::tools::{self, Tools};
use orpheus_apps::{App, Lang};
use orpheus_power::charger::ChargeState;
use orpheus_ui::event::{BtState, Event, ServiceEvent, Source};
use orpheus_ui::geom::Rect;
use orpheus_ui::gfx::Gfx;
use orpheus_ui::input::KeyGate;
use orpheus_ui::nav::{Arg, ScreenId};
use orpheus_ui::shell::System;
use orpheus_ui::theme::{Accent, Palette, Theme};
use orpheus_ui::widgets::bars::{MiniPlayer, Status};

use crate::auth::SimAuth;
use crate::books::SimBooks;
use crate::bt::FakeBt;
use crate::drive::SimDrive;
use crate::games::SimGames;
use crate::media::Media;
use crate::radio::SimRadio;
use crate::recorder::SimRecorder;
use crate::seq::SimSeq;
use crate::steps::FakeSteps;
use crate::tape::SimTape;
use crate::{Host, packs};

/// Something the screens asked the services to do.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Logged {
    Power(PowerRequest),
    Storage(StorageRequest),
    Usb(UsbMode),
    SetTime(DateTime),
    FactoryReset,
}

pub struct HostServices {
    pub settings: SettingsCache,
    pub battery: BatteryInfo,
    pub sleep_left: Option<u16>,
    pub clock: DateTime,
    pub card: CardState,
    pub card_info: CardInfo,
    pub playing: Option<(&'static str, &'static str, Source, u16)>,
    pub volume: u8,
    pub usb: UsbState,
    pub bt: FakeBt,
    bt_seen: BtState,
    /// The radio (UI-5a): the firmware's service over the fake tuner.
    pub radio: SimRadio,
    radio_on: bool,
    /// The recorder (UI-5b): the firmware's session over a fake ADC,
    /// writing to the simulated card.
    pub rec: SimRecorder,
    /// The radio's tape (UI-5e).
    pub tape: SimTape,
    pub langs: Vec<Lang>,
    pub lang: Lang,
    pub dual_boot: bool,
    /// About's firmware slot (`set:slot=B`, `set:slotfailed=A`; T-6).
    pub boot_slot: Option<BootSlot>,
    pub locked: bool,
    lock_request: bool,
    pub root: (ScreenId, Arg),
    pub log: Vec<Logged>,
    pub media: Media,
    /// Settings › Storage's last card work (VER-13).
    pub storage_out: StorageOutcome,
    events: Vec<Event>,
    picture: Cell<PicState>,
    /// The developer rows are shown (About × 5, or `set:developer=1`).
    pub developer: bool,
    /// The fake battery logger (PWR-5): `set:drain=on|off`, `set:drainrows=N`.
    pub drain: DrainLog,
    /// Files the fake logger has started (its next number).
    drain_files: u16,
    /// The fake accelerometer and the step history (`set:walk=on`,
    /// `set:steps=N`, `set:week=…`, `set:sensor=off`).
    pub steps: FakeSteps,
    /// Stopwatch, timer, alarms (UI-5d).
    pub tools: Tools,
    /// `set:alarmwake=1`: alarms can wake the player from off (PWR-3c).
    pub alarm_wake: bool,
    /// `set:clockvalid=0`: the RTC lost its time (U-RTC).
    pub clock_valid: bool,
    /// `set:clockrun=1`: the fake clock follows simulated time (alarms).
    pub clock_run: bool,
    clock_ms: i64,
    /// Simulated milliseconds (the shell's `Instant`).
    now_ms: u64,
    /// An alert lit the screen.
    wake: bool,
    /// The Authenticator's vault and the fake computer on the USB
    /// keyboard (OTP-2, USB-5).
    pub auth: SimAuth,
    /// USB Drive (USB-6): the export and the fake computer using it.
    pub drive: SimDrive,
    /// Firmware update (UPD-1): the real installer over a simulated NOR.
    pub update: crate::update::SimUpdate,
    /// The Games app (M14): the game in RAM, files under /.orpheus/games.
    pub games: SimGames,
    /// Games on Home (the cell before Settings): on, as on the player
    /// since GAME-2's integration; `set:games=off` takes it off.
    pub games_on_home: bool,
    /// The Books app (M15, BOOK-1): the model and its card work.
    pub books: SimBooks,
    /// Books on Home (the cell before Settings): on, as on the player since
    /// BOOK-1/2 (2026-11-27, firmware feature `books` on by default);
    /// `set:books=off` takes it off.
    pub books_on_home: bool,
    /// The Sequencer (M17, SEQ-1): the studio, the synth, its files.
    pub seq: SimSeq,
    /// The Sequencer on Home: off (not on the player yet); `set:seq=on`.
    pub seq_on_home: bool,
    /// Key clicks the sound output got (Settings › Sound › Key click, 05
    /// §3; the firmware mixes each into its output).
    pub clicks: u32,
    /// Of those, the hold confirmations (Key click = Presses and holds,
    /// A11Y-2).
    pub hold_clicks: u32,
    /// The screen timers held as under the firmware's test look (the
    /// simulator stands in for the player there: goldens, `xtask dev
    /// suite`, the fuzzers): `Some` (the default), armed by a session's
    /// `settings test-set`; `None` (`set:timers=run`): they run with the
    /// settings, as on the player in use.
    pub timer_hold: Option<services::TimerHold>,
    /// Settings › Date & time › Correction applied to the running clock.
    drift: services::ClockDrift,
    /// The RDS clock time the clock was last set from (Set from RDS).
    rds_set: Option<u64>,
    /// Music while speaking › Paused (TTS-3): the player paused while the
    /// screen reader speaks, as the firmware's UI task does.
    pub speech_pause: services::SpeechPause,
    /// The pauses and resumes it asked for.
    pub speech_pauses: u32,
}

/// What the player offers a computer on USB (the `usb-host` context of
/// the settings matrix): the personality chosen last, whether the
/// developer interface is there (Settings › USB › Developer channel) and
/// whether the card reader's card is write-protected (Read-only card).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct UsbOffer {
    pub personality: Option<UsbMode>,
    pub developer: bool,
    pub card_read_only: bool,
}

impl Default for HostServices {
    fn default() -> Self {
        Self::with_media(Media::new())
    }
}

impl HostServices {
    /// The services over another card (the browser build's).
    #[must_use]
    pub fn with_media(media: Media) -> Self {
        HostServices {
            settings: SettingsCache::new(),
            battery: BatteryInfo { percent: 72, millivolts: 3912, charge: ChargeState::NotPresent },
            sleep_left: None,
            clock: DateTime { year: 2026, month: 11, day: 24, hour: 12, minute: 41, second: 0, weekday: 1 },
            card: CardState::Ready,
            card_info: CardInfo { capacity_mib: 243_712, free_mib: 51_380, fs: FsKind::ExFat },
            playing: None,
            volume: 12,
            usb: UsbState::Detached,
            bt: FakeBt::default(),
            bt_seen: BtState::Off,
            radio: SimRadio::default(),
            radio_on: false,
            rec: SimRecorder::default(),
            tape: SimTape::default(),
            langs: vec![Lang::ENGLISH, packs::russian(), packs::japanese()],
            lang: Lang::ENGLISH,
            dual_boot: true,
            boot_slot: None,
            locked: false,
            lock_request: false,
            root: (screens::HOME, Arg(0)),
            log: Vec::new(),
            media,
            storage_out: StorageOutcome::default(),
            events: Vec::new(),
            picture: Cell::new(PicState::Nothing),
            developer: false,
            drain: DrainLog::default(),
            drain_files: 0,
            steps: FakeSteps::default(),
            tools: Tools::default(),
            alarm_wake: false,
            clock_valid: true,
            clock_run: false,
            clock_ms: 0,
            now_ms: 0,
            wake: false,
            auth: SimAuth::default(),
            drive: SimDrive::default(),
            update: crate::update::SimUpdate::default(),
            games: SimGames::default(),
            games_on_home: true,
            books: SimBooks::default(),
            books_on_home: true,
            seq: SimSeq::default(),
            seq_on_home: false,
            clicks: 0,
            hold_clicks: 0,
            timer_hold: Some(services::TimerHold::default()),
            drift: services::ClockDrift::new(),
            rds_set: None,
            speech_pause: services::SpeechPause::new(),
            speech_pauses: 0,
        }
    }
}

impl orpheus_apps::games::GamesService for HostServices {
    fn games(&self) -> &orpheus_games::Hub {
        &self.games.hub
    }

    fn games_mut(&mut self) -> &mut orpheus_games::Hub {
        &mut self.games.hub
    }

    fn games_request(&mut self, r: orpheus_apps::games::GamesRequest) {
        self.games.request(r, &mut self.media);
    }

    fn game_seed(&mut self) -> u64 {
        self.games.seed()
    }

    fn display_on(&self) -> bool {
        self.games.display_on
    }
}

impl orpheus_apps::books::BooksService for HostServices {
    fn books(&self) -> &orpheus_books::shelf::Shelf {
        &self.books.shelf.shelf
    }

    fn books_request(&mut self, r: orpheus_books::shelf::Req) {
        let r = self.books.test_scope(r);
        self.books.shelf.request(r);
    }
}

impl orpheus_apps::seq::SeqService for HostServices {
    fn seq(&self) -> &orpheus_seq::Studio {
        &self.seq.studio
    }

    fn seq_mut(&mut self) -> &mut orpheus_seq::Studio {
        &mut self.seq.studio
    }

    fn seq_request(&mut self, r: orpheus_apps::seq::SeqRequest) {
        use orpheus_apps::seq::{SeqRequest, SeqResult};
        self.seq.result = match r {
            SeqRequest::List => {
                self.seq.list(&mut self.media);
                SeqResult::Done
            }
            SeqRequest::Open(no) => self.seq.open(&mut self.media, no),
            SeqRequest::Save => self.seq.save(&mut self.media),
            SeqRequest::Delete(no) => self.seq.delete(&mut self.media, no),
            SeqRequest::ExportWav | SeqRequest::ExportMidi => {
                let step_len = orpheus_apps::seq::options(self).step_len;
                self.seq.export(&mut self.media, r == SeqRequest::ExportWav, step_len)
            }
        };
        self.events.push(Event::Service(ServiceEvent::Other { kind: services::other::SEQ, value: 0 }));
    }

    fn seq_result(&self) -> orpheus_apps::seq::SeqResult {
        self.seq.result
    }
}

impl SettingsService for HostServices {
    fn setting(&self, sid: SettingId) -> i16 {
        self.settings.get(sid)
    }

    fn set_setting(&mut self, sid: SettingId, value: i16) {
        if self.settings.set(sid, value) {
            if sid == id::LANGUAGE {
                let v = self.settings.get(id::LANGUAGE);
                self.lang = self.langs.iter().copied().find(|l| lang_code(l.code()) == v).unwrap_or_default();
            }
            if sid == id::BLUETOOTH {
                self.bt.power(value != 0);
                self.bt_events();
            }
            if sid == id::BT_RECONNECT {
                self.bt.reconnect = value != 0;
            }
            if [id::RADIO_REGION, id::FORCE_MONO, id::SEEK_SENSITIVITY].contains(&sid) {
                let c = self.radio_config();
                self.radio.config(c);
            }
            if sid == id::SLEEP_TIMER {
                self.sleep_left = match value {
                    1..=5 => Some([15, 30, 45, 60, 90][usize::try_from(value - 1).unwrap_or(0)]),
                    _ => None,
                };
            }
            self.events.push(Event::Service(ServiceEvent::SettingChanged(sid.0)));
        }
        // The firmware would now write `take_dirty()` to the store.
        let _ = self.settings.take_dirty().count();
    }

    fn factory_reset(&mut self) {
        self.settings.reset();
        self.lang = Lang::ENGLISH;
        self.log.push(Logged::FactoryReset);
    }
}

impl PowerService for HostServices {
    fn battery(&self) -> BatteryInfo {
        self.battery
    }

    fn sleep_timer_left(&self) -> Option<u16> {
        self.sleep_left
    }

    fn power(&mut self, req: PowerRequest) {
        if req == PowerRequest::LockKeys {
            self.lock_request = true;
        }
        self.log.push(Logged::Power(req));
    }

    fn developer(&self) -> bool {
        self.developer
    }

    fn show_developer(&mut self) {
        self.developer = true;
    }

    fn drain_log(&self) -> DrainLog {
        self.drain
    }

    fn set_drain_log(&mut self, on: bool, stay: bool) {
        if on && !self.drain.on {
            self.drain_files += 1;
            self.drain = DrainLog { on: true, stay, file: self.drain_files, rows: 0 };
        }
        self.drain.on = on;
        self.drain.stay = stay;
    }
}

impl ClockService for HostServices {
    fn now(&self) -> DateTime {
        self.clock
    }

    fn set_now(&mut self, t: DateTime) {
        self.clock = t;
        self.log.push(Logged::SetTime(t));
    }

    fn clock_valid(&self) -> bool {
        self.clock_valid
    }
}

impl StorageService for HostServices {
    fn card(&self) -> CardState {
        self.card
    }

    fn card_info(&self) -> Option<CardInfo> {
        (self.card == CardState::Ready).then_some(self.card_info)
    }

    fn storage(&mut self, req: StorageRequest) {
        self.log.push(Logged::Storage(req));
        // The card work runs to its end here (the firmware's card task
        // runs it after stopping playback, `fw/firmware/src/care.rs`).
        let mut o = StorageOutcome { req: Some(req), ok: true, ..StorageOutcome::default() };
        match req {
            StorageRequest::RebuildLibrary => return,
            StorageRequest::ClearCaches => o.ok = self.media.clear_caches(),
            StorageRequest::CheckCard => match self.media.check_card() {
                Some(r) => {
                    (o.dirs, o.files, o.problems, o.stopped) = (r.dirs, r.files, r.problems, r.stopped);
                }
                None => o.ok = false,
            },
            StorageRequest::Format => {
                o.ok = self.media.format_card();
                self.card = if o.ok { CardState::Ready } else { CardState::Unreadable };
                if o.ok {
                    let v = self.media.volume();
                    let mib = |b: u64| u32::try_from(b >> 20).unwrap_or(u32::MAX);
                    self.card_info.capacity_mib =
                        mib(u64::from(v.cluster_count()) * u64::from(v.cluster_size()));
                    self.card_info.free_mib = mib(orpheus_fs::host::block_on(v.free_bytes()).unwrap_or(0));
                    self.card_info.fs =
                        if v.kind() == orpheus_fs::FsKind::ExFat { FsKind::ExFat } else { FsKind::Fat32 };
                }
            }
        }
        self.storage_out = o;
        self.events.push(Event::Service(ServiceEvent::Other { kind: services::other::STORAGE, value: 0 }));
    }

    fn storage_outcome(&self) -> StorageOutcome {
        self.storage_out
    }
}

impl PlaybackService for HostServices {
    fn playing(&self) -> Option<Playing<'_>> {
        // The radio's tape: the red dot and the station (● FM).
        if self.tape.phase.is_on() {
            return Some(Playing {
                source: Source::Recording,
                title: self.radio.title(),
                artist: "",
                progress: 0,
            });
        }
        // Recording: the status bar's red dot (no playback meanwhile).
        if self.rec.phase.is_recording() {
            return Some(Playing {
                source: Source::Recording,
                title: &self.rec.name,
                artist: "",
                progress: 0,
            });
        }
        // The radio plays only while the music is stopped (05 §7.3).
        if self.radio.info().phase.is_on() {
            return Some(Playing {
                source: Source::Radio,
                title: self.radio.title(),
                artist: "",
                progress: 0,
            });
        }
        if let Some((title, artist, playing, progress)) = self.media.title_artist() {
            let source = if playing { Source::Playing } else { Source::Paused };
            return Some(Playing { source, title, artist, progress });
        }
        self.playing.map(|(title, artist, source, progress)| Playing { source, title, artist, progress })
    }

    fn volume_step(&mut self, delta: i8) -> (u8, u8) {
        let max = u8::try_from(self.settings.get(id::VOLUME_LIMIT)).unwrap_or(30);
        let v = i16::from(self.volume) + i16::from(delta);
        self.volume = u8::try_from(v.clamp(0, i16::from(max))).unwrap_or(0);
        self.radio.volume(self.volume);
        (self.volume, max)
    }
}

impl UsbService for HostServices {
    fn usb(&self) -> UsbState {
        self.usb
    }

    fn select_usb(&mut self, mode: UsbMode) {
        self.log.push(Logged::Usb(mode));
    }
}

impl UsbDriveService for HostServices {
    fn drive_dirs(&mut self) -> (Option<DirId>, Option<DirId>) {
        use orpheus_usb::msc::image::{TEST_DIR, USER_DIR};
        self.media.learn(TEST_DIR);
        let user = self.media.dir_id(USER_DIR).filter(|_| !self.drive.hide_images);
        (user, self.media.dir_id(TEST_DIR).filter(|_| !self.drive.hide_test))
    }

    fn drive_test_mode(&self) -> bool {
        // The firmware's test mode: the developer rows are shown.
        self.developer
    }

    fn drive_start(&mut self, req: DriveRequest, name: &str) {
        let test = self.drive_test_mode();
        self.drive.start(req, name, test, &mut self.media);
        if self.drive.info.phase.is_active() {
            self.media.command(PlayerCmd::Stop, 0);
            self.card = CardState::UsbOwned;
        }
        self.drive_events();
    }

    fn drive_stop(&mut self) {
        self.drive.stop(&mut self.media);
        if self.card == CardState::UsbOwned {
            self.card = CardState::Ready;
        }
        self.drive_events();
    }

    fn drive(&self) -> DriveInfo {
        self.drive.info
    }

    fn drive_name(&self) -> &str {
        &self.drive.name
    }
}

impl RadioService for HostServices {
    fn radio(&self) -> RadioInfo {
        self.radio.info()
    }

    fn radio_ps(&self) -> &str {
        self.radio.ps()
    }

    fn radio_rt(&self) -> &str {
        self.radio.rt()
    }

    fn radio_request(&mut self, r: RadioRequest) {
        // Starting the radio stops the music (05 §7.3).
        let starts = matches!(r, RadioRequest::Start | RadioRequest::Tune(_));
        if starts && self.media.state().source == Source::Playing {
            PlayerService::command(self, PlayerCmd::Stop);
        }
        if starts {
            self.playing = None;
        }
        // The radio starts where it was last (Settings, 10 kHz units).
        let r = if r == RadioRequest::Start {
            RadioRequest::Tune(u32::try_from(self.settings.get(id::RADIO_FREQ)).unwrap_or(8750) * 10)
        } else {
            r
        };
        self.radio.request(r);
        self.radio_events();
    }

    fn presets(&self) -> &Presets {
        &self.radio.presets
    }

    fn preset_op(&mut self, op: PresetOp) -> bool {
        let ok = self.radio.preset_op(op);
        self.radio_events();
        ok
    }

    fn tape(&self) -> services::TapeInfo {
        self.tape.info()
    }

    fn tape_request(&mut self, r: services::TapeRequest) {
        match r {
            services::TapeRequest::Start => {
                let info = self.radio.info();
                if info.phase != services::RadioPhase::Playing {
                    return;
                }
                let when = self.clock_valid.then_some(orpheus_rec::name::Stamp {
                    year: self.clock.year,
                    month: self.clock.month,
                    day: self.clock.day,
                    hour: self.clock.hour,
                    minute: self.clock.minute,
                    second: self.clock.second,
                });
                let fs_time = orpheus_fs::DateTime {
                    year: self.clock.year,
                    month: self.clock.month,
                    day: self.clock.day,
                    hour: self.clock.hour,
                    minute: self.clock.minute,
                    second: self.clock.second,
                    centis: 0,
                };
                self.media.volume().set_time(fs_time);
                let cfg = orpheus_tape::Config::from_settings(self);
                let ps = self.radio.ps().to_string();
                self.tape.start(cfg, &mut self.media, when, info.khz, &ps);
            }
            services::TapeRequest::Stop => self.tape.stop(),
            services::TapeRequest::Pause(on) => self.tape.pause(on),
        }
        self.tape_events();
    }

    fn tape_song(&self) -> &str {
        &self.tape.song
    }

    fn tape_note_song(&self) -> &str {
        &self.tape.note_song
    }
}

impl UpdateService for HostServices {
    fn update(&self) -> UpdateInfo {
        self.update.info()
    }
    fn update_file(&self, i: usize) -> Option<UpdateFile<'_>> {
        self.update.file(i)
    }
    fn update_changes(&self) -> &str {
        self.update.changes()
    }
    fn update_request(&mut self, r: UpdateRequest) {
        self.update.request(r);
    }
}

impl RecorderService for HostServices {
    fn recorder(&self) -> RecInfo {
        self.rec.info(&rec_settings(self))
    }

    fn rec_request(&mut self, r: RecRequest) {
        let s = rec_settings(self);
        match r {
            RecRequest::Arm => self.rec.arm(s, &mut self.media),
            RecRequest::Disarm => self.rec.disarm(),
            RecRequest::Start => {
                // No playback while recording (05 §7.5).
                if self.media.state().source == Source::Playing {
                    PlayerService::command(self, PlayerCmd::Stop);
                }
                let when = self.clock_valid.then_some(orpheus_rec::name::Stamp {
                    year: self.clock.year,
                    month: self.clock.month,
                    day: self.clock.day,
                    hour: self.clock.hour,
                    minute: self.clock.minute,
                    second: self.clock.second,
                });
                let info = self.radio.info();
                let fm = (info.phase.is_on() && info.khz > 0).then_some(info.khz);
                let fs_time = orpheus_fs::DateTime {
                    year: self.clock.year,
                    month: self.clock.month,
                    day: self.clock.day,
                    hour: self.clock.hour,
                    minute: self.clock.minute,
                    second: self.clock.second,
                    centis: 0,
                };
                self.media.volume().set_time(fs_time);
                self.rec.start(s, &mut self.media, when, fm);
            }
            RecRequest::Pause => self.rec.pause(true),
            RecRequest::Resume => self.rec.pause(false),
            RecRequest::Stop => self.rec.stop(orpheus_rec::session::StopReason::User, &mut self.media),
            RecRequest::Mark => self.rec.mark(),
            RecRequest::Gain(d) => self.rec.log.push(format!("gain {d:+}")),
        }
        self.rec_events();
    }

    fn rec_name(&self) -> &str {
        &self.rec.name
    }

    fn rec_dir(&mut self) -> Option<DirId> {
        SimRecorder::dir(&mut self.media)
    }
}

impl BluetoothService for HostServices {
    fn bt(&self) -> BtState {
        self.bt.state()
    }

    fn bt_device(&self) -> &str {
        self.bt.device_name()
    }

    fn bt_phase(&self) -> BtPhase {
        self.bt.phase()
    }

    fn bt_count(&self, list: BtList) -> usize {
        self.bt.count(list)
    }

    fn bt_entry(&self, list: BtList, i: usize) -> Option<BtDevice> {
        self.bt.entry(list, i)
    }

    fn bt_request(&mut self, r: BtRequest) {
        self.bt.request(r);
        self.bt_events();
    }
}

impl StepsService for HostServices {
    fn steps_info(&self) -> StepsInfo {
        let background = self.settings.get(id::STEP_BACKGROUND) != 0;
        StepsInfo { sensor: self.steps.sensor, counting: background, dated: self.clock_valid }
    }

    fn steps_day(&self, ago: u8) -> u32 {
        self.steps.history.steps_ago(usize::from(ago))
    }

    fn steps_reset_today(&mut self) {
        self.steps.history.reset_today();
        self.events.push(Event::Service(ServiceEvent::Other { kind: services::other::STEPS, value: 0 }));
    }
}

impl ToolsService for HostServices {
    fn tools(&self) -> &Tools {
        &self.tools
    }

    fn tools_mut(&mut self) -> &mut Tools {
        &mut self.tools
    }

    fn alarm_wakes_from_off(&self) -> bool {
        self.alarm_wake
    }
}

impl SystemService for HostServices {
    fn lang(&self) -> Lang {
        self.lang
    }

    fn language_count(&self) -> usize {
        self.langs.len()
    }

    fn language(&self, i: usize) -> Lang {
        self.langs.get(i).copied().unwrap_or_default()
    }

    fn version(&self) -> &str {
        "0.1.0-sim"
    }

    fn build_id(&self) -> &str {
        "a1b2c3d"
    }

    fn serial(&self) -> &str {
        "5F3A91C2"
    }

    fn hardware(&self) -> &str {
        orpheus_apps::services::PLAYER_HARDWARE
    }

    fn app_available(&self, app: App) -> bool {
        // As the player (M14, M15); `set:games=off` and `set:books=off`
        // take them away.
        match app {
            App::Games => self.games_on_home,
            App::Books => self.books_on_home,
            App::Sequencer => self.seq_on_home,
            _ => true,
        }
    }

    fn dual_boot(&self) -> bool {
        self.dual_boot
    }

    fn usb_audio_built(&self) -> bool {
        false
    }

    fn keys_locked(&self) -> bool {
        self.locked
    }

    fn boot_slot(&self) -> Option<BootSlot> {
        self.boot_slot
    }

    /// Fixed values but the time running (the simulator has no pager,
    /// clock governor or stack to report).
    fn diagnostics(&self) -> services::Diagnostics {
        services::Diagnostics {
            uptime_s: u32::try_from(self.now_ms / 1000).unwrap_or(u32::MAX),
            cpu_mhz: 96,
            loads: 0,
            underruns: 0,
            stack_free: 4096,
        }
    }
}

/// `A`, `B` or `dual` as a slot index.
fn slot_index(name: &str) -> Result<u8> {
    Ok(match name {
        "A" | "a" => 0,
        "B" | "b" => 1,
        "dual" => 2,
        _ => bail!("unknown slot `{name}` (A, B, dual)"),
    })
}

impl System for HostServices {
    fn status(&self) -> Status {
        services::status(self)
    }

    fn volume_step(&mut self, delta: i8) -> (u8, u8) {
        PlaybackService::volume_step(self, delta)
    }

    fn mini_player(&self) -> Option<MiniPlayer<'_>> {
        services::mini_player(self)
    }

    fn list_roll_around(&self) -> bool {
        services::list_roll_around(self)
    }

    fn key_click(&mut self) {
        // SEQ-2: no click while the Sequencer plays (unless its setting
        // says so).
        if services::key_click(self.settings.get(id::KEY_CLICK), &self.recorder())
            && orpheus_apps::seq::key_click_allowed(self)
        {
            self.clicks += 1;
        }
    }

    fn key_hold_click(&mut self) {
        if services::hold_click(self.settings.get(id::KEY_CLICK), &self.recorder())
            && orpheus_apps::seq::key_click_allowed(self)
        {
            self.clicks += 1;
            self.hold_clicks += 1;
        }
    }

    fn text_size(&self) -> orpheus_ui::font::TextSize {
        services::text_size(self)
    }

    fn animations(&self) -> bool {
        services::animations(self)
    }

    fn transport(&mut self, k: orpheus_ui::Key, p: orpheus_ui::event::KeyPhase) {
        services::locked_transport(self, k, p);
    }

    fn saver_clock(&self) -> Option<(u8, u8)> {
        services::saver_clock(self)
    }
}

/// Sample "now playing" per language.
const PLAYING: [(&str, &str); 3] =
    [("Hoppípolla", "Sigur Rós"), ("Звезда по имени Солнце", "Кино"), ("夜に駆ける", "YOASOBI")];

impl Host for HostServices {
    type Screens = AppScreen;

    fn palette(&self, _theme: Theme, _accent: Accent) -> Palette {
        services::palette(self)
    }

    fn appearance(&mut self, theme: Theme, accent: Accent) -> Vec<Event> {
        let t = match theme {
            Theme::Dark => 0,
            Theme::Light => 1,
            Theme::Amber => 2,
            Theme::ContrastDark => 3,
            Theme::ContrastLight => 4,
            Theme::Classic => 5,
        };
        let a = match accent {
            Accent::Blue => 0,
            Accent::Green => 1,
            Accent::Pink => 2,
            Accent::Red => 3,
            Accent::Grey => 4,
        };
        self.set_setting(id::THEME, t);
        self.set_setting(id::ACCENT, a);
        core::mem::take(&mut self.events)
    }

    fn set_lang(&mut self, lang: &str) -> Result<bool> {
        let code = match lang {
            "latin" | "en" => "en",
            "cyrillic" | "ru" => "ru",
            "cjk" | "ja" => "ja",
            _ => bail!("lang: latin|en, cyrillic|ru, cjk|ja"),
        };
        self.set_setting(id::LANGUAGE, lang_code(code));
        self.retitle();
        Ok(false)
    }

    fn set(&mut self, kv: &str) -> Result<Vec<Event>> {
        let Some((k, v)) = kv.split_once('=') else { bail!("set:{kv}: expected key=value") };
        let on = matches!(v, "1" | "on" | "true" | "yes");
        let mut evs = Vec::new();
        match k {
            "battery" => {
                self.battery.percent = v.parse()?;
                self.battery.millivolts = 3300 + u16::from(self.battery.percent) * 9;
                evs.push(Event::Service(ServiceEvent::Battery {
                    percent: self.battery.percent,
                    charging: self.battery.charging(),
                }));
            }
            "charge" => {
                self.battery.charge = match v {
                    "none" => ChargeState::NotPresent,
                    "charging" => ChargeState::Charging,
                    "full" => ChargeState::Full,
                    "fault" => ChargeState::Fault,
                    _ => bail!("charge: none, charging, full, fault"),
                };
                evs.push(Event::Service(ServiceEvent::Battery {
                    percent: self.battery.percent,
                    charging: self.battery.charging(),
                }));
            }
            "card" => {
                self.card = match v {
                    "absent" => CardState::Absent,
                    "ready" => CardState::Ready,
                    "unreadable" => CardState::Unreadable,
                    _ => bail!("card: absent, ready, unreadable"),
                };
                evs.push(Event::Service(if self.card == CardState::Absent {
                    ServiceEvent::CardRemoved
                } else {
                    ServiceEvent::CardInserted
                }));
            }
            "usb" => {
                self.usb = match v {
                    "off" => UsbState::Detached,
                    "charger" => UsbState::Charger,
                    "host" => UsbState::Host,
                    _ => bail!("usb: off, charger, host"),
                };
                evs.push(Event::Service(ServiceEvent::Usb { host: self.usb == UsbState::Host }));
            }
            "bt" => {
                let p = match v {
                    "off" => BtPhase::Off,
                    "starting" => BtPhase::Starting,
                    "on" => BtPhase::Ready,
                    "scanning" => BtPhase::Scanning,
                    "connecting" => BtPhase::Connecting,
                    "connected" => BtPhase::Connected,
                    "streaming" => BtPhase::Streaming,
                    "dead" => BtPhase::NotResponding,
                    _ => bail!("bt: off, starting, on, scanning, connecting, connected, streaming, dead"),
                };
                self.bt.force(p);
                self.settings.set(id::BLUETOOTH, i16::from(p != BtPhase::Off));
                self.bt_events();
            }
            "developer" => self.developer = on,
            // T-6: the slot stage 2 started (`slot=A|B|dual|none`) and the
            // ones that failed first (`slotfailed=A`, `slotfailed=A,B`).
            "slot" => {
                self.boot_slot = match v {
                    "none" => None,
                    _ => Some(BootSlot { running: slot_index(v)?, failed: 0 }),
                };
            }
            "slotfailed" => {
                let Some(b) = self.boot_slot.as_mut() else { bail!("set:slotfailed needs set:slot first") };
                b.failed = 0;
                for n in v.split(',').filter(|n| !n.is_empty()) {
                    b.failed |= 1 << slot_index(n)?;
                }
            }
            "drivehost" => self.drive.host_present = on,
            "drivewrite" => self.drive.write_blocks = v.parse()?,
            "driveimages" => self.drive.hide_images = !on,
            "drivetest" => self.drive.hide_test = !on,
            // Radio (UI-5a): `radio=off`, `radio=101900` (playing there),
            // `presets=demo|none`, `antenna=0`, `tuner=absent`.
            "radio" => {
                if v == "off" {
                    self.radio.request(RadioRequest::Stop);
                    self.radio.advance(500);
                } else {
                    self.radio.play_at(v.parse()?);
                }
                self.radio.log.clear();
                self.radio_events();
            }
            "presets" => {
                if v == "demo" {
                    self.radio.demo_presets();
                } else {
                    self.radio.presets = Presets::new();
                }
                self.radio_events();
            }
            "antenna" => {
                self.radio.antenna = on;
                self.events.push(Event::Service(ServiceEvent::Other {
                    kind: services::other::RADIO,
                    value: services::radio_event::STATE,
                }));
            }
            "tuner" => self.radio.chip.absent = v == "absent",
            // Recorder (UI-5b): the fake input, a card stall (ms from
            // now).
            "recsignal" => {
                self.rec.signal = match v {
                    "tone" => orpheus_rec::fake::Signal::Tone { hz: 440, amp: 16_000 },
                    "loud" => orpheus_rec::fake::Signal::Tone { hz: 440, amp: 32_767 },
                    "noise" => orpheus_rec::fake::Signal::Noise(9_000),
                    "silence" => orpheus_rec::fake::Signal::Silence,
                    "quiet" => orpheus_rec::fake::Signal::Tone { hz: 300, amp: 600 },
                    _ => orpheus_rec::fake::Signal::Bursts { hz: 220, amp: 14_000, on_ms: 700, off_ms: 500 },
                };
            }
            "recstall" => self.rec.stall_until = self.now_ms + v.parse::<u64>()?,
            // UI-5e: the scripted station on 101.90 MHz (RT+ and a
            // programme of songs and talk), and a card that stalls.
            "tapestation" => {
                self.tape.scripted = v == "on";
                self.tape.script(&mut self.radio.chip);
            }
            "tapestall" => self.tape.stall_until = self.now_ms + v.parse::<u64>()?,
            // Settings › Storage › Check card (VER-13): a file whose chain
            // is broken (`/Damaged.bin`, its first cluster's link freed).
            "cardbad" => self.media.damage_a_file(),
            // Firmware update (UPD-1): which files the card holds.
            "upd" => {
                self.update.mode = match v {
                    "none" => "none",
                    "one" => "one",
                    "bad" => "bad",
                    "layout" => "layout",
                    _ => "two",
                };
            }
            // A slow hardware seek (status reads it takes), for shots of it.
            "seekreads" => self.radio.chip.seek_reads = v.parse()?,
            "drain" => self.set_drain_log(on, self.drain.stay),
            "drainrows" => self.drain.rows = v.parse()?,
            "btfound" => {
                self.bt.force_found(v.parse()?);
                self.bt_events();
            }
            "playing" => {
                self.playing = on.then(|| {
                    let (t, a) = PLAYING[self.lang_index()];
                    (t, a, Source::Playing, 460)
                });
                evs.push(Event::Service(ServiceEvent::Playback(if on {
                    Source::Playing
                } else {
                    Source::Idle
                })));
            }
            "clock" => {
                let mut it = v.split(':');
                self.clock.hour = it.next().unwrap_or("12").parse()?;
                self.clock.minute = it.next().unwrap_or("41").parse()?;
                self.clock.second = it.next().unwrap_or("0").parse()?;
                self.clock_ms = 0;
                evs.push(Event::Service(ServiceEvent::Minute));
            }
            "weekday" => self.clock.weekday = v.parse::<u8>()? % 7,
            "clockvalid" => self.clock_valid = on,
            "clockrun" => self.clock_run = on,
            "alarmwake" => self.alarm_wake = on,
            // VER-13: `set:timers=run`: the backlight timeout and the lock
            // delay run with the settings, as on the player; `held` (the
            // default): as under the firmware's test look.
            // VER-13: the stations send RDS clock time (UTC seconds), or not.
            "rdsclock" => self.radio.chip.clock = if v == "off" { None } else { Some(v.parse()?) },
            "timers" => {
                self.timer_hold = match v {
                    "run" => None,
                    "held" => Some(services::TimerHold::default()),
                    _ => bail!("timers: run, held"),
                };
            }
            "walk" => self.steps.walking = on,
            "sensor" => self.steps.sensor = on,
            "steps" => {
                self.steps.set_today(v.parse()?);
                evs.push(Event::Service(ServiceEvent::Other { kind: services::other::STEPS, value: 0 }));
            }
            "week" => {
                let counts: Vec<u32> = v.split('/').map(str::parse).collect::<Result<_, _>>()?;
                let today = self.today().unwrap_or(0);
                self.steps.set_week(&counts, today);
                evs.push(Event::Service(ServiceEvent::Other { kind: services::other::STEPS, value: 0 }));
            }
            "library" => {
                self.media.set_library(match v {
                    "ready" => LibraryState::Ready,
                    "missing" => LibraryState::Missing,
                    _ => LibraryState::Building { files: 1287 },
                });
                evs.push(Event::Service(ServiceEvent::Other { kind: services::other::LIBRARY, value: 0 }));
            }
            "queue" => {
                // Start an album: takk, kino, yoasobi, podcast; midi writes
                // the MIDI demo songs to /Music/MIDI first (MIDI-1).
                let path = match v {
                    "kino" => "/Music/Кино/Звезда по имени Солнце",
                    "yoasobi" => "/Music/YOASOBI/THE BOOK",
                    "podcast" => "/Music/Podcasts",
                    "midi" => self.media.add_midi_demo(),
                    _ => "/Music/Sigur Rós/Takk…",
                };
                self.media.learn(path);
                if let Some(dir) = self.media.dir_id(path) {
                    PlayerService::command(self, PlayerCmd::PlayDir { dir, start: None, shuffle: false });
                }
            }
            "track" => {
                let n: u32 = v.parse()?;
                PlayerService::command(self, PlayerCmd::Jump(n));
            }
            "pos" => {
                let ms: u32 = v.parse()?;
                PlayerService::command(self, PlayerCmd::SeekTo(ms));
            }
            "pause" => {
                if on && self.media.state().source == Source::Playing {
                    PlayerService::command(self, PlayerCmd::PlayPause);
                }
            }
            "resume" => {
                // A resume point as after a power cycle: with Settings ›
                // Playback › Resume at start-up on (the default) the start-up
                // loaded it, paused at its place (05 §6.1); off, Music offers
                // it as "Resume".
                self.media.learn("/Music/Sigur Rós/Takk…");
                self.media.set_resume_at("/Music/Sigur Rós/Takk…/02 Hoppípolla.mp3", 83_000);
                if self.settings.get(id::RESUME_AT_START) != 0 {
                    self.media.resume_paused();
                }
            }
            "bookmark" => {
                PlayerService::command(self, PlayerCmd::Bookmark);
            }
            "locked" => {
                self.locked = on;
                self.lock_request = on;
            }
            "dual" => self.dual_boot = on,
            "vault" => self.auth.set_vault(v)?,
            "otpfile" => self.auth.set_file(v),
            "provision" => self.auth.set_provision(),
            "wrongpin" => self.auth.wrong_pins(v.parse()?),
            "volume" => self.volume = v.parse()?,
            "games" => {
                self.games_on_home = on;
                let hidden = self.settings.get(id::HOME_HIDDEN);
                let bit = 1 << (App::Games as u8);
                self.set_setting(id::HOME_HIDDEN, if on { hidden & !bit } else { hidden | bit });
            }
            "books" => {
                self.books_on_home = on;
                let hidden = self.settings.get(id::HOME_HIDDEN);
                let bit = 1 << (App::Books as u8);
                self.set_setting(id::HOME_HIDDEN, if on { hidden & !bit } else { hidden | bit });
                // Home looks again even when the mask had the bit already.
                self.events.push(Event::Service(ServiceEvent::SettingChanged(id::HOME_HIDDEN.0)));
            }
            "seq" => {
                self.seq_on_home = on;
                let hidden = self.settings.get(id::HOME_HIDDEN);
                let bit = 1 << (App::Sequencer as u8);
                self.set_setting(id::HOME_HIDDEN, if on { hidden & !bit } else { hidden | bit });
                self.events.push(Event::Service(ServiceEvent::SettingChanged(id::HOME_HIDDEN.0)));
            }
            "seqdemo" => {
                if self.seq.add_demo(&mut self.media).is_none() {
                    bail!("seqdemo: the card is full of projects");
                }
            }
            "seqsong" => {
                if self.seq.add_song(&mut self.media).is_none() {
                    bail!("seqsong: the card is full of projects");
                }
            }
            "seqcapture" => self.seq.capture = on.then(Vec::new),
            "seqfail" => self.seq.fail = on,
            "seqdry" => self.seq.dry = on,
            // Fill the current pattern's lock store (steps 40–63 of the
            // kick, past a 16-step pattern): the next lock is refused.
            "seqlocksfull" => {
                let p = &mut self.seq.studio.project;
                let cur = p.current();
                for k in 0..orpheus_seq::model::LOCKS {
                    p.set_lock(cur, 40 + k, 0, orpheus_seq::LockParam::Tone, 50);
                }
            }
            "seqnote" => {
                let p = &self.seq.studio.project;
                self.seq.noted = Some(format!("{} {} {}", p.kit_name(), p.pattern(0).len(), p.swing()));
            }
            "booksteps" => self.books.per_step = v.parse()?,
            // The open book could not be read (its golden: the message
            // wrapped, BOOK-1/2b).
            "bookfail" => {
                self.books.shelf.book.phase = orpheus_books::shelf::Phase::Failed;
                self.events.push(Event::Service(ServiceEvent::Other {
                    kind: orpheus_apps::services::other::BOOKS,
                    value: 0,
                }));
            }
            "bookscratch" => self.books.lend = on,
            // The on-device suite's books (as the player's `books test
            // on`): its fixture folder is the library.
            "bookstest" => {
                if on {
                    self.media.add_suite_books();
                }
                self.books.test = on;
            }
            _ if {
                let (t, b, so) = (
                    orpheus_apps::games::tiles_config(self),
                    orpheus_apps::games::blocks_config(self),
                    orpheus_apps::games::solitaire_config(self),
                );
                self.games.set(k, v, t, b, so)?
            } => {}
            _ => {
                // `set:0x0304=1`: any setting by key.
                let key = k.strip_prefix("0x").map(|h| u16::from_str_radix(h, 16));
                match key {
                    Some(Ok(key)) => self.set_setting(SettingId(key), v.parse()?),
                    _ => bail!("set: unknown key `{k}`"),
                }
            }
        }
        evs.append(&mut self.events);
        Ok(evs)
    }

    fn screen_by_name(name: &str) -> Option<ScreenId> {
        Some(match name {
            "Home" => screens::HOME,
            "Music" => screens::MUSIC,
            "Files" => screens::FILES,
            "NowPlaying" => screens::NOW_PLAYING,
            "Equaliser" => screens::EQUALISER,
            "Boot" => screens::BOOT,
            "Settings" => screens::SETTINGS,
            "PowerMenu" => screens::POWER_MENU,
            "QuickPanel" => screens::QUICK_PANEL,
            "Lock" => screens::LOCK,
            "Charging" => screens::CHARGING,
            "UsbConnect" => screens::USB_CONNECT,
            "Goodbye" => screens::GOODBYE,
            "HomeApps" => screens::HOME_APPS,
            "Bluetooth" => screens::BLUETOOTH,
            "BtScan" => screens::BT_SCAN,
            "BtPaired" => screens::BT_PAIRED,
            "Radio" => screens::RADIO,
            "RadioPresets" => screens::RADIO_PRESETS,
            "Steps" => screens::STEPS,
            "Recorder" => screens::RECORDER,
            "Stopwatch" => screens::STOPWATCH,
            "Authenticator" => screens::AUTHENTICATOR,
            "UsbDrive" => screens::USB_DRIVE,
            "Games" => screens::GAMES,
            "Blocks" => screens::GAME_BLOCKS,
            "Game4096" => screens::GAME_TILES,
            "Solitaire" => screens::GAME_SOLITAIRE,
            "Salvo" => screens::GAME_SALVO,
            "Bricks" => screens::GAME_BRICKS,
            "Books" => screens::BOOKS,
            "Reader" => screens::BOOK_READ,
            "BookMenu" => screens::BOOK_MENU,
            "BookContents" => screens::BOOK_TOC,
            "BookBookmarks" => screens::BOOK_MARKS,
            "BookGoTo" => screens::BOOK_GOTO,
            "Sequencer" => screens::SEQ,
            "SeqGrid" => screens::SEQ_GRID,
            "SeqTransport" => screens::SEQ_TRANSPORT,
            "SeqStep" => screens::SEQ_STEP,
            "SeqTrack" => screens::SEQ_TRACK,
            "SeqMixer" => screens::SEQ_MIXER,
            _ => return None,
        })
    }

    fn root() -> (ScreenId, Arg) {
        (screens::HOME, Arg(0))
    }

    fn after_step(&mut self, gate: &mut KeyGate) {
        // Settings › Power › Keys when locked.
        gate.when_locked = services::locked_keys(self);
        // What the firmware's power task does with the requests.
        for l in &self.log {
            if let Logged::Power(PowerRequest::LockNoticeDone) = l {
                // The lock notice is over: if the keys were locked with the
                // screen off, it goes off again.
                if gate.locked {
                    gate.screen_on = false;
                }
            }
        }
        self.log.retain(|l| *l != Logged::Power(PowerRequest::LockNoticeDone));
        if core::mem::take(&mut self.lock_request) {
            gate.locked = true;
        }
        // An alert lights the screen (the keys stay as they were).
        if core::mem::take(&mut self.wake) {
            gate.screen_on = true;
        }
        self.locked = gate.locked;
        self.games.display_on = gate.screen_on;
        // Deferred games storage (`set:gamesio=on`): one card operation
        // per step, answered as the firmware's card task would.
        if self.games.pump(&mut self.media) {
            self.events.push(Event::Service(orpheus_ui::event::ServiceEvent::Other {
                kind: orpheus_apps::services::other::GAMES,
                value: 0,
            }));
        }
        // Books: card work in steps, as the firmware's card task would.
        let face = orpheus_apps::books::Face::of(self);
        if self.books.pump(&mut self.media, &face) {
            self.events.push(Event::Service(ServiceEvent::Other {
                kind: orpheus_apps::services::other::BOOKS,
                value: 0,
            }));
        }
        // The vault locks when the screen goes off (05 §7.9).
        if !gate.screen_on {
            self.auth.screen_off();
        }
    }

    fn take_events(&mut self) -> Vec<Event> {
        let mut e = core::mem::take(&mut self.events);
        e.extend(self.media.take_events());
        e.extend(self.auth.take_events());
        e
    }

    fn typed(&self) -> &str {
        self.auth.typed()
    }

    fn timeouts(&self) -> orpheus_ui::input::Timeouts {
        match self.timer_hold {
            Some(h) => h.timeouts(self),
            None => services::screen_timeouts(self),
        }
    }

    fn rotated(&self) -> Option<bool> {
        Some(services::rotated(self))
    }

    fn key_timing(&self) -> Option<orpheus_ui::input::Timing> {
        Some(services::key_timing(self))
    }

    fn reader_config(&self) -> Option<orpheus_ui::a11y::Config> {
        Some(services::reader_config(self))
    }

    fn set_reader(&mut self, on: bool) -> Vec<Event> {
        self.set_setting(id::READER, i16::from(on));
        Vec::new()
    }

    fn music_playing(&self) -> bool {
        self.media.state().source == Source::Playing
    }

    fn speech_step(&mut self, speaking: bool, now_ms: u64) {
        let c = services::reader_config(self);
        let src = self.playing().map(|p| p.source);
        if let Some(cmd) = self.speech_pause.step(c.on && c.music == 1, speaking, src, now_ms) {
            self.speech_pauses += 1;
            self.command(cmd);
        }
    }

    fn backlight(&self, lit: bool, now_ms: u64) -> Option<u8> {
        services::backlight(self, lit, self.tools.ringing().is_some(), now_ms)
            .map(orpheus_power::backlight::Duty::get)
    }

    fn advance(&mut self, ms: u64) {
        let repeat = self.settings.get(id::REPEAT);
        self.media_options();
        self.media.advance(ms, repeat);
        self.bt.advance(ms);
        self.bt_events();
        // Music started while the radio plays: the radio stops.
        if self.media.state().source == Source::Playing && self.radio.info().phase.is_on() {
            self.radio.request(RadioRequest::Stop);
        }
        self.radio.advance(ms);
        self.radio_events();
        self.auth.advance(ms);
        // The radio's tape: the radio stopped (music, the Recorder, a
        // USB personality), the tape stops with what is finished.
        if matches!(self.tape.phase, services::TapePhase::Recording | services::TapePhase::Paused)
            && !self.radio.info().phase.is_on()
        {
            self.tape.stop();
        }
        let lib = self.media.library_now();
        self.tape.advance(ms, &mut self.media, &mut self.radio, lib);
        self.tape_events();
        self.rec.advance(ms, &mut self.media);
        self.rec_events();
        self.drive.advance(ms, &mut self.media);
        self.drive_events();
        // The Sequencer plays on whatever the screen shows (or whether it
        // is on): the firmware's synth task.
        self.seq.advance(ms);
        self.update.advance(ms);
        self.now_ms += ms;
        if self.clock_run {
            self.tick_clock(ms);
        }
        let today = self.today();
        self.steps.advance(ms, today);
        if self.steps.take_changed() {
            let v = self.steps.history.today();
            self.events.push(Event::Service(ServiceEvent::Other { kind: services::other::STEPS, value: v }));
        }
        if let Some(e) = tools::poll_service(self, self.now_ms) {
            if e == services::tools_event::ALERT {
                self.wake = true;
            }
            self.events.push(Event::Service(ServiceEvent::Other { kind: services::other::TOOLS, value: e }));
        }
    }
}

impl AuthService for HostServices {
    fn vault(&self) -> VaultState {
        self.auth.state()
    }
    fn unix_time(&self) -> Option<u64> {
        // The clock keeps local time; TOTP wants UTC (Time zone 0x0505).
        self.clock_valid
            .then(|| services::utc_of_local(services::unix_of(&self.clock), services::utc_offset_s(self)))
    }
    fn auth_entry(&mut self, i: usize) -> Option<AuthEntry> {
        self.auth.entry(i)
    }
    fn auth_code(&mut self, i: usize) -> Option<Code> {
        let t = self.unix_time();
        self.auth.code(i, t)
    }
    fn auth_request(&mut self, r: AuthRequest) {
        let t = self.unix_time();
        let cfg = orpheus_hid::TypistConfig {
            layout: orpheus_hid::Layout::from_index(
                u8::try_from(self.settings.get(id::KBD_LAYOUT)).unwrap_or(0),
            ),
            keypad_digits: self.settings.get(id::KEYPAD_DIGITS) != 0,
            ..orpheus_hid::TypistConfig::default()
        };
        let enter = self.settings.get(id::ENTER_AFTER_CODE) != 0;
        self.auth.request(r, t, self.usb, cfg, enter);
    }
    fn auth_outcome(&self) -> AuthOutcome {
        self.auth.outcome
    }
    fn provision_pending(&self) -> Option<AuthEntry> {
        self.auth.provision_pending()
    }
}

impl BrowseService for HostServices {
    fn browse(&mut self, dir: DirId, filter: BrowseFilter) -> Listing {
        self.media.browse(dir, filter)
    }
    fn listing(&self) -> Listing {
        self.media.listing()
    }
    fn entry(&self, i: u32) -> Option<Entry<'_>> {
        self.media.entry(i)
    }
    fn want(&mut self, first: u32, count: u32) {
        self.media.want(first, count);
    }
    fn position(&self, f: FileRef) -> Option<u32> {
        self.media.position(f)
    }
    fn letter(&self, i: u32) -> Option<char> {
        self.media.letter(i)
    }
    fn seek_letter(&self, from: u32, forward: bool) -> Option<(u32, char)> {
        self.media.seek_letter(from, forward)
    }
    fn dir_name(&self, dir: DirId) -> &str {
        self.media.dir_name(dir)
    }
    fn file_op(&mut self, op: FileOp) -> bool {
        match op {
            FileOp::Delete(f) => self.media.delete(f),
        }
    }
}

impl TextService for HostServices {
    fn text_open(&mut self, f: FileRef) -> Option<u32> {
        self.media.text_open(f)
    }
    fn text_window(&self) -> (u32, &[u8]) {
        self.media.text_window()
    }
    fn want_text(&mut self, offset: u32) {
        self.media.want_text(offset);
    }
    fn text_position(&self, f: FileRef) -> u32 {
        self.media.text_position(f)
    }
    fn set_text_position(&mut self, f: FileRef, offset: u32) {
        self.media.set_text_position(f, offset);
    }
}

impl PlayerService for HostServices {
    fn player(&self) -> PlayerState {
        self.media.state()
    }
    fn track(&self) -> Option<TrackInfo<'_>> {
        self.media.track()
    }
    fn queue_entry(&self, i: u32) -> Option<QueueEntry<'_>> {
        self.media.queue_entry(i)
    }
    fn want_queue(&mut self, _first: u32, _count: u32) {}
    fn lyrics_count(&self) -> u32 {
        self.media.lyrics_count()
    }
    fn lyric(&self, i: u32) -> Option<LyricLine<'_>> {
        self.media.lyric(i)
    }
    fn levels(&self) -> Levels {
        self.media.levels()
    }
    fn resume_title(&self) -> Option<&str> {
        self.media.resume_title()
    }
    fn bookmark_count(&self) -> u32 {
        self.media.bookmark_count()
    }
    fn bookmark(&self, i: u32) -> Option<Bookmark<'_>> {
        self.media.bookmark(i)
    }
    fn library(&self) -> LibraryState {
        self.media.library
    }
    fn command(&mut self, c: PlayerCmd) {
        let repeat = self.settings.get(id::REPEAT);
        self.media_options();
        // As the firmware (`Fw::command`): a queue made from a folder or
        // a library list is shuffled when Settings › Playback › Shuffle
        // is on (VER-13 found the simulator ignoring it).
        let on = self.settings.get(id::SHUFFLE) != 0;
        let c = match c {
            PlayerCmd::PlayDir { dir, start, shuffle } => {
                PlayerCmd::PlayDir { dir, start, shuffle: shuffle || on }
            }
            PlayerCmd::PlayLib { list, start, shuffle } => {
                PlayerCmd::PlayLib { list, start, shuffle: shuffle || on }
            }
            c => c,
        };
        self.media.command(c, repeat);
    }
}

impl LibraryService for HostServices {
    fn lib_open(&mut self, list: LibList) -> LibListing {
        self.media.lib_open(list)
    }
    fn lib_listing(&self) -> LibListing {
        self.media.lib_listing()
    }
    fn lib_row(&self, i: u32) -> Option<LibRow<'_>> {
        self.media.lib_row(i)
    }
    fn lib_want(&mut self, _first: u32, _count: u32) {}
    fn lib_position(&self, id: u32) -> Option<u32> {
        self.media.lib_position(id)
    }
    fn lib_letter(&self, i: u32) -> Option<char> {
        self.media.lib_letter(i)
    }
    fn lib_seek_letter(&self, from: u32, forward: bool) -> Option<(u32, char)> {
        self.media.lib_seek_letter(from, forward)
    }
    fn lib_now(&self) -> Option<LibNow> {
        self.media.lib_now()
    }
}

impl PictureService for HostServices {
    fn show_picture(&self, g: &mut Gfx<'_>, r: Rect, req: PicReq) -> PicState {
        let st = self.media.show_picture(g, r, req);
        self.picture.set(st);
        st
    }
    fn picture_state(&self) -> PicState {
        self.picture.get()
    }
    fn pictures_dir(&mut self) -> DirId {
        orpheus_apps::browse::PICTURE_DIRS
            .iter()
            .find_map(|p| self.media.find_root_dir(p))
            .unwrap_or(DirId::ROOT)
    }
}

impl HostServices {
    /// The settings the fake player follows as the firmware does (VER-13):
    /// Gapless, Auto-bookmark long files, Fade on pause.
    fn media_options(&mut self) {
        let on = |id| self.settings.get(id) != 0;
        let (gapless, auto, fade) = (on(id::GAPLESS), on(id::AUTO_BOOKMARK), on(id::FADE_ON_PAUSE));
        self.media.set_options(gapless, auto, fade);
    }

    /// The fake module's events as service events (and the status bar's
    /// state when it changed).
    fn bt_events(&mut self) {
        for v in self.bt.take_events() {
            self.events
                .push(Event::Service(ServiceEvent::Other { kind: services::other::BLUETOOTH, value: v }));
        }
        let st = self.bt.state();
        if st != self.bt_seen {
            self.bt_seen = st;
            self.events.push(Event::Service(ServiceEvent::Bluetooth(st)));
        }
    }

    /// The radio's events as service events, and the status bar's source
    /// when the radio started or stopped.
    fn drive_events(&mut self) {
        if self.drive.take_changed() {
            self.events.push(Event::Service(ServiceEvent::Other {
                kind: services::other::USB_DRIVE,
                value: services::drive_event::STATE,
            }));
        }
    }

    fn tape_events(&mut self) {
        for v in std::mem::take(&mut self.tape.events) {
            self.events.push(Event::Service(ServiceEvent::Other { kind: services::other::RADIO, value: v }));
        }
    }

    fn rec_events(&mut self) {
        for v in std::mem::take(&mut self.rec.events) {
            self.events
                .push(Event::Service(ServiceEvent::Other { kind: services::other::RECORDER, value: v }));
        }
    }

    fn radio_events(&mut self) {
        for v in self.radio.take_events() {
            self.events.push(Event::Service(ServiceEvent::Other { kind: services::other::RADIO, value: v }));
        }
        let info = self.radio.info();
        // The last frequency is kept (the firmware saves it once it has
        // been stable for a while).
        if info.phase == services::RadioPhase::Playing {
            let k = i16::try_from(info.khz / 10).unwrap_or(8750);
            if self.settings.get(id::RADIO_FREQ) != k {
                self.settings.set(id::RADIO_FREQ, k);
                let _ = self.settings.take_dirty().count();
            }
        }
        // Settings › Date & time › Set from RDS: a station's clock time.
        if let Some(utc) = self.radio.radio.rds().clock()
            && self.rds_set != Some(utc)
            && let Some(t) = services::rds_clock(self, utc)
        {
            self.rds_set = Some(utc);
            self.clock = t;
            self.clock_ms = 0;
            self.clock_valid = true;
            self.events.push(Event::Service(ServiceEvent::Minute));
        }
        let on = info.phase.is_on();
        if on != self.radio_on {
            self.radio_on = on;
            self.events.push(Event::Service(ServiceEvent::Playback(if on {
                Source::Radio
            } else {
                Source::Idle
            })));
        }
    }

    fn radio_config(&self) -> orpheus_fm::radio::Config {
        orpheus_fm::radio::Config {
            region: Region::from_index(self.settings.get(id::RADIO_REGION)),
            mono: self.settings.get(id::FORCE_MONO) != 0,
            sensitivity: u8::try_from(self.settings.get(id::SEEK_SENSITIVITY)).unwrap_or(1),
            ..orpheus_fm::radio::Config::DEFAULT
        }
    }

    /// Today's day number while the fake clock is valid.
    fn today(&self) -> Option<u32> {
        self.clock_valid.then(|| orpheus_steps::day_number(self.clock.year, self.clock.month, self.clock.day))
    }

    /// The fake clock follows simulated time (`set:clockrun=1`); days do
    /// not change month (enough for the alarm tests).
    /// What a connected computer is offered (see [`UsbOffer`]).
    #[must_use]
    pub fn usb_offer(&self) -> UsbOffer {
        let personality = self.log.iter().rev().find_map(|l| match l {
            Logged::Usb(m) => Some(*m),
            _ => None,
        });
        UsbOffer {
            personality,
            developer: self.usb == UsbState::Host && services::developer_channel(self, false),
            card_read_only: personality == Some(UsbMode::FileTransfer) && services::usb_card_read_only(self),
        }
    }

    fn tick_clock(&mut self, ms: u64) {
        // Settings › Date & time › Correction: whole seconds as they add up.
        let fix = self.drift.step(ms, self.settings.get(id::CLOCK_CORRECTION));
        self.clock_ms += i64::from(fix) * 1000 + i64::try_from(ms).unwrap_or(0);
        while self.clock_ms >= 1000 {
            self.clock_ms -= 1000;
            let c = &mut self.clock;
            c.second += 1;
            if c.second == 60 {
                c.second = 0;
                c.minute += 1;
                self.events.push(Event::Service(ServiceEvent::Minute));
            }
            if c.minute == 60 {
                c.minute = 0;
                c.hour += 1;
            }
            if c.hour == 24 {
                c.hour = 0;
                c.day += 1;
                c.weekday = (c.weekday + 1) % 7;
            }
        }
    }

    fn lang_index(&self) -> usize {
        match self.lang.code() {
            "ru" => 1,
            "ja" => 2,
            _ => 0,
        }
    }

    fn retitle(&mut self) {
        let (t, a) = PLAYING[self.lang_index()];
        if let Some(p) = self.playing.as_mut() {
            (p.0, p.1) = (t, a);
        }
    }
}
