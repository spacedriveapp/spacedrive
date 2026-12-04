# Sidebar

Part of the [React UI reference](README.md). The left sidebar: library switcher, fixed items, Spaces, Places and sources, tags, the Activity and Settings buttons, and their menus and dialogs.

Replicate items are numbered `R-SB-n` and known gaps `G-SB-n`. Cite them in GPUI pull requests and tick the page in [PARITY.md](PARITY.md).

## Screenshots

Captured from the React web build against the demo library at 1280 by 800, 1x. See [README.md](README.md#screenshots) for how they were made.

| State | Dark | Light |
|---|---|---|
| Home (`/`) on the demo library | ![home, dark](shots/home--dark.webp) | ![home, light](shots/home--light.webp) |
| Library switcher menu open | ![home-library-menu, dark](shots/home-library-menu--dark.webp) | ![home-library-menu, light](shots/home-library-menu--light.webp) |
| Right-click on a Places row (Places rows have no menu) | ![ctx-sidebar-place, dark](shots/ctx-sidebar-place--dark.webp) | ![ctx-sidebar-place, light](shots/ctx-sidebar-place--light.webp) |
| New workspace dialog (Spaces +) | ![new-space-dialog, dark](shots/new-space-dialog--dark.webp) | ![new-space-dialog, light](shots/new-space-dialog--light.webp) |

## 6. Sidebar

### Looks

Structure, outside in (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:349-677@5bb883a):

1. Column: width 220px, `p-2` (8px) on all sides. Lines 350-353.
2. Card: full height, overflow hidden. Inset mode: `bg-sidebar`. Floating mode: `rounded-2xl bg-sidebar/65`, or `bg-sidebar/80 backdrop-blur-2xl` while Quick Preview or Size view is active. Lines 354-366.
3. `<nav aria-label="Library">`: flex column, padding 10px (`p-2.5`), bottom 8px, z 51; top padding 43px on Tauri. Lines 367-373.
4. Library switcher pill (top). Lines 374-384.
5. Scroll region: `mt-4` (16px below the switcher), sections separated by 16px (`gap-4`), vertical scroll with hidden scrollbar, bottom padding 32px, and a 40px fade-out mask at the bottom edge (`mask-fade-out`). Line 386, spacedriveapp/spacedrive-interface:apps/web/src/index.css:60-71@5bb883a.
6. Footer: `pt-2`, space-between: Activity button left, Settings button right. Lines 623-668.

Library switcher (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/LibrarySwitcher.tsx:44-141@5bb883a):

- Trigger: SelectPill variant "sidebar", size "lg": height 36px, full pill, px 14px, text-sm (12.8px) medium, 1px border-sidebar-line/30, bg-sidebar-box/20, backdrop-blur-xl, hover bg-sidebar-box/30 and text-sidebar-ink. Content: Books icon 16px bold in `text-accent`, then the library name (truncate) or "Select Library", then a 12px CaretDown. spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/LibrarySwitcher.tsx:46-53@5bb883a, @spacedrive/primitives@0.2.3:src/SelectPill.tsx:8-37, 55-56.
- Menu: Radix dropdown from primitives, z 100, min width equal to the trigger width, padding 4px. spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/LibrarySwitcher.tsx:55@5bb883a.
  - One row per library: `rounded-md px-2 py-1.5 text-sm`, gap 8px. The current library uses `bg-sidebar-selected text-sidebar-ink` and a trailing Check (14px bold); others `text-sidebar-ink-dull` with hover `bg-sidebar-box`. Lines 56-74.
  - Only when there are 2+ layouts: separator, a "LAYOUTS" caption (10px semibold uppercase, sidebar-ink-faint), one row per layout with an 8px color dot (the layout's `color`), its name, and a Check on the current one. Lines 76-101.
  - Separator, then action rows with 16px bold icons: Manage Storage (HardDrives), Pair a Device (DeviceMobile), Library Settings (GearSix), New Library (Plus), New Layout (Plus). Lines 103-138.

Section header (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/SidebarSection.tsx:15-55@5bb883a):

- Section: `space-y-1` (4px between header and rows). Untitled sections have no header.
- Header row: height 24px, px 4px, gap 4px. Title button: px 4px, text 11px semibold uppercase, tracking-wide, `text-sidebar-ink-faint`; hover `text-sidebar-ink-dull` only if collapsible. A collapsible header shows a 10px bold CaretRight before the title, rotated 90 degrees when expanded (CSS transition). An optional action element sits at the right end.
- Rows: `space-y-0.5` (2px apart). Hidden entirely when collapsed.

Row (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/SidebarItem.tsx:41-124@5bb883a):

- A button, height 32px, full width, `rounded-lg` (8px), px 8px, gap 8px, text-sm (12.8px) medium, left aligned, color transition.
- Icon slot 16 x 16, centered. Phosphor icons at 16px weight bold. Image icons are passed in: system folders and sources use 18px images (overflowing the 16px slot slightly, `max-w-none`); tags use an 8px TagDot; pinned items with a resolved file use a 16px thumbnail. Inactive icon opacity 70%, 100% on row hover.
- Label: flex-1, truncate.
- Optional trailing status glyph: 14px bold icon in a 16px box, `text-sidebar-ink-faint`, with a tooltip on the right naming the state.
- States: active `bg-sidebar-selected text-sidebar-ink` (icon at 100%); inactive by tone: default `text-sidebar-ink-dull`, muted `text-sidebar-ink-faint`, warning `text-status-warning`; hover (inactive) `bg-sidebar-box text-sidebar-ink`; keyboard focus ring 2px `accent/70`; disabled `opacity-40 cursor-not-allowed`.
- Native tooltip (title attribute) is `title ?? label`.

Footer buttons (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:623-668@5bb883a):

- Activity: CircleButton size lg (36px), icon ListBullets, or CircleNotch spinning while any job runs or sync is backfilling or catching up. Variant accent (border-accent/30, bg-accent/20, text-accent) when on /activity or /jobs. Title and aria-label "Activity" or "Activity (N active job|jobs)".
- Count badge when N > 0: absolute at top -4px, right -4px; height 16px, min width 16px, px 4px, full pill, `bg-accent`, 10px semibold white text. N = running + paused jobs (queued are not counted).
- Settings: CircleButton lg, GearSix, title "Settings".

Sections and rows, in order (all hrefs are router paths):

| # | Section title | Row | Icon (source) | Target | Shown when | Source |
|---|---|---|---|---|---|---|
| 1 | (none) | Home | House (Phosphor) | / | always | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:388-393@5bb883a |
| | | Recents | Clock | /recents | always | 394-399 |
| | | Photos | Images | /sources/<photo source id> | a source with data_type "photo" exists | 400-407 |
| | | Screenshots | Camera | /collection/screenshots | always | 408-413 |
| | | Videos | FilmStrip | /videos | always | 414-419 |
| | | Storage | HardDrives | /sources; also active on /sources/adapters/* and /analyzer/* | always | 420-429 |
| | | Protection | ShieldCheck | /redundancy (and children) | always | 430-436 |
| | | Trash | Trash | /trash (and children) | always | 437-443 |
| 2 | SPACES | one row per space | Planet | explorer at the space folder on this device | always (header shows even with zero spaces) | 446, spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpacesSection.tsx:73-107@5bb883a |
| 3 | PLACES | system folders (from paths.system_folders) | Home.webp for "Home", Folder.webp otherwise (@sd/assets/icons), 18px | explorer at the folder | folders or other sources exist | 448-480 |
| | | other sources (not the photo source, not one whose route equals a system folder route) | sourceIcon() image, 18px (section 8) | explorer at root for local filesystem sources; /sources/<id> otherwise | | 481-550 |
| 4 | TAGS | one row per tag (all tags, ordered by path as the daemon returns them) | TagDot md (8px) in the tag color, default #3B82F6 | /tag/<id> | at least one tag | 554-583 |
| 5 | EXTENSIONS | one row per extension view | PuzzlePiece | /extensions/<ext>/<view> | at least one extension view | 585-598 |
| 6 | PINNED | layout root items that are not seeded destinations | per item type (below) | per item type | current layout has such items | 600-610 |
| 7 | <group name> | items of each Custom or QuickAccess group with at least one item | per item type | | | 612-620 |

Source rows also carry availability: tone muted when not available; a trailing status glyph Plugs ("Offline"), Eject ("Unmounted") or Lock ("Locked"); tooltip text from availabilityDescription, else the root path, else the name. spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:75-82, 487-535@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/sourceAvailability.ts:14-66@5bb883a.

Layout item metadata (Pinned and groups), from spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/layoutItemUtils.ts:90-183@5bb883a:

| item_type | Icon | Label | Path |
|---|---|---|---|
| Overview | House | Overview | / |
| Recents | Clock | Recents | /collection/recent |
| Favorites | Heart | Favorites | /favorites |
| FileKinds | Folders | File Kinds | /file-kinds |
| Sources | Database | Sources | /sources |
| Redundancy | ShieldCheck | Redundancy | /redundancy |
| Analyzer | ChartPieSlice | Analyzer | /analyzer |
| Collection{slug} | Camera | slug title-cased by "-" | /collection/<slug> |
| Volume{volume_id} | HardDrive | resolved name, Volume.name, or "Unnamed Volume" | null unless volume data is passed (the sidebar never passes it, so the row is disabled) |
| Tag{tag_id} | Tag | resolved name or "Unnamed Tag" | /tag/<id> |
| Path{sd_path} | Folder.webp image | resolved name or last path segment, or "Path" | /explorer?path=<json> |
| Source{source_id} | Database | "Source" | /sources/<id> |

Seeded types hidden from Pinned: Overview, Recents, Favorites, FileKinds, Sources, Redundancy, Analyzer, and Collection "screenshots". spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:107-122@5bb883a.

CreateLayoutModal (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/CreateLayoutModal.tsx:39-129@5bb883a): Dialog titled "Create Layout", CTA "Create". Fields: "Layout Name" input (placeholder "e.g., Work Files, Personal Photos", autofocus, required); "Color": 8 swatches 32px circles, 2px border, selected scales 110% with a white border: #3B82F6, #8B5CF6, #EC4899, #10B981, #F59E0B, #EF4444, #06B6D4, #6366F1; "Icon": 8 text chips (px-3 py-2 text-sm rounded-lg) naming Planet, Folder, Briefcase, House, Camera, MusicNotes, GameController, Code; selected chip bg-sidebar-selected, others bg-app-input. Defaults: first color, "Planet".

### Behavior

1. Library: on mount, if no current library is set and libraries exist, the first library is selected (through the platform on Tauri so all windows follow, else on the client). Switching from the menu does the same. spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:279-310@5bb883a.
2. Layout: the current layout id comes from the persisted sidebar store (localStorage `spacedrive-sidebar`, key currentLayoutId); if missing or unknown, the first layout is used and written back. spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:209-214, 294-298@5bb883a; spacedriveapp/spacedrive-interface:packages/ts-client/src/stores/sidebar.ts:25-70@5bb883a.
3. Row click: runs onSelect (loads explorer preferences for that layout key) then navigates to href. Disabled rows ignore clicks. spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/SidebarItem.tsx:76-80@5bb883a.
4. Active rule: exact pathname match, and if the href has a query string the query must match exactly too; or pathname equals or starts with "<prefix>/" for any activePathPrefixes. So a Places row is active only at that exact folder, not inside subfolders. spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/SidebarItem.tsx:26-67@5bb883a.
5. Group collapse: clicking a custom group header flips is_collapsed optimistically and calls layouts.update_group; on error it flips back. The built-in sections cannot collapse. spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:157-190@5bb883a.
6. Context menus (right click):
   - Pinned and group rows: Open (if a path), Index Volume (Volume items), separator, Show in Finder with keybind label "⌘⇧R" (Path items with a physical path, when the platform can reveal), separator, Remove from Layout (danger). Separators collapse when their neighbors are hidden (the behavior pages ([keyboard.md](keyboard.md) and the pages it links) owns the context menu engine). spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/useLayoutItemContextMenu.ts:45-132@5bb883a.
   - Space rows: section 7.
   - Built-in rows, Places, Tags and Extensions rows have no context menu.
7. Footer: Activity navigates to /activity. Settings opens the Settings window on page "general"; the switcher's Library Settings opens page "library". spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:312-316, 642@5bb883a, 665.
8. Manage Storage navigates to /sources; Pair a Device opens PairingModal (the panel and route pages ([inspector.md](inspector.md), [quick-preview.md](quick-preview.md), [dialogs.md](dialogs.md), [routes.md](routes.md))); New Library opens the create-library dialog; New Layout opens CreateLayoutModal. spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/LibrarySwitcher.tsx:104-138@5bb883a, spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:381-383, 672@5bb883a-675.
9. Create layout submits only with a non-blank name; on success it resets the form and closes. It does not switch to the new layout. spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/CreateLayoutModal.tsx:54-66@5bb883a.
10. Drag and drop: no sidebar row is a drop target or sortable. Pinning works only through the path status popover ("Pin this folder"). The DndProvider still holds handlers for layout reorder and insert-before/after drops, but nothing in the current sidebar registers those targets. spacedriveapp/spacedrive-interface:packages/interface/src/components/DndProvider.tsx:23-48, 113-181@5bb883a; no useDroppable or useSortable in components/Sidebar.
11. Layout item deletions arriving as ResourceDeleted events for resource_type layout_item are removed from the cached sidebar layout immediately. spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/useLayouts.ts:36-107@5bb883a.

### Source

| Part | Citation |
|---|---|
| Sidebar shell, queries, sections, footer | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:192-678@5bb883a |
| Row | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/SidebarItem.tsx:1-124@5bb883a |
| Section header | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/SidebarSection.tsx:1-55@5bb883a |
| Library switcher | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/LibrarySwitcher.tsx:1-142@5bb883a |
| Layout create dialog | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/CreateLayoutModal.tsx:1-129@5bb883a |
| Layout item metadata | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/layoutItemUtils.ts:1-212@5bb883a |
| Layout item menu | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/useLayoutItemContextMenu.ts:1-133@5bb883a |
| Layout queries and deletion events | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/useLayouts.ts:1-110@5bb883a |
| Volume context menu (used by Home volume bars, not the sidebar) | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/useVolumeContextMenu.ts:31-129@5bb883a, spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/VolumeBar.tsx@5bb883a |
| Legacy drag state helper (only SizeView uses it) | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/dnd.ts:1-44@5bb883a |
| Persisted layout selection | spacedriveapp/spacedrive-interface:packages/ts-client/src/stores/sidebar.ts:25-70@5bb883a |

### Wire ops

| Op | Wire string | Input | Output fields read | Hook and call site |
|---|---|---|---|---|
| Libraries | query:libraries.list | `{include_stats: false}` | id, name | useLibraries, spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:201@5bb883a |
| System folders | query:paths.system_folders | null | folders[].name, path, sd_path | useLibraryQuery, spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:216-220@5bb883a |
| Sources | query:sources.list | `{data_type: null}` | id, name, data_type, root, device_id, attached, volume_state, volume_type | useLibraryQuery, spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:222-226@5bb883a |
| Devices | query:devices.list | `{include_offline: true, include_details: false, show_paired: true}` | id, slug, is_current, form_factor, os | useNormalizedQuery (resourceType "device"), spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:228-245@5bb883a |
| Tags | query:tags.search | `{query: "", limit: null}` | tags[].id, name, path, color | useNormalizedQuery (resourceType "tag"), spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:248-256@5bb883a |
| Extensions | query:extensions.list (core) | `{}` | extensions[].id, name, views[].id, title | useCoreQuery staleTime 30s, spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:258-265@5bb883a |
| Layouts | query:layouts.list | null | layouts[].id, name, color | useNormalizedQuery (resourceType "layout"), spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/useLayouts.ts:13-19@5bb883a |
| Sidebar layout | query:layouts.get_sidebar | `{layout_id}` | layout_items[] (id, item_type, resolved_file), groups[].group (id, name, group_type, is_collapsed), groups[].items | useNormalizedQuery (resourceType "sidebar_layout"), spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/useLayouts.ts:21-34@5bb883a |
| Layout item deletions | event subscription | filter `{resource_type: "layout_item", library_id, include_descendants: false}` | ResourceDeleted.resource_id | client.subscribeFiltered, spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/useLayouts.ts:89-102@5bb883a |
| Group collapse | action:layouts.update_group.input | `{group_id, name: null, is_collapsed}` | | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:167-177@5bb883a |
| Remove from layout | action:layouts.delete_item.input | `{item_id}` | | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/useLayoutItemContextMenu.ts:42, 122@5bb883a |
| Index volume (layout item) | action:volumes.index.input | `{fingerprint, scope: "Recursive"}` | message | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/useLayoutItemContextMenu.ts:43, 72-75@5bb883a |
| Create layout | action:layouts.create.input | `{name, icon, color}` | | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/CreateLayoutModal.tsx:52-61@5bb883a |
| Sync activity (spinner) | query:sync.activity | `{}` | currentState (Backfilling or CatchingUp), peers[].isOnline | spacedriveapp/spacedrive-interface:packages/interface/src/components/SyncMonitor/hooks/useSyncCount.ts:8-24@5bb883a |
| Job counts | see section 12 | | | spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/hooks/JobsContext.tsx:58-64@5bb883a |

### Replicate

- **R-SB-1** [6] 220px sidebar: 8px outer inset, 10px inner padding (43px top on desktop), library pill, 16px gap, scrolling sections with hidden scrollbar and a 40px bottom fade, footer with Activity left and Settings right.
- **R-SB-2** [6] Library pill: 36px, Books icon in accent, name, caret; menu lists libraries (check on current), layouts only when more than one, then Manage Storage, Pair a Device, Library Settings, New Library, New Layout.
- **R-SB-3** [6] Section order: unnamed nav (Home, Recents, Photos if present, Screenshots, Videos, Storage, Protection, Trash), Spaces (always, with a + action), Places, Tags, Extensions, Pinned, custom groups.
- **R-SB-4** [6] Exact Phosphor icons per row as tabled; Places use the Home.webp and Folder.webp assets; sources use sourceIcon().
- **R-SB-5** [6] Row: 32px, 8px radius, 12.8px (text-sm) medium text; active bg sidebar-selected; hover bg sidebar-box; icon 70% opacity until hover or active.
- **R-SB-6** [6] Exact active-row rule including query-string matching and the Storage prefixes (/sources/adapters, /analyzer).
- **R-SB-7** [6] Offline, Unmounted and Locked sources: muted text and a trailing Plugs, Eject or Lock glyph with a tooltip.
- **R-SB-8** [6] Section headers: 11px uppercase semibold faint; custom groups collapsible with a rotating caret, persisted through layouts.update_group with optimistic rollback.
- **R-SB-9** [6] Activity button: spinner icon while jobs run or sync catches up; accent when on /activity; accent count badge (running + paused).
- **R-SB-10** [6] Pinned and group rows' context menu: Open, Index Volume, Show in Finder, Remove from Layout.
- **R-SB-11** [6] First library auto-selected; current layout persisted per client.
- **R-SB-12** [6] Create Layout dialog with the 8 colors and 8 icon names, default Blue and Planet.

### Known gaps

- **G-SB-1** No resize handle for the sidebar; width fixed at 220. Replicate.
- **G-SB-2** Sidebar drag targets were removed; you cannot drop a folder on the sidebar to pin it, nor reorder rows. DndProvider code for it is orphaned. Do not invent drag behavior; list as gap.
- **G-SB-3** "Show in Finder" label and "⌘⇧R" keybind text are hard-coded for all platforms (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/useLayoutItemContextMenu.ts:87, 105@5bb883a). Gap.
- **G-SB-4** Volume layout items always render disabled (no volume data passed). Gap.
- **G-SB-5** Layout icon is chosen at creation but never shown anywhere; the icon picker shows names as text chips instead of icons; the selected swatch border is white, which disappears on the light theme. Gaps.
- **G-SB-6** Built-in nav rows cannot be hidden or reordered by the user.
- **G-SB-7** useSyncCount runs one query with no subscription, so the sync spinner and peer count update only when the query refetches. Gap (section 13).
- **G-SB-8** The Spaces header always renders, even for a library with no spaces. User-visible; replicate.
- **G-SB-9** Space, Places and Tags rows have no drop targets for files. Gap.

### States to compare in the React app

- Sidebar default state on Demo library (Home active at /).
- Sidebar with Recents active (/recents) and with Storage active on /sources/adapters (Storage > Add Source opens it in a new tab).
- Library switcher menu open (click the library pill).
- Hover over a row; keyboard focus ring (Tab into the sidebar).
- Sidebar scrolled to show the bottom fade (needs many tags or a short window).
- Activity button while a job runs (start thumbnail regeneration from an explorer background right-click) with the count badge.
- Create Layout dialog (library menu > New Layout).
- Right-click a Pinned row (pin a folder first: path status button > Pin this folder).
- Light theme sidebar (Settings > Appearance > light), to check source icons and selected colors.

## 7. Spaces (sidebar section and dialogs)

### Looks

- Section titled "SPACES" with a 20px square action button at the header's right: `rounded`, `text-sidebar-ink-faint`, hover `text-sidebar-ink-dull` and `bg-sidebar-box`, Plus icon 12px bold, title and aria-label "New workspace". spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpacesSection.tsx:79-101@5bb883a.
- Row: SidebarItem with the Planet icon. Tone muted and disabled when the space has no path on this device. Tooltip: the path (or "<name> is not on this device"), plus " (used by a, b)" when agents use it. spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpacesSection.tsx:54-68@5bb883a.
- Create dialog: title "New workspace" (workspace kind) or "Make <folder> a space" (folder kind), Planet 20px icon, CTA "Create space", body copy (workspace: "An empty folder for people and agents to work in. Spacedrive creates it in its data folder and tracks it on its own."; folder: "A space is a folder you and your agents work in, with its own settings. Nothing on disk changes."), Name input (placeholder "e.g. Research agent" or the folder name), the path in 11px dull text when a folder, a "Content indexing" switch card (bg-app-box, rounded-md, px-3 py-2, default on, with the explanation text), error text in status-error. spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpaceDialogs.tsx:28-141@5bb883a.
- Settings dialog: fixed 480px wide; title "<name> settings"; CTA "Save" when anything changed, else "Done". Fields: Name, a caption "Workspace · <path>" or "Folder · Not on this device", Content indexing card, Versioning card (section below), "Protected from agents" card listing AGENTS.md, CLAUDE.md, SKILL.md, .git as code chips, then a row with "Give to an agent…" (Robot icon) on the left and "Remove space…" (Trash) on the right. Removing asks inline: "Files stay on disk." plus a red "Remove space" button. spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpaceDialogs.tsx:156-311@5bb883a.
- Versioning card: switch "Versioning" with copy; helper lines when turning off or on; "Keep versions for [N] days unless a snapshot pins them." (number input 80px, 1 to 3650, error "Enter a whole number of days from 1 to 3650."); Snapshots list (name, "N files · size · actor · ago", "Restore all…" which confirms inline with "Each file can be undone." and an accent "Restore all", delete icon button); a "Snapshot name, e.g. Before cleanup" input with "Take snapshot" (Enter also takes it); "Purge history…" with an inline confirm "Deletes every version and snapshot of <name>. This cannot be undone." plus Cancel and a red "Purge history". spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpaceVersioning.tsx:17-294@5bb883a.

### Behavior

1. Row click loads explorer preferences for the space route and navigates to `/explorer?path={"Physical":{"device_slug":<this device>,"path":<space.path>}}`. spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpacesSection.tsx:12-28@5bb883a.
2. Row context menu: Open (if a route), Give to an Agent… (if a path; opens GiveToAgentModal, the panel and route pages ([inspector.md](inspector.md), [quick-preview.md](quick-preview.md), [dialogs.md](dialogs.md), [routes.md](routes.md)), separator, Space Settings…. spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpacesSection.tsx:29-52@5bb883a.
3. The + button creates a workspace space; on success it navigates to the new space's folder. spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpacesSection.tsx:83-95@5bb883a.
4. Create: submit disabled while pending, or for a workspace with a blank name. Success toast "<name> is a space". Failure shows the message inline. spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpaceDialogs.tsx:83-110@5bb883a.
5. Settings: only changed fields are sent (others null). Save is disabled while pending, with a blank name, or an invalid retention. "Done" closes without a call. Remove toasts "<name> is no longer a space. Its files are untouched." spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpaceDialogs.tsx:175-212@5bb883a.
6. Snapshot errors and restore results go to toasts (section 14).

### Source

| Part | Citation |
|---|---|
| Section and rows | spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpacesSection.tsx:1-107@5bb883a |
| Queries | spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/useSpaces.ts:5-14@5bb883a |
| Create and settings dialogs | spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpaceDialogs.tsx:1-311@5bb883a |
| Versioning, snapshots, purge | spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpaceVersioning.tsx:1-294@5bb883a |
| Inspector sections (the panel and route pages ([inspector.md](inspector.md), [quick-preview.md](quick-preview.md), [dialogs.md](dialogs.md), [routes.md](routes.md))) | spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpaceInspectorSection.tsx:9-43@5bb883a, SpaceHistorySection.tsx |

### Wire ops

| Op | Wire string | Input | Reads | Call site |
|---|---|---|---|---|
| List | query:spaces.list | `{source_id: null}` | spaces[].id, name, path, kind, used_by, content_indexing, versioning, retention_days, root | spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/useSpaces.ts:5-7@5bb883a |
| Create | action:spaces.create.input | `{kind, name|null, path|null, content_indexing, protected: null}` | space | spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpaceDialogs.tsx:78-92@5bb883a |
| Update | action:spaces.update.input | `{id, name, content_indexing, versioning, protected: null, retention_days}` (unchanged fields null) | | spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpaceDialogs.tsx:168-196@5bb883a |
| Delete | action:spaces.delete.input | `{id}` | | spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpaceDialogs.tsx:171-206@5bb883a |
| History presence | query:spaces.history | `{id, path: null, limit: 1}` | versions.length | spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpaceVersioning.tsx:32-35@5bb883a |
| Snapshots | query:spaces.snapshot.list | `{id}` | snapshots[].id, name, files, bytes, created_by, at | spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpaceVersioning.tsx:36@5bb883a |
| Take snapshot | action:spaces.snapshot.create.input | `{id, name}` | | spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpaceVersioning.tsx:120-127@5bb883a |
| Delete snapshot | action:spaces.snapshot.delete.input | `{id, snapshot}` | | spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpaceVersioning.tsx:121, 154@5bb883a |
| Restore snapshot | action:spaces.restore.input | `{id, version: null, snapshot, path: null}` | restored, unchanged, failed | spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpaceVersioning.tsx:122, 137-142@5bb883a |
| Purge | action:spaces.history.purge.input | `{id}` | | spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpaceVersioning.tsx:250-254@5bb883a |
| Current actor | query:actors.me | `{}` | actor.id | spacedriveapp/spacedrive-interface:packages/interface/src/components/Activity/ActivityFeed.tsx:18-20@5bb883a |

### Replicate

- **R-SB-13** [7] Spaces section with a + "New workspace" header action that creates and opens a workspace space.
- **R-SB-14** [7] Space rows use Planet; rows for spaces not on this device are muted and disabled.
- **R-SB-15** [7] Space row context menu: Open, Give to an Agent…, Space Settings….
- **R-SB-16** [7] Create and settings dialogs with the exact copy, the inline two-step confirms, and changed-fields-only updates.

### Known gaps

- **G-SB-10** "Per-space patterns come later." is shown to users in the protected card. Replicate the copy as-is.
- **G-SB-11** The settings dialog uses a fixed 480px width override.

### States to compare in the React app

- Spaces section with the + hover (sidebar).
- New workspace dialog (click +).
- Space settings dialog (right-click a space > Space Settings…), including the remove confirmation step. Needs a space in the demo library; create one with + first.

## 8. Sources components (shared by sidebar and Storage pages)

### Looks

- sourceIcon(source, lightTheme, owner): adapter sources (data_type not "filesystem") use Database; replicas (device_id set) use the owner's form factor: Laptop, PC (Desktop), Mobile or Mobile-Android, Tablet, else Server; local filesystem sources use volume_type: External HDD, Network Server, Virtual Database, Cloud via getVolumeIcon(mount_point), else Drive. Dark themes get the pale "_Light" variants and the light theme gets the plain (dark) ones, because the plain assets vanish on a dark sidebar. PC and Mobile-Android have no light variant. spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/sourceIcon.ts:1-73@5bb883a.
- Availability badges: "Locked", "Unmounted", "Offline", none when available; descriptions are full sentences (for example "The drive is not connected. Files stay listed from the last index."). spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/sourceAvailability.ts:14-66@5bb883a.
- Cards (Storage pages, the panel and route pages ([inspector.md](inspector.md), [quick-preview.md](quick-preview.md), [dialogs.md](dialogs.md), [routes.md](routes.md)): SourceCard, DriveSourceCard, ReplicaSourceCard share `rounded-lg border border-app-line bg-app-box p-4`, hover bg-app-hover. SourcePathBar is the h-8 pill used in the source detail top bar ("Sources" > name, item count). SourceStatusBadge is a 6px dot (accent pulsing when syncing, red-400 on error, faint otherwise) plus the status text. SourceTypeIcon renders an adapter SVG or a 4-letter fallback label in a tinted square. spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/SourceCard.tsx:26-63@5bb883a, spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/DriveSourceCard.tsx:28-106@5bb883a, ReplicaSourceCard.tsx, spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/SourcePathBar.tsx:9-39@5bb883a, spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/SourceStatusBadge.tsx:5-20@5bb883a, spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/SourceTypeIcon.tsx:23-46@5bb883a.

### Behavior

1. availability = Locked/Unmounted from volume_state, available when Mounted, otherwise available if attached, else offline. spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/sourceAvailability.ts:14-28@5bb883a.

### Source

See the citations above. Unit tests document the rules: spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/sourceAvailability.test.ts@5bb883a, sourceIcon.test.ts.

### Wire ops

None of their own (they take SourceInfo, IndexSourceInfo and Device values from the callers).

### Replicate

- **R-SB-17** [8] sourceIcon mapping and the inverted light/dark variant choice, exactly.
- **R-SB-18** [8] Availability state strings and descriptions verbatim.

### Known gaps

- **G-SB-12** SourcePathBar uses `text-sidebar-inkDull`, which is not a token (see section 17); the "Sources" link has no defined color.

### States to compare in the React app

- Sidebar Places with Demo Home source (the source row may be folded into the Home system folder if routes match; note which).

## 9. Tags components

### Looks

- TagDot: circle, sm 6px or md 8px, background = tag color (default #3B82F6); clickable variant scales 125% on hover. spacedriveapp/spacedrive-interface:packages/interface/src/components/Tags/TagDot.tsx:4-37@5bb883a.
- TagPill: full pill, sizes xs (px 6, 10px text, 4px dot), sm (px 8, 12px, 6px dot), md (px 10, 14px, 8px dot); background is the color at hex alpha 20 (about 12.5%), text in the color; optional "×" remover. spacedriveapp/spacedrive-interface:packages/interface/src/components/Tags/TagPill.tsx:16-65@5bb883a.
- TagSelector: search row (MagnifyingGlass 16px, placeholder "Search tags...", border-bottom), list max height 256px; "Create tag "<query>"" row with Plus and a ↵ kbd when no exact path match; rows with an 8px dot, the name, and a parent-path chip for nested tags; "No tags yet" when empty. TagSelectorButton wraps it in a 256px popover. spacedriveapp/spacedrive-interface:packages/interface/src/components/Tags/TagSelector.tsx:29-273@5bb883a.

### Behavior

1. Filter by substring of the tag path, case-insensitive; ArrowUp/Down move the highlight, Enter selects or creates, Escape closes. spacedriveapp/spacedrive-interface:packages/interface/src/components/Tags/TagSelector.tsx:59-100@5bb883a.
2. Create assigns a random color, calls tags.create, then tags.apply to the file or content id when given. spacedriveapp/spacedrive-interface:packages/interface/src/components/Tags/TagSelector.tsx:108-141@5bb883a.

### Source

As cited above.

### Wire ops

| Op | Wire string | Input | Call site |
|---|---|---|---|
| List | query:tags.search | `{query: "", limit: null}` | useNormalizedQuery, spacedriveapp/spacedrive-interface:packages/interface/src/components/Tags/TagSelector.tsx:49-56@5bb883a |
| Create | action:tags.create.input | `{path, color, icon: null}` | spacedriveapp/spacedrive-interface:packages/interface/src/components/Tags/TagSelector.tsx:42-44, 115-119@5bb883a |
| Apply | action:tags.apply.input | `{targets: {type: "Content"|"File", ids}, tag_ids}` | spacedriveapp/spacedrive-interface:packages/interface/src/components/Tags/TagSelector.tsx:45-47, 129-132@5bb883a |

### Replicate

- **R-SB-19** [9] Tag color fallback #3B82F6 everywhere; dot sizes 6 and 8px; pill tint at 20 hex alpha.
- **R-SB-20** [9] Tag selector keyboard rules and the create row.

### Known gaps

- **G-SB-13** New tags get a random color (spacedriveapp/spacedrive-interface:packages/interface/src/components/Tags/TagSelector.tsx:112-114@5bb883a). Replicate.
- **G-SB-14** contextTags prop is accepted and ignored (spacedriveapp/spacedrive-interface:packages/interface/src/components/Tags/TagSelector.tsx:32@5bb883a). Dead prop.

### States to compare in the React app

- Sidebar Tags section (needs at least one tag: create one from tag mode, the Tag button in the explorer top bar).
