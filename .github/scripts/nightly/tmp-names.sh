# shellcheck shell=bash
# Sourced by gate.sh and restore.sh (publish-assets.sh does not source it; its
# own temporary names come from TMP_SUFFIX in assets.sh). An asset is uploaded under
# `<asset name>.tmp-<run id>-<run attempt>` and renamed once its digest checks
# out, so a run that died can leave such a file behind. No updater looks an
# asset up by such a name. This regex (jq syntax) matches those leftovers and
# nothing else: only the names the nightly publishes, with that exact suffix.
# shellcheck disable=SC2034 # read by the scripts that source this
readonly NIGHTLY_TMP_RE='^(sd(-daemon)?-(macos|linux|windows)-(aarch64|x86_64)(\.exe)?(\.sha256)?|nightly\.sha|nightly-provenance\.json)\.tmp-[0-9]+-[0-9]+$'
