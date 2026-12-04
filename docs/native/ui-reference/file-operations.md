# File operations

Part of the [React UI reference](README.md). Clipboard and paste, the copy and move dialog, rename (inline and batch), delete and trash, duplicate, make link, new folder, and undo.

Replicate items are numbered `R-FOP-n` and known gaps `G-FOP-n`. Cite them in GPUI pull requests and tick the page in [PARITY.md](PARITY.md).

## Screenshots

Captured from the React web build against the demo library at 1280 by 800, 1x. See [README.md](README.md#screenshots) for how they were made.

| State | Dark | Light |
|---|---|---|
| Ctrl+C on a file, Ctrl+V in another folder | ![copy-paste-dialog, dark](shots/copy-paste-dialog--dark.webp) | ![copy-paste-dialog, light](shots/copy-paste-dialog--light.webp) |
| Inline rename in grid (select, Enter) | ![rename-inline, dark](shots/rename-inline--dark.webp) | ![rename-inline, light](shots/rename-inline--light.webp) |
| Enter with three files selected | ![rename-batch, dark](shots/rename-batch--dark.webp) | ![rename-batch, light](shots/rename-batch--light.webp) |
| Delete key on one file | ![delete-dialog, dark](shots/delete-dialog--dark.webp) | ![delete-dialog, light](shots/delete-dialog--light.webp) |
| Ctrl+Z with nothing to undo | ![undo-toast, dark](shots/undo-toast--dark.webp) | ![undo-toast, light](shots/undo-toast--light.webp) |

## 6. Clipboard, paste and the copy/move dialog

### Looks

The clipboard has no visual state: cut items are not dimmed and nothing shows what is held (no consumer of the clipboard state renders it; `rg clipboard.operation` finds only menus and the keyboard hook).

Copy/move dialog (`spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/FileOperationModal.tsx:216-393@5bb883a`; dialog chrome is the panel and route pages ([inspector.md](inspector.md), [quick-preview.md](quick-preview.md), [dialogs.md](dialogs.md), [routes.md](routes.md))):

- Title "File Operation", icon `Files` 20px bold, width fixed at 480px (`formClassName="!min-w-[480px] !max-w-[480px]"`).
- Top row: source (one thumbnail at 80px, or a `FileStack` of up to 3, or a `Files` 80px icon fallback) with the caption "Source" (`text-xs text-ink-dull`) and the name or "N items"; an accent `ArrowRight` 24px; destination thumbnail (80px) or `FolderOpen` 80px accent icon, caption "To".
- "Operation:" row of buttons: Copy (`Copy` icon, `⌘1`), Move (`ArrowsLeftRight`, `⌘2`), and Merge (`FolderSimplePlus`, `⌘3`) only when the daemon reports a same-name folder collision. Active button `bg-accent text-white`, inactive `bg-app-box text-ink hover:bg-app-hover`; each shows its shortcut at `text-xs opacity-60`. The shortcut text is the mac glyph on every platform.
- Collision note under the buttons: "A folder named X is already there. Merge combines this one with it, file by file, after showing the plan." (`text-[11px] text-ink-dull`).
- "If files already exist:" radio list: "Skip existing files" (S), "Keep both (rename new files)" (K), "Overwrite existing files" (O); rows `px-2 py-2 rounded-md hover:bg-app-hover`, key letter right-aligned `text-xs text-ink-faint`.
- `PreflightPanel` with validation findings and the plan summary (the panel and route pages ([inspector.md](inspector.md), [quick-preview.md](quick-preview.md), [dialogs.md](dialogs.md), [routes.md](routes.md))).
- Failure box: `rounded-md border border-red-500/20 bg-red-500/10 px-2.5 py-2 text-xs text-red-500`.
- "Browse the result" outline button with `Eye` icon, disabled until a preview exists.
- Primary button label: `Copy N files` / `Move N files` where N = creates + replaces + moves from the preview summary, else just `Copy`/`Move`. Disabled while validation loads, when validation has an error finding, or while running.

Merge dialog (`spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/MergeFoldersModal.tsx@5bb883a`): title "Merge folders", policy list "Keep existing" / "Overwrite" / "Keep both" / "Keep newer" with hints (`:36-41`), switches "Consume the sources" and "Remove what the sources lack" (`:183,194`), CTA `Merge N files` plus `, remove M` when removing extras (`:119-124`).

### Behavior

Clipboard model (`spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useClipboard.ts:1-90@5bb883a`): an in-memory Zustand store `{ operation: 'copy' | 'cut' | null, files: SdPath[], sourcePath, foldersOnly }`. It never touches the OS clipboard and is lost on reload. `hasClipboard()` is true when an operation is set and `files` is non-empty.

1. Copy (⌘C/Ctrl+C or menu): store the selected (keyboard) or target (menu) `sd_path`s as `copy`, with `sourcePath = currentPath` and `foldersOnly = every item is a Directory` (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:86-98@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:447-468@5bb883a`). The keyboard path does not filter virtual items; the menu path does.
2. Cut (⌘X/Ctrl+X or menu): same with `cut` (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:101-113@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:469-490@5bb883a`).
3. Paste (⌘V/Ctrl+V or menu): requires a current path. Opens the copy/move dialog with `operation = cut ? 'move' : 'copy'`, `sources = clipboard.files`, `destination = currentPath`. On success: close; after a cut, clear the clipboard; after a copy, keep it so it can be pasted again (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:116-152@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:491-540@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useEmptySpaceContextMenu.ts:57-105@5bb883a`).
4. In Tauri, ⌘C/⌘X also come from the native Edit menu as a `clipboard-action` event. If a text field is focused or text is selected, the app runs `document.execCommand(copy|cut)`; otherwise it calls the registered `explorer.copy`/`explorer.cut` handler. Paste is the predefined native item, so file paste relies on the web keydown (`spacedriveapp/spacedrive-interface:apps/tauri/src/keybinds.ts:14-112@5bb883a`, `spacedriveapp/spacedrive-interface:apps/tauri/src-tauri/src/main.rs:1777-1801,2010-2021@5bb883a`).

Copy/move dialog behavior (`spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/FileOperationModal.tsx:63-206@5bb883a`):

1. State: `operation` (from the caller), `conflictResolution` default `Skip`.
2. The dialog builds one `FileCopyInput` from its state and asks the daemon to validate and preview it on every change.
3. Keys while open (raw `window` listener): Enter (without Shift) confirms when allowed; when the event target is not an `INPUT`: Cmd/Ctrl+1 Copy, Cmd/Ctrl+2 Move, Cmd/Ctrl+3 Merge (only when offered), S Skip, K Keep both, O Overwrite.
4. Confirm: dispatch `files.copy` with the same input. On success close and call `onComplete`. A `RefusedError` shows its findings joined by "; " in the failure box; other errors show their message.
5. Merge: close, open the merge dialog with destination = the colliding folder, `consume = (operation === 'move')`, passing `onComplete` through.
6. Browse the result: enter plan preview mode with label `Copy|Move N item(s) to <dest name>`, toast "Browsing the result; exit the preview from the bar above the files", close (`:150-161`). Listings then carry the plan handle as `overlay` (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/usePlanPreview.ts:1-89@5bb883a`, the explorer pages ([explorer.md](explorer.md)) renders the ghost rows).

Merge dialog: Enter confirms; dispatch `files.merge { sources: {paths}, destination, on_conflict: policy, consume_sources, remove_extras }`; toast `Merging into <name>` (`spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/MergeFoldersModal.tsx:62-117@5bb883a`).

Where the dialogs open from: paste (keyboard, file menu, empty-space menu), a drop on a grid folder (always preset to Copy), Merge into '<name>' (file menu, after copying/cutting folders), Option-drop of folders on a folder (merge directly) (Section 4).

### Source

| Part | Location |
|---|---|
| Clipboard store | `spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useClipboard.ts:1-90@5bb883a` |
| Keyboard copy/cut/paste | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:85-152@5bb883a` |
| Menu copy/cut/paste/merge | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:447-565@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useEmptySpaceContextMenu.ts:57-105@5bb883a` |
| Copy/move dialog | `spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/FileOperationModal.tsx:38-422@5bb883a` |
| Merge dialog | `spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/MergeFoldersModal.tsx@5bb883a` |
| Design notes from the authors | `spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/FileOperationModal.README.md:1-183@5bb883a` |
| Tauri clipboard routing | `spacedriveapp/spacedrive-interface:apps/tauri/src/keybinds.ts:14-112@5bb883a` |

### Wire ops

| Wire method | Input | UI reads | Call site |
|---|---|---|---|
| `validate:files.copy` | `FileCopyInput { sources: {paths}, destination, overwrite: (policy === Overwrite), verify_checksum: false, preserve_timestamps: true, move_files: (operation === move), copy_method: "Auto", on_conflict: Skip | AutoModifyName | Overwrite }` | `findings[]` (code, severity, message, path); `copy.folder_collision` finding's `path` drives Merge | `useLibraryValidate` at `spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/FileOperationModal.tsx:85@5bb883a` |
| `preview:files.copy` | same | `FsPlan.summary` (`creates.files`, `replaces.files`, `moves.files`), plan for the panel and Browse | `useLibraryPreview` at `spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/FileOperationModal.tsx:86@5bb883a` |
| `action:files.copy.input` | same | `JobReceipt` (not read) | `useLibraryMutation` at `spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/FileOperationModal.tsx:87,125@5bb883a` |
| `query:files.by_path` | `FileByPathQuery { path: string }` for up to 3 sources and the destination | `File` for thumbnails and names | `spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/FileOperationModal.tsx:97-111@5bb883a` |
| `validate:files.merge`, `preview:files.merge`, `action:files.merge.input` | `FileMergeInput { sources: {paths}, destination, on_conflict: skip | overwrite | keep_both | keep_newer, consume_sources, remove_extras? }` | findings, `summary.creates/replaces/deletes.files` | `spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/MergeFoldersModal.tsx:74-76@5bb883a` |

### Replicate

- **R-FOP-1** [S6] Clipboard is app-internal, holds sd_paths with copy/cut, survives navigation, not reloads; it is not the OS clipboard.
- **R-FOP-2** [S6] Paste always goes through the copy/move dialog into the current folder; cut becomes Move; the clipboard clears only after a successful cut-paste.
- **R-FOP-3** [S6] Copy/move dialog: Copy/Move toggle (⌘1/⌘2), Merge (⌘3) only on a same-name folder collision, conflict policy Skip (default) / Keep both / Overwrite with S/K/O keys, Enter confirms.
- **R-FOP-4** [S6] Confirm is disabled while validating, on any error finding, or while running; the CTA shows the file count from the preview.
- **R-FOP-5** [S6] Refused dispatch shows the daemon's findings in a red box and keeps the dialog open.
- **R-FOP-6** [S6] Browse the result enters plan preview mode and closes the dialog.
- **R-FOP-7** [S6] Merge dialog with four policies, Consume and Remove-extras switches.

### Known gaps

- **G-FOP-1** Cut items show no dimming and nothing shows clipboard contents. Gap.
- **G-FOP-2** No interop with the OS clipboard (copy in Finder, paste in Spacedrive or the reverse). Gap.
- **G-FOP-3** Shortcut labels `⌘1/⌘2/⌘3` show on Windows/Linux though the handler accepts Ctrl. Gap.
- **G-FOP-4** Cmd/Ctrl+1..3 in the dialog also trigger the global tab-select keybinds; S/K/O also feed the explorer typeahead behind the dialog; Enter in the dialog can also fire the explorer Rename keybind when files are selected **(static)**. Do not replicate.
- **G-FOP-5** Keyboard copy/cut does not filter virtual items; the menu does. Minor gap.

### States to compare in the React app

- Select 2 photos, ⌘C/Ctrl+C, open `Demo Home/Documents`, ⌘V/Ctrl+V: the copy/move dialog with preview counts.
- Same with Move selected (press ⌘2/Ctrl+2 or click Move).
- Copy `Demo Home/Code` and paste into `Demo Home` (same-name collision) to show the Merge button and note.
- Merge dialog: right-click a folder after copying another folder, choose "Merge into '<name>'".

## 8. Rename (inline and batch)

### Looks

Inline editor (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/InlineNameEdit.tsx:85-107@5bb883a`, rendered in grid cards at `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:258-264@5bb883a` and list name cells at `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/TableRow.tsx:253-262@5bb883a`):

- A primitives `Input`, `variant="transparent"`, `size="xs"`, classes `min-w-[60px] !h-auto !py-0.5 !px-1 text-center`, text centered (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/InlineNameEdit.tsx:88-102@5bb883a`).
- The extension is not in the field: it is shown after it as `.ext` in `text-ink-dull text-sm` (`:103-105`).
- While saving: input disabled at `opacity-50`.
- In list view, tags beside the name hide while renaming (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/TableRow.tsx:266-267@5bb883a`).

Batch rename dialog: title `Rename N items`, rule list (kinds "Replace text", "Change case", "Add text", "Number", "Format"), preview of old and new names with conflicts, CTA `Rename N files` (`spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/RenameModal.tsx:35-41,166-168@5bb883a`). Visual details are the panel and route pages ([inspector.md](inspector.md), [quick-preview.md](quick-preview.md), [dialogs.md](dialogs.md), [routes.md](routes.md)).

### Behavior

Triggers:

1. Enter with exactly one selected item (keybind `explorer.renameFile`, not while already renaming, not in a text field): `startRename(id)` (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:155-169@5bb883a`).
2. Enter with several selected: opens the batch dialog with the Physical targets, if at least two (`:163-166`).
3. Context menu "Rename" (one item) or "Rename N items…" (several) (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:372-398@5bb883a`).
4. There is no F2, no click-on-selected-name delay, and no double-click-on-name rename.

Inline rename (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/SelectionContext.tsx:240-291@5bb883a`, `InlineNameEdit.tsx`):

1. `startRename` only takes effect when exactly one file is selected.
2. On mount the field focuses and selects all of its text (the name without extension) (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/InlineNameEdit.tsx:30-35@5bb883a`).
3. Enter: trim; empty cancels; build `name + "." + extension` when the file has one; unchanged name cancels; otherwise call `saveRename` (`:37-65,67-72`).
4. `saveRename` dispatches `files.rename { target: sd_path, new_name }`. Success ends rename mode. Failure shows a toast (for a `RefusedError`, the findings joined by "; "; else "Could not rename: <message>") and keeps the field open; the field re-enables (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/SelectionContext.tsx:252-284@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/InlineNameEdit.tsx:60-64@5bb883a`).
5. Esc cancels (`:73-76`). Enter and Esc call `preventDefault` and `stopPropagation`.
6. Blur cancels without saving (`:79-84`).
7. Any selection change that drops the renaming file cancels rename (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/SelectionContext.tsx:287-291@5bb883a`).
8. While renaming, the explorer raw handler (⌘A, Esc, typeahead, list arrows) is disabled (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:236@5bb883a`). The per-view arrow handlers are not (Section 2 Known gaps).

Views without an inline editor: column, media, size, knowledge. Pressing Enter there sets the renaming state with nothing visible; the explorer raw handler then stays disabled until the selection changes **(static)**.

Batch rename: `files.rename_batch { targets, rules }` validated and previewed on every rule change; Enter confirms when the event target is not an `INPUT`; toast `Renaming N items` (`spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/RenameModal.tsx:72-149@5bb883a`).

### Source

| Part | Location |
|---|---|
| Enter keybind | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:154-169@5bb883a` |
| Rename state and save | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/SelectionContext.tsx:240-291@5bb883a` |
| Inline editor | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/InlineNameEdit.tsx:1-107@5bb883a` |
| Grid/list placement | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:258-264@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/TableRow.tsx:241-287@5bb883a` |
| Batch dialog | `spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/RenameModal.tsx:66-473@5bb883a` |
| Unused contentEditable title | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/Title.tsx:1-82@5bb883a` (never enters edit mode) |

### Wire ops

| Wire method | Input | UI reads | Call site |
|---|---|---|---|
| `action:files.rename.input` | `FileRenameInput { target: SdPath, new_name: string }` | errors only (`RefusedError.validation.findings[].message`) | `useLibraryMutation('files.rename')` at `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/SelectionContext.tsx:62,269-272@5bb883a` |
| `validate:files.rename_batch`, `preview:files.rename_batch`, `action:files.rename_batch.input` | `FileRenameBatchInput { targets: SdPath[], rules: RenameRule[] }` | findings; `FsPlan.changes` (move/conflict rows), `summary.moves.files` | `spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/RenameModal.tsx:84-86@5bb883a` |

### Replicate

- **R-FOP-8** [S8] Enter renames one selected item in place; with several selected it opens batch rename.
- **R-FOP-9** [S8] Inline field edits the name without the extension; the extension shows after the field, dimmed.
- **R-FOP-10** [S8] Field opens with the whole stem selected; Enter saves; Esc cancels; empty or unchanged cancels.
- **R-FOP-11** [S8] A daemon refusal shows a toast with the findings and keeps the field open for correction.
- **R-FOP-12** [S8] Losing the selection cancels rename.
- **R-FOP-13** [S8] Inline rename exists in grid and list views.

### Known gaps

- **G-FOP-6** Blur cancels the rename; the code comment calls this Finder behavior, but Finder commits on click-away. Product decision; React behavior is cancel.
- **G-FOP-7** No click-to-rename on a selected name and no F2 on Windows/Linux. Gap.
- **G-FOP-8** No inline rename in column, media or size views; Enter there leaves a hidden rename state **(static)**. Gap.
- **G-FOP-9** The extension is not editable inline; changing it needs batch rename. Gap (Finder allows it with a confirmation).
- **G-FOP-10** `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/Title.tsx@5bb883a` is dead code. Ignore.

### States to compare in the React app

- Grid: select `Demo Home/Documents/<some file>` and press Enter (inline editor with stem selected and dim extension).
- List: same in `Code/sqlite/test`.
- Rename to a name that already exists (for example the name of a sibling) and press Enter, to capture the refusal toast.
- Select 3 files and press Enter: batch rename dialog.

## 9. Delete and trash

### Looks

Delete dialog (`spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/DeleteModal.tsx:147-209@5bb883a`):

- Title is the caller's string (below); icon `Trash` 20px bold, or `Stack` for duplicate and comparison targets; width fixed 520px.
- Description line `text-sm text-ink-dull`: "Removes <name>." / "Removes N items." / duplicate and comparison sentences (`:48-70`).
- A row `bg-app-box rounded-md px-3 py-2`: "Delete permanently" with the hint "Off, the items go to the trash." (or "copies") and a small `Switch`.
- `PreflightPanel` (last-copy warnings, rows that go).
- "Nothing to remove." / "Nothing to remove: no surplus copies." in `text-xs text-ink-faint` when the plan deletes nothing.
- Danger CTA: `Trash N items (<bytes>)` or `Delete N items (<bytes>)` (copies for duplicates), else `Trash`/`Delete`.
- "Browse the result" outline button.

### Behavior

1. Keyboard: ⌘⌫ (macOS) or Delete (Windows/Linux) opens the dialog preset to trash; ⌘⌥⌫ or Shift+Delete opens it preset to permanent. Only Physical selected items are included; with none, nothing opens. Title: `Trash '<name>'` / `Trash N items`, or `Delete '<name>'` / `Delete N items` when permanent. On success the selection clears (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:191-210@5bb883a`).
2. Context menu "Delete" / "Delete N items": same dialog preset to trash, title `Trash …`; selection is not cleared afterwards (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:776-803@5bb883a`).
3. "Remove duplicates inside", "Remove other copies", "Delete what '<B>' already holds" open the same dialog with duplicate or comparison targets (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:603-655,745-775@5bb883a`).
4. The dialog validates and previews `files.delete` on every toggle; confirm is disabled while validating, on an error finding, when nothing would be deleted, or while running (`spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/DeleteModal.tsx:83-92,155@5bb883a`).
5. Enter confirms unless the event target is an `INPUT` (`:120-136`).
6. On success: toast with the dialog title (for example "Trash 'IMG_0001.jpg'"), close, `onComplete` (`:94-108`). Refusals show in the red failure box.
7. There is never an immediate delete without the dialog.

### Source

| Part | Location |
|---|---|
| Keybinds and titles | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:191-210@5bb883a` |
| Menu entries | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:603-655,745-803@5bb883a` |
| Dialog | `spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/DeleteModal.tsx:24-209@5bb883a` |

### Wire ops

| Wire method | Input | UI reads | Call site |
|---|---|---|---|
| `validate:files.delete` | `FileDeleteInput { targets: DeleteTargets, permanent: boolean, recursive: true }`; `DeleteTargets` = `{kind: "paths", paths}` or `{kind: "comparison", comparison}` or `{kind: "duplicates", duplicates}` | `findings` | `spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/DeleteModal.tsx:83@5bb883a` |
| `preview:files.delete` | same | `summary.deletes.files`, `summary.deletes.bytes`, plan rows | `spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/DeleteModal.tsx:84@5bb883a` |
| `action:files.delete.input` | same | errors | `spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/DeleteModal.tsx:85,97@5bb883a` |

### Replicate

- **R-FOP-14** [S9] ⌘⌫/Delete opens the delete dialog preset to trash; ⌘⌥⌫/Shift+Delete preset to permanent; the switch can change it.
- **R-FOP-15** [S9] Titles `Trash '<name>'`, `Trash N items`, `Delete '<name>'`, `Delete N items`; success toast uses the title.
- **R-FOP-16** [S9] Confirm shows count and bytes from the preview and is disabled on error findings or when nothing would go.
- **R-FOP-17** [S9] Keyboard delete clears the selection on success.

### Known gaps

- **G-FOP-11** The title (and success toast) keep "Trash" or "Delete" from when the dialog opened, even after the switch is flipped. Gap.
- **G-FOP-12** Menu delete keeps the selection; keyboard delete clears it. Gap.
- **G-FOP-13** Finder moves to Trash immediately on ⌘⌫ with undo; Spacedrive always confirms. Product decision; keep the dialog.

### States to compare in the React app

- Select one photo, press ⌘⌫ (macOS) or Delete (Linux): trash dialog.
- Toggle "Delete permanently" in the same dialog.
- Right-click `Code/sqlite` and choose "Remove duplicates inside".

## 10. Duplicate, Make link, New Folder

### Looks

No dialog. Results show as toasts and new rows in the listing.

### Behavior

Duplicate (⌘D/Ctrl+D or menu) (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useDuplicateFiles.ts:14-86@5bb883a`):

1. Group Physical files by parent folder.
2. For each group: `validate:files.copy` with destination = the parent and `on_conflict: "AutoModifyName"` (a numbered name next to the original). Error findings: toast them joined by "; " and skip the group.
3. Else dispatch `files.copy` with the same input.
4. Toast `Duplicating N item(s)` when anything was dispatched; failures toast `Could not duplicate: …`.

Make link (menu, one item) (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useMakeLink.ts:12-55@5bb883a`): symlink at `<dir>/<name> link<.ext>` pointing at the file; validate, toast errors, dispatch, toast `Linked <name>`.

New Folder (menus only; no shortcut): `files.createFolder` with `"Untitled Folder"` in the current folder, or `"New Folder"` containing the selected items (Section 5). The new folder is not selected and not put into rename.

### Source

| Part | Location |
|---|---|
| Duplicate | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useDuplicateFiles.ts:14-86@5bb883a`, keybind `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:212-215@5bb883a` |
| Make link | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useMakeLink.ts:12-55@5bb883a` |
| New Folder | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:399-445@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useEmptySpaceContextMenu.ts:38-56@5bb883a` |

### Wire ops

| Wire method | Input | Call site |
|---|---|---|
| `validate:files.copy`, then `action:files.copy.input` | `FileCopyInput { sources: {paths}, destination: parent, overwrite: false, verify_checksum: false, preserve_timestamps: true, move_files: false, copy_method: "Auto", on_conflict: "AutoModifyName" }` | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useDuplicateFiles.ts:34-56@5bb883a` (validate via `client.execute(WIRE_METHODS.libraryValidates["files.copy"])`) |
| `validate:files.link`, then `action:files.link.input` | `FileLinkInput { at: SdPath, target: SdPath, kind: "symlink" }` | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useMakeLink.ts:28-39@5bb883a` |
| `action:files.createFolder.input` | `CreateFolderInput { parent, name, items? }` | Section 5 |

### Replicate

- **R-FOP-18** [S10] ⌘D duplicates each selected file beside itself with an auto-numbered name, no dialog, after validation.
- **R-FOP-19** [S10] Make link creates `<name> link.<ext>` beside the file.
- **R-FOP-20** [S10] New Folder names "Untitled Folder" (empty) and "New Folder" (with items).

### Known gaps

- **G-FOP-14** No ⌘⇧N / Ctrl+Shift+N for New Folder. Gap.
- **G-FOP-15** New folders are not selected or renamed after creation. Gap.

### States to compare in the React app

- Select a file in `Demo Home/Documents`, ⌘D/Ctrl+D: toast "Duplicating 1 item" and the numbered copy.

## 11. Undo

### Looks

Undo dialog (`spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/UndoModal.tsx:118-176@5bb883a`): title `Undo <job label>`, icon `ArrowCounterClockwise`, width 520px, the text "Reverses what the job did, newest effect first. A file that changed since is left as it is.", a step list (max 200 lines plus "and N more", `max-h-48`, `text-[11px]`), `PreflightPanel`, failure box, "Browse the result", CTA `Reverse N effect(s)` or `Undo`.

Job list rows show a 16px undo button (`ArrowCounterClockwise` 10px) for jobs that can be undone (`spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/components/UndoButton.tsx:15-31@5bb883a`).

### Behavior

1. ⌘Z / Ctrl+Z (explorer scope, always enabled, not in text fields): fetch the job list, keep jobs that `canUndo` (status completed, failed or cancelled, and `journal.reversible > 0`) and whose name is not `undo`, sort by `completed_at` descending, take the first (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:217-231@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/components/UndoButton.tsx:7-12@5bb883a`).
2. No candidate: toast info "Nothing to undo".
3. Otherwise open the undo dialog with `{ job: id, label: getJobDisplayName(job) }`.
4. The dialog validates and previews `files.undo`; Enter confirms (not in an `INPUT`); success toast `Undoing <label>` (`spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/UndoModal.tsx:45-99@5bb883a`).
5. There is no redo. ⌘⇧Z does not match the undo keybind (exact modifiers), so it does nothing.
6. Other entry points: the job list undo button, and the trash view (restores one item with `effects: [sequence]`) (`spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/FileOperationModal.README.md:134-147@5bb883a`).

### Source

| Part | Location |
|---|---|
| Keybind handler | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:217-231@5bb883a` |
| `canUndo` | `spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/components/UndoButton.tsx:7-12@5bb883a` |
| Dialog | `spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/UndoModal.tsx:22-177@5bb883a` |
| Job labels | `spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/types.ts:23@5bb883a` onward |

### Wire ops

| Wire method | Input | UI reads | Call site |
|---|---|---|---|
| `query:jobs.list` | `JobListInput { status: null }` | `jobs[]`: `id`, `name`, `status`, `completed_at`, `journal.reversible`, `action_context` (for the label) | `client.execute(WIRE_METHODS.libraryQueries["jobs.list"])` at `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:219-222@5bb883a` |
| `validate:files.undo`, `preview:files.undo`, `action:files.undo.input` | `FileUndoInput { job: string, effects?: number[] | null }` | findings; `FsPlan.changes[].change.type` (`move`, `delete`, `replace`, `set_attributes`) rendered as sentences | `spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/UndoModal.tsx:55-57@5bb883a` |

### Replicate

- **R-FOP-21** [S11] ⌘Z/Ctrl+Z finds the most recently completed reversible job (not an undo job) and opens the undo dialog; toast "Nothing to undo" otherwise.
- **R-FOP-22** [S11] Undo dialog lists reverse steps as sentences ("X goes back to Y", "X goes to the trash", "X gets its previous bytes back", "X gets its attributes back").
- **R-FOP-23** [S11] No redo.

### Known gaps

- **G-FOP-16** The code comment says "on this device" but the query is not filtered by device. Verify with [data.md](data.md) whether `jobs.list` is already device-local.
- **G-FOP-17** Undo always confirms through a dialog; Finder undoes immediately. Product decision; keep the dialog.
- **G-FOP-18** No redo. Gap.

### States to compare in the React app

- Duplicate a file (⌘D), then ⌘Z: undo dialog with one step.
- With a fresh library and no jobs, ⌘Z: "Nothing to undo" toast.
