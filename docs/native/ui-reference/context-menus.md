# Context menus

Part of the [React UI reference](README.md). How menus render on web and desktop, and every item of every menu: file, folder, multiple selection, empty space, sidebar rows, volumes, tags and tabs.

Replicate items are numbered `R-MENU-n` and known gaps `G-MENU-n`. Cite them in GPUI pull requests and tick the page in [PARITY.md](PARITY.md).

## Screenshots

Captured from the React web build against the demo library at 1280 by 800, 1x. See [README.md](README.md#screenshots) for how they were made.

| State | Dark | Light |
|---|---|---|
| Context menu on a photo | ![ctx-file, dark](shots/ctx-file--dark.webp) | ![ctx-file, light](shots/ctx-file--light.webp) |
| Context menu on a folder | ![ctx-folder, dark](shots/ctx-folder--dark.webp) | ![ctx-folder, light](shots/ctx-folder--light.webp) |
| Context menu on two selected photos | ![ctx-multi, dark](shots/ctx-multi--dark.webp) | ![ctx-multi, light](shots/ctx-multi--light.webp) |
| Right-click on empty space in list view | ![ctx-empty-list, dark](shots/ctx-empty-list--dark.webp) | ![ctx-empty-list, light](shots/ctx-empty-list--light.webp) |
| Right-click on a Places row (Places rows have no menu) | ![ctx-sidebar-place, dark](shots/ctx-sidebar-place--dark.webp) | ![ctx-sidebar-place, light](shots/ctx-sidebar-place--light.webp) |
| Volume menu on Home | ![ctx-volume, dark](shots/ctx-volume--dark.webp) | ![ctx-volume, light](shots/ctx-volume--light.webp) |

## 5. Context menus

### Looks

Web menu (`spacedriveapp/spacedrive-interface:packages/interface/src/contexts/WebContextMenuContext.tsx:53-172@5bb883a`), a Radix dropdown anchored at a 1x1 fixed span placed at the cursor:

- Panel: `bg-menu border border-menu-line rounded-lg py-1 shadow-2xl min-w-[200px] z-[100]`, `sideOffset` 2, `align="start"`, `collisionPadding` 8 (`:81-89`).
- Item: `mx-1 flex items-center gap-2 rounded-md px-2 py-1 text-sm`; colors `text-menu-ink` (default), `text-status-error` (danger), `text-menu-faint` (dull); highlighted `bg-menu-hover`; disabled `opacity-50 cursor-not-allowed` (`:146-157`).
- Icon: Phosphor, `size-4` (16px), weight `bold` (`:163`).
- Shortcut hint: right side, `text-menu-faint ml-2 text-xs` (`:165-169`).
- Separator: `bg-menu-line mx-1 my-1 h-px` (`:98-104`).
- Submenu: trigger shows `CaretRight` `size-3` bold `text-menu-faint` at the right; the sub-panel uses the same panel classes, `sideOffset` 4, `alignOffset` -4 (`:107-131`).
- Opening a menu while one is open closes the first and reopens on the next animation frame at the new point (`:33-41`).

Tauri native menu (`spacedriveapp/spacedrive-interface:apps/tauri/src/contextMenu.ts:7-51@5bb883a`): an OS menu built from the same items with text labels only. No icons, no danger color; `disabled` respected on plain items; the display string (for example `⌘C`) is passed as the accelerator; separators map to native separators. `menu.popup()` is called without a position, so it opens at the pointer. If building or showing fails, the web menu is used instead (`spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useContextMenu.ts:146-162@5bb883a`).

### Behavior

`useContextMenu({items})` (`spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useContextMenu.ts:131-173@5bb883a`):

1. On `show(event)`: `preventDefault` and `stopPropagation`.
2. Drop items whose `condition()` returns false (conditions are evaluated at open time, against the state of the last render).
3. Resolve `keybindId` into the platform display string (`:37-52`); an explicit `keybind` string wins.
4. Collapse separators: no leading, trailing or doubled separators, recursively (`:59-76`).
5. Tauri: native menu. Web: the shared web menu at `clientX/clientY`.
6. Selecting an item runs its `onClick`. Items have no `disabled` unless stated.

Target rules:

- Item (file or folder): right-click selects it alone if it was not selected (Section 2), then shows the file menu with `file` = the clicked item.
- Multi-selection: right-click on any selected item; labels switch to counts.
- Empty space: grid and list only, and only when the event target is the scroll container itself (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/GridView.tsx:54-60@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/ListView.tsx:94-100@5bb883a`). In grid the inner virtualized element covers the container, so the empty-space menu is effectively unreachable in grid **(static)**; in list it opens on the area below the last row. When no handler claims the event, the web build shows the browser's own menu, while Tauri suppresses the browser menu everywhere except context-menu windows (`spacedriveapp/spacedrive-interface:apps/tauri/src/App.tsx:69-83@5bb883a`).

#### File menu (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:154-805@5bb883a`)

Definitions used below: `targets` = the selection if the clicked item is selected, else the clicked item, minus virtual items (devices, volumes, sources) (`:134-139`). `hasVirtual` = some target is virtual (`:148-152`). `local` = `file.is_local`. `Physical` = the item has a physical `sd_path`. "count" = `selectedFiles.length` when the clicked item is selected.

Order as declared (separators collapse when neighbors are hidden):

| # | Label | Icon (Phosphor) | Hint | Shown when | Does | Op |
|---|---|---|---|---|---|---|
| 1 | Regenerate Thumbnails | ArrowClockwise | | some target is Physical | For each Physical target: `thumbs.generate { scope, recursive: kind === Directory, mode: "force" }`; toast "Thumbnail regeneration started" or "Could not regenerate thumbnails: …" | `action:thumbs.generate.input` (`:156-175`) |
| 2 | Quick Look | Eye | `Space` | always (a file was clicked) | Logs to console only; TODO stub | none (`:176-186`) |
| 3 | Open | FolderOpen | `⌘O` (hard-coded) | kind is Directory or File | Directory: navigate into it. File with Physical path: open with the default app | `files.local_path` for remote files (`:187-202`) |
| 4 | Open in New Tab | Browsers | | Directory | New tab titled with the folder name, at `/explorer?path=<json>` | none (`:203-214`) |
| 5 | Open With ▸ | ArrowSquareOut | | File, Physical, and the platform returned at least one app (Tauri only; needs every open target to be local) | Submenu of app names. Single: open the clicked file with the app. With count > 1: open all open-targets with the app | platform (`:215-235`) |
| 6 | Show in Finder | MagnifyingGlass | `⌘⇧R` (hard-coded) | local, Physical, platform can reveal (Tauri) | Reveal the clicked file in the OS file manager; toast on error. Label is "Show in Finder" on every OS | platform (`:236-266`) |
| 7 | Share / Share N items | ShareNetwork | | every open target is local and Physical, platform can share (Tauri) | OS share sheet with the local paths | platform (`:267-292`) |
| 8 | Give to an Agent… | Robot | | Directory, local, Physical, exactly one target, no virtual | Opens the Give to Agent dialog for the folder | dialog (the panel and route pages ([inspector.md](inspector.md), [quick-preview.md](quick-preview.md), [dialogs.md](dialogs.md), [routes.md](routes.md))) (`:293-309`) |
| 9 | Make a Space… / Space Settings… | Planet | | same as 8 | If a Space already uses this path: Space settings dialog; else create-Space dialog `{kind: 'folder', path, name}` | dialog (`:310-329`) |
| 10 | Add to Library | Books | | Directory, `selectedFiles.length === 1`, Physical, no virtual | Add-to-library dialog for the path | dialog (`:330-349`) |
| 11 | Footage ▸ | FilmReel | | every target is a local video or folder (`isFootageTarget`) | Submenu: one item per footage job (`FOOTAGE_JOBS`, each disabled when the capability is unavailable), separator, "Export timeline…" (Export icon, disabled without capability or folder picker) | footage actions (the panel and route pages ([inspector.md](inspector.md), [quick-preview.md](quick-preview.md), [dialogs.md](dialogs.md), [routes.md](routes.md))) (`:350-370`) |
| sep | separator | | | | | (`:371`) |
| 12 | Rename | Pencil | Enter glyph (`⏎`) | clicked item selected, count = 1, no virtual | Start inline rename | (`:372-385`), Section 8 |
| 13 | Rename N items… | Pencil | `⏎` | clicked item selected, count > 1, no virtual | Batch rename dialog for Physical targets | Section 8 (`:386-398`) |
| 14 | New Folder | FolderPlus | | current path exists | `files.createFolder { parent: currentPath, name: "Untitled Folder", items: [] }`; error toast | `action:files.createFolder.input` (`:399-417`) |
| 15 | New Folder with Items | FolderPlus | | current path exists, selection > 0, no virtual | `files.createFolder { parent: currentPath, name: "New Folder", items: targets' sd_paths }` | `action:files.createFolder.input` (`:418-445`) |
| sep | separator | | | | | (`:446`) |
| 16 | Copy / Copy N items | Copy | `⌘C`/`Ctrl+C` | no virtual | Put targets on the in-app clipboard as copy | none, Section 6 (`:447-468`) |
| 17 | Cut / Cut N items | Scissors | `⌘X`/`Ctrl+X` | no virtual | Put targets on the clipboard as cut | none (`:469-490`) |
| 18 | Paste | Copy | `⌘V`/`Ctrl+V` | clipboard holds files | Copy/move dialog into the current path (not into the clicked folder) | Section 6 (`:491-540`) |
| 19 | Merge into '<name>' | FolderSimplePlus | | clipboard holds only folders, clicked item is a folder, no virtual | Merge dialog: clipboard folders into the clicked folder; consumes them after a cut | Section 6 (`:541-565`) |
| 20 | Duplicate / Duplicate N items | Copy | `⌘D`/`Ctrl+D` | no virtual, some target Physical | Section 10 | (`:566-579`) |
| 21 | Remove tag / Remove tag from N items | Tag | | explorer is in tag mode (`mode.type === 'tag'`), no virtual | `tags.unapply { targets: {type: "File", ids}, tag_ids: [tagId] }` | `action:tags.unapply.input` (`:580-601`) |
| sep | separator | | | | | (`:602`) |
| 22 | Remove duplicates inside | Stack | | Directory, count ≤ 1, Physical, no virtual | Delete dialog, target `duplicates { scope: folder, keep: {kind: first}, min_size: null }` | Section 9 (`:603-629`) |
| 23 | Remove other copies | Stack | | File, count ≤ 1, Physical, no virtual | Delete dialog, `duplicates { scope: null, keep: {kind: these, paths: [file]} }` | Section 9 (`:630-655`) |
| 24 | Organize… | TreeStructure | | Directory, count ≤ 1, Physical, no virtual | Organize dialog for the folder | the panel and route pages ([inspector.md](inspector.md), [quick-preview.md](quick-preview.md), [dialogs.md](dialogs.md), [routes.md](routes.md)) (`:656-670`) |
| 25 | Flatten… | FolderSimple | | same as 24 | Flatten dialog | the panel and route pages ([inspector.md](inspector.md), [quick-preview.md](quick-preview.md), [dialogs.md](dialogs.md), [routes.md](routes.md)) (`:671-684`) |
| 26 | Compress… / Compress N items… | FileZip | | current path exists, no virtual | Archive dialog with Physical targets, directory = current path | the panel and route pages ([inspector.md](inspector.md), [quick-preview.md](quick-preview.md), [dialogs.md](dialogs.md), [routes.md](routes.md)) (`:685-700`) |
| 27 | Extract here… | FileArchive | | File, current path, count ≤ 1, Physical, archive name (`isArchiveName`), no virtual | Extract dialog into the current path | the panel and route pages ([inspector.md](inspector.md), [quick-preview.md](quick-preview.md), [dialogs.md](dialogs.md), [routes.md](routes.md)) (`:701-718`) |
| 28 | Attributes… | SlidersHorizontal | | no virtual | Attributes dialog for Physical targets | the panel and route pages ([inspector.md](inspector.md), [quick-preview.md](quick-preview.md), [dialogs.md](dialogs.md), [routes.md](routes.md)) (`:719-730`) |
| 29 | Make link | LinkSimple | | count ≤ 1, Physical, no virtual | Section 10 | (`:731-744`) |
| 30 | Delete what '<B>' already holds | Trash | | clipboard holds exactly one folder, clicked item is a different Physical folder, no virtual | Delete dialog with `comparison { a: clicked, b: clipboard folder, by: content, show: both, include_hidden: false }` | Section 9 (`:745-775`) |
| 31 | Delete / Delete N items (danger) | Trash | `⌘⌫` / `⌦` | no virtual | Delete dialog preset to trash for Physical targets | Section 9 (`:776-803`) |

Notes on the table:

- "count ≤ 1" uses `selectedFiles.length` even when the clicked item is not selected, but right-click selects it first, so in practice it means "one item selected".
- On a virtual item (device, volume or source card in a virtual listing) every item gated on "no virtual" or on non-virtual targets hides. What can remain: Quick Look, Open (kind File or Directory), Open in New Tab (Directory), Open With, Show in Finder and Share (when their platform conditions hold), and Paste (clipboard not empty). Virtual listings have no current path, so New Folder hides too.
- In the web build Open With, Show in Finder and Share never appear (no platform support, `spacedriveapp/spacedrive-interface:apps/web/src/platform.ts:9-41@5bb883a`), and Open on a file shows the toast "Opening files is not supported on this platform" (`spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useOpenWith.ts:55-67@5bb883a`).

#### Empty-space menu (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useEmptySpaceContextMenu.ts:16-107@5bb883a`)

| Label | Icon | Hint | Shown when | Does | Op |
|---|---|---|---|---|---|
| Regenerate Thumbnails | ArrowClockwise | | current path is Physical | `thumbs.generate { scope: currentPath, recursive: true, mode: "force" }` + toast | `action:thumbs.generate.input` (`:18-37`) |
| New Folder | FolderPlus | | current path exists | `files.createFolder { parent, name: "Untitled Folder", items: [] }`; failure uses `window.alert` | `action:files.createFolder.input` (`:38-56`) |
| Paste | Copy | `⌘V`/`Ctrl+V` | clipboard holds files | Copy/move dialog into the current path | Section 6 (`:57-105`) |

#### Other targets

| Target | Items | Source |
|---|---|---|
| Sidebar pinned/stored layout item | Open (FolderOpen, needs a route); Index Volume (Database, volume items; `volumes.index { fingerprint, scope: "Recursive" }`); separator; Show in Finder (MagnifyingGlass, `⌘⇧R`, Physical path items with reveal support); separator; Remove from Layout (Trash, danger; `layouts.delete_item { item_id }`) | `spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/useLayoutItemContextMenu.ts:45-132@5bb883a`, used at `spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:124-155@5bb883a` |
| Sidebar Space | Open (FolderOpen, when the space has a route); Give to an Agent… (Robot, when it has a path); separator; Space Settings… (GearSix) | `spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpacesSection.tsx:29-52,67@5bb883a` |
| Volume (Overview volume bar, right-click or the `DotsThree` button, local volumes only) | Add to Library (Books; untracked and mounted); Untrack Volume (EyeSlash, danger; tracked; `volumes.untrack { volume_id }`); separator; Re-index Volume (Database; mounted and tracked; `volumes.index { fingerprint, scope: "Recursive" }`); Speed Test (Gauge; mounted; `volumes.speed_test { fingerprint }`); Eject (EjectSimple, `⌘E` hint; external and mounted; `volumes.eject { fingerprint }`) | `spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/useVolumeContextMenu.ts:42-128@5bb883a`, used at `spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/VolumeBar.tsx:43,206,316-325@5bb883a` |
| Inspector sidecar row | Show in Finder (when reveal is supported) | `spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/FileInspector.tsx:1039-1064@5bb883a` |
| Sidebar Places (system folders, sources), sidebar Tags, Extensions, tabs, path bar | No context menu | `spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:449-600@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/components/TabManager/TabBar.tsx:21-56@5bb883a` |

Result handling for the volume and layout menus is console logging only; no toast on success or failure.

### Source

| Part | Location |
|---|---|
| Menu hook, filtering, separator collapse, platform dispatch | `spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useContextMenu.ts:1-173@5bb883a` |
| Web renderer | `spacedriveapp/spacedrive-interface:packages/interface/src/contexts/WebContextMenuContext.tsx:1-172@5bb883a`, provider at `spacedriveapp/spacedrive-interface:packages/interface/src/ShellLayout.tsx:259@5bb883a` |
| Tauri native renderer | `spacedriveapp/spacedrive-interface:apps/tauri/src/contextMenu.ts:1-63@5bb883a`, registered at `spacedriveapp/spacedrive-interface:apps/tauri/src/App.tsx:64@5bb883a` |
| Tauri context-menu window (unused) | `spacedriveapp/spacedrive-interface:apps/tauri/src/routes/ContextMenuWindow.tsx:1-153@5bb883a` |
| File menu | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:70-806@5bb883a` |
| Empty-space menu | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useEmptySpaceContextMenu.ts:9-108@5bb883a` |
| Sidebar, space, volume menus | see table above |

### Wire ops

| Wire method | Input | Call site |
|---|---|---|
| `action:thumbs.generate.input` | `ThumbnailGenerateInput { scope: SdPath, recursive?, mode?: "force" }` | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:87,164-168@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useEmptySpaceContextMenu.ts:12,25-29@5bb883a` |
| `action:files.createFolder.input` | `CreateFolderInput { parent, name, items? }` | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:85,405-409,427-431@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useEmptySpaceContextMenu.ts:11,44-48@5bb883a` |
| `action:tags.unapply.input` | `UnapplyTagsInput { targets: {type: "File", ids}, tag_ids }` | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:82-84,591-594@5bb883a` |
| `query:files.local_path` | `LocalPathInput { path: SdPath }`, reads `path` | `spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useOpenWith.ts:41-53@5bb883a`, used for Open/Open With on files from another device |
| `action:layouts.delete_item.input` | `{ item_id }` | `spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/useLayoutItemContextMenu.ts:42,122@5bb883a` |
| `action:volumes.index.input` | `IndexVolumeInput { fingerprint, scope: "Recursive" }` | `spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/useLayoutItemContextMenu.ts:43,72-75@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/useVolumeContextMenu.ts:37,72-75@5bb883a` |
| `action:volumes.untrack.input` | `{ volume_id }` | `spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/useVolumeContextMenu.ts:35,56-58@5bb883a` |
| `action:volumes.speed_test.input` | `{ fingerprint }`, reads `read_speed_mbps`, `write_speed_mbps` (logged) | `spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/useVolumeContextMenu.ts:36,90-92@5bb883a` |
| `action:volumes.eject.input` | `{ fingerprint }`, reads `success`, `message` (logged) | `spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/useVolumeContextMenu.ts:38,111-113@5bb883a` |

`useLibraryMutation(name)` always sends `WIRE_METHODS.libraryActions[name]`, which is `action:<name>.input` (`spacedriveapp/spacedrive-interface:packages/ts-client/src/hooks/useMutation.ts:85@5bb883a`, table at `spacedriveapp/spacedrive-interface:packages/ts-client/src/generated/types.ts:9516@5bb883a` onward).

### Replicate

- **R-MENU-1** [S5] One menu model (icon, label, hint from keybind id, variant, disabled, condition, submenu, separator) rendered natively on desktop; conditions evaluated at open time; separators collapsed.
- **R-MENU-2** [S5] Menu panel 200px min width, 16px bold Phosphor icons, right-aligned faint hint, danger items in the error color.
- **R-MENU-3** [S5] File menu items, order, labels (including count labels like "Copy 3 items"), visibility rules and actions exactly as the table in this section.
- **R-MENU-4** [S5] Paste in the file menu targets the current folder, not the right-clicked folder; Merge into '<name>' targets the right-clicked folder.
- **R-MENU-5** [S5] Empty-space menu: Regenerate Thumbnails, New Folder, Paste.
- **R-MENU-6** [S5] Sidebar pinned item menu, Space menu and Volume menu as listed.
- **R-MENU-7** [S5] Right-click selects an unselected item first.

### Known gaps

- **G-MENU-1** "Quick Look" is a dead item (logs only) while Space opens Quick Preview. Gap; GPUI should either wire it to Quick Preview or drop it, by product decision. Do not ship a dead item.
- **G-MENU-2** "Show in Finder" label on Windows/Linux, and hard-coded mac hints `⌘O`, `⌘⇧R`, `⌘E`. Gap.
- **G-MENU-3** The ⌘O and ⌘⇧R hints name shortcuts that do nothing (Section 1). Gap.
- **G-MENU-4** Empty-space menu unreachable in grid view **(static)**; empty folders in grid cannot get New Folder by right-click. Gap.
- **G-MENU-5** Empty-space New Folder reports errors with `window.alert`; the file menu uses a toast. Gap.
- **G-MENU-6** New Folder names differ: "Untitled Folder" (plain) vs "New Folder" (with items). Finder uses "untitled folder" and "New Folder With Items". Keep as is unless product changes it.
- **G-MENU-7** New Folder does not select the new folder or start renaming it. Finder does both. Gap.
- **G-MENU-8** No context menu for tabs, sidebar places, tags, sources or the path bar. Gap.
- **G-MENU-9** Grid `FileCard` is memoized with a comparator that ignores the `selectedFiles` prop, so the menu and drag data of a card that was already selected can hold an older selection. Example: select A, Cmd-click B, right-click A: the menu reads `selectedFiles` from A's last prop update ([A]) **(static)**. Column items have the same pattern. List and media rows read the selection from context and are not affected. Do not replicate.
- **G-MENU-10** Tauri native menus receive display strings such as `⌘C` as accelerators; whether Tauri parses these is unverified, and on failure the web menu appears instead. Native menus lose icons and danger color. Verify on macOS.
- **G-MENU-11** `spacedriveapp/spacedrive-interface:apps/tauri/src/routes/ContextMenuWindow.tsx@5bb883a` listens for `context-menu-data-<id>` events that nothing emits. Dead code.

### States to compare in the React app

- File menu on a single image in `Demo Home/Photos` (grid, web build).
- File menu on a folder (`Demo Home/Documents`) with the clipboard empty.
- File menu with 3 files selected (count labels).
- File menu on a folder after copying another folder (shows Merge into and Delete what '<B>' already holds).
- File menu on a `.zip` if the demo has one (Extract here…); otherwise note absent.
- Empty-space menu in list view below the last row of `Demo Home/Music`.
- Right-click on blank grid space in `Demo Home/Photos` to show what appears (expect the browser menu in web).
- Sidebar pinned item menu (pin a folder first from the path status popover, Section 12).
- Overview page volume bar `...` menu.
