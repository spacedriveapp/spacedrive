# Storage (Sources)

Part of the [React UI reference](README.md). The Storage pages: drives, replicas and adapter sources, the Adapters page, and the source detail page.

Replicate items are numbered `R-STOR-n` and known gaps `G-STOR-n`. Cite them in GPUI pull requests and tick the page in [PARITY.md](PARITY.md).

## Screenshots

Captured from the React web build against the demo library at 1280 by 800, 1x. See [README.md](README.md#screenshots) for how they were made.

| State | Dark | Light |
|---|---|---|
| Storage (`/sources`) | ![storage, dark](shots/storage--dark.webp) | ![storage, light](shots/storage--light.webp) |
| Adapters (`/sources/adapters`) | ![storage-adapters, dark](shots/storage-adapters--dark.webp) | ![storage-adapters, light](shots/storage-adapters--light.webp) |

## 2. Sources (`/sources`, "Storage")

This covers the Storage home, the Adapters screen (`/sources/adapters`) and a source's detail page (`/sources/:sourceId`).

### Looks

Storage home (spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/index.tsx@5bb883a):
- Top bar left: a `CircleButton` with ArrowLeft that calls `navigate(-1)`, then `h1` "Storage" in `text-ink text-xl font-bold` (lines 61-72).
- Top bar right, in order (lines 76-109):
  - A `SearchBar` (primitives), 256 px wide (`w-64`), placeholder "Search sources...". Its value is fixed to "" and its handlers do nothing.
  - A `CircleButton` with ChartPieSlice, titled "Storage usage", that goes to `/analyzer`.
  - A `CircleButton` with Plus, titled "Add Source", that opens a new tab "Adapters" at `/sources/adapters`.
- Body: `p-6` (line 113).
  - Loading: a centered "Loading..." in `text-ink-faint text-sm` with `py-20` (lines 114-118).
  - Error: a box `rounded-lg border border-red-400/20 p-4` with "Failed to load sources: {error}" in `text-sm text-red-400` (lines 120-126).
  - Empty, when the total of adapter, drive and replica sources is 0 (lines 128-144):
    - "No storage yet" in `text-ink-dull text-sm`
    - "Track a folder, drive, server, or provider to get started" in `text-ink-faint mt-1 text-xs`
    - an accent button "Add Source" with classes `bg-accent hover:bg-accent-deep mt-4 rounded-lg px-3.5 py-1.5 text-sm font-medium text-white`
  - Grid: `grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-3`. Drive cards come first, then replica cards, then adapter source cards (lines 146-170).

All three card types share one shell: a `button` with `border-app-line bg-app-box hover:border-app-line/80 hover:bg-app-hover group relative rounded-lg border p-4 text-left transition-all`. The header row is `mb-3 flex items-center gap-3` and the footer row is `text-ink-faint flex items-center justify-between text-xs` (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/SourceCard.tsx:33-60@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/DriveSourceCard.tsx:62-103@5bb883a).

| Card | Icon tile | Title / subtitle | Badge | Footer left | Footer right | Source |
|---|---|---|---|---|---|---|
| DriveSourceCard (local filesystem) | 36 px `bg-app-selected/40 rounded-lg` with a HardDrive (20 px bold) in `text-ink-dull`, or `text-ink-faint` when not available | last path segment of `root` / "filesystem" | pill `bg-app-selected/40 text-ink-faint rounded-full px-2 py-0.5 text-[10px] font-medium`, showing "locked", "unmounted" or "offline" and/or "offline copy" or "catalog on the drive", comma-joined, with a 10 px Lock when locked | "{entry_count} items" or "indexing", plus " · {size}" | `lastSeenLabel(last_seen_secs)`: "just now" under 60 s, "{m}m ago", "{h}h ago", "{d}d ago" | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/DriveSourceCard.tsx:18-106@5bb883a |
| ReplicaSourceCard (paired device's filesystem source) | same | `name` / `device_label` or "paired device" | availability pill (if any) plus a second pill "replica" | "{item_count} items" | "synced just now", "synced {m}m ago", "{h}h ago", "{d}d ago", or "never synced" | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/ReplicaSourceCard.tsx:20-106@5bb883a |
| SourceCard (adapter source) | `SourceTypeIcon` md (32 px, `p-1.5`) using the adapter's SVG | `name` / `adapter_id` or `data_type` | `SourceStatusBadge`: a 6 px dot (`bg-accent animate-pulse` when syncing, `bg-red-400` on error, else `bg-ink-faint`) and the raw status text in `text-ink-faint text-[11px] font-medium` | "{n} item" or "{n} items" | "just now", "{m}m ago", "{h}h ago", "{d}d ago" under 30 days, else `toLocaleDateString()`, or "Never synced" | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/SourceCard.tsx:11-63@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/SourceStatusBadge.tsx:5-20@5bb883a |

The card title is `text-ink truncate text-sm font-medium` and the subtitle is `text-ink-faint text-xs` (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/DriveSourceCard.tsx:77-80@5bb883a). The card tooltip is the availability sentence, then the root, then the name (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/DriveSourceCard.tsx:61@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/ReplicaSourceCard.tsx:52-56@5bb883a).

SourceTypeIcon (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/SourceTypeIcon.tsx@5bb883a):
- Sizes: sm is `h-5 w-5 p-0.5`, md is `h-8 w-8 p-1.5` and lg is `h-10 w-10 p-2` (lines 7-11).
- With an SVG, it injects the markup into a `rounded-lg` box that stretches the svg to full size (lines 28-34).
- Without an SVG, it draws a `bg-accent/10 text-accent rounded-lg font-mono text-[10px] font-medium uppercase` tile with a short label (lines 37-44). The labels are: email "mail", file "doc", note "note", bookmark "link", history "time", markdown "md", session "term". Any other type shows its first 4 characters (lines 13-21).

Adapters screen (spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/Adapters.tsx@5bb883a):
- Top bar left: ArrowLeft `navigate(-1)`, then "Data Adapters" in `text-ink whitespace-nowrap text-xs font-medium` (lines 43-64).
- Top bar right: an `ExpandableSearchButton` with placeholder "Search adapters...", then a `CircleButton` with FolderOpen titled "Install adapter from directory" that does nothing (lines 66-94). ExpandableSearchButton belongs to the explorer behavior area.
- Body `p-6`. The states are:
  - "Loading..."
  - empty with no search: "No adapters installed" and "Adapters are loaded from the adapters directory on startup"
  - empty with a search: "No matching adapters"
  (lines 96-116)
- Grid `grid grid-cols-2 gap-3 lg:grid-cols-3` of buttons (lines 118-156). Each is `border-app-line bg-app-box hover:border-app-line/80 hover:bg-app-hover flex items-center gap-3 rounded-lg border p-3 text-left transition-all`. Inside are:
  - a SourceTypeIcon md
  - the name in `text-ink truncate text-sm font-medium`
  - a version chip "v{version}" in `bg-app-line/60 text-ink-faint rounded px-1.5 py-0.5 text-[10px]`
  - an "Update" chip in `rounded-full bg-blue-500/15 px-2 py-0.5 text-[10px] font-medium text-blue-400 ring-1 ring-blue-500/30`, shown when an update is available
  - the description (or data type) in `text-ink-faint mt-0.5 truncate text-xs`
  - "by {author}" in `text-ink-faint/70 mt-0.5 text-[11px]`
- Configure dialog, a custom overlay rather than the shared Dialog (lines 160-180):
  - The backdrop is `fixed inset-0 z-50 bg-black/40 backdrop-blur-sm`. The panel is `border-app-line bg-app-box w-full max-w-md rounded-xl border p-6 shadow-2xl`.
  - The header has a SourceTypeIcon sm and the adapter name in `text-ink text-sm font-semibold`.
  - The form (lines 301-365) starts with "Source Name" (placeholder "e.g., My {adapter}"). Then there is one input per config field: the label (with a red "*" when required), an optional `text-[11px]` description, and a `password` input for secret fields. The placeholder is "Default: {default}" when the field has a default.
  - Inputs are `border-app-line bg-app-input text-ink w-full rounded-md border px-3 py-2 text-sm focus:ring-1 focus:ring-accent`.
  - Buttons: an accent "Add & Sync" (`flex-1`) and a text "Cancel".
  - Errors show in a `rounded-md border border-red-400/20 p-2 text-xs text-red-400` box.
  - The form's loading text is "Loading...". A config load error reads "Failed to load config: {e}" (lines 262-276).
  - Result view (lines 278-298): "Source added" and the text `"Source created. Sync is running in the background \u2014 check the job manager for progress."`, with an accent "Done" button that closes and goes to `/sources`.

Source detail (spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/SourceDetail.tsx@5bb883a) for non-photo sources:
- Top bar left: an ArrowLeft back button that goes to `/sources`, then `SourcePathBar` (lines 219-243).
  - SourcePathBar is a 32 px pill with `border-app-line/50 bg-app-overlay/80 rounded-full border px-3 backdrop-blur-xl`.
  - It holds a 14 px Database icon, a "Sources" link in `text-sidebar-inkDull hover:text-sidebar-ink text-xs font-medium`, a 12 px CaretRight at 50% opacity, the source name in `text-sidebar-ink`, and "{n} items" in `text-ink-faint ml-1 text-[11px]` (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/SourcePathBar.tsx:15-38@5bb883a).
- Top bar right (lines 244-293):
  - an ExpandableSearchButton with placeholder "Search items..."
  - a Sync `CircleButton` (ArrowsClockwise, title "Sync"), shown active while the mutation is pending or `status === "syncing"`
  - a "More actions" DotsThree popover
- The popover is `!bg-app-box w-[200px] !rounded-lg !p-1`, bottom/end with an 8 px offset (lines 467-501). Its rows are `flex items-center gap-2 rounded-md px-2.5 py-1.5 text-sm hover:bg-app-hover`:
  - "Update adapter" (ArrowSquareUp 16 px `text-blue-400`; "Updating..." while pending), only when the source's adapter has an update
  - "Delete source" (Trash 16 px, `text-red-400`)
- Banner strip (lines 296-345): `border-app-line/30 space-y-2 border-b px-6 py-3`, shown when any banner applies.
  - Availability: `border-app-line bg-app-box rounded-lg border p-3` with a Lock (14 px bold) when locked, then `text-ink-dull text-xs` text. The text starts with the badge word in `text-ink font-medium` plus ".", followed by the availability sentence.
  - Update success: `border-accent/20` box, `text-accent text-xs`, reading "Updated {id}: v{old} → v{new}". When the schema changed it adds `" (schema changed \u2014 will migrate on next sync)"`.
  - Update or sync failure: a red box with "Update failed: {e}" or "Sync failed: {e}".
- List: a virtualized column with an estimated row height of 64 px and 20 rows of overscan (lines 132-144).
  - Each row is a `SourceDataRow`: `hover:bg-app-hover flex flex-col gap-0.5 rounded-lg px-3 py-2.5`.
  - The title is `text-ink truncate text-sm`, the subtitle `text-ink-faint truncate text-xs`, and the preview `text-ink-faint/70 truncate text-xs` with whitespace collapsed (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/SourceDataRow.tsx:22-55@5bb883a). A date slot exists but SourceDetail never passes it.
- List states (lines 347-399):
  - "Loading items..." while the first page loads
  - "No matching items" when a search matches nothing
  - "No items yet. Run a sync to populate." when the source has no items
  - "Loading more..." (`text-xs py-4`) while the next page loads
- Delete confirmation, a custom overlay (lines 402-449):
  - The backdrop is `bg-black/40 backdrop-blur-sm`. The panel is `max-w-sm rounded-xl border p-6 shadow-2xl`.
  - The text is "Delete source", then "This will permanently delete **{name}** and all its data." with the name in `text-ink-dull`. Any error shows in red.
  - Buttons: a bordered "Cancel", and "Delete" (or "Deleting...") in `bg-red-500 text-white hover:bg-red-500/80`.
- Whole-page loading shows "Loading..." (lines 192-198). An error or missing source shows "Failed to load source: {error or 'Not found'}" in a red box (lines 200-211).

Photo sources: when `source.data_type === "photo"`, the page renders `SourceMediaView` instead (spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/SourceDetail.tsx:213-215@5bb883a). That enters explorer source mode and renders `<ExplorerView defaultViewMode="media" />` (spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/SourceMediaView.tsx:10-21@5bb883a). The explorer agents own that view.

### Behavior

- The Storage home merges three lists (spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/index.tsx:19-55@5bb883a):
  - Adapter sources: `sources.list` minus `data_type === "filesystem"`.
  - Replica sources: filesystem sources with a `device_id`.
  - Drive sources: `core.index_status.sources`, the volume index's registry.
  The total of all three decides the empty state. The empty state is gated on `sources` being loaded (line 128).
- Clicking a drive card navigates to `/explorer?path={encodeURIComponent(JSON.stringify({Physical: {device_slug, path: root}}))}`, using the current device's slug (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/DriveSourceCard.tsx:50-56@5bb883a). A replica card uses its owner's slug from `devices.list` (spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/index.tsx:51-53, 159-163@5bb883a; ReplicaSourceCard.tsx). With no slug the click does nothing.
- Clicking an adapter source card navigates to `/sources/{id}` (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/SourceCard.tsx:32@5bb883a).
- Availability mapping (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/sourceAvailability.ts:14-66@5bb883a):
  - `volume_state` Locked gives locked, Unmounted gives unmounted, and Mounted gives available. Otherwise the source is available if `attached`, else offline.
  - Badges: "Locked", "Unmounted", "Offline", or none.
  - Sentences:
    - locked: "{Volume} is locked: its encryption key is not loaded. Files stay listed from the last index and cannot be opened until the key is loaded."
    - unmounted: "{Volume} is not mounted. Files stay listed from the last index and cannot be opened until it mounts."
    - offline: "The drive is not connected. Files stay listed from the last index."
  - The default volume name is "Its volume". The cards pass no volume name, so they always say "Its volume". The detail page passes the name from `volumes.list` (spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/SourceDetail.tsx:89-100@5bb883a), and only for filesystem sources.
- "Add Source" (top bar or empty state) calls `createTab('Adapters', '/sources/adapters')`, which opens a new tab rather than navigating (spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/index.tsx:104-106, 136-138@5bb883a).
- Adapters: the search filters by name, description and data type, case-insensitive (spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/Adapters.tsx:29-38@5bb883a). Clicking a card opens the configure overlay.
- Submit (spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/Adapters.tsx:218-260@5bb883a):
  1. Require a name ("Source name is required"). Then go through the fields: a required empty field gives "{field} is required" and empty optional fields are skipped.
  2. Convert `integer` with `parseInt`, `boolean` with `=== "true"`, and anything else as a string.
  3. Call `sources.create`, then `sources.sync` on the new id, then show the result.
  The submit button is disabled only while `sources.create` is pending.
- Source detail paging (spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/SourceDetail.tsx:61-190@5bb883a):
  - The first page is `sources.list_items {limit: 100, offset: 0}`. Later pages load with the same query at the current offset when the last virtual row is within 10 rows of the end. Paging stops when a page returns fewer than 100 items.
  - Paging pauses while a search is active. The search is client-side over title, subtitle and preview, so it only filters loaded rows (lines 120-129).
  - Changing `sourceId` resets the list (lines 77-81).
- The detail page sets the active tab title to the source name (spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/SourceDetail.tsx:112-117@5bb883a).
- Sync calls `sources.sync {source_id}`. Update calls `adapters.update {adapter_id}`, where the adapter must match `source.adapter_id` with `update_available` (lines 102-109, 263-289). Delete calls `sources.delete {source_id}` and navigates to `/sources` on success (lines 430-437).

### Source

| What | File:line |
|---|---|
| Routes | spacedriveapp/spacedrive-interface:packages/interface/src/router.tsx:70-81@5bb883a |
| Storage home | spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/index.tsx:16-174@5bb883a |
| Drive card | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/DriveSourceCard.tsx:18-106@5bb883a |
| Replica card | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/ReplicaSourceCard.tsx:20-106@5bb883a |
| Adapter source card | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/SourceCard.tsx:11-63@5bb883a |
| Status badge | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/SourceStatusBadge.tsx:5-20@5bb883a |
| Type icon | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/SourceTypeIcon.tsx:7-46@5bb883a |
| Availability | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/sourceAvailability.ts:12-66@5bb883a |
| Adapter icon lookup | spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useAdapterIcons.ts@5bb883a (`adapters.list`, `icon_svg` by id) |
| Adapters screen | spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/Adapters.tsx:16-184@5bb883a |
| Configure form | spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/Adapters.tsx:186-367@5bb883a |
| Source detail | spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/SourceDetail.tsx:31-452@5bb883a |
| More actions popover | spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/SourceDetail.tsx:454-504@5bb883a |
| Path pill | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/SourcePathBar.tsx:9-39@5bb883a |
| Item row | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/SourceDataRow.tsx:8-55@5bb883a |
| Photo source | spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/SourceMediaView.tsx:10-21@5bb883a |
| Sidebar icon per source (shell chrome / icons area) | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/sourceIcon.ts:36-73@5bb883a, used only by spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:59@5bb883a |

### Wire ops

| Wire string | Input | Output fields used | Call site |
|---|---|---|---|
| `query:sources.list` (library) | `{data_type: null}` | `SourceInfo[]`: `id, name, data_type, adapter_id, item_count, last_synced, status, root, device_id, device_label, attached, volume_state` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/index.tsx:23-26@5bb883a |
| `query:core.index_status` (core) | `{}` | `sources[]` (`IndexSourceInfo`: `id, root, attached, volume_state, last_seen_secs, entry_count, total_bytes, catalog`) | spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/index.tsx:39-42@5bb883a |
| `query:devices.list` (library) | `{include_offline: true, include_details: false, show_paired: true}`, normalized on `device` | `id, slug, is_current` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/index.tsx:44-48@5bb883a |
| `query:adapters.list` (library) | `{}` | `AdapterInfo[]`: `id, name, description, version, author, data_type, icon_svg, update_available` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/Adapters.tsx:20-23@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/SourceDetail.tsx:83-86@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useAdapterIcons.ts@5bb883a |
| `query:adapters.config` (library) | `{adapter_id}` | `AdapterConfigField[]`: `key, name, description, field_type, required, secret, default` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/Adapters.tsx:197-204@5bb883a |
| `action:sources.create.input` | `{name, adapter_id, config}` | `id` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/Adapters.tsx:206, 243-247@5bb883a |
| `action:sources.sync.input` | `{source_id}` | `JobReceipt` (unused) | spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/Adapters.tsx:207, 250-252@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/SourceDetail.tsx:102, 266-268@5bb883a |
| `query:sources.get` (library) | `{source_id}` | `SourceInfo` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/SourceDetail.tsx:52-59@5bb883a |
| `query:sources.list_items` (library) | `{source_id, limit: 100, offset}` | `SourceItem[]`: `id, title, preview, subtitle` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/SourceDetail.tsx:62-65, 147-157@5bb883a |
| `query:volumes.list` (library) | `{filter: "All"}`, only for filesystem sources | `volumes[].{id, name}` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/SourceDetail.tsx:89-92@5bb883a |
| `action:adapters.update.input` | `{adapter_id}` | `adapter_id, old_version, new_version, schema_changed` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/SourceDetail.tsx:104, 286@5bb883a |
| `action:sources.delete.input` | `{source_id}` | none used | spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/SourceDetail.tsx:103, 430-437@5bb883a |
| `query:sources.media_listing` (photo sources, via the explorer) | `{source_id, limit: 2000, offset: 0}` | files | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:274-284@5bb883a |

### Replicate

- [ ] **R-STOR-1** Storage top bar: back, the "Storage" title, a 256 px search field that is visible but inert, the usage button to `/analyzer`, and Add Source, which opens a new tab to Adapters.
- [ ] **R-STOR-2** Merge three lists in the order drives, replicas, adapter sources, in a 1, 2 or 3 column grid with a 12 px gap.
- [ ] **R-STOR-3** The three card types from the table, sharing one shell, with each card's exact relative-time wording.
- [ ] **R-STOR-4** Availability badge, sentence and lock icon logic from sourceAvailability.ts.
- [ ] **R-STOR-5** Empty, loading and error states with the copy above.
- [ ] **R-STOR-6** Adapters grid with version and Update chips, client-side search, and an Install button that does nothing.
- [ ] **R-STOR-7** Configure overlay: a name plus dynamic fields (secret fields as password inputs), validation messages, type coercion, then create, then sync, then the result view.
- [ ] **R-STOR-8** Source detail: the path pill, search, the Sync button that stays active while syncing, the more-actions popover (Update only when available), banners, the virtualized 64 px rows with infinite paging of 100, the list states, and the delete confirmation.
- [ ] **R-STOR-9** Photo sources open the explorer in media mode instead of the list.
- [ ] **R-STOR-10** Set the tab title to the source name on the detail page.

### Known gaps

| Gap | Source | Call |
|---|---|---|
| **G-STOR-1** The Storage search bar is inert (`value=""`, `onChange={() => {}}`). | spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/index.tsx:78-84@5bb883a | replicate-as-is |
| **G-STOR-2** "Install adapter from directory" does nothing (code TODO). | spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/Adapters.tsx:85-91@5bb883a | replicate-as-is |
| **G-STOR-3** SourcePathBar's "Sources" link uses the dead `text-sidebar-inkDull`. The intended color is sidebar-ink-dull, but it renders at the inherited sidebar-ink. | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/SourcePathBar.tsx:23@5bb883a | A maintainer decides whether to use the intended or the rendered color. |
| **G-STOR-4** Cards never pass a volume name, so tooltips say "Its volume is locked...". | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/DriveSourceCard.tsx:61@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/ReplicaSourceCard.tsx:52-56@5bb883a | replicate-as-is |
| **G-STOR-5** DriveSourceCard and ReplicaSourceCard are near duplicates with different time wording ("5m ago" vs "synced 5m ago"). | both files | replicate-as-is |
| **G-STOR-6** The detail search filters only loaded rows and pauses paging. | spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/SourceDetail.tsx:120-129, 180@5bb883a | known gap |
| **G-STOR-7** The ConfigureForm result check `result.startsWith("Sync failed")` can never be true, because errors go to `error`, not `result`. | spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/Adapters.tsx:254-259, 279@5bb883a | replicate-as-is (no error result view) |
| **G-STOR-8** `adaptersRaw as any[]` drops the generated type. | spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/Adapters.tsx:24@5bb883a | Use `AdapterInfo` in GPUI. |
| **G-STOR-9** A sync or create failure after `sources.create` succeeds leaves the dialog open with an error, though the source exists. | spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/Adapters.tsx:243-259@5bb883a | known gap |
| **G-STOR-10** The page title is "Storage", the sidebar label is "Storage", and the add tab is titled "Adapters" while the screen says "Data Adapters". | spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/index.tsx:69-71@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/Adapters.tsx:60-62@5bb883a | replicate-as-is |

### States to compare in the React app

- Storage home on the Demo library, showing the Demo Home drive card (and any adapter sources).
- Hover on a drive card.
- Adapters screen (the Plus button). If no adapters are installed, the "No adapters installed" state.
- The configure overlay for any installed adapter, both empty and with a validation error.
- A source detail for an adapter source if the demo has one, including the more-actions popover and the delete confirmation. Otherwise note it as unreachable in the demo.
- Locked, unmounted or offline badges need a drive in that state; they are likely unreachable in the web demo.
