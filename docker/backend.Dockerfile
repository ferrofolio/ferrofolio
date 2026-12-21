# Headless ferrofolio backend: one static binary on a distroless base.
# The binary is cross-compiled on the build machine (cargo-zigbuild), so
# arm64 images build as fast as amd64 ones, without emulation.
FROM --platform=$BUILDPLATFORM rust:1-bookworm AS build
ARG TARGETARCH
RUN apt-get update \
 && apt-get install -y --no-install-recommends python3-pip \
 && rm -rf /var/lib/apt/lists/* \
 && pip3 install --no-cache-dir --break-system-packages ziglang==0.17.1 cargo-zigbuild==0.25.0
WORKDIR /src
COPY . .
# Shown in the web UI's footer and settings; see ferrofolio-types/src/version.rs.
ARG FERROFOLIO_BUILD_CHANNEL=dev
ARG FERROFOLIO_BUILD_COMMIT=
ARG FERROFOLIO_BUILD_DATE=
RUN case "${TARGETARCH}" in \
      amd64) target=x86_64-unknown-linux-musl ;; \
      arm64) target=aarch64-unknown-linux-musl ;; \
      *) echo "unsupported architecture ${TARGETARCH}" >&2; exit 1 ;; \
    esac \
 && rustup target add "${target}" \
 && cargo zigbuild --release --locked -p ferrofolio-server --target "${target}" \
 && cp "target/${target}/release/ferrofolio" /ferrofolio \
 && mkdir -p /out/data

FROM gcr.io/distroless/static-debian12:nonroot
COPY --from=build /ferrofolio /usr/local/bin/ferrofolio
COPY --from=build --chown=65532:65532 /out/data /data
ENV FERROFOLIO_DATA_DIR=/data
VOLUME /data
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s CMD ["/usr/local/bin/ferrofolio", "healthcheck"]
ENTRYPOINT ["/usr/local/bin/ferrofolio"]
CMD ["serve"]
