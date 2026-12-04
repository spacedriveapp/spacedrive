# React UI reference for the GPUI client

This folder documents the React client as it is at the split point, so the GPUI client in `apps/native` can rebuild it faithfully. Each page covers one surface: what it looks like, how it behaves, the React source behind it, the wire ops it calls, what GPUI must replicate, and the known gaps. Screenshots of the running React app, dark and light, sit at the top of each page.

Read [apps/native/AGENTS.md](../../../apps/native/AGENTS.md) before you build anything. It holds the rules. This README holds the map.

## Where the React source lives

The React client lives in this repository, in `packages/interface`, `packages/assets`, `packages/ts-client`, `packages/config`, `apps/web`, `apps/tauri` and `apps/mobile`. Every citation is pinned to commit `723724b`, so it stays valid when that code changes or moves. To read a cited file:

```sh
git show 723724b:packages/interface/src/Shell.tsx
```

A copy of the React client is also published as [spacedriveapp/spacedrive-interface](https://github.com/spacedriveapp/spacedrive-interface). Its commit `5bb883a` is the rewritten copy of `723724b`, and the trees of the folders above, plus `docs/react`, are identical in both, so every citation path resolves there too.

The design tokens and primitives are npm packages, not repository code: `@spacedrive/tokens` 0.2.3 and `@spacedrive/primitives` 0.2.3. The primitives package ships only `dist/`. Its sources are embedded in `dist/index.js.map` as `sourcesContent`, and line numbers in primitives citations are lines of that embedded source.

## Citation format

| Form | Means |
|---|---|
| `packages/interface/src/Shell.tsx:43-97@723724b` | React client source, lines 43 to 97, at `723724b` |
| `core/src/domain/file.rs:224-239@723724b` | Daemon, server and docs source, at the same commit |
| `@spacedrive/tokens@0.2.3:src/css/theme.css:3` | A file inside the published npm package |
| `@spacedrive/primitives@0.2.3:src/Dialog.tsx:324-337` | A primitives source, from the source map |
| a bare `:63` after a citation | Another line in the file cited just before it |

On GitHub, `<path>:<a>-<b>@723724b` opens as `https://github.com/spacedriveapp/spacedrive/blob/723724b/<path>#L<a>-L<b>`.

Every citation was checked by script against that commit: the file exists and every line number is inside it. The line ranges were written by reading the code, so treat a range as "the code that decides this", and read around it.

## Pages

Section numbers inside a page keep the numbers of the study they came from. A reference such as "(section 5)" points inside the same family in the table below.

### Start here

| Page | What it covers |
|---|---|
| [PARITY.md](PARITY.md) | The checklist GPUI threads tick, one row per surface |
| [known-gaps.md](known-gaps.md) | The gap policy, the cross-cutting defects, and the decisions that are open |
| [visual-system.md](visual-system.md) | Tokens per theme, typography, spacing, radii, motion, dead color classes |
| [icons.md](icons.md) | The official icon sets, every mapping table, sizes per surface, licenses |
| [data.md](data.md) | The wire API the UI calls, events, HTTP media routes, platform calls |

### Explorer (family: explorer views, sections 1 to 15)

| Page | What it covers |
|---|---|
| [explorer.md](explorer.md) | Frame, view state and persistence, listing and sort, the Views, View Settings and Sort menus (sections 1 to 4) |
| [file-items.md](file-items.md) | Thumbnail versus icon, labels, formatting, badges, rename field, plan marks (5, 12, 13, 14) |
| [explorer-grid.md](explorer-grid.md) | Grid view (6) |
| [explorer-list.md](explorer-list.md) | List view (7) |
| [explorer-media.md](explorer-media.md) | Media view (8) |
| [explorer-column.md](explorer-column.md) | Column view (9) |
| [explorer-size.md](explorer-size.md) | Size view (10) |
| [explorer-knowledge.md](explorer-knowledge.md) | Knowledge view, development only (11) |
| [search.md](search.md) | Search field, filter bar, results, Recents (chrome 11, explorer 15) |

### Behavior (family: explorer behavior, sections 1 to 16)

| Page | What it covers |
|---|---|
| [keyboard.md](keyboard.md) | The full keyboard map, which binds are wired, focus publishing, the desktop menu bar (1, 14, 15) |
| [selection.md](selection.md) | Click, Shift, Cmd or Ctrl, arrows per view, typeahead, marquee (2, 3) |
| [drag-and-drop.md](drag-and-drop.md) | Drag sources, drop targets, modifiers, OS drags (4) |
| [context-menus.md](context-menus.md) | Every menu and every item (5) |
| [file-operations.md](file-operations.md) | Clipboard, copy and move dialog, rename, delete, duplicate, new folder, undo (6, 8 to 11) |
| [navigation.md](navigation.md) | Open rules, Quick Preview triggers, history, path bar (7, 12) |
| [tag-mode.md](tag-mode.md) | Tag assignment mode (13) |
| [finder-comparison.md](finder-comparison.md) | Where React matches Finder and where it does not (16) |

### Chrome (family: shell chrome, sections 0 to 18)

| Page | What it covers |
|---|---|
| [shell.md](shell.md) | Window chrome, provider stack, route table, inset and floating layouts, top bar, persistence keys (0 to 5, 17, 18) |
| [sidebar.md](sidebar.md) | Library switcher, sections, items, Spaces, sources, tags (6 to 9) |
| [tabs.md](tabs.md) | Tab bar and tab state (10) |
| [activity-and-toasts.md](activity-and-toasts.md) | Activity page, sync indicators, every toast (12 to 14) |
| [daemon-states.md](daemon-states.md) | Startup and disconnected states, error boundary, auxiliary windows, the Daemon route (15, 16) |

### Panels and routes (family: panels and routes)

| Page | What it covers |
|---|---|
| [inspector.md](inspector.md) | Inspector variants, tabs, sections, Footage |
| [quick-preview.md](quick-preview.md) | Quick Preview renderers and controls |
| [dialogs.md](dialogs.md) | Every modal dialog |
| [routes.md](routes.md) | Route table, explorer-backed routes, extension views |
| [overview.md](overview.md) | Home |
| [storage.md](storage.md) | Storage, Adapters, source detail |
| [protection.md](protection.md) | Protection and its sub-pages |
| [analyzer.md](analyzer.md) | Usage analyzer |
| [trash.md](trash.md) | Trash |
| [file-kinds.md](file-kinds.md) | File Kinds |
| [settings.md](settings.md) | The Settings window, every page and control, and what is missing |

## Facts every page assumes

These come up on almost every page. Each is cited in full on the page named.

- The daemon sends `File.name` as the stem without the extension, and `File.extension` lowercase without a dot. The generated type comment that says otherwise is wrong. Every view shows `name.ext` on one line with an end ellipsis ([file-items.md](file-items.md)).
- The type scale is Spacedrive's, not stock Tailwind: `text-sm` is 12.8px, `text-xs` 12px, `text-tiny` 11.2px ([visual-system.md](visual-system.md)).
- The UI font is the platform system font (SF Pro on macOS), not Inter. No web font is loaded ([visual-system.md](visual-system.md)).
- The token theme resets Tailwind's palette, so about 80 color classes in the code emit no CSS. Those elements inherit their color or have no fill. The pages describe what renders, and say what was intended ([visual-system.md](visual-system.md)).
- File-kind icons always use the dark-bodied artwork, in the light theme too ([icons.md](icons.md)).
- There are three byte formatters. The explorer rounds to whole units ("2 MB"); Home, Protection and Analyzer show one decimal ("2.4 MB") ([routes.md](routes.md)).
- A library or core query `X` goes over the wire as `query:X`, an action as `action:X.input`. Unit inputs are `null`, not `{}` ([data.md](data.md)).
- UI strings that contain an em dash are written as `\u2014`, to keep these pages free of the character. Render the real em dash.
- Scrollbars are hidden everywhere.
- React decides macOS or not from the user agent. Shortcut text in the pages gives both forms.
- A claim marked **(static)** was read from code where several handlers meet on one event and was not run. Check it in the React app before you depend on it.

## Screenshots

`shots/` holds one WebP per state and theme, named `<state>--dark.webp` and `<state>--light.webp`, at 1280 by 800 and 1x. They were made like this:

- The web client (`apps/web`, `bun run build`) and `sd-server` and `sd-daemon` were built from `723724b`.
- The daemon and server ran in a Linux container on a fresh copy of the published demo library (`demo-library.tar.zst`, built from `dcf53d5`; see `scripts/demo-corpus/README.md`), re-pointed at `/home/demo/demo-library/corpus`, with the corpus read-only and `--no-default-sources`. Nothing was written to the published corpus.
- Headless Chromium drove the app. The library's theme is `system`, so dark and light come from the browser's color scheme.
- Each state was reached through the UI from `/`: sidebar clicks, in-app navigation, clicks, keys and right-clicks, as listed in each page's States to compare section.

What differs from a desktop build:

- This is the web build. Window chrome, traffic lights, native context menus, the startup and disconnected overlays, the pop-out windows and every Tauri-only control are not in these shots. The pages describe them from source.
- Text renders in the container's Linux fonts, not SF Pro. Use the shots for layout, color, spacing and state, and the pages for type.
- The device and volume are fixtures, not the capture host: the devices row was set to "Demo CPU", 8 cores and 16 GB of memory, and the one volume (`demo`, ext4, 8 GB) is a disk image made for the demo. Its read and write speeds come from the daemon's own speed test on that image.
- Relative dates are relative to the capture day, 2026-12-04, the demo library's reference date.
- The Settings tab never applies the theme, so every Settings shot is dark. That is a known gap, not a capture error ([settings.md](settings.md)).

States the demo library could not produce: tags and tagged files, spaces with content, adapter sources, more than one device or peer, sync activity, a running job, extension views, PDF and HEIC thumbnails (the snapshot was built on Linux), and the Knowledge view (development builds only). Each page lists such states under States to compare, with how to reach them in the React app.

### Content in the screenshots

The files shown come from the demo corpus. Every file in it is CC0 or in the public domain, except two trailers that appear in the Videos and Quick Preview shots, both under [Creative Commons Attribution 3.0](https://creativecommons.org/licenses/by/3.0/):

- Big Buck Bunny trailer, (c) copyright 2008, Blender Foundation, www.bigbuckbunny.org
- Sintel trailer, (c) copyright Blender Foundation, durian.blender.org

The corpus's `manifest.tsv` lists the source, license and author of every file (`scripts/demo-corpus/README.md`).
