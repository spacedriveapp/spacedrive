# Search and Recents

Part of the [React UI reference](README.md). The search field in the explorer top bar, the filter bar and scopes, the search results body, and the Recents page.

Replicate items are numbered `R-SRCH-n` and known gaps `G-SRCH-n`. Cite them in GPUI pull requests and tick the page in [PARITY.md](PARITY.md).

## Screenshots

Captured from the React web build against the demo library at 1280 by 800, 1x. See [README.md](README.md#screenshots) for how they were made.

| State | Dark | Light |
|---|---|---|
| Search field open (magnifier button) | ![search-open, dark](shots/search-open--dark.webp) | ![search-open, light](shots/search-open--light.webp) |
| Search for `where` in `Code/sqlite` | ![search-results, dark](shots/search-results--dark.webp) | ![search-results, light](shots/search-results--light.webp) |
| Search filter bar, Kind filter open | ![search-filter-kind, dark](shots/search-filter-kind--dark.webp) | ![search-filter-kind, light](shots/search-filter-kind--light.webp) |
| Recents (`/recents`) with nothing recent in the demo library | ![recents, dark](shots/recents--dark.webp) | ![recents, light](shots/recents--light.webp) |

## 11. Search: field, filter bar, scopes

### Looks

Search field in the explorer top bar (spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/ExpandableSearchButton.tsx:33-110@5bb883a):

- Collapsed: a 32px CircleButton with MagnifyingGlass.
- Expanded: SearchBar 256px wide (h-8 pill, see section 5). Width animates 32 to 256 over 0.2s with ease [0.25, 1, 0.5, 1]; the button and the bar cross-fade (0.15s). The input focuses when the expand animation completes.
- Placeholder "Search in current folder..." when a path is active, else "Search...". spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/ExplorerView.tsx:335-339@5bb883a.

Filter bar (SearchToolbar), shown at the top of the explorer content while search is open or pinned (spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/SearchToolbar.tsx:64-156@5bb883a):

- Row: flex-wrap, gap 8px, px 12px, py 6px, bottom border `border-app-line/50`.
- Scope ToggleGroup: "This Folder", "<source name>" (only when the current path belongs to a source), "Library". Default "This Folder".
- 1px x 16px divider (bg-app-line/60, mx 4px).
- Pills (SelectPill size sm: 28px tall, px 10px, 11px text, caret 12px). Active pills turn `text-accent` including the caret. Labels carry their state:
  - Kind: "Kind", one kind name, or "<first> +N".
  - Size: "Size" or the preset label.
  - Modified: "Modified", a preset label, or "Custom".
  - Extension: "Extension" or ".jpg .pdf".
  - Tags: "Tags", the tag name, or "<first> +N".
- "Hidden" small switch with label (text-xs ink-dull).
- Spacer, then "<n> result(s)" (text-xs ink-faint tabular-nums, toLocaleString) when known and not loading.
- "Close" subtle xs button with X 12px.
- Popovers (offset 8px, aligned start) use OptionList rows. Kind: "Any kind", then image, video, audio, document, text, code, archive, book, then up to 10 more kinds found in the results by count, with counts right-aligned in faint text. Size presets: Any size, < 1 MB, 1–100 MB, > 100 MB (decimal MB). Date presets: Any time, Today (1 day), Last 7 days, Last 30 days, This year (365 days), on ModifiedAt. Extension: a 160px input "jpg, pdf, mp4" applied on Enter or blur (leading dots stripped, lowercased). Tags: "Any tag" then every tag with its 8px color dot and full path. spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/SearchToolbar.tsx:22-55, 168@5bb883a-459.

### Behavior

1. Open: click the field, or Cmd/Ctrl+F on an explorer route (works even when another input has focus). Opening sets the bar state "open". spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/ExplorerView.tsx:143-150@5bb883a, spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/context.tsx:337-340@5bb883a.
2. Typing: queries shorter than 2 characters clear the query at once; longer ones apply after 300ms without typing. Mode switches to search when the query is non-empty or any narrowing filter is set (kind, size, date, extension, tags); hidden and archived alone do not start a search. Losing both returns to browsing while the bar stays open. spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/ExplorerView.tsx:117-128@5bb883a, spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/context.tsx:57-91, 291@5bb883a-308.
3. Click away: while "open", a pointer-down outside the field closes search unless text or a narrowing filter holds it. A pointer-down or focus inside the filter bar pins it ("pinned"), after which outside clicks no longer close it. spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/ExplorerView.tsx:156-188@5bb883a, spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/context.tsx:342-345@5bb883a.
4. Escape in the field blurs and closes; Escape inside the bar closes unless a popover consumed it; the Close button closes. Closing resets scope to "This Folder", clears filters and text, and returns to browse mode. spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/ExplorerView.tsx:134-140, 190-198@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/SearchToolbar.tsx:92-97@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/context.tsx:280-289, 359@5bb883a-365.
5. Any navigation (path, view, back, forward) and entering recents, tag, collection, source or filtered modes also closes search. spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/context.tsx:367-440, 777@5bb883a-823.
6. The clear (X) inside the field empties the text and refocuses; search stays open. spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/ExplorerView.tsx:342-346@5bb883a.
7. Query input sent to the daemon: query text; scope Path(current folder) for "This Folder", Path(source root on the same device slug) for the source scope (sends nothing until resolved), "Library" otherwise; filters in wire shape; mode "Normal"; sort {field from sortBy, direction "Desc"}; pagination {limit 1000, offset 0}. spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:56-111@5bb883a.
8. Content and semantic search run beside file search over the same scope, one request per scope: a folder scope asks that folder; library scope asks every local, attached filesystem source whose identify_content setting is not false. Content asks kinds transcript, scene, caption, 50 hits per scope; semantic asks 30 files per scope and interleaves sources by rank. Semantic availability is checked per scope (staleTime 30s). spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useContentSearch.ts:16-169@5bb883a, spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useSemanticSearch.ts:13-140@5bb883a. Result rendering is the explorer pages ([explorer.md](explorer.md)) (SearchView).

ExpandableSearchButton (Storage subpages, Adapters, Source detail): local filter field that expands on click, stays open while it has text, collapses on blur or outside mousedown when empty. spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/ExpandableSearchButton.tsx:123-180@5bb883a.

### Source

| Part | Citation |
|---|---|
| Field | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/ExpandableSearchButton.tsx:1-180@5bb883a |
| Field wiring, debounce, outside click | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/ExplorerView.tsx:115-198, 325-350, 425@5bb883a |
| State machine | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/context.tsx:51-91, 280-365@5bb883a |
| Filter bar | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/SearchToolbar.tsx:1-459@5bb883a |
| Query input | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:56-111@5bb883a |
| Content search | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useContentSearch.ts:1-169@5bb883a |
| Semantic search | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useSemanticSearch.ts:1-140@5bb883a |
| SearchBar primitive | @spacedrive/primitives@0.2.3:src/SearchBar.tsx:16-84 |

### Wire ops

| Op | Wire string | Input | Reads | Call site |
|---|---|---|---|---|
| File search | query:search.files | FileSearchInput {query, scope, filters, mode, sort, pagination} | files, total found, facets.kinds | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:56-111, 210-233, 470@5bb883a |
| Source of path | query:paths.context | `{path}` | source{name, root} | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/SearchToolbar.tsx:71-77@5bb883a, spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerFiles.ts:63-69@5bb883a |
| Tags for pill | query:tags.search | `{query: "", limit: null}` | tags[].id, name, path, color | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/SearchToolbar.tsx:249-252@5bb883a (only while open or a tag is selected) |
| Sources for scopes | query:sources.list | `{data_type: null}` | data_type, device_id, attached, root, settings.identify_content | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useContentSearch.ts:64-67@5bb883a |
| Content search | query:search.content | `{scope, query, kinds: ["transcript","scene","caption"], max_results: 50, cursor: null}` | hits[].path, kind, snippet, time; pending_files | client.execute, spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useContentSearch.ts:110-129@5bb883a |
| Semantic status | query:search.semantic.status | `{scope}` | available, reason, pending_documents | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useSemanticSearch.ts:33-47@5bb883a |
| Semantic search | query:search.semantic | `{scope, query, kinds: [], max_results: 30, cursor: null}` | hits, pending_documents | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useSemanticSearch.ts:88-107@5bb883a |

### Replicate

- **R-SRCH-1** [11] Search button expands to a 256px field over 0.2s and focuses; Cmd/Ctrl+F does the same from anywhere on an explorer route.
- **R-SRCH-2** [11] Minimum query length 2; 300ms debounce; under 2 characters clears immediately.
- **R-SRCH-3** [11] Filters alone (not hidden) start a search; the filter bar shows from the moment search opens.
- **R-SRCH-4** [11] Open vs pinned bar: first outside click closes an empty search; any interaction with the bar pins it.
- **R-SRCH-5** [11] Escape and Close reset scope, filters and text; navigation closes search.
- **R-SRCH-6** [11] Filter bar contents, order, labels, presets and count text exactly as listed.
- **R-SRCH-7** [11] Source scope appears only when the folder is inside a source, labeled with the source name.

### Known gaps

- **G-SRCH-1** Date preset detection rounds elapsed days, so "Today" becomes "Custom" after the date rolls (spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/SearchToolbar.tsx:360-366@5bb883a). Minor; replicate.
- **G-SRCH-2** Size presets use decimal MB while the rest of the app formats bytes in binary units (FileCopyRenderer formatBytes uses 1024). Gap, list only.
- **G-SRCH-3** Archived and volume filters exist in the wire type but have no UI (spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/context.tsx:63-76@5bb883a).

### States to compare in the React app

- Search closed (magnifier button) and open with empty bar: click the magnifier on Demo Home > Code/sqlite/test.
- Query "sqlite" typed with results and the count.
- Kind pill popover open; Size pill active (accent label).
- Scope toggle with a source option visible (inside Demo Home).
- Pinned bar after clicking a pill, then clicking the file grid (bar stays).

## 15. Search view body and Recents

### Looks

Search view (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/SearchView/SearchView.tsx:35-111@5bb883a`):
- A bar `border-app-line flex shrink-0 items-center gap-2 border-b px-4 py-1.5` with the "Meaning" toggle: `flex items-center gap-1 rounded-md border px-2 py-0.5 text-xs font-medium`, a 12px Sparkle (filled when on). On: `border-accent bg-accent/15 text-accent`. Off: `border-app-line text-ink-dull hover:text-ink`. Unavailable: disabled, 50% opacity, with the reason in `text-ink-faint truncate text-xs` next to it.
- Then the hits section: `SemanticHits` when Meaning is on and available, else `ContentHits`.
- Then the file results in the current view mode (`relative min-h-0 flex-1`).

Content hits (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/SearchView/ContentHits.tsx:46-181@5bb883a`): section `max-h-[45%] overflow-y-auto border-b px-4 py-3`; a collapse button with a 12px caret, "In transcripts and descriptions", count (with "…" while loading), and ", {n} not indexed yet". Each file row `hover:bg-app-hover/50 rounded-md px-2 py-1.5`: a 16px icon (Image for captions, FilmStrip for transcript or scene, else FileText), name link `text-sm font-medium hover:underline`, folder in `text-ink-faint text-xs`, kind chips at right (`bg-app-box border-app-line text-ink-dull rounded border px-1.5 py-px text-[10px]`: "Transcript", "Scene", "Caption"). Under it up to 3 moments, each with an optional timestamp chip (`bg-accent/15 text-accent font-mono text-[11px]`, `m:ss` or `h:mm:ss`) and a 2-line snippet with matched fragments in `text-ink font-semibold`; "{n} more" link expands.

Semantic hits (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/SearchView/SemanticHits.tsx:9-45@5bb883a`): section `max-h-[60%]`; header "By meaning" with count, ", {n} documents not embedded yet match by words only"; error text in `text-status-error`; "Nothing found by meaning." when empty.

Recents (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/RecentsView/RecentsView.tsx:17-54@5bb883a`): route `/recents` renders the current view mode directly, without ExplorerView, so it has no explorer top bar items, no 80% app background frame, and no banners.

### Behavior

- Meaning toggle persists in localStorage (section 2).
- Clicking a hit name opens Quick Preview on that file; clicking a timestamp opens it at that time. Selection is cleared first. A failure toasts "Could not open {name}: {error}" (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/SearchView/ContentHits.tsx:188-207@5bb883a`).
- Recents enters recents mode on mount and exits on unmount; it loads the `recents` view preferences (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/RecentsView/RecentsView.tsx:26-34@5bb883a`).
- In search, every view reads search results (grid, list, media filtered to media extensions, column as one column, size). An unknown view shows "Search in {view} view coming soon" (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/SearchView/SearchView.tsx:87-111@5bb883a`).

### Source

| Part | Citation |
|---|---|
| Search view | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/SearchView/SearchView.tsx:35-111@5bb883a` |
| Content hits | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/SearchView/ContentHits.tsx:46-208@5bb883a` |
| Semantic hits | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/SearchView/SemanticHits.tsx:9-45@5bb883a` |
| Scope resolution | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useContentSearch.ts:55-92@5bb883a` |
| Recents | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/RecentsView/RecentsView.tsx:17-54@5bb883a`; `spacedriveapp/spacedrive-interface:packages/interface/src/router.tsx:46-49@5bb883a` |

### Wire ops

| Wire string | Input | Output fields read | Call site |
|---|---|---|---|
| `query:search.content` (one per scope) | `{scope: SdPath, query, kinds:["transcript","scene","caption"], max_results:50, cursor:null}` | `hits[].{path, kind, snippet, time}`, `pending_files` | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useContentSearch.ts:105-168@5bb883a` |
| `query:search.semantic.status` | `{scope}`, staleTime 30s | `available, reason, pending_documents` | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useSemanticSearch.ts:29-63@5bb883a` |
| `query:search.semantic` | `{scope, query, kinds:[], max_results:30, cursor:null}` | `hits[]`, `pending_documents` | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useSemanticSearch.ts:84-139@5bb883a` |
| `query:sources.list` | `{data_type:null}` for library scope | filesystem sources with `device_id null`, `attached`, `root`, `identify_content !== false` | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useContentSearch.ts:64-91@5bb883a` |
| `query:files.by_path` | `{path}` | `File.id` | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/SearchView/ContentHits.tsx:195-198@5bb883a` |

### Replicate

- [ ] **R-SRCH-8** Meaning toggle bar, content hits section above results, collapse and expand. (15)
- [ ] **R-SRCH-9** Timestamp chips open Quick Preview at that time. (15)
- [ ] **R-SRCH-10** Recents route renders the view without explorer chrome (or flag, see gaps). (15)

### Known gaps

- **G-SRCH-4** Recents lacks the top bar items (no view switcher, no sort), so the user cannot change its view from the Recents page. Likely unintended; list it.
- **G-SRCH-5** `/search` and `/favorites` are "coming soon" placeholders (`spacedriveapp/spacedrive-interface:packages/interface/src/router.tsx:38-45@5bb883a`, `:107-114`; the panel and route pages ([inspector.md](inspector.md), [quick-preview.md](quick-preview.md), [dialogs.md](dialogs.md), [routes.md](routes.md)).

### States to compare in the React app

- Search "sqlite" in Code with results in grid: focus search (Cmd/Ctrl+F), type "sqlite".
- Search with content hits (needs transcripts; skip if none in the demo).
- Recents page: sidebar "Recents".
