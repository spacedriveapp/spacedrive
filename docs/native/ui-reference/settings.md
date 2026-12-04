# Settings

Part of the [React UI reference](README.md). The Settings window (desktop) and tab (web): how it opens, its shell, every page and every control, what each control is wired to, and the settings that are missing.

Replicate items are numbered `R-SET-n` and known gaps `G-SET-n`. Cite them in GPUI pull requests and tick the page in [PARITY.md](PARITY.md).

## Screenshots

Captured from the React web build against the demo library at 1280 by 800, 1x. See [README.md](README.md#screenshots) for how they were made.

| State | Dark | Light |
|---|---|---|
| Settings, General | ![settings-general, dark](shots/settings-general--dark.webp) | ![settings-general, light](shots/settings-general--light.webp) |
| Settings, Appearance | ![settings-appearance, dark](shots/settings-appearance--dark.webp) | ![settings-appearance, light](shots/settings-appearance--light.webp) |
| Settings, Library | ![settings-library, dark](shots/settings-library--dark.webp) | ![settings-library, light](shots/settings-library--light.webp) |
| Settings, Indexer | ![settings-indexer, dark](shots/settings-indexer--dark.webp) | ![settings-indexer, light](shots/settings-indexer--light.webp) |
| Settings, Services | ![settings-services, dark](shots/settings-services--dark.webp) | ![settings-services, light](shots/settings-services--light.webp) |
| Settings, Models | ![settings-models, dark](shots/settings-models--dark.webp) | ![settings-models, light](shots/settings-models--light.webp) |
| Settings, Privacy | ![settings-privacy, dark](shots/settings-privacy--dark.webp) | ![settings-privacy, light](shots/settings-privacy--light.webp) |
| Settings, Connected Apps | ![settings-connected-apps, dark](shots/settings-connected-apps--dark.webp) | ![settings-connected-apps, light](shots/settings-connected-apps--light.webp) |
| Settings, Advanced | ![settings-advanced, dark](shots/settings-advanced--dark.webp) | ![settings-advanced, light](shots/settings-advanced--light.webp) |
| Settings, About | ![settings-about, dark](shots/settings-about--dark.webp) | ![settings-about, light](shots/settings-about--light.webp) |
| Settings, Library without `?library=` (web) | ![settings-no-library, dark](shots/settings-no-library--dark.webp) | ![settings-no-library, light](shots/settings-no-library--light.webp) |

Pixel values assume the browser default root font size of 16px. Spacedrive overrides the Tailwind text scale in the tokens package, so the sizes are smaller than stock Tailwind: `text-tiny` 0.7rem = 11.2px, `text-xs` 0.75rem = 12px, `text-sm` 0.8rem = 12.8px, `text-xl` 1.25rem = 20px, `text-2xl` 1.5rem = 24px (@spacedrive/tokens@0.2.3:src/css/theme.css:77-83). Radius tokens: `rounded-lg` = 8px, `rounded-md` = 6px (@spacedrive/tokens@0.2.3:src/css/theme.css:68-70). `rounded-xl` is not overridden and is Tailwind v4's 12px. The tokens package clears every stock Tailwind color (`--color-*: initial`, @spacedrive/tokens@0.2.3:src/css/theme.css:2-3), so classes such as `text-red-500` or `text-gray-350` produce no color at all.

Control status legend used in every page table:

| Status | Meaning |
|---|---|
| wired | Persists through a wire op and a consumer in core or the UI acts on it (possibly only after a daemon restart, noted). |
| wired-but-no-consumer | Persists through a wire op, round-trips correctly, but nothing in core or the UI reads the stored value. Changing it has no effect. |
| local-only | Stored in this client only (localStorage or React state), never sent to the daemon. |
| stub/no-op | The control renders but does nothing useful. |
| placeholder text | Static copy that does not reflect real state. |


## 1. How Settings opens

### Looks
- Tauri: a separate native window, title "Settings", inner size 900 x 700, minimum 600 x 400, resizable, decorated, not always on top, centered on screen, shown and focused at creation (spacedriveapp/spacedrive-interface:apps/tauri/src-tauri/src/windows.rs:136-149, 367-412@5bb883a). On macOS the title text is hidden while the traffic lights stay (spacedriveapp/spacedrive-interface:apps/tauri/src-tauri/src/windows.rs:388-392@5bb883a), and the React tree calls `applyMacOSStyling` once on mount (spacedriveapp/spacedrive-interface:packages/interface/src/routes/settings/index.tsx:228-238@5bb883a, spacedriveapp/spacedrive-interface:apps/tauri/src/platform.ts:287-289@5bb883a). On Windows the native titlebar is forced dark (spacedriveapp/spacedrive-interface:apps/tauri/src-tauri/src/windows.rs:404-406@5bb883a). Windows and Linux keep a native titlebar, so the 52px blank strip at the top of the settings nav (section 2) sits under a real titlebar there.
- Web: a new browser tab at `/settings/<page>?library=<id>` (spacedriveapp/spacedrive-interface:apps/web/src/main.tsx:20-32@5bb883a). sd-server falls back to `index.html` for unknown paths so the route resolves client-side (apps/server/src/main.rs:63-81, 727@723724b).

### Behavior
1. Entry points in the main window:
   - Sidebar footer gear button (CircleButton, size lg, icon GearSix, title "Settings") opens page `general` (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:658-667@5bb883a).
   - Library switcher dropdown item "Library Settings" (icon GearSix 16px bold) opens page `library` (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/LibrarySwitcher.tsx:118-124@5bb883a, spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:312-316, 383@5bb883a).
   - Both call `platform.showWindow({type: 'Settings', page})` (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:312-316@5bb883a). The dev-only DemoWindow also opens it (spacedriveapp/spacedrive-interface:packages/interface/src/windows/DemoWindow.tsx:49-55, 198-201@5bb883a).
2. Keyboard: a `global.openSettings` keybind is declared with combo Cmd+, (Ctrl+, on non-macOS through the Cmd to Ctrl normalization) (spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/registry.ts:294-299@5bb883a, spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/platform.ts:43-50@5bb883a). Nothing registers a handler for it: no `useKeybind('global.openSettings')` call exists anywhere, and the Tauri macOS app menu has no "Settings..." item (spacedriveapp/spacedrive-interface:apps/tauri/src-tauri/src/main.rs:1733-1740@5bb883a app menu holds only About, Hide, Hide Others, Show All, Quit). Pressing Cmd+, does nothing today. See Known gaps.
3. Tauri routing: `show_window` builds the label `settings-<page or "general">` (spacedriveapp/spacedrive-interface:apps/tauri/src-tauri/src/windows.rs:68@5bb883a). If a window with that label exists it is focused, otherwise a new one is created at URL `/settings/<page or "">` (spacedriveapp/spacedrive-interface:apps/tauri/src-tauri/src/windows.rs:91-100, 136-149@5bb883a). The webview's `App` maps any label starting with `settings` to the `/settings` route and renders `<Settings/>` inside PlatformProvider, SpacedriveProvider and ServerProvider (spacedriveapp/spacedrive-interface:apps/tauri/src/App.tsx:31-45, 233-243@5bb883a).
   - Because the label includes the page, opening Settings from the gear (`settings-general`) and then from "Library Settings" (`settings-library`) produces two separate Settings windows. spacedriveapp/spacedrive-interface:docs/react/ui/popout-windows.mdx:27@5bb883a and :114 claim Settings is single-instance; the code does not match.
   - Library context: the Settings window asks the Tauri side for the current library id at startup and follows `library-changed` events (spacedriveapp/spacedrive-interface:apps/tauri/src/App.tsx:102-121@5bb883a).
4. Web routing: `webPlatform.showWindow` throws for any type other than `Settings`; for Settings it opens `/settings/<page ?? "general">` with `?library=<current library id>` when one is set, in `_blank` (spacedriveapp/spacedrive-interface:apps/web/src/main.tsx:22-32@5bb883a). When the page loads at a `/settings` path, `App` reads `library` from the query string, calls `client.setCurrentLibrary(library, false)` and renders `<Settings/>` instead of the Shell (spacedriveapp/spacedrive-interface:apps/web/src/main.tsx:34-47@5bb883a). The web Settings tab never learns about later library switches in the main tab. The client does not persist the current library, so `/settings/library` opened without `?library=` shows the "No library selected" state (spacedriveapp/spacedrive-interface:packages/ts-client/src/client.ts:143-164@5bb883a).
5. Initial page: `window.location.pathname.split("/").filter(Boolean)[1] || "general"` (spacedriveapp/spacedrive-interface:packages/interface/src/routes/settings/index.tsx:181-183@5bb883a). An unknown id renders General content with no nav item highlighted (spacedriveapp/spacedrive-interface:packages/interface/src/routes/settings/index.tsx:151-178@5bb883a `default` branch, 66 `isSelected`).
6. Page switches inside the window are React state only. The URL does not change, there is no history entry, and a reload returns to the page the window was opened with (spacedriveapp/spacedrive-interface:packages/interface/src/routes/settings/index.tsx:183, 209-213@5bb883a).

### Source
| Part | Citation |
|---|---|
| Tauri window spec | spacedriveapp/spacedrive-interface:apps/tauri/src-tauri/src/windows.rs:21-23, 68, 86-100, 136-149, 367-412@5bb883a |
| Tauri route by label | spacedriveapp/spacedrive-interface:apps/tauri/src/App.tsx:31-45, 233-243@5bb883a |
| Web tab open | spacedriveapp/spacedrive-interface:apps/web/src/main.tsx:20-32@5bb883a |
| Web settings root | spacedriveapp/spacedrive-interface:apps/web/src/main.tsx:34-47@5bb883a |
| Entry: sidebar gear | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:312-316, 658-667@5bb883a |
| Entry: library switcher | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/LibrarySwitcher.tsx:118-124@5bb883a |
| Dead keybind | spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/registry.ts:294-299@5bb883a |
| macOS app menu | spacedriveapp/spacedrive-interface:apps/tauri/src-tauri/src/main.rs:1733-1740@5bb883a |

### Wire ops
None for opening. Tauri uses the Tauri command `show_window` (spacedriveapp/spacedrive-interface:apps/tauri/src/platform.ts:183-185@5bb883a, spacedriveapp/spacedrive-interface:apps/tauri/src-tauri/src/windows.rs:424-430@5bb883a), not a daemon op.

### Replicate
- [ ] **R-SET-1** Gear button in the sidebar footer opens Settings on page General (1. Behavior 1).
- [ ] **R-SET-2** "Library Settings" in the library switcher menu opens Settings on page Library (1. Behavior 1).
- [ ] **R-SET-3** Settings window default size 900 x 700, min 600 x 400, centered, resizable (1. Looks).
- [ ] **R-SET-4** macOS: hidden title, traffic lights over the settings nav, 52px drag strip (1. Looks, 2. Looks).
- [ ] **R-SET-5** Opening Settings while one is open focuses the existing window (see Known gaps on per-page duplication).
- [ ] **R-SET-6** Settings window follows the main window's current library (1. Behavior 3).
- [ ] **R-SET-7** Page id in the opening request selects the initial nav item; unknown ids fall back to General content (1. Behavior 5).

### Known gaps
- **G-SET-1** Cmd+, (Ctrl+, elsewhere) is declared but unhandled, and there is no Settings menu item. A Finder-class app must open Settings with Cmd+, and from the app menu. Known gap; GPUI should wire Cmd+, and an app-menu item rather than copy the dead binding.
- **G-SET-2** Per-page window labels allow two or more Settings windows at once. Docs say single-instance. Treat as a bug; GPUI should keep one Settings window and switch its page.
- **G-SET-3** Web: page navigation does not update the URL. Treat as a known gap.
- **G-SET-4** `apply_macos_styling` styles the window whose label is last in `app.webview_windows()` (a HashMap), not necessarily the calling window (spacedriveapp/spacedrive-interface:apps/tauri/src-tauri/src/windows.rs:441-468@5bb883a). Bug; do not replicate.

### States to compare in the React app
- Main window with the sidebar gear button hovered (web: `/`, hover the gear at the sidebar bottom).
- Library switcher menu open showing "Library Settings" (web: click the library name at the top of the sidebar).

## 2. Settings window shell (nav, footer, page frame)

### Looks
Overall: a full-height row, `flex h-screen`, background `bg-app` (`bg-black` on About), with `transition-colors duration-500` (spacedriveapp/spacedrive-interface:packages/interface/src/routes/settings/index.tsx:186-192@5bb883a).

Nav column (spacedriveapp/spacedrive-interface:packages/interface/src/routes/settings/index.tsx:193-215@5bb883a):
- Width `w-48` = 192px, fixed (`shrink-0`), vertical flex, right border 1px `border-sidebar-line`, background `bg-sidebar`. On About: border and background both black.
- Top spacer: 52px tall, `data-tauri-drag-region` (spacedriveapp/spacedrive-interface:packages/interface/src/routes/settings/index.tsx:199-200@5bb883a). It reserves room for the macOS traffic lights and is the window drag handle.
- Heading "Settings": `px-3.5 pb-4 text-xl font-semibold` = 14px horizontal padding, 16px bottom padding, 20px semibold, color `text-sidebar-ink` (white on About), 500ms color transition (spacedriveapp/spacedrive-interface:packages/interface/src/routes/settings/index.tsx:201-208@5bb883a).
- Nav list: `ul flex-1 space-y-1 p-2.5` = 10px padding, 4px between items (spacedriveapp/spacedrive-interface:packages/interface/src/routes/settings/index.tsx:64@5bb883a).
- Nav item button (spacedriveapp/spacedrive-interface:packages/interface/src/routes/settings/index.tsx:69-85@5bb883a): `flex h-8 w-full items-center gap-1.5 rounded-lg px-2 text-sm` = 32px tall, full width, 6px icon gap, 8px radius, 8px horizontal padding, 12.8px text, `transition-colors duration-300`.
  - Icon: Phosphor, `size-4` (16px), `weight="bold"`, `opacity-60` in every state.
  - Selected: `bg-sidebar-selected text-sidebar-ink`. On About: `bg-white/20 text-white`.
  - Idle: `text-sidebar-ink-dull`, hover `bg-sidebar-box text-sidebar-ink`. On About: `text-white/60`, hover `bg-white/10 text-white`.
  - No focus ring is defined beyond the browser default.
- Footer (spacedriveapp/spacedrive-interface:packages/interface/src/routes/settings/index.tsx:113-148@5bb883a): `flex flex-col items-start gap-0.5 border-t p-2.5`, top border `border-sidebar-line` (`border-white/10` on About).
  - Version button: `-ml-1 cursor-copy rounded px-1 py-0.5 text-xs`, text `v<version>`, tooltip "Copy version to clipboard". Colors `text-sidebar-ink-dull`, hover `bg-sidebar-box text-sidebar-ink` (About: `text-white/50`, hover `bg-white/10 text-white`).
  - Build line: `px-1 text-tiny`, text `Built <date>`, color `text-sidebar-ink-faint` (About: `text-white/30`).
  - The whole footer renders nothing until `core.status` answers (spacedriveapp/spacedrive-interface:packages/interface/src/routes/settings/index.tsx:103@5bb883a).

Nav entries, in order, flat (no grouping, no separators) (spacedriveapp/spacedrive-interface:packages/interface/src/routes/settings/index.tsx:39-50@5bb883a):

| # | id | Label | Phosphor icon |
|---|---|---|---|
| 1 | general | General | Gear |
| 2 | appearance | Appearance | Palette |
| 3 | library | Library | Books |
| 4 | indexer | Indexer | MagnifyingGlass |
| 5 | services | Services | Broadcast |
| 6 | models | Models | Cube |
| 7 | privacy | Privacy | ShieldCheck |
| 8 | connected-apps | Connected Apps | PlugsConnected |
| 9 | advanced | Advanced | Wrench |
| 10 | about | About | Info |

Note these are Phosphor icons (`@phosphor-icons/react`), not Spacedrive asset icons. GPUI must use the same Phosphor glyphs (bold weight) to avoid "random icons".

Content area: `main.min-w-0.flex-1.overflow-hidden` (spacedriveapp/spacedrive-interface:packages/interface/src/routes/settings/index.tsx:217-219@5bb883a). Every page except About wraps itself in `SettingsPageContent`:
- Outer: `h-full overflow-y-auto` (the page scrolls, the nav does not).
- Inner: `max-w-2xl space-y-7 px-6 py-6` = max width 672px, left aligned (not centered), 24px padding all round, 28px between sections (spacedriveapp/spacedrive-interface:packages/interface/src/Settings/Layout.tsx:9-23@5bb883a).

Page building blocks (spacedriveapp/spacedrive-interface:packages/interface/src/Settings/Layout.tsx@5bb883a):

| Component | Classes resolved | Lines |
|---|---|---|
| Section | `space-y-2.5` (10px between header and card). Header: `flex items-end justify-between gap-3 px-1` (4px inset). Title `h3 text-sm font-semibold tracking-tight text-ink` (12.8px semibold). Description `text-xs leading-relaxed text-ink-faint` (12px, line height 1.625). Optional right slot `flex shrink-0 items-center gap-2`. | 29-60 |
| SectionCard | `overflow-hidden rounded-xl border border-app-line bg-app-box` (12px radius, 1px border). `padded` adds `px-4 py-4` (16px). | 63-83 |
| SectionRows | SectionCard with `divide-y divide-app-line` (1px hairline between rows). | 86-90 |
| SettingItem | `flex items-center justify-between gap-4 px-4 py-3.5` (16px x 14px padding, 16px gap). Left column: label `p text-sm text-ink`, description `p text-tiny leading-snug text-ink-faint` (11.2px, line height 1.375), 2px gap. Right: control, `shrink-0`. | 93-113 |
| ToggleSettingItem | SettingItem plus `Switch size="sm"`. | 115-138 |
| SelectSettingItem | SettingItem plus `Select` with `min-w-32` (128px). | 140-171 |
| SettingsNote | `rounded-lg bg-app-input px-3 py-2.5 text-tiny leading-relaxed text-ink-faint` (8px radius, 12px x 10px padding). Sits below a card as its own block. | 174-180 |
| SettingsValue | `min-w-0 rounded-lg border border-app-line bg-app-input px-3 py-2`, inner `truncate font-mono text-xs text-ink-dull`. | 183-202 |
| SettingsEmptyState | SectionCard `px-4 py-10 text-center`, title `text-sm text-ink`, description `mt-1 text-xs text-ink-faint`. | 204-217 |
| SettingsSkeleton | Two skeleton sections (3 rows then 2 rows). Header bars `h-4 w-28` and `h-3 w-64`; row bars `h-3.5 w-40` and `h-3 w-56`; all `animate-pulse rounded-full bg-app-line`. Rows use `px-4 py-3.5`. | 220-241 |

Shared controls (from @spacedrive/primitives):

| Control | Look | Source |
|---|---|---|
| Switch `sm` | Track 34 x 20px, `rounded-full p-1`, off `bg-app-line`, on `bg-accent`. Thumb 12px white circle, `shadow-sm shadow-app-shade/40`, translates 14px when on, CSS `transition` (150ms Tailwind default). Focus: `ring-1 ring-accent ring-offset-2 ring-offset-app-selected`. No disabled style is defined, so a disabled switch looks identical to an enabled one. | @spacedrive/primitives@0.2.3:src/Switch.tsx:13-51 |
| Select (default size `sm`) | Trigger 25px tall, `rounded-md border border-app-line bg-app-input`, `pl-3 pr-[10px] py-0.5`, `text-xs`, `shadow-sm`, `focus:ring-2`. Right icon: a custom double chevron SVG at its intrinsic 24 x 24px, `text-ink-dull`, `ml-2`. Popup: Radix Select (default item-aligned positioning, so the list opens over the trigger with the current item aligned, like macOS pop-up buttons), `z-[100] rounded-md border border-app-line bg-app-box shadow-2xl shadow-app-shade/20`, viewport `p-1`. Option: `h-6` (24px) `rounded pl-6 pr-3 text-sm text-ink`, highlighted `bg-accent text-white`, check mark (Phosphor Check, 16px) at `left-1` for the selected value. | @spacedrive/primitives@0.2.3:src/Select.tsx:9-48, 61-119 |
| Button `sm` | `px-2 py-0.5 text-sm font-medium tracking-wide border`, default rounding `rounded-xl` (12px), `transition-colors duration-100`, disabled `opacity-70 cursor-not-allowed pointer-events-none`, focus-visible `ring-2 ring-accent ring-offset-2 ring-offset-app-box`. Variants used here: `gray` = `bg-app-button text-ink border-app-line/50`, hover `bg-app-hover border-app-line/70`, focus `bg-app-selected ring-1 ring-accent`; `accent` = `bg-accent border-accent text-white shadow-md`, hover `brightness-110`; `colored` = `text-white shadow-sm`, hover `bg-opacity-90`. | @spacedrive/primitives@0.2.3:src/Button.tsx:31-87 |
| Input (default `md`) | 36px tall, `rounded-lg border border-app-line bg-app-input/50 text-sm`, inner input `px-3`, placeholder `text-ink-faint`, `focus-within:ring-2 ring-accent`. | @spacedrive/primitives@0.2.3:src/Input.tsx (inputSizes, inputStyles, Input) |
| PasswordInput | Input with a trailing eye toggle (Phosphor Eye / EyeSlash, 16px). | @spacedrive/primitives@0.2.3:src/Input.tsx (PasswordInput) |
| Slider | Root `h-6` (24px). Track `h-2` (8px) `rounded-full bg-app-slider`, range `bg-accent`. Thumb 20px `rounded-full bg-accent shadow-lg shadow-black/20`, focus `ring-4 ring-accent/30`. | @spacedrive/primitives@0.2.3:src/Slider.tsx:6-22 |
| ProgressBar (percent) | 4px tall, `w-[94%] rounded-full bg-app-button`, indicator `bg-accent` width = percent, `duration-500 ease-in-out`. | @spacedrive/primitives@0.2.3:src/ProgressBar.tsx:19-46 |
| CircleButton | `rounded-full border border-app-line/50 backdrop-blur-xl`, size md 32px, `active:scale-95`. Default variant `bg-app-overlay/80 hover:bg-app-box`. Icon 18px bold. With children: `w-auto gap-2 px-3`, label `text-xs font-medium`. | @spacedrive/primitives@0.2.3:src/CircleButton.tsx:7-86 |

Dark vs light: the shell and all pages use semantic tokens, so they follow whatever theme class is on `<html>`. But the Settings window never applies the saved theme on load (see Behavior 4), so in practice it renders with the default dark tokens.

### Behavior
1. Clicking a nav item sets the current page immediately (no animation other than color transitions) (spacedriveapp/spacedrive-interface:packages/interface/src/routes/settings/index.tsx:69-71, 209-213@5bb883a).
2. Selecting About switches the window into an all-black presentation: window, nav and border go black over 500ms, nav items and heading switch to white alpha colors over 300 to 500ms (spacedriveapp/spacedrive-interface:packages/interface/src/routes/settings/index.tsx:76-84, 113-148, 186-206@5bb883a). Leaving About reverses it.
3. Version button: click copies `status.version` (without the "v") to the clipboard. On success the label reads "Copied" for 2000ms, then returns to `v<version>`. Clipboard failure is ignored silently (spacedriveapp/spacedrive-interface:packages/interface/src/routes/settings/index.tsx:95-101, 121-137@5bb883a).
4. Build date: `new Date(status.built_at)` formatted with `toLocaleDateString(undefined, {year: "numeric", month: "short", day: "numeric"})`, for example "Built Dec 4, 2026" in en-US. If the date does not parse, the raw string is shown (spacedriveapp/spacedrive-interface:packages/interface/src/routes/settings/index.tsx:105-112@5bb883a).
5. Theme in the Settings window: `Settings` does not call `useTheme()` (only `Shell` does, spacedriveapp/spacedrive-interface:packages/interface/src/Shell.tsx:33@5bb883a). Neither `index.html` sets a theme class. So the Settings window opens in the default dark palette whatever the saved theme is, and only changes if you click a theme tile on the Appearance page (which calls `applyTheme` locally).
6. `<Dialogs/>` is mounted so pages can open primitives dialogs (used by Connected Apps' revoke dialog). `ReactQueryDevtools` is mounted with its button at bottom right; the package renders nothing in production builds (spacedriveapp/spacedrive-interface:packages/interface/src/routes/settings/index.tsx:240-246@5bb883a).
7. Settings commit on change. There is no Save, Apply, Cancel or Done button anywhere except the Cloud Captions form on Models. Text fields on General commit on blur.

### Source
| Part | Citation |
|---|---|
| Nav entries | spacedriveapp/spacedrive-interface:packages/interface/src/routes/settings/index.tsx:39-50@5bb883a |
| Nav item | spacedriveapp/spacedrive-interface:packages/interface/src/routes/settings/index.tsx:58-91@5bb883a |
| Footer | spacedriveapp/spacedrive-interface:packages/interface/src/routes/settings/index.tsx:93-149@5bb883a |
| Page switch | spacedriveapp/spacedrive-interface:packages/interface/src/routes/settings/index.tsx:151-178@5bb883a |
| Shell frame | spacedriveapp/spacedrive-interface:packages/interface/src/routes/settings/index.tsx:180-222@5bb883a |
| Root component | spacedriveapp/spacedrive-interface:packages/interface/src/routes/settings/index.tsx:228-247@5bb883a |
| Layout kit | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/Layout.tsx:9-241@5bb883a |
| Config hooks | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/useConfig.ts:1-71@5bb883a |

### Wire ops
| Op string sent | Input | Output fields read | Hook and call site |
|---|---|---|---|
| `query:core.status` | `{}` (Empty) | `version`, `built_at` | `useCoreQuery({type: "core.status"})` spacedriveapp/spacedrive-interface:packages/interface/src/routes/settings/index.tsx:94@5bb883a |

Shared config hooks used by most pages (spacedriveapp/spacedrive-interface:packages/interface/src/Settings/useConfig.ts@5bb883a):
- `useAppConfig()`: `query:config.app.get` (input `null`, output `AppConfigOutput`) and `action:config.app.update.input` (input `UpdateAppConfigInput`, every field optional, output `{success, message, requires_restart}`). After a successful update it refetches the config (spacedriveapp/spacedrive-interface:packages/interface/src/Settings/useConfig.ts:15-39@5bb883a). Strings: spacedriveapp/spacedrive-interface:packages/ts-client/src/generated/types.ts:9676@5bb883a and 9531.
- `useLibraryConfig()`: `query:config.library.get` (input `null`, output `LibrarySettingsOutput`, enabled only when a library is selected) and `action:config.library.update.input` (input `UpdateLibraryConfigInput`, output `{success, message}`), refetch on success (spacedriveapp/spacedrive-interface:packages/interface/src/Settings/useConfig.ts:41-71@5bb883a). Strings: spacedriveapp/spacedrive-interface:packages/ts-client/src/generated/types.ts:9730@5bb883a and 9596. Library queries and mutations carry the current library id automatically (spacedriveapp/spacedrive-interface:packages/ts-client/src/hooks/useQuery.ts:62-96@5bb883a).
- `config.app.update` emits one `ConfigChanged { field }` event per changed field (core/src/ops/config/app/update.rs:476-483@723724b).

### Replicate
- [ ] **R-SET-8** Nav column 192px, sidebar tokens, 52px top spacer, "Settings" heading 20px semibold with 14px side padding and 16px bottom padding (2. Looks).
- [ ] **R-SET-9** Ten nav items in the listed order, flat, 32px tall, 8px radius, Phosphor bold 16px icons at 60% opacity (2. Looks table).
- [ ] **R-SET-10** Selected and hover colors per state, 300ms color transition (2. Looks).
- [ ] **R-SET-11** Footer shows `v<version>` button and "Built <locale date>"; click copies the bare version and shows "Copied" for 2s (2. Behavior 3-4).
- [ ] **R-SET-12** Footer hidden until core.status loads (2. Looks).
- [ ] **R-SET-13** Content column: scrolls independently, max width 672px, 24px padding, 28px between sections, left aligned (2. Looks).
- [ ] **R-SET-14** Section header outside the card, title 12.8px semibold, description 12px faint; optional right-side action (2. Looks table).
- [ ] **R-SET-15** Row: 16px x 14px padding, label 12.8px, description 11.2px faint, control right aligned, 1px hairlines between rows (2. Looks table).
- [ ] **R-SET-16** Switch sm 34 x 20, 12px thumb, 14px travel, accent when on (2. Looks controls).
- [ ] **R-SET-17** Select sm 25px tall, item-aligned popup, accent highlight, check mark on current (2. Looks controls).
- [ ] **R-SET-18** Loading skeleton: two pulsing sections of 3 and 2 rows (2. Looks table).
- [ ] **R-SET-19** About page turns window, nav and footer black with white alpha text, 500ms transition (2. Behavior 2).
- [ ] **R-SET-20** Changes commit immediately; no Save button except Cloud Captions (2. Behavior 7).

### Known gaps
- **G-SET-5** The Settings window ignores the saved theme on open (2. Behavior 5). This is a bug for light-theme users; GPUI should apply the saved theme in every window and follow `ConfigChanged` like the main window does.
- **G-SET-6** Disabled Switch has no visual difference (@spacedrive/primitives@0.2.3:src/Switch.tsx:13-31). Bug in the primitive; GPUI should dim disabled switches.
- **G-SET-7** Nav has no keyboard navigation beyond Tab, no search, and no grouping. Known gap.
- **G-SET-8** No dedicated focus ring on nav items. Known gap.

### States to compare in the React app
- Settings shell on General, dark theme: web `/settings/general?library=<demo library id>` (or click the sidebar gear).
- Same, light theme: choose Light on Appearance first, then reopen and note that the window comes back dark (this documents the bug).
- Nav hover state on an unselected item.
- Footer showing "Copied" right after clicking the version.
- Skeleton: open `/settings/advanced` and capture before config loads (throttle the network in devtools).

## 3. General

### Looks
Four sections (spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/GeneralSettings.tsx:178-271@5bb883a):
1. "Device", description "How this device identifies itself to others on your network." A padded card (16px) holding two stacked fields with 16px between them (`space-y-4`).
   - Field anatomy (spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/GeneralSettings.tsx:40-63@5bb883a): label `text-sm text-ink`, description `mt-0.5 mb-2 text-tiny leading-snug text-ink-faint`, then a full-width Input (36px). The slug field uses a monospace input font.
2. "Storage", description "Where Spacedrive keeps its libraries, indexes and caches." Padded card with a SettingsValue (mono 12px path, truncated) and, below it right aligned, a gray sm button "Reveal in Finder" (only when the platform implements `revealFile`, so Tauri only). The value reads "Loading..." until a path is known (spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/GeneralSettings.tsx:205-226@5bb883a).
3. "Command Line", description "Use Spacedrive from a terminal with the sd command." Tauri only (`platform.platform === "tauri"`). One row "Command Line Tool" with a status sentence as its description and one button, plus optional notes below the row in `px-4 pb-3 text-tiny` faint text (spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/GeneralSettings.tsx:113-150, 228-237@5bb883a).
4. "Reset", description "Destructive actions that cannot be undone." One row "Reset All Data", description "Permanently delete all libraries, settings and cached data", with a red button (`variant="colored"`, `border-status-error bg-status-error`, white text) labelled "Reset", or "Resetting..." while pending. After the call, a `px-4 py-3` row shows the server message or error in tiny faint text (spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/GeneralSettings.tsx:239-268@5bb883a).

No skeleton on this page; fields show empty values until `core.status` loads.

### Behavior
Controls:

| Control | Type | Label / text (verbatim) | Default | Wired to | Status |
|---|---|---|---|---|---|
| Device Name | text field, commit on blur | "Device Name" / "User-friendly name for this device", placeholder "My Computer" | the device's name from `core.status.device_info.name` | `action:device.update.input` `{name}` | wired |
| Device Slug | text field, mono, commit on blur | "Device Slug" / "Unique identifier for this device (alphanumeric and hyphens only)", placeholder "my-computer" | `device_info.slug` | `action:device.update.input` `{slug}` | wired |
| Data directory | read-only value | path | `config.data_dir` from config.app.get, else `core.status.system.data_directory` | read only | wired (display) |
| Reveal in Finder | button | "Reveal in Finder" | disabled while path empty | Tauri `reveal_file` command (spacedriveapp/spacedrive-interface:apps/tauri/src/platform.ts:113-115@5bb883a) | local-only (native) |
| Command Line Tool | button | "Install" / "Reinstall" / "Uninstall" (and "Installing..." / "Uninstalling...") | per `cli.status` | `action:cli.install.input`, `action:cli.uninstall.input` | wired |
| Reset All Data | button with confirm | "Reset" | enabled | `action:core.reset.input` `{confirm: true}` | wired |

Field rules (spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/GeneralSettings.tsx:33-61@5bb883a): while unfocused the field shows the server value; on focus it copies the server value into a draft; on blur it trims the draft and calls the commit only when the trimmed value is non-empty and differs from the server value. Enter does not commit (no key handler; the browser does nothing on Enter in a lone input). An empty field on blur silently reverts. After a successful `device.update` the page refetches `core.status` (spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/GeneralSettings.tsx:157-161@5bb883a). Errors from `device.update` (for example "Device slug can only contain letters, numbers, and hyphens", core/src/ops/devices/update.rs:59-72@723724b) are not shown anywhere; the field just reverts to the server value.

Command Line Tool description text (spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/GeneralSettings.tsx:88-101@5bb883a), first match wins:
1. no status or no link yet: "Checking for the sd command..."
2. `!data.bundled`: "This build of Spacedrive has no command line tool beside its daemon."
3. `link.kind === "not_installed"`: "Install the sd command to use Spacedrive from a terminal."
4. `link.kind === "bundled"`: "<link.path> runs the command line tool in this app."
5. otherwise (`other`): "<link.path> points somewhere else (<target>). Reinstall to use the version that matches this app." The parenthesis appears only when a target exists.

Button choice (spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/GeneralSettings.tsx:116-138@5bb883a): `bundled` link shows gray "Uninstall"; otherwise accent "Install", or "Reinstall" when `link.kind === "other"`. Install is disabled when busy or when `data.bundled` is null. Both refetch `cli.status` on success.

Notes under the row (spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/GeneralSettings.tsx:103-111@5bb883a), each shown when present:
- `install.data.fell_back`: "Administrator access was not granted, so sd was linked in your home folder instead."
- `install.data.shadowed_by`: "<shadowed_by> still runs another copy and comes first on the default PATH. Put ~/.local/bin before /usr/local/bin in your PATH, or reinstall and allow administrator access."
- `status.path_hint`: "Add <path_hint> to your PATH if your shell cannot find sd."
- any install, uninstall or status error message.

Reset (spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/GeneralSettings.tsx:168-176@5bb883a): opens `platform.confirm` with "This will permanently delete all libraries, settings, and cached data. The app will need to be restarted. Are you sure?". Web and macOS/Linux Tauri use `window.confirm`; Tauri on Windows uses the Tauri dialog plugin `ask` with title "Spacedrive" and kind warning (spacedriveapp/spacedrive-interface:apps/tauri/src/platform.ts:91-107@5bb883a, spacedriveapp/spacedrive-interface:apps/web/src/platform.ts:35-37@5bb883a). On confirm it sends `{confirm: true}`. The daemon deletes the data directory contents and answers "All data has been reset. Please restart the app." (core/src/ops/core/reset/action.rs:18-102@723724b). The UI does not restart or close anything.

### Source
| Part | Citation |
|---|---|
| Field | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/GeneralSettings.tsx:15-64@5bb883a |
| Command line tool | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/GeneralSettings.tsx:70-151@5bb883a |
| Page | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/GeneralSettings.tsx:153-271@5bb883a |
| Reset confirm text | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/GeneralSettings.tsx:168-176@5bb883a |
| Device validation | core/src/ops/devices/update.rs:45-72@723724b |

### Wire ops
| Op string | Input | Output fields read | Call site |
|---|---|---|---|
| `query:core.status` | `{}` | `device_info.name`, `device_info.slug`, `system.data_directory` | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/GeneralSettings.tsx:155@5bb883a |
| `query:config.app.get` | `null` | `data_dir` | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/GeneralSettings.tsx:156@5bb883a via spacedriveapp/spacedrive-interface:packages/interface/src/Settings/useConfig.ts:20@5bb883a |
| `action:device.update.input` | `UpdateDeviceInput {name?: string \| null, slug?: string \| null}` | none (refetch status) | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/GeneralSettings.tsx:157-161, 191, 199@5bb883a |
| `query:cli.status` | `CliStatusInput {}` | `CliInstallStatus {bundled, link: {kind, path?, target?}, path_hint}` | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/GeneralSettings.tsx:71@5bb883a |
| `action:cli.install.input` | `CliInstallInput {}` | `CliInstallOutput {status, fell_back, shadowed_by}` | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/GeneralSettings.tsx:72-76, 130@5bb883a |
| `action:cli.uninstall.input` | `CliUninstallInput {}` | `CliInstallStatus` | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/GeneralSettings.tsx:77-81, 121@5bb883a |
| `action:core.reset.input` | `ResetDataInput {confirm: boolean}` | `ResetDataOutput {success, message}` | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/GeneralSettings.tsx:162, 173, 258-264@5bb883a |

Wire strings: spacedriveapp/spacedrive-interface:packages/ts-client/src/generated/types.ts:9679, 9676, 9534, 9675, 9529, 9530@5bb883a, 9533.

### Replicate
- [ ] **R-SET-21** Device section: two stacked fields, name and mono slug, commit on blur only when trimmed value is non-empty and changed (3. Behavior).
- [ ] **R-SET-22** While a field is unfocused it mirrors the server value (3. Behavior).
- [ ] **R-SET-23** Storage section shows the data directory in a mono read-only box; "Reveal in Finder" only where the platform can reveal (3. Looks).
- [ ] **R-SET-24** Command Line section only on desktop; five description states, three button states, four possible notes (3. Behavior).
- [ ] **R-SET-25** Reset button styled with status-error fill; confirm text verbatim; message row after completion (3. Looks, 3. Behavior).

### Known gaps
- **G-SET-9** `device.update` errors are swallowed; the field silently reverts. Bug; GPUI should show the error (keep the commit-on-blur behavior).
- **G-SET-10** Button text "Reveal in Finder" is shown on every desktop OS, including Windows and Linux. Known gap; GPUI should use the platform's name (Finder, File Explorer, file manager) only if the team agrees; otherwise replicate as-is.
- **G-SET-11** Reset All Data is offered in the web client too, against the server's daemon. Keep behavior but flag it.
- **G-SET-12** Reset leaves the app running against a wiped data directory with only a text message. Known gap.
- **G-SET-13** No "Open at login", default library, or default start location setting here. See section 13.

### States to compare in the React app
- General page, web: `/settings/general?library=<id>` (Storage shows no Reveal button, no Command Line section on web).
- General page on Tauri (shows Reveal in Finder and Command Line). Capture on desktop if possible.
- Device Name field focused with an edit in progress.
- Reset row after cancelling the confirm (no message) and the confirm dialog itself.

## 4. Appearance

### Looks
Three sections (spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/AppearanceSettings.tsx:75-249@5bb883a):

1. "Layout", description "Choose how navigation and content share your window. Saved on this device." A padded card with a 2-column grid, 16px gap, two option buttons (spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/AppearanceSettings.tsx:77-165@5bb883a):
   - Each option is a vertical stack with 8px gap: a 112px-tall preview (`h-28`), then the name (`text-sm font-medium text-ink`) and description (`text-xs text-ink-faint`).
   - Preview frame: `rounded-lg border-2 p-2 gap-2`, border `border-accent` when selected, else `border-app-line` with hover `border-app-active`. Inset preview background `bg-sidebar`; Floating preview background `bg-app`.
   - Preview contents: a sidebar column at 25% width (four 4px bars at `bg-sidebar-ink/15`, a title bar at `bg-sidebar-ink/30` half width); a content area with a 2/3 width bar `bg-ink/20` and a 3 x 2 grid of 16px tiles at `bg-accent/25`; and an inspector column at 25% width with a 20px block `bg-ink/10` and a bar `bg-ink/20`. In Inset, content and inspector sit in one bordered `bg-app` sheet with a left border before the inspector. In Floating, sidebar and inspector are separate `bg-sidebar/65 rounded-md` panels.
   - Options and copy: `inset` "Inset content" / "Keep files and their inspector together in one sheet."; `floating` "Floating panels" / "Float navigation and the inspector over the window." (spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/AppearanceSettings.tsx:37-48@5bb883a).
   - Focus: `ring-2 ring-accent ring-offset-2 ring-offset-app-box` on the whole option.
2. "Theme", description "Match Spacedrive to your system theme or pick a fixed look." A padded card with a 4-column grid, 12px gap, eight tiles (spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/AppearanceSettings.tsx:167-232@5bb883a):
   - Tile: a 5:3 preview with `rounded-lg border-2` (accent when selected, `app-line` otherwise, hover `app-active`, 150ms transition), filled with the theme's surface color and two bars (75% width and 50% width, 4px tall; `bg-black/20` and `bg-black/10` on Light, `bg-white/25` and `bg-white/10` on the rest). Name below in `text-xs font-medium`, `text-ink` when selected, else `text-ink-faint`.
   - Tiles and preview surfaces (spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/AppearanceSettings.tsx:26-35@5bb883a):

     | id | Name | Preview surface |
     |---|---|---|
     | system | System | `bg-app` (current theme's app color) |
     | light | Light | `bg-white` |
     | dark | Dark | hsl(235, 15%, 13%) |
     | midnight | Midnight | hsl(240, 30%, 4%) |
     | noir | Noir | hsl(0, 0%, 3%) |
     | slate | Slate | hsl(220, 8%, 9%) |
     | nord | Nord | hsl(220, 18%, 12%) |
     | mocha | Mocha | hsl(25, 18%, 10%) |
   - Tiles are `role="radio"` with `aria-label="Select theme: <Name>"`.
3. "Language", description "Interface language for Spacedrive." One SelectSettingItem "Language" / "Select your preferred language" with options in this order: English (en), Deutsch (de), Español (es), Français (fr), Italiano (it), 日本語 (ja), 한국어 (ko), Português (pt), Русский (ru), 中文 (zh) (spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/AppearanceSettings.tsx:50-61, 234-247@5bb883a).

No skeleton: before config loads, Theme shows System selected and Language shows English (spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/AppearanceSettings.tsx:67-68@5bb883a).

### Behavior
| Control | Default | Wired to | Effect | Status |
|---|---|---|---|---|
| Layout option | `inset` | localStorage key `spacedrive-shell-layout`, values `inset` or `floating`; anything else reads as `inset` (spacedriveapp/spacedrive-interface:packages/interface/src/stores/shellLayoutStore.ts:3-11@5bb883a) | ShellLayout reads it through `useShellLayout()` (spacedriveapp/spacedrive-interface:packages/interface/src/ShellLayout.tsx:37@5bb883a). Other windows on the same origin update through the `storage` event (spacedriveapp/spacedrive-interface:packages/interface/src/stores/shellLayoutStore.ts:27-45@5bb883a). | local-only (works) |
| Theme tile | `system` (core/src/config/mod.rs:134-141@723724b) | `action:config.app.update.input` `{theme}`; daemon accepts only system, light, dark, midnight, noir, slate, nord, mocha (core/src/ops/config/app/update.rs:179-190@723724b) | Calls `applyTheme(id)` in the Settings window immediately, then persists. The main window's `useTheme` receives `ConfigChanged {field: "theme"}`, refetches and applies (spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useTheme.ts:66-107@5bb883a). | wired |
| Language | `en` | `action:config.app.update.input` `{language}`; daemon requires a two-letter lowercase code (core/src/ops/config/app/update.rs:192-199@723724b) | Nothing reads `preferences.language`; the interface has no i18n. | wired-but-no-consumer |

`applyTheme` (spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useTheme.ts:4-40@5bb883a): maps the id to a class on `<html>`: light `vanilla-theme`, dark none, midnight `midnight-theme`, noir `noir-theme`, slate `slate-theme`, nord `nord-theme`, mocha `mocha-theme`. `system` resolves through `prefers-color-scheme: dark` to dark or light. The function removes all theme classes, then adds the new one. While the saved theme is `system`, the main window listens for OS scheme changes and re-applies (spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useTheme.ts:109-125@5bb883a). The Settings window has no such listener.

### Source
| Part | Citation |
|---|---|
| Theme list | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/AppearanceSettings.tsx:17-35@5bb883a |
| Layout list | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/AppearanceSettings.tsx:37-48@5bb883a |
| Languages | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/AppearanceSettings.tsx:50-61@5bb883a |
| Theme change handler | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/AppearanceSettings.tsx:70-73@5bb883a |
| Layout section | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/AppearanceSettings.tsx:77-165@5bb883a |
| Theme section | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/AppearanceSettings.tsx:167-232@5bb883a |
| Language section | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/AppearanceSettings.tsx:234-247@5bb883a |
| Theme class map | spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useTheme.ts:4-40@5bb883a |
| Theme follow in main window | spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useTheme.ts:55-126@5bb883a, spacedriveapp/spacedrive-interface:packages/interface/src/Shell.tsx:33@5bb883a |
| Layout store | spacedriveapp/spacedrive-interface:packages/interface/src/stores/shellLayoutStore.ts:1-64@5bb883a |
| Docs on layout | spacedriveapp/spacedrive-interface:docs/react/ui/explorer.mdx:8-18@5bb883a |

### Wire ops
| Op string | Input | Output fields read | Call site |
|---|---|---|---|
| `query:config.app.get` | `null` | `preferences.theme`, `preferences.language` | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/AppearanceSettings.tsx:64-68@5bb883a |
| `action:config.app.update.input` | `{theme: string}` or `{language: string}` | none | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/AppearanceSettings.tsx:72, 243@5bb883a |
| Event `ConfigChanged {field}` (subscription filter `event_types: ["ConfigChanged"]`) | n/a | `field === "theme"` triggers refetch | spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useTheme.ts:73-100@5bb883a (main window only) |

### Replicate
- [ ] **R-SET-26** Two layout cards with the miniature previews as described, accent border on the selected one, saved per device, default Inset (4. Looks, 4. Behavior).
- [ ] **R-SET-27** Layout change applies live to every open window of this client (4. Behavior).
- [ ] **R-SET-28** Eight theme tiles in order System, Light, Dark, Midnight, Noir, Slate, Nord, Mocha, 4 columns, 5:3 previews with the listed surface colors (4. Looks).
- [ ] **R-SET-29** Clicking a theme applies it at once and persists through config.app.update; main window follows via ConfigChanged (4. Behavior).
- [ ] **R-SET-30** System follows the OS scheme live (4. Behavior).
- [ ] **R-SET-31** Language select with the ten languages in native names, persisted (4. Looks).

### Known gaps
- **G-SET-14** Language persists but changes nothing. Placeholder feature. GPUI should keep the control (it is user-visible) and mark it as not yet effective, or hide it only with a maintainer's agreement.
- **G-SET-15** The Settings window does not apply the saved theme when it opens, and does not follow OS scheme changes. Bug (section 2).
- **G-SET-16** "System" tile preview uses `bg-app` of whatever theme is active, so it shows the dark color in the Settings window even when the OS is light. Cosmetic.
- **G-SET-17** No accent color, font size, density, sidebar icon size, or reduced-motion setting. See section 13.

### States to compare in the React app
- Appearance page with Inset selected (default): `/settings/appearance`.
- Appearance page with Floating selected (click it), plus the main window in Floating layout.
- Each theme selected once, capturing the Settings window after the click (8 shots; Light is the most important).
- Language select open (click the select).

## 5. Library

### Looks
States (spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/LibrarySettings.tsx:51-70@5bb883a):
- No library selected: one section "Library" / "Configure settings for the current library." with an empty-state card "No library selected" / "Open or create a library to configure it."
- Loading: SettingsSkeleton.
- Loaded: four sections of toggle and select rows (spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/LibrarySettings.tsx:74-180@5bb883a).

Thumbnail Quality row (spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/LibrarySettings.tsx:16-49@5bb883a): the control is a 176px-wide (`w-44`) group with a Slider (flex 1) and the numeric value at the right (`w-7 text-right text-xs tabular-nums text-ink-dull`), 12px gap.

### Behavior
| Section (title / description) | Control | Label / description (verbatim) | Default | Wire field | Consumer | Status |
|---|---|---|---|---|---|---|
| Media / "How Spacedrive previews and understands your files." | toggle | "Generate Thumbnails" / "Create preview images for media files" | true | `generate_thumbnails` | none found in core | wired-but-no-consumer |
| | slider 1..100 step 1 | "Thumbnail Quality" / "Quality setting for generated thumbnails (1-100)" | 85 | `thumbnail_quality` (daemon rejects 0 and >100) | none; thumbnails use a hardcoded WebP quality of 80 (core/src/service/thumbs/sidecars.rs:61, 331@723724b) | wired-but-no-consumer |
| | toggle | "AI Tagging" / "Enable AI-powered automatic tagging" | false | `enable_ai_tagging` | none | wired-but-no-consumer |
| Sync & Security / "How this library travels between your devices." | toggle | "Sync Enabled" / "Sync this library across devices" | false | `sync_enabled` | none; sync uses the per-device `sync_enabled` column, not this setting | wired-but-no-consumer |
| | toggle | "Encryption" / "Encrypt library data at rest" | false | `encryption_enabled` | none | wired-but-no-consumer |
| Adding content / "What Add to Library starts from. Each add can change these for itself; changing them here never moves an existing catalog." | select | "Store catalog" / "In the library keeps it under the Spacedrive data folder; on source writes it beside the files, in .spacedrive, so it travels with the drive." Options: In library (`in_library`), On source (`on_source`) | `in_library` | `adding.placement` | Add to Library resolves defaults from these (core/src/library/config.rs:142-153@723724b, core/src/ops/sources/track/action.rs:213, 426@723724b); the Add to Library modal preloads them (spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/AddToLibraryModal.tsx:356, 386@5bb883a) | wired |
| | toggle | "Keep an Offline Copy" / "For an on-source catalog, keep a replica in the library so it answers while the drive is unplugged" | true | `adding.keep_offline_copy` | same | wired |
| | toggle | "Capture Everything" / "Record system files, .git and dev directories instead of skipping them" | false | `adding.unfiltered` | same | wired |
| | toggle | "Identify Content" / "Hash each file once a walk lands, for duplicates and integrity checks" | true | `adding.identify_content` | same | wired |
| Auto-Tracking / "Which volumes are added to this library on sight." | toggle | "System Volumes" / "Automatically track system drives" | true | `auto_track_system_volumes` | startup indexing checks it (core/src/ops/indexing/startup.rs:95@723724b) | wired |
| | toggle | "External Volumes" / "Automatically track external drives when connected" | false | `auto_track_external_volumes` | volume monitor checks it on connect (core/src/service/volume_monitor.rs:178@723724b) | wired |

Defaults: core/src/library/config.rs:229-251@723724b (LibrarySettings) and 155-164 (AddDefaults). The UI also fills missing `adding` fields with built-in defaults through `libraryDefaults` (spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/addToLibrary.ts:50-59@5bb883a).

Interaction rules:
- Each toggle sends a one-field patch on change and the page refetches config on success (spacedriveapp/spacedrive-interface:packages/interface/src/Settings/useConfig.ts:53-57@5bb883a). There is no optimistic state; the switch shows the server value, so it flips after the round trip.
- Adding-content controls send a nested patch, for example `{adding: {placement: "on_source"}}` (spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/LibrarySettings.tsx:129-151@5bb883a).
- Slider: dragging updates a local value (handle and number follow the pointer); the value is sent only on release (`onValueCommit`). Once touched, the local value stays authoritative for the life of the page (spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/LibrarySettings.tsx:23-41@5bb883a).
- "Keep an Offline Copy" stays enabled even when placement is In library, where it has no meaning.

### Source
| Part | Citation |
|---|---|
| Quality slider | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/LibrarySettings.tsx:16-49@5bb883a |
| Empty and loading | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/LibrarySettings.tsx:51-70@5bb883a |
| Media | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/LibrarySettings.tsx:76-98@5bb883a |
| Sync & Security | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/LibrarySettings.tsx:100-118@5bb883a |
| Adding content | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/LibrarySettings.tsx:120-154@5bb883a |
| Auto-Tracking | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/LibrarySettings.tsx:156-178@5bb883a |
| Update validation | core/src/ops/config/library/update.rs:99-107@723724b |

### Wire ops
| Op string | Input | Output fields read | Call site |
|---|---|---|---|
| `query:config.library.get` | `null` (library id added by the client) | `generate_thumbnails, thumbnail_quality, enable_ai_tagging, sync_enabled, encryption_enabled, auto_track_system_volumes, auto_track_external_volumes, adding {placement, keep_offline_copy, unfiltered, identify_content}` | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/LibrarySettings.tsx:52@5bb883a via spacedriveapp/spacedrive-interface:packages/interface/src/Settings/useConfig.ts:49-52@5bb883a |
| `action:config.library.update.input` | `UpdateLibraryConfigInput` (all optional): the field touched, or `adding: AddOverrides` with one field | `{success, message}` ignored | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/LibrarySettings.tsx:85-174@5bb883a |

### Replicate
- [ ] **R-SET-32** No-library empty state with verbatim copy; skeleton while loading (5. Looks).
- [ ] **R-SET-33** Four sections and eleven controls in the listed order with verbatim labels and descriptions (5. Behavior table).
- [ ] **R-SET-34** Thumbnail Quality: 176px slider group, live number while dragging, commit on release (5. Behavior).
- [ ] **R-SET-35** Store catalog select with In library / On source (5. Behavior table).
- [ ] **R-SET-36** Toggles reflect server state after each update (5. Behavior).

### Known gaps
- **G-SET-18** Generate Thumbnails, Thumbnail Quality, AI Tagging, Sync Enabled and Encryption persist but change nothing in core. GPUI should render them identically (they are user-visible) and the parity doc should flag them as no-op controls; do not invent behavior for them.
- **G-SET-19** "Encryption: Encrypt library data at rest" claims a capability that does not exist. Misleading copy; flag for product.
- **G-SET-20** Library name, description and delete/export library are not on this page. See section 13.

### States to compare in the React app
- Library page loaded: `/settings/library?library=<demo library id>`.
- Library page with no library: `/settings/library` (no query string).
- Store catalog select open.
- Thumbnail Quality slider mid-drag.

## 6. Indexer

### Looks
Same three states as Library: no library (section "Indexer" / "Configure what files are indexed in your library.", empty state "No library selected" / "Open or create a library to configure its indexer."), skeleton, loaded (spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/IndexerSettings.tsx:14-30@5bb883a). Loaded page has two sections of toggle rows (spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/IndexerSettings.tsx:34-88@5bb883a).

### Behavior
| Section | Label / description (verbatim) | Default | Wire field | Status |
|---|---|---|---|---|
| Exclusions / "Paths the indexer walks past without recording." | "Skip System Files" / "Ignore OS system files and directories" | true | `no_system_files` | wired-but-no-consumer |
| | "Skip Git Repositories" / "Ignore .git directories" | true | `no_git` | wired-but-no-consumer |
| | "Skip Dev Directories" / "Ignore node_modules, vendor, target, etc." | true | `no_dev_dirs` | wired-but-no-consumer |
| | "Skip Hidden Files" / "Ignore files starting with a dot" | false | `no_hidden` | wired-but-no-consumer |
| Filters / "Narrow what gets indexed within the paths above." | "Respect .gitignore" / "Honor .gitignore files when indexing" | true | `gitignore` | wired-but-no-consumer |
| | "Only Index Images" / "Only index image files (photos, graphics)" | false | `only_images` | wired-but-no-consumer |

Defaults: core/src/library/config.rs:254-288@723724b. Patch shape is flat, for example `{no_git: false}` (spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/IndexerSettings.tsx:45-83@5bb883a).

Why no consumer: the stored `settings.indexer` struct is never read outside the config ops (`rg "settings\.indexer"` finds only core/src/library/config.rs:71@723724b). Index jobs take their `rule_toggles` from `RuleToggles::default()` or `RuleToggles::none()` (core/src/ops/indexing/job.rs:85, 114@723724b; core/src/ops/sources/track/action.rs:559@723724b; core/src/ops/volumes/index/map.rs:125@723724b; core/src/ops/indexing/volume_index.rs:1547-1555@723724b). The per-source "Capture Everything" (`unfiltered`) on the Library page is what actually chooses between filtered and unfiltered walks.

### Source
| Part | Citation |
|---|---|
| States | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/IndexerSettings.tsx:11-30@5bb883a |
| Exclusions | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/IndexerSettings.tsx:36-66@5bb883a |
| Filters | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/IndexerSettings.tsx:68-86@5bb883a |

### Wire ops
| Op string | Input | Output fields read | Call site |
|---|---|---|---|
| `query:config.library.get` | `null` | `indexer {no_system_files, no_git, no_dev_dirs, no_hidden, gitignore, only_images}` | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/IndexerSettings.tsx:12, 32@5bb883a |
| `action:config.library.update.input` | one of the six boolean fields | ignored | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/IndexerSettings.tsx:45-83@5bb883a |

### Replicate
- [ ] **R-SET-37** Two sections, six toggles, verbatim copy, defaults as listed (6. Behavior).
- [ ] **R-SET-38** No-library and skeleton states (6. Looks).

### Known gaps
- **G-SET-21** Every control on this page is a no-op today. GPUI should replicate the page visually and the parity doc should list it as a known gap; do not make the toggles drive indexing without a core change.
- **G-SET-22** "Skip Hidden Files" here is about indexing, not about showing hidden files in the explorer. There is no "Show hidden files" display setting anywhere (section 13).

### States to compare in the React app
- Indexer page loaded: `/settings/indexer?library=<id>`.
- Indexer page with no library: `/settings/indexer`.

## 7. Services

### Looks
Two sections (spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ServicesSettings.tsx:189-286@5bb883a).

1. "External Tools", description "Optional software installed on this device that adds media capabilities without increasing the Spacedrive download." Right slot: gray sm button with Phosphor ArrowClockwise 14px and "Check again"; the icon spins while the list is fetching; disabled while fetching or installing (spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ServicesSettings.tsx:191-207@5bb883a).
   - Loading: padded card with a spinning CircleNotch 16px and "Checking this device..." in `text-xs text-ink-faint` (208-214).
   - Error: SettingsNote "Spacedrive could not inspect external tools: <message>" (215-218).
   - Empty: empty state "No external tools registered" / "This build does not currently use optional host software." (237-242).
   - List: a card with hairline dividers, one ExternalToolCard per tool (219-236).
   - ExternalToolCard (42-152): `px-4 py-4 space-y-3`. Header row: status icon 16px filled (CheckCircle `text-status-success` when ready, WarningCircle `text-status-warning` otherwise), name `text-sm font-medium`, below it `text-tiny text-ink-faint` showing the version, "Available" when no version, or "Not found on this device". Right side: one gray sm button per available installer, labelled by the server (`option.label`), or a spinner plus "Installing..." while installing. When available: path in a mono `text-tiny` pill (`rounded-md bg-app-input px-2.5 py-1.5`, truncated, full path in tooltip) and capability chips (`rounded-full bg-app-input px-2 py-1 text-tiny text-ink-dull`) labelled "Video thumbnails", "Timeline previews", "Media metadata" (31-35, 110-131). Extra lines: when not available and no installer, "Install <name> through your system package manager, then check again. Spacedrive will discover it without changing the app bundle." (133-138); when FFmpeg is present but lacks the thumbstrip capability, a warning line "FFprobe was not found beside FFmpeg. Video thumbnails will work, but timeline previews and media metadata are unavailable." in `text-status-warning` (139-144); install errors in `text-status-error` (145-149).
2. "Background Services", description "Daemon subsystems that run while Spacedrive is open." Four toggle rows, then a SettingsNote "Some of these changes take effect after the daemon restarts." that appears only after an update answered `requires_restart: true` during this page visit (245-284).

Page shows the skeleton until app config loads (179).

### Behavior
| Control | Label / description (verbatim) | Default | Wire | Consumer | Status |
|---|---|---|---|---|---|
| Check again | button | n/a | refetch `query:tools.list` | n/a | wired |
| Install (per installer) | server label | n/a | confirm, then `action:tools.install.input` `{tool, installer, confirm: true}` | runs the package manager | wired |
| Networking | "Networking" / "Discover and connect to other devices on your network" | true | `networking_enabled` | core/src/service/mod.rs:123@723724b, core/src/lib.rs:315, 419@723724b | wired, restart |
| Volume Monitoring | "Volume Monitoring" / "Detect drives as they are connected and removed" | true | `volume_monitoring_enabled` | core/src/lib.rs:144@723724b, core/src/service/mod.rs:114@723724b | wired, restart |
| Filesystem Watcher | "Filesystem Watcher" / "Keep indexed sources in sync as files change on disk" | true | `fs_watcher_enabled` | core/src/service/mod.rs:107@723724b | wired, restart |
| Statistics Listener | "Statistics Listener" / "Collect library size and count statistics in the background" | true | `statistics_listener_enabled` | core/src/service/mod.rs:135@723724b | wired, restart |

Defaults: core/src/config/app_config.rs:240-248@723724b. Each of the four service fields sets `requires_restart = true` in the daemon (core/src/ops/config/app/update.rs:370-399@723724b).

Install flow (spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ServicesSettings.tsx:163-177@5bb883a): confirm text is `<label>? Spacedrive will run “<command>” on this device. The package manager controls the download and installation.` with curly quotes, where command is `brew install ffmpeg` for homebrew and `winget install --id Gyan.FFmpeg` for winget (37-40). On confirm the previous install state resets and the action runs; success refetches the tool list. A tool is "ready" when available and, for ffmpeg, when it also has the `video_thumbstrip` capability; install buttons show only when not ready and at least one installer is available (53-59).

The restart note never offers a restart action and disappears when you leave the page.

### Source
| Part | Citation |
|---|---|
| Capability labels, install commands | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ServicesSettings.tsx:31-40@5bb883a |
| Tool card | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ServicesSettings.tsx:42-152@5bb883a |
| Install confirm | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ServicesSettings.tsx:163-177@5bb883a |
| Restart flag | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ServicesSettings.tsx:157, 183-187, 279-283@5bb883a |
| External tools section | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ServicesSettings.tsx:191-243@5bb883a |
| Background services | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ServicesSettings.tsx:245-284@5bb883a |

### Wire ops
| Op string | Input | Output fields read | Call site |
|---|---|---|---|
| `query:tools.list` | `ToolListInput {}` | `tools[]: ExternalToolStatus {id, name, available, path, version, capabilities[], install_options[] {installer, label, available}}` | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ServicesSettings.tsx:158@5bb883a |
| `action:tools.install.input` | `ToolInstallInput {tool: "ffmpeg", installer: "homebrew" \| "winget", confirm: boolean}` | none (refetch) | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ServicesSettings.tsx:159-161, 174@5bb883a |
| `query:config.app.get` | `null` | `services {networking_enabled, volume_monitoring_enabled, fs_watcher_enabled, statistics_listener_enabled}` | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ServicesSettings.tsx:155, 181@5bb883a |
| `action:config.app.update.input` | one service boolean | `requires_restart` | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ServicesSettings.tsx:183-187@5bb883a |

Wire strings: spacedriveapp/spacedrive-interface:packages/ts-client/src/generated/types.ts:9707@5bb883a, 9565.

### Replicate
- [ ] **R-SET-39** External Tools section with "Check again" in the header right slot, spinning while fetching (7. Looks).
- [ ] **R-SET-40** Loading, error, empty and list states with verbatim copy (7. Looks).
- [ ] **R-SET-41** Tool card: status icon, version line, installer buttons, path pill, capability chips, FFprobe warning (7. Looks).
- [ ] **R-SET-42** Install confirm text verbatim per installer (7. Behavior).
- [ ] **R-SET-43** Four background service toggles, default on; restart note after any change that needs a restart (7. Behavior).

### Known gaps
- **G-SET-23** No way to restart the daemon from the restart note. Known gap.
- **G-SET-24** The restart note is page-local state and disappears on navigation even though the restart is still pending. Known gap.

### States to compare in the React app
- Services page with FFmpeg found: `/settings/services` on a machine with ffmpeg.
- Services page with FFmpeg missing (shows installers or the package-manager line).
- After toggling a service, the restart note.
- Tools loading state (throttle network).

## 8. Models

### Looks
Page order (spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ModelsSettings.tsx:534-590@5bb883a):
1. "Active Providers" / "What answers each kind of analysis. Analysis runs only when you start it." A rows card: "Speech to text" then one row per category in fixed order (Face recognition order below), each with a right-aligned `text-xs text-ink-dull` value (240-270).
2. Optional SettingsNote with the last action error message (549).
3. "Speech to Text" / "Transcribes the speech in videos and audio on this device." A divided card of model rows for Whisper models (551-556).
4. Then one of: SettingsNote "This build of Spacedrive cannot run on-device analysis models." (no inference), empty state "No analysis models available" / "This build has no models for faces, scenes, captions or text search yet.", or one section per category that has models (558-577). Category titles and descriptions (38-59):

   | Category | Title | Description |
   |---|---|---|
   | face_detection | Face detection | Finds faces in photos and video frames. |
   | face_embedding | Face recognition | Groups faces of the same person. |
   | scene_classification | Scene labels | Tags photos with places and settings like beach or kitchen. |
   | image_caption | Image captions | Writes a short description of a photo or shot. |
   | text_embedding | Text search | Matches searches to transcripts and captions by meaning. |
5. "Cloud Captions" / "Caption images through any service that speaks the OpenAI chat completions format, with your own key. Images leave this device only while this is on. The key is stored encrypted in the library and is never shown again." (579-588).

Model row (138-238): `px-4 py-3.5 space-y-2.5`. Title line: CheckCircle 16px filled `text-status-success` when installed, name `text-sm font-medium`, an "Active" pill (`rounded-full bg-accent/15 px-2 py-0.5 text-tiny text-accent`) when active. Description `text-tiny text-ink-faint`. Chips row (6px gap): size (formatted bytes), license (a link chip with hover `text-ink` when a URL exists), and "Installed" or "Not installed". Chip style `rounded-full bg-app-input px-2 py-1 text-tiny text-ink-dull` (130-136). Right button: gray "Cancel" while downloading, gray "Delete" when installed, accent "Download" otherwise (a spinning 14px CircleNotch replaces the label while the request is in flight). While downloading, a progress line below: ProgressBar and the percent (`w-10 text-right text-tiny tabular-nums`).

Cloud Captions card (272-395): a row "Use the cloud for captions" with a sm Switch; description "Used only when no local caption model is installed, and only for extensions that allow it." when configured, else "Save an endpoint, a model and a key first.". Below, `px-4 py-4 space-y-3`: three labelled inputs (label `text-xs text-ink-dull mb-1.5`): "Endpoint" (mono, placeholder "https://api.example.com/v1"), "Model" (mono, placeholder "Model name"), "API key" (PasswordInput, mono, autocomplete off, placeholder "Stored. Enter a new key to replace it." when a key exists, else "Key"). Error line in `text-status-error`. Buttons right aligned: gray "Remove key" (only when a key exists) and accent "Save".

States: error loading either list shows only a SettingsNote "Spacedrive could not list models: <message>" (427-435); while either list is missing, skeleton (436).

### Behavior
| Control | Wire | Status |
|---|---|---|
| Download (category model) | confirm, then `action:ai.models.download.input` `{model_id, accept_license: model.license}` | wired |
| Delete (category model) | confirm, then `action:ai.models.delete.input` `{model_id}` | wired |
| Download (Whisper) | confirm, then `action:models.whisper.download.input` `{model: <id without "whisper-">}` | wired |
| Delete (Whisper) | confirm, then `action:models.whisper.delete.input` `{model}` | wired |
| Cancel | `action:jobs.cancel.input` for each job id of that model, through `useJobs().cancel` | wired |
| Use the cloud for captions | `action:ai.cloud_caption.configure.input` with `enabled` | wired (disabled until endpoint, model and key are all set) |
| Save | same op with `base_url`, `model`, `api_key` (trimmed, empty becomes null) | wired (disabled unless something changed) |
| Remove key | same op with `clear_key: true` | wired |

Rules:
- Download confirm: `Download <name> (<size>)?` followed, when a license exists, by ` It is licensed <license>, and downloading it accepts that license.` Delete confirm: `Delete <name>? You can download it again later.` (439-457).
- Download progress comes from the jobs list, not from the download call. Jobs whose `action_context.action_type` is `ai.models.download` or `models.whisper.download` and whose status is queued, running or paused are grouped by `action_input.model_id`; progress is the size-weighted mean of job progress using `action_context.context.size_bytes` (weight 1 when absent) (63, 96-128). So a download started elsewhere shows here too.
- Whisper downloads match the same way: the core dispatches the Whisper download job with an action context whose input is `{"model_id": model.id()}` and whose context is `{"size_bytes": ...}`, so it groups under the Whisper model id (core/src/ops/models/action.rs:63-71@723724b).
- Lists refetch when any job completes, fails or is cancelled (409-413), and after deletes.
- "Active" means the model id appears in `providers.active` (category models) or equals `whisper.active` (Whisper). Active Providers rows read "None", "Cloud, <model or "unnamed model">", the model's name, or "On this device" (247-256).
- Cloud form: the form remounts (clearing local edits) whenever the library, saved base URL or saved model changes (584). After a successful save the key field clears (282-287). "configured" means base URL, model and a stored key all exist (300).
- Busy state per row disables its button while its own request is pending (458-464).

### Source
| Part | Citation |
|---|---|
| Category copy | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ModelsSettings.tsx:38-61@5bb883a |
| Download aggregation | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ModelsSettings.tsx:63-128@5bb883a |
| Chip, model row | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ModelsSettings.tsx:130-238@5bb883a |
| Active providers | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ModelsSettings.tsx:240-270@5bb883a |
| Cloud captions form | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ModelsSettings.tsx:272-395@5bb883a |
| Page logic and layout | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ModelsSettings.tsx:397-591@5bb883a |

### Wire ops
| Op string | Input | Output fields read | Call site |
|---|---|---|---|
| `query:ai.providers.list` (library) | `{}` | `models[] {id, name, category, description, license, license_url, size_bytes, installed}`, `active[] {category, locality, model_id}`, `cloud_caption {enabled, base_url, model, has_key}`, `inference_available` | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ModelsSettings.tsx:400-403@5bb883a |
| `query:models.whisper.list` (core) | `{}` | `models[] {id, name, size_bytes, downloaded, description, license}`, `active` | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ModelsSettings.tsx:404@5bb883a |
| `query:jobs.list` (library) | `{status: null, limit: JOB_HISTORY_LIMIT}` | `id, status, progress, action_context {action_type, action_input, context}` | spacedriveapp/spacedrive-interface:packages/ts-client/src/hooks/useJobs.ts:94-99@5bb883a, via spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ModelsSettings.tsx:409@5bb883a |
| Job events `JobQueued, JobStarted, JobProgress, JobCompleted, JobFailed, JobPaused, JobResumed, JobCancelled` | subscription filter | progress and completion | spacedriveapp/spacedrive-interface:packages/ts-client/src/hooks/useJobs.ts:248-261@5bb883a |
| `action:jobs.cancel.input` | job id | none | spacedriveapp/spacedrive-interface:packages/ts-client/src/hooks/useJobs.ts:103@5bb883a |
| `action:ai.models.download.input` (library) | `DownloadModelInput {model_id, accept_license}` | none | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ModelsSettings.tsx:415, 505-508@5bb883a |
| `action:ai.models.delete.input` (library) | `DeleteModelInput {model_id}` | none | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ModelsSettings.tsx:416-418, 512@5bb883a |
| `action:models.whisper.download.input` (library) | `DownloadWhisperModelInput {model}` | none | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ModelsSettings.tsx:419, 484@5bb883a |
| `action:models.whisper.delete.input` (core) | `DeleteWhisperModelInput {model}` | none | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ModelsSettings.tsx:420-422, 487@5bb883a |
| `action:ai.cloud_caption.configure.input` (library) | `ConfigureCloudCaptionInput {enabled, base_url, model, api_key, clear_key}`; untouched fields sent as null, clear_key false | `CloudCaptionStatus` (refetch instead) | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ModelsSettings.tsx:282-287, 289-295, 317, 367-385@5bb883a |

Wire strings: spacedriveapp/spacedrive-interface:packages/ts-client/src/generated/types.ts:9717, 9691, 9577, 9576, 9634, 9539, 9575@5bb883a, 9748.

### Replicate
- [ ] **R-SET-44** Section order: Active Providers, error note, Speech to Text, categories (or no-inference note or empty state), Cloud Captions (8. Looks).
- [ ] **R-SET-45** Category titles and descriptions verbatim, fixed order (8. Looks table).
- [ ] **R-SET-46** Model row anatomy: installed check, Active pill, chips (size, license link, install state), one action button, progress bar with percent while downloading (8. Looks).
- [ ] **R-SET-47** Download and delete confirm texts verbatim (8. Behavior).
- [ ] **R-SET-48** Download progress derived from jobs, size weighted, survives reopening the window (8. Behavior).
- [ ] **R-SET-49** Cloud captions form: switch disabled until configured, Save disabled until dirty, Remove key only with a stored key, key field cleared after save (8. Behavior).

### Known gaps
- **G-SET-25** With no library selected, `ai.providers.list` is disabled (library queries need a library, spacedriveapp/spacedrive-interface:packages/ts-client/src/hooks/useQuery.ts:96@5bb883a), so the page shows the skeleton forever instead of an empty state. Bug; GPUI should show a no-library state like Library and Indexer.
- **G-SET-26** Model sizes use `formatBytes` imported from the Overview route's DevicePanel (spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ModelsSettings.tsx:26@5bb883a), a cross-route dependency. Implementation detail only.

### States to compare in the React app
- Models page with a library: `/settings/models?library=<id>`.
- A download in progress (click Download on a small Whisper model, accept the confirm).
- Cloud Captions with nothing configured, and with a key stored.
- Models page without a library: `/settings/models` (stuck skeleton).

## 9. Privacy

### Looks
Two sections (spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/PrivacySettings.tsx:17-102@5bb883a):
1. "Telemetry" / "Control what Spacedrive shares about how it is used." One toggle row, then a SettingsNote: "We collect anonymous usage statistics to understand how Spacedrive is used and to prioritize features. No personal data or file contents are ever collected. Read our Privacy Policy" where "Read our Privacy Policy" is an accent link (hover underline) to https://spacedrive.com/privacy opening in a new tab.
2. "Paired Device Agent Writes" / "Let a paired device write files here through an agent grant minted on this device." A rows card with one toggle per paired device (only when there is at least one), then a SettingsNote. The note starts with "No paired devices. " when the list is empty, followed by "This covers agent grant writes only. Pairing still lets a device copy, move and delete files here. A paired device can never create, extend or revoke a grant on this device, and the grant audit records each write it makes with its device id."

Skeleton until app config loads (15).

### Behavior
| Control | Label / description | Default | Wire | Status |
|---|---|---|---|---|
| Anonymous Usage Data | "Anonymous Usage Data" / "Help improve Spacedrive by sharing anonymous usage data" | true (core/src/config/app_config.rs:420@723724b) | `action:config.app.update.input` `{telemetry_enabled}` | wired-but-no-consumer: nothing in core, Tauri or the interface reads it, and no telemetry client exists |
| Per paired device | label = device name; description "Can write with a grant from this device" when on, "Cannot write through agent grants here" when off | per device | `action:network.device.agent_writes.input` `{device_id, allow}` | wired |

All device toggles disable while any device update is pending; the list refetches on success (60-64, 85-88).

### Source
| Part | Citation |
|---|---|
| Telemetry | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/PrivacySettings.tsx:19-44@5bb883a |
| Paired device writes | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/PrivacySettings.tsx:55-102@5bb883a |

### Wire ops
| Op string | Input | Output fields read | Call site |
|---|---|---|---|
| `query:config.app.get` | `null` | `telemetry_enabled` | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/PrivacySettings.tsx:13, 27@5bb883a |
| `action:config.app.update.input` | `{telemetry_enabled}` | none | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/PrivacySettings.tsx:28@5bb883a |
| `query:network.devices.list` | `ListPairedDevicesInput {connectedOnly: false}` | `devices[] {id, name, allowRemoteAgentWrites}` | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/PrivacySettings.tsx:56-59@5bb883a |
| `action:network.device.agent_writes.input` | `DeviceAgentWritesInput {device_id, allow}` | none (refetch) | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/PrivacySettings.tsx:60-64, 87@5bb883a |

Wire strings: spacedriveapp/spacedrive-interface:packages/ts-client/src/generated/types.ts:9699@5bb883a, 9549.

### Replicate
- [ ] **R-SET-50** Telemetry toggle and note with the privacy link, verbatim (9. Looks).
- [ ] **R-SET-51** Paired devices list with per-device toggle and dynamic description; "No paired devices. " prefix when empty (9. Looks, 9. Behavior).

### Known gaps
- **G-SET-27** Telemetry toggle is on by default and does nothing. Product direction says the interface "remains useful without a hosted service, account, or telemetry" (docs/core/product-direction.mdx:22-26@723724b). Keep the control, flag the default and the missing consumer.

### States to compare in the React app
- Privacy page: `/settings/privacy` (demo has no paired devices, so the note shows the "No paired devices." prefix).

## 10. Connected Apps

### Looks
(spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ConnectedAppsSettings.tsx@5bb883a)
1. "Registered Clients" / "Agents and tools that hold their own credential for this device." One toggle row "Registered clients" / "Let registered clients connect with their own credential". When off, a SettingsNote "Registered clients are off. Existing credentials are refused until you turn this on." (49-83).
2. When on, two more sections (89-127):
   - "Waiting on You" / "Folders a client asked for. Nothing is shared until you approve it." Error note, or "No requests are waiting.", or one card per prompt: header (`px-4 py-3`) with client name `text-sm` and "Asked <date>, expires <date>" in `text-tiny text-ink-faint`; then one row per requested folder: mono `text-xs` path (truncated, tooltip), and a line "<Read and write | Read only> · <Cloud backup requested | No Cloud backup>[ · Approved | Denied]"; accent "Approve" and gray "Deny" buttons, disabled once a verdict exists or while deciding (129-227).
   - "Clients" / "Each client sees only the folders you approved for it." States: "Loading clients...", error message, "No registered clients.", or one card per client (102-118). Always followed by a note "Clients register from a terminal with `sd client add <name>`. The command prints the credential once." with the command in mono `text-ink-dull` (119-123).
   - Client card (229-333): header `px-4 py-3.5`, name plus a badge ("Active": `rounded bg-accent/15 px-1.5 text-tiny text-accent`; "Revoked": `rounded bg-app-input text-ink-faint`), detail line "<harness or "Unknown harness"> · Registered <date> · <Last seen <date> | Never seen>", optional "Revoked <date>"; gray "Revoke client" button when not revoked. Folder rows: mono path, "<mode label> · Cloud: yes|no", gray "Revoke" per folder when not revoked; "No approved folders." when none. A final line "No bindings yet." always appears at the bottom of every card. Failures render in a bordered row with `text-red-500`.
3. Revoke client dialog (335-388): primitives Dialog, title "Revoke <name>", Trash icon 20px bold, danger CTA "Revoke client", body "The credential for <name> stops working at once, and every folder you approved for it is withdrawn. To use it again, you register it again with a new credential." in `text-sm text-ink-dull`; failure text `text-xs text-red-500`.

Dates use `toLocaleString(undefined, {year: "numeric", month: "short", day: "numeric", hour: "numeric", minute: "2-digit"})`, raw string if unparsable (32-43).

Skeleton until app config loads (52).

### Behavior
| Control | Wire | Default | Status |
|---|---|---|---|
| Registered clients | `action:config.app.update.input` `{agent_bindings_enabled}`, disabled while saving | false (core/src/config/app_config.rs:73-74@723724b) | wired (core gates every clients op on it, core/src/ops/clients/mod.rs:254-259@723724b) |
| Approve / Deny | `action:clients.prompts.decide.input` `{prompt_id, roots: [{path, verdict}]}` | n/a | wired |
| Revoke (folder) | `action:clients.roots.revoke.input` `{client_id, path}` (no confirm) | n/a | wired |
| Revoke client | dialog, then `action:clients.revoke.input` `{id}` | n/a | wired |
| "No bindings yet." | none | n/a | placeholder text |

The panel subscribes to `ClientRegistered`, `ClientConsentRequested` and `ClientRevoked` events and invalidates the `clients.list`, `clients.prompts.list` and `clients.prompts.get` queries on each (spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useClientEvents.ts:6-54@5bb883a). Every successful action invalidates the same queries. The panel mounts only while the toggle is on because every clients op answers "unavailable" when off (85-88).

### Source
| Part | Citation |
|---|---|
| Page and toggle | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ConnectedAppsSettings.tsx:49-83@5bb883a |
| Clients panel | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ConnectedAppsSettings.tsx:89-127@5bb883a |
| Pending prompts | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ConnectedAppsSettings.tsx:129-227@5bb883a |
| Client card | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ConnectedAppsSettings.tsx:229-333@5bb883a |
| Revoke dialog | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ConnectedAppsSettings.tsx:335-388@5bb883a |
| Mode label | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/ClientConsentModal.tsx:19-21@5bb883a |
| Events | spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useClientEvents.ts:6-54@5bb883a |

### Wire ops
| Op string | Input | Output fields read | Call site |
|---|---|---|---|
| `query:config.app.get` | `null` | `agent_bindings_enabled` | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ConnectedAppsSettings.tsx:50-54@5bb883a |
| `action:config.app.update.input` | `{agent_bindings_enabled}` | none | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ConnectedAppsSettings.tsx:68-70@5bb883a |
| `query:clients.list` (library) | `ListClientsInput {}` | `clients[]: ClientInfo {id, name, harness, created_at, last_seen_at, revoked_at, roots[] {path, max_mode, allow_cloud}}` | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ConnectedAppsSettings.tsx:90@5bb883a |
| `query:clients.prompts.list` (library) | `ListPromptsInput {}` | `prompts[]: Prompt {id, client_name, created_at, expires_at, roots[] {path, mode, cloud, verdict}}` | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ConnectedAppsSettings.tsx:91@5bb883a |
| `action:clients.prompts.decide.input` | `DecidePromptInput {prompt_id, roots: RootDecision[]}` | none | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ConnectedAppsSettings.tsx:138-148@5bb883a |
| `action:clients.roots.revoke.input` | `RevokeClientRootInput {client_id, path}` | none | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ConnectedAppsSettings.tsx:232-240@5bb883a |
| `action:clients.revoke.input` | `RevokeClientInput {id}` | none | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ConnectedAppsSettings.tsx:350-358@5bb883a |
| Events `ClientRegistered`, `ClientConsentRequested`, `ClientRevoked` | subscription filter | none (invalidate) | spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useClientEvents.ts:17-43@5bb883a |

Wire strings: spacedriveapp/spacedrive-interface:packages/ts-client/src/generated/types.ts:9726, 9728, 9592, 9595@5bb883a, 9594.

### Replicate
- [ ] **R-SET-52** Master toggle, default off, with the "off" note (10. Looks).
- [ ] **R-SET-53** Waiting on You cards with per-folder Approve and Deny, verdict suffix, disabled after a verdict (10. Looks).
- [ ] **R-SET-54** Client cards with Active or Revoked badge, details line, per-folder Revoke, Revoke client dialog with verbatim copy (10. Looks).
- [ ] **R-SET-55** Terminal hint note always under the Clients list (10. Looks).
- [ ] **R-SET-56** Live refresh on client events (10. Behavior).

### Known gaps
- **G-SET-28** "No bindings yet." is a hardcoded line at the end of every client card regardless of state (spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ConnectedAppsSettings.tsx:324@5bb883a). Placeholder; replicate as-is only if a maintainer wants pixel parity, otherwise list it.
- **G-SET-29** Failure text uses `text-red-500`, which has no color under the tokens package (stock colors are cleared), so errors render in the inherited text color, not red (spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ConnectedAppsSettings.tsx:327, 384@5bb883a). Bug; GPUI should use `status-error` like the other pages.
- **G-SET-30** Per-folder Revoke has no confirmation, unlike Revoke client. Keep as-is.
- **G-SET-31** With no library selected, the clients queries stay disabled and the page reads "No registered clients." and "No requests are waiting." Misleading; known gap.

### States to compare in the React app
- Connected Apps with the toggle off: `/settings/connected-apps`.
- Toggle on with no clients (after clicking the switch) with `?library=<id>`.
- Revoke client dialog (needs a registered client: `sd client add test` from the CLI).

## 11. Advanced

### Looks
Two sections (spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/AdvancedSettings.tsx:25-69@5bb883a):
1. "Diagnostics" / "Expert options. Incorrect configuration may affect performance." One select row "Daemon Log Level" / "Set the verbosity of daemon logs" with options Trace, Debug, Info, Warn, Error (values lowercase) (12-18, 27-40).
2. "Job Logging" / "Detailed records of background jobs." Two toggle rows, then a SettingsNote "Job logs are stored in the library's logs directory. Enabling debug logs will significantly increase log file sizes." (42-67).

Skeleton until config loads (23).

### Behavior
| Control | Default | Wire | Consumer | Status |
|---|---|---|---|---|
| Daemon Log Level | `info` (core/src/config/app_config.rs:419@723724b) | `{log_level}`; daemon accepts trace, debug, info, warn, error (core/src/ops/config/app/update.rs:168-177@723724b) and flags restart | The daemon's tracing filter comes from `RUST_LOG` or `config.logging.main_filter`, not `log_level` (core/src/infra/daemon/bootstrap.rs:148-178@723724b) | wired-but-no-consumer |
| Enable Job Logging | true (core/src/config/app_config.rs:272-279@723724b) | `{job_logging_enabled}` | Core forces `job_logging.enabled = true` in memory at every startup and hands that to the job system (core/src/lib.rs:165-171@723724b); the update does not touch the running context | wired-but-no-consumer (turning it off has no effect) |
| Include Debug Logs | false | `{job_logging_include_debug}`, row disabled while job logging is off | Read from the startup copy of the config by the job manager (core/src/infra/job/manager.rs:318-326@723724b), so it applies after a daemon restart | wired, restart |

The page never shows a restart note even though `log_level` reports `requires_restart`.

### Source
| Part | Citation |
|---|---|
| Log levels | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/AdvancedSettings.tsx:12-18@5bb883a |
| Diagnostics | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/AdvancedSettings.tsx:27-40@5bb883a |
| Job logging | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/AdvancedSettings.tsx:42-67@5bb883a |

### Wire ops
| Op string | Input | Output fields read | Call site |
|---|---|---|---|
| `query:config.app.get` | `null` | `log_level`, `job_logging.enabled`, `job_logging.include_debug` | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/AdvancedSettings.tsx:21, 35, 50, 56@5bb883a |
| `action:config.app.update.input` | `{log_level}`, `{job_logging_enabled}`, `{job_logging_include_debug}` | none | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/AdvancedSettings.tsx:36, 51, 58-60@5bb883a |

### Replicate
- [ ] **R-SET-57** Log level select with five options, verbatim labels (11. Looks).
- [ ] **R-SET-58** Two job logging toggles; Include Debug Logs disabled while job logging is off (11. Behavior).
- [ ] **R-SET-59** Job logs note verbatim (11. Looks).

### Known gaps
- **G-SET-32** Daemon Log Level and Enable Job Logging do nothing. List as known gaps.
- **G-SET-33** No restart hint on this page. Known gap.
- **G-SET-34** Many daemon options exist in `UpdateAppConfigInput` with no UI (section 13).

### States to compare in the React app
- Advanced page: `/settings/advanced`.
- Log level select open.

## 12. About

### Looks
About is the only page without `SettingsPageContent`; the content wrapper is `h-full overflow-y-auto` (spacedriveapp/spacedrive-interface:packages/interface/src/routes/settings/index.tsx:169-174@5bb883a). The page is a centered column, `min-h-[600px]`, on the black window (spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/AboutSettings.tsx:10-143@5bb883a):
1. Logo block 256 x 256px (`w-64 h-64`), 32px bottom margin. Behind: the `BallBlue` image from `@sd/assets/images`, inset 8%, `object-contain`, not draggable. In front: the `Orb` WebGL shader (ogl), inset 15%, `palette="blue"` (base colors rgb 0.22/0.48/0.996, 0.298/0.69/0.96, 0.04/0.065/0.52), `hue=0`, `hoverIntensity=0`, `rotateOnHover=false`, `forceHoverState=true` (spacedriveapp/spacedrive-interface:packages/interface/src/components/Orb.tsx:6-20, 186-197@5bb883a). Enter animation: scale 0.8 to 1 and opacity 0 to 1 over 0.6s ease-out.
2. "Spacedrive" `text-2xl font-bold text-white` (24px), 8px gap, tagline "A file explorer from the future." `text-sm text-white/60`. Fade and 10px rise, 0.5s, delay 0.3s. 24px bottom margin.
3. Manifesto paragraph, max width 28rem (448px), `text-sm text-white/70 leading-relaxed`, centered, delay 0.35s, 32px bottom margin. Text verbatim: "Infrastructure for the next era of computing. An architecture designed for multi-device environments from the ground up`\u2014`not cloud services retrofitted with offline support, but local-first sync that scales to the cloud when you want it." (the source contains an em dash).
4. Three CircleButtons with labels, 12px gap, delay 0.4s: Website (GlobeHemisphereWest) to https://spacedrive.com, GitHub (GithubLogo) to https://github.com/spacedriveapp/spacedrive, Discord (DiscordLogo) to https://discord.gg/spacedrive, each in an `<a target="_blank">`.
5. Contributors: names from spacedriveapp/spacedrive-interface:packages/interface/src/contributors.json@5bb883a (112 entries, first "Jamie Pine") joined with " · ", each a link to `https://github.com/<github>` with tooltip `@<github>`, `text-[11px] leading-relaxed text-white/30`, hover `text-white/50`, max width 32rem (512px), delay 0.45s.
6. License link "Apache-2.0" to the repo LICENSE, `text-sm text-white/40`, hover `text-white/60`, fade only, delay 0.55s.

All colors are hardcoded white and black, so About looks the same in every theme.

### Behavior
- Entering About triggers the window-wide black transition (section 2, Behavior 2) and replays the staggered enter animations (framer-motion `initial` and `animate` on mount).
- Links open externally (Tauri webview or browser tab).
- No wire ops on the page itself; the footer still uses `core.status`.

### Source
| Part | Citation |
|---|---|
| Page | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/AboutSettings.tsx:8-144@5bb883a |
| Orb shader | spacedriveapp/spacedrive-interface:packages/interface/src/components/Orb.tsx:1-319@5bb883a |
| Contributors | spacedriveapp/spacedrive-interface:packages/interface/src/contributors.json@5bb883a |
| Black mode in shell | spacedriveapp/spacedrive-interface:packages/interface/src/routes/settings/index.tsx:76-84, 113-148, 186-206@5bb883a |

### Wire ops
None.

### Replicate
- [ ] **R-SET-60** Black window, nav and footer on About (12. Looks, section 2).
- [ ] **R-SET-61** 256px logo with BallBlue image behind the blue Orb shader (12. Looks 1). The Orb needs a shader port in GPUI.
- [ ] **R-SET-62** Title, tagline, manifesto, three link buttons, contributor list, license link, with the listed stagger delays (12. Looks).

### Known gaps
- **G-SET-35** The manifesto text contains an em dash, which the repo writing style forbids. Copy issue for product; replicate the text as-is unless told otherwise.
- **G-SET-36** The file uses spaces for indentation, unlike the rest of the interface. No user impact.
- **G-SET-37** `CircleButton` default variant uses class `text-sidebar-inkDull`, which does not match the token name `sidebar-ink-dull`, so the label color falls back to the inherited color (@spacedrive/primitives@0.2.3:src/CircleButton.tsx:18-19). Cross-area note for visual system (6).

### States to compare in the React app
- About page fully animated in: `/settings/about`.
- About mid-animation (capture within 300ms of clicking About).

## 13. Settings that are missing

The list below compares the Settings window with what a Finder-class file manager offers and with what the code and docs already model. "Exists elsewhere" means the behavior exists in the app but not as a setting.

### Options the daemon already supports with no Settings UI
`UpdateAppConfigInput` accepts these, but no Settings page sends them (core/src/ops/config/app/update.rs:17-147@723724b; `rg` across packages/interface/src finds only `agent_mcp_enabled`, set from GiveToAgentModal at spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/GiveToAgentModal.tsx:366@5bb883a):
- Mounts: `mounts_cache_max_bytes`, `mounts_fuse_enabled`, `mounts_nfs_enabled`.
- Replication: `replication_max_bytes_per_sec`.
- Backup: `backup_restore_trash_keep`.
- Agent MCP endpoint: `agent_mcp_enabled`, `agent_mcp_listen`, `agent_mcp_tls_cert`, `agent_mcp_tls_key`, `agent_mcp_host_names`, `agent_mcp_block_bytes_per_hour`, `agent_mcp_mount_writes`.
- Proxy pairing: `proxy_pairing_auto_accept_vouched`, `proxy_pairing_auto_vouch_to_all`, `proxy_pairing_vouch_signature_max_age`, `proxy_pairing_vouch_response_timeout`, `proxy_pairing_vouch_queue_retry_limit`.
- Logging streams (`config.logging`), which is what actually controls daemon log verbosity.

### Client preferences that exist but have no Settings control
- `spacedrive-sync-preferences.autoSwitchOnSync` (default true): switch to a library received through sync. Read only by the Tauri app (spacedriveapp/spacedrive-interface:apps/tauri/src/App.tsx:133-153@5bb883a); no UI sets it (spacedriveapp/spacedrive-interface:packages/ts-client/src/stores/syncPreferences.ts:4-23@5bb883a).
- Explorer view options live in the per-view View Settings popover, not in Settings: grid size (default 120), gap (16), show file size (true), video duration (true), shot count (false), transcript marker (false), column width (256), folders first (false), size view item limit (500) (spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/context.tsx:38-49, 268-278@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/ViewSettings.tsx@5bb883a). They persist in `spacedrive-view-preferences` and `spacedrive-sort-preferences` localStorage stores (spacedriveapp/spacedrive-interface:packages/ts-client/src/stores/viewPreferences.ts:35-59@5bb883a, spacedriveapp/spacedrive-interface:packages/ts-client/src/stores/sortPreferences.ts:13-28@5bb883a). There is no global default.
- Daemon autostart, run-in-process and macOS background items are on the separate `/daemon` route ("Daemon Manager"), not in Settings (spacedriveapp/spacedrive-interface:packages/interface/src/routes/daemon/index.tsx:161-215@5bb883a). Cross-area pointer to the panel and route pages ([inspector.md](inspector.md), [quick-preview.md](quick-preview.md), [dialogs.md](dialogs.md), [routes.md](routes.md)).

### Expected by a Finder-class file manager, absent everywhere
- Show hidden files (display). No explorer or settings toggle exists (`rg showHidden` finds nothing). Search has its own hidden-files toggle per docs/plans/2026-09-15-search-refinement.md:133@723724b.
- Show all filename extensions.
- Default view mode for new windows or tabs, and default sort.
- Folders first as a global default (exists only per view).
- New window or tab opens at: a chosen location (Finder General).
- Sidebar items: choose which Places, Devices, Volumes, Tags appear.
- Tags management (rename, color, order) from Settings.
- Warn before emptying Trash, warn before changing an extension, remove items from Trash after 30 days.
- Keyboard shortcuts viewer or editor. A keybind registry with ids, labels and combos exists (spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/registry.ts@5bb883a) and could back one; nothing exposes it.
- Appearance: accent color, font size, sidebar icon size, interface density, reduced motion, translucency.
- Open at login, menu bar or tray presence, check for updates, release channel.
- Library management: rename, description, delete, export, open location.
- Extensions page (WASM extensions load from the data directory; docs/core/design/extension-points.md:25, 57@723724b plan settings pages contributed by extensions through a manifest that does not exist yet).
- Cloud, backup and sharing settings. Not present in Settings today.
- Search settings (scope default, meaning search). Exists elsewhere: SearchView keeps the meaning toggle in localStorage (spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/SearchView/SearchView.tsx:40-43@5bb883a).

Product direction framing: Add to Library "shows configurable defaults and allows overrides, including store placement" (docs/core/product-direction.mdx:102-108@723724b). The Library page's "Adding content" section is that configuration and is fully wired.

## 14. Consolidated status table

| Page | Control | Status |
|---|---|---|
| General | Device Name, Device Slug | wired (errors not shown) |
| General | Data directory, Reveal in Finder | wired display, local native action (Tauri only) |
| General | Command Line Tool | wired (Tauri only) |
| General | Reset All Data | wired |
| Appearance | Layout | local-only (works) |
| Appearance | Theme | wired |
| Appearance | Language | wired-but-no-consumer |
| Library | Generate Thumbnails, Thumbnail Quality, AI Tagging, Sync Enabled, Encryption | wired-but-no-consumer |
| Library | Store catalog, Keep an Offline Copy, Capture Everything, Identify Content | wired |
| Library | System Volumes, External Volumes | wired |
| Indexer | all six toggles | wired-but-no-consumer |
| Services | External tools list and install | wired |
| Services | four service toggles | wired, restart |
| Models | all controls | wired |
| Privacy | Anonymous Usage Data | wired-but-no-consumer |
| Privacy | Paired device agent writes | wired |
| Connected Apps | Registered clients, approve, deny, revoke | wired |
| Connected Apps | "No bindings yet." | placeholder text |
| Advanced | Daemon Log Level | wired-but-no-consumer |
| Advanced | Enable Job Logging | wired-but-no-consumer |
| Advanced | Include Debug Logs | wired, restart |
| Shell | Cmd+, keybind | stub/no-op (declared, unhandled) |
