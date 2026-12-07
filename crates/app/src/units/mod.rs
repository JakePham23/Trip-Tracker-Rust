//! Written by `rust-anything app lift`: every route is answered in Rust.

use std::collections::HashMap;

use axum::Router;
use axum::extract::Request;
use axum::response::Response;
use axum::routing::{any, get};

mod account;
mod auth;
mod domain_utils;
mod expenses;
mod explore;
mod notifications;
mod proposals;
mod tags;
mod time;

/// The parameters of `route` (`/users/{id}`, `/users/id{id}`, `/files/{*rest}`) in `path`, percent-decoded; one
/// whose escapes are not UTF-8 stays as sent.
#[allow(dead_code)]
pub(crate) fn path_params(route: &str, path: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let mut segments = path.trim_start_matches('/').split('/');
    for part in route.trim_start_matches('/').split('/') {
        let segment = segments.next().unwrap_or_default();
        let Some((prefix, name, suffix)) = param(part) else {
            continue;
        };
        if let Some(name) = name.strip_prefix('*') {
            let rest: Vec<&str> = std::iter::once(segment).chain(segments.by_ref()).collect();
            let rest = rest.join("/");
            out.insert(
                name.to_string(),
                decode(rest.strip_prefix(&prefix).unwrap_or(&rest)),
            );
            break;
        }
        let value = segment
            .strip_prefix(&prefix)
            .and_then(|v| v.strip_suffix(&suffix))
            .unwrap_or(segment);
        out.insert(name.to_string(), decode(value));
    }
    out
}

#[allow(dead_code)]
fn param(part: &str) -> Option<(String, &str, String)> {
    let unescape = |text: &str| text.replace("{{", "{").replace("}}", "}");
    let mut at = 0;
    while let Some(i) = part[at..].find('{').map(|i| at + i) {
        if part[i..].starts_with("{{") {
            at = i + 2;
            continue;
        }
        let end = i + part[i..].find('}')?;
        return Some((
            unescape(&part[..i]),
            &part[i + 1..end],
            unescape(&part[end + 1..]),
        ));
    }
    None
}

#[allow(dead_code)]
fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |at: usize| bytes.get(at).and_then(|b| char::from(*b).to_digit(16));
        if bytes[i] == b'%'
            && let (Some(high), Some(low)) = (hex(i + 1), hex(i + 2))
        {
            out.push((high * 16 + low) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_string())
}

pub fn router() -> Router {
    Router::new()
        .route("/api/account/delete", any(route_26))
        .route("/api/account/export", any(route_24))
        .route("/api/account/place-history", any(route_25))
        .route("/api/account/profile", any(route_23))
        .route("/api/admin/audit-logs", any(route_132))
        .route("/api/admin/handoff", any(route_133))
        .route("/api/admin/users", any(route_134))
        .route("/api/admin/users/{id}/role", any(route_135))
        .route("/api/auth/2fa/disable", any(route_16))
        .route("/api/auth/2fa/enable", any(route_15))
        .route("/api/auth/2fa/setup", any(route_14))
        .route("/api/auth/forgot-password", any(route_8))
        .route("/api/auth/google", any(route_20))
        .route("/api/auth/google/callback", any(route_21))
        .route("/api/auth/login", any(route_3))
        .route("/api/auth/login/2fa", any(route_4))
        .route("/api/auth/logout", any(route_7))
        .route("/api/auth/magic-link/request", any(route_10))
        .route("/api/auth/magic-link/verify", any(route_11))
        .route("/api/auth/me", any(route_2))
        .route("/api/auth/mobile/login", any(route_5))
        .route("/api/auth/register", any(route_6))
        .route("/api/auth/resend-verification", any(route_13))
        .route("/api/auth/reset-password", any(route_9))
        .route("/api/auth/sessions", any(route_17))
        .route("/api/auth/sessions/revoke-others", any(route_18))
        .route("/api/auth/sessions/{id}", any(route_19))
        .route("/api/auth/verify-email", any(route_12))
        .route("/api/dev/mail", any(route_22))
        .route("/api/events", any(route_129))
        .route("/api/events/consent", any(route_130))
        .route("/api/events/history", any(route_131))
        .route("/api/explore", any(route_97))
        .route("/api/explore/report", any(route_98))
        .route("/api/feedback", any(route_109))
        .route("/api/feedback/faqs", any(route_110))
        .route("/api/feedback/lookup", any(route_111))
        .route("/api/feedback/mine", any(route_112))
        .route("/api/feedback/{id}", any(route_113))
        .route("/api/feedback/{id}/reply", any(route_114))
        .route("/api/health", get(route_1))
        .route("/api/health/live", get(route_0))
        .route("/api/import/guest", any(route_61))
        .route("/api/internal/admin/{*op}", any(route_136))
        .route("/api/internal/analytics/rollup", any(route_137))
        .route("/api/internal/cleanup/run", any(route_138))
        .route("/api/internal/content-pipeline/process", any(route_139))
        .route("/api/internal/reminders/scan", any(route_140))
        .route("/api/invites/{token}", any(route_90))
        .route("/api/maps/resolve", any(route_47))
        .route("/api/media/{photoId}", any(route_84))
        .route("/api/moderation/blocks", any(route_117))
        .route("/api/moderation/blocks/{userId}", any(route_118))
        .route("/api/moderation/queue", any(route_119))
        .route("/api/moderation/reports", any(route_115))
        .route("/api/moderation/reports/{id}", any(route_116))
        .route("/api/notifications", any(route_120))
        .route("/api/notifications/preferences", any(route_122))
        .route("/api/notifications/read-all", any(route_123))
        .route("/api/notifications/stream", any(route_124))
        .route("/api/notifications/test", any(route_125))
        .route("/api/notifications/{id}", any(route_121))
        .route("/api/places", any(route_31))
        .route("/api/places/{id}", any(route_32))
        .route("/api/places/{id}/content", any(route_34))
        .route("/api/places/{id}/detail", any(route_33))
        .route("/api/places/{id}/like", any(route_35))
        .route("/api/places/{id}/moderation", any(route_39))
        .route("/api/places/{id}/pipeline/approve", any(route_44))
        .route("/api/places/{id}/pipeline/diff", any(route_43))
        .route("/api/places/{id}/pipeline/run", any(route_42))
        .route("/api/places/{id}/publish", any(route_40))
        .route("/api/places/{id}/recommendations", any(route_41))
        .route("/api/places/{id}/reviews", any(route_37))
        .route("/api/places/{id}/reviews/{reviewId}", any(route_38))
        .route("/api/places/{id}/view", any(route_36))
        .route("/api/posts", any(route_99))
        .route("/api/posts/from-trip", any(route_100))
        .route("/api/posts/{slug}", any(route_101))
        .route("/api/posts/{slug}/bookmark", any(route_102))
        .route("/api/posts/{slug}/comments", any(route_107))
        .route("/api/posts/{slug}/comments/{commentId}", any(route_108))
        .route("/api/posts/{slug}/fork-trip", any(route_106))
        .route("/api/posts/{slug}/like", any(route_103))
        .route("/api/posts/{slug}/moderation", any(route_104))
        .route("/api/posts/{slug}/og", any(route_105))
        .route("/api/public/catalog-export", any(route_45))
        .route("/api/push/subscriptions", any(route_126))
        .route("/api/realtime/messages", any(route_128))
        .route("/api/realtime/stream", any(route_127))
        .route("/api/regions", any(route_27))
        .route("/api/regions/{id}", any(route_28))
        .route("/api/routes", any(route_46))
        .route("/api/share/{token}", any(route_94))
        .route("/api/share/{token}/events", any(route_95))
        .route("/api/share/{token}/fork", any(route_96))
        .route("/api/tags", any(route_29))
        .route("/api/tags/{slug}", any(route_30))
        .route("/api/trips", any(route_48))
        .route("/api/trips/compare", any(route_74))
        .route("/api/trips/compare/cherry-pick", any(route_75))
        .route("/api/trips/compare/fork", any(route_76))
        .route("/api/trips/public", any(route_49))
        .route("/api/trips/public/{id}", any(route_50))
        .route("/api/trips/{id}", any(route_51))
        .route("/api/trips/{id}/activity", any(route_55))
        .route("/api/trips/{id}/checklist", any(route_79))
        .route("/api/trips/{id}/checklist/template", any(route_81))
        .route("/api/trips/{id}/checklist/{itemId}", any(route_80))
        .route("/api/trips/{id}/complete", any(route_52))
        .route("/api/trips/{id}/days", any(route_62))
        .route("/api/trips/{id}/days/{dayId}", any(route_63))
        .route("/api/trips/{id}/days/{dayId}/shift", any(route_64))
        .route("/api/trips/{id}/duplicate", any(route_53))
        .route("/api/trips/{id}/events", any(route_56))
        .route("/api/trips/{id}/expenses", any(route_77))
        .route("/api/trips/{id}/expenses/{expenseId}", any(route_78))
        .route("/api/trips/{id}/fork", any(route_54))
        .route("/api/trips/{id}/invites", any(route_88))
        .route("/api/trips/{id}/invites/{inviteId}", any(route_89))
        .route("/api/trips/{id}/members", any(route_85))
        .route("/api/trips/{id}/members/me", any(route_86))
        .route("/api/trips/{id}/members/{userId}", any(route_87))
        .route("/api/trips/{id}/notify", any(route_57))
        .route("/api/trips/{id}/photos", any(route_82))
        .route("/api/trips/{id}/photos/{photoId}", any(route_83))
        .route("/api/trips/{id}/poster", any(route_60))
        .route("/api/trips/{id}/presence", any(route_58))
        .route("/api/trips/{id}/proposals", any(route_70))
        .route("/api/trips/{id}/proposals/suggestions", any(route_71))
        .route(
            "/api/trips/{id}/proposals/{proposalId}/decision",
            any(route_73),
        )
        .route("/api/trips/{id}/proposals/{proposalId}/vote", any(route_72))
        .route("/api/trips/{id}/recommendations", any(route_59))
        .route("/api/trips/{id}/share", any(route_91))
        .route("/api/trips/{id}/share/links", any(route_92))
        .route("/api/trips/{id}/share/links/{linkId}", any(route_93))
        .route("/api/trips/{id}/stops", any(route_65))
        .route("/api/trips/{id}/stops/reorder", any(route_67))
        .route("/api/trips/{id}/stops/{stopId}", any(route_66))
        .route("/api/trips/{id}/versions", any(route_68))
        .route(
            "/api/trips/{id}/versions/{versionId}/restore",
            any(route_69),
        )
}

async fn route_0(req: Request) -> Response {
    time::handle("GET /api/health/live", HashMap::new(), req).await
}

async fn route_1(req: Request) -> Response {
    time::handle("GET /api/health", HashMap::new(), req).await
}

async fn route_2(req: Request) -> Response {
    auth::handle("/api/auth/me", HashMap::new(), req).await
}

async fn route_3(req: Request) -> Response {
    auth::handle("/api/auth/login", HashMap::new(), req).await
}

async fn route_4(req: Request) -> Response {
    auth::handle("/api/auth/login/2fa", HashMap::new(), req).await
}

async fn route_5(req: Request) -> Response {
    auth::handle("/api/auth/mobile/login", HashMap::new(), req).await
}

async fn route_6(req: Request) -> Response {
    auth::handle("/api/auth/register", HashMap::new(), req).await
}

async fn route_7(req: Request) -> Response {
    auth::handle("/api/auth/logout", HashMap::new(), req).await
}

async fn route_8(req: Request) -> Response {
    auth::handle("/api/auth/forgot-password", HashMap::new(), req).await
}

async fn route_9(req: Request) -> Response {
    auth::handle("/api/auth/reset-password", HashMap::new(), req).await
}

async fn route_10(req: Request) -> Response {
    auth::handle("/api/auth/magic-link/request", HashMap::new(), req).await
}

async fn route_11(req: Request) -> Response {
    auth::handle("/api/auth/magic-link/verify", HashMap::new(), req).await
}

async fn route_12(req: Request) -> Response {
    auth::handle("/api/auth/verify-email", HashMap::new(), req).await
}

async fn route_13(req: Request) -> Response {
    auth::handle("/api/auth/resend-verification", HashMap::new(), req).await
}

async fn route_14(req: Request) -> Response {
    auth::handle("/api/auth/2fa/setup", HashMap::new(), req).await
}

async fn route_15(req: Request) -> Response {
    auth::handle("/api/auth/2fa/enable", HashMap::new(), req).await
}

async fn route_16(req: Request) -> Response {
    auth::handle("/api/auth/2fa/disable", HashMap::new(), req).await
}

async fn route_17(req: Request) -> Response {
    auth::handle("/api/auth/sessions", HashMap::new(), req).await
}

async fn route_18(req: Request) -> Response {
    auth::handle("/api/auth/sessions/revoke-others", HashMap::new(), req).await
}

async fn route_19(req: Request) -> Response {
    auth::handle(
        "/api/auth/sessions/{id}",
        path_params("/api/auth/sessions/{id}", req.uri().path()),
        req,
    )
    .await
}

async fn route_20(req: Request) -> Response {
    auth::handle("/api/auth/google", HashMap::new(), req).await
}

async fn route_21(req: Request) -> Response {
    auth::handle("/api/auth/google/callback", HashMap::new(), req).await
}

async fn route_22(req: Request) -> Response {
    auth::handle("/api/dev/mail", HashMap::new(), req).await
}

async fn route_23(req: Request) -> Response {
    account::handle("/api/account/profile", HashMap::new(), req).await
}

async fn route_24(req: Request) -> Response {
    account::handle("/api/account/export", HashMap::new(), req).await
}

async fn route_25(req: Request) -> Response {
    account::handle("/api/account/place-history", HashMap::new(), req).await
}

async fn route_26(req: Request) -> Response {
    account::handle("/api/account/delete", HashMap::new(), req).await
}

async fn route_27(req: Request) -> Response {
    tags::handle("/api/regions", HashMap::new(), req).await
}

async fn route_28(req: Request) -> Response {
    tags::handle(
        "/api/regions/{id}",
        path_params("/api/regions/{id}", req.uri().path()),
        req,
    )
    .await
}

async fn route_29(req: Request) -> Response {
    tags::handle("/api/tags", HashMap::new(), req).await
}

async fn route_30(req: Request) -> Response {
    tags::handle(
        "/api/tags/{slug}",
        path_params("/api/tags/{slug}", req.uri().path()),
        req,
    )
    .await
}

async fn route_31(req: Request) -> Response {
    tags::handle("/api/places", HashMap::new(), req).await
}

async fn route_32(req: Request) -> Response {
    tags::handle(
        "/api/places/{id}",
        path_params("/api/places/{id}", req.uri().path()),
        req,
    )
    .await
}

async fn route_33(req: Request) -> Response {
    tags::handle(
        "/api/places/{id}/detail",
        path_params("/api/places/{id}/detail", req.uri().path()),
        req,
    )
    .await
}

async fn route_34(req: Request) -> Response {
    tags::handle(
        "/api/places/{id}/content",
        path_params("/api/places/{id}/content", req.uri().path()),
        req,
    )
    .await
}

async fn route_35(req: Request) -> Response {
    tags::handle(
        "/api/places/{id}/like",
        path_params("/api/places/{id}/like", req.uri().path()),
        req,
    )
    .await
}

async fn route_36(req: Request) -> Response {
    tags::handle(
        "/api/places/{id}/view",
        path_params("/api/places/{id}/view", req.uri().path()),
        req,
    )
    .await
}

async fn route_37(req: Request) -> Response {
    tags::handle(
        "/api/places/{id}/reviews",
        path_params("/api/places/{id}/reviews", req.uri().path()),
        req,
    )
    .await
}

async fn route_38(req: Request) -> Response {
    tags::handle(
        "/api/places/{id}/reviews/{reviewId}",
        path_params("/api/places/{id}/reviews/{reviewId}", req.uri().path()),
        req,
    )
    .await
}

async fn route_39(req: Request) -> Response {
    tags::handle(
        "/api/places/{id}/moderation",
        path_params("/api/places/{id}/moderation", req.uri().path()),
        req,
    )
    .await
}

async fn route_40(req: Request) -> Response {
    tags::handle(
        "/api/places/{id}/publish",
        path_params("/api/places/{id}/publish", req.uri().path()),
        req,
    )
    .await
}

async fn route_41(req: Request) -> Response {
    tags::handle(
        "/api/places/{id}/recommendations",
        path_params("/api/places/{id}/recommendations", req.uri().path()),
        req,
    )
    .await
}

async fn route_42(req: Request) -> Response {
    tags::handle(
        "/api/places/{id}/pipeline/run",
        path_params("/api/places/{id}/pipeline/run", req.uri().path()),
        req,
    )
    .await
}

async fn route_43(req: Request) -> Response {
    tags::handle(
        "/api/places/{id}/pipeline/diff",
        path_params("/api/places/{id}/pipeline/diff", req.uri().path()),
        req,
    )
    .await
}

async fn route_44(req: Request) -> Response {
    tags::handle(
        "/api/places/{id}/pipeline/approve",
        path_params("/api/places/{id}/pipeline/approve", req.uri().path()),
        req,
    )
    .await
}

async fn route_45(req: Request) -> Response {
    tags::handle("/api/public/catalog-export", HashMap::new(), req).await
}

async fn route_46(req: Request) -> Response {
    tags::handle("/api/routes", HashMap::new(), req).await
}

async fn route_47(req: Request) -> Response {
    tags::handle("/api/maps/resolve", HashMap::new(), req).await
}

async fn route_48(req: Request) -> Response {
    domain_utils::handle("/api/trips", HashMap::new(), req).await
}

async fn route_49(req: Request) -> Response {
    domain_utils::handle("/api/trips/public", HashMap::new(), req).await
}

async fn route_50(req: Request) -> Response {
    domain_utils::handle(
        "/api/trips/public/{id}",
        path_params("/api/trips/public/{id}", req.uri().path()),
        req,
    )
    .await
}

async fn route_51(req: Request) -> Response {
    domain_utils::handle(
        "/api/trips/{id}",
        path_params("/api/trips/{id}", req.uri().path()),
        req,
    )
    .await
}

async fn route_52(req: Request) -> Response {
    domain_utils::handle(
        "/api/trips/{id}/complete",
        path_params("/api/trips/{id}/complete", req.uri().path()),
        req,
    )
    .await
}

async fn route_53(req: Request) -> Response {
    domain_utils::handle(
        "/api/trips/{id}/duplicate",
        path_params("/api/trips/{id}/duplicate", req.uri().path()),
        req,
    )
    .await
}

async fn route_54(req: Request) -> Response {
    domain_utils::handle(
        "/api/trips/{id}/fork",
        path_params("/api/trips/{id}/fork", req.uri().path()),
        req,
    )
    .await
}

async fn route_55(req: Request) -> Response {
    domain_utils::handle(
        "/api/trips/{id}/activity",
        path_params("/api/trips/{id}/activity", req.uri().path()),
        req,
    )
    .await
}

async fn route_56(req: Request) -> Response {
    domain_utils::handle(
        "/api/trips/{id}/events",
        path_params("/api/trips/{id}/events", req.uri().path()),
        req,
    )
    .await
}

async fn route_57(req: Request) -> Response {
    domain_utils::handle(
        "/api/trips/{id}/notify",
        path_params("/api/trips/{id}/notify", req.uri().path()),
        req,
    )
    .await
}

async fn route_58(req: Request) -> Response {
    domain_utils::handle(
        "/api/trips/{id}/presence",
        path_params("/api/trips/{id}/presence", req.uri().path()),
        req,
    )
    .await
}

async fn route_59(req: Request) -> Response {
    domain_utils::handle(
        "/api/trips/{id}/recommendations",
        path_params("/api/trips/{id}/recommendations", req.uri().path()),
        req,
    )
    .await
}

async fn route_60(req: Request) -> Response {
    domain_utils::handle(
        "/api/trips/{id}/poster",
        path_params("/api/trips/{id}/poster", req.uri().path()),
        req,
    )
    .await
}

async fn route_61(req: Request) -> Response {
    domain_utils::handle("/api/import/guest", HashMap::new(), req).await
}

async fn route_62(req: Request) -> Response {
    proposals::handle(
        "/api/trips/{id}/days",
        path_params("/api/trips/{id}/days", req.uri().path()),
        req,
    )
    .await
}

async fn route_63(req: Request) -> Response {
    proposals::handle(
        "/api/trips/{id}/days/{dayId}",
        path_params("/api/trips/{id}/days/{dayId}", req.uri().path()),
        req,
    )
    .await
}

async fn route_64(req: Request) -> Response {
    proposals::handle(
        "/api/trips/{id}/days/{dayId}/shift",
        path_params("/api/trips/{id}/days/{dayId}/shift", req.uri().path()),
        req,
    )
    .await
}

async fn route_65(req: Request) -> Response {
    proposals::handle(
        "/api/trips/{id}/stops",
        path_params("/api/trips/{id}/stops", req.uri().path()),
        req,
    )
    .await
}

async fn route_66(req: Request) -> Response {
    proposals::handle(
        "/api/trips/{id}/stops/{stopId}",
        path_params("/api/trips/{id}/stops/{stopId}", req.uri().path()),
        req,
    )
    .await
}

async fn route_67(req: Request) -> Response {
    proposals::handle(
        "/api/trips/{id}/stops/reorder",
        path_params("/api/trips/{id}/stops/reorder", req.uri().path()),
        req,
    )
    .await
}

async fn route_68(req: Request) -> Response {
    proposals::handle(
        "/api/trips/{id}/versions",
        path_params("/api/trips/{id}/versions", req.uri().path()),
        req,
    )
    .await
}

async fn route_69(req: Request) -> Response {
    proposals::handle(
        "/api/trips/{id}/versions/{versionId}/restore",
        path_params(
            "/api/trips/{id}/versions/{versionId}/restore",
            req.uri().path(),
        ),
        req,
    )
    .await
}

async fn route_70(req: Request) -> Response {
    proposals::handle(
        "/api/trips/{id}/proposals",
        path_params("/api/trips/{id}/proposals", req.uri().path()),
        req,
    )
    .await
}

async fn route_71(req: Request) -> Response {
    proposals::handle(
        "/api/trips/{id}/proposals/suggestions",
        path_params("/api/trips/{id}/proposals/suggestions", req.uri().path()),
        req,
    )
    .await
}

async fn route_72(req: Request) -> Response {
    proposals::handle(
        "/api/trips/{id}/proposals/{proposalId}/vote",
        path_params(
            "/api/trips/{id}/proposals/{proposalId}/vote",
            req.uri().path(),
        ),
        req,
    )
    .await
}

async fn route_73(req: Request) -> Response {
    proposals::handle(
        "/api/trips/{id}/proposals/{proposalId}/decision",
        path_params(
            "/api/trips/{id}/proposals/{proposalId}/decision",
            req.uri().path(),
        ),
        req,
    )
    .await
}

async fn route_74(req: Request) -> Response {
    proposals::handle("/api/trips/compare", HashMap::new(), req).await
}

async fn route_75(req: Request) -> Response {
    proposals::handle("/api/trips/compare/cherry-pick", HashMap::new(), req).await
}

async fn route_76(req: Request) -> Response {
    proposals::handle("/api/trips/compare/fork", HashMap::new(), req).await
}

async fn route_77(req: Request) -> Response {
    expenses::handle(
        "/api/trips/{id}/expenses",
        path_params("/api/trips/{id}/expenses", req.uri().path()),
        req,
    )
    .await
}

async fn route_78(req: Request) -> Response {
    expenses::handle(
        "/api/trips/{id}/expenses/{expenseId}",
        path_params("/api/trips/{id}/expenses/{expenseId}", req.uri().path()),
        req,
    )
    .await
}

async fn route_79(req: Request) -> Response {
    expenses::handle(
        "/api/trips/{id}/checklist",
        path_params("/api/trips/{id}/checklist", req.uri().path()),
        req,
    )
    .await
}

async fn route_80(req: Request) -> Response {
    expenses::handle(
        "/api/trips/{id}/checklist/{itemId}",
        path_params("/api/trips/{id}/checklist/{itemId}", req.uri().path()),
        req,
    )
    .await
}

async fn route_81(req: Request) -> Response {
    expenses::handle(
        "/api/trips/{id}/checklist/template",
        path_params("/api/trips/{id}/checklist/template", req.uri().path()),
        req,
    )
    .await
}

async fn route_82(req: Request) -> Response {
    expenses::handle(
        "/api/trips/{id}/photos",
        path_params("/api/trips/{id}/photos", req.uri().path()),
        req,
    )
    .await
}

async fn route_83(req: Request) -> Response {
    expenses::handle(
        "/api/trips/{id}/photos/{photoId}",
        path_params("/api/trips/{id}/photos/{photoId}", req.uri().path()),
        req,
    )
    .await
}

async fn route_84(req: Request) -> Response {
    expenses::handle(
        "/api/media/{photoId}",
        path_params("/api/media/{photoId}", req.uri().path()),
        req,
    )
    .await
}

async fn route_85(req: Request) -> Response {
    expenses::handle(
        "/api/trips/{id}/members",
        path_params("/api/trips/{id}/members", req.uri().path()),
        req,
    )
    .await
}

async fn route_86(req: Request) -> Response {
    expenses::handle(
        "/api/trips/{id}/members/me",
        path_params("/api/trips/{id}/members/me", req.uri().path()),
        req,
    )
    .await
}

async fn route_87(req: Request) -> Response {
    expenses::handle(
        "/api/trips/{id}/members/{userId}",
        path_params("/api/trips/{id}/members/{userId}", req.uri().path()),
        req,
    )
    .await
}

async fn route_88(req: Request) -> Response {
    expenses::handle(
        "/api/trips/{id}/invites",
        path_params("/api/trips/{id}/invites", req.uri().path()),
        req,
    )
    .await
}

async fn route_89(req: Request) -> Response {
    expenses::handle(
        "/api/trips/{id}/invites/{inviteId}",
        path_params("/api/trips/{id}/invites/{inviteId}", req.uri().path()),
        req,
    )
    .await
}

async fn route_90(req: Request) -> Response {
    expenses::handle(
        "/api/invites/{token}",
        path_params("/api/invites/{token}", req.uri().path()),
        req,
    )
    .await
}

async fn route_91(req: Request) -> Response {
    expenses::handle(
        "/api/trips/{id}/share",
        path_params("/api/trips/{id}/share", req.uri().path()),
        req,
    )
    .await
}

async fn route_92(req: Request) -> Response {
    expenses::handle(
        "/api/trips/{id}/share/links",
        path_params("/api/trips/{id}/share/links", req.uri().path()),
        req,
    )
    .await
}

async fn route_93(req: Request) -> Response {
    expenses::handle(
        "/api/trips/{id}/share/links/{linkId}",
        path_params("/api/trips/{id}/share/links/{linkId}", req.uri().path()),
        req,
    )
    .await
}

async fn route_94(req: Request) -> Response {
    expenses::handle(
        "/api/share/{token}",
        path_params("/api/share/{token}", req.uri().path()),
        req,
    )
    .await
}

async fn route_95(req: Request) -> Response {
    expenses::handle(
        "/api/share/{token}/events",
        path_params("/api/share/{token}/events", req.uri().path()),
        req,
    )
    .await
}

async fn route_96(req: Request) -> Response {
    expenses::handle(
        "/api/share/{token}/fork",
        path_params("/api/share/{token}/fork", req.uri().path()),
        req,
    )
    .await
}

async fn route_97(req: Request) -> Response {
    explore::handle("/api/explore", HashMap::new(), req).await
}

async fn route_98(req: Request) -> Response {
    explore::handle("/api/explore/report", HashMap::new(), req).await
}

async fn route_99(req: Request) -> Response {
    explore::handle("/api/posts", HashMap::new(), req).await
}

async fn route_100(req: Request) -> Response {
    explore::handle("/api/posts/from-trip", HashMap::new(), req).await
}

async fn route_101(req: Request) -> Response {
    explore::handle(
        "/api/posts/{slug}",
        path_params("/api/posts/{slug}", req.uri().path()),
        req,
    )
    .await
}

async fn route_102(req: Request) -> Response {
    explore::handle(
        "/api/posts/{slug}/bookmark",
        path_params("/api/posts/{slug}/bookmark", req.uri().path()),
        req,
    )
    .await
}

async fn route_103(req: Request) -> Response {
    explore::handle(
        "/api/posts/{slug}/like",
        path_params("/api/posts/{slug}/like", req.uri().path()),
        req,
    )
    .await
}

async fn route_104(req: Request) -> Response {
    explore::handle(
        "/api/posts/{slug}/moderation",
        path_params("/api/posts/{slug}/moderation", req.uri().path()),
        req,
    )
    .await
}

async fn route_105(req: Request) -> Response {
    explore::handle(
        "/api/posts/{slug}/og",
        path_params("/api/posts/{slug}/og", req.uri().path()),
        req,
    )
    .await
}

async fn route_106(req: Request) -> Response {
    explore::handle(
        "/api/posts/{slug}/fork-trip",
        path_params("/api/posts/{slug}/fork-trip", req.uri().path()),
        req,
    )
    .await
}

async fn route_107(req: Request) -> Response {
    explore::handle(
        "/api/posts/{slug}/comments",
        path_params("/api/posts/{slug}/comments", req.uri().path()),
        req,
    )
    .await
}

async fn route_108(req: Request) -> Response {
    explore::handle(
        "/api/posts/{slug}/comments/{commentId}",
        path_params("/api/posts/{slug}/comments/{commentId}", req.uri().path()),
        req,
    )
    .await
}

async fn route_109(req: Request) -> Response {
    explore::handle("/api/feedback", HashMap::new(), req).await
}

async fn route_110(req: Request) -> Response {
    explore::handle("/api/feedback/faqs", HashMap::new(), req).await
}

async fn route_111(req: Request) -> Response {
    explore::handle("/api/feedback/lookup", HashMap::new(), req).await
}

async fn route_112(req: Request) -> Response {
    explore::handle("/api/feedback/mine", HashMap::new(), req).await
}

async fn route_113(req: Request) -> Response {
    explore::handle(
        "/api/feedback/{id}",
        path_params("/api/feedback/{id}", req.uri().path()),
        req,
    )
    .await
}

async fn route_114(req: Request) -> Response {
    explore::handle(
        "/api/feedback/{id}/reply",
        path_params("/api/feedback/{id}/reply", req.uri().path()),
        req,
    )
    .await
}

async fn route_115(req: Request) -> Response {
    notifications::handle("/api/moderation/reports", HashMap::new(), req).await
}

async fn route_116(req: Request) -> Response {
    notifications::handle(
        "/api/moderation/reports/{id}",
        path_params("/api/moderation/reports/{id}", req.uri().path()),
        req,
    )
    .await
}

async fn route_117(req: Request) -> Response {
    notifications::handle("/api/moderation/blocks", HashMap::new(), req).await
}

async fn route_118(req: Request) -> Response {
    notifications::handle(
        "/api/moderation/blocks/{userId}",
        path_params("/api/moderation/blocks/{userId}", req.uri().path()),
        req,
    )
    .await
}

async fn route_119(req: Request) -> Response {
    notifications::handle("/api/moderation/queue", HashMap::new(), req).await
}

async fn route_120(req: Request) -> Response {
    notifications::handle("/api/notifications", HashMap::new(), req).await
}

async fn route_121(req: Request) -> Response {
    notifications::handle(
        "/api/notifications/{id}",
        path_params("/api/notifications/{id}", req.uri().path()),
        req,
    )
    .await
}

async fn route_122(req: Request) -> Response {
    notifications::handle("/api/notifications/preferences", HashMap::new(), req).await
}

async fn route_123(req: Request) -> Response {
    notifications::handle("/api/notifications/read-all", HashMap::new(), req).await
}

async fn route_124(req: Request) -> Response {
    notifications::handle("/api/notifications/stream", HashMap::new(), req).await
}

async fn route_125(req: Request) -> Response {
    notifications::handle("/api/notifications/test", HashMap::new(), req).await
}

async fn route_126(req: Request) -> Response {
    notifications::handle("/api/push/subscriptions", HashMap::new(), req).await
}

async fn route_127(req: Request) -> Response {
    notifications::handle("/api/realtime/stream", HashMap::new(), req).await
}

async fn route_128(req: Request) -> Response {
    notifications::handle("/api/realtime/messages", HashMap::new(), req).await
}

async fn route_129(req: Request) -> Response {
    notifications::handle("/api/events", HashMap::new(), req).await
}

async fn route_130(req: Request) -> Response {
    notifications::handle("/api/events/consent", HashMap::new(), req).await
}

async fn route_131(req: Request) -> Response {
    notifications::handle("/api/events/history", HashMap::new(), req).await
}

async fn route_132(req: Request) -> Response {
    notifications::handle("/api/admin/audit-logs", HashMap::new(), req).await
}

async fn route_133(req: Request) -> Response {
    notifications::handle("/api/admin/handoff", HashMap::new(), req).await
}

async fn route_134(req: Request) -> Response {
    notifications::handle("/api/admin/users", HashMap::new(), req).await
}

async fn route_135(req: Request) -> Response {
    notifications::handle(
        "/api/admin/users/{id}/role",
        path_params("/api/admin/users/{id}/role", req.uri().path()),
        req,
    )
    .await
}

async fn route_136(req: Request) -> Response {
    notifications::handle(
        "/api/internal/admin/{*op}",
        path_params("/api/internal/admin/{*op}", req.uri().path()),
        req,
    )
    .await
}

async fn route_137(req: Request) -> Response {
    notifications::handle("/api/internal/analytics/rollup", HashMap::new(), req).await
}

async fn route_138(req: Request) -> Response {
    notifications::handle("/api/internal/cleanup/run", HashMap::new(), req).await
}

async fn route_139(req: Request) -> Response {
    notifications::handle(
        "/api/internal/content-pipeline/process",
        HashMap::new(),
        req,
    )
    .await
}

async fn route_140(req: Request) -> Response {
    notifications::handle("/api/internal/reminders/scan", HashMap::new(), req).await
}
