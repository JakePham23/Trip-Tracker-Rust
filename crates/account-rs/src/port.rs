//! The Rust port of `packages/shared/src/account.ts`.

#![forbid(unsafe_code)]

fn js_trim(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

/// Port of `isSafeAvatarUrl` (`packages/shared/src/account.ts:10`).
pub fn is_safe_avatar_url(raw_url: String) -> Result<bool, String> {
    let trimmed = js_trim(&raw_url);
    if trimmed.is_empty() || trimmed.encode_utf16().count() > 500 {
        return Ok(false);
    }
    if trimmed.starts_with("/api/media/") || trimmed.starts_with("/seed-images/") {
        return Ok(!trimmed.contains(".."));
    }
    let Ok(parsed) = url::Url::parse(trimmed) else {
        return Ok(false);
    };
    Ok(parsed.scheme() == "https"
        && parsed.username().is_empty()
        && parsed.password().unwrap_or("").is_empty())
}
