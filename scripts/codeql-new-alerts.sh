#!/usr/bin/env bash
# The CodeQL alerts open on a branch and not on main, for .github/workflows/codeql.yml:
# exits 1 when one is of high or critical severity (or an error), 2 when GitHub can't be
# asked. An alert dismissed on GitHub is open nowhere, so it doesn't count.
#
# Usage: scripts/codeql-new-alerts.sh refs/heads/BRANCH [BASE_REF]
#   Needs gh, signed in (GH_TOKEN), and jq. GITHUB_REPOSITORY names the repository
#   (HLalumiere/rustytsc).
set -euo pipefail
ref=${1:?usage: scripts/codeql-new-alerts.sh refs/heads/BRANCH [BASE_REF]}
base=${2:-refs/heads/main}
repo=${GITHUB_REPOSITORY:-HLalumiere/rustytsc}

# open_alerts REF: its open alerts, as one JSON array.
open_alerts() {
    gh api --paginate --method GET "repos/$repo/code-scanning/alerts" \
        -f tool_name=CodeQL -f state=open -f per_page=100 -f ref="$1" | jq -s 'add // []'
}
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
open_alerts "$ref" > "$tmp/here" || { echo "can't read the alerts of $ref"; exit 2; }
open_alerts "$base" > "$tmp/there" || { echo "can't read the alerts of $base"; exit 2; }

new=$(jq -n --slurpfile here "$tmp/here" --slurpfile there "$tmp/there" \
    '($there[0] | map(.number)) as $known | $here[0] | map(select(.number as $n | $known | index($n) | not))')
echo "$ref: $(jq length "$tmp/here") open, $(jq length <<< "$new") of them not on $base"
jq -r '.[] | "  \(.rule.security_severity_level // .rule.severity): \(.rule.id) at \(.most_recent_instance.location.path):\(.most_recent_instance.location.start_line)  \(.html_url)"' <<< "$new"
bad=$(jq '[.[] | (.rule.security_severity_level // .rule.severity) | select(. == "critical" or . == "high" or . == "error")] | length' <<< "$new")
if [ "$bad" -gt 0 ]; then
    echo "$bad new alerts of high or critical severity: fix them, or dismiss them on GitHub with a reason, then run this job again"
    exit 1
fi
