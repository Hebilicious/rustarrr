# syntax=docker/dockerfile:1

FROM --platform=$BUILDPLATFORM rust:1.100.0-slim-trixie AS builder

ARG BUILDARCH
ARG TARGETARCH

RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        build-essential \
        ca-certificates \
        cmake \
        git \
        pkg-config \
    && if [ "${BUILDARCH}" != "${TARGETARCH}" ] && [ "${TARGETARCH}" = "arm64" ]; then \
        apt-get install -y --no-install-recommends \
            gcc-aarch64-linux-gnu \
            g++-aarch64-linux-gnu \
            libc6-dev-arm64-cross \
        && rustup target add aarch64-unknown-linux-gnu; \
    elif [ "${BUILDARCH}" != "${TARGETARCH}" ] && [ "${TARGETARCH}" = "amd64" ]; then \
        apt-get install -y --no-install-recommends \
            gcc-x86-64-linux-gnu \
            g++-x86-64-linux-gnu \
            libc6-dev-amd64-cross \
        && rustup target add x86_64-unknown-linux-gnu; \
    fi \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /src

COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY skills ./skills

RUN --mount=type=cache,id=cargo-registry,target=/usr/local/cargo/registry \
    --mount=type=cache,id=cargo-git,target=/usr/local/cargo/git \
    --mount=type=cache,id=cargo-target-${TARGETARCH},target=/src/target \
    set -eu; \
    case "${TARGETARCH}" in \
        amd64) RUST_TARGET="x86_64-unknown-linux-gnu" ;; \
        arm64) RUST_TARGET="aarch64-unknown-linux-gnu" ;; \
        *) echo "Unsupported TARGETARCH: ${TARGETARCH}" >&2; exit 1 ;; \
    esac; \
    if [ "${BUILDARCH}" != "${TARGETARCH}" ] && [ "${TARGETARCH}" = "arm64" ]; then \
        export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc; \
        export CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc; \
        export CXX_aarch64_unknown_linux_gnu=aarch64-linux-gnu-g++; \
        export AR_aarch64_unknown_linux_gnu=aarch64-linux-gnu-ar; \
        export PKG_CONFIG_ALLOW_CROSS=1; \
    elif [ "${BUILDARCH}" != "${TARGETARCH}" ] && [ "${TARGETARCH}" = "amd64" ]; then \
        export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=x86_64-linux-gnu-gcc; \
        export CC_x86_64_unknown_linux_gnu=x86_64-linux-gnu-gcc; \
        export CXX_x86_64_unknown_linux_gnu=x86_64-linux-gnu-g++; \
        export AR_x86_64_unknown_linux_gnu=x86_64-linux-gnu-ar; \
        export PKG_CONFIG_ALLOW_CROSS=1; \
    fi; \
    cargo build --locked --release --target "${RUST_TARGET}" --bin rustarrr; \
    mkdir -p /out /data; \
    cp "/src/target/${RUST_TARGET}/release/rustarrr" /out/rustarrr; \
    chown 65532:65532 /data

FROM gcr.io/distroless/cc-debian13:nonroot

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
