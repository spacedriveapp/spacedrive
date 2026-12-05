# Drag and drop

Part of the [React UI reference](README.md). Dragging files and folders inside the app, drop targets, modifier keys, and drags to and from the OS.

Replicate items are numbered `R-DND-n` and known gaps `G-DND-n`. Cite them in GPUI pull requests and tick the page in [PARITY.md](PARITY.md).

## Screenshots

Captured from the React web build against the demo library at 1280 by 800, 1x. See [README.md](README.md#screenshots) for how they were made.

| State | Dark | Light |
|---|---|---|
| Dragging a photo card (drag preview) | ![drag-file, dark](shots/drag-file--dark.webp) | ![drag-file, light](shots/drag-file--light.webp) |
| Dragging a folder card over another folder card | ![drag-over-folder, dark](shots/drag-over-folder--dark.webp) | ![drag-over-folder, light](shots/drag-over-folder--light.webp) |

## 4. Drag and drop

### Looks

- Drag overlay (dnd-kit `DragOverlay`, no drop animation) (`packages/interface/src/components/DndProvider.tsx:425-502@723724b`):
  - From grid or size view (data carries `gridSize`): a box `gridSize` px wide holding the thumbnail at `max(gridSize * 0.6, 60)` px and a name pill `bg-accent text-white text-sm rounded-md px-2 py-0.5`. With more than one selected file, a 24px round badge `bg-accent text-white text-xs font-bold border-2 border-app` at the top-right (`-top-2 -right-2`) shows the count.
  - From column view (no `gridSize`): a pill `bg-accent text-white rounded-md px-3 py-1.5 shadow-lg`, 200 to 300 px wide, 24px thumbnail, name `text-sm font-medium`, and a 20px white count badge with accent text when several files are dragged.
  - Sidebar layout palette items and group items have their own overlays (`:426-455`), used by the sidebar customization panel.
- The source item renders at `opacity-40` and unselected while dragging (`packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:228@723724b`, `packages/interface/src/routes/explorer/views/ColumnView/ColumnItem.tsx:60@723724b`, `packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:184@723724b`).
- Folder drop target in grid: a `ring-2 ring-inset ring-accent rounded-lg` overlay plus `bg-accent/10` on the card while hovered (`packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:194-202,229@723724b`). While hovering, the app asks the daemon to validate the copy; the first error turns the ring `ring-red-500` and shows a 10px banner across the top of the card (`bg-red-500 text-white`, `left-1 right-1 top-1`, truncated, full message in the tooltip). A warning shows the banner in `bg-amber-500` (`packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:136-215@723724b`).
- Tabs while being reordered: `z-50 opacity-50` (`packages/interface/src/components/TabManager/TabBar.tsx:53@723724b`).

### Behavior

Sensors and collision (`packages/interface/src/components/DndProvider.tsx:50-85@723724b`): one `PointerSensor` with an 8 px activation distance. Collision uses `pointerWithin`; among several hits, an id ending in `-middle` wins, then `-top`, then the first hit.

Drag sources:

| View | Draggable? | What it carries | Source |
|---|---|---|---|
| Grid card | Yes, except virtual items (devices, volumes, sources) | The card's file; if the card is selected, all selected files | `packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:99-108@723724b`, `packages/interface/src/routes/explorer/hooks/useDraggableFile.ts:15-63@723724b` |
| List row | No | n/a | `TableRow.tsx` has no `useDraggableFile` |
| Column item | Yes | Only that file, even when several are selected | `packages/interface/src/routes/explorer/views/ColumnView/ColumnItem.tsx:40-42@723724b` |
| Media tile | No | n/a | `MediaViewItem.tsx` |
| Size view bubble overlay | Yes | Selected files when the bubble is selected | `packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:157-168@723724b` |
| Tab | Yes, for reorder only | `{type: 'tab', tabId}` | `packages/interface/src/components/TabManager/TabBar.tsx:21-35@723724b` |

A right-button press, or Ctrl+left press (the macOS right-click), never starts a drag (`packages/interface/src/routes/explorer/hooks/useDraggableFile.ts:40-46@723724b`).

Drop targets that exist at runtime:

| Target | Effect | Source |
|---|---|---|
| Folder card in grid view (`move-into`, `targetType: 'folder'`) | If Option/Alt is held at drop time and every dragged item is a folder: open the Merge dialog with the dragged folders as sources and the target as destination. Otherwise open the copy/move dialog preset to **Copy** with the target as destination. Nothing moves until the user confirms (Section 6). | `packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:115-128@723724b`, `packages/interface/src/components/DndProvider.tsx:338-375@723724b` |
| Another tab (tab dragged) | Reorder tabs | `packages/interface/src/components/DndProvider.tsx:98-111@723724b` |

The provider also handles `insert-before`/`insert-after`, `add-to-layout`, `add-to-group`, and drops of `type: 'layout' | 'group'`, all of which add the dragged path to a sidebar layout with `layouts.add_item` (`packages/interface/src/components/DndProvider.tsx:270-335,378-414@723724b`), plus sortable reorders of layout items and groups (`:113-238`). No component in the tree registers a droppable or sortable with that data: the only `useDroppable` is the grid folder card and the only `useSortable` is the tab (`rg useDroppable|useSortable` over `PI/`). So dropping a file on the sidebar, on a tab, on the path bar, on a list row, on a column folder or on blank space does nothing.

Modifier keys: dnd-kit gives no modifier state at drop time, so `useModifierKeyTracker` (mounted in the provider, `packages/interface/src/components/DndProvider.tsx:62@723724b`) keeps alt/shift/meta/ctrl from `keydown`/`keyup`/`pointermove` (capture phase) and resets all on window `blur` (`packages/interface/src/hooks/useModifierKeys.ts:44-63@723724b`); the drop reads `modifierKeysNow()` (`:75-78`). Only Alt (Option) is consulted. Cmd/Ctrl/Shift change nothing.

OS integration:

- Drag out to the OS: not wired. `platform.startDrag` (Tauri native drag session with a `/drag-overlay` window, 200x150) exists (`apps/tauri/src/platform.ts:291-307@723724b`, `apps/tauri/src/lib/drag.ts:66-115@723724b`), but the only explorer caller is `packages/interface/src/routes/explorer/views/SizeView/SizeCircle.tsx:97-136@723724b`, which no view renders. The hooks `apps/tauri/src/hooks/useDragOperation.ts@723724b` and `useDropZone.ts` are used only by `apps/tauri/src/components/DragDemo.tsx@723724b` (View > Drag Demo window).
- Drag in from the OS: not wired. No `drop`, `dragover`, `dataTransfer` or Tauri drag-drop event handler exists in `PI/`, `apps/tauri/src` or `apps/web/src`. `dragDropEnabled: true` in `apps/tauri/src-tauri/tauri.conf.json:27@723724b` means the webview receives OS drops, and nothing handles them.
- `packages/interface/src/components/Sidebar/dnd.ts:1-44@723724b` (global drag data for the sidebar) is only imported by the unused `SizeCircle.tsx`.

### Source

| Part | Location |
|---|---|
| Provider, sensors, collision, drop handling, overlay | `packages/interface/src/components/DndProvider.tsx:49-505@723724b`, mounted at `packages/interface/src/Shell.tsx@723724b` (`ShellWithTabs`) |
| Draggable wrapper | `packages/interface/src/routes/explorer/hooks/useDraggableFile.ts:15-63@723724b` |
| Folder droppable and hover validation | `packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:110-215@723724b` |
| Modifier tracker | `packages/interface/src/hooks/useModifierKeys.ts:1-78@723724b` |
| Tab sortable | `packages/interface/src/components/TabManager/TabBar.tsx:21-56,84-97@723724b` |
| Tauri native drag plumbing (unused by the explorer) | `apps/tauri/src/lib/drag.ts@723724b`, `apps/tauri/src/hooks/useDragOperation.ts@723724b`, `apps/tauri/src/hooks/useDropZone.ts@723724b`, `apps/tauri/src/platform.ts:291-330@723724b` |
| Sidebar drag globals (unused) | `packages/interface/src/components/Sidebar/dnd.ts:1-44@723724b` |

### Wire ops

| Wire method | Input | UI reads | Call site |
|---|---|---|---|
| `validate:files.copy` | `FileCopyInput { sources: {paths}, destination: folder, overwrite: false, verify_checksum: false, preserve_timestamps: true, move_files: false, copy_method: "Auto", on_conflict: "Skip" }` | `findings[]` (`severity`, `message`); first `error`, else first `warning` | `useLibraryValidate` at `packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:143-158@723724b`, enabled only while hovering a folder, `staleTime` 5 s |
| `action:layouts.add_item.input` | `AddItemInput { layout_id, group_id, item_type: { Path: { sd_path } } }` | nothing | `packages/interface/src/components/DndProvider.tsx:255-259,274-278,297-301,324-328,385-389,405-409@723724b` (handlers unreachable today) |
| `action:layouts.reorder_items.input` | `{ group_id: null, item_ids }` | nothing | `packages/interface/src/components/DndProvider.tsx:224-227@723724b` (unreachable) |
| `action:layouts.reorder_groups.input` | `{ layout_id, group_ids }` | nothing | `packages/interface/src/components/DndProvider.tsx:165-168@723724b` (unreachable) |

The drop itself dispatches nothing; it opens the dialogs described in Section 6 (`FileOperationModal`, `MergeFoldersModal`).

### Replicate

- **R-DND-1** [S4] Drag threshold 8 px; right-click and Ctrl+click never start a drag.
- **R-DND-2** [S4] Dragging a selected item drags the whole selection; dragging an unselected item drags only it.
- **R-DND-3** [S4] Drag overlay: thumbnail plus accent name pill (grid) or accent row pill (column), with a count badge for multiple items.
- **R-DND-4** [S4] Source item at 40% opacity while dragging.
- **R-DND-5** [S4] Folder targets in grid show an accent inset ring and `accent/10` fill; the daemon's copy validation turns the ring red and shows the first error (or amber warning) as a banner.
- **R-DND-6** [S4] Drop on a folder opens the copy/move dialog preset to Copy; Option/Alt with all-folder sources on a folder opens the Merge dialog instead.
- **R-DND-7** [S4] Tabs reorder by dragging.
- **R-DND-8** [S4] No drop on sidebar, path bar, tabs, list rows, column folders: React has none (product decision before adding).

### Known gaps

- **G-DND-1** List rows and media tiles cannot be dragged; column items drag one file even when several are selected. Gap.
- **G-DND-2** Only grid folder cards accept drops. Column folders, list folder rows, sidebar places/pins, path bar segments and tabs do not. Gap.
- **G-DND-3** The sidebar insert/add/reorder drop handlers in the provider are dead code. Gap; do not port until the sidebar has drop zones.
- **G-DND-4** No drag out to Finder/Explorer and no drag in from the OS. Gap (high user impact, anti-Finder).
- **G-DND-5** A drop always asks through a dialog preset to Copy, even within one volume. Finder moves by default on the same volume. Gap to decide with product; until then GPUI copies the dialog-first behavior.
- **G-DND-6** No spring-loaded folders. Gap.

### States to compare in the React app

- Grid in `Demo Home`, drag `Photos` over `Documents` and hold (overlay, ring, possible warning banner).
- Grid, drag `Documents` onto itself or a folder inside it (e.g. drag `Code` onto `Code/sqlite` after opening Code), to capture the red error banner.
- Release a drop on a folder to capture the copy/move dialog opened by DnD (Section 6).
- Two tabs open (⌘T is browser-reserved in web; use the `+` in the tab bar), drag one tab past the other.
