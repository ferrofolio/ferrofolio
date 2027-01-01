#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"

failed=0
# expect <areas> <Cargo diff> <file>...
expect() {
  local want="$1" diff="$2" got
  shift 2
  got=$(printf '%s\n' "$@" | ./changed-areas.sh <(printf '%s\n' "$diff") | sed -n 's/=true$//p' | xargs)
  if [ "$got" != "$want" ]; then
    echo "::error::$* selects '$got', expected '$want'"
    failed=1
  fi
}

all="backend web demo docker"
bump='--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1 +1 @@
-version = "0.3.0"
+version = "0.4.0"'
update="$bump
-checksum = \"aa\"
+checksum = \"bb\""

expect "" "" README.md docs/api.md docs/images/a.png deploy/cloudflare/README.md
expect "" "" LICENSE .gitignore docker-compose.example.yml scripts/screenshots.mjs .github/workflows/codeql.yml .github/workflows/release.yml
expect "backend" "" crates/ferrofolio-server/tests/api.rs
expect "backend" "" rustfmt.toml
expect "backend web demo" "" crates/ferrofolio-server/src/main.rs docs/api.md
expect "backend web demo" "" crates/ferrofolio-core/src/lib.rs
expect "backend web demo" "" crates/ferrofolio-core/README.md
expect "web demo" "" web/src/api.rs
expect "web demo docker" "" web/Trunk.toml
expect "demo" "" deploy/cloudflare/src/index.ts
expect "demo" "" .github/workflows/demo.yml
expect "docker" "" docker/web.Dockerfile
expect "docker" "" .dockerignore .github/workflows/docker.yml
expect "$all" "" web/Cargo.toml
expect "$all" "" rust-toolchain.toml
expect "$all" "" .github/workflows/ci.yml
expect "$all" "" README.md new-directory/notes.md
expect "$all" "" new-file
expect "$all" "" ""
expect "backend web" "$bump" .release-please-manifest.json CHANGELOG.md Cargo.lock Cargo.toml
expect "$all" "$bump" CHANGELOG.md Cargo.lock crates/ferrofolio-core/Cargo.toml
expect "$all" "$update" CHANGELOG.md Cargo.lock

exit "$failed"
