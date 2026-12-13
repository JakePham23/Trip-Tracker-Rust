use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use axum::body::to_bytes;
use axum::extract::Request;
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::Response;
use chrono::{DateTime, Duration as ChronoDuration, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Row, Transaction};
use tt_auth::hash_token_sha256;
use uuid::Uuid;

use crate::http::{
    AuthUser, api_error, api_json, apply_rate_limit_headers, authenticate_request, check_csrf,
    enforce_rate_limit, require_auth,
};
use crate::state::{AppState, get_state};

const MAX_BODY_BYTES: usize = 1_048_576;
const COMPARE_MAX_TRIPS: usize = 4;
const COMPARE_MAX_CHERRY_PICK_STOPS: usize = 20;
const COMPARE_GEO_MATCH_KM: f64 = 0.15;

const POPULAR_TRIPS_RAW: &str = include_str!("../../assets/popular-trips-v1.json");

static POPULAR_TRIPS_CACHE: OnceLock<PopularTripsDataset> = OnceLock::new();

fn popular_trips_dataset() -> &'static PopularTripsDataset {
    POPULAR_TRIPS_CACHE.get_or_init(|| {
        serde_json::from_str(POPULAR_TRIPS_RAW)
            .expect("embedded popular-trips-v1.json must be valid JSON")
    })
}

const VALID_PLACE_CATEGORIES: &[&str] = &[
    "an-uong",
    "cafe",
    "check-in",
    "hoat-dong",
    "di-chuyen",
    "luu-tru",
    "binh-minh-hoang-hon",
];

const VALID_STOP_STATUSES: &[&str] = &["todo", "done", "skipped"];
const VALID_TRANSPORT_MODES: &[&str] = &[
    "walk", "bike", "car", "taxi", "bus", "train", "flight", "boat",
];
const VALID_PROPOSAL_KINDS: &[&str] = &["add", "replace", "remove", "reschedule"];
const VALID_COMPARE_DESTINATIONS: &[&str] = &["phan-thiet", "vung-tau", "da-lat"];

pub async fn handle(route_key: &str, params: HashMap<String, String>, req: Request) -> Response {
    let state = get_state().await;
    let method = req.method().clone();
    let uri_path = req.uri().path().to_string();
    let normalized = normalize_route_key(route_key, &uri_path);

    match (method.clone(), normalized.as_str()) {
        (Method::POST, "/api/trips/{id}/days") => handle_create_day(state, params, req).await,
        (Method::PATCH, "/api/trips/{id}/days/{dayId}") => {
            handle_update_day(state, params, req).await
        }
        (Method::DELETE, "/api/trips/{id}/days/{dayId}") => {
            handle_delete_day(state, params, req).await
        }
        (Method::POST, "/api/trips/{id}/days/{dayId}/shift") => {
            handle_shift_day_stops(state, params, req).await
        }
        (Method::POST, "/api/trips/{id}/days/{dayId}/optimize") => {
            handle_optimize_day_stops(state, params, req).await
        }
        (Method::POST, "/api/trips/{id}/stops") => handle_create_stop(state, params, req).await,
        (Method::PATCH, "/api/trips/{id}/stops/{stopId}") => {
            handle_update_stop(state, params, req).await
        }
        (Method::DELETE, "/api/trips/{id}/stops/{stopId}") => {
            handle_delete_stop(state, params, req).await
        }
        (Method::POST, "/api/trips/{id}/stops/reorder") => {
            handle_reorder_stops(state, params, req).await
        }
        (Method::GET, "/api/trips/{id}/versions") => handle_list_versions(state, params, req).await,
        (Method::POST, "/api/trips/{id}/versions/{versionId}/restore") => {
            handle_restore_version(state, params, req).await
        }
        (Method::GET, "/api/trips/{id}/proposals") => {
            handle_list_proposals(state, params, req).await
        }
        (Method::POST, "/api/trips/{id}/proposals") => {
            handle_create_proposal(state, params, req).await
        }
        (Method::GET, "/api/trips/{id}/proposals/suggestions") => {
            handle_get_suggestions(state, params, req).await
        }
        (Method::POST, "/api/trips/{id}/proposals/{proposalId}/vote") => {
            handle_vote_proposal(state, params, req).await
        }
        (Method::POST, "/api/trips/{id}/proposals/{proposalId}/decision") => {
            handle_decide_proposal(state, params, req).await
        }
        (Method::GET, "/api/trips/compare") => handle_compare_trips(state, req).await,
        (Method::POST, "/api/trips/compare/cherry-pick") => handle_cherry_pick(state, req).await,
        (Method::POST, "/api/trips/compare/fork") => handle_fork_trip(state, req).await,
        _ => api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Không tìm thấy đường dẫn API yêu cầu.",
        ),
    }
}

fn normalize_route_key(route_key: &str, uri_path: &str) -> String {
    let raw = route_key.trim();
    let path = if let Some((_, rest)) = raw.split_once(' ') {
        rest.trim()
    } else if raw.is_empty() {
        uri_path
    } else {
        raw
    };
    let path = path.split('?').next().unwrap_or(path).trim_end_matches('/');
    let segs: Vec<String> = path
        .split('/')
        .filter(|s| !s.is_empty())
        .map(|s| {
            if let Some(stripped) = s.strip_prefix(':') {
                format!("{{{stripped}}}")
            } else if s.starts_with('[') && s.ends_with(']') && s.len() > 2 {
                format!("{{{}}}", &s[1..s.len() - 1])
            } else {
                s.to_string()
            }
        })
        .collect();
    if segs.is_empty() {
        "/".to_string()
    } else {
        format!("/{}", segs.join("/"))
    }
}

fn get_param(params: &HashMap<String, String>, key: &str, snake_key: &str) -> Option<String> {
    params
        .get(key)
        .or_else(|| params.get(snake_key))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn with_rate_limit(mut res: Response, max: u32, remaining: u32, reset: u64) -> Response {
    apply_rate_limit_headers(res.headers_mut(), max, remaining, reset);
    res
}

fn is_email_verification_required() -> bool {
    std::env::var("REQUIRE_EMAIL_VERIFICATION")
        .map(|v| v == "true" || v == "1")
        .unwrap_or(false)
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

async fn guard_authenticated(
    state: &AppState,
    policy: &str,
    headers: &HeaderMap,
    method: &Method,
    require_verified_policy: bool,
) -> Result<(AuthUser, u32, u64), Response> {
    let (remaining, reset) = enforce_rate_limit(state, policy, headers, 600, 60).await?;
    if let Err(res) = check_csrf(headers, method, &state.config.web_app_url) {
        return Err(with_rate_limit(res, 600, remaining, reset));
    }
    let user = match require_auth(state, headers).await {
        Ok(u) => u,
        Err(res) => return Err(with_rate_limit(res, 600, remaining, reset)),
    };
    if require_verified_policy && is_email_verification_required() && !user.email_verified {
        return Err(with_rate_limit(
            api_error(
                StatusCode::FORBIDDEN,
                "EMAIL_NOT_VERIFIED",
                "Vui lòng xác minh địa chỉ email trước khi thực hiện thao tác này.",
            ),
            600,
            remaining,
            reset,
        ));
    }
    Ok((user, remaining, reset))
}

async fn read_json_body(req: Request) -> Result<Value, Response> {
    let bytes = to_bytes(req.into_body(), MAX_BODY_BYTES + 1)
        .await
        .map_err(|_| {
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Nội dung JSON gửi lên không hợp lệ.",
            )
        })?;
    if bytes.len() > MAX_BODY_BYTES {
        return Err(api_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "PAYLOAD_TOO_LARGE",
            "Dữ liệu gửi lên vượt quá dung lượng cho phép.",
        ));
    }
    serde_json::from_slice::<Value>(&bytes).map_err(|_| {
        api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Nội dung JSON gửi lên không hợp lệ.",
        )
    })
}

fn actor_label(user: &AuthUser) -> &str {
    if user.display_name.trim().is_empty() {
        &user.email
    } else {
        &user.display_name
    }
}

fn validation_err(msg: &str) -> Response {
    api_error(StatusCode::BAD_REQUEST, "VALIDATION_ERROR", msg)
}

fn is_valid_hhmm(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() != 5 || bytes[2] != b':' {
        return false;
    }
    let Ok(h) = s[0..2].parse::<u32>() else {
        return false;
    };
    let Ok(m) = s[3..5].parse::<u32>() else {
        return false;
    };
    h <= 23 && m <= 59
}

fn is_valid_iso_date(s: &str) -> bool {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok()
}

fn is_valid_safe_http_url(s: &str) -> bool {
    url::Url::parse(s)
        .map(|u| u.scheme() == "http" || u.scheme() == "https")
        .unwrap_or(false)
}

fn add_days_ymd(ymd: &str, delta: i64) -> Option<String> {
    let d = NaiveDate::parse_from_str(ymd, "%Y-%m-%d").ok()?;
    let next = d.checked_add_signed(ChronoDuration::days(delta))?;
    Some(next.format("%Y-%m-%d").to_string())
}

fn shift_hhmm_time(hhmm: &str, delta_minutes: i32) -> String {
    let mut parts = hhmm.split(':');
    let h = parts
        .next()
        .and_then(|s| s.parse::<i32>().ok())
        .unwrap_or(0);
    let m = parts
        .next()
        .and_then(|s| s.parse::<i32>().ok())
        .unwrap_or(0);
    let total = (h * 60 + m + delta_minutes).clamp(0, 23 * 60 + 59);
    format!("{:02}:{:02}", total / 60, total % 60)
}

fn opt_trimmed_str(val: Option<&Value>) -> Option<Option<String>> {
    match val {
        None => None,
        Some(Value::Null) => Some(None),
        Some(Value::String(s)) => Some(Some(s.trim().to_string())),
        _ => None,
    }
}

// ============================================================================
// Database Models & Scoped Authz
// ============================================================================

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
    purpose: Option<String>,
    is_curated_benchmark: bool,
    curated_meta_json: Option<Value>,
    hide_costs_in_share: bool,
    hide_lodging_in_share: bool,
    forked_from: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

fn trip_from_row(row: &sqlx::postgres::PgRow) -> TripRow {
    TripRow {
        id: row.try_get("id").unwrap_or_default(),
        owner_id: row.try_get("owner_id").unwrap_or_default(),
        name: row.try_get("name").unwrap_or_default(),
        start_date: row.try_get("start_date").ok().flatten(),
        departure: row.try_get("departure").ok().flatten(),
        timezone: row
            .try_get("timezone")
            .unwrap_or_else(|_| "Asia/Ho_Chi_Minh".to_string()),
        budget: row.try_get("budget").ok().flatten(),
        status: row
            .try_get("status")
            .unwrap_or_else(|_| "planning".to_string()),
        visibility: row
            .try_get("visibility")
            .unwrap_or_else(|_| "private".to_string()),
        purpose: row.try_get("purpose").ok().flatten(),
        is_curated_benchmark: row.try_get("is_curated_benchmark").unwrap_or(false),
        curated_meta_json: row.try_get("curated_meta_json").ok().flatten(),
        hide_costs_in_share: row.try_get("hide_costs_in_share").unwrap_or(true),
        hide_lodging_in_share: row.try_get("hide_lodging_in_share").unwrap_or(true),
        forked_from: row.try_get("forked_from").ok().flatten(),
        created_at: row.try_get("created_at").unwrap_or_else(|_| Utc::now()),
        updated_at: row.try_get("updated_at").unwrap_or_else(|_| Utc::now()),
    }
}

async fn load_trip_with_membership(
    pool: &PgPool,
    trip_id: &str,
    user: &AuthUser,
) -> Result<(TripRow, Option<String>), Response> {
    let row = sqlx::query(
        r#"
        SELECT t.id, t.owner_id, t.name, t.start_date, t.departure, t.timezone,
               t.budget, t.status, t.visibility, t.purpose, t.is_curated_benchmark,
               t.curated_meta_json, t.hide_costs_in_share, t.hide_lodging_in_share,
               t.forked_from, t.created_at, t.updated_at,
               m.role AS member_role
        FROM trips t
        LEFT JOIN trip_members m ON m.trip_id = t.id AND m.user_id = $2
        WHERE t.id = $1 AND t.deleted_at IS NULL
        LIMIT 1
        "#,
    )
    .bind(trip_id)
    .bind(&user.id)
    .fetch_optional(pool)
    .await
    .map_err(|_| {
        api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Lỗi cơ sở dữ liệu.",
        )
    })?;

    let Some(row) = row else {
        return Err(api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Không tìm thấy chuyến đi.",
        ));
    };

    let trip = trip_from_row(&row);
    let raw_member_role: Option<String> = row.try_get("member_role").ok().flatten();
    let membership_role = if trip.owner_id == user.id {
        Some("owner".to_string())
    } else {
        raw_member_role
    };

    if !can_view_trip(Some(user), &trip, membership_role.as_deref()) {
        return Err(api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Không tìm thấy chuyến đi.",
        ));
    }

    Ok((trip, membership_role))
}

fn can_view_trip(user: Option<&AuthUser>, trip: &TripRow, membership_role: Option<&str>) -> bool {
    if trip.visibility == "public" || trip.is_curated_benchmark {
        return true;
    }
    let Some(u) = user else {
        return false;
    };
    if u.role == "admin" || trip.owner_id == u.id {
        return true;
    }
    matches!(membership_role, Some("owner" | "editor" | "viewer"))
}

fn can_edit_trip(user: &AuthUser, trip: &TripRow, membership_role: Option<&str>) -> bool {
    if user.role == "admin" || trip.owner_id == user.id {
        return true;
    }
    matches!(membership_role, Some("owner" | "editor"))
}

fn can_manage_trip(user: &AuthUser, trip: &TripRow, membership_role: Option<&str>) -> bool {
    if user.role == "admin" || trip.owner_id == user.id {
        return true;
    }
    matches!(membership_role, Some("owner"))
}

fn can_view_place(user: &AuthUser, scope: &str, owner_id: Option<&str>) -> bool {
    if scope == "system" || scope == "public" || user.role == "admin" {
        return true;
    }
    owner_id == Some(user.id.as_str())
}

async fn require_trip_member(
    pool: &PgPool,
    user: &AuthUser,
    trip_id: &str,
) -> Result<(TripRow, String), Response> {
    let (trip, membership_role) = load_trip_with_membership(pool, trip_id, user).await?;
    let Some(role) = membership_role else {
        return Err(api_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Bạn phải là thành viên của chuyến đi để thực hiện thao tác này.",
        ));
    };
    Ok((trip, role))
}

async fn record_trip_activity(
    pool: &PgPool,
    trip_id: &str,
    actor_id: &str,
    event_type: &str,
    summary: &str,
    payload: Value,
) {
    let id = Uuid::new_v4().to_string();
    let row = sqlx::query(
        r#"
        INSERT INTO activity_log (id, trip_id, actor_id, event_type, summary, payload, created_at)
        VALUES ($1, $2, $3, $4, $5, $6, now())
        RETURNING seq, created_at
        "#,
    )
    .bind(&id)
    .bind(trip_id)
    .bind(actor_id)
    .bind(event_type)
    .bind(summary)
    .bind(&payload)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();

    if let Some(row) = row {
        let seq: i32 = row.try_get("seq").unwrap_or(0);
        let created_at: DateTime<Utc> = row.try_get("created_at").unwrap_or_else(|_| Utc::now());
        let state = crate::state::get_state().await;
        crate::services::realtime::publish(
            &state,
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

fn place_row_to_dto(row: &sqlx::postgres::PgRow) -> Value {
    let tags: Value = row.try_get("tags").unwrap_or_else(|_| json!([]));
    let created_at: DateTime<Utc> = row.try_get("created_at").unwrap_or_else(|_| Utc::now());
    let updated_at: DateTime<Utc> = row.try_get("updated_at").unwrap_or_else(|_| Utc::now());
    json!({
        "id": row.try_get::<String, _>("id").unwrap_or_default(),
        "regionId": row.try_get::<String, _>("region_id").unwrap_or_default(),
        "ownerId": row.try_get::<Option<String>, _>("owner_id").ok().flatten(),
        "scope": row.try_get::<String, _>("scope").unwrap_or_default(),
        "name": row.try_get::<String, _>("name").unwrap_or_default(),
        "area": row.try_get::<String, _>("area").unwrap_or_default(),
        "category": row.try_get::<String, _>("category").unwrap_or_default(),
        "description": row.try_get::<String, _>("description").unwrap_or_default(),
        "mapQuery": row.try_get::<String, _>("map_query").unwrap_or_default(),
        "priceRange": row.try_get::<Option<String>, _>("price_range").ok().flatten(),
        "bestTime": row.try_get::<Option<String>, _>("best_time").ok().flatten(),
        "durationMin": row.try_get::<i32, _>("duration_min").unwrap_or(60),
        "tags": tags,
        "hot": row.try_get::<bool, _>("hot").unwrap_or(false),
        "note": row.try_get::<Option<String>, _>("note").ok().flatten(),
        "lat": row.try_get::<Option<f64>, _>("lat").ok().flatten(),
        "lng": row.try_get::<Option<f64>, _>("lng").ok().flatten(),
        "forkedFrom": row.try_get::<Option<String>, _>("forked_from").ok().flatten(),
        "likesCount": row.try_get::<i32, _>("likes_count").unwrap_or(0),
        "createdAt": created_at.to_rfc3339(),
        "updatedAt": updated_at.to_rfc3339(),
    })
}

fn stop_row_to_dto(row: &sqlx::postgres::PgRow, place_map: &HashMap<String, Value>) -> Value {
    let place_id: Option<String> = row.try_get("place_id").ok().flatten();
    let checked_in_at: Option<DateTime<Utc>> = row.try_get("checked_in_at").ok().flatten();
    let created_at: DateTime<Utc> = row.try_get("created_at").unwrap_or_else(|_| Utc::now());
    let updated_at: DateTime<Utc> = row.try_get("updated_at").unwrap_or_else(|_| Utc::now());
    let place_val = place_id
        .as_deref()
        .and_then(|pid| place_map.get(pid))
        .cloned()
        .unwrap_or(Value::Null);

    json!({
        "id": row.try_get::<String, _>("id").unwrap_or_default(),
        "tripId": row.try_get::<String, _>("trip_id").unwrap_or_default(),
        "dayId": row.try_get::<String, _>("day_id").unwrap_or_default(),
        "position": row.try_get::<i32, _>("position").unwrap_or(0),
        "placeId": place_id,
        "customName": row.try_get::<Option<String>, _>("custom_name").ok().flatten(),
        "category": row.try_get::<Option<String>, _>("category").ok().flatten(),
        "startTime": row.try_get::<String, _>("start_time").unwrap_or_else(|_| "09:00".to_string()),
        "durationMin": row.try_get::<i32, _>("duration_min").unwrap_or(60),
        "note": row.try_get::<Option<String>, _>("note").ok().flatten(),
        "cost": row.try_get::<Option<i32>, _>("cost").ok().flatten(),
        "status": row.try_get::<String, _>("status").unwrap_or_else(|_| "todo".to_string()),
        "checkedInAt": checked_in_at.map(|d| d.to_rfc3339()),
        "checkedInBy": row.try_get::<Option<String>, _>("checked_in_by").ok().flatten(),
        "lat": row.try_get::<Option<f64>, _>("lat").ok().flatten(),
        "lng": row.try_get::<Option<f64>, _>("lng").ok().flatten(),
        "mapUrl": row.try_get::<Option<String>, _>("map_url").ok().flatten(),
        "originName": row.try_get::<Option<String>, _>("origin_name").ok().flatten(),
        "originMapUrl": row.try_get::<Option<String>, _>("origin_map_url").ok().flatten(),
        "originLat": row.try_get::<Option<f64>, _>("origin_lat").ok().flatten(),
        "originLng": row.try_get::<Option<f64>, _>("origin_lng").ok().flatten(),
        "destinationName": row.try_get::<Option<String>, _>("destination_name").ok().flatten(),
        "transportMode": row.try_get::<Option<String>, _>("transport_mode").ok().flatten(),
        "photoTips": row.try_get::<Option<String>, _>("photo_tips").ok().flatten(),
        "trendIdea": row.try_get::<Option<String>, _>("trend_idea").ok().flatten(),
        "referenceUrl": row.try_get::<Option<String>, _>("reference_url").ok().flatten(),
        "personalReview": row.try_get::<Option<String>, _>("personal_review").ok().flatten(),
        "personalRating": row.try_get::<Option<i32>, _>("personal_rating").ok().flatten(),
        "version": row.try_get::<i32, _>("version").unwrap_or(1),
        "createdAt": created_at.to_rfc3339(),
        "updatedAt": updated_at.to_rfc3339(),
        "place": place_val,
    })
}

async fn load_trip_detail_json(
    pool: &PgPool,
    trip: &TripRow,
    membership_role: Option<&str>,
) -> Result<Value, Response> {
    let day_rows = sqlx::query(
        "SELECT id, trip_id, position, label, title, date FROM days WHERE trip_id = $1 ORDER BY position ASC",
    )
    .bind(&trip.id)
    .fetch_all(pool)
    .await
    .map_err(|_| api_error(StatusCode::INTERNAL_SERVER_ERROR, "INTERNAL_ERROR", "Lỗi cơ sở dữ liệu."))?;

    let stop_rows =
        sqlx::query("SELECT * FROM stops WHERE trip_id = $1 ORDER BY position ASC, start_time ASC")
            .bind(&trip.id)
            .fetch_all(pool)
            .await
            .map_err(|_| {
                api_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL_ERROR",
                    "Lỗi cơ sở dữ liệu.",
                )
            })?;

    let member_rows = sqlx::query("SELECT user_id FROM trip_members WHERE trip_id = $1")
        .bind(&trip.id)
        .fetch_all(pool)
        .await
        .map_err(|_| {
            api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "Lỗi cơ sở dữ liệu.",
            )
        })?;

    let mut member_ids: HashSet<String> = member_rows
        .iter()
        .filter_map(|r| r.try_get::<String, _>("user_id").ok())
        .collect();
    member_ids.insert(trip.owner_id.clone());

    let place_ids: Vec<String> = stop_rows
        .iter()
        .filter_map(|r| r.try_get::<Option<String>, _>("place_id").ok().flatten())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();

    let mut place_map = HashMap::new();
    if !place_ids.is_empty() {
        let p_rows = sqlx::query("SELECT * FROM places WHERE id = ANY($1)")
            .bind(&place_ids)
            .fetch_all(pool)
            .await
            .unwrap_or_default();
        for p in p_rows {
            if let Ok(pid) = p.try_get::<String, _>("id") {
                place_map.insert(pid, place_row_to_dto(&p));
            }
        }
    }

    let mut stops_by_day: HashMap<String, Vec<Value>> = HashMap::new();
    for s in &stop_rows {
        let day_id: String = s.try_get("day_id").unwrap_or_default();
        stops_by_day
            .entry(day_id)
            .or_default()
            .push(stop_row_to_dto(s, &place_map));
    }

    let days_json: Vec<Value> = day_rows
        .iter()
        .map(|d| {
            let did: String = d.try_get("id").unwrap_or_default();
            let stops_arr = stops_by_day.remove(&did).unwrap_or_default();
            json!({
                "id": did,
                "tripId": d.try_get::<String, _>("trip_id").unwrap_or_default(),
                "position": d.try_get::<i32, _>("position").unwrap_or(0),
                "label": d.try_get::<String, _>("label").unwrap_or_default(),
                "title": d.try_get::<String, _>("title").unwrap_or_default(),
                "date": d.try_get::<Option<String>, _>("date").ok().flatten(),
                "stops": stops_arr,
            })
        })
        .collect();

    let role = match membership_role {
        Some("owner") => "owner",
        Some("editor") => "editor",
        _ => "viewer",
    };

    Ok(json!({
        "id": trip.id,
        "ownerId": trip.owner_id,
        "name": trip.name,
        "startDate": trip.start_date,
        "departure": trip.departure,
        "timezone": trip.timezone,
        "budget": trip.budget,
        "status": trip.status,
        "visibility": trip.visibility,
        "role": role,
        "memberCount": member_ids.len(),
        "forkedFrom": trip.forked_from,
        "days": days_json,
        "createdAt": trip.created_at.to_rfc3339(),
        "updatedAt": trip.updated_at.to_rfc3339(),
    }))
}

// ============================================================================
// 1. Days Handlers
// ============================================================================

async fn handle_create_day(
    state: std::sync::Arc<AppState>,
    params: HashMap<String, String>,
    req: Request,
) -> Response {
    let headers = req.headers().clone();
    let method = req.method().clone();
    let (user, rem, reset) =
        match guard_authenticated(&state, "trip.days.create", &headers, &method, false).await {
            Ok(v) => v,
            Err(res) => return res,
        };
    if let Err(res) = assert_verified_user(&user) {
        return with_rate_limit(res, 600, rem, reset);
    }

    let Some(trip_id) = get_param(&params, "id", "id") else {
        return with_rate_limit(validation_err("Thiếu mã chuyến đi."), 600, rem, reset);
    };

    let body = match read_json_body(req).await {
        Ok(v) => v,
        Err(res) => return with_rate_limit(res, 600, rem, reset),
    };

    let label = body
        .get("label")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    if label.is_empty() || label.chars().count() > 60 {
        return with_rate_limit(
            validation_err("Vui lòng nhập nhãn ngày (vd Ngày 4)."),
            600,
            rem,
            reset,
        );
    }
    let title = body
        .get("title")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    if title.chars().count() > 160 {
        return with_rate_limit(
            validation_err("Tiêu đề ngày tối đa 160 ký tự."),
            600,
            rem,
            reset,
        );
    }
    let date = match opt_trimmed_str(body.get("date")) {
        Some(Some(d)) if !d.is_empty() => {
            if !is_valid_iso_date(&d) {
                return with_rate_limit(
                    validation_err("Ngày phải theo định dạng YYYY-MM-DD."),
                    600,
                    rem,
                    reset,
                );
            }
            Some(d)
        }
        _ => None,
    };

    let (trip, membership_role) =
        match load_trip_with_membership(state.pool(), &trip_id, &user).await {
            Ok(v) => v,
            Err(res) => return with_rate_limit(res, 600, rem, reset),
        };
    if !can_edit_trip(&user, &trip, membership_role.as_deref()) {
        return with_rate_limit(
            api_error(
                StatusCode::FORBIDDEN,
                "FORBIDDEN",
                "Bạn không có quyền thực hiện thao tác này.",
            ),
            600,
            rem,
            reset,
        );
    }

    let count_row = sqlx::query("SELECT COUNT(*)::bigint AS cnt FROM days WHERE trip_id = $1")
        .bind(&trip.id)
        .fetch_one(state.pool())
        .await;
    let next_pos: i32 = count_row
        .ok()
        .and_then(|r| r.try_get::<i64, _>("cnt").ok())
        .unwrap_or(0) as i32;

    let day_id = Uuid::new_v4().to_string();
    let insert_res = sqlx::query(
        r#"
        INSERT INTO days (id, trip_id, position, label, title, date, created_at, updated_at)
        VALUES ($1, $2, $3, $4, $5, $6, now(), now())
        "#,
    )
    .bind(&day_id)
    .bind(&trip.id)
    .bind(next_pos)
    .bind(&label)
    .bind(&title)
    .bind(&date)
    .execute(state.pool())
    .await;

    if insert_res.is_err() {
        return with_rate_limit(
            api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "Không thể tạo ngày mới.",
            ),
            600,
            rem,
            reset,
        );
    }

    let _ = sqlx::query("UPDATE trips SET updated_at = now() WHERE id = $1")
        .bind(&trip.id)
        .execute(state.pool())
        .await;

    record_trip_activity(
        state.pool(),
        &trip.id,
        &user.id,
        "day:created",
        &format!("{} đã thêm {}.", actor_label(&user), label),
        json!({ "dayId": day_id }),
    )
    .await;

    with_rate_limit(
        api_json(
            StatusCode::CREATED,
            json!({
                "day": {
                    "id": day_id,
                    "tripId": trip.id,
                    "position": next_pos,
                    "label": label,
                    "title": title,
                    "date": date,
                    "stops": [],
                }
            }),
        ),
        600,
        rem,
        reset,
    )
}

async fn handle_update_day(
    state: std::sync::Arc<AppState>,
    params: HashMap<String, String>,
    req: Request,
) -> Response {
    let headers = req.headers().clone();
    let method = req.method().clone();
    let (user, rem, reset) =
        match guard_authenticated(&state, "trip.days.update", &headers, &method, false).await {
            Ok(v) => v,
            Err(res) => return res,
        };
    if let Err(res) = assert_verified_user(&user) {
        return with_rate_limit(res, 600, rem, reset);
    }

    let (Some(trip_id), Some(day_id)) = (
        get_param(&params, "id", "id"),
        get_param(&params, "dayId", "day_id"),
    ) else {
        return with_rate_limit(
            validation_err("Thiếu tham số ngày hoặc chuyến đi."),
            600,
            rem,
            reset,
        );
    };

    let body = match read_json_body(req).await {
        Ok(v) => v,
        Err(res) => return with_rate_limit(res, 600, rem, reset),
    };

    let label_opt = body
        .get("label")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string());
    if let Some(ref l) = label_opt
        && (l.is_empty() || l.chars().count() > 60)
    {
        return with_rate_limit(
            validation_err("Vui lòng nhập nhãn ngày (vd Ngày 4)."),
            600,
            rem,
            reset,
        );
    }
    let title_opt = body
        .get("title")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string());
    if let Some(ref t) = title_opt
        && t.chars().count() > 160
    {
        return with_rate_limit(
            validation_err("Tiêu đề ngày tối đa 160 ký tự."),
            600,
            rem,
            reset,
        );
    }
    let date_opt = match opt_trimmed_str(body.get("date")) {
        Some(Some(d)) if !d.is_empty() => {
            if !is_valid_iso_date(&d) {
                return with_rate_limit(
                    validation_err("Ngày phải theo định dạng YYYY-MM-DD."),
                    600,
                    rem,
                    reset,
                );
            }
            Some(Some(d))
        }
        Some(_) => Some(None),
        None => None,
    };

    if label_opt.is_none() && title_opt.is_none() && date_opt.is_none() {
        return with_rate_limit(
            validation_err("Cần ít nhất một trường để cập nhật."),
            600,
            rem,
            reset,
        );
    }

    let cascade_dates = body
        .get("cascadeDates")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let (trip, membership_role) =
        match load_trip_with_membership(state.pool(), &trip_id, &user).await {
            Ok(v) => v,
            Err(res) => return with_rate_limit(res, 600, rem, reset),
        };
    if !can_edit_trip(&user, &trip, membership_role.as_deref()) {
        return with_rate_limit(
            api_error(
                StatusCode::FORBIDDEN,
                "FORBIDDEN",
                "Bạn không có quyền thực hiện thao tác này.",
            ),
            600,
            rem,
            reset,
        );
    }

    let mut tx = match state.pool().begin().await {
        Ok(tx) => tx,
        Err(_) => {
            return with_rate_limit(
                api_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL_ERROR",
                    "Lỗi giao dịch.",
                ),
                600,
                rem,
                reset,
            );
        }
    };

    let existing = sqlx::query(
        "SELECT id, trip_id, position, label, title, date FROM days WHERE id = $1 AND trip_id = $2 LIMIT 1",
    )
    .bind(&day_id)
    .bind(&trip.id)
    .fetch_optional(&mut *tx)
    .await
    .ok()
    .flatten();

    let Some(existing_row) = existing else {
        return with_rate_limit(
            api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Không tìm thấy ngày trong chuyến đi này.",
            ),
            600,
            rem,
            reset,
        );
    };

    let new_label = label_opt.unwrap_or_else(|| existing_row.try_get("label").unwrap_or_default());
    let new_title = title_opt.unwrap_or_else(|| existing_row.try_get("title").unwrap_or_default());
    let new_date = match date_opt {
        Some(d) => d,
        None => existing_row.try_get("date").ok().flatten(),
    };
    let target_pos: i32 = existing_row.try_get("position").unwrap_or(0);

    let _ = sqlx::query(
        "UPDATE days SET label = $1, title = $2, date = $3, updated_at = now() WHERE id = $4 AND trip_id = $5",
    )
    .bind(&new_label)
    .bind(&new_title)
    .bind(&new_date)
    .bind(&day_id)
    .bind(&trip.id)
    .execute(&mut *tx)
    .await;

    if cascade_dates && let Some(ref base_date) = new_date {
        let all_days =
            sqlx::query("SELECT id, position FROM days WHERE trip_id = $1 ORDER BY position ASC")
                .bind(&trip.id)
                .fetch_all(&mut *tx)
                .await
                .unwrap_or_default();

        for d in all_days {
            let pos: i32 = d.try_get("position").unwrap_or(0);
            if pos > target_pos
                && let Some(next_date) = add_days_ymd(base_date, (pos - target_pos) as i64)
            {
                let did: String = d.try_get("id").unwrap_or_default();
                let _ = sqlx::query("UPDATE days SET date = $1, updated_at = now() WHERE id = $2")
                    .bind(&next_date)
                    .bind(&did)
                    .execute(&mut *tx)
                    .await;
            }
        }
        if target_pos == 0 {
            let _ =
                sqlx::query("UPDATE trips SET start_date = $1, updated_at = now() WHERE id = $2")
                    .bind(base_date)
                    .bind(&trip.id)
                    .execute(&mut *tx)
                    .await;
        } else {
            let _ = sqlx::query("UPDATE trips SET updated_at = now() WHERE id = $1")
                .bind(&trip.id)
                .execute(&mut *tx)
                .await;
        }
    } else {
        let _ = sqlx::query("UPDATE trips SET updated_at = now() WHERE id = $1")
            .bind(&trip.id)
            .execute(&mut *tx)
            .await;
    }

    if tx.commit().await.is_err() {
        return with_rate_limit(
            api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "Lỗi lưu thay đổi.",
            ),
            600,
            rem,
            reset,
        );
    }

    let stop_rows =
        sqlx::query("SELECT * FROM stops WHERE day_id = $1 AND trip_id = $2 ORDER BY position ASC")
            .bind(&day_id)
            .bind(&trip.id)
            .fetch_all(state.pool())
            .await
            .unwrap_or_default();

    let empty_places = HashMap::new();
    let stops_json: Vec<Value> = stop_rows
        .iter()
        .map(|s| stop_row_to_dto(s, &empty_places))
        .collect();

    record_trip_activity(
        state.pool(),
        &trip.id,
        &user.id,
        "day:updated",
        &format!("{} đã cập nhật {}.", actor_label(&user), new_label),
        json!({ "dayId": day_id }),
    )
    .await;

    with_rate_limit(
        api_json(
            StatusCode::OK,
            json!({
                "day": {
                    "id": day_id,
                    "tripId": trip.id,
                    "position": target_pos,
                    "label": new_label,
                    "title": new_title,
                    "date": new_date,
                    "stops": stops_json,
                }
            }),
        ),
        600,
        rem,
        reset,
    )
}

async fn handle_delete_day(
    state: std::sync::Arc<AppState>,
    params: HashMap<String, String>,
    req: Request,
) -> Response {
    let headers = req.headers().clone();
    let method = req.method().clone();
    let (user, rem, reset) =
        match guard_authenticated(&state, "trip.days.delete", &headers, &method, false).await {
            Ok(v) => v,
            Err(res) => return res,
        };
    if let Err(res) = assert_verified_user(&user) {
        return with_rate_limit(res, 600, rem, reset);
    }

    let (Some(trip_id), Some(day_id)) = (
        get_param(&params, "id", "id"),
        get_param(&params, "dayId", "day_id"),
    ) else {
        return with_rate_limit(
            validation_err("Thiếu tham số ngày hoặc chuyến đi."),
            600,
            rem,
            reset,
        );
    };

    let (trip, membership_role) =
        match load_trip_with_membership(state.pool(), &trip_id, &user).await {
            Ok(v) => v,
            Err(res) => return with_rate_limit(res, 600, rem, reset),
        };
    if !can_edit_trip(&user, &trip, membership_role.as_deref()) {
        return with_rate_limit(
            api_error(
                StatusCode::FORBIDDEN,
                "FORBIDDEN",
                "Bạn không có quyền thực hiện thao tác này.",
            ),
            600,
            rem,
            reset,
        );
    }

    let deleted = sqlx::query("DELETE FROM days WHERE id = $1 AND trip_id = $2 RETURNING id")
        .bind(&day_id)
        .bind(&trip.id)
        .fetch_optional(state.pool())
        .await
        .ok()
        .flatten();

    if deleted.is_none() {
        return with_rate_limit(
            api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Không tìm thấy ngày cần xóa.",
            ),
            600,
            rem,
            reset,
        );
    }

    record_trip_activity(
        state.pool(),
        &trip.id,
        &user.id,
        "day:deleted",
        &format!("{} đã xóa một ngày khỏi lịch trình.", actor_label(&user)),
        json!({ "dayId": day_id }),
    )
    .await;

    with_rate_limit(
        api_json(StatusCode::OK, json!({ "deleted": true })),
        600,
        rem,
        reset,
    )
}

async fn handle_shift_day_stops(
    state: std::sync::Arc<AppState>,
    params: HashMap<String, String>,
    req: Request,
) -> Response {
    let headers = req.headers().clone();
    let method = req.method().clone();
    let (user, rem, reset) =
        match guard_authenticated(&state, "trip.days.shift", &headers, &method, false).await {
            Ok(v) => v,
            Err(res) => return res,
        };
    if let Err(res) = assert_verified_user(&user) {
        return with_rate_limit(res, 600, rem, reset);
    }

    let (Some(trip_id), Some(day_id)) = (
        get_param(&params, "id", "id"),
        get_param(&params, "dayId", "day_id"),
    ) else {
        return with_rate_limit(
            validation_err("Thiếu tham số ngày hoặc chuyến đi."),
            600,
            rem,
            reset,
        );
    };

    let body = match read_json_body(req).await {
        Ok(v) => v,
        Err(res) => return with_rate_limit(res, 600, rem, reset),
    };

    let delta_minutes = body
        .get("deltaMinutes")
        .and_then(|v| v.as_i64())
        .unwrap_or(30) as i32;
    if !(-360..=360).contains(&delta_minutes) {
        return with_rate_limit(
            validation_err("Số phút dời giờ phải nằm trong khoảng -360 đến 360."),
            600,
            rem,
            reset,
        );
    }
    let from_stop_id = body
        .get("fromStopId")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let (trip, membership_role) =
        match load_trip_with_membership(state.pool(), &trip_id, &user).await {
            Ok(v) => v,
            Err(res) => return with_rate_limit(res, 600, rem, reset),
        };
    if !can_edit_trip(&user, &trip, membership_role.as_deref()) {
        return with_rate_limit(
            api_error(
                StatusCode::FORBIDDEN,
                "FORBIDDEN",
                "Bạn không có quyền thực hiện thao tác này.",
            ),
            600,
            rem,
            reset,
        );
    }

    let mut tx = match state.pool().begin().await {
        Ok(tx) => tx,
        Err(_) => {
            return with_rate_limit(
                api_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL_ERROR",
                    "Lỗi giao dịch.",
                ),
                600,
                rem,
                reset,
            );
        }
    };

    let day_stops = sqlx::query(
        "SELECT id, start_time, position, version FROM stops WHERE day_id = $1 AND trip_id = $2 ORDER BY position ASC",
    )
    .bind(&day_id)
    .bind(&trip.id)
    .fetch_all(&mut *tx)
    .await
    .unwrap_or_default();

    if day_stops.is_empty() {
        let _ = tx.commit().await;
        return with_rate_limit(
            api_json(StatusCode::OK, json!({ "updated": 0 })),
            600,
            rem,
            reset,
        );
    }

    let start_idx = if let Some(ref fid) = from_stop_id {
        match day_stops
            .iter()
            .position(|r| r.try_get::<String, _>("id").ok().as_deref() == Some(fid.as_str()))
        {
            Some(idx) => idx,
            None => {
                return with_rate_limit(
                    api_error(
                        StatusCode::NOT_FOUND,
                        "NOT_FOUND",
                        "Không tìm thấy điểm dừng mốc để dời giờ.",
                    ),
                    600,
                    rem,
                    reset,
                );
            }
        }
    } else {
        0
    };

    let mut updated = 0usize;
    for row in &day_stops[start_idx..] {
        let sid: String = row.try_get("id").unwrap_or_default();
        let st: String = row
            .try_get("start_time")
            .unwrap_or_else(|_| "09:00".to_string());
        let ver: i32 = row.try_get("version").unwrap_or(1);
        let next_time = shift_hhmm_time(&st, delta_minutes);
        let _ = sqlx::query(
            "UPDATE stops SET start_time = $1, version = $2, updated_at = now() WHERE id = $3 AND trip_id = $4",
        )
        .bind(&next_time)
        .bind(ver + 1)
        .bind(&sid)
        .bind(&trip.id)
        .execute(&mut *tx)
        .await;
        updated += 1;
    }

    let _ = sqlx::query("UPDATE trips SET updated_at = now() WHERE id = $1")
        .bind(&trip.id)
        .execute(&mut *tx)
        .await;

    if tx.commit().await.is_err() {
        return with_rate_limit(
            api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "Lỗi lưu thay đổi.",
            ),
            600,
            rem,
            reset,
        );
    }

    let sign = if delta_minutes >= 0 { "+" } else { "" };
    record_trip_activity(
        state.pool(),
        &trip.id,
        &user.id,
        "stops:shifted",
        &format!(
            "{} đã dời giờ {} điểm dừng ({}{} phút).",
            actor_label(&user),
            updated,
            sign,
            delta_minutes
        ),
        json!({ "dayId": day_id, "deltaMinutes": delta_minutes, "updated": updated }),
    )
    .await;

    with_rate_limit(
        api_json(StatusCode::OK, json!({ "updated": updated })),
        600,
        rem,
        reset,
    )
}

async fn read_optional_json_body(req: Request) -> Result<Value, Response> {
    let bytes = to_bytes(req.into_body(), MAX_BODY_BYTES + 1)
        .await
        .map_err(|_| {
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Nội dung JSON gửi lên không hợp lệ.",
            )
        })?;
    if bytes.len() > MAX_BODY_BYTES {
        return Err(api_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "PAYLOAD_TOO_LARGE",
            "Dữ liệu gửi lên vượt quá dung lượng cho phép.",
        ));
    }
    if bytes.iter().all(|b| b.is_ascii_whitespace()) {
        return Ok(json!({}));
    }
    serde_json::from_slice::<Value>(&bytes).map_err(|_| {
        api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Nội dung JSON gửi lên không hợp lệ.",
        )
    })
}

async fn handle_optimize_day_stops(
    state: std::sync::Arc<AppState>,
    params: HashMap<String, String>,
    req: Request,
) -> Response {
    use crate::services::routing::{
        MapsExportStop, OptimizableStop, build_chunked_google_maps_urls, build_travel_matrix,
        optimize_day_stops,
    };

    let headers = req.headers().clone();
    let method = req.method().clone();
    let (user, rem, reset) =
        match guard_authenticated(&state, "trip.days.optimize", &headers, &method, false).await {
            Ok(v) => v,
            Err(res) => return res,
        };
    if let Err(res) = assert_verified_user(&user) {
        return with_rate_limit(res, 600, rem, reset);
    }

    let (Some(trip_id), Some(day_id)) = (
        get_param(&params, "id", "id"),
        get_param(&params, "dayId", "day_id"),
    ) else {
        return with_rate_limit(
            validation_err("Thiếu tham số ngày hoặc chuyến đi."),
            600,
            rem,
            reset,
        );
    };

    let body = match read_optional_json_body(req).await {
        Ok(v) => v,
        Err(res) => return with_rate_limit(res, 600, rem, reset),
    };

    let profile = match body.get("profile").and_then(|v| v.as_str()) {
        None | Some("driving") => "driving",
        Some("walking") => "walking",
        _ => {
            return with_rate_limit(
                validation_err("Phương thức tối ưu lộ trình không hợp lệ."),
                600,
                rem,
                reset,
            );
        }
    };
    let lock_first_stop = body
        .get("lockFirstStop")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let lock_last_stop = body
        .get("lockLastStop")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let cascade_times = body
        .get("cascadeTimes")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let locked_stop_ids: HashSet<String> = body
        .get("lockedStopIds")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let expected_versions: HashMap<String, i32> = body
        .get("expectedVersions")
        .and_then(|v| v.as_object())
        .map(|obj| {
            obj.iter()
                .filter_map(|(k, v)| v.as_i64().map(|ver| (k.clone(), ver as i32)))
                .collect()
        })
        .unwrap_or_default();

    let (trip, membership_role) =
        match load_trip_with_membership(state.pool(), &trip_id, &user).await {
            Ok(v) => v,
            Err(res) => return with_rate_limit(res, 600, rem, reset),
        };
    if !can_edit_trip(&user, &trip, membership_role.as_deref()) {
        return with_rate_limit(
            api_error(
                StatusCode::FORBIDDEN,
                "FORBIDDEN",
                "Bạn không có quyền thực hiện thao tác này.",
            ),
            600,
            rem,
            reset,
        );
    }

    let day_exists = sqlx::query("SELECT id FROM days WHERE id = $1 AND trip_id = $2 LIMIT 1")
        .bind(&day_id)
        .bind(&trip.id)
        .fetch_optional(state.pool())
        .await
        .ok()
        .flatten()
        .is_some();
    if !day_exists {
        return with_rate_limit(
            api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Không tìm thấy ngày trong chuyến đi.",
            ),
            600,
            rem,
            reset,
        );
    }

    let stop_rows = sqlx::query(
        "SELECT * FROM stops WHERE day_id = $1 AND trip_id = $2 ORDER BY position ASC, start_time ASC",
    )
    .bind(&day_id)
    .bind(&trip.id)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default();

    let place_ids: Vec<String> = stop_rows
        .iter()
        .filter_map(|r| r.try_get::<Option<String>, _>("place_id").ok().flatten())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();

    let mut place_map: HashMap<String, Value> = HashMap::new();
    if !place_ids.is_empty() {
        let p_rows = sqlx::query("SELECT * FROM places WHERE id = ANY($1)")
            .bind(&place_ids)
            .fetch_all(state.pool())
            .await
            .unwrap_or_default();
        for p in p_rows {
            if let Ok(pid) = p.try_get::<String, _>("id") {
                place_map.insert(pid, place_row_to_dto(&p));
            }
        }
    }

    let build_maps_legs = |ordered_rows: &[&sqlx::postgres::PgRow]| {
        let export_stops: Vec<MapsExportStop> = ordered_rows
            .iter()
            .map(|r| {
                let pid: Option<String> = r.try_get("place_id").ok().flatten();
                let p_dto = pid.as_deref().and_then(|id| place_map.get(id));
                let custom_name: Option<String> = r.try_get("custom_name").ok().flatten();
                let name = custom_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .or_else(|| {
                        p_dto
                            .and_then(|p| p.get("name").and_then(|v| v.as_str()))
                            .map(str::to_string)
                    })
                    .unwrap_or_else(|| "Điểm dừng".to_string());
                let category = r
                    .try_get::<Option<String>, _>("category")
                    .ok()
                    .flatten()
                    .or_else(|| {
                        p_dto
                            .and_then(|p| p.get("category").and_then(|v| v.as_str()))
                            .map(str::to_string)
                    })
                    .unwrap_or_else(|| "hoat-dong".to_string());
                let lat = r
                    .try_get::<Option<f64>, _>("lat")
                    .ok()
                    .flatten()
                    .or_else(|| p_dto.and_then(|p| p.get("lat").and_then(|v| v.as_f64())));
                let lng = r
                    .try_get::<Option<f64>, _>("lng")
                    .ok()
                    .flatten()
                    .or_else(|| p_dto.and_then(|p| p.get("lng").and_then(|v| v.as_f64())));
                let map_query = p_dto
                    .and_then(|p| p.get("mapQuery").and_then(|v| v.as_str()))
                    .map(str::to_string);
                MapsExportStop {
                    name,
                    category,
                    lat,
                    lng,
                    map_query,
                }
            })
            .collect();
        build_chunked_google_maps_urls(&export_stops, profile, false)
    };

    let n = stop_rows.len();
    let mut opt_stops = Vec::with_capacity(n);
    let mut coords = Vec::new();
    let mut geo_index_by_stop = Vec::with_capacity(n);

    for (idx, r) in stop_rows.iter().enumerate() {
        let sid: String = r.try_get("id").unwrap_or_default();
        let pid: Option<String> = r.try_get("place_id").ok().flatten();
        let p_dto = pid.as_deref().and_then(|id| place_map.get(id));
        let lat = r
            .try_get::<Option<f64>, _>("lat")
            .ok()
            .flatten()
            .or_else(|| p_dto.and_then(|p| p.get("lat").and_then(|v| v.as_f64())));
        let lng = r
            .try_get::<Option<f64>, _>("lng")
            .ok()
            .flatten()
            .or_else(|| p_dto.and_then(|p| p.get("lng").and_then(|v| v.as_f64())));
        let start_time: String = r
            .try_get("start_time")
            .unwrap_or_else(|_| "09:00".to_string());
        let duration_min: i32 = r.try_get("duration_min").unwrap_or(60);
        let locked = (lock_first_stop && idx == 0)
            || (lock_last_stop && idx + 1 == n)
            || locked_stop_ids.contains(&sid);

        if let (Some(la), Some(ln)) = (lat, lng)
            && la.is_finite()
            && ln.is_finite()
        {
            let g_idx = coords.len();
            coords.push((la, ln));
            geo_index_by_stop.push(Some(g_idx));
        } else {
            geo_index_by_stop.push(None);
        }

        opt_stops.push(OptimizableStop {
            id: sid,
            lat,
            lng,
            start_time,
            duration_min,
            locked,
        });
    }

    let movable_geocoded_count = opt_stops
        .iter()
        .enumerate()
        .filter(|(i, s)| !s.locked && geo_index_by_stop[*i].is_some())
        .count();

    if movable_geocoded_count < 2 {
        let ordered_refs: Vec<&sqlx::postgres::PgRow> = stop_rows.iter().collect();
        let stop_dtos: Vec<Value> = stop_rows
            .iter()
            .map(|r| stop_row_to_dto(r, &place_map))
            .collect();
        let ordered_ids: Vec<String> = opt_stops.iter().map(|s| s.id.clone()).collect();
        let maps_legs = build_maps_legs(&ordered_refs);
        return with_rate_limit(
            api_json(
                StatusCode::OK,
                json!({
                    "changed": false,
                    "orderedStopIds": ordered_ids,
                    "stops": stop_dtos,
                    "totalDistanceM": 0,
                    "totalDurationS": 0,
                    "matrixSource": "none",
                    "timeCascadeOverflow": false,
                    "overflowStopIds": [],
                    "mapsExportLegs": maps_legs,
                }),
            ),
            600,
            rem,
            reset,
        );
    }

    let matrix = build_travel_matrix(state.pool(), &coords, profile).await;
    let opt = optimize_day_stops(
        &opt_stops,
        &matrix.durations_s,
        &matrix.distances_m,
        &geo_index_by_stop,
        cascade_times,
    );

    let mut tx = match state.pool().begin().await {
        Ok(tx) => tx,
        Err(_) => {
            return with_rate_limit(
                api_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL_ERROR",
                    "Lỗi giao dịch.",
                ),
                600,
                rem,
                reset,
            );
        }
    };

    let locked_rows = sqlx::query(
        "SELECT id, version FROM stops WHERE day_id = $1 AND trip_id = $2 FOR UPDATE",
    )
    .bind(&day_id)
    .bind(&trip.id)
    .fetch_all(&mut *tx)
    .await
    .unwrap_or_default();

    let mut current_versions: HashMap<String, i32> = HashMap::new();
    for r in &locked_rows {
        if let (Ok(id), Ok(ver)) = (r.try_get::<String, _>("id"), r.try_get::<i32, _>("version")) {
            current_versions.insert(id, ver);
        }
    }

    for (sid, exp_ver) in &expected_versions {
        if current_versions.get(sid) != Some(exp_ver) {
            let _ = tx.rollback().await;
            return with_rate_limit(
                api_error(
                    StatusCode::CONFLICT,
                    "CONFLICT",
                    "Lịch trình vừa được cập nhật bởi phiên khác. Vui lòng tải lại.",
                ),
                600,
                rem,
                reset,
            );
        }
    }

    for (new_pos, (sid, new_start_time)) in opt.updated_start_times.iter().enumerate() {
        let cur_ver = current_versions.get(sid).copied().unwrap_or(1);
        if sqlx::query(
            "UPDATE stops SET position = $1, start_time = $2, version = $3, updated_at = now() WHERE id = $4 AND trip_id = $5",
        )
        .bind(new_pos as i32)
        .bind(new_start_time)
        .bind(cur_ver + 1)
        .bind(sid)
        .bind(&trip.id)
        .execute(&mut *tx)
        .await
        .is_err()
        {
            let _ = tx.rollback().await;
            return with_rate_limit(
                api_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL_ERROR",
                    "Lỗi lưu thứ tự tối ưu.",
                ),
                600,
                rem,
                reset,
            );
        }
    }

    let _ = sqlx::query("UPDATE trips SET updated_at = now() WHERE id = $1")
        .bind(&trip.id)
        .execute(&mut *tx)
        .await;

    if tx.commit().await.is_err() {
        return with_rate_limit(
            api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "Lỗi lưu thay đổi.",
            ),
            600,
            rem,
            reset,
        );
    }

    let updated_rows = sqlx::query(
        "SELECT * FROM stops WHERE day_id = $1 AND trip_id = $2 ORDER BY position ASC, start_time ASC",
    )
    .bind(&day_id)
    .bind(&trip.id)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default();

    let updated_refs: Vec<&sqlx::postgres::PgRow> = updated_rows.iter().collect();
    let stop_dtos: Vec<Value> = updated_rows
        .iter()
        .map(|r| stop_row_to_dto(r, &place_map))
        .collect();
    let maps_legs = build_maps_legs(&updated_refs);

    record_trip_activity(
        state.pool(),
        &trip.id,
        &user.id,
        "stops:optimized",
        &format!(
            "{} đã tối ưu thứ tự {} điểm dừng.",
            actor_label(&user),
            opt.ordered_stop_ids.len()
        ),
        json!({
            "dayId": day_id,
            "profile": profile,
            "changed": opt.changed,
            "totalDistanceM": opt.total_distance_m,
            "totalDurationS": opt.total_duration_s,
            "matrixSource": matrix.source,
        }),
    )
    .await;

    with_rate_limit(
        api_json(
            StatusCode::OK,
            json!({
                "changed": opt.changed,
                "orderedStopIds": opt.ordered_stop_ids,
                "stops": stop_dtos,
                "totalDistanceM": opt.total_distance_m,
                "totalDurationS": opt.total_duration_s,
                "matrixSource": matrix.source,
                "timeCascadeOverflow": opt.time_cascade_overflow,
                "overflowStopIds": opt.overflow_stop_ids,
                "mapsExportLegs": maps_legs,
            }),
        ),
        600,
        rem,
        reset,
    )
}

// ============================================================================
// 2. Stops Handlers
// ============================================================================

async fn handle_create_stop(
    state: std::sync::Arc<AppState>,
    params: HashMap<String, String>,
    req: Request,
) -> Response {
    let headers = req.headers().clone();
    let method = req.method().clone();
    let (user, rem, reset) =
        match guard_authenticated(&state, "trip.stops.create", &headers, &method, false).await {
            Ok(v) => v,
            Err(res) => return res,
        };
    if let Err(res) = assert_verified_user(&user) {
        return with_rate_limit(res, 600, rem, reset);
    }

    let Some(trip_id) = get_param(&params, "id", "id") else {
        return with_rate_limit(validation_err("Thiếu mã chuyến đi."), 600, rem, reset);
    };

    let body = match read_json_body(req).await {
        Ok(v) => v,
        Err(res) => return with_rate_limit(res, 600, rem, reset),
    };

    let day_id = body
        .get("dayId")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    if day_id.is_empty() {
        return with_rate_limit(
            validation_err("Thiếu ngày cần thêm điểm dừng."),
            600,
            rem,
            reset,
        );
    }

    let start_time = body
        .get("startTime")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    if !is_valid_hhmm(&start_time) {
        return with_rate_limit(
            validation_err("Giờ bắt đầu phải theo định dạng HH:mm (00:00–23:59)."),
            600,
            rem,
            reset,
        );
    }

    let duration_min = body
        .get("durationMin")
        .and_then(|v| v.as_i64())
        .unwrap_or(60) as i32;
    if !(5..=1440).contains(&duration_min) {
        return with_rate_limit(
            validation_err("Thời lượng phải từ 5 đến 1440 phút."),
            600,
            rem,
            reset,
        );
    }

    let place_id = opt_trimmed_str(body.get("placeId"))
        .flatten()
        .filter(|s| !s.is_empty());
    let custom_name = opt_trimmed_str(body.get("customName"))
        .flatten()
        .filter(|s| !s.is_empty());
    let category = opt_trimmed_str(body.get("category"))
        .flatten()
        .filter(|s| !s.is_empty());
    if let Some(ref cat) = category
        && !VALID_PLACE_CATEGORIES.contains(&cat.as_str())
    {
        return with_rate_limit(
            validation_err("Loại điểm dừng không hợp lệ."),
            600,
            rem,
            reset,
        );
    }

    let origin_name = opt_trimmed_str(body.get("originName"))
        .flatten()
        .filter(|s| !s.is_empty());
    let destination_name = opt_trimmed_str(body.get("destinationName"))
        .flatten()
        .filter(|s| !s.is_empty());

    let has_valid_identity = place_id.is_some()
        || custom_name.is_some()
        || (category.as_deref() == Some("di-chuyen")
            && origin_name.is_some()
            && destination_name.is_some());
    if !has_valid_identity {
        return with_rate_limit(
            validation_err("Cần chọn địa điểm từ thư viện hoặc nhập tên điểm dừng."),
            600,
            rem,
            reset,
        );
    }

    let map_url = opt_trimmed_str(body.get("mapUrl"))
        .flatten()
        .filter(|s| !s.is_empty());
    if let Some(ref u) = map_url
        && !is_valid_safe_http_url(u)
    {
        return with_rate_limit(
            validation_err("Liên kết bản đồ không hợp lệ."),
            600,
            rem,
            reset,
        );
    }
    let origin_map_url = opt_trimmed_str(body.get("originMapUrl"))
        .flatten()
        .filter(|s| !s.is_empty());
    if let Some(ref u) = origin_map_url
        && !is_valid_safe_http_url(u)
    {
        return with_rate_limit(
            validation_err("Liên kết điểm xuất phát không hợp lệ."),
            600,
            rem,
            reset,
        );
    }
    let reference_url = opt_trimmed_str(body.get("referenceUrl"))
        .flatten()
        .filter(|s| !s.is_empty());
    if let Some(ref u) = reference_url
        && !is_valid_safe_http_url(u)
    {
        return with_rate_limit(
            validation_err("Liên kết tham khảo không hợp lệ."),
            600,
            rem,
            reset,
        );
    }

    let transport_mode = opt_trimmed_str(body.get("transportMode"))
        .flatten()
        .filter(|s| !s.is_empty());
    if let Some(ref tm) = transport_mode
        && !VALID_TRANSPORT_MODES.contains(&tm.as_str())
    {
        return with_rate_limit(
            validation_err("Phương tiện di chuyển không hợp lệ."),
            600,
            rem,
            reset,
        );
    }

    let (trip, membership_role) =
        match load_trip_with_membership(state.pool(), &trip_id, &user).await {
            Ok(v) => v,
            Err(res) => return with_rate_limit(res, 600, rem, reset),
        };
    if !can_edit_trip(&user, &trip, membership_role.as_deref()) {
        return with_rate_limit(
            api_error(
                StatusCode::FORBIDDEN,
                "FORBIDDEN",
                "Bạn không có quyền thực hiện thao tác này.",
            ),
            600,
            rem,
            reset,
        );
    }

    let day_exists = sqlx::query("SELECT id FROM days WHERE id = $1 AND trip_id = $2 LIMIT 1")
        .bind(&day_id)
        .bind(&trip.id)
        .fetch_optional(state.pool())
        .await
        .ok()
        .flatten();
    if day_exists.is_none() {
        return with_rate_limit(
            api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Ngày không thuộc chuyến đi này.",
            ),
            600,
            rem,
            reset,
        );
    }

    let mut place_map = HashMap::new();
    let mut resolved_place_id = place_id.clone();
    if let Some(ref pid) = resolved_place_id {
        let p_row = sqlx::query("SELECT * FROM places WHERE id = $1 LIMIT 1")
            .bind(pid)
            .fetch_optional(state.pool())
            .await
            .ok()
            .flatten();
        let Some(p) = p_row else {
            return with_rate_limit(
                api_error(
                    StatusCode::NOT_FOUND,
                    "NOT_FOUND",
                    "Địa điểm không tồn tại hoặc không có quyền truy cập.",
                ),
                600,
                rem,
                reset,
            );
        };
        let p_scope: String = p.try_get("scope").unwrap_or_default();
        let p_owner: Option<String> = p.try_get("owner_id").ok().flatten();
        if !can_view_place(&user, &p_scope, p_owner.as_deref()) {
            return with_rate_limit(
                api_error(
                    StatusCode::NOT_FOUND,
                    "NOT_FOUND",
                    "Địa điểm không tồn tại hoặc không có quyền truy cập.",
                ),
                600,
                rem,
                reset,
            );
        }
        place_map.insert(pid.clone(), place_row_to_dto(&p));
    } else if body.get("saveToLibrary").and_then(|v| v.as_bool()) == Some(true)
        && let Some(ref cname) = custom_name
    {
        let mut target_region = body
            .get("libraryRegionId")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        if target_region.is_none() {
            target_region = sqlx::query(
                "SELECT id FROM regions WHERE owner_id = $1 OR scope = 'system' LIMIT 1",
            )
            .bind(&user.id)
            .fetch_optional(state.pool())
            .await
            .ok()
            .flatten()
            .and_then(|r| r.try_get::<String, _>("id").ok());
        }
        if let Some(reg_id) = target_region {
            let new_pid = Uuid::new_v4().to_string();
            let lib_area = body
                .get("libraryArea")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Khu vực tự thêm".to_string());
            let lib_cat = body
                .get("libraryCategory")
                .and_then(|v| v.as_str())
                .filter(|s| VALID_PLACE_CATEGORIES.contains(s))
                .unwrap_or("check-in");
            let note_str = opt_trimmed_str(body.get("note"))
                .flatten()
                .unwrap_or_default();
            let search_text = format!("{} {} {}", cname, lib_area, note_str).to_lowercase();
            if let Ok(Some(created_p)) = sqlx::query(
                r#"
                INSERT INTO places (
                    id, region_id, owner_id, scope, name, area, category, description,
                    map_query, duration_min, tags, hot, note, search_text, created_at, updated_at
                )
                VALUES ($1, $2, $3, 'private', $4, $5, $6, $7, $4, $8, '[]'::jsonb, false, $9, $10, now(), now())
                RETURNING *
                "#,
            )
            .bind(&new_pid)
            .bind(&reg_id)
            .bind(&user.id)
            .bind(cname)
            .bind(&lib_area)
            .bind(lib_cat)
            .bind(&note_str)
            .bind(duration_min)
            .bind(opt_trimmed_str(body.get("note")).flatten())
            .bind(&search_text)
            .fetch_optional(state.pool())
            .await
            {
                resolved_place_id = Some(new_pid.clone());
                place_map.insert(new_pid, place_row_to_dto(&created_p));
            }
        }
    }

    let derived_custom_name = custom_name.or_else(|| {
        if category.as_deref() == Some("di-chuyen")
            && let (Some(o), Some(d)) = (&origin_name, &destination_name)
        {
            Some(format!("{o} → {d}"))
        } else {
            None
        }
    });

    let count_row =
        sqlx::query("SELECT COUNT(*)::bigint AS cnt FROM stops WHERE day_id = $1 AND trip_id = $2")
            .bind(&day_id)
            .bind(&trip.id)
            .fetch_one(state.pool())
            .await;
    let next_pos = count_row
        .ok()
        .and_then(|r| r.try_get::<i64, _>("cnt").ok())
        .unwrap_or(0) as i32;

    let stop_id = Uuid::new_v4().to_string();
    let note = opt_trimmed_str(body.get("note")).flatten();
    let cost = body.get("cost").and_then(|v| v.as_i64()).map(|n| n as i32);
    let lat = body.get("lat").and_then(|v| v.as_f64());
    let lng = body.get("lng").and_then(|v| v.as_f64());
    let origin_lat = body.get("originLat").and_then(|v| v.as_f64());
    let origin_lng = body.get("originLng").and_then(|v| v.as_f64());
    let photo_tips = opt_trimmed_str(body.get("photoTips")).flatten();
    let trend_idea = opt_trimmed_str(body.get("trendIdea")).flatten();
    let personal_review = opt_trimmed_str(body.get("personalReview")).flatten();
    let personal_rating = body
        .get("personalRating")
        .and_then(|v| v.as_i64())
        .map(|n| n as i32);

    let inserted = sqlx::query(
        r#"
        INSERT INTO stops (
            id, trip_id, day_id, position, place_id, custom_name, category, start_time,
            duration_min, note, cost, lat, lng, map_url, origin_name, origin_map_url,
            origin_lat, origin_lng, destination_name, transport_mode, photo_tips, trend_idea,
            reference_url, personal_review, personal_rating, status, version, created_at, updated_at
        )
        VALUES (
            $1, $2, $3, $4, $5, $6, $7, $8,
            $9, $10, $11, $12, $13, $14, $15, $16,
            $17, $18, $19, $20, $21, $22,
            $23, $24, $25, 'todo', 1, now(), now()
        )
        RETURNING *
        "#,
    )
    .bind(&stop_id)
    .bind(&trip.id)
    .bind(&day_id)
    .bind(next_pos)
    .bind(&resolved_place_id)
    .bind(&derived_custom_name)
    .bind(&category)
    .bind(&start_time)
    .bind(duration_min)
    .bind(&note)
    .bind(cost)
    .bind(lat)
    .bind(lng)
    .bind(&map_url)
    .bind(&origin_name)
    .bind(&origin_map_url)
    .bind(origin_lat)
    .bind(origin_lng)
    .bind(&destination_name)
    .bind(&transport_mode)
    .bind(&photo_tips)
    .bind(&trend_idea)
    .bind(&reference_url)
    .bind(&personal_review)
    .bind(personal_rating)
    .fetch_one(state.pool())
    .await;

    let Ok(row) = inserted else {
        return with_rate_limit(
            api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "Không thể tạo điểm dừng.",
            ),
            600,
            rem,
            reset,
        );
    };

    let _ = sqlx::query("UPDATE trips SET updated_at = now() WHERE id = $1")
        .bind(&trip.id)
        .execute(state.pool())
        .await;

    let stop_dto = stop_row_to_dto(&row, &place_map);
    let stop_title = stop_dto
        .get("place")
        .and_then(|p| p.get("name"))
        .and_then(|v| v.as_str())
        .or_else(|| stop_dto.get("customName").and_then(|v| v.as_str()))
        .unwrap_or("điểm dừng mới");

    record_trip_activity(
        state.pool(),
        &trip.id,
        &user.id,
        "stop:created",
        &format!(
            "{} đã thêm “{}” lúc {}.",
            actor_label(&user),
            stop_title,
            start_time
        ),
        json!({ "stopId": stop_id, "dayId": day_id }),
    )
    .await;

    with_rate_limit(
        api_json(StatusCode::CREATED, json!({ "stop": stop_dto })),
        600,
        rem,
        reset,
    )
}

async fn handle_update_stop(
    state: std::sync::Arc<AppState>,
    params: HashMap<String, String>,
    req: Request,
) -> Response {
    let headers = req.headers().clone();
    let method = req.method().clone();
    let (user, rem, reset) =
        match guard_authenticated(&state, "trip.stops.update", &headers, &method, false).await {
            Ok(v) => v,
            Err(res) => return res,
        };
    if let Err(res) = assert_verified_user(&user) {
        return with_rate_limit(res, 600, rem, reset);
    }

    let (Some(trip_id), Some(stop_id)) = (
        get_param(&params, "id", "id"),
        get_param(&params, "stopId", "stop_id"),
    ) else {
        return with_rate_limit(
            validation_err("Thiếu mã điểm dừng hoặc chuyến đi."),
            600,
            rem,
            reset,
        );
    };

    let body = match read_json_body(req).await {
        Ok(v) => v,
        Err(res) => return with_rate_limit(res, 600, rem, reset),
    };

    let Some(input_version) = body
        .get("version")
        .and_then(|v| v.as_i64())
        .map(|n| n as i32)
    else {
        return with_rate_limit(
            validation_err("Thiếu phiên bản điểm dừng (version)."),
            600,
            rem,
            reset,
        );
    };
    if input_version < 1 {
        return with_rate_limit(
            validation_err("Thiếu phiên bản điểm dừng (version)."),
            600,
            rem,
            reset,
        );
    }

    if let Some(st) = body.get("startTime").and_then(|v| v.as_str())
        && !is_valid_hhmm(st.trim())
    {
        return with_rate_limit(
            validation_err("Giờ bắt đầu phải theo định dạng HH:mm (00:00–23:59)."),
            600,
            rem,
            reset,
        );
    }
    if let Some(status_str) = body.get("status").and_then(|v| v.as_str())
        && !VALID_STOP_STATUSES.contains(&status_str)
    {
        return with_rate_limit(
            validation_err("Trạng thái điểm dừng không hợp lệ."),
            600,
            rem,
            reset,
        );
    }

    let (trip, membership_role) =
        match load_trip_with_membership(state.pool(), &trip_id, &user).await {
            Ok(v) => v,
            Err(res) => return with_rate_limit(res, 600, rem, reset),
        };
    if !can_edit_trip(&user, &trip, membership_role.as_deref()) {
        return with_rate_limit(
            api_error(
                StatusCode::FORBIDDEN,
                "FORBIDDEN",
                "Bạn không có quyền thực hiện thao tác này.",
            ),
            600,
            rem,
            reset,
        );
    }

    let existing_row = sqlx::query("SELECT * FROM stops WHERE id = $1 AND trip_id = $2 LIMIT 1")
        .bind(&stop_id)
        .bind(&trip.id)
        .fetch_optional(state.pool())
        .await
        .ok()
        .flatten();

    let Some(existing) = existing_row else {
        return with_rate_limit(
            api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Không tìm thấy điểm dừng trong chuyến đi này.",
            ),
            600,
            rem,
            reset,
        );
    };

    let existing_day_id: String = existing.try_get("day_id").unwrap_or_default();
    let mut next_day_id = existing_day_id.clone();
    let mut next_position: i32 = existing.try_get("position").unwrap_or(0);

    if let Some(new_day_id) = body.get("dayId").and_then(|v| v.as_str()).map(|s| s.trim())
        && !new_day_id.is_empty()
        && new_day_id != existing_day_id
    {
        let day_exists = sqlx::query("SELECT id FROM days WHERE id = $1 AND trip_id = $2 LIMIT 1")
            .bind(new_day_id)
            .bind(&trip.id)
            .fetch_optional(state.pool())
            .await
            .ok()
            .flatten();
        if day_exists.is_none() {
            return with_rate_limit(
                api_error(
                    StatusCode::NOT_FOUND,
                    "NOT_FOUND",
                    "Ngày đích không thuộc chuyến đi này.",
                ),
                600,
                rem,
                reset,
            );
        }
        let cnt = sqlx::query(
            "SELECT COUNT(*)::bigint AS cnt FROM stops WHERE day_id = $1 AND trip_id = $2",
        )
        .bind(new_day_id)
        .bind(&trip.id)
        .fetch_one(state.pool())
        .await
        .ok()
        .and_then(|r| r.try_get::<i64, _>("cnt").ok())
        .unwrap_or(0) as i32;
        next_day_id = new_day_id.to_string();
        next_position = cnt;
    }

    let next_place_id: Option<String> = match opt_trimmed_str(body.get("placeId")) {
        Some(Some(pid)) if !pid.is_empty() => {
            let p_row = sqlx::query("SELECT scope, owner_id FROM places WHERE id = $1 LIMIT 1")
                .bind(&pid)
                .fetch_optional(state.pool())
                .await
                .ok()
                .flatten();
            let Some(p) = p_row else {
                return with_rate_limit(
                    api_error(
                        StatusCode::NOT_FOUND,
                        "NOT_FOUND",
                        "Địa điểm không tồn tại hoặc không có quyền truy cập.",
                    ),
                    600,
                    rem,
                    reset,
                );
            };
            let p_scope: String = p.try_get("scope").unwrap_or_default();
            let p_owner: Option<String> = p.try_get("owner_id").ok().flatten();
            if !can_view_place(&user, &p_scope, p_owner.as_deref()) {
                return with_rate_limit(
                    api_error(
                        StatusCode::NOT_FOUND,
                        "NOT_FOUND",
                        "Địa điểm không tồn tại hoặc không có quyền truy cập.",
                    ),
                    600,
                    rem,
                    reset,
                );
            }
            Some(pid)
        }
        Some(_) => None,
        None => existing.try_get("place_id").ok().flatten(),
    };

    let existing_status: String = existing
        .try_get("status")
        .unwrap_or_else(|_| "todo".to_string());
    let next_status = body
        .get("status")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| existing_status.clone());

    let existing_checked_in_at: Option<DateTime<Utc>> =
        existing.try_get("checked_in_at").ok().flatten();
    let existing_checked_in_by: Option<String> = existing.try_get("checked_in_by").ok().flatten();
    let (checked_in_at, checked_in_by) = if body.get("status").is_some() {
        if next_status == "done" && existing_status != "done" {
            (Some(Utc::now()), Some(user.id.clone()))
        } else if next_status != "done" {
            (None, None)
        } else {
            (existing_checked_in_at, existing_checked_in_by)
        }
    } else {
        (existing_checked_in_at, existing_checked_in_by)
    };

    let custom_name = opt_trimmed_str(body.get("customName"))
        .unwrap_or_else(|| existing.try_get("custom_name").ok().flatten());
    let category = opt_trimmed_str(body.get("category"))
        .unwrap_or_else(|| existing.try_get("category").ok().flatten());
    let start_time = body
        .get("startTime")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| {
            existing
                .try_get("start_time")
                .unwrap_or_else(|_| "09:00".to_string())
        });
    let duration_min = body
        .get("durationMin")
        .and_then(|v| v.as_i64())
        .map(|n| n as i32)
        .unwrap_or_else(|| existing.try_get("duration_min").unwrap_or(60));
    let note = opt_trimmed_str(body.get("note"))
        .unwrap_or_else(|| existing.try_get("note").ok().flatten());
    let cost = match body.get("cost") {
        Some(Value::Null) => None,
        Some(v) if v.is_i64() => v.as_i64().map(|n| n as i32),
        _ => existing.try_get("cost").ok().flatten(),
    };
    let lat = match body.get("lat") {
        Some(Value::Null) => None,
        Some(v) if v.is_f64() => v.as_f64(),
        _ => existing.try_get("lat").ok().flatten(),
    };
    let lng = match body.get("lng") {
        Some(Value::Null) => None,
        Some(v) if v.is_f64() => v.as_f64(),
        _ => existing.try_get("lng").ok().flatten(),
    };
    let map_url = match opt_trimmed_str(body.get("mapUrl")) {
        Some(Some(u)) if !u.is_empty() => {
            if !is_valid_safe_http_url(&u) {
                return with_rate_limit(
                    validation_err("Liên kết bản đồ không hợp lệ."),
                    600,
                    rem,
                    reset,
                );
            }
            Some(u)
        }
        Some(_) => None,
        None => existing.try_get("map_url").ok().flatten(),
    };
    let origin_name = opt_trimmed_str(body.get("originName"))
        .unwrap_or_else(|| existing.try_get("origin_name").ok().flatten());
    let origin_map_url = match opt_trimmed_str(body.get("originMapUrl")) {
        Some(Some(u)) if !u.is_empty() => {
            if !is_valid_safe_http_url(&u) {
                return with_rate_limit(
                    validation_err("Liên kết điểm xuất phát không hợp lệ."),
                    600,
                    rem,
                    reset,
                );
            }
            Some(u)
        }
        Some(_) => None,
        None => existing.try_get("origin_map_url").ok().flatten(),
    };
    let origin_lat = match body.get("originLat") {
        Some(Value::Null) => None,
        Some(v) if v.is_f64() => v.as_f64(),
        _ => existing.try_get("origin_lat").ok().flatten(),
    };
    let origin_lng = match body.get("originLng") {
        Some(Value::Null) => None,
        Some(v) if v.is_f64() => v.as_f64(),
        _ => existing.try_get("origin_lng").ok().flatten(),
    };
    let destination_name = opt_trimmed_str(body.get("destinationName"))
        .unwrap_or_else(|| existing.try_get("destination_name").ok().flatten());
    let transport_mode = match opt_trimmed_str(body.get("transportMode")) {
        Some(Some(tm)) if !tm.is_empty() => {
            if !VALID_TRANSPORT_MODES.contains(&tm.as_str()) {
                return with_rate_limit(
                    validation_err("Phương tiện di chuyển không hợp lệ."),
                    600,
                    rem,
                    reset,
                );
            }
            Some(tm)
        }
        Some(_) => None,
        None => existing.try_get("transport_mode").ok().flatten(),
    };
    let photo_tips = opt_trimmed_str(body.get("photoTips"))
        .unwrap_or_else(|| existing.try_get("photo_tips").ok().flatten());
    let trend_idea = opt_trimmed_str(body.get("trendIdea"))
        .unwrap_or_else(|| existing.try_get("trend_idea").ok().flatten());
    let reference_url = match opt_trimmed_str(body.get("referenceUrl")) {
        Some(Some(u)) if !u.is_empty() => {
            if !is_valid_safe_http_url(&u) {
                return with_rate_limit(
                    validation_err("Liên kết tham khảo không hợp lệ."),
                    600,
                    rem,
                    reset,
                );
            }
            Some(u)
        }
        Some(_) => None,
        None => existing.try_get("reference_url").ok().flatten(),
    };
    let personal_review = opt_trimmed_str(body.get("personalReview"))
        .unwrap_or_else(|| existing.try_get("personal_review").ok().flatten());
    let personal_rating = match body.get("personalRating") {
        Some(Value::Null) => None,
        Some(v) => match v.as_i64() {
            Some(n) if (1..=5).contains(&n) => Some(n as i32),
            _ => {
                return with_rate_limit(
                    validation_err("Đánh giá cá nhân phải từ 1 đến 5 sao."),
                    600,
                    rem,
                    reset,
                );
            }
        },
        None => existing.try_get("personal_rating").ok().flatten(),
    };

    let updated = sqlx::query(
        r#"
        UPDATE stops SET
            day_id = $1, position = $2, place_id = $3, custom_name = $4, category = $5,
            start_time = $6, duration_min = $7, note = $8, cost = $9, status = $10,
            lat = $11, lng = $12, map_url = $13, origin_name = $14, origin_map_url = $15,
            origin_lat = $16, origin_lng = $17, destination_name = $18, transport_mode = $19,
            photo_tips = $20, trend_idea = $21, reference_url = $22, personal_review = $23,
            personal_rating = $24, checked_in_at = $25, checked_in_by = $26,
            version = $27, updated_at = now()
        WHERE id = $28 AND trip_id = $29 AND version = $30
        RETURNING *
        "#,
    )
    .bind(&next_day_id)
    .bind(next_position)
    .bind(&next_place_id)
    .bind(&custom_name)
    .bind(&category)
    .bind(&start_time)
    .bind(duration_min)
    .bind(&note)
    .bind(cost)
    .bind(&next_status)
    .bind(lat)
    .bind(lng)
    .bind(&map_url)
    .bind(&origin_name)
    .bind(&origin_map_url)
    .bind(origin_lat)
    .bind(origin_lng)
    .bind(&destination_name)
    .bind(&transport_mode)
    .bind(&photo_tips)
    .bind(&trend_idea)
    .bind(&reference_url)
    .bind(&personal_review)
    .bind(personal_rating)
    .bind(checked_in_at)
    .bind(&checked_in_by)
    .bind(input_version + 1)
    .bind(&stop_id)
    .bind(&trip.id)
    .bind(input_version)
    .fetch_optional(state.pool())
    .await
    .ok()
    .flatten();

    let Some(updated_row) = updated else {
        let latest = sqlx::query("SELECT * FROM stops WHERE id = $1 AND trip_id = $2 LIMIT 1")
            .bind(&stop_id)
            .bind(&trip.id)
            .fetch_optional(state.pool())
            .await
            .ok()
            .flatten();
        let empty = HashMap::new();
        let details = latest.map(|r| json!({ "latestStop": stop_row_to_dto(&r, &empty) }));
        return with_rate_limit(
            api_json(
                StatusCode::CONFLICT,
                json!({
                    "error": {
                        "code": "CONFLICT",
                        "message": "Điểm dừng vừa được người khác hoặc thiết bị khác cập nhật. Dữ liệu mới nhất đã được tải lại.",
                        "details": details,
                    }
                }),
            ),
            600,
            rem,
            reset,
        );
    };

    let _ = sqlx::query("UPDATE trips SET updated_at = now() WHERE id = $1")
        .bind(&trip.id)
        .execute(state.pool())
        .await;

    let mut place_map = HashMap::new();
    if let Some(pid) = updated_row
        .try_get::<Option<String>, _>("place_id")
        .ok()
        .flatten()
        && let Ok(Some(p)) = sqlx::query("SELECT * FROM places WHERE id = $1 LIMIT 1")
            .bind(&pid)
            .fetch_optional(state.pool())
            .await
    {
        place_map.insert(pid, place_row_to_dto(&p));
    }

    let stop_dto = stop_row_to_dto(&updated_row, &place_map);
    let is_check_in = next_status == "done" && existing_status != "done";
    let stop_title = stop_dto
        .get("place")
        .and_then(|p| p.get("name"))
        .and_then(|v| v.as_str())
        .or_else(|| stop_dto.get("customName").and_then(|v| v.as_str()))
        .unwrap_or("điểm dừng");

    record_trip_activity(
        state.pool(),
        &trip.id,
        &user.id,
        if is_check_in {
            "stop:checked_in"
        } else {
            "stop:updated"
        },
        &if is_check_in {
            format!("{} đã check-in “{}”.", actor_label(&user), stop_title)
        } else {
            format!("{} đã cập nhật “{}”.", actor_label(&user), stop_title)
        },
        json!({ "stopId": stop_id, "status": next_status, "version": input_version + 1 }),
    )
    .await;

    with_rate_limit(
        api_json(StatusCode::OK, json!({ "stop": stop_dto })),
        600,
        rem,
        reset,
    )
}

async fn handle_delete_stop(
    state: std::sync::Arc<AppState>,
    params: HashMap<String, String>,
    req: Request,
) -> Response {
    let headers = req.headers().clone();
    let method = req.method().clone();
    let (user, rem, reset) =
        match guard_authenticated(&state, "trip.stops.delete", &headers, &method, false).await {
            Ok(v) => v,
            Err(res) => return res,
        };
    if let Err(res) = assert_verified_user(&user) {
        return with_rate_limit(res, 600, rem, reset);
    }

    let (Some(trip_id), Some(stop_id)) = (
        get_param(&params, "id", "id"),
        get_param(&params, "stopId", "stop_id"),
    ) else {
        return with_rate_limit(
            validation_err("Thiếu mã điểm dừng hoặc chuyến đi."),
            600,
            rem,
            reset,
        );
    };

    let (trip, membership_role) =
        match load_trip_with_membership(state.pool(), &trip_id, &user).await {
            Ok(v) => v,
            Err(res) => return with_rate_limit(res, 600, rem, reset),
        };
    if !can_edit_trip(&user, &trip, membership_role.as_deref()) {
        return with_rate_limit(
            api_error(
                StatusCode::FORBIDDEN,
                "FORBIDDEN",
                "Bạn không có quyền thực hiện thao tác này.",
            ),
            600,
            rem,
            reset,
        );
    }

    let deleted = sqlx::query("DELETE FROM stops WHERE id = $1 AND trip_id = $2 RETURNING id")
        .bind(&stop_id)
        .bind(&trip.id)
        .fetch_optional(state.pool())
        .await
        .ok()
        .flatten();

    if deleted.is_none() {
        return with_rate_limit(
            api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Không tìm thấy điểm dừng cần xóa.",
            ),
            600,
            rem,
            reset,
        );
    }

    let _ = sqlx::query("UPDATE trips SET updated_at = now() WHERE id = $1")
        .bind(&trip.id)
        .execute(state.pool())
        .await;

    record_trip_activity(
        state.pool(),
        &trip.id,
        &user.id,
        "stop:deleted",
        &format!("{} đã xóa một điểm dừng.", actor_label(&user)),
        json!({ "stopId": stop_id }),
    )
    .await;

    with_rate_limit(
        api_json(StatusCode::OK, json!({ "deleted": true })),
        600,
        rem,
        reset,
    )
}

async fn handle_reorder_stops(
    state: std::sync::Arc<AppState>,
    params: HashMap<String, String>,
    req: Request,
) -> Response {
    let headers = req.headers().clone();
    let method = req.method().clone();
    let (user, rem, reset) =
        match guard_authenticated(&state, "trip.stops.reorder", &headers, &method, false).await {
            Ok(v) => v,
            Err(res) => return res,
        };
    if let Err(res) = assert_verified_user(&user) {
        return with_rate_limit(res, 600, rem, reset);
    }

    let Some(trip_id) = get_param(&params, "id", "id") else {
        return with_rate_limit(validation_err("Thiếu mã chuyến đi."), 600, rem, reset);
    };

    let body = match read_json_body(req).await {
        Ok(v) => v,
        Err(res) => return with_rate_limit(res, 600, rem, reset),
    };

    let day_id = body
        .get("dayId")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let ordered_ids: Vec<String> = body
        .get("orderedStopIds")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();

    if day_id.is_empty() || ordered_ids.is_empty() {
        return with_rate_limit(
            validation_err("Danh sách điểm dừng không được rỗng."),
            600,
            rem,
            reset,
        );
    }

    let unique: HashSet<&String> = ordered_ids.iter().collect();
    if unique.len() != ordered_ids.len() {
        return with_rate_limit(
            validation_err("Danh sách điểm dừng có phần tử bị trùng."),
            600,
            rem,
            reset,
        );
    }

    let (trip, membership_role) =
        match load_trip_with_membership(state.pool(), &trip_id, &user).await {
            Ok(v) => v,
            Err(res) => return with_rate_limit(res, 600, rem, reset),
        };
    if !can_edit_trip(&user, &trip, membership_role.as_deref()) {
        return with_rate_limit(
            api_error(
                StatusCode::FORBIDDEN,
                "FORBIDDEN",
                "Bạn không có quyền thực hiện thao tác này.",
            ),
            600,
            rem,
            reset,
        );
    }

    let mut tx = match state.pool().begin().await {
        Ok(tx) => tx,
        Err(_) => {
            return with_rate_limit(
                api_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL_ERROR",
                    "Lỗi giao dịch.",
                ),
                600,
                rem,
                reset,
            );
        }
    };

    let day_stops = sqlx::query("SELECT id, version FROM stops WHERE day_id = $1 AND trip_id = $2")
        .bind(&day_id)
        .bind(&trip.id)
        .fetch_all(&mut *tx)
        .await
        .unwrap_or_default();

    let mut version_map = HashMap::new();
    for r in &day_stops {
        if let Ok(id) = r.try_get::<String, _>("id") {
            version_map.insert(id, r.try_get::<i32, _>("version").unwrap_or(1));
        }
    }

    if version_map.len() != ordered_ids.len()
        || !ordered_ids.iter().all(|id| version_map.contains_key(id))
    {
        return with_rate_limit(
            validation_err("Danh sách điểm dừng không khớp với ngày hiện tại trong chuyến đi."),
            600,
            rem,
            reset,
        );
    }

    for (idx, sid) in ordered_ids.iter().enumerate() {
        let cur_ver = version_map.get(sid).copied().unwrap_or(1);
        let _ = sqlx::query(
            "UPDATE stops SET position = $1, version = $2, updated_at = now() WHERE id = $3 AND trip_id = $4",
        )
        .bind(idx as i32)
        .bind(cur_ver + 1)
        .bind(sid)
        .bind(&trip.id)
        .execute(&mut *tx)
        .await;
    }

    let _ = sqlx::query("UPDATE trips SET updated_at = now() WHERE id = $1")
        .bind(&trip.id)
        .execute(&mut *tx)
        .await;

    if tx.commit().await.is_err() {
        return with_rate_limit(
            api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "Lỗi lưu thay đổi.",
            ),
            600,
            rem,
            reset,
        );
    }

    let updated = ordered_ids.len();
    record_trip_activity(
        state.pool(),
        &trip.id,
        &user.id,
        "stops:reordered",
        &format!("{} đã sắp xếp lại thứ tự điểm dừng.", actor_label(&user)),
        json!({ "dayId": day_id, "updated": updated }),
    )
    .await;

    with_rate_limit(
        api_json(StatusCode::OK, json!({ "updated": updated })),
        600,
        rem,
        reset,
    )
}

// ============================================================================
// 3. Versions Handlers
// ============================================================================

async fn next_version_number(tx: &mut Transaction<'_, Postgres>, trip_id: &str) -> i32 {
    let row = sqlx::query(
        "SELECT version_number FROM trip_versions WHERE trip_id = $1 ORDER BY version_number DESC LIMIT 1",
    )
    .bind(trip_id)
    .fetch_optional(&mut **tx)
    .await
    .ok()
    .flatten();
    row.and_then(|r| r.try_get::<i32, _>("version_number").ok())
        .unwrap_or(0)
        + 1
}

async fn handle_list_versions(
    state: std::sync::Arc<AppState>,
    params: HashMap<String, String>,
    req: Request,
) -> Response {
    let headers = req.headers().clone();
    let method = req.method().clone();
    let (user, rem, reset) =
        match guard_authenticated(&state, "trip.versions.list", &headers, &method, false).await {
            Ok(v) => v,
            Err(res) => return res,
        };

    let Some(trip_id) = get_param(&params, "id", "id") else {
        return with_rate_limit(validation_err("Thiếu mã chuyến đi."), 600, rem, reset);
    };

    let (_trip, _role) = match require_trip_member(state.pool(), &user, &trip_id).await {
        Ok(v) => v,
        Err(res) => return with_rate_limit(res, 600, rem, reset),
    };

    let rows = sqlx::query(
        "SELECT id, trip_id, version_number, label, proposal_id, created_by, snapshot, created_at FROM trip_versions WHERE trip_id = $1 ORDER BY version_number DESC",
    )
    .bind(&trip_id)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default();

    let creator_ids: Vec<String> = rows
        .iter()
        .filter_map(|r| r.try_get::<Option<String>, _>("created_by").ok().flatten())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();

    let mut name_map = HashMap::new();
    if !creator_ids.is_empty() {
        let u_rows = sqlx::query("SELECT id, display_name, username FROM users WHERE id = ANY($1)")
            .bind(&creator_ids)
            .fetch_all(state.pool())
            .await
            .unwrap_or_default();
        for u in u_rows {
            if let Ok(uid) = u.try_get::<String, _>("id") {
                let dname: String = u.try_get("display_name").unwrap_or_default();
                let uname: String = u.try_get("username").unwrap_or_default();
                name_map.insert(uid, if dname.is_empty() { uname } else { dname });
            }
        }
    }

    let versions: Vec<Value> = rows
        .iter()
        .map(|r| {
            let created_by: Option<String> = r.try_get("created_by").ok().flatten();
            let snap: Value = r.try_get("snapshot").unwrap_or_else(|_| json!({ "days": [] }));
            let days_arr = snap.get("days").and_then(|d| d.as_array());
            let day_count = days_arr.map(|a| a.len()).unwrap_or(0);
            let stop_count: usize = days_arr
                .map(|a| {
                    a.iter()
                        .filter_map(|d| d.get("stops").and_then(|s| s.as_array()).map(|v| v.len()))
                        .sum()
                })
                .unwrap_or(0);
            let created_at: DateTime<Utc> = r.try_get("created_at").unwrap_or_else(|_| Utc::now());

            json!({
                "id": r.try_get::<String, _>("id").unwrap_or_default(),
                "tripId": r.try_get::<String, _>("trip_id").unwrap_or_default(),
                "versionNumber": r.try_get::<i32, _>("version_number").unwrap_or(1),
                "label": r.try_get::<String, _>("label").unwrap_or_default(),
                "proposalId": r.try_get::<Option<String>, _>("proposal_id").ok().flatten(),
                "createdBy": created_by,
                "createdByDisplayName": created_by.as_deref().and_then(|id| name_map.get(id)).cloned(),
                "dayCount": day_count,
                "stopCount": stop_count,
                "createdAt": created_at.to_rfc3339(),
            })
        })
        .collect();

    with_rate_limit(
        api_json(StatusCode::OK, json!({ "versions": versions })),
        600,
        rem,
        reset,
    )
}

async fn handle_restore_version(
    state: std::sync::Arc<AppState>,
    params: HashMap<String, String>,
    req: Request,
) -> Response {
    let headers = req.headers().clone();
    let method = req.method().clone();
    let (user, rem, reset) = match guard_authenticated(
        &state,
        "trip.versions.restore",
        &headers,
        &method,
        false,
    )
    .await
    {
        Ok(v) => v,
        Err(res) => return res,
    };
    if let Err(res) = assert_verified_user(&user) {
        return with_rate_limit(res, 600, rem, reset);
    }

    let (Some(trip_id), Some(version_id)) = (
        get_param(&params, "id", "id"),
        get_param(&params, "versionId", "version_id"),
    ) else {
        return with_rate_limit(
            validation_err("Thiếu mã chuyến đi hoặc phiên bản."),
            600,
            rem,
            reset,
        );
    };

    let (trip, role) = match require_trip_member(state.pool(), &user, &trip_id).await {
        Ok(v) => v,
        Err(res) => return with_rate_limit(res, 600, rem, reset),
    };
    if !can_manage_trip(&user, &trip, Some(&role)) {
        return with_rate_limit(
            api_error(
                StatusCode::FORBIDDEN,
                "FORBIDDEN",
                "Chỉ chủ chuyến đi mới có quyền hoàn tác về phiên bản trước.",
            ),
            600,
            rem,
            reset,
        );
    }

    let ver_row = sqlx::query(
        "SELECT id, version_number, snapshot FROM trip_versions WHERE id = $1 AND trip_id = $2 LIMIT 1",
    )
    .bind(&version_id)
    .bind(&trip_id)
    .fetch_optional(state.pool())
    .await
    .ok()
    .flatten();

    let Some(target_ver) = ver_row else {
        return with_rate_limit(
            api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Không tìm thấy phiên bản lịch trình.",
            ),
            600,
            rem,
            reset,
        );
    };

    let target_ver_num: i32 = target_ver.try_get("version_number").unwrap_or(1);
    let restore_snap: Value = target_ver
        .try_get("snapshot")
        .unwrap_or_else(|_| json!({ "days": [] }));

    let current_detail = match load_trip_detail_json(state.pool(), &trip, Some(&role)).await {
        Ok(d) => d,
        Err(res) => return with_rate_limit(res, 600, rem, reset),
    };
    let backup_snap = build_trip_version_snapshot(&current_detail);

    let mut tx = match state.pool().begin().await {
        Ok(tx) => tx,
        Err(_) => {
            return with_rate_limit(
                api_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL_ERROR",
                    "Lỗi giao dịch.",
                ),
                600,
                rem,
                reset,
            );
        }
    };

    let backup_ver_num = next_version_number(&mut tx, &trip_id).await;
    let backup_label = format!("Sao lưu trước khi hoàn tác về phiên bản v{target_ver_num}");
    let _ = sqlx::query(
        r#"
        INSERT INTO trip_versions (id, trip_id, version_number, label, proposal_id, created_by, snapshot, created_at)
        VALUES ($1, $2, $3, $4, NULL, $5, $6, now())
        "#,
    )
    .bind(Uuid::new_v4().to_string())
    .bind(&trip_id)
    .bind(backup_ver_num)
    .bind(&backup_label)
    .bind(&user.id)
    .bind(&backup_snap)
    .execute(&mut *tx)
    .await;

    let mut ref_place_ids = HashSet::new();
    if let Some(days_arr) = restore_snap.get("days").and_then(|d| d.as_array()) {
        for d in days_arr {
            if let Some(stops_arr) = d.get("stops").and_then(|s| s.as_array()) {
                for s in stops_arr {
                    if let Some(pid) = s.get("placeId").and_then(|v| v.as_str()) {
                        ref_place_ids.insert(pid.to_string());
                    }
                }
            }
        }
    }
    let mut existing_place_ids = HashSet::new();
    if !ref_place_ids.is_empty() {
        let ids_vec: Vec<String> = ref_place_ids.into_iter().collect();
        let rows = sqlx::query("SELECT id FROM places WHERE id = ANY($1)")
            .bind(&ids_vec)
            .fetch_all(&mut *tx)
            .await
            .unwrap_or_default();
        for r in rows {
            if let Ok(pid) = r.try_get::<String, _>("id") {
                existing_place_ids.insert(pid);
            }
        }
    }

    let _ = sqlx::query("DELETE FROM stops WHERE trip_id = $1")
        .bind(&trip_id)
        .execute(&mut *tx)
        .await;
    let _ = sqlx::query("DELETE FROM days WHERE trip_id = $1")
        .bind(&trip_id)
        .execute(&mut *tx)
        .await;

    if let Some(days_arr) = restore_snap.get("days").and_then(|d| d.as_array()) {
        for (d_idx, d) in days_arr.iter().enumerate() {
            let did = d
                .get("id")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| Uuid::new_v4().to_string());
            let dlabel = d.get("label").and_then(|v| v.as_str()).unwrap_or("Ngày");
            let dtitle = d.get("title").and_then(|v| v.as_str()).unwrap_or("");
            let ddate = d.get("date").and_then(|v| v.as_str());
            let _ = sqlx::query(
                "INSERT INTO days (id, trip_id, position, label, title, date, created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $6, now(), now())",
            )
            .bind(&did)
            .bind(&trip_id)
            .bind(d_idx as i32)
            .bind(dlabel)
            .bind(dtitle)
            .bind(ddate)
            .execute(&mut *tx)
            .await;

            if let Some(stops_arr) = d.get("stops").and_then(|s| s.as_array()) {
                for (s_idx, s) in stops_arr.iter().enumerate() {
                    let sid = s
                        .get("id")
                        .and_then(|v| v.as_str())
                        .map(|x| x.to_string())
                        .unwrap_or_else(|| Uuid::new_v4().to_string());
                    let pid = s
                        .get("placeId")
                        .and_then(|v| v.as_str())
                        .filter(|p| existing_place_ids.contains(*p));
                    let _ = sqlx::query(
                        r#"
                        INSERT INTO stops (
                            id, trip_id, day_id, position, place_id, custom_name, category,
                            start_time, duration_min, note, cost, status, version, created_at, updated_at
                        )
                        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, 1, now(), now())
                        "#,
                    )
                    .bind(&sid)
                    .bind(&trip_id)
                    .bind(&did)
                    .bind(s_idx as i32)
                    .bind(pid)
                    .bind(s.get("customName").and_then(|v| v.as_str()))
                    .bind(s.get("category").and_then(|v| v.as_str()))
                    .bind(s.get("startTime").and_then(|v| v.as_str()).unwrap_or("09:00"))
                    .bind(s.get("durationMin").and_then(|v| v.as_i64()).unwrap_or(60) as i32)
                    .bind(s.get("note").and_then(|v| v.as_str()))
                    .bind(s.get("cost").and_then(|v| v.as_i64()).map(|n| n as i32))
                    .bind(s.get("status").and_then(|v| v.as_str()).unwrap_or("todo"))
                    .execute(&mut *tx)
                    .await;
                }
            }
        }
    }

    let snap_name = restore_snap
        .get("tripName")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(&trip.name);
    let snap_start_date = restore_snap.get("startDate").and_then(|v| v.as_str());
    let snap_departure = restore_snap.get("departure").and_then(|v| v.as_str());
    let snap_budget = restore_snap
        .get("budget")
        .and_then(|v| v.as_i64())
        .map(|n| n as i32);

    let _ = sqlx::query(
        "UPDATE trips SET name = $1, start_date = $2, departure = $3, budget = $4, updated_at = now() WHERE id = $5",
    )
    .bind(snap_name)
    .bind(snap_start_date)
    .bind(snap_departure)
    .bind(snap_budget)
    .bind(&trip_id)
    .execute(&mut *tx)
    .await;

    if tx.commit().await.is_err() {
        return with_rate_limit(
            api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "Lỗi hoàn tác.",
            ),
            600,
            rem,
            reset,
        );
    }

    record_trip_activity(
        state.pool(),
        &trip_id,
        &user.id,
        "version:restored",
        &format!(
            "{} đã hoàn tác lịch trình về phiên bản v{}.",
            actor_label(&user),
            target_ver_num
        ),
        json!({
            "restoredVersionId": version_id,
            "restoredVersionNumber": target_ver_num,
            "backupVersionNumber": backup_ver_num,
        }),
    )
    .await;

    let (updated_trip, _) = match load_trip_with_membership(state.pool(), &trip_id, &user).await {
        Ok(v) => v,
        Err(res) => return with_rate_limit(res, 600, rem, reset),
    };
    let detail = match load_trip_detail_json(state.pool(), &updated_trip, Some(&role)).await {
        Ok(d) => d,
        Err(res) => return with_rate_limit(res, 600, rem, reset),
    };

    with_rate_limit(
        api_json(
            StatusCode::OK,
            json!({
                "trip": detail,
                "restoredFromVersionNumber": target_ver_num,
                "backupVersionNumber": backup_ver_num,
            }),
        ),
        600,
        rem,
        reset,
    )
}

fn build_trip_version_snapshot(detail: &Value) -> Value {
    let days_arr = detail
        .get("days")
        .and_then(|d| d.as_array())
        .cloned()
        .unwrap_or_default();
    let snap_days: Vec<Value> = days_arr
        .into_iter()
        .map(|d| {
            let stops_arr = d
                .get("stops")
                .and_then(|s| s.as_array())
                .cloned()
                .unwrap_or_default();
            json!({
                "id": d.get("id").cloned().unwrap_or(Value::Null),
                "position": d.get("position").cloned().unwrap_or(json!(0)),
                "label": d.get("label").cloned().unwrap_or(json!("")),
                "title": d.get("title").cloned().unwrap_or(json!("")),
                "date": d.get("date").cloned().unwrap_or(Value::Null),
                "stops": stops_arr,
            })
        })
        .collect();

    json!({
        "tripName": detail.get("name").cloned().unwrap_or(json!("")),
        "startDate": detail.get("startDate").cloned().unwrap_or(Value::Null),
        "departure": detail.get("departure").cloned().unwrap_or(Value::Null),
        "budget": detail.get("budget").cloned().unwrap_or(Value::Null),
        "days": snap_days,
    })
}

// ============================================================================
// 4. Proposals Handlers
// ============================================================================

fn proposal_kind_label_lower(kind: &str) -> &'static str {
    match kind {
        "add" => "thêm điểm dừng",
        "replace" => "thay thế điểm dừng",
        "remove" => "xóa điểm dừng",
        "reschedule" => "dời giờ / thời lượng",
        _ => "thay đổi",
    }
}

fn proposal_kind_label(kind: &str) -> &'static str {
    match kind {
        "add" => "Thêm điểm dừng",
        "replace" => "Thay thế điểm dừng",
        "remove" => "Xóa điểm dừng",
        "reschedule" => "Dời giờ / thời lượng",
        _ => "Thay đổi",
    }
}

async fn hydrate_proposals(
    pool: &PgPool,
    rows: &[sqlx::postgres::PgRow],
    viewer_user_id: &str,
) -> Vec<Value> {
    if rows.is_empty() {
        return Vec::new();
    }

    let proposal_ids: Vec<String> = rows
        .iter()
        .filter_map(|r| r.try_get::<String, _>("id").ok())
        .collect();

    let mut user_ids = HashSet::new();
    for r in rows {
        if let Ok(aid) = r.try_get::<String, _>("author_id") {
            user_ids.insert(aid);
        }
        if let Some(did) = r.try_get::<Option<String>, _>("decided_by").ok().flatten() {
            user_ids.insert(did);
        }
    }
    let user_ids_vec: Vec<String> = user_ids.into_iter().collect();

    let vote_rows = sqlx::query(
        "SELECT proposal_id, user_id, vote FROM proposal_votes WHERE proposal_id = ANY($1)",
    )
    .bind(&proposal_ids)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let mut name_map = HashMap::new();
    if !user_ids_vec.is_empty() {
        let u_rows = sqlx::query("SELECT id, display_name, username FROM users WHERE id = ANY($1)")
            .bind(&user_ids_vec)
            .fetch_all(pool)
            .await
            .unwrap_or_default();
        for u in u_rows {
            if let Ok(uid) = u.try_get::<String, _>("id") {
                let dname: String = u.try_get("display_name").unwrap_or_default();
                let uname: String = u.try_get("username").unwrap_or_default();
                name_map.insert(uid, if dname.is_empty() { uname } else { dname });
            }
        }
    }

    let mut votes_map: HashMap<String, (i64, i64, Option<String>)> = HashMap::new();
    for pid in &proposal_ids {
        votes_map.insert(pid.clone(), (0, 0, None));
    }
    for v in vote_rows {
        let pid: String = v.try_get("proposal_id").unwrap_or_default();
        let uid: String = v.try_get("user_id").unwrap_or_default();
        let vote: String = v.try_get("vote").unwrap_or_default();
        if let Some(entry) = votes_map.get_mut(&pid) {
            if vote == "up" {
                entry.0 += 1;
            } else if vote == "down" {
                entry.1 += 1;
            }
            if uid == viewer_user_id {
                entry.2 = Some(vote);
            }
        }
    }

    rows.iter()
        .map(|r| {
            let pid: String = r.try_get("id").unwrap_or_default();
            let author_id: String = r.try_get("author_id").unwrap_or_default();
            let decided_by: Option<String> = r.try_get("decided_by").ok().flatten();
            let decided_at: Option<DateTime<Utc>> = r.try_get("decided_at").ok().flatten();
            let created_at: DateTime<Utc> = r.try_get("created_at").unwrap_or_else(|_| Utc::now());
            let updated_at: DateTime<Utc> = r.try_get("updated_at").unwrap_or_else(|_| Utc::now());
            let (up_count, down_count, my_vote) =
                votes_map.get(&pid).cloned().unwrap_or((0, 0, None));

            json!({
                "id": pid,
                "tripId": r.try_get::<String, _>("trip_id").unwrap_or_default(),
                "authorId": author_id,
                "authorDisplayName": name_map.get(&author_id).cloned().unwrap_or_else(|| "Thành viên".to_string()),
                "kind": r.try_get::<String, _>("kind").unwrap_or_default(),
                "reason": r.try_get::<String, _>("reason").unwrap_or_default(),
                "payload": r.try_get::<Value, _>("payload").unwrap_or_else(|_| json!({})),
                "status": r.try_get::<String, _>("status").unwrap_or_else(|_| "pending".to_string()),
                "decidedBy": decided_by,
                "decidedByDisplayName": decided_by.as_deref().map(|id| name_map.get(id).cloned().unwrap_or_else(|| "Chủ chuyến đi".to_string())),
                "decidedAt": decided_at.map(|d| d.to_rfc3339()),
                "votes": {
                    "upCount": up_count,
                    "downCount": down_count,
                    "myVote": my_vote,
                },
                "createdAt": created_at.to_rfc3339(),
                "updatedAt": updated_at.to_rfc3339(),
            })
        })
        .collect()
}

async fn handle_list_proposals(
    state: std::sync::Arc<AppState>,
    params: HashMap<String, String>,
    req: Request,
) -> Response {
    let headers = req.headers().clone();
    let method = req.method().clone();
    let (user, rem, reset) =
        match guard_authenticated(&state, "trip.proposals.list", &headers, &method, false).await {
            Ok(v) => v,
            Err(res) => return res,
        };

    let Some(trip_id) = get_param(&params, "id", "id") else {
        return with_rate_limit(validation_err("Thiếu mã chuyến đi."), 600, rem, reset);
    };

    if let Err(res) = require_trip_member(state.pool(), &user, &trip_id).await {
        return with_rate_limit(res, 600, rem, reset);
    }

    let rows =
        sqlx::query("SELECT * FROM change_proposals WHERE trip_id = $1 ORDER BY created_at DESC")
            .bind(&trip_id)
            .fetch_all(state.pool())
            .await
            .unwrap_or_default();

    let proposals = hydrate_proposals(state.pool(), &rows, &user.id).await;
    with_rate_limit(
        api_json(StatusCode::OK, json!({ "proposals": proposals })),
        600,
        rem,
        reset,
    )
}

async fn handle_create_proposal(
    state: std::sync::Arc<AppState>,
    params: HashMap<String, String>,
    req: Request,
) -> Response {
    let headers = req.headers().clone();
    let method = req.method().clone();
    let (user, rem, reset) = match guard_authenticated(
        &state,
        "trip.proposals.create",
        &headers,
        &method,
        false,
    )
    .await
    {
        Ok(v) => v,
        Err(res) => return res,
    };
    if let Err(res) = assert_verified_user(&user) {
        return with_rate_limit(res, 600, rem, reset);
    }

    let Some(trip_id) = get_param(&params, "id", "id") else {
        return with_rate_limit(validation_err("Thiếu mã chuyến đi."), 600, rem, reset);
    };

    let (_trip, _role) = match require_trip_member(state.pool(), &user, &trip_id).await {
        Ok(v) => v,
        Err(res) => return with_rate_limit(res, 600, rem, reset),
    };

    let body = match read_json_body(req).await {
        Ok(v) => v,
        Err(res) => return with_rate_limit(res, 600, rem, reset),
    };

    let kind = body
        .get("kind")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    if !VALID_PROPOSAL_KINDS.contains(&kind) {
        return with_rate_limit(
            validation_err("Loại đề xuất không hợp lệ."),
            600,
            rem,
            reset,
        );
    }
    let reason = body
        .get("reason")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    if reason.chars().count() < 3 {
        return with_rate_limit(
            validation_err("Vui lòng nhập lý do ngắn gọn (ít nhất 3 ký tự)."),
            600,
            rem,
            reset,
        );
    }
    if reason.chars().count() > 600 {
        return with_rate_limit(validation_err("Lý do tối đa 600 ký tự."), 600, rem, reset);
    }
    let Some(payload) = body.get("payload").filter(|v| v.is_object()) else {
        return with_rate_limit(validation_err("Thiếu nội dung đề xuất."), 600, rem, reset);
    };

    let p_day_id = payload
        .get("dayId")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty());
    let p_target_stop_id = payload
        .get("targetStopId")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty());
    let p_place_id = payload
        .get("placeId")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty());
    let p_custom_name = payload
        .get("customName")
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());
    let p_start_time = payload.get("startTime").and_then(|v| v.as_str());
    let p_duration_min = payload.get("durationMin").and_then(|v| v.as_i64());

    if let Some(st) = p_start_time
        && !is_valid_hhmm(st)
    {
        return with_rate_limit(
            validation_err("Giờ bắt đầu phải theo định dạng HH:mm (00:00–23:59)."),
            600,
            rem,
            reset,
        );
    }
    if let Some(dur) = p_duration_min
        && !(5..=1440).contains(&dur)
    {
        return with_rate_limit(
            validation_err("Thời lượng tối thiểu 5 phút."),
            600,
            rem,
            reset,
        );
    }

    match kind {
        "add" => {
            if p_day_id.is_none() {
                return with_rate_limit(
                    validation_err("Vui lòng chọn ngày muốn thêm điểm dừng."),
                    600,
                    rem,
                    reset,
                );
            }
            if p_place_id.is_none() && p_custom_name.is_none() {
                return with_rate_limit(
                    validation_err("Vui lòng chọn một địa điểm hoặc nhập tên điểm dừng."),
                    600,
                    rem,
                    reset,
                );
            }
            if p_start_time.is_none() {
                return with_rate_limit(
                    validation_err("Vui lòng chọn giờ bắt đầu cho điểm dừng mới."),
                    600,
                    rem,
                    reset,
                );
            }
        }
        "replace" => {
            if p_target_stop_id.is_none() {
                return with_rate_limit(
                    validation_err("Vui lòng chọn điểm dừng cần thay thế."),
                    600,
                    rem,
                    reset,
                );
            }
            if p_place_id.is_none() && p_custom_name.is_none() {
                return with_rate_limit(
                    validation_err("Vui lòng chọn địa điểm thay thế hoặc nhập tên mới."),
                    600,
                    rem,
                    reset,
                );
            }
        }
        "remove" => {
            if p_target_stop_id.is_none() {
                return with_rate_limit(
                    validation_err("Vui lòng chọn điểm dừng đề xuất xóa."),
                    600,
                    rem,
                    reset,
                );
            }
        }
        "reschedule" => {
            if p_target_stop_id.is_none() {
                return with_rate_limit(
                    validation_err("Vui lòng chọn điểm dừng cần dời giờ."),
                    600,
                    rem,
                    reset,
                );
            }
            if p_start_time.is_none() && p_duration_min.is_none() && p_day_id.is_none() {
                return with_rate_limit(
                    validation_err("Vui lòng nhập giờ mới, thời lượng mới hoặc ngày mới."),
                    600,
                    rem,
                    reset,
                );
            }
        }
        _ => {}
    }

    if let Some(did) = p_day_id
        && sqlx::query("SELECT id FROM days WHERE id = $1 AND trip_id = $2 LIMIT 1")
            .bind(did)
            .bind(&trip_id)
            .fetch_optional(state.pool())
            .await
            .ok()
            .flatten()
            .is_none()
    {
        return with_rate_limit(
            api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Không tìm thấy ngày trong chuyến đi này.",
            ),
            600,
            rem,
            reset,
        );
    }

    if let Some(sid) = p_target_stop_id
        && sqlx::query("SELECT id FROM stops WHERE id = $1 AND trip_id = $2 LIMIT 1")
            .bind(sid)
            .bind(&trip_id)
            .fetch_optional(state.pool())
            .await
            .ok()
            .flatten()
            .is_none()
    {
        return with_rate_limit(
            api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Không tìm thấy điểm dừng trong chuyến đi này.",
            ),
            600,
            rem,
            reset,
        );
    }

    if let Some(pid) = p_place_id {
        let p = sqlx::query("SELECT scope, owner_id FROM places WHERE id = $1 LIMIT 1")
            .bind(pid)
            .fetch_optional(state.pool())
            .await
            .ok()
            .flatten();
        let ok = p
            .map(|r| {
                let sc: String = r.try_get("scope").unwrap_or_default();
                let ow: Option<String> = r.try_get("owner_id").ok().flatten();
                can_view_place(&user, &sc, ow.as_deref())
            })
            .unwrap_or(false);
        if !ok {
            return with_rate_limit(
                api_error(
                    StatusCode::NOT_FOUND,
                    "NOT_FOUND",
                    "Không tìm thấy địa điểm hợp lệ trong thư viện.",
                ),
                600,
                rem,
                reset,
            );
        }
    }

    let prop_id = Uuid::new_v4().to_string();
    let created_row = sqlx::query(
        r#"
        INSERT INTO change_proposals (id, trip_id, author_id, kind, reason, payload, status, created_at, updated_at)
        VALUES ($1, $2, $3, $4, $5, $6, 'pending', now(), now())
        RETURNING *
        "#,
    )
    .bind(&prop_id)
    .bind(&trip_id)
    .bind(&user.id)
    .bind(kind)
    .bind(&reason)
    .bind(payload)
    .fetch_one(state.pool())
    .await;

    let Ok(row) = created_row else {
        return with_rate_limit(
            api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "Không thể tạo đề xuất.",
            ),
            600,
            rem,
            reset,
        );
    };

    record_trip_activity(
        state.pool(),
        &trip_id,
        &user.id,
        "proposal:created",
        &format!(
            "{} đề xuất {}: “{}”.",
            actor_label(&user),
            proposal_kind_label_lower(kind),
            reason
        ),
        json!({ "proposalId": prop_id, "kind": kind }),
    )
    .await;

    let hydrated = hydrate_proposals(state.pool(), &[row], &user.id).await;
    with_rate_limit(
        api_json(
            StatusCode::CREATED,
            json!({ "proposal": hydrated.into_iter().next().unwrap_or(Value::Null) }),
        ),
        600,
        rem,
        reset,
    )
}

async fn handle_get_suggestions(
    state: std::sync::Arc<AppState>,
    params: HashMap<String, String>,
    req: Request,
) -> Response {
    let headers = req.headers().clone();
    let method = req.method().clone();
    let (user, rem, reset) = match guard_authenticated(
        &state,
        "trip.proposals.suggestions",
        &headers,
        &method,
        false,
    )
    .await
    {
        Ok(v) => v,
        Err(res) => return res,
    };

    let Some(trip_id) = get_param(&params, "id", "id") else {
        return with_rate_limit(validation_err("Thiếu mã chuyến đi."), 600, rem, reset);
    };

    let (trip, role) = match require_trip_member(state.pool(), &user, &trip_id).await {
        Ok(v) => v,
        Err(res) => return with_rate_limit(res, 600, rem, reset),
    };

    let query_str = req.uri().query().unwrap_or("");
    let q_params: HashMap<String, String> = url::form_urlencoded::parse(query_str.as_bytes())
        .into_owned()
        .collect();

    let stop_id = q_params.get("stopId").cloned().filter(|s| !s.is_empty());
    let region_id_opt = q_params.get("regionId").cloned().filter(|s| !s.is_empty());
    let area_opt = q_params
        .get("area")
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty());
    let cat_opt = q_params
        .get("category")
        .filter(|s| VALID_PLACE_CATEGORIES.contains(&s.as_str()))
        .cloned();
    let limit = q_params
        .get("limit")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(6)
        .clamp(1, 20);

    let detail = match load_trip_detail_json(state.pool(), &trip, Some(&role)).await {
        Ok(d) => d,
        Err(res) => return with_rate_limit(res, 600, rem, reset),
    };

    let mut existing_place_ids = HashSet::new();
    let mut trip_region_ids = HashSet::new();
    let mut target_stop: Option<Value> = None;

    if let Some(days_arr) = detail.get("days").and_then(|d| d.as_array()) {
        for d in days_arr {
            if let Some(stops_arr) = d.get("stops").and_then(|s| s.as_array()) {
                for s in stops_arr {
                    if let Some(pid) = s.get("placeId").and_then(|v| v.as_str()) {
                        existing_place_ids.insert(pid.to_string());
                    }
                    if let Some(rid) = s
                        .get("place")
                        .and_then(|p| p.get("regionId"))
                        .and_then(|v| v.as_str())
                    {
                        trip_region_ids.insert(rid.to_string());
                    }
                    if let Some(ref sid) = stop_id
                        && s.get("id").and_then(|v| v.as_str()) == Some(sid.as_str())
                    {
                        target_stop = Some(s.clone());
                    }
                }
            }
        }
    }

    let candidate_rows = sqlx::query(
        "SELECT * FROM places WHERE is_active = true AND (scope = 'system' OR scope = 'public' OR owner_id = $1)",
    )
    .bind(&user.id)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default();

    let target_region_id = region_id_opt.or_else(|| {
        target_stop
            .as_ref()
            .and_then(|s| s.get("place"))
            .and_then(|p| p.get("regionId"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
    });
    let target_area = area_opt.unwrap_or_else(|| {
        target_stop
            .as_ref()
            .and_then(|s| s.get("place"))
            .and_then(|p| p.get("area"))
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_lowercase())
            .unwrap_or_default()
    });
    let target_category = cat_opt.or_else(|| {
        target_stop
            .as_ref()
            .and_then(|s| s.get("place"))
            .and_then(|p| p.get("category"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
    });
    let target_duration = target_stop
        .as_ref()
        .and_then(|s| s.get("durationMin"))
        .and_then(|v| v.as_i64())
        .map(|n| n as i32);

    let mut scored: Vec<(i32, String, Value)> = Vec::new();
    for row in candidate_rows {
        let dto = place_row_to_dto(&row);
        let pid = dto
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        if existing_place_ids.contains(&pid) {
            continue;
        }
        let c_region = dto
            .get("regionId")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let c_area = dto.get("area").and_then(|v| v.as_str()).unwrap_or_default();
        let c_cat = dto
            .get("category")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let c_dur = dto
            .get("durationMin")
            .and_then(|v| v.as_i64())
            .unwrap_or(60) as i32;
        let c_hot = dto.get("hot").and_then(|v| v.as_bool()).unwrap_or(false);
        let c_scope = dto
            .get("scope")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let c_name = dto
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();

        let mut score = 0;
        let mut reasons = Vec::new();

        if let Some(ref tr) = target_region_id {
            if c_region == tr {
                score += 40;
                reasons.push("Cùng khu vực/tỉnh".to_string());
            }
        } else if trip_region_ids.contains(c_region) {
            score += 30;
            reasons.push("Thuộc tỉnh trong chuyến đi".to_string());
        }

        if !target_area.is_empty() && c_area.trim().to_lowercase() == target_area {
            score += 25;
            reasons.push(format!("Cùng khu {}", c_area));
        }
        if let Some(ref tc) = target_category
            && c_cat == tc
        {
            score += 35;
            reasons.push("Cùng loại hình".to_string());
        }
        if let Some(td) = target_duration {
            let diff = (c_dur - td).abs();
            if diff <= 30 {
                score += 15;
                reasons.push(format!("Thời lượng hợp lý ({} phút)", c_dur));
            } else if diff <= 60 {
                score += 7;
            }
        }
        if c_hot {
            score += 8;
            reasons.push("Điểm nổi bật".to_string());
        }
        if c_scope == "public" {
            score += 4;
            reasons.push("Địa điểm cộng đồng".to_string());
        }
        if reasons.is_empty() {
            reasons.push(format!("Gợi ý tại {}", c_area));
        }

        scored.push((
            score,
            c_name,
            json!({
                "place": dto,
                "score": score,
                "reasonsVi": reasons,
                "source": "rule-based",
            }),
        ));
    }

    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let suggestions: Vec<Value> = scored.into_iter().take(limit).map(|(_, _, v)| v).collect();

    with_rate_limit(
        api_json(StatusCode::OK, json!({ "suggestions": suggestions })),
        600,
        rem,
        reset,
    )
}

async fn handle_vote_proposal(
    state: std::sync::Arc<AppState>,
    params: HashMap<String, String>,
    req: Request,
) -> Response {
    let headers = req.headers().clone();
    let method = req.method().clone();
    let (user, rem, reset) =
        match guard_authenticated(&state, "trip.proposals.vote", &headers, &method, false).await {
            Ok(v) => v,
            Err(res) => return res,
        };
    if let Err(res) = assert_verified_user(&user) {
        return with_rate_limit(res, 600, rem, reset);
    }

    let (Some(trip_id), Some(proposal_id)) = (
        get_param(&params, "id", "id"),
        get_param(&params, "proposalId", "proposal_id"),
    ) else {
        return with_rate_limit(
            validation_err("Thiếu mã chuyến đi hoặc đề xuất."),
            600,
            rem,
            reset,
        );
    };

    if let Err(res) = require_trip_member(state.pool(), &user, &trip_id).await {
        return with_rate_limit(res, 600, rem, reset);
    }

    let body = match read_json_body(req).await {
        Ok(v) => v,
        Err(res) => return with_rate_limit(res, 600, rem, reset),
    };
    let vote = body
        .get("vote")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    if vote != "up" && vote != "down" {
        return with_rate_limit(
            validation_err("Giá trị bình chọn không hợp lệ."),
            600,
            rem,
            reset,
        );
    }

    let prop_row =
        sqlx::query("SELECT * FROM change_proposals WHERE id = $1 AND trip_id = $2 LIMIT 1")
            .bind(&proposal_id)
            .bind(&trip_id)
            .fetch_optional(state.pool())
            .await
            .ok()
            .flatten();

    let Some(proposal) = prop_row else {
        return with_rate_limit(
            api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Không tìm thấy đề xuất.",
            ),
            600,
            rem,
            reset,
        );
    };
    let status: String = proposal.try_get("status").unwrap_or_default();
    if status != "pending" {
        return with_rate_limit(
            api_error(
                StatusCode::CONFLICT,
                "CONFLICT",
                "Đề xuất này đã đóng và không thể bình chọn thêm.",
            ),
            600,
            rem,
            reset,
        );
    }

    let _ = sqlx::query(
        r#"
        INSERT INTO proposal_votes (id, proposal_id, user_id, vote, created_at, updated_at)
        VALUES ($1, $2, $3, $4, now(), now())
        ON CONFLICT (proposal_id, user_id)
        DO UPDATE SET vote = EXCLUDED.vote, updated_at = now()
        "#,
    )
    .bind(Uuid::new_v4().to_string())
    .bind(&proposal_id)
    .bind(&user.id)
    .bind(vote)
    .execute(state.pool())
    .await;

    let hydrated = hydrate_proposals(state.pool(), &[proposal], &user.id).await;
    with_rate_limit(
        api_json(
            StatusCode::OK,
            json!({ "proposal": hydrated.into_iter().next().unwrap_or(Value::Null) }),
        ),
        600,
        rem,
        reset,
    )
}

async fn handle_decide_proposal(
    state: std::sync::Arc<AppState>,
    params: HashMap<String, String>,
    req: Request,
) -> Response {
    let headers = req.headers().clone();
    let method = req.method().clone();
    let (user, rem, reset) = match guard_authenticated(
        &state,
        "trip.proposals.decide",
        &headers,
        &method,
        false,
    )
    .await
    {
        Ok(v) => v,
        Err(res) => return res,
    };
    if let Err(res) = assert_verified_user(&user) {
        return with_rate_limit(res, 600, rem, reset);
    }

    let (Some(trip_id), Some(proposal_id)) = (
        get_param(&params, "id", "id"),
        get_param(&params, "proposalId", "proposal_id"),
    ) else {
        return with_rate_limit(
            validation_err("Thiếu mã chuyến đi hoặc đề xuất."),
            600,
            rem,
            reset,
        );
    };

    let (trip, role) = match require_trip_member(state.pool(), &user, &trip_id).await {
        Ok(v) => v,
        Err(res) => return with_rate_limit(res, 600, rem, reset),
    };

    let body = match read_json_body(req).await {
        Ok(v) => v,
        Err(res) => return with_rate_limit(res, 600, rem, reset),
    };
    let decision = body
        .get("decision")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    if !matches!(decision, "approve" | "reject" | "withdraw") {
        return with_rate_limit(validation_err("Quyết định không hợp lệ."), 600, rem, reset);
    }

    let prop_row =
        sqlx::query("SELECT * FROM change_proposals WHERE id = $1 AND trip_id = $2 LIMIT 1")
            .bind(&proposal_id)
            .bind(&trip_id)
            .fetch_optional(state.pool())
            .await
            .ok()
            .flatten();

    let Some(proposal) = prop_row else {
        return with_rate_limit(
            api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Không tìm thấy đề xuất.",
            ),
            600,
            rem,
            reset,
        );
    };

    let status: String = proposal.try_get("status").unwrap_or_default();
    if status != "pending" {
        return with_rate_limit(
            api_error(
                StatusCode::CONFLICT,
                "CONFLICT",
                "Đề xuất này đã được xử lý trước đó.",
            ),
            600,
            rem,
            reset,
        );
    }

    let is_owner = can_manage_trip(&user, &trip, Some(&role));
    let author_id: String = proposal.try_get("author_id").unwrap_or_default();
    let kind: String = proposal.try_get("kind").unwrap_or_default();
    let reason: String = proposal.try_get("reason").unwrap_or_default();
    let p: Value = proposal.try_get("payload").unwrap_or_else(|_| json!({}));

    if decision == "withdraw" {
        if author_id != user.id && !is_owner {
            return with_rate_limit(
                api_error(
                    StatusCode::FORBIDDEN,
                    "FORBIDDEN",
                    "Chỉ người tạo đề xuất hoặc chủ chuyến đi mới có thể rút lại đề xuất.",
                ),
                600,
                rem,
                reset,
            );
        }
        let updated = sqlx::query(
            "UPDATE change_proposals SET status = 'withdrawn', decided_by = $1, decided_at = now(), updated_at = now() WHERE id = $2 RETURNING *",
        )
        .bind(&user.id)
        .bind(&proposal_id)
        .fetch_one(state.pool())
        .await;
        let Ok(u_row) = updated else {
            return with_rate_limit(
                api_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL_ERROR",
                    "Lỗi cập nhật.",
                ),
                600,
                rem,
                reset,
            );
        };
        record_trip_activity(
            state.pool(),
            &trip_id,
            &user.id,
            "proposal:withdrawn",
            &format!("{} đã rút lại đề xuất đổi lịch.", actor_label(&user)),
            json!({ "proposalId": proposal_id }),
        )
        .await;
        let hydrated = hydrate_proposals(state.pool(), &[u_row], &user.id).await;
        let detail = load_trip_detail_json(state.pool(), &trip, Some(&role))
            .await
            .unwrap_or(Value::Null);
        return with_rate_limit(
            api_json(
                StatusCode::OK,
                json!({
                    "proposal": hydrated.into_iter().next().unwrap_or(Value::Null),
                    "version": Value::Null,
                    "trip": detail,
                }),
            ),
            600,
            rem,
            reset,
        );
    }

    if !is_owner {
        return with_rate_limit(
            api_error(
                StatusCode::FORBIDDEN,
                "FORBIDDEN",
                "Chỉ chủ chuyến đi mới có quyền chấp nhận hoặc từ chối đề xuất đổi lịch.",
            ),
            600,
            rem,
            reset,
        );
    }

    if decision == "reject" {
        let updated = sqlx::query(
            "UPDATE change_proposals SET status = 'rejected', decided_by = $1, decided_at = now(), updated_at = now() WHERE id = $2 RETURNING *",
        )
        .bind(&user.id)
        .bind(&proposal_id)
        .fetch_one(state.pool())
        .await;
        let Ok(u_row) = updated else {
            return with_rate_limit(
                api_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL_ERROR",
                    "Lỗi cập nhật.",
                ),
                600,
                rem,
                reset,
            );
        };
        record_trip_activity(
            state.pool(),
            &trip_id,
            &user.id,
            "proposal:rejected",
            &format!("{} đã từ chối đề xuất: “{}”.", actor_label(&user), reason),
            json!({ "proposalId": proposal_id }),
        )
        .await;
        let hydrated = hydrate_proposals(state.pool(), &[u_row], &user.id).await;
        let detail = load_trip_detail_json(state.pool(), &trip, Some(&role))
            .await
            .unwrap_or(Value::Null);
        return with_rate_limit(
            api_json(
                StatusCode::OK,
                json!({
                    "proposal": hydrated.into_iter().next().unwrap_or(Value::Null),
                    "version": Value::Null,
                    "trip": detail,
                }),
            ),
            600,
            rem,
            reset,
        );
    }

    // APPROVE
    let pre_detail = match load_trip_detail_json(state.pool(), &trip, Some(&role)).await {
        Ok(d) => d,
        Err(res) => return with_rate_limit(res, 600, rem, reset),
    };
    let snapshot = build_trip_version_snapshot(&pre_detail);
    let snap_days = snapshot.get("days").and_then(|d| d.as_array());
    let day_count = snap_days.map(|a| a.len()).unwrap_or(0);
    let stop_count: usize = snap_days
        .map(|a| {
            a.iter()
                .filter_map(|d| d.get("stops").and_then(|s| s.as_array()).map(|v| v.len()))
                .sum()
        })
        .unwrap_or(0);

    let mut tx = match state.pool().begin().await {
        Ok(tx) => tx,
        Err(_) => {
            return with_rate_limit(
                api_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL_ERROR",
                    "Lỗi giao dịch.",
                ),
                600,
                rem,
                reset,
            );
        }
    };

    let version_number = next_version_number(&mut tx, &trip_id).await;
    let version_id = Uuid::new_v4().to_string();
    let short_reason: String = reason.chars().take(80).collect();
    let version_label = format!(
        "Trước khi duyệt: {} ({})",
        proposal_kind_label(&kind),
        short_reason
    );

    let _ = sqlx::query(
        r#"
        INSERT INTO trip_versions (id, trip_id, version_number, label, proposal_id, created_by, snapshot, created_at)
        VALUES ($1, $2, $3, $4, $5, $6, $7, now())
        "#,
    )
    .bind(&version_id)
    .bind(&trip_id)
    .bind(version_number)
    .bind(&version_label)
    .bind(&proposal_id)
    .bind(&user.id)
    .bind(&snapshot)
    .execute(&mut *tx)
    .await;

    let p_day_id = p.get("dayId").and_then(|v| v.as_str());
    let p_target_stop_id = p.get("targetStopId").and_then(|v| v.as_str());
    let p_place_id = p.get("placeId").and_then(|v| v.as_str());
    let p_custom_name = p.get("customName").and_then(|v| v.as_str());
    let p_start_time = p.get("startTime").and_then(|v| v.as_str());
    let p_duration_min = p
        .get("durationMin")
        .and_then(|v| v.as_i64())
        .map(|n| n as i32);
    let p_note = p.get("note").and_then(|v| v.as_str());
    let p_cost = p.get("cost").and_then(|v| v.as_i64()).map(|n| n as i32);

    if kind == "add" {
        let Some(did) = p_day_id else {
            return with_rate_limit(validation_err("Đề xuất thiếu ngày đích."), 600, rem, reset);
        };
        let max_pos: i32 = sqlx::query(
            "SELECT position FROM stops WHERE trip_id = $1 AND day_id = $2 ORDER BY position DESC LIMIT 1",
        )
        .bind(&trip_id)
        .bind(did)
        .fetch_optional(&mut *tx)
        .await
        .ok()
        .flatten()
        .and_then(|r| r.try_get::<i32, _>("position").ok())
        .unwrap_or(-1);

        let _ = sqlx::query(
            r#"
            INSERT INTO stops (
                id, trip_id, day_id, position, place_id, custom_name, start_time,
                duration_min, note, cost, status, version, created_at, updated_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 'todo', 1, now(), now())
            "#,
        )
        .bind(Uuid::new_v4().to_string())
        .bind(&trip_id)
        .bind(did)
        .bind(max_pos + 1)
        .bind(p_place_id)
        .bind(p_custom_name)
        .bind(p_start_time.unwrap_or("09:00"))
        .bind(p_duration_min.unwrap_or(60))
        .bind(p_note)
        .bind(p_cost)
        .execute(&mut *tx)
        .await;
    } else if kind == "replace" {
        let Some(sid) = p_target_stop_id else {
            return with_rate_limit(
                validation_err("Đề xuất thiếu điểm dừng cần thay."),
                600,
                rem,
                reset,
            );
        };
        let cur = sqlx::query("SELECT * FROM stops WHERE id = $1 AND trip_id = $2 LIMIT 1")
            .bind(sid)
            .bind(&trip_id)
            .fetch_optional(&mut *tx)
            .await
            .ok()
            .flatten();
        let Some(cur_row) = cur else {
            return with_rate_limit(
                api_error(
                    StatusCode::NOT_FOUND,
                    "NOT_FOUND",
                    "Điểm dừng mục tiêu không còn tồn tại.",
                ),
                600,
                rem,
                reset,
            );
        };
        let cur_ver: i32 = cur_row.try_get("version").unwrap_or(1);
        let cur_custom: Option<String> = cur_row.try_get("custom_name").ok().flatten();
        let cur_start: String = cur_row
            .try_get("start_time")
            .unwrap_or_else(|_| "09:00".to_string());
        let cur_dur: i32 = cur_row.try_get("duration_min").unwrap_or(60);
        let cur_note: Option<String> = cur_row.try_get("note").ok().flatten();
        let cur_cost: Option<i32> = cur_row.try_get("cost").ok().flatten();

        let next_custom = if p_place_id.is_some() {
            p_custom_name.map(|s| s.to_string())
        } else {
            p_custom_name.map(|s| s.to_string()).or(cur_custom)
        };
        let _ = sqlx::query(
            r#"
            UPDATE stops SET
                place_id = $1, custom_name = $2, start_time = $3, duration_min = $4,
                note = $5, cost = $6, reminder_sent_at = NULL, version = $7, updated_at = now()
            WHERE id = $8
            "#,
        )
        .bind(p_place_id)
        .bind(next_custom)
        .bind(p_start_time.unwrap_or(&cur_start))
        .bind(p_duration_min.unwrap_or(cur_dur))
        .bind(p_note.map(|s| s.to_string()).or(cur_note))
        .bind(p_cost.or(cur_cost))
        .bind(cur_ver + 1)
        .bind(sid)
        .execute(&mut *tx)
        .await;
    } else if kind == "remove" {
        let Some(sid) = p_target_stop_id else {
            return with_rate_limit(
                validation_err("Đề xuất thiếu điểm dừng cần xóa."),
                600,
                rem,
                reset,
            );
        };
        let _ = sqlx::query("DELETE FROM stops WHERE id = $1 AND trip_id = $2")
            .bind(sid)
            .bind(&trip_id)
            .execute(&mut *tx)
            .await;
    } else if kind == "reschedule" {
        let Some(sid) = p_target_stop_id else {
            return with_rate_limit(
                validation_err("Đề xuất thiếu điểm dừng cần dời giờ."),
                600,
                rem,
                reset,
            );
        };
        let cur = sqlx::query("SELECT * FROM stops WHERE id = $1 AND trip_id = $2 LIMIT 1")
            .bind(sid)
            .bind(&trip_id)
            .fetch_optional(&mut *tx)
            .await
            .ok()
            .flatten();
        let Some(cur_row) = cur else {
            return with_rate_limit(
                api_error(
                    StatusCode::NOT_FOUND,
                    "NOT_FOUND",
                    "Điểm dừng mục tiêu không còn tồn tại.",
                ),
                600,
                rem,
                reset,
            );
        };
        let cur_ver: i32 = cur_row.try_get("version").unwrap_or(1);
        let cur_day: String = cur_row.try_get("day_id").unwrap_or_default();
        let cur_start: String = cur_row
            .try_get("start_time")
            .unwrap_or_else(|_| "09:00".to_string());
        let cur_dur: i32 = cur_row.try_get("duration_min").unwrap_or(60);
        let cur_note: Option<String> = cur_row.try_get("note").ok().flatten();

        let _ = sqlx::query(
            r#"
            UPDATE stops SET
                day_id = $1, start_time = $2, duration_min = $3, note = $4,
                reminder_sent_at = NULL, version = $5, updated_at = now()
            WHERE id = $6
            "#,
        )
        .bind(p_day_id.unwrap_or(&cur_day))
        .bind(p_start_time.unwrap_or(&cur_start))
        .bind(p_duration_min.unwrap_or(cur_dur))
        .bind(p_note.map(|s| s.to_string()).or(cur_note))
        .bind(cur_ver + 1)
        .bind(sid)
        .execute(&mut *tx)
        .await;
    }

    let updated_prop = sqlx::query(
        "UPDATE change_proposals SET status = 'approved', decided_by = $1, decided_at = now(), updated_at = now() WHERE id = $2 RETURNING *",
    )
    .bind(&user.id)
    .bind(&proposal_id)
    .fetch_one(&mut *tx)
    .await;

    let _ = sqlx::query("UPDATE trips SET updated_at = now() WHERE id = $1")
        .bind(&trip_id)
        .execute(&mut *tx)
        .await;

    if tx.commit().await.is_err() {
        return with_rate_limit(
            api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "Lỗi duyệt đề xuất.",
            ),
            600,
            rem,
            reset,
        );
    }

    let Ok(u_prop) = updated_prop else {
        return with_rate_limit(
            api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "Lỗi duyệt đề xuất.",
            ),
            600,
            rem,
            reset,
        );
    };

    record_trip_activity(
        state.pool(),
        &trip_id,
        &user.id,
        "proposal:approved",
        &format!(
            "{} đã chấp nhận đề xuất {} (lưu phiên bản v{}).",
            actor_label(&user),
            proposal_kind_label_lower(&kind),
            version_number
        ),
        json!({ "proposalId": proposal_id, "versionId": version_id, "versionNumber": version_number }),
    )
    .await;

    let hydrated = hydrate_proposals(state.pool(), &[u_prop], &user.id).await;
    let (updated_trip, _) = match load_trip_with_membership(state.pool(), &trip_id, &user).await {
        Ok(v) => v,
        Err(res) => return with_rate_limit(res, 600, rem, reset),
    };
    let detail = load_trip_detail_json(state.pool(), &updated_trip, Some(&role))
        .await
        .unwrap_or(Value::Null);

    with_rate_limit(
        api_json(
            StatusCode::OK,
            json!({
                "proposal": hydrated.into_iter().next().unwrap_or(Value::Null),
                "version": {
                    "id": version_id,
                    "tripId": trip_id,
                    "versionNumber": version_number,
                    "label": version_label,
                    "proposalId": proposal_id,
                    "createdBy": user.id,
                    "createdByDisplayName": actor_label(&user),
                    "dayCount": day_count,
                    "stopCount": stop_count,
                    "createdAt": Utc::now().to_rfc3339(),
                },
                "trip": detail,
            }),
        ),
        600,
        rem,
        reset,
    )
}

// ============================================================================
// 5. Trip Compare Handlers
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PopularTripsDataset {
    disclaimer_vi: String,
    sources: Vec<CuratedSourceDto>,
    trips: Vec<CuratedDatasetTrip>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CuratedSourceDto {
    id: String,
    destination_slug: String,
    url: String,
    title: String,
    publisher: String,
    retrieved_date: String,
    reliability: String,
    notes: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CuratedDatasetTrip {
    id: String,
    destination_slug: String,
    region_id: String,
    purpose: String,
    title: String,
    summary: String,
    duration_days: usize,
    duration_nights: usize,
    recommended_group_size: String,
    transport_primary: String,
    pace_score: String,
    best_season: String,
    estimated_budget_range_vnd: BudgetRangeVnd,
    purpose_fit_tags: Vec<String>,
    highlights: Vec<String>,
    source_ids: Vec<String>,
    days: Vec<CuratedDatasetDay>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BudgetRangeVnd {
    min: i64,
    max: i64,
    per_person_estimate: i64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CuratedDatasetDay {
    day_number: usize,
    theme: String,
    stops: Vec<CuratedDatasetStop>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CuratedDatasetStop {
    order: usize,
    name: String,
    area: String,
    category: String,
    seed_place_id: Option<String>,
    unmatched_policy: Option<String>,
    verification_warning: Option<String>,
    start_time: String,
    end_time: String,
    lat: f64,
    lng: f64,
    estimated_cost_vnd: i64,
    notes: String,
    photo_tips: String,
}

#[derive(Debug, Clone)]
struct CompareStopInput {
    stop_id: String,
    #[allow(dead_code)]
    day_number: usize,
    order: usize,
    name: String,
    area: String,
    category: String,
    seed_place_id: Option<String>,
    start_time: String,
    end_time: String,
    duration_min: i32,
    lat: Option<f64>,
    lng: Option<f64>,
    estimated_cost_vnd: Option<i64>,
    notes: Option<String>,
    photo_tips: Option<String>,
    unmatched_policy: Option<String>,
    verification_warning: Option<String>,
}

#[derive(Debug, Clone)]
struct CompareDayInput {
    day_number: usize,
    theme: String,
    stops: Vec<CompareStopInput>,
}

#[derive(Debug, Clone)]
struct CompareTripInput {
    id: String,
    title: String,
    summary: String,
    region_id: Option<String>,
    destination_slug: Option<String>,
    purpose: String,
    is_curated: bool,
    is_owned_by_me: bool,
    hide_costs: bool,
    duration_days: usize,
    duration_nights: usize,
    recommended_group_size: Option<String>,
    transport_primary: Option<String>,
    best_season: Option<String>,
    pace_level: Option<String>,
    cover_image_url: Option<String>,
    estimated_budget_range_vnd: Option<BudgetRangeVnd>,
    purpose_fit_tags: Vec<String>,
    highlights: Vec<String>,
    source_ids: Vec<String>,
    days: Vec<CompareDayInput>,
}

fn destination_cover_image(slug: &str) -> Option<&'static str> {
    match slug {
        "phan-thiet" => Some("/seed-images/sys-place-bt-bau-trang.webp"),
        "vung-tau" => Some("/seed-images/sys-place-vt-mui-nghinh-phong.webp"),
        "da-lat" => Some("/seed-images/sys-place-dl-ho-xuan-huong.webp"),
        _ => None,
    }
}

fn region_to_destination(region_id: &str) -> Option<&'static str> {
    match region_id {
        "sys-region-binh-thuan" => Some("phan-thiet"),
        "sys-region-ba-ria-vung-tau" => Some("vung-tau"),
        "sys-region-lam-dong" => Some("da-lat"),
        _ => None,
    }
}

fn parse_purpose_alias(raw: &str) -> Option<&'static str> {
    match raw.trim().to_lowercase().as_str() {
        "resort" | "nghi-duong" => Some("resort"),
        "backpacking" | "phuot" => Some("backpacking"),
        "group_hangout" | "group-hangout" | "nhom-ban" => Some("group_hangout"),
        "sightseeing" | "ngam-canh" => Some("sightseeing"),
        _ => None,
    }
}

fn purpose_label_vi(purpose: &str) -> &'static str {
    match purpose {
        "resort" => "Nghỉ dưỡng",
        "backpacking" => "Phượt",
        "group_hangout" => "Đi chơi nhóm",
        "sightseeing" => "Ngắm cảnh",
        _ => "Ngắm cảnh",
    }
}

fn map_place_cat_to_compare_cat(cat: Option<&str>) -> String {
    match cat {
        Some("an-uong") => "an-uong".to_string(),
        Some("cafe") => "ca-phe".to_string(),
        Some("luu-tru") => "luu-tru".to_string(),
        Some("di-chuyen") => "di-chuyen".to_string(),
        Some("binh-minh-hoang-hon") => "binh-minh".to_string(),
        Some("check-in") => "chup-hinh".to_string(),
        _ => "hoat-dong".to_string(),
    }
}

fn add_minutes_hhmm(start_time: &str, duration_min: i32) -> String {
    let mut parts = start_time.split(':');
    let h = parts
        .next()
        .and_then(|s| s.parse::<i32>().ok())
        .unwrap_or(9);
    let m = parts
        .next()
        .and_then(|s| s.parse::<i32>().ok())
        .unwrap_or(0);
    let total = (h * 60 + m + duration_min.max(15)).min(23 * 60 + 59);
    format!("{:02}:{:02}", total / 60, total % 60)
}

fn compute_duration_min(start_time: &str, end_time: &str) -> i32 {
    let mut sp = start_time.split(':');
    let sh = sp.next().and_then(|s| s.parse::<i32>().ok()).unwrap_or(0);
    let sm = sp.next().and_then(|s| s.parse::<i32>().ok()).unwrap_or(0);
    let mut ep = end_time.split(':');
    let eh = ep.next().and_then(|s| s.parse::<i32>().ok()).unwrap_or(0);
    let em = ep.next().and_then(|s| s.parse::<i32>().ok()).unwrap_or(0);
    let diff = eh * 60 + em - (sh * 60 + sm);
    if diff < 15 { 90 } else { diff.min(720) }
}

fn dataset_trip_to_compare_input(t: &CuratedDatasetTrip) -> CompareTripInput {
    CompareTripInput {
        id: t.id.clone(),
        title: t.title.clone(),
        summary: t.summary.clone(),
        region_id: Some(t.region_id.clone()),
        destination_slug: Some(t.destination_slug.clone()),
        purpose: t.purpose.clone(),
        is_curated: true,
        is_owned_by_me: false,
        hide_costs: false,
        duration_days: t.duration_days,
        duration_nights: t.duration_nights,
        recommended_group_size: Some(t.recommended_group_size.clone()),
        transport_primary: Some(t.transport_primary.clone()),
        best_season: Some(t.best_season.clone()),
        pace_level: Some(t.pace_score.clone()),
        cover_image_url: destination_cover_image(&t.destination_slug).map(|s| s.to_string()),
        estimated_budget_range_vnd: Some(t.estimated_budget_range_vnd.clone()),
        purpose_fit_tags: t.purpose_fit_tags.clone(),
        highlights: t.highlights.clone(),
        source_ids: t.source_ids.clone(),
        days: t
            .days
            .iter()
            .map(|d| CompareDayInput {
                day_number: d.day_number,
                theme: d.theme.clone(),
                stops: d
                    .stops
                    .iter()
                    .map(|s| CompareStopInput {
                        stop_id: format!("{}-day-{}-stop-{}", t.id, d.day_number, s.order),
                        day_number: d.day_number,
                        order: s.order,
                        name: s.name.clone(),
                        area: s.area.clone(),
                        category: s.category.clone(),
                        seed_place_id: s.seed_place_id.clone(),
                        start_time: s.start_time.clone(),
                        end_time: s.end_time.clone(),
                        duration_min: compute_duration_min(&s.start_time, &s.end_time),
                        lat: Some(s.lat),
                        lng: Some(s.lng),
                        estimated_cost_vnd: Some(s.estimated_cost_vnd),
                        notes: Some(s.notes.clone()),
                        photo_tips: Some(s.photo_tips.clone()),
                        unmatched_policy: s.unmatched_policy.clone(),
                        verification_warning: s.verification_warning.clone(),
                    })
                    .collect(),
            })
            .collect(),
    }
}

async fn hydrate_db_trips_for_compare(
    pool: &PgPool,
    trip_rows: &[TripRow],
    actor_id: Option<&str>,
    force_hide_cost_ids: &HashSet<String>,
) -> Vec<CompareTripInput> {
    if trip_rows.is_empty() {
        return Vec::new();
    }
    let trip_ids: Vec<String> = trip_rows.iter().map(|t| t.id.clone()).collect();

    let day_rows = sqlx::query(
        "SELECT id, trip_id, position, label, title FROM days WHERE trip_id = ANY($1) ORDER BY position ASC",
    )
    .bind(&trip_ids)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let stop_rows =
        sqlx::query("SELECT * FROM stops WHERE trip_id = ANY($1) ORDER BY position ASC")
            .bind(&trip_ids)
            .fetch_all(pool)
            .await
            .unwrap_or_default();

    let place_ids: Vec<String> = stop_rows
        .iter()
        .filter_map(|r| r.try_get::<Option<String>, _>("place_id").ok().flatten())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();

    let mut place_by_id: HashMap<String, sqlx::postgres::PgRow> = HashMap::new();
    if !place_ids.is_empty() {
        let p_rows = sqlx::query("SELECT * FROM places WHERE id = ANY($1)")
            .bind(&place_ids)
            .fetch_all(pool)
            .await
            .unwrap_or_default();
        for p in p_rows {
            if let Ok(pid) = p.try_get::<String, _>("id") {
                place_by_id.insert(pid, p);
            }
        }
    }

    let mut days_by_trip: HashMap<String, Vec<sqlx::postgres::PgRow>> = HashMap::new();
    for d in day_rows {
        let tid: String = d.try_get("trip_id").unwrap_or_default();
        days_by_trip.entry(tid).or_default().push(d);
    }

    let mut stops_by_day: HashMap<String, Vec<sqlx::postgres::PgRow>> = HashMap::new();
    for s in stop_rows {
        let did: String = s.try_get("day_id").unwrap_or_default();
        stops_by_day.entry(did).or_default().push(s);
    }

    trip_rows
        .iter()
        .map(|trip| {
            let meta = trip.curated_meta_json.as_ref();
            let is_owned_by_me =
                actor_id == Some(trip.owner_id.as_str()) && !trip.is_curated_benchmark;
            let hide_costs = if trip.is_curated_benchmark {
                false
            } else {
                force_hide_cost_ids.contains(&trip.id)
                    || (!is_owned_by_me && trip.hide_costs_in_share)
            };
            let hide_lodging =
                !trip.is_curated_benchmark && !is_owned_by_me && trip.hide_lodging_in_share;

            let mut inferred_region_id = meta
                .and_then(|m| m.get("regionId"))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            let mut cover_image_url = meta
                .and_then(|m| m.get("destinationSlug"))
                .and_then(|v| v.as_str())
                .and_then(destination_cover_image)
                .map(|s| s.to_string());

            let t_days = days_by_trip
                .get(&trip.id)
                .map(|v| v.as_slice())
                .unwrap_or(&[]);
            let day_inputs: Vec<CompareDayInput> = t_days
                .iter()
                .enumerate()
                .map(|(day_idx, day)| {
                    let day_num = day_idx + 1;
                    let did: String = day.try_get("id").unwrap_or_default();
                    let d_stops = stops_by_day.get(&did).map(|v| v.as_slice()).unwrap_or(&[]);
                    let stop_inputs: Vec<CompareStopInput> = d_stops
                        .iter()
                        .enumerate()
                        .map(|(stop_idx, st)| {
                            let order = stop_idx + 1;
                            let sid: String = st.try_get("id").unwrap_or_default();
                            let pid: Option<String> = st.try_get("place_id").ok().flatten();
                            let place = pid.as_deref().and_then(|id| place_by_id.get(id));
                            if inferred_region_id.is_none()
                                && let Some(p) = place
                            {
                                inferred_region_id = p.try_get("region_id").ok();
                            }
                            if cover_image_url.is_none()
                                && let Some(ref id_str) = pid
                                && id_str.starts_with("sys-place-")
                            {
                                cover_image_url = Some(format!("/seed-images/{id_str}.webp"));
                            }
                            let meta_stop = meta
                                .and_then(|m| m.get("stopMetadataByOrderKey"))
                                .and_then(|m| m.get(format!("{day_num}:{order}")));
                            let st_cat: Option<String> = st.try_get("category").ok().flatten();
                            let p_cat: Option<String> =
                                place.and_then(|p| p.try_get("category").ok().flatten());
                            let category = meta_stop
                                .and_then(|m| m.get("category"))
                                .and_then(|v| v.as_str())
                                .map(|s| s.to_string())
                                .unwrap_or_else(|| {
                                    map_place_cat_to_compare_cat(
                                        st_cat.as_deref().or(p_cat.as_deref()),
                                    )
                                });
                            let redact_lodging = hide_lodging && category == "luu-tru";
                            let area = meta_stop
                                .and_then(|m| m.get("area"))
                                .and_then(|v| v.as_str())
                                .map(|s| s.to_string())
                                .or_else(|| place.and_then(|p| p.try_get("area").ok()))
                                .or_else(|| trip.departure.clone())
                                .unwrap_or_else(|| "Việt Nam".to_string());
                            let start_time: String = st
                                .try_get("start_time")
                                .unwrap_or_else(|_| "09:00".to_string());
                            let duration_min: i32 = st.try_get("duration_min").unwrap_or(60);
                            let end_time = meta_stop
                                .and_then(|m| m.get("endTime"))
                                .and_then(|v| v.as_str())
                                .map(|s| s.to_string())
                                .unwrap_or_else(|| add_minutes_hhmm(&start_time, duration_min));

                            let custom_name: Option<String> =
                                st.try_get("custom_name").ok().flatten();
                            let p_name: Option<String> = place.and_then(|p| p.try_get("name").ok());
                            let name = if redact_lodging {
                                "Địa điểm lưu trú (đã ẩn chi tiết)".to_string()
                            } else {
                                custom_name
                                    .or(p_name)
                                    .unwrap_or_else(|| format!("Điểm dừng {order}"))
                            };

                            CompareStopInput {
                                stop_id: sid,
                                day_number: day_num,
                                order,
                                name,
                                area,
                                category,
                                seed_place_id: if redact_lodging { None } else { pid },
                                start_time,
                                end_time,
                                duration_min,
                                lat: if redact_lodging {
                                    None
                                } else {
                                    st.try_get::<Option<f64>, _>("lat").ok().flatten().or_else(
                                        || place.and_then(|p| p.try_get("lat").ok().flatten()),
                                    )
                                },
                                lng: if redact_lodging {
                                    None
                                } else {
                                    st.try_get::<Option<f64>, _>("lng").ok().flatten().or_else(
                                        || place.and_then(|p| p.try_get("lng").ok().flatten()),
                                    )
                                },
                                estimated_cost_vnd: if hide_costs {
                                    None
                                } else {
                                    st.try_get::<Option<i32>, _>("cost")
                                        .ok()
                                        .flatten()
                                        .map(|c| c as i64)
                                },
                                notes: if redact_lodging {
                                    None
                                } else {
                                    st.try_get::<Option<String>, _>("note")
                                        .ok()
                                        .flatten()
                                        .or_else(|| {
                                            place.and_then(|p| p.try_get("description").ok())
                                        })
                                },
                                photo_tips: if redact_lodging {
                                    None
                                } else {
                                    meta_stop
                                        .and_then(|m| m.get("photoTips"))
                                        .and_then(|v| v.as_str())
                                        .map(|s| s.to_string())
                                        .or_else(|| {
                                            place.and_then(|p| p.try_get("note").ok().flatten())
                                        })
                                },
                                unmatched_policy: meta_stop
                                    .and_then(|m| m.get("unmatchedPolicy"))
                                    .and_then(|v| v.as_str())
                                    .map(|s| s.to_string()),
                                verification_warning: meta_stop
                                    .and_then(|m| m.get("verificationWarning"))
                                    .and_then(|v| v.as_str())
                                    .map(|s| s.to_string()),
                            }
                        })
                        .collect();

                    let theme = day
                        .try_get::<String, _>("title")
                        .ok()
                        .filter(|s| !s.is_empty())
                        .or_else(|| day.try_get::<String, _>("label").ok())
                        .unwrap_or_else(|| format!("Ngày {day_num}"));

                    CompareDayInput {
                        day_number: day_num,
                        theme,
                        stops: stop_inputs,
                    }
                })
                .collect();

            let destination_slug = meta
                .and_then(|m| m.get("destinationSlug"))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .or_else(|| {
                    inferred_region_id
                        .as_deref()
                        .and_then(region_to_destination)
                        .map(|s| s.to_string())
                });
            let duration_days = meta
                .and_then(|m| m.get("durationDays"))
                .and_then(|v| v.as_u64())
                .map(|n| n as usize)
                .unwrap_or(day_inputs.len())
                .max(1);
            let duration_nights = meta
                .and_then(|m| m.get("durationNights"))
                .and_then(|v| v.as_u64())
                .map(|n| n as usize)
                .unwrap_or_else(|| duration_days.saturating_sub(1));

            let estimated_budget_range_vnd = if hide_costs {
                None
            } else if let Some(b) = meta.and_then(|m| m.get("estimatedBudgetRangeVnd")) {
                serde_json::from_value::<BudgetRangeVnd>(b.clone()).ok()
            } else {
                trip.budget.filter(|&b| b > 0).map(|b| BudgetRangeVnd {
                    min: b as i64,
                    max: b as i64,
                    per_person_estimate: b as i64,
                })
            };

            CompareTripInput {
                id: trip.id.clone(),
                title: trip.name.clone(),
                summary: meta
                    .and_then(|m| m.get("summary"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| {
                        format!("Lịch trình {duration_days} ngày {duration_nights} đêm.")
                    }),
                region_id: inferred_region_id,
                destination_slug,
                purpose: trip
                    .purpose
                    .clone()
                    .unwrap_or_else(|| "sightseeing".to_string()),
                is_curated: trip.is_curated_benchmark,
                is_owned_by_me,
                hide_costs,
                duration_days,
                duration_nights,
                recommended_group_size: meta
                    .and_then(|m| m.get("recommendedGroupSize"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string()),
                transport_primary: meta
                    .and_then(|m| m.get("transportPrimary"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string()),
                best_season: meta
                    .and_then(|m| m.get("bestSeason"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string()),
                pace_level: meta
                    .and_then(|m| m.get("paceScore"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string()),
                cover_image_url,
                estimated_budget_range_vnd,
                purpose_fit_tags: meta
                    .and_then(|m| m.get("purposeFitTags"))
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or_default(),
                highlights: meta
                    .and_then(|m| m.get("highlights"))
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or_default(),
                source_ids: meta
                    .and_then(|m| m.get("sourceIds"))
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or_default(),
                days: day_inputs,
            }
        })
        .collect()
}

async fn load_curated_catalog(
    pool: &PgPool,
) -> (Vec<CompareTripInput>, Vec<CuratedSourceDto>, String) {
    let dataset = popular_trips_dataset();
    let db_rows =
        sqlx::query("SELECT * FROM trips WHERE is_curated_benchmark = true AND deleted_at IS NULL")
            .fetch_all(pool)
            .await
            .unwrap_or_default();

    if !db_rows.is_empty() {
        let trip_rows: Vec<TripRow> = db_rows.iter().map(trip_from_row).collect();
        let mut hydrated =
            hydrate_db_trips_for_compare(pool, &trip_rows, None, &HashSet::new()).await;
        let order_map: HashMap<&str, usize> = dataset
            .trips
            .iter()
            .enumerate()
            .map(|(i, t)| (t.id.as_str(), i))
            .collect();
        hydrated.sort_by_key(|t| order_map.get(t.id.as_str()).copied().unwrap_or(999));
        return (
            hydrated,
            dataset.sources.clone(),
            dataset.disclaimer_vi.clone(),
        );
    }

    let fallback: Vec<CompareTripInput> = dataset
        .trips
        .iter()
        .map(dataset_trip_to_compare_input)
        .collect();
    (
        fallback,
        dataset.sources.clone(),
        dataset.disclaimer_vi.clone(),
    )
}

fn classify_time_slot(start_time: &str) -> &'static str {
    let h = start_time
        .split(':')
        .next()
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(9);
    if h < 11 {
        "sang"
    } else if h < 14 {
        "trua"
    } else if h < 18 {
        "chieu"
    } else {
        "toi"
    }
}

fn time_slot_label_vi(slot: &str) -> &'static str {
    match slot {
        "sang" => "Sáng",
        "trua" => "Trưa",
        "chieu" => "Chiều",
        _ => "Tối",
    }
}

fn normalize_vi_search(s: &str) -> String {
    s.trim()
        .to_lowercase()
        .chars()
        .map(|c| match c {
            'à' | 'á' | 'ạ' | 'ả' | 'ã' | 'â' | 'ầ' | 'ấ' | 'ậ' | 'ẩ' | 'ẫ' | 'ă' | 'ằ' | 'ắ'
            | 'ặ' | 'ẳ' | 'ẵ' => 'a',
            'è' | 'é' | 'ẹ' | 'ẻ' | 'ẽ' | 'ê' | 'ề' | 'ế' | 'ệ' | 'ể' | 'ễ' => {
                'e'
            }
            'ì' | 'í' | 'ị' | 'ỉ' | 'ĩ' => 'i',
            'ò' | 'ó' | 'ọ' | 'ỏ' | 'õ' | 'ô' | 'ồ' | 'ố' | 'ộ' | 'ổ' | 'ỗ' | 'ơ' | 'ờ' | 'ớ'
            | 'ợ' | 'ở' | 'ỡ' => 'o',
            'ù' | 'ú' | 'ụ' | 'ủ' | 'ũ' | 'ư' | 'ừ' | 'ứ' | 'ự' | 'ử' | 'ữ' => {
                'u'
            }
            'ỳ' | 'ý' | 'ỵ' | 'ỷ' | 'ỹ' => 'y',
            'đ' => 'd',
            _ => c,
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn haversine_km(lat1: f64, lng1: f64, lat2: f64, lng2: f64) -> f64 {
    let r = 6371.0_f64;
    let d_lat = (lat2 - lat1).to_radians();
    let d_lng = (lng2 - lng1).to_radians();
    let a = (d_lat / 2.0).sin().powi(2)
        + lat1.to_radians().cos() * lat2.to_radians().cos() * (d_lng / 2.0).sin().powi(2);
    2.0 * r * a.sqrt().atan2((1.0 - a).sqrt())
}

struct CanonicalCluster {
    key: String,
    normalized_name: String,
    lat: Option<f64>,
    lng: Option<f64>,
}

fn resolve_canonical_stop_key(
    stop: &CompareStopInput,
    clusters: &mut Vec<CanonicalCluster>,
) -> String {
    if let Some(ref pid) = stop.seed_place_id
        && !pid.trim().is_empty()
    {
        return format!("seed:{}", pid.trim());
    }
    let norm_name = normalize_vi_search(&stop.name);
    for c in clusters.iter() {
        if c.normalized_name == norm_name {
            return c.key.clone();
        }
        if let (Some(la1), Some(ln1), Some(la2), Some(ln2)) = (stop.lat, stop.lng, c.lat, c.lng)
            && haversine_km(la1, ln1, la2, ln2) <= COMPARE_GEO_MATCH_KM
        {
            let wa: HashSet<&str> = norm_name.split(' ').filter(|w| w.len() > 2).collect();
            let wb: HashSet<&str> = c
                .normalized_name
                .split(' ')
                .filter(|w| w.len() > 2)
                .collect();
            let common = wa.iter().filter(|w| wb.contains(*w)).count();
            if common >= 2 || (!wa.is_empty() && (common as f64) / (wa.len() as f64) >= 0.5) {
                return c.key.clone();
            }
        }
    }
    let key = format!(
        "norm:{}",
        if norm_name.is_empty() {
            &stop.stop_id
        } else {
            &norm_name
        }
    );
    clusters.push(CanonicalCluster {
        key: key.clone(),
        normalized_name: norm_name,
        lat: stop.lat,
        lng: stop.lng,
    });
    key
}

fn clamp_score(v: f64) -> i64 {
    v.round().clamp(0.0, 100.0) as i64
}

fn compute_compare_trips_json(raw_trips: &[CompareTripInput], base_id: Option<&str>) -> Value {
    let trips: Vec<&CompareTripInput> = raw_trips.iter().take(COMPARE_MAX_TRIPS).collect();
    if trips.is_empty() {
        return json!({
            "baselineTripId": "",
            "budgetReferenceTripId": Value::Null,
            "allCostsHidden": true,
            "jaccardScore": 0,
            "sharedStopCount": 0,
            "uniqueStopCount": 0,
            "sharedCanonicalKeys": [],
            "uniqueCanonicalKeysByTrip": {},
            "trips": [],
            "dayRows": [],
        });
    }

    let baseline_trip = base_id
        .and_then(|bid| trips.iter().find(|t| t.id == bid).copied())
        .unwrap_or(trips[0]);
    let baseline_trip_id = baseline_trip.id.clone();

    let mut clusters = Vec::new();
    let mut trip_key_sets: HashMap<String, HashSet<String>> = HashMap::new();
    let mut key_to_trips: HashMap<String, HashSet<String>> = HashMap::new();
    let mut key_to_slots: HashMap<String, HashSet<&'static str>> = HashMap::new();
    let mut stop_canonical_keys: HashMap<String, String> = HashMap::new();

    for trip in &trips {
        let mut keys_in_trip = HashSet::new();
        for day in &trip.days {
            for stop in &day.stops {
                let ckey = resolve_canonical_stop_key(stop, &mut clusters);
                stop_canonical_keys.insert(format!("{}:{}", trip.id, stop.stop_id), ckey.clone());
                keys_in_trip.insert(ckey.clone());
                key_to_trips
                    .entry(ckey.clone())
                    .or_default()
                    .insert(trip.id.clone());
                key_to_slots
                    .entry(ckey)
                    .or_default()
                    .insert(classify_time_slot(&stop.start_time));
            }
        }
        trip_key_sets.insert(trip.id.clone(), keys_in_trip);
    }

    let union_count = key_to_trips.len();
    let mut shared_canonical_keys: Vec<String> = key_to_trips
        .iter()
        .filter(|(_, h)| h.len() >= 2)
        .map(|(k, _)| k.clone())
        .collect();
    shared_canonical_keys.sort();
    let shared_set: HashSet<String> = shared_canonical_keys.iter().cloned().collect();

    let mut unique_by_trip = serde_json::Map::new();
    for trip in &trips {
        let mut uniques: Vec<String> = trip_key_sets
            .get(&trip.id)
            .map(|set| {
                set.iter()
                    .filter(|k| !shared_set.contains(*k))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        uniques.sort();
        unique_by_trip.insert(trip.id.clone(), json!(uniques));
    }

    let jaccard_score = if union_count > 0 {
        ((shared_canonical_keys.len() as f64 / union_count as f64) * 10000.0).round() / 10000.0
    } else {
        0.0
    };

    // Budgets
    type RawBudgetTuple = (Option<i64>, Option<i64>, Option<i64>, Value);
    let mut raw_budgets: HashMap<String, RawBudgetTuple> = HashMap::new();
    for trip in &trips {
        if trip.hide_costs {
            raw_budgets.insert(trip.id.clone(), (None, None, None, Value::Null));
            continue;
        }
        let mut lodging = 0_i64;
        let mut food = 0_i64;
        let mut transport = 0_i64;
        let mut activities = 0_i64;
        let mut stop_sum = 0_i64;
        for d in &trip.days {
            for s in &d.stops {
                if let Some(c) = s.estimated_cost_vnd.filter(|&v| v > 0) {
                    stop_sum += c;
                    match s.category.as_str() {
                        "luu-tru" => lodging += c,
                        "an-uong" | "ca-phe" => food += c,
                        "di-chuyen" => transport += c,
                        _ => activities += c,
                    }
                }
            }
        }
        let total = trip
            .estimated_budget_range_vnd
            .as_ref()
            .map(|r| r.per_person_estimate)
            .or(if stop_sum > 0 { Some(stop_sum) } else { None });
        let min_v = trip
            .estimated_budget_range_vnd
            .as_ref()
            .map(|r| r.min)
            .or(total);
        let max_v = trip
            .estimated_budget_range_vnd
            .as_ref()
            .map(|r| r.max)
            .or(total);
        let breakdown = if let Some(tot) = total {
            let denom = if stop_sum > 0 { stop_sum } else { tot };
            let pct = |amt: i64| -> i64 {
                if denom > 0 {
                    ((amt as f64 / denom as f64) * 100.0).round() as i64
                } else {
                    0
                }
            };
            json!([
                { "category": "lodging", "labelVi": "Lưu trú", "amountVnd": lodging, "sharePct": pct(lodging) },
                { "category": "food", "labelVi": "Ăn uống", "amountVnd": food, "sharePct": pct(food) },
                { "category": "transport", "labelVi": "Di chuyển", "amountVnd": transport, "sharePct": pct(transport) },
                { "category": "activities", "labelVi": "Tham quan & Khác", "amountVnd": activities, "sharePct": pct(activities) },
            ])
        } else {
            Value::Null
        };
        raw_budgets.insert(trip.id.clone(), (total, min_v, max_v, breakdown));
    }

    let budget_ref_id: Option<String> = if raw_budgets
        .get(&baseline_trip_id)
        .and_then(|b| b.0)
        .is_some()
    {
        Some(baseline_trip_id.clone())
    } else {
        trips
            .iter()
            .find(|t| raw_budgets.get(&t.id).and_then(|b| b.0).is_some())
            .map(|t| t.id.clone())
    };
    let all_costs_hidden = budget_ref_id.is_none();
    let ref_total = budget_ref_id
        .as_deref()
        .and_then(|id| raw_budgets.get(id))
        .and_then(|b| b.0);

    let snapshots: Vec<Value> = trips
        .iter()
        .map(|trip| {
            let all_stops: Vec<&CompareStopInput> =
                trip.days.iter().flat_map(|d| d.stops.iter()).collect();
            let stop_count = all_stops.len();
            let day_count = trip.days.len().max(trip.duration_days).max(1);
            let stops_per_day = ((stop_count as f64 / day_count as f64) * 10.0).round() / 10.0;
            let scenic_count = all_stops
                .iter()
                .filter(|s| {
                    let lower = s.name.to_lowercase();
                    s.category == "binh-minh"
                        || s.category == "chup-hinh"
                        || lower.contains("hoàng hôn")
                        || lower.contains("bình minh")
                        || lower.contains("ngắm cảnh")
                        || lower.contains("săn mây")
                        || lower.contains("cầu ngắm biển")
                        || lower.contains("hải đăng")
                })
                .count();
            let food_count = all_stops
                .iter()
                .filter(|s| s.category == "an-uong" || s.category == "ca-phe")
                .count();
            let lodging_count = all_stops.iter().filter(|s| s.category == "luu-tru").count();
            let pace_lvl = trip
                .pace_level
                .as_deref()
                .unwrap_or(if stops_per_day <= 3.8 {
                    "chill"
                } else if stops_per_day >= 5.2 {
                    "intense"
                } else {
                    "balanced"
                });
            let pace_label = match pace_lvl {
                "chill" => "Thong thả",
                "intense" => "Dày đặc",
                _ => "Cân bằng",
            };
            let pace_base = match pace_lvl {
                "chill" => 28.0,
                "intense" => 88.0,
                _ => 58.0,
            };
            let pace_score = clamp_score(pace_base + (stops_per_day - 4.5) * 4.0);
            let scenic_ratio = if stop_count > 0 {
                scenic_count as f64 / stop_count as f64
            } else {
                0.0
            };
            let scenic_score = clamp_score(
                scenic_ratio * 140.0
                    + if trip.purpose == "sightseeing" {
                        18.0
                    } else {
                        0.0
                    },
            );
            let food_ratio = if stop_count > 0 {
                food_count as f64 / stop_count as f64
            } else {
                0.0
            };
            let food_score = clamp_score(
                food_ratio * 145.0
                    + if trip.purpose == "group_hangout" {
                        12.0
                    } else {
                        0.0
                    },
            );
            let lodging_base = match trip.purpose.as_str() {
                "resort" => 88.0,
                "group_hangout" => 72.0,
                "sightseeing" => 56.0,
                _ => 42.0,
            };
            let lodging_score = clamp_score(lodging_base + (lodging_count.min(3) as f64) * 4.0);

            let (total_est, min_v, max_v, breakdown) = raw_budgets
                .get(&trip.id)
                .cloned()
                .unwrap_or((None, None, None, Value::Null));
            let is_ref = budget_ref_id.as_deref() == Some(trip.id.as_str());
            let (delta_vnd, delta_pct) = match (trip.hide_costs, total_est, ref_total) {
                (false, Some(t), Some(rt)) if rt > 0 => {
                    let dv = t - rt;
                    let dp = ((dv as f64 / rt as f64) * 100.0).round() as i64;
                    (Some(dv), Some(dp))
                }
                _ => (None, None),
            };

            json!({
                "id": trip.id,
                "title": trip.title,
                "summary": trip.summary,
                "regionId": trip.region_id,
                "destinationSlug": trip.destination_slug,
                "purpose": trip.purpose,
                "purposeLabelVi": purpose_label_vi(&trip.purpose),
                "isCurated": trip.is_curated,
                "isOwnedByMe": trip.is_owned_by_me,
                "hideCosts": trip.hide_costs,
                "durationDays": trip.duration_days,
                "durationNights": trip.duration_nights,
                "recommendedGroupSize": trip.recommended_group_size,
                "transportPrimary": trip.transport_primary,
                "bestSeason": trip.best_season,
                "coverImageUrl": trip.cover_image_url,
                "purposeFitTags": trip.purpose_fit_tags,
                "highlights": trip.highlights,
                "sourceIds": trip.source_ids,
                "kpis": {
                    "paceScore": pace_score,
                    "paceLevel": pace_lvl,
                    "paceLabelVi": pace_label,
                    "stopsPerDay": if stops_per_day.fract() == 0.0 {
                        json!(stops_per_day as i64)
                    } else {
                        json!(stops_per_day)
                    },
                    "scenicScore": scenic_score,
                    "scenicSlotCount": scenic_count,
                    "foodScore": food_score,
                    "foodStopCount": food_count,
                    "lodgingScore": lodging_score,
                    "lodgingStopCount": lodging_count,
                    "stopCount": stop_count,
                },
                "budget": {
                    "tripId": trip.id,
                    "hideCosts": trip.hide_costs,
                    "isReference": is_ref,
                    "totalEstimatedVnd": total_est,
                    "minVnd": min_v,
                    "maxVnd": max_v,
                    "deltaVnd": delta_vnd,
                    "deltaPct": delta_pct,
                    "breakdown": breakdown,
                },
            })
        })
        .collect();

    let max_days = trips
        .iter()
        .map(|t| t.days.len().max(t.duration_days))
        .max()
        .unwrap_or(0);
    let mut day_rows = Vec::new();
    for day_num in 1..=max_days {
        let mut day_key_holders: HashMap<String, HashSet<String>> = HashMap::new();
        let columns: Vec<Value> = trips
            .iter()
            .map(|trip| {
                let Some(day) = trip.days.iter().find(|d| d.day_number == day_num) else {
                    return json!({ "tripId": trip.id, "theme": Value::Null, "stops": [] });
                };
                let nodes: Vec<Value> = day
                    .stops
                    .iter()
                    .map(|stop| {
                        let ckey = stop_canonical_keys
                            .get(&format!("{}:{}", trip.id, stop.stop_id))
                            .cloned()
                            .unwrap_or_else(|| format!("norm:{}", stop.stop_id));
                        let holders = key_to_trips.get(&ckey);
                        let shared_trip_ids: Vec<String> = holders
                            .map(|h| {
                                trips
                                    .iter()
                                    .filter(|t| h.contains(&t.id))
                                    .map(|t| t.id.clone())
                                    .collect()
                            })
                            .unwrap_or_else(|| vec![trip.id.clone()]);
                        let shared_count = holders.map(|h| h.len()).unwrap_or(1);
                        let is_shared = shared_count >= 2;
                        let slot = classify_time_slot(&stop.start_time);

                        day_key_holders
                            .entry(ckey.clone())
                            .or_default()
                            .insert(trip.id.clone());

                        let mismatch_label = if is_shared
                            && let Some(all_slots) = key_to_slots.get(&ckey)
                            && all_slots.len() >= 2
                        {
                            let ordered: Vec<&str> = ["sang", "trua", "chieu", "toi"]
                                .into_iter()
                                .filter(|s| all_slots.contains(s))
                                .map(time_slot_label_vi)
                                .collect();
                            Some(format!("Khác giờ: {}", ordered.join(" vs ")))
                        } else {
                            None
                        };

                        json!({
                            "stopId": stop.stop_id,
                            "tripId": trip.id,
                            "dayNumber": day_num,
                            "order": stop.order,
                            "name": stop.name,
                            "area": stop.area,
                            "category": stop.category,
                            "seedPlaceId": stop.seed_place_id,
                            "canonicalKey": ckey,
                            "startTime": stop.start_time,
                            "endTime": stop.end_time,
                            "durationMin": stop.duration_min,
                            "timeSlot": slot,
                            "timeSlotLabelVi": time_slot_label_vi(slot),
                            "lat": stop.lat,
                            "lng": stop.lng,
                            "estimatedCostVnd": if trip.hide_costs { Value::Null } else { json!(stop.estimated_cost_vnd) },
                            "notes": stop.notes,
                            "photoTips": stop.photo_tips,
                            "unmatchedPolicy": stop.unmatched_policy,
                            "verificationWarning": stop.verification_warning,
                            "isShared": is_shared,
                            "sharedTripIds": shared_trip_ids,
                            "sharedCount": shared_count,
                            "timeSlotMismatchLabelVi": mismatch_label,
                        })
                    })
                    .collect();

                json!({
                    "tripId": trip.id,
                    "theme": day.theme,
                    "stops": nodes,
                })
            })
            .collect();

        let mut shared_keys_in_day: Vec<String> = day_key_holders
            .into_iter()
            .filter(|(_, h)| h.len() >= 2)
            .map(|(k, _)| k)
            .collect();
        shared_keys_in_day.sort();

        day_rows.push(json!({
            "dayNumber": day_num,
            "sharedKeysInDay": shared_keys_in_day,
            "sharedCountInDay": shared_keys_in_day.len(),
            "columns": columns,
        }));
    }

    json!({
        "baselineTripId": baseline_trip_id,
        "budgetReferenceTripId": budget_ref_id,
        "allCostsHidden": all_costs_hidden,
        "jaccardScore": jaccard_score,
        "sharedStopCount": shared_canonical_keys.len(),
        "uniqueStopCount": union_count.saturating_sub(shared_canonical_keys.len()),
        "sharedCanonicalKeys": shared_canonical_keys,
        "uniqueCanonicalKeysByTrip": unique_by_trip,
        "trips": snapshots,
        "dayRows": day_rows,
    })
}

async fn handle_compare_trips(state: std::sync::Arc<AppState>, req: Request) -> Response {
    let headers = req.headers().clone();
    let (rem, reset) =
        match enforce_rate_limit(&state, "trips.compare.read", &headers, 300, 60).await {
            Ok(v) => v,
            Err(res) => return res,
        };

    let actor = authenticate_request(&state, &headers).await;
    let actor_id = actor.as_ref().map(|u| u.id.clone());

    let query_str = req.uri().query().unwrap_or("");
    let q_params: HashMap<String, String> = url::form_urlencoded::parse(query_str.as_bytes())
        .into_owned()
        .collect();

    let requested_trip_ids: Vec<String> = q_params
        .get("tripIds")
        .map(|raw| {
            raw.split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .take(COMPARE_MAX_TRIPS)
                .collect()
        })
        .unwrap_or_default();

    let dest_opt = q_params
        .get("destination")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if let Some(ref d) = dest_opt
        && !VALID_COMPARE_DESTINATIONS.contains(&d.as_str())
    {
        return with_rate_limit(validation_err("Điểm đến không hợp lệ."), 300, rem, reset);
    }

    let purpose_opt = q_params.get("purpose").and_then(|s| parse_purpose_alias(s));

    let mut purposes_list: Vec<&'static str> = Vec::new();
    if let Some(raw_p) = q_params.get("purposes") {
        let mut seen = HashSet::new();
        for tok in raw_p.split(',') {
            if let Some(p) = parse_purpose_alias(tok)
                && seen.insert(p)
            {
                purposes_list.push(p);
                if purposes_list.len() >= COMPARE_MAX_TRIPS {
                    break;
                }
            }
        }
    }

    let share_token = q_params
        .get("shareToken")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if let Some(ref st) = share_token
        && (st.len() < 8 || st.len() > 128)
    {
        return with_rate_limit(validation_err("Mã chia sẻ không hợp lệ."), 300, rem, reset);
    }

    let base_opt = q_params
        .get("base")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let (curated_trips, all_sources, disclaimer_vi) = load_curated_catalog(state.pool()).await;
    let curated_by_id: HashMap<String, CompareTripInput> = curated_trips
        .iter()
        .cloned()
        .map(|t| (t.id.clone(), t))
        .collect();

    let mut selected_trips: Vec<CompareTripInput> = Vec::new();
    let mut selected_ids: HashSet<String> = HashSet::new();
    let mut force_hide_cost_ids: HashSet<String> = HashSet::new();

    if let Some(ref st_raw) = share_token {
        let token_hash = hash_token_sha256(st_raw);
        let link_row = sqlx::query(
            "SELECT trip_id, expires_at, hide_costs FROM share_links WHERE token_hash = $1 AND revoked_at IS NULL LIMIT 1",
        )
        .bind(&token_hash)
        .fetch_optional(state.pool())
        .await
        .ok()
        .flatten();

        let Some(link) = link_row else {
            return with_rate_limit(
                api_error(
                    StatusCode::NOT_FOUND,
                    "NOT_FOUND",
                    "Liên kết chia sẻ không tồn tại hoặc đã hết hạn.",
                ),
                300,
                rem,
                reset,
            );
        };
        let expires_at: DateTime<Utc> = link.try_get("expires_at").unwrap_or_else(|_| Utc::now());
        if expires_at < Utc::now() {
            return with_rate_limit(
                api_error(
                    StatusCode::NOT_FOUND,
                    "NOT_FOUND",
                    "Liên kết chia sẻ không tồn tại hoặc đã hết hạn.",
                ),
                300,
                rem,
                reset,
            );
        }
        let link_trip_id: String = link.try_get("trip_id").unwrap_or_default();
        let link_hide_costs: bool = link.try_get("hide_costs").unwrap_or(true);
        if let Ok(Some(t_row)) =
            sqlx::query("SELECT * FROM trips WHERE id = $1 AND deleted_at IS NULL LIMIT 1")
                .bind(&link_trip_id)
                .fetch_optional(state.pool())
                .await
        {
            let shared_trip = trip_from_row(&t_row);
            if link_hide_costs || shared_trip.hide_costs_in_share {
                force_hide_cost_ids.insert(shared_trip.id.clone());
            }
            let hydrated = hydrate_db_trips_for_compare(
                state.pool(),
                &[shared_trip],
                actor_id.as_deref(),
                &force_hide_cost_ids,
            )
            .await;
            if let Some(item) = hydrated.into_iter().next()
                && selected_ids.insert(item.id.clone())
            {
                selected_trips.push(item);
            }
        }
    }

    let mut non_curated_ids = Vec::new();
    for id in &requested_trip_ids {
        if selected_ids.contains(id) {
            continue;
        }
        if let Some(c) = curated_by_id.get(id) {
            selected_ids.insert(c.id.clone());
            selected_trips.push(c.clone());
        } else {
            non_curated_ids.push(id.clone());
        }
    }

    if !non_curated_ids.is_empty() {
        let db_rows = sqlx::query("SELECT * FROM trips WHERE id = ANY($1) AND deleted_at IS NULL")
            .bind(&non_curated_ids)
            .fetch_all(state.pool())
            .await
            .unwrap_or_default();

        let mut member_roles: HashMap<String, String> = HashMap::new();
        if let Some(ref uid) = actor_id {
            let m_rows = sqlx::query(
                "SELECT trip_id, role FROM trip_members WHERE user_id = $1 AND trip_id = ANY($2)",
            )
            .bind(uid)
            .bind(&non_curated_ids)
            .fetch_all(state.pool())
            .await
            .unwrap_or_default();
            for m in m_rows {
                if let (Ok(tid), Ok(r)) = (
                    m.try_get::<String, _>("trip_id"),
                    m.try_get::<String, _>("role"),
                ) {
                    member_roles.insert(tid, r);
                }
            }
        }

        let authorized: Vec<TripRow> = db_rows
            .iter()
            .map(trip_from_row)
            .filter(|t| {
                let role = member_roles.get(&t.id).map(|s| s.as_str());
                t.is_curated_benchmark || can_view_trip(actor.as_ref(), t, role)
            })
            .collect();

        let hydrated = hydrate_db_trips_for_compare(
            state.pool(),
            &authorized,
            actor_id.as_deref(),
            &force_hide_cost_ids,
        )
        .await;
        let hydrated_by_id: HashMap<String, CompareTripInput> =
            hydrated.into_iter().map(|h| (h.id.clone(), h)).collect();
        for id in &non_curated_ids {
            if selected_trips.len() >= COMPARE_MAX_TRIPS {
                break;
            }
            if let Some(item) = hydrated_by_id.get(id)
                && selected_ids.insert(item.id.clone())
            {
                selected_trips.push(item.clone());
            }
        }
    }

    let resolved_destination = dest_opt
        .or_else(|| {
            selected_trips
                .iter()
                .find_map(|t| t.destination_slug.clone())
        })
        .unwrap_or_else(|| "phan-thiet".to_string());

    let dest_curated: Vec<&CompareTripInput> = curated_trips
        .iter()
        .filter(|t| t.destination_slug.as_deref() == Some(resolved_destination.as_str()))
        .collect();

    if selected_trips.is_empty() {
        let req_purposes: Vec<&str> = if purposes_list.len() >= 2 {
            purposes_list
        } else if let Some(p) = purpose_opt {
            let mut v = vec![p];
            for cand in ["resort", "backpacking", "group_hangout", "sightseeing"] {
                if cand != p && v.len() < 3 {
                    v.push(cand);
                }
            }
            v
        } else {
            vec!["resort", "backpacking", "group_hangout"]
        };

        for p in req_purposes {
            if selected_trips.len() >= COMPARE_MAX_TRIPS {
                break;
            }
            if let Some(m) = dest_curated.iter().find(|t| t.purpose == p)
                && selected_ids.insert(m.id.clone())
            {
                selected_trips.push((*m).clone());
            }
        }
    } else if selected_trips.len() == 1 {
        let existing_purpose = purpose_opt
            .unwrap_or_else(|| selected_trips[0].purpose.as_str())
            .to_string();
        let candidates: Vec<_> = dest_curated
            .iter()
            .filter(|t| !selected_ids.contains(&t.id) && t.purpose != existing_purpose)
            .take(2)
            .cloned()
            .cloned()
            .collect();
        for cand in candidates {
            selected_ids.insert(cand.id.clone());
            selected_trips.push(cand);
        }
        if selected_trips.len() < 2
            && let Some(fb) = dest_curated.iter().find(|t| !selected_ids.contains(&t.id))
        {
            selected_ids.insert(fb.id.clone());
            selected_trips.push((*fb).clone());
        }
    }

    let comparison = compute_compare_trips_json(&selected_trips, base_opt.as_deref());

    // User trips
    let mut user_trips_json = Vec::new();
    let mut candidates: Vec<Value> = dest_curated
        .iter()
        .map(|t| {
            let stop_count: usize = t.days.iter().map(|d| d.stops.len()).sum();
            json!({
                "tripId": t.id,
                "title": t.title,
                "regionId": t.region_id,
                "destinationSlug": t.destination_slug,
                "purpose": t.purpose,
                "purposeLabelVi": purpose_label_vi(&t.purpose),
                "dayCount": t.duration_days,
                "stopCount": stop_count,
                "isCurated": true,
                "isOwnedByMe": false,
                "hideCosts": false,
                "estimatedTotalVnd": t.estimated_budget_range_vnd.as_ref().map(|b| b.per_person_estimate),
            })
        })
        .collect();

    if let Some(ref uid) = actor_id {
        let u_rows = sqlx::query(
            r#"
            SELECT DISTINCT t.id, t.name
            FROM trips t
            LEFT JOIN trip_members m ON m.trip_id = t.id AND m.user_id = $1
            WHERE t.deleted_at IS NULL AND t.is_curated_benchmark = false
              AND (t.owner_id = $1 OR m.role IN ('owner', 'editor'))
            "#,
        )
        .bind(uid)
        .fetch_all(state.pool())
        .await
        .unwrap_or_default();

        let u_ids: Vec<String> = u_rows
            .iter()
            .filter_map(|r| r.try_get::<String, _>("id").ok())
            .collect();
        let mut days_by_t: HashMap<String, Vec<Value>> = HashMap::new();
        if !u_ids.is_empty() {
            let d_rows = sqlx::query(
                "SELECT id, trip_id, label, title FROM days WHERE trip_id = ANY($1) ORDER BY position ASC",
            )
            .bind(&u_ids)
            .fetch_all(state.pool())
            .await
            .unwrap_or_default();
            for d in d_rows {
                let tid: String = d.try_get("trip_id").unwrap_or_default();
                let list = days_by_t.entry(tid).or_default();
                let d_idx = list.len() + 1;
                let lbl: String = d.try_get("label").unwrap_or_default();
                let ttl: String = d.try_get("title").unwrap_or_default();
                let full_lbl = if ttl.is_empty() {
                    lbl
                } else {
                    format!("{lbl} · {ttl}")
                };
                list.push(json!({
                    "id": d.try_get::<String, _>("id").unwrap_or_default(),
                    "dayNumber": d_idx,
                    "label": full_lbl,
                }));
            }
        }

        for r in u_rows {
            let tid: String = r.try_get("id").unwrap_or_default();
            let name: String = r.try_get("name").unwrap_or_default();
            let d_list = days_by_t.remove(&tid).unwrap_or_default();
            let d_count = d_list.len().max(1);
            user_trips_json.push(json!({
                "id": tid,
                "name": name,
                "days": d_list,
            }));
            if !candidates
                .iter()
                .any(|c| c.get("tripId").and_then(|v| v.as_str()) == Some(&tid))
            {
                candidates.push(json!({
                    "tripId": tid,
                    "title": name,
                    "regionId": Value::Null,
                    "destinationSlug": Value::Null,
                    "purpose": "sightseeing",
                    "purposeLabelVi": "Chuyến của bạn",
                    "dayCount": d_count,
                    "stopCount": 0,
                    "isCurated": false,
                    "isOwnedByMe": true,
                    "hideCosts": false,
                    "estimatedTotalVnd": Value::Null,
                }));
            }
        }
    }

    let cited_ids: HashSet<&str> = selected_trips
        .iter()
        .flat_map(|t| t.source_ids.iter().map(|s| s.as_str()))
        .collect();
    let cited_sources: Vec<&CuratedSourceDto> = all_sources
        .iter()
        .filter(|s| cited_ids.contains(s.id.as_str()))
        .collect();

    let has_curated = selected_trips.iter().any(|t| t.is_curated);
    let has_user = selected_trips.iter().any(|t| !t.is_curated);
    let dataset_kind = if has_curated && has_user {
        "mixed_user_and_curated"
    } else if has_curated {
        "illustrative_curated_seed"
    } else {
        "user_trips_only"
    };

    with_rate_limit(
        api_json(
            StatusCode::OK,
            json!({
                "comparison": comparison,
                "candidates": candidates,
                "userTrips": user_trips_json,
                "sources": cited_sources,
                "datasetKind": dataset_kind,
                "isStatisticalTrend": false,
                "disclaimerVi": if has_curated { json!(disclaimer_vi) } else { Value::Null },
                "destinationSlug": resolved_destination,
            }),
        ),
        300,
        rem,
        reset,
    )
}

async fn handle_cherry_pick(state: std::sync::Arc<AppState>, req: Request) -> Response {
    let headers = req.headers().clone();
    let method = req.method().clone();
    let (user, rem, reset) =
        match guard_authenticated(&state, "trips.compare.cherry_pick", &headers, &method, true)
            .await
        {
            Ok(v) => v,
            Err(res) => return res,
        };
    if let Err(res) = assert_verified_user(&user) {
        return with_rate_limit(res, 600, rem, reset);
    }

    let body = match read_json_body(req).await {
        Ok(v) => v,
        Err(res) => return with_rate_limit(res, 600, rem, reset),
    };

    let mode = body
        .get("mode")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    if mode != "create_trip" && mode != "append_to_trip" {
        return with_rate_limit(
            validation_err("Chế độ cherry-pick không hợp lệ."),
            600,
            rem,
            reset,
        );
    }
    let Some(stops_arr) = body.get("stops").and_then(|v| v.as_array()) else {
        return with_rate_limit(
            validation_err("Cần chọn tối thiểu 1 điểm dừng."),
            600,
            rem,
            reset,
        );
    };
    if stops_arr.is_empty() || stops_arr.len() > COMPARE_MAX_CHERRY_PICK_STOPS {
        return with_rate_limit(
            validation_err("Số lượng điểm dừng không hợp lệ."),
            600,
            rem,
            reset,
        );
    }

    let req_place_ids: Vec<String> = stops_arr
        .iter()
        .filter_map(|s| s.get("placeId").and_then(|v| v.as_str()))
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let mut valid_place_ids = HashSet::new();
    if !req_place_ids.is_empty() {
        let rows = sqlx::query("SELECT id FROM places WHERE id = ANY($1) AND is_active = true")
            .bind(&req_place_ids)
            .fetch_all(state.pool())
            .await
            .unwrap_or_default();
        for r in rows {
            if let Ok(id) = r.try_get::<String, _>("id") {
                valid_place_ids.insert(id);
            }
        }
    }

    if mode == "create_trip" {
        let trip_name = body
            .get("tripName")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        if trip_name.chars().count() < 2 || trip_name.chars().count() > 120 {
            return with_rate_limit(
                validation_err("Tên chuyến đi mới cần tối thiểu 2 ký tự."),
                600,
                rem,
                reset,
            );
        }
        let start_date = body
            .get("startDate")
            .and_then(|v| v.as_str())
            .filter(|s| is_valid_iso_date(s));
        let purpose = body
            .get("purpose")
            .and_then(|v| v.as_str())
            .and_then(parse_purpose_alias);
        let forked_from = stops_arr[0].get("sourceTripId").and_then(|v| v.as_str());

        let mut grouped: HashMap<i64, Vec<&Value>> = HashMap::new();
        for st in stops_arr {
            let dnum = st
                .get("suggestedDayNumber")
                .and_then(|v| v.as_i64())
                .unwrap_or(1)
                .max(1);
            grouped.entry(dnum).or_default().push(st);
        }
        let mut day_nums: Vec<i64> = grouped.keys().copied().collect();
        day_nums.sort();

        let new_trip_id = Uuid::new_v4().to_string();
        let mut tx = match state.pool().begin().await {
            Ok(tx) => tx,
            Err(_) => {
                return with_rate_limit(
                    api_error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "INTERNAL_ERROR",
                        "Lỗi giao dịch.",
                    ),
                    600,
                    rem,
                    reset,
                );
            }
        };

        let _ = sqlx::query(
            r#"
            INSERT INTO trips (
                id, owner_id, name, start_date, timezone, status, visibility, purpose,
                is_curated_benchmark, hide_costs_in_share, hide_lodging_in_share, forked_from,
                created_at, updated_at
            )
            VALUES ($1, $2, $3, $4, 'Asia/Ho_Chi_Minh', 'planning', 'private', $5, false, true, true, $6, now(), now())
            "#,
        )
        .bind(&new_trip_id)
        .bind(&user.id)
        .bind(&trip_name)
        .bind(start_date)
        .bind(purpose)
        .bind(forked_from)
        .execute(&mut *tx)
        .await;

        let _ = sqlx::query(
            "INSERT INTO trip_members (trip_id, user_id, role, notify, joined_at) VALUES ($1, $2, 'owner', true, now())",
        )
        .bind(&new_trip_id)
        .bind(&user.id)
        .execute(&mut *tx)
        .await;

        for (idx, dnum) in day_nums.iter().enumerate() {
            let day_id = Uuid::new_v4().to_string();
            let _ = sqlx::query(
                "INSERT INTO days (id, trip_id, position, label, title, created_at, updated_at) VALUES ($1, $2, $3, $4, '', now(), now())",
            )
            .bind(&day_id)
            .bind(&new_trip_id)
            .bind(idx as i32)
            .bind(format!("Ngày {}", idx + 1))
            .execute(&mut *tx)
            .await;

            if let Some(d_stops) = grouped.get(dnum) {
                for (s_idx, st) in d_stops.iter().enumerate() {
                    let pid = st
                        .get("placeId")
                        .and_then(|v| v.as_str())
                        .filter(|p| valid_place_ids.contains(*p));
                    let _ = sqlx::query(
                        r#"
                        INSERT INTO stops (
                            id, trip_id, day_id, position, place_id, custom_name, start_time,
                            duration_min, note, cost, status, lat, lng, version, created_at, updated_at
                        )
                        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 'todo', $11, $12, 1, now(), now())
                        "#,
                    )
                    .bind(Uuid::new_v4().to_string())
                    .bind(&new_trip_id)
                    .bind(&day_id)
                    .bind(s_idx as i32)
                    .bind(pid)
                    .bind(st.get("name").and_then(|v| v.as_str()).unwrap_or("Điểm dừng"))
                    .bind(st.get("startTime").and_then(|v| v.as_str()).unwrap_or("09:00"))
                    .bind(st.get("durationMin").and_then(|v| v.as_i64()).unwrap_or(90) as i32)
                    .bind(st.get("note").and_then(|v| v.as_str()))
                    .bind(st.get("cost").and_then(|v| v.as_i64()).map(|n| n as i32))
                    .bind(st.get("lat").and_then(|v| v.as_f64()))
                    .bind(st.get("lng").and_then(|v| v.as_f64()))
                    .execute(&mut *tx)
                    .await;
                }
            }
        }

        if tx.commit().await.is_err() {
            return with_rate_limit(
                api_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL_ERROR",
                    "Lỗi tạo chuyến đi.",
                ),
                600,
                rem,
                reset,
            );
        }

        return with_rate_limit(
            api_json(
                StatusCode::CREATED,
                json!({ "tripId": new_trip_id, "addedCount": stops_arr.len() }),
            ),
            600,
            rem,
            reset,
        );
    }

    // append_to_trip
    let target_trip_id = body
        .get("targetTripId")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let target_day_id = body
        .get("targetDayId")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();

    if target_trip_id.is_empty() || target_day_id.is_empty() {
        return with_rate_limit(
            validation_err("Vui lòng chọn chuyến đi đích và ngày đích."),
            600,
            rem,
            reset,
        );
    }

    let target_row =
        sqlx::query("SELECT * FROM trips WHERE id = $1 AND deleted_at IS NULL LIMIT 1")
            .bind(&target_trip_id)
            .fetch_optional(state.pool())
            .await
            .ok()
            .flatten()
            .map(|r| trip_from_row(&r));
    let Some(target_trip) = target_row.filter(|t| !t.is_curated_benchmark) else {
        return with_rate_limit(
            api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Không tìm thấy chuyến đi đích hợp lệ.",
            ),
            600,
            rem,
            reset,
        );
    };

    let m_role =
        sqlx::query("SELECT role FROM trip_members WHERE trip_id = $1 AND user_id = $2 LIMIT 1")
            .bind(&target_trip.id)
            .bind(&user.id)
            .fetch_optional(state.pool())
            .await
            .ok()
            .flatten()
            .and_then(|r| r.try_get::<String, _>("role").ok());

    if !can_edit_trip(&user, &target_trip, m_role.as_deref()) {
        return with_rate_limit(
            api_error(
                StatusCode::FORBIDDEN,
                "FORBIDDEN",
                "Bạn không có quyền thêm điểm dừng vào chuyến đi này.",
            ),
            600,
            rem,
            reset,
        );
    }

    let day_ok = sqlx::query("SELECT id FROM days WHERE id = $1 AND trip_id = $2 LIMIT 1")
        .bind(&target_day_id)
        .bind(&target_trip.id)
        .fetch_optional(state.pool())
        .await
        .ok()
        .flatten()
        .is_some();
    if !day_ok {
        return with_rate_limit(
            api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Ngày được chọn không tồn tại trong chuyến đi đích.",
            ),
            600,
            rem,
            reset,
        );
    }

    let max_pos: i32 =
        sqlx::query("SELECT position FROM stops WHERE day_id = $1 ORDER BY position DESC LIMIT 1")
            .bind(&target_day_id)
            .fetch_optional(state.pool())
            .await
            .ok()
            .flatten()
            .and_then(|r| r.try_get::<i32, _>("position").ok())
            .unwrap_or(-1);

    let mut tx = match state.pool().begin().await {
        Ok(tx) => tx,
        Err(_) => {
            return with_rate_limit(
                api_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL_ERROR",
                    "Lỗi giao dịch.",
                ),
                600,
                rem,
                reset,
            );
        }
    };

    for (i, st) in stops_arr.iter().enumerate() {
        let pid = st
            .get("placeId")
            .and_then(|v| v.as_str())
            .filter(|p| valid_place_ids.contains(*p));
        let _ = sqlx::query(
            r#"
            INSERT INTO stops (
                id, trip_id, day_id, position, place_id, custom_name, start_time,
                duration_min, note, cost, status, lat, lng, version, created_at, updated_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 'todo', $11, $12, 1, now(), now())
            "#,
        )
        .bind(Uuid::new_v4().to_string())
        .bind(&target_trip.id)
        .bind(&target_day_id)
        .bind(max_pos + 1 + i as i32)
        .bind(pid)
        .bind(
            st.get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("Điểm dừng"),
        )
        .bind(
            st.get("startTime")
                .and_then(|v| v.as_str())
                .unwrap_or("09:00"),
        )
        .bind(st.get("durationMin").and_then(|v| v.as_i64()).unwrap_or(90) as i32)
        .bind(st.get("note").and_then(|v| v.as_str()))
        .bind(st.get("cost").and_then(|v| v.as_i64()).map(|n| n as i32))
        .bind(st.get("lat").and_then(|v| v.as_f64()))
        .bind(st.get("lng").and_then(|v| v.as_f64()))
        .execute(&mut *tx)
        .await;
    }

    if tx.commit().await.is_err() {
        return with_rate_limit(
            api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "Lỗi thêm điểm dừng.",
            ),
            600,
            rem,
            reset,
        );
    }

    with_rate_limit(
        api_json(
            StatusCode::CREATED,
            json!({ "tripId": target_trip.id, "addedCount": stops_arr.len() }),
        ),
        600,
        rem,
        reset,
    )
}

async fn handle_fork_trip(state: std::sync::Arc<AppState>, req: Request) -> Response {
    let headers = req.headers().clone();
    let method = req.method().clone();
    let (user, rem, reset) =
        match guard_authenticated(&state, "trips.compare.fork", &headers, &method, true).await {
            Ok(v) => v,
            Err(res) => return res,
        };
    if let Err(res) = assert_verified_user(&user) {
        return with_rate_limit(res, 600, rem, reset);
    }

    let body = match read_json_body(req).await {
        Ok(v) => v,
        Err(res) => return with_rate_limit(res, 600, rem, reset),
    };

    let source_trip_id = body
        .get("sourceTripId")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    if source_trip_id.is_empty() {
        return with_rate_limit(
            validation_err("Thiếu mã chuyến đi cần nhân bản."),
            600,
            rem,
            reset,
        );
    }
    let custom_name = body
        .get("name")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let start_date = body
        .get("startDate")
        .and_then(|v| v.as_str())
        .filter(|s| is_valid_iso_date(s));
    let share_token = body
        .get("shareToken")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| s.len() >= 8);

    let (curated_trips, _, _) = load_curated_catalog(state.pool()).await;
    let mut source_trip = curated_trips.into_iter().find(|t| t.id == source_trip_id);

    if source_trip.is_none() {
        let mut force_hide = HashSet::new();
        let mut authorized_by_share = false;
        if let Some(ref st_raw) = share_token
            && let Ok(Some(link)) = sqlx::query(
                "SELECT trip_id, expires_at, hide_costs FROM share_links WHERE token_hash = $1 AND trip_id = $2 AND revoked_at IS NULL LIMIT 1",
            )
            .bind(hash_token_sha256(st_raw))
            .bind(&source_trip_id)
            .fetch_optional(state.pool())
            .await
        {
            let exp: DateTime<Utc> = link.try_get("expires_at").unwrap_or_else(|_| Utc::now());
            if exp >= Utc::now() {
                authorized_by_share = true;
                if link.try_get::<bool, _>("hide_costs").unwrap_or(true) {
                    force_hide.insert(source_trip_id.clone());
                }
            }
        }

        let row = sqlx::query("SELECT * FROM trips WHERE id = $1 AND deleted_at IS NULL LIMIT 1")
            .bind(&source_trip_id)
            .fetch_optional(state.pool())
            .await
            .ok()
            .flatten()
            .map(|r| trip_from_row(&r));

        let Some(t_row) = row else {
            return with_rate_limit(
                api_error(
                    StatusCode::NOT_FOUND,
                    "NOT_FOUND",
                    "Không tìm thấy lịch trình cần nhân bản.",
                ),
                600,
                rem,
                reset,
            );
        };

        let m_role = sqlx::query(
            "SELECT role FROM trip_members WHERE trip_id = $1 AND user_id = $2 LIMIT 1",
        )
        .bind(&t_row.id)
        .bind(&user.id)
        .fetch_optional(state.pool())
        .await
        .ok()
        .flatten()
        .and_then(|r| r.try_get::<String, _>("role").ok());

        if !authorized_by_share
            && !t_row.is_curated_benchmark
            && !can_view_trip(Some(&user), &t_row, m_role.as_deref())
        {
            return with_rate_limit(
                api_error(
                    StatusCode::FORBIDDEN,
                    "FORBIDDEN",
                    "Bạn không có quyền nhân bản lịch trình này.",
                ),
                600,
                rem,
                reset,
            );
        }

        let hydrated =
            hydrate_db_trips_for_compare(state.pool(), &[t_row], Some(&user.id), &force_hide).await;
        source_trip = hydrated.into_iter().next();
    }

    let Some(resolved) = source_trip else {
        return with_rate_limit(
            api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Không tìm thấy lịch trình cần nhân bản.",
            ),
            600,
            rem,
            reset,
        );
    };

    let new_trip_id = Uuid::new_v4().to_string();
    let new_name = custom_name.unwrap_or_else(|| format!("{} (Bản sao)", resolved.title));

    let all_seed_ids: Vec<String> = resolved
        .days
        .iter()
        .flat_map(|d| d.stops.iter())
        .filter_map(|s| s.seed_place_id.clone())
        .filter(|s| !s.is_empty())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let mut active_place_ids = HashSet::new();
    if !all_seed_ids.is_empty() {
        let rows = sqlx::query("SELECT id FROM places WHERE id = ANY($1) AND is_active = true")
            .bind(&all_seed_ids)
            .fetch_all(state.pool())
            .await
            .unwrap_or_default();
        for r in rows {
            if let Ok(id) = r.try_get::<String, _>("id") {
                active_place_ids.insert(id);
            }
        }
    }

    let budget = if resolved.hide_costs {
        None
    } else {
        resolved
            .estimated_budget_range_vnd
            .as_ref()
            .map(|b| b.per_person_estimate as i32)
    };

    let mut tx = match state.pool().begin().await {
        Ok(tx) => tx,
        Err(_) => {
            return with_rate_limit(
                api_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL_ERROR",
                    "Lỗi giao dịch.",
                ),
                600,
                rem,
                reset,
            );
        }
    };

    let _ = sqlx::query(
        r#"
        INSERT INTO trips (
            id, owner_id, name, start_date, timezone, budget, status, visibility, purpose,
            is_curated_benchmark, hide_costs_in_share, hide_lodging_in_share, forked_from,
            created_at, updated_at
        )
        VALUES ($1, $2, $3, $4, 'Asia/Ho_Chi_Minh', $5, 'planning', 'private', $6, false, true, true, $7, now(), now())
        "#,
    )
    .bind(&new_trip_id)
    .bind(&user.id)
    .bind(&new_name)
    .bind(start_date)
    .bind(budget)
    .bind(&resolved.purpose)
    .bind(&resolved.id)
    .execute(&mut *tx)
    .await;

    let _ = sqlx::query(
        "INSERT INTO trip_members (trip_id, user_id, role, notify, joined_at) VALUES ($1, $2, 'owner', true, now())",
    )
    .bind(&new_trip_id)
    .bind(&user.id)
    .execute(&mut *tx)
    .await;

    for (d_idx, day) in resolved.days.iter().enumerate() {
        let day_id = Uuid::new_v4().to_string();
        let _ = sqlx::query(
            "INSERT INTO days (id, trip_id, position, label, title, created_at, updated_at) VALUES ($1, $2, $3, $4, $5, now(), now())",
        )
        .bind(&day_id)
        .bind(&new_trip_id)
        .bind(d_idx as i32)
        .bind(format!("Ngày {}", day.day_number))
        .bind(&day.theme)
        .execute(&mut *tx)
        .await;

        for (s_idx, st) in day.stops.iter().enumerate() {
            let pid = st
                .seed_place_id
                .as_deref()
                .filter(|p| active_place_ids.contains(*p));
            let cost = if resolved.hide_costs {
                None
            } else {
                st.estimated_cost_vnd.map(|c| c as i32)
            };
            let _ = sqlx::query(
                r#"
                INSERT INTO stops (
                    id, trip_id, day_id, position, place_id, custom_name, start_time,
                    duration_min, note, cost, status, lat, lng, version, created_at, updated_at
                )
                VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 'todo', $11, $12, 1, now(), now())
                "#,
            )
            .bind(Uuid::new_v4().to_string())
            .bind(&new_trip_id)
            .bind(&day_id)
            .bind(s_idx as i32)
            .bind(pid)
            .bind(&st.name)
            .bind(&st.start_time)
            .bind(st.duration_min)
            .bind(&st.notes)
            .bind(cost)
            .bind(st.lat)
            .bind(st.lng)
            .execute(&mut *tx)
            .await;
        }
    }

    if tx.commit().await.is_err() {
        return with_rate_limit(
            api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "Lỗi nhân bản.",
            ),
            600,
            rem,
            reset,
        );
    }

    with_rate_limit(
        api_json(
            StatusCode::CREATED,
            json!({ "tripId": new_trip_id, "name": new_name }),
        ),
        600,
        rem,
        reset,
    )
}
