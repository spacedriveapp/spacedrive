# Bundle files

macOS bundle inputs for the signed test build in `.github/workflows/native-build.yml`.

- `icon.icns` is the app icon, copied into `Contents/Resources`.
- `Entitlements.plist` signs the app binary and the bundle.
- `DaemonEntitlements.plist` signs the bundled `sd-daemon`.

The Tauri app keeps its own copies under `apps/tauri/src-tauri`. The two apps no longer share these files, so either can move out of the tree without the other.
