# Routes outside the explorer

Part of the [React UI reference](README.md). The route table, and the routes that reuse the explorer (Tag, Collection, Videos, Screenshots) or host extension views.

Replicate items are numbered `R-RTE-n` and known gaps `G-RTE-n`. Cite them in GPUI pull requests and tick the page in [PARITY.md](PARITY.md).

## Screenshots

Captured from the React web build against the demo library at 1280 by 800, 1x. See [README.md](README.md#screenshots) for how they were made.

| State | Dark | Light |
|---|---|---|
| Sidebar Screenshots | ![screenshots-route, dark](shots/screenshots-route--dark.webp) | ![screenshots-route, light](shots/screenshots-route--light.webp) |
| Sidebar Videos (`/videos`) | ![videos-route, dark](shots/videos-route--dark.webp) | ![videos-route, light](shots/videos-route--light.webp) |
| All devices virtual view (`/explorer?view=devices`) | ![devices-view, dark](shots/devices-view--dark.webp) | ![devices-view, light](shots/devices-view--light.webp) |

Route-specific conventions:

- UI strings that contain an em dash are written as `\u2014` inside code spans, to keep this document free of the character. Render the real em dash.
- Routes live in one table in packages/interface/src/router.tsx:25-133@723724b. Every route is a child of `ShellLayout` (packages/interface/src/router.tsx:26-29@723724b), so the sidebar, tab bar, top bar and inspector always surround it. [shell.md](shell.md) covers those.
- A page puts its title and buttons in the shared top bar through `TopBarPortal` with `left`, `center` and `right` slots, using `TopBarItem` entries that have an `id`, a `label` and a `priority` (for example packages/interface/src/routes/overview/OverviewTopBar.tsx:27-48@723724b). Overflow and priority handling are in [shell.md](shell.md). Analyzer, File Kinds, Daemon and Extension views have no `TopBarPortal`. Analyzer adds `pt-[52px]` to clear the bar instead (packages/interface/src/routes/analyzer/index.tsx:39, 149@723724b).
- The inspector shows on every route except `/` and the knowledge view mode: `showInspector = inspectorVisible && !isOverview && !isKnowledgeView` (packages/interface/src/ShellLayout.tsx:49-51, 96@723724b). Sources, Trash, Protection, Analyzer, File Kinds and Daemon therefore keep the inspector column when it is toggled on. It holds no selection there (see panels.md section 1 for its empty state).
- There are three byte formatters, and they give different text for the same value:
  - The explorer one (packages/interface/src/routes/explorer/utils.ts:7-16@723724b) uses base 1024, rounds to a whole number, uses units up to TB, and returns "0 B" for 0 or null. Used by Trash, Duplicates and DriveSourceCard.
  - The overview one (packages/interface/src/routes/overview/DevicePanel.tsx:47-53@723724b) uses base 1024 with `toFixed(1)`, units up to PB, and returns "0 B" only for 0. Used by DevicePanel, VolumeBar and Analyzer. Copies live in packages/interface/src/routes/redundancy/index.tsx:16-22@723724b, packages/interface/src/routes/redundancy/components/RedundancyVolumeBar.tsx:15-21@723724b and packages/interface/src/routes/redundancy/compare.tsx:36-42@723724b.
  - The HeroStats one (packages/interface/src/routes/overview/HeroStats.tsx:25-34@723724b) uses the same math but returns `{value, unit}`, so the unit can be styled on its own.
  So "2 MB" shows on Trash, and "2.4 MB" shows on Home and Protection.
- `useLibraryQuery` sends `library_id` and `useCoreQuery` does not. Both live in PI/contexts/SpacedriveContext and come from packages/ts-client/src/hooks/useQuery.ts@723724b. [data.md](data.md) has the details.
- Sidebar entry points (shell chrome area) are in packages/interface/src/components/Sidebar/index.tsx:408-443@723724b:
  - Screenshots `/collection/screenshots` (Camera)
  - Videos `/videos` (FilmStrip)
  - Storage `/sources` (HardDrives), which also stays active on `/sources/adapters` and `/analyzer`
  - Protection `/redundancy` (ShieldCheck)
  - Trash `/trash` (Trash)
  Tag rows link to `/tag/{id}` (packages/interface/src/components/Sidebar/index.tsx:557@723724b). Extension views link to `/extensions/{id}/{view}` (packages/interface/src/components/Sidebar/index.tsx:593@723724b). Configurable layout items map to `/collection/recent`, `/file-kinds`, `/redundancy`, `/collection/{slug}` and `/tag/{id}` (packages/interface/src/components/Sidebar/hooks/layoutItemUtils.ts:146-170@723724b).


## Route table

| Path | Component | Kind | Source |
|---|---|---|---|
| `/` (index) | `Overview` | Page | packages/interface/src/router.tsx:30-33@723724b |
| `/explorer` | `ExplorerView` | Explorer (explorer agents) | packages/interface/src/router.tsx:34-37@723724b |
| `/favorites` | inline div "Favorites (coming soon)" | Placeholder | packages/interface/src/router.tsx:38-45@723724b |
| `/recents` | `RecentsView` | Explorer mode (explorer agents) | packages/interface/src/router.tsx:46-49@723724b |
| `/file-kinds` | `FileKindsView` | Page | packages/interface/src/router.tsx:50-53@723724b |
| `/videos` | `VideosView` | Explorer, filtered mode | packages/interface/src/router.tsx:54-57@723724b |
| `/collection/:slug` | `CollectionView` | Explorer, collection mode | packages/interface/src/router.tsx:58-61@723724b |
| `/analyzer` | `AnalyzerView` | Page | packages/interface/src/router.tsx:62-65@723724b |
| `/tag/:tagId` | `TagView` | Explorer, tag mode | packages/interface/src/router.tsx:66-69@723724b |
| `/sources` | `SourcesHome` | Page | packages/interface/src/router.tsx:70-73@723724b |
| `/sources/adapters` | `AdaptersScreen` | Page | packages/interface/src/router.tsx:74-77@723724b |
| `/sources/:sourceId` | `SourceDetail` (or `SourceMediaView` for photo sources) | Page or explorer | packages/interface/src/router.tsx:78-81@723724b |
| `/trash` | `TrashView` | Page | packages/interface/src/router.tsx:82-85@723724b |
| `/redundancy` | `RedundancyDashboard` | Page | packages/interface/src/router.tsx:86-92@723724b |
| `/redundancy/at-risk` | `AtRiskFiles` | Explorer, filtered mode | packages/interface/src/router.tsx:93-96@723724b |
| `/redundancy/compare` | `CompareVolumes` | Page plus explorer | packages/interface/src/router.tsx:97-100@723724b |
| `/redundancy/duplicates` | `DuplicatesView` | Page | packages/interface/src/router.tsx:101-104@723724b |
| `/search` | inline div "Search (coming soon)" | Placeholder | packages/interface/src/router.tsx:107-114@723724b |
| `/activity` | `JobsScreen` | Page (shell chrome / jobs agent) | packages/interface/src/router.tsx:115-118@723724b |
| `/jobs` | `<Navigate to="/activity" replace />` | Redirect | packages/interface/src/router.tsx:119-122@723724b |
| `/daemon` | `DaemonManager` | Page | packages/interface/src/router.tsx:123-126@723724b |
| `/extensions/:extensionId/:viewId` | `ExtensionView` | Page (extension bundle) | packages/interface/src/router.tsx:127-130@723724b |

The two placeholders render `text-ink flex h-full items-center justify-center` with the literal text (packages/interface/src/router.tsx:41-43, 110-112@723724b). They have no unknown-path catch-all route.

Five routes are explorer modes. The route component only switches the shared explorer context into a mode and then renders `<ExplorerView />`. The explorer pages cover the listing, selection and views. Each mode feeds one query in packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts@723724b:

| Route | Context call | Query | Input | Source |
|---|---|---|---|---|
| `/tag/:tagId` | `enterTagMode(tagId)` / `exitTagMode()` | `query:files.by_tag` | `{tag_id, include_children: true}` | packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:245-258@723724b |
| `/collection/:slug` | `enterCollectionMode(slug)` | `query:files.collection_listing` | `{slug, limit: null}` | packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:261-271@723724b |
| `/sources/:id` (photo) | `enterSourceMode(sourceId)` | `query:sources.media_listing` | `{source_id, limit: 2000, offset: 0}` | packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:274-284@723724b |
| `/videos`, `/redundancy/at-risk`, `/redundancy/compare` | `enterFilteredMode(filters, label, footage?)` | `query:search.files` | `{query: "", scope: "Library", filters, mode: "Fast", sort: {field, direction: "Desc"}, pagination: {limit: 1000, offset: 0}}` | packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:142-173, 232-237@723724b |

The filtered sort field maps the explorer sort as name to Name, size to Size, modified to ModifiedAt, and type to Size. It falls back to Size (packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:145-157@723724b). The context actions dispatch `ENTER_*_MODE` and `EXIT_*_MODE` (packages/interface/src/routes/explorer/context.tsx:968-1000@723724b).

## 7. Tag (`/tag/:tagId`)

### Looks

- The full explorer with no page chrome of its own. The route renders `<ExplorerView />` (packages/interface/src/routes/tag/index.tsx:23@723724b). The title, path bar and views belong to the explorer agents.
- The tab title becomes "Tag: {first 8 characters of id}..." (packages/interface/src/components/TabManager/TabManagerContext.tsx:30-33@723724b; shell chrome area).

### Behavior

- On mount, and whenever `tagId` changes, the page calls `enterTagMode(tagId)`. Cleanup calls `exitTagMode()` (packages/interface/src/routes/tag/index.tsx:14-21@723724b).
- The listing is `files.by_tag {tag_id, include_children: true}`, so `Camera` also lists files tagged `Camera/Leica` (packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:243-258@723724b).
- Entry points: sidebar tag rows (packages/interface/src/components/Sidebar/index.tsx:557@723724b) and configurable sidebar items (packages/interface/src/components/Sidebar/hooks/layoutItemUtils.ts:170@723724b).

### Source

| What | File:line |
|---|---|
| Route | packages/interface/src/router.tsx:66-69@723724b |
| Page | packages/interface/src/routes/tag/index.tsx:10-24@723724b |
| Query | packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:245-258@723724b |
| Mode actions | packages/interface/src/routes/explorer/context.tsx:995-1000@723724b |

### Wire ops

| Wire string | Input | Output | Call site |
|---|---|---|---|
| `query:files.by_tag` (library), normalized on `file` | `{tag_id, include_children: true}` | `GetFilesByTagOutput` (files) | packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:253-258@723724b |

### Replicate

- [ ] **R-RTE-1** Explorer in tag mode, including child tags, with the default view mode the explorer chooses.
- [ ] **R-RTE-2** Leave tag mode when the route unmounts.

### Known gaps

| Gap | Source | Call |
|---|---|---|
| **G-RTE-1** The tab title shows a truncated UUID, not the tag name. | packages/interface/src/components/TabManager/TabManagerContext.tsx:30-33@723724b | replicate-as-is (shell chrome owns it) |

### States to compare in the React app

- Tag a file in Photos (inspector "+ Add tags"), then click the tag in the sidebar.

## 8. Collection (`/collection/:slug`)

### Looks

- The full explorer. The default view mode is `media` for the slugs `screenshots` and `screen-recordings`, and `grid` for the rest (packages/interface/src/routes/collection/index.tsx:14, 29-33@723724b).

### Behavior

- The page calls `enterCollectionMode(slug)` in a layout effect, so the mode is set before the first paint, and calls `exitCollectionMode()` on cleanup (packages/interface/src/routes/collection/index.tsx:20-27@723724b).
- The listing is `files.collection_listing {slug, limit: null}`, files identified at index time (packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:260-271@723724b).
- Entry points: the sidebar "Screenshots" item goes to `/collection/screenshots` (packages/interface/src/components/Sidebar/index.tsx:408-413@723724b). The Recents layout item maps to `/collection/recent` (packages/interface/src/components/Sidebar/hooks/layoutItemUtils.ts:146@723724b). The `/recents` route is a separate explorer view (packages/interface/src/router.tsx:46-49@723724b).

### Source

| What | File:line |
|---|---|
| Route | packages/interface/src/router.tsx:58-61@723724b |
| Page | packages/interface/src/routes/collection/index.tsx:14-34@723724b |
| Query | packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:261-271@723724b |

### Wire ops

| Wire string | Input | Output | Call site |
|---|---|---|---|
| `query:files.collection_listing` (library), normalized on `file` | `{slug, limit: null}` | `CollectionListingOutput` (files) | packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:266-271@723724b |

### Replicate

- [ ] **R-RTE-3** Explorer in collection mode with media as the default for screenshots and screen recordings, and grid otherwise.

### Known gaps

| Gap | Source | Call |
|---|---|---|
| **G-RTE-2** `limit: null` loads the whole collection in one call. | packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:263@723724b | known gap |

### States to compare in the React app

- Sidebar "Screenshots" on the Demo library. It is probably empty, which shows the explorer empty state.

## 9. Videos (`/videos`)

### Looks

- The top bar center slot has an 18 px bold FilmStrip in `text-ink-dull`, "Videos" in `text-ink text-sm font-semibold`, and two toggle pills: "Has transcript" and "Analyzed" (packages/interface/src/routes/videos/index.tsx:24-27, 61-96@723724b).
  - The pill base is `rounded-full border px-2.5 py-0.5 text-xs font-medium`.
  - Active: `border-accent bg-accent/15 text-ink`. Inactive: `border-app-line text-ink-dull hover:text-ink`. Each pill sets `aria-pressed`.
- The body is the full explorer (line 97).

### Behavior

- It works as a saved search. The page calls `enterFilteredMode({...EMPTY_SEARCH_FILTERS, content_types: ["video"]}, "Videos", {transcript, analyzed})` whenever a pill changes (packages/interface/src/routes/videos/index.tsx:19-22, 35-37@723724b).
- The pills toggle the URL params `transcript` and `analyzed` (value "1") with `replace: true`, so the narrowed view survives a reload (lines 51-60).
- The sort is set to modified once on mount, newest first (lines 41-46). The page exits filtered mode on unmount (line 48).
- With no pill on, the listing is `search.files` with the filtered input (packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:232-237@723724b). With a pill on, `useFootageSearch` pages through the whole search in pages of 1000. It then fetches footage summaries for those paths and keeps only files whose summary has a transcript (for "Has transcript") or non-null `analyzed_shots` (for "Analyzed"). Files with no summary are dropped. The result is cached for 30 s (packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:449-494@723724b; summaries from packages/interface/src/components/Footage/useFootage.ts:170@723724b).

### Source

| What | File:line |
|---|---|
| Route | packages/interface/src/router.tsx:54-57@723724b |
| Page | packages/interface/src/routes/videos/index.tsx:19-100@723724b |
| Footage filter | packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:228-241, 449-494@723724b |
| Footage summaries | packages/interface/src/components/Footage/useFootage.ts:170@723724b (panels.md section 2) |

### Wire ops

| Wire string | Input | Output | Call site |
|---|---|---|---|
| `query:search.files` (library) | filtered input with `filters.content_types: ["video"]`, sort ModifiedAt Desc, limit 1000 (or pages of 1000 when a pill is on) | `files` | packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:232-237, 467-476@723724b |
| `query:media.footage.summaries` (library) | `{paths}` | summaries with `transcript`, `analyzed_shots` | packages/interface/src/components/Footage/useFootage.ts:170@723724b via packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:477-481@723724b |

### Replicate

- [ ] **R-RTE-4** Title with the FilmStrip and two URL-backed pills.
- [ ] **R-RTE-5** A video-only library search sorted by modified, with footage filtering done on the client after fetching all pages.
- [ ] **R-RTE-6** The inspector Footage section and Quick Preview work as in any folder (panels.md sections 2 and 3).

### Known gaps

| Gap | Source | Call |
|---|---|---|
| **G-RTE-3** With a pill on, the client pages through every video before showing anything. | packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:451-476@723724b | known gap |
| **G-RTE-4** Without a pill, the list stops at 1000 videos. | packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:168-171@723724b | known gap |

### States to compare in the React app

- Sidebar "Videos" on the Demo library (the Videos folder content).
- Each pill toggled on (likely empty in the demo).

## 10. Extension view (`/extensions/:extensionId/:viewId`)

### Looks

- No top bar items. When the view is found and loads, the page is a plain host `div` (`text-ink h-full w-full`, `data-extension-view="{ext}:{view}"`) that the bundle fills (packages/interface/src/routes/extension/index.tsx:143-149@723724b).
- When `extensions.list` has answered but no view matches, the page shows a centered "This extension view is not loaded." in `text-ink-dull` (lines 129-135).
- When the bundle import or `mount` fails, the page shows the error string, centered, in `text-ink-dull` (lines 136-142).

### Behavior

- The page finds the view in `extensions.list` by extension id and view id (lines 59-62). The bundle URL is `{serverUrl}/extension/{encodeURIComponent(id)}/{bundle}`, or null when there is no server URL (packages/interface/src/contexts/ServerContext.tsx:208-216@723724b).
- It dynamically imports the bundle and calls `module.mount(el, ctx)`. If the module has no `mount`, the error reads "the module exports no mount(el, ctx) function". The return value of `mount` is kept as an unmount callback. On cleanup the page calls it and empties the host element (packages/interface/src/routes/extension/index.tsx:106-123@723724b).
- `ViewContext` (lines 28-46, 78-105):
  - `extensionId`, `libraryId`
  - `readModels(model, limit)` uses `extensions.models`
  - `runJob(job, state)` uses `extensions.run_job` with `job: "{extensionId}:{job}"`
  - `listTags()` uses `tags.search {query: "", limit: null}`
  - `filesByTag(tagId)` uses `files.by_tag {tag_id, include_children: true}`
  - `buildSidecarUrl`
- The bundle remounts when the URL, extension id, view id or library changes (line 127).
- The sidebar lists views under each extension (packages/interface/src/components/Sidebar/index.tsx:593@723724b). The extension host is in core (`core/src/infra/extension/`).

### Source

| What | File:line |
|---|---|
| Route | packages/interface/src/router.tsx:127-130@723724b |
| Page | packages/interface/src/routes/extension/index.tsx:55-150@723724b |
| ViewContext contract | packages/interface/src/routes/extension/index.tsx:28-48@723724b |
| Bundle URL | packages/interface/src/contexts/ServerContext.tsx:208-216@723724b |

### Wire ops

| Wire string | Input | Output | Call site |
|---|---|---|---|
| `query:extensions.list` (core) | `{}` | `extensions[].{id, views[].{id, title, bundle}}` | packages/interface/src/routes/extension/index.tsx:59@723724b |
| `query:extensions.models` (library) | `{extension_id, model, limit}` | `rows` | packages/interface/src/routes/extension/index.tsx:82-86@723724b |
| `action:extensions.run_job.input` | `{job: "{ext}:{job}", state}` | `job_id` | packages/interface/src/routes/extension/index.tsx:66, 88-89@723724b |
| `query:tags.search` (library) | `{query: "", limit: null}` | `tags` | packages/interface/src/routes/extension/index.tsx:91-95@723724b |
| `query:files.by_tag` (library) | `{tag_id, include_children: true}` | `files` | packages/interface/src/routes/extension/index.tsx:98-102@723724b |

### Replicate

- [ ] **R-RTE-7** GPUI cannot run a JS bundle. This route needs a decision, either a web view host or a native extension-view contract. Keep the three visible states: not loaded, error, and mounted.
- [ ] **R-RTE-8** Keep the ViewContext operations and their wire calls.

### Known gaps

| Gap | Source | Call |
|---|---|---|
| **G-RTE-5** After an error, the host `div` is not rendered. The effect then exits early (`!el`) before `setError(null)`, so moving to another view in the same mounted route keeps the old error. | packages/interface/src/routes/extension/index.tsx:72-77, 136-142@723724b | known gap |
| **G-RTE-6** While `extensions.list` loads, or with no server URL, the page is an empty host with no loading text. | packages/interface/src/routes/extension/index.tsx:63, 129, 143-149@723724b | known gap |

### States to compare in the React app

- Needs a daemon built with the `wasm` feature and an extension with a view. Likely unreachable in the web demo. Capture "This extension view is not loaded." by visiting `/extensions/x/y`.

## 12. Other routes in the table

- `/favorites` and `/search` are placeholders with the text "Favorites (coming soon)" and "Search (coming soon)" (packages/interface/src/router.tsx:38-45, 107-114@723724b).
- `/recents` is `RecentsView`. It uses the explorer's recents query `search.files` sorted by IndexedAt Desc, limit 100 (packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:176-205@723724b). The explorer agents own it.
- `/activity` is `JobsScreen`, and `/jobs` redirects there (packages/interface/src/router.tsx:115-122@723724b). The jobs/activity area owns it.
- `/explorer` belongs to the explorer agents.
- Quick Preview has a separate desktop window route, `/quick-preview`, in the Tauri app router, not here (apps/tauri/src/App.tsx:41, 266-272@723724b; panels.md section 3).
