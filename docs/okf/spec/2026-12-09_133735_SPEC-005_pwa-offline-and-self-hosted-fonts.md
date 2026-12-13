---
okf: 1
type: spec
id: SPEC-005
title: PWA Offline Shell, Cache Safety, and Self-Hosted Fonts
description: Rewrite public/sw.js around /assets-manifest.json with logout cache purging and self-host Be Vietnam Pro WOFF2 fonts.
status: draft
created: 2026-12-09
generated:
  by: antigravity/okf-architect-writer
  effort: high
  at: 2026-12-09T06:37:35Z
evidence:
  - tool: Read
    command: public/sw.js (lines 1-171), crates/app/src/ui/web.rs (lines 3948-4097), crates/app/templates/web/base.html (lines 1-30), crates/app/templates/web/me.html (lines 42-51)
    purpose: Inspect service worker Next.js paths, static asset handlers, external font links, and client logout behavior.
  - tool: Read
    command: crates/app/src/http/mod.rs (lines 43-60), crates/app/src/api/auth.rs (lines 1788-1806), crates/app/src/api/trips_extras.rs (lines 2375-2395, 2591-2597, 3005-3119)
    purpose: Verify CSP directives, logout cookie response, and 1-hour signed media URL expiration.
  - tool: run_command
    command: grep -rnE "serviceWorker|vendor" crates/app/src/ crates/app/templates/
    exit_code: 0
    purpose: Confirm no template registers /sw.js and list embedded vendor routes.
refs:
  - ADR-001
---

# PWA Offline Shell, Cache Safety, and Self-Hosted Fonts

## Problem

Trip-Tracker ships a legacy Next.js service worker and external Google Fonts links that conflict with the pure-Rust binary and strict Content Security Policy.

1. `public/sw.js:7-13,60-61` checks `/_next/static/` and `/_next/webpack-hmr`, which do not exist in `serve-web`. Its `PRECACHE_URLS` list (`public/sw.js:15-23`) omits `/vendor/leaflet/*`, `/vendor/gsap/*`, `/vendor/tt3d/*`, `/assets/css/*`, `/assets/js/tt-core.js`, and `/assets/fonts/*`.
2. No template or script registers `/sw.js`, and `crates/app/src/ui/web.rs:4095` serves `/sw.js` via `ServeFile` without `Cache-Control: no-cache`, so browsers can pin stale worker scripts.
3. `public/sw.js:89-103` caches every `navigate` HTML response and `/api/trips*` payload into `RUNTIME_CACHE` regardless of authentication state. Furthermore, `POST /api/auth/logout` (`crates/app/src/api/auth.rs:1788-1806`, `crates/app/templates/web/me.html:44-49`) never purges cached pages or API payloads, risking cross-user leakage on shared devices.
4. `hydrate_photos` (`crates/app/src/api/trips_extras.rs:2593-2594`) appends a 3,600-second `exp` signature to `/api/media/{id}` URLs (`trips_extras.rs:2375-2394`), so naive URL caching creates orphaned keys and offline `403` errors after expiration.
5. `crates/app/templates/web/base.html:12-14` requests `https://fonts.googleapis.com` and `https://fonts.gstatic.com`, violating `style-src 'self' 'unsafe-inline'` and `font-src 'self' data:` in `crates/app/src/http/mod.rs:47`.

## Requirements

- R1: `serve-web` must expose `GET /assets-manifest.json` listing every embedded vendor, CSS, JS, font, and PWA icon URL.
- R2: `GET /assets-manifest.json` must emit a deterministic version hash derived from embedded asset bytes.
- R3: `public/sw.js` must remove all `/_next/` rules and precache URLs from `/assets-manifest.json` during `install`.
- R4: `serve-web` must serve `/sw.js` with `Cache-Control: no-cache` and `apply_security_headers`.
- R5: `tt-core.js` or `base.html` must register `/sw.js` once when `navigator.serviceWorker` and `window.isSecureContext` are true.
- R6: `public/sw.js` must separate `PUBLIC_RUNTIME_CACHE` from `PRIVATE_RUNTIME_CACHE` and never cache responses containing `Cache-Control: no-store`.
- R7: `serve-web` must emit `Cache-Control: private, no-store` on authenticated HTML pages and private trip API responses.
- R8: `POST /api/auth/logout` must emit `Clear-Site-Data: "cache"`, and client logout must purge `PRIVATE_RUNTIME_CACHE`.
- R9: `public/sw.js` must inspect the `exp` query parameter on `/api/media/*` URLs and evict expired entries before serving.
- R10: `public/sw.js` must never cache `401` or `403` `/api/media/*` responses and must delete stale entries on `401` or `403`.
- R11: `crates/app/assets/fonts/` must store self-hosted `Be Vietnam Pro` `.woff2` files for `latin` and `vietnamese` weights `400` through `700`.
- R12: `serve-web` must serve `/assets/fonts/*.woff2` with `Content-Type: font/woff2` and immutable `Cache-Control` headers.
- R13: `crates/app/templates/web/base.html` must remove lines 12 through 14 and load local `@font-face` rules with zero CSP blocks.

## Design

This specification builds on the embedded asset registry in [ADR-001](../hybrid-internal-services/2026-12-09_133453_ADR-001_hybrid-internal-services-and-modular-assets.md#decision).

1. **Dynamic `/assets-manifest.json` and `/sw.js` headers (`crates/app/src/ui/web/`)**:
   - Define an `EmbeddedAsset` table in `crates/app/src/ui/web/` holding `(url_path, bytes, content_type, sha256_hex)` computed once via `OnceLock` for `/vendor/leaflet/*`, `/vendor/gsap/*`, `/vendor/tt3d/*`, `/assets/css/*`, `/assets/js/tt-core.js`, `/assets/js/widgets/*`, and `/assets/fonts/*.woff2`.
   - Expose `GET /assets-manifest.json` returning `{ "version": "<short_hash>", "precache": [ ... ] }` with `Cache-Control: no-cache`, including `/icon.svg`, `/pwa-192x192.png`, `/pwa-512x512.png`, and `/apple-touch-icon.png` alongside the embedded assets.
   - Replace `.route_service("/sw.js", ServeFile::new(...))` (`crates/app/src/ui/web.rs:4095`) with an async Axum handler that reads `public_dir.join("sw.js")`, sets `Content-Type: application/javascript; charset=utf-8`, sets `Cache-Control: no-cache`, and calls `apply_security_headers(headers, false)`.

2. **Service Worker rewrite and logout cache purge (`public/sw.js`, `tt-core.js`, `auth.rs`)**:
   - Remove `isImmutableNextAsset` (`public/sw.js:7-13`) and `/_next/webpack-hmr` checks (`public/sw.js:60-61`).
   - During `install`, `public/sw.js` fetches `/assets-manifest.json` with `{ cache: 'no-store' }`, computes `SHELL_CACHE = 'tt-shell-' + manifest.version`, and caches every URL in `manifest.precache` plus public unauthenticated shell pages (`/`, `/explore`, `/library`, `/trips/public`). If `/assets-manifest.json` fails, abort `install` so the prior service worker remains active.
   - During `activate`, delete every cache key outside `SHELL_CACHE`, `PUBLIC_RUNTIME_CACHE`, and `PRIVATE_RUNTIME_CACHE`.
   - Enforce strict fetch policies:
     - Bypass non-GET requests, cross-origin URLs, `/api/auth/*`, `/api/notifications/stream`, `/api/realtime/stream`, `/api/trips/*/events`, and `/api/share/*/events`.
     - Serve `/vendor/*`, `/assets/*`, `/seed-images/*`, and root icons (`.png`, `.svg`, `.ico`, `.woff2`) using `CacheFirst` backed by `SHELL_CACHE` and `PUBLIC_RUNTIME_CACHE`.
     - Serve public pages (`/`, `/explore`, `/library`, `/trips/public`) and public catalog endpoints (`/api/places*`, `/api/regions*`, `/api/trips/public*`) using `NetworkFirst` into `PUBLIC_RUNTIME_CACHE`.
     - Check response `Cache-Control`: never store any response containing `no-store` or `private` in `PUBLIC_RUNTIME_CACHE`.
     - Emit `Cache-Control: private, no-store` on authenticated HTML pages (`/me`, `/settings/*`, `/profile`, `/moderation`, `/trips`, `/trips/*`, `/blog/new`, `/blog/*/edit`). Apply the same header to private trip JSON routes so shared browsers do not persist private state by default.
   - Add `Clear-Site-Data: "cache"` on `POST /api/auth/logout` (`crates/app/src/api/auth.rs:1803-1805`) and `handle_account_delete` (`crates/app/src/api/account.rs:1743`). In `tt-core.js`, add `ttPurgePrivateCaches()` and invoke it inside `logoutNow()` before redirecting to `/`. It posts `{ type: 'TT_LOGOUT_PURGE' }` to `navigator.serviceWorker.controller`, deletes `tt-private-*` caches, and clears session keys in `localStorage`.
   - Register `/sw.js` inside `tt-core.js` under `if ('serviceWorker' in navigator && window.isSecureContext)`.

3. **Signed `/api/media/*` 1-hour TTL handling (`public/sw.js`, `crates/app/src/api/trips_extras.rs:2375-2394,2593-2594,3010-3095`)**:
   - In `public/sw.js`, match `/api/media/` paths explicitly before generic API rules.
   - Parse the `exp` query parameter (`Number(url.searchParams.get('exp'))`). If `exp` is present and `Math.floor(Date.now() / 1000) >= exp`, delete that cache entry from `PRIVATE_RUNTIME_CACHE` and never serve it.
   - Store valid media responses under `PRIVATE_RUNTIME_CACHE` using a canonical key (`url.origin + url.pathname + '?variant=' + variant`) and a `X-TT-Media-Exp` header. Bound `PRIVATE_RUNTIME_CACHE` to 150 media items so repeated `hydrate_photos` signatures (`trips_extras.rs:2593`) never bloat cache storage.
   - On network `401` or `403`, delete the matching `PRIVATE_RUNTIME_CACHE` entry immediately and return the upstream response without caching it.

4. **Self-hosted `Be Vietnam Pro` `.woff2` (`crates/app/assets/fonts/`, `crates/app/assets/css/`, `base.html`)**:
   - Bundle eight static `.woff2` files in `crates/app/assets/fonts/`: `be-vietnam-pro-{400,500,600,700}-vietnamese.woff2` and `be-vietnam-pro-{400,500,600,700}-latin.woff2`.
   - Serve `/assets/fonts/{file}` via the embedded asset registry with `Content-Type: font/woff2` and `Cache-Control: public, max-age=31536000, immutable`.
   - Define `@font-face` rules with `font-display: swap` and explicit `unicode-range` blocks for Vietnamese and Latin subsets inside self-hosted CSS (`crates/app/assets/css/`). Remove lines 12-14 (`fonts.googleapis.com` and `fonts.gstatic.com`) from `crates/app/templates/web/base.html`, and keep `font-src 'self' data:` unchanged (`crates/app/src/http/mod.rs:47`).

## Alternatives

- **Relax CSP in `http/mod.rs:47` to allow Google Fonts**: Allowing `https://fonts.googleapis.com` and `https://fonts.gstatic.com` in `style-src` and `font-src` is a small edit. We reject it because external fonts fail offline, leak client metadata, and break local-first principles.
- **Embed fonts as base64 `data:` URIs inside CSS**: Inlining fonts inside CSS avoids extra `/assets/fonts/*` routes. However, base64 inflates transfer size by 33% and prevents independent subset loading via `unicode-range`.

## Failure and Edge Cases

- **Unencrypted non-localhost LAN preview (`R5`)**: Browsers expose `navigator.serviceWorker` as undefined or reject registration when `window.isSecureContext` is false. Guarding registration with `window.isSecureContext` prevents noisy console errors during HTTP LAN testing.
- **`Clear-Site-Data` unsupported over HTTP localhost (`R8`)**: `Clear-Site-Data` is ignored on non-HTTPS origins in several browsers. Client-side `ttPurgePrivateCaches()` deletes `PRIVATE_RUNTIME_CACHE` directly via the Cache Storage API and via `postMessage` to `/sw.js`, ensuring consistent purge in both local dev and HTTPS production.
- **Stale signed media URL requested offline after 1 hour (`R9`, `R10`)**: Once `exp` passes, `sw.js` evicts the cached entry. It returns a `503` JSON or offline fallback instead of serving expired private media across sessions.
- **Missing `/assets-manifest.json` entry (`R1`, `R3`)**: An integration test must verify that every URL in `/assets-manifest.json` returns `200 OK` from `serve-web`. That ensures `cache.addAll` in `sw.js` never fails on a `404` path.

## Open Questions

- Should Wave 2 add an explicit "Save trip offline" button that caches one `/trips/{id}` payload in `PRIVATE_RUNTIME_CACHE` until logout? Otherwise all authenticated trip pages remain `no-store`. (owner: offline UX maintainers)

## Claims / Sources

| Claim | Source |
|-------|--------|
| `public/sw.js` precaches `/` and `/trips` and checks `/_next/static/` | `public/sw.js:7-23,60-61,89-103` |
| `/sw.js` is served with `ServeFile` without `Cache-Control: no-cache` | `crates/app/src/ui/web.rs:4095` |
| No template or asset registers `navigator.serviceWorker` | `grep -rnE "serviceWorker" crates/app/` |
| `base.html` loads Google Fonts blocked by `font-src 'self' data:` | `crates/app/templates/web/base.html:12-14` and `crates/app/src/http/mod.rs:47` |
| `hydrate_photos` signs `/api/media/*` URLs with a 3600s `exp` query | `crates/app/src/api/trips_extras.rs:2375-2394,2593-2594` |
| `handle_logout` clears session cookie without `Clear-Site-Data` | `crates/app/src/api/auth.rs:1788-1806` and `crates/app/templates/web/me.html:44-49` |
