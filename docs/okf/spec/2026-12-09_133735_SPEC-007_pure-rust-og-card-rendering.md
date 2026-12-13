---
okf: 1
type: spec
id: SPEC-007
title: Pure-Rust Open Graph Card Rendering
description: Replace the 1x1 MIN_PNG stub in handle_post_og with a 1200x630 Vietnamese RGBA PNG renderer and add og:image meta tags.
status: draft
created: 2026-12-09
generated:
  by: antigravity/okf-architect-writer
  effort: high
  at: 2026-12-09T06:37:35Z
evidence:
  - tool: Read
    command: crates/app/src/api/community.rs (lines 1737-1769, 1933-1965, 2467-2504), crates/app/src/ui/web.rs (lines 222-234, 383-400, 508-517, 2536-2611, 3217-3280)
    purpose: Verify MIN_PNG stub in handle_post_og and template view models for blog_detail and trip_public_detail.
  - tool: Read
    command: crates/app/templates/web/base.html (lines 1895-1900), crates/app/templates/web/blog_detail.html (lines 1-91), crates/app/templates/web/trip_public_detail.html (lines 1-60)
    purpose: Confirm missing og:image head blocks and verify base.html head block extension point.
  - tool: Read
    command: Dockerfile (lines 1-38), crates/tt-db/assets/migrations/0013_authz_moderation_audit.sql (lines 30-40)
    purpose: Confirm debian:bookworm-slim lacks system fonts and verify posts.version column exists.
  - tool: run_command
    command: grep -rn "og:image" crates/app/templates/
    exit_code: 0
    purpose: Confirm zero templates currently emit Open Graph image metadata.
refs:
  - ADR-001
---

# Pure-Rust Open Graph Card Rendering

## Problem

Social link previews for published community posts and public trips render blank cards. The Open Graph PNG handler returns a 1x1 stub, and detail templates omit Open Graph meta tags.

1. `handle_post_og` (`crates/app/src/api/community.rs:2467-2504`) returns a hardcoded 67-byte 1x1 transparent PNG (`MIN_PNG`) for every published public post.
2. `crates/app/templates/web/blog_detail.html:1-5` and `crates/app/templates/web/trip_public_detail.html:1-5` never populate `{% block head %}` (`crates/app/templates/web/base.html:1897`), so social crawlers see zero `og:image`, `og:title`, `og:description`, or `twitter:card` tags.
3. The runtime container (`Dockerfile:11-17`) runs `debian:bookworm-slim` with zero system fonts or `fontconfig`, so any renderer depending on host fonts cannot render Vietnamese diacritics.

## Requirements

- R1: `crates/app/src/services/media.rs` must render `1200x630` RGBA PNG cards using pure-Rust `image` and `ab_glyph`.
- R2: `services/media.rs` must embed `Be Vietnam Pro` `.ttf` bytes via `include_bytes!` with zero OS font lookups.
- R3: Rendered PNG cards must display precomposed Vietnamese diacritics cleanly without missing glyphs or misaligned marks.
- R4: `handle_post_og` in `crates/app/src/api/community.rs` must return rendered `1200x630` PNG bytes for published public posts.
- R5: `handle_post_og` must return `404 NOT_FOUND` for draft, private, or deleted posts before rendering or reading cache.
- R6: `services/media.rs` must maintain a bounded in-memory PNG cache keyed by `(slug, version)` up to 128 entries.
- R7: `handle_post_og` must return `ETag` keyed by `(slug, version)` and respond `304 Not Modified` on matching `If-None-Match`.
- R8: `blog_detail.html` must emit `og:image`, `og:title`, `og:description`, and `twitter:card` inside `{% block head %}` for public posts.
- R9: `trip_public_detail.html` must emit `og:image`, `og:title`, `og:description`, and `twitter:card` inside `{% block head %}`.
- R10: Public trip OG card rendering must respect `hide_costs_in_share` and omit cost totals when `hide_costs_in_share` is true.

## Design

This specification extends `crates/app/src/services/media.rs` defined in [ADR-001](../hybrid-internal-services/2026-12-09_133453_ADR-001_hybrid-internal-services-and-modular-assets.md#decision).

1. **Embedded Vietnamese font and `1200x630` renderer (`crates/app/src/services/media.rs`, `crates/app/assets/fonts/`)**:
   - Store Regular and Bold `Be Vietnam Pro` `.ttf` files inside `crates/app/assets/fonts/` and embed them via `include_bytes!`. Subset glyphs to Basic Latin, Latin-1, Latin Extended-A/B, Latin Extended Additional (`U+1E00-1EFF`), Combining Diacritical Marks (`U+0300-036F`), and `U+20AB`.
   - Parse each font once with `OnceLock<FontRef<'static>>` (`ab_glyph::FontRef::try_from_slice`).
   - Add `render_og_card_png(input: OgCardInput) -> Result<Vec<u8>, String>` inside `crates/app/src/services/media.rs`, running on `tokio::task::spawn_blocking` so PNG compression never blocks Tokio workers.
   - Draw an Ocean-themed `1200x630` `RgbaImage` with a `#083D56` to `#0E7490` gradient backdrop and `#0F172A` card frame. Render the top category badge, word-wrapped title (up to 3 lines with `…`), 2-line excerpt, and bottom author/brand footer.
   - Normalize title, excerpt, and author strings to Unicode NFC before passing glyphs to `ab_glyph`. Decomposed macOS NFD combining marks otherwise misalign when `ab_glyph` rasterizes individual codepoints.

2. **Bounded `(slug, version)` cache and HTTP endpoints (`services/media.rs`, `community.rs`, `trips.rs`)**:
   - Store rendered PNG buffers in a `Mutex<OgCache>` (map `(String, i32) -> Arc<Vec<u8>>` paired with a `VecDeque<(String, i32)>` FIFO or LRU eviction queue capped at 128 cards). Using `posts.version` (`0013_authz_moderation_audit.sql:36`) ensures edited posts receive a new cache key automatically.
   - Update `handle_post_og` (`crates/app/src/api/community.rs:2467-2504`) to check `status == "published" && visibility == "public"` first. Compute `etag = format!("\"og-{slug}-v{version}\"")` and return `304 Not Modified` when `If-None-Match` matches. Otherwise read or render the PNG and return `Content-Type: image/png` with `Cache-Control: public, max-age=3600, stale-while-revalidate=86400`.
   - Add `GET /api/trips/public/{id}/og` in `crates/app/src/api/mod.rs` and `trips.rs` for `visibility = 'public'` trips. Key the cache by `(trip_id, updated_at_epoch)` and omit cost badges when `hide_costs_in_share` is true.

3. **HTML Open Graph head tags (`blog_detail.html`, `trip_public_detail.html`, `ui/web.rs`)**:
   - Extend `PostDetailView` (`crates/app/src/ui/web.rs:222-233`) with `version: i32`, `excerpt: String`, `status: String`, and `visibility: String`. Pass `app_url` (`state.config.web_app_url.trim_end_matches('/')`) into `BlogDetailTemplate` and `TripPublicDetailTemplate` so `og:image` uses canonical absolute URLs.
   - Inside `blog_detail.html`, override `{% block head %}` when `post.status == "published" && post.visibility == "public"` to render `<meta property="og:type" content="article">`, `og:title`, `og:description`, `<meta property="og:image" content="{{ app_url }}/api/posts/{{ post.slug }}/og?v={{ post.version }}">`, `og:image:width` (`1200`), `og:image:height` (`630`), and `twitter:card` (`summary_large_image`).
   - Inside `trip_public_detail.html`, override `{% block head %}` with matching `og:title`, `og:description`, and `<meta property="og:image" content="{{ app_url }}/api/trips/public/{{ trip.id }}/og">` tags.

## Alternatives

- **Use `resvg` with SVG templates**: `resvg` plus `usvg` and `fontdb` renders vector layouts to PNG, but pulls extra crates (`tiny-skia`, `rustybuzz`, `roxmltree`, `fontdb`). Those crates inflate release binary size toward the `+12 MB` ceiling in `PLAN-000`, whereas `image` plus `ab_glyph` reuses Wave 1 thumbnail code.
- **Return inline SVG for `og:image`**: Major Open Graph crawlers (Facebook, Zalo, Telegram, X) reject `image/svg+xml` in `og:image`, so `image/png` at `1200x630` is mandatory.

## Failure and Edge Cases

- **NFD Vietnamese input (`R3`)**: Pasted NFD strings split base letters from combining tone marks and render offset accents in `ab_glyph`. NFC normalization before glyph layout collapses combining sequences into precomposed Vietnamese codepoints.
- **Long unbroken tokens in title (`R1`)**: A 90-character word without spaces exceeds `1200` pixels on one line. The word wrapper splits oversized tokens by measured glyph advance and terminates line 3 with `…`.
- **Unpublished post at `/api/posts/{slug}/og` (`R5`)**: Draft or private posts return `404 NOT_FOUND` before querying the cache so unpublished titles never enter memory or logs.
- **Crawler cache burst (`R6`, `R7`)**: Concurrent crawler requests for one post share a bounded 128-entry cache. That caps memory under `debian:bookworm-slim` container limits.

## Open Questions

- Should `blog_detail_handler` (`crates/app/src/ui/web.rs:3217-3243`) also gate non-author access to unpublished or private posts with `404` so crawlers cannot scrape draft metadata from `/b/{slug}`? (owner: community maintainers)
- Should we subset `Be Vietnam Pro` `.ttf` with `fonttools` at asset check-in time or embed the full TTF (~150 KB per weight) directly? (owner: Rust backend maintainers)

## Claims / Sources

| Claim | Source |
|-------|--------|
| `handle_post_og` returns a hardcoded 67-byte 1x1 `MIN_PNG` stub | `crates/app/src/api/community.rs:2467-2504` |
| `posts.version` exists with integer default `1` | `crates/tt-db/assets/migrations/0013_authz_moderation_audit.sql:36` |
| `base.html` exposes `{% block head %}` for per-page meta tags | `crates/app/templates/web/base.html:1897` |
| No template currently emits `og:image` meta tags | `grep -rn "og:image" crates/app/templates/` |
| `Dockerfile` runtime runs `debian:bookworm-slim` without font packages | `Dockerfile:11-17` |
| `trip_public_detail_handler` reads `hide_costs_in_share` | `crates/app/src/ui/web.rs:2545,2562` |
