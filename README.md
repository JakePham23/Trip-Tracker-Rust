# Trip-Tracker Rust

Pure-Rust implementation of **Trip-Tracker** (Vietnam travel planner & itinerary tracker) built with **Axum**, **Askama SSR**, **PostgreSQL / Embedded Postgres (`tt-db`)**, **Leaflet**, and offline-vendored **GSAP 3**.

## Features
- **Web SSR + REST API (`serve-web`)**: Public & private itineraries, interactive Leaflet maps with day-grouped markers/routes, Stop Detail modal with 6 personal note fields (`PATCH /api/trips/:id/stops/:stopId`), places library, travel blog, explore feed, trip comparison, and offline GSAP 3 animations (`prefers-reduced-motion` compliant).
- **Admin Portal (`serve-admin`)**: Standalone admin dashboards with 7 zero-dependency SVG charts and fail-closed access modes (`loopback`, `session-handoff`, `cloudflare-access`).
- **Database Engine (`crates/tt-db`)**: Supports both external PostgreSQL (`DATABASE_DRIVER=postgres`) and zero-setup embedded PostgreSQL (`DATABASE_DRIVER=pglite`), with 28 embedded SQL migrations and Vietnam travel catalog seeds.
- **Auth & Crypto (`crates/tt-auth`)**: Argon2id password hashing, HKDF, AES-256-GCM TOTP secrets at rest, and signed session cookies.

## Workspace Layout
- `crates/app`: Unified `run-original-web` binary (`serve-web`, `serve-admin`, `migrate`, `worker`) + Askama templates + vendored Leaflet & GSAP assets.
- `crates/tt-db`: PostgreSQL/Embedded Postgres layer, embedded migrations (`0000`–`0028`), and seed loader.
- `crates/tt-auth`: Authentication, Argon2id, HKDF/AES-GCM, TOTP, and admin handoff tokens.
- `crates/*-rs`: Pure-Rust domain modules (`time-rs`, `auth-rs`, `account-rs`, `tags-rs`, `domain-utils-rs`, `proposals-rs`, `expenses-rs`, `explore-rs`, `notifications-rs`).
- `public/`: Static images (`seed-images/`, `images/`, PWA icons, `sw.js`).
- `scripts/run.sh`: Build, migrate, start, healthcheck, and stop helper.

## Quickstart
```bash
cp .env.example .env
cargo build --release
./scripts/run.sh migrate
./scripts/run.sh start
./scripts/run.sh health
```

By default, `serve-web` runs on `http://localhost:3000` and `serve-admin` on `http://localhost:3100`.
To stop background servers:
```bash
./scripts/run.sh stop
```
