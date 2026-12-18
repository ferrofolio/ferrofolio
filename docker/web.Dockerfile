# ferrofolio web UI: a static WASM bundle, served by static-web-server (Rust).
# The bundle is architecture-independent, so it is always built natively.
FROM --platform=$BUILDPLATFORM rust:1-bookworm AS build
ARG TRUNK_VERSION=0.22.2
RUN curl -fsSL "https://github.com/trunk-rs/trunk/releases/download/v${TRUNK_VERSION}/trunk-x86_64-unknown-linux-gnu.tar.gz" \
    | tar xz -C /usr/local/bin
WORKDIR /src
COPY . .
RUN rustup target add wasm32-unknown-unknown \
 && cd web && trunk build --release --locked

FROM joseluisq/static-web-server:2-alpine
COPY --from=build /src/web/dist /public
COPY docker/web-entrypoint.sh /usr/local/bin/ferrofolio-web-entrypoint
ENV SERVER_ROOT=/public \
    SERVER_PORT=8080 \
    SERVER_FALLBACK_PAGE=/public/index.html \
    FERROFOLIO_API_URL=http://localhost:8080
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/ferrofolio-web-entrypoint"]
