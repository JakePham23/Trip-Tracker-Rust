mod common;

use axum::http::{Method, StatusCode};

use common::{parse_json, run_suite, TestHarness};

#[tokio::test]
async fn suite_explore_and_admin() {
    run_suite(|h| async move {
        test_explore_endpoint_and_pagination(h).await;
        test_admin_health_and_overview(h).await;
    })
    .await;
}

async fn test_explore_endpoint_and_pagination(h: &TestHarness) {
    let ip = h.next_ip();
    let (status, _, bytes) = h
        .request_web(Method::GET, "/api/explore?sort=hot&limit=5", &ip, None, None, None)
        .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "explore failed: {}",
        String::from_utf8_lossy(&bytes)
    );
    let body = parse_json(&bytes);
    assert!(body["items"].is_array(), "explore items should be array");
}

async fn test_admin_health_and_overview(h: &TestHarness) {
    let ip = h.next_ip();
    let (h_status, _, h_bytes) = h
        .request_admin(
            Method::GET,
            "/api/health?readiness=1",
            &ip,
            &[("host", "127.0.0.1:3100")],
            None,
        )
        .await;
    assert_eq!(
        h_status,
        StatusCode::OK,
        "admin health failed: {}",
        String::from_utf8_lossy(&h_bytes)
    );
    let h_json = parse_json(&h_bytes);
    assert_eq!(h_json["ok"].as_bool(), Some(true));
    assert_eq!(h_json["database"]["status"].as_str(), Some("up"));

    let (ov_status, _, ov_bytes) = h
        .request_admin(
            Method::GET,
            "/api/overview",
            &ip,
            &[("host", "127.0.0.1:3100")],
            None,
        )
        .await;
    assert_eq!(
        ov_status,
        StatusCode::OK,
        "admin overview failed: {}",
        String::from_utf8_lossy(&ov_bytes)
    );

    let (an_status, _, an_bytes) = h
        .request_admin(
            Method::GET,
            "/api/analytics/overview",
            &ip,
            &[("host", "127.0.0.1:3100")],
            None,
        )
        .await;
    assert_eq!(
        an_status,
        StatusCode::OK,
        "admin analytics overview failed: {}",
        String::from_utf8_lossy(&an_bytes)
    );
}
