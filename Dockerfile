# syntax=docker/dockerfile:1.7
FROM rust:1.92-bookworm AS builder
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p shellmind-cli

FROM debian:bookworm-slim AS runtime
LABEL org.opencontainers.image.source="https://github.com/qira-dev/ShellMind-Vision"
LABEL org.opencontainers.image.description="Zero-hallucination desktop perception, temporal video/stream analysis, calibrated 124-language OCR, and native accessibility MCP engine in pure Rust"
LABEL org.opencontainers.image.licenses="Apache-2.0"
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/*
COPY --from=builder /src/target/release/shellmind-vision /usr/local/bin/shellmind-vision
RUN chmod 0755 /usr/local/bin/shellmind-vision
USER 65534:65534
ENTRYPOINT ["/usr/local/bin/shellmind-vision"]
CMD ["--help"]
