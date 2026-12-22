#!/usr/bin/env bash
# Verify that the `nightly` tag points at the commit this job built and pushed.
#
# A read right after `git push --force` can still return the previous commit
# (read-after-write lag in the REST ref API), so the read is retried inside a
# fixed budget. The expectation is pinned: EXPECTED_SHA, the full 40-char commit
# the job built, is compared exactly and is never re-derived after the push.
#
# Inputs (environment): EXPECTED_SHA, GH_REPO, NIGHTLY_TAG; gh must be
# authenticated (GH_TOKEN).
#
# Exit 0 only when the API read returned exactly EXPECTED_SHA. Everything else
# fails closed:
#   - stale:      a well-formed SHA that differs from EXPECTED_SHA
#   - unreadable: gh exited non-zero (including a timeout), or its output was
#                 empty or not a 40-hex SHA. Only the class and exit code are
#                 logged, never the response body, headers or stderr.
# The final message follows the last reading.

set -u

# --- Production constants -----------------------------------------------------
# One wall-clock deadline, measured from the start of verification, covers every
# gh command and every sleep. No command is started or left running past it.
readonly DEADLINE_MS=45000
readonly MAX_ATTEMPTS=6
# Pause between attempts, capped at whatever budget is left.
readonly RETRY_DELAY_MS=3000
# The timeout sent to a command ends this long before the deadline, so that a
# SIGKILL after the grace period still lands inside the deadline.
readonly KILL_GRACE_MS=200
# Below this much remaining budget no new read is started.
readonly MIN_READ_MS=300
# ------------------------------------------------------------------------------

# Test-only: the harness shortens the deadline and the pause. Ignored unless
# NIGHTLY_VERIFY_TEST_MODE=1, so the workflow always runs with the constants above.
deadline_ms=$DEADLINE_MS
retry_delay_ms=$RETRY_DELAY_MS
if [ "${NIGHTLY_VERIFY_TEST_MODE:-}" = 1 ]; then
  deadline_ms=${NIGHTLY_VERIFY_DEADLINE_MS:-$DEADLINE_MS}
  retry_delay_ms=${NIGHTLY_VERIFY_RETRY_DELAY_MS:-$RETRY_DELAY_MS}
fi

sha_re='^[0-9a-f]{40}$'
expected=${EXPECTED_SHA:-}
if ! [[ $expected =~ $sha_re ]]; then
  echo "could not read nightly tag: expected commit is not a full 40-hex SHA"
  exit 1
fi
: "${GH_REPO:?GH_REPO is required}"
: "${NIGHTLY_TAG:?NIGHTLY_TAG is required}"

now_ms() {
  if [ -n "${EPOCHREALTIME:-}" ]; then
    local t=${EPOCHREALTIME/[.,]/}
    echo $((t / 1000))
  else
    echo $(($(date +%s) * 1000))
  fi
}

secs() { printf '%d.%03d' $(($1 / 1000)) $(($1 % 1000)); }

start_ms=$(now_ms)
end_ms=$((start_ms + deadline_ms))

last_kind=none # stale | unreadable | none
last_detail=""
attempt=0

while [ "$attempt" -lt "$MAX_ATTEMPTS" ]; do
  remaining=$((end_ms - $(now_ms)))
  if [ "$remaining" -lt "$MIN_READ_MS" ]; then
    echo "deadline reached after $attempt attempt(s)"
    break
  fi
  attempt=$((attempt + 1))

  out=$(timeout -k "$(secs "$KILL_GRACE_MS")" "$(secs $((remaining - KILL_GRACE_MS)))" \
    gh api "repos/$GH_REPO/git/ref/tags/$NIGHTLY_TAG" --jq .object.sha 2>/dev/null)
  rc=$?

  if [ "$rc" -ne 0 ]; then
    last_kind=unreadable
    if [ "$rc" -eq 124 ] || [ "$rc" -eq 137 ]; then
      last_detail="timed out (exit $rc)"
    else
      last_detail="command failed (exit $rc)"
    fi
    echo "attempt $attempt/$MAX_ATTEMPTS: unreadable, $last_detail"
  elif ! [[ $out =~ $sha_re ]]; then
    last_kind=unreadable
    last_detail="output empty or not a 40-hex SHA (exit 0)"
    echo "attempt $attempt/$MAX_ATTEMPTS: unreadable, $last_detail"
  elif [ "$out" = "$expected" ]; then
    echo "attempt $attempt/$MAX_ATTEMPTS: nightly tag points at $expected"
    exit 0
  else
    last_kind=stale
    last_detail=$out
    echo "attempt $attempt/$MAX_ATTEMPTS: stale, nightly tag points at $out"
  fi

  [ "$attempt" -lt "$MAX_ATTEMPTS" ] || break
  remaining=$((end_ms - $(now_ms)))
  [ "$remaining" -gt 0 ] || continue
  pause=$retry_delay_ms
  [ "$pause" -le "$remaining" ] || pause=$remaining
  sleep "$(secs "$pause")"
done

case $last_kind in
  stale)
    echo "nightly tag points at $last_detail, expected $expected"
    ;;
  *)
    echo "could not read nightly tag (${last_detail:-no reading taken}), expected $expected"
    ;;
esac
exit 1
