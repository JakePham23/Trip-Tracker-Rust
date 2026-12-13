use std::collections::{HashMap, HashSet};

use axum::body::to_bytes;
use axum::extract::Request;
use axum::http::{HeaderName, HeaderValue, StatusCode};
use axum::response::Response;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::postgres::PgArguments;
use sqlx::{Arguments, PgPool, Row};
use url::Url;
use uuid::Uuid;

use crate::http::{
    AuthUser, api_error, api_json, apply_rate_limit_headers, authenticate_request, check_csrf,
    enforce_rate_limit, require_auth,
};
use crate::state::{AppState, get_state};

type HmacSha256 = Hmac<Sha256>;

const ANONYMOUS_PLACES_MAX_DEPTH: i64 = 240;
const EARTH_RADIUS_METERS: f64 = 6_371_000.0;
const MAX_BODY_BYTES: usize = 1024 * 1024;

pub async fn handle(route_key: &str, params: HashMap<String, String>, req: Request) -> Response {
    let state = get_state().await;
    match route_key {
        "GET /api/regions" => handle_regions_list(&state, req).await,
        "POST /api/regions" => handle_regions_create(&state, req).await,
        "GET /api/regions/{id}" => crate::http::api_method_not_allowed(),
        "PATCH /api/regions/{id}" => handle_region_update(&state, &params, req).await,
        "DELETE /api/regions/{id}" => handle_region_delete(&state, &params, req).await,

        "GET /api/tags" => handle_tags_list(&state, req).await,
        "GET /api/tags/{slug}" => handle_tag_by_slug(&state, &params, req).await,

        "GET /api/places" => handle_places_list(&state, req).await,
        "POST /api/places" => handle_places_create(&state, req).await,
        "GET /api/places/{id}" => crate::http::api_method_not_allowed(),
        "PATCH /api/places/{id}" => handle_place_update(&state, &params, req).await,
        "DELETE /api/places/{id}" => handle_place_delete(&state, &params, req).await,

        "GET /api/places/{id}/detail" => handle_place_detail(&state, &params, req).await,
        "GET /api/places/{id}/content" => handle_place_content_get(&state, &params, req).await,
        "PUT /api/places/{id}/content" | "PATCH /api/places/{id}/content" => {
            handle_place_content_upsert(&state, &params, req).await
        }
        "POST /api/places/{id}/like" => handle_place_like(&state, &params, req).await,
        "POST /api/places/{id}/view" => handle_place_view(&state, &params, req).await,

        "GET /api/places/{id}/reviews" => handle_place_reviews_list(&state, &params, req).await,
        "POST /api/places/{id}/reviews" => handle_place_reviews_create(&state, &params, req).await,
        "PATCH /api/places/{id}/reviews/{reviewId}" => {
            handle_place_review_update(&state, &params, req).await
        }
        "DELETE /api/places/{id}/reviews/{reviewId}" => {
            handle_place_review_delete(&state, &params, req).await
        }

        "POST /api/places/{id}/moderation" => handle_place_moderation(&state, &params, req).await,
        "POST /api/places/{id}/publish" => handle_place_publish(&state, &params, req).await,
        "GET /api/places/{id}/recommendations" => {
            handle_place_recommendations(&state, &params, req).await
        }

        "POST /api/places/{id}/pipeline/run" => {
            handle_place_pipeline_run(&state, &params, req).await
        }
        "GET /api/places/{id}/pipeline/diff" => {
            handle_place_pipeline_diff(&state, &params, req).await
        }
        "POST /api/places/{id}/pipeline/approve" => {
            handle_place_pipeline_approve(&state, &params, req).await
        }

        "GET /api/public/catalog-export" => api_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Truy cập bị từ chối do phát hiện hành vi thu thập dữ liệu tự động.",
        ),

        "POST /api/routes" => handle_routes_calculate(&state, req).await,
        "POST /api/maps/resolve" => handle_maps_resolve(&state, req).await,

        _ => api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Không tìm thấy đường dẫn API.",
        ),
    }
}

// ─── Shared Helpers ───────────────────────────────────────────────────────────

fn query_params(req: &Request) -> HashMap<String, String> {
    let mut map = HashMap::new();
    if let Some(q) = req.uri().query() {
        for (k, v) in url::form_urlencoded::parse(q.as_bytes()) {
            map.insert(k.into_owned(), v.into_owned());
        }
    }
    map
}

async fn read_json_body(req: Request) -> Result<Value, Response> {
    let bytes = to_bytes(req.into_body(), MAX_BODY_BYTES)
        .await
        .map_err(|_| {
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Không thể đọc nội dung yêu cầu.",
            )
        })?;
    if bytes.is_empty() {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Dữ liệu JSON không hợp lệ hoặc bị thiếu.",
        ));
    }
    serde_json::from_slice::<Value>(&bytes).map_err(|_| {
        api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Dữ liệu JSON không hợp lệ.",
        )
    })
}

async fn read_optional_json_body(req: Request) -> Result<Value, Response> {
    let bytes = to_bytes(req.into_body(), MAX_BODY_BYTES)
        .await
        .map_err(|_| {
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Không thể đọc nội dung yêu cầu.",
            )
        })?;
    if bytes.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice::<Value>(&bytes).map_err(|_| {
        api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Dữ liệu JSON không hợp lệ.",
        )
    })
}

fn is_email_verification_required() -> bool {
    std::env::var("REQUIRE_EMAIL_VERIFICATION")
        .map(|v| v == "true" || v == "1")
        .unwrap_or(false)
}

fn require_verified(user: &AuthUser) -> Result<(), Response> {
    if is_email_verification_required() && !user.email_verified {
        return Err(api_error(
            StatusCode::FORBIDDEN,
            "EMAIL_NOT_VERIFIED",
            "Vui lòng xác minh địa chỉ email trước khi thực hiện thao tác ghi dữ liệu.",
        ));
    }
    Ok(())
}

fn require_roles(user: &AuthUser, allowed: &[&str]) -> Result<(), Response> {
    if allowed.iter().any(|r| *r == user.role) {
        return Ok(());
    }
    Err(api_error(
        StatusCode::FORBIDDEN,
        "FORBIDDEN",
        "Bạn không có quyền thực hiện thao tác này.",
    ))
}

fn is_operator_or_owner(actor: Option<&AuthUser>, owner_id: Option<&str>) -> bool {
    let Some(u) = actor else { return false };
    owner_id == Some(u.id.as_str()) || u.role == "admin" || u.role == "moderator"
}

fn can_view_region(actor: Option<&AuthUser>, scope: &str, owner_id: Option<&str>) -> bool {
    if scope == "system" {
        return true;
    }
    matches!(actor, Some(u) if owner_id == Some(u.id.as_str()))
}

fn can_view_place(actor: Option<&AuthUser>, scope: &str, owner_id: Option<&str>) -> bool {
    if scope == "system" || scope == "public" {
        return true;
    }
    matches!(actor, Some(u) if owner_id == Some(u.id.as_str()))
}

fn with_cache_control(mut res: Response, value: &'static str) -> Response {
    res.headers_mut().insert(
        HeaderName::from_static("cache-control"),
        HeaderValue::from_static(value),
    );
    res
}

fn attach_rl(mut res: Response, limit: u32, rl: (u32, u64)) -> Response {
    apply_rate_limit_headers(res.headers_mut(), limit, rl.0, rl.1);
    res
}

fn db_err(err: sqlx::Error) -> Response {
    tracing::error!(error = %err, "catalog db error");
    api_error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "INTERNAL_ERROR",
        "Lỗi cơ sở dữ liệu nội bộ.",
    )
}

fn normalize_vi_char(c: char) -> char {
    match c {
        'à' | 'á' | 'ạ' | 'ả' | 'ã' | 'â' | 'ầ' | 'ấ' | 'ậ' | 'ẩ' | 'ẫ' | 'ă' | 'ằ' | 'ắ' | 'ặ'
        | 'ẳ' | 'ẵ' => 'a',
        'è' | 'é' | 'ẹ' | 'ẻ' | 'ẽ' | 'ê' | 'ề' | 'ế' | 'ệ' | 'ể' | 'ễ' => 'e',
        'ì' | 'í' | 'ị' | 'ỉ' | 'ĩ' => 'i',
        'ò' | 'ó' | 'ọ' | 'ỏ' | 'õ' | 'ô' | 'ồ' | 'ố' | 'ộ' | 'ổ' | 'ỗ' | 'ơ' | 'ờ' | 'ớ' | 'ợ'
        | 'ở' | 'ỡ' => 'o',
        'ù' | 'ú' | 'ụ' | 'ủ' | 'ũ' | 'ư' | 'ừ' | 'ứ' | 'ự' | 'ử' | 'ữ' => 'u',
        'ỳ' | 'ý' | 'ỵ' | 'ỷ' | 'ỹ' => 'y',
        'đ' => 'd',
        _ => c,
    }
}

fn normalize_vietnamese_search(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_space = true;
    for ch in input.trim().to_lowercase().chars() {
        let mapped = normalize_vi_char(ch);
        if mapped.is_alphanumeric() {
            out.push(mapped);
            prev_space = false;
        } else if !prev_space {
            out.push(' ');
            prev_space = true;
        }
    }
    out.trim().to_string()
}

fn slugify_vi(input: &str, fallback: &str) -> String {
    let norm = normalize_vietnamese_search(input);
    let slug: String = norm.split_whitespace().collect::<Vec<_>>().join("-");
    if slug.is_empty() {
        fallback.to_string()
    } else {
        slug
    }
}

fn build_region_search_text(name: &str, merged: Option<&str>, aka: Option<&str>) -> String {
    let joined = [Some(name), merged, aka]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
    normalize_vietnamese_search(&joined)
}

fn build_place_search_text(name: &str, area: &str, description: &str, tags: &[String]) -> String {
    let tags_joined = tags.join(" ");
    let joined = format!("{name} {area} {description} {tags_joined}");
    normalize_vietnamese_search(&joined)
}

fn iso(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn opt_iso(dt: Option<DateTime<Utc>>) -> Value {
    match dt {
        Some(d) => Value::String(iso(d)),
        None => Value::Null,
    }
}

fn region_row_to_json(row: &sqlx::postgres::PgRow) -> Value {
    let created_at: DateTime<Utc> = row.try_get("created_at").unwrap_or_else(|_| Utc::now());
    let updated_at: DateTime<Utc> = row.try_get("updated_at").unwrap_or_else(|_| Utc::now());
    json!({
        "id": row.try_get::<String, _>("id").unwrap_or_default(),
        "ownerId": row.try_get::<Option<String>, _>("owner_id").unwrap_or(None),
        "scope": row.try_get::<String, _>("scope").unwrap_or_default(),
        "name": row.try_get::<String, _>("name").unwrap_or_default(),
        "mergedName": row.try_get::<Option<String>, _>("merged_name").unwrap_or(None),
        "aka": row.try_get::<Option<String>, _>("aka").unwrap_or(None),
        "note": row.try_get::<Option<String>, _>("note").unwrap_or(None),
        "createdAt": iso(created_at),
        "updatedAt": iso(updated_at),
    })
}

fn place_row_to_json(row: &sqlx::postgres::PgRow, liked_by_me: Option<bool>) -> Value {
    let created_at: DateTime<Utc> = row.try_get("created_at").unwrap_or_else(|_| Utc::now());
    let updated_at: DateTime<Utc> = row.try_get("updated_at").unwrap_or_else(|_| Utc::now());
    let tags_val: Value = row
        .try_get("tags")
        .unwrap_or_else(|_| Value::Array(Vec::new()));
    let mut obj = json!({
        "id": row.try_get::<String, _>("id").unwrap_or_default(),
        "regionId": row.try_get::<String, _>("region_id").unwrap_or_default(),
        "ownerId": row.try_get::<Option<String>, _>("owner_id").unwrap_or(None),
        "scope": row.try_get::<String, _>("scope").unwrap_or_default(),
        "name": row.try_get::<String, _>("name").unwrap_or_default(),
        "area": row.try_get::<String, _>("area").unwrap_or_default(),
        "category": row.try_get::<String, _>("category").unwrap_or_default(),
        "description": row.try_get::<String, _>("description").unwrap_or_default(),
        "mapQuery": row.try_get::<String, _>("map_query").unwrap_or_default(),
        "priceRange": row.try_get::<Option<String>, _>("price_range").unwrap_or(None),
        "bestTime": row.try_get::<Option<String>, _>("best_time").unwrap_or(None),
        "durationMin": row.try_get::<i32, _>("duration_min").unwrap_or(60),
        "tags": if tags_val.is_array() { tags_val } else { Value::Array(Vec::new()) },
        "hot": row.try_get::<bool, _>("hot").unwrap_or(false),
        "note": row.try_get::<Option<String>, _>("note").unwrap_or(None),
        "lat": row.try_get::<Option<f64>, _>("lat").unwrap_or(None),
        "lng": row.try_get::<Option<f64>, _>("lng").unwrap_or(None),
        "forkedFrom": row.try_get::<Option<String>, _>("forked_from").unwrap_or(None),
        "likesCount": row.try_get::<i32, _>("likes_count").unwrap_or(0),
        "createdAt": iso(created_at),
        "updatedAt": iso(updated_at),
    });
    if let (Some(liked), Some(map)) = (liked_by_me, obj.as_object_mut()) {
        map.insert("likedByMe".to_string(), Value::Bool(liked));
    }
    obj
}

fn place_content_row_to_json(row: &sqlx::postgres::PgRow) -> Value {
    let created_at: DateTime<Utc> = row.try_get("created_at").unwrap_or_else(|_| Utc::now());
    let updated_at: DateTime<Utc> = row.try_get("updated_at").unwrap_or_else(|_| Utc::now());
    let published_at: Option<DateTime<Utc>> = row.try_get("published_at").unwrap_or(None);
    json!({
        "placeId": row.try_get::<String, _>("place_id").unwrap_or_default(),
        "status": row.try_get::<String, _>("status").unwrap_or_else(|_| "draft".to_string()),
        "version": row.try_get::<i32, _>("version").unwrap_or(1),
        "bodyMdx": row.try_get::<String, _>("body_mdx").unwrap_or_default(),
        "summary": row.try_get::<Option<String>, _>("summary").unwrap_or(None),
        "heroImageUrl": row.try_get::<Option<String>, _>("hero_image_url").unwrap_or(None),
        "runId": row.try_get::<Option<String>, _>("run_id").unwrap_or(None),
        "authorId": row.try_get::<Option<String>, _>("author_id").unwrap_or(None),
        "reviewedBy": row.try_get::<Option<String>, _>("reviewed_by").unwrap_or(None),
        "reviewNote": row.try_get::<Option<String>, _>("review_note").unwrap_or(None),
        "publishedAt": opt_iso(published_at),
        "createdAt": iso(created_at),
        "updatedAt": iso(updated_at),
    })
}

// ─── Regions Handlers ─────────────────────────────────────────────────────────

async fn handle_regions_list(state: &AppState, req: Request) -> Response {
    let rl = match enforce_rate_limit(state, "region.list", req.headers(), 300, 60).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let user = authenticate_request(state, req.headers()).await;
    let rows = if let Some(ref u) = user {
        sqlx::query(
            r#"SELECT id, owner_id, scope, name, merged_name, aka, note, created_at, updated_at
               FROM regions
               WHERE scope = 'system' OR owner_id = $1
               ORDER BY scope ASC, name ASC"#,
        )
        .bind(&u.id)
        .fetch_all(state.pool())
        .await
    } else {
        sqlx::query(
            r#"SELECT id, owner_id, scope, name, merged_name, aka, note, created_at, updated_at
               FROM regions
               WHERE scope = 'system'
               ORDER BY scope ASC, name ASC"#,
        )
        .fetch_all(state.pool())
        .await
    };

    let rows = match rows {
        Ok(r) => r,
        Err(e) => return db_err(e),
    };

    let list: Vec<Value> = rows.iter().map(region_row_to_json).collect();
    let res = api_json(StatusCode::OK, json!({ "regions": list }));
    let res = with_cache_control(
        res,
        if user.is_some() {
            "private, max-age=30"
        } else {
            "public, max-age=60, stale-while-revalidate=300"
        },
    );
    attach_rl(res, 300, rl)
}

async fn handle_regions_create(state: &AppState, req: Request) -> Response {
    if let Err(r) = check_csrf(req.headers(), req.method(), &state.config.web_app_url) {
        return r;
    }
    let rl = match enforce_rate_limit(state, "region.create", req.headers(), 60, 60).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let user = match require_auth(state, req.headers()).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Err(r) = require_verified(&user) {
        return r;
    }

    let body = match read_json_body(req).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let name = body["name"].as_str().map(str::trim).unwrap_or("");
    if name.is_empty() || name.chars().count() > 120 {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Vui lòng nhập tên Tỉnh/Thành.",
        );
    }
    let merged_name = body["mergedName"]
        .as_str()
        .map(|s| s.trim().to_string())
        .filter(|s| s.chars().count() <= 160);
    let aka = body["aka"]
        .as_str()
        .map(|s| s.trim().to_string())
        .filter(|s| s.chars().count() <= 200);
    let note = body["note"]
        .as_str()
        .map(|s| s.trim().to_string())
        .filter(|s| s.chars().count() <= 500);
    let search_text = build_region_search_text(name, merged_name.as_deref(), aka.as_deref());
    let id = Uuid::new_v4().to_string();

    let row = match sqlx::query(
        r#"INSERT INTO regions (id, owner_id, scope, name, merged_name, aka, note, search_text, created_at, updated_at)
           VALUES ($1, $2, 'private', $3, $4, $5, $6, $7, now(), now())
           RETURNING id, owner_id, scope, name, merged_name, aka, note, created_at, updated_at"#,
    )
    .bind(&id)
    .bind(&user.id)
    .bind(name)
    .bind(merged_name)
    .bind(aka)
    .bind(note)
    .bind(&search_text)
    .fetch_one(state.pool())
    .await
    {
        Ok(r) => r,
        Err(e) => return db_err(e),
    };

    attach_rl(
        api_json(
            StatusCode::CREATED,
            json!({ "region": region_row_to_json(&row) }),
        ),
        60,
        rl,
    )
}

#[allow(dead_code)]
async fn handle_region_get(
    state: &AppState,
    params: &HashMap<String, String>,
    req: Request,
) -> Response {
    let rl = match enforce_rate_limit(state, "region.get", req.headers(), 120, 60).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let user = authenticate_request(state, req.headers()).await;
    let id = params.get("id").map(String::as_str).unwrap_or("");
    let row = match sqlx::query(
        r#"SELECT id, owner_id, scope, name, merged_name, aka, note, created_at, updated_at
           FROM regions WHERE id = $1 LIMIT 1"#,
    )
    .bind(id)
    .fetch_optional(state.pool())
    .await
    {
        Ok(r) => r,
        Err(e) => return db_err(e),
    };

    let Some(row) = row else {
        return api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Không tìm thấy Tỉnh/Thành.",
        );
    };
    let scope: String = row.try_get("scope").unwrap_or_default();
    let owner_id: Option<String> = row.try_get("owner_id").unwrap_or(None);
    if !can_view_region(user.as_ref(), &scope, owner_id.as_deref()) {
        return api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Không tìm thấy Tỉnh/Thành.",
        );
    }

    attach_rl(
        api_json(
            StatusCode::OK,
            json!({ "region": region_row_to_json(&row) }),
        ),
        120,
        rl,
    )
}

async fn handle_region_update(
    state: &AppState,
    params: &HashMap<String, String>,
    req: Request,
) -> Response {
    if let Err(r) = check_csrf(req.headers(), req.method(), &state.config.web_app_url) {
        return r;
    }
    let rl = match enforce_rate_limit(state, "region.update", req.headers(), 60, 60).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let user = match require_auth(state, req.headers()).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Err(r) = require_verified(&user) {
        return r;
    }

    let id = params.get("id").map(String::as_str).unwrap_or("");
    let body = match read_json_body(req).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let obj = match body.as_object() {
        Some(o) if !o.is_empty() => o,
        _ => {
            return api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Cần ít nhất một trường để cập nhật.",
            );
        }
    };

    let existing = match sqlx::query(
        r#"SELECT id, owner_id, scope, name, merged_name, aka, note FROM regions WHERE id = $1 LIMIT 1"#,
    )
    .bind(id)
    .fetch_optional(state.pool())
    .await
    {
        Ok(r) => r,
        Err(e) => return db_err(e),
    };
    let Some(existing) = existing else {
        return api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Không tìm thấy Tỉnh/Thành cần cập nhật.",
        );
    };

    let scope: String = existing.try_get("scope").unwrap_or_default();
    let owner_id: Option<String> = existing.try_get("owner_id").unwrap_or(None);
    if scope == "system" || owner_id.as_deref() != Some(user.id.as_str()) {
        return api_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Bạn không thể chỉnh sửa Tỉnh/Thành hệ thống hoặc của người khác.",
        );
    }

    let cur_name: String = existing.try_get("name").unwrap_or_default();
    let cur_merged: Option<String> = existing.try_get("merged_name").unwrap_or(None);
    let cur_aka: Option<String> = existing.try_get("aka").unwrap_or(None);
    let cur_note: Option<String> = existing.try_get("note").unwrap_or(None);

    let new_name = match obj.get("name") {
        Some(v) => {
            let s = v.as_str().map(str::trim).unwrap_or("");
            if s.is_empty() || s.chars().count() > 120 {
                return api_error(
                    StatusCode::BAD_REQUEST,
                    "VALIDATION_ERROR",
                    "Vui lòng nhập tên Tỉnh/Thành.",
                );
            }
            s.to_string()
        }
        None => cur_name,
    };
    let new_merged = match obj.get("mergedName") {
        Some(Value::Null) => None,
        Some(v) => v.as_str().map(|s| s.trim().to_string()),
        None => cur_merged,
    };
    let new_aka = match obj.get("aka") {
        Some(Value::Null) => None,
        Some(v) => v.as_str().map(|s| s.trim().to_string()),
        None => cur_aka,
    };
    let new_note = match obj.get("note") {
        Some(Value::Null) => None,
        Some(v) => v.as_str().map(|s| s.trim().to_string()),
        None => cur_note,
    };
    let search_text =
        build_region_search_text(&new_name, new_merged.as_deref(), new_aka.as_deref());

    let updated = match sqlx::query(
        r#"UPDATE regions
           SET name = $1, merged_name = $2, aka = $3, note = $4, search_text = $5, updated_at = now()
           WHERE id = $6 AND owner_id = $7
           RETURNING id, owner_id, scope, name, merged_name, aka, note, created_at, updated_at"#,
    )
    .bind(&new_name)
    .bind(&new_merged)
    .bind(&new_aka)
    .bind(&new_note)
    .bind(&search_text)
    .bind(id)
    .bind(&user.id)
    .fetch_optional(state.pool())
    .await
    {
        Ok(r) => r,
        Err(e) => return db_err(e),
    };

    let Some(row) = updated else {
        return api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Không tìm thấy Tỉnh/Thành.",
        );
    };
    attach_rl(
        api_json(
            StatusCode::OK,
            json!({ "region": region_row_to_json(&row) }),
        ),
        60,
        rl,
    )
}

async fn handle_region_delete(
    state: &AppState,
    params: &HashMap<String, String>,
    req: Request,
) -> Response {
    if let Err(r) = check_csrf(req.headers(), req.method(), &state.config.web_app_url) {
        return r;
    }
    let rl = match enforce_rate_limit(state, "region.delete", req.headers(), 60, 60).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let user = match require_auth(state, req.headers()).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Err(r) = require_verified(&user) {
        return r;
    }

    let id = params.get("id").map(String::as_str).unwrap_or("");
    let existing =
        match sqlx::query("SELECT id, owner_id, scope FROM regions WHERE id = $1 LIMIT 1")
            .bind(id)
            .fetch_optional(state.pool())
            .await
        {
            Ok(r) => r,
            Err(e) => return db_err(e),
        };
    let Some(existing) = existing else {
        return api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Không tìm thấy Tỉnh/Thành cần xóa.",
        );
    };
    let scope: String = existing.try_get("scope").unwrap_or_default();
    let owner_id: Option<String> = existing.try_get("owner_id").unwrap_or(None);
    if scope == "system" || owner_id.as_deref() != Some(user.id.as_str()) {
        return api_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Bạn không thể xóa Tỉnh/Thành hệ thống hoặc của người khác.",
        );
    }

    if let Err(e) = sqlx::query("DELETE FROM regions WHERE id = $1 AND owner_id = $2")
        .bind(id)
        .bind(&user.id)
        .execute(state.pool())
        .await
    {
        return db_err(e);
    }

    attach_rl(api_json(StatusCode::OK, json!({ "deleted": true })), 60, rl)
}

// ─── Tags Handlers ────────────────────────────────────────────────────────────

fn is_valid_tag_type(t: &str) -> bool {
    matches!(t, "terrain" | "activity" | "style" | "vibe" | "topic")
}

async fn handle_tags_list(state: &AppState, req: Request) -> Response {
    let rl = match enforce_rate_limit(state, "tags.list", req.headers(), 300, 60).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let q = query_params(&req);
    let scope_param = q.get("scope").map(String::as_str);
    let type_param = q
        .get("type")
        .map(String::as_str)
        .filter(|t| is_valid_tag_type(t));

    let scope = match scope_param {
        Some("system") => "system",
        Some("all") => "all",
        Some("popular") => "popular",
        _ => {
            if type_param.is_some() {
                "all"
            } else {
                "popular"
            }
        }
    };

    let tags_json: Vec<Value> = if scope == "popular" && type_param.is_none() {
        let rows = match sqlx::query(
            r#"SELECT t.id, t.slug, t.name, t.tag_type, t.description, t.icon, t.is_system,
                      COUNT(DISTINCT p.id)::int AS post_count
               FROM tags t
               INNER JOIN post_tags pt ON pt.tag_id = t.id
               INNER JOIN posts p ON p.id = pt.post_id
                 AND p.status = 'published'
                 AND p.visibility = 'public'
                 AND p.deleted_at IS NULL
               GROUP BY t.id, t.slug, t.name, t.tag_type, t.description, t.icon, t.is_system
               ORDER BY COUNT(DISTINCT p.id) DESC, t.name ASC
               LIMIT 50"#,
        )
        .fetch_all(state.pool())
        .await
        {
            Ok(r) => r,
            Err(e) => return db_err(e),
        };
        rows.iter()
            .map(|r| {
                json!({
                    "id": r.try_get::<String, _>("id").unwrap_or_default(),
                    "slug": r.try_get::<String, _>("slug").unwrap_or_default(),
                    "name": r.try_get::<String, _>("name").unwrap_or_default(),
                    "tagType": r.try_get::<String, _>("tag_type").unwrap_or_default(),
                    "description": r.try_get::<Option<String>, _>("description").unwrap_or(None),
                    "icon": r.try_get::<Option<String>, _>("icon").unwrap_or(None),
                    "isSystem": r.try_get::<bool, _>("is_system").unwrap_or(false),
                    "postCount": r.try_get::<i32, _>("post_count").unwrap_or(0),
                })
            })
            .collect()
    } else {
        let mut sql_str = String::from(
            "SELECT id, slug, name, tag_type, description, icon, is_system FROM tags WHERE 1=1",
        );
        let mut args = PgArguments::default();
        let mut idx = 1usize;
        if scope == "system" {
            sql_str.push_str(" AND is_system = true");
        }
        if let Some(tt) = type_param {
            sql_str.push_str(&format!(" AND tag_type = ${idx}"));
            let _ = args.add(tt.to_string());
            idx += 1;
        }
        let _ = idx;
        sql_str.push_str(" ORDER BY is_system DESC, sort_order ASC, name ASC LIMIT 50");

        let rows = match sqlx::query_with(&sql_str, args)
            .fetch_all(state.pool())
            .await
        {
            Ok(r) => r,
            Err(e) => return db_err(e),
        };
        rows.iter()
            .map(|r| {
                json!({
                    "id": r.try_get::<String, _>("id").unwrap_or_default(),
                    "slug": r.try_get::<String, _>("slug").unwrap_or_default(),
                    "name": r.try_get::<String, _>("name").unwrap_or_default(),
                    "tagType": r.try_get::<String, _>("tag_type").unwrap_or_default(),
                    "description": r.try_get::<Option<String>, _>("description").unwrap_or(None),
                    "icon": r.try_get::<Option<String>, _>("icon").unwrap_or(None),
                    "isSystem": r.try_get::<bool, _>("is_system").unwrap_or(false),
                })
            })
            .collect()
    };

    let res = api_json(StatusCode::OK, json!({ "tags": tags_json }));
    let res = with_cache_control(res, "public, max-age=60, stale-while-revalidate=300");
    attach_rl(res, 300, rl)
}

async fn handle_tag_by_slug(
    state: &AppState,
    params: &HashMap<String, String>,
    req: Request,
) -> Response {
    let rl = match enforce_rate_limit(state, "tags.get", req.headers(), 300, 60).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let _user = authenticate_request(state, req.headers()).await;
    let raw_slug = params.get("slug").map(String::as_str).unwrap_or("");
    let clean_slug = slugify_vi(raw_slug, &raw_slug.to_lowercase());

    let tag_row = match sqlx::query("SELECT id, slug, name FROM tags WHERE slug = $1 LIMIT 1")
        .bind(&clean_slug)
        .fetch_optional(state.pool())
        .await
    {
        Ok(r) => r,
        Err(e) => return db_err(e),
    };

    let Some(tag_row) = tag_row else {
        return attach_rl(
            api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Không tìm thấy chủ đề tag này.",
            ),
            300,
            rl,
        );
    };

    let tag_id: String = tag_row.try_get("id").unwrap_or_default();
    let tag_slug: String = tag_row.try_get("slug").unwrap_or_default();
    let tag_name: String = tag_row.try_get("name").unwrap_or_default();

    let post_rows = match sqlx::query(
        r#"SELECT p.id, p.slug, p.title, p.excerpt, p.cover_image_url, p.post_kind,
                  p.likes_count, p.comments_count, p.published_at, p.created_at,
                  u.id AS author_id, u.username, u.display_name, u.avatar_url
           FROM posts p
           INNER JOIN post_tags pt ON pt.post_id = p.id AND pt.tag_id = $1
           INNER JOIN users u ON u.id = p.author_id
           WHERE p.status = 'published' AND p.visibility = 'public' AND p.deleted_at IS NULL
           ORDER BY p.published_at DESC NULLS LAST, p.created_at DESC
           LIMIT 50"#,
    )
    .bind(&tag_id)
    .fetch_all(state.pool())
    .await
    {
        Ok(r) => r,
        Err(e) => return db_err(e),
    };

    let posts: Vec<Value> = post_rows
        .iter()
        .map(|r| {
            let published_at: Option<DateTime<Utc>> = r.try_get("published_at").unwrap_or(None);
            let created_at: DateTime<Utc> = r.try_get("created_at").unwrap_or_else(|_| Utc::now());
            let username: String = r.try_get("username").unwrap_or_default();
            let display_name: String = r.try_get("display_name").unwrap_or_default();
            json!({
                "id": r.try_get::<String, _>("id").unwrap_or_default(),
                "slug": r.try_get::<String, _>("slug").unwrap_or_default(),
                "title": r.try_get::<String, _>("title").unwrap_or_default(),
                "excerpt": r.try_get::<Option<String>, _>("excerpt").unwrap_or(None),
                "coverImageUrl": r.try_get::<Option<String>, _>("cover_image_url").unwrap_or(None),
                "postKind": r.try_get::<String, _>("post_kind").unwrap_or_else(|_| "trip_share".to_string()),
                "likesCount": r.try_get::<i32, _>("likes_count").unwrap_or(0),
                "commentsCount": r.try_get::<i32, _>("comments_count").unwrap_or(0),
                "publishedAt": opt_iso(published_at),
                "createdAt": iso(created_at),
                "author": {
                    "id": r.try_get::<String, _>("author_id").unwrap_or_default(),
                    "username": username,
                    "displayName": if display_name.is_empty() { username } else { display_name },
                    "avatarUrl": r.try_get::<Option<String>, _>("avatar_url").unwrap_or(None),
                }
            })
        })
        .collect();

    let post_count = posts.len();
    attach_rl(
        api_json(
            StatusCode::OK,
            json!({
                "tag": {
                    "id": tag_id,
                    "slug": tag_slug,
                    "name": tag_name,
                    "postCount": post_count,
                },
                "posts": posts,
            }),
        ),
        300,
        rl,
    )
}

// ─── Places Keyset Cursor ─────────────────────────────────────────────────────

#[derive(Debug, Serialize, Deserialize)]
struct PlacesKeysetCursor {
    v: u8,
    hot: bool,
    area: String,
    name: String,
    id: String,
    depth: i64,
    fh: String,
}

fn sign_cursor_payload(_secret: &str, payload_b64: &str) -> String {
    let key = tt_auth::crypto::resolve_encryption_key_bytes(
        std::env::var("AUTH_ENCRYPTION_KEY").ok().as_deref(),
    )
    .unwrap_or_else(|_| vec![0u8; 32]);
    let mut mac = HmacSha256::new_from_slice(&key).expect("HMAC accepts any key");
    mac.update(payload_b64.as_bytes());
    URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
}

fn encode_places_cursor(secret: &str, cursor: &PlacesKeysetCursor) -> String {
    let json_bytes = serde_json::to_vec(cursor).unwrap_or_default();
    let payload_b64 = URL_SAFE_NO_PAD.encode(json_bytes);
    let sig = sign_cursor_payload(secret, &payload_b64);
    format!("{payload_b64}.{sig}")
}

fn decode_places_cursor(secret: &str, raw: &str) -> Result<PlacesKeysetCursor, Response> {
    let Some((payload_b64, sig)) = raw.split_once('.') else {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Con trỏ phân trang không hợp lệ hoặc đã bị thay đổi.",
        ));
    };
    if payload_b64.is_empty() || sig.is_empty() || sig.contains('.') {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Con trỏ phân trang không hợp lệ hoặc đã bị thay đổi.",
        ));
    }
    let expected = sign_cursor_payload(secret, payload_b64);
    if expected.len() != sig.len()
        || expected
            .bytes()
            .zip(sig.bytes())
            .fold(0u8, |acc, (a, b)| acc | (a ^ b))
            != 0
    {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Con trỏ phân trang không hợp lệ hoặc đã bị thay đổi.",
        ));
    }
    let decoded = URL_SAFE_NO_PAD.decode(payload_b64).map_err(|_| {
        api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Con trỏ phân trang không hợp lệ.",
        )
    })?;
    let parsed: PlacesKeysetCursor = serde_json::from_slice(&decoded).map_err(|_| {
        api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Con trỏ phân trang không hợp lệ.",
        )
    })?;
    if parsed.v != 1 || parsed.depth < 0 {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Con trỏ phân trang không hợp lệ.",
        ));
    }
    Ok(parsed)
}

#[allow(clippy::too_many_arguments)]
fn build_filter_hash(
    tab: &str,
    region_id: &str,
    category: &str,
    tag: &str,
    tag_type: &str,
    hot: bool,
    liked_only: bool,
    q_norm: &str,
) -> String {
    let payload = json!({
        "tab": tab,
        "regionId": region_id,
        "category": category,
        "tag": tag.trim().to_lowercase(),
        "tagType": tag_type,
        "hot": hot,
        "likedOnly": liked_only,
        "q": q_norm,
    })
    .to_string();
    let digest = Sha256::digest(payload.as_bytes());
    hex::encode(digest)[..16].to_string()
}

fn is_valid_place_category(c: &str) -> bool {
    matches!(
        c,
        "visit" | "food" | "cafe" | "lodging" | "photo" | "shop" | "night" | "move"
    )
}

async fn hydrate_liked_set(
    pool: &PgPool,
    viewer_id: Option<&str>,
    place_ids: &[String],
) -> Result<HashSet<String>, sqlx::Error> {
    let mut set = HashSet::new();
    let Some(uid) = viewer_id else {
        return Ok(set);
    };
    if place_ids.is_empty() {
        return Ok(set);
    }
    let rows =
        sqlx::query("SELECT place_id FROM place_likes WHERE user_id = $1 AND place_id = ANY($2)")
            .bind(uid)
            .bind(place_ids)
            .fetch_all(pool)
            .await?;
    for r in rows {
        if let Ok(pid) = r.try_get::<String, _>("place_id") {
            set.insert(pid);
        }
    }
    Ok(set)
}

// ─── Places CRUD & List Handlers ──────────────────────────────────────────────

async fn handle_places_list(state: &AppState, req: Request) -> Response {
    let rl = match enforce_rate_limit(state, "place.list", req.headers(), 300, 60).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let user = authenticate_request(state, req.headers()).await;
    let q = query_params(&req);

    let tab = match q.get("tab").map(String::as_str) {
        Some("community") => "community",
        Some("mine") => "mine",
        Some("system") | None => "system",
        Some(_) => {
            return api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Tham số tab không hợp lệ.",
            );
        }
    };

    let region_id = q
        .get("regionId")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());
    let category = q
        .get("category")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());
    if let Some(c) = category
        && !is_valid_place_category(c)
    {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Danh mục địa điểm không hợp lệ.",
        );
    }
    let tag = q.get("tag").map(|s| s.trim()).filter(|s| !s.is_empty());
    let tag_type = q.get("tagType").map(|s| s.trim()).filter(|s| !s.is_empty());
    if let Some(tt) = tag_type
        && !is_valid_tag_type(tt)
    {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Loại tag không hợp lệ.",
        );
    }

    let hot = matches!(q.get("hot").map(String::as_str), Some("true" | "1"));
    let liked_only = matches!(q.get("likedOnly").map(String::as_str), Some("true" | "1"));

    let raw_q = q.get("q").map(|s| s.trim()).unwrap_or("");
    if !raw_q.is_empty() && raw_q.chars().count() < 2 {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Từ khóa tìm kiếm phải có ít nhất 2 ký tự.",
        );
    }
    let q_norm = if raw_q.is_empty() {
        String::new()
    } else {
        normalize_vietnamese_search(raw_q)
    };

    let limit: i64 = match q.get("limit").map(|s| s.trim()).filter(|s| !s.is_empty()) {
        Some(raw) => match raw.parse::<i64>() {
            Ok(v) if (1..=50).contains(&v) => v,
            Ok(v) if v < 1 => {
                return attach_rl(
                    api_json(
                        StatusCode::BAD_REQUEST,
                        json!({
                            "error": {
                                "code": "VALIDATION_ERROR",
                                "message": "Number must be greater than or equal to 1",
                                "fields": [{ "path": "limit", "message": "Number must be greater than or equal to 1" }]
                            }
                        }),
                    ),
                    300,
                    rl,
                );
            }
            Ok(_) => {
                return attach_rl(
                    api_json(
                        StatusCode::BAD_REQUEST,
                        json!({
                            "error": {
                                "code": "VALIDATION_ERROR",
                                "message": "Number must be less than or equal to 50",
                                "fields": [{ "path": "limit", "message": "Number must be less than or equal to 50" }]
                            }
                        }),
                    ),
                    300,
                    rl,
                );
            }
            Err(_) => {
                return attach_rl(
                    api_json(
                        StatusCode::BAD_REQUEST,
                        json!({
                            "error": {
                                "code": "VALIDATION_ERROR",
                                "message": "Expected number, received nan",
                                "fields": [{ "path": "limit", "message": "Expected number, received nan" }]
                            }
                        }),
                    ),
                    300,
                    rl,
                );
            }
        },
        None => 24,
    };

    let filter_hash = build_filter_hash(
        tab,
        region_id.unwrap_or(""),
        category.unwrap_or(""),
        tag.unwrap_or(""),
        tag_type.unwrap_or(""),
        hot,
        liked_only,
        &q_norm,
    );

    let decoded_cursor =
        if let Some(raw_cursor) = q.get("cursor").map(|s| s.trim()).filter(|s| !s.is_empty()) {
            let dec = match decode_places_cursor(&state.config.session_secret, raw_cursor) {
                Ok(d) => d,
                Err(r) => return r,
            };
            if dec.fh != filter_hash {
                return api_error(
                    StatusCode::BAD_REQUEST,
                    "VALIDATION_ERROR",
                    "Bộ lọc tìm kiếm đã thay đổi, vui lòng tải lại từ trang đầu.",
                );
            }
            Some(dec)
        } else {
            None
        };

    let current_depth = decoded_cursor.as_ref().map(|c| c.depth).unwrap_or(0);
    if user.is_none() && current_depth >= ANONYMOUS_PLACES_MAX_DEPTH {
        return api_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Vui lòng đăng nhập để xem thêm danh sách địa điểm.",
        );
    }

    if (tab == "mine" || liked_only) && user.is_none() {
        let res = api_json(
            StatusCode::OK,
            json!({ "places": [], "nextCursor": null, "hasMore": false }),
        );
        return attach_rl(with_cache_control(res, "private, max-age=15"), 300, rl);
    }

    let mut sql_str = String::from(
        "SELECT id, region_id, owner_id, scope, name, area, category, description, map_query, price_range, best_time, duration_min, tags, hot, note, lat, lng, forked_from, likes_count, created_at, updated_at FROM places WHERE 1=1",
    );
    let mut args = PgArguments::default();
    let mut idx = 1usize;

    match tab {
        "system" => sql_str.push_str(" AND scope = 'system' AND is_active = true"),
        "community" => sql_str.push_str(" AND scope = 'public' AND is_active = true"),
        "mine" => {
            if let Some(ref u) = user {
                sql_str.push_str(&format!(" AND owner_id = ${idx}"));
                let _ = args.add(u.id.clone());
                idx += 1;
            }
        }
        _ => {}
    }

    if let Some(rid) = region_id {
        sql_str.push_str(&format!(" AND region_id = ${idx}"));
        let _ = args.add(rid.to_string());
        idx += 1;
    }
    if let Some(cat) = category {
        sql_str.push_str(&format!(" AND category = ${idx}"));
        let _ = args.add(cat.to_string());
        idx += 1;
    }
    if let Some(t) = tag {
        let tag_slug = t.to_lowercase();
        let json_arr = serde_json::to_string(&vec![&tag_slug]).unwrap_or_else(|_| "[]".to_string());
        sql_str.push_str(&format!(
            " AND (EXISTS (SELECT 1 FROM place_tags pt INNER JOIN tags tg ON tg.id = pt.tag_id WHERE pt.place_id = places.id AND tg.slug = ${idx}) OR tags @> ${}::jsonb)",
            idx + 1
        ));
        let _ = args.add(tag_slug);
        let _ = args.add(json_arr);
        idx += 2;
    }
    if let Some(tt) = tag_type {
        sql_str.push_str(&format!(
            " AND EXISTS (SELECT 1 FROM place_tags pt INNER JOIN tags tg ON tg.id = pt.tag_id WHERE pt.place_id = places.id AND tg.tag_type = ${idx})"
        ));
        let _ = args.add(tt.to_string());
        idx += 1;
    }
    if hot {
        sql_str.push_str(" AND hot = true");
    }
    if liked_only && let Some(ref u) = user {
        sql_str.push_str(&format!(
            " AND EXISTS (SELECT 1 FROM place_likes pl WHERE pl.place_id = places.id AND pl.user_id = ${idx})"
        ));
        let _ = args.add(u.id.clone());
        idx += 1;
    }
    if !q_norm.is_empty() {
        let pattern = format!("%{q_norm}%");
        let target = "CASE WHEN search_text <> '' THEN search_text ELSE lower(unaccent(name || ' ' || area || ' ' || coalesce(description, '') || ' ' || coalesce(tags::text, ''))) END";
        sql_str.push_str(&format!(
            " AND (to_tsvector('simple', {target}) @@ plainto_tsquery('simple', ${idx}) OR ({target}) LIKE ${} OR ({target}) % ${idx})",
            idx + 1
        ));
        let _ = args.add(q_norm.clone());
        let _ = args.add(pattern);
        idx += 2;
    }
    if let Some(ref cur) = decoded_cursor {
        if cur.hot {
            sql_str.push_str(&format!(
                " AND ((hot = true AND (area, name, id) > (${idx}, ${}, ${})) OR hot = false)",
                idx + 1,
                idx + 2
            ));
        } else {
            sql_str.push_str(&format!(
                " AND (hot = false AND (area, name, id) > (${idx}, ${}, ${}))",
                idx + 1,
                idx + 2
            ));
        }
        let _ = args.add(cur.area.clone());
        let _ = args.add(cur.name.clone());
        let _ = args.add(cur.id.clone());
        idx += 3;
    }

    let effective_limit = if user.is_none() {
        limit.min(ANONYMOUS_PLACES_MAX_DEPTH - current_depth)
    } else {
        limit
    };
    sql_str.push_str(&format!(
        " ORDER BY hot DESC, area ASC, name ASC, id ASC LIMIT ${idx}"
    ));
    let _ = args.add(effective_limit + 1);

    let rows = match sqlx::query_with(&sql_str, args)
        .fetch_all(state.pool())
        .await
    {
        Ok(r) => r,
        Err(e) => return db_err(e),
    };

    let has_more = (rows.len() as i64) > effective_limit;
    let page_rows = &rows[..rows.len().min(effective_limit as usize)];
    let place_ids: Vec<String> = page_rows
        .iter()
        .filter_map(|r| r.try_get::<String, _>("id").ok())
        .collect();
    let liked_set = match hydrate_liked_set(
        state.pool(),
        user.as_ref().map(|u| u.id.as_str()),
        &place_ids,
    )
    .await
    {
        Ok(s) => s,
        Err(e) => return db_err(e),
    };

    let items: Vec<Value> = page_rows
        .iter()
        .map(|r| {
            let pid: String = r.try_get("id").unwrap_or_default();
            place_row_to_json(r, Some(liked_set.contains(&pid)))
        })
        .collect();

    let next_cursor = if has_more && !page_rows.is_empty() {
        let last = &page_rows[page_rows.len() - 1];
        let cursor_obj = PlacesKeysetCursor {
            v: 1,
            hot: last.try_get("hot").unwrap_or(false),
            area: last.try_get("area").unwrap_or_default(),
            name: last.try_get("name").unwrap_or_default(),
            id: last.try_get("id").unwrap_or_default(),
            depth: current_depth + (page_rows.len() as i64),
            fh: filter_hash,
        };
        Value::String(encode_places_cursor(
            &state.config.session_secret,
            &cursor_obj,
        ))
    } else {
        Value::Null
    };

    let is_public_system_list = user.is_none() && tab == "system" && !liked_only;
    let res = api_json(
        StatusCode::OK,
        json!({
            "places": items,
            "nextCursor": next_cursor,
            "hasMore": has_more,
        }),
    );
    let res = with_cache_control(
        res,
        if is_public_system_list {
            "public, max-age=60, stale-while-revalidate=300"
        } else {
            "private, max-age=15"
        },
    );
    attach_rl(res, 300, rl)
}

async fn sync_place_tags(pool: &PgPool, place_id: &str, tags: &[String]) {
    let _ = sqlx::query("DELETE FROM place_tags WHERE place_id = $1")
        .bind(place_id)
        .execute(pool)
        .await;
    if tags.is_empty() {
        return;
    }
    let slugs: Vec<String> = tags
        .iter()
        .map(|t| slugify_vi(t, &t.to_lowercase()))
        .collect();
    let _ = sqlx::query(
        r#"INSERT INTO place_tags (place_id, tag_id)
           SELECT $1, id FROM tags WHERE slug = ANY($2)
           ON CONFLICT DO NOTHING"#,
    )
    .bind(place_id)
    .bind(&slugs)
    .execute(pool)
    .await;
}

async fn handle_places_create(state: &AppState, req: Request) -> Response {
    if let Err(r) = check_csrf(req.headers(), req.method(), &state.config.web_app_url) {
        return r;
    }
    let rl = match enforce_rate_limit(state, "place.create", req.headers(), 60, 60).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let user = match require_auth(state, req.headers()).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Err(r) = require_verified(&user) {
        return r;
    }
    let body = match read_json_body(req).await {
        Ok(v) => v,
        Err(r) => return r,
    };

    let region_id = body["regionId"].as_str().map(str::trim).unwrap_or("");
    let name = body["name"].as_str().map(str::trim).unwrap_or("");
    let area = body["area"].as_str().map(str::trim).unwrap_or("");
    let category = body["category"].as_str().map(str::trim).unwrap_or("");
    let map_query = body["mapQuery"].as_str().map(str::trim).unwrap_or("");
    let scope = match body["scope"].as_str() {
        Some("public") => "public",
        _ => "private",
    };

    if region_id.is_empty()
        || name.is_empty()
        || name.chars().count() > 160
        || area.is_empty()
        || area.chars().count() > 120
        || !is_valid_place_category(category)
        || map_query.is_empty()
        || map_query.chars().count() > 300
    {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Dữ liệu địa điểm không hợp lệ.",
        );
    }

    let reg = match sqlx::query("SELECT id, scope, owner_id FROM regions WHERE id = $1 LIMIT 1")
        .bind(region_id)
        .fetch_optional(state.pool())
        .await
    {
        Ok(r) => r,
        Err(e) => return db_err(e),
    };
    let Some(reg) = reg else {
        return api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Tỉnh/Thành đã chọn không tồn tại hoặc không có quyền truy cập.",
        );
    };
    let reg_scope: String = reg.try_get("scope").unwrap_or_default();
    let reg_owner: Option<String> = reg.try_get("owner_id").unwrap_or(None);
    if !can_view_region(Some(&user), &reg_scope, reg_owner.as_deref()) {
        return api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Tỉnh/Thành đã chọn không tồn tại hoặc không có quyền truy cập.",
        );
    }

    let description = body["description"].as_str().map(str::trim).unwrap_or("");
    let price_range = body["priceRange"].as_str().map(|s| s.trim().to_string());
    let best_time = body["bestTime"].as_str().map(|s| s.trim().to_string());
    let duration_min = body["durationMin"].as_i64().unwrap_or(60).clamp(5, 1440) as i32;
    let tags: Vec<String> = body["tags"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty() && s.chars().count() <= 40)
                .take(20)
                .collect()
        })
        .unwrap_or_default();
    let hot = body["hot"].as_bool().unwrap_or(false);
    let note = body["note"].as_str().map(|s| s.trim().to_string());
    let lat = body["lat"].as_f64().filter(|v| (-90.0..=90.0).contains(v));
    let lng = body["lng"]
        .as_f64()
        .filter(|v| (-180.0..=180.0).contains(v));
    let search_text = build_place_search_text(name, area, description, &tags);
    let tags_json = Value::Array(tags.iter().map(|t| Value::String(t.clone())).collect());
    let id = Uuid::new_v4().to_string();

    let row = match sqlx::query(
        r#"INSERT INTO places (
             id, region_id, owner_id, scope, name, area, category, description, map_query,
             price_range, best_time, duration_min, tags, hot, note, lat, lng, forked_from,
             search_text, created_at, updated_at
           )
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, NULL, $18, now(), now())
           RETURNING id, region_id, owner_id, scope, name, area, category, description, map_query,
                     price_range, best_time, duration_min, tags, hot, note, lat, lng, forked_from,
                     likes_count, created_at, updated_at"#,
    )
    .bind(&id)
    .bind(region_id)
    .bind(&user.id)
    .bind(scope)
    .bind(name)
    .bind(area)
    .bind(category)
    .bind(description)
    .bind(map_query)
    .bind(price_range)
    .bind(best_time)
    .bind(duration_min)
    .bind(tags_json)
    .bind(hot)
    .bind(note)
    .bind(lat)
    .bind(lng)
    .bind(&search_text)
    .fetch_one(state.pool())
    .await
    {
        Ok(r) => r,
        Err(e) => return db_err(e),
    };

    sync_place_tags(state.pool(), &id, &tags).await;
    attach_rl(
        api_json(
            StatusCode::CREATED,
            json!({ "place": place_row_to_json(&row, None) }),
        ),
        60,
        rl,
    )
}

#[allow(dead_code)]
async fn handle_place_get(
    state: &AppState,
    params: &HashMap<String, String>,
    req: Request,
) -> Response {
    let rl = match enforce_rate_limit(state, "place.get", req.headers(), 120, 60).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let user = authenticate_request(state, req.headers()).await;
    let id = params.get("id").map(String::as_str).unwrap_or("");
    let row = match sqlx::query(
        r#"SELECT id, region_id, owner_id, scope, name, area, category, description, map_query,
                  price_range, best_time, duration_min, tags, hot, note, lat, lng, forked_from,
                  likes_count, is_active, created_at, updated_at
           FROM places WHERE id = $1 LIMIT 1"#,
    )
    .bind(id)
    .fetch_optional(state.pool())
    .await
    {
        Ok(r) => r,
        Err(e) => return db_err(e),
    };
    let Some(row) = row else {
        return api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Không tìm thấy địa điểm.",
        );
    };
    let scope: String = row.try_get("scope").unwrap_or_default();
    let owner_id: Option<String> = row.try_get("owner_id").unwrap_or(None);
    let is_active: bool = row.try_get("is_active").unwrap_or(true);
    if !can_view_place(user.as_ref(), &scope, owner_id.as_deref())
        || (!is_active && !is_operator_or_owner(user.as_ref(), owner_id.as_deref()))
    {
        return api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Không tìm thấy địa điểm.",
        );
    }

    let liked = if let Some(ref u) = user {
        sqlx::query("SELECT 1 FROM place_likes WHERE place_id = $1 AND user_id = $2 LIMIT 1")
            .bind(id)
            .bind(&u.id)
            .fetch_optional(state.pool())
            .await
            .ok()
            .flatten()
            .is_some()
    } else {
        false
    };

    attach_rl(
        api_json(
            StatusCode::OK,
            json!({ "place": place_row_to_json(&row, Some(liked)) }),
        ),
        120,
        rl,
    )
}

async fn handle_place_update(
    state: &AppState,
    params: &HashMap<String, String>,
    req: Request,
) -> Response {
    if let Err(r) = check_csrf(req.headers(), req.method(), &state.config.web_app_url) {
        return r;
    }
    let rl = match enforce_rate_limit(state, "place.update", req.headers(), 60, 60).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let user = match require_auth(state, req.headers()).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Err(r) = require_verified(&user) {
        return r;
    }
    let id = params.get("id").map(String::as_str).unwrap_or("");
    let body = match read_json_body(req).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let obj = match body.as_object() {
        Some(o) if !o.is_empty() => o,
        _ => {
            return api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Cần ít nhất một trường để cập nhật.",
            );
        }
    };

    let existing = match sqlx::query(
        r#"SELECT id, region_id, owner_id, scope, name, area, category, description, map_query,
                  price_range, best_time, duration_min, tags, hot, note, lat, lng
           FROM places WHERE id = $1 LIMIT 1"#,
    )
    .bind(id)
    .fetch_optional(state.pool())
    .await
    {
        Ok(r) => r,
        Err(e) => return db_err(e),
    };
    let Some(existing) = existing else {
        return api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Không tìm thấy địa điểm cần cập nhật.",
        );
    };

    let scope: String = existing.try_get("scope").unwrap_or_default();
    let owner_id: Option<String> = existing.try_get("owner_id").unwrap_or(None);
    if scope == "system" || owner_id.as_deref() != Some(user.id.as_str()) {
        return api_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Bạn không thể chỉnh sửa địa điểm hệ thống hoặc của người khác.",
        );
    }

    let new_region_id = match obj.get("regionId").and_then(Value::as_str) {
        Some(rid) => {
            let rid = rid.trim();
            let reg = sqlx::query("SELECT id, scope, owner_id FROM regions WHERE id = $1 LIMIT 1")
                .bind(rid)
                .fetch_optional(state.pool())
                .await;
            match reg {
                Ok(Some(r)) => {
                    let rs: String = r.try_get("scope").unwrap_or_default();
                    let ro: Option<String> = r.try_get("owner_id").unwrap_or(None);
                    if !can_view_region(Some(&user), &rs, ro.as_deref()) {
                        return api_error(
                            StatusCode::NOT_FOUND,
                            "NOT_FOUND",
                            "Tỉnh/Thành mới không hợp lệ.",
                        );
                    }
                    rid.to_string()
                }
                Ok(None) => {
                    return api_error(
                        StatusCode::NOT_FOUND,
                        "NOT_FOUND",
                        "Tỉnh/Thành mới không hợp lệ.",
                    );
                }
                Err(e) => return db_err(e),
            }
        }
        None => existing.try_get("region_id").unwrap_or_default(),
    };

    let new_scope = match obj.get("scope").and_then(Value::as_str) {
        Some("public") => "public".to_string(),
        Some("private") => "private".to_string(),
        _ => scope,
    };
    let new_name = obj
        .get("name")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| existing.try_get("name").unwrap_or_default());
    let new_area = obj
        .get("area")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| existing.try_get("area").unwrap_or_default());
    let new_category = obj
        .get("category")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| existing.try_get("category").unwrap_or_default());
    let new_description = obj
        .get("description")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| existing.try_get("description").unwrap_or_default());
    let new_map_query = obj
        .get("mapQuery")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| existing.try_get("map_query").unwrap_or_default());
    let new_price_range = match obj.get("priceRange") {
        Some(Value::Null) => None,
        Some(v) => v.as_str().map(|s| s.trim().to_string()),
        None => existing.try_get("price_range").unwrap_or(None),
    };
    let new_best_time = match obj.get("bestTime") {
        Some(Value::Null) => None,
        Some(v) => v.as_str().map(|s| s.trim().to_string()),
        None => existing.try_get("best_time").unwrap_or(None),
    };
    let new_duration = obj
        .get("durationMin")
        .and_then(Value::as_i64)
        .map(|v| v.clamp(5, 1440) as i32)
        .unwrap_or_else(|| existing.try_get("duration_min").unwrap_or(60));
    let new_hot = obj
        .get("hot")
        .and_then(Value::as_bool)
        .unwrap_or_else(|| existing.try_get("hot").unwrap_or(false));
    let new_note = match obj.get("note") {
        Some(Value::Null) => None,
        Some(v) => v.as_str().map(|s| s.trim().to_string()),
        None => existing.try_get("note").unwrap_or(None),
    };
    let new_lat = match obj.get("lat") {
        Some(Value::Null) => None,
        Some(v) => v.as_f64(),
        None => existing.try_get("lat").unwrap_or(None),
    };
    let new_lng = match obj.get("lng") {
        Some(Value::Null) => None,
        Some(v) => v.as_f64(),
        None => existing.try_get("lng").unwrap_or(None),
    };

    let tags_updated = obj.contains_key("tags");
    let existing_tags: Vec<String> = existing
        .try_get::<Value, _>("tags")
        .ok()
        .and_then(|v| v.as_array().cloned())
        .map(|arr| {
            arr.into_iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    let new_tags = if let Some(arr) = obj.get("tags").and_then(Value::as_array) {
        arr.iter()
            .filter_map(|v| v.as_str().map(|s| s.trim().to_string()))
            .filter(|s| !s.is_empty())
            .take(20)
            .collect()
    } else {
        existing_tags
    };

    let search_text = build_place_search_text(&new_name, &new_area, &new_description, &new_tags);
    let tags_json = Value::Array(new_tags.iter().map(|t| Value::String(t.clone())).collect());

    let updated = match sqlx::query(
        r#"UPDATE places
           SET region_id = $1, scope = $2, name = $3, area = $4, category = $5,
               description = $6, map_query = $7, price_range = $8, best_time = $9,
               duration_min = $10, tags = $11, hot = $12, note = $13, lat = $14, lng = $15,
               search_text = $16, updated_at = now()
           WHERE id = $17 AND owner_id = $18
           RETURNING id, region_id, owner_id, scope, name, area, category, description, map_query,
                     price_range, best_time, duration_min, tags, hot, note, lat, lng, forked_from,
                     likes_count, created_at, updated_at"#,
    )
    .bind(&new_region_id)
    .bind(&new_scope)
    .bind(&new_name)
    .bind(&new_area)
    .bind(&new_category)
    .bind(&new_description)
    .bind(&new_map_query)
    .bind(&new_price_range)
    .bind(&new_best_time)
    .bind(new_duration)
    .bind(tags_json)
    .bind(new_hot)
    .bind(&new_note)
    .bind(new_lat)
    .bind(new_lng)
    .bind(&search_text)
    .bind(id)
    .bind(&user.id)
    .fetch_optional(state.pool())
    .await
    {
        Ok(r) => r,
        Err(e) => return db_err(e),
    };
    let Some(row) = updated else {
        return api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Không tìm thấy địa điểm.",
        );
    };
    if tags_updated {
        sync_place_tags(state.pool(), id, &new_tags).await;
    }
    attach_rl(
        api_json(
            StatusCode::OK,
            json!({ "place": place_row_to_json(&row, None) }),
        ),
        60,
        rl,
    )
}

async fn handle_place_delete(
    state: &AppState,
    params: &HashMap<String, String>,
    req: Request,
) -> Response {
    if let Err(r) = check_csrf(req.headers(), req.method(), &state.config.web_app_url) {
        return r;
    }
    let rl = match enforce_rate_limit(state, "place.delete", req.headers(), 60, 60).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let user = match require_auth(state, req.headers()).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Err(r) = require_verified(&user) {
        return r;
    }
    let id = params.get("id").map(String::as_str).unwrap_or("");
    let existing = match sqlx::query("SELECT id, owner_id, scope FROM places WHERE id = $1 LIMIT 1")
        .bind(id)
        .fetch_optional(state.pool())
        .await
    {
        Ok(r) => r,
        Err(e) => return db_err(e),
    };
    let Some(existing) = existing else {
        return api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Không tìm thấy địa điểm cần xóa.",
        );
    };
    let scope: String = existing.try_get("scope").unwrap_or_default();
    let owner_id: Option<String> = existing.try_get("owner_id").unwrap_or(None);
    if scope == "system" || owner_id.as_deref() != Some(user.id.as_str()) {
        return api_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Bạn không thể xóa địa điểm hệ thống hoặc của người khác.",
        );
    }

    if let Err(e) = sqlx::query("DELETE FROM places WHERE id = $1 AND owner_id = $2")
        .bind(id)
        .bind(&user.id)
        .execute(state.pool())
        .await
    {
        return db_err(e);
    }
    attach_rl(api_json(StatusCode::OK, json!({ "deleted": true })), 60, rl)
}

// ─── Place Detail, Content, Like, View ────────────────────────────────────────

async fn fetch_visible_place(
    pool: &PgPool,
    place_id: &str,
    actor: Option<&AuthUser>,
    require_active_for_non_operator: bool,
) -> Result<Option<sqlx::postgres::PgRow>, Response> {
    let row = sqlx::query(
        r#"SELECT id, region_id, owner_id, scope, name, area, category, description, map_query,
                  price_range, best_time, duration_min, tags, hot, note, lat, lng, forked_from,
                  likes_count, is_active, created_at, updated_at
           FROM places WHERE id = $1 LIMIT 1"#,
    )
    .bind(place_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;

    let Some(row) = row else {
        return Ok(None);
    };
    let scope: String = row.try_get("scope").unwrap_or_default();
    let owner_id: Option<String> = row.try_get("owner_id").unwrap_or(None);
    let is_active: bool = row.try_get("is_active").unwrap_or(true);
    if !can_view_place(actor, &scope, owner_id.as_deref()) {
        return Ok(None);
    }
    if require_active_for_non_operator
        && !is_active
        && !is_operator_or_owner(actor, owner_id.as_deref())
    {
        return Ok(None);
    }
    Ok(Some(row))
}

async fn handle_place_detail(
    state: &AppState,
    params: &HashMap<String, String>,
    req: Request,
) -> Response {
    let rl = match enforce_rate_limit(state, "place.detail", req.headers(), 300, 60).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let user = authenticate_request(state, req.headers()).await;
    let id = params.get("id").map(String::as_str).unwrap_or("");
    let place_row = match fetch_visible_place(state.pool(), id, user.as_ref(), true).await {
        Ok(Some(r)) => r,
        Ok(None) => {
            return attach_rl(
                api_error(
                    StatusCode::NOT_FOUND,
                    "NOT_FOUND",
                    "Không tìm thấy địa điểm.",
                ),
                300,
                rl,
            );
        }
        Err(r) => return r,
    };

    let region_id: String = place_row.try_get("region_id").unwrap_or_default();
    let place_lat: Option<f64> = place_row.try_get("lat").unwrap_or(None);
    let place_lng: Option<f64> = place_row.try_get("lng").unwrap_or(None);

    let region_row = sqlx::query(
        "SELECT id, owner_id, scope, name, merged_name, aka, note, created_at, updated_at FROM regions WHERE id = $1 LIMIT 1",
    )
    .bind(&region_id)
    .fetch_optional(state.pool())
    .await
    .ok()
    .flatten();
    let region_json = region_row
        .as_ref()
        .map(region_row_to_json)
        .unwrap_or(Value::Null);

    let content_row = sqlx::query(
        "SELECT place_id, status, version, body_mdx, summary, hero_image_url, run_id, author_id, reviewed_by, review_note, published_at, created_at, updated_at FROM place_content WHERE place_id = $1 LIMIT 1",
    )
    .bind(id)
    .fetch_optional(state.pool())
    .await
    .ok()
    .flatten();
    let content_json = match content_row {
        Some(ref cr) => {
            let status: String = cr.try_get("status").unwrap_or_default();
            let author_id: Option<String> = cr.try_get("author_id").unwrap_or(None);
            let can_see = status == "published"
                || user.as_ref().is_some_and(|u| {
                    author_id.as_deref() == Some(u.id.as_str())
                        || u.role == "moderator"
                        || u.role == "admin"
                });
            if can_see {
                place_content_row_to_json(cr)
            } else {
                Value::Null
            }
        }
        None => Value::Null,
    };

    let sources_rows = sqlx::query(
        "SELECT id, place_id, kind, url, title, license, fetched_at, expires_at, content_hash FROM place_sources WHERE place_id = $1 ORDER BY title ASC",
    )
    .bind(id)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default();
    let mut source_map: HashMap<String, Value> = HashMap::new();
    let sources_json: Vec<Value> = sources_rows
        .iter()
        .map(|r| {
            let sid: String = r.try_get("id").unwrap_or_default();
            let fetched_at: DateTime<Utc> = r.try_get("fetched_at").unwrap_or_else(|_| Utc::now());
            let expires_at: Option<DateTime<Utc>> = r.try_get("expires_at").unwrap_or(None);
            let v = json!({
                "id": sid,
                "placeId": r.try_get::<String, _>("place_id").unwrap_or_default(),
                "kind": r.try_get::<String, _>("kind").unwrap_or_default(),
                "url": r.try_get::<String, _>("url").unwrap_or_default(),
                "title": r.try_get::<String, _>("title").unwrap_or_default(),
                "license": r.try_get::<Option<String>, _>("license").unwrap_or(None),
                "fetchedAt": iso(fetched_at),
                "expiresAt": opt_iso(expires_at),
                "contentHash": r.try_get::<Option<String>, _>("content_hash").unwrap_or(None),
            });
            source_map.insert(sid, v.clone());
            v
        })
        .collect();

    let facts_rows = sqlx::query(
        "SELECT id, place_id, key, value_json, source_id, confidence, verified_at FROM place_facts WHERE place_id = $1 ORDER BY key ASC",
    )
    .bind(id)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default();
    let facts_json: Vec<Value> = facts_rows
        .iter()
        .filter_map(|r| {
            let src_id: Option<String> = r.try_get("source_id").unwrap_or(None);
            let src = src_id.as_ref().and_then(|s| source_map.get(s))?;
            let verified_at: Option<DateTime<Utc>> = r.try_get("verified_at").unwrap_or(None);
            Some(json!({
                "id": r.try_get::<String, _>("id").unwrap_or_default(),
                "placeId": r.try_get::<String, _>("place_id").unwrap_or_default(),
                "key": r.try_get::<String, _>("key").unwrap_or_default(),
                "valueJson": r.try_get::<Value, _>("value_json").unwrap_or(Value::Null),
                "sourceId": src_id,
                "confidence": r.try_get::<Option<f64>, _>("confidence").unwrap_or(None),
                "verifiedAt": opt_iso(verified_at),
                "source": src,
            }))
        })
        .collect();

    let history_rows = sqlx::query(
        "SELECT id, place_id, date_text, title, description, source_id, order_index FROM place_history_events WHERE place_id = $1 ORDER BY order_index ASC",
    )
    .bind(id)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default();
    let history_json: Vec<Value> = history_rows
        .iter()
        .filter_map(|r| {
            let src_id: Option<String> = r.try_get("source_id").unwrap_or(None);
            let src = src_id.as_ref().and_then(|s| source_map.get(s))?;
            Some(json!({
                "id": r.try_get::<String, _>("id").unwrap_or_default(),
                "placeId": r.try_get::<String, _>("place_id").unwrap_or_default(),
                "dateText": r.try_get::<String, _>("date_text").unwrap_or_default(),
                "title": r.try_get::<String, _>("title").unwrap_or_default(),
                "description": r.try_get::<String, _>("description").unwrap_or_default(),
                "sourceId": src_id,
                "orderIndex": r.try_get::<i32, _>("order_index").unwrap_or(0),
                "source": src,
            }))
        })
        .collect();

    let media_rows = sqlx::query(
        "SELECT id, place_id, platform, url, title, added_by, status, created_at FROM place_media_links WHERE place_id = $1 AND status = 'approved' ORDER BY created_at ASC",
    )
    .bind(id)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default();
    let media_json: Vec<Value> = media_rows
        .iter()
        .map(|r| {
            let created_at: DateTime<Utc> = r.try_get("created_at").unwrap_or_else(|_| Utc::now());
            json!({
                "id": r.try_get::<String, _>("id").unwrap_or_default(),
                "placeId": r.try_get::<String, _>("place_id").unwrap_or_default(),
                "platform": r.try_get::<String, _>("platform").unwrap_or_default(),
                "url": r.try_get::<String, _>("url").unwrap_or_default(),
                "title": r.try_get::<String, _>("title").unwrap_or_default(),
                "addedBy": r.try_get::<Option<String>, _>("added_by").unwrap_or(None),
                "status": r.try_get::<String, _>("status").unwrap_or_default(),
                "createdAt": iso(created_at),
            })
        })
        .collect();

    let digest_row = sqlx::query(
        "SELECT place_id, pros, cons, tips, source_ids, model_id, run_id, generated_at FROM place_review_digest WHERE place_id = $1 LIMIT 1",
    )
    .bind(id)
    .fetch_optional(state.pool())
    .await
    .ok()
    .flatten();
    let digest_json = digest_row
        .map(|r| {
            let gen_at: DateTime<Utc> = r.try_get("generated_at").unwrap_or_else(|_| Utc::now());
            json!({
                "placeId": r.try_get::<String, _>("place_id").unwrap_or_default(),
                "pros": r.try_get::<Value, _>("pros").unwrap_or_else(|_| json!([])),
                "cons": r.try_get::<Value, _>("cons").unwrap_or_else(|_| json!([])),
                "tips": r.try_get::<Value, _>("tips").unwrap_or_else(|_| json!([])),
                "sourceIds": r.try_get::<Value, _>("source_ids").unwrap_or_else(|_| json!([])),
                "modelId": r.try_get::<Option<String>, _>("model_id").unwrap_or(None),
                "runId": r.try_get::<Option<String>, _>("run_id").unwrap_or(None),
                "generatedAt": iso(gen_at),
            })
        })
        .unwrap_or(Value::Null);

    let (avg_rating, total_reviews, review_items) =
        fetch_place_reviews_data(state.pool(), id, user.as_ref(), None, 20, 0)
            .await
            .unwrap_or((0.0, 0, Vec::new()));

    let trip_rows = sqlx::query(
        r#"SELECT DISTINCT t.id, t.name
           FROM trips t
           INNER JOIN stops s ON s.trip_id = t.id
           WHERE s.place_id = $1 AND t.deleted_at IS NULL AND t.visibility = 'public'
           LIMIT 5"#,
    )
    .bind(id)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default();
    let featured_trips: Vec<Value> = trip_rows
        .iter()
        .map(|r| {
            json!({
                "id": r.try_get::<String, _>("id").unwrap_or_default(),
                "name": r.try_get::<String, _>("name").unwrap_or_default(),
                "dayCount": 3,
                "totalStops": 1,
                "role": "public",
            })
        })
        .collect();

    let mut nearby_places: Vec<Value> = if let (Some(lat), Some(lng)) = (place_lat, place_lng) {
        compute_nearby_places(state.pool(), lat, lng, id, 30.0, 4)
            .await
            .into_iter()
            .filter_map(|v| v.get("place").cloned())
            .collect()
    } else {
        Vec::new()
    };
    if nearby_places.is_empty() {
        let fallback_rows = sqlx::query(
            r#"SELECT id, region_id, owner_id, scope, name, area, category, description, map_query,
                      price_range, best_time, duration_min, tags, hot, note, lat, lng, forked_from,
                      likes_count, created_at, updated_at
               FROM places
               WHERE region_id = $1 AND id <> $2 AND is_active = true AND scope IN ('system', 'public')
               LIMIT 4"#,
        )
        .bind(&region_id)
        .bind(id)
        .fetch_all(state.pool())
        .await
        .unwrap_or_default();
        nearby_places = fallback_rows
            .iter()
            .map(|r| place_row_to_json(r, None))
            .collect();
    }

    let liked_by_me = if let Some(ref u) = user {
        sqlx::query("SELECT 1 FROM place_likes WHERE place_id = $1 AND user_id = $2 LIMIT 1")
            .bind(id)
            .bind(&u.id)
            .fetch_optional(state.pool())
            .await
            .ok()
            .flatten()
            .is_some()
    } else {
        false
    };

    let related_post_rows = sqlx::query(
        r#"SELECT p.id, p.slug, p.title, p.excerpt, p.cover_image_url, p.plain_text, p.published_at,
                  u.display_name, u.username
           FROM posts p
           INNER JOIN users u ON u.id = p.author_id
           WHERE p.status = 'published' AND p.visibility = 'public' AND p.deleted_at IS NULL
             AND (p.primary_place_id = $1 OR EXISTS (
               SELECT 1 FROM post_places pp WHERE pp.post_id = p.id AND pp.place_id = $1
             ))
           ORDER BY p.published_at DESC NULLS LAST, p.created_at DESC
           LIMIT 6"#,
    )
    .bind(id)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default();
    let related_posts: Vec<Value> = related_post_rows
        .iter()
        .map(|r| {
            let plain: String = r.try_get("plain_text").unwrap_or_default();
            let words = plain.split_whitespace().count().max(1);
            let read_time = words.div_ceil(200).max(1);
            let pub_at: Option<DateTime<Utc>> = r.try_get("published_at").unwrap_or(None);
            let dname: String = r.try_get("display_name").unwrap_or_default();
            let uname: String = r.try_get("username").unwrap_or_default();
            json!({
                "id": r.try_get::<String, _>("id").unwrap_or_default(),
                "slug": r.try_get::<String, _>("slug").unwrap_or_default(),
                "title": r.try_get::<String, _>("title").unwrap_or_default(),
                "excerpt": r.try_get::<Option<String>, _>("excerpt").unwrap_or(None),
                "coverImageUrl": r.try_get::<Option<String>, _>("cover_image_url").unwrap_or(None),
                "authorName": if dname.is_empty() { uname } else { dname },
                "readTimeMin": read_time,
                "publishedAt": opt_iso(pub_at),
            })
        })
        .collect();

    attach_rl(
        api_json(
            StatusCode::OK,
            json!({
                "place": place_row_to_json(&place_row, Some(liked_by_me)),
                "region": region_json,
                "content": content_json,
                "sources": sources_json,
                "facts": facts_json,
                "historyEvents": history_json,
                "mediaLinks": media_json,
                "reviewDigest": digest_json,
                "reviews": {
                    "averageRating": avg_rating,
                    "totalReviews": total_reviews,
                    "items": review_items,
                },
                "featuredTrips": featured_trips,
                "nearbyPlaces": nearby_places,
                "relatedPosts": related_posts,
            }),
        ),
        120,
        rl,
    )
}

async fn handle_place_content_get(
    state: &AppState,
    params: &HashMap<String, String>,
    req: Request,
) -> Response {
    let rl = match enforce_rate_limit(state, "place.content.get", req.headers(), 120, 60).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let user = authenticate_request(state, req.headers()).await;
    let id = params.get("id").map(String::as_str).unwrap_or("");
    let place = match fetch_visible_place(state.pool(), id, user.as_ref(), true).await {
        Ok(Some(r)) => r,
        Ok(None) => {
            return api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Không tìm thấy địa điểm.",
            );
        }
        Err(r) => return r,
    };
    let _ = place;
    let row = sqlx::query(
        "SELECT place_id, status, version, body_mdx, summary, hero_image_url, run_id, author_id, reviewed_by, review_note, published_at, created_at, updated_at FROM place_content WHERE place_id = $1 LIMIT 1",
    )
    .bind(id)
    .fetch_optional(state.pool())
    .await
    .ok()
    .flatten();

    let content = match row {
        Some(ref cr) => {
            let status: String = cr.try_get("status").unwrap_or_default();
            let author_id: Option<String> = cr.try_get("author_id").unwrap_or(None);
            let can_see = status == "published"
                || user.as_ref().is_some_and(|u| {
                    author_id.as_deref() == Some(u.id.as_str())
                        || u.role == "moderator"
                        || u.role == "admin"
                });
            if can_see {
                place_content_row_to_json(cr)
            } else {
                Value::Null
            }
        }
        None => Value::Null,
    };

    attach_rl(
        api_json(StatusCode::OK, json!({ "content": content })),
        120,
        rl,
    )
}

async fn handle_place_content_upsert(
    state: &AppState,
    params: &HashMap<String, String>,
    req: Request,
) -> Response {
    if let Err(r) = check_csrf(req.headers(), req.method(), &state.config.web_app_url) {
        return r;
    }
    let rl = match enforce_rate_limit(state, "place.content.update", req.headers(), 60, 60).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let user = match require_auth(state, req.headers()).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Err(r) = require_verified(&user) {
        return r;
    }
    let id = params.get("id").map(String::as_str).unwrap_or("");
    let body = match read_json_body(req).await {
        Ok(v) => v,
        Err(r) => return r,
    };

    if let Some(obj) = body.as_object() {
        for forbidden in [
            "role",
            "ownerId",
            "authorId",
            "reviewedBy",
            "version",
            "status",
        ] {
            if obj.contains_key(forbidden) {
                return api_error(
                    StatusCode::FORBIDDEN,
                    "FORBIDDEN",
                    "Không được phép gửi trường nhạy cảm trong nội dung yêu cầu.",
                );
            }
        }
    }

    let body_mdx = match body["bodyMdx"].as_str() {
        Some(s) => s.to_string(),
        None => {
            return api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Nội dung bài viết không hợp lệ.",
            );
        }
    };
    let summary = body["summary"].as_str().map(|s| s.to_string());
    let hero_image_url = body["heroImageUrl"].as_str().map(|s| s.to_string());
    let run_id = body["runId"].as_str().map(|s| s.to_string());

    let place_exists = sqlx::query("SELECT 1 FROM places WHERE id = $1 LIMIT 1")
        .bind(id)
        .fetch_optional(state.pool())
        .await
        .map_err(db_err);
    match place_exists {
        Ok(Some(_)) => {}
        Ok(None) => {
            return api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Không tìm thấy địa điểm.",
            );
        }
        Err(r) => return r,
    }

    let existing = match sqlx::query(
        "SELECT place_id, status, version, author_id, summary, hero_image_url, run_id FROM place_content WHERE place_id = $1 LIMIT 1",
    )
    .bind(id)
    .fetch_optional(state.pool())
    .await
    {
        Ok(r) => r,
        Err(e) => return db_err(e),
    };

    let is_mod_or_admin = user.role == "moderator" || user.role == "admin";
    if let Some(ref ex) = existing {
        let ex_author: Option<String> = ex.try_get("author_id").unwrap_or(None);
        let ex_status: String = ex.try_get("status").unwrap_or_else(|_| "draft".to_string());
        let allowed = is_mod_or_admin
            || (ex_author.as_deref() == Some(user.id.as_str())
                && (ex_status == "draft" || ex_status == "rejected"));
        if !allowed {
            return api_error(
                StatusCode::FORBIDDEN,
                "FORBIDDEN",
                "Bạn không có quyền chỉnh sửa nội dung địa điểm này.",
            );
        }

        let ex_version: i32 = ex.try_get("version").unwrap_or(1);
        let new_summary = summary.or_else(|| ex.try_get("summary").unwrap_or(None));
        let new_hero = hero_image_url.or_else(|| ex.try_get("hero_image_url").unwrap_or(None));
        let new_run = run_id.or_else(|| ex.try_get("run_id").unwrap_or(None));

        let updated = match sqlx::query(
            r#"UPDATE place_content
               SET body_mdx = $1, summary = $2, hero_image_url = $3, status = 'draft',
                   published_at = NULL, version = version + 1, run_id = $4, updated_at = now()
               WHERE place_id = $5 AND version = $6
               RETURNING place_id, status, version, body_mdx, summary, hero_image_url, run_id, author_id, reviewed_by, review_note, published_at, created_at, updated_at"#,
        )
        .bind(&body_mdx)
        .bind(new_summary)
        .bind(new_hero)
        .bind(new_run)
        .bind(id)
        .bind(ex_version)
        .fetch_optional(state.pool())
        .await
        {
            Ok(r) => r,
            Err(e) => return db_err(e),
        };
        let Some(row) = updated else {
            return api_error(
                StatusCode::CONFLICT,
                "CONFLICT",
                "Xung đột phiên bản khi cập nhật nội dung địa điểm. Vui lòng tải lại.",
            );
        };
        return attach_rl(
            api_json(
                StatusCode::OK,
                json!({ "content": place_content_row_to_json(&row) }),
            ),
            60,
            rl,
        );
    }

    let author_id = if is_mod_or_admin {
        None
    } else {
        Some(user.id.clone())
    };
    let inserted = match sqlx::query(
        r#"INSERT INTO place_content (place_id, body_mdx, summary, hero_image_url, status, version, author_id, run_id, published_at, created_at, updated_at)
           VALUES ($1, $2, $3, $4, 'draft', 1, $5, $6, NULL, now(), now())
           RETURNING place_id, status, version, body_mdx, summary, hero_image_url, run_id, author_id, reviewed_by, review_note, published_at, created_at, updated_at"#,
    )
    .bind(id)
    .bind(&body_mdx)
    .bind(summary)
    .bind(hero_image_url)
    .bind(author_id)
    .bind(run_id)
    .fetch_one(state.pool())
    .await
    {
        Ok(r) => r,
        Err(e) => return db_err(e),
    };
    attach_rl(
        api_json(
            StatusCode::OK,
            json!({ "content": place_content_row_to_json(&inserted) }),
        ),
        60,
        rl,
    )
}

async fn handle_place_like(
    state: &AppState,
    params: &HashMap<String, String>,
    req: Request,
) -> Response {
    if let Err(r) = check_csrf(req.headers(), req.method(), &state.config.web_app_url) {
        return r;
    }
    let rl = match enforce_rate_limit(state, "place.like.toggle", req.headers(), 60, 60).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let user = match require_auth(state, req.headers()).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Err(r) = require_verified(&user) {
        return r;
    }
    let id = params.get("id").map(String::as_str).unwrap_or("");
    match fetch_visible_place(state.pool(), id, Some(&user), false).await {
        Ok(Some(_)) => {}
        Ok(None) => {
            return api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Không tìm thấy địa điểm.",
            );
        }
        Err(r) => return r,
    }

    let mut tx = match state.pool().begin().await {
        Ok(t) => t,
        Err(e) => return db_err(e),
    };

    let existing =
        sqlx::query("SELECT 1 FROM place_likes WHERE place_id = $1 AND user_id = $2 LIMIT 1")
            .bind(id)
            .bind(&user.id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_err);
    let exists = match existing {
        Ok(v) => v.is_some(),
        Err(r) => return r,
    };

    let liked = if exists {
        if let Err(e) = sqlx::query("DELETE FROM place_likes WHERE place_id = $1 AND user_id = $2")
            .bind(id)
            .bind(&user.id)
            .execute(&mut *tx)
            .await
        {
            return db_err(e);
        }
        false
    } else {
        if let Err(e) = sqlx::query(
            "INSERT INTO place_likes (place_id, user_id, created_at) VALUES ($1, $2, now())",
        )
        .bind(id)
        .bind(&user.id)
        .execute(&mut *tx)
        .await
        {
            return db_err(e);
        }
        true
    };

    let likes_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM place_likes WHERE place_id = $1")
            .bind(id)
            .fetch_one(&mut *tx)
            .await
            .unwrap_or(0);

    if let Err(e) = sqlx::query("UPDATE places SET likes_count = $1 WHERE id = $2")
        .bind(likes_count as i32)
        .bind(id)
        .execute(&mut *tx)
        .await
    {
        return db_err(e);
    }

    let history_id = Uuid::new_v4().to_string();
    let action = if liked { "liked" } else { "unliked" };
    if let Err(e) = sqlx::query(
        "INSERT INTO user_place_history (id, user_id, place_id, action, created_at) VALUES ($1, $2, $3, $4, now())",
    )
    .bind(&history_id)
    .bind(&user.id)
    .bind(id)
    .bind(action)
    .execute(&mut *tx)
    .await
    {
        return db_err(e);
    }

    if let Err(e) = tx.commit().await {
        return db_err(e);
    }

    attach_rl(
        api_json(
            StatusCode::OK,
            json!({
                "liked": liked,
                "likesCount": likes_count,
                "historyEntryId": history_id,
            }),
        ),
        60,
        rl,
    )
}

async fn handle_place_view(
    state: &AppState,
    params: &HashMap<String, String>,
    req: Request,
) -> Response {
    if let Err(r) = check_csrf(req.headers(), req.method(), &state.config.web_app_url) {
        return r;
    }
    let rl = match enforce_rate_limit(state, "place.view.record", req.headers(), 120, 60).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let user = match require_auth(state, req.headers()).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let id = params.get("id").map(String::as_str).unwrap_or("");
    match fetch_visible_place(state.pool(), id, Some(&user), false).await {
        Ok(Some(_)) => {}
        Ok(None) => {
            return api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Không tìm thấy địa điểm.",
            );
        }
        Err(r) => return r,
    }

    let cutoff = Utc::now() - ChronoDuration::minutes(30);
    let recent = sqlx::query(
        r#"SELECT id FROM user_place_history
           WHERE user_id = $1 AND place_id = $2 AND action = 'viewed' AND created_at >= $3
           LIMIT 1"#,
    )
    .bind(&user.id)
    .bind(id)
    .bind(cutoff)
    .fetch_optional(state.pool())
    .await
    .ok()
    .flatten();

    if recent.is_some() {
        return attach_rl(
            api_json(StatusCode::OK, json!({ "recorded": false })),
            120,
            rl,
        );
    }

    let history_id = Uuid::new_v4().to_string();
    if let Err(e) = sqlx::query(
        "INSERT INTO user_place_history (id, user_id, place_id, action, created_at) VALUES ($1, $2, $3, 'viewed', now())",
    )
    .bind(&history_id)
    .bind(&user.id)
    .bind(id)
    .execute(state.pool())
    .await
    {
        return db_err(e);
    }

    attach_rl(
        api_json(StatusCode::OK, json!({ "recorded": true })),
        120,
        rl,
    )
}

// ─── Place Reviews Handlers ───────────────────────────────────────────────────

async fn fetch_place_reviews_data(
    pool: &PgPool,
    place_id: &str,
    viewer: Option<&AuthUser>,
    _blocked: Option<()>,
    limit: i64,
    offset: i64,
) -> Result<(f64, i32, Vec<Value>), sqlx::Error> {
    let agg = sqlx::query(
        r#"SELECT COUNT(*)::int AS total_reviews,
                  COALESCE(AVG(rating), 0)::float8 AS average_rating
           FROM place_reviews
           WHERE place_id = $1 AND deleted_at IS NULL"#,
    )
    .bind(place_id)
    .fetch_one(pool)
    .await?;

    let total_reviews: i32 = agg.try_get("total_reviews").unwrap_or(0);
    let raw_avg: f64 = agg.try_get("average_rating").unwrap_or(0.0);
    let average_rating = if total_reviews > 0 && raw_avg.is_finite() {
        (raw_avg * 10.0).round() / 10.0
    } else {
        0.0
    };

    let rows = sqlx::query(
        r#"SELECT r.id, r.place_id, r.rating, r.body, r.created_at,
                  u.id AS author_id, u.username, u.display_name, u.avatar_url
           FROM place_reviews r
           INNER JOIN users u ON u.id = r.author_id
           WHERE r.place_id = $1 AND r.deleted_at IS NULL
           ORDER BY r.created_at DESC
           LIMIT $2 OFFSET $3"#,
    )
    .bind(place_id)
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await?;

    let items: Vec<Value> = rows
        .iter()
        .map(|r| {
            let author_id: String = r.try_get("author_id").unwrap_or_default();
            let username: String = r.try_get("username").unwrap_or_default();
            let display_name: String = r.try_get("display_name").unwrap_or_default();
            let created_at: DateTime<Utc> = r.try_get("created_at").unwrap_or_else(|_| Utc::now());
            let can_delete = viewer
                .is_some_and(|v| v.id == author_id || v.role == "moderator" || v.role == "admin");
            json!({
                "id": r.try_get::<String, _>("id").unwrap_or_default(),
                "placeId": r.try_get::<String, _>("place_id").unwrap_or_default(),
                "rating": r.try_get::<i32, _>("rating").unwrap_or(5),
                "body": r.try_get::<String, _>("body").unwrap_or_default(),
                "author": {
                    "id": author_id,
                    "username": username,
                    "displayName": if display_name.is_empty() { username } else { display_name },
                    "avatarUrl": r.try_get::<Option<String>, _>("avatar_url").unwrap_or(None),
                },
                "canDelete": can_delete,
                "createdAt": iso(created_at),
            })
        })
        .collect();

    Ok((average_rating, total_reviews, items))
}

async fn handle_place_reviews_list(
    state: &AppState,
    params: &HashMap<String, String>,
    req: Request,
) -> Response {
    let rl = match enforce_rate_limit(state, "place.reviews.list", req.headers(), 120, 60).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let user = authenticate_request(state, req.headers()).await;
    let id = params.get("id").map(String::as_str).unwrap_or("");
    let q = query_params(&req);
    let limit = q
        .get("limit")
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(20)
        .clamp(1, 50);
    let offset = q
        .get("offset")
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0)
        .max(0);

    match fetch_visible_place(state.pool(), id, user.as_ref(), false).await {
        Ok(Some(_)) => {}
        Ok(None) => {
            return api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Không tìm thấy địa điểm.",
            );
        }
        Err(r) => return r,
    }

    let (average_rating, total_reviews, reviews) = match fetch_place_reviews_data(
        state.pool(),
        id,
        user.as_ref(),
        None,
        limit,
        offset,
    )
    .await
    {
        Ok(v) => v,
        Err(e) => return db_err(e),
    };

    attach_rl(
        api_json(
            StatusCode::OK,
            json!({
                "placeId": id,
                "averageRating": average_rating,
                "totalReviews": total_reviews,
                "reviews": reviews,
            }),
        ),
        120,
        rl,
    )
}

async fn handle_place_reviews_create(
    state: &AppState,
    params: &HashMap<String, String>,
    req: Request,
) -> Response {
    if let Err(r) = check_csrf(req.headers(), req.method(), &state.config.web_app_url) {
        return r;
    }
    let rl = match enforce_rate_limit(state, "place.reviews.create", req.headers(), 30, 60).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let user = match require_auth(state, req.headers()).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Err(r) = require_verified(&user) {
        return r;
    }
    let id = params.get("id").map(String::as_str).unwrap_or("");
    let body = match read_json_body(req).await {
        Ok(v) => v,
        Err(r) => return r,
    };

    let rating = body["rating"].as_i64().unwrap_or(0);
    let text = body["body"].as_str().map(str::trim).unwrap_or("");
    if !(1..=5).contains(&rating) || text.is_empty() || text.chars().count() > 2000 {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Đánh giá không hợp lệ.",
        );
    }

    let place = match fetch_visible_place(state.pool(), id, Some(&user), false).await {
        Ok(Some(r)) => r,
        Ok(None) => {
            return api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Không tìm thấy địa điểm.",
            );
        }
        Err(r) => return r,
    };
    let scope: String = place.try_get("scope").unwrap_or_default();
    if scope != "system" && scope != "public" {
        return api_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Chỉ có thể viết đánh giá cho địa điểm hệ thống hoặc địa điểm công khai.",
        );
    }

    let review_id = Uuid::new_v4().to_string();
    let row = match sqlx::query(
        r#"INSERT INTO place_reviews (id, place_id, author_id, rating, body, deleted_at, created_at, updated_at)
           VALUES ($1, $2, $3, $4, $5, NULL, now(), now())
           ON CONFLICT (place_id, author_id) DO UPDATE SET
             rating = EXCLUDED.rating,
             body = EXCLUDED.body,
             deleted_at = NULL,
             updated_at = now()
           RETURNING id, place_id, rating, body, created_at"#,
    )
    .bind(&review_id)
    .bind(id)
    .bind(&user.id)
    .bind(rating as i32)
    .bind(text)
    .fetch_one(state.pool())
    .await
    {
        Ok(r) => r,
        Err(e) => return db_err(e),
    };

    let (average_rating, total_reviews, _) =
        match fetch_place_reviews_data(state.pool(), id, Some(&user), None, 1, 0).await {
            Ok(v) => v,
            Err(e) => return db_err(e),
        };
    let created_at: DateTime<Utc> = row.try_get("created_at").unwrap_or_else(|_| Utc::now());

    attach_rl(
        api_json(
            StatusCode::CREATED,
            json!({
                "review": {
                    "id": row.try_get::<String, _>("id").unwrap_or_default(),
                    "placeId": row.try_get::<String, _>("place_id").unwrap_or_default(),
                    "rating": row.try_get::<i32, _>("rating").unwrap_or(5),
                    "body": row.try_get::<String, _>("body").unwrap_or_default(),
                    "createdAt": iso(created_at),
                },
                "averageRating": average_rating,
                "totalReviews": total_reviews,
            }),
        ),
        30,
        rl,
    )
}

async fn handle_place_review_update(
    state: &AppState,
    params: &HashMap<String, String>,
    req: Request,
) -> Response {
    if let Err(r) = check_csrf(req.headers(), req.method(), &state.config.web_app_url) {
        return r;
    }
    let rl = match enforce_rate_limit(state, "place.reviews.update", req.headers(), 30, 60).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let user = match require_auth(state, req.headers()).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Err(r) = require_verified(&user) {
        return r;
    }
    let place_id = params.get("id").map(String::as_str).unwrap_or("");
    let review_id = params.get("reviewId").map(String::as_str).unwrap_or("");
    let body = match read_json_body(req).await {
        Ok(v) => v,
        Err(r) => return r,
    };

    let existing = match sqlx::query(
        "SELECT id, author_id, rating, body FROM place_reviews WHERE id = $1 AND place_id = $2 AND deleted_at IS NULL LIMIT 1",
    )
    .bind(review_id)
    .bind(place_id)
    .fetch_optional(state.pool())
    .await
    {
        Ok(r) => r,
        Err(e) => return db_err(e),
    };
    let Some(existing) = existing else {
        return api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Không tìm thấy đánh giá.",
        );
    };
    let author_id: String = existing.try_get("author_id").unwrap_or_default();
    if author_id != user.id {
        return api_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Bạn chỉ có thể sửa đánh giá do chính mình viết.",
        );
    }

    let rating = body["rating"]
        .as_i64()
        .unwrap_or_else(|| existing.try_get::<i32, _>("rating").unwrap_or(5) as i64);
    let text = body["body"]
        .as_str()
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| existing.try_get::<String, _>("body").unwrap_or_default());
    if !(1..=5).contains(&rating) || text.is_empty() {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Đánh giá không hợp lệ.",
        );
    }

    let updated = match sqlx::query(
        "UPDATE place_reviews SET rating = $1, body = $2, updated_at = now() WHERE id = $3 RETURNING id, place_id, rating, body, created_at",
    )
    .bind(rating as i32)
    .bind(&text)
    .bind(review_id)
    .fetch_one(state.pool())
    .await
    {
        Ok(r) => r,
        Err(e) => return db_err(e),
    };
    let created_at: DateTime<Utc> = updated.try_get("created_at").unwrap_or_else(|_| Utc::now());

    attach_rl(
        api_json(
            StatusCode::OK,
            json!({
                "review": {
                    "id": updated.try_get::<String, _>("id").unwrap_or_default(),
                    "placeId": updated.try_get::<String, _>("place_id").unwrap_or_default(),
                    "rating": updated.try_get::<i32, _>("rating").unwrap_or(5),
                    "body": updated.try_get::<String, _>("body").unwrap_or_default(),
                    "createdAt": iso(created_at),
                }
            }),
        ),
        30,
        rl,
    )
}

async fn handle_place_review_delete(
    state: &AppState,
    params: &HashMap<String, String>,
    req: Request,
) -> Response {
    if let Err(r) = check_csrf(req.headers(), req.method(), &state.config.web_app_url) {
        return r;
    }
    let rl = match enforce_rate_limit(state, "place.reviews.delete", req.headers(), 30, 60).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let user = match require_auth(state, req.headers()).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Err(r) = require_verified(&user) {
        return r;
    }
    let place_id = params.get("id").map(String::as_str).unwrap_or("");
    let review_id = params.get("reviewId").map(String::as_str).unwrap_or("");

    let existing = match sqlx::query(
        "SELECT id, author_id FROM place_reviews WHERE id = $1 AND place_id = $2 AND deleted_at IS NULL LIMIT 1",
    )
    .bind(review_id)
    .bind(place_id)
    .fetch_optional(state.pool())
    .await
    {
        Ok(r) => r,
        Err(e) => return db_err(e),
    };
    let Some(existing) = existing else {
        return api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Không tìm thấy đánh giá.",
        );
    };
    let author_id: String = existing.try_get("author_id").unwrap_or_default();
    if author_id != user.id && user.role != "moderator" && user.role != "admin" {
        return api_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Bạn chỉ có thể xóa đánh giá do chính mình viết.",
        );
    }

    if let Err(e) =
        sqlx::query("UPDATE place_reviews SET deleted_at = now(), updated_at = now() WHERE id = $1")
            .bind(review_id)
            .execute(state.pool())
            .await
    {
        return db_err(e);
    }

    attach_rl(api_json(StatusCode::OK, json!({ "deleted": true })), 30, rl)
}

// ─── Moderation & Publish ─────────────────────────────────────────────────────

fn transition_status(current: &str, event: &str) -> Option<&'static str> {
    match (current, event) {
        ("draft", "submit") => Some("pending_review"),
        ("pending_review", "approve") => Some("approved"),
        ("pending_review", "approve_and_publish") => Some("published"),
        ("pending_review", "reject") => Some("rejected"),
        ("approved", "publish") => Some("published"),
        ("rejected", "revise") => Some("draft"),
        ("published", "unpublish") => Some("archived"),
        _ => None,
    }
}

async fn perform_content_transition(
    pool: &PgPool,
    user: &AuthUser,
    place_id: &str,
    event: &str,
    expected_version: Option<i32>,
    note: Option<&str>,
) -> Result<Value, Response> {
    let existing = sqlx::query(
        "SELECT place_id, status, version, author_id FROM place_content WHERE place_id = $1 LIMIT 1",
    )
    .bind(place_id)
    .fetch_optional(pool)
    .await
    .map_err(db_err)?;

    let Some(existing) = existing else {
        return Err(api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Không tìm thấy nội dung địa điểm.",
        ));
    };

    let current_status: String = existing.try_get("status").unwrap_or_default();
    let current_version: i32 = existing.try_get("version").unwrap_or(1);
    let author_id: Option<String> = existing.try_get("author_id").unwrap_or(None);

    let Some(next_status) = transition_status(&current_status, event) else {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Chuyển đổi trạng thái kiểm duyệt không hợp lệ.",
        ));
    };

    if let Some(ev) = expected_version
        && ev != current_version
    {
        return Err(api_error(
            StatusCode::CONFLICT,
            "CONFLICT",
            "Xung đột phiên bản nội dung. Vui lòng tải lại.",
        ));
    }

    let is_mod_or_admin = user.role == "moderator" || user.role == "admin";
    let is_author = author_id.as_deref() == Some(user.id.as_str());
    match event {
        "submit" | "revise" => {
            if !is_mod_or_admin && !is_author {
                return Err(api_error(
                    StatusCode::FORBIDDEN,
                    "FORBIDDEN",
                    "Bạn không có quyền thực hiện thao tác này.",
                ));
            }
        }
        "approve" | "approve_and_publish" | "reject" | "publish" | "unpublish" => {
            if !is_mod_or_admin {
                return Err(api_error(
                    StatusCode::FORBIDDEN,
                    "FORBIDDEN",
                    "Bạn không có quyền kiểm duyệt nội dung này.",
                ));
            }
            if is_author && matches!(event, "approve" | "approve_and_publish" | "publish") {
                return Err(api_error(
                    StatusCode::FORBIDDEN,
                    "FORBIDDEN",
                    "Tác giả không thể tự duyệt nội dung của chính mình.",
                ));
            }
        }
        _ => {}
    }

    let updated = if next_status == "published" {
        sqlx::query(
            r#"UPDATE place_content
               SET status = 'published',
                   version = version + 1,
                   published_body_mdx = body_mdx,
                   published_summary = summary,
                   published_version = version + 1,
                   reviewed_by = $1,
                   reviewed_at = now(),
                   review_note = COALESCE($2, review_note),
                   published_at = now(),
                   updated_at = now()
               WHERE place_id = $3 AND version = $4
               RETURNING place_id, status, version, body_mdx, summary, hero_image_url, run_id, author_id, reviewed_by, review_note, published_at, created_at, updated_at"#,
        )
        .bind(&user.id)
        .bind(note)
        .bind(place_id)
        .bind(current_version)
        .fetch_optional(pool)
        .await
        .map_err(db_err)?
    } else {
        sqlx::query(
            r#"UPDATE place_content
               SET status = $1,
                   version = version + 1,
                   reviewed_by = $2,
                   reviewed_at = now(),
                   review_note = COALESCE($3, review_note),
                   updated_at = now()
               WHERE place_id = $4 AND version = $5
               RETURNING place_id, status, version, body_mdx, summary, hero_image_url, run_id, author_id, reviewed_by, review_note, published_at, created_at, updated_at"#,
        )
        .bind(next_status)
        .bind(&user.id)
        .bind(note)
        .bind(place_id)
        .bind(current_version)
        .fetch_optional(pool)
        .await
        .map_err(db_err)?
    };

    let Some(row) = updated else {
        return Err(api_error(
            StatusCode::CONFLICT,
            "CONFLICT",
            "Xung đột phiên bản nội dung.",
        ));
    };
    Ok(place_content_row_to_json(&row))
}

async fn handle_place_moderation(
    state: &AppState,
    params: &HashMap<String, String>,
    req: Request,
) -> Response {
    if let Err(r) = check_csrf(req.headers(), req.method(), &state.config.web_app_url) {
        return r;
    }
    let rl = match enforce_rate_limit(
        state,
        "place_content.moderation.transition",
        req.headers(),
        60,
        60,
    )
    .await
    {
        Ok(v) => v,
        Err(r) => return r,
    };
    let user = match require_auth(state, req.headers()).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Err(r) = require_verified(&user) {
        return r;
    }
    let id = params.get("id").map(String::as_str).unwrap_or("");
    let body = match read_json_body(req).await {
        Ok(v) => v,
        Err(r) => return r,
    };

    let event = body["event"].as_str().unwrap_or("");
    if event == "submit" && body["acceptedPostingPolicy"].as_bool() != Some(true) {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Bạn cần xác nhận tuân thủ Quy tắc đăng bài trước khi gửi duyệt.",
        );
    }
    let version = body["version"].as_i64().map(|v| v as i32);
    let note = body["note"].as_str();

    let content =
        match perform_content_transition(state.pool(), &user, id, event, version, note).await {
            Ok(c) => c,
            Err(r) => return r,
        };
    attach_rl(
        api_json(StatusCode::OK, json!({ "content": content })),
        60,
        rl,
    )
}

async fn handle_place_publish(
    state: &AppState,
    params: &HashMap<String, String>,
    req: Request,
) -> Response {
    if let Err(r) = check_csrf(req.headers(), req.method(), &state.config.web_app_url) {
        return r;
    }
    let rl = match enforce_rate_limit(state, "place.publish", req.headers(), 60, 60).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let user = match require_auth(state, req.headers()).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Err(r) = require_roles(&user, &["moderator", "admin"]) {
        return r;
    }
    if let Err(r) = require_verified(&user) {
        return r;
    }
    let id = params.get("id").map(String::as_str).unwrap_or("");
    let body = match read_json_body(req).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let version = body["version"].as_i64().map(|v| v as i32);

    let content =
        match perform_content_transition(state.pool(), &user, id, "publish", version, None).await {
            Ok(c) => c,
            Err(r) => return r,
        };
    attach_rl(
        api_json(
            StatusCode::OK,
            json!({ "content": content, "message": "Xuất bản nội dung thành công." }),
        ),
        60,
        rl,
    )
}

// ─── Recommendations ──────────────────────────────────────────────────────────

fn haversine_m(lat1: f64, lng1: f64, lat2: f64, lng2: f64) -> f64 {
    let d_lat = (lat2 - lat1).to_radians();
    let d_lng = (lng2 - lng1).to_radians();
    let r_lat1 = lat1.to_radians();
    let r_lat2 = lat2.to_radians();
    let a = (d_lat / 2.0).sin().powi(2) + r_lat1.cos() * r_lat2.cos() * (d_lng / 2.0).sin().powi(2);
    let clamped = a.clamp(0.0, 1.0);
    let c = 2.0 * clamped.sqrt().atan2((1.0 - clamped).sqrt());
    EARTH_RADIUS_METERS * c
}

async fn compute_nearby_places(
    pool: &PgPool,
    origin_lat: f64,
    origin_lng: f64,
    exclude_id: &str,
    radius_km: f64,
    limit: usize,
) -> Vec<Value> {
    let radius_km = radius_km.clamp(0.5, 50.0);
    let limit = limit.clamp(1, 20);
    let lat_delta = radius_km / 111.0;
    let cos_lat = origin_lat.to_radians().cos().max(0.2);
    let lng_delta = radius_km / (111.0 * cos_lat);

    let rows = sqlx::query(
        r#"SELECT id, region_id, owner_id, scope, name, area, category, description, map_query,
                  price_range, best_time, duration_min, tags, hot, note, lat, lng, forked_from,
                  likes_count, created_at, updated_at
           FROM places
           WHERE scope IN ('system', 'public') AND is_active = true
             AND lat IS NOT NULL AND lng IS NOT NULL
             AND lat BETWEEN $1 AND $2 AND lng BETWEEN $3 AND $4"#,
    )
    .bind(origin_lat - lat_delta)
    .bind(origin_lat + lat_delta)
    .bind(origin_lng - lng_delta)
    .bind(origin_lng + lng_delta)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let mut items: Vec<(f64, i32, String, String, Value)> = Vec::new();
    for r in rows {
        let cid: String = r.try_get("id").unwrap_or_default();
        if cid == exclude_id {
            continue;
        }
        let (Some(clat), Some(clng)) = (
            r.try_get::<Option<f64>, _>("lat").unwrap_or(None),
            r.try_get::<Option<f64>, _>("lng").unwrap_or(None),
        ) else {
            continue;
        };
        let dist_m = haversine_m(origin_lat, origin_lng, clat, clng);
        let dist_km = ((dist_m / 1000.0) * 100.0).round() / 100.0;
        if dist_km <= radius_km {
            let likes: i32 = r.try_get("likes_count").unwrap_or(0);
            let cname: String = r.try_get("name").unwrap_or_default();
            items.push((
                dist_km,
                likes,
                cname,
                cid,
                json!({
                    "place": place_row_to_json(&r, None),
                    "distanceKm": dist_km,
                }),
            ));
        }
    }

    items.sort_by(|a, b| {
        a.0.partial_cmp(&b.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| a.2.cmp(&b.2))
            .then_with(|| a.3.cmp(&b.3))
    });
    items.into_iter().take(limit).map(|x| x.4).collect()
}

async fn compute_similar_places_v1(
    pool: &PgPool,
    target_row: &sqlx::postgres::PgRow,
    limit: usize,
) -> Vec<Value> {
    let limit = limit.clamp(1, 20);
    let target_id: String = target_row.try_get("id").unwrap_or_default();
    let target_cat: String = target_row.try_get("category").unwrap_or_default();
    let target_reg: String = target_row.try_get("region_id").unwrap_or_default();
    let target_tags: HashSet<String> = target_row
        .try_get::<Value, _>("tags")
        .ok()
        .and_then(|v| v.as_array().cloned())
        .map(|arr| {
            arr.into_iter()
                .filter_map(|v| v.as_str().map(|s| s.to_lowercase()))
                .collect()
        })
        .unwrap_or_default();

    let rows = sqlx::query(
        r#"SELECT id, region_id, owner_id, scope, name, area, category, description, map_query,
                  price_range, best_time, duration_min, tags, hot, note, lat, lng, forked_from,
                  likes_count, created_at, updated_at
           FROM places
           WHERE id <> $1 AND scope IN ('system', 'public') AND is_active = true"#,
    )
    .bind(&target_id)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let mut scored: Vec<(f64, String, String, Value)> = Vec::new();
    for r in rows {
        let cid: String = r.try_get("id").unwrap_or_default();
        let cname: String = r.try_get("name").unwrap_or_default();
        let ccat: String = r.try_get("category").unwrap_or_default();
        let creg: String = r.try_get("region_id").unwrap_or_default();
        let ctags: HashSet<String> = r
            .try_get::<Value, _>("tags")
            .ok()
            .and_then(|v| v.as_array().cloned())
            .map(|arr| {
                arr.into_iter()
                    .filter_map(|v| v.as_str().map(|s| s.to_lowercase()))
                    .collect()
            })
            .unwrap_or_default();

        let mut score = 0.0;
        let mut reasons: Vec<&str> = Vec::new();
        if !target_tags.is_empty() && !ctags.is_empty() {
            let inter = target_tags.intersection(&ctags).count() as f64;
            let union = target_tags.union(&ctags).count() as f64;
            if union > 0.0 && inter > 0.0 {
                score += (inter / union) * 0.5;
                reasons.push("Thẻ tương đồng");
            }
        }
        if ccat == target_cat {
            score += 0.3;
            reasons.push("Cùng danh mục");
        }
        if creg == target_reg {
            score += 0.2;
            reasons.push("Cùng khu vực");
        }
        let rounded_score = (score * 1000.0).round() / 1000.0;
        scored.push((
            rounded_score,
            cname,
            cid,
            json!({
                "place": place_row_to_json(&r, None),
                "score": rounded_score,
                "algorithm": "v1_rule",
                "reasons": reasons,
            }),
        ));
    }

    scored.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
    });
    scored.into_iter().take(limit).map(|x| x.3).collect()
}

async fn handle_place_recommendations(
    state: &AppState,
    params: &HashMap<String, String>,
    req: Request,
) -> Response {
    let rl = match enforce_rate_limit(state, "place.recommendations", req.headers(), 300, 60).await
    {
        Ok(v) => v,
        Err(r) => return r,
    };
    let user = authenticate_request(state, req.headers()).await;
    let id = params.get("id").map(String::as_str).unwrap_or("");
    let q = query_params(&req);

    let radius_km = q
        .get("radiusKm")
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(10.0)
        .clamp(0.5, 50.0);
    let limit = q
        .get("limit")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(10)
        .clamp(1, 20);
    let algo = q.get("algo").map(String::as_str).unwrap_or("v1");

    let place_row = match fetch_visible_place(state.pool(), id, user.as_ref(), true).await {
        Ok(Some(r)) => r,
        Ok(None) => {
            return attach_rl(
                api_error(
                    StatusCode::NOT_FOUND,
                    "NOT_FOUND",
                    "Không tìm thấy địa điểm.",
                ),
                300,
                rl,
            );
        }
        Err(r) => return r,
    };

    let lat: Option<f64> = place_row.try_get("lat").unwrap_or(None);
    let lng: Option<f64> = place_row.try_get("lng").unwrap_or(None);
    let nearby = if let (Some(la), Some(ln)) = (lat, lng) {
        compute_nearby_places(state.pool(), la, ln, id, radius_km, limit).await
    } else {
        Vec::new()
    };

    let similar = if algo == "v2" {
        let rows = sqlx::query(
            r#"SELECT ps.score, ps.algorithm, p.id, p.region_id, p.owner_id, p.scope, p.name, p.area,
                      p.category, p.description, p.map_query, p.price_range, p.best_time, p.duration_min,
                      p.tags, p.hot, p.note, p.lat, p.lng, p.forked_from, p.likes_count, p.created_at, p.updated_at
               FROM place_similar ps
               INNER JOIN places p ON p.id = ps.similar_place_id
               WHERE ps.place_id = $1 AND p.is_active = true AND p.scope IN ('system', 'public')
               ORDER BY ps.score DESC, p.name ASC
               LIMIT $2"#,
        )
        .bind(id)
        .bind(limit as i64)
        .fetch_all(state.pool())
        .await
        .unwrap_or_default();

        if rows.is_empty() {
            compute_similar_places_v1(state.pool(), &place_row, limit).await
        } else {
            rows.iter()
                .map(|r| {
                    json!({
                        "place": place_row_to_json(r, None),
                        "score": r.try_get::<f64, _>("score").unwrap_or(0.0),
                        "algorithm": r.try_get::<String, _>("algorithm").unwrap_or_else(|_| "v2_embedding".to_string()),
                        "reasons": ["Gợi ý theo ngữ nghĩa"],
                    })
                })
                .collect()
        }
    } else {
        compute_similar_places_v1(state.pool(), &place_row, limit).await
    };

    attach_rl(
        api_json(
            StatusCode::OK,
            json!({ "ok": true, "nearby": nearby, "similar": similar }),
        ),
        120,
        rl,
    )
}

// ─── Content Pipeline (Run / Diff / Approve) ──────────────────────────────────

async fn handle_place_pipeline_run(
    state: &AppState,
    params: &HashMap<String, String>,
    req: Request,
) -> Response {
    if let Err(r) = check_csrf(req.headers(), req.method(), &state.config.web_app_url) {
        return r;
    }
    let rl = match enforce_rate_limit(state, "place.pipeline.run", req.headers(), 20, 60).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let user = match require_auth(state, req.headers()).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Err(r) = require_roles(&user, &["moderator", "admin"]) {
        return r;
    }
    if let Err(r) = require_verified(&user) {
        return r;
    }
    let id = params.get("id").map(String::as_str).unwrap_or("");
    let body = match read_optional_json_body(req).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let max_rounds = body["maxRounds"].as_i64().unwrap_or(2).clamp(1, 5) as i32;

    let result = match crate::services::pipeline::execute_place_pipeline_run(
        state.pool(),
        id,
        max_rounds,
    )
    .await
    {
        Ok(r) => r,
        Err(crate::services::pipeline::PipelineError::PlaceNotFound) => {
            return api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Không tìm thấy địa điểm.",
            );
        }
        Err(crate::services::pipeline::PipelineError::Database(e)) => return db_err(e),
    };

    attach_rl(
        api_json(
            StatusCode::OK,
            json!({
                "ok": true,
                "run": {
                    "id": result.run_id,
                    "placeId": result.place_id,
                    "status": result.status,
                    "currentStep": result.current_step,
                    "steps": result.steps,
                    "provider": result.draft.provider,
                    "fallbackReason": result.draft.fallback_reason,
                    "tokensUsed": result.tokens_used,
                    "costUsd": result.cost_usd,
                    "maxRounds": result.max_rounds,
                    "roundCount": result.round_count,
                }
            }),
        ),
        20,
        rl,
    )
}

async fn handle_place_pipeline_diff(
    state: &AppState,
    params: &HashMap<String, String>,
    req: Request,
) -> Response {
    let rl = match enforce_rate_limit(state, "place.pipeline.diff", req.headers(), 60, 60).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let user = match require_auth(state, req.headers()).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Err(r) = require_roles(&user, &["moderator", "admin"]) {
        return r;
    }
    let id = params.get("id").map(String::as_str).unwrap_or("");
    let query = query_params(&req);
    let requested_run_id = query
        .get("runId")
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let content_row = match sqlx::query(
        r#"SELECT place_id, status, version, body_mdx, summary, hero_image_url, run_id,
                  published_body_mdx, published_summary, published_version, published_at, updated_at
           FROM place_content
           WHERE place_id = $1
           LIMIT 1"#,
    )
    .bind(id)
    .fetch_optional(state.pool())
    .await
    {
        Ok(r) => r,
        Err(e) => return db_err(e),
    };

    let run_row = if let Some(run_id) = requested_run_id {
        sqlx::query(
            r#"SELECT id, steps_json, updated_at
               FROM content_runs
               WHERE id = $1 AND place_id = $2
               LIMIT 1"#,
        )
        .bind(run_id)
        .bind(id)
        .fetch_optional(state.pool())
        .await
    } else {
        sqlx::query(
            r#"SELECT id, steps_json, updated_at
               FROM content_runs
               WHERE place_id = $1 AND status = 'completed' AND (steps_json ? 'draft')
               ORDER BY created_at DESC
               LIMIT 1"#,
        )
        .bind(id)
        .fetch_optional(state.pool())
        .await
    };

    let run_row = match run_row {
        Ok(r) => r,
        Err(e) => return db_err(e),
    };

    let staged = run_row.as_ref().and_then(|r| {
        let run_id: String = r.try_get("id").unwrap_or_default();
        let steps_json: Value = r.try_get("steps_json").unwrap_or(Value::Null);
        let run_updated_at: DateTime<Utc> = r.try_get("updated_at").unwrap_or_else(|_| Utc::now());
        let (_steps, draft) = crate::services::pipeline::extract_steps_and_draft(&steps_json);
        draft.map(|d| (run_id, run_updated_at, d))
    });

    if content_row.is_none() && staged.is_none() {
        return api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Không tìm thấy nội dung địa điểm.",
        );
    }

    let (
        content_status,
        content_version,
        content_body_mdx,
        content_summary,
        hero,
        content_run_id,
        published_body_mdx,
        published_summary,
        published_version,
        published_at,
        content_updated_at,
    ) = if let Some(ref row) = content_row {
        (
            row.try_get::<String, _>("status").unwrap_or_default(),
            row.try_get::<i32, _>("version").unwrap_or(1),
            row.try_get::<String, _>("body_mdx").unwrap_or_default(),
            row.try_get::<Option<String>, _>("summary").unwrap_or(None),
            row.try_get::<Option<String>, _>("hero_image_url").unwrap_or(None),
            row.try_get::<Option<String>, _>("run_id").unwrap_or(None),
            row.try_get::<Option<String>, _>("published_body_mdx")
                .unwrap_or(None),
            row.try_get::<Option<String>, _>("published_summary")
                .unwrap_or(None),
            row.try_get::<Option<i32>, _>("published_version")
                .unwrap_or(None),
            row.try_get::<Option<DateTime<Utc>>, _>("published_at")
                .unwrap_or(None),
            row.try_get::<DateTime<Utc>, _>("updated_at")
                .unwrap_or_else(|_| Utc::now()),
        )
    } else {
        (
            "draft".to_string(),
            0,
            String::new(),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            Utc::now(),
        )
    };

    let baseline_text = if let Some(ref pub_body) = published_body_mdx {
        pub_body.as_str()
    } else if content_status == "published" {
        content_body_mdx.as_str()
    } else {
        ""
    };

    let has_published = published_body_mdx.is_some() || content_status == "published";
    let current_published = if has_published {
        json!({
            "version": published_version.unwrap_or(content_version),
            "publishedAt": opt_iso(published_at),
            "bodyMdx": baseline_text,
            "summary": published_summary.or_else(|| content_summary.clone()),
            "heroImageUrl": hero,
        })
    } else {
        Value::Null
    };

    let (candidate_text, draft_json) = if let Some((staged_run_id, staged_updated_at, staged_draft)) = staged {
        let draft_body = staged_draft.body_mdx.clone();
        let draft_obj = json!({
            "version": content_version,
            "status": "staged",
            "bodyMdx": staged_draft.body_mdx,
            "summary": staged_draft.summary,
            "heroImageUrl": hero,
            "runId": staged_run_id,
            "provider": staged_draft.provider,
            "searchGapTerms": staged_draft.search_gap_terms,
            "updatedAt": iso(staged_updated_at),
        });
        (draft_body, draft_obj)
    } else {
        let candidate = if content_status != "published" {
            content_body_mdx.clone()
        } else {
            String::new()
        };
        let draft_obj = json!({
            "version": content_version,
            "status": content_status,
            "bodyMdx": candidate,
            "summary": content_summary,
            "heroImageUrl": hero,
            "runId": content_run_id,
            "provider": Value::Null,
            "searchGapTerms": [],
            "updatedAt": iso(content_updated_at),
        });
        (candidate, draft_obj)
    };

    let diff_lines = crate::services::pipeline::compute_line_diff(baseline_text, &candidate_text);

    attach_rl(
        api_json(
            StatusCode::OK,
            json!({
                "ok": true,
                "placeId": id,
                "currentPublished": current_published,
                "draft": draft_json,
                "diffLines": diff_lines,
            }),
        ),
        60,
        rl,
    )
}

async fn handle_place_pipeline_approve(
    state: &AppState,
    params: &HashMap<String, String>,
    req: Request,
) -> Response {
    if let Err(r) = check_csrf(req.headers(), req.method(), &state.config.web_app_url) {
        return r;
    }
    let rl = match enforce_rate_limit(state, "place.pipeline.approve", req.headers(), 30, 60).await
    {
        Ok(v) => v,
        Err(r) => return r,
    };
    let user = match require_auth(state, req.headers()).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    if let Err(r) = require_roles(&user, &["moderator", "admin"]) {
        return r;
    }
    if let Err(r) = require_verified(&user) {
        return r;
    }
    let id = params.get("id").map(String::as_str).unwrap_or("");
    let body = match read_optional_json_body(req).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let requested_run_id = body["runId"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let expected_version = body["version"].as_i64().map(|v| v as i32);
    let comment = body["comment"].as_str();

    let mut tx = match state.pool().begin().await {
        Ok(t) => t,
        Err(e) => return db_err(e),
    };

    let existing = match sqlx::query(
        r#"SELECT place_id, status, version, author_id
           FROM place_content
           WHERE place_id = $1
           FOR UPDATE"#,
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(r) => r,
        Err(e) => return db_err(e),
    };

    if let Some(ref row) = existing {
        let current_version: i32 = row.try_get("version").unwrap_or(1);
        let author_id: Option<String> = row.try_get("author_id").unwrap_or(None);

        if author_id.as_deref() == Some(user.id.as_str()) {
            return api_error(
                StatusCode::FORBIDDEN,
                "FORBIDDEN",
                "Tác giả không thể tự duyệt nội dung của chính mình.",
            );
        }
        if let Some(ev) = expected_version
            && ev != current_version
        {
            return api_error(
                StatusCode::CONFLICT,
                "CONFLICT",
                "Xung đột phiên bản nội dung. Vui lòng tải lại.",
            );
        }
    }

    let run_row = if let Some(run_id) = requested_run_id {
        sqlx::query(
            r#"SELECT id, steps_json
               FROM content_runs
               WHERE id = $1 AND place_id = $2 AND status = 'completed'
               LIMIT 1"#,
        )
        .bind(run_id)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
    } else {
        sqlx::query(
            r#"SELECT id, steps_json
               FROM content_runs
               WHERE place_id = $1 AND status = 'completed' AND (steps_json ? 'draft')
               ORDER BY created_at DESC
               LIMIT 1"#,
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
    };

    let run_row = match run_row {
        Ok(r) => r,
        Err(e) => return db_err(e),
    };

    let staged = run_row.and_then(|r| {
        let run_id: String = r.try_get("id").unwrap_or_default();
        let steps_json: Value = r.try_get("steps_json").unwrap_or(Value::Null);
        let (_steps, draft) = crate::services::pipeline::extract_steps_and_draft(&steps_json);
        draft.map(|d| (run_id, d))
    });

    let updated_row = if let Some((staged_run_id, staged_draft)) = staged {
        match sqlx::query(
            r#"INSERT INTO place_content (
                   place_id, status, version, body_mdx, summary,
                   published_body_mdx, published_summary, published_version,
                   run_id, reviewed_by, reviewed_at, review_note, published_at,
                   created_at, updated_at
               )
               VALUES ($1, 'published', 1, $2, $3, $2, $3, 1, $4, $5, now(), $6, now(), now(), now())
               ON CONFLICT (place_id) DO UPDATE SET
                   status = 'published',
                   version = place_content.version + 1,
                   body_mdx = EXCLUDED.body_mdx,
                   summary = EXCLUDED.summary,
                   published_body_mdx = EXCLUDED.body_mdx,
                   published_summary = EXCLUDED.summary,
                   published_version = place_content.version + 1,
                   run_id = EXCLUDED.run_id,
                   reviewed_by = EXCLUDED.reviewed_by,
                   reviewed_at = now(),
                   review_note = COALESCE(EXCLUDED.review_note, place_content.review_note),
                   published_at = now(),
                   updated_at = now()
               RETURNING place_id, status, version, body_mdx, summary, hero_image_url, run_id, author_id, reviewed_by, review_note, published_at, created_at, updated_at"#,
        )
        .bind(id)
        .bind(&staged_draft.body_mdx)
        .bind(&staged_draft.summary)
        .bind(&staged_run_id)
        .bind(&user.id)
        .bind(comment)
        .fetch_one(&mut *tx)
        .await
        {
            Ok(r) => r,
            Err(e) => return db_err(e),
        }
    } else if let Some(ref row) = existing {
        let current_status: String = row.try_get("status").unwrap_or_default();
        let current_version: i32 = row.try_get("version").unwrap_or(1);
        if current_status != "approved" && current_status != "pending_review" {
            return api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Không có bản nháp pipeline hoặc nội dung đang chờ duyệt để xuất bản.",
            );
        }
        match sqlx::query(
            r#"UPDATE place_content
               SET status = 'published',
                   version = version + 1,
                   published_body_mdx = body_mdx,
                   published_summary = summary,
                   published_version = version + 1,
                   reviewed_by = $1,
                   reviewed_at = now(),
                   review_note = COALESCE($2, review_note),
                   published_at = now(),
                   updated_at = now()
               WHERE place_id = $3 AND version = $4
               RETURNING place_id, status, version, body_mdx, summary, hero_image_url, run_id, author_id, reviewed_by, review_note, published_at, created_at, updated_at"#,
        )
        .bind(&user.id)
        .bind(comment)
        .bind(id)
        .bind(current_version)
        .fetch_one(&mut *tx)
        .await
        {
            Ok(r) => r,
            Err(e) => return db_err(e),
        }
    } else {
        return api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Không tìm thấy nội dung hoặc bản nháp pipeline cho địa điểm này.",
        );
    };

    if let Err(e) = tx.commit().await {
        return db_err(e);
    }

    let content = place_content_row_to_json(&updated_row);
    let new_version = content["version"].as_i64().unwrap_or(1);
    attach_rl(
        api_json(
            StatusCode::OK,
            json!({
                "ok": true,
                "success": true,
                "version": new_version,
                "content": content,
            }),
        ),
        30,
        rl,
    )
}

// ─── Routes Calculation (Haversine / OSRM / ORS) ──────────────────────────────

fn round_coord(val: f64, decimals: i32) -> f64 {
    let factor = 10f64.powi(decimals);
    (val * factor).round() / factor
}

fn encode_signed_number(num: i64, out: &mut String) {
    let mut sgn_num = num << 1;
    if num < 0 {
        sgn_num = !sgn_num;
    }
    while sgn_num >= 0x20 {
        let ch = ((0x20 | (sgn_num & 0x1f)) + 63) as u8 as char;
        out.push(ch);
        sgn_num >>= 5;
    }
    out.push(((sgn_num + 63) as u8) as char);
}

fn encode_polyline(points: &[(f64, f64)]) -> String {
    let factor = 100_000.0;
    let mut out = String::new();
    let mut prev_lat = 0i64;
    let mut prev_lng = 0i64;
    for &(lat, lng) in points {
        let ilat = (lat * factor).round() as i64;
        let ilng = (lng * factor).round() as i64;
        encode_signed_number(ilat - prev_lat, &mut out);
        encode_signed_number(ilng - prev_lng, &mut out);
        prev_lat = ilat;
        prev_lng = ilng;
    }
    out
}

fn build_fallback_leg(from: (f64, f64), to: (f64, f64), profile: &str) -> (i64, i64, String) {
    let dist_m = haversine_m(from.0, from.1, to.0, to.1).round() as i64;
    let speed_mps = if profile == "walking" { 1.25 } else { 8.33 };
    let dur_s = ((dist_m as f64) / speed_mps).round().max(60.0) as i64;
    let geom = encode_polyline(&[from, to]);
    (dist_m, dur_s, geom)
}

async fn fetch_osrm_leg(
    client: &tt_auth::reqwest::Client,
    from: (f64, f64),
    to: (f64, f64),
    profile: &str,
) -> Option<(i64, i64, String, &'static str)> {
    let base = std::env::var("OSRM_BASE_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "https://router.project-osrm.org".to_string());
    let base = base.trim_end_matches('/');
    let osrm_prof = if profile == "walking" { "foot" } else { "car" };
    let url = format!(
        "{base}/route/v1/{osrm_prof}/{},{};{},{}?overview=full&geometries=polyline",
        from.1, from.0, to.1, to.0
    );
    let res = client
        .get(&url)
        .header("Accept", "application/json")
        .header("User-Agent", "TripTracker/1.0")
        .send()
        .await
        .ok()?;
    if !res.status().is_success() {
        return None;
    }
    let data: Value = res.json().await.ok()?;
    if data["code"].as_str() != Some("Ok") {
        return None;
    }
    let route = data["routes"].as_array()?.first()?;
    let dist = route["distance"].as_f64()?.round() as i64;
    let dur = route["duration"].as_f64()?.round() as i64;
    let geom = route["geometry"].as_str()?.to_string();
    Some((dist, dur, geom, "osrm"))
}

async fn handle_routes_calculate(state: &AppState, req: Request) -> Response {
    let rl = match enforce_rate_limit(state, "routes", req.headers(), 600, 60).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if let Err(r) = check_csrf(req.headers(), req.method(), &state.config.web_app_url) {
        return attach_rl(r, 600, rl);
    }
    let _user = match require_auth(state, req.headers()).await {
        Ok(u) => u,
        Err(r) => return attach_rl(r, 600, rl),
    };

    let body = match read_json_body(req).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let profile = match body["profile"].as_str() {
        Some("driving") => "driving",
        Some("walking") => "walking",
        _ => {
            return api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Phương thức di chuyển không hợp lệ.",
            );
        }
    };
    let Some(raw_points) = body["points"].as_array() else {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Cần ít nhất 2 điểm để tính lộ trình.",
        );
    };
    if raw_points.len() < 2 {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Cần ít nhất 2 điểm để tính lộ trình.",
        );
    }
    if raw_points.len() > 25 {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Tối đa 25 điểm mỗi lộ trình.",
        );
    }

    let mut points = Vec::with_capacity(raw_points.len());
    for pt in raw_points {
        let (Some(lat), Some(lng)) = (pt["lat"].as_f64(), pt["lng"].as_f64()) else {
            return api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Tọa độ điểm không hợp lệ.",
            );
        };
        if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lng) {
            return api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Tọa độ điểm nằm ngoài phạm vi hợp lệ.",
            );
        }
        points.push((round_coord(lat, 5), round_coord(lng, 5)));
    }

    let client = tt_auth::reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(4))
        .build()
        .unwrap_or_default();
    let started = std::time::Instant::now();
    let mut legs = Vec::with_capacity(points.len() - 1);

    for pair in points.windows(2) {
        let from = pair[0];
        let to = pair[1];
        if (from.0 - to.0).abs() < f64::EPSILON && (from.1 - to.1).abs() < f64::EPSILON {
            legs.push(json!({
                "from": { "lat": from.0, "lng": from.1 },
                "to": { "lat": to.0, "lng": to.1 },
                "distanceM": 0,
                "durationS": 0,
                "geometry": "",
                "source": "cache",
            }));
            continue;
        }

        let cached = sqlx::query(
            r#"SELECT distance_m, duration_s, geometry FROM route_legs
               WHERE profile = $1 AND from_lat = $2 AND from_lng = $3 AND to_lat = $4 AND to_lng = $5
               LIMIT 1"#,
        )
        .bind(profile)
        .bind(from.0)
        .bind(from.1)
        .bind(to.0)
        .bind(to.1)
        .fetch_optional(state.pool())
        .await
        .ok()
        .flatten();

        if let Some(c) = cached {
            let dist = c.try_get::<f64, _>("distance_m").unwrap_or(0.0).round() as i64;
            let dur = c.try_get::<f64, _>("duration_s").unwrap_or(0.0).round() as i64;
            let geom: String = c.try_get("geometry").unwrap_or_default();
            legs.push(json!({
                "from": { "lat": from.0, "lng": from.1 },
                "to": { "lat": to.0, "lng": to.1 },
                "distanceM": dist,
                "durationS": dur,
                "geometry": geom,
                "source": "cache",
            }));
            continue;
        }

        let fetched = if started.elapsed().as_millis() < 6_000 {
            fetch_osrm_leg(&client, from, to, profile).await
        } else {
            None
        };

        if let Some((dist, dur, geom, provider)) = fetched {
            let _ = sqlx::query(
                r#"INSERT INTO route_legs (id, profile, from_lat, from_lng, to_lat, to_lng, distance_m, duration_s, geometry, provider)
                   VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
                   ON CONFLICT DO NOTHING"#,
            )
            .bind(Uuid::new_v4().to_string())
            .bind(profile)
            .bind(from.0)
            .bind(from.1)
            .bind(to.0)
            .bind(to.1)
            .bind(dist as f64)
            .bind(dur as f64)
            .bind(&geom)
            .bind(provider)
            .execute(state.pool())
            .await;

            legs.push(json!({
                "from": { "lat": from.0, "lng": from.1 },
                "to": { "lat": to.0, "lng": to.1 },
                "distanceM": dist,
                "durationS": dur,
                "geometry": geom,
                "source": "provider",
            }));
        } else {
            let (dist, dur, geom) = build_fallback_leg(from, to, profile);
            legs.push(json!({
                "from": { "lat": from.0, "lng": from.1 },
                "to": { "lat": to.0, "lng": to.1 },
                "distanceM": dist,
                "durationS": dur,
                "geometry": geom,
                "source": "fallback",
            }));
        }
    }

    attach_rl(api_json(StatusCode::OK, json!({ "legs": legs })), 600, rl)
}

// ─── Google Maps URL Resolution ───────────────────────────────────────────────

fn is_allowed_maps_host(host: &str) -> bool {
    matches!(
        host,
        "maps.app.goo.gl" | "goo.gl" | "maps.google.com" | "www.google.com" | "google.com"
    )
}

fn assert_allowed_google_maps_url(raw: &str) -> Result<Url, Response> {
    let parsed = Url::parse(raw).map_err(|_| {
        api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Liên kết Google Maps không hợp lệ.",
        )
    })?;
    if parsed.scheme() != "https" {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Chỉ hỗ trợ liên kết HTTPS từ Google Maps.",
        ));
    }
    let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
    if !is_allowed_maps_host(&host) {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Chỉ hỗ trợ liên kết từ Google Maps.",
        ));
    }
    if host == "goo.gl" && !parsed.path().starts_with("/maps") {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Liên kết goo.gl phải là liên kết Google Maps.",
        ));
    }
    Ok(parsed)
}

fn is_valid_lat_lng(lat: f64, lng: f64) -> bool {
    lat.is_finite()
        && lng.is_finite()
        && (-90.0..=90.0).contains(&lat)
        && (-180.0..=180.0).contains(&lng)
}

fn parse_lat_lng_pair(s: &str) -> Option<(f64, f64)> {
    let (a, b) = s.split_once(',')?;
    let a = a.trim().trim_start_matches('@');
    let b_end = b
        .trim()
        .find(|c: char| !c.is_ascii_digit() && c != '.' && c != '-')
        .unwrap_or(b.trim().len());
    let lat: f64 = a.parse().ok()?;
    let lng: f64 = b.trim()[..b_end].parse().ok()?;
    if is_valid_lat_lng(lat, lng) {
        Some((round_coord(lat, 5), round_coord(lng, 5)))
    } else {
        None
    }
}

fn extract_3d4d_coords(text: &str) -> Option<(f64, f64)> {
    let mut last: Option<(f64, f64)> = None;
    let mut search = text;
    while let Some(pos) = search.find("!3d") {
        let after_3d = &search[pos + 3..];
        if let Some(d4_pos) = after_3d.find("!4d") {
            let lat_str = &after_3d[..d4_pos];
            let after_4d = &after_3d[d4_pos + 3..];
            let lng_end = after_4d
                .find(|c: char| !c.is_ascii_digit() && c != '.' && c != '-')
                .unwrap_or(after_4d.len());
            if let (Ok(lat), Ok(lng)) = (lat_str.parse::<f64>(), after_4d[..lng_end].parse::<f64>())
                && is_valid_lat_lng(lat, lng)
            {
                last = Some((round_coord(lat, 5), round_coord(lng, 5)));
            }
        }
        search = &search[pos + 3..];
    }
    last
}

fn parse_google_maps_url(raw: &str) -> (Option<f64>, Option<f64>, Option<String>, bool) {
    let Ok(parsed) = Url::parse(raw) else {
        return (None, None, None, false);
    };
    let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
    let is_short =
        host == "maps.app.goo.gl" || (host == "goo.gl" && parsed.path().starts_with("/maps"));

    let place_label = parsed.path().find("/maps/place/").and_then(|idx| {
        let rest = &parsed.path()[idx + "/maps/place/".len()..];
        let seg = rest.split('/').next().unwrap_or("");
        let decoded = url::form_urlencoded::parse(seg.as_bytes())
            .map(|(k, _)| k.into_owned())
            .collect::<Vec<_>>()
            .join(" ");
        let trimmed = decoded.trim().to_string();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        }
    });

    if let Some((lat, lng)) = extract_3d4d_coords(raw) {
        return (Some(lat), Some(lng), place_label, is_short);
    }

    for key in ["q", "ll", "query", "destination", "daddr", "sll"] {
        if let Some((_, val)) = parsed.query_pairs().find(|(k, _)| k == key)
            && let Some((lat, lng)) = parse_lat_lng_pair(&val)
        {
            return (Some(lat), Some(lng), place_label, is_short);
        }
    }

    if let Some(at_pos) = parsed.path().find("/@")
        && let Some((lat, lng)) = parse_lat_lng_pair(&parsed.path()[at_pos + 2..])
    {
        return (Some(lat), Some(lng), place_label, is_short);
    }

    (None, None, place_label, is_short)
}

async fn handle_maps_resolve(state: &AppState, req: Request) -> Response {
    let rl = match enforce_rate_limit(state, "maps.resolve", req.headers(), 30, 60).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if let Err(r) = check_csrf(req.headers(), req.method(), &state.config.web_app_url) {
        return attach_rl(r, 30, rl);
    }
    let _user = authenticate_request(state, req.headers()).await;
    let body = match read_json_body(req).await {
        Ok(v) => v,
        Err(r) => return r,
    };

    let raw_url = body["url"].as_str().map(str::trim).unwrap_or("");
    if raw_url.is_empty() || raw_url.chars().count() > 1000 {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Vui lòng nhập liên kết Google Maps.",
        );
    }

    let mut current_url = match assert_allowed_google_maps_url(raw_url) {
        Ok(u) => u.to_string(),
        Err(r) => return r,
    };

    let (lat, lng, label, is_short) = parse_google_maps_url(&current_url);
    if lat.is_some() && lng.is_some() && !is_short {
        return attach_rl(
            api_json(
                StatusCode::OK,
                json!({
                    "resolvedUrl": current_url,
                    "lat": lat,
                    "lng": lng,
                    "placeLabel": label,
                }),
            ),
            30,
            rl,
        );
    }

    let client = tt_auth::reqwest::Client::builder()
        .redirect(tt_auth::reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(4))
        .build()
        .unwrap_or_default();

    for _hop in 0..3 {
        let Ok(res) = client
            .get(&current_url)
            .header("User-Agent", "TripTracker/1.0 (Maps Link Resolver)")
            .send()
            .await
        else {
            break;
        };

        if res.status().is_redirection() {
            let Some(loc) = res.headers().get("location").and_then(|v| v.to_str().ok()) else {
                break;
            };
            let Ok(base) = Url::parse(&current_url) else {
                break;
            };
            let Ok(next) = base.join(loc) else {
                break;
            };
            if let Err(r) = assert_allowed_google_maps_url(next.as_str()) {
                return r;
            }
            current_url = next.to_string();
            let (hlat, hlng, hlabel, _) = parse_google_maps_url(&current_url);
            if hlat.is_some() && hlng.is_some() {
                return attach_rl(
                    api_json(
                        StatusCode::OK,
                        json!({
                            "resolvedUrl": current_url,
                            "lat": hlat,
                            "lng": hlng,
                            "placeLabel": hlabel,
                        }),
                    ),
                    30,
                    rl,
                );
            }
            continue;
        }

        let (flat, flng, flabel, _) = parse_google_maps_url(&current_url);
        if flat.is_some() && flng.is_some() {
            return attach_rl(
                api_json(
                    StatusCode::OK,
                    json!({
                        "resolvedUrl": current_url,
                        "lat": flat,
                        "lng": flng,
                        "placeLabel": flabel,
                    }),
                ),
                30,
                rl,
            );
        }

        let is_html = res
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ct| ct.contains("text/html"));
        if res.status().is_success()
            && is_html
            && let Ok(text) = res.text().await
        {
            let snippet = &text[..text.len().min(65_536)];
            if let Some((elat, elng)) = extract_3d4d_coords(snippet) {
                return attach_rl(
                    api_json(
                        StatusCode::OK,
                        json!({
                            "resolvedUrl": current_url,
                            "lat": elat,
                            "lng": elng,
                            "placeLabel": flabel,
                        }),
                    ),
                    30,
                    rl,
                );
            }
        }
        break;
    }

    let (rlat, rlng, rlabel, _) = parse_google_maps_url(&current_url);
    attach_rl(
        api_json(
            StatusCode::OK,
            json!({
                "resolvedUrl": current_url,
                "lat": rlat,
                "lng": rlng,
                "placeLabel": rlabel,
            }),
        ),
        30,
        rl,
    )
}
