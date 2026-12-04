#!/usr/bin/env bash
# Prove a demo-library tarball works when unpacked somewhere else.
#
#   check.sh <demo-library.tar.zst> <work-dir> <bin-dir>
#
# Unpacks into <work-dir>/unpacked, re-points the source at the new corpus
# folder, starts a daemon on a copy of the data, and compares what the daemon
# lists with the counts recorded in manifest.json.
set -euo pipefail

TARBALL=$(realpath "${1:?tarball}")
WORK=$(realpath -m "${2:?work dir}")
BIN=$(realpath "${3:?bin dir}")
HERE=$(cd "$(dirname "$0")" && pwd)
SD_CLI="$BIN/sd-cli"
[ -x "$SD_CLI" ] || { echo "no $SD_CLI (build-library.sh leaves one in <out>/bin)" >&2; exit 1; }

fail() { echo "::error::check failed: $*" >&2; exit 1; }

rm -rf "$WORK/unpacked"
mkdir -p "$WORK/unpacked"
zstd -dc "$TARBALL" | tar -xf - -C "$WORK/unpacked"
LIB="$WORK/unpacked/demo-library"
DATA="$LIB/data"
CORPUS="$LIB/corpus"
M="$LIB/manifest.json"
INSTANCE=$(jq -r .layout.instance "$M")
BUILD_ROOT=$(sqlite3 "$(ls "$DATA/instances/$INSTANCE"/libraries/*.sdlibrary/library.db | sed -n 1p)" "select root from sources where data_type = 'filesystem'")
# Unpacking at the build path still exercises the re-point, which drops the
# volume anchor, but it proves nothing about a new location, so say so.
case "$CORPUS" in
  "$BUILD_ROOT" | "/${BUILD_ROOT#/}") echo "::notice::unpacked at the build path; the new-location part of this check is not exercised" ;;
esac


sd() { "$SD_CLI" --data-dir "$DATA" --instance "$INSTANCE" "$@"; }
sdj() { sd --format json "$@"; }

python3 -I "$LIB/repoint.py" --data-dir "$DATA" --instance "$INSTANCE" --corpus "$CORPUS"
chmod -R a-w "$CORPUS"
trap 'chmod -R u+w "$CORPUS" 2>/dev/null || true; sd stop >/dev/null 2>&1 || true' EXIT

sd start --no-default-sources
for _ in $(seq 60); do sdj status >/dev/null 2>&1 && break; sleep 1; done
sdj status | jq -e '.library_count == 1' >/dev/null || fail "expected one library"

want_items=$(jq .library.item_count "$M")
want_files=$(jq .library.total_files "$M")
want_unique=$(jq .library.unique_content_count "$M")
for _ in $(seq 30); do
  sources=$(sdj sources list)
  stats=$(sdj library info | jq -c .statistics)
  jq -e --argjson n "$want_items" '.[0].item_count == $n' <<<"$sources" >/dev/null \
    && jq -e --argjson f "$want_files" --argjson u "$want_unique" '.total_files == $f and .unique_content_count == $u' <<<"$stats" >/dev/null \
    && break
  sleep 1
done
echo "root:   $(jq -r '.[0].root' <<<"$sources")"
echo "items:  $(jq '.[0].item_count' <<<"$sources") (manifest $want_items)"
echo "files:  $(jq .total_files <<<"$stats") (manifest $want_files)"
echo "unique: $(jq .unique_content_count <<<"$stats") (manifest $want_unique)"
[ "$(jq -r '.[0].root' <<<"$sources")" = "$CORPUS" ] || fail "source root is not the unpacked corpus"
jq -e '.[0].attached == true' <<<"$sources" >/dev/null || fail "source is not attached"
jq -e --argjson n "$want_items" '.[0].item_count == $n' <<<"$sources" >/dev/null || fail "item count differs from manifest"
jq -e --argjson f "$want_files" '.total_files == $f' <<<"$stats" >/dev/null || fail "total_files differs from manifest"
jq -e --argjson u "$want_unique" '.unique_content_count == $u' <<<"$stats" >/dev/null || fail "unique content count differs from manifest"

# Listing by path walks the store, so it proves the records resolve under the new root.
for top in Photos Videos Documents Music Code Downloads Desktop; do
  n=$(sdj file list "$CORPUS/$top" | jq '.files | length')
  [ "$n" -gt 0 ] || fail "file list $top returned nothing"
  echo "file list $top: $n entries"
done

# The thumbnail cache moved with the source, so a tile must still be addressable.
photo=$(find "$CORPUS/Photos" -type f -iname '*.jpg' | sort | sed -n 1p)
sdj file sidecars "$photo" | jq -e '[.sidecars[].kind] | index("thumb") != null' >/dev/null || fail "no thumbnail for $photo"
echo "thumbnail present for ${photo#"$CORPUS"/}"

with_thumbs=$(python3 -I "$HERE/summarize.py" thumbs "$DATA/instances/$INSTANCE" | jq -c 'map_values(.with_thumbnail)')
echo "thumbnails by kind after start: $with_thumbs"

sd stop
for _ in $(seq 60); do pgrep -x sd-daemon >/dev/null || break; sleep 1; done
echo "CHECK PASSED"
