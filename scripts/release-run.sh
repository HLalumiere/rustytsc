#!/usr/bin/env bash
# The CI run whose packages a release publishes: one where every job passed on exactly the
# tag's files, and whose packages are still kept. (The tests aren't among its jobs: they ran
# on the maintainer's computer before the merge, scripts/check.sh.) That is main's
# run on the tag's commit, or, when main's found those files tested already, the branch's
# run before the merge (scripts/tested-run.sh). Main's own run must have passed on the
# commit either way, CodeQL too, and main have no open alert of high or critical severity.
# So a release is what main's run built, not a second build.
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
# Main's run on the commit itself: a tag's run, or one started by hand, doesn't count.
results=$(gh api "repos/$repo/actions/workflows/ci.yml/runs?head_sha=$sha&branch=main&event=push" \
    --jq '.workflow_runs[] | .conclusion // .status') || fail "can't read CI's runs"
[ -n "$results" ] || fail "$tag ($short) has no CI run on main: merge it, and tag it once its run passed"
grep -qx success <<< "$results" || fail "$tag ($short): CI's run on main didn't pass (${results//$'\n'/, })"
run=$(bash "$(dirname "$0")/tested-run.sh" "$sha") || fail "$tag ($short) has no run with packages to release: start CI on main by hand"
scanned
echo "$run"
