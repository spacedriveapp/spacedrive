#!/usr/bin/env bash
# Renders every preview scene into the directory given as $1.
#
# PREVIEW_STUB=1 writes two dummy PNGs instead, so the gallery plumbing can be
# proven before the real renderer is wired in.
set -euo pipefail

out="${1:?usage: render.sh <out-dir>}"
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

rm -rf "$out"
mkdir -p "$out"

if [ "${PREVIEW_STUB:-}" = "1" ]; then
	python3 "$here/stub.py" "$out"
	exit 0
fi

cargo run -p sd-native --bin spacedrive-native --locked -- preview --all --out-dir "$out"
