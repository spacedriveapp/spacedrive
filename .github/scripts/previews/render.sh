#!/usr/bin/env bash
# Renders every scene, in dark and light at the wide and narrow viewports, into
# the directory given as $1. Run from the repository root.
#
# Needs PREVIEW_LIBRARY (the unpacked demo library) and PREVIEW_DAEMON (an
# sd-daemon binary). The command and its flags are the contract in
# apps/native/PREVIEWS.md.
#
# Prints the path of the sd-native-preview binary it rendered with on stdout,
# so callers never work the target directory out themselves.
set -euo pipefail

out="${1:?usage: render.sh <out-dir>}"

rm -rf "$out"
mkdir -p "$out"

(cd apps/native && cargo build -p sd-native-preview --locked >&2)
# Ask cargo where it built. At a merge base from before apps/native became its
# own workspace the binary lands in the root target/, and a stale head binary
# left in the gitignored apps/native/target/ would otherwise render the
# "before" set with head code.
target_dir=$(cd apps/native && cargo metadata --no-deps --format-version 1 | jq -r .target_directory)
bin="$target_dir/debug/sd-native-preview"
"$bin" render \
	--library "$PREVIEW_LIBRARY" \
	--daemon "$PREVIEW_DAEMON" \
	--theme both --viewport wide --viewport narrow \
	--out "$out" > /dev/null

echo "$bin"
