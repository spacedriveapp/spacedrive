#!/usr/bin/env bash
# Publishes the rolling prerelease for native-build.yml.
#
# Needs TAG, SHA, SOURCE, NOTARIZED, GITHUB_REPOSITORY and GH_TOKEN in the
# environment, and the build output in ./out.
#
# Every release operation prints one diagnostic line after it runs:
#   native-publish op=<op> exit=<code> http=<status or ->
# so a failing step names the call that failed. The line carries nothing else:
# no asset names, headers, bodies, stderr text or tokens. http= is the status
# code read from the status line of `gh api --include`; everything else in that
# response is dropped before anything is printed. The operations, their order,
# their arguments and the way a failure ends the step are unchanged, except for
# the added --include on the tag PATCH.
set -euo pipefail

native_publish_label() {
  printf 'native-publish op=%s exit=%s http=%s\n' "$1" "$2" "${3:--}"
}

# native_publish_run <op> <command...>: run it, label it, return its exit code.
native_publish_run() {
  local op=$1 rc=0
  shift
  "$@" || rc=$?
  native_publish_label "$op" "$rc" -
  return "$rc"
}

# The initial view only picks a path. Its miss is not a failure, so the caller
# tests the exit code; output is discarded as before.
native_publish_view() {
  local rc=0
  gh release view "$TAG" > /dev/null 2>&1 || rc=$?
  native_publish_label view "$rc" -
  return "$rc"
}

native_publish_tag_patch() {
  local rc=0 out status=-
  out=$(gh api -X PATCH "repos/$GITHUB_REPOSITORY/git/refs/tags/$TAG" -f sha="$SHA" -F force=true --include 2> /dev/null) || rc=$?
  if [[ ${out%%$'\n'*} =~ ^HTTP/[0-9.]+[[:space:]]+([0-9]{3}) ]]; then
    status=${BASH_REMATCH[1]}
  fi
  unset out
  native_publish_label tag-patch "$rc" "$status"
  return "$rc"
}

title="Spacedrive Native test build (unsupported)"
notes="Unsupported test build of the gpui client from $SOURCE at ${SHA:0:8}. Developer ID signed; notarized: $NOTARIZED. It runs its own daemon against ~/Library/Application Support/Spacedrive Native Test and never touches a real library. Install: scripts/sdn"
if native_publish_view; then
  native_publish_tag_patch
  native_publish_run release-edit gh release edit "$TAG" --title "$title" --notes "$notes" --prerelease --latest=false
  for old in $(gh release view "$TAG" --json assets --jq '.assets[].name'); do
    native_publish_run delete-asset gh release delete-asset "$TAG" "$old" --yes
  done
  native_publish_run upload gh release upload "$TAG" out/* --clobber
else
  native_publish_run create gh release create "$TAG" out/* --target "$SHA" --title "$title" --notes "$notes" --prerelease --latest=false
fi
native_publish_run final-view gh release view "$TAG" --json tagName,isPrerelease,name,assets \
  --jq '{tag: .tagName, prerelease: .isPrerelease, name: .name, assets: [.assets[] | {name, size}]}'
