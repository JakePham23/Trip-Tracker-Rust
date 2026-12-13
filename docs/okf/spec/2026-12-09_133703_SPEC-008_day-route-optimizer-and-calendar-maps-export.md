---
okf: 1
type: spec
id: SPEC-008
title: Day Route Optimizer and Calendar and Maps Export
description: Extract shared OSRM and Haversine routing, add nearest-neighbor plus 2-opt day optimization, and add RFC 5545 calendar and chunked Google Maps export.
status: draft
created: 2026-12-09
generated:
  by: antigravity/okf-architect-writer
  effort: high
  at: 2026-12-09T06:37:03Z
evidence:
  - tool: read_file
    command: crates/app/src/api/catalog.rs:3990-4237
    purpose: Inspect existing OSRM leg lookup, route_legs SQL cache, polyline encoding, and Haversine fallback.
  - tool: read_file
    command: crates/app/src/api/trips_itinerary.rs:263-282,505-666,1181-1369,2374-2541
    purpose: Inspect stop DTOs, optimistic version updates, day shift 23:59 clamping, and reorder transactions.
  - tool: read_file
    command: crates/app/src/api/trips.rs:73-102,281-355,4289-4470
    purpose: Inspect trip routing, share redaction for hide_lodging_in_share, and poster download headers.
  - tool: read_file
    command: crates/app/src/api/mod.rs:114-298
    purpose: Verify API route registration pattern.
  - tool: read_file
    command: crates/app/templates/web/base.html:2403-2889
    purpose: Verify client __stopsCtx state hydration and stop version sync.
  - tool: read_file
    command: crates/tt-db/assets/migrations/0009_trip_map_route_legs.sql:1-22
    purpose: Verify route_legs table columns and unique index.
  - tool: run_command
    command: grep -E -A 2 'name = "(chrono-tz|reqwest|tower|axum|sqlx|ical|ics)"' Cargo.lock
    exit_code: 0
    purpose: Verify workspace crate availability for chrono-tz and calendar libraries.
refs:
  - ADR-001
---

# Day Route Optimizer and Calendar and Maps Export

## Problem

Three gaps block route optimization and trip portability across Wave 3.

First, `crates/app/src/api/catalog.rs:3990-4237` embeds OSRM HTTP calls, `route_legs` database caching, and Haversine fallback inline inside `handle_routes_calculate`. Trip handlers cannot reuse that routing logic without code duplication, as noted in [ADR-001](../hybrid-internal-services/2026-12-09_133453_ADR-001_hybrid-internal-services-and-modular-assets.md#decision).

Second, users cannot automatically reorder stops inside a day by travel time or export trips to external calendar and map apps. Calling per-pair OSRM `/route/v1` for N stops causes N by N fanout and hits public OSRM rate limits.

Third, `shift_hhmm_time` in `crates/app/src/api/trips_itinerary.rs:269-281` clamps every overflowing minute value to `23:59` (`1439`). Cascading times across a long day collapses multiple trailing stops onto identical `23:59` timestamps.

## Requirements

- R1: `crates/app/src/services/routing.rs` must own coordinate rounding, polyline encoding, `route_legs` caching, OSRM HTTP requests, and Haversine fallback.
- R2: `POST /api/routes` in `crates/app/src/api/catalog.rs` must delegate to `services::routing` while preserving its existing request and response contracts.
- R3: `POST /api/trips/{id}/days/{dayId}/optimize` must compute an N by N travel matrix using cached `route_legs`, one OSRM `/table/v1` request, and Haversine fallback.
- R4: The optimizer must never issue N by N `/route/v1` requests for one day optimization call.
- R5: The optimizer must run nearest-neighbor construction plus deterministic 2-opt improvement in memory over movable geocoded stops.
- R6: The optimizer must lock the first stop by default, any IDs in `lockedStopIds`, and all stops missing coordinates.
- R7: The optimizer must cascade `start_time` values sequentially without collapsing multiple overflowing stops onto `23:59`.
- R8: The optimizer must increment `version` on updated stops in one transaction and return full stop DTOs for `__stopsCtx` synchronization.
- R9: `GET /api/trips/{id}/export.ics` must return valid RFC 5545 output with CRLF endings, 75-octet line folding, and UTC timestamps via `chrono-tz`.
- R10: `GET /api/trips/{id}/export.ics` must enforce member, public, or `shareToken` authorization and redact lodging stops when `hide_lodging_in_share` is active.
- R11: `GET /api/trips/{id}/export.ics` must handle nullable `trips.start_date` and nullable `days.date` cleanly without panics or invalid dates.
- R12: The Maps exporter must build chunked Google Maps direction URLs containing at most 9 waypoints per leg across overlapping segments.

## Design

This specification implements `services/routing.rs` inside `crates/app` per [ADR-001](../hybrid-internal-services/2026-12-09_133453_ADR-001_hybrid-internal-services-and-modular-assets.md#decision). It preserves all migrations `0000` through `0028` without schema changes.

### 1. Shared Routing Module (`crates/app/src/services/routing.rs`)

1. Extract `round_coord`, `encode_signed_number`, `encode_polyline`, `build_fallback_leg`, and `fetch_osrm_leg` from `crates/app/src/api/catalog.rs:3990-4067` into `crates/app/src/services/routing.rs`.
2. Reuse `haversine_km` via `crate::shared` or `proposals_rs::port::compute_haversine_km` (multiplying by `1000.0` for meters with `EARTH_RADIUS_METERS = 6_371_000.0`).
3. Keep `handle_routes_calculate` in `crates/app/src/api/catalog.rs:4069` as a thin HTTP handler calling `services::routing::calculate_route_legs`.
4. Add `fetch_osrm_table_matrix(client, coords, profile)` calling `{OSRM_BASE_URL}/table/v1/{osrm_prof}/{lng,lat;...}?annotations=duration,distance` with a 2-second timeout.
5. Before calling OSRM `/table/v1`, query `route_legs` for existing `(profile, from_lat, from_lng, to_lat, to_lng)` rows matching rounded 5-decimal coordinates.
6. If every pair exists in `route_legs`, skip the external OSRM `/table/v1` call completely.
7. If OSRM `/table/v1` fails, times out, or returns `code != "Ok"`, fill missing matrix entries with `build_fallback_leg` (`1.25 m/s` walking, `8.33 m/s` driving).

Cost and failure mode: Each `/table/v1` call uses one bounded HTTP request under 2 seconds. Public OSRM limits coordinates per table call, so days above 25 geocoded stops use local Haversine math instead.

### 2. Day Route Optimization (`POST /api/trips/{id}/days/{dayId}/optimize`)

Register `"/api/trips/{id}/days/{dayId}/optimize"` in `crates/app/src/api/mod.rs` and dispatch it in `crates/app/src/api/trips_itinerary.rs`.

1. Guard the handler with `guard_authenticated`, `assert_verified_user`, `load_trip_with_membership`, and `can_edit_trip`, matching `handle_shift_day_stops` in `crates/app/src/api/trips_itinerary.rs:1181-1248`.
2. Parse optional JSON request body:
   ```json
   {
     "profile": "driving",
     "lockFirstStop": true,
     "lockLastStop": false,
     "lockedStopIds": [],
     "cascadeTimes": true
   }
   ```
3. Load all stops for `(day_id, trip_id)` ordered by `position ASC, start_time ASC`, joined with `places` coordinates (`COALESCE(stops.lat, places.lat)` and `COALESCE(stops.lng, places.lng)`).
4. Partition stops into fixed slots and movable geocoded slots. A stop is fixed if `lockFirstStop` locks index `0`, `lockLastStop` locks the last index, its ID appears in `lockedStopIds`, or either coordinate is `NULL`.
5. If fewer than 2 movable geocoded stops exist, skip matrix optimization and return `200 OK` with unchanged `stops` and `changed: false`.
6. Build an M by M duration matrix over the geocoded stops. Run nearest-neighbor greedy selection starting from the preceding anchor or first movable stop. Apply deterministic 2-opt swaps while keeping fixed slot positions immutable.
7. Re-interleave optimized geocoded stops into the non-fixed slots while leaving every fixed and un-geocoded stop at its original index.
8. When `cascadeTimes` is true, recompute sequential `start_time` values starting from the earliest existing `start_time` of slot `0`:
   - Advance `next_min = prev_start + prev_duration + round_up_minutes(leg_duration_s)`.
   - Never clamp overflowing trailing stops onto identical `23:59` (`1439`) values as `shift_hhmm_time` does at `crates/app/src/api/trips_itinerary.rs:279`.
   - If `next_min > 1439`, assign strictly increasing 1-minute tail slots up to `1439` when remaining stops fit cleanly. Otherwise, keep original `start_time` values on overflowing tail stops and set `timeCascadeOverflow: true` plus `overflowStopIds`.
9. Update `stops.position`, `stops.start_time`, `stops.version`, and `stops.updated_at` inside one PostgreSQL transaction. Touch `trips.updated_at`, and insert an `activity_log` row (`event_type = "stops:optimized"`).
10. Return `200 OK` with `orderedStopIds`, full `stops` DTOs via `stop_row_to_dto`, `totalDistanceM`, `totalDurationS`, `matrixSource`, `timeCascadeOverflow`, and `overflowStopIds`.
11. Client UI handlers in `trip_detail.html` and `trip_edit.html` sync `__stopsCtx.stops` from `response.stops`. Subsequent modal edits in `crates/app/templates/web/base.html:2742,2789,2878` then send the bumped `version`.

Cost and failure mode: In-memory nearest-neighbor plus 2-opt for up to 50 stops finishes in under 5 milliseconds. If an optional `expectedVersions` map fails concurrency checks in SQL, the transaction rolls back and returns `409 CONFLICT`.

### 3. RFC 5545 Calendar Export (`GET /api/trips/{id}/export.ics`)

Register `"/api/trips/{id}/export.ics"` in `crates/app/src/api/mod.rs` and handle it in `crates/app/src/api/trips.rs` alongside `handle_trip_poster` (`crates/app/src/api/trips.rs:4289`).

1. Authorize callers using the same rules as `handle_trip_poster`: authenticated trip member (`can_view_trip`), `trip.visibility == "public"`, or valid `?shareToken=<token>` matching either `trips.share_token_hash` or active `share_links` tokens.
2. Apply `redact_trip_for_share` (`crates/app/src/api/trips.rs:281-355`) for non-members when `hide_costs_in_share` or `hide_lodging_in_share` (or `share_links` per-link flags) is enabled. When lodging redaction applies, replace `SUMMARY` with `"Địa điểm lưu trú (đã ẩn chi tiết)"` and omit `GEO`, `LOCATION`, and private notes.
3. Resolve each day's calendar date: use `days.date` (`YYYY-MM-DD` from migration `0023`) if present, else compute `add_days_ymd(trip.start_date, day.position)` when `trip.start_date` is present.
4. Handle nullable `start_date` (`0002_core_domain.sql:56`): if `?anchorDate=YYYY-MM-DD` is provided, use it as the fallback base date for undated days. If neither `days.date`, `trip.start_date`, nor `anchorDate` yields any dated day, return `400 VALIDATION_ERROR` (`"Chuyến đi chưa có ngày khởi hành để xuất lịch .ics."`).
5. Add `chrono-tz = "0.10"` to `crates/app/Cargo.toml` (already locked at `0.10.4` in `Cargo.lock`). Parse `trip.timezone` into `chrono_tz::Tz` (defaulting to `chrono_tz::Asia::Ho_Chi_Minh`).
6. Convert each stop's `(resolved_date, start_time)` to UTC via `Tz::from_local_datetime` (`earliest()` on DST fold, shifted forward on spring gap). Add `duration_min`, and format `DTSTART` and `DTEND` as `YYYYMMDDTHHMMSSZ`.
7. Escape RFC 5545 text (`\`, `,`, `;`, newlines as `\n`) in `SUMMARY`, `DESCRIPTION`, and `LOCATION`.
8. Emit `BEGIN:VCALENDAR` (`VERSION:2.0`, `PRODID:-//TripTracker//Itinerary//VI`, `CALSCALE:GREGORIAN`, `METHOD:PUBLISH`) with one `VEVENT` per stop (`UID:{stop_id}@triptracker.local`, `DTSTAMP`, `DTSTART`, `DTEND`, `SUMMARY`, optional `LOCATION`, `GEO`, `DESCRIPTION`).
9. Join lines with `\r\n`. Fold any line over 75 UTF-8 octets at valid UTF-8 char boundaries using `\r\n ` (CRLF plus space).
10. Return `Content-Type: text/calendar; charset=utf-8` and `Content-Disposition: attachment; filename="trip-{slug}.ics"`.

Cost and failure mode: Pure in-memory string assembly takes under 2 milliseconds per trip. Folding by UTF-8 `char_indices()` prevents corrupting multi-byte Vietnamese diacritics across 75-octet splits.

### 4. Chunked Multi-Stop Google Maps Export URLs

Provide a shared builder `build_chunked_google_maps_urls(stops, hide_lodging)` in `services::routing.rs` and mirror it in `tt-maps.js`.

1. Extract ordered route points per day using `(lat, lng)` when present, or `place.map_query` or stop name otherwise. Omit redacted coordinates when `hide_lodging` hides a `luu-tru` stop.
2. When a day has 2 or more points, split the route into overlapping leg chunks. Each leg URL includes `origin`, up to 9 `waypoints`, and `destination`, with leg `k` ending at the start of leg `k + 1`.
3. Encode coordinates as `{lat:.5},{lng:.5}` or percent-encoded text queries in `https://www.google.com/maps/dir/?api=1&origin=...&destination=...&waypoints=...&travelmode={driving|walking}`.
4. Return `mapsExportLegs` (`{ legIndex, fromLabel, toLabel, stopCount, url }`) in the `optimize` response. Render day export buttons in `trip_detail.html` alongside `.ics` and `.csv` actions.

## Alternatives

- **`ical` / `ics` Cargo crates vs built-in RFC 5545 formatter**: Checking `Cargo.lock` with `grep` showed zero `ical` or `ics` crates installed. Writing a 90-line RFC 5545 serializer in Rust avoids new dependencies and enforces UTF-8 boundary-safe 75-octet folding.
- **Repeated OSRM `/route/v1` calls vs `/table/v1` plus local TSP/2-opt**: Reading `crates/app/src/api/catalog.rs:4032-4234` showed `fetch_osrm_leg` queries one pair per HTTP request. Using one `/table/v1` request plus local 2-opt avoids N by N network round-trips and keeps optimization under 2 seconds.
- **OSRM `/trip/v1` vs local nearest-neighbor plus 2-opt**: OSRM `/trip/v1` does not lock arbitrary intermediate `lockedStopIds` or keep un-geocoded stops in fixed positions. Local optimization on the matrix supports arbitrary anchor pins and works completely offline via Haversine fallback.

## Failure and Edge Cases

- **OSRM offline or rate-limited (`R3`, `R4`)**: Non-terminating fallback. If `/table/v1` times out (`> 2s`) or returns HTTP 429/5xx, `services::routing` fills missing distances with Haversine (`build_fallback_leg`) and returns `200 OK` with `matrixSource: "fallback"`.
- **Day with 0, 1, or all un-geocoded stops (`R5`, `R6`)**: Non-terminating no-op. Return `200 OK` with `changed: false` and the unchanged `stops` array.
- **Overflowing day schedule past `23:59` (`R7`)**: Non-terminating warning. `cascadeTimes` never collapses multiple stops onto `23:59`, sets `timeCascadeOverflow: true`, and lists affected IDs in `overflowStopIds`.
- **Concurrent stop edit during optimize (`R8`)**: Return `409 CONFLICT` if optional stop versions mismatch. Otherwise, increment `version` atomically in SQL so stale client editors detect conflicts cleanly.
- **Multi-byte Vietnamese text in `.ics` folding (`R9`)**: Lines with diacritics (`Đà Lạt`, `Ăn uống`) must split before byte offset 75 at char boundaries. Never split inside a UTF-8 sequence.
- **Non-member share access with `hide_lodging_in_share = true` (`R10`)**: Lodging stops (`luu-tru`) strip coordinates, `GEO`, `LOCATION`, and names in both `.ics` and `mapsExportLegs`.
- **Nullable `trips.start_date` and `days.date` (`R11`)**: Dated `days.date` rows still export even when `trips.start_date` is `NULL`. When zero days resolve to a calendar date and no `anchorDate` query parameter is passed, return `400 VALIDATION_ERROR`.
- **DST transitions (`R9`)**: Using `chrono_tz::Tz::from_local_datetime` handles ambiguous or nonexistent local wall times cleanly without panicking (`unwrap()`).
- **Large day with 25 stops (`R12`)**: Google Maps chunks split into 3 overlapping URLs with at most 9 waypoints per leg. Every stop remains reachable.

## Open Questions

- Should `GET /api/trips/{id}/export.ics` require authentication when `?shareToken=` is passed, or allow anonymous calendar subscriptions from Google Calendar and Apple Calendar? (owner: backend-engineer)
- When `optimize` hits `timeCascadeOverflow`, should the UI show a warning toast alone or prompt users to move overflowing stops to the next day? (owner: product-owner)

## Claims / Sources

| Claim | Source |
|-------|--------|
| OSRM leg fetching, `route_legs` caching, and Haversine fallback live inline in `catalog.rs` | `crates/app/src/api/catalog.rs:3990-4237` |
| `route_legs` has unique index `(profile, from_lat, from_lng, to_lat, to_lng)` | `crates/tt-db/assets/migrations/0009_trip_map_route_legs.sql:8-22` |
| `shift_hhmm_time` clamps overflowing times to `23 * 60 + 59` (`23:59`) | `crates/app/src/api/trips_itinerary.rs:269-281` |
| Client `__stopsCtx` tracks per-stop `version` for optimistic PATCH locking | `crates/app/templates/web/base.html:2404,2742,2789,2878` |
| `chrono-tz` `0.10.4` is locked in `Cargo.lock` with zero `ical` or `ics` crates | `Cargo.lock` check via `grep` (`exit_code: 0`) |
| `trips.start_date` is nullable and `days.date` is nullable `text` | `crates/tt-db/assets/migrations/0002_core_domain.sql:56` and `0023_trip_edit_ux_enhancements.sql:4` |
| `redact_trip_for_share` redacts `luu-tru` lodging fields when `hide_lodging_in_share` is true | `crates/app/src/api/trips.rs:281-355` |
| Shared `services/routing.rs` extraction follows Option C modular service architecture | [ADR-001](../hybrid-internal-services/2026-12-09_133453_ADR-001_hybrid-internal-services-and-modular-assets.md#decision) |
