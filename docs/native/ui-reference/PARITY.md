# Parity checklist

Part of the [React UI reference](README.md). One row per surface. Tick a row in the pull request that makes the surface match, following [apps/native/AGENTS.md](../../../apps/native/AGENTS.md).

A row is done when:

- every `R-` item on its page matches React, checked against the page's screenshots and the cited source, except items marked blocked, which follow the fallback the item states,
- the pull request shows a GPUI preview next to each React screenshot of that page, dark and light, at that screenshot's viewport (1280 by 800, or 860 by 800 for the narrow top bar shots); a native context menu, which the preview renderer cannot capture, gets a desktop screenshot or a note naming the platform it was checked on,
- the page's known gaps are reproduced, or each difference names its `G-` id in the pull request.

Write the pull request number after the tick, for example `[x] ... (#1234)`. The Knowledge view and the finder comparison have no row: the first is a development prototype, the second is a reference.

## Explorer

| Done | Surface | Replicate items | Known gaps | Screenshots |
|---|---|---|---|---|
| [ ] | [Explorer frame, view state and menus](explorer.md) | 21 (`R-EXP-1` to `R-EXP-21`) | 17 | 6 |
| [ ] | [File items: thumbnails, icons, labels, badges](file-items.md) | 19 (`R-ITEM-1` to `R-ITEM-19`) | 12 | 10 |
| [ ] | [Grid view](explorer-grid.md) | 13 (`R-GRID-1` to `R-GRID-13`) | 7 | 5 |
| [ ] | [List view](explorer-list.md) | 9 (`R-LIST-1` to `R-LIST-9`) | 7 | 4 |
| [ ] | [Media view](explorer-media.md) | 9 (`R-MEDIA-1` to `R-MEDIA-9`) | 7 | 1 |
| [ ] | [Column view](explorer-column.md) | 7 (`R-COL-1` to `R-COL-7`) | 6 | 1 |
| [ ] | [Size view](explorer-size.md) | 6 (`R-SIZE-1` to `R-SIZE-6`) | 6 | 1 |
| [ ] | [Search and Recents](search.md) | 10 (`R-SRCH-1` to `R-SRCH-10`) | 5 | 4 |

## Behavior

| Done | Surface | Replicate items | Known gaps | Screenshots |
|---|---|---|---|---|
| [ ] | [Keyboard map](keyboard.md) | 13 (`R-KEY-1` to `R-KEY-13`) | 9 | 0 |
| [ ] | [Selection and marquee](selection.md) | 18 (`R-SEL-1` to `R-SEL-18`) | 12 | 3 |
| [ ] | [Drag and drop](drag-and-drop.md) | 8 (`R-DND-1` to `R-DND-8`) | 6 | 2 |
| [ ] | [Context menus](context-menus.md) | 7 (`R-MENU-1` to `R-MENU-7`) | 11 | 6 |
| [ ] | [File operations](file-operations.md) | 23 (`R-FOP-1` to `R-FOP-23`) | 18 | 5 |
| [ ] | [Open, history and path bar](navigation.md) | 13 (`R-NAV-1` to `R-NAV-13`) | 9 | 4 |
| [ ] | [Tag assignment mode](tag-mode.md) | 4 (`R-TAGM-1` to `R-TAGM-4`) | 4 | 1 |

## Chrome

| Done | Surface | Replicate items | Known gaps | Screenshots |
|---|---|---|---|---|
| [ ] | [Shell, window and top bar](shell.md) | 33 (`R-SHL-1` to `R-SHL-33`) | 22 | 6 |
| [ ] | [Sidebar](sidebar.md) | 20 (`R-SB-1` to `R-SB-20`) | 14 | 4 |
| [ ] | [Tabs](tabs.md) | 6 (`R-TAB-1` to `R-TAB-6`) | 7 | 1 |
| [ ] | [Activity, sync and toasts](activity-and-toasts.md) | 11 (`R-ACT-1` to `R-ACT-11`) | 11 | 3 |
| [ ] | [Daemon states, errors and auxiliary windows](daemon-states.md) | 6 (`R-DMN-1` to `R-DMN-6`) | 12 | 2 |

## Panels

| Done | Surface | Replicate items | Known gaps | Screenshots |
|---|---|---|---|---|
| [ ] | [Inspector](inspector.md) | 27 (`R-INSP-1` to `R-INSP-27`) | 16 | 6 |
| [ ] | [Quick Preview](quick-preview.md) | 15 (`R-QP-1` to `R-QP-15`) | 18 | 9 |
| [ ] | [Dialogs](dialogs.md) | 9 (`R-DLG-1` to `R-DLG-9`) | 9 | 5 |

## Routes

| Done | Surface | Replicate items | Known gaps | Screenshots |
|---|---|---|---|---|
| [ ] | [Home (Overview)](overview.md) | 14 (`R-HOME-1` to `R-HOME-14`) | 10 | 2 |
| [ ] | [Storage (Sources)](storage.md) | 10 (`R-STOR-1` to `R-STOR-10`) | 10 | 2 |
| [ ] | [Protection (Redundancy)](protection.md) | 6 (`R-PROT-1` to `R-PROT-6`) | 8 | 2 |
| [ ] | [Analyzer (Usage)](analyzer.md) | 5 (`R-ANLZ-1` to `R-ANLZ-5`) | 5 | 1 |
| [ ] | [Trash](trash.md) | 4 (`R-TRASH-1` to `R-TRASH-4`) | 4 | 1 |
| [ ] | [File Kinds](file-kinds.md) | 3 (`R-KINDS-1` to `R-KINDS-3`) | 6 | 1 |
| [ ] | [Routes outside the explorer](routes.md) | 8 (`R-RTE-1` to `R-RTE-8`) | 6 | 3 |

## Settings

| Done | Surface | Replicate items | Known gaps | Screenshots |
|---|---|---|---|---|
| [ ] | [Settings](settings.md) | 62 (`R-SET-1` to `R-SET-62`) | 37 | 11 |

## System

| Done | Surface | Replicate items | Known gaps | Screenshots |
|---|---|---|---|---|
| [ ] | [Visual system](visual-system.md) | 45 (`R-VIS-1` to `R-VIS-45`) | 26 | 4 |
| [ ] | [Icons](icons.md) | 50 (`R-ICON-1` to `R-ICON-50`) | 35 | 4 |
| [ ] | [Data and wire API](data.md) | 51 (`R-DATA-1` to `R-DATA-51`) | 30 | 0 |
