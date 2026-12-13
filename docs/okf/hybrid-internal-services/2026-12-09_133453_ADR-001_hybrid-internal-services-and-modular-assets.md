---
okf: 1
type: adr
id: ADR-001
title: Hybrid Internal Services, Modular Frontend Assets, and Thin Shared Facade
description: Define internal service modules, external web assets, a shared crate facade, and injectable test state inside crates/app.
status: draft
created: 2026-12-09
generated:
  by: antigravity/okf-architect-writer
  effort: high
  at: 2026-12-09T06:34:53Z
evidence:
  - tool: Read
    command: Cargo.toml (lines 1-21); crates/app/Cargo.toml (lines 1-45); Dockerfile (lines 1-38); crates/app/src/state.rs (lines 1-170); crates/app/src/main.rs (lines 1-135); crates/app/src/ui/web.rs (lines 1-160, 2580-3100, 3850-4360); crates/app/src/api/mod.rs (lines 1-298); crates/app/src/units/mod.rs (lines 1-800); crates/tt-auth/src/lib.rs (lines 1-59)
    purpose: Inspect workspace crate graph, state management, asset embedding, and module sizes.
  - tool: Bash
    command: wc -l crates/app/src/admin/*.rs crates/app/src/api/*.rs crates/app/src/ui/*.rs crates/app/src/worker/*.rs crates/app/src/mail.rs crates/app/src/units/*.rs
    exit_code: 0
    purpose: Measure line counts across crates/app modules.
  - tool: Bash
    command: grep -rn "tt_auth\|tt_db\|expenses_rs\|proposals_rs\|explore_rs\|domain_utils_rs\|account_rs\|auth_rs\|tags_rs\|time_rs\|notifications_rs" crates/app/src/
    exit_code: 0
    purpose: Verify which workspace crates crates/app currently calls.
refs: []
---

# Hybrid Internal Services, Modular Frontend Assets, and Thin Shared Facade

## Context

The `crates/app` binary crate (`run-original-web`) concentrates web rendering, API routing, domain logic, and browser scripts inside large files. File line counts confirm heavy coupling across the codebase. `crates/app/src/api/trips_itinerary.rs` contains 6,612 lines, `crates/app/src/api/trips_extras.rs` contains 5,342 lines, and `crates/app/src/api/trips.rs` contains 4,859 lines. `crates/app/src/api/catalog.rs` contains 4,524 lines, `crates/app/src/ui/web.rs` contains 4,360 lines, and `crates/app/src/api/ops.rs` contains 3,750 lines.

Frontend templates embed styling and browser logic inline. `crates/app/templates/web/base.html` spans 3,248 lines with inline CSS and scripts. `crates/app/templates/web/trip_detail.html` spans 1,680 lines and duplicates the `#tt-inline-members-card` section seven times at lines 48, 209, 269, 438, 577, 674, and 786.

Three structural issues also block parallel testing and code reuse:

1. `crates/app/src/state.rs:131-170` stores the runtime `AppState` inside a process-global `GLOBAL_STATE` `OnceCell`, so parallel integration tests cannot inject isolated databases or storage paths.
2. Nine domain crates (`account-rs`, `auth-rs`, `domain-utils-rs`, `expenses-rs`, `explore-rs`, `notifications-rs`, `proposals-rs`, `tags-rs`) appear in `crates/app/Cargo.toml:34-44`, yet `crates/app/src/` never calls them. Only `time_rs::port` runs in `crates/app/src/worker/mod.rs:319,570,614`.
3. `crates/app/src/units/` holds 1,289 lines of unused route stubs (`mod.rs` plus nine 13-line wrapper files) that `crates/app/src/main.rs` never mounts.

The production image in `Dockerfile:1-38` compiles one pure-Rust binary (`run-original-web`) without Node, bundlers, ImageMagick, or headless browsers. Any refactoring plan must preserve that single-binary deployment and keep all existing `/api/*` and `:3100` admin contracts stable.

## Decision

We adopt **Option C** inside `crates/app`. It combines internal service modules, modular frontend assets, a thin `shared.rs` facade, and an injectable `lib.rs` router root. We reject keeping a single-file monolith (**Option A**) and splitting three new workspace crates with a full `State` rewrite (**Option B**).

1. **Internal Services (`crates/app/src/services/`)**: Extract backend helpers into six modules inside `crates/app/src/services/`:
   - `media.rs`: pure-Rust image decoding with `image::Limits`, thumbnail generation, magic-byte checks, and HMAC media signatures.
   - `push.rs`: Web Push subscription validation and delivery helpers extracted from `crates/app/src/api/ops.rs:1845,1958`.
   - `realtime.rs`: SSE channel authorization and trip activity streams extracted from `crates/app/src/api/ops.rs:2026,2333`.
   - `routing.rs`: polyline and coordinate route calculation extracted from `crates/app/src/api/catalog.rs:4069`.
   - `pipeline.rs`: editorial content pipeline orchestration extracted from `crates/app/src/api/catalog.rs:3678,3842,3928`.
   - `export.rs`: user data export assembly extracted from `crates/app/src/api/account.rs:765-1096`.
2. **UI Module Split (`crates/app/src/ui/web/`)**: Split `crates/app/src/ui/web.rs` into focused submodules (`mod.rs`, handlers, loaders, and presenters). Keep `crates/app/src/ui/admin.rs` and `crates/app/src/admin/mod.rs` unchanged.
3. **Modular Frontend Assets (`crates/app/assets/`)**: Move inline CSS, shared UI helpers, widget scripts, and fonts into `crates/app/assets/css/`, `crates/app/assets/js/widgets/`, and `crates/app/assets/fonts/`. Embed them at compile time with `include_bytes!` and serve them via Axum handlers without Node or bundlers.
4. **Thin Shared Facade (`crates/app/src/shared.rs`) and Cleanup**: Add `crates/app/src/shared.rs` to expose typed Rust wrappers over `crates/*-rs` `port` modules. Keep every `crates/*-rs/src/port.rs` untouched so JS-parity tests stay valid, and delete the dead `crates/app/src/units/` directory.
5. **Injectable Library Root (`crates/app/src/lib.rs`)**: Add `build_app_router(state)` and `build_admin_router(state)` in `crates/app/src/lib.rs` accepting an explicit `Arc<AppState>`. Keep `get_state().await` working for existing handlers during incremental Wave 1 delivery.

**Negative Scope:**
- Do not alter database migrations `0000` through `0028` in `crates/tt-db/assets/migrations/`.
- Do not break `/api/*` payloads or `:3100` admin routes in `crates/app/src/admin/mod.rs`.
- Do not modify cryptography or session logic in `crates/tt-auth/src/`.
- Do not add Node, npm, frontend bundlers, `libssl`, ImageMagick, or Chromium to the build or runtime image.

## Alternatives

- **Option A (Keep Monolith in `crates/app`)**: Keep all logic inside `ui/web.rs`, `api/*.rs`, and inline `<script>` blocks in `base.html` and `trip_detail.html`. We reject Option A because large files slow incremental builds and duplicate helpers like `format_vnd`.
- **Option B (3 New Workspace Crates plus Full `State` Rewrite)**: Create `tt-media`, `tt-push`, and `tt-planner` crates. Convert over 150 handlers to `State<Arc<AppState>>` at once. We reject Option B because extra Cargo crates add boilerplate and sweeping signature changes risk regressions before Wave 1 ships.

## Consequences

- Positive: `Dockerfile:9` continues building a single pure-Rust binary (`run-original-web`) with zero new runtime binaries.
- Positive: Wave 1 feature specs gain clean mount points in `crates/app/assets/js/widgets/` and shared validation in `crates/app/src/shared.rs`.
- Positive: `crates/app/src/lib.rs` enables parallel test suites against isolated `AppState` instances and test databases.
- Negative / trade-offs: Adding the pure-Rust `image` crate to `crates/app/Cargo.toml` increases clean compile time slightly compared with raw byte writes.
- Negative / trade-offs: Existing handlers keep calling `get_state().await` until refactored incrementally, so `GLOBAL_STATE` remains present during transition.

## Claims / Sources

| Claim | Source |
|-------|--------|
| `ui/web.rs` is 4,360 lines and `trips_itinerary.rs` is 6,612 lines | `wc -l` run on `crates/app/src/` |
| `trips_extras.rs` is 5,342 lines and `trips.rs` is 4,859 lines | `wc -l` run on `crates/app/src/` |
| `#tt-inline-members-card` appears seven times in `trip_detail.html` | `crates/app/templates/web/trip_detail.html:48,209,269,438,577,674,786` |
| `GLOBAL_STATE` is a `OnceCell<Arc<AppState>>` | `crates/app/src/state.rs:131-170` |
| `crates/app` depends on nine `*-rs` crates but only calls `time_rs::port` | `crates/app/Cargo.toml:34-44` and `crates/app/src/worker/mod.rs:319` |
| `crates/app/src/units/` is unreferenced by `main.rs` | `crates/app/src/main.rs:1-8` and `crates/app/src/units/mod.rs:1-88` |
| `Dockerfile` builds one binary (`run-original-web`) on Debian slim | `Dockerfile:1-38` |
| Vendor JS/CSS assets use `include_bytes!` and Axum routes | `crates/app/src/ui/web.rs:3948-4033` |
