#!/usr/bin/env bash
# Build command for Cloudflare Workers Builds (Git integration): builds the
# web UI and records the demo snapshot with the real backend. Runs from
# deploy/cloudflare; the deploy command afterwards is `npx wrangler deploy`.
#
# The build image has no Rust, so this installs rustup and Trunk first.
set -euo pipefail

TRUNK_VERSION=0.22.2
REPO_ROOT="$(cd "$(dirname "$0")/../.." && pwd)"

if bash "$REPO_ROOT/deploy/cloudflare/preview-skipped.sh"; then
  echo "Preview skipped, nothing to build"
  exit 0
fi

if ! command -v cargo >/dev/null 2>&1; then
  echo "Installing Rust"
  curl --proto '=https' --tlsv1.2 -sSf -o /tmp/rustup-init \
    https://static.rust-lang.org/rustup/dist/x86_64-unknown-linux-gnu/rustup-init
  chmod +x /tmp/rustup-init
  /tmp/rustup-init -y --profile minimal --default-toolchain none
  # shellcheck source=/dev/null
  . "$HOME/.cargo/env"
fi
# rust-toolchain.toml pins the channel and the wasm32 target.
(cd "$REPO_ROOT" && rustup show active-toolchain || rustup toolchain install)

if ! command -v trunk >/dev/null 2>&1; then
  echo "Installing Trunk ${TRUNK_VERSION}"
  mkdir -p "$HOME/.local/bin"
  curl -fsSL "https://github.com/trunk-rs/trunk/releases/download/v${TRUNK_VERSION}/trunk-x86_64-unknown-linux-gnu.tar.gz" \
    | tar xz -C "$HOME/.local/bin"
  export PATH="$HOME/.local/bin:$PATH"
fi

# Footer and settings show which build this is: the commit on main, the
# pull request on preview branches.
eval "$(node "$REPO_ROOT/deploy/cloudflare/build-info.mjs")"

echo "Building the web UI"
(cd "$REPO_ROOT/web" && trunk build --release --locked)
node "$REPO_ROOT/deploy/cloudflare/preview-title.mjs" "$REPO_ROOT/web/dist/index.html"

echo "Recording the demo snapshot"
# The dev profile builds much faster than release, and the snapshot only
# runs once.
(cd "$REPO_ROOT" && cargo run --locked -p ferrofolio-server -- demo-snapshot \
  --out deploy/cloudflare/snapshot.json)
