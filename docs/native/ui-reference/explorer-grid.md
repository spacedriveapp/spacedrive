# Grid view

Part of the [React UI reference](README.md). The grid view: geometry, item cards, selection and hover visuals, and the size and gap settings.

Replicate items are numbered `R-GRID-n` and known gaps `G-GRID-n`. Cite them in GPUI pull requests and tick the page in [PARITY.md](PARITY.md).

## Screenshots

Captured from the React web build against the demo library at 1280 by 800, 1x. See [README.md](README.md#screenshots) for how they were made.

| State | Dark | Light |
|---|---|---|
| Grid of `Photos/Screenshots` with thumbnails | ![grid-photos, dark](shots/grid-photos--dark.webp) | ![grid-photos, light](shots/grid-photos--light.webp) |
| Grid with one photo selected, inspector open | ![grid-select-one, dark](shots/grid-select-one--dark.webp) | ![grid-select-one, light](shots/grid-select-one--light.webp) |
| Grid with three photos selected (Ctrl-click), multiple selection inspector | ![grid-select-multi, dark](shots/grid-select-multi--dark.webp) | ![grid-select-multi, light](shots/grid-select-multi--light.webp) |
| View Settings, grid size dragged to its minimum | ![grid-size-min, dark](shots/grid-size-min--dark.webp) | ![grid-size-min, light](shots/grid-size-min--light.webp) |
| View Settings, grid size dragged to its maximum | ![grid-size-max, dark](shots/grid-size-max--dark.webp) | ![grid-size-max, light](shots/grid-size-max--light.webp) |

## 6. Grid view

### Looks

Layout (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/GridView.tsx@5bb883a`):

- Scroll container `h-full overflow-auto` (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/GridView.tsx:289-294@5bb883a`).
- Always virtualized by rows (`VIRTUALIZATION_THRESHOLD = 0`, `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/GridView.tsx:12@5bb883a`, `:63`). The non-virtual branch only runs for zero files and then draws an empty grid.
- Usable width `W = container.offsetWidth - 24` (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/GridView.tsx:184-191@5bb883a`).
- Column count: the largest `n >= 1` with `n * gridSize + (n - 1) * gapSize <= W` (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/GridView.tsx:205-226@5bb883a`). Example: W = 976, gridSize 120, gap 16 gives 7 columns.
- Each virtual row: `absolute left-0 w-full px-3` (12px side padding), `top = rowIndex * (gridSize + gapSize + 4)`, height `gridSize + gapSize` (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/GridView.tsx:229-237@5bb883a`, `:316-322`). Inside, a CSS grid `repeat(columns, minmax(0, 1fr))` with `gap: gapSize`, so cells stretch to fill the row (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/GridView.tsx:325-331@5bb883a`). Overscan 5 rows.
- The sizer has `paddingTop: 12px` and `paddingBottom: 12px`, but rows are absolutely positioned from y = 0, so this padding does not move them (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/GridView.tsx:296-306@5bb883a`). It fades in from opacity 0 over 100ms once the width is measured.

Card (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:183-316@5bb883a`), top to bottom:

- Outer `relative` div, carries drag and drop handlers and `data-file-id`, `data-index`, `data-selectable` (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:184-193@5bb883a`).
- `File` wrapper: `flex flex-col items-center gap-2 p-1 rounded-lg transition-all` (8px gap, 4px padding, 8px radius) (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:219-235@5bb883a`).
- Thumb box: `relative rounded-lg p-2` (8px padding); `bg-app-box` when selected and not being dragged, else transparent (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:237-242@5bb883a`). Thumbnail size `max(gridSize * 0.6, 60)` px (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:168@5bb883a`). Default 120 gives 72px.
- Video badges for video content at `absolute bottom-2.5 right-2.5` (10px from the thumb box corner) (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:244-255@5bb883a`).
- Name pill: `text-sm truncate px-2 py-0.5 rounded-md inline-block max-w-full`; selected `bg-accent text-white`, else `text-ink` on no background (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:266-273@5bb883a`).
- Size line, when Show File Size is on, the item is not a volume with capacity, and `size > 0`: `text-xs text-ink-dull mt-0.5`, `formatBytes(size)` (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:285-290@5bb883a`). Folders show a size when the daemon gives one.
- Volume bar instead of the size line for synthesized volumes with capacity (section 12).
- Tag dots when the file has tags: row `flex items-center gap-1 mt-1`, up to 3 `TagDot` (6px circles, color `tag.color` or `#3B82F6`), then `+N` in `text-[10px] text-ink-faint font-medium`; the row's tooltip lists all tag names joined by ", " (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:292-313@5bb883a`; `spacedriveapp/spacedrive-interface:packages/interface/src/components/Tags/TagDot.tsx:4-37@5bb883a`).

Computed card height at default settings (gridSize 120, gap 16, one-line name, size line): 4 + (72 + 16) + 8 + 22.3 + 18 + 4 = about 144px, against a row pitch of 140px.

States:

| State | Visual | Citation |
|---|---|---|
| Hover | none (no hover style on cards) | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:219-235@5bb883a` |
| Selected | thumb box `app-box` fill, name pill accent fill with white text | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:240@5bb883a`, `:269` |
| Focused (keyboard) | no visual; `focused` prop is ignored | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:44@5bb883a` |
| Dragging (source) | card `opacity-40`, selection visuals removed | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:221@5bb883a`, `:228` |
| Drop target (folder, drag over) | inner `ring-2 ring-inset` accent ring, `rounded-lg`, over the whole card, plus `bg-accent/10` on the card | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:195-202@5bb883a`, `:229` |
| Drop target with a copy validation error | ring `ring-red-500` (no CSS) and a top banner `absolute left-1 right-1 top-1 z-20 rounded px-1.5 py-0.5 text-[10px] font-medium truncate`, `bg-red-500` (no CSS) white text, finding message; warning uses `bg-amber-500` (no CSS) | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:136-162@5bb883a`, `:203-215` |
| Renaming | name pill replaced by the rename field (section 13) | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:258-265@5bb883a` |
| Plan preview | badge top right, row dimming, dashed outline (section 14) | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:216-218@5bb883a`, `:230-234` |
| Cut (clipboard) | no visual | none in code |
| Hidden file | never listed | section 3 |
| Loading | blank, no spinner | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/GridView.tsx:30@5bb883a`, no loading branch |
| Empty folder | blank | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/GridView.tsx:80-114@5bb883a` |
| Empty tag | centered "No tagged files" (`text-ink-dull text-lg font-medium mb-1`) over "Files tagged with this tag will appear here" (`text-ink-dull text-sm`) | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/GridView.tsx:66-78@5bb883a` |

### Behavior

1. Click: `selectFile(file, allFiles, multi = metaKey || ctrlKey, range = shiftKey)` (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:63-67@5bb883a`). Selection semantics are the behavior pages ([keyboard.md](keyboard.md) and the pages it links).
2. Double-click: virtual items and directories navigate to their `sd_path`; local files (`File` with a `Physical` path) open with the default app; anything else does nothing (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:69-86@5bb883a`).
3. Right-click: selects the item first if it was not selected, then shows the file context menu (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:88-97@5bb883a`; menu is the behavior pages ([keyboard.md](keyboard.md) and the pages it links).
4. Click on empty space (the container itself): clears selection. Right-click on empty space: empty-space context menu (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/GridView.tsx:48-60@5bb883a`).
5. Arrow keys (window listener, while grid is mounted): Left/Right move by 1, Up/Down move by `columns`, clamped to the list; from no focus, start at index 0. The new item becomes the only selection and scrolls into view with `block: "nearest", behavior: "smooth"` (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/GridView.tsx:242-286@5bb883a`). No Shift+Arrow range in grid.
6. Drag select (marquee) and file drag are the behavior pages ([keyboard.md](keyboard.md) and the pages it links) (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/DragSelect.tsx@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useDraggableFile.ts@5bb883a`). The marquee uses react-selecto's default look: 1px `#44aaff` border, `rgba(68,170,255,0.5)` fill (`selecto@1.26.3:src/consts.ts:8-9`), with no app override.
7. While a drag hovers a folder card, the card asks `validate:files.copy` for the dragged paths into that folder (cached 5s) and shows the first error, else first warning (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:136-162@5bb883a`).
8. Footage summaries load once per listing when any video detail toggle is on (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/GridView.tsx:31-36@5bb883a`).
9. Card re-renders only when the file object, selection, focus, index, or footage changes (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:319-329@5bb883a`).

### Source

| Part | Citation |
|---|---|
| Column math | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/GridView.tsx:204-226@5bb883a` |
| Row virtualizer and pitch | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/GridView.tsx:228-237@5bb883a` |
| Row and inner grid | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/GridView.tsx:307-353@5bb883a` |
| Keyboard | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/GridView.tsx:241-286@5bb883a` |
| Tag empty state | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/GridView.tsx:66-78@5bb883a` |
| Card layout | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:183-316@5bb883a` |
| Thumb size | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:168@5bb883a` |
| Drop target and validation | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:110-162@5bb883a`, `:194-215` |
| Click handlers | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:63-97@5bb883a` |
| Tag dot | `spacedriveapp/spacedrive-interface:packages/interface/src/components/Tags/TagDot.tsx:4-37@5bb883a` |

### Wire ops

| Wire string | Input | Output fields read | Call site |
|---|---|---|---|
| (listing) | see section 3 | `files` | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/GridView.tsx:30@5bb883a` |
| `query:media.footage.summaries` | `{paths: SdPath[]}` of local videos, batches of 5000, staleTime 30s | `summaries[].{path, transcript, shots, duration_seconds}` | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/GridView.tsx:31-36@5bb883a`; `spacedriveapp/spacedrive-interface:packages/interface/src/components/Footage/useFootage.ts:170-221@5bb883a` |
| `validate:files.copy` | `FileCopyInput {sources:{paths}, destination: folder sd_path, overwrite:false, verify_checksum:false, preserve_timestamps:true, move_files:false, copy_method:"Auto", on_conflict:"Skip"}` | `findings[].{severity, message}` | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:143-158@5bb883a` via `useLibraryValidate` (`spacedriveapp/spacedrive-interface:packages/ts-client/src/hooks/usePreflight.ts:27@5bb883a`) |

### Replicate

- [ ] **R-GRID-1** Columns = largest n with n*gridSize + (n-1)*gap <= width - 24; cells stretch equally. (6)
- [ ] **R-GRID-2** Row pitch gridSize + gap + 4; 12px side padding; rows start at y = 0 of the scroll content. (6)
- [ ] **R-GRID-3** Thumb size max(gridSize*0.6, 60) inside an 8px-padded, 8px-radius box. (6)
- [ ] **R-GRID-4** Selected: thumb box `app-box`, name pill accent with white text. No hover style. (6)
- [ ] **R-GRID-5** Name pill 12.8px, one line, end ellipsis, 8px side padding, 6px radius. (6)
- [ ] **R-GRID-6** Size line 12px `ink-dull`, hidden when size is 0 or Show File Size is off. (6)
- [ ] **R-GRID-7** Up to 3 tag dots (6px), `+N` overflow, tooltip with all names. (6)
- [ ] **R-GRID-8** Video badges bottom right of the thumb box. (6, 12)
- [ ] **R-GRID-9** Folder drop target: inset 2px accent ring and 10% accent fill; validation message banner on error or warning. (6)
- [ ] **R-GRID-10** Dragged items at 40% opacity. (6)
- [ ] **R-GRID-11** Arrow keys move by 1 or by column count, select the target, smooth-scroll it into view. (6)
- [ ] **R-GRID-12** Double-click: folder or virtual item navigates, local file opens with default app. (6)
- [ ] **R-GRID-13** Tag mode empty state text. (6)

### Known gaps

- **G-GRID-1** Card content can be taller than the row pitch: about 144px at default against 140px; at gridSize 80 the thumb clamps to 60px and content is about 132px against a 100px pitch, so labels and tag dots overlap the next row. Computed from the classes, not yet seen. Treat as a bug; GPUI should size rows to the content and flag the difference. Screenshot needed at gridSize 80 to confirm.
- **G-GRID-2** Error and warning colors for drop validation have no CSS (`ring-red-500`, `bg-red-500`, `bg-amber-500`), so an error target shows no ring and a banner with white text on no fill. Bug.
- **G-GRID-3** No keyboard focus indicator, no hover state, no window-unfocused selection style. Finder dims selection when the window loses focus. Missing feature; list only.
- **G-GRID-4** No loading or empty-folder state.
- **G-GRID-5** `focused` prop is passed and ignored.
- **G-GRID-6** The 12px top and bottom padding on the sizer have no effect.
- **G-GRID-7** The drag preview card (the behavior pages ([keyboard.md](keyboard.md) and the pages it links)) labels the item with `file.name` only, so a dragged `photo.jpg` reads `photo` (`spacedriveapp/spacedrive-interface:packages/interface/src/components/DndProvider.tsx:455-471@5bb883a`, name passed at `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useDraggableFile.ts:29@5bb883a`). Bug.

### States to compare in the React app

- Photos grid, default size, one item selected: click a photo.
- Photos grid, multiple selected: Cmd/Ctrl-click three photos.
- Documents grid at gridSize 80 (View Settings, Grid Size to 80) to check the overlap.
- Documents grid at gridSize 400 and gap 32.
- Folder card as drop target: drag a file from Downloads over the "Documents" folder card in the home folder.
- A tagged file showing tag dots: tag a file in Documents with two tags, view the grid.
- Tag view with no files: create a tag, open it from the sidebar.
