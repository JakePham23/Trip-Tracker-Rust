mod common;

use axum::http::{Method, StatusCode};
use serde_json::json;

use common::{TestHarness, fetch_seeded_place_id, run_suite};

async fn test_content_pipeline_and_worker_process(h: &TestHarness) {
    let ip = h.next_ip();
    let (admin_id, admin_cookie) = h
        .register_and_login(
            "pipeline-admin@example.com",
            "StrongPassword#2026!",
            "Pipeline Admin",
            &ip,
        )
        .await;

    sqlx::query("UPDATE users SET role = 'admin' WHERE id = $1")
        .bind(&admin_id)
        .execute(h.pool())
        .await
        .expect("promote admin");

    let place_id = fetch_seeded_place_id(h.pool()).await;

    // 1. Run pipeline on seeded place
    let (run_status, _, run_body) = h
        .json_as_ip(
            Method::POST,
            &format!("/api/places/{place_id}/pipeline/run"),
            &ip,
            Some(&admin_cookie),
            Some(json!({})),
        )
        .await;
    assert!(
        run_status == StatusCode::OK || run_status == StatusCode::CREATED,
        "pipeline/run failed ({run_status}): {run_body}"
    );

    // 2. Inspect pipeline diff
    let (diff_status, _, diff_body) = h
        .json_as_ip(
            Method::GET,
            &format!("/api/places/{place_id}/pipeline/diff"),
            &ip,
            Some(&admin_cookie),
            None,
        )
        .await;
    assert_eq!(
        diff_status, StatusCode::OK,
        "pipeline/diff failed ({diff_status}): {diff_body}"
    );

    // 3. Approve pipeline draft
    let (app_status, _, app_body) = h
        .json_as_ip(
            Method::POST,
            &format!("/api/places/{place_id}/pipeline/approve"),
            &ip,
            Some(&admin_cookie),
            Some(json!({})),
        )
        .await;
    assert_eq!(
        app_status, StatusCode::OK,
        "pipeline/approve failed ({app_status}): {app_body}"
    );

    // 4. Internal worker content-pipeline/process endpoint
    let worker_secret = h.state().config.worker_shared_secret.clone();
    let auth_header = format!("Bearer {worker_secret}");
    let (proc_status, _, proc_bytes) = h
        .request_raw(
            false,
            Method::POST,
            "/api/internal/content-pipeline/process",
            &ip,
            None,
            &[
                ("host", "localhost:3000"),
                ("origin", "http://localhost:3000"),
                ("authorization", &auth_header),
                ("x-worker-secret", &worker_secret),
                ("content-type", "application/json"),
            ],
            Some(serde_json::to_vec(&json!({ "limit": 5 })).unwrap()),
        )
        .await;
    assert_eq!(
        proc_status,
        StatusCode::OK,
        "internal content-pipeline/process failed ({proc_status}): {}",
        String::from_utf8_lossy(&proc_bytes)
    );
}

#[tokio::test]
async fn suite_catalog_and_pipeline() {
    run_suite(|h| async move {
        test_content_pipeline_and_worker_process(&h).await;
    })
    .await;
}
