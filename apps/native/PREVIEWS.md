# Previews

`sd-native-preview` renders the native app's real views to PNG, one per scene,
theme and viewport. Scenes come from the app's scene registry, where each
surface registers its own. A live scene reads a real `sd-daemon` running on a
copy of the published demo library, through the normal client path, and is
captured once it settles. A state that passes too quickly to catch live, or
that depends on the machine (a daemon starting, a daemon that failed), has a
pinned scene: the real view over a fixed state, named "(pinned state)" in its
description. The views are always the ones the app shows. The one stand-in
is the window root: gpui-component's `Root` asks a macOS window for its
native handle, which gpui's headless window lacks, so scenes render under a
small root in the harness that draws the same theme, background and window
border. On Linux both roots give identical pixels.

It is a dev-only crate in `apps/native/preview`. It needs gpui's headless
renderer, which gpui builds only with its `test-support` feature. Keeping it
out of `sd-native` keeps that feature, and proptest with it, out of the app.
`cargo build -p sd-native` never builds it. The scene registry is behind the
`preview` feature of `sd-native` and `sd-native-ui`, which only this crate
enables, and a release build with that feature fails to compile.

This file is the contract for the commands and for adding a scene. CI, the PR
screenshot gallery and other threads build on it, so the commands and flags
below stay stable. Add flags; don't rename or remove them.

## Commands

```text
sd-native-preview list
sd-native-preview render [--library <dir>] --out <dir> [--scene <name>]...
    [--theme <name>|both]... [--viewport wide|medium|narrow|WxH]...
    [--scale 2] [--inspect] [--daemon <path>] [--timeout <secs>]
    [--unchecked-library]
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
| `--library <dir>` | The unpacked demo library (the `demo-library/` folder), or any daemon data directory, the one holding `libraries/`. The data is copied to a temp directory first, so a run never changes it. Required when a chosen scene reads the daemon (`shell-ready` does); a run of pinned scenes and the gallery needs no daemon. See [The library](#the-library). |
| `--out <dir>` | Where PNGs go, as `<scene>__<theme>__<viewport>.png`, for example `shell-ready__light__narrow.png`. Required. |
| `--scene <name>` | A scene to render. Repeat for more. Default: every scene. |
| `--theme <name>` | `dark`, `light`, `midnight`, `mocha`, `noir`, `nord`, `slate`, or `both` for dark and light. Repeat for more. Default: `both`. |
| `--viewport <v>` | `wide` (1280x800), `medium` (960x640), `narrow` (420x800), or `WxH` in logical pixels. Repeat for more. Default: `wide`. A `WxH` viewport is named `WxH` in the file name. |
| `--scale <n>` | Pixels per logical pixel. Default 2. macOS renders at 2 only. Every PNG is checked to be exactly the viewport times the scale; a mismatch is an error, never an upscale. |
| `--inspect` | Outline every element, using gpui's `debug_below`, and add `__inspect` to the file name. Needs a debug build. Use it to review layout. |
| `--daemon <path>` | The `sd-daemon` to run. Default: the one beside the binary (a cargo `target/` directory), then the first on `PATH`. Release asset names such as `sd-daemon-macos-aarch64` count. |
| `--timeout <secs>` | How long one scene may take to settle. Default 60. A scene that does not settle fails the run and prints the state it stopped in. |
| `--unchecked-library` | Skip the [content check](#the-content-check), for a `--library` that is not the frozen demo library. The run says on stderr that it skipped it. CI never passes it. |

A render with no `--scene`, `--theme` or `--viewport` renders every scene in
dark and light at `wide`.

The daemon's output goes to a log in the temp directory, and its tail is
printed when the daemon fails to start. Set `SD_PREVIEW_KEEP=1` to keep the
temp directory.

Renders run side by side on one machine. A named daemon instance's port is a
hash of its name, so each run picks an instance name (`preview-<n>`) whose
port nothing is listening on, and starts its daemon as that instance. If
another process takes the port before the daemon binds it, the run tries a
new name, up to three times.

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
under the `demo-library` tag, with a `.sha256` beside it. The release is
frozen at store schema 8 and is not rebuilt, because builds already in use
cannot read a newer store; a newer daemon upgrades the copy it is given (see
`scripts/demo-corpus/README.md`). Check the hash, then unpack it:

```bash
base=https://github.com/spacedriveapp/spacedrive/releases/download/demo-library
curl -fLO "$base/demo-library.tar.gz" -O "$base/demo-library.tar.gz.sha256"
shasum -a 256 -c demo-library.tar.gz.sha256
tar -xzf demo-library.tar.gz
```

That gives `demo-library/` with `data/instances/demo` (the daemon's data)
and `corpus/` (the files its one source tracks). For each render with a live
scene the harness:

1. picks an instance name with a free port, as above,
2. copies `data/instances/demo` to `instances/<name>` in a temp directory,
3. clears every write bit in `corpus/`, which the daemon reads in place,
4. starts `sd-daemon --data-dir <temp> --instance <name> --no-default-sources`
   and waits until it has opened the library,
5. runs `sources.relocate` on the copy, so the source points at `corpus/` on
   this machine.

A daemon older than `sources.relocate` answers that it has no such method.
The harness then stops it, runs the archive's `repoint.py` with
`python3 -I` when the archive ships one, and starts it again.

### The content check

Before a live scene renders, the harness checks that the daemon shows the
frozen library's fixed content
(`scripts/demo-corpus/expectation-schema8.json`): 12 folders with their names,
types, sizes and record ids, 69 search results for `sqlite` and one photo's
thumbnail. It waits for the source to be attached and idle without reading a
folder, then judges the first answer to each request and retries nothing. A
daemon that cannot read a library still answers, so a scene alone can look
right and be wrong. Any difference fails the run and names it. This holds for
`cargo test -p sd-native-preview` too.

To render from another library, such as a data directory of your own or a
freshly built snapshot, pass `--unchecked-library`.

The download itself is never opened by a daemon and never written, apart
from `corpus/` losing its write bits. A daemon data directory with no
`corpus/` beside it is copied and opened as is. A data directory holding
a symlink is refused, since the daemon could follow it out of the copy. The
copy lives in an owner-only temp directory that is removed when the run
ends.

## What keeps the output stable

- The demo library fixes every id, name, timestamp and file.
- The daemon runs with `--no-default-sources`, so it tracks only what the
  library holds. No client asks it for `indexing.startup`, so it arms no
  watchers. At startup it compares the source with `corpus/`, which is
  read-only, so it finds nothing to change.
- The harness pins the app's clock (`sd_native_ui::clock`) to
  2026-12-04T00:00:00Z, the demo library's reference date. A view that shows
  a time relative to now reads it there, so it renders the same on any day.
- A scene is captured only once its own progress check says it has settled
  and that has held for 300 ms. `shell-ready` settles when the shell is
  connected and names a library.
- A scene that settles somewhere it is not meant to show fails the run
  instead of saving the wrong view: for `shell-ready`, a daemon with no
  library, or a launch failure.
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
- Another, `tests/unreadable_store.rs`, needs the same two variables and fails
  without them. It checks that the harness refuses a library whose store the
  daemon cannot open. `scripts/demo-corpus/README.md` covers its second half,
  which is run by hand.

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
uploads the PNGs as the `previews-macos` artifact. The job downloads the demo
library on each run.

## Adding a scene

Scenes live with the surface they show, so two surfaces never edit the same
file to be previewed.

1. In the surface's folder, add the scene to its `scenes.rs`
   (`apps/native/src/<surface>/scenes.rs`, behind `#[cfg(feature = "preview")]`).
   `apps/native/src/shell/scenes.rs` is the example:

   ```rust
   Scene {
   	name: "shell-ready",
   	description: "The shell connected to the demo library",
   	needs_daemon: true,
   	build: |env, _, cx| ready(env, cx),
   },
   ```

   - `name` is `[a-z0-9-]`, unique, and starts the file name. Start it with
     the surface, for example `explorer-list-empty`.
   - `description` is one line for `list` and the PR gallery. End it with
     "(pinned state)" when the scene pins its state instead of reading it.
   - `needs_daemon` says the scene reads the harness's daemon. Its `build`
     then finds the daemon's address and data directory in `env.daemon` and
     connects the way the app does.
   - `build` returns the view, an optional focus handle, and a `progress`
     check the harness reads every frame. `Built::still` is for a view that
     is ready on its first frame. A view that loads in stages must not say
     `Settled` before the last stage, or the capture races it.

2. A new surface adds one line to `apps/native/src/scenes.rs`. A new UI kit
   component goes into `sd_native_ui::gallery` instead, which the
   `ui-gallery` scene renders.

3. Render it on Linux and look at both themes and the narrow viewport:

   ```bash
   apps/native/scripts/preview-linux.sh render --scene <name> --viewport narrow --viewport wide --out /tmp/previews
   ```

4. Run `cargo test -p sd-native-preview --bins`. A test checks that scene names
   are unique and file safe. Without `--bins` it also runs the tests that need a
   daemon and the demo library.

## Scenes

| Name | Shows |
| --- | --- |
| `shell-ready` | The shell connected to the demo library, named in the title bar. |
| `shell-starting` | The shell while the bundled daemon starts (pinned state). |
| `shell-waiting` | A dev build with no daemon running yet (pinned state). |
| `shell-failed` | The bundled daemon exited while starting, with its stderr tail (pinned state). |
| `ui-gallery` | Every UI kit component and variant. |
