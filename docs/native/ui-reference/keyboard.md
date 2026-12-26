# Keyboard map

Part of the [React UI reference](README.md). Every keybind in the registry, which ones are wired, per-platform combos, navigation focus publishing, and the desktop menu bar bridge.

Replicate items are numbered `R-KEY-n` and known gaps `G-KEY-n`. Cite them in GPUI pull requests and tick the page in [PARITY.md](PARITY.md).

How to read the claims:

- "Wired" means a handler is actually registered at runtime. Several registry entries exist only as definitions and do nothing (Section 1).
- Statements marked **(static)** come from reading the code where two or more handlers interact on the same event; the code makes the outcome likely, but nobody ran it. Each is listed under States to compare or Known gaps so it can be checked in the React app.
- Platform: the React code decides "macOS vs other" from `navigator.userAgent` (contains `Mac` means macOS, `Win` means Windows, `Linux` means Linux, else `web`) at `packages/interface/src/util/keybinds/platform.ts:8-30@723724b`. A web build in Chrome on a Mac therefore uses the macOS combos. A web build on Linux uses the Ctrl combos.



## 1. Keybind system and full keyboard map

### Looks

Keybinds have no UI of their own. Their display strings appear as shortcut hints in context menus (Section 5) and the Tauri menu bar (Section 15). The display string format is:

- macOS: modifier glyphs concatenated with no separator, then the key: `⌘` (Cmd), `⌃` (Ctrl), `⌥` (Alt), `⇧` (Shift). Example `⌘⌥⌫`. `packages/interface/src/util/keybinds/platform.ts:82-130@723724b`.
- Windows/Linux: `Ctrl`, `Alt`, `Shift` joined with `+`, then `+key`. `Cmd` renders as `Ctrl`. Example `Shift+⌦`.
- Key glyphs (both platforms): ArrowUp `↑`, ArrowDown `↓`, ArrowLeft `←`, ArrowRight `→`, Backspace `⌫`, Delete `⌦`, Enter `⏎`, Escape `Esc`, Tab `⇥`, Space `Space`; any other key upper-cased (`c` becomes `C`). `packages/interface/src/util/keybinds/platform.ts:104-118@723724b`.

So on Windows the Delete menu item shows `⌦` and Rename shows `⏎`, glyphs rather than words.

### Behavior

The registry is a static table of keybind definitions: `id`, `label`, `combo` (either one combo, or per-platform overrides with a `default`), `scope`, and optional `preventDefault` (`packages/interface/src/util/keybinds/types.ts:44-50@723724b`, `packages/interface/src/util/keybinds/registry.ts:1-482@723724b`). Scopes: `global`, `explorer`, `settings`, `mediaViewer`, `tagAssigner`, `quickPreview` (`packages/interface/src/util/keybinds/types.ts:35-41@723724b`).

Matching runs in one singleton listener on `window` `keydown` (bubble phase), created on the first `useKeybind` call (`packages/interface/src/util/keybinds/listener.ts:15-28@723724b`, `:150-158`):

1. Registered keybinds live in a `Map` keyed by keybind id, so one id has at most one handler; registering the same id again replaces it (`packages/interface/src/util/keybinds/listener.ts:16@723724b`, `:30-45`). Iteration order is insertion order, and a disabled keybind is unregistered, so re-enabling moves it to the end.
2. For each registered keybind, skip it unless its scope is active. `global` is always active; other scopes are active while some component has pushed them (`packages/interface/src/util/keybinds/listener.ts:65-67@723724b`, `:86-88`). `useKeybindScope('explorer')` is pushed by the explorer keyboard hook, which is mounted for the whole shell, not only on explorer routes (`packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:55@723724b`, `packages/interface/src/ShellLayout.tsx:242@723724b`).
3. Skip it if `ignoreWhenInputFocused` (default true) and the focused element is an `input`, `textarea`, `select` or `contenteditable="true"` (`packages/interface/src/util/keybinds/listener.ts:70@723724b`, `packages/interface/src/util/keybinds/platform.ts:133-150@723724b`, `packages/interface/src/hooks/useKeybind.ts:39@723724b`).
4. Match modifiers exactly. On macOS `Cmd` is `metaKey` and `Ctrl` is `ctrlKey`, and both must equal what the combo asks. On other platforms `Cmd` and `Ctrl` both mean `ctrlKey`, and any keybind fails if `metaKey` is down. `Alt` and `Shift` must equal exactly (`packages/interface/src/util/keybinds/listener.ts:90-120@723724b`).
5. Match the key case-insensitively against `KeyboardEvent.key`; `' '` normalizes to `space` (`packages/interface/src/util/keybinds/listener.ts:123-138@723724b`). Because the comparison uses `event.key`, `Shift+]` arrives as `}` on a US layout and never equals `]` **(static)**.
6. The first match wins: if `preventDefault` is set, call `preventDefault()` and `stopPropagation()`; then call the handler without awaiting it, and stop scanning (`packages/interface/src/util/keybinds/listener.ts:73-82@723724b`). Other `window` keydown listeners still run, because `stopPropagation` does not stop listeners on the same target.

`useKeybind(id, handler, {enabled, ignoreWhenInputFocused})` registers while `enabled` is true and unregisters on cleanup (`packages/interface/src/hooks/useKeybind.ts:34-94@723724b`). In Tauri it also calls `platform.registerKeybind(id, accelerator, handler)`, which only records the accelerator on the Rust side; the web listener still does the matching (`packages/interface/src/hooks/useKeybind.ts:77-83@723724b`, `apps/tauri/src-tauri/src/keybinds.rs:30-45@723724b`).

Many other handlers listen to raw `window` `keydown` events outside the registry: the explorer's own handler (arrows in list view, Cmd/Ctrl+A, Escape, typeahead), each view's arrow handler, dialogs (Enter, Cmd+1/2/3, S/K/O), the path bar (Shift tracking), Quick Preview (Space/Escape in capture phase). All of them run on the same keydown; there is no central arbitration and no modal suppression. Section 2 and the Known gaps list the collisions.

#### Keyboard map

"Wired" = a handler is registered. Combos are the registry defaults; "Ctrl" column applies to Windows and Linux.

| Action | Keybind id | macOS | Windows / Linux | Scope | Wired, and where | Registry line |
|---|---|---|---|---|---|---|
| Open file | `explorer.openFile` | ⌘O | Ctrl+O | explorer | No. Only a hard-coded `⌘O` hint in the file menu (`packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:198@723724b`) | `packages/interface/src/util/keybinds/registry.ts:7-12@723724b` |
| Reveal in OS file manager | `explorer.revealInNativeExplorer` | ⌘⇧R | Ctrl+Shift+R | explorer | No. Hard-coded `⌘⇧R` hint (`packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:260@723724b`) | `packages/interface/src/util/keybinds/registry.ts:14-19@723724b` |
| Rename | `explorer.renameFile` | Enter | Enter | explorer | Yes, `packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:155-169@723724b` | `packages/interface/src/util/keybinds/registry.ts:21-26@723724b` |
| Select all | `explorer.selectAll` | ⌘A | Ctrl+A | explorer | Registry entry unused. A raw handler accepts `metaKey \|\| ctrlKey` + `a` on every platform: `packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:275-279@723724b` | `packages/interface/src/util/keybinds/registry.ts:29-35@723724b` |
| Cut | `explorer.cut` | ⌘X | Ctrl+X | explorer | Yes, when selection > 0: `packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:101-113@723724b` | `packages/interface/src/util/keybinds/registry.ts:38-43@723724b` |
| Copy | `explorer.copy` | ⌘C | Ctrl+C | explorer | Yes, when selection > 0: `packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:86-98@723724b` | `packages/interface/src/util/keybinds/registry.ts:45-50@723724b` |
| Paste | `explorer.paste` | ⌘V | Ctrl+V | explorer | Yes, when clipboard holds files and a current path exists: `packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:116-152@723724b` | `packages/interface/src/util/keybinds/registry.ts:52-57@723724b` |
| Duplicate | `explorer.duplicate` | ⌘D | Ctrl+D | explorer | Yes, when selection > 0 and no duplicate in flight: `packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:213-215@723724b` | `packages/interface/src/util/keybinds/registry.ts:59-64@723724b` |
| Undo | `explorer.undo` | ⌘Z | Ctrl+Z | explorer | Yes, always: `packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:218-231@723724b` | `packages/interface/src/util/keybinds/registry.ts:66-71@723724b` |
| Move to trash | `explorer.delete` | ⌘⌫ | Delete | explorer | Yes, when selection > 0: `packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:205-207@723724b` | `packages/interface/src/util/keybinds/registry.ts:74-82@723724b` |
| Delete permanently | `explorer.permanentDelete` | ⌘⌥⌫ | Shift+Delete | explorer | Yes, when selection > 0: `packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:208-210@723724b` | `packages/interface/src/util/keybinds/registry.ts:84-92@723724b` |
| Back | `explorer.navigateBack` | ⌘← | Ctrl+← | explorer | No | `packages/interface/src/util/keybinds/registry.ts:95-100@723724b` |
| Forward | `explorer.navigateForward` | ⌘→ | Ctrl+→ | explorer | No | `packages/interface/src/util/keybinds/registry.ts:102-107@723724b` |
| Enclosing folder | `explorer.navigateToParent` | ⌘↑ | Ctrl+↑ | explorer | No | `packages/interface/src/util/keybinds/registry.ts:109-114@723724b` |
| Toggle inspector | `explorer.toggleMetadata` | ⌘I | Ctrl+I | explorer | No | `packages/interface/src/util/keybinds/registry.ts:117-122@723724b` |
| Quick Preview | `explorer.toggleQuickPreview` | Space | Space | explorer (preventDefault) | Yes, only while exactly one item is selected: `packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:181-189@723724b` | `packages/interface/src/util/keybinds/registry.ts:124-130@723724b` |
| Move up/down/left/right | `explorer.moveUp` ... `moveRight` | arrows | arrows | explorer | Ids unused. Arrows are handled by raw per-view handlers (Section 2) | `packages/interface/src/util/keybinds/registry.ts:133-159@723724b` |
| Extend selection | `explorer.extendSelectionUp` ... `Right` | ⇧+arrows | Shift+arrows | explorer | Ids unused. Only list view handles Shift+Up/Down (raw), Section 2 | `packages/interface/src/util/keybinds/registry.ts:162-188@723724b` |
| Enter tag mode | `explorer.enterTagMode` | T | T | explorer | Yes, while tag mode is off: `packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:172-178@723724b` | `packages/interface/src/util/keybinds/registry.ts:191-196@723724b` |
| Exit tag mode | `explorer.exitTagMode` | Esc | Esc | explorer | Yes, while tag mode is on: `packages/interface/src/routes/explorer/TagAssignmentMode.tsx:44@723724b` | `packages/interface/src/util/keybinds/registry.ts:198-203@723724b` |
| Toggle palette tag 1..10 | `explorer.toggleTag1` ... `toggleTag10` | 1..9, 0 | 1..9, 0 | explorer | Yes, while tag mode is on: `packages/interface/src/routes/explorer/TagAssignmentMode.tsx:45-54@723724b` | `packages/interface/src/util/keybinds/registry.ts:205-273@723724b` |
| Clear selection | `explorer.clearSelection` | Esc | Esc | explorer | Registry entry unused. Raw handler: `packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:282-284@723724b` | `packages/interface/src/util/keybinds/registry.ts:276-281@723724b` |
| Command palette | `global.openCommandPalette` | ⌘⇧P | Ctrl+Shift+P | global | No | `packages/interface/src/util/keybinds/registry.ts:286-292@723724b` |
| Settings | `global.openSettings` | ⌘, | Ctrl+, | global | No | `packages/interface/src/util/keybinds/registry.ts:294-299@723724b` |
| New tab | `global.newTab` | ⌘T | Ctrl+T | global (preventDefault) | Yes: `packages/interface/src/components/TabManager/TabKeyboardHandler.tsx:14-16@723724b` | `packages/interface/src/util/keybinds/registry.ts:301-307@723724b` |
| Close tab | `global.closeTab` | ⌘W | Ctrl+W | global (preventDefault) | Yes, only while more than one tab exists: `packages/interface/src/components/TabManager/TabKeyboardHandler.tsx:19-27@723724b` | `packages/interface/src/util/keybinds/registry.ts:309-315@723724b` |
| Next tab | `global.nextTab` | ⌘⇧] | Ctrl+Shift+] | global | Registered: `packages/interface/src/components/TabManager/TabKeyboardHandler.tsx:30-32@723724b`. Likely never matches (see step 5 above) **(static)** | `packages/interface/src/util/keybinds/registry.ts:317-322@723724b` |
| Previous tab | `global.previousTab` | ⌘⇧[ | Ctrl+Shift+[ | global | Registered: `packages/interface/src/components/TabManager/TabKeyboardHandler.tsx:35-37@723724b`. Same issue **(static)** | `packages/interface/src/util/keybinds/registry.ts:324-329@723724b` |
| Go to tab 1..9 | `global.selectTab1` ... `selectTab9` | ⌘1..⌘9 | Ctrl+1..Ctrl+9 | global | Yes: `packages/interface/src/components/TabManager/TabKeyboardHandler.tsx:40-48@723724b` | `packages/interface/src/util/keybinds/registry.ts:331-392@723724b` |
| Focus search | `global.focusSearchBar` | ⌘F | Ctrl+F | global (preventDefault) | Yes, and it fires even while an input has focus: `packages/interface/src/routes/explorer/ExplorerView.tsx:143-150@723724b` | `packages/interface/src/util/keybinds/registry.ts:394-400@723724b` |
| Media viewer close/next/prev | `mediaViewer.*` | Esc, →, ← | same | mediaViewer | No `useKeybind` registers them | `packages/interface/src/util/keybinds/registry.ts:404-425@723724b` |
| Quick Preview close | `quickPreview.close`, `closeWithSpace` | Esc, Space | same | quickPreview | No `useKeybind` registers them. Quick Preview closes through its own capture-phase handler, `packages/interface/src/components/QuickPreview/QuickPreviewFullscreen.tsx:82-97@723724b` | `packages/interface/src/util/keybinds/registry.ts:428-442@723724b` |

Keys handled outside the registry:

| Keys | Where | What |
|---|---|---|
| ↑ ↓ | List view: `packages/interface/src/routes/explorer/views/ListView/ListView.tsx:109-146@723724b`, and the explorer handler for `viewMode === 'list'`: `packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:239-272@723724b` | Move selection one row; Shift+↑/↓ extends (list view only). Section 2 |
| ← → ↑ ↓ | Grid: `packages/interface/src/routes/explorer/views/GridView/GridView.tsx:242-286@723724b`; Media: `packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:137-196@723724b`; Column: `packages/interface/src/routes/explorer/views/ColumnView/ColumnView.tsx:258-391@723724b` | Per-view navigation. Section 2 |
| ⌘A / Ctrl+A (either modifier, any platform) | `packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:275-279@723724b` | Select all files of the current directory listing |
| Esc | `packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:282-284@723724b` | Clear selection when something is selected |
| Printable characters without Cmd/Ctrl/Alt | `packages/interface/src/routes/explorer/hooks/useTypeaheadSearch.ts:18-69@723724b` via `packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:76-83,287@723724b` and `packages/interface/src/routes/explorer/views/ColumnView/ColumnView.tsx:230-235,373@723724b` | Typeahead select. Section 2 |
| Enter / Esc inside the inline rename field | `packages/interface/src/routes/explorer/components/InlineNameEdit.tsx:67-77@723724b` | Save / cancel. Section 8 |
| Enter / Esc inside the path bar editor | `packages/interface/src/routes/explorer/components/PathBar.tsx:771-779@723724b` | Navigate / cancel. Section 12 |
| Shift (held) | `packages/interface/src/routes/explorer/components/PathBar.tsx:814-829@723724b` | While hovering the path bar, show the URI form |
| Esc in the search field | `packages/interface/src/routes/explorer/ExplorerView.tsx:190-198@723724b` | Blur and close search |
| Enter, ⌘1/Ctrl+1, ⌘2/Ctrl+2, ⌘3/Ctrl+3, S, K, O | `packages/interface/src/components/modals/FileOperationModal.tsx:164-206@723724b` | Copy/move dialog: confirm, Copy, Move, Merge, Skip, Keep both, Overwrite. Section 6 |
| Enter | `packages/interface/src/components/modals/DeleteModal.tsx:120-136@723724b`, `packages/interface/src/components/modals/UndoModal.tsx:89-99@723724b`, `packages/interface/src/components/modals/RenameModal.tsx:133-149@723724b` | Confirm the dialog (ignored when the event target is an `INPUT`) |
| Space, Esc (capture phase, stopImmediatePropagation) | `packages/interface/src/components/QuickPreview/QuickPreviewFullscreen.tsx:82-97@723724b` | Close Quick Preview |

### Source

| Part | Location |
|---|---|
| Types, scopes | `packages/interface/src/util/keybinds/types.ts:1-60@723724b` |
| Registry | `packages/interface/src/util/keybinds/registry.ts:1-482@723724b` |
| Platform detection, Cmd/Ctrl normalization, display strings, input focus test | `packages/interface/src/util/keybinds/platform.ts:8-150@723724b` |
| Singleton web listener | `packages/interface/src/util/keybinds/listener.ts:1-166@723724b` |
| `useKeybind` | `packages/interface/src/hooks/useKeybind.ts:34-94@723724b` |
| `useKeybindScope` | `packages/interface/src/hooks/useKeybindScope.ts:26-38@723724b` |
| `useKeybindMeta`, `useKeybindDisplayString` | `packages/interface/src/hooks/useKeybindMeta.ts:39-76@723724b` |
| Explorer keyboard hook (mounted once per shell) | `packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:23-311@723724b`, `packages/interface/src/routes/explorer/KeyboardHandler.tsx:1-9@723724b`, `packages/interface/src/ShellLayout.tsx:242@723724b` |
| Tab keybinds | `packages/interface/src/components/TabManager/TabKeyboardHandler.tsx:9-51@723724b`, mounted at `packages/interface/src/Shell.tsx@723724b` (both the Tauri and the web branch) |
| Tauri keybind bridge | `apps/tauri/src/keybinds.ts:1-190@723724b`, `apps/tauri/src-tauri/src/keybinds.rs:1-60@723724b` |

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
- **G-KEY-3** No modal suppression: while a dialog is open, the explorer's typeahead, arrows, Escape, Enter (rename) and the tab keybinds keep running behind it. Example: Cmd+1 inside the copy/move dialog selects "Copy" and also switches to tab 1, because both are `window` listeners (`packages/interface/src/components/modals/FileOperationModal.tsx:175-179@723724b`, `packages/interface/src/components/TabManager/TabKeyboardHandler.tsx:40@723724b`) **(static)**. Gap, do not replicate; GPUI should route keys to the topmost modal.
- **G-KEY-4** In Chrome and most browsers, ⌘T/Ctrl+T, ⌘W/Ctrl+W and ⌘N/Ctrl+N are reserved by the browser and never reach the page, so the tab shortcuts only work in the desktop app.
- **G-KEY-5** Menu hints for Open (`⌘O`) and Show in Finder (`⌘⇧R`) and Eject (`⌘E`) are hard-coded macOS strings that show on Windows/Linux too (`packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:198,260@723724b`, `packages/interface/src/components/Sidebar/hooks/useVolumeContextMenu.ts:123@723724b`, `packages/interface/src/components/Sidebar/hooks/useLayoutItemContextMenu.ts:105@723724b`). Gap.

### States to compare in the React app

- None of its own. Menu hint strings show up in the Section 5 screenshots.

## 14. Navigation focus publishing

### Looks

None.

### Behavior

Whenever the current path, the active search input or the library changes, the explorer publishes where it is looking so other windows (first the Photos app) can follow. A path-less view publishes `path: null`. Failures are logged once and not retried (`packages/interface/src/routes/explorer/hooks/useNavigationFocus.ts:26-63@723724b`, mounted at `packages/interface/src/ShellLayout.tsx:263@723724b`).

### Source

`packages/interface/src/routes/explorer/hooks/useNavigationFocus.ts:1-63@723724b`.

### Wire ops

| Wire method | Input | Call site |
|---|---|---|
| `action:navigation.set_focus.input` (core action) | `SetNavigationFocusInput { group: null, path: SdPath \| null, search: FileSearchInput \| null, library_id, origin: "spacedrive-explorer" }` | `useCoreMutation` at `packages/interface/src/routes/explorer/hooks/useNavigationFocus.ts:31-55@723724b` |

### Replicate

- **R-KEY-10** [S14] Publish navigation focus on every path, search or library change, with origin `spacedrive-explorer`; null path for views without a folder.

### Known gaps

None seen.

### States to compare in the React app

None.

## 15. Tauri desktop integration (menu bar, native menus, keybind bridge)

### Looks

macOS-style menu bar built on every platform (`apps/tauri/src-tauri/src/main.rs:1726-1841@723724b`):

| Menu | Items |
|---|---|
| Spacedrive | About, separator, Hide, Hide Others, Show All, separator, Quit |
| File | Open Library... (Cmd+O, folder picker), separator, Duplicate (Cmd+D), separator, Rename (Enter), separator, Move to Trash (Cmd+Backspace). The last three start disabled |
| Edit | Undo, Redo (predefined), separator, Cut (Cmd+X), Copy (Cmd+C), Paste (predefined), Select All (predefined) |
| View | Drag Demo (Cmd+Shift+D), Spacedrop (Cmd+Shift+S) |
| Apps | one item per bundled app |

### Behavior

1. The active tab's selection enables File > Duplicate (selection > 0), Rename (exactly 1) and Move to Trash (selection > 0) through `update_menu_items` (`packages/interface/src/routes/explorer/SelectionContext.tsx:121-134@723724b`, `apps/tauri/src/platform.ts:160-162@723724b`, `apps/tauri/src-tauri/src/main.rs:864-883@723724b`).
2. Those three File items emit a `menu-action` event (`apps/tauri/src-tauri/src/main.rs:2003-2008@723724b`). No frontend code listens to `menu-action` (`rg menu-action` finds only the emitter), so clicking them does nothing.
3. Cut/Copy emit `clipboard-action` and route as described in Section 6.
4. Whether macOS menu key equivalents (Enter, Cmd+Backspace, Cmd+D) reach the web view before the menu claims them, once those items are enabled, is not verified; if the menu claims them, Enter-to-rename, ⌘⌫ and ⌘D would do nothing in the desktop app **(static, needs a macOS check)**.
5. Context menus are native OS menus (Section 5). Keybinds are matched in JavaScript; the Rust side only records accelerators (`apps/tauri/src-tauri/src/keybinds.rs:30-45@723724b`).
6. The browser context menu is suppressed for the whole document in the main window (`apps/tauri/src/App.tsx:69-83@723724b`), including inside text fields.

### Source

| Part | Location |
|---|---|
| Menu bar | `apps/tauri/src-tauri/src/main.rs:1726-1841@723724b` |
| Menu events | `apps/tauri/src-tauri/src/main.rs:1843-2050@723724b` |
| Menu enable updates | `apps/tauri/src-tauri/src/main.rs:864-883@723724b`, `packages/interface/src/routes/explorer/SelectionContext.tsx:121-134@723724b` |
| Keybind bridge | `apps/tauri/src/keybinds.ts:1-190@723724b` |
| Native context menu | `apps/tauri/src/contextMenu.ts:1-63@723724b` |
| App init | `apps/tauri/src/App.tsx:55-90@723724b` |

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
