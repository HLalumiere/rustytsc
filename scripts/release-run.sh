#!/usr/bin/env bash
# The CI run whose packages a release publishes: main's, on the tag's own commit, where
# every job passed (the smoke tests too) and the packages are still kept. So a release is
# what was tested, not a second build, and a commit that never passed can't be released.
#
#   scripts/release-run.sh TAG      prints the run's id; exits 1, saying why, without one
#
# CI's "The run to release" job runs it (.github/workflows/ci.yml). Needs gh, signed in
# (GH_TOKEN), with GITHUB_REPOSITORY or in a checkout. TAG can be any commit too, to try it.
set -euo pipefail
tag=${1:?usage: release-run.sh TAG}
repo=${GITHUB_REPOSITORY:-$(gh repo view --json nameWithOwner --jq .nameWithOwner)}
fail() { echo "${GITHUB_ACTIONS:+::error::}$*" >&2; exit 1; }

sha=$(gh api "repos/$repo/commits/$tag" --jq .sha 2> /dev/null) || fail "$tag: no such tag in $repo"
short=${sha:0:7}
# Pushes to main only: a tag's run, or one started by hand, doesn't count.
runs=$(gh api "repos/$repo/actions/workflows/ci.yml/runs?head_sha=$sha&branch=main&event=push" \
    --jq '.workflow_runs[] | "\(.id) \(.conclusion // .status)"')
[ -n "$runs" ] || fail "$tag ($short) has no CI run on main: merge it, and tag it once its run passed"
while read -r id result; do
    [ "$result" = success ] || { why="run $id: $result"; continue; }
    kept=$(gh api "repos/$repo/actions/runs/$id/artifacts?per_page=100" --jq '.artifacts[] | select(.expired | not) | .name')
    missing=
    for name in deb rpm rustytsc-x86_64.flatpak; do
        grep -qxF "$name" <<< "$kept" || missing+=" $name"
    done
    [ -z "$missing" ] && { echo "$id"; exit 0; }
    why="run $id passed, but these packages are gone:$missing (run it again)"
done <<< "$runs"
fail "$tag ($short) has no CI run on main to release: $why"
