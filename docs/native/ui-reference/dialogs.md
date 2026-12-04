# Dialogs

Part of the [React UI reference](README.md). Every modal dialog: title, fields, buttons, validation, and the ops it calls.

Replicate items are numbered `R-DLG-n` and known gaps `G-DLG-n`. Cite them in GPUI pull requests and tick the page in [PARITY.md](PARITY.md).

## Screenshots

Captured from the React web build against the demo library at 1280 by 800, 1x. See [README.md](README.md#screenshots) for how they were made.

| State | Dark | Light |
|---|---|---|
| Delete key on one file | ![delete-dialog, dark](shots/delete-dialog--dark.webp) | ![delete-dialog, light](shots/delete-dialog--light.webp) |
| Ctrl+C on a file, Ctrl+V in another folder | ![copy-paste-dialog, dark](shots/copy-paste-dialog--dark.webp) | ![copy-paste-dialog, light](shots/copy-paste-dialog--light.webp) |
| Enter with three files selected | ![rename-batch, dark](shots/rename-batch--dark.webp) | ![rename-batch, light](shots/rename-batch--light.webp) |
| Add Storage dialog from Home | ![add-storage-dialog, dark](shots/add-storage-dialog--dark.webp) | ![add-storage-dialog, light](shots/add-storage-dialog--light.webp) |
| New workspace dialog (Spaces +) | ![new-space-dialog, dark](shots/new-space-dialog--dark.webp) | ![new-space-dialog, light](shots/new-space-dialog--light.webp) |

## 4. Dialogs (components/modals)

### 4.0 Shared dialog frame

All dialogs except Pairing use `Dialog` and `dialogManager` from @spacedrive/primitives 0.2.3. Its source ships in @spacedrive/primitives@0.2.3:dist/index.js.map (sourcesContent `../src/Dialog.tsx`); line numbers below are within that source file.

Looks

- Overlay: fixed full window, `bg-app/50` (app color at 50%), `rounded-xl m-px`, z 102. Content layer z 103, centered grid (@spacedrive/primitives@0.2.3:src/Dialog.tsx:324-337).
- Panel (the form): `my-8 min-w-[300px] max-w-[400px] rounded-xl border border-app-line bg-app-box text-ink shadow-app-shade` (@spacedrive/primitives@0.2.3:src/Dialog.tsx:346-350). Most dialogs override the width with `formClassName` to a fixed 480, 520 or 600 px (see each dialog).
- Header (unless hidden): `flex items-center gap-2.5 border-b border-app-line bg-app-input/60 p-3 font-bold`, optional 20 px icon then the title (@spacedrive/primitives@0.2.3:src/Dialog.tsx:352-357).
- Body: `flex-1 overflow-auto p-5` (20 px). Optional description `mb-2 text-sm text-ink-dull` (@spacedrive/primitives@0.2.3:src/Dialog.tsx:358-366).
- Footer: `flex items-center justify-end space-x-2 border-t border-app-line bg-app-input/60 p-3`. A spinner shows while submitting; then optional side content; then buttons in this order: Close (gray sm, label `closeLabel` or "Close"), optional Cancel, then the CTA (accent sm; `ctaDanger` uses variant `colored`) (@spacedrive/primitives@0.2.3:src/Dialog.tsx:367-402). Buttons are `size="sm"`: `px-2 py-0.5 text-sm font-medium`, default rounding `rounded-xl` (12 px) (spacedriveapp/spacedrive-interface:apps/mobile/src/components/primitive/Button.tsx:31-86@5bb883a in the same map).
- Open and close animation: react-spring, opacity 0 to 1 and translateY 20 px to 0, config mass 0.4, tension 200, friction 10; exit reverses (@spacedrive/primitives@0.2.3:src/Dialog.tsx:216-225).

Behavior

- Opening a dialog registers it with `dialogManager`; any number can stack (@spacedrive/primitives@0.2.3:src/Dialog.tsx:26-124).
- Escape and clicking outside close it (Radix default) unless `ignoreClickOutside` (@spacedrive/primitives@0.2.3:src/Dialog.tsx:334-336). Close and Cancel buttons close it.
- The CTA is disabled while submitting, when `submitDisabled`, or when the react-hook-form state is invalid (@spacedrive/primitives@0.2.3:src/Dialog.tsx:255-270).

Shared preflight pattern (spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/FileOperationModal.README.md:1-19, 165-176@5bb883a). Every file-operation dialog does the same thing:

1. Build the exact action input from its controls.
2. Run `validate:<op>` and `preview:<op>` on every change (react-query keyed by input).
3. Render `PreflightPanel`.
4. Disable the CTA when validation has an error finding, while validation loads, while dispatching, and (for some) when the plan changes nothing.
5. On confirm, dispatch `action:<op>.input` with the same input; on success toast and close; on `RefusedError` show the findings joined with "; " in a red box.
6. Enter submits when allowed and focus is not in an input (window keydown).
7. "Browse the result" (outline sm button, Phosphor Eye 16 px) closes the dialog and enters the explorer's plan preview mode with the plan; [file-operations.md](file-operations.md) and [file-items.md](file-items.md) cover that mode (spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/usePlanPreview.ts@5bb883a).

PreflightPanel (spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/PreflightPanel.tsx@5bb883a)

- Findings (lines 61-116): each finding is a row `rounded-md border px-2.5 py-2 gap-2` with a 16 px filled icon. Error: XCircle, `bg-red-500/10 border-red-500/20 text-red-500`. Warning: Warning, amber-500 equivalents. Info: Info, `bg-app-box border-app-line text-ink-dull`. Message `text-xs text-ink`, below it `code · file name` `text-[10px] text-ink-faint`.
- Facts line `text-xs text-ink-faint` (dimmed to 60% while revalidating): "runs on X · via Y · N files, S estimated · S free after" or "S short on the destination" (lines 71-92).
- While validating with no answer: spinner (CircleNotch 14 px spinning) "Checking…" (lines 52-70).
- Plan: while loading "Reading the plan from the index…"; error "No plan: {message}" (lines 35-43).
- Plan header `text-xs font-medium text-ink-dull`: "Plan, from the index of N store(s)" or "from the job's journal" or "from the archive's directory of N entries", plus " (first 5000 changes listed)" when truncated (lines 121-139).
- Count grid, 3 columns (`auto 1fr auto`), `text-xs`: label, count (ink, or ink-faint when 0), bytes (ink-faint, blank when 0). Rows in order: Create, New folders, Replace (amber when > 0), Merge into, Move, Delete (red when > 0), Skip same bytes, Skip by policy, Skip junk, Conflicts (red), Attributes (lines 140-144, 172-222).
- Attention list (max 160 px, scroll, `bg-app-box p-2 rounded-md`): conflicts first, then last-copy deletes, then replaces, then other deletes; up to 50 rows then "and N more". Each row a badge (`rounded px-1 py-px font-medium text-[11px]`, red for conflict and last copy, amber otherwise) and the file name with full path tooltip (lines 129-157, 159-170, 224-243).
- Badge words (lines 246-285): create "new", create_directory "new folder", replace "replace" or "replace, newer", merge_into "merge into", skip "same bytes" / "same bytes, unverified" / "junk" / "kept", move "move", delete "delete" or "delete, last copy", conflict "file vs folder" / "link vs file" / "two sources" / "conflict", set_attributes "attributes".

### 4.1 File Operation (copy and move)

Opened by drag and drop, paste, and context menus (spacedriveapp/spacedrive-interface:packages/interface/src/components/DndProvider.tsx:60@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:47@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:90@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useEmptySpaceContextMenu.ts:14@5bb883a). Source: spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/FileOperationModal.tsx@5bb883a.

- Title "File Operation", icon Phosphor Files 20 px bold, width 480 px (lines 217-227).
- Source and destination row (lines 231-293): left a source thumb (80 px; a FileStack for 2 or 3 sources, fetched with `files.by_path`) with "Source" and the name or "N items"; a 24 px accent ArrowRight; right the destination thumb or a filled accent FolderOpen 80 px with "To" and the folder name.
- "Operation:" label, then a row of buttons `flex-1 px-3 py-2 rounded-md text-sm font-medium`, active `bg-accent text-white`, else `bg-app-box text-ink hover:bg-app-hover`, each with an icon and a `⌘N` hint at 60% opacity: Copy (⌘1), Move (⌘2), and Merge (⌘3) only when validation reports `copy.folder_collision` for a single source. Merge hint text: "A folder named X is already there. Merge combines this one with it, file by file, after showing the plan." (lines 296-329, 396-422).
- "If files already exist:" radio list, rows `px-2 py-2 rounded-md hover:bg-app-hover` with a 16 px accent radio, label and a key letter on the right: "Skip existing files" (S), "Keep both (rename new files)" (K), "Overwrite existing files" (O). Default Skip (lines 67-68, 332-363).
- PreflightPanel, failure box, "Browse the result" (lines 365-390). Browse also toasts "Browsing the result; exit the preview from the bar above the files" (line 159).
- CTA: "Copy" or "Move" until the plan arrives, then "Copy N files" where N = creates + replaces + moves (lines 208-214). No success toast.
- Keys (lines 164-206): Enter submits (even from an input) unless refused or pending; Cmd or Ctrl+1 copy, +2 move, +3 merge; plain S, K, O pick the conflict policy (ignored while typing in an input).
- Input sent: `{sources: {paths}, destination, overwrite: policy === Overwrite, verify_checksum: false, preserve_timestamps: true, move_files, copy_method: 'Auto', on_conflict: policy}` (lines 71-83).
- Merge button closes this dialog and opens Merge folders with `consume = (operation === 'move')` (lines 139-148).

### 4.2 Merge folders

Opened from the File Operation merge button, drag and drop, and the context menu (spacedriveapp/spacedrive-interface:packages/interface/src/components/DndProvider.tsx:61@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:91@5bb883a). Source: spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/MergeFoldersModal.tsx@5bb883a.

- Title "Merge folders", icon FolderSimplePlus, width 520 (lines 128-139).
- Header row: "Merge" over the source names, an accent ArrowRight 20 px, "Into" with a filled FolderOpen 16 px and the destination name (lines 141-158).
- "When a file differs at the same path": 2-column grid of choice tiles (`rounded-md px-2.5 py-1.5 text-left`; selected `bg-accent text-white`, others `bg-app-box text-ink hover:bg-app-hover`; label `text-sm font-medium`, hint `text-[11px] opacity-70`): Keep existing (skip, default), Overwrite, Keep both, Keep newer (lines 36-41, 160-179).
- Switch rows (`rounded-md bg-app-box px-3 py-2`, title `text-sm`, hint `text-[11px] text-ink-dull`, small Switch): "Consume the sources" and "Remove what the sources lack" (lines 181-201).
- CTA "Merge N files" (+ ", remove M" when mirroring removes files) (lines 120-125). Success toast "Merging into {name}" (line 86).

### 4.3 Delete / Trash

Opened by `explorer.delete` (macOS Cmd+Backspace, others Delete; opens set to Trash) and `explorer.permanentDelete` (macOS Cmd+Alt+Backspace, others Shift+Delete; opens with the permanent switch on) (spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/registry.ts:73-91@5bb883a), and the context menu (spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:48, 191-211@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:92@5bb883a), and by Redundancy > Duplicates (spacedriveapp/spacedrive-interface:packages/interface/src/routes/redundancy/duplicates.tsx:31@5bb883a). Source: spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/DeleteModal.tsx@5bb883a.

- Title given by the caller, for example "Trash 'name'", "Delete 'name'", "Trash N items" (spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:194-198@5bb883a). Icon Trash, or Stack for duplicate and comparison targets. Width 520 (lines 147-160).
- Description by target (lines 48-70): paths "Removes {name}." or "Removes N items."; duplicates "Of each content held more than once under {scope or 'the library'}, the first copy stays and the others go." or "The chosen copy stays; every other copy of its content under X goes."; comparison "Removes from A the files whose bytes B already holds, wherever they sit in it."
- Switch row "Delete permanently" with hint "Off, the items go to the trash." ("copies" for duplicates). Default off unless opened with `permanent` (lines 75, 164-172).
- CTA (danger): "Trash N items (S)" or "Delete N items (S)" ("copy/copies" for duplicates), or "Trash"/"Delete" before the plan (lines 138-145). Disabled when nothing would go; then "Nothing to remove." or "Nothing to remove: no surplus copies." (lines 90, 182-186).
- Success toast is the title (line 98). Input `{targets, permanent, recursive: true}` (line 79).

### 4.4 Batch rename

Opened by Enter or the context menu with several files selected (spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:49@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:93@5bb883a). Source: spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/RenameModal.tsx@5bb883a.

- Title "Rename N items", icon TextAa, width 600 (lines 162-174).
- Rule list: each row `rounded-md bg-app-box px-2 py-1.5 gap-2` with the rule name (80 px, `text-xs font-medium`), its fields, and three 14 px icon buttons: ArrowUp "Apply earlier" (disabled first), ArrowDown "Apply later" (disabled last), X "Remove the rule" (hover red) (lines 271-324).
- Rule kinds and defaults (lines 35-58, 326-427):

| Kind (label) | Fields | Default |
|---|---|---|
| replace (Replace text) | find (128 px), with (128 px), checkboxes "regex", "whole name" | empty, both off |
| case (Change case) | select lowercase / UPPERCASE / Title Case / keep the stem; checkbox "lowercase extension" | lower, lower |
| affix (Add text) | before, after | empty |
| sequence (Number) | pattern (160 px), "from", "step" number inputs (64 px) | `{name} {n}`, 1, 1 |
| template (Format) | pattern (256 px) | `{name}{ext}` |

- Add a rule: a select whose items are the five kinds with a Plus icon; picking one appends it. Beside it `text-[10px] text-ink-faint` "Tokens: {name} {ext} {n} {n:04} {parent} {date:%Y-%m-%d} {captured:%Y-%m-%d}" (lines 43, 189-206).
- Preview list (max 192 px, `bg-app-box p-2 rounded-md text-[11px]`): "old → new" per move, red "two files want X" for conflicts, up to 200 then "and N more" (lines 151-160, 209-234).
- Starts with one empty Replace rule (line 76). CTA "Rename N files"; empty result "No name changes with these rules." Success toast "Renaming N items" (lines 111, 168, 244-246).

### 4.5 Organize and Flatten

Opened from a folder's context menu (spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:94-95@5bb883a). Source: spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/RearrangeModal.tsx@5bb883a.

Organize (lines 53-178): title "Organize {folder}", icon TreeStructure, width 520. "Subfolders named by" with selects: Date / Kind / Extension (default Date); for Date also a field select modified / created / captured (default modified) and a granularity select whose options read "2024", "2024-05", "2024-05-06" (default 2024-05). Captured adds the note "The capture time from photos and videos, or the modification time where none is known." Switch "Include files in subfolders" (default off). CTA "Move N files"; empty "Nothing moves with this rule."; toast "Organizing {folder}".

Flatten (lines 198-302): title "Flatten {folder}", icon FolderSimple, width 520. Text "Every file beneath the folder moves up to it, and the folders left empty are removed." "When a name is already taken" tiles: Keep both ("the deeper file is numbered", default), Leave it ("the deeper file stays where it is"). CTA "Move N files up"; empty "Nothing beneath the folder to move up."; toast "Flattening {folder}".

Shared helpers: `useSubmitOnEnter` ignores Enter in INPUT, SELECT and TEXTAREA (lines 311-325); `Failure` red box (lines 327-333); `BrowseButton` (lines 335-344).

### 4.6 Compress and Extract

Opened from the context menu (spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:96-97@5bb883a). Source: spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/ArchiveModal.tsx@5bb883a.

Compress (lines 53-158): title "Compress {name}" or "Compress N items", icon FileZip, width 520. Name input (placeholder "Archive name", default the single source's name without extension, or "Archive") and a format select ".zip" / ".tar.zst" (default zip). Note "Written in {folder} under a temporary name until complete." Switch "Move the originals to the trash" with hint "Once the archive is complete. Validation says which are the last copy of their content." CTA "Compress". Toast "Writing {archive name}".

Extract (lines 187-309): title "Extract {archive}", icon FileArchive, width 520. Text "Into {folder}, entry by entry, from the archive's own directory." "When a file is already there" tiles: Keep existing (default), Overwrite, Keep both, Keep newer, each with a hint. Number row "Drop leading folders" (0 or more) with hint "How many path components to strip from every entry." CTA "Extract N files" (creates + replaces). Toast "Extracting {archive}". Archive detection for the menu: names ending `.zip`, `.tar.zst`, `.tzst` (lines 311-315).

### 4.7 Attributes

Opened from the context menu (spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:98@5bb883a). Source: spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/AttributesModal.tsx@5bb883a.

- Title "Attributes of {name}" or "Attributes of N items", icon SlidersHorizontal, width 480 (lines 90-105).
- "Each field left empty stays as it is." Rows (`rounded-md bg-app-box px-3 py-2`): "Permission mode" with hint "Octal, such as 644 or 755." and an 80 px input (placeholder 644, accepts 3 or 4 octal digits); "Modified" with a `datetime-local` input 208 px wide; "Hidden" with a select "as it is" / "hidden" / "visible" (lines 107-140).
- Validation and preview run only when at least one field is set; CTA "Apply" disabled otherwise. Toast "Setting attributes on N items" (lines 51-87, 99-100, 142-150).

### 4.8 Undo

Opened from the job list Undo button, Cmd/Ctrl+Z in the explorer (most recent undoable job; "Nothing to undo" toast otherwise), the Activity feed, Space History, and the Trash view (spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/components/UndoButton.tsx:16@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:218-231@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/trash/index.tsx:19@5bb883a). Source: spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/UndoModal.tsx@5bb883a.

- Title "Undo {label}", icon ArrowCounterClockwise, width 520 (lines 118-130).
- Text "Reverses what the job did, newest effect first. A file that changed since is left as it is." (lines 132-135).
- Steps list (max 192 px, `text-[11px]`): "X goes back to Y", "X goes to the trash", "X gets its previous bytes back", "X gets its attributes back", up to 200 then "and N more" (lines 101-115, 137-146).
- CTA "Reverse N effect(s)" or "Undo". Toast "Undoing {label}" (lines 67, 124). Optional `effects` restricts to chosen journal sequences (trash restores one item this way) (lines 28-29, 50-53).

### 4.9 Give to an agent

Opened from a folder's context menu, the Spaces sidebar section, and space dialogs (spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:99@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpacesSection.tsx:22@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpaceDialogs.tsx:161@5bb883a). Source: spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/GiveToAgentModal.tsx@5bb883a.

- Title "Give {name} to an agent", icon Robot, width 600 (lines 124-136).
- Before minting (lines 146-203): two access tiles in a 2-column grid (`rounded-md border px-3 py-2`, selected `border-accent bg-accent/10`): "Read only" ("List, read, grep and search.") and "Read and write" ("Also write, move and delete. Every change can be undone." plus the protected-paths sentence from `grants.setup`, for example "Cannot touch .git, .env files, or patterns set on a space that holds this folder."). Default read and write. Then an input "Agent name (optional)" (max 255) and a lifetime select: 5 minutes, 15 minutes, 30 minutes, 1 hour, 2 hours (default), 4 hours, 8 hours, 12 hours (lines 34-57, 85-87). Note "The agent can reach {path} and nothing outside it. Access ends on its own after the lifetime, or when you revoke it."
- CTA "Create access"; after minting it reads "Done" and closes (lines 107-122, 130).
- After minting (SetupPanel, lines 220-331): warning strip "Read and write access until {time}. Copy the setup now: the token is shown once." Then underline tabs (`border-b-2`, active `border-accent text-ink`): Claude Code, Codex, .mcp.json, stdio, Mount, and Skill (when provided). Default tab Claude Code. Each shows a hint, a code block (`bg-app-darkBox` (dead class, see top), `max-h-56`, mono 11 px, copy button with Check feedback for 1.5 s), optional shell line with its hint, and a warning. Snippet texts are built in spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/agentSetup.ts:52-165@5bb883a (token env `SPACEDRIVE_GRANT_TOKEN`, mount token file `~/.sd-token`).
- Endpoint off strip: "The agent endpoint is off, so an agent cannot connect yet. It listens on this computer only." with an accent "Turn on" button that calls `config.app.update {agent_mcp_enabled: true}`; then "The agent endpoint starts the next time Spacedrive starts. It listens on this computer only." (lines 361-393).
- Active access list (lines 410-514): heading "ACTIVE ACCESS" `text-[11px] uppercase tracking-wide text-ink-faint`; bordered rows with label (or "Unnamed agent") plus "read and write"/"read only", then "This folder" or the subtree, "ends {time}", "last used {time}" or "not used yet". Buttons "+1 h", "+4 h" (disabled when 12 h remain) and "Revoke". Toasts "Access extended", "Access revoked". This folder's grants sort first. Time format: time only today, else "Mon D, time" (lines 516-524).

### 4.10 Create library

Opened from the library switcher (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/LibrarySwitcher.tsx:126@5bb883a). Source: spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/CreateLibraryModal.tsx@5bb883a.

- Form step: title "Create New Library", icon Books (fill), description "A library is a container for your files, tags, and organization", fields "Library Name" (placeholder "My Library", autofocus, required: "Library name is required") and "Location (optional)" (placeholder "Default location", a gray folder button on desktop that opens "Choose library location"), hint "Leave empty to use the default location". CTA "Create Library", Close button (lines 296-358).
- Creating step: "Creating Library", 48 px spinning accent CircleNotch, "Creating your library..." and "This may take a moment"; no buttons (lines 207-232).
- Success step: "Library Created", 48 px green CheckCircle, "Library created successfully!" and "Initializing..." (lines 235-260).
- Error step: title "Error" with a red Warning, "Failed to create library" and the message in red-400, CTA "Try Again" returns to the form (lines 263-293).
- Flow: subscribe to events, call `libraries.create {name, path}`, invalidate `libraries.list` and `core.status`, switch to the new library (platform-wide on Tauri), then wait for the `LibraryCreated` event to close (lines 104-204).

### 4.11 Device pairing

A custom modal, not the shared Dialog. Opened from the library switcher "Pair device" (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:382, 672-675@5bb883a). Source: spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/PairingModal.tsx@5bb883a.

- Backdrop `bg-black/50 backdrop-blur-sm`, panel `max-w-xl` (576 px) `bg-app-box border-app-line rounded-xl shadow-2xl`, scale 0.95 to 1 over 0.2 s (lines 99-118).
- Header `px-6 py-4 border-b`: DeviceMobile 24 px accent, "Device Pairing" `text-lg font-semibold`, "Connect another device to share files" `text-xs text-ink-dull`, close X (lines 120-134).
- Tabs "Generate Code" and "Join with Code", full-width halves, active `text-accent border-b-2 border-accent` (lines 137-160).
- Generate (lines 208-416): an explainer card "How it works" then a full-width accent "Generate Pairing Code" ("Generating..." with a spinning ArrowsClockwise). After: "Scan with mobile device" and a 192 px QR on white `p-4 rounded-lg`, "OR TYPE MANUALLY:" mono code box with copy, optional "FOR CROSS-NETWORK PAIRING:" node id box with copy and "Share this Node ID if devices are on different networks", a status strip with a pulsing accent dot ("Waiting for device to connect...", "Authenticating device...", "Exchanging encryption keys...", "Ready to pair"), an "Advanced" disclosure (Session ID and QR JSON with copy buttons, "Expires at {time}"), and a Cancel button. Error "Failed to generate code".
- Join (lines 418-548): explainer "Enter pairing code" ("Enter the 12-word code from the other device to establish a secure connection."), a 3-row textarea "PAIRING CODE" (placeholder of 12 hyphenated words) with hint "Paste the full code or type the 12 words separated by hyphens", an optional "NODE ID" mono input "Required if devices are on different networks", a status strip ("Finding device...", "Authenticating...", "Exchanging keys...", "Establishing secure session...", "Processing..."), buttons Clear and Join ("Joining..."). Error "Failed to join".
- Success (both): accent strip "Pairing successful!" with "Connected to {device}" or "Device paired", the pairing sound, auto close after 2 s (lines 84-95, 185-200).
- Polls `network.pair.status` every 1 s while open (lines 33-47). Closing cancels the active session.

### 4.12 Client consent

Opened automatically by `ClientConsentWatcher` (mounted in the Shell, spacedriveapp/spacedrive-interface:packages/interface/src/Shell.tsx:129, 171@5bb883a) when a `ClientConsentRequested` event arrives for the current library, at most once per prompt (spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/ClientConsentModal.tsx:39-64@5bb883a).

- Title "{client} wants access", icon ShieldCheck, width 520, close label "Decide later", no CTA (lines 104-113).
- Text "The registered client **{name}** asked to use these folders. Approve or deny each one. You will be asked again for anything not approved here." (lines 115-122).
- Bordered list of roots: mono path, `text-tiny` (0.7 rem) line "Read and write"/"Read only" · "Cloud backup requested"/"No Cloud backup", verdict text when decided, accent "Approve" and gray "Deny" per row (lines 123-169).
- Closes itself when the prompt is no longer pending (lines 83-90).

### 4.13 Unused dialogs

- SyncSetupModal ("Setup Library Sync", uses `core.status`, `network.devices.list`, `network.sync_setup.discover`, `network.sync_setup`) has no caller (spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/SyncSetupModal.tsx:45-79, 210@5bb883a). Do not port.

### Wire ops (dialogs)

| Dialog | Wire strings | Input fields | Output read |
|---|---|---|---|
| File Operation | `validate:files.copy`, `preview:files.copy`, `action:files.copy.input`; `query:files.by_path` for thumbs | `FileCopyInput {sources:{paths}, destination, overwrite, verify_checksum, preserve_timestamps, move_files, copy_method, on_conflict}`; `{path}` | `Validation.findings[], facts`; `FsPlan.summary, changes, basis, truncated`; `JobReceipt {id, job_name}` |
| Merge | `validate:/preview:files.merge`, `action:files.merge.input` | `FileMergeInput {sources:{paths}, destination, on_conflict, consume_sources, remove_extras}` | same |
| Delete | `validate:/preview:files.delete`, `action:files.delete.input` | `FileDeleteInput {targets: paths|comparison|duplicates, permanent, recursive: true}` | same |
| Rename | `validate:/preview:files.rename_batch`, `action:files.rename_batch.input` | `{targets, rules[]}` | changes for the old to new list |
| Organize | `validate:/preview:files.organize`, `action:files.organize.input` | `{scope, rule: by_date{field, granularity}|by_kind|by_extension, recursive}` | |
| Flatten | `validate:/preview:files.flatten`, `action:files.flatten.input` | `{scope, on_conflict: keep_both|skip}` | |
| Compress | `validate:/preview:files.archive`, `action:files.archive.input` | `{sources, destination, format: zip|tar_zstd, remove_sources}` | |
| Extract | `validate:/preview:files.extract`, `action:files.extract.input` | `{archive, destination, on_conflict, strip_components}` | |
| Attributes | `validate:/preview:files.set_attributes`, `action:files.set_attributes.input` | `{paths, attributes:{mode, modified_ms, hidden}}` | |
| Undo | `validate:/preview:files.undo`, `action:files.undo.input` | `{job, effects}` | changes for the steps list |
| Give to agent | `query:grants.setup` (core), `query:grants.list`, `action:grants.create.input`, `action:grants.extend.input`, `action:grants.revoke.input`, `action:config.app.update.input` (core) | `{}`; `{include_inactive:false}`; `{path, caps, ttl_seconds, label}`; `{id, ttl_seconds}`; `{id}`; `{agent_mcp_enabled:true}` | setup `endpoint_enabled, mcp_url, mount_url, loopback_only, mount_writes, protected{names, patterns}, skill`; grants `id, label, caps, subtree, expires_at, last_used_at`; mint `grant, token` |
| Create library | `action:libraries.create.input` (core); event `LibraryCreated` via `client.subscribe` | `{name, path}` | `library_id` |
| Pairing | `action:network.pair.generate.input`, `action:network.pair.join.input`, `action:network.pair.cancel.input`, `query:network.pair.status` (all core) | `{}`; `{code, node_id}`; `{session_id}`; `null` | `code, session_id, expires_at, qr_json, node_id`; `device_name`; `sessions[0].state, id` |
| Client consent | `query:clients.prompts.get`, `action:clients.prompts.decide.input`; events `ClientRegistered`, `ClientConsentRequested`, `ClientRevoked` via `subscribeFiltered({event_types})` (spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useClientEvents.ts:6-10@5bb883a) | `{prompt_id}`; `{prompt_id, roots:[{path, verdict}]}` | `Prompt {client_name, roots[] {path, mode, cloud, verdict}, state}` |

Validation and preview strings come from `WIRE_METHODS` (spacedriveapp/spacedrive-interface:packages/ts-client/src/generated/types.ts:9804, 9807-9819@5bb883a) through `useLibraryValidate` and `useLibraryPreview` (spacedriveapp/spacedrive-interface:packages/ts-client/src/hooks/usePreflight.ts:41-66@5bb883a).

### Replicate (dialogs)

- [ ] **R-DLG-1** Shared frame: 50% app-color overlay, 12 px radius panel on app-box with app-line border, header and footer bands on app-input at 60%, 20 px body padding, Close then CTA order, spring slide-up 20 px.
- [ ] **R-DLG-2** Fixed widths: File Operation 480, Attributes 480, Rename 600, Give to agent 600, all others 520; Create library default (300 to 400).
- [ ] **R-DLG-3** Preflight on every option change with findings rows, facts line, plan counts grid, attention list, badge words.
- [ ] **R-DLG-4** CTA labels with live counts exactly as listed; danger CTA for delete.
- [ ] **R-DLG-5** Enter submits when allowed outside inputs; File Operation keys Cmd/Ctrl+1/2/3 and S/K/O.
- [ ] **R-DLG-6** "Browse the result" enters plan preview.
- [ ] **R-DLG-7** Every dialog's copy text, defaults and option lists as listed in 4.1 to 4.12.
- [ ] **R-DLG-8** Pairing modal custom frame, 1 s status polling, 2 s auto close with sound.
- [ ] **R-DLG-9** Consent dialog opens once per prompt and closes when settled.

### Known gaps (dialogs)

| Gap | Where | GPUI |
|---|---|---|
| **G-DLG-1** The single danger CTA uses the `colored` variant, which has no background class; the red fill class is only applied in the two-button branch. The Delete CTA may render as white text with no fill. Needs a screenshot. | @spacedrive/primitives@0.2.3:src/Dialog.tsx:262-278 vs 280-289 (primitives source) | Confirm by screenshot; known gap. |
| **G-DLG-2** Create library sets `dialog.state.open = false` directly instead of calling `dialogManager.setState`, so the dialog likely never closes after success and stays on "Initializing...". | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/CreateLibraryModal.tsx:129, 181@5bb883a | Known gap; needs a screenshot. |
| **G-DLG-3** Rename "Add a rule" select is fixed to value `replace`, so it displays "Replace text" instead of the placeholder, and picking "Replace text" again does not fire a change (Radix Select does not report the current value), so a second Replace rule cannot be added. | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/RenameModal.tsx:190-204@5bb883a | Known gap. |
| **G-DLG-4** File Operation shows `⌘1/⌘2/⌘3` on every platform though Ctrl works off macOS; names shown without extension. | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/FileOperationModal.tsx:175-189, 244, 304-319@5bb883a | Known gap; GPUI should show the platform modifier (maintainer decision). |
| **G-DLG-5** File Operation Enter submits even while validation loads; Organize, Flatten, Archive, Extract Enter ignores `validation.isLoading`. | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/FileOperationModal.tsx:166-169@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/RearrangeModal.tsx:104, 240@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/ArchiveModal.tsx:102, 234@5bb883a | Known gap. |
| **G-DLG-6** File Operation calls `useLibraryQuery` inside `.map` (hook count follows the source count). | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/FileOperationModal.tsx:97-99@5bb883a | Implementation detail; ignore. |
| **G-DLG-7** Give to agent code blocks use `bg-app-darkBox`, a class with no CSS, so they have no background. Failure box uses `bg-status-error/10` (works). | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/GiveToAgentModal.tsx:346@5bb883a | See the dead-class note at the top. |
| **G-DLG-8** SyncSetupModal is unreachable. Pairing modal uses `any` props and its own frame. | SyncSetupModal.tsx; spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/PairingModal.tsx:214, 427@5bb883a | Do not port SyncSetup. |
| **G-DLG-9** Pairing copy buttons give no feedback; QR is drawn by a canvas library. | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/PairingModal.tsx:78-82, 551-567@5bb883a | Replicate copy, add nothing. |

### States to compare in the React app (dialogs)

- File Operation: drag a file from Photos onto Documents in the sidebar or a folder (or copy and paste). Also drag the Code folder onto a folder that already has a Code folder to show Merge.
- Merge folders: click Merge in the above.
- Delete: select a file, press Cmd+Backspace (macOS) or Delete (others); and Cmd+Alt+Backspace or Shift+Delete for the permanent preset.
- Batch rename: select 3 files in Photos, press Enter; add a Number rule.
- Organize: right-click Photos folder > Organize.
- Flatten: right-click Code > Flatten.
- Compress: right-click a file > Compress. Extract: right-click a `.zip` (if any) > Extract.
- Attributes: right-click a file > Attributes; type 644.
- Undo: after a copy finishes, press Cmd+Z.
- Give to an agent: right-click Documents > Give to an agent; then Create access to show the setup tabs.
- Create library: sidebar library switcher > New library; also the "Library Created" state.
- Pairing: library switcher > Pair device; Generate tab after generating.
- Client consent: needs a registered client prompting (likely not reachable in the demo).
