#!/usr/bin/env bash
# Preview command for Cloudflare Workers Builds. build.sh leaves nothing to
# upload when the preview is skipped, so this has to skip as well.
set -euo pipefail
cd "$(dirname "$0")"

if bash preview-skipped.sh; then
  echo "Preview skipped"
  exit 0
fi
npx wrangler preview
