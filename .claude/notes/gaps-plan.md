# Closing the gaps against WATCHOUT, QLab and disguise (from 0.30)

On 2 Dec 2026 the owner asked for the audio and video gaps to be closed (a comparison with WATCHOUT 7,
QLab 5 and disguise; lighting is out of scope), with a release at each major change and no questions
unless one can't be reasoned out. This file holds the order, the rules of each part and what
"complete" means for each release.

## Order

| Release | What | Why this order |
|---|---|---|
| 0.30 | **LTC in and out; a timeline locked to timecode.** Small items: double-GO guard, README's stale alpha line. | Medium work, high value (concerts and corporate shows slave video to LTC). Touches `media/audio.rs` input and output, so it goes before buses. |
| 0.30 or 0.31 (beside LTC) | **Projection: black-level lift, MPCDI import, a finer mesh.** | Separate files (`blend.rs`, `mesh.rs`, `render.rs`, the Displays page). Ships with whichever release is ready. |
| next | **Audio buses and speaker processing**: named buses between cues and device outputs, a matrix per bus, EQ/delay/limiter per output, ducking, more fade curves; files with more than 8 channels. | Large. Rewrites the mix path: starts from LTC's merged result. |
| next | **Live and generated pictures**: sound from NDI and cameras, deinterlace, a shader (WGSL/ISF) cue. | Medium, independent of buses. |
| next | **Object audio**: sources placed in the room and panned over the speakers' positions (the 3D stage's or a 2D map), moved by fades. | Needs buses. |
| later | **10-bit/HDR composite, NotchLC.** (Image sequences are in: `media/sequence.rs`, 8-bit, no EXR.) | Large; the composite format ripples widely. |

**Parked, because nothing here can build or try them:** ASIO (needs the ASIO SDK at build time on
Windows and its licence checked against `LICENSE-*`; it would also change the release build, which the
dry run doesn't build), Spout/Syphon, genlock/framelock (NVAPI and sync boards), DeckLink without
FFmpeg, AU/VST/CLAP hosting, camera-based auto-calibration. Not shipped inside a release whose other
parts are proven. Revisit with real hardware.

## LTC rules

- **LTC in**: decoded from a channel of an audio input device (the live-audio input path), every
  frame rate (24, 25, 29.97 drop and non-drop, 30), either polarity, speed within ±10% (varispeed
  tape). The decoder is pure and tested with synthesised samples (made by the encoder, with noise and
  level changes), no device.
- **LTC out**: a Timecode cue can send LTC on an audio output channel instead of (or as well as)
  MTC, sample-generated, the same start/rate/drop choices as its MTC.
- **Triggers** (the existing MTC triggers) read whichever source is chosen: MTC, LTC, or either.
- **A timeline locked to timecode** ("Follows timecode"): its clock is the incoming code plus an
  offset. When the code stops it freewheels for a set time (default 2 s) and then stops (or carries
  on, a choice); when it jumps it jumps; small drift is followed smoothly, as the network's clock
  follows (no picture jumps for jitter).
- **Show network (R21)**: the primary reads the timecode and its timeline runs as any timeline does;
  followers follow the primary as for any timeline, never reading timecode themselves. A follower
  that has its own timecode input ignores it (said in words).
- Tested on a test-owned clock (`Engine::tick_shared`), never the wall clock.

## Projection rules

- **Black-level lift**: per display, in the overlap's complement, a raised floor so the blend's grey
  bands in dark scenes are matched; the width and level from the edge blend's own settings, plus a
  level per display. Off by default; off is byte for byte as before.
- **MPCDI** (v2, the warp-and-blend profiles VIOSO, Scalable and others write): imported as a file
  reference, never stored in the show (the show is serialised every frame). The file is read on a
  thread through `locate`, kept by key, in the manifest (travels to the other computers), known to the
  Media manager (missing, relink, collect), and an import in flight is tied to the show it started in.
  Its warp (per-pixel lookup) and blend (alpha, black level if present) replace the display's own
  corner pin, mesh and blend while it is on; switching it off gives them back.
- **Finer mesh**: beyond 9x9 (up to 33x33), old shows unchanged.

## Complete, for each release

- an end-to-end test of what is new, and a test that shows not using it play exactly as before (the
  same samples on the fake device; the same pixels from the compositor);
- a Fable review of the release's diff, with its findings fixed;
- a headless run of the app with screenshots where the UI changed;
- `scripts/check.sh full`, alone, and CI green on all three systems;
- CHANGELOG ("tried only in simulation" where it is), README, area notes.

## Agents

Two feature agents at a time, so a slot stays free for review and fixes. Agents share
`CARGO_TARGET_DIR`; each must check its own new tests are in the binary it runs (`-- --list`), since
another agent's build can replace it.
