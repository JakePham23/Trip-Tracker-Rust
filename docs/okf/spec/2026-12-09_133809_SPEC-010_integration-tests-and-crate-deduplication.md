---
okf: 1
type: spec
id: SPEC-010
title: Integration Tests and Crate Deduplication
description: Expose crates/app/src/lib.rs with task-local injectable state, add a real HTTP plus tt-db test suite, wrap all nine *-rs crates in shared.rs, and remove dead units code.
status: draft
created: 2026-12-09
generated:
  by: antigravity/okf-architect-writer
  effort: high
  at: 2026-12-09T06:38:09Z
evidence:
  - tool: read_file
    command: crates/app/Cargo.toml:1-45; crates/app/src/main.rs:1-135; crates/app/src/state.rs:1-170; crates/app/src/http/mod.rs:301-332
    purpose: Inspect binary target layout, GLOBAL_STATE OnceCell, and IP-based rate limiting.
  - tool: read_file
    command: crates/tt-db/src/lib.rs:92-119,167-391
    purpose: Inspect DbHandle lifecycle, LocalPgGuard, and clean shutdown behavior.
  - tool: read_file
    command: crates/app/src/ui/web.rs:751-765; crates/app/src/api/trips_extras.rs:338-354; crates/app/src/api/community.rs:191-238,366-393
    purpose: Inspect format_vnd semantic divergence, slugify_vi truncation, and ExploreCursor timestamp parsing.
  - tool: read_file
    command: crates/domain-utils-rs/src/port.rs:148-403; crates/explore-rs/src/port.rs:67-255; crates/auth-rs/src/port.rs:67-96; crates/account-rs/src/port.rs:10-24; crates/notifications-rs/src/port.rs:29-91; crates/proposals-rs/src/port.rs:18-39; crates/expenses-rs/src/port.rs:216-372; crates/tags-rs/src/port.rs:10-38; crates/time-rs/src/port.rs:13-192
    purpose: Verify exact signatures and edge-case semantics across all nine workspace helper crates.
  - tool: run_command
    command: grep -rn "get_state" crates/app/src/ | wc -l
    exit_code: 0
    purpose: Count get_state() call sites across crates/app.
  - tool: run_command
    command: grep -rn "units" crates/app/src/
    exit_code: 1
    purpose: Confirm zero remaining references to crates/app/src/units.
refs:
  - ADR-001
---

# Integration Tests and Crate Deduplication

## Problem

Three structural problems remain in `crates/app` after feature waves ship.

First, `crates/app/Cargo.toml:9-11` defines only a `[[bin]]` target (`src/main.rs`) with no `src/lib.rs`, and `crates/app/src/state.rs:131-170` binds `get_state()` to a process-global `GLOBAL_STATE` `OnceCell` across 171 call sites. Integration tests in `crates/app/tests/` cannot import the Axum routers or isolate per-test `tt-db` instances without changing 171 handler signatures at once.

Second, `crates/app/Cargo.toml:36-44` links nine `crates/*-rs` crates (`time-rs`, `auth-rs`, `account-rs`, `tags-rs`, `domain-utils-rs`, `proposals-rs`, `expenses-rs`, `explore-rs`, `notifications-rs`), yet `api/*` and `ui/web.rs` duplicate inline helpers with subtle divergences. For example, `ui/web.rs:751-765` formats `0` as `"Miễn phí"` while `trips_extras.rs:338-354` formats `0` as `"0 ₫"`. Also, `community.rs:377-388` accepts any RFC 3339 offset while `explore-rs/src/port.rs:67-124` requires trailing `Z`.

Third, `crates/app/src/units/` holds 11 dead stub files (`mod.rs` plus 10 route wrappers) with zero references across `crates/app/src/`, adding dead code and compile noise.

## Requirements

- R1: `crates/app/src/lib.rs` must export `web_router()`, `admin_router()`, `web_router_with_state(state)`, and `admin_router_with_state(state)` (aliased to `build_app_router` and `build_admin_router`).
- R2: `crates/app/src/state.rs` must support `tokio::task_local!` test state overrides inside `get_state()` without changing the 171 existing handler signatures.
- R3: `crates/app/src/state.rs` must provide `AppState::for_test(db, config)` and `AppState::shutdown_for_test(state)` for deterministic `tt-db` cleanup.
- R4: `crates/app/tests/` must execute real HTTP requests against `web_router_with_state` and `admin_router_with_state` backed by isolated `tt-db` instances.
- R5: Each integration test must isolate client rate-limit buckets using unique synthetic `x-forwarded-for` headers and temporary data directories.
- R6: Each integration test must call `db.shutdown().await` on completion so zero child Postgres processes leak.
- R7: `crates/app/src/shared.rs` must wrap all nine `crates/*-rs` crates while leaving every `crates/*-rs/src/port.rs` file unmodified.
- R8: `api/*` and `ui/web/*` must replace duplicated inline helpers with calls into `crates/app/src/shared.rs`.
- R9: `shared.rs` must expose separate `format_vnd_or_free` and `format_vnd_currency` helpers preserving UI and ledger formatting semantics.
- R10: `shared.rs` cursor decoding must maintain compatibility with legacy non-`Z` RFC 3339 `publishedAt` timestamps from `community.rs:377`.
- R11: Unit tests must verify Vietnamese normalization, slug truncation, VND formatting, and cursor parity across `shared.rs` and `crates/*-rs`.
- R12: `crates/app/src/units/` must be deleted completely with zero remaining references in the workspace.

## Design

This specification completes the structural cleanup and verification layer in `crates/app` per [ADR-001](../hybrid-internal-services/2026-12-09_133453_ADR-001_hybrid-internal-services-and-modular-assets.md#decision). It preserves every `crates/*-rs/src/port.rs` file untouched so `rust-anything` JS-parity guarantees remain intact.

### 1. Library Target and Task-Local Test State (`crates/app/src/lib.rs` and `state.rs`)

1. Add `[lib] name = "run_original_web" path = "src/lib.rs"` in `crates/app/Cargo.toml` alongside `[[bin]]`.
2. In `crates/app/src/state.rs`, add a `tokio::task_local!` slot:
   ```rust
   tokio::task_local! {
       static TASK_STATE: Arc<AppState>;
   }
   ```
3. Update `get_state()` (`crates/app/src/state.rs:158`) to return `TASK_STATE.try_with(|s| s.clone()).ok()` first, falling back to `GLOBAL_STATE.get_or_init(...)` only when no task-local override is active.
4. Add `AppState::for_test(db: DbHandle, config: AppConfig) -> Arc<AppState>` and `pub async fn scope_state<F>(state: Arc<AppState>, fut: F) -> F::Output` to `crates/app/src/state.rs`.
5. Replace `AppState.db: DbHandle` (`state.rs:98`) with `tokio::sync::Mutex<Option<DbHandle>>` (keeping `pool: PgPool` separately). `AppState::shutdown_for_test` can then acquire and invoke `db.shutdown().await` even if Axum tasks hold brief `Arc<AppState>` clones.
6. In `crates/app/src/lib.rs`, expose:
   - `web_router() -> Router`: mounts `api::router().merge(ui::web::ssr_router())`.
   - `admin_router() -> Router`: mounts `admin::router()`.
   - `web_router_with_state(state: Arc<AppState>) -> Router` (and alias `build_app_router`): wraps `web_router()` with an Axum `middleware::from_fn` layer running `state::scope_state(state.clone(), next.run(req)).await`.
   - `admin_router_with_state(state: Arc<AppState>) -> Router` (and alias `build_admin_router`): wraps `admin_router()` with the same task-local middleware layer.
7. Simplify `crates/app/src/main.rs` to invoke `run_original_web::web_router()`, `run_original_web::admin_router()`, and `run_original_web::worker::run()`.

Cost and failure mode: `TASK_STATE.try_with` adds one thread-local pointer check per `get_state()` call and avoids touching 171 handlers. Any handler that spawns an untracked `tokio::spawn` task inside a test must clone `state` first instead of calling `get_state()` inside the spawn.

### 2. Real HTTP + `tt-db` Integration Test Suite (`crates/app/tests/`)

1. Create `crates/app/tests/common/mod.rs` providing `TestHarness`:
   - Allocates a unique temp root (`/tmp/tt-int-{pid}-{uuid}`) for `data_dir`, `storage_dir`, `outbox_dir`, and copies or points `public_dir` to workspace `public/`.
   - Connects `DbHandle::connect(DbDriverConfig::Embedded { data_dir, max_connections: 5 })` (or uses `TEST_DATABASE_URL` with an isolated per-test schema/DB if configured), runs `run_migrations()` (`0000`..`0028`) and `seed_system_data(&db.pool)`.
   - Builds `TestHarness { state, web_app, admin_app, temp_dir }` with helper methods `request_as_ip(method, path, ip, cookie_or_bearer, body)` and `shutdown()`.
2. Enforce **per-test IP isolation**: `crates/app/src/http/mod.rs:301-320` hashes rate limits by `client_ip_key(headers)` (`x-forwarded-for`, default `"127.0.0.1"`). Every helper call sends a unique synthetic `x-forwarded-for` IP per actor so `429` tests stay isolated.
3. Enforce **clean shutdown**: `TestHarness::shutdown(self)` drops routers, runs `AppState::shutdown_for_test(self.state).await` (invoking `DbHandle::shutdown().await` at `crates/tt-db/src/lib.rs:380`), and removes the temporary directory. `Drop` warns if `shutdown()` was skipped.
4. Add modular test files under `crates/app/tests/`:
   - `auth_and_account.rs`: register, email verification token flow, login, 2FA TOTP setup/enable/login, CSRF rejection without `Origin`, and account deletion.
   - `trips_and_routing.rs`: trip CRUD, optimistic `version` conflicts, day optimization (`optimize`), `.ics` calendar export with `hide_lodging_in_share` and nullable `start_date`, and share links.
   - `catalog_and_pipeline.rs`: `POST /api/places/{id}/pipeline/run`, `GET /api/places/{id}/pipeline/diff`, `POST /api/places/{id}/pipeline/approve`, and `POST /api/internal/content-pipeline/process`.
   - `explore_and_admin.rs`: `GET /api/explore` pagination cursor compatibility, `POST /api/trips/{id}/expenses` split parity, and `admin_router_with_state` overview and content-gap endpoints.

### 3. Shared Crate Facade (`crates/app/src/shared.rs`)

Create `crates/app/src/shared.rs` wrapping all nine workspace `*-rs` crates (`port` modules) without modifying any `crates/*-rs/src/port.rs` file:

| Facade API in `crates/app/src/shared.rs` | Underlying Crate | Callers Updated |
|---|---|---|
| `is_valid_time_zone`, `normalize_time_zone`, `add_days_ymd`, `zoned_local_to_utc` | `time_rs::port` | `trips.rs`, `trips_itinerary.rs`, `services/routing.rs`, `worker/mod.rs` |
| `is_common_weak_password` | `auth_rs::port` | `api/auth.rs` |
| `is_safe_avatar_url` | `account_rs::port` | `api/account.rs` |
| `is_system_tag_slug` | `tags_rs::port` | `api/catalog.rs` |
| `normalize_vietnamese_search`, `slugify_vi`, `build_place_search_text`, `build_region_search_text`, `build_google_maps_url`, `shift_hhmm_time`, `format_vnd_currency`, `format_vnd_or_free`, `format_day_date_short_vi`, `format_day_date_full_vi`, `format_duration_compact_vi` | `domain_utils_rs::port` | `catalog.rs`, `trips.rs`, `trips_itinerary.rs`, `trips_extras.rs`, `community.rs`, `ui/web/*` |
| `haversine_km`, `haversine_m`, `format_completed_stats_summary_vi` | `proposals_rs::port` | `catalog.rs`, `trips.rs`, `trips_itinerary.rs`, `services/routing.rs` |
| `split_expense_equal`, `validate_custom_splits`, `format_transfer_vi` | `expenses_rs::port` | `api/trips_extras.rs` |
| `is_post_id`, `is_trip_id`, `is_place_id`, `is_region_id`, `encode_explore_cursor`, `decode_explore_cursor`, `get_explore_card_label`, `detect_explore_spam_text` | `explore_rs::port` | `api/community.rs` |
| `is_safe_web_push_endpoint` | `notifications_rs::port` | `api/ops.rs`, `services/push.rs` |

Critical semantic compatibility rules inside `crates/app/src/shared.rs`:

1. **`format_vnd` split (`ui/web.rs:751` vs `trips_extras.rs:338`)**:
   - `shared::format_vnd_or_free(amount: i64) -> String` returns `"Miễn phí"` for `amount <= 0` and delegates positive values to `domain_utils_rs::port::format_vnd(amount as f64)`. Used by `ui/web/*` trip cards, stop cards, and budgets.
   - `shared::format_vnd_currency(amount: i64) -> String` delegates directly to `domain_utils_rs::port::format_vnd(amount as f64)` so `0` formats as `"0 ₫"` and `-500` formats as `"-500 ₫"`. Used by expense ledgers and transfer summaries in `trips_extras.rs`.
2. **`explore` cursor timestamp compatibility (`community.rs:377` vs `explore-rs/src/port.rs:67-255`)**:
   - `explore_rs::port::decode_explore_cursor` calls `is_zod_utc_datetime`, which rejects non-`Z` RFC 3339 offsets (such as `+00:00` or `+07:00`), and requires `hotScore >= 0`.
   - `shared::decode_explore_cursor(raw, expected_sort)` decodes the JSON payload and normalizes any RFC 3339 `publishedAt` offset to UTC `Z` format. It validates `hotScore` and delegates canonical validation to `explore_rs::port::decode_explore_cursor`.
3. **Vietnamese normalization and slug parity (`catalog.rs:243`, `trips.rs:202`, `community.rs:191`)**:
   - `domain_utils_rs::port::normalize_vietnamese_search` preserves intra-token punctuation (`"a.b"` stays `"a.b"`), while `catalog.rs:248` and `trips.rs:220` convert non-alphanumeric punctuation to spaces (`"a.b"` becomes `"a b"`).
   - `shared::normalize_vietnamese_search` wraps `domain_utils_rs::port::normalize_vietnamese_search` and splits punctuation for SQL `search_text` consistency.
   - `shared::slugify_vi(input, fallback, max_len)` joins normalized ASCII tokens with `'-'` and enforces optional truncation (`Some(80)` for `community.rs:236`, `None` for `catalog.rs:259`).
   - Add unit tests in `shared.rs` covering NFC/NFD Vietnamese text, punctuation boundaries, 80-char post slug caps, `format_vnd` modes, and `+07:00` explore cursors.

### 4. Dead `crates/app/src/units/` Removal

1. Delete `crates/app/src/units/` (`mod.rs`, `account.rs`, `auth.rs`, `domain_utils.rs`, `expenses.rs`, `explore.rs`, `notifications.rs`, `proposals.rs`, `tags.rs`, `time.rs`).
2. Verify zero remaining matches with `grep -rn "units" crates/app/src/` and `cargo clippy --workspace --all-targets`.

## Alternatives

- **Refactor all 171 `get_state()` calls to `State<Arc<AppState>>` vs `tokio::task_local!` bridge**: `grep -rn "get_state" crates/app/src/ | wc -l` returned 171 call sites across 6 modules. As recorded in [ADR-001](../hybrid-internal-services/2026-12-09_133453_ADR-001_hybrid-internal-services-and-modular-assets.md#alternatives), refactoring 171 signatures in one PR risks regressions, whereas `tokio::task_local!` isolates tests cleanly in under 40 lines of `state.rs` code.
- **Edit `crates/*-rs/src/port.rs` directly vs wrapping in `crates/app/src/shared.rs`**: Each `port.rs` tracks JS semantics (`crates/domain-utils-rs/src/js.rs`, `crates/proposals-rs/src/fdlibm`) and warns against breaking `rust-anything diff`. Wrapping in `shared.rs` keeps JS-parity intact while tailoring ergonomics and legacy edge-case shims for `crates/app`.

## Failure and Edge Cases

- **Test panic leaking embedded Postgres (`R3`, `R6`)**: `LocalPgGuard::drop` (`crates/tt-db/src/lib.rs:115-119`) runs `pg_ctl stop -m fast` on drop. `AppState::shutdown_for_test` joins background threads cleanly on normal exit.
- **Concurrent integration tests sharing `GLOBAL_STATE` (`R2`, `R5`)**: If a test bypasses `web_router_with_state` and calls a handler directly without `scope_state`, `get_state()` would initialize `GLOBAL_STATE`. All integration tests in `crates/app/tests/` must use `TestHarness` (`web_router_with_state` / `admin_router_with_state`) or `scope_state`.
- **Rate-limit bleed across tests (`R5`)**: Distinct `x-forwarded-for` headers per test keep `client_ip_key` (`crates/app/src/http/mod.rs:301`) isolated even when two cases share one `AppState`.
- **Detached `tokio::spawn` inside tested handlers (`R2`)**: `tokio::task_local!` does not propagate across `tokio::spawn` automatically. Handlers that spawn background work must clone `state` before `tokio::spawn` rather than calling `get_state()` inside the spawned task.
- **`format_vnd(0)` semantic split (`R9`)**: Using `format_vnd_currency` on a stop card shows `"0 ₫"` instead of `"Miễn phí"` (`crates/app/src/ui/web.rs:4330`). `ui/web` uses `format_vnd_or_free`, and `trips_extras` uses `format_vnd_currency`.
- **Legacy explore cursor with `+07:00` or `+00:00` offset (`R10`)**: Normalizing RFC 3339 timestamps to UTC `Z` in `shared::decode_explore_cursor` prevents `400 VALIDATION_ERROR` on legacy bookmarks.
- **One-character password edge case (`R7`, `R8`)**: `api/auth.rs:752` previously flagged 1-character passwords as repeated-char weak passwords. `auth_rs::port::is_common_weak_password` requires `count >= 2` while auth handlers enforce minimum length.

## Open Questions

- Should `crates/app/tests/` default to `postgresql_embedded` temp directories when `TEST_DATABASE_URL` is unset, or skip DB integration suites in offline CI without `initdb`? (owner: backend-engineer)
- Should we add a CI check (`cargo test --workspace` plus `grep` guard) asserting zero direct duplicates of `format_vnd` or `normalize_vietnamese` outside `shared.rs` and `crates/*-rs`? (owner: backend-engineer)

## Claims / Sources

| Claim | Source |
|-------|--------|
| `crates/app/Cargo.toml` defines `[[bin]]` only and links nine `*-rs` crates | `crates/app/Cargo.toml:9-11,36-44` |
| `get_state()` appears 171 times across `crates/app/src/` | `grep -rn "get_state" crates/app/src/ \| wc -l` (`exit_code: 0`) |
| `GLOBAL_STATE` is a process-wide `OnceCell<Arc<AppState>>` | `crates/app/src/state.rs:131-170` |
| Rate limiting keys off `x-forwarded-for` in `client_ip_key` | `crates/app/src/http/mod.rs:301-320` |
| `DbHandle` uses `LocalPgGuard` RAII and explicit `shutdown()` | `crates/tt-db/src/lib.rs:92-119,380-390` |
| `ui/web.rs` formats `0` as `"Miễn phí"` while `trips_extras.rs` formats `"0 ₫"` | `crates/app/src/ui/web.rs:751-765,4330` and `crates/app/src/api/trips_extras.rs:338-354` |
| `community.rs` accepts any RFC 3339 cursor while `explore-rs` requires trailing `Z` | `crates/app/src/api/community.rs:377-388` and `crates/explore-rs/src/port.rs:67-124,228-255` |
| `community.rs` truncates slugs to 80 chars while `catalog.rs` does not | `crates/app/src/api/community.rs:217-238` and `crates/app/src/api/catalog.rs:259-267` |
| `crates/app/src/units/` has zero references across `crates/app/src/` | `grep -rn "units" crates/app/src/` (`exit_code: 1`) |
| Facade and `lib.rs` design follows Option C | [ADR-001](../hybrid-internal-services/2026-12-09_133453_ADR-001_hybrid-internal-services-and-modular-assets.md#decision) |
