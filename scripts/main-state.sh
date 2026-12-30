#!/usr/bin/env bash
# Say whether main passes its checks, or since which commit it does not, and fail then. For each workflow
# its newest finished run counts, since a later commit has the earlier ones in it.
# Usage: scripts/main-state.sh
set -euo pipefail

runs=$(gh api "repos/aruizrab/rusty-core/actions/runs?branch=main&event=push&per_page=100")
jq -r '
  def line: "\(.head_sha[:8]) \(.display_title | split("\n")[0])";
  [.workflow_runs[] | select(.name | IN("CI", "Security", "Cluster"))] | sort_by(.created_at) | reverse
  | (map(select(.status != "completed") | .head_sha) | unique | length) as $running
  | [group_by(.name)[] | sort_by(.created_at) | reverse | map(select(.status == "completed")) | select(length > 0)] as $finished
  | [$finished[] | (map(.conclusion == "success") | index(true) // length) as $failed | select($failed > 0) | .[$failed - 1]] as $broken
  | if all($finished[]; .[0].name != "CI") then error("no run of CI on main has finished")
    elif $broken == [] then "main passes. Checks still run for \($running) of its commits."
    else (["main is broken, so nothing else lands:", ($broken[] | "- \(.name) fails since \(line)\n  \(.html_url)")] | join("\n") + "\n" | halt_error(1))
    end' <<<"$runs"
