# Protection (Redundancy)

Part of the [React UI reference](README.md). The Protection dashboard and its at-risk, compare and duplicates sub-pages.

Replicate items are numbered `R-PROT-n` and known gaps `G-PROT-n`. Cite them in GPUI pull requests and tick the page in [PARITY.md](PARITY.md).

## Screenshots

Captured from the React web build against the demo library at 1280 by 800, 1x. See [README.md](README.md#screenshots) for how they were made.

| State | Dark | Light |
|---|---|---|
| Protection (`/redundancy`), stuck on loading because the daemon refuses `redundancy.summary` (see Known gaps) | ![protection, dark](shots/protection--dark.webp) | ![protection, light](shots/protection--light.webp) |
| Duplicates (`/redundancy/duplicates`) | ![protection-duplicates, dark](shots/protection-duplicates--dark.webp) | ![protection-duplicates, light](shots/protection-duplicates--light.webp) |

## 3. Protection (`/redundancy` and its three sub-routes)

The sidebar calls this area "Protection" (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:430-436@5bb883a). The routes are a dashboard, At-Risk Files, Compare Volumes and Duplicates.

### Looks

Dashboard (spacedriveapp/spacedrive-interface:packages/interface/src/routes/redundancy/index.tsx@5bb883a):
- Top bar left: a 20 px bold ShieldCheck and "Protection" in `text-ink text-xl font-bold` (lines 44-52).
- Loading: a centered "Loading protection data..." in `text-ink-dull` (lines 54-73).
- Body: `flex-1 space-y-4 overflow-auto p-4` (line 96).
- Row 1 is `grid grid-cols-1 gap-3 sm:grid-cols-2` (line 98).
  - Score card: `border-app-line bg-app-box/50 flex items-center gap-4 rounded-lg border p-4` (lines 100-140).
    - It shows "{score}%" in `text-4xl font-bold`. The score fades in and scales from 0.5 to 1 over 0.4 s. The score is colored `text-status-success` at 75 or more, `text-status-warning` at 40 or more, and `text-status-error` below 40 (lines 37-42, 102-109).
    - Under the score, "Replication Score" in `text-ink-dull text-xs`.
    - Three lines in `text-ink-dull text-xs`, each value in `text-ink`: "{redundant} safely replicated", "{at risk} at risk (single copy)" and "{unique} unique content total".
  - At-risk callout: a button `border-status-warning/30 bg-status-warning/5 hover:bg-status-warning/10 flex items-center gap-4 rounded-lg border p-4` (lines 143-168). It has a 32 px filled Warning in `text-status-warning`, "{n} files at risk" in `text-ink text-sm font-medium`, "{bytes} of data exists on only one volume" in `text-ink-dull text-xs`, and a 16 px ArrowRight.
- "Per-Volume Breakdown" heading in `text-ink-dull mb-2 text-sm font-medium`, then a stack of RedundancyVolumeBars with `space-y-2` (lines 172-200). When there are no volumes, a box `border-app-line bg-app-box/50 text-ink-dull rounded-lg border p-6 text-center text-sm` reads "No volumes with indexed content found. Track storage to see its protection state." (lines 177-181).
- RedundancyVolumeBar (spacedriveapp/spacedrive-interface:packages/interface/src/routes/redundancy/components/RedundancyVolumeBar.tsx@5bb883a):
  - A box `border-app-line bg-app-box/50 rounded-lg border p-3` (line 45).
  - The header holds the name (default "Unknown Volume") in `text-ink truncate text-sm font-medium` and "{n} files" in `text-ink-dull text-xs` (lines 47-54).
  - The bar is a 12 px `bg-app-box rounded-full` track with three segments (lines 57-108), each animating its width over 0.6 s with ease `[0.25, 1, 0.5, 1]` and delays 0, 0.1 and 0.2 s:
    - redundant: `bg-status-success/70 hover:bg-status-success/90`, pointer cursor
    - at risk: `bg-status-warning/70 hover:/90`, pointer cursor
    - unindexed: `bg-app-line/50`
  - Legend: 8 px dots and "Redundant ({bytes})" and "At Risk ({bytes})" in `text-ink-dull text-xs` (lines 111-120).
  - Tooltips: `"Redundant: {bytes} ({n} files) \u2014 safely backed up on other volumes"` and `"At risk: {bytes} ({n} files) \u2014 only copy, not backed up"` (lines 68, 87).
- Quick actions: three buttons `border-app-line bg-app-box/50 text-ink hover:bg-app-hover rounded-lg border px-4 py-2 text-sm`, labeled "Compare Volumes", "View At-Risk Files" and "Find Duplicates" (lines 203-222).

At-Risk Files (`/redundancy/at-risk?volume=&at_risk=`, spacedriveapp/spacedrive-interface:packages/interface/src/routes/redundancy/at-risk.tsx@5bb883a):
- The top bar center slot holds a "Back to Protection" ArrowLeft `CircleButton` (to `/redundancy`), an 18 px bold ShieldWarning in `text-status-warning`, and the label in `text-ink text-sm font-semibold` (lines 73-104). The label is "At-Risk Files", or "Redundant Files" when `at_risk=false` (line 42).
- The body is the full ExplorerView (line 105).

Compare Volumes (spacedriveapp/spacedrive-interface:packages/interface/src/routes/redundancy/compare.tsx@5bb883a):
- The top bar center slot has the back button, an 18 px bold ArrowsLeftRight, and the label (lines 128-155). The label is "Compare Volumes" until both volumes are chosen. Then it reads "Unique to {A}", "Unique to {B}" or "Shared between {A} & {B}" (lines 92-102).
- A picker strip `border-app-line bg-app-box/30 space-y-2 border-b p-3` (line 159):
  - Two native `<select>` elements, `border-app-line bg-app-box/50 text-ink flex-1 rounded-lg border px-3 py-1.5 text-sm`, with a 16 px ArrowsLeftRight between them (lines 160-199).
  - The options are "Select Volume A" or "Select Volume B", then "{display_name or uuid} ({size})". The volume picked in the other select is disabled.
  - Once both are picked, a segmented control `border-app-line bg-app-box/50 flex gap-1 rounded-lg border p-1` holds three equal ModeButtons: "Unique to {A}", "Shared" and "Unique to {B}" (lines 201-219). An active button is `bg-accent text-white`, and the others are `text-ink-dull hover:text-ink`, all `rounded-md px-3 py-1.5 text-xs font-medium` (lines 240-258).
- Before both volumes are picked, the body shows a 48 px thin ShieldCheck and "Select two volumes to compare their contents" in `text-ink-dull` with `py-16` (lines 224-230). After that it shows ExplorerView (line 232).

Duplicates (spacedriveapp/spacedrive-interface:packages/interface/src/routes/redundancy/duplicates.tsx@5bb883a):
- The top bar center slot has the back button, an 18 px bold Stack, and "Duplicates" (lines 69-89).
- Page: `flex h-full flex-col overflow-hidden bg-app/80 pt-1.5` (line 90).
- Toolbar `flex items-center gap-2 px-4 py-2` (lines 91-127):
  - Four size chips "Any size", "1 MB+", "100 MB+" and "1 GB+", each `rounded-md px-2.5 py-1 text-xs`. The active chip is `bg-accent text-white` and the others are `bg-app-box text-ink hover:bg-app-hover`. The default is "1 MB+" (lines 17-22, 26).
  - A status line in `flex-1 text-xs text-ink-dull`, reading "{n} group(s) across {sources_queried} sources · {bytes} reclaimable in the selection". While loading it reads "Looking for copies…".
  - A primitives `Button` (variant accent, size sm) "Remove other copies", disabled when nothing is selected.
- List `flex-1 overflow-auto px-4 pb-4`, groups with `space-y-2` (lines 129-211).
  - Group card: `rounded-lg border border-app-line bg-app-box/50 p-3`, at 50% opacity when the group is excluded.
  - The header row is `mb-2 flex items-center gap-3 text-xs`. It has a 14 px checkbox (`accent-accent`) with "{n} copies of {size}" in `text-ink`, then "{bytes} reclaimable" in `text-ink-faint`.
  - Copy rows are labels `flex cursor-pointer items-center gap-2 rounded-md px-2 py-1 text-xs hover:bg-app-hover`. Each has a radio and a 56 px (`w-14`) status word: "keep" in `text-accent` or "remove" in `text-red-500`. Then comes the path, in `text-ink` for the kept copy, or `text-ink-dull line-through decoration-red-500/60` for the others.
- Empty: "No content is held more than once at this size. A drive that is unplugged does not answer." in the standard `bg-app-box/50` box (lines 130-135).

### Behavior

- Dashboard: `replication_score` (0 to 1) times 100, rounded, is the score (spacedriveapp/spacedrive-interface:packages/interface/src/routes/redundancy/index.tsx:32-35@5bb883a). The at-risk file total sums `at_risk_file_count` across volumes (lines 76-79). There is no error state, so a failure stays on the loading text.
- RedundancyVolumeBar math (spacedriveapp/spacedrive-interface:packages/interface/src/routes/redundancy/components/RedundancyVolumeBar.tsx:35-42@5bb883a):

```
redundantPercent = total > 0 ? redundant / total * 100 : 0
atRiskPercent    = total > 0 ? atRisk / total * 100 : 0
unindexedPercent = max(0, 100 - redundantPercent - atRiskPercent)
```

  A segment with 0% is not rendered. Clicking the redundant segment goes to `/redundancy/at-risk?volume={uuid}&at_risk=false`, and clicking the at-risk segment goes to `...&at_risk=true` (lines 69-73, 88-92).
- The callout and "View At-Risk Files" go to `/redundancy/at-risk` with no volume filter, which means at risk across the library.
- At-Risk Files:
  - `at_risk` defaults to true unless the param is exactly "false" (spacedriveapp/spacedrive-interface:packages/interface/src/routes/redundancy/at-risk.tsx:36-38@5bb883a).
  - Filters are the empty SearchFilters plus `at_risk` and, when a volume is given, `on_volumes: [volume]` (lines 18-31, 44-51).
  - The page calls `enterFilteredMode(filters, label)` on every change (lines 54-56). It sets the explorer sort to size once on mount (lines 61-66) and calls `exitFilteredMode()` on unmount (lines 69-71).
- Compare filters (spacedriveapp/spacedrive-interface:packages/interface/src/routes/redundancy/compare.tsx:68-90@5bb883a):
  - unique_a: `on_volumes: [A], not_on_volumes: [B]`
  - unique_b: `on_volumes: [B], not_on_volumes: [A]`
  - shared: `on_volumes: [A, B], min_volume_count: 2`
  While either volume is unset, the page calls `exitFilteredMode()` (lines 105-112). It also sorts by size once on mount (lines 116-121). The default mode is unique_a (line 48).
- Duplicates:
  - The page calls `files.duplicates {min_size, limit: 200, source: null}` and refetches when the size chip changes (spacedriveapp/spacedrive-interface:packages/interface/src/routes/redundancy/duplicates.tsx:33-36@5bb883a).
  - The keeper of each group is the chosen radio, or else the first copy (lines 39-40). Unchecking a group excludes it (lines 150-159). Reclaimable bytes sum `reclaimable` over the included groups (lines 42-46).
  - "Remove other copies" opens the shared Delete dialog. Its title is "Remove the other copies of {n} file(s)", its targets are `{kind: "duplicates", duplicates: {scope: null, keep: {kind: "these", paths: [keeper sd_path...]}, min_size: null}}`, and it refetches on completion (lines 48-67). panels.md section 4.3 covers the dialog.

### Source

| What | File:line |
|---|---|
| Routes | spacedriveapp/spacedrive-interface:packages/interface/src/router.tsx:86-106@5bb883a |
| Dashboard | spacedriveapp/spacedrive-interface:packages/interface/src/routes/redundancy/index.tsx:24-227@5bb883a |
| Volume bar | spacedriveapp/spacedrive-interface:packages/interface/src/routes/redundancy/components/RedundancyVolumeBar.tsx:23-123@5bb883a |
| At-risk / redundant | spacedriveapp/spacedrive-interface:packages/interface/src/routes/redundancy/at-risk.tsx:33-108@5bb883a |
| Compare | spacedriveapp/spacedrive-interface:packages/interface/src/routes/redundancy/compare.tsx:44-259@5bb883a |
| Duplicates | spacedriveapp/spacedrive-interface:packages/interface/src/routes/redundancy/duplicates.tsx:24-216@5bb883a |
| Filtered query | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:142-173, 232-237@5bb883a |
| Delete dialog | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/DeleteModal.tsx@5bb883a (panels.md 4.3) |

### Wire ops

| Wire string | Input | Output fields used | Call site |
|---|---|---|---|
| `query:redundancy.summary` (library) | `{}` | `library_totals.{replication_score, total_redundant_bytes, total_at_risk_bytes, total_unique_content_bytes}`; `volumes[].{volume_uuid, display_name, total_bytes, at_risk_bytes, at_risk_file_count, redundant_bytes, redundant_file_count, total_file_count}` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/redundancy/index.tsx:27-30@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/redundancy/compare.tsx:52-55@5bb883a |
| `query:search.files` (library, via the explorer) | `{query: "", scope: "Library", filters: {...EMPTY, at_risk, on_volumes, not_on_volumes, min_volume_count}, mode: "Fast", sort: {field: "Size" by default, direction: "Desc"}, pagination: {limit: 1000, offset: 0}}` | files | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:142-173, 232-237@5bb883a |
| `query:files.duplicates` (core) | `{min_size, limit: 200, source: null}` | `groups[].{content, size, reclaimable, copies[].{path, sd_path}}`, `sources_queried` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/redundancy/duplicates.tsx:33-36@5bb883a |
| Delete plan and run | see panels.md 4.3 | | spacedriveapp/spacedrive-interface:packages/interface/src/routes/redundancy/duplicates.tsx:50-66@5bb883a |

### Replicate

- [ ] **R-PROT-1** Dashboard title with a ShieldCheck, the score card with three thresholds, three totals, the warning callout, per-volume bars and three quick-action buttons.
- [ ] **R-PROT-2** Volume bar with three segments, the stated colors, staggered 0.6 s width animations, clickable redundant and at-risk segments, legend and tooltips.
- [ ] **R-PROT-3** At-Risk route driven by `volume` and `at_risk` query params, with the label switching to "Redundant Files" and the sort set to size once.
- [ ] **R-PROT-4** Compare: two native-style selects that disable each other's choice, a 3-way segment once both are set, the empty state before that, and the filter shapes above.
- [ ] **R-PROT-5** Duplicates: size chips (default 1 MB+), the status line, the include checkbox per group, keeper radios with keep/remove words and strike-through, and the Remove button that opens the Delete dialog.
- [ ] **R-PROT-6** Exit filtered mode on leaving each explorer-backed route.

### Known gaps

| Gap | Source | Call |
|---|---|---|
| **G-PROT-1** No error state on the dashboard; a failure shows "Loading protection data..." forever. | spacedriveapp/spacedrive-interface:packages/interface/src/routes/redundancy/index.tsx:54-73@5bb883a | known gap |
| **G-PROT-2** At 723724b the daemon refuses `query:redundancy.summary` for every library ("Internal error: redundancy is not computed over source stores", checked over `/rpc` on the demo library), so the dashboard never leaves "Loading protection data...". The screenshot shows that state. | spacedriveapp/spacedrive-interface:packages/interface/src/routes/redundancy/index.tsx:27-30, 54-73@5bb883a | known gap |
| **G-PROT-3** Compare uses native `<select>` elements, not the primitives Select. | spacedriveapp/spacedrive-interface:packages/interface/src/routes/redundancy/compare.tsx:161-198@5bb883a | replicate-as-is (a plain dropdown) |
| **G-PROT-4** The filtered search is capped at 1000 rows, with no paging. | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:168-171@5bb883a | known gap |
| **G-PROT-5** Duplicates are capped at 200 groups, with no paging. | spacedriveapp/spacedrive-interface:packages/interface/src/routes/redundancy/duplicates.tsx:35@5bb883a | known gap |
| **G-PROT-6** Tooltip strings contain an em dash and file counts are not localized. | spacedriveapp/spacedrive-interface:packages/interface/src/routes/redundancy/components/RedundancyVolumeBar.tsx:68, 87@5bb883a | replicate-as-is |
| **G-PROT-7** "unindexed" is drawn but has no legend entry. | spacedriveapp/spacedrive-interface:packages/interface/src/routes/redundancy/components/RedundancyVolumeBar.tsx:96-120@5bb883a | replicate-as-is |
| **G-PROT-8** `files.duplicates` is a core query and ignores the current library. | spacedriveapp/spacedrive-interface:packages/interface/src/routes/redundancy/duplicates.tsx:33@5bb883a | replicate-as-is |

### States to compare in the React app

- `/redundancy` on the Demo library (score card, callout, at least one volume bar).
- Hover tooltips on the green and amber segments.
- `/redundancy/at-risk` (explorer list sorted by size) and `/redundancy/at-risk?at_risk=false`.
- `/redundancy/compare` empty, then with two volumes (if the demo has only one volume, capture the empty state and note it).
- `/redundancy/duplicates` at "Any size" (the Code/sqlite tree likely holds identical files), with one group unchecked and one keeper changed.
- The Delete dialog opened from "Remove other copies".
