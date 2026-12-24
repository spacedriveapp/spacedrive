#!/usr/bin/env bash
# Wait for the `Core Tests (required)` job of the commit nightly is about to
# publish. Exits 0 when it concluded `success` (publish=true) or when the head
# is classified superseded by a newer main (publish=false); halts (exit 1) on
# anything else. Read-only: it makes `gh api` GET calls and nothing else.
#
# The check is identified by the run, not by a name alone: the run of workflow
# .github/workflows/core_tests.yml with event == push, head_branch == main and
# head_sha == $SHA, and inside that run the job named exactly
# `Core Tests (required)`. More than one matching run fails closed. A rerun is
# read through its latest attempt only; earlier attempts are ignored.
#
# While the job is queued, in progress, waiting or pending, or while no run
# exists yet, it polls every 60 s for at most 120 minutes. Outcomes:
#
#   success     `Core Tests (required)` concluded `success`: writes
#               `publish=true` to $GITHUB_OUTPUT and exits 0.
#   superseded  writes `publish=false` to $GITHUB_OUTPUT, prints a summary
#               line and exits 0, so the gate job is green and `publish` is
#               skipped. This is not a failure: core_tests.yml cancels the run
#               of an older sha when a newer push to main arrives, and the
#               newest sha's nightly run is the one that publishes. A head is
#               superseded only when ALL of these hold, read from the latest
#               attempt and the run object:
#                 - the run's own `conclusion` is `cancelled`;
#                 - every non-success job concluded `cancelled` or `skipped`,
#                   with one exception: `Core Tests (required)` concluding
#                   `failure`; at least one job was cancelled, and the job list
#                   is complete (total_count equals the jobs read);
#                 - the head of main (`commits/main`) is no longer $SHA (a read error
#                   is a halt, and main still at $SHA is never superseded).
#   anything else  halts (exit 1, nothing mutated): any real job failure (even
#               alongside cancellations), timed_out, action_required,
#               startup_failure or other conclusions, a cancelled run while
#               main is still at $SHA, skipped, neutral, stale, a missing or
#               duplicate run or job, an API error, an unknown status, or the
#               timeout.
#
# Why the summary job is an exception: `Core Tests (required)` is a summary
# job that `needs` all the test jobs. When those needs are cancelled it does
# not conclude `cancelled`; GitHub concludes it `failure`. Keying off its
# conclusion alone made every superseded run look like a failed gate.
#
# Residual window, accepted: there is one read here and none inside `publish`,
# so a Core Tests rerun that flips the result after this gate passes is not
# caught.
#
# Inputs (environment): GH_REPO, SHA (full 40-hex commit); gh authenticated.
# Output: `publish=true|false` appended to $GITHUB_OUTPUT when set.

set -u

readonly WORKFLOW_PATH=.github/workflows/core_tests.yml
readonly JOB_NAME="Core Tests (required)"
readonly INTERVAL_S=60
readonly TIMEOUT_S=7200
readonly OWNER="Spacedrive bot (bot id spacedrive), which triages and escalates to the Director"

sha=${SHA:-}
: "${GH_REPO:?GH_REPO is required}"

halt() {
  local msg="Core Tests gate halted, nothing was published: $1"
  {
    echo "$msg"
    echo "commit: ${sha:-unset}"
    echo "workflow files: .github/workflows/nightly.yml, $WORKFLOW_PATH"
    echo "owner: $OWNER"
  } | tee -a "${GITHUB_STEP_SUMMARY:-/dev/null}"
  echo "::error::$msg"
  exit 1
}

[[ $sha =~ ^[0-9a-f]{40}$ ]] || halt "SHA is not a full 40-hex commit"

set_publish() { echo "publish=$1" >>"${GITHUB_OUTPUT:-/dev/null}"; }

# Prints the names of the cancelled jobs (comma separated) when the jobs of an
# attempt are consistent with a superseded run: every job is completed and
# either succeeded, was cancelled or skipped, or is the summary job with a
# `failure`; at least one job was cancelled; the list is complete. Prints
# nothing otherwise.
superseded_jobs() {
  jq -r --arg n "$JOB_NAME" '
    [.jobs[]?] as $js
    | def done(j): j.status == "completed";
      [$js[] | select(done(.) and .conclusion == "success" | not)
             | select(done(.) and (.conclusion == "cancelled" or .conclusion == "skipped") | not)
             | select(done(.) and .name == $n and .conclusion == "failure" | not)] as $bad
    | [$js[] | select(done(.) and .conclusion == "cancelled") | .name] as $cancelled
    | if ($bad | length) == 0 and ($cancelled | length) > 0 and .total_count == ($js | length)
      then $cancelled | join(", ") else "" end
  ' <<<"$1" 2>/dev/null
}

slept=0
while :; do
  runs=$(gh api "repos/$GH_REPO/actions/workflows/core_tests.yml/runs?event=push&branch=main&head_sha=$sha&per_page=100" 2>/dev/null) \
    || halt "API error reading the Core Tests runs"
  matching=$(jq -c --arg sha "$sha" --arg p "$WORKFLOW_PATH" \
    '[.workflow_runs[]? | select(((.path // "") | split("@")[0]) == $p and .event == "push" and .head_branch == "main" and .head_sha == $sha)]' \
    <<<"$runs" 2>/dev/null) || halt "unreadable Core Tests run list"
  count=$(jq length <<<"$matching")
  if [ "$count" -gt 1 ]; then
    halt "$count Core Tests runs match $sha (ids: $(jq -r '[.[].id | tostring] | join(", ")' <<<"$matching")), refusing to pick one"
  elif [ "$count" -eq 1 ]; then
    run_id=$(jq -r '.[0].id' <<<"$matching")
    attempt=$(jq -r '.[0].run_attempt' <<<"$matching")
    run_conclusion=$(jq -r '.[0].conclusion // ""' <<<"$matching")
    [[ $run_id =~ ^[0-9]+$ && $attempt =~ ^[0-9]+$ ]] || halt "Core Tests run has no usable id or attempt"
    jobs=$(gh api "repos/$GH_REPO/actions/runs/$run_id/attempts/$attempt/jobs?per_page=100" 2>/dev/null) \
      || halt "API error reading jobs of Core Tests run $run_id attempt $attempt"
    job=$(jq -c --arg n "$JOB_NAME" '[.jobs[]? | select(.name == $n)]' <<<"$jobs" 2>/dev/null) \
      || halt "unreadable job list of Core Tests run $run_id attempt $attempt"
    found=$(jq length <<<"$job")
    [ "$found" -eq 1 ] || halt "run $run_id attempt $attempt has $found jobs named '$JOB_NAME', expected exactly 1"
    status=$(jq -r '.[0].status // ""' <<<"$job")
    conclusion=$(jq -r '.[0].conclusion // ""' <<<"$job")
    case $status in
      queued | in_progress | waiting | pending)
        echo "Core Tests run $run_id attempt $attempt: '$JOB_NAME' is $status, waiting"
        ;;
      completed)
        if [ "$conclusion" = success ]; then
          echo "Core Tests run $run_id attempt $attempt: '$JOB_NAME' concluded success"
          set_publish true
          exit 0
        fi
        bd=$(jq -r '
          def mk(lbl; js): if (js | length) > 0 then [lbl + ": " + (js | map(.name) | join(", "))] else [] end;
          [.jobs[]? | select(.status == "completed" and .conclusion != null and .conclusion != "success")]
          | . as $js
          | (mk("cancelled"; $js | map(select(.conclusion == "cancelled")))
           + mk("failed";    $js | map(select(.conclusion == "failure")))
           + mk("other";     $js | map(select(.conclusion != "cancelled" and .conclusion != "failure"))))
          | join("; ")
        ' <<<"$jobs" 2>/dev/null) || bd=""
        [ -n "$bd" ] && suffix=" (non-success jobs: $bd)" || suffix=" (non-success job breakdown unavailable)"
        if [ "$run_conclusion" = cancelled ]; then
          cancelled_jobs=$(superseded_jobs "$jobs")
          if [ -n "$cancelled_jobs" ]; then
            main_sha=$(gh api "repos/$GH_REPO/commits/main" --jq .sha 2>/dev/null) \
              || halt "Core Tests run $run_id attempt $attempt was cancelled, but reading the head of main failed, so it cannot be classified as superseded${suffix}"
            [[ $main_sha =~ ^[0-9a-f]{40}$ ]] \
              || halt "Core Tests run $run_id attempt $attempt was cancelled, but the head of main is unreadable, so it cannot be classified as superseded${suffix}"
            if [ "$main_sha" = "$sha" ]; then
              halt "Core Tests run $run_id attempt $attempt was cancelled while main is still at $sha, so it is not superseded${suffix}"
            fi
            msg="Core Tests gate: $sha is superseded, publish skipped (not a failure): Core Tests run $run_id attempt $attempt was cancelled (cancelled jobs: $cancelled_jobs; '$JOB_NAME' concludes '$conclusion' when its needs are cancelled) and main moved to $main_sha, whose nightly run publishes"
            echo "$msg" | tee -a "${GITHUB_STEP_SUMMARY:-/dev/null}"
            set_publish false
            exit 0
          fi
        fi
        halt "Core Tests run $run_id attempt $attempt: '$JOB_NAME' concluded '${conclusion:-none}'${suffix}"
        ;;
      *)
        halt "Core Tests run $run_id attempt $attempt: '$JOB_NAME' has unrecognised status '$status'"
        ;;
    esac
  else
    echo "no Core Tests run for $sha yet, waiting"
  fi

  elapsed=$slept
  [ "$SECONDS" -le "$elapsed" ] || elapsed=$SECONDS
  if [ "$elapsed" -ge "$TIMEOUT_S" ]; then
    halt "timed out after $((TIMEOUT_S / 60)) minutes waiting for '$JOB_NAME' (run ${run_id:-none}, attempt ${attempt:-none}, last status ${status:-no run})"
  fi
  sleep "$INTERVAL_S"
  slept=$((slept + INTERVAL_S))
done
