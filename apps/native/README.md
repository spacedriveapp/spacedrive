# Spacedrive Native

The gpui client. The binary is `spacedrive-native`.

## Install a test build

```sh
curl -fsSL https://raw.githubusercontent.com/spacedriveapp/spacedrive/main/scripts/sdn | sh
```

This installs the latest main build to `/Applications/Spacedrive Native.app`. To install a pull request's build, add `-s pr <number>` after `sh`. To open the installed build on a fresh copy of the demo library (test data, about 1.1 GB, cached in `~/Library/Caches/spacedrive-demo-library`; see `scripts/demo-corpus/README.md`), add `-s demo` after `sh`. To see which commit is installed, run `scripts/sdn --version`.

Test builds are Apple silicon only, unsupported, and published by `.github/workflows/native-build.yml` to the rolling prereleases `native-latest` and `native-pr-<number>`. Label a pull request `build` to get its own.

A packaged build starts its bundled `sd-daemon` when none answers, with its own instance and data under `~/Library/Application Support/Spacedrive Native Test`. It never opens your real library unless you ask: set `SD_NATIVE_DATA_DIR` or pass `--data-dir <path>`.
