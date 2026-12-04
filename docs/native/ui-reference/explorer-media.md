# Media view

Part of the [React UI reference](README.md). The media view: the tight photo grid, date headers, and tile states.

Replicate items are numbered `R-MEDIA-n` and known gaps `G-MEDIA-n`. Cite them in GPUI pull requests and tick the page in [PARITY.md](PARITY.md).

## Screenshots

Captured from the React web build against the demo library at 1280 by 800, 1x. See [README.md](README.md#screenshots) for how they were made.

| State | Dark | Light |
|---|---|---|
| Media view of `Photos` (all descendants) | ![media-photos, dark](shots/media-photos--dark.webp) | ![media-photos, light](shots/media-photos--light.webp) |

## 8. Media view

### Looks

- Container `absolute inset-0 overflow-auto` with `contain: strict` (`packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:369-376@723724b`).
- Gap is fixed at 1px (`packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:52-53@723724b`).
- Columns `max(4, floor(W / (gridSize + 1)))`; item size `floor((W - (columns - 1)) / columns)`; before the width is known, 8 columns at `gridSize` (`packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:198-208@723724b`). Default gridSize 120 at W = 1000 gives 8 columns of 124px.
- Items are absolutely placed: `top = row.start`, `left = col * (itemSize + 1)`, `width = height = itemSize` (`packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:397-431@723724b`). Row pitch `itemSize + 1`. Overscan `max(10, 3 * rows per viewport)` (`packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:213-229@723724b`).
- Tile (`packages/interface/src/routes/explorer/views/MediaView/MediaViewItem.tsx:61-119@723724b`): `relative overflow-hidden cursor-pointer w-full h-full group`. The thumbnail fills the square with `object-cover` and no border or radius (`frameClassName="w-full h-full object-cover"`); the fallback icon is drawn at 50% of the tile (`iconScale 0.5`).
- Selected: `ring-2 ring-accent ring-inset`, a 10% accent overlay, and a 20px accent circle at top left (4px inset) with a 12px white check (stroke 3).
- Focused and not selected: `ring-2 ring-accent/50 ring-inset`.
- Hover: a bottom gradient `from-black/70 to-transparent`, `px-2 py-1.5`, with the full name `text-white text-xs font-medium truncate`, fading in over 150ms.
- Video duration badge when `video_media_data.duration_seconds` is truthy: `absolute bottom-1 right-1 px-1.5 py-0.5 rounded bg-black/80 text-white text-[10px] font-medium backdrop-blur-sm tabular-nums`, format `m:ss` (minutes are not split into hours) (`packages/interface/src/routes/explorer/views/MediaView/MediaViewItem.tsx:8-12@723724b`, `:87-92`).
- Date header: a sticky element at the top left of the scroll area (`sticky top-3 left-3 z-20 pointer-events-none`, `packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:377-380@723724b`). `DateHeader` is 75px tall with 20px padding, text `text-xl font-semibold` (20px). Not stuck: `text-ink`, no backdrop. Stuck (an IntersectionObserver with `rootMargin: -52px 0 0 0`, threshold 1, reports it out of view): `text-white` over a `bg-gradient-to-b from-black/60 to-transparent` layer; both transitions 500ms. Without a date it reads "No date" at 75% opacity (`packages/interface/src/routes/explorer/views/MediaView/DateHeader.tsx:4-51@723724b`).
- Date text (`packages/interface/src/routes/explorer/views/MediaView/utils.ts:3-34@723724b`), en-US: one date `December 4, 2026`; a range `<from> - <to>` where `to` is always `month long, day, year` and `from` is the day alone (same month and year), adds a short month when months differ, and adds the year when years differ, for example `1 - December 4, 2026` or `Nov 28 - December 4, 2026`.
- Loading: centered "Loading media..." in `text-ink-dull` (`packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:335-341@723724b`).
- No folder: "No folder selected" (`text-lg`) over "Select a place from the sidebar to view media" (`text-sm`), `gap-2`, `text-ink-dull` (`packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:345-354@723724b`).
- Empty: "No media files found" over "No images or videos match your search" (search) or "No images or videos in this folder" (`packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:356-367@723724b`).

### Behavior

1. Data: in browse, `files.media_listing` over the current folder and all descendants, up to 10,000 items, sorted by the tab sort (`packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:71-87@723724b`). In search, collection, and source modes it takes the explorer files and, for those modes, keeps only items whose extension is in a fixed list (`jpg jpeg png gif webp heic heif svg bmp tiff mp4 mov avi mkv webm m4v flv wmv`) (`packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:18-25@723724b`, `:62-98`).
2. The list is reversed so the oldest item is at the top and the newest at the bottom (`packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:89-98@723724b`). On first show of each listing (key = sort + path or mode), it scrolls to the last row, aligned to the end, once; later data updates and resizes never jump (`packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:237-251@723724b`).
3. Sort: entering media view with a sort it does not offer switches the tab sort to `datetaken` (`packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:39-50@723724b`).
4. The date header shows the date range of the rows currently in view, based on `modified_at` truncated to local midnight, regardless of sort (`packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:257-331@723724b`, `packages/interface/src/routes/explorer/views/MediaView/utils.ts:36-45@723724b`).
5. Click selects (Cmd/Ctrl multi, Shift range). Right-click selects if needed and opens the file context menu (`packages/interface/src/routes/explorer/views/MediaView/MediaViewItem.tsx:44-59@723724b`).
6. Arrow keys (window listener): Left/Right by 1, Up/Down by columns, select the target, smooth-scroll into view (`packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:136-196@723724b`).
7. Video scrubbing works in square mode over the whole tile once a thumbnail is loaded (section 5).

### Source

| Part | Citation |
|---|---|
| Layout math | `packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:198-229@723724b` |
| Data and reversal | `packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:62-102@723724b` |
| Initial scroll to bottom | `packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:237-251@723724b` |
| Visible date range | `packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:257-331@723724b` |
| States | `packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:333-367@723724b` |
| Tile | `packages/interface/src/routes/explorer/views/MediaView/MediaViewItem.tsx:61-119@723724b` |
| Date header | `packages/interface/src/routes/explorer/views/MediaView/DateHeader.tsx:4-51@723724b` |
| Date format | `packages/interface/src/routes/explorer/views/MediaView/utils.ts:3-45@723724b` |

### Wire ops

| Wire string | Input | Output fields read | Call site |
|---|---|---|---|
| `query:files.media_listing` | `MediaListingInput {path, include_descendants:true, media_types:null, limit:10000, sort_by}` | `files` | `packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:71-87@723724b` (subscription `resource_type:"file"`, `path_scope`, `include_descendants:true`) |
| (explorer files) | search, collection, source | `files` | `packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:63@723724b` |

### Replicate

- [ ] **R-MEDIA-1** 1px gaps, at least 4 columns, tiles stretched to fill the width exactly. (8)
- [ ] **R-MEDIA-2** Oldest first, start scrolled to the bottom once per listing. (8)
- [ ] **R-MEDIA-3** Square cover thumbnails without frame; icon fallback at half size. (8)
- [ ] **R-MEDIA-4** Selected: inset 2px accent ring, 10% accent wash, 20px check badge top left. (8)
- [ ] **R-MEDIA-5** Focused only: inset 2px ring at 50% accent. (8)
- [ ] **R-MEDIA-6** Hover name overlay with black gradient. (8)
- [ ] **R-MEDIA-7** Duration badge `m:ss` bottom right. (8)
- [ ] **R-MEDIA-8** Sticky date range header, top left, 20px semibold, switches to white over a dark gradient once stuck; formats as specified. (8)
- [ ] **R-MEDIA-9** Loading, no-folder, and empty texts. (8)

### Known gaps

- **G-MEDIA-1** Double-click does nothing on a tile (no open, no Quick Preview); items cannot be dragged; there is no marquee select; no rename. Anti-Finder for a photo roll. List; decide before replicating.
- **G-MEDIA-2** The date header always uses `modified_at` even when sorting by date taken or created (`packages/interface/src/routes/explorer/views/MediaView/utils.ts:36-39@723724b`, comment says it is temporary).
- **G-MEDIA-3** The duration badge shows `0` text for a zero duration because of `{duration && ...}` (`packages/interface/src/routes/explorer/views/MediaView/MediaViewItem.tsx:88@723724b`), and shows `75:12` instead of `1:15:12` for long videos. Bugs.
- **G-MEDIA-4** The media extension filter for search, collection, and source modes is a hard-coded list that ignores content kind (`packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:18-25@723724b`).
- **G-MEDIA-5** The tile is `cursor-pointer`, unlike every other view.
- **G-MEDIA-6** The view is `absolute inset-0` against the explorer frame, so in browse mode it can cover the plan preview and permission banners (`packages/interface/src/routes/explorer/ExplorerView.tsx:419-454@723724b`). Verify with a screenshot.
- **G-MEDIA-7** The sticky date header takes 75px of layout height above the first row.

### States to compare in the React app

- Media view of the home folder (all descendants): Views, Media at "Demo Home".
- Media view scrolled to the top (date header not stuck) and in the middle (stuck, white on gradient).
- Media view with two tiles selected and one focused by arrow keys.
- Hover over a tile showing the name overlay.
- Videos folder in media view to show duration badges.
- Media "Thumbnail Size" at 80 and 400.
