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
- Routes live in one table in spacedriveapp/spacedrive-interface:packages/interface/src/router.tsx:25-133@5bb883a. Every route is a child of `ShellLayout` (spacedriveapp/spacedrive-interface:packages/interface/src/router.tsx:26-29@5bb883a), so the sidebar, tab bar, top bar and inspector always surround it. [shell.md](shell.md) covers those.
- A page puts its title and buttons in the shared top bar through `TopBarPortal` with `left`, `center` and `right` slots, using `TopBarItem` entries that have an `id`, a `label` and a `priority` (for example spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/OverviewTopBar.tsx:27-48@5bb883a). Overflow and priority handling are in [shell.md](shell.md). Analyzer, File Kinds, Daemon and Extension views have no `TopBarPortal`. Analyzer adds `pt-[52px]` to clear the bar instead (spacedriveapp/spacedrive-interface:packages/interface/src/routes/analyzer/index.tsx:39, 149@5bb883a).
- The inspector shows on every route except `/` and the knowledge view mode: `showInspector = inspectorVisible && !isOverview && !isKnowledgeView` (spacedriveapp/spacedrive-interface:packages/interface/src/ShellLayout.tsx:49-51, 96@5bb883a). Sources, Trash, Protection, Analyzer, File Kinds and Daemon therefore keep the inspector column when it is toggled on. It holds no selection there (see panels.md section 1 for its empty state).
- There are three byte formatters, and they give different text for the same value:
  - The explorer one (spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/utils.ts:7-16@5bb883a) uses base 1024, rounds to a whole number, uses units up to TB, and returns "0 B" for 0 or null. Used by Trash, Duplicates and DriveSourceCard.
  - The overview one (spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/DevicePanel.tsx:47-53@5bb883a) uses base 1024 with `toFixed(1)`, units up to PB, and returns "0 B" only for 0. Used by DevicePanel, VolumeBar and Analyzer. Copies live in spacedriveapp/spacedrive-interface:packages/interface/src/routes/redundancy/index.tsx:16-22@5bb883a, spacedriveapp/spacedrive-interface:packages/interface/src/routes/redundancy/components/RedundancyVolumeBar.tsx:15-21@5bb883a and spacedriveapp/spacedrive-interface:packages/interface/src/routes/redundancy/compare.tsx:36-42@5bb883a.
  - The HeroStats one (spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/HeroStats.tsx:25-34@5bb883a) uses the same math but returns `{value, unit}`, so the unit can be styled on its own.
  So "2 MB" shows on Trash, and "2.4 MB" shows on Home and Protection.
- `useLibraryQuery` sends `library_id` and `useCoreQuery` does not. Both live in PI/contexts/SpacedriveContext and come from spacedriveapp/spacedrive-interface:packages/ts-client/src/hooks/useQuery.ts@5bb883a. [data.md](data.md) has the details.
- Sidebar entry points (shell chrome area) are in spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:408-443@5bb883a:
  - Screenshots `/collection/screenshots` (Camera)
  - Videos `/videos` (FilmStrip)
  - Storage `/sources` (HardDrives), which also stays active on `/sources/adapters` and `/analyzer`
  - Protection `/redundancy` (ShieldCheck)
  - Trash `/trash` (Trash)
  Tag rows link to `/tag/{id}` (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:557@5bb883a). Extension views link to `/extensions/{id}/{view}` (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:593@5bb883a). Configurable layout items map to `/collection/recent`, `/file-kinds`, `/redundancy`, `/collection/{slug}` and `/tag/{id}` (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/layoutItemUtils.ts:146-170@5bb883a).


## Route table

| Path | Component | Kind | Source |
|---|---|---|---|
| `/` (index) | `Overview` | Page | spacedriveapp/spacedrive-interface:packages/interface/src/router.tsx:30-33@5bb883a |
| `/explorer` | `ExplorerView` | Explorer (explorer agents) | spacedriveapp/spacedrive-interface:packages/interface/src/router.tsx:34-37@5bb883a |
| `/favorites` | inline div "Favorites (coming soon)" | Placeholder | spacedriveapp/spacedrive-interface:packages/interface/src/router.tsx:38-45@5bb883a |
| `/recents` | `RecentsView` | Explorer mode (explorer agents) | spacedriveapp/spacedrive-interface:packages/interface/src/router.tsx:46-49@5bb883a |
| `/file-kinds` | `FileKindsView` | Page | spacedriveapp/spacedrive-interface:packages/interface/src/router.tsx:50-53@5bb883a |
| `/videos` | `VideosView` | Explorer, filtered mode | spacedriveapp/spacedrive-interface:packages/interface/src/router.tsx:54-57@5bb883a |
| `/collection/:slug` | `CollectionView` | Explorer, collection mode | spacedriveapp/spacedrive-interface:packages/interface/src/router.tsx:58-61@5bb883a |
| `/analyzer` | `AnalyzerView` | Page | spacedriveapp/spacedrive-interface:packages/interface/src/router.tsx:62-65@5bb883a |
| `/tag/:tagId` | `TagView` | Explorer, tag mode | spacedriveapp/spacedrive-interface:packages/interface/src/router.tsx:66-69@5bb883a |
| `/sources` | `SourcesHome` | Page | spacedriveapp/spacedrive-interface:packages/interface/src/router.tsx:70-73@5bb883a |
| `/sources/adapters` | `AdaptersScreen` | Page | spacedriveapp/spacedrive-interface:packages/interface/src/router.tsx:74-77@5bb883a |
| `/sources/:sourceId` | `SourceDetail` (or `SourceMediaView` for photo sources) | Page or explorer | spacedriveapp/spacedrive-interface:packages/interface/src/router.tsx:78-81@5bb883a |
| `/trash` | `TrashView` | Page | spacedriveapp/spacedrive-interface:packages/interface/src/router.tsx:82-85@5bb883a |
| `/redundancy` | `RedundancyDashboard` | Page | spacedriveapp/spacedrive-interface:packages/interface/src/router.tsx:86-92@5bb883a |
| `/redundancy/at-risk` | `AtRiskFiles` | Explorer, filtered mode | spacedriveapp/spacedrive-interface:packages/interface/src/router.tsx:93-96@5bb883a |
| `/redundancy/compare` | `CompareVolumes` | Page plus explorer | spacedriveapp/spacedrive-interface:packages/interface/src/router.tsx:97-100@5bb883a |
| `/redundancy/duplicates` | `DuplicatesView` | Page | spacedriveapp/spacedrive-interface:packages/interface/src/router.tsx:101-104@5bb883a |
| `/search` | inline div "Search (coming soon)" | Placeholder | spacedriveapp/spacedrive-interface:packages/interface/src/router.tsx:107-114@5bb883a |
| `/activity` | `JobsScreen` | Page (shell chrome / jobs agent) | spacedriveapp/spacedrive-interface:packages/interface/src/router.tsx:115-118@5bb883a |
| `/jobs` | `<Navigate to="/activity" replace />` | Redirect | spacedriveapp/spacedrive-interface:packages/interface/src/router.tsx:119-122@5bb883a |
| `/daemon` | `DaemonManager` | Page | spacedriveapp/spacedrive-interface:packages/interface/src/router.tsx:123-126@5bb883a |
| `/extensions/:extensionId/:viewId` | `ExtensionView` | Page (extension bundle) | spacedriveapp/spacedrive-interface:packages/interface/src/router.tsx:127-130@5bb883a |

The two placeholders render `text-ink flex h-full items-center justify-center` with the literal text (spacedriveapp/spacedrive-interface:packages/interface/src/router.tsx:41-43, 110-112@5bb883a). They have no unknown-path catch-all route.

Five routes are explorer modes. The route component only switches the shared explorer context into a mode and then renders `<ExplorerView />`. The explorer pages cover the listing, selection and views. Each mode feeds one query in spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts@5bb883a:

| Route | Context call | Query | Input | Source |
|---|---|---|---|---|
| `/tag/:tagId` | `enterTagMode(tagId)` / `exitTagMode()` | `query:files.by_tag` | `{tag_id, include_children: true}` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:245-258@5bb883a |
| `/collection/:slug` | `enterCollectionMode(slug)` | `query:files.collection_listing` | `{slug, limit: null}` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:261-271@5bb883a |
| `/sources/:id` (photo) | `enterSourceMode(sourceId)` | `query:sources.media_listing` | `{source_id, limit: 2000, offset: 0}` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:274-284@5bb883a |
| `/videos`, `/redundancy/at-risk`, `/redundancy/compare` | `enterFilteredMode(filters, label, footage?)` | `query:search.files` | `{query: "", scope: "Library", filters, mode: "Fast", sort: {field, direction: "Desc"}, pagination: {limit: 1000, offset: 0}}` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:142-173, 232-237@5bb883a |

The filtered sort field maps the explorer sort as name to Name, size to Size, modified to ModifiedAt, and type to Size. It falls back to Size (spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:145-157@5bb883a). The context actions dispatch `ENTER_*_MODE` and `EXIT_*_MODE` (spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/context.tsx:968-1000@5bb883a).

## 7. Tag (`/tag/:tagId`)

### Looks

- The full explorer with no page chrome of its own. The route renders `<ExplorerView />` (spacedriveapp/spacedrive-interface:packages/interface/src/routes/tag/index.tsx:23@5bb883a). The title, path bar and views belong to the explorer agents.
- The tab title becomes "Tag: {first 8 characters of id}..." (spacedriveapp/spacedrive-interface:packages/interface/src/components/TabManager/TabManagerContext.tsx:30-33@5bb883a; shell chrome area).

### Behavior

- On mount, and whenever `tagId` changes, the page calls `enterTagMode(tagId)`. Cleanup calls `exitTagMode()` (spacedriveapp/spacedrive-interface:packages/interface/src/routes/tag/index.tsx:14-21@5bb883a).
- The listing is `files.by_tag {tag_id, include_children: true}`, so `Camera` also lists files tagged `Camera/Leica` (spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:243-258@5bb883a).
- Entry points: sidebar tag rows (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:557@5bb883a) and configurable sidebar items (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/layoutItemUtils.ts:170@5bb883a).

### Source

| What | File:line |
|---|---|
| Route | spacedriveapp/spacedrive-interface:packages/interface/src/router.tsx:66-69@5bb883a |
| Page | spacedriveapp/spacedrive-interface:packages/interface/src/routes/tag/index.tsx:10-24@5bb883a |
| Query | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:245-258@5bb883a |
| Mode actions | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/context.tsx:995-1000@5bb883a |

### Wire ops

| Wire string | Input | Output | Call site |
|---|---|---|---|
| `query:files.by_tag` (library), normalized on `file` | `{tag_id, include_children: true}` | `GetFilesByTagOutput` (files) | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:253-258@5bb883a |

### Replicate

- [ ] **R-RTE-1** Explorer in tag mode, including child tags, with the default view mode the explorer chooses.
- [ ] **R-RTE-2** Leave tag mode when the route unmounts.

### Known gaps

| Gap | Source | Call |
|---|---|---|
| **G-RTE-1** The tab title shows a truncated UUID, not the tag name. | spacedriveapp/spacedrive-interface:packages/interface/src/components/TabManager/TabManagerContext.tsx:30-33@5bb883a | replicate-as-is (shell chrome owns it) |

### States to compare in the React app

- Tag a file in Photos (inspector "+ Add tags"), then click the tag in the sidebar.

## 8. Collection (`/collection/:slug`)

### Looks

- The full explorer. The default view mode is `media` for the slugs `screenshots` and `screen-recordings`, and `grid` for the rest (spacedriveapp/spacedrive-interface:packages/interface/src/routes/collection/index.tsx:14, 29-33@5bb883a).

### Behavior

- The page calls `enterCollectionMode(slug)` in a layout effect, so the mode is set before the first paint, and calls `exitCollectionMode()` on cleanup (spacedriveapp/spacedrive-interface:packages/interface/src/routes/collection/index.tsx:20-27@5bb883a).
- The listing is `files.collection_listing {slug, limit: null}`, files identified at index time (spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:260-271@5bb883a).
- Entry points: the sidebar "Screenshots" item goes to `/collection/screenshots` (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:408-413@5bb883a). The Recents layout item maps to `/collection/recent` (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/layoutItemUtils.ts:146@5bb883a). The `/recents` route is a separate explorer view (spacedriveapp/spacedrive-interface:packages/interface/src/router.tsx:46-49@5bb883a).

### Source

| What | File:line |
|---|---|
| Route | spacedriveapp/spacedrive-interface:packages/interface/src/router.tsx:58-61@5bb883a |
| Page | spacedriveapp/spacedrive-interface:packages/interface/src/routes/collection/index.tsx:14-34@5bb883a |
| Query | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:261-271@5bb883a |

### Wire ops

| Wire string | Input | Output | Call site |
|---|---|---|---|
| `query:files.collection_listing` (library), normalized on `file` | `{slug, limit: null}` | `CollectionListingOutput` (files) | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:266-271@5bb883a |

### Replicate

- [ ] **R-RTE-3** Explorer in collection mode with media as the default for screenshots and screen recordings, and grid otherwise.

### Known gaps

| Gap | Source | Call |
|---|---|---|
| **G-RTE-2** `limit: null` loads the whole collection in one call. | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:263@5bb883a | known gap |

### States to compare in the React app

- Sidebar "Screenshots" on the Demo library. It is probably empty, which shows the explorer empty state.

## 9. Videos (`/videos`)

### Looks

- The top bar center slot has an 18 px bold FilmStrip in `text-ink-dull`, "Videos" in `text-ink text-sm font-semibold`, and two toggle pills: "Has transcript" and "Analyzed" (spacedriveapp/spacedrive-interface:packages/interface/src/routes/videos/index.tsx:24-27, 61-96@5bb883a).
  - The pill base is `rounded-full border px-2.5 py-0.5 text-xs font-medium`.
  - Active: `border-accent bg-accent/15 text-ink`. Inactive: `border-app-line text-ink-dull hover:text-ink`. Each pill sets `aria-pressed`.
- The body is the full explorer (line 97).

### Behavior

- It works as a saved search. The page calls `enterFilteredMode({...EMPTY_SEARCH_FILTERS, content_types: ["video"]}, "Videos", {transcript, analyzed})` whenever a pill changes (spacedriveapp/spacedrive-interface:packages/interface/src/routes/videos/index.tsx:19-22, 35-37@5bb883a).
- The pills toggle the URL params `transcript` and `analyzed` (value "1") with `replace: true`, so the narrowed view survives a reload (lines 51-60).
- The sort is set to modified once on mount, newest first (lines 41-46). The page exits filtered mode on unmount (line 48).
- With no pill on, the listing is `search.files` with the filtered input (spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:232-237@5bb883a). With a pill on, `useFootageSearch` pages through the whole search in pages of 1000. It then fetches footage summaries for those paths and keeps only files whose summary has a transcript (for "Has transcript") or non-null `analyzed_shots` (for "Analyzed"). Files with no summary are dropped. The result is cached for 30 s (spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:449-494@5bb883a; summaries from spacedriveapp/spacedrive-interface:packages/interface/src/components/Footage/useFootage.ts:170@5bb883a).

### Source

| What | File:line |
|---|---|
| Route | spacedriveapp/spacedrive-interface:packages/interface/src/router.tsx:54-57@5bb883a |
| Page | spacedriveapp/spacedrive-interface:packages/interface/src/routes/videos/index.tsx:19-100@5bb883a |
| Footage filter | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:228-241, 449-494@5bb883a |
| Footage summaries | spacedriveapp/spacedrive-interface:packages/interface/src/components/Footage/useFootage.ts:170@5bb883a (panels.md section 2) |

### Wire ops

| Wire string | Input | Output | Call site |
|---|---|---|---|
| `query:search.files` (library) | filtered input with `filters.content_types: ["video"]`, sort ModifiedAt Desc, limit 1000 (or pages of 1000 when a pill is on) | `files` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:232-237, 467-476@5bb883a |
| `query:media.footage.summaries` (library) | `{paths}` | summaries with `transcript`, `analyzed_shots` | spacedriveapp/spacedrive-interface:packages/interface/src/components/Footage/useFootage.ts:170@5bb883a via spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:477-481@5bb883a |

### Replicate

- [ ] **R-RTE-4** Title with the FilmStrip and two URL-backed pills.
- [ ] **R-RTE-5** A video-only library search sorted by modified, with footage filtering done on the client after fetching all pages.
- [ ] **R-RTE-6** The inspector Footage section and Quick Preview work as in any folder (panels.md sections 2 and 3).

### Known gaps

| Gap | Source | Call |
|---|---|---|
| **G-RTE-3** With a pill on, the client pages through every video before showing anything. | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:451-476@5bb883a | known gap |
| **G-RTE-4** Without a pill, the list stops at 1000 videos. | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:168-171@5bb883a | known gap |

### States to compare in the React app

- Sidebar "Videos" on the Demo library (the Videos folder content).
- Each pill toggled on (likely empty in the demo).

## 10. Extension view (`/extensions/:extensionId/:viewId`)

### Looks

- No top bar items. When the view is found and loads, the page is a plain host `div` (`text-ink h-full w-full`, `data-extension-view="{ext}:{view}"`) that the bundle fills (spacedriveapp/spacedrive-interface:packages/interface/src/routes/extension/index.tsx:143-149@5bb883a).
- When `extensions.list` has answered but no view matches, the page shows a centered "This extension view is not loaded." in `text-ink-dull` (lines 129-135).
- When the bundle import or `mount` fails, the page shows the error string, centered, in `text-ink-dull` (lines 136-142).

### Behavior

- The page finds the view in `extensions.list` by extension id and view id (lines 59-62). The bundle URL is `{serverUrl}/extension/{encodeURIComponent(id)}/{bundle}`, or null when there is no server URL (spacedriveapp/spacedrive-interface:packages/interface/src/contexts/ServerContext.tsx:208-216@5bb883a).
- It dynamically imports the bundle and calls `module.mount(el, ctx)`. If the module has no `mount`, the error reads "the module exports no mount(el, ctx) function". The return value of `mount` is kept as an unmount callback. On cleanup the page calls it and empties the host element (spacedriveapp/spacedrive-interface:packages/interface/src/routes/extension/index.tsx:106-123@5bb883a).
- `ViewContext` (lines 28-46, 78-105):
  - `extensionId`, `libraryId`
  - `readModels(model, limit)` uses `extensions.models`
  - `runJob(job, state)` uses `extensions.run_job` with `job: "{extensionId}:{job}"`
  - `listTags()` uses `tags.search {query: "", limit: null}`
  - `filesByTag(tagId)` uses `files.by_tag {tag_id, include_children: true}`
  - `buildSidecarUrl`
- The bundle remounts when the URL, extension id, view id or library changes (line 127).
- The sidebar lists views under each extension (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:593@5bb883a). The extension host is in core (`core/src/infra/extension/`).

### Source

| What | File:line |
|---|---|
| Route | spacedriveapp/spacedrive-interface:packages/interface/src/router.tsx:127-130@5bb883a |
| Page | spacedriveapp/spacedrive-interface:packages/interface/src/routes/extension/index.tsx:55-150@5bb883a |
| ViewContext contract | spacedriveapp/spacedrive-interface:packages/interface/src/routes/extension/index.tsx:28-48@5bb883a |
| Bundle URL | spacedriveapp/spacedrive-interface:packages/interface/src/contexts/ServerContext.tsx:208-216@5bb883a |

### Wire ops

| Wire string | Input | Output | Call site |
|---|---|---|---|
| `query:extensions.list` (core) | `{}` | `extensions[].{id, views[].{id, title, bundle}}` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/extension/index.tsx:59@5bb883a |
| `query:extensions.models` (library) | `{extension_id, model, limit}` | `rows` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/extension/index.tsx:82-86@5bb883a |
| `action:extensions.run_job.input` | `{job: "{ext}:{job}", state}` | `job_id` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/extension/index.tsx:66, 88-89@5bb883a |
| `query:tags.search` (library) | `{query: "", limit: null}` | `tags` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/extension/index.tsx:91-95@5bb883a |
| `query:files.by_tag` (library) | `{tag_id, include_children: true}` | `files` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/extension/index.tsx:98-102@5bb883a |

### Replicate

- [ ] **R-RTE-7** GPUI cannot run a JS bundle. This route needs a decision, either a web view host or a native extension-view contract. Keep the three visible states: not loaded, error, and mounted.
- [ ] **R-RTE-8** Keep the ViewContext operations and their wire calls.

### Known gaps

| Gap | Source | Call |
|---|---|---|
| **G-RTE-5** After an error, the host `div` is not rendered. The effect then exits early (`!el`) before `setError(null)`, so moving to another view in the same mounted route keeps the old error. | spacedriveapp/spacedrive-interface:packages/interface/src/routes/extension/index.tsx:72-77, 136-142@5bb883a | known gap |
| **G-RTE-6** While `extensions.list` loads, or with no server URL, the page is an empty host with no loading text. | spacedriveapp/spacedrive-interface:packages/interface/src/routes/extension/index.tsx:63, 129, 143-149@5bb883a | known gap |

### States to compare in the React app

- Needs a daemon built with the `wasm` feature and an extension with a view. Likely unreachable in the web demo. Capture "This extension view is not loaded." by visiting `/extensions/x/y`.

## 12. Other routes in the table

- `/favorites` and `/search` are placeholders with the text "Favorites (coming soon)" and "Search (coming soon)" (spacedriveapp/spacedrive-interface:packages/interface/src/router.tsx:38-45, 107-114@5bb883a).
- `/recents` is `RecentsView`. It uses the explorer's recents query `search.files` sorted by IndexedAt Desc, limit 100 (spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:176-205@5bb883a). The explorer agents own it.
- `/activity` is `JobsScreen`, and `/jobs` redirects there (spacedriveapp/spacedrive-interface:packages/interface/src/router.tsx:115-122@5bb883a). The jobs/activity area owns it.
- `/explorer` belongs to the explorer agents.
- Quick Preview has a separate desktop window route, `/quick-preview`, in the Tauri app router, not here (spacedriveapp/spacedrive-interface:apps/tauri/src/App.tsx:41, 266-272@5bb883a; panels.md section 3).
