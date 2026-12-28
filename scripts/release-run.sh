#!/usr/bin/env bash
# The CI run whose packages a release publishes: main's, on the tag's own commit, where
# every job passed (the smoke tests too) and the packages are still kept. CodeQL must
# have passed on the commit there too, and main have no open alert of high or critical
# severity. So a release is what was tested, not a second build, and a commit that never
# passed can't be released.
#
#   scripts/release-run.sh TAG      prints the run's id; exits 1, saying why, without one
#
# CI's "The run to release" job runs it (.github/workflows/ci.yml). Needs gh, signed in
# (GH_TOKEN), with GITHUB_REPOSITORY or in a checkout. TAG can be any commit too, to try it.
set -euo pipefail
tag=${1:?usage: release-run.sh TAG}
repo=${GITHUB_REPOSITORY:-$(gh repo view --json nameWithOwner --jq .nameWithOwner)}
fail() { echo "${GITHUB_ACTIONS:+::error::}$*" >&2; exit 1; }

# scanned: fails unless CodeQL's run on main for the commit passed (.github/workflows/codeql.yml)
# and main has no open alert of high or critical severity (one dismissed on GitHub isn't open).
scanned() {
    local results alerts
    results=$(gh api "repos/$repo/actions/workflows/codeql.yml/runs?head_sha=$sha&branch=main&event=push" \
        --jq '.workflow_runs[] | .conclusion // .status') || fail "can't read CodeQL's runs"
    [ -n "$results" ] || fail "$tag ($short) has no CodeQL run on main"
    grep -qx success <<< "$results" || fail "$tag ($short): CodeQL's run on main didn't pass (${results//$'\n'/, }): wait for it, or run it again"
    alerts=$(gh api --paginate "repos/$repo/code-scanning/alerts?tool_name=CodeQL&state=open&ref=refs/heads/main&per_page=100" \
        --jq '.[] | (.rule.security_severity_level // .rule.severity) as $s | select($s == "critical" or $s == "high" or $s == "error") | "\($s): \(.rule.id) \(.html_url)"') || fail "can't read CodeQL's alerts"
    [ -z "$alerts" ] || { echo "$alerts" >&2; fail "main has open CodeQL alerts of high or critical severity: fix them, or dismiss them on GitHub with a reason"; }
}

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
    for name in notices deb-ubuntu24.04 deb-ubuntu26.04 deb-debian13 rpm appimage rustytsc-x86_64.flatpak; do
        grep -qxF "$name" <<< "$kept" || missing+=" $name"
    done
    [ -z "$missing" ] && { scanned; echo "$id"; exit 0; }
    why="run $id passed, but these packages are gone:$missing (run it again)"
done <<< "$runs"
fail "$tag ($short) has no CI run on main to release: $why"
