#!/usr/bin/env bash
# The CI run that already built and tested exactly these files: passed whole, on main or
# started by hand on a branch, with all of its packages still kept. Files are compared by
# git's tree, so a merge that changed nothing on the way counts as the branch it merged.
#
#   scripts/tested-run.sh COMMIT        prints the run's id; exits 1, saying why, without one
#
# Used by CI on main, which then has nothing left to do (.github/workflows/ci.yml, "Tested
# already?"), and by a release, which publishes that run's packages (scripts/release-run.sh).
# Needs gh, signed in (GH_TOKEN), with GITHUB_REPOSITORY or in a checkout.
set -euo pipefail
commit=${1:?usage: tested-run.sh COMMIT}
repo=${GITHUB_REPOSITORY:-$(gh repo view --json nameWithOwner --jq .nameWithOwner)}
tree=$(gh api "repos/$repo/commits/$commit" --jq .commit.tree.sha) || { echo "$commit: no such commit in $repo" >&2; exit 1; }
why="no CI run of the same files passed"
# Newest first. A tag's run and the weekly one pass without building packages: they fall out below.
# Our own pushes and runs started by hand only, never a pull request's.
runs=$(gh api "repos/$repo/actions/workflows/ci.yml/runs?status=success&per_page=100" --jq ".workflow_runs[]
    | select(.head_commit.tree_id == \"$tree\" and .head_repository.full_name == \"$repo\"
        and (.event == \"push\" or .event == \"workflow_dispatch\")) | .id") || { echo "can't read CI's runs" >&2; exit 1; }
for id in $runs; do
    kept=$(gh api "repos/$repo/actions/runs/$id/artifacts?per_page=100" --jq '.artifacts[] | select(.expired | not) | .name') || continue
    missing=
    for name in notices deb-ubuntu24.04 deb-ubuntu26.04 deb-debian13 rpm appimage rustytsc-x86_64.flatpak; do
        grep -qxF "$name" <<< "$kept" || missing+=" $name"
    done
    [ -n "$missing" ] || { echo "$id"; exit 0; }
    why="run $id passed, but doesn't have these packages (any more):$missing"
done
echo "$why" >&2
exit 1
