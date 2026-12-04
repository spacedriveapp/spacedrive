# Size view

Part of the [React UI reference](README.md). The size view: the bubble layout of folder and file sizes, zoom, and its controls.

Replicate items are numbered `R-SIZE-n` and known gaps `G-SIZE-n`. Cite them in GPUI pull requests and tick the page in [PARITY.md](PARITY.md).

## Screenshots

Captured from the React web build against the demo library at 1280 by 800, 1x. See [README.md](README.md#screenshots) for how they were made.

| State | Dark | Light |
|---|---|---|
| Size view of the source root | ![size-root, dark](shots/size-root--dark.webp) | ![size-root, light](shots/size-root--light.webp) |

## 10. Size view

### Looks

- Rendered in a portal into `#size-view-layer`, an `absolute inset-0 z-[35]` layer that covers the whole workspace under the top bar (`packages/interface/src/ShellLayout.tsx:153-156@723724b`; `packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:332-336@723724b`, `:1154`). Content pads left by the sidebar overlay width, right by the inspector overlay width, top by 56px, with a 0.3s ease-out padding transition (`packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:1073-1081@723724b`).
- An SVG fills that area (`font-family: system-ui, sans-serif`). Bubbles come from `d3.pack().size([width, height]).padding(3)` over one flat level (`packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:762-766@723724b`).
- Bubble data: every folder, plus the largest files with `size > 0`, up to `sizeViewItemLimit` (default 500) total. A folder's value is `max(size, 2.5% of the average size of the kept files)`, average defaults to 1 MB when no files (`packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:710-745@723724b`).
- Circle: `fill-opacity 0.4`; folders use a radial gradient (cx 30%, cy 30%, r 70%; stops `accent-faint` 0%, `accent` 50%, `accent-deep` 100%); files use a fill picked by extension class (`packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:65-113@723724b`, `:526-551`, `:785-794`):

| Extensions | Tailwind fill |
|---|---|
| jpg jpeg png gif svg webp heic | `bg-app-light-box` |
| mp4 mov avi mkv webm | `bg-app-selected` |
| mp3 wav flac aac ogg | `bg-app-hover` |
| pdf doc docx txt md | `bg-app-active` |
| js ts jsx tsx py rs go java cpp | `bg-app-input` |
| zip tar gz rar 7z | `bg-app-button` |
| other | `bg-app-box` |

- Labels (white, weight 600, counter-scaled so they keep screen size): hidden below an on-screen radius of 25px; name font 11px above radius 80, 10px above 50, else 9px; the name is cut to `floor(r / 5)` characters plus "..."; above radius 40 a second line with `formatBytes(value)` at weight 700, 14px below. When the radius is above 40, labels sit at `y = r * 0.55` (`packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:557-617@723724b`).
- Thumbnail overlay: for bubbles with on-screen radius above 40px, a `Thumb` of size `min(r * 0.9, 400)` placed with its center at the bubble x and its top at `y - 0.6 * size`, `rounded-lg overflow-hidden`, `drop-shadow-lg`, frame `border-0 bg-transparent rounded-lg`, icon scale 0.7 (`packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:142-298@723724b`, `:470-513`).
- Hover: circle `filter: brightness(1.15)` over 150ms (`packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:893-901@723724b`).
- Selected: accent stroke, width `4 / k` so it stays 4px on screen (`packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:1008-1032@723724b`).
- Tooltip (SVG title): `name` newline `size` (`packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:903-908@723724b`).
- Footer controls: `absolute bottom-4`, right edge at inspector width + 16px, `bg-app-box/95 border-app-line rounded-lg border p-1.5 shadow-lg backdrop-blur-lg`, gap 8px: a pair Minus / Plus, then ArrowsOut "Fit to View", ArrowCounterClockwise "Reset Zoom", and the zoom label `{k.toFixed(1)}x` in `text-ink-dull text-xs font-medium` (`packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:1117-1149@723724b`).
- Empty after load: centered "No files with size data to display" in `text-ink-dull` (`packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:1106-1115@723724b`).

### Behavior

1. Zoom and pan: d3 zoom with scale 0.1 to 100; wheel and pinch zoom, drag pans. Wheel over a thumbnail is forwarded to the SVG (`packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:186-192@723724b`, `:634-650`).
2. Click a bubble or its thumbnail: select (Cmd, Ctrl, or Shift toggle multi; there is no range). Without modifiers, 200ms later the view animates over 400ms so the bubble's diameter is 40% of `min(width, height)`, centered (`packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:795-853@723724b`, `:193-248`).
3. Double-click a folder bubble: cancel the pending zoom and navigate into it (`packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:854-867@723724b`).
4. Double-click empty SVG space: reset zoom to identity over 300ms (`packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:652-661@723724b`).
5. Right-click: select if needed, then the file context menu on the next tick (`packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:868-892@723724b`).
6. Buttons: zoom out by 1/1.3 over 200ms (disabled at k <= 0.1), zoom in by 1.3 (disabled at k >= 100), Fit to View to identity over 500ms, Reset Zoom to identity over 300ms (`packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:1034-1068@723724b`).
7. The transform is saved per tab on every zoom event and restored once per tab; navigating to a new path within the tab resets it (`packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:637-647@723724b`, `:672-708`, `:990-1006`).
8. Thumbnail overlays are draggable files; when dragged they render at 40% opacity (`packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:157-185@723724b`).
9. Resizing the panels repacks bubbles without resetting the camera (`packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:404-419@723724b`, `:988`).

### Source

| Part | Citation |
|---|---|
| Portal and padding | `packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:332-336@723724b`, `:1070-1155` |
| Color classes and gradient | `packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:31-113@723724b`, `:526-551` |
| Bubble data | `packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:710-745@723724b` |
| Pack and circles | `packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:747-988@723724b` |
| Labels | `packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:557-617@723724b` |
| Thumbnail overlays | `packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:142-298@723724b`, `:470-513` |
| Zoom, buttons | `packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:634-670@723724b`, `:1034-1068` |
| Shell layer | `packages/interface/src/ShellLayout.tsx:153-156@723724b` |

### Wire ops

| Wire string | Input | Output fields read | Call site |
|---|---|---|---|
| `query:files.directory_listing` | `{path, limit:null, include_hidden:false, sort_by, folders_first}` (no overlay) | `files[].{id, name, size, kind, sd_path, extension}` | `packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:344-358@723724b` |
| (explorer files in search mode) | section 3 | `files` | `packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:324@723724b` |

### Replicate

- [ ] **R-SIZE-1** Circle pack with padding 3 over folders plus the largest files up to the item limit; folder minimum value rule. (10)
- [ ] **R-SIZE-2** 40% fill opacity; folder radial accent gradient; selection stroke 4px on screen. (10)
- [ ] **R-SIZE-3** Label thresholds 25/40/50/80 and truncation to r/5 characters. (10)
- [ ] **R-SIZE-4** Thumbnails above 40px radius at min(0.9r, 400). (10)
- [ ] **R-SIZE-5** Click selects then zooms to 40% after 200ms; double-click folder navigates; double-click empty resets. (10)
- [ ] **R-SIZE-6** Footer controls and zoom label, per-tab transform. (10)

### Known gaps

- **G-SIZE-1** Folder gradient is broken: the code wraps CSS variables in `hsl(...)` but the built CSS stores them as hex (`--color-accent:#2499ff`), so the stop colors are invalid (`packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:49-63@723724b`). Expect black folder bubbles at 40% opacity. Verify by screenshot; do not replicate a broken fill.
- **G-SIZE-2** File colors never apply: the code reads the extension from `file.name`, which is the stem without extension, so every file uses `bg-app-box` (`packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:68@723724b`). Bug.
- **G-SIZE-3** Bubble labels show the stem without extension.
- **G-SIZE-4** "Fit to View" and "Reset Zoom" do the same thing.
- **G-SIZE-5** `SizeCircle.tsx` (221 lines) is unused (`packages/interface/src/routes/explorer/views/SizeView/SizeCircle.tsx@723724b`).
- **G-SIZE-6** No keyboard navigation.

### States to compare in the React app

- Size view at "Demo Home": Views, Size.
- Size view zoomed into one bubble (click it once).
- Size view of Code/sqlite/test (1,297 files, 500 item limit).
- Items Shown slider moved to 50.
