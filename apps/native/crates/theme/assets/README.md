# Bundled assets

Embedded by `src/assets.rs`, which `build.rs` fills with every SVG and WebP under `icons/`. No fonts: the type stack is Inter, then the system font.

## icons/phosphor

286 SVGs for the 111 Phosphor icons that the React explorer surface imports from
`@phosphor-icons/react` (`packages/interface/src/routes/explorer`, `components/Sidebar`,
`TopBar`, `components/Inspector`, `components/QuickPreview`, `components/Spaces`).
Weights are the ones the explorer renders. An icon passed around as a component reference, whose weight cannot be read statically, ships regular, bold and fill. Named in kebab case.

- Source: `@phosphor-icons/core` 2.1.1, `assets/<weight>/`
- npm integrity: `sha512-v4ARvrip4qBCImOE5rmPUylOEK4iiED9ZyKjcvzuezqMaiRASCHKcRIuvvxL/twvLpkfnEODCOJp5dM4eZilxQ==`
- License: MIT, copyright Phosphor Icons (`phosphor/LICENSE`)

## icons/kinds

35 WebP files copied unchanged from `packages/assets/icons`: the dark-theme file-kind icons
that `getIcon` resolves for the content kinds (Image, Video, Audio, Document, Archive, Text,
Database, Book, Mesh, Encrypted, Key, Executable, Package), the extension variants of
Document and Text, Folder, and the device, volume and cloud-drive icons the explorer imports directly.

- Source: this repository, `packages/assets` (`@sd/assets`)
- License: Apache-2.0, the repository license
