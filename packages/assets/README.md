# @sd/assets

Shared assets for the React clients.

The raw icon and image files live in the top-level `assets/` folder. `icons` and `images` here are symlinks to `assets/icons` and `assets/images`, so imports such as `@sd/assets/icons/Folder.webp` keep resolving inside this package. The generated index files for them are in `src/`. Sounds, videos, SVGs and Lottie files are still stored here.

Regenerate the index files after you add or remove a file in `assets/icons` or `assets/images`:

```
bun run --cwd packages/assets gen
```
