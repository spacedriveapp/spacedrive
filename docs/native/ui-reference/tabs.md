# Tabs

Part of the [React UI reference](README.md). The tab bar, per-tab state, and the tab keyboard shortcuts.

Replicate items are numbered `R-TAB-n` and known gaps `G-TAB-n`. Cite them in GPUI pull requests and tick the page in [PARITY.md](PARITY.md).

## Screenshots

Captured from the React web build against the demo library at 1280 by 800, 1x. See [README.md](README.md#screenshots) for how they were made.

| State | Dark | Light |
|---|---|---|
| Ctrl+T (second tab) | ![tabs-two, dark](shots/tabs-two--dark.webp) | ![tabs-two, light](shots/tabs-two--light.webp) |

## 10. Tabs (TabManager/*)

### Looks

- The tab bar renders only when there are 2 or more tabs. It sits at the top of the content column, directly under the 48px top bar (in Size view it is lifted into an absolute layer at top 48 with the overlay insets). packages/interface/src/components/TabManager/TabBar.tsx:67-70@723724b, packages/interface/src/ShellLayout.tsx:171-192@723724b.
- Container: margin 0 8px (mx-2), height 36px, full pill, px 4px, gap 4px, `bg-app-box/80`, `shadow-sm`, `backdrop-blur-sm`. Tabs fill the width equally (each `flex-1 min-w-0`). @spacedrive/primitives@0.2.3:src/TabBar.tsx:16-35, 71-76.
- Tab: full pill, vertical padding 6px (py-1.5), 13px text, label truncated with 24px horizontal padding (px-6) and centered. Inactive `text-ink-dull`, hover `text-ink` and `bg-app-hover/50`. Active `text-ink` over a sliding pill `bg-app-selected shadow-sm` that animates between tabs (shared layout id "activeTab", spring stiffness 500, damping 35). @spacedrive/primitives@0.2.3:src/TabBar.tsx:77-100.
- Close button: only on the active tab, absolutely at left 6px, vertically centered, 20 x 20 circle, opacity 60% (100% on hover), hover `bg-app-hover`; icon Phosphor X 10px bold (the app passes it). Title and aria-label "Close tab". @spacedrive/primitives@0.2.3:src/TabBar.tsx:101-127, packages/interface/src/components/TabManager/TabBar.tsx:51@723724b.
- New tab button (trailing): 28px circle, `text-ink-dull`, hover `bg-app-hover text-ink`, Plus 14px bold, title "New tab (⌘T)". packages/interface/src/components/TabManager/TabBar.tsx:74-82@723724b.
- Dragging tab: 50% opacity, z 50, moved with the dnd-kit transform. packages/interface/src/components/TabManager/TabBar.tsx:37-54@723724b.

### Behavior

1. State: `tabs[]` ({id, title, icon: null, isPinned: false, lastActive, savedPath}), `activeTabId`, per-tab explorer state, per-tab selection (not persisted), and `defaultNewTabPath`. packages/interface/src/components/TabManager/TabManagerContext.tsx:74-130, 205@723724b-270.
2. First launch: one tab "Overview" at "/". packages/interface/src/components/TabManager/TabManagerContext.tsx:211-228@723724b.
3. Persistence: every change writes `{tabs, activeTabId, explorerStates, defaultNewTabPath}` to localStorage key `sd-tabs-state`; it is read back at startup if it validates. packages/interface/src/components/TabManager/TabManagerContext.tsx:123-160, 276@723724b-285.
4. Per-tab explorer state defaults: viewMode "grid", sortBy "name", gridSize 120, gapSize 16, foldersFirst true, columnStack [], scrollTop 0, scrollLeft 0, sizeViewTransform {k: 1, x: 0, y: 0}. packages/interface/src/components/TabManager/TabManagerContext.tsx:107-117@723724b.
5. New tab (+ button or Cmd/Ctrl+T): opens at `defaultNewTabPath`, which TabDefaultsSync sets to `/explorer?view=device&id=<this device id>` once devices load (fallback "/"). The tab is appended at the end and activated; title derives from the path ("This Device"). packages/interface/src/components/TabManager/TabManagerContext.tsx:295-324@723724b, packages/interface/src/components/TabManager/TabDefaultsSync.tsx:12-39@723724b.
6. Other code can open a tab with a title and path, for example Storage > Add Source opens "Adapters" at /sources/adapters. packages/interface/src/routes/sources/index.tsx:97-109@723724b.
7. Close (active tab's X or Cmd/Ctrl+W): never closes the last tab. Closing the active tab activates the tab to its left (or the new first tab). packages/interface/src/components/TabManager/TabKeyboardHandler.tsx:19-27@723724b, packages/interface/src/components/TabManager/TabManagerContext.tsx:326-362@723724b.
8. Switch: click a tab, Cmd/Ctrl+Shift+] next (wraps), Cmd/Ctrl+Shift+[ previous (wraps), Cmd/Ctrl+1..9 to tab 1..9 (no "9 = last" rule; out of range does nothing). packages/interface/src/components/TabManager/TabKeyboardHandler.tsx:29-48@723724b, packages/interface/src/components/TabManager/TabManagerContext.tsx:414-433@723724b.
9. Reorder: drag a tab horizontally (pointer must move 8px first); dropping on another tab moves it to that index. packages/interface/src/components/DndProvider.tsx:50-56, 98-111@723724b; packages/interface/src/components/TabManager/TabManagerContext.tsx:397-412@723724b.
10. One router is shared by all tabs. Switching tabs navigates (replace) to the tab's savedPath. Navigating inside a tab saves pathname + search to the active tab and updates its title. packages/interface/src/components/TabManager/TabNavigationSync.tsx:79-118@723724b.
11. Titles (TabNavigationSync.deriveTitleFromPath): "/" "Overview", /favorites "Favorites", /recents "Recents", /file-kinds "File Kinds", /sources "Sources", /sources/adapters "Adapters", /search "Search", /jobs "Jobs", /daemon "Daemon"; /tag/<id> "Tag: <first 8 chars of id>..."; /sources/<id> keeps whatever title the page set (returns null); /explorer?view=device "This Device"; /explorer?path=... the last path segment (or "Explorer"); anything else "Spacedrive". packages/interface/src/components/TabManager/TabNavigationSync.tsx:8-69@723724b.
12. Keybinds use the web listener in both builds; on Tauri they are also registered natively for menu accelerator display. Cmd maps to Ctrl off macOS. Platform is detected from the user agent (Mac, Win, Linux, else web). packages/interface/src/hooks/useKeybind.ts:48-94@723724b, packages/interface/src/util/keybinds/platform.ts:8-52@723724b.

Keybind table (global scope, packages/interface/src/util/keybinds/registry.ts:285-401@723724b):

| id | macOS | Windows / Linux | preventDefault | Bound in UI |
|---|---|---|---|---|
| global.newTab | Cmd+T | Ctrl+T | yes | yes |
| global.closeTab | Cmd+W | Ctrl+W | yes | yes, only when 2+ tabs |
| global.nextTab | Cmd+Shift+] | Ctrl+Shift+] | no | yes |
| global.previousTab | Cmd+Shift+[ | Ctrl+Shift+[ | no | yes |
| global.selectTab1..9 | Cmd+1..9 | Ctrl+1..9 | no | yes |
| global.focusSearchBar | Cmd+F | Ctrl+F | yes | yes (explorer routes; works while typing) |
| global.openSettings | Cmd+, | Ctrl+, | no | no handler anywhere |
| global.openCommandPalette | Cmd+Shift+P | Ctrl+Shift+P | yes | no handler anywhere |

### Source

| Part | Citation |
|---|---|
| State, persistence, actions | packages/interface/src/components/TabManager/TabManagerContext.tsx:1-525@723724b |
| Tab bar | packages/interface/src/components/TabManager/TabBar.tsx:1-100@723724b |
| Tab bar primitive | @spacedrive/primitives@0.2.3:src/TabBar.tsx:1-133 |
| Keyboard | packages/interface/src/components/TabManager/TabKeyboardHandler.tsx:1-51@723724b |
| Router sync and titles | packages/interface/src/components/TabManager/TabNavigationSync.tsx:1-118@723724b |
| Default new tab path | packages/interface/src/components/TabManager/TabDefaultsSync.tsx:1-39@723724b |
| Drag end for tabs | packages/interface/src/components/DndProvider.tsx:91-111@723724b |
| Unused per-tab view | packages/interface/src/components/TabManager/TabView.tsx:1-22@723724b |

### Wire ops

| Op | Wire string | Input | Reads | Call site |
|---|---|---|---|---|
| Current device | query:devices.list | `{include_offline: true, include_details: false}` | is_current, id | useNormalizedQuery, packages/interface/src/components/TabManager/TabDefaultsSync.tsx:16-23@723724b |

### Replicate

- **R-TAB-1** [10] Tab bar hidden with one tab; 36px pill bar with equal-width tabs, sliding active pill (spring 500/35), close X only on the active tab at its left edge, + button at the end.
- **R-TAB-2** [10] New tab opens "This Device" (device view) and goes to the end; close never removes the last tab and activates the left neighbor.
- **R-TAB-3** [10] Keybinds as tabled, Cmd to Ctrl off macOS; Cmd+W ignored with one tab.
- **R-TAB-4** [10] Drag to reorder with an 8px activation distance.
- **R-TAB-5** [10] Persist tabs, active tab, per-tab explorer state and default new tab path under sd-tabs-state; selection is per tab but not persisted.
- **R-TAB-6** [10] Tab titles from the exact derivation table, including the "Tag: xxxxxxxx..." form.

### Known gaps

- **G-TAB-1** On first mount TabNavigationSync saves the current URL into the tab but its second effect navigates to the tab's previously saved path (stale value), so a URL loaded directly appears to be replaced by the last saved tab path. This is my reading of packages/interface/src/components/TabManager/TabNavigationSync.tsx:91-115@723724b; verify in the web build. It matters for screenshot capture: navigate by clicking, or clear localStorage sd-tabs-state first.
- **G-TAB-2** Two copies of deriveTitleFromPath disagree (packages/interface/src/components/TabManager/TabManagerContext.tsx:15-60@723724b lacks the /sources entries). Titles say "Overview" while the sidebar says "Home"; /trash, /videos, /redundancy, /activity, /collection/* tabs read "Spacedrive"; tag tabs show a UUID fragment. Gaps; replicate the user-visible titles unless the coordinator approves better ones.
- **G-TAB-3** "New tab (⌘T)" tooltip hard-codes the Mac glyph.
- **G-TAB-4** No middle-click close, no tab context menu, no double-click on empty bar to open a tab, no close on inactive tabs.
- **G-TAB-5** In a browser, Ctrl/Cmd+T, Ctrl/Cmd+W and Ctrl/Cmd+1..9 are normally taken by the browser before the page sees them (browser behavior, not repo code), so these bindings mostly work only on desktop.
- **G-TAB-6** isPinned and icon fields exist but are never set or shown; TabView is an unused placeholder.
- **G-TAB-7** Cmd+, and Cmd+Shift+P are registered ids with no handler.

### States to compare in the React app

- Two tabs: with one tab the bar is hidden, so use Storage > Add Source (opens a second tab "Adapters"), then switch back to the first tab.
- Three tabs with the active pill mid-bar; hover an inactive tab.
- Dragging a tab (mid-drag state).
- Tab bar in Size view (explorer > View mode > Size) to show the lifted layer.
