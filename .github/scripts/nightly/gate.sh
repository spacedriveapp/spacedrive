#!/usr/bin/env bash
# Read-only, fail-closed gate that runs before the first mutating call of the
# nightly publish. restore.sh runs before it and can change the release, so the
# gate judges what restore.sh left. The gate itself calls `gh api` GETs only
# (and provenance.sh map, which is also GET only); it never repairs anything.
#
# It checks that the release the previous run left behind is consistent:
#
#   tag target == nightly.sha == release metadata commit == provenance record
#   commit, and the release assets equal the record's asset set exactly.
#
# The record (nightly-provenance.json) is trusted only as far as GitHub
# confirms it: the named run must be nightly.yml on main at the recorded
# commit with successful build jobs, the run's artifact digests must match the
# record, each artifact zip is re-mapped to its files (provenance.sh map), and
# the release asset digests must match those files. A record that is absent,
# expired or unverifiable is reported as "unavailable" and fails red; the gate
# never infers provenance and has no one-time exemption and no input that skips the check.
#
# Every value is read twice. Pass 1 is the early read; pass 2 re-reads
# everything, reusing nothing, immediately before the caller's first mutation,
# and only pass 2 decides. The concurrency group does not exclude manual or API
# writers, and this gate does not make the multi-object release update atomic:
# a run that halted or died midway leaves state that restore.sh repairs when it
# can (see restore.sh); what it does not repair, the next run's gate detects and
# halts on. The gate does not predict whether a later tag push will be
# accepted; the post-push tag check stays the detector for that.
#
# Inputs (environment): GH_REPO, SHA (this run's full commit), NIGHTLY_TAG
# (default nightly), GITHUB_STEP_SUMMARY (optional); gh authenticated.

set -u

here=$(cd "$(dirname "$0")" && pwd)
. "$here/tmp-names.sh"
: "${GH_REPO:?GH_REPO is required}"
TAG=${NIGHTLY_TAG:-nightly}
sha=${SHA:-}
readonly RECORD=nightly-provenance.json
readonly RECOVERY=plans/ci/nightly-tag-mismatch/recovery.md
readonly OWNER="Spacedrive bot (bot id spacedrive), which triages and escalates to the Director"
readonly HEX40='^[0-9a-f]{40}$'

work=$(mktemp -d) || exit 1
trap 'rm -rf "$work"' EXIT

api() { gh api "repos/$GH_REPO/$1" 2>/dev/null; }
dl() { gh api -H "Accept: application/octet-stream" "repos/$GH_REPO/$1" 2>/dev/null; }

problem() { PROBLEMS+=("$1"); }
unavail() { UNAVAIL+=("$1"); }

resolve_tag() {
  local ref t s
  ref=$(api "git/ref/tags/$TAG") || { problem "tag $TAG: ref missing or unreadable"; return 1; }
  t=$(jq -r '.object.type // ""' <<<"$ref" 2>/dev/null)
  s=$(jq -r '.object.sha // ""' <<<"$ref" 2>/dev/null)
  for _ in 1 2 3 4; do
    case $t in
      commit)
        [[ $s =~ $HEX40 ]] && { tag_commit=$s; return 0; }
        break
        ;;
      tag)
        [[ $s =~ $HEX40 ]] || break
        ref=$(api "git/tags/$s") || { problem "tag $TAG: annotated tag object $s unreadable"; return 1; }
        t=$(jq -r '.object.type // ""' <<<"$ref" 2>/dev/null)
        s=$(jq -r '.object.sha // ""' <<<"$ref" 2>/dev/null)
        ;;
      *) break ;;
    esac
  done
  problem "tag $TAG: cannot be resolved to a full commit (last object type '$t')"
  return 1
}

asset_id() {
  jq -r --arg n "$1" '[.assets[]? | select(.name == $n)] | if length == 1 then (.[0].id | tostring) else "" end' <<<"$rel" 2>/dev/null
}

read_release() {
  local id notes n
  rel=$(api "releases/tags/$TAG") || { problem "release $TAG missing or unreadable"; return 1; }
  jq -e '.assets | type == "array"' <<<"$rel" >/dev/null 2>&1 || { problem "release $TAG: unreadable JSON"; return 1; }
  local title body
  title=$(jq -r '.name // ""' <<<"$rel")
  body=$(jq -r '.body // ""' <<<"$rel")
  notes=$(grep -oE 'at [0-9a-f]{40}' <<<"$body" | awk '{print $2}' | sort -u)
  n=$(grep -c . <<<"$notes")
  if [ "$n" -ne 1 ]; then
    problem "release notes name $n commits, expected exactly 1"
  else
    notes_commit=$notes
    [ "$title" = "Nightly ${notes_commit:0:12}" ] \
      || problem "release title '$title' does not match the notes commit $notes_commit"
  fi
  id=$(asset_id nightly.sha)
  if [ -z "$id" ]; then
    problem "release has no nightly.sha asset"
  else
    nightly_sha=$(dl "releases/assets/$id" | tr -d ' \r\n')
    [[ $nightly_sha =~ $HEX40 ]] || { problem "nightly.sha does not hold a full commit"; nightly_sha=""; }
  fi
  return 0
}

verify_record() {
  local rec=$1 rid att repo run jobs arts live recorded id digest exp act d
  jq -e '.artifacts | type == "array" and length > 0' "$rec" >/dev/null 2>&1 \
    || { unavail "record $RECORD is unreadable or lists no artifacts"; return 1; }
  rec_commit=$(jq -r '.commit // ""' "$rec")
  [[ $rec_commit =~ $HEX40 ]] || { unavail "record has no full commit"; rec_commit=""; return 1; }
  rid=$(jq -r '.run_id // ""' "$rec"); att=$(jq -r '.run_attempt // ""' "$rec"); repo=$(jq -r '.repository // ""' "$rec")
  [[ $rid =~ ^[0-9]+$ && $att =~ ^[0-9]+$ ]] || { unavail "record has no usable run id and attempt"; return 1; }
  [ "$repo" = "$GH_REPO" ] || problem "record repository '$repo' is not $GH_REPO"

  run=$(api "actions/runs/$rid") || { unavail "run $rid expired or unreadable"; return 1; }
  jq -e --arg c "$rec_commit" '((.path // "") | split("@")[0]) == ".github/workflows/nightly.yml"
      and .head_branch == "main" and .head_sha == $c
      and (.event == "push" or .event == "workflow_dispatch")' <<<"$run" >/dev/null 2>&1 \
    || problem "run $rid is not nightly.yml on refs/heads/main at $rec_commit ($(jq -r '"path=\(.path) branch=\(.head_branch) event=\(.event) head_sha=\(.head_sha)"' <<<"$run" 2>/dev/null))"

  jobs=$(api "actions/runs/$rid/attempts/$att/jobs?per_page=100") || { unavail "jobs of run $rid attempt $att unreadable"; return 1; }
  jq -e --argjson arts "$(jq -c '[.artifacts[].name]' "$rec")" '
      [.jobs[]? | select(.name | startswith("Build "))] as $b
      | ($b | length) > 0 and all($b[]; .conclusion == "success")
      and all($arts[]; . as $a | any($b[]; .name == ("Build " + ($a | ltrimstr("nightly-")))))' <<<"$jobs" >/dev/null 2>&1 \
    || problem "build jobs of run $rid attempt $att are not all success for the recorded artifacts"

  arts=$(api "actions/runs/$rid/artifacts?per_page=100") || { unavail "artifacts of run $rid unreadable"; return 1; }
  if [ "$(jq '[.artifacts[]? | select((.name | startswith("nightly-")) and .expired)] | length' <<<"$arts" 2>/dev/null)" != 0 ]; then
    unavail "artifacts of run $rid have expired"; return 1
  fi
  live=$(jq -c '[.artifacts[]? | select(.name | startswith("nightly-")) | {name, id, digest}] | sort_by(.name)' <<<"$arts" 2>/dev/null)
  if jq -e 'length == 0 or any(.[]; (.digest // "") == "")' <<<"${live:-[]}" >/dev/null 2>&1; then
    unavail "the artifacts API returned no artifacts or no digest for run $rid"; return 1
  fi
  recorded=$(jq -c '[.artifacts[] | {name, id, digest}] | sort_by(.name)' "$rec")
  [ "$live" = "$recorded" ] || problem "artifact digests of run $rid differ: recorded $recorded, GitHub $live"

  # Zip digest -> payload mapping, re-derived from GitHub, never from the record.
  while read -r id digest; do
    if bash "$here/provenance.sh" map "$id" "$digest" "$work/map.$id" 2>"$work/map.err"; then
      exp=$(jq -r --argjson id "$id" '.artifacts[] | select(.id == $id) | .files[] | "\(.name) \(.sha256)"' "$rec" | LC_ALL=C sort)
      [ "$exp" = "$(cat "$work/map.$id")" ] || problem "artifact $id: files inside the zip differ from the record"
    else
      unavail "$(tr '\n' ' ' < "$work/map.err")"
    fi
  done < <(jq -r '.artifacts[] | "\(.id) \(.digest)"' "$rec")

  # The release assets must equal the recorded set exactly (the record itself
  # is validated through GitHub above and never lists its own hash). The one
  # thing set aside is what a failed upload leaves under a temporary name.
  exp=$(jq -c '[(.artifacts[].files[], .metadata[]) | {name, d: ("sha256:" + .sha256)}] | sort_by(.name)' "$rec")
  act=$(jq -c --arg tmp "$NIGHTLY_TMP_RE" '[.assets[] | select(.name != "'"$RECORD"'" and (.name | test($tmp) | not)) | {name, d: (.digest // "")}] | sort_by(.name)' <<<"$rel")
  if jq -e 'any(.[]; .d == "")' <<<"$act" >/dev/null; then
    unavail "the release API returned no digest for some asset"; return 1
  fi
  d=$(jq -c -n --argjson e "$exp" --argjson a "$act" '
      ($e | map(.name)) as $en | ($a | map(.name)) as $an
      | {missing: ($en - $an), extra: ($an - $en),
         mismatched: [$e[] | . as $x | $a[] | select(.name == $x.name and .d != $x.d) | .name]}')
  [ "$(jq -c 'map(length) | add' <<<"$d")" = 0 ] || problem "release assets differ from the record: $d"
  return 0
}

pass() {
  PROBLEMS=(); UNAVAIL=()
  tag_commit=""; nightly_sha=""; notes_commit=""; rec_commit=""; rel=""
  [[ $sha =~ $HEX40 ]] || problem "github.sha '$sha' is not a full 40-hex commit"
  resolve_tag
  if read_release; then
    local rid
    rid=$(asset_id "$RECORD")
    if [ -z "$rid" ]; then
      unavail "the release has no $RECORD"
    elif dl "releases/assets/$rid" > "$work/record.json" && [ -s "$work/record.json" ]; then
      verify_record "$work/record.json"
    else
      unavail "$RECORD is unreadable"
    fi
  fi
  if [ -n "$tag_commit$nightly_sha$notes_commit$rec_commit" ]; then
    local u
    u=$(printf '%s\n' "$tag_commit" "$nightly_sha" "$notes_commit" "$rec_commit" | sort -u | grep -c .)
    if [ "$u" -ne 1 ] || [ -z "$tag_commit" ] || [ -z "$nightly_sha" ] || [ -z "$notes_commit" ] || [ -z "$rec_commit" ]; then
      problem "commits disagree: tag target '${tag_commit:-unresolved}', nightly.sha '${nightly_sha:-unreadable}', release metadata '${notes_commit:-unreadable}', provenance record '${rec_commit:-unavailable}'"
    fi
  fi
  [ ${#PROBLEMS[@]} -eq 0 ] && [ ${#UNAVAIL[@]} -eq 0 ]
}

halt() {
  {
    echo "## Nightly publish gate: HALT (red). Nothing was published."
    echo "- github.sha (this run): ${sha:-unset}"
    echo "- tag $TAG target: ${tag_commit:-unresolved}"
    echo "- nightly.sha: ${nightly_sha:-unreadable}"
    echo "- release title/notes commit: ${notes_commit:-unreadable}"
    echo "- provenance record commit: ${rec_commit:-unavailable}"
    local x
    for x in "${UNAVAIL[@]}"; do echo "- provenance unavailable: $x"; done
    for x in "${PROBLEMS[@]}"; do echo "- inconsistency: $x"; done
    echo "- workflow files: .github/workflows/nightly.yml, .github/scripts/nightly/gate.sh, .github/scripts/nightly/provenance.sh"
    echo "- owner: $OWNER"
    [ ${#UNAVAIL[@]} -eq 0 ] || echo "- the way out is $RECOVERY (a separately approved recovery publish); no run repairs this and no input skips the check"
  } | tee -a "${GITHUB_STEP_SUMMARY:-/dev/null}"
  echo "::error::nightly publish gate halted, nothing was published (see the summary)"
  exit 1
}

pass || echo "gate pass 1 (early read): not consistent, re-reading before deciding"
pass || halt
echo "gate passed: tag, nightly.sha, release metadata and provenance record all name ${tag_commit}; assets match the record"
