#!/usr/bin/env bash
# Build the demo library snapshot from a corpus folder.
#
#   build-library.sh <out-dir> <bin-dir> <corpus-dir>
#
# bin-dir holds sd-cli and sd-daemon from the same build; release asset names
# such as sd-daemon-linux-x86_64 are found too. The corpus is copied to
# <out-dir>/demo-library/corpus, a fresh daemon instance indexes it, and the
# result is packed into <out-dir>/demo-library.tar.zst and .tar.gz with
# manifest.json. The .tar.gz is for a stock Mac, whose tar has no zstd.
set -euo pipefail

OUT=$(realpath -m "${1:?out dir}")
BIN=$(realpath "${2:?bin dir}")
SRC=$(realpath "${3:?corpus dir}")
HERE=$(cd "$(dirname "$0")" && pwd)
INSTANCE=demo
LIB_NAME="Demo library"
SOURCE_NAME="Demo Home"

find_bin() {
  local name
  for name in "$@"; do
    if [ -f "$BIN/$name" ]; then echo "$BIN/$name"; return 0; fi
  done
  return 1
}
SD_CLI=$(find_bin sd-cli sd-cli-linux-x86_64 sd-linux-x86_64 sd-cli-macos-aarch64 sd-macos-aarch64) || { echo "no sd-cli in $BIN" >&2; exit 1; }
SD_DAEMON=$(find_bin sd-daemon sd-daemon-linux-x86_64 sd-daemon-macos-aarch64) || { echo "no sd-daemon in $BIN" >&2; exit 1; }
# start launches the sd-daemon beside the CLI, so both get their plain names.
mkdir -p "$OUT/bin"
cp "$SD_CLI" "$OUT/bin/sd-cli"
cp "$SD_DAEMON" "$OUT/bin/sd-daemon"
chmod +x "$OUT/bin/sd-cli" "$OUT/bin/sd-daemon"
SD_CLI="$OUT/bin/sd-cli"

fail() { echo "::error::$*" >&2; exit 1; }
step() { echo "== $* (${SECONDS}s)"; }

ROOT="$OUT/demo-library"
DATA="$ROOT/data"
CORPUS="$ROOT/corpus"
INST="$DATA/instances/$INSTANCE"
rm -rf "$ROOT" "$OUT/demo-library.tar.zst" "$OUT/demo-library.tar.gz"
mkdir -p "$ROOT"

step "copying corpus"
cp -a "$SRC" "$CORPUS"

sd() { "$SD_CLI" --data-dir "$DATA" --instance "$INSTANCE" "$@"; }
sdj() { sd --format json "$@"; }
jobs_json() { sdj job list | jq -s '[.[] | (.jobs // [])[]]'; }

# Waits until no job is queued, running or paused for three polls in a row, so
# a job that chains the next one (walk, then hashing) is not mistaken for idle.
wait_idle() {
  local limit=$1 quiet=0 t0=$SECONDS jobs busy bad
  while [ $((SECONDS - t0)) -lt "$limit" ]; do
    jobs=$(jobs_json)
    bad=$(jq -c '[.[] | select(.status == "failed" or .status == "cancelled") | {name, status}]' <<<"$jobs")
    [ "$bad" = "[]" ] || fail "jobs ended badly: $bad"
    busy=$(jq '[.[] | select(.status == "queued" or .status == "running" or .status == "paused")] | length' <<<"$jobs")
    if [ "$busy" = 0 ]; then quiet=$((quiet + 1)); else quiet=0; fi
    [ "$quiet" -ge 3 ] && return 0
    sleep 3
  done
  fail "jobs still busy after ${limit}s: $(jobs_json | jq -c '[.[] | select(.status != "completed") | {name, status, progress}]')"
}

step "starting daemon"
sd start --no-default-sources
for _ in $(seq 60); do sdj status >/dev/null 2>&1 && break; sleep 1; done
sdj status | jq -c '{version, library_count}'

# A daemon makes a library of its own on first start. The snapshot keeps one,
# named for what it is.
sdj library create "$LIB_NAME" >/dev/null
for id in $(sdj library list | jq -r --arg n "$LIB_NAME" '.[] | select(.name != $n) | .id'); do
  sd library delete "$id" --yes --delete-data
done
[ "$(sdj library list | jq length)" = 1 ] || fail "expected exactly one library"

step "tracking corpus"
sdj sources track "$CORPUS" --name "$SOURCE_NAME" | jq -c '{id, root, job_id}'
wait_idle 3600

step "hashing and enrichment pass"
sdj index start --defaults >/dev/null || echo "note: index start --defaults refused"
wait_idle 3600

step "thumbnails"
sdj thumbs generate "$CORPUS" --recursive --mode missing | jq -c .
wait_idle 3600

step "settling statistics"
for _ in $(seq 30); do
  a="$(sdj library info | jq -c .statistics | jq -c 'del(.updated_at)')|$(sdj sources list | jq '.[0].item_count')"
  sleep 3
  b="$(sdj library info | jq -c .statistics | jq -c 'del(.updated_at)')|$(sdj sources list | jq '.[0].item_count')"
  [ "$a" = "$b" ] && break
done

SOURCES=$(sdj sources list)
STATS=$(sdj library info | jq -c .statistics)
jq -c '[.[] | {name, item_count, status, root}]' <<<"$SOURCES"
echo "$STATS"
jq -e 'length == 1 and .[0].item_count > 0' <<<"$SOURCES" >/dev/null || fail "no indexed source"
JOBS=$(jobs_json | jq -c 'group_by(.name) | map({(.[0].name): length}) | add')
echo "jobs: $JOBS"

step "stopping daemon"
sd stop
for _ in $(seq 120); do pgrep -x sd-daemon >/dev/null || break; sleep 1; done
pgrep -x sd-daemon >/dev/null && fail "daemon still running 120s after stop"

# Logs, the RPC secret and lock files are per-run state; the daemon makes them
# again on start.
rm -rf "$INST/logs" "$INST/job_logs" "$INST/rpc.secret" "$INST"/libraries/*/logs
find "$INST" -name '*.lock' -type f -delete
# The daemon leaves its WALs unmerged on shutdown. Merge them so the tarball
# holds plain database files.
while IFS= read -r wal; do
  db=${wal%-wal}
  sqlite3 "$db" 'pragma wal_checkpoint(truncate)' >/dev/null
done < <(find "$INST" -name '*-wal')
find "$INST" \( -name '*-wal' -o -name '*-shm' \) -type f -delete

step "scrubbing the builder's device details"
python3 -I "$HERE/scrub.py" --data-dir "$DATA" --instance "$INSTANCE"

step "manifest"
THUMBS=$(python3 -I "$HERE/summarize.py" thumbs "$INST")
VERSION=$("$SD_CLI" --version)
CORE_SHA=$(sed -E 's/.*\(([0-9a-f]+)\).*/\1/' <<<"$VERSION")
LIBDB=$(ls "$INST"/libraries/*.sdlibrary/library.db | sed -n 1p)
MIGRATIONS=$(sqlite3 "$LIBDB" "select count(*) from seaql_migrations")
LAST_MIGRATION=$(sqlite3 "$LIBDB" "select version from seaql_migrations order by version desc limit 1")
STORE_SCHEMA=$(sqlite3 "$(ls "$INST"/sources/*/data.db | sed -n 1p)" "pragma user_version")
SUMMARY=$(python3 -I "$HERE/summarize.py" "$CORPUS")
CORPUS_MANIFEST_SHA=$(sha256sum "$HERE/manifest.tsv" | cut -d' ' -f1)

cp "$HERE/repoint.py" "$HERE/README.md" "$HERE/manifest.tsv" "$HERE/ATTRIBUTION.md" "$ROOT/"
jq -n \
  --arg version "$VERSION" --arg core_sha "$CORE_SHA" \
  --arg built_at "$(date -u +%Y-%m-%dT%H:%M:%SZ)" \
  --arg instance "$INSTANCE" --arg library "$LIB_NAME" --arg source_name "$SOURCE_NAME" \
  --argjson migrations "$MIGRATIONS" --arg last_migration "$LAST_MIGRATION" --argjson store_schema "$STORE_SCHEMA" \
  --arg corpus_manifest_sha256 "$CORPUS_MANIFEST_SHA" \
  --argjson corpus "$SUMMARY" --argjson sources "$SOURCES" --argjson statistics "$STATS" \
  --argjson jobs "$JOBS" --argjson thumbnails "$THUMBS" \
  '{
    format: 1,
    built_at: $built_at,
    core: {version: $version, sha: $core_sha},
    schema: {library_db_migrations: $migrations, last_library_migration: $last_migration, source_store_version: $store_schema},
    layout: {data_dir: "data", instance: $instance, corpus_dir: "corpus"},
    library: {name: $library, source_name: $source_name, item_count: $sources[0].item_count,
      total_files: $statistics.total_files, total_size: $statistics.total_size,
      unique_content_count: $statistics.unique_content_count, source_count: $statistics.source_count},
    jobs_run: $jobs,
    thumbnails: $thumbnails,
    corpus: ($corpus + {manifest_tsv_sha256: $corpus_manifest_sha256})
  }' > "$ROOT/manifest.json"

step "packing"
find "$INST" \( -name '*-wal' -o -name '*-shm' \) -type f -size 0 -delete
# One tar stream, compressed twice: both archives hold the same bytes.
pack() {
  tar --sparse --sort=name --owner=0 --group=0 --numeric-owner -C "$OUT" -cf "$OUT/demo-library.tar" demo-library
  zstd -T0 -3 -q -f -o "$OUT/demo-library.tar.zst" "$OUT/demo-library.tar"
  gzip -6 -n -c "$OUT/demo-library.tar" > "$OUT/demo-library.tar.gz"
  rm -f "$OUT/demo-library.tar"
}
pack
jq --argjson d "$(du -sb "$DATA" | cut -f1)" --argjson t "$(stat -c %s "$OUT/demo-library.tar.zst")" \
  --argjson g "$(stat -c %s "$OUT/demo-library.tar.gz")" \
  '. + {sizes: {corpus_bytes: .corpus.bytes, data_dir_bytes: $d, tarball_bytes: $t, tarball_gz_bytes: $g}}' "$ROOT/manifest.json" > "$ROOT/manifest.tmp"
mv "$ROOT/manifest.tmp" "$ROOT/manifest.json"
pack
cp "$ROOT/manifest.json" "$OUT/manifest.json"
(cd "$OUT" && sha256sum demo-library.tar.zst | tee demo-library.tar.zst.sha256 && sha256sum demo-library.tar.gz | tee demo-library.tar.gz.sha256)
step "done"
cat "$OUT/manifest.json"
