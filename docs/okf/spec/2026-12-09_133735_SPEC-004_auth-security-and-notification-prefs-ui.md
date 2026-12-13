---
okf: 1
type: spec
id: SPEC-004
title: Authentication, Security, and Notification Preferences UI
description: Wire Google OAuth login, local 2FA QR and OTP enablement, account deletion, and unified notification preferences UI.
status: draft
created: 2026-12-09
generated:
  by: antigravity/okf-architect-writer
  effort: high
  at: 2026-12-09T06:37:35Z
evidence:
  - tool: Read
    command: crates/app/src/http/mod.rs (lines 1-250), crates/app/src/ui/web.rs (lines 578-590, 3551-3740), crates/app/src/api/auth.rs (lines 247-258, 1061-1095, 2306-2532, 2669-2815)
    purpose: Verify CSP directives, login template context, Google OAuth flow, and 2FA payload fields.
  - tool: Read
    command: crates/app/src/api/account.rs (lines 1-100, 1380-1763), crates/app/src/api/ops.rs (lines 1478-1627), crates/app/src/worker/mod.rs (lines 189-305)
    purpose: Verify account deletion validation, cookie cleanup, and quiet-hours default drift.
  - tool: Read
    command: crates/app/templates/web/auth_login.html, crates/app/templates/web/settings_security.html, crates/app/templates/web/settings_notifications.html
    purpose: Audit missing UI controls and field mismatches in Askama web templates.
refs:
  - ADR-001
---

# Authentication, Security, and Notification Preferences UI

## Problem

Three account and settings templates omit existing backend workflows or read mismatched JSON fields. Users cannot sign in with Google, complete 2FA activation, delete accounts, or edit reminder preferences from the browser.

1. `crates/app/templates/web/auth_login.html:1-106` shows no Google OAuth button. `login_handler` (`crates/app/src/ui/web.rs:3551-3563`) omits `features.googleOAuth` (`crates/app/src/api/auth.rs:247-258,1063-1070`) and drops `oauth_error` and `message` query parameters sent by `handle_google_callback` (`crates/app/src/api/auth.rs:2748-2773`).
2. `crates/app/templates/web/settings_security.html:40` reads `res.secret`, but `handle_2fa_setup` (`crates/app/src/api/auth.rs:2326-2330`) returns `secretBase32` and `otpauthUri`. The page also omits QR rendering, the OTP form for `POST /api/auth/2fa/enable`, recovery codes display (`crates/app/src/api/auth.rs:2436-2442`), and account deletion controls (`crates/app/src/api/account.rs:1401-1498`).
3. `handle_account_delete` (`crates/app/src/api/account.rs:1756-1760`) clears the legacy `tt_session` cookie instead of `__Host-trip_session` or `trip_session` (`crates/app/src/api/auth.rs:42-43,269-275`).
4. `crates/app/templates/web/settings_notifications.html:1-36` renders notifications only and omits controls for `GET` and `PATCH /api/notifications/preferences`. Meanwhile, `default_reminder_settings` (`crates/app/src/api/ops.rs:1488-1490`) sets `quietHoursEnabled` to `true` (`22:00` to `06:00`), whereas `ReminderSettings::default` (`crates/app/src/worker/mod.rs:209-211`) sets `quiet_hours_enabled` to `false` (`22:00` to `07:00`).

## Requirements

- R1: `login_handler` must check `GOOGLE_CLIENT_ID` and `GOOGLE_CLIENT_SECRET` and pass `google_oauth_enabled` to `AuthLoginTemplate`.
- R2: `auth_login.html` must render `<a href="/api/auth/google">` only when `google_oauth_enabled` is true.
- R3: `auth_login.html` must preserve a sanitized relative `next` path on the Google link and avoid cross-origin form submission.
- R4: `login_handler` must map known `oauth_error` codes and sanitize plain-text `message` parameters to at most 200 characters.
- R5: `settings_security.html` must read `res.secretBase32` and `res.otpauthUri` from `POST /api/auth/2fa/setup`.
- R6: `settings_security.html` must render a local QR code from `otpauthUri` without calling external image or script URLs.
- R7: `settings_security.html` must submit `secretBase32` and a 6-digit `code` to `POST /api/auth/2fa/enable`.
- R8: `settings_security.html` must render all eight `recoveryCodes` values once after `POST /api/auth/2fa/enable` returns `200 OK`.
- R9: `settings_security.html` must render a deletion form with `publishedPostsAction`, `confirmPhrase`, and optional `password` inputs.
- R10: The client deletion script must validate `publishedPostsAction` and exact ASCII `XOA TAI KHOAN` before calling `POST /api/account/delete`.
- R11: `handle_account_delete` must clear `__Host-trip_session` or `trip_session` alongside `tt_session`.
- R12: `settings_notifications.html` must load and save reminder preferences via `GET` and `PATCH /api/notifications/preferences`.
- R13: `handle_notifications_prefs_patch` must validate field types and ranges before storing settings in `user_reminder_preferences`.
- R14: `crates/app/src/api/ops.rs` and `crates/app/src/worker/mod.rs` must share one `ReminderSettings` default with `quiet_hours_enabled` set to `true`.

## Design

This specification implements Wave 1 auth and settings templates under the modular structure defined in [ADR-001](../hybrid-internal-services/2026-12-09_133453_ADR-001_hybrid-internal-services-and-modular-assets.md#decision).

1. **Google OAuth link and flash banner (`crates/app/src/ui/web/`, `auth_login.html`)**:
   - Extend `AuthLoginTemplate` (`crates/app/src/ui/web.rs:578-583`) with `google_oauth_enabled: bool`, `next_path: String`, `oauth_error_code: String`, and `oauth_flash_message: String`.
   - Share the credential check between `handle_me` (`crates/app/src/api/auth.rs:247-258`) and `login_handler` so UI visibility matches `features.googleOAuth`.
   - Render `<a class="tt-btn tt-btn-outline" href="/api/auth/google">` inside `auth_login.html` when `google_oauth_enabled` is true, appending URL-encoded `next` when `next_path` starts with `/` and not `//`. Using `<a href>` respects `form-action 'self'` in `crates/app/src/http/mod.rs:47`, because `handle_google_start` (`crates/app/src/api/auth.rs:2705`) redirects to Google via `307 Temporary Redirect`.
   - In `login_handler`, check `oauth_error` against an allowlist (`OAUTH_NOT_CONFIGURED`, `OAUTH_STATE_MISMATCH`, `OAUTH_FAILED`, `OAUTH_UNVERIFIED_LINK_BLOCKED`) and map each code to a fixed Vietnamese message. If `message` accompanies a known code, truncate it to 200 characters and strip control bytes. Render it through Askama escaping inside `#login-error`. Ignore `message` when `oauth_error` is absent or unrecognized so crafted links cannot inject phishing banners.

2. **Local 2FA QR, OTP enablement, and recovery codes (`settings_security.html`, `crates/app/assets/`)**:
   - Vendor a compact MIT-licensed pure-JS QR matrix encoder under `crates/app/assets/vendor/qrcode.min.js` and embed it via `include_bytes!` per [ADR-001](../hybrid-internal-services/2026-12-09_133453_ADR-001_hybrid-internal-services-and-modular-assets.md#decision).
   - When the user clicks the 2FA setup button, call `POST /api/auth/2fa/setup` and store `res.secretBase32` in module memory. Render `res.secretBase32` in a copyable element. Draw `res.otpauthUri` into an inline `<svg>` or `<canvas>` without network calls. This keeps TOTP secrets off third-party servers and satisfies `img-src 'self' data: blob: https:` and `connect-src 'self'` (`crates/app/src/http/mod.rs:47`).
   - Show an OTP form (`inputmode="numeric"`, `pattern="[0-9]{6}"`, `maxlength="6"`) inside `#twofa-box` that sends `{ secretBase32, code }` to `POST /api/auth/2fa/enable`.
   - On `200 OK`, replace the OTP form with the eight `res.recoveryCodes` strings and a copy button. Warn the user to store the codes before dismissing or reloading.
   - Update `disable2fa()` (`crates/app/templates/web/settings_security.html:45-53`) to use an inline form or modal instead of browser `prompt()`.

3. **Account deletion UI and cookie cleanup (`settings_security.html`, `crates/app/src/api/account.rs`)**:
   - Add a danger-zone card in `settings_security.html` with radio inputs for `publishedPostsAction` (`"anonymize"` default or `"delete"`). Include a required `confirmPhrase` input and an optional `password` field for passwordless OAuth users (`crates/app/src/api/account.rs:1462-1498`).
   - Validate in the browser that `confirmPhrase.trim().toUpperCase()` equals `"XOA TAI KHOAN"` (`DELETE_ACCOUNT_CONFIRM_PHRASE` at `crates/app/src/api/account.rs:24,1420`) before calling `POST /api/account/delete`.
   - On `200 OK`, purge private client caches via `ttPurgePrivateCaches()` and navigate to `/`.
   - Update `handle_account_delete` (`crates/app/src/api/account.rs:1756-1760`) to reuse `build_clear_session_set_cookie` from `crates/app/src/api/auth.rs:301-314` so it clears `__Host-trip_session` in HTTPS production or `trip_session` in development, plus `tt_session` for legacy cleanup.

4. **Unified notification preferences UI and defaults (`crates/app/src/shared.rs`, `ops.rs`, `worker/mod.rs`, `settings_notifications.html`)**:
   - Define `ReminderPreferences` in `crates/app/src/shared.rs` (alongside `notifications-rs` wrappers per [ADR-001](../hybrid-internal-services/2026-12-09_133453_ADR-001_hybrid-internal-services-and-modular-assets.md#decision)) with defaults `enabled = true`, `before_stop_enabled = true`, `before_stop_minutes = 30`, `departure_enabled = true`, `quiet_hours_enabled = true`, `quiet_hours_start = "22:00"`, `quiet_hours_end = "06:00"`, `allow_early_sunrise_in_quiet_hours = true`, `max_per_day = 4`, and `muted_trip_ids = []`.
   - Replace `default_reminder_settings` (`crates/app/src/api/ops.rs:1478-1494`) and `ReminderSettings::default` (`crates/app/src/worker/mod.rs:202-216`) with that shared struct. Both the API and `worker` then honor `quiet_hours_enabled = true` and `22:00` to `06:00`.
   - Add strict JSON validation inside `handle_notifications_prefs_patch` (`crates/app/src/api/ops.rs:1597-1604`). Enforce booleans on toggles, `5..=180` on `beforeStopMinutes`, `1..=20` on `maxPerDay`, `HH:MM` on quiet hours, and up to 100 strings on `mutedTripIds`. Reject bad input with `400 VALIDATION_ERROR`.
   - Add a preference card in `settings_notifications.html` backed by a widget script under `crates/app/assets/js/widgets/`. Load defaults from `GET /api/notifications/preferences`, render toggles, inputs, and Web Push test controls, and save via `PATCH /api/notifications/preferences`.

## Alternatives

- **Generate QR SVG inside `handle_2fa_setup` on the server**: Adding a pure-Rust `qrcode` crate lets `POST /api/auth/2fa/setup` return an `svg` string directly. We keep QR rendering client-side with a vendored JS encoder so `POST /api/auth/2fa/setup` preserves its existing JSON contract (`secretBase32`, `otpauthUri`) without adding a new Rust dependency. Inspection of `Cargo.lock` (`grep` on `Cargo.lock`) confirmed no QR crate exists in the workspace lockfile.
- **Standardize quiet-hours default to `false` instead of `true`**: Changing `ops.rs:1488` to `false` would match `worker/mod.rs:209`. We standardize on `true` (`22:00` to `06:00`) because `GET /api/notifications/preferences` already advertises `true`. Overnight quiet hours protect new users from 23:00 alerts while keeping `allowEarlySunriseInQuietHours: true`.

## Failure and Edge Cases

- **Unrecognized `?message=` on `/login` (`R4`)**: If an attacker links to `/login?message=Session+expired+call+555`, `login_handler` drops `message` unless `oauth_error` matches the allowlist, preventing UI spoofing.
- **Passwordless OAuth user deletes account (`R9`, `R10`)**: When `users.password_hash` is `NULL`, `handle_account_delete` (`crates/app/src/api/account.rs:1462-1498`) accepts an omitted or `null` `password`. The deletion form leaves `password` optional so OAuth users pass browser validation. Password-based users receive `401 INVALID_CREDENTIALS` from the server if they omit `password`.
- **User dismisses page before saving recovery codes (`R8`)**: Calling `window.location.reload()` immediately after `POST /api/auth/2fa/enable` destroys the one-time `recoveryCodes` list (`crates/app/src/api/auth.rs:2412-2441`). The UI keeps the codes displayed and updates the status badge via DOM until the user explicitly confirms or navigates away.
- **Invalid time string in `PATCH /api/notifications/preferences` (`R13`)**: Currently `ops.rs:1599-1603` copies any JSON value whose key exists in `default_reminder_settings`. Without validation, a string such as `"25:99"` persists to Postgres and causes `parse_hhmm_minutes` (`crates/app/src/worker/mod.rs:218-228`) to silently ignore the setting. Schema validation returns `400 VALIDATION_ERROR` before `INSERT ... ON CONFLICT`.
- **Legacy users with default rows (`R14`)**: Any existing row in `user_reminder_preferences` overrides the defaults via `parse_reminder_settings`. Only users without stored overrides switch from `quiet_hours_enabled: false` to `true`.

## Open Questions

- Which small MIT or ISC pure-JS QR matrix encoder should Wave 1 vendor into `crates/app/assets/vendor/qrcode.min.js`? (owner: frontend security maintainers)
- Should `handle_account_delete` (`crates/app/src/api/account.rs:1756`) also emit `Clear-Site-Data: "cache"` alongside clearing `__Host-trip_session`? (owner: security maintainers)

## Claims / Sources

| Claim | Source |
|-------|--------|
| `http/mod.rs` enforces `form-action 'self'` and `img-src 'self' data: blob: https:` | `crates/app/src/http/mod.rs:47` |
| `login_handler` ignores `features.googleOAuth` and query params | `crates/app/src/ui/web.rs:578-583,3551-3563` |
| `handle_google_callback` redirects errors to `/login?oauth_error=...&message=...` | `crates/app/src/api/auth.rs:2748-2773` |
| `handle_2fa_setup` returns `secretBase32` and `otpauthUri` | `crates/app/src/api/auth.rs:2326-2330` |
| `settings_security.html` reads `res.secret` and lacks OTP/delete forms | `crates/app/templates/web/settings_security.html:23-44` |
| `handle_account_delete` requires `publishedPostsAction` and `"XOA TAI KHOAN"` | `crates/app/src/api/account.rs:24,1401-1420` |
| `handle_account_delete` clears `tt_session` instead of `__Host-trip_session` | `crates/app/src/api/account.rs:1756-1760` and `crates/app/src/api/auth.rs:42-43` |
| `ops.rs` and `worker/mod.rs` disagree on `quiet_hours_enabled` and `quiet_hours_end` | `crates/app/src/api/ops.rs:1488-1490` and `crates/app/src/worker/mod.rs:209-211` |
| `Cargo.lock` contains no QR generation crate | `grep -E` on `Cargo.lock` |
