use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use axum::Json;
use axum::extract::Path as AxumPath;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::json;
use sha2::{Digest, Sha256};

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

pub(crate) const FONT_BVP_400_VI: &[u8] =
    include_bytes!("../../../assets/fonts/be-vietnam-pro-400-vietnamese.woff2");
pub(crate) const FONT_BVP_400_LA: &[u8] =
    include_bytes!("../../../assets/fonts/be-vietnam-pro-400-latin.woff2");
pub(crate) const FONT_BVP_500_VI: &[u8] =
    include_bytes!("../../../assets/fonts/be-vietnam-pro-500-vietnamese.woff2");
pub(crate) const FONT_BVP_500_LA: &[u8] =
    include_bytes!("../../../assets/fonts/be-vietnam-pro-500-latin.woff2");
pub(crate) const FONT_BVP_600_VI: &[u8] =
    include_bytes!("../../../assets/fonts/be-vietnam-pro-600-vietnamese.woff2");
pub(crate) const FONT_BVP_600_LA: &[u8] =
    include_bytes!("../../../assets/fonts/be-vietnam-pro-600-latin.woff2");
pub(crate) const FONT_BVP_700_VI: &[u8] =
    include_bytes!("../../../assets/fonts/be-vietnam-pro-700-vietnamese.woff2");
pub(crate) const FONT_BVP_700_LA: &[u8] =
    include_bytes!("../../../assets/fonts/be-vietnam-pro-700-latin.woff2");

struct EmbeddedAsset {
    url_path: &'static str,
    bytes: &'static [u8],
}

const EMBEDDED_ASSETS: &[EmbeddedAsset] = &[
    EmbeddedAsset {
        url_path: "/vendor/leaflet/leaflet.js",
        bytes: LEAFLET_JS,
    },
    EmbeddedAsset {
        url_path: "/vendor/leaflet/leaflet.css",
        bytes: LEAFLET_CSS,
    },
    EmbeddedAsset {
        url_path: "/vendor/leaflet/images/marker-icon.png",
        bytes: LEAFLET_MARKER_ICON,
    },
    EmbeddedAsset {
        url_path: "/vendor/leaflet/images/marker-icon-2x.png",
        bytes: LEAFLET_MARKER_ICON_2X,
    },
    EmbeddedAsset {
        url_path: "/vendor/leaflet/images/marker-shadow.png",
        bytes: LEAFLET_MARKER_SHADOW,
    },
    EmbeddedAsset {
        url_path: "/vendor/leaflet/images/layers.png",
        bytes: LEAFLET_LAYERS,
    },
    EmbeddedAsset {
        url_path: "/vendor/leaflet/images/layers-2x.png",
        bytes: LEAFLET_LAYERS_2X,
    },
    EmbeddedAsset {
        url_path: "/vendor/gsap/gsap.min.js",
        bytes: GSAP_JS,
    },
    EmbeddedAsset {
        url_path: "/vendor/gsap/ScrollTrigger.min.js",
        bytes: GSAP_SCROLLTRIGGER_JS,
    },
    EmbeddedAsset {
        url_path: "/vendor/tt3d/ribbon-engine.min.js",
        bytes: TT3D_ENGINE_JS,
    },
    EmbeddedAsset {
        url_path: "/vendor/tt3d/showcase.js",
        bytes: TT3D_SHOWCASE_JS,
    },
    EmbeddedAsset {
        url_path: "/assets/css/tt-base.css",
        bytes: TT_BASE_CSS,
    },
    EmbeddedAsset {
        url_path: "/assets/js/tt-core.js",
        bytes: TT_CORE_JS,
    },
    EmbeddedAsset {
        url_path: "/assets/js/tt-maps.js",
        bytes: TT_MAPS_JS,
    },
    EmbeddedAsset {
        url_path: "/assets/js/tt-stop-modal.js",
        bytes: TT_STOP_MODAL_JS,
    },
    EmbeddedAsset {
        url_path: "/assets/fonts/be-vietnam-pro-400-vietnamese.woff2",
        bytes: FONT_BVP_400_VI,
    },
    EmbeddedAsset {
        url_path: "/assets/fonts/be-vietnam-pro-400-latin.woff2",
        bytes: FONT_BVP_400_LA,
    },
    EmbeddedAsset {
        url_path: "/assets/fonts/be-vietnam-pro-500-vietnamese.woff2",
        bytes: FONT_BVP_500_VI,
    },
    EmbeddedAsset {
        url_path: "/assets/fonts/be-vietnam-pro-500-latin.woff2",
        bytes: FONT_BVP_500_LA,
    },
    EmbeddedAsset {
        url_path: "/assets/fonts/be-vietnam-pro-600-vietnamese.woff2",
        bytes: FONT_BVP_600_VI,
    },
    EmbeddedAsset {
        url_path: "/assets/fonts/be-vietnam-pro-600-latin.woff2",
        bytes: FONT_BVP_600_LA,
    },
    EmbeddedAsset {
        url_path: "/assets/fonts/be-vietnam-pro-700-vietnamese.woff2",
        bytes: FONT_BVP_700_VI,
    },
    EmbeddedAsset {
        url_path: "/assets/fonts/be-vietnam-pro-700-latin.woff2",
        bytes: FONT_BVP_700_LA,
    },
];

const EXTRA_PRECACHE_URLS: &[&str] = &[
    "/vendor/qrcode.min.js",
    "/assets/js/widgets/auth-account.js",
    "/assets/js/widgets/notifications.js",
    "/assets/js/widgets/trip-checklist.js",
    "/assets/js/widgets/trip-collab.js",
    "/assets/js/widgets/trip-compare.js",
    "/assets/js/widgets/trip-expenses.js",
    "/assets/js/widgets/trip-photos.js",
    "/icon.svg",
    "/pwa-192x192.png",
    "/pwa-512x512.png",
    "/apple-touch-icon.png",
];

static ASSETS_VERSION: OnceLock<String> = OnceLock::new();

pub(crate) fn assets_manifest_version() -> &'static str {
    ASSETS_VERSION
        .get_or_init(|| {
            let mut hasher = Sha256::new();
            for asset in EMBEDDED_ASSETS {
                hasher.update(asset.url_path.as_bytes());
                hasher.update(b":");
                hasher.update(asset.bytes);
            }
            let digest = hex::encode(hasher.finalize());
            digest.chars().take(12).collect()
        })
        .as_str()
}

pub(crate) fn static_asset_response_with_cache(
    bytes: &[u8],
    content_type: &str,
    cache_control: &'static str,
) -> Response {
    let mut res = (StatusCode::OK, bytes.to_vec()).into_response();
    if let Ok(ct) = axum::http::HeaderValue::from_str(content_type) {
        res.headers_mut()
            .insert(axum::http::header::CONTENT_TYPE, ct);
    }
    res.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static(cache_control),
    );
    res
}

pub(crate) fn static_asset_response(bytes: &[u8], content_type: &str) -> Response {
    static_asset_response_with_cache(bytes, content_type, "public, max-age=86400")
}

pub(crate) async fn asset_font_handler(AxumPath(file): AxumPath<String>) -> Response {
    let bytes = match file.as_str() {
        "be-vietnam-pro-400-vietnamese.woff2" => FONT_BVP_400_VI,
        "be-vietnam-pro-400-latin.woff2" => FONT_BVP_400_LA,
        "be-vietnam-pro-500-vietnamese.woff2" => FONT_BVP_500_VI,
        "be-vietnam-pro-500-latin.woff2" => FONT_BVP_500_LA,
        "be-vietnam-pro-600-vietnamese.woff2" => FONT_BVP_600_VI,
        "be-vietnam-pro-600-latin.woff2" => FONT_BVP_600_LA,
        "be-vietnam-pro-700-vietnamese.woff2" => FONT_BVP_700_VI,
        "be-vietnam-pro-700-latin.woff2" => FONT_BVP_700_LA,
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    static_asset_response_with_cache(bytes, "font/woff2", "public, max-age=31536000, immutable")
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
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(rel_dir)
            .join(file),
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

pub(crate) async fn assets_manifest_handler() -> Response {
    let mut precache: Vec<&'static str> = EMBEDDED_ASSETS.iter().map(|a| a.url_path).collect();
    precache.extend_from_slice(EXTRA_PRECACHE_URLS);
    let body = json!({
        "version": assets_manifest_version(),
        "precache": precache,
    });
    let mut res = (StatusCode::OK, Json(body)).into_response();
    res.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-cache"),
    );
    apply_security_headers(res.headers_mut(), false);
    res
}

pub(crate) async fn sw_js_handler() -> Response {
    let candidates = [
        resolve_public_dir().join("sw.js"),
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../public/sw.js"),
    ];
    for path in candidates {
        if let Ok(bytes) = tokio::fs::read(&path).await {
            let mut res = static_asset_response_with_cache(
                &bytes,
                "application/javascript; charset=utf-8",
                "no-cache",
            );
            apply_security_headers(res.headers_mut(), false);
            return res;
        }
    }
    StatusCode::NOT_FOUND.into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;

    #[tokio::test]
    async fn assets_manifest_returns_deterministic_version_and_precache() {
        let res = assets_manifest_handler().await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            res.headers()
                .get(axum::http::header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("no-cache")
        );
        let body = to_bytes(res.into_body(), 1024 * 1024).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let version = json["version"].as_str().unwrap();
        assert_eq!(version.len(), 12);
        let precache: Vec<&str> = json["precache"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        assert!(precache.contains(&"/assets/fonts/be-vietnam-pro-400-vietnamese.woff2"));
        assert!(precache.contains(&"/assets/css/tt-base.css"));
        assert!(precache.contains(&"/assets/js/tt-core.js"));
        assert!(precache.contains(&"/icon.svg"));
    }

    #[tokio::test]
    async fn asset_font_handler_serves_woff2_with_immutable_headers() {
        let files = [
            "be-vietnam-pro-400-vietnamese.woff2",
            "be-vietnam-pro-400-latin.woff2",
            "be-vietnam-pro-500-vietnamese.woff2",
            "be-vietnam-pro-500-latin.woff2",
            "be-vietnam-pro-600-vietnamese.woff2",
            "be-vietnam-pro-600-latin.woff2",
            "be-vietnam-pro-700-vietnamese.woff2",
            "be-vietnam-pro-700-latin.woff2",
        ];
        for file in files {
            let res = asset_font_handler(AxumPath(file.to_string())).await;
            assert_eq!(res.status(), StatusCode::OK, "failed for {file}");
            assert_eq!(
                res.headers()
                    .get(axum::http::header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok()),
                Some("font/woff2")
            );
            assert_eq!(
                res.headers()
                    .get(axum::http::header::CACHE_CONTROL)
                    .and_then(|v| v.to_str().ok()),
                Some("public, max-age=31536000, immutable")
            );
        }
        let missing = asset_font_handler(AxumPath("missing.woff2".to_string())).await;
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn sw_js_handler_serves_no_cache_without_nextjs_paths() {
        let res = sw_js_handler().await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            res.headers()
                .get(axum::http::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("application/javascript; charset=utf-8")
        );
        assert_eq!(
            res.headers()
                .get(axum::http::header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("no-cache")
        );
        let body = to_bytes(res.into_body(), 1024 * 1024).await.unwrap();
        let text = String::from_utf8(body.to_vec()).unwrap();
        assert!(!text.contains("/_next/"));
        assert!(text.contains("/assets-manifest.json"));
    }
}
