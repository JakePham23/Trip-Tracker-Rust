use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use axum::body::{Body, to_bytes};
use axum::extract::Request;
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::Response;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use hmac::{Hmac, Mac};
use serde_json::{Value, json};
use sha2::Sha256;
use sqlx::{PgPool, Postgres, Row, Transaction};
use tokio::fs;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::BroadcastStream;
use uuid::Uuid;

use crate::http::{
    AuthUser, api_error, api_json, apply_rate_limit_headers, apply_security_headers,
    authenticate_request, check_csrf, enforce_rate_limit, require_auth,
};
use crate::state::{AppState, get_state};

type HmacSha256 = Hmac<Sha256>;

const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;
const MAX_PHOTO_UPLOAD_BYTES: usize = 10 * 1024 * 1024;
const DAILY_PHOTO_UPLOAD_LIMIT: i64 = 30;

const EXPENSE_CATEGORIES: &[&str] = &[
    "an-uong",
    "di-chuyen",
    "luu-tru",
    "ve-tham-quan",
    "mua-sam",
    "khac",
];

const CHECKLIST_CATEGORIES: &[&str] = &[
    "trang-phuc",
    "giay-to",
    "y-te",
    "thiet-bi",
    "do-chung",
    "binh-minh",
];

pub async fn handle(route_key: &str, params: HashMap<String, String>, req: Request) -> Response {
    let norm_key = route_key.replace('{', "[").replace('}', "]");
    let route_key = norm_key.as_str();
    let state = get_state().await;
    let headers = req.headers().clone();
    let method = req.method().clone();
    let uri = req.uri().clone();

    let requires_csrf = !matches!(
        route_key,
        "GET /api/media/[photoId]"
            | "GET /api/invites/[token]"
            | "GET /api/share/[token]"
            | "GET /api/share/[token]/events"
    );
    let policy = policy_for_route(route_key);
    let rl_max: u32 = if requires_csrf { 600 } else { 300 };
    let rl_headers = match enforce_rate_limit(&state, policy, &headers, rl_max, 60).await {
        Ok((rem, reset)) => Some((rl_max, rem, reset)),
        Err(resp) => return resp,
    };

    if requires_csrf && let Err(resp) = check_csrf(&headers, &method, &state.config.web_app_url) {
        return with_rl(resp, rl_headers);
    }

    let resp = match route_key {
        "GET /api/trips/[id]/expenses" => {
            handle_expenses_list(&state, &headers, param(&params, "id")).await
        }
        "POST /api/trips/[id]/expenses" => {
            handle_expenses_create(&state, &headers, param(&params, "id"), req).await
        }
        "PATCH /api/trips/[id]/expenses/[expenseId]" => {
            handle_expenses_update(
                &state,
                &headers,
                param(&params, "id"),
                param(&params, "expenseId"),
                req,
            )
            .await
        }
        "DELETE /api/trips/[id]/expenses/[expenseId]" => {
            handle_expenses_delete(
                &state,
                &headers,
                param(&params, "id"),
                param(&params, "expenseId"),
            )
            .await
        }
        "GET /api/trips/[id]/checklist" => {
            handle_checklist_list(&state, &headers, param(&params, "id")).await
        }
        "POST /api/trips/[id]/checklist" => {
            handle_checklist_create(&state, &headers, param(&params, "id"), req).await
        }
        "PATCH /api/trips/[id]/checklist/[itemId]" => {
            handle_checklist_update(
                &state,
                &headers,
                param(&params, "id"),
                param(&params, "itemId"),
                req,
            )
            .await
        }
        "DELETE /api/trips/[id]/checklist/[itemId]" => {
            handle_checklist_delete(
                &state,
                &headers,
                param(&params, "id"),
                param(&params, "itemId"),
            )
            .await
        }
        "POST /api/trips/[id]/checklist/template" => {
            handle_checklist_template(&state, &headers, param(&params, "id"), req).await
        }
        "GET /api/trips/[id]/photos" => {
            handle_photos_list(&state, &headers, &uri, param(&params, "id")).await
        }
        "POST /api/trips/[id]/photos" => {
            handle_photos_upload(&state, &headers, param(&params, "id"), req).await
        }
        "DELETE /api/trips/[id]/photos/[photoId]" => {
            handle_photos_delete(
                &state,
                &headers,
                param(&params, "id"),
                param(&params, "photoId"),
            )
            .await
        }
        "GET /api/media/[photoId]" => {
            handle_media_get(&state, &headers, &uri, param(&params, "photoId")).await
        }
        "GET /api/trips/[id]/members" => {
            handle_members_list(&state, &headers, param(&params, "id")).await
        }
        "DELETE /api/trips/[id]/members/me" => {
            handle_members_leave(&state, &headers, param(&params, "id")).await
        }
        "PATCH /api/trips/[id]/members/[userId]" => {
            handle_members_update_role(
                &state,
                &headers,
                param(&params, "id"),
                param(&params, "userId"),
                req,
            )
            .await
        }
        "DELETE /api/trips/[id]/members/[userId]" => {
            handle_members_remove(
                &state,
                &headers,
                param(&params, "id"),
                param(&params, "userId"),
            )
            .await
        }
        "GET /api/trips/[id]/invites" => {
            handle_invites_list(&state, &headers, param(&params, "id")).await
        }
        "POST /api/trips/[id]/invites" => {
            handle_invites_create(&state, &headers, param(&params, "id"), req).await
        }
        "DELETE /api/trips/[id]/invites/[inviteId]" => {
            handle_invites_revoke(
                &state,
                &headers,
                param(&params, "id"),
                param(&params, "inviteId"),
            )
            .await
        }
        "GET /api/invites/[token]" => handle_invite_preview(&state, param(&params, "token")).await,
        "POST /api/invites/[token]" => {
            handle_invite_accept(&state, &headers, param(&params, "token")).await
        }
        "GET /api/trips/[id]/share" => {
            handle_share_get(&state, &headers, param(&params, "id")).await
        }
        "PATCH /api/trips/[id]/share" => {
            handle_share_update(&state, &headers, param(&params, "id"), req).await
        }
        "GET /api/trips/[id]/share/links" => {
            handle_share_links_list(&state, &headers, param(&params, "id")).await
        }
        "POST /api/trips/[id]/share/links" => {
            handle_share_links_create(&state, &headers, param(&params, "id"), req).await
        }
        "DELETE /api/trips/[id]/share/links/[linkId]" => {
            handle_share_links_revoke(
                &state,
                &headers,
                param(&params, "id"),
                param(&params, "linkId"),
            )
            .await
        }
        "GET /api/share/[token]" => {
            handle_share_get_by_token(&state, param(&params, "token")).await
        }
        "GET /api/share/[token]/events" => {
            handle_share_events(&state, &headers, &uri, param(&params, "token")).await
        }
        "POST /api/share/[token]/fork" => {
            handle_share_fork(&state, &headers, param(&params, "token")).await
        }
        _ => api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Không tìm thấy đường dẫn API yêu cầu.",
        ),
    };

    with_rl(resp, rl_headers)
}

fn policy_for_route(route_key: &str) -> &'static str {
    match route_key {
        "GET /api/trips/[id]/expenses" => "trip.expenses.list",
        "POST /api/trips/[id]/expenses" => "trip.expenses.create",
        "PATCH /api/trips/[id]/expenses/[expenseId]" => "trip.expenses.update",
        "DELETE /api/trips/[id]/expenses/[expenseId]" => "trip.expenses.delete",
        "GET /api/trips/[id]/checklist" => "trip.checklist.list",
        "POST /api/trips/[id]/checklist" => "trip.checklist.create",
        "PATCH /api/trips/[id]/checklist/[itemId]" => "trip.checklist.update",
        "DELETE /api/trips/[id]/checklist/[itemId]" => "trip.checklist.delete",
        "POST /api/trips/[id]/checklist/template" => "trip.checklist.apply_template",
        "GET /api/trips/[id]/photos" => "trip.photos.list",
        "POST /api/trips/[id]/photos" => "trip.photos.upload",
        "DELETE /api/trips/[id]/photos/[photoId]" => "trip.photos.delete",
        "GET /api/media/[photoId]" => "media.get",
        "GET /api/trips/[id]/members" => "trip.members.list",
        "DELETE /api/trips/[id]/members/me" => "trip.members.leave",
        "PATCH /api/trips/[id]/members/[userId]" => "trip.members.update_role",
        "DELETE /api/trips/[id]/members/[userId]" => "trip.members.remove",
        "GET /api/trips/[id]/invites" => "trip.invites.list",
        "POST /api/trips/[id]/invites" => "trip.invites.create",
        "DELETE /api/trips/[id]/invites/[inviteId]" => "trip.invites.revoke",
        "GET /api/invites/[token]" => "invites.preview",
        "POST /api/invites/[token]" => "invites.accept",
        "GET /api/trips/[id]/share" => "trip.share.get",
        "PATCH /api/trips/[id]/share" => "trip.share.update",
        "GET /api/trips/[id]/share/links" => "trip.share_links.list",
        "POST /api/trips/[id]/share/links" => "trip.share_links.create",
        "DELETE /api/trips/[id]/share/links/[linkId]" => "trip.share_links.revoke",
        "GET /api/share/[token]" => "share.get",
        "GET /api/share/[token]/events" => "share.events.stream",
        "POST /api/share/[token]/fork" => "share.fork",
        _ => "api.unknown",
    }
}

fn with_rl(mut resp: Response, rl: Option<(u32, u32, u64)>) -> Response {
    if let Some((limit, remaining, reset)) = rl {
        apply_rate_limit_headers(resp.headers_mut(), limit, remaining, reset);
    }
    resp
}

fn param<'a>(params: &'a HashMap<String, String>, key: &str) -> &'a str {
    params.get(key).map(|s| s.as_str()).unwrap_or("")
}

fn query_param(uri: &axum::http::Uri, key: &str) -> Option<String> {
    let q = uri.query()?;
    for (k, v) in url::form_urlencoded::parse(q.as_bytes()) {
        if k == key {
            return Some(v.into_owned());
        }
    }
    None
}

async fn read_json_body(req: Request) -> Result<Value, Response> {
    let bytes = to_bytes(req.into_body(), MAX_BODY_BYTES)
        .await
        .map_err(|_| {
            api_error(
                StatusCode::BAD_REQUEST,
                "INVALID_JSON",
                "Nội dung yêu cầu quá lớn hoặc không thể đọc.",
            )
        })?;
    if bytes.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice(&bytes).map_err(|_| {
        api_error(
            StatusCode::BAD_REQUEST,
            "INVALID_JSON",
            "Dữ liệu JSON không hợp lệ.",
        )
    })
}

fn is_email_verification_required() -> bool {
    if let Ok(v) = std::env::var("REQUIRE_EMAIL_VERIFICATION") {
        return v == "true" || v == "1";
    }
    std::env::var("NODE_ENV").is_ok_and(|v| v == "production")
}

fn assert_verified_user(user: &AuthUser) -> Result<(), Response> {
    if is_email_verification_required() && !user.email_verified {
        return Err(api_error(
            StatusCode::FORBIDDEN,
            "EMAIL_NOT_VERIFIED",
            "Vui lòng xác minh địa chỉ email trước khi thực hiện thao tác ghi dữ liệu.",
        ));
    }
    Ok(())
}

fn db_err(err: sqlx::Error) -> Response {
    tracing::error!(error = %err, "database query error");
    api_error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "INTERNAL_ERROR",
        "Đã xảy ra lỗi hệ thống. Vui lòng thử lại sau.",
    )
}

fn format_vnd(amount: i64) -> String {
    let neg = amount < 0;
    let digits = amount.abs().to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3 + 4);
    for (i, ch) in digits.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push('.');
        }
        out.push(ch);
    }
    let formatted: String = out.chars().rev().collect();
    if neg {
        format!("-{formatted} ₫")
    } else {
        format!("{formatted} ₫")
    }
}

// ─── Trip Loading & Authorization ────────────────────────────────────────────

#[derive(Debug, Clone)]
struct TripRow {
    id: String,
    owner_id: String,
    name: String,
    start_date: Option<String>,
    departure: Option<String>,
    timezone: String,
    budget: Option<i32>,
    status: String,
    visibility: String,
    share_token_hash: Option<String>,
    share_token_encrypted: Option<String>,
    hide_costs_in_share: bool,
    hide_lodging_in_share: bool,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

async fn load_trip_row(pool: &PgPool, trip_id: &str) -> Result<Option<TripRow>, Response> {
    let row = sqlx::query(
        r#"
        SELECT id, owner_id, name, start_date, departure, timezone, budget, status,
               visibility, share_token_hash, share_token_encrypted,
               hide_costs_in_share, hide_lodging_in_share, created_at, updated_at
        FROM trips
        WHERE id = $1 AND deleted_at IS NULL
        LIMIT 1
        "#,
    )
    .bind(trip_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;

    Ok(row.map(|r| row_to_trip(&r)))
}

fn row_to_trip(r: &sqlx::postgres::PgRow) -> TripRow {
    TripRow {
        id: r.get("id"),
        owner_id: r.get("owner_id"),
        name: r.get("name"),
        start_date: r.get("start_date"),
        departure: r.get("departure"),
        timezone: r.get("timezone"),
        budget: r.get("budget"),
        status: r.get("status"),
        visibility: r.get("visibility"),
        share_token_hash: r.get("share_token_hash"),
        share_token_encrypted: r.get("share_token_encrypted"),
        hide_costs_in_share: r.get("hide_costs_in_share"),
        hide_lodging_in_share: r.get("hide_lodging_in_share"),
        created_at: r.get("created_at"),
        updated_at: r.get("updated_at"),
    }
}

async fn load_scoped_trip(
    pool: &PgPool,
    trip_id: &str,
    user: &AuthUser,
) -> Result<(TripRow, Option<String>, &'static str), Response> {
    let row = sqlx::query(
        r#"
        SELECT t.id, t.owner_id, t.name, t.start_date, t.departure, t.timezone, t.budget, t.status,
               t.visibility, t.share_token_hash, t.share_token_encrypted,
               t.hide_costs_in_share, t.hide_lodging_in_share, t.created_at, t.updated_at,
               tm.role AS member_role
        FROM trips t
        LEFT JOIN trip_members tm ON tm.trip_id = t.id AND tm.user_id = $2
        WHERE t.id = $1 AND t.deleted_at IS NULL
        LIMIT 1
        "#,
    )
    .bind(trip_id)
    .bind(&user.id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;

    let Some(r) = row else {
        return Err(api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Không tìm thấy chuyến đi.",
        ));
    };

    let trip = row_to_trip(&r);
    let member_role: Option<String> = r.get("member_role");
    let membership_role = if trip.owner_id == user.id {
        Some("owner".to_string())
    } else {
        member_role
    };

    let can_read = membership_role.is_some() || trip.visibility == "public" || user.role == "admin";

    if !can_read {
        return Err(api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Không tìm thấy chuyến đi.",
        ));
    }

    let effective_role: &'static str = match membership_role.as_deref() {
        Some("owner") => "owner",
        Some("editor") => "editor",
        Some("viewer") => "viewer",
        _ => {
            if user.role == "admin" {
                "admin_support"
            } else {
                "stranger"
            }
        }
    };

    Ok((trip, membership_role, effective_role))
}

async fn require_trip_member(
    pool: &PgPool,
    trip_id: &str,
    user: &AuthUser,
    forbidden_msg: &str,
) -> Result<(TripRow, &'static str), Response> {
    let (trip, _membership, effective_role) = load_scoped_trip(pool, trip_id, user).await?;
    if !matches!(effective_role, "owner" | "editor" | "viewer") {
        return Err(api_error(StatusCode::FORBIDDEN, "FORBIDDEN", forbidden_msg));
    }
    Ok((trip, effective_role))
}

fn can_edit_trip(effective_role: &str) -> bool {
    matches!(effective_role, "owner" | "editor")
}

fn can_manage_members(user: &AuthUser, trip: &TripRow) -> bool {
    trip.owner_id == user.id || user.role == "admin"
}

async fn load_trip_participants(
    pool: &PgPool,
    trip: &TripRow,
) -> Result<Vec<(String, String)>, Response> {
    let member_rows = sqlx::query("SELECT user_id FROM trip_members WHERE trip_id = $1")
        .bind(&trip.id)
        .fetch_all(pool)
        .await
        .map_err(db_err)?;

    let mut id_set = HashSet::new();
    id_set.insert(trip.owner_id.clone());
    for r in member_rows {
        let uid: String = r.get("user_id");
        id_set.insert(uid);
    }
    let user_ids: Vec<String> = id_set.into_iter().collect();
    if user_ids.is_empty() {
        return Ok(Vec::new());
    }

    let user_rows = sqlx::query("SELECT id, display_name, username FROM users WHERE id = ANY($1)")
        .bind(&user_ids)
        .fetch_all(pool)
        .await
        .map_err(db_err)?;

    let mut name_map: HashMap<String, String> = HashMap::new();
    for r in user_rows {
        let id: String = r.get("id");
        let dn: String = r.get("display_name");
        let un: String = r.get("username");
        name_map.insert(id, if dn.is_empty() { un } else { dn });
    }

    let mut participants: Vec<(String, String)> = user_ids
        .into_iter()
        .map(|uid| {
            let name = name_map.get(&uid).cloned().unwrap_or_else(|| uid.clone());
            (uid, name)
        })
        .collect();
    participants.sort_by_key(|a| a.1.to_lowercase());
    Ok(participants)
}

async fn record_trip_activity(
    state: &AppState,
    trip_id: &str,
    actor_id: &str,
    event_type: &str,
    summary: &str,
    payload: Value,
) {
    let id = Uuid::new_v4().to_string();
    let res = sqlx::query(
        r#"
        INSERT INTO activity_log (id, trip_id, actor_id, event_type, summary, payload)
        VALUES ($1, $2, $3, $4, $5, $6)
        RETURNING seq, created_at
        "#,
    )
    .bind(&id)
    .bind(trip_id)
    .bind(actor_id)
    .bind(event_type)
    .bind(summary)
    .bind(&payload)
    .fetch_optional(state.pool())
    .await;

    if let Ok(Some(row)) = res {
        let seq: i32 = row.get("seq");
        let created_at: DateTime<Utc> = row.get("created_at");
        crate::services::realtime::publish(
            state,
            crate::services::realtime::RealtimeEnvelope::new(
                format!("trip:{trip_id}"),
                "activity",
                json!({
                    "seq": seq,
                    "id": id,
                    "tripId": trip_id,
                    "actorId": actor_id,
                    "eventType": event_type,
                    "summary": summary,
                    "payload": payload,
                    "createdAt": created_at.to_rfc3339(),
                }),
            )
            .with_id(seq as i64)
            .with_trip_id(trip_id),
        );
    }
}

#[allow(clippy::too_many_arguments)]
async fn record_audit_log_tx(
    tx: &mut Transaction<'_, Postgres>,
    user_id: &str,
    action: &str,
    resource_type: &str,
    resource_id: &str,
    outcome: &str,
    before_json: Option<Value>,
    after_json: Option<Value>,
    metadata: Option<Value>,
) {
    let _ = sqlx::query(
        r#"
        INSERT INTO audit_log (id, user_id, action, resource_type, resource_id, outcome, before_json, after_json, metadata)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
        "#,
    )
    .bind(Uuid::new_v4().to_string())
    .bind(user_id)
    .bind(action)
    .bind(resource_type)
    .bind(resource_id)
    .bind(outcome)
    .bind(before_json)
    .bind(after_json)
    .bind(metadata)
    .execute(&mut **tx)
    .await;
}

// ─── Expenses Handlers ───────────────────────────────────────────────────────

async fn build_expenses_overview(pool: &PgPool, trip: &TripRow) -> Result<Value, Response> {
    let participants = load_trip_participants(pool, trip).await?;
    let expense_rows = sqlx::query(
        r#"
        SELECT id, trip_id, stop_id, paid_by_user_id, title, category, amount_vnd,
               split_mode, note, spent_at, created_by, created_at, updated_at
        FROM expenses
        WHERE trip_id = $1
        ORDER BY spent_at DESC, created_at DESC
        "#,
    )
    .bind(&trip.id)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let expense_ids: Vec<String> = expense_rows.iter().map(|r| r.get("id")).collect();
    let split_rows = if expense_ids.is_empty() {
        Vec::new()
    } else {
        sqlx::query(
            "SELECT expense_id, user_id, amount_vnd FROM expense_splits WHERE expense_id = ANY($1)",
        )
        .bind(&expense_ids)
        .fetch_all(pool)
        .await
        .map_err(db_err)?
    };

    let mut user_ids_set = HashSet::new();
    for (uid, _) in &participants {
        user_ids_set.insert(uid.clone());
    }
    for r in &expense_rows {
        user_ids_set.insert(r.get("paid_by_user_id"));
    }
    for r in &split_rows {
        user_ids_set.insert(r.get("user_id"));
    }
    let user_ids: Vec<String> = user_ids_set.into_iter().collect();

    let mut name_map: HashMap<String, String> = HashMap::new();
    if !user_ids.is_empty() {
        let u_rows = sqlx::query("SELECT id, display_name, username FROM users WHERE id = ANY($1)")
            .bind(&user_ids)
            .fetch_all(pool)
            .await
            .map_err(db_err)?;
        for u in u_rows {
            let id: String = u.get("id");
            let dn: String = u.get("display_name");
            let un: String = u.get("username");
            name_map.insert(id, if dn.is_empty() { un } else { dn });
        }
    }

    let mut splits_by_expense: HashMap<String, Vec<(String, String, i64)>> = HashMap::new();
    for s in split_rows {
        let eid: String = s.get("expense_id");
        let uid: String = s.get("user_id");
        let amt: i32 = s.get("amount_vnd");
        let dname = name_map.get(&uid).cloned().unwrap_or_else(|| uid.clone());
        splits_by_expense
            .entry(eid)
            .or_default()
            .push((uid, dname, amt as i64));
    }

    let mut paid_map: HashMap<String, i64> = HashMap::new();
    let mut owed_map: HashMap<String, i64> = HashMap::new();
    for (uid, dn) in &participants {
        name_map.entry(uid.clone()).or_insert_with(|| dn.clone());
        paid_map.insert(uid.clone(), 0);
        owed_map.insert(uid.clone(), 0);
    }

    let mut total_spent: i64 = 0;
    let mut expense_dtos: Vec<Value> = Vec::with_capacity(expense_rows.len());

    for r in &expense_rows {
        let eid: String = r.get("id");
        let paid_by: String = r.get("paid_by_user_id");
        let amt: i32 = r.get("amount_vnd");
        let amt64 = amt as i64;
        total_spent += amt64;
        *paid_map.entry(paid_by.clone()).or_insert(0) += amt64;

        let mut sp = splits_by_expense.remove(&eid).unwrap_or_default();
        sp.sort_by_key(|a| a.1.to_lowercase());
        for (suid, _, samt) in &sp {
            *owed_map.entry(suid.clone()).or_insert(0) += *samt;
        }

        let splits_json: Vec<Value> = sp
            .into_iter()
            .map(|(uid, dname, samt)| {
                json!({
                    "userId": uid,
                    "displayName": dname,
                    "amountVnd": samt,
                })
            })
            .collect();

        let paid_by_name = name_map
            .get(&paid_by)
            .cloned()
            .unwrap_or_else(|| paid_by.clone());
        let spent_at: DateTime<Utc> = r.get("spent_at");
        let created_at: DateTime<Utc> = r.get("created_at");
        let updated_at: DateTime<Utc> = r.get("updated_at");

        expense_dtos.push(json!({
            "id": eid,
            "tripId": r.get::<String, _>("trip_id"),
            "stopId": r.get::<Option<String>, _>("stop_id"),
            "paidByUserId": paid_by,
            "paidByDisplayName": paid_by_name,
            "title": r.get::<String, _>("title"),
            "category": r.get::<String, _>("category"),
            "amountVnd": amt64,
            "splitMode": r.get::<String, _>("split_mode"),
            "note": r.get::<Option<String>, _>("note"),
            "spentAt": spent_at.to_rfc3339(),
            "splits": splits_json,
            "createdBy": r.get::<String, _>("created_by"),
            "createdAt": created_at.to_rfc3339(),
            "updatedAt": updated_at.to_rfc3339(),
        }));
    }

    let mut all_ids: Vec<String> = name_map.keys().cloned().collect();
    all_ids.sort();
    let mut balances: Vec<(String, String, i64, i64, i64)> = all_ids
        .into_iter()
        .map(|uid| {
            let paid = *paid_map.get(&uid).unwrap_or(&0);
            let owed = *owed_map.get(&uid).unwrap_or(&0);
            let dn = name_map.get(&uid).cloned().unwrap_or_else(|| uid.clone());
            (uid, dn, paid, owed, paid - owed)
        })
        .collect();
    balances.sort_by(|a, b| {
        b.4.cmp(&a.4)
            .then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase()))
    });

    let net_sum: i64 = balances.iter().map(|b| b.4).sum();

    let mut debtors: Vec<(String, String, i64)> = balances
        .iter()
        .filter(|b| b.4 < 0)
        .map(|b| (b.0.clone(), b.1.clone(), -b.4))
        .collect();
    let mut creditors: Vec<(String, String, i64)> = balances
        .iter()
        .filter(|b| b.4 > 0)
        .map(|b| (b.0.clone(), b.1.clone(), b.4))
        .collect();

    let mut transfers: Vec<Value> = Vec::new();
    while !debtors.is_empty() && !creditors.is_empty() {
        debtors.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
        creditors.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
        let transfer_amt = debtors[0].2.min(creditors[0].2);
        if transfer_amt <= 0 {
            break;
        }
        transfers.push(json!({
            "fromUserId": debtors[0].0,
            "fromDisplayName": debtors[0].1,
            "toUserId": creditors[0].0,
            "toDisplayName": creditors[0].1,
            "amountVnd": transfer_amt,
        }));
        debtors[0].2 -= transfer_amt;
        creditors[0].2 -= transfer_amt;
        if debtors[0].2 == 0 {
            debtors.remove(0);
        }
        if creditors[0].2 == 0 {
            creditors.remove(0);
        }
    }

    let balances_json: Vec<Value> = balances
        .into_iter()
        .map(|(uid, dn, paid, owed, net)| {
            json!({
                "userId": uid,
                "displayName": dn,
                "paidVnd": paid,
                "owedVnd": owed,
                "netVnd": net,
            })
        })
        .collect();

    let participants_json: Vec<Value> = participants
        .into_iter()
        .map(|(uid, dn)| json!({ "userId": uid, "displayName": dn }))
        .collect();

    Ok(json!({
        "expenses": expense_dtos,
        "settlement": {
            "totalSpentVnd": total_spent,
            "expenseCount": expense_rows.len(),
            "balances": balances_json,
            "transfers": transfers,
            "netSumVnd": net_sum,
        },
        "participants": participants_json,
    }))
}

struct ParsedExpenseInput {
    title: String,
    category: String,
    amount_vnd: i32,
    paid_by_user_id: String,
    split_mode: String,
    splits: Vec<(String, i32)>,
    stop_id: Option<String>,
    note: Option<String>,
    spent_at: Option<DateTime<Utc>>,
}

fn parse_expense_input(body: &Value) -> Result<ParsedExpenseInput, Response> {
    let title = body
        .get("title")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    if title.is_empty() {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Vui lòng nhập tên khoản chi.",
        ));
    }
    if title.chars().count() > 160 {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Tên khoản chi tối đa 160 ký tự.",
        ));
    }

    let category = body
        .get("category")
        .and_then(|v| v.as_str())
        .unwrap_or("khac")
        .to_string();
    if !EXPENSE_CATEGORIES.contains(&category.as_str()) {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Danh mục chi phí không hợp lệ.",
        ));
    }

    let amount_vnd = body
        .get("amountVnd")
        .and_then(|v| v.as_i64().or_else(|| v.as_str()?.parse::<i64>().ok()))
        .unwrap_or(0);
    if amount_vnd < 1 {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Số tiền khoản chi phải lớn hơn 0 VND.",
        ));
    }
    if amount_vnd > 2_000_000_000 {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Số tiền vượt quá giới hạn cho phép.",
        ));
    }
    let amount_i32 = amount_vnd as i32;

    let paid_by_user_id = body
        .get("paidByUserId")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Vui lòng chọn người đã trả tiền.",
            )
        })?;

    let split_mode = body
        .get("splitMode")
        .and_then(|v| v.as_str())
        .unwrap_or("equal")
        .to_string();
    if split_mode != "equal" && split_mode != "custom" {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Chế độ chia tiền không hợp lệ.",
        ));
    }

    let computed_splits: Vec<(String, i32)> = if split_mode == "equal" {
        let p_ids: Vec<String> = body
            .get("participantUserIds")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        if p_ids.is_empty() {
            return Err(api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Vui lòng chọn ít nhất 1 thành viên tham gia chia đều.",
            ));
        }
        let unique: HashSet<&String> = p_ids.iter().collect();
        if unique.len() != p_ids.len() {
            return Err(api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Danh sách thành viên chia đều không được trùng lặp.",
            ));
        }
        let n = p_ids.len() as i32;
        let base = amount_i32 / n;
        let rem = amount_i32 - base * n;
        p_ids
            .into_iter()
            .enumerate()
            .map(|(i, uid)| (uid, base + if (i as i32) < rem { 1 } else { 0 }))
            .collect()
    } else {
        let arr = body
            .get("splits")
            .and_then(|v| v.as_array())
            .ok_or_else(|| {
                api_error(
                    StatusCode::BAD_REQUEST,
                    "VALIDATION_ERROR",
                    "Vui lòng nhập phần chia cho ít nhất 1 thành viên.",
                )
            })?;
        if arr.is_empty() {
            return Err(api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Vui lòng nhập phần chia cho ít nhất 1 thành viên.",
            ));
        }
        let mut seen = HashSet::new();
        let mut sum: i64 = 0;
        let mut out = Vec::with_capacity(arr.len());
        for item in arr {
            let uid = item
                .get("userId")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    api_error(
                        StatusCode::BAD_REQUEST,
                        "VALIDATION_ERROR",
                        "Thiếu thông tin thành viên chia tiền.",
                    )
                })?
                .to_string();
            if !seen.insert(uid.clone()) {
                return Err(api_error(
                    StatusCode::BAD_REQUEST,
                    "VALIDATION_ERROR",
                    "Mỗi thành viên chỉ xuất hiện một lần trong phần chia tùy chỉnh.",
                ));
            }
            let amt = item
                .get("amountVnd")
                .and_then(|v| v.as_i64().or_else(|| v.as_str()?.parse::<i64>().ok()))
                .ok_or_else(|| {
                    api_error(
                        StatusCode::BAD_REQUEST,
                        "VALIDATION_ERROR",
                        "Số tiền chia phải là số nguyên VND.",
                    )
                })?;
            if amt < 0 {
                return Err(api_error(
                    StatusCode::BAD_REQUEST,
                    "VALIDATION_ERROR",
                    "Số tiền chia không được âm.",
                ));
            }
            sum += amt;
            out.push((uid, amt as i32));
        }
        if sum != amount_vnd {
            return Err(api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                &format!(
                    "Tổng các phần chia ({}) phải bằng đúng số tiền khoản chi ({}).",
                    format_vnd(sum),
                    format_vnd(amount_vnd)
                ),
            ));
        }
        out
    };

    let stop_id = body
        .get("stopId")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .filter(|s| !s.is_empty());

    let note = body
        .get("note")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let spent_at = body
        .get("spentAt")
        .and_then(|v| v.as_str())
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc));

    Ok(ParsedExpenseInput {
        title,
        category,
        amount_vnd: amount_i32,
        paid_by_user_id,
        split_mode,
        splits: computed_splits,
        stop_id,
        note,
        spent_at,
    })
}

async fn validate_expense_refs(
    pool: &PgPool,
    trip: &TripRow,
    input: &ParsedExpenseInput,
) -> Result<(), Response> {
    let participants = load_trip_participants(pool, trip).await?;
    let valid_ids: HashSet<String> = participants.into_iter().map(|(id, _)| id).collect();
    if !valid_ids.contains(&input.paid_by_user_id) {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Người trả tiền phải là thành viên thuộc chuyến đi này.",
        ));
    }
    for (uid, _) in &input.splits {
        if !valid_ids.contains(uid) {
            return Err(api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Chỉ có thể chia chi phí cho thành viên thuộc chuyến đi này.",
            ));
        }
    }
    if let Some(ref sid) = input.stop_id {
        let exists = sqlx::query("SELECT id FROM stops WHERE id = $1 AND trip_id = $2 LIMIT 1")
            .bind(sid)
            .bind(&trip.id)
            .fetch_optional(pool)
            .await
            .map_err(db_err)?;
        if exists.is_none() {
            return Err(api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Điểm dừng gắn kèm không thuộc chuyến đi này.",
            ));
        }
    }
    Ok(())
}

async fn handle_expenses_list(state: &AppState, headers: &HeaderMap, trip_id: &str) -> Response {
    let user = match require_auth(state, headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let (trip, _) = match require_trip_member(
        state.pool(),
        trip_id,
        &user,
        "Bạn phải là thành viên của chuyến đi để truy cập chi phí nhóm.",
    )
    .await
    {
        Ok(v) => v,
        Err(r) => return r,
    };
    match build_expenses_overview(state.pool(), &trip).await {
        Ok(overview) => api_json(StatusCode::OK, overview),
        Err(r) => r,
    }
}

async fn handle_expenses_create(
    state: &AppState,
    headers: &HeaderMap,
    trip_id: &str,
    req: Request,
) -> Response {
    let user = match require_auth(state, headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Err(r) = assert_verified_user(&user) {
        return r;
    }
    let (trip, role) = match require_trip_member(
        state.pool(),
        trip_id,
        &user,
        "Bạn phải là thành viên của chuyến đi để truy cập chi phí nhóm.",
    )
    .await
    {
        Ok(v) => v,
        Err(r) => return r,
    };
    if !can_edit_trip(role) {
        return api_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Chỉ chủ chuyến hoặc biên tập viên mới có quyền ghi nhận chi phí.",
        );
    }

    let body = match read_json_body(req).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let input = match parse_expense_input(&body) {
        Ok(i) => i,
        Err(r) => return r,
    };
    if let Err(r) = validate_expense_refs(state.pool(), &trip, &input).await {
        return r;
    }

    let expense_id = Uuid::new_v4().to_string();
    let now = Utc::now();
    let spent_at = input.spent_at.unwrap_or(now);

    let mut tx = match state.pool().begin().await {
        Ok(t) => t,
        Err(e) => return db_err(e),
    };

    if let Err(e) = sqlx::query(
        r#"
        INSERT INTO expenses (id, trip_id, stop_id, paid_by_user_id, title, category, amount_vnd, split_mode, note, spent_at, created_by, created_at, updated_at)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $12)
        "#,
    )
    .bind(&expense_id)
    .bind(&trip.id)
    .bind(&input.stop_id)
    .bind(&input.paid_by_user_id)
    .bind(&input.title)
    .bind(&input.category)
    .bind(input.amount_vnd)
    .bind(&input.split_mode)
    .bind(&input.note)
    .bind(spent_at)
    .bind(&user.id)
    .bind(now)
    .execute(&mut *tx)
    .await
    {
        return db_err(e);
    }

    for (suid, samt) in &input.splits {
        if let Err(e) = sqlx::query(
            r#"
            INSERT INTO expense_splits (id, expense_id, user_id, amount_vnd, created_at)
            VALUES ($1, $2, $3, $4, $5)
            "#,
        )
        .bind(Uuid::new_v4().to_string())
        .bind(&expense_id)
        .bind(suid)
        .bind(*samt)
        .bind(now)
        .execute(&mut *tx)
        .await
        {
            return db_err(e);
        }
    }

    if let Err(e) = tx.commit().await {
        return db_err(e);
    }

    record_trip_activity(
        state,
        &trip.id,
        &user.id,
        "expense:created",
        &format!(
            "{} đã thêm khoản chi “{}” ({}).",
            user.display_name,
            input.title,
            format_vnd(input.amount_vnd as i64)
        ),
        json!({ "expenseId": expense_id, "amountVnd": input.amount_vnd }),
    )
    .await;

    let overview = match build_expenses_overview(state.pool(), &trip).await {
        Ok(o) => o,
        Err(r) => return r,
    };
    let created = overview
        .get("expenses")
        .and_then(|v| v.as_array())
        .and_then(|arr| {
            arr.iter()
                .find(|e| e.get("id").and_then(|id| id.as_str()) == Some(&expense_id))
        })
        .cloned()
        .unwrap_or(Value::Null);

    api_json(
        StatusCode::CREATED,
        json!({ "expense": created, "overview": overview }),
    )
}

async fn handle_expenses_update(
    state: &AppState,
    headers: &HeaderMap,
    trip_id: &str,
    expense_id: &str,
    req: Request,
) -> Response {
    let user = match require_auth(state, headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Err(r) = assert_verified_user(&user) {
        return r;
    }
    let (trip, role) = match require_trip_member(
        state.pool(),
        trip_id,
        &user,
        "Bạn phải là thành viên của chuyến đi để truy cập chi phí nhóm.",
    )
    .await
    {
        Ok(v) => v,
        Err(r) => return r,
    };
    if !can_edit_trip(role) {
        return api_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Chỉ chủ chuyến hoặc biên tập viên mới có quyền sửa khoản chi.",
        );
    }

    let existing =
        match sqlx::query("SELECT spent_at FROM expenses WHERE id = $1 AND trip_id = $2 LIMIT 1")
            .bind(expense_id)
            .bind(&trip.id)
            .fetch_optional(state.pool())
            .await
        {
            Ok(Some(r)) => r,
            Ok(None) => {
                return api_error(
                    StatusCode::NOT_FOUND,
                    "NOT_FOUND",
                    "Không tìm thấy khoản chi trong chuyến đi này.",
                );
            }
            Err(e) => return db_err(e),
        };
    let existing_spent_at: DateTime<Utc> = existing.get("spent_at");

    let body = match read_json_body(req).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let input = match parse_expense_input(&body) {
        Ok(i) => i,
        Err(r) => return r,
    };
    if let Err(r) = validate_expense_refs(state.pool(), &trip, &input).await {
        return r;
    }

    let now = Utc::now();
    let spent_at = input.spent_at.unwrap_or(existing_spent_at);

    let mut tx = match state.pool().begin().await {
        Ok(t) => t,
        Err(e) => return db_err(e),
    };

    if let Err(e) = sqlx::query(
        r#"
        UPDATE expenses
        SET stop_id = $3, paid_by_user_id = $4, title = $5, category = $6,
            amount_vnd = $7, split_mode = $8, note = $9, spent_at = $10, updated_at = $11
        WHERE id = $1 AND trip_id = $2
        "#,
    )
    .bind(expense_id)
    .bind(&trip.id)
    .bind(&input.stop_id)
    .bind(&input.paid_by_user_id)
    .bind(&input.title)
    .bind(&input.category)
    .bind(input.amount_vnd)
    .bind(&input.split_mode)
    .bind(&input.note)
    .bind(spent_at)
    .bind(now)
    .execute(&mut *tx)
    .await
    {
        return db_err(e);
    }

    if let Err(e) = sqlx::query("DELETE FROM expense_splits WHERE expense_id = $1")
        .bind(expense_id)
        .execute(&mut *tx)
        .await
    {
        return db_err(e);
    }

    for (suid, samt) in &input.splits {
        if let Err(e) = sqlx::query(
            "INSERT INTO expense_splits (id, expense_id, user_id, amount_vnd, created_at) VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(expense_id)
        .bind(suid)
        .bind(*samt)
        .bind(now)
        .execute(&mut *tx)
        .await
        {
            return db_err(e);
        }
    }

    if let Err(e) = tx.commit().await {
        return db_err(e);
    }

    record_trip_activity(
        state,
        &trip.id,
        &user.id,
        "expense:updated",
        &format!(
            "{} đã cập nhật khoản chi “{}” ({}).",
            user.display_name,
            input.title,
            format_vnd(input.amount_vnd as i64)
        ),
        json!({ "expenseId": expense_id, "amountVnd": input.amount_vnd }),
    )
    .await;

    let overview = match build_expenses_overview(state.pool(), &trip).await {
        Ok(o) => o,
        Err(r) => return r,
    };
    let updated = overview
        .get("expenses")
        .and_then(|v| v.as_array())
        .and_then(|arr| {
            arr.iter()
                .find(|e| e.get("id").and_then(|id| id.as_str()) == Some(expense_id))
        })
        .cloned()
        .unwrap_or(Value::Null);

    api_json(
        StatusCode::OK,
        json!({ "expense": updated, "overview": overview }),
    )
}

async fn handle_expenses_delete(
    state: &AppState,
    headers: &HeaderMap,
    trip_id: &str,
    expense_id: &str,
) -> Response {
    let user = match require_auth(state, headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Err(r) = assert_verified_user(&user) {
        return r;
    }
    let (trip, role) = match require_trip_member(
        state.pool(),
        trip_id,
        &user,
        "Bạn phải là thành viên của chuyến đi để truy cập chi phí nhóm.",
    )
    .await
    {
        Ok(v) => v,
        Err(r) => return r,
    };
    if !can_edit_trip(role) {
        return api_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Chỉ chủ chuyến hoặc biên tập viên mới có quyền xóa khoản chi.",
        );
    }

    let deleted =
        match sqlx::query("DELETE FROM expenses WHERE id = $1 AND trip_id = $2 RETURNING title")
            .bind(expense_id)
            .bind(&trip.id)
            .fetch_optional(state.pool())
            .await
        {
            Ok(Some(r)) => r,
            Ok(None) => {
                return api_error(
                    StatusCode::NOT_FOUND,
                    "NOT_FOUND",
                    "Không tìm thấy khoản chi trong chuyến đi này.",
                );
            }
            Err(e) => return db_err(e),
        };
    let title: String = deleted.get("title");

    record_trip_activity(
        state,
        &trip.id,
        &user.id,
        "expense:deleted",
        &format!("{} đã xóa khoản chi “{}”.", user.display_name, title),
        json!({ "expenseId": expense_id }),
    )
    .await;

    match build_expenses_overview(state.pool(), &trip).await {
        Ok(overview) => api_json(StatusCode::OK, json!({ "overview": overview })),
        Err(r) => r,
    }
}

// ─── Checklist Handlers ──────────────────────────────────────────────────────

type PackingTemplateEntry = (&'static str, &'static str, i32);

fn packing_template_items(key: &str) -> Option<(&'static str, Vec<PackingTemplateEntry>)> {
    match key {
        "bien" => Some((
            "Đi biển",
            vec![
                ("Đồ bơi & kính bơi", "trang-phuc", 2),
                ("Kem chống nắng SPF 50+", "y-te", 1),
                ("Dép kẹp / sandal đi biển", "trang-phuc", 1),
                ("Kính râm & mũ rộng vành", "trang-phuc", 1),
                ("Túi chống nước cho điện thoại", "thiet-bi", 1),
                ("Khăn tắm sợi nhỏ nhanh khô", "do-chung", 1),
                ("CCCD / hộ chiếu & tiền mặt dự phòng", "giay-to", 1),
                ("Thuốc say tàu xe & miếng dán chống thấm", "y-te", 1),
            ],
        )),
        "nui" => Some((
            "Đi núi / Đà Lạt",
            vec![
                ("Áo khoác giữ ấm / áo gió chống sương", "trang-phuc", 1),
                ("Giày thể thao bám đường tốt", "trang-phuc", 1),
                ("Áo mưa gọn hoặc ô gấp", "trang-phuc", 1),
                ("Pin sạc dự phòng & cáp sạc", "thiet-bi", 1),
                ("Thuốc cảm, dầu gió & băng cá nhân", "y-te", 1),
                ("Xịt chống muỗi / côn trùng", "y-te", 1),
                ("Bình nước giữ nhiệt", "do-chung", 1),
                ("CCCD & giấy tờ xe", "giay-to", 1),
            ],
        )),
        "phuot" => Some((
            "Phượt xe máy",
            vec![
                ("Mũ bảo hiểm 3/4 hoặc fullface đạt chuẩn", "trang-phuc", 1),
                ("Áo mưa bộ (áo + quần riêng)", "trang-phuc", 1),
                ("Găng tay lái xe & giáp bảo hộ", "trang-phuc", 1),
                ("Bộ vá lốp nhanh & bơm mini", "do-chung", 1),
                ("Dây ràng hành lý & bọc balo chống nước", "do-chung", 2),
                ("Giấy phép lái xe, đăng ký xe & bảo hiểm", "giay-to", 1),
                ("Pin dự phòng & giá đỡ điện thoại gắn xe", "thiet-bi", 1),
                ("Bộ sơ cứu y tế cơ bản & thuốc đau bụng", "y-te", 1),
            ],
        )),
        "sunrise" => Some((
            "Gợi ý săn bình minh",
            vec![
                (
                    "Áo khoác gió giữ ấm (nhiệt độ sáng sớm thấp)",
                    "binh-minh",
                    1,
                ),
                ("Đèn pin nhỏ hoặc đèn đội đầu", "binh-minh", 1),
                ("Pin sạc dự phòng đầy 100%", "binh-minh", 1),
                ("Bình giữ nhiệt đựng nước ấm", "binh-minh", 1),
                ("Khăn choàng cổ & găng tay mỏng", "binh-minh", 1),
            ],
        )),
        _ => None,
    }
}

fn normalize_vi_ascii(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_space = false;
    for ch in s.trim().chars() {
        let mapped = match ch {
            'à' | 'á' | 'ạ' | 'ả' | 'ã' | 'â' | 'ầ' | 'ấ' | 'ậ' | 'ẩ' | 'ẫ' | 'ă' | 'ằ' | 'ắ'
            | 'ặ' | 'ẳ' | 'ẵ' | 'À' | 'Á' | 'Ạ' | 'Ả' | 'Ã' | 'Â' | 'Ầ' | 'Ấ' | 'Ậ' | 'Ẩ' | 'Ẫ'
            | 'Ă' | 'Ằ' | 'Ắ' | 'Ặ' | 'Ẳ' | 'Ẵ' => 'a',
            'è' | 'é' | 'ẹ' | 'ẻ' | 'ẽ' | 'ê' | 'ề' | 'ế' | 'ệ' | 'ể' | 'ễ' | 'È' | 'É' | 'Ẹ'
            | 'Ẻ' | 'Ẽ' | 'Ê' | 'Ề' | 'Ế' | 'Ệ' | 'Ể' | 'Ễ' => 'e',
            'ì' | 'í' | 'ị' | 'ỉ' | 'ĩ' | 'Ì' | 'Í' | 'Ị' | 'Ỉ' | 'Ĩ' => 'i',
            'ò' | 'ó' | 'ọ' | 'ỏ' | 'õ' | 'ô' | 'ồ' | 'ố' | 'ộ' | 'ổ' | 'ỗ' | 'ơ' | 'ờ' | 'ớ'
            | 'ợ' | 'ở' | 'ỡ' | 'Ò' | 'Ó' | 'Ọ' | 'Ỏ' | 'Õ' | 'Ô' | 'Ồ' | 'Ố' | 'Ộ' | 'Ổ' | 'Ỗ'
            | 'Ơ' | 'Ờ' | 'Ớ' | 'Ợ' | 'Ở' | 'Ỡ' => 'o',
            'ù' | 'ú' | 'ụ' | 'ủ' | 'ũ' | 'ư' | 'ừ' | 'ứ' | 'ự' | 'ử' | 'ữ' | 'Ù' | 'Ú' | 'Ụ'
            | 'Ủ' | 'Ũ' | 'Ư' | 'Ừ' | 'Ứ' | 'Ự' | 'Ử' | 'Ữ' => 'u',
            'ỳ' | 'ý' | 'ỵ' | 'ỷ' | 'ỹ' | 'Ỳ' | 'Ý' | 'Ỵ' | 'Ỷ' | 'Ỹ' => 'y',
            'đ' | 'Đ' => 'd',
            c if c.is_whitespace() => {
                if !prev_space {
                    out.push(' ');
                    prev_space = true;
                }
                continue;
            }
            c => c.to_ascii_lowercase(),
        };
        prev_space = false;
        out.push(mapped);
    }
    out.trim().to_string()
}

async fn build_checklist_overview(pool: &PgPool, trip: &TripRow) -> Result<Value, Response> {
    let participants = load_trip_participants(pool, trip).await?;
    let item_rows = sqlx::query(
        r#"
        SELECT id, trip_id, title, category, quantity, assigned_to_user_id,
               checked, checked_by, checked_at, source_template, position,
               created_by, created_at, updated_at
        FROM checklist_items
        WHERE trip_id = $1
        ORDER BY position ASC, created_at ASC
        "#,
    )
    .bind(&trip.id)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let assignee_ids: Vec<String> = item_rows
        .iter()
        .filter_map(|r| r.get::<Option<String>, _>("assigned_to_user_id"))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();

    let mut name_map: HashMap<String, String> = HashMap::new();
    if !assignee_ids.is_empty() {
        let u_rows = sqlx::query("SELECT id, display_name, username FROM users WHERE id = ANY($1)")
            .bind(&assignee_ids)
            .fetch_all(pool)
            .await
            .map_err(db_err)?;
        for u in u_rows {
            let id: String = u.get("id");
            let dn: String = u.get("display_name");
            let un: String = u.get("username");
            name_map.insert(id, if dn.is_empty() { un } else { dn });
        }
    }

    let mut existing_titles_norm = HashSet::new();
    let items_json: Vec<Value> = item_rows
        .iter()
        .map(|r| {
            let title: String = r.get("title");
            existing_titles_norm.insert(normalize_vi_ascii(&title));
            let assignee: Option<String> = r.get("assigned_to_user_id");
            let assignee_name = assignee
                .as_ref()
                .map(|id| name_map.get(id).cloned().unwrap_or_else(|| id.clone()));
            let checked_at: Option<DateTime<Utc>> = r.get("checked_at");
            let created_at: DateTime<Utc> = r.get("created_at");
            let updated_at: DateTime<Utc> = r.get("updated_at");
            json!({
                "id": r.get::<String, _>("id"),
                "tripId": r.get::<String, _>("trip_id"),
                "title": title,
                "category": r.get::<String, _>("category"),
                "quantity": r.get::<i32, _>("quantity"),
                "assignedToUserId": assignee,
                "assignedToDisplayName": assignee_name,
                "checked": r.get::<bool, _>("checked"),
                "checkedBy": r.get::<Option<String>, _>("checked_by"),
                "checkedAt": checked_at.map(|d| d.to_rfc3339()),
                "sourceTemplate": r.get::<Option<String>, _>("source_template"),
                "position": r.get::<i32, _>("position"),
                "createdBy": r.get::<String, _>("created_by"),
                "createdAt": created_at.to_rfc3339(),
                "updatedAt": updated_at.to_rfc3339(),
            })
        })
        .collect();

    let stop_rows = sqlx::query(
        r#"
        SELECT s.status, s.custom_name, s.note, s.start_time,
               p.name AS place_name, p.description AS place_description, p.category AS place_category
        FROM stops s
        LEFT JOIN places p ON p.id = s.place_id
        WHERE s.trip_id = $1
        "#,
    )
    .bind(&trip.id)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let mut trigger_stop_names: Vec<String> = Vec::new();
    for s in stop_rows {
        let status: String = s.get("status");
        if status == "skipped" {
            continue;
        }
        let custom_name: Option<String> = s.get("custom_name");
        let place_name: Option<String> = s.get("place_name");
        let note: Option<String> = s.get("note");
        let place_desc: Option<String> = s.get("place_description");
        let place_cat: Option<String> = s.get("place_category");
        let start_time: String = s.get("start_time");

        let title = place_name.or(custom_name).unwrap_or_default();
        let combined = format!(
            "{} {} {}",
            title,
            note.unwrap_or_default(),
            place_desc.unwrap_or_default()
        );
        let norm = normalize_vi_ascii(&combined);

        let is_sunrise_cat = place_cat.as_deref() == Some("binh-minh-hoang-hon");
        let has_kw = norm.contains("binh minh")
            || norm.contains("san may")
            || norm.contains("don binh minh")
            || norm.contains("sunrise");
        let is_early = start_time
            .split_once(':')
            .and_then(|(h, m)| Some((h.parse::<u32>().ok()?, m.parse::<u32>().ok()?)))
            .is_some_and(|(h, m)| h < 24 && m < 60 && h * 60 + m <= 5 * 60 + 30);

        if is_sunrise_cat || has_kw || is_early {
            trigger_stop_names.push(if title.is_empty() {
                format!("Điểm dừng lúc {start_time}")
            } else {
                title
            });
        }
    }

    let suggestions: Vec<Value> = if trigger_stop_names.is_empty() {
        Vec::new()
    } else {
        packing_template_items("sunrise")
            .map(|(_, items)| {
                items
                    .into_iter()
                    .filter(|(t, _, _)| !existing_titles_norm.contains(&normalize_vi_ascii(t)))
                    .map(|(t, c, q)| json!({ "title": t, "category": c, "quantity": q }))
                    .collect()
            })
            .unwrap_or_default()
    };

    let participants_json: Vec<Value> = participants
        .into_iter()
        .map(|(uid, dn)| json!({ "userId": uid, "displayName": dn }))
        .collect();

    Ok(json!({
        "items": items_json,
        "sunriseHint": {
            "hasSunriseStop": !trigger_stop_names.is_empty(),
            "triggerStopNames": trigger_stop_names,
            "suggestions": suggestions,
        },
        "participants": participants_json,
    }))
}

async fn handle_checklist_list(state: &AppState, headers: &HeaderMap, trip_id: &str) -> Response {
    let user = match require_auth(state, headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let (trip, _) = match require_trip_member(
        state.pool(),
        trip_id,
        &user,
        "Bạn phải là thành viên của chuyến đi để truy cập danh sách đồ mang.",
    )
    .await
    {
        Ok(v) => v,
        Err(r) => return r,
    };
    match build_checklist_overview(state.pool(), &trip).await {
        Ok(overview) => api_json(StatusCode::OK, overview),
        Err(r) => r,
    }
}

async fn handle_checklist_create(
    state: &AppState,
    headers: &HeaderMap,
    trip_id: &str,
    req: Request,
) -> Response {
    let user = match require_auth(state, headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Err(r) = assert_verified_user(&user) {
        return r;
    }
    let (trip, role) = match require_trip_member(
        state.pool(),
        trip_id,
        &user,
        "Bạn phải là thành viên của chuyến đi để truy cập danh sách đồ mang.",
    )
    .await
    {
        Ok(v) => v,
        Err(r) => return r,
    };
    if !can_edit_trip(role) {
        return api_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Chỉ chủ chuyến hoặc biên tập viên mới có quyền thêm đồ vào checklist.",
        );
    }

    let body = match read_json_body(req).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let title = body
        .get("title")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    if title.is_empty() {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Vui lòng nhập tên vật dụng cần mang.",
        );
    }
    if title.chars().count() > 160 {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Tên vật dụng tối đa 160 ký tự.",
        );
    }
    let category = body
        .get("category")
        .and_then(|v| v.as_str())
        .unwrap_or("do-chung")
        .to_string();
    if !CHECKLIST_CATEGORIES.contains(&category.as_str()) {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Danh mục vật dụng không hợp lệ.",
        );
    }
    let quantity = body
        .get("quantity")
        .and_then(|v| v.as_i64().or_else(|| v.as_str()?.parse::<i64>().ok()))
        .unwrap_or(1);
    if !(1..=999).contains(&quantity) {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Số lượng phải từ 1 đến 999.",
        );
    }
    let assignee = body
        .get("assignedToUserId")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .filter(|s| !s.is_empty());

    if let Some(ref aid) = assignee {
        let participants = match load_trip_participants(state.pool(), &trip).await {
            Ok(p) => p,
            Err(r) => return r,
        };
        if !participants.iter().any(|(id, _)| id == aid) {
            return api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Chỉ có thể phân công đồ mang cho thành viên thuộc chuyến đi này.",
            );
        }
    }

    let max_pos: i32 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(position), -1) FROM checklist_items WHERE trip_id = $1",
    )
    .bind(&trip.id)
    .fetch_one(state.pool())
    .await
    .map_err(db_err)
    .unwrap_or(-1);

    let id = Uuid::new_v4().to_string();
    let now = Utc::now();
    if let Err(e) = sqlx::query(
        r#"
        INSERT INTO checklist_items (id, trip_id, title, category, quantity, assigned_to_user_id, checked, position, created_by, created_at, updated_at)
        VALUES ($1, $2, $3, $4, $5, $6, false, $7, $8, $9, $9)
        "#,
    )
    .bind(&id)
    .bind(&trip.id)
    .bind(&title)
    .bind(&category)
    .bind(quantity as i32)
    .bind(&assignee)
    .bind(max_pos + 1)
    .bind(&user.id)
    .bind(now)
    .execute(state.pool())
    .await
    {
        return db_err(e);
    }

    record_trip_activity(
        state,
        &trip.id,
        &user.id,
        "checklist:updated",
        &format!(
            "{} đã thêm “{}” vào danh sách đồ mang.",
            user.display_name, title
        ),
        json!({ "itemId": id }),
    )
    .await;

    let overview = match build_checklist_overview(state.pool(), &trip).await {
        Ok(o) => o,
        Err(r) => return r,
    };
    let item = overview
        .get("items")
        .and_then(|v| v.as_array())
        .and_then(|arr| {
            arr.iter()
                .find(|i| i.get("id").and_then(|x| x.as_str()) == Some(&id))
        })
        .cloned()
        .unwrap_or(Value::Null);

    api_json(
        StatusCode::CREATED,
        json!({ "item": item, "overview": overview }),
    )
}

async fn handle_checklist_update(
    state: &AppState,
    headers: &HeaderMap,
    trip_id: &str,
    item_id: &str,
    req: Request,
) -> Response {
    let user = match require_auth(state, headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Err(r) = assert_verified_user(&user) {
        return r;
    }
    let (trip, role) = match require_trip_member(
        state.pool(),
        trip_id,
        &user,
        "Bạn phải là thành viên của chuyến đi để truy cập danh sách đồ mang.",
    )
    .await
    {
        Ok(v) => v,
        Err(r) => return r,
    };

    let existing = match sqlx::query(
        r#"
        SELECT title, category, quantity, assigned_to_user_id, checked, checked_by, checked_at
        FROM checklist_items
        WHERE id = $1 AND trip_id = $2
        LIMIT 1
        "#,
    )
    .bind(item_id)
    .bind(&trip.id)
    .fetch_optional(state.pool())
    .await
    {
        Ok(Some(r)) => r,
        Ok(None) => {
            return api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Không tìm thấy vật dụng trong checklist.",
            );
        }
        Err(e) => return db_err(e),
    };

    let body = match read_json_body(req).await {
        Ok(b) => b,
        Err(r) => return r,
    };

    let ex_title: String = existing.get("title");
    let ex_cat: String = existing.get("category");
    let ex_qty: i32 = existing.get("quantity");
    let ex_assignee: Option<String> = existing.get("assigned_to_user_id");
    let ex_checked: bool = existing.get("checked");
    let ex_checked_by: Option<String> = existing.get("checked_by");
    let ex_checked_at: Option<DateTime<Utc>> = existing.get("checked_at");

    let has_title = body.get("title").is_some();
    let has_cat = body.get("category").is_some();
    let has_qty = body.get("quantity").is_some();
    let has_assignee = body.get("assignedToUserId").is_some();
    let in_checked = body.get("checked").and_then(|v| v.as_bool());

    if !can_edit_trip(role) {
        let touches_other = has_title || has_cat || has_qty || has_assignee;
        let is_assigned_to_self = ex_assignee.as_deref() == Some(&user.id);
        if touches_other || in_checked.is_none() || !is_assigned_to_self {
            return api_error(
                StatusCode::FORBIDDEN,
                "FORBIDDEN",
                "Người xem chỉ có thể đánh dấu hoàn thành các vật dụng được phân công cho chính mình.",
            );
        }
    }

    let next_title = if let Some(t) = body.get("title").and_then(|v| v.as_str()) {
        let tr = t.trim().to_string();
        if tr.is_empty() || tr.chars().count() > 160 {
            return api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Tên vật dụng không hợp lệ.",
            );
        }
        tr
    } else {
        ex_title
    };

    let next_cat = if let Some(c) = body.get("category").and_then(|v| v.as_str()) {
        if !CHECKLIST_CATEGORIES.contains(&c) {
            return api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Danh mục vật dụng không hợp lệ.",
            );
        }
        c.to_string()
    } else {
        ex_cat
    };

    let next_qty = if let Some(q) = body
        .get("quantity")
        .and_then(|v| v.as_i64().or_else(|| v.as_str()?.parse::<i64>().ok()))
    {
        if !(1..=999).contains(&q) {
            return api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Số lượng phải từ 1 đến 999.",
            );
        }
        q as i32
    } else {
        ex_qty
    };

    let next_assignee = if has_assignee {
        let a = body
            .get("assignedToUserId")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .filter(|s| !s.is_empty());
        if let Some(ref aid) = a {
            let participants = match load_trip_participants(state.pool(), &trip).await {
                Ok(p) => p,
                Err(r) => return r,
            };
            if !participants.iter().any(|(id, _)| id == aid) {
                return api_error(
                    StatusCode::BAD_REQUEST,
                    "VALIDATION_ERROR",
                    "Chỉ có thể phân công đồ mang cho thành viên thuộc chuyến đi này.",
                );
            }
        }
        a
    } else {
        ex_assignee
    };

    let now = Utc::now();
    let next_checked = in_checked.unwrap_or(ex_checked);
    let (next_checked_by, next_checked_at) = match in_checked {
        None => (ex_checked_by, ex_checked_at),
        Some(true) => (Some(user.id.clone()), Some(now)),
        Some(false) => (None, None),
    };

    if let Err(e) = sqlx::query(
        r#"
        UPDATE checklist_items
        SET title = $3, category = $4, quantity = $5, assigned_to_user_id = $6,
            checked = $7, checked_by = $8, checked_at = $9, updated_at = $10
        WHERE id = $1 AND trip_id = $2
        "#,
    )
    .bind(item_id)
    .bind(&trip.id)
    .bind(&next_title)
    .bind(&next_cat)
    .bind(next_qty)
    .bind(&next_assignee)
    .bind(next_checked)
    .bind(&next_checked_by)
    .bind(next_checked_at)
    .bind(now)
    .execute(state.pool())
    .await
    {
        return db_err(e);
    }

    let summary = if in_checked.is_some() {
        format!(
            "{} {} “{}”.",
            user.display_name,
            if next_checked {
                "đã chuẩn bị xong"
            } else {
                "bỏ đánh dấu"
            },
            next_title
        )
    } else {
        format!(
            "{} đã cập nhật vật dụng “{}”.",
            user.display_name, next_title
        )
    };
    record_trip_activity(
        state,
        &trip.id,
        &user.id,
        "checklist:updated",
        &summary,
        json!({ "itemId": item_id, "checked": next_checked }),
    )
    .await;

    let overview = match build_checklist_overview(state.pool(), &trip).await {
        Ok(o) => o,
        Err(r) => return r,
    };
    let item = overview
        .get("items")
        .and_then(|v| v.as_array())
        .and_then(|arr| {
            arr.iter()
                .find(|i| i.get("id").and_then(|x| x.as_str()) == Some(item_id))
        })
        .cloned()
        .unwrap_or(Value::Null);

    api_json(
        StatusCode::OK,
        json!({ "item": item, "overview": overview }),
    )
}

async fn handle_checklist_delete(
    state: &AppState,
    headers: &HeaderMap,
    trip_id: &str,
    item_id: &str,
) -> Response {
    let user = match require_auth(state, headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Err(r) = assert_verified_user(&user) {
        return r;
    }
    let (trip, role) = match require_trip_member(
        state.pool(),
        trip_id,
        &user,
        "Bạn phải là thành viên của chuyến đi để truy cập danh sách đồ mang.",
    )
    .await
    {
        Ok(v) => v,
        Err(r) => return r,
    };
    if !can_edit_trip(role) {
        return api_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Chỉ chủ chuyến hoặc biên tập viên mới có quyền xóa vật dụng.",
        );
    }

    let deleted = match sqlx::query(
        "DELETE FROM checklist_items WHERE id = $1 AND trip_id = $2 RETURNING title",
    )
    .bind(item_id)
    .bind(&trip.id)
    .fetch_optional(state.pool())
    .await
    {
        Ok(Some(r)) => r,
        Ok(None) => {
            return api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Không tìm thấy vật dụng trong checklist.",
            );
        }
        Err(e) => return db_err(e),
    };
    let title: String = deleted.get("title");

    record_trip_activity(
        state,
        &trip.id,
        &user.id,
        "checklist:updated",
        &format!("{} đã xóa “{}” khỏi checklist.", user.display_name, title),
        json!({ "itemId": item_id }),
    )
    .await;

    match build_checklist_overview(state.pool(), &trip).await {
        Ok(overview) => api_json(StatusCode::OK, json!({ "overview": overview })),
        Err(r) => r,
    }
}

async fn handle_checklist_template(
    state: &AppState,
    headers: &HeaderMap,
    trip_id: &str,
    req: Request,
) -> Response {
    let user = match require_auth(state, headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Err(r) = assert_verified_user(&user) {
        return r;
    }
    let (trip, role) = match require_trip_member(
        state.pool(),
        trip_id,
        &user,
        "Bạn phải là thành viên của chuyến đi để truy cập danh sách đồ mang.",
    )
    .await
    {
        Ok(v) => v,
        Err(r) => return r,
    };
    if !can_edit_trip(role) {
        return api_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Chỉ chủ chuyến hoặc biên tập viên mới có quyền áp dụng mẫu checklist.",
        );
    }

    let body = match read_json_body(req).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let template_key = body.get("template").and_then(|v| v.as_str()).unwrap_or("");
    let Some((label, tpl_items)) = packing_template_items(template_key) else {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Mẫu checklist không hợp lệ.",
        );
    };

    let existing_rows =
        match sqlx::query("SELECT title, position FROM checklist_items WHERE trip_id = $1")
            .bind(&trip.id)
            .fetch_all(state.pool())
            .await
        {
            Ok(r) => r,
            Err(e) => return db_err(e),
        };

    let mut existing_norm = HashSet::new();
    let mut max_pos: i32 = -1;
    for r in existing_rows {
        let t: String = r.get("title");
        let p: i32 = r.get("position");
        existing_norm.insert(normalize_vi_ascii(&t));
        if p > max_pos {
            max_pos = p;
        }
    }

    let total_in_tpl = tpl_items.len();
    let to_add: Vec<_> = tpl_items
        .into_iter()
        .filter(|(t, _, _)| !existing_norm.contains(&normalize_vi_ascii(t)))
        .collect();
    let added_count = to_add.len();
    let skipped_count = total_in_tpl.saturating_sub(added_count);

    if !to_add.is_empty() {
        let now = Utc::now();
        let mut tx = match state.pool().begin().await {
            Ok(t) => t,
            Err(e) => return db_err(e),
        };
        for (idx, (t, c, q)) in to_add.into_iter().enumerate() {
            if let Err(e) = sqlx::query(
                r#"
                INSERT INTO checklist_items (id, trip_id, title, category, quantity, checked, source_template, position, created_by, created_at, updated_at)
                VALUES ($1, $2, $3, $4, $5, false, $6, $7, $8, $9, $9)
                "#,
            )
            .bind(Uuid::new_v4().to_string())
            .bind(&trip.id)
            .bind(t)
            .bind(c)
            .bind(q)
            .bind(template_key)
            .bind(max_pos + 1 + idx as i32)
            .bind(&user.id)
            .bind(now)
            .execute(&mut *tx)
            .await
            {
                return db_err(e);
            }
        }
        if let Err(e) = tx.commit().await {
            return db_err(e);
        }

        record_trip_activity(
            state,
            &trip.id,
            &user.id,
            "checklist:updated",
            &format!(
                "{} đã thêm {} món từ mẫu “{}”.",
                user.display_name, added_count, label
            ),
            json!({ "template": template_key, "addedCount": added_count }),
        )
        .await;
    }

    match build_checklist_overview(state.pool(), &trip).await {
        Ok(overview) => api_json(
            StatusCode::OK,
            json!({
                "addedCount": added_count,
                "skippedCount": skipped_count,
                "overview": overview,
            }),
        ),
        Err(r) => r,
    }
}

// ─── Photos & Media Handlers ─────────────────────────────────────────────────

fn sign_media_access(photo_id: &str, variant: &str, exp: i64, secret: &str) -> String {
    let payload = format!("trip-media:v1:{photo_id}:{variant}:{exp}");
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).expect("HMAC accepts any key size");
    mac.update(payload.as_bytes());
    URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
}

fn verify_media_signature(
    photo_id: &str,
    variant: &str,
    exp: i64,
    sig: &str,
    secret: &str,
) -> bool {
    let now_sec = Utc::now().timestamp();
    if exp <= now_sec || sig.is_empty() {
        return false;
    }
    let expected = sign_media_access(photo_id, variant, exp, secret);
    tt_auth::crypto::constant_time_equals(sig.to_string(), expected).unwrap_or(false)
}

fn build_signed_media_url(photo_id: &str, variant: &str, ttl_secs: i64, secret: &str) -> String {
    let exp = Utc::now().timestamp() + ttl_secs.max(60);
    let sig = sign_media_access(photo_id, variant, exp, secret);
    format!("/api/media/{photo_id}?variant={variant}&exp={exp}&sig={sig}")
}

fn resolve_safe_storage_path(base_dir: &Path, key: &str) -> Option<PathBuf> {
    let (shard, rest) = key.split_once('/')?;
    if shard.len() != 2
        || !shard
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    {
        return None;
    }
    let (stem, ext) = rest.rsplit_once('.')?;
    if stem.len() != 36
        || !stem.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
        || !(2..=8).contains(&ext.len())
        || !ext
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    {
        return None;
    }
    Some(base_dir.join(shard).join(rest))
}

type ParsedMultipart = (Option<Vec<u8>>, Option<String>, Option<String>);

fn parse_multipart_form(content_type: &str, body: &[u8]) -> Option<ParsedMultipart> {
    let boundary = content_type.split(';').find_map(|p| {
        let trimmed = p.trim();
        trimmed
            .strip_prefix("boundary=")
            .map(|b| b.trim_matches('"').to_string())
    })?;
    let delim = format!("--{boundary}").into_bytes();
    let mut file_bytes: Option<Vec<u8>> = None;
    let mut caption: Option<String> = None;
    let mut stop_id: Option<String> = None;

    let mut pos = 0usize;
    while let Some(rel) = body[pos..]
        .windows(delim.len())
        .position(|w| w == delim.as_slice())
    {
        let part_start = pos + rel + delim.len();
        if body[part_start..].starts_with(b"--") {
            break;
        }
        let part_start = if body[part_start..].starts_with(b"\r\n") {
            part_start + 2
        } else if body[part_start..].starts_with(b"\n") {
            part_start + 1
        } else {
            part_start
        };
        let next_rel = body[part_start..]
            .windows(delim.len())
            .position(|w| w == delim.as_slice())?;
        let mut part_end = part_start + next_rel;
        if part_end >= 2 && &body[part_end - 2..part_end] == b"\r\n" {
            part_end -= 2;
        } else if part_end >= 1 && body[part_end - 1] == b'\n' {
            part_end -= 1;
        }
        let part = &body[part_start..part_end];
        if let Some(hdr_end) = part.windows(4).position(|w| w == b"\r\n\r\n") {
            let hdr_str = String::from_utf8_lossy(&part[..hdr_end]);
            let data = &part[hdr_end + 4..];
            if hdr_str.contains("name=\"file\"") {
                file_bytes = Some(data.to_vec());
            } else if hdr_str.contains("name=\"caption\"") {
                caption = Some(String::from_utf8_lossy(data).to_string());
            } else if hdr_str.contains("name=\"stopId\"") {
                let s = String::from_utf8_lossy(data).trim().to_string();
                if !s.is_empty() {
                    stop_id = Some(s);
                }
            }
        }
        pos = part_start + next_rel;
    }
    Some((file_bytes, caption, stop_id))
}

async fn has_trip_read_access(
    trip: &TripRow,
    membership_role: Option<&str>,
    user: Option<&AuthUser>,
    share_token: Option<&str>,
) -> bool {
    if membership_role.is_some()
        || trip.visibility == "public"
        || user.is_some_and(|u| u.role == "admin")
    {
        return true;
    }
    if let (Some(tok), Some(expected_hash)) = (share_token, trip.share_token_hash.as_ref())
        && (trip.visibility == "link" || trip.visibility == "public")
        && let Ok(provided_hash) = tt_auth::crypto::sha256_hex(tok.to_string())
    {
        return tt_auth::crypto::constant_time_equals(provided_hash, expected_hash.clone())
            .unwrap_or(false);
    }
    false
}

async fn hydrate_photos(
    state: &AppState,
    rows: &[sqlx::postgres::PgRow],
) -> Result<Vec<Value>, Response> {
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let user_ids: Vec<String> = rows
        .iter()
        .map(|r| r.get::<String, _>("uploaded_by"))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let stop_ids: Vec<String> = rows
        .iter()
        .filter_map(|r| r.get::<Option<String>, _>("stop_id"))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();

    let mut user_map: HashMap<String, String> = HashMap::new();
    if !user_ids.is_empty() {
        let u_rows = sqlx::query("SELECT id, display_name, username FROM users WHERE id = ANY($1)")
            .bind(&user_ids)
            .fetch_all(state.pool())
            .await
            .map_err(db_err)?;
        for u in u_rows {
            let id: String = u.get("id");
            let dn: String = u.get("display_name");
            let un: String = u.get("username");
            user_map.insert(id, if dn.is_empty() { un } else { dn });
        }
    }

    let mut stop_map: HashMap<String, String> = HashMap::new();
    if !stop_ids.is_empty() {
        let s_rows = sqlx::query(
            "SELECT s.id, s.custom_name, p.name AS place_name FROM stops s LEFT JOIN places p ON p.id = s.place_id WHERE s.id = ANY($1)",
        )
        .bind(&stop_ids)
        .fetch_all(state.pool())
        .await
        .map_err(db_err)?;
        for s in s_rows {
            let id: String = s.get("id");
            let cn: Option<String> = s.get("custom_name");
            let pn: Option<String> = s.get("place_name");
            stop_map.insert(id, cn.or(pn).unwrap_or_else(|| "Điểm dừng".to_string()));
        }
    }

    let secret = &state.config.media_signing_secret;
    Ok(rows
        .iter()
        .map(|r| {
            let id: String = r.get("id");
            let stop_id: Option<String> = r.get("stop_id");
            let uploaded_by: String = r.get("uploaded_by");
            let created_at: DateTime<Utc> = r.get("created_at");
            json!({
                "id": id,
                "tripId": r.get::<String, _>("trip_id"),
                "stopId": stop_id,
                "stopLabel": stop_id.as_ref().and_then(|sid| stop_map.get(sid)).cloned(),
                "uploadedBy": uploaded_by,
                "uploadedByName": user_map.get(&uploaded_by).cloned().unwrap_or_else(|| "Thành viên".to_string()),
                "caption": r.get::<Option<String>, _>("caption"),
                "mimeType": r.get::<String, _>("mime_type"),
                "width": r.get::<i32, _>("width"),
                "height": r.get::<i32, _>("height"),
                "sizeBytes": r.get::<i32, _>("size_bytes"),
                "thumbSizeBytes": r.get::<i32, _>("thumb_size_bytes"),
                "fullUrl": format!("/api/media/{id}?variant=full"),
                "thumbUrl": format!("/api/media/{id}?variant=thumb"),
                "signedFullUrl": build_signed_media_url(&id, "full", 3600, secret),
                "signedThumbUrl": build_signed_media_url(&id, "thumb", 3600, secret),
                "createdAt": created_at.to_rfc3339(),
            })
        })
        .collect())
}

async fn count_user_uploads_24h(pool: &PgPool, user_id: &str) -> Result<i64, Response> {
    let cutoff = Utc::now() - ChronoDuration::hours(24);
    let cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM photos WHERE uploaded_by = $1 AND created_at >= $2 AND deleted_at IS NULL",
    )
    .bind(user_id)
    .bind(cutoff)
    .fetch_one(pool)
    .await
    .map_err(db_err)?;
    Ok(cnt)
}

async fn handle_photos_list(
    state: &AppState,
    headers: &HeaderMap,
    uri: &axum::http::Uri,
    trip_id: &str,
) -> Response {
    let user = match require_auth(state, headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let (trip, membership_role, _) = match load_scoped_trip(state.pool(), trip_id, &user).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let share_token = query_param(uri, "shareToken");
    if !has_trip_read_access(
        &trip,
        membership_role.as_deref(),
        Some(&user),
        share_token.as_deref(),
    )
    .await
    {
        return api_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Bạn không có quyền xem ảnh của chuyến đi này.",
        );
    }

    let rows = match sqlx::query(
        r#"
        SELECT id, trip_id, stop_id, uploaded_by, caption, mime_type, width, height, size_bytes, thumb_size_bytes, created_at
        FROM photos
        WHERE trip_id = $1 AND deleted_at IS NULL
        ORDER BY created_at DESC
        "#,
    )
    .bind(&trip.id)
    .fetch_all(state.pool())
    .await
    {
        Ok(r) => r,
        Err(e) => return db_err(e),
    };

    let hydrated = match hydrate_photos(state, &rows).await {
        Ok(h) => h,
        Err(r) => return r,
    };
    let uploaded_today = match count_user_uploads_24h(state.pool(), &user.id).await {
        Ok(c) => c,
        Err(r) => return r,
    };

    api_json(
        StatusCode::OK,
        json!({
            "photos": hydrated,
            "dailyUploadLimit": DAILY_PHOTO_UPLOAD_LIMIT,
            "uploadedTodayCount": uploaded_today,
            "remainingToday": (DAILY_PHOTO_UPLOAD_LIMIT - uploaded_today).max(0),
            "maxUploadBytes": MAX_PHOTO_UPLOAD_BYTES,
        }),
    )
}

async fn handle_photos_upload(
    state: &AppState,
    headers: &HeaderMap,
    trip_id: &str,
    req: Request,
) -> Response {
    let user = match require_auth(state, headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Err(r) = assert_verified_user(&user) {
        return r;
    }
    let (trip, _, role) = match load_scoped_trip(state.pool(), trip_id, &user).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if !can_edit_trip(role) {
        return api_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Chỉ chủ chuyến đi hoặc biên tập viên mới có thể tải ảnh lên.",
        );
    }

    let content_type = headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let body_bytes = match to_bytes(req.into_body(), MAX_PHOTO_UPLOAD_BYTES + 256 * 1024).await {
        Ok(b) => b,
        Err(_) => {
            return api_error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "VALIDATION_ERROR",
                "Dung lượng ảnh vượt quá giới hạn 10 MB.",
            );
        }
    };

    let Some((Some(file_buf), caption_raw, stop_id)) =
        parse_multipart_form(&content_type, &body_bytes)
    else {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Vui lòng chọn một tệp ảnh để tải lên.",
        );
    };

    if file_buf.is_empty() {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Tệp ảnh trống, vui lòng chọn ảnh hợp lệ.",
        );
    }
    if file_buf.len() > MAX_PHOTO_UPLOAD_BYTES {
        return api_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "VALIDATION_ERROR",
            "Dung lượng ảnh vượt quá giới hạn 10 MB.",
        );
    }

    if crate::services::media::detect_image_magic_mime(&file_buf).is_none() {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Định dạng tệp không hợp lệ. Chỉ chấp nhận ảnh JPEG, PNG, WebP, GIF hoặc HEIF/AVIF.",
        );
    }

    let caption = caption_raw
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if let Some(ref c) = caption
        && c.chars().count() > 240
    {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Chú thích ảnh tối đa 240 ký tự.",
        );
    }

    if let Some(ref sid) = stop_id {
        let exists = sqlx::query("SELECT id FROM stops WHERE id = $1 AND trip_id = $2 LIMIT 1")
            .bind(sid)
            .bind(&trip.id)
            .fetch_optional(state.pool())
            .await
            .map_err(db_err);
        match exists {
            Ok(Some(_)) => {}
            Ok(None) => {
                return api_error(
                    StatusCode::NOT_FOUND,
                    "NOT_FOUND",
                    "Điểm dừng gắn ảnh không thuộc chuyến đi này.",
                );
            }
            Err(r) => return r,
        }
    }

    let uploaded_today = match count_user_uploads_24h(state.pool(), &user.id).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    if uploaded_today >= DAILY_PHOTO_UPLOAD_LIMIT {
        return api_error(
            StatusCode::TOO_MANY_REQUESTS,
            "RATE_LIMITED",
            &format!(
                "Bạn đã đạt giới hạn tối đa {DAILY_PHOTO_UPLOAD_LIMIT} ảnh mỗi ngày. Vui lòng thử lại sau."
            ),
        );
    }

    let size_bytes = file_buf.len() as i32;
    let (file_buf, processed) = match tokio::task::spawn_blocking(move || {
        let res = crate::services::media::process_uploaded_image(&file_buf);
        (file_buf, res)
    })
    .await
    {
        Ok((buf, Ok(p))) => (buf, p),
        Ok((_, Err(_))) => {
            return api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Định dạng tệp không hợp lệ hoặc ảnh bị lỗi. Chỉ chấp nhận ảnh JPEG, PNG, WebP, GIF hoặc AVIF.",
            );
        }
        Err(_) => {
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "Không thể xử lý tệp ảnh.",
            );
        }
    };

    let full_uuid = Uuid::new_v4().to_string();
    let full_key = format!("{}/{}.{}", &full_uuid[..2], full_uuid, processed.ext);
    let thumb_uuid = Uuid::new_v4().to_string();
    let thumb_key = format!("{}/{}.{}", &thumb_uuid[..2], thumb_uuid, processed.ext);

    let Some(full_path) = resolve_safe_storage_path(&state.config.storage_dir, &full_key) else {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Lỗi đường dẫn lưu trữ ảnh.",
        );
    };
    let Some(thumb_path) = resolve_safe_storage_path(&state.config.storage_dir, &thumb_key) else {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Lỗi đường dẫn lưu trữ ảnh.",
        );
    };

    if let Some(p) = full_path.parent() {
        let _ = fs::create_dir_all(p).await;
    }
    if let Some(p) = thumb_path.parent() {
        let _ = fs::create_dir_all(p).await;
    }
    if fs::write(&full_path, &file_buf).await.is_err()
        || fs::write(&thumb_path, &processed.thumb_bytes).await.is_err()
    {
        let _ = fs::remove_file(&full_path).await;
        let _ = fs::remove_file(&thumb_path).await;
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Không thể lưu tệp ảnh lên ổ đĩa.",
        );
    }

    let photo_id = Uuid::new_v4().to_string();
    let thumb_size_bytes = processed.thumb_bytes.len() as i32;
    let row = match sqlx::query(
        r#"
        INSERT INTO photos (id, trip_id, stop_id, uploaded_by, caption, storage_key, thumb_key, mime_type, width, height, size_bytes, thumb_size_bytes)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
        RETURNING id, trip_id, stop_id, uploaded_by, caption, mime_type, width, height, size_bytes, thumb_size_bytes, created_at
        "#,
    )
    .bind(&photo_id)
    .bind(&trip.id)
    .bind(&stop_id)
    .bind(&user.id)
    .bind(&caption)
    .bind(&full_key)
    .bind(&thumb_key)
    .bind(processed.mime_type)
    .bind(processed.width)
    .bind(processed.height)
    .bind(size_bytes)
    .bind(thumb_size_bytes)
    .fetch_one(state.pool())
    .await
    {
        Ok(r) => r,
        Err(e) => {
            let _ = fs::remove_file(&full_path).await;
            let _ = fs::remove_file(&thumb_path).await;
            return db_err(e);
        }
    };

    record_trip_activity(
        state,
        &trip.id,
        &user.id,
        "photo:uploaded",
        &format!("{} đã tải lên một ảnh hành trình mới", user.display_name),
        json!({ "photoId": photo_id, "stopId": stop_id }),
    )
    .await;

    let hydrated = match hydrate_photos(state, &[row]).await {
        Ok(mut v) => v.pop().unwrap_or(Value::Null),
        Err(r) => return r,
    };

    api_json(StatusCode::CREATED, json!({ "photo": hydrated }))
}

async fn handle_photos_delete(
    state: &AppState,
    headers: &HeaderMap,
    trip_id: &str,
    photo_id: &str,
) -> Response {
    let user = match require_auth(state, headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Err(r) = assert_verified_user(&user) {
        return r;
    }
    let (trip, _, role) = match load_scoped_trip(state.pool(), trip_id, &user).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if !can_edit_trip(role) {
        return api_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Bạn không có quyền xóa ảnh trong chuyến đi này.",
        );
    }

    let existing = match sqlx::query(
        r#"
        SELECT id, uploaded_by, storage_key, thumb_key
        FROM photos
        WHERE id = $1 AND trip_id = $2 AND deleted_at IS NULL
        LIMIT 1
        "#,
    )
    .bind(photo_id)
    .bind(&trip.id)
    .fetch_optional(state.pool())
    .await
    {
        Ok(Some(r)) => r,
        Ok(None) => {
            return api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Không tìm thấy ảnh trong chuyến đi.",
            );
        }
        Err(e) => return db_err(e),
    };

    let uploaded_by: String = existing.get("uploaded_by");
    if role == "editor" && uploaded_by != user.id {
        return api_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Biên tập viên chỉ có thể xóa ảnh do chính mình tải lên.",
        );
    }

    let storage_key: String = existing.get("storage_key");
    let thumb_key: String = existing.get("thumb_key");

    if let Err(e) = sqlx::query("DELETE FROM photos WHERE id = $1 AND trip_id = $2")
        .bind(photo_id)
        .bind(&trip.id)
        .execute(state.pool())
        .await
    {
        return db_err(e);
    }

    if let Some(p) = resolve_safe_storage_path(&state.config.storage_dir, &storage_key) {
        let _ = fs::remove_file(p).await;
    }
    if let Some(p) = resolve_safe_storage_path(&state.config.storage_dir, &thumb_key) {
        let _ = fs::remove_file(p).await;
    }

    record_trip_activity(
        state,
        &trip.id,
        &user.id,
        "photo:deleted",
        &format!("{} đã xóa một ảnh khỏi album chuyến đi", user.display_name),
        json!({ "photoId": photo_id }),
    )
    .await;

    api_json(StatusCode::OK, json!({ "ok": true }))
}

async fn handle_media_get(
    state: &AppState,
    headers: &HeaderMap,
    uri: &axum::http::Uri,
    photo_id: &str,
) -> Response {
    let user = authenticate_request(state, headers).await;
    let photo_row = match sqlx::query(
        "SELECT id, trip_id, storage_key, thumb_key, mime_type FROM photos WHERE id = $1 AND deleted_at IS NULL LIMIT 1",
    )
    .bind(photo_id)
    .fetch_optional(state.pool())
    .await
    {
        Ok(Some(r)) => r,
        Ok(None) => return api_error(StatusCode::NOT_FOUND, "NOT_FOUND", "Không tìm thấy ảnh."),
        Err(e) => return db_err(e),
    };

    let trip_id: String = photo_row.get("trip_id");
    let variant = match query_param(uri, "variant").as_deref() {
        Some("thumb") => "thumb",
        _ => "full",
    };
    let share_token = query_param(uri, "shareToken");
    let exp = query_param(uri, "exp").and_then(|s| s.parse::<i64>().ok());
    let sig = query_param(uri, "sig");

    let has_signed = match (exp, sig.as_deref()) {
        (Some(e), Some(s)) => {
            verify_media_signature(photo_id, variant, e, s, &state.config.media_signing_secret)
        }
        _ => false,
    };

    let trip = match load_trip_row(state.pool(), &trip_id).await {
        Ok(Some(t)) => t,
        Ok(None) => {
            return api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Không tìm thấy chuyến đi.",
            );
        }
        Err(r) => return r,
    };

    let membership_role = if let Some(ref u) = user {
        if trip.owner_id == u.id {
            Some("owner".to_string())
        } else {
            sqlx::query_scalar::<_, String>(
                "SELECT role FROM trip_members WHERE trip_id = $1 AND user_id = $2 LIMIT 1",
            )
            .bind(&trip.id)
            .bind(&u.id)
            .fetch_optional(state.pool())
            .await
            .ok()
            .flatten()
        }
    } else {
        None
    };

    let has_read = has_trip_read_access(
        &trip,
        membership_role.as_deref(),
        user.as_ref(),
        share_token.as_deref(),
    )
    .await;

    if !has_signed && !has_read {
        return api_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Bạn không có quyền truy cập tệp ảnh này.",
        );
    }

    let key: String = if variant == "thumb" {
        photo_row.get("thumb_key")
    } else {
        photo_row.get("storage_key")
    };
    let Some(path) = resolve_safe_storage_path(&state.config.storage_dir, &key) else {
        return api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Tệp ảnh không còn tồn tại trong kho lưu trữ.",
        );
    };
    let bytes = match fs::read(&path).await {
        Ok(b) => b,
        Err(_) => {
            return api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Tệp ảnh không còn tồn tại trong kho lưu trữ.",
            );
        }
    };

    let mime: String = photo_row.get("mime_type");
    let cache = if trip.visibility == "public" {
        "public, max-age=3600, stale-while-revalidate=86400"
    } else {
        "private, max-age=300"
    };

    let mut resp = Response::new(Body::from(bytes));
    *resp.status_mut() = StatusCode::OK;
    let h = resp.headers_mut();
    if let Ok(v) = HeaderValue::from_str(&mime) {
        h.insert(HeaderName::from_static("content-type"), v);
    }
    h.insert(
        HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        HeaderName::from_static("referrer-policy"),
        HeaderValue::from_static("no-referrer"),
    );
    h.insert(
        HeaderName::from_static("content-security-policy"),
        HeaderValue::from_static("default-src 'none'; sandbox"),
    );
    h.insert(
        HeaderName::from_static("cache-control"),
        HeaderValue::from_static(cache),
    );
    resp
}

// ─── Members Handlers ────────────────────────────────────────────────────────

fn role_capabilities(role: &str) -> Value {
    match role {
        "owner" => json!({
            "canView": true,
            "canEditItinerary": true,
            "canManageMembers": true,
            "canManageShare": true,
            "canApproveProposals": true,
            "canCompleteTrip": true,
            "summaryVi": "Toàn quyền chỉnh sửa lịch trình, phân quyền thành viên, chia sẻ và kết thúc chuyến đi.",
            "badgesVi": ["Chỉnh sửa lịch trình", "Quản lý thành viên & quyền", "Chia sẻ & kết thúc chuyến"],
        }),
        "editor" => json!({
            "canView": true,
            "canEditItinerary": true,
            "canManageMembers": false,
            "canManageShare": false,
            "canApproveProposals": false,
            "canCompleteTrip": false,
            "summaryVi": "Thêm/sửa/xóa điểm dừng, ghi chi phí, checklist, tải ảnh và tạo đề xuất.",
            "badgesVi": ["Chỉnh sửa lịch trình", "Chi phí, checklist & ảnh", "Tạo & bình chọn đề xuất"],
        }),
        _ => json!({
            "canView": true,
            "canEditItinerary": false,
            "canManageMembers": false,
            "canManageShare": false,
            "canApproveProposals": false,
            "canCompleteTrip": false,
            "summaryVi": "Xem lịch trình, bản đồ, bình chọn đề xuất và nhận cập nhật trực tiếp.",
            "badgesVi": ["Xem lịch trình & bản đồ", "Bình chọn đề xuất", "Nhận cập nhật trực tiếp"],
        }),
    }
}

fn role_priority(role: &str) -> u8 {
    match role {
        "owner" => 0,
        "editor" => 1,
        _ => 2,
    }
}

async fn handle_members_list(state: &AppState, headers: &HeaderMap, trip_id: &str) -> Response {
    let user = match require_auth(state, headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let (trip, _, effective_role) = match load_scoped_trip(state.pool(), trip_id, &user).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if effective_role == "stranger" {
        return api_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Chỉ thành viên chuyến đi mới được xem danh sách thành viên.",
        );
    }

    let rows = match sqlx::query(
        r#"
        SELECT tm.trip_id, tm.user_id, tm.role, tm.notify, tm.joined_at,
               u.display_name, u.username, u.avatar_url
        FROM trip_members tm
        INNER JOIN users u ON tm.user_id = u.id
        WHERE tm.trip_id = $1
        ORDER BY tm.joined_at ASC
        "#,
    )
    .bind(&trip.id)
    .fetch_all(state.pool())
    .await
    {
        Ok(r) => r,
        Err(e) => return db_err(e),
    };

    let mut members: Vec<(String, DateTime<Utc>, String, String, Value)> = Vec::new();
    let mut has_owner = false;

    for r in rows {
        let uid: String = r.get("user_id");
        if uid == trip.owner_id {
            has_owner = true;
        }
        let raw_role: String = r.get("role");
        let role = if uid == trip.owner_id {
            "owner".to_string()
        } else {
            raw_role
        };
        let joined_at: DateTime<Utc> = r.get("joined_at");
        let dn: String = r.try_get("display_name").unwrap_or_default();
        let un: String = r.try_get("username").unwrap_or_default();
        let dname = if dn.is_empty() {
            if un.is_empty() {
                "Thành viên".to_string()
            } else {
                un.clone()
            }
        } else {
            dn
        };
        let dto = json!({
            "tripId": r.get::<String, _>("trip_id"),
            "userId": uid,
            "role": role,
            "notify": r.get::<bool, _>("notify"),
            "joinedAt": joined_at.to_rfc3339(),
            "displayName": dname,
            "username": un,
            "avatarUrl": r.get::<Option<String>, _>("avatar_url"),
            "permissions": role_capabilities(&role),
        });
        members.push((role, joined_at, dname, uid, dto));
    }

    if !has_owner
        && let Ok(Some(orow)) = sqlx::query(
            "SELECT id, display_name, username, avatar_url FROM users WHERE id = $1 LIMIT 1",
        )
        .bind(&trip.owner_id)
        .fetch_optional(state.pool())
        .await
    {
        let uid: String = orow.get("id");
        let dn: String = orow.get("display_name");
        let un: String = orow.get("username");
        let dname = if dn.is_empty() { un.clone() } else { dn };
        let dto = json!({
            "tripId": trip.id,
            "userId": uid,
            "role": "owner",
            "notify": true,
            "joinedAt": trip.created_at.to_rfc3339(),
            "displayName": dname,
            "username": un,
            "avatarUrl": orow.get::<Option<String>, _>("avatar_url"),
            "permissions": role_capabilities("owner"),
        });
        members.push(("owner".to_string(), trip.created_at, dname, uid, dto));
    }

    members.sort_by(|a, b| {
        role_priority(&a.0)
            .cmp(&role_priority(&b.0))
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.to_lowercase().cmp(&b.2.to_lowercase()))
            .then_with(|| a.3.cmp(&b.3))
    });

    let mut owners = 0usize;
    let mut editors = 0usize;
    let mut viewers = 0usize;
    let mut dtos = Vec::with_capacity(members.len());
    for (role, _, _, _, dto) in members {
        match role.as_str() {
            "owner" => owners += 1,
            "editor" => editors += 1,
            _ => viewers += 1,
        }
        dtos.push(dto);
    }

    api_json(
        StatusCode::OK,
        json!({
            "members": dtos,
            "summary": {
                "total": dtos.len(),
                "owners": owners,
                "editors": editors,
                "viewers": viewers,
            }
        }),
    )
}

async fn handle_members_leave(state: &AppState, headers: &HeaderMap, trip_id: &str) -> Response {
    let user = match require_auth(state, headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let (trip, membership, _) = match load_scoped_trip(state.pool(), trip_id, &user).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if trip.owner_id == user.id || membership.is_none() {
        return api_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Chủ chuyến đi không thể tự rời chuyến; chỉ thành viên mới có thể rời.",
        );
    }

    if let Err(e) = sqlx::query("DELETE FROM trip_members WHERE trip_id = $1 AND user_id = $2")
        .bind(&trip.id)
        .bind(&user.id)
        .execute(state.pool())
        .await
    {
        return db_err(e);
    }

    record_trip_activity(
        state,
        &trip.id,
        &user.id,
        "member:left",
        &format!("{} đã rời khỏi chuyến đi.", user.display_name),
        json!({ "userId": user.id }),
    )
    .await;

    api_json(StatusCode::OK, json!({ "left": true }))
}

async fn handle_members_update_role(
    state: &AppState,
    headers: &HeaderMap,
    trip_id: &str,
    target_user_id: &str,
    req: Request,
) -> Response {
    let user = match require_auth(state, headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Err(r) = assert_verified_user(&user) {
        return r;
    }
    let body = match read_json_body(req).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let next_role = body.get("role").and_then(|v| v.as_str()).unwrap_or("");
    if next_role != "editor" && next_role != "viewer" {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Vai trò thành viên không hợp lệ.",
        );
    }

    let (trip, _, _) = match load_scoped_trip(state.pool(), trip_id, &user).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if !can_manage_members(&user, &trip) {
        return api_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Chỉ chủ chuyến đi mới được thay đổi vai trò thành viên.",
        );
    }
    if target_user_id == trip.owner_id {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Không thể thay đổi vai trò của chủ chuyến đi cuối cùng.",
        );
    }

    let mut tx = match state.pool().begin().await {
        Ok(t) => t,
        Err(e) => return db_err(e),
    };
    let updated = match sqlx::query(
        r#"
        UPDATE trip_members SET role = $3
        WHERE trip_id = $1 AND user_id = $2
        RETURNING trip_id, user_id, role, notify, joined_at
        "#,
    )
    .bind(&trip.id)
    .bind(target_user_id)
    .bind(next_role)
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(Some(r)) => r,
        Ok(None) => {
            return api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Không tìm thấy thành viên trong chuyến đi.",
            );
        }
        Err(e) => return db_err(e),
    };

    record_audit_log_tx(
        &mut tx,
        &user.id,
        "trip.member.role_change",
        "trip",
        &trip.id,
        "allowed",
        None,
        Some(json!({ "targetUserId": target_user_id, "role": next_role })),
        None,
    )
    .await;

    if let Err(e) = tx.commit().await {
        return db_err(e);
    }

    let target_user =
        sqlx::query("SELECT display_name, username, avatar_url FROM users WHERE id = $1 LIMIT 1")
            .bind(target_user_id)
            .fetch_optional(state.pool())
            .await
            .ok()
            .flatten();

    let (t_dname, t_uname, t_avatar): (String, String, Option<String>) = match target_user {
        Some(r) => {
            let dn: String = r.get("display_name");
            let un: String = r.get("username");
            let av: Option<String> = r.get("avatar_url");
            (if dn.is_empty() { un.clone() } else { dn }, un, av)
        }
        None => ("Thành viên".to_string(), String::new(), None),
    };

    record_trip_activity(
        state,
        &trip.id,
        &user.id,
        "member:role_changed",
        &format!(
            "{} đã đổi vai trò của {} thành {}.",
            user.display_name,
            t_dname,
            if next_role == "editor" {
                "Chỉnh sửa"
            } else {
                "Chỉ xem"
            }
        ),
        json!({ "targetUserId": target_user_id, "role": next_role }),
    )
    .await;

    let joined_at: DateTime<Utc> = updated.get("joined_at");
    api_json(
        StatusCode::OK,
        json!({
            "member": {
                "tripId": updated.get::<String, _>("trip_id"),
                "userId": updated.get::<String, _>("user_id"),
                "role": next_role,
                "notify": updated.get::<bool, _>("notify"),
                "joinedAt": joined_at.to_rfc3339(),
                "displayName": t_dname,
                "username": t_uname,
                "avatarUrl": t_avatar,
                "permissions": role_capabilities(next_role),
            }
        }),
    )
}

async fn handle_members_remove(
    state: &AppState,
    headers: &HeaderMap,
    trip_id: &str,
    target_user_id: &str,
) -> Response {
    let user = match require_auth(state, headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Err(r) = assert_verified_user(&user) {
        return r;
    }
    let (trip, _, _) = match load_scoped_trip(state.pool(), trip_id, &user).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if !can_manage_members(&user, &trip) {
        return api_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Chỉ chủ chuyến đi mới được xóa thành viên.",
        );
    }
    if target_user_id == trip.owner_id {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Không thể xóa chủ chuyến đi cuối cùng.",
        );
    }

    let mut tx = match state.pool().begin().await {
        Ok(t) => t,
        Err(e) => return db_err(e),
    };
    let deleted = match sqlx::query(
        "DELETE FROM trip_members WHERE trip_id = $1 AND user_id = $2 RETURNING user_id",
    )
    .bind(&trip.id)
    .bind(target_user_id)
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(Some(r)) => r,
        Ok(None) => {
            return api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Không tìm thấy thành viên cần xóa.",
            );
        }
        Err(e) => return db_err(e),
    };
    let _: String = deleted.get("user_id");

    record_audit_log_tx(
        &mut tx,
        &user.id,
        "trip.member.remove",
        "trip",
        &trip.id,
        "allowed",
        None,
        None,
        Some(json!({ "targetUserId": target_user_id })),
    )
    .await;

    if let Err(e) = tx.commit().await {
        return db_err(e);
    }

    record_trip_activity(
        state,
        &trip.id,
        &user.id,
        "member:removed",
        &format!("{} đã xóa thành viên khỏi chuyến đi.", user.display_name),
        json!({ "targetUserId": target_user_id }),
    )
    .await;

    api_json(StatusCode::OK, json!({ "removed": true }))
}

// ─── Invites Handlers ────────────────────────────────────────────────────────

fn to_invite_dto(r: &sqlx::postgres::PgRow, now: DateTime<Utc>) -> Value {
    let expires_at: DateTime<Utc> = r.get("expires_at");
    let revoked_at: Option<DateTime<Utc>> = r.get("revoked_at");
    let max_uses: Option<i32> = r.get("max_uses");
    let used_count: i32 = r.get("used_count");
    let created_at: DateTime<Utc> = r.get("created_at");
    let active =
        expires_at > now && revoked_at.is_none() && max_uses.is_none_or(|m| used_count < m);
    json!({
        "id": r.get::<String, _>("id"),
        "tripId": r.get::<String, _>("trip_id"),
        "role": r.get::<String, _>("role"),
        "expiresAt": expires_at.to_rfc3339(),
        "maxUses": max_uses,
        "usedCount": used_count,
        "revokedAt": revoked_at.map(|d| d.to_rfc3339()),
        "createdAt": created_at.to_rfc3339(),
        "active": active,
    })
}

async fn handle_invites_list(state: &AppState, headers: &HeaderMap, trip_id: &str) -> Response {
    let user = match require_auth(state, headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let (trip, _, _) = match load_scoped_trip(state.pool(), trip_id, &user).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if !can_manage_members(&user, &trip) {
        return api_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Chỉ chủ chuyến đi mới được xem danh sách link mời.",
        );
    }

    let rows = match sqlx::query(
        r#"
        SELECT id, trip_id, role, expires_at, max_uses, used_count, revoked_at, created_at
        FROM trip_invites
        WHERE trip_id = $1
        ORDER BY created_at DESC
        "#,
    )
    .bind(&trip.id)
    .fetch_all(state.pool())
    .await
    {
        Ok(r) => r,
        Err(e) => return db_err(e),
    };

    let now = Utc::now();
    let invites: Vec<Value> = rows.iter().map(|r| to_invite_dto(r, now)).collect();
    api_json(StatusCode::OK, json!({ "invites": invites }))
}

async fn handle_invites_create(
    state: &AppState,
    headers: &HeaderMap,
    trip_id: &str,
    req: Request,
) -> Response {
    let user = match require_auth(state, headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Err(r) = assert_verified_user(&user) {
        return r;
    }
    let body = match read_json_body(req).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let role = body
        .get("role")
        .and_then(|v| v.as_str())
        .unwrap_or("editor");
    if role != "editor" && role != "viewer" {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Vai trò mời không hợp lệ.",
        );
    }
    let expires_in_hours = body
        .get("expiresInHours")
        .and_then(|v| v.as_i64().or_else(|| v.as_str()?.parse::<i64>().ok()))
        .unwrap_or(72);
    if !(1..=720).contains(&expires_in_hours) {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Thời hạn link mời không hợp lệ.",
        );
    }
    let max_uses = match body.get("maxUses") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let m = v
                .as_i64()
                .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
                .unwrap_or(0);
            if !(1..=100).contains(&m) {
                return api_error(
                    StatusCode::BAD_REQUEST,
                    "VALIDATION_ERROR",
                    "Số lượt sử dụng tối đa phải từ 1 đến 100.",
                );
            }
            Some(m as i32)
        }
    };

    let (trip, _, _) = match load_scoped_trip(state.pool(), trip_id, &user).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if !can_manage_members(&user, &trip) {
        return api_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Chỉ chủ chuyến đi mới được tạo link mời.",
        );
    }

    let raw_token =
        tt_auth::crypto::generate_secure_token(Some(32.0)).expect("secure token generation");
    let token_hash = tt_auth::crypto::sha256_hex(raw_token.clone()).expect("sha256 hex");
    let now = Utc::now();
    let expires_at = now + ChronoDuration::hours(expires_in_hours);
    let invite_id = Uuid::new_v4().to_string();

    let mut tx = match state.pool().begin().await {
        Ok(t) => t,
        Err(e) => return db_err(e),
    };
    let row = match sqlx::query(
        r#"
        INSERT INTO trip_invites (id, trip_id, created_by, token_hash, role, expires_at, max_uses, used_count, created_at)
        VALUES ($1, $2, $3, $4, $5, $6, $7, 0, $8)
        RETURNING id, trip_id, role, expires_at, max_uses, used_count, revoked_at, created_at
        "#,
    )
    .bind(&invite_id)
    .bind(&trip.id)
    .bind(&user.id)
    .bind(&token_hash)
    .bind(role)
    .bind(expires_at)
    .bind(max_uses)
    .bind(now)
    .fetch_one(&mut *tx)
    .await
    {
        Ok(r) => r,
        Err(e) => return db_err(e),
    };

    record_audit_log_tx(
        &mut tx,
        &user.id,
        "trip.invite.create",
        "trip",
        &trip.id,
        "allowed",
        None,
        Some(json!({ "inviteId": invite_id, "role": role, "maxUses": max_uses })),
        None,
    )
    .await;

    if let Err(e) = tx.commit().await {
        return db_err(e);
    }

    api_json(
        StatusCode::CREATED,
        json!({
            "invite": to_invite_dto(&row, now),
            "token": raw_token,
            "invitePath": format!("/join/{raw_token}"),
            "deepLink": format!("triptracker://join/{raw_token}"),
        }),
    )
}

async fn handle_invites_revoke(
    state: &AppState,
    headers: &HeaderMap,
    trip_id: &str,
    invite_id: &str,
) -> Response {
    let user = match require_auth(state, headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Err(r) = assert_verified_user(&user) {
        return r;
    }
    let (trip, _, _) = match load_scoped_trip(state.pool(), trip_id, &user).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if !can_manage_members(&user, &trip) {
        return api_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Chỉ chủ chuyến đi mới được thu hồi link mời.",
        );
    }

    let mut tx = match state.pool().begin().await {
        Ok(t) => t,
        Err(e) => return db_err(e),
    };
    let updated = match sqlx::query(
        "UPDATE trip_invites SET revoked_at = $3 WHERE id = $1 AND trip_id = $2 RETURNING id",
    )
    .bind(invite_id)
    .bind(&trip.id)
    .bind(Utc::now())
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(Some(r)) => r,
        Ok(None) => {
            return api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Không tìm thấy link mời cần thu hồi.",
            );
        }
        Err(e) => return db_err(e),
    };
    let _: String = updated.get("id");

    record_audit_log_tx(
        &mut tx,
        &user.id,
        "trip.invite.revoke",
        "trip",
        &trip.id,
        "allowed",
        None,
        None,
        Some(json!({ "inviteId": invite_id })),
    )
    .await;

    if let Err(e) = tx.commit().await {
        return db_err(e);
    }

    api_json(StatusCode::OK, json!({ "revoked": true }))
}

async fn handle_invite_preview(state: &AppState, raw_token: &str) -> Response {
    let cleaned = raw_token.trim();
    if cleaned.is_empty() {
        return api_error(StatusCode::NOT_FOUND, "NOT_FOUND", "Link mời không hợp lệ.");
    }
    let token_hash = tt_auth::crypto::sha256_hex(cleaned.to_string()).expect("sha256");

    let row = match sqlx::query(
        r#"
        SELECT ti.role, ti.expires_at, ti.max_uses, ti.used_count, ti.revoked_at,
               t.id AS trip_id, t.name AS trip_name,
               u.display_name AS owner_display_name, u.username AS owner_username
        FROM trip_invites ti
        INNER JOIN trips t ON ti.trip_id = t.id
        INNER JOIN users u ON t.owner_id = u.id
        WHERE ti.token_hash = $1 AND t.deleted_at IS NULL
        LIMIT 1
        "#,
    )
    .bind(&token_hash)
    .fetch_optional(state.pool())
    .await
    {
        Ok(Some(r)) => r,
        Ok(None) => {
            return api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Link mời không tồn tại hoặc chuyến đi đã bị xóa.",
            );
        }
        Err(e) => return db_err(e),
    };

    let revoked_at: Option<DateTime<Utc>> = row.get("revoked_at");
    let expires_at: DateTime<Utc> = row.get("expires_at");
    let max_uses: Option<i32> = row.get("max_uses");
    let used_count: i32 = row.get("used_count");

    if revoked_at.is_some() {
        return api_error(
            StatusCode::GONE,
            "INVITE_INVALID",
            "Link mời này đã bị chủ chuyến đi thu hồi.",
        );
    }
    if expires_at <= Utc::now() {
        return api_error(
            StatusCode::GONE,
            "INVITE_INVALID",
            "Link mời này đã hết hạn.",
        );
    }
    if max_uses.is_some_and(|m| used_count >= m) {
        return api_error(
            StatusCode::GONE,
            "INVITE_INVALID",
            "Link mời này đã đạt giới hạn lượt tham gia.",
        );
    }

    let odn: String = row.get("owner_display_name");
    let oun: String = row.get("owner_username");
    let mut resp = api_json(
        StatusCode::OK,
        json!({
            "preview": {
                "tripId": row.get::<String, _>("trip_id"),
                "tripName": row.get::<String, _>("trip_name"),
                "ownerDisplayName": if odn.is_empty() { oun } else { odn },
                "role": row.get::<String, _>("role"),
                "expiresAt": expires_at.to_rfc3339(),
                "maxUses": max_uses,
                "usedCount": used_count,
            }
        }),
    );
    resp.headers_mut().insert(
        HeaderName::from_static("referrer-policy"),
        HeaderValue::from_static("no-referrer"),
    );
    resp
}

async fn handle_invite_accept(state: &AppState, headers: &HeaderMap, raw_token: &str) -> Response {
    let user = match require_auth(state, headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Err(r) = assert_verified_user(&user) {
        return r;
    }
    let cleaned = raw_token.trim();
    if cleaned.is_empty() {
        return api_error(StatusCode::NOT_FOUND, "NOT_FOUND", "Link mời không hợp lệ.");
    }
    let token_hash = tt_auth::crypto::sha256_hex(cleaned.to_string()).expect("sha256");
    let now = Utc::now();

    let mut tx = match state.pool().begin().await {
        Ok(t) => t,
        Err(e) => return db_err(e),
    };

    let row = match sqlx::query(
        r#"
        SELECT ti.id AS invite_id, ti.role, ti.expires_at, ti.revoked_at,
               t.id AS trip_id, t.owner_id, t.visibility
        FROM trip_invites ti
        INNER JOIN trips t ON ti.trip_id = t.id
        WHERE ti.token_hash = $1 AND t.deleted_at IS NULL
        LIMIT 1
        "#,
    )
    .bind(&token_hash)
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(Some(r)) => r,
        Ok(None) => {
            return api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Link mời không tồn tại.",
            );
        }
        Err(e) => return db_err(e),
    };

    let invite_id: String = row.get("invite_id");
    let invite_role: String = row.get("role");
    let expires_at: DateTime<Utc> = row.get("expires_at");
    let revoked_at: Option<DateTime<Utc>> = row.get("revoked_at");
    let trip_id: String = row.get("trip_id");
    let owner_id: String = row.get("owner_id");
    let visibility: String = row.get("visibility");

    if revoked_at.is_some() {
        return api_error(
            StatusCode::GONE,
            "INVITE_INVALID",
            "Link mời này đã bị thu hồi.",
        );
    }
    if expires_at <= now {
        return api_error(
            StatusCode::GONE,
            "INVITE_INVALID",
            "Link mời này đã hết hạn.",
        );
    }

    if owner_id == user.id {
        let _ = tx.commit().await;
        return api_json(
            StatusCode::OK,
            json!({ "tripId": trip_id, "role": "owner", "alreadyMember": true }),
        );
    }

    if let Ok(Some(existing)) =
        sqlx::query("SELECT role FROM trip_members WHERE trip_id = $1 AND user_id = $2 LIMIT 1")
            .bind(&trip_id)
            .bind(&user.id)
            .fetch_optional(&mut *tx)
            .await
    {
        let existing_role: String = existing.get("role");
        let _ = tx.commit().await;
        return api_json(
            StatusCode::OK,
            json!({ "tripId": trip_id, "role": existing_role, "alreadyMember": true }),
        );
    }

    let updated = match sqlx::query(
        r#"
        UPDATE trip_invites SET used_count = used_count + 1
        WHERE id = $1 AND revoked_at IS NULL AND expires_at > $2
          AND (max_uses IS NULL OR used_count < max_uses)
        RETURNING id
        "#,
    )
    .bind(&invite_id)
    .bind(now)
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(Some(r)) => r,
        Ok(None) => {
            return api_error(
                StatusCode::GONE,
                "INVITE_INVALID",
                "Link mời này đã hết lượt sử dụng hoặc không còn hiệu lực.",
            );
        }
        Err(e) => return db_err(e),
    };
    let _: String = updated.get("id");

    if let Err(e) = sqlx::query(
        "INSERT INTO trip_members (trip_id, user_id, role, notify, joined_at) VALUES ($1, $2, $3, true, $4)",
    )
    .bind(&trip_id)
    .bind(&user.id)
    .bind(&invite_role)
    .bind(now)
    .execute(&mut *tx)
    .await
    {
        return db_err(e);
    }

    if visibility == "private"
        && let Err(e) =
            sqlx::query("UPDATE trips SET visibility = 'members', updated_at = $2 WHERE id = $1")
                .bind(&trip_id)
                .bind(now)
                .execute(&mut *tx)
                .await
    {
        return db_err(e);
    }

    if let Err(e) = tx.commit().await {
        return db_err(e);
    }

    record_trip_activity(
        state,
        &trip_id,
        &user.id,
        "member:joined",
        &format!(
            "{} đã tham gia chuyến đi với vai trò {}.",
            user.display_name,
            if invite_role == "editor" {
                "Chỉnh sửa"
            } else {
                "Chỉ xem"
            }
        ),
        json!({ "userId": user.id, "role": invite_role }),
    )
    .await;

    api_json(
        StatusCode::OK,
        json!({ "tripId": trip_id, "role": invite_role, "alreadyMember": false }),
    )
}

// ─── Share & Fork Handlers ───────────────────────────────────────────────────

fn try_decrypt_share_path(encrypted: Option<&str>) -> Option<String> {
    let enc = encrypted?;
    let tok = tt_auth::crypto::decrypt_secret(enc.to_string(), None).ok()?;
    if tok.is_empty() {
        None
    } else {
        Some(format!("/s/{tok}"))
    }
}

fn to_share_link_dto(r: &sqlx::postgres::PgRow, now: DateTime<Utc>) -> Value {
    let expires_at: DateTime<Utc> = r.get("expires_at");
    let revoked_at: Option<DateTime<Utc>> = r.get("revoked_at");
    let max_uses: Option<i32> = r.get("max_uses");
    let use_count: i32 = r.get("use_count");
    let hide_costs: bool = r.try_get("hide_costs").unwrap_or(true);
    let created_at: DateTime<Utc> = r.get("created_at");
    let enc: Option<String> = r.get("token_encrypted");
    let active = expires_at > now && revoked_at.is_none() && max_uses.is_none_or(|m| use_count < m);
    json!({
        "id": r.get::<String, _>("id"),
        "tripId": r.get::<String, _>("trip_id"),
        "role": r.get::<String, _>("role"),
        "expiresAt": expires_at.to_rfc3339(),
        "revokedAt": revoked_at.map(|d| d.to_rfc3339()),
        "maxUses": max_uses,
        "useCount": use_count,
        "hideCosts": hide_costs,
        "createdAt": created_at.to_rfc3339(),
        "active": active,
        "sharePath": if active { try_decrypt_share_path(enc.as_deref()) } else { None },
    })
}

async fn handle_share_get(state: &AppState, headers: &HeaderMap, trip_id: &str) -> Response {
    let user = match require_auth(state, headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let (trip, _, _) = match load_scoped_trip(state.pool(), trip_id, &user).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if !can_manage_members(&user, &trip) {
        return api_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Chỉ chủ chuyến đi mới được xem cài đặt chia sẻ.",
        );
    }

    let can_expose = trip.share_token_hash.is_some()
        && (trip.visibility == "link" || trip.visibility == "public");
    let share_path = if can_expose {
        try_decrypt_share_path(trip.share_token_encrypted.as_deref())
    } else {
        None
    };

    api_json(
        StatusCode::OK,
        json!({
            "share": {
                "tripId": trip.id,
                "visibility": trip.visibility,
                "hasShareLink": trip.share_token_hash.is_some(),
                "hideCostsInShare": trip.hide_costs_in_share,
                "hideLodgingInShare": trip.hide_lodging_in_share,
                "sharePath": share_path,
            }
        }),
    )
}

async fn handle_share_update(
    state: &AppState,
    headers: &HeaderMap,
    trip_id: &str,
    req: Request,
) -> Response {
    let user = match require_auth(state, headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Err(r) = assert_verified_user(&user) {
        return r;
    }
    let body = match read_json_body(req).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let obj = body.as_object().cloned().unwrap_or_default();
    if obj.is_empty() {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Cần ít nhất một tùy chọn chia sẻ để cập nhật.",
        );
    }

    let (trip, _, _) = match load_scoped_trip(state.pool(), trip_id, &user).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if !can_manage_members(&user, &trip) {
        return api_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Chỉ chủ chuyến đi mới được thay đổi quyền chia sẻ.",
        );
    }

    let next_visibility = match obj.get("visibility").and_then(|v| v.as_str()) {
        Some(raw) => {
            let v = if raw.trim() == "unlisted" {
                "link"
            } else {
                raw.trim()
            };
            if !matches!(v, "private" | "members" | "link" | "public") {
                return api_error(
                    StatusCode::BAD_REQUEST,
                    "VALIDATION_ERROR",
                    "Chế độ hiển thị không hợp lệ.",
                );
            }
            v.to_string()
        }
        None => trip.visibility.clone(),
    };
    let rotate = obj
        .get("rotateShareToken")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let next_hide_costs = obj
        .get("hideCostsInShare")
        .and_then(|v| v.as_bool())
        .unwrap_or(trip.hide_costs_in_share);
    let next_hide_lodging = obj
        .get("hideLodgingInShare")
        .and_then(|v| v.as_bool())
        .unwrap_or(trip.hide_lodging_in_share);

    let mut next_hash = trip.share_token_hash.clone();
    let mut next_enc = trip.share_token_encrypted.clone();
    let mut fresh_token: Option<String> = None;

    if next_visibility == "private" || next_visibility == "members" {
        next_hash = None;
        next_enc = None;
    } else if (next_visibility == "link" || next_visibility == "public")
        && (next_hash.is_none() || rotate)
    {
        let tok = tt_auth::crypto::generate_secure_token(Some(32.0)).expect("token");
        next_hash = Some(tt_auth::crypto::sha256_hex(tok.clone()).expect("sha256"));
        next_enc = Some(tt_auth::crypto::encrypt_secret(tok.clone(), None).expect("encrypt"));
        fresh_token = Some(tok);
    }

    let mut tx = match state.pool().begin().await {
        Ok(t) => t,
        Err(e) => return db_err(e),
    };
    if let Err(e) = sqlx::query(
        r#"
        UPDATE trips
        SET visibility = $2, share_token_hash = $3, share_token_encrypted = $4,
            hide_costs_in_share = $5, hide_lodging_in_share = $6, updated_at = $7
        WHERE id = $1
        "#,
    )
    .bind(&trip.id)
    .bind(&next_visibility)
    .bind(&next_hash)
    .bind(&next_enc)
    .bind(next_hide_costs)
    .bind(next_hide_lodging)
    .bind(Utc::now())
    .execute(&mut *tx)
    .await
    {
        return db_err(e);
    }

    record_audit_log_tx(
        &mut tx,
        &user.id,
        "trip.share.settings_update",
        "trip",
        &trip.id,
        "allowed",
        Some(json!({
            "visibility": trip.visibility,
            "hideCostsInShare": trip.hide_costs_in_share,
            "hideLodgingInShare": trip.hide_lodging_in_share,
        })),
        Some(json!({
            "visibility": next_visibility,
            "hideCostsInShare": next_hide_costs,
            "hideLodgingInShare": next_hide_lodging,
            "rotatedShareToken": fresh_token.is_some(),
        })),
        None,
    )
    .await;

    if let Err(e) = tx.commit().await {
        return db_err(e);
    }

    record_trip_activity(
        state,
        &trip.id,
        &user.id,
        "share:updated",
        &format!(
            "{} đã cập nhật chế độ chia sẻ chuyến đi.",
            user.display_name
        ),
        json!({ "visibility": next_visibility }),
    )
    .await;

    let share_path = fresh_token
        .as_ref()
        .map(|t| format!("/s/{t}"))
        .or_else(|| try_decrypt_share_path(next_enc.as_deref()));

    let mut share_obj = json!({
        "tripId": trip.id,
        "visibility": next_visibility,
        "hasShareLink": next_hash.is_some(),
        "hideCostsInShare": next_hide_costs,
        "hideLodgingInShare": next_hide_lodging,
        "sharePath": share_path,
    });
    if let Some(tok) = fresh_token {
        share_obj["shareToken"] = Value::String(tok);
    }

    api_json(StatusCode::OK, json!({ "share": share_obj }))
}

async fn handle_share_links_list(state: &AppState, headers: &HeaderMap, trip_id: &str) -> Response {
    let user = match require_auth(state, headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let (trip, _, _) = match load_scoped_trip(state.pool(), trip_id, &user).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if !can_manage_members(&user, &trip) {
        return api_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Chỉ chủ chuyến đi mới được xem danh sách liên kết chia sẻ.",
        );
    }

    let rows = match sqlx::query(
        r#"
        SELECT id, trip_id, role, expires_at, revoked_at, max_uses, use_count, hide_costs, token_encrypted, created_at
        FROM share_links
        WHERE trip_id = $1
        ORDER BY created_at DESC
        "#,
    )
    .bind(&trip.id)
    .fetch_all(state.pool())
    .await
    {
        Ok(r) => r,
        Err(e) => return db_err(e),
    };

    let now = Utc::now();
    let links: Vec<Value> = rows.iter().map(|r| to_share_link_dto(r, now)).collect();
    api_json(StatusCode::OK, json!({ "links": links }))
}

async fn handle_share_links_create(
    state: &AppState,
    headers: &HeaderMap,
    trip_id: &str,
    req: Request,
) -> Response {
    let user = match require_auth(state, headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Err(r) = assert_verified_user(&user) {
        return r;
    }
    let body = match read_json_body(req).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let role = body
        .get("role")
        .and_then(|v| v.as_str())
        .unwrap_or("viewer");
    if role != "viewer" && role != "editor" {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Vai trò liên kết chia sẻ không hợp lệ.",
        );
    }
    let expires_in_hours = body
        .get("expiresInHours")
        .and_then(|v| v.as_i64().or_else(|| v.as_str()?.parse::<i64>().ok()))
        .unwrap_or(168);
    if expires_in_hours < 1 {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Thời hạn tối thiểu 1 giờ.",
        );
    }
    if expires_in_hours > 24 * 90 {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Thời hạn tối đa 90 ngày.",
        );
    }
    let max_uses = match body.get("maxUses") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let m = v
                .as_i64()
                .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
                .unwrap_or(0);
            if !(1..=500).contains(&m) {
                return api_error(
                    StatusCode::BAD_REQUEST,
                    "VALIDATION_ERROR",
                    "Số lượt sử dụng tối đa phải từ 1 đến 500.",
                );
            }
            Some(m as i32)
        }
    };

    let (trip, _, _) = match load_scoped_trip(state.pool(), trip_id, &user).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if !can_manage_members(&user, &trip) {
        return api_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Chỉ chủ chuyến đi mới được tạo liên kết chia sẻ.",
        );
    }

    let raw_token = tt_auth::crypto::generate_secure_token(Some(32.0)).expect("token");
    let token_hash = tt_auth::crypto::sha256_hex(raw_token.clone()).expect("sha256");
    let token_encrypted = tt_auth::crypto::encrypt_secret(raw_token.clone(), None).expect("enc");
    let now = Utc::now();
    let expires_at = now + ChronoDuration::hours(expires_in_hours);
    let link_id = Uuid::new_v4().to_string();

    let hide_costs = body
        .get("hideCosts")
        .and_then(|v| v.as_bool())
        .or_else(|| body.get("hideCostsInShare").and_then(|v| v.as_bool()))
        .unwrap_or(trip.hide_costs_in_share);

    let mut tx = match state.pool().begin().await {
        Ok(t) => t,
        Err(e) => return db_err(e),
    };
    let row = match sqlx::query(
        r#"
        INSERT INTO share_links (id, trip_id, created_by, token_hash, token_encrypted, role, expires_at, max_uses, use_count, hide_costs, hide_lodging, created_at)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 0, $9, $10, $11)
        RETURNING id, trip_id, role, expires_at, revoked_at, max_uses, use_count, hide_costs, token_encrypted, created_at
        "#,
    )
    .bind(&link_id)
    .bind(&trip.id)
    .bind(&user.id)
    .bind(&token_hash)
    .bind(&token_encrypted)
    .bind(role)
    .bind(expires_at)
    .bind(max_uses)
    .bind(hide_costs)
    .bind(trip.hide_lodging_in_share)
    .bind(now)
    .fetch_one(&mut *tx)
    .await
    {
        Ok(r) => r,
        Err(e) => return db_err(e),
    };

    record_audit_log_tx(
        &mut tx,
        &user.id,
        "trip.share_link.create",
        "trip",
        &trip.id,
        "allowed",
        None,
        Some(json!({ "linkId": link_id, "role": role })),
        None,
    )
    .await;

    if let Err(e) = tx.commit().await {
        return db_err(e);
    }

    api_json(
        StatusCode::CREATED,
        json!({
            "link": to_share_link_dto(&row, now),
            "token": raw_token,
            "sharePath": format!("/s/{raw_token}"),
        }),
    )
}

async fn handle_share_links_revoke(
    state: &AppState,
    headers: &HeaderMap,
    trip_id: &str,
    link_id: &str,
) -> Response {
    let user = match require_auth(state, headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Err(r) = assert_verified_user(&user) {
        return r;
    }
    let (trip, _, _) = match load_scoped_trip(state.pool(), trip_id, &user).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if !can_manage_members(&user, &trip) {
        return api_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Chỉ chủ chuyến đi mới được thu hồi liên kết chia sẻ.",
        );
    }

    let mut tx = match state.pool().begin().await {
        Ok(t) => t,
        Err(e) => return db_err(e),
    };
    let updated = match sqlx::query(
        "UPDATE share_links SET revoked_at = $3, token_encrypted = NULL WHERE id = $1 AND trip_id = $2 RETURNING id",
    )
    .bind(link_id)
    .bind(&trip.id)
    .bind(Utc::now())
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(Some(r)) => r,
        Ok(None) => {
            return api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Không tìm thấy liên kết chia sẻ.",
            );
        }
        Err(e) => return db_err(e),
    };
    let _: String = updated.get("id");

    record_audit_log_tx(
        &mut tx,
        &user.id,
        "trip.share_link.revoke",
        "trip",
        &trip.id,
        "allowed",
        None,
        None,
        Some(json!({ "linkId": link_id })),
    )
    .await;

    if let Err(e) = tx.commit().await {
        return db_err(e);
    }

    api_json(StatusCode::OK, json!({ "revoked": true }))
}

async fn load_redacted_trip_detail(
    pool: &PgPool,
    trip: &TripRow,
    hide_costs: bool,
    hide_lodging: bool,
) -> Result<Value, Response> {
    let day_rows = sqlx::query(
        "SELECT id, trip_id, position, label, title FROM days WHERE trip_id = $1 ORDER BY position ASC",
    )
    .bind(&trip.id)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let stop_rows = sqlx::query(
        r#"
        SELECT s.id, s.trip_id, s.day_id, s.position, s.place_id, s.custom_name, s.category,
               s.start_time, s.duration_min, s.note, s.cost, s.lat, s.lng, s.map_url,
               s.origin_name, s.origin_map_url, s.origin_lat, s.origin_lng, s.destination_name,
               s.photo_tips, s.trend_idea, s.reference_url, s.personal_review, s.personal_rating,
               s.status, s.checked_in_at, s.checked_in_by, s.version, s.created_at, s.updated_at,
               p.id AS p_id, p.region_id AS p_region_id, p.name AS p_name, p.area AS p_area,
               p.category AS p_category, p.description AS p_description, p.map_query AS p_map_query,
               p.price_range AS p_price_range, p.best_time AS p_best_time, p.duration_min AS p_duration_min,
               p.tags AS p_tags, p.hot AS p_hot, p.note AS p_note, p.lat AS p_lat, p.lng AS p_lng
        FROM stops s
        LEFT JOIN places p ON p.id = s.place_id
        WHERE s.trip_id = $1
        ORDER BY s.position ASC, s.start_time ASC
        "#,
    )
    .bind(&trip.id)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;

    let mut stops_by_day: HashMap<String, Vec<Value>> = HashMap::new();
    for s in stop_rows {
        let day_id: String = s.get("day_id");
        let s_cat: Option<String> = s.get("category");
        let p_id: Option<String> = s.get("p_id");
        let p_cat: Option<String> = s.get("p_category");
        let resolved_cat = s_cat
            .or(p_cat.clone())
            .unwrap_or_else(|| "check-in".to_string());
        let is_lodging = hide_lodging && resolved_cat == "luu-tru";

        let checked_in_at: Option<DateTime<Utc>> = s.get("checked_in_at");
        let created_at: DateTime<Utc> = s.get("created_at");
        let updated_at: DateTime<Utc> = s.get("updated_at");

        let place_json = if let Some(pid) = p_id {
            let p_area: String = s.get("p_area");
            json!({
                "id": pid,
                "regionId": s.get::<String, _>("p_region_id"),
                "name": if is_lodging { "Địa điểm lưu trú (đã ẩn chi tiết)".to_string() } else { s.get::<String, _>("p_name") },
                "area": p_area,
                "category": p_cat,
                "description": if is_lodging { String::new() } else { s.get::<String, _>("p_description") },
                "mapQuery": if is_lodging { p_area } else { s.get::<String, _>("p_map_query") },
                "priceRange": if hide_costs { Value::Null } else { json!(s.get::<Option<String>, _>("p_price_range")) },
                "bestTime": s.get::<Option<String>, _>("p_best_time"),
                "durationMin": s.get::<Option<i32>, _>("p_duration_min"),
                "tags": s.get::<Value, _>("p_tags"),
                "hot": s.get::<bool, _>("p_hot"),
                "note": if is_lodging { Value::Null } else { json!(s.get::<Option<String>, _>("p_note")) },
                "lat": if is_lodging { Value::Null } else { json!(s.get::<Option<f64>, _>("p_lat")) },
                "lng": if is_lodging { Value::Null } else { json!(s.get::<Option<f64>, _>("p_lng")) },
            })
        } else {
            Value::Null
        };

        let stop_json = json!({
            "id": s.get::<String, _>("id"),
            "tripId": s.get::<String, _>("trip_id"),
            "dayId": day_id,
            "position": s.get::<i32, _>("position"),
            "placeId": s.get::<Option<String>, _>("place_id"),
            "customName": if is_lodging { Value::String("Địa điểm lưu trú (đã ẩn chi tiết)".to_string()) } else { json!(s.get::<Option<String>, _>("custom_name")) },
            "startTime": s.get::<String, _>("start_time"),
            "durationMin": s.get::<i32, _>("duration_min"),
            "note": if is_lodging { Value::Null } else { json!(s.get::<Option<String>, _>("note")) },
            "cost": if hide_costs { Value::Null } else { json!(s.get::<Option<i32>, _>("cost")) },
            "lat": if is_lodging { Value::Null } else { json!(s.get::<Option<f64>, _>("lat")) },
            "lng": if is_lodging { Value::Null } else { json!(s.get::<Option<f64>, _>("lng")) },
            "mapUrl": if is_lodging { Value::Null } else { json!(s.get::<Option<String>, _>("map_url")) },
            "originName": if is_lodging { Value::Null } else { json!(s.get::<Option<String>, _>("origin_name")) },
            "originMapUrl": if is_lodging { Value::Null } else { json!(s.get::<Option<String>, _>("origin_map_url")) },
            "originLat": if is_lodging { Value::Null } else { json!(s.get::<Option<f64>, _>("origin_lat")) },
            "originLng": if is_lodging { Value::Null } else { json!(s.get::<Option<f64>, _>("origin_lng")) },
            "destinationName": if is_lodging { Value::Null } else { json!(s.get::<Option<String>, _>("destination_name")) },
            "photoTips": if is_lodging { Value::Null } else { json!(s.get::<Option<String>, _>("photo_tips")) },
            "trendIdea": if is_lodging { Value::Null } else { json!(s.get::<Option<String>, _>("trend_idea")) },
            "referenceUrl": if is_lodging { Value::Null } else { json!(s.get::<Option<String>, _>("reference_url")) },
            "personalReview": if is_lodging { Value::Null } else { json!(s.get::<Option<String>, _>("personal_review")) },
            "personalRating": if is_lodging { Value::Null } else { json!(s.get::<Option<i32>, _>("personal_rating")) },
            "status": s.get::<String, _>("status"),
            "checkedInAt": checked_in_at.map(|d| d.to_rfc3339()),
            "checkedInBy": s.get::<Option<String>, _>("checked_in_by"),
            "version": s.get::<i32, _>("version"),
            "createdAt": created_at.to_rfc3339(),
            "updatedAt": updated_at.to_rfc3339(),
            "place": place_json,
        });
        stops_by_day.entry(day_id).or_default().push(stop_json);
    }

    let days_json: Vec<Value> = day_rows
        .into_iter()
        .map(|d| {
            let did: String = d.get("id");
            let stops = stops_by_day.remove(&did).unwrap_or_default();
            json!({
                "id": did,
                "tripId": d.get::<String, _>("trip_id"),
                "position": d.get::<i32, _>("position"),
                "label": d.get::<String, _>("label"),
                "title": d.get::<String, _>("title"),
                "stops": stops,
            })
        })
        .collect();

    Ok(json!({
        "id": trip.id,
        "ownerId": trip.owner_id,
        "name": trip.name,
        "startDate": trip.start_date,
        "departure": trip.departure,
        "timezone": trip.timezone,
        "budget": if hide_costs { Value::Null } else { json!(trip.budget) },
        "status": trip.status,
        "visibility": trip.visibility,
        "role": "viewer",
        "days": days_json,
        "createdAt": trip.created_at.to_rfc3339(),
        "updatedAt": trip.updated_at.to_rfc3339(),
    }))
}

async fn handle_share_get_by_token(state: &AppState, raw_token: &str) -> Response {
    let cleaned = raw_token.trim();
    if cleaned.is_empty() {
        return api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Link chia sẻ không hợp lệ.",
        );
    }
    let token_hash = tt_auth::crypto::sha256_hex(cleaned.to_string()).expect("sha256");
    let now = Utc::now();

    if let Ok(Some(link_row)) = sqlx::query(
        r#"
        SELECT sl.id AS link_id, sl.revoked_at, sl.expires_at, sl.max_uses, sl.use_count,
               sl.hide_costs, sl.hide_lodging,
               t.id, t.owner_id, t.name, t.start_date, t.departure, t.timezone, t.budget, t.status,
               t.visibility, t.share_token_hash, t.share_token_encrypted,
               t.hide_costs_in_share, t.hide_lodging_in_share, t.created_at, t.updated_at
        FROM share_links sl
        INNER JOIN trips t ON sl.trip_id = t.id
        WHERE sl.token_hash = $1 AND t.deleted_at IS NULL
        LIMIT 1
        "#,
    )
    .bind(&token_hash)
    .fetch_optional(state.pool())
    .await
    {
        let link_id: String = link_row.get("link_id");
        let revoked_at: Option<DateTime<Utc>> = link_row.get("revoked_at");
        let expires_at: DateTime<Utc> = link_row.get("expires_at");
        let max_uses: Option<i32> = link_row.get("max_uses");
        let use_count: i32 = link_row.get("use_count");
        let hide_costs: bool = link_row.get("hide_costs");
        let hide_lodging: bool = link_row.get("hide_lodging");

        if revoked_at.is_some() || expires_at <= now || max_uses.is_some_and(|m| use_count >= m) {
            return api_error(
                StatusCode::GONE,
                "INVITE_INVALID",
                "Link chia sẻ đã hết hạn hoặc bị thu hồi.",
            );
        }

        if let Some(m) = max_uses {
            let upd = sqlx::query(
                "UPDATE share_links SET use_count = use_count + 1 WHERE id = $1 AND revoked_at IS NULL AND expires_at > $2 AND use_count < $3 RETURNING id",
            )
            .bind(&link_id)
            .bind(now)
            .bind(m)
            .fetch_optional(state.pool())
            .await
            .map_err(db_err);
            match upd {
                Ok(Some(_)) => {}
                Ok(None) => {
                    return api_error(
                        StatusCode::GONE,
                        "INVITE_INVALID",
                        "Link chia sẻ đã hết hạn, hết lượt hoặc bị thu hồi.",
                    );
                }
                Err(r) => return r,
            }
        }

        let trip = row_to_trip(&link_row);
        let redacted =
            match load_redacted_trip_detail(state.pool(), &trip, hide_costs, hide_lodging).await {
                Ok(v) => v,
                Err(r) => return r,
            };
        let mut resp = api_json(
            StatusCode::OK,
            json!({
                "trip": redacted,
                "hideCostsInShare": hide_costs,
                "hideLodgingInShare": hide_lodging,
            }),
        );
        resp.headers_mut().insert(
            HeaderName::from_static("referrer-policy"),
            HeaderValue::from_static("no-referrer"),
        );
        return resp;
    }

    let trip_row = match sqlx::query(
        r#"
        SELECT id, owner_id, name, start_date, departure, timezone, budget, status,
               visibility, share_token_hash, share_token_encrypted,
               hide_costs_in_share, hide_lodging_in_share, created_at, updated_at
        FROM trips
        WHERE deleted_at IS NULL AND (share_token_hash = $1 OR (id = $2 AND visibility = 'public'))
        LIMIT 1
        "#,
    )
    .bind(&token_hash)
    .bind(cleaned)
    .fetch_optional(state.pool())
    .await
    {
        Ok(Some(r)) => r,
        Ok(None) => {
            return api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Không tìm thấy lịch trình được chia sẻ.",
            );
        }
        Err(e) => return db_err(e),
    };

    let trip = row_to_trip(&trip_row);
    if trip.visibility != "link" && trip.visibility != "public" {
        return api_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Link chia sẻ đã bị thu hồi hoặc chuyến đi đang ở chế độ riêng tư.",
        );
    }

    let redacted = match load_redacted_trip_detail(
        state.pool(),
        &trip,
        trip.hide_costs_in_share,
        trip.hide_lodging_in_share,
    )
    .await
    {
        Ok(v) => v,
        Err(r) => return r,
    };

    let mut resp = api_json(
        StatusCode::OK,
        json!({
            "trip": redacted,
            "hideCostsInShare": trip.hide_costs_in_share,
            "hideLodgingInShare": trip.hide_lodging_in_share,
        }),
    );
    resp.headers_mut().insert(
        HeaderName::from_static("referrer-policy"),
        HeaderValue::from_static("no-referrer"),
    );
    resp
}

async fn handle_share_events(
    state: &AppState,
    _headers: &HeaderMap,
    _uri: &axum::http::Uri,
    raw_token: &str,
) -> Response {
    let cleaned = raw_token.trim();
    if cleaned.is_empty() {
        return api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Kênh realtime không hợp lệ.",
        );
    }
    let token_hash = tt_auth::crypto::sha256_hex(cleaned.to_string()).expect("sha256");

    let trip_id: String = if let Ok(Some(link)) = sqlx::query(
        r#"
        SELECT sl.trip_id, sl.revoked_at, sl.expires_at, sl.max_uses, sl.use_count
        FROM share_links sl
        INNER JOIN trips t ON t.id = sl.trip_id
        WHERE sl.token_hash = $1 AND t.deleted_at IS NULL
        LIMIT 1
        "#,
    )
    .bind(&token_hash)
    .fetch_optional(state.pool())
    .await
    {
        let revoked_at: Option<DateTime<Utc>> = link.get("revoked_at");
        let expires_at: DateTime<Utc> = link.get("expires_at");
        let max_uses: Option<i32> = link.get("max_uses");
        let use_count: i32 = link.get("use_count");
        if revoked_at.is_some() {
            return api_error(
                StatusCode::GONE,
                "NOT_FOUND",
                "Liên kết chia sẻ đã bị thu hồi.",
            );
        }
        if expires_at <= Utc::now() {
            return api_error(
                StatusCode::GONE,
                "NOT_FOUND",
                "Liên kết chia sẻ đã hết hạn.",
            );
        }
        if max_uses.is_some_and(|m| use_count >= m) {
            return api_error(
                StatusCode::GONE,
                "NOT_FOUND",
                "Liên kết chia sẻ đã đạt giới hạn lượt sử dụng.",
            );
        }
        link.get("trip_id")
    } else if let Ok(Some(t)) = sqlx::query(
        "SELECT id, visibility FROM trips WHERE share_token_hash = $1 AND deleted_at IS NULL LIMIT 1",
    )
    .bind(&token_hash)
    .fetch_optional(state.pool())
    .await
    {
        let vis: String = t.get("visibility");
        if vis != "link" && vis != "public" {
            return api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Liên kết chia sẻ không tồn tại hoặc đã bị tắt.",
            );
        }
        t.get("id")
    } else {
        return api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Liên kết chia sẻ không tồn tại hoặc đã bị tắt.",
        );
    };

    let expected_channel = format!("trip:{trip_id}");
    let rx = state.realtime_tx.subscribe();
    let initial = tokio_stream::once(Ok::<_, std::convert::Infallible>(
        axum::body::Bytes::from_static(b": connected\n\n"),
    ));
    let updates = BroadcastStream::new(rx).filter_map(move |msg| {
        match msg {
            Ok(raw) => {
                if let Ok(env) = serde_json::from_str::<crate::services::realtime::RealtimeEnvelope>(&raw) {
                    if env.channel == "system:resync" {
                        let payload = format!("event: resync\ndata: {}\n\n", env.data);
                        return Some(Ok::<_, std::convert::Infallible>(axum::body::Bytes::from(payload)));
                    }
                    if env.channel == expected_channel {
                        let id_line = env.id.map(|i| format!("id: {i}\n")).unwrap_or_default();
                        let payload = format!("{id_line}event: {}\ndata: {}\n\n", env.event, env.data);
                        return Some(Ok::<_, std::convert::Infallible>(axum::body::Bytes::from(payload)));
                    }
                }
                None
            }
            Err(tokio_stream::wrappers::errors::BroadcastStreamRecvError::Lagged(skipped)) => {
                let payload = format!("event: resync\ndata: {{\"skipped\":{skipped}}}\n\n");
                Some(Ok::<_, std::convert::Infallible>(axum::body::Bytes::from(payload)))
            }
        }
    });

    let stream = initial.chain(updates);
    let mut resp = Response::new(Body::from_stream(stream));
    *resp.status_mut() = StatusCode::OK;
    apply_security_headers(resp.headers_mut(), true);
    resp.headers_mut().insert(
        HeaderName::from_static("content-type"),
        HeaderValue::from_static("text/event-stream; charset=utf-8"),
    );
    resp.headers_mut().insert(
        HeaderName::from_static("cache-control"),
        HeaderValue::from_static("no-cache, no-transform"),
    );
    resp
}

async fn handle_share_fork(state: &AppState, headers: &HeaderMap, raw_token: &str) -> Response {
    let user = match require_auth(state, headers).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Err(r) = assert_verified_user(&user) {
        return r;
    }
    let cleaned = raw_token.trim();
    if cleaned.is_empty() {
        return api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Liên kết chia sẻ không hợp lệ.",
        );
    }
    let token_hash = tt_auth::crypto::sha256_hex(cleaned.to_string()).expect("sha256");

    let source_row = match sqlx::query(
        r#"
        SELECT id, owner_id, name, start_date, departure, timezone, budget, status,
               visibility, share_token_hash, share_token_encrypted,
               hide_costs_in_share, hide_lodging_in_share, created_at, updated_at
        FROM trips
        WHERE share_token_hash = $1 AND deleted_at IS NULL
        LIMIT 1
        "#,
    )
    .bind(&token_hash)
    .fetch_optional(state.pool())
    .await
    {
        Ok(Some(r)) => r,
        Ok(None) => {
            return api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Liên kết chia sẻ không tồn tại hoặc chuyến đi đã chuyển về chế độ riêng tư.",
            );
        }
        Err(e) => return db_err(e),
    };

    let source_trip = row_to_trip(&source_row);
    if source_trip.visibility != "link" && source_trip.visibility != "public" {
        return api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Liên kết chia sẻ không tồn tại hoặc chuyến đi đã chuyển về chế độ riêng tư.",
        );
    }

    let strip_costs = source_trip.hide_costs_in_share;
    let strip_lodging = source_trip.hide_lodging_in_share;
    let now = Utc::now();
    let new_trip_id = Uuid::new_v4().to_string();

    let mut tx = match state.pool().begin().await {
        Ok(t) => t,
        Err(e) => return db_err(e),
    };

    let source_days = match sqlx::query(
        "SELECT id, position, label, title, date FROM days WHERE trip_id = $1 ORDER BY position ASC",
    )
    .bind(&source_trip.id)
    .fetch_all(&mut *tx)
    .await
    {
        Ok(r) => r,
        Err(e) => return db_err(e),
    };

    let source_stops = match sqlx::query(
        r#"
        SELECT id, day_id, position, place_id, custom_name, category, start_time, duration_min,
               note, cost, lat, lng, map_url, origin_name, origin_map_url, origin_lat, origin_lng,
               destination_name, transport_mode, photo_tips, trend_idea, reference_url,
               personal_review, personal_rating
        FROM stops
        WHERE trip_id = $1
        ORDER BY position ASC
        "#,
    )
    .bind(&source_trip.id)
    .fetch_all(&mut *tx)
    .await
    {
        Ok(r) => r,
        Err(e) => return db_err(e),
    };

    let place_ids: Vec<String> = source_stops
        .iter()
        .filter_map(|s| s.get::<Option<String>, _>("place_id"))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();

    let mut place_cat_map: HashMap<String, String> = HashMap::new();
    let mut place_id_map: HashMap<String, String> = HashMap::new();
    let mut copied_private_places = 0usize;

    if !place_ids.is_empty() {
        let p_rows = match sqlx::query(
            r#"
            SELECT id, region_id, owner_id, scope, name, area, category, description,
                   map_query, price_range, best_time, duration_min, tags, note, lat, lng, search_text
            FROM places
            WHERE id = ANY($1)
            "#,
        )
        .bind(&place_ids)
        .fetch_all(&mut *tx)
        .await
        {
            Ok(r) => r,
            Err(e) => return db_err(e),
        };

        for p in p_rows {
            let pid: String = p.get("id");
            let p_cat: String = p.get("category");
            let p_scope: String = p.get("scope");
            let p_owner: Option<String> = p.get("owner_id");
            place_cat_map.insert(pid.clone(), p_cat.clone());

            if p_scope == "private"
                && p_owner.as_deref() != Some(&user.id)
                && !(strip_lodging && p_cat == "luu-tru")
            {
                let cloned_pid = Uuid::new_v4().to_string();
                if let Err(e) = sqlx::query(
                    r#"
                    INSERT INTO places (id, region_id, owner_id, scope, name, area, category, description, map_query, price_range, best_time, duration_min, tags, hot, note, lat, lng, forked_from, search_text, created_at, updated_at)
                    VALUES ($1, $2, $3, 'private', $4, $5, $6, $7, $8, $9, $10, $11, $12, false, $13, $14, $15, $16, $17, $18, $18)
                    "#,
                )
                .bind(&cloned_pid)
                .bind(p.get::<String, _>("region_id"))
                .bind(&user.id)
                .bind(p.get::<String, _>("name"))
                .bind(p.get::<String, _>("area"))
                .bind(&p_cat)
                .bind(p.get::<String, _>("description"))
                .bind(p.get::<String, _>("map_query"))
                .bind(p.get::<Option<String>, _>("price_range"))
                .bind(p.get::<Option<String>, _>("best_time"))
                .bind(p.get::<Option<i32>, _>("duration_min"))
                .bind(p.get::<Value, _>("tags"))
                .bind(p.get::<Option<String>, _>("note"))
                .bind(p.get::<Option<f64>, _>("lat"))
                .bind(p.get::<Option<f64>, _>("lng"))
                .bind(&pid)
                .bind(p.get::<String, _>("search_text"))
                .bind(now)
                .execute(&mut *tx)
                .await
                {
                    return db_err(e);
                }
                place_id_map.insert(pid, cloned_pid);
                copied_private_places += 1;
            } else {
                place_id_map.insert(pid.clone(), pid);
            }
        }
    }

    let new_name = format!("{} (Bản sao)", source_trip.name);
    let new_budget = if strip_costs {
        None
    } else {
        source_trip.budget
    };
    if let Err(e) = sqlx::query(
        r#"
        INSERT INTO trips (id, owner_id, name, start_date, departure, timezone, budget, status, visibility, hide_costs_in_share, hide_lodging_in_share, forked_from, created_at, updated_at)
        VALUES ($1, $2, $3, $4, $5, $6, $7, 'planning', 'private', true, true, $8, $9, $9)
        "#,
    )
    .bind(&new_trip_id)
    .bind(&user.id)
    .bind(&new_name)
    .bind(&source_trip.start_date)
    .bind(&source_trip.departure)
    .bind(&source_trip.timezone)
    .bind(new_budget)
    .bind(&source_trip.id)
    .bind(now)
    .execute(&mut *tx)
    .await
    {
        return db_err(e);
    }

    if let Err(e) = sqlx::query(
        "INSERT INTO trip_members (trip_id, user_id, role, notify, joined_at) VALUES ($1, $2, 'owner', true, $3)",
    )
    .bind(&new_trip_id)
    .bind(&user.id)
    .bind(now)
    .execute(&mut *tx)
    .await
    {
        return db_err(e);
    }

    let mut day_id_map: HashMap<String, String> = HashMap::new();
    for (idx, d) in source_days.iter().enumerate() {
        let src_did: String = d.get("id");
        let new_did = Uuid::new_v4().to_string();
        day_id_map.insert(src_did, new_did.clone());
        if let Err(e) = sqlx::query(
            "INSERT INTO days (id, trip_id, position, label, title, date, created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $7)",
        )
        .bind(&new_did)
        .bind(&new_trip_id)
        .bind(idx as i32)
        .bind(d.get::<String, _>("label"))
        .bind(d.get::<String, _>("title"))
        .bind(d.get::<Option<String>, _>("date"))
        .bind(now)
        .execute(&mut *tx)
        .await
        {
            return db_err(e);
        }
    }

    for s in source_stops {
        let src_day_id: String = s.get("day_id");
        let Some(target_day_id) = day_id_map.get(&src_day_id) else {
            continue;
        };
        let src_pid: Option<String> = s.get("place_id");
        let s_cat: Option<String> = s.get("category");
        let p_cat = src_pid
            .as_ref()
            .and_then(|id| place_cat_map.get(id))
            .cloned();
        let resolved_cat = s_cat
            .clone()
            .or(p_cat)
            .unwrap_or_else(|| "check-in".to_string());
        let redact = strip_lodging && resolved_cat == "luu-tru";

        let target_pid = if redact {
            None
        } else {
            src_pid.and_then(|id| place_id_map.get(&id).cloned())
        };
        let custom_name = if redact {
            Some("Địa điểm lưu trú (đã ẩn chi tiết)".to_string())
        } else {
            s.get("custom_name")
        };

        if let Err(e) = sqlx::query(
            r#"
            INSERT INTO stops (id, trip_id, day_id, position, place_id, custom_name, category, start_time, duration_min, note, cost, lat, lng, map_url, origin_name, origin_map_url, origin_lat, origin_lng, destination_name, transport_mode, photo_tips, trend_idea, reference_url, personal_review, personal_rating, status, version, created_at, updated_at)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, $21, $22, $23, $24, $25, 'todo', 1, $26, $26)
            "#,
        )
        .bind(Uuid::new_v4().to_string())
        .bind(&new_trip_id)
        .bind(target_day_id)
        .bind(s.get::<i32, _>("position"))
        .bind(target_pid)
        .bind(custom_name)
        .bind(s_cat)
        .bind(s.get::<String, _>("start_time"))
        .bind(s.get::<i32, _>("duration_min"))
        .bind(if redact { None } else { s.get::<Option<String>, _>("note") })
        .bind(if strip_costs { None } else { s.get::<Option<i32>, _>("cost") })
        .bind(if redact { None } else { s.get::<Option<f64>, _>("lat") })
        .bind(if redact { None } else { s.get::<Option<f64>, _>("lng") })
        .bind(if redact { None } else { s.get::<Option<String>, _>("map_url") })
        .bind(if redact { None } else { s.get::<Option<String>, _>("origin_name") })
        .bind(if redact { None } else { s.get::<Option<String>, _>("origin_map_url") })
        .bind(if redact { None } else { s.get::<Option<f64>, _>("origin_lat") })
        .bind(if redact { None } else { s.get::<Option<f64>, _>("origin_lng") })
        .bind(if redact { None } else { s.get::<Option<String>, _>("destination_name") })
        .bind(s.get::<Option<String>, _>("transport_mode"))
        .bind(if redact { None } else { s.get::<Option<String>, _>("photo_tips") })
        .bind(if redact { None } else { s.get::<Option<String>, _>("trend_idea") })
        .bind(if redact { None } else { s.get::<Option<String>, _>("reference_url") })
        .bind(if redact { None } else { s.get::<Option<String>, _>("personal_review") })
        .bind(if redact { None } else { s.get::<Option<i32>, _>("personal_rating") })
        .bind(now)
        .execute(&mut *tx)
        .await
        {
            return db_err(e);
        }
    }

    if let Err(e) = tx.commit().await {
        return db_err(e);
    }

    record_trip_activity(
        state,
        &new_trip_id,
        &user.id,
        "trip:forked",
        &format!(
            "{} đã lưu lịch trình từ “{}”.",
            user.display_name, source_trip.name
        ),
        json!({ "sourceTripId": source_trip.id, "copiedPrivatePlacesCount": copied_private_places }),
    )
    .await;

    let new_trip = TripRow {
        id: new_trip_id,
        owner_id: user.id,
        name: new_name,
        start_date: source_trip.start_date,
        departure: source_trip.departure,
        timezone: source_trip.timezone,
        budget: new_budget,
        status: "planning".to_string(),
        visibility: "private".to_string(),
        share_token_hash: None,
        share_token_encrypted: None,
        hide_costs_in_share: true,
        hide_lodging_in_share: true,
        created_at: now,
        updated_at: now,
    };

    let mut detail = match load_redacted_trip_detail(state.pool(), &new_trip, false, false).await {
        Ok(d) => d,
        Err(r) => return r,
    };
    if let Some(obj) = detail.as_object_mut() {
        obj.insert("role".to_string(), Value::String("owner".to_string()));
    }

    api_json(
        StatusCode::CREATED,
        json!({
            "trip": detail,
            "copiedPrivatePlacesCount": copied_private_places,
        }),
    )
}
