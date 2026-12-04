# Comparison with Finder

Part of the [React UI reference](README.md). Where the React explorer matches Finder today and where it deviates. Use it with the behavior pages: GPUI copies React, and this page tells you which differences are already known.

Replicate items are numbered `R-FIND-n` and known gaps `G-FIND-n`. Cite them in GPUI pull requests and tick the page in [PARITY.md](PARITY.md).

## 16. Comparison with Finder

Facts about Finder below are standard macOS Finder behavior; facts about Spacedrive cite the sections above.

### Matches Finder

| Behavior | Spacedrive |
|---|---|
| Return renames the selected item | Section 8 |
| Rename selects the name without the extension | Section 8 |
| Space toggles Quick Look/Quick Preview for the selection, arrows move it while open | Section 7 |
| Double-click opens a folder in place and a file in its default app (grid, list) | Section 7 |
| Cmd-click toggles, Shift-click selects a range | Section 2 |
| Cmd+A selects all, Cmd+C/Cmd+V copy and paste, Cmd+D duplicates beside the original with a numbered name | Sections 2, 6, 10 |
| Cmd+Delete moves to Trash; Cmd+Option+Delete deletes immediately (with a confirmation) | Section 9 (always with a dialog) |
| Type-to-select by name prefix | Section 2 |
| Cmd+F focuses search, Cmd+T new tab, Cmd+W close tab, Cmd+Shift+[ / ] previous/next tab (intent) | Section 1 |
| Grid arrows move by row and column, column view Right enters a folder | Section 2 |
| Marquee selection on blank space, Shift/Cmd to add | Section 3 |
| Right-click on an unselected item selects it first | Section 5 |
| Path bar breadcrumbs click to an ancestor | Section 12 |

### Deviates from Finder

| Finder | Spacedrive today | Section |
|---|---|---|
| Cmd+[ / Cmd+] go back/forward; Cmd+Up goes to the enclosing folder; Cmd+Down and Cmd+O open | None bound (registry has Cmd+Left/Right/Up, unwired) | 1, 12 |
| Cmd+I Get Info | Unwired | 1 |
| Cmd+Shift+N new folder; new folder is selected and in rename | Menu only; not selected, not renamed | 10 |
| Cmd+1..4 switch view mode | Cmd+1..9 switch tabs | 1 |
| Cmd+Delete trashes immediately and Cmd+Z restores at once | Dialog for delete and for undo | 9, 11 |
| Cmd+Z undoes the last action at once; Cmd+Shift+Z redoes | Dialog, no redo | 11 |
| Click on a selected item's name, pause, renames | No | 8 |
| Clicking elsewhere commits a rename | Cancels | 8 |
| Shift-click in list view keeps the original anchor | Anchor moves to each shift-clicked item; with several selected the range is added, never shrunk | 2 |
| Click on blank space deselects | Does not in grid or list (static) | 2 |
| First arrow with no selection selects the first item | Grid Right/Down and list Down select the second | 2 |
| Shift+arrows extend in every view | Only list Up/Down | 2 |
| Column view Left selects the parent folder in the previous column | Clears selection | 2 |
| Same-volume drag moves, Option copies, Cmd forces move, Option+Cmd makes an alias | Every drop opens a dialog preset to Copy; only Option (merge) is read | 4 |
| Option-drag of a folder onto a place holding a same-name folder offers Merge (the two same-name folders combine) | Option-drop of folders onto any folder merges them into that folder itself, whatever its name | 4 |
| Drop on sidebar items, path bar segments, tabs; spring-loaded folders | Grid folder cards only | 4 |
| Drag files to and from other apps | Not supported | 4 |
| Copy and paste through the system clipboard; Option+Cmd+V moves | In-app clipboard only, with a Cut command | 6 |
| Rename in every view | Grid and list only | 8 |
| Context menu "Show in Finder"/"Reveal" naming per OS | "Show in Finder" on all OS | 5 |
| Back/forward history per window/tab | One history for all tabs | 12 |
| Empty-space right-click in any view | Only list, effectively | 5 |
| Cmd+Shift+. shows hidden files | No toggle; listings always pass `include_hidden: false` | 2 |
