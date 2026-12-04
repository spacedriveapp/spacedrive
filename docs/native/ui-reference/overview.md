# Home (Overview)

Part of the [React UI reference](README.md). The Home page at `/`: hero stats, device panels and volume bars.

Replicate items are numbered `R-HOME-n` and known gaps `G-HOME-n`. Cite them in GPUI pull requests and tick the page in [PARITY.md](PARITY.md).

## Screenshots

Captured from the React web build against the demo library at 1280 by 800, 1x. See [README.md](README.md#screenshots) for how they were made.

| State | Dark | Light |
|---|---|---|
| Home (`/`) on the demo library | ![home, dark](shots/home--dark.webp) | ![home, light](shots/home--light.webp) |
| Add Storage dialog from Home | ![add-storage-dialog, dark](shots/add-storage-dialog--dark.webp) | ![add-storage-dialog, light](shots/add-storage-dialog--light.webp) |

## 1. Overview (`/`, "Home")

### Looks

- Top bar: the left slot has `h1` "Home" in `text-ink text-xl font-bold` (packages/interface/src/routes/overview/OverviewTopBar.tsx:28-32@723724b). The right slot has a `CircleButton` with a Plus icon and the label "Add Storage", forced to an accent fill with `!bg-accent hover:!bg-accent-deep !text-white` (packages/interface/src/routes/overview/OverviewTopBar.tsx:34-46@723724b). The component ignores the `libraryName` prop on purpose: "Home owns the first storage action; library scope lives in the sidebar" (packages/interface/src/routes/overview/OverviewTopBar.tsx:11-12@723724b).
- Body: a column `flex flex-col h-full overflow-hidden`, then a scroller `flex-1 overflow-auto p-3 space-y-4` that holds HeroStats and then DevicePanel (packages/interface/src/routes/overview/index.tsx:46-72@723724b).
- HeroStats (packages/interface/src/routes/overview/HeroStats.tsx@723724b):
  - A `px-8 py-8` block holding one horizontal row `flex gap-8 overflow-x-auto` with no scrollbar (`scrollbar-hide`, `scrollbarWidth: none`) (lines 87, 103-108).
  - Each StatCard is `min-w-[280px] flex-shrink-0` and holds a `flex gap-3` row. On the left is a 40 px icon image at 80% opacity. On the right are the value in `text-ink mb-1 text-3xl font-bold`, the label in `text-ink-dull mb-1 text-xs` and the subtitle in `text-ink-faint text-xs` (lines 290-320).
  - Units after a byte value are `text-ink-faint text-xl` (for example lines 120-125).
  - When the row overflows, a 96 px wide gradient fade appears at each scrollable edge (`bg-gradient-to-r from-app to-transparent`, `w-24`, `z-10`). A `CircleButton` with CaretLeft or CaretRight sits `left-2` or `right-2`, centered vertically (lines 90-100, 253-263).

Seven cards, in order:

| # | Icon (webp) | Value | Label | Subtitle | Source |
|---|---|---|---|---|---|
| 1 | Devices | `total_capacity` as "{value} {unit}" | "Total Storage" | accent "{used} {unit}" plus " used" (unit `text-accent/70 text-[10px]`) | packages/interface/src/routes/overview/HeroStats.tsx:109-140@723724b |
| 2 | Indexed | `total_files.toLocaleString()` | "Files Indexed" | "{n} unique files", or "content hashing pending" when `unique_content_count` is 0 | packages/interface/src/routes/overview/HeroStats.tsx:142-157@723724b |
| 3 | Mobile | `device_count` | "Connected Devices" | "registered in library" | packages/interface/src/routes/overview/HeroStats.tsx:159-171@723724b |
| 4 | Database | `database_size` | "Library Size" | "database on disk" | packages/interface/src/routes/overview/HeroStats.tsx:173-197@723724b |
| 5 | Storage | `sidecar_size` | "Sidecar Storage" | "{sidecar_count} files generated" | packages/interface/src/routes/overview/HeroStats.tsx:199-219@723724b |
| 6 | Database | `source_count` | "Sources" | "kept in this library" | packages/interface/src/routes/overview/HeroStats.tsx:221-234@723724b |
| 7 | Tags | `tag_count` | "Tags" | "organization labels" | packages/interface/src/routes/overview/HeroStats.tsx:236-249@723724b |

Used storage is `total_capacity - available_capacity` (packages/interface/src/routes/overview/index.tsx:52-55@723724b). The `progress`, `color` and `badge` props are passed but never drawn: `progress: _progress` and `color: _color` are unused, and no card passes `badge` (packages/interface/src/routes/overview/HeroStats.tsx:280-296@723724b).

- DevicePanel (packages/interface/src/routes/overview/DevicePanel.tsx@723724b):
  - A masonry of device cards, 3 columns by default, 2 at a window width of 1600 px or less, and 1 at 1000 px or less (lines 203-215). The breakpoints are window widths, not container widths (`window.innerWidth <= breakpoint` in react-masonry-css 1.0.16). The gutter is `-ml-4` on the row and `pl-4` on each column.
  - Device card: `bg-app-darkBox border-app-line mb-4 overflow-hidden rounded-xl border` (line 367). `bg-app-darkBox` is a dead class, so the body has no fill and shows the app background through it.
  - The card header is `bg-app-box border-b px-6 py-4` (line 369).
    - Left side: a 32 px device icon from `getDeviceIcon(device)` at 80% opacity, or a duotone HardDrive when there is none (lines 373-384). Next to it, the name in `text-ink truncate text-base font-semibold` (default "Unknown Device") and a ConnectionBadge. Under them, `text-ink-dull text-sm` reads "Loading volumes..." or "{n} volume(s)" (lines 385-401).
    - Right side: the CPU model in `text-ink text-right text-xs font-medium`. Below it is a `text-[11px] text-ink-dull` row with a Cpu icon and core count (`max(physical, logical)`, title "{p} Cores / {l} Threads") and a Memory icon with total RAM (title "{ram} Total Memory"). Both icons are 14 px duotone at 50% opacity (lines 406-448).
    - A missing CPU model on an Apple Mobile device is replaced by the literal "Apple A16 Bionic" (lines 350-354).
  - ConnectionBadge is wrapped in a Tooltip with the description and draws an icon or a 2 px dot plus a `text-ink-dull text-xs font-medium` label (lines 266-320).

| State | Label | Tooltip | Mark |
|---|---|---|---|
| current device | "This device" | "This is your current device" | none |
| LocalNetwork | "Local" | "Connected via local network" | WifiHigh 12 px |
| DirectInternet | "Direct" | "Connected directly via internet" | `bg-blue-500` dot |
| Tailscale | "Tailscale" | "Connected directly over your Tailscale network" | `bg-indigo-400` dot |
| RelayProxy | "Relay" | "Connected via relay proxy" | `bg-yellow-500` dot |
| offline | "Offline" | "Device is currently offline" | WifiSlash 12 px |

The state is `current ? 'Current' : online ? method : 'Offline'`, and a missing `connection_method` defaults to LocalNetwork (packages/interface/src/routes/overview/DevicePanel.tsx:267-301, 390-394@723724b).

  - Card body: if the device has running or paused jobs, a strip `border-app-line bg-app/50 space-y-2 border-b px-3 py-3` lists JobCards with pause, resume and cancel (lines 455-468). The JobCard look belongs to the jobs/activity area. After that comes `space-y-3 px-3 py-3` with the device's VolumeBars, then any SourceRows (lines 471-497).
  - Empty volume list with no source rows: a 32 px HardDrive at 20% opacity and "No volumes" in `text-xs text-ink-faint` (lines 486-492).
  - No devices at all: a box with a 48 px HardDrive at 20% opacity, "No devices detected" and "Pair a device to get started" (lines 235-245).
  - SourceRow is for a filesystem source whose volume the card does not list. It is `bg-app-box border-app-line/50 rounded-lg border` and 64 px tall. It shows the HDD icon (40 px, 80% opacity) and the name in `text-sm font-semibold`. The badges are a gray "Replica" or "Source" (replica when `device_id` is set) and an accent "{n} files". On the right are the total size in `text-sm font-medium` and "synced {toLocaleTimeString}" in `text-[10px] text-ink-dull` (lines 505-546).
- VolumeBar (packages/interface/src/routes/overview/VolumeBar.tsx@723724b):
  - A `motion.div` that fades in from y 10 with a delay of `index * 0.05` s. It uses `bg-app-box border-app-line/50 rounded-lg border` (lines 201-207).
  - The top row is 64 px tall with `gap-3 px-3` (line 209).
    - Icon: 40 px at 80% opacity, from `getVolumeIcon`. The name decides first: containing "S3" gives Drive-AmazonS3, "Google" gives Drive-GoogleDrive, and "Dropbox" gives Drive-Dropbox. Then the type decides: Cloud gives Drive, Network gives Server, Virtual gives Database, and anything else gives HDD (packages/interface/src/routes/overview/DevicePanel.tsx:55-72@723724b; packages/interface/src/routes/overview/VolumeBar.tsx:192, 211-215@723724b).
    - Name: `display_name || name` in `text-ink truncate text-sm font-semibold`. An EyeSlash (14 px bold, `text-ink-faint/50`) appears when the volume is not tracked (lines 219-230).
    - Badge row: 18 px tall, `text-[10px]`, each badge `bg-app-box border-app-line rounded border px-1.5 py-0.5`. The badges are the file system, the disk type, the volume type, and then either "locked" with a 10 px Lock (title "The encryption key is not loaded") or "unmounted" in `text-ink-faint`. Values equal to "unknown" are hidden (lines 168-172, 233-263).
    - File-count badge: during indexing it reads "{n} files ({rate}/s)" in `bg-accent/20 border-accent/30 text-accent font-medium`. Otherwise it reads "{n} files" in `bg-accent/10 border-accent/20 text-accent`. The count is `volume.total_files`, or the sum of the sources' `item_count` when that sum is above 0 (lines 47-52, 264-280).
    - Right column: 48 px tall with three rows. They are the total size (`text-ink text-sm font-medium`), "{free} free" (`text-[10px] text-ink-dull`), and a third row. The third row shows ArrowDown or ArrowUp "{n}MB/s" read and write speeds when mounted, or "seen {relative}" when unmounted (lines 285-314).
    - A "Volume actions" `CircleButton` with DotsThree appears only for local volumes (lines 317-326).
  - Capacity bar: `px-3 pb-3 pt-1`, then a 32 px tall track in `bg-app border-app-line rounded-md border` (lines 330-331).
    - The unique segment is `bg-accent border-accent-deep border-r`. The duplicate segment is `bg-accent/60` with a 45 degree stripe of `rgba(255,255,255,0.1)` (4 px on, 4 px off). Each animates its width from 0 over 1 s easeOut. The duplicate segment starts 0.2 s later (lines 333-360).
    - Tooltips: "Unique: {bytes} ({pct}%)" and "Duplicate: {bytes} ({pct}%)".
    - During indexing an overlay `bg-accent-deep border-r-2` grows to `bytesIndexed / totalCapacity` with a shimmer gradient (`animation: shimmer 2s infinite`). A centered label reads "Indexing: {pct}%" plus "{indexed} / {total}" in `text-ink-dull` (lines 363-399).

### Behavior

- Loading: until `libraries.info` answers, the top bar renders with "Loading..." passed as the library name. That prop is ignored, so the bar looks the same. The body shows a centered "Loading library statistics..." in `text-ink-dull` inside `p-6` (packages/interface/src/routes/overview/index.tsx:25-38@723724b). There is no error state, so a failed query stays on the loading text.
- DevicePanel blocks only on `devices.list`. While that loads it shows a box with "Devices" and "Loading devices..." (packages/interface/src/routes/overview/DevicePanel.tsx:132-143@723724b). Volumes and sources fill in later.
- Volumes with `is_user_visible === false` are dropped. Volumes are grouped by `device_id` (packages/interface/src/routes/overview/DevicePanel.tsx:148-164@723724b).
- Each filesystem source is placed by its owner. The owner is `source.device_id`, or the current device for a local source. When the source's `volume_uuid` belongs to a volume listed under that owner, it joins that VolumeBar's count. Otherwise it gets a SourceRow on the owner's card. Adapter sources do not appear on Home (packages/interface/src/routes/overview/DevicePanel.tsx:166-188@723724b).
- Jobs: local jobs come from `useJobsContext()`. Remote jobs from `jobs.remote.all_devices` are mapped into `JobListItem` shape and merged, then grouped by `device_id` (packages/interface/src/routes/overview/DevicePanel.tsx:98-130, 190-201@723724b). Only `running` and `paused` jobs show (lines 361-364).
- VolumeBar returns nothing when `total_capacity` is 0 or missing (packages/interface/src/routes/overview/VolumeBar.tsx:144-146@723724b).
- Duplicate share formula (packages/interface/src/routes/overview/VolumeBar.tsx:158-166@723724b):

```
duplicateFraction = unique_bytes != null && indexed_bytes > 0
  ? max(0, (indexed_bytes - unique_bytes) / indexed_bytes) : 0
duplicateBytes = floor(used * duplicateFraction); uniqueBytes = used - duplicateBytes
uniquePercent = uniqueBytes / total * 100; duplicatePercent = duplicateBytes / total * 100
```

- Live indexing progress: each VolumeBar subscribes to `JobProgress`, `JobCompleted`, `JobFailed` and `JobCancelled` events. It keeps only those whose `job_id` matches `useVolumeIndexingStore.getJobId(volume.fingerprint)`. From `generic_progress` it reads `completion.completed`, `completion.bytes_completed`, `percentage` and `performance.rate`. A terminal event clears the overlay (packages/interface/src/routes/overview/VolumeBar.tsx:55-142@723724b).
- Right-click on a local VolumeBar, or its DotsThree button, opens the volume context menu from `useVolumeContextMenu`. The items are "Add to Library", "Untrack Volume", "Re-index Volume", "Speed Test" and "Eject" (packages/interface/src/components/Sidebar/hooks/useVolumeContextMenu.ts:45-108@723724b; the shell chrome agent owns it). Remote volumes get no menu (packages/interface/src/routes/overview/VolumeBar.tsx:206, 317@723724b).
- "Add Storage" opens the Add to Library dialog. On success it navigates to `/explorer?path={encodeURIComponent(JSON.stringify(sdPath))}` (packages/interface/src/routes/overview/OverviewTopBar.tsx:16-24@723724b). The dialog belongs to the explorer behavior area (packages/interface/src/routes/explorer/components/AddToLibraryModal.tsx@723724b).
- HeroStats arrows scroll by `(280 + 32) * 4 = 1248` px with smooth behavior. The arrows' visibility is recomputed on scroll and window resize (packages/interface/src/routes/overview/HeroStats.tsx:60-84@723724b).

### Source

| What | File:line |
|---|---|
| Route | packages/interface/src/router.tsx:30-33@723724b |
| Page, loading, stats mapping | packages/interface/src/routes/overview/index.tsx:13-77@723724b |
| Top bar | packages/interface/src/routes/overview/OverviewTopBar.tsx:12-50@723724b |
| Hero row and StatCard | packages/interface/src/routes/overview/HeroStats.tsx:36-322@723724b |
| Device masonry, grouping | packages/interface/src/routes/overview/DevicePanel.tsx:74-249@723724b |
| ConnectionBadge | packages/interface/src/routes/overview/DevicePanel.tsx:266-320@723724b |
| DeviceCard | packages/interface/src/routes/overview/DevicePanel.tsx:331-501@723724b |
| SourceRow | packages/interface/src/routes/overview/DevicePanel.tsx:505-547@723724b |
| VolumeBar | packages/interface/src/routes/overview/VolumeBar.tsx:38-404@723724b |
| Unused files | packages/interface/src/routes/overview/ContentBreakdown.tsx@723724b (commented out at packages/interface/src/routes/overview/index.tsx:71@723724b), packages/interface/src/routes/overview/DeviceJobActivity.tsx@723724b and packages/interface/src/routes/overview/mockData.ts@723724b (no importers) |

### Wire ops

| Wire string | Input | Output fields used | Call site |
|---|---|---|---|
| `query:libraries.info` (library) | `null`, normalized on `library` | `name`; `statistics.{total_capacity, available_capacity, total_files, source_count, tag_count, device_count, unique_content_count, database_size, sidecar_count, sidecar_size}` | packages/interface/src/routes/overview/index.tsx:19-23@723724b |
| `query:volumes.list` (library) | `{filter: "All"}`, normalized on `volume` | `volumes[].{id, device_id, is_user_visible, total_capacity, available_space, unique_bytes, indexed_bytes, total_files, fingerprint, name, display_name, is_tracked, file_system, disk_type, volume_type, locked, is_mounted, last_seen_at, read_speed_mbps, write_speed_mbps}` | packages/interface/src/routes/overview/DevicePanel.tsx:76-83@723724b |
| `query:devices.list` (library) | `{include_offline: true, include_details: false, show_paired: true}`, normalized on `device` | `id, name, is_current, is_online, connection_method, form_factor, manufacturer, cpu_model, cpu_cores_physical, cpu_cores_logical, memory_total_bytes` | packages/interface/src/routes/overview/DevicePanel.tsx:86-96@723724b |
| `query:jobs.remote.all_devices` (core) | `{}` | `jobs_by_device{[device]: [{job_id, job_type, device_id, status, progress}]}` | packages/interface/src/routes/overview/DevicePanel.tsx:103-106@723724b |
| `query:sources.list` (library) | `{data_type: null}` | `id, name, data_type, device_id, volume_uuid, item_count, total_bytes, last_synced` | packages/interface/src/routes/overview/DevicePanel.tsx:109-112@723724b |
| Events `JobProgress`, `JobCompleted`, `JobFailed`, `JobCancelled` | `subscribeFiltered({event_types, resource_type: undefined, path_scope: undefined, library_id: undefined})` | `job_id`, `generic_progress` | packages/interface/src/routes/overview/VolumeBar.tsx:117-136@723724b |

`statistics` is a `LibraryStatistics` (packages/ts-client/src/generated/types.ts@723724b). Its optional fields are read with `?? 0` (packages/interface/src/routes/overview/index.tsx:52-65@723724b).

### Replicate

- [ ] **R-HOME-1** Top bar "Home" title and the accent "Add Storage" pill, which opens Add to Library and then navigates to the explorer.
- [ ] **R-HOME-2** Loading text "Loading library statistics..." until `libraries.info` answers, with no error branch.
- [ ] **R-HOME-3** Seven stat cards in the order and with the copy in the table, each 280 px minimum with a 32 px gap. Values are `text-3xl` bold, and units are `text-xl` faint.
- [ ] **R-HOME-4** Edge fades and caret buttons only when the row can scroll; each click scrolls 1248 px.
- [ ] **R-HOME-5** Device masonry with 3, 2 or 1 columns at window widths above 1600, up to 1600, and up to 1000.
- [ ] **R-HOME-6** Card header with the device icon, name, ConnectionBadge (table above), volume count, CPU model, cores and RAM.
- [ ] **R-HOME-7** The Apple A16 Bionic fallback for an Apple Mobile device without a CPU model.
- [ ] **R-HOME-8** Active jobs strip with JobCards (running or paused only).
- [ ] **R-HOME-9** VolumeBar 64 px info row, badges, right-hand 3-row column, and the DotsThree menu on local volumes only.
- [ ] **R-HOME-10** Capacity bar with unique, striped duplicate and indexing overlay, using the formula above. Animate widths over 1 s with the 0.05 s per index stagger.
- [ ] **R-HOME-11** Live indexing badge and overlay driven by job events matched by job id through the volume indexing store.
- [ ] **R-HOME-12** SourceRow for filesystem sources whose volume is not on the card.
- [ ] **R-HOME-13** Hide volumes with `is_user_visible === false` and volumes with no capacity.
- [ ] **R-HOME-14** Use the 1-decimal byte formatter here, not the explorer one.

### Known gaps

| Gap | Source | Call |
|---|---|---|
| **G-HOME-1** The device card fill `bg-app-darkBox` is a dead class. The intended token is `--color-app-dark-box`. The rendered card body has no fill and shows the page background. | packages/interface/src/routes/overview/DevicePanel.tsx:367@723724b | A maintainer decides whether to use the intended or the rendered color. |
| **G-HOME-2** No error state for `libraries.info`; a failure shows "Loading library statistics..." forever. | packages/interface/src/routes/overview/index.tsx:25-38@723724b | known gap |
| **G-HOME-3** Icon choices do not match labels: Total Storage uses Devices.webp, Connected Devices uses Mobile.webp, and both Library Size and Sources use Database.webp. | packages/interface/src/routes/overview/HeroStats.tsx:2-7, 109-249@723724b | replicate-as-is |
| **G-HOME-4** StatCard `progress` (usage percent) and `color` gradients are computed and passed but never drawn. | packages/interface/src/routes/overview/HeroStats.tsx:52-53, 280-289@723724b | replicate-as-is (draw nothing) |
| **G-HOME-5** Hard-coded "Apple A16 Bionic" for any Apple phone without a CPU model. | packages/interface/src/routes/overview/DevicePanel.tsx:351-354@723724b | replicate-as-is |
| **G-HOME-6** Remote jobs are fetched once and are not reactive (code TODO). Remote progress shows `progress \|\| 0`. | packages/interface/src/routes/overview/DevicePanel.tsx:101-106, 125@723724b | known gap |
| **G-HOME-7** "Connected Devices" counts library devices, not online ones ("registered in library"). | packages/interface/src/routes/overview/HeroStats.tsx:159-171@723724b | replicate-as-is |
| **G-HOME-8** OverviewTopBar ignores `libraryName`, so "Loading..." is never seen. | packages/interface/src/routes/overview/OverviewTopBar.tsx:12@723724b | replicate-as-is |
| **G-HOME-9** SourceRow uses the HDD icon for every source and shows `toLocaleTimeString` without a date. | packages/interface/src/routes/overview/DevicePanel.tsx:509-541@723724b | replicate-as-is |
| **G-HOME-10** ContentBreakdown, DeviceJobActivity and mockData are dead code. | overview/*.tsx | do not port |

### States to compare in the React app

- Home on the Demo library at a window width above 1600 px (3 columns) and at about 1200 px (2 columns).
- The hero row scrolled to the middle so both fades and both caret buttons show (narrow window).
- A device card with an active job: start a re-index of the Demo Home source volume (volume DotsThree, then "Re-index Volume") to capture the indexing badge, overlay and JobCard.
- The volume context menu from the DotsThree button.
- The ConnectionBadge tooltip on "This device".
- A SourceRow, if the demo has a filesystem source whose volume is not listed (otherwise note it as unreachable in the demo).
