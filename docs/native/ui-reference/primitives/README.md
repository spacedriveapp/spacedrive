# SpaceUI primitive reference renders (HRN-1)

React reference PNGs of every `@spacedrive/primitives` 0.2.3 scene, for the native gallery parity gate (HRN-2).
The renders are React's actual output; nothing is patched. Defects are flagged, not fixed (input to HRN-3).

- `manifest.json`: scene id -> exports, props, files (path, sha256), `dead_classes` (class tokens in the DOM that no stylesheet rule matches), `hrn3_flag`.
- `png/<scene-id>/<state>.<theme>.png`: DPR 2, dark and light, states default/hover/focus/active where meaningful.
- `generator/`: Vite + Tailwind v4 harness (host CSS mirrors `apps/tauri/src/index.css`) and the Playwright driver.

Coverage: all 32 used exports (257 scenes) first, then the other exports (117 exports; 100 rendered, 17 non-visual and listed with reasons in the manifest). 343 scenes, 1264 images, ~6 MB.

## Regenerate / verify

    cd docs/native/ui-reference/primitives/generator
    npm ci
    node render.mjs            # renders to a temp dir, then replaces ../png and ../manifest.json
    node render.mjs --verify   # re-renders to a temp dir, compares sha256 to the manifest

Both modes rebuild `dist/` with Vite first (about 5 s), so a stale build is never rendered or verified. Vite's output is shown only if the build fails.

A full render is atomic too: it renders into a temp dir under `primitives/` and swaps it in as `png/`, and writes `manifest.json`, only if every capture succeeded. Any failure leaves `png/` and `manifest.json` as they were. If the swap's second rename (new dir to `png/`) fails, the previous `png/` is put back before the error is reported: renamed back, or copied back if that rename fails, then the rename is tried once more. Temp dirs (`.hrn1-render-*`, and `manifest.json.tmp-*`) are always removed, and are gitignored in case a run is killed with SIGKILL.

SIGINT and SIGTERM only clean up: they close the browser, remove this run's temp dir and manifest temp file, and exit 130 or 143. They never write `png/` or `manifest.json`. The commit itself (the `png/` swap or the filtered per-file moves, then the manifest rename) is synchronous, so a signal is handled either before it starts or after it has finished. A signal that arrives during the commit is handled once the commit has finished: the finished commit is consistent and is kept, and the run exits 130 or 143. A second Ctrl-C while the run is stopping is ignored.

The commit is a sequence of renames, not one atomic step across files: the per-file moves of a filtered run, the two renames of a full-run swap, and the manifest rename take a few milliseconds together. A crash or power loss inside that window can leave `png/` and `manifest.json` out of step; `git restore docs/native/ui-reference/primitives/png docs/native/ui-reference/primitives/manifest.json` (plus `git clean` for new files under `png/`) recovers them.

If the previous `png/` cannot be put back (the rename and the copy both fail), the run exits non-zero and its first output line is a banner on stderr starting `!!! HRN-1: png/ is MISSING`, with the absolute path of the kept previous tree (`primitives/.hrn1-render-*/png.old`) and the exact recovery commands. That temp dir is never deleted: not by the run's cleanup, not by a signal, and not by a later run. The manifest is not written. Until it is resolved, every run (full, filtered or `--verify`) refuses to start, exits 1 and prints the same banner without touching the dir. To recover, run the printed `mv '<...>/png.old' '<...>/png'`, then remove the now-empty temp dir. Or take `png/` from git with the printed `git restore -- png manifest.json` and `git clean -fd -- png`, which drops any uncommitted `png/` changes. If `png/` already exists when the previous tree is due back, it is not overwritten; the previous tree is kept the same way and the banner names both.

`SCENES=<regex>` limits either mode to the scene ids it matches:

- `SCENES=... node render.mjs` renders the matching scenes into a temp dir first. Only if every capture succeeded does it delete the matching scenes' own PNGs (never a scene directory recursively, since scene dirs nest), move the new PNGs in, and merge their entries into the existing `manifest.json` in place. If any capture fails, `png/` and `manifest.json` are left untouched and the temp dir is removed. Entries and PNGs outside the filter stay untouched, so re-rendering an unchanged scene leaves `git status` clean. A scene that is new to the manifest is appended at the end of `scenes`, so a later full run may move it to its place in gallery order.
- `SCENES=... node render.mjs --verify` compares only the matching baseline entries and exits 0 when all of them are identical. Use it to shard a full verify, for example `SCENES='^button/'` and `SCENES='^(?!button/)'`.

Browser: `CHROME_PATH` if set; otherwise the Playwright-cache `chromium_headless_shell-*` build (`PLAYWRIGHT_BROWSERS_PATH`, or the platform default cache) whose version matches the manifest's `render.browser`; otherwise Playwright's default. After launch the version is checked against `render.browser`, and any mismatch exits 1 in every mode; there is no override. A manifest without `render.browser` also exits 1.

To rebaseline to another browser build:

1. Delete `manifest.json`.
2. Run a full, unfiltered render (`node render.mjs`, no `SCENES`) with the new browser (`CHROME_PATH` if needed).
3. Get a fresh review of the whole PNG diff, not a sample.
4. Update the "Determinism baseline" section below with the new browser version.

Run with one worker (default). Parallel workers (`WORKERS=4`) gave a few 1-5/255 hover-pixel differences between runs.
A full single-worker run takes about an hour (about 3 s per image), so shard with `SCENES` to verify.

### Determinism baseline

The sha256 baseline in `manifest.json` is valid only for macOS arm64, chrome-headless-shell 160.0.8195.19, and single-worker rendering (`WORKERS=1`). A different platform (for example Linux CI), browser build or worker count can change pixels and needs its own baseline.

`HRN1_TEST_FAIL_SCENE=<scene id>` is a test-only hook: the first capture of that scene throws and the run stops, to prove a failed run leaves `png/` and `manifest.json` untouched. `HRN1_TEST_FAIL_SCENE=@swap` (no scene id starts with `@`) instead makes a full run's second swap rename throw, to prove the previous `png/` is restored. `@swap` only applies to a full, non-verify run; with `SCENES` or `--verify` the run exits 1 at startup. Both only ever force a failure; unset or empty, the hook does nothing. Never set it for a real render.

Flagged scenes are listed in `hrn3-defect-candidates.md`.
