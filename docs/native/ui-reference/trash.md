# Trash

Part of the [React UI reference](README.md). The Trash page.

Replicate items are numbered `R-TRASH-n` and known gaps `G-TRASH-n`. Cite them in GPUI pull requests and tick the page in [PARITY.md](PARITY.md).

## Screenshots

Captured from the React web build against the demo library at 1280 by 800, 1x. See [README.md](README.md#screenshots) for how they were made.

| State | Dark | Light |
|---|---|---|
| Trash (`/trash`) | ![trash, dark](shots/trash--dark.webp) | ![trash, light](shots/trash--light.webp) |

## 5. Trash (`/trash`)

### Looks

- The top bar center slot has an 18 px bold Trash icon and "Trash" in `text-sm font-semibold text-ink` (spacedriveapp/spacedrive-interface:packages/interface/src/routes/trash/index.tsx:53-62@5bb883a).
- Page: `flex h-full flex-col overflow-hidden bg-app/80 pt-1.5` (line 63).
- Toolbar `flex items-center gap-3 px-4 py-2` (lines 64-103):
  - On the left, `flex-1 text-xs text-ink-dull` reads "{n} item(s) Spacedrive trashed, newest first". While loading it reads "Reading the journals…".
  - On the right is an outline small `Button` "Empty the trash", disabled when the list is empty.
  - Once clicked, it is replaced by an inline confirm panel `flex items-center gap-3 rounded-md bg-app-box px-3 py-1.5 text-xs`. The panel holds a small `Switch` labeled "the platform's trash too", an outline "Cancel" and a colored "Remove for good" (`bg-red-500 text-white`, disabled while pending).
- List: `flex-1 overflow-auto px-4 pb-4`, rows with `space-y-1` (lines 105-144).
  - Each row is `flex items-center gap-3 rounded-lg border border-app-line bg-app-box/50 px-3 py-2 text-xs`, at 50% opacity when no longer present.
  - Line 1 is the name (last segment of `from`) in `truncate text-ink`, with title `from`.
  - Line 2 is in `truncate text-ink-faint`, with title `location`. It reads "was in {parent} · {trashed_at.toLocaleString()}", then " · folder" or " · {size}", then " · Spacedrive trash" when it applies, then " · no longer in the trash" when the item is gone.
  - On the right is an outline small "Put back" button with a 14 px bold ArrowCounterClockwise, disabled when not present.
- Empty: "Nothing Spacedrive trashed is waiting. What the platform's trash holds from elsewhere is not listed." in a `rounded-lg border border-app-line bg-app-box/50 p-6 text-center text-sm text-ink-dull` box (lines 106-111).

### Behavior

- Data: `files.trash_list {limit: 500}` (spacedriveapp/spacedrive-interface:packages/interface/src/routes/trash/index.tsx:20-23@5bb883a).
- "Put back" opens the Undo dialog with `{job, label: "trashing {name}", effects: [sequence]}` and refetches when it completes (lines 27-33). panels.md section 4.8 covers that dialog.
- "Remove for good" calls `files.trash_empty {os_trash}` (lines 35-49).
  - On success it shows a toast "Removed {purged + spacedrive_trash} items", plus " and emptied the platform's trash" when that happened.
  - Each failure string is joined with "; " into an error toast. A thrown error shows its message as an error toast.
  - In every case it closes the confirm panel and refetches.
- `name()` and `parent()` split on "/" (lines 151-160).

### Source

| What | File:line |
|---|---|
| Route | spacedriveapp/spacedrive-interface:packages/interface/src/router.tsx:82-85@5bb883a |
| Page | spacedriveapp/spacedrive-interface:packages/interface/src/routes/trash/index.tsx:16-149@5bb883a |
| Helpers | spacedriveapp/spacedrive-interface:packages/interface/src/routes/trash/index.tsx:151-160@5bb883a |
| Undo dialog | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/UndoModal.tsx@5bb883a (panels.md 4.8) |
| Button, Switch, toast | @spacedrive/primitives (visual system area; extracted source in ~/.capy/work/study/prim/) |

### Wire ops

| Wire string | Input | Output fields used | Call site |
|---|---|---|---|
| `query:files.trash_list` (library) | `{limit: 500}` | `items[].{job, sequence, from, location, trashed_at, size, is_dir, present, spacedrive_trash}` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/trash/index.tsx:20-23@5bb883a |
| `action:files.trash_empty.input` | `{os_trash}` (`FileTrashEmptyInput`) | `purged, spacedrive_trash, os_trash_emptied, failed[]` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/trash/index.tsx:24, 37@5bb883a |
| Undo plan and run | see panels.md 4.8 | | spacedriveapp/spacedrive-interface:packages/interface/src/routes/trash/index.tsx:27-33@5bb883a |

### Replicate

- [ ] **R-TRASH-1** Title, count line, Empty button, and the inline confirm with the platform-trash switch.
- [ ] **R-TRASH-2** Rows with name, metadata line and "Put back"; dim and disable rows that are no longer present.
- [ ] **R-TRASH-3** Toast wording on empty, including the failures toast.
- [ ] **R-TRASH-4** Put back goes through the Undo dialog.

### Known gaps

| Gap | Source | Call |
|---|---|---|
| **G-TRASH-1** Capped at 500 items, with no paging. | spacedriveapp/spacedrive-interface:packages/interface/src/routes/trash/index.tsx:22@5bb883a | known gap |
| **G-TRASH-2** No error state for `files.trash_list`. A failure looks like an empty, finished load ("" count line plus the empty box). | spacedriveapp/spacedrive-interface:packages/interface/src/routes/trash/index.tsx:66-71, 106@5bb883a | known gap |
| **G-TRASH-3** Paths split on "/", so Windows paths show whole. | spacedriveapp/spacedrive-interface:packages/interface/src/routes/trash/index.tsx:151-160@5bb883a | known gap |
| **G-TRASH-4** "Remove for good" has no undo and no second confirm. | spacedriveapp/spacedrive-interface:packages/interface/src/routes/trash/index.tsx:72-91@5bb883a | replicate-as-is |

### States to compare in the React app

- `/trash` empty on a fresh demo.
- Trash a file in Demo library/Photos (Cmd+Backspace), then open `/trash` to show a row.
- Click "Empty the trash" to show the inline confirm.
- Click "Put back" to show the Undo dialog.
