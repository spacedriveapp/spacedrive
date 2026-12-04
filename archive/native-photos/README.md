# Photos prototype (archived)

Reference only. Nothing here is a workspace member, and nothing builds, lints
or tests it. `Cargo.toml.txt` is the manifest it built with, renamed so no
tool mistakes this folder for a crate.

## What it was

The first gpui client, a window called Photos: one tile grid that followed a
Spacedrive explorer window through the daemon's navigation focus and showed
the images and videos in the folder it was on. It drew thumbnails straight
from the daemon's hot tier, selected the way the explorer does, tagged with
the number keys and opened Quick Look on Space. It had no navigation of its
own.

Last state on main: `dcf53d5` ("native: preview harness that renders the
real views to PNG", #3415). To build it, check out that commit.

## What moved instead of archiving

The theme, tokens and icon assets, the wire mirrors, the bundled daemon
launcher and the preview harness carried over into the new client under
`apps/native` (see its README). The copies here are not kept in step.

## Worth mining

- The tile grid, `src/grid/mod.rs`. A custom gpui `Element` that culls to the
  viewport and paints cells through gpui's sprite atlas. It measured a locked
  120 Hz at 129k cells on Apple silicon, and idles at 0% CPU once no tile is
  owed. `src/grid/stats.rs` is its frame benchmark.
- The pvcache tile source, `src/source/pvcache.rs` with the `TileSource`
  seam in `src/source/mod.rs`. It maps the daemon's `thumbs.pvcache` files
  read-only, never writes them, and settles every wait state (fresh, stale,
  absent, failed bake) so the grid can go idle.
- The selection model, `src/grid/selection.rs`. Click, platform-modifier
  click, shift-click runs from an anchor, and a keyboard cursor, matching the
  explorer.
- Quick Look, `src/quick_look.rs`. The AppKit responder-chain controller that
  feeds macOS's preview panel and hands unused keys back to the window.
- The data-plane snapshot pattern, `src/data.rs`. One actor on its own tokio
  runtime owns every daemon call; views read `Arc` snapshots from watch
  channels and send fire-and-forget commands, so the frame loop never awaits.
  Focus arrives as events with a refetch on reconnect, listings page in, and
  thumbnail identity windows follow the viewport. Split it by domain before
  reusing it: as one actor it is the file every feature would edit.
- Tag mode, `src/tag_mode.rs`: a modal keyboard palette over a selection.
