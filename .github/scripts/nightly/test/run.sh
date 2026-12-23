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
ct_run() {  # id attempt path event branch sha
  jq -n --argjson id "$1" --argjson a "$2" --arg p "$3" --arg e "$4" --arg b "$5" --arg s "$6" \
    '{id:$id, run_attempt:$a, path:($p+"@refs/heads/main"), event:$e, head_branch:$b, head_sha:$s}'
}
ct_jobs() {  # name status conclusion
  jq -n --arg n "$1" --arg s "$2" --arg c "$3" '{jobs:[{name:"Core Tests (unrelated)",status:"completed",conclusion:"failure"},{name:$n,status:$s,conclusion:(if $c=="" then null else $c end)}]}'
}
CT=.github/workflows/core_tests.yml
RN="Core Tests (required)"
ct() {
  local name=$1 expect=$2; shift 2
  export MOCK_S=$tmp/c MOCK_LOG=$tmp/log; : > "$MOCK_LOG"
  local out rc why=""
  out=$(PATH="$here/bin:$PATH" GH_REPO=o/r SHA=$NEW GITHUB_STEP_SUMMARY=$tmp/summary bash "$nd/core-tests-gate.sh" 2>&1); rc=$?
  [ "$(mutating)" = 0 ] || why="$why mutating=$(mutating)"
  if [ "$expect" = pass ]; then [ $rc = 0 ] || why="$why rc=$rc"; else [ $rc != 0 ] || why="$why rc=0"; fi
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
ct "success passes" pass "concluded success"
jobsf 7__attempts__1 "$(J completed failure)"; ct "failure halts" halt "concluded 'failure'" "7" "attempt 1"
jobsf 7__attempts__1 "$(J completed cancelled)"; ct "cancelled halts, labelled superseded" halt "superseded/cancelled"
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
perms() { sed -n '/^    permissions:/,/^    steps:/p' <<<"$1" | grep -E '^      ' | tr -d ' ' | sort | tr '\n' ','; }
chk() {  # chk <name> <command...>
  local n=$1; shift
  if "$@"; then ok "$n"; else bad "$n"; fi
}
t_needs_build() { [ "$(grep -E '^    needs:' <<<"$g")" = "    needs: build" ]; }
t_perms() { [ "$(perms "$g")" = "actions:read,checks:read," ]; }
t_runs() { grep -q 'runs-on: ubuntu-24.04' <<<"$g" && grep -q 'timeout-minutes: 125' <<<"$g"; }
t_if() { [ -n "$(grep -E '^    if:' <<<"$pb")" ] && [ "$(grep -E '^    if:' <<<"$g")" = "$(grep -E '^    if:' <<<"$pb")" ]; }
t_pneeds() { grep -qF 'needs: [build, core-tests-gate]' <<<"$pb"; }
t_pperms() { [ "$(perms "$pb")" = "contents:write," ]; }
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
chk "core-tests-gate permissions are exactly checks+actions read" t_perms
chk "core-tests-gate runs on ubuntu-24.04, 125 min" t_runs
chk "core-tests-gate has publish's main-only if" t_if
chk "publish needs build and core-tests-gate" t_pneeds
chk "publish keeps contents: write only" t_pperms
chk "builders do not need the gate" t_bnogate
chk "gate.sh is the first statement of the publish step" t_first
chk "publication order unchanged" t_order
chk "provenance upload sits right after nightly.sha" t_provafter
chk "concurrency group kept" t_conc
chk "no workflow-capable credential, input or secret" t_nocred
chk "gate scripts have no skip/bootstrap/override switch" t_noswitch
chk "scripts do not claim atomicity or tag-push prediction" t_noclaim

echo
if [ "$fail" = 0 ]; then echo "all passed"; else echo "$fail failed"; exit 1; fi
