pub mod analytics;
pub mod auth;
pub mod feedback;
pub mod moderation_users;

use std::time::Instant;

use axum::Router;
use axum::extract::Query;
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, patch, post};
use chrono::Utc;
use serde::Deserialize;
use serde_json::json;

use crate::http::api_json;
use crate::state::get_state;

#[derive(Deserialize)]
pub struct HealthQueryParams {
    pub readiness: Option<String>,
    pub check: Option<String>,
}

/// `GET /api/health`
pub async fn get_admin_health(Query(params): Query<HealthQueryParams>) -> Response {
    let config = match auth::validate_admin_startup_security() {
        Ok(c) => c,
        Err((code, msg)) => {
            return api_json(
                StatusCode::SERVICE_UNAVAILABLE,
                json!({
                    "ok": false,
                    "service": "admin",
                    "error": { "code": code, "message": msg }
                }),
            );
        }
    };

    let check_readiness = matches!(
        params.readiness.as_deref().map(str::trim),
        Some("1" | "true")
    ) || params.check.as_deref().map(str::trim) == Some("db");

    let timestamp = Utc::now().to_rfc3339();
    if !check_readiness {
        return api_json(
            StatusCode::OK,
            json!({
                "ok": true,
                "service": "admin",
                "mode": config.mode.as_str(),
                "driver": "postgres",
                "timestamp": timestamp,
            }),
        );
    }

    let state = get_state().await;
    let started = Instant::now();
    let probe = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        sqlx::query("SELECT 1").execute(state.pool()),
    )
    .await;
    let latency_ms = started.elapsed().as_millis() as u64;
    let is_up = matches!(probe, Ok(Ok(_)));

    api_json(
        if is_up {
            StatusCode::OK
        } else {
            StatusCode::SERVICE_UNAVAILABLE
        },
        json!({
            "ok": is_up,
            "service": "admin",
            "mode": config.mode.as_str(),
            "driver": "postgres",
            "timestamp": timestamp,
            "database": {
                "status": if is_up { "up" } else { "down" },
                "latencyMs": latency_ms,
            }
        }),
    )
}

/// Builds the Axum router containing all 23 Admin Portal API routes for `serve-admin` (`:3100`).
pub fn router() -> Router {
    Router::new()
        .route("/api/health", get(get_admin_health))
        .route("/api/overview", get(moderation_users::get_overview))
        .route(
            "/api/analytics/overview",
            get(analytics::get_analytics_overview),
        )
        .route(
            "/api/analytics/trends",
            get(analytics::get_analytics_trends),
        )
        .route(
            "/api/analytics/funnel",
            get(analytics::get_analytics_funnel),
        )
        .route(
            "/api/analytics/drilldown",
            get(analytics::get_analytics_drilldown),
        )
        .route(
            "/api/analytics/content-gaps",
            get(analytics::get_analytics_content_gaps),
        )
        .route(
            "/api/analytics/bundle",
            get(analytics::get_analytics_bundle),
        )
        .route("/api/audit", get(moderation_users::get_audit_summary))
        .route("/api/auth/handoff", post(auth::post_auth_handoff))
        .route("/api/auth/logout", post(auth::post_auth_logout))
        .route(
            "/api/feedback",
            get(feedback::get_feedback_list).patch(feedback::patch_feedback_bulk),
        )
        .route("/api/feedback/metrics", get(feedback::get_feedback_metrics))
        .route(
            "/api/feedback/from-ugc-report",
            post(feedback::post_feedback_from_ugc_report),
        )
        .route(
            "/api/feedback/{id}",
            get(feedback::get_feedback_detail).patch(feedback::patch_feedback_triage),
        )
        .route(
            "/api/feedback/{id}/reply",
            post(feedback::post_feedback_reply),
        )
        .route(
            "/api/feedback/{id}/escalate-report",
            post(feedback::post_feedback_escalate_report),
        )
        .route(
            "/api/feedback/{id}/promote-faq",
            post(feedback::post_feedback_promote_faq),
        )
        .route(
            "/api/moderation",
            get(moderation_users::get_moderation_queue)
                .post(moderation_users::post_moderation_action),
        )
        .route(
            "/api/moderation/detail",
            get(moderation_users::get_moderation_detail),
        )
        .route("/api/users", get(moderation_users::get_users_list))
        .route("/api/users/stats", get(moderation_users::get_users_stats))
        .route(
            "/api/users/{id}/role",
            patch(moderation_users::patch_user_role),
        )
        .merge(crate::ui::admin::ui_router())
}
