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
# This run's own temporary names are never stale: a rename keeps the asset id,
# so a read that lags behind the last swap still lists <name>$TMP_SUFFIX, and
# deleting that id would delete the live asset. Every staged file has been
# swapped in by now (or the run has already exited), so nothing of it is left
# to clean up. The name is skipped only when it is a file of this dist.
read_rel || { cat "$ERR"; exit 1; }
while read -r name; do
  [ -e "$dist/$name" ] && continue
  case $name in *"$TMP_SUFFIX") [ -e "$dist/${name%"$TMP_SUFFIX"}" ] && continue ;; esac
  echo "removing stale asset $name"
  remove_asset "$name" || exit 1
done < <(jq -r '.assets[].name' <<<"$rel")

# Nothing above reads the release back after the last change, and a delete that
# answered 404 may have left an asset in place. Before nightly.sha and the
# record move (and with them the title and the tag), the binaries and checksums
# on the release must be exactly this dist's: none missing, none extra, no
# leftover temporary copy of them. The two metadata files are not compared by
# name here: their live copies are the previous build's, and their staged
# copies are checked by their swap. A read that lags is retried like every
# other call: up to 5 reads, 10, 20, 40 and 80 seconds apart.
expected=$(for f in "${payload[@]}"; do echo "${f##*/}"; done | LC_ALL=C sort)
_verify_once() {
  local got missing extra m
  read_rel || return 1
  got=$(jq -r --arg s "$TMP_SUFFIX" '.assets[].name
    | select(. != "nightly.sha" and . != "nightly-provenance.json"
             and . != "nightly.sha" + $s and . != "nightly-provenance.json" + $s)' <<<"$rel" | LC_ALL=C sort)
  missing=$(comm -13 <(echo "$got") <(echo "$expected") | tr '\n' ' ')
  extra=$(comm -23 <(echo "$got") <(echo "$expected") | tr '\n' ' ')
  for m in "${meta[@]}"; do
    [ -n "$(rel_id "${m##*/}$TMP_SUFFIX")" ] || missing="$missing ${m##*/}$TMP_SUFFIX"
  done
  [ -z "$missing$extra" ] && return 0
  echo "release assets do not match $dist: missing [${missing% }] extra [${extra% }]" > "$ERR"
  return 75
}
with_retry "check the asset set" _verify_once || {
  echo "::error::the release assets do not match $dist; nightly.sha, the record, the title and the tag are not moved"
  exit 1
}

for f in "${meta[@]}"; do
  swap_asset "$f" || exit 1
done
echo "publish-assets: every binary and checksum matches $dist; metadata swapped"
