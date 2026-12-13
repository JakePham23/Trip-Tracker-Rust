pub mod account;
pub mod auth;
pub mod catalog;
pub mod community;
pub mod health;
pub mod ops;
pub mod trips;
pub mod trips_extras;
pub mod trips_itinerary;

use std::collections::HashMap;

use axum::Router;
use axum::extract::Request;
use axum::response::Response;
use axum::routing::{any, get};

#[derive(Clone, Copy)]
enum ApiModule {
    Health,
    Auth,
    Account,
    Catalog,
    Trips,
    TripsItinerary,
    TripsExtras,
    Community,
    Ops,
}

fn path_params(route: &str, path: &str) -> HashMap<String, String> {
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

async fn dispatch(module: ApiModule, pattern: &'static str, req: Request) -> Response {
    let full_key = format!("{} {}", req.method(), pattern);
    let params = if pattern.contains('{') {
        path_params(pattern, req.uri().path())
    } else {
        HashMap::new()
    };
    match module {
        ApiModule::Health => health::handle(&full_key, params, req).await,
        ApiModule::Auth => auth::handle(&full_key, params, req).await,
        ApiModule::Account => account::handle(&full_key, params, req).await,
        ApiModule::Catalog => catalog::handle(&full_key, params, req).await,
        ApiModule::Trips => trips::handle(&full_key, params, req).await,
        ApiModule::TripsItinerary => trips_itinerary::handle(&full_key, params, req).await,
        ApiModule::TripsExtras => trips_extras::handle(&full_key, params, req).await,
        ApiModule::Community => community::handle(&full_key, params, req).await,
        ApiModule::Ops => ops::handle(&full_key, params, req).await,
    }
}

const ANY_ROUTES: &[(&str, ApiModule)] = &[
    ("/api/account/delete", ApiModule::Account),
    ("/api/account/export", ApiModule::Account),
    ("/api/account/place-history", ApiModule::Account),
    ("/api/account/profile", ApiModule::Account),
    ("/api/admin/audit-logs", ApiModule::Ops),
    ("/api/admin/handoff", ApiModule::Ops),
    ("/api/admin/users", ApiModule::Ops),
    ("/api/admin/users/{id}/role", ApiModule::Ops),
    ("/api/auth/2fa/disable", ApiModule::Auth),
    ("/api/auth/2fa/enable", ApiModule::Auth),
    ("/api/auth/2fa/setup", ApiModule::Auth),
    ("/api/auth/forgot-password", ApiModule::Auth),
    ("/api/auth/google", ApiModule::Auth),
    ("/api/auth/google/callback", ApiModule::Auth),
    ("/api/auth/login", ApiModule::Auth),
    ("/api/auth/login/2fa", ApiModule::Auth),
    ("/api/auth/logout", ApiModule::Auth),
    ("/api/auth/magic-link/request", ApiModule::Auth),
    ("/api/auth/magic-link/verify", ApiModule::Auth),
    ("/api/auth/me", ApiModule::Auth),
    ("/api/auth/mobile/login", ApiModule::Auth),
    ("/api/auth/register", ApiModule::Auth),
    ("/api/auth/resend-verification", ApiModule::Auth),
    ("/api/auth/reset-password", ApiModule::Auth),
    ("/api/auth/sessions", ApiModule::Auth),
    ("/api/auth/sessions/revoke-others", ApiModule::Auth),
    ("/api/auth/sessions/{id}", ApiModule::Auth),
    ("/api/auth/verify-email", ApiModule::Auth),
    ("/api/dev/mail", ApiModule::Auth),
    ("/api/events", ApiModule::Ops),
    ("/api/events/consent", ApiModule::Ops),
    ("/api/events/history", ApiModule::Ops),
    ("/api/explore", ApiModule::Community),
    ("/api/explore/report", ApiModule::Community),
    ("/api/feedback", ApiModule::Community),
    ("/api/feedback/faqs", ApiModule::Community),
    ("/api/feedback/lookup", ApiModule::Community),
    ("/api/feedback/mine", ApiModule::Community),
    ("/api/feedback/{id}", ApiModule::Community),
    ("/api/feedback/{id}/reply", ApiModule::Community),
    ("/api/import/guest", ApiModule::Trips),
    ("/api/internal/admin/{*op}", ApiModule::Ops),
    ("/api/internal/analytics/rollup", ApiModule::Ops),
    ("/api/internal/cleanup/run", ApiModule::Ops),
    ("/api/internal/content-pipeline/process", ApiModule::Ops),
    ("/api/internal/reminders/scan", ApiModule::Ops),
    ("/api/invites/{token}", ApiModule::TripsExtras),
    ("/api/maps/resolve", ApiModule::Catalog),
    ("/api/media/{photoId}", ApiModule::TripsExtras),
    ("/api/moderation/blocks", ApiModule::Ops),
    ("/api/moderation/blocks/{userId}", ApiModule::Ops),
    ("/api/moderation/queue", ApiModule::Ops),
    ("/api/moderation/reports", ApiModule::Ops),
    ("/api/moderation/reports/{id}", ApiModule::Ops),
    ("/api/notifications", ApiModule::Ops),
    ("/api/notifications/preferences", ApiModule::Ops),
    ("/api/notifications/read-all", ApiModule::Ops),
    ("/api/notifications/stream", ApiModule::Ops),
    ("/api/notifications/test", ApiModule::Ops),
    ("/api/notifications/{id}", ApiModule::Ops),
    ("/api/places", ApiModule::Catalog),
    ("/api/places/{id}", ApiModule::Catalog),
    ("/api/places/{id}/content", ApiModule::Catalog),
    ("/api/places/{id}/detail", ApiModule::Catalog),
    ("/api/places/{id}/like", ApiModule::Catalog),
    ("/api/places/{id}/moderation", ApiModule::Catalog),
    ("/api/places/{id}/pipeline/approve", ApiModule::Catalog),
    ("/api/places/{id}/pipeline/diff", ApiModule::Catalog),
    ("/api/places/{id}/pipeline/run", ApiModule::Catalog),
    ("/api/places/{id}/publish", ApiModule::Catalog),
    ("/api/places/{id}/recommendations", ApiModule::Catalog),
    ("/api/places/{id}/reviews", ApiModule::Catalog),
    ("/api/places/{id}/reviews/{reviewId}", ApiModule::Catalog),
    ("/api/places/{id}/view", ApiModule::Catalog),
    ("/api/posts", ApiModule::Community),
    ("/api/posts/from-trip", ApiModule::Community),
    ("/api/posts/{slug}", ApiModule::Community),
    ("/api/posts/{slug}/bookmark", ApiModule::Community),
    ("/api/posts/{slug}/comments", ApiModule::Community),
    (
        "/api/posts/{slug}/comments/{commentId}",
        ApiModule::Community,
    ),
    ("/api/posts/{slug}/fork-trip", ApiModule::Community),
    ("/api/posts/{slug}/like", ApiModule::Community),
    ("/api/posts/{slug}/moderation", ApiModule::Community),
    ("/api/posts/{slug}/og", ApiModule::Community),
    ("/api/public/catalog-export", ApiModule::Catalog),
    ("/api/push/subscriptions", ApiModule::Ops),
    ("/api/realtime/messages", ApiModule::Ops),
    ("/api/realtime/stream", ApiModule::Ops),
    ("/api/regions", ApiModule::Catalog),
    ("/api/regions/{id}", ApiModule::Catalog),
    ("/api/routes", ApiModule::Catalog),
    ("/api/share/{token}", ApiModule::TripsExtras),
    ("/api/share/{token}/events", ApiModule::TripsExtras),
    ("/api/share/{token}/fork", ApiModule::TripsExtras),
    ("/api/tags", ApiModule::Catalog),
    ("/api/tags/{slug}", ApiModule::Catalog),
    ("/api/trips", ApiModule::Trips),
    ("/api/trips/compare", ApiModule::TripsItinerary),
    ("/api/trips/compare/cherry-pick", ApiModule::TripsItinerary),
    ("/api/trips/compare/fork", ApiModule::TripsItinerary),
    ("/api/trips/public", ApiModule::Trips),
    ("/api/trips/public/{id}", ApiModule::Trips),
    ("/api/trips/public/{id}/og", ApiModule::Trips),
    ("/api/trips/{id}", ApiModule::Trips),
    ("/api/trips/{id}/activity", ApiModule::Trips),
    ("/api/trips/{id}/checklist", ApiModule::TripsExtras),
    ("/api/trips/{id}/checklist/template", ApiModule::TripsExtras),
    ("/api/trips/{id}/checklist/{itemId}", ApiModule::TripsExtras),
    ("/api/trips/{id}/complete", ApiModule::Trips),
    ("/api/trips/{id}/days", ApiModule::TripsItinerary),
    ("/api/trips/{id}/days/{dayId}", ApiModule::TripsItinerary),
    (
        "/api/trips/{id}/days/{dayId}/optimize",
        ApiModule::TripsItinerary,
    ),
    (
        "/api/trips/{id}/days/{dayId}/shift",
        ApiModule::TripsItinerary,
    ),
    ("/api/trips/{id}/duplicate", ApiModule::Trips),
    ("/api/trips/{id}/events", ApiModule::Trips),
    ("/api/trips/{id}/export.ics", ApiModule::Trips),
    ("/api/trips/{id}/expenses", ApiModule::TripsExtras),
    (
        "/api/trips/{id}/expenses/{expenseId}",
        ApiModule::TripsExtras,
    ),
    ("/api/trips/{id}/fork", ApiModule::Trips),
    ("/api/trips/{id}/invites", ApiModule::TripsExtras),
    ("/api/trips/{id}/invites/{inviteId}", ApiModule::TripsExtras),
    ("/api/trips/{id}/members", ApiModule::TripsExtras),
    ("/api/trips/{id}/members/me", ApiModule::TripsExtras),
    ("/api/trips/{id}/members/{userId}", ApiModule::TripsExtras),
    ("/api/trips/{id}/notify", ApiModule::Trips),
    ("/api/trips/{id}/photos", ApiModule::TripsExtras),
    ("/api/trips/{id}/photos/{photoId}", ApiModule::TripsExtras),
    ("/api/trips/{id}/poster", ApiModule::Trips),
    ("/api/trips/{id}/presence", ApiModule::Trips),
    ("/api/trips/{id}/proposals", ApiModule::TripsItinerary),
    (
        "/api/trips/{id}/proposals/suggestions",
        ApiModule::TripsItinerary,
    ),
    (
        "/api/trips/{id}/proposals/{proposalId}/decision",
        ApiModule::TripsItinerary,
    ),
    (
        "/api/trips/{id}/proposals/{proposalId}/vote",
        ApiModule::TripsItinerary,
    ),
    ("/api/trips/{id}/recommendations", ApiModule::Trips),
    ("/api/trips/{id}/share", ApiModule::TripsExtras),
    ("/api/trips/{id}/share/links", ApiModule::TripsExtras),
    (
        "/api/trips/{id}/share/links/{linkId}",
        ApiModule::TripsExtras,
    ),
    ("/api/trips/{id}/stops", ApiModule::TripsItinerary),
    ("/api/trips/{id}/stops/reorder", ApiModule::TripsItinerary),
    ("/api/trips/{id}/stops/{stopId}", ApiModule::TripsItinerary),
    ("/api/trips/{id}/versions", ApiModule::TripsItinerary),
    (
        "/api/trips/{id}/versions/{versionId}/restore",
        ApiModule::TripsItinerary,
    ),
];

/// Builds the pure-Rust Axum router combining all 9 API modules (for `RUST_PURE_WEB=1`).
pub fn router() -> Router {
    let mut r = Router::new()
        .route(
            "/api/health",
            get(|req: Request| dispatch(ApiModule::Health, "/api/health", req)),
        )
        .route(
            "/api/health/live",
            get(|req: Request| dispatch(ApiModule::Health, "/api/health/live", req)),
        );
    for &(pattern, module) in ANY_ROUTES {
        r = r.route(
            pattern,
            any(move |req: Request| dispatch(module, pattern, req)),
        );
    }
    r
}
