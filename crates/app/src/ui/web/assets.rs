use std::path::{Path, PathBuf};

use axum::Json;
use axum::extract::Path as AxumPath;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::json;

use crate::http::apply_security_headers;

pub(crate) fn resolve_public_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("PUBLIC_DIR")
        && !dir.trim().is_empty()
    {
        return PathBuf::from(dir);
    }
    for candidate in [
        PathBuf::from("public"),
        PathBuf::from("../../public"),
        PathBuf::from("apps/web/public"),
    ] {
        if candidate.exists() {
            return candidate;
        }
    }
    PathBuf::from("public")
}

pub(crate) const LEAFLET_JS: &[u8] = include_bytes!("../../../assets/vendor/leaflet/leaflet.js");
pub(crate) const LEAFLET_CSS: &[u8] = include_bytes!("../../../assets/vendor/leaflet/leaflet.css");
pub(crate) const LEAFLET_MARKER_ICON: &[u8] =
    include_bytes!("../../../assets/vendor/leaflet/images/marker-icon.png");
pub(crate) const LEAFLET_MARKER_ICON_2X: &[u8] =
    include_bytes!("../../../assets/vendor/leaflet/images/marker-icon-2x.png");
pub(crate) const LEAFLET_MARKER_SHADOW: &[u8] =
    include_bytes!("../../../assets/vendor/leaflet/images/marker-shadow.png");
pub(crate) const LEAFLET_LAYERS: &[u8] =
    include_bytes!("../../../assets/vendor/leaflet/images/layers.png");
pub(crate) const LEAFLET_LAYERS_2X: &[u8] =
    include_bytes!("../../../assets/vendor/leaflet/images/layers-2x.png");
pub(crate) const GSAP_JS: &[u8] = include_bytes!("../../../assets/vendor/gsap/gsap.min.js");
pub(crate) const GSAP_SCROLLTRIGGER_JS: &[u8] =
    include_bytes!("../../../assets/vendor/gsap/ScrollTrigger.min.js");
pub(crate) const TT3D_ENGINE_JS: &[u8] =
    include_bytes!("../../../assets/vendor/tt3d/ribbon-engine.min.js");
pub(crate) const TT3D_SHOWCASE_JS: &[u8] =
    include_bytes!("../../../assets/vendor/tt3d/showcase.js");

pub(crate) const TT_BASE_CSS: &[u8] = include_bytes!("../../../assets/css/tt-base.css");
pub(crate) const TT_CORE_JS: &[u8] = include_bytes!("../../../assets/js/tt-core.js");
pub(crate) const TT_MAPS_JS: &[u8] = include_bytes!("../../../assets/js/tt-maps.js");
pub(crate) const TT_STOP_MODAL_JS: &[u8] = include_bytes!("../../../assets/js/tt-stop-modal.js");

pub(crate) fn static_asset_response(bytes: &[u8], content_type: &str) -> Response {
    let mut res = (StatusCode::OK, bytes.to_vec()).into_response();
    if let Ok(ct) = axum::http::HeaderValue::from_str(content_type) {
        res.headers_mut()
            .insert(axum::http::header::CONTENT_TYPE, ct);
    }
    res.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("public, max-age=86400"),
    );
    res
}

fn is_safe_asset_filename(file: &str, ext: &str) -> bool {
    !file.is_empty()
        && !file.contains("..")
        && !file.contains('/')
        && !file.contains('\\')
        && file.ends_with(ext)
        && file
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
}

async fn read_runtime_asset(rel_dir: &str, file: &str) -> Option<Vec<u8>> {
    let candidates = [
        Path::new(env!("CARGO_MANIFEST_DIR")).join(rel_dir).join(file),
        Path::new("crates/app").join(rel_dir).join(file),
        Path::new(rel_dir).join(file),
    ];
    for p in candidates {
        if let Ok(bytes) = tokio::fs::read(&p).await {
            return Some(bytes);
        }
    }
    None
}

pub(crate) async fn asset_css_handler(AxumPath(file): AxumPath<String>) -> Response {
    match file.as_str() {
        "tt-base.css" => static_asset_response(TT_BASE_CSS, "text/css; charset=utf-8"),
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

pub(crate) async fn asset_js_handler(AxumPath(file): AxumPath<String>) -> Response {
    match file.as_str() {
        "tt-core.js" => static_asset_response(TT_CORE_JS, "application/javascript; charset=utf-8"),
        "tt-maps.js" => static_asset_response(TT_MAPS_JS, "application/javascript; charset=utf-8"),
        "tt-stop-modal.js" => {
            static_asset_response(TT_STOP_MODAL_JS, "application/javascript; charset=utf-8")
        }
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

pub(crate) async fn asset_widget_js_handler(AxumPath(file): AxumPath<String>) -> Response {
    if !is_safe_asset_filename(&file, ".js") {
        return StatusCode::NOT_FOUND.into_response();
    }
    match read_runtime_asset("assets/js/widgets", &file).await {
        Some(bytes) => static_asset_response(&bytes, "application/javascript; charset=utf-8"),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

pub(crate) async fn qrcode_vendor_js_handler() -> Response {
    match read_runtime_asset("assets/vendor", "qrcode.min.js").await {
        Some(bytes) => static_asset_response(&bytes, "application/javascript; charset=utf-8"),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

pub(crate) async fn leaflet_js_handler() -> Response {
    static_asset_response(LEAFLET_JS, "application/javascript; charset=utf-8")
}

pub(crate) async fn leaflet_css_handler() -> Response {
    static_asset_response(LEAFLET_CSS, "text/css; charset=utf-8")
}

pub(crate) async fn leaflet_image_handler(AxumPath(file): AxumPath<String>) -> Response {
    match file.as_str() {
        "marker-icon.png" => static_asset_response(LEAFLET_MARKER_ICON, "image/png"),
        "marker-icon-2x.png" => static_asset_response(LEAFLET_MARKER_ICON_2X, "image/png"),
        "marker-shadow.png" => static_asset_response(LEAFLET_MARKER_SHADOW, "image/png"),
        "layers.png" => static_asset_response(LEAFLET_LAYERS, "image/png"),
        "layers-2x.png" => static_asset_response(LEAFLET_LAYERS_2X, "image/png"),
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

pub(crate) async fn gsap_js_handler() -> Response {
    static_asset_response(GSAP_JS, "application/javascript; charset=utf-8")
}

pub(crate) async fn gsap_scrolltrigger_handler() -> Response {
    static_asset_response(
        GSAP_SCROLLTRIGGER_JS,
        "application/javascript; charset=utf-8",
    )
}

pub(crate) async fn tt3d_engine_js_handler() -> Response {
    static_asset_response(TT3D_ENGINE_JS, "application/javascript; charset=utf-8")
}

pub(crate) async fn tt3d_showcase_js_handler() -> Response {
    static_asset_response(TT3D_SHOWCASE_JS, "application/javascript; charset=utf-8")
}

pub(crate) async fn manifest_handler() -> Response {
    let body = json!({
        "id": "/",
        "name": "Trip Tracker — Lên lịch trình & Theo dõi chuyến đi",
        "short_name": "TripTracker",
        "description": "Ứng dụng lập lịch trình du lịch, quản lý thư viện địa điểm, nhắc lịch khi đang đi và chia sẻ cùng nhóm bạn.",
        "start_url": "/",
        "scope": "/",
        "display": "standalone",
        "background_color": "#f8fafc",
        "theme_color": "#0369a1",
        "icons": [
            { "src": "/pwa-192x192.png", "sizes": "192x192", "type": "image/png", "purpose": "any" },
            { "src": "/pwa-512x512.png", "sizes": "512x512", "type": "image/png", "purpose": "any" },
            { "src": "/pwa-maskable-512x512.png", "sizes": "512x512", "type": "image/png", "purpose": "maskable" }
        ]
    });
    let mut res = (StatusCode::OK, Json(body)).into_response();
    apply_security_headers(res.headers_mut(), false);
    res
}
