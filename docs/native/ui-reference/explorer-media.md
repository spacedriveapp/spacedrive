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

- Container `absolute inset-0 overflow-auto` with `contain: strict` (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:369-376@5bb883a`).
- Gap is fixed at 1px (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:52-53@5bb883a`).
- Columns `max(4, floor(W / (gridSize + 1)))`; item size `floor((W - (columns - 1)) / columns)`; before the width is known, 8 columns at `gridSize` (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:198-208@5bb883a`). Default gridSize 120 at W = 1000 gives 8 columns of 124px.
- Items are absolutely placed: `top = row.start`, `left = col * (itemSize + 1)`, `width = height = itemSize` (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:397-431@5bb883a`). Row pitch `itemSize + 1`. Overscan `max(10, 3 * rows per viewport)` (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:213-229@5bb883a`).
- Tile (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/MediaViewItem.tsx:61-119@5bb883a`): `relative overflow-hidden cursor-pointer w-full h-full group`. The thumbnail fills the square with `object-cover` and no border or radius (`frameClassName="w-full h-full object-cover"`); the fallback icon is drawn at 50% of the tile (`iconScale 0.5`).
- Selected: `ring-2 ring-accent ring-inset`, a 10% accent overlay, and a 20px accent circle at top left (4px inset) with a 12px white check (stroke 3).
- Focused and not selected: `ring-2 ring-accent/50 ring-inset`.
- Hover: a bottom gradient `from-black/70 to-transparent`, `px-2 py-1.5`, with the full name `text-white text-xs font-medium truncate`, fading in over 150ms.
- Video duration badge when `video_media_data.duration_seconds` is truthy: `absolute bottom-1 right-1 px-1.5 py-0.5 rounded bg-black/80 text-white text-[10px] font-medium backdrop-blur-sm tabular-nums`, format `m:ss` (minutes are not split into hours) (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/MediaViewItem.tsx:8-12@5bb883a`, `:87-92`).
- Date header: a sticky element at the top left of the scroll area (`sticky top-3 left-3 z-20 pointer-events-none`, `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:377-380@5bb883a`). `DateHeader` is 75px tall with 20px padding, text `text-xl font-semibold` (20px). Not stuck: `text-ink`, no backdrop. Stuck (an IntersectionObserver with `rootMargin: -52px 0 0 0`, threshold 1, reports it out of view): `text-white` over a `bg-gradient-to-b from-black/60 to-transparent` layer; both transitions 500ms. Without a date it reads "No date" at 75% opacity (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/DateHeader.tsx:4-51@5bb883a`).
- Date text (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/utils.ts:3-34@5bb883a`), en-US: one date `December 4, 2026`; a range `<from> - <to>` where `to` is always `month long, day, year` and `from` is the day alone (same month and year), adds a short month when months differ, and adds the year when years differ, for example `1 - December 4, 2026` or `Nov 28 - December 4, 2026`.
- Loading: centered "Loading media..." in `text-ink-dull` (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:335-341@5bb883a`).
- No folder: "No folder selected" (`text-lg`) over "Select a place from the sidebar to view media" (`text-sm`), `gap-2`, `text-ink-dull` (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:345-354@5bb883a`).
- Empty: "No media files found" over "No images or videos match your search" (search) or "No images or videos in this folder" (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:356-367@5bb883a`).

### Behavior

1. Data: in browse, `files.media_listing` over the current folder and all descendants, up to 10,000 items, sorted by the tab sort (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:71-87@5bb883a`). In search, collection, and source modes it takes the explorer files and, for those modes, keeps only items whose extension is in a fixed list (`jpg jpeg png gif webp heic heif svg bmp tiff mp4 mov avi mkv webm m4v flv wmv`) (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:18-25@5bb883a`, `:62-98`).
2. The list is reversed so the oldest item is at the top and the newest at the bottom (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:89-98@5bb883a`). On first show of each listing (key = sort + path or mode), it scrolls to the last row, aligned to the end, once; later data updates and resizes never jump (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:237-251@5bb883a`).
3. Sort: entering media view with a sort it does not offer switches the tab sort to `datetaken` (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:39-50@5bb883a`).
4. The date header shows the date range of the rows currently in view, based on `modified_at` truncated to local midnight, regardless of sort (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:257-331@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/utils.ts:36-45@5bb883a`).
5. Click selects (Cmd/Ctrl multi, Shift range). Right-click selects if needed and opens the file context menu (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/MediaViewItem.tsx:44-59@5bb883a`).
6. Arrow keys (window listener): Left/Right by 1, Up/Down by columns, select the target, smooth-scroll into view (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:136-196@5bb883a`).
7. Video scrubbing works in square mode over the whole tile once a thumbnail is loaded (section 5).

### Source

| Part | Citation |
|---|---|
| Layout math | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:198-229@5bb883a` |
| Data and reversal | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:62-102@5bb883a` |
| Initial scroll to bottom | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:237-251@5bb883a` |
| Visible date range | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:257-331@5bb883a` |
| States | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:333-367@5bb883a` |
| Tile | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/MediaViewItem.tsx:61-119@5bb883a` |
| Date header | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/DateHeader.tsx:4-51@5bb883a` |
| Date format | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/utils.ts:3-45@5bb883a` |

### Wire ops

| Wire string | Input | Output fields read | Call site |
|---|---|---|---|
| `query:files.media_listing` | `MediaListingInput {path, include_descendants:true, media_types:null, limit:10000, sort_by}` | `files` | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:71-87@5bb883a` (subscription `resource_type:"file"`, `path_scope`, `include_descendants:true`) |
| (explorer files) | search, collection, source | `files` | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:63@5bb883a` |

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
- **G-MEDIA-2** The date header always uses `modified_at` even when sorting by date taken or created (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/utils.ts:36-39@5bb883a`, comment says it is temporary).
- **G-MEDIA-3** The duration badge shows `0` text for a zero duration because of `{duration && ...}` (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/MediaViewItem.tsx:88@5bb883a`), and shows `75:12` instead of `1:15:12` for long videos. Bugs.
- **G-MEDIA-4** The media extension filter for search, collection, and source modes is a hard-coded list that ignores content kind (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:18-25@5bb883a`).
- **G-MEDIA-5** The tile is `cursor-pointer`, unlike every other view.
- **G-MEDIA-6** The view is `absolute inset-0` against the explorer frame, so in browse mode it can cover the plan preview and permission banners (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/ExplorerView.tsx:419-454@5bb883a`). Verify with a screenshot.
- **G-MEDIA-7** The sticky date header takes 75px of layout height above the first row.

### States to compare in the React app

- Media view of the home folder (all descendants): Views, Media at "Demo Home".
- Media view scrolled to the top (date header not stuck) and in the middle (stuck, white on gradient).
- Media view with two tiles selected and one focused by arrow keys.
- Hover over a tile showing the name overlay.
- Videos folder in media view to show duration badges.
- Media "Thumbnail Size" at 80 and 400.
