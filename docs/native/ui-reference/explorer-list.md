# List view

Part of the [React UI reference](README.md). The list view: columns, widths, row layout, header sorting, and selection visuals.

Replicate items are numbered `R-LIST-n` and known gaps `G-LIST-n`. Cite them in GPUI pull requests and tick the page in [PARITY.md](PARITY.md).

## Screenshots

Captured from the React web build against the demo library at 1280 by 800, 1x. See [README.md](README.md#screenshots) for how they were made.

| State | Dark | Light |
|---|---|---|
| List view of `Downloads` | ![list-downloads, dark](shots/list-downloads--dark.webp) | ![list-downloads, light](shots/list-downloads--light.webp) |
| List view of `Code/sqlite` | ![list-code, dark](shots/list-code--dark.webp) | ![list-code, light](shots/list-code--light.webp) |
| List view, Shift-click range in `Code/sqlite/test` | ![list-select-range, dark](shots/list-select-range--dark.webp) | ![list-select-range, light](shots/list-select-range--light.webp) |
| Inline rename in list (select, Enter) | ![rename-inline-list, dark](shots/rename-inline-list--dark.webp) | ![rename-inline-list, light](shots/rename-inline-list--light.webp) |

## 7. List view

### Looks

Constants (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/useTable.tsx:22-25@5bb883a`): `ROW_HEIGHT = 36`, `TABLE_PADDING_X = 16`, `TABLE_PADDING_Y = 12`, `TABLE_HEADER_HEIGHT = 32`.

Columns (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/useTable.tsx:32-80@5bb883a`):

| id | Header | Default width | Min | Max | Cell |
|---|---|---|---|---|---|
| name | Name | 300 | 200 | 800 | icon + name + plan badge + tags |
| size | Size | 80 | 60 | 120 | `formatBytes(size)` or the literal `\u2014` (em dash) when 0 |
| modified | Modified | 120 | 80 | 180 | `formatRelativeTime(modified_at)` |
| type | Type | 80 | 60 | 120 | `extension.toUpperCase()` or `\u2014` (em dash) for files, "Folder" otherwise |
| duration | Duration (when Video details, Duration is on) | 80 | 60 | 120 | timecode or empty |
| shots | Shots (when Shot count is on) | 64 | 50 | 100 | `footage.shots` or empty |
| transcript | Transcript (when Transcript is on) | 84 | 60 | 120 | 14px bold `Subtitles` icon when a transcript exists |

Header (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/ListView.tsx:172-239@5bb883a`):
- Sticky, 32px tall, `z-10 border-b border-app-line bg-app/90 backdrop-blur-lg`.
- Inner row width = sum of column widths + 32, with 16px left and right padding.
- Each header cell: `relative flex select-none items-center gap-1 px-2 py-2 text-xs font-medium cursor-pointer hover:text-ink`, width = column width. The sorted column is `text-ink` with a 12px `CaretDown` in `text-ink-faint`; others `text-ink-dull`.
- Resize handle on each resizable column: `absolute right-0 top-1/2 h-4 w-1 -translate-y-1/2 cursor-col-resize rounded-full`, transparent, `hover:bg-ink-faint/50`, accent while resizing (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/ListView.tsx:217-232@5bb883a`).

Row (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/TableRow.tsx:115-196@5bb883a`):
- 36px tall. A background layer `absolute inset-0 rounded-md border` inset 16px on the left and right.
- Even rows (index 0, 2, 4, ...) not selected: `bg-app-darkBox/50` (no CSS, so no stripe in practice).
- Selected: `border-accent bg-accent/10` (1px accent border, 10% accent fill). When the previous row is also selected the top corners square off and the top border goes away; same for the next row at the bottom. Between two selected rows a 1px `bg-accent/20` line sits at the top, inset 12px (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/TableRow.tsx:128-155@5bb883a`).
- Content: 16px side padding; each cell `flex h-full items-center px-2 text-sm`, width = column width. The name cell also has `min-w-0 flex-1`; other cells `text-ink-dull` with single-line truncation (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/TableRow.tsx:158-193@5bb883a`).
- Name cell: 20px `Thumb`, 8px gap, name `truncate text-sm text-ink`, plan badge, then up to 2 `TagPill size="xs"` (`px-1.5 py-0.5 text-[10px]` rounded-full, fill `tagColor + 20` hex alpha, text in tag color, 4px dot) and `+N` in `text-[10px] text-ink-faint` (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/TableRow.tsx:235-287@5bb883a`; `spacedriveapp/spacedrive-interface:packages/interface/src/components/Tags/TagPill.tsx:16-49@5bb883a`). Tags hide while renaming.
- Thumb at 20px: radius `max(2, 1.6) = 2px`; code files show the Bearded icon instead of the document icon (section 5).

Body geometry: rows start directly under the header with no gap; 24px of empty space follows the last row (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/ListView.tsx:75-82@5bb883a`, `:248-263`). The table is a fixed width (sum of columns + 32); it does not stretch to the window. With default columns that is 612px.

States: hover none; focus none (`isFocused` ignored, `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/TableRow.tsx:50@5bb883a`); loading none; empty none; drag source and drop target none (rows are neither draggable nor droppable); renaming replaces the name text with the rename field (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/TableRow.tsx:253-262@5bb883a`).

### Behavior

1. Click: select with multi = Cmd or Ctrl, range = Shift (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/TableRow.tsx:68-75@5bb883a`).
2. Double-click: same rules as grid (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/TableRow.tsx:77-94@5bb883a`).
3. Right-click: select if needed, then file context menu (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/TableRow.tsx:96-108@5bb883a`). Right-click on the container itself: empty-space menu (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/ListView.tsx:94-100@5bb883a`).
4. Up/Down (window listener): without Shift, `moveFocus` (the behavior pages ([keyboard.md](keyboard.md) and the pages it links)); with Shift, range-select to the next index. Then `scrollToIndex(newIndex, {align: "auto"})` (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/ListView.tsx:108-146@5bb883a`). Left/Right do nothing here.
5. Header click sorts: Name to `name`, Size to `size`, Modified to `modified`, Type to `type`; video columns do nothing. Clicking the sorted column again does nothing; there is no direction toggle (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/ListView.tsx:148-163@5bb883a`).
6. Column resize: drag the handle; widths update live ("onChange" mode) within min and max. A click on the handle does not sort (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/ListView.tsx:218-224@5bb883a`; `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/useTable.tsx:84-94@5bb883a`). Widths are not persisted.
7. Horizontal scroll of the body syncs the header's `scrollLeft` (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/ListView.tsx:86-92@5bb883a`).
8. Virtualizer: estimate 36px, overscan 15, measures each row (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/ListView.tsx:75-82@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/TableRow.tsx:117@5bb883a`).
9. Drag select via react-selecto (the behavior pages ([keyboard.md](keyboard.md) and the pages it links)).

### Source

| Part | Citation |
|---|---|
| Constants and columns | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/useTable.tsx:22-97@5bb883a` |
| Header and resize handle | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/ListView.tsx:172-239@5bb883a` |
| Body and virtualization | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/ListView.tsx:74-84@5bb883a`, `:241-305` |
| Keyboard | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/ListView.tsx:108-146@5bb883a` |
| Header sort map | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/ListView.tsx:148-163@5bb883a` |
| Row background and joins | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/TableRow.tsx:128-155@5bb883a` |
| Cells | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/TableRow.tsx:157-196@5bb883a` |
| Footage cells | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/TableRow.tsx:213-232@5bb883a` |
| Name cell | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/TableRow.tsx:234-287@5bb883a` |
| TagPill | `spacedriveapp/spacedrive-interface:packages/interface/src/components/Tags/TagPill.tsx:16-49@5bb883a` |

### Wire ops

| Wire string | Input | Output fields read | Call site |
|---|---|---|---|
| (listing) | section 3 | `files` | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/ListView.tsx:43@5bb883a` |
| `query:media.footage.summaries` | as grid | `shots`, `transcript`, `duration_seconds` | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/ListView.tsx:58-61@5bb883a` |

### Replicate

- [ ] **R-LIST-1** 32px sticky header with blur, 36px rows, 16px side padding, 8px cell padding. (7)
- [ ] **R-LIST-2** Column set, defaults, min and max as tabled; video columns appear with their toggles. (7)
- [ ] **R-LIST-3** Sorted header in `ink` with a down caret; click maps to the four sorts; no direction toggle. (7)
- [ ] **R-LIST-4** Resize handles 4x16px, accent while dragging. (7)
- [ ] **R-LIST-5** Selection: 1px accent border plus 10% accent fill, inset 16px, 6px radius; adjacent selected rows join with a 1px 20% accent seam. (7)
- [ ] **R-LIST-6** Name cell: 20px icon, name, plan badge, up to 2 xs tag pills and `+N`. (7)
- [ ] **R-LIST-7** Size `\u2014` (em dash) for zero, Type uppercase extension or "Folder". (7)
- [ ] **R-LIST-8** Shift+Up/Down extends the range; Up/Down alone moves focus and selection. (7)
- [ ] **R-LIST-9** Table width is the column sum, not the window width (decision pending, see gaps). (7)

### Known gaps

- **G-LIST-1** Zebra stripes never render (`bg-app-darkBox/50` has no CSS). The intent is a 50% `app-dark-box` stripe on even rows. Needs a decision on whether GPUI shows stripes.
- **G-LIST-2** The table does not fill the window width; the name column does not grow. Finder's name column fills. Likely unintended; flag for a decision.
- **G-LIST-3** No hover highlight, no focus ring, no window-inactive selection color.
- **G-LIST-4** Rows are not draggable and folder rows are not drop targets (grid cards are). Inconsistent; list it.
- **G-LIST-5** Column widths reset when the list remounts.
- **G-LIST-6** Header cells for the video columns look clickable (pointer and hover) but do nothing.
- **G-LIST-7** `TABLE_PADDING_Y` top padding is cancelled by the translate math (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/ListView.tsx:260@5bb883a`), so there is no gap under the header.

### States to compare in the React app

- Documents in list view, one row selected: Views, List, click a row.
- Three adjacent rows selected (Shift-click) to show the joined selection.
- List with Duration, Shot count, Transcript on, in Videos: View Settings toggles.
- Column resize mid-drag on the Name column.
- List sorted by Size (click the Size header).
- Code/sqlite/test in list view to show 1,297 rows and scrolling.
