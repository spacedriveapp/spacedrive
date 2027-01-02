#!/usr/bin/env bash
# Writes the nightly release notes for a commit: notes.sh <full sha> <out file>.
# gate.sh reads the commit from the "at <sha>" phrase; the workflow looks for
# the "edited in place" sentence.
set -u
sha=${1:?usage: notes.sh <sha> <out>}
cat > "${2:?usage: notes.sh <sha> <out>}" <<NOTES
Rolling nightly build of the CLI and daemon from \`main\` at $sha.

Unsigned, may break, replaced on every push. This release is edited in place: its tag moves to the commit above and the assets are replaced, so watching the repository for releases does not notify on nightly builds. Opt in with \`sd config set update.channel nightly\` and run \`sd update\`; see docs/core/releases.mdx.
NOTES
