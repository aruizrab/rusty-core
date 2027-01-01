#!/usr/bin/env bash
# Apply the repository settings that GitHub does not read from files. Safe to
# run again. Needs the gh CLI signed in as a repository admin.
# It makes the repository PUBLIC.
# Usage: scripts/configure-repo.sh [owner/name]
set -euo pipefail

repo=repos/${1:-aruizrab/rusty-core}
cd "$(dirname "$0")/.."

echo "Visibility, merge and sign-off settings"
gh api --silent -X PATCH "$repo" --input - <<'JSON'
{
  "visibility": "public",
  "description": "A 3GPP 5G core, built in Rust for R&D and machine learning. Simulate the core, base stations and 100,000 phones in under 1 GiB of memory, inject faults, and get labeled, reproducible datasets. Real protocols, no kernel module. Not for production.",
  "has_wiki": false,
  "has_projects": false,
  "allow_squash_merge": true,
  "allow_merge_commit": false,
  "allow_rebase_merge": false,
  "squash_merge_commit_title": "PR_TITLE",
  "squash_merge_commit_message": "COMMIT_MESSAGES",
  "allow_auto_merge": true,
  "allow_update_branch": true,
  "delete_branch_on_merge": true,
  "web_commit_signoff_required": true
}
JSON
gh api --silent -X PUT "$repo/topics" --input - <<'JSON'
{"names": [
  "3gpp", "5g", "5g-core", "5gc", "dataset-generation", "machine-learning", "network-simulation",
  "reproducible-research", "rust", "simulator", "telecom", "wireshark"
]}
JSON

echo "Security features"
gh api --silent -X PATCH "$repo" --input - <<'JSON'
{
  "security_and_analysis": {
    "secret_scanning": {"status": "enabled"},
    "secret_scanning_push_protection": {"status": "enabled"}
  }
}
JSON
gh api --silent -X PUT "$repo/vulnerability-alerts"
gh api --silent -X PUT "$repo/automated-security-fixes"
gh api --silent -X PUT "$repo/private-vulnerability-reporting"

echo "Workflows: read-only default token, may open the release pull request"
gh api --silent -X PUT "$repo/actions/permissions/workflow" \
  -f default_workflow_permissions=read -F can_approve_pull_request_reviews=true

echo "Protection of main and of the release branches"
for file in .github/ruleset-main.json .github/ruleset-release.json; do
  id=$(gh api "$repo/rulesets" | jq --arg name "$(jq -r .name "$file")" '.[] | select(.name == $name) | .id')
  if [[ -n $id ]]; then
    gh api --silent -X PUT "$repo/rulesets/$id" --input "$file"
  else
    gh api --silent -X POST "$repo/rulesets" --input "$file"
  fi
done

echo "Event of the release guard"
id=$(gh api "$repo/actions/policies" --jq '.policies[] | select(.name == "Allow the release guard") | .id')
if [[ -n $id ]]; then
  gh api --silent -X PUT "$repo/actions/policies/$id" --input .github/policy-release-guard.json
else
  gh api --silent -X POST "$repo/actions/policies" --input .github/policy-release-guard.json
fi
echo "Done"
