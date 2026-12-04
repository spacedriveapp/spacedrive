# Keyboard map

Part of the [React UI reference](README.md). Every keybind in the registry, which ones are wired, per-platform combos, navigation focus publishing, and the desktop menu bar bridge.

Replicate items are numbered `R-KEY-n` and known gaps `G-KEY-n`. Cite them in GPUI pull requests and tick the page in [PARITY.md](PARITY.md).

How to read the claims:

- "Wired" means a handler is actually registered at runtime. Several registry entries exist only as definitions and do nothing (Section 1).
- Statements marked **(static)** come from reading the code where two or more handlers interact on the same event; the code makes the outcome likely, but nobody ran it. Each is listed under States to compare or Known gaps so it can be checked in the React app.
- Platform: the React code decides "macOS vs other" from `navigator.userAgent` (contains `Mac` means macOS, `Win` means Windows, `Linux` means Linux, else `web`) at `spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/platform.ts:8-30@5bb883a`. A web build in Chrome on a Mac therefore uses the macOS combos. A web build on Linux uses the Ctrl combos.



## 1. Keybind system and full keyboard map

### Looks

Keybinds have no UI of their own. Their display strings appear as shortcut hints in context menus (Section 5) and the Tauri menu bar (Section 15). The display string format is:

- macOS: modifier glyphs concatenated with no separator, then the key: `⌘` (Cmd), `⌃` (Ctrl), `⌥` (Alt), `⇧` (Shift). Example `⌘⌥⌫`. `spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/platform.ts:82-130@5bb883a`.
- Windows/Linux: `Ctrl`, `Alt`, `Shift` joined with `+`, then `+key`. `Cmd` renders as `Ctrl`. Example `Shift+⌦`.
- Key glyphs (both platforms): ArrowUp `↑`, ArrowDown `↓`, ArrowLeft `←`, ArrowRight `→`, Backspace `⌫`, Delete `⌦`, Enter `⏎`, Escape `Esc`, Tab `⇥`, Space `Space`; any other key upper-cased (`c` becomes `C`). `spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/platform.ts:104-118@5bb883a`.

So on Windows the Delete menu item shows `⌦` and Rename shows `⏎`, glyphs rather than words.

### Behavior

The registry is a static table of keybind definitions: `id`, `label`, `combo` (either one combo, or per-platform overrides with a `default`), `scope`, and optional `preventDefault` (`spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/types.ts:44-50@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/registry.ts:1-482@5bb883a`). Scopes: `global`, `explorer`, `settings`, `mediaViewer`, `tagAssigner`, `quickPreview` (`spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/types.ts:35-41@5bb883a`).

Matching runs in one singleton listener on `window` `keydown` (bubble phase), created on the first `useKeybind` call (`spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/listener.ts:15-28@5bb883a`, `:150-158`):

1. Registered keybinds live in a `Map` keyed by keybind id, so one id has at most one handler; registering the same id again replaces it (`spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/listener.ts:16@5bb883a`, `:30-45`). Iteration order is insertion order, and a disabled keybind is unregistered, so re-enabling moves it to the end.
2. For each registered keybind, skip it unless its scope is active. `global` is always active; other scopes are active while some component has pushed them (`spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/listener.ts:65-67@5bb883a`, `:86-88`). `useKeybindScope('explorer')` is pushed by the explorer keyboard hook, which is mounted for the whole shell, not only on explorer routes (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:55@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/ShellLayout.tsx:242@5bb883a`).
3. Skip it if `ignoreWhenInputFocused` (default true) and the focused element is an `input`, `textarea`, `select` or `contenteditable="true"` (`spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/listener.ts:70@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/platform.ts:133-150@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useKeybind.ts:39@5bb883a`).
4. Match modifiers exactly. On macOS `Cmd` is `metaKey` and `Ctrl` is `ctrlKey`, and both must equal what the combo asks. On other platforms `Cmd` and `Ctrl` both mean `ctrlKey`, and any keybind fails if `metaKey` is down. `Alt` and `Shift` must equal exactly (`spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/listener.ts:90-120@5bb883a`).
5. Match the key case-insensitively against `KeyboardEvent.key`; `' '` normalizes to `space` (`spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/listener.ts:123-138@5bb883a`). Because the comparison uses `event.key`, `Shift+]` arrives as `}` on a US layout and never equals `]` **(static)**.
6. The first match wins: if `preventDefault` is set, call `preventDefault()` and `stopPropagation()`; then call the handler without awaiting it, and stop scanning (`spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/listener.ts:73-82@5bb883a`). Other `window` keydown listeners still run, because `stopPropagation` does not stop listeners on the same target.

`useKeybind(id, handler, {enabled, ignoreWhenInputFocused})` registers while `enabled` is true and unregisters on cleanup (`spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useKeybind.ts:34-94@5bb883a`). In Tauri it also calls `platform.registerKeybind(id, accelerator, handler)`, which only records the accelerator on the Rust side; the web listener still does the matching (`spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useKeybind.ts:77-83@5bb883a`, `spacedriveapp/spacedrive-interface:apps/tauri/src-tauri/src/keybinds.rs:30-45@5bb883a`).

Many other handlers listen to raw `window` `keydown` events outside the registry: the explorer's own handler (arrows in list view, Cmd/Ctrl+A, Escape, typeahead), each view's arrow handler, dialogs (Enter, Cmd+1/2/3, S/K/O), the path bar (Shift tracking), Quick Preview (Space/Escape in capture phase). All of them run on the same keydown; there is no central arbitration and no modal suppression. Section 2 and the Known gaps list the collisions.

#### Keyboard map

"Wired" = a handler is registered. Combos are the registry defaults; "Ctrl" column applies to Windows and Linux.

| Action | Keybind id | macOS | Windows / Linux | Scope | Wired, and where | Registry line |
|---|---|---|---|---|---|---|
| Open file | `explorer.openFile` | ⌘O | Ctrl+O | explorer | No. Only a hard-coded `⌘O` hint in the file menu (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:198@5bb883a`) | `spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/registry.ts:7-12@5bb883a` |
| Reveal in OS file manager | `explorer.revealInNativeExplorer` | ⌘⇧R | Ctrl+Shift+R | explorer | No. Hard-coded `⌘⇧R` hint (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:260@5bb883a`) | `spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/registry.ts:14-19@5bb883a` |
| Rename | `explorer.renameFile` | Enter | Enter | explorer | Yes, `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:155-169@5bb883a` | `spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/registry.ts:21-26@5bb883a` |
| Select all | `explorer.selectAll` | ⌘A | Ctrl+A | explorer | Registry entry unused. A raw handler accepts `metaKey || ctrlKey` + `a` on every platform: `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:275-279@5bb883a` | `spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/registry.ts:29-35@5bb883a` |
| Cut | `explorer.cut` | ⌘X | Ctrl+X | explorer | Yes, when selection > 0: `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:101-113@5bb883a` | `spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/registry.ts:38-43@5bb883a` |
| Copy | `explorer.copy` | ⌘C | Ctrl+C | explorer | Yes, when selection > 0: `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:86-98@5bb883a` | `spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/registry.ts:45-50@5bb883a` |
| Paste | `explorer.paste` | ⌘V | Ctrl+V | explorer | Yes, when clipboard holds files and a current path exists: `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:116-152@5bb883a` | `spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/registry.ts:52-57@5bb883a` |
| Duplicate | `explorer.duplicate` | ⌘D | Ctrl+D | explorer | Yes, when selection > 0 and no duplicate in flight: `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:213-215@5bb883a` | `spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/registry.ts:59-64@5bb883a` |
| Undo | `explorer.undo` | ⌘Z | Ctrl+Z | explorer | Yes, always: `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:218-231@5bb883a` | `spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/registry.ts:66-71@5bb883a` |
| Move to trash | `explorer.delete` | ⌘⌫ | Delete | explorer | Yes, when selection > 0: `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:205-207@5bb883a` | `spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/registry.ts:74-82@5bb883a` |
| Delete permanently | `explorer.permanentDelete` | ⌘⌥⌫ | Shift+Delete | explorer | Yes, when selection > 0: `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:208-210@5bb883a` | `spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/registry.ts:84-92@5bb883a` |
| Back | `explorer.navigateBack` | ⌘← | Ctrl+← | explorer | No | `spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/registry.ts:95-100@5bb883a` |
| Forward | `explorer.navigateForward` | ⌘→ | Ctrl+→ | explorer | No | `spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/registry.ts:102-107@5bb883a` |
| Enclosing folder | `explorer.navigateToParent` | ⌘↑ | Ctrl+↑ | explorer | No | `spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/registry.ts:109-114@5bb883a` |
| Toggle inspector | `explorer.toggleMetadata` | ⌘I | Ctrl+I | explorer | No | `spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/registry.ts:117-122@5bb883a` |
| Quick Preview | `explorer.toggleQuickPreview` | Space | Space | explorer (preventDefault) | Yes, only while exactly one item is selected: `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:181-189@5bb883a` | `spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/registry.ts:124-130@5bb883a` |
| Move up/down/left/right | `explorer.moveUp` ... `moveRight` | arrows | arrows | explorer | Ids unused. Arrows are handled by raw per-view handlers (Section 2) | `spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/registry.ts:133-159@5bb883a` |
| Extend selection | `explorer.extendSelectionUp` ... `Right` | ⇧+arrows | Shift+arrows | explorer | Ids unused. Only list view handles Shift+Up/Down (raw), Section 2 | `spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/registry.ts:162-188@5bb883a` |
| Enter tag mode | `explorer.enterTagMode` | T | T | explorer | Yes, while tag mode is off: `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:172-178@5bb883a` | `spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/registry.ts:191-196@5bb883a` |
| Exit tag mode | `explorer.exitTagMode` | Esc | Esc | explorer | Yes, while tag mode is on: `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/TagAssignmentMode.tsx:44@5bb883a` | `spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/registry.ts:198-203@5bb883a` |
| Toggle palette tag 1..10 | `explorer.toggleTag1` ... `toggleTag10` | 1..9, 0 | 1..9, 0 | explorer | Yes, while tag mode is on: `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/TagAssignmentMode.tsx:45-54@5bb883a` | `spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/registry.ts:205-273@5bb883a` |
| Clear selection | `explorer.clearSelection` | Esc | Esc | explorer | Registry entry unused. Raw handler: `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:282-284@5bb883a` | `spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/registry.ts:276-281@5bb883a` |
| Command palette | `global.openCommandPalette` | ⌘⇧P | Ctrl+Shift+P | global | No | `spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/registry.ts:286-292@5bb883a` |
| Settings | `global.openSettings` | ⌘, | Ctrl+, | global | No | `spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/registry.ts:294-299@5bb883a` |
| New tab | `global.newTab` | ⌘T | Ctrl+T | global (preventDefault) | Yes: `spacedriveapp/spacedrive-interface:packages/interface/src/components/TabManager/TabKeyboardHandler.tsx:14-16@5bb883a` | `spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/registry.ts:301-307@5bb883a` |
| Close tab | `global.closeTab` | ⌘W | Ctrl+W | global (preventDefault) | Yes, only while more than one tab exists: `spacedriveapp/spacedrive-interface:packages/interface/src/components/TabManager/TabKeyboardHandler.tsx:19-27@5bb883a` | `spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/registry.ts:309-315@5bb883a` |
| Next tab | `global.nextTab` | ⌘⇧] | Ctrl+Shift+] | global | Registered: `spacedriveapp/spacedrive-interface:packages/interface/src/components/TabManager/TabKeyboardHandler.tsx:30-32@5bb883a`. Likely never matches (see step 5 above) **(static)** | `spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/registry.ts:317-322@5bb883a` |
| Previous tab | `global.previousTab` | ⌘⇧[ | Ctrl+Shift+[ | global | Registered: `spacedriveapp/spacedrive-interface:packages/interface/src/components/TabManager/TabKeyboardHandler.tsx:35-37@5bb883a`. Same issue **(static)** | `spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/registry.ts:324-329@5bb883a` |
| Go to tab 1..9 | `global.selectTab1` ... `selectTab9` | ⌘1..⌘9 | Ctrl+1..Ctrl+9 | global | Yes: `spacedriveapp/spacedrive-interface:packages/interface/src/components/TabManager/TabKeyboardHandler.tsx:40-48@5bb883a` | `spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/registry.ts:331-392@5bb883a` |
| Focus search | `global.focusSearchBar` | ⌘F | Ctrl+F | global (preventDefault) | Yes, and it fires even while an input has focus: `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/ExplorerView.tsx:143-150@5bb883a` | `spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/registry.ts:394-400@5bb883a` |
| Media viewer close/next/prev | `mediaViewer.*` | Esc, →, ← | same | mediaViewer | No `useKeybind` registers them | `spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/registry.ts:404-425@5bb883a` |
| Quick Preview close | `quickPreview.close`, `closeWithSpace` | Esc, Space | same | quickPreview | No `useKeybind` registers them. Quick Preview closes through its own capture-phase handler, `spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/QuickPreviewFullscreen.tsx:82-97@5bb883a` | `spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/registry.ts:428-442@5bb883a` |

Keys handled outside the registry:

| Keys | Where | What |
|---|---|---|
| ↑ ↓ | List view: `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/ListView.tsx:109-146@5bb883a`, and the explorer handler for `viewMode === 'list'`: `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:239-272@5bb883a` | Move selection one row; Shift+↑/↓ extends (list view only). Section 2 |
| ← → ↑ ↓ | Grid: `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/GridView.tsx:242-286@5bb883a`; Media: `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:137-196@5bb883a`; Column: `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ColumnView/ColumnView.tsx:258-391@5bb883a` | Per-view navigation. Section 2 |
| ⌘A / Ctrl+A (either modifier, any platform) | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:275-279@5bb883a` | Select all files of the current directory listing |
| Esc | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:282-284@5bb883a` | Clear selection when something is selected |
| Printable characters without Cmd/Ctrl/Alt | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useTypeaheadSearch.ts:18-69@5bb883a` via `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:76-83,287@5bb883a` and `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ColumnView/ColumnView.tsx:230-235,373@5bb883a` | Typeahead select. Section 2 |
| Enter / Esc inside the inline rename field | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/InlineNameEdit.tsx:67-77@5bb883a` | Save / cancel. Section 8 |
| Enter / Esc inside the path bar editor | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:771-779@5bb883a` | Navigate / cancel. Section 12 |
| Shift (held) | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:814-829@5bb883a` | While hovering the path bar, show the URI form |
| Esc in the search field | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/ExplorerView.tsx:190-198@5bb883a` | Blur and close search |
| Enter, ⌘1/Ctrl+1, ⌘2/Ctrl+2, ⌘3/Ctrl+3, S, K, O | `spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/FileOperationModal.tsx:164-206@5bb883a` | Copy/move dialog: confirm, Copy, Move, Merge, Skip, Keep both, Overwrite. Section 6 |
| Enter | `spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/DeleteModal.tsx:120-136@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/UndoModal.tsx:89-99@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/RenameModal.tsx:133-149@5bb883a` | Confirm the dialog (ignored when the event target is an `INPUT`) |
| Space, Esc (capture phase, stopImmediatePropagation) | `spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/QuickPreviewFullscreen.tsx:82-97@5bb883a` | Close Quick Preview |

### Source

| Part | Location |
|---|---|
| Types, scopes | `spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/types.ts:1-60@5bb883a` |
| Registry | `spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/registry.ts:1-482@5bb883a` |
| Platform detection, Cmd/Ctrl normalization, display strings, input focus test | `spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/platform.ts:8-150@5bb883a` |
| Singleton web listener | `spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/listener.ts:1-166@5bb883a` |
| `useKeybind` | `spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useKeybind.ts:34-94@5bb883a` |
| `useKeybindScope` | `spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useKeybindScope.ts:26-38@5bb883a` |
| `useKeybindMeta`, `useKeybindDisplayString` | `spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useKeybindMeta.ts:39-76@5bb883a` |
| Explorer keyboard hook (mounted once per shell) | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:23-311@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/KeyboardHandler.tsx:1-9@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/ShellLayout.tsx:242@5bb883a` |
| Tab keybinds | `spacedriveapp/spacedrive-interface:packages/interface/src/components/TabManager/TabKeyboardHandler.tsx:9-51@5bb883a`, mounted at `spacedriveapp/spacedrive-interface:packages/interface/src/Shell.tsx@5bb883a` (both the Tauri and the web branch) |
| Tauri keybind bridge | `spacedriveapp/spacedrive-interface:apps/tauri/src/keybinds.ts:1-190@5bb883a`, `spacedriveapp/spacedrive-interface:apps/tauri/src-tauri/src/keybinds.rs:1-60@5bb883a` |

### Wire ops

None of its own. Handlers call the ops listed in their sections.

### Replicate

- **R-KEY-1** [S1] A single keybind registry with the ids, labels, default combos, per-platform overrides and scopes in the table above, so menu hints and handlers read one table.
- **R-KEY-2** [S1] Cmd maps to Ctrl on Windows/Linux; on those platforms any combo fails while the Super/Meta key is down.
- **R-KEY-3** [S1] Exact modifier matching: extra Shift/Alt/Ctrl means no match.
- **R-KEY-4** [S1] Keybinds skip while a text field has focus, except Focus search (⌘F/Ctrl+F), which works from inside a field.
- **R-KEY-5** [S1] Display strings: macOS glyphs concatenated (`⌘⌥⌫`), others `Ctrl+Shift+X` with glyph keys for arrows, ⌫, ⌦, ⏎, ⇥, `Esc`, `Space`.
- **R-KEY-6** [S1] Delete is ⌘⌫ on macOS and Delete on Windows/Linux; permanent delete is ⌘⌥⌫ and Shift+Delete.
- **R-KEY-7** [S1] Space opens Quick Preview only when exactly one item is selected.
- **R-KEY-8** [S1] ⌘W/Ctrl+W closes the active tab only when more than one tab is open.
- **R-KEY-9** [S1] ⌘1..⌘9 select tabs 1..9; T enters tag mode; 1..9,0 toggle palette tags in tag mode.

### Known gaps

- **G-KEY-1** Registered but dead: `explorer.openFile`, `explorer.revealInNativeExplorer`, `explorer.navigateBack/Forward/ToParent`, `explorer.toggleMetadata`, `explorer.move*`, `explorer.extendSelection*`, `explorer.selectAll` (raw instead), `explorer.clearSelection` (raw instead), `global.openCommandPalette`, `global.openSettings`, all `mediaViewer.*` and `quickPreview.*` ids. Known gap; GPUI should wire the ones a Finder user expects (back/forward/parent, open, reveal, get info) only when the product decides to, and mark the rest as unused. Do not copy dead entries as working shortcuts.
- **G-KEY-2** `global.nextTab`/`previousTab` compare `event.key` against `]`/`[` with Shift required; with Shift held most layouts report `}`/`{`, so they probably never fire **(static)**. Gap, do not replicate.
- **G-KEY-3** No modal suppression: while a dialog is open, the explorer's typeahead, arrows, Escape, Enter (rename) and the tab keybinds keep running behind it. Example: Cmd+1 inside the copy/move dialog selects "Copy" and also switches to tab 1, because both are `window` listeners (`spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/FileOperationModal.tsx:175-179@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/components/TabManager/TabKeyboardHandler.tsx:40@5bb883a`) **(static)**. Gap, do not replicate; GPUI should route keys to the topmost modal.
- **G-KEY-4** In Chrome and most browsers, ⌘T/Ctrl+T, ⌘W/Ctrl+W and ⌘N/Ctrl+N are reserved by the browser and never reach the page, so the tab shortcuts only work in the desktop app.
- **G-KEY-5** Menu hints for Open (`⌘O`) and Show in Finder (`⌘⇧R`) and Eject (`⌘E`) are hard-coded macOS strings that show on Windows/Linux too (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:198,260@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/useVolumeContextMenu.ts:123@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/useLayoutItemContextMenu.ts:105@5bb883a`). Gap.

### States to compare in the React app

- None of its own. Menu hint strings show up in the Section 5 screenshots.

## 14. Navigation focus publishing

### Looks

None.

### Behavior

Whenever the current path, the active search input or the library changes, the explorer publishes where it is looking so other windows (first the Photos app) can follow. A path-less view publishes `path: null`. Failures are logged once and not retried (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useNavigationFocus.ts:26-63@5bb883a`, mounted at `spacedriveapp/spacedrive-interface:packages/interface/src/ShellLayout.tsx:263@5bb883a`).

### Source

`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useNavigationFocus.ts:1-63@5bb883a`.

### Wire ops

| Wire method | Input | Call site |
|---|---|---|
| `action:navigation.set_focus.input` (core action) | `SetNavigationFocusInput { group: null, path: SdPath | null, search: FileSearchInput | null, library_id, origin: "spacedrive-explorer" }` | `useCoreMutation` at `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useNavigationFocus.ts:31-55@5bb883a` |

### Replicate

- **R-KEY-10** [S14] Publish navigation focus on every path, search or library change, with origin `spacedrive-explorer`; null path for views without a folder.

### Known gaps

None seen.

### States to compare in the React app

None.

## 15. Tauri desktop integration (menu bar, native menus, keybind bridge)

### Looks

macOS-style menu bar built on every platform (`spacedriveapp/spacedrive-interface:apps/tauri/src-tauri/src/main.rs:1726-1841@5bb883a`):

| Menu | Items |
|---|---|
| Spacedrive | About, separator, Hide, Hide Others, Show All, separator, Quit |
| File | Open Library... (Cmd+O, folder picker), separator, Duplicate (Cmd+D), separator, Rename (Enter), separator, Move to Trash (Cmd+Backspace). The last three start disabled |
| Edit | Undo, Redo (predefined), separator, Cut (Cmd+X), Copy (Cmd+C), Paste (predefined), Select All (predefined) |
| View | Drag Demo (Cmd+Shift+D), Spacedrop (Cmd+Shift+S) |
| Apps | one item per bundled app |

### Behavior

1. The active tab's selection enables File > Duplicate (selection > 0), Rename (exactly 1) and Move to Trash (selection > 0) through `update_menu_items` (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/SelectionContext.tsx:121-134@5bb883a`, `spacedriveapp/spacedrive-interface:apps/tauri/src/platform.ts:160-162@5bb883a`, `spacedriveapp/spacedrive-interface:apps/tauri/src-tauri/src/main.rs:864-883@5bb883a`).
2. Those three File items emit a `menu-action` event (`spacedriveapp/spacedrive-interface:apps/tauri/src-tauri/src/main.rs:2003-2008@5bb883a`). No frontend code listens to `menu-action` (`rg menu-action` finds only the emitter), so clicking them does nothing.
3. Cut/Copy emit `clipboard-action` and route as described in Section 6.
4. Whether macOS menu key equivalents (Enter, Cmd+Backspace, Cmd+D) reach the web view before the menu claims them, once those items are enabled, is not verified; if the menu claims them, Enter-to-rename, ⌘⌫ and ⌘D would do nothing in the desktop app **(static, needs a macOS check)**.
5. Context menus are native OS menus (Section 5). Keybinds are matched in JavaScript; the Rust side only records accelerators (`spacedriveapp/spacedrive-interface:apps/tauri/src-tauri/src/keybinds.rs:30-45@5bb883a`).
6. The browser context menu is suppressed for the whole document in the main window (`spacedriveapp/spacedrive-interface:apps/tauri/src/App.tsx:69-83@5bb883a`), including inside text fields.

### Source

| Part | Location |
|---|---|
| Menu bar | `spacedriveapp/spacedrive-interface:apps/tauri/src-tauri/src/main.rs:1726-1841@5bb883a` |
| Menu events | `spacedriveapp/spacedrive-interface:apps/tauri/src-tauri/src/main.rs:1843-2050@5bb883a` |
| Menu enable updates | `spacedriveapp/spacedrive-interface:apps/tauri/src-tauri/src/main.rs:864-883@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/SelectionContext.tsx:121-134@5bb883a` |
| Keybind bridge | `spacedriveapp/spacedrive-interface:apps/tauri/src/keybinds.ts:1-190@5bb883a` |
| Native context menu | `spacedriveapp/spacedrive-interface:apps/tauri/src/contextMenu.ts:1-63@5bb883a` |
| App init | `spacedriveapp/spacedrive-interface:apps/tauri/src/App.tsx:55-90@5bb883a` |

### Wire ops

None (local Tauri commands `update_menu_items`, `register_keybind`, `unregister_keybind`).

### Replicate

- **R-KEY-11** [S15] On macOS, a menu bar with the File and Edit items above, whose enabled state follows the selection.
- **R-KEY-12** [S15] Menu items must call the same actions as their shortcuts (React leaves File > Duplicate/Rename/Move to Trash unconnected; GPUI should connect them).
- **R-KEY-13** [S15] Native context menus on desktop.

### Known gaps

- **G-KEY-6** File > Duplicate, Rename, Move to Trash do nothing when clicked. Gap, do not replicate.
- **G-KEY-7** The macOS app menu items and "Cmd+…" accelerators are built on Windows and Linux too. Gap.
- **G-KEY-8** No context menu at all in text fields in the desktop app (copy/paste by right-click is impossible). Gap.
- **G-KEY-9** Possible key swallowing by enabled menu items (behavior 4). Verify on a Mac.

### States to compare in the React app

- Desktop only (not the web build): File menu with one file selected; Edit menu.
