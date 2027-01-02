#!/usr/bin/env bash
# Repairs a half-updated nightly release before gate.sh runs.
#
# It acts only when the tag target, nightly.sha and the provenance record name
# one commit and GitHub confirms the record (the same checks gate.sh makes of
# the run, its build jobs and its artifacts). Then it re-uploads the assets
# that are missing or differ from the record, from that run's artifacts, after
# every file's sha256 has matched the record, and resets the title and notes to
# that commit. It never moves the tag and never publishes another commit.
#
# It does not decide anything: gate.sh runs next, unchanged. So a refusal or a
# failed repair also exits 0, changes nothing further and lets the gate halt
# with its own report.
#
# Inputs (environment): GH_REPO, RUN_ID, RUN_ATTEMPT, NIGHTLY_TAG (default
# nightly), GITHUB_STEP_SUMMARY (optional); gh authenticated.

set -u

here=$(cd "$(dirname "$0")" && pwd)
. "$here/assets.sh"
. "$here/tmp-names.sh"
trap 'rm -rf "$assets_work"' EXIT
work=$assets_work
readonly RECORD=nightly-provenance.json
readonly HEX40='^[0-9a-f]{40}$'

say() { echo "nightly restore: $*" | tee -a "${GITHUB_STEP_SUMMARY:-/dev/null}"; }
finish() { say "$*"; exit 0; }
refuse() {
  echo "::warning::nightly restore refused: $*"
  finish "refused, nothing was changed: $*"
}
incomplete() {
  echo "::warning::nightly restore did not finish: $*"
  finish "did not finish: $*"
}

api() { gh api "repos/$GH_REPO/$1" 2>/dev/null; }
dl() { gh api -H "Accept: application/octet-stream" "repos/$GH_REPO/releases/assets/$1" 2>/dev/null; }

edit_release() {
  gh release edit "$TAG" --prerelease --title "$title" --notes-file "$work/notes.md" >/dev/null 2>"$ERR"
}

# --- the three commits ------------------------------------------------------
ref=$(api "git/ref/tags/$TAG") || refuse "tag $TAG is missing or unreadable"
for _ in 1 2 3 4; do
  [ "$(jq -r '.object.type // ""' <<<"$ref")" = tag ] || break
  ref=$(api "git/tags/$(jq -r .object.sha <<<"$ref")") || refuse "annotated tag object is unreadable"
done
[ "$(jq -r '.object.type // ""' <<<"$ref")" = commit ] || refuse "tag $TAG does not resolve to a commit"
tag_commit=$(jq -r '.object.sha // ""' <<<"$ref")

read_rel && jq -e '.assets | type == "array"' <<<"$rel" >/dev/null 2>&1 \
  || refuse "release $TAG is missing or unreadable"
id=$(rel_id nightly.sha)
[ -n "$id" ] || refuse "the release has no nightly.sha"
nightly_sha=$(dl "$id" | tr -d ' \r\n')
id=$(rel_id "$RECORD")
[ -n "$id" ] || refuse "the release has no $RECORD"
rec=$work/record.json
dl "$id" > "$rec" || refuse "$RECORD is unreadable"
jq -e '(.artifacts | type == "array" and length > 0) and ([.metadata[].name] == ["nightly.sha"])' "$rec" >/dev/null 2>&1 \
  || refuse "$RECORD is unreadable or incomplete"
commit=$(jq -r '.commit // ""' "$rec")
[[ $commit =~ $HEX40 ]] || refuse "the record has no full commit"
[ "$tag_commit" = "$commit" ] && [ "$nightly_sha" = "$commit" ] \
  || refuse "commits disagree: tag target '$tag_commit', nightly.sha '$nightly_sha', provenance record '$commit'"

# --- what differs from the record --------------------------------------------
jq -r '(.artifacts[].files[], .metadata[]) | "\(.name) \(.sha256)"' "$rec" > "$work/want"
damaged=()
while read -r name sum; do
  [ "$(rel_digest "$name")" = "sha256:$sum" ] || damaged+=("$name")
done < "$work/want"
title="Nightly ${commit:0:12}"
named=$(jq -r '.body // ""' <<<"$rel" | grep -oE 'at [0-9a-f]{40}' | awk '{print $2}' | sort -u)
retitle=0
[ "$(jq -r '.name // ""' <<<"$rel")" = "$title" ] && [ "$named" = "$commit" ] || retitle=1
[ ${#damaged[@]} -gt 0 ] || [ "$retitle" = 1 ] || finish "the release matches its record, nothing to restore"

extra=$(jq -r --arg re "$NIGHTLY_TMP_RE" --arg rec "$RECORD" --rawfile want "$work/want" '
  ($want | split("\n") | map(split(" ")[0])) as $w
  | [.assets[].name | select(. != $rec and (test($re) | not) and (. as $n | $w | index($n) | not))]
  | join(" ")' <<<"$rel")
[ -z "$extra" ] || refuse "the release has assets the record does not list: $extra"

# --- verify the record against GitHub ----------------------------------------
[ "$(jq -r '.repository // ""' "$rec")" = "$GH_REPO" ] || refuse "the record is for another repository"
rid=$(jq -r '.run_id // ""' "$rec"); att=$(jq -r '.run_attempt // ""' "$rec")
[[ $rid =~ ^[0-9]+$ && $att =~ ^[0-9]+$ ]] || refuse "the record has no usable run id and attempt"
run=$(api "actions/runs/$rid") || refuse "run $rid expired or unreadable"
jq -e --arg c "$commit" '((.path // "") | split("@")[0]) == ".github/workflows/nightly.yml"
    and .head_branch == "main" and .head_sha == $c
    and (.event == "push" or .event == "workflow_dispatch")' <<<"$run" >/dev/null 2>&1 \
  || refuse "run $rid is not nightly.yml on refs/heads/main at $commit"
jobs=$(api "actions/runs/$rid/attempts/$att/jobs?per_page=100") || refuse "jobs of run $rid are unreadable"
jq -e --argjson arts "$(jq -c '[.artifacts[].name]' "$rec")" '
    [.jobs[]? | select(.name | startswith("Build "))] as $b
    | ($b | length) > 0 and all($b[]; .conclusion == "success")
    and all($arts[]; . as $a | any($b[]; .name == ("Build " + ($a | ltrimstr("nightly-")))))' <<<"$jobs" >/dev/null 2>&1 \
  || refuse "build jobs of run $rid attempt $att are not all success"
arts=$(api "actions/runs/$rid/artifacts?per_page=100") || refuse "artifacts of run $rid are unreadable"
jq -e '[.artifacts[] | select((.name | startswith("nightly-")) and .expired)] == []' <<<"$arts" >/dev/null 2>&1 \
  || refuse "artifacts of run $rid have expired"
live=$(jq -c '[.artifacts[] | select(.name | startswith("nightly-")) | {name, id, digest}] | sort_by(.name)' <<<"$arts")
[ "$live" = "$(jq -c '[.artifacts[] | {name, id, digest}] | sort_by(.name)' "$rec")" ] \
  || refuse "artifacts of run $rid differ from the record"

# --- the files, every hash checked before the first change -------------------
files=$work/files
mkdir "$files"
while read -r id digest; do
  bash "$here/provenance.sh" map "$id" "$digest" "$work/map" "$files" 2>"$work/map.err" \
    || refuse "$(tr '\n' ' ' < "$work/map.err")"
  [ "$(jq -r --argjson id "$id" '.artifacts[] | select(.id == $id) | .files[] | "\(.name) \(.sha256)"' "$rec" | LC_ALL=C sort)" = "$(cat "$work/map")" ] \
    || refuse "artifact $id: files inside the zip differ from the record"
done < <(jq -r '.artifacts[] | "\(.id) \(.digest)"' "$rec")
printf '%s\n' "$commit" > "$files/nightly.sha"
while read -r name sum; do
  [ -f "$files/$name" ] && [ "$(sha256_of "$files/$name")" = "$sum" ] \
    || refuse "$name: the file does not match the record's sha256"
done < "$work/want"

# --- repair -------------------------------------------------------------------
say "restoring $commit from run $rid: ${#damaged[@]} asset(s): ${damaged[*]-}"
for name in ${damaged[@]+"${damaged[@]}"}; do
  stage_asset "$files/$name" || incomplete "upload of $name failed, no live asset was changed"
done
for name in ${damaged[@]+"${damaged[@]}"}; do
  swap_asset "$files/$name" || incomplete "replacing $name failed"
done
if [ "$retitle" = 1 ]; then
  bash "$here/notes.sh" "$commit" "$work/notes.md"
  with_retry "reset title and notes" edit_release || incomplete "the title and notes were not reset"
fi
finish "done, gate.sh decides next"
