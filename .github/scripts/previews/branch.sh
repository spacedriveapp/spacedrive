#!/usr/bin/env bash
# Edits the orphan previews branch: "publish" adds a pull request's images,
# "prune" removes directories. The branch is rewritten as a single parentless
# commit each time, so removed images do not stay in its history.
#
#   branch.sh publish <pr> <sha> <stage-dir>   adds pr-<n>/<sha>, keeps the PR's older shas
#   branch.sh trim <pr> <sha>                  removes the PR's shas except <sha>
#   branch.sh prune <pr>...           removes pr-<n>
#   branch.sh prune-closed            removes every pr-<n> whose pull request is not open
#
# Needs GH_TOKEN (contents: write) and GITHUB_REPOSITORY.
set -euo pipefail

branch=previews
work="$(mktemp -d)"
auth="AUTHORIZATION: basic $(printf 'x-access-token:%s' "$GH_TOKEN" | base64 | tr -d '\n')"
echo "::add-mask::$(printf 'x-access-token:%s' "$GH_TOKEN" | base64 | tr -d '\n')"

git_() {
	git -C "$work" -c "http.https://github.com/.extraheader=$auth" \
		-c user.name="github-actions[bot]" -c user.email="41898282+github-actions[bot]@users.noreply.github.com" "$@"
}

edit_branch() {
	local apply="$1"
	for attempt in 1 2 3 4 5; do
		rm -rf "$work"
		mkdir -p "$work"
		git -C "$work" init -q
		git -C "$work" remote add origin "${PREVIEWS_REMOTE:-https://github.com/$GITHUB_REPOSITORY.git}"
		local lease=""
		if git_ fetch -q --depth=1 origin "$branch" 2>/dev/null; then
			lease="$(git_ rev-parse FETCH_HEAD)"
			git_ checkout -q --detach FETCH_HEAD
		fi
		git_ checkout -q --orphan "$branch-next"
		$apply
		cat > "$work/README.md" <<'EOF'
Preview images for pull requests, written by .github/workflows/client-ci.yml and pruned by .github/workflows/previews-cleanup.yml. Nothing here is source. This branch is rewritten as one commit on every change.
EOF
		git_ add -A
		if [ -n "$lease" ] && git_ diff --cached --quiet "$lease"; then
			echo "Nothing to change on $branch"
			return 0
		fi
		git_ commit -q -m "Previews"
		if [ -n "$lease" ]; then
			git_ push -q --force-with-lease="$branch:$lease" origin "$branch-next:refs/heads/$branch" && return 0
		else
			git_ push -q origin "$branch-next:refs/heads/$branch" && return 0
		fi
		echo "Push raced with another update, retrying ($attempt)"
		sleep $((attempt * 2))
	done
	echo "Could not update $branch" >&2
	return 1
}

cmd="${1:?usage: branch.sh publish|prune|prune-closed}"
shift
case "$cmd" in
publish)
	pr="$1"; sha="$2"; stage="$(cd "$3" && pwd)"
	# The stage comes from a job that ran pull request code, so only the
	# expected layout of plain PNG files is published.
	unexpected="$(find "$stage" -mindepth 1 \
		! \( -type d \( -path "$stage/before" -o -path "$stage/after" -o -path "$stage/sheet" -o -path "$stage/thumb" \) \) \
		! \( -type f -name '*.png' \( -path "$stage/before/*" -o -path "$stage/after/*" -o -path "$stage/sheet/*" -o -path "$stage/thumb/*" \) \) \
		-print)"
	while IFS= read -r -d '' file; do
		if [ "$(head -c 8 "$file" | od -An -tx1 | tr -d ' \n')" != "89504e470d0a1a0a" ]; then
			unexpected+="$file (not a PNG)"$'\n'
		fi
	done < <(find "$stage" -type f -name '*.png' -print0)
	if [ -n "$unexpected" ]; then
		echo "Unexpected files in the stage, nothing published:" >&2
		echo "$unexpected" >&2
		exit 1
	fi
	apply_publish() {
		rm -rf "$work/pr-$pr/$sha"
		mkdir -p "$work/pr-$pr/$sha"
		cp -R "$stage"/. "$work/pr-$pr/$sha/"
	}
	edit_branch apply_publish
	;;
trim)
	pr="$1"; keep="$2"
	apply_trim() {
		for dir in "$work/pr-$pr"/*; do
			[ -d "$dir" ] || continue
			[ "${dir##*/}" = "$keep" ] || rm -rf "$dir"
		done
	}
	edit_branch apply_trim
	;;
prune)
	apply_prune() {
		for pr in "$@"; do rm -rf "$work/pr-$pr"; done
	}
	prune_args=("$@")
	apply_prune_args() { apply_prune "${prune_args[@]}"; }
	edit_branch apply_prune_args
	;;
prune-closed)
	apply_closed() {
		for dir in "$work"/pr-*; do
			[ -d "$dir" ] || continue
			pr="${dir##*/pr-}"
			state="$(gh pr view "$pr" --repo "$GITHUB_REPOSITORY" --json state --jq .state 2>/dev/null || echo UNKNOWN)"
			if [ "$state" != "OPEN" ] && [ "$state" != "UNKNOWN" ]; then
				echo "Removing pr-$pr ($state)"
				rm -rf "$dir"
			fi
		done
	}
	edit_branch apply_closed
	;;
*)
	echo "unknown command $cmd" >&2
	exit 2
	;;
esac
