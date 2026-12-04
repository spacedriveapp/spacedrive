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

Thumbnail box (`File.Thumb`, `packages/interface/src/routes/explorer/File/Thumb.tsx:21-192@723724b`):

- A square `size x size` box (min, max, width, height all `size`), flex centered, `pointer-events-none`, no shrink or grow (`packages/interface/src/routes/explorer/File/Thumb.tsx:118-132@723724b`). Default `size` 100.
- Layer 1, kind icon: `<img>` `object-contain`, width and height `size * iconScale` (capped at 100%), `transition-opacity`. It turns `opacity-0` only after a thumbnail image has loaded (`packages/interface/src/routes/explorer/File/Thumb.tsx:135-151@723724b`).
- Layer 2, thumbnail: `<img>` `absolute inset-0 m-auto max-h-full max-w-full object-contain transition-opacity`, starts at `opacity-0` until loaded. Default frame `border border-app-line/50 bg-app-box/30` with border radius `min(8, max(2, size * 0.08))` px. A caller can pass `frameClassName` to replace the frame and the radius (`packages/interface/src/routes/explorer/File/Thumb.tsx:115-116@723724b`, `:153-171`).
- Layer 3, code badge: when the icon is the generic `Document` icon, the item is a `File`, the content kind is `code`, `document`, or `config`, and a Bearded icon matches the file name or extension, a Bearded SVG is drawn centered at `left: 50%`, `top: 55%`. Size: `size * iconScale * 0.4` when `size >= 60`; when `size < 60` the Bearded icon replaces the document icon at full icon size (`packages/interface/src/routes/explorer/File/Thumb.tsx:91-113@723724b`, `:133-135`, `:173-184`).
- Layer 4, video scrubber: for `content kind === "video"` and only after the thumbnail loaded (`packages/interface/src/routes/explorer/File/Thumb.tsx:186-189@723724b`). See behavior.

Kind icon call sites. The icon set is [icons.md](icons.md); the calls are:

```ts
const icon = iconOverride || getIcon(
  kindCapitalized,            // getFileKindForIcon(file)
  true,                       // dark variant, always
  file.extension,
  file.kind === "Directory",
);
```
(`packages/interface/src/routes/explorer/File/Thumb.tsx:82-89@723724b`; the same call in `Icon`, `packages/interface/src/routes/explorer/File/Thumb.tsx:211-218@723724b`). `iconOverride` is `file._virtual.iconUrl` for synthesized devices, volumes, and sources (`packages/interface/src/routes/explorer/File/Thumb.tsx:31-33@723724b`). `getFileKindForIcon` returns the content kind (`content_identity.kind`, else `content_kind`) capitalized; when that is `unknown` it uses the extension for files or the entry kind, capitalized (`packages/ts-client/src/fileUtils.ts:7-35@723724b`). `getIcon` resolution order: folder if `isDir`; else `<Kind>_<ext>`; else `<Kind>_Light` (light only); else `<Kind>`; else `Document` (`packages/assets/util/index.ts:36-72@723724b`). Bearded name lookup: exact file name first, then lowercased extension (`packages/assets/util/index.ts:92-114@723724b`); URLs from `@sd/assets/svgs/ext/Extras/urls` (`packages/interface/src/routes/explorer/File/Thumb.tsx:5@723724b`).

Label: every view renders the display name as

```tsx
{file.name}{file.extension && `.${file.extension}`}
```

because the daemon sends `name` as the stem and `extension` lowercased without the dot for files (`core/src/domain/file.rs:224-239@723724b`), despite the type comment saying "including the extension" (`packages/ts-client/src/generated/types.ts:2694@723724b`). Directories have no extension. Truncation is CSS end ellipsis on one line (`truncate`) everywhere. There is no middle ellipsis and no two-line wrapping in any view.

Formatting helpers (`packages/interface/src/routes/explorer/utils.ts@723724b`):

```ts
// formatBytes, packages/interface/src/routes/explorer/utils.ts:7-16@723724b
if (bytes === null) return "0 B"; if (n === 0) return "0 B";
const k = 1024; const sizes = ["B","KB","MB","GB","TB"];
const i = Math.floor(Math.log(n) / Math.log(k));
return Math.round(n / Math.pow(k, i)) + " " + sizes[i];   // integers only: "3 MB", "1 KB"
```

```ts
// formatRelativeTime, packages/interface/src/routes/explorer/utils.ts:18-32@723724b
if (days > 7) return d.toLocaleDateString();   // runtime locale, short date
if (days > 0) return `${days}d ago`;
if (hours > 0) return `${hours}h ago`;
if (minutes > 0) return `${minutes}m ago`;
return "Just now";
```

Video timecode (`packages/interface/src/components/Footage/useFootage.ts:133-139@723724b`): `m:ss`, or `h:mm:ss` when an hour or more. Duration source order: `video_media_data.duration_seconds`, then `file.duration_seconds`, then the footage summary's `duration_seconds` (`packages/interface/src/components/Footage/useFootage.ts:123-130@723724b`).

Theme: icons always use the dark variant (`true` at `packages/interface/src/routes/explorer/File/Thumb.tsx:86@723724b`, `:215`), so light theme shows dark-theme folder and document art.

### Behavior

Thumbnail source rule, evaluated per render (`packages/interface/src/routes/explorer/File/Thumb.tsx:40-65@723724b`):

1. `wantsHotTile` is true when the item is not a directory and its content kind is `image` or `video`.
2. If the hot tier returned a URL, use it.
3. Else if the hot tier is still pending for this path, use nothing (keep the icon). Never load the original meanwhile.
4. Else if the platform has no `convertFileSrc` (the web build has none, `apps/web/src/platform.ts:9-41@723724b`) or the file is not local, use nothing.
5. Else if `file.thumbnail_path` is set, use `convertFileSrc(thumbnail_path)` (Tauri asset protocol, `apps/tauri/src/platform.ts:109-111@723724b`).
6. Else if the item is an image, has a physical path, and `0 < size < 15,000,000` bytes, use `convertFileSrc(physical path)`.
7. Else nothing.

Load and error: load state is keyed to the exact source URL, so a recycled virtualized cell never shows a stale "loaded" state; an error hides the thumbnail for that URL only and the icon stays (`packages/interface/src/routes/explorer/File/Thumb.tsx:67-75@723724b`, `:165-169`).

Hot tier (`packages/interface/src/routes/explorer/hooks/useHotThumb.ts@723724b`):

1. Each mounted cell with a physical path queues its `SdPath`. All paths queued in one animation frame go out in one `action:thumbs.request.input` call, in mount order, which is the order the daemon bakes in (`packages/interface/src/routes/explorer/hooks/useHotThumb.ts:50-70@723724b`, `:166-189`).
2. The answer is one `TileIdentity | null` per path, cached by path for the session (`packages/interface/src/routes/explorer/hooks/useHotThumb.ts:28-29@723724b`, `:72-77`).
3. URL: `${serverUrl}/hot-thumb/${source_id}/${uuid}/${version}` (`packages/interface/src/contexts/ServerContext.tsx:186-195@723724b`). `serverUrl` on web is `window.location.origin` (`apps/web/src/platform.ts:19-24@723724b`).
4. One subscription for `resource_type: "thumbnail"` updates the tile version when a bake succeeds (`ok: true`) and bumps a per-uuid epoch on every non-failed bake; the cell then appends `?b=<epoch>` to force a refetch (`packages/interface/src/routes/explorer/hooks/useHotThumb.ts:80-134@723724b`, `:191-214`). A failed bake (`ok: false`) is ignored, so the icon stays.
5. The hot tier is one tile size. The hook comment says "one 256px tile per entry" (`packages/interface/src/routes/explorer/hooks/useHotThumb.ts:16-18@723724b`); `ThumbSource.tile_size` reports the envelope edge (`packages/ts-client/src/generated/types.ts:8058-8066@723724b`). No view requests a different size for a different zoom; the same tile is scaled by the `img`.
6. Sidecar thumbnails (`buildSidecarUrl`, `/sidecar/<library>/<content_uuid>/<kind>/<variant>.<format>`) are not used by any explorer view (`packages/interface/src/contexts/ServerContext.tsx:170-182@723724b`); they are used by Quick Preview and the inspector (the panel and route pages ([inspector.md](inspector.md), [quick-preview.md](quick-preview.md), [dialogs.md](dialogs.md), [routes.md](routes.md))).

Video scrubber (`packages/interface/src/routes/explorer/File/ThumbstripScrubber.tsx@723724b`):

1. An `absolute inset-0` overlay with `pointer-events-auto` and `z-10` sits over the thumbnail (`packages/interface/src/routes/explorer/File/ThumbstripScrubber.tsx:132-139@723724b`).
2. On mouse enter it asks `action:thumbstrips.request.input {path}` once and listens on `resource_type: "thumbstrip"` for completion (`packages/interface/src/routes/explorer/hooks/useHotThumbstrip.ts:65-124@723724b`). URL `${serverUrl}/hot-thumbstrip/${source_id}/${uuid}/${version}` (`packages/interface/src/contexts/ServerContext.tsx:197-206@723724b`). Grid default 5 columns by 5 rows until the identity says otherwise (`packages/interface/src/routes/explorer/hooks/useHotThumbstrip.ts:126-137@723724b`).
3. While hovering and ready, it draws a sprite box `rounded-lg bg-app-darkBox/95 backdrop-blur-sm overflow-hidden shadow-lg`. Box size: non-square mode `size x size/1.778` (16:9 assumed); square mode (media view) `size x size` with background sized to cover (`packages/interface/src/routes/explorer/File/ThumbstripScrubber.tsx:37-74@723724b`, `:141-155`).
4. Frame index `min(floor(progress * cols * rows), cols*rows - 1)` where `progress = clamp((mouseX - left) / width, 0, 1)`; frames advance left to right across the whole overlay width (`packages/interface/src/routes/explorer/File/ThumbstripScrubber.tsx:79-119@723724b`).
5. A 2px progress bar sits 4px from the bottom and sides, `bg-black/50` track with accent fill at `progress * 100%` (`packages/interface/src/routes/explorer/File/ThumbstripScrubber.tsx:157-162@723724b`).
6. Mouse leave hides the sprite and resets progress to 0 (`packages/interface/src/routes/explorer/File/ThumbstripScrubber.tsx:126-130@723724b`).

FileStack (used by the file operation modal, the panel and route pages ([inspector.md](inspector.md), [quick-preview.md](quick-preview.md), [dialogs.md](dialogs.md), [routes.md](routes.md)): up to 3 thumbnails stacked with rotations -4, 0, 4 degrees and `translateY(index * -2px)`; a `+N` badge 24px accent circle with a 2px `app` border at bottom right when more than 3 (`packages/interface/src/routes/explorer/File/FileStack.tsx:13-42@723724b`).

### Source

| Part | Citation |
|---|---|
| Thumb component | `packages/interface/src/routes/explorer/File/Thumb.tsx:21-192@723724b` |
| Icon-only component | `packages/interface/src/routes/explorer/File/Thumb.tsx:194-228@723724b` |
| Source rule | `packages/interface/src/routes/explorer/File/Thumb.tsx:40-65@723724b` |
| Radius formula | `packages/interface/src/routes/explorer/File/Thumb.tsx:115-116@723724b` |
| Bearded badge rule | `packages/interface/src/routes/explorer/File/Thumb.tsx:91-113@723724b` |
| Hot tier batching and events | `packages/interface/src/routes/explorer/hooks/useHotThumb.ts:28-215@723724b` |
| Thumbstrip hook | `packages/interface/src/routes/explorer/hooks/useHotThumbstrip.ts:1-138@723724b` |
| Scrubber | `packages/interface/src/routes/explorer/File/ThumbstripScrubber.tsx:23-167@723724b` |
| URL builders | `packages/interface/src/contexts/ServerContext.tsx:170-206@723724b` |
| Kind for icon | `packages/ts-client/src/fileUtils.ts:7-35@723724b` |
| getIcon / getBeardedIcon | `packages/assets/util/index.ts:36-114@723724b` |
| formatBytes / formatRelativeTime | `packages/interface/src/routes/explorer/utils.ts:7-32@723724b` |
| Timecode and duration | `packages/interface/src/components/Footage/useFootage.ts:123-139@723724b` |
| Name stem and lowercase extension | `core/src/domain/file.rs:224-239@723724b` |
| FileStack | `packages/interface/src/routes/explorer/File/FileStack.tsx:13-42@723724b` |
| File wrapper (div, layout column or row) | `packages/interface/src/routes/explorer/File/File.tsx:23-66@723724b` |

### Wire ops

| Wire string | Input | Output fields read | Call site |
|---|---|---|---|
| `action:thumbs.request.input` | `ThumbRequestInput {paths: SdPath[]}` | `tiles[i].{source_id, uuid, version}` | `packages/interface/src/routes/explorer/hooks/useHotThumb.ts:56-60@723724b` |
| `action:thumbstrips.request.input` | `ThumbstripRequestInput {path}` | `thumbstrip.{source_id, uuid, version, columns, rows, ready, pending}` | `packages/interface/src/routes/explorer/hooks/useHotThumbstrip.ts:82-86@723724b` |
| Subscription `resource_type: "thumbnail"` | default event types | rows `{id, ok, source_id, version}` from `ResourceChanged` / `ResourceChangedBatch` | `packages/interface/src/routes/explorer/hooks/useHotThumb.ts:84-128@723724b` |
| Subscription `resource_type: "thumbstrip"` | default event types | `ResourceChanged.resource.{id, source_id, version, ok}` | `packages/interface/src/routes/explorer/hooks/useHotThumbstrip.ts:46-58@723724b` |
| HTTP GET | `/hot-thumb/{source_id}/{uuid}/{version}` (optional `?b=N`), `/hot-thumbstrip/{source_id}/{uuid}/{version}` | image bytes | `packages/interface/src/contexts/ServerContext.tsx:186-206@723724b` |

### Replicate

- [ ] **R-ITEM-1** Icon first, thumbnail fades in over it; icon goes transparent only after the thumbnail decoded. (5)
- [ ] **R-ITEM-2** Thumbnail source order exactly as the 7-step rule; never load an original while the hot tier is pending. (5)
- [ ] **R-ITEM-3** Batch tile identity requests per frame in draw order. (5)
- [ ] **R-ITEM-4** Default frame: 1px `app-line` at 50% border, `app-box` at 30% fill, radius `clamp(size*0.08, 2, 8)`. (5)
- [ ] **R-ITEM-5** Object-contain thumbnails centered in a square box (cover only in media view). (5, 8)
- [ ] **R-ITEM-6** Bearded overlay for code, document, config files on the generic document icon; 40% size at 55% from top, or full size below 60px. Only when a badge SVG resolves: a mapped name with no file in `Extras/` (for example `word` for .docx) draws no badge and keeps the Document icon at every size (packages/interface/src/routes/explorer/File/Thumb.tsx:96-113@723724b). (5)
- [ ] **R-ITEM-7** Video scrubber on hover after a thumbnail exists: 16:9 box, sprite frame by horizontal position, 2px accent progress bar. (5)
- [ ] **R-ITEM-8** Display name = stem + "." + lowercased extension; single line, end ellipsis. (5)
- [ ] **R-ITEM-9** Sizes: base 1024, integer rounding, units B KB MB GB TB. (5)
- [ ] **R-ITEM-10** Dates: "Just now", "Nm ago", "Nh ago", "Nd ago" up to 7 days, then locale short date. (5)
- [ ] **R-ITEM-11** Timecode `m:ss` or `h:mm:ss`. (5)

### Known gaps

- **G-ITEM-1** Icons always use the dark variant, also in light theme (`packages/interface/src/routes/explorer/File/Thumb.tsx:86@723724b`, `:215`). Light-theme bug; GPUI should pick by theme and note the change in PARITY.md, or replicate and flag. Needs a decision.
- **G-ITEM-2** Web build never shows a thumbnail for files outside the hot tier, because the web platform has no `convertFileSrc` (steps 4 to 6 never run). Documents, PDFs, and anything not image or video show only icons. That is the current behavior on web.
- **G-ITEM-3** One tile size for all zoom levels. At grid size 400 the thumbnail box is 240px, which is close to the 256px tile, so it stays sharp; there is no high-DPI variant.
- **G-ITEM-4** `bg-app-darkBox/95` on the scrubber has no CSS; the sprite box has no fill behind it.
- **G-ITEM-5** `File.Title` and `File.Metadata` are exported but unused by any view (`packages/interface/src/routes/explorer/File/Title.tsx@723724b`, `packages/interface/src/routes/explorer/File/Metadata.tsx@723724b`). `Title` would also double the extension. Do not port them.
- **G-ITEM-6** Display names lose the original extension case: `IMG_0001.JPG` shows as `IMG_0001.jpg` (`core/src/domain/file.rs:233-236@723724b`). Daemon behavior; GPUI shows what it receives.

### States to compare in the React app

- Grid of Photos at default size (thumbnails loaded): sidebar "Demo Home", "Photos".
- Grid of Code/sqlite showing Bearded code badges on document icons: navigate "Demo Home", "Code", "sqlite".
- Code/sqlite in list view (20px icons: Bearded icon replaces the document icon): same folder, Views, List.
- Videos grid with the scrubber mid-hover: "Videos", hover a video thumbnail and move the pointer halfway across.
- Light theme grid of Documents (dark icons on light background).

## 12. Badges and overlays on items

### Looks

Video badges in grid (`packages/interface/src/components/Footage/VideoBadges.tsx:13-51@723724b`): a row `pointer-events-none flex items-center gap-1 text-[10px] font-medium leading-none text-white`, placed `absolute bottom-2.5 right-2.5` in the thumb box. In order, each `rounded bg-black/60`:
1. Transcript (when the toggle is on and a transcript exists): 10px bold `Subtitles` icon, `p-[3px]`, tooltip "Has a transcript".
2. Shots (toggle on and shot count known): 10px bold `FilmStrip` plus the count, `px-1 py-[3px] tabular-nums`, tooltip "{n} shots".
3. Duration (toggle on, default on): timecode `px-1 py-[3px] tabular-nums`.
Nothing renders when none apply.

Media view duration badge: section 8.

Tags: grid dots (section 6), list pills (section 7).

Volume bar for synthesized volume items with known capacity, in grid only, when Show File Size is on (`packages/interface/src/routes/explorer/components/VolumeSizeBar.tsx:13-38@723724b`; `packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:276-283@723724b`): wrapper `w-full px-2 py-1 mt-1.5`; bar 6px tall `bg-app-box rounded-full` with an accent fill at used percent; under it `text-[10px] text-ink-dull` "{free} free" left and "{total}" right.

Plan badge: section 14.

Not present anywhere: extension badge text, sync or cloud status, symlink or alias marker, lock or permission marker, hidden-file dimming, cut dimming.

### Behavior

- Badges are not interactive.

### Source

| Part | Citation |
|---|---|
| VideoBadges | `packages/interface/src/components/Footage/VideoBadges.tsx:13-51@723724b` |
| Grid placement | `packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:244-255@723724b` |
| VolumeSizeBar | `packages/interface/src/routes/explorer/components/VolumeSizeBar.tsx:13-38@723724b` |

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

- Replaces the name text in grid and list (`packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:258-265@723724b`, `packages/interface/src/routes/explorer/views/ListView/TableRow.tsx:253-262@723724b`). Not available in media, column, or size views.
- `inline-flex items-center`: an `Input` (primitives) with `variant="transparent"`, `size="xs"`, classes `min-w-[60px] !h-auto !py-0.5 !px-1 text-center`, input text centered; then, for files with an extension, a static `.ext` in `text-ink-dull text-sm` (`packages/interface/src/routes/explorer/components/InlineNameEdit.tsx:86-107@723724b`).
- The transparent variant has a transparent border, transparent background, and no focus ring (`@spacedrive/primitives@0.2.3:dist/index.js:110-136`, transparent variant at `:122-125`). The inner input is `px-3 text-sm` (`@spacedrive/primitives@0.2.3:dist/index.js:185-191`). So the field shows only text, caret, and the system text selection; there is no visible box.
- While saving: disabled and 50% opacity.

### Behavior

1. Starts focused with all of the stem selected (the extension is outside the field and cannot be edited) (`packages/interface/src/routes/explorer/components/InlineNameEdit.tsx:20-35@723724b`).
2. Enter saves: trimmed value plus `.ext`; empty or unchanged cancels (`packages/interface/src/routes/explorer/components/InlineNameEdit.tsx:37-77@723724b`).
3. Escape cancels. Blur cancels unless a save is in flight, "following macOS Finder behavior" per the comment (`packages/interface/src/routes/explorer/components/InlineNameEdit.tsx:79-84@723724b`).
4. A save error keeps the field open (`packages/interface/src/routes/explorer/components/InlineNameEdit.tsx:58-64@723724b`). Start and commit of rename are the behavior pages ([keyboard.md](keyboard.md) and the pages it links) (`packages/interface/src/routes/explorer/SelectionContext.tsx:241-265@723724b`, Enter keybind `explorer.renameFile`).

### Source

| Part | Citation |
|---|---|
| Component | `packages/interface/src/routes/explorer/components/InlineNameEdit.tsx:1-107@723724b` |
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

Banner (`packages/interface/src/routes/explorer/components/PlanPreviewBanner.tsx:11-44@723724b`): `mx-2 mb-1.5 flex items-center gap-3 rounded-md border border-accent/30 bg-accent/10 px-3 py-1.5 text-xs`; a 16px filled accent `Eye`; text "Previewing: {label}" in `font-medium text-ink` then ` · ` and the parts in `text-ink-dull`; right side an outline small button with a 14px bold `X` and "Exit preview". Parts in order: "{n} new ({bytes})", "{n} replaced", "{n} moved", "{n} deleted", "{n} skipped" (confirmed plus candidate duplicates plus policy), "{n} conflicts"; each only when above zero.

Row marks (`packages/interface/src/routes/explorer/components/PlanMark.tsx:10-53@723724b`):

| Change | Row class | Badge tone |
|---|---|---|
| create, create_directory, move | `opacity-70` and images `opacity-70` (images end near 49%) | `bg-accent/15 text-accent` |
| delete | `opacity-50 line-through decoration-red-500/70` | amber (no CSS); red when `last_copy` (no CSS) |
| skip | `opacity-50` | `bg-app-box text-ink-faint` |
| replace | none | amber (no CSS) |
| conflict | none | red (no CSS) |
| merge_into, set_attributes | none | accent |

Badge: `pointer-events-none rounded px-1 py-px text-[10px] font-medium leading-tight`, text from `changeLabel` (`packages/interface/src/components/modals/PreflightPanel.tsx:246-284@723724b`): "new", "new folder", "replace" or "replace, newer", "merge into", "same bytes", "same bytes, unverified", "junk", "kept", "skip", "move", "delete" or "delete, last copy", "file vs folder", "link vs file", "two sources", "conflict", "attributes".

Grid places the badge `absolute right-1 top-1 z-20` and adds a 1px dashed `outline-accent/50` for create, create_directory, and move (`packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:216-234@723724b`). List places it inline after the name (`packages/interface/src/routes/explorer/views/ListView/TableRow.tsx:264@723724b`).

Permission banner (`packages/interface/src/routes/explorer/components/AwaitingPermissionBanner.tsx:9-26@723724b`): `mx-2 mb-1.5 flex items-center gap-3 rounded-md border border-app-line bg-app-box px-3 py-1.5 text-xs`; 16px filled `LockSimple` in `text-ink-dull`; "Waiting for permission to open this folder." (`font-medium text-ink`) followed by " Allow access in the system prompt or in your privacy settings. The folder fills in once access is granted." (`text-ink-dull`).

### Behavior

- Exit preview clears the preview and its rows (`packages/interface/src/routes/explorer/hooks/usePlanPreview.ts:51@723724b`).
- Rows are matched by full name `name.ext` (`packages/interface/src/routes/explorer/hooks/usePlanPreview.ts:72-84@723724b`).

### Source

| Part | Citation |
|---|---|
| Banner | `packages/interface/src/routes/explorer/components/PlanPreviewBanner.tsx:11-44@723724b` |
| Marks | `packages/interface/src/routes/explorer/components/PlanMark.tsx:10-53@723724b` |
| Labels | `packages/interface/src/components/modals/PreflightPanel.tsx:246-284@723724b` |
| Store | `packages/interface/src/routes/explorer/hooks/usePlanPreview.ts:28-89@723724b` |
| Permission banner | `packages/interface/src/routes/explorer/components/AwaitingPermissionBanner.tsx:9-26@723724b` |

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
