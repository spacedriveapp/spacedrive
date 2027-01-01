#!/usr/bin/env bash
# Puts the files of a dist directory on the nightly release.
#
#   publish-assets.sh <dist>
#
# Everything is uploaded under a temporary name and digest-checked before any
# live asset changes, so a failed upload leaves the release as it was. Then the
# staged assets are swapped in: binaries and checksums first, nightly.sha and
# the provenance record last. A run that dies before the nightly.sha swap
# leaves the tag, nightly.sha and the record agreeing, which the next run's
# restore.sh repairs. One that dies after it, before the tag moves, is not
# repaired by any run: the gate halts.
#
# A build that adds an asset name the previous record does not list (a new
# platform) is not covered either. If the run dies after that asset is swapped
# in, or while its temporary copy exists, restore.sh refuses (the release holds
# a name the record does not list) and the gate halts on the extra asset. That
# needs manual repair.
#
# Inputs (environment): see assets.sh.

set -u

here=$(cd "$(dirname "$0")" && pwd)
. "$here/assets.sh"
trap 'rm -rf "$assets_work"' EXIT

dist=${1:?usage: publish-assets.sh <dist>}
payload=("$dist"/sd-*)
meta=("$dist/nightly.sha" "$dist/nightly-provenance.json")
for f in "${payload[@]}" "${meta[@]}"; do
  [ -f "$f" ] || { echo "publish-assets: $f is missing"; exit 1; }
done

for f in "${payload[@]}" "${meta[@]}"; do
  stage_asset "$f" || { echo "::error::upload failed; no live asset was changed"; exit 1; }
done

for f in "${payload[@]}"; do
  swap_asset "$f" || exit 1
done

# Assets whose platform no longer builds would otherwise stay on the release
# forever at an old commit; so would what earlier failed uploads left behind.
read_rel || { cat "$ERR"; exit 1; }
while read -r name; do
  [ -e "$dist/$name" ] && continue
  case $name in "nightly.sha$TMP_SUFFIX" | "nightly-provenance.json$TMP_SUFFIX") continue ;; esac
  echo "removing stale asset $name"
  remove_asset "$name" || exit 1
done < <(jq -r '.assets[].name' <<<"$rel")

for f in "${meta[@]}"; do
  swap_asset "$f" || exit 1
done
echo "publish-assets: every asset matches $dist"
