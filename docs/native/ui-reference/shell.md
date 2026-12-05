# Shell, window and top bar

Part of the [React UI reference](README.md). How the app window is composed: window chrome on desktop and web, the provider stack, the route table, the inset and floating layouts, the shared top bar and what each route puts in it, and which panel state persists.

Replicate items are numbered `R-SHL-n` and known gaps `G-SHL-n`. Cite them in GPUI pull requests and tick the page in [PARITY.md](PARITY.md).

## Screenshots

Captured from the React web build against the demo library at 1280 by 800, 1x. See [README.md](README.md#screenshots) for how they were made.

| State | Dark | Light |
|---|---|---|
| Home (`/`) on the demo library | ![home, dark](shots/home--dark.webp) | ![home, light](shots/home--light.webp) |
| Grid view of the Demo Home source root, nothing selected | ![grid-root, dark](shots/grid-root--dark.webp) | ![grid-root, light](shots/grid-root--light.webp) |
| Window 860 px wide: top bar overflow | ![narrow-overflow, dark](shots/narrow-overflow--dark.webp) | ![narrow-overflow, light](shots/narrow-overflow--light.webp) |
| Top bar overflow menu open at 860 px | ![narrow-overflow-menu, dark](shots/narrow-overflow-menu--dark.webp) | ![narrow-overflow-menu, light](shots/narrow-overflow-menu--light.webp) |
| Floating layout (Settings, Appearance), photo selected | ![floating-grid, dark](shots/floating-grid--dark.webp) | ![floating-grid, light](shots/floating-grid--light.webp) |
| Inspector toggled off with the top bar Info button | ![inspector-hidden, dark](shots/inspector-hidden--dark.webp) | ![inspector-hidden, light](shots/inspector-hidden--light.webp) |

Tailwind shorthands used below: h-8 = 32px, h-9 = 36px, h-12 = 48px, size-4 = 16px, size-5 = 20px, px-2 = 8px, p-2.5 = 10px, rounded-lg = 8px, rounded-xl = 12px, rounded-2xl = 16px, rounded-full = pill, text-xs = 12px, text-sm = 12.8px (the token scale, see visual-system.md), text-[11px] = 11px.


## 0. Quick reference: dimensions, panels, toggles

| Thing | Value | Source |
|---|---|---|
| Sidebar width | 220px fixed. No resize handle, no min or max | packages/interface/src/contexts/ShellGeometryContext.tsx:4@723724b, packages/interface/src/components/Sidebar/index.tsx:350-353@723724b |
| Inspector width | 280px fixed | packages/interface/src/contexts/ShellGeometryContext.tsx:5@723724b, packages/interface/src/ShellLayout.tsx:206-224@723724b |
| Top bar height | 48px (h-12), absolutely positioned | packages/interface/src/contexts/ShellGeometryContext.tsx:6@723724b, packages/interface/src/TopBar/TopBar.tsx:34-41@723724b |
| Content top padding | 48px (pt-12) so content starts under the bar | packages/interface/src/ShellLayout.tsx:185-190@723724b |
| Tab bar height | 36px (h-9), only when 2 or more tabs | @spacedrive/primitives@0.2.3:src/TabBar.tsx:18-24, packages/interface/src/components/TabManager/TabBar.tsx:67-70@723724b |
| Sidebar and inspector show/hide animation | width and x, 0.3s, cubic-bezier(0.25, 1, 0.5, 1) | packages/interface/src/ShellLayout.tsx:117-137, 206-217@723724b |
| macOS traffic-light reserve in top bar | 90px left padding, Tauri on macOS, only while the sidebar is hidden | packages/interface/src/TopBar/TopBar.tsx:12-31@723724b, packages/interface/src/ShellLayout.tsx:168@723724b |
| Sidebar top padding under traffic lights | 43px, Tauri only (all OSes) | packages/interface/src/components/Sidebar/index.tsx:367-372@723724b |
| Main window | 1400 x 750, min 768 x 500, centered, transparent, hidden title | apps/tauri/src-tauri/tauri.conf.json:14-34@723724b |
| Root corner radius | 10px on Tauri only | packages/interface/src/ShellLayout.tsx:110-114@723724b |

Panel toggles:

| Panel | How to toggle | Default | Persisted | Source |
|---|---|---|---|---|
| Sidebar | Top bar button (SidebarSimple icon) on explorer routes only. No keyboard shortcut | visible | No. In-memory reducer state, resets every launch | packages/interface/src/routes/explorer/ExplorerView.tsx:262-277@723724b, packages/interface/src/routes/explorer/context.tsx:321-322, 455-459@723724b |
| Inspector | Top bar button (Info icon) on explorer routes only. No keyboard shortcut. Pop-out button in the inspector footer (Tauri) | visible (hidden on "/" and in Knowledge view regardless) | No | packages/interface/src/routes/explorer/ExplorerView.tsx:398-413@723724b, packages/interface/src/ShellLayout.tsx:49-51, 96@723724b |
| Tab bar | Appears automatically at 2+ tabs | hidden | tabs persist in localStorage | packages/interface/src/components/TabManager/TabBar.tsx:67-70@723724b |
| Search filter bar | Opens with the search field (click or Cmd/Ctrl+F) | closed | No | packages/interface/src/routes/explorer/ExplorerView.tsx:143-150, 425@723724b |
| Layout mode (inset or floating) | Settings ([settings.md](settings.md)) writes it | inset | localStorage `spacedrive-shell-layout` | packages/interface/src/stores/shellLayoutStore.ts:5-6, 47-56@723724b |

## 1. Window chrome (Tauri desktop and web)

### Looks

Tauri main window (all platforms share one config):

- 1400 x 750, minimum 768 x 500, resizable, centered, created hidden (`visible: false`) and shown when the frontend calls `app_ready`. `transparent: true`, `hiddenTitle: true`, `decorations: true`, `dragDropEnabled: true`. Window effect "sidebar" (macOS vibrancy material) with state `followsWindowActiveState` and radius 9. `macOSPrivateApi: true`. apps/tauri/src-tauri/tauri.conf.json:11-34@723724b, apps/tauri/src-tauri/src/main.rs:335-340@723724b.
- In debug builds the main window is shown immediately at setup. apps/tauri/src-tauri/src/main.rs:2362-2369@723724b.
- macOS: at setup the app calls `set_titlebar_style(ns_window, false)` and `lock_app_theme(1)` (dark). `set_titlebar_style` sets `titlebarAppearsTransparent = true`, installs an empty `NSToolbar` (identifier `window_invisible_toolbar`, no baseline separator) to pad the traffic lights further in and down, and hides the title. In fullscreen it removes the toolbar and shows the title. It is reapplied on every Resized event with the current fullscreen state. apps/tauri/src-tauri/src/main.rs:2141-2158, 2373-2384@723724b; apps/tauri/crates/macos/src-swift/window.swift:69-83, 45-59.
- Windows: native decorations stay (native title bar). A DWM call forces immersive dark mode and sets caption and border color to #1E1E1E, overriding the user accent. The native menu bar is removed (empty menu). apps/tauri/src-tauri/src/windows.rs:532-593@723724b, apps/tauri/src-tauri/src/main.rs:2121-2139@723724b.
- Linux: native decorations, no extra styling in code.
- The React root of the main shell has `rounded-[10px]` and a transparent 1px border on Tauri (all OSes). packages/interface/src/ShellLayout.tsx:108-115@723724b.
- Body font stack: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, Oxygen, Ubuntu, Cantarell, "Fira Sans", "Droid Sans", "Helvetica Neue", sans-serif, antialiased. apps/tauri/src/index.css:74-81@723724b, apps/web/src/index.css:73-80@723724b.
- All scrollbars are hidden globally; html and body do not overscroll. packages/interface/src/styles.css:16-37@723724b.
- The whole shell is `select-none` (no text selection by default). packages/interface/src/ShellLayout.tsx:110-111@723724b.
- Before the client exists, Tauri shows a plain full-screen `bg-gray-950` panel with a pulsing "Initializing client..." and "Check console for logs"; a client construction error shows "Error" (text-2xl bold) and the message in red-400. apps/tauri/src/App.tsx:202-228@723724b.

Drag regions (Tauri): the top bar outer and inner divs carry `data-tauri-drag-region` (packages/interface/src/TopBar/TopBar.tsx:34-46@723724b). The inspector has a 52px drag strip at its top but it is `pointer-events-none` (packages/interface/src/components/Inspector/Inspector.tsx:89-95@723724b). The sidebar has no drag region in code; its 43px top padding only reserves space for the traffic lights.

Native menu (macOS; removed on Windows): app menu (About, Hide, Hide Others, Show All, Quit); File (Open Library... Cmd+O, Duplicate Cmd+D, Rename Enter, Move to Trash Cmd+Backspace); Edit (Undo, Redo, Cut Cmd+X, Copy Cmd+C, Paste, Select All); View (Drag Demo Cmd+Shift+D, Spacedrop Cmd+Shift+S); Apps (dynamic). There is no View > Toggle Sidebar, no Window menu, no tab items. File and clipboard items emit a `menu-action` event to the frontend. apps/tauri/src-tauri/src/main.rs:1726-1838, 2002@723724b-2010.

Other Tauri windows (label decides what renders, apps/tauri/src/App.tsx:31-45@723724b):

| Window | Label | Size, min | Notes | Source |
|---|---|---|---|---|
| Settings | settings-<page> | 900 x 700, min 600 x 400 | renders <Settings/> | apps/tauri/src-tauri/src/windows.rs:136-149@723724b, apps/tauri/src/App.tsx:233-243@723724b |
| Popped-out inspector | inspector-floating | 400 x 600, min 320 x 400, always on top | 52px drag strip, pt-[52px]; closing emits inspector-window-closed, which re-shows the embedded inspector | apps/tauri/src-tauri/src/windows.rs:151-174@723724b, apps/tauri/src/App.tsx:245-264@723724b, packages/interface/src/ShellLayout.tsx:54-92@723724b |
| Job manager | job-manager | 600 x 500, min 400 x 300, always on top | renders JobsScreen in a rounded-[10px] frame | apps/tauri/src-tauri/src/windows.rs:191-203@723724b, apps/tauri/src/App.tsx:280-292@723724b |
| Quick preview | quick-preview-<id> | 800 x 600 | the panel and route pages ([inspector.md](inspector.md), [quick-preview.md](quick-preview.md), [dialogs.md](dialogs.md), [routes.md](routes.md)) | apps/tauri/src-tauri/src/windows.rs:217-230@723724b |
| Floating controls, Spacedrop, drag demo, drag overlay, context menu | see section 16 | | demos and native helpers | apps/tauri/src/App.tsx:182-200@723724b |

All secondary windows go through `create_window`: hidden title on macOS, devtools in debug, dark title bar on Windows, shown and focused on creation. If a window with the same label exists it is focused instead. apps/tauri/src-tauri/src/windows.rs:91-100, 367@723724b-412.

Web: `apps/web/src/main.tsx@723724b` builds one client over HTTP (same origin `/rpc`). Path `/settings...` renders the Settings app (library taken from `?library=`), anything else renders <Shell/>. "Open Settings" in a browser opens a new tab at `/settings/<page>?library=<id>`; any other window type throws "The web client has no <type> window". apps/web/src/main.tsx:18-54@723724b. The web platform reports the daemon as always running with `server_url = window.location.origin`. apps/web/src/platform.ts:9-41@723724b. Web has no rounded root, no drag regions, no ErrorBoundary wrapper (main.tsx renders App directly, lines 56-60) and no daemon overlays.

### Behavior

1. Tauri App mounts, installs the native context-menu handler and keybind bridge, blocks the browser context menu in every window except context-menu windows, invokes `app_ready` (shows the window), builds the client, and reads the current library id from platform state. apps/tauri/src/App.tsx:52-100@723724b.
2. A `LibraryCreated` event with source "Sync" switches to that library when the `autoSwitchOnSync` preference is on. apps/tauri/src/App.tsx:123-160@723724b.
3. On unmount it calls `cleanup_all_connections`. apps/tauri/src/App.tsx:168-178@723724b.
4. Fullscreen toggles on macOS flip the titlebar style on the next resize event (above).

### Source

| Part | Citation |
|---|---|
| Window config | apps/tauri/src-tauri/tauri.conf.json:11-34@723724b |
| Window kinds and labels | apps/tauri/src-tauri/src/windows.rs:14-83@723724b |
| create_window | apps/tauri/src-tauri/src/windows.rs:367-412@723724b |
| Windows dark title bar | apps/tauri/src-tauri/src/windows.rs:532-593@723724b |
| macOS styling at setup | apps/tauri/src-tauri/src/main.rs:2141-2158@723724b |
| Fullscreen titlebar | apps/tauri/src-tauri/src/main.rs:2373-2384@723724b |
| Swift titlebar and theme lock | apps/tauri/crates/macos/src-swift/window.swift:45-59, 69-83 |
| Native menu | apps/tauri/src-tauri/src/main.rs:1726-1838@723724b |
| Route by window label | apps/tauri/src/App.tsx:31-45, 181-298@723724b |
| Tauri entry with ErrorBoundary | apps/tauri/src/main.tsx:7-13@723724b |
| Web entry | apps/web/src/main.tsx:18-60@723724b |
| CSS utilities (top-bar-blur, frame, no-scrollbar, mask-fade-out) | apps/tauri/src/index.css:29-72@723724b, apps/web/src/index.css:28-71@723724b |

### Wire ops

None directly. Tauri IPC commands used: `app_ready`, `cleanup_all_connections`, `show_window`, `close_window` (apps/tauri/src-tauri/src/windows.rs:424-439@723724b). Event subscription: the App subscribes to all core events to catch `LibraryCreated` (apps/tauri/src/App.tsx:124@723724b).

### Replicate

- **R-SHL-1** [1] Main window 1400 x 750, min 768 x 500, centered, shown only after the UI is ready.
- **R-SHL-2** [1] macOS: transparent title bar, hidden title, traffic lights padded as with an empty unified toolbar; title shown and toolbar removed in fullscreen.
- **R-SHL-3** [1] macOS: app appearance locked to dark at launch.
- **R-SHL-4** [1] Windows: native title bar forced dark, caption and border #1E1E1E, no menu bar.
- **R-SHL-5** [1] Top bar strip is the window drag region on desktop; buttons inside it still click.
- **R-SHL-6** [1] Shell root has 10px corner radius on desktop builds.
- **R-SHL-7** [1] Global: no visible scrollbars anywhere; no text selection in chrome by default.
- **R-SHL-8** [1] macOS menu bar: File (Open Library..., Duplicate, Rename, Move to Trash), Edit (Undo, Redo, Cut, Copy, Paste, Select All), View (Drag Demo, Spacedrop), Apps, with the accelerators listed above.
- **R-SHL-9** [1] Settings opens as its own 900 x 700 window (min 600 x 400); a second request focuses the existing one.
- **R-SHL-10** [1] Inspector pop-out: 400 x 600 always-on-top window; closing it re-shows the embedded inspector.

### Known gaps

- **G-SHL-1** Inspector drag strip is pointer-events-none, so it cannot drag the window (packages/interface/src/components/Inspector/Inspector.tsx:89-95@723724b). Treat as a gap; do not replicate a non-dragging strip if GPUI can make it drag, but confirm with a maintainer.
- **G-SHL-2** The sidebar top 43px has no drag region in code. Whether the native title bar band still drags on macOS depends on runtime window setup I could not verify from code. Capture this on a Mac.
- **G-SHL-3** Linux gets no titlebar styling at all (native decorations over a transparent window). Gap, keep native.
- **G-SHL-4** macOS theme is locked to dark at the window level even when the app theme is light (apps/tauri/src-tauri/src/main.rs:2151@723724b). Light theme then renders inside a dark-appearance window (native controls, menus). Gap; list, decide later.
- **G-SHL-5** View menu exposes demo windows (Drag Demo, Spacedrop) in shipping builds. Gap, do not replicate unless asked.
- **G-SHL-6** Web has no ErrorBoundary and no daemon overlay. Gap.

### States to compare in the React app

- Desktop only (not the web build): main window with sidebar visible, showing traffic lights over the sidebar top padding. macOS Tauri.
- Desktop only: sidebar hidden on an explorer route, showing the 90px traffic-light reserve in the top bar.
- Desktop only: Windows title bar color.

## 2. Shell composition (Shell.tsx)

### Looks

No visuals of its own. It decides what mounts:

- Tauri: `ShellWithDaemonCheck`. While the daemon is not connected it renders only `DaemonStartupOverlay` (when `isStarting`) or `DaemonDisconnectedOverlay` (otherwise). Once connected it renders the startup coordinator, `TabManagerProvider` (with `TabKeyboardHandler` and the router), the dialog host `Dialogs`, `ClientConsentWatcher`, `Toaster`, `UpdatePrompt` and React Query devtools. packages/interface/src/Shell.tsx:114-150@723724b.
- Web: renders the tab provider, router, `Dialogs`, `ClientConsentWatcher`, `Toaster` and devtools immediately, with no daemon gate and no UpdatePrompt. packages/interface/src/Shell.tsx:160-178@723724b.
- Provider order: SpacedriveProvider > ServerProvider > TooltipProvider > (gate) > TabManagerProvider > DndProvider > ThemeApplier + RouterProvider. Inside the router: ShellLayout > JobsProvider > TopBarProvider > SelectionProvider > ExplorerProvider > WebContextMenuProvider > (TabNavigationSync, TabDefaultsSync, NavigationFocusPublisher, ShellLayoutContent). packages/interface/src/Shell.tsx:99-108, 152-183@723724b; packages/interface/src/ShellLayout.tsx:253-271@723724b.

### Behavior

1. `DesktopStartupCoordinator` (Tauri only): picks the library (client current, else platform current, else first library), sets it on the client without emitting, and calls `indexing.startup` with `{force: false}` once per library id per session. On failure it forgets the id so a later render retries. packages/interface/src/Shell.tsx:43-97@723724b.
2. `ThemeApplier` runs `useTheme()`, which reads `config.app.get` and applies `preferences.theme` (default "system"). packages/interface/src/Shell.tsx:32-35@723724b, packages/interface/src/hooks/useTheme.ts:55-63@723724b. Light detection elsewhere checks `html.vanilla-theme` (packages/interface/src/hooks/useTheme.ts:49-53@723724b).
3. `UpdatePrompt` runs `useAutoUpdater` (section 14).
4. React Query devtools mount with `buttonPosition="bottom-right"`; styles.css hides its logo and shrinks the button to an invisible 24px hit area. packages/interface/src/Shell.tsx:132-135@723724b, packages/interface/src/styles.css:116-136@723724b. (The devtools package only renders in development builds; that is library behavior, not in this repo.)

### Source

| Part | Citation |
|---|---|
| Tauri daemon gate | packages/interface/src/Shell.tsx:114-150@723724b |
| Web branch | packages/interface/src/Shell.tsx:160-178@723724b |
| Startup coordinator | packages/interface/src/Shell.tsx:43-97@723724b |
| Router inside tabs and DnD | packages/interface/src/Shell.tsx:99-108@723724b |
| ShellLayout providers | packages/interface/src/ShellLayout.tsx:253-271@723724b |

### Wire ops

| Op | Wire string | Input | Reads | Call site |
|---|---|---|---|---|
| Startup discovery | action:indexing.startup.input | `{force: false}` | nothing | useLibraryMutation('indexing.startup'), packages/interface/src/Shell.tsx:47-48, 83@723724b |
| Theme | query:config.app.get | null | `preferences.theme` | useCoreQuery, packages/interface/src/hooks/useTheme.ts:57@723724b |
| Libraries | query:libraries.list | `{include_stats: false}` | `[].id` | useLibraries, packages/interface/src/hooks/useLibraries.ts:6-13@723724b |

### Replicate

- **R-SHL-11** [2] On desktop, nothing of the shell renders until the daemon reports connected; before that only the startup or disconnected overlay shows.
- **R-SHL-12** [2] After connect, call indexing.startup {force:false} once per library per session; retry on failure.
- **R-SHL-13** [2] Toaster, dialog host and client-consent watcher are mounted once at the shell root, above the router.

### Known gaps

- **G-SHL-7** UpdatePrompt is only mounted on Tauri; correct, since only Tauri release builds provide checkForUpdate.
- **G-SHL-8** Web renders the shell before the server answers, so a dead server shows empty sections rather than an explicit state. Gap.

### States to compare in the React app

- None specific (covered by later sections).

## 3. Router and route table

### Looks

All routes are children of "/" whose element is `ShellLayout`. The router is a browser router created inside `TabManagerProvider`. packages/interface/src/router.tsx:25-133@723724b, packages/interface/src/components/TabManager/TabManagerContext.tsx:209@723724b.

| Path | Renders | Top bar items registered | Sidebar row that is active | Source |
|---|---|---|---|---|
| / (index) | Overview (the panel and route pages ([inspector.md](inspector.md), [quick-preview.md](quick-preview.md), [dialogs.md](dialogs.md), [routes.md](routes.md))) | left "Home" title (text-xl bold), right accent "Add Storage" pill | Home | packages/interface/src/router.tsx:30-33@723724b, packages/interface/src/routes/overview/OverviewTopBar.tsx:26-49@723724b |
| /explorer | ExplorerView (the explorer pages ([explorer.md](explorer.md)), 2) | explorer set (section 5) | Places/Spaces row whose href matches exactly | packages/interface/src/router.tsx:34-37@723724b |
| /favorites | centered text "Favorites (coming soon)" | none | none | packages/interface/src/router.tsx:38-45@723724b |
| /recents | RecentsView (bare view, no ExplorerView wrapper) | none | Recents | packages/interface/src/router.tsx:46-49@723724b, packages/interface/src/routes/explorer/views/RecentsView/RecentsView.tsx:17-52@723724b |
| /file-kinds | FileKindsView | none | none | packages/interface/src/router.tsx:50-53@723724b |
| /videos | VideosView (wraps ExplorerView) | center "Videos" title plus the explorer set | Videos | packages/interface/src/router.tsx:54-57@723724b, packages/interface/src/routes/videos/index.tsx:88-99@723724b |
| /collection/:slug | CollectionView (wraps ExplorerView) | explorer set | Screenshots for slug "screenshots" | packages/interface/src/router.tsx:58-61@723724b, packages/interface/src/routes/collection/index.tsx:30@723724b |
| /analyzer | AnalyzerView | none | Storage (prefix) | packages/interface/src/router.tsx:62-65@723724b |
| /tag/:tagId | TagView (wraps ExplorerView) | explorer set | the tag row | packages/interface/src/router.tsx:66-69@723724b, packages/interface/src/routes/tag/index.tsx:23@723724b |
| /sources | SourcesHome ("Storage") | back, "Storage" title, search field, Usage, Add Source | Storage | packages/interface/src/router.tsx:70-73@723724b, packages/interface/src/routes/sources/index.tsx:59-112@723724b |
| /sources/adapters | AdaptersScreen | back, "Data Adapters", search, Install | Storage (prefix) | packages/interface/src/router.tsx:74-77@723724b, packages/interface/src/routes/sources/Adapters.tsx:42-95@723724b |
| /sources/:sourceId | SourceDetail | back, source path pill, search, Sync, More | Photos if it is the photo source, else none | packages/interface/src/router.tsx:78-81@723724b, packages/interface/src/routes/sources/SourceDetail.tsx:219-297@723724b |
| /trash | TrashView | center trash icon + "Trash" | Trash | packages/interface/src/router.tsx:82-85@723724b, packages/interface/src/routes/trash/index.tsx:53-62@723724b |
| /redundancy | RedundancyDashboard | left "Protection" title | Protection | packages/interface/src/router.tsx:86-92@723724b, packages/interface/src/routes/redundancy/index.tsx:57-92@723724b |
| /redundancy/at-risk | AtRiskFiles (wraps ExplorerView) | title + explorer set | Protection | packages/interface/src/router.tsx:93-96@723724b, packages/interface/src/routes/redundancy/at-risk.tsx:94-105@723724b |
| /redundancy/compare | CompareVolumes | "Compare Volumes" title | Protection | packages/interface/src/router.tsx:97-100@723724b, packages/interface/src/routes/redundancy/compare.tsx:145-150@723724b |
| /redundancy/duplicates | DuplicatesView | "Duplicates" title | Protection | packages/interface/src/router.tsx:101-104@723724b, packages/interface/src/routes/redundancy/duplicates.tsx:83-87@723724b |
| /search | centered text "Search (coming soon)" | none | none | packages/interface/src/router.tsx:107-114@723724b |
| /activity | JobsScreen | none | Activity footer button (accent) | packages/interface/src/router.tsx:115-118@723724b |
| /jobs | redirect (replace) to /activity | | | packages/interface/src/router.tsx:119-122@723724b |
| /daemon | DaemonManager | none | none, and nothing links here | packages/interface/src/router.tsx:123-126@723724b |
| /extensions/:extensionId/:viewId | ExtensionView | none in this file | the extension row | packages/interface/src/router.tsx:127-130@723724b |

There is no catch-all route. An unknown path renders the React Router default error element inside the shell router (library behavior).

### Behavior

1. Every route shares ShellLayout, so the sidebar, top bar container, tab bar and inspector column persist across navigation.
2. Routes that do not register top bar items show an empty 48px bar (still a drag region on desktop). This includes /recents, /activity, /analyzer, /file-kinds, /daemon and extension views.
3. Sidebar and inspector toggles exist only in the explorer top bar set, so on routes without it there is no way to change panel visibility.

### Source

| Part | Citation |
|---|---|
| Route list | packages/interface/src/router.tsx:25-133@723724b |
| Router creation | packages/interface/src/components/TabManager/TabManagerContext.tsx:209@723724b |

### Wire ops

None at the router level.

### Replicate

- **R-SHL-14** [3] Implement every path in the table with the same element and the same /jobs to /activity redirect.
- **R-SHL-15** [3] Keep the two placeholders (/favorites, /search) as centered text-ink lines, or flag them; they are user-visible.
- **R-SHL-16** [3] Empty top bar on routes that register nothing.

### Known gaps

- **G-SHL-9** /favorites and /search are placeholders. The layout item type "Favorites" still resolves to /favorites (packages/interface/src/components/Sidebar/hooks/layoutItemUtils.ts:147@723724b).
- **G-SHL-10** /daemon is unreachable from the UI.
- **G-SHL-11** No not-found route.
- **G-SHL-12** The Recents layout item resolves to /collection/recent, while the sidebar Recents row goes to /recents (packages/interface/src/components/Sidebar/hooks/layoutItemUtils.ts:146@723724b, packages/interface/src/components/Sidebar/index.tsx:394-399@723724b). The sidebar filters seeded items out, so users only see /recents.

### States to compare in the React app

- / (Home).
- /favorites and /search placeholders.
- /recents (note the empty top bar).
- /activity, /daemon.

## 4. Shell layout (ShellLayout.tsx): modes, geometry, z-order

### Looks

Two layout modes, chosen in Settings and stored in localStorage key `spacedrive-shell-layout` (values "inset" or "floating", default and fallback "inset"). The value syncs across windows of the same client through the `storage` event. packages/interface/src/stores/shellLayoutStore.ts:5-64@723724b.

Inset (default):

- Root: full window, `bg-sidebar`, text color `text-sidebar-ink`, flex column, overflow hidden. packages/interface/src/ShellLayout.tsx:108-115@723724b.
- Sidebar column: 220px, flat `bg-sidebar` (no card). packages/interface/src/components/Sidebar/index.tsx:354-366@723724b.
- Workspace: a card `bg-app`, 1px `border-app-line`, `rounded-2xl` (16px), margin 10px top, bottom and right, plus 10px left when the sidebar is hidden. It is `relative`, so the top bar and the preview layers are positioned inside the card. packages/interface/src/ShellLayout.tsx:140-148@723724b.
- Inspector: inside the workspace card on the right, 280px, presentation "inset": `bg-app` with a 1px left border `border-app-line`, and the sidebar color tokens remapped to app tokens via `.inspector-content-plane`. packages/interface/src/components/Inspector/Inspector.tsx:76-88@723724b, packages/interface/src/styles.css:3-14@723724b.

Floating:

- Root: `bg-app`. The workspace is not positioned, so absolute children (top bar, preview layers) are positioned against the whole window. packages/interface/src/ShellLayout.tsx:110-113, 140@723724b-148.
- Sidebar: card inside an 8px inset (outer `p-2`): `rounded-2xl`, `bg-sidebar/65`; while Quick Preview or Size view is active it becomes `bg-sidebar/80` plus `backdrop-blur-2xl` (the preview sits behind it). packages/interface/src/components/Sidebar/index.tsx:350-366@723724b.
- Inspector: same card treatment with an 8px inset (`p-2` wrapper). packages/interface/src/ShellLayout.tsx:218-224@723724b, packages/interface/src/components/Inspector/Inspector.tsx:81-86@723724b.
- Geometry: `overlayLeft` = 220 when the sidebar is visible (floating only, else 0); `overlayRight` = 280 when the inspector shows (both modes). The top bar gets left = overlayLeft + 4 and right = overlayRight + 4 in floating mode, or the plain values in inset mode. packages/interface/src/ShellLayout.tsx:97-104, 159@723724b-169.

Layers inside the workspace (z-index, top to bottom):

| z | Element | Notes | Source |
|---|---|---|---|
| 65 | Sidebar motion column, inspector motion column | above everything in the workspace | packages/interface/src/ShellLayout.tsx:127, 216@723724b |
| 60 | Top bar | absolute, h-12 | packages/interface/src/TopBar/TopBar.tsx:35@723724b |
| 45 | Tab bar while Size view is active | absolute at top 48, padded by overlay insets | packages/interface/src/ShellLayout.tsx:171-183@723724b |
| 40 | Quick Preview portal layer (id from PREVIEW_LAYER_ID) | pointer-events none except children | packages/interface/src/ShellLayout.tsx:149-152@723724b |
| 38 (30 in Size view) | Content column (pt-12, tab bar, Outlet, TagAssignmentMode) | | packages/interface/src/ShellLayout.tsx:185-204@723724b |
| 37 | Top fade: 128px (h-32) gradient from bg-app to transparent | sits under the content column | packages/interface/src/ShellLayout.tsx:157@723724b |
| 35 | size-view-layer portal | | packages/interface/src/ShellLayout.tsx:153-156@723724b |

The content column: `relative flex min-w-0 flex-1 flex-col overflow-hidden pt-12`; tab bar first (hidden here while Size view is active), then a `relative flex-1 overflow-hidden` host with the route Outlet and the TagAssignmentMode bar (the behavior pages ([keyboard.md](keyboard.md) and the pages it links)). packages/interface/src/ShellLayout.tsx:185-204@723724b.

### Behavior

1. Sidebar visibility comes from the explorer context (`sidebarVisible`, default true). Show and hide animate width 0 to 220 and x -220 to 0 over 0.3s with ease [0.25, 1, 0.5, 1]; `AnimatePresence mode="popLayout"`, no initial animation. packages/interface/src/ShellLayout.tsx:117-137@723724b.
2. The inspector shows when `inspectorVisible && pathname !== "/" && viewMode !== "knowledge"`. It animates width 0 to 280 over 0.3s, same ease. packages/interface/src/ShellLayout.tsx:49-51, 96, 206@723724b-238.
3. Pop out (Tauri): the inspector footer button calls `showWindow({type: "Inspector", item_id: null})` and hides the embedded inspector; the `inspector-window-closed` window event sets it visible again. packages/interface/src/ShellLayout.tsx:54-92@723724b.
4. Sidebar and inspector receive `isPreviewActive = quickPreviewFileId != null || viewMode === "size"` to switch to their translucent, blurred style. packages/interface/src/ShellLayout.tsx:94-95, 129-134, 225@723724b-234.
5. KeyboardHandler, QuickPreviewSyncer and QuickPreviewController (with sidebar and inspector widths) are mounted once per shell. packages/interface/src/ShellLayout.tsx:242-247@723724b.

### Source

| Part | Citation |
|---|---|
| Layout store | packages/interface/src/stores/shellLayoutStore.ts:1-64@723724b |
| Geometry constants | packages/interface/src/contexts/ShellGeometryContext.tsx:1-21@723724b |
| Root and modes | packages/interface/src/ShellLayout.tsx:106-148@723724b |
| Layers | packages/interface/src/ShellLayout.tsx:149-204@723724b |
| Inspector column | packages/interface/src/ShellLayout.tsx:206-238@723724b |
| Pop-out wiring | packages/interface/src/ShellLayout.tsx:54-92@723724b |

### Wire ops

None.

### Replicate

- **R-SHL-17** [4] Two layout modes, inset (default) and floating, persisted per client under spacedrive-shell-layout; other windows follow changes live.
- **R-SHL-18** [4] Inset: sidebar flat on the window color, content in a 16px-radius bordered card with 10px margins (left margin only when the sidebar is hidden).
- **R-SHL-19** [4] Floating: sidebar and inspector are 16px-radius translucent cards inset 8px; top bar spans between them with 4px extra clearance.
- **R-SHL-20** [4] Sidebar and inspector slide or grow over 0.3s with ease (0.25, 1, 0.5, 1).
- **R-SHL-21** [4] Inspector never shows on "/" or in Knowledge view, even when toggled on.
- **R-SHL-22** [4] Sidebar and inspector turn more opaque with background blur while Quick Preview or Size view is active.
- **R-SHL-23** [4] A 128px top fade from the app color to transparent sits behind the content under the top bar.

### Known gaps

- **G-SHL-13** Panel visibility is not persisted; every launch shows both panels. Gap (Finder remembers). Replicate as-is unless a maintainer decides otherwise.
- **G-SHL-14** The inspector column shows on non-explorer routes (Storage, Activity, Trash, Protection) because only "/" and Knowledge view hide it, and those routes have no toggle. Behavior is user-visible; replicate, list as gap.
- **G-SHL-15** In floating mode the 128px fade covers the full window width, including under the floating sidebar (it is positioned against the root). Minor.

### States to compare in the React app

- Inset mode, explorer on Demo Home: /explorer via sidebar Places > Home (default mode).
- Floating mode: set Settings > Appearance layout to floating ([settings.md](settings.md)), then the same explorer view.
- Both panels hidden: on an explorer route click the sidebar toggle and the inspector toggle.
- Quick Preview open (Space on a photo in Photos) to show the blurred sidebar in floating mode.

## 5. Top bar (TopBar/*) and what each route puts in it

### Looks

- Container: absolute, top 0, z 60, height 48px, left and right from the shell geometry; it is a drag region on desktop. Inner row: `relative flex h-full items-center gap-3 overflow-hidden px-3` (12px side padding, 12px between the three sections). On Tauri macOS with the sidebar hidden, left padding becomes 90px. packages/interface/src/TopBar/TopBar.tsx:12-55@723724b.
- Sections: left and right are `flex items-center gap-2` (8px between items); center is `flex-1 flex items-center justify-center gap-2`. Each item is wrapped in an `inline-flex` measured box. packages/interface/src/TopBar/Section.tsx:41-45, 65@723724b-67.
- The bar has no background of its own. The 128px fade (section 4) and each control's own translucent pill provide contrast.
- Overflow button: a CircleButton (32px circle) with the DotsThree icon, `active` while open. Menu: Radix dropdown, `min-w-[180px] rounded-lg bg-app border border-app-line shadow-2xl py-1`, offset 8px, aligned start. Rows `px-3 py-2 text-sm text-menu-ink hover:bg-app-hover/50`. Rows that open a submenu show a trailing text glyph "▶" in `text-menu-faint text-xs`. packages/interface/src/TopBar/OverflowMenu.tsx:11-66@723724b.

Shared controls used in the bar (from @spacedrive/primitives):

| Control | Spec | Source |
|---|---|---|
| CircleButton | circle, 1px border-app-line/50, backdrop-blur-xl, active:scale-95. Sizes sm 28, md 32 (default), lg 36. Variants: default bg-app-overlay/80, hover bg-app-box and text-sidebar-ink; active bg-app-overlay text-sidebar-ink; accent border-accent/30 bg-accent/20 text-accent. Icon 18px bold. With children it becomes a pill: w-auto, gap 8px, px-3, label text-xs medium | @spacedrive/primitives@0.2.3:src/CircleButton.tsx:7-36, 64-83 |
| CircleButtonGroup | h-8 pill, border-app-line/50, bg-app-overlay/80, blur; children lose their own border and background, hover bg-app-box; 1px x 20px divider bg-sidebar-line/30 between | @spacedrive/primitives@0.2.3:src/CircleButtonGroup.tsx:9-44 |
| SearchBar | h-8 pill, px-3, gap 8px, border-app-line/30, bg-app-overlay/80, hover bg-app-box, focus-within bg-sidebar-box/30. MagnifyingGlass 18px text-ink-faint. Input text-xs medium text-sidebar-ink. Clear X (12px) appears when non-empty | @spacedrive/primitives@0.2.3:src/SearchBar.tsx:42-79 |

Explorer top bar set (registered by ExplorerView, hidden entirely while Quick Preview is open):

| Order | id | Section | Priority | Content | Overflow behavior | Source |
|---|---|---|---|---|---|---|
| 1 | sidebar-toggle | left | normal | CircleButton SidebarSimple, active when the sidebar is hidden | overflow row "Sidebar" (click toggles) | packages/interface/src/routes/explorer/ExplorerView.tsx:262-277@723724b |
| 2 | navigation | left | high | CircleButtonGroup with ArrowLeft (disabled when !canGoBack) and ArrowRight (disabled when !canGoForward) | never overflows | packages/interface/src/routes/explorer/ExplorerView.tsx:278-295@723724b |
| 3 | path-bar | left | high | PathBar (below), only when a path is active; in Column view it shows the deepest column | never | packages/interface/src/routes/explorer/ExplorerView.tsx:107-113, 296-308@723724b |
| 3 | virtual-path-bar | left | high | VirtualPathBar for device views | never | packages/interface/src/routes/explorer/ExplorerView.tsx:309-320@723724b |
| 4 | search | right | high | ExpandableSearchField (section 11) | never | packages/interface/src/routes/explorer/ExplorerView.tsx:325-350@723724b |
| 5 | tag-mode | right | low | CircleButton Tag icon, active while tag assignment mode is on | row "Tags" (click toggles) | packages/interface/src/routes/explorer/ExplorerView.tsx:351-364@723724b |
| 6 | view-mode | right | normal | ViewModeMenu (the explorer pages ([explorer.md](explorer.md))) | submenu with ViewModeMenuPanel | packages/interface/src/routes/explorer/ExplorerView.tsx:365-375@723724b |
| 7 | view-settings | right | low | ViewSettings (the explorer pages ([explorer.md](explorer.md))) | submenu with ViewSettingsPanel | packages/interface/src/routes/explorer/ExplorerView.tsx:376-385@723724b |
| 8 | sort | right | low | SortMenu (the explorer pages ([explorer.md](explorer.md))) | submenu with SortMenuPanel | packages/interface/src/routes/explorer/ExplorerView.tsx:386-397@723724b |
| 9 | inspector-toggle | right | high | CircleButton Info, active when the inspector is hidden | never | packages/interface/src/routes/explorer/ExplorerView.tsx:398-413@723724b |

Other routes:

| Route | Left | Center | Right | Source |
|---|---|---|---|---|
| / | "Home" (text-ink text-xl font-bold) | | "Add Storage" CircleButton pill with Plus, forced accent: !bg-accent, hover !bg-accent-deep, !text-white; opens the Add to Library dialog and navigates to the added path | packages/interface/src/routes/overview/OverviewTopBar.tsx:12-49@723724b |
| /sources | back (ArrowLeft, navigate -1); "Storage" (text-xl bold) | | SearchBar "Search sources..." 256px wide; Usage (ChartPieSlice, to /analyzer, priority normal); Add Source (Plus, opens a new tab "Adapters" at /sources/adapters) | packages/interface/src/routes/sources/index.tsx:59-112@723724b |
| /sources/adapters | back; "Data Adapters" (text-xs medium) | | ExpandableSearchButton "Search adapters..."; Install (FolderOpen) | packages/interface/src/routes/sources/Adapters.tsx:42-95@723724b |
| /sources/:id | back (to /sources); SourcePathBar | | ExpandableSearchButton "Search items..."; Sync (ArrowsClockwise, active while syncing); More menu (priority normal) | packages/interface/src/routes/sources/SourceDetail.tsx:219-297@723724b |
| /trash | | Trash icon 18 bold + "Trash" text-sm semibold | | packages/interface/src/routes/trash/index.tsx:53-62@723724b |
| /videos | (explorer set) | Videos title | (explorer set) | packages/interface/src/routes/videos/index.tsx:88-99@723724b |
| /redundancy | "Protection" title | | | packages/interface/src/routes/redundancy/index.tsx:57-92@723724b |
| /redundancy/at-risk, compare, duplicates | page title | | | packages/interface/src/routes/redundancy/at-risk.tsx:94-99@723724b, packages/interface/src/routes/redundancy/compare.tsx:145-150@723724b, packages/interface/src/routes/redundancy/duplicates.tsx:83-87@723724b |
| Quick Preview fullscreen | preview-navigation | preview-filename | preview-close | packages/interface/src/components/QuickPreview/QuickPreviewFullscreen.tsx:195-225@723724b (the panel and route pages ([inspector.md](inspector.md), [quick-preview.md](quick-preview.md), [dialogs.md](dialogs.md), [routes.md](routes.md))) |

PathBar (top bar item; the behavior pages ([keyboard.md](keyboard.md) and the pages it links) may cover behavior in more depth):

- Pill h-8, px-3, gap 6px, border-app-line/50, bg-app-overlay/80, blur; focus-within bg-sidebar-box/30. A 20px device icon (opacity 60, 100 on hover) navigates to the device view. packages/interface/src/routes/explorer/components/PathBar.tsx:852-891@723724b.
- Width animates (0.2s, same ease) between four states: collapsed shows the current folder name (width = name length x 8.5 + 70); hover expands to breadcrumbs (sum of segment lengths x 6.5 + 16 per separator + 70, max 600); hover while holding Shift shows the full URI (length x 7 + 70, max 600); edit mode (click on the pill background) shows an input (max(200, min(len x 7 + 70, 600))). Enter navigates, Escape or blur cancels. packages/interface/src/routes/explorer/components/PathBar.tsx:743-850, 893@723724b-988.
- Breadcrumb segments are text-xs medium; the last is text-sidebar-ink and inert, earlier ones dull and clickable; CaretRight 12px separators enter edit mode when clicked. packages/interface/src/routes/explorer/components/PathBar.tsx:928-973@723724b.
- A status CircleButton follows the pill: icon CircleDashed (loading), SpinnerGap spinning (indexing), WarningCircle amber-400 (warning), Stack otherwise; accent when the path is in a watched source; faint when remote. Its popover (360px, bg-app-box, rounded-2xl) shows the folder, source, watcher and storage state, Reindex, Open source, Add as a source, Open volume in Storage, and "Pin this folder" / "Unpin <name>". It refetches paths.context every 1s while open. packages/interface/src/routes/explorer/components/PathBar.tsx:181-705@723724b.

VirtualPathBar: h-8 pill, border-sidebar-line/30, bg-sidebar-box/20, blur; 20px device icon at 60% opacity; label is the device name, "All Devices", or "Virtual View"; width animates from 150 to min(len x 8.5 + 70, 400). packages/interface/src/routes/explorer/components/VirtualPathBar.tsx:16-57@723724b.

### Behavior

Registration:

1. A page renders `<TopBarPortal left center right>`; each `<TopBarItem id label priority onClick submenuContent>` registers itself on mount and unregisters on unmount. Items render nothing in place; the TopBar renders them. packages/interface/src/TopBar/Portal.tsx:9-29@723724b, packages/interface/src/TopBar/Item.tsx:21-53@723724b.
2. Item ids are global; two pages that are mounted at once with the same id overwrite each other. Registration order is insertion order of a Map, so items appear in the order they first mounted. packages/interface/src/TopBar/Context.tsx:47-94@723724b.
3. A change of label, priority, position or onClick re-sorts and re-measures; a change of only the element swaps it in place. packages/interface/src/TopBar/Context.tsx:57-90@723724b.

Overflow (left and right sections only; center never overflows):

1. Available width = bar width - 24 (padding) - 24 (section gaps). Each side may use up to 45% of it. packages/interface/src/TopBar/useOverflowCalculation.ts:61-83@723724b.
2. Items on a side are sorted high, normal, low. All high items are always visible. Normal then low items are added while `used + itemWidth + 8 + reserved(44 if anything already overflowed) + 60 (safety)` fits; the rest overflow. packages/interface/src/TopBar/useOverflowCalculation.ts:4-48@723724b.
3. Overflowed items collect in the DotsThree menu at the end of that side. An item with onClick becomes a plain row with its label; an item with submenuContent (or no onClick) becomes a submenu showing submenuContent or the item itself. packages/interface/src/TopBar/OverflowMenu.tsx:31-62@723724b, packages/interface/src/TopBar/Section.tsx:76@723724b.
4. Recalculates on any width change of the bar (ResizeObserver) or of any item. packages/interface/src/TopBar/useOverflowCalculation.ts:121-139@723724b, packages/interface/src/TopBar/Section.tsx:14-39@723724b.

Visual order within a side stays registration order, not priority order (the sort only decides which items fit). packages/interface/src/TopBar/Section.tsx:60-62@723724b.

### Source

| Part | Citation |
|---|---|
| Bar container and traffic-light reserve | packages/interface/src/TopBar/TopBar.tsx:12-56@723724b |
| Registry | packages/interface/src/TopBar/Context.tsx:37-153@723724b |
| Item and portal | packages/interface/src/TopBar/Item.tsx:21-53@723724b, packages/interface/src/TopBar/Portal.tsx:9-29@723724b |
| Sections | packages/interface/src/TopBar/Section.tsx:48-79@723724b |
| Overflow math | packages/interface/src/TopBar/useOverflowCalculation.ts:1-142@723724b |
| Overflow menu | packages/interface/src/TopBar/OverflowMenu.tsx:11-66@723724b |
| Explorer set | packages/interface/src/routes/explorer/ExplorerView.tsx:256-417@723724b |
| PathBar | packages/interface/src/routes/explorer/components/PathBar.tsx:181-993@723724b |

### Wire ops

| Op | Wire string | Input | Reads | Call site |
|---|---|---|---|---|
| Path status | query:paths.context | `{path: SdPath}` | availability, map_state, watcher_state, watcher_root, storage.*, source{id,name,root,attached}, system_place, canonical_path | useLibraryQuery, packages/interface/src/routes/explorer/components/PathBar.tsx:185-200@723724b |
| Reindex | action:sources.track.input | source root (the behavior pages ([keyboard.md](keyboard.md) and the pages it links)) | | packages/interface/src/routes/explorer/components/PathBar.tsx:204-206@723724b |
| Pin / unpin | action:layouts.add_item.input, action:layouts.delete_item.input | layout item | | packages/interface/src/routes/explorer/components/PathBar.tsx:216-217@723724b |
| Layout for pin state | query:layouts.list, query:layouts.get_sidebar | see section 6 | | packages/interface/src/routes/explorer/components/PathBar.tsx:210-215@723724b |

### Replicate

- **R-SHL-24** [5] 48px bar, 12px side padding, three sections with 12px gaps, 8px between items, center section truly centered and flexible.
- **R-SHL-25** [5] Per-route registration: each route declares left, center and right items with id, label and priority; unmount removes them.
- **R-SHL-26** [5] Overflow: each side gets at most 45% of the bar; high-priority items never overflow; overflowed items go into a DotsThree menu at the end of that side, with simple rows for toggles and submenus for menus.
- **R-SHL-27** [5] Explorer set in the exact order: Sidebar toggle, Back/Forward group, Path pill (left); Search, Tags, View mode, View settings, Sort, Inspector toggle (right).
- **R-SHL-28** [5] Sidebar and Inspector toggle buttons show the active (filled) style when their panel is hidden.
- **R-SHL-29** [5] The explorer set disappears while Quick Preview is open (Quick Preview registers its own).
- **R-SHL-30** [5] Home: "Home" title left, accent "Add Storage" pill right.
- **R-SHL-31** [5] Path pill: collapsed name, breadcrumbs on hover, full URI with Shift held, click to edit, Enter/Escape; status button with the colored icons listed.

### Known gaps

- **G-SHL-16** Inverted active state on the panel toggles (active means hidden). It is user-visible and consistent; replicate, and list for review.
- **G-SHL-17** The overflow submenu arrow is a text "▶" character rather than an icon. Replace with the official caret icon only if the icon study ([icons.md](icons.md)) approves; otherwise replicate.
- **G-SHL-18** Storage page SearchBar is dead: value "" and no-op handlers (packages/interface/src/routes/sources/index.tsx:77-85@723724b). Do not replicate typing into it as functional; keep it visually and mark as gap.
- **G-SHL-19** Adapters "Install" button does nothing (TODO, packages/interface/src/routes/sources/Adapters.tsx:80-92@723724b). Gap.
- **G-SHL-20** No sidebar toggle on non-explorer routes; once hidden on an explorer route, Home, Storage and Activity have no control to bring it back. Gap.
- **G-SHL-21** PathBar width uses character-count estimates, not measured text; long names can clip. Replicate the clamp values; measuring text is an acceptable improvement only if approved.

### States to compare in the React app

- Explorer top bar at full width on Demo Home > Photos.
- Narrow window (about 800px wide) on the same folder to show the overflow DotsThree menu, then the menu open.
- PathBar hover state (breadcrumbs) and Shift-hover state (URI) on Code/sqlite/test.
- PathBar edit mode: click the empty area of the pill.
- Path status popover: click the status button right of the pill.
- Home top bar (/).
- Storage top bar (/sources).
- Trash top bar (/trash).

## 17. Contexts and cross-cutting chrome state

### Looks

None.

### Behavior

- PlatformContext: the platform capability interface. `platform` is "web" or "tauri"; everything else is optional and feature-detected at call sites (pickers, reveal, share, open-with, menu items, library id sync across windows, showWindow, window events, selection sync, update check, version, daemon control, native drag, native keybinds). packages/interface/src/contexts/PlatformContext.tsx:9-175@723724b.
- ServerContext: holds the daemon HTTP server URL (from getDaemonStatus, refreshed on daemon-connected) and the current library id (from the client, the platform and library-changed events). Builds URLs: sidecars `<server>/sidecar/<library>/<content_uuid>/<kind>/<variant>.<format>[?v=<version>]`, hot thumbs `<server>/hot-thumb/<source>/<record>/<version>`, hot thumbstrips `<server>/hot-thumbstrip/<source>/<record>/<version>`, extension bundles `<server>/extension/<id>/<bundle>`. packages/interface/src/contexts/ServerContext.tsx:80-233@723724b.
- ShellGeometryContext: mode and overlay insets (section 4). packages/interface/src/contexts/ShellGeometryContext.tsx:1-21@723724b.
- SpacedriveContext: re-exports ts-client hooks. packages/interface/src/contexts/SpacedriveContext.tsx:1-28@723724b.
- WebContextMenuProvider: renders context menus as a Radix dropdown anchored at the cursor: `bg-menu border-menu-line`, min 200px, rounded-lg, py 4px, shadow-2xl, z 100, collision padding 8px; rows mx 4px, px 8px, py 4px, rounded-md, text-sm, 16px bold icon, trailing keybind text in menu-faint; danger rows text-status-error; highlighted row bg-menu-hover; submenus with a CaretRight. Opening a new menu closes the old one first and reopens on the next frame. The behavior pages ([keyboard.md](keyboard.md) and the pages it links) owns when it is used versus native menus. packages/interface/src/contexts/WebContextMenuContext.tsx:30-172@723724b.

Token naming problem visible in chrome: several classes use camelCase names that are not tokens in @spacedrive/tokens (theme.css defines sidebar-ink-dull, sidebar-ink-faint, app-dark-box), so Tailwind generates no rule and the element inherits its color: `text-sidebar-inkDull` (CircleButton default variant @spacedrive/primitives@0.2.3:src/CircleButton.tsx:19, SelectPill sidebar @spacedrive/primitives@0.2.3:src/SelectPill.tsx:18, SearchBar clear icon @spacedrive/primitives@0.2.3:src/SearchBar.tsx:76, Inspector pop-out icon and empty text packages/interface/src/components/Inspector/Inspector.tsx:116, 130@723724b, packages/interface/src/components/Sources/SourcePathBar.tsx:23@723724b, packages/interface/src/routes/explorer/components/PathBar.tsx:947@723724b), `placeholder:text-sidebar-inkFaint` (@spacedrive/primitives@0.2.3:src/SearchBar.tsx:64), `bg-app-darkBox` (packages/interface/src/components/ErrorBoundary.tsx:31@723724b, Spaces snapshot rows packages/interface/src/components/Spaces/SpaceVersioning.tsx:171@723724b). [visual-system.md](visual-system.md) should confirm. For GPUI, match what renders: these elements show the inherited color (usually sidebar-ink from the shell root), not the dull token.

### Source

As cited.

### Wire ops

None directly.

### Replicate

- **R-SHL-32** [17] Sidecar and hot-thumb URL shapes exactly as above.
- **R-SHL-33** [17] Library switches propagate to every window (Tauri) and update the server context.

### Known gaps

- **G-SHL-22** The camelCase token classes above. List as gap; replicate the rendered result, not the intended dull color, unless a maintainer decides to fix it.

### States to compare in the React app

- Explorer top bar buttons at rest, to confirm the inherited icon color of CircleButton.

## 18. Persistence keys (chrome)

| Key | Store | Shape | Source |
|---|---|---|---|
| spacedrive-shell-layout | localStorage | "inset" or "floating" | packages/interface/src/stores/shellLayoutStore.ts:5@723724b |
| sd-tabs-state | localStorage | {tabs, activeTabId, explorerStates, defaultNewTabPath} | packages/interface/src/components/TabManager/TabManagerContext.tsx:123-130@723724b |
| spacedrive-sidebar | localStorage (zustand persist, version 1) | {currentLayoutId} | packages/ts-client/src/stores/sidebar.ts:54-67@723724b |
| spacedrive-sync-preferences | localStorage (zustand) | includes autoSwitchOnSync | packages/ts-client/src/stores/syncPreferences.ts:13-20@723724b |
| Current library | Tauri platform state (shared by windows); web: in memory, first library on load, or ?library= for the Settings tab | | apps/tauri/src/App.tsx:102-121@723724b, packages/interface/src/components/Sidebar/index.tsx:279-292@723724b, apps/web/src/main.tsx:35-37@723724b |
| Group collapsed | daemon (layouts.update_group) | is_collapsed | packages/interface/src/components/Sidebar/index.tsx:166-177@723724b |
| Sidebar and inspector visibility | not persisted | | packages/interface/src/routes/explorer/context.tsx:455-459@723724b |
