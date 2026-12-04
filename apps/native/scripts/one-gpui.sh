#!/usr/bin/env bash
# Fails unless the native client's graph holds exactly one gpui, one
# gpui_platform and one gpui_macros, on every target. Two copies of gpui in one
# binary compile, then paint windows without text, so the graph is checked
# rather than assumed. Run from anywhere; CI runs it in client-ci.yml.
set -euo pipefail

cd "$(dirname "$0")/../../.."

tree="$(cargo tree --color never --locked --target all -e normal,build,dev --prefix none --format '{p}' \
	-p sd-native -p sd-native-preview)"

status=0
for crate in gpui gpui_platform gpui_macros; do
	found="$(printf '%s\n' "$tree" | awk -v name="$crate" '$1 == name' | sed 's/ (\*)//g' | sort -u)"
	count="$(printf '%s' "$found" | grep -c . || true)"
	echo "$crate: $count"
	printf '%s\n' "$found" | sed 's/^/  /'
	if [ "$count" -ne 1 ]; then
		echo "::error::the native client resolves $count $crate packages; it must resolve exactly one"
		status=1
	fi
done
exit "$status"
