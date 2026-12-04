# Activity, sync and toasts

Part of the [React UI reference](README.md). The Activity page (jobs), the sync indicators, and every toast the app fires.

Replicate items are numbered `R-ACT-n` and known gaps `G-ACT-n`. Cite them in GPUI pull requests and tick the page in [PARITY.md](PARITY.md).

## Screenshots

Captured from the React web build against the demo library at 1280 by 800, 1x. See [README.md](README.md#screenshots) for how they were made.

| State | Dark | Light |
|---|---|---|
| Activity (`/activity`) | ![activity, dark](shots/activity--dark.webp) | ![activity, light](shots/activity--light.webp) |
| Ctrl+Z with nothing to undo | ![undo-toast, dark](shots/undo-toast--dark.webp) | ![undo-toast, light](shots/undo-toast--light.webp) |
| Double-click a PDF in the web build | ![open-file-toast, dark](shots/open-file-toast--dark.webp) | ![open-file-toast, light](shots/open-file-toast--light.webp) |

## 12. Activity (jobs)

### Looks

Activity screen at /activity (JobsScreen; also the content of the Tauri job-manager window):

- Full height, `bg-app`. Sticky header `bg-app/80` with `backdrop-blur-xl` and a bottom border. Row 1 (px 24px, py 16px): "Activity" (text-2xl bold ink), then dull text-sm stats separated by "•": "<n> total", "<n> running" (if any), "syncing" (if sync is backfilling or catching up), "<n> peer(s) online" (if any). Right: CircleButton FunnelSimple (active when filtering, titles "Show only active jobs" / "Show all jobs") and CircleButton X ("Go back", navigates back). spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/JobsScreen/index.tsx:30-87@5bb883a.
- Column header strip: `bg-app-box/30`, top border, px 16px, py 8px, text-xs medium uppercase tracking-wide dull: 40px icon spacer, "Name" (flex), "Duration" (128px), "Time" (96px, right), "Status" (80px, right), 24px action spacer. spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/JobsScreen/index.tsx:89-104@5bb883a.
- Groups in fixed order Running, Paused, Queued, Completed, Failed. Each group has a sticky header `bg-app-box/50` with blur and bottom border: title text-xs semibold uppercase, then "(n)" dull. spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/JobsScreen/index.tsx:118-233@5bb883a.
- Empty: centered "No jobs found" (text-sm dull). spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/JobsScreen/index.tsx:109-116@5bb883a.
- Row (JobRow): px 16px, py 12px, bottom border app-line/30, hover bg-app-hover/20. spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/JobsScreen/JobRow.tsx:57-187@5bb883a.
  - Icon column 40px: JobStatusIndicator. Indexer phases (Discovery MagnifyingGlass, Processing Files, Content Identification Sparkle, Finalizing CheckCircle) and thumbnail phases (Discovery, Processing Image, Cleanup CheckCircle) show a vertical carousel: previous 12px at 30%, current 16px, next 12px at 30%, all duotone ink-faint, sliding 20px with fade over 0.3s. Without phases: indexer MagnifyingGlass, thumbnails Image, copy or move Files, delete FolderOpen, else Database, 16px duotone ink-faint. spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/components/JobStatusIndicator.tsx:17-125@5bb883a.
  - Name (text-sm medium ink, truncate) with an optional phase chip (text-xs dull, px 8, rounded-full, bg-app-box); message line below (text-xs dull, truncate).
  - Duration column (128px): running or paused shows a 6px bar (track app-line/30, fill accent, width transition 300ms) and "NN%" (32px wide, right aligned); completed shows the duration ("1h 2m", "3m 4s", "5s"); queued "Waiting..."; failed or cancelled `\u2014` (em dash).
  - Time column (96px): completed_at for completed, started_at for running, else created_at, as "Nd ago", "Nh ago", "Nm ago", "just now", or `\u2014` (em dash).
  - Status chip (80px column): raw lowercase status. running bg-accent/10 text-accent; completed bg-app-line/30 dull; failed bg-red-500/10 text-red-500; paused bg-yellow-500/10 text-yellow-500; queued bg-app-line/20 dull.
  - On hover only: 24px round buttons, Pause or Play (12px fill) on bg-app-box (hover bg-app-selected), and X cancel (hover bg-red-500 with white icon). Titles "Pause job", "Resume job", "Cancel job".
- Display names: action "sources.track" "Adding <path with /Users/<name> shortened to ~>"; "files.copy" "Copying '<name>'"; "files.move" "Moving '<name>'"; "files.delete" "Deleting '<name>'"; "indexing.start" "Indexing"; "volumes.index" "Indexing <volume>" or "Indexing Volume"; other actions title-cased by "."; without an action, "indexer" "Indexing", "thumbnail_generation" "Generating Thumbnails", else the job name title-cased by "_". spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/types.ts:23-97@5bb883a.

JobCard (used on Home's device panel, the panel and route pages ([inspector.md](inspector.md), [quick-preview.md](quick-preview.md), [dialogs.md](dialogs.md), [routes.md](routes.md)): 72px tall card, rounded-xl, border app-line/30, bg-app-box; status indicator, 1px divider, content with title (13px medium), status badge (11px, "NN%", "Completed", "Failed", "Paused", "Queued", "Cancelled"), optional expand caret (copy jobs), hover controls 16px (Undo, Pause/Play, Cancel), subtext 10px at 70% opacity, and a 12px progress bar: running/paused filled with status colors (running rgb(0,122,255), paused rgb(255,149,0)), completed white at 20%, running at 0% shows a blue barber-pole stripe animation (1s loop). Copy jobs show "Copying N items" or "Copying '<name>'", " to <device>" for cross-device, and "c/t files • speed • eta remaining", with a strategy chip (Network, Atomic, Fast, Streaming). spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/components/JobCard.tsx:18-112@5bb883a, spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/components/JobProgressBar.tsx:9-47@5bb883a, spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/renderers/GenericRenderer.tsx:11-100@5bb883a, spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/renderers/FileCopyRenderer.tsx:10-200@5bb883a, spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/types.ts:7-18@5bb883a, spacedriveapp/spacedrive-interface:packages/interface/src/styles.css:98-105@5bb883a.

### Behavior

1. Data: one JobsProvider per shell holds the list. It fetches the 200 most recent jobs (status any) and subscribes to job events. Started, queued, completed, failed, paused, resumed and cancelled events trigger a refetch coalesced to 250ms. Progress events update progress, phase, current path, message and generic progress in place, and record speed samples (downsampled to 100). A completed event sets progress to 1.0 immediately. spacedriveapp/spacedrive-interface:packages/ts-client/src/hooks/useJobs.ts:50-274@5bb883a.
2. Counts: activeJobCount = running + paused; hasRunningJobs = any running. Count consumers read a separate context so progress ticks do not re-render them. spacedriveapp/spacedrive-interface:packages/ts-client/src/hooks/useJobs.ts:309-320@5bb883a, spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/hooks/JobsContext.tsx:25-64@5bb883a.
3. Sounds (desktop and web): on completion, play the copy sound for job types containing "copy", else the job-done sound, at most once per job and at most once per 5 seconds overall. spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/hooks/useJobsDesktop.ts:8-52@5bb883a.
4. Footage summaries are invalidated on every completion. spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/hooks/useJobsDesktop.ts:26-29@5bb883a.
5. Running indexer jobs with a volume fingerprint are tracked in the volume indexing store (used by Home volume bars). spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/hooks/useJobsDesktop.ts:60-93@5bb883a.
6. Filter toggle shows only running and paused jobs; it is per visit (resets on remount). spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/JobsScreen/index.tsx:13-20@5bb883a.
7. Pause, resume and cancel call the daemon; failures are only logged. spacedriveapp/spacedrive-interface:packages/ts-client/src/hooks/useJobs.ts:276-307@5bb883a.

### Source

| Part | Citation |
|---|---|
| Activity screen | spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/JobsScreen/index.tsx:1-233@5bb883a |
| Row | spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/JobsScreen/JobRow.tsx:1-187@5bb883a |
| Names, durations, ages, colors | spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/types.ts:1-266@5bb883a |
| Status icon carousel | spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/components/JobStatusIndicator.tsx:1-125@5bb883a |
| Provider and counts | spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/hooks/JobsContext.tsx:1-64@5bb883a |
| Sounds and volume tracking | spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/hooks/useJobsDesktop.ts:1-96@5bb883a |
| Core hook | spacedriveapp/spacedrive-interface:packages/ts-client/src/hooks/useJobs.ts:1-328@5bb883a |
| Card, renderers, progress bar, undo | spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/components/JobCard.tsx@5bb883a, JobProgressBar.tsx, spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/components/UndoButton.tsx:7-31@5bb883a, renderers/* |

### Wire ops

| Op | Wire string | Input | Reads | Call site |
|---|---|---|---|---|
| Job list | query:jobs.list | `{status: null, limit: 200}` | jobs[].id, name, status, progress, started_at, created_at, completed_at, action_context{action_type, action_input, context}, journal.reversible | useLibraryQuery, spacedriveapp/spacedrive-interface:packages/ts-client/src/hooks/useJobs.ts:94-99@5bb883a |
| Job events | event subscription | filter `{event_types: ["JobQueued","JobStarted","JobProgress","JobCompleted","JobFailed","JobPaused","JobResumed","JobCancelled"]}` | JobProgress{job_id, progress, generic_progress{phase, current_path, message, performance.rate, completion}}, JobCompleted{job_id, job_type} | client.subscribeFiltered, spacedriveapp/spacedrive-interface:packages/ts-client/src/hooks/useJobs.ts:248-267@5bb883a |
| Pause | action:jobs.pause.input | `{job_id}` | success | spacedriveapp/spacedrive-interface:packages/ts-client/src/hooks/useJobs.ts:101, 278@5bb883a |
| Resume | action:jobs.resume.input | `{job_id}` | success | spacedriveapp/spacedrive-interface:packages/ts-client/src/hooks/useJobs.ts:102, 289@5bb883a |
| Cancel | action:jobs.cancel.input | `{job_id}` | success | spacedriveapp/spacedrive-interface:packages/ts-client/src/hooks/useJobs.ts:103, 300@5bb883a |
| Sync stats for header | query:sync.activity | `{}` | see section 13 | spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/JobsScreen/index.tsx:12@5bb883a |

### Replicate

- **R-ACT-1** [12] Activity screen layout: header with stats, filter and back buttons, column header strip, sticky group headers in the order Running, Paused, Queued, Completed, Failed.
- **R-ACT-2** [12] Row columns and widths (40 / flex / 128 / 96 / 80 / 24), the per-status content of each column, and hover-only controls.
- **R-ACT-3** [12] Display-name rules and duration and age formats verbatim.
- **R-ACT-4** [12] Phase carousel icons for indexer and thumbnail jobs.
- **R-ACT-5** [12] 200-job history, 250ms coalesced refetch, live progress from events, progress forced to 100% on completion.
- **R-ACT-6** [12] Completion sounds with the per-job and 5-second throttles.
- **R-ACT-7** [12] Sidebar Activity badge counts running + paused only.

### Known gaps

- **G-ACT-1** Cancelled jobs are counted in "total" but appear in no group (spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/JobsScreen/index.tsx:22-27@5bb883a). Gap.
- **G-ACT-2** The status chip shows the raw lowercase enum. Replicate.
- **G-ACT-3** Undo is not offered in JobRow, only in JobCard (Home). Gap.
- **G-ACT-4** Pause, resume and cancel failures are silent (console only). Gap.
- **G-ACT-5** No top bar items on /activity; the header's X button duplicates Back. Replicate.
- **G-ACT-6** JobManagerPopover (sidebar popover with "Job Manager" header, 360px) is dead code: exported but mounted nowhere, and it links to /jobs. Do not replicate. spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/JobManagerPopover.tsx:15-102@5bb883a.
- **G-ACT-7** JobProgressBar colors are hard-coded RGB values, not tokens (spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/types.ts:7-14@5bb883a). Light theme gets the same colors. List.

### States to compare in the React app

- /activity with history after the demo library has indexed (Completed group).
- /activity with a running job: start a thumbnail regeneration (right-click explorer background > regenerate thumbnails) and open Activity quickly.
- Filter toggle on (FunnelSimple active).
- Row hover with pause and cancel buttons.
- Empty state: filter on when nothing runs ("No jobs found").

## 13. Sync indicators

### Looks

No visible sync screen is mounted. Sync shows up only as: the Activity button spinner in the sidebar footer, and "syncing" and "<n> peer(s) online" in the Activity header.

### Behavior

1. useSyncCount runs `sync.activity` once (normal query caching), sets isSyncing when currentState is an object with Backfilling or CatchingUp, and counts peers with isOnline. It does not subscribe to sync events. spacedriveapp/spacedrive-interface:packages/interface/src/components/SyncMonitor/hooks/useSyncCount.ts:4-27@5bb883a.
2. useSyncMonitor (used only by the dead popover) subscribes to SyncStateChanged, SyncActivity, SyncConnectionChanged and SyncError events. spacedriveapp/spacedrive-interface:packages/interface/src/components/SyncMonitor/hooks/useSyncMonitor.ts:160-181@5bb883a.

### Source

| Part | Citation |
|---|---|
| Counter hook | spacedriveapp/spacedrive-interface:packages/interface/src/components/SyncMonitor/hooks/useSyncCount.ts:1-27@5bb883a |
| Dead popover | spacedriveapp/spacedrive-interface:packages/interface/src/components/SyncMonitor/SyncMonitorPopover.tsx:21-100@5bb883a |

### Wire ops

| Op | Wire string | Input | Reads | Call site |
|---|---|---|---|---|
| Sync activity | query:sync.activity | `{}` | currentState, peers[].isOnline | spacedriveapp/spacedrive-interface:packages/interface/src/components/SyncMonitor/hooks/useSyncCount.ts:8-11@5bb883a |

### Replicate

- **R-ACT-8** [13] Activity spinner and Activity header text react to sync state Backfilling or CatchingUp and online peers.

### Known gaps

- **G-ACT-8** No live updates for the counters (no subscription). Gap; a GPUI client may subscribe, but list it as an improvement.
- **G-ACT-9** SyncMonitorPopover is dead and links to /sync, which does not exist. Do not replicate.

### States to compare in the React app

- None (single-device demo library has no peers).

## 14. Toasts and notifications

### Looks

- Library: sonner, wrapped by @spacedrive/primitives. The app mounts `<Toaster />` with no props, so sonner defaults apply (bottom-right placement, about 4s visible duration, stacked) (sonner library defaults, not in repo). spacedriveapp/spacedrive-interface:packages/interface/src/Shell.tsx:130, 172@5bb883a; @spacedrive/primitives@0.2.3:src/Toast.tsx:434.
- Every toast uses `toast.custom` with the class: full width, overflow hidden, `rounded-md` (6px), padding 12px, `shadow-lg`, `cursor-default select-none`, 1px `border-app-line`, `bg-app-dark-box/90` with `backdrop-blur`, `text-sm text-ink-faint`. @spacedrive/primitives@0.2.3:src/Toast.tsx:28-34, 313-351.
- Content row: gap 8px; icon 16px fill: success CheckCircle green-500, error WarningCircle red-500, warning Warning yellow-500, info Info (inherits faint). Title `font-medium text-ink` (word-break), optional body below (mt 2px). Optional buttons row (mt 10px, gap 8px): action as an accent Button, cancel as a gray Button, both `rounded px-1.5 py-0.5 font-normal`. A close X (bold, inherits faint, hover ink) with a 8px larger invisible hit area at the right. Items align center for title-only toasts and top otherwise. @spacedrive/primitives@0.2.3:src/Toast.tsx:101-228.
- Promise toasts show a 16px Loader until resolved and are not closable while loading. @spacedrive/primitives@0.2.3:src/Toast.tsx:250-311.

### Behavior

1. TOAST_TIMEOUT is 4000ms for promise toasts after settling; ordinary toasts use sonner's duration unless a duration is passed. @spacedrive/primitives@0.2.3:src/Toast.tsx:24, 276-280.
2. Action and cancel buttons dismiss the toast after running. @spacedrive/primitives@0.2.3:src/Toast.tsx:172-206.

Inventory of every toast fired in the app (text verbatim):

| Kind | Text | Source |
|---|---|---|
| info, sticky, actions | title "Spacedrive <v> is available", body "You have <current>. Spacedrive restarts after the update installs.", action "Install and restart", cancel "Later" | spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useAutoUpdater.ts:86-100@5bb883a |
| info, sticky, updated in place | "Downloading Spacedrive <v>..." then "Downloading Spacedrive <v>... <n>%" | spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useAutoUpdater.ts:46-59@5bb883a |
| error | title "Update failed", body error | spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useAutoUpdater.ts:61-67@5bb883a |
| success | "<space> is a space" | spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpaceDialogs.tsx:94@5bb883a |
| success | "<space> is no longer a space. Its files are untouched." | spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpaceDialogs.tsx:208@5bb883a |
| success / error | "Restored <n> files from <snapshot>, <m> already matched[, <k> failed]"; errors as message | spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpaceVersioning.tsx:130-156@5bb883a |
| success | "Deleted the history of <space>" | spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpaceVersioning.tsx:257@5bb883a |
| info / success / error | "<name> already matches that version"; "Restored to <landed>, since something took the name" or "Restored <name> from <ago>" | spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpaceHistorySection.tsx:64-83@5bb883a |
| success / error | "Removed <n> items[ and emptied the platform's trash]"; failures joined with "; " | spacedriveapp/spacedrive-interface:packages/interface/src/routes/trash/index.tsx:38-45@5bb883a |
| info | "Nothing to undo" | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useExplorerKeyboard.ts:227@5bb883a |
| success | "Undoing <label>" | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/UndoModal.tsx:67@5bb883a |
| success | "Renaming <n> items" | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/RenameModal.tsx:111@5bb883a |
| error | validation findings joined, or "Could not rename: <msg>" | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/SelectionContext.tsx:277-281@5bb883a |
| success | "Organizing <folder>", "Flattening <folder>" | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/RearrangeModal.tsx:86, 222@5bb883a |
| success | "Merging into <folder>" | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/MergeFoldersModal.tsx:86@5bb883a |
| success | "Writing <archive>", "Extracting <archive>" | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/ArchiveModal.tsx:84, 216@5bb883a |
| success | "Setting attributes on <n> items" | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/AttributesModal.tsx:80@5bb883a |
| success | the delete dialog title | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/DeleteModal.tsx:98@5bb883a |
| info | "Browsing the result; exit the preview from the bar above the files" | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/FileOperationModal.tsx:159@5bb883a |
| success / error | "Duplicating <n> item(s)"; "Could not duplicate: <msg>"; findings joined | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useDuplicateFiles.ts:53-69@5bb883a |
| success / error | "Linked <name>"; "Could not link: <msg>"; findings joined | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useMakeLink.ts:36-47@5bb883a |
| success / error | "Thumbnail regeneration started"; "Could not regenerate thumbnails: <err>" | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:170-172@5bb883a, spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useEmptySpaceContextMenu.ts:30-34@5bb883a |
| error | "Failed to reveal file: <err>", "Failed to share: <err>", "Failed to create folder: <err>", "Failed to remove tag: <err>" | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:249, 284, 413, 438, 597@5bb883a |
| error | "Tags live in a source. Add this folder to your library first." or "Failed to toggle tag: <err>" | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/TagAssignmentMode.tsx:78-81@5bb883a |
| error | "Could not open <name>: <err>" | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/SearchView/ContentHits.tsx:205@5bb883a |
| error | "Opening files is not supported on this platform", "Failed to open file(s): <e>", "File not found: <path>", "Application not found: <id>", "Permission denied: <path>", "Error: <message>" | spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useOpenWith.ts:57-122@5bb883a |
| error / info / success | "<label> could not start"; title <label> body "There are no videos to process here"; "<label> started" body "Follow it in Jobs" or "<n> jobs, follow them in Jobs"; "Exported <n> clip(s)"; "Timeline export failed" | spacedriveapp/spacedrive-interface:packages/interface/src/components/Footage/useFootage.ts:70-110@5bb883a |
| error | "Cannot Share" / "This file cannot be shared from its current location"; "Share Failed"; "Failed to remove tag: <err>" | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/FileInspector.tsx:186-200, 857@5bb883a |
| error / success | "Could not copy: <err>", "Could not turn on the agent endpoint: <err>", grant action results | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/GiveToAgentModal.tsx:341, 369, 430-432@5bb883a |

### Source

| Part | Citation |
|---|---|
| Toast API and rendering | @spacedrive/primitives@0.2.3:src/Toast.tsx:1-435 |
| Toaster mount | spacedriveapp/spacedrive-interface:packages/interface/src/Shell.tsx:130, 172@5bb883a |

### Wire ops

None of their own.

### Replicate

- **R-ACT-9** [14] One toast stack at the bottom right; each toast a 6px-radius dark translucent box with border, 12px padding, typed 16px icon, title, optional body, optional accent action and gray cancel, and a close X.
- **R-ACT-10** [14] Sticky toasts (update offer, download progress) stay until acted on; the download toast updates in place by id.
- **R-ACT-11** [14] Reuse the exact strings from the inventory.

### Known gaps

- **G-ACT-10** The toast background token is bg-app-dark-box at 90%; [visual-system.md](visual-system.md) should confirm it reads on the light theme.
- **G-ACT-11** Toaster placement and timing are sonner defaults rather than explicit; replicate the defaults (bottom-right, 4s).

### States to compare in the React app

- Success toast: right-click explorer background > regenerate thumbnails on Photos.
- Error toast with body: share a file in a browser (inspector Share) gives "Cannot Share".
- Info toast: press Cmd/Ctrl+Z on a fresh explorer ("Nothing to undo").
