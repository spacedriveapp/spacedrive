# shellcheck shell=bash
# Sourced by publish-assets.sh and restore.sh: replaces release assets without
# `gh release upload --clobber`, which deletes the old asset before it uploads
# the new one and does not retry HTTP 408.
#
#   stage_asset <file>   upload under a temporary name and check the digest
#                        GitHub reports; the live asset is not touched
#   swap_asset <file>    delete the live asset and rename the staged one
#
# One asset at a time. Every attempt re-reads the release first, so a request
# that took effect although its response was lost is not repeated.
#
# Needs: GH_REPO RUN_ID RUN_ATTEMPT, NIGHTLY_TAG (default nightly), gh.

: "${GH_REPO:?GH_REPO is required}" "${RUN_ID:?RUN_ID is required}" "${RUN_ATTEMPT:?RUN_ATTEMPT is required}"
TAG=${NIGHTLY_TAG:-nightly}
readonly TMP_SUFFIX=".tmp-$RUN_ID-$RUN_ATTEMPT"
# Waits of 10, 20, 40 and 80 seconds between the attempts.
readonly ATTEMPTS=5
readonly FIRST_DELAY=10
# A single upload that hangs is cut off and retried.
readonly UPLOAD_TIMEOUT=300
assets_work=$(mktemp -d) || exit 1
ERR=$assets_work/err

sha256_of() {
  if command -v sha256sum >/dev/null; then sha256sum "$1" | cut -d' ' -f1; else shasum -a 256 "$1" | cut -d' ' -f1; fi
}

read_rel() { rel=$(gh api "repos/$GH_REPO/releases/tags/$TAG" 2>"$ERR"); }
rel_id() { jq -r --arg n "$1" '[.assets[] | select(.name == $n) | .id][0] // ""' <<<"$rel"; }
rel_digest() { jq -r --arg n "$1" '[.assets[] | select(.name == $n) | .digest][0] // ""' <<<"$rel"; }
# An asset that is already gone is what a delete is after, so a 404 on a delete
# counts as done: a re-read that lagged can name an asset an earlier attempt
# removed. Nothing else does; every other error, and a 404 on any other call,
# stays an error.
delete_id() {
  gh api -X DELETE "repos/$GH_REPO/releases/assets/$1" >/dev/null 2>"$ERR" && return 0
  grep -qE 'HTTP 404' "$ERR"
}

# 408, 5xx and network errors are worth another attempt; so is "already
# exists", which the next attempt resolves by reading the release. 75 is a
# step asking for a retry, 124 and 137 are `timeout`.
transient() {  # <exit code>
  case $1 in 75 | 124 | 137) return 0 ;; esac
  grep -qE 'HTTP (408|5[0-9][0-9])|already[_ ]exists' "$ERR" && return 0
  grep -qE 'HTTP [0-9]{3}' "$ERR" && return 1
  grep -qiE 'time(d )?out|connection (reset|refused|closed)|broken pipe|EOF|TLS handshake|stream error|GOAWAY|dial tcp|no such host|network is unreachable|temporary failure|server closed|error connecting|deadline exceeded' "$ERR"
}

with_retry() {  # <what> <command...>
  local what=$1 n rc delay=$FIRST_DELAY
  shift
  for ((n = 1; n <= ATTEMPTS; n++)); do
    : > "$ERR"
    "$@"
    rc=$?
    [ "$rc" = 0 ] && return 0
    echo "$what: attempt $n/$ATTEMPTS failed (exit $rc): $(tr '\n' ' ' < "$ERR")"
    transient "$rc" || { echo "$what: not retryable"; return 1; }
    [ "$n" = "$ATTEMPTS" ] && break
    sleep "$delay"
    delay=$((delay * 2))
  done
  return 1
}

# A failed upload can leave an empty asset that holds the name without showing
# up on the release object. The asset list endpoint is where to find it.
drop_unlisted() {  # <name>
  local id
  id=$(gh api "repos/$GH_REPO/releases/$(jq -r .id <<<"$rel")/assets?per_page=100" 2>/dev/null \
    | jq -r --arg n "$1" '[.[] | select(.name == $n) | .id][0] // ""')
  [ -z "$id" ] || gh api -X DELETE "repos/$GH_REPO/releases/assets/$id" >/dev/null 2>&1
}

_upload() {  # <path>
  if command -v timeout >/dev/null; then
    timeout "$UPLOAD_TIMEOUT" gh release upload "$TAG" "$1" 2>"$ERR"
  else
    gh release upload "$TAG" "$1" 2>"$ERR"
  fi
}

_stage_once() {  # <file> <name> <sha256:digest>
  local file=$1 name=$2 want=$3 tmp=$2$TMP_SUFFIX id got
  read_rel || return 1
  [ "$(rel_digest "$name")" = "$want" ] && return 0
  id=$(rel_id "$tmp")
  if [ -n "$id" ]; then
    [ "$(rel_digest "$tmp")" = "$want" ] && return 0
    delete_id "$id" || return 1   # what a failed upload left behind
  fi
  cp "$file" "$assets_work/$tmp" || return 2
  local rc
  _upload "$assets_work/$tmp"
  rc=$?
  if [ "$rc" != 0 ]; then
    ! grep -qE 'already[_ ]exists' "$ERR" || drop_unlisted "$tmp"
    return "$rc"
  fi
  read_rel || return 1
  got=$(rel_digest "$tmp")
  [ "$got" = "$want" ] && return 0
  echo "uploaded $tmp has digest '$got', expected $want" > "$ERR"
  return 75
}

_swap_once() {  # <name> <sha256:digest>
  local name=$1 want=$2 tmp=$1$TMP_SUFFIX id tid
  read_rel || return 1
  id=$(rel_id "$name"); tid=$(rel_id "$tmp")
  if [ "$(rel_digest "$name")" = "$want" ]; then
    [ -z "$tid" ] || delete_id "$tid" || return 1
    return 0
  fi
  if [ -z "$tid" ] || [ "$(rel_digest "$tmp")" != "$want" ]; then
    echo "staged asset $tmp is missing or wrong; $name is left as it is" > "$ERR"
    return 2
  fi
  [ -z "$id" ] || delete_id "$id" || return 1
  gh api -X PATCH "repos/$GH_REPO/releases/assets/$tid" -f "name=$name" >/dev/null 2>"$ERR"
}

_remove_once() {  # <name>
  local id
  read_rel || return 1
  id=$(rel_id "$1")
  [ -z "$id" ] || delete_id "$id"
}

stage_asset() { local n=${1##*/}; with_retry "upload $n" _stage_once "$1" "$n" "sha256:$(sha256_of "$1")"; }
swap_asset() { local n=${1##*/}; with_retry "replace $n" _swap_once "$n" "sha256:$(sha256_of "$1")"; }
remove_asset() { with_retry "remove $1" _remove_once "$1"; }
