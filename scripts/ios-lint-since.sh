#!/usr/bin/env bash
# Prints the commit that ios.yml's lint gives build-ios.sh --analyze-since, fetched from origin: the pull request's
# base when BASE is set, or else the head of the newest green ios.yml run of BRANCH that is not a pull request's (its
# head can come from a fork with a branch of the same name). Prints nothing when no such commit is found or fetched:
# the analyzer then reads every source.
#
# Usage: BRANCH=<branch> [BASE=<sha>] GITHUB_REPOSITORY=<owner/repo> scripts/ios-lint-since.sh
set -uo pipefail

base="${BASE:-}"
if [[ -z "$base" ]]; then
  runs="repos/$GITHUB_REPOSITORY/actions/workflows/ios.yml/runs?branch=$BRANCH&status=success&per_page=30"
  base="$(gh api "$runs" | jq -r '[.workflow_runs[] | select(.event != "pull_request")][0].head_sha // empty')"
fi
if [[ "$base" =~ ^[0-9a-f]{40}$ ]] && git fetch --quiet --no-tags --depth=1 origin "$base"; then
  echo "$base"
else
  echo "no commit to start from: the analyzer reads every source" >&2
fi
