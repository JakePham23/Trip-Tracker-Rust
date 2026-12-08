//! Zero-dependency async mailer supporting RFC 5321 plain SMTP with automatic
//! fallback to the local JSON mail outbox (`state.config.outbox_dir`).

use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use chrono::Utc;
use serde_json::json;
use tokio::fs;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::time::timeout;
use uuid::Uuid;

use crate::state::AppState;

const DEFAULT_MAIL_DRIVER: &str = "local-outbox";
const DEFAULT_SMTP_FROM: &str = "TripTracker <noreply@trip-tracker.site>";
const DEFAULT_SMTP_PORT: u16 = 587;
const SMTP_TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmailDelivery {
    Smtp,
    LocalOutbox,
    OutboxFallback,
}

impl EmailDelivery {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Smtp => "smtp",
            Self::LocalOutbox => "local-outbox",
            Self::OutboxFallback => "outbox-fallback",
        }
    }
}

pub fn configured_mail_driver() -> &'static str {
    let driver = std::env::var("MAIL_DRIVER")
        .ok()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_MAIL_DRIVER.to_string());
    let host = std::env::var("SMTP_HOST")
        .ok()
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    if driver == "smtp" && !host.is_empty() {
        "smtp"
    } else {
        "local-outbox"
    }
}

pub fn escape_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn sanitize_header(input: &str) -> String {
    input
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .trim()
        .to_string()
}

fn extract_envelope_addr(addr: &str) -> String {
    let cleaned = sanitize_header(addr);
    let candidate = if let (Some(start), Some(end)) = (cleaned.find('<'), cleaned.rfind('>'))
        && start + 1 < end
    {
        cleaned[start + 1..end].trim().to_string()
    } else {
        cleaned.replace(['<', '>'], "")
    };
    candidate
        .chars()
        .filter(|c| !c.is_control() && !c.is_whitespace() && *c != '<' && *c != '>')
        .collect()
}

fn encode_header_utf8(value: &str) -> String {
    let clean = sanitize_header(value);
    if clean.is_ascii() {
        clean
    } else {
        format!("=?UTF-8?B?{}?=", STANDARD.encode(clean.as_bytes()))
    }
}

fn dot_stuff_crlf(input: &str) -> String {
    let normalized = input.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = String::with_capacity(normalized.len() + 32);
    for (idx, line) in normalized.split('\n').enumerate() {
        if idx > 0 {
            out.push_str("\r\n");
        }
        if line.starts_with('.') {
            out.push('.');
        }
        out.push_str(line);
    }
    out
}

pub fn build_trip_notify_email(
    trip_name: &str,
    actor_name: &str,
    title: &str,
    change_summary: &str,
    custom_message: Option<&str>,
    trip_url: &str,
) -> (String, String, String) {
    let trimmed_title = title.trim();
    let effective_title = if trimmed_title.is_empty() {
        format!("Cập nhật lịch trình: {trip_name}")
    } else {
        trimmed_title.to_string()
    };
    let subject = sanitize_header(&format!("[TripTracker] {effective_title}"));

    let trimmed_msg = custom_message.map(str::trim).filter(|s| !s.is_empty());

    let mut text_body = format!(
        "{effective_title}\n\n{actor_name} {change_summary} trong chuyến đi \"{trip_name}\".\n"
    );
    if let Some(msg) = trimmed_msg {
        text_body.push_str(&format!("\nLời nhắn từ {actor_name}:\n\"{msg}\"\n"));
    }
    text_body.push_str(&format!(
        "\nXem chi tiết lịch trình tại:\n{trip_url}\n\n--\nTripTracker - Lên lịch trình và đồng hành cùng nhóm bạn\n"
    ));

    let esc_title = escape_html(&effective_title);
    let esc_trip = escape_html(trip_name);
    let esc_actor = escape_html(actor_name);
    let esc_summary = escape_html(change_summary);
    let esc_url = escape_html(trip_url);

    let message_block = if let Some(msg) = trimmed_msg {
        let esc_msg = escape_html(msg);
        format!(
            r#"<div style="margin:16px 0;padding:14px 16px;background:#f8fafc;border-left:4px solid #0369a1;border-radius:8px;color:#0f172a;font-size:15px;line-height:1.5;"><strong>Lời nhắn từ {esc_actor}:</strong><br/>&ldquo;{esc_msg}&rdquo;</div>"#
        )
    } else {
        String::new()
    };

    let html_body = format!(
        r#"<!DOCTYPE html>
<html lang="vi">
<head><meta charset="UTF-8"><title>{esc_title}</title></head>
<body style="margin:0;padding:24px;background:#f8fafc;font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',Roboto,sans-serif;color:#0f172a;">
  <div style="max-width:560px;margin:0 auto;background:#ffffff;border:1px solid #e2e8f0;border-radius:14px;padding:28px;">
    <p style="margin:0 0 8px;font-size:12px;font-weight:700;letter-spacing:0.06em;color:#0369a1;text-transform:uppercase;">TripTracker</p>
    <h1 style="margin:0 0 12px;font-size:20px;line-height:1.35;color:#0f172a;">{esc_title}</h1>
    <p style="margin:0 0 12px;font-size:15px;line-height:1.6;color:#334155;">
      <strong>{esc_actor}</strong> {esc_summary} trong chuyến đi <strong>{esc_trip}</strong>.
    </p>
    {message_block}
    <div style="margin:24px 0 20px;">
      <a href="{esc_url}" style="display:inline-block;padding:12px 22px;background:#0369a1;color:#ffffff;text-decoration:none;font-weight:600;font-size:15px;border-radius:10px;">Xem lịch trình chuyến đi</a>
    </div>
    <p style="margin:0 0 8px;font-size:13px;color:#64748b;">Hoặc mở trực tiếp liên kết sau:</p>
    <p style="margin:0 0 20px;font-size:13px;word-break:break-all;">
      <a href="{esc_url}" style="color:#0369a1;">{esc_url}</a>
    </p>
    <hr style="border:none;border-top:1px solid #e2e8f0;margin:20px 0;"/>
    <p style="margin:0;font-size:12px;color:#94a3b8;">Bạn nhận được email này vì đang là thành viên nhận thông báo của chuyến đi trên TripTracker.</p>
  </div>
</body>
</html>"#
    );

    (subject, text_body, html_body)
}

async fn read_smtp_response(
    reader: &mut BufReader<tokio::net::tcp::ReadHalf<'_>>,
) -> Result<(u16, String), String> {
    let mut full = String::new();
    let mut code = 0u16;
    loop {
        let mut line = String::new();
        let n = reader
            .read_line(&mut line)
            .await
            .map_err(|e| format!("smtp read error: {e}"))?;
        if n == 0 {
            return Err("smtp connection closed unexpectedly".to_string());
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.len() >= 3 {
            code = trimmed[..3]
                .parse::<u16>()
                .map_err(|_| format!("invalid smtp status line: {trimmed}"))?;
        }
        if !full.is_empty() {
            full.push('\n');
        }
        full.push_str(trimmed);
        let is_multiline = trimmed.as_bytes().get(3) == Some(&b'-');
        if !is_multiline {
            break;
        }
    }
    Ok((code, full))
}

async fn smtp_send_cmd(
    reader: &mut BufReader<tokio::net::tcp::ReadHalf<'_>>,
    writer: &mut tokio::net::tcp::WriteHalf<'_>,
    cmd: &str,
) -> Result<(u16, String), String> {
    writer
        .write_all(cmd.as_bytes())
        .await
        .map_err(|e| format!("smtp write error: {e}"))?;
    writer
        .write_all(b"\r\n")
        .await
        .map_err(|e| format!("smtp write error: {e}"))?;
    writer
        .flush()
        .await
        .map_err(|e| format!("smtp flush error: {e}"))?;
    read_smtp_response(reader).await
}

#[allow(clippy::too_many_arguments)]
async fn send_via_smtp(
    host: &str,
    port: u16,
    user: Option<&str>,
    pass: Option<&str>,
    from: &str,
    to: &str,
    subject: &str,
    text: &str,
    html: &str,
) -> Result<(), String> {
    let from_envelope = extract_envelope_addr(from);
    let to_envelope = extract_envelope_addr(to);
    if from_envelope.is_empty() || to_envelope.is_empty() {
        return Err("missing smtp envelope address".to_string());
    }

    let boundary = format!("tt-alt-{}", Uuid::new_v4().simple());
    let encoded_subject = encode_header_utf8(subject);
    let date_header = Utc::now().to_rfc2822();
    let mime = format!(
        "From: {}\r\nTo: {}\r\nSubject: {}\r\nDate: {}\r\nMIME-Version: 1.0\r\nContent-Type: multipart/alternative; boundary=\"{}\"\r\n\r\n--{}\r\nContent-Type: text/plain; charset=UTF-8\r\nContent-Transfer-Encoding: 8bit\r\n\r\n{}\r\n--{}\r\nContent-Type: text/html; charset=UTF-8\r\nContent-Transfer-Encoding: 8bit\r\n\r\n{}\r\n--{}--",
        sanitize_header(from),
        sanitize_header(to),
        encoded_subject,
        date_header,
        boundary,
        boundary,
        text,
        boundary,
        html,
        boundary,
    );
    let stuffed_data = format!("{}\r\n.\r\n", dot_stuff_crlf(&mime));

    timeout(SMTP_TIMEOUT, async {
        let mut stream = TcpStream::connect((host, port))
            .await
            .map_err(|e| format!("smtp connect failed: {e}"))?;
        let (read_half, mut write_half) = stream.split();
        let mut reader = BufReader::new(read_half);

        let (code, msg) = read_smtp_response(&mut reader).await?;
        if code != 220 {
            return Err(format!("smtp banner rejected ({code}): {msg}"));
        }

        let (code, msg) =
            smtp_send_cmd(&mut reader, &mut write_half, "EHLO triptracker.local").await?;
        if code != 250 {
            return Err(format!("smtp EHLO rejected ({code}): {msg}"));
        }

        if let (Some(u), Some(p)) = (user, pass)
            && !u.is_empty()
            && !p.is_empty()
        {
            let plain = format!("\0{u}\0{p}");
            let auth_cmd = format!("AUTH PLAIN {}", STANDARD.encode(plain.as_bytes()));
            let (code, _) = smtp_send_cmd(&mut reader, &mut write_half, &auth_cmd).await?;
            if code != 235 {
                return Err(format!("smtp AUTH PLAIN rejected ({code})"));
            }
        }

        let (code, msg) = smtp_send_cmd(
            &mut reader,
            &mut write_half,
            &format!("MAIL FROM:<{from_envelope}>"),
        )
        .await?;
        if code != 250 {
            return Err(format!("smtp MAIL FROM rejected ({code}): {msg}"));
        }

        let (code, msg) = smtp_send_cmd(
            &mut reader,
            &mut write_half,
            &format!("RCPT TO:<{to_envelope}>"),
        )
        .await?;
        if code != 250 && code != 251 {
            return Err(format!("smtp RCPT TO rejected ({code}): {msg}"));
        }

        let (code, msg) = smtp_send_cmd(&mut reader, &mut write_half, "DATA").await?;
        if code != 354 {
            return Err(format!("smtp DATA rejected ({code}): {msg}"));
        }

        write_half
            .write_all(stuffed_data.as_bytes())
            .await
            .map_err(|e| format!("smtp body write error: {e}"))?;
        write_half
            .flush()
            .await
            .map_err(|e| format!("smtp body flush error: {e}"))?;

        let (code, msg) = read_smtp_response(&mut reader).await?;
        if code != 250 {
            return Err(format!("smtp message rejected ({code}): {msg}"));
        }

        let _ = smtp_send_cmd(&mut reader, &mut write_half, "QUIT").await;
        Ok(())
    })
    .await
    .map_err(|_| "smtp operation timed out after 8s".to_string())?
}

pub async fn write_local_outbox_email(
    outbox_dir: &Path,
    from: &str,
    to: &str,
    subject: &str,
    text: &str,
    html: &str,
) -> Result<PathBuf, String> {
    fs::create_dir_all(outbox_dir)
        .await
        .map_err(|e| format!("create outbox dir failed: {e}"))?;
    let id = Uuid::new_v4().to_string();
    let ts_ms = Utc::now().timestamp_millis();
    let file_path = outbox_dir.join(format!("{ts_ms}-{id}.json"));
    let record = json!({
        "id": id,
        "from": from,
        "to": to,
        "subject": subject,
        "text": text,
        "html": html,
        "sentAt": Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
    });
    let serialized = serde_json::to_string_pretty(&record)
        .map_err(|e| format!("serialize outbox email failed: {e}"))?;
    fs::write(&file_path, serialized)
        .await
        .map_err(|e| format!("write outbox email failed: {e}"))?;
    Ok(file_path)
}

pub async fn send_email(
    state: &AppState,
    to: &str,
    subject: &str,
    text: &str,
    html: &str,
) -> Result<EmailDelivery, String> {
    let driver = std::env::var("MAIL_DRIVER")
        .ok()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_MAIL_DRIVER.to_string());
    let from = std::env::var("SMTP_FROM")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_SMTP_FROM.to_string());
    let smtp_host = std::env::var("SMTP_HOST")
        .ok()
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let smtp_port = std::env::var("SMTP_PORT")
        .ok()
        .and_then(|s| s.trim().parse::<u16>().ok())
        .filter(|&p| p > 0)
        .unwrap_or(DEFAULT_SMTP_PORT);
    let smtp_user = std::env::var("SMTP_USER")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let smtp_pass = std::env::var("SMTP_PASS").ok().filter(|s| !s.is_empty());

    if driver == "smtp" && !smtp_host.is_empty() {
        match send_via_smtp(
            &smtp_host,
            smtp_port,
            smtp_user.as_deref(),
            smtp_pass.as_deref(),
            &from,
            to,
            subject,
            text,
            html,
        )
        .await
        {
            Ok(()) => return Ok(EmailDelivery::Smtp),
            Err(err) => {
                tracing::warn!(
                    host = %smtp_host,
                    port = smtp_port,
                    error = %err,
                    "smtp delivery failed; falling back to local outbox"
                );
                write_local_outbox_email(&state.config.outbox_dir, &from, to, subject, text, html)
                    .await?;
                return Ok(EmailDelivery::OutboxFallback);
            }
        }
    }

    write_local_outbox_email(&state.config.outbox_dir, &from, to, subject, text, html).await?;
    Ok(EmailDelivery::LocalOutbox)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_build_trip_notify_email_contains_url_and_escapes_html() {
        let trip_url = "https://trip-tracker.site/trips/trip-123";
        let (subject, text, html) = build_trip_notify_email(
            "Đà Lạt <script>alert(1)</script>",
            "Minh & \"An\"",
            "Đổi giờ khởi hành",
            "đã cập nhật lịch trình",
            Some("Nhớ mang áo ấm <img src=x onerror=alert(2)>"),
            trip_url,
        );

        assert!(subject.contains("[TripTracker]"));
        assert!(subject.contains("Đổi giờ khởi hành"));
        assert!(text.contains(trip_url));
        assert!(text.contains("Nhớ mang áo ấm"));
        assert!(html.contains(trip_url));
        assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
        assert!(html.contains("Minh &amp; &quot;An&quot;"));
        assert!(html.contains("&lt;img src=x onerror=alert(2)&gt;"));
        assert!(!html.contains("<script>"));
        assert!(!html.contains("<img src=x"));
    }

    #[tokio::test]
    async fn test_write_local_outbox_email_file() {
        let dir = std::env::temp_dir().join(format!("tt-mail-test-{}", Uuid::new_v4()));
        let path = write_local_outbox_email(
            &dir,
            DEFAULT_SMTP_FROM,
            "traveler@example.com",
            "[TripTracker] Cập nhật lịch trình",
            "Nội dung thuần",
            "<p>Nội dung HTML</p>",
        )
        .await
        .expect("should write outbox file");

        assert!(path.exists());
        let raw = fs::read_to_string(&path).await.expect("should read file");
        let parsed: serde_json::Value =
            serde_json::from_str(&raw).expect("should parse valid json");
        assert_eq!(parsed["to"], "traveler@example.com");
        assert_eq!(parsed["from"], DEFAULT_SMTP_FROM);
        assert_eq!(parsed["subject"], "[TripTracker] Cập nhật lịch trình");
        assert_eq!(parsed["text"], "Nội dung thuần");
        assert_eq!(parsed["html"], "<p>Nội dung HTML</p>");
        assert!(parsed["id"].as_str().is_some_and(|s| !s.is_empty()));
        assert!(parsed["sentAt"].as_str().is_some_and(|s| !s.is_empty()));

        let _ = fs::remove_dir_all(&dir).await;
    }
}
