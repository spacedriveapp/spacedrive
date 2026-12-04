# Quick Preview

Part of the [React UI reference](README.md). Quick Preview in all its forms: which renderer each kind gets, image zoom and pan, video and audio controls, subtitles and transcript, text and code, 3D, folders, and the keys inside the preview.

Replicate items are numbered `R-QP-n` and known gaps `G-QP-n`. Cite them in GPUI pull requests and tick the page in [PARITY.md](PARITY.md).

## Screenshots

Captured from the React web build against the demo library at 1280 by 800, 1x. See [README.md](README.md#screenshots) for how they were made.

| State | Dark | Light |
|---|---|---|
| Quick Preview of a photo (Space) | ![qp-photo, dark](shots/qp-photo--dark.webp) | ![qp-photo, light](shots/qp-photo--light.webp) |
| Quick Preview of a `.webm` video playing | ![qp-video-webm, dark](shots/qp-video-webm--dark.webp) | ![qp-video-webm, light](shots/qp-video-webm--light.webp) |
| Quick Preview of an `.ogv` video: the web build cannot play it and offers a proxy | ![qp-video, dark](shots/qp-video--dark.webp) | ![qp-video, light](shots/qp-video--light.webp) |
| Quick Preview of an audio file | ![qp-audio, dark](shots/qp-audio--dark.webp) | ![qp-audio, light](shots/qp-audio--light.webp) |
| Quick Preview of a text file | ![qp-text, dark](shots/qp-text--dark.webp) | ![qp-text, light](shots/qp-text--light.webp) |
| Quick Preview of a C source file | ![qp-code, dark](shots/qp-code--dark.webp) | ![qp-code, light](shots/qp-code--light.webp) |
| Quick Preview of a PDF | ![qp-pdf, dark](shots/qp-pdf--dark.webp) | ![qp-pdf, light](shots/qp-pdf--light.webp) |
| Quick Preview of a folder | ![qp-folder, dark](shots/qp-folder--dark.webp) | ![qp-folder, light](shots/qp-folder--light.webp) |
| Floating layout with Quick Preview open | ![floating-qp, dark](shots/floating-qp--dark.webp) | ![floating-qp, light](shots/floating-qp--light.webp) |

## 3. Quick Preview

### Which component is live

| Component | Used | Notes |
|---|---|---|
| QuickPreviewFullscreen (via QuickPreviewController) | Yes, the only in-shell preview | Mounted by ShellLayout for every route (spacedriveapp/spacedrive-interface:packages/interface/src/ShellLayout.tsx:241-246@5bb883a). Portals into the `quick-preview-layer` div that covers the workspace (spacedriveapp/spacedrive-interface:packages/interface/src/ShellLayout.tsx:149-152@5bb883a). |
| QuickPreview (window) | Desktop window route `/quick-preview` | spacedriveapp/spacedrive-interface:apps/tauri/src/App.tsx:266-277@5bb883a. The Tauri side can open `quick-preview-{file_id}` windows (spacedriveapp/spacedrive-interface:apps/tauri/src-tauri/src/windows.rs:31, 74, 217-218@5bb883a), but no code in packages/interface opens one. |
| QuickPreviewModal | No | Exported but unused (spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/index.ts:2@5bb883a). |
| QuickPreviewOverlay | No | Exported but unused (spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/index.ts:3@5bb883a). |

Do not port the modal or overlay. Port the fullscreen preview; port the window only if GPUI keeps multi-window previews.

### Looks (fullscreen preview)

- Layer: absolute over the whole workspace (z 40) under the top bar. The preview root is `absolute inset-0 flex flex-col` with a background by kind (spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/QuickPreviewFullscreen.tsx:101-115, 166-174@5bb883a):

| Kind | Background |
|---|---|
| video | `bg-black` |
| audio | `audio-gradient` class: black base, an animated 4-stop gradient (#ee7752, #e73c7e, #23a6d5, #23d5ab) at -45°, 400% size, 15 s ease infinite shift, opacity 0.7, plus a radial vignette to `rgba(0,0,0,0.8)` (spacedriveapp/spacedrive-interface:packages/interface/src/styles.css:54-96@5bb883a) |
| image | `bg-black/95` |
| other, or file not loaded | `bg-black/90` |

- Open and close: opacity 0 to 1 over 0.2 s; exit 0.2 s (spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/QuickPreviewFullscreen.tsx:165-173@5bb883a). No scale or zoom-from-thumbnail animation.
- Top bar content is injected into the shell top bar through `TopBarPortal` (spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/QuickPreviewFullscreen.tsx:195-228@5bb883a):
  - Left (only when there is a previous or next file): two buttons `p-1.5 rounded-md text-white/70`, hover `bg-white/10 text-white`, disabled 30% opacity, Phosphor ArrowLeft and ArrowRight 16 px bold, then a 1 px by 16 px divider `bg-white/20 mx-1` (lines 118-139).
  - Center: file name `text-sm font-medium text-white/90 truncate`. It shows `file.name`, which is the stem without extension (lines 141-148).
  - Right: close button Phosphor X 16 px bold, same button style (lines 150-160).
- Content area: `flex-1 pt-14 pb-10` (56 px top, 40 px bottom), left padding = sidebar width, right padding = inspector width, so content sits between the side panels. Padding animates over 0.3 s ease-out. When the image or video is zoomed past 1x, side padding drops to 0 and overflow becomes visible (lines 230-251).
- Footer hint: absolute bottom, between the side panels, `px-6 py-3`, centered `text-xs text-white/50` with keys in `text-white/70`: "ESC or Space to close" and, when navigation exists, " · ← / → to navigate" (lines 276-297).
- States: loading (file not in the current listing and fetching): centered "Loading..." pulsing, `text-ink`; error: red-400 "Error loading file" (text-lg medium) plus message; not found: "File not found" `text-ink-dull` (lines 175-191).

### Behavior

1. Open: in the explorer, Space opens the preview when exactly one file is selected (`explorer.toggleQuickPreview`, Space, scope explorer, preventDefault) (spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/registry.ts:124-130@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:181-189@5bb883a). Also from the inspector Eye button, shot strip and transcript excerpt, and content search hits (spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/SearchView/ContentHits.tsx:190@5bb883a).
2. Close: Escape or Space while open. A window keydown listener in the capture phase calls `preventDefault` and `stopImmediatePropagation` and closes, so Space never reaches the video or audio player (spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/QuickPreviewFullscreen.tsx:82-99@5bb883a). The X button also closes. The registry also defines `quickPreview.close` (Escape) and `quickPreview.closeWithSpace` (Space) in scope `quickPreview` (spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/registry.ts:428-442@5bb883a), but the fullscreen component handles keys itself.
3. File source: the file comes from the explorer's `currentFiles` when listed; otherwise `files.by_id` is fetched (for search hits) (lines 58-74).
4. Previous and next: the top bar arrows select the previous or next file in `currentFiles` (single selection), and the Syncer reopens the preview on the newly selected file. Arrow keys work through the explorer view's own arrow handling, which changes the selection; the Syncer follows any single selection (spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/Controller.tsx:38-64@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/Syncer.tsx:12-27@5bb883a). In list view only Up and Down move; in grid view all four arrows move by item or row (spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:238-271@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/GridView.tsx:242-284@5bb883a). Navigation is bounded, no wraparound.
5. Zoom resets the fullscreen padding flag on every file change (lines 53-56).
6. Video controls are rendered by the fullscreen component on top of the content, see 3.3.

### 3.1 Renderer table

`ContentRenderer` picks a renderer (spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/ContentRenderer.tsx:503-526@5bb883a):

1. Directory: `DirectoryPreview`.
2. Else `resolvePreview(file, extensionKinds)` (spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/renderers.ts:131-160@5bb883a): if the stored `content_kind_name` matches a loaded extension kind, its manifest `preview.renderer` (if a built-in name) or `preview.viewer` bundle wins; else the parent kind decides.

Kind to renderer (spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/renderers.ts:59-81@5bb883a):

| Content kind | Renderer |
|---|---|
| image | image |
| video | video |
| audio | audio |
| mesh | mesh |
| document, book, spreadsheet, presentation | document (icon card, no real document view) |
| text, code, config | text |
| everything else (unknown, archive, executable, font, database, etc.) | default (icon card) |

There is no per-extension table on the client; extensions map to kinds in the daemon's file type registry. A PDF is `document`, so it shows the icon card, not the pages.

Card renderers (document, default): centered 200 px thumb, name `mt-6 text-lg font-medium text-ink`, kind `text-sm text-ink-dull capitalize mt-2`, size `text-xs text-ink-dull mt-1` (spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/ContentRenderer.tsx:406-423, 456-473@5bb883a).

### 3.2 Image renderer

(spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/ContentRenderer.tsx:48-349@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/useZoomPan.ts@5bb883a)

- Layers inside a transformed box: the 256 px hot thumbnail tile drawn `object-contain` full size; the original (full bytes) over it, fading in over 0.3 s when loaded; if both fail and nothing is pending, the kind icon at 256 px (lines 108-118, 313-346).
- The original URL is requested 50 ms after the file is shown, so the thumbnail draws first. Local files on Tauri use the asset protocol (`convertFileSrc`); otherwise `files.stream_url` gives a daemon URL (spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/useOriginalUrl.ts:7-56@5bb883a).
- Zoom controls top right `top-4 right-4 flex-col gap-2`, each `rounded-lg bg-app-box/80 p-2 text-ink backdrop-blur-xl`, hover `bg-app-hover`, 20 px bold icons: MagnifyingGlassPlus "Zoom in (+)", MagnifyingGlassMinus "Zoom out (-)", and (when zoom > 1) ArrowCounterClockwise "Reset zoom (0)" (lines 279-304).
- Zoom percent chip top left when zoom > 1: `rounded-lg bg-app-box/80 px-3 py-1.5 text-sm font-medium`, text `round(zoom*100)%` (lines 306-311).
- Zoom rules (useZoomPan.ts): min 1, max 5, step 0.1 per button or key (lines 13, 27-40). Wheel zoom changes by `-deltaY/500` per event, clamped (lines 47-74). Back to exactly 1 resets pan. Pan by mouse drag only when zoom > 1, with cursor grab and grabbing (lines 81-131). Transform `translate(x,y) scale(z)` with 0.05 s ease-out transition, none while dragging (lines 164-167).
- Keys (window-level, ignored when an INPUT has focus): `=` or `+` zoom in, `-` or `_` zoom out, `0` reset (lines 134-155).
- Gaussian splat: if `files.sidecars` lists a `gaussian_splat` sidecar in `ply` format with a content address, a 3D toggle `CircleButton` (Phosphor Cube) appears top left "Show 3D Splat". Clicking plays a sound and swaps to the splat viewer, with the image overlaid until the splat loads (then another sound). In splat mode the toggle is active and titled "Show Image" (lines 77-94, 134-277). Splat controls in 3.6.

### 3.3 Video renderer and controls

(spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/VideoPlayer.tsx@5bb883a; VideoControls.tsx; TimelineScrubber.tsx; Subtitles.tsx; SubtitleSettingsMenu.tsx; TranscriptPanel.tsx)

- No original URL yet: an 800 px thumb, max size (spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/ContentRenderer.tsx:359-371@5bb883a).
- Player root `relative flex h-full w-full bg-black`; the `<video>` autoplays, `playsInline`, `max-h-screen max-w-full` (spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/VideoPlayer.tsx:336-406@5bb883a).
- Volume and mute persist in localStorage keys `sd-video-volume` (float, default 1) and `sd-video-muted` ("true"/"false", default false) (spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/VideoPlayer.tsx:46-53, 318-329@5bb883a). Loop is per session (off).
- Proxy fallback: if the original errors, or loads with zero video width (codec without picture), the player switches to the proxy sidecar at the same position. A "Proxy" chip shows top left (`bg-black/70 px-2 py-1 text-xs text-white/80 rounded-md`, tooltip "This webview cannot decode the original, so its proxy is playing"). With no proxy: centered "This video cannot be played here. Make a proxy to preview it." (spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/VideoPlayer.tsx:63-69, 119-126, 350-363, 386-404@5bb883a).
- Controls overlay (spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/VideoControls.tsx:89-307@5bb883a), drawn by the fullscreen component between the side panels (and left of the transcript panel when open), `absolute bottom-0 z-50 px-4 pb-4 pt-16`, gradient `from-black/80 via-black/40 to-transparent` upward, fades over 0.2 s:
  - Progress bar: hit the explorer pages ([explorer.md](explorer.md))6 px tall (`py-2 -my-2`), bar 4 px tall, 6 px on hover, `rounded-full bg-white/20`; progress fill `bg-accent`; shot boundaries as 1 px `bg-black/60` lines at each shot start after the first; a 12 px accent scrubber dot visible on hover (lines 116-165). Mouse down seeks and starts dragging; move while dragging seeks; up or leave ends.
  - Hover preview (spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/TimelineScrubber.tsx:17-92@5bb883a): 160 by 90 px frame from the thumbstrip sprite `rounded-lg border-2 border-white shadow-2xl`, positioned 80 px above the bottom and clamped 10 px from either edge, with a timestamp chip `bg-black/90 px-2 py-0.5 text-xs font-mono` and a small arrow. Frame index = `floor(percent × columns × rows)`.
  - Bar row `flex items-center gap-3`: Play/Pause (20 px fill); Loop (Repeat 20 px bold, "Loop (L)", active `bg-accent/20 text-accent`); time `m:ss / m:ss` (h:mm:ss over an hour) `text-sm font-medium text-white`; spacer; when a transcript exists: ClosedCaptioning "Toggle subtitles (C)", Article "Toggle transcript (T)", and Gear "Subtitle settings" (only when subtitles on); zoom out, zoom in (18 px, disabled at 1x and 5x), reset when zoomed; mute button (SpeakerHigh or SpeakerSlash) with a volume slider that grows from 0 to 80 px wide on hover; fullscreen (ArrowsOut) (lines 167-303). Buttons `rounded-md p-2 text-white hover:bg-white/10`.
- Auto-hide: controls show on mouse move and hide 1 s after the last move while playing (spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/VideoPlayer.tsx:197-208@5bb883a).
- Keys while a video is mounted (window listener, spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/VideoPlayer.tsx:251-316@5bb883a): Space toggles play (never reached, see Known gaps), Left/Right seek 5 s, Up/Down volume ±0.1, M mute, F browser fullscreen, C subtitles, L loop, T transcript. Zoom keys `=`, `-`, `0` apply too (shared hook).
- Subtitles (spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/Subtitles.tsx:16-51@5bb883a): on by default when a transcript exists. Line box centered, `max-w-4xl rounded-lg px-6 py-3 backdrop-blur-sm`, background `rgba(0,0,0,opacity)`, text white `leading-relaxed` at `fontSize rem`; position `bottom-16` or `top-16` (64 px). Defaults: fontSize 1.5, position bottom, opacity 0.9 (spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/VideoPlayer.tsx:71-75@5bb883a).
- Subtitle settings popover (spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/SubtitleSettingsMenu.tsx:11-125@5bb883a): `absolute bottom-20 right-6 w-72 rounded-lg border border-app-line bg-sidebar-box/95 p-4 backdrop-blur-xl shadow-2xl`, title "Subtitle Settings", slider "Font Size" 0.8 to 2.5 step 0.1 showing percent, slider "Background Opacity" 0 to 1 step 0.1 showing percent, "Position" segmented Bottom/Top (selected `bg-accent text-white`). A full-window transparent backdrop closes it on click. Opens with opacity and y 10 over 0.15 s.
- Transcript panel (spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/TranscriptPanel.tsx:6, 69-160@5bb883a): open by default when a transcript exists; 320 px wide to the right of the video, `border-l border-white/10 bg-black/60 backdrop-blur-xl`. Header "TRANSCRIPT" `text-xs font-semibold uppercase tracking-wide text-white/50 px-4 pt-3 pb-2`. Virtualized rows (estimate 44 px, 96 px end padding): timestamp `text-xs tabular-nums` (white/40, accent when active) and text `text-sm leading-snug`; active row `bg-accent/20 text-white`, others `text-white/60`, hover `bg-white/5 text-white/90`. Click seeks. The active line auto-centers unless the user scrolled within the last 3 s.
- Start time: when opened with `startSeconds`, the player seeks after metadata loads (spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/useStartSeconds.ts:10-28@5bb883a).

### 3.4 Audio renderer

(spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/AudioPlayer.tsx@5bb883a)

- No URL yet: 200 px thumb and name (spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/ContentRenderer.tsx:387-401@5bb883a).
- Layout `flex flex-col` full size over the animated gradient. Center area: if a transcript exists, lyrics-style list `space-y-6`, each line `text-2xl text-center`, active line bold white scaled 1.15, others `text-white/40` hover `/60`; lines stagger in (y 20, delay `min(i,20)×50 ms`); the active line scrolls smoothly to center; click seeks. Without a transcript: a "♪" glyph `text-6xl font-bold text-white/30` and "No transcript" `text-white/50` (lines 152-208).
- Bottom controls `px-6 py-4` (lines 210-319): progress bar 6 px (8 px on hover) `bg-white/20`, accent fill, 14 px accent scrubber dot on hover; row with a 200 px left column showing elapsed time, centered SkipBack (24 px, "Skip back 10s"), a round accent Play/Pause (`p-3`, 28 px icon, `hover:scale-105`), SkipForward ("Skip forward 10s"), and a 200 px right column with remaining time `-m:ss`, mute button and an 80 px volume slider with an accent thumb.
- Keys: Space toggle (never reached), Left/Right seek 10 s, Up/Down volume ±0.1, M mute (lines 61-102). Volume does not persist.
- Autoplays.

### 3.5 Text and code renderer

(spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/ContentRenderer.tsx:425-454@5bb883a; TextViewer.tsx; prism.tsx; prism-lazy.ts)

- Fetches the original URL with `fetch` and streams it; rows are virtualized with a 22 px estimate; container `w-full h-full overflow-auto bg-app p-4 text-ink`; rows `whitespace-pre text-sm` (spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/TextViewer.tsx:19-89@5bb883a).
- When a code extension is passed, each row has a line number gutter `pl-2 pr-4 text-sm leading-6 text-gray-450` and the text gets Prism highlighting lazily per visible row (spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/TextViewer.tsx:92-155@5bb883a).
- Prism theme: one-dark or one-light stylesheet chosen by the OS `prefers-color-scheme`, not the app theme (spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/prism.tsx:29-46@5bb883a; one-dark.scss, one-light.scss).
- Languages loaded: applescript, bash, c, cpp, ruby, crystal, csharp, css-extras, csv, d, dart, docker, go-module, go, haskell, ini, java, js-extras, json, jsx, kotlin, less, lua, makefile, markdown, markup-templating, nim, objectivec, ocaml, perl, php, powershell, python, qml, r, rust, sass, scss, solidity, sql, swift, toml, tsx, typescript, typoscript, vala, yaml, zig (spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/prism-lazy.ts:12-59@5bb883a). Extension aliases: scpt/scptd applescript, zsh/fish sh, h c, hpp cpp, mjs js, cr crystal, csx cs, make makefile, nims nim, m/mm objc, ml/mli/mll/mly ocaml, pl perl, php* php, ps1/psd1/psm1 powershell, rs rust (spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/prism.tsx:8-27@5bb883a).
- While the URL is not ready: 120 px thumb, name, "Loading..." (spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/ContentRenderer.tsx:430-442@5bb883a).

### 3.6 Mesh and splat viewers

(spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/MeshViewer.tsx@5bb883a)

- Mesh kind: fetches the original, sniffs the first 3000 bytes of the PLY header for Gaussian splat fields (`f_dc_0`/`sh0`/`sh_0` plus scale, opacity or rotation); a splat goes to the splat viewer, else a three.js PLY mesh in gray (#888888, metalness 0.3, roughness 0.7) with ambient and two spot lights, camera at z 5, orbit controls with damping 0.05 and distance 0.5 to 100 (lines 44-83, 977-1034, 1052-1107). Loading: 200 px thumb plus "Loading 3D model..." (lines 1036-1049).
- Splat viewer: @mkkellogg/gaussian-splats-3d with a back-and-forth sway (sin of time × speed × amount), auto-rotate on by default, and a raycast focal point (lines 87-760).
- Splat UI (only in the image renderer's splat mode): bottom right CircleButtons Sliders "Settings", ArrowCounterClockwise "Reset focal point", Play/Pause; settings panel `bottom-16 right-4 min-w-[240px] bg-app-box/95 border-app-line rounded-lg p-3` with sliders Sway Amount 0 to 0.5 step 0.01 (default 0.25), Speed 0.1 to 2 step 0.1 (default 0.5), Distance 0.2 to 1.5 step 0.05 (default 0.5) (lines 782-913). For a non-splat mesh the UI shows "3D Mesh" top left and a hint box "Left drag: Rotate / Right drag: Pan / Scroll: Zoom" (lines 796-808), but the plain mesh renderer does not mount this UI (spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/ContentRenderer.tsx:475-487@5bb883a).

### 3.7 Directory preview

(spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/DirectoryPreview.tsx@5bb883a)

- Lists the folder with `files.directory_listing` (sort `modified`, folders first, hidden excluded, no limit) (lines 12-24).
- Grid `p-6`, columns `repeat(auto-fill, minmax(120px, 1fr))`, gap 12 px; each item `p-1 rounded-lg hover:bg-app-hover/20`, thumb at 72 px (`max(120×0.6, 60)`) in a `p-2` box, name `text-sm truncate text-ink` (lines 75-104).
- Loading: 64 px Folder icon, folder name, "Loading directories..."; empty: same with "No subdirectories" (lines 35-73). Items are not clickable.

### 3.8 Extension viewer bundle

(spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/BundleRenderer.tsx:52-125@5bb883a)

- Imports the ES module from `/extension/<id>/<bundle>` and calls its `mount(el, {file, originalUrl, thumbnailUrl, buildSidecarUrl})`; the returned function runs on change or unmount, then the host is cleared. On fetch failure, missing `mount`, or a throw, it logs once and uses the parent kind's renderer. Host div `w-full h-full text-ink` with `data-extension-viewer="<ext>:<viewer>"`.
- GPUI cannot run JS bundles. Treat this as a known gap: always fall back to the parent renderer.

### 3.9 Window preview (desktop only)

(spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/QuickPreview.tsx:70-171@5bb883a)

- Reads the file id from the window label `quick-preview-<id>`. Header `px-4 py-3 border-b border-app-line` with name and an X; body with content `p-6 bg-app-box/30` and a 280 px metadata panel `bg-sidebar-box border-l border-sidebar-line p-4` (Name, Kind, Size, Extension, Created, Modified with `toLocaleString`); footer "Press ESC to close". Escape closes the window.

### Source

| Part | Location |
|---|---|
| Controller and navigation | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/Controller.tsx:19-72@5bb883a |
| Selection sync | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/Syncer.tsx:12-28@5bb883a |
| Fullscreen shell | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/QuickPreviewFullscreen.tsx:32-306@5bb883a |
| Mount point | spacedriveapp/spacedrive-interface:packages/interface/src/ShellLayout.tsx:149-152, 241-246@5bb883a |
| Renderer registry | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/renderers.ts@5bb883a |
| Renderers | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/ContentRenderer.tsx@5bb883a |
| Original URL | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/useOriginalUrl.ts@5bb883a |
| Zoom and pan | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/useZoomPan.ts@5bb883a |
| Video | VideoPlayer.tsx, VideoControls.tsx, TimelineScrubber.tsx, Subtitles.tsx, SubtitleSettingsMenu.tsx, TranscriptPanel.tsx |
| Media sidecars and proxy URL | useMediaSidecars.ts |
| Audio | AudioPlayer.tsx, spacedriveapp/spacedrive-interface:packages/interface/src/styles.css:54-96@5bb883a |
| Text | TextViewer.tsx, prism.tsx, prism-lazy.ts, one-dark.scss, one-light.scss |
| Mesh and splat | MeshViewer.tsx |
| Directory | DirectoryPreview.tsx |
| Bundles | BundleRenderer.tsx |
| Window | QuickPreview.tsx; spacedriveapp/spacedrive-interface:apps/tauri/src/App.tsx:266-277@5bb883a |
| Keybinds | spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/registry.ts:124-130, 428-442@5bb883a |

### Wire ops

| Wire string | Input | Output read | Call site |
|---|---|---|---|
| `query:files.by_id` | `{file_id}` | `File` | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/QuickPreviewFullscreen.tsx:64-70@5bb883a (only when the file is not in `currentFiles`); spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/QuickPreview.tsx:87-97@5bb883a |
| `query:files.stream_url` (core) | `StreamUrlInput {path}` | `url` | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/useOriginalUrl.ts:41-44@5bb883a, only for remote files or platforms without `convertFileSrc` |
| `query:files.sidecars` | `{path}` | `content_uuid`, `sidecars[]` (to find `gaussian_splat`/`ply`) | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/ContentRenderer.tsx:77-80@5bb883a |
| `query:media.sidecars` | `{path}` | `transcript.segments[] {id, start_ms, end_ms, text}`, `proxy {variant, format, version}`, `shots.shots[]` | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/useMediaSidecars.ts:12-17@5bb883a (VideoPlayer, VideoControls, AudioPlayer) |
| `query:files.directory_listing` | `{path, limit: null, include_hidden: false, sort_by: 'modified', folders_first: true}` | `files[]` | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/DirectoryPreview.tsx:12-24@5bb883a, useNormalizedQuery resourceType `file`, pathScope the folder |
| `query:extensions.list` (core) | `{}` | `extensions[].kinds[]`, `viewers[]` | spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useExtensionKinds.ts:13-19@5bb883a |
| `action:thumbs.request.input`, `action:thumbstrips.request.input` | `{paths}`, `{path}` | tile identity | useHotThumb (image layer), useHotThumbstrip (scrubber) |

HTTP routes on the daemon server: `/sidecar/...`, `/hot-thumb/...`, `/hot-thumbstrip/...`, `/extension/...` (spacedriveapp/spacedrive-interface:packages/interface/src/contexts/ServerContext.tsx:170-216@5bb883a).

### Replicate

- [ ] **R-QP-1** Preview covers the workspace under the top bar; content padded between sidebar and inspector; padding animates 0.3 s; zoom removes side padding.
- [ ] **R-QP-2** Background per kind (video black, image black 95%, audio animated gradient, other black 90%).
- [ ] **R-QP-3** Fade in and out 0.2 s; no zoom-from-thumbnail.
- [ ] **R-QP-4** Top bar: prev/next arrows with divider (only when navigation exists), centered name, close X.
- [ ] **R-QP-5** Footer hint text exactly "ESC or Space to close · ← / → to navigate".
- [ ] **R-QP-6** Space opens with one selected file; Escape and Space close; arrows move the explorer selection and the preview follows; no wraparound.
- [ ] **R-QP-7** Renderer table by content kind; directory grid; document and default icon cards.
- [ ] **R-QP-8** Image: thumbnail first, original fades in 0.3 s after a 50 ms delay; zoom 1x to 5x, step 0.1, wheel delta/500, drag pan only when zoomed; + - 0 keys; zoom buttons and percent chip.
- [ ] **R-QP-9** Splat toggle when a splat sidecar exists.
- [ ] **R-QP-10** Video: autoplay; persisted volume and mute keys; proxy fallback with "Proxy" chip and the cannot-play message; controls auto-hide after 1 s while playing; progress bar with shot ticks and thumbstrip hover preview; keys Left/Right 5 s, Up/Down volume, M, F, C, L, T.
- [ ] **R-QP-11** Subtitles defaults (1.5 rem, bottom, 0.9 opacity) and settings popover ranges.
- [ ] **R-QP-12** Transcript panel 320 px, auto-follow with 3 s manual-scroll hold, click to seek.
- [ ] **R-QP-13** Audio: lyrics view or "No transcript"; 10 s skip; controls layout with 200 px side columns.
- [ ] **R-QP-14** Text: virtualized lines, line numbers, Prism highlighting.
- [ ] **R-QP-15** Error and loading states in the preview shell.

### Known gaps

| Gap | Where | GPUI |
|---|---|---|
| **G-QP-1** Space never toggles play in video or audio, because the preview shell captures Space and closes. The players' Space handlers and the README-style hints are dead. | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/QuickPreviewFullscreen.tsx:85-94@5bb883a vs spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/VideoPlayer.tsx:257-260@5bb883a, spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/AudioPlayer.tsx:67-70@5bb883a | Replicate: Space closes. Mark as known gap (users may expect Space to pause). |
| **G-QP-2** Left/Right in a video or audio preview both seek the media and move the explorer selection (grid and media views handle arrows at window level too), so the preview jumps to the next file while seeking. | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/VideoPlayer.tsx:261-274@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/GridView.tsx:242-284@5bb883a | Known gap; ask before choosing. Do not replicate the double action blindly. |
| **G-QP-3** Code highlighting effectively never applies: the text renderer derives the extension from `file.name.split('.').pop()`, but `name` has no extension, so it passes the stem (for example `main` for `main.rs`) as the language. Every text file therefore gets line numbers and no colors. | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/ContentRenderer.tsx:428, 447-451@5bb883a; core/src/domain/file.rs:277-283@723724b | Known gap. GPUI should use `file.extension`; flag the fix to a maintainer rather than silently diverging. |
| **G-QP-4** TextViewer replaces the line list with each streamed chunk instead of appending, so a file larger than one stream chunk shows only its last chunk. | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/TextViewer.tsx:43-55@5bb883a | Known gap; do not replicate. |
| **G-QP-5** Prism theme follows the OS color scheme, not the app theme. | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/prism.tsx:29-46@5bb883a | Known gap. |
| **G-QP-6** The top bar title shows the name without extension. | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/QuickPreviewFullscreen.tsx:141-148@5bb883a | Replicate as-is or fix with a maintainer's word; note it. |
| **G-QP-7** `useZoomPan` steps by 0.1 in floating point: 1 + 0.1 - 0.1 = 1.0000000000000002, so after one zoom in and one zoom out the image stays "zoomed" (reset button and "100%" chip show, pan stays). | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/useZoomPan.ts:27-40@5bb883a | Known gap; do not replicate. |
| **G-QP-8** Zoom level is not reset when moving to the next image; only the shell's padding flag resets. | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/QuickPreviewFullscreen.tsx:53-56@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/ContentRenderer.tsx:55-56@5bb883a | Known gap. |
| **G-QP-9** Browser fullscreen (F) only fullscreens the video element's container; the controls live outside it and disappear. | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/VideoPlayer.tsx:166-173@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/QuickPreviewFullscreen.tsx:253-274@5bb883a | Known gap. GPUI should decide native fullscreen behavior. |
| **G-QP-10** Audio gradient never pauses (the `.paused` class is defined but never applied). | spacedriveapp/spacedrive-interface:packages/interface/src/styles.css:82-84@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/QuickPreviewFullscreen.tsx:109@5bb883a | Known gap. |
| **G-QP-11** Audio volume does not persist, unlike video. | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/AudioPlayer.tsx:35-36@5bb883a | Known gap. |
| **G-QP-12** Subtitle font size comment says 0.8 to 2.0, slider goes to 2.5. | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/Subtitles.tsx:4@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/SubtitleSettingsMenu.tsx:47-48@5bb883a | Replicate the slider (2.5). |
| **G-QP-13** Documents (PDF, office) show only an icon card. | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/renderers.ts:69-73@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/ContentRenderer.tsx:406-423@5bb883a | Replicate as-is. |
| **G-QP-14** Directory preview items cannot be opened; the empty text says "No subdirectories" even though it lists files too. | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/DirectoryPreview.tsx:26-30, 55-73@5bb883a | Replicate text as-is; known gap. |
| **G-QP-15** Plain mesh previews have no on-screen controls or hints. | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/ContentRenderer.tsx:475-487@5bb883a | Replicate. |
| **G-QP-16** `SplatShimmerEffect.tsx` is unused ("Disabled for now"). | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/ContentRenderer.tsx:129-131@5bb883a | Do not port. |
| **G-QP-17** QuickPreviewModal and QuickPreviewOverlay are dead code; the window preview is never opened from the UI. | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/index.ts:2-3@5bb883a; spacedriveapp/spacedrive-interface:apps/tauri/src-tauri/src/windows.rs:217-218@5bb883a | Do not port the dead ones. |
| **G-QP-18** Extension viewer bundles are JS modules. | BundleRenderer.tsx | GPUI cannot host them; fall back to parent renderer. |

### States to compare in the React app

- Image preview: `/explorer`, Photos, select a photo, press Space.
- Image zoomed 200% with the reset button and percent chip: press `=` ten times.
- Video preview with controls visible and the scrubber hover preview: Videos, select a video, Space, hover the progress bar.
- Video with transcript panel and subtitles (needs a transcribed video; run Transcribe from the inspector first).
- Subtitle settings popover: click the gear.
- Audio preview, playing, over the gradient: Music, select a track, Space.
- Text/code preview: Code/sqlite, select a `.c` file, Space (shows the missing highlighting).
- Directory preview: select the Code folder, Space.
- Document card: Documents, select a PDF, Space.
- Loading state: open a search hit for a file outside the listing (search view).
- Light theme over an image (the preview is always dark).
