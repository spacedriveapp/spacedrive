# Demo library

A real Spacedrive library over a believable home folder, for gpui previews and
test builds. A real core indexed the files, hashed their content, read EXIF and
made thumbnails, so what a client shows is what the core produces. Nothing here
is a fixture. Everything in it is test data.

It is published as `demo-library.tar.zst` and `demo-library.tar.gz` on the
`demo-library` prerelease ("Demo library for previews (test data)"):

    https://github.com/spacedriveapp/spacedrive/releases/download/demo-library/demo-library.tar.zst
    https://github.com/spacedriveapp/spacedrive/releases/download/demo-library/demo-library.tar.zst.sha256
    https://github.com/spacedriveapp/spacedrive/releases/download/demo-library/demo-library.tar.gz
    https://github.com/spacedriveapp/spacedrive/releases/download/demo-library/demo-library.tar.gz.sha256
    https://github.com/spacedriveapp/spacedrive/releases/download/demo-library/manifest.json

## The release is frozen

The assets are the build of December 5, 2026 (core `7075e19b`, store schema 8)
and are not replaced again. Nothing in CI writes to the release.

`sdn demo` in builds people already have downloads these URLs, and a build
cannot read a store newer than its own schema. It does not say so: folders
list empty and then refill from the disk under new record ids, search comes up
short and thumbnails go missing. A newer build upgrades its own copy instead,
so one schema 8 asset serves them all. If a newer public library is ever
needed, it gets a new tag.

A change to the corpus or the recipe is still built and checked, but does not
reach the public asset.

The archive is about 875 MB and unpacks to about 1.1 GB on disk (the thumbnail
cache is a sparse file where the filesystem supports it). The counts in this
file describe the corpus recipe, and `manifest.json` describes the asset:
`item_count` (3,205) is every record in the store (2,986 files, 216 folders,
3 symlinks) and `total_files` (2,989) is records that are not folders. Library
totals are cached, so they look right even when the store cannot be read.

## What is in the folder

A home folder of 3,016 files in 225 directories: 299 photos (JPEG, 30 of them
HEIC, many with EXIF and GPS), 9 video clips, 43 music tracks, 58 PDFs, markdown,
text and docx documents, a pinned checkout of the SQLite source (`Code/sqlite`),
and a Downloads folder with partial downloads, a zip and screenshots. It has
nested folders, 200-character names, Unicode and emoji names, 68 groups of
duplicate files (the same bytes under different names and folders), hidden files
and relative symlinks. Every modification time is set from fixed rules, so two
builds give the same tree. `manifest.json` has the exact counts by kind, the
core commit, the schema versions and the sizes. The archive also carries
`manifest.tsv` (every source, license and author) and `ATTRIBUTION.md`.

Edge states a client should handle are in the tree on purpose: four empty
folders, a zero-byte file, a folder of 1,297 entries (`Code/sqlite/test`, for
scrolling), 200-byte names, Unicode and emoji names, 11 levels of nesting,
hidden files, symlinks, duplicates and files dated from 2005 to October 2026.
All times are fixed, so pin a client clock of 2026-12-04T00:00:00Z when you
render relative dates and the result is the same on every machine. Offline and
error states are not in the data. Detach the source by pointing it at a missing
folder or stopping the daemon.

Every download is pinned in `manifest.tsv` with its URL, license, author and
sha256, and `fetch.py` refuses a file whose hash differs. Files are CC0 or
public domain, except two CC-BY 3.0 Blender trailers (Big Buck Bunny, Sintel;
copyright Blender Foundation) in `Videos/Blender`. The Project Gutenberg texts
are public domain in the USA, and the documents derived from them (notes,
excerpts, journal entries) are marked as such by their source. The SQLite
source is public domain.

## Consumer contract

### 1. Download and unpack

Download an archive and check it against its `.sha256` asset. There are two
with the same contents: `demo-library.tar.gz`, which the `tar` every Mac ships
reads on its own, and the smaller `demo-library.tar.zst`, which needs `zstd`.
Unpack it anywhere outside the repository, for example
`~/Library/Caches/spacedrive-demo-library` on a Mac. It contains one folder:

    demo-library/
      data/          a daemon data directory (instance "demo")
      corpus/        the home folder the library indexes
      manifest.json  what is in it, and which core built it
      manifest.tsv   every file's source URL, license, author and sha256
      ATTRIBUTION.md the CC-BY 3.0 notice for the two Blender trailers
      repoint.py     the same re-point for daemons older than sources.relocate
      README.md      this file

    tar -xzf demo-library.tar.gz -C <dir>
    zstd -dc demo-library.tar.zst | tar -xf - -C <dir>

### 2. Point the source at the corpus

The library records its source as a volume plus a path inside that volume, and
that volume belongs to the machine that built the snapshot. After you unpack it
anywhere else, the source points at a path that does not exist and a listing
under the new folder is empty. Start a daemon on your copy (next section), then
point the source at the corpus once:

    sd-cli --data-dir demo-library/data --instance demo sources relocate "Demo Home" demo-library/corpus

`sources relocate` keeps the source's id, store, settings and thumbnails and
only changes where it is anchored. A copy that moves again needs another run.

A daemon older than `sources.relocate` answers "Unknown method". For one of
those, stop it and run `python3 -I demo-library/repoint.py --data-dir
demo-library/data --corpus demo-library/corpus` instead, which edits the
database directly. The archive keeps shipping it until the nightly daemon,
which the preview CI lane runs, has the op.

### 3. Start a daemon on it

Use a build of `sd-daemon` and `sd-cli` from the same commit, or newer than
`manifest.json`'s `core.sha`. A newer daemon migrates its copy when it opens it,
which is why you always run a copy. An older one cannot read a newer store.

    sd-daemon --data-dir demo-library/data --instance demo --no-default-sources

or, through the CLI, which finds the daemon beside it:

    sd-cli --data-dir demo-library/data --instance demo start --no-default-sources
    sd-cli --data-dir demo-library/data --instance demo --format json sources list

A named instance listens on a loopback port derived from its name, never on
the default 6969 where a desktop app's daemon lives, so it runs beside one. Do
not hard-code the port: reach the daemon through `sd-cli --instance demo`, or
read the port from the running process (`lsof -nP -a -p <pid> -iTCP -sTCP:LISTEN`
lists it with the daemon's other listeners). A different instance name means a
different port and a different folder (`<data-dir>/instances/<name>`), so keep
`demo` unless you move that folder too. `--no-default-sources` matters: without it the
daemon's first indexing pass adds the real home folder and the system volume to
the library. The library has one library ("Demo library") with one source
("Demo Home"). Pass `--data-dir` and `--instance` to every `sd-cli` command.

The library's device is the CI runner that built it, renamed "Demo device" with
its hardware details cleared. Its identity travels in
`data/instances/demo/device.json` and `device_key`, which are throwaway
credentials of a machine that no longer exists. The daemon records your own
hardware on its first start.

### 4. Keep it read-only

The daemon writes only inside `data/`, but nothing stops a client from asking it
to move or delete a file, and the watcher writes to the library when files
change. So:

- Never run a daemon on the downloaded copy. Copy `demo-library/` to a scratch
  folder per run (`cp -cR` clones it instantly on APFS) and delete the copy
  afterwards. The download stays pristine.
- Make the corpus read-only in the scratch copy with `chmod -R a-w corpus`.
  File operations then fail instead of changing it.
- Start the daemon with `--no-default-sources`, and do not call `sources track`,
  `file copy`, `file delete` or any other write on it.
- `chmod -R u+w` the scratch copy before deleting it.

### 5. Thumbnails the Linux build could not make

The snapshot is built with the Linux CLI, which has no libheif or pdfium. It
holds thumbnails for JPEG, PNG, SVG and video (`manifest.json` has the counts
by kind) but not for HEIC and PDF. A Mac build that uses the system codecs fills
the gap in about a minute:

    sd-cli --data-dir demo-library/data --instance demo thumbs generate demo-library/corpus --recursive --mode missing

## What CI checks

`.github/workflows/demo-library-checks.yml` runs on manual dispatch, weekly, and
on a push to `main` or a pull request that changes this folder, the store schema
(`crates/store/src/migrate.rs`) or the core migrations. It uses the nightly
binaries when the nightly is the commit being checked, and builds `sd-cli` and
`sd-daemon` from source otherwise. Every job has a read-only token and nothing
publishes.

It replaces `demo-library.yml`, whose older versions could publish. That
workflow stays disabled on GitHub permanently, and that is the guard: other
branches still hold copies of it, and a privileged user can enable it again.

**The frozen asset.** `check-frozen.sh <bin-dir> <work-dir>` downloads the
release, verifies it against the digests pinned in `expectation-schema8.json`,
and opens a writable copy with the build's own daemon. Before and after a
restart, the copy must show the fixed content in that file: 12 folders with
their names, types, sizes and record ids, 69 results for `sqlite` and one
photo's thumbnail. The store must reach the build's schema version, and an
upgrade must leave a `data.pre-schema-<n>.db` that opens as schema 8 and passes
`integrity_check`. The first answer to each listing is the one judged, with no
retries: a folder that is empty first and fills in later is what an unreadable
store looks like.

A folder inside a listing has two right sizes, its own (the store's answer
just after the relocation) and its recursive total (the index's). The file
pins both.

`expect.py content` runs the same content check against any daemon already
serving a copy, and Native Build uses it. The gpui preview harness checks the
same file before it renders a live scene. `test_expect.py` shows the check
failing on each fault. A freshly built snapshot has new record ids, so none of
this applies to it.

The fault cases in `test_expect.py` and in the unit tests of
`apps/native/preview/src/expect.rs` are synthetic. That includes wrong record
ids beside a folder's own size or its total: a real daemon on a store it cannot
open was only seen listing folders empty first.

`apps/native/preview/tests/unreadable_store.rs` runs that real daemon, on a
scratch copy whose store claims schema 99, and requires both checks to reject
it. It fails, rather than skips, when a binary or the library is missing. Where
each half runs:

- **Preview harness check:** in Client CI's macOS job, which already runs
  `cargo test -p sd-native-preview` with a daemon and the library.
- **`expect.py`:** by hand only. It needs `sd-cli`, which that job does not
  have, so the test is ignored by default and no workflow runs it.

To run both, from `apps/native` on macOS or Linux, with an unpacked demo library
you can spare (its `corpus/` loses its write bits):

    SD_PREVIEW_LIBRARY=<demo-library> SD_PREVIEW_DAEMON=<sd-daemon> SD_PREVIEW_CLI=<sd-cli> \
      cargo test -p sd-native-preview --locked --test unreadable_store -- --include-ignored

**The recipe.** The corpus is fetched, built into a library and checked:

1. `fetch.py` downloads and verifies the corpus and builds the folder.
2. `build-library.sh` starts a daemon on a fresh data directory, tracks the
   folder as a source, waits for every job (walk, content identity, EXIF, text,
   thumbnails), stops the daemon, writes `manifest.json` and packs the archive.
3. `check.sh` unpacks the `.tar.gz` in a different folder, starts a daemon,
   runs `sources relocate` and compares what it lists with `manifest.json`: item count,
   file count, unique content count, a listing of each top folder and a
   thumbnail.

To run it yourself:

    python3 scripts/demo-corpus/fetch.py --dest /tmp/demo-home --cache /tmp/demo-cache --require-heic
    scripts/demo-corpus/build-library.sh /tmp/demo-out <dir with sd-cli and sd-daemon> /tmp/demo-home
    scripts/demo-corpus/check.sh /tmp/demo-out/demo-library.tar.gz /tmp/demo-check /tmp/demo-out/bin

`fetch.py` needs only Python 3 and git. HEIC needs `heif-enc` with an HEVC
encoder (`libheif-examples` and `libheif-plugin-x265` on Ubuntu). The build needs
`jq`, `sqlite3` and `zstd`, and video thumbnails need `ffmpeg`.

`pin.py` regenerates `manifest.tsv` from Wikimedia Commons. Run it only to
change what the corpus holds: `python3 scripts/demo-corpus/pin.py --cache <dir>
--reselect`, review the diff, and commit the result.
