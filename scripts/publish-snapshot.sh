#!/usr/bin/env bash
# Puts the files of one commit into a clone of the public GitHub repository as a single new commit,
# so GitHub gets each release without the history of the working repository.
# Usage: scripts/publish-snapshot.sh <path to the GitHub clone> [commit, default HEAD]
# It commits in the clone and pushes nothing. It tags the commit only when its version is new, and
# PUBLISH_MESSAGE replaces the commit message, for a change between releases.
# Check the commit there, then push it, and the tag if there is one.
set -euo pipefail
clone="${1:?usage: scripts/publish-snapshot.sh <github clone> [commit]}"
ref="${2:-HEAD}"
repo="$(cd "$(dirname "$0")/.." && pwd)"

git -C "$clone" rev-parse --is-inside-work-tree >/dev/null
if [[ -n "$(git -C "$clone" status --porcelain)" ]]; then
    echo "$clone has uncommitted changes" >&2
    exit 1
fi
version="$(git -C "$repo" show "$ref:Cargo.toml" | sed -n 's/^version = "\(.*\)"/\1/p' | head -1)"

git -C "$clone" rm -rq --ignore-unmatch .
git -C "$repo" archive "$ref" | tar -x -C "$clone"
git -C "$clone" add -A
git -C "$clone" commit -q -m "${PUBLISH_MESSAGE:-Phenomesh $version}"
if git -C "$clone" rev-parse -q --verify "refs/tags/v$version" >/dev/null; then
    echo "committed in $clone; v$version is already tagged, so this is not a new release"
    echo "push with: git -C $clone push origin HEAD"
else
    git -C "$clone" tag "v$version"
    echo "committed Phenomesh $version in $clone and tagged it v$version"
    echo "push with: git -C $clone push origin HEAD v$version"
fi
