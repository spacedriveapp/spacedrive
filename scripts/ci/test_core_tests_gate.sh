#!/usr/bin/env bash
# Harness for .github/scripts/nightly/core-tests-gate.sh. Stubs `gh` on PATH
# and serves fixtures; touches no network, token, tag or release. The stub also
# rejects any gh call that is not a GET of the three expected endpoints.
set -u

here=$(cd "$(dirname "$0")" && pwd)
script=$here/../../.github/scripts/nightly/core-tests-gate.sh

SHA=7d96e20c1111111111111111111111111111111a
NEWER=aebeaa20c222222222222222222222222222222b
RUN=51413391725

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir "$work/bin"

# Serves $STUB_DIR/{runs,jobs,main}. A fixture containing the line FAIL makes
# that call exit 1. Every call is logged to $STUB_DIR/args.
cat > "$work/bin/gh" <<'STUB'
#!/usr/bin/env bash
echo "$*" >> "$STUB_DIR/args"
case $1 in
  api) ;;
  *) echo "stub gh: unexpected subcommand: $*" >&2; exit 99 ;;
esac
shift
case $* in
  *"-X "* | *"--method"* | *"-f "* | *"-F "* | *"--input"*)
    echo "stub gh: not a plain GET: $*" >&2; exit 98 ;;
esac
case $1 in
  repos/o/r/actions/workflows/core_tests.yml/runs\?*) f=runs ;;
  repos/o/r/actions/runs/*/attempts/*/jobs\?*) f=jobs ;;
  repos/o/r/commits/main) f=main ;;
  *) echo "stub gh: unexpected endpoint: $1" >&2; exit 97 ;;
esac
[ "$(cat "$STUB_DIR/$f")" = FAIL ] && { echo "SECRET-BODY" >&2; exit 1; }
cat "$STUB_DIR/$f"
STUB
chmod +x "$work/bin/gh"

failures=0

# job <name> <status> <conclusion>
job() { jq -cn --arg n "$1" --arg s "$2" --arg c "$3" '{name: $n, status: $s, conclusion: (if $c == "" then null else $c end)}'; }

# set_runs <run conclusion>
set_runs() {
  jq -cn --arg sha "$SHA" --argjson id "$RUN" --arg c "$1" \
    '{workflow_runs: [{id: $id, run_attempt: 1, path: ".github/workflows/core_tests.yml", event: "push", head_branch: "main", head_sha: $sha, conclusion: (if $c == "" then null else $c end)}]}' \
    > "$work/runs"
}
# set_jobs <job json>...
set_jobs() { printf '%s\n' "$@" | jq -cs '{total_count: length, jobs: .}' > "$work/jobs"; }

# run_case <name> <expect: publish-true|publish-false|halt> <expected output grep or -> 
run_case() {
  local name=$1 expect=$2 want=$3 rc out pub
  : > "$work/args"; : > "$work/gh_output"
  out=$(PATH="$work/bin:$PATH" STUB_DIR="$work" GH_REPO=o/r SHA=$SHA \
    GITHUB_OUTPUT="$work/gh_output" GITHUB_STEP_SUMMARY="$work/summary" \
    timeout 20 bash "$script" 2>&1)
  rc=$?
  pub=$(grep -c '^publish=true$' "$work/gh_output")
  local pubf; pubf=$(grep -c '^publish=false$' "$work/gh_output")
  local ok=1
  case $expect in
    publish-true) [ $rc -eq 0 ] && [ "$pub" -eq 1 ] && [ "$pubf" -eq 0 ] || ok=0 ;;
    publish-false) [ $rc -eq 0 ] && [ "$pub" -eq 0 ] && [ "$pubf" -eq 1 ] || ok=0 ;;
    halt) [ $rc -eq 1 ] && [ "$pub" -eq 0 ] && [ "$pubf" -eq 0 ] || ok=0 ;;
  esac
  if [ "$want" != - ] && ! grep -qF -- "$want" <<<"$out"; then ok=0; fi
  if [ $ok -eq 1 ]; then
    echo "PASS  $name"
  else
    echo "FAIL  $name (rc=$rc publish=true:$pub publish=false:$pubf, expected $expect / '$want')"
    printf '      %s\n' "${out//$'\n'/$'\n      '}"
    failures=$((failures + 1))
  fi
}

REQ="Core Tests (required)"
cancelled_jobs=(
  "$(job 'Core Tests (nfs mount, macos)' completed cancelled)"
  "$(job 'Core Tests (windows unit)' completed cancelled)"
  "$(job 'Core Tests (acceptance, ubuntu-24.04)' completed cancelled)"
  "$(job 'Core Tests (zfs acceptance, ubuntu-24.04)' completed cancelled)"
  "$(job 'Core Tests (lint)' completed success)"
  "$(job 'Core Tests (docs)' completed skipped)"
)
summary_failure=$(job "$REQ" completed failure)

# 1. success
set_runs success
set_jobs "$(job "$REQ" completed success)" "$(job 'Core Tests (windows unit)' completed success)"
echo "$NEWER" > "$work/main"
run_case "success -> publish=true" publish-true "concluded success"

# 2. superseded: cancelled run, only cancellations + the summary failure, main moved
set_runs cancelled
set_jobs "${cancelled_jobs[@]}" "$summary_failure"
echo "$NEWER" > "$work/main"
run_case "cancelled run, main moved -> publish=false, exit 0" publish-false "main moved to $NEWER"
grep -q "Core Tests (windows unit)" "$work/summary" || { echo "FAIL  summary names the cancelled jobs"; failures=$((failures + 1)); }

# 3. same but main still at SHA
echo "$SHA" > "$work/main"
run_case "cancelled run, main still at SHA -> halt" halt "main is still at $SHA"

# 4. cancelled run, one real test job failed
set_jobs "${cancelled_jobs[@]}" "$(job 'Core Tests (unit, ubuntu-24.04)' completed failure)" "$summary_failure"
echo "$NEWER" > "$work/main"
run_case "cancelled run with a real job failure -> halt" halt "failed: Core Tests (unit, ubuntu-24.04)"

# 5. run failure (not cancelled), same job shape as the superseded case
set_runs failure
set_jobs "${cancelled_jobs[@]}" "$summary_failure"
run_case "run failure (not cancelled) -> halt" halt "concluded 'failure'"

# 6. API error reading main
set_runs cancelled
set_jobs "${cancelled_jobs[@]}" "$summary_failure"
echo FAIL > "$work/main"
run_case "API error reading main -> halt" halt "reading the head of main failed"
if grep -q SECRET-BODY <<<"$(cat "$work/summary" 2>/dev/null)"; then
  echo "FAIL  error body leaked"; failures=$((failures + 1))
fi

# 7. Extra fail-closed shapes
echo "$NEWER" > "$work/main"
set_jobs "${cancelled_jobs[@]}" "$(job 'Core Tests (x)' completed timed_out)" "$summary_failure"
run_case "cancelled run with a timed_out job -> halt" halt "Core Tests (x))"

set_jobs "${cancelled_jobs[@]}" "$(job 'Core Tests (x)' completed action_required)" "$summary_failure"
run_case "cancelled run with an action_required job -> halt" halt "Core Tests (x))"

set_jobs "${cancelled_jobs[@]}" "$(job "$REQ" completed timed_out)"
run_case "cancelled run, summary job timed_out -> halt" halt "concluded 'timed_out'"

set_jobs "${cancelled_jobs[@]}" "$(job 'Core Tests (x)' in_progress '')" "$summary_failure"
run_case "cancelled run with a job not completed -> halt" halt "Core Tests gate halted"

set_jobs "$(job 'Core Tests (lint)' completed success)" "$summary_failure"
run_case "cancelled run, no cancelled job -> halt" halt "Core Tests gate halted"

set_jobs "${cancelled_jobs[@]}" "$summary_failure"
echo "not-a-sha" > "$work/main"
run_case "unreadable main head -> halt" halt "head of main is unreadable"

echo "$NEWER" > "$work/main"
set_jobs "${cancelled_jobs[@]}" "$summary_failure"
jq -c '.total_count += 1' "$work/jobs" > "$work/jobs.t" && mv "$work/jobs.t" "$work/jobs"
run_case "incomplete job list -> halt" halt "Core Tests gate halted"

set_jobs "${cancelled_jobs[@]}" "$summary_failure" "$summary_failure"
run_case "duplicate summary job -> halt" halt "expected exactly 1"

set_jobs "${cancelled_jobs[@]}"
run_case "missing summary job -> halt" halt "expected exactly 1"

echo FAIL > "$work/runs"
run_case "API error reading runs -> halt" halt "API error reading the Core Tests runs"

set_runs cancelled
jq -c '.workflow_runs += .workflow_runs' "$work/runs" > "$work/runs.t" && mv "$work/runs.t" "$work/runs"
run_case "duplicate runs -> halt" halt "refusing to pick one"

# Read-only: only `gh api` with GET endpoints was ever called.
if grep -vE '^api repos/o/r/(actions/|commits/main)' "$work/args" | grep -q .; then
  echo "FAIL  unexpected gh call"; failures=$((failures + 1))
fi

if [ $failures -ne 0 ]; then echo "$failures case(s) failed"; exit 1; fi
echo "all cases passed"
