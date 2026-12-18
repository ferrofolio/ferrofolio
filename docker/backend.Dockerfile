# Headless ferrofolio backend: one static binary on a distroless base.
FROM rust:1-alpine AS build
RUN apk add --no-cache musl-dev
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p ferrofolio-server \
 && cp target/release/ferrofolio /ferrofolio \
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
