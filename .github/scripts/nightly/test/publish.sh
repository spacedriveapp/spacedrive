# Sourced by run.sh: the publish step and restore.sh, run against the stateful
# mock gh. Uses $here $nd $tmp $nyml $NEW $OLD $STALE, ok, bad and mutating.
# shellcheck shell=bash disable=SC2154 # those are run.sh's

# The publish step's `run:` block is cut out of nightly.yml and executed in a
# scratch directory with the real scripts. Run 5000 built $NEW; the release
# holds what run 4242 built at $OLD.
publish_script() {  # <workflow file>
  awk '/- name: Move the nightly release to this commit/{f=1;next}
       f&&/^        run: \|/{r=1;next}
       r{ if ($0 ~ /^          / || $0 == "") { sub(/^          /, ""); print } else exit }' "$1" \
    | sed -e 's/\${{ github\.sha }}/${SHA}/g'
}
root=$(cd "$here/../../../.." && pwd)
old_title="Nightly ${OLD:0:12}"
new_title="Nightly ${NEW:0:12}"
R=$tmp/p/api/releases__tags__nightly

state() {  # <scenario-json>: a fresh release and work directory
  export MOCK_S=$tmp/p MOCK_LOG=$tmp/log; rm -rf "$MOCK_S" "$tmp/w"; : > "$MOCK_LOG"
  python3 -I "$here/mkstate.py" "$MOCK_S" "$1" || return 1
  mkdir -p "$MOCK_S/fail" "$tmp/w/dist" "$tmp/w/.github/scripts" "$tmp/w/scripts/ci"
  ln -s "$nd" "$tmp/w/.github/scripts/nightly"
  ln -s "$root/scripts/ci/verify-nightly-tag.sh" "$tmp/w/scripts/ci/verify-nightly-tag.sh"
  local z; for z in "$MOCK_S"/api/actions__artifacts__60?__zip; do unzip -q "$z" -d "$tmp/w/dist"; done
}
fails() { echo "$2 $3" > "$MOCK_S/fail/$1"; }  # <op.name> <times> <message>
in_w() { (cd "$tmp/w" && PATH="$here/bin:$PATH" GH_REPO=o/r SHA=$NEW RUN_ID=5000 RUN_ATTEMPT=1 \
  NIGHTLY_TAG=nightly GITHUB_STEP_SUMMARY=$tmp/summary "$@" 2>&1); }
run_publish() { publish_script "$nyml" > "$tmp/publish.sh"; out=$(in_w bash "$tmp/publish.sh"); rc=$?; }
run_restore() { out=$(in_w bash "$nd/restore.sh"); rc=$?; }
run_gate() { in_w bash "$nd/gate.sh"; }
# Release-changing calls in order, temporary paths and ids stripped.
calls() {
  grep -E '^(git push|gh release (create|edit|upload|delete)|gh api -X )' "$MOCK_LOG" \
    | sed -E 's#^gh release upload nightly .*/([^/]+)$#upload \1#; s#^gh api -X DELETE .*#delete-asset#; s#^gh api -X PATCH .* name=#rename #; s#^gh release (edit|create|delete).*#release \1#; s#^git push.*#push#; s#\.tmp-[0-9]+-[0-9]+$##'
}
live() { jq -S '[.assets[] | select(.name | contains(".tmp-") | not) | {name, digest}] | sort_by(.name)' "$R"; }
meta() { jq -r '.name, .body' "$R"; }
tag_now() { jq -r .object.sha "$MOCK_S/api/git__ref__tags__nightly"; }
check() {  # <name> <command...>
  local n=$1; shift
  if "$@"; then ok "$n"; else bad "$n (rc=$rc)"; echo "$out" | tail -30 | sed 's/^/     | /'; calls | sed 's/^/     > /'; fi
}
# Every upload came before the first change to a live asset, the title or the tag.
uploads_first() {
  [ "$(calls | grep -c '^upload ')" -ge "$1" ] \
    && calls | awk '/^(rename|release edit)/ { live = 1 } live && /^upload / { late = 1 } END { exit !(live && !late) }'
}
edit_then_push() { [ "$(calls | tail -2 | tr '\n' '|')" = "release edit|push|" ]; }
titles_untouched() { [ "$(sort -u "$MOCK_S/titles_at_upload")" = "$old_title" ]; }
published() {
  local f d
  [ "$rc" = 0 ] && [ "$(tag_now)" = "$NEW" ] && [ "$(jq -r .name "$R")" = "$new_title" ] || return 1
  [ "$(jq '.assets | length' "$R")" = "$(ls "$tmp/w/dist" | wc -l | tr -d ' ')" ] || return 1
  for f in "$tmp/w/dist"/*; do
    d=$(jq -r --arg n "${f##*/}" '.assets[] | select(.name == $n) | .digest' "$R")
    [ "$d" = "sha256:$(sha256f "$f")" ] || return 1
  done
}
sha256f() { if command -v sha256sum >/dev/null; then sha256sum "$1" | cut -d' ' -f1; else shasum -a 256 "$1" | cut -d' ' -f1; fi; }
E408="HTTP 408: Request Timeout (https://uploads.github.com/repos/o/r/releases/1/assets)"
WIN=sd-daemon-windows-x86_64.exe

echo "== publish step =="
state '{}'; run_publish
check "publishes every asset, then title and notes, then the tag" published
check "all 14 uploads precede any swap, edit or push" uploads_first 14
check "title and notes are edited just before the tag push" edit_then_push
check "logs the publish decision" grep -qF "publish decision: publishing $NEW (run 5000 attempt 1): gate passed" <<<"$out"

state '{}'; fails "upload.$WIN" 2 "$E408"; run_publish
check "408 midway: the retry succeeds" published
check "408 midway: title and notes unchanged until all uploads finish" titles_untouched
check "408 midway: the upload was tried 3 times, with backoff" \
  test "$(calls | grep -c "^upload $WIN\$") $(grep -E '^sleep (10|20)$' "$MOCK_LOG" | tr '\n' ' ')" = "3 sleep 10 sleep 20 "

for msg in "HTTP 502: Bad Gateway" "error connecting to api.github.com" 'Post "https://uploads.github.com/": read: connection reset by peer'; do
  state '{}'; fails upload.nightly.sha 1 "$msg"; run_publish
  check "retries: $msg" published
done

state '{}'; before=$(live; meta); fails "upload.$WIN" 99 "$E408"; run_publish
check "408 on every attempt: the step fails after 5" test "$rc" != 0 -a "$(calls | grep -c "^upload $WIN\$")" = 5
check "408 on every attempt: live assets, title, notes and tag are untouched" test "$before $OLD" = "$(live; meta) $(tag_now)"
out=$(run_gate); rc=$?
check "408 on every attempt: the gate still passes on the previous build" test "$rc" = 0

state '{}'; fails "upload.$WIN" 99 "HTTP 403: Resource not accessible by integration"; run_publish
check "403 is not retried" test "$rc" != 0 -a "$(calls | grep -c "^upload $WIN\$")" = 1

state '{}'
jq -n --arg n "$WIN.tmp-5000-1" '[{id: 7777, name: $n, state: "starter"}]' > "$MOCK_S/api/releases__1__assets"
fails "upload.$WIN" 1 "HTTP 422: Validation Failed (already_exists)"; run_publish
check "an unlisted leftover holding the name is deleted and the upload retried" \
  test "$rc" = 0 -a "$(grep -c '^gh api -X DELETE repos/o/r/releases/assets/7777$' "$MOCK_LOG")" = 1

state "{\"leftovers\":[\"$WIN.tmp-1-1\"]}"; run_publish
check "leftovers of an earlier run are removed" published

state '{"old_notes":true}'; run_publish
check "old-style release: recreated once, then published" published
check "old-style release: delete, tag push, create, uploads" \
  test "$(calls | head -4 | tr '\n' '|')" = "release delete|push|release create|upload sd-daemon-linux-x86_64|"

state '{"old_notes":true}'; echo 2 > "$MOCK_S/create_fail"; run_publish
check "create answers 403 twice: retried, then published" published
state '{"old_notes":true}'; echo 5 > "$MOCK_S/create_fail"; run_publish
check "five 403s on create: no upload, no second tag push" \
  test "$rc" != 0 -a "$(calls | grep -cE '^(upload|push)')" = 1

state '{}'; fails edit.release 2 "HTTP 502: Bad Gateway"; run_publish
check "a passing error on the title edit is retried" published

echo "== restore.sh =="
state '{"incident":true}'
out=$(run_gate); rc=$?
check "incident state: the gate halts before restore" grep -qF "commits disagree" <<<"$out"
run_restore
check "incident state: restore.sh succeeds" test "$rc" = 0
check "incident state: 7 assets restored" grep -qF "restoring $OLD from run 4242: 7 asset(s)" <<<"$out"
check "incident state: title back on the old commit" test "$(jq -r .name "$R")" = "$old_title"
check "incident state: the tag did not move and nothing was pushed" test "$(tag_now) $(grep -c '^git' "$MOCK_LOG")" = "$OLD 0"
out=$(run_gate); rc=$?
check "incident state: the unchanged gate passes" test "$rc" = 0

# A publish that dies while swapping is repaired by the next run.
state '{}'; before=$(live; meta); fails "patch.$WIN" 99 "HTTP 500: boom"; run_publish
check "swap fails midway: the step fails with title and tag unchanged" test "$rc" != 0 -a "$(jq -r .name "$R") $(tag_now)" = "$old_title $OLD"
rm "$MOCK_S/fail/patch.$WIN"; run_restore
check "swap fails midway: restore.sh puts the previous build back" test "$before" = "$(live; meta)"
out=$(run_gate); rc=$?
check "swap fails midway: the gate then passes" test "$rc" = 0

state '{"incident":true}'; fails "upload.sd-linux-x86_64" 1 "$E408"; run_restore; out=$(run_gate); rc=$?
check "restore retries a 408" test "$rc" = 0
state '{"incident":true}'; before=$(live; meta); fails "upload.sd-linux-x86_64" 99 "$E408"; run_restore
check "restore upload keeps failing: exit 0, no live asset or title changed" test "$rc" = 0 -a "$before" = "$(live; meta)"

state '{}'; run_restore
check "consistent release: restore.sh changes nothing" test "$rc $(mutating)" = "0 0"

refuses() {  # <name> <scenario-json> <reason>
  state "$2"; run_restore
  check "refuses, $1: no change" test "$rc $(mutating)" = "0 0"
  check "refuses, $1: says why" grep -qF -- "$3" <<<"$out"
  out=$(run_gate); rc=$?
  check "refuses, $1: the gate halts" test "$rc" != 0
}
refuses "tag and record disagree" "{\"incident\":true,\"tag\":\"$STALE\"}" "commits disagree"
refuses "nightly.sha and record disagree" "{\"incident\":true,\"nightly_sha\":\"$STALE\"}" "commits disagree"
refuses "artifact file hash mismatch" '{"incident":true,"record_file_mismatch":true}' "files inside the zip differ"
refuses "artifact digest mismatch" '{"incident":true,"art_digest_mismatch":true}' "differ from the record"
refuses "artifacts expired" '{"incident":true,"art_expired":true}' "have expired"
refuses "run gone" '{"incident":true,"run_gone":true}' "expired or unreadable"
refuses "wrong workflow" '{"incident":true,"run_path":".github/workflows/other.yml"}' "is not nightly.yml"
refuses "no record" '{"incident":true,"no_record":true}' "has no nightly-provenance.json"
refuses "unknown asset" '{"incident":true,"extra_asset":true}' "does not list: evil.bin"
# A zip whose bytes do not match the digest GitHub reports.
state '{"incident":true}'; echo tampered >> "$MOCK_S/api/actions__artifacts__501__zip"; run_restore
check "refuses, tampered zip: no change" test "$rc $(mutating)" = "0 0"

echo "== gate.sh: temporary names =="
state "{\"leftovers\":[\"$WIN.tmp-1-1\",\"sd-linux-x86_64.sha256.tmp-52904260427-2\",\"nightly.sha.tmp-1-1\",\"nightly-provenance.json.tmp-1-1\"]}"
out=$(run_gate); rc=$?
check "leftover temporary uploads are tolerated" test "$rc" = 0
for n in evil.bin.tmp-1-1 sd-linux-x86_64.tmp sd-linux-x86_64.tmp-1 sd-linux-x86_64.tmp-1-1.exe sd-linux-riscv64.tmp-1-1 xsd-linux-x86_64.tmp-1-1 sd-linux-x86_64.bak; do
  state "{\"leftovers\":[\"$n\"]}"; out=$(run_gate); rc=$?
  check "gate still halts on $n" test "$rc" != 0
done
# Asset deletes and renames in order, as "<delete|rename> <name>", from the stub.
# The live nightly.sha and provenance record are swapped only after every
# binary has been swapped and the stale assets removed, so the updater's
# fallback pointer never names binaries that are not there yet.
meta_last() {
  local payload=("$tmp/w/dist"/sd-*)
  awk -v want="${#payload[@]}" '
    $2 ~ /^nightly(\.sha|-provenance\.json)$/ { meta = 1; if ($1 == "rename") m[$2]++; next }
    meta { late = 1; next }
    $1 == "rename" { r++ }
    $1 == "delete" { d++ }
    END { exit !(!late && r >= want && d >= 1 && m["nightly.sha"] == 1 && m["nightly-provenance.json"] == 1) }
  ' "$MOCK_S/order"
}
state "{\"leftovers\":[\"$WIN.tmp-1-1\"]}"; run_publish
check "swap order: the publish succeeds" published
check "swap order: nightly.sha and the record come after every binary and the stale removal" meta_last

# A delete that answers 404 because the release read lagged is done, not fatal.
# Here the rename after the delete fails once; the retry's read still lists the
# deleted asset, so its second delete gets the 404.
for n in nightly.sha nightly-provenance.json "$WIN"; do
  state '{}'; fails "patch.$n" 1 "HTTP 500: boom"; fails "lag.$n" 1 lag; run_publish
  check "lagged read, 404 on the delete of $n: the publish completes" published
  check "lagged read, 404 on the delete of $n: the stub did answer a 404" test -e "$MOCK_S/answered404"
done
# Only a 404 on a delete is forgiven.
state '{}'; before=$(live; meta); fails "delete.nightly.sha" 99 "HTTP 403: Resource not accessible by integration"; run_publish
check "a 403 on a delete is still fatal" test "$rc" != 0 -a "$(tag_now)" = "$OLD"
state '{}'; fails "patch.nightly.sha" 99 "gh: Not Found (HTTP 404)"; run_publish
check "a 404 on a rename is still fatal" test "$rc" != 0 -a "$(tag_now)" = "$OLD"
state '{}'; fails "upload.$WIN" 99 "gh: Not Found (HTTP 404)"; run_publish
check "a 404 on an upload is still fatal" test "$rc" != 0 -a "$(calls | grep -c "^upload $WIN\$")" = 1

# A rename keeps the asset id. After the last swap, reads that still show the
# release as it was list the last payload file under this run's temporary name.
# The stale-asset cleanup must not delete it (that id is now the live asset),
# and the asset set is checked before nightly.sha, the record, title and tag move.
LAST=sd-windows-x86_64.exe.sha256
untouched() {  # the tag, title and live metadata are as before the run
  test "$(tag_now) $(jq -r .name "$R")" = "$OLD $old_title" && ! grep -qE '^rename nightly(\.sha|-provenance\.json)$' "$MOCK_S/order"
}
for n in 1 2 3 4; do
  state '{}'; fails "rlag.$LAST" $n lag; run_publish
  check "$n stale reads after the last swap: the publish completes with every asset" published
  check "$n stale reads after the last swap: $LAST is deleted once (the old copy), not again" \
    test "$(grep -c "^delete $LAST\$" "$MOCK_S/order")" = 1
  check "$n stale reads after the last swap: nothing was removed as stale" test "$(grep -c 'removing stale asset' <<<"$out")" = 0
done
# With 3 stale reads the cleanup read is stale, then the asset-set check reads 2
# more stale copies: it retried (sleeps of 10 and 20 seconds).
state '{}'; fails "rlag.$LAST" 3 lag; run_publish
check "3 stale reads: the asset-set check retried with backoff" \
  test "$(grep -E '^sleep (10|20)$' "$MOCK_LOG" | tr '\n' ' ')" = "sleep 10 sleep 20 "
# A release that stays stale for every read the check makes fails the publish.
state '{}'; fails "rlag.$LAST" 99 lag; run_publish
check "stale on every read: the publish fails, retrying at most 5 times" \
  test "$rc" != 0 -a "$(grep -c 'check the asset set: attempt' <<<"$out")" = 5
check "stale on every read: nightly.sha, the record, title and tag did not move" untouched

# An asset that is missing from the release at the check fails the publish.
state '{}'; fails "vanish.$LAST" 1 x; run_publish
check "asset missing at the check: the publish fails" test "$rc" != 0
check "asset missing at the check: says which one" grep -qF "missing [$LAST]" <<<"$out"
check "asset missing at the check: nightly.sha, the record, title and tag did not move" untouched
check "asset missing at the check: the error is red" grep -qF "::error::the release assets do not match dist" <<<"$out"

# A stale-platform asset (one the record lists and this dist no longer builds)
# whose delete answered a false 404 is still on the release: extra, so the
# publish fails before the metadata moves. publish-assets.sh runs by itself here.
stale_platform() {  # <fail the delete with a 404: 0|1>
  state '{}'
  echo "$NEW" > "$tmp/w/dist/nightly.sha"; echo '{}' > "$tmp/w/dist/nightly-provenance.json"
  jq '.assets += [{id: 999, name: "sd-linux-riscv64", digest: ("sha256:" + ("5" * 64))}]' "$R" > "$R.new" && mv "$R.new" "$R"
  [ "$1" = 0 ] || fails "delete.sd-linux-riscv64" 99 "gh: Not Found (HTTP 404)"
  out=$(in_w bash "$nd/publish-assets.sh" dist); rc=$?
}
stale_platform 1
check "stale asset left in place by a false 404: the publish fails" test "$rc" != 0
check "stale asset left in place by a false 404: says which one" grep -qF "extra [sd-linux-riscv64]" <<<"$out"
check "stale asset left in place by a false 404: nightly.sha and the record did not move" \
  test "$(grep -cE '^rename nightly(\.sha|-provenance\.json)$' "$MOCK_S/order")" = 0
stale_platform 0
check "stale platform asset is removed and the publish completes" \
  test "$rc" = 0 -a "$(jq '.assets | length' "$R")" = "$(ls "$tmp/w/dist" | wc -l | tr -d ' ')" && ! jq -e 'any(.assets[]; .name == "sd-linux-riscv64")' "$R" >/dev/null
