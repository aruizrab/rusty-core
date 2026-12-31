#!/usr/bin/env bash
# Say whether main passes its checks, or since which commit it does not, and fail then. For each workflow
# its newest finished run counts, since a later commit has the earlier ones in it. A run that is run again
# still counts as failed. A run for a pull request can come from a branch of a fork that is called main.
# If main passes, it also shows a stop from the top of issue 938, a part of the text whose heading begins with "# STOP".
# Usage: scripts/main-state.sh
set -euo pipefail

runs=$(for workflow in ci security cluster; do
  gh api "repos/aruizrab/rusty-core/actions/workflows/$workflow.yml/runs?branch=main&per_page=50"
done)
jq -rs '
  [.[].workflow_runs[] | select(.event | IN("push", "schedule", "workflow_dispatch"))] | sort_by(.created_at) | reverse
  | (map(select(.status != "completed") | .head_sha) | unique | length) as $running
  | [group_by(.name)[] | map(select(.status == "completed" or .run_attempt > 1)) | select(length > 0)] as $finished
  | [$finished[] | (map(.conclusion == "success") | index(true) // length) as $failed | select($failed > 0) | .[$failed - 1]] as $broken
  | if all($finished[]; .[0].name != "CI") then error("no run of CI on main has finished")
    elif $broken == [] then "main passes. Checks still run for \($running) of its commits."
    else (["main is broken, so nothing else lands:",
      ($broken[] | "- \(.name) fails since \(.head_sha[:8]) \(.head_commit.message | split("\n")[0])\n  \(.html_url)")] | join("\n") + "\n" | halt_error(1))
    end' <<<"$runs"
gh api repos/aruizrab/rusty-core/issues/938 -q .body | tr -d '\r' | awk '/^# / { stop = /^# STOP/ } stop'
