#!/usr/bin/env bash
# Creates or updates the one "Previews" comment on a pull request.
#   post-comment.sh <pr> <body-file>
set -euo pipefail

pr="${1:?}"
body="${2:?}"
marker="<!-- sd-previews -->"

id="$(gh api --paginate "repos/$GITHUB_REPOSITORY/issues/$pr/comments" \
	--jq ".[] | select(.user.login == \"github-actions[bot]\" and (.body | contains(\"$marker\"))) | .id" | head -n1)"

if [ -n "$id" ]; then
	gh api --method PATCH "repos/$GITHUB_REPOSITORY/issues/comments/$id" -F "body=@$body" --jq .html_url
else
	gh api --method POST "repos/$GITHUB_REPOSITORY/issues/$pr/comments" -F "body=@$body" --jq .html_url
fi
