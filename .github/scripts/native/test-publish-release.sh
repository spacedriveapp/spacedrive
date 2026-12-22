#!/usr/bin/env bash
# Mock tests for publish-release.sh. A stub `gh` on PATH stands in for GitHub:
# no network, no real token. Each scenario runs the pre-change script
# (testdata/baseline-publish.sh) and the new one against the same stub, then
# compares the gh invocations and exit codes, and checks the diagnostic lines.
set -uo pipefail

here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/bin" "$work/repo/out"
touch "$work/repo/out/Spacedrive-Native-deadbeef.zip" "$work/repo/out/Spacedrive-Native-deadbeef.tar.gz"

cat > "$work/bin/gh" <<'STUB'
#!/usr/bin/env bash
# Logs "arg|arg|..." per call. FAIL=<op[,op]> fails those ops; LEAK=api|all makes it
# emit credential-like text in headers and body (tag-patch: stdout only) and
# stderr (other ops). A failing tag-patch prints a gh-style error on stderr.
(IFS='|'; echo "$*") >> "$STUB_LOG"
all="$*"
case "$1 $2" in
  "api -X") op=tag-patch ;;
  "release edit") op=release-edit ;;
  "release delete-asset") op=delete-asset ;;
  "release upload") op=upload ;;
  "release create") op=create ;;
  "release view")
    if [[ $all == *tagName* ]]; then op=final-view
    elif [[ $all == *--json* ]]; then op=list
    else op=view; fi ;;
  *) op=other ;;
esac
leak=0
[[ ${LEAK:-} == all || (${LEAK:-} == api && $op == tag-patch) ]] && leak=1
if [[ $leak == 1 && $op != tag-patch ]]; then
  echo "github_pat_TESTVALUE https://x.example/a?X-Amz-Signature=SIGTESTVALUE" >&2
fi
if [[ $op == list ]]; then
  echo "Spacedrive-Native-deadbeef.zip"
  echo "Spacedrive-Native-deadbeef.tar.gz"
  exit 0
fi
if [[ $op == tag-patch ]]; then
  if [[ $all == *--include* ]]; then
    if [[ ${FAIL:-} == tag-patch ]]; then printf 'HTTP/2.0 403 Forbidden\r\n'; else printf 'HTTP/2.0 200 OK\r\n'; fi
    printf 'Content-Type: application/json\r\n'
    [[ $leak == 1 ]] && printf 'Authorization: token ghs_TESTVALUE\r\n'
    printf '\r\n'
  fi
  [[ $leak == 1 ]] && echo '{"token":"ghp_TESTVALUE"}'
  if [[ ${FAIL:-} == tag-patch ]]; then
    echo 'gh: Resource not accessible by integration (HTTP 403)' >&2
    exit 1
  fi
  exit 0
fi
if [[ ",${FAIL:-}," == *",$op,"* ]]; then
  [[ $op == view ]] && exit 1
  exit 22
fi
exit 0
STUB
chmod +x "$work/bin/gh"

fails=0
fail() { echo "FAIL: $*"; fails=$((fails + 1)); }

run_script() { # <script> <log> <out>; prints exit code
  (
    cd "$work/repo" || exit 99
    export PATH="$work/bin:$PATH" STUB_LOG="$2" TAG=native-latest SHA=0123456789abcdef0123456789abcdef01234567 \
      GITHUB_REPOSITORY=example/repo SOURCE=main NOTARIZED=true GH_TOKEN=fake-token
    bash "$1" > "$3" 2>&1
  )
  echo $?
}

# scenario <name> <FAIL> <LEAK> <expected labels, space separated>
scenario() {
  local name=$1 failop=$2 leak=$3 expected=$4
  local d="$work/$name"
  mkdir -p "$d"
  export FAIL=$failop LEAK=$leak
  local rc_base rc_new
  rc_base=$(run_script "$here/testdata/baseline-publish.sh" "$d/base.log" "$d/base.out")
  rc_new=$(run_script "$here/publish-release.sh" "$d/new.log" "$d/new.out")
  [[ $rc_base == "$rc_new" ]] || fail "$name: exit code $rc_new != baseline $rc_base"

  # Strip the one allowed difference, then everything must be identical.
  local patch_lines
  patch_lines=$(grep -c '^api|' "$d/new.log" || true)
  if [[ $patch_lines -gt 0 ]]; then
    [[ $(grep -c '^api|.*|--include$' "$d/new.log") == "$patch_lines" ]] || fail "$name: PATCH not called with a single trailing --include"
    [[ $(grep -c -- '--include' "$d/new.log") == "$patch_lines" ]] || fail "$name: --include on another call"
  fi
  ! grep -q -- '--include' "$d/base.log" || fail "$name: baseline log has --include"
  sed '/^api|/s/|--include$//' "$d/new.log" > "$d/new.stripped"
  cmp -s "$d/base.log" "$d/new.stripped" || { fail "$name: gh calls differ from baseline"; diff "$d/base.log" "$d/new.stripped"; }

  local labels
  labels=$(grep '^native-publish ' "$d/new.out" | sed -E 's/^native-publish op=([^ ]+) .*/\1/' | tr '\n' ' ')
  [[ $labels == "$expected " ]] || fail "$name: labels '$labels' != '$expected '"
  grep '^native-publish ' "$d/new.out" | grep -Eqv '^native-publish op=[a-z-]+ exit=[0-9]+ http=([0-9]{3}|-)$' \
    && fail "$name: malformed diagnostic line"
  grep -q 'Spacedrive-Native-deadbeef' <(grep '^native-publish ' "$d/new.out") && fail "$name: asset name in diagnostic"
  grep '^native-publish ' "$d/new.out" | grep -Eq 'ghs_|ghp_|github_pat_|Signature|Authorization|token|fake-token' \
    && fail "$name: credential-like text in diagnostic"
  if [[ $leak == api ]] && grep -Eq 'ghs_TESTVALUE|ghp_TESTVALUE|github_pat_TESTVALUE|X-Amz-Signature|SIGTESTVALUE|fake-token' "$d/new.out"; then
    fail "$name: credential-like text in captured output"
  fi
  echo "$rc_new" > "$d/rc"
  echo "ok? $name (exit $rc_new): $(grep '^native-publish ' "$d/new.out" | tr '\n' ';')"
}

existing_ok="view tag-patch release-edit delete-asset delete-asset upload final-view"
scenario success "" "" "$existing_ok"
scenario success-leak-api "" api "$existing_ok"
scenario view-miss view "" "view create final-view"
scenario create-fails view,create "" "view create"
scenario tag-patch-403 tag-patch "" "view tag-patch"
scenario tag-patch-403-leak tag-patch api "view tag-patch"
scenario tag-patch-403-leak-all tag-patch all "view tag-patch"
scenario release-edit-fails release-edit "" "view tag-patch release-edit"
scenario delete-asset-fails delete-asset "" "view tag-patch release-edit delete-asset"
scenario upload-fails upload "" "view tag-patch release-edit delete-asset delete-asset upload"
scenario final-view-fails final-view "" "$existing_ok"
scenario success-leak-all "" all "$existing_ok"

# Specific assertions beyond the generic ones.
grep -qx 'native-publish op=tag-patch exit=1 http=403' "$work/tag-patch-403/new.out" || fail "tag-patch 403 line missing"
grep -qx 'gh: Resource not accessible by integration (HTTP 403)' "$work/tag-patch-403/new.out" || fail "tag-patch 403 gh stderr line missing"
grep -qx 'gh: Resource not accessible by integration (HTTP 403)' "$work/tag-patch-403-leak/new.out" || fail "tag-patch 403 gh stderr line missing under leak"
grep -qx 'native-publish op=tag-patch exit=0 http=200' "$work/success/new.out" || fail "tag-patch 200 line missing"
grep -qx 'native-publish op=view exit=1 http=-' "$work/view-miss/new.out" || fail "view miss line missing"
[[ $(cat "$work/view-miss/rc") == 0 ]] || fail "view miss failed the step"
[[ $(cat "$work/tag-patch-403/rc") != 0 ]] || fail "tag-patch 403 did not fail the step"
! grep -q 'release|edit' "$work/tag-patch-403/new.log" || fail "an op ran after the failed tag patch"
[[ $(cat "$work/final-view-fails/rc") == 22 ]] || fail "final-view failure exit code"
grep -qx 'native-publish op=release-edit exit=22 http=-' "$work/release-edit-fails/new.out" || fail "release-edit failure line"
grep -qx 'native-publish op=delete-asset exit=22 http=-' "$work/delete-asset-fails/new.out" || fail "delete-asset failure line"
grep -qx 'native-publish op=upload exit=22 http=-' "$work/upload-fails/new.out" || fail "upload failure line"
grep -qx 'native-publish op=create exit=22 http=-' "$work/create-fails/new.out" || fail "create failure line"
grep -qx 'native-publish op=final-view exit=22 http=-' "$work/final-view-fails/new.out" || fail "final-view failure line"

if [[ $fails -gt 0 ]]; then echo "$fails failure(s)"; exit 1; fi
echo "all native publish mock tests passed"
