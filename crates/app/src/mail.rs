//! Pure-Rust async mailer supporting RFC 5321 SMTP over SMTPS (465),
//! STARTTLS (587) via `tokio-rustls` + `webpki-roots`, and plain TCP (dev/test),
//! with automatic fallback to the local JSON mail outbox (`state.config.outbox_dir`).

use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use chrono::Utc;
use rustls::RootCertStore;
use rustls_pki_types::ServerName;
use serde_json::json;
use tokio::fs;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, ReadBuf};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;
use uuid::Uuid;

use crate::state::AppState;

pub const DEFAULT_SYSTEM_NOTIFY_EMAIL: &str = "papham069@gmail.com";
const DEFAULT_MAIL_DRIVER: &str = "local-outbox";
const DEFAULT_SMTP_FROM: &str = "TripTracker <papham069@gmail.com>";
const DEFAULT_SMTP_PORT: u16 = 587;
const SMTP_TIMEOUT: Duration = Duration::from_secs(10);

static TLS_CONFIG: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SmtpTlsMode {
    Auto,
    StartTls,
    Smtps,
    None,
}

impl SmtpTlsMode {
    pub fn parse(raw: &str, port: u16) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "starttls" => Self::StartTls,
            "smtps" | "tls" | "ssl" => Self::Smtps,
            "none" | "plain" => Self::None,
            _ => {
                if port == 465 {
                    Self::Smtps
                } else if port == 587 {
                    Self::StartTls
                } else {
                    Self::Auto
                }
            }
        }
    }
}

#[allow(deprecated)]
fn build_rustls_config() -> Arc<rustls::ClientConfig> {
    TLS_CONFIG
        .get_or_init(|| {
            let mut roots = RootCertStore::empty();
            roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            let provider = Arc::new(rustls::crypto::ring::default_provider());
            let cfg = rustls::ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .expect("valid TLS protocol versions")
                .with_root_certificates(roots)
                .with_no_client_auth();
            Arc::new(cfg)
        })
        .clone()
}

enum SmtpStream {
    Plain(TcpStream),
    Tls(Box<tokio_rustls::client::TlsStream<TcpStream>>),
}

impl AsyncRead for SmtpStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_read(cx, buf),
            Self::Tls(s) => Pin::new(s).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for SmtpStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_write(cx, buf),
            Self::Tls(s) => Pin::new(s).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_flush(cx),
            Self::Tls(s) => Pin::new(s).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_shutdown(cx),
            Self::Tls(s) => Pin::new(s).poll_shutdown(cx),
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

pub fn configured_smtp_from() -> String {
    std::env::var("SMTP_FROM")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s.contains('@'))
        .unwrap_or_else(|| DEFAULT_SMTP_FROM.to_string())
}

pub fn system_notify_email() -> String {
    std::env::var("SYSTEM_NOTIFY_EMAIL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| is_valid_email_addr(s))
        .unwrap_or_else(|| DEFAULT_SYSTEM_NOTIFY_EMAIL.to_string())
}

pub fn system_email_notify_enabled() -> bool {
    match std::env::var("SYSTEM_NOTIFY_EMAIL_ENABLED") {
        Ok(val) => !matches!(
            val.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "off" | "no"
        ),
        Err(_) => true,
    }
}

pub fn is_valid_email_addr(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
        || trimmed.contains('<')
        || trimmed.contains('>')
    {
        return false;
    }
    let Some((local, domain)) = trimmed.split_once('@') else {
        return false;
    };
    !local.is_empty() && !domain.is_empty() && !domain.contains('@') && domain.contains('.')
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
    if addr.chars().any(|c| c.is_control()) {
        return String::new();
    }
    let cleaned = sanitize_header(addr);
    let candidate = if let (Some(start), Some(end)) = (cleaned.find('<'), cleaned.rfind('>'))
        && start + 1 < end
    {
        cleaned[start + 1..end].trim().to_string()
    } else {
        cleaned.replace(['<', '>'], "")
    };
    let filtered: String = candidate
        .chars()
        .filter(|c| !c.is_control() && !c.is_whitespace() && *c != '<' && *c != '>')
        .collect();
    if is_valid_email_addr(&filtered) {
        filtered
    } else {
        String::new()
    }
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

pub fn build_system_notify_email(
    kind: &str,
    title: &str,
    body: &str,
    action_url: &str,
) -> (String, String, String) {
    let clean_title = title.trim();
    let effective_title = if clean_title.is_empty() {
        "Thông báo hệ thống TripTracker".to_string()
    } else {
        clean_title.to_string()
    };
    let subject = sanitize_header(&format!("[TripTracker] {effective_title}"));
    let kind_label = match kind.trim() {
        "before_stop" => "Nhắc điểm dừng sắp tới",
        "departure" => "Nhắc giờ khởi hành",
        "test" => "Kiểm tra hệ thống thông báo",
        _ => "Thông báo lịch trình",
    };

    let text_body = format!(
        "[{kind_label}]\n{effective_title}\n\n{body}\n\nMở ứng dụng tại:\n{action_url}\n\n--\nTripTracker System Notifier ({DEFAULT_SYSTEM_NOTIFY_EMAIL})\n"
    );

    let esc_kind = escape_html(kind_label);
    let esc_title = escape_html(&effective_title);
    let esc_body = escape_html(body.trim());
    let esc_url = escape_html(action_url);
    let esc_sys = escape_html(DEFAULT_SYSTEM_NOTIFY_EMAIL);

    let html_body = format!(
        r#"<!DOCTYPE html>
<html lang="vi">
<head><meta charset="UTF-8"><title>{esc_title}</title></head>
<body style="margin:0;padding:24px;background:#f8fafc;font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',Roboto,sans-serif;color:#0f172a;">
  <div style="max-width:560px;margin:0 auto;background:#ffffff;border:1px solid #e2e8f0;border-radius:16px;padding:28px;">
    <p style="margin:0 0 8px;font-size:12px;font-weight:700;letter-spacing:0.06em;color:#0369a1;text-transform:uppercase;">TripTracker • {esc_kind}</p>
    <h1 style="margin:0 0 12px;font-size:20px;line-height:1.35;color:#0f172a;">{esc_title}</h1>
    <p style="margin:0 0 18px;font-size:15px;line-height:1.6;color:#334155;">{esc_body}</p>
    <div style="margin:22px 0;">
      <a href="{esc_url}" style="display:inline-block;padding:12px 22px;background:#0369a1;color:#ffffff;text-decoration:none;font-weight:600;font-size:15px;border-radius:10px;">Mở TripTracker</a>
    </div>
    <p style="margin:0 0 8px;font-size:13px;color:#64748b;">Hoặc mở trực tiếp liên kết sau:</p>
    <p style="margin:0 0 20px;font-size:13px;word-break:break-all;"><a href="{esc_url}" style="color:#0369a1;">{esc_url}</a></p>
    <hr style="border:none;border-top:1px solid #e2e8f0;margin:20px 0;"/>
    <p style="margin:0;font-size:12px;color:#94a3b8;">Thông báo tự động từ hệ thống TripTracker ({esc_sys}).</p>
  </div>
</body>
</html>"#
    );

    (subject, text_body, html_body)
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

async fn read_smtp_response<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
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

async fn smtp_send_cmd<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    reader: &mut BufReader<R>,
    writer: &mut W,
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

async fn upgrade_tcp_to_tls(tcp: TcpStream, host: &str) -> Result<SmtpStream, String> {
    let server_name = ServerName::try_from(host.to_string())
        .map_err(|_| format!("invalid TLS server name: {host}"))?;
    let connector = TlsConnector::from(build_rustls_config());
    let tls = connector
        .connect(server_name, tcp)
        .await
        .map_err(|e| format!("smtp TLS handshake failed: {e}"))?;
    Ok(SmtpStream::Tls(Box::new(tls)))
}

async fn smtp_authenticate<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    reader: &mut BufReader<R>,
    writer: &mut W,
    ehlo_caps: &str,
    user: &str,
    pass: &str,
) -> Result<(), String> {
    let caps_upper = ehlo_caps.to_ascii_uppercase();
    let prefer_plain = caps_upper.contains("PLAIN") || !caps_upper.contains("LOGIN");

    if prefer_plain {
        let plain = format!("\0{user}\0{pass}");
        let auth_cmd = format!("AUTH PLAIN {}", STANDARD.encode(plain.as_bytes()));
        let (code, _) = smtp_send_cmd(reader, writer, &auth_cmd).await?;
        if code == 235 {
            return Ok(());
        }
        if !caps_upper.contains("LOGIN") {
            return Err(format!("smtp AUTH PLAIN rejected ({code})"));
        }
    }

    let (code, _) = smtp_send_cmd(reader, writer, "AUTH LOGIN").await?;
    if code != 334 {
        return Err(format!("smtp AUTH LOGIN rejected ({code})"));
    }
    let (code, _) = smtp_send_cmd(reader, writer, &STANDARD.encode(user.as_bytes())).await?;
    if code != 334 {
        return Err(format!("smtp AUTH LOGIN username rejected ({code})"));
    }
    let (code, _) = smtp_send_cmd(reader, writer, &STANDARD.encode(pass.as_bytes())).await?;
    if code != 235 {
        return Err(format!("smtp AUTH LOGIN password rejected ({code})"));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn send_via_smtp(
    host: &str,
    port: u16,
    tls_mode: SmtpTlsMode,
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
        return Err("missing or invalid smtp envelope address".to_string());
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
        let tcp = TcpStream::connect((host, port))
            .await
            .map_err(|e| format!("smtp connect failed: {e}"))?;

        let mut stream = if tls_mode == SmtpTlsMode::Smtps {
            upgrade_tcp_to_tls(tcp, host).await?
        } else {
            SmtpStream::Plain(tcp)
        };

        let (read_half, mut write_half) = tokio::io::split(stream);
        let mut reader = BufReader::new(read_half);

        let (code, msg) = read_smtp_response(&mut reader).await?;
        if code != 220 {
            return Err(format!("smtp banner rejected ({code}): {msg}"));
        }

        let (code, mut ehlo_caps) =
            smtp_send_cmd(&mut reader, &mut write_half, "EHLO triptracker.local").await?;
        if code != 250 {
            return Err(format!("smtp EHLO rejected ({code}): {ehlo_caps}"));
        }

        let should_starttls = match tls_mode {
            SmtpTlsMode::StartTls => true,
            SmtpTlsMode::Auto => ehlo_caps.to_ascii_uppercase().contains("STARTTLS"),
            SmtpTlsMode::Smtps | SmtpTlsMode::None => false,
        };

        if should_starttls {
            let (code, msg) = smtp_send_cmd(&mut reader, &mut write_half, "STARTTLS").await?;
            if code != 220 {
                return Err(format!("smtp STARTTLS rejected ({code}): {msg}"));
            }
            let raw_read = reader.into_inner();
            let reunited = raw_read.unsplit(write_half);
            let SmtpStream::Plain(plain_tcp) = reunited else {
                return Err("smtp stream already encrypted".to_string());
            };
            stream = upgrade_tcp_to_tls(plain_tcp, host).await?;
            let (new_r, new_w) = tokio::io::split(stream);
            reader = BufReader::new(new_r);
            write_half = new_w;

            let (code, new_caps) =
                smtp_send_cmd(&mut reader, &mut write_half, "EHLO triptracker.local").await?;
            if code != 250 {
                return Err(format!(
                    "smtp post-STARTTLS EHLO rejected ({code}): {new_caps}"
                ));
            }
            ehlo_caps = new_caps;
        }

        if let (Some(u), Some(p)) = (user, pass)
            && !u.is_empty()
            && !p.is_empty()
        {
            smtp_authenticate(&mut reader, &mut write_half, &ehlo_caps, u, p).await?;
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
    .map_err(|_| format!("smtp operation timed out after {}s", SMTP_TIMEOUT.as_secs()))?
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

fn normalize_smtp_pass(host: &str, raw: &str) -> String {
    if host.eq_ignore_ascii_case("smtp.gmail.com") {
        raw.chars().filter(|c| !c.is_whitespace()).collect()
    } else {
        raw.to_string()
    }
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
    let from = configured_smtp_from();
    let smtp_host = std::env::var("SMTP_HOST")
        .ok()
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let smtp_port = std::env::var("SMTP_PORT")
        .ok()
        .and_then(|s| s.trim().parse::<u16>().ok())
        .filter(|&p| p > 0)
        .unwrap_or(DEFAULT_SMTP_PORT);
    let tls_mode_raw = std::env::var("SMTP_TLS_MODE").unwrap_or_default();
    let tls_mode = SmtpTlsMode::parse(&tls_mode_raw, smtp_port);
    let smtp_pass = std::env::var("SMTP_PASS")
        .ok()
        .map(|s| normalize_smtp_pass(&smtp_host, &s))
        .filter(|s| !s.is_empty());
    let smtp_user = std::env::var("SMTP_USER")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            if smtp_pass.is_some() {
                let env_from = extract_envelope_addr(&from);
                (!env_from.is_empty()).then_some(env_from)
            } else {
                None
            }
        });

    if driver == "smtp" && !smtp_host.is_empty() {
        if smtp_host.eq_ignore_ascii_case("smtp.gmail.com") && smtp_pass.is_none() {
            tracing::warn!(
                host = %smtp_host,
                "SMTP_PASS is empty for Gmail SMTP; falling back to local outbox"
            );
            write_local_outbox_email(&state.config.outbox_dir, &from, to, subject, text, html)
                .await?;
            return Ok(EmailDelivery::OutboxFallback);
        }

        match send_via_smtp(
            &smtp_host,
            smtp_port,
            tls_mode,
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
    use tokio::net::TcpListener;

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

    #[test]
    fn test_system_notify_email_default_and_builder_escapes_html() {
        assert_eq!(DEFAULT_SYSTEM_NOTIFY_EMAIL, "papham069@gmail.com");
        assert!(DEFAULT_SMTP_FROM.contains("papham069@gmail.com"));

        let (subject, text, html) = build_system_notify_email(
            "test",
            "Kiểm tra\r\nBCC: evil@example.com",
            "Nội dung <script>bad()</script>",
            "http://localhost:3000/trips",
        );
        assert!(!subject.contains('\r'));
        assert!(!subject.contains('\n'));
        assert!(text.contains("papham069@gmail.com"));
        assert!(html.contains("&lt;script&gt;bad()&lt;/script&gt;"));
        assert!(html.contains("http://localhost:3000/trips"));
    }

    #[test]
    fn test_sanitize_and_envelope_rejects_crlf_injection() {
        assert_eq!(
            extract_envelope_addr("TripTracker <papham069@gmail.com>"),
            "papham069@gmail.com"
        );
        assert_eq!(
            extract_envelope_addr("user@example.com\r\nRCPT TO:<evil@bad.com>"),
            ""
        );
        assert!(!is_valid_email_addr("bad email@example.com"));
        assert!(!is_valid_email_addr("missing-domain@localhost"));
        assert!(is_valid_email_addr("papham069@gmail.com"));
    }

    #[test]
    fn test_smtp_tls_mode_resolution() {
        assert_eq!(SmtpTlsMode::parse("", 465), SmtpTlsMode::Smtps);
        assert_eq!(SmtpTlsMode::parse("", 587), SmtpTlsMode::StartTls);
        assert_eq!(SmtpTlsMode::parse("", 1025), SmtpTlsMode::Auto);
        assert_eq!(SmtpTlsMode::parse("starttls", 2525), SmtpTlsMode::StartTls);
        assert_eq!(SmtpTlsMode::parse("smtps", 587), SmtpTlsMode::Smtps);
        assert_eq!(SmtpTlsMode::parse("none", 587), SmtpTlsMode::None);
    }

    #[tokio::test]
    async fn test_smtp_plain_delivery_against_mock_server() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind ephemeral port");
        let port = listener.local_addr().unwrap().port();

        let server = tokio::spawn(async move {
            let (sock, _) = listener.accept().await.expect("accept");
            let (r, mut w) = sock.into_split();
            let mut reader = BufReader::new(r);
            w.write_all(b"220 mock-smtp ready\r\n").await.unwrap();

            let mut seen_cmds = Vec::new();
            let mut line = String::new();
            loop {
                line.clear();
                let n = reader.read_line(&mut line).await.unwrap();
                if n == 0 {
                    break;
                }
                let cmd = line.trim_end_matches(['\r', '\n']).to_string();
                seen_cmds.push(cmd.clone());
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
                        reader.read_line(&mut line).await.unwrap();
                        if line == ".\r\n" {
                            break;
                        }
                    }
                    w.write_all(b"250 Queued\r\n").await.unwrap();
                } else if cmd == "QUIT" {
                    w.write_all(b"221 Bye\r\n").await.unwrap();
                    break;
                }
            }
            seen_cmds
        });

        send_via_smtp(
            "127.0.0.1",
            port,
            SmtpTlsMode::None,
            Some("papham069@gmail.com"),
            Some("app-pass"),
            DEFAULT_SMTP_FROM,
            DEFAULT_SYSTEM_NOTIFY_EMAIL,
            "[TripTracker] Test",
            "Hello",
            "<p>Hello</p>",
        )
        .await
        .expect("mock smtp delivery succeeds");

        let cmds = server.await.unwrap();
        assert!(cmds.iter().any(|c| c == "EHLO triptracker.local"));
        assert!(cmds.iter().any(|c| c.starts_with("AUTH PLAIN ")));
        assert!(cmds.iter().any(|c| c == "MAIL FROM:<papham069@gmail.com>"));
        assert!(cmds.iter().any(|c| c == "RCPT TO:<papham069@gmail.com>"));
        assert!(cmds.iter().any(|c| c == "DATA"));
        assert!(cmds.iter().any(|c| c == "QUIT"));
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

    #[test]
    fn test_normalize_smtp_pass_gmail_strips_spaces() {
        assert_eq!(
            normalize_smtp_pass("smtp.gmail.com", "abcd efgh ijkl mnop"),
            "abcdefghijklmnop"
        );
        assert_eq!(
            normalize_smtp_pass("SMTP.GMAIL.COM", "abcdefghijklmnop"),
            "abcdefghijklmnop"
        );
        assert_eq!(
            normalize_smtp_pass("smtp.mailtrap.io", "pass with spaces"),
            "pass with spaces"
        );
    }
}
