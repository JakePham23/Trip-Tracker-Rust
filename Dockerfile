# syntax=docker/dockerfile:1

FROM rust:1-bookworm AS builder
WORKDIR /build

COPY Cargo.toml Cargo.lock ./
COPY crates ./crates

RUN cargo build --release --locked --bin run-original-web

FROM debian:bookworm-slim AS runtime

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd -g 1001 triptracker \
    && useradd -m -u 1001 -g 1001 triptracker

WORKDIR /app

COPY --from=builder /build/target/release/run-original-web /usr/local/bin/trip-tracker
COPY public ./public

RUN mkdir -p /app/data/uploads /app/data/mail-outbox \
    && chown -R 1001:1001 /app

USER 1001

ENV PUBLIC_DIR=/app/public \
    STORAGE_DIR=/app/data/uploads \
    OUTBOX_DIR=/app/data/mail-outbox \
    PORT=3000 \
    ADMIN_PORT=3100

EXPOSE 3000 3100

ENTRYPOINT ["/usr/local/bin/trip-tracker"]
CMD ["serve-web"]
