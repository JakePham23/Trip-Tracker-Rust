use std::collections::{HashMap, HashSet};

use axum::body::to_bytes;
use axum::extract::Request;
use axum::http::{HeaderName, HeaderValue, StatusCode};
use axum::response::Response;
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{Value, json};
use sqlx::Row;
use url::Url;
use uuid::Uuid;

use crate::http::{
    AuthUser, api_error, api_json, apply_rate_limit_headers, check_csrf, client_ip_key,
    enforce_rate_limit, require_auth,
};
use crate::state::{AppState, get_state};

const ACCOUNT_RATE_LIMIT: u32 = 600;
const ACCOUNT_RATE_WINDOW_SECS: u64 = 60;
const MAX_BODY_BYTES: usize = 64 * 1024;
const ANONYMOUS_AUTHOR_USER_ID: &str = "00000000-0000-0000-0000-000000000000";
const ANONYMOUS_AUTHOR_DISPLAY_NAME: &str = "Tác giả đã rời Trip Tracker";
const DELETE_ACCOUNT_CONFIRM_PHRASE: &str = "XOA TAI KHOAN";

fn iso_millis(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn is_email_verification_required() -> bool {
    std::env::var("REQUIRE_EMAIL_VERIFICATION")
        .is_ok_and(|v| v.eq_ignore_ascii_case("true") || v == "1")
}

pub fn is_safe_avatar_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 500 {
        return false;
    }
    if trimmed.starts_with("/api/media/") || trimmed.starts_with("/seed-images/") {
        return !trimmed.contains("..");
    }
    let Ok(parsed) = Url::parse(trimmed) else {
        return false;
    };
    parsed.scheme() == "https" && parsed.username().is_empty() && parsed.password().is_none()
}

pub fn is_valid_username(raw: &str) -> bool {
    raw.len() >= 3
        && raw.len() <= 30
        && raw
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '.' | '-'))
}

fn with_rate_limit(mut res: Response, remaining: u32, reset: u64) -> Response {
    apply_rate_limit_headers(res.headers_mut(), ACCOUNT_RATE_LIMIT, remaining, reset);
    res
}

async fn read_json_body(req: Request) -> Result<Value, Response> {
    let bytes = to_bytes(req.into_body(), MAX_BODY_BYTES)
        .await
        .map_err(|_| {
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Dữ liệu yêu cầu không hợp lệ hoặc quá lớn.",
            )
        })?;
    serde_json::from_slice::<Value>(&bytes).map_err(|_| {
        api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Dữ liệu JSON không hợp lệ.",
        )
    })
}

fn parse_query_params(uri: &axum::http::Uri) -> HashMap<String, String> {
    let Some(q) = uri.query() else {
        return HashMap::new();
    };
    url::form_urlencoded::parse(q.as_bytes())
        .into_owned()
        .collect()
}

fn can_view_place(
    actor_id: &str,
    actor_role: &str,
    scope: &str,
    owner_id: Option<&str>,
    is_active: bool,
) -> bool {
    if actor_role == "admin" || actor_role == "moderator" {
        return true;
    }
    match scope {
        "system" => is_active,
        "public" => is_active || owner_id == Some(actor_id),
        "private" => owner_id == Some(actor_id),
        _ => owner_id == Some(actor_id),
    }
}

pub async fn handle(route_key: &str, _params: HashMap<String, String>, req: Request) -> Response {
    match route_key {
        "GET /api/account/profile" => handle_profile_get(req).await,
        "PATCH /api/account/profile" => handle_profile_patch(req).await,
        "GET /api/account/export" => handle_export_get(req).await,
        "GET /api/account/place-history" => handle_place_history_get(req).await,
        "DELETE /api/account/place-history" => handle_place_history_delete(req).await,
        "POST /api/account/delete" | "DELETE /api/account/delete" => {
            handle_account_delete(req).await
        }
        _ => api_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Không tìm thấy đường dẫn.",
        ),
    }
}

async fn authenticate_and_rate_limit(
    state: &AppState,
    policy: &str,
    headers: &axum::http::HeaderMap,
) -> Result<(AuthUser, u32, u64), Response> {
    let (remaining, reset) = enforce_rate_limit(
        state,
        policy,
        headers,
        ACCOUNT_RATE_LIMIT,
        ACCOUNT_RATE_WINDOW_SECS,
    )
    .await?;

    let user = require_auth(state, headers)
        .await
        .map_err(|res| with_rate_limit(res, remaining, reset))?;

    Ok((user, remaining, reset))
}

async fn handle_profile_get(req: Request) -> Response {
    let state = get_state().await;
    let (auth_user, remaining, reset) =
        match authenticate_and_rate_limit(&state, "account.profile.get", req.headers()).await {
            Ok(v) => v,
            Err(res) => return res,
        };

    let user_row = match sqlx::query(
        r#"
        SELECT id, email::text AS email, email_verified_at, username, display_name, avatar_url, bio, role, totp_secret_enc, created_at
        FROM users
        WHERE id = $1 AND deleted_at IS NULL
        LIMIT 1
        "#,
    )
    .bind(&auth_user.id)
    .fetch_optional(state.pool())
    .await
    {
        Ok(Some(row)) => row,
        Ok(None) => {
            return with_rate_limit(
                api_error(StatusCode::NOT_FOUND, "NOT_FOUND", "Không tìm thấy tài khoản."),
                remaining,
                reset,
            );
        }
        Err(err) => {
            tracing::error!(error = %err, "Failed to query user profile");
            return with_rate_limit(
                api_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL_ERROR",
                    "Không thể tải thông tin tài khoản.",
                ),
                remaining,
                reset,
            );
        }
    };

    let trips_count: i64 = sqlx::query_scalar(
        r#"
        SELECT COUNT(*) FROM trips
        WHERE deleted_at IS NULL
          AND (owner_id = $1 OR id IN (SELECT trip_id FROM trip_members WHERE user_id = $1))
        "#,
    )
    .bind(&auth_user.id)
    .fetch_one(state.pool())
    .await
    .unwrap_or(0);

    let posts_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM posts WHERE author_id = $1 AND deleted_at IS NULL",
    )
    .bind(&auth_user.id)
    .fetch_one(state.pool())
    .await
    .unwrap_or(0);

    let unread_notif_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM notifications WHERE user_id = $1 AND read_at IS NULL",
    )
    .bind(&auth_user.id)
    .fetch_one(state.pool())
    .await
    .unwrap_or(0);

    let active_sessions_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sessions WHERE user_id = $1 AND expires_at > now()",
    )
    .bind(&auth_user.id)
    .fetch_one(state.pool())
    .await
    .unwrap_or(0);

    let liked_places_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM place_likes WHERE user_id = $1")
            .bind(&auth_user.id)
            .fetch_one(state.pool())
            .await
            .unwrap_or(0);

    let recent_trip_rows = sqlx::query(
        r#"
        SELECT id, name, status, start_date, updated_at
        FROM trips
        WHERE deleted_at IS NULL
          AND (owner_id = $1 OR id IN (SELECT trip_id FROM trip_members WHERE user_id = $1))
        ORDER BY updated_at DESC
        LIMIT 5
        "#,
    )
    .bind(&auth_user.id)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default();

    let recent_post_rows = sqlx::query(
        r#"
        SELECT id, slug, title, status, published_at, updated_at
        FROM posts
        WHERE author_id = $1 AND deleted_at IS NULL
        ORDER BY updated_at DESC
        LIMIT 5
        "#,
    )
    .bind(&auth_user.id)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default();

    let created_at: DateTime<Utc> = user_row
        .try_get("created_at")
        .unwrap_or_else(|_| Utc::now());
    let email_verified_at: Option<DateTime<Utc>> =
        user_row.try_get("email_verified_at").ok().flatten();
    let effective_verified_at = email_verified_at.or_else(|| {
        if !is_email_verification_required() {
            Some(created_at)
        } else {
            None
        }
    });
    let totp_secret_enc: Option<String> = user_row.try_get("totp_secret_enc").ok().flatten();

    let recent_trips: Vec<Value> = recent_trip_rows
        .iter()
        .map(|row| {
            let updated_at: DateTime<Utc> =
                row.try_get("updated_at").unwrap_or_else(|_| Utc::now());
            json!({
                "id": row.try_get::<String, _>("id").unwrap_or_default(),
                "name": row.try_get::<String, _>("name").unwrap_or_default(),
                "status": row.try_get::<String, _>("status").unwrap_or_default(),
                "startDate": row.try_get::<Option<String>, _>("start_date").ok().flatten(),
                "updatedAt": iso_millis(updated_at),
            })
        })
        .collect();

    let recent_posts: Vec<Value> = recent_post_rows
        .iter()
        .map(|row| {
            let updated_at: DateTime<Utc> =
                row.try_get("updated_at").unwrap_or_else(|_| Utc::now());
            let published_at: Option<DateTime<Utc>> = row.try_get("published_at").ok().flatten();
            json!({
                "id": row.try_get::<String, _>("id").unwrap_or_default(),
                "slug": row.try_get::<String, _>("slug").unwrap_or_default(),
                "title": row.try_get::<String, _>("title").unwrap_or_default(),
                "status": row.try_get::<String, _>("status").unwrap_or_default(),
                "publishedAt": published_at.map(iso_millis),
                "updatedAt": iso_millis(updated_at),
            })
        })
        .collect();

    let res = api_json(
        StatusCode::OK,
        json!({
            "user": {
                "id": user_row.try_get::<String, _>("id").unwrap_or_default(),
                "email": user_row.try_get::<String, _>("email").unwrap_or_default(),
                "emailVerifiedAt": effective_verified_at.map(iso_millis),
                "username": user_row.try_get::<String, _>("username").unwrap_or_default(),
                "displayName": user_row.try_get::<String, _>("display_name").unwrap_or_default(),
                "avatarUrl": user_row.try_get::<Option<String>, _>("avatar_url").ok().flatten(),
                "bio": user_row.try_get::<Option<String>, _>("bio").ok().flatten(),
                "totpEnabled": totp_secret_enc.is_some(),
                "role": user_row.try_get::<String, _>("role").unwrap_or_else(|_| "user".to_string()),
            },
            "createdAt": iso_millis(created_at),
            "stats": {
                "tripsCount": trips_count,
                "postsCount": posts_count,
                "unreadNotificationsCount": unread_notif_count,
                "activeSessionsCount": active_sessions_count,
                "likedPlacesCount": liked_places_count,
            },
            "recentTrips": recent_trips,
            "recentPosts": recent_posts,
        }),
    );
    with_rate_limit(res, remaining, reset)
}

async fn handle_profile_patch(req: Request) -> Response {
    let state = get_state().await;
    let (auth_user, remaining, reset) =
        match authenticate_and_rate_limit(&state, "account.profile.patch", req.headers()).await {
            Ok(v) => v,
            Err(res) => return res,
        };

    if let Err(res) = check_csrf(req.headers(), req.method(), &state.config.web_app_url) {
        return with_rate_limit(res, remaining, reset);
    }

    if is_email_verification_required() && !auth_user.email_verified {
        return with_rate_limit(
            api_error(
                StatusCode::FORBIDDEN,
                "EMAIL_NOT_VERIFIED",
                "Vui lòng xác minh email trước khi thực hiện thao tác này.",
            ),
            remaining,
            reset,
        );
    }

    let ip_raw = req
        .headers()
        .get("x-forwarded-for")
        .or_else(|| req.headers().get("x-real-ip"))
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    let user_agent = req
        .headers()
        .get("user-agent")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.chars().take(255).collect::<String>());

    let body = match read_json_body(req).await {
        Ok(v) => v,
        Err(res) => return with_rate_limit(res, remaining, reset),
    };

    let Some(obj) = body.as_object() else {
        return with_rate_limit(
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Thông tin hồ sơ chưa hợp lệ.",
            ),
            remaining,
            reset,
        );
    };

    for key in obj.keys() {
        if !matches!(
            key.as_str(),
            "displayName" | "username" | "bio" | "avatarUrl"
        ) {
            return with_rate_limit(
                api_error(
                    StatusCode::BAD_REQUEST,
                    "VALIDATION_ERROR",
                    "Thông tin hồ sơ chứa trường không hợp lệ.",
                ),
                remaining,
                reset,
            );
        }
    }

    let Some(display_name_raw) = obj.get("displayName").and_then(|v| v.as_str()) else {
        return with_rate_limit(
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Tên hiển thị không được để trống.",
            ),
            remaining,
            reset,
        );
    };
    let display_name = display_name_raw.trim().to_string();
    if display_name.is_empty() {
        return with_rate_limit(
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Tên hiển thị không được để trống.",
            ),
            remaining,
            reset,
        );
    }
    if display_name.chars().count() > 80 {
        return with_rate_limit(
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Tên hiển thị tối đa 80 ký tự.",
            ),
            remaining,
            reset,
        );
    }

    let parsed_username: Option<String> = match obj.get("username") {
        None => None,
        Some(v) => {
            let Some(s) = v.as_str() else {
                return with_rate_limit(
                    api_error(
                        StatusCode::BAD_REQUEST,
                        "VALIDATION_ERROR",
                        "Tên đăng nhập không hợp lệ.",
                    ),
                    remaining,
                    reset,
                );
            };
            let normalized = s.trim().to_ascii_lowercase();
            if normalized.len() < 3 {
                return with_rate_limit(
                    api_error(
                        StatusCode::BAD_REQUEST,
                        "VALIDATION_ERROR",
                        "Tên đăng nhập tối thiểu 3 ký tự.",
                    ),
                    remaining,
                    reset,
                );
            }
            if normalized.len() > 30 {
                return with_rate_limit(
                    api_error(
                        StatusCode::BAD_REQUEST,
                        "VALIDATION_ERROR",
                        "Tên đăng nhập tối đa 30 ký tự.",
                    ),
                    remaining,
                    reset,
                );
            }
            if !is_valid_username(&normalized) {
                return with_rate_limit(
                    api_error(
                        StatusCode::BAD_REQUEST,
                        "VALIDATION_ERROR",
                        "Tên đăng nhập chỉ gồm chữ thường, số, dấu gạch dưới, chấm hoặc gạch ngang.",
                    ),
                    remaining,
                    reset,
                );
            }
            Some(normalized)
        }
    };

    let parsed_bio: Option<Option<String>> = match obj.get("bio") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.chars().count() > 300 {
                return with_rate_limit(
                    api_error(
                        StatusCode::BAD_REQUEST,
                        "VALIDATION_ERROR",
                        "Giới thiệu bản thân tối đa 300 ký tự.",
                    ),
                    remaining,
                    reset,
                );
            }
            if trimmed.is_empty() {
                Some(None)
            } else {
                Some(Some(trimmed.to_string()))
            }
        }
        Some(_) => {
            return with_rate_limit(
                api_error(
                    StatusCode::BAD_REQUEST,
                    "VALIDATION_ERROR",
                    "Giới thiệu bản thân không hợp lệ.",
                ),
                remaining,
                reset,
            );
        }
    };

    let parsed_avatar_url: Option<Option<String>> = match obj.get("avatarUrl") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.len() > 500 {
                return with_rate_limit(
                    api_error(
                        StatusCode::BAD_REQUEST,
                        "VALIDATION_ERROR",
                        "Đường dẫn ảnh đại diện tối đa 500 ký tự.",
                    ),
                    remaining,
                    reset,
                );
            }
            if trimmed.is_empty() {
                Some(None)
            } else if !is_safe_avatar_url(trimmed) {
                return with_rate_limit(
                    api_error(
                        StatusCode::BAD_REQUEST,
                        "VALIDATION_ERROR",
                        "Ảnh đại diện phải là liên kết HTTPS hợp lệ hoặc ảnh trong hệ thống.",
                    ),
                    remaining,
                    reset,
                );
            } else {
                Some(Some(trimmed.to_string()))
            }
        }
        Some(_) => {
            return with_rate_limit(
                api_error(
                    StatusCode::BAD_REQUEST,
                    "VALIDATION_ERROR",
                    "Đường dẫn ảnh đại diện không hợp lệ.",
                ),
                remaining,
                reset,
            );
        }
    };

    let existing_row = match sqlx::query(
        "SELECT username, bio, avatar_url FROM users WHERE id = $1 AND deleted_at IS NULL LIMIT 1",
    )
    .bind(&auth_user.id)
    .fetch_optional(state.pool())
    .await
    {
        Ok(Some(row)) => row,
        Ok(None) => {
            return with_rate_limit(
                api_error(
                    StatusCode::NOT_FOUND,
                    "NOT_FOUND",
                    "Không tìm thấy tài khoản.",
                ),
                remaining,
                reset,
            );
        }
        Err(err) => {
            tracing::error!(error = %err, "Failed to load user for profile update");
            return with_rate_limit(
                api_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL_ERROR",
                    "Không thể cập nhật hồ sơ.",
                ),
                remaining,
                reset,
            );
        }
    };

    let current_username: String = existing_row.try_get("username").unwrap_or_default();
    let current_bio: Option<String> = existing_row.try_get("bio").ok().flatten();
    let current_avatar_url: Option<String> = existing_row.try_get("avatar_url").ok().flatten();

    let next_username = parsed_username.clone().unwrap_or(current_username.clone());
    if next_username != current_username {
        let conflict = sqlx::query_scalar::<_, String>(
            "SELECT id FROM users WHERE username = $1 AND id <> $2 LIMIT 1",
        )
        .bind(&next_username)
        .bind(&auth_user.id)
        .fetch_optional(state.pool())
        .await;
        if matches!(conflict, Ok(Some(_))) {
            return with_rate_limit(
                api_error(
                    StatusCode::CONFLICT,
                    "CONFLICT",
                    "Tên đăng nhập này đã được sử dụng.",
                ),
                remaining,
                reset,
            );
        }
    }

    let next_bio = parsed_bio.clone().unwrap_or(current_bio);
    let next_avatar_url = parsed_avatar_url.clone().unwrap_or(current_avatar_url);

    let mut updated_fields = vec!["displayName"];
    if parsed_username.is_some() {
        updated_fields.push("username");
    }
    if parsed_bio.is_some() {
        updated_fields.push("bio");
    }
    if parsed_avatar_url.is_some() {
        updated_fields.push("avatarUrl");
    }

    let mut tx = match state.pool().begin().await {
        Ok(tx) => tx,
        Err(err) => {
            tracing::error!(error = %err, "Failed to begin profile update transaction");
            return with_rate_limit(
                api_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL_ERROR",
                    "Không thể cập nhật hồ sơ.",
                ),
                remaining,
                reset,
            );
        }
    };

    let updated_row = match sqlx::query(
        r#"
        UPDATE users
        SET display_name = $1, username = $2, bio = $3, avatar_url = $4, updated_at = now()
        WHERE id = $5
        RETURNING id, email, email_verified_at, username, display_name, avatar_url, bio, role, totp_secret_enc, created_at
        "#,
    )
    .bind(&display_name)
    .bind(&next_username)
    .bind(&next_bio)
    .bind(&next_avatar_url)
    .bind(&auth_user.id)
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(Some(row)) => row,
        Ok(None) => {
            let _ = tx.rollback().await;
            return with_rate_limit(
                api_error(StatusCode::NOT_FOUND, "NOT_FOUND", "Không tìm thấy tài khoản."),
                remaining,
                reset,
            );
        }
        Err(err) => {
            let _ = tx.rollback().await;
            tracing::error!(error = %err, "Failed to update user profile");
            return with_rate_limit(
                api_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL_ERROR",
                    "Không thể cập nhật hồ sơ.",
                ),
                remaining,
                reset,
            );
        }
    };

    let ip_prefix = tt_auth::crypto::extract_ip_prefix(ip_raw).unwrap_or_else(|_| "unknown".into());
    let audit_id = Uuid::new_v4().to_string();
    let _ = sqlx::query(
        r#"
        INSERT INTO audit_log (id, user_id, action, resource_type, resource_id, outcome, ip_prefix, user_agent, metadata, created_at)
        VALUES ($1, $2, 'account.profile.update', 'user', $3, 'allowed', $4, $5, $6, now())
        "#,
    )
    .bind(&audit_id)
    .bind(&auth_user.id)
    .bind(&auth_user.id)
    .bind(&ip_prefix)
    .bind(&user_agent)
    .bind(json!({ "updatedFields": updated_fields }))
    .execute(&mut *tx)
    .await;

    if let Err(err) = tx.commit().await {
        tracing::error!(error = %err, "Failed to commit profile update transaction");
        return with_rate_limit(
            api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "Không thể cập nhật hồ sơ.",
            ),
            remaining,
            reset,
        );
    }

    let created_at: DateTime<Utc> = updated_row
        .try_get("created_at")
        .unwrap_or_else(|_| Utc::now());
    let email_verified_at: Option<DateTime<Utc>> =
        updated_row.try_get("email_verified_at").ok().flatten();
    let effective_verified_at = email_verified_at.or_else(|| {
        if !is_email_verification_required() {
            Some(created_at)
        } else {
            None
        }
    });
    let totp_secret_enc: Option<String> = updated_row.try_get("totp_secret_enc").ok().flatten();

    let res = api_json(
        StatusCode::OK,
        json!({
            "user": {
                "id": updated_row.try_get::<String, _>("id").unwrap_or_default(),
                "email": updated_row.try_get::<String, _>("email").unwrap_or_default(),
                "emailVerifiedAt": effective_verified_at.map(iso_millis),
                "username": updated_row.try_get::<String, _>("username").unwrap_or_default(),
                "displayName": updated_row.try_get::<String, _>("display_name").unwrap_or_default(),
                "avatarUrl": updated_row.try_get::<Option<String>, _>("avatar_url").ok().flatten(),
                "bio": updated_row.try_get::<Option<String>, _>("bio").ok().flatten(),
                "totpEnabled": totp_secret_enc.is_some(),
                "role": updated_row.try_get::<String, _>("role").unwrap_or_else(|_| "user".to_string()),
            }
        }),
    );
    with_rate_limit(res, remaining, reset)
}

async fn handle_export_get(req: Request) -> Response {
    let state = get_state().await;
    let (auth_user, remaining, reset) =
        match authenticate_and_rate_limit(&state, "account.export", req.headers()).await {
            Ok(v) => v,
            Err(res) => return res,
        };

    let query = parse_query_params(req.uri());
    let format = query.get("format").map(|s| s.as_str()).unwrap_or("json");
    if format != "json" && format != "zip" {
        return with_rate_limit(
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Định dạng xuất dữ liệu không hợp lệ.",
            ),
            remaining,
            reset,
        );
    }

    let user_row = match sqlx::query(
        r#"
        SELECT id, email::text AS email, email_verified_at, username, display_name, avatar_url, bio, totp_secret_enc, created_at
        FROM users
        WHERE id = $1 AND deleted_at IS NULL
        LIMIT 1
        "#,
    )
    .bind(&auth_user.id)
    .fetch_optional(state.pool())
    .await
    {
        Ok(Some(r)) => r,
        Ok(None) => {
            return with_rate_limit(
                api_error(StatusCode::NOT_FOUND, "NOT_FOUND", "Không tìm thấy tài khoản."),
                remaining,
                reset,
            );
        }
        Err(err) => {
            tracing::error!(error = %err, "Failed to query user for export");
            return with_rate_limit(
                api_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL_ERROR",
                    "Không thể xuất dữ liệu tài khoản.",
                ),
                remaining,
                reset,
            );
        }
    };

    let region_rows = sqlx::query(
        "SELECT id, scope, name, merged_name, aka, note FROM regions WHERE owner_id = $1 ORDER BY created_at ASC",
    )
    .bind(&auth_user.id)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default();

    let place_rows = sqlx::query(
        "SELECT id, region_id, scope, name, area, category, description, map_query, lat, lng FROM places WHERE owner_id = $1 ORDER BY created_at ASC",
    )
    .bind(&auth_user.id)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default();

    let trip_rows = sqlx::query(
        "SELECT id, name, start_date, departure, timezone, budget, status, visibility, created_at FROM trips WHERE owner_id = $1 AND deleted_at IS NULL ORDER BY created_at DESC",
    )
    .bind(&auth_user.id)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default();

    let trip_ids: Vec<String> = trip_rows
        .iter()
        .filter_map(|r| r.try_get::<String, _>("id").ok())
        .collect();

    let (day_rows, stop_rows, expense_rows) = if !trip_ids.is_empty() {
        let d = sqlx::query(
            "SELECT id, trip_id, position, label, title FROM days WHERE trip_id = ANY($1) ORDER BY position ASC",
        )
        .bind(&trip_ids)
        .fetch_all(state.pool())
        .await
        .unwrap_or_default();

        let s = sqlx::query(
            "SELECT id, trip_id, day_id, custom_name, place_id, start_time, duration_min, note, cost, status FROM stops WHERE trip_id = ANY($1) ORDER BY position ASC",
        )
        .bind(&trip_ids)
        .fetch_all(state.pool())
        .await
        .unwrap_or_default();

        let e = sqlx::query(
            "SELECT id, trip_id, stop_id, paid_by_user_id, title, category, amount_vnd, split_mode, note, spent_at, created_at FROM expenses WHERE trip_id = ANY($1) OR paid_by_user_id = $2 OR created_by = $2 ORDER BY spent_at DESC",
        )
        .bind(&trip_ids)
        .bind(&auth_user.id)
        .fetch_all(state.pool())
        .await
        .unwrap_or_default();

        (d, s, e)
    } else {
        let e = sqlx::query(
            "SELECT id, trip_id, stop_id, paid_by_user_id, title, category, amount_vnd, split_mode, note, spent_at, created_at FROM expenses WHERE paid_by_user_id = $1 OR created_by = $1 ORDER BY spent_at DESC",
        )
        .bind(&auth_user.id)
        .fetch_all(state.pool())
        .await
        .unwrap_or_default();
        (Vec::new(), Vec::new(), e)
    };

    let post_rows = sqlx::query(
        "SELECT id, slug, title, excerpt, status, visibility, plain_text, published_at, created_at FROM posts WHERE author_id = $1 AND deleted_at IS NULL ORDER BY created_at DESC",
    )
    .bind(&auth_user.id)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default();

    let comment_rows = sqlx::query(
        "SELECT id, post_id, body, created_at FROM post_comments WHERE author_id = $1 AND deleted_at IS NULL ORDER BY created_at DESC",
    )
    .bind(&auth_user.id)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default();

    let review_rows = sqlx::query(
        "SELECT id, place_id, rating, body, created_at FROM place_reviews WHERE author_id = $1 AND deleted_at IS NULL ORDER BY created_at DESC",
    )
    .bind(&auth_user.id)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default();

    let photo_rows = sqlx::query(
        "SELECT id, trip_id, stop_id, caption, mime_type, width, height, size_bytes, created_at FROM photos WHERE uploaded_by = $1 AND deleted_at IS NULL ORDER BY created_at ASC",
    )
    .bind(&auth_user.id)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default();

    let blocked_rows = sqlx::query_scalar::<_, String>(
        "SELECT blocked_user_id FROM user_blocks WHERE blocker_id = $1",
    )
    .bind(&auth_user.id)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default();

    let mut stops_by_day: HashMap<String, Vec<Value>> = HashMap::new();
    for s in &stop_rows {
        let day_id: String = s.try_get("day_id").unwrap_or_default();
        stops_by_day.entry(day_id).or_default().push(json!({
            "id": s.try_get::<String, _>("id").unwrap_or_default(),
            "customName": s.try_get::<Option<String>, _>("custom_name").ok().flatten(),
            "placeId": s.try_get::<Option<String>, _>("place_id").ok().flatten(),
            "startTime": s.try_get::<String, _>("start_time").unwrap_or_default(),
            "durationMin": s.try_get::<i32, _>("duration_min").unwrap_or(60),
            "note": s.try_get::<Option<String>, _>("note").ok().flatten(),
            "cost": s.try_get::<Option<i32>, _>("cost").ok().flatten(),
            "status": s.try_get::<String, _>("status").unwrap_or_default(),
        }));
    }

    let mut days_by_trip: HashMap<String, Vec<Value>> = HashMap::new();
    for d in &day_rows {
        let trip_id: String = d.try_get("trip_id").unwrap_or_default();
        let day_id: String = d.try_get("id").unwrap_or_default();
        let day_stops = stops_by_day.remove(&day_id).unwrap_or_default();
        days_by_trip.entry(trip_id).or_default().push(json!({
            "id": day_id,
            "position": d.try_get::<i32, _>("position").unwrap_or(0),
            "label": d.try_get::<String, _>("label").unwrap_or_default(),
            "title": d.try_get::<String, _>("title").unwrap_or_default(),
            "stops": day_stops,
        }));
    }

    let created_at: DateTime<Utc> = user_row
        .try_get("created_at")
        .unwrap_or_else(|_| Utc::now());
    let email_verified_at: Option<DateTime<Utc>> =
        user_row.try_get("email_verified_at").ok().flatten();
    let totp_secret_enc: Option<String> = user_row.try_get("totp_secret_enc").ok().flatten();

    let now = Utc::now();
    let date_stamp = now.format("%Y-%m-%d").to_string();

    let bundle = json!({
        "schemaVersion": 1,
        "exportedAt": iso_millis(now),
        "profile": {
            "id": user_row.try_get::<String, _>("id").unwrap_or_default(),
            "email": user_row.try_get::<String, _>("email").unwrap_or_default(),
            "username": user_row.try_get::<String, _>("username").unwrap_or_default(),
            "displayName": user_row.try_get::<String, _>("display_name").unwrap_or_default(),
            "avatarUrl": user_row.try_get::<Option<String>, _>("avatar_url").ok().flatten(),
            "bio": user_row.try_get::<Option<String>, _>("bio").ok().flatten(),
            "emailVerifiedAt": email_verified_at.map(iso_millis),
            "totpEnabled": totp_secret_enc.is_some(),
            "createdAt": iso_millis(created_at),
        },
        "regions": region_rows.iter().map(|r| json!({
            "id": r.try_get::<String, _>("id").unwrap_or_default(),
            "scope": r.try_get::<String, _>("scope").unwrap_or_default(),
            "name": r.try_get::<String, _>("name").unwrap_or_default(),
            "mergedName": r.try_get::<Option<String>, _>("merged_name").ok().flatten(),
            "aka": r.try_get::<Option<String>, _>("aka").ok().flatten(),
            "note": r.try_get::<Option<String>, _>("note").ok().flatten(),
        })).collect::<Vec<_>>(),
        "places": place_rows.iter().map(|p| json!({
            "id": p.try_get::<String, _>("id").unwrap_or_default(),
            "regionId": p.try_get::<String, _>("region_id").unwrap_or_default(),
            "scope": p.try_get::<String, _>("scope").unwrap_or_default(),
            "name": p.try_get::<String, _>("name").unwrap_or_default(),
            "area": p.try_get::<String, _>("area").unwrap_or_default(),
            "category": p.try_get::<String, _>("category").unwrap_or_default(),
            "description": p.try_get::<String, _>("description").unwrap_or_default(),
            "mapQuery": p.try_get::<String, _>("map_query").unwrap_or_default(),
            "lat": p.try_get::<Option<f64>, _>("lat").ok().flatten(),
            "lng": p.try_get::<Option<f64>, _>("lng").ok().flatten(),
        })).collect::<Vec<_>>(),
        "trips": trip_rows.iter().map(|t| {
            let tid: String = t.try_get("id").unwrap_or_default();
            let t_created_at: DateTime<Utc> = t.try_get("created_at").unwrap_or_else(|_| Utc::now());
            let t_days = days_by_trip.remove(&tid).unwrap_or_default();
            json!({
                "id": tid,
                "name": t.try_get::<String, _>("name").unwrap_or_default(),
                "startDate": t.try_get::<Option<String>, _>("start_date").ok().flatten(),
                "departure": t.try_get::<Option<String>, _>("departure").ok().flatten(),
                "timezone": t.try_get::<String, _>("timezone").unwrap_or_else(|_| "Asia/Ho_Chi_Minh".to_string()),
                "budget": t.try_get::<Option<i32>, _>("budget").ok().flatten(),
                "status": t.try_get::<String, _>("status").unwrap_or_default(),
                "visibility": t.try_get::<String, _>("visibility").unwrap_or_default(),
                "createdAt": iso_millis(t_created_at),
                "days": t_days,
            })
        }).collect::<Vec<_>>(),
        "expenses": expense_rows.iter().map(|e| {
            let spent_at: DateTime<Utc> = e.try_get("spent_at").unwrap_or_else(|_| Utc::now());
            let e_created_at: DateTime<Utc> = e.try_get("created_at").unwrap_or_else(|_| Utc::now());
            json!({
                "id": e.try_get::<String, _>("id").unwrap_or_default(),
                "tripId": e.try_get::<String, _>("trip_id").unwrap_or_default(),
                "stopId": e.try_get::<Option<String>, _>("stop_id").ok().flatten(),
                "paidByUserId": e.try_get::<String, _>("paid_by_user_id").unwrap_or_default(),
                "title": e.try_get::<String, _>("title").unwrap_or_default(),
                "category": e.try_get::<String, _>("category").unwrap_or_default(),
                "amountVnd": e.try_get::<i32, _>("amount_vnd").unwrap_or(0),
                "splitMode": e.try_get::<String, _>("split_mode").unwrap_or_default(),
                "note": e.try_get::<Option<String>, _>("note").ok().flatten(),
                "spentAt": iso_millis(spent_at),
                "createdAt": iso_millis(e_created_at),
            })
        }).collect::<Vec<_>>(),
        "posts": post_rows.iter().map(|p| {
            let p_created_at: DateTime<Utc> = p.try_get("created_at").unwrap_or_else(|_| Utc::now());
            let p_published_at: Option<DateTime<Utc>> = p.try_get("published_at").ok().flatten();
            json!({
                "id": p.try_get::<String, _>("id").unwrap_or_default(),
                "slug": p.try_get::<String, _>("slug").unwrap_or_default(),
                "title": p.try_get::<String, _>("title").unwrap_or_default(),
                "excerpt": p.try_get::<String, _>("excerpt").unwrap_or_default(),
                "status": p.try_get::<String, _>("status").unwrap_or_default(),
                "visibility": p.try_get::<String, _>("visibility").unwrap_or_default(),
                "plainText": p.try_get::<String, _>("plain_text").unwrap_or_default(),
                "publishedAt": p_published_at.map(iso_millis),
                "createdAt": iso_millis(p_created_at),
            })
        }).collect::<Vec<_>>(),
        "comments": comment_rows.iter().map(|c| {
            let c_created_at: DateTime<Utc> = c.try_get("created_at").unwrap_or_else(|_| Utc::now());
            json!({
                "id": c.try_get::<String, _>("id").unwrap_or_default(),
                "postId": c.try_get::<String, _>("post_id").unwrap_or_default(),
                "body": c.try_get::<String, _>("body").unwrap_or_default(),
                "createdAt": iso_millis(c_created_at),
            })
        }).collect::<Vec<_>>(),
        "placeReviews": review_rows.iter().map(|r| {
            let r_created_at: DateTime<Utc> = r.try_get("created_at").unwrap_or_else(|_| Utc::now());
            json!({
                "id": r.try_get::<String, _>("id").unwrap_or_default(),
                "placeId": r.try_get::<String, _>("place_id").unwrap_or_default(),
                "rating": r.try_get::<i32, _>("rating").unwrap_or(0),
                "body": r.try_get::<String, _>("body").unwrap_or_default(),
                "createdAt": iso_millis(r_created_at),
            })
        }).collect::<Vec<_>>(),
        "photos": photo_rows.iter().map(|p| {
            let pid: String = p.try_get("id").unwrap_or_default();
            let p_created_at: DateTime<Utc> = p.try_get("created_at").unwrap_or_else(|_| Utc::now());
            json!({
                "id": pid,
                "tripId": p.try_get::<String, _>("trip_id").unwrap_or_default(),
                "stopId": p.try_get::<Option<String>, _>("stop_id").ok().flatten(),
                "caption": p.try_get::<Option<String>, _>("caption").ok().flatten(),
                "mimeType": p.try_get::<String, _>("mime_type").unwrap_or_else(|_| "image/webp".to_string()),
                "width": p.try_get::<i32, _>("width").unwrap_or(0),
                "height": p.try_get::<i32, _>("height").unwrap_or(0),
                "sizeBytes": p.try_get::<i32, _>("size_bytes").unwrap_or(0),
                "archivePath": format!("photos/{pid}.webp"),
                "createdAt": iso_millis(p_created_at),
            })
        }).collect::<Vec<_>>(),
        "blockedUserIds": blocked_rows,
    });

    let mut res = api_json(StatusCode::OK, bundle);
    if let Ok(cd) = HeaderValue::from_str(&format!(
        "attachment; filename=\"trip-tracker-export-{date_stamp}.json\""
    )) {
        res.headers_mut()
            .insert(HeaderName::from_static("content-disposition"), cd);
    }
    with_rate_limit(res, remaining, reset)
}

fn parse_place_history_query(
    query: &HashMap<String, String>,
) -> Result<(&'static str, i64), &'static str> {
    let action = match query.get("action").map(|s| s.as_str()) {
        None | Some("") | Some("all") => "all",
        Some("liked") => "liked",
        Some("unliked") => "unliked",
        Some("viewed") => "viewed",
        Some(_) => return Err("Bộ lọc lịch sử địa điểm không hợp lệ."),
    };
    let limit = match query.get("limit").map(|s| s.as_str()) {
        None | Some("") => 50,
        Some(raw) => {
            let n = raw
                .parse::<i64>()
                .map_err(|_| "Giới hạn số lượng không hợp lệ.")?;
            if !(1..=100).contains(&n) {
                return Err("Giới hạn số lượng phải từ 1 đến 100.");
            }
            n
        }
    };
    Ok((action, limit))
}

fn row_to_place_dto(row: &sqlx::postgres::PgRow, liked_by_me: bool) -> Value {
    let created_at: DateTime<Utc> = row.try_get("created_at").unwrap_or_else(|_| Utc::now());
    let updated_at: DateTime<Utc> = row.try_get("updated_at").unwrap_or_else(|_| Utc::now());
    let tags: Value = row.try_get("tags").unwrap_or_else(|_| json!([]));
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
        "likedByMe": liked_by_me,
        "createdAt": iso_millis(created_at),
        "updatedAt": iso_millis(updated_at),
    })
}

async fn handle_place_history_get(req: Request) -> Response {
    let state = get_state().await;
    let (auth_user, remaining, reset) =
        match authenticate_and_rate_limit(&state, "account.place-history.get", req.headers()).await
        {
            Ok(v) => v,
            Err(res) => return res,
        };

    let query = parse_query_params(req.uri());
    let (action_filter, limit) = match parse_place_history_query(&query) {
        Ok(v) => v,
        Err(msg) => {
            return with_rate_limit(
                api_error(StatusCode::BAD_REQUEST, "VALIDATION_ERROR", msg),
                remaining,
                reset,
            );
        }
    };

    let liked_rows = sqlx::query(
        r#"
        SELECT
            pl.created_at AS liked_at,
            r.name AS region_name,
            p.id, p.region_id, p.owner_id, p.scope, p.name, p.area, p.category,
            p.description, p.map_query, p.price_range, p.best_time, p.duration_min,
            p.tags, p.hot, p.note, p.lat, p.lng, p.forked_from, p.likes_count,
            p.is_active, p.created_at, p.updated_at
        FROM place_likes pl
        JOIN places p ON pl.place_id = p.id
        JOIN regions r ON p.region_id = r.id
        WHERE pl.user_id = $1
        ORDER BY pl.created_at DESC
        LIMIT 100
        "#,
    )
    .bind(&auth_user.id)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default();

    let mut liked_places = Vec::new();
    let mut liked_ids = HashSet::new();
    for row in &liked_rows {
        let pid: String = row.try_get("id").unwrap_or_default();
        liked_ids.insert(pid);
        let scope: String = row.try_get("scope").unwrap_or_default();
        let owner_id: Option<String> = row.try_get("owner_id").ok().flatten();
        let is_active: bool = row.try_get("is_active").unwrap_or(true);
        if !can_view_place(
            &auth_user.id,
            &auth_user.role,
            &scope,
            owner_id.as_deref(),
            is_active,
        ) {
            continue;
        }
        let liked_at: DateTime<Utc> = row.try_get("liked_at").unwrap_or_else(|_| Utc::now());
        liked_places.push(json!({
            "place": row_to_place_dto(row, true),
            "regionName": row.try_get::<String, _>("region_name").unwrap_or_default(),
            "likedAt": iso_millis(liked_at),
        }));
    }

    if liked_rows.len() >= 100
        && let Ok(all_ids) =
            sqlx::query_scalar::<_, String>("SELECT place_id FROM place_likes WHERE user_id = $1")
                .bind(&auth_user.id)
                .fetch_all(state.pool())
                .await
    {
        liked_ids.extend(all_ids);
    }

    let history_rows = if action_filter == "all" {
        sqlx::query(
            r#"
            SELECT
                h.id AS entry_id, h.action AS entry_action, h.created_at AS entry_created_at,
                r.name AS region_name,
                p.id, p.region_id, p.owner_id, p.scope, p.name, p.area, p.category,
                p.description, p.map_query, p.price_range, p.best_time, p.duration_min,
                p.tags, p.hot, p.note, p.lat, p.lng, p.forked_from, p.likes_count,
                p.is_active, p.created_at, p.updated_at
            FROM user_place_history h
            JOIN places p ON h.place_id = p.id
            JOIN regions r ON p.region_id = r.id
            WHERE h.user_id = $1
            ORDER BY h.created_at DESC
            LIMIT $2
            "#,
        )
        .bind(&auth_user.id)
        .bind(limit)
        .fetch_all(state.pool())
        .await
        .unwrap_or_default()
    } else {
        sqlx::query(
            r#"
            SELECT
                h.id AS entry_id, h.action AS entry_action, h.created_at AS entry_created_at,
                r.name AS region_name,
                p.id, p.region_id, p.owner_id, p.scope, p.name, p.area, p.category,
                p.description, p.map_query, p.price_range, p.best_time, p.duration_min,
                p.tags, p.hot, p.note, p.lat, p.lng, p.forked_from, p.likes_count,
                p.is_active, p.created_at, p.updated_at
            FROM user_place_history h
            JOIN places p ON h.place_id = p.id
            JOIN regions r ON p.region_id = r.id
            WHERE h.user_id = $1 AND h.action = $2
            ORDER BY h.created_at DESC
            LIMIT $3
            "#,
        )
        .bind(&auth_user.id)
        .bind(action_filter)
        .bind(limit)
        .fetch_all(state.pool())
        .await
        .unwrap_or_default()
    };

    let mut history = Vec::new();
    for row in &history_rows {
        let scope: String = row.try_get("scope").unwrap_or_default();
        let owner_id: Option<String> = row.try_get("owner_id").ok().flatten();
        let is_active: bool = row.try_get("is_active").unwrap_or(true);
        if !can_view_place(
            &auth_user.id,
            &auth_user.role,
            &scope,
            owner_id.as_deref(),
            is_active,
        ) {
            continue;
        }
        let pid: String = row.try_get("id").unwrap_or_default();
        let is_liked = liked_ids.contains(&pid);
        let entry_created_at: DateTime<Utc> = row
            .try_get("entry_created_at")
            .unwrap_or_else(|_| Utc::now());
        history.push(json!({
            "id": row.try_get::<String, _>("entry_id").unwrap_or_default(),
            "action": row.try_get::<String, _>("entry_action").unwrap_or_default(),
            "createdAt": iso_millis(entry_created_at),
            "place": row_to_place_dto(row, is_liked),
            "regionName": row.try_get::<String, _>("region_name").unwrap_or_default(),
            "currentlyLiked": is_liked,
        }));
    }

    let liked_count = liked_places.len();
    let res = api_json(
        StatusCode::OK,
        json!({
            "likedPlaces": liked_places,
            "history": history,
            "likedCount": liked_count,
        }),
    );
    with_rate_limit(res, remaining, reset)
}

async fn handle_place_history_delete(req: Request) -> Response {
    let state = get_state().await;
    let (auth_user, remaining, reset) =
        match authenticate_and_rate_limit(&state, "account.place-history.delete", req.headers())
            .await
        {
            Ok(v) => v,
            Err(res) => return res,
        };

    if let Err(res) = check_csrf(req.headers(), req.method(), &state.config.web_app_url) {
        return with_rate_limit(res, remaining, reset);
    }

    let deleted_count: i64 = sqlx::query_scalar(
        "WITH d AS (DELETE FROM user_place_history WHERE user_id = $1 RETURNING id) SELECT COUNT(*) FROM d",
    )
    .bind(&auth_user.id)
    .fetch_one(state.pool())
    .await
    .unwrap_or(0);

    let res = api_json(StatusCode::OK, json!({ "deletedCount": deleted_count }));
    with_rate_limit(res, remaining, reset)
}

async fn handle_account_delete(req: Request) -> Response {
    let state = get_state().await;
    let (auth_user, remaining, reset) =
        match authenticate_and_rate_limit(&state, "account.delete", req.headers()).await {
            Ok(v) => v,
            Err(res) => return res,
        };

    if let Err(res) = check_csrf(req.headers(), req.method(), &state.config.web_app_url) {
        return with_rate_limit(res, remaining, reset);
    }

    if auth_user.id == ANONYMOUS_AUTHOR_USER_ID {
        return with_rate_limit(
            api_error(
                StatusCode::FORBIDDEN,
                "FORBIDDEN",
                "Không thể xóa tài khoản hệ thống.",
            ),
            remaining,
            reset,
        );
    }

    let ip_raw = req
        .headers()
        .get("x-forwarded-for")
        .or_else(|| req.headers().get("x-real-ip"))
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string())
        .or_else(|| Some(client_ip_key(req.headers())));
    let user_agent = req
        .headers()
        .get("user-agent")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.chars().take(255).collect::<String>());

    let body = match read_json_body(req).await {
        Ok(v) => v,
        Err(res) => return with_rate_limit(res, remaining, reset),
    };

    let Some(obj) = body.as_object() else {
        return with_rate_limit(
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Dữ liệu xác nhận xóa tài khoản chưa hợp lệ.",
            ),
            remaining,
            reset,
        );
    };

    let Some(action) = obj
        .get("publishedPostsAction")
        .and_then(|v| v.as_str())
        .filter(|s| *s == "delete" || *s == "anonymize")
    else {
        return with_rate_limit(
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Dữ liệu xác nhận xóa tài khoản chưa hợp lệ.",
            ),
            remaining,
            reset,
        );
    };

    let confirm_ok = obj
        .get("confirmPhrase")
        .and_then(|v| v.as_str())
        .is_some_and(|s| s.trim().to_ascii_uppercase() == DELETE_ACCOUNT_CONFIRM_PHRASE);
    if !confirm_ok {
        return with_rate_limit(
            api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Vui lòng nhập chính xác cụm từ \"XOA TAI KHOAN\" để xác nhận.",
            ),
            remaining,
            reset,
        );
    }

    let password_input = match obj.get("password") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => {
            if s.len() > 200 {
                return with_rate_limit(
                    api_error(
                        StatusCode::BAD_REQUEST,
                        "VALIDATION_ERROR",
                        "Mật khẩu tối đa 200 ký tự.",
                    ),
                    remaining,
                    reset,
                );
            }
            Some(s.clone())
        }
        Some(_) => {
            return with_rate_limit(
                api_error(
                    StatusCode::BAD_REQUEST,
                    "VALIDATION_ERROR",
                    "Dữ liệu xác nhận xóa tài khoản chưa hợp lệ.",
                ),
                remaining,
                reset,
            );
        }
    };

    let user_password_hash: Option<String> = sqlx::query_scalar(
        "SELECT password_hash FROM users WHERE id = $1 AND deleted_at IS NULL LIMIT 1",
    )
    .bind(&auth_user.id)
    .fetch_optional(state.pool())
    .await
    .ok()
    .flatten()
    .flatten();

    if let Some(ref hash) = user_password_hash
        && !hash.is_empty()
    {
        let plain = password_input.as_deref().unwrap_or("");
        if plain.is_empty() {
            return with_rate_limit(
                api_error(
                    StatusCode::UNAUTHORIZED,
                    "INVALID_CREDENTIALS",
                    "Vui lòng nhập mật khẩu hiện tại để xác nhận xóa tài khoản.",
                ),
                remaining,
                reset,
            );
        }
        if !tt_auth::verify_password(hash, plain) {
            return with_rate_limit(
                api_error(
                    StatusCode::UNAUTHORIZED,
                    "INVALID_CREDENTIALS",
                    "Mật khẩu xác nhận không chính xác.",
                ),
                remaining,
                reset,
            );
        }
    }

    let mut tx = match state.pool().begin().await {
        Ok(tx) => tx,
        Err(err) => {
            tracing::error!(error = %err, "Failed to begin account deletion transaction");
            return with_rate_limit(
                api_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL_ERROR",
                    "Không thể xóa tài khoản lúc này.",
                ),
                remaining,
                reset,
            );
        }
    };

    let owned_trip_ids: Vec<String> =
        sqlx::query_scalar("SELECT id FROM trips WHERE owner_id = $1")
            .bind(&auth_user.id)
            .fetch_all(&mut *tx)
            .await
            .unwrap_or_default();

    let photo_rows = if !owned_trip_ids.is_empty() {
        sqlx::query(
            "SELECT id, storage_key, thumb_key FROM photos WHERE uploaded_by = $1 OR trip_id = ANY($2)",
        )
        .bind(&auth_user.id)
        .bind(&owned_trip_ids)
        .fetch_all(&mut *tx)
        .await
        .unwrap_or_default()
    } else {
        sqlx::query("SELECT id, storage_key, thumb_key FROM photos WHERE uploaded_by = $1")
            .bind(&auth_user.id)
            .fetch_all(&mut *tx)
            .await
            .unwrap_or_default()
    };

    let mut storage_keys_to_delete = HashSet::new();
    for p in &photo_rows {
        if let Ok(k) = p.try_get::<String, _>("storage_key") {
            storage_keys_to_delete.insert(k);
        }
        if let Ok(k) = p.try_get::<String, _>("thumb_key") {
            storage_keys_to_delete.insert(k);
        }
    }

    let user_posts = sqlx::query("SELECT id, status, deleted_at FROM posts WHERE author_id = $1")
        .bind(&auth_user.id)
        .fetch_all(&mut *tx)
        .await
        .unwrap_or_default();

    let mut deleted_posts_count: usize = 0;
    let mut anonymized_posts_count: usize = 0;

    if action == "anonymize" {
        let _ = sqlx::query(
            r#"
            INSERT INTO users (id, email, email_verified_at, password_hash, username, display_name, avatar_url, bio, totp_secret_enc, deleted_at, created_at, updated_at)
            VALUES ($1, 'anonymous-author@deleted.invalid', NULL, NULL, 'tac-gia-an-danh', $2, NULL, NULL, NULL, to_timestamp(0), to_timestamp(0), to_timestamp(0))
            ON CONFLICT (id) DO NOTHING
            "#,
        )
        .bind(ANONYMOUS_AUTHOR_USER_ID)
        .bind(ANONYMOUS_AUTHOR_DISPLAY_NAME)
        .execute(&mut *tx)
        .await;

        let mut published_ids = Vec::new();
        let mut non_published_ids = Vec::new();
        for p in &user_posts {
            let pid: String = p.try_get("id").unwrap_or_default();
            let status: String = p.try_get("status").unwrap_or_default();
            let deleted_at: Option<DateTime<Utc>> = p.try_get("deleted_at").ok().flatten();
            if status == "published" && deleted_at.is_none() {
                published_ids.push(pid);
            } else {
                non_published_ids.push(pid);
            }
        }

        if !published_ids.is_empty() {
            let _ = sqlx::query(
                "UPDATE posts SET author_id = $1, trip_id = NULL, cover_photo_id = NULL, updated_at = now() WHERE id = ANY($2)",
            )
            .bind(ANONYMOUS_AUTHOR_USER_ID)
            .bind(&published_ids)
            .execute(&mut *tx)
            .await;
            anonymized_posts_count = published_ids.len();
        }
        if !non_published_ids.is_empty() {
            let _ = sqlx::query("DELETE FROM posts WHERE id = ANY($1)")
                .bind(&non_published_ids)
                .execute(&mut *tx)
                .await;
            deleted_posts_count = non_published_ids.len();
        }
    } else if !user_posts.is_empty() {
        let _ = sqlx::query("DELETE FROM posts WHERE author_id = $1")
            .bind(&auth_user.id)
            .execute(&mut *tx)
            .await;
        deleted_posts_count = user_posts.len();
    }

    for table_sql in [
        "DELETE FROM sessions WHERE user_id = $1",
        "DELETE FROM admin_sessions WHERE user_id = $1",
        "DELETE FROM auth_tokens WHERE user_id = $1",
        "DELETE FROM recovery_codes WHERE user_id = $1",
        "DELETE FROM oauth_accounts WHERE user_id = $1",
        "DELETE FROM push_subscriptions WHERE user_id = $1",
        "DELETE FROM user_reminder_preferences WHERE user_id = $1",
        "DELETE FROM notifications WHERE user_id = $1",
        "DELETE FROM user_blocks WHERE blocker_id = $1 OR blocked_user_id = $1",
        "DELETE FROM post_likes WHERE user_id = $1",
        "DELETE FROM post_bookmarks WHERE user_id = $1",
        "DELETE FROM post_comments WHERE author_id = $1",
        "DELETE FROM place_reviews WHERE author_id = $1",
        "DELETE FROM place_likes WHERE user_id = $1",
        "DELETE FROM user_place_history WHERE user_id = $1",
        "DELETE FROM user_event_consents WHERE user_id = $1",
        "DELETE FROM trip_members WHERE user_id = $1",
    ] {
        let _ = sqlx::query(table_sql)
            .bind(&auth_user.id)
            .execute(&mut *tx)
            .await;
    }

    let deleted_web_analytics: i64 = sqlx::query_scalar(
        "WITH d AS (DELETE FROM web_analytics_events WHERE user_id = $1 RETURNING id) SELECT COUNT(*) FROM d",
    )
    .bind(&auth_user.id)
    .fetch_one(&mut *tx)
    .await
    .unwrap_or(0);

    let deleted_legacy_events: i64 = sqlx::query_scalar(
        "WITH d AS (DELETE FROM user_events WHERE user_id = $1 RETURNING id) SELECT COUNT(*) FROM d",
    )
    .bind(&auth_user.id)
    .fetch_one(&mut *tx)
    .await
    .unwrap_or(0);

    let deleted_analytics_events_count = deleted_web_analytics + deleted_legacy_events;

    if !owned_trip_ids.is_empty() {
        let _ = sqlx::query("DELETE FROM trips WHERE id = ANY($1)")
            .bind(&owned_trip_ids)
            .execute(&mut *tx)
            .await;
    }

    let _ = sqlx::query("DELETE FROM photos WHERE uploaded_by = $1")
        .bind(&auth_user.id)
        .execute(&mut *tx)
        .await;
    let _ = sqlx::query("DELETE FROM places WHERE owner_id = $1 AND scope = 'private'")
        .bind(&auth_user.id)
        .execute(&mut *tx)
        .await;
    let _ = sqlx::query("DELETE FROM regions WHERE owner_id = $1 AND scope = 'private'")
        .bind(&auth_user.id)
        .execute(&mut *tx)
        .await;

    let tombstone_token = Uuid::new_v4().simple().to_string()[..12].to_string();
    let tombstone_email = format!("deleted-{tombstone_token}@deleted.invalid");
    let tombstone_username = format!("deleted_{tombstone_token}");

    let _ = sqlx::query(
        r#"
        UPDATE users
        SET email = $1,
            email_verified_at = NULL,
            password_hash = NULL,
            username = $2,
            display_name = 'Tài khoản đã xóa',
            avatar_url = NULL,
            bio = NULL,
            totp_secret_enc = NULL,
            analytics_consent_version = NULL,
            analytics_consent_updated_at = NULL,
            deleted_at = now(),
            updated_at = now()
        WHERE id = $3
        "#,
    )
    .bind(&tombstone_email)
    .bind(&tombstone_username)
    .bind(&auth_user.id)
    .execute(&mut *tx)
    .await;

    let ip_prefix = tt_auth::crypto::extract_ip_prefix(ip_raw).unwrap_or_else(|_| "unknown".into());
    let audit_id = Uuid::new_v4().to_string();
    let _ = sqlx::query(
        r#"
        INSERT INTO audit_log (id, user_id, action, ip_prefix, user_agent, metadata, created_at)
        VALUES ($1, $2, 'account.delete', $3, $4, $5, now())
        "#,
    )
    .bind(&audit_id)
    .bind(&auth_user.id)
    .bind(&ip_prefix)
    .bind(&user_agent)
    .bind(json!({
        "publishedPostsAction": action,
        "deletedTripsCount": owned_trip_ids.len(),
        "deletedPhotosCount": photo_rows.len(),
        "deletedPostsCount": deleted_posts_count,
        "anonymizedPostsCount": anonymized_posts_count,
    }))
    .execute(&mut *tx)
    .await;

    if let Err(err) = tx.commit().await {
        tracing::error!(error = %err, "Failed to commit account deletion transaction");
        return with_rate_limit(
            api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "Không thể xóa tài khoản lúc này.",
            ),
            remaining,
            reset,
        );
    }

    for key in storage_keys_to_delete {
        let candidate = state.config.storage_dir.join(&key);
        if candidate.starts_with(&state.config.storage_dir) {
            let _ = tokio::fs::remove_file(candidate).await;
        }
    }

    let mut res = api_json(
        StatusCode::OK,
        json!({
            "deleted": true,
            "publishedPostsAction": action,
            "deletedTripsCount": owned_trip_ids.len(),
            "deletedPhotosCount": photo_rows.len(),
            "deletedPostsCount": deleted_posts_count,
            "anonymizedPostsCount": anonymized_posts_count,
            "deletedAnalyticsEventsCount": deleted_analytics_events_count,
        }),
    );

    res.headers_mut().insert(
        axum::http::HeaderName::from_static("clear-site-data"),
        axum::http::HeaderValue::from_static("\"cache\""),
    );
    crate::api::auth::append_set_cookie(
        &mut res,
        &crate::api::auth::build_clear_session_set_cookie(&state),
    );
    crate::api::auth::append_set_cookie(
        &mut res,
        "tt_session=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0",
    );
    res.headers_mut().insert(
        axum::http::HeaderName::from_static("clear-site-data"),
        axum::http::HeaderValue::from_static("\"cache\""),
    );
    with_rate_limit(res, remaining, reset)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_avatar_url_accepts_system_paths_and_https() {
        assert!(is_safe_avatar_url("/api/media/abc.webp"));
        assert!(is_safe_avatar_url("/seed-images/place.webp"));
        assert!(is_safe_avatar_url("https://example.com/avatar.png"));
        assert!(!is_safe_avatar_url("http://example.com/avatar.png"));
        assert!(!is_safe_avatar_url("https://user:pass@example.com/a.png"));
        assert!(!is_safe_avatar_url("/api/media/../secret"));
        assert!(!is_safe_avatar_url("javascript:alert(1)"));
        assert!(!is_safe_avatar_url(""));
    }

    #[test]
    fn username_validation_matches_shared_schema() {
        assert!(is_valid_username("jake_pham-01.dev"));
        assert!(!is_valid_username("ab"));
        assert!(!is_valid_username("Jake"));
        assert!(!is_valid_username("bad name"));
    }

    #[test]
    fn place_history_query_parsing_validates_action_and_limit() {
        let empty = HashMap::new();
        assert_eq!(parse_place_history_query(&empty), Ok(("all", 50)));

        let mut custom = HashMap::new();
        custom.insert("action".into(), "liked".into());
        custom.insert("limit".into(), "25".into());
        assert_eq!(parse_place_history_query(&custom), Ok(("liked", 25)));

        custom.insert("action".into(), "invalid".into());
        assert!(parse_place_history_query(&custom).is_err());

        custom.insert("action".into(), "viewed".into());
        custom.insert("limit".into(), "101".into());
        assert!(parse_place_history_query(&custom).is_err());
    }
}
