pub mod account;
pub mod assets;
pub mod catalog;
pub mod community;
pub mod format;
pub mod trips;

use askama::Template;
use axum::Router;
use axum::extract::Request;
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use serde::Deserialize;
use tower_http::services::{ServeDir, ServeFile};

use crate::http::{AuthUser, apply_security_headers};

#[allow(unused_imports)]
pub use trips::TripMemberItem;

#[derive(Debug, Deserialize, Default)]
pub(crate) struct SearchQuery {
    pub q: Option<String>,
    pub region: Option<String>,
    pub category: Option<String>,
    pub tag: Option<String>,
    pub hot: Option<String>,
    pub tab: Option<String>,
    pub kind: Option<String>,
    pub sort: Option<String>,
    pub purpose: Option<String>,
    pub page: Option<i64>,
}

#[derive(Debug, Deserialize, Default)]
pub(crate) struct CompareQuery {
    pub a: Option<String>,
    pub b: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
pub(crate) struct TokenQuery {
    pub token: Option<String>,
}

pub(crate) fn render_html<T: Template>(tpl: T, status: StatusCode) -> Response {
    match tpl.render() {
        Ok(body) => {
            let mut res = (status, Html(body)).into_response();
            apply_security_headers(res.headers_mut(), false);
            res
        }
        Err(err) => {
            tracing::error!(?err, "template render failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "Template render error").into_response()
        }
    }
}

pub(crate) fn render_private_html<T: Template>(tpl: T, status: StatusCode) -> Response {
    let mut res = render_html(tpl, status);
    res.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("private, no-store"),
    );
    res
}

pub(crate) fn auth_ctx(user: &Option<AuthUser>) -> (bool, String) {
    match user {
        Some(u) => (true, u.display_name.clone()),
        None => (false, String::new()),
    }
}

pub(crate) fn not_found_response(is_authenticated: bool, user_display_name: String) -> Response {
    render_html(
        account::NotFoundTemplate {
            active_nav: "",
            is_authenticated,
            user_display_name,
        },
        StatusCode::NOT_FOUND,
    )
}

pub(crate) async fn fallback_not_found() -> Response {
    not_found_response(false, String::new())
}

fn build_router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    let public_dir = assets::resolve_public_dir();
    Router::new()
        .route("/assets/css/{file}", get(assets::asset_css_handler))
        .route("/assets/js/{file}", get(assets::asset_js_handler))
        .route("/assets/fonts/{file}", get(assets::asset_font_handler))
        .route(
            "/assets/js/widgets/{file}",
            get(assets::asset_widget_js_handler),
        )
        .route(
            "/vendor/qrcode.min.js",
            get(assets::qrcode_vendor_js_handler),
        )
        .route(
            "/vendor/leaflet/leaflet.js",
            get(assets::leaflet_js_handler),
        )
        .route(
            "/vendor/leaflet/leaflet.css",
            get(assets::leaflet_css_handler),
        )
        .route(
            "/vendor/leaflet/images/{file}",
            get(assets::leaflet_image_handler),
        )
        .route("/vendor/gsap/gsap.min.js", get(assets::gsap_js_handler))
        .route(
            "/vendor/gsap/ScrollTrigger.min.js",
            get(assets::gsap_scrolltrigger_handler),
        )
        .route(
            "/vendor/tt3d/ribbon-engine.min.js",
            get(assets::tt3d_engine_js_handler),
        )
        .route(
            "/vendor/tt3d/showcase.js",
            get(assets::tt3d_showcase_js_handler),
        )
        .route("/", get(catalog::home_handler))
        .route("/explore", get(catalog::explore_handler))
        .route("/library", get(catalog::library_handler))
        .route("/library/{id}", get(catalog::place_detail_handler))
        .route("/places/{id}", get(catalog::place_detail_handler))
        .route("/library/{id}/review", get(catalog::place_review_handler))
        .route("/trips", get(trips::trips_handler))
        .route("/trips/public", get(trips::trips_public_handler))
        .route("/trips/public/{id}", get(trips::trip_public_detail_handler))
        .route("/trips/compare", get(trips::trips_compare_handler))
        .route("/trips/{id}", get(trips::trip_detail_handler))
        .route("/trips/{id}/edit", get(trips::trip_edit_handler))
        .route("/s/{shareToken}", get(trips::share_trip_handler))
        .route("/join/{token}", get(trips::join_trip_handler))
        .route("/b/{slug}", get(community::blog_detail_handler))
        .route("/blog/new", get(community::blog_new_handler))
        .route("/blog/{slug}/edit", get(community::blog_edit_handler))
        .route("/tags/{slug}", get(community::tag_detail_handler))
        .route("/me", get(account::me_handler))
        .route("/profile", get(account::profile_handler))
        .route("/moderation", get(community::moderation_handler))
        .route("/login", get(account::login_handler))
        .route("/register", get(account::register_handler))
        .route("/forgot-password", get(account::forgot_password_handler))
        .route("/reset-password", get(account::reset_password_handler))
        .route("/magic-link", get(account::magic_link_handler))
        .route("/verify-email", get(account::verify_email_handler))
        .route("/settings/devices", get(account::settings_devices_handler))
        .route(
            "/settings/notifications",
            get(account::settings_notifications_handler),
        )
        .route(
            "/settings/security",
            get(account::settings_security_handler),
        )
        .route("/about", get(account::about_handler))
        .route("/terms", get(account::terms_handler))
        .route("/posting-policy", get(account::posting_policy_handler))
        .route("/admin-portal", get(account::admin_portal_handler))
        .route("/dev/mail", get(account::dev_mail_handler))
        .route("/manifest.webmanifest", get(assets::manifest_handler))
        .route(
            "/assets-manifest.json",
            get(assets::assets_manifest_handler),
        )
        .nest_service(
            "/seed-images",
            ServeDir::new(public_dir.join("seed-images")),
        )
        .nest_service("/images", ServeDir::new(public_dir.join("images")))
        .route_service("/icon.svg", ServeFile::new(public_dir.join("icon.svg")))
        .route_service(
            "/apple-touch-icon.png",
            ServeFile::new(public_dir.join("apple-touch-icon.png")),
        )
        .route_service(
            "/pwa-192x192.png",
            ServeFile::new(public_dir.join("pwa-192x192.png")),
        )
        .route_service(
            "/pwa-512x512.png",
            ServeFile::new(public_dir.join("pwa-512x512.png")),
        )
        .route_service(
            "/pwa-maskable-512x512.png",
            ServeFile::new(public_dir.join("pwa-maskable-512x512.png")),
        )
        .route("/sw.js", get(assets::sw_js_handler))
        .fallback(fallback_not_found)
}

pub fn ssr_router() -> Router {
    build_router()
}

#[allow(dead_code)]
pub async fn handle_ui(req: Request) -> Response {
    let path = req.uri().path().to_string();
    if path.starts_with("/api") {
        return not_found_response(false, String::new());
    }
    fallback_not_found().await
}

#[cfg(test)]
mod tests {
    use super::account::{sanitize_next_path, sanitize_oauth_error};
    use super::assets::{
        TT_BASE_CSS, TT_CORE_JS, TT_MAPS_JS, TT_STOP_MODAL_JS, TT3D_ENGINE_JS, TT3D_SHOWCASE_JS,
    };
    use super::format::{
        format_vnd, transport_mode_label, trip_status_label, trip_visibility_label,
    };
    use super::trips::{
        build_trip_editor_json, parse_curated_compare_fallback, trip_member_role_meta,
    };

    #[test]
    fn test_transport_mode_label() {
        assert_eq!(transport_mode_label("motorbike"), "Xe máy");
        assert_eq!(transport_mode_label("car"), "Ô tô / Taxi");
        assert_eq!(transport_mode_label("plane"), "Máy bay");
        assert_eq!(transport_mode_label("train"), "Tàu hỏa");
        assert_eq!(transport_mode_label("bus"), "Xe khách / Bus");
        assert_eq!(transport_mode_label("walk"), "Đi bộ");
        assert_eq!(transport_mode_label("boat"), "Tàu / Cano");
        assert_eq!(transport_mode_label(""), "");
        assert_eq!(transport_mode_label("custom"), "custom");
    }

    #[test]
    fn test_trip_status_and_visibility_labels() {
        assert_eq!(trip_status_label("planning"), "Đang lên kế hoạch");
        assert_eq!(trip_status_label("ongoing"), "Đang đi");
        assert_eq!(trip_status_label("completed"), "Đã hoàn thành");
        assert_eq!(trip_visibility_label("private"), "Riêng tư");
        assert_eq!(trip_visibility_label("link"), "Có liên kết");
        assert_eq!(trip_visibility_label("public"), "Công khai");
    }

    #[test]
    fn test_build_trip_editor_json_escapes_script_close() {
        let trip = super::trips::TripCard {
            id: "trip-1".to_string(),
            name: "Đà Lạt </script><script>alert(1)</script>".to_string(),
            departure: "TP.HCM".to_string(),
            start_date: "2026-12-20".to_string(),
            status: "done".to_string(),
            status_label: trip_status_label("done"),
            visibility: "link".to_string(),
            visibility_label: trip_visibility_label("link"),
            owner_name: "Minh".to_string(),
            day_count: 1,
            stop_count: 1,
            done_stop_count: 1,
            member_count: 1,
            budget: 3_500_000,
            budget_formatted: format_vnd(3_500_000),
            cover_url: String::new(),
        };
        let stop = super::trips::StopItem {
            id: "stop-1".to_string(),
            version: 2,
            order: 1,
            name: "Đồi chè Cầu Đất".to_string(),
            place_id: "sys-place-dl-cau-dat".to_string(),
            thumb_url: String::new(),
            hero_url: String::new(),
            category: "check-in".to_string(),
            category_label: super::format::category_label("check-in"),
            start_time: "06:30".to_string(),
            duration_min: 90,
            duration_text: "1g 30p".to_string(),
            note: "Mang áo ấm </script>".to_string(),
            cost: 120_000,
            cost_formatted: format_vnd(120_000),
            status: "todo".to_string(),
            status_label: "Dự kiến".to_string(),
            transport_mode: "bike".to_string(),
            transport_label: transport_mode_label("bike"),
            photo_tips: "Chụp bình minh".to_string(),
            trend_idea: "Timelapse mây".to_string(),
            reference_url: String::new(),
            personal_review: String::new(),
            personal_rating: 0,
            origin_name: String::new(),
            origin_map_url: String::new(),
            destination_name: String::new(),
            map_url: "https://maps.google.com/?q=11.8,108.5".to_string(),
            google_maps_url: "https://maps.google.com/?q=11.8,108.5".to_string(),
            place_area: "Đà Lạt".to_string(),
            place_description: String::new(),
            place_note: String::new(),
            place_price_range: String::new(),
            place_best_time: String::new(),
            has_geo: true,
            lat: Some(11.8),
            lng: Some(108.5),
        };
        let day = super::trips::DaySection {
            id: "day-1".to_string(),
            day_index: 0,
            color: "#0369a1".to_string(),
            label: "Ngày 1".to_string(),
            title: "Săn mây".to_string(),
            date: "2026-12-20".to_string(),
            stop_count: 1,
            total_cost: 120_000,
            total_cost_formatted: format_vnd(120_000),
            total_duration_text: "1g 30p".to_string(),
            stops: vec![stop],
        };

        let raw = build_trip_editor_json(&trip, &[day], true, true, true);
        assert!(!raw.contains("</script>"));
        assert!(raw.contains(r"<\/script>"));

        let parsed: serde_json::Value =
            serde_json::from_str(&raw).expect("escaped editor json must remain valid JSON");
        assert_eq!(parsed["trip"]["id"], "trip-1");
        assert_eq!(parsed["trip"]["hideCostsInShare"], true);
        assert_eq!(parsed["canEdit"], true);
        assert_eq!(parsed["canManage"], true);
        assert_eq!(parsed["days"][0]["id"], "day-1");
        assert_eq!(parsed["days"][0]["date"], "2026-12-20");
        assert_eq!(parsed["days"][0]["stops"][0]["category"], "check-in");
        assert_eq!(parsed["days"][0]["stops"][0]["transportMode"], "bike");
        assert_eq!(
            parsed["days"][0]["stops"][0]["transportLabel"],
            "Xe máy / Xe đạp"
        );
    }

    #[test]
    fn test_format_vnd() {
        assert_eq!(format_vnd(0), "Miễn phí");
        assert_eq!(format_vnd(1500000), "1.500.000 ₫");
        assert_eq!(format_vnd(-25000), "Miễn phí");
    }

    #[test]
    fn test_trip_member_role_meta() {
        let (lbl, summary, badges) = trip_member_role_meta("owner");
        assert_eq!(lbl, "Chủ chuyến đi");
        assert!(!summary.is_empty());
        assert!(!badges.is_empty());
    }

    #[test]
    fn test_tt3d_vendor_assets_embedded() {
        assert!(!TT3D_ENGINE_JS.is_empty());
        assert!(!TT3D_SHOWCASE_JS.is_empty());
        assert!(!TT_BASE_CSS.is_empty());
        assert!(!TT_CORE_JS.is_empty());
        assert!(!TT_MAPS_JS.is_empty());
        assert!(!TT_STOP_MODAL_JS.is_empty());
    }

    #[test]
    fn test_curated_compare_fallback_loads_12_trips() {
        let trips = parse_curated_compare_fallback();
        assert_eq!(trips.len(), 12);
        assert!(trips.iter().any(|t| t.id == "curated-phan-thiet-resort"));
    }

    #[test]
    fn test_login_sanitization_helpers() {
        assert_eq!(sanitize_next_path(Some("/trips/123")), "/trips/123");
        assert_eq!(sanitize_next_path(Some("//evil.com")), "");
        assert_eq!(sanitize_next_path(Some("https://evil.com")), "");

        let (code, msg) = sanitize_oauth_error(Some("OAUTH_FAILED"), Some("Bad\n\tmsg"));
        assert_eq!(code, "OAUTH_FAILED");
        assert!(!msg.contains('\n'));

        let (bad_code, bad_msg) = sanitize_oauth_error(None, Some("Call 555-phish"));
        assert_eq!(bad_code, "");
        assert_eq!(bad_msg, "");
    }
}
