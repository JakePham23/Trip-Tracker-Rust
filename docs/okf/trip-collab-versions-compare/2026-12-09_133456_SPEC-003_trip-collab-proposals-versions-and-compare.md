---
okf: 1
type: spec
id: SPEC-003
title: Trip Collaboration: Proposals, Versions, Members Partial, and Compare
description: Wire proposals, version history/restore, deduplicated members card partial, and trip compare cherry-pick/fork UI with aligned candidate pool.
status: draft
created: 2026-12-09
generated:
  by: antigravity/okf-architect-writer
  effort: high
  at: 2026-12-09T06:34:56Z
evidence:
  - tool: Read
    command: crates/app/templates/web/trip_detail.html (lines 45-840), crates/app/templates/web/trips_compare.html (lines 1-60), crates/app/src/ui/web.rs (lines 2613-2680, 2946-3042), crates/app/src/api/trips_itinerary.rs (lines 2561-2900, 3109-4320, 4931-4970, 5517-6612), crates/app/assets/popular-trips-v1.json (lines 1-60)
    purpose: Inspect duplicate member card markup, proposal/version APIs, compare SSR handler, and compare cherry-pick/fork routes.
  - tool: Bash
    command: grep -n "tt-inline-members-card" crates/app/templates/web/trip_detail.html
    exit_code: 0
    purpose: Confirm #tt-inline-members-card appears 7 times in trip_detail.html.
refs: [ADR-001]
---

# Trip Collaboration: Proposals, Versions, Members Partial, and Compare

## Problem

Collaboration and trip-comparison workflows lack frontend wiring, and two structural bugs exist in templates and SSR queries:

1. `crates/app/templates/web/trip_detail.html` repeats `<section id="tt-inline-members-card">` seven times at lines 48, 209, 269, 438, 577, 674, and 786. That duplication creates duplicate DOM IDs (`tt-inline-members-card`, `tt-inline-members-summary`, `tt-inline-members-list`).
2. `crates/app/src/api/trips_itinerary.rs` implements proposals, voting, approvals, and version snapshots (`2561-2900`, `3109-4320`), yet `trip_detail.html` renders no proposal or version UI.
3. `crates/app/src/ui/web.rs:2618` loads only `load_public_trips(&state, "", 24)` inside `trips_compare_handler`, excluding the 12 curated benchmark trips from `popular-trips-v1.json` and the authenticated user's own trips that `GET /api/trips/compare` (`trips_itinerary.rs:5517-5932`) includes.
4. `crates/app/templates/web/trips_compare.html:1-60` renders only static A/B trip cards and offers no UI for `POST /api/trips/compare/cherry-pick` or `POST /api/trips/compare/fork`.

## Requirements

- R1: Extract `#tt-inline-members-card` into one Askama partial `crates/app/templates/web/partials/trip_members_card.html` and include it once in `trip_detail.html`.
- R2: `trip_detail.html` must mount a Proposals and Version History widget (`crates/app/assets/js/widgets/trip-collab.js`) for trip members only.
- R3: `trip-collab.js` must list, create, suggest places for, vote on, withdraw, approve, and reject proposals via `/api/trips/{id}/proposals*`.
- R4: `trip-collab.js` must list itinerary snapshots from `GET /api/trips/{id}/versions` and restore snapshots via `POST /api/trips/{id}/versions/{versionId}/restore`.
- R5: `trip-collab.js` must gate `approve`, `reject`, and restore to `owner`, while allowing `withdraw` for author or `owner`.
- R6: `trips_compare_handler` (`crates/app/src/ui/web.rs:2613-2658`) must populate `candidates` from public trips, curated `popular-trips-v1.json` trips, and the user's own trips.
- R7: `trips_compare.html` must mount `crates/app/assets/js/widgets/trip-compare.js` wired to `GET /api/trips/compare`, `POST /api/trips/compare/cherry-pick`, and `POST /api/trips/compare/fork`.

## Design

This specification follows the modular widget pattern in [ADR-001](../hybrid-internal-services/2026-12-09_133453_ADR-001_hybrid-internal-services-and-modular-assets.md#decision).

1. **Members Card Deduplication (`crates/app/templates/web/partials/trip_members_card.html`)**:
   - Move lines 47–97 of `crates/app/templates/web/trip_detail.html` into `crates/app/templates/web/partials/trip_members_card.html`.
   - Keep a single `{% include "web/partials/trip_members_card.html" %}` immediately below `.tt-trip-hero` inside `trip_detail.html`, and delete the six duplicate blocks at lines 208–258, 268–318, 437–487, 576–626, 673–723, and 785–835.
   - Verify `ttLoadMembers` (`trip_detail.html:1384-1436`) continues targeting the single `#tt-inline-members-summary` and `#tt-inline-members-list` elements.
2. **Proposals and Versions Widget (`crates/app/assets/js/widgets/trip-collab.js`)**:
   - Mount `#tt-collab-card` in `trip_detail.html` under `{% if is_member %}` with `data-trip-id`, `data-can-manage` (owner), and `data-current-user-id`, using `ttApi` (`credentials: 'same-origin'`).
   - Tab 1 (Proposals): call `GET /api/trips/{id}/proposals`, show `kind` (`add`, `replace`, `remove`, `reschedule`), `reason`, `votes` (`upCount`, `downCount`, `myVote`), and `status`. Any member can submit proposals (`POST /api/trips/{id}/proposals`), fetch rule-based recommendations (`GET /api/trips/{id}/proposals/suggestions`), and vote (`up` or `down`) while `status === 'pending'`.
   - Render `withdraw` for `authorId === currentUserId || canManage`, and render `approve`/`reject` only when `canManage` is true. On `approve`, inform the user that an automatic backup version was saved and reload the itinerary view.
   - Tab 2 (Versions): call `GET /api/trips/{id}/versions`, showing `versionNumber`, `label`, `dayCount`, `stopCount`, `createdByDisplayName`, and timestamp. Render `Restore` only when `canManage` is true, prompt for confirmation, call `POST /api/trips/{id}/versions/{versionId}/restore`, and reload the page on success.
3. **Compare Candidate Pool Alignment (`crates/app/src/ui/web.rs:2613-2658`)**:
   - Extract a candidate loader helper used by `trips_compare_handler` that merges three sources without duplicate IDs:
     - Public trips (`visibility = 'public'` and `deleted_at IS NULL`).
     - Curated benchmark trips from `popular-trips-v1.json` (preferring DB rows where `is_curated_benchmark = true` and falling back to embedded JSON entries, matching `load_curated_catalog` at `trips_itinerary.rs:4931-4969`).
     - Authenticated user trips (`owner_id = user.id` or membership in `trip_members`) when `user.is_some()`.
   - Resolve `selected_a` and `selected_b` against the merged pool or `load_accessible_trip`. Selecting a curated ID or user-owned trip via `?a=...&b=...` then renders full comparison cards and maps.
4. **Compare Actions Widget (`crates/app/assets/js/widgets/trip-compare.js`)**:
   - Mount on `trips_compare.html` when `has_comparison` is true or when trips change via `GET /api/trips/compare`. Render `jaccardScore`, shared versus unique stop counts, budget deltas, and day-by-day mismatch badges.
   - Add stop checkboxes capped at `20` (`COMPARE_MAX_CHERRY_PICK_STOPS` at `trips_itinerary.rs:23`) and post selections to `POST /api/trips/compare/cherry-pick`. Support both `create_trip` (`tripName`, optional `startDate`) and `append_to_trip` (`targetTripId`, `targetDayId` from `userTrips`).
   - Add Fork buttons per compared trip calling `POST /api/trips/compare/fork` (`sourceTripId`, optional `name`) and redirecting to `/trips/{tripId}` on `201 Created`. Redirect unauthenticated users to `/login?next=...` on `401`.

## Alternatives

- Keep `#tt-inline-members-card` duplicated in `trip_detail.html` and query elements with `querySelectorAll`. We reject this option because duplicate DOM `id` values break HTML validity and `document.getElementById` calls in `trip_detail.html:1384,1432`.
- Rebuild `trips_compare.html` as a client-only page: rejected because SSR keeps `/trips/compare?a=...&b=...` fast and crawlable while `trip-compare.js` enriches interactive KPIs, cherry-pick, and fork actions.

## Failure and Edge Cases

- Duplicate HTML IDs (`R1`): `document.querySelectorAll('#tt-inline-members-card')` must return length `1` when `is_member` is true and `0` when false.
- Voting on closed proposal (`R3`): `handle_vote_proposal` returns `409 CONFLICT` when `status != "pending"` (`trips_itinerary.rs:3755-3767`).
- Non-owner approval or restore attempt (`R5`): `handle_decide_proposal` (`trips_itinerary.rs:3950-3961`) and `handle_restore_version` (`trips_itinerary.rs:2692-2703`) return `403 FORBIDDEN`.
- Missing target stop when approving a proposal (`R3`): `handle_decide_proposal` returns `404 NOT_FOUND` (`trips_itinerary.rs:4133-4144`).
- Invalid cherry-pick payload (`R7`): `handle_cherry_pick` rejects `0` or `> 20` stops and `tripName` shorter than 2 characters with `400 VALIDATION_ERROR` (`trips_itinerary.rs:5965-6016`).
- Unauthorized private trip compare or fork (`R6`, `R7`): `handle_compare_trips` filters out unauthorized DB trips (`trips_itinerary.rs:5700-5707`), and `handle_fork_trip` returns `403 FORBIDDEN` (`6428-6442`).

## Acceptance Criteria

- AC1: Rendered `/trips/{id}` HTML contains at most one `#tt-inline-members-card` element sourced from `templates/web/partials/trip_members_card.html`.
- AC2: A member creates a proposal with suggestions, votes on it, and sees updated vote counts immediately.
- AC3: Only the owner sees Approve, Reject, and Restore buttons, and approving saves a new version snapshot.
- AC4: Restoring an earlier version saves a pre-restore backup version and restores days and stops atomically.
- AC5: `/trips/compare` lists public trips, curated `popular-trips-v1.json` trips, and the signed-in user's own trips in both selectors.
- AC6: Authenticated users cherry-pick selected stops into a new or existing trip and fork a compared trip into `/trips/{newId}`.

## Negative Scope

- Do not alter `change_proposals`, `proposal_votes`, or `trip_versions` schemas in `crates/tt-db/assets/migrations/0005_proposals_versions.sql`.
- Do not modify `crates/app/assets/popular-trips-v1.json` or `crates/tt-db/assets/popular-trips-v1.json`.
- Do not alter `COMPARE_MAX_TRIPS` (`4`) or `COMPARE_MAX_CHERRY_PICK_STOPS` (`20`) limits in `trips_itinerary.rs`.
- Do not allow anonymous users to mutate proposals, restore versions, cherry-pick, or fork trips.

## Real Runtime E2E Verification

1. Run `cargo test -p run-original-web` to verify Askama template compilation (`trip_detail.html` with `partials/trip_members_card.html` and `trips_compare.html`) and compare candidate pool unit/integration tests.
2. Start `cargo run --bin run-original-web -- serve-web` and assert `/trips/{id}` returns exactly one `#tt-inline-members-card` element for members.
3. Run Playwright across proposal, voting, approval, version restore, and compare cherry-pick/fork flows. Assert HTTP `200`/`201`, zero `5xx`, and zero console errors.

## Open Questions

- None. Backend routes and data contracts already match this design.

## Claims / Sources

| Claim | Source |
|-------|--------|
| `#tt-inline-members-card` is duplicated 7 times in `trip_detail.html` | `crates/app/templates/web/trip_detail.html:48,209,269,438,577,674,786` |
| Proposal and version handlers live in `trips_itinerary.rs` | `crates/app/src/api/trips_itinerary.rs:2561-2900,3109-4320` |
| `trips_compare_handler` loads only `load_public_trips(&state, "", 24)` | `crates/app/src/ui/web.rs:2613-2630` |
| `GET /api/trips/compare` combines curated catalog and `userTrips` | `crates/app/src/api/trips_itinerary.rs:5586-5893` |
| `popular-trips-v1.json` holds 12 curated benchmark trips | `crates/app/assets/popular-trips-v1.json:35-37` |
| Compare cherry-pick (`max 20`) and fork handlers exist in `trips_itinerary.rs` | `crates/app/src/api/trips_itinerary.rs:23,5934-6612` |
| Proposal and version tables live in migration 0005 | `crates/tt-db/assets/migrations/0005_proposals_versions.sql:1-45` |
