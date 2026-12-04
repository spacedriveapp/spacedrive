# Knowledge view (development only)

Part of the [React UI reference](README.md). A development-only prototype view. Not a product surface.

Replicate items are numbered `R-KNOW-n` and known gaps `G-KNOW-n`. Cite them in GPUI pull requests and tick the page in [PARITY.md](PARITY.md).

## 11. Knowledge view (development only)

### Looks

- Only offered in development builds (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/ViewModeMenu.tsx:90-92@5bb883a`).
- Two-pane layout: content `flex-1 overflow-y-auto no-scrollbar px-6 py-4`, `max-w-5xl space-y-6`, and a 384px (`w-96`) Knowledge Inspector on the right when the inspector is visible (inset layout: `inspector-content-plane border-l border-app-line bg-app`; floating: `rounded-lg bg-sidebar/65` with right and bottom 8px padding) (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/KnowledgeView.tsx:150-297@5bb883a`).
- Header: 32px filled accent Sparkle, title "Knowledge View" (`text-2xl font-semibold text-ink`), subtitle "AI-powered insights for N items" (`text-sm text-ink-dull`).
- Content: top 6 content kinds by count as piles of up to 3 rotated thumbnails (rotation `(i - 1) * 3` degrees, `translateY(i * 2px)`), with the label from a fixed table and "N items" (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/KnowledgeView.tsx:25-83@5bb883a`, `:320-373`).
- Tags: chips with color dot, name, and count.
- Summary: computed counts.
- Conversations and Intelligence: hard-coded sample cards ("Organize photos", "OCR Text ... 2.4 MB", and so on) (`spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/KnowledgeView.tsx:237-282@5bb883a`).

### Behavior

- No interaction; buttons have no handlers.

### Source

| Part | Citation |
|---|---|
| View | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/KnowledgeView.tsx:85-298@5bb883a` |

### Wire ops

| Wire string | Input | Output | Call site |
|---|---|---|---|
| `query:files.directory_listing` | `{path, limit:null, include_hidden:false, sort_by, folders_first}`, no `pathScope`, so no live updates | `files[].{tags, content_identity, content_kind}` | `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/KnowledgeView.tsx:90-103@5bb883a` |

### Replicate

- [ ] **R-KNOW-1** Do not ship by default. If replicated, only in development builds. (11)

### Known gaps

- **G-KNOW-1** Prototype with fake data (Conversations, Intelligence). Not a product surface. Do not replicate unless a maintainer asks.

### States to compare in the React app

- Only in a dev build: Views, Knowledge at "Documents".
