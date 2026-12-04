#!/usr/bin/env bash
# Render previews on Linux with no GPU and no display: Xvfb for the X server,
# Mesa's lavapipe for Vulkan. Arguments go to `sd-native-preview`.
#
#   apps/native/scripts/preview-linux.sh list
#   apps/native/scripts/preview-linux.sh render --out previews
#   apps/native/scripts/preview-linux.sh render --scene photos-grid --theme light --viewport narrow --out previews
#   apps/native/scripts/preview-linux.sh compare before.png after.png --out compare.png
#
# For render, without --library it uses the published demo library, and
# without --daemon it uses sd-daemon from target/ or PATH, else the nightly
# release's. Downloads are kept in ${SD_PREVIEW_CACHE:-~/.cache/sd-preview},
# the demo library under its sha256. Installs the packages it needs
# with apt-get when they are missing. Linux output is for a quick look: text
# is set in the fonts installed here, and macOS is the platform of record.

set -euo pipefail
# A failed step inside "$(demo_library)" or "$(nightly ...)" fails the script.
# Keep such calls out of "||" and "if", where Bash ignores errexit.
shopt -s inherit_errexit

repo="$(cd "$(dirname "$0")/../../.." && pwd)"
cache="${SD_PREVIEW_CACHE:-$HOME/.cache/sd-preview}"
mkdir -p "$cache"

packages=(
	xvfb xauth mesa-vulkan-drivers libvulkan1 fonts-dejavu-core zstd curl
	build-essential clang cmake pkg-config libssl-dev
	libasound2-dev libfontconfig-dev libglib2.0-dev
	libwayland-dev libx11-xcb-dev libxcb1-dev
	libxkbcommon-dev libxkbcommon-x11-dev libva-dev libvulkan-dev
)
missing=()
for package in "${packages[@]}"; do
	dpkg-query -W -f='${Status}' "$package" 2>/dev/null | grep -q "ok installed" || missing+=("$package")
done
if [ ${#missing[@]} -gt 0 ]; then
	echo "installing ${missing[*]}" >&2
	sudo=""
	[ "$(id -u)" -ne 0 ] && sudo="sudo"
	$sudo apt-get update -qq
	DEBIAN_FRONTEND=noninteractive $sudo apt-get install -y -qq --no-install-recommends "${missing[@]}" >/dev/null
fi

args=("$@")
has() {
	local flag
	for flag in "${args[@]}"; do [ "$flag" = "$1" ] && return 0; done
	return 1
}

arch="$(uname -m)"
nightly() {
	local asset="$1"
	if [ ! -x "$cache/$asset" ]; then
		echo "downloading $asset from the nightly release" >&2
		local base="https://github.com/spacedriveapp/spacedrive/releases/download/nightly"
		local sha
		sha="$(curl -fsSL "$base/$asset.sha256" | cut -d' ' -f1)"
		curl -fsSL -o "$cache/$asset.part" "$base/$asset"
		echo "$sha  $cache/$asset.part" | sha256sum -c --quiet - >&2
		chmod +x "$cache/$asset.part"
		mv "$cache/$asset.part" "$cache/$asset"
	fi
	echo "$cache/$asset"
}

# The demo library, downloaded and unpacked once per published version.
demo_library() {
	local base="https://github.com/spacedriveapp/spacedrive/releases/download/demo-library"
	local sha
	sha="$(curl -fsSL "$base/demo-library.tar.zst.sha256" | cut -d' ' -f1)"
	local dir="$cache/demo-library-$sha"
	if [ ! -f "$dir/demo-library/repoint.py" ]; then
		echo "downloading the demo library ($sha)" >&2
		# Unpacked beside the cache entry and moved in only once it checks
		# out, so a failed or interrupted download never looks finished.
		local part="$dir.part"
		rm -rf "$dir" "$part" && mkdir -p "$part"
		curl -fsSL -o "$part/demo-library.tar.zst" "$base/demo-library.tar.zst"
		echo "$sha  $part/demo-library.tar.zst" | sha256sum -c --quiet - >&2
		zstd -dc "$part/demo-library.tar.zst" | tar -xf - -C "$part"
		rm "$part/demo-library.tar.zst"
		mv "$part" "$dir"
	fi
	echo "$dir/demo-library"
}

if [ "${1:-}" = "render" ]; then
	if ! has --daemon; then
		daemon=""
		for candidate in "$repo/target/debug/sd-daemon" "$repo/target/release/sd-daemon" "$(command -v sd-daemon || true)"; do
			if [ -n "$candidate" ] && [ -x "$candidate" ]; then
				daemon="$candidate"
				break
			fi
		done
		if [ -z "$daemon" ]; then
			daemon="$(nightly "sd-daemon-linux-$arch")"
		fi
		args+=(--daemon "$daemon")
	fi
	if ! has --library; then
		library="$(demo_library)"
		args+=(--library "$library")
	fi
fi

(cd "$repo" && cargo build -p sd-native-preview --locked >&2)

icd="$(ls /usr/share/vulkan/icd.d/lvp_icd*.json 2>/dev/null | head -n 1 || true)"
if [ -z "$icd" ]; then
	echo "no lavapipe ICD in /usr/share/vulkan/icd.d; is mesa-vulkan-drivers installed?" >&2
	exit 1
fi

# The screen must hold the whole window at its scale: 2560x1600 at 2x fits.
exec xvfb-run -a -s "-screen 0 5120x3200x24 -nolisten tcp" \
	env VK_ICD_FILENAMES="$icd" WGPU_BACKEND=vulkan \
	"$repo/target/debug/sd-native-preview" "${args[@]}"
