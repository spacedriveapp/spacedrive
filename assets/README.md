# Official assets

The raw official Spacedrive icon and image files, shared by every client.

- `icons/` has the file-kind, device, volume and cloud-drive icons as WebP, dark theme and `_Light` variants, plus the `-20` small variants.
- `images/` has the app logo, backgrounds and brand images as WebP.

Keep this folder to raw files. A client that needs an index, a type or a wrapper builds it on its own side: the React packages use `packages/assets`, which copies these folders on install and generates its index files into `packages/assets/src` (`bun run gen` there). Add a file here, then regenerate.
