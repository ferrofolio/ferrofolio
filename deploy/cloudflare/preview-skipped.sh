#!/usr/bin/env bash
# Succeeds when Workers Builds should skip this preview: on comment cleanup
# branches, or when the subject of the last commit contains [skip preview].
# Production and builds outside Workers Builds are never skipped.
set -euo pipefail

branch="${WORKERS_CI_BRANCH:-}"
case "$branch" in
  "" | main) exit 1 ;;
  openhands/comment-cleanup/*) exit 0 ;;
esac

subject="$(git log -1 --format=%s)" || exit 1
[[ "$subject" == *"[skip preview]"* ]]
