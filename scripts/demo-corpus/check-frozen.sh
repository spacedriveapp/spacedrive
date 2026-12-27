#!/usr/bin/env bash
# Prove a build still opens the frozen public demo library.
#
#   check-frozen.sh <bin-dir> <work-dir>
#
# <bin-dir> holds sd-cli and sd-daemon built from this checkout. Downloads the
# release assets into <work-dir>/assets (kept if already there), verifies them
# against the digests pinned in expectation-schema8.json, unpacks a writable
# copy and runs the build's daemon on it. The fixed content must be there
# before and after a restart, and the copy's store must reach the build's
# schema, leaving a sound schema 8 backup when that is an upgrade.
#
# SD_DEMO_BASE overrides where the assets are downloaded from.
# SD_DEMO_INSTANCE (default demo) renames the copy's instance, which picks the
# daemon's port, for a machine that is already running one.
set -euo pipefail

BIN=$(cd "${1:?bin dir}" && pwd)
mkdir -p "${2:?work dir}"
WORK=$(cd "$2" && pwd)
HERE=$(cd "$(dirname "$0")" && pwd)
BASE=${SD_DEMO_BASE:-https://github.com/spacedriveapp/spacedrive/releases/download/demo-library}
INSTANCE=${SD_DEMO_INSTANCE:-demo}
ASSETS="$WORK/assets"
COPY="$WORK/copy"
DATA="$COPY/demo-library/data"
CORPUS="$COPY/demo-library/corpus"
for binary in sd-cli sd-daemon; do
  [ -x "$BIN/$binary" ] || { echo "no $BIN/$binary" >&2; exit 1; }
done

expect() { python3 "$HERE/expect.py" "$@"; }
sd() { "$BIN/sd-cli" --data-dir "$DATA" --instance "$INSTANCE" "$@"; }

mkdir -p "$ASSETS"
for name in demo-library.tar.gz demo-library.tar.zst manifest.json; do
  [ -f "$ASSETS/$name" ] && continue
  curl -fsSL --retry 3 -o "$ASSETS/$name.part" "$BASE/$name"
  mv "$ASSETS/$name.part" "$ASSETS/$name"
done
expect assets "$ASSETS"

[ -d "$COPY" ] && chmod -R u+w "$COPY"
rm -rf "$COPY"
mkdir -p "$COPY"
tar -xzf "$ASSETS/demo-library.tar.gz" -C "$COPY"
[ "$INSTANCE" = demo ] || mv "$DATA/instances/demo" "$DATA/instances/$INSTANCE"
chmod -R a-w "$CORPUS"

stop() {
  sd stop >/dev/null 2>&1 || true
  for _ in $(seq 60); do
    pgrep -f -- "--data-dir $DATA" >/dev/null || return 0
    sleep 1
  done
  echo "the daemon did not stop" >&2
  return 1
}
finish() {
  status=$?
  if [ "$status" != 0 ]; then
    echo "--- daemon log" >&2
    find "$DATA" -path '*logs*' -type f -exec tail -n 20 {} + >&2 || true
  fi
  stop || true
  chmod -R u+w "$COPY" 2>/dev/null || true
}
trap finish EXIT

start() {
  sd start --no-default-sources
  for _ in $(seq 60); do sd status >/dev/null 2>&1 && return 0; sleep 1; done
  echo "the daemon did not answer" >&2
  return 1
}

check() {
  echo "=== $1"
  expect content --cli "$BIN/sd-cli" --data-dir "$DATA" --instance "$INSTANCE" --corpus "$CORPUS"
}

start
sd sources relocate "Demo Home" "$CORPUS"
check "first open"
stop
expect schema --instance-dir "$DATA/instances/$INSTANCE"
start
check "after a restart"
stop
expect schema --instance-dir "$DATA/instances/$INSTANCE"
expect assets "$ASSETS"
echo "FROZEN LIBRARY CHECK PASSED"
