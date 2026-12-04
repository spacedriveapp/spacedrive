# Open, history and path bar

Part of the [React UI reference](README.md). What double-click and Enter do per kind, when Quick Preview opens, back and forward history, the path bar and its popover, and the tab switch guard.

Replicate items are numbered `R-NAV-n` and known gaps `G-NAV-n`. Cite them in GPUI pull requests and tick the page in [PARITY.md](PARITY.md).

## Screenshots

Captured from the React web build against the demo library at 1280 by 800, 1x. See [README.md](README.md#screenshots) for how they were made.

| State | Dark | Light |
|---|---|---|
| Path bar hovered (breadcrumbs) | ![path-hover, dark](shots/path-hover--dark.webp) | ![path-hover, light](shots/path-hover--light.webp) |
| Path status popover | ![path-status, dark](shots/path-status--dark.webp) | ![path-status, light](shots/path-status--light.webp) |
| After opening a folder, pointer on Back | ![history-back, dark](shots/history-back--dark.webp) | ![history-back, light](shots/history-back--light.webp) |
| Double-click a PDF in the web build | ![open-file-toast, dark](shots/open-file-toast--dark.webp) | ![open-file-toast, light](shots/open-file-toast--light.webp) |

## 7. Open, double-click and Quick Preview rules

### Looks

Nothing specific to this section beyond the items being opened. Quick Preview visuals are the panel and route pages ([inspector.md](inspector.md), [quick-preview.md](quick-preview.md), [dialogs.md](dialogs.md), [routes.md](routes.md)).

### Behavior

Double-click, per view:

| View | Virtual item (source, volume, device) | Folder | File |
|---|---|---|---|
| Grid (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:69-86@5bb883a`) | navigate to its `sd_path` | navigate into it | Physical path: open with the default app (`openWithDefault`); otherwise nothing |
| List (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/TableRow.tsx:77-94@5bb883a`) | navigate | navigate | open with default app |
| Column (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ColumnView/Column.tsx:52-56@5bb883a`) | navigate (when Directory) | navigate: `currentPath` changes and the column stack resets to it | nothing |
| Media (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/MediaViewItem.tsx@5bb883a`) | n/a | n/a | nothing (no handler) |
| Size (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:249-261@5bb883a`) | | navigate | nothing |

Opening a file (`spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useOpenWith.ts:17-125@5bb883a`):

1. If the platform has no `openPathDefault` (web build): toast "Opening files is not supported on this platform".
2. Path on this machine: the file's own path if `is_local`, else ask the daemon for the local mount path (`files.local_path`).
3. Call the platform; map results to toasts: `file_not_found` "File not found: <path>", `app_not_found` "Application not found: <id>", `permission_denied` "Permission denied: <path>", `platform_error` "Error: <message>". Success is silent (`:107-125`).
4. Open With lists apps only when every target is a local Physical file (`:21-39`).

Enter never opens: Enter is Rename (Section 8). ⌘O/Ctrl+O and ⌘↓ are not bound. The context menu "Open" follows the same folder/file rule as double-click (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:187-202@5bb883a`).

Quick Preview:

1. Opens with Space when exactly one item is selected (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:181-189@5bb883a`), from the inspector's preview (`spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/FileInspector.tsx:210@5bb883a`), from footage timestamps (`spacedriveapp/spacedrive-interface:packages/interface/src/components/Footage/FootageSection.tsx:162,238@5bb883a`) and from content search hits (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/SearchView/ContentHits.tsx:200@5bb883a`). Double-click never opens it.
2. While open, Space and Esc close it; they are caught in the capture phase with `stopImmediatePropagation`, so nothing else sees them (`spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/QuickPreviewFullscreen.tsx:82-97@5bb883a`).
3. Arrow keys are left to the view handlers, which change the selection; `QuickPreviewSyncer` then shows the newly selected file whenever exactly one is selected (`spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/Syncer.tsx:12-27@5bb883a`). The on-screen previous/next buttons step through `currentFiles` (the view's file list) and select that file (`spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/Controller.tsx:12-73@5bb883a`).
4. While Quick Preview is open, the explorer's top bar items are not rendered (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/ExplorerView.tsx:105,258@5bb883a`).

### Source

| Part | Location |
|---|---|
| Double-click handlers | as in the table |
| Open/Open With | `spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useOpenWith.ts:17-125@5bb883a` |
| Space opens | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:181-189@5bb883a` |
| Close keys | `spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/QuickPreviewFullscreen.tsx:82-97@5bb883a` |
| Selection sync | `spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/Syncer.tsx:12-27@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/Controller.tsx:12-73@5bb883a` |

### Wire ops

| Wire method | Input | UI reads | Call site |
|---|---|---|---|
| `query:files.local_path` | `LocalPathInput { path: SdPath }` | `path` | `spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useOpenWith.ts:48-51@5bb883a` (via `client.execute`, core query) |
| `query:files.by_id` | `{ file_id }` | `File` | `spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/QuickPreviewFullscreen.tsx:64-70@5bb883a`, when the preview's file is not in the current list |

### Replicate

- **R-NAV-1** [S7] Double-click: folder navigates into it; source/volume/device items navigate; file opens in the default OS app (grid and list).
- **R-NAV-2** [S7] Enter renames; it does not open.
- **R-NAV-3** [S7] Space opens Quick Preview for exactly one selected item; Space or Esc closes it; arrows move the selection and the preview follows.
- **R-NAV-4** [S7] Open errors map to the four toasts listed; success is silent.
- **R-NAV-5** [S7] Files on another device open through the daemon's local mount path.

### Known gaps

- **G-NAV-1** Column view and media view: double-click on a file does nothing. Gap (Finder opens).
- **G-NAV-2** ⌘O / ⌘↓ do not open. Gap.
- **G-NAV-3** Column view double-click on a folder replaces the column stack with that folder as root, unlike Finder, where single selection already shows the next column and double-click opens the folder in place.

### States to compare in the React app

- Web build: double-click a PDF in `Demo Home/Documents` to capture the "Opening files is not supported on this platform" toast.
- Select one photo, press Space: Quick Preview open; press → to show the preview following the selection.

## 12. Navigation history, path bar, tab switch guard

### Looks

Back/forward: a `CircleButtonGroup` of two `CircleButton`s with Phosphor `ArrowLeft` and `ArrowRight`, each disabled when it cannot move, placed after the sidebar toggle in the top bar's left area (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/ExplorerView.tsx:278-295@5bb883a`). Top bar layout is the shell pages ([shell.md](shell.md)).

Path bar (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:709-993@5bb883a`), right of the back/forward group:

- Pill: `h-8` (32px), `rounded-full`, `px-3`, `gap-1.5`, `border border-app-line/50`, `bg-app-overlay/80`, `backdrop-blur-xl`, `cursor-text`; with focus inside, `bg-sidebar-box/30 border-sidebar-line/40` (`:860-866`).
- Leading device button: the device's icon image (Laptop fallback), 20px, `opacity-60`, `hover:opacity-100` when a device is known; tooltip `Go to <device name>` (`:868-891`).
- Width animates over 0.2 s with ease `[0.25, 1, 0.5, 1]` between four sizes (`:833-856`):

```ts
const collapsedWidth = currentDir.length * 8.5 + 70;
const breadcrumbsWidth = Math.min(
	segments.reduce((sum, seg) => sum + seg.name.length * 6.5, 0) +
		(segments.length - 1) * 16 + 70, 600);
const uriWidth = Math.min(uri.length * 7 + 70, 600);
const editWidth = Math.max(200, Math.min(editValue.length * 7 + 70, 600));
```

- Collapsed (pointer away): a read-only input showing only the current folder name, `text-xs font-medium text-sidebar-ink` (`:973-986`).
- Expanded (pointer over): breadcrumb buttons from `/` through each path component, `text-xs font-medium whitespace-nowrap`; the last is `text-sidebar-ink` and disabled; others `text-sidebar-inkDull hover:text-sidebar-ink`; between them a `CaretRight` 12px button at `opacity-50 hover:opacity-100` (`:928-971`).
- Expanded with Shift held: a read-only input with the URI `local://<device_slug><path>` (`:914-927`, `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/utils.ts:52-70@5bb883a`).
- Editing: a text input, `text-xs font-medium`, monospace in URI mode, placeholder "Enter path..." or "Enter SdPath JSON..." (`:893-913`).

Path status button (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:181-707@5bb883a`), right of the pill: a `CircleButton` whose icon shows state: `CircleDashed` while loading, spinning `SpinnerGap` while indexing, `WarningCircle` in `amber-400` when unavailable/permission denied or when an attached source is not watched, otherwise `Stack`; `text-ink-faint` when remote or missing; `text-accent` when inside a watched source store. Its popover is 360px wide, `bg-app-box`, `rounded-2xl`, opening below and left-aligned with an 8px offset; it holds the folder header, the source block with "Watching"/"Not watching" and storage chips, availability warning, volume row, an action row (Pin/Unpin or system-place House, Reindex, Open source, Add as a source, Open volume in Storage, Show details) and an optional details grid. It refetches every 1 s while open.

Virtual path bar (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/VirtualPathBar.tsx:16-57@5bb883a`), shown for virtual views instead of the path bar: same 32px pill (`border-sidebar-line/30 bg-sidebar-box/20`), device icon at 60% opacity, label = device name, "All Devices", or "Virtual View"; width animates from 150 to `min(label.length * 8.5 + 70, 400)`. Not interactive.

### Behavior

History (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/context.tsx:115-219,718-823@5bb883a`):

1. One history stack for the whole shell, not one per tab (one `ExplorerProvider` at `spacedriveapp/spacedrive-interface:packages/interface/src/ShellLayout.tsx:258@5bb883a`). Entries are targets: `{type: 'path', path: SdPath}` or `{type: 'view', view, id?, params?}`. Two targets are equal when their keys match (`path:<device_slug>:<path>` or `view:<view>:<id>`) (`:124-144`).
2. `navigateToPath` / `navigateToView`: if the target equals the current entry, nothing is added; else drop forward entries, push, keep the newest 100 (`MAX_HISTORY_SIZE`), push a router entry `/explorer?path=<encoded JSON>` or `/explorer?view=…&id=…`, and leave search and tag modes (mode returns to browse) (`:164-180,777-799`).
3. Back / Forward: move the index by one and `navigate(url, {replace: true})`, also leaving search and tag modes (`:801-823`). `canGoBack = index > 0`, `canGoForward = index < length - 1`.
4. Any URL change that parses to a target and differs from the current entry is pushed as a new entry (`SYNC`), for example sidebar links, tab switches, the browser's own back button (`:750-756`). Routes without `path` or `view` parameters (Overview, Recents, Tags, Sources, Jobs) do not enter the history.
5. Bound keys: none (Section 1). Mouse back/forward buttons and trackpad swipes are not handled.

Path bar behavior (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:709-993@5bb883a`):

1. Hover expands to breadcrumbs; leaving collapses, except while editing.
2. Click a breadcrumb (not the last) to navigate to that ancestor.
3. Click the device icon to open the device view (`navigateToView('device', id)`).
4. Click the pill background, or a `›` separator, to edit. The editor starts with the full physical path (or the URI if Shift was held while expanded) and focuses.
5. Enter: empty input exits. Path mode: navigate to `{Physical: {device_slug: same device, path}}`, adding a leading `/` if missing; no existence check here. URI mode: `JSON.parse` the text as an `SdPath`. Then exit editing (`:771-812`).
6. Esc or blur exits without navigating.
7. In column view the path bar shows the deepest open column, not the root (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/ExplorerView.tsx:108-113@5bb883a`); leaving column view navigates to that deepest column first (`:202-214`).

Tab switch guard (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/TabNavigationGuard.tsx:20-52@5bb883a`): for 50 ms after the active tab changes, if the URL does not yet equal the tab's saved path, the explorer body renders an empty `div.h-full.overflow-auto` instead of the view, so the old tab's files never flash in the new tab.

### Source

| Part | Location |
|---|---|
| History reducer, targets, URLs | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/context.tsx:115-219,467-511@5bb883a` |
| Navigate/back/forward, URL sync | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/context.tsx:718-823@5bb883a` |
| Back/forward buttons | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/ExplorerView.tsx:278-295@5bb883a` |
| Path bar | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:709-993@5bb883a` |
| Path status popover | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:181-707@5bb883a` |
| Virtual path bar | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/VirtualPathBar.tsx:1-57@5bb883a` |
| Unused breadcrumb component | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/Breadcrumb.tsx:1-74@5bb883a` |
| Tab guard | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/TabNavigationGuard.tsx:1-52@5bb883a` |
| Tab URL sync | `spacedriveapp/spacedrive-interface:packages/interface/src/components/TabManager/TabNavigationSync.tsx:79-118@5bb883a` |

### Wire ops

| Wire method | Input | UI reads | Call site |
|---|---|---|---|
| `query:devices.list` | `{ include_offline: true, include_details: false }` | `id`, `slug`, `name`, icon fields | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/context.tsx:738-742@5bb883a` |
| `query:paths.context` | `PathContextInput { path }` | `availability`, `map_state`, `watcher_state`, `watcher_root`, `source { id, name, root, attached }`, `storage { source_record, source_store, restart_cache, memory }`, `volume { name, mount_point }`, `system_place`, `canonical_path` | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:185-200@5bb883a` |
| `action:sources.track.input` | `{ path: source root, name: null }` (Reindex) | nothing | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:204-206,564-567@5bb883a` |
| `action:layouts.add_item.input` | `{ layout_id, group_id: null, item_type: { Path: { sd_path: canonical_path } } }` (Pin) | nothing | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:216,508-517@5bb883a` |
| `action:layouts.delete_item.input` | `{ item_id }` (Unpin) | nothing | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:217,504-506@5bb883a` |

### Replicate

- **R-NAV-6** [S12] One back/forward history of explorer targets, deduplicated against the current entry, capped at 100, forward entries dropped on a new navigation.
- **R-NAV-7** [S12] Navigating leaves search and tag mode.
- **R-NAV-8** [S12] Back/forward buttons disabled at the ends.
- **R-NAV-9** [S12] Path pill: collapsed shows the folder name; hover expands to clickable breadcrumbs from `/`; Shift while hovering shows the `local://` URI; click the pill to type a path; Enter goes, Esc or blur cancels; width animates 0.2 s with the formulas above.
- **R-NAV-10** [S12] Device icon at the start of the pill opens the device view.
- **R-NAV-11** [S12] Path status button and popover with the states and actions listed.
- **R-NAV-12** [S12] Column view: the path bar follows the deepest column.
- **R-NAV-13** [S12] Tab switch never flashes the previous tab's listing.

### Known gaps

- **G-NAV-4** History is shared by all tabs, so Back in one tab can return to a folder visited in another tab, and every tab switch adds an entry. Gap; GPUI should keep history per tab (Finder does).
- **G-NAV-5** Back/forward have no shortcut, and no mouse-button or swipe support. Gap.
- **G-NAV-6** URI edit mode can never succeed: it parses the edit text as JSON, but the text it starts with is a `local://` URI, so Enter silently does nothing (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:761-766,789-792@5bb883a`). Gap, do not replicate.
- **G-NAV-7** Typed paths are not validated before navigation. Gap.
- **G-NAV-8** Path bar widths come from character counts, not measured text. Replicate the visual result with real text measurement only if the shell pages ([shell.md](shell.md)) agrees.
- **G-NAV-9** No drop targets on breadcrumbs. Gap.

### States to compare in the React app

- Path pill collapsed in `Demo Home/Code/sqlite/test` (pointer away).
- Path pill expanded with breadcrumbs (hover).
- Path pill with Shift held while hovering (URI form).
- Path pill in edit mode after clicking its background.
- Path status popover open on `Demo Home`, with "Show details" expanded.
- Virtual path bar on a device view (click the device icon in the path pill).
