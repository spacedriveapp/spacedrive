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
    node render.mjs            # rewrites ../png and ../manifest.json
    node render.mjs --verify   # re-renders to a temp dir, compares sha256 to the manifest

Needs a chrome-headless-shell (Playwright cache, or set `CHROME_PATH`). Filter with `SCENES=<regex>`.
Run with one worker (default). Parallel workers (`WORKERS=4`) gave a few 1-5/255 hover-pixel differences between runs.
A full single-worker run exceeds an hour; shard with `SCENES` to verify.

### Determinism baseline

The sha256 baseline in `manifest.json` is valid only for macOS arm64, chrome-headless-shell 160.0.8195.19, and single-worker rendering (`WORKERS=1`). A different platform (for example Linux CI), browser build or worker count can change pixels and needs its own baseline.

Flagged scenes are listed in `hrn3-defect-candidates.md`.
