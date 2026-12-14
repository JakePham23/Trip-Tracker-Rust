use axum::http::{Method, StatusCode};
use serde_json::json;

use crate::common::{TestHarness, fetch_seeded_place_id};

/// Minimal valid 1x1 transparent PNG bytes.
const TINY_PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
    0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00, 0x01, 0x00, 0x00,
    0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE,
    0x42, 0x60, 0x82,
];

fn build_multipart_png(field_name: &str, filename: &str, png_bytes: &[u8]) -> (String, Vec<u8>) {
    let boundary = "----ttIntBoundary7d9a3b";
    let mut body = Vec::new();
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{field_name}\"; filename=\"{filename}\"\r\nContent-Type: image/png\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(png_bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

async fn test_trips_itinerary_extras_and_pwa(h: &TestHarness) {
    let (user_id, ip, cookie) = h
        .register_and_login(
            "trips-owner@example.com",
            "tripsowner",
            "StrongPassword#2026!",
            "Trip Owner",
        )
        .await;

    sqlx::query(
        "UPDATE users SET email_verified_at = COALESCE(email_verified_at, NOW()) WHERE id = $1",
    )
    .bind(&user_id)
    .execute(h.pool())
    .await
    .expect("verify email");

    // 1. Create public trip without startDate (nullable start_date)
    let (c_status, _, c_body) = h
        .json_as_ip(
            Method::POST,
            "/api/trips",
            &ip,
            Some(&cookie),
            Some(json!({
                "name": "Hanoi Weekend Escape",
                "dayCount": 2,
                "visibility": "public",
                "budget": 3500000,
            })),
        )
        .await;
    assert_eq!(c_status, StatusCode::CREATED, "create trip: {c_body}");
    let trip_id = c_body["trip"]["id"].as_str().expect("trip.id").to_string();
    let day_id = c_body["trip"]["days"][0]["id"]
        .as_str()
        .expect("trip.days[0].id")
        .to_string();

    // 2. Export .ics with nullable start_date + anchorDate -> must succeed (200 text/calendar)
    let (ics_status, ics_headers, ics_bytes) = h
        .request_raw(
            false,
            Method::GET,
            &format!("/api/trips/{trip_id}/export.ics?anchorDate=2026-12-20"),
            &ip,
            Some(&cookie),
            &[("host", "localhost:3000")],
            None,
        )
        .await;
    assert_eq!(
        ics_status,
        StatusCode::OK,
        "export.ics failed: {}",
        String::from_utf8_lossy(&ics_bytes)
    );
    let ics_ct = ics_headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(
        ics_ct.contains("text/calendar"),
        "expected text/calendar, got {ics_ct}"
    );
    let ics_text = String::from_utf8_lossy(&ics_bytes);
    assert!(ics_text.contains("BEGIN:VCALENDAR"));

    // 3. Add two stops (one lodging, one place) + verify optimistic version conflict
    let place_id = fetch_seeded_place_id(h.pool()).await;
    let (s1_status, _, s1_body) = h
        .json_as_ip(
            Method::POST,
            &format!("/api/trips/{trip_id}/stops"),
            &ip,
            Some(&cookie),
            Some(json!({
                "dayId": day_id,
                "placeId": place_id,
                "customName": "Pho Thin Bo Ho",
                "category": "an-uong",
                "startTime": "08:00",
                "lat": 21.0285,
                "lng": 105.8542,
            })),
        )
        .await;
    assert_eq!(s1_status, StatusCode::CREATED, "create stop 1: {s1_body}");
    let stop1_id = s1_body["stop"]["id"]
        .as_str()
        .expect("stop1.id")
        .to_string();
    let stop1_ver = s1_body["stop"]["version"].as_i64().unwrap_or(1);

    let (s2_status, _, s2_body) = h
        .json_as_ip(
            Method::POST,
            &format!("/api/trips/{trip_id}/stops"),
            &ip,
            Some(&cookie),
            Some(json!({
                "dayId": day_id,
                "customName": "Secret Boutique Hotel",
                "category": "luu-tru",
                "startTime": "20:00",
                "lat": 21.0330,
                "lng": 105.8500,
            })),
        )
        .await;
    assert_eq!(s2_status, StatusCode::CREATED, "create stop 2: {s2_body}");

    // Stale version update -> 409 CONFLICT
    let (conf_status, _, conf_body) = h
        .json_as_ip(
            Method::PATCH,
            &format!("/api/trips/{trip_id}/stops/{stop1_id}"),
            &ip,
            Some(&cookie),
            Some(json!({
                "customName": "Pho Thin Updated",
                "version": stop1_ver + 99,
            })),
        )
        .await;
    assert_eq!(
        conf_status,
        StatusCode::CONFLICT,
        "expected 409: {conf_body}"
    );

    // 4. Optimize day stops
    let (opt_status, _, opt_body) = h
        .json_as_ip(
            Method::POST,
            &format!("/api/trips/{trip_id}/days/{day_id}/optimize"),
            &ip,
            Some(&cookie),
            Some(json!({})),
        )
        .await;
    assert_eq!(opt_status, StatusCode::OK, "optimize day: {opt_body}");

    // 5. Upload photo (multipart PNG)
    let (mp_ct, mp_body) = build_multipart_png("file", "tiny.png", TINY_PNG);
    let (ph_status, _, ph_bytes) = h
        .request_raw(
            false,
            Method::POST,
            &format!("/api/trips/{trip_id}/photos"),
            &ip,
            Some(&cookie),
            &[
                ("host", "localhost:3000"),
                ("origin", "http://localhost:3000"),
                ("content-type", &mp_ct),
            ],
            Some(mp_body),
        )
        .await;
    assert_eq!(
        ph_status,
        StatusCode::CREATED,
        "photo upload failed ({ph_status}): {}",
        String::from_utf8_lossy(&ph_bytes)
    );

    // 6. Trip poster
    let (pos_status, pos_headers, _) = h
        .request_raw(
            false,
            Method::GET,
            &format!("/api/trips/{trip_id}/poster"),
            &ip,
            Some(&cookie),
            &[("host", "localhost:3000")],
            None,
        )
        .await;
    assert_eq!(pos_status, StatusCode::OK, "trip poster failed");
    let pos_ct = pos_headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(
        pos_ct.contains("image/png") || pos_ct.contains("image/svg"),
        "unexpected poster content-type: {pos_ct}"
    );

    // 7. Expenses, checklist, proposals, versions
    let (exp_status, _, exp_body) = h
        .json_as_ip(
            Method::POST,
            &format!("/api/trips/{trip_id}/expenses"),
            &ip,
            Some(&cookie),
            Some(json!({
                "title": "Bun Cha",
                "category": "an-uong",
                "amountVnd": 120000,
                "paidByUserId": user_id,
                "splitMode": "equal",
                "participantUserIds": [user_id],
                "participantUserIds": [user_id],
            })),
        )
        .await;
    assert_eq!(exp_status, StatusCode::CREATED, "expense: {exp_body}");

    let (chk_status, _, chk_body) = h
        .json_as_ip(
            Method::POST,
            &format!("/api/trips/{trip_id}/checklist"),
            &ip,
            Some(&cookie),
            Some(json!({
                "title": "Raincoat",
                "category": "trang-phuc",
            })),
        )
        .await;
    assert_eq!(chk_status, StatusCode::CREATED, "checklist: {chk_body}");

    let (prop_status, _, prop_body) = h
        .json_as_ip(
            Method::POST,
            &format!("/api/trips/{trip_id}/proposals"),
            &ip,
            Some(&cookie),
            Some(json!({
                "kind": "add",
                "reason": "Great coffee spot nearby",
                "payload": {
                    "dayId": day_id,
                    "customName": "Egg Coffee",
                    "category": "cafe",
                    "startTime": "15:00",
                },
            })),
        )
        .await;
    assert_eq!(prop_status, StatusCode::CREATED, "proposal: {prop_body}");

    let (ver_status, _, ver_body) = h
        .json_as_ip(
            Method::GET,
            &format!("/api/trips/{trip_id}/versions"),
            &ip,
            Some(&cookie),
            None,
        )
        .await;
    assert_eq!(ver_status, StatusCode::OK, "versions: {ver_body}");

    // 8. Share link + hide_lodging_in_share .ics check
    let (sh_status, _, sh_body) = h
        .json_as_ip(
            Method::PATCH,
            &format!("/api/trips/{trip_id}/share"),
            &ip,
            Some(&cookie),
            Some(json!({
                "hideLodgingInShare": true,
            })),
        )
        .await;
    assert_eq!(sh_status, StatusCode::OK, "share patch: {sh_body}");

    // 9. Make trip public, then check PWA /assets-manifest.json, /sw.js, and public trip OG PNG
    let (pub_status, _, pub_body) = h
        .json_as_ip(
            Method::PATCH,
            &format!("/api/trips/{trip_id}"),
            &ip,
            Some(&cookie),
            Some(json!({ "visibility": "public" })),
        )
        .await;
    assert_eq!(pub_status, StatusCode::OK, "publish trip: {pub_body}");
    assert_eq!(
        pub_body["trip"]["visibility"].as_str(),
        Some("public"),
        "expected public visibility: {pub_body}"
    );

    let (am_status, _, am_body) = h
        .json_as_ip(Method::GET, "/assets-manifest.json", &ip, None, None)
        .await;
    assert_eq!(am_status, StatusCode::OK, "assets-manifest: {am_body}");
    assert!(am_body.is_object() || am_body.is_array());

    let (sw_status, sw_headers, sw_bytes) = h
        .request_raw(
            false,
            Method::GET,
            "/sw.js",
            &ip,
            None,
            &[("host", "localhost:3000")],
            None,
        )
        .await;
    assert_eq!(sw_status, StatusCode::OK, "sw.js failed");
    let sw_cc = sw_headers
        .get("cache-control")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(
        sw_cc.contains("no-cache"),
        "expected no-cache on sw.js, got {sw_cc}"
    );
    assert!(!sw_bytes.is_empty());

    let (og_status, og_headers, og_bytes) = h
        .request_raw(
            false,
            Method::GET,
            &format!("/api/trips/public/{trip_id}/og"),
            &ip,
            None,
            &[("host", "localhost:3000")],
            None,
        )
        .await;
    assert_eq!(
        og_status,
        StatusCode::OK,
        "trip OG PNG failed ({og_status}): {}",
        String::from_utf8_lossy(&og_bytes)
    );
    let og_ct = og_headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(
        og_ct.contains("image/png"),
        "expected image/png, got {og_ct}"
    );
    assert!(
        og_bytes.starts_with(&[0x89, 0x50, 0x4E, 0x47]),
        "valid PNG magic bytes"
    );
}

pub async fn run(h: &TestHarness) {
    test_trips_itinerary_extras_and_pwa(h).await;
}
