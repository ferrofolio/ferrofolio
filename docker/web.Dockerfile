# ferrofolio web UI: a static WASM bundle, served by static-web-server (Rust).
# The bundle is architecture-independent, so it is always built natively.
FROM --platform=$BUILDPLATFORM rust:1-bookworm AS build
ARG TRUNK_VERSION=0.22.2
ARG BUILDARCH
RUN case "${BUILDARCH}" in \
      arm64) arch=aarch64 ;; \
      *) arch=x86_64 ;; \
    esac \
 && curl -fsSL "https://github.com/trunk-rs/trunk/releases/download/v${TRUNK_VERSION}/trunk-${arch}-unknown-linux-gnu.tar.gz" \
    | tar xz -C /usr/local/bin
WORKDIR /src
COPY . .
# Shown in the web UI's footer and settings; see ferrofolio-types/src/version.rs.
ARG FERROFOLIO_BUILD_CHANNEL=dev
ARG FERROFOLIO_BUILD_COMMIT=
ARG FERROFOLIO_BUILD_DATE=
RUN rustup target add wasm32-unknown-unknown \
 && cd web && trunk build --release --locked

FROM joseluisq/static-web-server:2-alpine
# The image runs as user sws; the entrypoint writes config.json into /public.
COPY --from=build --chown=sws:sws /src/web/dist /public
COPY docker/web-entrypoint.sh /usr/local/bin/ferrofolio-web-entrypoint
COPY docker/web-server.toml /etc/ferrofolio/web-server.toml
ENV SERVER_ROOT=/public \
    SERVER_PORT=8080 \
    SERVER_CONFIG_FILE=/etc/ferrofolio/web-server.toml \
    FERROFOLIO_API_URL=http://localhost:8080
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/ferrofolio-web-entrypoint"]
