# Rules for the GPUI client

These rules apply to every agent and person working on `apps/native`. The GPUI client is what ships. Its first job is to be the React client, rebuilt: the same surfaces, the same behavior, the same icons and the same wire API. Improvements come after parity, as their own changes.

The reference is [docs/native/ui-reference/](../../docs/native/ui-reference/README.md). It has one page per surface, React screenshots in dark and light, pinned citations into the React source, and the parity checklist.

## Before you build a surface

1. Read [the reference README](../../docs/native/ui-reference/README.md), then the page for your surface, then [visual-system.md](../../docs/native/ui-reference/visual-system.md) and [icons.md](../../docs/native/ui-reference/icons.md) for anything it draws.
2. Open the React source the page cites. Citations are pinned to commit `723724b` of this repository and look like `packages/interface/src/Shell.tsx:43-97@723724b`; read one with `git show 723724b:<path>`. The same paths hold the same bytes in [spacedriveapp/spacedrive-interface](https://github.com/spacedriveapp/spacedrive-interface) at `5bb883a`.
3. Look at the page's screenshots, dark and light. That is the target.

## Replicate the React UI

- Match layout, sizes, spacing, radii, colors, type, states and motion as the page describes them. Use the token values in visual-system.md, never a nearby color that looks right.
- Every surface has a numbered Replicate list (`R-<PAGE>-n`). Build to it.
- Match what React renders, not what its class names intend. Where they differ, the page says so.
- Cite the reference page and the React source for every surface in your pull request, with the R ids you covered.

## Use only official icons

- File, folder, device, volume, source and place art comes only from the official Spacedrive set in `packages/assets` (`packages/assets@723724b`), mapped exactly as the tables in icons.md map it. That includes the dark and `_Light` choice and the sizes per surface.
- UI glyphs are Phosphor, with the name, weight and size icons.md lists for that place.
- Never draw, generate, recolor or substitute an icon, and never take one from another set. If an icon you need is not in `apps/native/crates/theme/assets/icons`, copy the official file from `packages/assets` at `723724b` and say so in the pull request.
- The extension badge SVGs (`svgs/ext`) have an open license question (see known-gaps.md). Do not add them until a maintainer settles it. Until then the badge items (R-ITEM-6, R-ICON-6 to R-ICON-8) are blocked, and GPUI draws the kind icon with no badge, the way React draws a file whose extension has no badge.

## Behave like the existing explorer and Finder

- Keys, clicks, selection, drag and drop, menus, rename, open, Quick Preview and history work as the behavior pages describe. The keyboard map in keyboard.md is the list of shortcuts. Do not add shortcuts, menu items, gestures or defaults that React does not have.
- React wins where it already differs from Finder. [finder-comparison.md](../../docs/native/ui-reference/finder-comparison.md) lists those differences. Do not resolve one on your own.
- Never invent behavior to fill a gap. If React has no rule for a case, ask in the pull request.

## Keep the API surface unchanged

- Call the daemon with the same wire methods, inputs and outputs the React client uses, listed in [data.md](../../docs/native/ui-reference/data.md). Read the same events and fetch media from the same routes.
- Do not add, rename or reshape a wire op or a public type for the UI's convenience. A daemon change goes in its own pull request, follows the root AGENTS.md (regenerate `packages/ts-client` types), and keeps the React client working.
- Platform calls that React gets from Tauri (open, reveal, open with, dialogs, drag to the OS) are native code in GPUI. data.md lists them.

## Known gaps are not fixed silently

- Each page lists its known gaps (`G-<PAGE>-n`): light-theme problems, dead controls, missing settings, bugs. A parity pull request reproduces React, gaps included, unless the gap entry says "do not replicate". Where an entry says what GPUI "should" do, that is the recommended later fix.
- A fix for a gap is its own pull request. Its title or body names the gap id, and it updates the gap entry.
- If a gap blocks your surface (a crash, unreadable text, a control that cannot work natively), say so in the pull request and leave the decision to a maintainer.

## When you are unsure

Read the React source. Do not guess from a screenshot or from how another app does it. If the source does not settle it, ask in the pull request and leave that part out.

## Show the result next to React

- Every pull request that changes a surface attaches a preview render of the same state next to the React screenshot, dark and light. Render with `sd-native-preview` at the reference shot's size: `--viewport wide` (1280 by 800) for nearly all of them, `--viewport 860x800` for the two narrow top bar shots. The React shots are 1x, so add `--scale 1` on Linux; macOS renders at 2x only. Pair it with the reference shot using `sd-native-preview compare <react.webp> <gpui.png> --out <sheet.png> --label-before react --label-after gpui`. See [PREVIEWS.md](PREVIEWS.md). It reads the WebP shots as they are. A native context menu is drawn by the OS, so the preview renderer cannot capture it: for those states attach a desktop screenshot of the open menu, or a note naming the platform you checked it on, and keep preview renders for everything GPUI draws itself.
- Tick the surface's row in [PARITY.md](../../docs/native/ui-reference/PARITY.md) in the same pull request, once every R item on its page matches.

## Changing the reference

The reference describes React at `723724b`. Change it only to tick PARITY.md or to correct a claim you have checked against that source. Put the evidence in the pull request.
