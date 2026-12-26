# Inspector

Part of the [React UI reference](README.md). The right-hand inspector: every variant, tab, section and row, which metadata shows for which kind, the map, tags, the multiple selection summary, and the Footage section.

Replicate items are numbered `R-INSP-n` and known gaps `G-INSP-n`. Cite them in GPUI pull requests and tick the page in [PARITY.md](PARITY.md).

## Screenshots

Captured from the React web build against the demo library at 1280 by 800, 1x. See [README.md](README.md#screenshots) for how they were made.

| State | Dark | Light |
|---|---|---|
| Inspector for a photo (Overview tab) | ![inspector-photo, dark](shots/inspector-photo--dark.webp) | ![inspector-photo, light](shots/inspector-photo--light.webp) |
| Inspector Sidecars tab | ![inspector-sidecars, dark](shots/inspector-sidecars--dark.webp) | ![inspector-sidecars, light](shots/inspector-sidecars--light.webp) |
| Inspector Instances tab | ![inspector-instances, dark](shots/inspector-instances--dark.webp) | ![inspector-instances, light](shots/inspector-instances--light.webp) |
| Inspector for a video | ![inspector-video, dark](shots/inspector-video--dark.webp) | ![inspector-video, light](shots/inspector-video--light.webp) |
| Inspector for a PDF | ![inspector-pdf, dark](shots/inspector-pdf--dark.webp) | ![inspector-pdf, light](shots/inspector-pdf--light.webp) |
| Grid with three photos selected (Ctrl-click), multiple selection inspector | ![grid-select-multi, dark](shots/grid-select-multi--dark.webp) | ![grid-select-multi, light](shots/grid-select-multi--light.webp) |

Conventions used in every section:

- Wire strings follow the generated map `WIRE_METHODS` in packages/ts-client/src/generated/types.ts:9516@723724b. A library or core query `X` is sent as `query:X`; an action `X` is sent as `action:X.input`. Library calls carry `library_id` as a sibling field, added by the client (packages/ts-client/src/hooks/useQuery.ts:86-95@723724b).
- `useNormalizedQuery` runs the query and also subscribes to daemon events filtered by `resource_type` (and an optional `path_scope`), patching the cache on `ResourceChanged`, `ResourceChangedBatch` and deletes (packages/ts-client/src/hooks/useNormalizedQuery.ts:120-245, 319-360@723724b). [data.md](data.md) has the details.
- `formatBytes` is base 1024, rounds to a whole number, units `B KB MB GB TB`, and returns `0 B` for 0 or null (packages/interface/src/routes/explorer/utils.ts:7-16@723724b). Every size in these panels uses it, so "2.4 MB" never appears; "2 MB" does.
- `File.name` is the stem without the extension for files; `File.extension` is lowercase without a dot. The daemon splits them (core/src/domain/file.rs:277-286@723724b). The generated doc comment that says "including the extension" (packages/ts-client/src/generated/types.ts:2693-2696@723724b) is wrong.
- Dead color classes (read this before matching any "dull" or "faint" text). The code uses camelCase token classes `text-sidebar-inkDull` (72 uses), `text-sidebar-inkFaint`, `bg-app-darkBox` and similar. The tokens package defines only kebab-case variables (`--color-sidebar-ink-dull`, `--color-sidebar-ink-faint`, `--color-app-dark-box`; @spacedrive/tokens@0.2.3:src/css/theme.css:18, 41-42), and Tailwind v4 generates a class only for a defined variable. The compiled web CSS (apps/web/dist/assets/index-CNG31lXF.css, built 2026-12-04 18:44 from this tree) contains `.text-sidebar-ink-dull` but no class with `inkDull`, `inkFaint` or `darkBox`. So these classes do nothing, and the text inherits `text-sidebar-ink` from the shell root (packages/interface/src/ShellLayout.tsx:111@723724b). In the inspector this means labels, section titles, hints and empty-state text render at full `sidebar-ink`, not dull or faint. Files with the most uses: FileInspector.tsx (33), ViewSettings.tsx (8), KnowledgeInspector.tsx (8), FootageSection.tsx (7). Where this document says `sidebar-inkDull` or `sidebar-inkFaint`, it names the intended token; the rendered color today is `sidebar-ink`. GPUI needs a maintainer's call: match the rendered result or the intended token. Screenshots will show the rendered result. The visual-system agent should confirm.
- Content kind: `getContentKind(file)` = `content_identity.kind ?? content_kind ?? "unknown"` (packages/ts-client/src/fileUtils.ts:7-9@723724b).


## 1. Inspector (right panel)

### Looks

Placement and size

- Width is a constant 280 px: `SHELL_INSPECTOR_WIDTH = 280` (packages/interface/src/contexts/ShellGeometryContext.tsx:5@723724b).
- The inspector column animates its width from 0 to 280 and back over 0.3 s with ease `[0.25, 1, 0.5, 1]` (packages/interface/src/ShellLayout.tsx:206-216@723724b). Its z-index is 65. In floating layout the inner box has `p-2` (8 px) padding on all sides (packages/interface/src/ShellLayout.tsx:218-223@723724b).
- It is hidden on the Overview route (`/`) and when the explorer view mode is `knowledge` (that view has its own 384 px Knowledge inspector) (packages/interface/src/ShellLayout.tsx:49-51, 96@723724b).

Container (InspectorView)

- `presentation="floating"` (layout mode floating): `rounded-2xl` (16 px radius), background `bg-sidebar/65` (sidebar color at 65% alpha). When Quick Preview is open or the Size view is active, it becomes `bg-sidebar/80 backdrop-blur-2xl` (40 px blur) (packages/interface/src/components/Inspector/Inspector.tsx:76-88@723724b, packages/interface/src/ShellLayout.tsx:225-233@723724b).
- `presentation="inset"` (layout mode inset): no radius, `bg-app`, a 1 px left border `border-app-line`, plus the class `inspector-content-plane` (packages/interface/src/components/Inspector/Inspector.tsx:79-80@723724b).
- A 52 px transparent drag region sits at the top with `data-tauri-drag-region`, z 60, pointer-events none (packages/interface/src/components/Inspector/Inspector.tsx:89-95@723724b).
- Content wrapper: `flex h-full flex-col p-2.5 pb-2` (10 px sides and top, 8 px bottom), z 51 (packages/interface/src/components/Inspector/Inspector.tsx:97@723724b).
- Footer pop-out button, only when the platform can open windows (`onPopOut` is passed and `platform.showWindow` exists): a 1 px top border `border-sidebar-line`, `mt-2.5 pt-2`, centered button `p-1.5 rounded-lg`, hover `bg-sidebar-selected`; icon Phosphor `ArrowSquareOut` 16 px bold, color `sidebar-inkDull`, hover `sidebar-ink`; tooltip "Pop out Inspector" (packages/interface/src/components/Inspector/Inspector.tsx:107-121@723724b).

Empty state

- Centered text "Select an item to view details", `text-xs` (12 px), `text-sidebar-inkDull` (packages/interface/src/components/Inspector/Inspector.tsx:127-135@723724b).

Primitives (all in PI/components/Inspector/primitives/)

| Primitive | Exact styling |
|---|---|
| Tabs bar | Row `flex gap-0.5 p-0.5 bg-app-box/50 rounded-lg` (2 px gap, 2 px pad, 8 px radius) (packages/interface/src/components/Inspector/primitives/Tabs.tsx:24@723724b). Each tab is an icon-only button `p-2 rounded-md`, icon 16 px bold. Active: text `sidebar-ink` plus a shared animated pill `bg-sidebar-selected/60 rounded-md` that slides between tabs (framer `layoutId="activeTab"`, 0.2 s, ease `[0.25,1,0.5,1]`). Inactive: `sidebar-inkDull`, hover `sidebar-ink`. Focus ring `ring-1 ring-accent` (packages/interface/src/components/Inspector/primitives/Tabs.tsx:32-51@723724b). |
| Tab badge | Absolute `-top-1.5 -right-1.5`, min width 16 px, height 16 px, `text-[9px] font-bold bg-accent text-white rounded-full px-1`; shown only when `badge > 0` (packages/interface/src/components/Inspector/primitives/Tabs.tsx:54-58@723724b). |
| Tab tooltip | Hovering an inactive tab shows its label below it after a 0.3 s delay, fading from y -5: `mt-1 px-2 py-1 bg-app-box border border-app-line rounded-md shadow-lg`, text `text-xs font-medium sidebar-ink`. The active tab shows no tooltip (packages/interface/src/components/Inspector/primitives/Tabs.tsx:62-74@723724b). |
| TabContent | Only the active tab mounts. Enter animation: opacity 0 to 1 and y 10 to 0 over 0.15 s, ease `[0.25,1,0.5,1]`. Wrapper `flex-1 overflow-auto` (packages/interface/src/components/Inspector/primitives/TabContent.tsx:9-25@723724b). |
| Section | `space-y-3` (12 px). Header row `flex items-center gap-2 px-2`: optional icon 16 px bold `text-accent`, title `text-xs font-semibold uppercase tracking-wider text-sidebar-inkFaint`. Body `space-y-2 px-2` (packages/interface/src/components/Inspector/primitives/Section.tsx:11-22@723724b). |
| InfoRow | `flex justify-between items-start gap-3 text-xs`. Label `text-sidebar-inkDull shrink-0`. Value `text-sidebar-ink font-medium text-right truncate`; `mono` adds `font-mono text-[11px]` (packages/interface/src/components/Inspector/primitives/InfoRow.tsx:10-28@723724b). |
| Divider | `h-px bg-sidebar-line/50 mx-2` (packages/interface/src/components/Inspector/primitives/Divider.tsx:7-15@723724b). |
| Tag pill | `inline-flex items-center gap-1.5 rounded-full font-medium`; size sm `px-2 py-0.5 text-xs`, md `px-2.5 py-1 text-sm`. Background is the tag color with alpha `20` hex (about 12.5%), text is the tag color. A leading dot 6 px (sm) or 8 px (md) in the tag color. Optional remove button: Phosphor `X` 8 px (sm) or 10 px bold, `ml-0.5 p-0.5 rounded-full opacity-50`, hover opacity 100 and `bg-black/10`, aria-label "Remove tag" (packages/interface/src/components/Inspector/primitives/Tag.tsx:12-45@723724b). |
| Scroll body | Every scrolling tab body uses `no-scrollbar mask-fade-out ... overflow-y-scroll pb-10`. `mask-fade-out` fades the last 40 px to transparent (apps/web/src/index.css:60-71@723724b). `no-scrollbar` hides scrollbars (apps/web/src/index.css:52-58@723724b). |

Tag color: `tag.color || '#3B82F6'` (packages/interface/src/components/Tags/TagDot.tsx:4-6@723724b).

Primitives also export a `Thumbnail` (packages/interface/src/components/Inspector/primitives/Thumbnail.tsx@723724b) that nothing in the app uses. Do not port it.

### Variant selection

| Selection | Variant |
|---|---|
| 0 files | Empty state |
| 1 file | FileInspector |
| 2 or more | MultiFileInspector |

Source: packages/interface/src/components/Inspector/Inspector.tsx:36-45@723724b. The selection comes from the explorer SelectionContext, so routes that do not provide explorer selection always show the empty state.

### 1.1 FileInspector

Tabs, in this order (packages/interface/src/components/Inspector/variants/FileInspector.tsx:110-121@723724b):

| id | Tooltip label | Phosphor icon | Shown when |
|---|---|---|---|
| overview | Overview | Info | always (default tab) |
| sidecars | Sidecars | Image | always |
| instances | Instances | MapPin | always |
| chat | Chat | ChatCircle, badge 3 | dev builds only (`import.meta.env.DEV`) |
| activity | Activity | ClockCounterClockwise | file is local and has a Physical path |
| details | More | DotsThree | always |

The active tab is local state that starts at `overview` and resets whenever the FileInspector remounts (packages/interface/src/components/Inspector/variants/FileInspector.tsx:59@723724b). The tab content area sits `mt-2.5` (10 px) below the tabs (line 129).

Live data: the inspector re-reads the file with `files.by_id` through `useNormalizedQuery` with `resourceType: 'file'` and a `pathScope` of the parent directory, so tag and sidecar changes land without reselecting (lines 63-105).

#### Overview tab

Order of blocks, top to bottom (packages/interface/src/components/Inspector/variants/FileInspector.tsx:583-918@723724b). Vertical rhythm `space-y-5` (20 px):

1. Thumbnail. `File.Thumb` at size 200, iconScale 0.6, full width, centered with `px-4` (lines 586-593). [file-items.md](file-items.md) covers thumbnail resolution.
2. Name and kind. Name is `name + "." + extension` (if any), `text-sm font-semibold text-sidebar-ink`, centered, truncated. Below it the kind label `text-xs text-sidebar-inkDull mt-1` (lines 596-603).
   - Kind label rule (lines 574-581): if content kind is known and not `unknown`, use `kindLabel(file, extensionKinds)` which returns the loaded extension's `display_name`, else the stored `content_kind_name`, else the built-in kind string in lowercase (for example `image`) (packages/interface/src/components/QuickPreview/renderers.ts:166-172@723724b). If the kind is unknown: a File shows its extension (or "File"), a Directory shows "Directory", a Symlink shows "Symlink".
3. Quick actions row, `mt-2.5`, `flex items-center gap-1.5`, left aligned (lines 204-246). Each is a 28 px circle (`size-7 rounded-full border`), border `sidebar-line/30`, fill `sidebar-box/20`, icon 14 px bold `sidebar-inkDull`, hover fill `sidebar-box/30` and icon `sidebar-ink`, press `scale-95`:
   - Quick Preview, Phosphor `Eye`. Only when an explorer context exists (not in the pop-out window). Click calls `explorer.openQuickPreview(file.id)` (lines 207-216).
   - Favorite, Phosphor `Heart`. Local state only, never saved. Active state: border `accent/30`, fill `accent/20`, icon `accent` with Heart `fill` weight. Tooltip "Add to Favorites" or "Remove from Favorites" (lines 169, 179-182, 218-231).
   - Share, Phosphor `ShareNetwork`. Only when the file is local, has a Physical path, and `platform.shareFiles` exists (Tauri). Calls the OS share sheet with the path. Errors toast "Share Failed" (lines 171-202, 233-243).
4. Media metadata card, only when content kind is image or video and `image_media_data` or `video_media_data` exists, preceded by a Divider (lines 611-617). See "Media card" below.
5. Divider (line 619).
6. Section "Details" (icon Info): Size (formatBytes), Extension (files with an extension only), Kind (same label as above) (lines 622-628).
7. Space section (see 1.4), only for a local directory that is exactly a space root (line 630).
8. Section "Dates" (icon Calendar), rows in order: Captured (video `date_captured`, date only), Taken (image `date_taken`, date and time), Created, Modified, Changed by (local Physical files whose path is inside a space with at least one change), Accessed (if present) (lines 633-661). Date format: `toLocaleDateString('en-US', {month:'short', day:'numeric', year:'numeric'})`, for example "Jan 19, 2026". Taken uses `toLocaleString('en-US', {month:'short', day:'numeric', year:'numeric', hour:'2-digit', minute:'2-digit'})` (lines 543-559).
9. Space History section (see 1.4), only for a local non-directory file inside a space with versioning on (line 663).
10. Section "Image Info" (icon Image) when `image_media_data` exists (lines 666-721). Rows: Dimensions `W × H`, Location `12.34567° N, 98.76543° W` (5 decimals, hemisphere letters; lines 535-540), Camera `make model`, Lens, ISO, Focal Length, Aperture, Shutter Speed. Each row only when its field is truthy.
11. Section "Video Info" (icon Image, not a film icon) when `video_media_data` exists (lines 724-765). Rows: Resolution, Duration `m:ss`, Codec, Bitrate `round(bit_rate/1e6) Mbps`, Frame Rate `round(fps*100)/100 fps`, Audio `codec · channels`.
12. Section "Audio Info" (icon Image) when `audio_media_data` exists (lines 768-819). Rows: Artist, Album, Title, Duration `m:ss`, Codec, Bitrate `round(bit_rate/1000) kbps`, Genre, Year.
13. Section "Storage" (icon HardDrive): Path (Physical path, Cloud path, or the word "Content"), Local Yes/No (lines 822-834). The path is a single truncated line, right aligned.
14. Section "Tags" (icon Tag) (lines 837-891): wrapped row `gap-1.5` of sm Tag pills, each with a remove X, then an "+ Add tags" pill button `bg-app-box border-app-line rounded-full px-2 py-0.5 text-xs font-medium text-ink-dull`, hover `bg-app-hover text-ink`. The button opens the tag picker popover (see 1.5).
15. Footage section (see section 2), only for a local video or folder (line 893).
16. Section "AI Processing" (icon Sparkle) for image, video or audio files (lines 896-917). It shows an "Extracted Text" box only when `content_identity.text_content` is set: box `bg-app-box/40 border-app-line/50 rounded-lg border p-3 mt-2`, header with Phosphor `TextAa` 16 px `text-accent` and "Extracted Text" `text-xs font-medium`, then a `pre` `max-h-40` (160 px) scrollable, `whitespace-pre-wrap text-xs text-sidebar-inkDull`. When there is no text the section header renders with an empty body.

Media card ("iOS Photos style") (packages/interface/src/components/Inspector/variants/FileInspector.tsx:250-533@723724b):

- Header (only when a capture date exists): date `text-sm font-semibold sidebar-ink` formatted as `Weekday • Mon D, YYYY • HH:MM` (24 h, en-US), and below it Phosphor `Image` 12 px plus the file name (stem only) `text-xs sidebar-inkDull` (lines 256-272, 436-446).
- Card: `bg-app-box/60 border-app-line/50 mx-2 rounded-xl border` (line 450).
  - Camera header row (when make or model exists): `px-3 py-2.5 border-b border-app-line/30`. Left: "Make Model" `text-sm font-medium`. Right: format badge `bg-app-box border-app-line rounded-md border px-1.5 py-0.5 text-[10px] font-semibold` and, if GPS exists, Phosphor `MapPin` 14 px fill (lines 452-470).
  - Format badge mapping (lines 285-304): HEIC and HEIF to HEIF; JPG and JPEG to JPEG; PNG; WEBP to WebP; RAW; DNG; CR2, NEF, ARW to RAW; MOV; MP4; M4V; WEBM to WebM; MKV; AVI; anything else shows the uppercase extension.
  - Body `space-y-1 px-3 py-2.5`, each line `text-xs sidebar-inkDull`: lens line (`lens_model` or else `focal_length`, then aperture appended with a space, `f/` replaced by `ƒ`), resolution line `"12.2 MP • 4032 × 3024 • 3 MB"` (MP has one decimal, under 1 MP shows `NNN KP`), video line `"H264 • 30 fps • 12.3 Mbps"` (codec uppercased, fps rounded, Mbps one decimal), duration line with Phosphor `Timer` 12 px and `m:ss` (lines 274-278, 318-357, 389-418, 472-495).
  - Tech row (images with specs): `border-t px-3 py-2 flex justify-between`, items `text-[11px]`: `ISO 100`, focal length, aperture (ƒ form), shutter speed, then the color profile as an uppercase badge (lines 360-386, 497-519). The color profile badge only appears when at least one spec exists.
- Location map below the card when latitude and longitude are both truthy (see 1.6) (lines 524-530).

#### Sidecars tab

(packages/interface/src/components/Inspector/variants/FileInspector.tsx:922-1095@723724b)

- Intro text "Derivative files and associated content generated by Spacedrive" `text-xs sidebar-inkDull` (line 955-957). Body `px-2 pt-2 space-y-4`.
- Empty message, centered `py-8 text-xs` (lines 945-951, 959-962): not local: "Sidecars are kept on the device that holds this file"; loading: "Loading sidecars"; error: "Could not read this file's sidecars"; none: "No sidecars generated yet".
- Each sidecar row (lines 1062-1094): `bg-app-box/40 border-app-line/50 rounded-lg border p-2.5 gap-3`, hover `bg-app-box/60`. Left a 48 px square `bg-app-box border-app-line rounded border` holding either a preview image (`object-cover`) or a 24 px kind icon from @sd/assets. Right three lines: kind `text-xs font-medium sidebar-ink`; `variant · size` (`in cache` when size is null) `text-[11px]`; `FORMAT · producer` (`core` shows as "Spacedrive") `text-[10px] sidebar-inkDull/70`.
- Preview image only for formats webp, jpg, jpeg, png (line 979). Address rules: `thumbnail` uses the hot-thumb URL, `thumbstrip` uses `/hot-thumbstrip/<source>/<uuid>/<version>`, `content` uses `/sidecar/<library>/<content_uuid>/<kind>/<variant>.<format>?v=<version>` (lines 1000-1025; packages/interface/src/contexts/ServerContext.tsx:170-206@723724b). A failed image falls back to the icon (lines 1026-1027, 1073).
- Icon mapping (lines 1029-1037): `ply` to `Mesh`; `txt srt vtt json` to `Text`; `mp4 mov` to `Video`; `wav` to `Audio`; preview formats to `Image`; else `Document`. All via `getIcon(name, true)` (dark variant forced).
- Right-click a row: context menu with one item "Show in Finder" (Phosphor MagnifyingGlass), only when `platform.revealFile` exists (lines 1039-1060). The label is "Show in Finder" on every OS.
- Refresh: when any job leaves the queued, running or paused states, the list refetches (lines 930-943).

#### Instances tab

(packages/interface/src/components/Inspector/variants/FileInspector.tsx:1097-1312@723724b)

- Not content-hashed: text "This file has not been content-hashed yet. Instances will appear after indexing completes." (lines 1160-1169).
- Loading: "Loading instances..." centered (lines 1152-1158).
- Intro "All copies of this file across your devices and sources" (line 1173-1175).
- 0 or 1 instance: "No alternate instances found" (lines 1177-1180).
- Otherwise grouped by device slug (Cloud paths group as `cloud`, others `unknown`) (lines 1125-1141). Group header `px-2 gap-2`: 16 px device icon (`getDeviceIcon`), device name `text-xs font-semibold` (falls back to the slug), spacer, count bubble 20 px circle `bg-app-box border-app-line text-[10px] font-semibold` (lines 1189-1204).
- Instance row `px-2 py-1.5 rounded-md gap-2`, hover `bg-app-box/40`, tooltip is the full path (lines 1244-1248): 20 px thumb with 3 px radius; `name.ext` `text-xs truncate`; up to 3 tag dots 6 px plus `+N` `text-[9px] text-ink-faint`; modified date `Mon D` `text-[10px]`; size right aligned min width 50 px `text-[10px]`; a 6 px local dot `bg-accent` (local, tooltip "Available locally") or `bg-sidebar-inkDull/40` ("Remote") (lines 1249-1309).

#### Activity tab

Shown only for local Physical files. Body `px-2 pt-2 pb-10` wrapping `ActivityFeed` (packages/interface/src/components/Inspector/variants/FileInspector.tsx:148-154@723724b). ActivityFeed (packages/interface/src/components/Activity/ActivityFeed.tsx:98-161@723724b):

- Loading: "Loading activity…" (line 103-105).
- Not in a space: "Changes are recorded inside spaces. Make this folder, or one above it, a space to see who changes what here." (lines 106-113).
- No changes: "No changes in {space} here yet. Edits by you, your agents and other apps show up here with who made them." (lines 114-121).
- Rows `p-2 rounded-lg gap-2.5`, hover `bg-app-box/40`: actor icon 15 px bold (agent `Robot` in accent, device `Desktop`, person `User`), sentence `text-xs` like "You edited notes.md" (verbs: create created, mkdir made folder, modify edited, move moved, delete deleted; a move shows "a to b"; watcher changes show the daemon's summary), relative time `text-[11px]` (lines 9-15, 77-92, 123-138).
- Agent writes with an `undo_id` show a gray xs "Undo" button with `ArrowCounterClockwise` 12 px that opens the Undo dialog (lines 139-156).
- Relative time `ago()`: under 60 s "just now", under 1 h "N min ago", under 24 h "N h ago", else `Mon D` (lines 188-194).
- Polls every 10 s (`REFRESH_MS`) (lines 7, 43-46, 56-67).

#### Chat tab (dev only)

Hard-coded mock conversation of 5 messages (Sarah, You, AI Assistant, Alex), a text input "Type a message...", attach and send buttons, and chips "Ask AI", "Share File", "Create Task". None of it does anything (packages/interface/src/components/Inspector/variants/FileInspector.tsx:1314-1476@723724b). Production builds do not show it.

#### More tab ("details")

(packages/interface/src/components/Inspector/variants/FileInspector.tsx:1484-1550@723724b)

- "Content Identity" (icon Fingerprint) when hashed: Content Hash (first 16 chars + "...", mono), Integrity Hash (same, if set), MIME Type ID (if not null).
- "Metadata" (icon Hash): File ID (first 8 chars + "...", mono), Content Kind (raw `content_kind` or "Unknown"), Kind Name (mono, only when `content_kind_name` set), Extension.
- "System" (icon DotsThree): Entry Kind (`File`/`Directory`/`Symlink`), Local Yes/No, Instances (`alternate_paths.length + 1`).

### 1.2 MultiFileInspector

(packages/interface/src/components/Inspector/variants/MultiFileInspector.tsx:20-226@723724b)

- Stacked thumbnails in a square box `px-2 pb-4`, using the last 3 selected files, newest first (lines 22-24, 97-123):
  - 1 file: one thumb at size 240.
  - 2 or 3 files: thumbs at size 180, absolutely stacked. Index 0 (last selected): 76% box, z 30, no rotation. Index 1: 80%, z 20, rotate -5°. Index 2: 84%, z 10, rotate 7°. Each `rounded-lg shadow-md shadow-black/20`.
- Title "{n} Items Selected", `text-lg font-semibold sidebar-ink`, centered (lines 126-132). Then Divider.
- "Summary" (icon Files): Total Size (sum, formatBytes), Items (count) (lines 137-140).
- "Types" (icon Folder): up to 5 rows of content kinds sorted by count desc, label capitalized (`Image`, `Video`, `Unknown`) (lines 143-153).
- "Tags" (icon Tag): every tag on any file, sorted by count desc. A tag on all files shows at opacity 1; a tag on some files shows at opacity 0.5 with "(count)" appended `text-[10px]`. No remove button (lines 156-182).
- "Dates" (icon Calendar): Created and Modified as `earliest - latest` using the default locale `toLocaleDateString()`, or a single date when equal (lines 185-223). Note the format differs from the single-file inspector (en-US short month).

### 1.3 Pop-out inspector window (desktop only)

- The footer button calls `platform.showWindow({type: 'Inspector', item_id: null})` and hides the docked inspector (packages/interface/src/ShellLayout.tsx:79-93@723724b). When that window emits `inspector-window-closed`, the docked inspector comes back (packages/interface/src/ShellLayout.tsx:53-77@723724b).
- The window route `/inspector` renders `PopoutInspector` inside `h-screen bg-app pt-[52px]` with its own 52 px drag region (apps/tauri/src/App.tsx:244-262@723724b).
- It reads selected ids from the platform, listens for `onSelectedFilesChanged`, loads only the first id with `files.by_id`, shows "Loading..." while loading, and never shows the multi-file variant or the pop-out button (packages/interface/src/components/Inspector/Inspector.tsx:141-238@723724b). The Quick Preview action is hidden there because no explorer context exists (packages/interface/src/components/Inspector/variants/FileInspector.tsx:167-168, 207@723724b).

### 1.4 Space sections inside Overview

- Space (icon Planet), local directory that is exactly a space root (packages/interface/src/components/Spaces/SpaceInspectorSection.tsx:9-43@723724b): Name, Kind (Workspace or Folder), Content indexing On/Off, Versioning On/Off, Used by (comma list, if any), then a full-width gray sm button "Space settings…" that opens the space settings dialog (packages/interface/src/components/Spaces/SpaceDialogs.tsx@723724b, owned by the chrome or settings agent).
- History (icon ClockCounterClockwise), local file inside a space with versioning on (packages/interface/src/components/Spaces/SpaceHistorySection.tsx:24-158@723724b): polls `spaces.history` every 10 s with limit 20. Loading "Loading versions…"; empty "No versions yet. {space} keeps one each time this file changes." Each row: author (`When versioning started` for baseline, `Outside Spacedrive` for watcher, else actor name or "You", with " restored" suffix for restores) `text-xs`, then `ago · size` (or "Deleted") and the other path when it differs `text-[11px]`. A gray xs "Restore" button (ArrowCounterClockwise 12 px) on each non-deleted row. Restore toasts: "{name} already matches that version" (info), "Restored {name} from {ago}" or "Restored to {path}, since something took the name" (success). After a restore with an undo id, a line "Restored from {ago}. Undo the restore" appears; the link opens the Undo dialog. Footer line "Kept {retention_days} days unless a snapshot pins them." (`…` until loaded).

### 1.5 Tag picker popover ("+ Add tags")

(packages/interface/src/components/Tags/TagSelector.tsx:29-273@723724b)

- Popover content 256 px wide (`w-64 p-0`) (line 259).
- Search row `px-3 py-2 border-b`: Phosphor MagnifyingGlass 16 px `ink-dull`, input placeholder "Search tags..." `text-sm`, autofocus (lines 146-160).
- List `max-h-64` (256 px) scroll (line 163). Matching is a case-insensitive substring on the tag's full `path` (lines 64-69).
- When the query is non-empty and no tag path equals it exactly: a first row "Create tag "**query**"" with Phosphor Plus 16 px bold and a `↵` kbd chip (lines 165-188).
- Rows `px-3 py-2 text-sm gap-2`: 8 px color dot, name, and for nested tags a parent-path chip `text-xs text-ink-faint bg-app-line rounded px-1.5 py-0.5` (lines 195-226). Highlighted row `bg-app-hover text-ink`; others `text-ink-dull`.
- Empty with no query: "No tags yet" (lines 190-193).
- Keys: ArrowDown and ArrowUp move the highlight; Enter picks the highlighted tag, or creates the tag when nothing matches; Escape closes (lines 77-100).
- Creating a tag picks a random hex color, calls `tags.create`, then applies it to the content (or file) and then calls `onSelect`, which in the inspector applies it a second time (lines 108-141; packages/interface/src/components/Inspector/variants/FileInspector.tsx:866-880@723724b).
- Apply target from the inspector: `Content` with the content uuid when hashed, else `File` with the file id (packages/interface/src/components/Inspector/variants/FileInspector.tsx:868-878@723724b). Remove from a pill always targets `File` with this file id (lines 846-854). On failure: toast "Failed to remove tag: {err}".

### 1.6 Location map

(packages/interface/src/components/Inspector/LocationMap.tsx@723724b)

- Inline: 128 px tall map (`h-32`) inside the card styling `bg-app-box/60 border-app-line/50 mx-2 rounded-xl border`, zoom 13, no attribution (lines 308-314, 365-372). Hover shows a centered chip "Click to expand" (`bg-app-box/90 px-3 py-2 text-xs font-medium`) over `bg-app/20` (lines 372-376).
- Footer row `px-3 py-2 border-t border-app-line/30`: left a link-styled button with Phosphor MapPin 14 px fill and `lat, lon` to 4 decimals, `text-xs font-medium text-accent`; right "Open in Maps" `text-accent opacity-60`, which opens `https://www.google.com/maps/search/?api=1&query=lat,lon` in a new tab (lines 378-401).
- Marker: 32 px teardrop, `--color-accent` fill, 3 px `--color-app` border, rotated -45°, shadow `0 4px 12px rgba(0,0,0,0.4)`, 10 px inner dot in `--color-app` (lines 283-306).
- Tiles: Protomaps vector tiles with an embedded key, fonts from protomaps.github.io (lines 60-69). Map colors are read from CSS variables at mount, so the map follows the active theme: background and land `--color-app`, water `--color-app-dark-box`, waterways, borders and minor roads `--color-app-line`, parks and buildings `--color-app-box`, major roads `--color-app-selected`, highways `--color-app-hover`, road casings `--color-app-darker-box`, labels `--color-ink-dull` with a halo in `--color-app` (lines 41-56). Layer list and widths are in lines 70-262.
- Expanded: fixed full-window overlay `bg-app/95 backdrop-blur-sm` with an 80vw by 80vh rounded box, a close X (20 px) top right, and `lat, lon` to 6 decimals bottom left (lines 346-363).

### Behavior

1. Selection drives the variant (1.0). The inspector does not take focus.
2. The FileInspector tab state is per mount; switching from one file to another keeps the same component, so the selected tab persists across single-file selections; switching to multi-select and back resets it to Overview.
3. Tags: click X on a pill removes the tag from this file only; "+ Add tags" opens the picker; picking a tag applies it to content when hashed. Tag queries refetch after any tag mutation (packages/interface/src/hooks/useRefetchTagQueries.ts:8-16@723724b).
4. Quick Preview button opens the in-shell preview for this file.
5. Sidecars refetch when jobs finish; footage rows refetch when footage jobs finish.
6. The inspector hides on `/` and in Knowledge view, and animates in and out.
7. Pop-out (desktop): docks back when the window closes.

### Source

| Part | Location |
|---|---|
| Variant selection, container, empty state, pop-out | packages/interface/src/components/Inspector/Inspector.tsx:27-238@723724b |
| Placement, width animation, pop-out wiring | packages/interface/src/ShellLayout.tsx:49-104, 205-238@723724b |
| Width constant | packages/interface/src/contexts/ShellGeometryContext.tsx:5@723724b |
| Primitives | PI/components/Inspector/primitives/*.tsx |
| FileInspector tabs | packages/interface/src/components/Inspector/variants/FileInspector.tsx:58-162@723724b |
| Quick actions | packages/interface/src/components/Inspector/variants/FileInspector.tsx:165-247@723724b |
| Media card | packages/interface/src/components/Inspector/variants/FileInspector.tsx:250-533@723724b |
| Overview tab | packages/interface/src/components/Inspector/variants/FileInspector.tsx:542-920@723724b |
| Sidecars tab | packages/interface/src/components/Inspector/variants/FileInspector.tsx:922-1095@723724b |
| Instances tab | packages/interface/src/components/Inspector/variants/FileInspector.tsx:1097-1312@723724b |
| Chat tab (dev) | packages/interface/src/components/Inspector/variants/FileInspector.tsx:1314-1476@723724b |
| More tab | packages/interface/src/components/Inspector/variants/FileInspector.tsx:1484-1550@723724b |
| Multi-select | packages/interface/src/components/Inspector/variants/MultiFileInspector.tsx:20-226@723724b |
| Knowledge inspector | packages/interface/src/components/Inspector/variants/KnowledgeInspector.tsx:12-180@723724b, mounted at packages/interface/src/routes/explorer/views/KnowledgeView.tsx:285-294@723724b |
| Activity feed | packages/interface/src/components/Activity/ActivityFeed.tsx@723724b |
| Space sections | packages/interface/src/components/Spaces/SpaceInspectorSection.tsx@723724b, packages/interface/src/components/Spaces/SpaceHistorySection.tsx@723724b |
| Tag picker | packages/interface/src/components/Tags/TagSelector.tsx@723724b |
| Map | packages/interface/src/components/Inspector/LocationMap.tsx@723724b |

### Wire ops

| Wire string | Input | Output fields read | Hook and call site |
|---|---|---|---|
| `query:files.by_id` | `FileByIdQuery {file_id}` | whole `File` | useNormalizedQuery, resourceType `file`, pathScope parent dir: packages/interface/src/components/Inspector/variants/FileInspector.tsx:95-103@723724b. Pop-out: useLibraryQuery at packages/interface/src/components/Inspector/Inspector.tsx:204-212@723724b |
| `query:files.sidecars` | `FileSidecarsInput {path: SdPath}` | `content_uuid`, `sidecars[] {kind, variant, format, size, producer, address, path}` | useLibraryQuery, enabled when local: packages/interface/src/components/Inspector/variants/FileInspector.tsx:923-926@723724b |
| `query:files.alternate_instances` | `AlternateInstancesInput {entry_uuid}` (the file id) | `instances: File[]` | useNormalizedQuery resourceType `file`, enabled when hashed: packages/interface/src/components/Inspector/variants/FileInspector.tsx:1099-1107@723724b |
| `query:devices.list` | `ListLibraryDevicesInput {include_offline: true, include_details: false, show_paired: true}` | device `slug`, `name`, icon fields | useNormalizedQuery resourceType `device`: packages/interface/src/components/Inspector/variants/FileInspector.tsx:1112-1120@723724b |
| `action:tags.apply.input` | `ApplyTagsInput {targets: {type:'Content'\|'File', ids}, tag_ids}` | none | useLibraryMutation: packages/interface/src/components/Inspector/variants/FileInspector.tsx:563@723724b, packages/interface/src/components/Tags/TagSelector.tsx:45-47@723724b |
| `action:tags.unapply.input` | `UnapplyTagsInput {targets:{type:'File', ids:[file.id]}, tag_ids}` | none | packages/interface/src/components/Inspector/variants/FileInspector.tsx:564, 848-854@723724b |
| `action:tags.create.input` | `CreateTagInput {path, color, icon: null}` | `tag` | packages/interface/src/components/Tags/TagSelector.tsx:42-44, 115-119@723724b |
| `query:tags.search` | `{query: '', limit: null}` | `tags[] {id, name, path, color}` | useNormalizedQuery resourceType `tag`: packages/interface/src/components/Tags/TagSelector.tsx:49-56@723724b |
| `query:spaces.list` | `{source_id: null}` | `spaces[] {id, name, path, kind, content_indexing, versioning, used_by}` | packages/interface/src/components/Spaces/useSpaces.ts:5-14@723724b, packages/interface/src/components/Activity/ActivityFeed.tsx:42-48@723724b (10 s poll) |
| `query:spaces.history` | `SpaceHistoryInput {id, path, limit: 20}` | `versions[]`, `retention_days` | packages/interface/src/components/Spaces/SpaceHistorySection.tsx:76-82@723724b (10 s poll) |
| `action:spaces.restore.input` | `SpaceRestoreInput {id, version, snapshot: null, path: null}` | `restored[] {undo, conflict, landed}` | packages/interface/src/components/Spaces/SpaceHistorySection.tsx:83, 98-103@723724b |
| `query:spaces.changes` | `SpaceChangesInput {id, order:'newest', path, limit}` (limit 50 for the feed, 1 for "Changed by") | `changes[] {seq, op, path, to_path, origin, actor, at, summary, undo_id}` | packages/interface/src/components/Activity/ActivityFeed.tsx:54-75@723724b (10 s poll) |
| `query:actors.me` | `{}` | `actor.id` | packages/interface/src/components/Activity/ActivityFeed.tsx:18-20@723724b, staleTime Infinity |
| `query:extensions.list` (core) | `{}` | extension kinds for kind labels | packages/interface/src/hooks/useExtensionKinds.ts:13-19@723724b |
| Footage ops | see section 2 | | |

The hot-thumb and thumbstrip URLs in the Sidecars tab use `action:thumbs.request.input` and `action:thumbstrips.request.input` plus event subscriptions on `thumbnail` and `thumbstrip` resources (packages/interface/src/routes/explorer/hooks/useHotThumb.ts:55-90@723724b; packages/interface/src/routes/explorer/hooks/useHotThumbstrip.ts:40-90@723724b). [file-items.md](file-items.md) covers them.

### Replicate

- [ ] **R-INSP-1** Inspector width 280 px; 0.3 s width animation with ease (0.25, 1, 0.5, 1); hidden on Overview and in Knowledge view (1, Looks).
- [ ] **R-INSP-2** Floating: 16 px radius, sidebar color at 65% alpha, 80% plus blur when preview or Size view is active; inset: app color, left 1 px app-line border, no radius.
- [ ] **R-INSP-3** Container padding 10 px top and sides, 8 px bottom; 52 px drag region at the top.
- [ ] **R-INSP-4** Empty state text "Select an item to view details", 12 px, sidebar-inkDull.
- [ ] **R-INSP-5** Icon-only tab bar with sliding selected pill, delayed (300 ms) hover tooltip, accent badge for counts.
- [ ] **R-INSP-6** Tab order Overview, Sidecars, Instances, (Chat dev), Activity (local only), More.
- [ ] **R-INSP-7** Section header: 16 px accent icon, 12 px uppercase semibold tracking-wider title in sidebar-inkFaint.
- [ ] **R-INSP-8** InfoRow: label left dull, value right medium, truncating; mono values 11 px.
- [ ] **R-INSP-9** Overview order: thumb 200, name.ext, kind label, quick actions, media card, Details, Space, Dates, History, Image/Video/Audio Info, Storage, Tags, Footage, AI Processing.
- [ ] **R-INSP-10** Kind label uses extension display name, else stored kind id, else lowercase built-in kind.
- [ ] **R-INSP-11** Media card date format `Weekday • Mon D, YYYY • HH:MM`, format badge mapping table, MP to one decimal or KP, ƒ aperture.
- [ ] **R-INSP-12** Location rows: 5-decimal coordinates with N/S/E/W; map 128 px with "Click to expand" hover and "Open in Maps".
- [ ] **R-INSP-13** Tags: pills with 12.5% tag-color fill; X removes from File target; "+ Add tags" opens 256 px picker; picker search on full path; "Create tag" row; arrows, Enter, Escape.
- [ ] **R-INSP-14** Sidecars tab four empty messages; row layout with 48 px preview; icon mapping table; right-click "Show in Finder".
- [ ] **R-INSP-15** Instances grouped by device with count bubble; row layout with tag dots, date, size, local dot.
- [ ] **R-INSP-16** Activity tab only for local files; three empty messages; verbs table; Undo button for agent writes; `ago()` format.
- [ ] **R-INSP-17** More tab: hashes truncated to 16 chars plus "...", file id 8 chars plus "...".
- [ ] **R-INSP-18** Multi-select: stacked 3 thumbs with -5° and 7° rotations; "{n} Items Selected"; Summary, Types (top 5), Tags with 50% opacity for partial coverage, Dates range.
- [ ] **R-INSP-19** Space and History sections, Restore and Undo the restore flows, 10 s refresh.
- [ ] **R-INSP-20** Sizes use base-1024 whole-number formatting.

### Known gaps

| Gap | Where | GPUI |
|---|---|---|
| **G-INSP-1** Favorite button only flips local state, has a TODO and never persists. | packages/interface/src/components/Inspector/variants/FileInspector.tsx:169, 179-182@723724b | Replicate the button as-is (visible today); mark as known gap. |
| **G-INSP-2** The "AI Processing" section header shows with an empty body when no extracted text exists. | packages/interface/src/components/Inspector/variants/FileInspector.tsx:896-917@723724b | Replicate as-is, known gap. |
| **G-INSP-3** Video, Audio and Image Info sections all use the `Image` icon. | packages/interface/src/components/Inspector/variants/FileInspector.tsx:667, 725, 769@723724b | Replicate (visible). |
| **G-INSP-4** Chat tab is a hard-coded mock in dev builds; its Phosphor icons are given `size={4}` and `size={3}`, so they render at 4 px and 3 px. | packages/interface/src/components/Inspector/variants/FileInspector.tsx:1314-1476@723724b | Do not ship in release; known gap. |
| **G-INSP-5** `hasLocation` uses truthiness, so a coordinate of exactly 0 hides the map and pin. The Image Info "Location" row uses `!= null`, so the two disagree. | packages/interface/src/components/Inspector/variants/FileInspector.tsx:428, 524, 674-675@723724b | Known gap; do not replicate the inconsistency on purpose. |
| **G-INSP-6** Expanded map: the map instance is created only on mount with lat/lon deps and is not moved to the new container, and `window.maplibregl` is never set, so the expanded view's NavigationControl call would throw. The expanded overlay likely shows an empty box. | packages/interface/src/components/Inspector/LocationMap.tsx:272-344@723724b | Known gap. Needs a screenshot to confirm. |
| **G-INSP-7** Map tile API key is embedded in client code and Google Maps opens in a browser tab. | packages/interface/src/components/Inspector/LocationMap.tsx:64, 392-395@723724b | Product decision for later. |
| **G-INSP-8** Creating a tag from the picker applies it twice (once inside the picker, once in the inspector's `onSelect`). | packages/interface/src/components/Tags/TagSelector.tsx:121-135@723724b; packages/interface/src/components/Inspector/variants/FileInspector.tsx:866-880@723724b | Known gap, do not replicate the double call. |
| **G-INSP-9** Tag apply targets content but remove targets the file, so removing a tag added to content from one copy may leave it on other copies. Intended per the comment. | packages/interface/src/components/Inspector/variants/FileInspector.tsx:846-854, 868-878@723724b | Replicate. |
| **G-INSP-10** Multi-select dates use the system locale while single-file dates use en-US. | packages/interface/src/components/Inspector/variants/MultiFileInspector.tsx:194-218@723724b vs packages/interface/src/components/Inspector/variants/FileInspector.tsx:543-550@723724b | Known gap. |
| **G-INSP-11** "Show in Finder" label on all platforms. | packages/interface/src/components/Inspector/variants/FileInspector.tsx:1043@723724b | Known gap; the explorer context menu agent may have platform labels. |
| **G-INSP-12** Primitives `Thumbnail` is unused. | packages/interface/src/components/Inspector/primitives/Thumbnail.tsx@723724b | Do not port. |
| **G-INSP-13** KnowledgeInspector is a prototype: a canned reply "This is a prototype. AI responses will be implemented soon!" 500 ms after send; chips do nothing. Knowledge view is dev only. | packages/interface/src/components/Inspector/variants/KnowledgeInspector.tsx:24-47, 165-176@723724b; packages/interface/src/routes/explorer/ViewModeMenu.tsx:91@723724b | Do not ship; known gap. |
| **G-INSP-14** The variants README describes a `variant` prop and future Device/Volume variants that do not exist. | packages/interface/src/components/Inspector/variants/README.md@723724b | Ignore. |

### States to compare in the React app

- Empty inspector: open `/explorer` on Demo Home, click empty space.
- Single image, Overview tab, scrolled top and bottom: Photos, click a JPEG with EXIF (look for one with GPS to show the map).
- Expanded map overlay: click the map on a GPS photo.
- Single video, Overview with Video Info and Footage section: Videos, click a video.
- Single audio file with Audio Info: Music, click a track.
- Sidecars tab with previews and the right-click menu: a photo that has thumbnails.
- Sidecars tab empty state for a file with none: Documents, a text file.
- Instances tab with "No alternate instances found" and with groups (if the demo has duplicates).
- Activity tab inside and outside a space.
- More tab: a hashed file.
- Multi-select of 3 mixed files (Cmd/Ctrl-click three files in Photos and Documents).
- Tag picker open with the "Create tag" row: click "+ Add tags", type a new name.
- Tab tooltip: hover an inactive tab for 0.5 s.
- Inset layout vs floating layout (Settings > Appearance layout toggle; [shell.md](shell.md) covers the control).
- Light theme Overview of a photo.

## 2. Footage section (inspector) and video badges

### Looks

Section "Footage", icon Phosphor `FilmReel` (packages/interface/src/components/Footage/FootageSection.tsx:89-146@723724b). Shown only for a local file with a Physical path that is not virtual, and is a directory or a video (packages/interface/src/components/Footage/useFootage.ts:38-45@723724b).

Contents in order, for videos (folders only get the buttons and blocked reasons):

1. Status rows (lines 299-328): error shows the error string; loading shows "Reading footage state…"; otherwise rows Transcript (Yes/None), Proxy (Yes/None), Shots (count or "Not detected"), Analysis ("Not analyzed", "N of M shots", or "N shots").
2. Shot strip (lines 153-218): horizontal scroll row `gap-1.5`, each keyframe 78 by 44 px (`h-11 w-[78px]`) `rounded-md object-cover`, hover opacity 80%, with a timecode chip bottom right `text-[9px] bg-black/60 text-white rounded px-1`. Tooltip "Shot N at m:ss: description". Under it, up to 4 described shots as rows "m:ss  description" (2-line clamp), then "{n} more described shots". Clicking a shot or row opens Quick Preview at that time.
3. Transcript excerpt (lines 221-246): the first segments joined until 220 characters, clamped to 3 lines, then an accent link "Open transcript" that opens Quick Preview.
4. Analysis rows (lines 248-297): Captions, Scene labels, Faces, each "Local model", "Cloud only" or "No model"; Captions adds "D of S shots · Local model" once analysis ran. If any are missing a local model: "Analyze skips captions, scene labels, faces until a local model is installed in Settings › Models."
5. Running jobs started from this app (lines 103-113): label plus percentage and a `JobProgressBar`.
6. Buttons grid, 2 columns, `gap-1.5 pt-1` (lines 115-138): Transcribe (Phosphor Subtitles), Make proxy (FilmSlate), Detect shots (FilmStrip), Analyze (MagicWand), then a full-width "Export timeline" (Export). Button style `border-sidebar-line/30 bg-sidebar-box/20 text-sidebar-ink rounded-md border px-2 py-1.5 text-xs font-medium gap-1.5`, icon 13 px bold; hover `bg-sidebar-box/40`, press scale 0.98; disabled opacity 50% (lines 330-361). A running job's label gets "…" appended.
7. Blocked reasons: each distinct capability `reason` as a `text-[11px]` paragraph (lines 81-87, 140-144).

Video badges over grid thumbnails (packages/interface/src/components/Footage/VideoBadges.tsx:13-51@723724b): a row of black 60% chips `text-[10px] font-medium text-white`: a transcript marker (Subtitles 10 px), a shot count (FilmStrip 10 px plus number), and the duration timecode. Used by the grid view ([file-items.md](file-items.md)).

Timecode format: `m:ss` or `h:mm:ss` (packages/interface/src/components/Footage/useFootage.ts:132-139@723724b).

### Behavior

1. Capabilities load once per 30 s staleness; each button is disabled when its capability is unavailable, a job of that type is running, or any footage call is pending. Its tooltip is the capability reason (packages/interface/src/components/Footage/FootageSection.tsx:116-129@723724b).
2. Starting a job calls `media.footage.run` per target, tracks job ids in a client store keyed `device_slug:path`, and toasts "{Label} started" with "Follow it in Jobs" or "{n} jobs, follow them in Jobs". Zero jobs toasts info "There are no videos to process here". Failure toasts "{Label} could not start" (packages/interface/src/components/Footage/useFootage.ts:55-82@723724b).
3. Export timeline needs a folder picker (Tauri). It asks "Choose where to save the timeline", then calls `media.footage.export` with name = file name (or "Spacedrive timeline" for several), `formats: []`, `media: 'original'`. Success toasts "Exported N clip(s)" with file names and warnings. Failure toasts "Timeline export failed". Tooltip default "FCPXML, EDL and OTIO, cut at detected shots" (packages/interface/src/components/Footage/useFootage.ts:84-112@723724b; packages/interface/src/components/Footage/FootageSection.tsx:130-137@723724b).
4. When a tracked job finishes, status and media sidecars refetch (packages/interface/src/components/Footage/FootageSection.tsx:71-79@723724b).
5. Shot clicks call `openQuickPreview(file.id, {startSeconds})` (packages/interface/src/components/Footage/FootageSection.tsx:161-162@723724b).

### Source

| Part | Location |
|---|---|
| Section | packages/interface/src/components/Footage/FootageSection.tsx:35-147@723724b |
| Shot strip | packages/interface/src/components/Footage/FootageSection.tsx:149-218@723724b |
| Transcript excerpt | packages/interface/src/components/Footage/FootageSection.tsx:220-246@723724b |
| Analysis rows | packages/interface/src/components/Footage/FootageSection.tsx:248-297@723724b |
| Status rows | packages/interface/src/components/Footage/FootageSection.tsx:299-328@723724b |
| Buttons | packages/interface/src/components/Footage/FootageSection.tsx:330-361@723724b |
| Jobs, export, summaries | packages/interface/src/components/Footage/useFootage.ts@723724b |
| Badges | packages/interface/src/components/Footage/VideoBadges.tsx@723724b |

### Wire ops

| Wire string | Input | Output read | Call site |
|---|---|---|---|
| `query:media.footage.capabilities` | `{}` | `{transcribe, proxy, shots, analyze, export}: {available, reason}` | packages/interface/src/components/Footage/useFootage.ts:47-52@723724b (staleTime 30 s) |
| `query:media.footage.status` | `FootageStatusInput {path}` | `transcript, proxy, shots, analyzed_shots` | packages/interface/src/components/Footage/FootageSection.tsx:43-46@723724b |
| `query:media.sidecars` | `MediaSidecarsInput {path}` | `content_uuid, transcript.segments, proxy, shots.shots[] {id, index, in.seconds}, descriptions[] {shot_id, description}` | packages/interface/src/components/Footage/FootageSection.tsx:48-51@723724b |
| `query:ai.providers.list` | `{}` | `active[] {category, locality}` | packages/interface/src/components/Footage/FootageSection.tsx:52-55@723724b |
| `action:media.footage.run.input` | `FootageRunInput {path, job: 'transcribe'\|'proxy'\|'shots'\|'analyze'}` | `job_ids` | packages/interface/src/components/Footage/useFootage.ts:57, 66@723724b |
| `action:media.footage.export.input` | `FootageExportInput {paths, destination, name, formats: [], media: 'original'}` | `files, clips, warnings` | packages/interface/src/components/Footage/useFootage.ts:58, 93-101@723724b |
| `query:media.footage.summaries` | `FootageSummariesInput {paths}` in batches of 5000 | `summaries[] {path, transcript, shots, analyzed_shots, duration_seconds}` | packages/interface/src/components/Footage/useFootage.ts:169-221@723724b (grid and list views) |

Keyframe images: `/sidecar/<library>/<content_uuid>/keyframe/<shot_id>.jpg` (packages/interface/src/components/Footage/FootageSection.tsx:170@723724b).

### Replicate

- [ ] **R-INSP-21** Footage section only for local, non-virtual videos and folders.
- [ ] **R-INSP-22** Status rows text and order; shot strip 78×44 thumbs with timecode chips; max 4 described shots plus "N more described shots".
- [ ] **R-INSP-23** Transcript excerpt 220 chars, 3-line clamp, "Open transcript".
- [ ] **R-INSP-24** Analysis rows and the "Analyze skips ..." note.
- [ ] **R-INSP-25** Five buttons in a 2-column grid with disabled and running states and reason tooltips.
- [ ] **R-INSP-26** Toast texts for start, nothing to process, failure, export success and failure.
- [ ] **R-INSP-27** Shot click opens Quick Preview seeked to the shot.

### Known gaps

| Gap | Where | GPUI |
|---|---|---|
| **G-INSP-15** Export timeline is disabled on web because there is no folder picker. | packages/interface/src/components/Footage/useFootage.ts:86, 117@723724b | Replicate (GPUI has a native picker, so it will be enabled; note the difference). |
| **G-INSP-16** Only jobs started from this app instance show progress here. | packages/interface/src/components/Footage/FootageSection.tsx:57-69@723724b | Replicate. |

### States to compare in the React app

- Videos folder, select a video with no footage work: Footage section with buttons.
- Same after "Detect shots" finishes: shot strip.
- A video with a transcript: excerpt and "Open transcript".
- A folder (Videos) selected: buttons only.
