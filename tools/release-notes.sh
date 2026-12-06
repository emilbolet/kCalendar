#!/bin/sh
# Prints the CHANGELOG.md section of one version (the release's notes), or fails when there is none:
#   tools/release-notes.sh 0.2.0
# The section starts at a heading "## 0.2.0" (anything may follow, e.g. a date) and ends at the
# next "## ". An "## Unreleased (0.2.0)" heading does not count: rename it in the release commit.
set -eu
v=${1:?usage: $0 VERSION}
notes=$(awk -v v="$v" '
    /^## / { if (on) exit; on = ($2 == v) ; next }
    on { print }
' CHANGELOG.md)
if [ -z "$(printf %s "$notes" | tr -d '[:space:]')" ]; then
    echo "CHANGELOG.md has no \"## $v\" section" >&2
    exit 1
fi
printf '%s\n' "$notes"
