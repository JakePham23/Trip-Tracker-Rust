use std::collections::HashMap;

use axum::body::to_bytes;
use axum::extract::Request;
use axum::http::{HeaderName, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Datelike, Duration as ChronoDuration, Utc};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::Row;
use uuid::Uuid;

use crate::http::{
    AuthUser, api_error, api_json, apply_rate_limit_headers, apply_security_headers,
    authenticate_request, check_csrf, enforce_rate_limit, require_auth,
};
use crate::state::{AppState, get_state};

const DEFAULT_MAX_JSON_BYTES: usize = 256 * 1024;
const POST_MAX_JSON_BYTES: usize = 2 * 1024 * 1024;
const FEEDBACK_MAX_JSON_BYTES: usize = 32 * 1024;
const FEEDBACK_REPLY_MAX_JSON_BYTES: usize = 16 * 1024;
const MAX_POST_EXTERNAL_URLS: usize = 3;
const MAX_COMMENT_URLS: usize = 2;

fn attach_rl(mut res: Response, limit: u32, rl: (u32, u64)) -> Response {
    apply_rate_limit_headers(res.headers_mut(), limit, rl.0, rl.1);
    res
}

pub async fn handle(route_key: &str, params: HashMap<String, String>, req: Request) -> Response {
    let normalized = normalize_route_key(route_key);
    match normalized.as_str() {
        "GET /api/explore" => handle_explore_list(req).await,
        "POST /api/explore/report" => handle_explore_report(req).await,
        "GET /api/posts" => handle_posts_list(req).await,
        "POST /api/posts" => handle_posts_create(req).await,
        "POST /api/posts/from-trip" => handle_posts_from_trip(req).await,
        "GET /api/posts/[slug]" => handle_post_detail(params, req).await,
        "PATCH /api/posts/[slug]" => handle_post_update(params, req).await,
        "DELETE /api/posts/[slug]" => handle_post_delete(params, req).await,
        "POST /api/posts/[slug]/bookmark" => handle_post_bookmark(params, req).await,
        "POST /api/posts/[slug]/like" => handle_post_like(params, req).await,
        "POST /api/posts/[slug]/moderation" => handle_post_moderation(params, req).await,
        "GET /api/posts/[slug]/og" => handle_post_og(params, req).await,
        "POST /api/posts/[slug]/fork-trip" => handle_post_fork_trip(params, req).await,
        "POST /api/posts/[slug]/comments" => handle_post_comment_create(params, req).await,
        "DELETE /api/posts/[slug]/comments/[commentId]" => {
            handle_post_comment_delete(params, req).await
        }
        "POST /api/feedback" => handle_feedback_create(req).await,
        "GET /api/feedback/faqs" => handle_feedback_faqs(req).await,
        "GET /api/feedback/lookup" => handle_feedback_lookup(req).await,
        "GET /api/feedback/mine" => handle_feedback_mine(req).await,
        "GET /api/feedback/[id]" => handle_feedback_detail(params, req).await,
        "POST /api/feedback/[id]/reply" => handle_feedback_reply(params, req).await,
        _ => api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Không tìm thấy đường dẫn API.",
        ),
    }
}

fn normalize_route_key(route_key: &str) -> String {
    route_key
        .replace("{slug}", "[slug]")
        .replace("{commentId}", "[commentId]")
        .replace("{id}", "[id]")
}

fn parse_query_params(req: &Request) -> HashMap<String, String> {
    let mut map = HashMap::new();
    if let Some(q) = req.uri().query() {
        for (k, v) in url::form_urlencoded::parse(q.as_bytes()) {
            map.insert(k.into_owned(), v.into_owned());
        }
    }
    map
}

fn extract_param(
    params: &HashMap<String, String>,
    key: &str,
    req: &Request,
    segment_from_end: usize,
) -> String {
    if let Some(v) = params.get(key)
        && !v.is_empty()
    {
        return v.clone();
    }
    let path = req.uri().path().trim_end_matches('/');
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    if segs.len() > segment_from_end {
        segs[segs.len() - 1 - segment_from_end].to_string()
    } else {
        String::new()
    }
}

async fn read_json_body(req: Request, max_bytes: usize) -> Result<Value, Response> {
    if let Some(cl) = req
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        && let Ok(declared) = cl.parse::<usize>()
        && declared > max_bytes
    {
        return Err(api_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "PAYLOAD_TOO_LARGE",
            "Dữ liệu gửi lên vượt quá dung lượng cho phép.",
        ));
    }

    let bytes = to_bytes(req.into_body(), max_bytes + 1)
        .await
        .map_err(|_| {
            api_error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "PAYLOAD_TOO_LARGE",
                "Dữ liệu gửi lên vượt quá dung lượng cho phép.",
            )
        })?;

    if bytes.len() > max_bytes {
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

fn validation_error_with_fields(message: &str, path: &str) -> Response {
    api_json(
        StatusCode::BAD_REQUEST,
        json!({
            "error": {
                "code": "VALIDATION_ERROR",
                "message": message,
                "fields": [{ "path": path, "message": message }],
            }
        }),
    )
}

fn assert_no_sensitive_fields(body: &Value, forbidden: &[&str]) -> Result<(), Response> {
    if let Some(obj) = body.as_object() {
        for field in forbidden {
            if obj.contains_key(*field) {
                return Err(api_error(
                    StatusCode::FORBIDDEN,
                    "FORBIDDEN",
                    "Yêu cầu chứa trường dữ liệu không được phép chỉnh sửa.",
                ));
            }
        }
    }
    Ok(())
}

fn assert_verified_user(user: &AuthUser) -> Result<(), Response> {
    if !user.email_verified {
        return Err(api_error(
            StatusCode::FORBIDDEN,
            "EMAIL_NOT_VERIFIED",
            "Vui lòng xác minh email trước khi thực hiện thao tác này.",
        ));
    }
    Ok(())
}

fn is_moderator_or_admin(user: &AuthUser) -> bool {
    user.role == "admin" || user.role == "moderator"
}

fn normalize_vi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        let mapped = match ch {
            'á' | 'à' | 'ả' | 'ã' | 'ạ' | 'ă' | 'ắ' | 'ằ' | 'ẳ' | 'ẵ' | 'ặ' | 'â' | 'ấ' | 'ầ'
            | 'ẩ' | 'ẫ' | 'ậ' | 'Á' | 'À' | 'Ả' | 'Ã' | 'Ạ' | 'Ă' | 'Ắ' | 'Ằ' | 'Ẳ' | 'Ẵ' | 'Ặ'
            | 'Â' | 'Ấ' | 'Ầ' | 'Ẩ' | 'Ẫ' | 'Ậ' => 'a',
            'é' | 'è' | 'ẻ' | 'ẽ' | 'ẹ' | 'ê' | 'ế' | 'ề' | 'ể' | 'ễ' | 'ệ' | 'É' | 'È' | 'Ẻ'
            | 'Ẽ' | 'Ẹ' | 'Ê' | 'Ế' | 'Ề' | 'Ể' | 'Ễ' | 'Ệ' => 'e',
            'í' | 'ì' | 'ỉ' | 'ĩ' | 'ị' | 'Í' | 'Ì' | 'Ỉ' | 'Ĩ' | 'Ị' => 'i',
            'ó' | 'ò' | 'ỏ' | 'õ' | 'ọ' | 'ô' | 'ố' | 'ồ' | 'ổ' | 'ỗ' | 'ộ' | 'ơ' | 'ớ' | 'ờ'
            | 'ở' | 'ỡ' | 'ợ' | 'Ó' | 'Ò' | 'Ỏ' | 'Õ' | 'Ọ' | 'Ô' | 'Ố' | 'Ồ' | 'Ổ' | 'Ỗ' | 'Ộ'
            | 'Ơ' | 'Ớ' | 'Ờ' | 'Ở' | 'Ỡ' | 'Ợ' => 'o',
            'ú' | 'ù' | 'ủ' | 'ũ' | 'ụ' | 'ư' | 'ứ' | 'ừ' | 'ử' | 'ữ' | 'ự' | 'Ú' | 'Ù' | 'Ủ'
            | 'Ũ' | 'Ụ' | 'Ư' | 'Ứ' | 'Ừ' | 'Ử' | 'Ữ' | 'Ự' => 'u',
            'ý' | 'ỳ' | 'ỷ' | 'ỹ' | 'ỵ' | 'Ý' | 'Ỳ' | 'Ỷ' | 'Ỹ' | 'Ỵ' => 'y',
            'đ' | 'Đ' => 'd',
            other => other,
        };
        for lc in mapped.to_lowercase() {
            out.push(lc);
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn slugify_vi(input: &str, fallback: &str) -> String {
    let norm = normalize_vi(input);
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in norm.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch);
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() {
        fallback.to_string()
    } else {
        slug.chars().take(80).collect()
    }
}

fn extract_plain_text_from_tiptap(node: &Value) -> String {
    let mut parts = Vec::new();
    collect_tiptap_text(node, &mut parts);
    parts
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn collect_tiptap_text(node: &Value, out: &mut Vec<String>) {
    if let Some(text) = node.get("text").and_then(|v| v.as_str())
        && !text.trim().is_empty()
    {
        out.push(text.trim().to_string());
    }
    if let Some(content) = node.get("content").and_then(|v| v.as_array()) {
        for child in content {
            collect_tiptap_text(child, out);
        }
    }
}

fn count_external_tiptap_links(node: &Value) -> usize {
    let mut count = 0;
    if let Some(marks) = node.get("marks").and_then(|v| v.as_array()) {
        for mark in marks {
            if mark.get("type").and_then(|v| v.as_str()) == Some("link")
                && let Some(href) = mark
                    .get("attrs")
                    .and_then(|a| a.get("href"))
                    .and_then(|v| v.as_str())
                && (href.starts_with("http://") || href.starts_with("https://"))
            {
                count += 1;
            }
        }
    }
    if let Some(content) = node.get("content").and_then(|v| v.as_array()) {
        for child in content {
            count += count_external_tiptap_links(child);
        }
    }
    count
}

fn count_urls_in_text(text: &str) -> usize {
    text.split_whitespace()
        .filter(|tok| {
            let lower = tok.to_ascii_lowercase();
            lower.starts_with("http://")
                || lower.starts_with("https://")
                || lower.starts_with("www.")
        })
        .count()
}

fn detect_explore_spam_text(text: &str) -> Option<&'static str> {
    let lower = normalize_vi(text);
    const SPAM_PATTERNS: &[&str] = &[
        "ca do",
        "nha cai",
        "casino",
        "slot game",
        "vay von nhanh",
        "ban sim so dep",
        "telegram @",
        "zalo 09",
    ];
    for pat in SPAM_PATTERNS {
        if lower.contains(pat) {
            return Some("Nội dung có dấu hiệu quảng cáo hoặc tin rác không phù hợp.");
        }
    }
    None
}

fn estimate_read_time_minutes(plain_text: &str) -> i64 {
    let words = plain_text.split_whitespace().count();
    ((words as f64) / 200.0).ceil().max(1.0) as i64
}

fn sanitize_safe_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('/') && !trimmed.starts_with("//") {
        return Some(trimmed.to_string());
    }
    if let Ok(parsed) = url::Url::parse(trimmed)
        && (parsed.scheme() == "http" || parsed.scheme() == "https")
    {
        return Some(parsed.to_string());
    }
    None
}

fn sha256_hex(input: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    hex::encode(hasher.finalize())
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn random_hex(bytes_len: usize) -> String {
    let mut buf = vec![0u8; bytes_len];
    rand::thread_rng().fill_bytes(&mut buf);
    hex::encode(buf)
}

fn short_prefixed_id(prefix: &str) -> String {
    let raw = Uuid::new_v4().to_string().replace('-', "");
    format!("{prefix}_{}", &raw[..20])
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct ExploreCursor {
    v: u8,
    sort: String,
    #[serde(default)]
    hot_score: Option<i32>,
    published_at: String,
    id: String,
}

fn decode_explore_cursor(raw: &str, expected_sort: &str) -> Option<ExploreCursor> {
    let decoded = URL_SAFE_NO_PAD.decode(raw.as_bytes()).ok()?;
    let payload: ExploreCursor = serde_json::from_slice(&decoded).ok()?;
    if payload.v != 1 || payload.sort != expected_sort || payload.id.trim().is_empty() {
        return None;
    }
    DateTime::parse_from_rfc3339(&payload.published_at).ok()?;
    if expected_sort == "hot" && payload.hot_score.is_none() {
        return None;
    }
    Some(payload)
}

fn encode_explore_cursor(cursor: &ExploreCursor) -> String {
    let json_bytes = serde_json::to_vec(cursor).unwrap_or_default();
    URL_SAFE_NO_PAD.encode(json_bytes)
}

async fn list_popular_tags(state: &AppState, limit: i64) -> Vec<Value> {
    let rows = sqlx::query(
        r#"
        SELECT
            t.id, t.slug, t.name, t.tag_type, t.description, t.icon, t.is_system,
            COUNT(DISTINCT p.id)::int AS post_count
        FROM tags t
        INNER JOIN post_tags pt ON pt.tag_id = t.id
        INNER JOIN posts p ON p.id = pt.post_id
            AND p.status = 'published'
            AND p.visibility = 'public'
            AND p.deleted_at IS NULL
        GROUP BY t.id, t.slug, t.name, t.tag_type, t.description, t.icon, t.is_system
        ORDER BY COUNT(DISTINCT p.id) DESC, t.name ASC
        LIMIT $1
        "#,
    )
    .bind(limit)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default();

    rows.into_iter()
        .map(|r| {
            json!({
                "id": r.try_get::<String, _>("id").unwrap_or_default(),
                "slug": r.try_get::<String, _>("slug").unwrap_or_default(),
                "name": r.try_get::<String, _>("name").unwrap_or_default(),
                "tagType": r.try_get::<String, _>("tag_type").unwrap_or_else(|_| "topic".to_string()),
                "description": r.try_get::<Option<String>, _>("description").ok().flatten(),
                "icon": r.try_get::<Option<String>, _>("icon").ok().flatten(),
                "isSystem": r.try_get::<bool, _>("is_system").unwrap_or(false),
                "postCount": r.try_get::<i32, _>("post_count").unwrap_or(0),
            })
        })
        .collect()
}

// ---------------------------------------------------------------------------
// 1. GET /api/explore
// ---------------------------------------------------------------------------
async fn handle_explore_list(req: Request) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    let rl = match enforce_rate_limit(&state, "explore.list", &headers, 300, 60).await {
        Ok(r) => r,
        Err(res) => return res,
    };

    let viewer = authenticate_request(&state, &headers).await;
    let q_map = parse_query_params(&req);

    let kind = q_map
        .get("kind")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if let Some(ref k) = kind
        && k != "trip_share"
        && k != "place_story"
    {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Loại bài viết Khám phá không hợp lệ.",
        );
    }

    let query_text = q_map
        .get("q")
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    if query_text.chars().count() > 120 {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Từ khóa tìm kiếm tối đa 120 ký tự.",
        );
    }

    let tag = q_map
        .get("tag")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if let Some(ref t) = tag
        && t.chars().count() > 80
    {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Thẻ lọc tối đa 80 ký tự.",
        );
    }

    let region_id = q_map
        .get("regionId")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let purpose = q_map
        .get("purpose")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let duration_bucket = q_map
        .get("durationBucket")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if let Some(ref d) = duration_bucket
        && !matches!(d.as_str(), "1d" | "2-3d" | "4d+")
    {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Khoảng thời lượng chuyến đi không hợp lệ.",
        );
    }

    let budget_bucket = q_map
        .get("budgetBucket")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if let Some(ref b) = budget_bucket
        && !matches!(b.as_str(), "under-2m" | "2m-5m" | "over-5m")
    {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Khoảng ngân sách không hợp lệ.",
        );
    }

    let sort = q_map
        .get("sort")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "newest".to_string());
    if sort != "newest" && sort != "hot" {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Tiêu chí sắp xếp không hợp lệ.",
        );
    }

    let limit: i64 = match q_map
        .get("limit")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        Some(raw) => match raw.parse::<i64>() {
            Ok(v) if (1..=50).contains(&v) => v,
            Ok(v) if v < 1 => {
                return attach_rl(
                    api_error(
                        StatusCode::BAD_REQUEST,
                        "VALIDATION_ERROR",
                        "Tối thiểu 1 bài mỗi trang.",
                    ),
                    300,
                    rl,
                );
            }
            Ok(_) => {
                return attach_rl(
                    api_error(
                        StatusCode::BAD_REQUEST,
                        "VALIDATION_ERROR",
                        "Tối đa 50 bài mỗi trang.",
                    ),
                    300,
                    rl,
                );
            }
            Err(_) => {
                return attach_rl(
                    api_error(
                        StatusCode::BAD_REQUEST,
                        "VALIDATION_ERROR",
                        "Giới hạn trang phải là số nguyên.",
                    ),
                    300,
                    rl,
                );
            }
        },
        None => 24,
    };

    let cursor_raw = q_map
        .get("cursor")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let decoded_cursor = if let Some(ref c) = cursor_raw {
        if c.len() > 512 {
            return api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Con trỏ phân trang quá dài.",
            );
        }
        match decode_explore_cursor(c, &sort) {
            Some(dc) => Some(dc),
            None => {
                return api_error(
                    StatusCode::BAD_REQUEST,
                    "VALIDATION_ERROR",
                    "Con trỏ phân trang không hợp lệ.",
                );
            }
        }
    } else {
        None
    };

    let blocked_ids: Vec<String> = if let Some(ref v) = viewer {
        sqlx::query("SELECT blocked_user_id FROM user_blocks WHERE blocker_id = $1")
            .bind(&v.id)
            .fetch_all(state.pool())
            .await
            .unwrap_or_default()
            .into_iter()
            .filter_map(|r| r.try_get::<String, _>("blocked_user_id").ok())
            .collect()
    } else {
        Vec::new()
    };

    // Resolve tag filter
    let mut tag_id_filter: Option<String> = None;
    if let Some(ref t) = tag {
        let t_slug = slugify_vi(t, &t.to_lowercase());
        let found: Option<String> =
            sqlx::query_scalar("SELECT id FROM tags WHERE slug = $1 LIMIT 1")
                .bind(&t_slug)
                .fetch_optional(state.pool())
                .await
                .ok()
                .flatten();
        if let Some(tid) = found {
            tag_id_filter = Some(tid);
        } else {
            let popular_tags = list_popular_tags(&state, 20).await;
            let mut res = api_json(
                StatusCode::OK,
                json!({
                    "items": [],
                    "posts": [],
                    "nextCursor": null,
                    "hasMore": false,
                    "popularTags": popular_tags,
                    "facets": {
                        "totalByKind": { "trip_share": 0, "place_story": 0 },
                        "totalByPurpose": { "resort": 0, "backpacking": 0, "group_hangout": 0, "sightseeing": 0 },
                    },
                    "sort": sort,
                    "query": query_text,
                }),
            );
            apply_rate_limit_headers(res.headers_mut(), 300, rl.0, rl.1);
            let cache_val = if viewer.is_some() {
                "private, max-age=15"
            } else {
                "public, max-age=30, stale-while-revalidate=120"
            };
            res.headers_mut().insert(
                HeaderName::from_static("cache-control"),
                HeaderValue::from_static(cache_val),
            );
            return res;
        }
    }

    let normalized_q = if query_text.is_empty() {
        String::new()
    } else {
        normalize_vi(&query_text)
    };
    let like_q = if normalized_q.is_empty() {
        None
    } else {
        Some(format!("%{normalized_q}%"))
    };

    // Facets on initial load
    let (mut kind_trip_share, mut kind_place_story) = (0i64, 0i64);
    let (mut p_resort, mut p_backpacking, mut p_group, mut p_sightseeing) =
        (0i64, 0i64, 0i64, 0i64);

    if decoded_cursor.is_none() {
        let kind_rows = sqlx::query(
            r#"
            SELECT p.post_kind, COUNT(*)::bigint AS cnt
            FROM posts p
            WHERE p.status = 'published'
              AND p.visibility = 'public'
              AND p.deleted_at IS NULL
              AND p.quarantined_at IS NULL
              AND (cardinality($1::text[]) = 0 OR NOT (p.author_id = ANY($1::text[])))
              AND ($2::text IS NULL OR p.region_id = $2)
              AND ($3::text IS NULL OR EXISTS (SELECT 1 FROM post_tags pt WHERE pt.post_id = p.id AND pt.tag_id = $3))
              AND ($4::text IS NULL OR p.search_text ILIKE $4)
            GROUP BY p.post_kind
            "#,
        )
        .bind(&blocked_ids)
        .bind(&region_id)
        .bind(&tag_id_filter)
        .bind(&like_q)
        .fetch_all(state.pool())
        .await
        .unwrap_or_default();

        for r in kind_rows {
            let pk: String = r.try_get("post_kind").unwrap_or_default();
            let cnt: i64 = r.try_get("cnt").unwrap_or(0);
            match pk.as_str() {
                "trip_share" => kind_trip_share = cnt,
                "place_story" => kind_place_story = cnt,
                _ => {}
            }
        }

        let purpose_rows = sqlx::query(
            r#"
            SELECT p.purpose, COUNT(*)::bigint AS cnt
            FROM posts p
            WHERE p.status = 'published'
              AND p.visibility = 'public'
              AND p.deleted_at IS NULL
              AND p.quarantined_at IS NULL
              AND (cardinality($1::text[]) = 0 OR NOT (p.author_id = ANY($1::text[])))
              AND ($2::text IS NULL OR p.region_id = $2)
              AND ($3::text IS NULL OR EXISTS (SELECT 1 FROM post_tags pt WHERE pt.post_id = p.id AND pt.tag_id = $3))
              AND ($4::text IS NULL OR p.search_text ILIKE $4)
            GROUP BY p.purpose
            "#,
        )
        .bind(&blocked_ids)
        .bind(&region_id)
        .bind(&tag_id_filter)
        .bind(&like_q)
        .fetch_all(state.pool())
        .await
        .unwrap_or_default();

        for r in purpose_rows {
            let pur: Option<String> = r.try_get("purpose").ok().flatten();
            let cnt: i64 = r.try_get("cnt").unwrap_or(0);
            if let Some(p) = pur {
                match p.as_str() {
                    "resort" => p_resort = cnt,
                    "backpacking" => p_backpacking = cnt,
                    "group_hangout" => p_group = cnt,
                    "sightseeing" => p_sightseeing = cnt,
                    _ => {}
                }
            }
        }
    }

    let cursor_ts: Option<DateTime<Utc>> = decoded_cursor
        .as_ref()
        .and_then(|c| DateTime::parse_from_rfc3339(&c.published_at).ok())
        .map(|d| d.with_timezone(&Utc));
    let cursor_id: Option<String> = decoded_cursor.as_ref().map(|c| c.id.clone());
    let cursor_hot: Option<i32> = decoded_cursor.as_ref().and_then(|c| c.hot_score);

    let order_sql = if sort == "hot" {
        "ORDER BY p.hot_score DESC, p.published_at DESC, p.id DESC"
    } else {
        "ORDER BY p.published_at DESC, p.id DESC"
    };

    let query_str = format!(
        r#"
        SELECT
            p.id, p.author_id, p.trip_id, p.region_id, p.post_kind, p.purpose,
            p.primary_place_id, p.duration_days, p.budget_min_vnd, p.budget_max_vnd,
            p.structured_meta, p.hot_score, p.cover_photo_id, p.cover_image_url,
            p.slug, p.title, p.excerpt, p.plain_text, p.status, p.version,
            p.reviewed_by, p.review_note, p.visibility, p.hide_costs,
            p.likes_count, p.bookmarks_count, p.comments_count,
            p.published_at, p.created_at, p.updated_at,
            u.username AS author_username, u.display_name AS author_display_name, u.avatar_url AS author_avatar_url,
            r.name AS region_name,
            t.name AS trip_name, t.purpose AS trip_purpose, t.budget AS trip_budget,
            t.hide_costs_in_share AS trip_hide_costs, t.visibility AS trip_visibility, t.deleted_at AS trip_deleted_at
        FROM posts p
        LEFT JOIN users u ON u.id = p.author_id
        LEFT JOIN regions r ON r.id = p.region_id
        LEFT JOIN trips t ON t.id = p.trip_id
        WHERE p.status = 'published'
          AND p.visibility = 'public'
          AND p.deleted_at IS NULL
          AND p.quarantined_at IS NULL
          AND (cardinality($1::text[]) = 0 OR NOT (p.author_id = ANY($1::text[])))
          AND ($2::text IS NULL OR p.region_id = $2)
          AND ($3::text IS NULL OR EXISTS (SELECT 1 FROM post_tags pt WHERE pt.post_id = p.id AND pt.tag_id = $3))
          AND ($4::text IS NULL OR p.search_text ILIKE $4)
          AND ($5::text IS NULL OR p.post_kind = $5)
          AND ($6::text IS NULL OR p.purpose = $6)
          AND (
            $7::text IS NULL
            OR ($7 = '1d' AND p.duration_days = 1)
            OR ($7 = '2-3d' AND p.duration_days BETWEEN 2 AND 3)
            OR ($7 = '4d+' AND p.duration_days >= 4)
          )
          AND (
            $8::text IS NULL
            OR (
              p.hide_costs = false
              AND p.budget_min_vnd IS NOT NULL
              AND (p.trip_id IS NULL OR COALESCE(t.hide_costs_in_share, false) = false)
              AND (
                ($8 = 'under-2m' AND p.budget_min_vnd <= 2000000)
                OR ($8 = '2m-5m' AND p.budget_min_vnd BETWEEN 2000000 AND 5000000)
                OR ($8 = 'over-5m' AND p.budget_min_vnd >= 5000000)
              )
            )
          )
          AND (
            $9::timestamptz IS NULL
            OR (
              $10::int IS NULL
              AND (p.published_at < $9 OR (p.published_at = $9 AND p.id < $11))
            )
            OR (
              $10::int IS NOT NULL
              AND (
                p.hot_score < $10
                OR (p.hot_score = $10 AND p.published_at < $9)
                OR (p.hot_score = $10 AND p.published_at = $9 AND p.id < $11)
              )
            )
          )
        {order_sql}
        LIMIT $12
        "#
    );

    let rows = sqlx::query(&query_str)
        .bind(&blocked_ids)
        .bind(&region_id)
        .bind(&tag_id_filter)
        .bind(&like_q)
        .bind(&kind)
        .bind(&purpose)
        .bind(&duration_bucket)
        .bind(&budget_bucket)
        .bind(cursor_ts)
        .bind(cursor_hot)
        .bind(&cursor_id)
        .bind(limit + 1)
        .fetch_all(state.pool())
        .await
        .unwrap_or_default();

    let has_more = (rows.len() as i64) > limit;
    let page_rows = if has_more {
        &rows[..limit as usize]
    } else {
        &rows[..]
    };

    let post_ids: Vec<String> = page_rows
        .iter()
        .filter_map(|r| r.try_get::<String, _>("id").ok())
        .collect();

    let tags_by_post = fetch_tags_for_posts(&state, &post_ids).await;
    let mut items = Vec::new();
    let mut summaries = Vec::new();

    for r in page_rows {
        let id: String = r.try_get("id").unwrap_or_default();
        let author_id: String = r.try_get("author_id").unwrap_or_default();
        let author_username: String = r
            .try_get::<Option<String>, _>("author_username")
            .ok()
            .flatten()
            .unwrap_or_else(|| "user".to_string());
        let author_display: String = r
            .try_get::<Option<String>, _>("author_display_name")
            .ok()
            .flatten()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| author_username.clone());
        let author_avatar: Option<String> = r.try_get("author_avatar_url").ok().flatten();
        let author_json = json!({
            "id": author_id,
            "username": author_username,
            "displayName": author_display,
            "avatarUrl": author_avatar,
        });

        let cover_photo_id: Option<String> = r.try_get("cover_photo_id").ok().flatten();
        let cover_image_url: Option<String> = r
            .try_get::<Option<String>, _>("cover_image_url")
            .ok()
            .flatten()
            .or_else(|| {
                cover_photo_id
                    .as_ref()
                    .map(|pid| format!("/api/media/{pid}?variant=full"))
            });
        let plain_text: String = r.try_get("plain_text").unwrap_or_default();
        let read_time = estimate_read_time_minutes(&plain_text);
        let post_tags = tags_by_post.get(&id).cloned().unwrap_or_default();
        let trip_id: Option<String> = r.try_get("trip_id").ok().flatten();
        let trip_hide_costs: bool = r
            .try_get::<Option<bool>, _>("trip_hide_costs")
            .ok()
            .flatten()
            .unwrap_or(false);
        let hide_costs: bool = r.try_get("hide_costs").unwrap_or(true);
        let effective_hide_costs = hide_costs || trip_hide_costs;
        let post_kind: String = r
            .try_get("post_kind")
            .unwrap_or_else(|_| "place_story".to_string());
        let row_purpose: Option<String> = r
            .try_get::<Option<String>, _>("purpose")
            .ok()
            .flatten()
            .or_else(|| {
                r.try_get::<Option<String>, _>("trip_purpose")
                    .ok()
                    .flatten()
            });
        let budget_min: Option<i32> = if effective_hide_costs {
            None
        } else {
            r.try_get("budget_min_vnd").ok().flatten()
        };
        let budget_max: Option<i32> = if effective_hide_costs {
            None
        } else {
            r.try_get("budget_max_vnd").ok().flatten()
        };
        let published_at: Option<DateTime<Utc>> = r.try_get("published_at").ok().flatten();
        let created_at: DateTime<Utc> = r.try_get("created_at").unwrap_or_else(|_| Utc::now());
        let updated_at: DateTime<Utc> = r.try_get("updated_at").unwrap_or_else(|_| Utc::now());
        let slug: String = r.try_get("slug").unwrap_or_default();
        let title: String = r.try_get("title").unwrap_or_default();
        let excerpt: String = r.try_get("excerpt").unwrap_or_default();
        let region_id_val: Option<String> = r.try_get("region_id").ok().flatten();
        let region_name: Option<String> = r.try_get("region_name").ok().flatten();
        let primary_place_id: Option<String> = r.try_get("primary_place_id").ok().flatten();
        let duration_days: Option<i32> = r.try_get("duration_days").ok().flatten();
        let hot_score: i32 = r.try_get("hot_score").unwrap_or(0);
        let likes_count: i32 = r.try_get("likes_count").unwrap_or(0);
        let bookmarks_count: i32 = r.try_get("bookmarks_count").unwrap_or(0);
        let comments_count: i32 = r.try_get("comments_count").unwrap_or(0);

        summaries.push(json!({
            "id": id,
            "slug": slug,
            "title": title,
            "excerpt": excerpt,
            "coverPhotoId": cover_photo_id,
            "coverImageUrl": cover_image_url,
            "regionId": region_id_val,
            "regionName": region_name,
            "tripId": trip_id,
            "postKind": post_kind,
            "purpose": row_purpose,
            "primaryPlaceId": primary_place_id,
            "durationDays": duration_days,
            "budgetMinVnd": budget_min,
            "budgetMaxVnd": budget_max,
            "hotScore": hot_score,
            "status": r.try_get::<String, _>("status").unwrap_or_else(|_| "published".to_string()),
            "visibility": r.try_get::<String, _>("visibility").unwrap_or_else(|_| "public".to_string()),
            "version": r.try_get::<i32, _>("version").unwrap_or(1),
            "reviewedBy": r.try_get::<Option<String>, _>("reviewed_by").ok().flatten(),
            "reviewNote": r.try_get::<Option<String>, _>("review_note").ok().flatten(),
            "likesCount": likes_count,
            "bookmarksCount": bookmarks_count,
            "commentsCount": comments_count,
            "readTimeMinutes": read_time,
            "author": author_json,
            "tags": post_tags,
            "publishedAt": published_at.map(|d| d.to_rfc3339()),
            "createdAt": created_at.to_rfc3339(),
            "updatedAt": updated_at.to_rfc3339(),
        }));

        if post_kind == "trip_share"
            && let Some(ref tid) = trip_id
        {
            let eff_purpose = row_purpose
                .clone()
                .unwrap_or_else(|| "sightseeing".to_string());
            let trip_name: String = r
                .try_get::<Option<String>, _>("trip_name")
                .ok()
                .flatten()
                .unwrap_or_else(|| title.clone());
            let trip_vis: Option<String> = r.try_get("trip_visibility").ok().flatten();
            let trip_del: Option<DateTime<Utc>> = r.try_get("trip_deleted_at").ok().flatten();
            let can_fork = trip_del.is_none() && trip_vis.as_deref() == Some("public");
            let day_cnt = duration_days.unwrap_or(1).clamp(1, 30);
            let compare_href = format!(
                "/trips/compare?tripIds={}&purpose={}",
                url::form_urlencoded::byte_serialize(tid.as_bytes()).collect::<String>(),
                url::form_urlencoded::byte_serialize(eff_purpose.as_bytes()).collect::<String>(),
            );
            items.push(json!({
                "id": id,
                "slug": slug,
                "title": title,
                "excerpt": excerpt,
                "coverPhotoId": cover_photo_id,
                "coverImageUrl": cover_image_url,
                "regionId": region_id_val,
                "regionName": region_name,
                "purpose": eff_purpose,
                "status": "published",
                "visibility": "public",
                "likesCount": likes_count,
                "bookmarksCount": bookmarks_count,
                "commentsCount": comments_count,
                "hotScore": hot_score,
                "readTimeMinutes": read_time,
                "author": author_json,
                "tags": post_tags,
                "publishedAt": published_at.map(|d| d.to_rfc3339()),
                "createdAt": created_at.to_rfc3339(),
                "updatedAt": updated_at.to_rfc3339(),
                "kind": "trip_share",
                "tripId": tid,
                "tripSnapshot": {
                    "tripName": trip_name,
                    "dayCount": day_cnt,
                    "stopCount": 0,
                    "budgetMinVnd": budget_min,
                    "budgetMaxVnd": budget_max.or(budget_min),
                    "hideCosts": effective_hide_costs,
                    "canFork": can_fork,
                    "compareHref": compare_href,
                    "purpose": eff_purpose,
                },
                "highlights": [format!("Lịch trình thực tế: {trip_name}")],
            }));
        }
    }

    let next_cursor = if has_more && let Some(last) = page_rows.last() {
        let last_id: String = last.try_get("id").unwrap_or_default();
        let last_pub: DateTime<Utc> = last
            .try_get::<Option<DateTime<Utc>>, _>("published_at")
            .ok()
            .flatten()
            .unwrap_or_else(|| last.try_get("created_at").unwrap_or_else(|_| Utc::now()));
        let last_hot: i32 = last.try_get("hot_score").unwrap_or(0);
        Some(encode_explore_cursor(&ExploreCursor {
            v: 1,
            sort: sort.clone(),
            hot_score: if sort == "hot" { Some(last_hot) } else { None },
            published_at: last_pub.to_rfc3339(),
            id: last_id,
        }))
    } else {
        None
    };

    let popular_tags = if decoded_cursor.is_none() {
        list_popular_tags(&state, 20).await
    } else {
        Vec::new()
    };

    let mut res = api_json(
        StatusCode::OK,
        json!({
            "items": items,
            "posts": summaries,
            "nextCursor": next_cursor,
            "hasMore": has_more,
            "popularTags": popular_tags,
            "facets": {
                "totalByKind": {
                    "trip_share": kind_trip_share,
                    "place_story": kind_place_story,
                },
                "totalByPurpose": {
                    "resort": p_resort,
                    "backpacking": p_backpacking,
                    "group_hangout": p_group,
                    "sightseeing": p_sightseeing,
                },
            },
            "sort": sort,
            "query": query_text,
        }),
    );
    apply_rate_limit_headers(res.headers_mut(), 300, rl.0, rl.1);
    let cache_val = if viewer.is_some() {
        "private, max-age=15"
    } else {
        "public, max-age=30, stale-while-revalidate=120"
    };
    res.headers_mut().insert(
        HeaderName::from_static("cache-control"),
        HeaderValue::from_static(cache_val),
    );
    res
}

async fn fetch_tags_for_posts(
    state: &AppState,
    post_ids: &[String],
) -> HashMap<String, Vec<Value>> {
    let mut map: HashMap<String, Vec<Value>> = HashMap::new();
    if post_ids.is_empty() {
        return map;
    }
    let rows = sqlx::query(
        r#"
        SELECT pt.post_id, t.id, t.slug, t.name
        FROM post_tags pt
        INNER JOIN tags t ON t.id = pt.tag_id
        WHERE pt.post_id = ANY($1::text[])
        "#,
    )
    .bind(post_ids)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default();

    for r in rows {
        let pid: String = r.try_get("post_id").unwrap_or_default();
        let entry = map.entry(pid).or_default();
        entry.push(json!({
            "id": r.try_get::<String, _>("id").unwrap_or_default(),
            "slug": r.try_get::<String, _>("slug").unwrap_or_default(),
            "name": r.try_get::<String, _>("name").unwrap_or_default(),
        }));
    }
    map
}

// ---------------------------------------------------------------------------
// 2. POST /api/explore/report
// ---------------------------------------------------------------------------
async fn handle_explore_report(req: Request) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    if let Err(res) = check_csrf(&headers, &Method::POST, &state.config.web_app_url) {
        return res;
    }
    let rl = match enforce_rate_limit(&state, "explore.report", &headers, 20, 3600).await {
        Ok(r) => r,
        Err(res) => return res,
    };
    let user = match require_auth(&state, &headers).await {
        Ok(u) => u,
        Err(res) => return res,
    };
    if let Err(res) = assert_verified_user(&user) {
        return res;
    }

    let body = match read_json_body(req, DEFAULT_MAX_JSON_BYTES).await {
        Ok(b) => b,
        Err(res) => return res,
    };

    let target_type = body
        .get("targetType")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let target_id = body
        .get("targetId")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let reason = body
        .get("reason")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let details = body
        .get("details")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    if !matches!(
        target_type.as_str(),
        "post" | "post_comment" | "place_review" | "trip"
    ) || target_id.is_empty()
        || !matches!(
            reason.as_str(),
            "spam" | "harassment" | "inappropriate" | "misinformation" | "copyright" | "other"
        )
    {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Thông tin báo cáo vi phạm không hợp lệ.",
        );
    }

    let report_id = Uuid::new_v4().to_string();
    let now = Utc::now();
    let inserted = sqlx::query(
        r#"
        INSERT INTO ugc_reports (id, reporter_id, target_type, target_id, reason, details, status, created_at)
        VALUES ($1, $2, $3, $4, $5, $6, 'open', $7)
        RETURNING id, reporter_id, target_type, target_id, reason, details, status, created_at
        "#,
    )
    .bind(&report_id)
    .bind(&user.id)
    .bind(&target_type)
    .bind(&target_id)
    .bind(&reason)
    .bind(&details)
    .bind(now)
    .fetch_one(state.pool())
    .await;

    match inserted {
        Ok(r) => {
            let mut res = api_json(
                StatusCode::CREATED,
                json!({
                    "report": {
                        "id": r.try_get::<String, _>("id").unwrap_or_default(),
                        "reporterId": r.try_get::<String, _>("reporter_id").unwrap_or_default(),
                        "targetType": r.try_get::<String, _>("target_type").unwrap_or_default(),
                        "targetId": r.try_get::<String, _>("target_id").unwrap_or_default(),
                        "reason": r.try_get::<String, _>("reason").unwrap_or_default(),
                        "details": r.try_get::<Option<String>, _>("details").ok().flatten(),
                        "status": r.try_get::<String, _>("status").unwrap_or_else(|_| "open".to_string()),
                        "createdAt": r.try_get::<DateTime<Utc>, _>("created_at").unwrap_or(now).to_rfc3339(),
                    }
                }),
            );
            apply_rate_limit_headers(res.headers_mut(), 20, rl.0, rl.1);
            res
        }
        Err(_) => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Không thể gửi báo cáo vi phạm.",
        ),
    }
}

// ---------------------------------------------------------------------------
// 3. GET /api/posts & POST /api/posts
// ---------------------------------------------------------------------------
async fn handle_posts_list(req: Request) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    let rl = match enforce_rate_limit(&state, "post.list", &headers, 300, 60).await {
        Ok(r) => r,
        Err(res) => return res,
    };

    let Some(user) = authenticate_request(&state, &headers).await else {
        return attach_rl(
            api_error(
                StatusCode::UNAUTHORIZED,
                "UNAUTHORIZED",
                "Vui lòng đăng nhập để tiếp tục.",
            ),
            300,
            rl,
        );
    };

    let rows = sqlx::query(
        r#"
        SELECT
            p.id, p.slug, p.title, p.excerpt, p.cover_photo_id, p.cover_image_url,
            p.region_id, r.name AS region_name, p.trip_id, p.post_kind, p.purpose,
            p.primary_place_id, p.duration_days, p.budget_min_vnd, p.budget_max_vnd,
            p.hot_score, p.status, p.visibility, p.version, p.reviewed_by, p.review_note,
            p.hide_costs, p.likes_count, p.bookmarks_count, p.comments_count, p.plain_text,
            p.published_at, p.created_at, p.updated_at
        FROM posts p
        LEFT JOIN regions r ON r.id = p.region_id
        WHERE p.author_id = $1 AND p.deleted_at IS NULL
        ORDER BY p.updated_at DESC
        "#,
    )
    .bind(&user.id)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default();

    let post_ids: Vec<String> = rows
        .iter()
        .filter_map(|r| r.try_get::<String, _>("id").ok())
        .collect();
    let tags_map = fetch_tags_for_posts(&state, &post_ids).await;

    let posts_json: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            let id: String = r.try_get("id").unwrap_or_default();
            let plain_text: String = r.try_get("plain_text").unwrap_or_default();
            let cover_photo_id: Option<String> = r.try_get("cover_photo_id").ok().flatten();
            let cover_image_url: Option<String> = r
                .try_get::<Option<String>, _>("cover_image_url")
                .ok()
                .flatten()
                .or_else(|| {
                    cover_photo_id
                        .as_ref()
                        .map(|pid| format!("/api/media/{pid}?variant=full"))
                });
            let hide_costs: bool = r.try_get("hide_costs").unwrap_or(true);
            let published_at: Option<DateTime<Utc>> = r.try_get("published_at").ok().flatten();
            let created_at: DateTime<Utc> = r.try_get("created_at").unwrap_or_else(|_| Utc::now());
            let updated_at: DateTime<Utc> = r.try_get("updated_at").unwrap_or_else(|_| Utc::now());
            json!({
                "id": id,
                "slug": r.try_get::<String, _>("slug").unwrap_or_default(),
                "title": r.try_get::<String, _>("title").unwrap_or_default(),
                "excerpt": r.try_get::<String, _>("excerpt").unwrap_or_default(),
                "coverPhotoId": cover_photo_id,
                "coverImageUrl": cover_image_url,
                "regionId": r.try_get::<Option<String>, _>("region_id").ok().flatten(),
                "regionName": r.try_get::<Option<String>, _>("region_name").ok().flatten(),
                "tripId": r.try_get::<Option<String>, _>("trip_id").ok().flatten(),
                "postKind": r.try_get::<String, _>("post_kind").unwrap_or_else(|_| "place_story".to_string()),
                "purpose": r.try_get::<Option<String>, _>("purpose").ok().flatten(),
                "primaryPlaceId": r.try_get::<Option<String>, _>("primary_place_id").ok().flatten(),
                "durationDays": r.try_get::<Option<i32>, _>("duration_days").ok().flatten(),
                "budgetMinVnd": if hide_costs { None } else { r.try_get::<Option<i32>, _>("budget_min_vnd").ok().flatten() },
                "budgetMaxVnd": if hide_costs { None } else { r.try_get::<Option<i32>, _>("budget_max_vnd").ok().flatten() },
                "hotScore": r.try_get::<i32, _>("hot_score").unwrap_or(0),
                "status": r.try_get::<String, _>("status").unwrap_or_else(|_| "draft".to_string()),
                "visibility": r.try_get::<String, _>("visibility").unwrap_or_else(|_| "public".to_string()),
                "version": r.try_get::<i32, _>("version").unwrap_or(1),
                "reviewedBy": r.try_get::<Option<String>, _>("reviewed_by").ok().flatten(),
                "reviewNote": r.try_get::<Option<String>, _>("review_note").ok().flatten(),
                "likesCount": r.try_get::<i32, _>("likes_count").unwrap_or(0),
                "bookmarksCount": r.try_get::<i32, _>("bookmarks_count").unwrap_or(0),
                "commentsCount": r.try_get::<i32, _>("comments_count").unwrap_or(0),
                "readTimeMinutes": estimate_read_time_minutes(&plain_text),
                "author": {
                    "id": user.id,
                    "username": user.email.split('@').next().unwrap_or("user"),
                    "displayName": user.display_name,
                    "avatarUrl": user.avatar_url,
                },
                "tags": tags_map.get(&id).cloned().unwrap_or_default(),
                "publishedAt": published_at.map(|d| d.to_rfc3339()),
                "createdAt": created_at.to_rfc3339(),
                "updatedAt": updated_at.to_rfc3339(),
            })
        })
        .collect();

    let mut res = api_json(StatusCode::OK, json!({ "posts": posts_json }));
    apply_rate_limit_headers(res.headers_mut(), 120, rl.0, rl.1);
    res
}

async fn handle_posts_create(req: Request) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    if let Err(res) = check_csrf(&headers, &Method::POST, &state.config.web_app_url) {
        return res;
    }
    let rl = match enforce_rate_limit(&state, "post.create", &headers, 30, 3600).await {
        Ok(r) => r,
        Err(res) => return res,
    };
    let user = match require_auth(&state, &headers).await {
        Ok(u) => u,
        Err(res) => return res,
    };
    if let Err(res) = assert_verified_user(&user) {
        return res;
    }

    let body = match read_json_body(req, POST_MAX_JSON_BYTES).await {
        Ok(b) => b,
        Err(res) => return res,
    };
    if let Err(res) = assert_no_sensitive_fields(
        &body,
        &[
            "role",
            "ownerId",
            "authorId",
            "reviewedBy",
            "version",
            "status",
        ],
    ) {
        return res;
    }

    let title = body
        .get("title")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if title.chars().count() < 3 || title.chars().count() > 160 {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Tiêu đề bài viết cần từ 3 đến 160 ký tự.",
        );
    }

    let content_json = body
        .get("contentJson")
        .cloned()
        .unwrap_or_else(|| json!({ "type": "doc", "content": [] }));
    let plain_text = extract_plain_text_from_tiptap(&content_json);
    let excerpt = body
        .get("excerpt")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| plain_text.chars().take(220).collect());

    if count_external_tiptap_links(&content_json) > MAX_POST_EXTERNAL_URLS {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Bài viết chỉ được chứa tối đa 3 liên kết ngoài để chống tin rác.",
        );
    }
    if let Some(spam_msg) = detect_explore_spam_text(&format!("{title} {excerpt} {plain_text}")) {
        return api_error(StatusCode::BAD_REQUEST, "VALIDATION_ERROR", spam_msg);
    }

    let norm_plain = normalize_vi(&plain_text);
    let body_sha = if norm_plain.len() >= 24 {
        Some(sha256_hex(&norm_plain))
    } else {
        None
    };

    if let Some(ref hash) = body_sha {
        let cutoff = Utc::now() - ChronoDuration::hours(24);
        let dup: Option<String> = sqlx::query_scalar(
            "SELECT id FROM posts WHERE author_id = $1 AND body_sha256 = $2 AND deleted_at IS NULL AND created_at >= $3 LIMIT 1",
        )
        .bind(&user.id)
        .bind(hash)
        .bind(cutoff)
        .fetch_optional(state.pool())
        .await
        .ok()
        .flatten();
        if dup.is_some() {
            return api_error(
                StatusCode::CONFLICT,
                "CONFLICT",
                "Bạn đã tạo bài viết có nội dung trùng lặp trong 24 giờ qua.",
            );
        }
    }

    let cover_image_url = match body.get("coverImageUrl").and_then(|v| v.as_str()) {
        Some(raw) if !raw.trim().is_empty() => match sanitize_safe_url(raw) {
            Some(u) => Some(u),
            None => {
                return api_error(
                    StatusCode::BAD_REQUEST,
                    "VALIDATION_ERROR",
                    "Đường dẫn ảnh bìa không hợp lệ.",
                );
            }
        },
        _ => None,
    };

    let trip_id = body
        .get("tripId")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let region_id = body
        .get("regionId")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let post_kind = body
        .get("postKind")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| {
            if trip_id.is_some() {
                "trip_share".to_string()
            } else {
                "place_story".to_string()
            }
        });
    let visibility = body
        .get("visibility")
        .and_then(|v| v.as_str())
        .unwrap_or("public")
        .to_string();
    let hide_costs = body
        .get("hideCosts")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);

    let base_slug = slugify_vi(&title, "bai-viet");
    let slug = format!("{base_slug}-{}", random_hex(2));
    let id = Uuid::new_v4().to_string();
    let now = Utc::now();
    let search_text = normalize_vi(&format!("{title} {excerpt} {plain_text}"));

    let inserted = sqlx::query(
        r#"
        INSERT INTO posts (
            id, author_id, trip_id, region_id, post_kind, cover_image_url,
            slug, title, excerpt, content_json, plain_text, search_text,
            body_sha256, status, version, visibility, hide_costs, created_at, updated_at
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, 'draft', 1, $14, $15, $16, $16)
        RETURNING id
        "#,
    )
    .bind(&id)
    .bind(&user.id)
    .bind(&trip_id)
    .bind(&region_id)
    .bind(&post_kind)
    .bind(&cover_image_url)
    .bind(&slug)
    .bind(&title)
    .bind(&excerpt)
    .bind(&content_json)
    .bind(&plain_text)
    .bind(&search_text)
    .bind(&body_sha)
    .bind(&visibility)
    .bind(hide_costs)
    .bind(now)
    .fetch_one(state.pool())
    .await;

    if inserted.is_err() {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Không thể tạo bài viết.",
        );
    }

    let detail = load_post_detail_json(&state, Some(&user), &id).await;
    match detail {
        Ok(post_val) => {
            let mut res = api_json(StatusCode::CREATED, json!({ "post": post_val }));
            apply_rate_limit_headers(res.headers_mut(), 30, rl.0, rl.1);
            res
        }
        Err(res) => attach_rl(res, 300, rl),
    }
}

// ---------------------------------------------------------------------------
// 4. POST /api/posts/from-trip
// ---------------------------------------------------------------------------
async fn handle_posts_from_trip(req: Request) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    if let Err(res) = check_csrf(&headers, &Method::POST, &state.config.web_app_url) {
        return res;
    }
    let rl = match enforce_rate_limit(&state, "post.create_from_trip", &headers, 20, 3600).await {
        Ok(r) => r,
        Err(res) => return res,
    };
    let user = match require_auth(&state, &headers).await {
        Ok(u) => u,
        Err(res) => return res,
    };
    if let Err(res) = assert_verified_user(&user) {
        return res;
    }

    let body = match read_json_body(req, DEFAULT_MAX_JSON_BYTES).await {
        Ok(b) => b,
        Err(res) => return res,
    };

    let trip_id = body
        .get("tripId")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if trip_id.is_empty() {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Vui lòng chọn chuyến đi hợp lệ.",
        );
    }

    let trip_row = sqlx::query(
        "SELECT id, owner_id, name, visibility, purpose, budget, hide_costs_in_share FROM trips WHERE id = $1 AND deleted_at IS NULL LIMIT 1",
    )
    .bind(&trip_id)
    .fetch_optional(state.pool())
    .await
    .ok()
    .flatten();

    let Some(trip) = trip_row else {
        return api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Không tìm thấy chuyến đi đính kèm.",
        );
    };

    let trip_owner: String = trip.try_get("owner_id").unwrap_or_default();
    let trip_hide_costs: bool = trip.try_get("hide_costs_in_share").unwrap_or(true);
    let is_owner = trip_owner == user.id;
    let is_editor = if is_owner {
        true
    } else {
        let role: Option<String> = sqlx::query_scalar(
            "SELECT role FROM trip_members WHERE trip_id = $1 AND user_id = $2 LIMIT 1",
        )
        .bind(&trip_id)
        .bind(&user.id)
        .fetch_optional(state.pool())
        .await
        .ok()
        .flatten();
        matches!(role.as_deref(), Some("owner" | "editor"))
    };
    if !is_editor {
        return api_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Chỉ chủ chuyến đi hoặc thành viên có quyền chỉnh sửa mới được tạo bài viết từ chuyến đi này.",
        );
    }

    let trip_name: String = trip
        .try_get("name")
        .unwrap_or_else(|_| "Chuyến đi".to_string());
    let title = body
        .get("title")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("Nhật ký: {trip_name}"));
    let id = Uuid::new_v4().to_string();
    let slug = format!("{}-{}", slugify_vi(&title, "bai-viet"), random_hex(2));
    let now = Utc::now();
    let doc = json!({
        "type": "doc",
        "content": [
            { "type": "heading", "attrs": { "level": 2 }, "content": [{ "type": "text", "text": title }] },
            { "type": "paragraph", "content": [{ "type": "text", "text": format!("Chia sẻ lịch trình từ chuyến đi {trip_name}.") }] }
        ]
    });
    let plain_text = extract_plain_text_from_tiptap(&doc);
    let excerpt = body
        .get("excerpt")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| plain_text.chars().take(220).collect());
    let publish = body
        .get("publish")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let status = if publish { "published" } else { "draft" };
    let published_at: Option<DateTime<Utc>> = if publish { Some(now) } else { None };
    let search_text = normalize_vi(&format!("{title} {excerpt} {plain_text}"));
    let requested_hide_costs = body
        .get("hideCosts")
        .and_then(|v| v.as_bool())
        .unwrap_or(trip_hide_costs);
    let hide_costs = if is_owner {
        requested_hide_costs
    } else {
        trip_hide_costs || requested_hide_costs
    };

    let res_insert = sqlx::query(
        r#"
        INSERT INTO posts (
            id, author_id, trip_id, post_kind, purpose, slug, title, excerpt,
            content_json, plain_text, search_text, status, version, visibility,
            hide_costs, published_at, created_at, updated_at
        )
        VALUES ($1, $2, $3, 'trip_share', $4, $5, $6, $7, $8, $9, $10, $11, 1, 'public', $12, $13, $14, $14)
        "#,
    )
    .bind(&id)
    .bind(&user.id)
    .bind(&trip_id)
    .bind(trip.try_get::<Option<String>, _>("purpose").ok().flatten())
    .bind(&slug)
    .bind(&title)
    .bind(&excerpt)
    .bind(&doc)
    .bind(&plain_text)
    .bind(&search_text)
    .bind(status)
    .bind(hide_costs)
    .bind(published_at)
    .bind(now)
    .execute(state.pool())
    .await;

    if res_insert.is_err() {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Không thể tạo bản nháp từ chuyến đi.",
        );
    }

    match load_post_detail_json(&state, Some(&user), &id).await {
        Ok(post_val) => {
            let mut res = api_json(
                StatusCode::CREATED,
                json!({ "post": post_val, "published": publish }),
            );
            apply_rate_limit_headers(res.headers_mut(), 20, rl.0, rl.1);
            res
        }
        Err(res) => attach_rl(res, 300, rl),
    }
}

// ---------------------------------------------------------------------------
// 5. GET / PATCH / DELETE /api/posts/[slug]
// ---------------------------------------------------------------------------
async fn load_post_row(
    state: &AppState,
    slug_or_id: &str,
) -> Result<sqlx::postgres::PgRow, Response> {
    let row = sqlx::query(
        r#"
        SELECT
            p.*,
            u.username AS author_username,
            u.display_name AS author_display_name,
            u.avatar_url AS author_avatar_url,
            r.name AS region_name
        FROM posts p
        LEFT JOIN users u ON u.id = p.author_id
        LEFT JOIN regions r ON r.id = p.region_id
        WHERE (p.slug = $1 OR p.id = $1) AND p.deleted_at IS NULL
        LIMIT 1
        "#,
    )
    .bind(slug_or_id)
    .fetch_optional(state.pool())
    .await
    .ok()
    .flatten();

    row.ok_or_else(|| {
        api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Không tìm thấy bài viết.",
        )
    })
}

fn can_read_post(
    viewer: Option<&AuthUser>,
    author_id: &str,
    status: &str,
    visibility: &str,
) -> bool {
    if status == "published" && visibility == "public" {
        return true;
    }
    let Some(u) = viewer else {
        return false;
    };
    u.id == author_id || is_moderator_or_admin(u)
}

async fn load_post_detail_json(
    state: &AppState,
    viewer: Option<&AuthUser>,
    slug_or_id: &str,
) -> Result<Value, Response> {
    let r = load_post_row(state, slug_or_id).await?;
    let id: String = r.try_get("id").unwrap_or_default();
    let author_id: String = r.try_get("author_id").unwrap_or_default();
    let status: String = r.try_get("status").unwrap_or_else(|_| "draft".to_string());
    let visibility: String = r
        .try_get("visibility")
        .unwrap_or_else(|_| "public".to_string());

    if !can_read_post(viewer, &author_id, &status, &visibility) {
        return Err(api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Không tìm thấy bài viết.",
        ));
    }

    let tags_map = fetch_tags_for_posts(state, std::slice::from_ref(&id)).await;
    let post_tags = tags_map.get(&id).cloned().unwrap_or_default();

    let (liked_by_me, bookmarked_by_me) = if let Some(v) = viewer {
        let liked: bool = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM post_likes WHERE post_id = $1 AND user_id = $2",
        )
        .bind(&id)
        .bind(&v.id)
        .fetch_one(state.pool())
        .await
        .unwrap_or(0)
            > 0;
        let bookmarked: bool = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM post_bookmarks WHERE post_id = $1 AND user_id = $2",
        )
        .bind(&id)
        .bind(&v.id)
        .fetch_one(state.pool())
        .await
        .unwrap_or(0)
            > 0;
        (liked, bookmarked)
    } else {
        (false, false)
    };

    let comment_rows = sqlx::query(
        r#"
        SELECT c.id, c.post_id, c.body, c.created_at, u.id AS author_id, u.username, u.display_name, u.avatar_url
        FROM post_comments c
        INNER JOIN users u ON u.id = c.author_id
        WHERE c.post_id = $1 AND c.deleted_at IS NULL
        ORDER BY c.created_at ASC
        LIMIT 50
        "#,
    )
    .bind(&id)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default();

    let comments: Vec<Value> = comment_rows
        .into_iter()
        .map(|c| {
            let c_author_id: String = c.try_get("author_id").unwrap_or_default();
            let c_username: String = c.try_get("username").unwrap_or_default();
            let c_display: String = c
                .try_get::<Option<String>, _>("display_name")
                .ok()
                .flatten()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| c_username.clone());
            let can_del = viewer.is_some_and(|v| {
                v.id == c_author_id || v.id == author_id || is_moderator_or_admin(v)
            });
            json!({
                "id": c.try_get::<String, _>("id").unwrap_or_default(),
                "postId": c.try_get::<String, _>("post_id").unwrap_or_default(),
                "body": c.try_get::<String, _>("body").unwrap_or_default(),
                "author": {
                    "id": c_author_id,
                    "username": c_username,
                    "displayName": c_display,
                    "avatarUrl": c.try_get::<Option<String>, _>("avatar_url").ok().flatten(),
                },
                "canDelete": can_del,
                "createdAt": c.try_get::<DateTime<Utc>, _>("created_at").unwrap_or_else(|_| Utc::now()).to_rfc3339(),
            })
        })
        .collect();

    let linked_places_rows = sqlx::query(
        r#"
        SELECT pl.id, pl.name, pl.area, pl.category, pl.map_query
        FROM post_places pp
        INNER JOIN places pl ON pl.id = pp.place_id
        WHERE pp.post_id = $1
        "#,
    )
    .bind(&id)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default();

    let linked_places: Vec<Value> = linked_places_rows
        .into_iter()
        .map(|p| {
            json!({
                "id": p.try_get::<String, _>("id").unwrap_or_default(),
                "name": p.try_get::<String, _>("name").unwrap_or_default(),
                "area": p.try_get::<String, _>("area").unwrap_or_default(),
                "category": p.try_get::<String, _>("category").unwrap_or_default(),
                "mapQuery": p.try_get::<Option<String>, _>("map_query").ok().flatten(),
            })
        })
        .collect();

    let cover_photo_id: Option<String> = r.try_get("cover_photo_id").ok().flatten();
    let cover_image_url: Option<String> = r
        .try_get::<Option<String>, _>("cover_image_url")
        .ok()
        .flatten()
        .or_else(|| {
            cover_photo_id
                .as_ref()
                .map(|pid| format!("/api/media/{pid}?variant=full"))
        });
    let plain_text: String = r.try_get("plain_text").unwrap_or_default();
    let hide_costs: bool = r.try_get("hide_costs").unwrap_or(true);
    let author_username: String = r
        .try_get::<Option<String>, _>("author_username")
        .ok()
        .flatten()
        .unwrap_or_else(|| "user".to_string());
    let author_display: String = r
        .try_get::<Option<String>, _>("author_display_name")
        .ok()
        .flatten()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| author_username.clone());
    let published_at: Option<DateTime<Utc>> = r.try_get("published_at").ok().flatten();
    let created_at: DateTime<Utc> = r.try_get("created_at").unwrap_or_else(|_| Utc::now());
    let updated_at: DateTime<Utc> = r.try_get("updated_at").unwrap_or_else(|_| Utc::now());
    let can_edit = viewer.is_some_and(|v| v.id == author_id || is_moderator_or_admin(v));

    Ok(json!({
        "id": id,
        "slug": r.try_get::<String, _>("slug").unwrap_or_default(),
        "title": r.try_get::<String, _>("title").unwrap_or_default(),
        "excerpt": r.try_get::<String, _>("excerpt").unwrap_or_default(),
        "coverPhotoId": cover_photo_id,
        "coverImageUrl": cover_image_url,
        "regionId": r.try_get::<Option<String>, _>("region_id").ok().flatten(),
        "regionName": r.try_get::<Option<String>, _>("region_name").ok().flatten(),
        "tripId": r.try_get::<Option<String>, _>("trip_id").ok().flatten(),
        "postKind": r.try_get::<String, _>("post_kind").unwrap_or_else(|_| "place_story".to_string()),
        "purpose": r.try_get::<Option<String>, _>("purpose").ok().flatten(),
        "primaryPlaceId": r.try_get::<Option<String>, _>("primary_place_id").ok().flatten(),
        "durationDays": r.try_get::<Option<i32>, _>("duration_days").ok().flatten(),
        "budgetMinVnd": if hide_costs { None } else { r.try_get::<Option<i32>, _>("budget_min_vnd").ok().flatten() },
        "budgetMaxVnd": if hide_costs { None } else { r.try_get::<Option<i32>, _>("budget_max_vnd").ok().flatten() },
        "hotScore": r.try_get::<i32, _>("hot_score").unwrap_or(0),
        "status": status,
        "visibility": visibility,
        "version": r.try_get::<i32, _>("version").unwrap_or(1),
        "reviewedBy": r.try_get::<Option<String>, _>("reviewed_by").ok().flatten(),
        "reviewNote": r.try_get::<Option<String>, _>("review_note").ok().flatten(),
        "likesCount": r.try_get::<i32, _>("likes_count").unwrap_or(0),
        "bookmarksCount": r.try_get::<i32, _>("bookmarks_count").unwrap_or(0),
        "commentsCount": r.try_get::<i32, _>("comments_count").unwrap_or(0),
        "readTimeMinutes": estimate_read_time_minutes(&plain_text),
        "author": {
            "id": author_id,
            "username": author_username,
            "displayName": author_display,
            "avatarUrl": r.try_get::<Option<String>, _>("author_avatar_url").ok().flatten(),
        },
        "tags": post_tags,
        "contentJson": r.try_get::<Value, _>("content_json").unwrap_or_else(|_| json!({ "type": "doc", "content": [] })),
        "hideCosts": hide_costs,
        "toc": [],
        "likedByMe": liked_by_me,
        "bookmarkedByMe": bookmarked_by_me,
        "canEdit": can_edit,
        "linkedPlaces": linked_places,
        "linkedTrip": null,
        "relatedPosts": [],
        "comments": comments,
        "publishedAt": published_at.map(|d| d.to_rfc3339()),
        "createdAt": created_at.to_rfc3339(),
        "updatedAt": updated_at.to_rfc3339(),
    }))
}

async fn handle_post_detail(params: HashMap<String, String>, req: Request) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    let rl = match enforce_rate_limit(&state, "post.detail", &headers, 300, 60).await {
        Ok(r) => r,
        Err(res) => return res,
    };
    let slug = extract_param(&params, "slug", &req, 0);
    let viewer = authenticate_request(&state, &headers).await;
    match load_post_detail_json(&state, viewer.as_ref(), &slug).await {
        Ok(post) => {
            let mut res = api_json(StatusCode::OK, json!({ "post": post }));
            apply_rate_limit_headers(res.headers_mut(), 300, rl.0, rl.1);
            res
        }
        Err(res) => attach_rl(res, 300, rl),
    }
}

async fn handle_post_update(params: HashMap<String, String>, req: Request) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    if let Err(res) = check_csrf(&headers, &Method::PATCH, &state.config.web_app_url) {
        return res;
    }
    let rl = match enforce_rate_limit(&state, "post.update", &headers, 60, 3600).await {
        Ok(r) => r,
        Err(res) => return res,
    };
    let user = match require_auth(&state, &headers).await {
        Ok(u) => u,
        Err(res) => return res,
    };
    if let Err(res) = assert_verified_user(&user) {
        return res;
    }
    let slug = extract_param(&params, "slug", &req, 0);
    let body = match read_json_body(req, POST_MAX_JSON_BYTES).await {
        Ok(b) => b,
        Err(res) => return res,
    };
    if let Err(res) = assert_no_sensitive_fields(
        &body,
        &[
            "role",
            "ownerId",
            "authorId",
            "reviewedBy",
            "version",
            "status",
        ],
    ) {
        return res;
    }

    let existing = match load_post_row(&state, &slug).await {
        Ok(r) => r,
        Err(res) => return res,
    };
    let post_id: String = existing.try_get("id").unwrap_or_default();
    let author_id: String = existing.try_get("author_id").unwrap_or_default();
    if author_id != user.id && !is_moderator_or_admin(&user) {
        return api_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Chỉ tác giả mới có quyền chỉnh sửa bài viết này.",
        );
    }

    let title = body
        .get("title")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| existing.try_get("title").unwrap_or_default());
    let content_json = body.get("contentJson").cloned().unwrap_or_else(|| {
        existing
            .try_get("content_json")
            .unwrap_or_else(|_| json!({}))
    });
    let plain_text = extract_plain_text_from_tiptap(&content_json);
    let excerpt = body
        .get("excerpt")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| existing.try_get("excerpt").unwrap_or_default());
    let visibility = body
        .get("visibility")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| {
            existing
                .try_get("visibility")
                .unwrap_or_else(|_| "public".to_string())
        });
    let hide_costs = body
        .get("hideCosts")
        .and_then(|v| v.as_bool())
        .unwrap_or_else(|| existing.try_get("hide_costs").unwrap_or(true));
    let search_text = normalize_vi(&format!("{title} {excerpt} {plain_text}"));

    let _ = sqlx::query(
        r#"
        UPDATE posts
        SET title = $1, excerpt = $2, content_json = $3, plain_text = $4, search_text = $5,
            visibility = $6, hide_costs = $7, version = version + 1, updated_at = $8
        WHERE id = $9
        "#,
    )
    .bind(&title)
    .bind(&excerpt)
    .bind(&content_json)
    .bind(&plain_text)
    .bind(&search_text)
    .bind(&visibility)
    .bind(hide_costs)
    .bind(Utc::now())
    .bind(&post_id)
    .execute(state.pool())
    .await;

    match load_post_detail_json(&state, Some(&user), &post_id).await {
        Ok(post) => {
            let mut res = api_json(StatusCode::OK, json!({ "post": post }));
            apply_rate_limit_headers(res.headers_mut(), 60, rl.0, rl.1);
            res
        }
        Err(res) => attach_rl(res, 300, rl),
    }
}

async fn handle_post_delete(params: HashMap<String, String>, req: Request) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    if let Err(res) = check_csrf(&headers, &Method::DELETE, &state.config.web_app_url) {
        return res;
    }
    let rl = match enforce_rate_limit(&state, "post.delete", &headers, 30, 3600).await {
        Ok(r) => r,
        Err(res) => return res,
    };
    let user = match require_auth(&state, &headers).await {
        Ok(u) => u,
        Err(res) => return res,
    };
    if let Err(res) = assert_verified_user(&user) {
        return res;
    }

    let slug = extract_param(&params, "slug", &req, 0);
    let existing = match load_post_row(&state, &slug).await {
        Ok(r) => r,
        Err(res) => return res,
    };
    let post_id: String = existing.try_get("id").unwrap_or_default();
    let author_id: String = existing.try_get("author_id").unwrap_or_default();
    if author_id != user.id && !is_moderator_or_admin(&user) {
        return api_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Chỉ tác giả mới có quyền chỉnh sửa bài viết này.",
        );
    }

    let _ = sqlx::query("UPDATE posts SET deleted_at = $1, updated_at = $1 WHERE id = $2")
        .bind(Utc::now())
        .bind(&post_id)
        .execute(state.pool())
        .await;

    let mut res = api_json(StatusCode::OK, json!({ "deleted": true }));
    apply_rate_limit_headers(res.headers_mut(), 30, rl.0, rl.1);
    res
}

// ---------------------------------------------------------------------------
// 6. POST /api/posts/[slug]/bookmark & /like
// ---------------------------------------------------------------------------
async fn handle_post_bookmark(params: HashMap<String, String>, req: Request) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    if let Err(res) = check_csrf(&headers, &Method::POST, &state.config.web_app_url) {
        return res;
    }
    let rl = match enforce_rate_limit(&state, "post.bookmark.toggle", &headers, 120, 60).await {
        Ok(r) => r,
        Err(res) => return res,
    };
    let user = match require_auth(&state, &headers).await {
        Ok(u) => u,
        Err(res) => return res,
    };
    if let Err(res) = assert_verified_user(&user) {
        return res;
    }

    let slug = extract_param(&params, "slug", &req, 1);
    let post = match load_post_row(&state, &slug).await {
        Ok(r) => r,
        Err(res) => return res,
    };
    let post_id: String = post.try_get("id").unwrap_or_default();
    let author_id: String = post.try_get("author_id").unwrap_or_default();
    let status: String = post.try_get("status").unwrap_or_default();
    let visibility: String = post.try_get("visibility").unwrap_or_default();
    if !can_read_post(Some(&user), &author_id, &status, &visibility) {
        return api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Không tìm thấy bài viết.",
        );
    }

    let exists: bool = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM post_bookmarks WHERE post_id = $1 AND user_id = $2",
    )
    .bind(&post_id)
    .bind(&user.id)
    .fetch_one(state.pool())
    .await
    .unwrap_or(0)
        > 0;

    let bookmarked = if exists {
        let _ = sqlx::query("DELETE FROM post_bookmarks WHERE post_id = $1 AND user_id = $2")
            .bind(&post_id)
            .bind(&user.id)
            .execute(state.pool())
            .await;
        false
    } else {
        let _ = sqlx::query(
            "INSERT INTO post_bookmarks (post_id, user_id) VALUES ($1, $2) ON CONFLICT DO NOTHING",
        )
        .bind(&post_id)
        .bind(&user.id)
        .execute(state.pool())
        .await;
        true
    };

    let bookmarks_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM post_bookmarks WHERE post_id = $1")
            .bind(&post_id)
            .fetch_one(state.pool())
            .await
            .unwrap_or(0);
    let _ = sqlx::query(
        "UPDATE posts SET bookmarks_count = $1, hot_score = (likes_count * 3 + $1 * 2 + comments_count * 2) WHERE id = $2",
    )
    .bind(bookmarks_count as i32)
    .bind(&post_id)
    .execute(state.pool())
    .await;

    let mut res = api_json(
        StatusCode::OK,
        json!({ "bookmarked": bookmarked, "bookmarksCount": bookmarks_count }),
    );
    apply_rate_limit_headers(res.headers_mut(), 120, rl.0, rl.1);
    res
}

async fn handle_post_like(params: HashMap<String, String>, req: Request) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    if let Err(res) = check_csrf(&headers, &Method::POST, &state.config.web_app_url) {
        return res;
    }
    let rl = match enforce_rate_limit(&state, "post.like.toggle", &headers, 120, 60).await {
        Ok(r) => r,
        Err(res) => return res,
    };
    let user = match require_auth(&state, &headers).await {
        Ok(u) => u,
        Err(res) => return res,
    };
    if let Err(res) = assert_verified_user(&user) {
        return res;
    }

    let slug = extract_param(&params, "slug", &req, 1);
    let post = match load_post_row(&state, &slug).await {
        Ok(r) => r,
        Err(res) => return res,
    };
    let post_id: String = post.try_get("id").unwrap_or_default();
    let author_id: String = post.try_get("author_id").unwrap_or_default();
    let status: String = post.try_get("status").unwrap_or_default();
    let visibility: String = post.try_get("visibility").unwrap_or_default();
    if !can_read_post(Some(&user), &author_id, &status, &visibility) {
        return api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Không tìm thấy bài viết.",
        );
    }

    let exists: bool = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM post_likes WHERE post_id = $1 AND user_id = $2",
    )
    .bind(&post_id)
    .bind(&user.id)
    .fetch_one(state.pool())
    .await
    .unwrap_or(0)
        > 0;

    let liked = if exists {
        let _ = sqlx::query("DELETE FROM post_likes WHERE post_id = $1 AND user_id = $2")
            .bind(&post_id)
            .bind(&user.id)
            .execute(state.pool())
            .await;
        false
    } else {
        let _ = sqlx::query(
            "INSERT INTO post_likes (post_id, user_id) VALUES ($1, $2) ON CONFLICT DO NOTHING",
        )
        .bind(&post_id)
        .bind(&user.id)
        .execute(state.pool())
        .await;
        true
    };

    let likes_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM post_likes WHERE post_id = $1")
        .bind(&post_id)
        .fetch_one(state.pool())
        .await
        .unwrap_or(0);
    let _ = sqlx::query(
        "UPDATE posts SET likes_count = $1, hot_score = ($1 * 3 + bookmarks_count * 2 + comments_count * 2) WHERE id = $2",
    )
    .bind(likes_count as i32)
    .bind(&post_id)
    .execute(state.pool())
    .await;

    let mut res = api_json(
        StatusCode::OK,
        json!({ "liked": liked, "likesCount": likes_count }),
    );
    apply_rate_limit_headers(res.headers_mut(), 120, rl.0, rl.1);
    res
}

// ---------------------------------------------------------------------------
// 7. POST /api/posts/[slug]/moderation
// ---------------------------------------------------------------------------
async fn handle_post_moderation(params: HashMap<String, String>, req: Request) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    if let Err(res) = check_csrf(&headers, &Method::POST, &state.config.web_app_url) {
        return res;
    }
    let rl =
        match enforce_rate_limit(&state, "post.moderation.transition", &headers, 60, 3600).await {
            Ok(r) => r,
            Err(res) => return res,
        };
    let user = match require_auth(&state, &headers).await {
        Ok(u) => u,
        Err(res) => return res,
    };
    if let Err(res) = assert_verified_user(&user) {
        return res;
    }

    let slug = extract_param(&params, "slug", &req, 1);
    let body = match read_json_body(req, DEFAULT_MAX_JSON_BYTES).await {
        Ok(b) => b,
        Err(res) => return res,
    };

    let event = body.get("event").and_then(|v| v.as_str()).unwrap_or("");
    if event == "submit"
        && body.get("acceptedPostingPolicy").and_then(|v| v.as_bool()) != Some(true)
    {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Bạn cần xác nhận tuân thủ Quy tắc đăng bài trước khi gửi duyệt.",
        );
    }

    let post = match load_post_row(&state, &slug).await {
        Ok(r) => r,
        Err(res) => return res,
    };
    let post_id: String = post.try_get("id").unwrap_or_default();
    let author_id: String = post.try_get("author_id").unwrap_or_default();
    let current_status: String = post
        .try_get("status")
        .unwrap_or_else(|_| "draft".to_string());
    let current_version: i32 = post.try_get("version").unwrap_or(1);

    let next_status = match (current_status.as_str(), event) {
        ("draft", "submit") => "pending_review",
        ("pending_review", "approve") => "approved",
        ("pending_review", "approve_and_publish") => "published",
        ("pending_review", "reject") => "rejected",
        ("approved", "publish") => "published",
        ("rejected", "revise") => "draft",
        ("published", "unpublish") => "archived",
        _ => {
            return api_error(
                StatusCode::CONFLICT,
                "CONFLICT",
                "Không thể chuyển trạng thái bài viết theo thao tác này.",
            );
        }
    };

    if matches!(event, "submit" | "revise" | "unpublish") {
        if author_id != user.id && !is_moderator_or_admin(&user) {
            return api_error(
                StatusCode::FORBIDDEN,
                "FORBIDDEN",
                "Chỉ tác giả mới có quyền thực hiện thao tác này.",
            );
        }
    } else if !is_moderator_or_admin(&user) {
        return api_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Chỉ quản trị viên hoặc điều phối viên mới được duyệt bài.",
        );
    }

    if let Some(v) = body.get("version").and_then(|v| v.as_i64())
        && v as i32 != current_version
    {
        return api_error(
            StatusCode::CONFLICT,
            "VERSION_CONFLICT",
            "Bài viết đã được cập nhật bởi phiên khác. Vui lòng tải lại.",
        );
    }

    let note = body
        .get("note")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string());
    let now = Utc::now();
    let published_at = if next_status == "published" {
        Some(now)
    } else {
        None
    };

    let _ = sqlx::query(
        r#"
        UPDATE posts
        SET status = $1, version = version + 1,
            reviewed_by = CASE WHEN $2 THEN $3 ELSE reviewed_by END,
            reviewed_at = CASE WHEN $2 THEN $4 ELSE reviewed_at END,
            review_note = COALESCE($5, review_note),
            published_at = COALESCE($6, published_at),
            updated_at = $4
        WHERE id = $7
        "#,
    )
    .bind(next_status)
    .bind(is_moderator_or_admin(&user))
    .bind(&user.id)
    .bind(now)
    .bind(&note)
    .bind(published_at)
    .bind(&post_id)
    .execute(state.pool())
    .await;

    match load_post_detail_json(&state, Some(&user), &post_id).await {
        Ok(updated) => {
            let mut res = api_json(StatusCode::OK, json!({ "post": updated }));
            apply_rate_limit_headers(res.headers_mut(), 60, rl.0, rl.1);
            res
        }
        Err(res) => attach_rl(res, 300, rl),
    }
}

// ---------------------------------------------------------------------------
// 8. GET /api/posts/[slug]/og
// ---------------------------------------------------------------------------
async fn handle_post_og(params: HashMap<String, String>, req: Request) -> Response {
    let state = get_state().await;
    let slug_param = extract_param(&params, "slug", &req, 1);
    let post = match load_post_row(&state, &slug_param).await {
        Ok(r) => r,
        Err(res) => return res,
    };
    let status: String = post.try_get("status").unwrap_or_default();
    let visibility: String = post.try_get("visibility").unwrap_or_default();
    if status != "published" || visibility != "public" {
        return api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Bài viết chưa xuất bản.",
        );
    }

    let canonical_slug: String = post
        .try_get("slug")
        .ok()
        .filter(|s: &String| !s.is_empty())
        .unwrap_or(slug_param);
    let version: i32 = post.try_get("version").unwrap_or(1);
    let etag = format!("\"og-{canonical_slug}-v{version}\"");

    if let Some(inm) = req
        .headers()
        .get(HeaderName::from_static("if-none-match"))
        .and_then(|v| v.to_str().ok())
    {
        let matched = inm.split(',').any(|candidate| {
            let trimmed = candidate.trim().trim_start_matches("W/").trim();
            trimmed == "*" || trimmed == etag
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

    let title: String = post.try_get("title").unwrap_or_default();
    let excerpt_raw: String = post
        .try_get::<Option<String>, _>("excerpt")
        .ok()
        .flatten()
        .unwrap_or_default();
    let plain_text: String = post
        .try_get::<Option<String>, _>("plain_text")
        .ok()
        .flatten()
        .unwrap_or_default();
    let excerpt = if excerpt_raw.trim().is_empty() {
        plain_text
    } else {
        excerpt_raw
    };
    let author_display: String = post
        .try_get::<Option<String>, _>("author_display_name")
        .ok()
        .flatten()
        .unwrap_or_default();
    let author_user: String = post
        .try_get::<Option<String>, _>("author_username")
        .ok()
        .flatten()
        .unwrap_or_default();
    let author = if author_display.trim().is_empty() {
        author_user
    } else {
        author_display
    };
    let region: String = post
        .try_get::<Option<String>, _>("region_name")
        .ok()
        .flatten()
        .unwrap_or_default();
    let kind: String = post
        .try_get("post_kind")
        .unwrap_or_else(|_| "place_story".to_string());

    let png_bytes = match crate::services::media::get_or_render_og_card(
        &canonical_slug,
        version,
        crate::services::media::OgCardInput {
            title,
            excerpt,
            author,
            region,
            kind,
        },
    )
    .await
    {
        Ok(bytes) => (*bytes).clone(),
        Err(err) => {
            tracing::error!("OG card render failed for {canonical_slug}: {err}");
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

// ---------------------------------------------------------------------------
// 9. POST /api/posts/[slug]/fork-trip
// ---------------------------------------------------------------------------
async fn handle_post_fork_trip(params: HashMap<String, String>, req: Request) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    if let Err(res) = check_csrf(&headers, &Method::POST, &state.config.web_app_url) {
        return res;
    }
    let rl = match enforce_rate_limit(&state, "post.fork_trip", &headers, 30, 60).await {
        Ok(r) => r,
        Err(res) => return res,
    };
    let user = match require_auth(&state, &headers).await {
        Ok(u) => u,
        Err(res) => return res,
    };
    if let Err(res) = assert_verified_user(&user) {
        return res;
    }

    let slug = extract_param(&params, "slug", &req, 1);
    let post = sqlx::query(
        "SELECT id, trip_id, hide_costs FROM posts WHERE slug = $1 AND status = 'published' AND deleted_at IS NULL LIMIT 1",
    )
    .bind(&slug)
    .fetch_optional(state.pool())
    .await
    .ok()
    .flatten();

    let Some(post_row) = post else {
        return api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Bài viết này không đính kèm lịch trình có thể sao chép.",
        );
    };
    let Some(source_trip_id) = post_row
        .try_get::<Option<String>, _>("trip_id")
        .ok()
        .flatten()
    else {
        return api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Bài viết này không đính kèm lịch trình có thể sao chép.",
        );
    };

    let source_trip = sqlx::query(
        "SELECT id, owner_id, name, visibility, purpose, budget, hide_costs_in_share, start_date, end_date FROM trips WHERE id = $1 AND deleted_at IS NULL LIMIT 1",
    )
    .bind(&source_trip_id)
    .fetch_optional(state.pool())
    .await
    .ok()
    .flatten();

    let Some(trip) = source_trip else {
        return api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Không tìm thấy lịch trình gốc.",
        );
    };

    let trip_vis: String = trip
        .try_get("visibility")
        .unwrap_or_else(|_| "private".to_string());
    let trip_owner: String = trip.try_get("owner_id").unwrap_or_default();
    if trip_vis != "public" && trip_owner != user.id {
        return api_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Lịch trình này đang ở chế độ riêng tư và không thể sao chép.",
        );
    }

    let new_trip_id = Uuid::new_v4().to_string();
    let trip_name: String = trip
        .try_get("name")
        .unwrap_or_else(|_| "Chuyến đi".to_string());
    let forked_name = format!("{trip_name} (Bản sao)");
    let strip_costs = post_row.try_get::<bool, _>("hide_costs").unwrap_or(true)
        || trip
            .try_get::<bool, _>("hide_costs_in_share")
            .unwrap_or(false);
    let budget: Option<i32> = if strip_costs {
        None
    } else {
        trip.try_get("budget").ok().flatten()
    };
    let now = Utc::now();

    let insert_res = sqlx::query(
        r#"
        INSERT INTO trips (id, owner_id, name, visibility, purpose, budget, forked_from, created_at, updated_at)
        VALUES ($1, $2, $3, 'private', $4, $5, $6, $7, $7)
        "#,
    )
    .bind(&new_trip_id)
    .bind(&user.id)
    .bind(&forked_name)
    .bind(trip.try_get::<Option<String>, _>("purpose").ok().flatten())
    .bind(budget)
    .bind(&source_trip_id)
    .bind(now)
    .execute(state.pool())
    .await;

    if insert_res.is_err() {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Không thể sao chép lịch trình.",
        );
    }

    let _ = sqlx::query(
        "INSERT INTO trip_members (trip_id, user_id, role, joined_at) VALUES ($1, $2, 'owner', $3) ON CONFLICT DO NOTHING",
    )
    .bind(&new_trip_id)
    .bind(&user.id)
    .bind(now)
    .execute(state.pool())
    .await;

    let mut res = api_json(
        StatusCode::CREATED,
        json!({
            "trip": {
                "id": new_trip_id,
                "name": forked_name,
                "ownerId": user.id,
                "visibility": "private",
                "forkedFrom": source_trip_id,
                "budget": budget,
                "createdAt": now.to_rfc3339(),
                "updatedAt": now.to_rfc3339(),
            },
            "copiedPrivatePlacesCount": 0,
        }),
    );
    apply_rate_limit_headers(res.headers_mut(), 30, rl.0, rl.1);
    res
}

// ---------------------------------------------------------------------------
// 10. POST /api/posts/[slug]/comments & DELETE /api/posts/[slug]/comments/[commentId]
// ---------------------------------------------------------------------------
async fn handle_post_comment_create(params: HashMap<String, String>, req: Request) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    if let Err(res) = check_csrf(&headers, &Method::POST, &state.config.web_app_url) {
        return res;
    }
    let rl = match enforce_rate_limit(&state, "post.comments.create", &headers, 20, 600).await {
        Ok(r) => r,
        Err(res) => return res,
    };
    let user = match require_auth(&state, &headers).await {
        Ok(u) => u,
        Err(res) => return res,
    };
    if let Err(res) = assert_verified_user(&user) {
        return res;
    }

    let slug = extract_param(&params, "slug", &req, 1);
    let body = match read_json_body(req, DEFAULT_MAX_JSON_BYTES).await {
        Ok(b) => b,
        Err(res) => return res,
    };
    let comment_body = body
        .get("body")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if comment_body.is_empty() || comment_body.chars().count() > 2000 {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Nội dung bình luận cần từ 1 đến 2000 ký tự.",
        );
    }
    if count_urls_in_text(&comment_body) > MAX_COMMENT_URLS {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Bình luận chỉ được chứa tối đa 2 liên kết để chống tin rác.",
        );
    }

    let post = match load_post_row(&state, &slug).await {
        Ok(r) => r,
        Err(res) => return res,
    };
    let post_id: String = post.try_get("id").unwrap_or_default();
    let author_id: String = post.try_get("author_id").unwrap_or_default();
    let status: String = post.try_get("status").unwrap_or_default();
    let visibility: String = post.try_get("visibility").unwrap_or_default();
    if !can_read_post(Some(&user), &author_id, &status, &visibility) {
        return api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Không tìm thấy bài viết.",
        );
    }

    let comment_id = Uuid::new_v4().to_string();
    let now = Utc::now();
    let _ = sqlx::query(
        "INSERT INTO post_comments (id, post_id, author_id, body, created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $5)",
    )
    .bind(&comment_id)
    .bind(&post_id)
    .bind(&user.id)
    .bind(&comment_body)
    .bind(now)
    .execute(state.pool())
    .await;

    let cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM post_comments WHERE post_id = $1 AND deleted_at IS NULL",
    )
    .bind(&post_id)
    .fetch_one(state.pool())
    .await
    .unwrap_or(0);
    let _ = sqlx::query(
        "UPDATE posts SET comments_count = $1, hot_score = (likes_count * 3 + bookmarks_count * 2 + $1 * 2) WHERE id = $2",
    )
    .bind(cnt as i32)
    .bind(&post_id)
    .execute(state.pool())
    .await;

    let mut res = api_json(
        StatusCode::CREATED,
        json!({
            "comment": {
                "id": comment_id,
                "postId": post_id,
                "body": comment_body,
                "author": {
                    "id": user.id,
                    "username": user.email.split('@').next().unwrap_or("user"),
                    "displayName": user.display_name,
                    "avatarUrl": user.avatar_url,
                },
                "canDelete": true,
                "createdAt": now.to_rfc3339(),
            }
        }),
    );
    apply_rate_limit_headers(res.headers_mut(), 20, rl.0, rl.1);
    res
}

async fn handle_post_comment_delete(params: HashMap<String, String>, req: Request) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    if let Err(res) = check_csrf(&headers, &Method::DELETE, &state.config.web_app_url) {
        return res;
    }
    let rl = match enforce_rate_limit(&state, "post.comments.delete", &headers, 60, 3600).await {
        Ok(r) => r,
        Err(res) => return res,
    };
    let user = match require_auth(&state, &headers).await {
        Ok(u) => u,
        Err(res) => return res,
    };
    if let Err(res) = assert_verified_user(&user) {
        return res;
    }

    let slug = extract_param(&params, "slug", &req, 2);
    let comment_id = extract_param(&params, "commentId", &req, 0);
    let post = match load_post_row(&state, &slug).await {
        Ok(r) => r,
        Err(res) => return res,
    };
    let post_id: String = post.try_get("id").unwrap_or_default();
    let post_author_id: String = post.try_get("author_id").unwrap_or_default();

    let comment_author: Option<String> = sqlx::query_scalar(
        "SELECT author_id FROM post_comments WHERE id = $1 AND post_id = $2 AND deleted_at IS NULL LIMIT 1",
    )
    .bind(&comment_id)
    .bind(&post_id)
    .fetch_optional(state.pool())
    .await
    .ok()
    .flatten();

    let Some(c_author) = comment_author else {
        return api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Không tìm thấy bình luận.",
        );
    };

    if c_author != user.id && post_author_id != user.id && !is_moderator_or_admin(&user) {
        return api_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Bạn không có quyền xóa bình luận này.",
        );
    }

    let _ = sqlx::query("UPDATE post_comments SET deleted_at = $1, updated_at = $1 WHERE id = $2")
        .bind(Utc::now())
        .bind(&comment_id)
        .execute(state.pool())
        .await;

    let cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM post_comments WHERE post_id = $1 AND deleted_at IS NULL",
    )
    .bind(&post_id)
    .fetch_one(state.pool())
    .await
    .unwrap_or(0);
    let _ = sqlx::query(
        "UPDATE posts SET comments_count = $1, hot_score = (likes_count * 3 + bookmarks_count * 2 + $1 * 2) WHERE id = $2",
    )
    .bind(cnt as i32)
    .bind(&post_id)
    .execute(state.pool())
    .await;

    let mut res = api_json(StatusCode::OK, json!({ "deleted": true }));
    apply_rate_limit_headers(res.headers_mut(), 60, rl.0, rl.1);
    res
}

// ---------------------------------------------------------------------------
// 11. POST /api/feedback
// ---------------------------------------------------------------------------
async fn handle_feedback_create(req: Request) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    if let Err(res) = check_csrf(&headers, &Method::POST, &state.config.web_app_url) {
        return res;
    }
    let rl = match enforce_rate_limit(&state, "feedback.create", &headers, 5, 900).await {
        Ok(r) => r,
        Err(res) => return res,
    };

    let viewer = authenticate_request(&state, &headers).await;
    let body = match read_json_body(req, FEEDBACK_MAX_JSON_BYTES).await {
        Ok(b) => b,
        Err(res) => return res,
    };

    if let Some(hp) = body.get("hpWebsite").and_then(|v| v.as_str())
        && !hp.trim().is_empty()
    {
        let mut res = api_json(
            StatusCode::ACCEPTED,
            json!({ "ok": true, "message": "Cảm ơn bạn đã gửi phản hồi." }),
        );
        apply_rate_limit_headers(res.headers_mut(), 5, rl.0, rl.1);
        return res;
    }

    let fb_type = body
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("question")
        .trim()
        .to_string();
    if !matches!(
        fb_type.as_str(),
        "question" | "place_correction" | "feature_request" | "bug_report"
    ) {
        return validation_error_with_fields("Loại phản hồi không hợp lệ.", "type");
    }

    let subject = body
        .get("subject")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if subject.chars().count() < 5 {
        return validation_error_with_fields("Tiêu đề cần tối thiểu 5 ký tự.", "subject");
    }
    if subject.chars().count() > 140 {
        return validation_error_with_fields("Tiêu đề tối đa 140 ký tự.", "subject");
    }

    let fb_body = body
        .get("body")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if fb_body.chars().count() < 10 {
        return validation_error_with_fields(
            "Nội dung câu hỏi hoặc góp ý cần tối thiểu 10 ký tự.",
            "body",
        );
    }
    if fb_body.chars().count() > 3000 {
        return validation_error_with_fields("Nội dung tối đa 3000 ký tự.", "body");
    }

    let category = body
        .get("category")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| match fb_type.as_str() {
            "place_correction" => "place_data".to_string(),
            "bug_report" => "bug".to_string(),
            "feature_request" => "feature".to_string(),
            _ => "general".to_string(),
        });

    let priority = if fb_type == "bug_report" {
        "high"
    } else {
        "normal"
    };
    let sla_hours: i64 = if fb_type == "bug_report" { 12 } else { 24 };
    let now = Utc::now();
    let sla_due_at = now + ChronoDuration::hours(sla_hours);
    let id = short_prefixed_id("fb");
    let ticket_code = format!("FB-{}-{}", now.year(), random_hex(3).to_ascii_uppercase());

    let context_kind = body
        .get("context")
        .and_then(|c| c.get("kind"))
        .and_then(|v| v.as_str())
        .unwrap_or("general")
        .to_string();
    let page_path = body
        .get("context")
        .and_then(|c| c.get("pagePath"))
        .and_then(|v| v.as_str())
        .unwrap_or("/")
        .to_string();
    let context_entity_id = body
        .get("context")
        .and_then(|c| {
            c.get("placeId")
                .or_else(|| c.get("tripId"))
                .or_else(|| c.get("postId"))
        })
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    let tags: Vec<String> = body
        .get("tags")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty())
                .take(6)
                .collect()
        })
        .unwrap_or_default();
    let tags_json = json!(tags);

    let raw_lookup_token = if viewer.is_none() {
        Some(random_hex(24))
    } else {
        None
    };
    let lookup_token_hash = raw_lookup_token.as_ref().map(|t| sha256_hex(t));
    let guest_email = if viewer.is_none() {
        body.get("contactEmail")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    } else {
        None
    };
    let author_id = viewer.as_ref().map(|u| u.id.clone());

    let inserted = sqlx::query(
        r#"
        INSERT INTO feedback_tickets (
            id, ticket_code, type, status, priority, category, tags, subject, body,
            context_kind, context_entity_id, page_path, author_user_id,
            guest_contact_email, lookup_token_hash, sla_target_hours, sla_due_at,
            created_at, updated_at
        )
        VALUES ($1, $2, $3, 'new', $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $17)
        RETURNING id
        "#,
    )
    .bind(&id)
    .bind(&ticket_code)
    .bind(&fb_type)
    .bind(priority)
    .bind(&category)
    .bind(&tags_json)
    .bind(&subject)
    .bind(&fb_body)
    .bind(&context_kind)
    .bind(&context_entity_id)
    .bind(&page_path)
    .bind(&author_id)
    .bind(&guest_email)
    .bind(&lookup_token_hash)
    .bind(sla_hours as i32)
    .bind(sla_due_at)
    .bind(now)
    .fetch_one(state.pool())
    .await;

    if inserted.is_err() {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "SERVICE_UNAVAILABLE",
            "Không thể tạo phiếu phản hồi.",
        );
    }

    let msg_id = short_prefixed_id("fbm");
    let author_role = if viewer.is_some() { "user" } else { "guest" };
    let _ = sqlx::query(
        r#"
        INSERT INTO feedback_messages (id, ticket_id, author_user_id, author_role, visibility, body, created_at)
        VALUES ($1, $2, $3, $4, 'public', $5, $6)
        "#,
    )
    .bind(&msg_id)
    .bind(&id)
    .bind(&author_id)
    .bind(author_role)
    .bind(&fb_body)
    .bind(now)
    .execute(state.pool())
    .await;

    let ticket_summary = json!({
        "id": id,
        "ticketCode": ticket_code,
        "type": fb_type,
        "status": "new",
        "priority": priority,
        "category": category,
        "tags": tags,
        "subject": subject,
        "contextKind": context_kind,
        "contextEntityId": context_entity_id,
        "pagePath": page_path,
        "authorUserId": author_id,
        "hasGuestContactEmail": guest_email.is_some(),
        "assigneeId": null,
        "slaTargetHours": sla_hours,
        "slaDueAt": sla_due_at.to_rfc3339(),
        "slaBreached": false,
        "firstResponseAt": null,
        "resolvedAt": null,
        "promotedFaqId": null,
        "escalatedUgcReportId": null,
        "sourceUgcReportId": null,
        "publicMessageCount": 1,
        "createdAt": now.to_rfc3339(),
        "updatedAt": now.to_rfc3339(),
    });

    let mut payload = json!({ "ticket": ticket_summary });
    if let Some(tok) = raw_lookup_token {
        payload["lookupToken"] = json!(tok);
    }
    let mut res = api_json(StatusCode::CREATED, payload);
    apply_rate_limit_headers(res.headers_mut(), 5, rl.0, rl.1);
    res
}

// ---------------------------------------------------------------------------
// 12. GET /api/feedback/faqs
// ---------------------------------------------------------------------------
async fn handle_feedback_faqs(req: Request) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    let rl = match enforce_rate_limit(&state, "feedback.faq.read", &headers, 300, 60).await {
        Ok(r) => r,
        Err(res) => return res,
    };

    let q_map = parse_query_params(&req);
    let category = q_map
        .get("category")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let place_id = q_map
        .get("placeId")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let limit: i64 = match q_map
        .get("limit")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        Some(raw) => match raw.parse::<i64>() {
            Ok(v) if (1..=50).contains(&v) => v,
            _ => {
                return validation_error_with_fields(
                    "Giới hạn FAQ phải là số nguyên từ 1 đến 50.",
                    "limit",
                );
            }
        },
        None => 20,
    };

    let rows = sqlx::query(
        r#"
        SELECT id, source_ticket_id, place_id, category, tags, question, answer, published, created_at, updated_at
        FROM feedback_faq_items
        WHERE published = true
          AND ($1::text IS NULL OR category = $1)
          AND ($2::text IS NULL OR place_id = $2)
        ORDER BY updated_at DESC
        LIMIT $3
        "#,
    )
    .bind(&category)
    .bind(&place_id)
    .bind(limit)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default();

    let items: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            let tags_val: Value = r.try_get("tags").unwrap_or_else(|_| json!([]));
            json!({
                "id": r.try_get::<String, _>("id").unwrap_or_default(),
                "sourceTicketId": r.try_get::<Option<String>, _>("source_ticket_id").ok().flatten(),
                "placeId": r.try_get::<Option<String>, _>("place_id").ok().flatten(),
                "category": r.try_get::<String, _>("category").unwrap_or_else(|_| "general".to_string()),
                "tags": if tags_val.is_array() { tags_val } else { json!([]) },
                "question": r.try_get::<String, _>("question").unwrap_or_default(),
                "answer": r.try_get::<String, _>("answer").unwrap_or_default(),
                "published": r.try_get::<bool, _>("published").unwrap_or(true),
                "createdAt": r.try_get::<DateTime<Utc>, _>("created_at").unwrap_or_else(|_| Utc::now()).to_rfc3339(),
                "updatedAt": r.try_get::<DateTime<Utc>, _>("updated_at").unwrap_or_else(|_| Utc::now()).to_rfc3339(),
            })
        })
        .collect();

    let mut res = api_json(StatusCode::OK, json!({ "items": items }));
    apply_rate_limit_headers(res.headers_mut(), 300, rl.0, rl.1);
    res.headers_mut().insert(
        HeaderName::from_static("cache-control"),
        HeaderValue::from_static("public, max-age=60"),
    );
    res
}

// ---------------------------------------------------------------------------
// 13. GET /api/feedback/lookup
// ---------------------------------------------------------------------------
fn is_valid_ticket_code(code: &str) -> bool {
    let parts: Vec<&str> = code.split('-').collect();
    if parts.len() != 3 || parts[0] != "FB" {
        return false;
    }
    if parts[1].len() != 4 || !parts[1].bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    (4..=8).contains(&parts[2].len())
        && parts[2]
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

async fn handle_feedback_lookup(req: Request) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    let rl = match enforce_rate_limit(&state, "feedback.lookup", &headers, 10, 900).await {
        Ok(r) => r,
        Err(res) => return res,
    };

    let q_map = parse_query_params(&req);
    let code = q_map
        .get("code")
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    if !is_valid_ticket_code(&code) {
        let mut res =
            validation_error_with_fields("Mã phiếu tra cứu không đúng định dạng.", "code");
        apply_rate_limit_headers(res.headers_mut(), 10, rl.0, rl.1);
        return res;
    }

    let token = headers
        .get("x-feedback-lookup-token")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    if token.len() < 16 {
        let mut res = api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Mã phiếu hoặc mã tra cứu không hợp lệ.",
        );
        apply_rate_limit_headers(res.headers_mut(), 10, rl.0, rl.1);
        return res;
    }

    let row = sqlx::query("SELECT * FROM feedback_tickets WHERE ticket_code = $1 LIMIT 1")
        .bind(&code)
        .fetch_optional(state.pool())
        .await
        .ok()
        .flatten();

    let Some(ticket_row) = row else {
        let mut res = api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Mã phiếu hoặc mã tra cứu không hợp lệ.",
        );
        apply_rate_limit_headers(res.headers_mut(), 10, rl.0, rl.1);
        return res;
    };

    let expected_hash: Option<String> = ticket_row.try_get("lookup_token_hash").ok().flatten();
    let actual_hash = sha256_hex(&token);
    if expected_hash
        .as_deref()
        .is_none_or(|exp| !constant_time_eq(exp.as_bytes(), actual_hash.as_bytes()))
    {
        let mut res = api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Mã phiếu hoặc mã tra cứu không hợp lệ.",
        );
        apply_rate_limit_headers(res.headers_mut(), 10, rl.0, rl.1);
        return res;
    }

    let detail = hydrate_feedback_ticket_detail(&state, &ticket_row).await;
    let mut res = api_json(StatusCode::OK, json!({ "ticket": detail }));
    apply_rate_limit_headers(res.headers_mut(), 10, rl.0, rl.1);
    res
}

// ---------------------------------------------------------------------------
// 14. GET /api/feedback/mine
// ---------------------------------------------------------------------------
async fn handle_feedback_mine(req: Request) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    let rl = match enforce_rate_limit(&state, "feedback.mine.read", &headers, 600, 60).await {
        Ok(r) => r,
        Err(res) => return res,
    };
    let user = match require_auth(&state, &headers).await {
        Ok(u) => u,
        Err(res) => return attach_rl(res, 600, rl),
    };

    let rows = sqlx::query(
        "SELECT * FROM feedback_tickets WHERE author_user_id = $1 ORDER BY created_at DESC LIMIT 100",
    )
    .bind(&user.id)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default();

    let ticket_ids: Vec<String> = rows
        .iter()
        .filter_map(|r| r.try_get::<String, _>("id").ok())
        .collect();
    let msg_counts = count_public_feedback_messages(&state, &ticket_ids).await;
    let now = Utc::now();

    let tickets: Vec<Value> = rows
        .iter()
        .map(|r| {
            let id: String = r.try_get("id").unwrap_or_default();
            let cnt = msg_counts.get(&id).copied().unwrap_or(0);
            map_feedback_ticket_summary(r, cnt, now)
        })
        .collect();

    let mut res = api_json(StatusCode::OK, json!({ "tickets": tickets }));
    apply_rate_limit_headers(res.headers_mut(), 120, rl.0, rl.1);
    res
}

// ---------------------------------------------------------------------------
// 15. GET /api/feedback/[id] & POST /api/feedback/[id]/reply
// ---------------------------------------------------------------------------
async fn handle_feedback_detail(params: HashMap<String, String>, req: Request) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    let rl = match enforce_rate_limit(&state, "feedback.mine.detail", &headers, 600, 60).await {
        Ok(r) => r,
        Err(res) => return res,
    };
    let user = match require_auth(&state, &headers).await {
        Ok(u) => u,
        Err(res) => return attach_rl(res, 600, rl),
    };

    let id = extract_param(&params, "id", &req, 0);
    let row =
        sqlx::query("SELECT * FROM feedback_tickets WHERE id = $1 AND author_user_id = $2 LIMIT 1")
            .bind(&id)
            .bind(&user.id)
            .fetch_optional(state.pool())
            .await
            .ok()
            .flatten();

    let Some(ticket_row) = row else {
        return api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Không tìm thấy phiếu phản hồi của bạn.",
        );
    };

    let detail = hydrate_feedback_ticket_detail(&state, &ticket_row).await;
    let mut res = api_json(StatusCode::OK, json!({ "ticket": detail }));
    apply_rate_limit_headers(res.headers_mut(), 120, rl.0, rl.1);
    res
}

async fn handle_feedback_reply(params: HashMap<String, String>, req: Request) -> Response {
    let state = get_state().await;
    let headers = req.headers().clone();
    if let Err(res) = check_csrf(&headers, &Method::POST, &state.config.web_app_url) {
        return res;
    }
    let rl = match enforce_rate_limit(&state, "feedback.mine.reply", &headers, 10, 900).await {
        Ok(r) => r,
        Err(res) => return res,
    };
    let user = match require_auth(&state, &headers).await {
        Ok(u) => u,
        Err(res) => return res,
    };

    let id = extract_param(&params, "id", &req, 1);
    let body = match read_json_body(req, FEEDBACK_REPLY_MAX_JSON_BYTES).await {
        Ok(b) => b,
        Err(res) => return res,
    };
    let reply_body = body
        .get("body")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if reply_body.chars().count() < 2 || reply_body.chars().count() > 2000 {
        return validation_error_with_fields("Nội dung phản hồi cần từ 2 đến 2000 ký tự.", "body");
    }

    let row =
        sqlx::query("SELECT * FROM feedback_tickets WHERE id = $1 AND author_user_id = $2 LIMIT 1")
            .bind(&id)
            .bind(&user.id)
            .fetch_optional(state.pool())
            .await
            .ok()
            .flatten();

    let Some(ticket_row) = row else {
        return api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Không tìm thấy phiếu phản hồi của bạn.",
        );
    };

    let status: String = ticket_row.try_get("status").unwrap_or_default();
    if status != "waiting_user" && status != "answered" {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Bạn chỉ có thể phản hồi bổ sung khi phiếu đang chờ thông tin hoặc đã trả lời.",
        );
    }

    let now = Utc::now();
    let msg_id = short_prefixed_id("fbm");
    let _ = sqlx::query(
        r#"
        INSERT INTO feedback_messages (id, ticket_id, author_user_id, author_role, visibility, body, created_at)
        VALUES ($1, $2, $3, 'user', 'public', $4, $5)
        "#,
    )
    .bind(&msg_id)
    .bind(&id)
    .bind(&user.id)
    .bind(&reply_body)
    .bind(now)
    .execute(state.pool())
    .await;

    let _ = sqlx::query(
        "UPDATE feedback_tickets SET status = 'in_progress', updated_at = $1 WHERE id = $2",
    )
    .bind(now)
    .bind(&id)
    .execute(state.pool())
    .await;

    let updated_row = sqlx::query("SELECT * FROM feedback_tickets WHERE id = $1 LIMIT 1")
        .bind(&id)
        .fetch_one(state.pool())
        .await;
    let detail = match updated_row {
        Ok(r) => hydrate_feedback_ticket_detail(&state, &r).await,
        Err(_) => hydrate_feedback_ticket_detail(&state, &ticket_row).await,
    };

    let mut res = api_json(
        StatusCode::CREATED,
        json!({
            "ticket": detail,
            "message": {
                "id": msg_id,
                "ticketId": id,
                "authorUserId": user.id,
                "authorRole": "user",
                "visibility": "public",
                "body": reply_body,
                "cannedResponseKey": null,
                "createdAt": now.to_rfc3339(),
            }
        }),
    );
    apply_rate_limit_headers(res.headers_mut(), 10, rl.0, rl.1);
    res
}

async fn count_public_feedback_messages(
    state: &AppState,
    ticket_ids: &[String],
) -> HashMap<String, i64> {
    let mut map = HashMap::new();
    if ticket_ids.is_empty() {
        return map;
    }
    let rows = sqlx::query(
        r#"
        SELECT ticket_id, COUNT(*)::bigint AS cnt
        FROM feedback_messages
        WHERE ticket_id = ANY($1::text[]) AND visibility = 'public'
        GROUP BY ticket_id
        "#,
    )
    .bind(ticket_ids)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default();

    for r in rows {
        if let (Ok(tid), Ok(cnt)) = (
            r.try_get::<String, _>("ticket_id"),
            r.try_get::<i64, _>("cnt"),
        ) {
            map.insert(tid, cnt);
        }
    }
    map
}

fn map_feedback_ticket_summary(
    r: &sqlx::postgres::PgRow,
    public_message_count: i64,
    now: DateTime<Utc>,
) -> Value {
    let status: String = r.try_get("status").unwrap_or_else(|_| "new".to_string());
    let first_response_at: Option<DateTime<Utc>> = r.try_get("first_response_at").ok().flatten();
    let sla_due_at: DateTime<Utc> = r.try_get("sla_due_at").unwrap_or(now);
    let is_open = matches!(
        status.as_str(),
        "new" | "triaged" | "in_progress" | "waiting_user"
    );
    let sla_breached = is_open && first_response_at.is_none() && sla_due_at < now;
    let tags_val: Value = r.try_get("tags").unwrap_or_else(|_| json!([]));
    let guest_email: Option<String> = r.try_get("guest_contact_email").ok().flatten();
    let resolved_at: Option<DateTime<Utc>> = r.try_get("resolved_at").ok().flatten();
    let created_at: DateTime<Utc> = r.try_get("created_at").unwrap_or(now);
    let updated_at: DateTime<Utc> = r.try_get("updated_at").unwrap_or(now);

    json!({
        "id": r.try_get::<String, _>("id").unwrap_or_default(),
        "ticketCode": r.try_get::<String, _>("ticket_code").unwrap_or_default(),
        "type": r.try_get::<String, _>("type").unwrap_or_else(|_| "question".to_string()),
        "status": status,
        "priority": r.try_get::<String, _>("priority").unwrap_or_else(|_| "normal".to_string()),
        "category": r.try_get::<String, _>("category").unwrap_or_else(|_| "general".to_string()),
        "tags": if tags_val.is_array() { tags_val } else { json!([]) },
        "subject": r.try_get::<String, _>("subject").unwrap_or_default(),
        "contextKind": r.try_get::<String, _>("context_kind").unwrap_or_else(|_| "general".to_string()),
        "contextEntityId": r.try_get::<Option<String>, _>("context_entity_id").ok().flatten(),
        "pagePath": r.try_get::<String, _>("page_path").unwrap_or_else(|_| "/".to_string()),
        "authorUserId": r.try_get::<Option<String>, _>("author_user_id").ok().flatten(),
        "hasGuestContactEmail": guest_email.is_some(),
        "assigneeId": r.try_get::<Option<String>, _>("assignee_id").ok().flatten(),
        "slaTargetHours": r.try_get::<i32, _>("sla_target_hours").unwrap_or(24),
        "slaDueAt": sla_due_at.to_rfc3339(),
        "slaBreached": sla_breached,
        "firstResponseAt": first_response_at.map(|d| d.to_rfc3339()),
        "resolvedAt": resolved_at.map(|d| d.to_rfc3339()),
        "promotedFaqId": r.try_get::<Option<String>, _>("promoted_faq_id").ok().flatten(),
        "escalatedUgcReportId": r.try_get::<Option<String>, _>("escalated_ugc_report_id").ok().flatten(),
        "sourceUgcReportId": r.try_get::<Option<String>, _>("source_ugc_report_id").ok().flatten(),
        "publicMessageCount": public_message_count,
        "createdAt": created_at.to_rfc3339(),
        "updatedAt": updated_at.to_rfc3339(),
    })
}

async fn hydrate_feedback_ticket_detail(
    state: &AppState,
    ticket_row: &sqlx::postgres::PgRow,
) -> Value {
    let ticket_id: String = ticket_row.try_get("id").unwrap_or_default();
    let msg_rows = sqlx::query(
        "SELECT * FROM feedback_messages WHERE ticket_id = $1 AND visibility = 'public' ORDER BY created_at ASC",
    )
    .bind(&ticket_id)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default();

    let now = Utc::now();
    let mut summary = map_feedback_ticket_summary(ticket_row, msg_rows.len() as i64, now);
    let messages: Vec<Value> = msg_rows
        .into_iter()
        .map(|m| {
            json!({
                "id": m.try_get::<String, _>("id").unwrap_or_default(),
                "ticketId": m.try_get::<String, _>("ticket_id").unwrap_or_default(),
                "authorUserId": m.try_get::<Option<String>, _>("author_user_id").ok().flatten(),
                "authorRole": m.try_get::<String, _>("author_role").unwrap_or_else(|_| "user".to_string()),
                "visibility": m.try_get::<String, _>("visibility").unwrap_or_else(|_| "public".to_string()),
                "body": m.try_get::<String, _>("body").unwrap_or_default(),
                "cannedResponseKey": m.try_get::<Option<String>, _>("canned_response_key").ok().flatten(),
                "createdAt": m.try_get::<DateTime<Utc>, _>("created_at").unwrap_or(now).to_rfc3339(),
            })
        })
        .collect();

    if let Some(obj) = summary.as_object_mut() {
        obj.insert(
            "body".to_string(),
            json!(ticket_row.try_get::<String, _>("body").unwrap_or_default()),
        );
        obj.insert(
            "viewport".to_string(),
            ticket_row
                .try_get::<Option<Value>, _>("viewport_json")
                .ok()
                .flatten()
                .unwrap_or(Value::Null),
        );
        obj.insert(
            "appVersion".to_string(),
            json!(
                ticket_row
                    .try_get::<Option<String>, _>("app_version")
                    .ok()
                    .flatten()
            ),
        );
        obj.insert("messages".to_string(), json!(messages));
    }
    summary
}
