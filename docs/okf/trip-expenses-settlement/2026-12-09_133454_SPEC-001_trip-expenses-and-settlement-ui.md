---
okf: 1
type: spec
id: SPEC-001
title: Trip Expenses and Split Settlement UI
description: Wire trip_detail.html expenses and settlement widget to /api/trips/{id}/expenses* backed by expenses-rs via shared.rs.
status: draft
created: 2026-12-09
generated:
  by: antigravity/okf-architect-writer
  effort: high
  at: 2026-12-09T06:34:54Z
evidence:
  - tool: Read
    command: crates/app/src/api/trips_extras.rs (lines 330-375, 480-1520), crates/expenses-rs/src/port.rs (lines 1-372), crates/tt-db/assets/migrations/0006_expenses_checklists.sql (lines 1-52), crates/app/src/http/mod.rs (lines 149-299), crates/app/templates/web/base.html (lines 2030-2055)
    purpose: Inspect expense API routes, settlement algorithm, DB schema, CSRF check, and ttApi client helper.
  - tool: Bash
    command: grep -rn "expenses\|proposals\|versions" crates/app/templates/web/
    exit_code: 0
    purpose: Confirm trip_detail.html has no expenses widget wired yet.
refs: [ADR-001]
---

# Trip Expenses and Split Settlement UI

## Problem

The backend exposes complete group expense and settlement routes, yet the trip detail page renders no UI for them. `crates/app/src/api/trips_extras.rs:1116-1498` handles listing, creating, updating, and deleting trip expenses, backed by `expenses` and `expense_splits` in `crates/tt-db/assets/migrations/0006_expenses_checklists.sql:1-31`. `crates/app/templates/web/trip_detail.html` provides no expense ledger, split form, balance summary, or transfer list.

Additionally, `crates/app/src/api/trips_extras.rs:855-1042` (`parse_expense_input`) and `338-354` (`format_vnd`) duplicate logic already ported in `crates/expenses-rs/src/port.rs:216-372`. Moving backend calls onto `crates/app/src/shared.rs` eliminates duplicated arithmetic and satisfies [ADR-001](../hybrid-internal-services/2026-12-09_133453_ADR-001_hybrid-internal-services-and-modular-assets.md#decision).

## Requirements

- R1: `trip_detail.html` must mount an Expenses and Settlement panel backed by `crates/app/assets/js/widgets/trip-expenses.js` for trip members only.
- R2: `trip-expenses.js` must fetch expenses, balances, settlement transfers, and participants from `GET /api/trips/{id}/expenses`.
- R3: `trip-expenses.js` must create, edit, and delete expenses via `POST`, `PATCH`, and `DELETE` on `/api/trips/{id}/expenses`.
- R4: `trip-expenses.js` must call `window.ttApi` with `credentials: 'same-origin'` so browser cookie requests pass `check_csrf`.
- R5: The UI must show add, edit, and delete controls only when `can_edit` is true for `owner` or `editor`.
- R6: The UI must render expenses, member balances, and settlement transfers read-only for `viewer` members.
- R7: Backend handlers must delegate equal splits, custom split validation, and transfer formatting through `crates/app/src/shared.rs` to `expenses-rs`.
- R8: Unauthenticated visitors and non-members must not see the expenses panel or read `/api/trips/{id}/expenses`.

## Design

This specification follows the asset layout and facade architecture in [ADR-001](../hybrid-internal-services/2026-12-09_133453_ADR-001_hybrid-internal-services-and-modular-assets.md#decision).

1. **Shared Facade Integration (`crates/app/src/shared.rs`)**:
   - Add typed Rust functions in `crates/app/src/shared.rs` wrapping `expenses_rs::port::split_expense_equal`, `expenses_rs::port::validate_custom_splits`, and `expenses_rs::port::format_transfer_vi`.
   - Keep `crates/expenses-rs/src/port.rs` untouched so existing JS-parity tests remain valid.
   - Update `parse_expense_input` (`crates/app/src/api/trips_extras.rs:855-1042`) to invoke `shared.rs` equal-split and custom-split helpers while preserving existing HTTP error codes and Vietnamese validation messages.
   - Update `build_expenses_overview` (`crates/app/src/api/trips_extras.rs:627-841`) to format each transfer's `summaryVi` field via `shared::format_transfer_vi` while retaining all existing JSON fields (`expenses`, `settlement`, `participants`).
2. **Widget Mount and SSR Context (`crates/app/templates/web/trip_detail.html`)**:
   - Render `<section id="tt-expenses-card" ...>` inside the `{% if is_member %}` guard so non-members and share guests never receive expense markup.
   - Expose `data-trip-id`, `data-can-edit`, and `data-current-user-id` attributes on the section element, and include `/assets/js/widgets/trip-expenses.js` when `is_member` is true.
3. **Client Widget Behavior (`crates/app/assets/js/widgets/trip-expenses.js`)**:
   - On DOM load, call `ttApi('/api/trips/' + encodeURIComponent(tripId) + '/expenses')`.
   - Render four blocks inside `#tt-expenses-card`: total spent KPI (`settlement.totalSpentVnd`), member balances (`paidVnd`, `owedVnd`, `netVnd`), settlement transfers, and the expense ledger.
   - Format each transfer line using `summaryVi` or a client VND formatter from `fromDisplayName` to `toDisplayName`.
   - When `can_edit` is true, render a form for `title`, `category`, `amountVnd`, `paidByUserId`, `stopId`, `note`, and `splitMode` (`equal` or `custom`).
   - Accept the six server category slugs (`an-uong`, `di-chuyen`, `luu-tru`, `ve-tham-quan`, `mua-sam`, `khac`) matching `EXPENSE_CATEGORIES`.
   - In `equal` mode, render participant checkboxes (`participantUserIds`). In `custom` mode, render integer VND inputs per participant (`splits`) and display a live balance indicator showing `amountVnd - sum` before submission.
   - Support inline edit (`PATCH /api/trips/{id}/expenses/{expenseId}`) and confirmed delete (`DELETE /api/trips/{id}/expenses/{expenseId}`), updating state directly from `res.overview`.
4. **CSRF and Cookie Authentication**:
   - `ttApi` (`crates/app/templates/web/base.html:2031-2049`) sends `credentials: 'same-origin'` and `Content-Type: application/json`.
   - On `POST`, `PATCH`, and `DELETE`, browsers attach the session cookie and an `Origin` header. That satisfies `check_csrf` (`crates/app/src/http/mod.rs:149-227`) without a separate CSRF token.

## Alternatives

- Compute equal remainder distribution and custom split validation only in JavaScript. We reject this option because client math can drift from `expenses-rs` server logic (`split_expense_equal`).
- Render all expenses inline from Rust SSR templates without JS hydration. We reject this option because editing splits and switching `equal` versus `custom` inputs require interactive updates.

## Failure and Edge Cases

- Unauthenticated or non-member GET (`R8`): `require_auth` returns `401 UNAUTHORIZED` (`trips_extras.rs:1117-1120`), and `require_trip_member` returns `403 FORBIDDEN` (`trips_extras.rs:1121-1131`) or `404 NOT_FOUND` (`trips_extras.rs:457-463`).
- Viewer or unverified user mutation (`R5`, `R6`): `assert_verified_user` or `!can_edit_trip(role)` returns `403 FORBIDDEN` (`trips_extras.rs:1148-1168`). The widget surfaces the server message via `ttToast(err.message, true)`.
- Missing or cross-origin `Origin` header (`R4`): `check_csrf` returns `403 CSRF_REJECTED` (`crates/app/src/http/mod.rs:190-225`).
- Invalid VND amount or integer overflow (`R3`, `R7`): `parse_expense_input` rejects amounts below `1` or above `2_000_000_000` with `400 VALIDATION_ERROR` (`trips_extras.rs:893-906`).
- Uneven equal division (`R7`): splitting `100_000` VND across 3 users via `split_expense_equal` assigns `33_334`, `33_333`, and `33_333` VND so `netSumVnd` stays `0`.
- Custom split mismatch or duplicate `userId` (`R3`, `R7`): `validate_custom_splits` and `parse_expense_input` return `400 VALIDATION_ERROR` (`trips_extras.rs:1003-1040`), and the UI blocks submit when delta is non-zero.
- Non-member `paidByUserId`, invalid `stopId`, or missing `expenseId` (`R2`, `R3`): `validate_expense_refs` returns `400 VALIDATION_ERROR` or `404 NOT_FOUND` (`trips_extras.rs:1075-1114`).
- Partial update without `spentAt` (`R3`): `handle_expenses_update` keeps `existing_spent_at` (`trips_extras.rs:1323,1338`).

## Acceptance Criteria

- AC1: An authenticated owner or editor creates an equal-split expense on `/trips/{id}`, and balances and transfers update immediately.
- AC2: An owner or editor sets custom splits, and the UI blocks submit when the split sum mismatches.
- AC3: Deleting an expense removes the entry and recalculates `totalSpentVnd`, `netVnd` balances, and settlement transfers.
- AC4: A viewer on `/trips/{id}` sees expenses and settlement transfers read-only with zero create, edit, or delete buttons.
- AC5: Public visitors, share guests, and unauthenticated users see no expense card and get `401` or `403` from `/api/trips/{id}/expenses`.
- AC6: Unit tests confirm `crates/app/src/shared.rs` matches `expenses_rs::port` for remainder splits, custom split validation, and `format_transfer_vi`.

## Negative Scope

- Do not alter database tables or indexes in `crates/tt-db/assets/migrations/0006_expenses_checklists.sql`.
- Do not add foreign currency fields or exchange-rate conversion outside integer VND.
- Do not remove existing fields from `GET /api/trips/{id}/expenses` JSON responses.
- Do not alter `crates/expenses-rs/src/port.rs` behavior or its JS-parity tests.

## Real Runtime E2E Verification

1. Run `cargo test -p expenses-rs` and `cargo test -p run-original-web` and verify exit code `0`.
2. Start the live server (`cargo run --bin run-original-web -- serve-web`) against PostgreSQL with migrations applied.
3. Verify `GET`, `POST`, `PATCH`, and `DELETE` on `/api/trips/{id}/expenses` with cookie auth and same-origin `Origin` headers.
4. Run Playwright on `/trips/{id}` across `owner`, `editor`, `viewer`, and unauthenticated sessions, asserting zero console errors and zero `5xx` responses.

## Open Questions

- None. Existing API routes and database constraints cover all requirements in this specification.

## Claims / Sources

| Claim | Source |
|-------|--------|
| Expense CRUD handlers exist in `trips_extras.rs` | `crates/app/src/api/trips_extras.rs:1116-1498` |
| `expenses` and `expense_splits` schema lives in migration 0006 | `crates/tt-db/assets/migrations/0006_expenses_checklists.sql:1-31` |
| `expenses-rs` exports `split_expense_equal`, `validate_custom_splits`, and `format_transfer_vi` | `crates/expenses-rs/src/port.rs:216-372` |
| `ttApi` sends `credentials: 'same-origin'` and JSON bodies | `crates/app/templates/web/base.html:2031-2049` |
| `check_csrf` validates `Origin` or `Referer` for cookie mutations | `crates/app/src/http/mod.rs:149-227` |
| `trip_detail.html` currently has no expenses UI bindings | `grep -rn` on `crates/app/templates/web/` |
