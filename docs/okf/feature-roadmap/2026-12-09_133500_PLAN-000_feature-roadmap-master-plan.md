---
okf: 1
type: plan
id: PLAN-000
title: Trip-Tracker-Rust 4-Wave Feature Roadmap Master Plan
description: Phased execution plan covering UI wiring, PWA offline and Web Push, route optimization and content pipeline, and integration tests with crate deduplication.
status: draft
created: 2026-12-09
generated:
  by: antigravity/execution-agent
  at: 2026-12-09T06:35:00Z
evidence:
  - tool: run_command
    command: git log -n 15 --oneline
    purpose: Inspect recent feature commits and current repository baseline.
  - tool: read_file
    command: Cargo.toml
    purpose: Verify workspace crate members and binary structure.
  - tool: read_file
    command: crates/app/src/admin/analytics.rs
    purpose: Inspect analytics query parameters and search_gap tracking.
refs:
  - ADR-001
  - SPEC-001
  - SPEC-002
  - SPEC-003
  - SPEC-004
  - SPEC-005
  - SPEC-006
  - SPEC-007
  - SPEC-008
  - SPEC-009
  - SPEC-010
---

# Trip-Tracker-Rust 4-Wave Feature Roadmap Master Plan

## Goal
Deliver the complete 4-Wave feature roadmap for Trip-Tracker-Rust under the Hybrid Internal Services architecture (`ADR-001`) so every existing backend capability has modular Askama/Vanilla-JS UI coverage, offline PWA and real VAPID Web Push work reliably, route optimization and offline-first content enrichment solve core travel planning gaps, and an isolated Axum plus `tt-db` integration suite prevents regressions.

## Scope
- In: Wave 1 UI wiring and photo/poster fixes (`SPEC-001`, `SPEC-002`, `SPEC-003`, `SPEC-004`); Wave 2 PWA offline, self-hosted fonts, VAPID Web Push, unified SSE/presence, and pure-Rust OG PNG cards (`SPEC-005`, `SPEC-006`, `SPEC-007`); Wave 3 day route optimizer, `.ics` and multi-stop Google Maps export, and offline-first content pipeline (`SPEC-008`, `SPEC-009`); Wave 4 Axum plus `tt-db` integration tests, `shared.rs` deduplication over `crates/*-rs`, and dead `crates/app/src/units/` removal (`SPEC-010`).
- Out: Editing existing database migrations `0000` through `0028`; breaking changes to existing `/api/*` or `:3100` Admin Portal contracts; modifying `crates/tt-auth` cryptography; introducing Node.js, frontend bundlers, or external OS binaries (`libssl`, ImageMagick, Chromium).

## Acceptance Criteria
- AC1: Wave 1 widgets for trip expenses, checklists, photos with real pure-Rust thumbnails and dimensions, SVG poster download, proposals, version history, trip compare cherry-pick/fork, Google OAuth login, 2FA enable, account deletion, and notification preferences function end-to-end against `serve-web` with zero duplicate DOM IDs and zero browser console or 5xx errors.
- AC2: Wave 2 serves self-hosted `Be Vietnam Pro` fonts with zero CSP violations, registers a rewritten `/sw.js` that precaches `/vendor/*` and `/assets/*` and purges private caches on logout, delivers real `rustls` VAPID Web Push notifications while pruning `404` or `410` subscriptions, bridges worker SSE events to `serve-web` via Postgres `LISTEN`/`NOTIFY`, and renders `1200x630` Vietnamese OG PNG cards.
- AC3: Wave 3 optimizes day stop order in under 2 seconds without NxN OSRM fanout while preserving optimistic stop `version` sync, exports RFC 5545 `.ics` calendars and chunked multi-stop Google Maps links (at most 9 waypoints per leg), and runs the offline-first content pipeline with draft staging in `content_runs.steps_json` and real `diff` and `approve` transitions.
- AC4: Wave 4 passes `cargo test --workspace` including real Axum plus `tt-db` HTTP integration tests with zero leaked Postgres child processes, routes inline helper logic through `crates/app/src/shared.rs` wrapping `crates/*-rs`, and removes `crates/app/src/units/` with zero remaining references.

## Tasks
- [ ] T1: Split `crates/app/src/ui/web.rs` into domain modules and asset registry, extract shared core JS (`tt-core.js`, `tt-maps.js`, `tt-stop-modal.js`), and deduplicate `#tt-inline-members-card` into `partials/trip_members_card.html` (serves: AC1)
- [ ] T2: Implement Wave 1 Expenses, Checklist, Photos (with pure-Rust `image` thumbnail/dimension extraction and `0007` CHECK compliance), and Poster SVG auth/CSP/VND fixes per `SPEC-001` and `SPEC-002` (serves: AC1)
- [ ] T3: Implement Wave 1 Proposals, Versions, Compare cherry-pick/fork, Google OAuth button, 2FA enable OTP, Account deletion UI, and Notification preferences alignment per `SPEC-003` and `SPEC-004`, then run Wave 1 Real Runtime E2E gate (serves: AC1)
- [ ] T4: Implement Wave 2 self-hosted `Be Vietnam Pro` WOFF2 fonts, `/assets-manifest.json`, and rewritten `public/sw.js` with logout cache purge per `SPEC-005` (serves: AC2)
- [ ] T5: Implement Wave 2 `rustls` VAPID Web Push (`services/push.rs`), unified `RealtimeEnvelope` plus Postgres `LISTEN`/`NOTIFY` SSE bridge (`services/realtime.rs`), and `1200x630` pure-Rust OG PNG renderer (`SPEC-006`, `SPEC-007`), then run Wave 2 binary (`otool -L`/`ldd` zero `libssl`, size delta `<= +12 MB`) and E2E gate (serves: AC2)
- [ ] T6: Implement Wave 3 shared `services/routing.rs`, `POST /api/trips/{id}/days/{dayId}/optimize`, `GET /api/trips/{id}/export.ics`, and chunked Google Maps links per `SPEC-008` (serves: AC3)
- [ ] T7: Implement Wave 3 `services/pipeline.rs` (`DeterministicCatalogProvider` + `OptionalLlmProvider`) consuming `search_gap` rollups with draft staging in `content_runs.steps_json` per `SPEC-009`, then run Wave 3 Real Runtime E2E gate (serves: AC3)
- [ ] T8: Implement Wave 4 `crates/app/src/lib.rs` with injectable test state, `crates/app/src/shared.rs` facade over `crates/*-rs`, `crates/app/tests/` Axum plus `tt-db` integration suite, and delete `crates/app/src/units/` per `SPEC-010`, then run full `cargo test --workspace` gate (serves: AC4)

## Risks
- Pure-Rust `image` crate cannot decode `image/avif` uploads without C `dav1d` -> Probe ISOBMFF `ispe` box dimensions or disallow `image/avif` on upload so `0007_photos_media.sql` `CHECK (width > 0 AND height > 0)` never fails.
- Rewriting `public/sw.js` could leak authenticated trip HTML or API JSON on shared devices -> Serve `/sw.js` with `Cache-Control: no-cache` and purge private runtime caches on `/api/auth/logout`.
- Cross-process `worker` notifications never reach `serve-web` SSE clients via in-memory broadcast -> Bridge `worker` to `serve-web` using Postgres `LISTEN`/`NOTIFY` and unify `RealtimeEnvelope`.
- Converting `GLOBAL_STATE` `OnceCell` to explicit `State<Arc<AppState>>` across more than 150 handlers in one diff causes high churn -> Bridge incrementally via `tokio::task_local!` test state override in `crates/app/src/lib.rs`.
- Re-plan if any Wave requires modifying migrations `0000` through `0028`, if `resvg` or image dependencies exceed a 15 MB binary size delta or pull `libssl`, or if OSRM public endpoints rate-limit during live smoke verification.
