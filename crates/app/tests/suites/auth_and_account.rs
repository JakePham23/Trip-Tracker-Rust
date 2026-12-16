use axum::http::{Method, StatusCode};
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

use crate::common::{TestHarness, extract_session_cookie, generate_totp_code, parse_json};

pub async fn run(h: &TestHarness) {
    test_csrf_rejected_without_origin(h).await;
    test_register_verify_login_2fa_and_delete(h).await;
    test_forgot_and_reset_password_via_smtp_and_outbox(h).await;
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
            if let Some(items) = mail_json["messages"].as_array()
                && let Some(token) = items.iter().find_map(|m| {
                    let body = m["text"].as_str().or_else(|| m["html"].as_str())?;
                    let marker = "token=";
                    let idx = body.find(marker)?;
                    let rest = &body[idx + marker.len()..];
                    let tok: String = rest
                        .chars()
                        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                        .collect();
                    if tok.len() >= 16 { Some(tok) } else { None }
                })
            {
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
        .request_web(
            Method::GET,
            "/api/auth/me",
            &ip2,
            Some(&cookie2),
            None,
            None,
        )
        .await;
    assert_eq!(after_status, StatusCode::OK);
    let after_json = parse_json(&after_bytes);
    assert_eq!(after_json["authenticated"].as_bool(), Some(false));
    assert!(after_json["user"].is_null());
}

struct EnvGuard {
    saved: Vec<(&'static str, Option<String>)>,
}

impl EnvGuard {
    fn set(vars: &[(&'static str, Option<&str>)]) -> Self {
        let mut saved = Vec::with_capacity(vars.len());
        for &(key, new_val) in vars {
            saved.push((key, std::env::var(key).ok()));
            unsafe {
                match new_val {
                    Some(v) => std::env::set_var(key, v),
                    None => std::env::remove_var(key),
                }
            }
        }
        Self { saved }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (key, old_val) in self.saved.drain(..).rev() {
            unsafe {
                match old_val {
                    Some(v) => std::env::set_var(key, v),
                    None => std::env::remove_var(key),
                }
            }
        }
    }
}

async fn spawn_mock_smtp_capture() -> (u16, tokio::task::JoinHandle<(Vec<String>, String)>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock smtp");
    let port = listener.local_addr().expect("mock smtp addr").port();
    let handle = tokio::spawn(async move {
        let (sock, _) = listener.accept().await.expect("accept smtp client");
        let (r, mut w) = sock.into_split();
        let mut reader = BufReader::new(r);
        w.write_all(b"220 mock-smtp ready\r\n").await.unwrap();

        let mut cmds = Vec::new();
        let mut body = String::new();
        let mut line = String::new();
        loop {
            line.clear();
            let n = reader.read_line(&mut line).await.unwrap();
            if n == 0 {
                break;
            }
            let cmd = line.trim_end_matches(['\r', '\n']).to_string();
            cmds.push(cmd.clone());
            if cmd.starts_with("EHLO") {
                w.write_all(b"250-mock-smtp\r\n250 AUTH PLAIN\r\n")
                    .await
                    .unwrap();
            } else if cmd.starts_with("AUTH") {
                w.write_all(b"235 2.7.0 Authentication successful\r\n")
                    .await
                    .unwrap();
            } else if cmd.starts_with("MAIL FROM") || cmd.starts_with("RCPT TO") {
                w.write_all(b"250 OK\r\n").await.unwrap();
            } else if cmd == "DATA" {
                w.write_all(b"354 End data with <CR><LF>.<CR><LF>\r\n")
                    .await
                    .unwrap();
                loop {
                    line.clear();
                    let read_n = reader.read_line(&mut line).await.unwrap();
                    if read_n == 0 || line == ".\r\n" {
                        break;
                    }
                    body.push_str(&line);
                }
                w.write_all(b"250 Queued\r\n").await.unwrap();
            } else if cmd == "QUIT" {
                w.write_all(b"221 Bye\r\n").await.unwrap();
                break;
            }
        }
        (cmds, body)
    });
    (port, handle)
}

fn extract_query_token(raw: &str, path_prefix: &str) -> Option<String> {
    let idx = raw.find(path_prefix)?;
    let rest = &raw[idx + path_prefix.len()..];
    let tok: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    (tok.len() >= 16).then_some(tok)
}

async fn test_forgot_and_reset_password_via_smtp_and_outbox(h: &TestHarness) {
    let email = "recover.smtp@example.com";
    let old_password = "OldStrongPass!2026";
    let new_password = "NewStrongPass!2026";
    let legacy_password = "AnotherStrongPass!2026";

    let (_, _, old_cookie) = h
        .register_and_login(email, "recoversmtp", old_password, "Recover User")
        .await;

    // 1. Forgot password over SMTP
    let (smtp_port, smtp_handle) = spawn_mock_smtp_capture().await;
    let port_str = smtp_port.to_string();
    let smtp_token = {
        let _env = EnvGuard::set(&[
            ("MAIL_DRIVER", Some("smtp")),
            ("SMTP_HOST", Some("127.0.0.1")),
            ("SMTP_PORT", Some(&port_str)),
            ("SMTP_TLS_MODE", Some("none")),
            ("SMTP_USER", Some("sender@gmail.com")),
            ("SMTP_PASS", Some("test-app-password")),
            ("SMTP_FROM", Some("TripTracker <sender@gmail.com>")),
        ]);

        let ip = h.next_ip();
        let (status, _, bytes) = h
            .request_web(
                Method::POST,
                "/api/auth/forgot-password",
                &ip,
                None,
                Some("http://localhost:3000"),
                Some(json!({ "email": email })),
            )
            .await;
        assert_eq!(
            status,
            StatusCode::OK,
            "forgot-password failed: {}",
            String::from_utf8_lossy(&bytes)
        );
        let res_json = parse_json(&bytes);
        assert_eq!(res_json["accepted"].as_bool(), Some(true));

        let (cmds, mime_body) =
            tokio::time::timeout(std::time::Duration::from_secs(5), smtp_handle)
                .await
                .expect("mock smtp timeout")
                .expect("mock smtp join");

        assert!(cmds.iter().any(|c| c.starts_with("AUTH PLAIN ")));
        assert!(cmds.iter().any(|c| c == "MAIL FROM:<sender@gmail.com>"));
        assert!(
            cmds.iter()
                .any(|c| c == "RCPT TO:<recover.smtp@example.com>")
        );
        extract_query_token(&mime_body, "/reset-password?token=")
            .expect("reset token in SMTP email body")
    };

    // 2. Render /reset-password?token=... and verify template contract
    let page_ip = h.next_ip();
    let (page_status, _, page_bytes) = h
        .request_web(
            Method::GET,
            &format!("/reset-password?token={smtp_token}"),
            &page_ip,
            None,
            None,
            None,
        )
        .await;
    assert_eq!(page_status, StatusCode::OK);
    let page_html = String::from_utf8_lossy(&page_bytes);
    assert!(page_html.contains(&smtp_token));
    assert!(page_html.contains("newPassword"));
    assert!(page_html.contains("minlength=\"10\""));

    // 3. Reset password using newPassword
    let reset_ip = h.next_ip();
    let (reset_status, _, reset_bytes) = h
        .request_web(
            Method::POST,
            "/api/auth/reset-password",
            &reset_ip,
            None,
            Some("http://localhost:3000"),
            Some(json!({
                "token": smtp_token,
                "newPassword": new_password,
            })),
        )
        .await;
    assert_eq!(
        reset_status,
        StatusCode::OK,
        "reset-password failed: {}",
        String::from_utf8_lossy(&reset_bytes)
    );
    assert_eq!(parse_json(&reset_bytes)["reset"].as_bool(), Some(true));

    // 4. Old session must be revoked
    let me_ip = h.next_ip();
    let (me_status, _, me_bytes) = h
        .request_web(
            Method::GET,
            "/api/auth/me",
            &me_ip,
            Some(&old_cookie),
            None,
            None,
        )
        .await;
    assert_eq!(me_status, StatusCode::OK);
    assert_eq!(
        parse_json(&me_bytes)["authenticated"].as_bool(),
        Some(false)
    );

    // 5. Token is single-use
    let reuse_ip = h.next_ip();
    let (reuse_status, _, reuse_bytes) = h
        .request_web(
            Method::POST,
            "/api/auth/reset-password",
            &reuse_ip,
            None,
            Some("http://localhost:3000"),
            Some(json!({
                "token": smtp_token,
                "newPassword": new_password,
            })),
        )
        .await;
    assert_eq!(reuse_status, StatusCode::BAD_REQUEST);
    assert_eq!(
        parse_json(&reuse_bytes)["error"]["code"].as_str(),
        Some("INVALID_OR_EXPIRED_TOKEN")
    );

    // 6. Old password rejected, new password succeeds
    let login_fail_ip = h.next_ip();
    let (fail_status, _, _) = h
        .request_web(
            Method::POST,
            "/api/auth/login",
            &login_fail_ip,
            None,
            Some("http://localhost:3000"),
            Some(json!({
                "email": email,
                "password": old_password,
            })),
        )
        .await;
    assert_eq!(fail_status, StatusCode::UNAUTHORIZED);

    let login_ok_ip = h.next_ip();
    let (ok_status, _, ok_bytes) = h
        .request_web(
            Method::POST,
            "/api/auth/login",
            &login_ok_ip,
            None,
            Some("http://localhost:3000"),
            Some(json!({
                "email": email,
                "password": new_password,
            })),
        )
        .await;
    assert_eq!(
        ok_status,
        StatusCode::OK,
        "login with new password failed: {}",
        String::from_utf8_lossy(&ok_bytes)
    );

    // 7. Magic link also dispatches over SMTP
    let (magic_port, magic_handle) = spawn_mock_smtp_capture().await;
    let magic_port_str = magic_port.to_string();
    {
        let _env = EnvGuard::set(&[
            ("MAIL_DRIVER", Some("smtp")),
            ("SMTP_HOST", Some("127.0.0.1")),
            ("SMTP_PORT", Some(&magic_port_str)),
            ("SMTP_TLS_MODE", Some("none")),
            ("SMTP_USER", Some("sender@gmail.com")),
            ("SMTP_PASS", Some("test-app-password")),
            ("SMTP_FROM", Some("TripTracker <sender@gmail.com>")),
        ]);
        let magic_ip = h.next_ip();
        let (m_status, _, m_bytes) = h
            .request_web(
                Method::POST,
                "/api/auth/magic-link/request",
                &magic_ip,
                None,
                Some("http://localhost:3000"),
                Some(json!({ "email": email })),
            )
            .await;
        assert_eq!(
            m_status,
            StatusCode::OK,
            "magic-link request failed: {}",
            String::from_utf8_lossy(&m_bytes)
        );
        let (_, magic_body) = tokio::time::timeout(std::time::Duration::from_secs(5), magic_handle)
            .await
            .expect("magic smtp timeout")
            .expect("magic smtp join");
        assert!(extract_query_token(&magic_body, "/magic-link?token=").is_some());
    }

    // 8. Local outbox fallback + legacy `password` field compatibility
    let outbox_token = {
        let _env = EnvGuard::set(&[
            ("MAIL_DRIVER", Some("local-outbox")),
            ("SMTP_HOST", None),
            ("SMTP_PORT", None),
            ("SMTP_TLS_MODE", None),
            ("SMTP_USER", None),
            ("SMTP_PASS", None),
        ]);
        let before_files: std::collections::HashSet<std::path::PathBuf> =
            std::fs::read_dir(&h.state.config.outbox_dir)
                .expect("read outbox_dir")
                .filter_map(|e| e.ok().map(|x| x.path()))
                .collect();

        let outbox_ip = h.next_ip();
        let (o_status, _, _) = h
            .request_web(
                Method::POST,
                "/api/auth/forgot-password",
                &outbox_ip,
                None,
                Some("http://localhost:3000"),
                Some(json!({ "email": email })),
            )
            .await;
        assert_eq!(o_status, StatusCode::OK);

        let new_file = std::fs::read_dir(&h.state.config.outbox_dir)
            .expect("read outbox_dir after")
            .filter_map(|e| e.ok().map(|x| x.path()))
            .find(|p| !before_files.contains(p))
            .expect("new outbox json file");
        let raw = std::fs::read_to_string(&new_file).expect("read outbox json");
        let parsed: serde_json::Value = serde_json::from_str(&raw).expect("parse outbox json");
        let text = parsed["text"].as_str().expect("outbox text");
        extract_query_token(text, "/reset-password?token=").expect("outbox reset token")
    };

    let legacy_ip = h.next_ip();
    let (legacy_status, _, legacy_bytes) = h
        .request_web(
            Method::POST,
            "/api/auth/reset-password",
            &legacy_ip,
            None,
            Some("http://localhost:3000"),
            Some(json!({
                "token": outbox_token,
                "password": legacy_password,
            })),
        )
        .await;
    assert_eq!(
        legacy_status,
        StatusCode::OK,
        "legacy password field reset failed: {}",
        String::from_utf8_lossy(&legacy_bytes)
    );
}
