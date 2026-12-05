# File Kinds

Part of the [React UI reference](README.md). The File Kinds page.

Replicate items are numbered `R-KINDS-n` and known gaps `G-KINDS-n`. Cite them in GPUI pull requests and tick the page in [PARITY.md](PARITY.md).

## Screenshots

Captured from the React web build against the demo library at 1280 by 800, 1x. See [README.md](README.md#screenshots) for how they were made.

| State | Dark | Light |
|---|---|---|
| File Kinds (`/file-kinds`) | ![file-kinds, dark](shots/file-kinds--dark.webp) | ![file-kinds, light](shots/file-kinds--light.webp) |

## 6. File Kinds (`/file-kinds`)

### Looks

- No top bar items. A header `px-6 py-4 border-b border-app-line` has "File Kinds" in `text-2xl font-bold text-ink` and "Browse your files by content type" in `text-sm text-ink-dull mt-1`. On the right are the total in `text-2xl font-bold` and "Total Files" in `text-xs text-ink-dull` (packages/interface/src/routes/file-kinds/index.tsx:103-120@723724b).
- Grid `p-3` with `grid-template-columns: repeat(auto-fill, minmax(140px, 1fr))` and an 8 px gap (lines 123-131).
- Each tile is a square button `flex flex-col items-center justify-center p-4 rounded-lg hover:bg-app-box/50 aspect-square`, with title `stat.name` (lines 150-176). It holds a 64 px kind icon (`mb-3`), the label in `text-sm font-medium text-ink mb-1` (capitalized unless it is an extension kind), and "{count} file(s)" in `text-xs text-ink-dull`.
- Loading: "Loading file kinds..." centered in `text-ink-dull` (lines 86-92).

### Behavior

- Stats are sorted by `file_count` descending (lines 81-83).
- Counts are formatted with `formatFileCount`: "1.2M" at a million or more, "1.2K" at a thousand or more, else the plain number (lines 53-61). The same applies to the total.
- Icons: the kind maps to an icon name through `CONTENT_KIND_CONFIG` (lines 22-51), and the image comes from `getIcon(name, true, null, false)` (lines 142-147), which is the dark-theme variant always. [icons.md](icons.md) has the mapping. Notable choices are code to Text, font to Text, binary to Executable, and config, spreadsheet, presentation, email, calendar and contact to Document. Unknown kinds fall back to Document.
- The label is the loaded extension kind's `display_name`. Otherwise, for names with a ":", it is the part after the last ":". Otherwise it is the name (lines 136-141). Extension kinds come from `useExtensionKinds()` (core `extensions.list`, packages/interface/src/hooks/useExtensionKinds.ts@723724b).
- Clicking a tile only runs `console.log("Content kind clicked:", kind)` (lines 94-98).

### Source

| What | File:line |
|---|---|
| Route | packages/interface/src/router.tsx:50-53@723724b |
| Page | packages/interface/src/routes/file-kinds/index.tsx:69-183@723724b |
| Kind to icon and color table | packages/interface/src/routes/file-kinds/index.tsx:22-51@723724b |
| Count formatter | packages/interface/src/routes/file-kinds/index.tsx:53-61@723724b |
| Extension kinds | packages/interface/src/hooks/useExtensionKinds.ts@723724b |

### Wire ops

| Wire string | Input | Output fields used | Call site |
|---|---|---|---|
| `query:files.content_kind_stats` (library) | `{}`, normalized on `content_kind` | `stats[].{kind, name, file_count}`, `total_files` | packages/interface/src/routes/file-kinds/index.tsx:72-79@723724b |
| `query:extensions.list` (core) | `{}` | extension kinds by id | packages/interface/src/hooks/useExtensionKinds.ts@723724b |

### Replicate

- [ ] **R-KINDS-1** Header with the title, subtitle and K/M total.
- [ ] **R-KINDS-2** 140 px auto-fill square tiles sorted by count, with dark icons, capitalized labels and K/M counts.
- [ ] **R-KINDS-3** Clicking does nothing visible.

### Known gaps

| Gap | Source | Call |
|---|---|---|
| **G-KINDS-1** Tile click is a `console.log` (code TODO). | packages/interface/src/routes/file-kinds/index.tsx:94-98@723724b | replicate-as-is (no action) |
| **G-KINDS-2** The page redefines `ContentKindStatsOutput` locally instead of importing the generated type. | packages/interface/src/routes/file-kinds/index.tsx:6-17@723724b | Use the generated type in GPUI. |
| **G-KINDS-3** The `color` per kind is defined but never used. | packages/interface/src/routes/file-kinds/index.tsx:22-51@723724b | do not port |
| **G-KINDS-4** Icons always use the dark variant, even in light themes. | packages/interface/src/routes/file-kinds/index.tsx:142-147@723724b | replicate-as-is |
| **G-KINDS-5** There is no sidebar entry by default. It is reachable only as a configurable sidebar item or by URL. | packages/interface/src/components/Sidebar/hooks/layoutItemUtils.ts:148@723724b | replicate-as-is |
| **G-KINDS-6** No error state. | packages/interface/src/routes/file-kinds/index.tsx:86-92@723724b | known gap |

### States to compare in the React app

- `/file-kinds` on the Demo library (enter the URL directly in the web build).
- Hover on one tile.
