#!/usr/bin/env bash
# sd-server embeds the React web UI, which lives in
# spacedriveapp/spacedrive-interface. This builds apps/web there at the commit
# pinned in apps/server/web-ui.rev and writes the bundle to apps/server/web-dist
# (or the directory given as the first argument), where the server embeds it
# from. It needs bun, at the version the interface repository pins.
#
# To move the pin, write the new spacedrive-interface commit to
# apps/server/web-ui.rev. To embed a local build instead, copy its
# apps/web/dist to apps/server/web-dist yourself.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
rev="$(tr -d '[:space:]' < "$root/apps/server/web-ui.rev")"
out="${1:-$root/apps/server/web-dist}"

if ! command -v bun >/dev/null; then
	echo "error: bun is required to build the web UI (https://bun.sh)" >&2
	exit 1
fi

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

echo "Building the web UI from spacedriveapp/spacedrive-interface@$rev" >&2
curl -fsSL "https://codeload.github.com/spacedriveapp/spacedrive-interface/tar.gz/$rev" |
	tar -xz -C "$work" --strip-components=1
# --ignore-scripts skips the root preinstall guard, which shells out to npx.
(cd "$work" && bun install --frozen-lockfile --ignore-scripts && cd apps/web && bun run build) >&2

rm -rf "$out"
mkdir -p "$(dirname "$out")"
cp -R "$work/apps/web/dist" "$out"
echo "$rev" > "$out/.web-ui-rev"
echo "$out"
