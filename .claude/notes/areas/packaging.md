# Packaging, signing and pins

Covers `.github/workflows/release.yml`, `scripts/package_release.sh`, `scripts/ffmpeg_pins.txt`, `scripts/mediamtx_pins.txt`, `assets/`, `build.rs`.

Moved word for word from the Layout section of `CLAUDE.md` (commit 2589061). Read this before
working in these files, and keep it true when the code changes. A heading that says "Part of"
is a piece of a longer entry that covered several areas.

See also: `network.md`'s "after the 0.24.4 review" block has the rule for a tagged build
(`NEWQ_REQUIRE_NOTARISED`); the cross-target clippy note is at the end of `testmode.md`'s `src/testmode/` entry.

- Mac signing: `release.yml` imports a Developer ID certificate into a temporary keychain when the
  secrets `MACOS_CERT_P12`, `MACOS_CERT_PASSWORD` (and, to notarise, `APPLE_API_KEY_P8`,
  `APPLE_API_KEY_ID`, `APPLE_API_ISSUER_ID`) exist; `package_release.sh` then signs ffmpeg, ffprobe
  and the app (hardened runtime, `assets/macos/entitlements.plist`), notarises with `notarytool`,
  staples and zips. Without the secrets it ad-hoc signs as before. A step's own `env` can't be used in
  its `if`, hence the `signing` step's outputs. Works: used for every release since 0.16.0 (signing,
  notarising and stapling took 83-94 s on 0.26.0 and 0.27.0, not the 30 minutes this once said).
  The whole Release workflow took 16-21 minutes on those two; the Mac job's time was its *Build* step,
  the Apple and Intel builds one after the other, which `release.yml` now builds as two parallel halves.
  When Apple's servers are down, dispatch `release.yml` itself with `tag` and `mac_unsigned: true`:
  the Mac download is ad-hoc signed and `scripts/release_notes.sh` (used by `prepare` and `publish`)
  puts the matching macOS paragraph on the page (`<!--mac-signed-->`/`<!--mac-adhoc-->` blocks in
  `.github/release_notes.md`). 0.24.2 was released that way.
- Windows signing: the `Sign newq.exe` step in `release.yml` runs only with the secrets
  `WINDOWS_CERT_PFX` and `WINDOWS_CERT_PASSWORD`. Untested, and a placeholder: new certificates
  are hardware-backed and can't be exported as a .pfx (SignPath or a cloud service is the way).

## Part of the `src/remote.rs` entry (a run of other files' notes): the logo

  `assets/logo/`: the logo (SVGs, PNGs, `newq.ico`, `newq.icns`, the raw 128 px
  window icon `src/branding.rs` embeds, and the 1280x640 GitHub social preview).
  Change the artwork in `scripts/make_logo_assets.py` and re-run it (it needs
  fontTools, node with playwright and ImageMagick; see its header), then commit
  what it writes. `build.rs` puts `newq.ico` in the Windows executable; the
  packaging script puts `newq.icns` in the Mac bundle and the icon and a
  `.desktop` file (`assets/linux/`) in the Linux download.

## Part of the `src/remote.rs` entry (a run of other files' notes): the bundled MediaMTX

  `scripts/mediamtx_pins.txt` pins the bundled version, its mirror release and SHA-256s; `package_release.sh::bundle_mediamtx`
  fetches it from this repository's mirror (a universal `lipo` binary on the Mac, signed with the others).

## CI and releases (moved from CLAUDE.md; CLAUDE.md keeps a short version)

### The workflows today (after 0.27.0)

CI (`ci.yml`) runs two jobs per system side by side: `tests (<os>)` (fmt, clippy, test media,
`cargo test`) and `self-test (<os>)` (`cargo run -- --self-test`, artifact `selftest-<OS>`), one
`check` job over os × part behind the `gate`. Both use rust-cache with `shared-key: newq-<OS>` and
`add-job-id-key: false` (only tests saves; `cache-on-failure`). `warm-cache.yml` fills that cache on
`main` (pushes touching Cargo.lock, Cargo.toml or the workflows, weekly, by hand), because a pull
request can only use caches from itself or `main`; its rust-cache settings, toolchain and
CARGO*/RUST*/CC* environment must match ci.yml's or nothing is found. It is its own workflow so
`check_main_ci.sh` never waits for it. `flaky-hunt.yml` runs the suite three times nightly on the
three systems with CI's environment; its job summary names each round's failures. `release.yml`
builds the Mac's halves in two `mac-half` jobs (uncached, `--locked`, one-day artifacts), and
`macos` joins them with lipo and signs, notarises and packages as before; `publish` needs `build`
and `macos`. To try `release.yml` without publishing: dispatch it on a branch with no `tag`
(`prepare` makes nothing, there is no `publish`, the packages are one-day artifacts; `mac_unsigned:
true` for ad-hoc signing), then check `lipo -info` shows `x86_64 arm64`. Locally,
`scripts/check.sh quick <filter>` (agents) and `scripts/check.sh full` (the integrator, once) are
the checks; `full` needs `scripts/make_test_media.sh` and a Vulkan driver (`mesa-vulkan-drivers`),
and runs cross clippy only when the change touches a .rs file with platform cfgs, Cargo.toml,
Cargo.lock or build.rs. `CHECK_CARGO_ARGS` passes extra cargo arguments. `scripts/gh_wait.sh --for
25m <cmd>` exits 4 with "still running" before a Monitor's 30-minute limit.

Zips are unpacked with `unpack_zip` in `package_release.sh` (unzip, else 7-Zip): GitHub's Windows
image dropped unzip in December 2026, which failed 0.44.0's Windows build after it was tagged, so
it shipped as 0.44.1. A tag that failed in `Release` can't be rebuilt with a fix (`release.yml`
checks the tag out, and sessions can't move tags): the fix ships as the next patch version.

### As it was before (kept word for word; the above wins where they differ)

- CI runs fmt, clippy, tests and the real-media tests on Ubuntu, Windows and
  macOS, once per change: on pull requests (a newer push cancels the older run)
  and on `main` after a merge. A rebase merge of a pull request that CI passed on
  has the same tree, so its `main` run skips the builds (the `gate` job) and still
  counts for `Cut release`; a merge after `main` moved on is tested in full.
  Slow steps are capped (`apt` once stalled for 40 minutes). A branch has no CI until it has a pull request. Changes
  that only touch `*.md` or `LICENSE-*` skip CI; `scripts/check_main_ci.sh` (used by
  `Cut release`) accepts such commits on top of a commit CI passed on. Occasionally the macOS runner never starts and the job is cancelled
  after 15 minutes with no steps run; that's not a failure of the change. Re-run it.
- Linux CI installs `mesa-vulkan-drivers` and sets `WGPU_BACKEND=vulkan` and `NEWQ_REQUIRE_GPU=1` (via
  `$GITHUB_ENV`, Linux only) for the tests and the self-test.
- **Releasing:** follow `.claude/skills/release/SKILL.md` (the whole sequence, the traps,
  and how to keep going without being poked). In short: bump `version` in `Cargo.toml` (and `Cargo.lock`) in a PR, merge,
  and wait for CI to pass on `main`. Then, as the repository owner, comment
  `/release vX.Y.Z dry-run` and then `/release vX.Y.Z` on any issue or PR. The
  `Cut release` workflow checks the tag against `Cargo.toml`, tags `main` and
  starts the `Release` workflow, which builds and publishes the downloads.
  (It can also be run from the Actions tab, or by the owner's token.)
  A suffix (`v0.3.0-rc1`) makes it a pre-release.
- **FFmpeg for Windows and Linux is pinned to one build** (`scripts/ffmpeg_pins.txt`):
  a dated BtbN build, copied into a release of this repo (`ffmpeg-<version>`,
  not a NewQ release) so it can't change or vanish upstream, and checked against
  its SHA-256 while packaging. Nothing moves it but a deliberate change: to get a
  newer FFmpeg, run `scripts/update_ffmpeg_pins.sh <BtbN autobuild tag>`, commit,
  merge, run the **Mirror FFmpeg** workflow (owner only), then a release dry run.
  NotchLC (Dec 2026): the pinned 9.0.2 builds have the `notchlc` decoder (Linux build run, NewQ's
  NotchLC tests pass on it with `NEWQ_FFMPEG_DIR`; Mac from its configure flags, not run). FFmpeg's
  master (9.2-dev) corrects its reading of partly transparent NotchLC pixels; every release up to
  9.1 has the old one (reviewed in `notchlc.c` at n6.1 to n9.1, release/9.0, release/9.1): no
  division by 7, and `alpha0`/`alpha1` unsigned, so a descending pair wraps and values can pass
  4095. Real files' soft edges are wrong with the pin. **Move the pin once a release carries
  master's `notchlc.c`** (master also widens chroma `c << 4 | c >> 4`, up to 15 codes off 9.0.2); NewQ's tests pass with both readings (`media-and-streams.md`,
  "NotchLC"). CI's FFmpeg (apt, Homebrew, Chocolatey) is a full build with FFmpeg's native
  decoders, which include `notchlc`: not checked on Windows or Mac.
- **MediaMTX is mirrored the same way** (`scripts/mediamtx_pins.txt`): MediaMTX's own release builds,
  copied into a release of this repo (`mediamtx-<version>`) by the **Mirror MediaMTX** workflow
  (`scripts/mirror_mediamtx.sh`, owner only), which checks each file against the pins and the pins
  against MediaMTX's `checksums.sha256`; packaging downloads from the mirror. To move to a newer one:
  change `version`, `release` and the SHA-256s, commit, merge, run Mirror MediaMTX, then a release dry
  run. `scripts/mirror_mediamtx.sh --check` verifies without uploading.
- **Rust is pinned too**: every workflow's `dtolnay/rust-toolchain@master` step names one
  `toolchain:` (1.100.0), and `main.rs`'s `rust_pin_tests` fails if a workflow names another or
  uses `@stable`. A new Rust can add clippy lints that fail CI on code that was green (PR 86). To
  move: change every `toolchain:` line, `rustup toolchain install <v> && rustup default <v>` here,
  fix what clippy finds, merge, then a release dry run. `scripts/check.sh` warns when the Rust it
  runs with is not the pinned one.
- Cloud sessions can't push tags (the git proxy only accepts branches), which
  is why releases go through that comment.
- **Claude can't post the comment, but can run the workflow.** The GitHub
  comment tool rewrites slash commands in comments Claude posts (`/release`
  becomes `·/·r·elease`), so the workflow skips them. That looks deliberate, so
  don't work around it. The same workflow also has a manual trigger
  (`workflow_dispatch`, inputs `tag` and `dry_run`) that accepts only the
  repository owner's account. A session with the owner's token (set up with
  `/web-setup`) can start it with `actions_run_trigger` `run_workflow` on
  `cut-release.yml`. Do the dry run first, then the real one, and check the
  result: the `Release` workflow publishes the downloads.
- Large tool outputs: page GitHub list calls (`per_page` of a few).
