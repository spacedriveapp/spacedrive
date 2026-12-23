# Known gaps

Part of the [React UI reference](README.md). The React client has defects and missing pieces. Each page lists its own under Known gaps, numbered `G-<PAGE>-n`. This page states the policy, collects the gaps that cut across many surfaces, and lists the decisions that are open.

## Policy

> Superseded 2026-12-22 (Jamie): parity means the React app's intended behaviour, never its defects. The [parity-intent register](../intent-register.md) gives every gap below a verdict (DEFECT, INTENDED or DEAD-CODE) and overrides the bullets that follow where they say to copy a gap. The open decisions list is resolved in the register's [Resolved provisionally by Director 12-22](../intent-register.md#resolved-provisionally-by-director-12-22) section; no ASK rows remain.

- GPUI parity work reproduces what React renders and does today, gaps included. A gap entry that says "do not replicate" is the exception, and the entry says why.
- A fix for a gap is its own pull request. It names the gap id, says what changes for the user, and updates the gap entry on its page.
- Many gap entries say what GPUI "should" do. That is the recommended fix for the later pull request, not an instruction for parity work. Parity work copies React unless the entry says "do not replicate".
- Nothing here is fixed silently. If a parity pull request has to differ from React, its body says where and why, with the gap id.
- Light-theme problems and missing settings are known. They are listed so they can be improved on purpose, after parity.

## Cross-cutting gaps

| Gap | Where it is documented |
|---|---|
| The token theme resets Tailwind's palette, so about 80 color classes (308 uses) emit no CSS: error text is not red, status dots and toast icons have no color, list zebra stripes and some fills are missing, and camelCase token names such as `text-sidebar-inkDull` and `bg-app-darkBox` render as the inherited color. GPUI matches the rendered result. | G-VIS-1, G-SHL-22, G-LIST-1, G-ITEM-4, G-GRID-2, G-HOME-1, G-DLG-7, G-SET-29 |
| Light theme: file-kind icons always use the dark-bodied art. | G-ITEM-1, G-ICON-3, G-KINDS-4, G-VIS-5 |
| Light theme: the highlighted context-menu row has 1.05:1 contrast, so its text disappears. | G-VIS-2 |
| Light theme: danger buttons in dialogs (Delete) render white text on a transparent fill. | G-VIS-4, G-DLG-1 |
| The Settings window never applies the theme, so it opens dark for a light-theme user. | G-VIS-6 |
| The UI font is the platform system font. `--font-sans: "Inter"` exists in the tokens but never reaches the body. | [visual-system.md](visual-system.md), Typography |
| About half the keybind registry has no handler: Back, Forward, Enclosing Folder, Open, Reveal, Toggle Metadata, Settings (Cmd+,), the command palette, and the media and Quick Preview ids. | G-KEY-1, G-SET-1, G-TAB-7 |
| Shortcut hints lie: the Views menu shows Cmd+1 to Cmd+6, which switch tabs; the copy and move dialog shows Cmd on every platform. | G-EXP-12, G-DLG-4, G-FOP-3 |
| Navigation history is one stack shared by every tab. | G-NAV-4 |
| No drag and drop to or from the OS. | G-DND-4 |
| Rename cancels when the field loses focus; Finder commits. | G-ITEM-9, G-FOP-6 |
| A folder with no saved view opens in grid, whatever the tab was showing; per-folder sort never applies. | G-EXP-4, [explorer.md](explorer.md) section 2 |
| Search sorted by name comes back Z to A. | G-EXP-7 |
| Hidden files are never listed and nothing can show them. | [explorer.md](explorer.md) section 3, G-SET-22 |
| Panel visibility (sidebar, inspector) is not saved. | G-SHL-13 |
| Many settings save a value nothing reads: Language, the Library toggles and Thumbnail Quality, every Indexer toggle, Telemetry, Daemon Log Level, Job Logging. | [settings.md](settings.md) section 14, G-SET-27 |
| Settings a Finder-class app has are missing: show hidden files, show extensions, default view and sort, sidebar items, a keybind viewer, accent color, font size and density, open at login, updates. | [settings.md](settings.md) section 13, G-SET-17 |
| `File.name` is the stem, but the code highlighter and some labels read the extension from it, so code is never highlighted and some titles lack the extension. | [quick-preview.md](quick-preview.md), [file-items.md](file-items.md) |

## Open decisions

These need a maintainer before GPUI does anything other than copy React. Until then, copy React.

1. Settled: the extension badge SVGs (`packages/assets/svgs/ext`, mapped by `icons.json`) are Bearded Icons by BeardedBear (github.com/BeardedBear/bearded-icons), used with the author's permission. The credit is in `packages/assets/svgs/ext/CREDITS.md`. The badge items (R-ITEM-6, R-ICON-6 to R-ICON-8) are in scope for GPUI parity, and GPUI carries the same credit beside the copies it ships ([icons.md](icons.md)).
2. `@spacedrive/tokens` and `@spacedrive/primitives` declare no license in `package.json` and ship no LICENSE file; their READMEs say MIT (G-VIS-26).
3. Dead color classes: keep the rendered result, or render the intended tokens (G-VIS-1). Copy the rendered result until decided.
4. Light-theme icons: keep the dark art, or use the official `_Light` variants that already exist (G-ITEM-1).
5. Rename on blur: cancel as React does, or commit as Finder does (G-ITEM-9).
6. Views menu shortcuts: remove the wrong hints, or bind view keys (G-EXP-12).
7. Folder view memory: reset to grid, or keep the tab's view as Finder does (G-EXP-4).
8. Context menus on desktop: Tauri uses native menus without glyphs; the web build shows Phosphor glyphs. Pick one for GPUI ([icons.md](icons.md), [context-menus.md](context-menus.md)). Until then the desktop target is the native menu of R-MENU-1, as in the Tauri build; R-MENU-2 describes the web build's menu and applies only if GPUI draws menus itself.
9. The Quick Look menu item does nothing (G-MENU-1).
10. Knowledge view: a development prototype with fake data. Not a product surface; do not build it unless asked ([explorer-knowledge.md](explorer-knowledge.md)).
