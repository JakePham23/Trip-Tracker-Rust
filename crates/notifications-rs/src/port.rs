//! The Rust port of `packages/shared/src/notifications.ts`.

#![forbid(unsafe_code)]

fn js_trim(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

fn parse_ipv4_first_two_octets(host: &str) -> Option<(u16, u16)> {
    let mut parts = host.split('.');
    let p1 = parts.next()?;
    let p2 = parts.next()?;
    let p3 = parts.next()?;
    let p4 = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    for p in [p1, p2, p3, p4] {
        if p.is_empty() || p.len() > 3 || !p.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
    }
    let a = p1.parse::<u16>().ok()?;
    let b = p2.parse::<u16>().ok()?;
    Some((a, b))
}

/// Port of `isSafeWebPushEndpoint` (`packages/shared/src/notifications.ts:262`).
pub fn is_safe_web_push_endpoint(raw_url: String) -> Result<bool, String> {
    let trimmed = js_trim(&raw_url);
    if trimmed.is_empty() || trimmed.encode_utf16().count() > 2048 {
        return Ok(false);
    }

    let Ok(parsed) = url::Url::parse(trimmed) else {
        return Ok(false);
    };

    if parsed.scheme() != "https" {
        return Ok(false);
    }
    if !parsed.username().is_empty() || parsed.password().is_some_and(|p| !p.is_empty()) {
        return Ok(false);
    }

    let Some(raw_host) = parsed.host_str() else {
        return Ok(false);
    };
    let lower = raw_host.to_ascii_lowercase();
    let host = lower
        .strip_prefix('[')
        .unwrap_or(&lower)
        .strip_suffix(']')
        .unwrap_or(lower.strip_prefix('[').unwrap_or(&lower));

    if host.is_empty()
        || host == "localhost"
        || host.ends_with(".localhost")
        || host.ends_with(".local")
    {
        return Ok(false);
    }

    if host == "::1"
        || host == "::"
        || (host.contains(':')
            && (host.starts_with("fc") || host.starts_with("fd") || host.starts_with("fe80")))
    {
        return Ok(false);
    }

    if let Some((a, b)) = parse_ipv4_first_two_octets(host) {
        if a == 0 || a == 10 || a == 127 {
            return Ok(false);
        }
        if a == 169 && b == 254 {
            return Ok(false);
        }
        if a == 172 && (16..=31).contains(&b) {
            return Ok(false);
        }
        if a == 192 && b == 168 {
            return Ok(false);
        }
        if a == 100 && (64..=127).contains(&b) {
            return Ok(false);
        }
    }

    Ok(host.contains('.'))
}
