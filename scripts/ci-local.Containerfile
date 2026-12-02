# SPDX-License-Identifier: AGPL-3.0-only
#
# The runner image for scripts/ci-local.sh: act's Ubuntu image plus the tools that
# GitHub's ubuntu-latest runner has preinstalled and the workflow relies on. It adds
# tools only, no checks; the checks stay in .github/workflows/ci.yml.
FROM ghcr.io/catthehacker/ubuntu:act-26.04

SHELL ["/bin/bash", "-o", "pipefail", "-c"]

# rustup; the workflow installs the toolchain from rust-toolchain.toml with it.
# TARGETARCH is set by the image builder (amd64 or arm64).
ARG TARGETARCH
ARG RUSTUP_VERSION=1.29.3
ENV RUSTUP_HOME=/opt/rust/rustup \
    CARGO_HOME=/opt/rust/cargo \
    PATH=/opt/rust/cargo/bin:$PATH
RUN case "${TARGETARCH:-$(dpkg --print-architecture)}" in \
      amd64) target=x86_64-unknown-linux-gnu; \
             sha256=b1c8cb14e30889e7e2999e6b69e62d9e9b9ffc0f4df8180564d306d9680e6c55 ;; \
      arm64) target=aarch64-unknown-linux-gnu; \
             sha256=9f608c142e0e38a78957d0661ba1dfaf0b6fb37184cfaa4b9a0aa57af6184282 ;; \
      *) echo "No rustup installer is pinned for this architecture" >&2; exit 1 ;; \
    esac && \
    curl --fail --silent --show-error --location --output /tmp/rustup-init \
      "https://static.rust-lang.org/rustup/archive/${RUSTUP_VERSION}/${target}/rustup-init" && \
    echo "${sha256}  /tmp/rustup-init" | sha256sum --check --quiet && \
    chmod +x /tmp/rustup-init && \
    /tmp/rustup-init -y --no-modify-path --profile minimal --default-toolchain none && \
    rm /tmp/rustup-init
