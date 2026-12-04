# The 3D stage, projectors and the 3D renderer

Covers `src/stage3d/`, `src/calib/`, `src/stage_render.rs`, `src/stage_live.rs`, `src/stage_counts.rs`, `src/render3d/`, `src/ui/stage_view.rs`, `src/ui/stage_edit.rs`, `src/ui/stage_projectors.rs`.

Moved word for word from the Layout section of `CLAUDE.md` (commit 2589061). Read this before
working in these files, and keep it true when the code changes. A heading that says "Part of"
is a piece of a longer entry that covered several areas.

- The 3D stage (0.25.0; plan and the FBX verdict: `.claude/notes/stage3d-plan.md`). `src/stage3d/`:
  `mod.rs` `Show::stage3d` (`Stage3d`: `venue: Option<Venue>`, `surfaces`, `viewpoints`, `units`;
  unwritten while empty, every field at its default too). Metres, degrees, right-handed, Y up; a
  `Placement` is `T * Ry(yaw) * Rx(pitch) * Rz(roll)`. `Surface` (`SurfaceId` from `alloc_id`, in
  `load`'s next-id guard) has a `SurfaceShape` (Flat, Curved: `width` along the arc, concave unless
  `convex`; Faceted: `Facet`s with their own `uv` region) and a `Feed` (None or a display's
  `region`, `[x, y, w, h]` as `PartOf::area`); `Show::whole_picture` is what a blended projector's
  screen shows. `forget_missing_feeds` runs in `remove_output`, `load` and `use_displays_as`; the
  venue's path is kept relative like cues' files. `Stage3d::scene(show, Option<&LoadedVenue>)` makes
  the renderer's `Scene`: venue lit with `Venue::matrix` (units, up axis, placement), screens unlit
  `Paint::Output` with the feed and piece regions composed, `UNFED_GREY` without one (or for a display
  that isn't there). `Stage3d::light_scene` is the same with the venue in it even with *Shown* off: a
  hidden venue still blocks the projectors, so `StageLive` bakes lens maps from it then (tested by
  `a_venue_with_shown_off_still_stands_in_the_projectors_light`). `scene.rs` the neutral types the renderer draws (`Mesh`, `Paint`, `Part`,
  `Camera`, `Scene`; conventions in its header: CCW front faces, UV (0,0) top-left, column-major
  `m[col][row]`, the renderer applies a region). `geometry.rs` pure meshes (`surface_mesh` ->
  `Piece`s; `arc`, `jumbotron`, `angled_wall` presets; sizes and counts clamped, `MAX_FACETS`) and the
  matrix sums. `load.rs` `load_venue` (worker thread; `catch_unwind` as a last guard): glTF/GLB via
  `gltf` (no `import`: buffers and pictures read here, views/accessors checked first) and OBJ+MTL via
  `tobj`; merged per material, node transforms baked, brightness baked (`Venue::needs_reload`),
  `WARN_TRIANGLES`/`MAX_TRIANGLES`, `MAX_TEXTURE`; FBX refused in words (`FBX_WORDS`). A material's
  triangles are cut into parts of at most `MAX_PART_VERTICES` (4M; the card's buffers are 256 MB
  under `downlevel_defaults`) by `split_mesh`, which keeps only used corners (`Builder::part_vertices`
  smaller in tests). Every file is found through `load_venue_with(path, venue, locate)` (`Found`
  Here/Arriving/Missing; `Unread::Arriving` is never a failure): side files by `side_path` (textual,
  the model's separator; refuses absolute, drive, UNC, URL, `..`), read by `read_capped` (regular
  files only; a glTF buffer at most its byteLength, `MAX_PICTURE_FILE`, `MAX_MATERIALS_FILE`); OBJ
  through `tobj::load_obj_buf`; `texture_tries`/`texture_file` (Missing beats Arriving: only one name
  is in a primary's list). `venue_files(path)` lists those files (a .glb's JSON chunk only; a name
  not there is listed too, so the primary's list says it is missing). Network: `manifest::media_paths`
  adds the venue, `manifest::build` adds `venue_files` on the hashing thread, `Puller` ranking puts
  used files the order doesn't name after it, `add_facts` skips `is_model_part`. Tests make their
  models in the test (`load_tests.rs`; `net/store/tests.rs::a_venue_model_and_its_files_reach_…`).
  In the Media manager (`relink.rs`, below). Lenient reading: `SurfaceShape::Unknown`/`Feed::Unknown`
  (`#[serde(untagged)]` variants keep a later NewQ's value and write it back; drawn as nothing),
  `lenient`/`lenient_option` for `LengthUnit`, `UpAxis`, `OutputConfig::source`.
  `OutputConfig::source: Option<StageSource { viewpoint }>` (unwritten when None): a display that
  shows the stage; `Show::stage_source` (the `whole_picture`'s, never a sub display's; the one rule
  for app.rs and `shows_stage`), `stage_source_refused` (the page's reason for a projector or sub
  display), `sanitize_stage` (in `load`, `take_show`, `play_load_kept`: a sub display's source
  cleared, duplicate viewpoint names renamed), `rename_viewpoint` (sources follow, a taken name
  refused; the page types into a draft). `Show::shows_stage` (itself or its `whole_picture`) makes `scene` leave a screen
  fed by it unfed (`UNFED_GREY`): the stage is never drawn from itself (sampling the target being
  drawn is a wgpu error). `Show::stage_camera` (the viewpoint, else all of the bounds from in front),
  `outputs_in(scene)`, `Stage3d::part_surface` (a picked part's screen: venue parts come first, lit).
  Integration: `src/stage_render.rs` the "stage-render" thread (`StageThread`, `StageDrawer`;
  latest-wins `StageJob`s merged so no view is lost; `crash::OnPanic`): `FeedJob`s first (each
  display's layers composited off screen, Rgba8Unorm, through the one `gpu::Slot::Stage`, one
  `Gpu::submit` each before the next display's uniforms are written: a layer can be on two displays),
  then `ViewJob`s drawn by `render3d::Renderer` into a `LayerTexture::new_target` (RENDER_ATTACHMENT;
  `render_view`, `mark_drawn`); `feed_size` (1024 longest, times the governor's scale, at least 256).
  `src/stage_live.rs` (`App::stage`): `begin` (venue on a "venue-load" thread through `locate` =
  `net::media::local_path`, a brightness change waits `RELOAD_SETTLE`, a failure isn't retried until
  the venue, `media_generation` or its files change; the load thread lists the model's files
  (`venue_file_list`: itself and `venue_files`) and `stamp_of` them (located path, length, mtime) before
  reading (`Read`); `VenueState::watch` stats that list on a "venue-watch" thread every `WATCH_EVERY`
  (2 s; `wake_at` only while the thread runs) and two looks in a row that agree and differ from the read
  make it `stale`, read again as a brightness change is (the old model kept until the new lands; a new
  `scene_key` makes `update_outputs` redraw the control window and pop-outs), a venue on its way is `VenueStatus::Arriving`, looked at
  every `ARRIVING_LOOK`; `stage_seen` compared each pass, `shape_key` (hashed through a writer) only
  on a change; the scene made again only when its key changes, into `UiState::stage` with
  `stage_bounds`: the venue's box and the screens), `output_layer` (a display showing the
  stage gets its target as its only layer, `Fit::Stretch`, so window, keystone, blend, streams and
  `part_of` projectors work unchanged), `send` (`StageOutput { seen, due }`: one no window or stream
  shows is preview work at the previews' pace; the previews' `ViewRequest`s; each drawn again only
  when its signature (with `feeds_key`, the stage's pictures' layers) changed or something plays;
  displays first (`ViewJob::display`, `StageJob::merged` sorts them, `displays_done`), previews wait
  while a job waits behind one whose displays are being drawn (`set_behind` in tests); a thread that stopped is noticed every pass, never busy, and
  restarted by `wake_at` after `RESTART_EVERY`; `IDLE_RELEASE` (30 s) with no 3D view in sight and no
  display showing the stage quits the thread and with it all it kept on the card (`stage_view::draw` pushes
  `StageShared::in_sight` every frame it is drawn, asking or not, and asks a repaint every `IN_SIGHT_EVERY`,
  10 s, so a still pane keeps it and its target); feeds by
  `feed_groups`: the whole picture's layers on its canvas with no keystone, mesh or blend, sub
  displays in their `area`), `landed` (the screens showing it and the control window redraw),
  `forget_device` (in `watch_gpu`'s `stopping`). `src/stage_counts.rs` (pulled in by `#[path]` from `stage_render.rs`): `stage_render::totals()` returns `StageTotals`, relaxed atomics counted through `CountTo` (default `TOTALS`; a test's `Counters::for_test()` counts into both). It holds running sums (jobs, feeds, throws; `views` (previews, and displays only the previews show) and `displays` (shown in a window or stream) with their processor time and `frames_by_ms` bands (`FRAME_MS_BANDS`); missing pictures; `light_left_out` views; shadows; the thread's starts, stops, `restarts` (only after a stop) and idle releases; venue loads and failures) and levels (`cpu_us_worst` since start, `throws_left_out` past `MAX_THROWS`, the last venue's ms, parts and triangles). `since` subtracts the sums and keeps the levels, and `worst_band_ms` on a `since` gives the worst frame between two looks to a band. `StageDrawer::counting` counts in `draw`, `StageLive` counts the thread's life in `send`/`keep_thread` and the projectors left out in `light_up`, and the venue-load thread counts its read. `feeds_a_display` keeps those displays' uploads off
  the previews' pace (not when every stage display is preview work, `governed_only`).
  `App::stage_busy` keeps the loop coming round; `wake_at` brings it back. `src/ui/stage_view.rs`:
  `StageShared` (`UiState::stage`: scene, bounds, `VenueStatus`, `requests`, `targets` by `PreviewId`,
  `actions` drained into `ui::draw`/`draw_popout`, `picked`) and `draw(ui, &Show, st, &mut
  StageViewState, PreviewId)`: orbit/pan/dolly/frame/pick, overlay (viewpoints, See all, Grid, X-ray,
  Edit…), asks `preview_budget` each frame and pushes a request only when it may draw (or has no
  picture), the governor's scale through `Quality::scaled_by`; shows its target through the compositor
  (`preview::callback`, pace None). Hosted by a Preview pane in 3D mode (`PreviewId::Stage(host)`,
  state in `UiState::preview_stage`) and by Settings ▸ 3D stage.
  `src/ui/stage_edit.rs`: Settings ▸ 3D stage (`SettingsPage::Stage3d`), which lays itself out
  (`settings_view` hands it the page without the 640 pt scroll column): `page` picks an
  `Arrangement` by the room (Stacked: the view, `SETTINGS_VIEW`, pinned on top at `view_height`,
  the `grip` under it dragging `StageShared::view_height`, then the tabs; SideBySide on a page
  under `STACKED_FROM` high and `SIDE_BY_SIDE_FROM` wide, the classic window's: the view on the
  left at `view_width`; Cramped: all in one scroll area), then `StageTab` tabs (Venue, Screens,
  Projectors, Viewpoints, Displays; `StageShared::tab`, for the run; each a `settings::STAGE_*`
  `Section`, its label noted by `settings::note_heading`) and only the chosen tab's content in a
  `ScrollArea::both` salted by tab (`tab_scroll`; sections drawn in `settings::untitled` frames).
  A new pick (`StageShared::tab_saw`, screens and projectors) opens its tab once. Test notes
  "3D stage ▸ view", "▸ view size", "▸ tab ▸ <label>", "▸ tab content". It edits the show directly
  as other pages do; `StageEdit` (`Action::Stage`, an edit
  of the show) for what a view asks; `Preset` (Flat, Curved, Jumbotron, AngledWall), `add_surface`
  (fed by `first_feed`), `feed_choices` (no display that shows the stage). A display is set to show
  the stage on Settings ▸ Displays: its *Shows* (`ui.rs::shared_picture_editor`) draws
  `stage_edit::StageItems::items` (`stage_choices`, `stage_source_words`; greyed with
  `Show::stage_source_refused`'s reason); `ShowPartOf` clears a `source`; the page's `sources_section`
  (the Displays tab, `settings::STAGE_DISPLAYS`) lists them, each a button to it there (`UiState::reveal_display`). Samples: *Use a sample
  venue* (`StageEdit::UseSample`, with the usual screens and viewpoints), *Export as .glb…*. Tests: `stage_render_tests.rs` (GPU: a four-colour picture
  the right way round on a screen and on a display showing the stage; the thread), `stage_live_tests.rs`
  (venue loading with a made OBJ; a display's picture drawn and not again while still),
  `ui/stage_view_tests.rs` (governor, pick, drag), `ui/stage_edit_tests.rs`. Tried headless under xvfb
  (lavapipe): the view, the page, a display showing the stage; never on a real GPU or display.
  Sample venues: `samples.rs` (pure) makes seven in code (`SampleVenue` Arena, Proscenium, Thrust,
  BlackBox, Club, Festival, Ballroom; `ALL`, `label`, lenient: an unknown name reads as BlackBox). In
  the show `Venue::sample` (`"sample": "Arena"`, `path` empty and unwritten); `load_venue` makes it
  instead of reading the path (`sample_venue`, through `load::Builder`, so the same `LoadedVenue`:
  a part per material, plain lit colours, brightness baked); `Venue::matrix` is the placement alone
  (metres, Y up); `needs_reload` compares `sample`. All: floor y = 0 (the pit to `lowest()`), stage
  towards -Z, audience +Z, origin per variant's doc. Pieces: `face` (winds to a hint, Newell normal,
  flat normals, no zero-area halves), `cuboid`, `block`, `prism`, `bar`, and seating as a stepped
  `Rake` swept along a `Path` (rounded rectangle, U, fan, straight). `screens(kind)` are
  `StarterScreen`s (name, placement, shape) added unfed by `Show::add_sample_screens` (ids from
  `alloc_id`; follows the venue's position and yaw, not pitch or roll); `viewpoints(kind)` and
  `Stage3d::add_sample_viewpoints` (by the venue's matrix, once per name). Tests in
  `samples/tests.rs` (budget, size, winding, screens inside, facing and seen from the first viewpoint
  by a ray test); the ignored `draw_the_samples` rasterises each into `NEWQ_SAMPLE_PICTURES`.
  `glb.rs` (pure) writes parts as a .glb (mesh, node and `baseColorFactor` material per part;
  `samples::sample_glb`), read back through `load_venue` part for part in a test (so each sample's
  materials have colours of their own). Not offered in the UI yet.
  Projectors (steps P1 and P2 of `.claude/notes/projection-plan.md`). `stage3d/projector.rs`:
  `Stage3d::projectors` (`Projector`: `ProjectorId` from `alloc_id`, in `load`'s next-id guard, and
  `Show::number_projectors` after it for a missing or doubled id; `Lens { throw, zoom, shift, aspect, gamma }`,
  `lumens`, `display`, `resolution`, `model`; every field but `id` defaulted and unwritten at it, and
  `#[serde(flatten)] extra` on both keeps a later NewQ's fields; read through clamping getters, `Lens::zoom`
  sorted and finite). Conventions in its header: the lens looks down its own -Z, throw = distance / width,
  shift a share of the picture (0.5 up: the bottom edge on the axis). The throw calculator: `frustum`,
  `picture_at`, `distance_for`, `ray(u, v)`, `in_picture`, `camera` (the look-through `Camera`), `aim_at`
  (the picture's middle, not the axis, onto a point; roll kept), `fit_to` (square on, the box round the
  shape, a `rear` screen from behind), `throw_for`, `on_flat` (corners, `fills` by polygon clipping,
  `spill`), `pixel_size_at`, `footprint` (rays `FOOTPRINT_INSET` inside the edge) and `cone`;
  `LensPreset` (plain-word lenses, `for_throw`), `BRIGHTNESS`, `RESOLUTIONS`. `Show::add_projector`,
  `projector_display_refused` (sub display, shows the stage, taken), `sanitize_projectors` (in
  `sanitize_stage`), `forget_missing_outputs` clears a gone display. `stage3d/light.rs` (pure): lux by the
  inverse square law and the two cosines (`illuminance`, `Facing`), `luminance` (lux × gain / π),
  `lit_by` (shadow test by `pick`). `Surface::gain`/`rear` (unwritten at 1/false). `Stage3d::scene` puts
  a lit `projector_body` (wholly behind the lens) per shown projector after the screens:
  `projectors_from`, `part_projector`; `part_surface` stops before them. `Part::catch` (`Catch { gain,
  front_only }`: a screen's gain and side for the light; the venue's default). `Scene::throws` is filled
  only in `stage_live`'s `lit_scene`. UI: `src/ui/stage_projectors.rs` (`section_ui`, the Projectors tab of Settings ▸ 3D
  stage, `CORNER_PIN_WORDS`; `add_aimed_at`; rows with `readout_words`, *Fit to a screen*, `which_lens`;
  "My projectors" in `my-projectors.json` in the log folder, `ProjectorsUi::library_dir` for tests);
  `ProjectorsUi` (`StageShared::projectors`) runs a `projector-sums` worker (latest wins; footprints and
  the light under the pointer, `ask_here`/`Here`, shown only in the view that asked, `here_in`; `waiting` makes a view repaint) so no venue ray test is
  on the main thread; `view_lines` gives each `ViewRequest` its lines (cached by key). `stage_view`:
  bodies picked by click, `StageViewState::through` (*Viewpoint ▸ Through …*; drag, wheel, double-click
  or Esc leave to an orbit from the lens), `letterbox`. Tests: `projector_tests.rs`, `light_tests.rs`,
  `render3d/tests.rs` (lines, cone and outline, look-through), `ui/stage_projectors_tests.rs` (mouse:
  add aimed, point at, which lens, keep; the worker; pick and look through); the ignored
  `write_a_show_with_two_projectors` (`NEWQ_PROJECTOR_SHOW`) makes a show to try by hand. Tried
  headless under xvfb (lavapipe) with the proscenium sample and two projectors; never a real GPU,
  projector, light meter or room.
  The light (P2): `StageViewState::light`/`light_view` (`render3d::LightView` Picture/Brightness/Overlap/
  PixelSize)/`auto_white`/`white_nits`, view state only (not the show, not saved); *Light* in the view's
  bar when the show has projectors, `light_bar` (Show menu `LIGHT_VIEWS`, *Auto exposure* =
  `stage_projectors::auto_white`, rounded to whole nits since the slider rounds), `legend`/`draw_legend`,
  `light_notices` (refused GPU, more than `MAX_THROWS`). `light.rs` adds `MAX_THROWS` (16), `throw_of`
  (matrix straight from `Projector::frustum`, not through `Camera`, whose angle is clamped), `throw_uv`/
  `throw_lux` (the shader's sum on the CPU, tests compare), `band` with `BRIGHTNESS_STEPS`/
  `PIXEL_STEPS_MM`/`SCALE`/`OVERLAP` (the shader is given them), `auto_white`, `ROOM_LIGHT`. App:
  `app.rs::projector_throws` (only when a request has its light on; shape by `stage_projectors::shape_of`,
  as the lines) and `throw_picture` (the display's group with `warp = pin`, its sub displays by
  `corner_pin(area)`, `blend.clamped()`; None for a display that shows the stage; a mapped projector's by
  `mapped_throw`: its own group shows its `MapUse::Preview` frame's target, asked for at `throw_size(1.0)` by
  `App::lens_maps(gpu, light)`, with `ThrowPicture::mapped` set and slots made for `MapOwner::Throw(n)`,
  `n` its place among the throws; none until the map is made; those canvases stay preview work) ->
  `StageLive::send(.., projectors: &[ProjectorThrow], ..)` -> `light_up` (`lit_scene` made again only on
  `lit_key`; a key of the pictures, `groups_key`, xored into a lit view's signature, so a blend width or a
  still redraws it) -> `ThrowJob`s only in a job with a lit view, `throw_size(lit scale)` (960 wide 16:9,
  the governor's scale). `stage_render`: `Throws` (an `Rgba8Unorm` array of `layers_for` layers, a D2 view per layer),
  each throw composited through `Slot::Stage` with its own `BlendPass` (set, composite, submit, one at a
  time) after the displays' views (`draw_throws`), `StageJob::merged` keeps newer throws by layer; `render_lit` gets the array for a lit view. A
  display that shows the stage is drawn unlit. Tests: `light_tests.rs`, `render3d/lit.rs` (packing,
  `box_meets`, naga writes HLSL 5.1/6.0 and MSL: naga is a dev-dependency), `render3d/tests.rs` (four
  colours the right way round front and rear, a box's shadow and no acne, two throws add and match
  `throw_lux`, the three colour views, a refused shader still draws, an LED wall keeps its picture),
  `stage_render_tests.rs` (blend on the throw's layer, thrown the right way round, a blended pair's
  overlap as bright as either alone in light), `light_tests` (every screen shape's normals out of its
  CCW front, which `fs_lit`'s side relies on), `stage_live_tests.rs`
  (`blended_pair_show`, the ignored `write_the_lights_demonstration_show` with `NEWQ_DEMO_SHOW`; what a
  window sends, `light_up`, only a lit view lit), `ui/stage_view_tests.rs` (`Driven`: Light and the views
  by mouse, notices, legends). Tried headless under xvfb (lavapipe); never a real GPU, Mac, Windows or
  projector.
  Lens maps (mapping plan 4.1, round 1 agent A; the drawer and the output path are `mapped.rs`,
  `compositor-and-displays.md`). `stage3d/lensmap.rs` (pure): `still_scene` (the views' scene without
  the projectors' bodies, `projectors_from`, and without any screen `Show::movable` names), `still_key`
  (each part's mesh key, transform, output and region, lit, side), `map_key` (still key, placement,
  lens, aspect, size, depth: never `Projector::fine`/`line_up`, nothing a cue changes),
  `lens_matrix`/`tile_matrix` (the light's `throw_of` lens; a tile's part of its frustum),
  `feeds_seen` (fed screens whose box meets the lens, `lit::box_meets`, scene order, at most
  `MAX_FEEDS`; past them a screen is only in the way), `part_feed`, `SCREEN_SLACK` (a fed screen wins
  up to 0.1% of its distance behind anything else: a screen on a wall), a front screen
  (`Catch::front_only`) met from behind shows nothing; `reference`/`reference_with(.., aspect)`: a ray
  through each pixel's middle (`Projector::ray`), `pick` among fed screens and among the rest, the
  hit's uv by barycentrics through `part_region`. `render3d/bake.rs` + `bake.wgsl` (its own module,
  after `mapped::WGSL_UNPACK`; never `fs_part`/`fs_lit`): `Renderer::bake(gpu, &Bake { scene,
  projector, aspect, size, key }) -> Result<LensMap, String>`, the renderer's meshes
  (`ensure_mesh`), one pipeline (fed screens write packed place and how, everything else "none";
  reversed depth, `Greater`; fed screens' clip z pushed by `SCREEN_SLACK`) into twice-size scratch,
  then `fs_resolve` (majority feed of the four samples, the average of their places, their share as
  coverage) into `LensMap::texture`s; in tiles of `TILE` (1024, at most half the card's largest
  texture; `bake_in_tiles` in tests), a `Gpu::submit` each; inside validation, internal and
  out-of-memory scopes; `BakeKit` made through `checked`, a refusal sets `bake_refused` for good
  (`refuse_bake` in tests). Memory: 8 bytes a map pixel (17.6 MiB at 1920×1200, 63 MiB at 4K), and
  while baking at most 48 MiB of scratch, let go after. `stage_render`: `MapJob { projector, aspect,
  size, key, scene, output }` in `StageJob::maps` (`merged` keeps the newer of a projector and size),
  output maps baked first of all, preview maps after the previews; each `Baked` pushed at once to the
  `BakedSlot` given by `StageThread::spawn_with` (`StageDrawer::baked_into`); counted
  (`maps_baked`, `maps_refused`). `stage_live`: `lens_map(projector, size, use_)` (aspect
  `Projector::aspect(size)`, or its own pixels' for `Preview`) and `lens_map_shaped(.., aspect, ..)`:
  the call is the ask (`MapEntry` by projector, size and shape, `MapAt`: `want`, `in_flight`,
  `refused`, `asked_at`, let go after `MAP_KEPT`; a `give_lens_map` map is asked for as any other and
  never baked), None until the first map, the old map until the new lands; a refusal landing is said
  once from `begin` (`Said::Problem`, "stays black"); `begin` makes
  `still`/`still_key` with the scene; the scene's key is `stage_key_of` (`shape_key` with fine and
  line-up cleared; `stage_seen` kept when only those changed); `send` -> `maps_due` (output maps
  always, preview maps only with a lit request this pass and not while `displays_behind`; a due map
  keeps `wanted_at` and starts the thread, an up-to-date one doesn't), `in_flight` cleared when the
  thread is found stopped; `take_baked` in `begin`'s asks, `send` and `landed` (a map landing makes
  `landed` true); `feeds_output` (`feeds_of_outputs`: the canvases a window's or stream's map's
  projector sees, the whole pictures and sub displays, from the ask on); `forget_device` clears the
  maps and the slot. Not yet: `depth` (round 3), the 3D view's light through a map (round 2), the
  app's calls (agent B). Tests: `stage3d/lensmap_tests.rs` (pure), `render3d/bake_tests.rs` (lavapipe,
  64×36, against the reference away from edges: feed exact, coverage 1, place within 3e-5 plus 2% of
  a pixel's step; flat, curved both ways, angled wall, jumbotron, a box in the way, a screen on a
  wall, front and rear, two canvases, tiles of 10; a refused bake; naga HLSL 5.1/6.0 and MSL),
  `stage_render_map_tests.rs`, `stage_live_map_tests.rs` (thread started for a bake and the map
  outliving the idle release; a still scene and a fine-tune or line-up bake nothing again; a moved
  projector re-bakes its own; a preview map waits for a lit view; a lost device; a venue landing
  later). Lavapipe only; never a real GPU or projector.
  Round 2 (agent C): **the bake agrees with the model.** A map's canvases are
  `lensmap::feeds_for(show, p)` = `Show::mapped_feeds(p).used` (what the projector's row says it
  maps), worked out by `StageLive::begin` with the scene into `map_feeds` (by projector), carried
  in `MapJob::feeds`/`Bake::feeds`, hashed into `map_key` (which hashes
  `Projector::without_tuning()` whole, so a renamed or redisplayed projector re-bakes), and used
  by `feeds_output`; `feeds_seen` is gone; `reference`/`reference_with` take the feeds. An LED
  screen (`Catch::led`, set from `Show::kind_of` in `Stage3d::scene`) is unfed in `still_scene`
  (only in the way) and never `lit::reached` (keeps its picture in the light). Not covered: a
  screen the window's or stream's frustum meets but `reaches_screen` (the projector's own
  `resolution` shape) doesn't is in the way, black through that projector.
  **A mapped projector in the light**: `ThrowJob::mapped: Option<MappedFrame>` (from
  `ThrowPicture::mapped`, which `app.rs::throw_picture` fills with the `MapUse::Preview` map at
  the throw's size); `draw_throws` runs `mapped::draw_mapped` (`StageDrawer::mapped`, made at the
  first, `MapOwner::Throw(layer)`, frame 0) and submits its buffers with that throw's composite;
  `light_up` keys the lit view on the frame's map stamp and its canvases' layers (stamps
  included) and makes their `Slot::Map`s on the main thread. Tests: `stage_render_mapped_tests.rs`
  (the round trip on lavapipe: a gradient laid straight on a concave curved screen against the
  same content mapped and thrown back, worked out as (mapped - black) / (white - black) through
  the projector's gamma, where the white throw is bright five pixels round: mean 0.003, 95th
  percentile 0.006, worst 0.009 in display values, lines 0.01/0.02/0.05; the content thrown
  unmapped is 0.041, so the test tells a map from none; a plain throw makes no drawer),
  `stage_live_map_tests.rs::a_baked_maps_canvases_are_the_ones_the_model_says_it_maps` (an LED
  screen showing a canvas, five canvases, a 4:3 window), `lensmap_tests` (LED in the way, feeds),
  `render3d/tests.rs::an_led_screen_in_a_beam_keeps_its_own_picture`. End to end:
  `stage_live_e2e_tests.rs` (ignored; `NEWQ_MAPPED_E2E`) and `scripts/mapped_e2e.sh`: a known
  picture on a canvas, `soak::mapped_stage` (two mapped projectors on one curved screen in the
  Proscenium sample), the left projector's display and the canvas recorded with
  `StreamKind::Record`, the real app run under Xvfb, a late frame of each against
  `lensmap::reference` at the recording's size (the canvas's recording is the codec's floor).
  The fine-tune's editor is `ui.rs::fine_tune_editor` (below, previews-and-ui).
  Round 3 (agent C; mapping plan 4.2; tried only in simulation): **movable screens.** The still
  scene leaves out `Show::movable_screens()` (`lensmap::still_scene_of`, the set worked out once);
  `StageLive::begin` keeps `movable_key` (`movable_key_of`: the set and every
  `Show::screen_places`) and makes `still`, `still_key` and `map_feeds` again when it changes,
  without a new view scene (`scene_key` untouched), so adding a screen cue re-bakes once and a GO
  never does; `depth_wanted` (any movable) goes into `map_key`, `MapJob::depth` and `Bake::depth`.
  `Show::mapped_feeds` (projector.rs) works a screen's reach out where it rests
  (`Show::resting_boxes`: home and each cue place), and a movable screen's canvas is in its map's
  `feeds` (drawn live through it); its kind (`kind_of`) is still worked out at home only (the
  scene's key has no cues), so a worked-out screen no beam reaches at home is LED: choose its
  kind. **The depth picture** (`mapped.rs`'s header packing):
  Euclidean metres from the lens (`length(world - eye)`, as `pick`'s distance) to the nearest
  still thing of any kind, over `lensmap::DEPTH_RANGE` (0 to 4 × `THROW_FAR`, about half a
  millimetre a step, the same for every map), 1.0 (all 255) for nothing; `bake.wgsl`'s
  `fs_bake_depth`/`fs_resolve_depth` (the nearest of the four samples, unpacked and packed
  again), their pipelines (`DepthKit`, `bake_pipelines`, `Layouts`) made at the first depth bake
  inside `checked`; a card that refuses them gets maps without depth (said in the log). CPU
  reference `lensmap::reference_with_depth` (`pick` over every still part). **The views and the
  light follow**: `lensmap::screen_pieces` (each visible screen's parts and piece transforms, made
  with the scene), `moved_parts(pieces, engine.moved_screens())` and `with_moved`; `send` keeps
  `moved`/`moved_key` (folded into every view's signature, so a *Put at* with nothing playing
  redraws) and hands `StageJob::moved` (newest wins in `merged`); `StageDrawer::draw` draws each
  view with a copy of its scene's parts moved (the job's scene `Arc`, the lit scene and `lit_key`
  unchanged; shadows follow by `shadow_key`). Not moved: the page's pick (`shared.scene` is at
  home) and the projector lines. **The Screens tab**: a movable screen's *Now at* (`NOW_AT`,
  `screen_cue::place_words`, "(at home)") and *Put at ▸* (`PUT_AT`, `PUT_HOME`, then each cue by
  `cue_label`) push `Action::PutScreen` (not an edit; `Whereabouts::of` from `st.screens_now`).
  The same rows are in the Active panel (`stage_edit::active_screens`, called at the end of
  `ui::active_panel`), which Show mode doesn't grey: *Put at* in Show mode is there.
  Tests: `lensmap_tests` (`movable_show`; left out and its depth, a box in front; still key;
  `moved_parts` against a scene made there), `bake_tests::a_maps_depth_bakes_as_the_reference_
  works_it_out` (lavapipe, away from depth jumps, within half a neighbour's step and 1 mm), naga
  HLSL/MSL with the depth entries, `stage_live_tests::a_moving_screen_redraws_a_view_and_makes_no_
  new_scene`, `…a_screen_cue_added_makes_the_still_scene_again…`, `stage_live_map_tests::a_go_of_a_
  screen_cue_bakes_nothing` (`maps_baked` once for the edit, not for the GO), `ui/stage_edit_tests::
  a_movable_screen_says_where_it_is_now_and_is_put_at_its_places_by_mouse` (both interfaces,
  1280×760).

- `src/calib/`: the line-up solver (step P3 of `.claude/notes/projection-plan.md`, section 5.3). Pure
  f64, hand-written (no linear algebra crate, the owner's choice), `pub(crate)`, `#[allow(dead_code)]`
  on `mod calib` in `main.rs` until P5 wires it in. Conventions in `mod.rs`'s header: points in metres
  (`RoomPoint::world`) and **pixels** of the projector's picture (`RoomPoint::pixel`, (0, 0) its top-left
  corner, (W, H) its bottom-right, y down: `in_picture`'s `(u, v)` times `Problem::pixels`); the lens
  (`LensFit`) and pose (`Pose`, `Placement`'s yaw/pitch/roll in f64) as `projector.rs`'s; point numbers
  in words are index + 1, switched-off points counted. `model.rs` `project` is `in_picture` in f64
  (pinned by `the_projection_is_the_projectors_own` against `in_picture` and `ray`), `refine` is
  Levenberg-Marquardt on the error in pixels (central-difference Jacobian, a small turn in the lens's
  frame, Marquardt's diagonal damping, `MAX_ROUNDS`, no clock; a step putting a point behind the lens is
  refused), `spreads` the standard deviations for a pixel's error per point. `start.rs` the starting
  guesses: a flat set's homography, the 3x4 DLT (six or more, not flat; RQ split with `D = diag(1,-1,-1)`
  for the -Z lens and the downward v), a 64-direction ring of places facing the points (Horn; only
  when the others leave the points over a pixel out and there is no start or no linear guess); plus
  `Problem::start` (the placement now). `ray`/`project_pose` (f64, the solver's own sum and its inverse) let the camera alignment solve a camera as a projector and cast its rays; `Solution::lens_words` and `Note::words` are shared with it. `linalg.rs` 3-vectors, row-major 3x3s, `from_euler`/`to_euler`
  (straight up or down: roll 0, all yaw), cyclic Jacobi, Cholesky, `nearest_rotation` (Horn), `rq`.
  `solve(&Problem) -> Result<Solution, Refusal>`: checks first (`Refusal`: too few, no picture, not a
  number, same spot, same pixel, in a line, in a line in the picture, three of four flat points in a
  line, behind; after the fit, mirrored: a left-to-right flipped picture, over 5 px, not on a flat set), then the ladder, top down (`Rung`: Pose at 4, Throw at 6 not flat, Shift at 8 not flat, Aspect only
  when `Freedom::aspect`; a rung is kept only inside the lens's bounds and with each number's sd under
  2%, else a `Note` says why), each rung judged after 30 rounds, only the kept one refined on), then leave-one-out of the three
  points furthest off, with five or more points and one a pixel or more out (`Outlier`, named when it is
  3 px and five times the others' error off). `Solution::words`/`Refusal::words` are the operator's
  sentences; `placement()` and `lens_onto(&Lens, pixels)` apply it, `solved()` is what the show keeps.
  **One set of line-up types** (round 2's contract): the kept ones are the show's
  (`projector::{LineUp, LinePoint, Solved, Before, Rung}`; `calib` has no `LineUp`/`LinePoint`/`Rung` of
  its own, `calib::Rung` is the show's, ordered by `PartialOrd` with a later `Unknown(Value)` above or
  below none). The solver takes `RoomPoint`s (room metres); `to_room(stage, &LinePoint)` is the one way
  from a kept point (screen frame through the screen's `Placement`, as the scene places it) and
  `to_screen` the way back; `room_points`/`Problem::for_line_up` refuse a point on a screen that is
  gone (`Refusal::NoScreen`, a switched-off one is passed by). `projector::points_key` (FNV-1a of each
  kept point's `at`, screen, pixel and `on`, f32 bits, and the picture size) is the one fingerprint:
  `LineUp::points_key`/`is_current`, carried as `Problem::key` into `Solution::points_key`; worked out
  from the kept numbers, so another system's last bit leaves a line-up current. Where the screens (and the venue, for a point on the room) stood in the model is `projector::places_key` (serde bytes of their `placement` and `shape`), kept as `Solved::places_key` by `stage_lineup::done`; `LineUp::places_moved(stage)` says the model moved since (0, an older file, never does; a cue's move is engine state and never does). Every
  type is serde with defaults and lenient enums (`Unknown`). `project(placement, lens, pixels, world)` is the forward sum on the show's types
  (what the solver fits); `fit_rigid(from, to)` a rigid fit (Horn) for later. `Solution::capped`: the
  refinement hit `MAX_ROUNDS` (100; starts get 30). Deterministic on one computer; solve once and send the answer (another
  system's libm may differ in the last bit). Tests: `calib/tests.rs` (made-up projectors with
  `LensPreset`'s throws; exact data to 1e-6 m and rad; noise bounded by four of the solver's own sds).

- `src/render3d/`: the 3D stage's renderer (0.25.0 previz, `.claude/notes/stage3d-plan.md`; drawn on
  `stage_render`'s thread, `#![allow(dead_code)]` for what isn't used yet). `scene.rs` re-exports `stage3d::scene`'s neutral types (`Mesh`, `Paint`,
  `Part`, `Camera`, `Scene`); conventions: right-handed, Y up, metres, uv (0,0) the picture's
  top-left, `Paint::Output::region` (left, top, width, height) like `PartOf::area`, nothing culled.
  `Camera::shift`/`aspect` (a projector's lens): `frustum` (off-axis, letterboxed to the target's shape;
  `maths::frustum_reversed`), `picture_in`, `clip_to_near`; `project` and `ray` use the same frustum.
  `render_with_lines` draws `Line`s last, over everything (a `LineList` pipeline made through `checked`;
  `FrameStats::lines`), for a preview's projector cones: `ViewRequest`/`ViewJob::lines`, hashed into
  `stage_live::signature`; a display's job has none. `lit.rs` the light (P2; all optional, `checked`,
  which now pushes Validation and Internal scopes: a backend's shader compiler failing is Internal):
  `render_lit(.., throw_pictures: Option<&TextureView>)`, used when `Options::light` isn't Off and the
  scene has throws; a `LightKit` made at the first lit view (its own module `shader.wgsl` + `light.wgsl`,
  entry `fs_lit`, bind group 3: `LightsUniform` (vec4s only, 16 `ThrowUniform`s), the pictures array, a
  sampler, a `Depth32Float` shadow array (`SHADOW_SIDE` 1024, `SHADOW_SIDE_LOW` 512 below full
  scale, kept per side; `layers_for` the throws, a power of two up to 16, as the pictures' array) and a comparison sampler (`GreaterEqual`: reversed depth). Shadow maps by a
  depth-only pipeline over `vs_part` with the frame uniform's `view_proj` swapped per layer
  (`shadow_frames`), drawn only when `shadow_key` (every part's mesh and transform, the lens) changes
  (`FrameStats::shadows_drawn`); lookup pushed along the normal (`NORMAL_PUSH`) and taken `DEPTH_SLACK`
  nearer. An unlit part reaches the light only when `lit::reached` (`box_meets` on `GpuMesh::bounds`), else
  it keeps its picture (an LED wall); flags.z/w carry gain and side. A refusal sets `light_refused` (never
  tried again; `FrameStats::light_left_out`); `refuse_light` in tests uses a broken shader. `pick::Hit::normal` (towards the ray), `front`/`front_normal` (the CCW front: the light sums use a screen's own).
  `Renderer` (one per `Gpu`): `render(gpu, &Target{view, format, size}, scene, camera, outputs: &dyn
  Fn(OutputId) -> Option<&TextureView>, &Options) -> FrameStats` (draw calls, triangles, missing pictures)
  submits through `Gpu::submit` itself (its uniforms are written per call, so two renders can't share a
  submit). One uber-shader (`shader.wgsl`), colours in display values like the compositor's: lit = headlight
  from the eye + sky/ground ambient, Lambert in linear light, both faces, `lift` adds grey to dark colours;
  unlit = full brightness; a display with no picture is dark grey with an edge; optional grid (fragment-drawn
  1 m / 5 m lines) and axes; `venue_opacity` < 1 is the x-ray (lit parts drawn last, blended). Reversed Z
  (Depth32Float, clear 0, `Greater`). `Quality { msaa, scale }`: 4× where the adapter offers it for the
  format and depth (`samples_for`), a scale below 1 draws smaller and scales up (`blit.wgsl`); a preview
  passes its quality through `Quality::scaled_by(governor)` (multisampling off below 1), a 3D view that is a
  display's source doesn't; a frame not drawn is no call at all (the target keeps its picture); targets are
  kept per `Target::owner` (the view) and size, an owner's other sizes dropped on a resize, so the
  governor's steps don't churn and a resize makes no pile. `FrameStats` has `cpu_time` and `samples_shaded`. Meshes are
  kept by `mesh_key`, pictures by `key`, let go after `FORGET_AFTER` unused (looked over every `TIDY_EVERY`,
  2 s, while drawing) or at once by `keep_only` when the stage-render thread's scenes change; bad meshes
  (stray indices, no normals or uvs, NaNs) are mended or skipped; one bigger than the device's
  `max_buffer_size` is skipped and remembered (`too_big`, `limit_buffers` in tests). `camera.rs` (pure): `Camera::{sane, view, projection,
  project, ray}`, `Orbit` (`orbit`/`pan`/`dolly` from mouse deltas, `frame`/`frame_scene` zoom to fit,
  `from_camera`); `pick.rs` (pure): `pick(scene, ray, wanted)` -> `Hit { part, point, distance }`. GPU
  tests in `render3d/tests.rs` (lavapipe under `WGPU_BACKEND=vulkan`; `NEWQ_RENDER3D_PNG=<path>` writes the
  little stage of `a_little_stage_draws`). No real GPU or display tried.

- Mapping, round 1's model and words (`.claude/notes/mapping-plan.md` 4.1, 4.3, 8; tried only in
  simulation). Contract (B): `Projector::{mapped, fine, line_up}` with `LineUp`, `LinePoint` (`at`
  in the screen's own frame when `surface` is set), `Solved`, `Rung`, `Before`; `extra` on
  `Surface` and `Stage3d`; `Show::is_canvas` (a whole display, no monitor, no source, not a mapped
  projector's, that a screen shows: worked out, never stored), `mapped_projector`, `movable` (false
  until round 3). A `fine`/`line_up` this NewQ can't read is kept in `extra` under its own name by
  `ProjectorFile` (`Projector`'s serde is `from`/`into` it: a new field goes there too; the
  attributes on `Projector`'s own fields do nothing) and written back unchanged, and is no
  fine-tune or line-up here (a later `mapped` likewise: not mapped here; `LineUp::solved`/`before`
  are read strictly, so a later shape of either keeps the whole line-up as written); `Rung::Unknown(Value)` keeps a later rung. `Stage3d::shape_key` and
  `stage_projectors::free_display` (a new projector's display) passes over canvases while another
  display is free. `stage_projectors::key_of` hash `Projector::without_tuning` (no `fine`, no `line_up`), so a
  dragged point rebuilds no scene, map or footprint. The screen's kind: `Surface::kind:
  Option<SurfaceKind>` (`Projection`/`Led`, untagged `Unknown` kept; None, left out, is "works it
  out"), `rear` as before; `chosen_kind`/`choose_kind`, `KIND_CHOICES`, `ScreenKind {Front, Rear,
  Led}`; `Show::kind_of`/`screen_kind`: as chosen, else projection when any projector
  `reaches_screen` (the light's `lit::box_meets` on `Surface::boxes`, at rest, the projector's own
  `resolution`), else LED. Not yet used by the light (`lit::reached`) or the bake: round 1's A.
  `Show::mapped_feeds(projector)` -> `MappedFeeds { used, left_out, screens }`: the displays of the
  visible, known-shape, unmovable projection screens it reaches, in the screens' order, each once,
  at most `mapped::MAX_FEEDS` used (the rest left out: black through it, said on its row; the file
  is never changed for it). The rules: `mapped_refused` (`MappedRefused::NoDisplay`,
  `OnAScreen(screens)`; words in `stage_projectors::mapped_refusal_words`);
  `projector_display_refused` refuses a display a screen shows for a mapped projector;
  `stage_source_refused` gives `MAPPED_SHOWS_NO_STAGE`; `sanitize_stage` clears a screen fed by a
  mapped projector's display (the tick is kept); `feed_choices` and `first_feed` leave those
  displays out. `Show::add_canvas` ("Canvas N", no monitor, 1920 × 1080 picture),
  `new_canvas_for(surface)`, `screens_showing`, `canvases`. UI: the Screens tab's *Kind* row
  (`kind_row`, "Works it out: projection, front") and *Shows ▸ New canvas…* (`NEW_CANVAS`,
  `feed_rows` returns it, made after the loop); the Displays tab's `canvases_list`; the
  Projectors tab's *Mapped* tick (`mapped_rows`: greyed with the reason, *Give Screen 1 a new
  canvas, and map it*, "Maps Cyc onto Cyc screen.", the four-canvas warning,
  `ONE_FLAT_SCREEN_WORDS` for one flat screen, `MAPPED_WORDS`). Tests: `projector_tests.rs`
  (kind, defaults unwritten, feeds, rules, scene key, a later fine/line-up kept),
  `stage3d/tests.rs` (a later kind and field on a screen kept), and the mouse-driven
  `ui/stage_edit_tests.rs::a_canvas_is_added_a_screen_shows_it_and_a_mapped_projector_reads_as_one_everywhere`
  (both interfaces, 1280×760; `Win::see`, `press_add`).

- Moving screens, round 3's contract and the cue (agent A; tried only in simulation). What moves a
  screen is `CueKind::Screen` (`show-and-engine.md`); `Show::movable` is real (a screen cue names
  it) and `Show::movable_screens` answers for many at once (use it in loops, `still_scene`). Where
  screens are: `Engine::moved_screens()` -> `StageLive::send(.., projectors, screens, fresh)` (the
  app passes it) and `UiState::screens_now` (each frame, for the Screens tab's *Now at*; *Put at*
  is `Action::PutScreen(screen, place)`, places from `Show::screen_places`). `mapped::MovingScreen`
  is one per piece: `surface, mesh, mesh_key, matrix` (placement now times the piece's transform,
  as `Stage3d::scene`), `feed: Option<u8>` (0-based in `MappedFrame::feeds`, as
  `lensmap::part_feed`; None black but in the way), `region`, `front_only`. `LensMap::depth` was
  already there (round 1). `Show::kind_of` (worked out) judges a movable screen at home and at
  each of its `screen_places`: projection if any projector reaches it at one of them.

- Line-up on the page (mapping plan round 2, agent A; old plan 5.2; tried only in simulation).
  `src/ui/stage_lineup.rs`: `LineUpDraft` (`UiState::line_up`, the contract's) and the panes'
  own state `Panes` (`ProjectorsUi::lineup`: the last `Solve`, `solves` counted for tests, the
  left view's `orbit`, the drag, `want_focus`, `asking`, `offer`, `note`, `draft_dir` for tests).
  `row_buttons` (end of `stage_projectors::row`): *Line up…* (`LINE_UP`; a projector with a
  display asks first, `blanks_words`, *Line it up* / *Not now*), *Back to before line-up* while
  the placement or lens differs from `LineUp::before`, the last line-up in words. `start` (refused
  by `refused`: `SHOW_MODE_WORDS`, `LOCKED_WORDS` on a follower, `TEST_WORDS`): a new random
  session, the stored points carried on (scaled, with a note, when the picture's size changed),
  `before` = the line-up's own or where it stands. `stage_edit::page` calls `tend` first (puts a
  draft away, kept in its file and offered, in Show mode, on a follower, in Test Mode, when its
  projector or show is gone), then `panes` while there is a draft, else `offer` ("Carry on lining
  up Projector 1?", *Carry on* takes a new session, *Forget it*). `panes`: Done / Cancel / Back /
  *Its picture, dimmed* (`Under`), `link_words` and the refusal as warnings, `PANES_HINT` (only on
  a page 420 pt high or more; else the heading's hover), the two panes, the solve's words, the
  points' grid (number, screen, pixel, error, *On*, *Remove*). Left (`model_pane`): its own governed
  3D view `LINEUP_VIEW` (`PreviewId::Other("stage-lineup", 0)`: `preview_budget`, `in_sight`,
  `requests`, no lines) through the lens at the show's placement (`model_camera`; drag orbits, the
  wheel's own events (not a page's smooth scroll) dolly, double-click back), the lens frame
  letterboxed, every screen corner a dot, the points; a click (`click_model`) picks a point within
  `PICK_PT` or drops one on a screen (`render3d::pick` over the unlit parts before the projectors:
  screens only, no venue ray test on the main thread, so no venue corners), snapped to `corners`
  (each piece's mesh corners in the screen's own frame, a shared one once) within `SNAP_PT` unless
  Alt, kept by `LinePoint::on_screen` (`calib::to_screen` when free); it starts at `first_pixel`
  (the last answer's projection, else the show's; a hair off the picture clamped, far off the
  middle). Right (`picture_pane`): the picture's shape (`picture_rect`), the outline, the marks;
  drag a mark (offset kept), click to pick; the pane takes keyboard focus (`request_focus`, a focus
  lock filter for the arrows), so `ui.rs::keyboard` sees `egui_wants_keyboard_input` and leaves the
  arrows (and Space/GO, hotkeys) alone while it has it; `arrows` reads them (1, Shift 10, Alt 0.1;
  repeats count). `solve_if_due` solves only when `solve_key` changes (points key, pixels, the
  projector's placement, lens and resolution, the used screens' placement and shape), from the
  last answer's pose (`Problem::start`) with the lens as entered; `wrong_side`: every point on one
  flat screen and the answer on the side it isn't lit from (`Show::kind_of`: behind a front or LED
  one, in front of a rear one) is `Refusal::Mirrored`. The outline (`outline`: each visible
  screen's mesh boundary, chained, through `calib::project`, cut behind the lens, at most
  `MAX_OUTLINE_PIECES`; empty on a refusal) is set with `outline_rev` counted when it changes.
  *Done* (`done`): `end_burst`, placement and `lens_onto`, the `LineUp` kept (its `extra` and first
  `before` kept, `solved()`), observe, `end_burst`: one undo step. The camera alignment (`align::place`, compositor-and-displays.md "Camera alignment, 3D") writes the same placement and lens, `before` if none, and `solved` with `Solved::from_camera` (points used; unwritten at 0; the row then says "Placed by the camera alignment"), keeping the hand points; it keeps its camera in `Stage3d::camera` (`projector::KeptCamera`: `Known(AlignCamera)` (points, pixels, placement, lens, `extra`) or `Kept(Value)`, one this NewQ can't read kept whole as written; unwritten at None, left out of `shape_key`). *Back* (`back_to_before`):
  placement and lens exactly `before`, `solved` cleared, points kept. The draft file
  (`DRAFT_FILE`, `lineup-draft.json` in `net::node::node_dir`, `DraftFile` with the show's path
  and name) is written (tmp + rename) whenever the serialised draft changes and removed by Done,
  Cancel, Back and *Forget it*. `stage3d/lineup_overlay.rs` (pure, the projector's side): `sprite`
  (ring, number in a built-in 5x7 figure font, Active yellow with a cross, Off grey, straight
  alpha), `sprite_transform`, `outline_picture` (lines `OUTLINE_WIDTH` per 1080 rows, clipped
  Liang-Barsky before stepping). Tests: `ui/stage_lineup_tests.rs` (whole window by mouse and
  keys at 1280x760, both interfaces: four points on a flat screen to the true pose and one undo
  step; eight on an angled faceted wall with the rung named and a bad point named and switched
  off; Cancel and Back exact; Show mode refuses and puts away; the draft survives a restart; pure:
  arrows, corners, outline, mirrored, first pixel), `lineup_overlay` tests. Not yet: `tend` called
  each pass by the app (only the page calls it), a point on a screen that isn't at home (round 3).
- Screens made of a model (0.29, agent B; plan `.claude/notes/model-screens-plan.md` section 2;
  tried only in simulation). `SurfaceShape::Model { path, object, units, up, bounds, triangles }`:
  a reference, never the mesh; `path` kept relative on save and made absolute on load like the
  venue's (`Stage3d::model_paths_mut`, `Show::load`/`save`); `bounds` (its own frame, metres) and
  `triangles` written at import. `load.rs`: objects by name (`ModelObject`: glTF node name, else
  mesh name, else "Node N"; OBJ last `o`/`g`, `unnamed_object` before any; the same name is one
  object; glTF nodes met as 0.28 met them, the last root first and of each node its last child first, so a venue past `MAX_TRIANGLES` keeps the same triangles: `a_venues_parts_come_in_0_28s_order`), `Builder::add_object`, each `VenuePart::objects` ranges
  (`object_of(triangle)`, kept through `split_mesh` by `ranges_within`), `LoadedVenue::objects` and
  `hidden`, `load_venue_hiding` (objects left out, still listed; every object left out is an empty venue read, not a failure: `stage_live_model_tests::a_venue_whose_every_object_is_a_screen_is_read_empty_and_comes_back`), `read_model_file` -> `ModelFile`
  (per object one mesh, `mesh_of`, `object`; None is the whole file). `stage3d/model.rs` (pure):
  `file_to_screen` (up x units), `screen_bounds`, `rebound` (the row's units/up menus),
  `sane_bounds`/`stored_box` (finite, ordered, not the unwritten zeros, within 10 km: never
  clamped), `loaded_model` (pieces with `wrap: true`, cut at `MAX_SCREEN_TRIANGLES` = 200,000:
  `geometry::Piece::mesh` an `Arc<Mesh>` and `Piece::key` its content key worked out as read, so
  `surface_mesh` and a scene rebuild share them, never copy or key them again; `geometry::
  piece_count` counts without making them, for `pieces_past_the_limit` per projector row per
  frame: `model_tests::a_model_screens_pieces_are_shared_not_copied`; `LoadedModel::key`
  from the pieces' content keys), `ModelChecks` (`UvLayout` None/Overlaps by `uv_overlaps`, a
  128x128 grid of cell centres, UVs wrapped, more than 1% of covered cells twice; `uv_check` stops once more than 1% of the whole grid is twice, and tries at most `UV_CHECK_CELLS` cells, `NotChecked` in words past it), `ModelStatus`
  (Loading/Arriving/Failed/Read, `words`), `corners_of`/`corners_kept` (deduplicated to a mm,
  at most `MAX_CORNERS`, kept per model key on the thread), `venue_object_at` (a click's ray
  against every venue triangle: for a click only). `Surface::boxes` and `projector::surface_box`
  use the stored bounds for a model, so `kind_of`, `mapped_feeds` and resting places are the same
  read or not (tested). They are kept up to date with the file: `ModelChecks::size` is what import
  would write for the file as read, `size_changed` says when the stored box (to 1e-4 a metre) or
  triangles differ, or the box is missing or unusable; `ui::draw` calls `bring_sizes_up_to_date`
  where the show may be edited (`stage_edit::model_sizes_held` None: not Show mode, a follower or
  Test Mode), an ordinary show change that travels, taken into the undo history by
  `History::absorb` as no step (undoing past it would only write it again); where held, the row
  says `size_changed_words`, and the log says it once per screen and size (`UiState::
  model_sizes_said`, by `sizes_changed`): the Settings pane is inert in Show mode. Tests: `model_tests::a_model_files_changed_size_is_found_and_an_
  unchanged_one_is_not`, `stage_edit_tests::a_model_screens_changed_size_is_written_in_edit_mode_
  and_said_where_it_cant_be`. `Stage3d::venue_objects_taken` (object screens of the venue's own file,
  shown or not; none for a sample or a whole-file screen) and `model_keys`.
  `stage_live_models.rs` (`StageLive::models`): per file one `FileEntry` for all its screens' keys,
  read on a "model-load" thread through `locate` (`venue_file_list`, `stamp_of`), again when the
  keys change (no file kept between reads), when its files change on disk (a "model-watch" thread
  every `WATCH_EVERY`, two looks agreeing), or after a failure when `media_generation` moves;
  `Unread::Arriving` looks again at `ARRIVING_LOOK`; `busy` and `wake_at` fold into `venue_busy`
  and `wake_at`. `LoadedModels::key()` is in `begin`'s scene key. The venue's `reload_key` holds the
  hidden set (`VenueWant`): an object made a screen or given back reads the venue again at once
  (no `RELOAD_SETTLE`), the old venue drawn meanwhile. `StageShared` gains `models`,
  `model_status`, `venue_model`, `choosing_object`, `imports`. UI (`stage_edit.rs`): *+ Add a
  screen ▸ From the venue model…* (`venue_object_menu`: the objects not taken, *Pick it in the 3D
  view* sets `choosing_object` and `stage_view`'s next click picks by `venue_object_at`) ->
  `StageEdit::VenueObject` (`venue_object_screen`: the venue's placement, units and up);
  *From a model file…* -> `DialogFor::ScreenModel` -> `StageEdit::ModelFile` (read on a
  "model-import" thread, `import_model_file`; `take_imports` in `ui::draw` turns it into
  `ModelScreen` or `ModelRefused`); `add_model_screen`; the row's *Its file* (units, up, triangles)
  and *Its model* words; the tab warns past `WARN_ALL_TRIANGLES` together. `stage_lineup`:
  `corners(shape, models)` and `outline(stage, models, ..)` (the boundary joined through a map, not
  a search). `glb::write` writes UVs when a part has any. Tests: `load_tests.rs` (objects in a glb,
  names by rule, OBJ), `model_tests.rs`, `model_bake_tests.rs` (lavapipe: a mapped projector's
  bake on a model screen against `lensmap::reference_with`, its layout wrapped, and a seam: swapped
  halves and a wrapped edge leave no mid-picture line; `bake.wgsl`'s `bake_at` marks a model's (and a thrown part's)
  samples with blue 0.5 in the big map and `resolve_at` then averages only the side of a jump
  most samples are on, apart by at most `max(0.05, 8 x the nearest two)`; every other screen
  resolves byte for byte as 0.28), `stage_live_model_tests.rs` (late, changed on disk, venue object out and back,
  a map baked again once when the model lands), `stage_edit_tests.rs` (by mouse, both interfaces;
  `UiState::dialogs_asked` writes a file dialog down instead of showing it). The Media manager
  lists, relinks and copies a model screen's file (`relink.rs`, in `media-and-streams.md`); a
  venue object's screen follows the venue. Imports in flight carry the `show_epoch` they were asked
  in (`StageShared::imports`), and `take_imports` drops one for a show since closed.
  End to end (plan decision 6): `stage_live_model_e2e_tests.rs` (lavapipe): a show with two
  screens of .glb files written by `glb::write` beside it (one with UVs on a display each its part,
  one without on a canvas laid out from the seat the mapped projector stands at) and a screen cue,
  saved and opened by `Show::load` (paths relative), `StageLive` reading the models and baking;
  the card's map against `reference_with(live.still)` (`model::bake_tests::agree`: feed exact,
  place within 3e-5 + 5% of a pixel's step away from edges), the reference against the room (the
  UV screen's place by its plane within 1e-3, the laid-out screen's place the seat's own pixel
  within 2e-4), then the moved screen drawn live over the baked map (with depth) at home and where
  the engine's cue (`Engine::tick`, the test's clock) left it, against `reference` of it standing
  there (`mapped::live_tests::agree`, 3 steps); a GO bakes nothing. Run with each screen the moved
  one. A follower's late model through the real store: `net/store/tests.rs::a_model_screens_file_
  reaches_a_follower_late_…` (a `StoreFinder` with no puller is "on its way"; the kind and the map's
  canvases the primary's before it lands, read from the store's objects and baked once after).
  Test Mode's full check draws a screen made of a model (`testmode.md`).

- Laid out from a seat (0.29, agent A; `.claude/notes/model-screens-plan.md` section 1; tried
  only in simulation). **The contract** (commit 60c0beb, shared with agent B's model screens):
  `OutputConfig::layout` (`stage3d::layout::CanvasLayout`: `EachItsPart` default and unwritten,
  `FromSeat { eye, target, fov_deg }`, `Across { eye, target, width }`, untagged `Other(Kept)`
  drawn as each its part) and `OutputConfig::extra` (flatten; `migrate_legacy` clears it for a
  version-1 file, whose `fullscreen` is retired); `SurfaceShape::Model` (B's); `LoadedModels`
  passed into `scene`/`light_scene`/`surface_mesh`/`screen_pieces` as the venue is
  (`LoadedModels::none()` until B's cache); `Part::surface` (which screen a part is; used by
  `part_surface`, `still_scene_of`, `screen_pieces`, `stage_projectors::part_kinds`, never a
  count of pieces); `scene::CanvasFrom` (`Uv { region, wrap }` / `Throw { matrix }`, `sane`,
  `hash_into`) on `Paint::Output` and `MovingScreen` (`lensmap::part_canvas` replaced
  `part_region`); `geometry::Piece::wrap` (a model's UVs: `fract`, NaN 0, no edge fade).
  **The throw's one definition**: `layout::throw_matrix(layout, aspect)` (world to canvas with w,
  column-major: `(u w, v w, depth, w)`; in the throw where depth > 0, w > 0 and u, v in 0..1, u
  right, v down; a seat's w is the depth along its aim, across w = 1; Y up, straight up or down
  the picture's top towards -Z looking down; a seat that can't throw (eye at aim, not numbers) is
  `NOTHING`, all black; fov brought within `FOV_RANGE` 5..150 as a viewpoint's camera, width by
  `geometry::size`), `thrown(m, p)` (the shaders' sum on the CPU), `wrap`;
  `Show::canvas_size` (picture or 1920 × 1080) and `Show::canvas_throw(output)` (Some only for a
  canvas, `is_canvas`, laid out). `Stage3d::scene` gives every piece of a screen showing a
  laid-out canvas `CanvasFrom::Throw` (the screen's region set aside). Used per fragment from the
  world position, never from interpolated UVs: `render3d/shader.wgsl` `base` (`Part::canvas.x`
  0 uv, 1 wrapped, 2 thrown; `throw_m`; the uv path's expression unchanged), so the light
  (`fs_lit` calls `base`) follows; `bake.wgsl` (`flags.z`, `throw_m`; outside the throw is
  `nothing()`, black and still in the way); `mapped_live.rs` (`LivePiece::mode`/`throw_m`, from
  where the piece is this frame; `fade` only for a one-piece screen in mode 0); `lensmap::
  place_on` (the reference, the hit point through the throw); `render3d::canvas_mode` packs it
  for all three. Keys: `still_key` hashes the `CanvasFrom`; `StageLive::begin`'s scene key has each display's `within` (a sub display is no canvas; a show replaced whole can change it: `a_laid_out_canvas_made_a_sub_display_makes_the_scene_again`) and adds
  each laid-out output's layout, monitor and `canvas_size` (a change re-bakes once; a GO never).
  The pointer read-outs read no screen's picture (nothing to change). UI: `ui/canvas_layout.rs`
  `rows` under a canvas's `stage_role_lines` (*Laid out* menu, *Seat*/*Looking at*/*Field of
  view* or *From*/*Towards*/*Width*, *From viewpoint ▸* a copy, the words `ONE_SEAT_WORDS`,
  `ACROSS_WORDS`, `EACH_WORDS`, `LATER_WORDS`; notes "Displays ▸ <canvas> ▸ Laid out[ ▸ …]",
  "… ▸ From viewpoint[ ▸ name]"); the Screens tab's feed row says `stage_edit::
  part_set_aside_words` instead of *Only part of the picture* (the region kept). `mapped::live::
  pieces_past_the_limit`/`pieces_past_words`: the live pass's `MAX_PIECES` said on a mapped
  projector's row (`LoadedModels::none()` there for now). Tests: `stage3d/layout_tests.rs`
  (serde both ways, a later layout and display field kept, the throw against a viewpoint's
  camera, across, degenerate seats; `seat_show`: one canvas on two flat screens at different
  depths and a curved one, met from the seat, the reference's place equal to the seat's pixel
  everywhere and at the screens' meeting edges, at home and with one moved, within 2e-4;
  across against the room's x and y), `render3d/tests.rs` (the 3D view from the seat is the
  canvas within 2 steps of 255, edges where screens meet included; behind the seat black; each
  its part byte for byte against 0.28's shader, kept in `render3d/before_0_29/`),
  `bake_tests.rs` (the bake against the reference from the seat, within 2e-4 of each pixel's
  middle, from elsewhere away from where screens meet, across; each its part byte for byte
  against 0.28's bake shader), `mapped_live_tests.rs` (a moved screen of a laid-out canvas live
  against the reference, within 3 steps, from the seat and elsewhere; the piece limit's words),
  `stage_live_map_tests::changing_a_canvas_layout_bakes_once_and_a_go_bakes_nothing`,
  `ui/stage_edit_tests::a_canvas_is_laid_out_from_a_seat_by_mouse_…` (both interfaces,
  1280×760); `bake_tests::a_models_uvs_past_the_picture_bake_wrapped` (a made-up fed part,
  `wrap`, against the reference away from the seams); `mapped_live_tests::moving_screens_each_
  their_part_draw_exactly_as_before` (0.28's live shader, `LiveKit::with_source`). The wrapped
  mode is not drawn in a test in the 3D view or the live pass, nor the lit view with a thrown
  screen. The bake's resolve keeps to one side of a jump for a model's layout and a thrown
  part alike (both marked blue 0.5 by `bake_at`; mode 0 resolves as 0.28):
  `bake_tests::a_silhouette_between_two_thrown_screens_bakes_no_line_of_the_wrong_part`. Lavapipe only; never a real
  projector, seat or room.

- Object audio's speakers (`AudioOutputConfig::speakers`, stage coordinates) are drawn in the 3D
  view as 30 cm wire boxes added to the view's `lines` (`stage_view::with_speakers`), so they come
  with the governed picture; nothing when none is placed.
  **16-bit displays** (`deep.rs`, `compositor-and-displays.md`): a display that shows the stage
  and is seen on a 16-bit display (`Show::decodes_deep(source)`) gets an `Rgba16Float` target
  (`StageLive::output_layer_at`, `target(.., deep)`, remade when that changes), and
  `stage_render` draws the view at the target's format. **Feeds at 16 bits (0.38)**:
  `FeedJob::deep`, set by `stage_live` from what it keeps (`StageLive::feeds_deep`: a display that
  shows the stage has a 16-bit target, `ViewKey::Output`), not from one job's views, so a job of
  previews alone (someone orbiting a 3D view) leaves the feeds' format alone; `StageJob::merged`
  ORs the two jobs' `deep` (a 16-bit display's view is never drawn from an 8-bit feed); `StageDrawer` makes the feed
  `deep::DEEP` (`Feed::format`, made again when it changes) and composites it with a second
  compositor pipeline made at the first 16-bit feed (`deep_compositor`); 8-bit shows draw exactly
  the 0.37 feeds. The picture behind the feed is decoded deep too: `Show::decodes_deep` is true
  for a display (canvas or not, and its sub displays) whose whole picture a visible screen shows
  while a 16-bit display with a monitor shows the stage. A display's own stage target follows
  `Show::drawn_deep` (its own window's precision, without the feeds' clause), so an 8-bit display
  that shows the stage and is also a screen's feed keeps an 8-bit target. Previews drawn in the same job sample the 16-bit
  feeds (no cost to the governor beyond the bigger texture). The throws (previews' light) and
  mapped projectors' bakes stay `FORMAT`. Tests:
  `stage_live_tests::a_16_bit_display_that_shows_the_stage_is_drawn_at_16_bits`,
  `stage_render_tests::a_16_bit_feed_carries_its_low_bits_to_a_16_bit_view` (a 256-level ramp
  inside 16 8-bit codes on a screen: 14 levels across the view from an 8-bit feed, many times that
  from a 16-bit one; run failing first),
  `show/precision_tests::a_canvas_on_a_screen_is_decoded_deep_when_a_16_bit_display_shows_the_stage`
  (a hidden screen counts for nothing: run failing first; `drawn_deep` of an 8-bit stage view
  that is a feed), `stage_live_tests::the_feeds_are_16_bit_while_a_16_bit_display_shows_the_stage_whatever_a_job_draws`,
  `stage_render_tests::merged_jobs_keep_a_feed_at_16_bits_if_either_asked` (run failing first).
  Lavapipe only.
