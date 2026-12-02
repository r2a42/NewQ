# Screens from a model, and pictures laid out from a seat (0.29)

The owner asked (2 Dec 2026) for two features that make the 3D stage more like disguise's, "seamless
and reliable", released when complete. Tried only in simulation, as all mapping is.

## 1. Laid out from a seat (spatial mapping)

Today each screen shows a rectangle of a canvas (`Feed::Display { output, region }`, typed by hand).
A picture across screens at different depths never lines up from the seats.

**What the user sees.** A canvas (and only a canvas: a display with no monitor that a screen shows)
gets *Laid out* on its row of *Settings ▸ Displays*:
- *Each screen its part* (the default, today's behaviour: each screen's *Only part of the picture*);
- *Seen from a seat*: the canvas is thrown from a point (eye, aim, field of view, the canvas's own
  aspect) onto every screen that shows it, so from that seat it is one unbroken picture across all of
  them, whatever their depth and angle. *From viewpoint ▸* copies a saved viewpoint's eye, aim and
  field of view into it (a copy: deleting the viewpoint changes nothing);
- *Straight across*: the same, thrown in parallel (orthographic) from a direction, a given width in
  metres wide: a wash across a floor or a cyc that doesn't grow with distance.
A screen's own *Only part of the picture* is set aside while its canvas is laid out (its row says so).
Where a screen is outside the throw, or behind the seat, it shows black. The row says plainly that it
looks right from one seat only. The 3D views may mark the seat (a small marker while the canvas row is
open), not required.

**Where it applies.** The canvas coordinate of a point on a screen becomes "where the point lands in
the seat's picture" instead of `region.xy + uv * region.zw`, everywhere that sum is made today:
`render3d/shader.wgsl` (the 3D views), `render3d/bake.wgsl` and its pass (mapped projectors' maps),
`mapped_live` (moving screens drawn live), `lensmap::reference` (the CPU reference), and the pointer
read-outs and the light if they read a screen's picture. One definition of the throw, on the CPU in
`stage3d`, and the shaders take its matrix (world to canvas 0..1, with w) per part. Moving screens
follow by themselves: the live pass works it out per frame from the piece's world position.
**Keys:** the layout goes into the still scene's key (a change re-bakes once; a GO never does).

**Show file.** `OutputConfig::layout`, `#[serde(default)]`, left out at the default, read leniently
(an unknown layout from a later NewQ is kept as written and drawn as *Each screen its part*). Tested
both ways. Network: it is in the show, so it travels.

**Not done:** an LED wall (a display with a monitor) sends its picture as it is: no layout. Blending
the parallax of two seats.

## 2. Screens from a model

Today a screen is a built-in shape (`SurfaceShape::Flat`, `Curved`, `Faceted`). The venue model is
only looked at and lit.

**What the user sees.** *Screens ▸ + Add a screen ▸ From the venue model…* (pick an object of the
loaded venue, by clicking it in the 3D view or from a list of its objects' names) or *From a model
file…* (glTF or OBJ, as the venue reads). It becomes a screen like any other: name, *Shows*, kind,
placement, moved on a cue, mapped onto, lined up on (points snap to its corners: its mesh's
vertices), lit, read out. A venue object made a screen is no longer drawn as venue (no fighting
surfaces); deleting the screen gives it back.

**Its picture** goes on through the model's own texture layout (UVs). A model with no UVs, or with
overlapping ones, says so in words on its row ("no picture layout: lay its canvas out from a seat";
"its picture layout overlaps itself"), and works with *Seen from a seat*, which needs no UVs at all:
the two features are meant together.

**Storage: a reference, not the mesh.** The show is serialised to JSON every frame (undo history,
unsaved-changes check), so a mesh of megabytes can't live in it. `SurfaceShape::Model { path, object:
Option<String>, units, up }`: the file kept relative like the venue's and cues' files, the object by
its name in the file (None: the whole file), read by the venue's own loader (`stage3d/load.rs`) on the
stage thread, kept in a process-wide cache keyed by what was read (path, object, units, up, the
file's change time or hash), so `geometry::surface_mesh` stays a lookup and every caller is unchanged.
Not yet read (or arriving on a follower, or failed): no pieces, not drawn, and the Screens tab says
which, in words, as the venue does. The file travels to the other computers with the venue's files
(`venue_files`, the manifest) and is read again when it changes on disk. Every key that a model
screen's geometry goes into (`StageLive`'s scene key, the still key, `MovablePieces`) includes whether
and what was read, so a mesh arriving re-bakes once.
Limits, said in words when passed: triangles per screen and per show (the venue's limits are the
model), at most `MAX_FACETS`-style caps where a count is per piece.

**Show file.** An older NewQ reads `Model` as `SurfaceShape::Unknown` (kept as written, not drawn):
already how it works. Tested.

## Rules for both (from CLAUDE.md)

Show files backwards compatible; later kinds read leniently; every submit through `Gpu::submit`;
previews through the governor; no `clamp` on file numbers; no `Instant` subtraction; new shaders
through naga's HLSL and MSL writers in a test; tests on test-owned clocks; mouse-driven UI tests at
1280×760 in both interfaces; README, CHANGELOG ("tried only in simulation"), area notes.

## Agents

- **A, laid out from a seat**: `show.rs` (`OutputConfig::layout`, compat), the throw's definition
  in `stage3d`, `render3d/shader.wgsl` and `render3d/mod.rs`, `render3d/bake.wgsl` and `bake.rs`,
  `lensmap.rs` (reference, keys), `mapped_live*`, the Displays page row, and the one place in
  `Stage3d::scene` where `Paint::Output` is made.
- **B, screens from a model**: `stage3d/mod.rs` (the shape, `Surface`, venue objects hidden),
  `geometry.rs`, `load.rs`/`glb.rs` (objects by name), the model cache and its loading in
  `stage_live.rs`, the files travelling (`venue_files`, manifest), `ui/stage_edit.rs` (adding one,
  its row's words), `ui/stage_lineup.rs::corners`, `stage3d/projector.rs` if boxes need it.
- The integrator: combines, runs the full check, a review, Test Mode/soak coverage if missing, the
  release.

## Decisions after review (2 Dec)

1. **A contract commit first** (agent A), before B starts, holding every type both touch:
   - `OutputConfig::layout` (`CanvasLayout`: `EachItsPart` default, `FromSeat { eye, target,
     fov_deg }`, `Across { eye, target, width }`, untagged `Other(Kept)`), and `OutputConfig::extra`
     (`#[serde(flatten)]`), so a later NewQ's display fields are kept from now on;
   - `SurfaceShape::Model { path, object: Option<String>, units, up, bounds: [[f32; 3]; 2],
     triangles: u32 }`, yielding no pieces until B's work;
   - `LoadedModels` (what was read, by key), passed to `Stage3d::scene` and `geometry::surface_mesh`
     as `LoadedVenue` is, never a global read at call time;
   - `Part::surface: Option<SurfaceId>`, so `still_scene_of`, `screen_pieces` and the rest stop
     counting `surface_mesh(..).len()` again;
   - one "where this part's canvas coordinate comes from" value (`CanvasFrom::Uv { region }` /
     `CanvasFrom::Throw { matrix }`), on `Part` (through `Paint::Output`) and on `MovingScreen`.
2. **The same answers on every computer.** `boxes`, `kind_of`, `mapped_feeds` and resting places use
   the shape's stored `bounds` (in its own frame, metres, written at import), never the loaded mesh,
   so a follower whose file is still arriving works out the same. Only drawing and the line-up's
   corners need the mesh. Tested.
3. **No edge fade on model and thrown parts.** The fade by `min(uv, 1 - uv) / fwidth(uv)` assumes uv
   0..1 is the screen's rectangle; on a model's UV islands it draws seams. UVs outside 0..1 are
   wrapped (`fract`) for the picture and the bake's place; NaN or infinite UVs are 0 (as today).
4. **Piece counts.** The live pass's 256-piece limit and any triangle limit are said in words when
   passed, never dropped silently.
5. **An older NewQ** (0.28) reading a 0.29 show: a model screen is `Unknown` (kept, not drawn); a
   canvas's layout is dropped when that NewQ saves (0.28's displays keep no unknown fields). Said in
   the release notes.
6. **"Complete" means**, before the bump:
   - an end-to-end test, show file to mapped picture, against the CPU reference: a model screen with
     and without UVs, laid out from a seat, moved by a cue;
   - a follower whose model file arrives late working out the same kinds and feeds, and drawing it
     once it lands;
   - a headless run of the app with screenshots in both interfaces;
   - a review of the combined diff (Fable) and its findings fixed;
   - `scripts/check.sh full` and CI green on all three systems.
