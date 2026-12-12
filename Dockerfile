FROM rust:1-bookworm AS build
WORKDIR /src

# Only the CLI runs in debug mode. The shipped server uses the release profile.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    cargo install topcoat-cli --version 0.12.1 --locked --debug --bin topcoat

COPY Cargo.toml Cargo.lock build.rs ./
COPY src/ src/
COPY assets/ assets/
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked && \
    topcoat asset bundle --release && \
    mkdir -p /out && \
    cp target/release/bitop-kanban /out/ && \
    cp -r target/release/assets /out/

FROM debian:bookworm-slim
RUN apt-get update && \
    apt-get install -y --no-install-recommends ca-certificates curl && \
    rm -rf /var/lib/apt/lists/* && \
    install -d -o 10001 -g 10001 -m 0750 /data
WORKDIR /app
COPY --from=build /out/ ./
COPY notices/ /usr/share/doc/bitop-kanban/
ENV HOST=0.0.0.0 PORT=3400 DATA_DIR=/data
USER 10001:10001
EXPOSE 3400
VOLUME ["/data"]
HEALTHCHECK --interval=30s --timeout=5s --start-period=35s --retries=3 \
    CMD curl -fsS -o /dev/null "http://127.0.0.1:${PORT}/login" || exit 1
ENTRYPOINT ["/app/bitop-kanban"]
