#!/usr/bin/env bash
# Reads changed file names from stdin and prints which areas CI has to check,
# as name=true|false lines for $GITHUB_OUTPUT. A path no rule knows selects
# every area: a missing rule may cost time but must not skip a check.
#
# Usage: changed-areas.sh <diff of Cargo.toml and Cargo.lock>
set -euo pipefail

cargo_diff="$1"

backend=false web=false demo=false docker=false version_bump_only=true

while IFS= read -r file; do
  case "$file" in
    CHANGELOG.md | .release-please-manifest.json | Cargo.toml | Cargo.lock) ;;
    *) version_bump_only=false ;;
  esac
  case "$file" in
    */Cargo.toml) backend=true web=true demo=true docker=true ;;
    crates/ferrofolio-server/tests/*) backend=true ;;
    crates/ferrofolio-server/*) backend=true demo=true ;;
    crates/*) backend=true web=true demo=true ;;
    web/Trunk.toml) web=true demo=true docker=true ;;
    web/*) web=true demo=true ;;
    docker/* | .dockerignore | .github/workflows/docker.yml) docker=true ;;
    deploy/cloudflare/*.md) ;;
    deploy/cloudflare/* | .github/workflows/demo.yml) demo=true ;;
    rustfmt.toml) backend=true ;;
    docs/* | scripts/screenshots.mjs | LICENSE | .gitignore | docker-compose.example.yml) ;;
    release-please-config.json | .release-please-manifest.json) ;;
    .github/workflows/pr-title.yml | .github/workflows/release.yml) ;;
    */*) backend=true web=true demo=true docker=true ;;
    *.md) ;;
    *) backend=true web=true demo=true docker=true ;;
  esac
done

# A version bump, as in a release pull request, cannot break the demo or the
# images. Dependency updates change more lines than the version.
if [[ "$version_bump_only" == true ]] && awk '
    /^(\+\+\+|---) / || /^[+-]version = "[0-9]+\.[0-9]+\.[0-9]+"$/ { next }
    /^[+-]/ { other = 1 }
    END { exit other }
  ' "$cargo_diff"; then
  demo=false docker=false
fi

printf '%s\n' "backend=$backend" "web=$web" "demo=$demo" "docker=$docker"
