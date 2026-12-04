# Tag assignment mode

Part of the [React UI reference](README.md). The keyboard-driven tag mode in the explorer.

Replicate items are numbered `R-TAGM-n` and known gaps `G-TAGM-n`. Cite them in GPUI pull requests and tick the page in [PARITY.md](PARITY.md).

## Screenshots

Captured from the React web build against the demo library at 1280 by 800, 1x. See [README.md](README.md#screenshots) for how they were made.

| State | Dark | Light |
|---|---|---|
| Tag mode (T with two photos selected) | ![tag-mode, dark](shots/tag-mode--dark.webp) | ![tag-mode, light](shots/tag-mode--light.webp) |

## 13. Tag assignment mode

### Looks

A floating bar inside the main content area (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/TagAssignmentMode.tsx:95-170@5bb883a`, placed at `spacedriveapp/spacedrive-interface:packages/interface/src/ShellLayout.tsx:199-202@5bb883a`):

- Position `absolute bottom-2 left-1 right-1 z-50`; enters by sliding up 100 px and fading in over 0.2 s, ease `[0.25, 1, 0.5, 1]`.
- Panel `bg-sidebar/80 backdrop-blur-xl border border-sidebar-line/50 rounded-xl px-4 py-3 shadow-lg`.
- Left: `Tag` icon 16px bold accent, "Tag Mode" `text-sm font-semibold text-sidebar-ink`, and "N item(s)" `text-xs text-sidebar-inkDull` when something is selected.
- Palette: the first 10 tags, each a button `rounded-md px-2.5 py-1 text-sm font-medium`, text in the tag color, background the tag color at alpha `20` hex (12.5%) or `40` hex (25%) when active; active also `shadow-md scale-105`, inactive `hover:scale-105`. Inside: a `kbd` with the number (1..9, then 0) `text-[10px] font-bold rounded bg-black/20 min-w-[16px]`, the name truncated at 120px, and `✓` when active.
- Right: "Done" button (accent, small).
- With nothing selected, a help line `text-xs text-sidebar-inkFaint`: "Select files to start tagging • Press 1-9/0 to toggle tags • Esc to exit".

### Behavior

1. Enter: T key (when not already active) or the tag button in the top bar (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:172-178@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/ExplorerView.tsx:351-364@5bb883a`).
2. Exit: Esc, Done, or the top bar tag button. Esc also clears the selection, because the explorer's raw Esc handler runs on the same key (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:282-284@5bb883a`) **(static)**.
3. Number key n (1..9, 0 for the tenth) or a click toggles palette tag n on the selected files. A tag counts as active when every selected file has it; toggling an active tag removes it from all, otherwise it is applied to all (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/TagAssignmentMode.tsx:56-91@5bb883a`).
4. Errors: a message containing "no tracked source" becomes "Tags live in a source. Add this folder to your library first."; others "Failed to toggle tag: …".
5. Arrow keys, clicks and marquee keep working, so you can move through files and tag each.

### Source

| Part | Location |
|---|---|
| Component and keybinds | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/TagAssignmentMode.tsx:25-171@5bb883a` |
| Enter key | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:171-178@5bb883a` |
| Top bar toggle | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/ExplorerView.tsx:351-364@5bb883a` |
| Placement | `spacedriveapp/spacedrive-interface:packages/interface/src/ShellLayout.tsx:198-202@5bb883a` |

### Wire ops

| Wire method | Input | UI reads | Call site |
|---|---|---|---|
| `query:tags.search` | `{ query: "", limit: null }` | `tags[]` (first 10; `id`, `name`, color via `tagColor`) | `useNormalizedQuery` at `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/TagAssignmentMode.tsx:32-39@5bb883a` |
| `action:tags.apply.input` | `ApplyTagsInput { targets: { type: "File", ids }, tag_ids: [id] }` | errors | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/TagAssignmentMode.tsx:27,72@5bb883a` |
| `action:tags.unapply.input` | `UnapplyTagsInput { targets: { type: "File", ids }, tag_ids: [id] }` | errors | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/TagAssignmentMode.tsx:28,70@5bb883a` |

### Replicate

- **R-TAGM-1** [S13] T toggles into tag mode; Esc or Done exits; bottom floating bar with the first 10 tags numbered 1..9, 0.
- **R-TAGM-2** [S13] Number keys toggle the tag on all selected files (remove when all have it, else apply).
- **R-TAGM-3** [S13] Active chips at 25% tag-color fill with a check; inactive at 12.5%.
- **R-TAGM-4** [S13] Error text for paths outside any source.

### Known gaps

- **G-TAGM-1** T and the digits also feed typeahead, so pressing T (or a digit) can jump the selection to a file starting with that character before tagging **(static)**. Do not replicate.
- **G-TAGM-2** The doc comment promises palette switching with Cmd+Shift+1..9; nothing implements it. Gap.
- **G-TAGM-3** The exit animation never plays (the component returns `null` before `AnimatePresence` when inactive). Cosmetic gap.
- **G-TAGM-4** The palette is simply the first 10 tags of `tags.search`; no user palette. Gap.

### States to compare in the React app

- Select 2 photos, press T: tag bar with item count. Press 1 to toggle the first tag (if the demo library has tags; otherwise capture the bar with no chips).
- Tag mode with nothing selected (help line visible).
