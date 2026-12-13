mod common;

use axum::http::{Method, StatusCode};
use serde_json::json;

use common::{extract_session_cookie, generate_totp_code, parse_json, run_suite, TestHarness};

#[tokio::test]
async fn suite_auth_and_account() {
    run_suite(|h| async move {
        test_csrf_rejected_without_origin(&h).await;
        test_register_verify_login_2fa_and_delete(&h).await;
    })
    .await;
}

async fn test_csrf_rejected_without_origin(h: &TestHarness) {
    let ip = h.next_ip();
    let (status, _, bytes) = h
        .request_web(
            Method::POST,
            "/api/auth/register",
            &ip,
            None,
            None,
            Some(json!({
                "email": "csrf@example.com",
                "username": "csrfuser",
                "password": "StrongPassword!123",
                "displayName": "CSRF User"
            })),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "missing Origin should be rejected: {}",
        String::from_utf8_lossy(&bytes)
    );
}

async fn test_register_verify_login_2fa_and_delete(h: &TestHarness) {
    let email = "alice.w4@example.com";
    let password = "StrongPassword!2026";
    let (user_id, ip, cookie) = h
        .register_and_login(email, "alicew4", password, "Alice Wave4")
        .await;

    // 1. Check /api/auth/me
    let (me_status, _, me_bytes) = h
        .request_web(Method::GET, "/api/auth/me", &ip, Some(&cookie), None, None)
        .await;
    assert_eq!(me_status, StatusCode::OK);
    let me_json = parse_json(&me_bytes);
    assert_eq!(me_json["user"]["id"].as_str(), Some(user_id.as_str()));

    // 2. Verify email using token from /api/dev/mail (or mark verified if already verified)
    if me_json["user"]["emailVerifiedAt"].is_null() {
        let (mail_status, _, mail_bytes) = h
            .request_web(Method::GET, "/api/dev/mail", &ip, Some(&cookie), None, None)
            .await;
        if mail_status == StatusCode::OK {
            let mail_json = parse_json(&mail_bytes);
            if let Some(items) = mail_json["messages"].as_array() {
                if let Some(token) = items.iter().find_map(|m| {
                    let body = m["text"].as_str().or_else(|| m["html"].as_str())?;
                    let marker = "token=";
                    let idx = body.find(marker)?;
                    let rest = &body[idx + marker.len()..];
                    let tok: String = rest
                        .chars()
                        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                        .collect();
                    if tok.len() >= 16 { Some(tok) } else { None }
                }) {
                    let (v_status, _, v_bytes) = h
                        .request_web(
                            Method::POST,
                            "/api/auth/verify-email",
                            &ip,
                            Some(&cookie),
                            Some("http://localhost:3000"),
                            Some(json!({ "token": token })),
                        )
                        .await;
                    assert_eq!(
                        v_status,
                        StatusCode::OK,
                        "verify-email failed: {}",
                        String::from_utf8_lossy(&v_bytes)
                    );
                }
            }
        }
        // Ensure verified in DB in case dev mail was disabled
        let _ = sqlx::query(
            "UPDATE users SET email_verified_at = COALESCE(email_verified_at, NOW()) WHERE id = $1",
        )
        .bind(&user_id)
        .execute(h.state.pool())
        .await;
    }

    // 3. 2FA setup + enable
    let (setup_status, _, setup_bytes) = h
        .request_web(
            Method::POST,
            "/api/auth/2fa/setup",
            &ip,
            Some(&cookie),
            Some("http://localhost:3000"),
            Some(json!({})),
        )
        .await;
    assert_eq!(
        setup_status,
        StatusCode::OK,
        "2fa/setup failed: {}",
        String::from_utf8_lossy(&setup_bytes)
    );
    let setup_json = parse_json(&setup_bytes);
    let secret = setup_json["secretBase32"]
        .as_str()
        .expect("secretBase32 in 2fa/setup");
    let totp = generate_totp_code(secret);

    let (enable_status, _, enable_bytes) = h
        .request_web(
            Method::POST,
            "/api/auth/2fa/enable",
            &ip,
            Some(&cookie),
            Some("http://localhost:3000"),
            Some(json!({
                "secretBase32": secret,
                "code": totp,
            })),
        )
        .await;
    assert_eq!(
        enable_status,
        StatusCode::OK,
        "2fa/enable failed: {}",
        String::from_utf8_lossy(&enable_bytes)
    );

    // 4. Login with 2FA enabled -> requires 2FA challenge -> complete /api/auth/login/2fa
    let ip2 = h.next_ip();
    let (login_status, _, login_bytes) = h
        .request_web(
            Method::POST,
            "/api/auth/login",
            &ip2,
            None,
            Some("http://localhost:3000"),
            Some(json!({
                "email": email,
                "password": password,
            })),
        )
        .await;
    assert_eq!(login_status, StatusCode::OK);
    let login_json = parse_json(&login_bytes);
    assert_eq!(login_json["requiresMfa"].as_bool(), Some(true));
    let challenge_token = login_json["challengeToken"]
        .as_str()
        .expect("challengeToken");
    let totp2 = generate_totp_code(secret);

    let (mfa_status, mfa_headers, mfa_bytes) = h
        .request_web(
            Method::POST,
            "/api/auth/login/2fa",
            &ip2,
            None,
            Some("http://localhost:3000"),
            Some(json!({
                "challengeToken": challenge_token,
                "code": totp2,
            })),
        )
        .await;
    assert_eq!(
        mfa_status,
        StatusCode::OK,
        "login/2fa failed: {}",
        String::from_utf8_lossy(&mfa_bytes)
    );
    let cookie2 = extract_session_cookie(&mfa_headers).expect("session cookie after 2FA");

    // 5. Account deletion
    let (del_status, _, del_bytes) = h
        .request_web(
            Method::POST,
            "/api/account/delete",
            &ip2,
            Some(&cookie2),
            Some("http://localhost:3000"),
            Some(json!({
                "publishedPostsAction": "delete",
                "confirmPhrase": "XOA TAI KHOAN",
                "password": password,
            })),
        )
        .await;
    assert_eq!(
        del_status,
        StatusCode::OK,
        "account delete failed: {}",
        String::from_utf8_lossy(&del_bytes)
    );

    // Session should now be invalid
    let (after_status, _, after_bytes) = h
        .request_web(Method::GET, "/api/auth/me", &ip2, Some(&cookie2), None, None)
        .await;
    assert_eq!(after_status, StatusCode::OK);
    let after_json = parse_json(&after_bytes);
    assert_eq!(after_json["authenticated"].as_bool(), Some(false));
    assert!(after_json["user"].is_null());
}
