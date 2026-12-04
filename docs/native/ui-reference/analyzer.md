# Analyzer (Usage)

Part of the [React UI reference](README.md). The storage usage analyzer and its sunburst.

Replicate items are numbered `R-ANLZ-n` and known gaps `G-ANLZ-n`. Cite them in GPUI pull requests and tick the page in [PARITY.md](PARITY.md).

## Screenshots

Captured from the React web build against the demo library at 1280 by 800, 1x. See [README.md](README.md#screenshots) for how they were made.

| State | Dark | Light |
|---|---|---|
| Analyzer (`/analyzer`) | ![analyzer, dark](shots/analyzer--dark.webp) | ![analyzer, light](shots/analyzer--light.webp) |

## 4. Analyzer (`/analyzer`, "Usage")

### Looks

- No top bar items. The page draws its own header under the bar with `p-8 pt-[52px]` (spacedriveapp/spacedrive-interface:packages/interface/src/routes/analyzer/index.tsx:39, 149@5bb883a).
- Grid view (no `?path`), lines 30-73:
  - Breadcrumb: a "Storage" text button (`text-ink-dull hover:bg-app-hover hover:text-ink rounded-md px-2 py-1 text-sm`) that goes to `/sources`, then "/" in `text-ink-faint`, then `h1` "Usage" in `text-ink text-xl font-semibold`.
  - Subtitle "See what occupies each indexed source, including sources that are offline." in `text-ink-faint mt-1 text-sm`.
  - Empty: "Nothing indexed yet. Track storage and it appears here." centered, `mt-16`.
  - Grid `mt-8 grid grid-cols-[repeat(auto-fill,minmax(220px,1fr))] gap-4`.
- Source card (lines 75-124):
  - A button `border-app-line/60 bg-app-box/40 hover:border-app-line hover:bg-app-box flex flex-col items-center rounded-lg border p-4`, at 70% opacity when the source is not attached.
  - It holds a 170 px sunburst. Until the size tree loads, a 170 px box shows a 40 px HardDrive in `text-ink-faint/40`.
  - Below it: the name (last path segment) in `text-ink text-sm font-medium truncate`, with a 14 px Plugs icon titled "Not plugged in" when detached. Then "{size} · {n} items" in `text-ink-faint text-xs`. When the size is unknown the page shows `"\u2014"`.
- Detail view (`?path=...`), lines 126-247:
  - Header row: a "All drives" button with a 16 px ArrowLeft, an "Up" button shown only when the path has a parent, and the full path in `text-ink-faint truncate text-sm`.
  - Center: a 440 px sunburst with a centered overlay showing the hovered slice's label (or the root name) in `text-ink text-sm font-semibold` (max 120 px) and its size in `text-ink-faint text-xs`.
  - Right of the sunburst is a list (`w-72 max-h-[440px] overflow-y-auto`) of the root's children. Each row is a button with the name in `text-ink-dull text-sm` and the size in `text-ink-faint text-xs tabular-nums`. The list ends with "everything else" with `other_size` when that is above 0. The sunburst and the list are spaced by `gap-10`.
- Sunburst (spacedriveapp/spacedrive-interface:packages/interface/src/routes/analyzer/Sunburst.tsx@5bb883a):
  - Pure SVG with two rings. With size `s`: inner radius `0.18s`, ring 1 outer radius `0.32s`, ring 2 from `0.32s + 1` to `0.47s` (lines 161-164, 177-184).
  - Ring 1 has opacity 0.9 and ring 2 has 0.55. Directory slices get `cursor-pointer hover:opacity-100` (lines 186-191).
  - Palette by child index: `#5B8DEF #9B7BEF #EF7BA8 #EFA35B #4FC1A6 #E5C558 #6ECFF6 #C98BDB #8BD17C #E58888`. "other" slices use `hsla(220, 10%, 55%, 0.35)` (lines 11-24).
  - Grandchildren take their parent's color. Each slice has a `<title>` with its label (line 196).

### Behavior

- Slice building (spacedriveapp/spacedrive-interface:packages/interface/src/routes/analyzer/Sunburst.tsx:66-149@5bb883a):
  - `total = max(root.size, sum(children.size) + root.other_size)`.
  - Children under 0.4% of the total (`MIN_FRACTION = 0.004`) are skipped, but their angle is still advanced, which leaves a gap.
  - Each directory child's children fill its arc in proportion to their size, followed by the child's own `other_size` slice.
  - `root.other_size` becomes a final "other" slice in ring 1.
  - Angles start at 12 o'clock and go clockwise (`frac * 2π - π/2`).
- Clicking a directory slice or a directory row in the list sets `?path={child.path}` (spacedriveapp/spacedrive-interface:packages/interface/src/routes/analyzer/index.tsx:176, 196-197@5bb883a). "Up" goes to the path minus its last segment (line 146). "All drives" clears the param.
- Clicking a file row navigates to the explorer at `{Physical: {device_slug: "local", path: <parent of the file>}}`. At a top-level path, where `parent` is empty, it navigates to `child.path` itself (spacedriveapp/spacedrive-interface:packages/interface/src/routes/analyzer/index.tsx:198-220@5bb883a).
- Hovering a slice updates the center label. Leaving it restores the root name and size.
- The grid loads `files.size_tree` per card with `depth: 2, top: 8`. The detail view uses `depth: 3, top: 16` (spacedriveapp/spacedrive-interface:packages/interface/src/routes/analyzer/index.tsx:82-85, 139-142@5bb883a).

### Source

| What | File:line |
|---|---|
| Route | spacedriveapp/spacedrive-interface:packages/interface/src/router.tsx:62-65@5bb883a |
| Grid vs detail switch | spacedriveapp/spacedrive-interface:packages/interface/src/routes/analyzer/index.tsx:15-28@5bb883a |
| Grid | spacedriveapp/spacedrive-interface:packages/interface/src/routes/analyzer/index.tsx:30-73@5bb883a |
| Source card | spacedriveapp/spacedrive-interface:packages/interface/src/routes/analyzer/index.tsx:75-124@5bb883a |
| Detail | spacedriveapp/spacedrive-interface:packages/interface/src/routes/analyzer/index.tsx:126-247@5bb883a |
| Sunburst | spacedriveapp/spacedrive-interface:packages/interface/src/routes/analyzer/Sunburst.tsx:11-201@5bb883a |
| Entry point | Storage top bar ChartPieSlice (spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/index.tsx:91-95@5bb883a) |

### Wire ops

| Wire string | Input | Output fields used | Call site |
|---|---|---|---|
| `query:core.index_status` (core) | `{}` | `sources[].{id, root, attached, total_bytes, entry_count}` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/analyzer/index.tsx:32-35@5bb883a |
| `query:files.size_tree` (core) | `{path: root, depth: 2, top: 8}` (card); `{path, depth: 3, top: 16}` (detail) | `root: SizeNode {name, path, size, is_dir, children, other_size}` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/analyzer/index.tsx:82-85, 139-142@5bb883a |

### Replicate

- [ ] **R-ANLZ-1** Header with the Storage / Usage breadcrumb and subtitle, without top bar items.
- [ ] **R-ANLZ-2** Auto-fill grid of 220 px minimum cards, each with a 170 px sunburst, the name, the Plugs icon when detached, and "size · items".
- [ ] **R-ANLZ-3** Detail with All drives, Up, the path, a 440 px sunburst with the hover center label, the child list, and "everything else".
- [ ] **R-ANLZ-4** Sunburst geometry, palette, opacities, minimum fraction and "other" slices exactly as above.
- [ ] **R-ANLZ-5** The URL param `path` drives grid vs detail, so the browser back button works.

### Known gaps

| Gap | Source | Call |
|---|---|---|
| **G-ANLZ-1** A slice that covers the whole circle (start 0, end 1) draws nothing, because the SVG arc's start and end points coincide. A folder whose only child holds all bytes renders an empty ring. | spacedriveapp/spacedrive-interface:packages/interface/src/routes/analyzer/Sunburst.tsx:38-64@5bb883a | known gap |
| **G-ANLZ-2** The file-row link hard-codes `device_slug: "local"` and splits on "/" only, which breaks Windows paths and paired devices. | spacedriveapp/spacedrive-interface:packages/interface/src/routes/analyzer/index.tsx:198-220, 87, 146@5bb883a | known gap |
| **G-ANLZ-3** "Up" can climb above the source root, because it only strips one segment. | spacedriveapp/spacedrive-interface:packages/interface/src/routes/analyzer/index.tsx:146, 157-164@5bb883a | replicate-as-is |
| **G-ANLZ-4** No loading or error state in the detail view; the page is blank until the tree arrives. | spacedriveapp/spacedrive-interface:packages/interface/src/routes/analyzer/index.tsx:172-179@5bb883a | known gap |
| **G-ANLZ-5** Not attached sources are dimmed to 70% but still open. | spacedriveapp/spacedrive-interface:packages/interface/src/routes/analyzer/index.tsx:92-94@5bb883a | replicate-as-is |

### States to compare in the React app

- `/analyzer` with the Demo Home source card.
- Click the card for the detail view and hover a slice (for example Code).
- Click into Code/sqlite to show depth navigation and the "Up" button.
