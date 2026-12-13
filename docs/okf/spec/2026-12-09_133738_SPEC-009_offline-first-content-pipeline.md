---
okf: 1
type: spec
id: SPEC-009
title: Offline-First Content Pipeline
description: Build a trait-based editorial enrichment pipeline with offline deterministic synthesis, optional bounded LLM refinement, search-gap ingestion, and non-destructive draft staging.
status: draft
created: 2026-12-09
generated:
  by: antigravity/okf-architect-writer
  effort: high
  at: 2026-12-09T06:37:38Z
evidence:
  - tool: read_file
    command: crates/app/src/api/catalog.rs:3162-3305,3678-3986
    purpose: Inspect handle_place_pipeline_run, handle_place_pipeline_diff, handle_place_pipeline_approve, and transition_status.
  - tool: read_file
    command: crates/app/src/api/ops.rs:3643-3722
    purpose: Inspect handle_internal_content_pipeline_process worker endpoint.
  - tool: read_file
    command: crates/app/src/worker/mod.rs:949-990
    purpose: Verify search_gap rollup insertion into analytics_entity_rollups.
  - tool: read_file
    command: crates/app/src/admin/analytics.rs:705-756
    purpose: Verify analytics_entity_rollups search_gap query schema.
  - tool: read_file
    command: crates/tt-db/assets/migrations/0010_place_detail_content.sql:1-82
    purpose: Verify place_content, place_sources, and place_facts schema.
  - tool: read_file
    command: crates/tt-db/assets/migrations/0011_content_pipeline_runs_and_jobs.sql:1-38
    purpose: Verify content_runs.steps_json and content_jobs schema.
  - tool: read_file
    command: crates/tt-db/assets/migrations/0026_moderation_diff_legal_consent.sql:1-12
    purpose: Verify published_body_mdx, published_summary, and published_version columns.
  - tool: read_file
    command: crates/tt-auth/Cargo.toml:1-28
    purpose: Verify rustls-tls reqwest dependency for optional external HTTP calls.
refs:
  - ADR-001
---

# Offline-First Content Pipeline

## Problem

Four defects make the current editorial content pipeline non-functional for seeded and live places.

First, `handle_place_pipeline_run` in `crates/app/src/api/catalog.rs:3707-3757` reads only `places` (`id`, `name`, `description`) and writes a two-line stub with `ON CONFLICT (place_id) DO NOTHING`. Every seeded place already has a `place_content` row from `crates/tt-db/src/seed.rs`, so pipeline runs silently discard generated drafts.

Second, `handle_place_pipeline_diff` in `crates/app/src/api/catalog.rs:3886-3891` compares `body_mdx` against `body_mdx` when `status == "published"`. That self-diff bug always reports zero changes and ignores both `published_body_mdx` and any newer pipeline run output.

Third, `handle_place_pipeline_approve` in `crates/app/src/api/catalog.rs:3959` calls `perform_content_transition(..., "publish", ...)`. `transition_status` in `crates/app/src/api/catalog.rs:3162-3173` only permits `"publish"` from `"approved"`, so approving a `"draft"` or `"published"` place fails with `400 VALIDATION_ERROR`.

Fourth, `handle_internal_content_pipeline_process` in `crates/app/src/api/ops.rs:3643-3722` dequeues `content_jobs` and inserts empty `content_runs` rows without reading place context or building content. Neither path ingests `regions`, `place_facts`, `place_sources`, `place_reviews`, or `analytics_entity_rollups` (`entity_type = 'search_gap'` from `crates/app/src/worker/mod.rs:949-990`).

## Requirements

- R1: `crates/app/src/services/pipeline.rs` must define an async `ContentEnrichmentProvider` trait returning structured MDX drafts, summaries, citations, and usage metadata.
- R2: `DeterministicCatalogProvider` must be the default provider and execute completely offline with zero external network calls and zero token cost.
- R3: `OptionalLlmProvider` must activate only when `CONTENT_LLM_API_KEY`, `OPENAI_API_KEY`, or `GEMINI_API_KEY` is non-empty.
- R4: `OptionalLlmProvider` must enforce a request timeout of at most 15 seconds using `tt_auth::reqwest::Client` (`rustls-tls`).
- R5: On missing credentials, timeout, HTTP failure, or invalid output, the pipeline must switch to `DeterministicCatalogProvider` and record the fallback reason.
- R6: The pipeline context loader must consume `places`, `regions`, `place_facts`, `place_sources`, `place_reviews`, and `analytics_entity_rollups` (`entity_type = 'search_gap'`).
- R7: Pipeline runs must stage generated drafts inside `content_runs.steps_json` without editing database migrations `0000` through `0028`.
- R8: Pipeline runs must never overwrite live `place_content` rows or fail silently via `ON CONFLICT (place_id) DO NOTHING`.
- R9: `GET /api/places/{id}/pipeline/diff` must diff published `place_content` against the latest staged draft in `content_runs.steps_json`.
- R10: `POST /api/places/{id}/pipeline/approve` must promote the staged draft from `content_runs.steps_json` into `place_content` as `published` within one transaction.
- R11: Both `catalog::handle_place_pipeline_run` and `ops::handle_internal_content_pipeline_process` must call the shared `services::pipeline` executor.

## Design

This specification adds `crates/app/src/services/pipeline.rs` inside `crates/app` per [ADR-001](../hybrid-internal-services/2026-12-09_133453_ADR-001_hybrid-internal-services-and-modular-assets.md#decision). It requires zero database migrations by using the existing `jsonb` column `content_runs.steps_json` (`0011_content_pipeline_runs_and_jobs.sql:6`).

### 1. Context Assembly (`PlacePipelineContext`)

`services::pipeline::load_place_context(pool, place_id)` loads six data sources in parallel or bounded queries:

1. `places` row: `id`, `region_id`, `name`, `area`, `category`, `description`, `price_range`, `best_time`, `duration_min`, `tags`, `note`, and `map_query`.
2. `regions` row for `place.region_id`: `name`, `merged_name`, `aka`, and `note`.
3. `place_facts` rows for `place_id`: `key`, `value_json`, `confidence`, and linked `source_id`.
4. `place_sources` rows for `place_id`: `id`, `kind`, `title`, `url`, and `license`.
5. `place_reviews` rows (`deleted_at IS NULL`) for `place_id`: average rating, review count, and up to 10 recent review bodies.
6. `analytics_entity_rollups` rows where `entity_type = 'search_gap'` over the last 30 days. Filter for matching `region_id` or token overlap with `places.search_text`, ordered by `empty_search_count DESC` (limit 5).

Cost and failure mode: Context loading executes 6 indexed read queries taking under 15 milliseconds total. If `place_facts`, `place_sources`, `place_reviews`, or `search_gap` rollups are empty, the context remains valid and the deterministic builder omits empty sections cleanly.

### 2. Provider Trait and Implementations

```rust
#[async_trait] // or boxed Pin<Box<dyn Future<...>>> to avoid extra proc-macro deps
pub trait ContentEnrichmentProvider: Send + Sync {
    fn id(&self) -> &'static str;
    async fn generate(&self, ctx: &PlacePipelineContext, max_rounds: i32)
        -> Result<PipelineDraftOutput, PipelineProviderError>;
}
```

1. **`DeterministicCatalogProvider`** (default):
   - Builds Vietnamese editorial sections in `body_mdx`: overview from `place.description` and `region` (`merged_name`, `aka`), plus practical metadata (`price_range`, `best_time`, `duration_min`, `tags`).
   - Appends verified facts from `place_facts`, visitor consensus from `place_reviews`, topics matching `search_gap` terms, and cited `place_sources` references.
   - Generates a concise 1-2 sentence `summary`, sets `tokens_used = 0` and `cost_usd = 0.0`, and emits `research`, `draft`, and `verify` step records.
2. **`OptionalLlmProvider`**:
   - Resolves API configuration in priority order: `CONTENT_LLM_API_KEY` (with optional `CONTENT_LLM_BASE_URL` and `CONTENT_LLM_MODEL`), then `OPENAI_API_KEY` (OpenAI-compatible `/v1/chat/completions`), then `GEMINI_API_KEY` (Gemini `generateContent`).
   - Uses `tt_auth::reqwest::Client` (`rustls-tls`) configured with `.timeout(Duration::from_secs(15))` and sends the grounded `DeterministicCatalogProvider` output plus verified facts and search-gap prompts for editorial polishing.
   - Enforces factual grounding: strips markdown scripts/raw HTML tags, checks non-empty `body_mdx` and `summary`, and extracts `tokens_used` when returned.
   - On timeout (`> 15s`), transport error, HTTP status `>= 400`, or parse failure, logs a warning and switches to `DeterministicCatalogProvider`. Records `"fallbackFrom": "llm"` and `"fallbackReason"` in `draft` step metadata.

### 3. Zero-Migration Draft Staging in `content_runs.steps_json`

Migration `0011_content_pipeline_runs_and_jobs.sql:6` defines `"steps_json" jsonb DEFAULT '[]'::jsonb NOT NULL`. PostgreSQL `jsonb` accepts both arrays and objects without schema changes.

1. Store staged pipeline state in `content_runs.steps_json` using a tagged envelope:
   ```json
   {
     "steps": [
       { "step": "research", "status": "completed", "factsCount": 4, "sourcesCount": 2, "searchGapsCount": 1 },
       { "step": "draft", "status": "completed", "provider": "deterministic", "fallbackReason": null },
       { "step": "verify", "status": "completed", "citationCount": 2 }
     ],
     "draft": {
       "schemaVersion": 1,
       "provider": "deterministic",
       "model": "deterministic-v1",
       "bodyMdx": "# ...",
       "summary": "...",
       "sourceIds": ["src-1"],
       "searchGapTerms": ["banh can phan thiet"],
       "generatedAt": "2026-12-09T06:37:38Z"
     }
   }
   ```
2. Provide a backward-compatible parser `extract_steps_and_draft(steps_json: &Value)` that reads `{ "steps": [...], "draft": {...} }` as well as legacy JSON arrays `[...]` stored by prior runs.
3. In HTTP JSON responses (`run.steps`), return the `steps` array so callers expecting `steps` as an array stay fully compatible.

### 4. Wiring HTTP Handlers (`catalog.rs` and `ops.rs`)

1. **`POST /api/places/{id}/pipeline/run` (`crates/app/src/api/catalog.rs:3678`)**:
   - Keep existing CSRF, rate-limit (`20 / 60s`), `moderator`/`admin`, and `require_verified` guards.
   - Call `services::pipeline::execute_place_pipeline_run(state.pool(), id, max_rounds).await`.
   - Remove the `INSERT INTO place_content ... ON CONFLICT (place_id) DO NOTHING` block (`catalog.rs:3747-3757`). Live `place_content` remains untouched until approval.
2. **`POST /api/internal/content-pipeline/process` (`crates/app/src/api/ops.rs:3643`)**:
   - Keep `verify_worker_headers` and `FOR UPDATE SKIP LOCKED` job acquisition from `content_jobs` (`ops.rs:3655-3663`).
   - Run `services::pipeline::execute_place_pipeline_run` for the dequeued `place_id`.
   - On success, mark `content_jobs` as `status = 'completed'`, clear lock columns, and return `{ "ok": true, "jobId": ..., "runId": ... }`.
   - On failure (deleted place or DB error), save `content_jobs.last_error` and increment `attempts`. Set `status = 'queued'` with backoff while `attempts < max_attempts`, or `'failed'` otherwise.
3. **`GET /api/places/{id}/pipeline/diff` (`crates/app/src/api/catalog.rs:3842`)**:
   - Accept optional `?runId=<id>` query parameter. Default to the latest completed `content_runs` row containing a staged `draft` for `place_id`.
   - Load `place_content` for `place_id` (returning `404` only if neither `place_content` nor any staged `content_runs` draft exists for the place).
   - Determine published baseline text: `published_body_mdx` if present, else `body_mdx` if `status == "published"`, else `""`.
   - Determine candidate draft text: staged `draft.bodyMdx` from `content_runs.steps_json` if present, else `place_content.body_mdx` when `status != "published"`.
   - Compute `compute_line_diff(baseline_text, candidate_text)` and return `currentPublished`, `draft` (including `runId`, `provider`, `searchGapTerms`), and `diffLines`.
4. **`POST /api/places/{id}/pipeline/approve` (`crates/app/src/api/catalog.rs:3928`)**:
   - Keep CSRF, rate-limit (`30 / 60s`), `moderator`/`admin`, and `require_verified` guards.
   - Accept optional `runId`, optional `version`, and optional `comment` in JSON body.
   - Inside one transaction, resolve the staged draft from the requested or latest completed `content_runs` row. If no staged draft exists and `place_content` is currently `"approved"` or `"pending_review"`, fall back to publishing `place_content` directly.
   - Enforce self-approval guard (`author_id != user.id` per `catalog.rs:3241`) when an existing `place_content` row has a non-null `author_id`.
   - Check optimistic `version` when supplied (`409 CONFLICT` on mismatch), and increment `version` inside one transaction.
   - Upsert `place_content` with `status = 'published'`, `body_mdx`, `summary`, `published_body_mdx`, `published_summary`, `published_version`, `run_id`, `reviewed_by`, `reviewed_at`, `review_note`, and `published_at`.
   - Return `200 OK` with `{ "ok": true, "success": true, "version": new_version, "content": ... }`.

## Alternatives

- **New `place_content_drafts` table via migration `0029` vs staging in `content_runs.steps_json`**: Negative Scope in [ADR-001](../hybrid-internal-services/2026-12-09_133453_ADR-001_hybrid-internal-services-and-modular-assets.md#decision) forbids modifying or adding migrations beyond `0028` right now. Staging drafts in `content_runs.steps_json` (`jsonb`) works with existing schema `0011` and keeps `place_content` isolated until approval.
- **Separate LLM-only crate vs `tt_auth::reqwest::Client` inside `services/pipeline.rs`**: Inspecting `crates/tt-auth/Cargo.toml:25` showed `reqwest 0.12.4` with `rustls-tls` is already compiled into `crates/app`. Calling OpenAI/Gemini REST APIs via `tt_auth::reqwest::Client` avoids adding SDK crates or `libssl` links.

## Failure and Edge Cases

- **Missing LLM API keys or offline environment (`R2`, `R3`, `R5`)**: Non-terminating default. `DeterministicCatalogProvider` executes locally in under 10 milliseconds and stages a complete draft.
- **External LLM timeout (`> 15s`), HTTP 429/5xx, or malformed JSON (`R4`, `R5`)**: Non-terminating fallback. `services::pipeline` aborts the HTTP call at 15 seconds, generates the deterministic draft, records the fallback reason in `steps_json`, and finishes `completed`.
- **Seeded place with existing `place_content` row (`R8`, `R9`)**: Staging in `content_runs.steps_json` avoids `ON CONFLICT (place_id) DO NOTHING`. Seeded places receive updated drafts and real diffs against `published_body_mdx`.
- **Legacy `content_runs` row with array `steps_json` (`R7`, `R9`, `R10`)**: `extract_steps_and_draft` treats array values as zero staged draft and reads `place_content` directly without deserialization errors.
- **Stale `version` passed to `/pipeline/approve` (`R10`)**: Terminating `409 CONFLICT` without mutating `place_content`.
- **Author attempting self-approval on `/pipeline/approve` (`R10`)**: Terminating `403 FORBIDDEN` matching `perform_content_transition` (`crates/app/src/api/catalog.rs:3241-3247`).
- **Deleted or missing `place_id` in `content_jobs` (`R11`)**: `ops::handle_internal_content_pipeline_process` writes `last_error` on the job row. It transitions `status` to `'failed'` instead of dropping locks silently.
- **Empty `search_gap` rollups (`R6`)**: If `analytics_entity_rollups` lacks `search_gap` rows (below `ANALYTICS_SEARCH_GAP_K_ANONYMITY = 5` users), `search_gaps` stays empty. The builder omits that section cleanly.

## Open Questions

- Should `OptionalLlmProvider` read a custom `CONTENT_LLM_BASE_URL` for self-hosted OpenAI-compatible endpoints (such as local Ollama or vLLM) in addition to `OPENAI_API_KEY` and `GEMINI_API_KEY`? (owner: backend-engineer)
- Should `worker/mod.rs` also run a periodic `content.process` loop automatically, or keep `POST /api/internal/content-pipeline/process` triggered by ops/cron? (owner: backend-engineer)

## Claims / Sources

| Claim | Source |
|-------|--------|
| `handle_place_pipeline_run` drops seeded drafts via `ON CONFLICT (place_id) DO NOTHING` | `crates/app/src/api/catalog.rs:3747-3757` |
| `handle_place_pipeline_diff` compares `body_mdx` against itself when `status == "published"` | `crates/app/src/api/catalog.rs:3886-3891` |
| `handle_place_pipeline_approve` calls `"publish"` while `transition_status` requires `"approved"` | `crates/app/src/api/catalog.rs:3162-3173,3959` |
| `handle_internal_content_pipeline_process` inserts empty `content_runs` without place data | `crates/app/src/api/ops.rs:3643-3722` |
| `worker/mod.rs` populates `analytics_entity_rollups` with `entity_type = 'search_gap'` | `crates/app/src/worker/mod.rs:949-990` |
| `content_runs.steps_json` is `jsonb` (`DEFAULT '[]'::jsonb`) in migration `0011` | `crates/tt-db/assets/migrations/0011_content_pipeline_runs_and_jobs.sql:6` |
| `place_content` has `published_body_mdx`, `published_summary`, and `published_version` | `crates/tt-db/assets/migrations/0026_moderation_diff_legal_consent.sql:1-5` |
| `tt-auth` compiles `reqwest 0.12.4` with `rustls-tls` | `crates/tt-auth/Cargo.toml:25` |
| Extracting `services/pipeline.rs` inside `crates/app` aligns with Option C | [ADR-001](../hybrid-internal-services/2026-12-09_133453_ADR-001_hybrid-internal-services-and-modular-assets.md#decision) |
