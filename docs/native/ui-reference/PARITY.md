# Parity checklist

Part of the [React UI reference](README.md). Verdicts come from the [parity-intent register](../intent-register.md) (HRN-3): parity means React's intended behaviour, never its defects. One row per surface. Tick a row in the pull request that makes the surface match, following [apps/native/AGENTS.md](../../../apps/native/AGENTS.md).

A row is done when:

- every `R-` item on its page matches React, checked against the page's screenshots and the cited source,
- the pull request shows a GPUI preview next to each React screenshot of that page, dark and light, at that screenshot's viewport (1280 by 800, or 860 by 800 for the narrow top bar shots); a native context menu, which the preview renderer cannot capture, gets a desktop screenshot or a note naming the platform it was checked on,
- every known gap on the page follows its verdict in the [parity-intent register](../intent-register.md): DEFECT gaps are built as intended, INTENDED gaps are copied, DEAD-CODE gaps are not built, and ASK gaps are not built until Jamie answers (none remain: every ASK was resolved provisionally by the Director on 12-22). The pull request names the `G-` id of each gap it touched.

Write the pull request number after the tick, for example `[x] ... (#1234)`. The Knowledge view and the finder comparison have no row: the first is a development prototype, the second is a reference.

## Explorer

| Done | Surface | Replicate items | Known gaps | Intent verdicts (D / I / X / A) | Screenshots |
|---|---|---|---|---|---|
| [ ] | [Explorer frame, view state and menus](explorer.md) | 21 (`R-EXP-1` to `R-EXP-21`) | 17 | [D 11 · I 4 · X 2 · A 0](../intent-register.md#explorer) | 6 |
| [ ] | [File items: thumbnails, icons, labels, badges](file-items.md) | 19 (`R-ITEM-1` to `R-ITEM-19`) | 12 | [D 5 · I 5 · X 2 · A 0](../intent-register.md#file-items) | 10 |
| [ ] | [Grid view](explorer-grid.md) | 13 (`R-GRID-1` to `R-GRID-13`) | 7 | [D 3 · I 2 · X 2 · A 0](../intent-register.md#explorer-grid) | 5 |
| [ ] | [List view](explorer-list.md) | 9 (`R-LIST-1` to `R-LIST-9`) | 7 | [D 3 · I 3 · X 1 · A 0](../intent-register.md#explorer-list) | 4 |
| [ ] | [Media view](explorer-media.md) | 9 (`R-MEDIA-1` to `R-MEDIA-9`) | 7 | [D 5 · I 2 · X 0 · A 0](../intent-register.md#explorer-media) | 1 |
| [ ] | [Column view](explorer-column.md) | 7 (`R-COL-1` to `R-COL-7`) | 6 | [D 3 · I 3 · X 0 · A 0](../intent-register.md#explorer-column) | 1 |
| [ ] | [Size view](explorer-size.md) | 6 (`R-SIZE-1` to `R-SIZE-6`) | 6 | [D 3 · I 2 · X 1 · A 0](../intent-register.md#explorer-size) | 1 |
| [ ] | [Search and Recents](search.md) | 10 (`R-SRCH-1` to `R-SRCH-10`) | 5 | [D 2 · I 2 · X 1 · A 0](../intent-register.md#search) | 4 |

## Behavior

| Done | Surface | Replicate items | Known gaps | Intent verdicts (D / I / X / A) | Screenshots |
|---|---|---|---|---|---|
| [ ] | [Keyboard map](keyboard.md) | 13 (`R-KEY-1` to `R-KEY-13`) | 9 | [D 5 · I 2 · X 2 · A 0](../intent-register.md#keyboard) | 0 |
| [ ] | [Selection and marquee](selection.md) | 18 (`R-SEL-1` to `R-SEL-18`) | 12 | [D 6 · I 5 · X 1 · A 0](../intent-register.md#selection) | 3 |
| [ ] | [Drag and drop](drag-and-drop.md) | 8 (`R-DND-1` to `R-DND-8`) | 6 | [D 0 · I 5 · X 1 · A 0](../intent-register.md#drag-and-drop) | 2 |
| [ ] | [Context menus](context-menus.md) | 7 (`R-MENU-1` to `R-MENU-7`) | 11 | [D 6 · I 3 · X 2 · A 0](../intent-register.md#context-menus) | 6 |
| [ ] | [File operations](file-operations.md) | 23 (`R-FOP-1` to `R-FOP-23`) | 18 | [D 7 · I 10 · X 1 · A 0](../intent-register.md#file-operations) | 5 |
| [ ] | [Open, history and path bar](navigation.md) | 13 (`R-NAV-1` to `R-NAV-13`) | 9 | [D 5 · I 4 · X 0 · A 0](../intent-register.md#navigation) | 4 |
| [ ] | [Tag assignment mode](tag-mode.md) | 4 (`R-TAGM-1` to `R-TAGM-4`) | 4 | [D 2 · I 1 · X 1 · A 0](../intent-register.md#tag-mode) | 1 |

## Chrome

| Done | Surface | Replicate items | Known gaps | Intent verdicts (D / I / X / A) | Screenshots |
|---|---|---|---|---|---|
| [ ] | [Shell, window and top bar](shell.md) | 33 (`R-SHL-1` to `R-SHL-33`) | 22 | [D 5 · I 11 · X 6 · A 0](../intent-register.md#shell) | 6 |
| [ ] | [Sidebar](sidebar.md) | 20 (`R-SB-1` to `R-SB-20`) | 14 | [D 4 · I 8 · X 2 · A 0](../intent-register.md#sidebar) | 4 |
| [ ] | [Tabs](tabs.md) | 6 (`R-TAB-1` to `R-TAB-6`) | 7 | [D 4 · I 1 · X 2 · A 0](../intent-register.md#tabs) | 1 |
| [ ] | [Activity, sync and toasts](activity-and-toasts.md) | 11 (`R-ACT-1` to `R-ACT-11`) | 11 | [D 2 · I 7 · X 2 · A 0](../intent-register.md#activity-and-toasts) | 3 |
| [ ] | [Daemon states, errors and auxiliary windows](daemon-states.md) | 6 (`R-DMN-1` to `R-DMN-6`) | 12 | [D 4 · I 2 · X 6 · A 0](../intent-register.md#daemon-states) | 2 |

## Panels

| Done | Surface | Replicate items | Known gaps | Intent verdicts (D / I / X / A) | Screenshots |
|---|---|---|---|---|---|
| [ ] | [Inspector](inspector.md) | 27 (`R-INSP-1` to `R-INSP-27`) | 16 | [D 8 · I 3 · X 5 · A 0](../intent-register.md#inspector) | 6 |
| [ ] | [Quick Preview](quick-preview.md) | 15 (`R-QP-1` to `R-QP-15`) | 18 | [D 10 · I 5 · X 3 · A 0](../intent-register.md#quick-preview) | 9 |
| [ ] | [Dialogs](dialogs.md) | 9 (`R-DLG-1` to `R-DLG-9`) | 9 | [D 6 · I 1 · X 2 · A 0](../intent-register.md#dialogs) | 5 |

## Routes

| Done | Surface | Replicate items | Known gaps | Intent verdicts (D / I / X / A) | Screenshots |
|---|---|---|---|---|---|
| [ ] | [Home (Overview)](overview.md) | 14 (`R-HOME-1` to `R-HOME-14`) | 10 | [D 5 · I 4 · X 1 · A 0](../intent-register.md#overview) | 2 |
| [ ] | [Storage (Sources)](storage.md) | 10 (`R-STOR-1` to `R-STOR-10`) | 10 | [D 3 · I 4 · X 3 · A 0](../intent-register.md#storage) | 2 |
| [ ] | [Protection (Redundancy)](protection.md) | 6 (`R-PROT-1` to `R-PROT-6`) | 8 | [D 2 · I 6 · X 0 · A 0](../intent-register.md#protection) | 2 |
| [ ] | [Analyzer (Usage)](analyzer.md) | 5 (`R-ANLZ-1` to `R-ANLZ-5`) | 5 | [D 3 · I 2 · X 0 · A 0](../intent-register.md#analyzer) | 1 |
| [ ] | [Trash](trash.md) | 4 (`R-TRASH-1` to `R-TRASH-4`) | 4 | [D 1 · I 3 · X 0 · A 0](../intent-register.md#trash) | 1 |
| [ ] | [File Kinds](file-kinds.md) | 3 (`R-KINDS-1` to `R-KINDS-3`) | 6 | [D 2 · I 1 · X 3 · A 0](../intent-register.md#file-kinds) | 1 |
| [ ] | [Routes outside the explorer](routes.md) | 8 (`R-RTE-1` to `R-RTE-8`) | 6 | [D 1 · I 3 · X 2 · A 0](../intent-register.md#routes) | 3 |

## Settings

| Done | Surface | Replicate items | Known gaps | Intent verdicts (D / I / X / A) | Screenshots |
|---|---|---|---|---|---|
| [ ] | [Settings](settings.md) | 62 (`R-SET-1` to `R-SET-62`) | 37 | [D 13 · I 18 · X 6 · A 0](../intent-register.md#settings) | 11 |

## System

| Done | Surface | Replicate items | Known gaps | Intent verdicts (D / I / X / A) | Screenshots |
|---|---|---|---|---|---|
| [ ] | [Visual system](visual-system.md) | 45 (`R-VIS-1` to `R-VIS-45`) | 26 | [D 17 · I 3 · X 6 · A 0](../intent-register.md#visual-system) | 4 |
| [ ] | [Icons](icons.md) | 50 (`R-ICON-1` to `R-ICON-50`) | 35 | [D 9 · I 19 · X 7 · A 0](../intent-register.md#icons) | 4 |
| [ ] | [Data and wire API](data.md) | 51 (`R-DATA-1` to `R-DATA-51`) | 30 | [D 7 · I 7 · X 16 · A 0](../intent-register.md#data) | 0 |
