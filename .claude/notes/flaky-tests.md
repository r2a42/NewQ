# Flaky tests

A test that failed in CI and passed when run again, or failed only on one system for a reason that
isn't in the code under test. Each is a bug with a name: it is fixed at the cause, never by raising
a timeout or retrying. A second entry for the same test means it is rewritten onto a test-owned
clock (`Engine::tick_shared`, `net/sim.rs`, `World` in `net/play_tests.rs`). The policy is in
CLAUDE.md, Conventions.

Add a row when it happens: the date, the system, the test's full path, and the cause once known.
The nightly `flaky-hunt.yml` (the suite three times on each system) is meant to find them first.

Seeded from the CI records of 11 to 22 November 2026 (`.claude/notes/flow-recommendations.md`,
appendix). "Open" means only that the records name no fix: some may have been fixed since, so
look (`git log -S <test name>`) before starting on one.

| Date | System | Test | Cause | State |
|---|---|---|---|---|
| 10 Dec (#108) | macOS | `engine::net::sound_tests::the_timeline_group_after_a_film_starts_together_with_and_without_its_sound` | The second group began 1.510 s after the first on both computers alike (+0.0 ms apart), where the film's probed length is about 1.4 s (wanted within 20 ms). Passed on re-run, and on #107 with the same FFmpeg 9.1. The test ticks by the wall clock (`t0.elapsed()`), so a stall on the runner is the likely way in | Being looked at |
| 7 Dec (#102) | macOS | `audition::tests::with_no_picture_wanted_a_film_plays_its_sound_alone` | After turning pictures back on the test ticked once and wanted a new copy of the show at once, but copies are made at most every 0.25 s (`Audition::tick`); a quick first part left the cap unspent | Fixed: the test ticks until the copy has the film again (a condition, 30 s guard), failing at once on any other kind |
| 6 Dec | Linux (cloud, under load) | `engine::cards::tests::a_video_on_its_way_shows_a_card_keeps_its_time_and_takes_the_file_up_where_it_is` | The second time (frame 3.50 for time 4.25). The take-up aimed its decoders `TAKE_UP_LEAD` (0.25 s) ahead and swapped them in at their first frame; a decoder slower to start than that came in behind the cue and then ran fast (`VideoPlayer::update` passes over the frames already due, as fast as FFmpeg decodes and the 4-frame queue lets it) until in step: never in step at all on a computer that decodes no faster than real time. The test looked at the first frame | Fixed at the cause: `apply_seek` keeps the card while a taken-up picture passes over the frames the cue has gone by and swaps it in only in step (`Keeping::behind` 0), or after `TAKE_UP_PATIENCE` (4 s) all the same. The test is on a test-owned clock (`tick_shared`), makes the slow start itself (the clock moves 1.5 s with the decoders held aside) and wants the picture in step at the tick the card makes way and at every tick for a second after |
| 5 Dec | Linux (cloud, agents' builds alongside) | `ui::leave::tests::save_in_the_question_never_writes_over_a_newer_newqs_file` | Cause unknown; failed once in an agent's local run, passed 3 of 3 alone | Open |
| 3 Dec (#94) | macOS | `engine::net::sound_tests::a_sound_that_starts_late_on_one_computer_catches_up_and_the_pictures_never_differ` | The primary's card plays all along, and its loop woke 28 ms after `fire_at`, so its sound began 28 ms behind its card (allowed, up to `SOUND_SLACK`); the test wanted it within 20 ms | Fixed: the test measures when its loop really fired and allows that, up to `SOUND_SLACK` |
| 3 Dec (#90) | Ubuntu | `crumbs::tests::a_busy_thread_has_processor_time_and_a_minute_has_sixty_seconds` | 60 ms of busy wall time was charged only 14.7 ms of processor time on the loaded runner (the test wanted 15): it waited for a time, not for the condition | Fixed: it works until the thread is charged 15 ms (limit 20 s) |
| 28 Nov (#88) | macOS | `engine::net::sound_tests::what_follows_a_cue_seen_100_ms_past_its_end_starts_from_its_beginning` | The sound was 21 ms *behind* the card ("skipped -21 ms"): real FFmpeg handed its first sound over late on the slow runner. The engine allows a voice `SOUND_SLACK` (40 ms) behind before it catches up; the test asserted 20 ms both ways though it guards only against skipping ahead | Fixed: ahead < 20 ms as before, behind within `SOUND_SLACK` |
| 27 Nov (#86) | Windows | `engine::cards::tests::a_video_on_its_way_shows_a_card_keeps_its_time_and_takes_the_file_up_where_it_is` | The first frame after the video took over from its card was 1.4 s behind the cue's time (frame 3.73 for time 5.16; the test allows 0.6). Passed on one re-run. Not caused by #86 (nothing it covers was changed). Cause unknown: likely the take-up seek is aimed at the time when it starts and the slow runner's decoder start is longer than `TAKE_UP_LEAD`; worth checking whether a real follower also shows a late picture after a take-up | Fixed 6 Dec (the row above) |
| 22-23 Nov (#83, #84, two hunts) | Ubuntu 26.04 | The whole test program: SIGSEGV, five times (tests seen: `render3d::tests::images_and_meshes_are_kept_by_key_and_let_go`, `render::capture_loop`, `stage_render::tests::every_view_drawn_is_counted`) | Inside the Vulkan loader (libvulkan 1.4.341), in a call that looks up a device (`vkSetDebugUtilsObjectNameEXT`, `vkGetDeviceProcAddr` while making one) at the moment another test's new instance had the loader unload (`dlclose`) one of the seven Mesa drivers for hardware that isn't there. Found by `scripts/crash_backtrace.sh` (every thread's stack). The tests make many instances at once; the app makes one, and another only to look for a card while drawing in software | Fixed for CI and `check.sh full`: `VK_DRIVER_FILES` names lavapipe alone, so nothing is unloaded. Also `gpu::with_env` leaves wgpu's `DEBUG` off (one fewer loader call). The first fix, `DEBUG` alone, still crashed once in three rounds. Watch the nightly hunt |
| 22 Nov (0.27.0) | Windows | `ui::keys::tests::the_readme_keyboard_table_is_this_table` | Windows checks README out with CRLF line ends and the table didn't match | Fixed in 9c143e9: reads the table whatever its line ends |
| 22 Nov (0.27.0) | macOS | `net::store::tests::when_room_is_short_replace_frees_the_old_file_before_fetching` | Two wordings are legitimate (the plan's or the fetch's); the test waited 180 s for one while the other was already on screen | Fixed in cea6cd9: accepts either by name |
| 21 Nov (#81) | Windows | `media::video::tests::hardware_decoding_asks_ffmpeg_and_still_decodes_what_it_cannot` | Cause unknown; passed when re-run with no change (a race) | Open |
| 19 Nov | macOS | `net::node::lock_tests::an_unattended_start_waits_for_the_node_folder_as_long_as_it_takes` | Cause unknown | Open |
| 17 Nov | macOS | `engine::net::sound_tests::a_sound_that_starts_late_on_one_computer_catches_up_and_the_pictures_never_differ` | Cause unknown | Open |
| 16 Nov | Windows | `testmode::timeline::tests::the_short_timeline_test_plays_to_its_end_with_go_pressed_at_its_pause` | Cause unknown | Open |
| 15 Nov | Windows | `stats::tests::the_log_writes_a_header_once_and_rows_as_they_fall_due` | Cause unknown | Open |
| 15 Nov | Windows | `ui::timeline::tests::space::an_output_window_with_the_keys_follows_the_same_rules` | Cause unknown | Open |
| 15 Nov | Windows | `testmode::session::tests::the_memory_watch_counts_the_processes_it_started` | Cause unknown | Open |
| 15 Nov | macOS | `engine::timeline::tests::a_clip_at_opacity_0_starts_when_a_fade_cue_raises_it_and_never_without_one` | Cause unknown | Open |
| 15 Nov | Windows | `testmode::full::tests::a_full_check_stopped_part_way_gives_everything_back_and_still_makes_the_zip` | Cause unknown; **second entry** (see 14 Nov): rewrite it onto a test-owned clock | Open |
| 14 Nov | Windows | `testmode::full::tests::a_full_check_stopped_part_way_gives_everything_back_and_still_makes_the_zip` | Cause unknown; passed when re-run with no change (a race) | Open |
| 14 Nov | Windows | `media::tests::many_files_are_probed_a_few_at_a_time_and_the_urgent_one_first` | Cause unknown | Open |

Every one was a single test out of 850-1,880, on Windows or macOS, never on Ubuntu. The table
undercounts: five of those 60 runs were re-run after failing and only two of those were looked at.
