use askama::Template;
use axum::extract::Query;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde::Deserialize;
use sqlx::Row;

use crate::http::authenticate_request;
use crate::state::get_state;

use super::format::short_text;
use super::{TokenQuery, auth_ctx, not_found_response, render_html, render_private_html};

#[derive(Debug, Deserialize, Default)]
pub(crate) struct LoginQuery {
    pub next: Option<String>,
    pub oauth_error: Option<String>,
    pub message: Option<String>,
}

pub(crate) fn is_google_oauth_enabled() -> bool {
    let id = std::env::var("GOOGLE_CLIENT_ID")
        .ok()
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let secret = std::env::var("GOOGLE_CLIENT_SECRET")
        .ok()
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    !id.is_empty() && !secret.is_empty()
}

pub(crate) fn sanitize_next_path(raw: Option<&str>) -> String {
    match raw {
        Some(val) => {
            let trimmed = val.trim();
            if trimmed.starts_with('/') && !trimmed.starts_with("//") {
                trimmed.to_string()
            } else {
                String::new()
            }
        }
        None => String::new(),
    }
}

pub(crate) fn sanitize_oauth_error(
    code_raw: Option<&str>,
    msg_raw: Option<&str>,
) -> (String, String) {
    let code = code_raw.unwrap_or("").trim();
    let default_msg = match code {
        "OAUTH_NOT_CONFIGURED" => "Đăng nhập Google chưa được cấu hình trên máy chủ.",
        "OAUTH_STATE_MISMATCH" => {
            "Phiên đăng nhập Google đã hết hạn hoặc không hợp lệ. Vui lòng thử lại."
        }
        "OAUTH_FAILED" => "Đăng nhập Google thất bại. Vui lòng thử lại.",
        "OAUTH_UNVERIFIED_LINK_BLOCKED" => {
            "Email Google chưa được xác minh hoặc không thể liên kết tự động."
        }
        _ => return (String::new(), String::new()),
    };
    let clean_msg: String = msg_raw
        .unwrap_or("")
        .chars()
        .filter(|c| !c.is_control())
        .take(200)
        .collect::<String>()
        .trim()
        .to_string();
    let flash = if clean_msg.is_empty() {
        default_msg.to_string()
    } else {
        clean_msg
    };
    (code.to_string(), flash)
}

#[derive(Clone, Debug)]
pub struct SessionItem {
    pub id: String,
    pub device_kind: String,
    pub ip_prefix: String,
    pub last_used_at: String,
    pub is_current: bool,
}

#[derive(Clone, Debug)]
pub struct NotificationItem {
    pub title: String,
    pub body: String,
    pub created_at: String,
}

#[derive(Clone, Debug)]
pub struct DevMailItem {
    pub subject: String,
    pub to: String,
    pub created_at: String,
    pub preview: String,
}

#[derive(Template)]
#[template(path = "web/me.html")]
pub(crate) struct MeTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
    user_email: String,
    user_role: String,
    trip_count: i64,
    post_count: i64,
    liked_count: i64,
    unread_notifications: i64,
}

#[derive(Template)]
#[template(path = "web/profile.html")]
pub(crate) struct ProfileTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
    display_name: String,
    username: String,
    bio: String,
}

#[derive(Template)]
#[template(path = "web/auth_login.html")]
pub(crate) struct AuthLoginTemplate {
    pub active_nav: &'static str,
    pub is_authenticated: bool,
    pub user_display_name: String,
    #[allow(dead_code)]
    pub google_oauth_enabled: bool,
    #[allow(dead_code)]
    pub next_path: String,
    #[allow(dead_code)]
    pub oauth_error_code: String,
    #[allow(dead_code)]
    pub oauth_flash_message: String,
}

#[derive(Template)]
#[template(path = "web/auth_register.html")]
pub(crate) struct AuthRegisterTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
}

#[derive(Template)]
#[template(path = "web/auth_forgot.html")]
pub(crate) struct AuthForgotTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
}

#[derive(Template)]
#[template(path = "web/auth_reset.html")]
pub(crate) struct AuthResetTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
    token: String,
}

#[derive(Template)]
#[template(path = "web/auth_magic.html")]
pub(crate) struct AuthMagicTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
    token: String,
}

#[derive(Template)]
#[template(path = "web/auth_verify.html")]
pub(crate) struct AuthVerifyTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
    token: String,
}

#[derive(Template)]
#[template(path = "web/settings_devices.html")]
pub(crate) struct SettingsDevicesTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
    sessions: Vec<SessionItem>,
}

#[derive(Template)]
#[template(path = "web/settings_notifications.html")]
pub(crate) struct SettingsNotificationsTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
    notifications: Vec<NotificationItem>,
}

#[derive(Template)]
#[template(path = "web/settings_security.html")]
pub(crate) struct SettingsSecurityTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
    has_2fa: bool,
}

#[derive(Template)]
#[template(path = "web/info_page.html")]
pub(crate) struct InfoPageTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
    badge: &'static str,
    page_title: &'static str,
    subtitle: &'static str,
    paragraphs: Vec<&'static str>,
    cta_href: String,
    cta_label: &'static str,
}

#[derive(Template)]
#[template(path = "web/dev_mail.html")]
pub(crate) struct DevMailTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
    emails: Vec<DevMailItem>,
}

#[derive(Template)]
#[template(path = "web/not_found.html")]
pub(crate) struct NotFoundTemplate {
    pub active_nav: &'static str,
    pub is_authenticated: bool,
    pub user_display_name: String,
}

pub(crate) async fn me_handler(headers: HeaderMap) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);

    let (user_email, user_role, trip_count, post_count, liked_count, unread_notifications) =
        if let Some(u) = &user {
            let tc: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM trips WHERE deleted_at IS NULL AND (owner_id = $1 OR id IN (SELECT trip_id FROM trip_members WHERE user_id = $1))",
            )
            .bind(&u.id)
            .fetch_one(state.pool())
            .await
            .unwrap_or(0);
            let pc: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM posts WHERE author_id = $1 AND deleted_at IS NULL",
            )
            .bind(&u.id)
            .fetch_one(state.pool())
            .await
            .unwrap_or(0);
            let lc: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM place_likes WHERE user_id = $1")
                .bind(&u.id)
                .fetch_one(state.pool())
                .await
                .unwrap_or(0);
            let nc: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM notifications WHERE user_id = $1 AND read_at IS NULL",
            )
            .bind(&u.id)
            .fetch_one(state.pool())
            .await
            .unwrap_or(0);
            (u.email.clone(), u.role.clone(), tc, pc, lc, nc)
        } else {
            (String::new(), String::new(), 0, 0, 0, 0)
        };

    render_private_html(
        MeTemplate {
            active_nav: "me",
            is_authenticated,
            user_display_name,
            user_email,
            user_role,
            trip_count,
            post_count,
            liked_count,
            unread_notifications,
        },
        StatusCode::OK,
    )
}

pub(crate) async fn profile_handler(headers: HeaderMap) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);

    let (display_name, username, bio) = if let Some(u) = &user {
        let row = sqlx::query(
            "SELECT display_name, COALESCE(username, '') AS username, COALESCE(bio, '') AS bio FROM users WHERE id = $1 LIMIT 1",
        )
        .bind(&u.id)
        .fetch_optional(state.pool())
        .await
        .ok()
        .flatten();
        match row {
            Some(r) => (
                r.try_get("display_name")
                    .unwrap_or_else(|_| u.display_name.clone()),
                r.try_get("username").unwrap_or_default(),
                r.try_get("bio").unwrap_or_default(),
            ),
            None => (u.display_name.clone(), String::new(), String::new()),
        }
    } else {
        (String::new(), String::new(), String::new())
    };

    render_private_html(
        ProfileTemplate {
            active_nav: "me",
            is_authenticated,
            user_display_name,
            display_name,
            username,
            bio,
        },
        StatusCode::OK,
    )
}

pub(crate) async fn login_handler(headers: HeaderMap, Query(q): Query<LoginQuery>) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);
    let google_oauth_enabled = is_google_oauth_enabled();
    let next_path = sanitize_next_path(q.next.as_deref());
    let (oauth_error_code, oauth_flash_message) =
        sanitize_oauth_error(q.oauth_error.as_deref(), q.message.as_deref());
    render_html(
        AuthLoginTemplate {
            active_nav: "me",
            is_authenticated,
            user_display_name,
            google_oauth_enabled,
            next_path,
            oauth_error_code,
            oauth_flash_message,
        },
        StatusCode::OK,
    )
}

pub(crate) async fn register_handler(headers: HeaderMap) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);
    render_html(
        AuthRegisterTemplate {
            active_nav: "me",
            is_authenticated,
            user_display_name,
        },
        StatusCode::OK,
    )
}

pub(crate) async fn forgot_password_handler(headers: HeaderMap) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);
    render_html(
        AuthForgotTemplate {
            active_nav: "me",
            is_authenticated,
            user_display_name,
        },
        StatusCode::OK,
    )
}

pub(crate) async fn reset_password_handler(
    headers: HeaderMap,
    Query(q): Query<TokenQuery>,
) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);
    render_html(
        AuthResetTemplate {
            active_nav: "me",
            is_authenticated,
            user_display_name,
            token: q.token.unwrap_or_default(),
        },
        StatusCode::OK,
    )
}

pub(crate) async fn magic_link_handler(
    headers: HeaderMap,
    Query(q): Query<TokenQuery>,
) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);
    render_html(
        AuthMagicTemplate {
            active_nav: "me",
            is_authenticated,
            user_display_name,
            token: q.token.unwrap_or_default(),
        },
        StatusCode::OK,
    )
}

pub(crate) async fn verify_email_handler(
    headers: HeaderMap,
    Query(q): Query<TokenQuery>,
) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);
    render_html(
        AuthVerifyTemplate {
            active_nav: "me",
            is_authenticated,
            user_display_name,
            token: q.token.unwrap_or_default(),
        },
        StatusCode::OK,
    )
}

pub(crate) async fn settings_devices_handler(headers: HeaderMap) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);

    let sessions = if let Some(u) = &user {
        sqlx::query(
            "SELECT id, COALESCE(device_kind, 'Trình duyệt') AS device_kind, COALESCE(ip_prefix, '') AS ip_prefix, to_char(last_used_at, 'YYYY-MM-DD HH24:MI') AS last_used_at FROM sessions WHERE user_id = $1 AND expires_at > now() ORDER BY last_used_at DESC",
        )
        .bind(&u.id)
        .fetch_all(state.pool())
        .await
        .unwrap_or_default()
        .into_iter()
        .filter_map(|r| {
            let id: String = r.try_get("id").ok()?;
            Some(SessionItem {
                is_current: id == u.session_id,
                id,
                device_kind: r.try_get("device_kind").unwrap_or_default(),
                ip_prefix: r.try_get("ip_prefix").unwrap_or_default(),
                last_used_at: r.try_get("last_used_at").unwrap_or_default(),
            })
        })
        .collect()
    } else {
        vec![]
    };

    render_private_html(
        SettingsDevicesTemplate {
            active_nav: "me",
            is_authenticated,
            user_display_name,
            sessions,
        },
        StatusCode::OK,
    )
}

pub(crate) async fn settings_notifications_handler(headers: HeaderMap) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);

    let notifications = if let Some(u) = &user {
        sqlx::query(
            "SELECT COALESCE(title, 'Thông báo') AS title, COALESCE(body, '') AS body, to_char(created_at, 'YYYY-MM-DD HH24:MI') AS created_at FROM notifications WHERE user_id = $1 ORDER BY created_at DESC LIMIT 30",
        )
        .bind(&u.id)
        .fetch_all(state.pool())
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|r| NotificationItem {
            title: r.try_get("title").unwrap_or_default(),
            body: r.try_get("body").unwrap_or_default(),
            created_at: r.try_get("created_at").unwrap_or_default(),
        })
        .collect()
    } else {
        vec![]
    };

    render_private_html(
        SettingsNotificationsTemplate {
            active_nav: "me",
            is_authenticated,
            user_display_name,
            notifications,
        },
        StatusCode::OK,
    )
}

pub(crate) async fn settings_security_handler(headers: HeaderMap) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);

    let has_2fa = if let Some(u) = &user {
        sqlx::query_scalar::<_, bool>(
            "SELECT totp_secret_enc IS NOT NULL FROM users WHERE id = $1 LIMIT 1",
        )
        .bind(&u.id)
        .fetch_one(state.pool())
        .await
        .unwrap_or(false)
    } else {
        false
    };

    render_private_html(
        SettingsSecurityTemplate {
            active_nav: "me",
            is_authenticated,
            user_display_name,
            has_2fa,
        },
        StatusCode::OK,
    )
}

pub(crate) async fn about_handler(headers: HeaderMap) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);
    render_html(
        InfoPageTemplate {
            active_nav: "home",
            is_authenticated,
            user_display_name,
            badge: "Giới thiệu",
            page_title: "Về TripTracker",
            subtitle: "Nền tảng lập lịch trình du lịch Việt Nam theo triết lý local-first, zero-cost.",
            paragraphs: vec![
                "TripTracker giúp bạn tổng hợp địa điểm trên khắp 63 tỉnh thành, sắp xếp lịch trình theo từng ngày và chia sẻ nhanh cho nhóm bạn đồng hành.",
                "Mọi dữ liệu cá nhân được bảo vệ theo tiêu chuẩn Nghị định 13/2023/NĐ-CP với khả năng xuất và xóa dữ liệu chủ động.",
            ],
            cta_href: "/explore".to_string(),
            cta_label: "Bắt đầu khám phá",
        },
        StatusCode::OK,
    )
}

pub(crate) async fn terms_handler(headers: HeaderMap) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);
    render_html(
        InfoPageTemplate {
            active_nav: "home",
            is_authenticated,
            user_display_name,
            badge: "Pháp lý",
            page_title: "Điều khoản sử dụng",
            subtitle: "Quy định chung khi sử dụng dịch vụ TripTracker.",
            paragraphs: vec![
                "Người dùng chịu trách nhiệm về nội dung lịch trình, đánh giá địa điểm và bài viết chia sẻ công khai.",
                "Nghiêm cấm hành vi spam, phát tán thông tin sai lệch hoặc xâm phạm quyền riêng tư của thành viên khác.",
            ],
            cta_href: "/".to_string(),
            cta_label: "Về trang chủ",
        },
        StatusCode::OK,
    )
}

pub(crate) async fn posting_policy_handler(headers: HeaderMap) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);
    render_html(
        InfoPageTemplate {
            active_nav: "home",
            is_authenticated,
            user_display_name,
            badge: "Cộng đồng",
            page_title: "Quy tắc đăng bài &amp; Đánh giá",
            subtitle: "Giữ cộng đồng du lịch trung thực, hữu ích và tôn trọng lẫn nhau.",
            paragraphs: vec![
                "Bài viết và đánh giá địa điểm cần phản ánh trải nghiệm thực tế, rõ ràng về thời điểm và chi phí tham khảo.",
                "Nội dung vi phạm có thể bị báo cáo qua công cụ kiểm duyệt và ẩn khỏi trang công khai.",
            ],
            cta_href: "/blog/new".to_string(),
            cta_label: "Viết bài chia sẻ",
        },
        StatusCode::OK,
    )
}

pub(crate) async fn admin_portal_handler(headers: HeaderMap) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);
    render_html(
        InfoPageTemplate {
            active_nav: "me",
            is_authenticated,
            user_display_name,
            badge: "Quản trị",
            page_title: "Cổng quản trị TripTracker",
            subtitle: "Cổng quản trị vận hành độc lập tại cổng :3100.",
            paragraphs: vec![
                "Cổng quản trị hỗ trợ theo dõi sức khỏe hệ thống, kiểm duyệt nội dung, quản lý người dùng và thống kê hành vi ẩn danh.",
                "Chỉ tài khoản có vai trò quản trị viên mới có thể thực hiện handoff phiên đăng nhập sang cổng quản trị.",
            ],
            cta_href: state.config.admin_public_url.clone(),
            cta_label: "Mở cổng quản trị",
        },
        StatusCode::OK,
    )
}

pub(crate) async fn dev_mail_handler(headers: HeaderMap) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);

    let is_prod = std::env::var("NODE_ENV")
        .ok()
        .map(|v| v.trim().to_ascii_lowercase())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "production".to_string())
        == "production";
    let mail_driver = std::env::var("MAIL_DRIVER")
        .ok()
        .map(|v| v.trim().to_ascii_lowercase())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "local-outbox".to_string());
    if is_prod || mail_driver != "local-outbox" {
        return not_found_response(is_authenticated, user_display_name);
    }

    let mut emails = Vec::new();
    if let Ok(mut entries) = tokio::fs::read_dir(&state.config.outbox_dir).await {
        while let Ok(Some(entry)) = entries.next_entry().await {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            if let Ok(raw) = tokio::fs::read_to_string(&path).await
                && let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
            {
                emails.push(DevMailItem {
                    subject: val["subject"]
                        .as_str()
                        .unwrap_or("(Không tiêu đề)")
                        .to_string(),
                    to: val["to"].as_str().unwrap_or("").to_string(),
                    created_at: val["createdAt"].as_str().unwrap_or("").to_string(),
                    preview: short_text(val["text"].as_str().unwrap_or(""), 240),
                });
            }
            if emails.len() >= 25 {
                break;
            }
        }
    }

    render_html(
        DevMailTemplate {
            active_nav: "home",
            is_authenticated,
            user_display_name,
            emails,
        },
        StatusCode::OK,
    )
}
