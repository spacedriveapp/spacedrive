# Explorer frame, view state and menus

Part of the [React UI reference](README.md). Start here for the explorer. The frame around every view, view state and where it persists, where listings come from and how they sort, and the Views, View Settings and Sort menus. Read this before any view page.

Replicate items are numbered `R-EXP-n` and known gaps `G-EXP-n`. Cite them in GPUI pull requests and tick the page in [PARITY.md](PARITY.md).

## Screenshots

Captured from the React web build against the demo library at 1280 by 800, 1x. See [README.md](README.md#screenshots) for how they were made.

| State | Dark | Light |
|---|---|---|
| Grid view of the Demo Home source root, nothing selected | ![grid-root, dark](shots/grid-root--dark.webp) | ![grid-root, light](shots/grid-root--light.webp) |
| Views menu open | ![menu-views, dark](shots/menu-views--dark.webp) | ![menu-views, light](shots/menu-views--light.webp) |
| View Settings popover in grid view | ![menu-view-settings, dark](shots/menu-view-settings--dark.webp) | ![menu-view-settings, light](shots/menu-view-settings--light.webp) |
| View Settings popover in list view | ![list-view-settings, dark](shots/list-view-settings--dark.webp) | ![list-view-settings, light](shots/list-view-settings--light.webp) |
| View Settings popover in media view | ![media-view-settings, dark](shots/media-view-settings--dark.webp) | ![media-view-settings, light](shots/media-view-settings--light.webp) |
| Empty folder | ![grid-empty-folder, dark](shots/grid-empty-folder--dark.webp) | ![grid-empty-folder, light](shots/grid-empty-folder--light.webp) |

## Conventions used in this document

Tailwind classes are resolved with the Spacedrive token scale, which overrides some Tailwind defaults. The values that matter here come from `@spacedrive/tokens@0.2.3:src/css/theme.css:1-89`:

| Token / class | Value (dark, default theme) | Light theme (`@spacedrive/tokens@0.2.3:src/css/themes/light.css`) |
|---|---|---|
| `text-xs` | 12px, line height 16px | same |
| `text-sm` | 0.8rem = 12.8px, line height 1.4286 (about 18.3px) | same |
| `text-xl` | 20px | same |
| `text-2xl` | 24px | same |
| `text-[10px]`, `text-[11px]` | literal | same |
| `rounded` | 4px (Tailwind default) | same |
| `rounded-md` | 6px (`--radius-md`) | same |
| `rounded-lg` | 8px (`--radius-lg`) | same |
| `accent` | hsl(208 100% 57%) | same |
| `ink` / `ink-dull` / `ink-faint` | hsl(235 35% 92%) / hsl(235 10% 70%) / hsl(235 10% 55%) | hsl(235 5% 25%) / 40% / 60% |
| `app` | hsl(235 15% 13%) | hsl(235 5% 100%) |
| `app-box` | hsl(235 15% 18%) | hsl(235 5% 98%) |
| `app-dark-box` | hsl(235 15% 15%) | hsl(235 5% 97%) |
| `app-line` | hsl(235 15% 23%) | hsl(235 5% 90%) |
| `app-hover` | hsl(235 15% 19%) | hsl(235 5% 97%) |
| `app-selected` | hsl(235 15% 24%) | hsl(235 5% 93%) |

Default Tailwind transition: 150ms, `cubic-bezier(0.4, 0, 0.2, 1)` (`--default-transition-duration: .15s` in the built CSS).

Built CSS caveat (important for "what the user actually sees"). The token theme starts with `--color-*: initial` (`@spacedrive/tokens@0.2.3:src/css/theme.css:3`), which deletes Tailwind's default palette. A local web build present at `apps/web/dist/assets/index-CNG31lXF.css` (untracked build output, built 2026-12-04 18:35 UTC, not committed) contains no rules for any of these classes used in this area: `bg-app-darkBox`, `bg-app-darkBox/50`, `bg-app-darkBox/95`, `text-sidebar-inkDull`, `text-sidebar-inkFaint`, anything with `red-500`, `amber-500`, `purple-500`, `pink-500`, `green-500`, `orange-500`. The camelCase names do not match the kebab-case tokens (`app-dark-box`, `sidebar-ink-dull`). Where this document says "(no CSS)", the class renders nothing. [visual-system.md](visual-system.md) should confirm against a fresh build.

Scrollbars are hidden everywhere (`packages/interface/src/styles.css:29-38@723724b`), so no view draws a scrollbar.


## Findings at a glance

1. Thumbnails in the explorer come from the daemon's hot tier only (one tile size, about 256px), requested in per-frame batches with `action:thumbs.request.input`. Sidecar thumbnails are not used by any view. The web build has no local fallback, so non-media files always show kind icons (section 5).
2. Kind icons always use the dark icon set, also in the light theme (section 5).
3. Display names are `stem + "." + lowercased extension`, one line, end ellipsis, in every view. No middle truncation, no two-line names (section 5).
4. Hidden files are never listed: `include_hidden: false` is hard-coded and there is no toggle (section 3).
5. There is no sort direction control; each sort field has one daemon-defined direction. Search always sends `Desc` (section 3).
6. View mode is remembered per folder and a folder without saved preferences opens in grid. Sort is effectively per tab because the per-path sort store is loaded into a field nothing reads (section 2).
7. Several classes have no CSS in the current build: list zebra stripes, drop-error rings, plan badge warning tones, scrubber backdrop, menu label colors (Conventions).
8. Grid rows have a fixed pitch of gridSize + gap + 4 while cards can be taller, so small grid sizes likely overlap rows (section 6).
9. Media view tiles cannot be opened by double-click, dragged, or marquee-selected; column view does not distinguish ancestors from the selection; rename cancels on blur (sections 8, 9, 13).
10. The view menu shows Cmd+1 to Cmd+6 hints, but those keys switch tabs (section 4).

## 1. Explorer frame and view switch

### Looks

- The explorer content is one column: `relative flex h-full w-full flex-col overflow-hidden pt-1.5` (6px top padding). Background `bg-app/80` (app color at 80% alpha) for every view except size, which uses `bg-transparent` (`packages/interface/src/routes/explorer/ExplorerView.tsx:419-424@723724b`).
- Stack order inside the frame, top to bottom: the search filter bar when search is open (the shell pages ([shell.md](shell.md))), `PlanPreviewBanner`, `AwaitingPermissionBanner` (not in search mode), then the view area `flex-1` with `overflow-auto` (size view: `overflow-visible`) (`packages/interface/src/routes/explorer/ExplorerView.tsx:425-435@723724b`).
- Top bar items the explorer contributes (rendered through `TopBarPortal`, hidden while Quick Preview is open): left side Sidebar toggle, Back/Forward pair, PathBar or VirtualPathBar; right side Search field, Tags toggle, Views menu, View Settings, Sort, Inspector toggle (`packages/interface/src/routes/explorer/ExplorerView.tsx:258-417@723724b`). Their chrome is the shell pages ([shell.md](shell.md)); the three menus are documented in section 4.
- Empty view: when there is no path, no virtual view (`?view=`), and the mode is plain browse, the explorer renders only `EmptyView`, a centered `text-ink-dull text-sm` line "Select a place from the sidebar to browse files" with no top bar items (`packages/interface/src/routes/explorer/ExplorerView.tsx:250-254@723724b`, `packages/interface/src/routes/explorer/views/EmptyView.tsx:1-10@723724b`).

### Behavior

1. View choice: search mode always renders `SearchView`; otherwise `viewMode` picks Grid, List, Column, Size, Knowledge, and any other value falls to Media (`packages/interface/src/routes/explorer/ExplorerView.tsx:436-452@723724b`).
2. On every route change (`location.pathname` or `location.search`) the explorer loads per-location view preferences: `loadPreferencesForLayoutItem(getLayoutItemKeyFromRoute(pathname, search), defaultViewMode)` in a layout effect (`packages/interface/src/routes/explorer/ExplorerView.tsx:92-102@723724b`). `defaultViewMode` is `'grid'` unless the route passes another (`packages/interface/src/routes/explorer/ExplorerView.tsx:52-56@723724b`; the source media route passes `'media'`, `packages/interface/src/routes/sources/SourceMediaView.tsx:20@723724b`). See section 2 for what this load does.
3. Leaving column view for another view first navigates to the deepest column's path, so the new view shows the folder the user was looking at (`packages/interface/src/routes/explorer/ExplorerView.tsx:200-214@723724b`).
4. `TabNavigationGuard` renders an empty `h-full overflow-auto` div for at most 50ms after a tab switch while the URL has not caught up, to avoid drawing the old tab's data (`packages/interface/src/routes/explorer/TabNavigationGuard.tsx:20-52@723724b`).
5. The search field debounces: text under 2 characters clears the query at once; otherwise the query is sent 300ms after the last keystroke (`packages/interface/src/routes/explorer/ExplorerView.tsx:121-128@723724b`; `MIN_SEARCH_QUERY_LENGTH = 2`, `packages/interface/src/routes/explorer/context.tsx:59@723724b`). Search UI is the shell pages ([shell.md](shell.md)).

### Source

| Part | Citation |
|---|---|
| Frame container, background per view | `packages/interface/src/routes/explorer/ExplorerView.tsx:419-454@723724b` |
| View switch | `packages/interface/src/routes/explorer/ExplorerView.tsx:436-452@723724b` |
| Preference load on route change | `packages/interface/src/routes/explorer/ExplorerView.tsx:92-102@723724b` |
| Column exit navigation | `packages/interface/src/routes/explorer/ExplorerView.tsx:200-214@723724b` |
| Empty view gate | `packages/interface/src/routes/explorer/ExplorerView.tsx:250-254@723724b` |
| EmptyView | `packages/interface/src/routes/explorer/views/EmptyView.tsx:1-10@723724b` |
| Top bar composition | `packages/interface/src/routes/explorer/ExplorerView.tsx:258-417@723724b` |
| Tab switch guard | `packages/interface/src/routes/explorer/TabNavigationGuard.tsx:20-52@723724b` |
| Routes that mount ExplorerView | `packages/interface/src/router.tsx:34-37@723724b`, `packages/interface/src/routes/tag/index.tsx:23@723724b`, `packages/interface/src/routes/collection/index.tsx:30@723724b`, `packages/interface/src/routes/videos/index.tsx:97@723724b`, `packages/interface/src/routes/sources/SourceMediaView.tsx:20@723724b`, `packages/interface/src/routes/redundancy/at-risk.tsx:105@723724b`, `packages/interface/src/routes/redundancy/compare.tsx:232@723724b` |

### Wire ops

- `query:devices.list`, input `ListLibraryDevicesInput {include_offline: true, include_details: false}`, output `Device[]`; the context builds a `Map<id, Device>` for the path bar (`packages/interface/src/routes/explorer/context.tsx:738-747@723724b`). Hook `useNormalizedQuery` with `resourceType: 'device'`.
- Everything else is per view (sections 3 onward).

### Replicate

- [ ] **R-EXP-1** Frame: 6px top padding, `app` at 80% alpha behind every view except size (transparent). (1)
- [ ] **R-EXP-2** Stack order: filter bar, plan preview banner, permission banner (hidden in search), view. (1)
- [ ] **R-EXP-3** Empty view text and centering when no path, no virtual view, browse mode. (1)
- [ ] **R-EXP-4** Switching away from column view navigates to the deepest column first. (1)
- [ ] **R-EXP-5** View preferences reload on every location change, default view grid (media for a source's media route). (1, 2)

### Known gaps

- **G-EXP-1** None specific to the frame. The 50ms tab guard is a React render-timing workaround; GPUI does not need it (replicate the outcome: never draw the old tab's listing in the new tab).

### States to compare in the React app

- Empty view: open the web build at `/explorer` with no query string.
- Explorer frame with Photos open in grid: sidebar "Demo Home", then "Photos".

## 2. View state, defaults, and persistence

### Looks

Not visual. This section pins the state every view reads.

### Behavior

State lives in three places:

| State | Where | Default | Persisted | Citation |
|---|---|---|---|---|
| `viewMode` | Tab state | `"grid"` | localStorage `sd-tabs-state` (per tab) and `spacedrive-view-preferences` (per location key) | `packages/interface/src/components/TabManager/TabManagerContext.tsx:107-117@723724b`, `:123`; `packages/interface/src/routes/explorer/context.tsx:855-863@723724b` |
| `sortBy` | Tab state | `"name"` | `sd-tabs-state`; also written to `spacedrive-sort-preferences` per path key, see gaps | `packages/interface/src/components/TabManager/TabManagerContext.tsx:109@723724b`; `packages/interface/src/routes/explorer/context.tsx:828@723724b`, `:865-873` |
| `gridSize` | Tab state | 120 | `sd-tabs-state`, and view prefs per location | `packages/interface/src/components/TabManager/TabManagerContext.tsx:110@723724b`; `packages/interface/src/routes/explorer/context.tsx:829-833@723724b` |
| `gapSize` | Tab state | 16 | same as gridSize | `packages/interface/src/components/TabManager/TabManagerContext.tsx:111@723724b` |
| `foldersFirst` | Tab state | `true` (the unused UI default is `false`) | `sd-tabs-state` only; never loaded from view prefs | `packages/interface/src/components/TabManager/TabManagerContext.tsx:112@723724b`; `packages/interface/src/routes/explorer/context.tsx:276@723724b`, `:1010-1018` |
| `columnStack` | Tab state | `[]` (JSON strings of `SdPath`) | `sd-tabs-state` | `packages/interface/src/components/TabManager/TabManagerContext.tsx:113@723724b`; `packages/interface/src/routes/explorer/context.tsx:666-684@723724b` |
| `scrollTop/scrollLeft` | Tab state | 0 | `sd-tabs-state`, but no view reads it (see gaps) | `packages/interface/src/components/TabManager/TabManagerContext.tsx:114-115@723724b` |
| `sizeViewTransform {k,x,y}` | Tab state | `{k:1,x:0,y:0}` | `sd-tabs-state` | `packages/interface/src/components/TabManager/TabManagerContext.tsx:116@723724b`; `packages/interface/src/routes/explorer/context.tsx:704-716@723724b` |
| `showFileSize` | Explorer UI state (memory) | `true` | written into view prefs per location; reloaded only when the location has prefs | `packages/interface/src/routes/explorer/context.tsx:268-278@723724b`, `:884-901`, `:442-448` |
| `showVideoDuration` | UI state | `true` | same as showFileSize | `packages/interface/src/routes/explorer/context.tsx:272@723724b` |
| `showShotCount` | UI state | `false` | same | `packages/interface/src/routes/explorer/context.tsx:273@723724b` |
| `showTranscriptMarker` | UI state | `false` | same | `packages/interface/src/routes/explorer/context.tsx:274@723724b` |
| `columnWidth` | UI state | 256 | written into view prefs; live value changes only through a prefs load (gap) | `packages/interface/src/routes/explorer/context.tsx:275@723724b`, `:885-896` |
| `sizeViewItemLimit` | UI state | 500 | same as showFileSize | `packages/interface/src/routes/explorer/context.tsx:277@723724b` |
| Search "Meaning" toggle | localStorage `sd.explorer.search.meaning` (`'1'`/`'0'`) | off | yes | `packages/interface/src/routes/explorer/views/SearchView/SearchView.tsx:15@723724b`, `:39-44` |

Location key for view preferences (`getLayoutItemKey`, `packages/interface/src/routes/explorer/context.tsx:513-521@723724b`):

```ts
if (pathname === '/') return 'overview';
if (pathname === '/recents') return 'recents';
if (pathname === '/favorites') return 'favorites';
if (pathname === '/file-kinds') return 'file-kinds';
if (pathname.startsWith('/tag/')) return `tag:${pathname.slice(5)}`;
if (pathname === '/explorer' && search) return `explorer:${search}`;
return pathname;
```

A folder URL is `/explorer?path=<encodeURIComponent(JSON.stringify(SdPath))>` and a virtual view is `/explorer?view=<v>&id=<id>&...` (`packages/interface/src/routes/explorer/context.tsx:467-479@723724b`), so the key is per folder.

Preference load rule (`packages/interface/src/routes/explorer/context.tsx:1007-1028@723724b`):

1. Read `spacedrive-view-preferences[key]`.
2. Set tab `viewMode = prefs?.viewMode ?? defaultViewMode`. A folder with no saved prefs therefore opens in grid (or the route default), whatever view the tab was using.
3. If prefs exist, set tab `gridSize` and `gapSize` from them, and merge `prefs.viewSettings` into the UI state (this is how `showFileSize`, video toggles, `columnWidth`, `sizeViewItemLimit` come back).
4. `foldersFirst` and `sortBy` are not touched by this load.

The view-preferences store merges writes over defaults `{viewMode:'grid', viewSettings:{gridSize:120, gapSize:16, showFileSize:true, columnWidth:256}}` (`packages/ts-client/src/stores/viewPreferences.ts:22-56@723724b`), persisted by zustand under `spacedrive-view-preferences` (`:58-60`). Sort preferences persist under `spacedrive-sort-preferences` (`packages/ts-client/src/stores/sortPreferences.ts:12-31@723724b`).

Sort coercion: an order the view does not offer falls back to that view's first option (`packages/interface/src/routes/explorer/sortOptions.ts:40-44@723724b`); MediaView additionally forces `datetaken` when the tab's sort is not one of its five (`packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:39-50@723724b`).

### Source

| Part | Citation |
|---|---|
| ViewMode union | `packages/interface/src/routes/explorer/context.tsx:30-36@723724b` |
| ViewSettings interface | `packages/interface/src/routes/explorer/context.tsx:38-49@723724b` |
| UI defaults | `packages/interface/src/routes/explorer/context.tsx:268-278@723724b`, `:455-465` |
| Tab defaults and storage key | `packages/interface/src/components/TabManager/TabManagerContext.tsx:87-123@723724b` |
| Effective viewSettings merge (tab + UI) | `packages/interface/src/routes/explorer/context.tsx:827-853@723724b` |
| setViewSettings split | `packages/interface/src/routes/explorer/context.tsx:875-911@723724b` |
| Sort prefs load (into unused field) | `packages/interface/src/routes/explorer/context.tsx:761-775@723724b` |
| Layout key | `packages/interface/src/routes/explorer/context.tsx:513-521@723724b` |
| URL shape | `packages/interface/src/routes/explorer/context.tsx:467-511@723724b` |

### Wire ops

None. All local.

### Replicate

- [ ] **R-EXP-6** Per-tab state with the defaults in the table, persisted across restarts. (2)
- [ ] **R-EXP-7** Per-folder view preferences keyed as in `getLayoutItemKey`; a folder without prefs opens in the route default view. (2, see gaps for the decision)
- [ ] **R-EXP-8** `foldersFirst` defaults to true per tab. (2)
- [ ] **R-EXP-9** Sort coercion to the view's first option when the view does not offer the current order. (2)

### Known gaps

- **G-EXP-2** Per-path sort preferences never apply. The load writes `uiState.sortBy` (`packages/interface/src/routes/explorer/context.tsx:761-766@723724b`) but the context exposes the tab's `sortBy` (`packages/interface/src/routes/explorer/context.tsx:828@723724b`, `:1043`). The coercion effect also reads the unused field (`packages/interface/src/routes/explorer/context.tsx:769-775@723724b`). Net effect: sort is per tab and follows you from folder to folder. Treat as a gap; GPUI should match the user-visible result (per-tab sort) until A maintainer decides.
- **G-EXP-3** Column width slider does nothing live. `setViewSettings` only dispatches to UI state when one of `showFileSize`, the three video toggles, or `sizeViewItemLimit` is present (`packages/interface/src/routes/explorer/context.tsx:885-896@723724b`); `columnWidth` is only saved to prefs. It applies after navigating away and back to the same folder. Bug; do not replicate.
- **G-EXP-4** Folder view resets to grid. Because the load uses `prefs?.viewMode ?? defaultViewMode`, opening any folder that has never had its view changed shows grid even if the tab was in list. Finder keeps the window's view while browsing. This is user-visible and arguably anti-Finder. Needs a product decision; until then replicate as-is and flag in PARITY.md.
- **G-EXP-5** Scroll position is stored per tab but every view carries a "TODO: Preserve scroll position" comment and never reads it (`packages/interface/src/routes/explorer/views/GridView/GridView.tsx:177@723724b`, `packages/interface/src/routes/explorer/views/ListView/ListView.tsx:40@723724b`, `packages/interface/src/routes/explorer/views/MediaView/MediaView.tsx:60@723724b`).
- **G-EXP-6** Two `foldersFirst` defaults disagree (UI `false` at `packages/interface/src/routes/explorer/context.tsx:276@723724b`, tab `true` at `packages/interface/src/components/TabManager/TabManagerContext.tsx:112@723724b`); only the tab value is used.

### States to compare in the React app

- None (state only).

## 3. File listing source and ordering

### Looks

No visuals. Loading and empty states are per view (each view section).

### Behavior

`useExplorerFiles` picks one source with this priority (`packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:333-348@723724b`): filtered, source media, collection, tag, recents, search, virtual (`?view=`), directory.

Directory listing input (`packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:293-316@723724b`):

```ts
{ path: currentPath, limit: null, include_hidden: false,
  sort_by: sortBy, folders_first: viewSettings.foldersFirst, overlay }
```

- Hidden files: `include_hidden: false` is hard-coded in every listing (`packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:299@723724b`, `packages/interface/src/routes/explorer/views/ColumnView/ColumnView.tsx:194@723724b`, `:245`, `packages/interface/src/routes/explorer/views/ColumnView/Column.tsx:139@723724b`, `packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:350@723724b`, `packages/interface/src/routes/explorer/views/KnowledgeView.tsx:96@723724b`). There is no browse toggle; dotfiles never show while browsing. Search has its own "include hidden" filter (the shell pages ([shell.md](shell.md)), `packages/interface/src/routes/explorer/SearchToolbar.tsx:126-130@723724b`).
- Sort direction: there is no direction state. Each `DirectorySortBy` value has a fixed direction defined by the daemon: name alphabetical, modified newest first, size largest first, type directories first then files, datetaken newest first with undated files last (`packages/ts-client/src/generated/types.ts:2127-2148@723724b`). `MediaSortBy` adds `created` newest first (`packages/ts-client/src/generated/types.ts:5246-5268@723724b`).
- Folders first: passed to the daemon as `folders_first`. Search, recents, tag, collection, and filtered sources ignore it.
- Search sort: field from `searchSortField` (`packages/interface/src/routes/explorer/sortOptions.ts:47-62@723724b`: name to `Name`, size to `Size`, modified to `ModifiedAt`, created to `CreatedAt`, datetaken to `CapturedAt`, anything else to `Relevance`), always `direction: "Desc"`, `limit: 1000`, `offset: 0` (`packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:91-109@723724b`).
- Filtered mode sort map: name `Name`, size `Size`, modified `ModifiedAt`, type `Size`, anything else `Size`; direction `Desc`; mode `Fast`; limit 1000 (`packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:145-172@723724b`).
- Recents: `search.files` with empty query, scope `Library`, `IndexedAt` `Desc`, limit 100, mode `Fast` (`packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:176-206@723724b`).
- Awaiting permission: when the directory listing returns `awaiting_permission: true`, the banner shows and the listing refetches every 5000ms until it answers (`packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:418-430@723724b`).
- Plan preview overlay: while a plan preview is active, every directory listing passes `overlay: <plan handle>` and stores the returned `overlay` rows keyed by full name; a lapsed handle error ("lapsed" in the message) rebuilds the preview and the listing reruns (`packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:286-331@723724b`, `packages/interface/src/routes/explorer/hooks/usePlanPreview.ts:47-89@723724b`).
- Live updates: `useNormalizedQuery` subscribes to resource events filtered by `resource_type` and `path_scope`; a `file` query without `pathScope` does not subscribe (`packages/ts-client/src/hooks/useNormalizedQuery.ts:165-170@723724b`, `:205-218`).
- Virtual views (`?view=devices` and `?view=device&id=`): files are synthesized from `devices.list`, `sources.list` (filesystem sources with a root on that device), and `volumes.list` (`packages/interface/src/routes/explorer/hooks/useVirtualListing.ts:35-143@723724b`). Synthesized files carry `_virtual.{type, data, iconUrl}` and are `kind: "Directory"` (`packages/ts-client/src/virtualFiles.ts:29-145@723724b`).

### Source

| Part | Citation |
|---|---|
| Source priority | `packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:333-416@723724b` |
| Search input builder | `packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:56-111@723724b` |
| Directory query | `packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:292-316@723724b` |
| Permission polling | `packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:418-430@723724b` |
| Footage-filtered paged search | `packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:449-494@723724b` |
| Virtual listing | `packages/interface/src/routes/explorer/hooks/useVirtualListing.ts:35-143@723724b` |
| Sort options and search field map | `packages/interface/src/routes/explorer/sortOptions.ts:16-62@723724b` |

### Wire ops

| Wire string | Input | Output fields read | Call site |
|---|---|---|---|
| `query:files.directory_listing` | `DirectoryListingInput {path, limit:null, include_hidden:false, sort_by, folders_first, overlay?}` | `files`, `overlay`, `awaiting_permission` | `packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:293-316@723724b` |
| `query:search.files` (search) | `FileSearchInput {query, scope: {Path:{path}} or "Library", filters, mode:"Normal", sort:{field, direction:"Desc"}, pagination:{limit:1000, offset:0}}` | `files`, `total_found`, `facets` | `packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:209-218@723724b` |
| `query:search.files` (recents) | as above, `IndexedAt`, limit 100, `Fast` | `files` | `packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:221-226@723724b` |
| `query:search.files` (filtered) | `query:""`, `Library`, `mode.filters`, `Fast` | `files` | `packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:232-237@723724b` |
| `query:search.files` paged + `query:media.footage.summaries` | pages of 1000 until short; then summaries for local videos | `files`; `summaries[].{transcript, analyzed_shots,...}` | `packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:457-494@723724b` |
| `query:files.by_tag` | `GetFilesByTagInput {tag_id, include_children:true}` | `files` | `packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:245-258@723724b` |
| `query:files.collection_listing` | `{slug, limit:null}` | `files` | `packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:261-271@723724b` |
| `query:sources.media_listing` | `{source_id, limit:2000, offset:0}` | `files` | `packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:274-284@723724b` |
| `query:paths.context` | `{path: currentPath}` (only for Source search scope) | `source.root` | `packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:63-69@723724b` |
| `query:sources.list` | `{data_type: null}` | `data_type, root, device_id` | `packages/interface/src/routes/explorer/hooks/useVirtualListing.ts:44-47@723724b` |
| `query:volumes.list` | `{filter: "All"}` | `volumes[].device_id`, volume fields | `packages/interface/src/routes/explorer/hooks/useVirtualListing.ts:50-57@723724b` |
| `query:devices.list` | `{include_offline:true, include_details:false}` | `id, slug, is_current` | `packages/interface/src/routes/explorer/hooks/useVirtualListing.ts:60-67@723724b` |
| `preview:<type>` (rebuild) | the stored preview input | `FsPlan` | `packages/interface/src/routes/explorer/hooks/usePlanPreview.ts:53-64@723724b` |
| Subscription | `{Subscribe:{event_types:["ResourceChanged","ResourceChangedBatch","ResourceDeleted","Refresh"], filter:{resource_type:"file", path_scope, library_id, include_descendants:false}}}` | resource rows | `packages/ts-client/src/hooks/useNormalizedQuery.ts:209-218@723724b`, `packages/ts-client/src/subscriptionManager.ts:111-140@723724b` |

The method string is `query:` + the query name; `useNormalizedQuery` adds the prefix (`packages/ts-client/src/hooks/useNormalizedQuery.ts:394-404@723724b`). [data.md](data.md) owns the full table.

### Replicate

- [ ] **R-EXP-10** Source priority filtered > source media > collection > tag > recents > search > virtual > directory. (3)
- [ ] **R-EXP-11** Directory listing always sends `include_hidden:false` and the tab's `folders_first`. (3)
- [ ] **R-EXP-12** No sort direction control; direction is implied by the field. (3)
- [ ] **R-EXP-13** Search always sorts `Desc`, limit 1000. (3)
- [ ] **R-EXP-14** Permission poll every 5s while `awaiting_permission`. (3)
- [ ] **R-EXP-15** Plan preview passes `overlay` and marks rows by full name. (3, 7.4)

### Known gaps

- **G-EXP-7** Search by name sorts descending (Z to A) because direction is always `Desc` (`packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:101-104@723724b`). Likely a bug; list it, do not copy blindly. Needs a decision.
- **G-EXP-8** Switching media view to "Date Created" and then back to grid or list sends `sort_by: "created"` to `files.directory_listing`, which is not a `DirectorySortBy` value (`packages/ts-client/src/generated/types.ts:2127-2148@723724b`). The coercion that should prevent this reads the wrong field (section 2). Expect a listing error. Verify in the web build; do not replicate.
- **G-EXP-9** No hidden-files toggle in browse. Finder has Cmd+Shift+. for this. Missing feature; list only.
- **G-EXP-10** Symlinks (`EntryKind "Symlink"`, `packages/ts-client/src/generated/types.ts:2336-2348@723724b`) get no badge and no alias icon (an `Alias.webp` icon exists in `packages/assets/icons/`), and double-click does nothing for them in grid and list (handlers only branch on `File` and `Directory`, `packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:69-86@723724b`, `packages/interface/src/routes/explorer/views/ListView/TableRow.tsx:77-94@723724b`). Missing feature.

### States to compare in the React app

- Folder waiting for permission: hard to reach on the demo; skip unless a macOS TCC-protected folder is available.

## 4. View menus: Views, View Settings, Sort

### Looks

All three open as a portal fixed below their top bar button: `top = button.bottom + 8`, `right = window.innerWidth - button.right` (right edges aligned). Entry animation: opacity 0 to 1 and y -10px to 0 over 150ms (`packages/interface/src/routes/explorer/ViewModeMenu.tsx:145-153@723724b`, `:188-199`; `packages/interface/src/routes/explorer/SortMenu.tsx:86-94@723724b`, `:130-141`; `packages/interface/src/routes/explorer/ViewSettings.tsx:245-253@723724b`, `:288-299`). There is no exit animation in practice because the panel unmounts with its `AnimatePresence`.

Views panel (`packages/interface/src/routes/explorer/ViewModeMenu.tsx:85-132@723724b`):
- Container `bg-app border border-app-line w-[240px] rounded-lg p-2 shadow-2xl`.
- Grid of 3 columns, `gap-1` (4px).
- Each option: `flex flex-col items-center gap-1.5 rounded-md px-2 py-2`. Current: `bg-app-selected`. Others: `hover:bg-app-hover/50`.
- Icon 24px (`size-6`), `text-white`, Phosphor weight `fill` when current, `bold` otherwise.
- Label `text-xs font-medium text-menu-ink`; hint below `text-[10px] text-menu-faint`.
- Options in order (`packages/interface/src/routes/explorer/ViewModeMenu.tsx:27-69@723724b`):

| id | Label | Phosphor icon | Hint text |
|---|---|---|---|
| grid | Grid | GridFour | ⌘1 |
| list | List | Rows | ⌘2 |
| media | Media | Camera | ⌘3 |
| column | Column | Columns | ⌘4 |
| size | Size | ChartPieSlice | ⌘5 |
| knowledge | Knowledge | Sparkle | ⌘6 (development builds only, `import.meta.env.DEV`, `:90-92`) |

- The top bar button is `CircleButton` with icon `SquaresFour` and child text "Views" (`packages/interface/src/routes/explorer/ViewModeMenu.tsx:176-183@723724b`).

Sort panel (`packages/interface/src/routes/explorer/SortMenu.tsx:33-70@723724b`):
- Container `w-56` (224px) `bg-app-box border border-app-line rounded-lg shadow-lg overflow-hidden`.
- Header "Sort By": `px-3 py-2 text-xs font-semibold text-sidebar-ink uppercase tracking-wider border-b border-app-line`.
- Rows: `flex items-center gap-2.5 w-full px-3 py-2 hover:bg-app-hover transition-colors text-sm`; active row `text-accent` with a 16px bold `Check` at the right; inactive `text-ink`. Leading icon 16px bold.
- Options from `sortOptionsFor` (`packages/interface/src/routes/explorer/sortOptions.ts:16-33@723724b`) and icons (`packages/interface/src/routes/explorer/SortMenu.tsx:24-31@723724b`):

| View | Options in order |
|---|---|
| media | Date Taken (Camera), Date Modified (CalendarBlank), Date Created (CalendarBlank), Name (TextAa), Size (Ruler) |
| all others | Name (TextAa), Date Modified (CalendarBlank), Date Taken (Camera), Size (Ruler), Type (FileText) |

- Top bar button: `CircleButton` icon `SortAscending`, title "Sort" (`packages/interface/src/routes/explorer/SortMenu.tsx:118-124@723724b`).

View Settings panel (`packages/interface/src/routes/explorer/ViewSettings.tsx:16-198@723724b`):
- Container `w-64` (256px) `bg-app-box border border-app-line rounded-lg shadow-lg p-3 space-y-4`.
- Title "View Settings" `text-xs font-semibold text-sidebar-ink uppercase tracking-wider`.
- Slider rows: label `text-xs text-sidebar-inkDull` (no CSS, inherits), value `text-xs text-sidebar-ink font-medium` with a "px" suffix. Track `h-1` (4px) `bg-app-line rounded-lg`; thumb 14px circle `bg-accent`.
- Toggle rows: label left, switch right. Switch `w-9 h-5` (36x20) `rounded-full`, on `bg-accent`, off `bg-app-line`; knob 16px white circle at 2px inset, slides 16px over 200ms.
- "Video details" group header `text-[11px] font-medium text-sidebar-inkFaint` (no CSS).
- Which controls show:

| Control | Shown in | Range / step | Citation |
|---|---|---|---|
| Column Width | column | 200 to 400, step 8 | `packages/interface/src/routes/explorer/ViewSettings.tsx:29-53@723724b` |
| Grid Size (label "Thumbnail Size" in media) | grid, media | 80 to 400, step 10 | `packages/interface/src/routes/explorer/ViewSettings.tsx:56-80@723724b` |
| Gap Size | grid | 1 to 32, step 1 | `packages/interface/src/routes/explorer/ViewSettings.tsx:83-105@723724b` |
| Items Shown ("{min(limit,total)} / {total}") | size | 50 to max(50, total), step 10 | `packages/interface/src/routes/explorer/ViewSettings.tsx:108-130@723724b` |
| Show File Size | all | toggle | `packages/interface/src/routes/explorer/ViewSettings.tsx:133-152@723724b` |
| Video details: Duration, Shot count, Transcript | grid, list | toggles | `packages/interface/src/routes/explorer/ViewSettings.tsx:154-173@723724b` |
| Folders First | all | toggle | `packages/interface/src/routes/explorer/ViewSettings.tsx:176-195@723724b` |

- Top bar button: `CircleButton` icon `Sliders`, title "View Settings" (`packages/interface/src/routes/explorer/ViewSettings.tsx:276-282@723724b`).

### Behavior

1. Each button toggles its panel. A mousedown outside both the panel and the button closes it (`packages/interface/src/routes/explorer/ViewModeMenu.tsx:155-172@723724b`, `packages/interface/src/routes/explorer/SortMenu.tsx:97-113@723724b`, `packages/interface/src/routes/explorer/ViewSettings.tsx:255-271@723724b`).
2. Views: clicking an option changes the view and closes the panel (`packages/interface/src/routes/explorer/ViewModeMenu.tsx:99-105@723724b`).
3. Sort: clicking an option sets the sort; the panel stays open (`packages/interface/src/routes/explorer/SortMenu.tsx:53-55@723724b`).
4. View Settings: every change applies immediately; the panel stays open. Slider values parse with `parseInt`.
5. When the top bar overflows, the same panels render as submenus of the overflow menu (`packages/interface/src/routes/explorer/ExplorerView.tsx:216-248@723724b`, `:365-397`; the shell pages ([shell.md](shell.md)).
6. The ⌘ hints are labels only. No keybind switches views; ⌘1 to ⌘9 select tabs (`packages/interface/src/util/keybinds/registry.ts:331-392@723724b`).

### Source

| Part | Citation |
|---|---|
| View options table | `packages/interface/src/routes/explorer/ViewModeMenu.tsx:27-77@723724b` |
| Views panel | `packages/interface/src/routes/explorer/ViewModeMenu.tsx:85-132@723724b` |
| Sort icons and panel | `packages/interface/src/routes/explorer/SortMenu.tsx:24-70@723724b` |
| Sort options per view | `packages/interface/src/routes/explorer/sortOptions.ts:16-44@723724b` |
| View Settings panel | `packages/interface/src/routes/explorer/ViewSettings.tsx:16-230@723724b` |
| Popover placement | `packages/interface/src/routes/explorer/ViewSettings.tsx:245-253@723724b` |

### Wire ops

None.

### Replicate

- [ ] **R-EXP-16** Views panel: 240px, 3-column grid, icon/label/hint per option, current option filled icon on `app-selected`. (4)
- [ ] **R-EXP-17** Knowledge option only in development builds. (4)
- [ ] **R-EXP-18** Sort panel: 224px, header "SORT BY", options per view as tabled, active in accent with check, stays open on select. (4)
- [ ] **R-EXP-19** View Settings: 256px, controls per view as tabled, ranges and steps exact, 36x20 switches. (4)
- [ ] **R-EXP-20** Popovers anchor 8px below the button, right-aligned, 150ms fade and slide from -10px. (4)
- [ ] **R-EXP-21** Close on outside mousedown. (4)

### Known gaps

- **G-EXP-11** View option icons are `text-white`; in the light theme the panel background is white, so the icons vanish (`packages/interface/src/routes/explorer/ViewModeMenu.tsx:115-118@723724b`). Light-theme bug; GPUI should use the menu ink color and log it.
- **G-EXP-12** ⌘1 to ⌘6 hints are wrong: those combos switch tabs. Either remove the hints or add view keybinds; needs a decision. Do not copy a wrong hint without flagging.
- **G-EXP-13** Labels use `text-sidebar-inkDull` and `text-sidebar-inkFaint`, which generate no CSS, so the labels inherit the body color. Intended token is `sidebar-ink-dull` / `sidebar-ink-faint`.
- **G-EXP-14** `color` fields in the view options (`bg-accent`, `bg-purple-500`, ...) are never rendered (`packages/interface/src/routes/explorer/ViewModeMenu.tsx:23@723724b`, unused).
- **G-EXP-15** A commented-out "Timeline" view remains (`packages/interface/src/routes/explorer/ViewModeMenu.tsx:70-76@723724b`).
- **G-EXP-16** Column Width slider does not update live (section 2).
- **G-EXP-17** "Fit to View" and "Reset Zoom" in size view do the same thing (section 9).

### States to compare in the React app

- Views panel open in grid: click the "Views" button in the top bar.
- Sort panel open in grid and in media: click the Sort button (switch to Media first for the second).
- View Settings open in grid, list, media, column, and size: click the sliders button in each view.
- Views panel in light theme: Settings, Appearance, Light, then open Views.
