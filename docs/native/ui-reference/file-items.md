# File items: thumbnails, icons, labels, badges

Part of the [React UI reference](README.md). Everything drawn for one file item in any view: thumbnail versus kind icon, the label and its truncation, size and date formatting, badges and overlays, the inline rename field, and plan preview marks.

Replicate items are numbered `R-ITEM-n` and known gaps `G-ITEM-n`. Cite them in GPUI pull requests and tick the page in [PARITY.md](PARITY.md).

## Screenshots

Captured from the React web build against the demo library at 1280 by 800, 1x. See [README.md](README.md#screenshots) for how they were made.

| State | Dark | Light |
|---|---|---|
| Grid of `Downloads` (mixed kinds) | ![grid-downloads, dark](shots/grid-downloads--dark.webp) | ![grid-downloads, light](shots/grid-downloads--light.webp) |
| Grid of `Documents/PDFs` (kind icons, no PDF thumbnails in the Linux-built snapshot) | ![grid-pdfs, dark](shots/grid-pdfs--dark.webp) | ![grid-pdfs, light](shots/grid-pdfs--light.webp) |
| Grid of `Documents/Books` (text files) | ![grid-books, dark](shots/grid-books--dark.webp) | ![grid-books, light](shots/grid-books--light.webp) |
| Grid of `Documents/Design` (SVG thumbnails) | ![grid-design-svg, dark](shots/grid-design-svg--dark.webp) | ![grid-design-svg, light](shots/grid-design-svg--light.webp) |
| Grid of `Code/sqlite` (folders and code files with badges) | ![grid-code, dark](shots/grid-code--dark.webp) | ![grid-code, light](shots/grid-code--light.webp) |
| Grid of `Music` (audio kind icons) | ![grid-music, dark](shots/grid-music--dark.webp) | ![grid-music, light](shots/grid-music--light.webp) |
| Grid of `Videos/Clips` (video thumbnails and duration badges) | ![grid-videos, dark](shots/grid-videos--dark.webp) | ![grid-videos, light](shots/grid-videos--light.webp) |
| Pointer over a video card (hover scrub) | ![grid-video-scrub, dark](shots/grid-video-scrub--dark.webp) | ![grid-video-scrub, light](shots/grid-video-scrub--light.webp) |
| 200-character names in `Documents/Archive` | ![grid-long-names, dark](shots/grid-long-names--dark.webp) | ![grid-long-names, light](shots/grid-long-names--light.webp) |
| Inline rename in grid (select, Enter) | ![rename-inline, dark](shots/rename-inline--dark.webp) | ![rename-inline, light](shots/rename-inline--light.webp) |

## 5. File item primitives: thumbnail, kind icon, label, formatting

### Looks

Thumbnail box (`File.Thumb`, `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/Thumb.tsx:21-192@5bb883a`):

- A square `size x size` box (min, max, width, height all `size`), flex centered, `pointer-events-none`, no shrink or grow (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/Thumb.tsx:118-132@5bb883a`). Default `size` 100.
- Layer 1, kind icon: `<img>` `object-contain`, width and height `size * iconScale` (capped at 100%), `transition-opacity`. It turns `opacity-0` only after a thumbnail image has loaded (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/Thumb.tsx:135-151@5bb883a`).
- Layer 2, thumbnail: `<img>` `absolute inset-0 m-auto max-h-full max-w-full object-contain transition-opacity`, starts at `opacity-0` until loaded. Default frame `border border-app-line/50 bg-app-box/30` with border radius `min(8, max(2, size * 0.08))` px. A caller can pass `frameClassName` to replace the frame and the radius (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/Thumb.tsx:115-116@5bb883a`, `:153-171`).
- Layer 3, code badge: when the icon is the generic `Document` icon, the item is a `File`, the content kind is `code`, `document`, or `config`, and a Bearded icon matches the file name or extension, a Bearded SVG is drawn centered at `left: 50%`, `top: 55%`. Size: `size * iconScale * 0.4` when `size >= 60`; when `size < 60` the Bearded icon replaces the document icon at full icon size (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/Thumb.tsx:91-113@5bb883a`, `:133-135`, `:173-184`).
- Layer 4, video scrubber: for `content kind === "video"` and only after the thumbnail loaded (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/Thumb.tsx:186-189@5bb883a`). See behavior.

Kind icon call sites. The icon set is [icons.md](icons.md); the calls are:

```ts
const icon = iconOverride || getIcon(
  kindCapitalized,            // getFileKindForIcon(file)
  true,                       // dark variant, always
  file.extension,
  file.kind === "Directory",
);
```
(`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/Thumb.tsx:82-89@5bb883a`; the same call in `Icon`, `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/Thumb.tsx:211-218@5bb883a`). `iconOverride` is `file._virtual.iconUrl` for synthesized devices, volumes, and sources (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/Thumb.tsx:31-33@5bb883a`). `getFileKindForIcon` returns the content kind (`content_identity.kind`, else `content_kind`) capitalized; when that is `unknown` it uses the extension for files or the entry kind, capitalized (`spacedriveapp/spacedrive-interface:packages/ts-client/src/fileUtils.ts:7-35@5bb883a`). `getIcon` resolution order: folder if `isDir`; else `<Kind>_<ext>`; else `<Kind>_Light` (light only); else `<Kind>`; else `Document` (`spacedriveapp/spacedrive-interface:packages/assets/util/index.ts:36-72@5bb883a`). Bearded name lookup: exact file name first, then lowercased extension (`spacedriveapp/spacedrive-interface:packages/assets/util/index.ts:92-114@5bb883a`); URLs from `@sd/assets/svgs/ext/Extras/urls` (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/Thumb.tsx:5@5bb883a`).

Label: every view renders the display name as

```tsx
{file.name}{file.extension && `.${file.extension}`}
```

because the daemon sends `name` as the stem and `extension` lowercased without the dot for files (`core/src/domain/file.rs:224-239@723724b`), despite the type comment saying "including the extension" (`spacedriveapp/spacedrive-interface:packages/ts-client/src/generated/types.ts:2694@5bb883a`). Directories have no extension. Truncation is CSS end ellipsis on one line (`truncate`) everywhere. There is no middle ellipsis and no two-line wrapping in any view.

Formatting helpers (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/utils.ts@5bb883a`):

```ts
// formatBytes, spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/utils.ts:7-16@5bb883a
if (bytes === null) return "0 B"; if (n === 0) return "0 B";
const k = 1024; const sizes = ["B","KB","MB","GB","TB"];
const i = Math.floor(Math.log(n) / Math.log(k));
return Math.round(n / Math.pow(k, i)) + " " + sizes[i];   // integers only: "3 MB", "1 KB"
```

```ts
// formatRelativeTime, spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/utils.ts:18-32@5bb883a
if (days > 7) return d.toLocaleDateString();   // runtime locale, short date
if (days > 0) return `${days}d ago`;
if (hours > 0) return `${hours}h ago`;
if (minutes > 0) return `${minutes}m ago`;
return "Just now";
```

Video timecode (`spacedriveapp/spacedrive-interface:packages/interface/src/components/Footage/useFootage.ts:133-139@5bb883a`): `m:ss`, or `h:mm:ss` when an hour or more. Duration source order: `video_media_data.duration_seconds`, then `file.duration_seconds`, then the footage summary's `duration_seconds` (`spacedriveapp/spacedrive-interface:packages/interface/src/components/Footage/useFootage.ts:123-130@5bb883a`).

Theme: icons always use the dark variant (`true` at `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/Thumb.tsx:86@5bb883a`, `:215`), so light theme shows dark-theme folder and document art.

### Behavior

Thumbnail source rule, evaluated per render (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/Thumb.tsx:40-65@5bb883a`):

1. `wantsHotTile` is true when the item is not a directory and its content kind is `image` or `video`.
2. If the hot tier returned a URL, use it.
3. Else if the hot tier is still pending for this path, use nothing (keep the icon). Never load the original meanwhile.
4. Else if the platform has no `convertFileSrc` (the web build has none, `spacedriveapp/spacedrive-interface:apps/web/src/platform.ts:9-41@5bb883a`) or the file is not local, use nothing.
5. Else if `file.thumbnail_path` is set, use `convertFileSrc(thumbnail_path)` (Tauri asset protocol, `spacedriveapp/spacedrive-interface:apps/tauri/src/platform.ts:109-111@5bb883a`).
6. Else if the item is an image, has a physical path, and `0 < size < 15,000,000` bytes, use `convertFileSrc(physical path)`.
7. Else nothing.

Load and error: load state is keyed to the exact source URL, so a recycled virtualized cell never shows a stale "loaded" state; an error hides the thumbnail for that URL only and the icon stays (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/Thumb.tsx:67-75@5bb883a`, `:165-169`).

Hot tier (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useHotThumb.ts@5bb883a`):

1. Each mounted cell with a physical path queues its `SdPath`. All paths queued in one animation frame go out in one `action:thumbs.request.input` call, in mount order, which is the order the daemon bakes in (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useHotThumb.ts:50-70@5bb883a`, `:166-189`).
2. The answer is one `TileIdentity | null` per path, cached by path for the session (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useHotThumb.ts:28-29@5bb883a`, `:72-77`).
3. URL: `${serverUrl}/hot-thumb/${source_id}/${uuid}/${version}` (`spacedriveapp/spacedrive-interface:packages/interface/src/contexts/ServerContext.tsx:186-195@5bb883a`). `serverUrl` on web is `window.location.origin` (`spacedriveapp/spacedrive-interface:apps/web/src/platform.ts:19-24@5bb883a`).
4. One subscription for `resource_type: "thumbnail"` updates the tile version when a bake succeeds (`ok: true`) and bumps a per-uuid epoch on every non-failed bake; the cell then appends `?b=<epoch>` to force a refetch (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useHotThumb.ts:80-134@5bb883a`, `:191-214`). A failed bake (`ok: false`) is ignored, so the icon stays.
5. The hot tier is one tile size. The hook comment says "one 256px tile per entry" (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useHotThumb.ts:16-18@5bb883a`); `ThumbSource.tile_size` reports the envelope edge (`spacedriveapp/spacedrive-interface:packages/ts-client/src/generated/types.ts:8058-8066@5bb883a`). No view requests a different size for a different zoom; the same tile is scaled by the `img`.
6. Sidecar thumbnails (`buildSidecarUrl`, `/sidecar/<library>/<content_uuid>/<kind>/<variant>.<format>`) are not used by any explorer view (`spacedriveapp/spacedrive-interface:packages/interface/src/contexts/ServerContext.tsx:170-182@5bb883a`); they are used by Quick Preview and the inspector (the panel and route pages ([inspector.md](inspector.md), [quick-preview.md](quick-preview.md), [dialogs.md](dialogs.md), [routes.md](routes.md))).

Video scrubber (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/ThumbstripScrubber.tsx@5bb883a`):

1. An `absolute inset-0` overlay with `pointer-events-auto` and `z-10` sits over the thumbnail (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/ThumbstripScrubber.tsx:132-139@5bb883a`).
2. On mouse enter it asks `action:thumbstrips.request.input {path}` once and listens on `resource_type: "thumbstrip"` for completion (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useHotThumbstrip.ts:65-124@5bb883a`). URL `${serverUrl}/hot-thumbstrip/${source_id}/${uuid}/${version}` (`spacedriveapp/spacedrive-interface:packages/interface/src/contexts/ServerContext.tsx:197-206@5bb883a`). Grid default 5 columns by 5 rows until the identity says otherwise (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useHotThumbstrip.ts:126-137@5bb883a`).
3. While hovering and ready, it draws a sprite box `rounded-lg bg-app-darkBox/95 backdrop-blur-sm overflow-hidden shadow-lg`. Box size: non-square mode `size x size/1.778` (16:9 assumed); square mode (media view) `size x size` with background sized to cover (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/ThumbstripScrubber.tsx:37-74@5bb883a`, `:141-155`).
4. Frame index `min(floor(progress * cols * rows), cols*rows - 1)` where `progress = clamp((mouseX - left) / width, 0, 1)`; frames advance left to right across the whole overlay width (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/ThumbstripScrubber.tsx:79-119@5bb883a`).
5. A 2px progress bar sits 4px from the bottom and sides, `bg-black/50` track with accent fill at `progress * 100%` (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/ThumbstripScrubber.tsx:157-162@5bb883a`).
6. Mouse leave hides the sprite and resets progress to 0 (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/ThumbstripScrubber.tsx:126-130@5bb883a`).

FileStack (used by the file operation modal, the panel and route pages ([inspector.md](inspector.md), [quick-preview.md](quick-preview.md), [dialogs.md](dialogs.md), [routes.md](routes.md)): up to 3 thumbnails stacked with rotations -4, 0, 4 degrees and `translateY(index * -2px)`; a `+N` badge 24px accent circle with a 2px `app` border at bottom right when more than 3 (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/FileStack.tsx:13-42@5bb883a`).

### Source

| Part | Citation |
|---|---|
| Thumb component | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/Thumb.tsx:21-192@5bb883a` |
| Icon-only component | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/Thumb.tsx:194-228@5bb883a` |
| Source rule | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/Thumb.tsx:40-65@5bb883a` |
| Radius formula | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/Thumb.tsx:115-116@5bb883a` |
| Bearded badge rule | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/Thumb.tsx:91-113@5bb883a` |
| Hot tier batching and events | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useHotThumb.ts:28-215@5bb883a` |
| Thumbstrip hook | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useHotThumbstrip.ts:1-138@5bb883a` |
| Scrubber | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/ThumbstripScrubber.tsx:23-167@5bb883a` |
| URL builders | `spacedriveapp/spacedrive-interface:packages/interface/src/contexts/ServerContext.tsx:170-206@5bb883a` |
| Kind for icon | `spacedriveapp/spacedrive-interface:packages/ts-client/src/fileUtils.ts:7-35@5bb883a` |
| getIcon / getBeardedIcon | `spacedriveapp/spacedrive-interface:packages/assets/util/index.ts:36-114@5bb883a` |
| formatBytes / formatRelativeTime | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/utils.ts:7-32@5bb883a` |
| Timecode and duration | `spacedriveapp/spacedrive-interface:packages/interface/src/components/Footage/useFootage.ts:123-139@5bb883a` |
| Name stem and lowercase extension | `core/src/domain/file.rs:224-239@723724b` |
| FileStack | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/FileStack.tsx:13-42@5bb883a` |
| File wrapper (div, layout column or row) | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/File.tsx:23-66@5bb883a` |

### Wire ops

| Wire string | Input | Output fields read | Call site |
|---|---|---|---|
| `action:thumbs.request.input` | `ThumbRequestInput {paths: SdPath[]}` | `tiles[i].{source_id, uuid, version}` | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useHotThumb.ts:56-60@5bb883a` |
| `action:thumbstrips.request.input` | `ThumbstripRequestInput {path}` | `thumbstrip.{source_id, uuid, version, columns, rows, ready, pending}` | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useHotThumbstrip.ts:82-86@5bb883a` |
| Subscription `resource_type: "thumbnail"` | default event types | rows `{id, ok, source_id, version}` from `ResourceChanged` / `ResourceChangedBatch` | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useHotThumb.ts:84-128@5bb883a` |
| Subscription `resource_type: "thumbstrip"` | default event types | `ResourceChanged.resource.{id, source_id, version, ok}` | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useHotThumbstrip.ts:46-58@5bb883a` |
| HTTP GET | `/hot-thumb/{source_id}/{uuid}/{version}` (optional `?b=N`), `/hot-thumbstrip/{source_id}/{uuid}/{version}` | image bytes | `spacedriveapp/spacedrive-interface:packages/interface/src/contexts/ServerContext.tsx:186-206@5bb883a` |

### Replicate

- [ ] **R-ITEM-1** Icon first, thumbnail fades in over it; icon goes transparent only after the thumbnail decoded. (5)
- [ ] **R-ITEM-2** Thumbnail source order exactly as the 7-step rule; never load an original while the hot tier is pending. (5)
- [ ] **R-ITEM-3** Batch tile identity requests per frame in draw order. (5)
- [ ] **R-ITEM-4** Default frame: 1px `app-line` at 50% border, `app-box` at 30% fill, radius `clamp(size*0.08, 2, 8)`. (5)
- [ ] **R-ITEM-5** Object-contain thumbnails centered in a square box (cover only in media view). (5, 8)
- [ ] **R-ITEM-6** Bearded overlay for code, document, config files on the generic document icon; 40% size at 55% from top, or full size below 60px. (5)
- [ ] **R-ITEM-7** Video scrubber on hover after a thumbnail exists: 16:9 box, sprite frame by horizontal position, 2px accent progress bar. (5)
- [ ] **R-ITEM-8** Display name = stem + "." + lowercased extension; single line, end ellipsis. (5)
- [ ] **R-ITEM-9** Sizes: base 1024, integer rounding, units B KB MB GB TB. (5)
- [ ] **R-ITEM-10** Dates: "Just now", "Nm ago", "Nh ago", "Nd ago" up to 7 days, then locale short date. (5)
- [ ] **R-ITEM-11** Timecode `m:ss` or `h:mm:ss`. (5)

### Known gaps

- **G-ITEM-1** Icons always use the dark variant, also in light theme (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/Thumb.tsx:86@5bb883a`, `:215`). Light-theme bug; GPUI should pick by theme and note the change in PARITY.md, or replicate and flag. Needs a decision.
- **G-ITEM-2** Web build never shows a thumbnail for files outside the hot tier, because the web platform has no `convertFileSrc` (steps 4 to 6 never run). Documents, PDFs, and anything not image or video show only icons. That is the current behavior on web.
- **G-ITEM-3** One tile size for all zoom levels. At grid size 400 the thumbnail box is 240px, which is close to the 256px tile, so it stays sharp; there is no high-DPI variant.
- **G-ITEM-4** `bg-app-darkBox/95` on the scrubber has no CSS; the sprite box has no fill behind it.
- **G-ITEM-5** `File.Title` and `File.Metadata` are exported but unused by any view (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/Title.tsx@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/Metadata.tsx@5bb883a`). `Title` would also double the extension. Do not port them.
- **G-ITEM-6** Display names lose the original extension case: `IMG_0001.JPG` shows as `IMG_0001.jpg` (`core/src/domain/file.rs:233-236@723724b`). Daemon behavior; GPUI shows what it receives.

### States to compare in the React app

- Grid of Photos at default size (thumbnails loaded): sidebar "Demo Home", "Photos".
- Grid of Code/sqlite showing Bearded code badges on document icons: navigate "Demo Home", "Code", "sqlite".
- Code/sqlite in list view (20px icons: Bearded icon replaces the document icon): same folder, Views, List.
- Videos grid with the scrubber mid-hover: "Videos", hover a video thumbnail and move the pointer halfway across.
- Light theme grid of Documents (dark icons on light background).

## 12. Badges and overlays on items

### Looks

Video badges in grid (`spacedriveapp/spacedrive-interface:packages/interface/src/components/Footage/VideoBadges.tsx:13-51@5bb883a`): a row `pointer-events-none flex items-center gap-1 text-[10px] font-medium leading-none text-white`, placed `absolute bottom-2.5 right-2.5` in the thumb box. In order, each `rounded bg-black/60`:
1. Transcript (when the toggle is on and a transcript exists): 10px bold `Subtitles` icon, `p-[3px]`, tooltip "Has a transcript".
2. Shots (toggle on and shot count known): 10px bold `FilmStrip` plus the count, `px-1 py-[3px] tabular-nums`, tooltip "{n} shots".
3. Duration (toggle on, default on): timecode `px-1 py-[3px] tabular-nums`.
Nothing renders when none apply.

Media view duration badge: section 8.

Tags: grid dots (section 6), list pills (section 7).

Volume bar for synthesized volume items with known capacity, in grid only, when Show File Size is on (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/VolumeSizeBar.tsx:13-38@5bb883a`; `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:276-283@5bb883a`): wrapper `w-full px-2 py-1 mt-1.5`; bar 6px tall `bg-app-box rounded-full` with an accent fill at used percent; under it `text-[10px] text-ink-dull` "{free} free" left and "{total}" right.

Plan badge: section 14.

Not present anywhere: extension badge text, sync or cloud status, symlink or alias marker, lock or permission marker, hidden-file dimming, cut dimming.

### Behavior

- Badges are not interactive.

### Source

| Part | Citation |
|---|---|
| VideoBadges | `spacedriveapp/spacedrive-interface:packages/interface/src/components/Footage/VideoBadges.tsx:13-51@5bb883a` |
| Grid placement | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:244-255@5bb883a` |
| VolumeSizeBar | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/VolumeSizeBar.tsx:13-38@5bb883a` |

### Wire ops

- `query:media.footage.summaries` (section 6).

### Replicate

- [ ] **R-ITEM-12** Grid video badges: transcript icon, shot count, duration, in that order, 10px white on 60% black. (12)
- [ ] **R-ITEM-13** Volume bar with free and total under volume items. (12)

### Known gaps

- **G-ITEM-7** No sync or cloud status badges exist; do not invent them.

### States to compare in the React app

- Videos grid with Duration, Shot count, Transcript all on (after footage jobs ran).
- Device virtual view in grid showing volume bars: sidebar device entry.

## 13. Rename field (InlineNameEdit)

### Looks

- Replaces the name text in grid and list (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:258-265@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/TableRow.tsx:253-262@5bb883a`). Not available in media, column, or size views.
- `inline-flex items-center`: an `Input` (primitives) with `variant="transparent"`, `size="xs"`, classes `min-w-[60px] !h-auto !py-0.5 !px-1 text-center`, input text centered; then, for files with an extension, a static `.ext` in `text-ink-dull text-sm` (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/InlineNameEdit.tsx:86-107@5bb883a`).
- The transparent variant has a transparent border, transparent background, and no focus ring (`@spacedrive/primitives@0.2.3:dist/index.js:110-136`, transparent variant at `:122-125`). The inner input is `px-3 text-sm` (`@spacedrive/primitives@0.2.3:dist/index.js:185-191`). So the field shows only text, caret, and the system text selection; there is no visible box.
- While saving: disabled and 50% opacity.

### Behavior

1. Starts focused with all of the stem selected (the extension is outside the field and cannot be edited) (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/InlineNameEdit.tsx:20-35@5bb883a`).
2. Enter saves: trimmed value plus `.ext`; empty or unchanged cancels (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/InlineNameEdit.tsx:37-77@5bb883a`).
3. Escape cancels. Blur cancels unless a save is in flight, "following macOS Finder behavior" per the comment (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/InlineNameEdit.tsx:79-84@5bb883a`).
4. A save error keeps the field open (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/InlineNameEdit.tsx:58-64@5bb883a`). Start and commit of rename are the behavior pages ([keyboard.md](keyboard.md) and the pages it links) (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/SelectionContext.tsx:241-265@5bb883a`, Enter keybind `explorer.renameFile`).

### Source

| Part | Citation |
|---|---|
| Component | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/InlineNameEdit.tsx:1-107@5bb883a` |
| Input primitive | `@spacedrive/primitives@0.2.3:dist/index.js:103-200` |

### Wire ops

- The save goes through `saveRename` in SelectionContext (the behavior pages ([keyboard.md](keyboard.md) and the pages it links)).

### Replicate

- [ ] **R-ITEM-14** Rename edits only the stem; extension shown as dull static text. (13)
- [ ] **R-ITEM-15** Stem fully selected on open; Enter saves, Escape and blur cancel. (13)
- [ ] **R-ITEM-16** Centered text, no visible box. (13)

### Known gaps

- **G-ITEM-8** The field has no visible border or background, so it is hard to tell rename mode apart from a label. Finder draws a bordered field. Inconsistent styling; list it.
- **G-ITEM-9** Blur cancels. Finder commits on blur. The comment claims Finder parity but the behavior is the opposite. Needs a decision.
- **G-ITEM-10** Users cannot change the extension.

### States to compare in the React app

- Rename in grid: select a file in Documents, press Enter.
- Rename in list: same in list view.

## 14. Plan preview marks and banner

### Looks

Banner (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PlanPreviewBanner.tsx:11-44@5bb883a`): `mx-2 mb-1.5 flex items-center gap-3 rounded-md border border-accent/30 bg-accent/10 px-3 py-1.5 text-xs`; a 16px filled accent `Eye`; text "Previewing: {label}" in `font-medium text-ink` then ` · ` and the parts in `text-ink-dull`; right side an outline small button with a 14px bold `X` and "Exit preview". Parts in order: "{n} new ({bytes})", "{n} replaced", "{n} moved", "{n} deleted", "{n} skipped" (confirmed plus candidate duplicates plus policy), "{n} conflicts"; each only when above zero.

Row marks (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PlanMark.tsx:10-53@5bb883a`):

| Change | Row class | Badge tone |
|---|---|---|
| create, create_directory, move | `opacity-70` and images `opacity-70` (images end near 49%) | `bg-accent/15 text-accent` |
| delete | `opacity-50 line-through decoration-red-500/70` | amber (no CSS); red when `last_copy` (no CSS) |
| skip | `opacity-50` | `bg-app-box text-ink-faint` |
| replace | none | amber (no CSS) |
| conflict | none | red (no CSS) |
| merge_into, set_attributes | none | accent |

Badge: `pointer-events-none rounded px-1 py-px text-[10px] font-medium leading-tight`, text from `changeLabel` (`spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/PreflightPanel.tsx:246-284@5bb883a`): "new", "new folder", "replace" or "replace, newer", "merge into", "same bytes", "same bytes, unverified", "junk", "kept", "skip", "move", "delete" or "delete, last copy", "file vs folder", "link vs file", "two sources", "conflict", "attributes".

Grid places the badge `absolute right-1 top-1 z-20` and adds a 1px dashed `outline-accent/50` for create, create_directory, and move (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:216-234@5bb883a`). List places it inline after the name (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/TableRow.tsx:264@5bb883a`).

Permission banner (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/AwaitingPermissionBanner.tsx:9-26@5bb883a`): `mx-2 mb-1.5 flex items-center gap-3 rounded-md border border-app-line bg-app-box px-3 py-1.5 text-xs`; 16px filled `LockSimple` in `text-ink-dull`; "Waiting for permission to open this folder." (`font-medium text-ink`) followed by " Allow access in the system prompt or in your privacy settings. The folder fills in once access is granted." (`text-ink-dull`).

### Behavior

- Exit preview clears the preview and its rows (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/usePlanPreview.ts:51@5bb883a`).
- Rows are matched by full name `name.ext` (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/usePlanPreview.ts:72-84@5bb883a`).

### Source

| Part | Citation |
|---|---|
| Banner | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PlanPreviewBanner.tsx:11-44@5bb883a` |
| Marks | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PlanMark.tsx:10-53@5bb883a` |
| Labels | `spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/PreflightPanel.tsx:246-284@5bb883a` |
| Store | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/usePlanPreview.ts:28-89@5bb883a` |
| Permission banner | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/AwaitingPermissionBanner.tsx:9-26@5bb883a` |

### Wire ops

- `query:files.directory_listing` with `overlay` (section 3); `preview:<type>` for rebuild (section 3).

### Replicate

- [ ] **R-ITEM-17** Preview banner text, parts, and Exit button. (14)
- [ ] **R-ITEM-18** Row dimming per change type and badge labels. (14)
- [ ] **R-ITEM-19** Permission banner text and lock icon. (14)

### Known gaps

- **G-ITEM-11** Red and amber tones have no CSS, so conflict, replace, and delete badges render as plain text with no fill, and the delete strikethrough has the default color. Bug; GPUI should use the status tokens (`status-error`, `status-warning`) and note it.
- **G-ITEM-12** Column and media views show no plan marks.

### States to compare in the React app

- Plan preview: start a copy with preview from the file operation modal (the panel and route pages ([inspector.md](inspector.md), [quick-preview.md](quick-preview.md), [dialogs.md](dialogs.md), [routes.md](routes.md))), browse the destination. Capture grid and list.
