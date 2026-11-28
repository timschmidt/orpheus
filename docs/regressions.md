# Fixed bugs and their regression tests

Owner's policy (2026-11-25, 07 §3.1): every fixed bug has a host test
`regress_<bug>` that fails without the fix, or an on-device check where only
the player shows it. `cargo test regress_` runs the host set; fuzz and soak
inputs replay from `tests/regress/` on every `cargo test`. Sources: STATUS,
CHANGELOG, commit log up to `acc73592`; backfilled 2026-11-25.

Status: **covered** (a test existed; renamed `regress_…` or given a
`Regression:` line), **new** (written in the backfill), **device** (only
the player shows it; the check is named), **infra** (a test-tool fix, no
test needed). **R**: checked by reverting the fix locally (the test failed,
then passed with it).

## Product bugs

| Bug | Date | Fix | Test or check | Status |
|---|---|---|---|---|
| USB-W1: SETUP read not drop-safe, EP0 deaf until a restart | 11-24 | `c7b46d7c` | `orpheus-usb/tests/ep0_model.rs::regress_usb_w1_setup_read_is_drop_safe`; `dev usb-cancel` | covered (the model's `Before` flavour is the unfixed driver) |
| USB-W1: an overtaken transfer's status landed on the next one (PEEK stall) | 11-24 | `c7b46d7c` | `ep0_model.rs::regress_usb_w1_overtaken_transfer_is_given_up` | covered (`Before`) |
| USB-W1: a bus reset did not re-arm EP0 | 11-24 | `c7b46d7c` | `ep0_model.rs::regress_usb_w1_bus_reset_re_arms_ep0` | covered |
| USB-W1: nothing recovered a deaf controller | 11-24 | `c7b46d7c` | `orpheus_usb::liveness::regress_usb_w1_liveness_recovers_the_incident` | covered |
| USB-W1: bulk OUT pending at a reset waited for ever; VBUS loss did not re-initialise | 11-24 | `c7b46d7c` | `dev usb-cancel --rounds 3`, user check 28 (re-plug) | device (HAL driver state) |
| Stale test request survived warm reboots (soak quit to USB recovery) | 11-25 | `4d5af5d7` | `orpheus_proto::mailbox::regress_stale_test_request` | covered |
| Music › Shuffle all reset the player (watchdog) on a large library | 11-25 | `b7949dc9` | `orpheus-library/tests/library.rs::regress_shuffle_all_sample_in_bounded_steps` | covered |
| Fault reboot cleared the boot counter (no slot fallback on a crash) | 11-24 | `699e2cf4` | `orpheus_proto::mailbox::regress_fault_reboot_keeps_the_boot_counter` (decision moved to `mailbox::fault_reboot`) | new, R |
| Radio RAM overwritten by the step counter's (SRAM3 overlap) | 11-24 | `ebc145a5` | `orpheus_proto::mem::regress_sram3_blocks_chained_not_overlapping`; firmware `const` asserts per block (`xtask build`) | new (block sizes are firmware types: the build asserts them) |
| Tuner id read 0000 (no fallback to 00h at 0x11) | 11-24 | `ebc145a5` | `orpheus_fm::chip::regress_fm_identify_falls_back_to_register_00_at_0x11` | covered |
| `fm on` with music playing left the radio off | 11-24 | `ebc145a5` | `fm on` during `playdir` (STATUS lead check) | device (firmware task glue) |
| Recorder captured silence (mic front end on the wrong side) | 11-24 | `596ee066` | `atj2157_pac::adc::regress_mic_front_end_is_the_left_side` (values moved to `adc::mic_mix_for_mic`/`ctl_for_mic`) | new, R |
| Analogue output near-silent: PA volume 0 at power-up | 11-24 | `94e9e62e` | `dev cmd "fm status"`: `pa_ctl` bits 14:12 = 7; user check 9 | device (VERBATIM register sequence in the HAL) |
| Bluetooth volume keys without effect on a non-scaling sink | 11-24 | `84085395` | `orpheus_bt::proto::regress_bt_volume_keys_act_at_the_dac` (policy moved to `proto::dac_level`, `SINK_VOLUME_SENT`) | new, R |
| Bluetooth stream silent: 0x26 never sent | 11-24 | `ba89d1ce` | `orpheus_bt::transmitter::connect_sends_player_volume` | covered |
| Bluetooth addresses shown byte-reversed | 11-24 | `ba89d1ce` | `orpheus_bt::proto::events` | covered |
| F-BT-1: sink volume above 127 set the player to maximum | 11-24 | `5c6dd83e` | `tests/regress/bt_tx/`, `tests/regress/bt_frame/`; `proto::volume_scaling` | covered (corpus) |
| F-SET-1: settings programmed over bytes after the log end | 11-24 | `5c6dd83e` | `orpheus_settings::regress_settings_garbage_after_the_log_end`; `tests/regress/settings_mount/program-over-garbage-after-log-end` | covered |
| F-USB-1: READ DVD STRUCTURE head over the allocation length | 11-24 | `5c6dd83e` | `tests/regress/usb_scsi/` | covered (corpus) |
| F-IDX-1: letter jump past the listing on a damaged index | 11-24 | `5c6dd83e` | `tests/regress/index_open/` | covered (corpus) |
| F-LIB-1, F-LIB-2: library offset overflow, `file_len` below the header | 11-24 | `5c6dd83e` | `tests/regress/library_open/` | covered (corpus) |
| F-PLY-1, F-PLY-2: old shuffle order on an empty queue; repeat one on an empty queue | 11-24 | `5c6dd83e` | `tests/regress/player_resume/` | covered (corpus) |
| F-UI-2: content or menu redrawn over the volume overlay | 11-24 | `5c6dd83e` | `tests/regress/ui_keys/content-…`, `menu-redrawn-over-volume-overlay` | covered (corpus) |
| F-UI-3: remaining time a second off | 11-24 | `5c6dd83e` | `tests/regress/ui_keys/remaining-time-off-by-one` | covered (corpus) |
| Screen under an open menu redrawn with a moved marquee | 11-24 | `9d9cdfa6` | `tests/regress/ui_keys/menu-underlay-marquee-moved` (corpus input `58133401…`, kept) | covered (corpus) |
| Stopwatch: the Prev release paged the alarm list | 11-24 | `9d9cdfa6` | `sim/tests/tools.rs::alarm_list_edits` | covered |
| Rolling round hid a settings group's title | 11-24 | `9d9cdfa6` | `orpheus_ui::widgets::list::rolling_to_the_top_shows_the_header_above` | covered |
| Store-key collision: radio frequency on the step goal's 0x0D20 | 11-24 | `97e60988` | `orpheus_apps::settings::table_is_consistent`; `id_tests::regress_service_kinds_screen_ids_setting_ids_unique` | covered + new |
| Service-kind collision AUTH = RECORDER = 6 (and M7 screen ids) | 11-24 | `b9c2f00e` | `orpheus_apps::id_tests::regress_service_kinds_screen_ids_setting_ids_unique` (reads the sources: every `other::`, `data::`, screen id, `settings::id`) | new, R |
| Recorder and USB Drive missing from Home (`app_available`) | 11-24 | `43903ea8` | `orpheus_apps::tests::regress_every_app_is_on_the_players_home` (list moved to `App::on_player`); suite `home` | new, R |
| About shortened "Hardware" (long hardware string) | 11-24 | `437c2d1c` | `orpheus_apps::tests::regress_about_hardware_row_fits` (string shared: `services::PLAYER_HARDWARE`) | new, R |
| Card info always "No card" | 11-24 | `437c2d1c` | suite `system`, shot `card` | device (card-task publishing) |
| UI task stack too deep (2,352 B free) | 11-24 | `6efb4131` | suite `stack free` line; soak/fuzz-ui stack oracle (`[hil] stack_free_min_bytes`) | device (static frame sizes) |
| `playdir` during playback ignored | 11-24 | `1872ded9` | `orpheus_proto::devchan::regress_playdir_during_playback_stops_the_track` (`devchan::stops_track_first`) | new, R |
| Bit rate shown as 0 kbit/s | 11-24 | `1872ded9` | `orpheus_apps::services::bitrate_shown` | covered |
| Browsing Files while playing: 8–14 underruns per track | 11-24 | `1872ded9` | soak `browse-while-playing` (`ub: serve` oracle) | device (timing) |
| Card not remounted after `usb msc ro` / `usb dev` | 11-24 | `1872ded9` | soak card hand-over; `usb msc ro` then `usb dev`, `status` | device |
| `playdir` rebooted the player (paging near thrash after a layout shift) | 11-24 | `9f4898fd` | soak `music` (pager loads/s oracle) | device (layout, `hot.toml`) |
| Battery logger never wrote while idle | 11-24 | `9f4898fd` | `orpheus_power::drain::log_header_name_and_rows` | covered |
| `clock 288` stuck at Max under Normal | 11-24 | `f34851c6` | `orpheus_power::governor::regress_max_found_under_normal_leaves_at_once` | covered |
| Opus: "stream needs a larger ring" (pages above the ring) | 11-24 | `cceac998` | `orpheus-ogg` `tests::assembled::regress_ogg_pages_larger_than_the_ring` | covered |
| Opus: "decoder too slow" (paging) | 11-24 | `730427ff` | `playdir` Opus, `status` `dec:` loads | device (performance) |
| `ub:` underrun causes did not add up | 11-24 | `ec43e388` | `orpheus_audio::ledger::every_underrun_is_charged_once_to_its_cause` | covered |
| Gapless joins underran (lookups, preparation, hand-over) | 11-24 | `879d9674`, `ec43e388` | `playdir` join statistics in `status` | device (timing) |
| NOR write executed garbage: NOR code paged | 11-24 | `8e4a6243` | `xtask check-resident` (NOR module a root); shuffle toggles while playing | device + static |
| NOR write crash: `program_page` inlined into paged code | 11-24 | `d1fb600d` | Show hidden toggles; `#[inline(never)]` (check-resident cannot see inlined copies) | device |
| PCM ring deadlock after an underrun (unsigned compare) | 11-24 | `5798fba7` | soak underrun oracle | device (RT path) |
| DSP chain hang at 48 MHz | 11-24 | `dea83c42` | `dsp on` during playback; soak `dsp` actions | device (performance) |
| DAC ran during a seek (7 underruns per seek) | 11-24 | `5dc9abc9` | soak seeks (underruns outside seek windows) | device |
| Served requests counted towards the too-slow abort | 11-24 | `bb6d618b` | browse while playing (no abort) | device |
| Main stack overflow (`Fw` 6 KB by value); `Fw::want` re-requested rows of short folders | 11-24 | `f9e52dbc` | stack oracle; suite `files` | device |
| First NOR boot hung: start-up code paged before the pager | 11-23 | `8494e775` | `xtask check-resident` (start-up a root) | device + static |
| Card hand-back stalled (mode channel and command queue full) | 11-23 | `a76401da` | soak card hand-over | device |
| Garbled marquee in screenshots (frame read while redrawing) | 11-24 | `cf426e32` | suite shots | device |
| Shuffle-all walk starved the UI (1 ms per 16 entries) | 11-24 | `7caf4cf5` | superseded by the library sample (`regress_shuffle_all_…`) | covered |
| Soak navigation to Now Playing opened Shuffle all (roll-around wrap) | 11-25 | `b7949dc9` + this backfill | `xtask` `dev::soak::tests::regress_soak_now_playing_does_not_open_shuffle_all` (simulator rig) | new, R (see below) |
| Underruns inside a half not counted (soak: headroom −13 frames, `underruns=0`) | 11-25 | this commit | `orpheus-audio/tests/regress_pcm_headroom.rs::regress_overrun_inside_half_uncounted`; `tests/regress/soak/mixed-ring-seed1-7.soak` | new |
| Headroom read one half low when the half interrupt fell between its two reads | 11-25 | this commit | `regress_pcm_headroom.rs::regress_headroom_irq_between_reads` | new, R |
| Soak finding hid that a low-water covers the time since the previous sample (an earlier action) | 11-25 | this commit | `xtask` `dev::soak::tests::regress_ring_finding_names_the_span_it_covers` | new |
| AU-PERF: playback's per-block lines evicted each other (77-line `play-block`; hot lines 32 KiB apart share a line of the direct-mapped cache): ~3,000 line loads/s with Pictures open | 11-25 | AU-PERF | `xtask` `pagelink::tests::regress_clusters_that_run_together_share_no_cache_line` (the `fits_with` check `pagelink` runs on every build); `dev prof --faults … --only "browse pictures"` | new (device numbers: lead) |
| AU-PERF: chores of 25–55 ms forced in after 300 ms of waiting at any headroom (soak seed 1, `browse pictures` with a 256-track shuffled MP3 queue: `pcm: head -93 … ub=serve:25ms`, `-265 … 28ms`, `-649 … 55ms`) | 11-25 | AU-PERF (chore budgets) | `orpheus-audio` `chore::tests::regress_forced_chore_never_exceeds_headroom` (host model; `old_rule_underruns_under_the_soak_load` shows the old rule fails it); `dev soak --replay tests/regress/soak/mixed-underrun-seed1-6.soak` | new (device run: lead) |
| AU-PERF: the software I2C's "100 kHz" ran at ≈ 30 kHz (`spin_us` spins ≈ 3× as long), the step counter's samples ≈ 8 % of the CPU | 11-25 | AU-PERF | `steps status` `bus_us_avg` ≈ 1,000 µs with nothing playing (was ≈ 3,000); U-I2C-1 | device (HAL timing) |
| AU-PERF: a request kind learnt its need from a variant that reads no card (`want` while a folder plays, `drain`/`sensor` once the file is chosen): its card-reading variant (`want` in a library list) was then admitted at a budget of a few ms | 11-25 | AU-PERF (`ub=` labels) | `orpheus-audio` `chore::tests::regress_a_piece_without_card_work_does_not_lower_the_need` (host model; the old measurement runs the ring dry on every seed) | new, R |
| AU-PERF: the underrun ledger named only the cause (`ub=serve:55ms`), kept an operation run while the DAC was stopped as the candidate, and a large chore overrun could be hidden by the one-line-a-second limit (soak seed 1, `browse pictures` → `radio-keys`) | 11-25 | AU-PERF (`ub=` labels) | `orpheus-audio` `ledger::tests::regress_the_candidate_keeps_its_detail`; device: the `pcm:` line's `ub=<path>` (lead) | new |
| Soak: underruns read in `radio-keys` over the 28 s since the last sample in `browse pictures` (a read spanned two actions; the radio's entry, which stops the music, had no read before it) | 11-25 | AU-PERF (`ub=` labels) | `xtask` `dev::soak::tests::regress_underruns_are_read_in_the_action_they_happen_in` | new, R |
| PG-1 (resident room): the 17,794 B UI font was one rodata section larger than a 16 KiB rodata group, so pagelink kept it resident behind a warning (17.8 KB of the 80 KiB resident image; 45 B left) | 11-26 | PG-1 (this commit) | `orpheus_ui::font::tests::regress_ui_font_resident_as_one_oversized_section` (every face in pieces ≤ 16 KiB, every glyph as the whole file's); `xtask` `pagelink::tests::regress_oversized_ui_font_was_resident` (an oversized section stops the link) | new |
| TTS-3: the speech lexicon (32,766 B) was one rodata static larger than a 16 KiB rodata group: the speech build stopped in pagelink | 11-27 | TTS-3 (this commit) | `orpheus_tts::lexicon::tests::regress_lexicon_larger_than_a_rodata_group` (three pieces ≤ 16 KiB cut at block starts, every entry and lookup as from the whole file) | new |
| PG-2: the speech voice with the screen reader (133 pages) and Books (139) did not fit the 128-page code window (both: 148 pages, 1,206,358 B), so neither went into the image | 11-27 | PG-2 (this commit) | `xtask` `pagelink::tests::regress_speech_and_books_did_not_fit_the_code_window` (the speech+books build's paged sections, `tests/regress/pagelink/speech-books-2026-11-27.txt`: without cold code the window overflows; with it both windows keep room) | new |
| PG-2b: firmware update from a PG-2 image wrote at 2.5 KB/s and the watchdog reset the player in the read-back (SHA-256's round loop cold, straddling the physical line of its constants); the card path starved the UI into the watchdog | 11-27 | PG-2b | `xtask` `rules::tests::regress_update_data_path_ran_from_the_rodata_window`, `pagelink::tests::cold_code_that_conflicts_with_its_constants_comes_back_first`; `dev update` timing (≈ 40 s) | new, R (device check pending: the fixed image must first be staged) |
| PG-2b: MIDI underran more after PG-2 — the synth's per-piece constants on the wavetable's rodata lines (1,170 rodata faults/s, 2,297 line loads/s in "Etude") | 11-27 | PG-2b | `pagelink::tests::regress_synth_piece_constants_on_the_wavetable_lines`; `playdir …/midi` underruns, `dev stats` loads/s | new, R (device check pending) |
| PG-2b: idle Home ≈ 200 line loads/s (≈ 120 before): `Fw::setting` and `SettingsCache::get` on one physical code line (the 2026-11-25 bug again, by layout) | 11-27 | PG-2b | `rules::tests::regress_setting_reads_evicted_each_other`; the suite's idle-Home check | new, R (device check pending) |
| PG-2b: `status` said `idle … clk=288/288` long after MIDI stopped (the synth's last step, not the clock); `dev stats` printed `clock level ?` at 288 MHz | 11-27 | PG-2b | `orpheus_synth::load::tests::regress_idle_status_claimed_the_synth_clock`, `xtask` `dev::stats_tests::regress_stats_clock_level_max_unnamed` | new |
| VER-3 F-GAME-1: a Bricks save with a right CRC and a large broken-brick counter or paddle/ball position overflowed in `Bricks::check` (run by `decode`): a panic in the simulator and browser build, a wrapped sum in the firmware that could load an unreachable state | 11-27 | VER-3 | `orpheus-games/tests/adversarial.rs::regress_bricks_save_check_overflow`; inputs `tests/regress/games_save/bricks-{broken,paddle}-overflow` (replayed by `regress_inputs_replay`) | new, R |
| VER-3 F-SET-3: `Setting::step` overflowed `i16` at the ends of a range reaching the `i16` limits (the packed accessibility and screen-reader words): a panic in host builds, a wrap to the other end in the firmware | 11-27 | VER-3 | `orpheus-apps/tests/adversarial.rs::regress_setting_step_overflow`; input `tests/regress/apps_settings/step-at-i16-limits` | new, R |
| VER-3 F-SET-4: `format_value` of a Speech rate (`Unit::Quarters`, screen reader builds) multiplied `|v| * 25` in `u16`: a value beyond ±2,621 panicked (host builds) or showed a wrapped speed | 11-27 | VER-3 | `orpheus-apps/tests/adversarial.rs::regress_speech_rate_format_overflow`; input `tests/regress/apps_settings/format-quarters-out-of-range` | new, R |
| DOC-2: Authenticator › Time check showed the clock's local time labelled "UTC" (12:41 "UTC" at Time zone +01:00 when UTC was 11:41) | 11-27 | VER-13 | `sim/tests/auth.rs::regress_auth_time_check_shows_utc`; golden `auth_time_check_tz_dark_latin` | new, R |
| DOC-2: Settings › Recording › Source offered Line-in, which the YM03 does not have | 11-27 | VER-13 | `orpheus-apps` `settings::tests::regress_rec_source_line_in_retired` | new |
| DOC-2: Settings › Bluetooth › Output was offered (Settings, quick panel) but nothing read it | 11-27 | VER-13 | `sim/tests/settings_matrix.rs::effects::regress_output_setting_offered_without_effect` | new, R |
| DOC-2: System › Diagnostics opened "Not available yet" | 11-27 | VER-13 | `sim/tests/storage.rs::regress_diagnostics_was_not_available` | new |
| BOOK-1/2: the default image with speech and Books did not link after PG-2b ("paged rodata and cold code need 33 groups of 16 KiB, the window holds 32"): the padding before a cold section moved clear of its constants was never reused (32 KB), and the code window's reserve page stayed empty while the rodata window overflowed | 11-27 | BOOK-1/2 | `xtask` `pagelink::tests::regress_cold_padding_was_never_filled`, `regress_reserve_page_kept_while_the_rodata_window_overflowed`; `cargo xtask build` | new |
| BOOK-1/2b: the suite's `books` journey failed: its books carried reading progress from earlier runs ("17 %", "24 %" for "New"), and the suite's library (`Scope::Test`) replaced the owner's `library.bin` (the owner's next visit searched again and lost every book's progress) | 11-27 | BOOK-1/2b | `orpheus-books/tests/shelf.rs::regress_suite_books_left_their_reading_state` (the suite's books in RAM only, their own library file `/.orpheus/test/suite/books/.library`); the suite's `books` journey | new, R |
| BOOK-1/2b: Books hidden on the owner's Home: the Home-apps mask (0x030B, apps *shown*) was saved as 0x0FFF when Home had twelve apps; Books (bit 12) came later | 11-27 | BOOK-1/2b | `sim/tests/apps.rs::regress_home_hid_apps_added_after_the_mask_was_saved` (now 0x030E, the apps *hidden*; 0x030B retired); `settings_matrix::s030e` | new, R |
| BOOK-1/2b: opening a book while MP3 played cost ≈ 2 underruns: the open was one step of five path walks (49–77 ms, once 256 ms); a conversion's start made both cache files in one step (46 ms) | 11-27 | BOOK-1/2b | `orpheus-books/tests/shelf.rs::regress_book_open_was_one_long_step` (25 → 7 sectors in a step; a conversion's start 59 → ≤ 40); on the player: four opens with a 48 kHz MP3, 0 underruns | new, R |
| BOOK-1/2b: a book never opened while music played ("The book could not be read.", `book=closed`/`opening`, `steps` frozen): (1) the library's row request, its rows already loaded, ended the card work with the open still pending; (2) a close still pending marked the book being opened Closed; (3) a chore whose need (34 ms) exceeded the budget at the best headroom never starved into running: 48 kHz MP3 at Base leaves 2,283 frames after every block, 21 short of roomy | 11-27 | BOOK-1/2b | `orpheus-books/tests/shelf.rs::regress_open_after_loaded_rows_never_ran`; `orpheus_books::shelf::tests::regress_close_then_open_marked_the_book_closed`; `orpheus_audio::chore::tests::regress_a_chore_starved_for_ever_below_a_roomy_dac`; on the player (`status` `due=`, `books status`) | new, R |
| BOOK-1/2b: the reader's failure message was cut off ("The book could not b…") | 11-27 | BOOK-1/2b | goldens `books_failed_{dark,light}` (`set:bookfail=on`) | new |
| BOOK-1/2b: an upload never closed (`fcreate` served after the host gave up) took every later test command without an answer until `fclose` | 11-27 | BOOK-1/2b | `orpheus_proto::devchan::tests::regress_abandoned_upload_took_every_command`; on the player: `fcreate` then `ls` (`upload aborted 0`, the listing), `fcreate` alone (`upload timed out 0` after 10 s), a `dev put` cut by a USB reset (the next `ls` answered) | new |
| BOOK-1/2b: idle Home ≈ 193 line loads/s (138 before Books): the UI and USB tasks' loop code evicted each other by layout | 11-27 | BOOK-1/2b | `hot.toml` cluster `idle-home` (`pagelink`'s cluster checks); the suite's idle-Home note and `dev stats` 10 s apart (≈ 135/s on the player; 127/s on the merged image, its cluster made again) | device |
| BOOK-1/2b: a Books chore admitted for a read ran a write (or any other kind) after it in the same piece | 11-27 | BOOK-1/2b | firmware glue (`books::chore` stops at a kind change); `chore:` lines on the player name the kind | device |
| PERF-SD: the card's 50 MHz high-speed mode failed at the first command after the switch (`card bench 16 hs`: "bench failed create state=3256 cmd=88"): the port's delay chains `0x8F` (WDELAY 15) | 11-27 | PERF-SD r2 | `orpheus_sdcard::tests::regress_high_speed_failed_with_the_port_delay_chains` (`HS_DELAYS` `0x74`); on the player `card timing`, `dev msc-bench` | new |
| PERF-SD: card reader writes with the card at 48 MHz failed (I/O errors on the host, each write's SD DMA hung 500 ms) whenever the core was at Max (the governor climbed there: the spinning transport is never idle) | 11-27 | PERF-SD r2 | `orpheus_power::governor::tests::regress_card_reader_writes_failed_at_max_with_the_card_at_48_mhz` (`CARD_HS_CAP`); `dev msc-bench --check` with the governor on | new |
| PERF-SD r2 (found before merge): playback's paging rose (soak `music` seed 1: 2,035 → 3,303 line loads/s, CPU idle 59 → 38 %, the governor at Max): round 2's constants pushed settings constants the UI's Now Playing reads with `settings::LISTS` out of their group onto the same physical rodata lines | 11-28 | PERF-SD r2 | `hot.toml` `idle-home` sections (the constants packed with LISTS); soak `music` (1,952 loads/s, idle 60 %) | device (layout) |
| PERF-SD: the default image (speech, Books) did not link with round 2 ("paged rodata and cold code need 33 groups of 16 KiB (21 + 12)", 5.6 KB of cold code over) while the constants' groups had 20 KB free | 11-27 | PERF-SD r2 | `xtask` `pagelink::tests::regress_window_full_with_room_in_the_constants_groups`; `cargo xtask build` | new |
| Books layout: a line of wide characters followed by a space came out wider than the page (70 px on 67; fuzz `books_convert`, found in PERF-SD round 2's gate): the space did not clear "the last character was wide", and a wide character right after a space set a break chance after the space, with its width, over the space's own | 11-28 | this commit | `orpheus-books` `layout::tests::regress_wide_characters_then_a_space_overflowed_the_line`; input `tests/regress/books_convert/line-wider-than-page` (fuzz replay) | covered |
| Books layout: a run of spaces (a damaged cache stream; NUL bytes read as spaces) made a line 347 px on a 66 px page (fuzz `books_layout`, the gate on 11-28): spaces added width with no break, and a paragraph's last line counted its trailing spaces | 11-28 | this commit | `orpheus-books` `layout::tests::regress_wide_characters_then_a_space_overflowed_the_line` (space-run part); input `tests/regress/books_layout/line-wider-than-page-2` (fuzz replay) | covered |
| Books layout: the same trailing spaces carried into a line's width at the end of the text (`finish`; 399 px on 66) and at the byte-limit cut (`MAX_LINE_BYTES`; 1,060 px on 158): fuzz `books_layout` in the gate and a 5-min run, 11-28 | 11-28 | this commit (`Liner::natural`) | inputs `tests/regress/books_layout/line-wider-than-page-3`, `-4` (fuzz replay); `books_layout` fuzzed 5 min clean (906,326 runs) | covered |
| Fuzz `usb_scsi` ran out of memory (2,223 MB) on a CBW asking for a 3.5 GB IN phase: the transport pads an IN phase cut on a packet boundary with zeros up to the asked length (BOT §6.7, since PERF-SD round 1), and the harness's fake host kept every packet; the corpus replay also took 64 s. The transport is right (a real host resets the bus long before); the fake host now resets after 64 MiB, as a real one would | 11-28 | this commit | input `tests/regress/usb_scsi/cbw-asks-3.5-gb-in` (fuzz replay, 1.5 s); `usb_scsi` fuzzed 5 min clean | covered (harness) |
| TTS-3b: the screen reader's speech choppy on the player (owner: "paging too much"): the render in no `hot.toml` cluster, a chunk of 256 samples a step with a card-task wake-up after each, ≈ 6,400 line loads/s while speaking alone | 11-28 | TTS-3b | `xtask` `hot::tests::regress_speech_render_in_no_cluster`; `xtask stack --check` (`speech-render` budget); on the player `ui speech` `late=` 0 an utterance alone, `dev stats` loads/s | new |
| TTS-3b: the UI loop ran every 100 ms while the reader spoke with Music while speaking › Lowered (8 loops/s, each a screen's description) | 11-28 | TTS-3b | `orpheus-apps` `services::speech_pause::regress_reader_ticked_ten_times_a_second_while_speaking` | new |
| TTS-3b: `tools::alarm`'s setting reads on the physical line of `settings-get` (≈ 50 line loads a UI loop) | 11-28 | TTS-3b | `xtask` `rules::tests::regress_alarm_reads_evicted_the_setting_lookup` | new |
| TTS-3b: an utterance's first render converted ≈ 10 words (the renderer's whole queue); over music that step took up to 0.5 s and the speech ring ran dry | 11-28 | TTS-3b | `orpheus-tts` `speak::tests::regress_first_render_converted_ten_words` (the same samples) | new |
| TTS-3b: a 96 kHz FLAC given up at Base 48 MHz ("decoder too slow for this player"): no clock floor for sources the chain decimates | 11-28 | TTS-3b | `orpheus-power` `governor::tests::regress_hires_flac_given_up_at_base` | new |
| AQ-0: clicks in playback — the main executor counted the RT executor's (the audio task's) time inside its WFE as idle, the governor never raised the clock, a FLAC underran ten times a second at Base while `dev stats` said 74 % idle | 11-28 | AQ-0 | `orpheus-power` `governor::tests::regress_rt_executor_counted_as_idle`; on the player `status` `underruns=0` for the demo card's FLACs | new |
| AQ-0: FLAC underran ≈ 30 times in its first seconds at Base before the governor's once-a-second steps raised the clock | 11-28 | AQ-0 | `orpheus-power` `governor::tests::regress_flac_underran_at_base_before_the_governor_rose` | new |
| TTS-3b: the default image did not link again ("need 33 groups of 16 KiB (20 + 13)") for one 1,112 B cold section while four constants' groups had 1.9–3.9 KB free (only the emptiest was shared) | 11-28 | TTS-3b | `xtask` `pagelink::tests::regress_cold_code_needed_a_group_with_room_in_several` | new |
| AQ-0b: ticks ≈ 10 a second in a tone and in music, none in silence, `underruns=0` — the DAC FIFO's DMA width (32-bit) did not match the channel's 16-bit writes; the FIFO overflowed, ≈ 43 frames a second dropped | 11-28 | AQ-0b | `atj2157-pac` `dac::tests::regress_dac_fifo_dma_width_did_not_match_the_channel`; on the player journey `dac_pace` (`dac rate` 44,090–44,109 Hz; 44,142 before) | new, R |
| AQ-0b: speech alone "too choppy to discern words" with `late=0` — the card task silenced the rest of the PCM half the DMA was playing (≈ 58 % of the speech) | 11-28 | AQ-0b | `orpheus-audio` `pcm::tests::regress_speech_alone_cleared_the_half_being_played`; on the player journey `speech_tap` (`tapok=1`: played = written, CRC) | new, R |
| FM-2: radio text cut at an old end mark — a station that does not flip A/B replaced a text with an end mark by a longer one without (padded to 64): the old mark stayed, the new text showed cut at the old length | 11-28 | FM-2 | `orpheus-fm` `rds::tests::regress_rt_end_mark_kept_after_text_grew` | new, R |
| FM-2: radio text kept the 2A text's characters 32–63 after a 2B text with the same A/B flag | 11-28 | FM-2 | `orpheus-fm` `rds::tests::regress_rt_version_change_kept_the_old_tail` | new, R |
| PG-3: MIDI under Home's title marquee 3,710 line loads/s instead of 3,280 (rodata faults 1,395/s, was 663) — `FontId::font`'s switch table and the `Font`s it points to first fit into two groups at the same offset (one physical line), loaded in turn for every glyph (found on PG-3's own opt-level change, before it merged) | 11-28 | PG-3 | `xtask` `pagelink::tests::regress_font_and_its_pointer_table_on_one_line_of_two_groups`; on the player `/MIDI` from Home: 3,131–3,384 loads/s | new, R |
| PG-3: the card reader's write 37 → 71 line loads/MiB, read 68 → 83 (−5 to −8 % MB/s) — the card write's busy waits (`pace`, `wait_us_gently`, out of line at opt-level "z") at the end of `games-io` on `serve_one`'s physical lines 17–19; the data phases' future drops on the USB task's lines (found on PG-3's own change, before it merged) | 11-28 | PG-3 | `hot.toml` order (games-io, usb-msc); on the player `dev msc-bench --check` (28 / 32 / 21 loads per MiB, 14.0 / 7.8 / 14.2 MB/s) | device |
| UI-5e on the player: `tape start` ended at once with `why=card-error` and an empty `tape.ring` — the ring step's future (6,408 B: it awaited the card-full abort, which held the extraction by value), `shut`'s (6,352 B) and the extraction step's (10,464 B) did not fit the 4 KiB arena slot, checked only at run time | 11-28 | UI-5e | `orpheus-tape/tests/futures.rs::regress_tape_step_futures_fit_the_arena_slot` (host sizes); the firmware's `in_slot` asserts each future's fit in a `const` block (`xtask build` fails); a 20-minute tape on the player | new, R |
| UI-5e: the fake tuner sent a RadioText of 4n characters without the segment holding its end mark ("The Pines - Dreamers", 20 characters, never ended: the scripted station named no song) | 11-28 | UI-5e | `orpheus-fm` `radio::tests::regress_fake_rt_of_4n_characters_sends_its_end_mark` | new, R |

## Test-infrastructure fixes (no `regress_` test needed)

| Fix | Date | Commit |
|---|---|---|
| `orpheus-img` fixture race (threads shared `gen-<pid>`) | 11-24 | `2edb690c` |
| LSan: `orpheus-apps` strings test leaked its packs; simulator `Media` cache (S-1) | 11-24 | `b200489f`, `5c6dd83e` |
| exfatprogs 1.2 lacks `mkfs -q/-P`, `dump.exfat -s/-d`: cross-checks from 1.4 | 11-24 | `0a84019f`, `afa1c410`, `931a9b5e` |
| ImageMagick 6 `convert` as well as 7 `magick` | 11-24 | `70c87542` |
| Browser test clean-up retries (Chromium still writing its profile) | 11-24 | `70ea66a7` |
| A2DP capture through a null sink (`pw-record` recorded the wrong stream) | 11-24 | `84085395` |
| `usbimage-test`: device nodes retried while udev applies permissions | 11-24 | `d6342f09` |
| Suite: marquee re-reads, full-layout precondition, masks, 30 s fixtures, variants | 11-24 | `6efb4131` |
| Soak simulator rig parsed `settings test-set` ids as hexadecimal (every set refused) | 11-25 | this backfill |
| Soak: list roll-around "off" had no effect under the test look | 11-25 | this backfill |

The last two were found writing the soak test: the test look reads every
look setting, roll-around included, as its default, so `clamp_lists` could
not stop the wrap on the player either; the session now navigates to Now
Playing with the look off. The test fails with either part reverted.

## Still open (not fixed)

F-SET-2 (`remove` on a full store), F-UI-1 (overlay corners), F-UI-4 (Now
Playing redraw), RTC stopped after some resets, AU-0b ticking, the first
FLAC gapless join (3–4 underruns), album-art dropouts, "Start original
firmware" offered in the full layout (`dual_boot()`), no language packs on
the player.
BOOK-1/2b (2026-11-27): a book opens slowly while music plays (6–9 s on
the player with a 48 kHz MP3: its steps, 4–37 ms each, wait for headroom
through the chore rule's starvation path), and a gapless MP3 join's
preparation underran once (`ub=prep:23ms`).
