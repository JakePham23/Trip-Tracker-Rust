use std::collections::HashMap;

use axum::Json;
use axum::extract::{Path, Query};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::Response;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::admin::auth::{append_admin_audit_log, require_admin_bff_access};
use crate::http::{api_error, api_json};
use crate::state::get_state;

const FEEDBACK_CATEGORIES: &[&str] = &[
    "general",
    "place_info",
    "itinerary",
    "account",
    "bug",
    "other",
];

fn feedback_status_label_vi(status: &str) -> &'static str {
    match status {
        "new" => "Mới tiếp nhận",
        "triaged" => "Đã phân loại",
        "in_progress" => "Đang xử lý",
        "waiting_user" => "Chờ người dùng",
        "answered" => "Đã trả lời",
        "closed" => "Đã đóng",
        "spam" => "Spam",
        _ => "Không xác định",
    }
}

fn can_transition_feedback_status(from: &str, to: &str) -> bool {
    let allowed: &[&str] = match from {
        "new" => &["triaged", "spam"],
        "triaged" => &["in_progress", "waiting_user", "answered", "spam"],
        "in_progress" => &["waiting_user", "answered", "closed", "spam"],
        "waiting_user" => &["in_progress", "answered", "closed"],
        "answered" => &["in_progress", "waiting_user", "closed"],
        "closed" => &["in_progress"],
        "spam" => &[],
        _ => &[],
    };
    allowed.contains(&to)
}

fn resolve_feedback_sla_hours(fb_type: &str, priority: &str) -> i32 {
    match priority {
        "urgent" => 4,
        "high" => 24,
        "normal" => {
            if fb_type == "question" {
                24
            } else {
                48
            }
        }
        "low" => 72,
        _ => 48,
    }
}

fn resolve_default_feedback_category(fb_type: &str) -> &'static str {
    match fb_type {
        "place_correction" => "place_info",
        "bug_report" => "bug",
        "feature_request" => "itinerary",
        _ => "general",
    }
}

fn contains_email_pii(text: &str) -> bool {
    for token in text.split_whitespace() {
        let clean = token.trim_matches(|c: char| {
            !c.is_alphanumeric() && c != '@' && c != '.' && c != '_' && c != '-'
        });
        if let Some((local, domain)) = clean.split_once('@')
            && !local.is_empty()
            && domain.contains('.')
            && !domain.starts_with('.')
            && !domain.ends_with('.')
        {
            return true;
        }
    }
    false
}

fn map_ticket_summary_row(row: &sqlx::postgres::PgRow, now: DateTime<Utc>) -> Value {
    let status: String = row.try_get("status").unwrap_or_else(|_| "new".to_string());
    let sla_due: DateTime<Utc> = row.try_get("sla_due_at").unwrap_or(now);
    let first_resp: Option<DateTime<Utc>> = row.try_get("first_response_at").ok().flatten();
    let resolved_at: Option<DateTime<Utc>> = row.try_get("resolved_at").ok().flatten();
    let created_at: DateTime<Utc> = row.try_get("created_at").unwrap_or(now);
    let updated_at: DateTime<Utc> = row.try_get("updated_at").unwrap_or(now);
    let is_open = matches!(
        status.as_str(),
        "new" | "triaged" | "in_progress" | "waiting_user"
    );
    let sla_breached = is_open && first_resp.is_none() && sla_due < now;
    let tags: Value = row
        .try_get::<Value, _>("tags")
        .unwrap_or_else(|_| json!([]));
    let guest_email: Option<String> = row.try_get("guest_contact_email").ok().flatten();
    let public_msg_count: i64 = row.try_get("public_message_count").unwrap_or(0);

    json!({
        "id": row.try_get::<String, _>("id").unwrap_or_default(),
        "ticketCode": row.try_get::<String, _>("ticket_code").unwrap_or_default(),
        "type": row.try_get::<String, _>("type").unwrap_or_default(),
        "status": status,
        "priority": row.try_get::<String, _>("priority").unwrap_or_default(),
        "category": row.try_get::<String, _>("category").unwrap_or_default(),
        "tags": tags,
        "subject": row.try_get::<String, _>("subject").unwrap_or_default(),
        "contextKind": row.try_get::<String, _>("context_kind").unwrap_or_else(|_| "general".to_string()),
        "contextEntityId": row.try_get::<Option<String>, _>("context_entity_id").ok().flatten(),
        "pagePath": row.try_get::<String, _>("page_path").unwrap_or_default(),
        "authorUserId": row.try_get::<Option<String>, _>("author_user_id").ok().flatten(),
        "hasGuestContactEmail": guest_email.as_ref().is_some_and(|s| !s.is_empty()),
        "assigneeId": row.try_get::<Option<String>, _>("assignee_id").ok().flatten(),
        "slaTargetHours": row.try_get::<i32, _>("sla_target_hours").unwrap_or(48),
        "slaDueAt": sla_due.to_rfc3339(),
        "slaBreached": sla_breached,
        "firstResponseAt": first_resp.map(|d| d.to_rfc3339()),
        "resolvedAt": resolved_at.map(|d| d.to_rfc3339()),
        "promotedFaqId": row.try_get::<Option<String>, _>("promoted_faq_id").ok().flatten(),
        "escalatedUgcReportId": row.try_get::<Option<String>, _>("escalated_ugc_report_id").ok().flatten(),
        "sourceUgcReportId": row.try_get::<Option<String>, _>("source_ugc_report_id").ok().flatten(),
        "publicMessageCount": public_msg_count,
        "createdAt": created_at.to_rfc3339(),
        "updatedAt": updated_at.to_rfc3339(),
    })
}

fn map_message_row(row: &sqlx::postgres::PgRow) -> Value {
    let created_at: DateTime<Utc> = row.try_get("created_at").unwrap_or_else(|_| Utc::now());
    json!({
        "id": row.try_get::<String, _>("id").unwrap_or_default(),
        "ticketId": row.try_get::<String, _>("ticket_id").unwrap_or_default(),
        "authorUserId": row.try_get::<Option<String>, _>("author_user_id").ok().flatten(),
        "authorRole": row.try_get::<String, _>("author_role").unwrap_or_default(),
        "visibility": row.try_get::<String, _>("visibility").unwrap_or_default(),
        "body": row.try_get::<String, _>("body").unwrap_or_default(),
        "cannedResponseKey": row.try_get::<Option<String>, _>("canned_response_key").ok().flatten(),
        "createdAt": created_at.to_rfc3339(),
    })
}

async fn load_ticket_detail(pool: &PgPool, ticket_id: &str) -> Result<Option<Value>, String> {
    let now = Utc::now();
    let ticket_row = sqlx::query("SELECT * FROM feedback_tickets WHERE id = $1 LIMIT 1")
        .bind(ticket_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| e.to_string())?;

    let Some(t) = ticket_row else {
        return Ok(None);
    };

    let msg_rows =
        sqlx::query("SELECT * FROM feedback_messages WHERE ticket_id = $1 ORDER BY created_at ASC")
            .bind(ticket_id)
            .fetch_all(pool)
            .await
            .map_err(|e| e.to_string())?;

    let messages: Vec<Value> = msg_rows.iter().map(map_message_row).collect();
    let public_count = messages
        .iter()
        .filter(|m| m.get("visibility").and_then(Value::as_str) == Some("public"))
        .count() as i64;

    let mut summary = map_ticket_summary_row(&t, now);
    if let Some(obj) = summary.as_object_mut() {
        obj.insert("publicMessageCount".to_string(), json!(public_count));
        obj.insert(
            "body".to_string(),
            json!(t.try_get::<String, _>("body").unwrap_or_default()),
        );
        obj.insert(
            "viewport".to_string(),
            t.try_get::<Option<Value>, _>("viewport_json")
                .ok()
                .flatten()
                .unwrap_or(Value::Null),
        );
        obj.insert(
            "appVersion".to_string(),
            json!(t.try_get::<Option<String>, _>("app_version").ok().flatten()),
        );
        obj.insert(
            "guestContactEmail".to_string(),
            json!(
                t.try_get::<Option<String>, _>("guest_contact_email")
                    .ok()
                    .flatten()
            ),
        );
        obj.insert("messages".to_string(), json!(messages));
    }

    Ok(Some(summary))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackListParams {
    pub status: Option<String>,
    #[serde(rename = "type")]
    pub fb_type: Option<String>,
    pub category: Option<String>,
    pub priority: Option<String>,
    pub assignee_id: Option<String>,
    pub sla_breached: Option<String>,
    pub q: Option<String>,
    pub limit: Option<String>,
    pub offset: Option<String>,
}

/// `GET /api/feedback`
pub async fn get_feedback_list(
    headers: HeaderMap,
    Query(params): Query<FeedbackListParams>,
) -> Response {
    let state = get_state().await;
    if let Err(resp) = require_admin_bff_access(&state, &headers, &Method::GET, false, false).await
    {
        return resp;
    }

    let pool = state.pool();
    let now = Utc::now();
    let limit = params
        .limit
        .as_deref()
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(30)
        .clamp(1, 100);
    let offset = params
        .offset
        .as_deref()
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0)
        .max(0);
    let sla_breached_only = matches!(
        params.sla_breached.as_deref().map(str::trim),
        Some("true" | "1")
    );
    let q_pattern = params
        .q
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("%{s}%"));
    let clean_opt = |v: Option<String>| -> Option<String> {
        v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
    };
    let status_f = clean_opt(params.status);
    let type_f = clean_opt(params.fb_type);
    let cat_f = clean_opt(params.category);
    let prio_f = clean_opt(params.priority);
    let assignee_f = clean_opt(params.assignee_id);

    let rows_res = sqlx::query(
        r#"
        WITH paged AS (
            SELECT t.id, t.ticket_code, t.type, t.status, t.priority, t.category,
                   t.tags, t.subject, t.context_kind, t.context_entity_id, t.page_path,
                   t.author_user_id, t.guest_contact_email, t.assignee_id,
                   t.sla_target_hours, t.sla_due_at, t.first_response_at, t.resolved_at,
                   t.promoted_faq_id, t.escalated_ugc_report_id, t.source_ugc_report_id,
                   t.created_at, t.updated_at
            FROM feedback_tickets t
            WHERE ($1::text IS NULL OR t.status = $1)
              AND ($2::text IS NULL OR t.type = $2)
              AND ($3::text IS NULL OR t.category = $3)
              AND ($4::text IS NULL OR t.priority = $4)
              AND ($5::text IS NULL OR t.assignee_id = $5)
              AND (NOT $6::boolean OR (
                  t.status IN ('new', 'triaged', 'in_progress', 'waiting_user')
                  AND t.first_response_at IS NULL
                  AND t.sla_due_at < $7
              ))
              AND ($8::text IS NULL OR (
                  t.subject ILIKE $8 OR t.body ILIKE $8 OR t.ticket_code ILIKE $8
              ))
            ORDER BY t.created_at DESC
            LIMIT $9 OFFSET $10
        ),
        msg_counts AS (
            SELECT ticket_id, count(*)::bigint AS cnt
            FROM feedback_messages
            WHERE visibility = 'public' AND ticket_id IN (SELECT id FROM paged)
            GROUP BY ticket_id
        )
        SELECT p.*, COALESCE(mc.cnt, 0)::bigint AS public_message_count
        FROM paged p
        LEFT JOIN msg_counts mc ON mc.ticket_id = p.id
        ORDER BY p.created_at DESC
        "#,
    )
    .bind(status_f.as_deref())
    .bind(type_f.as_deref())
    .bind(cat_f.as_deref())
    .bind(prio_f.as_deref())
    .bind(assignee_f.as_deref())
    .bind(sla_breached_only)
    .bind(now)
    .bind(q_pattern.as_deref())
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await;

    let total_res = sqlx::query_scalar::<_, i64>(
        r#"
        SELECT count(*)::bigint
        FROM feedback_tickets t
        WHERE ($1::text IS NULL OR t.status = $1)
          AND ($2::text IS NULL OR t.type = $2)
          AND ($3::text IS NULL OR t.category = $3)
          AND ($4::text IS NULL OR t.priority = $4)
          AND ($5::text IS NULL OR t.assignee_id = $5)
          AND (NOT $6::boolean OR (
              t.status IN ('new', 'triaged', 'in_progress', 'waiting_user')
              AND t.first_response_at IS NULL
              AND t.sla_due_at < $7
          ))
          AND ($8::text IS NULL OR (
              t.subject ILIKE $8 OR t.body ILIKE $8 OR t.ticket_code ILIKE $8
          ))
        "#,
    )
    .bind(status_f.as_deref())
    .bind(type_f.as_deref())
    .bind(cat_f.as_deref())
    .bind(prio_f.as_deref())
    .bind(assignee_f.as_deref())
    .bind(sla_breached_only)
    .bind(now)
    .bind(q_pattern.as_deref())
    .fetch_one(pool)
    .await;

    let summary_res = sqlx::query(
        r#"
        SELECT
            count(*) FILTER (WHERE status IN ('new', 'triaged', 'in_progress', 'waiting_user'))::bigint AS open_count,
            count(*) FILTER (WHERE status IN ('new', 'triaged', 'in_progress', 'waiting_user') AND first_response_at IS NULL)::bigint AS unanswered_count,
            count(*) FILTER (WHERE status IN ('new', 'triaged', 'in_progress', 'waiting_user') AND first_response_at IS NULL AND sla_due_at < $1)::bigint AS sla_breached_count,
            count(*) FILTER (WHERE type = 'question' AND status <> 'spam')::bigint AS question_count
        FROM feedback_tickets
        "#,
    )
    .bind(now)
    .fetch_one(pool)
    .await;

    match (rows_res, total_res, summary_res) {
        (Ok(rows), Ok(total), Ok(sum)) => {
            let items: Vec<Value> = rows
                .iter()
                .map(|r| map_ticket_summary_row(r, now))
                .collect();
            api_json(
                StatusCode::OK,
                json!({
                    "items": items,
                    "total": total,
                    "summary": {
                        "openCount": sum.try_get::<i64, _>("open_count").unwrap_or(0),
                        "unansweredCount": sum.try_get::<i64, _>("unanswered_count").unwrap_or(0),
                        "slaBreachedCount": sum.try_get::<i64, _>("sla_breached_count").unwrap_or(0),
                        "questionCount": sum.try_get::<i64, _>("question_count").unwrap_or(0),
                    }
                }),
            )
        }
        _ => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Đã xảy ra lỗi hệ thống, vui lòng thử lại sau.",
        ),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BulkTriageBody {
    pub ticket_ids: Vec<String>,
    pub action: Value,
}

/// `PATCH /api/feedback`
pub async fn patch_feedback_bulk(headers: HeaderMap, Json(body): Json<BulkTriageBody>) -> Response {
    let state = get_state().await;
    let actor = match require_admin_bff_access(&state, &headers, &Method::PATCH, false, true).await
    {
        Ok(a) => a,
        Err(resp) => return resp,
    };

    if body.ticket_ids.is_empty() || body.ticket_ids.len() > 100 {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Danh sách ticketIds phải có từ 1 đến 100 mục.",
        );
    }

    let kind = body
        .action
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("");
    let pool = state.pool();
    let now = Utc::now();

    let rows =
        match sqlx::query("SELECT id, status FROM feedback_tickets WHERE id = ANY($1::text[])")
            .bind(&body.ticket_ids)
            .fetch_all(pool)
            .await
        {
            Ok(r) => r,
            Err(_) => {
                return api_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL_ERROR",
                    "Đã xảy ra lỗi hệ thống, vui lòng thử lại sau.",
                );
            }
        };

    let mut skipped_ids: Vec<String> = Vec::new();
    let mut ids_to_update: Vec<String> = Vec::new();

    match kind {
        "assign" => {
            let assignee_id = body
                .action
                .get("assigneeId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            for r in rows {
                if let Ok(id) = r.try_get::<String, _>("id") {
                    ids_to_update.push(id);
                }
            }
            if !ids_to_update.is_empty() {
                let _ = sqlx::query(
                    "UPDATE feedback_tickets SET assignee_id = $2, updated_at = $3 WHERE id = ANY($1::text[])",
                )
                .bind(&ids_to_update)
                .bind(assignee_id)
                .bind(now)
                .execute(pool)
                .await;
            }
        }
        "mark_spam" | "set_status" => {
            let target_status = if kind == "mark_spam" {
                "spam".to_string()
            } else {
                body.action
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string()
            };
            if target_status.is_empty() {
                return api_error(
                    StatusCode::BAD_REQUEST,
                    "VALIDATION_ERROR",
                    "Thiếu trạng thái đích.",
                );
            }
            for r in rows {
                let id: String = r.try_get("id").unwrap_or_default();
                let st: String = r.try_get("status").unwrap_or_default();
                if can_transition_feedback_status(&st, &target_status) {
                    ids_to_update.push(id);
                } else {
                    skipped_ids.push(id);
                }
            }
            if !ids_to_update.is_empty() {
                let _ = sqlx::query(
                    "UPDATE feedback_tickets SET status = $2, updated_at = $3 WHERE id = ANY($1::text[])",
                )
                .bind(&ids_to_update)
                .bind(&target_status)
                .bind(now)
                .execute(pool)
                .await;
            }
        }
        _ => {
            return api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Hành động bulk triage không hợp lệ.",
            );
        }
    }

    let updated_count = ids_to_update.len();
    let _ = append_admin_audit_log(
        pool,
        &actor.id,
        "feedback.ticket.bulk_triage",
        "feedback_ticket",
        body.ticket_ids.first().map(String::as_str),
        None,
        None,
        Some(json!({
            "actionKind": kind,
            "requestedCount": body.ticket_ids.len(),
            "updatedCount": updated_count,
            "skippedIds": skipped_ids,
        })),
    )
    .await;

    api_json(
        StatusCode::OK,
        json!({
            "updatedCount": updated_count,
            "skippedIds": skipped_ids,
        }),
    )
}

#[derive(Deserialize)]
pub struct FeedbackMetricsParams {
    pub days: Option<String>,
}

pub async fn query_feedback_metrics(pool: &PgPool, days: i64) -> Result<Value, String> {
    let safe_days = days.clamp(1, 365);
    let now = Utc::now();
    let cutoff = now - chrono::Duration::days(safe_days);
    let due_soon_cutoff = now + chrono::Duration::hours(4);

    let agg_row = sqlx::query(
        r#"
        SELECT
            count(*) FILTER (WHERE status <> 'spam')::bigint AS submitted,
            count(*) FILTER (WHERE status IN ('new', 'triaged', 'in_progress', 'waiting_user') AND first_response_at IS NULL)::bigint AS unanswered_backlog,
            count(*) FILTER (WHERE status IN ('new', 'triaged', 'in_progress', 'waiting_user') AND first_response_at IS NULL AND sla_due_at < $2)::bigint AS sla_breached_open,
            count(*) FILTER (WHERE status IN ('new', 'triaged', 'in_progress', 'waiting_user') AND first_response_at IS NULL AND sla_due_at >= $2 AND sla_due_at <= $3)::bigint AS sla_due_soon,
            count(*) FILTER (WHERE status IN ('new', 'triaged', 'in_progress', 'waiting_user') AND (first_response_at IS NOT NULL OR sla_due_at > $3))::bigint AS sla_on_track,
            count(*) FILTER (WHERE status IN ('answered', 'closed'))::bigint AS answered_count,
            count(*) FILTER (WHERE status <> 'spam' AND type = 'question')::bigint AS type_question,
            count(*) FILTER (WHERE status <> 'spam' AND type = 'place_correction')::bigint AS type_place_correction,
            count(*) FILTER (WHERE status <> 'spam' AND type = 'feature_request')::bigint AS type_feature_request,
            count(*) FILTER (WHERE status <> 'spam' AND type = 'bug_report')::bigint AS type_bug_report,
            round(percentile_cont(0.5) WITHIN GROUP (
                ORDER BY GREATEST(0, EXTRACT(EPOCH FROM (first_response_at - created_at)) / 60.0)
            ) FILTER (WHERE status <> 'spam' AND first_response_at IS NOT NULL))::bigint AS median_first_response_min
        FROM feedback_tickets
        WHERE created_at >= $1
        "#,
    )
    .bind(cutoff)
    .bind(now)
    .bind(due_soon_cutoff)
    .fetch_one(pool)
    .await
    .map_err(|e| e.to_string())?;

    let cat_rows = sqlx::query(
        r#"
        SELECT category, count(*)::bigint AS count
        FROM feedback_tickets
        WHERE created_at >= $1 AND status <> 'spam'
        GROUP BY category
        "#,
    )
    .bind(cutoff)
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())?;

    let topic_rows = sqlx::query(
        r#"
        SELECT lower(trim(tag_val)) AS tag, count(*)::bigint AS count
        FROM feedback_tickets,
             jsonb_array_elements_text(COALESCE(tags, '[]'::jsonb)) AS tag_val
        WHERE created_at >= $1
          AND status <> 'spam'
          AND type = 'question'
          AND trim(tag_val) <> ''
        GROUP BY 1
        ORDER BY 2 DESC
        LIMIT 10
        "#,
    )
    .bind(cutoff)
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())?;

    let daily_rows = sqlx::query(
        r#"
        SELECT
            to_char(date_trunc('day', created_at), 'YYYY-MM-DD') AS day,
            count(*) FILTER (WHERE status <> 'spam')::bigint AS submitted,
            count(*) FILTER (WHERE status IN ('answered', 'closed'))::bigint AS resolved,
            count(*) FILTER (WHERE status IN ('new', 'triaged', 'in_progress', 'waiting_user') AND first_response_at IS NULL AND sla_due_at < $2)::bigint AS sla_breached
        FROM feedback_tickets
        WHERE created_at >= $1
        GROUP BY 1
        ORDER BY 1 ASC
        "#,
    )
    .bind(cutoff)
    .bind(now)
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())?;

    let faq_count: i64 = sqlx::query_scalar(
        "SELECT count(*)::bigint FROM feedback_faq_items WHERE published = true",
    )
    .fetch_one(pool)
    .await
    .unwrap_or(0);

    let mut cat_map: HashMap<String, i64> = FEEDBACK_CATEGORIES
        .iter()
        .map(|c| ((*c).to_string(), 0))
        .collect();
    for r in cat_rows {
        let c: String = r.try_get("category").unwrap_or_default();
        let cnt: i64 = r.try_get("count").unwrap_or(0);
        cat_map.insert(c, cnt);
    }
    let mut volume_by_category: Vec<Value> = cat_map
        .into_iter()
        .map(|(category, count)| json!({ "category": category, "count": count }))
        .collect();
    volume_by_category.sort_by(|a, b| {
        let bc = b.get("count").and_then(Value::as_i64).unwrap_or(0);
        let ac = a.get("count").and_then(Value::as_i64).unwrap_or(0);
        bc.cmp(&ac)
    });

    let median_min: Option<i64> = agg_row.try_get("median_first_response_min").ok().flatten();
    let sla_breached_open: i64 = agg_row.try_get("sla_breached_open").unwrap_or(0);

    Ok(json!({
        "periodDays": safe_days,
        "generatedAt": now.to_rfc3339(),
        "totals": {
            "submitted": agg_row.try_get::<i64, _>("submitted").unwrap_or(0),
            "unansweredBacklog": agg_row.try_get::<i64, _>("unanswered_backlog").unwrap_or(0),
            "slaBreachedOpen": sla_breached_open,
            "answeredCount": agg_row.try_get::<i64, _>("answered_count").unwrap_or(0),
            "promotedFaqCount": faq_count,
        },
        "volumeByType": {
            "question": agg_row.try_get::<i64, _>("type_question").unwrap_or(0),
            "place_correction": agg_row.try_get::<i64, _>("type_place_correction").unwrap_or(0),
            "feature_request": agg_row.try_get::<i64, _>("type_feature_request").unwrap_or(0),
            "bug_report": agg_row.try_get::<i64, _>("type_bug_report").unwrap_or(0),
        },
        "volumeByCategory": volume_by_category,
        "medianFirstResponseMinutes": median_min,
        "topQuestionTopics": topic_rows.into_iter().map(|r| json!({
            "tag": r.try_get::<String, _>("tag").unwrap_or_default(),
            "count": r.try_get::<i64, _>("count").unwrap_or(0),
        })).collect::<Vec<_>>(),
        "dailyVolume": daily_rows.into_iter().map(|r| json!({
            "date": r.try_get::<String, _>("day").unwrap_or_default(),
            "submitted": r.try_get::<i64, _>("submitted").unwrap_or(0),
            "resolved": r.try_get::<i64, _>("resolved").unwrap_or(0),
            "slaBreached": r.try_get::<i64, _>("sla_breached").unwrap_or(0),
        })).collect::<Vec<_>>(),
        "slaRisk": {
            "breached": sla_breached_open,
            "dueSoon": agg_row.try_get::<i64, _>("sla_due_soon").unwrap_or(0),
            "onTrack": agg_row.try_get::<i64, _>("sla_on_track").unwrap_or(0),
        }
    }))
}

/// `GET /api/feedback/metrics`
pub async fn get_feedback_metrics(
    headers: HeaderMap,
    Query(params): Query<FeedbackMetricsParams>,
) -> Response {
    let state = get_state().await;
    if let Err(resp) = require_admin_bff_access(&state, &headers, &Method::GET, false, false).await
    {
        return resp;
    }
    let days = params
        .days
        .as_deref()
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(30);
    match query_feedback_metrics(state.pool(), days).await {
        Ok(metrics) => api_json(StatusCode::OK, metrics),
        Err(_) => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Đã xảy ra lỗi hệ thống, vui lòng thử lại sau.",
        ),
    }
}

/// `GET /api/feedback/{id}`
pub async fn get_feedback_detail(headers: HeaderMap, Path(id): Path<String>) -> Response {
    let state = get_state().await;
    if let Err(resp) = require_admin_bff_access(&state, &headers, &Method::GET, false, false).await
    {
        return resp;
    }
    match load_ticket_detail(state.pool(), id.trim()).await {
        Ok(Some(ticket)) => api_json(StatusCode::OK, json!({ "ticket": ticket })),
        Ok(None) => api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Không tìm thấy phiếu phản hồi.",
        ),
        Err(_) => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Đã xảy ra lỗi hệ thống, vui lòng thử lại sau.",
        ),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriageTicketBody {
    pub status: Option<String>,
    pub priority: Option<String>,
    pub category: Option<String>,
    pub tags: Option<Vec<String>>,
    pub assignee_id: Option<Value>,
    pub sla_target_hours: Option<i32>,
    pub note: Option<String>,
}

/// `PATCH /api/feedback/{id}`
pub async fn patch_feedback_triage(
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<TriageTicketBody>,
) -> Response {
    let state = get_state().await;
    let actor = match require_admin_bff_access(&state, &headers, &Method::PATCH, false, true).await
    {
        Ok(a) => a,
        Err(resp) => return resp,
    };

    let pool = state.pool();
    let existing = match sqlx::query("SELECT * FROM feedback_tickets WHERE id = $1 LIMIT 1")
        .bind(id.trim())
        .fetch_optional(pool)
        .await
    {
        Ok(Some(r)) => r,
        Ok(None) => {
            return api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Không tìm thấy phiếu phản hồi.",
            );
        }
        Err(_) => {
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "Đã xảy ra lỗi hệ thống, vui lòng thử lại sau.",
            );
        }
    };

    let cur_status: String = existing.try_get("status").unwrap_or_default();
    let cur_priority: String = existing.try_get("priority").unwrap_or_default();
    let cur_category: String = existing.try_get("category").unwrap_or_default();
    let cur_type: String = existing.try_get("type").unwrap_or_default();
    let cur_tags: Value = existing.try_get("tags").unwrap_or_else(|_| json!([]));
    let cur_assignee: Option<String> = existing.try_get("assignee_id").ok().flatten();
    let cur_sla_hours: i32 = existing.try_get("sla_target_hours").unwrap_or(48);
    let cur_sla_due: DateTime<Utc> = existing
        .try_get("sla_due_at")
        .unwrap_or_else(|_| Utc::now());
    let cur_resolved: Option<DateTime<Utc>> = existing.try_get("resolved_at").ok().flatten();
    let created_at: DateTime<Utc> = existing
        .try_get("created_at")
        .unwrap_or_else(|_| Utc::now());

    let next_status = body.status.clone().unwrap_or_else(|| cur_status.clone());
    if next_status != cur_status && !can_transition_feedback_status(&cur_status, &next_status) {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            &format!(
                "Không thể chuyển trạng thái từ \"{}\" sang \"{}\".",
                feedback_status_label_vi(&cur_status),
                feedback_status_label_vi(&next_status)
            ),
        );
    }

    let now = Utc::now();
    let next_priority = body
        .priority
        .clone()
        .unwrap_or_else(|| cur_priority.clone());
    let next_category = body
        .category
        .clone()
        .unwrap_or_else(|| cur_category.clone());
    let next_tags = body.tags.as_ref().map(|t| json!(t)).unwrap_or(cur_tags);
    let next_assignee = match body.assignee_id {
        Some(Value::String(s)) => Some(s),
        Some(Value::Null) => None,
        _ => cur_assignee.clone(),
    };
    let next_sla_hours = body.sla_target_hours.unwrap_or_else(|| {
        if body.priority.is_some() {
            resolve_feedback_sla_hours(&cur_type, &next_priority)
        } else {
            cur_sla_hours
        }
    });
    let next_sla_due = if next_sla_hours != cur_sla_hours {
        created_at + chrono::Duration::hours(next_sla_hours as i64)
    } else {
        cur_sla_due
    };
    let next_resolved = if next_status == "answered" || next_status == "closed" {
        Some(cur_resolved.unwrap_or(now))
    } else {
        cur_resolved
    };

    if sqlx::query(
        r#"
        UPDATE feedback_tickets
        SET status = $2, priority = $3, category = $4, tags = $5,
            assignee_id = $6, sla_target_hours = $7, sla_due_at = $8,
            resolved_at = $9, updated_at = $10
        WHERE id = $1
        "#,
    )
    .bind(id.trim())
    .bind(&next_status)
    .bind(&next_priority)
    .bind(&next_category)
    .bind(&next_tags)
    .bind(&next_assignee)
    .bind(next_sla_hours)
    .bind(next_sla_due)
    .bind(next_resolved)
    .bind(now)
    .execute(pool)
    .await
    .is_err()
    {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Không thể cập nhật phiếu phản hồi.",
        );
    }

    if let Some(note) = body
        .note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let msg_id = format!("fbm_{}", &Uuid::new_v4().simple().to_string()[..20]);
        let _ = sqlx::query(
            r#"
            INSERT INTO feedback_messages (id, ticket_id, author_user_id, author_role, visibility, body, created_at)
            VALUES ($1, $2, $3, $4, 'internal', $5, $6)
            "#,
        )
        .bind(&msg_id)
        .bind(id.trim())
        .bind(&actor.id)
        .bind(&actor.role)
        .bind(note)
        .bind(now)
        .execute(pool)
        .await;
    }

    let audit_action = if next_status == "spam" {
        "feedback.ticket.spam"
    } else {
        "feedback.ticket.triage"
    };
    let _ = append_admin_audit_log(
        pool,
        &actor.id,
        audit_action,
        "feedback_ticket",
        Some(id.trim()),
        Some(json!({
            "status": cur_status,
            "priority": cur_priority,
            "category": cur_category,
            "assigneeId": cur_assignee,
        })),
        Some(json!({
            "status": next_status,
            "priority": next_priority,
            "category": next_category,
            "assigneeId": next_assignee,
        })),
        None,
    )
    .await;

    match load_ticket_detail(pool, id.trim()).await {
        Ok(Some(ticket)) => api_json(StatusCode::OK, json!({ "ticket": ticket })),
        _ => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Đã xảy ra lỗi hệ thống, vui lòng thử lại sau.",
        ),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplyTicketBody {
    pub body: String,
    pub visibility: Option<String>,
    pub next_status: Option<String>,
    pub canned_response_key: Option<String>,
}

/// `POST /api/feedback/{id}/reply`
pub async fn post_feedback_reply(
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<ReplyTicketBody>,
) -> Response {
    let state = get_state().await;
    let actor = match require_admin_bff_access(&state, &headers, &Method::POST, false, true).await {
        Ok(a) => a,
        Err(resp) => return resp,
    };

    let reply_body = body.body.trim();
    if reply_body.is_empty() {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Nội dung phản hồi không được để trống.",
        );
    }
    let visibility = body
        .visibility
        .as_deref()
        .map(str::trim)
        .filter(|s| *s == "public" || *s == "internal")
        .unwrap_or("public");

    let pool = state.pool();
    let existing = match sqlx::query("SELECT * FROM feedback_tickets WHERE id = $1 LIMIT 1")
        .bind(id.trim())
        .fetch_optional(pool)
        .await
    {
        Ok(Some(r)) => r,
        Ok(None) => {
            return api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Không tìm thấy phiếu phản hồi.",
            );
        }
        Err(_) => {
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "Đã xảy ra lỗi hệ thống, vui lòng thử lại sau.",
            );
        }
    };

    let cur_status: String = existing.try_get("status").unwrap_or_default();
    if cur_status == "spam" {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Không thể phản hồi phiếu đã đánh dấu spam.",
        );
    }

    let next_status = if let Some(ref ns) = body.next_status {
        let effective_from = if cur_status == "new" {
            "triaged"
        } else {
            cur_status.as_str()
        };
        if ns != &cur_status && !can_transition_feedback_status(effective_from, ns) {
            return api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                &format!(
                    "Không thể chuyển trạng thái từ \"{}\" sang \"{}\".",
                    feedback_status_label_vi(&cur_status),
                    feedback_status_label_vi(ns)
                ),
            );
        }
        ns.clone()
    } else if visibility == "public" {
        "answered".to_string()
    } else {
        cur_status.clone()
    };

    let now = Utc::now();
    let msg_id = format!("fbm_{}", &Uuid::new_v4().simple().to_string()[..20]);

    let saved_msg = match sqlx::query(
        r#"
        INSERT INTO feedback_messages (id, ticket_id, author_user_id, author_role, visibility, body, canned_response_key, created_at)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
        RETURNING *
        "#,
    )
    .bind(&msg_id)
    .bind(id.trim())
    .bind(&actor.id)
    .bind(&actor.role)
    .bind(visibility)
    .bind(reply_body)
    .bind(body.canned_response_key.as_deref())
    .bind(now)
    .fetch_one(pool)
    .await
    {
        Ok(r) => map_message_row(&r),
        Err(_) => {
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "Không thể lưu phản hồi.",
            );
        }
    };

    let cur_first_resp: Option<DateTime<Utc>> =
        existing.try_get("first_response_at").ok().flatten();
    let cur_resolved: Option<DateTime<Utc>> = existing.try_get("resolved_at").ok().flatten();
    let first_response_at = if visibility == "public" {
        Some(cur_first_resp.unwrap_or(now))
    } else {
        cur_first_resp
    };
    let resolved_at = if next_status == "answered" || next_status == "closed" {
        Some(cur_resolved.unwrap_or(now))
    } else {
        cur_resolved
    };

    let _ = sqlx::query(
        r#"
        UPDATE feedback_tickets
        SET status = $2, first_response_at = $3, resolved_at = $4,
            assignee_id = COALESCE(assignee_id, $5), updated_at = $6
        WHERE id = $1
        "#,
    )
    .bind(id.trim())
    .bind(&next_status)
    .bind(first_response_at)
    .bind(resolved_at)
    .bind(&actor.id)
    .bind(now)
    .execute(pool)
    .await;

    let _ = append_admin_audit_log(
        pool,
        &actor.id,
        "feedback.ticket.reply",
        "feedback_ticket",
        Some(id.trim()),
        Some(json!({ "status": cur_status })),
        Some(json!({ "status": next_status, "visibility": visibility, "messageId": msg_id })),
        None,
    )
    .await;

    let author_user_id: Option<String> = existing.try_get("author_user_id").ok().flatten();
    if visibility == "public"
        && let Some(uid) = author_user_id
    {
        let ticket_code: String = existing.try_get("ticket_code").unwrap_or_default();
        let subject: String = existing.try_get("subject").unwrap_or_default();
        let excerpt: String = if reply_body.chars().count() > 140 {
            format!("{}...", reply_body.chars().take(137).collect::<String>())
        } else {
            reply_body.to_string()
        };
        let title = format!("Phản hồi mới cho phiếu {ticket_code}");
        let nbody = format!("{} đã trả lời \"{subject}\": \"{excerpt}\".", actor.email);
        let url = format!("/me?tab=feedback&ticketId={}", id.trim());
        let singleton_key = format!("feedback:reply:{}:{msg_id}", id.trim());
        let _ = sqlx::query(
            r#"
            INSERT INTO notifications (id, user_id, singleton_key, kind, title, body, url, created_at)
            VALUES ($1, $2, $3, 'feedback_replied', $4, $5, $6, $7)
            ON CONFLICT (singleton_key) DO NOTHING
            "#,
        )
        .bind(Uuid::new_v4().to_string())
        .bind(&uid)
        .bind(&singleton_key)
        .bind(&title)
        .bind(&nbody)
        .bind(&url)
        .bind(now)
        .execute(pool)
        .await;
    }

    match load_ticket_detail(pool, id.trim()).await {
        Ok(Some(ticket)) => api_json(
            StatusCode::CREATED,
            json!({ "ticket": ticket, "message": saved_msg }),
        ),
        _ => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Đã xảy ra lỗi hệ thống, vui lòng thử lại sau.",
        ),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromoteFaqBody {
    pub place_id: Option<String>,
    pub category: String,
    pub tags: Option<Vec<String>>,
    pub question: String,
    pub answer: String,
    pub published: Option<bool>,
}

/// `POST /api/feedback/{id}/promote-faq`
pub async fn post_feedback_promote_faq(
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<PromoteFaqBody>,
) -> Response {
    let state = get_state().await;
    let actor = match require_admin_bff_access(&state, &headers, &Method::POST, false, true).await {
        Ok(a) => a,
        Err(resp) => return resp,
    };

    if contains_email_pii(&body.question) || contains_email_pii(&body.answer) {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Nội dung FAQ không được chứa địa chỉ email cá nhân.",
        );
    }

    let pool = state.pool();
    let ticket = match sqlx::query("SELECT * FROM feedback_tickets WHERE id = $1 LIMIT 1")
        .bind(id.trim())
        .fetch_optional(pool)
        .await
    {
        Ok(Some(r)) => r,
        Ok(None) => {
            return api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Không tìm thấy phiếu phản hồi.",
            );
        }
        Err(_) => {
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "Đã xảy ra lỗi hệ thống, vui lòng thử lại sau.",
            );
        }
    };

    let status: String = ticket.try_get("status").unwrap_or_default();
    if status != "answered" && status != "closed" {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Chỉ có thể chuyển thành FAQ khi phiếu đã ở trạng thái Đã trả lời hoặc Đã đóng.",
        );
    }

    let now = Utc::now();
    let faq_id = format!("faq_{}", &Uuid::new_v4().simple().to_string()[..20]);
    let ctx_kind: String = ticket.try_get("context_kind").unwrap_or_default();
    let ctx_entity: Option<String> = ticket.try_get("context_entity_id").ok().flatten();
    let resolved_place_id = body.place_id.or_else(|| {
        if ctx_kind == "place" {
            ctx_entity
        } else {
            None
        }
    });
    let published = body.published.unwrap_or(true);
    let tags = json!(body.tags.unwrap_or_default());

    let faq_row = match sqlx::query(
        r#"
        INSERT INTO feedback_faq_items (id, source_ticket_id, place_id, category, tags, question, answer, published, promoted_by, created_at, updated_at)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
        RETURNING *
        "#,
    )
    .bind(&faq_id)
    .bind(id.trim())
    .bind(&resolved_place_id)
    .bind(&body.category)
    .bind(&tags)
    .bind(body.question.trim())
    .bind(body.answer.trim())
    .bind(published)
    .bind(&actor.id)
    .bind(now)
    .bind(now)
    .fetch_one(pool)
    .await
    {
        Ok(r) => r,
        Err(_) => {
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "Không thể tạo mục FAQ.",
            );
        }
    };

    let _ = sqlx::query(
        "UPDATE feedback_tickets SET promoted_faq_id = $2, updated_at = $3 WHERE id = $1",
    )
    .bind(id.trim())
    .bind(&faq_id)
    .bind(now)
    .execute(pool)
    .await;

    let _ = append_admin_audit_log(
        pool,
        &actor.id,
        "feedback.ticket.promote_faq",
        "feedback_ticket",
        Some(id.trim()),
        None,
        Some(json!({ "faqId": faq_id, "category": body.category, "published": published })),
        None,
    )
    .await;

    let created_at: DateTime<Utc> = faq_row.try_get("created_at").unwrap_or(now);
    let updated_at: DateTime<Utc> = faq_row.try_get("updated_at").unwrap_or(now);
    api_json(
        StatusCode::CREATED,
        json!({
            "faq": {
                "id": faq_row.try_get::<String, _>("id").unwrap_or_default(),
                "sourceTicketId": faq_row.try_get::<Option<String>, _>("source_ticket_id").ok().flatten(),
                "placeId": faq_row.try_get::<Option<String>, _>("place_id").ok().flatten(),
                "category": faq_row.try_get::<String, _>("category").unwrap_or_default(),
                "tags": faq_row.try_get::<Value, _>("tags").unwrap_or_else(|_| json!([])),
                "question": faq_row.try_get::<String, _>("question").unwrap_or_default(),
                "answer": faq_row.try_get::<String, _>("answer").unwrap_or_default(),
                "published": faq_row.try_get::<bool, _>("published").unwrap_or(true),
                "createdAt": created_at.to_rfc3339(),
                "updatedAt": updated_at.to_rfc3339(),
            }
        }),
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EscalateReportBody {
    pub target_type: String,
    pub target_id: String,
    pub reason: String,
    pub note: String,
}

/// `POST /api/feedback/{id}/escalate-report`
pub async fn post_feedback_escalate_report(
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<EscalateReportBody>,
) -> Response {
    let state = get_state().await;
    let actor = match require_admin_bff_access(&state, &headers, &Method::POST, false, true).await {
        Ok(a) => a,
        Err(resp) => return resp,
    };

    let pool = state.pool();
    let ticket =
        match sqlx::query("SELECT id, ticket_code FROM feedback_tickets WHERE id = $1 LIMIT 1")
            .bind(id.trim())
            .fetch_optional(pool)
            .await
        {
            Ok(Some(r)) => r,
            Ok(None) => {
                return api_error(
                    StatusCode::NOT_FOUND,
                    "NOT_FOUND",
                    "Không tìm thấy phiếu phản hồi.",
                );
            }
            Err(_) => {
                return api_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL_ERROR",
                    "Đã xảy ra lỗi hệ thống, vui lòng thử lại sau.",
                );
            }
        };

    let ticket_code: String = ticket.try_get("ticket_code").unwrap_or_default();
    let now = Utc::now();
    let report_id = format!("rep_{}", &Uuid::new_v4().simple().to_string()[..20]);
    let details = format!("[Chuyển từ phiếu {ticket_code}] {}", body.note.trim());

    if sqlx::query(
        r#"
        INSERT INTO ugc_reports (id, reporter_id, target_type, target_id, reason, details, status, created_at)
        VALUES ($1, $2, $3, $4, $5, $6, 'open', $7)
        "#,
    )
    .bind(&report_id)
    .bind(&actor.id)
    .bind(body.target_type.trim())
    .bind(body.target_id.trim())
    .bind(body.reason.trim())
    .bind(&details)
    .bind(now)
    .execute(pool)
    .await
    .is_err()
    {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Không thể tạo báo cáo vi phạm.",
        );
    }

    let _ = sqlx::query(
        "UPDATE feedback_tickets SET escalated_ugc_report_id = $2, updated_at = $3 WHERE id = $1",
    )
    .bind(id.trim())
    .bind(&report_id)
    .bind(now)
    .execute(pool)
    .await;

    let msg_id = format!("fbm_{}", &Uuid::new_v4().simple().to_string()[..20]);
    let internal_msg = format!(
        "Đã chuyển sang hàng đợi kiểm duyệt vi phạm (/moderation) với mã {report_id}. Lý do: {}",
        body.note.trim()
    );
    let _ = sqlx::query(
        r#"
        INSERT INTO feedback_messages (id, ticket_id, author_user_id, author_role, visibility, body, created_at)
        VALUES ($1, $2, $3, $4, 'internal', $5, $6)
        "#,
    )
    .bind(&msg_id)
    .bind(id.trim())
    .bind(&actor.id)
    .bind(&actor.role)
    .bind(&internal_msg)
    .bind(now)
    .execute(pool)
    .await;

    let _ = append_admin_audit_log(
        pool,
        &actor.id,
        "feedback.ticket.escalate_ugc_report",
        "feedback_ticket",
        Some(id.trim()),
        None,
        Some(json!({
            "ugcReportId": report_id,
            "targetType": body.target_type,
            "targetId": body.target_id,
            "reason": body.reason,
        })),
        None,
    )
    .await;

    api_json(
        StatusCode::CREATED,
        json!({
            "ticketId": id.trim(),
            "ugcReportId": report_id,
        }),
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FromUgcReportBody {
    pub source_ugc_report_id: String,
    #[serde(rename = "type")]
    pub fb_type: String,
    pub subject: String,
    pub body: String,
    pub context: Value,
}

/// `POST /api/feedback/from-ugc-report`
pub async fn post_feedback_from_ugc_report(
    headers: HeaderMap,
    Json(body): Json<FromUgcReportBody>,
) -> Response {
    let state = get_state().await;
    let actor = match require_admin_bff_access(&state, &headers, &Method::POST, false, true).await {
        Ok(a) => a,
        Err(resp) => return resp,
    };

    let pool = state.pool();
    let report = match sqlx::query("SELECT id, reporter_id FROM ugc_reports WHERE id = $1 LIMIT 1")
        .bind(body.source_ugc_report_id.trim())
        .fetch_optional(pool)
        .await
    {
        Ok(Some(r)) => r,
        Ok(None) => {
            return api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Không tìm thấy báo cáo vi phạm nguồn.",
            );
        }
        Err(_) => {
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "Đã xảy ra lỗi hệ thống, vui lòng thử lại sau.",
            );
        }
    };

    let report_id: String = report.try_get("id").unwrap_or_default();
    let reporter_id: String = report.try_get("reporter_id").unwrap_or_default();
    let now = Utc::now();
    let id = format!("fb_{}", &Uuid::new_v4().simple().to_string()[..20]);
    let code_suffix = Uuid::new_v4().simple().to_string()[..6].to_uppercase();
    let ticket_code = format!("FB-{}-{code_suffix}", now.format("%Y"));
    let category = resolve_default_feedback_category(&body.fb_type);
    let sla_hours = resolve_feedback_sla_hours(&body.fb_type, "normal");
    let sla_due_at = now + chrono::Duration::hours(sla_hours as i64);

    let ctx_kind = body
        .context
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("general");
    let ctx_entity_id = match ctx_kind {
        "place" => body.context.get("placeId").and_then(Value::as_str),
        "trip" => body.context.get("tripId").and_then(Value::as_str),
        "post" => body.context.get("postId").and_then(Value::as_str),
        _ => None,
    };
    let page_path = body
        .context
        .get("pagePath")
        .and_then(Value::as_str)
        .unwrap_or("/");

    if sqlx::query(
        r#"
        INSERT INTO feedback_tickets (
            id, ticket_code, type, status, priority, category, tags, subject, body,
            context_kind, context_entity_id, page_path, author_user_id, assignee_id,
            sla_target_hours, sla_due_at, source_ugc_report_id, created_at, updated_at
        ) VALUES ($1, $2, $3, 'triaged', 'normal', $4, '[]'::jsonb, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16)
        "#,
    )
    .bind(&id)
    .bind(&ticket_code)
    .bind(&body.fb_type)
    .bind(category)
    .bind(body.subject.trim())
    .bind(body.body.trim())
    .bind(ctx_kind)
    .bind(ctx_entity_id)
    .bind(page_path)
    .bind(&reporter_id)
    .bind(&actor.id)
    .bind(sla_hours)
    .bind(sla_due_at)
    .bind(&report_id)
    .bind(now)
    .bind(now)
    .execute(pool)
    .await
    .is_err()
    {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Không thể tạo phiếu phản hồi từ báo cáo vi phạm.",
        );
    }

    let _ = sqlx::query(
        "UPDATE ugc_reports SET status = 'dismissed', reviewed_by = $2, reviewed_at = $3, resolution_note = $4 WHERE id = $1",
    )
    .bind(&report_id)
    .bind(&actor.id)
    .bind(now)
    .bind(format!("Chuyển sang hàng đợi Feedback ({ticket_code})."))
    .execute(pool)
    .await;

    let _ = append_admin_audit_log(
        pool,
        &actor.id,
        "feedback.ticket.from_ugc_report",
        "feedback_ticket",
        Some(&id),
        None,
        Some(json!({ "sourceUgcReportId": report_id, "ticketCode": ticket_code })),
        None,
    )
    .await;

    match load_ticket_detail(pool, &id).await {
        Ok(Some(ticket)) => api_json(StatusCode::CREATED, json!({ "ticket": ticket })),
        _ => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Đã xảy ra lỗi hệ thống, vui lòng thử lại sau.",
        ),
    }
}
