# Parity-intent register (HRN-3)

Native parity means the React app's *intended* behaviour, never its defects (Jamie, 2026-12-22 19:57). This register gives every known React gap, every dead Tailwind class and every registered keybind one verdict, so a card never has to guess. It supersedes the "gaps included" policy in [known-gaps.md](ui-reference/known-gaps.md) and the matching line in `apps/native/AGENTS.md` (rewritten by CI-9).

## Verdicts

| Verdict | Meaning | Build rule |
|---|---|---|
| **DEFECT** | React is wrong; it has a clear intended behaviour. | Build the intended behaviour. The cited intent is in the row. |
| **INTENDED** | React behaves this way on purpose, or the gap is a missing feature outside parity. | Copy as is. Missing features are not added in parity. |
| **DEAD-CODE** | Unreachable, unused, web-only or prototype. | Do not build. |
| **ASK** | Intent is genuinely ambiguous. | Do not build either side until Jamie answers. Copy the rendered React behaviour only if a card is blocked, and say so in the PR. None remain: every ASK was resolved provisionally by the Director on 12-22 (see below). |

Intent sources, in the order used: design docs and Jamie's decisions (`notes/intel/decisions.md`), the class or id name's obvious purpose, a code comment or TODO in the source, a sibling component that does the same job. Source paths are at `723724b` unless noted; see the page linked in each row for the full citation.

## Counts

| Section | DEFECT | INTENDED | DEAD-CODE | ASK | Total |
|---|---|---|---|---|---|
| G-* gaps (E) | 172 | 161 | 90 | 0 | 423 |
| Dead Tailwind classes (A) | 62 | 0 | 29 | 0 | 91 |
| Registered keybinds (B) | 14 | 14 | 1 | 0 | 29 |
| **All** | 248 | 175 | 120 | 0 | 543 |

423 = 422 rows across PARITY surfaces + G-KNOW-1 (explorer-knowledge has no PARITY row).

Hand-check (12-22): every DEFECT row whose intent was inferred (from a name, token, sibling or "the name says") was checked against the React source: 62 dead-class rows and 52 G-* rows (114 in all), plus a random sample of 20 other DEFECT and 10 INTENDED rows. Rows changed by that check say "Hand-checked 12-22" in their intent. Verdict changes: `bg-orange-500`, `bg-pink-500`, `bg-purple-500` → DEAD-CODE; G-QP-7, G-SHL-2 → INTENDED; G-DATA-7 → DEAD-CODE.

## Resolved provisionally by Director 12-22

These were the ASK rows. The Director answered them on 2026-12-22 with Jamie's authority on scope; every answer is provisional and Jamie's answer overrides it. The rows now carry DEFECT or INTENDED and the tag "Director 12-22, provisional (Jamie's answer overrides)". No ASK rows remain.

1. **G-DATA-19**: Filtered search maps sort "Type" to Size: build a real Type sort, or keep Size?
   **Answer:** Build a real Type sort.
2. **G-EXP-4**: A folder with no saved view opens in grid even when the tab was in list: keep the tab's view (Finder) or reset to grid?
   **Answer:** Keep the tab's view (Finder).
3. **G-EXP-10**: Symlinks get no badge and do nothing on double-click: show the Alias art and follow the link?
   **Answer:** Show the Alias art and follow the link on double-click.
4. **G-EXP-12**: The Views menu shows ⌘1 to ⌘6 which switch tabs: remove the hints, or bind view keys and move tab-select?
   **Answer:** Remove the wrong ⌘1 to ⌘6 hints; leave tab-select alone.
5. **G-ICON-5**: About 201 badge names have no SVG so common extensions (ts, js, py, json) show no badge: ship the missing Bearded art, or keep no badge?
   **Answer:** Ship the missing Bearded art if its license allows; if not, no badge and list the gap. Result: upstream is GPL-3.0 and has none of the 201 missing SVGs, so no badge; gap listed (row G-ICON-5).
6. **G-INSP-1**: The Inspector Favorite star only flips local state: persist it (needs a daemon op), or drop the button?
   **Answer:** Hide the button until a daemon op persists it: favorite-persist daemon op (separate card).
7. **G-ITEM-8**: Rename field has no border or fill: draw a bordered field like Finder, or keep it bare?
   **Answer:** Draw a bordered rename field (Finder).
8. **G-ITEM-9**: Rename commits or cancels on blur? React cancels (comment claims Finder, which commits). Also decides FOP-6.
   **Answer:** Commit on blur (Finder).
9. **G-FOP-6**: Same decision as ITEM-9 (rename on blur: cancel or commit).
   **Answer:** Commit on blur (Finder), as ITEM-9.
10. **G-LIST-2**: List view name column does not fill the window: grow the name column like Finder?
   **Answer:** The name column grows to fill the window.
11. **G-QP-1**: Space in Quick Preview closes it, so media cannot be toggled with Space: keep Space = close, or Space = play/pause on media?
   **Answer:** Space closes the preview (Finder); media plays and pauses through its own controls. Also resolves keybind `quickPreview.closeWithSpace`.
12. **G-QP-2**: Left/Right in a video preview both seek and change the selection: seek only, change item only, or modifier for one?
   **Answer:** Arrows change the item (Finder); seeking moves to the player controls.
13. **G-SET-19**: The Encryption toggle claims at-rest encryption that does not exist: relabel, hide, or keep?
   **Answer:** Hide the Encryption toggle; we never claim a capability that does not exist.
14. **G-SET-27**: Telemetry toggle is on by default and does nothing: default off, hide, or keep as is?
   **Answer:** Hide the Telemetry toggle; we collect nothing.
15. **G-SRCH-4**: Recents has no view switcher or sort in the top bar: add them?
   **Answer:** Add the view switcher and sort to Recents.
16. **G-VIS-13**: Light ink-faint on app is 2.98:1: darken the light token, or keep the token value?
   **Answer:** Darken light `ink-faint` to at least 4.5:1 on `app`: hsl(235, 5%, 48%) (#747581), 4.56:1.
17. **G-VIS-18**: Button lg uses the non-existent text-md so it renders at inherited size: pick lg font size (12.8px like md, or 16px)?
   **Answer:** Button `lg` is 16px. Also resolves dead class `text-md`.
18. **Dead classes `text-gray-350`, `text-gray-450`**: text-gray-350 (Input icons) and text-gray-450 (TextViewer gutter) are not palette steps: map to ink-dull, ink-faint, or another token?
   **Answer:** Map each to the nearest step: `text-gray-350` → `ink-dull`, `text-gray-450` → `ink-faint`.

Already decided, so not ASK: light and dark icon sets by theme; every registered shortcut works; ⇧⌘P stays a documented no-op until a command palette is decided; no library switcher; FloatingControls and Spacedrop cut; drag-out and OS drag-in not built for now.

## A. Dead Tailwind classes

The token theme starts with `--color-*: initial`, which deletes Tailwind's palette, so palette-named classes emit no CSS ([visual-system.md](ui-reference/visual-system.md), G-VIS-1). The reference counts 79 classes / 308 uses. A fresh scan of `packages/interface/src` at this commit finds **91 class strings / 308 uses** (the scan counts `hover:` and `placeholder:` variants separately; same 308 uses). Rows for classes inside `@spacedrive/primitives` come from the reference table because that package is not in this repo.

Rule for all DEFECT rows: render the intended colour. Status meaning uses the status tokens (`status-error`, `status-warning`, `status-success`, `status-info`); a named hue with no status meaning (gradients, connection dots) uses that hue from the Tailwind v4 palette (Tailwind v4.1.11 default theme values); camelCase token typos use the kebab-case token the name points at.

| Class | Uses | Renders today | Verdict | Intended render and cited intent | Live sites (first) |
|---|---|---|---|---|---|
| `bg-amber-500` | 1 | Nothing / inherited colour (palette cleared) | **DEFECT** | Status colour: error/warning/success map to `status-error`/`status-warning`/`status-success` at the stated opacity (G-VIS-17, G-ITEM-11). | `routes/explorer/views/GridView/FileCard.tsx:209` |
| `bg-amber-500/10` | 1 | Nothing / inherited colour (palette cleared) | **DEFECT** | Status colour: error/warning/success map to `status-error`/`status-warning`/`status-success` at the stated opacity (G-VIS-17, G-ITEM-11). | `components/modals/PreflightPanel.tsx:101` |
| `bg-amber-500/15` | 2 | Nothing / inherited colour (palette cleared) | **DEFECT** | Status colour: error/warning/success map to `status-error`/`status-warning`/`status-success` at the stated opacity (G-VIS-17, G-ITEM-11). | `components/modals/PreflightPanel.tsx:233`, `routes/explorer/components/PlanMark.tsx:38` |
| `bg-app-darkBox` | 9 | Nothing / inherited colour (palette cleared) | **DEFECT** | Typo for token `app-dark-box`; the name says a dark box fill, at the stated opacity (G-HOME-1, G-LIST-1). | `components/ErrorBoundary.tsx:31`, `components/JobManager/renderers/FileCopyRenderer.tsx:191` |
| `bg-app-darkBox/50` | 1 | Nothing / inherited colour (palette cleared) | **DEFECT** | Typo for token `app-dark-box`; the name says a dark box fill, at the stated opacity (G-HOME-1, G-LIST-1). | `routes/explorer/views/ListView/TableRow.tsx:133` |
| `bg-app-darkBox/95` | 1 | Nothing / inherited colour (palette cleared) | **DEFECT** | Typo for token `app-dark-box`; the name says a dark box fill, at the stated opacity (G-HOME-1, G-LIST-1). | `routes/explorer/File/ThumbstripScrubber.tsx:143` |
| `bg-blue-500` | 1 | Nothing / inherited colour (palette cleared) | **DEFECT** | Named hue is the intent: blue/indigo for info and connection-type dots (`status-info` for the Update chip). | `routes/overview/DevicePanel.tsx:277` |
| `bg-blue-500/15` | 1 | Nothing / inherited colour (palette cleared) | **DEFECT** | Named hue is the intent: blue/indigo for info and connection-type dots (`status-info` for the Update chip). | `routes/sources/Adapters.tsx:140` |
| `bg-gray-500` | 1 | Nothing / inherited colour (palette cleared) | **DEFECT** | Named hue is the intent. | `components/overlays/DaemonDisconnectedOverlay.tsx:104` |
| `bg-gray-600` | 1 | Nothing / inherited colour (palette cleared) | **DEAD-CODE** | Only used by unreachable or prototype surfaces (demo windows, Spacedrop, SyncSetup, SizeCircle, ViewModeMenu swatches, /daemon route, ContentBreakdown). | `windows/FloatingControls.tsx:31` |
| `bg-gray-800` | 1 | Nothing / inherited colour (palette cleared) | **DEAD-CODE** | Only used by unreachable or prototype surfaces (demo windows, Spacedrop, SyncSetup, SizeCircle, ViewModeMenu swatches, /daemon route, ContentBreakdown). | `windows/DemoWindow.tsx:169` |
| `bg-gray-900` | 4 | Nothing / inherited colour (palette cleared) | **DEAD-CODE** | Only used by unreachable or prototype surfaces (demo windows, Spacedrop, SyncSetup, SizeCircle, ViewModeMenu swatches, /daemon route, ContentBreakdown). | `windows/DemoWindow.tsx:113`, `windows/DemoWindow.tsx:122` |
| `bg-gray-900/50` | 1 | Nothing / inherited colour (palette cleared) | **DEAD-CODE** | Only used by unreachable or prototype surfaces (demo windows, Spacedrop, SyncSetup, SizeCircle, ViewModeMenu swatches, /daemon route, ContentBreakdown). | `windows/DemoWindow.tsx:69` |
| `bg-gray-950` | 1 | Nothing / inherited colour (palette cleared) | **DEAD-CODE** | Only used by unreachable or prototype surfaces (demo windows, Spacedrop, SyncSetup, SizeCircle, ViewModeMenu swatches, /daemon route, ContentBreakdown). | `windows/DemoWindow.tsx:67` |
| `bg-green-500` | 11 | Nothing / inherited colour (palette cleared) | **DEFECT** | Status colour: error/warning/success map to `status-error`/`status-warning`/`status-success` at the stated opacity (G-VIS-17, G-ITEM-11). | `components/overlays/DaemonDisconnectedOverlay.tsx:88`, `routes/overview/DevicePanel.tsx:272` |
| `bg-indigo-400` | 1 | Nothing / inherited colour (palette cleared) | **DEFECT** | Named hue is the intent: blue/indigo for info and connection-type dots (`status-info` for the Update chip). | `routes/overview/DevicePanel.tsx:282` |
| `bg-orange-500` | 2 | Nothing / inherited colour (palette cleared) | **DEAD-CODE** | Only used by unreachable or prototype surfaces (demo windows, Spacedrop, SyncSetup, SizeCircle, ViewModeMenu swatches, /daemon route, ContentBreakdown). Hand-checked 12-22: every use is the never-read `color` field in ViewModeMenu.tsx or the unimported SizeCircle.tsx. | `routes/explorer/ViewModeMenu.tsx:53`, `routes/explorer/views/SizeView/SizeCircle.tsx:53` |
| `bg-pink-500` | 2 | Nothing / inherited colour (palette cleared) | **DEAD-CODE** | Only used by unreachable or prototype surfaces (demo windows, Spacedrop, SyncSetup, SizeCircle, ViewModeMenu swatches, /daemon route, ContentBreakdown). Hand-checked 12-22: every use is the never-read `color` field in ViewModeMenu.tsx or the unimported SizeCircle.tsx. | `routes/explorer/ViewModeMenu.tsx:46`, `routes/explorer/views/SizeView/SizeCircle.tsx:48` |
| `bg-purple-500` | 3 | Nothing / inherited colour (palette cleared) | **DEAD-CODE** | Only used by unreachable or prototype surfaces (demo windows, Spacedrop, SyncSetup, SizeCircle, ViewModeMenu swatches, /daemon route, ContentBreakdown). Hand-checked 12-22: every use is the never-read `color` field in ViewModeMenu.tsx or the unimported SizeCircle.tsx. | `routes/explorer/ViewModeMenu.tsx:39`, `routes/explorer/ViewModeMenu.tsx:67` |
| `bg-red-400` | 1 | Nothing / inherited colour (palette cleared) | **DEFECT** | Status colour: error/warning/success map to `status-error`/`status-warning`/`status-success` at the stated opacity (G-VIS-17, G-ITEM-11). | `components/Sources/SourceStatusBadge.tsx:13` |
| `bg-red-500` | 8 | Nothing / inherited colour (palette cleared) | **DEFECT** | Status colour: error/warning/success map to `status-error`/`status-warning`/`status-success` at the stated opacity (G-VIS-17, G-ITEM-11). | `routes/explorer/views/GridView/FileCard.tsx:208`, `routes/trash/index.tsx:85` |
| `bg-red-500/10` | 11 | Nothing / inherited colour (palette cleared) | **DEFECT** | Status colour: error/warning/success map to `status-error`/`status-warning`/`status-success` at the stated opacity (G-VIS-17, G-ITEM-11). | `components/JobManager/JobsScreen/JobRow.tsx:146`, `components/modals/UndoModal.tsx:157` |
| `bg-red-500/15` | 2 | Nothing / inherited colour (palette cleared) | **DEFECT** | Status colour: error/warning/success map to `status-error`/`status-warning`/`status-success` at the stated opacity (G-VIS-17, G-ITEM-11). | `components/modals/PreflightPanel.tsx:232`, `routes/explorer/components/PlanMark.tsx:36` |
| `bg-red-900/20` | 1 | Nothing / inherited colour (palette cleared) | **DEAD-CODE** | Only used by unreachable or prototype surfaces (demo windows, Spacedrop, SyncSetup, SizeCircle, ViewModeMenu swatches, /daemon route, ContentBreakdown). | `windows/DemoWindow.tsx:221` |
| `bg-sidebar-inkDull/40` | 1 | Nothing / inherited colour (palette cleared) | **DEFECT** | Typo for token `sidebar-ink-dull`: the remote-instance dot fill at 40% (local is `bg-accent`). | `components/Inspector/variants/FileInspector.tsx:1305` |
| `bg-sidebar-inkFaint` | 1 | Nothing / inherited colour (palette cleared) | **DEAD-CODE** | Only used by unreachable or prototype surfaces (demo windows, Spacedrop, SyncSetup, SizeCircle, ViewModeMenu swatches, /daemon route, ContentBreakdown). | `windows/Spacedrop.tsx:155` |
| `bg-yellow-500` | 6 | Nothing / inherited colour (palette cleared) | **DEFECT** | Status colour: error/warning/success map to `status-error`/`status-warning`/`status-success` at the stated opacity (G-VIS-17, G-ITEM-11). | `components/overlays/DaemonDisconnectedOverlay.tsx:86`, `routes/overview/DevicePanel.tsx:287` |
| `bg-yellow-500/10` | 3 | Nothing / inherited colour (palette cleared) | **DEFECT** | Status colour: error/warning/success map to `status-error`/`status-warning`/`status-success` at the stated opacity (G-VIS-17, G-ITEM-11). | `components/JobManager/JobsScreen/JobRow.tsx:148` |
| `border-amber-500/20` | 1 | Nothing / inherited colour (palette cleared) | **DEFECT** | Status colour: error/warning/success map to `status-error`/`status-warning`/`status-success` at the stated opacity (G-VIS-17, G-ITEM-11). | `components/modals/PreflightPanel.tsx:101` |
| `border-gray-800` | 5 | Nothing / inherited colour (palette cleared) | **DEAD-CODE** | Only used by unreachable or prototype surfaces (demo windows, Spacedrop, SyncSetup, SizeCircle, ViewModeMenu swatches, /daemon route, ContentBreakdown). | `windows/DemoWindow.tsx:69`, `windows/DemoWindow.tsx:113` |
| `border-red-400/20` | 6 | Nothing / inherited colour (palette cleared) | **DEFECT** | Status colour: error/warning/success map to `status-error`/`status-warning`/`status-success` at the stated opacity (G-VIS-17, G-ITEM-11). | `routes/sources/index.tsx:121`, `routes/sources/Adapters.tsx:272` |
| `border-red-500` | 2 | Nothing / inherited colour (palette cleared) | **DEAD-CODE** | Only used by unreachable or prototype surfaces (demo windows, Spacedrop, SyncSetup, SizeCircle, ViewModeMenu swatches, /daemon route, ContentBreakdown). | `windows/DemoWindow.tsx:221`, `windows/DemoWindow.tsx:233` |
| `border-red-500/20` | 8 | Nothing / inherited colour (palette cleared) | **DEFECT** | Status colour: error/warning/success map to `status-error`/`status-warning`/`status-success` at the stated opacity (G-VIS-17, G-ITEM-11). | `components/modals/UndoModal.tsx:157`, `components/modals/MergeFoldersModal.tsx:212` |
| `border-red-500/30` | 2 | Nothing / inherited colour (palette cleared) | **DEFECT** | Status colour: error/warning/success map to `status-error`/`status-warning`/`status-success` at the stated opacity (G-VIS-17, G-ITEM-11). | `components/modals/PairingModal.tsx:406`, `components/modals/PairingModal.tsx:538` |
| `border-yellow-500/20` | 1 | Nothing / inherited colour (palette cleared) | **DEAD-CODE** | Only used by unreachable or prototype surfaces (demo windows, Spacedrop, SyncSetup, SizeCircle, ViewModeMenu swatches, /daemon route, ContentBreakdown). | `components/modals/SyncSetupModal.tsx:459` |
| `border-yellow-500/40` | 1 | Nothing / inherited colour (palette cleared) | **DEFECT** | Status colour: error/warning/success map to `status-error`/`status-warning`/`status-success` at the stated opacity (G-VIS-17, G-ITEM-11). | `routes/explorer/components/AddToLibraryModal.tsx:750` |
| `decoration-red-500/60` | 1 | Nothing / inherited colour (palette cleared) | **DEFECT** | Strike-through in `status-error` for removed or dropped items (sibling `line-through`). | `routes/redundancy/duplicates.tsx:198` |
| `decoration-red-500/70` | 1 | Nothing / inherited colour (palette cleared) | **DEFECT** | Strike-through in `status-error` for removed or dropped items (sibling `line-through`). | `routes/explorer/components/PlanMark.tsx:18` |
| `from-blue-500` | 1 | Nothing / inherited colour (palette cleared) | **DEFECT** | Overview stat bars are gradients (`from-X to-Y` pairs); draw the gradient in the named hues (G-HOME-4). | `routes/overview/HeroStats.tsx:196` |
| `from-gray-500` | 1 | Nothing / inherited colour (palette cleared) | **DEAD-CODE** | Only used by unreachable or prototype surfaces (demo windows, Spacedrop, SyncSetup, SizeCircle, ViewModeMenu swatches, /daemon route, ContentBreakdown). | `routes/overview/ContentBreakdown.tsx:66` |
| `from-green-500` | 2 | Nothing / inherited colour (palette cleared) | **DEFECT** | Overview stat bars are gradients (`from-X to-Y` pairs); draw the gradient in the named hues (G-HOME-4). | `routes/overview/HeroStats.tsx:174` |
| `from-orange-500` | 1 | Nothing / inherited colour (palette cleared) | **DEFECT** | Overview stat bars are gradients (`from-X to-Y` pairs); draw the gradient in the named hues (G-HOME-4). | `routes/overview/HeroStats.tsx:218` |
| `from-pink-500` | 1 | Nothing / inherited colour (palette cleared) | **DEFECT** | Overview stat bars are gradients (`from-X to-Y` pairs); draw the gradient in the named hues (G-HOME-4). | `routes/overview/HeroStats.tsx:248` |
| `from-purple-500` | 2 | Nothing / inherited colour (palette cleared) | **DEFECT** | Overview stat bars are gradients (`from-X to-Y` pairs); draw the gradient in the named hues (G-HOME-4). | `routes/overview/HeroStats.tsx:159` |
| `from-red-500` | 1 | Nothing / inherited colour (palette cleared) | **DEAD-CODE** | Only used by unreachable or prototype surfaces (demo windows, Spacedrop, SyncSetup, SizeCircle, ViewModeMenu swatches, /daemon route, ContentBreakdown). | `routes/overview/ContentBreakdown.tsx:52` |
| `from-teal-500` | 1 | Nothing / inherited colour (palette cleared) | **DEFECT** | Overview stat bars are gradients (`from-X to-Y` pairs); draw the gradient in the named hues (G-HOME-4). | `routes/overview/HeroStats.tsx:233` |
| `from-yellow-500` | 1 | Nothing / inherited colour (palette cleared) | **DEAD-CODE** | Only used by unreachable or prototype surfaces (demo windows, Spacedrop, SyncSetup, SizeCircle, ViewModeMenu swatches, /daemon route, ContentBreakdown). | `routes/overview/ContentBreakdown.tsx:59` |
| `hover:bg-app-darkBox` | 3 | Nothing / inherited colour (palette cleared) | **DEAD-CODE** | Only used by unreachable or prototype surfaces (demo windows, Spacedrop, SyncSetup, SizeCircle, ViewModeMenu swatches, /daemon route, ContentBreakdown). | `components/modals/SyncSetupModal.tsx:265`, `components/modals/SyncSetupModal.tsx:355` |
| `hover:bg-gray-500` | 1 | Nothing / inherited colour (palette cleared) | **DEAD-CODE** | Only used by unreachable or prototype surfaces (demo windows, Spacedrop, SyncSetup, SizeCircle, ViewModeMenu swatches, /daemon route, ContentBreakdown). | `windows/FloatingControls.tsx:31` |
| `hover:bg-green-600` | 1 | Nothing / inherited colour (palette cleared) | **DEAD-CODE** | Only used by unreachable or prototype surfaces (demo windows, Spacedrop, SyncSetup, SizeCircle, ViewModeMenu swatches, /daemon route, ContentBreakdown). | `routes/daemon/index.tsx:236` |
| `hover:bg-red-500` | 3 | Nothing / inherited colour (palette cleared) | **DEFECT** | Status colour: error/warning/success map to `status-error`/`status-warning`/`status-success` at the stated opacity (G-VIS-17, G-ITEM-11). | `components/JobManager/renderers/GenericRenderer.tsx:71`, `components/JobManager/renderers/FileCopyRenderer.tsx:232` |
| `hover:bg-red-500/80` | 1 | Nothing / inherited colour (palette cleared) | **DEFECT** | Status colour: error/warning/success map to `status-error`/`status-warning`/`status-success` at the stated opacity (G-VIS-17, G-ITEM-11). | `routes/sources/SourceDetail.tsx:440` |
| `hover:bg-red-600` | 2 | Nothing / inherited colour (palette cleared) | **DEAD-CODE** | Only used by unreachable or prototype surfaces (demo windows, Spacedrop, SyncSetup, SizeCircle, ViewModeMenu swatches, /daemon route, ContentBreakdown). | `windows/FloatingControls.tsx:24`, `routes/daemon/index.tsx:248` |
| `hover:border-gray-700` | 1 | Nothing / inherited colour (palette cleared) | **DEAD-CODE** | Only used by unreachable or prototype surfaces (demo windows, Spacedrop, SyncSetup, SizeCircle, ViewModeMenu swatches, /daemon route, ContentBreakdown). | `windows/DemoWindow.tsx:122` |
| `hover:text-red-500` | 1 | Nothing / inherited colour (palette cleared) | **DEFECT** | Error text is `status-error` (red); the class name says red (G-VIS-1). | `components/modals/RenameModal.tsx:316` |
| `placeholder:text-sidebar-inkDull` | 2 | Nothing / inherited colour (palette cleared) | **DEFECT** | Typo for token `sidebar-ink-dull`; the name says dull text (G-EXP-13, G-VIS-14). | `components/Inspector/variants/FileInspector.tsx:1449`, `components/Inspector/variants/KnowledgeInspector.tsx:146` |
| `placeholder:text-sidebar-inkFaint` | 3 | Nothing / inherited colour (palette cleared) | **DEFECT** | Typo for token `sidebar-ink-faint`; the name says faint text (G-VIS-14). | `routes/explorer/components/PathBar.tsx:904`, `:922`, `:982` |
| `ring-blue-500/30` | 1 | Nothing / inherited colour (palette cleared) | **DEFECT** | Named hue is the intent: blue/indigo for info and connection-type dots (`status-info` for the Update chip). | `routes/sources/Adapters.tsx:140` |
| `ring-red-500` | 1 | Nothing / inherited colour (palette cleared) | **DEFECT** | Status colour: error/warning/success map to `status-error`/`status-warning`/`status-success` at the stated opacity (G-VIS-17, G-ITEM-11). | `routes/explorer/views/GridView/FileCard.tsx:199` |
| `text-amber-400` | 4 | Nothing / inherited colour (palette cleared) | **DEFECT** | Status colour: error/warning/success map to `status-error`/`status-warning`/`status-success` at the stated opacity (G-VIS-17, G-ITEM-11). | `routes/explorer/components/PathBar.tsx:153`, `routes/explorer/components/PathBar.tsx:348` |
| `text-amber-500` | 4 | Nothing / inherited colour (palette cleared) | **DEFECT** | Status colour: error/warning/success map to `status-error`/`status-warning`/`status-success` at the stated opacity (G-VIS-17, G-ITEM-11). | `components/modals/PreflightPanel.tsx:101`, `components/modals/PreflightPanel.tsx:188` |
| `text-blue-400` | 2 | Nothing / inherited colour (palette cleared) | **DEFECT** | Named hue is the intent: blue/indigo for info and connection-type dots (`status-info` for the Update chip). | `routes/sources/Adapters.tsx:140`, `routes/sources/SourceDetail.tsx:487` |
| `text-gray-300` | 1 | Nothing / inherited colour (palette cleared) | **DEAD-CODE** | Only used by unreachable or prototype surfaces (demo windows, Spacedrop, SyncSetup, SizeCircle, ViewModeMenu swatches, /daemon route, ContentBreakdown). | `windows/DemoWindow.tsx:237` |
| `text-gray-400` | 6 | Nothing / inherited colour (palette cleared) | **DEAD-CODE** | Only used by unreachable or prototype surfaces (demo windows, Spacedrop, SyncSetup, SizeCircle, ViewModeMenu swatches, /daemon route, ContentBreakdown). | `windows/DemoWindow.tsx:76`, `windows/DemoWindow.tsx:90` |
| `text-gray-450` | 1 | Nothing / inherited colour (palette cleared) | **DEFECT** | Gutter line numbers use `ink-faint`. Nearest: gray-450 read as the OKLCH midpoint of Tailwind v4.1.11 gray-400/500 (#818998) is ΔE_ok 0.018 from dark `ink-faint` and 0.044 from light `ink-faint`; the Tailwind steps gray-400 and gray-500 tie at 0.078. Director 12-22, provisional (Jamie's answer overrides). | `components/QuickPreview/TextViewer.tsx:144` |
| `text-gray-500` | 2 | Nothing / inherited colour (palette cleared) | **DEAD-CODE** | Only used by unreachable or prototype surfaces (demo windows, Spacedrop, SyncSetup, SizeCircle, ViewModeMenu swatches, /daemon route, ContentBreakdown). | `windows/DemoWindow.tsx:148`, `windows/DemoWindow.tsx:179` |
| `text-green-500` | 5 | Nothing / inherited colour (palette cleared) | **DEFECT** | Status colour: error/warning/success map to `status-error`/`status-warning`/`status-success` at the stated opacity (G-VIS-17, G-ITEM-11). | `components/modals/CreateLibraryModal.tsx:246`, `routes/explorer/components/AddToLibraryModal.tsx:860` |
| `text-purple-500` | 1 | Nothing / inherited colour (palette cleared) | **DEAD-CODE** | Only used by unreachable or prototype surfaces (demo windows, Spacedrop, SyncSetup, SizeCircle, ViewModeMenu swatches, /daemon route, ContentBreakdown). | `components/SyncMonitor/components/ActivityFeed.tsx:76` |
| `text-red-400` | 19 | Nothing / inherited colour (palette cleared) | **DEFECT** | Error text is `status-error` (red); the class name says red (G-VIS-1). | `components/JobManager/components/CopyJobDetails.tsx:156`, `components/modals/CreateLibraryModal.tsx:286` |
| `text-red-500` | 28 | Nothing / inherited colour (palette cleared) | **DEFECT** | Error text is `status-error` (red); the class name says red (G-VIS-1). | `Settings/pages/ConnectedAppsSettings.tsx:327`, `Settings/pages/ConnectedAppsSettings.tsx:384` |
| `text-sidebar-inkDull` | 72 | Nothing / inherited colour (palette cleared) | **DEFECT** | Typo for token `sidebar-ink-dull`; the name says dull text (G-EXP-13, G-VIS-14). | `components/Inspector/Inspector.tsx:116` |
| `text-sidebar-inkDull/70` | 1 | Nothing / inherited colour (palette cleared) | **DEFECT** | Typo for token `sidebar-ink-dull`; the name says dull text (G-EXP-13, G-VIS-14). | `components/Inspector/variants/FileInspector.tsx:1088` |
| `text-sidebar-inkFaint` | 6 | Nothing / inherited colour (palette cleared) | **DEFECT** | Typo for token `sidebar-ink-faint`; the name says faint text (G-VIS-14). | `components/Inspector/primitives/Section.tsx:16` |
| `text-yellow-200` | 1 | Nothing / inherited colour (palette cleared) | **DEAD-CODE** | Only used by unreachable or prototype surfaces (demo windows, Spacedrop, SyncSetup, SizeCircle, ViewModeMenu swatches, /daemon route, ContentBreakdown). | `components/modals/SyncSetupModal.tsx:460` |
| `text-yellow-500` | 4 | Nothing / inherited colour (palette cleared) | **DEFECT** | Status colour: error/warning/success map to `status-error`/`status-warning`/`status-success` at the stated opacity (G-VIS-17, G-ITEM-11). | `components/JobManager/JobsScreen/JobRow.tsx:148` |
| `to-amber-500` | 1 | Nothing / inherited colour (palette cleared) | **DEAD-CODE** | Only used by unreachable or prototype surfaces (demo windows, Spacedrop, SyncSetup, SizeCircle, ViewModeMenu swatches, /daemon route, ContentBreakdown). | `routes/overview/ContentBreakdown.tsx:59` |
| `to-cyan-500` | 3 | Nothing / inherited colour (palette cleared) | **DEFECT** | Overview stat bars are gradients (`from-X to-Y` pairs); draw the gradient in the named hues (G-HOME-4). | `routes/overview/HeroStats.tsx:140` |
| `to-emerald-500` | 2 | Nothing / inherited colour (palette cleared) | **DEFECT** | Overview stat bars are gradients (`from-X to-Y` pairs); draw the gradient in the named hues (G-HOME-4). | `routes/overview/HeroStats.tsx:174` |
| `to-green-500` | 1 | Nothing / inherited colour (palette cleared) | **DEFECT** | Overview stat bars are gradients (`from-X to-Y` pairs); draw the gradient in the named hues (G-HOME-4). | `routes/overview/HeroStats.tsx:233` |
| `to-orange-500` | 1 | Nothing / inherited colour (palette cleared) | **DEAD-CODE** | Only used by unreachable or prototype surfaces (demo windows, Spacedrop, SyncSetup, SizeCircle, ViewModeMenu swatches, /daemon route, ContentBreakdown). | `routes/overview/ContentBreakdown.tsx:52` |
| `to-pink-500` | 2 | Nothing / inherited colour (palette cleared) | **DEFECT** | Overview stat bars are gradients (`from-X to-Y` pairs); draw the gradient in the named hues (G-HOME-4). | `routes/overview/HeroStats.tsx:159` |
| `to-red-500` | 1 | Nothing / inherited colour (palette cleared) | **DEFECT** | Overview stat bars are gradients (`from-X to-Y` pairs); draw the gradient in the named hues (G-HOME-4). | `routes/overview/HeroStats.tsx:218` |
| `to-rose-500` | 1 | Nothing / inherited colour (palette cleared) | **DEFECT** | Overview stat bars are gradients (`from-X to-Y` pairs); draw the gradient in the named hues (G-HOME-4). | `routes/overview/HeroStats.tsx:248` |
| `to-slate-500` | 1 | Nothing / inherited colour (palette cleared) | **DEAD-CODE** | Only used by unreachable or prototype surfaces (demo windows, Spacedrop, SyncSetup, SizeCircle, ViewModeMenu swatches, /daemon route, ContentBreakdown). | `routes/overview/ContentBreakdown.tsx:66` |
| `text-gray-350` | 1 | Inherits | **DEFECT** | Input icons use `ink-dull`. Nearest: gray-350 read as the OKLCH midpoint of Tailwind v4.1.11 gray-300/400 (#b4bbc5) is ΔE_ok 0.042 from dark `ink-dull` (next: dark `ink`, 0.134); gray-300 and gray-400 tie at 0.083. Chosen on the default dark theme. Director 12-22, provisional (Jamie's answer overrides). | `@spacedrive/primitives` Input.tsx:109 |
| `text-md` | 1 | Nothing (not a v4 utility) | **DEFECT** | Button `lg` is 16px (`text-base`) (G-VIS-18). Director 12-22, provisional (Jamie's answer overrides). | `@spacedrive/primitives` Button.tsx:41 |
| `hover:bg-opacity-90` | 1 | Nothing | **DEFECT** | Hover feedback on `colored` Button; sibling variants use `hover:brightness-110`, so use that. | `@spacedrive/primitives` Button.tsx:69 |
| `border-red-500 / focus-within:ring-red-400/30` | 2 | No red border or ring | **DEFECT** | Input `error` variant is named for a red error border and ring (G-VIS-1; HRN roadmap Input card). | `@spacedrive/primitives` Input.tsx:53-55 |
| `text-green-500 / text-red-500 / text-yellow-500` | 3 | Toast icons inherit ink-faint | **DEFECT** | Toast icon colour by type: success, error, warning (G-VIS-16). | `@spacedrive/primitives` Toast.tsx:131-135 |
| `border-red-500 bg-red-500 (Button colored)` | 2 | Transparent button, white text | **DEFECT** | Danger button is red-filled (G-DLG-1, G-VIS-4); use `status-error` fill. | `@spacedrive/primitives` Dialog.tsx:233-235,287-288 |
| `border-gray-300 / border-gray-300/10` | 2 | No border colour (currentColor) | **DEFECT** | Checkbox border; sibling Input uses `app-line`, so use `app-line`. | `@spacedrive/primitives` Checkbox.tsx:11,47 |

## B. Registered keybinds

Rule: every registered shortcut works (decisions 19:57). Source: [keyboard.md](ui-reference/keyboard.md), G-KEY-1, G-SET-1, G-TAB-7.

| Id | Combo (mac) | React today | Verdict | Native behaviour and intent |
|---|---|---|---|---|
| `explorer.openFile` | ⌘O | Hint only | **DEFECT** | Open the selection; same action as double-click. |
| `explorer.revealInNativeExplorer` | ⌘⇧R | Hint only | **DEFECT** | Reveal in Finder. |
| `explorer.renameFile` | Enter | Works | **INTENDED** | Copied. |
| `explorer.selectAll` | ⌘A | Raw handler | **DEFECT** | Bind through the registry; select the on-screen listing order (G-SEL-3). |
| `explorer.cut` | ⌘X | Works | **INTENDED** | Copied (keyboard copy/cut skip virtual items, G-FOP-5). |
| `explorer.copy` | ⌘C | Works | **INTENDED** | Copied (keyboard copy/cut skip virtual items, G-FOP-5). |
| `explorer.paste` | ⌘V | Works | **INTENDED** | Copied (keyboard copy/cut skip virtual items, G-FOP-5). |
| `explorer.duplicate` | ⌘D | Works | **INTENDED** | Copied (keyboard copy/cut skip virtual items, G-FOP-5). |
| `explorer.undo` | ⌘Z | Works | **INTENDED** | Copied (keyboard copy/cut skip virtual items, G-FOP-5). |
| `explorer.delete` | ⌘⌫ | Works | **INTENDED** | Copied (keyboard copy/cut skip virtual items, G-FOP-5). |
| `explorer.permanentDelete` | ⌘⌥⌫ | Works | **INTENDED** | Copied (keyboard copy/cut skip virtual items, G-FOP-5). |
| `explorer.navigateBack / navigateForward` | ⌘← / ⌘→ | Dead | **DEFECT** | Back/forward, per-tab history (G-NAV-4, G-NAV-5). |
| `explorer.navigateToParent` | ⌘↑ | Dead | **DEFECT** | Enclosing folder. |
| `explorer.toggleMetadata` | ⌘I | Dead | **DEFECT** | Toggle the inspector panel. |
| `explorer.toggleQuickPreview` | Space | Works | **INTENDED** | Copied (one item selected). |
| `explorer.moveUp/Down/Left/Right` | arrows | Raw per-view handlers | **DEFECT** | One handler through the registry; first press selects the first item (G-SEL-2, G-SEL-4). |
| `explorer.extendSelectionUp..Right` | ⇧+arrows | List view only | **DEFECT** | Shift-extend in every selectable view. |
| `explorer.enterTagMode / exitTagMode` | T / Esc | Works | **INTENDED** | Copied; T does not feed typeahead (G-TAGM-1). |
| `explorer.toggleTag1..10` | 1..9, 0 | Works in tag mode | **INTENDED** | Copied. |
| `explorer.clearSelection` | Esc | Raw handler | **DEFECT** | Bind through the registry. |
| `global.openCommandPalette` | ⌘⇧P | Dead | **DEAD-CODE** | Documented no-op until Jamie decides on a command palette (decisions). |
| `global.openSettings` | ⌘, | Dead | **DEFECT** | Open the single Settings window; add an app-menu item (G-SET-1). |
| `global.newTab / closeTab` | ⌘T / ⌘W | Works | **INTENDED** | Copied; ⌘W closes only with more than one tab. |
| `global.nextTab / previousTab` | ⌘⇧] / ⌘⇧[ | Never fires | **DEFECT** | Match the physical bracket key (G-KEY-2). |
| `global.selectTab1..9` | ⌘1..⌘9 | Works | **INTENDED** | Copied. |
| `global.focusSearchBar` | ⌘F | Works | **INTENDED** | Copied; works from inside a field. |
| `mediaViewer.close / next / previous` | Esc, →, ← | Dead | **DEFECT** | Register and handle in the media viewer. |
| `quickPreview.close` | Esc | Own handler | **DEFECT** | Register through the registry. |
| `quickPreview.closeWithSpace` | Space | Own handler | **DEFECT** | Register through the registry; Space closes the preview (Finder, G-QP-1). Director 12-22, provisional (Jamie's answer overrides). |

## C. Dark-only icons

Decision (19:57): use the light and dark icon sets by theme. All of these are DEFECT:

- G-ITEM-1, G-ICON-3, G-VIS-5, G-KINDS-4: file-kind art hard-codes `isDark = true` (`Thumb.tsx:86,215`, `file-kinds/index.tsx:142-147`); the `_Light` art exists.
- G-ICON-19: `Drive-Box` / `Drive-box_Light` naming mismatch; resolve the pair explicitly.
- G-ICON-20, G-ICON-24, G-ICON-29: cloud sources, system folders and Overview art never switch; switch like the other sidebar sources (`sourceIcon.ts:39-42`).
- G-ICON-13 stays INTENDED: four device icons (PC, Mobile-Android, MiniSilverBox, SilverBox) have no `_Light` art, so they stay as is until art exists.

## D. Dead handlers and dead controls

Controls that look live and do nothing. Verdict is DEAD-CODE (do not build) unless noted:

- DEFECT, wire it: Quick Look menu item (G-MENU-1, same action as Space); File menu Duplicate / Rename / Move to Trash (G-KEY-6); Open and Reveal hints (G-MENU-3, G-KEY-1); Cmd+, (G-SET-1, G-TAB-7).
- DEAD-CODE: daemon overlay Help button (G-DMN-2); Adapters Install (G-SHL-19, G-STOR-2); Storage search bar (G-SHL-18, G-STOR-1); File Kinds and device tile clicks (G-KINDS-1, G-ICON-11); sidebar drop handlers (G-DND-3, G-SB-2); `contextTags` prop (G-SB-14); `ContextMenuWindow` listener (G-MENU-11); Spacedrop and sync setup (G-DMN-8, G-DLG-8).
- DEFECT, hide it: Inspector Favorite button (G-INSP-1) until the favorite-persist daemon op (separate card) lands; Director 12-22, provisional (Jamie's answer overrides).

## E. G-* gap register

Grouped by page; the gap text is the first sentence of the entry on the linked page. `intent` is the cited reason for the verdict.


<a id="activity-and-toasts"></a>
### activity-and-toasts ([activity-and-toasts.md](ui-reference/activity-and-toasts.md))

| Gap | What | Verdict | Intent / decision |
|---|---|---|---|
| G-ACT-1 | Cancelled jobs are counted in "total" but appear in no group. Gap. | **DEFECT** | Counts and groups must agree; the "total" is meant to be the sum of the groups (JobsScreen/index.tsx:22-27). Add a Cancelled group. |
| G-ACT-2 | The status chip shows the raw lowercase enum. Replicate. | **INTENDED** | Copied: raw lowercase enum chip (R-ACT item). |
| G-ACT-3 | Undo is not offered in JobRow, only in JobCard (Home). Gap. | **INTENDED** | Missing feature, not a React defect; not built in parity. |
| G-ACT-4 | Pause, resume and cancel failures are silent (console only). Gap. | **DEFECT** | Failures must surface; sibling file operations report errors with a toast (useFileContextMenu). Show an error toast. |
| G-ACT-5 | No top bar items on /activity; the header's X button duplicates Back. Replicate. | **INTENDED** | Copied as React renders it. |
| G-ACT-6 | JobManagerPopover (sidebar popover with "Job Manager" header, 360px) is dead code: exported but mounted nowhere, and it links to /jobs. Do not replicate. | **DEAD-CODE** | Dead code: exported, mounted nowhere (gap entry says do not replicate). |
| G-ACT-7 | JobProgressBar colors are hard-coded RGB values, not tokens. Light theme gets the same colors. List. | **INTENDED** | Hard-coded job colors copied; light theme gets the same colors. |
| G-ACT-8 | No live updates for the counters (no subscription). Gap; a GPUI client may subscribe, but list it as an improvement. | **INTENDED** | Missing feature, not a React defect; not built in parity. |
| G-ACT-9 | SyncMonitorPopover is dead and links to /sync, which does not exist. Do not replicate. | **DEAD-CODE** | Dead code: exported, mounted nowhere (gap entry says do not replicate). |
| G-ACT-10 | The toast background token is bg-app-dark-box at 90%; [visual-system.md](ui-reference/visual-system.md) should confirm it reads on the light theme. | **INTENDED** | Copied as React renders it. |
| G-ACT-11 | Toaster placement and timing are sonner defaults rather than explicit; replicate the defaults (bottom-right, 4s). | **INTENDED** | Copied as React renders it. |

<a id="analyzer"></a>
### analyzer ([analyzer.md](ui-reference/analyzer.md))

| Gap | What | Verdict | Intent / decision |
|---|---|---|---|
| G-ANLZ-1 | A slice that covers the whole circle (start 0, end 1) draws nothing, because the SVG arc's start and end points coincide. | **DEFECT** | A full-circle slice must draw a ring; the chart's purpose is to show proportions (Sunburst.tsx arc math). |
| G-ANLZ-2 | The file-row link hard-codes `device_slug: "local"` and splits on "/" only, which breaks Windows paths and paired devices. | **INTENDED** | Keep device_slug "local" (G-DATA-21); macOS paths only. |
| G-ANLZ-3 | "Up" can climb above the source root, because it only strips one segment. | **DEFECT** | "Up" must stop at the source root; the control means "parent within this source" (analyzer/index.tsx:146,157-164). |
| G-ANLZ-4 | No loading or error state in the detail view; the page is blank until the tree arrives. | **DEFECT** | Add a loading/error state; blank page is a missing branch, siblings (File Kinds, Trash) have loading text. |
| G-ANLZ-5 | Not attached sources are dimmed to 70% but still open. | **INTENDED** | Copied (dimmed, still opens). |

<a id="explorer-column"></a>
### explorer-column ([explorer-column.md](ui-reference/explorer-column.md))

| Gap | What | Verdict | Intent / decision |
|---|---|---|---|
| G-COL-1 | Path ancestors look identical to the focused selection. Finder grays out the ancestors in inactive columns. Anti-Finder; list and decide. | **INTENDED** | Missing Finder behaviour, not an intended React behaviour. Copy React; revisit after parity. |
| G-COL-2 | Double-click on a file does nothing (Finder opens it). Missing. | **DEFECT** | Double-click on a file opens it, as grid and list do (sibling views, NAV-1). |
| G-COL-3 | No rename field in column view; folder rows are not drop targets; no marquee. | **INTENDED** | Missing Finder behaviour, not an intended React behaviour. Copy React; revisit after parity. |
| G-COL-4 | The "next column" query omits `overlay`, so in plan preview the next column's listing differs from the rendered column's. | **DEFECT** | Next-column query must use the same overlay as the rendered column (ColumnView.tsx:241-249 vs Column.tsx:136-143). |
| G-COL-5 | Column width slider does not update live (section 2). | **DEFECT** | The Column Width slider is a visible control and must apply live (same as EXP-3). |
| G-COL-6 | No preview column for a selected file (Finder shows one). Missing feature. | **INTENDED** | Missing Finder behaviour, not an intended React behaviour. Copy React; revisit after parity. |

<a id="data"></a>
### data ([data.md](ui-reference/data.md))

| Gap | What | Verdict | Intent / decision |
|---|---|---|---|
| G-DATA-1 | Unit-input queries get {} from several call sites: core.status and one other settings screen, so those two screens get an `invalid type: map, expected unit` error and render nothing for device info. GPUI sends null for unit inputs. | **DEAD-CODE** | Implementation or wire detail of the TS client only; nothing to build natively. |
| G-DATA-2 | useLibraryQuery spreads options after its own enabled, so a caller passing enabled:true overrides the "no library" guard and the query throws "No library selected". | **DEAD-CODE** | Defect in the TS hook; gap entry says do not replicate. |
| G-DATA-3 | Web never persists the selected library; reload always lands on libraries[0]. Desktop persists. GPUI is desktop: persist. | **INTENDED** | Desktop persists the selected library; native keeps one library per window (decisions 13:25). |
| G-DATA-4 | get_daemon_status returns socket_addr but the Platform type expects socket_path. Harmless; nothing reads it. | **DEAD-CODE** | Implementation or wire detail of the TS client only; nothing to build natively. |
| G-DATA-5 | The Tauri error and loading screens use bg-gray-950 and text-white, not theme tokens. Visual area should decide. | **INTENDED** | Daemon error and loading screens stay dark (DMN-6). |
| G-DATA-6 | Web drops Refresh for every normalized query: HttpTransport rejects any event whose body has no matching resource_type, and Refresh is a bare string with no body. | **DEFECT** | Honour Refresh events (gap entry: bug). |
| G-DATA-7 | Web ignores library_id and path_scope, so every live list on web sees every file event in the daemon and depends on the client-side parent filter. | **DEAD-CODE** | Hand-checked 12-22: web-only. `HttpTransport` shares one EventSource on purpose (browser 6-connection cap, packages/ts-client/src/transport.ts:274-279) and the daemon filters by variant and resource type for the other transports (:308). Native note: native subscriptions pass library_id and path_scope in the daemon request, as Tauri does. |
| G-DATA-8 | library_id never narrows resource events on the daemon either, so a volume or device event from another open library can merge into the current list. Known gap. | **INTENDED** | Core gap; client keeps filtering by parent. |
| G-DATA-9 | No "tag" or "content_kind" resource emitter exists in core (searched every Identifiable impl and register_resource! call). | **DEAD-CODE** | No emitter exists; subscriptions never fire. Do not subscribe. |
| G-DATA-10 | useSyncMonitor reads camelCase fields (newState, peerDeviceId, peerName, activityType) and tests 'BroadcastSent' in activityType, but the events carry snake_case fields and activity_type is {type, data}. | **DEAD-CODE** | useSyncMonitor feeds the dead SyncMonitor (ACT-9). |
| G-DATA-11 | useTheme's handler does 'ConfigChanged' in event without a string guard. It only works because the filter excludes bare-string events. | **DEAD-CODE** | Implementation or wire detail of the TS client only; nothing to build natively. |
| G-DATA-12 | A Tauri event subscription that loses its TCP stream ends silently. It recovers only because a daemon loss also unmounts the Shell. | **DEFECT** | A lost subscription must resubscribe or surface the loss; silent end is a hole. |
| G-DATA-13 | SubscriptionManager logs every subscribe and cleanup with console.log. Noise only. | **DEAD-CODE** | Implementation or wire detail of the TS client only; nothing to build natively. |
| G-DATA-14 | None in the table itself. Gaps of individual call sites are listed in sections 1, 2, 4 and 5. | **DEAD-CODE** | No entry (empty by definition). |
| G-DATA-15 | The keyboard hook keeps its own files.directory_listing query without folders_first and overlay, so typeahead and arrow navigation index into a list that can be ordered differently from the one on screen when foldersFirst is on, and it runs even in search and virtual modes. | **DEFECT** | Hand-checked 12-22: typeahead and arrow navigation must index the on-screen listing (with folders_first and overlay), not a second fetch (useExplorerKeyboard.ts:59). |
| G-DATA-16 | Undo fetches the entire job history with {status: null} and no limit while the jobs panel caps at 200. Performance gap. | **DEFECT** | Hand-checked 12-22: undo reads job history capped at 200, like the jobs panel (`JOB_HISTORY_LIMIT`, ts-client useJobs.ts:50,94; undo passes `{status: null}` with no limit, useExplorerKeyboard.ts:220-221). |
| G-DATA-17 | files.by_id is cached twice for one file when the popout inspector (LQ key) and FileInspector (NQ key) both mount. Duplicate fetch only. | **DEAD-CODE** | Implementation or wire detail of the TS client only; nothing to build natively. |
| G-DATA-18 | The tag filter in the search toolbar uses an LQ key ("tags.search"), which useRefetchTagQueries ("query:tags.search") does not refresh. | **DEFECT** | The tag list must refresh with tag changes (intended by useRefetchTagQueries). |
| G-DATA-19 | Filtered mode maps sort "type" to Size. Product decision or bug; keep visible behavior. | **DEFECT** | Build a real Type sort in filtered search; never map "Type" to Size. Director 12-22, provisional (Jamie's answer overrides). |
| G-DATA-20 | The comment in useExplorerFiles lists a priority order (filtered > tag > recents > search > virtual > directory) that omits source and collection modes, which the code checks second and third. | **DEAD-CODE** | Implementation or wire detail of the TS client only; nothing to build natively. |
| G-DATA-21 | AddToLibraryModal validates paths with device_slug "local" and content search addresses sources the same way. Keep the literal. | **INTENDED** | Copied; platform or core decision, not a UI defect. |
| G-DATA-22 | The React app never calls libraries.delete or libraries.rename; the Library settings page has only config.library.* (section 4.20). Missing feature, not a GPUI task. | **INTENDED** | Copied; platform or core decision, not a UI defect. |
| G-DATA-23 | Web shows only icons for files the hot tier cannot answer (no thumbnail_path or small-image fallback, because convertFileSrc is absent). Platform difference; GPUI behaves like Tauri. | **INTENDED** | Copied; platform or core decision, not a UI defect. |
| G-DATA-24 | Grid cells never use content sidecar thumbnails (thumb/grid@1x) even though ServerContext's own doc example shows that. The hot tier replaced them. Keep the hot tier. | **INTENDED** | Copied; platform or core decision, not a UI defect. |
| G-DATA-25 | The Tauri sidecar server is unauthenticated on a loopback port and its doc comment says otherwise. Security note, not a UI concern. | **DEAD-CODE** | Implementation or wire detail of the TS client only; nothing to build natively. |
| G-DATA-26 | The Tauri media server has no /dav proxy; it relies on the share URL being reachable directly. Fine on the same machine. | **DEAD-CODE** | Implementation or wire detail of the TS client only; nothing to build natively. |
| G-DATA-27 | get_daemon_status returns socket_addr while the type promises socket_path (section 1 gaps). | **DEAD-CODE** | Implementation or wire detail of the TS client only; nothing to build natively. |
| G-DATA-28 | Tauri confirm uses window.confirm on macOS and Linux and a native ask() only on Windows, so the dialog looks different on each OS. | **DEFECT** | One native dialog on every platform (gap entry). |
| G-DATA-29 | openFilePickerDialog, saveFilePickerDialog and onDragEvent have no call sites in packages/interface/src. Do not build for them. | **DEAD-CODE** | No call sites. |
| G-DATA-30 | The core.status payload problem described above. Not verified against a running daemon. | **DEAD-CODE** | Implementation or wire detail of the TS client only; nothing to build natively. |

<a id="dialogs"></a>
### dialogs ([dialogs.md](ui-reference/dialogs.md))

| Gap | What | Verdict | Intent / decision |
|---|---|---|---|
| G-DLG-1 | The single danger CTA uses the `colored` variant, which has no background class; the red fill class is only applied in the two-button branch. | **DEFECT** | The danger CTA is meant to be red: the two-button branch applies the red fill (Dialog.tsx:233-235,287-288). |
| G-DLG-2 | Create library sets `dialog.state.open = false` directly instead of calling `dialogManager.setState`, so the dialog likely never closes after success and stays on "Initializing...". | **DEFECT** | Create library dialog must close on success (sets state directly instead of dialogManager.setState). |
| G-DLG-3 | Rename "Add a rule" select is fixed to value `replace`, so it displays "Replace text" instead of the placeholder, and picking "Replace text" again does not fire a change (Radix Select does not report the current value), so a second Replace rule cannot be added. | **DEFECT** | The Select must show its placeholder and fire on first choice. |
| G-DLG-4 | File Operation shows `⌘1/⌘2/⌘3` on every platform though Ctrl works off macOS; names shown without extension. | **DEFECT** | Platform shortcut labels, names with extension (same dialog already accepts Ctrl). |
| G-DLG-5 | File Operation Enter submits even while validation loads; Organize, Flatten, Archive, Extract Enter ignores `validation.isLoading`. | **DEFECT** | Hand-checked 12-22: Enter is inert whenever the submit button is disabled. The siblings' Enter does not wait for validation either (`useSubmitOnEnter` omits `validation.isLoading`, RearrangeModal.tsx:104,240, ArchiveModal.tsx:102,234); the cited intent is each modal's own `submitDisabled`, which includes it (RearrangeModal.tsx:113, FileOperationModal.tsx:223). |
| G-DLG-6 | File Operation calls `useLibraryQuery` inside `.map` (hook count follows the source count). | **DEAD-CODE** | Hook-order implementation detail. |
| G-DLG-7 | Give to agent code blocks use `bg-app-darkBox`, a class with no CSS, so they have no background. Failure box uses `bg-status-error/10` (works). | **DEFECT** | bg-app-darkBox is the intended code-block fill (token app-dark-box). |
| G-DLG-8 | SyncSetupModal is unreachable. Pairing modal uses `any` props and its own frame. | **DEAD-CODE** | SyncSetupModal unreachable; do not port. Pairing modal is a separate surface. |
| G-DLG-9 | Pairing copy buttons give no feedback; QR is drawn by a canvas library. | **INTENDED** | Copied; no feedback added. |

<a id="daemon-states"></a>
### daemon-states ([daemon-states.md](ui-reference/daemon-states.md))

| Gap | What | Verdict | Intent / decision |
|---|---|---|---|
| G-DMN-1 | CLI commands say "sd...", but the shipped CLI binary is sd-cli. Gap; flag before copying the strings. | **DEFECT** | Use the shipped binary name sd-cli (tauri.conf.json:66, AGENTS.md). |
| G-DMN-2 | "Help" button has no handler. Dead control. | **DEAD-CODE** | Help button has no handler and no destination; do not ship a dead control. |
| G-DMN-3 | Daemon manager toggles (Auto-start, Run in Process) are local state only, and the route is unreachable from the UI. Gap. | **DEAD-CODE** | Unreachable route / web-only / Spacedrop (dropped, decisions Q9). |
| G-DMN-4 | Status polling continues every 3s while connected. Gap (wasteful), list only. | **DEFECT** | No polling while connected; native subscribes to daemon state. |
| G-DMN-5 | Version fallbacks "2.0.0" and "2.0.0-pre.1" can show a wrong version. Gap. | **DEFECT** | Show the real version, never a hard-coded fallback. |
| G-DMN-6 | The overlays use the dark black styling on every theme. Replicate. | **INTENDED** | Overlays stay dark on every theme. |
| G-DMN-7 | Web has no equivalent of either overlay or the error boundary. | **DEAD-CODE** | Unreachable route / web-only / Spacedrop (dropped, decisions Q9). |
| G-DMN-8 | Spacedrop shows fake people and non-functional Share. Do not replicate. | **DEAD-CODE** | Unreachable route / web-only / Spacedrop (dropped, decisions Q9). |
| G-DMN-9 | On a platform without `getDaemonStatus` (web), `isLoading` never becomes false, so the page spins on "Checking..." forever and Start/Stop stay disabled. | **DEAD-CODE** | Web-only spinner and unreachable route toggles; not built. |
| G-DMN-10 | The toggles are local only and do nothing. | **DEAD-CODE** | Web-only spinner and unreachable route toggles; not built. |
| G-DMN-11 | The macOS notice shows on every platform. | **INTENDED** | Native is macOS-only for now, so the macOS notice is correct as shown. |
| G-DMN-12 | Uses `bg-sidebar-box`/`border-sidebar-line` inside a content page. | **DEFECT** | A content page uses content tokens (app-box, app-line), not sidebar-box/sidebar-line. |

<a id="drag-and-drop"></a>
### drag-and-drop ([drag-and-drop.md](ui-reference/drag-and-drop.md))

| Gap | What | Verdict | Intent / decision |
|---|---|---|---|
| G-DND-1 | List rows and media tiles cannot be dragged; column items drag one file even when several are selected. Gap. | **INTENDED** | Missing feature, not in React; not built in parity. |
| G-DND-2 | Only grid folder cards accept drops. Column folders, list folder rows, sidebar places/pins, path bar segments and tabs do not. Gap. | **INTENDED** | Missing feature, not in React; not built in parity. |
| G-DND-3 | The sidebar insert/add/reorder drop handlers in the provider are dead code. Gap; do not port until the sidebar has drop zones. | **DEAD-CODE** | Orphaned sidebar drop handlers; do not port. |
| G-DND-4 | No drag out to Finder/Explorer and no drag in from the OS. Gap (high user impact, anti-Finder). | **INTENDED** | Drag-out and drag-in not built for now (decisions Q11). |
| G-DND-5 | A drop always asks through a dialog preset to Copy, even within one volume. Finder moves by default on the same volume. Gap to decide with product; until then GPUI copies the dialog-first behavior. | **INTENDED** | Dialog-first copy kept (gap entry). |
| G-DND-6 | No spring-loaded folders. Gap. | **INTENDED** | Missing feature, not in React; not built in parity. |

<a id="explorer"></a>
### explorer ([explorer.md](ui-reference/explorer.md))

| Gap | What | Verdict | Intent / decision |
|---|---|---|---|
| G-EXP-1 | None specific to the frame. The 50ms tab guard is a React render-timing workaround; GPUI does not need it (replicate the outcome: never draw the old tab's listing in the new tab). | **INTENDED** | No gap; outcome copied. |
| G-EXP-2 | Per-path sort preferences never apply. The load writes `uiState.sortBy` but the context exposes the tab's `sortBy`. The coercion effect also reads the unused field. | **DEFECT** | Per-path sort and live column width are visible controls whose wiring reads the wrong field (context.tsx:761-766,828,885-896). Make them work. |
| G-EXP-3 | Column width slider does nothing live. `setViewSettings` only dispatches to UI state when one of `showFileSize`, the three video toggles, or `sizeViewItemLimit` is present; `columnWidth` is only saved to prefs. | **DEFECT** | Per-path sort and live column width are visible controls whose wiring reads the wrong field (context.tsx:761-766,828,885-896). Make them work. |
| G-EXP-4 | Folder view resets to grid. Because the load uses `prefs?.viewMode ?? defaultViewMode`, opening any folder that has never had its view changed shows grid even if the tab was in list. | **DEFECT** | A folder with no saved view opens in the tab's current view (Finder); the default view applies only when the tab has none. Director 12-22, provisional (Jamie's answer overrides). |
| G-EXP-5 | Scroll position is stored per tab but every view carries a "TODO: Preserve scroll position" comment and never reads it. | **DEFECT** | The per-tab scroll position is stored and every view has a TODO to restore it; restore it. |
| G-EXP-6 | Two `foldersFirst` defaults disagree; only the tab value is used. | **INTENDED** | Tab value true wins; copied. |
| G-EXP-7 | Search by name sorts descending (Z to A) because direction is always `Desc`. Likely a bug; list it, do not copy blindly. Needs a decision. | **DEFECT** | Sort Name must run A to Z; only date and size default to descending (useExplorerFiles.ts:101-104 forces Desc for every field). |
| G-EXP-8 | Switching media view to "Date Created" and then back to grid or list sends `sort_by: "created"` to `files.directory_listing`, which is not a `DirectorySortBy` value. | **DEFECT** | "created" is not a DirectorySortBy value; coerce on view switch (the coercion exists but reads the wrong field). |
| G-EXP-9 | No hidden-files toggle in browse. Finder has Cmd+Shift+. for this. Missing feature; list only. | **INTENDED** | Missing feature; not built in parity. |
| G-EXP-10 | Symlinks get no badge and no alias icon (an `Alias.webp` icon exists in `packages/assets/icons/`), and double-click does nothing for them in grid and list. | **DEFECT** | Symlinks show the Alias art (`packages/assets/icons/Alias.webp`) and double-click follows the link to its target. Director 12-22, provisional (Jamie's answer overrides). |
| G-EXP-11 | View option icons are `text-white`; in the light theme the panel background is white, so the icons vanish. Light-theme bug; GPUI should use the menu ink color and log it. | **DEFECT** | Use the menu ink color; text-white on a white light panel is invisible (ViewModeMenu.tsx:115-118). |
| G-EXP-12 | ⌘1 to ⌘6 hints are wrong: those combos switch tabs. Either remove the hints or add view keybinds; needs a decision. Do not copy a wrong hint without flagging. | **DEFECT** | Remove the wrong ⌘1 to ⌘6 hints from the Views menu. Tab-select (`global.selectTab1..9`) is unchanged; no view keybinds are added. Director 12-22, provisional (Jamie's answer overrides). |
| G-EXP-13 | Labels use `text-sidebar-inkDull` and `text-sidebar-inkFaint`, which generate no CSS, so the labels inherit the body color. | **DEFECT** | Intended tokens are sidebar-ink-dull / sidebar-ink-faint (dead-class table). |
| G-EXP-14 | `color` fields in the view options (`bg-accent`, `bg-purple-500`,...) are never rendered. | **DEAD-CODE** | Unused color field and commented-out Timeline view. |
| G-EXP-15 | A commented-out "Timeline" view remains. | **DEAD-CODE** | Unused color field and commented-out Timeline view. |
| G-EXP-16 | Column Width slider does not update live (section 2). | **DEFECT** | Per-path sort and live column width are visible controls whose wiring reads the wrong field (context.tsx:761-766,828,885-896). Make them work. |
| G-EXP-17 | "Fit to View" and "Reset Zoom" in size view do the same thing (section 9). | **INTENDED** | Fit to View and Reset Zoom stay as two entries doing the same thing (copied). |

<a id="file-operations"></a>
### file-operations ([file-operations.md](ui-reference/file-operations.md))

| Gap | What | Verdict | Intent / decision |
|---|---|---|---|
| G-FOP-1 | Cut items show no dimming and nothing shows clipboard contents. Gap. | **INTENDED** | Missing feature or deliberate product behaviour (confirm dialogs); gap entry says keep. Not built in parity. |
| G-FOP-2 | No interop with the OS clipboard (copy in Finder, paste in Spacedrive or the reverse). Gap. | **INTENDED** | Missing feature or deliberate product behaviour (confirm dialogs); gap entry says keep. Not built in parity. |
| G-FOP-3 | Shortcut labels `⌘1/⌘2/⌘3` show on Windows/Linux though the handler accepts Ctrl. Gap. | **DEFECT** | Show Cmd on macOS, Ctrl elsewhere; handler already accepts both. |
| G-FOP-4 | Cmd/Ctrl+1..3 in the dialog also trigger the global tab-select keybinds; S/K/O also feed the explorer typeahead behind the dialog; Enter in the dialog can also fire the explorer Rename keybind when files are selected **(static)**. | **DEFECT** | Modal suppression: a dialog owns its keys; gap entry says do not replicate. |
| G-FOP-5 | Keyboard copy/cut does not filter virtual items; the menu does. Minor gap. | **DEFECT** | Keyboard copy/cut must skip virtual items, as the menu does. |
| G-FOP-6 | Blur cancels the rename; the code comment calls this Finder behavior, but Finder commits on click-away. Product decision; React behavior is cancel. | **DEFECT** | Blur commits the rename (Finder). Same decision as ITEM-9. `routes/explorer/File/Title.tsx:24-29` already commits on blur, unlike `InlineNameEdit.tsx`. Director 12-22, provisional (Jamie's answer overrides). |
| G-FOP-7 | No click-to-rename on a selected name and no F2 on Windows/Linux. Gap. | **INTENDED** | Missing feature or deliberate product behaviour (confirm dialogs); gap entry says keep. Not built in parity. |
| G-FOP-8 | No inline rename in column, media or size views; Enter there leaves a hidden rename state (static). Gap. | **DEFECT** | Enter must not leave a hidden rename state in column, media, size views. |
| G-FOP-9 | The extension is not editable inline; changing it needs batch rename. Gap (Finder allows it with a confirmation). | **INTENDED** | Missing feature or deliberate product behaviour (confirm dialogs); gap entry says keep. Not built in parity. |
| G-FOP-10 | `packages/interface/src/routes/explorer/File/Title.tsx@723724b` is dead code. Ignore. | **DEAD-CODE** | Dead code (File/Title.tsx). |
| G-FOP-11 | The title (and success toast) keep "Trash" or "Delete" from when the dialog opened, even after the switch is flipped. Gap. | **DEFECT** | The title and toast must follow the Trash/Delete switch. |
| G-FOP-12 | Menu delete keeps the selection; keyboard delete clears it. Gap. | **DEFECT** | Menu and keyboard delete must treat the selection the same (keyboard clears). |
| G-FOP-13 | Finder moves to Trash immediately on ⌘⌫ with undo; Spacedrive always confirms. Product decision; keep the dialog. | **INTENDED** | Missing feature or deliberate product behaviour (confirm dialogs); gap entry says keep. Not built in parity. |
| G-FOP-14 | No ⌘⇧N / Ctrl+Shift+N for New Folder. Gap. | **INTENDED** | Missing feature or deliberate product behaviour (confirm dialogs); gap entry says keep. Not built in parity. |
| G-FOP-15 | New folders are not selected or renamed after creation. Gap. | **INTENDED** | Missing feature or deliberate product behaviour (confirm dialogs); gap entry says keep. Not built in parity. |
| G-FOP-16 | The code comment says "on this device" but the query is not filtered by device. Verify with [data.md](ui-reference/data.md) whether `jobs.list` is already device-local. | **INTENDED** | Copied; verify jobs.list device-locality against data.md during the card. |
| G-FOP-17 | Undo always confirms through a dialog; Finder undoes immediately. Product decision; keep the dialog. | **INTENDED** | Missing feature or deliberate product behaviour (confirm dialogs); gap entry says keep. Not built in parity. |
| G-FOP-18 | No redo. Gap. | **INTENDED** | Missing feature or deliberate product behaviour (confirm dialogs); gap entry says keep. Not built in parity. |

<a id="explorer-grid"></a>
### explorer-grid ([explorer-grid.md](ui-reference/explorer-grid.md))

| Gap | What | Verdict | Intent / decision |
|---|---|---|---|
| G-GRID-1 | Card content can be taller than the row pitch: about 144px at default against 140px; at gridSize 80 the thumb clamps to 60px and content is about 132px against a 100px pitch, so labels and tag dots overlap the next row. | **DEFECT** | Rows must size to content; overlapping labels are a defect (gap entry: treat as a bug). |
| G-GRID-2 | Error and warning colors for drop validation have no CSS (`ring-red-500`, `bg-red-500`, `bg-amber-500`), so an error target shows no ring and a banner with white text on no fill. | **DEFECT** | Drop-validation ring and badge use `status-error` and `status-warning` (FileCard.tsx:199-209), as ITEM-11. |
| G-GRID-3 | No keyboard focus indicator, no hover state, no window-unfocused selection style. Finder dims selection when the window loses focus. Missing feature; list only. | **INTENDED** | Missing feature; not built in parity. |
| G-GRID-4 | No loading or empty-folder state. | **INTENDED** | Missing feature; not built in parity. |
| G-GRID-5 | `focused` prop is passed and ignored. | **DEAD-CODE** | Ignored prop and padding with no effect. |
| G-GRID-6 | The 12px top and bottom padding on the sizer have no effect. | **DEAD-CODE** | Ignored prop and padding with no effect. |
| G-GRID-7 | The drag preview card labels the item with `file.name` only, so a dragged `photo.jpg` reads `photo`. | **DEFECT** | Drag preview shows the full file name with extension. |

<a id="overview"></a>
### overview ([overview.md](ui-reference/overview.md))

| Gap | What | Verdict | Intent / decision |
|---|---|---|---|
| G-HOME-1 | The device card fill `bg-app-darkBox` is a dead class. The intended token is `--color-app-dark-box`. The rendered card body has no fill and shows the page background. | **DEFECT** | Device card fill is the intended token app-dark-box (DevicePanel.tsx:367). |
| G-HOME-2 | No error state for `libraries.info`; a failure shows "Loading library statistics..." forever. | **DEFECT** | Add an error state for libraries.info instead of loading forever. |
| G-HOME-3 | Icon choices do not match labels: Total Storage uses Devices.webp, Connected Devices uses Mobile.webp, and both Library Size and Sources use Database.webp. | **INTENDED** | Copied (icon choices, counts, library-device count, HDD icon). |
| G-HOME-4 | StatCard `progress` (usage percent) and `color` gradients are computed and passed but never drawn. | **DEFECT** | Stat gradients and progress are computed and passed to be drawn (HeroStats.tsx:280-296, where StatCard drops `progress` and `color` as `_progress`/`_color`); draw them. |
| G-HOME-5 | Hard-coded "Apple A16 Bionic" for any Apple phone without a CPU model. | **DEFECT** | No hard-coded hardware for unknown Apple phones. |
| G-HOME-6 | Remote jobs are fetched once and are not reactive (code TODO). Remote progress shows `progress` or 0. | **DEFECT** | Remote jobs should react (code TODO at DevicePanel.tsx:101-106). |
| G-HOME-7 | "Connected Devices" counts library devices, not online ones ("registered in library"). | **INTENDED** | Copied (icon choices, counts, library-device count, HDD icon). |
| G-HOME-8 | OverviewTopBar ignores `libraryName`, so "Loading..." is never seen. | **INTENDED** | Copied (icon choices, counts, library-device count, HDD icon). |
| G-HOME-9 | SourceRow uses the HDD icon for every source and shows `toLocaleTimeString` without a date. | **INTENDED** | Copied (icon choices, counts, library-device count, HDD icon). |
| G-HOME-10 | ContentBreakdown, DeviceJobActivity and mockData are dead code. | **DEAD-CODE** | ContentBreakdown, DeviceJobActivity, mockData are dead. |

<a id="icons"></a>
### icons ([icons.md](ui-reference/icons.md))

| Gap | What | Verdict | Intent / decision |
|---|---|---|---|
| G-ICON-1 | Thirteen content kinds and symlinks have no art and draw Document (list above). Treat as a known gap; replicate the fallback for now. | **INTENDED** | Known art gap; fallback copied (7: xls mapping gap is art, fallback kept). |
| G-ICON-2 | `Code-20`, `Config-20`, `Font-20` and `Dotfile-20` exist only as outline glyphs, so code, config and font files have no 3D art. Known gap. | **INTENDED** | Known art gap; fallback copied (7: xls mapping gap is art, fallback kept). |
| G-ICON-3 | The light theme never uses `_Light` file art (hard-coded `isDark = true`). Visible behavior; replicate, but list as a light-theme gap. | **DEFECT** | Choose _Light art by theme (decisions 19:57). |
| G-ICON-4 | The file-name half of the badge lookup rarely works because `File.name` is the stem. Bug; do not try to "fix" it silently in GPUI, keep stem semantics and list it. | **DEFECT** | Look badges up by the full file name; the half that reads File.name is plainly meant to match full names (Dockerfile etc.). |
| G-ICON-5 | About 201 of the 564 badge names referenced by `icons.json` have no SVG in `Extras/` (for example `access`, `arduino`, `circleci`, `config`), so `beardedIconUrls[name]` is `undefined` and no badge shows. | **INTENDED** | No badge for names without art; the gap stays listed in icons.md (G-ICON-5). License: upstream BeardedBear/bearded-icons is GPL-3.0 (`LICENSE` on master; GitHub reports GPL-3.0), while this repo is Apache-2.0 and ships the vendored subset only under the author's permission (`packages/assets/svgs/ext/CREDITS.md`). No art is added without a new grant, and none of the 201 missing names has an SVG upstream anyway (0 of 201 in the master tree, 2026-12-22). Note: `typescript`, `python`, `json`, `markdown`, `yaml`, `shell` and `xml` art is in `Extras/`, but `ts`, `py`, `json`, `md`, `yml`, `sh` and `xml` reach it only through `languageIds`, which `getBeardedIcon` ignores. That is a lookup gap, not an art gap, and is not built here. Director 12-22, provisional (Jamie's answer overrides). |
| G-ICON-6 | Unknown extensions that collide with icon names (`.lock`, `.node`, `.box`) draw unrelated art. Bug; list, do not replicate on purpose. | **DEFECT** | Unknown extensions must not draw unrelated art (.lock, .node, .box). |
| G-ICON-7 | `Document_xls` cannot show for files the daemon classifies as `spreadsheet`. Known gap. | **INTENDED** | Known art gap; fallback copied (7: xls mapping gap is art, fallback kept). |
| G-ICON-8 | `Thumb.tsx` exports an unused `Icon` component. Dead code. | **DEAD-CODE** | Dead code or dead data. |
| G-ICON-9 | Three different kind-to-icon tables exist (explorer `getIcon`, File Kinds page, Knowledge view Phosphor). | **INTENDED** | Per-surface tables copied as React draws them. |
| G-ICON-10 | The `color` field of the File Kinds table is unused. Dead data. | **DEAD-CODE** | Dead code or dead data. |
| G-ICON-11 | Tile click does nothing (console log only). Dead control; list, do not invent navigation. | **DEAD-CODE** | Tile click is a console.log; do not invent navigation (same as KINDS-1). |
| G-ICON-12 | Two live device rules disagree (a Linux desktop with `form_factor: Desktop` named "server" draws Server in one and PC in the other; iOS without a model draws Tablet in one). | **INTENDED** | Per-surface tables copied as React draws them. |
| G-ICON-13 | `PC.webp`, `Mobile-Android.webp`, `MiniSilverBox.webp` are 192x192, half the resolution of the rest; at 32 to 40 px on a 2x screen they are sharp enough, but they have no `_Light` variant, and neither does the 384x384 `SilverBox.webp` (`assets/icons/`, `packages/ts-client/src/deviceIcons.ts:5-9@d8b5e477`). | **INTENDED** | Copied as is (art set, sizes, duplicates, order). |
| G-ICON-14 | "Connected Devices" stat always shows a phone. Cosmetic; replicate. | **INTENDED** | Copied as is (art set, sizes, duplicates, order). |
| G-ICON-15 | Dead `getDeviceIcon` in `packages/interface/src/routes/explorer/utils.ts@723724b`. Do not port. | **DEAD-CODE** | Dead code or dead data. |
| G-ICON-16 | Two `getVolumeIcon` functions disagree (internal disk is Drive in one, HDD in the other; overview matches providers by display name). Known gap; replicate per surface. | **INTENDED** | Per-surface tables copied as React draws them. |
| G-ICON-17 | ts-client `getVolumeIcon` tests `"Removable"`, which is not a `VolumeType` value. Dead branch. | **DEAD-CODE** | Dead code or dead data. |
| G-ICON-18 | Provider art exists for Mega, OpenStack and DAV (`Drive-Mega`, `Drive-OpenStack`, `Drive-DAV`) but no scheme maps to them; Azure Blob reuses the Box logo; R2, MinIO, Wasabi and DO Spaces reuse the S3 logo. | **INTENDED** | Copied as is (art set, sizes, duplicates, order). |
| G-ICON-19 | `Drive-Box.webp` (capital B) has no light pair; the pale file is `Drive-box_Light.webp` (lower-case b). | **DEFECT** | Light pair lookup for Drive-Box must resolve (asset naming bug). |
| G-ICON-20 | Cloud sources never switch to pale art in dark themes, unlike every other sidebar source. Light-theme inconsistency. | **DEFECT** | Switch art with theme (decisions 19:57: light and dark sets used correctly). |
| G-ICON-21 | The Sources page draws filesystem sources with a Phosphor glyph while the sidebar draws the same sources with WebP art. Inconsistent styling; replicate as is. | **INTENDED** | Copied as is (art set, sizes, duplicates, order). |
| G-ICON-22 | `SourceTypeIcon` injects adapter SVG strings as raw HTML. GPUI must render the SVG safely (no script); behavior otherwise the same. | **INTENDED** | Behaviour copied; SVG rendered safely. |
| G-ICON-23 | Pinned path items draw 16 px WebP art while Places draw 18 px. Inconsistent size; replicate. | **INTENDED** | Copied as is (art set, sizes, duplicates, order). |
| G-ICON-24 | System folders never switch art with the theme, while sources do. Light-theme inconsistency. | **DEFECT** | Switch art with theme (decisions 19:57: light and dark sets used correctly). |
| G-ICON-25 | System folders other than Home (Desktop, Documents, Downloads, Pictures, Music, Movies) all share Folder.webp; the asset set has no per-folder art. Known gap. | **INTENDED** | Copied as is (art set, sizes, duplicates, order). |
| G-ICON-26 | Library Size and Sources both use Database.webp. Duplicate; replicate. | **INTENDED** | Copied as is (art set, sizes, duplicates, order). |
| G-ICON-27 | Total Storage uses Devices.webp and Connected Devices uses Mobile.webp, which reads backwards. Replicate as is, list it. | **INTENDED** | Copied as is (art set, sizes, duplicates, order). |
| G-ICON-28 | `ContentBreakdown` uses mock data and the outline `Code-20.webp` among 3D art; it is commented out. Do not port. | **DEAD-CODE** | Dead code or dead data. |
| G-ICON-29 | Overview art never switches for the light theme. | **DEFECT** | Switch art with theme (decisions 19:57: light and dark sets used correctly). |
| G-ICON-30 | Context menus lose all glyphs in Tauri (native menus). The GPUI app is native too; whether menus show glyphs is a product decision for the maintainers. List it. | **INTENDED** | Drawn menu shows glyphs (R-MENU-2); NSMenu shows none. |
| G-ICON-31 | The same idea uses different glyphs in different places (for example HardDrive vs HardDrives vs Database for storage; Folder vs FolderOpen vs Folders; Gear vs GearSix). | **INTENDED** | Per-surface tables copied as React draws them. |
| G-ICON-32 | Inspector Section for video and audio metadata uses the Image glyph. Looks like a copy-paste slip; replicate as is, list it. | **DEFECT** | Video and audio sections use video and audio glyphs, not Image (copy-paste slip, FileInspector.tsx:725,769). |
| G-ICON-33 | Weight is set by consumers, not by a theme or context, so sizes drift (10, 12, 13, 14, 16, 18, 20, 22, 24, 28, 32, 48 px all occur). | **INTENDED** | Copied as is (art set, sizes, duplicates, order). |
| G-ICON-34 | `apps/tauri/src/components/DragDemo.tsx@723724b` is a dev route (`/drag-demo`) using Copy, Eye, Share, Trash. Do not port. | **DEAD-CODE** | Dead code or dead data. |
| G-ICON-35 | The two inline SVGs and the text check mark are not from Phosphor or `packages/assets`; the hard-coded `⌘` keybind labels in several menus show on Windows and Linux too. | **DEFECT** | Hand-checked 12-22: two parts. (a) Keybind labels: ⌘ on macOS, Ctrl elsewhere (ViewModeMenu.tsx, useFileContextMenu.ts, useVolumeContextMenu.ts, TabBar.tsx). Native is macOS-only for now, so ⌘ is correct there. (b) The two inline SVGs and the text check mark: draw them with Phosphor or `packages/assets` art. Their file location is not cited and was not found in ViewModeMenu.tsx. |

<a id="inspector"></a>
### inspector ([inspector.md](ui-reference/inspector.md))

| Gap | What | Verdict | Intent / decision |
|---|---|---|---|
| G-INSP-1 | Favorite button only flips local state, has a TODO and never persists. | **DEFECT** | Hide the Favorite button until a daemon op persists it; it returns with the favorite-persist daemon op (separate card). Director 12-22, provisional (Jamie's answer overrides). |
| G-INSP-2 | The "AI Processing" section header shows with an empty body when no extracted text exists. | **DEFECT** | Hide the empty AI Processing section. |
| G-INSP-3 | Video, Audio and Image Info sections all use the `Image` icon. | **DEFECT** | Video and audio sections use their own glyphs (see ICON-32). |
| G-INSP-4 | Chat tab is a hard-coded mock in dev builds; its Phosphor icons are given `size={4}` and `size={3}`, so they render at 4 px and 3 px. | **DEAD-CODE** | Mock chat, unused primitive, prototype inspector, stale README. |
| G-INSP-5 | `hasLocation` uses truthiness, so a coordinate of exactly 0 hides the map and pin. The Image Info "Location" row uses `!= null`, so the two disagree. | **DEFECT** | Use != null for coordinates so 0 is valid (the Location row already does). |
| G-INSP-6 | Expanded map: the map instance is created only on mount with lat/lon deps and is not moved to the new container, and `window.maplibregl` is never set, so the expanded view's NavigationControl call would throw. | **DEFECT** | The expanded map must work (intended expand control); native MapKit host, PLT-9. |
| G-INSP-7 | Map tile API key is embedded in client code and Google Maps opens in a browser tab. | **DEAD-CODE** | Maplibre key and Google link do not apply to the MapKit host. |
| G-INSP-8 | Creating a tag from the picker applies it twice (once inside the picker, once in the inspector's `onSelect`). | **DEFECT** | Creating a tag applies it once. |
| G-INSP-9 | Tag apply targets content but remove targets the file, so removing a tag added to content from one copy may leave it on other copies. Intended per the comment. | **INTENDED** | Intended per code comment. |
| G-INSP-10 | Multi-select dates use the system locale while single-file dates use en-US. | **DEFECT** | Hand-checked 12-22: multi-select dates use the same formatter and locale as single-file dates (`en-US`, FileInspector.tsx:260-266,545); MultiFileInspector.tsx:196-218 calls `toLocaleDateString()` with the system locale. |
| G-INSP-11 | "Show in Finder" label on all platforms. | **DEFECT** | Platform name for the reveal action. |
| G-INSP-12 | Primitives `Thumbnail` is unused. | **DEAD-CODE** | Mock chat, unused primitive, prototype inspector, stale README. |
| G-INSP-13 | KnowledgeInspector is a prototype: a canned reply "This is a prototype. AI responses will be implemented soon!" 500 ms after send; chips do nothing. | **DEAD-CODE** | Mock chat, unused primitive, prototype inspector, stale README. |
| G-INSP-14 | The variants README describes a `variant` prop and future Device/Volume variants that do not exist. | **DEAD-CODE** | Mock chat, unused primitive, prototype inspector, stale README. |
| G-INSP-15 | Export timeline is disabled on web because there is no folder picker. | **INTENDED** | Copied; export enabled because native has a folder picker. |
| G-INSP-16 | Only jobs started from this app instance show progress here. | **INTENDED** | Copied; export enabled because native has a folder picker. |

<a id="file-items"></a>
### file-items ([file-items.md](ui-reference/file-items.md))

| Gap | What | Verdict | Intent / decision |
|---|---|---|---|
| G-ITEM-1 | Icons always use the dark variant, also in light theme. Light-theme bug; GPUI should pick by theme and note the change in PARITY.md, or replicate and flag. | **DEFECT** | Pick icon art by theme (decisions 19:57). |
| G-ITEM-2 | Web build never shows a thumbnail for files outside the hot tier, because the web platform has no `convertFileSrc` (steps 4 to 6 never run). | **DEAD-CODE** | Web-only limitation. |
| G-ITEM-3 | One tile size for all zoom levels. At grid size 400 the thumbnail box is 240px, which is close to the 256px tile, so it stays sharp; there is no high-DPI variant. | **INTENDED** | Copied. |
| G-ITEM-4 | `bg-app-darkBox/95` on the scrubber has no CSS; the sprite box has no fill behind it. | **DEFECT** | bg-app-darkBox/95 on the scrubber is meant to fill (token app-dark-box). |
| G-ITEM-5 | `File.Title` and `File.Metadata` are exported but unused by any view. `Title` would also double the extension. Do not port them. | **DEAD-CODE** | Unused File.Title and File.Metadata. |
| G-ITEM-6 | Display names lose the original extension case: `IMG_0001.JPG` shows as `IMG_0001.jpg`. Daemon behavior; GPUI shows what it receives. | **INTENDED** | Daemon behaviour, shown as received. |
| G-ITEM-7 | No sync or cloud status badges exist; do not invent them. | **INTENDED** | Do not invent badges. |
| G-ITEM-8 | The field has no visible border or background, so it is hard to tell rename mode apart from a label. Finder draws a bordered field. Inconsistent styling; list it. | **DEFECT** | Draw a bordered rename field (Finder), with the text-input border and fill tokens. Director 12-22, provisional (Jamie's answer overrides). |
| G-ITEM-9 | Blur cancels. Finder commits on blur. The comment claims Finder parity but the behavior is the opposite. Needs a decision. | **DEFECT** | Blur commits the rename (Finder). Same decision as FOP-6. `routes/explorer/File/Title.tsx:24-29` already commits on blur, unlike `InlineNameEdit.tsx`. Director 12-22, provisional (Jamie's answer overrides). |
| G-ITEM-10 | Users cannot change the extension. | **INTENDED** | Missing feature; not built in parity. |
| G-ITEM-11 | Red and amber tones have no CSS, so conflict, replace, and delete badges render as plain text with no fill, and the delete strikethrough has the default color. Bug; GPUI should use the status tokens (`status-error`, `status-warning`) and note it. | **DEFECT** | Plan badges use status-error and status-warning (PlanMark.tsx:36-38). |
| G-ITEM-12 | Column and media views show no plan marks. | **INTENDED** | Missing feature; not built in parity. |

<a id="keyboard"></a>
### keyboard ([keyboard.md](ui-reference/keyboard.md))

| Gap | What | Verdict | Intent / decision |
|---|---|---|---|
| G-KEY-1 | Registered but dead: `explorer.openFile`, `explorer.revealInNativeExplorer`, `explorer.navigateBack/Forward/ToParent`, `explorer.toggleMetadata`, `explorer.move*`, `explorer.extendSelection*`, `explorer.selectAll` (raw instead), `explorer.clearSelection` (raw instead), `global.openCommandPalette`, `global.openSettings`, all `mediaViewer.*` and `quickPreview.*` ids. | **DEFECT** | Every registered shortcut works (decisions 19:57). Table below. |
| G-KEY-2 | `global.nextTab`/`previousTab` compare `event.key` against `]`/`[` with Shift required; with Shift held most layouts report `}`/`{`, so they probably never fire **(static)**. | **DEFECT** | Next/previous tab must fire on every layout; match on the physical bracket key. |
| G-KEY-3 | No modal suppression: while a dialog is open, the explorer's typeahead, arrows, Escape, Enter (rename) and the tab keybinds keep running behind it. | **DEFECT** | Modal suppression, as FOP-4. |
| G-KEY-4 | In Chrome and most browsers, ⌘T/Ctrl+T, ⌘W/Ctrl+W and ⌘N/Ctrl+N are reserved by the browser and never reach the page, so the tab shortcuts only work in the desktop app. | **DEAD-CODE** | Browser limitation. |
| G-KEY-5 | Menu hints for Open (`⌘O`) and Show in Finder (`⌘⇧R`) and Eject (`⌘E`) are hard-coded macOS strings that show on Windows/Linux too. Gap. | **DEFECT** | Platform-correct keybind labels; the hinted shortcuts now work. |
| G-KEY-6 | File > Duplicate, Rename, Move to Trash do nothing when clicked. Gap, do not replicate. | **DEFECT** | File menu Duplicate, Rename, Move to Trash must act (decisions: every registered shortcut works; the entries exist to be used). |
| G-KEY-7 | The macOS app menu items and "Cmd+…" accelerators are built on Windows and Linux too. Gap. | **DEAD-CODE** | Non-mac accelerators. |
| G-KEY-8 | No context menu at all in text fields in the desktop app (copy/paste by right-click is impossible). Gap. | **INTENDED** | Native text-field behaviour; verify on a Mac during the card. |
| G-KEY-9 | Possible key swallowing by enabled menu items (behavior 4). Verify on a Mac. | **INTENDED** | Native text-field behaviour; verify on a Mac during the card. |

<a id="file-kinds"></a>
### file-kinds ([file-kinds.md](ui-reference/file-kinds.md))

| Gap | What | Verdict | Intent / decision |
|---|---|---|---|
| G-KINDS-1 | Tile click is a `console.log` (code TODO). | **DEAD-CODE** | Console-log tile click, local type, unused color. |
| G-KINDS-2 | The page redefines `ContentKindStatsOutput` locally instead of importing the generated type. | **DEAD-CODE** | Console-log tile click, local type, unused color. |
| G-KINDS-3 | The `color` per kind is defined but never used. | **DEAD-CODE** | Console-log tile click, local type, unused color. |
| G-KINDS-4 | Icons always use the dark variant, even in light themes. | **DEFECT** | Use light art by theme. |
| G-KINDS-5 | There is no sidebar entry by default. It is reachable only as a configurable sidebar item or by URL. | **INTENDED** | Copied. |
| G-KINDS-6 | No error state. | **DEFECT** | Add an error state. |

<a id="explorer-knowledge"></a>
### explorer-knowledge ([explorer-knowledge.md](ui-reference/explorer-knowledge.md))

| Gap | What | Verdict | Intent / decision |
|---|---|---|---|
| G-KNOW-1 | Prototype with fake data (Conversations, Intelligence). Not a product surface. Do not replicate unless a maintainer asks. | **DEAD-CODE** | Prototype with fake data. |

<a id="explorer-list"></a>
### explorer-list ([explorer-list.md](ui-reference/explorer-list.md))

| Gap | What | Verdict | Intent / decision |
|---|---|---|---|
| G-LIST-1 | Zebra stripes never render (`bg-app-darkBox/50` has no CSS). The intent is a 50% `app-dark-box` stripe on even rows. Needs a decision on whether GPUI shows stripes. | **DEFECT** | Zebra stripes are intended: source comment "Alternating background" on bg-app-darkBox/50 (TableRow.tsx:133). |
| G-LIST-2 | The table does not fill the window width; the name column does not grow. Finder's name column fills. Likely unintended; flag for a decision. | **DEFECT** | The name column grows to fill the window width; the other columns keep their widths. Director 12-22, provisional (Jamie's answer overrides). |
| G-LIST-3 | No hover highlight, no focus ring, no window-inactive selection color. | **INTENDED** | Missing feature; not built in parity. |
| G-LIST-4 | Rows are not draggable and folder rows are not drop targets (grid cards are). Inconsistent; list it. | **INTENDED** | Missing feature; not built in parity. |
| G-LIST-5 | Column widths reset when the list remounts. | **INTENDED** | Missing feature; not built in parity. |
| G-LIST-6 | Header cells for the video columns look clickable (pointer and hover) but do nothing. | **DEFECT** | Non-sortable headers must not look clickable. |
| G-LIST-7 | `TABLE_PADDING_Y` top padding is cancelled by the translate math, so there is no gap under the header. | **DEAD-CODE** | Top padding has no effect; not built. |

<a id="explorer-media"></a>
### explorer-media ([explorer-media.md](ui-reference/explorer-media.md))

| Gap | What | Verdict | Intent / decision |
|---|---|---|---|
| G-MEDIA-1 | Double-click does nothing on a tile (no open, no Quick Preview); items cannot be dragged; there is no marquee select; no rename. Anti-Finder for a photo roll. List; decide before replicating. | **DEFECT** | Double-click opens, like grid and list; drag, marquee, rename stay unbuilt. |
| G-MEDIA-2 | The date header always uses `modified_at` even when sorting by date taken or created. | **DEFECT** | Date header follows the sort field; the code comment calls modified_at temporary (utils.ts:36-39). |
| G-MEDIA-3 | The duration badge shows `0` text for a zero duration because of `{duration && ...}`, and shows `75:12` instead of `1:15:12` for long videos. Bugs. | **DEFECT** | Hide zero duration; format long durations as h:mm:ss. |
| G-MEDIA-4 | The media extension filter for search, collection, and source modes is a hard-coded list that ignores content kind. | **DEFECT** | Filter by content kind, not a hard-coded list. |
| G-MEDIA-5 | The tile is `cursor-pointer`, unlike every other view. | **INTENDED** | Copied. |
| G-MEDIA-6 | The view is `absolute inset-0` against the explorer frame, so in browse mode it can cover the plan preview and permission banners. Verify with a screenshot. | **DEFECT** | The media view must not cover the plan preview and permission banners. |
| G-MEDIA-7 | The sticky date header takes 75px of layout height above the first row. | **INTENDED** | Copied. |

<a id="context-menus"></a>
### context-menus ([context-menus.md](ui-reference/context-menus.md))

| Gap | What | Verdict | Intent / decision |
|---|---|---|---|
| G-MENU-1 | "Quick Look" is a dead item (logs only) while Space opens Quick Preview. Gap; GPUI should either wire it to Quick Preview or drop it, by product decision. | **DEFECT** | Wire Quick Look to Quick Preview; same action as Space (G-MENU-1: do not ship a dead item). |
| G-MENU-2 | "Show in Finder" label on Windows/Linux, and hard-coded mac hints `⌘O`, `⌘⇧R`, `⌘E`. Gap. | **DEFECT** | Platform-correct labels and hints; Open and Reveal shortcuts now work (KEY-1). |
| G-MENU-3 | The ⌘O and ⌘⇧R hints name shortcuts that do nothing (Section 1). Gap. | **DEFECT** | Platform-correct labels and hints; Open and Reveal shortcuts now work (KEY-1). |
| G-MENU-4 | Empty-space menu unreachable in grid view (static); empty folders in grid cannot get New Folder by right-click. Gap. | **DEFECT** | The empty-space menu must be reachable in grid view; New Folder in an empty folder is intended. |
| G-MENU-5 | Empty-space New Folder reports errors with `window.alert`; the file menu uses a toast. Gap. | **DEFECT** | Report errors with a toast, like the file menu. |
| G-MENU-6 | New Folder names differ: "Untitled Folder" (plain) vs "New Folder" (with items). Finder uses "untitled folder" and "New Folder With Items". | **INTENDED** | Copied (names, no select-and-rename, no extra menus). |
| G-MENU-7 | New Folder does not select the new folder or start renaming it. Finder does both. Gap. | **INTENDED** | Copied (names, no select-and-rename, no extra menus). |
| G-MENU-8 | No context menu for tabs, sidebar places, tags, sources or the path bar. Gap. | **INTENDED** | Copied (names, no select-and-rename, no extra menus). |
| G-MENU-9 | Grid `FileCard` is memoized with a comparator that ignores the `selectedFiles` prop, so the menu and drag data of a card that was already selected can hold an older selection. | **DEFECT** | Menu and drag must read the current selection. |
| G-MENU-10 | Tauri native menus receive display strings such as `⌘C` as accelerators; whether Tauri parses these is unverified, and on failure the web menu appears instead. | **DEAD-CODE** | Tauri native-menu detail and dead listener. NSMenu is a native bridge (decisions Q1). |
| G-MENU-11 | `apps/tauri/src/routes/ContextMenuWindow.tsx@723724b` listens for `context-menu-data-<id>` events that nothing emits. Dead code. | **DEAD-CODE** | Tauri native-menu detail and dead listener. NSMenu is a native bridge (decisions Q1). |

<a id="navigation"></a>
### navigation ([navigation.md](ui-reference/navigation.md))

| Gap | What | Verdict | Intent / decision |
|---|---|---|---|
| G-NAV-1 | Column view and media view: double-click on a file does nothing. Gap (Finder opens). | **DEFECT** | Double-click on a file opens it in column and media views (as grid and list). |
| G-NAV-2 | ⌘O / ⌘↓ do not open. Gap. | **DEFECT** | Open shortcut works (KEY-1). |
| G-NAV-3 | Column view double-click on a folder replaces the column stack with that folder as root, unlike Finder, where single selection already shows the next column and double-click opens the folder in place. | **INTENDED** | Copied. |
| G-NAV-4 | History is shared by all tabs, so Back in one tab can return to a folder visited in another tab, and every tab switch adds an entry. Gap; GPUI should keep history per tab (Finder does). | **DEFECT** | History is per tab. |
| G-NAV-5 | Back/forward have no shortcut, and no mouse-button or swipe support. Gap. | **DEFECT** | Back/forward shortcuts work (KEY-1); mouse buttons and swipe also. |
| G-NAV-6 | URI edit mode can never succeed: it parses the edit text as JSON, but the text it starts with is a `local://` URI, so Enter silently does nothing. Gap, do not replicate. | **DEFECT** | URI edit must navigate on Enter. |
| G-NAV-7 | Typed paths are not validated before navigation. Gap. | **INTENDED** | Copied as React ships. |
| G-NAV-8 | Path bar widths come from character counts, not measured text. | **INTENDED** | Copied as React ships. |
| G-NAV-9 | No drop targets on breadcrumbs. Gap. | **INTENDED** | Copied as React ships. |

<a id="protection"></a>
### protection ([protection.md](ui-reference/protection.md))

| Gap | What | Verdict | Intent / decision |
|---|---|---|---|
| G-PROT-1 | No error state on the dashboard; a failure shows "Loading protection data..." forever. | **DEFECT** | Add an error state; the core refusal of redundancy.summary must show as an error. |
| G-PROT-2 | At 723724b the daemon refuses `query:redundancy.summary` for every library ("Internal error: redundancy is not computed over source stores"), so the dashboard never leaves "Loading protection data...". | **DEFECT** | Add an error state; the core refusal of redundancy.summary must show as an error. |
| G-PROT-3 | Compare uses native `<select>` elements, not the primitives Select. | **INTENDED** | Copied. |
| G-PROT-4 | The filtered search is capped at 1000 rows, with no paging. | **INTENDED** | Copied. |
| G-PROT-5 | Duplicates are capped at 200 groups, with no paging. | **INTENDED** | Copied. |
| G-PROT-6 | Tooltip strings contain an em dash and file counts are not localized. | **INTENDED** | Copied. |
| G-PROT-7 | "unindexed" is drawn but has no legend entry. | **INTENDED** | Copied. |
| G-PROT-8 | `files.duplicates` is a core query and ignores the current library. | **INTENDED** | Copied. |

<a id="quick-preview"></a>
### quick-preview ([quick-preview.md](ui-reference/quick-preview.md))

| Gap | What | Verdict | Intent / decision |
|---|---|---|---|
| G-QP-1 | Space never toggles play in video or audio, because the preview shell captures Space and closes. The players' Space handlers and the README-style hints are dead. | **INTENDED** | Space closes the preview (Finder), as React does. Media plays and pauses through its own on-screen controls; the players' Space handlers and Space hints are not built. Director 12-22, provisional (Jamie's answer overrides). |
| G-QP-2 | Left/Right in a video or audio preview both seek the media and move the explorer selection (grid and media views handle arrows at window level too), so the preview jumps to the next file while seeking. | **DEFECT** | Left/Right change the item (Finder) and never seek; seeking moves to the player controls. Director 12-22, provisional (Jamie's answer overrides). |
| G-QP-3 | Code highlighting effectively never applies: the text renderer derives the extension from `file.name.split('.').pop()`, but `name` has no extension, so it passes the stem (for example `main` for `main.rs`) as the language. | **DEFECT** | Highlight by real extension. |
| G-QP-4 | TextViewer replaces the line list with each streamed chunk instead of appending, so a file larger than one stream chunk shows only its last chunk. | **DEFECT** | Append streamed chunks. |
| G-QP-5 | Prism theme follows the OS color scheme, not the app theme. | **DEFECT** | Prism follows the app theme. |
| G-QP-6 | The top bar title shows the name without extension. | **DEFECT** | Title shows the extension. |
| G-QP-7 | `useZoomPan` steps by 0.1 in floating point: 1 + 0.1 - 0.1 = 1.0000000000000002, so after one zoom in and one zoom out the image stays "zoomed" (reset button and "100%" chip show, pan stays). | **INTENDED** | Hand-checked 12-22: the button steps do not drift. `zoomOut` clamps with `Math.max(minZoom, z - 0.1)` and returns exactly 1 after any run of in-then-out steps (checked 1 to 40 steps; useZoomPan.ts:27-40). Only wheel zoom (`-deltaY/500`, :60-66) lands on arbitrary values, which is input, not drift. Copy the zoom as is. |
| G-QP-8 | Zoom level is not reset when moving to the next image; only the shell's padding flag resets. | **DEFECT** | Reset zoom on next file. |
| G-QP-9 | Browser fullscreen (F) only fullscreens the video element's container; the controls live outside it and disappear. | **DEFECT** | Fullscreen must keep the controls. |
| G-QP-10 | Audio gradient never pauses (the `.paused` class is defined but never applied). | **DEFECT** | The audio gradient animation pauses while audio is paused (`.paused` is defined at styles.css but never applied). |
| G-QP-11 | Audio volume does not persist, unlike video. | **DEFECT** | Audio volume persists, like video. |
| G-QP-12 | Subtitle font size comment says 0.8 to 2.0, slider goes to 2.5. | **INTENDED** | Slider range copied as shipped (comment is stale). |
| G-QP-13 | Documents (PDF, office) show only an icon card. | **INTENDED** | Copied. |
| G-QP-14 | Directory preview items cannot be opened; the empty text says "No subdirectories" even though it lists files too. | **DEFECT** | "No subdirectories" must not appear for a list of files. |
| G-QP-15 | Plain mesh previews have no on-screen controls or hints. | **INTENDED** | Copied. |
| G-QP-16 | `SplatShimmerEffect.tsx` is unused ("Disabled for now"). | **DEAD-CODE** | Unused or dead code, JS bundles. |
| G-QP-17 | QuickPreviewModal and QuickPreviewOverlay are dead code; the window preview is never opened from the UI. | **DEAD-CODE** | Unused or dead code, JS bundles. |
| G-QP-18 | Extension viewer bundles are JS modules. | **DEAD-CODE** | Unused or dead code, JS bundles. |

<a id="routes"></a>
### routes ([routes.md](ui-reference/routes.md))

| Gap | What | Verdict | Intent / decision |
|---|---|---|---|
| G-RTE-1 | The tab title shows a truncated UUID, not the tag name. | **DEFECT** | Tab title shows the tag name. |
| G-RTE-2 | `limit: null` loads the whole collection in one call. | **INTENDED** | Copied. |
| G-RTE-3 | With a pill on, the client pages through every video before showing anything. | **INTENDED** | Copied. |
| G-RTE-4 | Without a pill, the list stops at 1000 videos. | **INTENDED** | Copied. |
| G-RTE-5 | After an error, the host `div` is not rendered. The effect then exits early (`!el`) before `setError(null)`, so moving to another view in the same mounted route keeps the old error. | **DEAD-CODE** | Extension UIs out of scope (decisions 13:25). |
| G-RTE-6 | While `extensions.list` loads, or with no server URL, the page is an empty host with no loading text. | **DEAD-CODE** | Extension UIs out of scope (decisions 13:25). |

<a id="sidebar"></a>
### sidebar ([sidebar.md](ui-reference/sidebar.md))

| Gap | What | Verdict | Intent / decision |
|---|---|---|---|
| G-SB-1 | No resize handle for the sidebar; width fixed at 220. Replicate. | **INTENDED** | Copied. |
| G-SB-2 | Sidebar drag targets were removed; you cannot drop a folder on the sidebar to pin it, nor reorder rows. DndProvider code for it is orphaned. Do not invent drag behavior; list as gap. | **DEAD-CODE** | Orphaned drag code and dead prop. |
| G-SB-3 | "Show in Finder" label and "⌘⇧R" keybind text are hard-coded for all platforms. Gap. | **DEFECT** | Platform-correct label and hint. |
| G-SB-4 | Volume layout items always render disabled (no volume data passed). Gap. | **DEFECT** | Volume items must be fed volume data. |
| G-SB-5 | Layout icon is chosen at creation but never shown anywhere; the icon picker shows names as text chips instead of icons; the selected swatch border is white, which disappears on the light theme. | **DEFECT** | Show the chosen layout icon; picker shows icons; selected swatch must be visible in light. |
| G-SB-6 | Built-in nav rows cannot be hidden or reordered by the user. | **INTENDED** | Copied. |
| G-SB-7 | useSyncCount runs one query with no subscription, so the sync spinner and peer count update only when the query refetches. Gap (section 13). | **INTENDED** | Copied. |
| G-SB-8 | The Spaces header always renders, even for a library with no spaces. User-visible; replicate. | **INTENDED** | Copied. |
| G-SB-9 | Space, Places and Tags rows have no drop targets for files. Gap. | **INTENDED** | Copied. |
| G-SB-10 | "Per-space patterns come later." is shown to users in the protected card. Replicate the copy as-is. | **INTENDED** | Copied. |
| G-SB-11 | The settings dialog uses a fixed 480px width override. | **INTENDED** | Copied. |
| G-SB-12 | SourcePathBar uses `text-sidebar-inkDull`, which is not a token (see section 17); the "Sources" link has no defined color. | **DEFECT** | Intended token sidebar-ink-dull. |
| G-SB-13 | New tags get a random color. Replicate. | **INTENDED** | Copied. |
| G-SB-14 | contextTags prop is accepted and ignored. Dead prop. | **DEAD-CODE** | Orphaned drag code and dead prop. |

<a id="selection"></a>
### selection ([selection.md](ui-reference/selection.md))

| Gap | What | Verdict | Intent / decision |
|---|---|---|---|
| G-SEL-1 | Grid, list, media and column arrow handlers ignore focused text fields, inline rename and open dialogs; they also call `preventDefault`. | **DEFECT** | Gap entry says do not replicate; one handler, arrows respect focused fields, first arrow selects first item. |
| G-SEL-2 | List view has two Up/Down handlers on the same key; Shift+Up/Down likely collapses to one row, and with "folders first" the explorer handler reads a differently ordered list **(static)**. | **DEFECT** | Gap entry says do not replicate; one handler, arrows respect focused fields, first arrow selects first item. |
| G-SEL-3 | Typeahead and ⌘A read a listing fetched without `folders_first` and only for a current path, so they select by a different order than the screen and do nothing in search/tag/recents views (`packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:58-73@d8b5e477`). | **DEFECT** | Typeahead and ⌘A act on the on-screen listing in on-screen order, honoring the user's folders-first setting (viewSettings.foldersFirst); never hard-code true in every view, including search, tag and recents; ⌘A binds through the registry (per keybind row `explorer.selectAll`). |
| G-SEL-4 | First arrow press with nothing focused skips the first item in grid (Right/Down) and list (Down). Do not replicate; Finder selects the first item. | **DEFECT** | Gap entry says do not replicate; one handler, arrows respect focused fields, first arrow selects first item. |
| G-SEL-5 | No visible keyboard focus in grid, list or column view. Gap for later. | **INTENDED** | Missing feature or library defaults; copied. |
| G-SEL-6 | Blank-space click does not clear the selection in grid (target check) or list (no handler) (static). | **DEFECT** | Blank-space click clears the selection (intended rule). |
| G-SEL-7 | Range-with-multi-selection is a union and the anchor moves on each shift-click, so a range cannot be shrunk with Shift. Product decision whether to keep; default is to follow Section 16. | **INTENDED** | Follow the selection spec section 16. |
| G-SEL-8 | The box uses library default colors, not tokens, and is the same in light and dark. Gap; GPUI copies the values, and moving to the accent token is a later fix. | **INTENDED** | Missing feature or library defaults; copied. |
| G-SEL-9 | In the grid capture (`marquee` screenshot) the drawn box sits about 48px below the pointer's path, the height of the top bar, while the selection follows the pointer's path, the height of the top bar, while the selection follows the pointer path, so selected cards and the drawn box disagree. | **DEFECT** | Draw the marquee under the pointer. |
| G-SEL-10 | Additive marquee never deselects items the box leaves (static). Finder toggles. Gap. | **INTENDED** | Missing feature or library defaults; copied. |
| G-SEL-11 | On Linux, additive marquee needs Shift or Meta (Super), not Ctrl, because the check is `isWindows ? ctrl : meta`. Gap. | **DEAD-CODE** | Linux only. |
| G-SEL-12 | No marquee in column, media or size views. Gap (Finder has it in column view). | **INTENDED** | Missing feature or library defaults; copied. |

<a id="settings"></a>
### settings ([settings.md](ui-reference/settings.md))

| Gap | What | Verdict | Intent / decision |
|---|---|---|---|
| G-SET-1 | Cmd+, (Ctrl+, elsewhere) is declared but unhandled, and there is no Settings menu item. A Finder-class app must open Settings with Cmd+, and from the app menu. | **DEFECT** | Cmd+, and an app-menu item open Settings (KEY-1). |
| G-SET-2 | Per-page window labels allow two or more Settings windows at once. Docs say single-instance. Treat as a bug; GPUI should keep one Settings window and switch its page. | **DEFECT** | One Settings window. |
| G-SET-3 | Web: page navigation does not update the URL. Treat as a known gap. | **DEAD-CODE** | Web or implementation detail. |
| G-SET-4 | `apply_macos_styling` styles the window whose label is last in `app.webview_windows()` (a HashMap), not necessarily the calling window. Bug; do not replicate. | **DEAD-CODE** | Web or implementation detail. |
| G-SET-5 | The Settings window ignores the saved theme on open (2. Behavior 5). This is a bug for light-theme users; GPUI should apply the saved theme in every window and follow `ConfigChanged` like the main window does. | **DEFECT** | Apply the saved theme in every window and follow ConfigChanged. |
| G-SET-6 | Disabled Switch has no visual difference (@spacedrive/primitives@0.2.3:src/Switch.tsx:13-31). Bug in the primitive; GPUI should dim disabled switches. | **DEFECT** | Dim disabled switches. |
| G-SET-7 | Nav has no keyboard navigation beyond Tab, no search, and no grouping. Known gap. | **INTENDED** | Copied; missing or no-op setting kept as React ships. |
| G-SET-8 | No dedicated focus ring on nav items. Known gap. | **INTENDED** | Copied; missing or no-op setting kept as React ships. |
| G-SET-9 | `device.update` errors are swallowed; the field silently reverts. Bug; GPUI should show the error (keep the commit-on-blur behavior). | **DEFECT** | Show the error and keep commit-on-blur. |
| G-SET-10 | Button text "Reveal in Finder" is shown on every desktop OS, including Windows and Linux. Known gap; GPUI should use the platform's name (Finder, File Explorer, file manager) only if the team agrees; otherwise replicate as-is. | **INTENDED** | macOS shows Finder. |
| G-SET-11 | Reset All Data is offered in the web client too, against the server's daemon. Keep behavior but flag it. | **DEAD-CODE** | Web or implementation detail. |
| G-SET-12 | Reset leaves the app running against a wiped data directory with only a text message. Known gap. | **INTENDED** | Copied; missing or no-op setting kept as React ships. |
| G-SET-13 | No "Open at login", default library, or default start location setting here. See section 13. | **INTENDED** | Copied; missing or no-op setting kept as React ships. |
| G-SET-14 | Language persists but changes nothing. Placeholder feature. GPUI should keep the control (it is user-visible) and mark it as not yet effective, or hide it only with a maintainer's agreement. | **INTENDED** | Control kept and marked not yet effective. |
| G-SET-15 | The Settings window does not apply the saved theme when it opens, and does not follow OS scheme changes. Bug (section 2). | **DEFECT** | Apply the saved theme in every window and follow ConfigChanged. |
| G-SET-16 | "System" tile preview uses `bg-app` of whatever theme is active, so it shows the dark color in the Settings window even when the OS is light. Cosmetic. | **DEFECT** | System tile previews the OS scheme. |
| G-SET-17 | No accent color, font size, density, sidebar icon size, or reduced-motion setting. See section 13. | **INTENDED** | Copied; missing or no-op setting kept as React ships. |
| G-SET-18 | Generate Thumbnails, Thumbnail Quality, AI Tagging, Sync Enabled and Encryption persist but change nothing in core. | **INTENDED** | Control kept and marked not yet effective. |
| G-SET-19 | "Encryption: Encrypt library data at rest" claims a capability that does not exist. Misleading copy; flag for product. | **DEFECT** | Hide the Encryption toggle. We never claim a capability that does not exist. Director 12-22, provisional (Jamie's answer overrides). |
| G-SET-20 | Library name, description and delete/export library are not on this page. See section 13. | **INTENDED** | Copied; missing or no-op setting kept as React ships. |
| G-SET-21 | Every control on this page is a no-op today. GPUI should replicate the page visually and the parity doc should list it as a known gap; do not make the toggles drive indexing without a core change. | **INTENDED** | Copied; missing or no-op setting kept as React ships. |
| G-SET-22 | "Skip Hidden Files" here is about indexing, not about showing hidden files in the explorer. There is no "Show hidden files" display setting anywhere (section 13). | **INTENDED** | Copied; missing or no-op setting kept as React ships. |
| G-SET-23 | No way to restart the daemon from the restart note. Known gap. | **INTENDED** | Copied; missing or no-op setting kept as React ships. |
| G-SET-24 | The restart note is page-local state and disappears on navigation even though the restart is still pending. Known gap. | **INTENDED** | Copied; missing or no-op setting kept as React ships. |
| G-SET-25 | With no library selected, `ai.providers.list` is disabled, so the page shows the skeleton forever instead of an empty state. Bug; GPUI should show a no-library state like Library and Indexer. | **DEFECT** | Empty state when no library is selected. |
| G-SET-26 | Model sizes use `formatBytes` imported from the Overview route's DevicePanel, a cross-route dependency. Implementation detail only. | **DEAD-CODE** | Web or implementation detail. |
| G-SET-27 | Telemetry toggle is on by default and does nothing. Product direction says the interface "remains useful without a hosted service, account, or telemetry". | **DEFECT** | Hide the Telemetry toggle. Spacedrive collects nothing; no telemetry. Director 12-22, provisional (Jamie's answer overrides). Core still defaults `telemetry_enabled: true` (`core/src/config/app_config.rs:420`); hiding the toggle needs a matching default change as a follow-up. |
| G-SET-28 | "No bindings yet." is a hardcoded line at the end of every client card regardless of state. Placeholder; replicate as-is only if a maintainer wants pixel parity, otherwise list it. | **DEAD-CODE** | Hard-coded placeholder line on every card. |
| G-SET-29 | Failure text uses `text-red-500`, which has no color under the tokens package (stock colors are cleared), so errors render in the inherited text color, not red. Bug; GPUI should use `status-error` like the other pages. | **DEFECT** | Failure text is red (status-error). |
| G-SET-30 | Per-folder Revoke has no confirmation, unlike Revoke client. Keep as-is. | **INTENDED** | Copied; missing or no-op setting kept as React ships. |
| G-SET-31 | With no library selected, the clients queries stay disabled and the page reads "No registered clients." and "No requests are waiting." Misleading; known gap. | **DEFECT** | The no-library state must not read as an empty list. |
| G-SET-32 | Daemon Log Level and Enable Job Logging do nothing. List as known gaps. | **INTENDED** | Copied; missing or no-op setting kept as React ships. |
| G-SET-33 | No restart hint on this page. Known gap. | **INTENDED** | Copied; missing or no-op setting kept as React ships. |
| G-SET-34 | Many daemon options exist in `UpdateAppConfigInput` with no UI (section 13). | **INTENDED** | Copied; missing or no-op setting kept as React ships. |
| G-SET-35 | The manifesto text contains an em dash, which the repo writing style forbids. Copy issue for product; replicate the text as-is unless told otherwise. | **INTENDED** | Copied; missing or no-op setting kept as React ships. |
| G-SET-36 | The file uses spaces for indentation, unlike the rest of the interface. No user impact. | **DEAD-CODE** | Web or implementation detail. |
| G-SET-37 | `CircleButton` default variant uses class `text-sidebar-inkDull`, which does not match the token name `sidebar-ink-dull`, so the label color falls back to the inherited color (@spacedrive/primitives@0.2.3:src/CircleButton.tsx:18-19). | **DEFECT** | Intended token sidebar-ink-dull. |

<a id="shell"></a>
### shell ([shell.md](ui-reference/shell.md))

| Gap | What | Verdict | Intent / decision |
|---|---|---|---|
| G-SHL-1 | Inspector drag strip is pointer-events-none, so it cannot drag the window. Treat as a gap; do not replicate a non-dragging strip if GPUI can make it drag, but confirm with a maintainer. | **DEFECT** | Title strip drags the window. |
| G-SHL-2 | The sidebar top 43px has no drag region in code. Whether the native title bar band still drags on macOS depends on runtime window setup I could not verify from code. | **INTENDED** | Hand-checked 12-22: the gap is a runtime question the reference could not answer from code, not a known defect. Copy React's drag regions (Inspector.tsx:92, TopBar.tsx:36,45); verify on a Mac during the card, and if the sidebar band does not drag, fix it under SHL-1. |
| G-SHL-3 | Linux gets no titlebar styling at all (native decorations over a transparent window). Gap, keep native. | **DEAD-CODE** | Linux, demo windows, web-only, unreachable route. |
| G-SHL-4 | macOS theme is locked to dark at the window level even when the app theme is light. Light theme then renders inside a dark-appearance window (native controls, menus). | **DEFECT** | Window appearance follows the theme (see VIS-8). |
| G-SHL-5 | View menu exposes demo windows (Drag Demo, Spacedrop) in shipping builds. Gap, do not replicate unless asked. | **DEAD-CODE** | Linux, demo windows, web-only, unreachable route. |
| G-SHL-6 | Web has no ErrorBoundary and no daemon overlay. Gap. | **DEAD-CODE** | Linux, demo windows, web-only, unreachable route. |
| G-SHL-7 | UpdatePrompt is only mounted on Tauri; correct, since only Tauri release builds provide checkForUpdate. | **INTENDED** | Copied as React renders it. |
| G-SHL-8 | Web renders the shell before the server answers, so a dead server shows empty sections rather than an explicit state. Gap. | **DEAD-CODE** | Linux, demo windows, web-only, unreachable route. |
| G-SHL-9 | /favorites and /search are placeholders. The layout item type "Favorites" still resolves to /favorites. | **INTENDED** | Copied as React renders it. |
| G-SHL-10 | /daemon is unreachable from the UI. | **DEAD-CODE** | Linux, demo windows, web-only, unreachable route. |
| G-SHL-11 | No not-found route. | **INTENDED** | Copied as React renders it. |
| G-SHL-12 | The Recents layout item resolves to /collection/recent, while the sidebar Recents row goes to /recents. The sidebar filters seeded items out, so users only see /recents. | **DEFECT** | Recents resolves to /recents everywhere. |
| G-SHL-13 | Panel visibility is not persisted; every launch shows both panels. Gap (Finder remembers). Replicate as-is unless a maintainer decides otherwise. | **INTENDED** | Copied as React renders it. |
| G-SHL-14 | The inspector column shows on non-explorer routes (Storage, Activity, Trash, Protection) because only "/" and Knowledge view hide it, and those routes have no toggle. | **INTENDED** | Copied as React renders it. |
| G-SHL-15 | In floating mode the 128px fade covers the full window width, including under the floating sidebar (it is positioned against the root). Minor. | **INTENDED** | Copied as React renders it. |
| G-SHL-16 | Inverted active state on the panel toggles (active means hidden). It is user-visible and consistent; replicate, and list for review. | **INTENDED** | Copied as React renders it. |
| G-SHL-17 | The overflow submenu arrow is a text "▶" character rather than an icon. Replace with the official caret icon only if the icon study ([icons.md](ui-reference/icons.md)) approves; otherwise replicate. | **INTENDED** | Copied as React renders it. |
| G-SHL-18 | Storage page SearchBar is dead: value "" and no-op handlers. Do not replicate typing into it as functional; keep it visually and mark as gap. | **INTENDED** | Copied as React renders it. |
| G-SHL-19 | Adapters "Install" button does nothing. Gap. | **DEAD-CODE** | Install button does nothing; do not ship a dead control. |
| G-SHL-20 | No sidebar toggle on non-explorer routes; once hidden on an explorer route, Home, Storage and Activity have no control to bring it back. Gap. | **DEFECT** | A panel toggle must exist wherever the panel can be hidden. |
| G-SHL-21 | PathBar width uses character-count estimates, not measured text; long names can clip. Replicate the clamp values; measuring text is an acceptable improvement only if approved. | **INTENDED** | Clamp values copied. |
| G-SHL-22 | The camelCase token classes above. List as gap; replicate the rendered result, not the intended dull color, unless a maintainer decides to fix it. | **DEFECT** | Intended tokens sidebar-ink-dull / sidebar-ink-faint. Hand-checked 12-22: umbrella row; same defect as EXP-13, SB-12, STOR-3, SET-37/VIS-15 and the dead-class table. Build it once. |

<a id="explorer-size"></a>
### explorer-size ([explorer-size.md](ui-reference/explorer-size.md))

| Gap | What | Verdict | Intent / decision |
|---|---|---|---|
| G-SIZE-1 | Folder gradient is broken: the code wraps CSS variables in `hsl(...)` but the built CSS stores them as hex (`--color-accent:#2499ff`), so the stop colors are invalid. | **DEFECT** | Hand-checked 12-22: folder gradient stops are `accent-faint`, `accent`, `accent-deep` (hsl 208 at 64/57/47%, the code's own fallbacks); render valid colors (SizeView.tsx:49-63 wraps hsl tokens in `hsl(...)`). |
| G-SIZE-2 | File colors never apply: the code reads the extension from `file.name`, which is the stem without extension, so every file uses `bg-app-box`. Bug. | **DEFECT** | File colors come from the real extension. |
| G-SIZE-3 | Bubble labels show the stem without extension. | **DEFECT** | Labels show the extension. |
| G-SIZE-4 | "Fit to View" and "Reset Zoom" do the same thing. | **INTENDED** | Copied. |
| G-SIZE-5 | `SizeCircle.tsx` (221 lines) is unused. | **DEAD-CODE** | Unused SizeCircle. |
| G-SIZE-6 | No keyboard navigation. | **INTENDED** | Missing feature; copied. |

<a id="search"></a>
### search ([search.md](ui-reference/search.md))

| Gap | What | Verdict | Intent / decision |
|---|---|---|---|
| G-SRCH-1 | Date preset detection rounds elapsed days, so "Today" becomes "Custom" after the date rolls. Minor; replicate. | **DEFECT** | Hand-checked 12-22: the pill must keep showing the preset that set the range. `activeDays` is `Math.round(elapsed / 86_400_000)` from a start of now minus N days (SearchToolbar.tsx:360-366,396-402), so "Today" turns to "Custom" about 12 hours after it is picked, not at the date roll. Store the chosen preset rather than inferring it from elapsed time. |
| G-SRCH-2 | Size presets use decimal MB while the rest of the app formats bytes in binary units (FileCopyRenderer formatBytes uses 1024). Gap, list only. | **INTENDED** | Copied. |
| G-SRCH-3 | Archived and volume filters exist in the wire type but have no UI. | **INTENDED** | Copied. |
| G-SRCH-4 | Recents lacks the top bar items (no view switcher, no sort), so the user cannot change its view from the Recents page. Likely unintended; list it. | **DEFECT** | Add the view switcher and sort to the Recents top bar, as in browse. Director 12-22, provisional (Jamie's answer overrides). |
| G-SRCH-5 | `/search` and `/favorites` are "coming soon" placeholders. | **DEAD-CODE** | Placeholders ("coming soon"). |

<a id="storage"></a>
### storage ([storage.md](ui-reference/storage.md))

| Gap | What | Verdict | Intent / decision |
|---|---|---|---|
| G-STOR-1 | The Storage search bar is inert (`value=""`, `onChange={() => {}}`). | **DEAD-CODE** | Inert search bar and inert Install button. |
| G-STOR-2 | "Install adapter from directory" does nothing (code TODO). | **DEAD-CODE** | Inert search bar and inert Install button. |
| G-STOR-3 | SourcePathBar's "Sources" link uses the dead `text-sidebar-inkDull`. The intended color is sidebar-ink-dull, but it renders at the inherited sidebar-ink. | **DEFECT** | Intended token sidebar-ink-dull. |
| G-STOR-4 | Cards never pass a volume name, so tooltips say "Its volume is locked...". | **DEFECT** | Pass the volume name to the tooltip. |
| G-STOR-5 | DriveSourceCard and ReplicaSourceCard are near duplicates with different time wording ("5m ago" vs "synced 5m ago"). | **INTENDED** | Copied. |
| G-STOR-6 | The detail search filters only loaded rows and pauses paging. | **INTENDED** | Copied. |
| G-STOR-7 | The ConfigureForm result check `result.startsWith("Sync failed")` can never be true, because errors go to `error`, not `result`. | **DEFECT** | Show sync failure results. |
| G-STOR-8 | `adaptersRaw as any[]` drops the generated type. | **DEAD-CODE** | Typing detail. |
| G-STOR-9 | A sync or create failure after `sources.create` succeeds leaves the dialog open with an error, though the source exists. | **INTENDED** | Copied. |
| G-STOR-10 | The page title is "Storage", the sidebar label is "Storage", and the add tab is titled "Adapters" while the screen says "Data Adapters". | **INTENDED** | Copied. |

<a id="tabs"></a>
### tabs ([tabs.md](ui-reference/tabs.md))

| Gap | What | Verdict | Intent / decision |
|---|---|---|---|
| G-TAB-1 | On first mount TabNavigationSync saves the current URL into the tab but its second effect navigates to the tab's previously saved path (stale value), so a URL loaded directly appears to be replaced by the last saved tab path. | **DEFECT** | Do not replace a directly loaded URL with a stale path. |
| G-TAB-2 | Two copies of deriveTitleFromPath disagree. Titles say "Overview" while the sidebar says "Home"; /trash, /videos, /redundancy, /activity, /collection/* tabs read "Spacedrive"; tag tabs show a UUID fragment. | **DEFECT** | Single title function; "Home" everywhere. |
| G-TAB-3 | "New tab (⌘T)" tooltip hard-codes the Mac glyph. | **DEFECT** | Platform-correct glyph. |
| G-TAB-4 | No middle-click close, no tab context menu, no double-click on empty bar to open a tab, no close on inactive tabs. | **INTENDED** | Missing feature; copied. |
| G-TAB-5 | In a browser, Ctrl/Cmd+T, Ctrl/Cmd+W and Ctrl/Cmd+1..9 are normally taken by the browser before the page sees them (browser behavior, not repo code), so these bindings mostly work only on desktop. | **DEAD-CODE** | Browser limitation; unused fields. |
| G-TAB-6 | isPinned and icon fields exist but are never set or shown; TabView is an unused placeholder. | **DEAD-CODE** | Browser limitation; unused fields. |
| G-TAB-7 | Cmd+, and Cmd+Shift+P are registered ids with no handler. | **DEFECT** | Cmd+, opens Settings; Cmd+Shift+P stays a documented no-op (decisions). |

<a id="tag-mode"></a>
### tag-mode ([tag-mode.md](ui-reference/tag-mode.md))

| Gap | What | Verdict | Intent / decision |
|---|---|---|---|
| G-TAGM-1 | T and the digits also feed typeahead, so pressing T (or a digit) can jump the selection to a file starting with that character before tagging (static). Do not replicate. | **DEFECT** | T and digits do not feed typeahead in tag mode. |
| G-TAGM-2 | The doc comment promises palette switching with Cmd+Shift+1..9; nothing implements it. Gap. | **DEAD-CODE** | No keybind registered; comment only. |
| G-TAGM-3 | The exit animation never plays (the component returns `null` before `AnimatePresence` when inactive). Cosmetic gap. | **DEFECT** | Exit animation plays. |
| G-TAGM-4 | The palette is simply the first 10 tags of `tags.search`; no user palette. Gap. | **INTENDED** | Copied. |

<a id="trash"></a>
### trash ([trash.md](ui-reference/trash.md))

| Gap | What | Verdict | Intent / decision |
|---|---|---|---|
| G-TRASH-1 | Capped at 500 items, with no paging. | **INTENDED** | Copied. |
| G-TRASH-2 | No error state for `files.trash_list`. A failure looks like an empty, finished load ("" count line plus the empty box). | **DEFECT** | Add an error state. |
| G-TRASH-3 | Paths split on "/", so Windows paths show whole. | **INTENDED** | Copied. |
| G-TRASH-4 | "Remove for good" has no undo and no second confirm. | **INTENDED** | Copied. |

<a id="visual-system"></a>
### visual-system ([visual-system.md](ui-reference/visual-system.md))

| Gap | What | Verdict | Intent / decision |
|---|---|---|---|
| G-VIS-1 | Palette reset makes 308 color class uses (79 classes) dead (status colors, error text, zebra stripes, gradients, camelCase tokens). | **DEFECT** | Render the intended tokens: see the dead-class table. |
| G-VIS-2 | Light theme: highlighted web context-menu row is `menu-ink` on `menu-hover`, contrast 1.05:1, so the hovered item's text disappears. | **DEFECT** | Light theme contrast for menus and danger buttons must hold. |
| G-VIS-3 | Light theme: `menu-faint` keybind hints and submenu carets are 1.57:1 on the menu fill. | **DEFECT** | Light theme contrast for menus and danger buttons must hold. |
| G-VIS-4 | Light theme: Delete and other danger dialog buttons render white text on a transparent fill, invisible on `app-box`. | **DEFECT** | Light theme contrast for menus and danger buttons must hold. |
| G-VIS-5 | Light theme: explorer thumbnails always use dark-variant icons (`getIcon(kind, true, ...)` with the comment `// Dark theme`), so `_Light` variants are never shown in grid, list or column views. | **DEFECT** | Light variants of icons by theme. |
| G-VIS-6 | Settings window never mounts `useTheme`, so it opens dark for a light-theme user, and only changes when a tile is clicked inside it. | **DEFECT** | Apply the saved theme before first paint, in every window. |
| G-VIS-7 | Every window paints dark until `config.app.get` returns (no cached theme). | **DEFECT** | Apply the saved theme before first paint, in every window. |
| G-VIS-8 | macOS desktop locks the app appearance to dark at startup, so the webview most likely always reports `prefers-color-scheme: dark` and `system` resolves to dark there. | **DEFECT** | System follows the OS appearance. Hand-checked 12-22: the dark lock is in code (`lock_app_theme(1)`, apps/tauri main.rs); that the webview then reports dark is unverified until checked on a Mac. |
| G-VIS-9 | Windows title bar and border are forced to `#1E1E1E` in every theme. | **DEAD-CODE** | Windows chrome, replaced vibrancy (glass), unused tokens, console logging. |
| G-VIS-10 | Quick Preview code highlighting follows the OS appearance, not the app theme. | **DEFECT** | Prism and Quick Preview loading follow the app theme. |
| G-VIS-11 | Quick Preview "Loading..." uses `text-ink` on a black backdrop, so it is dark gray on black in light. | **DEFECT** | Prism and Quick Preview loading follow the app theme. |
| G-VIS-12 | Transparent-image checkerboard is hardcoded `#16161b`, same in every theme. | **INTENDED** | Copied as shipped. |
| G-VIS-13 | Light `ink-faint` on `app` is 2.98:1. The dark pair `#818398` on `#1c1d26` is 4.4955:1 unrounded (WCAG 2 relative luminance 0.231667 vs 0.012655), which **fails** AA's 4.5:1; compliance is judged on the unrounded ratio. | **DEFECT** | Darken light `ink-faint` from hsl(235, 5%, 60%) (#94959e, 2.98:1 on light `app` hsl(235, 5%, 100%) = #ffffff) to **hsl(235, 5%, 48%) (#747581, 4.56:1)**. 48% is the lightest whole-percent step that clears 4.5:1 (49% gives 4.38:1); it stays lighter than light `ink-dull` (40%, 6.06:1). Values from `@spacedrive/tokens@0.2.3` `themes/light.css`; WCAG 2 relative luminance. Director 12-22, provisional (Jamie's answer overrides). |
| G-VIS-14 | Inspector labels are meant to be dull and section titles faint, but render at full `sidebar-ink`. | **DEFECT** | Labels dull, section titles faint (InfoRow.tsx:18, Section.tsx:16). |
| G-VIS-15 | Circle-button icons never dim; hover text change is invisible. | **DEFECT** | Circle-button icons dim and hover changes. |
| G-VIS-16 | Toast type icons are not colored. | **DEFECT** | Hand-checked 12-22: toast icons use `status-success`, `status-error`, `status-warning` (primitives Toast uses dead `text-green-500`/`text-red-500`/`text-yellow-500`). |
| G-VIS-17 | Status dots (sync peer state, daemon state, view-mode swatches) using palette colors are invisible. | **DEFECT** | Hand-checked 12-22: status dots (daemon overlay, device connection, sync) use the `status-*` tokens or the named hue (dead-class table). The view-mode swatches are not status dots: their `color` field is never read (ViewModeMenu.tsx:23-67), so they are DEAD-CODE (G-EXP-14). |
| G-VIS-18 | Button size `lg` uses `text-md`, which does not exist. | **DEFECT** | Button `lg` is 16px (`text-base`); `md` is unchanged at 12.8px (`text-sm`, which SpaceUI overrides to 0.8rem: `@spacedrive/tokens@0.2.3:src/css/theme.css:79`). Director 12-22, provisional (Jamie's answer overrides). |
| G-VIS-19 | Select trigger chevron renders at 24px because it has no size class. | **INTENDED** | Copied as shipped. |
| G-VIS-20 | Theme picker tiles paint each theme with a hardcoded fill. Five match that theme's `app` value; Midnight's tile uses its `sidebar` value `hsl(240,30%,4%)` instead of `app` `hsl(240,25%,8%)`; System uses the current `app`. | **DEFECT** | Midnight tile uses its app value. |
| G-VIS-21 | Native window vibrancy (`sidebar` effect) is configured but fully covered by the opaque shell root. | **DEAD-CODE** | Windows chrome, replaced vibrancy (glass), unused tokens, console logging. |
| G-VIS-22 | Window effect radius 9 vs root radius 10px. | **DEAD-CODE** | Windows chrome, replaced vibrancy (glass), unused tokens, console logging. |
| G-VIS-23 | Unused: `top-bar-blur` and `frame` utilities, `--radius-window`, `app-explorer-scrollbar`, `app-divider`, `sidebar-divider`, `sidebar-button`, `sidebar-shade`, `menu-selected`, `app-overlay-shade`. | **DEAD-CODE** | Windows chrome, replaced vibrancy (glass), unused tokens, console logging. |
| G-VIS-24 | Token README says themes toggle with `.dark` and `.light`; the app uses `vanilla-theme` and no class for dark. `raw-colors.cjs` drifts from `theme.css`. | **DEAD-CODE** | Windows chrome, replaced vibrancy (glass), unused tokens, console logging. |
| G-VIS-25 | `useTheme` logs to the console on every subscription. | **DEAD-CODE** | Windows chrome, replaced vibrancy (glass), unused tokens, console logging. |
| G-VIS-26 | Licenses: neither `@spacedrive/tokens` nor `@spacedrive/primitives` has a `license` field in `package.json` and neither ships a LICENSE file; both READMEs end with "MIT © Spacedrive". | **INTENDED** | Copied as shipped. |
