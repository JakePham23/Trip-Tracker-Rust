---
okf: 1
type: spec
id: SPEC-006
title: Pure-Rust Web Push (VAPID) and Unified Realtime SSE
description: Deliver rustls Web Push notifications with 404/410 pruning, unify RealtimeEnvelope schemas, and bridge worker events via Postgres LISTEN/NOTIFY.
status: draft
created: 2026-12-09
generated:
  by: antigravity/okf-architect-writer
  effort: high
  at: 2026-12-09T06:37:35Z
evidence:
  - tool: Read
    command: crates/app/Cargo.toml (lines 1-45), crates/tt-auth/Cargo.toml (lines 1-28), Dockerfile (lines 1-38), .env.example (lines 1-40)
    purpose: Verify pure-rustls dependencies, debian:bookworm-slim base without libssl, and missing VAPID env docs.
  - tool: Read
    command: crates/app/src/api/ops.rs (lines 720-735, 1663-2013, 2290-2331, 3724-3750), crates/app/src/worker/mod.rs (lines 670-743)
    purpose: Inspect notification test, internal reminders scan, SSE streams, and cross-process broadcast mismatch.
  - tool: Read
    command: crates/app/src/api/trips.rs (lines 32-67, 2388-2493, 3390-3492, 3594-3851), crates/app/src/api/trips_extras.rs (lines 550-592, 4957-4993), crates/app/src/api/trips_itinerary.rs (lines 452-474), crates/tt-db/assets/migrations/0004_notifications_push.sql (lines 1-42)
    purpose: Audit TRIP_PRESENCE, RealtimeEnvelope schema mismatches, and notifications table columns.
  - tool: run_command
    command: grep -E '^name = "(p256|ecdsa|elliptic-curve|aes-gcm|hkdf|reqwest|rustls)"' Cargo.lock
    exit_code: 0
    purpose: Verify which pure-Rust crypto and HTTP TLS crates exist in Cargo.lock.
refs:
  - ADR-001
---

# Pure-Rust Web Push (VAPID) and Unified Realtime SSE

## Problem

Web Push delivery is unimplemented across all four notification producers, and five SSE publishers emit incompatible JSON shapes across disconnected process boundaries.

1. `handle_notifications_test` (`crates/app/src/api/ops.rs:1785`) and `handle_internal_reminders_scan` (`crates/app/src/api/ops.rs:3746`) hardcode `"pushDelivered": 0` and `"pushDeliveredCount": 0`, while `worker::run_reminders_scan` (`crates/app/src/worker/mod.rs:670-732`) never reads `push_subscriptions` (`crates/tt-db/assets/migrations/0004_notifications_push.sql:23-36`). `.env.example` also omits `VAPID_PUBLIC_KEY`, `VAPID_PRIVATE_KEY`, and `VAPID_SUBJECT`.
2. `handle_notify_trip_members` (`crates/app/src/api/trips.rs:3632-3636`) inserts into `notifications` using non-existent `type` and `data` columns. It also omits required `singleton_key` and `kind` columns (`0004_notifications_push.sql:8-9`), so SQL inserts fail silently and zero Web Push calls run.
3. Publishers write mismatched JSON onto `state.realtime_tx`. `trips.rs:2398,2485,3790,3837` omits `"channel"`, while `trips_extras.rs:576-590` emits `"type"` without `"tripId"` or `"event"`. `trips_itinerary.rs:452-474` writes `activity_log` with zero broadcast, `ops.rs:724-734` omits `"event"` and `"data"`, and `worker/mod.rs:707-718` omits `"channel"` and `"event"`. Consequently, `handle_trip_events` (`trips.rs:3454-3471`) drops `trips_extras.rs` events and `handle_share_events` (`trips_extras.rs:4966-4968`) drops `trips.rs` events.
4. `worker` (`crates/app/src/main.rs:54`) runs in a separate OS process from `serve-web`, so `worker/mod.rs:718` broadcasts into an isolated in-memory channel that no web SSE client receives.
5. `TRIP_PRESENCE` (`crates/app/src/api/trips.rs:32-67`) retains entries forever without TTL eviction, `BroadcastStream` handlers discard `BroadcastStreamRecvError::Lagged` events, and pages lack a shared `TT.sse.subscribe` client honoring HTTP/1.1's 6-connection-per-origin limit.

## Requirements

- R1: `crates/app/src/services/push.rs` must sign VAPID JWTs and encrypt RFC 8291 payloads using pure-Rust `rustls` crates only.
- R2: Release binaries must link zero `libssl` or `libcrypto` shared libraries so `debian:bookworm-slim` runs without extra packages.
- R3: `services/push.rs` must deliver Web Push for `worker::run_reminders_scan`, `handle_notifications_test`, `handle_internal_reminders_scan`, and `handle_notify_trip_members`.
- R4: `services/push.rs` must delete `push_subscriptions` rows whenever a push service responds with HTTP `404` or `410`.
- R5: `services/push.rs` must re-validate endpoint URLs with `is_safe_web_push_endpoint`, disable redirects, and enforce timeouts and bounded concurrency.
- R6: `.env.example` must document `VAPID_PUBLIC_KEY`, `VAPID_PRIVATE_KEY`, and `VAPID_SUBJECT`.
- R7: `handle_notify_trip_members` must insert valid `singleton_key`, `kind`, and `url` columns into `notifications` and emit SSE events.
- R8: `handle_internal_reminders_scan` must execute real reminder scanning instead of returning stub zeroes.
- R9: `crates/app/src/services/realtime.rs` must define one typed `RealtimeEnvelope` struct shared by all SSE publishers and subscribers.
- R10: All publishers in `trips.rs`, `trips_extras.rs`, `trips_itinerary.rs`, `ops.rs`, and `worker/mod.rs` must publish `RealtimeEnvelope`.
- R11: `services/realtime.rs` must bridge `worker` events to `serve-web` using Postgres `LISTEN` and `pg_notify` with zero schema migrations.
- R12: `TRIP_PRESENCE` in `crates/app/src/api/trips.rs` must evict entries idle longer than 90 seconds on read and heartbeat.
- R13: Server SSE streams must emit an explicit `resync` event when `BroadcastStream` yields `BroadcastStreamRecvError::Lagged`.
- R14: `TT.sse.subscribe` in `tt-core.js` must handle `resync` events and multiplex per-origin streams within HTTP/1.1 connection limits.

## Design

This specification implements `services/push.rs` and `services/realtime.rs` per [ADR-001](../hybrid-internal-services/2026-12-09_133453_ADR-001_hybrid-internal-services-and-modular-assets.md#decision).

1. **Pure-Rust `rustls` Web Push (`crates/app/src/services/push.rs`, `Cargo.toml`, `.env.example`)**:
   - Reuse `aes-gcm = "0.10.3"`, `hkdf = "0.12"`, `sha2 = "0.10"`, `base64 = "0.22"`, `rand = "0.8"`, and `reqwest = "0.12.4"` (`rustls-tls`) already present in `Cargo.lock`, and add pure-Rust `p256` (`ecdsa` and `ecdh` features) without `openssl`.
   - Load `VAPID_PUBLIC_KEY` (65-byte uncompressed P-256 point, base64url), `VAPID_PRIVATE_KEY` (32-byte scalar, base64url), and `VAPID_SUBJECT` (`mailto:` or `https://` URI). If any variable is empty or invalid, log a warning once and return zero deliveries without failing API calls.
   - Construct VAPID JWT (`alg: "ES256"`, `aud`, `exp`, `sub`) per RFC 8292. Encrypt `{ title, body, url, tag }` (`public/sw.js:121-131`) via RFC 8291 `aes128gcm` using an ephemeral P-256 keypair, 16-byte salt, and `0x02` delimiter padding.
   - Before dialing each subscription, verify `notifications_rs::port::is_safe_web_push_endpoint` (`crates/notifications-rs/src/port.rs:29`). Use a shared `reqwest::Client` with `redirect::Policy::none()`, an 8-second timeout, and `buffer_unordered(8)` concurrency.
   - Collect subscription IDs returning `404` or `410` and delete them in one batch query (`DELETE FROM push_subscriptions WHERE id = ANY($1)`). Keep subscriptions on `429`, timeouts, or `5xx` responses.
   - Fix `handle_notify_trip_members` (`crates/app/src/api/trips.rs:3632-3645`) to insert `(id, user_id, trip_id, stop_id, singleton_key, kind, title, body, url, read_at, created_at)` matching `0004_notifications_push.sql:3-15`, emit `RealtimeEnvelope` on `user:{rid}`, and invoke `services::push::send_to_users`.
   - Wire `services::push` into `worker::run_reminders_scan` (`crates/app/src/worker/mod.rs:706-731`), `handle_notifications_test` (`crates/app/src/api/ops.rs:1770-1790`), and `handle_internal_reminders_scan` (`crates/app/src/api/ops.rs:3724-3750`, executing `worker::run_reminders_scan_with_summary` under advisory lock).
   - Add `VAPID_PUBLIC_KEY=`, `VAPID_PRIVATE_KEY=`, and `VAPID_SUBJECT=mailto:admin@triptracker.local` to `.env.example`.

2. **Unified `RealtimeEnvelope` and Postgres `LISTEN`/`NOTIFY` (`crates/app/src/services/realtime.rs`, `state.rs`)**:
   - Define `RealtimeEnvelope` in `crates/app/src/services/realtime.rs`:
     ```rust
     #[derive(Debug, Clone, Serialize, Deserialize)]
     #[serde(rename_all = "camelCase")]
     pub struct RealtimeEnvelope {
         pub channel: String,
         pub event: String,
         #[serde(skip_serializing_if = "Option::is_none")]
         pub id: Option<i64>,
         #[serde(skip_serializing_if = "Option::is_none")]
         pub trip_id: Option<String>,
         pub data: Value,
         pub at: String,
     }
     ```
   - Route all emitters (`trips.rs:2398,2485,3790,3837`, `trips_extras.rs:590`, `trips_itinerary.rs:452-474`, `ops.rs:724,1771`, and `worker/mod.rs:718`) through `services::realtime::publish(&state, envelope)`. Update `trips_itinerary::record_trip_activity` to return `seq` and `created_at` (`RETURNING seq, created_at`) and publish onto `trip:{trip_id}`.
   - Update all four SSE handlers (`trips.rs:3454`, `trips_extras.rs:4958`, `ops.rs:1688`, `ops.rs:2299`) to parse `RealtimeEnvelope` and match `envelope.channel`. Emit SSE `event` and `id` cleanly, and map `BroadcastStreamRecvError::Lagged(skipped)` to an explicit `resync` event with `{ "skipped": skipped }`.
   - Start a supervised `sqlx::postgres::PgListener` loop on channel `tt_realtime` inside `run_serve_web` (`crates/app/src/main.rs:72-98`). When `worker` publishes an event, `publish_cross_process` executes `SELECT pg_notify('tt_realtime', $1)`. Because Postgres `NOTIFY` limits payloads to 8,000 bytes, `publish_cross_process` trims long `data.body` fields above 7,500 bytes and sets `"truncated": true`. `serve-web` forwards received payloads into `state.realtime_tx`. Tagging `origin_pid` or sending `pg_notify` only from `worker` prevents duplicate local echoes.

3. **`TRIP_PRESENCE` TTL sweep and `TT.sse.subscribe` (`crates/app/src/api/trips.rs`, `tt-core.js`)**:
   - Store `(Value, Instant)` or `last_seen_at` inside `TRIP_PRESENCE` (`crates/app/src/api/trips.rs:32-67`), evict entries older than 90 seconds inside `heartbeat_presence`, `remove_presence`, and `handle_trip_events`, and drop empty trip maps.
   - Implement `TT.sse.subscribe(channel, handlers)` in `tt-core.js` using one shared `EventSource` per tab or `BroadcastChannel` leader coordination. Store `lastEventId`, reconnect with exponential backoff, and invoke `onResync` callbacks on `resync` events so tabs stay within HTTP/1.1's 6-connection limit.

## Alternatives

- **Use the `web-push` crate**: Older `web-push` releases pull `openssl` and `hyper` wrappers, while `Cargo.lock` already carries `aes-gcm`, `hkdf`, and `reqwest` with `rustls-tls`. Writing ~200 lines in `services/push.rs` over `p256` guarantees zero `libssl` linkage and matches `debian:bookworm-slim` (`Dockerfile:11-17`).
- **Use Redis Pub/Sub for `worker` to `serve-web` IPC**: Trip-Tracker uses zero external brokers and runs on embedded or external PostgreSQL (`crates/tt-db/src/lib.rs:34-43`). Postgres `LISTEN`/`NOTIFY` works in both database modes with zero extra containers.

## Failure and Edge Cases

- **404 or 410 subscription response (`R4`)**: `services/push.rs` deletes stale rows after the HTTP batch completes. Future reminder scans then skip dead Apple, Mozilla, or Google push endpoints.
- **Postgres `NOTIFY` exceeds 8,000 bytes (`R11`)**: `publish_cross_process` trims oversized bodies below 7,500 bytes before calling `pg_notify`. Clients seeing `"truncated": true` fetch full items from `GET /api/notifications`.
- **DB restart interrupts `PgListener` (`R11`, `R13`)**: The listener reconnects with `1s` to `30s` backoff. It broadcasts an internal `resync` signal so connected SSE clients refresh missed records.
- **Unset `VAPID_*` keys (`R1`, `R6`)**: Local development without VAPID keys logs one diagnostic and skips HTTP push calls. `serve-web` and `worker` still write DB notifications and SSE events.
- **Browser blocks `BroadcastChannel` or runs single tab (`R14`)**: `TT.sse.subscribe` falls back to one per-tab socket registry. Multiple listeners on one page (notifications badge plus trip workspace) then share one connection safely.

## Open Questions

- Should `serve-web` also publish trip and notification events via `pg_notify` to support multi-replica `serve-web` deployments, filtering out matching `instanceId` echoes on the local `PgListener`? (owner: backend architecture maintainers)

## Claims / Sources

| Claim | Source |
|-------|--------|
| `Dockerfile` runtime uses `debian:bookworm-slim` without `libssl` | `Dockerfile:11-17` |
| `Cargo.lock` contains `aes-gcm`, `hkdf`, `reqwest`, and `rustls` but not `p256` | `grep -E` on `Cargo.lock` |
| `ops.rs` hardcodes `"pushDelivered": 0` and `"pushDeliveredCount": 0` | `crates/app/src/api/ops.rs:1785,3746` |
| `trips.rs:3634` inserts invalid columns `type` and `data` into `notifications` | `crates/app/src/api/trips.rs:3632-3636` and `crates/tt-db/assets/migrations/0004_notifications_push.sql:3-15` |
| `trips.rs`, `trips_extras.rs`, `trips_itinerary.rs`, `ops.rs`, `worker` disagree on envelope keys | `crates/app/src/api/trips.rs:3454-3471`, `trips_extras.rs:576-590`, `trips_itinerary.rs:452-474`, `ops.rs:1695`, `worker/mod.rs:707-718` |
| `worker` runs as a separate process from `serve-web` | `crates/app/src/main.rs:51-54` |
| `TRIP_PRESENCE` has no TTL cleanup | `crates/app/src/api/trips.rs:32-67` |
