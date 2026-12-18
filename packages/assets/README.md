# @sd/assets

Shared assets for the React clients.

The raw icon and image files live in the top-level `assets/` folder. `icons` and `images` in this package are copies of `assets/icons` and `assets/images`, made by `scripts/sync.mjs` and ignored by git. They exist so imports such as `@sd/assets/icons/Folder.webp` resolve inside the package on every platform and in a packed tarball. The generated index files for them are in `src/`. Sounds, videos, SVGs and Lottie files are still stored here.

`bun install` (through the root `postinstall`), `bun run gen`, `npm pack`, and the `dev`, `build`, `start`, `ios` and `android` scripts of the apps run the sync for you. After you add or remove a file in `assets/icons` or `assets/images`, regenerate the index files:

```
bun run --cwd packages/assets gen
```
