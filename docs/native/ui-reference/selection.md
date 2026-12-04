# Selection and marquee

Part of the [React UI reference](README.md). The selection model (click, Shift, Cmd or Ctrl, select all, arrow keys per view, typeahead) and drag-to-select.

Replicate items are numbered `R-SEL-n` and known gaps `G-SEL-n`. Cite them in GPUI pull requests and tick the page in [PARITY.md](PARITY.md).

## Screenshots

Captured from the React web build against the demo library at 1280 by 800, 1x. See [README.md](README.md#screenshots) for how they were made.

| State | Dark | Light |
|---|---|---|
| Grid with three photos selected (Ctrl-click), multiple selection inspector | ![grid-select-multi, dark](shots/grid-select-multi--dark.webp) | ![grid-select-multi, light](shots/grid-select-multi--light.webp) |
| List view, Shift-click range in `Code/sqlite/test` | ![list-select-range, dark](shots/list-select-range--dark.webp) | ![list-select-range, light](shots/list-select-range--light.webp) |
| Drag-to-select in progress in `Videos/Clips` | ![marquee, dark](shots/marquee--dark.webp) | ![marquee, light](shots/marquee--light.webp) |

## 2. Selection model and keyboard navigation

### Looks

Selection visuals per view (details belong to the explorer pages ([explorer.md](explorer.md))):

- Grid card: thumbnail box gets `bg-app-box`, name pill gets `bg-accent text-white`, otherwise `text-ink` (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:237-274@5bb883a`). While the card itself is being dragged, it renders unselected at `opacity-40` (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:221,228,240,269@5bb883a`).
- List row: background layer `border border-accent bg-accent/10`, rounded `rounded-md`; adjacent selected rows merge (top/bottom radius and border removed) with a 1px `bg-accent/20` separator inset 12px (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/TableRow.tsx:128-155@5bb883a`). Unselected even rows get `bg-app-darkBox/50`.
- Column item: `bg-accent text-white`; the folder that is open in the next column also renders selected (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ColumnView/ColumnItem.tsx:54-61@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ColumnView/Column.tsx:194-206@5bb883a`). Active column background `bg-app-box/30` (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ColumnView/Column.tsx:174-177@5bb883a`).
- Media tile: `ring-2 ring-accent ring-inset`, overlay `bg-accent/10`, and a 20px round accent check badge top-left (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/MediaViewItem.tsx:65-69,82-118@5bb883a`).
- Keyboard focus: the "focused" index exists in state, but grid cards and list rows ignore it (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:44@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/TableRow.tsx:50@5bb883a`). Only media tiles draw a focus ring (`ring-2 ring-accent/50` when focused and not selected, `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/MediaViewItem.tsx:68@5bb883a`). Column items always receive `focused={false}` (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ColumnView/Column.tsx:84@5bb883a`). So there is no visible focus distinct from selection in grid, list or column view.

### Behavior

#### State

- Selection state lives in `SelectionProvider`, one instance for the whole shell (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/SelectionContext.tsx:54-388@5bb883a`, mounted at `spacedriveapp/spacedrive-interface:packages/interface/src/ShellLayout.tsx:257@5bb883a`). It holds `selectedFiles: File[]`, `focusedIndex` (default -1), an internal range anchor `lastSelectedIndex` (default -1), and `renamingFileId`.
- Every change writes the selected ids to the active tab in the tab manager (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/SelectionContext.tsx:82-100@5bb883a`). `isSelected(id)` reads those stored ids, so a tab shows its selection highlight before its `File` objects reload (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/SelectionContext.tsx:294-303@5bb883a`). When a view's file list loads, it calls `restoreSelectionFromFiles`, which rebuilds `selectedFiles` from the stored ids that still exist (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/SelectionContext.tsx:306-339@5bb883a`; called from `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/GridView.tsx:44-46@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/ListView.tsx:70-72@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ColumnView/ColumnView.tsx:221-227@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:132-134@5bb883a`).
- Switching tabs clears `selectedFiles`, `focusedIndex` and the anchor, then the restore above refills them (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/SelectionContext.tsx:74-78@5bb883a`).
- In Tauri, the active tab's selected ids are pushed to the platform for other windows (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/SelectionContext.tsx:104-117@5bb883a`) and the native menu's Duplicate, Rename and Move to Trash items are enabled by selection count (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/SelectionContext.tsx:121-134@5bb883a`, Section 15).

#### Mouse

Click handlers in grid (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:63-67@5bb883a`), list (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/TableRow.tsx:68-75@5bb883a`), column (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ColumnView/ColumnItem.tsx:25-32@5bb883a`) and media (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/MediaViewItem.tsx:44-48@5bb883a`) all compute `multi = metaKey || ctrlKey` and `range = shiftKey` and call `selectFile(file, files, multi, range)` (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/SelectionContext.tsx:150-205@5bb883a`). Both Cmd and Ctrl toggle on every platform.

1. Plain click: selection becomes exactly that file; focus and anchor move to it (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/SelectionContext.tsx:198-202@5bb883a`).
2. Cmd/Ctrl-click: toggle that file in or out of the selection; focus and anchor move to it (`:187-197`).
3. Shift-click (checked before Cmd/Ctrl, so Shift+Cmd acts as Shift): if there is an anchor, take the index range from anchor to the clicked file in the current list. If the current selection has more than one file, add the range to it (union, nothing removed). If it has zero or one file, replace the selection with the range. Then the anchor moves to the clicked file (`:154-186`). If there is no anchor (-1), shift-click changes nothing except focus and the anchor is set to the clicked index, so the next shift-click ranges from there.
4. Right-click on an unselected item first selects it alone (plain click semantics), then opens the menu. Right-click on a selected item keeps the selection (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:88-97@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/TableRow.tsx:96-108@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ColumnView/Column.tsx:58-68@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/MediaViewItem.tsx:50-59@5bb883a`).
5. Click on empty space: grid calls `clearSelection` only when the click target is the scroll container itself (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/GridView.tsx:48-52@5bb883a`). In the always-virtualized grid, a full-size inner `div` (`minHeight: 100%`) covers the container, so a click on blank space hits that inner element and the selection stays **(static)** (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/GridView.tsx:12,63,289-306@5bb883a`). List view has no click-to-clear handler at all (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/ListView.tsx:170@5bb883a`). Column and media views have none either.
6. Size view differs: Shift acts as toggle, not range, and a plain click zooms to the bubble after a 200 ms delay that a double-click cancels (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:193-245@5bb883a`).

Hit areas: in grid the whole card wrapper (thumbnail plus name block) is the click target; in list the whole 36px row (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/TableRow.tsx:116-127@5bb883a`, `ROW_HEIGHT = 36` at `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/useTable.tsx:22@5bb883a`).

#### Keyboard: select all, clear

- ⌘A / Ctrl+A: `selectAll(files)` where `files` is the explorer hook's own `files.directory_listing` result for the current path (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:58-73,275-279@5bb883a`). The anchor moves to the last index; focus does not change (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/SelectionContext.tsx:142-148@5bb883a`). In views without a current path (search, tag, recents, collections, virtual device views) that list is empty, so ⌘A selects nothing and still suppresses the browser's select-all.
- Esc: clears selection, focus and anchor when something is selected (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:282-284@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/SelectionContext.tsx:136-140@5bb883a`). While tag mode is on, Esc both exits tag mode (keybind) and clears selection (raw handler), because both listeners run (Section 13).
- Both are skipped while renaming or while a text field has focus (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:236@5bb883a`).

#### Keyboard: arrows per view

Common rule: plain arrows replace the selection with the single new item and move focus; they do not toggle. None of the view handlers below checks for an open dialog, a focused text field or an active inline rename, except the explorer hook.

Grid (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/GridView.tsx:242-286@5bb883a`):

```ts
let newIndex = focusedIndex < 0 ? 0 : focusedIndex;
if (e.key === "ArrowUp")    newIndex = Math.max(0, newIndex - columns);
else if (e.key === "ArrowDown")  newIndex = Math.min(files.length - 1, newIndex + columns);
else if (e.key === "ArrowLeft")  newIndex = Math.max(0, newIndex - 1);
else if (e.key === "ArrowRight") newIndex = Math.min(files.length - 1, newIndex + 1);
```

- Left/Right walk the flat list, so they wrap across rows (Right at the end of a row goes to the first item of the next row).
- Down on the last partial row clamps to the last item; Up on the first row clamps to index 0.
- With nothing focused, the first press starts from index 0, so Right selects the second item, Down selects the item below the first, Left/Up select the first.
- `columns` is computed to mimic CSS `repeat(auto-fill, minmax(gridSize, 1fr))` from the container width minus 24px (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/GridView.tsx:184-189,205-226@5bb883a`).
- Modifiers are ignored: Shift+arrow and Cmd+arrow behave as plain arrows. The handler calls `preventDefault` on every arrow, including those typed in the search field or the rename field (Known gaps).
- The new item scrolls into view with `scrollIntoView({block: 'nearest', behavior: 'smooth'})`.

List (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/ListView.tsx:109-146@5bb883a`):

- Up/Down only. Start index is `focusedIndex` or 0 when none, so the first Down selects row 2.
- Shift+Up/Down: `selectFile(next, files, false, true)`, a range from the anchor, which then moves to the new row (so with a single selected row, repeated Shift+Down grows a contiguous range; Shift+Up after Shift+Down does not shrink it, it adds rows on the other side because range-with-multi-selection is a union).
- Plain Up/Down: `moveFocus`, which selects the one new row (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/SelectionContext.tsx:207-238@5bb883a`).
- The virtualizer scrolls the row into view with `align: 'auto'`.
- A second handler also handles Up/Down in list view: the explorer hook's raw handler sets focus and single selection from its own listing (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:259-270@5bb883a`). It ignores Shift, and it reads a listing fetched without `folders_first`, while the visible list uses `folders_first` (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:58-71@5bb883a` vs `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:294-304@5bb883a`). Both run on the same key press. Likely results **(static)**: Shift+Up/Down ends with a single selected row instead of an extended range; with "folders first" on, the selected row may not be the visually adjacent one. Needs runtime confirmation.

Column (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ColumnView/ColumnView.tsx:258-391@5bb883a`):

- The active column is the one holding the first selected file (or the last column when nothing is selected) (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ColumnView/ColumnView.tsx:157-182@5bb883a`).
- Up/Down: move within the active column; with nothing selected in it, the first press selects index 0. Selecting a folder opens it as the next column; selecting a file truncates columns to the right (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ColumnView/ColumnView.tsx:117-145,267-309@5bb883a`).
- Left: truncate the stack to the active column's parent column and clear the selection. The parent folder in the previous column is not re-selected, so the next Up/Down starts at the top of that column (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ColumnView/ColumnView.tsx:310-320@5bb883a`). In a virtual listing (devices/volumes), Left from the first real column returns to the virtual column with an empty stack.
- Right: only when the first selected item is a folder whose column is open: select the first item of the next column (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ColumnView/ColumnView.tsx:321-368@5bb883a`).
- Shift and Cmd are ignored.
- Typeahead acts on the active column (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ColumnView/ColumnView.tsx:230-235@5bb883a`).

Media (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:137-196@5bb883a`):

- Columns = `max(4, floor(containerWidth / (gridSize + gapSize)))`, 8 before the width is known (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:150-155@5bb883a`).
- Same math as grid, but starting from `focusedIndex` as is: with no focus (-1), Right selects index 0 and Down selects index `cols - 1`.
- Media lists are oldest first with the newest at the bottom (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:89-98@5bb883a`), so Up moves toward older items.

Not implemented in any view: Home, End, PageUp, PageDown, Cmd+Up/Down, Option+arrows, Shift+arrows in grid/media/column.

#### Typeahead

`useTypeaheadSearch` (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useTypeaheadSearch.ts:14-79@5bb883a`):

1. Accept keys whose `event.key` is one character, with no Cmd, Ctrl or Alt (Shift allowed), when the event target is not an input/textarea/contenteditable and the list is not empty (`:27-34`).
2. Append the lower-cased character to a buffer; find the first file whose `name` (without extension) lower-cased starts with the buffer (`:41-47`).
3. On a match: focus and select that file alone, and scroll its `[data-file-id]` element into view smoothly (`:50-58`, `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:78-81@5bb883a`).
4. Reset the buffer 500 ms after the last key (`:61-63`).

The explorer hook enables it for every view except column view, against its own `files.directory_listing` (no `folders_first`, so order can differ from the screen) (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:76-83@5bb883a`). Column view runs its own instance on the active column. Space is a one-character key, so Space is also appended to the buffer while it opens Quick Preview. T and digits feed typeahead at the same time as they enter tag mode or toggle tags.

### Source

| Part | Location |
|---|---|
| Selection provider, state, `selectFile`, `moveFocus`, restore | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/SelectionContext.tsx:54-395@5bb883a` |
| Grid click/dblclick/context | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:63-97@5bb883a` |
| Grid arrows, columns | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/GridView.tsx:205-286@5bb883a` |
| Grid empty-space click and menu | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/GridView.tsx:48-60@5bb883a` |
| List arrows | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/ListView.tsx:102-146@5bb883a` |
| List row click | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/TableRow.tsx:68-108@5bb883a` |
| Column view navigation | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ColumnView/ColumnView.tsx:117-391@5bb883a` |
| Column item click | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ColumnView/ColumnItem.tsx:25-38@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ColumnView/Column.tsx:45-68@5bb883a` |
| Media arrows and click | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:137-196@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/MediaViewItem.tsx:44-59@5bb883a` |
| Size view click rules | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:193-275@5bb883a` |
| Explorer raw handler (list arrows, ⌘A, Esc, typeahead) | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:233-311@5bb883a` |
| Typeahead | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useTypeaheadSearch.ts:14-79@5bb883a` |

### Wire ops

| Wire method | Input | UI reads | Hook and call site |
|---|---|---|---|
| `query:files.directory_listing` | `DirectoryListingInput { path, limit: null, include_hidden: false, sort_by, folders_first?, overlay? }` (`spacedriveapp/spacedrive-interface:packages/ts-client/src/generated/types.ts:2068@5bb883a`) | `files[]` (id, name, extension, kind, sd_path) | Keyboard listing without `folders_first`: `useNormalizedQuery` at `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:58-71@5bb883a`. Column view active/next column: `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ColumnView/ColumnView.tsx:188-203,239-253@5bb883a`. Each column: `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ColumnView/Column.tsx:134-148@5bb883a`. The views' own listing: `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:293-310@5bb883a` |
| `query:files.media_listing` | `{ path, include_descendants: true, media_types: null, limit: 10000, sort_by }` | `files[]` | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:71-87@5bb883a` |

`useNormalizedQuery` also subscribes to resource events for `file` with a `pathScope` so listings update live ([data.md](data.md) covers the event wiring).

### Replicate

- **R-SEL-1** [S2] Selection is per tab: stored as ids on the tab, restored when the tab's listing loads, and cleared on tab switch before restore.
- **R-SEL-2** [S2] Plain click selects one; Cmd-click and Ctrl-click both toggle (all platforms); Shift-click ranges from the anchor.
- **R-SEL-3** [S2] Shift-click with more than one item already selected adds the range to the selection; with zero or one selected it replaces the selection with the range.
- **R-SEL-4** [S2] After a Shift-click the anchor moves to the clicked item (React behavior; see Section 16 for the Finder difference).
- **R-SEL-5** [S2] Right-click on an unselected item selects it alone before the menu opens; on a selected item it keeps the multi-selection.
- **R-SEL-6** [S2] Grid arrows: Left/Right linear with row wrap, Up/Down by column count, clamped at both ends; scroll into view (nearest, smooth).
- **R-SEL-7** [S2] List: Up/Down move one row; Shift+Up/Down extend from the anchor.
- **R-SEL-8** [S2] Column view: Up/Down within the active column, selecting a folder opens it to the right; Left closes back to the parent column and clears selection; Right enters the first item of the open folder's column.
- **R-SEL-9** [S2] Media view: grid-like arrows with columns = max(4, floor(width / (gridSize + gap))).
- **R-SEL-10** [S2] ⌘A/Ctrl+A selects all items of the folder; Esc clears selection.
- **R-SEL-11** [S2] Typeahead: prefix match on the name without extension, case-insensitive, buffer resets after 500 ms, selects and scrolls to the first match; off in text fields.
- **R-SEL-12** [S2] No Home/End/PageUp/PageDown handling (React has none; adding them is a product decision).

### Known gaps

- **G-SEL-1** Grid, list, media and column arrow handlers ignore focused text fields, inline rename and open dialogs; they also call `preventDefault`. In grid view, ← and → inside the search field or the rename field move the file selection and block caret movement; moving the selection also cancels the rename (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/SelectionContext.tsx:287-291@5bb883a`) **(static)**. Do not replicate.
- **G-SEL-2** List view has two Up/Down handlers on the same key; Shift+Up/Down likely collapses to one row, and with "folders first" the explorer handler reads a differently ordered list **(static)**. Do not replicate; GPUI should have one handler per view reading the displayed order.
- **G-SEL-3** Typeahead and ⌘A read a listing fetched without `folders_first` and only for a current path, so they select by a different order than the screen and do nothing in search/tag/recents views. Do not replicate.
- **G-SEL-4** First arrow press with nothing focused skips the first item in grid (Right/Down) and list (Down). Do not replicate; Finder selects the first item.
- **G-SEL-5** No visible keyboard focus in grid, list or column view. Gap for later.
- **G-SEL-6** Blank-space click does not clear the selection in grid (target check) or list (no handler) **(static)**. Keep the intended rule (click on blank space clears), treat the React miss as a bug.
- **G-SEL-7** Range-with-multi-selection is a union and the anchor moves on each shift-click, so a range cannot be shrunk with Shift. Product decision whether to keep; default is to follow Section 16.

### States to compare in the React app

- Grid with three non-adjacent items Cmd/Ctrl-clicked in `Demo Home/Photos`. Path: sidebar "Demo Home", double-click Photos, grid view.
- List view with a contiguous Shift-click range of 5 rows in `Code/sqlite/test`, showing merged row borders. Then press Shift+↓ twice and capture, to confirm whether the range grows or collapses.
- List view in `Code/sqlite` (folders and files mixed) with View Settings (top bar sliders button) "Folders First" on (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/ViewSettings.tsx:175-190@5bb883a`), press ↓ from the first row, to confirm which row is selected.
- Grid view: type `te` quickly in `Code/sqlite` to confirm typeahead jumps to `test`.
- Column view: select `Documents` then press → and ← to show column open/close and the cleared selection.
- Grid view, click blank space below the last row with two items selected, to confirm the selection stays.
- Grid view, open the search field (⌘F/Ctrl+F), type `ab`, press ←, to confirm the selection moves and the caret does not.

## 3. Marquee (drag-to-select)

### Looks

The marquee is the `react-selecto` default box, with no override anywhere in the repo's CSS: `position: fixed`, `border: 1px solid #4af`, `background: rgba(68, 170, 255, 0.5)`, `z-index: 100`, `pointer-events: none` (`selecto@1.26.3:dist/selecto.esm.js:282`). It does not use the accent token and looks the same in light and dark themes. Items swept by the box show their normal selected style (Section 2) live while dragging.

### Behavior

Present in grid (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/DragSelect.tsx@5bb883a`) and list (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/DragSelect.tsx@5bb883a`), which are identical apart from formatting. `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ColumnView/DragSelect.tsx@5bb883a` exists but no view imports it, and media, column and size views have no marquee. `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/DragSelect/context.tsx@5bb883a` and `useDragSelection.ts` are also unused.

Selecto configuration (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/DragSelect.tsx:56-100@5bb883a`):

| Option | Value | Meaning |
|---|---|---|
| `selectableTargets` | `[data-selectable]` | Grid card wrappers and list rows set `data-selectable="true"` (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:190@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/TableRow.tsx:120@5bb883a`) |
| `dragContainer` | the view's scroll container | Marquee starts anywhere inside it |
| `selectByClick` | false | A click without movement never selects through Selecto |
| `selectFromInside` | false | |
| `hitRate` | 0 | Any overlap with the box selects the item |
| `toggleContinueSelect` | `[["shift"], [ctrl on Windows, meta elsewhere]]` | Holding Shift or Cmd (Ctrl on Windows) adds to the existing selection |
| `scrollOptions` | container = scroll container, `throttleTime` 30 ms on Chrome, else 10000, `threshold` 0 | Auto-scroll while dragging at the edge; each scroll step is 10 px per direction unit (`:156-164`) |

Rules:

1. Start condition (`:71-95`): if the press lands on a selectable item that is already selected and no Shift/Cmd/Ctrl is held, the marquee does not start, so the drag becomes a file drag (Section 4). Otherwise the marquee may start, including on an unselected item.
2. Mouse down alone does nothing (`:111-122`).
3. On each mouse move: compute the items intersecting the box. Without a modifier, the selection becomes exactly those items. With Shift or Cmd (Ctrl on Windows), they are added to the selection that existed when this render happened (`:125-151`). Because the "existing" set is re-read from the latest render, items swept during this drag stay selected even after the box shrinks away from them **(static)**.
4. Mouse up ends the session (`:153-155`). Focus and the range anchor are not updated by a marquee.
5. While the container scrolls during a drag, Selecto rechecks scroll and targets (`:41-52`).

Interaction with file drags: `useDraggableFile` stops propagation of `pointerdown` so dnd-kit wins on items (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useDraggableFile.ts:48-53@5bb883a`), but Selecto listens to `mousedown` (gesto `addEvent(el, "mousedown", ...)`, `gesto@1.19.4:dist/gesto.esm.js:470-473`). On an unselected item both a marquee and, after 8 px, a dnd-kit drag can start **(static)**. Needs runtime confirmation.

### Source

| Part | Location |
|---|---|
| Grid marquee | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/DragSelect.tsx:1-169@5bb883a`, used at `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/GridView.tsx:88,295@5bb883a` |
| List marquee | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/DragSelect.tsx:1-149@5bb883a`, used at `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/ListView.tsx:171@5bb883a` |
| Unused column marquee | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ColumnView/DragSelect.tsx@5bb883a` |
| Unused helpers | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/DragSelect/context.tsx@5bb883a`, `useDragSelection.ts`, `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/DragSelect/utils.ts:1-35@5bb883a` |
| Default marquee style | `selecto@1.26.3:dist/selecto.esm.js:282` |

### Wire ops

None.

### Replicate

- **R-SEL-13** [S3] Marquee in grid and list views, started by dragging on blank space or on an unselected item.
- **R-SEL-14** [S3] Pressing on an already selected item without modifiers starts a file drag, not a marquee.
- **R-SEL-15** [S3] Any overlap selects (hit rate 0); live update while dragging.
- **R-SEL-16** [S3] Without modifiers the marquee replaces the selection; with Shift or Cmd (Ctrl on Windows) it adds to the selection that existed before.
- **R-SEL-17** [S3] Auto-scroll the container while the pointer is at its edge.
- **R-SEL-18** [S3] Marquee box style: follow the design decision from [visual-system.md](visual-system.md); React draws `#4af` 1px border on `rgba(68,170,255,0.5)`.

### Known gaps

- **G-SEL-8** The box uses library default colors, not tokens, and is the same in light and dark. Gap; GPUI copies the values, and moving to the accent token is a later fix.
- **G-SEL-9** In the grid capture (`marquee` screenshot) the drawn box sits about 48px below the pointer's path, the height of the top bar, while the selection follows the pointer path, so selected cards and the drawn box disagree. Observed in headless Chromium at 1280 by 800; the cause was not traced in code. Check it in the React app before matching it.
- **G-SEL-10** Additive marquee never deselects items the box leaves **(static)**. Finder toggles. Gap.
- **G-SEL-11** On Linux, additive marquee needs Shift or Meta (Super), not Ctrl, because the check is `isWindows ? ctrl : meta` (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ColumnView/DragSelect.tsx:21,64-67,106-108@5bb883a`). Gap.
- **G-SEL-12** No marquee in column, media or size views. Gap (Finder has it in column view).

### States to compare in the React app

- Grid in `Demo Home/Photos`, mid-drag marquee over 4 items (needs a held mouse; use a browser automation drag with a pause).
- List in `Code/sqlite/test`, mid-drag marquee over 6 rows near the bottom edge to show auto-scroll.
