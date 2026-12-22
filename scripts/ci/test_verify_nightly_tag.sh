#!/usr/bin/env bash
# Harness for scripts/ci/verify-nightly-tag.sh. Stubs `gh` on PATH; touches no
# network, token, tag or release.
set -u

here=$(cd "$(dirname "$0")" && pwd)
script=$here/verify-nightly-tag.sh

EXP=7d05e14c79a0d848d015cc057d4202a0618f7e8f
OLD=bf14e1c4aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa
OTHER=1234567890abcdef1234567890abcdef12345678
PROD_DEADLINE_MS=45000
TEST_DEADLINE_MS=3000
MARGIN_MS=700

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir "$work/bin"

# The stub reads the next line of $STUB_SEQ (the last line repeats):
#   sha:<value> | fail:<exit> | empty | junk | hang
cat > "$work/bin/gh" <<'STUB'
#!/usr/bin/env bash
n=$(cat "$STUB_DIR/count" 2>/dev/null || echo 0)
n=$((n + 1))
echo "$n" > "$STUB_DIR/count"
echo "$*" >> "$STUB_DIR/args"
line=$(sed -n "${n}p" "$STUB_SEQ")
[ -n "$line" ] || line=$(tail -n 1 "$STUB_SEQ")
case $line in
  sha:*) echo "${line#sha:}" ;;
  fail:*)
    echo "SECRET-BODY-should-not-be-logged" >&2
    exit "${line#fail:}"
    ;;
  empty) ;;
  junk) echo "<html>SECRET-BODY-should-not-be-logged</html>" ;;
  hang) sleep 61 ;;
esac
STUB
chmod +x "$work/bin/gh"

now_ms() { python3 -c 'import time; print(int(time.time()*1000))'; }

failures=0
total_ms=0

# run_case <name> <expect: pass|stale|unreadable> <expected-calls|-> <lines...>
run_case() {
  local name=$1 expect=$2 calls=$3
  shift 3
  printf '%s\n' "$@" > "$work/seq"
  rm -f "$work/count" "$work/args"
  local t0 t1 rc out
  t0=$(now_ms)
  out=$(PATH="$work/bin:$PATH" STUB_DIR="$work" STUB_SEQ="$work/seq" \
    EXPECTED_SHA=$EXP GH_REPO=o/r NIGHTLY_TAG=nightly \
    NIGHTLY_VERIFY_TEST_MODE=1 NIGHTLY_VERIFY_DEADLINE_MS=$TEST_DEADLINE_MS \
    NIGHTLY_VERIFY_RETRY_DELAY_MS=50 \
    bash "$script" 2>&1)
  rc=$?
  t1=$(now_ms)
  local elapsed=$((t1 - t0))
  total_ms=$((total_ms + elapsed))
  local ok=1 why=""

  check() { if ! eval "$1"; then ok=0; why="$why [$2]"; fi; }
  case $expect in
    pass)
      check '[ $rc -eq 0 ]' "exit 0"
      ;;
    stale)
      check '[ $rc -ne 0 ]' "nonzero exit"
      check 'grep -q "^nightly tag points at [0-9a-f]\{40\}, expected $EXP\$" <<<"$out"' "original message"
      check '! grep -q "could not read nightly tag" <<<"$out"' "no unreadable message"
      ;;
    unreadable)
      check '[ $rc -ne 0 ]' "nonzero exit"
      check 'grep -q "^could not read nightly tag" <<<"$out"' "unreadable message"
      check '! grep -q "^nightly tag points at" <<<"$out"' "no stale message"
      ;;
  esac
  check '! grep -q SECRET-BODY <<<"$out"' "body not logged"
  check '[ $elapsed -le $((TEST_DEADLINE_MS + MARGIN_MS)) ]' "within deadline + margin ($elapsed ms)"
  if [ "$calls" != "-" ]; then
    check '[ "$(cat "$work/count" 2>/dev/null || echo 0)" = "$calls" ]' "calls == $calls"
  fi
  check 'grep -q "^api repos/o/r/git/ref/tags/nightly --jq .object.sha\$" "$work/args"' "gh api args"

  if [ $ok = 1 ]; then
    echo "ok   $name (${elapsed} ms)"
  else
    echo "FAIL $name:$why (rc=$rc, ${elapsed} ms)"
    echo "$out" | sed 's/^/     | /'
    failures=$((failures + 1))
  fi
}

# --- The constants the workflow runs with are the intended ones. ---
grep -q "^readonly DEADLINE_MS=$PROD_DEADLINE_MS\$" "$script" \
  && grep -q '^readonly MAX_ATTEMPTS=6$' "$script" \
  && echo "ok   production constants (45000 ms, 6 attempts)" \
  || { echo "FAIL production constants changed"; failures=$((failures + 1)); }

# --- Scenarios ---
run_case "pass first read"                     pass       1 "sha:$EXP"
run_case "stale then fresh"                    pass       3 "sha:$OLD" "sha:$OLD" "sha:$EXP"
run_case "always stale"                        stale      6 "sha:$OLD"
run_case "fresh but wrong full sha"            stale      6 "sha:$OTHER"
run_case "command/auth/network error"          unreadable 6 "fail:1"
run_case "gh exit 4 (auth)"                    unreadable 6 "fail:4"
run_case "empty output"                        unreadable 6 "empty"
run_case "malformed output"                    unreadable 6 "junk"
run_case "prefix of expected is not a match"   unreadable 6 "sha:${EXP:0:12}"
run_case "unreadable then fresh"               pass       3 "fail:1" "empty" "sha:$EXP"
run_case "stale then unreadable: unreadable msg" unreadable 6 "sha:$OLD" "fail:1"
run_case "unreadable then stale: stale msg"    stale      6 "fail:1" "sha:$OLD"

# Hanging command: killed by the per-command bound, fails closed.
run_case "hanging command"                     unreadable - "hang"
if pgrep -f 'sleep 61' > /dev/null; then
  echo "FAIL hanging stub left a process behind"
  pkill -f 'sleep 61'
  failures=$((failures + 1))
else
  echo "ok   hanging stub was killed"
fi
run_case "stale then hang"                     unreadable - "sha:$OLD" "hang"
pkill -f 'sleep 61' 2>/dev/null

# Invalid pinned expectation fails closed without calling gh.
rm -f "$work/count"
printf 'sha:%s\n' "$EXP" > "$work/seq"
out=$(PATH="$work/bin:$PATH" STUB_DIR="$work" STUB_SEQ="$work/seq" \
  EXPECTED_SHA=${EXP:0:12} GH_REPO=o/r NIGHTLY_TAG=nightly bash "$script" 2>&1)
rc=$?
if [ $rc -ne 0 ] && [ ! -e "$work/count" ]; then
  echo "ok   short expected sha rejected"
else
  echo "FAIL short expected sha accepted (rc=$rc)"
  failures=$((failures + 1))
fi

# Without test mode the override variables are ignored.
printf 'sha:%s\n' "$OLD" > "$work/seq"
rm -f "$work/count"
t0=$(now_ms)
PATH="$work/bin:$PATH" STUB_DIR="$work" STUB_SEQ="$work/seq" \
  EXPECTED_SHA=$EXP GH_REPO=o/r NIGHTLY_TAG=nightly \
  NIGHTLY_VERIFY_DEADLINE_MS=100 NIGHTLY_VERIFY_RETRY_DELAY_MS=1 \
  timeout 8 bash "$script" > /dev/null 2>&1
rc=$?
t1=$(now_ms)
# With the production 3 s pause, the run is still going after 8 s (timeout 124).
if [ $rc -eq 124 ]; then
  echo "ok   overrides ignored outside test mode"
else
  echo "FAIL overrides honoured outside test mode (rc=$rc, $((t1 - t0)) ms)"
  failures=$((failures + 1))
fi

echo "total scenario time: ${total_ms} ms (limit ${PROD_DEADLINE_MS} ms)"
if [ "$total_ms" -gt "$PROD_DEADLINE_MS" ]; then
  echo "FAIL total elapsed over the deadline"
  failures=$((failures + 1))
fi

if [ $failures -ne 0 ]; then
  echo "$failures failure(s)"
  exit 1
fi
echo "all scenarios passed"
