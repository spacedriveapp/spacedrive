# Previews

`sd-native-preview` renders the native app's real views to PNG. It starts a
real `sd-daemon` on a copy of the published demo library, points the views at it
through the normal client path, waits for them to settle, and writes one PNG
per scene, theme and viewport. Nothing in a scene is faked: the data comes
from the daemon, and the views are the ones the app shows. The one stand-in
is the window root: gpui-component's `Root` asks a macOS window for its
native handle, which gpui's headless window lacks, so scenes render under a
small root in the harness that draws the same theme, background and window
border. On Linux both roots give identical pixels.

It is a dev-only crate in `apps/native/preview`. It needs gpui's headless
renderer, which gpui builds only with its `test-support` feature. Keeping it
out of `sd-native` keeps that feature, and proptest with it, out of the app.
`cargo build -p sd-native` never builds it.

This file is the contract for the commands and for adding a scene. CI, the PR
screenshot gallery and other threads build on it, so the commands and flags
below stay stable. Add flags; don't rename or remove them.

## Commands

```text
sd-native-preview list
sd-native-preview render --library <dir> --out <dir> [--scene <name>]...
    [--theme <name>|both]... [--viewport wide|medium|narrow|WxH]...
    [--scale 2] [--inspect] [--daemon <path>] [--timeout <secs>]
sd-native-preview compare <before.png> <after.png> --out <file.png>
    [--label-before <text>] [--label-after <text>]
```

Run it with `cargo run -p sd-native-preview -- <command>`.

Stdout carries one absolute path per PNG written and nothing else, so scripts
can read it line by line. Diagnostics go to stderr. The exit code is 0 when
every PNG was written and 1 otherwise.

### list

Prints every scene, one per line: the name, a tab, then what it shows. It
needs no daemon.

### render

| Flag | Meaning |
| --- | --- |
| `--library <dir>` | The unpacked demo library (the `demo-library/` folder), or any daemon data directory, the one holding `libraries/`. The data is copied to a temp directory first, so a run never changes it. Required. See [The library](#the-library). |
| `--out <dir>` | Where PNGs go, as `<scene>__<theme>__<viewport>.png`, for example `photos-grid__light__narrow.png`. Required. |
| `--scene <name>` | A scene to render. Repeat for more. Default: every scene. |
| `--theme <name>` | `dark`, `light`, `midnight`, `mocha`, `noir`, `nord`, `slate`, or `both` for dark and light. Repeat for more. Default: `both`. |
| `--viewport <v>` | `wide` (1280x800), `medium` (960x640), `narrow` (420x800), or `WxH` in logical pixels. Repeat for more. Default: `wide`. A `WxH` viewport is named `WxH` in the file name. |
| `--scale <n>` | Pixels per logical pixel. Default 2. macOS renders at 2 only. Every PNG is checked to be exactly the viewport times the scale; a mismatch is an error, never an upscale. |
| `--inspect` | Outline every element, using gpui's `debug_below`, and add `__inspect` to the file name. Needs a debug build. Use it to review layout. |
| `--daemon <path>` | The `sd-daemon` to run. Default: the one beside the binary (a cargo `target/` directory), then the first on `PATH`. Release asset names such as `sd-daemon-macos-aarch64` count. |
| `--timeout <secs>` | How long one scene may take to settle. Default 60. A scene that does not settle fails the run and prints the state it stopped in. |

A render with no `--scene`, `--theme` or `--viewport` renders every scene in
dark and light at `wide`.

The daemon's output goes to a log in the temp directory, and its tail is
printed when the daemon fails to start. Set `SD_PREVIEW_KEEP=1` to keep the
temp directory. Only one render runs at a time on a machine: the daemon is
the named instance `demo`, which owns one port (7391).

### compare

Puts two PNGs side by side on one sheet, each under a label (default
`before` and `after`), and writes it to `--out`. The labels are drawn from a
small bitmap font in the crate, in capitals, so the command needs no fonts.
Attach one to a PR for any visual change.

### frames

Not built yet. No view has motion today. Every render runs with the
headless clock at zero (macOS), so an animation added later renders its first
frame until `frames` exists to step it.

## The library

`--library` takes the published demo library, unpacked. It is a GitHub
release asset, `demo-library.tar.gz` (or the smaller `demo-library.tar.zst`)
under the `demo-library` tag, with a `.sha256` beside it. Check the hash, then
unpack it:

```bash
base=https://github.com/spacedriveapp/spacedrive/releases/download/demo-library
curl -fLO "$base/demo-library.tar.gz" -O "$base/demo-library.tar.gz.sha256"
shasum -a 256 -c demo-library.tar.gz.sha256
tar -xzf demo-library.tar.gz
```

That gives `demo-library/` with `data/instances/demo` (the daemon's data)
and `corpus/` (the files its one source tracks). For each render the harness:

1. copies `data/instances/demo` to a temp directory,
2. clears every write bit in `corpus/`, which the daemon reads in place,
3. starts `sd-daemon --data-dir <temp> --instance demo --no-default-sources`
   and waits until it has opened the library,
4. runs `sources.relocate` on the copy, so the source points at `corpus/` on
   this machine.

A daemon older than `sources.relocate` answers that it has no such method.
The harness then stops it, runs the archive's `repoint.py` with
`python3 -I` when the archive ships one, and starts it again.

The download itself is never opened by a daemon and never written, apart
from `corpus/` losing its write bits. A daemon data directory with no
`corpus/` beside it is copied and opened as is. A data directory holding
a symlink is refused, since the daemon could follow it out of the copy. The
copy lives in an owner-only temp directory that is removed when the run
ends.

Scene paths are relative to the root of the library's first filesystem
source, taking libraries and sources in name order. In the demo library
that root is `corpus/`. A library the daemon creates for itself holds no
source, so it is skipped.

## What keeps the output stable

- The demo library fixes every id, name, timestamp and file.
- The daemon runs with `--no-default-sources`, so it tracks only what the
  library holds. No client asks it for `indexing.startup`, so it arms no
  watchers. At startup it compares the source with `corpus/`, which is
  read-only, so it finds nothing to change.
- The harness pins the app's clock (`sd_native::clock`) to
  2026-12-04T00:00:00Z, the demo library's reference date. A view that shows
  a time relative to now reads it there, so it renders the same on any day.
- Each scene's window follows its own focus group, `preview-<scene>`, which
  the harness publishes into before any window opens.
- A scene is captured only once it settles: the daemon answers, the window is
  on the folder it was sent to, the listing is in, the grid owes no tile and
  took none on the last frame, and that has held for 300 ms. If visible cells
  are still blank, it waits 3 s of no change before capturing them blank.
- A scene that ends anywhere else fails the run instead of saving the wrong
  view: a listing error, no source for the folder, no library, or an empty
  state for a scene with no folder.
- On macOS the window renders through gpui's headless platform. Nothing is
  shown on screen, the backing scale is a fixed 2x, the clock stays at zero
  because the harness never moves it, and the frame is read back from Metal.
  Text is set in the system font, so output is stable for one macOS version.
- On Linux the window is a real X11 window on Xvfb, drawn by Mesa's lavapipe
  and read back from the X server. Text is set in whatever fonts the machine
  has; the script installs DejaVu. Treat Linux output as a quick look. macOS
  is the platform of record. A viewport larger than the X screen at the
  scale is refused before the daemon starts; the script's screen is
  5120x3200.
- A test, `same_scene_renders_the_same_pixels`, renders one scene twice in
  fresh processes, each with its own daemon, and compares the decoded pixels.
  It runs when `SD_PREVIEW_LIBRARY` and `SD_PREVIEW_DAEMON` are set, as CI
  sets them. Pixels match on one host and renderer, not across operating
  systems.

## Running it

macOS:

```bash
cargo run -p sd-native-preview -- render \
    --library /tmp/demo-library --daemon /path/to/sd-daemon --out /tmp/previews
```

Linux, including a cloud machine with no GPU or display:

```bash
apps/native/scripts/preview-linux.sh render --out /tmp/previews
```

The script installs what it needs with apt (Xvfb, lavapipe, the gpui build
libraries). For `render` with no `--daemon` it uses `sd-daemon` from
`target/` or `PATH`, else downloads the nightly one, and with no
`--library` it downloads the demo library once, checks its hash and keeps it
in `~/.cache/sd-preview` under that hash. It builds `sd-native-preview` and
runs it under Xvfb with every argument you gave. A warm render of every
scene in both themes at `wide` and `narrow` takes about 20 seconds. The cached
corpus is read-only, so clear the cache with
`chmod -R u+w ~/.cache/sd-preview && rm -rf ~/.cache/sd-preview`.

CI renders every scene in both themes at `wide` and `narrow` on macOS, in
the `macOS (clippy and tests)` job of `.github/workflows/client-ci.yml`, and
uploads the PNGs as the `previews-macos` artifact. The job caches the demo
library archive under its sha256, so it downloads each published version
once.

## Adding a scene

1. Add an entry to `SCENES` in `apps/native/preview/src/scenes.rs`:

   ```rust
   Scene {
   	name: "photos-grid",
   	description: "Photos following the Photos folder, every visible tile drawn",
   	view: View::Photos,
   	path: Some("Photos"),
   },
   ```

   - `name` is `[a-z0-9-]`, unique, and starts the file name. Start it with
     the view, for example `explorer-list-empty`.
   - `description` is one line for `list` and the PR gallery.
   - `view` is the view to build. A new view adds a variant to `View`, an
     arm to `build_view` in `apps/native/preview/src/main.rs` that builds the
     view the way the app does on the real data plane, and an arm in
     `progress` that says when it has settled. Views come from the
     `sd_native` library, so a view the preview builds must be public there.
   - `path` is the folder in the demo library the view is pointed at,
     relative to the source root, or `None` for a view pointed nowhere.
     Pick a folder the demo library has. If a scene needs files the library
     lacks, add them to the demo corpus first.

2. Render it on Linux and look at both themes and the narrow viewport:

   ```bash
   apps/native/scripts/preview-linux.sh render --scene <name> --viewport narrow --viewport wide --out /tmp/previews
   ```

3. Run `cargo test -p sd-native-preview`. A test checks that scene names
   are unique and file safe.

A scene renders real state, so it is only as stable as the view's way of
saying it is done. If a view loads in stages, `progress` has to wait for the
last stage, or the capture races it.

## Scenes

| Name | Shows |
| --- | --- |
| `photos-grid` | Photos following `Photos/`, every visible tile drawn. |
| `photos-no-media` | Photos following `Documents/Notes/`, which has no photos or videos. |
| `photos-no-folder` | Photos before any explorer window has named a folder. |
