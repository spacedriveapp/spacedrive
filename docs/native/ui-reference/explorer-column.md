# Column view

Part of the [React UI reference](README.md). The column (Miller) view: columns, rows, and how selection opens the next column.

Replicate items are numbered `R-COL-n` and known gaps `G-COL-n`. Cite them in GPUI pull requests and tick the page in [PARITY.md](PARITY.md).

## Screenshots

Captured from the React web build against the demo library at 1280 by 800, 1x. See [README.md](README.md#screenshots) for how they were made.

| State | Dark | Light |
|---|---|---|
| Column view: `Code`, `sqlite`, `test` | ![column-code, dark](shots/column-code--dark.webp) | ![column-code, light](shots/column-code--light.webp) |

## 9. Column view

### Looks

- Container `flex h-full overflow-x-auto bg-app`; columns sit side by side (`packages/interface/src/routes/explorer/views/ColumnView/ColumnView.tsx:506-538@723724b`).
- Column: `shrink-0 border-r border-app-line overflow-auto`, width `viewSettings.columnWidth` (default 256px). The active column has `bg-app-box/30` (`packages/interface/src/routes/explorer/views/ColumnView/Column.tsx:171-179@723724b`).
- Loading column: same width and border, centered "Loading..." `text-sm text-ink-dull` (`packages/interface/src/routes/explorer/views/ColumnView/Column.tsx:160-169@723724b`).
- Rows are virtualized with a 32px estimate, overscan 10 (`packages/interface/src/routes/explorer/views/ColumnView/Column.tsx:152-157@723724b`).
- Row (`packages/interface/src/routes/explorer/views/ColumnView/ColumnItem.tsx:44-84@723724b`): `flex items-center gap-2 px-3 py-1.5 mx-2 rounded-md` (12px side padding, 6px vertical, 8px outer margin, 6px radius), so 32px tall. Contents: 20px `Thumb` with every inner radius forced to 3px, name `text-sm truncate flex-1`, and for directories a 12px right chevron (stroke 2, `text-ink-dull`).
- Selected, or the folder whose children show in the next column: `bg-accent text-white`. Otherwise `text-ink`. Being dragged: `opacity-40`, no selected fill.
- Focus ring `ring-2 ring-accent/50` exists in code but `focused` is always passed as false (`packages/interface/src/routes/explorer/views/ColumnView/Column.tsx:84@723724b`).
- No folder (no path, not virtual): centered "No folder selected" in `text-ink-dull` (`packages/interface/src/routes/explorer/views/ColumnView/ColumnView.tsx:431-437@723724b`).

### Behavior

1. The column stack is per tab. It initializes to `[currentPath]` when empty, and resets to `[currentPath]` when the user navigates to a different root (not on tab switch) (`packages/interface/src/routes/explorer/views/ColumnView/ColumnView.tsx:68-114@723724b`).
2. Click without modifiers: select the item; if it is a directory, truncate columns after this one and append the directory as a new column; if it is a file, truncate after this one. With Cmd/Ctrl or Shift only the selection changes (`packages/interface/src/routes/explorer/views/ColumnView/ColumnView.tsx:116-145@723724b`).
3. Double-click a directory: navigate to it (replaces the root, so the stack resets to that folder). Double-click a file: nothing (`packages/interface/src/routes/explorer/views/ColumnView/Column.tsx:52-56@723724b`).
4. Right-click: select if needed, then the file context menu (`packages/interface/src/routes/explorer/views/ColumnView/Column.tsx:58-68@723724b`).
5. Active column: the column containing the first selected file's parent; with no selection, the last column (`packages/interface/src/routes/explorer/views/ColumnView/ColumnView.tsx:154-182@723724b`). Its listing drives keyboard navigation, Quick Preview's file list, and typeahead (`packages/interface/src/routes/explorer/views/ColumnView/ColumnView.tsx:187-235@723724b`).
6. Keys (window listener): Up/Down move within the active column (start at 0 with no selection) and scroll smoothly into view; Left drops the columns after the active one and clears selection; Right, when the selection is a directory with a column open, selects the first item of the next column. Any other key goes to typeahead (`packages/interface/src/routes/explorer/views/ColumnView/ColumnView.tsx:257-391@723724b`; typeahead is the behavior pages ([keyboard.md](keyboard.md) and the pages it links).
7. Virtual views (`?view=device`): a first column lists the virtual items; selecting a directory starts the stack at it, selecting a file clears the stack; Left from the first real column returns to the virtual column (`packages/interface/src/routes/explorer/views/ColumnView/ColumnView.tsx:439-504@723724b`, `:310-320`).
8. Search mode shows one column of results (`packages/interface/src/routes/explorer/views/ColumnView/ColumnView.tsx:409-429@723724b`).
9. The path bar shows the deepest column's path (`packages/interface/src/routes/explorer/ExplorerView.tsx:107-113@723724b`).

### Source

| Part | Citation |
|---|---|
| Stack init and reset | `packages/interface/src/routes/explorer/views/ColumnView/ColumnView.tsx:68-114@723724b` |
| Selection to stack | `packages/interface/src/routes/explorer/views/ColumnView/ColumnView.tsx:116-145@723724b` |
| Active column | `packages/interface/src/routes/explorer/views/ColumnView/ColumnView.tsx:154-235@723724b` |
| Keyboard | `packages/interface/src/routes/explorer/views/ColumnView/ColumnView.tsx:257-391@723724b` |
| Column component | `packages/interface/src/routes/explorer/views/ColumnView/Column.tsx:120-216@723724b` |
| Row | `packages/interface/src/routes/explorer/views/ColumnView/ColumnItem.tsx:16-94@723724b` |

### Wire ops

| Wire string | Input | Output fields read | Call site |
|---|---|---|---|
| `query:files.directory_listing` per column | `{path, limit:null, include_hidden:false, sort_by, folders_first, overlay}` | `files` | `packages/interface/src/routes/explorer/views/ColumnView/Column.tsx:134-148@723724b` |
| `query:files.directory_listing` active column (shared cache key) | same | `files` | `packages/interface/src/routes/explorer/views/ColumnView/ColumnView.tsx:188-203@723724b` |
| `query:files.directory_listing` next column | same without `overlay` | `files` | `packages/interface/src/routes/explorer/views/ColumnView/ColumnView.tsx:239-253@723724b` |

### Replicate

- [ ] **R-COL-1** Columns 256px default, 1px right border, active column at 30% `app-box`. (9)
- [ ] **R-COL-2** 32px rows with 8px outer margin, 20px icon at 3px radius, chevron on folders. (9)
- [ ] **R-COL-3** Selected and path ancestors both accent-filled with white text. (9)
- [ ] **R-COL-4** Click a folder opens the next column; click a file truncates. (9)
- [ ] **R-COL-5** Up/Down within column, Left closes columns to the right, Right enters the first child. (9)
- [ ] **R-COL-6** Double-click folder navigates (resets the stack). (9)
- [ ] **R-COL-7** Loading text per column. (9)

### Known gaps

- **G-COL-1** Path ancestors look identical to the focused selection. Finder grays out the ancestors in inactive columns. Anti-Finder; list and decide.
- **G-COL-2** Double-click on a file does nothing (Finder opens it). Missing.
- **G-COL-3** No rename field in column view; folder rows are not drop targets; no marquee (`packages/interface/src/routes/explorer/views/ColumnView/DragSelect.tsx@723724b` exists but is not used).
- **G-COL-4** The "next column" query omits `overlay`, so in plan preview the next column's listing differs from the rendered column's (`packages/interface/src/routes/explorer/views/ColumnView/ColumnView.tsx:241-249@723724b` vs `packages/interface/src/routes/explorer/views/ColumnView/Column.tsx:136-143@723724b`).
- **G-COL-5** Column width slider does not update live (section 2).
- **G-COL-6** No preview column for a selected file (Finder shows one). Missing feature.

### States to compare in the React app

- Column view three levels deep: Views, Column, click "Code", "sqlite", "test".
- A file selected in the last column (shows ancestors highlighted).
- Column view at the device virtual view: sidebar device entry, then Views, Column.
