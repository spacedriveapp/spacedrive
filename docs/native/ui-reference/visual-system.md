# Visual system

Part of the [React UI reference](README.md). Tokens and themes, how themes switch, typography, spacing and radii per surface, primitives, shadows and blur, focus rings, motion, and the dead color classes. Appendix A has every token in every theme.

Replicate items are numbered `R-VIS-n` and known gaps `G-VIS-n`. Cite them in GPUI pull requests and tick the page in [PARITY.md](PARITY.md).

## Screenshots

Captured from the React web build against the demo library at 1280 by 800, 1x. See [README.md](README.md#screenshots) for how they were made.

| State | Dark | Light |
|---|---|---|
| Grid with one photo selected, inspector open | ![grid-select-one, dark](shots/grid-select-one--dark.webp) | ![grid-select-one, light](shots/grid-select-one--light.webp) |
| Floating layout (Settings, Appearance), photo selected | ![floating-grid, dark](shots/floating-grid--dark.webp) | ![floating-grid, light](shots/floating-grid--light.webp) |
| Context menu on a photo | ![ctx-file, dark](shots/ctx-file--dark.webp) | ![ctx-file, light](shots/ctx-file--light.webp) |
| Delete key on one file | ![delete-dialog, dark](shots/delete-dialog--dark.webp) | ![delete-dialog, light](shots/delete-dialog--light.webp) |

## Summary of the most important rules

1. Every color comes from CSS custom properties named `--color-<token>` that the theme classes override. Dark is the default with no class on `<html>`. Light adds class `vanilla-theme`. Five more dark variants exist: `midnight-theme`, `noir-theme`, `slate-theme`, `nord-theme`, `mocha-theme` (`spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useTheme.ts:4-12@5bb883a`).
2. The token theme starts with `--color-*: initial` (`@spacedrive/tokens@0.2.3:src/css/theme.css:3`). That deletes Tailwind's whole default palette. Any class that names a default palette color (`text-red-500`, `bg-green-500`, `text-gray-400`, `from-blue-500` and so on) or a camelCase token that does not exist (`text-sidebar-inkDull`, `bg-app-darkBox`, `text-sidebar-inkFaint`) emits no CSS at all. I found 79 distinct dead color classes with 308 uses in `packages/interface/src`, and more inside the primitives. The element then inherits its color, or has no background. GPUI must reproduce the rendered result. See "Dead color classes" below.
3. The UI font is the platform system font, not Inter. `body` sets `-apple-system, BlinkMacSystemFont, "Segoe UI", "Roboto", ...` (`spacedriveapp/spacedrive-interface:apps/web/src/index.css:73-79@5bb883a`) and no web font is loaded anywhere. `--font-sans: "Inter"` exists in the token theme but only reaches `html`, which `body` overrides.
4. The type scale is tighter than Tailwind's: `text-sm` is 0.8rem (12.8px) and there is a `text-tiny` of 0.7rem (11.2px) (`@spacedrive/tokens@0.2.3:src/css/theme.css:76-88`). `text-xs` (12px) and `text-sm` (12.8px) account for 600 of about 830 font-size classes.
5. All scrollbars are hidden globally (`spacedriveapp/spacedrive-interface:packages/interface/src/styles.css:29-37@5bb883a`). The `app-explorer-scrollbar` token is never used.
6. The shell has two layout modes, `inset` (default) and `floating`, persisted in `localStorage["spacedrive-shell-layout"]` (`spacedriveapp/spacedrive-interface:packages/interface/src/stores/shellLayoutStore.ts:5-6@5bb883a`). They change which surface tokens the sidebar and inspector use.
7. Motion is framer-motion for panels (sidebar and inspector slide 300ms with ease `[0.25, 1, 0.5, 1]`), react-spring for dialogs, `tailwindcss-animate` for a few Radix popups, and 150ms CSS `transition-colors` for hover. Web context menus, tooltips and popovers appear with no animation.
8. The light theme has real defects: the highlighted context-menu row is near-black text on a near-black fill (contrast 1.05:1), explorer file icons are always the dark variants, the Settings window never applies the saved theme, and the macOS desktop build locks the app appearance to dark.


## Visual system

### Looks

#### Token set and naming

Tokens are CSS custom properties defined inside Tailwind v4 `@theme`, so each `--color-X` produces utilities `bg-X`, `text-X`, `border-X`, `ring-X`, `from-X`, `fill-X`, `divide-X`, `placeholder-X`, `shadow-X` and so on, with `/NN` alpha modifiers. Values are authored as `hsl(h, s%, l%)` (`@spacedrive/tokens@0.2.3:src/css/theme.css:5-65`); the build converts them to hex (dist-css `:root` block, for example `--color-app:#1c1d26`). Alpha modifiers compile to `color-mix(in oklab, var(--color-X) NN%, transparent)` with a hex-with-alpha fallback (dist-css `.bg-sidebar\/65`). For GPUI, treat `token/NN` as the token color with alpha NN/100.

Token groups (`@spacedrive/tokens@0.2.3:src/css/theme.css`):

| Group | Tokens | Purpose |
|---|---|---|
| Accent | `accent`, `accent-faint`, `accent-deep` | Brand blue. Selection fill, focus rings, primary buttons. |
| Ink | `ink`, `ink-dull`, `ink-faint` | Text in content areas, three levels. |
| App | `app`, `app-box`, `app-dark-box`, `app-darker-box`, `app-light-box`, `app-overlay`, `app-input`, `app-focus`, `app-line`, `app-divider`, `app-button`, `app-selected`, `app-selected-item`, `app-hover`, `app-active`, `app-shade`, `app-frame`, `app-slider`, `app-explorer-scrollbar` | Content surfaces, lines, states. |
| Sidebar | `sidebar`, `sidebar-box`, `sidebar-line`, `sidebar-ink`, `sidebar-ink-dull`, `sidebar-ink-faint`, `sidebar-divider`, `sidebar-button`, `sidebar-selected`, `sidebar-shade` | Sidebar and (floating) inspector. |
| Menu | `menu`, `menu-line`, `menu-ink`, `menu-faint`, `menu-hover`, `menu-selected`, `menu-shade` | Context and dropdown menus. |
| Status | `status-success`, `status-warning`, `status-error`, `status-info` | Status text and dots. Not overridden by any theme. |
| Plain | `black`, `white` | Re-added after the palette reset. |
| Light only | `app-overlay-shade` | Defined only in `@spacedrive/tokens@0.2.3:src/css/themes/light.css:25`. Unused. |

Non-color theme variables (`@spacedrive/tokens@0.2.3:src/css/theme.css:67-88`): `--radius-window: 10px`, `--radius-lg: 8px`, `--radius-md: 6px`, `--font-sans`, `--font-mono`, and the text sizes listed under Typography.

Tokens never referenced by the interface or the primitives it uses (count of class uses in `packages/interface/src`, my survey): `app-focus`, `app-divider` (only in unused `SelectSeparator`, `@spacedrive/primitives@0.2.3:src/Select.tsx:255`), `app-selected-item`, `app-frame` (only through the unused `frame` utility), `app-slider` (only `Slider`, used once), `app-explorer-scrollbar`, `sidebar-divider`, `sidebar-button`, `sidebar-shade`, `menu-selected`, `status-info`, `app-overlay-shade`. GPUI should still carry them so the theme tables stay complete.

#### Dark and light values

Dark is `theme.css` itself (the `.dark` class file is empty, `@spacedrive/tokens@0.2.3:src/css/themes/dark.css:1-4`). Light is `.light, .vanilla-theme` (`@spacedrive/tokens@0.2.3:src/css/themes/light.css:1-46`); the app only ever sets `vanilla-theme`. Line numbers are inside each file. Hex values are my HSL conversion and match dist-css where both exist.

| Token | Dark (theme.css) | Dark hex | Light (light.css) | Light hex |
|---|---|---|---|---|
| `accent` | hsl(208, 100%, 57%) :6 | #2499ff | hsl(208, 100%, 57%) :3 | #2499ff |
| `accent-faint` | hsl(208, 100%, 64%) :7 | #47a9ff | hsl(208, 100%, 67%) :4 | #57b0ff |
| `accent-deep` | hsl(208, 100%, 47%) :8 | #0080f0 | hsl(208, 100%, 47%) :5 | #0080f0 |
| `ink` | hsl(235, 35%, 92%) :11 | #e3e5f2 | hsl(235, 5%, 25%) :6 | #3d3d43 |
| `ink-dull` | hsl(235, 10%, 70%) :12 | #abacba | hsl(235, 5%, 40%) :7 | #61626b |
| `ink-faint` | hsl(235, 10%, 55%) :13 | #818398 | hsl(235, 5%, 60%) :8 | #94959e |
| `app` | hsl(235, 15%, 13%) :16 | #1c1d26 | hsl(235, 5%, 100%) :19 | #ffffff |
| `app-box` | hsl(235, 15%, 18%) :17 | #272835 | hsl(235, 5%, 98%) :20 | #fafafa |
| `app-dark-box` | hsl(235, 15%, 15%) :18 | #21212c | hsl(235, 5%, 97%) :21 | #f7f7f8 |
| `app-darker-box` | hsl(235, 16%, 11%) :19 | #181821 | hsl(235, 5%, 95%) :22 | #f2f2f3 |
| `app-light-box` | hsl(235, 15%, 34%) :20 | #4a4c64 | hsl(235, 5%, 100%) :23 | #ffffff |
| `app-overlay` | hsl(235, 15%, 17%) :21 | #252632 | hsl(235, 5%, 100%) :24 | #ffffff |
| `app-input` | hsl(235, 15%, 20%) :22 | #2b2d3b | hsl(235, 5%, 100%) :26 | #ffffff |
| `app-focus` | hsl(235, 15%, 10%) :23 | #16161d | hsl(235, 5%, 98%) :27 | #fafafa |
| `app-line` | hsl(235, 15%, 23%) :24 | #323343 | hsl(235, 5%, 90%) :28 | #e4e4e7 |
| `app-divider` | hsl(235, 15%, 5%) :25 | #0b0b0f | hsl(235, 5%, 80%) :30 | #c9cacf |
| `app-button` | hsl(235, 15%, 17%) :26 | #252632 | hsl(235, 5%, 100%) :29 | #ffffff |
| `app-selected` | hsl(235, 15%, 24%) :27 | #343646 | hsl(235, 5%, 93%) :31 | #ececee |
| `app-selected-item` | hsl(235, 15%, 18%) :28 | #272835 | hsl(235, 5%, 96%) :32 | #f4f4f5 |
| `app-hover` | hsl(235, 15%, 19%) :29 | #292a38 | hsl(235, 5%, 97%) :33 | #f7f7f8 |
| `app-active` | hsl(235, 15%, 30%) :30 | #414358 | hsl(235, 5%, 87%) :34 | #dcdce0 |
| `app-shade` | hsl(235, 15%, 0%) :31 | #000000 | hsl(235, 15%, 50%) :35 | #6c7093 |
| `app-frame` | hsl(235, 15%, 25%) :32 | #363849 | hsl(0, 0%, 100%) :36 | #ffffff |
| `app-slider` | hsl(235, 15%, 20%) :33 | #2b2d3b | hsl(235, 5%, 95%) :37 | #f2f2f3 |
| `app-explorer-scrollbar` | hsl(235, 20%, 25%) :34 | #33354c | hsl(235, 5%, 75%) :38 | #bcbdc2 |
| `sidebar` | hsl(235, 15%, 7%) :37 | #0f1015 | hsl(235, 5%, 96%) :9 | #f4f4f5 |
| `sidebar-box` | hsl(235, 15%, 16%) :38 | #23242f | hsl(235, 5%, 100%) :10 | #ffffff |
| `sidebar-line` | hsl(235, 15%, 23%) :39 | #323343 | hsl(235, 10%, 85%) :11 | #d5d6dd |
| `sidebar-ink` | hsl(235, 15%, 92%) :40 | #e8e8ee | hsl(235, 5%, 25%) :12 | #3d3d43 |
| `sidebar-ink-dull` | hsl(235, 10%, 70%) :41 | #abacba | hsl(235, 5%, 35%) :13 | #55565e |
| `sidebar-ink-faint` | hsl(235, 10%, 55%) :42 | #818398 | hsl(235, 5%, 45%) :14 | #6d6e78 |
| `sidebar-divider` | hsl(235, 15%, 17%) :43 | #252632 | hsl(235, 15%, 93%) :15 | #eaebf0 |
| `sidebar-button` | hsl(235, 15%, 18%) :44 | #272835 | hsl(235, 15%, 100%) :16 | #ffffff |
| `sidebar-selected` | hsl(235, 15%, 24%) :45 | #343646 | hsl(235, 10%, 80%) :17 | #c7c8d1 |
| `sidebar-shade` | hsl(235, 15%, 23%) :46 | #323343 | hsl(235, 15%, 100%) :18 | #ffffff |
| `menu` | hsl(235, 15%, 10%) :49 | #16161d | hsl(235, 5%, 98%) :39 | #fafafa |
| `menu-line` | hsl(235, 15%, 14%) :50 | #1e1f29 | hsl(235, 5%, 95%) :40 | #f2f2f3 |
| `menu-ink` | hsl(235, 25%, 92%) :51 | #e6e6f0 | hsl(235, 5%, 20%) :41 | #303136 |
| `menu-faint` | hsl(235, 5%, 80%) :52 | #c9cacf | hsl(235, 5%, 80%) :42 | #c9cacf |
| `menu-hover` | hsl(235, 15%, 30%) :53 | #414358 | hsl(235, 15%, 20%) :43 | #2b2d3b |
| `menu-selected` | hsl(235, 5%, 30%) :54 | #494950 | hsl(235, 5%, 30%) :44 | #494950 |
| `menu-shade` | hsl(235, 5%, 0%) :55 | #000000 | hsl(235, 5%, 0%) :45 | #000000 |
| `status-success` | hsl(142, 76%, 36%) :58 | #16a249 | (not set, inherits dark) | #16a249 |
| `status-warning` | hsl(38, 92%, 50%) :59 | #f59f0a | (not set, inherits dark) | #f59f0a |
| `status-error` | hsl(0, 84%, 60%) :60 | #ef4343 | (not set, inherits dark) | #ef4343 |
| `status-info` | hsl(208, 100%, 57%) :61 | #2499ff | (not set, inherits dark) | #2499ff |
| `black` | hsl(0, 0%, 0%) :64 | #000000 | (not set, inherits dark) | #000000 |
| `white` | hsl(0, 0%, 100%) :65 | #ffffff | (not set, inherits dark) | #ffffff |
| `app-overlay-shade` | (not defined) | - | hsl(235, 15%, 95%) :25 | #f0f1f4 |

Notes on these values:

- Light does not set the status colors, `black` or `white`, so they keep the dark values.
- In light, `menu-hover` is `hsl(235,15%,20%)` (`#2b2d3b`, a dark slate) while `menu-ink` is `hsl(235,5%,20%)` (`#303136`). The web context menu paints its highlighted row with exactly this pair (`spacedriveapp/spacedrive-interface:packages/interface/src/contexts/WebContextMenuContext.tsx:149-155@5bb883a`). See Known gaps.
- In light, `menu-faint` stays `hsl(235,5%,80%)`, the same as dark, which is 1.57:1 against the light `menu` fill.
- `app-shade` is black in dark and a mid gray-blue (`#6c7093`) in light. It only feeds `shadow-app-shade/NN` tints.
- `raw-colors.cjs` (`@spacedrive/tokens@0.2.3:raw-colors.cjs:7-68`) is an older copy for the mobile app (`spacedriveapp/spacedrive-interface:apps/mobile/tailwind.config.js:1@5bb883a`). It disagrees with `theme.css` for `app-button` (23% vs 17%) and `app-hover` (21% vs 19%). The interface does not use it. Do not take values from it.

The full table for all seven themes is in Appendix A.

#### How the compiled CSS orders themes

`spacedriveapp/spacedrive-interface:apps/web/src/index.css:1-9@5bb883a` (and the identical `spacedriveapp/spacedrive-interface:apps/tauri/src/index.css:1-9@5bb883a`) import, in order: `tailwindcss`, `@spacedrive/tokens/theme` (the `@theme` block), `@spacedrive/tokens/css` (which re-imports `theme.css` and the empty `dark.css`, `@spacedrive/tokens@0.2.3:src/css/base.css:4-5`), then `light`, `midnight`, `noir`, `slate`, `nord`, `mocha`. Each theme file is a plain class selector with the same specificity, so if two theme classes were present at once the later import would win. `applyTheme` always removes all theme classes before adding one (`spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useTheme.ts:26-39@5bb883a`), so this never happens.

#### Layout modes and the surfaces they use

The shell root and the panels change tokens with the layout mode (`spacedriveapp/spacedrive-interface:packages/interface/src/ShellLayout.tsx:108-157@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:354-366@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/Inspector.tsx:76-88@5bb883a`):

| Part | `inset` (default) | `floating` |
|---|---|---|
| Window root | `bg-sidebar`, 1px transparent border, `rounded-[10px]` on Tauri only | `bg-app`, same border and radius |
| Workspace (content + inspector) | `bg-app`, 1px `border-app-line`, `rounded-2xl` (16px), margins 10px top, bottom, right; 10px left only when the sidebar is hidden | No box. Content sits on the root `bg-app`. |
| Sidebar panel | Outer `p-2` (8px). Inner fill `bg-sidebar`, no radius. | Outer `p-2`. Inner `rounded-2xl`, fill `bg-sidebar/65`; while Quick Preview or Size view is active, `bg-sidebar/80` plus `backdrop-blur-2xl` (40px). |
| Inspector panel | No outer padding. Fill `bg-app`, 1px `border-l border-app-line`, class `inspector-content-plane` which remaps every `--color-sidebar*` variable to the app equivalent (`spacedriveapp/spacedrive-interface:packages/interface/src/styles.css:4-14@5bb883a`). | Outer `p-2`. Inner `rounded-2xl`, `bg-sidebar/65`, or `bg-sidebar/80` + `backdrop-blur-2xl` while preview or Size view is active. |
| Top fade | A 128px (`h-32`) gradient from `app` to transparent across the top of the workspace, z-index 37, under the top bar (`spacedriveapp/spacedrive-interface:packages/interface/src/ShellLayout.tsx:157@5bb883a`). | Same. |

Geometry constants (`spacedriveapp/spacedrive-interface:packages/interface/src/contexts/ShellGeometryContext.tsx:4-6@5bb883a`): sidebar 220px, inspector 280px, toolbar 48px.

#### Typography

Font family:

- The rendered family is the platform UI font: `-apple-system, BlinkMacSystemFont, "Segoe UI", "Roboto", "Oxygen", "Ubuntu", "Cantarell", "Fira Sans", "Droid Sans", "Helvetica Neue", sans-serif` on `body` (`spacedriveapp/spacedrive-interface:apps/web/src/index.css:73-79@5bb883a`, `spacedriveapp/spacedrive-interface:apps/tauri/src/index.css:74-80@5bb883a`). On macOS that is SF Pro; on Windows Segoe UI; on Linux whichever of Roboto, Ubuntu or Cantarell is installed.
- `--font-sans: "Inter", system-ui, sans-serif` (`@spacedrive/tokens@0.2.3:src/css/theme.css:73`) reaches only `html` through Tailwind preflight (`--default-font-family: var(--font-sans)`, dist-css `html,:host`), and `body` overrides it. No `font-sans` class is used in the interface. Inter is not bundled or loaded (no `@font-face`, no fontsource import; searched `apps/web`, `apps/tauri`, `packages/interface`).
- `font-mono` resolves to `"JetBrains Mono", "Menlo", "Monaco", monospace` (`@spacedrive/tokens@0.2.3:src/css/theme.css:74`). JetBrains Mono is not bundled either, so macOS shows Menlo. 30 uses, mostly paths, hashes, versions, timecodes.
- The code viewer in Quick Preview uses its own stack `'Fira Code', 'Fira Mono', Menlo, Consolas, 'DejaVu Sans Mono', monospace` (`packages/interface/src/components/QuickPreview/one-dark.scss:38`, `packages/interface/src/components/QuickPreview/one-light.scss:37`).
- The Size view sets `fontFamily: 'system-ui, sans-serif'` inline on its SVG labels (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:1085@5bb883a`).
- Rendering: `-webkit-font-smoothing: antialiased`, `-moz-osx-font-smoothing: grayscale` (`spacedriveapp/spacedrive-interface:apps/web/src/index.css:78-79@5bb883a`). Root font size is the browser default 16px; nothing changes it.

Type scale as compiled (sizes from `@spacedrive/tokens@0.2.3:src/css/theme.css:76-88`; line heights are Tailwind defaults because the token file only overrides sizes, see dist-css `--text-sm--line-height:calc(1.25 / .875)`):

| Class | Font size | Line height | Uses in `packages/interface/src` |
|---|---|---|---|
| `text-[9px]` | 9px | inherited | 7 |
| `text-[10px]` | 10px | inherited | 62 |
| `text-[11px]` | 11px | inherited | 72 |
| `text-tiny` | 0.7rem = 11.2px | inherited (no `--text-tiny--line-height` exists) | 31 |
| `text-xs` | 0.75rem = 12px | 16px | 334 |
| `text-sm` | 0.8rem = 12.8px | 12.8 x 1.4286 = 18.29px | 266 |
| `text-[13px]` | 13px | inherited | 2 (plus the tab bar inside primitives) |
| `text-base` | 16px | 24px | 4 |
| `text-lg` | 18px | 28px | 22 |
| `text-xl` | 20px | 28px | 12 |
| `text-2xl` | 24px | 32px | 10 |
| `text-3xl` | 30px | 36px | 1 |
| `text-4xl` | 36px | 40px | 1 |
| `text-6xl` | 64px | 64px | 1 |
| `text-md` | not defined, emits nothing | - | 0 here, but used by primitives `Button` size `lg` (`@spacedrive/primitives@0.2.3:src/Button.tsx:41`) |

"Inherited" means the element keeps the computed line height of its parent. Most text without a size class sits under `html { line-height: 1.5 }` (dist-css `html,:host`), so an arbitrary `text-[11px]` line usually renders 11 x 1.5 = 16.5px unless a parent set a `text-*` class with its own ratio.

Font-size classes per surface (counts of class occurrences in string literals; my survey script, surfaces grouped by directory; `text-base` is left out of the last column):

| Surface (directory) | 9px | 10px | 11px | tiny | xs | 13px | sm | lg and larger |
|---|---|---|---|---|---|---|---|---|
| Sidebar (`components/Sidebar`) | 0 | 2 | 1 | 0 | 0 | 0 | 9 | 0 |
| Top bar (`TopBar`) | 0 | 0 | 0 | 0 | 1 | 0 | 2 | 0 |
| Explorer grid (`views/GridView`) | 0 | 2 | 0 | 0 | 1 | 0 | 2 | 1 |
| Explorer list (`views/ListView`) | 0 | 1 | 0 | 0 | 1 | 0 | 2 | 0 |
| Explorer column (`views/ColumnView`) | 0 | 0 | 0 | 0 | 0 | 0 | 2 | 0 |
| Explorer media (`views/MediaView`) | 0 | 1 | 0 | 0 | 1 | 0 | 2 | 3 |
| Explorer chrome (`routes/explorer` other) | 3 | 9 | 2 | 1 | 52 | 0 | 15 | 0 |
| Inspector (`components/Inspector`) | 2 | 16 | 6 | 0 | 31 | 0 | 6 | 1 |
| Quick Preview | 0 | 0 | 0 | 0 | 26 | 0 | 34 | 12 |
| Modals (`components/modals`) | 0 | 3 | 29 | 2 | 66 | 0 | 59 | 1 |
| Jobs (`components/JobManager`) | 1 | 6 | 2 | 0 | 17 | 2 | 6 | 1 |
| Settings (`Settings`, `routes/settings`) | 0 | 0 | 1 | 28 | 16 | 0 | 14 | 2 |
| Sources | 0 | 6 | 5 | 0 | 25 | 0 | 29 | 1 |
| Overview | 0 | 6 | 1 | 0 | 14 | 0 | 9 | 5 |

Reading of the table: chrome and lists are `text-sm` (12.8px) for primary labels and `text-xs` (12px) for secondary; inspector and badges go down to 10 and 11px; Settings uses `text-tiny` (11.2px) for descriptions (`spacedriveapp/spacedrive-interface:packages/interface/src/Settings/Layout.tsx:107@5bb883a`). Large sizes appear only in Quick Preview, Overview, empty states and the About page.

Weights (whole interface): `font-medium` (500) 230 uses, `font-semibold` (600) 56, `font-bold` (700) 26, `font-normal` (400) 5. Default body weight is 400. Weight values come from dist-css `--font-weight-*`.

Letter spacing and case:

- `tracking-wide` = 0.025em: every primitives `Button` (`@spacedrive/primitives@0.2.3:src/Button.tsx:33`), sidebar section headers (`spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/SidebarSection.tsx:33@5bb883a`), the library switcher group label (`spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/LibrarySwitcher.tsx:79@5bb883a`).
- `tracking-wider` = 0.05em: inspector section titles (`spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/primitives/Section.tsx:16@5bb883a`), 9 uses total.
- `tracking-tight` = -0.025em: Settings section titles (`spacedriveapp/spacedrive-interface:packages/interface/src/Settings/Layout.tsx:44@5bb883a`).
- `uppercase`: 18 uses, always on small header labels (10 to 12px, semibold).
- `tabular-nums` on list timecodes and counts (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/TableRow.tsx:224-227@5bb883a`).

Leading utilities: `leading-relaxed` (1.625) 17 uses, `leading-snug` (1.375) 12, `leading-tight` (1.25) 3, `leading-none` 2, `leading-6` 1.

#### Radii

| Class | Value | Uses | Typical owners |
|---|---|---|---|
| `rounded-sm` | 4px (`--radius-sm: .25rem`) | 3 | Select items, dialog close |
| `rounded` | 4px | 45 | Tooltips, small badges, section header buttons |
| `rounded-[3px]` | 3px | 2 | Column view thumbnails (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ColumnView/ColumnItem.tsx:63@5bb883a`) |
| `rounded-md` | 6px (`@spacedrive/tokens@0.2.3:src/css/theme.css:70`) | 135 | List row selection, column rows, menu items, grid name pill, inspector tab pills |
| `rounded-lg` | 8px (`@spacedrive/tokens@0.2.3:src/css/theme.css:69`) | 157 | Sidebar items, grid cards, menus, inputs, settings rows |
| `rounded-[10px]` | 10px | 1 | Tauri window root (`spacedriveapp/spacedrive-interface:packages/interface/src/ShellLayout.tsx:113@5bb883a`) |
| `rounded-xl` | 12px | 18 | Dialogs, settings cards, theme tiles, primitives `Button` default rounding |
| `rounded-2xl` | 16px | 7 | Inset workspace, floating sidebar and inspector panels, popovers |
| `rounded-full` | pill (dist-css emits `3.40282e38px`) | 134 | Top bar pills, circle buttons, tab bar, badges, switches |

`--radius-window: 10px` is defined but never used as a class. The Tauri window effect radius is 9 (`spacedriveapp/spacedrive-interface:apps/tauri/src-tauri/tauri.conf.json:29-33@5bb883a`) while the root div uses 10px.

Radius classes per surface (counts): Sidebar uses mostly `rounded-md` (7) and `rounded-lg` (2); Inspector `rounded-md` (15), `rounded-lg` (15), `rounded-full` (14); Quick Preview `rounded-md` (26), `rounded-full` (21); Modals `rounded-md` (36), `rounded-lg` (27); Settings `rounded-full` (14); Sources `rounded-lg` (22).

#### Spacing and sizes per surface

Spacing utilities use Tailwind's 4px step (`--spacing: .25rem`, dist-css). Values below are resolved.

| Surface | Container | Rows or items | Source |
|---|---|---|---|
| Sidebar | 220px wide; outer padding 8px; nav padding 10px, bottom 8px; Tauri adds 43px top padding for the traffic lights | Library switcher pill on top; scroll area starts 16px below, sections 16px apart, 32px bottom padding, bottom 40px fades out (`mask-fade-out`). Items 32px tall, 8px horizontal padding, 8px gap, 8px radius, 2px between items. Section header 24px tall, label 11px semibold uppercase. Footer 8px top padding, two 36px circle buttons, Activity count badge 16px tall at top-right offset -4px. | `spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:350-386, 623-668@5bb883a`; `spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/SidebarItem.tsx:84-106@5bb883a`; `spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/SidebarSection.tsx:24-52@5bb883a`; `spacedriveapp/spacedrive-interface:apps/tauri/src/index.css:61-72@5bb883a` |
| Top bar | 48px tall, absolutely positioned between sidebar and inspector, 12px side padding, 12px gap between the three sections, 8px gap inside a section; macOS Tauri adds 90px left padding when the sidebar is hidden | Pills and circle buttons 32px tall (`h-8`), full radius | `spacedriveapp/spacedrive-interface:packages/interface/src/TopBar/TopBar.tsx:13, 28-49@5bb883a`; `spacedriveapp/spacedrive-interface:packages/interface/src/TopBar/Section.tsx:65-67@5bb883a`; `@spacedrive/primitives@0.2.3:src/CircleButton.tsx:25-29` |
| Tab bar | 36px tall pill, 8px side margin, 4px padding, 4px gap, `bg-app-box/80`, `shadow-sm`, `backdrop-blur-sm` (8px). Hidden when one tab is open. | Tabs flex equally, label 13px with 24px side padding, 6px vertical padding; active tab has an `app-selected` pill; close button 20x20 at left 6px, only on the active tab. New-tab button 28px circle. | `@spacedrive/primitives@0.2.3:src/TabBar.tsx:17-28, 71-125`; `spacedriveapp/spacedrive-interface:packages/interface/src/components/TabManager/TabBar.tsx:68-77@5bb883a` |
| Content area | Starts 48px from the top (`pt-12`) under the top bar | - | `spacedriveapp/spacedrive-interface:packages/interface/src/ShellLayout.tsx:185-189@5bb883a` |
| Grid view | 12px padding; columns `minmax(gridSize, 1fr)`; gap `gapSize` from view settings | Card 4px padding, 8px gap, 8px radius. Thumbnail box 8px padding, 8px radius. Name 12.8px, 8px x 2px padding, 6px radius. Size 12px, 2px above. Tag dots row 4px above. | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/GridView.tsx:90-94@5bb883a`; `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:226-308@5bb883a` |
| List view | Header 32px; rows 36px; table padding 16px each side | Cells 8px side padding, 12.8px text; selection box inset 16px each side, 6px radius | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/useTable.tsx:22-25@5bb883a`; `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/ListView.tsx:174-199@5bb883a`; `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/TableRow.tsx:122-177@5bb883a` |
| Column view | Columns separated by 1px `app-line` | Rows: 12px x 6px padding, 8px side margin, 6px radius, 8px gap, 12.8px text; thumbnails clipped to 3px radius | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ColumnView/ColumnItem.tsx:54-66@5bb883a`; `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ColumnView/Column.tsx:163@5bb883a` |
| Inspector | 280px wide; floating adds 8px outer padding; content padding 10px, bottom 8px | Section: 12px between title and body, title 12px semibold uppercase 0.05em, 8px side padding, body rows 8px apart. Info row 12px text, 12px gap. Divider 1px at 50% line, 8px side inset. Tabs: 2px padding strip, 2px gap, 8px radius; each tab 8px padding with 16px icon. Pop-out footer 10px above, 8px top padding, 1px top border. | `spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/Inspector.tsx:76-121@5bb883a`; `spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/primitives/Section.tsx:13-20@5bb883a`; `spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/primitives/InfoRow.tsx:10-24@5bb883a`; `spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/primitives/Divider.tsx:7-12@5bb883a`; `spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/primitives/Tabs.tsx:24-73@5bb883a` |
| Web context menu | Min width 200px, 4px vertical padding, 8px radius, 1px `menu-line` border, `shadow-2xl`; opens 2px from the cursor, keeps 8px from screen edges | Items 4px side margin, 8px x 4px padding, 6px radius, 8px gap, 12.8px text, 16px bold icon, keybind 12px; separator 1px, 4px margins | `spacedriveapp/spacedrive-interface:packages/interface/src/contexts/WebContextMenuContext.tsx:81-171@5bb883a` |
| Dialog (primitives) | 300 to 400px wide by default (most app dialogs force 480, 520 or 600px), 12px radius, 1px `app-line` border, `bg-app-box`, 32px vertical margin | Header 12px padding, bold, `bg-app-input/60`, bottom border; body 20px padding; footer 12px padding, `bg-app-input/60`, top border, buttons 8px apart, right aligned | `@spacedrive/primitives@0.2.3:src/Dialog.tsx:324-401`; widths at `components/modals/*` `formClassName` |
| Tooltip (primitives) | Max 200px wide, 4px radius, 1px `app-line` border, `bg-app-box`, 8px x 4px padding, 12px text, margin 8px with 4px top | Keybind chips 18px tall, 6px radius, 10px text | `@spacedrive/primitives@0.2.3:src/Tooltip.tsx:7-22, 70-91` |
| Popover (primitives) | 16px radius, `bg-app-overlay`, 1px `app-line`, `shadow-2xl`, 12.8px text, 8px from the trigger | - | `@spacedrive/primitives@0.2.3:src/Popover.tsx:19-48` |
| Toast | Sonner viewport bottom-right, 32px from the edges, 356px wide, 14px between toasts, 3 visible; card 6px radius, 12px padding, `bg-app-dark-box/90` with 8px backdrop blur, 12.8px `ink-faint` text, title `font-medium ink` | Icon 16px filled | `@spacedrive/primitives@0.2.3:src/Toast.tsx:24-34, 125-160`; sonner 1.7.4 defaults `sonner@1.7.4+dfc90389513bb65c:dist/index.mjs` (`var pe=3,me="32px",...,Wt=4e3,he=356,be=14`) |
| Settings window | Left rail 192px (`w-48`), `bg-sidebar`, 1px right `sidebar-line`; 52px drag region on top; title 20px semibold | Nav items 32px, 8px radius, 12.8px text. Page content max 672px (`max-w-2xl`), 24px padding, sections 28px apart; cards 12px radius `bg-app-box` with 1px `app-line`; rows 16px x 14px padding, 1px dividers | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/settings/index.tsx:64-83, 188-204@5bb883a`; `spacedriveapp/spacedrive-interface:packages/interface/src/Settings/Layout.tsx:17-18, 41-48, 74-77, 103-107@5bb883a` |

#### Per-surface token map

The color each surface actually renders, after dead classes are removed. "inherits" means a dead class, so the value comes from the nearest ancestor; for anything under the shell root that is `sidebar-ink` (`spacedriveapp/spacedrive-interface:packages/interface/src/ShellLayout.tsx:111@5bb883a`).

| Surface | Background | Line / border | Text | Hover | Selected / active |
|---|---|---|---|---|---|
| Window root | `sidebar` (inset) or `app` (floating) | transparent 1px | `sidebar-ink` | - | - |
| Inset workspace | `app` | `app-line` | inherits `sidebar-ink` | - | - |
| Sidebar panel | `sidebar` (inset), `sidebar/65` (floating), `sidebar/80` + blur 40px (floating with preview) | - | items `sidebar-ink-dull`, muted `sidebar-ink-faint`, warning `status-warning` | `sidebar-box` fill, text `sidebar-ink`, icon opacity 0.7 to 1 | `sidebar-selected` fill, `sidebar-ink` text |
| Sidebar section header | none | - | `sidebar-ink-faint` | text `sidebar-ink-dull` (collapsible only) | - |
| Top bar pills and circle buttons | `app-overlay/80` + blur 24px | `app-line/50` | circle button icon inherits (`text-sidebar-inkDull` is dead) | `app-box` fill | variant `active`: `app-overlay` fill; `accent`: `accent/20` fill, `accent/30` border, `accent` icon |
| Tab bar | `app-box/80` + blur 8px, `shadow-sm` | - | `ink-dull` | `app-hover/50` fill, `ink` text | `app-selected` pill + `shadow-sm`, `ink` text |
| Grid item | transparent | - | name `ink`, size `ink-dull`, tag overflow `ink-faint` | none (no hover style) | thumbnail box `app-box`, name pill `accent` with `white` text; folder drop target `accent/10` |
| List header | `app/90` + blur 16px | bottom `app-line` | `ink-dull`, sorted column `ink`, caret `ink-faint` | text `ink` | - |
| List row | transparent (the intended zebra `bg-app-darkBox/50` is dead) | transparent 1px | name `ink`, other cells `ink-dull` | none | `accent/10` fill, 1px `accent` border, adjacent selected rows merge with an `accent/20` hairline |
| Column row | transparent | column divider `app-line` | `ink` | none | `accent` fill, `white` text; keyboard focus without selection: 2px `accent/50` ring |
| Inspector (floating) | `sidebar/65` (or `/80` + blur) | `sidebar-line` | labels inherit `sidebar-ink` (dead `text-sidebar-inkDull`), values `sidebar-ink` | pop-out button `sidebar-selected` | tab pill `sidebar-selected/60` |
| Inspector (inset) | `app` | left `app-line`; sidebar tokens remapped to app tokens | labels inherit, values `ink` (remapped) | `app-selected` (remapped) | tab pill `app-selected/60` |
| Web context menu | `menu` | `menu-line` | `menu-ink`, dull `menu-faint`, danger `status-error`, keybind `menu-faint` | `menu-hover` fill | - |
| Top bar overflow menu | `app` | `app-line` | `menu-ink` | `app-hover/50` | - |
| Library switcher dropdown | `menu/95` + blur 16px, `shadow-xl` tinted `menu-shade/30` | `menu-line` | `menu-ink` | `accent` fill, `white` text (focus) | - |
| Dialog | `app-box`; header and footer `app-input/60`; scrim `app/50` | `app-line` | `ink`, description `ink-dull` | buttons per Button variant | - |
| Tooltip | `app-box` | `app-line` | `ink` | - | - |
| Popover | `app-overlay` | `app-line` | `ink` | - | - |
| Toast | `app-dark-box/90` + blur 8px | `app-line` | body `ink-faint`, title `ink`; type icons inherit (green, red, yellow classes are dead) | close `ink` | - |
| Quick Preview | `black/90`, `black/95` for images, `black` for video, animated gradient for audio | - | `white/90` filename, `white/70` controls, `white/50` hints | `white/10` fill | - |
| Settings window | rail `sidebar`, page `app`; About page `black` on both | rail `sidebar-line` | nav `sidebar-ink-dull`, labels `ink`, descriptions `ink-faint` | `sidebar-box` | `sidebar-selected` |

#### Primitives (`@spacedrive/primitives` 0.2.3)

Only the components the interface imports are listed, with how often (my import survey across `packages/interface/src`): Button 27 files, CircleButton 25, toast 25, Dialog and dialogManager 16, Input 15, Switch 11, Popover 7, Select 6, Label 5, Tooltip 3, SelectPill 2, CircleButtonGroup 2, SearchBar 2, and one each of Slider, PasswordInput, ProgressBar, DropdownMenu, TabBar, OptionList, ToggleGroup, RadixCheckbox, ShinyButton, ContextMenu (type only).

There is no `tailwind-merge` in the path. When a caller's `className` conflicts with a variant class, the winner is whichever utility Tailwind emits later in the stylesheet, not the order in the class string. Primitives work around this with `!important` (`!rounded-none` in `@spacedrive/primitives@0.2.3:src/CircleButtonGroup.tsx:32`).

Button (`@spacedrive/primitives@0.2.3:src/Button.tsx:31-95`):

```ts
"inline-flex cursor-default items-center justify-center gap-1.5 border font-medium tracking-wide outline-none transition-colors duration-100",
"disabled:pointer-events-none disabled:cursor-not-allowed disabled:opacity-70",
"cursor-pointer ring-offset-app-box focus-visible:ring-2 focus-visible:ring-accent focus-visible:ring-offset-2",
```

- Always a 1px border, weight 500, letter spacing 0.025em, 6px gap, 100ms color transition. `cursor-pointer` wins over `cursor-default` because it is emitted later (dist-css order `.cursor-default` then `.cursor-pointer`).
- Sizes: `icon` padding 4px; `lg` 12px x 6px, `text-md` (undefined, so no size change); `md` 10px x 6px, 12.8px; `sm` (default) 8px x 2px, 12.8px; `xs` 6px x 2px, 12px, weight 400. Resulting heights with the border: about 24px for `sm`, 32px for `md`.
- Rounding: `both` (default) 12px; `left` and `right` 6px on one side; `full` pill; `none`.
- Variants: `default` transparent, border `app-line/80`, hover `app-hover` fill and full `app-line` border, active `app-selected`. `gray` fill `app-button`, border `app-line/50`, hover `app-hover`, focus `app-selected` plus 1px `accent` ring, text `ink`. `accent` fill and border `accent`, white text, `shadow-md` tinted `app-shade/10`, hover `brightness(1.1)`. `subtle` transparent border, hover border `app-line/50`. `outline` border `sidebar-line/60`. `dotted` dashed `sidebar-line/70`, 12px `ink-faint`. `colored` white text, `shadow-sm`, no fill (callers add `bg-red-500`, which is dead, see Known gaps). `bare` nothing.
- Focus: 2px `accent` ring with 2px offset in `app-box`, keyboard focus only.
- Disabled or `loading`: opacity 0.7, no pointer events.

CircleButton (`@spacedrive/primitives@0.2.3:src/CircleButton.tsx:7-36, 81-82`): circle with 1px `app-line/50` border, `backdrop-blur-xl` (24px), `active:scale-95`, transitions background, border, color and transform at 150ms. Sizes `sm` 28px, `md` 32px (default), `lg` 36px. Icon 18px, Phosphor `bold`. With children it grows to auto width, 12px side padding, 8px gap, label 12px medium. Variants as in the token map above.

CircleButtonGroup (`@spacedrive/primitives@0.2.3:src/CircleButtonGroup.tsx:15-43`): 32px pill, `app-overlay/80`, `app-line/50` border, blur 24px; children lose their own border, radius, blur and fill; hover `app-box`; 1px x 20px separators in `sidebar-line/30`.

SearchBar (`@spacedrive/primitives@0.2.3:src/SearchBar.tsx:45-76`): 32px pill, 12px side padding, 8px gap, `app-overlay/80`, `app-line/30` border, blur 24px, hover `app-box`, focus-within `sidebar-box/30`; 18px `ink-faint` magnifier; input 12px medium `sidebar-ink`; clear button 12px X.

SelectPill (`@spacedrive/primitives@0.2.3:src/SelectPill.tsx:8-37`): pill with 1px border, weight 500. Sizes `sm` 28px, 11px text; `md` 32px, 12px (default); `lg` 36px, 12.8px. Variants `default` (`app-overlay/80`, `app-line/50`, `ink-dull`, hover `app-box` + `ink`), `sidebar` (`sidebar-box/20`, `sidebar-line/30`, blur 24px, hover `sidebar-box/30`; its `text-sidebar-inkDull` is dead), `ghost`. 12px bold caret.

Input (`@spacedrive/primitives@0.2.3:src/Input.tsx:28-63, 114-121`): heights `xs` 25, `sm` 30, `md` 36 (default), `lg` 42, `xl` 48px; 8px radius; 1px `app-line`; fill `app-input/50`; 12.8px `ink`; placeholder `ink-faint`; focus-within 2px `accent` ring; error border `red-500` (dead). Input text has 12px side padding. Icons 18px. `variant="transparent"` drops border, fill and ring; inline rename uses it at `xs` with 4px x 2px padding, centered (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/InlineNameEdit.tsx:88-104@5bb883a`). Input stops key event propagation on every keydown (`@spacedrive/primitives@0.2.3:src/Input.tsx:122-124`).

Label (`@spacedrive/primitives@0.2.3:src/Input.tsx:180-190`): 12.8px bold.

Switch (`@spacedrive/primitives@0.2.3:src/Switch.tsx:13-51`): track `app-line`, checked `accent`, 4px padding, full radius, 150ms transition, focus 1px `accent` ring offset 2px. Sizes `sm` 34x20 thumb 12 travel 14; `md` 47x25 thumb 19 travel 20 (default); `lg` 55x30 thumb 24 travel 23. Thumb white with `shadow-sm` tinted `app-shade/40`.

Slider (`@spacedrive/primitives@0.2.3:src/Slider.tsx:6-22`): 24px row, 8px track `app-slider`, range `accent`, 20px `accent` thumb with `shadow-lg` `black/20`, focus 4px `accent/30` ring.

Select (`@spacedrive/primitives@0.2.3:src/Select.tsx:26-120`): trigger `sm` (default) 25px with 12px text, `md` 34px, `lg` 38px; 6px radius, `app-input` fill, `app-line` border, `shadow-sm`, 12px left and 10px right padding; a 24x24 double-chevron icon in `ink-dull` (no size class, so it renders at its SVG size). Content `app-box`, `app-line`, 6px radius, `shadow-2xl` tinted `app-shade/20`, 4px inner padding. Options 24px tall, 24px left padding for the check, 4px radius, 12.8px `ink`; highlighted `accent` fill and white text; 16px check.

DropdownMenu content (`@spacedrive/primitives@0.2.3:src/DropdownMenu.tsx:15-57`): 6px radius, 4px padding, `menu/95`, `menu-line`, blur 16px, `shadow-xl` tinted `menu-shade/30`, enters with fade and zoom from 95% over 150ms. Items 8px x 6px, 4px radius, focus `accent` fill white text.

Popover, Tooltip, Dialog, Toast, TabBar: dimensions in the spacing table. OptionList (`@spacedrive/primitives@0.2.3:src/OptionList.tsx:8-18`): rows 8px radius, selected `app-selected`, hover `app-hover`. ToggleGroup (`@spacedrive/primitives@0.2.3:src/ToggleGroup.tsx:25-54`): 6px radius `app-box` strip with `app-line` border, 4px padding; items 12.8px medium, `ink-dull`, on-state fill `app`. ProgressBar (`@spacedrive/primitives@0.2.3:src/ProgressBar.tsx:28-42`): 4px track `app-button`, fill `accent`, width transition 500ms ease-in-out. Loader (`@spacedrive/primitives@0.2.3:src/Loader.tsx:4-13`): `react-loading-icons` Puff, 28px, stroke `#2599FF` hardcoded.

#### Shadows

Tailwind v4 defaults (dist-css): `shadow-sm` `0 1px 3px 0 #0000001a, 0 1px 2px -1px #0000001a`; `shadow-md` `0 4px 6px -1px #0000001a, 0 2px 4px -2px #0000001a`; `shadow-lg` `0 10px 15px -3px #0000001a, 0 4px 6px -4px #0000001a`; `shadow-xl` `0 20px 25px -5px #0000001a, 0 8px 10px -6px #0000001a`; `shadow-2xl` `0 25px 50px -12px #00000040`. A `shadow-<token>/NN` class replaces the shadow color with that token at that alpha.

Uses: `shadow-lg` 20 (tooltips in inspector tabs, toasts, floating bars), `shadow-2xl` 12 (context menu, overflow menu, popovers, select content), `shadow-md` 2, `shadow-sm` 1, `shadow-xl` 1. The sidebar, inspector and workspace panels have no shadow in either layout mode. Grid and list items have no shadow.

#### Blur, translucency and window vibrancy

- Backdrop blur values: `backdrop-blur` and `-sm` 8px, `-lg` 16px, `-xl` 24px, `-2xl` 40px (dist-css `--blur-*`). Uses: `-xl` 19 (top bar pills, circle buttons, Quick Preview overlay), `-sm` 13, `-lg` 6 (list header, menus, overlays), `-2xl` 2 (sidebar and inspector while preview is active).
- `top-bar-blur` utility (`saturate(120%) blur(18px)`) is defined (`spacedriveapp/spacedrive-interface:apps/web/src/index.css:28-31@5bb883a`) but unused; it is absent from dist-css.
- The desktop window is created `transparent: true` with macOS window effect `sidebar`, state `followsWindowActiveState`, radius 9 (`spacedriveapp/spacedrive-interface:apps/tauri/src-tauri/tauri.conf.json:23-33@5bb883a`). Because the shell root paints an opaque `bg-sidebar` or `bg-app` over the whole window (`spacedriveapp/spacedrive-interface:packages/interface/src/ShellLayout.tsx:110-113@5bb883a`), the native vibrancy is not visible through the UI. Translucent panels (`bg-sidebar/65`) blend with the root color, not the desktop.
- On Windows the title bar and window border are forced to `#1E1E1E` through DWM (`spacedriveapp/spacedrive-interface:apps/tauri/src-tauri/src/windows.rs:577-588@5bb883a`).

#### Borders and dividers

- All borders are 1px. Preflight sets `border: 0 solid` with no color (dist-css `*,:after,:before,::backdrop`), so a `border` class without a valid color class draws in `currentColor`.
- Lines: `app-line` is the universal content line (dialogs, cards, list header, column divider, inset workspace edge). `sidebar-line` is used in the sidebar, settings rail, and inspector footers. `menu-line` is both the menu border and the separator fill. Partial-alpha lines are common: `app-line/50` (pills), `app-line/30`, `sidebar-line/50` (inspector divider).
- `app-divider` and `sidebar-divider` exist but are effectively unused.

#### Scrollbars

All scrollbars are hidden in every scroll container: `*::-webkit-scrollbar { display: none }` and `* { scrollbar-width: none; -ms-overflow-style: none }` (`spacedriveapp/spacedrive-interface:packages/interface/src/styles.css:29-37@5bb883a`). There is no custom overlay scrollbar anywhere. `html, body` also set `overflow: hidden; overscroll-behavior: none` to stop macOS rubber-banding (`spacedriveapp/spacedrive-interface:packages/interface/src/styles.css:16-21@5bb883a`).

#### Focus rings

- Sidebar items and footer buttons: 2px ring `accent/70`, keyboard focus only, no offset (`spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/SidebarItem.tsx:86@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:644, 666@5bb883a`).
- Buttons: 2px `accent` ring with 2px `app-box` offset on keyboard focus (`@spacedrive/primitives@0.2.3:src/Button.tsx:35`).
- Inputs: 2px `accent` ring while any child has focus (`@spacedrive/primitives@0.2.3:src/Input.tsx:39`).
- Switch, gray and accent Buttons, Select trigger: 1px `accent` ring on any focus with 2px offset in `app-selected`.
- Column view keyboard cursor: 2px `accent/50` ring when the focused row is not selected (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ColumnView/ColumnItem.tsx:59@5bb883a`). Grid cards and list rows show no focus ring; the grid card ignores its `focused` prop (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:44@5bb883a`).
- Rings are box-shadows (dist-css `.focus-visible\:ring-2:focus-visible`), so they do not take layout space and follow the border radius.
- `@tailwindcss/forms` styles bare `<input>`, `<select>` and `<textarea>` elements with a white fill, `#6a7282` border, 8px x 12px padding, 16px text, and a blue focus ring (dist-css `[type=text],input:where(:not([type]))...`). Primitives override all of this; any raw input without classes would show it.

#### Selection rectangle

Grid and list views draw the rubber-band rectangle with `react-selecto` defaults: 1px solid `#4af` border and `rgba(68, 170, 255, 0.5)` fill, z-index 100 (`selecto@1.26.3:dist/selecto.cjs.js:284`). It ignores the theme tokens. The behavior pages ([keyboard.md](keyboard.md) and the pages it links) covers its behavior.

#### Cursor rules

- Default arrow almost everywhere. The shell root is `select-none` (`spacedriveapp/spacedrive-interface:packages/interface/src/ShellLayout.tsx:111@5bb883a`), so no text selection outside inputs and tooltips (`select-text` in `@spacedrive/primitives@0.2.3:src/Tooltip.tsx:76`).
- `cursor-pointer` (45 uses): primitives Buttons, web context menu items (`spacedriveapp/spacedrive-interface:packages/interface/src/contexts/WebContextMenuContext.tsx:155@5bb883a`), overflow menu items, Select options, list column headers, view settings toggles.
- Sidebar items, tabs, grid cards, list rows and column rows set no cursor, so they show the arrow, as in Finder. Column rows say so explicitly with `cursor-default` (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ColumnView/ColumnItem.tsx:55@5bb883a`).
- `cursor-text` on the path bar when not editing (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:864@5bb883a`).
- `cursor-not-allowed` on disabled sidebar items (opacity 0.4) and disabled menu items (opacity 0.5).
- `cursor-col-resize` on list column resize handles, `cursor-copy` on the Settings version label.

#### Z-order of the shell

From `spacedriveapp/spacedrive-interface:packages/interface/src/ShellLayout.tsx@5bb883a` and the primitives:

| Layer | z-index | Source |
|---|---|---|
| Size view portal host | 35 | `spacedriveapp/spacedrive-interface:packages/interface/src/ShellLayout.tsx:155@5bb883a` |
| Top fade gradient | 37 | `spacedriveapp/spacedrive-interface:packages/interface/src/ShellLayout.tsx:157@5bb883a` |
| Route content | 38 (30 in Size view) | `spacedriveapp/spacedrive-interface:packages/interface/src/ShellLayout.tsx:186-189@5bb883a` |
| Quick Preview portal host | 40 | `spacedriveapp/spacedrive-interface:packages/interface/src/ShellLayout.tsx:149-152@5bb883a` |
| Size view tab bar | 45 | `spacedriveapp/spacedrive-interface:packages/interface/src/ShellLayout.tsx:173@5bb883a` |
| Sidebar nav, inspector content | 51 | `spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:370@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/Inspector.tsx:97@5bb883a` |
| Top bar | 60 | `spacedriveapp/spacedrive-interface:packages/interface/src/TopBar/TopBar.tsx:35@5bb883a` |
| Sidebar and inspector panels | 65 | `spacedriveapp/spacedrive-interface:packages/interface/src/ShellLayout.tsx:127, 216@5bb883a` |
| Menus, Select content | 100 | `spacedriveapp/spacedrive-interface:packages/interface/src/contexts/WebContextMenuContext.tsx:82@5bb883a`, `@spacedrive/primitives@0.2.3:src/Select.tsx:88` |
| Tooltips | 101 | `@spacedrive/primitives@0.2.3:src/Tooltip.tsx:76` |
| Dialog scrim, dialog | 102, 103 | `@spacedrive/primitives@0.2.3:src/Dialog.tsx:325, 332` |
| Popovers, daemon overlays | 9999 | `@spacedrive/primitives@0.2.3:src/Popover.tsx:29`, `spacedriveapp/spacedrive-interface:packages/interface/src/components/overlays/DaemonStartupOverlay.tsx:42@5bb883a` |

#### Motion

CSS transitions (Tailwind defaults, dist-css `--default-transition-duration:.15s`, `--default-transition-timing-function:cubic-bezier(.4,0,.2,1)`):

- `transition-colors` (133 uses) animates color, background, border, outline, decoration, fill and stroke over 150ms with `cubic-bezier(0.4, 0, 0.2, 1)`. This is every hover in the sidebar, menus, pills and buttons. Primitives Button shortens it to 100ms.
- `transition-all` (32 uses), for example the grid card wrapper (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:227@5bb883a`). Selection changes on grid cards are not animated because the selected fills sit on inner elements without transitions (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:237-270@5bb883a`). Column rows opt out with `transition-none` (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ColumnView/ColumnItem.tsx:55@5bb883a`).
- Durations used explicitly: 100, 150, 200, 300, 500ms. Settings window background and rail fade 500ms when entering or leaving About (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/settings/index.tsx:189-204@5bb883a`).
- Keyframes: `spin` 1s linear (19 uses, for example the Activity button icon while jobs run, `spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:645-646@5bb883a`), `pulse` 2s (12, loading text), `barber-pole` 1s linear (`spacedriveapp/spacedrive-interface:packages/interface/src/styles.css:98-105@5bb883a`), `shimmer` (`spacedriveapp/spacedrive-interface:packages/interface/src/styles.css:107-114@5bb883a`), `audio-gradient-shift` 15s (`spacedriveapp/spacedrive-interface:packages/interface/src/styles.css:86-96@5bb883a`).
- `tailwindcss-animate` `animate-in` / `animate-out`: 150ms; `fade-in-0` from opacity 0, `zoom-in-95` from scale 0.95, `slide-in-from-top-2` from -8px (dist-css `.animate-in`). Used by the primitives DropdownMenu (library switcher), `TooltipContent`, `SelectContent`, `DialogContent` (all but DropdownMenu unused by the app).

framer-motion (`framer-motion` 12 for the interface, 11 inside primitives). The shared curve is `ease: [0.25, 1, 0.5, 1]` (an ease-out quart):

| What | Animation | Source |
|---|---|---|
| Sidebar show and hide | `x` from -220 to 0 and `width` 0 to 220, 300ms, `[0.25,1,0.5,1]`; `AnimatePresence mode="popLayout"`, no animation on first mount | `spacedriveapp/spacedrive-interface:packages/interface/src/ShellLayout.tsx:117-128@5bb883a` |
| Inspector show and hide | `width` 0 to 280, 300ms, same curve | `spacedriveapp/spacedrive-interface:packages/interface/src/ShellLayout.tsx:206-216@5bb883a` |
| Size view tab bar and Quick Preview content insets when the sidebar or inspector toggles | CSS `transition: padding 0.3s ease-out` | `spacedriveapp/spacedrive-interface:packages/interface/src/ShellLayout.tsx:178@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/QuickPreviewFullscreen.tsx:236@5bb883a` |
| Tab bar active pill | shared layout animation (`layoutId="activeTab"`), spring stiffness 500, damping 35 | `@spacedrive/primitives@0.2.3:src/TabBar.tsx:87-97` |
| Inspector tab pill | shared layout, 200ms, `[0.25,1,0.5,1]` | `spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/primitives/Tabs.tsx:45-50@5bb883a` |
| Inspector tab content | fade in and slide up 10px, exit fade and slide up -10px, 150ms | `spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/primitives/TabContent.tsx:14@5bb883a` |
| Inspector tab hover label | fade in and slide from -5px after a 300ms delay | `spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/primitives/Tabs.tsx:64-73@5bb883a` |
| Quick Preview (fullscreen, the one the controller renders) | opacity 0 to 1, 200ms, `AnimatePresence mode="wait"` | `spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/QuickPreviewFullscreen.tsx:167-173@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/Controller.tsx:60@5bb883a` |
| Path bar width | animates to the measured width, 200ms, same curve | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:854-856@5bb883a` |
| Expandable search | width 32 to 256px, 200ms; icon and input cross-fade 150ms | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/ExpandableSearchButton.tsx:67-92@5bb883a` |
| Sort, view mode and view settings menus | fade and slide from -10px, 150ms | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/SortMenu.tsx:130-135@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/ViewModeMenu.tsx:188-193@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/ViewSettings.tsx:288-293@5bb883a` |
| View settings toggle knobs | `x` 0 to 16, 200ms | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/ViewSettings.tsx:144-149, 187-192, 222-225@5bb883a` |
| Tag assignment bar | slide up from 100px with fade, 200ms | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/TagAssignmentMode.tsx:97-101@5bb883a` |
| Job and sync popovers | height animates to content, 200ms | `spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/JobManagerPopover.tsx:126@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/components/SyncMonitor/SyncMonitorPopover.tsx:138@5bb883a` |
| Daemon startup overlay | fade 600ms ease-in-out; logo scale 0.8 to 1 | `spacedriveapp/spacedrive-interface:packages/interface/src/components/overlays/DaemonStartupOverlay.tsx:34-74@5bb883a` |

react-spring (dialogs only): the primitives `Dialog` animates opacity 0 to 1 and `translateY(20px)` to 0, origin bottom, with config `mass 0.4, tension 200, friction 10` (`@spacedrive/primitives@0.2.3:src/Dialog.tsx:216-225`). Damping ratio is 10 / (2 x sqrt(200 x 0.4)) = 0.56, so the dialog overshoots slightly upward before settling. The scrim fades with the same opacity value.

Not animated: web context menus (`spacedriveapp/spacedrive-interface:packages/interface/src/contexts/WebContextMenuContext.tsx:81-86@5bb883a`, no animation classes), the overflow menu, primitives `Tooltip` (`@spacedrive/primitives@0.2.3:src/Tooltip.tsx:70-80`), primitives `Popover`, primitives `Select`, grid/list/column selection changes, hover on list rows (there is none).

Toasts animate with Sonner's own injected CSS (slide in from the bottom and stack); the primitives only style the card.

#### Dead color classes and what they render

Because `--color-*: initial` removes Tailwind's palette (`@spacedrive/tokens@0.2.3:src/css/theme.css:3`), these classes generate no rule. I checked each distinct class against dist-css. My scan flagged 98 strings; five are valid classes (`ring-offset-app-box`, `border-l-transparent`, `border-r-transparent`, `border-t-white/20`, `bg-clip-padding`) and 14 are not classes at all (MapLibre style keys in `spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/LocationMap.tsx@5bb883a`, SVG attributes, a comment word). The remaining 79 classes (308 uses) are absent from dist-css. The scan script and its output live at `~/.capy/work/study/scripts/badcolors.py` and `badcolors.txt`.

Rendering rule for GPUI: a dead text color means the element inherits its parent's text color; a dead background, border color, ring color or gradient stop means no fill, a `currentColor` border, no ring color change, or no gradient.

| Dead class (uses) | Where | What renders today |
|---|---|---|
| `text-sidebar-inkDull` (74), `text-sidebar-inkDull/70`, `bg-sidebar-inkDull/40` | Inspector info-row labels (`spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/primitives/InfoRow.tsx:18@5bb883a`), inspector empty state (`spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/Inspector.tsx:130@5bb883a`), pop-out icon (`spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/Inspector.tsx:116@5bb883a`), Activity feed, circle buttons (`@spacedrive/primitives@0.2.3:src/CircleButton.tsx:19`), sidebar SelectPill (`@spacedrive/primitives@0.2.3:src/SelectPill.tsx:18`), SearchBar clear icon (`@spacedrive/primitives@0.2.3:src/SearchBar.tsx:76`) | Inherits, almost always `sidebar-ink` from the shell root (`spacedriveapp/spacedrive-interface:packages/interface/src/ShellLayout.tsx:111@5bb883a`). Inspector labels and values render at the same brightness. Top bar circle-button icons render at full `sidebar-ink`, and their `hover:text-sidebar-ink` produces no visible change. |
| `text-sidebar-inkFaint` (9), `placeholder:text-sidebar-inkFaint` | Inspector section titles (`spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/primitives/Section.tsx:16@5bb883a`), path bar (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:904@5bb883a`), view settings (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/ViewSettings.tsx:156@5bb883a`), tag mode (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/TagAssignmentMode.tsx:163@5bb883a`), SearchBar placeholder (`@spacedrive/primitives@0.2.3:src/SearchBar.tsx:64`) | Inherits. Inspector section titles render at full `sidebar-ink`, not faint. |
| `bg-app-darkBox/50` | List view zebra stripe (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/TableRow.tsx:133@5bb883a`) | No stripe. Every list row is transparent when not selected. |
| `bg-app-darkBox` (12), `bg-app-darkBox/95` | Error boundary, job speed graph, copy renderer, thumbstrip scrubber (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/ThumbstripScrubber.tsx:143@5bb883a`) | No fill. |
| `text-red-500` (29), `text-red-400` (19) | Job errors, copy errors, Quick Preview load errors (`spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/QuickPreviewFullscreen.tsx:180@5bb883a`), settings errors | Inherits, so error text is not red. |
| `bg-red-500`, `bg-green-500`, `bg-yellow-500`, `bg-gray-500` | Status dots (`spacedriveapp/spacedrive-interface:packages/interface/src/components/SyncMonitor/SyncMonitorPopover.tsx:108-114@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/components/overlays/DaemonDisconnectedOverlay.tsx:86-104@5bb883a`), view mode swatches (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/ViewModeMenu.tsx:39-74@5bb883a`), size circles | No fill, the dot is invisible. `bg-accent` dots in the same switch do render. |
| `bg-red-500/10 text-red-500`, `bg-yellow-500/10 text-yellow-500` | Job status chips (`spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/JobsScreen/JobRow.tsx:146-148@5bb883a`) | Failed and paused chips have no fill and inherited text; running (`accent`) and completed (`app-line/30`) chips render. |
| `border-red-500 bg-red-500` on Button `colored` | Dialog danger buttons (`@spacedrive/primitives@0.2.3:src/Dialog.tsx:233-235, 287-288`), used by Delete (`spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/DeleteModal.tsx:154@5bb883a`), Connected Apps revoke (`spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ConnectedAppsSettings.tsx:372@5bb883a`), Add to Library risk (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/AddToLibraryModal.tsx:474@5bb883a`) | Transparent button, white text, 1px border in `currentColor` (white), `shadow-sm`. Readable in dark; white on near-white in light. |
| `ring-red-500`, `bg-red-500`, `bg-amber-500` | Drop validation badge on grid folders (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:199-209@5bb883a`) | Error ring has no color change from the default ring color; the badge has no fill, so 10px white text floats on the thumbnail. |
| `from-*-500 to-*-500` gradients | Overview hero stats and content bars (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/HeroStats.tsx:140-248@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/ContentBreakdown.tsx:31-66@5bb883a`) | No gradient. The bars are empty. |
| `text-gray-350` | Input icons (`@spacedrive/primitives@0.2.3:src/Input.tsx:109`) | Inherits. |
| `border-red-500`, `focus-within:ring-red-400/30` | Input `error` variant (`@spacedrive/primitives@0.2.3:src/Input.tsx:53-55`) | No red border; the normal `app-line` border stays. |
| `text-green-500`, `text-red-500`, `text-yellow-500` | Toast type icons (`@spacedrive/primitives@0.2.3:src/Toast.tsx:131-135`) | Inherit `ink-faint` from the toast card. |
| `hover:bg-opacity-90`, `text-md` | Button `colored` hover, Button `lg` size (`@spacedrive/primitives@0.2.3:src/Button.tsx:41, 69`) | Not Tailwind v4 utilities; nothing. |
| `border-gray-300`, `bg-white` (Checkbox), `border-gray-300/10` | Checkbox (`@spacedrive/primitives@0.2.3:src/Checkbox.tsx:11, 47`) | `bg-white` renders; gray borders do not. |
| `text-gray-*`, `bg-gray-*`, `border-gray-*` | Demo window (`spacedriveapp/spacedrive-interface:packages/interface/src/windows/DemoWindow.tsx@5bb883a`), floating controls | Inherits or nothing. Prototype windows. |

### Behavior

Theme selection and application:

1. The theme preference lives in the daemon app config, `preferences.theme`, a free string. Values the UI writes: `system`, `light`, `dark`, `midnight`, `noir`, `slate`, `nord`, `mocha` (`spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/AppearanceSettings.tsx:26-35@5bb883a`). The daemon lowercases it on save (`core/src/ops/config/app/update.rs:249-253@723724b`). Default when unset is `system` (`spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useTheme.ts:61@5bb883a`).
2. `applyTheme(theme)` resolves `system` with `matchMedia('(prefers-color-scheme: dark)')` to `dark` or `light`, removes all six theme classes from `<html>`, and adds the mapped class: `light` to `vanilla-theme`, `dark` to nothing, others to `<name>-theme` (`spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useTheme.ts:4-40@5bb883a`). An unknown value maps to no class, which renders dark.
3. `useTheme()` is mounted once by `ThemeApplier` inside the main shell (`spacedriveapp/spacedrive-interface:packages/interface/src/Shell.tsx:32-35, 104@5bb883a`). It applies the theme whenever `config.app.get` returns a new `preferences.theme` (`spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useTheme.ts:59-63@5bb883a`).
4. It subscribes to daemon events filtered to `ConfigChanged`. On an event with `field === "theme"` it refetches the config and applies the new value (`spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useTheme.ts:65-107@5bb883a`). This is how a change made in the separate Settings window reaches the main window.
5. While the preference is `system`, it listens for `prefers-color-scheme` changes and re-applies dark or light live (`spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useTheme.ts:109-125@5bb883a`).
6. In Settings > Appearance, clicking a theme tile calls `applyTheme` immediately in that window, then saves with `config.app.update { theme }` (`spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/AppearanceSettings.tsx:70-73@5bb883a`). There is no confirm step and no preview mode.
7. Before the config query resolves there is no theme class, so every window paints dark first. There is no local cache of the theme.
8. `useIsLightTheme()` reports whether `<html>` has `vanilla-theme`, via a `MutationObserver` on the class attribute (`spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useTheme.ts:42-53@5bb883a`). Only the sidebar uses it, to pick light or dark source icons (`spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:202, 500@5bb883a`; `spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/sourceIcon.ts:39-42@5bb883a`). The other five dark variants count as dark.
9. The `dark:` Tailwind variant is declared as `.dark` ancestor (`spacedriveapp/spacedrive-interface:apps/web/src/index.css:26@5bb883a`), but nothing ever adds `.dark`, and no interface code uses `dark:`. GPUI needs no equivalent.

Layout mode:

1. Stored per client in `localStorage["spacedrive-shell-layout"]`, values `inset` or `floating`; anything else reads as `inset` (`spacedriveapp/spacedrive-interface:packages/interface/src/stores/shellLayoutStore.ts:5-19@5bb883a`).
2. Changing it in Settings > Appearance writes the key and notifies listeners; other windows of the same origin pick it up through the `storage` event (`spacedriveapp/spacedrive-interface:packages/interface/src/stores/shellLayoutStore.ts:27-56@5bb883a`). It is not synced through the daemon.
3. The root element carries `data-shell-layout="inset|floating"` (`spacedriveapp/spacedrive-interface:packages/interface/src/ShellLayout.tsx:109@5bb883a`).

State-driven visual switches:

1. When Quick Preview is open or the Size view is active, floating sidebar and inspector panels switch from `sidebar/65` to `sidebar/80` with a 40px backdrop blur (`spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:359-364@5bb883a`, `spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/Inspector.tsx:81-86@5bb883a`; flag computed at `spacedriveapp/spacedrive-interface:packages/interface/src/ShellLayout.tsx:94-96@5bb883a`). Inset panels do not change.
2. The inspector is hidden on Overview (`/`) and in the Knowledge view (`spacedriveapp/spacedrive-interface:packages/interface/src/ShellLayout.tsx:49-51, 96@5bb883a`).
3. Tauri adds 43px top padding to the sidebar nav for the traffic lights (`spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:371@5bb883a`), and 90px left padding to the top bar on macOS when the sidebar is hidden (`spacedriveapp/spacedrive-interface:packages/interface/src/TopBar/TopBar.tsx:13-31@5bb883a`). The web build has neither.

Interaction feedback rules:

1. Hover feedback is a fill or text color change with a 150ms color transition. Grid cards, list rows and column rows have no hover state.
2. Focus rings appear only for keyboard focus (`focus-visible`) on sidebar items and buttons. Inputs ring on any focus inside them.
3. Circle buttons shrink to 95% while pressed (`@spacedrive/primitives@0.2.3:src/CircleButton.tsx:13`).
4. Panel enter and exit animations are skipped on first mount (`AnimatePresence initial={false}`, `spacedriveapp/spacedrive-interface:packages/interface/src/ShellLayout.tsx:117, 206@5bb883a`).
5. Native `title` attributes provide most hover hints (229 uses in `packages/interface/src`). The styled primitives `Tooltip` is used in only nine places (sidebar status glyph, path bar segments, device panel). Radix `TooltipProvider` is mounted with defaults (`spacedriveapp/spacedrive-interface:packages/interface/src/Shell.tsx:159@5bb883a`), so a styled tooltip opens after 700ms and moves between triggers without delay inside 300ms (Radix defaults; no `delayDuration` is passed anywhere).
6. On Tauri the context menu is native (`spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useContextMenu.ts:146-151@5bb883a`, `spacedriveapp/spacedrive-interface:apps/tauri/src/contextMenu.ts:7-18@5bb883a`). The styled web menu is the fallback and the only menu in the web build (`spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useContextMenu.ts:158-159@5bb883a`).

Platform differences that affect visuals:

| Item | macOS (Tauri) | Windows (Tauri) | Linux (Tauri) | Web |
|---|---|---|---|---|
| UI font | SF Pro (`-apple-system`) | Segoe UI | Roboto, Ubuntu or Cantarell | Browser's resolution of the same stack |
| Window chrome | Hidden title, traffic lights, transparent window with `sidebar` effect; app appearance locked to dark (`spacedriveapp/spacedrive-interface:apps/tauri/src-tauri/src/main.rs:2149-2151@5bb883a`) | Native title bar forced to `#1E1E1E` (`spacedriveapp/spacedrive-interface:apps/tauri/src-tauri/src/windows.rs:577-588@5bb883a`); empty menu bar | Native decorations | Browser tab |
| Root corner radius | 10px | 10px | 10px | none |
| Sidebar top padding | 43px | 43px | 43px | 10px |
| Context menu | Native | Native | Native | Styled web menu |

### Source

| Part | Citation |
|---|---|
| Token theme (dark default, radii, fonts, type scale, palette reset) | `@spacedrive/tokens@0.2.3:src/css/theme.css:1-89` |
| Base entry | `@spacedrive/tokens@0.2.3:src/css/base.css:1-5` |
| Dark (empty) | `@spacedrive/tokens@0.2.3:src/css/themes/dark.css:1-4` |
| Light | `@spacedrive/tokens@0.2.3:src/css/themes/light.css:1-46` |
| Midnight, Noir, Slate, Nord, Mocha | `@spacedrive/tokens@0.2.3:src/css/themes/midnight.css`, `noir.css`, `slate.css`, `nord.css`, `mocha.css` (each 1-44) |
| Package exports and license note | `@spacedrive/tokens@0.2.3:package.json:1-26`, `@spacedrive/tokens@0.2.3:README.md:162-164` |
| Mobile raw colors | `@spacedrive/tokens@0.2.3:raw-colors.cjs:7-68` |
| Web CSS entry (imports, sources, plugins, utilities, body font) | `spacedriveapp/spacedrive-interface:apps/web/src/index.css:1-80@5bb883a` |
| Desktop CSS entry (same plus `packages/ui` source) | `spacedriveapp/spacedrive-interface:apps/tauri/src/index.css:1-81@5bb883a` |
| Shared CSS (inspector plane, overscroll, scrollbars, checkerboard, keyframes) | `spacedriveapp/spacedrive-interface:packages/interface/src/styles.css:1-136@5bb883a` |
| Theme hook | `spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useTheme.ts:1-126@5bb883a` |
| Theme mount | `spacedriveapp/spacedrive-interface:packages/interface/src/Shell.tsx:32-35, 104@5bb883a` |
| Theme and layout picker | `spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/AppearanceSettings.tsx:17-232@5bb883a` |
| Layout store | `spacedriveapp/spacedrive-interface:packages/interface/src/stores/shellLayoutStore.ts:1-64@5bb883a` |
| Shell geometry | `spacedriveapp/spacedrive-interface:packages/interface/src/contexts/ShellGeometryContext.tsx:4-6@5bb883a` |
| Shell surfaces, z-order, panel motion | `spacedriveapp/spacedrive-interface:packages/interface/src/ShellLayout.tsx:106-251@5bb883a` |
| Sidebar surfaces | `spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:350-386, 623-668@5bb883a`; `spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/SidebarItem.tsx:84-106@5bb883a`; `spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/SidebarSection.tsx:24-52@5bb883a` |
| Inspector surfaces | `spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/Inspector.tsx:76-121@5bb883a`; `spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/primitives/Section.tsx:13-20@5bb883a`; `spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/primitives/InfoRow.tsx:10-24@5bb883a`; `spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/primitives/Divider.tsx:7-12@5bb883a`; `spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/primitives/Tabs.tsx:24-73@5bb883a`; `spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/primitives/TabContent.tsx:14@5bb883a` |
| Top bar | `spacedriveapp/spacedrive-interface:packages/interface/src/TopBar/TopBar.tsx:13-55@5bb883a`; `spacedriveapp/spacedrive-interface:packages/interface/src/TopBar/Section.tsx:65-67@5bb883a`; `spacedriveapp/spacedrive-interface:packages/interface/src/TopBar/OverflowMenu.tsx:26-50@5bb883a` |
| Web context menu | `spacedriveapp/spacedrive-interface:packages/interface/src/contexts/WebContextMenuContext.tsx:81-171@5bb883a` |
| Explorer item visuals | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:226-308@5bb883a`; `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/TableRow.tsx:122-177@5bb883a`; `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/useTable.tsx:22-25@5bb883a`; `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/ListView.tsx:174-229@5bb883a`; `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ColumnView/ColumnItem.tsx:54-66@5bb883a`; `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/InlineNameEdit.tsx:88-104@5bb883a` (all under `packages/interface/src/`) |
| Quick Preview backgrounds | `spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/QuickPreviewFullscreen.tsx:102-115, 141-180@5bb883a` |
| Settings window frame | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/settings/index.tsx:64-83, 116-142, 188-204@5bb883a`; `spacedriveapp/spacedrive-interface:packages/interface/src/Settings/Layout.tsx:17-110@5bb883a` |
| Primitives (Button, CircleButton, Input, Switch, Slider, Select, SelectPill, Dialog, Tooltip, Popover, DropdownMenu, TabBar, SearchBar, CircleButtonGroup, ToggleGroup, OptionList, ProgressBar, Toast, Loader, Checkbox) | `prim:src/<Name>.tsx`, lines quoted in the Primitives section |
| Window effects | `spacedriveapp/spacedrive-interface:apps/tauri/src-tauri/tauri.conf.json:14-34@5bb883a`; `spacedriveapp/spacedrive-interface:apps/tauri/src-tauri/src/main.rs:2133-2158@5bb883a`; `spacedriveapp/spacedrive-interface:apps/tauri/src-tauri/src/windows.rs:522-590@5bb883a` |
| Selection rectangle style | `selecto@1.26.3:dist/selecto.cjs.js:284` |
| Icon variant selection | `spacedriveapp/spacedrive-interface:packages/assets/util/index.ts:23-54@5bb883a`; `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/Thumb.tsx:84-89, 213-218@5bb883a` |
| Code highlight theme | `spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/prism.tsx:29-46@5bb883a` |

### Wire ops

| Op | Exact wire string | Input | Output fields read | Hook and call site |
|---|---|---|---|---|
| Read app config | `query:config.app.get` (`spacedriveapp/spacedrive-interface:packages/ts-client/src/generated/types.ts:9676@5bb883a`) | `GetAppConfigQueryInput = null` (`spacedriveapp/spacedrive-interface:packages/ts-client/src/generated/types.ts:3368@5bb883a`) | `AppConfigOutput.preferences.theme` (`PreferencesOutput = { theme: string; language: string }`, `spacedriveapp/spacedrive-interface:packages/ts-client/src/generated/types.ts:179, 6008@5bb883a`) | `useCoreQuery({ type: 'config.app.get', input: null })` at `spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useTheme.ts:57@5bb883a`; also `useAppConfig` at `spacedriveapp/spacedrive-interface:packages/interface/src/Settings/useConfig.ts:20@5bb883a` |
| Save theme | `action:config.app.update.input` (`spacedriveapp/spacedrive-interface:packages/ts-client/src/generated/types.ts:9531@5bb883a`) | `UpdateAppConfigInput { theme?: string \| null, ... }` (`spacedriveapp/spacedrive-interface:packages/ts-client/src/generated/types.ts:8371-8383@5bb883a`); the UI sends `{ theme: "<id>" }` | `UpdateAppConfigOutput` ignored; the hook refetches `config.app.get` on success | `useCoreMutation("config.app.update")` at `spacedriveapp/spacedrive-interface:packages/interface/src/Settings/useConfig.ts:21-31@5bb883a`, called from `spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/AppearanceSettings.tsx:72@5bb883a` |
| Theme change event | Event subscription request `{ "Subscribe": { "event_types": ["ConfigChanged"], "filter": null } }` over the client transport (`spacedriveapp/spacedrive-interface:packages/ts-client/src/transport.ts:197-202, 431-436@5bb883a`) | filter `{ event_types: ['ConfigChanged'] }` | Event `{ ConfigChanged: { field: string } }` (`spacedriveapp/spacedrive-interface:packages/ts-client/src/generated/types.ts:2490@5bb883a`); the UI acts only on `field === "theme"` | `client.subscribeFiltered(filter, handleEvent)` at `spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useTheme.ts:88-100@5bb883a`; emitted by the daemon per changed field at `core/src/ops/config/app/update.rs:476-483@723724b` |

The layout mode uses no wire op; it is `localStorage` only. Language is saved through the same `config.app.update` action (`spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/AppearanceSettings.tsx:243@5bb883a`) but nothing in the visual system reacts to it.

### Replicate

- [ ] **R-VIS-1** Carry every token in Appendix A for all seven themes, with dark as the default and light as `vanilla-theme` values (Looks: Dark and light values).
- [ ] **R-VIS-2** Support `token/NN` alpha as the token color at NN% alpha (Looks: Token set).
- [ ] **R-VIS-3** Theme preference `system` resolves from the OS appearance and follows OS changes live (Behavior: theme 2, 5).
- [ ] **R-VIS-4** Unknown theme strings render dark (Behavior: theme 2).
- [ ] **R-VIS-5** A theme change saved from Settings reaches the main window through `ConfigChanged` with `field: "theme"` (Behavior: theme 4; Wire ops).
- [ ] **R-VIS-6** Layout mode persists per client, default `inset`, values `inset` and `floating` only (Behavior: layout).
- [ ] **R-VIS-7** Inset: root `sidebar`, workspace `app` with 1px `app-line` border, 16px radius, 10px margins top, right, bottom, and left when the sidebar is hidden (Looks: Layout modes).
- [ ] **R-VIS-8** Floating: root `app`; sidebar and inspector panels 16px radius at `sidebar` 65% alpha, 80% plus 40px blur while Quick Preview or Size view is active (Looks: Layout modes; Behavior: state 1).
- [ ] **R-VIS-9** Inset inspector remaps sidebar tokens to app tokens (Looks: Layout modes, `inspector-content-plane`).
- [ ] **R-VIS-10** 128px top fade from `app` to transparent under the 48px top bar (Looks: Layout modes).
- [ ] **R-VIS-11** Sidebar 220px, inspector 280px, toolbar 48px (Looks: Layout modes).
- [ ] **R-VIS-12** UI font is the platform system font, not Inter; mono is JetBrains Mono, Menlo, Monaco, monospace fallback order (Looks: Typography).
- [ ] **R-VIS-13** Font sizes: tiny 11.2, xs 12/16, sm 12.8/18.29, base 16/24, lg 18/28, xl 20/28, 2xl 24/32 (Looks: Typography).
- [ ] **R-VIS-14** Arbitrary 9, 10, 11 and 13px sizes keep the parent's line height (Looks: Typography).
- [ ] **R-VIS-15** Weights 400, 500, 600, 700; letter spacing 0.025em on buttons and sidebar section headers, 0.05em on inspector section titles (Looks: Typography).
- [ ] **R-VIS-16** Radii 3, 4, 6, 8, 10, 12, 16px and pill, mapped per surface as in the radii table (Looks: Radii).
- [ ] **R-VIS-17** Sidebar item 32px tall, 8px padding, 8px gap, 8px radius, 16px bold icon at 70% opacity until hover or active (Looks: Spacing).
- [ ] **R-VIS-18** Sidebar section header 24px, 11px semibold uppercase `sidebar-ink-faint`, 10px caret rotating 90 degrees when expanded (Looks: Spacing).
- [ ] **R-VIS-19** Sidebar scroll area fades out over its last 40px (Looks: Spacing).
- [ ] **R-VIS-20** Top bar pills and circle buttons are 32px with `app-overlay/80`, `app-line/50`, 24px backdrop blur; large circle buttons 36px (Looks: Primitives).
- [ ] **R-VIS-21** Tab bar 36px pill, hidden with one tab; active pill slides between tabs with a spring (stiffness 500, damping 35) (Looks: Spacing; Motion).
- [ ] **R-VIS-22** Grid selection: thumbnail box `app-box`, name pill `accent` with white text, no hover state, no animation on selection (Looks: Per-surface map).
- [ ] **R-VIS-23** List rows 36px, header 32px with `app/90` and 16px blur; selection `accent/10` fill and 1px `accent` border with merged corners for adjacent rows; no zebra striping as rendered today (Looks: Per-surface map; Dead color classes).
- [ ] **R-VIS-24** Column rows: selected `accent` fill, white text; focused unselected 2px `accent/50` ring (Looks: Per-surface map).
- [ ] **R-VIS-25** Web context menu: `menu` fill, `menu-line` border, 8px radius, 200px min width, 4px vertical padding, items 8x4px padding, 6px radius, `menu-hover` highlight, no open animation (Looks: Spacing; Motion).
- [ ] **R-VIS-26** Dialog: 12px radius, `app-box`, `app-input/60` header and footer bands, scrim `app/50`, spring entrance from 20px below (mass 0.4, tension 200, friction 10) (Looks: Primitives; Motion).
- [ ] **R-VIS-27** Tooltip: 4px radius, `app-box`, `app-line`, 12px text, max 200px, 700ms open delay (Looks: Spacing; Behavior: feedback 5).
- [ ] **R-VIS-28** Popover: 16px radius, `app-overlay`, `app-line`, `shadow-2xl` (Looks: Spacing).
- [ ] **R-VIS-29** Toasts bottom-right, 356px wide, 3 visible, 4s lifetime, `app-dark-box/90` with 8px blur (Looks: Spacing).
- [ ] **R-VIS-30** Button variants and sizes as specified, including the 1px border on every variant and `accent` hover brightness 1.1 (Looks: Primitives).
- [ ] **R-VIS-31** Input heights 25/30/36/42/48, 8px radius, `app-input/50`, 2px `accent` focus ring (Looks: Primitives).
- [ ] **R-VIS-32** Switch md 47x25 with 19px thumb travelling 20px, track `app-line` to `accent` (Looks: Primitives).
- [ ] **R-VIS-33** Shadows use Tailwind v4 values; panels and file items have none (Looks: Shadows).
- [ ] **R-VIS-34** No visible scrollbars anywhere; no rubber-band overscroll (Looks: Scrollbars).
- [ ] **R-VIS-35** Focus rings only on keyboard focus for sidebar items and buttons (Looks: Focus rings).
- [ ] **R-VIS-36** Rubber-band rectangle uses `#44aaff` 1px border and 50% fill, independent of theme (Looks: Selection rectangle).
- [ ] **R-VIS-37** Arrow cursor on file items, sidebar items and tabs; pointer on buttons and menu items; text cursor on the path bar (Looks: Cursor rules).
- [ ] **R-VIS-38** No text selection outside inputs and tooltips (Looks: Cursor rules).
- [ ] **R-VIS-39** Hover color transitions 150ms with `cubic-bezier(0.4,0,0.2,1)`; buttons 100ms (Looks: Motion).
- [ ] **R-VIS-40** Sidebar and inspector slide or grow over 300ms with `cubic-bezier(0.25,1,0.5,1)`, not on first mount (Looks: Motion; Behavior: feedback 4).
- [ ] **R-VIS-41** Quick Preview fades in and out over 200ms on a black backdrop (90%, 95% for images, 100% for video) (Looks: Motion; Per-surface map).
- [ ] **R-VIS-42** Inspector tab content fades and slides 10px over 150ms; tab pill moves over 200ms (Looks: Motion).
- [ ] **R-VIS-43** Spinning Activity icon while jobs or sync run (Looks: Motion).
- [ ] **R-VIS-44** Z-order of shell layers as in the z-order table (Looks: Z-order).
- [ ] **R-VIS-45** Inspector labels and section titles render at the inherited `sidebar-ink` color as today, unless a maintainer rules otherwise (Dead color classes; Known gaps).

### Known gaps

| Gap | Evidence | GPUI guidance |
|---|---|---|
| **G-VIS-1** Palette reset makes 308 color class uses (79 classes) dead (status colors, error text, zebra stripes, gradients, camelCase tokens). | Dead color classes table; `@spacedrive/tokens@0.2.3:src/css/theme.css:3` | Decision needed. Default: replicate the rendered look where it is neutral (no zebra, inherited label color); treat broken cases (invisible danger button, uncolored status dots and errors) as known gaps and do not copy them silently. |
| **G-VIS-2** Light theme: highlighted web context-menu row is `menu-ink` on `menu-hover`, contrast 1.05:1, so the hovered item's text disappears. | `@spacedrive/tokens@0.2.3:src/css/themes/light.css:41, 43`; `spacedriveapp/spacedrive-interface:packages/interface/src/contexts/WebContextMenuContext.tsx:149-155@5bb883a` | Bug. Do not replicate; flag. |
| **G-VIS-3** Light theme: `menu-faint` keybind hints and submenu carets are 1.57:1 on the menu fill. | `@spacedrive/tokens@0.2.3:src/css/themes/light.css:39, 42`; `spacedriveapp/spacedrive-interface:packages/interface/src/contexts/WebContextMenuContext.tsx:116, 166@5bb883a` | Known gap. |
| **G-VIS-4** Light theme: Delete and other danger dialog buttons render white text on a transparent fill, invisible on `app-box`. | `@spacedrive/primitives@0.2.3:src/Dialog.tsx:233-235, 287-288`; `spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/DeleteModal.tsx:154@5bb883a` | Bug. Do not replicate. |
| **G-VIS-5** Light theme: explorer thumbnails always use dark-variant icons (`getIcon(kind, true, ...)` with the comment `// Dark theme`), so `_Light` variants are never shown in grid, list or column views. Inspector sidecar icons do the same. | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/Thumb.tsx:84-89, 213-218@5bb883a`; `spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/FileInspector.tsx:1030-1036@5bb883a`; `spacedriveapp/spacedrive-interface:packages/assets/util/index.ts:23-54@5bb883a` | Known gap; overlaps [icons.md](icons.md) icons. Replicate as-is (dark variants) unless the parent decides otherwise. |
| **G-VIS-6** Settings window never mounts `useTheme`, so it opens dark for a light-theme user, and only changes when a tile is clicked inside it. | `spacedriveapp/spacedrive-interface:packages/interface/src/Shell.tsx:32-35@5bb883a` is the only caller; `spacedriveapp/spacedrive-interface:apps/web/src/main.tsx:35-47@5bb883a` renders `<Settings />` without it | Bug. Do not replicate; the Settings window should follow the saved theme. |
| **G-VIS-7** Every window paints dark until `config.app.get` returns (no cached theme). | `spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useTheme.ts:59-63@5bb883a` | Known gap. GPUI can load the theme before first paint without changing behavior elsewhere. |
| **G-VIS-8** macOS desktop locks the app appearance to dark at startup, so the webview most likely always reports `prefers-color-scheme: dark` and `system` resolves to dark there. Not verified on a Mac. | `spacedriveapp/spacedrive-interface:apps/tauri/src-tauri/src/main.rs:2150-2151@5bb883a` | Known gap; verify on macOS before deciding. |
| **G-VIS-9** Windows title bar and border are forced to `#1E1E1E` in every theme. | `spacedriveapp/spacedrive-interface:apps/tauri/src-tauri/src/windows.rs:577-588@5bb883a` | Known gap for light. |
| **G-VIS-10** Quick Preview code highlighting follows the OS appearance, not the app theme. | `spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/prism.tsx:29-45@5bb883a` | Known gap. |
| **G-VIS-11** Quick Preview "Loading..." uses `text-ink` on a black backdrop, so it is dark gray on black in light. | `spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/QuickPreviewFullscreen.tsx:176-177@5bb883a` | Known gap. |
| **G-VIS-12** Transparent-image checkerboard is hardcoded `#16161b`, same in every theme. | `spacedriveapp/spacedrive-interface:packages/interface/src/styles.css:40-52@5bb883a` | Replicate as-is; note for light. |
| **G-VIS-13** Light `ink-faint` on `app` is 2.98:1 (dark is 4.5:1). | Token table | Known gap, design call. |
| **G-VIS-14** Inspector labels are meant to be dull and section titles faint, but render at full `sidebar-ink`. | `spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/primitives/InfoRow.tsx:18@5bb883a`; `spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/primitives/Section.tsx:16@5bb883a` | Replicate as-is by default; flag as known gap. |
| **G-VIS-15** Circle-button icons never dim; hover text change is invisible. | `@spacedrive/primitives@0.2.3:src/CircleButton.tsx:19` | Replicate as-is; known gap. |
| **G-VIS-16** Toast type icons are not colored. | `@spacedrive/primitives@0.2.3:src/Toast.tsx:131-135` | Replicate as-is; known gap. |
| **G-VIS-17** Status dots (sync peer state, daemon state, view-mode swatches) using palette colors are invisible. | `spacedriveapp/spacedrive-interface:packages/interface/src/components/SyncMonitor/SyncMonitorPopover.tsx:108-114@5bb883a`; `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/ViewModeMenu.tsx:39-74@5bb883a` | Bug; flag. |
| **G-VIS-18** Button size `lg` uses `text-md`, which does not exist. | `@spacedrive/primitives@0.2.3:src/Button.tsx:41` | Replicate the rendered size (inherited). |
| **G-VIS-19** Select trigger chevron renders at 24px because it has no size class. | `@spacedrive/primitives@0.2.3:src/Select.tsx:82-84` | Replicate as-is. |
| **G-VIS-20** Theme picker tiles paint each theme with a hardcoded fill. Five match that theme's `app` value; Midnight's tile uses its `sidebar` value `hsl(240,30%,4%)` instead of `app` `hsl(240,25%,8%)`; System uses the current `app`. | `spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/AppearanceSettings.tsx:26-35@5bb883a` vs `@spacedrive/tokens@0.2.3:src/css/themes/midnight.css:8, 18` | Replicate the tile colors as written; minor known gap. |
| **G-VIS-21** Native window vibrancy (`sidebar` effect) is configured but fully covered by the opaque shell root. | `spacedriveapp/spacedrive-interface:apps/tauri/src-tauri/tauri.conf.json:29-33@5bb883a`; `spacedriveapp/spacedrive-interface:packages/interface/src/ShellLayout.tsx:110-113@5bb883a` | Replicate the opaque look. |
| **G-VIS-22** Window effect radius 9 vs root radius 10px. | `spacedriveapp/spacedrive-interface:apps/tauri/src-tauri/tauri.conf.json:32@5bb883a`; `spacedriveapp/spacedrive-interface:packages/interface/src/ShellLayout.tsx:113@5bb883a` | Minor. |
| **G-VIS-23** Unused: `top-bar-blur` and `frame` utilities, `--radius-window`, `app-explorer-scrollbar`, `app-divider`, `sidebar-divider`, `sidebar-button`, `sidebar-shade`, `menu-selected`, `app-overlay-shade`. | `spacedriveapp/spacedrive-interface:apps/web/src/index.css:28-50@5bb883a`; token table | Carry tokens, ignore utilities. |
| **G-VIS-24** Token README says themes toggle with `.dark` and `.light`; the app uses `vanilla-theme` and no class for dark. `raw-colors.cjs` drifts from `theme.css`. | `@spacedrive/tokens@0.2.3:README.md:126-134`; `@spacedrive/tokens@0.2.3:raw-colors.cjs:43-44` | Documentation only. |
| **G-VIS-25** `useTheme` logs to the console on every subscription. | `spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useTheme.ts:69, 75, 93, 95, 103@5bb883a` | Do not replicate. |
| **G-VIS-26** Licenses: neither `@spacedrive/tokens` nor `@spacedrive/primitives` has a `license` field in `package.json` and neither ships a LICENSE file; both READMEs end with "MIT © Spacedrive". The interface package itself is `Apache-2.0`. | `@spacedrive/tokens@0.2.3:package.json:1-26`; `@spacedrive/tokens@0.2.3:README.md:162-164`; `packages/interface/node_modules/@spacedrive/primitives/package.json`; `@spacedrive/primitives@0.2.3:README.md:189-191`; `spacedriveapp/spacedrive-interface:packages/interface/package.json:5@5bb883a` | Note: copying token values and component geometry into Rust is low risk, but the declared license is only in README text. |

### States to compare in the React app

All in the web build against the demo library. Settings opens in a new browser tab at `/settings/<page>` (`spacedriveapp/spacedrive-interface:apps/web/src/main.tsx:22-31@5bb883a`).

1. Dark, inset layout, grid view of `Demo Home/Photos` with one item selected and the inspector open. Navigate from the sidebar to Demo Home, open Photos, click one image.
2. Same in light: in Settings > Appearance (`/settings/appearance`) click Light, then return to the main tab (it updates through `ConfigChanged`).
3. Floating layout in dark and light: Settings > Appearance > Layout > Floating panels.
4. Floating layout with Quick Preview open (select an image, press Space) to capture the 80% plus blur panels.
5. Each dark variant (Midnight, Noir, Slate, Nord, Mocha) on the same grid view, plus the Appearance page itself showing the tiles.
6. List view of `Code/sqlite/test` (1,297 files) with three adjacent rows selected, dark and light, to show merged selection and missing zebra stripes. Switch views from the view mode control in the top bar.
7. Column view with keyboard focus on an unselected row (arrow keys after clicking a row, then Cmd or Ctrl click to deselect) to show the `accent/50` ring.
8. Web context menu on a file with the pointer over an item, dark and light (shows the light contrast bug).
9. Delete confirmation dialog for one file, dark and light (shows the danger button).
10. Inspector of a single file, floating and inset, to show label and section title colors.
11. Tab bar with three tabs open, mid-switch if possible.
12. A styled tooltip: hover a path bar segment for one second.
13. A toast: trigger any action that toasts, for example copying a path from the context menu if available.
14. Rubber-band selection rectangle while dragging over the Photos grid.
15. Keyboard focus ring on a sidebar item (click the window, press Tab until a sidebar item rings).
16. Settings window opened fresh while the theme is Light (shows it painting dark).
17. Sidebar Activity button with a running job (spinning icon and count badge), for example while indexing.
18. Quick Preview of a text or code file in Code/sqlite with the OS in light mode and the app in dark, to show the code theme mismatch.


## Appendix A: every token in every theme

Hex value, then the authored HSL triple. "inherits" means the theme file does not set it, so the default (dark) value from `theme.css` applies. Sources: `@spacedrive/tokens@0.2.3:src/css/theme.css`, `tokens:src/css/themes/<name>.css`.

| Token | dark | light | midnight | noir | slate | nord | mocha |
|---|---|---|---|---|---|---|---|
| `accent` | #2499ff (208 100 57) | #2499ff (208 100 57) | #2499ff (208 100 57) | #2499ff (208 100 57) | #2499ff (208 100 57) | #2499ff (208 100 57) | #2499ff (208 100 57) |
| `accent-faint` | #47a9ff (208 100 64) | #57b0ff (208 100 67) | #47a9ff (208 100 64) | #47a9ff (208 100 64) | #47a9ff (208 100 64) | #47a9ff (208 100 64) | #47a9ff (208 100 64) |
| `accent-deep` | #0080f0 (208 100 47) | #0080f0 (208 100 47) | #0080f0 (208 100 47) | #0080f0 (208 100 47) | #0080f0 (208 100 47) | #0080f0 (208 100 47) | #0080f0 (208 100 47) |
| `ink` | #e3e5f2 (235 35 92) | #3d3d43 (235 5 25) | #dadae7 (240 20 88) | #e6e6e6 (0 0 90) | #dddfe3 (220 10 88) | #e2e4e9 (220 15 90) | #e5e0dc (25 15 88) |
| `ink-dull` | #abacba (235 10 70) | #61626b (235 5 40) | #9f9fad (240 8 65) | #b2b2b2 (0 0 70) | #a1a4aa (220 5 65) | #a9afbc (220 12 70) | #afa49d (25 10 65) |
| `ink-faint` | #818398 (235 10 55) | #94959e (235 5 60) | #75758a (240 8 50) | #808080 (0 0 50) | #797d86 (220 5 50) | #818898 (220 10 55) | #8a7e75 (25 8 50) |
| `app` | #1c1d26 (235 15 13) | #ffffff (235 5 100) | #0f0f1a (240 25 8) | #080808 (0 0 3) | #151619 (220 8 9) | #191d24 (220 18 12) | #1e1915 (25 18 10) |
| `app-box` | #272835 (235 15 18) | #fafafa (235 5 98) | #181825 (240 20 12) | #141414 (0 0 8) | #1e2024 (220 8 13) | #22272f (220 16 16) | #29231e (25 16 14) |
| `app-dark-box` | #21212c (235 15 15) | #f7f7f8 (235 5 97) | #11111d (240 25 9) | #0d0d0d (0 0 5) | #17191c (220 10 10) | #1b1f27 (220 18 13) | #211b17 (25 18 11) |
| `app-darker-box` | #181821 (235 16 11) | #f2f2f3 (235 5 95) | #0b0b14 (240 28 6) | #050505 (0 0 2) | #101114 (220 10 7) | #14181f (220 20 10) | #181410 (25 20 8) |
| `app-light-box` | #4a4c64 (235 15 34) | #ffffff (235 5 100) | #313149 (240 20 24) | #2e2e2e (0 0 18) | #34373d (220 8 22) | #383f4c (220 15 26) | #463c34 (25 15 24) |
| `app-overlay` | #252632 (235 15 17) | #ffffff (235 5 100) | #151523 (240 25 11) | #121212 (0 0 7) | #1c1e21 (220 8 12) | #20242c (220 16 15) | #26201c (25 16 13) |
| `app-input` | #2b2d3b (235 15 20) | #ffffff (235 5 100) | #1d1d2b (240 20 14) | #1a1a1a (0 0 10) | #232529 (220 8 15) | #272b35 (220 16 18) | #2f2822 (25 16 16) |
| `app-focus` | #16161d (235 15 10) | #fafafa (235 5 98) | #0b0b13 (240 25 6) | #050505 (0 0 2) | #101114 (220 10 7) | #14181f (220 20 10) | #181410 (25 20 8) |
| `app-line` | #323343 (235 15 23) | #e4e4e7 (235 5 90) | #212131 (240 20 16) | #242424 (0 0 14) | #2a2d32 (220 8 18) | #303541 (220 15 22) | #3b322b (25 15 20) |
| `app-divider` | #0b0b0f (235 15 5) | #c9cacf (235 5 80) | #06060a (240 25 3) | #000000 (0 0 0) | #090a0b (220 10 4) | #101318 (220 20 8) | #120f0c (25 20 6) |
| `app-button` | #252632 (235 15 17) | #ffffff (235 5 100) | #212131 (240 20 16) | #1f1f1f (0 0 12) | #282a2f (220 8 17) | #2e333e (220 15 21) | #382f29 (25 15 19) |
| `app-selected` | #343646 (235 15 24) | #ececee (235 5 93) | #29293d (240 20 20) | #292929 (0 0 16) | #31343a (220 8 21) | #363d49 (220 15 25) | #433932 (25 15 23) |
| `app-selected-item` | #272835 (235 15 18) | #f4f4f5 (235 5 96) | #181825 (240 20 12) | #141414 (0 0 8) | #1e2024 (220 8 13) | #22272f (220 16 16) | #29231e (25 16 14) |
| `app-hover` | #292a38 (235 15 19) | #f7f7f8 (235 5 97) | #252537 (240 20 18) | #242424 (0 0 14) | #2d2f34 (220 8 19) | #323843 (220 15 23) | #3e342e (25 15 21) |
| `app-active` | #414358 (235 15 30) | #dcdce0 (235 5 87) | #2d2d43 (240 20 22) | #2e2e2e (0 0 18) | #36393f (220 8 23) | #3b414f (220 15 27) | #493e36 (25 15 25) |
| `app-shade` | #000000 (235 15 0) | #6c7093 (235 15 50) | #000000 (240 25 0) | #000000 (0 0 0) | #000000 (220 10 0) | #0a0c0f (220 20 5) | #090706 (25 20 3) |
| `app-frame` | #363849 (235 15 25) | #ffffff (0 0 100) | #252537 (240 20 18) | #242424 (0 0 14) | #2d2f34 (220 8 19) | #323843 (220 15 23) | #3e342e (25 15 21) |
| `app-slider` | #2b2d3b (235 15 20) | #f2f2f3 (235 5 95) | #1d1d2b (240 20 14) | #1a1a1a (0 0 10) | #232529 (220 8 15) | #272b35 (220 16 18) | #2f2822 (25 16 16) |
| `app-explorer-scrollbar` | #33354c (235 20 25) | #bcbdc2 (235 5 75) | #262640 (240 25 20) | #2e2e2e (0 0 18) | #34373d (220 8 22) | #383f4c (220 15 26) | #463c34 (25 15 24) |
| `sidebar` | #0f1015 (235 15 7) | #f4f4f5 (235 5 96) | #07070d (240 30 4) | #000000 (0 0 0) | #0e0f11 (220 10 6) | #12151c (220 20 9) | #15110e (25 20 7) |
| `sidebar-box` | #23242f (235 15 16) | #ffffff (235 5 100) | #0f0f1a (240 25 8) | #0a0a0a (0 0 4) | #17191c (220 8 10) | #1b1f27 (220 18 13) | #211b17 (25 18 11) |
| `sidebar-line` | #323343 (235 15 23) | #d5d6dd (235 10 85) | #1f1f2e (240 20 15) | #1f1f1f (0 0 12) | #26282c (220 8 16) | #2b303b (220 15 20) | #352d27 (25 15 18) |
| `sidebar-ink` | #e8e8ee (235 15 92) | #3d3d43 (235 5 25) | #dadae7 (240 20 88) | #e6e6e6 (0 0 90) | #dddfe3 (220 10 88) | #e2e4e9 (220 15 90) | #e5e0dc (25 15 88) |
| `sidebar-ink-dull` | #abacba (235 10 70) | #55565e (235 5 35) | #9f9fad (240 8 65) | #b2b2b2 (0 0 70) | #a1a4aa (220 5 65) | #a9afbc (220 12 70) | #afa49d (25 10 65) |
| `sidebar-ink-faint` | #818398 (235 10 55) | #6d6e78 (235 5 45) | #75758a (240 8 50) | #808080 (0 0 50) | #797d86 (220 5 50) | #818898 (220 10 55) | #8a7e75 (25 8 50) |
| `sidebar-divider` | #252632 (235 15 17) | #eaebf0 (235 15 93) | #11111d (240 25 9) | #0d0d0d (0 0 5) | #121416 (220 10 8) | #161a22 (220 20 11) | #1c1612 (25 20 9) |
| `sidebar-button` | #272835 (235 15 18) | #ffffff (235 15 100) | #131320 (240 25 10) | #0f0f0f (0 0 6) | #1a1b1e (220 8 11) | #1d222a (220 18 14) | #241e19 (25 18 12) |
| `sidebar-selected` | #343646 (235 15 24) | #c7c8d1 (235 10 80) | #1f1f33 (240 25 16) | #1f1f1f (0 0 12) | #292c32 (220 10 18) | #2e3542 (220 18 22) | #3c312a (25 18 20) |
| `sidebar-shade` | #323343 (235 15 23) | #ffffff (235 15 100) | #1f1f2e (240 20 15) | #000000 (0 0 0) | #000000 (220 10 0) | #0a0c0f (220 20 5) | #090706 (25 20 3) |
| `menu` | #16161d (235 15 10) | #fafafa (235 5 98) | #0b0b13 (240 25 6) | #050505 (0 0 2) | #101114 (220 10 7) | #14181f (220 20 10) | #181410 (25 20 8) |
| `menu-line` | #1e1f29 (235 15 14) | #f2f2f3 (235 5 95) | #14141f (240 20 10) | #141414 (0 0 8) | #1c1e21 (220 8 12) | #20242c (220 16 15) | #26201c (25 16 13) |
| `menu-ink` | #e6e6f0 (235 25 92) | #303136 (235 5 20) | #dadae7 (240 20 88) | #e6e6e6 (0 0 90) | #dddfe3 (220 10 88) | #e2e4e9 (220 15 90) | #e5e0dc (25 15 88) |
| `menu-faint` | #c9cacf (235 5 80) | #c9cacf (235 5 80) | #bcbcc2 (240 5 75) | #b2b2b2 (0 0 70) | #afb1b6 (220 5 70) | #abb0ba (220 10 70) | #bab1ab (25 10 70) |
| `menu-hover` | #414358 (235 15 30) | #2b2d3b (235 15 20) | #2d2d43 (240 20 22) | #292929 (0 0 16) | #2f3237 (220 8 20) | #343a46 (220 15 24) | #413730 (25 15 22) |
| `menu-selected` | #494950 (235 5 30) | #494950 (235 5 30) | #32323e (240 10 22) | #2e2e2e (0 0 18) | #34373d (220 8 22) | #383f4c (220 15 26) | #463c34 (25 15 24) |
| `menu-shade` | #000000 (235 5 0) | #000000 (235 5 0) | #000000 (240 10 0) | #000000 (0 0 0) | #000000 (220 10 0) | #0a0c0f (220 20 5) | #090706 (25 20 3) |
| `status-success` | #16a249 (142 76 36) | inherits | inherits | inherits | inherits | inherits | inherits |
| `status-warning` | #f59f0a (38 92 50) | inherits | inherits | inherits | inherits | inherits | inherits |
| `status-error` | #ef4343 (0 84 60) | inherits | inherits | inherits | inherits | inherits | inherits |
| `status-info` | #2499ff (208 100 57) | inherits | inherits | inherits | inherits | inherits | inherits |
| `black` | #000000 (0 0 0) | inherits | inherits | inherits | inherits | inherits | inherits |
| `white` | #ffffff (0 0 100) | inherits | inherits | inherits | inherits | inherits | inherits |
| `app-overlay-shade` | not defined | #f0f1f4 (235 15 95) | not defined | not defined | not defined | not defined | not defined |


## Appendix B: method notes

- Class counts come from a scan of every string literal in `packages/interface/src/**/*.ts(x)` excluding tests (`~/.capy/work/study/scripts/survey.py`, results in `classes.json`). Variants such as `hover:` were stripped before counting.
- Dead-class detection is `~/.capy/work/study/scripts/badcolors.py`, cross-checked against dist-css.
- HSL to hex used Python `colorsys` with rounding; it matches every hex value in dist-css.
- Primitives sources were extracted to `~/.capy/work/study/prim-src/` from the source map.
