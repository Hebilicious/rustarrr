# syntax=docker/dockerfile:1

FROM rust:1.100.0-slim-trixie AS builder

ARG TARGETARCH

RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        build-essential \
        ca-certificates \
        cmake \
        pkg-config \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /src

ENV CARGO_PROFILE_RELEASE_LTO=thin \
    CARGO_PROFILE_RELEASE_STRIP=symbols

COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY skills ./skills
COPY catalog ./catalog

RUN --mount=type=cache,id=cargo-registry,target=/usr/local/cargo/registry \
    --mount=type=cache,id=cargo-git,target=/usr/local/cargo/git \
    --mount=type=cache,id=cargo-target-${TARGETARCH},target=/src/target \
    cargo build --locked --release --bin rustarrr \
    && mkdir -p /out /data \
    && cp /src/target/release/rustarrr /out/rustarrr \
    && chown 65532:65532 /data

FROM gcr.io/distroless/cc-debian13:nonroot

LABEL org.opencontainers.image.title="rustarrr" \
      org.opencontainers.image.description="Headless Rust media automation daemon" \
      org.opencontainers.image.source="https://github.com/Hebilicious/rustarrr" \
      org.opencontainers.image.licenses="MIT"

COPY --from=builder /out/rustarrr /usr/local/bin/rustarrr
COPY --from=builder --chown=65532:65532 /data /data

USER 65532:65532
WORKDIR /data

EXPOSE 8080

ENV RUSTARRR_DB_PATH=/data/rustarrr.db

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
    CMD ["/usr/local/bin/rustarrr", "--healthcheck", "http://127.0.0.1:8080/api"]

ENTRYPOINT ["/usr/local/bin/rustarrr"]
CMD ["serve", "--host", "0.0.0.0", "--port", "8080"]
