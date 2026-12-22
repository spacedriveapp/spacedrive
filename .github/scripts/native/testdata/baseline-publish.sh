#!/usr/bin/env bash
# Verbatim copy of the "Publish the rolling prerelease" run block as it was on
# main before the per-operation diagnostics. Only the mock tests read it, to
# compare the order and arguments of every gh call.
set -euo pipefail
title="Spacedrive Native test build (unsupported)"
notes="Unsupported test build of the gpui client from $SOURCE at ${SHA:0:8}. Developer ID signed; notarized: $NOTARIZED. It runs its own daemon against ~/Library/Application Support/Spacedrive Native Test and never touches a real library. Install: scripts/sdn"
if gh release view "$TAG" > /dev/null 2>&1; then
  gh api -X PATCH "repos/$GITHUB_REPOSITORY/git/refs/tags/$TAG" -f sha="$SHA" -F force=true > /dev/null
  gh release edit "$TAG" --title "$title" --notes "$notes" --prerelease --latest=false
  for old in $(gh release view "$TAG" --json assets --jq '.assets[].name'); do
    gh release delete-asset "$TAG" "$old" --yes
  done
  gh release upload "$TAG" out/* --clobber
else
  gh release create "$TAG" out/* --target "$SHA" --title "$title" --notes "$notes" --prerelease --latest=false
fi
gh release view "$TAG" --json tagName,isPrerelease,name,assets \
  --jq '{tag: .tagName, prerelease: .isPrerelease, name: .name, assets: [.assets[] | {name, size}]}'
