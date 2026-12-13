use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use axum::body::to_bytes;
use axum::extract::Request;
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, NaiveDate, Utc};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Row, Transaction};
use tokio_stream::StreamExt;
use tokio_stream::wrappers::BroadcastStream;
use uuid::Uuid;

use crate::http::{
    AuthUser, api_error, api_json, apply_rate_limit_headers, apply_security_headers,
    authenticate_request, check_csrf, enforce_rate_limit, require_auth,
};
use crate::state::{AppState, get_state};

const MAX_JSON_BODY_BYTES: usize = 512 * 1024;
const MAX_GUEST_IMPORT_BYTES: usize = 2 * 1024 * 1024;
const DEFAULT_TIMEZONE: &str = "Asia/Ho_Chi_Minh";
const MISSING_SEED_PLACE_ID: &str = "sys-place-py-nui-chop-chai";

static POPULAR_TRIPS_DATASET_JSON: &str = include_str!("../../assets/popular-trips-v1.json");
static POPULAR_TRIPS_CACHE: OnceLock<Value> = OnceLock::new();
static TRIP_PRESENCE: OnceLock<Mutex<HashMap<String, HashMap<String, (Value, std::time::Instant)>>>> =
    OnceLock::new();
const PRESENCE_TTL: std::time::Duration = std::time::Duration::from_secs(90);

fn popular_trips_dataset() -> &'static Value {
    POPULAR_TRIPS_CACHE.get_or_init(|| {
        serde_json::from_str(POPULAR_TRIPS_DATASET_JSON).unwrap_or_else(|_| json!({ "trips": [] }))
    })
}

fn presence_store() -> &'static Mutex<HashMap<String, HashMap<String, (Value, std::time::Instant)>>> {
    TRIP_PRESENCE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn evict_stale_presence(guard: &mut HashMap<String, HashMap<String, (Value, std::time::Instant)>>) {
    let now = std::time::Instant::now();
    guard.retain(|_, trip_map| {
        trip_map.retain(|_, (_, seen_at)| now.duration_since(*seen_at) <= PRESENCE_TTL);
        !trip_map.is_empty()
    });
}

fn heartbeat_presence(trip_id: &str, user: &AuthUser) -> Vec<Value> {
    let mut guard = presence_store().lock().unwrap_or_else(|e| e.into_inner());
    evict_stale_presence(&mut guard);
    let now = std::time::Instant::now();
    let trip_map = guard.entry(trip_id.to_string()).or_default();
    trip_map.insert(
        user.id.clone(),
        (
            json!({
                "userId": user.id,
                "displayName": user.display_name,
                "username": user.email.split('@').next().unwrap_or(""),
                "avatarUrl": user.avatar_url,
                "lastSeenAt": Utc::now().to_rfc3339(),
            }),
            now,
        ),
    );
    trip_map.values().map(|(v, _)| v.clone()).collect()
}

fn remove_presence(trip_id: &str, user_id: &str) -> Vec<Value> {
    let mut guard = presence_store().lock().unwrap_or_else(|e| e.into_inner());
    evict_stale_presence(&mut guard);
    let members = if let Some(trip_map) = guard.get_mut(trip_id) {
        trip_map.remove(user_id);
        trip_map.values().map(|(v, _)| v.clone()).collect()
    } else {
        Vec::new()
    };
    guard.retain(|_, trip_map| !trip_map.is_empty());
    members
}

fn normalize_route_key(route_key: &str) -> String {
    route_key.replace(":id", "{id}")
}

pub async fn handle(route_key: &str, params: HashMap<String, String>, req: Request) -> Response {
    let normalized = normalize_route_key(route_key);
    let trip_id = params.get("id").cloned().unwrap_or_default();

    match normalized.as_str() {
        "GET /api/trips" => handle_list_trips(req).await,
        "POST /api/trips" => handle_create_trip(req).await,
        "GET /api/trips/public" => handle_list_public_trips(req).await,
        "GET /api/trips/public/{id}" => handle_get_public_trip_detail(req, &trip_id).await,
        "GET /api/trips/public/{id}/og" => handle_get_public_trip_og(req, &trip_id).await,
        "GET /api/trips/{id}" => handle_get_trip_detail(req, &trip_id).await,
        "PATCH /api/trips/{id}" => handle_update_trip(req, &trip_id).await,
        "DELETE /api/trips/{id}" => handle_delete_trip(req, &trip_id).await,
        "POST /api/trips/{id}/complete" => handle_complete_trip(req, &trip_id).await,
        "POST /api/trips/{id}/duplicate" => handle_duplicate_trip(req, &trip_id).await,
        "POST /api/trips/{id}/fork" => handle_fork_trip(req, &trip_id).await,
        "GET /api/trips/{id}/activity" => handle_list_activity(req, &trip_id).await,
        "GET /api/trips/{id}/events" => handle_trip_events(req, &trip_id).await,
        "POST /api/trips/{id}/notify" => handle_notify_trip_members(req, &trip_id).await,
        "POST /api/trips/{id}/presence" => handle_presence_heartbeat(req, &trip_id).await,
        "DELETE /api/trips/{id}/presence" => handle_presence_leave(req, &trip_id).await,
        "GET /api/trips/{id}/recommendations" => handle_trip_recommendations(req, &trip_id).await,
        "GET /api/trips/{id}/poster" => handle_trip_poster(req, &trip_id).await,
        "GET /api/trips/{id}/export.ics" => handle_trip_export_ics(req, &trip_id).await,
        "POST /api/import/guest" => handle_import_guest(req).await,
        _ => api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Không tìm thấy tuyến API chuyến đi.",
        ),
    }
}

fn with_rl_headers(mut res: Response, limit: u32, rl: (u32, u64)) -> Response {
    apply_rate_limit_headers(res.headers_mut(), limit, rl.0, rl.1);
    res
}

fn require_verified(user: &AuthUser) -> Result<(), Response> {
    if !user.email_verified {
        return Err(api_error(
            StatusCode::FORBIDDEN,
            "EMAIL_NOT_VERIFIED",
            "Vui lòng xác minh email trước khi thực hiện thao tác này.",
        ));
    }
    Ok(())
}

async fn read_json_body(req: Request, max_bytes: usize) -> Result<(HeaderMap, Value), Response> {
    let (parts, body) = req.into_parts();
    let bytes = to_bytes(body, max_bytes).await.map_err(|_| {
        api_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "PAYLOAD_TOO_LARGE",
            "Dữ liệu gửi lên vượt quá giới hạn cho phép.",
        )
    })?;
    if bytes.is_empty() {
        return Ok((parts.headers, Value::Object(Map::new())));
    }
    let val: Value = serde_json::from_slice(&bytes).map_err(|_| {
        api_error(
            StatusCode::BAD_REQUEST,
            "INVALID_JSON",
            "Dữ liệu JSON không hợp lệ.",
        )
    })?;
    Ok((parts.headers, val))
}

fn reject_sensitive_fields(body: &Value, forbidden: &[&str]) -> Result<(), Response> {
    if let Some(obj) = body.as_object() {
        for key in forbidden {
            if obj.contains_key(*key) {
                return Err(api_error(
                    StatusCode::FORBIDDEN,
                    "FORBIDDEN_FIELD",
                    "Trường dữ liệu không được phép chỉnh sửa.",
                ));
            }
        }
    }
    Ok(())
}

fn parse_query_params(uri: &axum::http::Uri) -> HashMap<String, String> {
    let mut map = HashMap::new();
    if let Some(q) = uri.query() {
        for (k, v) in url::form_urlencoded::parse(q.as_bytes()) {
            map.insert(k.into_owned(), v.into_owned());
        }
    }
    map
}

fn sha256_hex(input: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    hex::encode(hasher.finalize())
}

fn constant_time_eq(a: &str, b: &str) -> bool {
    let ba = a.as_bytes();
    let bb = b.as_bytes();
    if ba.len() != bb.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in ba.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn haversine_km(lat1: f64, lng1: f64, lat2: f64, lng2: f64) -> f64 {
    let r = 6371.0_f64;
    let d_lat = (lat2 - lat1).to_radians();
    let d_lng = (lng2 - lng1).to_radians();
    let a = (d_lat / 2.0).sin().powi(2)
        + lat1.to_radians().cos() * lat2.to_radians().cos() * (d_lng / 2.0).sin().powi(2);
    let c = 2.0 * a.sqrt().atan2((1.0 - a).sqrt());
    r * c
}

fn add_days_ymd(ymd: &str, offset: i64) -> Option<String> {
    let date = NaiveDate::parse_from_str(ymd, "%Y-%m-%d").ok()?;
    let next = date.checked_add_signed(chrono::Duration::days(offset))?;
    Some(next.format("%Y-%m-%d").to_string())
}

fn normalize_vietnamese_search(input: &str) -> String {
    let lower = input.to_lowercase();
    let mut out = String::with_capacity(lower.len());
    for ch in lower.chars() {
        let mapped = match ch {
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
            c if c.is_ascii_alphanumeric() || c.is_whitespace() => c,
            _ => ' ',
        };
        out.push(mapped);
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn purpose_label_vi(purpose: &str) -> &'static str {
    match purpose {
        "resort" => "Nghỉ dưỡng",
        "backpacking" => "Phượt",
        "group_hangout" => "Đi chơi nhóm",
        _ => "Ngắm cảnh",
    }
}

fn parse_purpose_alias(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "resort" | "nghi-duong" => Some("resort"),
        "backpacking" | "phuot" => Some("backpacking"),
        "group_hangout" | "group-hangout" | "nhom-ban" => Some("group_hangout"),
        "sightseeing" | "ngam-canh" => Some("sightseeing"),
        _ => None,
    }
}

fn destination_label_vi(slug: &str) -> Option<&'static str> {
    match slug {
        "phan-thiet" => Some("Phan Thiết – Mũi Né"),
        "vung-tau" => Some("Vũng Tàu – Hồ Tràm"),
        "da-lat" => Some("Đà Lạt"),
        _ => None,
    }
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

fn resolve_stop_category(stop_category: Option<&str>, place_category: Option<&str>) -> String {
    stop_category
        .or(place_category)
        .unwrap_or("hoat-dong")
        .to_string()
}

fn redact_trip_for_share(mut trip: Value, hide_costs: bool, hide_lodging: bool) -> Value {
    if hide_costs && let Some(obj) = trip.as_object_mut() {
        obj.insert("budget".to_string(), Value::Null);
    }
    if let Some(days_arr) = trip.get_mut("days").and_then(|v| v.as_array_mut()) {
        for day in days_arr {
            if let Some(stops_arr) = day.get_mut("stops").and_then(|v| v.as_array_mut()) {
                for stop in stops_arr {
                    let stop_cat = stop.get("category").and_then(|v| v.as_str());
                    let place_cat = stop
                        .get("place")
                        .and_then(|p| p.get("category"))
                        .and_then(|v| v.as_str());
                    let is_lodging = resolve_stop_category(stop_cat, place_cat) == "luu-tru";
                    let hide_this_lodging = hide_lodging && is_lodging;

                    if let Some(sobj) = stop.as_object_mut() {
                        if hide_costs {
                            sobj.insert("cost".to_string(), Value::Null);
                        }
                        if hide_this_lodging {
                            for field in [
                                "note",
                                "lat",
                                "lng",
                                "mapUrl",
                                "originName",
                                "originMapUrl",
                                "originLat",
                                "originLng",
                                "destinationName",
                                "photoTips",
                                "trendIdea",
                                "referenceUrl",
                                "personalReview",
                                "personalRating",
                            ] {
                                sobj.insert(field.to_string(), Value::Null);
                            }
                            sobj.insert(
                                "customName".to_string(),
                                Value::String("Địa điểm lưu trú (đã ẩn chi tiết)".to_string()),
                            );
                        }
                        if let Some(place_obj) =
                            sobj.get_mut("place").and_then(|p| p.as_object_mut())
                        {
                            if hide_costs {
                                place_obj.insert("priceRange".to_string(), Value::Null);
                            }
                            if hide_this_lodging {
                                let area = place_obj
                                    .get("area")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("")
                                    .to_string();
                                place_obj.insert(
                                    "name".to_string(),
                                    Value::String("Địa điểm lưu trú (đã ẩn chi tiết)".to_string()),
                                );
                                place_obj.insert(
                                    "description".to_string(),
                                    Value::String(String::new()),
                                );
                                place_obj.insert("mapQuery".to_string(), Value::String(area));
                                place_obj.insert("note".to_string(), Value::Null);
                                place_obj.insert("lat".to_string(), Value::Null);
                                place_obj.insert("lng".to_string(), Value::Null);
                            }
                        }
                    }
                }
            }
        }
    }
    trip
}

#[derive(Debug, Clone)]
struct TripRowData {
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
    share_token_hash: Option<String>,
    hide_costs_in_share: bool,
    hide_lodging_in_share: bool,
    forked_from: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

fn trip_from_row(row: &sqlx::postgres::PgRow) -> Result<TripRowData, sqlx::Error> {
    Ok(TripRowData {
        id: row.try_get("id")?,
        owner_id: row.try_get("owner_id")?,
        name: row.try_get("name")?,
        start_date: row.try_get("start_date")?,
        departure: row.try_get("departure")?,
        timezone: row.try_get("timezone")?,
        budget: row.try_get("budget")?,
        status: row.try_get("status")?,
        visibility: row.try_get("visibility")?,
        purpose: row.try_get("purpose")?,
        is_curated_benchmark: row.try_get("is_curated_benchmark")?,
        curated_meta_json: row.try_get("curated_meta_json")?,
        share_token_hash: row.try_get("share_token_hash")?,
        hide_costs_in_share: row.try_get("hide_costs_in_share")?,
        hide_lodging_in_share: row.try_get("hide_lodging_in_share")?,
        forked_from: row.try_get("forked_from")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

fn resolve_trip_role(
    actor: Option<&AuthUser>,
    trip: &TripRowData,
    membership_role: Option<&str>,
) -> String {
    let Some(u) = actor else {
        return "guest".to_string();
    };
    if trip.owner_id == u.id {
        return "owner".to_string();
    }
    if let Some(r) = membership_role
        && matches!(r, "owner" | "editor" | "viewer")
    {
        return r.to_string();
    }
    "stranger".to_string()
}

fn can_view_trip(
    actor: Option<&AuthUser>,
    trip: &TripRowData,
    membership_role: Option<&str>,
) -> bool {
    if trip.visibility == "public" {
        return true;
    }
    let eff = resolve_trip_role(actor, trip, membership_role);
    if matches!(eff.as_str(), "owner" | "editor" | "viewer") {
        return true;
    }
    actor.is_some_and(|u| u.role == "admin")
}

fn can_edit_trip(actor: &AuthUser, trip: &TripRowData, membership_role: Option<&str>) -> bool {
    if !actor.email_verified {
        return false;
    }
    let eff = resolve_trip_role(Some(actor), trip, membership_role);
    matches!(eff.as_str(), "owner" | "editor")
}

fn can_manage_trip(actor: &AuthUser, trip: &TripRowData, membership_role: Option<&str>) -> bool {
    if !actor.email_verified {
        return false;
    }
    let eff = resolve_trip_role(Some(actor), trip, membership_role);
    eff == "owner"
}

fn can_subscribe_trip_events(
    actor: &AuthUser,
    trip: &TripRowData,
    membership_role: Option<&str>,
) -> bool {
    let eff = resolve_trip_role(Some(actor), trip, membership_role);
    if matches!(eff.as_str(), "owner" | "editor" | "viewer") {
        return true;
    }
    actor.role == "admin"
}

async fn load_scoped_trip(
    state: &AppState,
    trip_id: &str,
    actor: Option<&AuthUser>,
) -> Result<(TripRowData, Option<String>), Response> {
    if let Some(user) = actor {
        let row = sqlx::query(
            r#"
            SELECT t.id, t.owner_id, t.name, t.start_date, t.departure, t.timezone, t.budget,
                   t.status, t.visibility, t.purpose, t.is_curated_benchmark, t.curated_meta_json,
                   t.share_token_hash, t.hide_costs_in_share, t.hide_lodging_in_share,
                   t.forked_from, t.created_at, t.updated_at, tm.role AS member_role
            FROM trips t
            LEFT JOIN trip_members tm ON tm.trip_id = t.id AND tm.user_id = $2
            WHERE t.id = $1 AND t.deleted_at IS NULL
            LIMIT 1
            "#,
        )
        .bind(trip_id)
        .bind(&user.id)
        .fetch_optional(state.pool())
        .await
        .map_err(|_| {
            api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "DB_ERROR",
                "Lỗi cơ sở dữ liệu.",
            )
        })?;

        let Some(r) = row else {
            return Err(api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Không tìm thấy chuyến đi.",
            ));
        };
        let trip = trip_from_row(&r).map_err(|_| {
            api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "DB_ERROR",
                "Lỗi đọc dữ liệu chuyến đi.",
            )
        })?;
        let member_role: Option<String> = r.try_get("member_role").ok().flatten();
        let membership_role = if trip.owner_id == user.id {
            Some("owner".to_string())
        } else {
            member_role
        };
        if !can_view_trip(Some(user), &trip, membership_role.as_deref()) {
            return Err(api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Không tìm thấy chuyến đi.",
            ));
        }
        Ok((trip, membership_role))
    } else {
        let row = sqlx::query(
            r#"
            SELECT id, owner_id, name, start_date, departure, timezone, budget,
                   status, visibility, purpose, is_curated_benchmark, curated_meta_json,
                   share_token_hash, hide_costs_in_share, hide_lodging_in_share,
                   forked_from, created_at, updated_at
            FROM trips
            WHERE id = $1 AND deleted_at IS NULL
            LIMIT 1
            "#,
        )
        .bind(trip_id)
        .fetch_optional(state.pool())
        .await
        .map_err(|_| {
            api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "DB_ERROR",
                "Lỗi cơ sở dữ liệu.",
            )
        })?;

        let Some(r) = row else {
            return Err(api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Không tìm thấy chuyến đi.",
            ));
        };
        let trip = trip_from_row(&r).map_err(|_| {
            api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "DB_ERROR",
                "Lỗi đọc dữ liệu chuyến đi.",
            )
        })?;
        if !can_view_trip(None, &trip, None) {
            return Err(api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Không tìm thấy chuyến đi.",
            ));
        }
        Ok((trip, None))
    }
}

fn place_row_to_dto(row: &sqlx::postgres::PgRow) -> Result<Value, sqlx::Error> {
    let created_at: DateTime<Utc> = row.try_get("created_at")?;
    let updated_at: DateTime<Utc> = row.try_get("updated_at")?;
    let tags: Value = row.try_get("tags").unwrap_or_else(|_| json!([]));
    Ok(json!({
        "id": row.try_get::<String, _>("id")?,
        "regionId": row.try_get::<String, _>("region_id")?,
        "ownerId": row.try_get::<Option<String>, _>("owner_id")?,
        "scope": row.try_get::<String, _>("scope")?,
        "name": row.try_get::<String, _>("name")?,
        "area": row.try_get::<String, _>("area")?,
        "category": row.try_get::<String, _>("category")?,
        "description": row.try_get::<String, _>("description")?,
        "mapQuery": row.try_get::<String, _>("map_query")?,
        "priceRange": row.try_get::<Option<String>, _>("price_range")?,
        "bestTime": row.try_get::<Option<String>, _>("best_time")?,
        "durationMin": row.try_get::<i32, _>("duration_min")?,
        "tags": tags,
        "hot": row.try_get::<bool, _>("hot")?,
        "note": row.try_get::<Option<String>, _>("note")?,
        "lat": row.try_get::<Option<f64>, _>("lat")?,
        "lng": row.try_get::<Option<f64>, _>("lng")?,
        "forkedFrom": row.try_get::<Option<String>, _>("forked_from")?,
        "likesCount": row.try_get::<i32, _>("likes_count").unwrap_or(0),
        "createdAt": created_at.to_rfc3339(),
        "updatedAt": updated_at.to_rfc3339(),
    }))
}

async fn hydrate_trip_detail(
    state: &AppState,
    trip: &TripRowData,
    actor: Option<&AuthUser>,
    membership_role: Option<&str>,
    include_member_count: bool,
) -> Result<Value, Response> {
    let day_rows = sqlx::query(
        r#"
        SELECT id, trip_id, position, label, title, date
        FROM days
        WHERE trip_id = $1
        ORDER BY position ASC
        "#,
    )
    .bind(&trip.id)
    .fetch_all(state.pool())
    .await
    .map_err(|_| {
        api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "DB_ERROR",
            "Lỗi tải danh sách ngày.",
        )
    })?;

    let stop_rows = sqlx::query(
        r#"
        SELECT id, trip_id, day_id, position, place_id, custom_name, category, start_time,
               duration_min, note, cost, status, checked_in_at, checked_in_by,
               lat, lng, map_url, origin_name, origin_map_url, origin_lat, origin_lng,
               destination_name, transport_mode, photo_tips, trend_idea, reference_url,
               personal_review, personal_rating, version, created_at, updated_at
        FROM stops
        WHERE trip_id = $1
        ORDER BY position ASC, start_time ASC
        "#,
    )
    .bind(&trip.id)
    .fetch_all(state.pool())
    .await
    .map_err(|_| {
        api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "DB_ERROR",
            "Lỗi tải điểm dừng.",
        )
    })?;

    let member_count = if include_member_count {
        let member_rows = sqlx::query("SELECT user_id FROM trip_members WHERE trip_id = $1")
            .bind(&trip.id)
            .fetch_all(state.pool())
            .await
            .unwrap_or_default();
        let mut set: HashSet<String> = member_rows
            .iter()
            .filter_map(|r| r.try_get::<String, _>("user_id").ok())
            .collect();
        set.insert(trip.owner_id.clone());
        Some(set.len())
    } else {
        None
    };

    let place_ids: Vec<String> = stop_rows
        .iter()
        .filter_map(|r| r.try_get::<Option<String>, _>("place_id").ok().flatten())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();

    let mut place_map: HashMap<String, Value> = HashMap::new();
    if !place_ids.is_empty() {
        let place_rows = sqlx::query(
            r#"
            SELECT id, region_id, owner_id, scope, name, area, category, description,
                   map_query, price_range, best_time, duration_min, tags, hot, note,
                   lat, lng, forked_from, likes_count, created_at, updated_at
            FROM places
            WHERE id = ANY($1)
            "#,
        )
        .bind(&place_ids)
        .fetch_all(state.pool())
        .await
        .unwrap_or_default();
        for pr in &place_rows {
            if let (Ok(id), Ok(dto)) = (pr.try_get::<String, _>("id"), place_row_to_dto(pr)) {
                place_map.insert(id, dto);
            }
        }
    }

    let mut stops_by_day: HashMap<String, Vec<Value>> = HashMap::new();
    for sr in &stop_rows {
        let day_id: String = sr.try_get("day_id").unwrap_or_default();
        let place_id: Option<String> = sr.try_get("place_id").ok().flatten();
        let checked_in_at: Option<DateTime<Utc>> = sr.try_get("checked_in_at").ok().flatten();
        let created_at: DateTime<Utc> = sr.try_get("created_at").unwrap_or_else(|_| Utc::now());
        let updated_at: DateTime<Utc> = sr.try_get("updated_at").unwrap_or_else(|_| Utc::now());
        let place_val = place_id
            .as_ref()
            .and_then(|pid| place_map.get(pid))
            .cloned()
            .unwrap_or(Value::Null);

        let stop_dto = json!({
            "id": sr.try_get::<String, _>("id").unwrap_or_default(),
            "tripId": sr.try_get::<String, _>("trip_id").unwrap_or_default(),
            "dayId": day_id,
            "position": sr.try_get::<i32, _>("position").unwrap_or(0),
            "placeId": place_id,
            "customName": sr.try_get::<Option<String>, _>("custom_name").ok().flatten(),
            "category": sr.try_get::<Option<String>, _>("category").ok().flatten(),
            "startTime": sr.try_get::<String, _>("start_time").unwrap_or_default(),
            "durationMin": sr.try_get::<i32, _>("duration_min").unwrap_or(60),
            "note": sr.try_get::<Option<String>, _>("note").ok().flatten(),
            "cost": sr.try_get::<Option<i32>, _>("cost").ok().flatten(),
            "status": sr.try_get::<String, _>("status").unwrap_or_else(|_| "todo".to_string()),
            "checkedInAt": checked_in_at.map(|d| d.to_rfc3339()),
            "checkedInBy": sr.try_get::<Option<String>, _>("checked_in_by").ok().flatten(),
            "lat": sr.try_get::<Option<f64>, _>("lat").ok().flatten(),
            "lng": sr.try_get::<Option<f64>, _>("lng").ok().flatten(),
            "mapUrl": sr.try_get::<Option<String>, _>("map_url").ok().flatten(),
            "originName": sr.try_get::<Option<String>, _>("origin_name").ok().flatten(),
            "originMapUrl": sr.try_get::<Option<String>, _>("origin_map_url").ok().flatten(),
            "originLat": sr.try_get::<Option<f64>, _>("origin_lat").ok().flatten(),
            "originLng": sr.try_get::<Option<f64>, _>("origin_lng").ok().flatten(),
            "destinationName": sr.try_get::<Option<String>, _>("destination_name").ok().flatten(),
            "transportMode": sr.try_get::<Option<String>, _>("transport_mode").ok().flatten(),
            "photoTips": sr.try_get::<Option<String>, _>("photo_tips").ok().flatten(),
            "trendIdea": sr.try_get::<Option<String>, _>("trend_idea").ok().flatten(),
            "referenceUrl": sr.try_get::<Option<String>, _>("reference_url").ok().flatten(),
            "personalReview": sr.try_get::<Option<String>, _>("personal_review").ok().flatten(),
            "personalRating": sr.try_get::<Option<i32>, _>("personal_rating").ok().flatten(),
            "version": sr.try_get::<i32, _>("version").unwrap_or(1),
            "createdAt": created_at.to_rfc3339(),
            "updatedAt": updated_at.to_rfc3339(),
            "place": place_val,
        });
        stops_by_day.entry(day_id).or_default().push(stop_dto);
    }

    let day_dtos: Vec<Value> = day_rows
        .iter()
        .map(|dr| {
            let id: String = dr.try_get("id").unwrap_or_default();
            let stops = stops_by_day.remove(&id).unwrap_or_default();
            json!({
                "id": id,
                "tripId": dr.try_get::<String, _>("trip_id").unwrap_or_default(),
                "position": dr.try_get::<i32, _>("position").unwrap_or(0),
                "label": dr.try_get::<String, _>("label").unwrap_or_default(),
                "title": dr.try_get::<String, _>("title").unwrap_or_default(),
                "date": dr.try_get::<Option<String>, _>("date").ok().flatten(),
                "stops": stops,
            })
        })
        .collect();

    let eff = resolve_trip_role(actor, trip, membership_role);
    let role = if eff == "owner" || eff == "editor" {
        eff.clone()
    } else {
        "viewer".to_string()
    };

    let mut obj = Map::new();
    obj.insert("id".to_string(), Value::String(trip.id.clone()));
    obj.insert("ownerId".to_string(), Value::String(trip.owner_id.clone()));
    obj.insert("name".to_string(), Value::String(trip.name.clone()));
    obj.insert(
        "startDate".to_string(),
        trip.start_date
            .clone()
            .map(Value::String)
            .unwrap_or(Value::Null),
    );
    obj.insert(
        "departure".to_string(),
        trip.departure
            .clone()
            .map(Value::String)
            .unwrap_or(Value::Null),
    );
    obj.insert("timezone".to_string(), Value::String(trip.timezone.clone()));
    obj.insert(
        "budget".to_string(),
        trip.budget.map(|b| json!(b)).unwrap_or(Value::Null),
    );
    obj.insert("status".to_string(), Value::String(trip.status.clone()));
    obj.insert(
        "visibility".to_string(),
        Value::String(trip.visibility.clone()),
    );
    obj.insert(
        "hideCostsInShare".to_string(),
        Value::Bool(trip.hide_costs_in_share),
    );
    obj.insert("role".to_string(), Value::String(role));
    if let Some(mc) = member_count {
        obj.insert("memberCount".to_string(), json!(mc));
    }
    obj.insert(
        "forkedFrom".to_string(),
        trip.forked_from
            .clone()
            .map(Value::String)
            .unwrap_or(Value::Null),
    );
    obj.insert("days".to_string(), Value::Array(day_dtos));
    obj.insert(
        "createdAt".to_string(),
        Value::String(trip.created_at.to_rfc3339()),
    );
    obj.insert(
        "updatedAt".to_string(),
        Value::String(trip.updated_at.to_rfc3339()),
    );

    Ok(Value::Object(obj))
}

async fn record_trip_activity(
    pool: &sqlx::PgPool,
    trip_id: &str,
    actor_id: Option<&str>,
    event_type: &str,
    summary: &str,
    payload: Value,
) -> Option<(i32, Value)> {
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
    .ok()??;

    let seq: i32 = row.try_get("seq").ok()?;
    let created_at: DateTime<Utc> = row.try_get("created_at").ok()?;
    let dto = json!({
        "seq": seq,
        "id": id,
        "tripId": trip_id,
        "actorId": actor_id,
        "actorDisplayName": Value::Null,
        "eventType": event_type,
        "summary": summary,
        "payload": payload,
        "createdAt": created_at.to_rfc3339(),
    });
    Some((seq, dto))
}

// ─── Route 1: GET /api/trips ──────────────────────────────────────────────────

async fn handle_list_trips(req: Request) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    let rl = match enforce_rate_limit(&state, "trip.list", &headers, 600, 60).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let user = match require_auth(&state, &headers).await {
        Ok(u) => u,
        Err(resp) => return with_rl_headers(resp, 600, rl),
    };

    let member_rows = sqlx::query("SELECT trip_id, role FROM trip_members WHERE user_id = $1")
        .bind(&user.id)
        .fetch_all(state.pool())
        .await
        .unwrap_or_default();

    let mut role_by_trip: HashMap<String, String> = HashMap::new();
    let mut member_trip_ids: Vec<String> = Vec::new();
    for mr in &member_rows {
        if let (Ok(tid), Ok(role)) = (
            mr.try_get::<String, _>("trip_id"),
            mr.try_get::<String, _>("role"),
        ) {
            role_by_trip.insert(tid.clone(), role);
            member_trip_ids.push(tid);
        }
    }

    let trip_rows = if member_trip_ids.is_empty() {
        sqlx::query(
            r#"
            SELECT id, owner_id, name, start_date, departure, timezone, budget,
                   status, visibility, purpose, is_curated_benchmark, curated_meta_json,
                   share_token_hash, hide_costs_in_share, hide_lodging_in_share,
                   forked_from, created_at, updated_at
            FROM trips
            WHERE deleted_at IS NULL AND owner_id = $1
            ORDER BY updated_at DESC
            "#,
        )
        .bind(&user.id)
        .fetch_all(state.pool())
        .await
    } else {
        sqlx::query(
            r#"
            SELECT id, owner_id, name, start_date, departure, timezone, budget,
                   status, visibility, purpose, is_curated_benchmark, curated_meta_json,
                   share_token_hash, hide_costs_in_share, hide_lodging_in_share,
                   forked_from, created_at, updated_at
            FROM trips
            WHERE deleted_at IS NULL AND (owner_id = $1 OR id = ANY($2))
            ORDER BY updated_at DESC
            "#,
        )
        .bind(&user.id)
        .bind(&member_trip_ids)
        .fetch_all(state.pool())
        .await
    };

    let trip_rows = match trip_rows {
        Ok(rows) => rows,
        Err(_) => {
            return with_rl_headers(
                api_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "DB_ERROR",
                    "Không thể tải danh sách chuyến đi.",
                ),
                600,
                rl,
            );
        }
    };

    if trip_rows.is_empty() {
        return with_rl_headers(api_json(StatusCode::OK, json!({ "trips": [] })), 600, rl);
    }

    let trips_data: Vec<TripRowData> = trip_rows
        .iter()
        .filter_map(|r| trip_from_row(r).ok())
        .collect();
    let trip_ids: Vec<String> = trips_data.iter().map(|t| t.id.clone()).collect();

    let day_rows = sqlx::query(
        "SELECT id, trip_id, position FROM days WHERE trip_id = ANY($1) ORDER BY position ASC",
    )
    .bind(&trip_ids)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default();

    let stop_rows = sqlx::query(
        "SELECT id, trip_id, day_id, position, status, cost, place_id FROM stops WHERE trip_id = ANY($1) ORDER BY position ASC",
    )
    .bind(&trip_ids)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default();

    let place_ids: Vec<String> = stop_rows
        .iter()
        .filter_map(|r| r.try_get::<Option<String>, _>("place_id").ok().flatten())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();

    let mut place_coords: HashMap<String, (f64, f64)> = HashMap::new();
    if !place_ids.is_empty() {
        let place_rows = sqlx::query("SELECT id, lat, lng FROM places WHERE id = ANY($1)")
            .bind(&place_ids)
            .fetch_all(state.pool())
            .await
            .unwrap_or_default();
        for pr in &place_rows {
            if let (Ok(id), Ok(Some(lat)), Ok(Some(lng))) = (
                pr.try_get::<String, _>("id"),
                pr.try_get::<Option<f64>, _>("lat"),
                pr.try_get::<Option<f64>, _>("lng"),
            ) {
                place_coords.insert(id, (lat, lng));
            }
        }
    }

    let mut day_pos_by_id: HashMap<String, i32> = HashMap::new();
    let mut day_counts: HashMap<String, usize> = HashMap::new();
    for dr in &day_rows {
        if let (Ok(id), Ok(tid), Ok(pos)) = (
            dr.try_get::<String, _>("id"),
            dr.try_get::<String, _>("trip_id"),
            dr.try_get::<i32, _>("position"),
        ) {
            day_pos_by_id.insert(id, pos);
            *day_counts.entry(tid).or_insert(0) += 1;
        }
    }

    struct TripStatsAcc {
        total_stops: usize,
        completed_stops: usize,
        total_cost: i64,
        coord_stops: Vec<(i32, i32, f64, f64)>,
    }
    let mut stats: HashMap<String, TripStatsAcc> = HashMap::new();
    for sr in &stop_rows {
        let tid: String = sr.try_get("trip_id").unwrap_or_default();
        let did: String = sr.try_get("day_id").unwrap_or_default();
        let pos: i32 = sr.try_get("position").unwrap_or(0);
        let status: String = sr.try_get("status").unwrap_or_default();
        let cost: Option<i32> = sr.try_get("cost").ok().flatten();
        let pid: Option<String> = sr.try_get("place_id").ok().flatten();

        let acc = stats.entry(tid).or_insert(TripStatsAcc {
            total_stops: 0,
            completed_stops: 0,
            total_cost: 0,
            coord_stops: Vec::new(),
        });
        acc.total_stops += 1;
        if status == "done" {
            acc.completed_stops += 1;
        }
        if let Some(c) = cost {
            acc.total_cost += i64::from(c);
        }
        if status != "skipped"
            && let Some(pid_str) = pid
            && let Some(&(lat, lng)) = place_coords.get(&pid_str)
        {
            let dpos = *day_pos_by_id.get(&did).unwrap_or(&0);
            acc.coord_stops.push((dpos, pos, lat, lng));
        }
    }

    let summaries: Vec<Value> = trips_data
        .iter()
        .map(|t| {
            let acc = stats.remove(&t.id);
            let (total_stops, completed_stops, total_cost, mut coord_stops) = match acc {
                Some(a) => (
                    a.total_stops,
                    a.completed_stops,
                    a.total_cost,
                    a.coord_stops,
                ),
                None => (0, 0, 0, Vec::new()),
            };
            let estimated_distance_km = if coord_stops.len() >= 2 {
                coord_stops.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
                let mut km = 0.0_f64;
                for i in 1..coord_stops.len() {
                    km += haversine_km(
                        coord_stops[i - 1].2,
                        coord_stops[i - 1].3,
                        coord_stops[i].2,
                        coord_stops[i].3,
                    );
                }
                Some((km * 10.0).round() / 10.0)
            } else {
                None
            };
            let role = if t.owner_id == user.id {
                "owner".to_string()
            } else {
                role_by_trip
                    .get(&t.id)
                    .cloned()
                    .unwrap_or_else(|| "viewer".to_string())
            };
            json!({
                "id": t.id,
                "ownerId": t.owner_id,
                "name": t.name,
                "startDate": t.start_date,
                "departure": t.departure,
                "timezone": t.timezone,
                "budget": t.budget,
                "status": t.status,
                "visibility": t.visibility,
                "role": role,
                "dayCount": day_counts.get(&t.id).copied().unwrap_or(0),
                "totalStops": total_stops,
                "completedStops": completed_stops,
                "totalCost": total_cost,
                "estimatedDistanceKm": estimated_distance_km,
                "forkedFrom": t.forked_from,
                "createdAt": t.created_at.to_rfc3339(),
                "updatedAt": t.updated_at.to_rfc3339(),
            })
        })
        .collect();

    with_rl_headers(
        api_json(StatusCode::OK, json!({ "trips": summaries })),
        600,
        rl,
    )
}

// ─── Route 2: POST /api/trips ─────────────────────────────────────────────────

async fn handle_create_trip(req: Request) -> Response {
    let state = get_state().await;
    let headers_clone = req.headers().clone();
    if let Err(resp) = check_csrf(&headers_clone, req.method(), &state.config.web_app_url) {
        return resp;
    }
    let rl = match enforce_rate_limit(&state, "trip.create", &headers_clone, 120, 60).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let user = match require_auth(&state, &headers_clone).await {
        Ok(u) => u,
        Err(resp) => return with_rl_headers(resp, 120, rl),
    };
    if let Err(resp) = require_verified(&user) {
        return with_rl_headers(resp, 120, rl);
    }

    let (_, body) = match read_json_body(req, MAX_JSON_BODY_BYTES).await {
        Ok(v) => v,
        Err(resp) => return with_rl_headers(resp, 120, rl),
    };
    if let Err(resp) = reject_sensitive_fields(&body, &["role", "ownerId", "version"]) {
        return with_rl_headers(resp, 120, rl);
    }

    let name = body
        .get("name")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    if name.is_empty() || name.chars().count() > 160 {
        return with_rl_headers(
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Vui lòng nhập tên chuyến đi.",
            ),
            120,
            rl,
        );
    }

    let day_count = match body.get("dayCount") {
        None | Some(Value::Null) => 3_i64,
        Some(v) => v
            .as_i64()
            .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
            .unwrap_or(0),
    };
    if !(1..=30).contains(&day_count) {
        return with_rl_headers(
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                if day_count < 1 {
                    "Tối thiểu 1 ngày."
                } else {
                    "Tối đa 30 ngày."
                },
            ),
            120,
            rl,
        );
    }

    let start_date: Option<String> = body
        .get("startDate")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let departure: Option<String> = body
        .get("departure")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let timezone: String = body
        .get("timezone")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_TIMEZONE.to_string());
    let budget: Option<i32> = body
        .get("budget")
        .and_then(|v| v.as_i64())
        .and_then(|b| i32::try_from(b).ok())
        .filter(|&b| b >= 0);

    let trip_id = Uuid::new_v4().to_string();
    let mut tx: Transaction<'_, Postgres> = match state.pool().begin().await {
        Ok(t) => t,
        Err(_) => {
            return with_rl_headers(
                api_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "DB_ERROR",
                    "Không thể tạo chuyến đi.",
                ),
                120,
                rl,
            );
        }
    };

    if sqlx::query(
        r#"
        INSERT INTO trips (
            id, owner_id, name, start_date, departure, timezone, budget,
            status, visibility, share_token_hash, forked_from, deleted_at, created_at, updated_at
        ) VALUES ($1, $2, $3, $4, $5, $6, $7, 'planning', 'private', NULL, NULL, NULL, now(), now())
        "#,
    )
    .bind(&trip_id)
    .bind(&user.id)
    .bind(&name)
    .bind(&start_date)
    .bind(&departure)
    .bind(&timezone)
    .bind(budget)
    .execute(&mut *tx)
    .await
    .is_err()
    {
        return with_rl_headers(
            api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "DB_ERROR",
                "Không thể tạo chuyến đi.",
            ),
            120,
            rl,
        );
    }

    if sqlx::query(
        "INSERT INTO trip_members (trip_id, user_id, role, notify, joined_at) VALUES ($1, $2, 'owner', true, now())",
    )
    .bind(&trip_id)
    .bind(&user.id)
    .execute(&mut *tx)
    .await
    .is_err()
    {
        return with_rl_headers(
            api_error(StatusCode::INTERNAL_SERVER_ERROR, "DB_ERROR", "Không thể gán quyền sở hữu chuyến đi."),
            120,
            rl,
        );
    }

    for idx in 0..day_count {
        let day_id = Uuid::new_v4().to_string();
        let label = format!("Ngày {}", idx + 1);
        let day_date = start_date.as_deref().and_then(|sd| add_days_ymd(sd, idx));
        if sqlx::query(
            r#"
            INSERT INTO days (id, trip_id, position, label, title, date, created_at, updated_at)
            VALUES ($1, $2, $3, $4, '', $5, now(), now())
            "#,
        )
        .bind(&day_id)
        .bind(&trip_id)
        .bind(idx as i32)
        .bind(&label)
        .bind(&day_date)
        .execute(&mut *tx)
        .await
        .is_err()
        {
            return with_rl_headers(
                api_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "DB_ERROR",
                    "Không thể khởi tạo ngày chuyến đi.",
                ),
                120,
                rl,
            );
        }
    }

    if tx.commit().await.is_err() {
        return with_rl_headers(
            api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "DB_ERROR",
                "Không thể lưu chuyến đi.",
            ),
            120,
            rl,
        );
    }

    let (trip, membership_role) = match load_scoped_trip(&state, &trip_id, Some(&user)).await {
        Ok(v) => v,
        Err(resp) => return with_rl_headers(resp, 120, rl),
    };
    let detail =
        match hydrate_trip_detail(&state, &trip, Some(&user), membership_role.as_deref(), true)
            .await
        {
            Ok(d) => d,
            Err(resp) => return with_rl_headers(resp, 120, rl),
        };

    with_rl_headers(
        api_json(StatusCode::CREATED, json!({ "trip": detail })),
        120,
        rl,
    )
}

// ─── Route 3: GET /api/trips/public ───────────────────────────────────────────

fn resolve_cover_image(
    dest_slug: Option<&str>,
    stop_place_ids: &[(Option<String>, Option<String>)],
) -> Option<String> {
    if let Some(slug) = dest_slug
        && let Some(url) = destination_cover_image(slug)
    {
        return Some(url.to_string());
    }
    for (pid, region_id) in stop_place_ids {
        if let Some(p) = pid
            && p.starts_with("sys-place-")
            && p != MISSING_SEED_PLACE_ID
        {
            return Some(format!("/seed-images/{p}.webp"));
        }
        if let Some(rid) = region_id
            && let Some(slug) = region_to_destination(rid)
            && let Some(url) = destination_cover_image(slug)
        {
            return Some(url.to_string());
        }
    }
    None
}

async fn handle_list_public_trips(req: Request) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    let rl = match enforce_rate_limit(&state, "trips.public.list", &headers, 300, 60).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };

    let qparams = parse_query_params(req.uri());
    let source_filter = qparams
        .get("source")
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| matches!(s.as_str(), "all" | "system" | "community"))
        .unwrap_or_else(|| "all".to_string());
    let purpose_filter = qparams.get("purpose").and_then(|s| parse_purpose_alias(s));
    let dest_filter = qparams
        .get("destination")
        .map(|s| s.trim().to_string())
        .filter(|s| matches!(s.as_str(), "phan-thiet" | "vung-tau" | "da-lat"));
    let search_q = qparams
        .get("q")
        .map(|s| normalize_vietnamese_search(s))
        .unwrap_or_default();
    let limit = qparams
        .get("limit")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(24)
        .clamp(1, 60);
    let offset = qparams
        .get("offset")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0);

    let curated_rows = sqlx::query(
        r#"
        SELECT id, owner_id, name, start_date, departure, timezone, budget,
               status, visibility, purpose, is_curated_benchmark, curated_meta_json,
               share_token_hash, hide_costs_in_share, hide_lodging_in_share,
               forked_from, created_at, updated_at
        FROM trips
        WHERE is_curated_benchmark = true AND deleted_at IS NULL
        ORDER BY updated_at DESC
        "#,
    )
    .fetch_all(state.pool())
    .await
    .unwrap_or_default();

    let community_rows = sqlx::query(
        r#"
        SELECT t.id, t.owner_id, t.name, t.start_date, t.departure, t.timezone, t.budget,
               t.status, t.visibility, t.purpose, t.is_curated_benchmark, t.curated_meta_json,
               t.share_token_hash, t.hide_costs_in_share, t.hide_lodging_in_share,
               t.forked_from, t.created_at, t.updated_at,
               u.id AS author_id, u.display_name AS author_display_name,
               u.username AS author_username, u.avatar_url AS author_avatar_url
        FROM trips t
        INNER JOIN users u ON t.owner_id = u.id
        WHERE t.visibility = 'public' AND t.is_curated_benchmark = false
          AND t.deleted_at IS NULL AND u.deleted_at IS NULL
        ORDER BY t.updated_at DESC
        LIMIT 120
        "#,
    )
    .fetch_all(state.pool())
    .await
    .unwrap_or_default();

    let mut all_trip_ids: Vec<String> = Vec::new();
    let mut curated_trips = Vec::new();
    for r in &curated_rows {
        if let Ok(t) = trip_from_row(r) {
            all_trip_ids.push(t.id.clone());
            curated_trips.push(t);
        }
    }
    let mut community_trips: Vec<(TripRowData, Value)> = Vec::new();
    for r in &community_rows {
        if let Ok(t) = trip_from_row(r) {
            all_trip_ids.push(t.id.clone());
            let author = json!({
                "id": r.try_get::<String, _>("author_id").unwrap_or_default(),
                "displayName": r.try_get::<String, _>("author_display_name").unwrap_or_default(),
                "username": r.try_get::<Option<String>, _>("author_username").ok().flatten(),
                "avatarUrl": r.try_get::<Option<String>, _>("author_avatar_url").ok().flatten(),
            });
            community_trips.push((t, author));
        }
    }

    type TripStopRow = (i32, Option<String>, Option<String>, Option<i32>);
    let mut day_counts: HashMap<String, usize> = HashMap::new();
    let mut stops_by_trip: HashMap<String, Vec<TripStopRow>> = HashMap::new();
    let mut place_info: HashMap<String, (String, String)> = HashMap::new();

    if !all_trip_ids.is_empty() {
        let day_rows = sqlx::query("SELECT trip_id FROM days WHERE trip_id = ANY($1)")
            .bind(&all_trip_ids)
            .fetch_all(state.pool())
            .await
            .unwrap_or_default();
        for dr in &day_rows {
            if let Ok(tid) = dr.try_get::<String, _>("trip_id") {
                *day_counts.entry(tid).or_insert(0) += 1;
            }
        }

        let stop_rows = sqlx::query(
            "SELECT trip_id, position, place_id, custom_name, cost FROM stops WHERE trip_id = ANY($1) ORDER BY position ASC",
        )
        .bind(&all_trip_ids)
        .fetch_all(state.pool())
        .await
        .unwrap_or_default();

        let place_ids: Vec<String> = stop_rows
            .iter()
            .filter_map(|r| r.try_get::<Option<String>, _>("place_id").ok().flatten())
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();

        if !place_ids.is_empty() {
            let place_rows =
                sqlx::query("SELECT id, name, region_id FROM places WHERE id = ANY($1)")
                    .bind(&place_ids)
                    .fetch_all(state.pool())
                    .await
                    .unwrap_or_default();
            for pr in &place_rows {
                if let (Ok(id), Ok(name), Ok(rid)) = (
                    pr.try_get::<String, _>("id"),
                    pr.try_get::<String, _>("name"),
                    pr.try_get::<String, _>("region_id"),
                ) {
                    place_info.insert(id, (name, rid));
                }
            }
        }

        for sr in &stop_rows {
            if let Ok(tid) = sr.try_get::<String, _>("trip_id") {
                let pos = sr.try_get::<i32, _>("position").unwrap_or(0);
                let pid = sr.try_get::<Option<String>, _>("place_id").ok().flatten();
                let cname = sr
                    .try_get::<Option<String>, _>("custom_name")
                    .ok()
                    .flatten();
                let cost = sr.try_get::<Option<i32>, _>("cost").ok().flatten();
                stops_by_trip
                    .entry(tid)
                    .or_default()
                    .push((pos, pid, cname, cost));
            }
        }
    }

    let build_summary = |t: &TripRowData, author: Option<Value>| -> Value {
        let meta = t.curated_meta_json.as_ref();
        let is_system = t.is_curated_benchmark;
        let purpose = t.purpose.as_deref().unwrap_or("sightseeing");
        let trip_stops = stops_by_trip
            .get(&t.id)
            .map(|v| v.as_slice())
            .unwrap_or(&[]);

        let mut inferred_dest: Option<String> = meta
            .and_then(|m| m.get("destinationSlug"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        if inferred_dest.is_none() {
            for (_, pid, _, _) in trip_stops {
                if let Some(p) = pid
                    && let Some((_, rid)) = place_info.get(p)
                    && let Some(slug) = region_to_destination(rid)
                {
                    inferred_dest = Some(slug.to_string());
                    break;
                }
            }
        }

        let day_count = meta
            .and_then(|m| m.get("durationDays"))
            .and_then(|v| v.as_u64())
            .unwrap_or_else(|| day_counts.get(&t.id).copied().unwrap_or(0) as u64)
            .max(1);
        let night_count = meta
            .and_then(|m| m.get("durationNights"))
            .and_then(|v| v.as_u64())
            .unwrap_or_else(|| day_count.saturating_sub(1));

        let hide_costs = if is_system {
            false
        } else {
            t.hide_costs_in_share
        };
        let hide_lodging = if is_system {
            false
        } else {
            t.hide_lodging_in_share
        };

        let estimated_total_vnd: Option<i64> = if hide_costs {
            None
        } else if let Some(per_person) = meta
            .and_then(|m| m.get("estimatedBudgetRangeVnd"))
            .and_then(|b| b.get("perPersonEstimate"))
            .and_then(|v| v.as_i64())
        {
            Some(per_person)
        } else if let Some(b) = t.budget.filter(|&b| b > 0) {
            Some(i64::from(b))
        } else {
            let sum: i64 = trip_stops
                .iter()
                .filter_map(|(_, _, _, c)| c.map(i64::from))
                .sum();
            if sum > 0 { Some(sum) } else { None }
        };

        let summary = meta
            .and_then(|m| m.get("summary"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| {
                let dep = t
                    .departure
                    .as_deref()
                    .map(|d| format!(" xuất phát từ {d}"))
                    .unwrap_or_default();
                format!("Lịch trình {day_count} ngày {night_count} đêm{dep}.")
            });

        let highlights: Vec<String> = if let Some(arr) = meta
            .and_then(|m| m.get("highlights"))
            .and_then(|v| v.as_array())
        {
            arr.iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect()
        } else {
            trip_stops
                .iter()
                .take(3)
                .filter_map(|(_, pid, cname, _)| {
                    cname.clone().or_else(|| {
                        pid.as_ref()
                            .and_then(|p| place_info.get(p).map(|(n, _)| n.clone()))
                    })
                })
                .filter(|s| !s.is_empty())
                .collect()
        };

        let stop_place_pairs: Vec<(Option<String>, Option<String>)> = trip_stops
            .iter()
            .map(|(_, pid, _, _)| {
                let rid = pid
                    .as_ref()
                    .and_then(|p| place_info.get(p).map(|(_, r)| r.clone()));
                (pid.clone(), rid)
            })
            .collect();

        let dest_label = inferred_dest
            .as_deref()
            .and_then(destination_label_vi)
            .map(|s| s.to_string())
            .or_else(|| t.departure.clone());

        json!({
            "id": t.id,
            "source": if is_system { "system" } else { "community" },
            "title": t.name,
            "summary": summary,
            "purpose": purpose,
            "purposeLabelVi": purpose_label_vi(purpose),
            "destinationSlug": inferred_dest,
            "destinationLabelVi": dest_label,
            "dayCount": day_count,
            "nightCount": night_count,
            "stopCount": trip_stops.len(),
            "coverImageUrl": resolve_cover_image(inferred_dest.as_deref(), &stop_place_pairs),
            "hideCostsInShare": hide_costs,
            "hideLodgingInShare": hide_lodging,
            "estimatedTotalVnd": estimated_total_vnd,
            "highlights": highlights,
            "author": if is_system { Value::Null } else { author.unwrap_or(Value::Null) },
            "updatedAt": t.updated_at.to_rfc3339(),
        })
    };

    let system_items: Vec<Value> = if !curated_trips.is_empty() {
        curated_trips
            .iter()
            .map(|t| build_summary(t, None))
            .collect()
    } else {
        let now_iso = Utc::now().to_rfc3339();
        popular_trips_dataset()
            .get("trips")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .map(|t| {
                        let days_arr = t.get("days").and_then(|d| d.as_array());
                        let stop_count: usize = days_arr
                            .map(|ds| {
                                ds.iter()
                                    .map(|d| {
                                        d.get("stops")
                                            .and_then(|s| s.as_array())
                                            .map(|a| a.len())
                                            .unwrap_or(0)
                                    })
                                    .sum()
                            })
                            .unwrap_or(0);
                        let purpose = t.get("purpose").and_then(|v| v.as_str()).unwrap_or("sightseeing");
                        let dest_slug = t.get("destinationSlug").and_then(|v| v.as_str()).unwrap_or("");
                        json!({
                            "id": t.get("id").cloned().unwrap_or(Value::Null),
                            "source": "system",
                            "title": t.get("title").cloned().unwrap_or(Value::Null),
                            "summary": t.get("summary").cloned().unwrap_or(Value::Null),
                            "purpose": purpose,
                            "purposeLabelVi": purpose_label_vi(purpose),
                            "destinationSlug": dest_slug,
                            "destinationLabelVi": destination_label_vi(dest_slug),
                            "dayCount": t.get("durationDays").cloned().unwrap_or(json!(1)),
                            "nightCount": t.get("durationNights").cloned().unwrap_or(json!(0)),
                            "stopCount": stop_count,
                            "coverImageUrl": destination_cover_image(dest_slug),
                            "hideCostsInShare": false,
                            "hideLodgingInShare": false,
                            "estimatedTotalVnd": t.get("estimatedBudgetRangeVnd").and_then(|b| b.get("perPersonEstimate")).cloned().unwrap_or(Value::Null),
                            "highlights": t.get("highlights").cloned().unwrap_or_else(|| json!([])),
                            "author": Value::Null,
                            "updatedAt": now_iso,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default()
    };

    let community_items: Vec<Value> = community_trips
        .iter()
        .map(|(t, author)| build_summary(t, Some(author.clone())))
        .collect();

    let matches_filters = |item: &Value| -> bool {
        if let Some(p) = purpose_filter
            && item.get("purpose").and_then(|v| v.as_str()) != Some(p)
        {
            return false;
        }
        if let Some(ref d) = dest_filter
            && item.get("destinationSlug").and_then(|v| v.as_str()) != Some(d.as_str())
        {
            return false;
        }
        if !search_q.is_empty() {
            let mut parts: Vec<String> = Vec::new();
            for key in ["title", "summary", "destinationLabelVi", "purposeLabelVi"] {
                if let Some(s) = item.get(key).and_then(|v| v.as_str()) {
                    parts.push(s.to_string());
                }
            }
            if let Some(author) = item.get("author") {
                if let Some(s) = author.get("displayName").and_then(|v| v.as_str()) {
                    parts.push(s.to_string());
                }
                if let Some(s) = author.get("username").and_then(|v| v.as_str()) {
                    parts.push(s.to_string());
                }
            }
            if let Some(hl) = item.get("highlights").and_then(|v| v.as_array()) {
                for h in hl {
                    if let Some(s) = h.as_str() {
                        parts.push(s.to_string());
                    }
                }
            }
            let haystack = normalize_vietnamese_search(&parts.join(" "));
            if !haystack.contains(&search_q) {
                return false;
            }
        }
        true
    };

    let filtered_system: Vec<Value> = system_items.into_iter().filter(&matches_filters).collect();
    let filtered_community: Vec<Value> = community_items
        .into_iter()
        .filter(&matches_filters)
        .collect();

    let sys_len = filtered_system.len();
    let com_len = filtered_community.len();
    let counts = json!({
        "all": sys_len + com_len,
        "system": sys_len,
        "community": com_len,
    });

    let combined: Vec<Value> = match source_filter.as_str() {
        "system" => filtered_system,
        "community" => filtered_community,
        _ => {
            let mut v = filtered_community;
            v.extend(filtered_system);
            v
        }
    };

    let total = combined.len();
    let paged: Vec<Value> = combined.into_iter().skip(offset).take(limit).collect();

    let mut resp = api_json(
        StatusCode::OK,
        json!({
            "items": paged,
            "total": total,
            "counts": counts,
        }),
    );
    resp.headers_mut().insert(
        HeaderName::from_static("cache-control"),
        HeaderValue::from_static("public, max-age=30, stale-while-revalidate=120"),
    );
    with_rl_headers(resp, 300, rl)
}

// ─── Route 4: GET /api/trips/public/{id} ──────────────────────────────────────

async fn handle_get_public_trip_og(req: Request, trip_id: &str) -> Response {
    let state = get_state().await;
    let trimmed = trip_id.trim();
    if trimmed.is_empty() {
        return api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Không tìm thấy lịch trình công khai.",
        );
    }

    let row = sqlx::query(
        r#"
        SELECT t.id, t.name, t.departure, t.budget, t.visibility, t.purpose,
               t.hide_costs_in_share, t.updated_at,
               u.display_name AS owner_display_name, u.username AS owner_username,
               (SELECT COUNT(*)::bigint FROM trip_days td WHERE td.trip_id = t.id) AS day_count
        FROM trips t
        LEFT JOIN users u ON u.id = t.owner_id
        WHERE t.id = $1 AND t.deleted_at IS NULL
        LIMIT 1
        "#,
    )
    .bind(trimmed)
    .fetch_optional(state.pool())
    .await
    .ok()
    .flatten();

    let (canonical_id, version, input) = if let Some(r) = row {
        let visibility: String = r.try_get("visibility").unwrap_or_default();
        if visibility != "public" {
            return api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Không tìm thấy lịch trình công khai.",
            );
        }
        let id: String = r.try_get("id").unwrap_or_else(|_| trimmed.to_string());
        let name: String = r.try_get("name").unwrap_or_default();
        let departure: String = r
            .try_get::<Option<String>, _>("departure")
            .ok()
            .flatten()
            .unwrap_or_default();
        let budget: i64 = r.try_get::<Option<i64>, _>("budget").ok().flatten().unwrap_or(0);
        let hide_costs: bool = r.try_get("hide_costs_in_share").unwrap_or(false);
        let day_count: i64 = r.try_get("day_count").unwrap_or(0);
        let updated_epoch: i32 = r
            .try_get::<chrono::DateTime<chrono::Utc>, _>("updated_at")
            .map(|dt| (dt.timestamp() & 0x7FFF_FFFF) as i32)
            .unwrap_or(1);
        let owner_display: String = r
            .try_get::<Option<String>, _>("owner_display_name")
            .ok()
            .flatten()
            .unwrap_or_default();
        let owner_user: String = r
            .try_get::<Option<String>, _>("owner_username")
            .ok()
            .flatten()
            .unwrap_or_default();
        let author = if owner_display.trim().is_empty() {
            owner_user
        } else {
            owner_display
        };

        let mut parts = Vec::new();
        if day_count > 0 {
            parts.push(format!("{day_count} ngày"));
        }
        if !departure.trim().is_empty() {
            parts.push(format!("Xuất phát: {}", departure.trim()));
        }
        if !hide_costs && budget > 0 {
            parts.push(format!("Ngân sách: {budget} VND"));
        }
        let excerpt = parts.join(" - ");

        (
            id,
            updated_epoch,
            crate::services::media::OgCardInput {
                title: name,
                excerpt,
                author,
                region: departure,
                kind: "trip".to_string(),
            },
        )
    } else if let Some(ds_trip) = popular_trips_dataset()
        .get("trips")
        .and_then(|v| v.as_array())
        .and_then(|arr| {
            arr.iter()
                .find(|t| t.get("id").and_then(|v| v.as_str()) == Some(trimmed))
        })
    {
        let tid = ds_trip
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or(trimmed)
            .to_string();
        let name = ds_trip
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("Lịch trình cộng đồng")
            .to_string();
        let summary = ds_trip
            .get("summary")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let region = ds_trip
            .get("destinationName")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        (
            tid,
            1,
            crate::services::media::OgCardInput {
                title: name,
                excerpt: summary,
                author: "TripTracker".to_string(),
                region,
                kind: "trip".to_string(),
            },
        )
    } else {
        return api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Không tìm thấy lịch trình công khai.",
        );
    };

    let cache_key = format!("trip:{canonical_id}");
    let etag = format!("\"og-trip-{canonical_id}-v{version}\"");
    if let Some(inm) = req
        .headers()
        .get(HeaderName::from_static("if-none-match"))
        .and_then(|v| v.to_str().ok())
    {
        let matched = inm.split(',').any(|candidate| {
            let trimmed_tag = candidate.trim().trim_start_matches("W/").trim();
            trimmed_tag == "*" || trimmed_tag == etag
        });
        if matched {
            let mut res = StatusCode::NOT_MODIFIED.into_response();
            apply_security_headers(res.headers_mut(), false);
            if let Ok(val) = HeaderValue::from_str(&etag) {
                res.headers_mut().insert(HeaderName::from_static("etag"), val);
            }
            res.headers_mut().insert(
                HeaderName::from_static("cache-control"),
                HeaderValue::from_static("public, max-age=3600, stale-while-revalidate=86400"),
            );
            return res;
        }
    }

    let png_bytes =
        match crate::services::media::get_or_render_og_card(&cache_key, version, input).await {
            Ok(bytes) => (*bytes).clone(),
            Err(err) => {
                tracing::error!("Trip OG card render failed for {canonical_id}: {err}");
                return api_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "OG_RENDER_ERROR",
                    "Không thể tạo ảnh xem trước.",
                );
            }
        };

    let mut res = (StatusCode::OK, png_bytes).into_response();
    apply_security_headers(res.headers_mut(), false);
    res.headers_mut().insert(
        HeaderName::from_static("content-type"),
        HeaderValue::from_static("image/png"),
    );
    if let Ok(val) = HeaderValue::from_str(&etag) {
        res.headers_mut().insert(HeaderName::from_static("etag"), val);
    }
    res.headers_mut().insert(
        HeaderName::from_static("cache-control"),
        HeaderValue::from_static("public, max-age=3600, stale-while-revalidate=86400"),
    );
    res
}

async fn handle_get_public_trip_detail(req: Request, trip_id: &str) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    let rl = match enforce_rate_limit(&state, "trips.public.detail", &headers, 120, 60).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };

    let trimmed = trip_id.trim();
    if trimmed.is_empty() {
        return with_rl_headers(
            api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Không tìm thấy lịch trình công khai.",
            ),
            120,
            rl,
        );
    }

    let row = sqlx::query(
        r#"
        SELECT id, owner_id, name, start_date, departure, timezone, budget,
               status, visibility, purpose, is_curated_benchmark, curated_meta_json,
               share_token_hash, hide_costs_in_share, hide_lodging_in_share,
               forked_from, created_at, updated_at
        FROM trips
        WHERE id = $1 AND deleted_at IS NULL
        LIMIT 1
        "#,
    )
    .bind(trimmed)
    .fetch_optional(state.pool())
    .await
    .ok()
    .flatten();

    let Some(r) = row else {
        // Fallback to embedded popular-trips-v1.json
        if let Some(ds_trip) = popular_trips_dataset()
            .get("trips")
            .and_then(|v| v.as_array())
            .and_then(|arr| {
                arr.iter()
                    .find(|t| t.get("id").and_then(|v| v.as_str()) == Some(trimmed))
            })
        {
            let now_iso = Utc::now().to_rfc3339();
            let tid = ds_trip
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or(trimmed);
            let dest_slug = ds_trip
                .get("destinationSlug")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let purpose = ds_trip
                .get("purpose")
                .and_then(|v| v.as_str())
                .unwrap_or("sightseeing");
            let days_arr = ds_trip
                .get("days")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            let day_dtos: Vec<Value> = days_arr
                .iter()
                .enumerate()
                .map(|(d_idx, d)| {
                    let day_num = d
                        .get("dayNumber")
                        .and_then(|v| v.as_i64())
                        .unwrap_or((d_idx + 1) as i64);
                    let day_id = format!("{tid}-day-{day_num}");
                    let stops_arr = d
                        .get("stops")
                        .and_then(|v| v.as_array())
                        .cloned()
                        .unwrap_or_default();
                    let stop_dtos: Vec<Value> = stops_arr
                        .iter()
                        .enumerate()
                        .map(|(s_idx, s)| {
                            let order = s
                                .get("order")
                                .and_then(|v| v.as_i64())
                                .unwrap_or((s_idx + 1) as i64);
                            let st = s
                                .get("startTime")
                                .and_then(|v| v.as_str())
                                .unwrap_or("08:00");
                            let cat = match s
                                .get("category")
                                .and_then(|v| v.as_str())
                                .unwrap_or("hoat-dong")
                            {
                                "ca-phe" => "cafe",
                                "binh-minh" => "binh-minh-hoang-hon",
                                "chup-hinh" => "check-in",
                                other => other,
                            };
                            json!({
                                "id": format!("{tid}-day-{day_num}-stop-{order}"),
                                "tripId": tid,
                                "dayId": day_id,
                                "position": s_idx,
                                "placeId": s.get("seedPlaceId").cloned().unwrap_or(Value::Null),
                                "customName": s.get("name").cloned().unwrap_or(Value::Null),
                                "category": cat,
                                "startTime": st,
                                "durationMin": 90,
                                "note": s.get("notes").cloned().unwrap_or(Value::Null),
                                "cost": s.get("estimatedCostVnd").cloned().unwrap_or(Value::Null),
                                "lat": s.get("lat").cloned().unwrap_or(Value::Null),
                                "lng": s.get("lng").cloned().unwrap_or(Value::Null),
                                "photoTips": s.get("photoTips").cloned().unwrap_or(Value::Null),
                                "status": "todo",
                                "checkedInAt": Value::Null,
                                "checkedInBy": Value::Null,
                                "version": 1,
                                "createdAt": now_iso,
                                "updatedAt": now_iso,
                                "place": Value::Null,
                            })
                        })
                        .collect();
                    json!({
                        "id": day_id,
                        "tripId": tid,
                        "position": d_idx,
                        "label": format!("Ngày {day_num}"),
                        "title": d.get("theme").cloned().unwrap_or_else(|| json!("")),
                        "stops": stop_dtos,
                    })
                })
                .collect();

            let payload = json!({
                "trip": {
                    "id": tid,
                    "ownerId": "system",
                    "name": ds_trip.get("title").cloned().unwrap_or(Value::Null),
                    "startDate": Value::Null,
                    "departure": destination_label_vi(dest_slug),
                    "timezone": DEFAULT_TIMEZONE,
                    "budget": ds_trip.get("estimatedBudgetRangeVnd").and_then(|b| b.get("perPersonEstimate")).cloned().unwrap_or(Value::Null),
                    "status": "planning",
                    "visibility": "public",
                    "role": "viewer",
                    "days": day_dtos,
                    "createdAt": now_iso,
                    "updatedAt": now_iso,
                },
                "source": "system",
                "author": Value::Null,
                "purpose": purpose,
                "summary": ds_trip.get("summary").cloned().unwrap_or(Value::Null),
                "highlights": ds_trip.get("highlights").cloned().unwrap_or_else(|| json!([])),
                "hideCostsInShare": false,
                "hideLodgingInShare": false,
            });
            let mut resp = api_json(StatusCode::OK, payload);
            resp.headers_mut().insert(
                HeaderName::from_static("cache-control"),
                HeaderValue::from_static("public, max-age=30, stale-while-revalidate=120"),
            );
            return with_rl_headers(resp, 120, rl);
        }
        return with_rl_headers(
            api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Không tìm thấy lịch trình công khai.",
            ),
            120,
            rl,
        );
    };

    let Ok(trip) = trip_from_row(&r) else {
        return with_rl_headers(
            api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "DB_ERROR",
                "Lỗi đọc dữ liệu.",
            ),
            120,
            rl,
        );
    };

    let is_system = trip.is_curated_benchmark;
    if !is_system && trip.visibility != "public" {
        return with_rl_headers(
            api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Không tìm thấy lịch trình công khai.",
            ),
            120,
            rl,
        );
    }

    let author: Value = if is_system {
        Value::Null
    } else {
        let arow = sqlx::query(
            "SELECT id, display_name, username, avatar_url FROM users WHERE id = $1 AND deleted_at IS NULL LIMIT 1",
        )
        .bind(&trip.owner_id)
        .fetch_optional(state.pool())
        .await
        .ok()
        .flatten();
        let Some(ar) = arow else {
            return with_rl_headers(
                api_error(
                    StatusCode::NOT_FOUND,
                    "NOT_FOUND",
                    "Không tìm thấy lịch trình công khai.",
                ),
                120,
                rl,
            );
        };
        json!({
            "id": ar.try_get::<String, _>("id").unwrap_or_default(),
            "displayName": ar.try_get::<String, _>("display_name").unwrap_or_default(),
            "username": ar.try_get::<Option<String>, _>("username").ok().flatten(),
            "avatarUrl": ar.try_get::<Option<String>, _>("avatar_url").ok().flatten(),
        })
    };

    let mut detail = match hydrate_trip_detail(&state, &trip, None, None, false).await {
        Ok(d) => d,
        Err(resp) => return with_rl_headers(resp, 120, rl),
    };
    if is_system && let Some(obj) = detail.as_object_mut() {
        obj.insert("ownerId".to_string(), Value::String("system".to_string()));
    }

    let hide_costs = if is_system {
        false
    } else {
        trip.hide_costs_in_share
    };
    let hide_lodging = if is_system {
        false
    } else {
        trip.hide_lodging_in_share
    };
    let safe_trip = if is_system {
        detail
    } else {
        redact_trip_for_share(detail, hide_costs, hide_lodging)
    };

    let meta = trip.curated_meta_json.as_ref();
    let purpose = trip.purpose.as_deref().unwrap_or("sightseeing");
    let day_len = safe_trip
        .get("days")
        .and_then(|v| v.as_array())
        .map(|a| a.len())
        .unwrap_or(0);
    let day_count = meta
        .and_then(|m| m.get("durationDays"))
        .and_then(|v| v.as_u64())
        .unwrap_or(day_len as u64)
        .max(1);
    let night_count = meta
        .and_then(|m| m.get("durationNights"))
        .and_then(|v| v.as_u64())
        .unwrap_or_else(|| day_count.saturating_sub(1));

    let summary = meta
        .and_then(|m| m.get("summary"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| {
            let dep = trip
                .departure
                .as_deref()
                .map(|d| format!(" xuất phát từ {d}"))
                .unwrap_or_default();
            format!("Lịch trình {day_count} ngày {night_count} đêm{dep}.")
        });

    let highlights: Vec<String> = if let Some(arr) = meta
        .and_then(|m| m.get("highlights"))
        .and_then(|v| v.as_array())
    {
        arr.iter()
            .filter_map(|v| v.as_str().map(|s| s.to_string()))
            .collect()
    } else {
        safe_trip
            .get("days")
            .and_then(|v| v.as_array())
            .map(|days_arr| {
                days_arr
                    .iter()
                    .flat_map(|d| {
                        d.get("stops")
                            .and_then(|s| s.as_array())
                            .into_iter()
                            .flatten()
                    })
                    .take(3)
                    .filter_map(|st| {
                        st.get("customName")
                            .and_then(|v| v.as_str())
                            .or_else(|| {
                                st.get("place")
                                    .and_then(|p| p.get("name"))
                                    .and_then(|v| v.as_str())
                            })
                            .map(|s| s.to_string())
                    })
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default()
    };

    let mut resp = api_json(
        StatusCode::OK,
        json!({
            "trip": safe_trip,
            "source": if is_system { "system" } else { "community" },
            "author": author,
            "purpose": purpose,
            "summary": summary,
            "highlights": highlights,
            "hideCostsInShare": hide_costs,
            "hideLodgingInShare": hide_lodging,
        }),
    );
    resp.headers_mut().insert(
        HeaderName::from_static("cache-control"),
        HeaderValue::from_static("public, max-age=30, stale-while-revalidate=120"),
    );
    with_rl_headers(resp, 120, rl)
}

// ─── Route 5: GET /api/trips/{id} ─────────────────────────────────────────────

async fn handle_get_trip_detail(req: Request, trip_id: &str) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    let rl = match enforce_rate_limit(&state, "trip.detail", &headers, 300, 60).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };

    let actor = authenticate_request(&state, &headers).await;
    let (trip, membership_role) = match load_scoped_trip(&state, trip_id, actor.as_ref()).await {
        Ok(v) => v,
        Err(resp) => return with_rl_headers(resp, 300, rl),
    };

    let detail = match hydrate_trip_detail(
        &state,
        &trip,
        actor.as_ref(),
        membership_role.as_deref(),
        true,
    )
    .await
    {
        Ok(d) => d,
        Err(resp) => return with_rl_headers(resp, 300, rl),
    };

    let eff = resolve_trip_role(actor.as_ref(), &trip, membership_role.as_deref());
    let is_external_public_viewer = actor.is_none()
        || (eff != "owner"
            && eff != "editor"
            && membership_role.as_deref() != Some("viewer")
            && actor.as_ref().is_some_and(|u| u.role != "admin"));

    let final_trip = if is_external_public_viewer && trip.visibility == "public" {
        redact_trip_for_share(detail, trip.hide_costs_in_share, trip.hide_lodging_in_share)
    } else {
        detail
    };

    with_rl_headers(
        api_json(StatusCode::OK, json!({ "trip": final_trip })),
        300,
        rl,
    )
}

// ─── Route 6: PATCH /api/trips/{id} ───────────────────────────────────────────

async fn handle_update_trip(req: Request, trip_id: &str) -> Response {
    let state = get_state().await;
    let headers_clone = req.headers().clone();
    if let Err(resp) = check_csrf(&headers_clone, req.method(), &state.config.web_app_url) {
        return resp;
    }
    let rl = match enforce_rate_limit(&state, "trip.update", &headers_clone, 120, 60).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let user = match require_auth(&state, &headers_clone).await {
        Ok(u) => u,
        Err(resp) => return with_rl_headers(resp, 120, rl),
    };
    if let Err(resp) = require_verified(&user) {
        return with_rl_headers(resp, 120, rl);
    }

    let (_, body) = match read_json_body(req, MAX_JSON_BODY_BYTES).await {
        Ok(v) => v,
        Err(resp) => return with_rl_headers(resp, 120, rl),
    };
    if let Err(resp) = reject_sensitive_fields(&body, &["role", "ownerId", "version"]) {
        return with_rl_headers(resp, 120, rl);
    }

    let name = body
        .get("name")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string());
    let start_date = body
        .get("startDate")
        .map(|v| v.as_str().map(|s| s.trim().to_string()));
    let departure = body
        .get("departure")
        .map(|v| v.as_str().map(|s| s.trim().to_string()));
    let timezone = body
        .get("timezone")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string());
    let budget = body
        .get("budget")
        .map(|v| v.as_i64().and_then(|b| i32::try_from(b).ok()));
    let status = body
        .get("status")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let visibility = body.get("visibility").and_then(|v| v.as_str()).map(|s| {
        let trimmed = s.trim();
        if trimmed == "unlisted" {
            "link".to_string()
        } else {
            trimmed.to_string()
        }
    });
    let hide_costs_in_share = body.get("hideCostsInShare").and_then(|v| v.as_bool());

    if name.is_none()
        && start_date.is_none()
        && departure.is_none()
        && timezone.is_none()
        && budget.is_none()
        && status.is_none()
        && visibility.is_none()
        && hide_costs_in_share.is_none()
    {
        return with_rl_headers(
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Cần ít nhất một trường để cập nhật.",
            ),
            120,
            rl,
        );
    }

    if let Some(ref s) = status
        && !matches!(s.as_str(), "planning" | "ongoing" | "done")
    {
        return with_rl_headers(
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Trạng thái chuyến đi không hợp lệ.",
            ),
            120,
            rl,
        );
    }
    if let Some(ref v) = visibility
        && !matches!(v.as_str(), "private" | "members" | "link" | "public")
    {
        return with_rl_headers(
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Quyền riêng tư không hợp lệ.",
            ),
            120,
            rl,
        );
    }

    let (trip, membership_role) = match load_scoped_trip(&state, trip_id, Some(&user)).await {
        Ok(v) => v,
        Err(resp) => return with_rl_headers(resp, 120, rl),
    };

    let visibility_changed = visibility
        .as_deref()
        .is_some_and(|v| v != trip.visibility.as_str());
    let hide_costs_changed = hide_costs_in_share.is_some_and(|h| h != trip.hide_costs_in_share);

    if visibility_changed || hide_costs_changed {
        if !can_manage_trip(&user, &trip, membership_role.as_deref()) {
            return with_rl_headers(
                api_error(
                    StatusCode::FORBIDDEN,
                    "FORBIDDEN",
                    "Chỉ chủ chuyến đi mới được thay đổi quyền riêng tư.",
                ),
                120,
                rl,
            );
        }
    } else if !can_edit_trip(&user, &trip, membership_role.as_deref()) {
        return with_rl_headers(
            api_error(
                StatusCode::FORBIDDEN,
                "FORBIDDEN",
                "Bạn không có quyền chỉnh sửa chuyến đi này.",
            ),
            120,
            rl,
        );
    }

    let new_name = name.unwrap_or_else(|| trip.name.clone());
    let new_start_date = match start_date {
        Some(sd) => sd,
        None => trip.start_date.clone(),
    };
    let new_departure = match departure {
        Some(dep) => dep,
        None => trip.departure.clone(),
    };
    let new_timezone = timezone.unwrap_or_else(|| trip.timezone.clone());
    let new_budget = match budget {
        Some(b) => b,
        None => trip.budget,
    };
    let new_status = status.unwrap_or_else(|| trip.status.clone());
    let new_visibility = visibility
        .clone()
        .unwrap_or_else(|| trip.visibility.clone());
    let new_hide_costs_in_share = hide_costs_in_share.unwrap_or(trip.hide_costs_in_share);
    let closing_share =
        matches!(new_visibility.as_str(), "private" | "members") && trip.share_token_hash.is_some();

    let updated = sqlx::query(
        r#"
        UPDATE trips
        SET name = $2, start_date = $3, departure = $4, timezone = $5,
            budget = $6, status = $7, visibility = $8,
            share_token_hash = CASE WHEN $9 THEN NULL ELSE share_token_hash END,
            share_token_encrypted = CASE WHEN $9 THEN NULL ELSE share_token_encrypted END,
            hide_costs_in_share = $10,
            updated_at = now()
        WHERE id = $1
        "#,
    )
    .bind(&trip.id)
    .bind(&new_name)
    .bind(&new_start_date)
    .bind(&new_departure)
    .bind(&new_timezone)
    .bind(new_budget)
    .bind(&new_status)
    .bind(&new_visibility)
    .bind(closing_share)
    .bind(new_hide_costs_in_share)
    .execute(state.pool())
    .await;

    if updated.is_err() {
        return with_rl_headers(
            api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "DB_ERROR",
                "Không thể cập nhật chuyến đi.",
            ),
            120,
            rl,
        );
    }

    let summary = format!("{} đã cập nhật thông tin chuyến đi.", user.display_name);
    if let Some((seq, dto)) = record_trip_activity(
        state.pool(),
        &trip.id,
        Some(&user.id),
        "trip:updated",
        &summary,
        json!({ "tripId": trip.id }),
    )
    .await
    {
        crate::services::realtime::publish(
            &state,
            crate::services::realtime::RealtimeEnvelope::new(
                format!("trip:{}", trip.id),
                "activity",
                dto,
            )
            .with_id(seq as i64)
            .with_trip_id(&trip.id),
        );
    }

    let (fresh_trip, fresh_role) = match load_scoped_trip(&state, &trip.id, Some(&user)).await {
        Ok(v) => v,
        Err(resp) => return with_rl_headers(resp, 120, rl),
    };
    let detail = match hydrate_trip_detail(
        &state,
        &fresh_trip,
        Some(&user),
        fresh_role.as_deref(),
        true,
    )
    .await
    {
        Ok(d) => d,
        Err(resp) => return with_rl_headers(resp, 120, rl),
    };

    with_rl_headers(api_json(StatusCode::OK, json!({ "trip": detail })), 120, rl)
}

// ─── Route 7: DELETE /api/trips/{id} ──────────────────────────────────────────

async fn handle_delete_trip(req: Request, trip_id: &str) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    if let Err(resp) = check_csrf(&headers, req.method(), &state.config.web_app_url) {
        return resp;
    }
    let rl = match enforce_rate_limit(&state, "trip.delete", &headers, 120, 60).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let user = match require_auth(&state, &headers).await {
        Ok(u) => u,
        Err(resp) => return with_rl_headers(resp, 120, rl),
    };
    if let Err(resp) = require_verified(&user) {
        return with_rl_headers(resp, 120, rl);
    }

    let (trip, membership_role) = match load_scoped_trip(&state, trip_id, Some(&user)).await {
        Ok(v) => v,
        Err(resp) => return with_rl_headers(resp, 120, rl),
    };
    if !can_manage_trip(&user, &trip, membership_role.as_deref()) {
        return with_rl_headers(
            api_error(
                StatusCode::FORBIDDEN,
                "FORBIDDEN",
                "Chỉ chủ chuyến đi mới được xóa chuyến đi.",
            ),
            120,
            rl,
        );
    }

    if sqlx::query(
        "UPDATE trips SET deleted_at = now(), updated_at = now() WHERE id = $1 AND owner_id = $2",
    )
    .bind(&trip.id)
    .bind(&user.id)
    .execute(state.pool())
    .await
    .is_err()
    {
        return with_rl_headers(
            api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "DB_ERROR",
                "Không thể xóa chuyến đi.",
            ),
            120,
            rl,
        );
    }

    crate::services::realtime::publish(
        &state,
        crate::services::realtime::RealtimeEnvelope::new(
            format!("trip:{}", trip.id),
            "kicked",
            json!({ "tripId": trip.id, "reason": "Chuyến đi đã bị xóa." }),
        )
        .with_trip_id(&trip.id),
    );

    with_rl_headers(
        api_json(StatusCode::OK, json!({ "deleted": true })),
        120,
        rl,
    )
}

// ─── Route 8: POST /api/trips/{id}/complete ───────────────────────────────────

fn compute_completed_trip_stats(trip_detail: &Value) -> Value {
    let mut total_stops = 0_usize;
    let mut completed_stops = 0_usize;
    let mut skipped_stops = 0_usize;
    let mut total_cost_vnd = 0_i64;
    let mut coords: Vec<(f64, f64)> = Vec::new();

    if let Some(days_arr) = trip_detail.get("days").and_then(|v| v.as_array()) {
        for day in days_arr {
            if let Some(stops_arr) = day.get("stops").and_then(|v| v.as_array()) {
                for stop in stops_arr {
                    total_stops += 1;
                    let status = stop
                        .get("status")
                        .and_then(|v| v.as_str())
                        .unwrap_or("todo");
                    if status == "done" {
                        completed_stops += 1;
                    }
                    if status == "skipped" {
                        skipped_stops += 1;
                    }
                    if let Some(cost) = stop.get("cost").and_then(|v| v.as_i64())
                        && cost > 0
                    {
                        total_cost_vnd += cost;
                    }
                    if status != "skipped"
                        && let Some(place) = stop.get("place")
                        && let (Some(lat), Some(lng)) = (
                            place.get("lat").and_then(|v| v.as_f64()),
                            place.get("lng").and_then(|v| v.as_f64()),
                        )
                        && lat.is_finite()
                        && lng.is_finite()
                    {
                        coords.push((lat, lng));
                    }
                }
            }
        }
    }

    let estimated_distance_km = if coords.len() >= 2 {
        let mut sum = 0.0_f64;
        for i in 1..coords.len() {
            sum += haversine_km(coords[i - 1].0, coords[i - 1].1, coords[i].0, coords[i].1);
        }
        Some((sum * 10.0).round() / 10.0)
    } else {
        None
    };

    let completion_percent = if total_stops > 0 {
        ((completed_stops as f64 / total_stops as f64) * 100.0).round() as usize
    } else {
        0
    };

    json!({
        "completedStops": completed_stops,
        "skippedStops": skipped_stops,
        "totalStops": total_stops,
        "completionPercent": completion_percent,
        "totalCostVnd": total_cost_vnd,
        "estimatedDistanceKm": estimated_distance_km,
        "stopsWithCoordinates": coords.len(),
    })
}

async fn handle_complete_trip(req: Request, trip_id: &str) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    if let Err(resp) = check_csrf(&headers, req.method(), &state.config.web_app_url) {
        return resp;
    }
    let rl = match enforce_rate_limit(&state, "trip.complete", &headers, 120, 60).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let user = match require_auth(&state, &headers).await {
        Ok(u) => u,
        Err(resp) => return with_rl_headers(resp, 120, rl),
    };
    if let Err(resp) = require_verified(&user) {
        return with_rl_headers(resp, 120, rl);
    }

    let (trip, membership_role) = match load_scoped_trip(&state, trip_id, Some(&user)).await {
        Ok(v) => v,
        Err(resp) => return with_rl_headers(resp, 120, rl),
    };
    if !can_manage_trip(&user, &trip, membership_role.as_deref()) {
        return with_rl_headers(
            api_error(
                StatusCode::FORBIDDEN,
                "FORBIDDEN",
                "Chỉ chủ chuyến đi mới có quyền kết thúc chuyến đi.",
            ),
            120,
            rl,
        );
    }

    if trip.status != "done" {
        let _ = sqlx::query("UPDATE trips SET status = 'done', updated_at = now() WHERE id = $1")
            .bind(&trip.id)
            .execute(state.pool())
            .await;

        let summary = format!(
            "{} đã đánh dấu kết thúc chuyến đi “{}”.",
            user.display_name, trip.name
        );
        let _ = record_trip_activity(
            state.pool(),
            &trip.id,
            Some(&user.id),
            "trip:completed",
            &summary,
            json!({ "status": "done" }),
        )
        .await;
    }

    let (fresh_trip, fresh_role) = match load_scoped_trip(&state, &trip.id, Some(&user)).await {
        Ok(v) => v,
        Err(resp) => return with_rl_headers(resp, 120, rl),
    };
    let detail = match hydrate_trip_detail(
        &state,
        &fresh_trip,
        Some(&user),
        fresh_role.as_deref(),
        true,
    )
    .await
    {
        Ok(d) => d,
        Err(resp) => return with_rl_headers(resp, 120, rl),
    };
    let stats = compute_completed_trip_stats(&detail);

    with_rl_headers(
        api_json(StatusCode::OK, json!({ "trip": detail, "stats": stats })),
        120,
        rl,
    )
}

// ─── Route 9: POST /api/trips/{id}/duplicate ──────────────────────────────────

async fn handle_duplicate_trip(req: Request, trip_id: &str) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    if let Err(resp) = check_csrf(&headers, req.method(), &state.config.web_app_url) {
        return resp;
    }
    let rl = match enforce_rate_limit(&state, "trip.duplicate", &headers, 120, 60).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let user = match require_auth(&state, &headers).await {
        Ok(u) => u,
        Err(resp) => return with_rl_headers(resp, 120, rl),
    };
    if let Err(resp) = require_verified(&user) {
        return with_rl_headers(resp, 120, rl);
    }

    let (source_trip, source_role) = match load_scoped_trip(&state, trip_id, Some(&user)).await {
        Ok(v) => v,
        Err(resp) => return with_rl_headers(resp, 120, rl),
    };
    let source = match hydrate_trip_detail(
        &state,
        &source_trip,
        Some(&user),
        source_role.as_deref(),
        true,
    )
    .await
    {
        Ok(d) => d,
        Err(resp) => return with_rl_headers(resp, 120, rl),
    };

    let new_trip_id = Uuid::new_v4().to_string();
    let new_name = format!("{} (Bản sao)", source_trip.name);

    let mut tx = match state.pool().begin().await {
        Ok(t) => t,
        Err(_) => {
            return with_rl_headers(
                api_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "DB_ERROR",
                    "Không thể nhân bản chuyến đi.",
                ),
                120,
                rl,
            );
        }
    };

    if sqlx::query(
        r#"
        INSERT INTO trips (
            id, owner_id, name, start_date, departure, timezone, budget,
            status, visibility, share_token_hash, forked_from, deleted_at, created_at, updated_at
        ) VALUES ($1, $2, $3, $4, $5, $6, $7, 'planning', 'private', NULL, $8, NULL, now(), now())
        "#,
    )
    .bind(&new_trip_id)
    .bind(&user.id)
    .bind(&new_name)
    .bind(&source_trip.start_date)
    .bind(&source_trip.departure)
    .bind(&source_trip.timezone)
    .bind(source_trip.budget)
    .bind(&source_trip.id)
    .execute(&mut *tx)
    .await
    .is_err()
    {
        return with_rl_headers(
            api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "DB_ERROR",
                "Không thể nhân bản chuyến đi.",
            ),
            120,
            rl,
        );
    }

    let _ = sqlx::query(
        "INSERT INTO trip_members (trip_id, user_id, role, notify, joined_at) VALUES ($1, $2, 'owner', true, now())",
    )
    .bind(&new_trip_id)
    .bind(&user.id)
    .execute(&mut *tx)
    .await;

    if let Some(days_arr) = source.get("days").and_then(|v| v.as_array()) {
        for day in days_arr {
            let new_day_id = Uuid::new_v4().to_string();
            let pos = day.get("position").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
            let label = day
                .get("label")
                .and_then(|v| v.as_str())
                .unwrap_or("Ngày 1");
            let title = day.get("title").and_then(|v| v.as_str()).unwrap_or("");
            let date = day.get("date").and_then(|v| v.as_str());

            let _ = sqlx::query(
                r#"
                INSERT INTO days (id, trip_id, position, label, title, date, created_at, updated_at)
                VALUES ($1, $2, $3, $4, $5, $6, now(), now())
                "#,
            )
            .bind(&new_day_id)
            .bind(&new_trip_id)
            .bind(pos)
            .bind(label)
            .bind(title)
            .bind(date)
            .execute(&mut *tx)
            .await;

            if let Some(stops_arr) = day.get("stops").and_then(|v| v.as_array()) {
                for (idx, stop) in stops_arr.iter().enumerate() {
                    let stop_id = Uuid::new_v4().to_string();
                    let _ = sqlx::query(
                        r#"
                        INSERT INTO stops (
                            id, trip_id, day_id, position, place_id, custom_name, category,
                            start_time, duration_min, note, cost, lat, lng, map_url,
                            origin_name, origin_map_url, origin_lat, origin_lng, destination_name,
                            transport_mode, photo_tips, trend_idea, reference_url,
                            personal_review, personal_rating, status, checked_in_at, checked_in_by,
                            version, created_at, updated_at
                        ) VALUES (
                            $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14,
                            $15, $16, $17, $18, $19, $20, $21, $22, $23, $24, $25,
                            'todo', NULL, NULL, 1, now(), now()
                        )
                        "#,
                    )
                    .bind(&stop_id)
                    .bind(&new_trip_id)
                    .bind(&new_day_id)
                    .bind(idx as i32)
                    .bind(stop.get("placeId").and_then(|v| v.as_str()))
                    .bind(stop.get("customName").and_then(|v| v.as_str()))
                    .bind(stop.get("category").and_then(|v| v.as_str()))
                    .bind(
                        stop.get("startTime")
                            .and_then(|v| v.as_str())
                            .unwrap_or("08:00"),
                    )
                    .bind(
                        stop.get("durationMin")
                            .and_then(|v| v.as_i64())
                            .unwrap_or(60) as i32,
                    )
                    .bind(stop.get("note").and_then(|v| v.as_str()))
                    .bind(
                        stop.get("cost")
                            .and_then(|v| v.as_i64())
                            .and_then(|c| i32::try_from(c).ok()),
                    )
                    .bind(stop.get("lat").and_then(|v| v.as_f64()))
                    .bind(stop.get("lng").and_then(|v| v.as_f64()))
                    .bind(stop.get("mapUrl").and_then(|v| v.as_str()))
                    .bind(stop.get("originName").and_then(|v| v.as_str()))
                    .bind(stop.get("originMapUrl").and_then(|v| v.as_str()))
                    .bind(stop.get("originLat").and_then(|v| v.as_f64()))
                    .bind(stop.get("originLng").and_then(|v| v.as_f64()))
                    .bind(stop.get("destinationName").and_then(|v| v.as_str()))
                    .bind(stop.get("transportMode").and_then(|v| v.as_str()))
                    .bind(stop.get("photoTips").and_then(|v| v.as_str()))
                    .bind(stop.get("trendIdea").and_then(|v| v.as_str()))
                    .bind(stop.get("referenceUrl").and_then(|v| v.as_str()))
                    .bind(stop.get("personalReview").and_then(|v| v.as_str()))
                    .bind(
                        stop.get("personalRating")
                            .and_then(|v| v.as_i64())
                            .and_then(|r| i32::try_from(r).ok()),
                    )
                    .execute(&mut *tx)
                    .await;
                }
            }
        }
    }

    if tx.commit().await.is_err() {
        return with_rl_headers(
            api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "DB_ERROR",
                "Không thể lưu bản sao.",
            ),
            120,
            rl,
        );
    }

    let (new_trip, new_role) = match load_scoped_trip(&state, &new_trip_id, Some(&user)).await {
        Ok(v) => v,
        Err(resp) => return with_rl_headers(resp, 120, rl),
    };
    let detail = match hydrate_trip_detail(
        &state,
        &new_trip,
        Some(&user),
        new_role.as_deref(),
        true,
    )
    .await
    {
        Ok(d) => d,
        Err(resp) => return with_rl_headers(resp, 120, rl),
    };

    with_rl_headers(
        api_json(StatusCode::CREATED, json!({ "trip": detail })),
        120,
        rl,
    )
}

// ─── Route 10: POST /api/trips/{id}/fork ──────────────────────────────────────

async fn handle_fork_trip(req: Request, trip_id: &str) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    if let Err(resp) = check_csrf(&headers, req.method(), &state.config.web_app_url) {
        return resp;
    }
    let rl = match enforce_rate_limit(&state, "trip.fork", &headers, 120, 60).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let user = match require_auth(&state, &headers).await {
        Ok(u) => u,
        Err(resp) => return with_rl_headers(resp, 120, rl),
    };
    if let Err(resp) = require_verified(&user) {
        return with_rl_headers(resp, 120, rl);
    }

    let (source_trip, _) = match load_scoped_trip(&state, trip_id, Some(&user)).await {
        Ok(v) => v,
        Err(resp) => return with_rl_headers(resp, 120, rl),
    };

    let mut tx = match state.pool().begin().await {
        Ok(t) => t,
        Err(_) => {
            return with_rl_headers(
                api_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "DB_ERROR",
                    "Không thể sao chép chuyến đi.",
                ),
                120,
                rl,
            );
        }
    };

    let source_days = sqlx::query(
        "SELECT id, position, label, title, date FROM days WHERE trip_id = $1 ORDER BY position ASC",
    )
    .bind(&source_trip.id)
    .fetch_all(&mut *tx)
    .await
    .unwrap_or_default();

    let source_stops = sqlx::query(
        r#"
        SELECT id, day_id, position, place_id, custom_name, category, start_time,
               duration_min, note, cost, lat, lng, map_url, origin_name, origin_map_url,
               origin_lat, origin_lng, destination_name, transport_mode, photo_tips,
               trend_idea, reference_url, personal_review, personal_rating
        FROM stops
        WHERE trip_id = $1
        ORDER BY position ASC
        "#,
    )
    .bind(&source_trip.id)
    .fetch_all(&mut *tx)
    .await
    .unwrap_or_default();

    let ref_place_ids: Vec<String> = source_stops
        .iter()
        .filter_map(|r| r.try_get::<Option<String>, _>("place_id").ok().flatten())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();

    let mut place_id_map: HashMap<String, String> = HashMap::new();
    let mut copied_private_places_count = 0_usize;

    if !ref_place_ids.is_empty() {
        let source_places = sqlx::query(
            r#"
            SELECT id, region_id, owner_id, scope, name, area, category, description,
                   map_query, price_range, best_time, duration_min, tags, note, lat, lng
            FROM places
            WHERE id = ANY($1)
            "#,
        )
        .bind(&ref_place_ids)
        .fetch_all(&mut *tx)
        .await
        .unwrap_or_default();

        let mut region_id_map: HashMap<String, String> = HashMap::new();
        let private_foreign_region_ids: Vec<String> = source_places
            .iter()
            .filter(|p| {
                p.try_get::<String, _>("scope").ok().as_deref() == Some("private")
                    && p.try_get::<Option<String>, _>("owner_id")
                        .ok()
                        .flatten()
                        .as_deref()
                        != Some(user.id.as_str())
            })
            .filter_map(|p| p.try_get::<String, _>("region_id").ok())
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();

        if !private_foreign_region_ids.is_empty() {
            let src_regions = sqlx::query(
                "SELECT id, owner_id, scope, name, merged_name, aka, note, search_text FROM regions WHERE id = ANY($1)",
            )
            .bind(&private_foreign_region_ids)
            .fetch_all(&mut *tx)
            .await
            .unwrap_or_default();

            for r in &src_regions {
                let rid: String = r.try_get("id").unwrap_or_default();
                let rscope: String = r.try_get("scope").unwrap_or_default();
                let rowner: Option<String> = r.try_get("owner_id").ok().flatten();
                if rscope == "private" && rowner.as_deref() != Some(user.id.as_str()) {
                    let cloned_rid = Uuid::new_v4().to_string();
                    let _ = sqlx::query(
                        r#"
                        INSERT INTO regions (id, owner_id, scope, name, merged_name, aka, note, search_text, created_at, updated_at)
                        VALUES ($1, $2, 'private', $3, $4, $5, $6, $7, now(), now())
                        "#,
                    )
                    .bind(&cloned_rid)
                    .bind(&user.id)
                    .bind(r.try_get::<String, _>("name").unwrap_or_default())
                    .bind(r.try_get::<Option<String>, _>("merged_name").ok().flatten())
                    .bind(r.try_get::<Option<String>, _>("aka").ok().flatten())
                    .bind(r.try_get::<Option<String>, _>("note").ok().flatten())
                    .bind(r.try_get::<String, _>("search_text").unwrap_or_default())
                    .execute(&mut *tx)
                    .await;
                    region_id_map.insert(rid, cloned_rid);
                } else {
                    region_id_map.insert(rid.clone(), rid);
                }
            }
        }

        for p in &source_places {
            let pid: String = p.try_get("id").unwrap_or_default();
            let pscope: String = p.try_get("scope").unwrap_or_default();
            let powner: Option<String> = p.try_get("owner_id").ok().flatten();
            if pscope == "private" && powner.as_deref() != Some(user.id.as_str()) {
                let cloned_pid = Uuid::new_v4().to_string();
                let orig_rid: String = p.try_get("region_id").unwrap_or_default();
                let target_rid = region_id_map.get(&orig_rid).cloned().unwrap_or(orig_rid);
                let tags: Value = p.try_get("tags").unwrap_or_else(|_| json!([]));
                let name: String = p.try_get("name").unwrap_or_default();
                let area: String = p.try_get("area").unwrap_or_default();
                let desc: String = p.try_get("description").unwrap_or_default();
                let search_text = normalize_vietnamese_search(&format!("{name} {area} {desc}"));
                let _ = sqlx::query(
                    r#"
                    INSERT INTO places (
                        id, region_id, owner_id, scope, name, area, category, description,
                        map_query, price_range, best_time, duration_min, tags, hot, note,
                        lat, lng, forked_from, search_text, created_at, updated_at
                    ) VALUES (
                        $1, $2, $3, 'private', $4, $5, $6, $7, $8, $9, $10, $11, $12,
                        false, $13, $14, $15, $16, $17, now(), now()
                    )
                    "#,
                )
                .bind(&cloned_pid)
                .bind(&target_rid)
                .bind(&user.id)
                .bind(&name)
                .bind(&area)
                .bind(p.try_get::<String, _>("category").unwrap_or_default())
                .bind(&desc)
                .bind(p.try_get::<String, _>("map_query").unwrap_or_default())
                .bind(p.try_get::<Option<String>, _>("price_range").ok().flatten())
                .bind(p.try_get::<Option<String>, _>("best_time").ok().flatten())
                .bind(p.try_get::<i32, _>("duration_min").unwrap_or(60))
                .bind(&tags)
                .bind(p.try_get::<Option<String>, _>("note").ok().flatten())
                .bind(p.try_get::<Option<f64>, _>("lat").ok().flatten())
                .bind(p.try_get::<Option<f64>, _>("lng").ok().flatten())
                .bind(&pid)
                .bind(&search_text)
                .execute(&mut *tx)
                .await;
                place_id_map.insert(pid, cloned_pid);
                copied_private_places_count += 1;
            } else {
                place_id_map.insert(pid.clone(), pid);
            }
        }
    }

    let created_trip_id = Uuid::new_v4().to_string();
    let new_name = format!("{} (Bản sao)", source_trip.name);

    if sqlx::query(
        r#"
        INSERT INTO trips (
            id, owner_id, name, start_date, departure, timezone, budget,
            status, visibility, share_token_hash, hide_costs_in_share, hide_lodging_in_share,
            forked_from, deleted_at, created_at, updated_at
        ) VALUES (
            $1, $2, $3, $4, $5, $6, $7, 'planning', 'private', NULL, true, true,
            $8, NULL, now(), now()
        )
        "#,
    )
    .bind(&created_trip_id)
    .bind(&user.id)
    .bind(&new_name)
    .bind(&source_trip.start_date)
    .bind(&source_trip.departure)
    .bind(&source_trip.timezone)
    .bind(source_trip.budget)
    .bind(&source_trip.id)
    .execute(&mut *tx)
    .await
    .is_err()
    {
        return with_rl_headers(
            api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "DB_ERROR",
                "Không thể sao chép chuyến đi.",
            ),
            120,
            rl,
        );
    }

    let _ = sqlx::query(
        "INSERT INTO trip_members (trip_id, user_id, role, notify, joined_at) VALUES ($1, $2, 'owner', true, now())",
    )
    .bind(&created_trip_id)
    .bind(&user.id)
    .execute(&mut *tx)
    .await;

    let mut day_id_map: HashMap<String, String> = HashMap::new();
    for (idx, sd) in source_days.iter().enumerate() {
        let old_did: String = sd.try_get("id").unwrap_or_default();
        let new_did = Uuid::new_v4().to_string();
        day_id_map.insert(old_did, new_did.clone());
        let _ = sqlx::query(
            "INSERT INTO days (id, trip_id, position, label, title, date, created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $6, now(), now())",
        )
        .bind(&new_did)
        .bind(&created_trip_id)
        .bind(idx as i32)
        .bind(sd.try_get::<String, _>("label").unwrap_or_default())
        .bind(sd.try_get::<String, _>("title").unwrap_or_default())
        .bind(sd.try_get::<Option<String>, _>("date").ok().flatten())
        .execute(&mut *tx)
        .await;
    }

    for ss in &source_stops {
        let old_did: String = ss.try_get("day_id").unwrap_or_default();
        let Some(target_did) = day_id_map.get(&old_did) else {
            continue;
        };
        let orig_pid: Option<String> = ss.try_get("place_id").ok().flatten();
        let mapped_pid = orig_pid.and_then(|p| place_id_map.get(&p).cloned());
        let _ = sqlx::query(
            r#"
            INSERT INTO stops (
                id, trip_id, day_id, position, place_id, custom_name, category,
                start_time, duration_min, note, cost, lat, lng, map_url,
                origin_name, origin_map_url, origin_lat, origin_lng, destination_name,
                transport_mode, photo_tips, trend_idea, reference_url,
                personal_review, personal_rating, status, checked_in_at, checked_in_by,
                reminder_sent_at, version, created_at, updated_at
            ) VALUES (
                $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14,
                $15, $16, $17, $18, $19, $20, $21, $22, $23, $24, $25,
                'todo', NULL, NULL, NULL, 1, now(), now()
            )
            "#,
        )
        .bind(Uuid::new_v4().to_string())
        .bind(&created_trip_id)
        .bind(target_did)
        .bind(ss.try_get::<i32, _>("position").unwrap_or(0))
        .bind(&mapped_pid)
        .bind(
            ss.try_get::<Option<String>, _>("custom_name")
                .ok()
                .flatten(),
        )
        .bind(ss.try_get::<Option<String>, _>("category").ok().flatten())
        .bind(
            ss.try_get::<String, _>("start_time")
                .unwrap_or_else(|_| "08:00".to_string()),
        )
        .bind(ss.try_get::<i32, _>("duration_min").unwrap_or(60))
        .bind(ss.try_get::<Option<String>, _>("note").ok().flatten())
        .bind(ss.try_get::<Option<i32>, _>("cost").ok().flatten())
        .bind(ss.try_get::<Option<f64>, _>("lat").ok().flatten())
        .bind(ss.try_get::<Option<f64>, _>("lng").ok().flatten())
        .bind(ss.try_get::<Option<String>, _>("map_url").ok().flatten())
        .bind(
            ss.try_get::<Option<String>, _>("origin_name")
                .ok()
                .flatten(),
        )
        .bind(
            ss.try_get::<Option<String>, _>("origin_map_url")
                .ok()
                .flatten(),
        )
        .bind(ss.try_get::<Option<f64>, _>("origin_lat").ok().flatten())
        .bind(ss.try_get::<Option<f64>, _>("origin_lng").ok().flatten())
        .bind(
            ss.try_get::<Option<String>, _>("destination_name")
                .ok()
                .flatten(),
        )
        .bind(
            ss.try_get::<Option<String>, _>("transport_mode")
                .ok()
                .flatten(),
        )
        .bind(ss.try_get::<Option<String>, _>("photo_tips").ok().flatten())
        .bind(ss.try_get::<Option<String>, _>("trend_idea").ok().flatten())
        .bind(
            ss.try_get::<Option<String>, _>("reference_url")
                .ok()
                .flatten(),
        )
        .bind(
            ss.try_get::<Option<String>, _>("personal_review")
                .ok()
                .flatten(),
        )
        .bind(
            ss.try_get::<Option<i32>, _>("personal_rating")
                .ok()
                .flatten(),
        )
        .execute(&mut *tx)
        .await;
    }

    if tx.commit().await.is_err() {
        return with_rl_headers(
            api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "DB_ERROR",
                "Không thể lưu lịch trình đã sao chép.",
            ),
            120,
            rl,
        );
    }

    let summary = format!(
        "{} đã lưu lịch trình từ “{}”.",
        user.display_name, source_trip.name
    );
    let _ = record_trip_activity(
        state.pool(),
        &created_trip_id,
        Some(&user.id),
        "trip:forked",
        &summary,
        json!({
            "sourceTripId": source_trip.id,
            "copiedPrivatePlacesCount": copied_private_places_count,
        }),
    )
    .await;

    let (forked_trip, forked_role) =
        match load_scoped_trip(&state, &created_trip_id, Some(&user)).await {
            Ok(v) => v,
            Err(resp) => return with_rl_headers(resp, 120, rl),
        };
    let detail = match hydrate_trip_detail(
        &state,
        &forked_trip,
        Some(&user),
        forked_role.as_deref(),
        true,
    )
    .await
    {
        Ok(d) => d,
        Err(resp) => return with_rl_headers(resp, 120, rl),
    };

    with_rl_headers(
        api_json(
            StatusCode::CREATED,
            json!({
                "trip": detail,
                "copiedPrivatePlacesCount": copied_private_places_count,
            }),
        ),
        120,
        rl,
    )
}

// ─── Route 11: GET /api/trips/{id}/activity ───────────────────────────────────

async fn query_activity_feed(
    pool: &sqlx::PgPool,
    trip_id: &str,
    after_seq: Option<i32>,
    limit: i64,
) -> Vec<Value> {
    let is_replay = after_seq.is_some_and(|s| s > 0);
    let rows = if is_replay {
        sqlx::query(
            r#"
            SELECT a.seq, a.id, a.trip_id, a.actor_id, a.event_type, a.summary, a.payload, a.created_at,
                   u.display_name AS actor_display_name, u.username AS actor_username
            FROM activity_log a
            LEFT JOIN users u ON a.actor_id = u.id
            WHERE a.trip_id = $1 AND a.seq > $2
            ORDER BY a.seq ASC
            LIMIT $3
            "#,
        )
        .bind(trip_id)
        .bind(after_seq.unwrap_or(0))
        .bind(limit)
        .fetch_all(pool)
        .await
    } else {
        sqlx::query(
            r#"
            SELECT a.seq, a.id, a.trip_id, a.actor_id, a.event_type, a.summary, a.payload, a.created_at,
                   u.display_name AS actor_display_name, u.username AS actor_username
            FROM activity_log a
            LEFT JOIN users u ON a.actor_id = u.id
            WHERE a.trip_id = $1
            ORDER BY a.seq DESC
            LIMIT $2
            "#,
        )
        .bind(trip_id)
        .bind(limit)
        .fetch_all(pool)
        .await
    };

    rows.unwrap_or_default()
        .iter()
        .map(|r| {
            let display_name: Option<String> = r.try_get("actor_display_name").ok().flatten();
            let username: Option<String> = r.try_get("actor_username").ok().flatten();
            let actor_label = display_name.or(username);
            let created_at: DateTime<Utc> = r.try_get("created_at").unwrap_or_else(|_| Utc::now());
            json!({
                "seq": r.try_get::<i32, _>("seq").unwrap_or(0),
                "id": r.try_get::<String, _>("id").unwrap_or_default(),
                "tripId": r.try_get::<String, _>("trip_id").unwrap_or_default(),
                "actorId": r.try_get::<Option<String>, _>("actor_id").ok().flatten(),
                "actorDisplayName": actor_label,
                "eventType": r.try_get::<String, _>("event_type").unwrap_or_default(),
                "summary": r.try_get::<String, _>("summary").unwrap_or_default(),
                "payload": r.try_get::<Value, _>("payload").unwrap_or_else(|_| json!({})),
                "createdAt": created_at.to_rfc3339(),
            })
        })
        .collect()
}

async fn handle_list_activity(req: Request, trip_id: &str) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    let rl = match enforce_rate_limit(&state, "trip.activity.list", &headers, 120, 60).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let user = match require_auth(&state, &headers).await {
        Ok(u) => u,
        Err(resp) => return with_rl_headers(resp, 120, rl),
    };

    let (trip, membership_role) = match load_scoped_trip(&state, trip_id, Some(&user)).await {
        Ok(v) => v,
        Err(resp) => return with_rl_headers(resp, 120, rl),
    };
    if !can_view_trip(Some(&user), &trip, membership_role.as_deref()) {
        return with_rl_headers(
            api_error(
                StatusCode::FORBIDDEN,
                "FORBIDDEN",
                "Bạn không có quyền xem nhật ký hoạt động của chuyến đi này.",
            ),
            120,
            rl,
        );
    }

    let qparams = parse_query_params(req.uri());
    let after_seq = qparams
        .get("afterSeq")
        .and_then(|s| s.parse::<i32>().ok())
        .filter(|&n| n > 0);
    let activities = query_activity_feed(state.pool(), &trip.id, after_seq, 40).await;

    with_rl_headers(
        api_json(StatusCode::OK, json!({ "activities": activities })),
        120,
        rl,
    )
}

// ─── Route 12: GET /api/trips/{id}/events (SSE) ───────────────────────────────

async fn handle_trip_events(req: Request, trip_id: &str) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    let rl = match enforce_rate_limit(&state, "trip.events.stream", &headers, 120, 60).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let user = match require_auth(&state, &headers).await {
        Ok(u) => u,
        Err(resp) => return with_rl_headers(resp, 120, rl),
    };

    let (trip, membership_role) = match load_scoped_trip(&state, trip_id, Some(&user)).await {
        Ok(v) => v,
        Err(resp) => return with_rl_headers(resp, 120, rl),
    };
    if !can_subscribe_trip_events(&user, &trip, membership_role.as_deref()) {
        return with_rl_headers(
            api_error(
                StatusCode::FORBIDDEN,
                "FORBIDDEN",
                "Bạn không có quyền kết nối luồng trực tiếp của chuyến đi này.",
            ),
            120,
            rl,
        );
    }

    let qparams = parse_query_params(req.uri());
    let raw_last_id = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string())
        .or_else(|| qparams.get("lastEventId").cloned());
    let after_seq = raw_last_id
        .and_then(|s| s.parse::<i32>().ok())
        .filter(|&n| n > 0);

    let missed = if after_seq.is_some() {
        query_activity_feed(state.pool(), &trip.id, after_seq, 100).await
    } else {
        Vec::new()
    };

    let initial_presence = heartbeat_presence(&trip.id, &user);
    let mut initial_events: Vec<Result<Event, Infallible>> = Vec::new();
    initial_events.push(Ok(Event::default()
        .event("connected")
        .data(json!({ "tripId": trip.id, "userId": user.id }).to_string())));
    initial_events.push(Ok(Event::default()
        .event("presence")
        .data(json!({ "members": initial_presence }).to_string())));

    for ev in missed {
        let seq = ev.get("seq").and_then(|v| v.as_i64());
        let mut e = Event::default().event("activity").data(ev.to_string());
        if let Some(id_num) = seq {
            e = e.id(id_num.to_string());
        }
        initial_events.push(Ok(e));
    }

    let target_channel = format!("trip:{}", trip.id);
    let rx = state.realtime_tx.subscribe();
    let live_stream = BroadcastStream::new(rx).filter_map(move |msg| {
        crate::services::realtime::sse_event_from_broadcast(msg, &target_channel)
    });

    let combined = futures_util::stream::iter(initial_events).chain(live_stream);
    let sse = Sse::new(combined).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(25))
            .text("keepalive"),
    );

    let mut resp = sse.into_response();
    apply_security_headers(resp.headers_mut(), true);
    resp.headers_mut().insert(
        HeaderName::from_static("cache-control"),
        HeaderValue::from_static("no-cache, no-transform"),
    );
    resp.headers_mut().insert(
        HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    );
    with_rl_headers(resp, 120, rl)
}

// ─── Route 13: POST /api/trips/{id}/notify ────────────────────────────────────

async fn handle_notify_trip_members(req: Request, trip_id: &str) -> Response {
    let state = get_state().await;
    let headers_clone = req.headers().clone();
    if let Err(resp) = check_csrf(&headers_clone, req.method(), &state.config.web_app_url) {
        return resp;
    }
    let rl = match enforce_rate_limit(&state, "trips.notify", &headers_clone, 120, 60).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let user = match require_auth(&state, &headers_clone).await {
        Ok(u) => u,
        Err(resp) => return with_rl_headers(resp, 120, rl),
    };
    if let Err(resp) = require_verified(&user) {
        return with_rl_headers(resp, 120, rl);
    }

    let (_, body) = match read_json_body(req, MAX_JSON_BODY_BYTES).await {
        Ok(v) => v,
        Err(resp) => return with_rl_headers(resp, 120, rl),
    };

    let custom_title = body
        .get("title")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if let Some(ref t) = custom_title
        && t.chars().count() > 120
    {
        return with_rl_headers(
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Tiêu đề thông báo tối đa 120 ký tự.",
            ),
            120,
            rl,
        );
    }

    let custom_message = body
        .get("message")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if let Some(ref m) = custom_message
        && m.chars().count() > 280
    {
        return with_rl_headers(
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Lời nhắn tối đa 280 ký tự.",
            ),
            120,
            rl,
        );
    }
    let change_summary = body
        .get("changeSummary")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "đã cập nhật lịch trình chuyến đi".to_string());
    if change_summary.chars().count() > 200 {
        return with_rl_headers(
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Tóm tắt thay đổi tối đa 200 ký tự.",
            ),
            120,
            rl,
        );
    }
    let send_email = body
        .get("sendEmail")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);

    let (trip, membership_role) = match load_scoped_trip(&state, trip_id, Some(&user)).await {
        Ok(v) => v,
        Err(resp) => return with_rl_headers(resp, 120, rl),
    };
    if !can_edit_trip(&user, &trip, membership_role.as_deref()) {
        return with_rl_headers(
            api_error(
                StatusCode::FORBIDDEN,
                "FORBIDDEN",
                "Bạn không có quyền gửi thông báo cho chuyến đi này.",
            ),
            120,
            rl,
        );
    }

    let member_rows = sqlx::query("SELECT user_id, notify FROM trip_members WHERE trip_id = $1")
        .bind(&trip.id)
        .fetch_all(state.pool())
        .await
        .unwrap_or_default();

    let mut recipient_ids: HashSet<String> = HashSet::new();
    let mut owner_opted_out = false;
    for mr in &member_rows {
        let uid: String = mr.try_get("user_id").unwrap_or_default();
        let notify: bool = mr.try_get("notify").unwrap_or(true);
        if uid == trip.owner_id && !notify {
            owner_opted_out = true;
        } else if notify {
            recipient_ids.insert(uid);
        }
    }
    if !owner_opted_out {
        recipient_ids.insert(trip.owner_id.clone());
    }
    recipient_ids.remove(&user.id);

    let eligible_count = recipient_ids.len();
    let mut notified_count = 0_usize;
    let trip_url = format!(
        "{}/trips/{}",
        state.config.web_app_url.trim_end_matches('/'),
        trip.id
    );
    let title = custom_title.unwrap_or_else(|| format!("Cập nhật lịch trình: {}", trip.name));
    let body_text = if let Some(ref msg) = custom_message {
        format!("{} {change_summary}: “{msg}”", user.display_name)
    } else {
        format!("{} {change_summary}.", user.display_name)
    };

    let mut notified_user_ids: Vec<String> = Vec::new();
    for rid in &recipient_ids {
        let nid = Uuid::new_v4().to_string();
        let singleton_key = format!("trip-notify:{}:{}:{}", trip.id, rid, nid);
        if sqlx::query(
            r#"
            INSERT INTO notifications (
                id, user_id, trip_id, stop_id, singleton_key, kind, title, body, url, read_at, created_at
            ) VALUES ($1, $2, $3, NULL, $4, 'trip_itinerary_updated', $5, $6, $7, NULL, now())
            "#,
        )
        .bind(&nid)
        .bind(rid)
        .bind(&trip.id)
        .bind(&singleton_key)
        .bind(&title)
        .bind(&body_text)
        .bind(&trip_url)
        .execute(state.pool())
        .await
        .is_ok()
        {
            notified_count += 1;
            notified_user_ids.push(rid.clone());
            crate::services::realtime::publish(
                &state,
                crate::services::realtime::RealtimeEnvelope::new(
                    format!("user:{rid}"),
                    "notification",
                    json!({
                        "id": nid,
                        "userId": rid,
                        "tripId": trip.id,
                        "kind": "trip_itinerary_updated",
                        "title": title,
                        "body": body_text,
                        "url": trip_url,
                    }),
                )
                .with_trip_id(&trip.id),
            );
        }
    }

    if !notified_user_ids.is_empty() {
        let _ = crate::services::push::send_to_users(
            state.pool(),
            &notified_user_ids,
            &crate::services::push::PushPayload {
                title: title.clone(),
                body: body_text.clone(),
                url: trip_url.clone(),
                tag: format!("trip-notify-{}", trip.id),
            },
        )
        .await;
    }

    let mut emailed_count = 0_usize;
    let mut email_driver = if send_email {
        crate::mail::configured_mail_driver()
    } else {
        "disabled"
    };

    if send_email && !recipient_ids.is_empty() {
        let recipient_vec: Vec<String> = recipient_ids.iter().cloned().collect();
        let user_rows = sqlx::query("SELECT email FROM users WHERE id = ANY($1)")
            .bind(&recipient_vec)
            .fetch_all(state.pool())
            .await
            .unwrap_or_default();

        let (email_subject, email_text, email_html) = crate::mail::build_trip_notify_email(
            &trip.name,
            &user.display_name,
            &title,
            &change_summary,
            custom_message.as_deref(),
            &trip_url,
        );

        let recipient_emails: Vec<String> = user_rows
            .iter()
            .filter_map(|r| r.try_get::<String, _>("email").ok())
            .map(|e| e.trim().to_string())
            .filter(|e| !e.is_empty() && e.contains('@'))
            .collect();

        let send_futs = recipient_emails.into_iter().map(|recipient_email| {
            let state_ref = &state;
            let subject_ref = &email_subject;
            let text_ref = &email_text;
            let html_ref = &email_html;
            async move {
                crate::mail::send_email(
                    state_ref,
                    &recipient_email,
                    subject_ref,
                    text_ref,
                    html_ref,
                )
                .await
            }
        });

        for res in futures_util::future::join_all(send_futs).await {
            match res {
                Ok(delivery) => {
                    email_driver = delivery.as_str();
                    if matches!(
                        delivery,
                        crate::mail::EmailDelivery::Smtp | crate::mail::EmailDelivery::LocalOutbox
                    ) {
                        emailed_count += 1;
                    }
                }
                Err(err) => {
                    tracing::warn!(
                        trip_id = %trip.id,
                        error = %err,
                        "failed to send trip notify email"
                    );
                }
            }
        }
    }

    let activity_summary = format!(
        "{} đã gửi thông báo cập nhật lịch trình tới {notified_count} thành viên.",
        user.display_name
    );
    let _ = record_trip_activity(
        state.pool(),
        &trip.id,
        Some(&user.id),
        "trip:updated",
        &activity_summary,
        json!({
            "tripId": trip.id,
            "notifiedCount": notified_count,
            "eligibleMemberCount": eligible_count,
            "emailedCount": emailed_count,
        }),
    )
    .await;

    with_rl_headers(
        api_json(
            StatusCode::OK,
            json!({
                "notifiedCount": notified_count,
                "eligibleMemberCount": eligible_count,
                "emailedCount": emailed_count,
                "emailDriver": email_driver,
                "tripUrl": trip_url,
            }),
        ),
        120,
        rl,
    )
}

// ─── Route 14: POST & DELETE /api/trips/{id}/presence ─────────────────────────

async fn handle_presence_heartbeat(req: Request, trip_id: &str) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    if let Err(resp) = check_csrf(&headers, req.method(), &state.config.web_app_url) {
        return resp;
    }
    let rl = match enforce_rate_limit(&state, "trip.presence.heartbeat", &headers, 120, 60).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let user = match require_auth(&state, &headers).await {
        Ok(u) => u,
        Err(resp) => return with_rl_headers(resp, 120, rl),
    };
    let (trip, membership_role) = match load_scoped_trip(&state, trip_id, Some(&user)).await {
        Ok(v) => v,
        Err(resp) => return with_rl_headers(resp, 120, rl),
    };
    if !can_subscribe_trip_events(&user, &trip, membership_role.as_deref()) {
        return with_rl_headers(
            api_error(
                StatusCode::FORBIDDEN,
                "FORBIDDEN",
                "Bạn không có quyền truy cập.",
            ),
            120,
            rl,
        );
    }

    let members = heartbeat_presence(&trip.id, &user);
    crate::services::realtime::publish(
        &state,
        crate::services::realtime::RealtimeEnvelope::new(
            format!("trip:{}", trip.id),
            "presence",
            json!({ "members": members }),
        )
        .with_trip_id(&trip.id),
    );

    with_rl_headers(
        api_json(StatusCode::OK, json!({ "members": members })),
        120,
        rl,
    )
}

async fn handle_presence_leave(req: Request, trip_id: &str) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    if let Err(resp) = check_csrf(&headers, req.method(), &state.config.web_app_url) {
        return resp;
    }
    let rl = match enforce_rate_limit(&state, "trip.presence.leave", &headers, 120, 60).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let user = match require_auth(&state, &headers).await {
        Ok(u) => u,
        Err(resp) => return with_rl_headers(resp, 120, rl),
    };
    let (trip, membership_role) = match load_scoped_trip(&state, trip_id, Some(&user)).await {
        Ok(v) => v,
        Err(resp) => return with_rl_headers(resp, 120, rl),
    };
    if !can_subscribe_trip_events(&user, &trip, membership_role.as_deref()) {
        return with_rl_headers(
            api_error(
                StatusCode::FORBIDDEN,
                "FORBIDDEN",
                "Bạn không có quyền truy cập.",
            ),
            120,
            rl,
        );
    }

    let members = remove_presence(&trip.id, &user.id);
    crate::services::realtime::publish(
        &state,
        crate::services::realtime::RealtimeEnvelope::new(
            format!("trip:{}", trip.id),
            "presence",
            json!({ "members": members }),
        )
        .with_trip_id(&trip.id),
    );

    with_rl_headers(
        api_json(StatusCode::OK, json!({ "members": members })),
        120,
        rl,
    )
}

// ─── Route 15: GET /api/trips/{id}/recommendations ────────────────────────────

async fn handle_trip_recommendations(req: Request, trip_id: &str) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    let rl = match enforce_rate_limit(&state, "trip.recommendations", &headers, 120, 60).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let user = match require_auth(&state, &headers).await {
        Ok(u) => u,
        Err(resp) => return with_rl_headers(resp, 120, rl),
    };

    let qparams = parse_query_params(req.uri());
    let radius_km = qparams
        .get("radiusKm")
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|v| v.is_finite())
        .unwrap_or(15.0)
        .clamp(0.5, 50.0);
    let limit = qparams
        .get("limit")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(6)
        .clamp(1, 20);
    let day_id = qparams
        .get("dayId")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let cat_filter = qparams
        .get("category")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let (trip, membership_role) = match load_scoped_trip(&state, trip_id, Some(&user)).await {
        Ok(v) => v,
        Err(resp) => return with_rl_headers(resp, 120, rl),
    };

    if let Some(ref did) = day_id {
        let day_exists = sqlx::query("SELECT id FROM days WHERE id = $1 AND trip_id = $2 LIMIT 1")
            .bind(did)
            .bind(&trip.id)
            .fetch_optional(state.pool())
            .await
            .ok()
            .flatten()
            .is_some();
        if !day_exists {
            return with_rl_headers(
                api_error(
                    StatusCode::NOT_FOUND,
                    "NOT_FOUND",
                    "Không tìm thấy ngày trong chuyến đi.",
                ),
                120,
                rl,
            );
        }
    }

    let is_member_or_admin = membership_role.is_some() || user.role == "admin";
    let hide_lodging = !is_member_or_admin && trip.hide_lodging_in_share;

    let stop_rows = sqlx::query(
        r#"
        SELECT s.id, s.day_id, s.place_id, s.custom_name, s.category, s.status, s.lat, s.lng,
               p.lat AS place_lat, p.lng AS place_lng, p.name AS place_name, p.category AS place_cat
        FROM stops s
        LEFT JOIN places p ON p.id = s.place_id
        WHERE s.trip_id = $1
        ORDER BY s.position ASC
        "#,
    )
    .bind(&trip.id)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default();

    let mut exclude_place_ids: HashSet<String> = HashSet::new();
    let mut anchors: Vec<(String, String, f64, f64)> = Vec::new();
    let mut anchor_place_ids: Vec<String> = Vec::new();

    for sr in &stop_rows {
        let status: String = sr.try_get("status").unwrap_or_default();
        if status == "skipped" {
            continue;
        }
        let pid: Option<String> = sr.try_get("place_id").ok().flatten();
        let sc: Option<String> = sr.try_get("category").ok().flatten();
        let pc: Option<String> = sr.try_get("place_cat").ok().flatten();
        if hide_lodging && resolve_stop_category(sc.as_deref(), pc.as_deref()) == "luu-tru" {
            continue;
        }
        if let Some(ref p) = pid {
            exclude_place_ids.insert(p.clone());
            anchor_place_ids.push(p.clone());
        }
        let s_did: String = sr.try_get("day_id").unwrap_or_default();
        if let Some(ref target_did) = day_id
            && &s_did != target_did
        {
            continue;
        }
        let lat = sr
            .try_get::<Option<f64>, _>("lat")
            .ok()
            .flatten()
            .or_else(|| sr.try_get::<Option<f64>, _>("place_lat").ok().flatten());
        let lng = sr
            .try_get::<Option<f64>, _>("lng")
            .ok()
            .flatten()
            .or_else(|| sr.try_get::<Option<f64>, _>("place_lng").ok().flatten());
        if let (Some(la), Some(ln)) = (lat, lng)
            && la.is_finite()
            && ln.is_finite()
        {
            let sid: String = sr.try_get("id").unwrap_or_default();
            let label = sr
                .try_get::<Option<String>, _>("custom_name")
                .ok()
                .flatten()
                .or_else(|| sr.try_get::<Option<String>, _>("place_name").ok().flatten())
                .unwrap_or_else(|| "Điểm dừng".to_string());
            anchors.push((sid, label, la, ln));
        }
    }

    let mut nearby: Vec<Value> = Vec::new();
    if !anchors.is_empty() {
        let candidate_rows = sqlx::query(
            r#"
            SELECT id, region_id, owner_id, scope, name, area, category, description,
                   map_query, price_range, best_time, duration_min, tags, hot, note,
                   lat, lng, forked_from, likes_count, created_at, updated_at
            FROM places
            WHERE is_active = true AND scope IN ('system', 'public')
              AND lat IS NOT NULL AND lng IS NOT NULL
            LIMIT 400
            "#,
        )
        .fetch_all(state.pool())
        .await
        .unwrap_or_default();

        let mut scored: Vec<(f64, Value)> = Vec::new();
        for pr in &candidate_rows {
            let pid: String = pr.try_get("id").unwrap_or_default();
            if exclude_place_ids.contains(&pid) {
                continue;
            }
            let pcat: String = pr.try_get("category").unwrap_or_default();
            if let Some(ref cf) = cat_filter
                && &pcat != cf
            {
                continue;
            }
            let (Some(plat), Some(plng)) = (
                pr.try_get::<Option<f64>, _>("lat").ok().flatten(),
                pr.try_get::<Option<f64>, _>("lng").ok().flatten(),
            ) else {
                continue;
            };
            let mut best: Option<(f64, &str, &str)> = None;
            for (sid, slabel, alat, alng) in &anchors {
                let d = haversine_km(*alat, *alng, plat, plng);
                if d <= radius_km && best.is_none_or(|b| d < b.0) {
                    best = Some((d, sid.as_str(), slabel.as_str()));
                }
            }
            if let Some((dist, n_sid, n_label)) = best
                && let Ok(dto) = place_row_to_dto(pr)
            {
                let rounded = (dist * 100.0).round() / 100.0;
                scored.push((
                    dist,
                    json!({
                        "place": dto,
                        "distanceKm": rounded,
                        "nearestStopId": n_sid,
                        "nearestStopLabel": n_label,
                    }),
                ));
            }
        }
        scored.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        nearby = scored.into_iter().take(limit).map(|(_, v)| v).collect();
    }

    let mut similar: Vec<Value> = Vec::new();
    if !anchor_place_ids.is_empty() {
        let sim_rows = sqlx::query(
            r#"
            SELECT ps.similar_place_id, ps.score, ps.reason,
                   p.id, p.region_id, p.owner_id, p.scope, p.name, p.area, p.category,
                   p.description, p.map_query, p.price_range, p.best_time, p.duration_min,
                   p.tags, p.hot, p.note, p.lat, p.lng, p.forked_from, p.likes_count,
                   p.created_at, p.updated_at
            FROM place_similar ps
            INNER JOIN places p ON p.id = ps.similar_place_id
            WHERE ps.place_id = ANY($1) AND p.is_active = true AND p.scope IN ('system', 'public')
            ORDER BY ps.score DESC
            LIMIT 50
            "#,
        )
        .bind(&anchor_place_ids)
        .fetch_all(state.pool())
        .await
        .unwrap_or_default();

        let mut seen: HashSet<String> = HashSet::new();
        for sr in &sim_rows {
            let pid: String = sr.try_get("id").unwrap_or_default();
            if exclude_place_ids.contains(&pid) || !seen.insert(pid) {
                continue;
            }
            let pcat: String = sr.try_get("category").unwrap_or_default();
            if let Some(ref cf) = cat_filter
                && &pcat != cf
            {
                continue;
            }
            if let Ok(dto) = place_row_to_dto(sr) {
                let score: f64 = sr.try_get("score").unwrap_or(0.0);
                let reason: Option<String> = sr.try_get("reason").ok().flatten();
                similar.push(json!({
                    "place": dto,
                    "score": score,
                    "reason": reason,
                }));
                if similar.len() >= limit {
                    break;
                }
            }
        }
    }

    with_rl_headers(
        api_json(
            StatusCode::OK,
            json!({
                "ok": true,
                "tripId": trip.id,
                "dayId": day_id,
                "nearby": nearby,
                "similar": similar,
            }),
        ),
        120,
        rl,
    )
}

// ─── Route 16: GET /api/trips/{id}/poster (SVG) ───────────────────────────────

fn escape_xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn truncate_str(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        s.to_string()
    } else {
        let prefix: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{prefix}…")
    }
}

fn render_trip_poster_svg(trip: &Value, format: &str, theme: &str, hide_costs: bool) -> String {
    let (width, height) = if format == "square" {
        (1080, 1080)
    } else {
        (1080, 1920)
    };
    let (bg1, bg2, card_bg, text_color, muted_color, accent_color) = match theme {
        "hoang-hon" => (
            "#271538",
            "#E77C43",
            "rgba(24,12,34,0.45)",
            "#FFF7ED",
            "#FED7AA",
            "#FDBA74",
        ),
        "toi-gian" => (
            "#FBF8F3", "#F3ECE1", "#FFFFFF", "#1C1917", "#78716C", "#B45309",
        ),
        _ => (
            "#083D56",
            "#14B8A6",
            "rgba(255,255,255,0.16)",
            "#FFFFFF",
            "#CCFBF1",
            "#FDE047",
        ),
    };

    let name = escape_xml(&truncate_str(
        trip.get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("Chuyến đi"),
        48,
    ));
    let departure = trip
        .get("departure")
        .and_then(|v| v.as_str())
        .map(|s| escape_xml(&truncate_str(s, 36)));

    let days_arr = trip
        .get("days")
        .and_then(|v| v.as_array())
        .map(|a| a.as_slice())
        .unwrap_or(&[]);
    let total_days = days_arr.len();
    let total_stops: usize = days_arr
        .iter()
        .map(|d| {
            d.get("stops")
                .and_then(|s| s.as_array())
                .map(|a| a.len())
                .unwrap_or(0)
        })
        .sum();
    let total_cost: i64 = days_arr
        .iter()
        .flat_map(|d| {
            d.get("stops")
                .and_then(|s| s.as_array())
                .into_iter()
                .flatten()
        })
        .filter_map(|s| s.get("cost").and_then(|v| v.as_i64()))
        .sum();

    let max_days = if format == "square" { 3 } else { 4 };
    let max_stops = if format == "square" { 3 } else { 5 };

    let mut body_svg = String::new();
    let mut y = 320_i32;
    for day in days_arr.iter().take(max_days) {
        let label = escape_xml(day.get("label").and_then(|v| v.as_str()).unwrap_or("Ngày"));
        let title = escape_xml(&truncate_str(
            day.get("title").and_then(|v| v.as_str()).unwrap_or(""),
            34,
        ));
        let heading = if title.is_empty() {
            label
        } else {
            format!("{label}: {title}")
        };
        body_svg.push_str(&format!(
            r#"<rect x="64" y="{y}" width="{}" height="48" rx="14" fill="{accent_color}" opacity="0.22"/>"#,
            width - 128
        ));
        body_svg.push_str(&format!(
            r#"<text x="88" y="{}" font-family="sans-serif" font-size="24" font-weight="700" fill="{accent_color}">{heading}</text>"#,
            y + 32
        ));
        y += 66;

        if let Some(stops_arr) = day.get("stops").and_then(|v| v.as_array()) {
            for stop in stops_arr.iter().take(max_stops) {
                let st_time =
                    escape_xml(stop.get("startTime").and_then(|v| v.as_str()).unwrap_or(""));
                let st_name = stop
                    .get("customName")
                    .and_then(|v| v.as_str())
                    .or_else(|| {
                        stop.get("place")
                            .and_then(|p| p.get("name"))
                            .and_then(|v| v.as_str())
                    })
                    .unwrap_or("Điểm dừng");
                let st_name_esc = escape_xml(&truncate_str(st_name, 42));
                body_svg.push_str(&format!(
                    r#"<rect x="64" y="{y}" width="{}" height="52" rx="12" fill="{card_bg}"/>"#,
                    width - 128
                ));
                body_svg.push_str(&format!(
                    r#"<text x="88" y="{}" font-family="sans-serif" font-size="22" font-weight="600" fill="{muted_color}">{st_time}</text>"#,
                    y + 34
                ));
                body_svg.push_str(&format!(
                    r#"<text x="176" y="{}" font-family="sans-serif" font-size="22" fill="{text_color}">{st_name_esc}</text>"#,
                    y + 34
                ));
                y += 62;
            }
        }
        y += 18;
        if y > height - 160 {
            break;
        }
    }

    let dep_line = departure
        .map(|d| {
            format!(
                r#"<text x="64" y="210" font-family="sans-serif" font-size="28" fill="{muted_color}">Khởi hành: {d}</text>"#
            )
        })
        .unwrap_or_default();

    let stats_line = if hide_costs {
        format!("{total_days} ngày • {total_stops} điểm dừng")
    } else {
        format!(
            "{total_days} ngày • {total_stops} điểm dừng • Dự kiến {}",
            format_vnd(total_cost)
        )
    };

    format!(
        r##"<?xml version="1.0" encoding="UTF-8"?>
<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" viewBox="0 0 {width} {height}">
  <defs>
    <linearGradient id="bg" x1="0%" y1="0%" x2="100%" y2="100%">
      <stop offset="0%" stop-color="{bg1}"/>
      <stop offset="100%" stop-color="{bg2}"/>
    </linearGradient>
  </defs>
  <rect width="{width}" height="{height}" fill="url(#bg)"/>
  <text x="64" y="96" font-family="sans-serif" font-size="24" font-weight="700" fill="{accent_color}">TRIP-TRACKER</text>
  <text x="64" y="160" font-family="sans-serif" font-size="46" font-weight="800" fill="{text_color}">{name}</text>
  {dep_line}
  <text x="64" y="264" font-family="sans-serif" font-size="24" fill="{muted_color}">{stats_line}</text>
  {body_svg}
  <text x="64" y="{}" font-family="sans-serif" font-size="20" fill="{muted_color}">Tạo từ Trip-Tracker</text>
</svg>"##,
        height - 48
    )
}

fn format_vnd(amount: i64) -> String {
    let neg = amount < 0;
    let digits = amount.unsigned_abs().to_string();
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

async fn handle_trip_poster(req: Request, trip_id: &str) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    let rl = match enforce_rate_limit(&state, "trip.poster.get", &headers, 120, 60).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let user = authenticate_request(&state, &headers).await;

    let qparams = parse_query_params(req.uri());
    let format = qparams
        .get("format")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "story".to_string());
    if !matches!(format.as_str(), "story" | "square") {
        return with_rl_headers(
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Tham số tạo poster không hợp lệ.",
            ),
            120,
            rl,
        );
    }
    let theme = qparams
        .get("theme")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "bien".to_string());
    if !matches!(theme.as_str(), "bien" | "hoang-hon" | "toi-gian") {
        return with_rl_headers(
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Tham số tạo poster không hợp lệ.",
            ),
            120,
            rl,
        );
    }
    let share_token = qparams
        .get("shareToken")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if let Some(ref st) = share_token
        && (st.len() < 16 || st.len() > 200)
    {
        return with_rl_headers(
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Tham số tạo poster không hợp lệ.",
            ),
            120,
            rl,
        );
    }

    let row = sqlx::query(
        r#"
        SELECT id, owner_id, name, start_date, departure, timezone, budget,
               status, visibility, purpose, is_curated_benchmark, curated_meta_json,
               share_token_hash, hide_costs_in_share, hide_lodging_in_share,
               forked_from, created_at, updated_at
        FROM trips
        WHERE id = $1 AND deleted_at IS NULL
        LIMIT 1
        "#,
    )
    .bind(trip_id)
    .fetch_optional(state.pool())
    .await
    .ok()
    .flatten();

    let Some(r) = row else {
        return with_rl_headers(
            api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Không tìm thấy chuyến đi.",
            ),
            120,
            rl,
        );
    };
    let Ok(trip) = trip_from_row(&r) else {
        return with_rl_headers(
            api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "DB_ERROR",
                "Lỗi đọc dữ liệu.",
            ),
            120,
            rl,
        );
    };

    let membership_role: Option<String> = match user.as_ref() {
        Some(u) if trip.owner_id == u.id => Some("owner".to_string()),
        Some(u) => {
            sqlx::query("SELECT role FROM trip_members WHERE trip_id = $1 AND user_id = $2 LIMIT 1")
                .bind(&trip.id)
                .bind(&u.id)
                .fetch_optional(state.pool())
                .await
                .ok()
                .flatten()
                .and_then(|mr| mr.try_get("role").ok())
        }
        None => None,
    };

    let is_member = matches!(
        resolve_trip_role(user.as_ref(), &trip, membership_role.as_deref()).as_str(),
        "owner" | "editor" | "viewer"
    ) || user.as_ref().is_some_and(|u| u.role == "admin");
    let mut has_valid_share_token = false;
    if !is_member
        && let (Some(st), Some(stored_hash)) =
            (share_token.as_deref(), trip.share_token_hash.as_deref())
    {
        let provided_hash = sha256_hex(st);
        if constant_time_eq(&provided_hash, stored_hash) {
            has_valid_share_token = true;
        }
    }
    let is_public = trip.visibility == "public";
    if !is_member && !has_valid_share_token && !is_public {
        if user.is_none() {
            return with_rl_headers(
                api_error(
                    StatusCode::UNAUTHORIZED,
                    "UNAUTHORIZED",
                    "Vui lòng đăng nhập để xem poster chuyến đi này.",
                ),
                120,
                rl,
            );
        }
        return with_rl_headers(
            api_error(
                StatusCode::FORBIDDEN,
                "FORBIDDEN",
                "Bạn không có quyền tạo poster cho chuyến đi này.",
            ),
            120,
            rl,
        );
    }

    let mut detail = match hydrate_trip_detail(
        &state,
        &trip,
        user.as_ref(),
        membership_role.as_deref(),
        false,
    )
    .await
    {
        Ok(d) => d,
        Err(resp) => return with_rl_headers(resp, 120, rl),
    };
    let hide_costs = if !is_member {
        trip.hide_costs_in_share
    } else {
        false
    };
    if !is_member {
        detail =
            redact_trip_for_share(detail, trip.hide_costs_in_share, trip.hide_lodging_in_share);
    }

    let svg = render_trip_poster_svg(&detail, &format, &theme, hide_costs);
    let filename = format!("trip-poster-{format}-{theme}.svg");
    let mut resp = (StatusCode::OK, svg).into_response();
    let h = resp.headers_mut();
    h.insert(
        HeaderName::from_static("content-type"),
        HeaderValue::from_static("image/svg+xml; charset=utf-8"),
    );
    h.insert(
        HeaderName::from_static("content-security-policy"),
        HeaderValue::from_static("default-src 'none'; sandbox"),
    );
    h.insert(
        HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        HeaderName::from_static("referrer-policy"),
        HeaderValue::from_static("no-referrer"),
    );
    if let Ok(cd) = HeaderValue::from_str(&format!("inline; filename=\"{filename}\"")) {
        resp.headers_mut()
            .insert(HeaderName::from_static("content-disposition"), cd);
    }
    resp.headers_mut().insert(
        HeaderName::from_static("cache-control"),
        HeaderValue::from_static(if is_public {
            "public, max-age=300"
        } else {
            "private, max-age=60"
        }),
    );
    with_rl_headers(resp, 120, rl)
}

// ─── Route 16b: GET /api/trips/{id}/export.ics ───────────────────────────────

fn slugify_ascii_filename(raw: &str, fallback: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed.chars().take(48).collect()
    }
}

async fn handle_trip_export_ics(req: Request, trip_id: &str) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    let rl = match enforce_rate_limit(&state, "trip.export.ics", &headers, 120, 60).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let user = authenticate_request(&state, &headers).await;

    let qparams = parse_query_params(req.uri());
    let share_token = qparams
        .get("shareToken")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if let Some(ref st) = share_token
        && (st.len() < 16 || st.len() > 200)
    {
        return with_rl_headers(
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Tham số shareToken không hợp lệ.",
            ),
            120,
            rl,
        );
    }
    let anchor_date = qparams
        .get("anchorDate")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if let Some(ref ad) = anchor_date
        && chrono::NaiveDate::parse_from_str(ad, "%Y-%m-%d").is_err()
    {
        return with_rl_headers(
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Tham số anchorDate phải có định dạng YYYY-MM-DD.",
            ),
            120,
            rl,
        );
    }

    let row = sqlx::query(
        r#"
        SELECT id, owner_id, name, start_date, departure, timezone, budget,
               status, visibility, purpose, is_curated_benchmark, curated_meta_json,
               share_token_hash, hide_costs_in_share, hide_lodging_in_share,
               forked_from, created_at, updated_at
        FROM trips
        WHERE id = $1 AND deleted_at IS NULL
        LIMIT 1
        "#,
    )
    .bind(trip_id)
    .fetch_optional(state.pool())
    .await
    .ok()
    .flatten();

    let Some(r) = row else {
        return with_rl_headers(
            api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Không tìm thấy chuyến đi.",
            ),
            120,
            rl,
        );
    };
    let Ok(trip) = trip_from_row(&r) else {
        return with_rl_headers(
            api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "DB_ERROR",
                "Lỗi đọc dữ liệu.",
            ),
            120,
            rl,
        );
    };

    let membership_role: Option<String> = match user.as_ref() {
        Some(u) if trip.owner_id == u.id => Some("owner".to_string()),
        Some(u) => {
            sqlx::query("SELECT role FROM trip_members WHERE trip_id = $1 AND user_id = $2 LIMIT 1")
                .bind(&trip.id)
                .bind(&u.id)
                .fetch_optional(state.pool())
                .await
                .ok()
                .flatten()
                .and_then(|mr| mr.try_get("role").ok())
        }
        None => None,
    };

    let is_member = matches!(
        resolve_trip_role(user.as_ref(), &trip, membership_role.as_deref()).as_str(),
        "owner" | "editor" | "viewer"
    ) || user.as_ref().is_some_and(|u| u.role == "admin");

    let mut has_valid_share_token = false;
    let mut link_hide_costs = trip.hide_costs_in_share;
    let mut link_hide_lodging = trip.hide_lodging_in_share;

    if !is_member && let Some(st) = share_token.as_deref() {
        let provided_hash = sha256_hex(st);
        if let Some(stored_hash) = trip.share_token_hash.as_deref()
            && constant_time_eq(&provided_hash, stored_hash)
        {
            has_valid_share_token = true;
        }
        if !has_valid_share_token {
            let link_row = sqlx::query(
                r#"
                SELECT hide_costs, hide_lodging
                FROM share_links
                WHERE trip_id = $1 AND token_hash = $2 AND revoked_at IS NULL
                  AND (expires_at IS NULL OR expires_at > now())
                LIMIT 1
                "#,
            )
            .bind(&trip.id)
            .bind(&provided_hash)
            .fetch_optional(state.pool())
            .await
            .ok()
            .flatten();
            if let Some(lr) = link_row {
                has_valid_share_token = true;
                link_hide_costs = lr
                    .try_get("hide_costs")
                    .unwrap_or(trip.hide_costs_in_share);
                link_hide_lodging = lr
                    .try_get("hide_lodging")
                    .unwrap_or(trip.hide_lodging_in_share);
            }
        }
    }

    let is_public = trip.visibility == "public";
    if !is_member && !has_valid_share_token && !is_public {
        if user.is_none() {
            return with_rl_headers(
                api_error(
                    StatusCode::UNAUTHORIZED,
                    "UNAUTHORIZED",
                    "Vui lòng đăng nhập để xuất lịch chuyến đi này.",
                ),
                120,
                rl,
            );
        }
        return with_rl_headers(
            api_error(
                StatusCode::FORBIDDEN,
                "FORBIDDEN",
                "Bạn không có quyền xuất lịch chuyến đi này.",
            ),
            120,
            rl,
        );
    }

    let mut detail = match hydrate_trip_detail(
        &state,
        &trip,
        user.as_ref(),
        membership_role.as_deref(),
        false,
    )
    .await
    {
        Ok(d) => d,
        Err(resp) => return with_rl_headers(resp, 120, rl),
    };
    if !is_member {
        detail = redact_trip_for_share(detail, link_hide_costs, link_hide_lodging);
    }

    let ics_body = match crate::services::routing::build_trip_ics(
        &detail,
        anchor_date.as_deref(),
        Utc::now(),
    ) {
        Ok(s) => s,
        Err(msg) => {
            return with_rl_headers(
                api_error(StatusCode::BAD_REQUEST, "VALIDATION_ERROR", msg),
                120,
                rl,
            );
        }
    };

    let slug = slugify_ascii_filename(&trip.name, &trip.id);
    let filename = format!("trip-{slug}.ics");
    let mut resp = (StatusCode::OK, ics_body).into_response();
    let h = resp.headers_mut();
    h.insert(
        HeaderName::from_static("content-type"),
        HeaderValue::from_static("text/calendar; charset=utf-8"),
    );
    h.insert(
        HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    if let Ok(cd) = HeaderValue::from_str(&format!("attachment; filename=\"{filename}\"")) {
        resp.headers_mut()
            .insert(HeaderName::from_static("content-disposition"), cd);
    }
    resp.headers_mut().insert(
        HeaderName::from_static("cache-control"),
        HeaderValue::from_static(if is_public {
            "public, max-age=300"
        } else {
            "private, max-age=60"
        }),
    );
    with_rl_headers(resp, 120, rl)
}

// ─── Route 17: POST /api/import/guest ─────────────────────────────────────────

async fn handle_import_guest(req: Request) -> Response {
    let state = get_state().await;
    let headers_clone = req.headers().clone();
    if let Err(resp) = check_csrf(&headers_clone, req.method(), &state.config.web_app_url) {
        return resp;
    }
    let rl = match enforce_rate_limit(&state, "import.guest", &headers_clone, 120, 60).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let user = match require_auth(&state, &headers_clone).await {
        Ok(u) => u,
        Err(resp) => return with_rl_headers(resp, 120, rl),
    };
    if let Err(resp) = require_verified(&user) {
        return with_rl_headers(resp, 120, rl);
    }

    let (_, payload) = match read_json_body(req, MAX_GUEST_IMPORT_BYTES).await {
        Ok(v) => v,
        Err(resp) => return with_rl_headers(resp, 120, rl),
    };

    if payload.get("schemaVersion").and_then(|v| v.as_i64()) != Some(1) {
        return with_rl_headers(
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Phiên bản dữ liệu khách không hợp lệ.",
            ),
            120,
            rl,
        );
    }

    let empty_arr = Vec::new();
    let regions_arr = payload
        .get("regions")
        .and_then(|v| v.as_array())
        .unwrap_or(&empty_arr);
    let places_arr = payload
        .get("places")
        .and_then(|v| v.as_array())
        .unwrap_or(&empty_arr);
    let trips_arr = payload
        .get("trips")
        .and_then(|v| v.as_array())
        .unwrap_or(&empty_arr);

    let mut tx = match state.pool().begin().await {
        Ok(t) => t,
        Err(_) => {
            return with_rl_headers(
                api_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "DB_ERROR",
                    "Không thể nhập dữ liệu.",
                ),
                120,
                rl,
            );
        }
    };

    let sys_region_ids: HashSet<String> =
        sqlx::query("SELECT id FROM regions WHERE scope = 'system'")
            .fetch_all(&mut *tx)
            .await
            .unwrap_or_default()
            .into_iter()
            .filter_map(|r| r.try_get("id").ok())
            .collect();

    let sys_place_ids: HashSet<String> =
        sqlx::query("SELECT id FROM places WHERE scope = 'system'")
            .fetch_all(&mut *tx)
            .await
            .unwrap_or_default()
            .into_iter()
            .filter_map(|r| r.try_get("id").ok())
            .collect();

    let mut region_id_map: HashMap<String, String> = HashMap::new();
    let mut imported_regions = 0_usize;

    for r in regions_arr {
        let old_id = r.get("id").and_then(|v| v.as_str()).unwrap_or("").trim();
        let name = r.get("name").and_then(|v| v.as_str()).unwrap_or("").trim();
        if old_id.is_empty() || name.is_empty() {
            continue;
        }
        let scope = r.get("scope").and_then(|v| v.as_str()).unwrap_or("private");
        if scope == "system" || sys_region_ids.contains(old_id) {
            region_id_map.insert(old_id.to_string(), old_id.to_string());
            continue;
        }
        let new_id = Uuid::new_v4().to_string();
        let merged = r.get("mergedName").and_then(|v| v.as_str());
        let aka = r.get("aka").and_then(|v| v.as_str());
        let note = r.get("note").and_then(|v| v.as_str());
        let search_text = normalize_vietnamese_search(&format!(
            "{name} {} {}",
            merged.unwrap_or(""),
            aka.unwrap_or("")
        ));
        if sqlx::query(
            r#"
            INSERT INTO regions (id, owner_id, scope, name, merged_name, aka, note, search_text, created_at, updated_at)
            VALUES ($1, $2, 'private', $3, $4, $5, $6, $7, now(), now())
            "#,
        )
        .bind(&new_id)
        .bind(&user.id)
        .bind(name)
        .bind(merged)
        .bind(aka)
        .bind(note)
        .bind(&search_text)
        .execute(&mut *tx)
        .await
        .is_ok()
        {
            region_id_map.insert(old_id.to_string(), new_id);
            imported_regions += 1;
        }
    }

    let fallback_region_id = region_id_map
        .values()
        .next()
        .cloned()
        .or_else(|| sys_region_ids.iter().next().cloned());

    let mut place_id_map: HashMap<String, String> = HashMap::new();
    let mut imported_places = 0_usize;

    for p in places_arr {
        let old_id = p.get("id").and_then(|v| v.as_str()).unwrap_or("").trim();
        let name = p.get("name").and_then(|v| v.as_str()).unwrap_or("").trim();
        let area = p.get("area").and_then(|v| v.as_str()).unwrap_or("").trim();
        let map_query = p
            .get("mapQuery")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        if old_id.is_empty() || name.is_empty() || area.is_empty() || map_query.is_empty() {
            continue;
        }
        let scope = p.get("scope").and_then(|v| v.as_str()).unwrap_or("private");
        if scope == "system" || sys_place_ids.contains(old_id) {
            place_id_map.insert(old_id.to_string(), old_id.to_string());
            continue;
        }
        let orig_rid = p.get("regionId").and_then(|v| v.as_str()).unwrap_or("");
        let target_rid = region_id_map.get(orig_rid).cloned().or_else(|| {
            if sys_region_ids.contains(orig_rid) {
                Some(orig_rid.to_string())
            } else {
                fallback_region_id.clone()
            }
        });
        let Some(mapped_rid) = target_rid else {
            continue;
        };

        let new_id = Uuid::new_v4().to_string();
        let target_scope = if scope == "public" {
            "public"
        } else {
            "private"
        };
        let category = p
            .get("category")
            .and_then(|v| v.as_str())
            .unwrap_or("hoat-dong");
        let desc = p.get("description").and_then(|v| v.as_str()).unwrap_or("");
        let tags = p.get("tags").cloned().unwrap_or_else(|| json!([]));
        let search_text = normalize_vietnamese_search(&format!("{name} {area} {desc}"));
        if sqlx::query(
            r#"
            INSERT INTO places (
                id, region_id, owner_id, scope, name, area, category, description,
                map_query, price_range, best_time, duration_min, tags, hot, note,
                lat, lng, forked_from, search_text, created_at, updated_at
            ) VALUES (
                $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15,
                NULL, NULL, NULL, $16, now(), now()
            )
            "#,
        )
        .bind(&new_id)
        .bind(&mapped_rid)
        .bind(&user.id)
        .bind(target_scope)
        .bind(name)
        .bind(area)
        .bind(category)
        .bind(desc)
        .bind(map_query)
        .bind(p.get("priceRange").and_then(|v| v.as_str()))
        .bind(p.get("bestTime").and_then(|v| v.as_str()))
        .bind(p.get("durationMin").and_then(|v| v.as_i64()).unwrap_or(60) as i32)
        .bind(&tags)
        .bind(p.get("hot").and_then(|v| v.as_bool()).unwrap_or(false))
        .bind(p.get("note").and_then(|v| v.as_str()))
        .bind(&search_text)
        .execute(&mut *tx)
        .await
        .is_ok()
        {
            place_id_map.insert(old_id.to_string(), new_id);
            imported_places += 1;
        }
    }

    let mut imported_trips = 0_usize;
    for t in trips_arr {
        let name = t.get("name").and_then(|v| v.as_str()).unwrap_or("").trim();
        if name.is_empty() {
            continue;
        }
        let new_trip_id = Uuid::new_v4().to_string();
        let tz = t
            .get("timezone")
            .and_then(|v| v.as_str())
            .unwrap_or(DEFAULT_TIMEZONE);
        let status = t
            .get("status")
            .and_then(|v| v.as_str())
            .unwrap_or("planning");
        if sqlx::query(
            r#"
            INSERT INTO trips (
                id, owner_id, name, start_date, departure, timezone, budget,
                status, visibility, share_token_hash, forked_from, deleted_at, created_at, updated_at
            ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'private', NULL, NULL, NULL, now(), now())
            "#,
        )
        .bind(&new_trip_id)
        .bind(&user.id)
        .bind(name)
        .bind(t.get("startDate").and_then(|v| v.as_str()))
        .bind(t.get("departure").and_then(|v| v.as_str()))
        .bind(tz)
        .bind(t.get("budget").and_then(|v| v.as_i64()).and_then(|b| i32::try_from(b).ok()))
        .bind(status)
        .execute(&mut *tx)
        .await
        .is_err()
        {
            continue;
        }

        let _ = sqlx::query(
            "INSERT INTO trip_members (trip_id, user_id, role, notify, joined_at) VALUES ($1, $2, 'owner', true, now())",
        )
        .bind(&new_trip_id)
        .bind(&user.id)
        .execute(&mut *tx)
        .await;

        if let Some(days_arr) = t.get("days").and_then(|v| v.as_array()) {
            for (d_idx, d) in days_arr.iter().enumerate() {
                let new_day_id = Uuid::new_v4().to_string();
                let label = d.get("label").and_then(|v| v.as_str()).unwrap_or("Ngày 1");
                let title = d.get("title").and_then(|v| v.as_str()).unwrap_or("");
                let _ = sqlx::query(
                    "INSERT INTO days (id, trip_id, position, label, title, date, created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $6, now(), now())",
                )
                .bind(&new_day_id)
                .bind(&new_trip_id)
                .bind(d_idx as i32)
                .bind(label)
                .bind(title)
                .bind(d.get("date").and_then(|v| v.as_str()))
                .execute(&mut *tx)
                .await;

                if let Some(stops_arr) = d.get("stops").and_then(|v| v.as_array()) {
                    for (s_idx, s) in stops_arr.iter().enumerate() {
                        let raw_pid = s.get("placeId").and_then(|v| v.as_str());
                        let mapped_pid = raw_pid.and_then(|p| {
                            place_id_map.get(p).cloned().or_else(|| {
                                if sys_place_ids.contains(p) {
                                    Some(p.to_string())
                                } else {
                                    None
                                }
                            })
                        });
                        let custom_name = s
                            .get("customName")
                            .and_then(|v| v.as_str())
                            .map(|v| v.to_string())
                            .or_else(|| {
                                if mapped_pid.is_none() {
                                    Some("Điểm dừng đã nhập".to_string())
                                } else {
                                    None
                                }
                            });
                        let s_status = s.get("status").and_then(|v| v.as_str()).unwrap_or("todo");
                        let is_done = s_status == "done";

                        let _ = sqlx::query(
                            r#"
                            INSERT INTO stops (
                                id, trip_id, day_id, position, place_id, custom_name, category,
                                start_time, duration_min, note, cost, lat, lng, map_url,
                                origin_name, origin_map_url, origin_lat, origin_lng, destination_name,
                                transport_mode, photo_tips, trend_idea, reference_url,
                                personal_review, personal_rating, status, checked_in_at, checked_in_by,
                                version, created_at, updated_at
                            ) VALUES (
                                $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14,
                                $15, $16, $17, $18, $19, $20, $21, $22, $23, $24, $25,
                                $26, CASE WHEN $27 THEN now() ELSE NULL END,
                                CASE WHEN $27 THEN $28 ELSE NULL END,
                                1, now(), now()
                            )
                            "#,
                        )
                        .bind(Uuid::new_v4().to_string())
                        .bind(&new_trip_id)
                        .bind(&new_day_id)
                        .bind(s_idx as i32)
                        .bind(&mapped_pid)
                        .bind(&custom_name)
                        .bind(s.get("category").and_then(|v| v.as_str()))
                        .bind(s.get("startTime").and_then(|v| v.as_str()).unwrap_or("08:00"))
                        .bind(s.get("durationMin").and_then(|v| v.as_i64()).unwrap_or(60) as i32)
                        .bind(s.get("note").and_then(|v| v.as_str()))
                        .bind(s.get("cost").and_then(|v| v.as_i64()).and_then(|c| i32::try_from(c).ok()))
                        .bind(s.get("lat").and_then(|v| v.as_f64()))
                        .bind(s.get("lng").and_then(|v| v.as_f64()))
                        .bind(s.get("mapUrl").and_then(|v| v.as_str()))
                        .bind(s.get("originName").and_then(|v| v.as_str()))
                        .bind(s.get("originMapUrl").and_then(|v| v.as_str()))
                        .bind(s.get("originLat").and_then(|v| v.as_f64()))
                        .bind(s.get("originLng").and_then(|v| v.as_f64()))
                        .bind(s.get("destinationName").and_then(|v| v.as_str()))
                        .bind(s.get("transportMode").and_then(|v| v.as_str()))
                        .bind(s.get("photoTips").and_then(|v| v.as_str()))
                        .bind(s.get("trendIdea").and_then(|v| v.as_str()))
                        .bind(s.get("referenceUrl").and_then(|v| v.as_str()))
                        .bind(s.get("personalReview").and_then(|v| v.as_str()))
                        .bind(s.get("personalRating").and_then(|v| v.as_i64()).and_then(|r| i32::try_from(r).ok()))
                        .bind(s_status)
                        .bind(is_done)
                        .bind(&user.id)
                        .execute(&mut *tx)
                        .await;
                    }
                }
            }
        }
        imported_trips += 1;
    }

    if tx.commit().await.is_err() {
        return with_rl_headers(
            api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "DB_ERROR",
                "Không thể hoàn tất nhập dữ liệu.",
            ),
            120,
            rl,
        );
    }

    with_rl_headers(
        api_json(
            StatusCode::OK,
            json!({
                "importedRegions": imported_regions,
                "importedPlaces": imported_places,
                "importedTrips": imported_trips,
            }),
        ),
        120,
        rl,
    )
}

#[cfg(test)]
mod poster_tests {
    use super::*;

    #[test]
    fn formats_vnd_with_dot_separators() {
        assert_eq!(format_vnd(0), "0 ₫");
        assert_eq!(format_vnd(1500), "1.500 ₫");
        assert_eq!(format_vnd(1_500_000), "1.500.000 ₫");
        assert_eq!(format_vnd(-250_000), "-250.000 ₫");
    }

    #[test]
    fn poster_svg_formats_vnd_and_respects_hide_costs() {
        let detail = json!({
            "name": "Phu Yen",
            "days": [{
                "label": "Ngay 1",
                "title": "Bien",
                "stops": [{ "startTime": "08:00", "customName": "Bai Xep", "cost": 1_500_000 }]
            }]
        });
        let svg_with_cost = render_trip_poster_svg(&detail, "story", "bien", false);
        assert!(svg_with_cost.contains("Dự kiến 1.500.000 ₫"));

        let svg_hidden_cost = render_trip_poster_svg(&detail, "story", "bien", true);
        assert!(!svg_hidden_cost.contains("1.500.000"));
        assert!(!svg_hidden_cost.contains("Dự kiến"));
    }
}
