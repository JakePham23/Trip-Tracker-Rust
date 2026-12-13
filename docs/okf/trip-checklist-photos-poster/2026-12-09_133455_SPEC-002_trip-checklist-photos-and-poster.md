---
okf: 1
type: spec
id: SPEC-002
title: Trip Checklist, Photos, and Poster SVG
description: Wire checklist, photo gallery/upload, and poster widgets while fixing pure-Rust image thumbnails, AVIF checks, poster auth order, SVG CSP, and VND display.
status: draft
created: 2026-12-09
generated:
  by: antigravity/okf-architect-writer
  effort: high
  at: 2026-12-09T06:34:55Z
evidence:
  - tool: Read
    command: crates/app/src/api/trips_extras.rs (lines 40-150, 1500-2990, 2985-3120), crates/app/src/api/trips.rs (lines 4110-4475), crates/tt-db/assets/migrations/0007_photos_media.sql (lines 1-25), crates/tt-db/assets/migrations/0006_expenses_checklists.sql (lines 33-52), crates/app/Cargo.toml (lines 1-45)
    purpose: Inspect checklist, photo upload, media serving, poster SVG rendering, and image crate absence.
  - tool: Bash
    command: grep -rn "checklist\|photos\|poster" crates/app/templates/web/
    exit_code: 0
    purpose: Confirm checklist, photo gallery, and poster UI controls are missing from templates.
refs: [ADR-001]
---

# Trip Checklist, Photos, and Poster SVG

## Problem

Trip detail and share views do not expose packing checklists, photo albums, or SVG trip posters. `crates/app/src/api/trips_extras.rs:1753-2364` and `2614-3119` already implement checklist and photo endpoints, and `crates/app/src/api/trips.rs:4289-4472` implements `GET /api/trips/{id}/poster`. No frontend widget binds any of those routes.

Four backend defects also prevent safe production use:

1. `handle_photos_upload` (`crates/app/src/api/trips_extras.rs:2836-2854`) writes the raw uploaded file directly to `thumb_path` and inserts hardcoded `width = 1200`, `height = 900`, and `thumb_size_bytes = size_bytes`.
2. `detect_image_magic_mime` (`crates/app/src/api/trips_extras.rs:2431-2433`) accepts any `ftyp` header as `image/avif` without verifying AVIF brands or extracting positive dimensions required by `crates/tt-db/assets/migrations/0007_photos_media.sql:13-16`.
3. `handle_trip_poster` (`crates/app/src/api/trips.rs:4296-4299`) calls `require_auth` before evaluating public visibility or `shareToken` (`4407-4416`), blocking anonymous visitors from public and shared posters.
4. `handle_trip_poster` calls `apply_security_headers(resp.headers_mut(), false)` (`crates/app/src/api/trips.rs:4454`), applying HTML `script-src 'unsafe-inline'` CSP instead of `default-src 'none'; sandbox`. Also, `render_trip_poster_svg` (`crates/app/src/api/trips.rs:4265`) prints unformatted raw numbers (`{total_cost} đ`).

## Requirements

- R1: `trip_detail.html` must mount a packing checklist widget (`crates/app/assets/js/widgets/trip-checklist.js`) wired to `/api/trips/{id}/checklist*` and `/template`.
- R2: `trip-checklist.js` must allow owners and editors to edit all items while viewers toggle only self-assigned items.
- R3: `trip_detail.html` must mount a photo gallery and upload widget (`crates/app/assets/js/widgets/trip-photos.js`) wired to `/api/trips/{id}/photos*` and `/api/media/{photoId}`.
- R4: `crates/app/src/services/media.rs` must decode supported images using the pure-Rust `image` crate with `image::Limits` bounds against decompression bombs.
- R5: `handle_photos_upload` must record real positive `width` and `height` and write a resized thumbnail with real `thumb_size_bytes` (`> 0`).
- R6: `services/media.rs` must validate `image/avif` containers safely without C dependencies while satisfying `0007_photos_media.sql` positive-integer constraints.
- R7: Trip detail, public, and share pages must show poster format (`story`, `square`), theme, preview, and SVG download controls.
- R8: `handle_trip_poster` must check auth optionally, authorize public or `shareToken` requests, set `default-src 'none'; sandbox` CSP, and format VND.

## Design

This specification follows the internal `services/media.rs` and widget architecture in [ADR-001](../hybrid-internal-services/2026-12-09_133453_ADR-001_hybrid-internal-services-and-modular-assets.md#decision).

1. **Checklist Widget (`crates/app/assets/js/widgets/trip-checklist.js`)**:
   - Mount inside `trip_detail.html` for trip members (`is_member`), fetching `GET /api/trips/{id}/checklist`.
   - Render items grouped or tagged by category (`trang-phuc`, `giay-to`, `y-te`, `thiet-bi`, `do-chung`, `binh-minh`), assignee (`assignedToDisplayName`), and checked status.
   - Surface the backend `sunriseHint` banner (`hasSunriseStop`, `triggerStopNames`, `suggestions`) when early-morning stops exist, offering one-click `POST /api/trips/{id}/checklist/template` for `bien`, `nui`, `phuot`, or `sunrise`.
   - Allow `owner` and `editor` to create, edit, assign, check, and delete items (`POST`, `PATCH`, `DELETE`). Allow `viewer` to toggle `checked` only when `item.assignedToUserId === currentUserId`, matching `trips_extras.rs:2007-2017`.
2. **Pure-Rust Media Service (`crates/app/src/services/media.rs`) and Photo Fixes**:
   - Add pure-Rust `image` to `crates/app/Cargo.toml` with `default-features = false` and pure-Rust features `jpeg`, `png`, `webp`, and `gif` only (zero C toolchains or OS binaries).
   - Define bounded `image::Limits` (`max_image_width: 8192`, `max_image_height: 8192`, `max_alloc: 67_108_864`) before decoding uploaded buffers in `services/media.rs`.
   - For JPEG, PNG, WebP, and GIF uploads, decode dimensions and resize thumbnails to at most `480px` on the longest edge. Preserve the aspect ratio and encode thumbnail bytes matching the stored MIME type (`Content-Type` aligns with `X-Content-Type-Options: nosniff`).
   - For `image/avif`, verify that `ftyp` brands include `avif` or `avis` (rejecting non-image `mp4` or `mov` streams). Parse ISOBMFF `ispe` box dimensions within `8192 x 8192` (`width > 0` and `height > 0`).
   - If `ispe` dimensions are valid and size is within `10 MB`, persist real `width`, `height`, `size_bytes`, and bounded `thumb_bytes` (`> 0`). That satisfies `0007_photos_media.sql` `CHECK` constraints without native `libavif`, while corrupt `ftyp` files fail with `400 VALIDATION_ERROR`.
   - Replace hardcoded `1200, 900` and duplicate `file_buf` writes at `trips_extras.rs:2836-2854` with `services::media::process_upload`.
3. **Photo Widget (`crates/app/assets/js/widgets/trip-photos.js`)**:
   - Render gallery thumbnails using `photo.signedThumbUrl` or `photo.thumbUrl` (`/api/media/{photoId}?variant=thumb`) and lightbox previews using `fullUrl`, plus `dailyUploadLimit` (`30`) and `remainingToday` quota indicators.
   - Upload photos using `FormData` (`file`, optional `caption` up to 240 chars, optional `stopId`) via `ttApi` (`credentials: 'same-origin'`). Omit manual `Content-Type` headers so the browser sets the multipart boundary.
   - Render Delete buttons on all photos for `owner`, and only on self-uploaded photos (`photo.uploadedBy === currentUserId`) for `editor`, matching `trips_extras.rs:2945-2951`.
4. **Poster SVG Fixes (`crates/app/src/api/trips.rs:4262-4472`) and Controls**:
   - Replace `require_auth` at `trips.rs:4296` with `let user = authenticate_request(&state, &headers).await;`.
   - Load the trip (`404` if missing), then evaluate membership (`user` present and `can_view_trip`), `shareToken` hash verification (`trips.rs:4408-4414`), and `trip.visibility == "public"`. Return `401 UNAUTHORIZED` when unauthenticated and neither public nor valid `shareToken`, or `403 FORBIDDEN` when authenticated without access.
   - Format `total_cost` in `render_trip_poster_svg` (`trips.rs:4265`) with Vietnamese dot separators (`shared::format_vnd` style, e.g. `1.500.000 ₫`) when `hide_costs` is false.
   - Replace `apply_security_headers(resp.headers_mut(), false)` (`trips.rs:4454`) with standalone SVG headers matching `handle_media_get`: `Content-Security-Policy: default-src 'none'; sandbox`, `X-Content-Type-Options: nosniff`, and `Referrer-Policy: no-referrer`.
   - Wire poster format/theme selector controls on `trip_detail.html`, `trip_public_detail.html`, and `share_trip.html` (passing `?shareToken=...` on share pages) for previewing and downloading the SVG.

## Alternatives

- Spawn ImageMagick (`convert`) or `ffmpeg` subprocesses for thumbnailing and AVIF decoding: rejected because [ADR-001](../hybrid-internal-services/2026-12-09_133453_ADR-001_hybrid-internal-services-and-modular-assets.md#decision) forbids adding external OS binaries to `Dockerfile`.
- Reject all `image/avif` uploads unconditionally: rejected as a breaking change because `detect_image_magic_mime` (`trips_extras.rs:2431-2433`) already documents AVIF support and mobile browsers upload AVIF photos.

## Failure and Edge Cases

- Oversized upload or empty file (`R3`, `R4`): `handle_photos_upload` returns `413 PAYLOAD_TOO_LARGE` above `10 MB` and `400 VALIDATION_ERROR` on empty buffers (`trips_extras.rs:2711-2745`).
- Decompression bomb with small compressed file and huge header dimensions (`R4`): `image::Limits` aborts decoding before memory allocation and returns `400 VALIDATION_ERROR`.
- Malformed `ftyp` video file disguised as AVIF (`R6`): `services/media.rs` checks `avif`/`avis` brands and positive `ispe` box dimensions, returning `400 VALIDATION_ERROR` before DB insert.
- Daily upload quota exceeded (`R3`): `count_user_uploads_24h >= 30` returns `429 RATE_LIMITED` (`trips_extras.rs:2788-2800`).
- Editor deleting another member's photo (`R3`): `handle_photos_delete` returns `403 FORBIDDEN` (`trips_extras.rs:2945-2951`).
- Viewer modifying checklist title, category, or unassigned item (`R2`): `handle_checklist_update` returns `403 FORBIDDEN` (`trips_extras.rs:2007-2017`).
- Private trip poster requested with invalid or missing `shareToken` (`R8`): `handle_trip_poster` returns `401 UNAUTHORIZED` if anonymous or `403 FORBIDDEN` if signed in without access.
- Public or share poster with `hide_costs_in_share = true` (`R8`): `redact_trip_for_share` strips stop costs and omits the VND sum from `stats_line` (`trips.rs:4262-4263, 4446-4449`).

## Acceptance Criteria

- AC1: An editor adds items, applies `bien`, and sees `sunriseHint` suggestions when an early stop exists.
- AC2: A viewer checks or unchecks an item assigned to themselves, while edit/delete actions and unassigned items stay disabled.
- AC3: Uploading JPEG, PNG, WebP, or GIF stores real dimensions and resized `thumb_size_bytes` (`> 0`), and `variant=thumb` serves it.
- AC4: Uploading a decompression bomb or an `.mp4` `ftyp` file returns `400 VALIDATION_ERROR` without disk or DB writes.
- AC5: Uploading a valid AVIF image extracts positive ISOBMFF `ispe` dimensions and passes `0007_photos_media.sql` `CHECK` constraints without C libraries.
- AC6: An anonymous poster request on a public or shared trip returns `200 OK`, `default-src 'none'; sandbox` CSP, and formatted VND.
- AC7: Requesting `GET /api/trips/{id}/poster` for a private trip without auth returns `401 UNAUTHORIZED`.

## Negative Scope

- Do not alter `crates/tt-db/assets/migrations/0007_photos_media.sql` or `0006_expenses_checklists.sql`.
- Do not add `libavif`, `dav1d`, ImageMagick, or Chromium to `Cargo.toml` or `Dockerfile`.
- Do not add server-side PNG/PDF rasterization of posters unless requested in a later wave.
- Do not bypass `assert_verified_user`, rate limits, or `check_csrf` on checklist and photo mutations.

## Real Runtime E2E Verification

1. Run `cargo test -p run-original-web` covering `services::media` limits, thumbnails, AVIF `ispe`, poster auth order, SVG CSP, and VND format.
2. Start the real server (`cargo run --bin run-original-web -- serve-web`) and upload real PNG, WebP, and AVIF images plus a crafted oversized-header bomb via `POST /api/trips/{id}/photos`.
3. Fetch `GET /api/media/{photoId}?variant=thumb` and verify resized image bytes and `Content-Type`.
4. Fetch `GET /api/trips/{id}/poster` on public, shared, and private trips and check status codes, CSP header, and VND text.
5. Verify checklist, photo gallery, and poster preview/download flows in Playwright with zero `5xx` responses and zero console errors.

## Open Questions

- None. All schema constraints and API signatures are verified in the codebase.

## Claims / Sources

| Claim | Source |
|-------|--------|
| `handle_photos_upload` writes raw `file_buf` as thumbnail with hardcoded `1200, 900` | `crates/app/src/api/trips_extras.rs:2836-2854` |
| `0007_photos_media.sql` enforces `width > 0`, `height > 0`, `thumb_size_bytes > 0` | `crates/tt-db/assets/migrations/0007_photos_media.sql:13-16` |
| `detect_image_magic_mime` maps any `ftyp` header to `image/avif` | `crates/app/src/api/trips_extras.rs:2431-2433` |
| `handle_media_get` sets `default-src 'none'; sandbox` CSP and `nosniff` | `crates/app/src/api/trips_extras.rs:3102-3114` |
| `handle_trip_poster` calls `require_auth` before public/share checks | `crates/app/src/api/trips.rs:4296-4417` |
| `handle_trip_poster` applies HTML CSP and prints raw `{total_cost} đ` | `crates/app/src/api/trips.rs:4265,4454` |
| Checklist viewer check-only rule restricts updates to self-assigned items | `crates/app/src/api/trips_extras.rs:2007-2017` |
| Editor photo deletion is restricted to self-uploaded photos | `crates/app/src/api/trips_extras.rs:2945-2951` |
| `crates/app/Cargo.toml` currently lacks the `image` crate | `crates/app/Cargo.toml:13-45` |
