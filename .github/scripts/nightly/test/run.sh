#!/usr/bin/env bash
# Mock-only tests for the nightly publish gates. `gh`, `git` and `sleep` are
# shims on PATH that record every call; GH_TOKEN is unset, so nothing can reach
# GitHub. Every case asserts the recorded count of mutating calls.
set -u
here=$(cd "$(dirname "$0")" && pwd)
nd=$(cd "$here/.." && pwd)
wf=$(cd "$here/../../../workflows" && pwd)
unset GH_TOKEN GITHUB_TOKEN
fail=0
tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
NEW=929b1e90aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa
OLD=bf14e1c4bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb
STALE=e6203afe0000000000000000000000000000000f

mutating() {  # count calls that could change GitHub state
  grep -cE '^git (push|tag|update-ref)|^gh release (create|edit|upload|delete|delete-asset)|^gh api .*(-X|--method) *(POST|PUT|PATCH|DELETE)|^gh api .*(-f|-F|--field|--input) ' "$MOCK_LOG" 2>/dev/null || true
}
ok() { echo "ok   $1"; }
bad() { echo "FAIL $1"; fail=$((fail + 1)); }

# gate <name> <expect pass|halt> <scenario-json> [grep pattern in output]...
gate() {
  local name=$1 expect=$2 sc=$3; shift 3
  export MOCK_S=$tmp/s MOCK_LOG=$tmp/log; rm -rf "$MOCK_S"; : > "$MOCK_LOG"
  python3 -I "$here/mkstate.py" "$MOCK_S" "$sc" || { bad "$name: fixture"; return; }
  local out rc
  out=$(PATH="$here/bin:$PATH" GH_REPO=o/r SHA=${SHA_OVERRIDE:-$NEW} GITHUB_STEP_SUMMARY=$tmp/summary bash "$nd/gate.sh" 2>&1); rc=$?
  local m; m=$(mutating); local why=""
  [ "$m" = 0 ] || why="$why mutating=$m"
  if [ "$expect" = pass ]; then [ $rc = 0 ] || why="$why rc=$rc"; else [ $rc != 0 ] || why="$why rc=0"; fi
  local p; for p in "$@"; do grep -qiE -- "$p" <<<"$out" || why="$why missing[$p]"; done
  if [ "$expect" = halt ]; then
    grep -q "owner: Spacedrive bot" <<<"$out" || why="$why no-owner"
  fi
  if [ -z "$why" ]; then ok "$name"; else bad "$name:$why"; echo "$out" | sed 's/^/     | /'; fi
}

echo "== gate.sh =="
gate "consistent release passes (workflow diff irrelevant)" pass '{}' "gate passed"
gate "annotated tag resolves to its commit" pass '{"annotated":true}' "gate passed"
gate "record-less release halts, names recovery.md" halt '{"no_record":true}' "provenance unavailable" "recovery\.md"
gate "second run in the same record-less state halts too" halt '{"no_record":true}' "provenance unavailable" "recovery\.md"

# SD-88: a release that predates the provenance record (the live release last
# published at a8f346ec, before nightly-provenance.json existed). The Director
# ruled that the gate fails closed on it: no first-run exemption. Do not "fix"
# this case in gate.sh; changing it means changing these tests on purpose.
# Here the tag, nightly.sha and the release metadata all agree and only the
# record is absent, so the missing record must be the one and only reason.
predates_record() {  # <name> <expect pass|halt> <scenario-json>
  local name=$1 expect=$2 sc=$3 out rc why="" m
  export MOCK_S=$tmp/s MOCK_LOG=$tmp/log; rm -rf "$MOCK_S"; : > "$MOCK_LOG"
  python3 -I "$here/mkstate.py" "$MOCK_S" "$sc" || { bad "$name: fixture"; return; }
  out=$(PATH="$here/bin:$PATH" GH_REPO=o/r SHA=$NEW GITHUB_STEP_SUMMARY=$tmp/summary bash "$nd/gate.sh" 2>&1); rc=$?
  m=$(mutating); [ "$m" = 0 ] || why="$why mutating=$m"
  if [ "$expect" = halt ]; then
    [ $rc != 0 ] || why="$why rc=0"
    grep -qF -- "provenance unavailable: the release has no nightly-provenance.json" <<<"$out" || why="$why missing-reason"
    grep -qF -- "::error::nightly publish gate halted" <<<"$out" || why="$why no-red-error"
    grep -qF -- "- tag nightly target: $OLD" <<<"$out" || why="$why tag-line"
    grep -qF -- "- nightly.sha: $OLD" <<<"$out" || why="$why nightly.sha-line"
    grep -qF -- "- release title/notes commit: $OLD" <<<"$out" || why="$why notes-line"
    # The only inconsistency is the derived one: three commits agree, the record is absent.
    [ "$(grep -cF -- "- inconsistency:" <<<"$out")" = 1 ] || why="$why inconsistency-count"
    grep -qF -- "- inconsistency: commits disagree: tag target '$OLD', nightly.sha '$OLD', release metadata '$OLD', provenance record 'unavailable'" <<<"$out" || why="$why inconsistency-line"
    grep -qF -- "provenance record commit: unavailable" <<<"$out" || why="$why record-line"
    grep -qF -- "gate passed" <<<"$out" && why="$why passed"
  else
    [ $rc = 0 ] || why="$why rc=$rc"
    grep -qF -- "gate passed: tag, nightly.sha, release metadata and provenance record all name $OLD" <<<"$out" || why="$why missing-pass"
    grep -qF -- "provenance unavailable" <<<"$out" && why="$why unexpected-unavailable"
  fi
  if [ -z "$why" ]; then ok "$name"; else bad "$name:$why"; echo "$out" | sed 's/^/     | /'; fi
}
predates_record "release predating the record (tag, nightly.sha, metadata agree) halts red, no mutation" halt '{"no_record":true}'
predates_record "same release with a valid record for that commit passes the provenance step" pass '{}'
gate "today's state: tag e6203afe, manifest+metadata 929b1e90" halt "{\"tag\":\"$STALE\",\"rel\":\"$NEW\"}" "commits disagree" "$STALE" "$NEW"
gate "tag differs from nightly.sha" halt "{\"tag\":\"$STALE\"}" "commits disagree"
gate "metadata commit differs" halt "{\"notes\":\"$NEW\"}" "commits disagree|title"
gate "record commit differs" halt "{\"rec_commit\":\"$NEW\",\"run_head\":\"$NEW\"}" "commits disagree"
gate "run expired" halt '{"run_gone":true}' "unavailable"
gate "run head_sha mismatch" halt "{\"run_head\":\"$NEW\"}" "is not nightly.yml"
gate "wrong workflow" halt '{"run_path":".github/workflows/other.yml"}' "is not nightly.yml"
gate "wrong branch" halt '{"run_branch":"feature"}' "is not nightly.yml"
gate "build job not successful" halt '{"build_conclusion":"failure"}' "build jobs"
gate "artifact digest mismatch (API vs record)" halt '{"art_digest_mismatch":true}' "artifact digests"
gate "recorded zip digest differs from API" halt '{"record_digest_mismatch":true}' "artifact digests"
gate "recorded file digest differs from zip contents" halt '{"record_file_mismatch":true}' "differ from the record"
gate "artifacts expired" halt '{"art_expired":true}' "expired"
gate "API gives no artifact digest" halt '{"art_no_digest":true}' "unavailable"
gate "release missing an asset" halt '{"missing_asset":true}' "release assets differ"
gate "release has an extra asset" halt '{"extra_asset":true}' "release assets differ"
gate "stale .sha256 asset against a matching record" halt '{"stale_sha256_asset":true}' "release assets differ"
gate "nightly.sha missing" halt '{"no_nightly_sha":true}' "no nightly.sha"
gate "release missing" halt '{"no_release":true}' "release nightly missing"
gate "tag missing" halt '{"no_tag":true}' "ref missing"
for k in releases__tags__nightly git__ref__tags__nightly actions__runs__4242 actions__runs__4242__artifacts actions__runs__4242__attempts__1__jobs actions__artifacts__500__zip; do
  gate "API error reading $k" halt "{\"api_error\":\"$k\"}" "inconsistency|unavailable"
done
SHA_OVERRIDE=abc123 gate "github.sha not a full commit" halt '{}' "40-hex"

# State changed between the early read and the pre-mutation re-read: the second
# read is the one that decides, and the halt reports the fresh value.
export MOCK_S=$tmp/s MOCK_LOG=$tmp/log; rm -rf "$MOCK_S"; : > "$MOCK_LOG"
python3 -I "$here/mkstate.py" "$MOCK_S" '{}'
python3 -I "$here/mkstate.py" "$tmp/s2" "{\"tag\":\"$STALE\"}"
cp "$tmp/s2/api/git__ref__tags__nightly" "$MOCK_S/api/git__ref__tags__nightly.2"   # call 1 consistent, call 2 moved
out=$(PATH="$here/bin:$PATH" GH_REPO=o/r SHA=$NEW bash "$nd/gate.sh" 2>&1); rc=$?
if [ $rc != 0 ] && grep -q "tag nightly target: $STALE" <<<"$out" && [ "$(mutating)" = 0 ]; then ok "re-read decides: early pass, fresh halt uses fresh value"; else bad "re-read case rc=$rc"; echo "$out" | sed 's/^/     | /'; fi
# ...and the other way: an early failure does not stick once the re-read is consistent
python3 -I "$here/mkstate.py" "$MOCK_S" '{}'; : > "$MOCK_LOG"
cp "$tmp/s2/api/git__ref__tags__nightly" "$MOCK_S/api/git__ref__tags__nightly.1"
out=$(PATH="$here/bin:$PATH" GH_REPO=o/r SHA=$NEW bash "$nd/gate.sh" 2>&1); rc=$?
[ $rc = 0 ] && [ "$(mutating)" = 0 ] && ok "no value is reused between the two reads" || { bad "reread reuse rc=$rc"; echo "$out" | sed 's/^/     | /'; }

# The gate itself only reads.
if grep -nE 'gh (release|api .*(-X|--method|-f |-F ))|git (push|tag)|--clobber' "$nd/gate.sh" "$nd/core-tests-gate.sh" | grep -v '^[^:]*:[0-9]*:\s*#'; then bad "a gate script contains a mutating command"; else ok "gate scripts contain no mutating command"; fi

echo "== core-tests-gate.sh =="
# ct <name> <expect> <runs.json|-> <jobs spec> ... ; builds runs list and jobs per attempt
ct_run() {  # id attempt path event branch sha [run conclusion]
  jq -n --argjson id "$1" --argjson a "$2" --arg p "$3" --arg e "$4" --arg b "$5" --arg s "$6" --arg c "${7:-}" \
    '{id:$id, run_attempt:$a, path:($p+"@refs/heads/main"), event:$e, head_branch:$b, head_sha:$s}
     + (if $c == "" then {} else {conclusion:$c} end)'
}
ct_jobs() {  # name status conclusion
  jq -n --arg n "$1" --arg s "$2" --arg c "$3" '{jobs:[{name:"Core Tests (unrelated)",status:"completed",conclusion:"failure"},{name:$n,status:$s,conclusion:(if $c=="" then null else $c end)}]}'
}
CT=.github/workflows/core_tests.yml
RN="Core Tests (required)"
# CT_OUT, when set, is what the case must leave in $GITHUB_OUTPUT: `true` or
# `false` (exactly one `publish=` line with that value), or `none` (nothing).
ct() {
  local name=$1 expect=$2; shift 2
  export MOCK_S=$tmp/c MOCK_LOG=$tmp/log; : > "$MOCK_LOG"
  local out rc why="" gout=$tmp/ghout
  : > "$gout"
  out=$(PATH="$here/bin:$PATH" GH_REPO=o/r SHA=$NEW GITHUB_STEP_SUMMARY=$tmp/summary GITHUB_OUTPUT=$gout bash "$nd/core-tests-gate.sh" 2>&1); rc=$?
  [ "$(mutating)" = 0 ] || why="$why mutating=$(mutating)"
  if [ "$expect" = pass ]; then [ $rc = 0 ] || why="$why rc=$rc"; else [ $rc != 0 ] || why="$why rc=0"; fi
  case ${CT_OUT:-} in
    "") ;;
    none) [ ! -s "$gout" ] || why="$why output[$(tr '\n' ' ' < "$gout")]" ;;
    *) [ "$(cat "$gout")" = "publish=$CT_OUT" ] || why="$why output[$(tr '\n' ' ' < "$gout")]" ;;
  esac
  local p; for p in "$@"; do grep -qiE -- "$p" <<<"$out" || why="$why missing[$p]"; done
  [ -z "$why" ] && ok "$name" || { bad "$name:$why"; echo "$out" | sed 's/^/     | /'; }
}
cts() {  # reset state; args: runs-json-array (key api list)
  rm -rf "$tmp/c"; mkdir -p "$tmp/c/api"
  jq -n --argjson r "$1" '{workflow_runs:$r}' > "$tmp/c/api/actions__workflows__core_tests.yml__runs"
}
jobsf() { jq -c . <<<"$2" > "$tmp/c/api/actions__runs__$1__jobs"; }
J() { ct_jobs "$RN" "$1" "$2"; }

cts "[$(ct_run 7 1 $CT push main $NEW)]"; jobsf 7__attempts__1 "$(J completed success)"
CT_OUT=true ct "success passes, writes publish=true" pass "concluded success"
jobsf 7__attempts__1 "$(J completed failure)"; ct "failure halts" halt "concluded 'failure'" "7" "attempt 1"
# The run object here carries no conclusion, so this is not the superseded path.
# `Core Tests (required)` itself concluded cancelled next to a failed unrelated
# job: the gate fails closed, and the halt must name the cancelled job and the
# failed job separately and write no publish output.
jobsf 7__attempts__1 "$(J completed cancelled)"; CT_OUT=none ct "cancelled required job halts, names cancelled and failed jobs" halt \
  "concluded 'cancelled'" \
  "cancelled: Core Tests .required." \
  "failed: Core Tests .unrelated."
# SD-75: five lanes cancelled → required shows failure only because its deps were
# cancelled. Breakdown must name the cancelled lanes so triage can distinguish
# supersession from a genuine test failure.
cts "[$(ct_run 7 1 $CT push main $NEW)]"
jobsf 7__attempts__1 "$(jq -n '{jobs:[
  {name:"nfs mount macos",status:"completed",conclusion:"cancelled"},
  {name:"windows unit",status:"completed",conclusion:"cancelled"},
  {name:"acceptance",status:"completed",conclusion:"cancelled"},
  {name:"footage-clips",status:"completed",conclusion:"cancelled"},
  {name:"zfs acceptance",status:"completed",conclusion:"cancelled"},
  {name:"Core Tests (required)",status:"completed",conclusion:"failure"}
]}')"
ct "cancelled lanes: halts, names cancelled lanes separately from failed" halt \
  "concluded 'failure'" \
  "cancelled: nfs mount macos.*windows unit.*acceptance.*footage-clips.*zfs acceptance" \
  "failed: Core Tests .required."
# Real test failure: some lanes actually failed; breakdown must list them under "failed".
cts "[$(ct_run 7 1 $CT push main $NEW)]"
jobsf 7__attempts__1 "$(jq -n '{jobs:[
  {name:"unit tests linux",status:"completed",conclusion:"failure"},
  {name:"unit tests macos",status:"completed",conclusion:"failure"},
  {name:"unit tests windows",status:"completed",conclusion:"success"},
  {name:"Core Tests (required)",status:"completed",conclusion:"failure"}
]}')"
ct "real failure: halts, names failed lanes" halt \
  "concluded 'failure'" \
  "failed: unit tests linux.*unit tests macos"
# SD-133: superseded path. The run object concluded cancelled, every non-success
# job is cancelled or skipped (the summary job may be `failure`), at least one
# job was cancelled, the job list is complete, and main no longer points at
# $NEW: exit 0 and `publish=false`. The mock serves `commits/main` from
# api/commits__main (gh api --jq .sha), so no mock change is needed.
NEWER=cafe0000000000000000000000000000000cafe0
sup_jobs='{total_count:6,jobs:[
  {name:"nfs mount macos",status:"completed",conclusion:"cancelled"},
  {name:"windows unit",status:"completed",conclusion:"cancelled"},
  {name:"acceptance",status:"completed",conclusion:"skipped"},
  {name:"unit tests linux",status:"completed",conclusion:"success"},
  {name:"zfs acceptance",status:"completed",conclusion:"cancelled"},
  {name:"Core Tests (required)",status:"completed",conclusion:"failure"}
]}'
sup() {  # sup <run conclusion> <jobs jq filter applied to sup_jobs> <commits/main body|-> ; leaves state ready
  cts "[$(ct_run 7 1 $CT push main $NEW "$1")]"
  jobsf 7__attempts__1 "$(jq -n "$sup_jobs | $2")"
  case $3 in
    -) ;;
    FAIL) echo __FAIL__ > "$tmp/c/api/commits__main" ;;
    *) jq -n --arg s "$3" '{sha:$s}' > "$tmp/c/api/commits__main" ;;
  esac
}
sup cancelled . "$NEWER"
CT_OUT=false ct "superseded: cancelled run, only cancellations plus summary failure, main moved: exit 0, publish=false" pass \
  "$NEW is superseded, publish skipped" "cancelled jobs: nfs mount macos, windows unit, zfs acceptance" "main moved to $NEWER"
sup cancelled . "$NEW"
CT_OUT=none ct "cancelled run but main still at the sha halts, not superseded" halt "still at $NEW" "not superseded"
sup success . "$NEWER"
CT_OUT=none ct "run not cancelled (even with main moved) halts, not superseded" halt "concluded 'failure'"
sup cancelled . -
CT_OUT=none ct "cancelled run, commits/main unreadable halts" halt "reading the head of main failed"
sup cancelled . FAIL
CT_OUT=none ct "cancelled run, commits/main API error halts" halt "reading the head of main failed"
sup cancelled . "not-a-sha"
CT_OUT=none ct "cancelled run, commits/main not a sha halts" halt "head of main is unreadable"
sup cancelled '.jobs[0].conclusion = "failure"' "$NEWER"
CT_OUT=none ct "real job failure alongside cancellations halts even if main moved" halt "failed: nfs mount macos"
sup cancelled '.jobs[0].conclusion = "timed_out"' "$NEWER"
CT_OUT=none ct "timed_out job alongside cancellations halts even if main moved" halt "other: nfs mount macos"
sup cancelled '.jobs |= map(select(.conclusion != "cancelled")) | .total_count = 3' "$NEWER"
CT_OUT=none ct "no cancelled job halts even if the run is cancelled and main moved" halt "concluded 'failure'"
sup cancelled '.total_count = 7' "$NEWER"
CT_OUT=none ct "incomplete job list halts even if the run is cancelled and main moved" halt "concluded 'failure'"
jobsf 7__attempts__1 "$(J completed skipped)"; ct "skipped halts" halt "skipped"
for c in timed_out action_required neutral stale; do jobsf 7__attempts__1 "$(J completed $c)"; ct "$c halts" halt "$c"; done
cts "[$(ct_run 7 1 $CT push main $NEW)]"
jobsf 7__attempts__1 "$(J in_progress '')"; echo "$(J completed success)" > "$tmp/c/api/actions__runs__7__attempts__1__jobs.3"
ct "in_progress then success within bound passes" pass "concluded success"
for s in queued waiting pending; do
  cts "[$(ct_run 7 1 $CT push main $NEW)]"; jobsf 7__attempts__1 "$(J $s '')"; echo "$(J completed success)" > "$tmp/c/api/actions__runs__7__attempts__1__jobs.2"
  ct "$s then success passes" pass "concluded success"
done
cts "[$(ct_run 7 1 $CT push main $NEW)]"; jobsf 7__attempts__1 "$(J in_progress '')"
ct "in_progress past 120 minutes halts" halt "timed out after 120 minutes"
echo "     (slept $(grep -c '^sleep 60' "$tmp/log") x 60s in the mock)"
cts "[]"; ct "no run for the sha halts after the bound" halt "timed out"
cts "[$(ct_run 7 1 $CT push main $NEW),$(ct_run 8 1 $CT push main $NEW)]"; jobsf 7__attempts__1 "$(J completed success)"; jobsf 8__attempts__1 "$(J completed success)"
ct "two runs for the sha halt" halt "2 Core Tests runs match"
# Same job name but the wrong workflow path, event, branch or sha: ignored, then missing.
for bad in "$(ct_run 9 1 .github/workflows/other.yml push main $NEW)" "$(ct_run 9 1 $CT pull_request main $NEW)" \
           "$(ct_run 9 1 $CT push feature $NEW)" "$(ct_run 9 1 $CT push main $OLD)"; do
  cts "[$bad]"; jobsf 9__attempts__1 "$(J completed success)"; ct "wrong run metadata ignored, then halts as missing" halt "timed out|no Core Tests run"
done
# A matching run whose job has a different name.
cts "[$(ct_run 7 1 $CT push main $NEW)]"; jobsf 7__attempts__1 "$(ct_jobs "Core Tests (required) copy" completed success)"
ct "job with another name does not count" halt "0 jobs named"
# Reruns: the latest attempt decides.
cts "[$(ct_run 7 2 $CT push main $NEW)]"; jobsf 7__attempts__1 "$(J completed failure)"; jobsf 7__attempts__2 "$(J completed success)"
ct "attempt 1 failed, attempt 2 succeeded passes" pass "attempt 2"
jobsf 7__attempts__1 "$(J completed success)"; jobsf 7__attempts__2 "$(J completed failure)"
ct "attempt 1 succeeded, attempt 2 failed halts" halt "attempt 2" "failure"
cts "[$(ct_run 7 1 $CT push main $NEW)]"; echo __FAIL__ > "$tmp/c/api/actions__runs__7__attempts__1__jobs"
ct "API error on jobs halts" halt "API error"
rm -rf "$tmp/c"; mkdir -p "$tmp/c/api"; ct "API error on run list halts" halt "API error"

echo "== workflow file =="
nyml=$wf/nightly.yml
job() { awk -v j="  $1:" '$0==j{f=1;next} f&&/^  [a-z0-9-]+:/{exit} f' "$nyml"; }
g=$(job core-tests-gate); pb=$(job publish); b=$(job build)
# The job's permissions block as a sorted, comma-joined list that starts with the
# bare `permissions:` header, so an inline `permissions: write-all` changes it too.
perms() { sed -n '/^    permissions:/,/^    steps:/p' <<<"$1" | grep -E '^    permissions:|^      ' | tr -d ' ' | sort | tr '\n' ','; }
chk() {  # chk <name> <command...>
  local n=$1; shift
  if "$@"; then ok "$n"; else bad "$n"; fi
}
t_needs_build() { [ "$(grep -E '^    needs:' <<<"$g")" = "    needs: build" ]; }
t_perms() { [ "$(perms "$g")" = "actions:read,checks:read,contents:read,permissions:," ]; }
t_runs() { grep -q 'runs-on: ubuntu-24.04' <<<"$g" && grep -q 'timeout-minutes: 125' <<<"$g"; }
# publish's `if:` is exactly the two main-only conditions, byte for byte, plus
# the SD-133 `&& needs.core-tests-gate.outputs.publish == 'true'` appended last.
# core-tests-gate keeps the two conditions only (no publish output term), so
# dropping or changing either condition in either job fails this check.
t_if() {
  local base="\${{ github.event_name != 'pull_request' && github.ref == 'refs/heads/main'"
  local want_g="    if: $base }}"
  local want_p="    if: $base && needs.core-tests-gate.outputs.publish == 'true' }}"
  [ "$(grep -E '^    if:' <<<"$g")" = "$want_g" ] && [ "$(grep -E '^    if:' <<<"$pb")" = "$want_p" ]
}
t_pneeds() { grep -qF 'needs: [build, core-tests-gate]' <<<"$pb"; }
t_pperms() { [ "$(perms "$pb")" = "actions:read,contents:write,permissions:," ]; }
t_bnogate() { ! grep -q 'core-tests-gate' <<<"$b"; }
t_first() { [ "$(awk '/set -eux/{f=1;next} f&&!/^ *#/&&NF{print;exit}' <<<"$pb" | sed 's/^ *//')" = "bash .github/scripts/nightly/gate.sh" ]; }
t_order() {
  local got want
  got=$(grep -oE 'gh release (edit|create|upload) [^\\]*|git push --force origin "\$sha:refs/tags/\$NIGHTLY_TAG"|verify-nightly-tag\.sh|gate\.sh|provenance\.sh build' <<<"$pb" | sed 's/ *$//' | tr '\n' '|')
  want='gate.sh|provenance.sh build|git push --force origin "$sha:refs/tags/$NIGHTLY_TAG"|gh release edit "$NIGHTLY_TAG" |gh release create "$NIGHTLY_TAG" |gh release upload "$NIGHTLY_TAG" --clobber dist/sd-*|gh release upload "$NIGHTLY_TAG" --clobber dist/nightly.sha|gh release upload "$NIGHTLY_TAG" --clobber dist/nightly-provenance.json|git push --force origin "$sha:refs/tags/$NIGHTLY_TAG"|verify-nightly-tag.sh|'
  [ "$(sed 's/ *|/|/g' <<<"$got")" = "$(sed 's/ *|/|/g' <<<"$want")" ]
}
t_provafter() { grep -A1 -F 'dist/nightly.sha' <<<"$pb" | grep -q 'dist/nightly-provenance.json'; }
t_conc() { grep -q 'group: nightly-' "$nyml" && grep -q 'cancel-in-progress: false' "$nyml"; }
t_nocred() {
  [ "$(grep -c 'secrets\.' "$nyml")" = "$(grep -c 'secrets\.GITHUB_TOKEN' "$nyml")" ] \
    && ! grep -qiE 'create-github-app-token|app[_-]?private|WORKFLOW_TOKEN|^\s+workflows:|^\s+inputs:' "$nyml"
}
t_noswitch() { ! grep -qiE 'BOOTSTRAP|SKIP_|FORCE_PUBLISH|ALLOW_|OVERRIDE' "$nd/gate.sh" "$nd/core-tests-gate.sh"; }
t_noclaim() { ! grep -iE 'is atomic|are atomic|predicts' "$nd"/gate.sh "$nd"/core-tests-gate.sh "$nd"/provenance.sh | grep -viE 'not|never|no '; }
chk "core-tests-gate needs build only" t_needs_build
chk "core-tests-gate permissions are exactly contents+checks+actions read" t_perms
chk "core-tests-gate runs on ubuntu-24.04, 125 min" t_runs
chk "core-tests-gate has the main-only if; publish has it plus the gate's publish=true output" t_if
chk "publish needs build and core-tests-gate" t_pneeds
chk "publish permissions are exactly contents write + actions read" t_pperms
chk "builders do not need the gate" t_bnogate
chk "gate.sh is the first statement of the publish step" t_first
chk "publication order unchanged" t_order
chk "provenance upload sits right after nightly.sha" t_provafter
chk "concurrency group kept" t_conc
chk "no workflow-capable credential, input or secret" t_nocred
chk "gate scripts have no skip/bootstrap/override switch" t_noswitch
chk "scripts do not claim atomicity or tag-push prediction" t_noclaim

# --- the publish step, run for real against the mock gh/git/sleep ------------
# The step's `run:` block is cut out of nightly.yml and executed in a scratch
# directory with the real gate.sh, provenance.sh and verify-nightly-tag.sh. The
# gate passes (consistent fixture), so every mutating call in the log comes
# from the step itself. Expected sequences are the a8f346ec (pre-PR) step:
#   delete-and-recreate: gh release delete nightly --yes; git push --force
#     origin $sha:refs/tags/nightly; create (up to 5 attempts, `sleep 15`
#     after each 403, exit 1 on the 5th); upload dist/sd-*; upload
#     dist/nightly.sha; git push --force origin $sha:refs/tags/nightly
#   in place: gh release edit nightly --prerelease --title ... --notes-file
#     notes.md; the same two uploads; the same tag push
# The one deliberate difference is `gh release upload ... dist/nightly-provenance.json`
# right after the nightly.sha upload.
echo "== publish step: mutating calls vs a8f346ec =="
publish_script() {  # <workflow file>
  awk '/- name: Move the nightly release to this commit/{f=1;next}
       f&&/^        run: \|/{r=1;next}
       r{ if ($0 ~ /^          / || $0 == "") { sub(/^          /, ""); print } else exit }' "$1" \
    | sed -e 's/\${{ github\.sha }}/${SHA}/g' -e 's/\${{ github\.ref_name }}/main/g'
}
root=$(cd "$wf/../.." && pwd)
short=${NEW:0:12}
# <scenario> <create 403s> -> runs the step; sets pub_rc, pub_out; log in $MOCK_LOG
run_publish() {
  export MOCK_S=$tmp/p MOCK_LOG=$tmp/log; rm -rf "$MOCK_S" "$tmp/w"; : > "$MOCK_LOG"
  python3 -I "$here/mkstate.py" "$MOCK_S" "$1" || return 1
  [ "$2" -gt 0 ] && echo "$2" > "$MOCK_S/create_fail"
  mkdir -p "$tmp/w/dist" "$tmp/w/.github/scripts" "$tmp/w/scripts/ci"
  ln -s "$nd" "$tmp/w/.github/scripts/nightly"
  ln -s "$root/scripts/ci/verify-nightly-tag.sh" "$tmp/w/scripts/ci/verify-nightly-tag.sh"
  local z; for z in "$MOCK_S"/api/actions__artifacts__*__zip; do unzip -q "$z" -d "$tmp/w/dist"; done
  publish_script "$nyml" > "$tmp/publish.sh"
  pub_out=$(cd "$tmp/w" && PATH="$here/bin:$PATH" GH_REPO=o/r SHA=$NEW RUN_ID=4242 RUN_ATTEMPT=1 \
    NIGHTLY_TAG=nightly GITHUB_STEP_SUMMARY=$tmp/summary bash "$tmp/publish.sh" 2>&1); pub_rc=$?
}
sd_glob() { (cd "$tmp/w" && echo dist/sd-*); }
mut_log() { grep -E '^(git push|gh release (create|edit|upload|delete)|sleep )' "$MOCK_LOG"; }
no_api_writes() { ! grep -qE '^gh api .*(-X|--method|-f |-F |--field|--input)' "$MOCK_LOG"; }
create_line() { echo "gh release create nightly --target $NEW --prerelease --title Nightly $short --notes-file notes.md"; }
push_line() { echo "git push --force origin $NEW:refs/tags/nightly"; }
uploads() {  # with_prov: 1 adds the one new upload
  echo "gh release upload nightly --clobber $(sd_glob)"
  echo "gh release upload nightly --clobber dist/nightly.sha"
  [ "$1" = 1 ] && echo "gh release upload nightly --clobber dist/nightly-provenance.json"
  return 0
}
recreate_seq() {  # <403s before success> <with_prov>
  echo "gh release delete nightly --yes"; push_line
  local i; for ((i = 0; i < $1; i++)); do create_line; echo "sleep 15"; done
  create_line; uploads "$2"; push_line
}
inplace_seq() {
  echo "gh release edit nightly --prerelease --title Nightly $short --notes-file notes.md"
  uploads "$1"; push_line
}
# <name> <scenario> <403s> <expected sequence fn + args, as a command>
pub_case() {
  local name=$1 sc=$2 n=$3; shift 3
  run_publish "$sc" "$n" || { bad "$name: fixture"; return; }
  local want got; want=$("$@"); got=$(mut_log)
  if [ "$pub_rc" = 0 ] && [ "$got" = "$want" ] && no_api_writes; then ok "$name"
  else bad "$name: rc=$pub_rc"; diff <(echo "$want") <(echo "$got") | sed 's/^/     | /'; fi
}
OLD_NOTES='{"old_notes":true}'
pub_case "old-style release: delete, tag push, create, uploads, tag push" "$OLD_NOTES" 0 recreate_seq 0 1
pub_case "create answers 403 twice: same create, sleep 15, retry sequence" "$OLD_NOTES" 2 recreate_seq 2 1
pub_case "create answers 403 four times: succeeds on the 5th attempt" "$OLD_NOTES" 4 recreate_seq 4 1
pub_case "release already in place: edit, uploads, tag push" '{}' 0 inplace_seq 1
# The sequence minus the one new upload is exactly the pre-PR sequence.
run_publish "$OLD_NOTES" 2
if [ "$pub_rc" = 0 ] && [ "$(mut_log | grep -vF nightly-provenance.json)" = "$(recreate_seq 2 0)" ]; then
  ok "minus the provenance upload, the calls are the a8f346ec calls"
else bad "pre-PR sequence differs"; fi
# 403 on all five attempts: the step fails, and nothing is uploaded or pushed after.
run_publish "$OLD_NOTES" 5
want=$( { echo "gh release delete nightly --yes"; push_line; for _ in 1 2 3 4; do create_line; echo "sleep 15"; done; create_line; } )
if [ "$pub_rc" != 0 ] && [ "$(mut_log)" = "$want" ] && no_api_writes; then ok "five 403s fail the step with no upload and no second tag push"
else bad "exhausted retries: rc=$pub_rc"; diff <(echo "$want") <(mut_log) | sed 's/^/     | /'; fi

# --- provenance.sh build -> gate.sh --------------------------------------------
echo "== provenance.sh build -> gate.sh round trip =="
sha256f() { if command -v sha256sum >/dev/null; then sha256sum "$1" | cut -d' ' -f1; else shasum -a 256 "$1" | cut -d' ' -f1; fi; }
rt_install() {  # <record file>: serve it as the release's nightly-provenance.json
  local d; d=$(sha256f "$1")
  cp "$1" "$MOCK_S/api/releases__assets__9001"
  jq --arg d "sha256:$d" '.assets |= (map(select(.name != "nightly-provenance.json")) + [{id: 9001, name: "nightly-provenance.json", digest: $d}])' \
    "$MOCK_S/api/releases__tags__nightly" > "$tmp/rel.json" && mv "$tmp/rel.json" "$MOCK_S/api/releases__tags__nightly"
}
rt_gate() {  # <name> <expect pass|halt> <record file | NORECORD> [pattern]
  local name=$1 expect=$2 rec=$3 pat=${4:-}
  : > "$MOCK_LOG"
  if [ "$rec" = NORECORD ]; then  # the release has no nightly-provenance.json asset at all
    rt_install /dev/null
    jq '.assets |= map(select(.name != "nightly-provenance.json"))' "$MOCK_S/api/releases__tags__nightly" > "$tmp/rel.json" \
      && mv "$tmp/rel.json" "$MOCK_S/api/releases__tags__nightly"
  else rt_install "$rec"; fi
  local out rc why=""
  out=$(PATH="$here/bin:$PATH" GH_REPO=o/r SHA=$NEW GITHUB_STEP_SUMMARY=$tmp/summary bash "$nd/gate.sh" 2>&1); rc=$?
  [ "$(mutating)" = 0 ] || why="$why mutating=$(mutating)"
  if [ "$expect" = pass ]; then [ $rc = 0 ] || why="$why rc=$rc"; else [ $rc != 0 ] || why="$why rc=0"; fi
  [ -z "$pat" ] || grep -qiE -- "$pat" <<<"$out" || why="$why missing[$pat]"
  [ -z "$why" ] && ok "$name" || { bad "$name:$why"; echo "$out" | sed 's/^/     | /'; }
}
export MOCK_S=$tmp/r MOCK_LOG=$tmp/log; rm -rf "$MOCK_S" "$tmp/rd" "$tmp/rec"; : > "$MOCK_LOG"
python3 -I "$here/mkstate.py" "$MOCK_S" '{"no_record":true}'      # release at $OLD with no record
mkdir -p "$tmp/rd" "$tmp/rec"
for z in "$MOCK_S"/api/actions__artifacts__*__zip; do unzip -q "$z" -d "$tmp/rd"; done
printf '%s\n' "$OLD" > "$tmp/rd/nightly.sha"
if PATH="$here/bin:$PATH" GH_REPO=o/r RUN_ID=4242 RUN_ATTEMPT=1 SHA=$OLD DIST=$tmp/rd OUT=$tmp/rec/built.json \
     bash "$nd/provenance.sh" build >/dev/null 2>&1 && [ "$(mutating)" = 0 ]; then ok "provenance.sh build writes a record from the fixtures (GET only)"
else bad "provenance.sh build failed"; fi
rt_gate "release with an empty record halts (unreadable)" halt /dev/null 'nightly-provenance\.json is unreadable'
rt_gate "release with no record asset halts (missing)" halt NORECORD 'the release has no nightly-provenance\.json'
rt_gate "gate passes on the record provenance.sh build wrote" pass "$tmp/rec/built.json" "gate passed"
jq '.artifacts[0].files[0].sha256 = ("1" * 64)' "$tmp/rec/built.json" > "$tmp/rec/t1.json"
rt_gate "tampered copy (a file digest) halts" halt "$tmp/rec/t1.json" "differ from the record"
jq --arg c "$NEW" '.commit = $c' "$tmp/rec/built.json" > "$tmp/rec/t2.json"
rt_gate "tampered copy (commit) halts" halt "$tmp/rec/t2.json" "commits disagree"
jq '.artifacts[0].digest = ("sha256:" + ("0" * 64))' "$tmp/rec/built.json" > "$tmp/rec/t3.json"
rt_gate "tampered copy (artifact digest) halts" halt "$tmp/rec/t3.json" "artifact digests"

echo
if [ "$fail" = 0 ]; then echo "all passed"; else echo "$fail failed"; exit 1; fi
