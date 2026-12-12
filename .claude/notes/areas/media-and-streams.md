# Media and streams

Covers `src/media/`, `src/ndi.rs`, `src/pdf.rs`, `src/pptx.rs`, `src/slides_export.rs`, `src/stream.rs`, `src/mediamtx.rs`, `src/streamlink.rs`, `src/relink.rs`, `src/recovery.rs`.

Moved word for word from the Layout section of `CLAUDE.md` (commit 2589061). Read this before
working in these files, and keep it true when the code changes. A heading that says "Part of"
is a piece of a longer entry that covered several areas.

See also: `previews-and-ui.md` has `audio::LoadMeter` and `audio::cause`; `remote.md` has `src/text.rs`.

- `src/media/`: `ffmpeg.rs` (find and probe), `video.rs`, `audio.rs` (devices,
  routing, mixer), `playback.rs` (looping passes). `VideoPlayer::update` returns a `Keeping`
  (frames shown and passed over, looks that found decoding behind, the worst lag; pure `keeping`,
  tested), which the engine adds up (`Engine::keeping`) for Test Mode's ceiling part (`testmode.md`).

- Starting video and audio: FFmpeg is spawned by the reader thread (`video.rs::start`, `spawn_hap`,
  `audio.rs`), not the main loop: a process start took 3 to 4 s now and then on a Mac. A start that
  fails shows as `error()` and no frames. `Engine::update_preload` also preloads the children of
  the group that an auto-follow leads to (`MAX_PRELOAD_CHILDREN`), so a group of layers starts warm.

- `src/ndi.rs`: NDI in and out. The runtime (NDI's own library, not shipped) is
  loaded with `libloading` only inside a helper that is NewQ's own program run as
  `newq --ndi-list|--ndi-receive|--ndi-send` (see `main.rs`), so its faults can't
  take the show down; pictures cross over stdin/stdout. An NDI source is a camera
  cue's device (`ndi:` + the source's name), and `StreamKind::Ndi` is the output.
  The structures follow NDI's SDK 6 headers (not vendored: their licence);
  tests build a fake runtime in C with `cc` (skipped without one) and the pure
  converters are tested, but no real NDI has been tried.
- `src/media/hap.rs`: Hap frames (section header, Snappy, chunked); FFmpeg only
  demuxes (`-c copy`, `video.rs::spawn_hap`) and the texture data goes to
  `LayerTexture::new_bc/upload_bc` (BC1/BC3, Hap Q's YCoCg is shader mode 2). Needs
  `TEXTURE_COMPRESSION_BC` (`video::plays_as_hap`; `Gpu::new` sets the flag); a
  speed is in the frames' times. `media/convert.rs` makes Hap copies; `bench.rs` is
  `newq --bench-video` (headless; `Gpu::headless`). Tests compare our decode to
  FFmpeg's own for every format.

- `src/pdf.rs`: draws a PDF's pages as 1920-pixel PNGs with `hayro` (pure Rust, no unsafe, MIT/Apache; the
  PDF's own fonts, Foxit substitutes for the standard 14; no encrypted PDFs). A page that panics is an error
  naming it, not an abort. Compared against poppler on a LibreOffice-made deck: the same pictures.
- `src/pptx.rs` and `src/slides_export.rs`: slides from a presentation. `pptx.rs` reads the slide
  order, hidden slides and first transition (advance and fade) from the XML (pure, tested);
  `slides_export.rs` makes pictures: a PDF through `pdf.rs` (no program needed), PowerPoint (PowerShell
  COM), PowerPoint/Keynote (AppleScript), LibreOffice (makes a PDF that `pdf.rs` draws), or
  `NEWQ_SLIDE_EXPORTER`; `match_timings` pairs pictures with slides.
  `ui.rs` (`start_deck_dialog`, `start_deck_import`, `poll_deck`) runs it on a thread with Cancel and
  `Action::ImportSlides` -> `Show::add_slides_timed`. Not tried against a real office program.
  A deck with no advance times imports with `SlideShow::advance = Advance::OnGo`: the group fires only
  its first slide (`GroupState::deck`), `Engine::deck_step` fires the next or previous child (a fresh
  instance, which crossfades over the older ones: `apply_entry` only fades out layers started before it),
  and `Engine::go` steps it before it fires anything else; past the last slide the deck lets go
  (`DeckStep::AtEnd`). `ui::remote_button` is the one handler for the presenter remote's buttons and for the
  show-mode arrow keys (`keyboard`, and `app.rs::handle_output_key` for the output windows, which
  maps the winit key to egui's and calls `ui::output_key`; hotkeys in both through `ui::hotkey_cue`).

## Part of the `src/remote.rs` entry (a run of other files' notes): streams, MediaMTX, links

  `src/stream.rs`: sending a display's picture out through an FFmpeg process
  (argument building, `Sink`); `render.rs::CaptureThread` draws the picture off
  screen at the stream's rate and feeds it. A test streams to a file through
  real FFmpeg; the Linux virtual camera itself can't be tested here.
  `StreamKind::Server` (RTSP/RTMP/SRT to MediaMTX and the like) takes its H.264 encoder from
  `stream::encoder` (libx264, then VideoToolbox, NVENC, QSV, AMF: listed *and* proven by a short
  test encode, once per run), and `missing_for` checks the muxer and protocol (the Mac bundle has
  no libsrt, so no SRT). The Mac FFmpeg is built with network on and the `mpegts,rtsp,rtp,flv`
  muxers for this; `package_release.sh::verify_ffmpeg` checks them. Tests publish to FFmpeg's own
  RTSP/RTMP listeners. A hardware encoder must be checked for its keyframe spacing, not just that it
  encodes: AMF's `lowlatency` usage sent one keyframe ever (`ffprobe -show_entries packet=flags`).
  A stream's FFmpeg must never be waited on without a limit: `Sink::finish` kills it after
  `finish_patience(kind)` (3 s; a Custom output gets 60 s for closing a file), `CaptureThread::stop`
  ends it through a `Killer` when the thread is stuck writing to it (a hung server fills the pipe),
  and on Windows it is in a kill-on-close job (`mediamtx::tie_to_us`); on Linux and a Mac the
  watcher in `reaper.rs` ends it after a crash. The stress tests (`mediamtx/stress.rs`, `gpu.rs::stress_stop_…`) are
  `#[ignore]`d; run them with `NEWQ_MEDIAMTX_DIR` and `NEWQ_FFMPEG_DIR` set and `--ignored --nocapture`.
  sysinfo only fills `Process::cmd()` when asked (`ProcessRefreshKind::with_cmd`); without it a
  "no FFmpeg left" check passes for the wrong reason.
  `src/mediamtx.rs`: NewQ runs MediaMTX itself (`StreamKind::Server::host_here`): `locate` (next to the
  executable, `NEWQ_MEDIAMTX_DIR`, `third_party/mediamtx`, PATH), `Hosting::config` writes its YAML (listen
  address of the chosen adapter, per-protocol ports; publishing only from loopback and the adapter, read for all,
  `overridePublisher: no`), `Hosting::conflict` finds two ways in on one port, `Hosted` is the child process
  (killed on drop; Linux `PR_SET_PDEATHSIG`, a Windows job object, so a crash leaves none; its last lines say why it
  stopped; output appended to `<log folder>/mediamtx/mediamtx.log`). Each run has a folder named for its pid with
  `mediamtx.yml` and `server.pid`; `stop_leftovers` kills a server whose NewQ is gone (or is us) and only if the pid
  is still the MediaMTX exe. `Runner` is the worker thread (start/stop/retry every 10 s; status in `Status`).
  `plan`/`align` make every display that runs its own server agree on one adapter and port set (first wins).
  `app.rs::update_hosting` works out the plan each frame, settles a change for 1 s, refuses a missing adapter and a
  computer without `Prefs::allow_hosting`, and sets `UiState::hosting`. Real-server tests need
  `NEWQ_MEDIAMTX_DIR` (they pick their own ports; WebRTC's and RTSP-over-UDP's are settings for that).
  `src/streamlink.rs`: network adapters (`if-addrs`), the player/protocol links, the QR modules (`qrcode`),
  and `probe_server` (TCP connects; SRT is UDP so unchecked). The UI is `ui.rs::server_share_panel`.
  An adapter can't make FFmpeg bind its outgoing socket (RTSP/RTMP/SRT have no such option), so it picks the
  listen address, the publish address for a local server, and the address in the links. Tests: the real
  server and a real publish/play-back run when `NEWQ_MEDIAMTX_DIR` (or PATH) has `mediamtx`, else skip.

## Part of the `src/remote.rs` entry (a run of other files' notes): relinking media

  `src/relink.rs`: finding moved media and copying it into one folder. The venue model
  (`venue_model`: a file, never a sample) is one of the show's files: `missing_files` (cues' and the
  model; for `check_media`, the searches), `apply_venue`, `Action::RelinkVenue`/`DialogFor::LocateVenue`,
  `linked_words`; the files it reads beside it (`VenueSide`, `load::venue_files` listed again by
  `refresh_missing`'s thread only when the model changes, `UiState::venue_side`) are listed
  (`venue_missing_among`, `UiState::missing_count` for the badges) but can't be relinked;
  `collect_with_models` copies them to their places under the model's copy, never renamed.
  0.29: the model screens' files the same way (`screen_model_paths`: each once, not the venue's
  file, which a venue object's screen names; `ScreenSides` per model, `UiState::screen_sides`,
  listed by the same thread; `screen_models` (files and the screens' names, for the media window's
  `screen_model_rows`), `screen_files`, `screen_missing_among`, `apply_screens`,
  `Action::RelinkScreenModel`/`DialogFor::LocateScreenModel`); `apply_venue` moves the screens made
  of the venue's objects with it; `relink` (cues, venue, screens: `Linked`, `words`) is what the
  folder search, *Use all suggestions* and the copy call. Tests: `relink.rs`
  (`model_screens_files_are_listed_found_and_relinked_with_the_venue`,
  `copying_the_media_together_takes_the_model_screens_files_along`), `ui.rs`
  (`a_missing_model_screens_file_is_in_the_media_window_and_found_again`).
  0.30: the displays' MPCDI files (`OutputConfig::mpcdi`, `Show::mpcdi_paths`/`_mut`, each once)
  are the show's files as a cue's are: `missing_files`, `mpcdi_missing_among` (and
  `UiState::missing_count`, `refresh_missing`), `mpcdi_files` (one Media manager row per file with
  the displays' names, `ui::mpcdi_file_row`: *Use suggestion*, *Locate…* ->
  `DialogFor::LocateMpcdi`/`Action::RelinkMpcdi`), `apply_mpcdi`, `Linked::displays` (words "2
  displays' MPCDI files"), and `Action::CollectMedia` copies them as plain files. `Show::load`/
  `save` make them absolute/relative. Test: `relink.rs`
  `displays_mpcdi_files_are_listed_once_found_relinked_and_collected`.
  Text cues' font files are a cue's `media.file` (`linked_media`), so they are all of the above as
  any file is. **Templates' files** (a text template keeps its font, `props::strip_own`):
  `template_files` (those no cue uses: a shared file is counted once, as the cue's)/
  `templates_missing_among` (watched by `refresh_missing`, counted in
  `missing_count`, a line in the Media manager, in its `wanted`), `missing_files` (folder
  search), `apply_found` moves them (only cues are counted; `relink` counts them in
  `Linked::templates`, said "1 cue template"), `collect_files` is what
  `Action::CollectMedia` copies (cues', templates', MPCDI), `Show::load`/`save` make them
  absolute/relative. Not in `missing()` (its rows are cues) nor the manifest. Tests: `relink.rs`
  `a_text_templates_font_file_is_…`, `ui.rs` `a_templates_missing_font_is_in_the_media_window_…`.

## Part of the `src/remote.rs` entry (a run of other files' notes): autosave copies, cameras, waveforms

  `src/recovery.rs`: autosave copies. `src/media/camera.rs`: camera cues'
  device lists and ffmpeg input: `CaptureFormat` (asked for as `-pixel_format`, `-vcodec` or `-input_format`
  per system), the device's modes (`list_modes`, run on a thread by `Engine::query_camera_modes`; parsers for
  dshow, v4l2, avfoundation and decklink output, tested on sample text only) and Blackmagic `decklink:` devices
  (listed only when the FFmpeg in use has the `decklink` input: NewQ's bundled one can't, the SDK terms stop us
  shipping one; `CameraCue::mode_code` is the `-format_code`). Automatic names the format the device offers (`resolve_format`), never waiting: `modes_known` answers from its cache and asks on a thread, the answer used from the next preload (it is in the camera's `PrepSig`). None of it has met a real capture card. A display's Send out can also go to a Blackmagic device (`StreamKind::DeckLink`: `-pix_fmt uyvy422 [-s WxH] [-r N000/1001] -f decklink <device>`, devices from `camera::list_decklink_outputs`; same FFmpeg-build limit, also untried on hardware). A display's Send out can record to a file (`StreamKind::Record`: `record_path`, `crop_filter`, `hevc_args`; H.265 encoder found by `hevc_encoder`; closing the file gets the Custom-sized `finish_patience`, and `App::exiting` stops every stream so a quit closes it; the file is made first by `reserve_record_file`, so names never collide; inputs are stamped with `-use_wallclock_as_timestamps` and the output is `-fps_mode cfr`). Its sound is a tap on an audio device (`AudioOut::tap`: `TapSlot` is try-locked in the audio callback, never blocking it; each tap has an id so a recording ending cannot clear its replacement, and a device that comes back at the same rate keeps it) that `stream::AudioPump` hands to FFmpeg over a local TCP socket as f32le (FFmpeg connects), encoded to AAC; silence fills a quiet device so FFmpeg never waits. `src/media/waveform.rs`: peaks for the
  inspector's waveform.
  The `NewQ test pattern` device stands in for a camera in tests.

- LTC in: `src/media/ltc_in.rs` (`LtcIn`): the input callback copies one channel into an `rtrb` ring
  (no allocation or lock on the audio thread; a full ring drops), a thread decodes it
  (`ltc::Decoder`) and sends `Command::Ltc` on the remote's channel with a wake, each frame with its
  age by the samples read since it ended and those still in the ring (the device's own latency is
  not known, so not counted). Opened by
  `app.rs::sync_ltc` from `Prefs::ltc_device`/`ltc_channel` (this computer's, *Settings ▸ This computer ▸ LTC input*,
  `settings::LTC_INPUT`) only while the show follows LTC and not on a show network's
  follower; one that fails is tried again every few seconds. LTC out: `audio.rs`'s `Generate`
  trait and `spawn_generated_voice` (a voice that makes its samples on the audio thread into a
  queue made beforehand, at least a second of the device's sound so no buffer outruns it; one
  channel routed to one device channel). Tested with the ring fed by
  hand and the fake device; no real input or interface tried.
## Live and generated pictures (gaps plan): a camera's sound, deinterlacing

  `src/media/live_sound.rs`: *Play its sound* (`CameraCue::sound`, `sound_input`, `sound_channel`,
  all unwritten at default). `SoundFrom::of(device)`: NDI, `decklink:` and the test pattern send
  their sound from the process that sends the picture (FFmpeg's second output
  `sound_output_args` = `-map N:a:0 … -f f32le tcp://127.0.0.1:port`, the test pattern's tone a
  second lavfi input `extra_input`; the NDI helper's `sound=port@rate` argument, `ndi.rs`
  `sound_out`/`audio_to_stereo`, NDIlib_audio_frame_v3, FLTp only, resampled linearly by
  `Resampler`); `listen` + `spawn_reader` (accept waits, with no time limit, until the sender comes or the voice is
  gone, then reads to EOF even after the voice has gone, so FFmpeg is never blocked by its sound
  output). Other cameras: `Voice::take_input` (a cpal input, `build_live_input`). Both feed
  `audio::LiveIn` (`AudioOut::spawn_live_voice`, additive in `audio.rs`): never blocks; drops
  everything while the voice is paused (a camera opened ahead of GO: GO plays from then on), and
  over `LIVE_HIGH` (120 ms waiting) drops until `LIVE_LOW` (40 ms) (`live_marks`: at least two card buffers, and two more above; a pause flushes what waited). That is the lip-sync rule: no
  drift, latency bounded; underruns are silence. The voice is the player's
  (`VideoPlayer::with_sound`/`sound`, boxed), never the picture's clock; `engine/live.rs`
  `Engine::live_sound` builds it (nothing at all without the tick: arguments as before), and
  `ActiveCue::voice` returns it for level, fades, pause, effects and device loss. The camera's
  `CameraSig` has the sound settings. Tests: `audio.rs`
  `a_live_sound_is_kept_to_a_short_wait_…`, `live_sound.rs`, `ndi.rs` (the fake runtime sends
  audio frames), `engine/pictures_tests.rs` (test pattern, `ManualMix` paced by the clock: the
  440 Hz tone at -6 dB on both channels, and no voice without the tick). No real camera, card or
  NDI source has been tried.
  Deinterlacing: `MediaCue::deinterlace` (`show::Deinterlace` Off/Auto/On/`Other(Kept)`, default
  Auto, unwritten at Auto, in `decodes_like`). Files: `VideoInfo::interlaced` (ffprobe
  `field_order` tt/bb/tb/bt) and `VideoPlayer::spawn_decoding(…, deinterlace)`;
  `spawn_at_rate` is it with false. `file_filters`/`live_output_args` put
  `Ffmpeg::deinterlacer()` (bwdif, else yadif, `send_frame`, asked once per FFmpeg on the reader
  thread through `output_until`; a failed look-up is not kept, `filters_answer`; warmed on a thread by `Engine::new`) first in `-vf`; without it the chain is byte for byte as before
  (tested). Cameras: Auto only when `camera::says_interlaced` (a `decklink:` with mode code
  ntsc/pal/Hi*). NDI: the helper's `deint=off|on` argument (none = Auto;
  Auto is Off for NDI, `ndi_deinterlaces`: its interleaved flag is 0, what a zeroed frame says), `line_double` (not bwdif). Hap (`-c copy`) isn't deinterlaced.
  Tests: `video.rs` (`media::interlaced_clip`, MPEG-2 made in the test; `media::combing`), engine
  (`an_interlaced_file_is_deinterlaced_by_default…`, a progressive file's pictures the same Auto or
  Off). No incoming "stream" source exists in NewQ (streams are outgoing only).

## Buses, speaker processing, more than eight channels (after 0.30)

- Model: `src/show/buses.rs` (`AudioBus`, `BusId`, `Processing` with `EqBand`/`EqKind` (untagged
  `Other(Kept)`: flat here), `Limiter`, `Duck`; `Show::audio_buses`, `AudioOutputConfig::processing`,
  `MediaCue::audio_bus`, `FadeCue::bus`; all unwritten at their defaults). `Show::sound_output` is the
  one resolver from a cue to the audio output it plays on (its bus's, else its own); the engine's
  `is_elsewhere`/`audio_delay_ms` go through it (`AudioOut::sound_output` where the engine has no show).
- Mixer: `src/media/audio/mixer.rs`. Every device's callback (and `AudioOut::silent`'s thread and the
  tests' `ManualMix`) runs one `Mixer`. With no `Strip`s the voices are mixed exactly as before
  (`mix_each` + `mix_voice` into the device buffer; `mixing_without_buses_is_the_same_sample_for_sample_as_before`
  pins a hash taken from 0.30's mixer, with no `powf`/`sin` in it so it is the same on every system).
  The voices that go straight to the device are always mixed that way first, over the whole buffer,
  whatever strips there are (`an_unused_bus_changes_no_sample_of_the_other_cues`, at 256, 2048 and
  3000 frames). Then, if any voice goes to a strip (or to a bus that isn't here: `Route::Nowhere`,
  mixed into a scratch buffer and thrown away, so a removed bus's cue goes silent), blocks of `BLOCK`
  (1024) frames: each such voice into its strip; then `run_strips` (inside `catch_unwind`: a panic
  lets the strips go): every bus's EQ and level (and its loudness into `StripShared::level`, with a
  `beat`), then each bus's ducking, delay, limiter, meters and matrix into its output's strip or the
  device; then each output strip's whole processing, added into the device buffer. A silent sample is
  never added (`-0.0 + 0.0` changes bits). `Bin`: a bounded channel to the janitor (no allocation
  on send), a few kept back when full, leaked if there is no janitor; the voice list never grows past
  `MOST_VOICES` on the audio thread; strip buffers are touched off it (`dsp::touch`).
- Strips are made off the audio thread by `AudioOut::set_mixing(&MixPlan)` (`MixPlan::of(show)`,
  given each tick by `Engine::buses_tick`; it compares and returns, and goes again after
  `sync_placed` or a device reopened by `retry_failed`), sent over `Device::strips_tx`; the callback
  swaps them in, carrying each strip's filter memory, delay line, limiter and duck state over from
  the one it replaces (`Strip::adopt`, swaps only), and the old set goes to the janitor
  (`Garbage`). Levels and mutes are atomics (`StripShared`, kept per bus in `AudioOut::bus_shared`
  across plans, `set_bus`). Nothing in the callback allocates, locks or waits.
- DSP (`src/media/audio/dsp.rs`, pure): `Biquad` (RBJ, in f64; `response_db` is its designed
  response), `Eq`, `Delay` (whole samples, a ring of a power of two), `Limiter` (linked channels;
  the gain each sample needs, a sliding minimum over `LOOKAHEAD` (1.5 ms) and a box average of it, so
  the gain applied to a sample held back `len - 1` frames is never more than it needs: brickwall by
  construction; a running minimum and sum, O(1) a sample; release one-pole), `Ducker` (moves in dB,
  `amount/attack` per sample down while the key bus's last buffer peaked over the threshold, held
  `DUCK_HOLD` (50 ms), `amount/release` back; a key whose `beat` hasn't moved for `KEY_STALE`
  (100 ms) is silent, and a strip taken away is `silenced`). A key bus on another device is a buffer
  late (its atomic). `Eq::process` turns a non-number into silence and clears its memory, and
  flushes memory under 1e-30 (no denormals in silence; done in the sums rather than with FTZ/DAZ,
  which would need per-system code on the audio thread). `Eq::adopt` keeps each unchanged band's
  memory; `Delay::adopt` copies the sound it holds in order when its ring grows.
- Tests: `src/media/audio/dsp_tests.rs`, `src/media/audio/bus_tests.rs` (tones made on the audio
  thread by `AudioOut::spawn_made_voice`, test-only, through a show's buses on
  `AudioOut::with_manual_device_of(n)`; EQ within 0.5 dB of `response_db`, delay to the sample,
  limiter under threshold + 0.1 dB, ducking within 0.5 dB after the attack, a bus matrix exactly,
  LTC untouched by processing, a 16-channel WAV's channel 13 on device channel 6).
- More than eight channels: `MAX_SOURCE_CHANNELS` is 64 (the reader's and mixer's frame arrays, the
  matrix, the inspector's grid). The crosspoint grid (`ui/audio_buses.rs::crosspoint_grid`) draws
  only the rows in sight. FFmpeg's `pan=16c|…` and `-ac 16` decode them (`bus_tests`).
- Not tried on real hardware: no speakers, interface or Dante network.
## Image sequences (gaps plan, "later": image sequences)

  `src/media/sequence.rs`: numbered stills played as video through FFmpeg's `image2`. A video
  cue's `MediaCue::sequence: Option<ImageSequence { start, count, fps }>` (show.rs; unwritten when
  None; `safe()` caps `count` at `MAX_FRAMES` (100,000: every frame is a line of the network's manifest and `MediaOrder`, inside `MAX_FRAME`), keeps `start + count` in `u32`, a rate that isn't
  finite and positive is `DEFAULT_FPS` 25, else within `MIN_FPS..=MAX_FPS`) with `file` the
  pattern in FFmpeg's form (`shot_%04d.png`, `%d` unpadded, `%%` a `%` in the name; the folder is
  as it is, `ffmpeg_path` doubles its `%` for FFmpeg). An older NewQ reads the cue as a video of a
  file that isn't there (the missing-media path) and drops `sequence` on saving; the cue's page
  then offers *Play its N frames as a sequence* (`sequence_ui::inspector`, `looks_like_pattern`).
  An unreadable `sequence` value makes the cue `CueKind::Unknown` (kept, never played). A
  `sequence` whose `file` is no pattern (hand-edited, a newer form) is kept as written and never
  played (`MediaCue::sequence_here`/`unreadable_sequence`; `prepare_from` refuses it in words;
  its file is listed as a file). `safe()` keeps `start + count` within `i32::MAX`
  (`-start_number` is signed).
  Pure: `Pattern` (`parse`, `name`, `frame_name`, `number_of`: padded names have exactly the
  width or more digits without a leading zero; unpadded none), `detect_among` (the last run of
  digits in the file name, the folder's numbers ignored; padding from the picked name or its
  fellows with leading zeros; the unbroken run holding the pick, at least 2), `detect_in_folder_among`
  (the pattern with most frames, its longest run), `rescan`, `Found::gaps`/`gap_words`/`left_out`,
  `frame_paths`, `input_args` (`-f image2 -pattern_type sequence -framerate R -start_number N
  -start_number_range 1`: without the range FFmpeg looks a few numbers on and plays another frame),
  `info` (a sequence from FFprobe of its first frame only: `MediaCue::probe_file`, `as_read`;
  length `count / fps`, never a still, no sound), `Listing` (one `read_dir` per folder, again only
  when the folder's modified time changes; `all_there`, `on_disk` frames and bytes; a frame
  rewritten in place is not seen by it, the show network's watch sees it), `summary`, `fps_words`.
  `ffmpeg_path` refuses (in words) a folder with a `%` whose name isn't text.
  `video.rs::spawn_decoding`: `VideoInfo::sequence` puts `input_args` before `-i`, no
  `hw_input_args`, and an opaque sequence's scale says `out_color_matrix` (the matrix the
  compositor turns it back with: a 1280×720 RGB still is otherwise made YUV as BT.601 and shown
  as BT.709). PNG/TIFF with alpha come as RGBA like ProRes 4444. A jump to the middle of a frame
  lands on the next frame, as for any video (`-ss`). A frame that goes missing while it plays
  ends the picture there (`image2` stops at a gap; `count` is the unbroken run for that reason).
  EXR sequences (`exr` in `EXTENSIONS`, 0.38) are read as scene-linear floats: below, "Deep
  stills, deep sequences and EXR".
  Tests: `media/sequence/tests.rs` (detection, padding, gaps, extensions, a single file, numbers
  in the folder, `%`, safe values, the listing), `show/sequence_tests.rs` (round trip, unwritten
  at None, older files, a newer field, an unreadable value), `engine/sequence_tests.rs` (real
  FFmpeg, frames made in the test with a colour each: in order on the test's clock with zero
  tolerance, transparency, the end, a jump, a loop, an opaque sequence's colours at 320×180 and
  1280×720 within 4 levels, frames gone, a follower that waits for every frame). No GPU test of
  its own: the RGBA and YUV pictures are the ones every video gives the compositor.


## Object audio: sound placed in the room (gaps plan)

- Panning sums: `src/media/audio/pan.rs` (pure, off the audio thread). `Panner::new(speakers,
  Method)` sets the layout out once; `gains(source, spread, out)` gives each speaker's gain, squares
  summing to 1 (0 everywhere only when no speaker has a place). DBAP (default; Lossius 2009):
  g ∝ d^-a, a = rolloff/6.02, d² = dist² + spread² + `FLOOR`² (1 mm); in logs, so nothing
  overflows. VBAP (Pulkki 1997) from the speakers' centroid: `vbap_shape` finds a line (equal-power
  pan between neighbours along it), a plane (pairs by angle, any plane: a ring or a wall) or a solid
  (faces of the directions' hull, brute force, fine for 64; where four or more speakers share a
  face, one triangulation of it is kept, `overlap` dropping a triangle that overlaps one kept, so
  a sound crossing a box's side never jumps); a direction outside every pair/face takes the
  closest (negatives 0); the middle, or straight off a flat layout's plane, is all alike; DBAP only
  when VBAP has no speaker; shares under 1e-7 are 0; spread mixes in all evenly by
  spread / (spread + mean radius). Non-numbers: a speaker is left out, a source is the centroid, a
  spread/rolloff the default. Tests `pan_tests.rs` (power 1 within 1e-6 over 300 sources × 5
  layouts × 3 spreads; at a speaker VBAP > 1 - 1e-6 and DBAP > 1 - N·(FLOOR/2 m)²; mirrored
  layouts mirrored within 1e-5; DBAP's rolloff within 0.01 dB; degenerate layouts never NaN; a
  sweep across a box's side and top changes no gain by more than 0.02 a 0.1° step).
- Mixer: a voice whose `VoiceShared::pan_on` is set is summed to one channel at equal power
  (`to_one`: sum / √n; a mono file's pair, after its effects, is averaged back to one) and added to
  each device (or placed bus) channel at `PanNow::now[c]`, which glides linearly to new targets over
  `PAN_GLIDE` (15 ms) whatever the buffer, carried across buffers (`PanNow::step`, `left`); a first
  buffer starts at the targets. Targets are read under a sequence number (`pan_seq`, odd while
  `set_pan` writes): a half-written set is never taken. Off, nothing of it runs
  (`mixing_without_buses_…` golden hash unchanged). `Voice::set_pan(Some/None)`, `is_panned`, `id`
  (a serial, never reused: a seek's new voice is a new one), `bus` (the bus it was made for). A voice
  spawned for a placed bus (`AudioOut::placed`, from `BusPlan::placed`) starts panned and not
  `placed_once`: the mixer neither mixes it nor takes its sound until the engine places it, so its
  attack is never lost to a buffer at gain 0.
- `MixPlan::of`: a placed bus whose output has speakers (`Show::room_of`) is as wide as its highest
  speaker channel + 1 with a one-to-one matrix; the speakers' places are not in the plan (dragging
  one never rebuilds strips). Speakers alone build nothing.
- Tests `room_tests.rs` (`with_manual_device_of(4)`, made voices): a tone moved between speakers
  over 2 s, each speaker's RMS within 0.5 dB of DBAP's designed gains at each quarter; a jump
  never moves a sample more than level/256, at 256- and 64-frame buffers; a placed voice starts
  where it is; one let play before it is placed loses none of its first samples; the equal-power
  sum; `set_pan(None)` goes back to its route.
- Not tried with real speakers or an interface.
## 10-bit decode for 16-bit displays (`deep.rs` in `compositor-and-displays.md`)

  `VideoInfo::bits` (`ffmpeg::pix_fmt_bits`, pure, table-tested: `yuv420p10le` 10, `p010le` 10,
  `yuva444p12le` 12, `rgb48be` 16, floats 16, anything unknown 8; cards' `info_from` say 8).
  `VideoPlayer::spawn_decoding(.., deep)`: `video::decodes_deep(info, deep)` (asked for, and more
  than 8 bits; the card's 16-bit textures are checked by `app.rs` filling `deep_outputs`) asks FFmpeg for `yuv420p10le` (with transparency
  `rgba64le`) instead of `yuv420p`/`rgba`; `VideoPlayer::deep`, `start(.., deep, ..)` doubles
  `frame_len`. Hap, cameras, NDI and `spawn_at_rate` (bench, tests) stay 8-bit; stills, sequences
  and EXR: below.
  `engine.rs`: `Engine::deep_outputs` (set by `app.rs` beside `output_sizes`, from
  `Show::decodes_deep`), `PrepSig::deep` (a video cue whose display or `also_on` is in it and whose
  probe, when in, says more than 8 bits: `Engine::may_be_wide`, so a change of precision leaves an
  8-bit film's preload alone; `a_16_bit_display_remakes_only_the_preloads_of_films_of_more_than_8_bits`). Found: FFmpeg's scaler dithers when it drops a 10-bit film to 8, so an 8-bit
  display's plain film doesn't band; what bands is the compositor's maths on it. An image
  sequence for a 16-bit display is RGBA of 16 bits since 0.38 (below), not 10-bit 4:2:0.
  Streams (*Send out*, `render.rs::capture_loop`) stay 8-bit whatever the display's precision:
  they composite the layers into their own Rgba8 picture (16-bit layers sampled down; a mapped
  display's stream has its own 8-bit target, `MapUse::Stream`).

## NotchLC (gaps plan, "later": NotchLC)

  FFmpeg decodes it (`notchlc`, on the processor; no encoder anywhere but Notch's). In every
  FFmpeg NewQ meets: 6.1 here, the pinned BtbN 9.0.2 LGPL build (Windows/Linux: run here, lists
  the decoder and reads the test files alike), and the Mac build from 9.0.2's source
  (`build_ffmpeg_macos.sh` disables only encoders and muxers, so the decoder is in: read from its
  flags, not run). What FFmpeg says of it (`decode_init`): `yuva444p12le` always (an opaque film
  too), full range, colourspace `gbr`, BT.709 primaries, sRGB transfer. So in NewQ:
  `VideoInfo::bits` 12, `has_alpha` always (the RGBA path: `rgba`, `rgba64le` for a 16-bit display
  keeping the 12 bits; 8 bytes a pixel through the pipe even for an opaque film: accepted, NewQ
  can't tell), `ffmpeg::matrix_of` BT.601 whatever the size (FFmpeg's scaler takes a `gbr`-tagged
  YUV frame as BT.601: NewQ's `in_color_matrix=bt601` gives FFmpeg's default picture byte for
  byte, 6.1 and 9.0.2, but a default for a `gbr`-tagged frame is a fallback, so the tests hold
  NewQ to BT.601 said (`notchlc_tests::BT601`) and to BT.601's sums; whether that is Notch's own
  colour is unverified). Above half white a 16-bit display's half floats hold 11 bits. Words:
  `ffmpeg::codec_words` (pure table, unknown names as FFmpeg says them) and `coding_words`
  ("NotchLC · 12-bit": no "transparency" for NotchLC, FFmpeg can't say; `read_here` false, a show
  network's file still on its way known by `card::info_from` with 8 bits, says no depth:
  `ProbeCache::read_here`), on the cue's file row (`ui::file_info_words`) and the Media manager's
  row (`ui::media_row_coding`: asks `ProbeCache::get`, so the Media manager reads a listed file it
  hasn't yet, once; nothing else is sure to have asked for every cue's file: the cue list's
  Duration column asks for the rows it draws, the modern layout may not show it)). *Convert to Hap* (`ui::hap_offer`) stays offered and adds
  `ui::notchlc_to_hap()` (a playback codec already; convert only if the processor can't keep up;
  Hap is 8-bit). Tests: `ui.rs`'s `the_media_manager_names_a_films_codec_and_nothing_elses`
  (`ProbeCache::put`: a film yes; a still, a sequence, a missing file no),
  `a_cues_file_line_says_its_films_coding`, `convert_to_hap_says_notchlc_is_a_playback_codec`,
  `card.rs`'s `a_file_on_its_way_is_named_without_a_depth`. Decode speed here, a
  synthetic 1080p file (2 bits a sample, flat chroma, LZ4 literals only: a best case): about
  100 frames a second on one core, about 50 frames a second of a core's time with the RGBA
  conversion; a real 4K60 NotchLC film may want several cores.
  **Test media**: `media/notchlc_test_encoder.rs` (`#[cfg(test)]`), written from the format as
  FFmpeg's decoder reads it (its module note has the layout), LZ4 (one literal run) or stored,
  exact luma when a 4 × 4 spans 3 codes or fewer (else 4 bits a sample, `Picture::luma_read`
  the level written: tested), one chroma pair a 16 × 16, alpha 0/255/one value
  a 16 × 16, its own minimal QuickTime writer (`nclc` sample entry). **FFmpeg's reading changed
  after 9.0.2** (FFmpeg master): chroma and alpha widen `c << 4 | c >> 4` (was `| c & 15`), and
  between-valued alpha reads a record per 4 × 4 with a 3-bit choice a pixel (was one record a
  16 × 16). The writer is read alike by both (nibble-equal chroma bytes, one alpha value a 16 × 16 with
  both end points equal, the record repeated); `alpha_range` allows the 15 codes between readings
  of that degenerate record. **For real files the shipped reading is wrong, not a few codes off**:
  every release to 9.1 computes between-valued alpha as `(a0 + (a1 - a0) * choice) << 4` (no
  division by 7: a choice past 1 extrapolates; `a0`/`a1` unsigned, so a descending pair wraps and
  values can pass 4095; only master, 9.2-dev, is fixed) from one record a 16 × 16 with one choice a 4 × 4; the later reading
  interpolates a choice a pixel. Soft alpha edges of a real Notch file may be plainly wrong with
  the pinned FFmpeg; 0/255 areas are right; chroma differs by at most 15 codes. Fix: a deliberate
  pin bump once a released FFmpeg has the newer `notchlc.c` (`packaging.md`). The tests pass under
  either reading (run on 6.1 and, with `NEWQ_FFMPEG_DIR`, the pinned 9.0.2; never on the newer one).
  Tests: `media/notchlc_tests.rs` (FFmpeg reads the writer's frames as written, LZ4 and stored,
  opaque and alpha; NewQ's probe and words; NewQ's 8- and 16-bit decode, 720 high, within 2 levels
  of BT.601's sums and within a level / 16 of 65535 of FFmpeg's BT.601 conversion; temporary
  folders removed by `Folder`), `engine/notchlc_tests.rs` (lavapipe: a video cue
  played by `Engine::for_tests` on a 16-bit display, a 1024-code ramp below half white (half
  floats hold 12-bit steps only there) keeps > 900 levels within a 12-bit code (and a half float's step) of FFmpeg's BT.601; on an
  8-bit display at most 256, within a level; transparency over black at both), `ffmpeg.rs`'s pure
  tests (matrix, words). Never tried: a file from Notch, Notch's own player's colours.
## Deep stills, deep sequences and EXR (0.38, gaps plan "later")

  **Deep stills.** An image cue's `PrepSig::deep` is set as a video cue's (a 16-bit display shows
  it, `Engine::may_be_wide`), and `Engine::prepare_from` asks `video::load_image(.., deep)` for
  `rgba64le` when its file has more than 8 bits (`VideoInfo::bits`): `RgbaImage::depth`
  (`ImageDepth::Eight` default, `Sixteen`, `Float`; `sample_bytes`). `app.rs::image_texture` makes
  `new_rgba` / `new_rgba_deep` / `new_rgba_float`, `image_fits` matches the kind (a still changing
  depth gets a new texture), and on a card without 16-bit textures a deep still is left out, said
  once (`WIDE_REFUSED`), as a 10-bit film. 8-bit files and 8-bit displays: the command line of
  0.37, byte for byte (`deep_still_tests::as_before`). 16-bit PNG/TIFF and 10/12-bit DPX
  (`gbrp10le` widened by FFmpeg, `code << 6 | code >> 4` in 6.1 and 9), `dpx` added to the image extensions.
  **Deep sequences.** `spawn_decoding` decodes a deep sequence as `rgba64le` (RGBA, the alpha path
  with `in_color_matrix`, `out_range=pc`): stills are RGB, so 4:2:0 would throw away chroma and
  the RGB → YUV → RGB round trip; 8 bytes a pixel (66 MB a 4K frame, where 0.37's 10-bit 4:2:0
  was about 25).
  **EXR** (`media/linear.rs`, pure; `exr` in the image and sequence extensions). FFmpeg's EXR
  decoder gives linear floats (`gbrpf32le`/`gbrapf32le` in 6.1 whatever the file holds; the pinned
  9.0.2 gives `gbrpf16le`/`gbrapf16le` for a half-float EXR, f32 for a float one), but
  swscale clips floats at 1 on any conversion or scale (checked: `scale=`, and even
  `gbrpf32le` → `gbrapf32le`; zscale keeps them but isn't in every build). So an EXR is read in
  its decoder's own format (`VideoInfo::pix_fmt`, new, from FFprobe; empty from a card), at its
  own size, with no `-vf` scale and no `-pix_fmt` (`video::linear_args`, and the sequence path's
  `linear` branch: `setpts` only), and `linear::convert` makes it RGBA: `layout` reads planar or
  packed, f32 or f16, grey, grey + alpha, RGB(A) (little-endian; others refuse in words), a row
  at a time sliced from its plane (`read_row`); the picture is made `out_size` (never larger than
  the fitted size wanted, nor than itself) by an area average of premultiplied linear light
  (`spans`: each output pixel the source pixels it covers, a partly covered one for its part, so
  a 3839-wide file is 1920 for a 1920 display and nothing at the edges is dropped; at its own size
  a straight copy); alpha (premultiplied in EXR) is divided out and the result held at 65504 (a
  faint alpha could make it infinity, which the table would read as black); a pixel of alpha 0
  keeps its colour as stored and shows nothing (an additive glow vanishes: in the README); NaN is
  0, ±∞ ±65504; then each channel goes through a 65,536-entry table by its half float: **the rule**: linear 1.0 is SDR white; the composite holds sRGB-encoded values, so
  light goes through the sRGB curve (IEC 61966-2-1) continued past 1 (`srgb_encode`: 4.0 → 1.79),
  negative light black. For a 16-bit display (`deep`): half floats (`ImageDepth::Float`,
  `VideoPlayer::float`, `LayerTexture::new_rgba_float`, `Rgba16Float`) kept past 1; a 16-bit window
  presenting PQ/HLG keeps them through the compositor (mode 3 with `past_white`) and sends them
  above SDR white (PQ: light × SDR white nits, clipped at 10000; HLG: clipped at the 1000-nit
  reference monitor's peak); every other draw (an SDR 16-bit window, a mapped/MPCDI picture, a
  stage feed, a preview) clips them at white in the layer pass, before opacity and the edge blend
  (`compositor-and-displays.md`), so a fade of an EXR on SDR is the fade of its 8-bit decode. For an 8-bit display, a card without 16-bit textures
  (`deep_outputs` empty) or any 8-bit picture sampling a float layer (an 8-bit window, a stream, an
  8-bit stage feed): **clipped at white** (the 8-bit table: `round(clamp(e, 0, 1) × 255)`).
  Clip rather than a soft shoulder: the one rule that comes out the same on every SDR path (the
  8-bit decode, Rgba8 targets, the SDR present clamp that was already there); a shoulder would
  have to be written identically in each. No display peak is known (wgpu gives no metadata), so
  HDR is clipped at the signal's top and the monitor's own tone mapping does the rest. The EXR's
  own chromaticities are not read: taken as BT.709/sRGB primaries (the common ACEScg or
  P3-linear renders would look off). **Memory**: a frame is read whole, so an EXR of more than
  `MAX_PIXELS` (8K UHD's 33 Mpx, about 530 MB at f32 RGBA) is refused in words (`too_big`) before
  FFmpeg is asked, by `load_linear` (the cue's message) and `spawn_decoding` (an error). **Threads**:
  each frame is converted in bands of rows on `threads_for` threads (cores − 2, 1 to 4), each
  started with `Builder::spawn_scoped` and its band converted on the calling thread if the system
  refuses one (each band in a slot of its own). Measured here (`linear_tests::time_a_1080p_frame`,
  ignored, by hand; 4 shared cores, so 2 threads): a 1080p f32 frame at its own size 36 ms (one
  thread before the rewrite: 104), so HD at 25 a second only just fits beside FFmpeg's decode and
  4K does not: a 4K EXR sequence plays late, frames held. A downscale (4K file, HD display) not
  measured. **Mixed sequences**: a later frame of another size or channel count is fitted by
  FFmpeg itself to the first's size and format (its filter graph is set up again; checked in 6.1
  and 9.0.2), through swscale, so that frame's light is clipped at white; frames are never
  scrambled (`-reinit_filter 0`, tried, did scramble them; not used). Said in the README, not in
  the app.
  Tests: `media/linear_tests.rs` (half floats both ways, every finite half round trip, ties to
  even; the curve, rising past 1, undone by `srgb_linear`; layouts; the rule at 16 and 8 bits with
  NaN/∞/negatives; premultiplied alpha; the area average, half input equal to float input,
  short data black; a 3 → 2 resample by the part covered, 3839 → 1920; a faint alpha bright,
  never black (run failing first); the 8K limit in words), `deep_still_tests.rs` (real FFmpeg, pictures made in the test: a
  16-bit PNG whose 256 levels differ below 8 bits, exact at 16 and through the 16-bit compositor,
  ≤ 17 levels at 8 and byte for byte as 0.37; a 10-bit DPX; the engine choosing the depth; an
  EXR of 0…16× white decoded both ways, the compositor keeping > 1, an 8-bit SDR surface 255 from
  white up, PQ and HLG on an `Rgb10a2Unorm` target each level the CPU reference within a code,
  rising, 4× white at PQ's 812 nits; `an_exr_faded_is_clipped_before_the_fade_on_sdr_and_kept_on_hdr`,
  run failing first; `an_exr_with_alpha_in_floats_and_halves_is_read_end_to_end` (FFmpeg makes
  it: 6.1's encoder stores what it is given, 9's premultiplies it, so the helper reads it back and
  makes it again from straight colour when it was premultiplied twice);
  `an_exr_too_big_is_refused_in_words`), `engine/sequence_tests.rs`
  (`a_16_bit_sequence_is_decoded_at_16_bits_for_a_16_bit_display`: three frames whose green
  differ by 64 of 65535 stay apart, 8-bit display and 8-bit files as before;
  `an_exr_sequence_keeps_light_past_white_for_a_16_bit_display`;
  `a_mixed_exr_sequence_gives_whole_frames_never_scrambled_ones`), `app::tests::pictures::
  a_16_bit_still_gets_a_16_bit_texture_and_none_on_a_card_without`. The EXR, DPX and sequence
  tests pass with FFmpeg 6.1 and with the pinned Linux 9.0.2 (`NEWQ_FFMPEG_DIR`); the DPX test
  asserts only the top 10 bits (`green >> 6 == code`; how FFmpeg fills the low bits is its own).
  Lavapipe only: no real EXR from a renderer, no HDR monitor, FFmpeg on Windows or a Mac not run.

## Camera alignment's camera reader

  `src/align/camera.rs` (`CameraFeed`): opens a device as a camera cue would (`camera::input_args`,
  automatic format) and reads `-pix_fmt gray` raw frames (or `rgb24` with `colour`, for the
  brightness and colour match: `Frame::from_rgb` works the luma out, BT.601 weights in 256ths;
  `FeedKey::colour` opens it again) at the size asked (scaled by FFmpeg) on an
  "align-camera" thread, keeping the latest numbered, and FFmpeg's last stderr line for the
  error; `reaper::watch` after the spawn; killed when dropped (or when its reader can't start)
  and waited for 5 s at most on a thread. Tested with the `NewQ test pattern` device only
  (`frames_arrive_from_the_test_pattern_camera`, `a_missing_camera_says_why_in_ffmpegs_words`). See `compositor-and-displays.md`, "Camera alignment".

## The audition output's fold (`mixer::Fold`)

  `AudioOut::folded(Fold { first, count })` (the audition's, `crate::audition`): every device it
  opens (`Device::open(name, fold)`, `open_again` keeps it) has a mixer `folded`: the voices and
  strips are mixed `FOLD_WIDTH` (64) wide, as the show routes them, into a scratch made beforehand
  (`FOLD_FRAMES` 256 frames at a time), and channel `c` is added onto `first + c % count`. Its
  `Device::channels` is then `FOLD_WIDTH` (what routes are checked against); `heard` is the
  stream's own (meters, tap, `device_status`). A house `AudioOut` has no fold and is unchanged.
  The audition device is a stream of its own, also when it is a device the house has open (the
  OS mixes them, or refuses: ASIO, raw ALSA). Test card: `AudioOut::with_manual_folded(channels,
  fold, device)`.

  The fold scales each audition channel by one over the show's channels that sounded on it in the
  block (`Folder::gains`, glided across the block): a stereo cue is unchanged, an 8-channel cue
  isn't 12 dB louder (`fold_tests`). `AudioOut::device_key(output)` is the key a house output is
  opened by here. `AudioOut::silent`'s thread sets its device lost on a panic (`crash::OnPanic`) and
  a spawn failure leaves the device not open, with the reason.
  After the second review the fold's gains come from the routing, not the signal (`fold_targets`:
  each show channel at one over how many of its voice's channels land on that side, the
  quieter where two share it; a channel no voice routes holds its gain), start at their target
  when first routed and glide by at most `FOLD_GLIDE` a sample (`fold_tests`: no hot first block,
  no burst after silence, no pumping by a second cue, no step at 32-frame blocks). Silent devices
  (`Device::silent`, `silent: true`) are started again by `retry_failed`, never replaced by a real
  device (`FAIL_SILENT_MIXER` makes one fail in a test).
  A channel no voice routes and silent for a whole block forgets its gain (NaN), so the next voice
  on it starts at its own level; one still sounding (a bus's echo) holds it. `matrix_bits` counts
  only crosspoints that send something.

## Slices and level envelopes (Dec 2026)

  `src/media/slices.rs` (pure plan + reader driver). Model in `show.rs`: `MediaCue::slice_markers`
  (`SliceMarker { at, plays }`, file seconds, `plays` 0 = until devamped, 1 unwritten) and
  `MediaCue::envelope` (`Vec<Keyframe>`, t = file seconds, v = dB, eased in dB, `MIN_DB` silent,
  `ENVELOPE_MAX_DB` +12), both unwritten when empty, in `decodes_like`. `MediaCue::slice_plan(total,
  sound)` -> `slices::Plan` only with markers (review ruling: an envelope alone never puts a cue
  on this path); bounded by the out point or the file's length; the last slice's plays are `loop_media`/`loop_count`; `tail_to` (*Devamp plays
  on*: sound only, last slice infinite, no keyframed speed). A cue without markers plays exactly as
  before (`Playback`/`PassFeed`); its envelope is applied there by the audio reader
  (`Sliced { course: None, .. }` -> `plain_envelope`, file place = the pass's start
  (`Playback::first_file_from`, the tail's `PlayOn::from`) + n * rate / sr, before the stretcher).
  Not on `Playback::WholeFile` (a loop of a file of unknown length) nor an image sequence: the
  engine says so at GO (`Engine::envelope_unplayable`) and the editor says so.
  Course time = file seconds played from the in point, every pass counted. `Plan::at`/`after`/
  `total`/`devamp(t, margin, leaves)`; `Leaves` (after how many passes each slice was left; the
  network's `[slice, passes]` pairs). A devamp acts on the slice playing at `t` (review ruling): if
  it doesn't go round again (an intro, a count's last pass) nothing happens, to it or to later
  slices; otherwise the margin only picks its last pass, the one begun by `t + margin`
  (`engine::slices::devamp_margin`/`margin_for`: `DEVAMP_MARGIN` 1 s, > `audio::RELEASE_LOOKAHEAD`
  0.8 s, or 8 frames of a film under 8 fps, whose picture reader (queue + pending + current) runs
  that far ahead, a Hap film's (by its codec, not this computer's card) divided by its speed, the
  slowest of a keyframed speed (its frames are the file's); from the file, so the same on every
  computer. A film of 1 fps or fewer is read by the probe as 30 fps: its margin
  is then 1 s, short of its 8 frames). Ending the cue (last slice, no tail) takes
  no margin, as a plain loop's devamp (a counted last slice too). The engine forces the end at
  the duration only then (`Course::ends_by_devamp`: the last slice left, nothing after it); any other course ends by its readers, so Hold last frame and a
  timeline's keep/join/levels-wait decide as for a file. `CourseFeed::prefetch` is asked once a
  buffer (audio) or frame (video) after half way and tries a spawn at most once a pass (`asked`);
  `Drop` and `next_pass` kill its decoders before closing their pipes (else "Error muxing a
  packet" became the cue's error), and a decoder cut off on purpose never says the cue's error
  in any words: `Children::release`/`close` set its `Live::cut` flag (unless it had ended by
  itself) before the kill, and `video::spawn_stderr_drain` only logs a cut one's last words
  (Windows' kill takes effect a moment later, so it said "Error closing file: Invalid argument"
  as its pipe closed; test `playback::tests::a_decoder_cut_off_on_purpose_…`, Unix only, a shell
  speaking after it is killed standing in). A decoder that can't be started (prefetch or `next_pass`) is said in the reader's
  error slot (`CourseFeed::said`), as the cue's problem. `Course` (plan + `Mutex<Leaves>`, shared by a cue's voice and picture reader).
  `CourseFeed`: one FFmpeg (`seek_args`, `-ss` to the microsecond, no `-t`) read on through the
  slices that follow in the file (the join is the file); a new one only to go back to a slice's
  start, prefetched half way through the pass and let go if a devamp changed the next pass; each
  pass cut/padded to `units(end) - units(start)` from course-time boundaries (no drift); `step`
  (video: Read/Held/End, a dry decoder holds the last picture) and `audio.rs::read_course` (bytes,
  carry kept across a continuing join, envelope gain per frame at `file_now`). Audio:
  `AudioOut::spawn_voice_sliced(…, Some(Sliced { course, from, envelope }))` (throttled to
  `RELEASE_LOOKAHEAD` when a slice goes round); video: `VideoPlayer::spawn_decoding_sliced`
  (`start_course`, with a keyframed speed decoded at rate 1 as `read_at_speed`) and
  `spawn_hap_sliced`. No crossfade at a loop join (the plain loop has none either).
  Tests: `media/slices_tests.rs` (plan), `media/audio/slices_tests.rs` (fake device, a WAV whose
  samples count: joins exact to the sample, a devamp, part way + tail, envelope per sample),
  `engine/slices_tests.rs`, `show/slices_tests.rs`. Untried: the Hap course path (no Hap encoder
  here), a keyframed speed along slices (both readers: written to follow `read_at_speed` and the
  `Stretcher`, not run), compressed sound's joins (only WAV is proven to the sample; the rest relies
  on FFmpeg's `-ss`, as the plain loop does); no real sound card. Envelope points are kept at or
  under `ENVELOPE_MAX_DB` when played (`Envelope::new`). An older NewQ drops both fields on saving (`MediaCue` has no `extra`)
  and plays such a cue unsliced (an older follower too).
