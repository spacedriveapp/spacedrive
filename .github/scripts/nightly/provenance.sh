#!/usr/bin/env bash
# Build-to-artifact provenance for the nightly release.
#
# An asset plus its `.sha256` proves byte integrity only, never which commit
# built it. The record `nightly-provenance.json` ties the published payload to
# a run: gate.sh verifies it against GitHub (the run, its build jobs, the
# artifacts API digests and the release asset digests), never against the
# file's own claims.
#
# An Actions artifact digest is the digest of the *zip*, not of the files in
# it. The mapping is therefore verified, not assumed: `map` downloads the zip,
# checks its sha256 against the digest the artifacts API reports, and only then
# lists the sha256 of each file inside. The record keeps both levels
# (artifact digest, per-file digests). The metadata assets (`nightly.sha`, and
# the record itself) are not payload: the record never lists its own hash.
#
#   provenance.sh map <artifact-id> <sha256:digest> <out-file> [<files-dir>]
#       read-only; writes "<name> <sha256>" lines, sorted, for the zip's files,
#       and copies those files into <files-dir> when one is given
#   provenance.sh build
#       env: GH_REPO RUN_ID RUN_ATTEMPT SHA DIST OUT; reads the Actions API
#       (GET only), writes $OUT; nothing on GitHub is changed
#
# This record does not make the multi-object release update atomic.

set -u

sha256_of() {
  if command -v sha256sum >/dev/null; then sha256sum "$1" | cut -d' ' -f1; else shasum -a 256 "$1" | cut -d' ' -f1; fi
}

die() { echo "provenance: $*" >&2; exit 1; }

map_artifact() {
  local id=$1 want=$2 out=$3 keep=${4:-}
  [[ $id =~ ^[0-9]+$ ]] || die "bad artifact id"
  [[ $want =~ ^sha256:[0-9a-f]{64}$ ]] || die "artifact $id: no usable digest from the artifacts API"
  local tmp
  tmp=$(mktemp -d) || die "mktemp failed"
  mkdir "$tmp/zip" "$tmp/files"
  gh api "repos/$GH_REPO/actions/artifacts/$id/zip" > "$tmp/zip/a.zip" 2>/dev/null \
    || { rm -rf "$tmp"; die "artifact $id: zip not readable"; }
  local got
  got="sha256:$(sha256_of "$tmp/zip/a.zip")"
  [ "$got" = "$want" ] || { rm -rf "$tmp"; die "artifact $id: zip digest $got differs from API digest $want"; }
  unzip -q "$tmp/zip/a.zip" -d "$tmp/files" || { rm -rf "$tmp"; die "artifact $id: unzip failed"; }
  : > "$out"
  local f name
  while IFS= read -r -d '' f; do
    name=${f#"$tmp/files/"}
    [[ $name =~ ^[A-Za-z0-9._-]+$ ]] || { rm -rf "$tmp"; die "artifact $id: unexpected entry '$name'"; }
    [ -f "$f" ] && [ ! -L "$f" ] || { rm -rf "$tmp"; die "artifact $id: '$name' is not a regular file"; }
    echo "$name $(sha256_of "$f")" >> "$out"
    [ -z "$keep" ] || cp "$f" "$keep/$name" || { rm -rf "$tmp"; die "artifact $id: cannot copy '$name'"; }
  done < <(find "$tmp/files" -mindepth 1 -print0)
  LC_ALL=C sort -o "$out" "$out"
  [ -s "$out" ] || { rm -rf "$tmp"; die "artifact $id: empty"; }
  rm -rf "$tmp"
}

build_record() {
  : "${GH_REPO:?}" "${RUN_ID:?}" "${RUN_ATTEMPT:?}" "${SHA:?}" "${DIST:?}" "${OUT:?}"
  [[ $SHA =~ ^[0-9a-f]{40}$ ]] || die "SHA is not a full commit"
  local arts
  arts=$(gh api "repos/$GH_REPO/actions/runs/$RUN_ID/artifacts?per_page=100" 2>/dev/null) || die "cannot list artifacts of run $RUN_ID"
  local tmp
  tmp=$(mktemp -d)
  local list="$tmp/list"
  jq -r '.artifacts[] | select(.name | startswith("nightly-")) | select(.expired == false) | "\(.id) \(.name) \(.digest // "")"' <<<"$arts" | LC_ALL=C sort -k2 > "$list" \
    || die "unreadable artifact list"
  [ -s "$list" ] || die "run $RUN_ID has no nightly-* artifacts"
  echo '[]' > "$tmp/artifacts.json"
  local id name digest n=0
  : > "$tmp/payload-names"
  while read -r id name digest; do
    map_artifact "$id" "$digest" "$tmp/map" || exit 1
    while read -r fname fsha; do
      [ -f "$DIST/$fname" ] || die "artifact $name file $fname is not in $DIST"
      [ "$(sha256_of "$DIST/$fname")" = "$fsha" ] || die "$DIST/$fname differs from the file inside artifact $name"
      echo "$fname" >> "$tmp/payload-names"
    done < "$tmp/map"
    jq --arg name "$name" --argjson id "$id" --arg digest "$digest" \
      --rawfile map "$tmp/map" \
      '. + [{name: $name, id: $id, digest: $digest, files: ($map | split("\n") | map(select(length > 0) | split(" ") | {name: .[0], sha256: .[1]}))}]' \
      "$tmp/artifacts.json" > "$tmp/artifacts.next" && mv "$tmp/artifacts.next" "$tmp/artifacts.json"
    n=$((n + 1))
  done < "$list"
  [ -z "$(LC_ALL=C sort "$tmp/payload-names" | uniq -d)" ] || die "a payload name appears in two artifacts"
  # dist holds exactly the payload plus the metadata assets.
  local f
  for f in "$DIST"/*; do
    f=${f##*/}
    case $f in
      nightly.sha | nightly-provenance.json) ;;
      *) grep -qxF "$f" "$tmp/payload-names" || die "$DIST/$f is in no artifact" ;;
    esac
  done
  [ -f "$DIST/nightly.sha" ] || die "$DIST/nightly.sha missing"
  [ "$(tr -d '\n' < "$DIST/nightly.sha")" = "$SHA" ] || die "$DIST/nightly.sha does not name $SHA"
  jq -n --arg commit "$SHA" --argjson run_id "$RUN_ID" --argjson run_attempt "$RUN_ATTEMPT" \
    --arg repo "$GH_REPO" --slurpfile artifacts "$tmp/artifacts.json" \
    --arg shasum "$(sha256_of "$DIST/nightly.sha")" \
    '{schema: 1, repository: $repo, run_id: $run_id, run_attempt: $run_attempt, commit: $commit,
      artifacts: $artifacts[0], metadata: [{name: "nightly.sha", sha256: $shasum}]}' > "$OUT" \
    || die "cannot write $OUT"
  rm -rf "$tmp"
  echo "wrote $OUT: run $RUN_ID attempt $RUN_ATTEMPT, commit $SHA, $n artifacts"
}

case ${1:-} in
  map) shift; : "${GH_REPO:?}"; [ $# -eq 3 ] || [ $# -eq 4 ] || die "usage: map <id> <digest> <out> [<files-dir>]"; map_artifact "$@" ;;
  build) build_record ;;
  *) die "usage: provenance.sh map|build" ;;
esac
