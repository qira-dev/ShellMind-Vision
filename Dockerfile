# syntax=docker/dockerfile:1.7
FROM rust:1.92-bookworm AS builder
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p shellmind-cli

FROM debian:bookworm-slim AS runtime
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/*
COPY --from=builder /src/target/release/shellmind-vision /usr/local/bin/shellmind-vision
RUN chmod 0755 /usr/local/bin/shellmind-vision
USER 65534:65534
ENTRYPOINT ["/usr/local/bin/shellmind-vision"]
CMD ["--help"]
