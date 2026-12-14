use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use chrono::Utc;
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
use uuid::Uuid;

pub type ProviderFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

const LLM_TIMEOUT_SECS: u64 = 15;
const DEFAULT_OPENAI_ENDPOINT: &str = "https://api.openai.com/v1/chat/completions";
const DEFAULT_OPENAI_MODEL: &str = "gpt-4o-mini";
const DEFAULT_GEMINI_MODEL: &str = "gemini-2.5-flash";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaceRecord {
    pub id: String,
    pub region_id: String,
    pub name: String,
    pub area: String,
    pub category: String,
    pub description: String,
    pub price_range: Option<String>,
    pub best_time: Option<String>,
    pub duration_min: i32,
    pub tags: Vec<String>,
    pub note: Option<String>,
    pub map_query: String,
    pub search_text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegionRecord {
    pub id: String,
    pub name: String,
    pub merged_name: Option<String>,
    pub aka: Option<String>,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaceFactRecord {
    pub key: String,
    pub value_json: Value,
    pub confidence: Option<f64>,
    pub source_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaceSourceRecord {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub url: String,
    pub license: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaceReviewSummary {
    pub review_count: i64,
    pub avg_rating: Option<f64>,
    pub recent_bodies: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchGapRecord {
    pub normalized_query: String,
    pub region_id: Option<String>,
    pub empty_search_count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlacePipelineContext {
    pub place: PlaceRecord,
    pub region: Option<RegionRecord>,
    pub facts: Vec<PlaceFactRecord>,
    pub sources: Vec<PlaceSourceRecord>,
    pub reviews: PlaceReviewSummary,
    pub search_gaps: Vec<SearchGapRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PipelineDraftOutput {
    pub provider: String,
    pub model: String,
    pub body_mdx: String,
    pub summary: String,
    pub source_ids: Vec<String>,
    pub search_gap_terms: Vec<String>,
    pub tokens_used: i32,
    pub cost_usd: f64,
    pub round_count: i32,
    pub fallback_from: Option<String>,
    pub fallback_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StagedPipelineDraft {
    pub schema_version: i32,
    pub provider: String,
    pub model: String,
    pub body_mdx: String,
    pub summary: String,
    #[serde(default)]
    pub source_ids: Vec<String>,
    #[serde(default)]
    pub search_gap_terms: Vec<String>,
    #[serde(default)]
    pub fallback_from: Option<String>,
    #[serde(default)]
    pub fallback_reason: Option<String>,
    pub generated_at: String,
}

#[derive(Debug, Clone)]
pub struct PipelineProviderError {
    pub reason: String,
}

impl std::fmt::Display for PipelineProviderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.reason)
    }
}

impl std::error::Error for PipelineProviderError {}

#[derive(Debug)]
pub enum PipelineError {
    PlaceNotFound,
    Database(sqlx::Error),
}

impl std::fmt::Display for PipelineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::PlaceNotFound => write!(f, "place not found"),
            Self::Database(e) => write!(f, "database error: {e}"),
        }
    }
}

impl std::error::Error for PipelineError {}

impl From<sqlx::Error> for PipelineError {
    fn from(value: sqlx::Error) -> Self {
        Self::Database(value)
    }
}

#[derive(Debug, Clone)]
pub struct PipelineRunResult {
    pub run_id: String,
    pub place_id: String,
    pub status: String,
    pub current_step: String,
    pub steps: Value,
    pub draft: StagedPipelineDraft,
    pub tokens_used: i32,
    pub cost_usd: f64,
    pub max_rounds: i32,
    pub round_count: i32,
}

pub trait ContentEnrichmentProvider: Send + Sync {
    fn id(&self) -> &'static str;

    fn generate<'a>(
        &'a self,
        ctx: &'a PlacePipelineContext,
        max_rounds: i32,
    ) -> ProviderFuture<'a, Result<PipelineDraftOutput, PipelineProviderError>>;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct DeterministicCatalogProvider;

impl ContentEnrichmentProvider for DeterministicCatalogProvider {
    fn id(&self) -> &'static str {
        "deterministic"
    }

    fn generate<'a>(
        &'a self,
        ctx: &'a PlacePipelineContext,
        _max_rounds: i32,
    ) -> ProviderFuture<'a, Result<PipelineDraftOutput, PipelineProviderError>> {
        Box::pin(async move { Ok(build_deterministic_draft(ctx)) })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LlmBackendKind {
    OpenAiCompatible,
    Gemini,
}

#[derive(Debug, Clone)]
pub struct OptionalLlmConfig {
    pub kind: LlmBackendKind,
    pub api_key: String,
    pub endpoint: String,
    pub model: String,
    pub timeout_secs: u64,
}

impl OptionalLlmConfig {
    pub fn from_env() -> Option<Self> {
        let content_key = std::env::var("CONTENT_LLM_API_KEY")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());
        if let Some(api_key) = content_key {
            let endpoint = std::env::var("CONTENT_LLM_BASE_URL")
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| DEFAULT_OPENAI_ENDPOINT.to_string());
            let model = std::env::var("CONTENT_LLM_MODEL")
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| DEFAULT_OPENAI_MODEL.to_string());
            let kind = if endpoint.contains("generativelanguage.googleapis.com")
                || endpoint.contains(":generateContent")
            {
                LlmBackendKind::Gemini
            } else {
                LlmBackendKind::OpenAiCompatible
            };
            return Some(Self {
                kind,
                api_key,
                endpoint,
                model,
                timeout_secs: LLM_TIMEOUT_SECS,
            });
        }

        let openai_key = std::env::var("OPENAI_API_KEY")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());
        if let Some(api_key) = openai_key {
            let model = std::env::var("OPENAI_MODEL")
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| DEFAULT_OPENAI_MODEL.to_string());
            return Some(Self {
                kind: LlmBackendKind::OpenAiCompatible,
                api_key,
                endpoint: DEFAULT_OPENAI_ENDPOINT.to_string(),
                model,
                timeout_secs: LLM_TIMEOUT_SECS,
            });
        }

        let gemini_key = std::env::var("GEMINI_API_KEY")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());
        if let Some(api_key) = gemini_key {
            let model = std::env::var("GEMINI_MODEL")
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| DEFAULT_GEMINI_MODEL.to_string());
            let endpoint = format!(
                "https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent"
            );
            return Some(Self {
                kind: LlmBackendKind::Gemini,
                api_key,
                endpoint,
                model,
                timeout_secs: LLM_TIMEOUT_SECS,
            });
        }

        None
    }
}

#[derive(Debug, Clone)]
pub struct OptionalLlmProvider {
    config: OptionalLlmConfig,
}

impl OptionalLlmProvider {
    pub fn from_env() -> Option<Self> {
        OptionalLlmConfig::from_env().map(|config| Self { config })
    }

    pub fn with_config(config: OptionalLlmConfig) -> Self {
        Self { config }
    }

    async fn call_llm(
        &self,
        ctx: &PlacePipelineContext,
        baseline: &PipelineDraftOutput,
        max_rounds: i32,
    ) -> Result<PipelineDraftOutput, PipelineProviderError> {
        let timeout = Duration::from_secs(self.config.timeout_secs.clamp(1, LLM_TIMEOUT_SECS));
        let client = reqwest::Client::builder()
            .timeout(timeout)
            .build()
            .map_err(|e| PipelineProviderError {
                reason: format!("http_client_init_failed: {e}"),
            })?;

        let prompt = build_llm_prompt(ctx, baseline, max_rounds);

        let (resp, is_gemini) = match self.config.kind {
            LlmBackendKind::OpenAiCompatible => {
                let payload = json!({
                    "model": self.config.model,
                    "temperature": 0.3,
                    "response_format": { "type": "json_object" },
                    "messages": [
                        {
                            "role": "system",
                            "content": "Ban la bien tap vien du lich Viet Nam. Tra ve JSON hop le gom 2 truong: bodyMdx (string) va summary (string). Khong chen script hoac HTML tho."
                        },
                        {
                            "role": "user",
                            "content": prompt
                        }
                    ]
                });
                let resp = client
                    .post(&self.config.endpoint)
                    .bearer_auth(&self.config.api_key)
                    .json(&payload)
                    .send()
                    .await
                    .map_err(|e| PipelineProviderError {
                        reason: if e.is_timeout() {
                            "llm_timeout".to_string()
                        } else {
                            format!("llm_transport_error: {e}")
                        },
                    })?;
                (resp, false)
            }
            LlmBackendKind::Gemini => {
                let payload = json!({
                    "contents": [{
                        "parts": [{ "text": prompt }]
                    }],
                    "generationConfig": {
                        "temperature": 0.3,
                        "responseMimeType": "application/json"
                    }
                });
                let resp = client
                    .post(&self.config.endpoint)
                    .header("x-goog-api-key", &self.config.api_key)
                    .json(&payload)
                    .send()
                    .await
                    .map_err(|e| PipelineProviderError {
                        reason: if e.is_timeout() {
                            "llm_timeout".to_string()
                        } else {
                            format!("llm_transport_error: {e}")
                        },
                    })?;
                (resp, true)
            }
        };

        let status: StatusCode = resp.status();
        if !status.is_success() {
            return Err(PipelineProviderError {
                reason: format!("llm_http_status_{}", status.as_u16()),
            });
        }

        let raw_json: Value = resp.json().await.map_err(|e| PipelineProviderError {
            reason: format!("llm_invalid_response_json: {e}"),
        })?;

        let (raw_text, tokens_used) = if is_gemini {
            let text = raw_json["candidates"][0]["content"]["parts"][0]["text"]
                .as_str()
                .unwrap_or("")
                .to_string();
            let tokens = raw_json["usageMetadata"]["totalTokenCount"]
                .as_i64()
                .unwrap_or(0)
                .clamp(0, i32::MAX as i64) as i32;
            (text, tokens)
        } else {
            let text = raw_json["choices"][0]["message"]["content"]
                .as_str()
                .unwrap_or("")
                .to_string();
            let tokens = raw_json["usage"]["total_tokens"]
                .as_i64()
                .unwrap_or(0)
                .clamp(0, i32::MAX as i64) as i32;
            (text, tokens)
        };

        let parsed: Value =
            parse_json_object_from_text(&raw_text).ok_or_else(|| PipelineProviderError {
                reason: "llm_unparseable_payload".to_string(),
            })?;

        let raw_body = parsed["bodyMdx"].as_str().unwrap_or("");
        let raw_summary = parsed["summary"].as_str().unwrap_or("");

        let clean_body = sanitize_editorial_mdx(raw_body);
        let clean_summary = sanitize_editorial_mdx(raw_summary);

        if clean_body.trim().is_empty() || clean_summary.trim().is_empty() {
            return Err(PipelineProviderError {
                reason: "llm_empty_grounded_output".to_string(),
            });
        }

        Ok(PipelineDraftOutput {
            provider: "llm".to_string(),
            model: self.config.model.clone(),
            body_mdx: clean_body,
            summary: clean_summary,
            source_ids: baseline.source_ids.clone(),
            search_gap_terms: baseline.search_gap_terms.clone(),
            tokens_used,
            cost_usd: 0.0,
            round_count: max_rounds.clamp(1, 5),
            fallback_from: None,
            fallback_reason: None,
        })
    }
}

impl ContentEnrichmentProvider for OptionalLlmProvider {
    fn id(&self) -> &'static str {
        "llm"
    }

    fn generate<'a>(
        &'a self,
        ctx: &'a PlacePipelineContext,
        max_rounds: i32,
    ) -> ProviderFuture<'a, Result<PipelineDraftOutput, PipelineProviderError>> {
        Box::pin(async move {
            let baseline = build_deterministic_draft(ctx);
            if self.config.api_key.trim().is_empty() {
                return Err(PipelineProviderError {
                    reason: "missing_llm_api_key".to_string(),
                });
            }
            self.call_llm(ctx, &baseline, max_rounds).await
        })
    }
}

pub async fn generate_with_fallback(
    ctx: &PlacePipelineContext,
    llm_provider: Option<&OptionalLlmProvider>,
    max_rounds: i32,
) -> PipelineDraftOutput {
    let deterministic = DeterministicCatalogProvider;
    let Some(llm) = llm_provider else {
        return deterministic
            .generate(ctx, max_rounds)
            .await
            .expect("deterministic provider never fails");
    };

    match llm.generate(ctx, max_rounds).await {
        Ok(output) => output,
        Err(err) => {
            tracing::warn!(
                place_id = %ctx.place.id,
                reason = %err.reason,
                "OptionalLlmProvider failed; falling back to DeterministicCatalogProvider"
            );
            let mut fallback = deterministic
                .generate(ctx, max_rounds)
                .await
                .expect("deterministic provider never fails");
            fallback.fallback_from = Some(llm.id().to_string());
            fallback.fallback_reason = Some(err.reason);
            fallback
        }
    }
}

pub async fn load_place_context(
    pool: &PgPool,
    place_id: &str,
) -> Result<PlacePipelineContext, PipelineError> {
    let place_row = sqlx::query(
        r#"SELECT id, region_id, name, area, category, description, price_range, best_time, duration_min, tags, note, map_query, search_text
           FROM places
           WHERE id = $1
           LIMIT 1"#,
    )
    .bind(place_id)
    .fetch_optional(pool)
    .await?;

    let Some(place_row) = place_row else {
        return Err(PipelineError::PlaceNotFound);
    };

    let tags_val: Value = place_row.try_get("tags").unwrap_or_else(|_| json!([]));
    let tags: Vec<String> = tags_val
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();

    let place = PlaceRecord {
        id: place_row.try_get("id").unwrap_or_default(),
        region_id: place_row.try_get("region_id").unwrap_or_default(),
        name: place_row.try_get("name").unwrap_or_default(),
        area: place_row.try_get("area").unwrap_or_default(),
        category: place_row.try_get("category").unwrap_or_default(),
        description: place_row.try_get("description").unwrap_or_default(),
        price_range: place_row.try_get("price_range").unwrap_or(None),
        best_time: place_row.try_get("best_time").unwrap_or(None),
        duration_min: place_row.try_get("duration_min").unwrap_or(60),
        tags,
        note: place_row.try_get("note").unwrap_or(None),
        map_query: place_row.try_get("map_query").unwrap_or_default(),
        search_text: place_row.try_get("search_text").unwrap_or_default(),
    };

    let region_fut = sqlx::query(
        r#"SELECT id, name, merged_name, aka, note
           FROM regions
           WHERE id = $1
           LIMIT 1"#,
    )
    .bind(&place.region_id)
    .fetch_optional(pool);

    let facts_fut = sqlx::query(
        r#"SELECT key, value_json, confidence, source_id
           FROM place_facts
           WHERE place_id = $1
           ORDER BY confidence DESC NULLS LAST, key ASC"#,
    )
    .bind(&place.id)
    .fetch_all(pool);

    let sources_fut = sqlx::query(
        r#"SELECT id, kind, title, url, license
           FROM place_sources
           WHERE place_id = $1
           ORDER BY fetched_at DESC"#,
    )
    .bind(&place.id)
    .fetch_all(pool);

    let review_stats_fut = sqlx::query(
        r#"SELECT COUNT(*)::bigint AS review_count, AVG(rating)::double precision AS avg_rating
           FROM place_reviews
           WHERE place_id = $1 AND deleted_at IS NULL"#,
    )
    .bind(&place.id)
    .fetch_one(pool);

    let recent_reviews_fut = sqlx::query(
        r#"SELECT body
           FROM place_reviews
           WHERE place_id = $1 AND deleted_at IS NULL
           ORDER BY created_at DESC
           LIMIT 10"#,
    )
    .bind(&place.id)
    .fetch_all(pool);

    let search_gaps_fut = sqlx::query(
        r#"SELECT entity_id, MAX(region_id) AS region_id, COALESCE(SUM(empty_search_count), 0)::bigint AS empty_search_count
           FROM analytics_entity_rollups
           WHERE entity_type = 'search_gap'
             AND metric_date >= ((now() AT TIME ZONE 'UTC')::date - 30)
           GROUP BY entity_id
           ORDER BY empty_search_count DESC
           LIMIT 40"#,
    )
    .fetch_all(pool);

    let (region_res, facts_res, sources_res, review_stats_res, recent_reviews_res, search_gaps_res) =
        tokio::try_join!(
            region_fut,
            facts_fut,
            sources_fut,
            review_stats_fut,
            recent_reviews_fut,
            search_gaps_fut,
        )?;

    let region = region_res.map(|r| RegionRecord {
        id: r.try_get("id").unwrap_or_default(),
        name: r.try_get("name").unwrap_or_default(),
        merged_name: r.try_get("merged_name").unwrap_or(None),
        aka: r.try_get("aka").unwrap_or(None),
        note: r.try_get("note").unwrap_or(None),
    });

    let facts = facts_res
        .into_iter()
        .map(|r| PlaceFactRecord {
            key: r.try_get("key").unwrap_or_default(),
            value_json: r.try_get("value_json").unwrap_or(Value::Null),
            confidence: r.try_get("confidence").unwrap_or(None),
            source_id: r.try_get("source_id").unwrap_or(None),
        })
        .collect();

    let sources = sources_res
        .into_iter()
        .map(|r| PlaceSourceRecord {
            id: r.try_get("id").unwrap_or_default(),
            kind: r.try_get("kind").unwrap_or_default(),
            title: r.try_get("title").unwrap_or_default(),
            url: r.try_get("url").unwrap_or_default(),
            license: r.try_get("license").unwrap_or(None),
        })
        .collect();

    let review_count: i64 = review_stats_res.try_get("review_count").unwrap_or(0);
    let avg_rating: Option<f64> = review_stats_res.try_get("avg_rating").unwrap_or(None);
    let recent_bodies = recent_reviews_res
        .into_iter()
        .filter_map(|r| r.try_get::<String, _>("body").ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    let place_tokens = tokenize_search_terms(&format!(
        "{} {} {} {}",
        place.name, place.area, place.category, place.search_text
    ));

    let search_gaps = search_gaps_res
        .into_iter()
        .map(|r| SearchGapRecord {
            normalized_query: r.try_get("entity_id").unwrap_or_default(),
            region_id: r.try_get("region_id").unwrap_or(None),
            empty_search_count: r.try_get("empty_search_count").unwrap_or(0),
        })
        .filter(|gap| {
            let same_region = gap.region_id.as_deref() == Some(place.region_id.as_str());
            let gap_tokens = tokenize_search_terms(&gap.normalized_query);
            let has_overlap = gap_tokens.iter().any(|t| place_tokens.contains(t));
            same_region || has_overlap
        })
        .take(5)
        .collect();

    Ok(PlacePipelineContext {
        place,
        region,
        facts,
        sources,
        reviews: PlaceReviewSummary {
            review_count,
            avg_rating,
            recent_bodies,
        },
        search_gaps,
    })
}

pub async fn execute_place_pipeline_run(
    pool: &PgPool,
    place_id: &str,
    max_rounds: i32,
) -> Result<PipelineRunResult, PipelineError> {
    let clamped_rounds = max_rounds.clamp(1, 5);
    let ctx = load_place_context(pool, place_id).await?;
    let llm_provider = OptionalLlmProvider::from_env();
    let draft_output = generate_with_fallback(&ctx, llm_provider.as_ref(), clamped_rounds).await;

    let run_id = Uuid::new_v4().to_string();
    let generated_at = Utc::now().to_rfc3339();
    let staged_draft = StagedPipelineDraft {
        schema_version: 1,
        provider: draft_output.provider.clone(),
        model: draft_output.model.clone(),
        body_mdx: draft_output.body_mdx.clone(),
        summary: draft_output.summary.clone(),
        source_ids: draft_output.source_ids.clone(),
        search_gap_terms: draft_output.search_gap_terms.clone(),
        fallback_from: draft_output.fallback_from.clone(),
        fallback_reason: draft_output.fallback_reason.clone(),
        generated_at,
    };

    let (steps_array, steps_envelope) = build_steps_json_envelope(&ctx, &staged_draft);

    sqlx::query(
        r#"INSERT INTO content_runs (id, place_id, status, current_step, steps_json, tokens_used, cost_usd, max_rounds, round_count, started_at, finished_at, created_at, updated_at)
           VALUES ($1, $2, 'completed', 'verify', $3, $4, $5, $6, $7, now(), now(), now(), now())"#,
    )
    .bind(&run_id)
    .bind(&ctx.place.id)
    .bind(&steps_envelope)
    .bind(draft_output.tokens_used)
    .bind(draft_output.cost_usd)
    .bind(clamped_rounds)
    .bind(draft_output.round_count)
    .execute(pool)
    .await?;

    Ok(PipelineRunResult {
        run_id,
        place_id: ctx.place.id,
        status: "completed".to_string(),
        current_step: "verify".to_string(),
        steps: steps_array,
        draft: staged_draft,
        tokens_used: draft_output.tokens_used,
        cost_usd: draft_output.cost_usd,
        max_rounds: clamped_rounds,
        round_count: draft_output.round_count,
    })
}

pub fn build_steps_json_envelope(
    ctx: &PlacePipelineContext,
    draft: &StagedPipelineDraft,
) -> (Value, Value) {
    let steps = json!([
        {
            "step": "research",
            "status": "completed",
            "factsCount": ctx.facts.len(),
            "sourcesCount": ctx.sources.len(),
            "reviewsCount": ctx.reviews.review_count,
            "searchGapsCount": ctx.search_gaps.len(),
        },
        {
            "step": "draft",
            "status": "completed",
            "provider": draft.provider,
            "model": draft.model,
            "fallbackFrom": draft.fallback_from,
            "fallbackReason": draft.fallback_reason,
        },
        {
            "step": "verify",
            "status": "completed",
            "citationCount": draft.source_ids.len(),
            "searchGapTermsCount": draft.search_gap_terms.len(),
        }
    ]);
    let envelope = json!({
        "steps": steps,
        "draft": draft,
    });
    (steps, envelope)
}

pub fn extract_steps_and_draft(steps_json: &Value) -> (Value, Option<StagedPipelineDraft>) {
    if steps_json.is_array() {
        return (steps_json.clone(), None);
    }
    if let Some(obj) = steps_json.as_object() {
        let steps = obj
            .get("steps")
            .filter(|v| v.is_array())
            .cloned()
            .unwrap_or_else(|| json!([]));
        let draft = obj
            .get("draft")
            .and_then(|v| serde_json::from_value::<StagedPipelineDraft>(v.clone()).ok());
        return (steps, draft);
    }
    (json!([]), None)
}

pub fn compute_line_diff(old_text: &str, new_text: &str) -> Vec<Value> {
    let old_lines: Vec<&str> = if old_text.is_empty() {
        Vec::new()
    } else {
        old_text.split('\n').collect()
    };
    let new_lines: Vec<&str> = if new_text.is_empty() {
        Vec::new()
    } else {
        new_text.split('\n').collect()
    };
    let mut diff = Vec::new();
    let mut i = 0usize;
    let mut j = 0usize;
    while i < old_lines.len() || j < new_lines.len() {
        match (old_lines.get(i), new_lines.get(j)) {
            (Some(&ol), Some(&nl)) if ol == nl => {
                diff.push(json!({ "type": "same", "text": ol }));
                i += 1;
                j += 1;
            }
            (Some(&ol), None) => {
                diff.push(json!({ "type": "delete", "text": ol }));
                i += 1;
            }
            (None, Some(&nl)) => {
                diff.push(json!({ "type": "add", "text": nl }));
                j += 1;
            }
            (Some(&ol), Some(&nl)) => {
                let next_in_new = new_lines[j..].iter().position(|&x| x == ol);
                let next_in_old = old_lines[i..].iter().position(|&x| x == nl);
                match (next_in_new, next_in_old) {
                    (Some(dn), Some(do_idx)) if dn <= do_idx => {
                        diff.push(json!({ "type": "add", "text": nl }));
                        j += 1;
                    }
                    (Some(_), None) => {
                        diff.push(json!({ "type": "add", "text": nl }));
                        j += 1;
                    }
                    (_, Some(_)) => {
                        diff.push(json!({ "type": "delete", "text": ol }));
                        i += 1;
                    }
                    (None, None) => {
                        diff.push(json!({ "type": "delete", "text": ol }));
                        diff.push(json!({ "type": "add", "text": nl }));
                        i += 1;
                        j += 1;
                    }
                }
            }
            (None, None) => break,
        }
    }
    diff
}

pub fn build_deterministic_draft(ctx: &PlacePipelineContext) -> PipelineDraftOutput {
    let place = &ctx.place;
    let mut sections: Vec<String> = Vec::new();

    sections.push(format!("# {}", place.name.trim()));

    let mut overview_parts: Vec<String> = Vec::new();
    let desc = place.description.trim();
    if !desc.is_empty() {
        overview_parts.push(desc.to_string());
    }
    if let Some(region) = &ctx.region {
        let mut region_line = format!("Địa điểm thuộc khu vực **{}**", region.name.trim());
        if let Some(merged) = region
            .merged_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            region_line.push_str(&format!(" ({merged})"));
        }
        if let Some(aka) = region
            .aka
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            region_line.push_str(&format!(", còn gọi là {aka}"));
        }
        region_line.push('.');
        if let Some(note) = region
            .note
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            region_line.push_str(&format!(" {note}"));
        }
        overview_parts.push(region_line);
    }
    if !overview_parts.is_empty() {
        sections.push(format!("## Tổng quan\n\n{}", overview_parts.join("\n\n")));
    }

    let mut practical_lines: Vec<String> = Vec::new();
    if !place.area.trim().is_empty() {
        practical_lines.push(format!("- **Khu vực**: {}", place.area.trim()));
    }
    if !place.category.trim().is_empty() {
        practical_lines.push(format!("- **Phân loại**: {}", place.category.trim()));
    }
    if let Some(price) = place
        .price_range
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        practical_lines.push(format!("- **Chi phí tham khảo**: {price}"));
    }
    if let Some(best_time) = place
        .best_time
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        practical_lines.push(format!("- **Thời điểm lý tưởng**: {best_time}"));
    }
    if place.duration_min > 0 {
        practical_lines.push(format!(
            "- **Thời lượng gợi ý**: {} phút",
            place.duration_min
        ));
    }
    if !place.tags.is_empty() {
        practical_lines.push(format!("- **Thẻ nổi bật**: {}", place.tags.join(", ")));
    }
    if let Some(note) = place
        .note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        practical_lines.push(format!("- **Lưu ý**: {note}"));
    }
    if !place.map_query.trim().is_empty() {
        practical_lines.push(format!("- **Tra cứu bản đồ**: {}", place.map_query.trim()));
    }
    if !practical_lines.is_empty() {
        sections.push(format!(
            "## Thông tin thực tế\n\n{}",
            practical_lines.join("\n")
        ));
    }

    if !ctx.facts.is_empty() {
        let fact_lines: Vec<String> = ctx
            .facts
            .iter()
            .map(|f| {
                let val_str = format_fact_value(&f.value_json);
                match f.confidence {
                    Some(conf) => format!(
                        "- **{}**: {} (độ tin cậy {:.0}%)",
                        f.key,
                        val_str,
                        conf * 100.0
                    ),
                    None => format!("- **{}**: {}", f.key, val_str),
                }
            })
            .collect();
        sections.push(format!(
            "## Thông tin xác thực\n\n{}",
            fact_lines.join("\n")
        ));
    }

    if ctx.reviews.review_count > 0 {
        let mut review_lines: Vec<String> = Vec::new();
        if let Some(avg) = ctx.reviews.avg_rating {
            review_lines.push(format!(
                "Điểm trung bình **{:.1}/5** từ **{}** đánh giá của du khách.",
                avg, ctx.reviews.review_count
            ));
        } else {
            review_lines.push(format!(
                "Tổng hợp từ **{}** đánh giá của du khách.",
                ctx.reviews.review_count
            ));
        }
        for snippet in ctx.reviews.recent_bodies.iter().take(3) {
            let clean = snippet.replace('\n', " ");
            let truncated: String = clean.chars().take(180).collect();
            review_lines.push(format!("- \"{truncated}\""));
        }
        sections.push(format!(
            "## Đánh giá từ khách tham quan\n\n{}",
            review_lines.join("\n")
        ));
    }

    let search_gap_terms: Vec<String> = ctx
        .search_gaps
        .iter()
        .map(|g| g.normalized_query.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if !search_gap_terms.is_empty() {
        let gap_lines: Vec<String> = ctx
            .search_gaps
            .iter()
            .map(|g| {
                format!(
                    "- **{}** ({} lượt tìm kiếm chưa có kết quả)",
                    g.normalized_query, g.empty_search_count
                )
            })
            .collect();
        sections.push(format!(
            "## Chủ đề được tìm kiếm nhiều\n\n{}",
            gap_lines.join("\n")
        ));
    }

    let source_ids: Vec<String> = ctx.sources.iter().map(|s| s.id.clone()).collect();
    if !ctx.sources.is_empty() {
        let source_lines: Vec<String> = ctx
            .sources
            .iter()
            .map(|s| {
                let license_suffix = s
                    .license
                    .as_deref()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .map(|l| format!(" - {l}"))
                    .unwrap_or_default();
                format!("- [{}]({}) ({}{})", s.title, s.url, s.kind, license_suffix)
            })
            .collect();
        sections.push(format!("## Nguồn tham khảo\n\n{}", source_lines.join("\n")));
    }

    let body_mdx = format!("{}\n", sections.join("\n\n"));
    let summary = build_concise_summary(ctx);

    PipelineDraftOutput {
        provider: "deterministic".to_string(),
        model: "deterministic-v1".to_string(),
        body_mdx,
        summary,
        source_ids,
        search_gap_terms,
        tokens_used: 0,
        cost_usd: 0.0,
        round_count: 1,
        fallback_from: None,
        fallback_reason: None,
    }
}

fn build_concise_summary(ctx: &PlacePipelineContext) -> String {
    let place = &ctx.place;
    let region_label = ctx
        .region
        .as_ref()
        .map(|r| r.name.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(place.area.as_str());

    let first_sentence = if !place.description.trim().is_empty() {
        let trimmed = place.description.trim();
        let end = trimmed
            .find('.')
            .map(|idx| idx + 1)
            .unwrap_or_else(|| trimmed.len().min(180));
        trimmed[..end].trim().to_string()
    } else {
        format!(
            "{} là điểm đến thuộc {} ({}).",
            place.name.trim(),
            region_label.trim(),
            place.category.trim()
        )
    };

    if ctx.reviews.review_count > 0
        && let Some(avg) = ctx.reviews.avg_rating
    {
        return format!(
            "{first_sentence} Địa điểm đạt trung bình {avg:.1}/5 từ {} đánh giá.",
            ctx.reviews.review_count
        );
    }

    first_sentence
}

fn format_fact_value(val: &Value) -> String {
    match val {
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => if *b { "Có" } else { "Không" }.to_string(),
        Value::Array(arr) => arr
            .iter()
            .map(format_fact_value)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(", "),
        Value::Object(map) => map
            .iter()
            .map(|(k, v)| format!("{k}: {}", format_fact_value(v)))
            .collect::<Vec<_>>()
            .join(", "),
        Value::Null => String::new(),
    }
}

fn tokenize_search_terms(input: &str) -> HashSet<String> {
    input
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .map(str::trim)
        .filter(|s| s.len() >= 2)
        .map(ToOwned::to_owned)
        .collect()
}

fn build_llm_prompt(
    ctx: &PlacePipelineContext,
    baseline: &PipelineDraftOutput,
    max_rounds: i32,
) -> String {
    let facts_json = serde_json::to_string(&ctx.facts).unwrap_or_else(|_| "[]".to_string());
    let gaps_json =
        serde_json::to_string(&baseline.search_gap_terms).unwrap_or_else(|_| "[]".to_string());
    format!(
        "Bien tap lai noi dung MDX tieng Viet cho dia diem '{}' (vong toi da: {max_rounds}). \
Chi su dung su kien da co trong ban nhap co so va du lieu xac thuc ben duoi, giu nguyen cac trich dan nguon.\n\n\
Du lieu xac thuc: {facts_json}\n\
Chu de search_gap: {gaps_json}\n\n\
Ban nhap co so:\n{}",
        ctx.place.name, baseline.body_mdx
    )
}

fn parse_json_object_from_text(raw: &str) -> Option<Value> {
    let trimmed = raw.trim();
    if let Ok(v) = serde_json::from_str::<Value>(trimmed)
        && v.is_object()
    {
        return Some(v);
    }
    let start = trimmed.find('{')?;
    let end = trimmed.rfind('}')?;
    if end <= start {
        return None;
    }
    serde_json::from_str::<Value>(&trimmed[start..=end])
        .ok()
        .filter(|v| v.is_object())
}

pub fn sanitize_editorial_mdx(input: &str) -> String {
    let mut out = input.to_string();
    loop {
        let lower = out.to_lowercase();
        let Some(start) = lower.find("<script") else {
            break;
        };
        if let Some(end_rel) = lower[start..].find("</script>") {
            let end = start + end_rel + "</script>".len();
            out.replace_range(start..end, "");
        } else {
            out.truncate(start);
            break;
        }
    }

    let mut cleaned = String::with_capacity(out.len());
    let mut in_tag = false;
    for ch in out.chars() {
        match ch {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => cleaned.push(ch),
            _ => {}
        }
    }
    cleaned.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn sample_context() -> PlacePipelineContext {
        PlacePipelineContext {
            place: PlaceRecord {
                id: "place-mui-ne".to_string(),
                region_id: "reg-phan-thiet".to_string(),
                name: "Đồi Cát Bay Mũi Né".to_string(),
                area: "Mũi Né, Phan Thiết".to_string(),
                category: "Thiên nhiên".to_string(),
                description: "Đồi cát vàng trải dài nổi tiếng với cảnh bình minh và trượt cát."
                    .to_string(),
                price_range: Some("Miễn phí vào cổng".to_string()),
                best_time: Some("05:30 - 07:30".to_string()),
                duration_min: 90,
                tags: vec!["binh-minh".to_string(), "check-in".to_string()],
                note: Some("Mang theo nước uống và kính râm.".to_string()),
                map_query: "Doi Cat Bay Mui Ne".to_string(),
                search_text: "doi cat bay mui ne phan thiet".to_string(),
            },
            region: Some(RegionRecord {
                id: "reg-phan-thiet".to_string(),
                name: "Phan Thiết".to_string(),
                merged_name: Some("Bình Thuận".to_string()),
                aka: Some("Thủ đô resort".to_string()),
                note: Some("Khu vực biển nắng ấm quanh năm.".to_string()),
            }),
            facts: vec![PlaceFactRecord {
                key: "Giờ mở cửa".to_string(),
                value_json: json!("Cả ngày"),
                confidence: Some(0.95),
                source_id: Some("src-1".to_string()),
            }],
            sources: vec![PlaceSourceRecord {
                id: "src-1".to_string(),
                kind: "official".to_string(),
                title: "Cổng thông tin du lịch Bình Thuận".to_string(),
                url: "https://example.vn/mui-ne".to_string(),
                license: Some("CC-BY".to_string()),
            }],
            reviews: PlaceReviewSummary {
                review_count: 12,
                avg_rating: Some(4.7),
                recent_bodies: vec!["Cảnh bình minh rất đẹp và thoáng.".to_string()],
            },
            search_gaps: vec![SearchGapRecord {
                normalized_query: "banh can phan thiet".to_string(),
                region_id: Some("reg-phan-thiet".to_string()),
                empty_search_count: 19,
            }],
        }
    }

    #[tokio::test]
    async fn deterministic_enrichment_uses_all_context_sources() {
        let ctx = sample_context();
        let draft = generate_with_fallback(&ctx, None, 2).await;

        assert_eq!(draft.provider, "deterministic");
        assert_eq!(draft.model, "deterministic-v1");
        assert_eq!(draft.tokens_used, 0);
        assert_eq!(draft.cost_usd, 0.0);
        assert!(draft.body_mdx.contains("# Đồi Cát Bay Mũi Né"));
        assert!(draft.body_mdx.contains("Bình Thuận"));
        assert!(draft.body_mdx.contains("Giờ mở cửa"));
        assert!(draft.body_mdx.contains("4.7/5"));
        assert!(draft.body_mdx.contains("banh can phan thiet"));
        assert!(draft.body_mdx.contains("Cổng thông tin du lịch Bình Thuận"));
        assert_eq!(draft.source_ids, vec!["src-1".to_string()]);
        assert_eq!(
            draft.search_gap_terms,
            vec!["banh can phan thiet".to_string()]
        );
        assert!(!draft.summary.is_empty());
    }

    #[test]
    fn steps_envelope_staging_diff_and_legacy_array_compatibility() {
        let ctx = sample_context();
        let draft_out = build_deterministic_draft(&ctx);
        let staged = StagedPipelineDraft {
            schema_version: 1,
            provider: draft_out.provider,
            model: draft_out.model,
            body_mdx: draft_out.body_mdx,
            summary: draft_out.summary,
            source_ids: draft_out.source_ids,
            search_gap_terms: draft_out.search_gap_terms,
            fallback_from: None,
            fallback_reason: None,
            generated_at: "2026-12-09T06:37:38Z".to_string(),
        };

        let (steps_arr, envelope) = build_steps_json_envelope(&ctx, &staged);
        assert!(steps_arr.is_array());
        let (parsed_steps, parsed_draft) = extract_steps_and_draft(&envelope);
        assert_eq!(parsed_steps, steps_arr);
        let parsed_draft = parsed_draft.expect("staged draft should roundtrip");
        assert_eq!(parsed_draft.body_mdx, staged.body_mdx);

        // Non-empty diff against old published seeded content
        let old_published = "# Đồi Cát Bay Mũi Né\n\nNội dung cũ ngắn gọn.\n";
        let diff = compute_line_diff(old_published, &parsed_draft.body_mdx);
        assert!(
            diff.iter()
                .any(|line| line["type"] == "add" || line["type"] == "delete"),
            "diff against seeded content must be non-empty"
        );

        // Legacy array steps_json must parse cleanly with no staged draft
        let legacy = json!([{ "step": "research", "status": "completed" }]);
        let (legacy_steps, legacy_draft) = extract_steps_and_draft(&legacy);
        assert_eq!(legacy_steps, legacy);
        assert!(legacy_draft.is_none());
    }

    #[tokio::test]
    async fn optional_llm_falls_back_on_missing_key_and_http_error() {
        let ctx = sample_context();

        // 1. Missing API key -> fallback to deterministic with reason recorded
        let missing_key_llm = OptionalLlmProvider::with_config(OptionalLlmConfig {
            kind: LlmBackendKind::OpenAiCompatible,
            api_key: String::new(),
            endpoint: DEFAULT_OPENAI_ENDPOINT.to_string(),
            model: DEFAULT_OPENAI_MODEL.to_string(),
            timeout_secs: 5,
        });
        let res_missing = generate_with_fallback(&ctx, Some(&missing_key_llm), 2).await;
        assert_eq!(res_missing.provider, "deterministic");
        assert_eq!(res_missing.fallback_from.as_deref(), Some("llm"));
        assert_eq!(
            res_missing.fallback_reason.as_deref(),
            Some("missing_llm_api_key")
        );

        // 2. HTTP 500 from mock endpoint -> fallback to deterministic with reason recorded
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind local test port");
        let addr = listener.local_addr().expect("local addr");
        let server_task = tokio::spawn(async move {
            if let Ok((mut socket, _)) = listener.accept().await {
                let mut buf = [0u8; 2048];
                let _ = socket.read(&mut buf).await;
                let resp = "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 2\r\n\r\n{}";
                let _ = socket.write_all(resp.as_bytes()).await;
            }
        });

        let error_llm = OptionalLlmProvider::with_config(OptionalLlmConfig {
            kind: LlmBackendKind::OpenAiCompatible,
            api_key: "test-key".to_string(),
            endpoint: format!("http://{addr}/v1/chat/completions"),
            model: "test-model".to_string(),
            timeout_secs: 5,
        });
        let res_http_err = generate_with_fallback(&ctx, Some(&error_llm), 2).await;
        let _ = server_task.await;
        assert_eq!(res_http_err.provider, "deterministic");
        assert_eq!(res_http_err.fallback_from.as_deref(), Some("llm"));
        assert_eq!(
            res_http_err.fallback_reason.as_deref(),
            Some("llm_http_status_500")
        );
    }

    #[test]
    fn sanitize_editorial_mdx_strips_scripts_and_raw_html() {
        let dirty = "# Tieu de\n<script>alert(1)</script><p>Noi dung sach</p>";
        let clean = sanitize_editorial_mdx(dirty);
        assert!(!clean.contains("<script"));
        assert!(!clean.contains("<p>"));
        assert!(clean.contains("# Tieu de"));
        assert!(clean.contains("Noi dung sach"));
    }
}
