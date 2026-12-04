# Icons

Part of the [React UI reference](README.md). The official icon sets and every place the app draws an icon: file kinds, folders, devices, volumes, sources, the sidebar, and the Phosphor glyph set, with mapping tables, sizes and licenses.

Replicate items are numbered `R-ICON-n` and known gaps `G-ICON-n`. Cite them in GPUI pull requests and tick the page in [PARITY.md](PARITY.md).

## Screenshots

Captured from the React web build against the demo library at 1280 by 800, 1x. See [README.md](README.md#screenshots) for how they were made.

| State | Dark | Light |
|---|---|---|
| Grid of `Downloads` (mixed kinds) | ![grid-downloads, dark](shots/grid-downloads--dark.webp) | ![grid-downloads, light](shots/grid-downloads--light.webp) |
| Grid of `Code/sqlite` (folders and code files with badges) | ![grid-code, dark](shots/grid-code--dark.webp) | ![grid-code, light](shots/grid-code--light.webp) |
| List view of `Code/sqlite` | ![list-code, dark](shots/list-code--dark.webp) | ![list-code, light](shots/list-code--light.webp) |
| File Kinds (`/file-kinds`) | ![file-kinds, dark](shots/file-kinds--dark.webp) | ![file-kinds, light](shots/file-kinds--light.webp) |

## Icon sheets

Every file in `packages/assets/icons` at `5bb883a`, with its name, and the plain and `_Light` variants of eight icons on dark and light backgrounds. Use them to recognize the official art; copy files from the source, never from these sheets.

![Official icons, Album to Game](shots/icons-sheet-1.webp)

![Official icons, Globe to Widget](shots/icons-sheet-2.webp)

![Plain and _Light variants on dark and light](shots/icons-plain-vs-light.webp)

## 0. Key findings

1. Two icon systems. File, device, drive and place art are 3D raster WebP files from `packages/assets/icons` (Spacedrive's own set). Every UI control glyph is Phosphor (`@phosphor-icons/react` 2.1.10, MIT). No other icon library is imported. A few ad hoc glyphs exist (two inline SVGs, text characters, one music-note character).
2. The name `_Light` means "pale artwork for a light UI", and the plain name is the dark-bodied artwork. `getIcon(kind, isDark=true)` returns the plain file. Every `getIcon` caller in the app passes `isDark = true`, so file-kind icons are the dark-bodied art in both themes (spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/Thumb.tsx:84-89@5bb883a). Only the sidebar source icons switch with the theme, and they switch the other way: dark themes get the pale `_Light` art and the light theme gets the plain art (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/sourceIcon.ts:31-42@5bb883a).
3. Many content kinds have no art and fall back to `Document.webp`: code, font, config, binary, spreadsheet, presentation, email, calendar, contact, web, shortcut, model_entry, memory, and symlinks. Code, document and config files get a "bearded" language badge on top of the Document icon when one exists.
4. The File Kinds page (`/file-kinds`) uses its own kind-to-icon table that differs from the explorer: code and font draw `Text`, binary draws `Executable`, web draws `Globe`, shortcut draws `Link`, model_entry draws `Mesh`, memory draws `Database` (spacedriveapp/spacedrive-interface:packages/interface/src/routes/file-kinds/index.tsx:22-51@5bb883a).
5. Device icons have three separate implementations with different rules: `getDeviceIcon` in ts-client (by hardware model, then OS), `sourceIcon` (by `form_factor`), and a dead `getDeviceIcon(os, model)` in `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/utils.ts@5bb883a`. Volume icons have two: `getVolumeIcon` in ts-client (by `mount_point` scheme, default `Drive`) and a different `getVolumeIcon` in `spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/DevicePanel.tsx@5bb883a` (by type and name, default `HDD`).
6. The 26 `-20` files are 40x40 px monochrome outline glyphs, a different style from the 384x384 3D art. Only `Code-20.webp` is imported, by a component that is commented out. `getIcon20` is never called.
7. Of 197 icon files, 65 base names are never used by React (see the inventory). `svgs/brands`, the top-level `svgs/*.svg`, `svgs/ext/Code`, `lottie/`, `videos/` and all of `images/` except `BallBlue.webp` are unused.
8. Context menus show Phosphor icons only in the web build. In Tauri the menu is a native OS menu built from labels and accelerators, with no icons (spacedriveapp/spacedrive-interface:apps/tauri/src/contextMenu.ts:38-46@5bb883a).
9. `apps/native/assets/icons/kinds` holds 35 files, all byte-identical copies of official plain files. It has no `_Light` or `-20` files and lacks several icons React draws (Devices, Indexed, Storage, Tags, SilverBox, MiniSilverBox, Mobile-Android, Tablet, FolderNoSpace, Globe, Link, all `_Light` source icons). `apps/native/assets/icons/phosphor` holds 111 valid Phosphor names in bold, fill and regular, but React also uses 33 more names and the duotone and thin weights.
10. Licenses: the repo and `@sd/assets` are Apache-2.0 (LICENSE, NOTICE, spacedriveapp/spacedrive-interface:packages/assets/package.json:4@5bb883a). Phosphor is MIT. The extension badge SVGs and `spacedriveapp/spacedrive-interface:packages/assets/svgs/ext/icons.json@5bb883a` look like the Bearded Icons VS Code theme (the helper is named `getBeardedIcon`), which upstream publishes under GPL-3.0. The repo carries no attribution or license file for them. This is a question for a maintainer, not something to settle here.


## 1. The asset package `packages/assets`

### 1.1 Package facts

| Fact | Value | Source |
|---|---|---|
| Workspace name | `@sd/assets` (published as `@spacedriveapp/assets`) | spacedriveapp/spacedrive-interface:packages/assets/package.json:2-7@5bb883a |
| License field | `Apache-2.0` | spacedriveapp/spacedrive-interface:packages/assets/package.json:4@5bb883a |
| Repo license | Apache License 2.0, "Copyright 2026 Spacedrive Technology Inc." Releases before 2026-03-24 were AGPL-3.0. | LICENSE:1-3, LICENSE:190, NOTICE:1-11 |
| Exports | `./icons` (index.ts), `./icons/*`, `./images`, `./images/*`, `./svgs/*`, `./sounds`, `./sounds/*`, `./videos/*`, `./lottie/*`, `./util` | spacedriveapp/spacedrive-interface:packages/assets/package.json:10-21@5bb883a |
| Generator script | `bun/pnpm run gen` runs `node ./scripts/generate.mjs` | spacedriveapp/spacedrive-interface:packages/assets/package.json:32-34@5bb883a |
| README | One line: "Shared assets for Spacedrive applications." (title still says `@jamiepine/assets`) | spacedriveapp/spacedrive-interface:packages/assets/README.md:1-3@5bb883a |
| Consumers | `packages/interface` and `apps/tauri` and `packages/ts-client` depend on it (`workspace:*`). `apps/tauri/src` imports nothing from it directly. | spacedriveapp/spacedrive-interface:packages/interface/package.json:41@5bb883a, spacedriveapp/spacedrive-interface:apps/tauri/package.json:24@5bb883a, spacedriveapp/spacedrive-interface:packages/ts-client/package.json:82@5bb883a |

File counts: `icons/` 197 WebP plus `index.ts`; `images/` 14 WebP; `svgs/` 9 top-level SVG, `svgs/brands/` 12 SVG, `svgs/ext/Code/` 17 SVG, `svgs/ext/Extras/` 393 SVG plus `urls.ts`; `sounds/` 6 sounds in OGG and MP3; `videos/` 3 MP4; `lottie/` 1 JSON.

### 1.2 What `spacedriveapp/spacedrive-interface:packages/assets/scripts/generate.mjs@5bb883a` generates

It rewrites `index.ts` in `icons`, `images`, `videos` (eager imports) and in `svgs/brands`, `svgs/ext/Extras`, `svgs/ext/Code` (lazy `React.lazy` components), formatted with the repo prettier config (spacedriveapp/spacedrive-interface:packages/assets/scripts/generate.mjs:16-18, 23, 66-84@5bb883a).

The export name is the file name before the first dot with every `-` removed (spacedriveapp/spacedrive-interface:packages/assets/scripts/generate.mjs:48, 62@5bb883a):

```js
const variableName = fileName.split('.')[0].replace(/-/g, '');
```

So `Folder-20.webp` exports as `Folder20`, `Drive-AmazonS3.webp` as `DriveAmazonS3`, `Mobile-Android.webp` as `MobileAndroid`, `Drive-box_Light.webp` as `Drivebox_Light`. Underscores stay. The checked-in `spacedriveapp/spacedrive-interface:packages/assets/icons/index.ts@5bb883a` matches the 197 files exactly (verified by diffing export names against the directory). Files named `index.ts` and `urls.ts` and dotfiles are skipped (spacedriveapp/spacedrive-interface:packages/assets/scripts/generate.mjs:46, 61@5bb883a). The script does not touch `spacedriveapp/spacedrive-interface:packages/assets/sounds/index.ts@5bb883a` or `spacedriveapp/spacedrive-interface:packages/assets/svgs/ext/index.ts@5bb883a`, which are hand-written. Its header comment says `pnpm assets gen` (spacedriveapp/spacedrive-interface:packages/assets/scripts/generate.mjs:7, 70@5bb883a), but the repo uses bun.

### 1.3 `types.d.ts`

Module declarations for `@sd/assets/icons/*.webp`, `images/*.webp|jpg` (typed `number`, a React Native leftover), `svgs/*.svg` (React component), generic `*.svg` (URL string plus `ReactComponent`), `videos/*.mp4`, `sounds/*.mp3` (`number | string`), `lottie/*.json` (spacedriveapp/spacedrive-interface:packages/assets/types.d.ts:3-48@5bb883a). On web Vite turns a WebP import into a URL string.

### 1.4 Naming convention and the three art styles

Look at `icons-assets/contact-sheet-*.png` and `plain-vs-light-on-dark-and-light.png`.

| Pattern | Style | Size on disk | Meaning |
|---|---|---|---|
| `Name.webp` | Glossy 3D art, dark navy body for document-like and device-like icons, blue for folders | 384x384 RGBA (exceptions below) | Called the "dark" variant by `getIcon(..., isDark = true)` |
| `Name_Light.webp` | Same art, pale lavender and white body | 384x384 | "Light" variant, `getIcon(..., isDark = false)` |
| `Name-20.webp` | Flat monochrome outline glyph, light grey strokes | 40x40 (a 20 pt glyph at 2x) | Compact variant for "path bars" per the `getIcon20` doc comment (spacedriveapp/spacedrive-interface:packages/assets/util/index.ts:116-122@5bb883a) |
| `Kind_ext.webp` | Kind art with an extension tag (DOC, PDF, XLS, SRT, XMP, a shield for memory, "txt" script) | 384x384 (Document_memory 384x399) | Extension override found by `getIcon` |
| `Drive-Provider.webp` | Dark drive body with a cloud provider logo | 384x384 | Cloud volume art |

Non-square or smaller plain files: `AndroidPhotos` 256x256, `Compute` 384x400, `Document_memory` 384x399, `Face_Light` 384x390, `Indexed` 384x376, `MiniSilverBox`, `Mobile-Android` and `PC` 192x192. React draws them into square boxes with `object-contain` or fixed `size-*`, so their aspect is preserved but they render at a lower pixel density.

Bases with a `_Light` file (67 files): Album, Alias, Application, Archive, Audio, Book, CloudSync, Collection, CollectionSparkle, Database, Document, Document_doc, Document_pdf, Document_xls, Drive, Drive-AmazonS3, Drive-BackBlaze, Drive-DAV, Drive-Dropbox, Drive-GoogleDrive, Drive-Mega, Drive-OneDrive, Drive-OpenStack, Drive-PCloud, Drive-box (lowercase b, see gaps), Encrypted, Entity, Executable, Executable_old (as `Executable_Light_old`), Face (light only), Folder, FolderGrey, FolderNoSpace, Game, Globe, HDD, Heart, Home, Image, Key, Keys, Laptop, Link, Lock, Mesh, Mobile, MoveLocation, Movie, Node, Package, Screenshot, Scrapbook, SD, Search, Server, Spacedrop, Sync, Tablet, Tags, Terminal, Text, TextAlt, TexturedMesh, Trash, Undefined, Video, Widget.

Plain names with no `_Light` variant: AmazonS3, AndroidPhotos, AppleFiles, ApplePhotos, BackBlaze, Ball, BookBlue, Box, Compute, DAV, DeleteLocation, Devices, Document_memory, Document_srt, Document_xmp, Drive-Box, Drive-Darker, Dropbox, Folder-tag-xmp, GlobeAlt, GoogleDrive, Indexed, Location, LocationManaged, LocationReplica, Mega, MiniSilverBox, Mobile-Android, NewLocation, OneDrive, OpenStack, PC, PCloud, ScreenshotAlt, SearchAlt, SilverBox, Spacedrop-1, Storage, Text_txt. React draws several of these (Devices, Indexed, Storage, PC, Mobile-Android, SilverBox, MiniSilverBox, Document_srt, Document_xmp, Document_memory, Text_txt, Drive-Box), so those have no theme counterpart at all.

Names with a `-20` variant (26): Album, Alias, Archive, Audio, Book, Code, Collection, Config, Database, Document, Dotfile, Encrypted, Executable, Folder, Font, Image, Key, Link, Mesh, Package, Screenshot, Text, Unknown, Video, WebPageArchive, Widget. Six of these (Code, Config, Dotfile, Font, Unknown, WebPageArchive) exist only as `-20` with no 3D art.

### 1.5 Full inventory of `packages/assets/icons`

"Explorer Thumb via getIcon" means reachable from spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/Thumb.tsx:84-89@5bb883a. "File Kinds page via getIcon" means spacedriveapp/spacedrive-interface:packages/interface/src/routes/file-kinds/index.tsx:142-147@5bb883a. "Inspector sidecar via getIcon" means spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/FileInspector.tsx:1029-1037@5bb883a. Direct imports list the import line.

| Base name | Plain (dark-bodied) | `_Light` (pale) | `-20` (outline glyph) | Plain px | Where React uses it |
|---|---|---|---|---|---|
| Album | Album.webp | Album_Light.webp | Album-20.webp | 384x384 | unused |
| Alias | Alias.webp | Alias_Light.webp | Alias-20.webp | 384x384 | unused |
| AmazonS3 | AmazonS3.webp | (none) | (none) | 384x384 | unused |
| AndroidPhotos | AndroidPhotos.webp | (none) | (none) | 256x256 | unused |
| AppleFiles | AppleFiles.webp | (none) | (none) | 384x384 | unused |
| ApplePhotos | ApplePhotos.webp | (none) | (none) | 384x384 | unused |
| Application | Application.webp | Application_Light.webp | (none) | 384x384 | unused |
| Archive | Archive.webp | Archive_Light.webp | Archive-20.webp | 384x384 | explorer Thumb via getIcon; File Kinds page via getIcon |
| Audio | Audio.webp | Audio_Light.webp | Audio-20.webp | 384x384 | spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/ContentBreakdown.tsx:7@5bb883a; explorer Thumb via getIcon; File Kinds page via getIcon; inspector sidecar via getIcon |
| BackBlaze | BackBlaze.webp | (none) | (none) | 384x384 | unused |
| Ball | Ball.webp | (none) | (none) | 384x384 | unused |
| Book | Book.webp | Book_Light.webp | Book-20.webp | 384x384 | explorer Thumb via getIcon; File Kinds page via getIcon |
| BookBlue | BookBlue.webp | (none) | (none) | 384x384 | unused |
| Box | Box.webp | (none) | (none) | 384x384 | unused |
| CloudSync | CloudSync.webp | CloudSync_Light.webp | (none) | 384x384 | unused |
| Code | (none) | (none) | Code-20.webp | 40x40 | spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/ContentBreakdown.tsx:6@5bb883a |
| Collection | Collection.webp | Collection_Light.webp | Collection-20.webp | 384x384 | unused |
| CollectionSparkle | CollectionSparkle.webp | CollectionSparkle_Light.webp | (none) | 384x384 | unused |
| Compute | Compute.webp | (none) | (none) | 384x400 | unused |
| Config | (none) | (none) | Config-20.webp | 40x40 | unused |
| DAV | DAV.webp | (none) | (none) | 384x384 | unused |
| Database | Database.webp | Database_Light.webp | Database-20.webp | 384x384 | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/sourceIcon.ts:1@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/sourceIcon.ts:2@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:17@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/DevicePanel.tsx:8@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/HeroStats.tsx:2@5bb883a; explorer Thumb via getIcon; File Kinds page via getIcon |
| DeleteLocation | DeleteLocation.webp | (none) | (none) | 384x384 | unused |
| Devices | Devices.webp | (none) | (none) | 384x384 | spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/HeroStats.tsx:3@5bb883a |
| Document | Document.webp | Document_Light.webp | Document-20.webp | 384x384 | spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/ContentBreakdown.tsx:5@5bb883a; explorer Thumb via getIcon; File Kinds page via getIcon; inspector sidecar via getIcon |
| Document_doc | Document_doc.webp | Document_doc_Light.webp | (none) | 384x384 | explorer Thumb via getIcon |
| Document_memory | Document_memory.webp | (none) | (none) | 384x399 | explorer Thumb via getIcon |
| Document_pdf | Document_pdf.webp | Document_pdf_Light.webp | (none) | 384x384 | explorer Thumb via getIcon |
| Document_srt | Document_srt.webp | (none) | (none) | 384x384 | explorer Thumb via getIcon |
| Document_xls | Document_xls.webp | Document_xls_Light.webp | (none) | 384x384 | explorer Thumb via getIcon |
| Document_xmp | Document_xmp.webp | (none) | (none) | 384x384 | explorer Thumb via getIcon |
| Dotfile | (none) | (none) | Dotfile-20.webp | 40x40 | unused |
| Drive | Drive.webp | Drive_Light.webp | (none) | 384x384 | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/sourceIcon.ts:3@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/sourceIcon.ts:4@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/AddToLibraryPicker.tsx:11@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/DevicePanel.tsx:12@5bb883a; spacedriveapp/spacedrive-interface:packages/ts-client/src/volumeIcons.ts:11@5bb883a |
| Drive-AmazonS3 | Drive-AmazonS3.webp | Drive-AmazonS3_Light.webp | (none) | 384x384 | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/CloudStorageSteps.tsx:14@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/DevicePanel.tsx:9@5bb883a; spacedriveapp/spacedrive-interface:packages/ts-client/src/volumeIcons.ts:3@5bb883a |
| Drive-BackBlaze | Drive-BackBlaze.webp | Drive-BackBlaze_Light.webp | (none) | 384x384 | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/CloudStorageSteps.tsx:18@5bb883a; spacedriveapp/spacedrive-interface:packages/ts-client/src/volumeIcons.ts:7@5bb883a |
| Drive-Box | Drive-Box.webp | (none) | (none) | 384x384 | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/CloudStorageSteps.tsx:20@5bb883a; spacedriveapp/spacedrive-interface:packages/ts-client/src/volumeIcons.ts:9@5bb883a |
| Drive-DAV | Drive-DAV.webp | Drive-DAV_Light.webp | (none) | 384x384 | unused |
| Drive-Darker | Drive-Darker.webp | (none) | (none) | 384x384 | unused |
| Drive-Dropbox | Drive-Dropbox.webp | Drive-Dropbox_Light.webp | (none) | 384x384 | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/CloudStorageSteps.tsx:16@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/DevicePanel.tsx:10@5bb883a; spacedriveapp/spacedrive-interface:packages/ts-client/src/volumeIcons.ts:5@5bb883a |
| Drive-GoogleDrive | Drive-GoogleDrive.webp | Drive-GoogleDrive_Light.webp | (none) | 384x384 | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/CloudStorageSteps.tsx:15@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/DevicePanel.tsx:11@5bb883a; spacedriveapp/spacedrive-interface:packages/ts-client/src/volumeIcons.ts:4@5bb883a |
| Drive-Mega | Drive-Mega.webp | Drive-Mega_Light.webp | (none) | 384x384 | unused |
| Drive-OneDrive | Drive-OneDrive.webp | Drive-OneDrive_Light.webp | (none) | 384x384 | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/CloudStorageSteps.tsx:17@5bb883a; spacedriveapp/spacedrive-interface:packages/ts-client/src/volumeIcons.ts:6@5bb883a |
| Drive-OpenStack | Drive-OpenStack.webp | Drive-OpenStack_Light.webp | (none) | 384x384 | unused |
| Drive-PCloud | Drive-PCloud.webp | Drive-PCloud_Light.webp | (none) | 384x384 | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/CloudStorageSteps.tsx:19@5bb883a; spacedriveapp/spacedrive-interface:packages/ts-client/src/volumeIcons.ts:8@5bb883a |
| Drive-box | (none) | Drive-box_Light.webp | (none) | 384x384 | unused |
| Dropbox | Dropbox.webp | (none) | (none) | 384x384 | unused |
| Encrypted | Encrypted.webp | Encrypted_Light.webp | Encrypted-20.webp | 384x384 | explorer Thumb via getIcon; File Kinds page via getIcon |
| Entity | Entity.webp | Entity_Light.webp | (none) | 384x384 | unused |
| Executable | Executable.webp | Executable_Light.webp | Executable-20.webp | 384x384 | explorer Thumb via getIcon; File Kinds page via getIcon |
| Executable_old | Executable_old.webp | Executable_Light_old.webp | (none) | 384x384 | unused |
| Face | (none) | Face_Light.webp | (none) | 384x390 | unused |
| Folder | Folder.webp | Folder_Light.webp | Folder-20.webp | 384x384 | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/DirectoryPreview.tsx:5@5bb883a (index import); spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/layoutItemUtils.ts:13@5bb883a (index import); spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:19@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/AddToLibraryModal.tsx:64@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/AddToLibraryPicker.tsx:10@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:18@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useVirtualListing.ts:16@5bb883a (index import); spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/ContentBreakdown.tsx:8@5bb883a; explorer Thumb via getIcon |
| Folder-tag-xmp | Folder-tag-xmp.webp | (none) | (none) | 384x384 | unused |
| FolderGrey | FolderGrey.webp | FolderGrey_Light.webp | (none) | 384x384 | unused |
| FolderNoSpace | FolderNoSpace.webp | FolderNoSpace_Light.webp | (none) | 384x384 | spacedriveapp/spacedrive-interface:packages/interface/src/components/overlays/DaemonDisconnectedOverlay.tsx:7@5bb883a |
| Font | (none) | (none) | Font-20.webp | 40x40 | unused |
| Game | Game.webp | Game_Light.webp | (none) | 384x384 | unused |
| Globe | Globe.webp | Globe_Light.webp | (none) | 384x384 | File Kinds page via getIcon |
| GlobeAlt | GlobeAlt.webp | (none) | (none) | 384x384 | unused |
| GoogleDrive | GoogleDrive.webp | (none) | (none) | 384x384 | unused |
| HDD | HDD.webp | HDD_Light.webp | (none) | 384x384 | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/sourceIcon.ts:5@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/sourceIcon.ts:6@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/AddToLibraryModal.tsx:65@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/AddToLibraryPicker.tsx:12@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:19@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/DevicePanel.tsx:13@5bb883a; spacedriveapp/spacedrive-interface:packages/ts-client/src/volumeIcons.ts:10@5bb883a |
| Heart | Heart.webp | Heart_Light.webp | (none) | 384x384 | unused |
| Home | Home.webp | Home_Light.webp | (none) | 384x384 | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:20@5bb883a |
| Image | Image.webp | Image_Light.webp | Image-20.webp | 384x384 | spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/ContentBreakdown.tsx:3@5bb883a; explorer Thumb via getIcon; File Kinds page via getIcon; inspector sidecar via getIcon |
| Indexed | Indexed.webp | (none) | (none) | 384x376 | spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/HeroStats.tsx:4@5bb883a |
| Key | Key.webp | Key_Light.webp | Key-20.webp | 384x384 | explorer Thumb via getIcon; File Kinds page via getIcon |
| Keys | Keys.webp | Keys_Light.webp | (none) | 384x384 | unused |
| Laptop | Laptop.webp | Laptop_Light.webp | (none) | 384x384 | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/sourceIcon.ts:7@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/sourceIcon.ts:8@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:20@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/VirtualPathBar.tsx:4@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/utils.ts:1@5bb883a; spacedriveapp/spacedrive-interface:packages/ts-client/src/deviceIcons.ts:3@5bb883a |
| Link | Link.webp | Link_Light.webp | Link-20.webp | 384x384 | File Kinds page via getIcon |
| Location | Location.webp | (none) | (none) | 384x384 | unused |
| LocationManaged | LocationManaged.webp | (none) | (none) | 384x384 | unused |
| LocationReplica | LocationReplica.webp | (none) | (none) | 384x384 | unused |
| Lock | Lock.webp | Lock_Light.webp | (none) | 384x384 | unused |
| Mega | Mega.webp | (none) | (none) | 384x384 | unused |
| Mesh | Mesh.webp | Mesh_Light.webp | Mesh-20.webp | 384x384 | explorer Thumb via getIcon; File Kinds page via getIcon; inspector sidecar via getIcon |
| MiniSilverBox | MiniSilverBox.webp | (none) | (none) | 192x192 | spacedriveapp/spacedrive-interface:packages/ts-client/src/deviceIcons.ts:8@5bb883a |
| Mobile | Mobile.webp | Mobile_Light.webp | (none) | 384x384 | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/sourceIcon.ts:11@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/sourceIcon.ts:9@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/utils.ts:2@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/HeroStats.tsx:5@5bb883a; spacedriveapp/spacedrive-interface:packages/ts-client/src/deviceIcons.ts:4@5bb883a |
| Mobile-Android | Mobile-Android.webp | (none) | (none) | 192x192 | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/sourceIcon.ts:10@5bb883a; spacedriveapp/spacedrive-interface:packages/ts-client/src/deviceIcons.ts:5@5bb883a |
| MoveLocation | MoveLocation.webp | MoveLocation_Light.webp | (none) | 384x384 | unused |
| Movie | Movie.webp | Movie_Light.webp | (none) | 384x384 | unused |
| NewLocation | NewLocation.webp | (none) | (none) | 384x384 | unused |
| Node | Node.webp | Node_Light.webp | (none) | 384x384 | unused |
| OneDrive | OneDrive.webp | (none) | (none) | 384x384 | unused |
| OpenStack | OpenStack.webp | (none) | (none) | 384x384 | unused |
| PC | PC.webp | (none) | (none) | 192x192 | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/sourceIcon.ts:12@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/utils.ts:4@5bb883a; spacedriveapp/spacedrive-interface:packages/ts-client/src/deviceIcons.ts:9@5bb883a |
| PCloud | PCloud.webp | (none) | (none) | 384x384 | unused |
| Package | Package.webp | Package_Light.webp | Package-20.webp | 384x384 | explorer Thumb via getIcon; File Kinds page via getIcon |
| SD | SD.webp | SD_Light.webp | (none) | 384x384 | unused |
| Scrapbook | Scrapbook.webp | Scrapbook_Light.webp | (none) | 384x384 | unused |
| Screenshot | Screenshot.webp | Screenshot_Light.webp | Screenshot-20.webp | 384x384 | unused |
| ScreenshotAlt | ScreenshotAlt.webp | (none) | (none) | 384x384 | unused |
| Search | Search.webp | Search_Light.webp | (none) | 384x384 | unused |
| SearchAlt | SearchAlt.webp | (none) | (none) | 384x384 | unused |
| Server | Server.webp | Server_Light.webp | (none) | 384x384 | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/sourceIcon.ts:13@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/sourceIcon.ts:14@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/AddToLibraryModal.tsx:66@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/AddToLibraryPicker.tsx:13@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/utils.ts:3@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/DevicePanel.tsx:14@5bb883a; spacedriveapp/spacedrive-interface:packages/ts-client/src/deviceIcons.ts:10@5bb883a |
| SilverBox | SilverBox.webp | (none) | (none) | 384x384 | spacedriveapp/spacedrive-interface:packages/ts-client/src/deviceIcons.ts:7@5bb883a |
| Spacedrop | Spacedrop.webp | Spacedrop_Light.webp | (none) | 384x384 | unused |
| Spacedrop-1 | Spacedrop-1.webp | (none) | (none) | 384x384 | unused |
| Storage | Storage.webp | (none) | (none) | 384x384 | spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/HeroStats.tsx:6@5bb883a |
| Sync | Sync.webp | Sync_Light.webp | (none) | 384x384 | unused |
| Tablet | Tablet.webp | Tablet_Light.webp | (none) | 384x384 | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/sourceIcon.ts:15@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/sourceIcon.ts:16@5bb883a; spacedriveapp/spacedrive-interface:packages/ts-client/src/deviceIcons.ts:6@5bb883a |
| Tags | Tags.webp | Tags_Light.webp | (none) | 384x384 | spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/HeroStats.tsx:7@5bb883a |
| Terminal | Terminal.webp | Terminal_Light.webp | (none) | 384x384 | unused |
| Text | Text.webp | Text_Light.webp | Text-20.webp | 384x384 | explorer Thumb via getIcon; File Kinds page via getIcon; inspector sidecar via getIcon |
| TextAlt | TextAlt.webp | TextAlt_Light.webp | (none) | 384x384 | unused |
| Text_txt | Text_txt.webp | (none) | (none) | 384x384 | explorer Thumb via getIcon |
| TexturedMesh | TexturedMesh.webp | TexturedMesh_Light.webp | (none) | 384x384 | unused |
| Trash | Trash.webp | Trash_Light.webp | (none) | 384x384 | unused |
| Undefined | Undefined.webp | Undefined_Light.webp | (none) | 384x384 | unused |
| Unknown | (none) | (none) | Unknown-20.webp | 40x40 | unused |
| Video | Video.webp | Video_Light.webp | Video-20.webp | 384x384 | spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/ContentBreakdown.tsx:4@5bb883a; explorer Thumb via getIcon; File Kinds page via getIcon; inspector sidecar via getIcon |
| WebPageArchive | (none) | (none) | WebPageArchive-20.webp | 40x40 | unused |
| Widget | Widget.webp | Widget_Light.webp | Widget-20.webp | 384x384 | unused |

### 1.6 The other asset folders

| Folder | Files | Used by React | Source |
|---|---|---|---|
| `images/` | AlphaBg, AlphaBg_Light, AppLogo (512), AppLogoV2 (500), Ball (512), BallBlue (352), BloomOne/Two/Three (1500), Dropbox (2400x2236), GoogleDrive (1200x1076), Mega (506), Transparent (1600x900), iCloud (2560x1664) | Only `BallBlue`: the About page and the daemon startup overlay draw it behind an animated `Orb` | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/AboutSettings.tsx:2,17-24@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/overlays/DaemonStartupOverlay.tsx:2,50-58@5bb883a |
| `svgs/*.svg` | alert, arrow-right, caret, chevron-double, ellipsis, info, macos_close, macos_fullscreen, macos_minimize, spinner | None | no imports of `@sd/assets/svgs/` other than `svgs/ext/Extras/urls` |
| `svgs/brands/` | Academia, Apple, Discord, Docker, Dribbble, Github, Gitlab, Instagram, Opencollective, Twitch, Twitter, Website (lazy components) | None. The About page uses Phosphor `GithubLogo`, `DiscordLogo`, `GlobeHemisphereWest` instead | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/AboutSettings.tsx:77,86,95@5bb883a |
| `svgs/ext/Code/` | 17 language SVGs (angular, bun, c, cmake, cpp, csharp, css, dartlang, go, html, java, js, kotlin, php, py, ts, vue) as `LayeredIcons.Code` | None (`getLayeredIcon` is never called) | spacedriveapp/spacedrive-interface:packages/assets/svgs/ext/index.ts:6-11@5bb883a |
| `svgs/ext/Extras/` | 393 badge SVGs plus `urls.ts` (Vite `import.meta.glob` map name to URL) | Yes, the explorer extension badge | spacedriveapp/spacedrive-interface:packages/assets/svgs/ext/Extras/urls.ts:10-24@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/Thumb.tsx:5,96-99@5bb883a |
| `spacedriveapp/spacedrive-interface:packages/assets/svgs/ext/icons.json@5bb883a` | VS Code icon theme JSON: 397 `iconDefinitions`, 628 `fileExtensions`, 979 `fileNames`, 343 `languageIds`, a `light` block | `fileExtensions` and `fileNames` only | spacedriveapp/spacedrive-interface:packages/assets/util/index.ts:3,92-114@5bb883a |
| `spacedriveapp/spacedrive-interface:packages/assets/lottie/loading-pulse.json@5bb883a` | One animation | None | no imports |
| `sounds/` | copy, job-done, pairing, splat, splat-trigger, startup (OGG and MP3) | See section 9 | spacedriveapp/spacedrive-interface:packages/assets/sounds/index.ts@5bb883a |
| `videos/` | Fda.mp4, SdIntro.mp4, SdMobIntro.mp4 | None | no imports |


## 2. Helper API: `spacedriveapp/spacedrive-interface:packages/assets/util/index.ts@5bb883a` and `spacedriveapp/spacedrive-interface:packages/assets/util/mobile.ts@5bb883a`

`mobile.ts` is the same code with different comments. Both import every icon eagerly (`import * as icons from "../icons"`), so the whole icon set lands in the bundle (spacedriveapp/spacedrive-interface:packages/assets/util/index.ts:1@5bb883a; spacedriveapp/spacedrive-interface:packages/assets/util/mobile.ts:6@5bb883a).

| Export | Rule | Used by React | Source |
|---|---|---|---|
| `IconTypes`, `iconNames`, `IconName` | Every export name without `_` | No | spacedriveapp/spacedrive-interface:packages/assets/util/index.ts:10-21@5bb883a |
| `getIconByName(name, isDark)` | If `!isDark` append `_Light`. Returns `undefined` when no `_Light` exists (no fallback) | No | spacedriveapp/spacedrive-interface:packages/assets/util/index.ts:23-26@5bb883a |
| `getIcon(kind, isDark, extension, isDir)` | See below | Yes, 3 call sites | spacedriveapp/spacedrive-interface:packages/assets/util/index.ts:36-72@5bb883a |
| `getLayeredIcon(kind, extension)` | `LayeredIcons[kind or "Extras"][extension]`, else `Extras[extension]` | No | spacedriveapp/spacedrive-interface:packages/assets/util/index.ts:74-83@5bb883a |
| `getBeardedIcon(extension, fileName)` | `fileNames[fileName.toLowerCase()]` first, else `fileExtensions[ext.toLowerCase() without leading dot]`, else `null`. `languageIds` and the `light` block are ignored | Yes, Thumb | spacedriveapp/spacedrive-interface:packages/assets/util/index.ts:92-114@5bb883a |
| `getIcon20(kind, isDir)` | `Folder20` for dirs, else `${kind}20` or `null` | No | spacedriveapp/spacedrive-interface:packages/assets/util/index.ts:123-130@5bb883a |

`getIcon` resolution order (spacedriveapp/spacedrive-interface:packages/assets/util/index.ts:42-71@5bb883a):

```ts
if (isDir) return icons[isDark ? "Folder" : "Folder_Light"];
let document = "Document";
if (extension) extension = `${kind}_${extension.toLowerCase()}`;
if (!isDark) { document = "Document_Light"; if (extension) extension += "_Light"; }
const lightKind = kind + "_Light";
return icons[
  extension && extension in icons ? extension
  : !isDark && lightKind in icons ? lightKind
  : kind in icons ? kind
  : document ];
```

Consequences a port must keep: the override key is `<Kind>_<ext>` with the kind exactly as passed (first letter upper case, rest as stored) and the extension lower-cased; in light mode an override without a `_Light` file (srt, xmp, memory, txt) is skipped and the plain kind's light art is used; a `kind` that matches no export falls to `Document`. The lookup is against export names, so a kind containing `-` can never match (exports drop hyphens).


## 3. Surface: file-kind icons in the explorer (`Thumb`)

Every file tile, row, column cell, inspector header, Quick Preview fallback, drag overlay and pinned sidebar item draws a file through `Thumb` (spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/Thumb.tsx:21-192@5bb883a). Views and thumbnails themselves are the explorer pages ([explorer.md](explorer.md)); this section covers only the icon that shows before or instead of a thumbnail.

### Looks

- The icon is an `<img>` with `object-contain`, `width = height = size * iconScale` px, capped at 100% of the box, centered in a `size x size` box (spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/Thumb.tsx:29, 118-151@5bb883a). Defaults: `size = 100`, `iconScale = 1` (spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/Thumb.tsx:23-26@5bb883a).
- The icon is always the plain (dark-bodied) art. `isDark` is hard-coded `true` (spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/Thumb.tsx:84-89@5bb883a, comment "Dark theme" at 86). The light theme shows the same dark navy document, archive and device art; folders are blue in both.
- When a thumbnail loads, the icon fades to `opacity-0` (`transition-opacity`, Tailwind default 150 ms) and the thumbnail fades in over it (spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/Thumb.tsx:139-143, 155-163@5bb883a). On thumbnail error the icon stays.
- Extension badge ("bearded" SVG): shown only for `kind === "File"`, when the resolved icon is the generic `Document.webp`, and the content kind is `code`, `document` or `config` (spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/Thumb.tsx:107-113@5bb883a). Below a 60 px box the Document art is hidden and the badge is drawn alone at the full icon size; at 60 px and above it is drawn at 40% of the icon size, centered horizontally, center at 55% of the box height (spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/Thumb.tsx:101-104, 135, 174-183@5bb883a).

```ts
const smallIconThreshold = 60;
const isSmallIcon = size < smallIconThreshold;
const badgeSize = isSmallIcon ? iconSize : iconSize * 0.4;
```

Icon sizes per surface (the `size` passed to `Thumb`; icon = size x iconScale):

| Surface | size | iconScale | Source |
|---|---|---|---|
| Grid card | `max(gridSize * 0.6, 60)`; default gridSize 120 gives 72 | 1 | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/GridView/FileCard.tsx:168,243@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/context.tsx:269@5bb883a |
| List row | 20 | 1 | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/TableRow.tsx:249@5bb883a |
| Column row | 20, children forced to 3 px radius | 1 | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ColumnView/ColumnItem.tsx:63-64@5bb883a |
| Media tile | tile size, square crop | 0.5 | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/MediaViewItem.tsx:73-80@5bb883a |
| Size view bubble overlay | bubble size | 0.7 | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:289-295@5bb883a |
| Knowledge view kind tile | 120 | 0.5 | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/KnowledgeView.tsx:346-351@5bb883a |
| Sidebar pinned item with a resolved file | 16 | 1 | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:128-129@5bb883a |
| Inspector header | 200 | 0.6 | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/FileInspector.tsx:587-592@5bb883a |
| Inspector Instances rows | 20 | 1 | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/FileInspector.tsx:1251@5bb883a |
| Multi-file inspector stack | 240 (one) or 180 (several) | 1 | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/MultiFileInspector.tsx:111-113@5bb883a |
| Quick Preview fallbacks | 256, 800, 200, 120, 200, 200, 200 | 1 | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/ContentRenderer.tsx:318,366,394,410,434,460,480@5bb883a |
| Quick Preview mesh fallback | 200 | 1 | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/MeshViewer.tsx:1040@5bb883a |
| Directory preview grid | `max(gridSize * 0.6, 60)` | 1 | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/DirectoryPreview.tsx:75,93@5bb883a |
| Drag overlay | grid `max(gridSize * 0.6, 60)`, list 24 | 1 | spacedriveapp/spacedrive-interface:packages/interface/src/components/DndProvider.tsx:462-468, 485-488@5bb883a |
| File operation dialog | 80 | 1 | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/FileOperationModal.tsx:236,273@5bb883a |
| Copy job details | 32 | 0.7 | spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/components/CopyJobDetails.tsx:142-147@5bb883a |
| File stack | caller size | 1 | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/FileStack.tsx:31@5bb883a |

### Behavior

1. If the file is a virtual entity (device, volume or source shown as a file) and carries `_virtual.iconUrl`, that URL is drawn and nothing else is resolved (spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/Thumb.tsx:32-33, 82-83@5bb883a; spacedriveapp/spacedrive-interface:packages/ts-client/src/virtualFiles.ts:18-22, 156-160@5bb883a).
2. Otherwise `kind = getFileKindForIcon(file)` (spacedriveapp/spacedrive-interface:packages/ts-client/src/fileUtils.ts:26-35@5bb883a):

```ts
const contentKind = file?.content_identity?.kind ?? file?.content_kind ?? "unknown";
const fileKind = contentKind && contentKind !== "unknown" ? contentKind
  : file?.kind === "File" ? file.extension || "File"
  : file?.kind || "File";
return fileKind.charAt(0).toUpperCase() + fileKind.slice(1);
```

3. `getIcon(kind, true, file.extension, file.kind === "Directory")` (spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/Thumb.tsx:84-89@5bb883a). Directories always get `Folder.webp`; nothing distinguishes packages, bundles, mount points, hidden folders or symlinked folders.
4. The badge name comes from `getBeardedIcon(file.extension, file.name)` and its URL from `beardedIconUrls[name]` (spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/Thumb.tsx:96-99@5bb883a). For files the daemon sends `name` as the stem without the extension (core/src/domain/file.rs:224-236@723724b), although the type comment says "including the extension" (spacedriveapp/spacedrive-interface:packages/ts-client/src/generated/types.ts:2693-2696@5bb883a). So file-name keys like `package.json` never match; only extensionless names (`Dockerfile`, `Makefile`, `LICENSE`) can.

Full mapping, content kind to explorer icon (all `ContentKind` values from spacedriveapp/spacedrive-interface:packages/ts-client/src/generated/types.ts:1356@5bb883a):

| `content_kind` | Kind string passed | Explorer file | Extension overrides that exist | File Kinds page file | Knowledge view glyph (Phosphor) |
|---|---|---|---|---|---|
| image | Image | Image.webp | none | Image | Image |
| video | Video | Video.webp | none | Video | FilmStrip |
| audio | Audio | Audio.webp | none | Audio | MusicNote |
| document | Document | Document.webp + badge | `doc` Document_doc, `pdf` Document_pdf, `xls` Document_xls, `srt` Document_srt, `xmp` Document_xmp, `memory` Document_memory | Document | FileText |
| archive | Archive | Archive.webp | none | Archive | Folder |
| code | Code | Document.webp + badge (no `Code.webp`) | none | Text | FileText |
| text | Text | Text.webp | `txt` Text_txt | Text | FileText |
| database | Database | Database.webp | none | Database | Database |
| book | Book | Book.webp | none | Book | FileText |
| font | Font | Document.webp (only `Font-20` exists) | none | Text | FileText |
| mesh | Mesh | Mesh.webp | none | Mesh | File |
| config | Config | Document.webp + badge (only `Config-20` exists) | none | Document | FileText |
| encrypted | Encrypted | Encrypted.webp | none | Encrypted | File |
| key | Key | Key.webp | none | Key | File |
| executable | Executable | Executable.webp | none | Executable | File |
| binary | Binary | Document.webp | none | Executable | File |
| spreadsheet | Spreadsheet | Document.webp (`Document_xls` is not reached, the key would be `Spreadsheet_xls`) | none | Document | FileText |
| presentation | Presentation | Document.webp | none | Document | FileText |
| email | Email | Document.webp | none | Document | FileText |
| calendar | Calendar | Document.webp | none | Document | FileText |
| contact | Contact | Document.webp | none | Document | FileText |
| web | Web | Document.webp | none | Globe | FileText |
| shortcut | Shortcut | Document.webp (`Alias.webp` exists, unused) | none | Link | File |
| package | Package | Package.webp | none | Package | Folder |
| model_entry | Model_entry | Document.webp | none | Mesh | File |
| memory | Memory | Document.webp | none | Database | File |
| unknown, kind File | extension capitalized, or `File` | usually Document.webp (see quirk) | none | Document | File |
| entry kind Directory | (isDir) | Folder.webp | none | n/a | n/a |
| entry kind Symlink | Symlink | Document.webp (`Alias.webp` unused) | none | n/a | n/a |

Which extensions reach an override depends on the daemon's kind for that extension (core/src/filetype/definitions/*.toml): `pdf`, `doc`, `srt`, `memory` are `document`, so their overrides show; `xls` is claimed by both `document` and `spreadsheet` definitions, so it shows `Document_xls` only when the document definition wins; `xmp` has no definition, so it is `unknown` and `Document_xmp` is effectively unreachable; `docx`, `xlsx` and `pptx` have no override file and draw plain Document.

Quirk to keep or flag: for an `unknown` kind the capitalized extension is used as the kind name, so an unclassified extension that happens to equal an icon name draws that icon. Examples: `.lock` (for example `Cargo.lock`, if the daemon leaves it unknown) draws the padlock `Lock.webp`, `.node` draws `Node.webp`, `.box` draws the Box cloud logo `Box.webp`, `.image` draws `Image.webp`, `.link` draws `Link.webp`. Upper-case names like `HDD`, `PC`, `SD`, `DAV` cannot match because only the first letter is upper-cased.

### Source

| Part | Citation |
|---|---|
| Thumb component, sizes, icon and thumbnail layering | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/Thumb.tsx:21-192@5bb883a |
| Badge rules | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/Thumb.tsx:91-113, 173-184@5bb883a |
| Unused `Icon` export (24 px, same rules) | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/Thumb.tsx:194-228@5bb883a; exported at spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/File/index.ts:3@5bb883a |
| Kind string | spacedriveapp/spacedrive-interface:packages/ts-client/src/fileUtils.ts:7-35@5bb883a |
| getIcon | spacedriveapp/spacedrive-interface:packages/assets/util/index.ts:36-72@5bb883a |
| getBeardedIcon, mapping file | spacedriveapp/spacedrive-interface:packages/assets/util/index.ts:92-114@5bb883a; spacedriveapp/spacedrive-interface:packages/assets/svgs/ext/icons.json@5bb883a |
| Badge URL map | spacedriveapp/spacedrive-interface:packages/assets/svgs/ext/Extras/urls.ts:10-24@5bb883a |
| Virtual file icon override | spacedriveapp/spacedrive-interface:packages/ts-client/src/virtualFiles.ts:18-22, 29-160@5bb883a |
| Knowledge view kind glyphs | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/KnowledgeView.tsx:25-52, 329, 355-359@5bb883a |

### Wire ops

`Thumb` calls no daemon op for the icon. The icon reads `File.kind`, `File.extension`, `File.name`, `File.content_kind`, `File.content_identity.kind` from whatever listing produced the `File` (for example `query:files.directory_listing`, see [data.md](data.md). Virtual device and volume tiles come from `query:devices.list` (`{include_offline: true, include_details: false}`), `query:volumes.list` and `query:sources.list` in spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useVirtualListing.ts:60-67@5bb883a and following.

### Replicate

- **R-ICON-1** [3] Draw the plain (dark-bodied) file-kind art in both themes, as React does today.
- **R-ICON-2** [3] Directory always draws `Folder.webp`.
- **R-ICON-3** [3] Resolve the kind string as `content_identity.kind ?? content_kind`, else capitalized extension, else `File`, first letter upper case only.
- **R-ICON-4** [3] Resolve overrides as `<Kind>_<lowercased ext>` and fall back to `<Kind>` then `Document`.
- **R-ICON-5** [3] Use the mapping table above for all 27 content kinds plus Directory and Symlink.
- **R-ICON-6** [3] Badge only for File entries whose icon is generic Document and whose kind is code, document or config.
- **R-ICON-7** [3] Badge lookup: `fileNames[name.toLowerCase()]` then `fileExtensions[ext]`; ignore `languageIds`.
- **R-ICON-8** [3] Box under 60 px: hide Document, draw badge at full icon size. 60 px and up: badge at 40% of icon size, center at 50% x, 55% y.
- **R-ICON-9** [3] Icon size = size x iconScale, aspect kept, never larger than the box.
- **R-ICON-10** [3] Icon hides (opacity 0, 150 ms fade) only after the thumbnail image has loaded; it stays on thumbnail error.
- **R-ICON-11** [3] Virtual files draw their `iconUrl` instead of any kind icon.
- **R-ICON-12** [3] Per-surface sizes from the size table (grid `max(gridSize*0.6, 60)`, list and column 20, media 0.5 scale, inspector 200 x 0.6, and so on).

### Known gaps

- **G-ICON-1** Thirteen content kinds and symlinks have no art and draw Document (list above). Treat as a known gap; replicate the fallback for now.
- **G-ICON-2** `Code-20`, `Config-20`, `Font-20` and `Dotfile-20` exist only as outline glyphs, so code, config and font files have no 3D art. Known gap.
- **G-ICON-3** The light theme never uses `_Light` file art (hard-coded `isDark = true`). Visible behavior; replicate, but list as a light-theme gap.
- **G-ICON-4** The file-name half of the badge lookup rarely works because `File.name` is the stem. Bug; do not try to "fix" it silently in GPUI, keep stem semantics and list it.
- **G-ICON-5** About 201 of the 564 badge names referenced by `icons.json` have no SVG in `Extras/` (for example `access`, `arduino`, `circleci`, `config`), so `beardedIconUrls[name]` is `undefined` and no badge shows. Common extensions `ts`, `js`, `py`, `json`, `md`, `yml`, `yaml`, `sh`, `xml` have no `fileExtensions` entry at all (the theme maps them through `languageIds`, which the helper ignores), so those files get no badge. Known gap; replicate the absence.
- **G-ICON-6** Unknown extensions that collide with icon names (`.lock`, `.node`, `.box`) draw unrelated art. Bug; list, do not replicate on purpose.
- **G-ICON-7** `Document_xls` cannot show for files the daemon classifies as `spreadsheet`. Known gap.
- **G-ICON-8** `Thumb.tsx` exports an unused `Icon` component. Dead code.

### States to compare in the React app

- Grid view of `Demo Home/Documents` at default zoom (open "Demo Home" under Places, then Documents): Document, PDF, DOC, text icons and badges at 72 px.
- List view of `Code/sqlite` (view menu "List", shown as ⌘2): 20 px icons, badge-only rendering for code files under 60 px.
- Grid view of `Code/sqlite/test` (1,297 files): many `.test` and `.tcl` files, mostly Document with or without badges.
- Grid view of `Music` and `Videos` before thumbnails load and after.
- Same Documents grid with Settings > Appearance set to a light theme (shows dark art on light UI).
- Column view in `Code` (view menu "Column", shown as ⌘4): 20 px folder icons with the inline chevron.
- Inspector with a `.pdf` selected (open it with the Info button in the explorer top bar): 120 px icon (200 x 0.6).


## 4. Surface: File Kinds page and inspector sidecar icons

### Looks

- File Kinds page (`/file-kinds`): a grid `repeat(auto-fill, minmax(140px, 1fr))` with 8 px gaps; each tile is a square button, `p-4`, rounded 8 px, hover `bg-app-box/50`, with a 64x64 px icon (`w-16 h-16`, `mb-3`), a 14 px medium label (capitalized unless it is an extension kind) and a 12 px `text-ink-dull` count (spacedriveapp/spacedrive-interface:packages/interface/src/routes/file-kinds/index.tsx:123-178@5bb883a). The icon is the plain art, `getIcon(config.iconName, true, null, false)` (spacedriveapp/spacedrive-interface:packages/interface/src/routes/file-kinds/index.tsx:142-147@5bb883a). A loading state shows "Loading file kinds..." centered (spacedriveapp/spacedrive-interface:packages/interface/src/routes/file-kinds/index.tsx:86-92@5bb883a).
- Extension kinds (for example `com.spacedrive.photos:raw`) get their own tile with the parent kind's icon; no extension supplies its own icon (spacedriveapp/spacedrive-interface:packages/interface/src/routes/file-kinds/index.tsx:132-141@5bb883a; `ExtensionKindInfo` has no icon field, spacedriveapp/spacedrive-interface:packages/ts-client/src/generated/types.ts:2620-2628@5bb883a).
- Inspector Sidecars tab: each sidecar row shows a 24x24 px icon (`size-6 object-contain`) unless an image preview of the sidecar loads (spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/FileInspector.tsx:1029-1037, 1076@5bb883a). Formats `webp`, `jpg`, `jpeg`, `png` preview as images (spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/FileInspector.tsx:979@5bb883a).
- Knowledge view kind tiles: when a kind has no sample files, a 48 px Phosphor glyph, `weight="thin"`, `text-ink-faint` (spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/KnowledgeView.tsx:355-359@5bb883a); section headers use 16 px bold `text-ink-dull` glyphs (spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/KnowledgeView.tsx:300-316@5bb883a).

### Behavior

File Kinds table (spacedriveapp/spacedrive-interface:packages/interface/src/routes/file-kinds/index.tsx:22-51@5bb883a): `image` Image, `video` Video, `audio` Audio, `document` Document, `archive` Archive, `code` Text, `text` Text, `database` Database, `book` Book, `font` Text, `mesh` Mesh, `config` Document, `encrypted` Encrypted, `key` Key, `executable` Executable, `binary` Executable, `spreadsheet` Document, `presentation` Document, `email` Document, `calendar` Document, `contact` Document, `web` Globe, `shortcut` Link, `package` Package, `model_entry` Mesh, `memory` Database, `unknown` Document. Unknown kinds use the `unknown` row. Each row also carries a `color` that nothing reads.

Sidecar icon rule (spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/FileInspector.tsx:1029-1037@5bb883a):

```ts
if (sidecar.format === 'ply') return getIcon('Mesh', true);
if (['txt', 'srt', 'vtt', 'json'].includes(sidecar.format)) return getIcon('Text', true);
if (['mp4', 'mov'].includes(sidecar.format)) return getIcon('Video', true);
if (sidecar.format === 'wav') return getIcon('Audio', true);
if (PREVIEW_FORMATS.includes(sidecar.format)) return getIcon('Image', true);
return getIcon('Document', true);
```

Clicking a File Kinds tile only logs to the console (spacedriveapp/spacedrive-interface:packages/interface/src/routes/file-kinds/index.tsx:94-98@5bb883a).

### Source

| Part | Citation |
|---|---|
| Kind table | spacedriveapp/spacedrive-interface:packages/interface/src/routes/file-kinds/index.tsx:19-51@5bb883a |
| Tile render | spacedriveapp/spacedrive-interface:packages/interface/src/routes/file-kinds/index.tsx:132-178@5bb883a |
| Sidecar icon | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/FileInspector.tsx:979, 1029-1037, 1076@5bb883a |
| Knowledge view glyph table | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/KnowledgeView.tsx:25-52@5bb883a |

### Wire ops

| Wire method | Input | Output fields read | Hook and call site |
|---|---|---|---|
| `query:files.content_kind_stats` | `ContentKindStatsInput = Record<string, never>` (`{}`) | `stats[].kind`, `stats[].name`, `stats[].file_count`, `total_files` | `useNormalizedQuery`, resourceType `content_kind`, spacedriveapp/spacedrive-interface:packages/interface/src/routes/file-kinds/index.tsx:72-79@5bb883a |
| `query:extensions.list` | `ListExtensionsInput = {}` | `extensions[].kinds[].id`, `display_name` (labels only) | `useCoreQuery` with `staleTime: 30_000`, spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useExtensionKinds.ts:13-19@5bb883a, used at spacedriveapp/spacedrive-interface:packages/interface/src/routes/file-kinds/index.tsx:70@5bb883a |

Wire strings are from spacedriveapp/spacedrive-interface:packages/ts-client/src/generated/types.ts:9680@5bb883a and 9737.

### Replicate

- **R-ICON-13** [4] File Kinds tile: 64 px plain icon from the File Kinds table, not the explorer table.
- **R-ICON-14** [4] Extension kind tiles reuse their parent kind's icon.
- **R-ICON-15** [4] Sidecar rows: 24 px icon by format per the rule above, replaced by the preview image for webp/jpg/jpeg/png when it loads.
- **R-ICON-16** [4] Knowledge view empty kind tile: 48 px thin Phosphor glyph from its own table.

### Known gaps

- **G-ICON-9** Three different kind-to-icon tables exist (explorer `getIcon`, File Kinds page, Knowledge view Phosphor). They disagree for code, font, binary, web, shortcut, model_entry, memory, archive and package. Known gap; replicate each surface as it is.
- **G-ICON-10** The `color` field of the File Kinds table is unused. Dead data.
- **G-ICON-11** Tile click does nothing (console log only). Dead control; list, do not invent navigation.

### States to compare in the React app

- `/file-kinds` in dark theme and in light theme.
- Inspector Sidecars tab for a video in `Videos` after thumbnails exist (select a video, open the inspector, pick the Sidecars tab).


## 5. Surface: device icons

### Looks

Device art is plain 3D WebP. Sizes where it appears:

| Where | Size | Extra styling | Source |
|---|---|---|---|
| Explorer path bar, leading device button | 20 px (`size-5`) | opacity 60%, 100% on hover when the device is known | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:868-891@5bb883a |
| Virtual path bar (devices views) | 20 px | opacity 60% | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/VirtualPathBar.tsx:30-52@5bb883a |
| `/explorer?view=devices` tiles | Thumb size of the view | as Thumb | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useVirtualListing.ts:73-77@5bb883a |
| Overview device panel header | 32 px (`size-8`) | opacity 80%; Phosphor `HardDrive` 32 px duotone `text-ink` when no device | spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/DevicePanel.tsx:340, 373-383@5bb883a |
| Overview hero stat "Connected Devices" | 40 px | opacity 80%, always `Mobile.webp` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/HeroStats.tsx:163-171@5bb883a |
| Inspector Instances, device header | 16 px (`size-4`) | none | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/FileInspector.tsx:1192-1196@5bb883a |
| Sidebar Places, replica source | 18 px | theme-aware, see section 6 | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/sourceIcon.ts:45-60@5bb883a |

### Behavior

`getDeviceIcon(device)` in ts-client, used by the path bar, virtual listing, overview and inspector (spacedriveapp/spacedrive-interface:packages/ts-client/src/deviceIcons.ts:22-110@5bb883a). Rules in order:

| Test on `hardware_model` (lower-cased) | Icon |
|---|---|
| matches `/mac1[34],(1\|2\|8\|13\|14)/` (Mac Studio, Mac Pro) | SilverBox.webp |
| matches `/mac1[45],(3\|12\|13)/` (Mac mini) | MiniSilverBox.webp |
| contains `ipad`, `tablet` or `surface` | Tablet.webp |
| contains `iphone`, `mobile` or `phone` | Mobile-Android.webp if `os` is android, else Mobile.webp |
| contains `macbook`, `laptop` or `notebook` | Laptop.webp |
| contains `imac`, `desktop` or `pc` | PC.webp |
| no match, then by `os` lower-cased: `ios` | Tablet.webp |
| `android` | Mobile-Android.webp |
| `macos` | Laptop.webp |
| `windows` | PC.webp |
| `linux` | Server.webp if `name` contains "server", else PC.webp |
| anything else | Laptop.webp |

`getDeviceIconBySlug` returns Laptop.webp when the slug is unknown (spacedriveapp/spacedrive-interface:packages/ts-client/src/deviceIcons.ts:115-120@5bb883a). The path bar also falls back to Laptop.webp for unknown devices and for cloud paths (spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:720-735@5bb883a). The virtual path bar uses Laptop.webp for "All Devices" (spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/VirtualPathBar.tsx:30-35@5bb883a).

`sourceIcon` uses a different rule for replicas: `form_factor` Laptop gives Laptop, Desktop gives PC (no light variant), Mobile gives Mobile-Android on Android else Mobile, Tablet gives Tablet, anything else or unknown owner gives Server (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/sourceIcon.ts:45-60@5bb883a).

A third `getDeviceIcon(os, model)` in spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/utils.ts:34-50@5bb883a maps ios/android to Mobile, windows to PC, "server" to Server, else Laptop. Nothing imports it.

### Source

| Part | Citation |
|---|---|
| ts-client rule | spacedriveapp/spacedrive-interface:packages/ts-client/src/deviceIcons.ts:22-120@5bb883a |
| Re-export used by the UI | spacedriveapp/spacedrive-interface:packages/interface/src/contexts/SpacedriveContext.tsx:29@5bb883a |
| Path bar | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:720-735, 868-891@5bb883a |
| Virtual path bar | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/VirtualPathBar.tsx:30-52@5bb883a |
| Virtual listing | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useVirtualListing.ts:73-77@5bb883a |
| Overview | spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/DevicePanel.tsx:340, 373-383@5bb883a |
| Inspector | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/FileInspector.tsx:1192-1196@5bb883a |
| Dead helper | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/utils.ts:34-50@5bb883a |

### Wire ops

| Wire method | Input | Output fields read | Call site |
|---|---|---|---|
| `query:devices.list` | `{include_offline: true, include_details: false, show_paired: true}` | `Device.hardware_model`, `Device.os` (`"MacOS" \| "Windows" \| "Linux" \| "IOs" \| "Android" \| "Other"`), `Device.name`, `Device.slug`, `Device.form_factor` | `useNormalizedQuery`, resourceType `device`: spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/DevicePanel.tsx:86-96@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:228-245@5bb883a. Without `show_paired`: spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useVirtualListing.ts:60-67@5bb883a |

Types: spacedriveapp/spacedrive-interface:packages/ts-client/src/generated/types.ts:1877@5bb883a (`Device`), 2016 (`DeviceFormFactor`), 5660 (`OperatingSystem`). `deviceIcons.ts` types its argument as `LibraryDeviceInfo`, which no longer exists in the generated types; the file is `@ts-nocheck` (spacedriveapp/spacedrive-interface:packages/ts-client/src/deviceIcons.ts:1-2@5bb883a).

### Replicate

- **R-ICON-17** [5] Device art via the ts-client rule table for path bar, virtual views, overview and inspector.
- **R-ICON-18** [5] Replica sources in the sidebar via the `form_factor` rule, with theme variants (section 6).
- **R-ICON-19** [5] Sizes: path bar 20 px at 60% opacity, overview 32 px at 80%, inspector instances 16 px.
- **R-ICON-20** [5] Unknown device or cloud path in the path bar: Laptop.webp.

### Known gaps

- **G-ICON-12** Two live device rules disagree (a Linux desktop with `form_factor: Desktop` named "server" draws Server in one and PC in the other; iOS without a model draws Tablet in one). Known gap; replicate per surface.
- **G-ICON-13** `PC.webp`, `Mobile-Android.webp`, `MiniSilverBox.webp` are 192x192, half the resolution of the rest; at 32 to 40 px on a 2x screen they are sharp enough, but they are the only device art with no `_Light` variant.
- **G-ICON-14** "Connected Devices" stat always shows a phone. Cosmetic; replicate.
- **G-ICON-15** Dead `getDeviceIcon` in `spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/utils.ts@5bb883a`. Do not port.

### States to compare in the React app

- Explorer in any Demo Home folder, path bar device icon at the left (default and hover).
- `/explorer?view=devices` (All Devices virtual view).
- Overview (`/`) device panel and hero stats.
- Inspector Instances tab for a file (select a file, open the inspector, Instances tab).


## 6. Surface: volumes, drives, sources, cloud providers and adapters

### Looks

| Where | Art | Size | Theme switch | Source |
|---|---|---|---|---|
| Sidebar Places, each source | `sourceIcon(...)` | 18 px (`size-[18px] max-w-none`, overflowing the 16 px icon slot) | yes, pale `_Light` in dark themes | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:496-509@5bb883a |
| Explorer device virtual view, sources and volumes | Folder.webp for sources, ts-client `getVolumeIcon` for volumes | Thumb size | no | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useVirtualListing.ts:102-117@5bb883a |
| Overview volume bars | overview `getVolumeIcon` | 40 px, opacity 80% | no | spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/VolumeBar.tsx:192, 211-215@5bb883a |
| Path bar place popover: folder header | Folder.webp | 40 px | no | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:366@5bb883a |
| Path bar place popover: source row | Database.webp | 40 px, `object-contain` | no | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:382-385@5bb883a |
| Path bar place popover: drive row | HDD.webp | 40 px, `object-contain` | no | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:458-461@5bb883a |
| Add to Library picker categories | Local Folder Folder.webp, Cloud Storage Drive.webp, Network Protocol Server.webp, External Drive HDD.webp | 48 px | no | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/AddToLibraryPicker.tsx:28-53, 73@5bb883a |
| Add to Library folder list rows | Folder.webp | 28 px | no | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/AddToLibraryPicker.tsx:185@5bb883a |
| Add to Library drive list rows | HDD.webp for every volume | 32 px | no | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/AddToLibraryPicker.tsx:230@5bb883a |
| Add to Library dialog header | pick: Phosphor Books 20 fill; folder: Folder.webp 20 px; drive: Phosphor HardDrive 20 fill; network: Server.webp 20 px; cloud: Phosphor CloudArrowUp 20 fill; provider: provider art 20 px; setup: HDD.webp or Folder.webp 20 px | 20 px | no | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/AddToLibraryModal.tsx:178-227, 320, 464-470@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/CloudStorageSteps.tsx:50@5bb883a |
| Add to Library include card | HDD.webp or Folder.webp | 36 px | no | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/AddToLibraryModal.tsx:646-650@5bb883a |
| Cloud provider grid | provider art | 40 px | no | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/CloudStorageSteps.tsx:36-47, 70@5bb883a |
| Sources page, drive and replica cards | Phosphor HardDrive (not WebP) in a 36 px rounded tile `bg-app-selected/40` | 20 px bold, `text-ink-dull`, `text-ink-faint` when unavailable | n/a | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/DriveSourceCard.tsx:65-75@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/ReplicaSourceCard.tsx:61@5bb883a |
| Sources page, adapter source cards and Adapters page | adapter-supplied SVG (`icon_svg`) or a text fallback chip | sm 20 px pad 2 px; md 32 px pad 6 px; lg 40 px pad 8 px; rounded 8 px | n/a | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/SourceTypeIcon.tsx:7-45@5bb883a |

Adapter fallback chip: `bg-accent/10 text-accent`, mono 10 px medium upper case, text from `{email: "mail", file: "doc", note: "note", bookmark: "link", history: "time", markdown: "md", session: "term"}` else the first four letters of the data type (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/SourceTypeIcon.tsx:13-21, 37-44@5bb883a).

### Behavior

`sourceIcon(source, lightTheme, owner)` (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/sourceIcon.ts:34-73@5bb883a). `pick(dark, pale)` returns the plain file in the light theme and the `_Light` file otherwise. Light theme means `<html>` has class `vanilla-theme` (spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useTheme.ts:49-53@5bb883a).

| Condition, first match wins | Light theme | Dark themes |
|---|---|---|
| `data_type !== 'filesystem'` (adapter source) | Database.webp | Database_Light.webp |
| replica (`device_id` set), owner Laptop | Laptop.webp | Laptop_Light.webp |
| replica, owner Desktop | PC.webp | PC.webp |
| replica, owner Mobile on Android | Mobile-Android.webp | Mobile-Android.webp |
| replica, owner Mobile otherwise | Mobile.webp | Mobile_Light.webp |
| replica, owner Tablet | Tablet.webp | Tablet_Light.webp |
| replica, owner Server, Other or unknown | Server.webp | Server_Light.webp |
| `volume_type` External | HDD.webp | HDD_Light.webp |
| `volume_type` Network | Server.webp | Server_Light.webp |
| `volume_type` Virtual | Database.webp | Database_Light.webp |
| `volume_type` Cloud | ts-client `getVolumeIcon({mount_point: root})` (plain only) | same |
| anything else (Primary, UserData, Secondary, System, Unknown, null) | Drive.webp | Drive_Light.webp |

The `volume_type` comes from the source row, so a disk that is unplugged keeps its icon (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/sourceIcon.ts:20-30@5bb883a). Unit tests pin this table (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/sourceIcon.test.ts:18-105@5bb883a).

ts-client `getVolumeIcon(volume)` (spacedriveapp/spacedrive-interface:packages/ts-client/src/volumeIcons.ts:16-88@5bb883a): parse `^(\w+)://` from `mount_point`; if the scheme is a `CloudServiceType` use the provider map, else External or Removable give HDD.webp, else Drive.webp.

| Scheme | Icon |
|---|---|
| `s3`, `wasabi`, `spaces` | Drive-AmazonS3.webp |
| `gdrive`, `gcs` | Drive-GoogleDrive.webp |
| `dropbox` | Drive-Dropbox.webp |
| `onedrive` | Drive-OneDrive.webp |
| `azblob` | Drive-Box.webp |
| `b2` | Drive-BackBlaze.webp |
| `cloud` | Drive-PCloud.webp |

Overview `getVolumeIcon(volumeType, name)` (spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/DevicePanel.tsx:55-72@5bb883a): name contains `S3` gives Drive-AmazonS3, `Google` gives Drive-GoogleDrive, `Dropbox` gives Drive-Dropbox; then type Cloud gives Drive.webp, Network gives Server.webp, Virtual gives Database.webp; everything else, including the internal system disk, gives HDD.webp.

Cloud provider list in Add to Library (spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/CloudStorageSteps.tsx:36-47@5bb883a): Amazon S3, Cloudflare R2, MinIO, Wasabi and DO Spaces all use Drive-AmazonS3; Backblaze B2 uses Drive-BackBlaze; Google Drive and Google Cloud use Drive-GoogleDrive; Dropbox Drive-Dropbox; OneDrive Drive-OneDrive; Azure Blob Drive-Box; pCloud Drive-PCloud.

Adapter icons: `useAdapterIcons().getIcon(adapterId)` returns `AdapterInfo.icon_svg` for the adapter, or `null` while loading or when missing (spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useAdapterIcons.ts:8-23@5bb883a). `SourceTypeIcon` injects the SVG string with `dangerouslySetInnerHTML` and stretches the root `<svg>` to the box (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/SourceTypeIcon.tsx:28-34@5bb883a).

### Source

| Part | Citation |
|---|---|
| sourceIcon | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/sourceIcon.ts:1-73@5bb883a |
| Sidebar use | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:496-509@5bb883a |
| ts-client getVolumeIcon | spacedriveapp/spacedrive-interface:packages/ts-client/src/volumeIcons.ts:1-88@5bb883a |
| Overview getVolumeIcon | spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/DevicePanel.tsx:55-72@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/VolumeBar.tsx:16, 192, 211-215@5bb883a |
| Add to Library | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/AddToLibraryPicker.tsx:28-53, 73, 185, 230@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/AddToLibraryModal.tsx:178-227, 320, 464-470, 646-650@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/CloudStorageSteps.tsx:36-50, 70@5bb883a |
| Path bar popovers | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:366, 382-385, 458-461@5bb883a |
| Adapter icons | spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useAdapterIcons.ts:8-23@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/SourceTypeIcon.tsx:1-46@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/SourceCard.tsx:28-40@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/Adapters.tsx:126-130, 164-168@5bb883a |
| Phosphor drive cards | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/DriveSourceCard.tsx:65-75@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/ReplicaSourceCard.tsx:61@5bb883a |

### Wire ops

| Wire method | Input | Output fields read for icons | Call site |
|---|---|---|---|
| `query:sources.list` | `{data_type: null}` | `SourceInfo.data_type`, `volume_type`, `root`, `device_id`, `adapter_id` | `useLibraryQuery`, spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:222-225@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/DevicePanel.tsx:109-112@5bb883a |
| `query:volumes.list` | `{filter: 'All'}` (overview) | `Volume.volume_type`, `name`, `mount_point` | `useNormalizedQuery`, resourceType `volume`, spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/DevicePanel.tsx:76-83@5bb883a |
| `query:devices.list` | `{include_offline: true, include_details: false, show_paired: true}` | owner `form_factor`, `os` for replica icons | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:228-245@5bb883a |
| `query:adapters.list` | `ListAdaptersInput = {}` | `AdapterInfo.id`, `icon_svg` | `useLibraryQuery`, spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useAdapterIcons.ts:9-12@5bb883a |

Wire strings: spacedriveapp/spacedrive-interface:packages/ts-client/src/generated/types.ts:9715@5bb883a (`adapters.list`), 9731, 9768, 9789. `AdapterInfo` at spacedriveapp/spacedrive-interface:packages/ts-client/src/generated/types.ts:47@5bb883a. `CloudServiceType` at spacedriveapp/spacedrive-interface:packages/ts-client/src/generated/types.ts:1165@5bb883a. `VolumeType` (`Primary`, `UserData`, `External`, `Secondary`, `System`, `Network`, `Cloud`, `Virtual`, `Unknown`) at spacedriveapp/spacedrive-interface:packages/ts-client/src/generated/types.ts:9044@5bb883a.

### Replicate

- **R-ICON-21** [6] Sidebar source icons: `sourceIcon` table, 18 px, pale `_Light` art in dark themes and plain art in the light theme.
- **R-ICON-22** [6] Cloud sources: provider art from the scheme of `root`, plain only.
- **R-ICON-23** [6] Overview volume bars: overview `getVolumeIcon` (internal disk shows HDD), 40 px at 80% opacity.
- **R-ICON-24** [6] Device virtual view: sources draw Folder.webp, volumes use ts-client `getVolumeIcon` (internal disk shows Drive).
- **R-ICON-25** [6] Add to Library: category tiles 48 px, folder rows 28 px, drive rows HDD 32 px, header icons 20 px with the mix of WebP and Phosphor listed above, provider grid 40 px.
- **R-ICON-26** [6] Sources page drive and replica cards use Phosphor HardDrive 20 px bold, not WebP.
- **R-ICON-27** [6] Adapter icons render the daemon's `icon_svg` verbatim, else the four-letter fallback chip.

### Known gaps

- **G-ICON-16** Two `getVolumeIcon` functions disagree (internal disk is Drive in one, HDD in the other; overview matches providers by display name). Known gap; replicate per surface.
- **G-ICON-17** ts-client `getVolumeIcon` tests `"Removable"`, which is not a `VolumeType` value (spacedriveapp/spacedrive-interface:packages/ts-client/src/volumeIcons.ts:82@5bb883a; spacedriveapp/spacedrive-interface:packages/ts-client/src/generated/types.ts:9044@5bb883a). Dead branch.
- **G-ICON-18** Provider art exists for Mega, OpenStack and DAV (`Drive-Mega`, `Drive-OpenStack`, `Drive-DAV`) but no scheme maps to them; Azure Blob reuses the Box logo; R2, MinIO, Wasabi and DO Spaces reuse the S3 logo. Known gap.
- **G-ICON-19** `Drive-Box.webp` (capital B) has no light pair; the pale file is `Drive-box_Light.webp` (lower-case b). The generator exports them as `DriveBox` and `Drivebox_Light`, so a `_Light` lookup by name fails. Asset naming bug; list it.
- **G-ICON-20** Cloud sources never switch to pale art in dark themes, unlike every other sidebar source. Light-theme inconsistency.
- **G-ICON-21** The Sources page draws filesystem sources with a Phosphor glyph while the sidebar draws the same sources with WebP art. Inconsistent styling; replicate as is.
- **G-ICON-22** `SourceTypeIcon` injects adapter SVG strings as raw HTML. GPUI must render the SVG safely (no script); behavior otherwise the same.

### States to compare in the React app

- Sidebar Places with "Demo Home" in dark theme and in light theme (Settings > Appearance).
- Overview (`/`) volume bars.
- Add to Library dialog: overview top bar plus button, then each step (pick, folder, drive, cloud provider grid).
- Path bar place popover (in any Demo Home folder, click the round status button next to the path bar; it shows a Stack glyph when idle).
- `/sources` and `/sources/adapters`.


## 7. Surface: sidebar icons

The sidebar is the shell pages ([shell.md](shell.md)); this section pins only its icons. Sidebar width is 220 px (spacedriveapp/spacedrive-interface:packages/interface/src/contexts/ShellGeometryContext.tsx:4@5bb883a).

### Looks

- Row: 32 px tall, 8 px horizontal padding, 8 px gap, 14 px medium label (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/SidebarItem.tsx:84-95@5bb883a). Icon slot: a 16x16 flex box (`size-4`), opacity 70% when the row is not active and 100% on row hover; 100% when active (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/SidebarItem.tsx:96-101@5bb883a).
- A Phosphor `icon` renders at 16 px, `weight="bold"`, color inherited from the row (`text-sidebar-ink-dull` by default, `text-sidebar-ink-faint` for muted, `text-sidebar-ink` when active or hovered) (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/SidebarItem.tsx:87-92, 102-105@5bb883a).
- An `iconNode` replaces the glyph. WebP place and source art is 18 px with `max-w-none`, so it overflows the 16 px slot by 1 px on each side (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:458-466, 497-509@5bb883a). Pinned items use 16 px instead (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:128-132@5bb883a).
- Trailing status glyph for unavailable sources: 14 px bold in `text-sidebar-ink-faint`, inside a 16 px box with a tooltip on the right (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/SidebarItem.tsx:108-121@5bb883a).
- Section header caret: Phosphor CaretRight 10 px bold, rotated 90 degrees when expanded, `transition-transform` (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/SidebarSection.tsx:37-45@5bb883a).
- Spaces "New workspace" button: 20 px square, rounded, Plus 12 px bold, `text-sidebar-ink-faint`, hover `text-sidebar-ink-dull` and `bg-sidebar-box` (spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpacesSection.tsx:83-99@5bb883a).
- Tag rows: no glyph, an 8 px colored dot (`TagDot size="md"`, `size-2`), color `tag.color` or `#3B82F6` (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:563-568@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/Tags/TagDot.tsx:4-6, 21-36@5bb883a).
- Footer: two `CircleButton size="lg"` (36x36 px) with an 18 px bold glyph. Activity shows ListBullets, or CircleNotch spinning (`[&>svg]:animate-spin`) while jobs run or sync is active; variant `accent` on `/activity` and `/jobs`. An accent badge (16 px min, 10 px semibold white) shows the active job count at the top right. Settings shows GearSix (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:623-667@5bb883a; @spacedrive/primitives @spacedrive/primitives@0.2.3:src/CircleButton.tsx:25-29, 81 via @spacedrive/primitives@0.2.3:dist/index.js.map).
- Library switcher pill: Books 16 bold `text-accent`; menu items HardDrives, DeviceMobile, GearSix, Plus, Plus at 16 bold; the current library row shows Check 14 bold (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/LibrarySwitcher.tsx:47-48, 71, 96, 104-140@5bb883a).

### Behavior

Fixed rows, in order (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:387-444@5bb883a):

| Row | Glyph | Route | Shown when |
|---|---|---|---|
| Home | House | `/` | always |
| Recents | Clock | `/recents` | always |
| Photos | Images | `/sources/<photo source id>` | a source with `data_type === 'photo'` exists |
| Screenshots | Camera | `/collection/screenshots` | always |
| Videos | FilmStrip | `/videos` | always |
| Storage | HardDrives | `/sources` (also active on `/sources/adapters`, `/analyzer`) | always |
| Protection | ShieldCheck | `/redundancy` | always |
| Trash | Trash | `/trash` | always |

Other rows:

| Section | Icon | Rule | Source |
|---|---|---|---|
| Spaces | Planet (Phosphor) | every space; muted and disabled when not on this device | spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpacesSection.tsx:54-68@5bb883a |
| Places, system folders | Home.webp when `folder.name === 'Home'`, else Folder.webp, 18 px, plain art in both themes | `query:paths.system_folders` | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:450-480@5bb883a |
| Places, sources | `sourceIcon` (section 6), 18 px | sources whose route is not already a system folder; the photo source is excluded | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:322-331, 481-550@5bb883a |
| Places, source status | Plugs (offline), Eject (unmounted), Lock (locked) | when availability is not `available` | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:75-82, 517-527@5bb883a |
| Tags | TagDot 8 px | every tag | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:554-583@5bb883a |
| Extensions | PuzzlePiece | every view an extension declares | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:585-598@5bb883a |
| Pinned and custom groups | resolved file's Thumb at 16 px; else per item type: Overview House, Recents Clock, Favorites Heart, FileKinds Folders, Sources Database, Redundancy ShieldCheck, Collection Camera, Analyzer ChartPieSlice, Volume HardDrive, Tag Tag, Path Folder.webp (16 px), Source Database, anything else Folder.webp | layout items | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/layoutItemUtils.ts:90-104@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:124-155@5bb883a |

Context menu glyphs on sidebar rows are listed in the Phosphor table (section 9) under `useLayoutItemContextMenu.ts`, `useVolumeContextMenu.ts` and `SpacesSection.tsx`.

### Source

| Part | Citation |
|---|---|
| Row and icon slot | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/SidebarItem.tsx:71-123@5bb883a |
| Section caret | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/SidebarSection.tsx:25-52@5bb883a |
| Fixed rows, Places, Tags, Extensions, footer | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:387-667@5bb883a |
| Pinned item icons | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/layoutItemUtils.ts:1-104@5bb883a |
| Spaces | spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpacesSection.tsx:1-107@5bb883a |
| Library switcher | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/LibrarySwitcher.tsx:44-140@5bb883a |

### Wire ops

| Wire method | Input | Output fields read for icons | Call site |
|---|---|---|---|
| `query:paths.system_folders` | `null` | `folders[].name`, `folders[].sd_path`, `folders[].path` | `useLibraryQuery`, spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:216-219@5bb883a |
| `query:sources.list` | `{data_type: null}` | see section 6 | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:222-225@5bb883a |
| `query:devices.list` | `{include_offline: true, include_details: false, show_paired: true}` | `id`, `form_factor`, `os`, `is_current`, `slug` | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:228-245@5bb883a |
| `query:tags.search` | `{query: '', limit: null}` | `tags[].id`, `name`, `color`, `path` | `useNormalizedQuery`, resourceType `tag`, spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:248-256@5bb883a |
| `query:extensions.list` | `{}` | `extensions[].views[]` | `useCoreQuery`, `staleTime: 30_000`, spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:258-265@5bb883a |

Wire strings: spacedriveapp/spacedrive-interface:packages/ts-client/src/generated/types.ts:9759@5bb883a (`paths.system_folders`), 9768, 9731, 9787 (`tags.search`), 9680.

### Replicate

- **R-ICON-28** [7] Phosphor row glyphs at 16 px bold, slot 16 px, 70% opacity when inactive, 100% on hover or active.
- **R-ICON-29** [7] WebP place and source art at 18 px, centered in the 16 px slot and allowed to overflow.
- **R-ICON-30** [7] Home folder uses Home.webp only when the folder is named exactly `Home`; every other system folder uses Folder.webp.
- **R-ICON-31** [7] Fixed row glyphs: House, Clock, Images, Camera, FilmStrip, HardDrives, ShieldCheck, Trash; Spaces Planet; Extensions PuzzlePiece.
- **R-ICON-32** [7] Source status glyphs Plugs, Eject, Lock at 14 px bold with a tooltip.
- **R-ICON-33** [7] Section caret CaretRight 10 px bold, rotated 90 degrees when open.
- **R-ICON-34** [7] Tags draw an 8 px dot, default color `#3B82F6`.
- **R-ICON-35** [7] Footer: ListBullets or spinning CircleNotch, GearSix, both 18 px bold in 36 px circles; job count badge.
- **R-ICON-36** [7] Pinned items: Thumb 16 px when a file resolves, else the item-type glyph table, else Folder.webp 16 px.

### Known gaps

- **G-ICON-23** Pinned path items draw 16 px WebP art while Places draw 18 px. Inconsistent size; replicate.
- **G-ICON-24** System folders never switch art with the theme, while sources do. Light-theme inconsistency.
- **G-ICON-25** System folders other than Home (Desktop, Documents, Downloads, Pictures, Music, Movies) all share Folder.webp; the asset set has no per-folder art. Known gap.

### States to compare in the React app

- Full sidebar, dark theme, with "Demo Home" under Places and at least one tag (create a tag with the tag button in the explorer top bar if none exists).
- Same in light theme.
- Sidebar with a job running (start a reindex with the circular-arrow button in the path bar place popover) to show the spinning CircleNotch and badge.
- Library switcher menu open (click the library pill at the top of the sidebar).


## 8. Surface: other WebP art (overview, previews, overlays, About)

### Looks

| Where | Art | Size and style | Source |
|---|---|---|---|
| Overview hero stat: Total Storage | Devices.webp | 40 px, opacity 80% | spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/HeroStats.tsx:110-119@5bb883a |
| Files Indexed | Indexed.webp | 40 px, opacity 80% | spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/HeroStats.tsx:144-152@5bb883a |
| Connected Devices | Mobile.webp | 40 px, opacity 80% | spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/HeroStats.tsx:163-171@5bb883a |
| Library Size | Database.webp | 40 px, opacity 80% | spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/HeroStats.tsx:178-186@5bb883a |
| Sidecar Storage | Storage.webp | 40 px, opacity 80% | spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/HeroStats.tsx:200-208@5bb883a |
| Sources | Database.webp (same as Library Size) | 40 px, opacity 80% | spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/HeroStats.tsx:222-230@5bb883a |
| Tags | Tags.webp | 40 px, opacity 80% | spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/HeroStats.tsx:237-245@5bb883a |
| Hero stats scroll arrows | Phosphor CaretLeft, CaretRight in CircleButton | 18 px bold | spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/HeroStats.tsx:94-95, 257-258@5bb883a |
| Overview device panel | device art, section 5 | 32 px | spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/DevicePanel.tsx:373-383@5bb883a |
| Overview device specs | Phosphor Cpu, Memory | 14 px duotone, opacity 50% | spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/DevicePanel.tsx:424-427, 441-444@5bb883a |
| Overview empty states | Phosphor HardDrive | 48 px and 32 px, opacity 20% | spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/DevicePanel.tsx:238, 489@5bb883a |
| Quick Preview directory (empty or loading) | Folder.webp | 64 px, `mb-4`, centered | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/DirectoryPreview.tsx:36-66@5bb883a |
| Daemon disconnected overlay | FolderNoSpace.webp | 128 px (`size-32`), not selectable, not draggable | spacedriveapp/spacedrive-interface:packages/interface/src/components/overlays/DaemonDisconnectedOverlay.tsx:7, 114-120@5bb883a |
| Daemon startup overlay | images/BallBlue.webp behind an animated `Orb` | 256 px container (`w-64 h-64`), ball inset 8%, orb inset 15% | spacedriveapp/spacedrive-interface:packages/interface/src/components/overlays/DaemonStartupOverlay.tsx:2, 48-68@5bb883a |
| Settings > About | images/BallBlue.webp behind `Orb palette="blue"` | 256 px container, scale 0.8 to 1 and fade in over 0.6 s ease-out | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/AboutSettings.tsx:11-35@5bb883a |
| Content breakdown (not rendered) | Image, Document, Code-20, Video, Audio, Folder | 32 px | spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/ContentBreakdown.tsx:3-8, 26-69, 123-126@5bb883a; commented out at spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/index.tsx:71@5bb883a |

### Behavior

All overview art is the plain variant in both themes. Hero stat icons are fixed per card. No wire op picks an icon here except the device and volume rules in sections 5 and 6.

### Source

See the table above.

### Wire ops

None beyond `query:devices.list`, `query:volumes.list` and `query:sources.list` (sections 5 and 6). The hero stats read library statistics ([data.md](data.md)).

### Replicate

- **R-ICON-37** [8] Hero stat icons: Devices, Indexed, Mobile, Database, Storage, Database, Tags at 40 px, 80% opacity.
- **R-ICON-38** [8] Directory preview placeholder: Folder.webp 64 px.
- **R-ICON-39** [8] Daemon disconnected: FolderNoSpace.webp 128 px.
- **R-ICON-40** [8] Startup overlay and About page: BallBlue.webp under the orb animation in a 256 px square.

### Known gaps

- **G-ICON-26** Library Size and Sources both use Database.webp. Duplicate; replicate.
- **G-ICON-27** Total Storage uses Devices.webp and Connected Devices uses Mobile.webp, which reads backwards. Replicate as is, list it.
- **G-ICON-28** `ContentBreakdown` uses mock data and the outline `Code-20.webp` among 3D art; it is commented out. Do not port.
- **G-ICON-29** Overview art never switches for the light theme.

### States to compare in the React app

- Overview (`/`) hero stats row, dark and light.
- Stop the daemon (sd-server) to capture the disconnected overlay; reload the web page during startup to capture the startup overlay.
- Settings window > About.
- Quick Preview (Space) on a folder.


## 9. Surface: the Phosphor glyph set (all UI glyphs)

### Looks

- Library: `@phosphor-icons/react` `^2.1.0` in spacedriveapp/spacedrive-interface:packages/interface/package.json:24@5bb883a and spacedriveapp/spacedrive-interface:apps/tauri/package.json:23@5bb883a, resolved to 2.1.10 (MIT) in `node_modules/.bun/@phosphor-icons+react@2.1.10+dfc90389513bb65c`. `@spacedrive/primitives` 0.2.3 also depends on it (packages/interface/node_modules/@spacedrive/primitives/package.json).
- No `IconContext.Provider` is used anywhere, so each glyph's defaults are Phosphor's: `size = "1em"` (font size), `weight = "regular"`, `color = currentColor`.
- 143 distinct Phosphor icons are rendered by `packages/interface/src` and `apps/tauri/src`, plus `ArrowCircleDown` inside the primitives (144 names). 510 references in total. Weights in use: bold (most), regular, fill, duotone, thin. Light is never used.
- Most used: X 17 references, CircleNotch 16, FileText 15, Trash, Eye, Warning, Copy 12 each, ArrowCounterClockwise, File, Sparkle, Database, ArrowLeft 11 each.

Render size and weight set by the common consumers:

| Consumer | Glyph size and weight | Source |
|---|---|---|
| `CircleButton` (primitives) | 18 px (`size-[18px]`), bold, regardless of button size; button sm 28 px, md 32 px (default), lg 36 px | @spacedrive/primitives @spacedrive/primitives@0.2.3:src/CircleButton.tsx:25-29, 81 (sourcesContent in @spacedrive/primitives@0.2.3:dist/index.js.map) |
| `SidebarItem` | 16 px bold; status glyph 14 px bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/SidebarItem.tsx:104, 114-119@5bb883a |
| Inspector `Section` header | 16 px (`size-4`) bold `text-accent` | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/primitives/Section.tsx:15@5bb883a |
| Inspector tabs | 16 px bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/primitives/Tabs.tsx:53@5bb883a |
| Web context menu (`WebContextMenuContext`) | 16 px bold, shrink-0 | spacedriveapp/spacedrive-interface:packages/interface/src/contexts/WebContextMenuContext.tsx:159-171@5bb883a |
| Tauri context menu | no icon: native `MenuItem` gets only text, enabled and accelerator | spacedriveapp/spacedrive-interface:apps/tauri/src/contextMenu.ts:38-46@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/hooks/useContextMenu.ts:146-156@5bb883a |
| Primitives `ContextMenu.Item` (Tauri `/contextmenu` window only) | 18 px regular; check indicator bold in a 14 px box; submenu caret 12 px fill | @spacedrive/primitives @spacedrive/primitives@0.2.3:src/ContextMenu.tsx:186-195, 230-248; spacedriveapp/spacedrive-interface:apps/tauri/src/routes/ContextMenuWindow.tsx:104-133@5bb883a |
| Settings sidebar nav | 16 px bold, opacity 60% | spacedriveapp/spacedrive-interface:packages/interface/src/routes/settings/index.tsx:83@5bb883a |
| Sort menu options | 16 px bold | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/SortMenu.tsx:61@5bb883a |
| View mode menu tiles | 24 px white, fill when the mode is active, else bold | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/ViewModeMenu.tsx:115-118@5bb883a |
| Path bar StateChip | 12 px, fill when active, else regular | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:137-160@5bb883a |
| Footage job buttons | 13 px bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Footage/FootageSection.tsx:357@5bb883a |
| Job phase indicator | 16 px duotone current phase, 12 px duotone previous and next, 16 px duotone `text-ink-faint` single icon | spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/components/JobStatusIndicator.tsx:60-122@5bb883a |
| Primitives: Toast type icons | CheckCircle, WarningCircle, Info, Warning 16 px fill (green-500, red-500, yellow-500, default); close X bold | @spacedrive/primitives @spacedrive/primitives@0.2.3:src/Toast.tsx:100-140, 224 |
| Primitives: SearchBar | MagnifyingGlass 18 px bold `text-ink-faint`; clear X 12 px bold | @spacedrive/primitives @spacedrive/primitives@0.2.3:src/SearchBar.tsx:52-55, 76 |
| Primitives: SelectPill and SelectTriggerButton | CaretDown 12 px bold, 14 px bold | @spacedrive/primitives @spacedrive/primitives@0.2.3:src/SelectPill.tsx:56; @spacedrive/primitives@0.2.3:src/SelectTriggerButton.tsx:28 |
| Primitives: Checkbox, Select, DropdownMenu | Check 12 px bold; Check 16 px regular; Check 16 px bold and CaretRight 12 px fill | @spacedrive/primitives @spacedrive/primitives@0.2.3:src/Checkbox.tsx:52; @spacedrive/primitives@0.2.3:src/Select.tsx:116, 241; @spacedrive/primitives@0.2.3:src/DropdownMenu.tsx:77, 162 |
| Primitives: Dialog close, Input eye, NumberStepper, Banner, Form error | X 16 px; Eye or EyeSlash 16 px; Minus and Plus 16 px; 16 px; Warning 16 px | @spacedrive/primitives @spacedrive/primitives@0.2.3:src/Dialog.tsx:450; @spacedrive/primitives@0.2.3:src/Input.tsx:218; @spacedrive/primitives@0.2.3:src/NumberStepper.tsx:102, 141; @spacedrive/primitives@0.2.3:src/Banner.tsx:65; @spacedrive/primitives@0.2.3:src/forms/Form.tsx:106 |
| Primitives: ShinyButton | ArrowCircleDown 22 px bold default | @spacedrive/primitives @spacedrive/primitives@0.2.3:src/ShinyButton.tsx:54 |

### Behavior

- Spinners are Phosphor glyphs with Tailwind `animate-spin` (1 s linear infinite): CircleNotch in the sidebar footer and elsewhere, SpinnerGap in the path bar while indexing, ArrowsClockwise in pairing (spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:643-647@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:236-242, 344-347@5bb883a).
- Path bar status glyph: CircleDashed while loading, SpinnerGap while the place is indexing, WarningCircle when there is a warning, else Stack (spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:236-242@5bb883a).
- Path bar place button: House for a system place, else PushPin (spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:482-486@5bb883a).
- Heart in the inspector: 14 px, fill when the file is a favorite, else bold (spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/FileInspector.tsx:230@5bb883a).
- Search content hits: Image for captions, FilmStrip for transcripts and scenes, else FileText, 16 px regular (spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/SearchView/ContentHits.tsx:99-107@5bb883a).
- Daemon page status: CircleNotch spinning while loading, Check when running, Warning otherwise, 20 px fill (spacedriveapp/spacedrive-interface:packages/interface/src/routes/daemon/index.tsx:87-117@5bb883a).
- Context menu items keep their glyph in the web build; in Tauri every context menu is a native OS menu without glyphs, and the keybind display string (for example `⌘O`) is passed as the native accelerator.

### Source

The complete table follows. "Rendered as" gives size in px (Tailwind `size-N` resolved at 4 px per unit), weight, and the class when one is set; "1em" means the glyph inherits the font size. Locations are file:line of the reference; several lines in one file are comma-separated. Generated by walking the TypeScript AST of every file that imports `@phosphor-icons/react`, then checked by hand for the consumer rules above.

| Icon | Rendered as | Locations |
|---|---|---|
| ArrowClockwise | CircleButton glyph 18px bold (lg button 36px) | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:535@5bb883a |
|  | context menu item: web menu 16px bold; Tauri native menu shows no icon | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useEmptySpaceContextMenu.ts:19@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:157@5bb883a |
|  | 14px, regular, `'mr-1.5 size-3.5 ${toolsQuery.isFetching ? animate-spin : }'` | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ServicesSettings.tsx:201@5bb883a |
| ArrowCounterClockwise | 12px, regular, `mr-1 inline` | spacedriveapp/spacedrive-interface:packages/interface/src/components/Activity/ActivityFeed.tsx:153@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpaceHistorySection.tsx:124@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpaceVersioning.tsx:201@5bb883a |
|  | 10px, bold, `text-ink` | spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/components/UndoButton.tsx:28@5bb883a |
|  | 20px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/UndoModal.tsx:123@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/ContentRenderer.tsx:301@5bb883a |
|  | CircleButton glyph 18px bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/MeshViewer.tsx:824@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:1142@5bb883a |
|  | 18px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/VideoControls.tsx:262@5bb883a |
|  | 12px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/AddToLibraryModal.tsx:553@5bb883a |
|  | 14px, bold, `mr-1 size-3.5` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/trash/index.tsx:139@5bb883a |
| ArrowDown | 14px, bold, `size-3.5` | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/RenameModal.tsx:312@5bb883a |
|  | 16px, bold, `size-4` | spacedriveapp/spacedrive-interface:packages/interface/src/components/SyncMonitor/components/ActivityFeed.tsx:53@5bb883a |
|  | 10px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/VolumeBar.tsx:301@5bb883a |
| ArrowLeft | 16px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/QuickPreviewFullscreen.tsx:126@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/QuickPreviewModal.tsx:107@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/QuickPreviewOverlay.tsx:93@5bb883a |
|  | 16px, regular, `size-4` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/analyzer/index.tsx:155@5bb883a |
|  | CircleButton glyph 18px bold | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/ExplorerView.tsx:285@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/redundancy/at-risk.tsx:77@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/redundancy/compare.tsx:132@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/redundancy/duplicates.tsx:72@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/Adapters.tsx:51@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/index.tsx:64@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/SourceDetail.tsx:228@5bb883a |
| ArrowRight | 24px, bold, `size-6 text-accent` | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/FileOperationModal.tsx:267@5bb883a |
|  | 20px, bold, `size-5 flex-shrink-0 text-accent` | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/MergeFoldersModal.tsx:150@5bb883a |
|  | 16px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/QuickPreviewFullscreen.tsx:133@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/QuickPreviewModal.tsx:114@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/QuickPreviewOverlay.tsx:100@5bb883a |
|  | CircleButton glyph 18px bold | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/ExplorerView.tsx:290@5bb883a |
|  | 16px, regular, `text-ink-dull flex-shrink-0` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/redundancy/index.tsx:164@5bb883a |
| ArrowSquareOut | 16px, bold, `text-sidebar-inkDull hover:text-sidebar-ink size-4 transition-colors` | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/Inspector.tsx:115@5bb883a |
|  | context menu item: web menu 16px bold; Tauri native menu shows no icon | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:217@5bb883a |
| ArrowSquareUp | 16px, regular, `text-blue-400` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/SourceDetail.tsx:487@5bb883a |
| ArrowUp | 14px, bold, `size-3.5` | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/RenameModal.tsx:303@5bb883a |
|  | 10px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/VolumeBar.tsx:307@5bb883a |
| ArrowsClockwise | 20px, bold, `size-5 animate-spin` | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/PairingModal.tsx:256,529@5bb883a |
|  | 1em (inherits font size), regular | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/SyncSetupModal.tsx:212@5bb883a |
|  | 16px, bold, `size-4` | spacedriveapp/spacedrive-interface:packages/interface/src/components/SyncMonitor/components/ActivityFeed.tsx:51,57@5bb883a |
|  | 16px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/SyncMonitor/SyncMonitorPopover.tsx:52@5bb883a |
|  | CircleButton glyph 18px bold | spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/SourceDetail.tsx:264@5bb883a |
| ArrowsLeftRight | 16px, bold, `size-4` | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/FileOperationModal.tsx:309@5bb883a |
|  | 18px, bold, `text-ink` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/redundancy/compare.tsx:136@5bb883a |
|  | 16px, regular, `text-ink-dull flex-shrink-0` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/redundancy/compare.tsx:178@5bb883a |
| ArrowsOut | CircleButton glyph 18px bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/JobManagerPopover.tsx:72@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/SyncMonitor/SyncMonitorPopover.tsx:76@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:1137@5bb883a |
|  | 20px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/VideoControls.tsx:301@5bb883a |
| Article | 20px, fill | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/VideoControls.tsx:224@5bb883a |
| Books | 20px, fill | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/CreateLibraryModal.tsx:213,241,302@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/AddToLibraryModal.tsx:181@5bb883a |
|  | context menu item: web menu 16px bold; Tauri native menu shows no icon | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/useVolumeContextMenu.ts:44@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:331@5bb883a |
|  | 16px, bold, `text-accent` | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/LibrarySwitcher.tsx:48@5bb883a |
|  | settings nav 16px bold opacity-60 | spacedriveapp/spacedrive-interface:packages/interface/src/routes/settings/index.tsx:42@5bb883a |
| Broadcast | settings nav 16px bold opacity-60 | spacedriveapp/spacedrive-interface:packages/interface/src/routes/settings/index.tsx:44@5bb883a |
| Browsers | context menu item: web menu 16px bold; Tauri native menu shows no icon | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:204@5bb883a |
| Calendar | Inspector Section header 16px bold text-accent | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/FileInspector.tsx:633@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/MultiFileInspector.tsx:187@5bb883a |
| CalendarBlank | sort option 16px bold | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/SortMenu.tsx:26,27@5bb883a |
| Camera | SidebarItem (pinned item) 16px bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/layoutItemUtils.ts:97@5bb883a |
|  | SidebarItem 16px bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:411@5bb883a |
|  | 14px, bold, `mr-1.5 inline` | spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpaceVersioning.tsx:239@5bb883a |
|  | sort option 16px bold | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/SortMenu.tsx:28@5bb883a |
|  | view mode tile 24px white, fill when active else bold | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/ViewModeMenu.tsx:45@5bb883a |
| CaretDown | 12px, bold, `text-ink-dull` | spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/renderers/FileCopyRenderer.tsx:208@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/renderers/GenericRenderer.tsx:47@5bb883a |
|  | 12px, bold, `clsx(size-3 transition-transform, showAdvanced && rotate-180)` | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/PairingModal.tsx:336@5bb883a |
|  | 12px, regular, `size-3 flex-shrink-0 text-ink-faint` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/ListView.tsx:214@5bb883a |
|  | 12px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/SearchView/ContentHits.tsx:62@5bb883a |
| CaretLeft | CircleButton glyph 18px bold | spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/HeroStats.tsx:95@5bb883a |
| CaretRight | 10px, bold, `clsx( 'transition-transform', !collapsed && 'rotate-90' )` | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/SidebarSection.tsx:38@5bb883a |
|  | 12px, regular, `text-ink-faint shrink-0 opacity-50` | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/SourcePathBar.tsx:28@5bb883a |
|  | 12px, bold, `text-menu-faint ml-auto size-3 shrink-0` | spacedriveapp/spacedrive-interface:packages/interface/src/contexts/WebContextMenuContext.tsx:115@5bb883a |
|  | 12px, regular | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:967@5bb883a |
|  | 12px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/SearchView/ContentHits.tsx:60@5bb883a |
|  | CircleButton glyph 18px bold | spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/HeroStats.tsx:258@5bb883a |
| ChartPieSlice | SidebarItem (pinned item) 16px bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/layoutItemUtils.ts:98@5bb883a |
|  | view mode tile 24px white, fill when active else bold | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/ViewModeMenu.tsx:59@5bb883a |
|  | CircleButton glyph 18px bold | spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/index.tsx:92@5bb883a |
| Chat | KnowledgeView Section header 16px bold text-ink-dull | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/KnowledgeView.tsx:238@5bb883a |
| ChatCircle | Inspector tab 16px bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/FileInspector.tsx:115@5bb883a |
| Check | 14px, regular | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/GiveToAgentModal.tsx:355@5bb883a |
|  | 20px, bold, `size-5 text-accent` | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/PairingModal.tsx:192@5bb883a |
|  | 14px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/LibrarySwitcher.tsx:71,96@5bb883a |
|  | 20px (size-5), fill, spins while loading | spacedriveapp/spacedrive-interface:packages/interface/src/routes/daemon/index.tsx:89@5bb883a |
|  | 16px, bold, `size-4` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/SortMenu.tsx:63@5bb883a |
| CheckCircle | 14px, fill, `text-ink-dull flex-shrink-0` | spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/components/CopyJobDetails.tsx:129@5bb883a |
|  | 16px, duotone | spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/components/EmptyState.tsx:11@5bb883a |
|  | job phase icon duotone: current 16px, prev/next 12px; no-phase 16px | spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/components/JobStatusIndicator.tsx:22,29@5bb883a |
|  | 48px, fill, `size-12 text-green-500` | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/CreateLibraryModal.tsx:245@5bb883a |
|  | 48px, regular, `text-green-500` | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/SyncSetupModal.tsx:508@5bb883a |
|  | 16px, bold, `size-4` | spacedriveapp/spacedrive-interface:packages/interface/src/components/SyncMonitor/components/ActivityFeed.tsx:55@5bb883a |
|  | 20px, fill, `text-green-500` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/AddToLibraryModal.tsx:860@5bb883a |
|  | 16px, fill, `text-status-success size-4 shrink-0` | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ModelsSettings.tsx:156@5bb883a |
|  | 16px, fill, `size-4 shrink-0 text-status-success` | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ServicesSettings.tsx:67@5bb883a |
| Circle | 14px, bold, `text-ink-dull flex-shrink-0` | spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/components/CopyJobDetails.tsx:135@5bb883a |
|  | 14px, regular, `text-ink-faint flex-shrink-0` | spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/components/CopyJobDetails.tsx:137@5bb883a |
|  | 32px, duotone, `size-8 text-ink-faint mb-2` | spacedriveapp/spacedrive-interface:packages/interface/src/components/SyncMonitor/components/ActivityFeed.tsx:21@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/SyncMonitor/components/PeerList.tsx:15@5bb883a |
|  | 16px, bold, `size-4` | spacedriveapp/spacedrive-interface:packages/interface/src/components/SyncMonitor/components/ActivityFeed.tsx:63@5bb883a |
| CircleDashed | CircleButton glyph 18px bold (spins while indexing) | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:237@5bb883a |
| CircleNotch | 16px, bold, `animate-spin` | spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/JobManagerPopover.tsx:42@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/SyncMonitor/SyncMonitorPopover.tsx:46@5bb883a |
|  | 48px, bold, `size-12 text-accent animate-spin` | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/CreateLibraryModal.tsx:217@5bb883a |
|  | 14px, bold, `size-3.5 animate-spin` | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/PreflightPanel.tsx:55@5bb883a |
|  | 32px, regular, `animate-spin` | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/SyncSetupModal.tsx:236,317@5bb883a |
|  | 48px, regular, `animate-spin` | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/SyncSetupModal.tsx:489@5bb883a |
|  | 20px, bold, `size-5 animate-spin text-white` | spacedriveapp/spacedrive-interface:packages/interface/src/components/overlays/DaemonStartupOverlay.tsx:81@5bb883a |
|  | CircleButton lg glyph 18px bold, spins when active | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:631@5bb883a |
|  | 20px (size-5), fill, spins while loading | spacedriveapp/spacedrive-interface:packages/interface/src/routes/daemon/index.tsx:88@5bb883a |
|  | 16px, bold, `size-4 animate-spin` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/daemon/index.tsx:239,251@5bb883a |
|  | 12px, bold, `animate-spin` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/DeviceJobActivity.tsx:23@5bb883a |
|  | 14px, regular, `size-3.5 animate-spin` | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ModelsSettings.tsx:218@5bb883a |
|  | 14px, regular, `mr-1.5 size-3.5 animate-spin` | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ServicesSettings.tsx:98@5bb883a |
|  | 16px, regular, `size-4 animate-spin` | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ServicesSettings.tsx:211@5bb883a |
| Clock | 20px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/DndProvider.tsx:433@5bb883a |
|  | SidebarItem (pinned item) 16px bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/layoutItemUtils.ts:92@5bb883a |
|  | SidebarItem 16px bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:397@5bb883a |
| ClockCounterClockwise | Inspector tab 16px bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/FileInspector.tsx:118@5bb883a |
|  | Inspector Section header 16px bold text-accent | spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpaceHistorySection.tsx:88@5bb883a |
| ClosedCaptioning | 20px, fill | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/VideoControls.tsx:213@5bb883a |
| CloudArrowUp | 20px, fill | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/CloudStorageSteps.tsx:50@5bb883a |
| Columns | view mode tile 24px white, fill when active else bold | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/ViewModeMenu.tsx:52@5bb883a |
| Copy | context menu item: web menu 16px bold; Tauri native menu shows no icon | spacedriveapp/spacedrive-interface:apps/tauri/src/components/DragDemo.tsx:21@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useEmptySpaceContextMenu.ts:58@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:448,492,567@5bb883a |
|  | 16px, bold, `size-4` | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/FileOperationModal.tsx:302@5bb883a |
|  | 14px, regular | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/GiveToAgentModal.tsx:355@5bb883a |
|  | 16px, bold, `size-4 text-ink-dull` | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/PairingModal.tsx:286@5bb883a |
|  | 12px, bold, `size-3 text-ink-dull` | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/PairingModal.tsx:306,359,374@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/overlays/DaemonDisconnectedOverlay.tsx:29@5bb883a |
| Cpu | 14px, duotone, `size-3.5 opacity-50` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/DevicePanel.tsx:424@5bb883a |
| Cube | CircleButton glyph 18px bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/ContentRenderer.tsx:208,269@5bb883a |
|  | settings nav 16px bold opacity-60 | spacedriveapp/spacedrive-interface:packages/interface/src/routes/settings/index.tsx:45@5bb883a |
| Database | job icon 16px duotone text-ink-faint | spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/components/JobStatusIndicator.tsx:57@5bb883a |
|  | SidebarItem (pinned item) 16px bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/layoutItemUtils.ts:95,102@5bb883a |
|  | context menu item: web menu 16px bold; Tauri native menu shows no icon | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/useLayoutItemContextMenu.ts:63@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/useVolumeContextMenu.ts:68@5bb883a |
|  | 14px, regular, `text-ink-faint shrink-0` | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/SourcePathBar.tsx:19@5bb883a |
|  | PathBar StateChip 12px, fill when active else regular | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:402@5bb883a |
|  | CircleButton glyph 18px bold (lg button 36px) | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:577@5bb883a |
|  | KnowledgeView kind tile 48px thin text-ink-faint | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/KnowledgeView.tsx:33@5bb883a |
|  | KnowledgeView Section header 16px bold text-ink-dull | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/KnowledgeView.tsx:255@5bb883a |
|  | 20px, bold, `size-5 text-accent` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/KnowledgeView.tsx:415@5bb883a |
| Desktop | 15px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Activity/ActivityFeed.tsx:80@5bb883a |
| DeviceMobile | 24px, bold, `size-6 text-accent` | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/PairingModal.tsx:122@5bb883a |
|  | 48px, regular, `text-ink-faint` | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/SyncSetupModal.tsx:244,326@5bb883a |
|  | 20px, regular | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/SyncSetupModal.tsx:270@5bb883a |
|  | 16px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/LibrarySwitcher.tsx:115@5bb883a |
| DiscordLogo | CircleButton glyph 18px bold | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/AboutSettings.tsx:95@5bb883a |
| DotsThree | Inspector tab 16px bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/FileInspector.tsx:120@5bb883a |
|  | Inspector Section header 16px bold text-accent | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/FileInspector.tsx:1540@5bb883a |
|  | CircleButton glyph 18px bold | spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/VolumeBar.tsx:319@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/SourceDetail.tsx:470@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/TopBar/OverflowMenu.tsx:20@5bb883a |
| Eject | SidebarItem status 14px bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:80@5bb883a |
| EjectSimple | context menu item: web menu 16px bold; Tauri native menu shows no icon | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/useVolumeContextMenu.ts:107@5bb883a |
| Export | FootageButton 13px bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Footage/FootageSection.tsx:132@5bb883a |
|  | context menu item: web menu 16px bold; Tauri native menu shows no icon | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:364@5bb883a |
| Eye | context menu item: web menu 16px bold; Tauri native menu shows no icon | spacedriveapp/spacedrive-interface:apps/tauri/src/components/DragDemo.tsx:28@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:177@5bb883a |
|  | 14px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/FileInspector.tsx:214@5bb883a |
|  | 16px, bold, `mr-1.5 size-4` | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/DeleteModal.tsx:202@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/FileOperationModal.tsx:387@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/MergeFoldersModal.tsx:225@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/RearrangeModal.tsx:339@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/RenameModal.tsx:262@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/UndoModal.tsx:170@5bb883a |
|  | PathBar StateChip 12px, fill when active else regular | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:396@5bb883a |
|  | 22px, regular, `text-ink-dull shrink-0` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:441@5bb883a |
|  | 16px, fill, `size-4 flex-shrink-0 text-accent` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PlanPreviewBanner.tsx:33@5bb883a |
| EyeSlash | context menu item: web menu 16px bold; Tauri native menu shows no icon | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/useVolumeContextMenu.ts:52@5bb883a |
|  | 14px, bold, `text-ink-faint/50` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/VolumeBar.tsx:224@5bb883a |
| File | Thumbnail primitive (unused) thin 32/48/64px | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/primitives/Thumbnail.tsx:13,21@5bb883a |
|  | KnowledgeView kind tile 48px thin text-ink-faint | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/KnowledgeView.tsx:36,38,39,40,41,48,50,51,52@5bb883a |
| FileArchive | 20px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/ArchiveModal.tsx:241@5bb883a |
|  | context menu item: web menu 16px bold; Tauri native menu shows no icon | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:702@5bb883a |
| FileCode | Thumbnail primitive (unused) thin 32/48/64px | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/primitives/Thumbnail.tsx:19@5bb883a |
| FileText | Thumbnail primitive (unused) thin 32/48/64px | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/primitives/Thumbnail.tsx:20@5bb883a |
|  | sort option 16px bold | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/SortMenu.tsx:30@5bb883a |
|  | KnowledgeView kind tile 48px thin text-ink-faint | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/KnowledgeView.tsx:29,31,32,34,35,37,42,43,44,45,46,47@5bb883a |
|  | 16px regular text-ink-dull | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/SearchView/ContentHits.tsx:102@5bb883a |
| FileZip | 20px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/ArchiveModal.tsx:109@5bb883a |
|  | context menu item: web menu 16px bold; Tauri native menu shows no icon | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:686@5bb883a |
| Files | Inspector Section header 16px bold text-accent | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/MultiFileInspector.tsx:137@5bb883a |
|  | job phase icon duotone: current 16px, prev/next 12px; no-phase 16px | spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/components/JobStatusIndicator.tsx:20@5bb883a |
|  | job icon 16px duotone text-ink-faint | spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/components/JobStatusIndicator.tsx:52@5bb883a |
|  | 20px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/FileOperationModal.tsx:221@5bb883a |
|  | size-20, fill, `size-20 text-ink-dull` | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/FileOperationModal.tsx:255@5bb883a |
| FilmReel | Inspector Section header 16px bold text-accent | spacedriveapp/spacedrive-interface:packages/interface/src/components/Footage/FootageSection.tsx:90@5bb883a |
|  | context menu item: web menu 16px bold; Tauri native menu shows no icon | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:352@5bb883a |
| FilmSlate | FootageButton 13px bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Footage/useFootage.ts:24@5bb883a |
| FilmStrip | FootageButton 13px bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Footage/useFootage.ts:25@5bb883a |
|  | 10px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Footage/VideoBadges.tsx:42@5bb883a |
|  | Thumbnail primitive (unused) thin 32/48/64px | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/primitives/Thumbnail.tsx:17@5bb883a |
|  | SidebarItem 16px bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:417@5bb883a |
|  | KnowledgeView kind tile 48px thin text-ink-faint | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/KnowledgeView.tsx:27@5bb883a |
|  | 16px regular text-ink-dull | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/SearchView/ContentHits.tsx:101@5bb883a |
|  | 18px, bold, `text-ink-dull` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/videos/index.tsx:63@5bb883a |
| Fingerprint | Inspector Section header 16px bold text-accent | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/FileInspector.tsx:1489@5bb883a |
| Folder | Inspector Section header 16px bold text-accent | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/MultiFileInspector.tsx:144@5bb883a |
|  | KnowledgeView kind tile 48px thin text-ink-faint | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/KnowledgeView.tsx:30,49@5bb883a |
|  | KnowledgeView Section header 16px bold text-ink-dull | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/KnowledgeView.tsx:169@5bb883a |
| FolderOpen | job icon 16px duotone text-ink-faint | spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/components/JobStatusIndicator.tsx:55@5bb883a |
|  | 16px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/CreateLibraryModal.tsx:348@5bb883a |
|  | size-20, fill, `size-20 text-accent` | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/FileOperationModal.tsx:283@5bb883a |
|  | 16px, fill, `size-4 flex-shrink-0 text-accent` | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/MergeFoldersModal.tsx:154@5bb883a |
|  | context menu item: web menu 16px bold; Tauri native menu shows no icon | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/useLayoutItemContextMenu.ts:47@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpacesSection.tsx:32@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:188@5bb883a |
|  | 24px, fill, `text-accent` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/AddToLibraryPicker.tsx:129@5bb883a |
|  | CircleButton glyph 18px bold | spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/Adapters.tsx:86@5bb883a |
| FolderPlus | context menu item: web menu 16px bold; Tauri native menu shows no icon | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useEmptySpaceContextMenu.ts:39@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:400,419@5bb883a |
| FolderSimple | 20px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/RearrangeModal.tsx:247@5bb883a |
|  | context menu item: web menu 16px bold; Tauri native menu shows no icon | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:672@5bb883a |
| FolderSimplePlus | 16px, bold, `size-4` | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/FileOperationModal.tsx:317@5bb883a |
|  | 20px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/MergeFoldersModal.tsx:132@5bb883a |
|  | context menu item: web menu 16px bold; Tauri native menu shows no icon | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:542@5bb883a |
| Folders | 20px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/DndProvider.tsx:439@5bb883a |
|  | SidebarItem (pinned item) 16px bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/layoutItemUtils.ts:94@5bb883a |
| FunnelSimple | CircleButton glyph 18px bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/JobManagerPopover.tsx:79@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/JobsScreen/index.tsx:70@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/SyncMonitor/SyncMonitorPopover.tsx:82@5bb883a |
| Gauge | context menu item: web menu 16px bold; Tauri native menu shows no icon | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/useVolumeContextMenu.ts:86@5bb883a |
| Gear | 20px, fill | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/VideoControls.tsx:232@5bb883a |
|  | settings nav 16px bold opacity-60 | spacedriveapp/spacedrive-interface:packages/interface/src/routes/settings/index.tsx:40@5bb883a |
| GearSix | CircleButton glyph 18px bold (lg button 36px) | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:662@5bb883a |
|  | 16px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/LibrarySwitcher.tsx:122@5bb883a |
|  | context menu item: web menu 16px bold; Tauri native menu shows no icon | spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpacesSection.tsx:50@5bb883a |
| GithubLogo | CircleButton glyph 18px bold | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/AboutSettings.tsx:86@5bb883a |
| GlobeHemisphereWest | CircleButton glyph 18px bold | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/AboutSettings.tsx:77@5bb883a |
| GridFour | view mode tile 24px white, fill when active else bold | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/ViewModeMenu.tsx:31@5bb883a |
| HardDrive | Inspector Section header 16px bold text-accent | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/FileInspector.tsx:822@5bb883a |
|  | SidebarItem (pinned item) 16px bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/layoutItemUtils.ts:99@5bb883a |
|  | 20px, bold, ` availability === available ? text-ink-dull : text-ink-faint ` | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/DriveSourceCard.tsx:66@5bb883a |
|  | 20px, bold, ` availability === 'available' ? 'text-ink-dull' : 'text-ink-faint' ` | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/ReplicaSourceCard.tsx:61@5bb883a |
|  | 40px, regular, `text-ink-faint/40 size-10` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/analyzer/index.tsx:101@5bb883a |
|  | 20px, fill | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/AddToLibraryModal.tsx:200@5bb883a |
|  | CircleButton glyph 18px bold (lg button 36px) | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:606@5bb883a |
|  | 48px, regular, `mx-auto mb-3 size-12 opacity-20` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/DevicePanel.tsx:238@5bb883a |
|  | 32px, duotone, `text-ink size-8 flex-shrink-0` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/DevicePanel.tsx:380@5bb883a |
|  | 32px, regular, `mx-auto mb-2 size-8 opacity-20` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/DevicePanel.tsx:489@5bb883a |
| HardDrives | SidebarItem 16px bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:423@5bb883a |
|  | 16px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/LibrarySwitcher.tsx:108@5bb883a |
| Hash | Inspector Section header 16px bold text-accent | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/FileInspector.tsx:1521@5bb883a |
| Heart | 20px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/DndProvider.tsx:436@5bb883a |
|  | 14px, isFavorite ? 'fill' : 'bold' | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/FileInspector.tsx:230@5bb883a |
|  | SidebarItem (pinned item) 16px bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/layoutItemUtils.ts:93@5bb883a |
| House | 20px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/DndProvider.tsx:430@5bb883a |
|  | SidebarItem (pinned item) 16px bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/layoutItemUtils.ts:91@5bb883a |
|  | SidebarItem 16px bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:391@5bb883a |
|  | CircleButton lg glyph 18px bold | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:484@5bb883a |
| Image | Thumbnail primitive (unused) thin 32/48/64px | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/primitives/Thumbnail.tsx:16@5bb883a |
|  | Inspector tab 16px bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/FileInspector.tsx:112@5bb883a |
|  | 12px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/FileInspector.tsx:442@5bb883a |
|  | Inspector Section header 16px bold text-accent | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/FileInspector.tsx:667,725,769@5bb883a |
|  | job phase icon duotone: current 16px, prev/next 12px; no-phase 16px | spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/components/JobStatusIndicator.tsx:28@5bb883a |
|  | job icon 16px duotone text-ink-faint | spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/components/JobStatusIndicator.tsx:49@5bb883a |
|  | KnowledgeView kind tile 48px thin text-ink-faint | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/KnowledgeView.tsx:26@5bb883a |
|  | 16px regular text-ink-dull | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/SearchView/ContentHits.tsx:99@5bb883a |
| Images | SidebarItem 16px bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:404@5bb883a |
| Info | Inspector tab 16px bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/FileInspector.tsx:111@5bb883a |
|  | Inspector Section header 16px bold text-accent | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/FileInspector.tsx:622@5bb883a |
|  | 16px fill | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/PreflightPanel.tsx:102@5bb883a |
|  | CircleButton glyph 18px bold (lg button 36px) | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:624@5bb883a |
|  | CircleButton glyph 18px bold | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/ExplorerView.tsx:407@5bb883a |
|  | settings nav 16px bold opacity-60 | spacedriveapp/spacedrive-interface:packages/interface/src/routes/settings/index.tsx:49@5bb883a |
| Lightning | 16px, fill, `size-4 text-yellow-500` | spacedriveapp/spacedrive-interface:packages/interface/src/components/SyncMonitor/components/PeerList.tsx:56@5bb883a |
| LinkSimple | context menu item: web menu 16px bold; Tauri native menu shows no icon | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:732@5bb883a |
| ListBullets | 16px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/JobManagerPopover.tsx:44@5bb883a |
|  | CircleButton lg glyph 18px bold, spins when active | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:632@5bb883a |
| Lock | SidebarItem status 14px bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:81@5bb883a |
|  | 10px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/DriveSourceCard.tsx:85@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/Sources/ReplicaSourceCard.tsx:82@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/VolumeBar.tsx:254@5bb883a |
|  | 14px, bold, `text-ink-dull` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/SourceDetail.tsx:308@5bb883a |
| LockSimple | 16px, fill, `size-4 flex-shrink-0 text-ink-dull` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/AwaitingPermissionBanner.tsx:15@5bb883a |
| MagicWand | FootageButton 13px bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Footage/useFootage.ts:26@5bb883a |
| MagnifyingGlass | context menu item: web menu 16px bold; Tauri native menu shows no icon | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/FileInspector.tsx:1042@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/useLayoutItemContextMenu.ts:86@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:237@5bb883a |
|  | job phase icon duotone: current 16px, prev/next 12px; no-phase 16px | spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/components/JobStatusIndicator.tsx:19,27@5bb883a |
|  | job icon 16px duotone text-ink-faint | spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/components/JobStatusIndicator.tsx:46@5bb883a |
|  | 16px, regular, `text-ink-dull flex-shrink-0` | spacedriveapp/spacedrive-interface:packages/interface/src/components/Tags/TagSelector.tsx:147@5bb883a |
|  | CircleButton glyph 18px bold | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/ExpandableSearchButton.tsx:84@5bb883a |
|  | settings nav 16px bold opacity-60 | spacedriveapp/spacedrive-interface:packages/interface/src/routes/settings/index.tsx:43@5bb883a |
| MagnifyingGlassMinus | 20px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/ContentRenderer.tsx:293@5bb883a |
|  | 18px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/VideoControls.tsx:246@5bb883a |
| MagnifyingGlassPlus | 20px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/ContentRenderer.tsx:286@5bb883a |
|  | 18px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/VideoControls.tsx:254@5bb883a |
| MapPin | 14px, fill | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/LocationMap.tsx:383@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/FileInspector.tsx:465@5bb883a |
|  | Inspector tab 16px bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/FileInspector.tsx:113@5bb883a |
| Memory | 14px, duotone, `size-3.5 opacity-50` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/DevicePanel.tsx:441@5bb883a |
| Minus | CircleButton glyph 18px bold | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:1124@5bb883a |
| MusicNote | Thumbnail primitive (unused) thin 32/48/64px | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/primitives/Thumbnail.tsx:18@5bb883a |
|  | KnowledgeView kind tile 48px thin text-ink-faint | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/KnowledgeView.tsx:28@5bb883a |
| Palette | settings nav 16px bold opacity-60 | spacedriveapp/spacedrive-interface:packages/interface/src/routes/settings/index.tsx:41@5bb883a |
| PaperPlaneRight | 4px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/FileInspector.tsx:1457@5bb883a |
|  | 16px, fill, `size-4` | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/KnowledgeInspector.tsx:161@5bb883a |
| Paperclip | 4px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/FileInspector.tsx:1440@5bb883a |
|  | 16px, bold, `size-4` | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/KnowledgeInspector.tsx:131@5bb883a |
| Pause | 12px, fill, `text-ink` | spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/JobsScreen/JobRow.tsx:168@5bb883a |
|  | 10px, fill, `text-ink` | spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/renderers/FileCopyRenderer.tsx:222@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/renderers/GenericRenderer.tsx:62@5bb883a |
|  | 28px, fill | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/AudioPlayer.tsx:269@5bb883a |
|  | CircleButton glyph 18px bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/MeshViewer.tsx:830@5bb883a |
|  | 20px, fill | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/VideoControls.tsx:175@5bb883a |
| Pencil | context menu item: web menu 16px bold; Tauri native menu shows no icon | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:373,387@5bb883a |
| Planet | 20px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpaceDialogs.tsx:106,219@5bb883a |
|  | Inspector Section header 16px bold text-accent | spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpaceInspectorSection.tsx:20@5bb883a |
|  | SidebarItem 16px bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpacesSection.tsx:58@5bb883a |
|  | context menu item: web menu 16px bold; Tauri native menu shows no icon | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:311@5bb883a |
| Play | 12px, fill, `text-ink` | spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/JobsScreen/JobRow.tsx:170@5bb883a |
|  | 10px, fill, `text-ink` | spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/renderers/FileCopyRenderer.tsx:224@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/renderers/GenericRenderer.tsx:64@5bb883a |
|  | 28px, fill, `translate-x-0.5` | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/AudioPlayer.tsx:271@5bb883a |
|  | CircleButton glyph 18px bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/MeshViewer.tsx:830@5bb883a |
|  | 20px, fill | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/VideoControls.tsx:177@5bb883a |
| Plugs | SidebarItem status 14px bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:79@5bb883a |
|  | 14px, regular, `text-ink-faint size-3.5 shrink-0` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/analyzer/index.tsx:111@5bb883a |
| PlugsConnected | 16px, bold, `size-4` | spacedriveapp/spacedrive-interface:packages/interface/src/components/SyncMonitor/components/ActivityFeed.tsx:59@5bb883a |
|  | settings nav 16px bold opacity-60 | spacedriveapp/spacedrive-interface:packages/interface/src/routes/settings/index.tsx:47@5bb883a |
| Plus | 12px, bold, `size-3` | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/RenameModal.tsx:199@5bb883a |
|  | 16px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/LibrarySwitcher.tsx:129,136@5bb883a |
|  | 12px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpacesSection.tsx:98@5bb883a |
|  | 14px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/TabManager/TabBar.tsx:80@5bb883a |
|  | 16px, bold, `flex-shrink-0` | spacedriveapp/spacedrive-interface:packages/interface/src/components/Tags/TagSelector.tsx:176@5bb883a |
|  | CircleButton glyph 18px bold (lg button 36px) | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:591@5bb883a |
|  | CircleButton glyph 18px bold | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:1130@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/OverviewTopBar.tsx:40@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/index.tsx:103@5bb883a |
| Power | 16px, bold, `size-4` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/daemon/index.tsx:241,253@5bb883a |
| PushPin | CircleButton lg glyph 18px bold | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:485@5bb883a |
| PuzzlePiece | SidebarItem 16px bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:592@5bb883a |
| QrCode | 20px, bold, `size-5 text-accent` | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/PairingModal.tsx:234,437@5bb883a |
| Repeat | 20px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/VideoControls.tsx:191@5bb883a |
| Robot | 15px, bold, `text-accent` | spacedriveapp/spacedrive-interface:packages/interface/src/components/Activity/ActivityFeed.tsx:79@5bb883a |
|  | 20px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/GiveToAgentModal.tsx:129@5bb883a |
|  | 14px, bold, `mr-1.5 inline` | spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpaceDialogs.tsx:278@5bb883a |
|  | context menu item: web menu 16px bold; Tauri native menu shows no icon | spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpacesSection.tsx:42@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:294@5bb883a |
| Rows | view mode tile 24px white, fill when active else bold | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/ViewModeMenu.tsx:38@5bb883a |
| Ruler | sort option 16px bold | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/SortMenu.tsx:29@5bb883a |
| Scissors | context menu item: web menu 16px bold; Tauri native menu shows no icon | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:470@5bb883a |
| Share | context menu item: web menu 16px bold; Tauri native menu shows no icon | spacedriveapp/spacedrive-interface:apps/tauri/src/components/DragDemo.tsx:35@5bb883a |
|  | 24px, regular, `mt-1 text-accent` | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/SyncSetupModal.tsx:358@5bb883a |
| ShareNetwork | 14px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/FileInspector.tsx:241@5bb883a |
|  | context menu item: web menu 16px bold; Tauri native menu shows no icon | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:268@5bb883a |
|  | CircleButton glyph 18px bold | spacedriveapp/spacedrive-interface:packages/interface/src/windows/Spacedrop.tsx:80@5bb883a |
| ShieldCheck | 20px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/ClientConsentModal.tsx:109@5bb883a |
|  | SidebarItem (pinned item) 16px bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/layoutItemUtils.ts:96@5bb883a |
|  | SidebarItem 16px bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:433@5bb883a |
|  | 48px, thin | spacedriveapp/spacedrive-interface:packages/interface/src/routes/redundancy/compare.tsx:226@5bb883a |
|  | 20px, bold, `text-ink` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/redundancy/index.tsx:47@5bb883a |
|  | settings nav 16px bold opacity-60 | spacedriveapp/spacedrive-interface:packages/interface/src/routes/settings/index.tsx:46@5bb883a |
| ShieldWarning | 18px, bold, `text-status-warning` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/redundancy/at-risk.tsx:81@5bb883a |
| SidebarSimple | CircleButton glyph 18px bold | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/ExplorerView.tsx:271@5bb883a |
| SignIn | 24px, regular, `mt-1 text-accent` | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/SyncSetupModal.tsx:384@5bb883a |
| SkipBack | 24px, fill | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/AudioPlayer.tsx:261@5bb883a |
| SkipForward | 24px, fill | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/AudioPlayer.tsx:280@5bb883a |
| Sliders | CircleButton glyph 18px bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/MeshViewer.tsx:816@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/ViewSettings.tsx:278@5bb883a |
| SlidersHorizontal | 20px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/AttributesModal.tsx:98@5bb883a |
|  | context menu item: web menu 16px bold; Tauri native menu shows no icon | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:720@5bb883a |
| SortAscending | CircleButton glyph 18px bold | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/SortMenu.tsx:120@5bb883a |
| Sparkle | Inspector Section header 16px bold text-accent | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/FileInspector.tsx:897@5bb883a |
|  | 3px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/FileInspector.tsx:1463@5bb883a |
|  | 16px, fill, `size-4 text-accent` | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/KnowledgeInspector.tsx:55@5bb883a |
|  | 14px, fill, `size-3.5 text-accent` | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/KnowledgeInspector.tsx:88@5bb883a |
|  | job phase icon duotone: current 16px, prev/next 12px; no-phase 16px | spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/components/JobStatusIndicator.tsx:21@5bb883a |
|  | view mode tile 24px white, fill when active else bold | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/ViewModeMenu.tsx:66@5bb883a |
|  | 32px, fill, `size-8 text-accent` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/KnowledgeView.tsx:157@5bb883a |
|  | KnowledgeView Section header 16px bold text-ink-dull | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/KnowledgeView.tsx:212@5bb883a |
|  | 12px, fill, `size-3 text-accent shrink-0` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/KnowledgeView.tsx:390@5bb883a |
|  | 12px, byMeaning ? 'fill' : 'regular' | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/SearchView/SearchView.tsx:72@5bb883a |
|  | 12px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/SearchView/SemanticHits.tsx:16@5bb883a |
| SpeakerHigh | 20px, fill | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/AudioPlayer.tsx:300@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/VideoControls.tsx:276@5bb883a |
| SpeakerSlash | 20px, fill | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/AudioPlayer.tsx:298@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/VideoControls.tsx:274@5bb883a |
| Spinner | 14px, regular, `text-accent animate-spin flex-shrink-0` | spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/components/CopyJobDetails.tsx:131@5bb883a |
| SpinnerGap | CircleButton glyph 18px bold (spins while indexing) | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:239@5bb883a |
| SquaresFour | CircleButton glyph 18px bold | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/ViewModeMenu.tsx:178@5bb883a |
| Stack | 20px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/DeleteModal.tsx:152@5bb883a |
|  | CircleButton glyph 18px bold (spins while indexing) | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:242@5bb883a |
|  | context menu item: web menu 16px bold; Tauri native menu shows no icon | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:604,631@5bb883a |
|  | 18px, bold, `text-ink` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/redundancy/duplicates.tsx:76@5bb883a |
| Subtitles | FootageButton 13px bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Footage/useFootage.ts:23@5bb883a |
|  | 10px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Footage/VideoBadges.tsx:37@5bb883a |
|  | 14px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ListView/TableRow.tsx:230@5bb883a |
| Tag | Inspector Section header 16px bold text-accent | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/FileInspector.tsx:837@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/MultiFileInspector.tsx:157@5bb883a |
|  | SidebarItem (pinned item) 16px bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/layoutItemUtils.ts:100@5bb883a |
|  | CircleButton glyph 18px bold | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/ExplorerView.tsx:358@5bb883a |
|  | context menu item: web menu 16px bold; Tauri native menu shows no icon | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:581@5bb883a |
|  | 16px, bold, `text-accent` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/TagAssignmentMode.tsx:108@5bb883a |
|  | KnowledgeView Section header 16px bold text-ink-dull | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/KnowledgeView.tsx:184@5bb883a |
| TextAa | 16px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/FileInspector.tsx:904@5bb883a |
|  | 20px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/RenameModal.tsx:167@5bb883a |
|  | sort option 16px bold | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/SortMenu.tsx:25@5bb883a |
| Timer | 12px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/FileInspector.tsx:491@5bb883a |
| Trash | context menu item: web menu 16px bold; Tauri native menu shows no icon | spacedriveapp/spacedrive-interface:apps/tauri/src/components/DragDemo.tsx:50@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/useLayoutItemContextMenu.ts:118@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:746,777@5bb883a |
|  | 20px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/DeleteModal.tsx:152@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ConnectedAppsSettings.tsx:370@5bb883a |
|  | SidebarItem 16px bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/index.tsx:440@5bb883a |
|  | 14px, bold, `mr-1.5 inline` | spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpaceDialogs.tsx:302@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpaceVersioning.tsx:266@5bb883a |
|  | 12px, regular | spacedriveapp/spacedrive-interface:packages/interface/src/components/Spaces/SpaceVersioning.tsx:213@5bb883a |
|  | 16px, regular | spacedriveapp/spacedrive-interface:packages/interface/src/routes/sources/SourceDetail.tsx:498@5bb883a |
|  | 18px, bold, `text-ink` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/trash/index.tsx:57@5bb883a |
| TreeStructure | 20px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/RearrangeModal.tsx:111@5bb883a |
|  | context menu item: web menu 16px bold; Tauri native menu shows no icon | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:657@5bb883a |
| User | 15px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Activity/ActivityFeed.tsx:81@5bb883a |
| Users | CircleButton glyph 18px bold | spacedriveapp/spacedrive-interface:packages/interface/src/windows/Spacedrop.tsx:77@5bb883a |
|  | 48px, regular, `size-12 text-sidebar-inkFaint` | spacedriveapp/spacedrive-interface:packages/interface/src/windows/Spacedrop.tsx:94@5bb883a |
| Warning | 20px, fill, `text-red-500` | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/CreateLibraryModal.tsx:269@5bb883a |
|  | 48px, fill, `size-12 text-red-500` | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/CreateLibraryModal.tsx:278@5bb883a |
|  | 14px, regular, `text-status-warning mt-0.5 shrink-0` | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/GiveToAgentModal.tsx:264@5bb883a |
|  | 12px, regular, `text-status-warning mt-0.5 shrink-0` | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/GiveToAgentModal.tsx:320@5bb883a |
|  | 20px, bold, `size-5 text-red-500 shrink-0 mt-0.5` | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/PairingModal.tsx:407,539@5bb883a |
|  | 16px fill | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/PreflightPanel.tsx:101@5bb883a |
|  | 16px, bold, `size-4` | spacedriveapp/spacedrive-interface:packages/interface/src/components/SyncMonitor/components/ActivityFeed.tsx:61@5bb883a |
|  | 20px (size-5), fill, spins while loading | spacedriveapp/spacedrive-interface:packages/interface/src/routes/daemon/index.tsx:89@5bb883a |
|  | 20px, fill, `size-5 text-yellow-500 flex-shrink-0 mt-0.5` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/daemon/index.tsx:213@5bb883a |
|  | 16px, fill, `mt-px shrink-0 text-yellow-500` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/AddToLibraryModal.tsx:769@5bb883a |
|  | 32px, fill, `text-status-warning flex-shrink-0` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/redundancy/index.tsx:147@5bb883a |
| WarningCircle | CircleButton glyph 18px bold (spins while indexing) | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:241@5bb883a |
|  | 16px, regular | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:417@5bb883a |
|  | 14px, regular | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PathBar.tsx:434@5bb883a |
|  | 16px, fill, `size-4 shrink-0 text-status-warning` | spacedriveapp/spacedrive-interface:packages/interface/src/Settings/pages/ServicesSettings.tsx:72@5bb883a |
| WifiHigh | connection badge 12px regular | spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/DevicePanel.tsx:271@5bb883a |
| WifiSlash | connection badge 12px regular | spacedriveapp/spacedrive-interface:packages/interface/src/routes/overview/DevicePanel.tsx:292@5bb883a |
| Wrench | settings nav 16px bold opacity-60 | spacedriveapp/spacedrive-interface:packages/interface/src/routes/settings/index.tsx:48@5bb883a |
| X | 20px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/LocationMap.tsx:354@5bb883a |
|  | size === "sm" ? 8 : 10, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/primitives/Tag.tsx:41@5bb883a |
|  | 14px, bold, `text-red-500 flex-shrink-0` | spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/components/CopyJobDetails.tsx:133@5bb883a |
|  | CircleButton glyph 18px bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/JobsScreen/index.tsx:82@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/windows/Spacedrop.tsx:71@5bb883a |
|  | 12px, bold, `text-ink hover:text-white` | spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/JobsScreen/JobRow.tsx:180@5bb883a |
|  | 10px, bold, `text-ink hover:text-white` | spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/renderers/FileCopyRenderer.tsx:235@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/renderers/GenericRenderer.tsx:74@5bb883a |
|  | 20px, bold, `size-5 text-ink-dull` | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/PairingModal.tsx:132@5bb883a |
|  | 14px, bold, `size-3.5` | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/RenameModal.tsx:320@5bb883a |
|  | 16px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/QuickPreview.tsx:149@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/QuickPreviewFullscreen.tsx:156@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/QuickPreviewModal.tsx:127@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/QuickPreviewOverlay.tsx:113@5bb883a |
|  | 10px, bold | spacedriveapp/spacedrive-interface:packages/interface/src/components/TabManager/TabBar.tsx:51@5bb883a |
|  | 14px, bold, `mr-1 size-3.5` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/components/PlanPreviewBanner.tsx:39@5bb883a |
|  | 12px, bold, `size-3` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/SearchToolbar.tsx:151@5bb883a |
| XCircle | 16px fill | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/PreflightPanel.tsx:99@5bb883a |

### Wire ops

None. Glyphs are static. Some glyph choices depend on state from ops covered elsewhere (job counts, sync state, favorites, path context).

### Replicate

- **R-ICON-41** [9] Use Phosphor 2.x glyph data (MIT) for every UI glyph; never substitute another set.
- **R-ICON-42** [9] Weight per call site as in the table; default weight regular, default size 1em of the current font size.
- **R-ICON-43** [9] CircleButton glyph is always 18 px bold whatever the button size.
- **R-ICON-44** [9] Sidebar 16 px bold, inspector section headers 16 px bold accent, web menu items 16 px bold.
- **R-ICON-45** [9] Spinners rotate 360 degrees per 1 s, linear, infinite.
- **R-ICON-46** [9] View mode menu uses fill for the active mode and bold for the rest.
- **R-ICON-47** [9] Path bar StateChip uses fill when active and regular otherwise.
- **R-ICON-48** [9] Toasts use fill glyphs at 16 px in green, red, yellow or default by type.
- **R-ICON-49** [9] Duotone (job icons, device specs, overview fallback) and thin (Knowledge view, empty states) weights are required, not only bold, fill and regular.

### Known gaps

- **G-ICON-30** Context menus lose all glyphs in Tauri (native menus). The GPUI app is native too; whether menus show glyphs is a product decision for the maintainers. List it.
- **G-ICON-31** The same idea uses different glyphs in different places (for example HardDrive vs HardDrives vs Database for storage; Folder vs FolderOpen vs Folders; Gear vs GearSix). Replicate per call site.
- **G-ICON-32** Inspector Section for video and audio metadata uses the Image glyph (spacedriveapp/spacedrive-interface:packages/interface/src/components/Inspector/variants/FileInspector.tsx:725, 769@5bb883a). Looks like a copy-paste slip; replicate as is, list it.
- **G-ICON-33** Weight is set by consumers, not by a theme or context, so sizes drift (10, 12, 13, 14, 16, 18, 20, 22, 24, 28, 32, 48 px all occur).
- **G-ICON-34** `spacedriveapp/spacedrive-interface:apps/tauri/src/components/DragDemo.tsx@5bb883a` is a dev route (`/drag-demo`) using Copy, Eye, Share, Trash. Do not port.

### States to compare in the React app

- Explorer top bar and tab bar (any folder): back, forward, view, sort, search, tag, inspector buttons.
- Web context menu on a file (right-click a file in Documents) and on empty space.
- View mode menu open; sort menu open.
- Inspector Overview tab with section headers.
- A toast of each type (copy a file for success; trigger an error by renaming to an existing name).
- `/daemon` page.


## 10. Surface: ad hoc glyphs outside the two sets

### Looks

| Glyph | Where | How it is drawn | Source |
|---|---|---|---|
| Selection check on media tiles | Media view, selected tile | Inline SVG, Heroicons-style path `M5 13l4 4L19 7`, stroke 3, 12 px white inside a 20 px `bg-accent` circle at top-left | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/MediaView/MediaViewItem.tsx:102-118@5bb883a |
| Folder chevron in column rows | Column view, directories | Inline SVG, path `M9 5l7 7-7 7`, stroke 2, 12 px `text-ink-dull` | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/ColumnView/ColumnItem.tsx:67-80@5bb883a |
| Check mark in tag assignment mode | Tag assignment mode | Text `✓`, 12 px | spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/TagAssignmentMode.tsx:148@5bb883a |
| Return key hint | Tag selector "create" row | Text `↵` | spacedriveapp/spacedrive-interface:packages/interface/src/components/Tags/TagSelector.tsx:185@5bb883a |
| Rename arrow | Batch rename preview | Text `→` in `text-ink-faint` | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/RenameModal.tsx:224@5bb883a |
| Navigation hint | Quick Preview overlay | Text `←` and `→` | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/QuickPreviewOverlay.tsx:130-131@5bb883a |
| Music note placeholder | Audio player without art | Text `♪`, 60 px (`text-6xl`) bold, `text-white/30` | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/AudioPlayer.tsx:202@5bb883a |
| Keyboard symbols | Menus and tooltips | `⌘ ⌃ ⌥ ⇧ ↑ ↓ ← → ⌫ ⌦ ⏎ ⇥` from the keybind formatter on macOS | spacedriveapp/spacedrive-interface:packages/interface/src/util/keybinds/platform.ts:88-113@5bb883a |
| Charts | Analyzer sunburst, size view, job speed graph | Inline `<svg>` drawings, not icons | spacedriveapp/spacedrive-interface:packages/interface/src/routes/analyzer/Sunburst.tsx:167@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/views/SizeView/SizeView.tsx:1082@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/components/SpeedGraph.tsx:119@5bb883a |

No emoji characters are rendered in UI strings (the only emoji-range characters are `✓`/`✗` inside console log strings in spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/MeshViewer.tsx:262, 454@5bb883a). No other icon library is imported: no lucide, no `@radix-ui/react-icons`, no `react-icons`, no heroicons package (spacedriveapp/spacedrive-interface:packages/interface/package.json:24-41@5bb883a lists Phosphor and Radix primitives only).

### Behavior

These glyphs are static; the media check shows only on selected tiles and the chevron only on directory rows.

### Source

See the table above.

### Wire ops

None.

### Replicate

- **R-ICON-50** [10] keep the two inline SVG shapes and the text glyphs as they look (they are user-visible), or swap them for the matching Phosphor glyph (Check, CaretRight) only with a maintainer's approval; they are listed here as off-system.

### Known gaps

- **G-ICON-35** The two inline SVGs and the text check mark are not from Phosphor or `packages/assets`; the hard-coded `⌘` keybind labels in several menus show on Windows and Linux too (spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/ViewModeMenu.tsx:33-68@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/routes/explorer/hooks/useFileContextMenu.ts:198, 260@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/Sidebar/hooks/useVolumeContextMenu.ts:123@5bb883a; spacedriveapp/spacedrive-interface:packages/interface/src/components/TabManager/TabBar.tsx:78@5bb883a). Keybinds are the behavior pages ([keyboard.md](keyboard.md) and the pages it links).

### States to compare in the React app

- Media view with two tiles selected; Column view in `Code`; tag assignment mode; Quick Preview on an MP3 in `Music` with no cover art.


## 11. Sounds and Lottie (non-visual assets)

| Sound | Volume | When | Source |
|---|---|---|---|
| `copy` | 0.3 | a job whose type contains `copy`/`Copy` completes | spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/hooks/useJobsDesktop.ts:40-42@5bb883a |
| `jobDone` | 0.4 | any other job completes | spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/hooks/useJobsDesktop.ts:43-44@5bb883a |
| `pairing` | 0.5 | pairing session reaches Completed; the modal closes 2 s later | spacedriveapp/spacedrive-interface:packages/interface/src/components/modals/PairingModal.tsx:84-92@5bb883a |
| `splat` | 0.05 | a Gaussian splat finishes loading in Quick Preview | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/ContentRenderer.tsx:121-127@5bb883a |
| `splatTrigger` | 0.3 | the "Show 3D Splat" button (Phosphor Cube) is pressed | spacedriveapp/spacedrive-interface:packages/interface/src/components/QuickPreview/ContentRenderer.tsx:266-272@5bb883a |
| `startup` | 0.5 | never; the call is commented out | spacedriveapp/spacedrive-interface:apps/tauri/src/App.tsx:92@5bb883a |

Job sounds are throttled to one per 5 s (`SOUND_THROTTLE_MS = 5000`) and deduplicated per job id for 5 s (spacedriveapp/spacedrive-interface:packages/interface/src/components/JobManager/hooks/useJobsDesktop.ts:14, 32-49@5bb883a). Playback prefers OGG Vorbis and falls back to MP3; failures only log a warning (spacedriveapp/spacedrive-interface:packages/assets/sounds/index.ts:18-41@5bb883a). `spacedriveapp/spacedrive-interface:packages/assets/lottie/loading-pulse.json@5bb883a` is not used.


## 12. `apps/native/assets/icons` compared with the official sets (filenames only)

Layout: `apps/native/assets/icons/kinds/` (35 WebP) and `apps/native/assets/icons/phosphor/{bold,fill,regular}/` (98, 99 and 89 SVG) plus `phosphor/LICENSE`. `apps/native/assets/README.md@723724b` exists and was not read. No Rust source was read.

### kinds/

All 35 files are byte-identical to the file of the same name in `packages/assets/icons` (checked with `cmp`). None is unofficial.

Present: Archive, Audio, Book, Database, Document, Document_doc, Document_memory, Document_pdf, Document_srt, Document_xls, Document_xmp, Drive, Drive-AmazonS3, Drive-BackBlaze, Drive-Box, Drive-Dropbox, Drive-GoogleDrive, Drive-OneDrive, Drive-PCloud, Encrypted, Executable, Folder, HDD, Home, Image, Key, Laptop, Mesh, Mobile, PC, Package, Server, Text, Text_txt, Video.

Missing, but drawn by React today:

| Missing file | React use |
|---|---|
| Database_Light, Drive_Light, HDD_Light, Laptop_Light, Mobile_Light, Server_Light, Tablet_Light | sidebar source icons in dark themes (section 6) |
| Tablet, Mobile-Android, SilverBox, MiniSilverBox | device rules (section 5) |
| Devices, Indexed, Storage, Tags | overview hero stats (section 8) |
| FolderNoSpace | daemon disconnected overlay (section 8) |
| Globe, Link | File Kinds page for web and shortcut (section 4) |
| images/BallBlue.webp | startup overlay and About (section 8) |
| `svgs/ext/Extras/*.svg` (393) | explorer extension badges (section 3) |

Not needed by today's React UI: every other official file (Album, Alias, Application, CloudSync, Collection, Entity, Game, Heart, Keys, Location*, Lock, Movie, Node, Scrapbook, Screenshot, Search, Spacedrop, Sync, Terminal, TextAlt, TexturedMesh, Trash, Undefined, Widget, the `-20` set, the unused provider art and all other `_Light` files).

### phosphor/

All 111 distinct names are real Phosphor icon names (each has a component in `@phosphor-icons/react` 2.1.10), and every one is used by React. Not checked: whether the SVG bytes match upstream Phosphor exactly (that would need reading the files).

Phosphor names React renders that are missing in every weight (33): ArrowCircleDown (primitives ShinyButton), ArrowDown, ArrowSquareUp, ArrowUp, ArrowsClockwise, ArrowsLeftRight, Broadcast, CaretLeft, Circle, Cpu, Desktop, DiscordLogo, FilmSlate, FunnelSimple, GithubLogo, GlobeHemisphereWest, Lightning, MagicWand, Memory, Palette, PlugsConnected, Power, QrCode, Share, ShieldWarning, SignIn, Spinner, User, Users, WifiHigh, WifiSlash, Wrench, XCircle.

Name and weight pairs React renders that the folder lacks (from the section 9 table; weights inferred from each call site):

| Weight | Missing pairs |
|---|---|
| bold (28) | ArrowDown, ArrowUp, ArrowsClockwise, ArrowsLeftRight, Broadcast, CaretLeft, CheckCircle, Circle, Desktop, DiscordLogo, FilmSlate, FunnelSimple, Gear, GithubLogo, GlobeHemisphereWest, MagicWand, MapPin, Palette, PlugsConnected, Power, QrCode, Share, ShieldWarning, Users, User, WarningCircle, Warning, Wrench |
| regular (14) | ArrowSquareUp, ArrowsClockwise, ArrowsLeftRight, CheckCircle, Check, Circle, DeviceMobile, Share, SignIn, Spinner, Users, Warning, WifiHigh, WifiSlash |
| fill (4) | Check, Lightning, WarningCircle, XCircle |
| duotone (11, no duotone folder) | CheckCircle, Circle, Cpu, Database, Files, FolderOpen, HardDrive, Image, MagnifyingGlass, Memory, Sparkle |
| thin (9, no thin folder) | Database, FileCode, FileText, File, FilmStrip, Folder, Image, MusicNote, ShieldCheck |

The folder also carries 3 bold, 69 fill and 70 regular files whose weight React never uses for that name (harmless; many cover the web context menu, which React draws in bold only).


## 13. Licenses

| Asset | License | Evidence |
|---|---|---|
| Spacedrive code and `packages/assets` (3D WebP art, images, sounds, videos, brand SVGs) | Apache-2.0, Copyright 2026 Spacedrive Technology Inc.; earlier releases AGPL-3.0 | LICENSE:1-3, 190; NOTICE:1-11; spacedriveapp/spacedrive-interface:packages/assets/package.json:4@5bb883a |
| Phosphor icons (`@phosphor-icons/react` 2.1.10) | MIT | `"license": "MIT"` in @phosphor-icons+react@2.1.10+dfc90389513bb65c:react/package.json; `apps/native/assets/icons/phosphor/LICENSE` exists |
| `svgs/ext/Extras/*.svg`, `svgs/ext/Code/*.svg`, `spacedriveapp/spacedrive-interface:packages/assets/svgs/ext/icons.json@5bb883a` | Not stated in the repo. The helper calls them "bearded" icons (spacedriveapp/spacedrive-interface:packages/assets/util/index.ts:85-114@5bb883a) and the JSON is a VS Code file icon theme. The upstream Bearded Icons project (github.com/BeardedBear/bearded-icons) is GPL-3.0. | Needs a product decision before GPUI ships them |
| Brand logos in `svgs/brands` and provider logos inside the Drive-* art | Trademarks of their owners; unused brand SVGs | n/a |
