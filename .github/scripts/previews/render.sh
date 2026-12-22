#!/usr/bin/env bash
# Renders every scene, in dark and light at the wide and narrow viewports, into
# the directory given as $1. Run from the repository root.
#
# Needs PREVIEW_LIBRARY (the unpacked demo library) and PREVIEW_DAEMON (an
# sd-daemon binary). The command and its flags are the contract in
# apps/native/PREVIEWS.md.
set -euo pipefail

out="${1:?usage: render.sh <out-dir>}"

rm -rf "$out"
mkdir -p "$out"

(cd apps/native && cargo build -p sd-native-preview --locked)
apps/native/target/debug/sd-native-preview render \
	--library "$PREVIEW_LIBRARY" \
	--daemon "$PREVIEW_DAEMON" \
	--theme both --viewport wide --viewport narrow \
	--out "$out" > /dev/null
