//! The Rust port of `packages/shared/src/explore.ts`.

#![forbid(unsafe_code)]

use std::sync::OnceLock;

use base64::Engine as _;
use regex::Regex;

use crate::js;

fn js_trim(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

fn is_entity_id(input: &str) -> bool {
    let bytes = input.as_bytes();
    if bytes.len() < 2 || bytes.len() > 120 {
        return false;
    }
    bytes[0].is_ascii_alphanumeric()
        && bytes[1..]
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Port of `isPostId` (`packages/shared/src/explore.ts:27`).
pub fn is_post_id(input: String) -> Result<bool, String> {
    Ok(is_entity_id(&input))
}

/// Port of `isTripId` (`packages/shared/src/explore.ts:31`).
pub fn is_trip_id(input: String) -> Result<bool, String> {
    Ok(is_entity_id(&input))
}

/// Port of `isPlaceId` (`packages/shared/src/explore.ts:35`).
pub fn is_place_id(input: String) -> Result<bool, String> {
    Ok(is_entity_id(&input))
}

/// Port of `isRegionId` (`packages/shared/src/explore.ts:39`).
pub fn is_region_id(input: String) -> Result<bool, String> {
    Ok(is_entity_id(&input))
}

fn is_leap_year(year: u32) -> bool {
    year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400))
}

fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Matches Zod's default `z.string().datetime()` (ISO-8601 UTC with `T` and `Z`, no offset).
fn is_zod_utc_datetime(s: &str) -> bool {
    let bytes = s.as_bytes();
    // Minimum length: YYYY-MM-DDTHH:mmZ (17 bytes)
    if bytes.len() < 17 || !bytes.ends_with(b"Z") {
        return false;
    }
    if bytes[4] != b'-' || bytes[7] != b'-' || bytes[10] != b'T' || bytes[13] != b':' {
        return false;
    }
    let parse_digits = |slice: &[u8]| -> Option<u32> {
        if !slice.iter().all(u8::is_ascii_digit) {
            return None;
        }
        std::str::from_utf8(slice).ok()?.parse::<u32>().ok()
    };

    let Some(year) = parse_digits(&bytes[0..4]) else {
        return false;
    };
    let Some(month) = parse_digits(&bytes[5..7]) else {
        return false;
    };
    let Some(day) = parse_digits(&bytes[8..10]) else {
        return false;
    };
    let Some(hour) = parse_digits(&bytes[11..13]) else {
        return false;
    };
    let Some(minute) = parse_digits(&bytes[14..16]) else {
        return false;
    };

    if !(1..=12).contains(&month) || day == 0 || day > days_in_month(year, month) {
        return false;
    }
    if hour > 23 || minute > 59 {
        return false;
    }

    let rest = &bytes[16..bytes.len() - 1];
    if rest.is_empty() {
        return true;
    }
    if rest.len() < 3 || rest[0] != b':' {
        return false;
    }
    let Some(second) = parse_digits(&rest[1..3]) else {
        return false;
    };
    if second > 59 {
        return false;
    }
    let frac = &rest[3..];
    if frac.is_empty() {
        return true;
    }
    frac.len() >= 2 && frac[0] == b'.' && frac[1..].iter().all(u8::is_ascii_digit)
}

fn validate_cursor_payload(payload: &serde_json::Value) -> Result<serde_json::Value, String> {
    if js::is_undefined(payload) {
        return Err("ZodError: Expected object, received undefined".into());
    }
    let Some(obj) = payload.as_object() else {
        return Err("ZodError: Expected object".into());
    };

    let Some(sort) = obj.get("sort").and_then(serde_json::Value::as_str) else {
        return Err("ZodError: Invalid discriminator value. Expected 'newest' | 'hot'".into());
    };
    if sort != "newest" && sort != "hot" {
        return Err("ZodError: Invalid discriminator value. Expected 'newest' | 'hot'".into());
    }

    let Some(v) = obj.get("v").and_then(serde_json::Value::as_f64) else {
        return Err("ZodError: Invalid literal value, expected 1".into());
    };
    if v != 1.0 {
        return Err("ZodError: Invalid literal value, expected 1".into());
    }

    let Some(published_at) = obj.get("publishedAt").and_then(serde_json::Value::as_str) else {
        return Err("ZodError: Expected string for publishedAt".into());
    };
    if !is_zod_utc_datetime(published_at) {
        return Err("ZodError: Invalid datetime".into());
    }

    let Some(raw_id) = obj.get("id").and_then(serde_json::Value::as_str) else {
        return Err("ZodError: Expected string for id".into());
    };
    let trimmed_id = js_trim(raw_id);
    if !is_entity_id(trimmed_id) {
        return Err("ZodError: Mã bài viết không hợp lệ.".into());
    }

    let mut out = serde_json::Map::new();
    out.insert("v".into(), serde_json::Value::Number(1.into()));
    out.insert("sort".into(), serde_json::Value::String(sort.into()));

    if sort == "hot" {
        let Some(hot_val) = obj.get("hotScore") else {
            return Err("ZodError: Required hotScore".into());
        };
        let Some(hot_num) = hot_val.as_f64() else {
            return Err("ZodError: Expected number for hotScore".into());
        };
        if !hot_num.is_finite() || hot_num < 0.0 || hot_num.fract() != 0.0 {
            return Err("ZodError: Invalid hotScore".into());
        }
        let normalized_hot = if hot_num == 0.0 {
            serde_json::Value::Number(0.into())
        } else if hot_num <= u64::MAX as f64 {
            serde_json::Value::Number((hot_num as u64).into())
        } else {
            hot_val.clone()
        };
        out.insert("hotScore".into(), normalized_hot);
    }

    out.insert(
        "publishedAt".into(),
        serde_json::Value::String(published_at.into()),
    );
    out.insert("id".into(), serde_json::Value::String(trimmed_id.into()));

    Ok(serde_json::Value::Object(out))
}

/// Port of `encodeExploreCursor` (`packages/shared/src/explore.ts:361`).
pub fn encode_explore_cursor(payload: serde_json::Value) -> Result<String, String> {
    let validated = validate_cursor_payload(&payload)?;
    let json = serde_json::to_string(&validated).map_err(|e| e.to_string())?;
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(json.as_bytes()))
}

fn decode_base64_url_utf8(encoded: &str) -> Option<String> {
    let cleaned: String = encoded
        .chars()
        .filter(|c| !matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c'))
        .map(|c| match c {
            '-' => '+',
            '_' => '/',
            other => other,
        })
        .collect();
    let unpadded = cleaned.trim_end_matches('=');
    if unpadded.len() % 4 == 1 {
        return None;
    }
    let bytes = base64::engine::general_purpose::STANDARD_NO_PAD
        .decode(unpadded)
        .ok()?;
    let decoded = String::from_utf8_lossy(&bytes).into_owned();
    if decoded.is_empty() {
        return None;
    }
    Some(decoded)
}

/// Port of `decodeExploreCursor` (`packages/shared/src/explore.ts:366`).
pub fn decode_explore_cursor(
    raw_cursor: String,
    expected_sort: serde_json::Value,
) -> Result<Option<serde_json::Value>, String> {
    if js::is_undefined(&expected_sort) {
        return Ok(None);
    }
    let Some(expected_sort_str) = expected_sort.as_str() else {
        return Ok(None);
    };
    if expected_sort_str != "newest" && expected_sort_str != "hot" {
        return Ok(None);
    }

    let Some(decoded) = decode_base64_url_utf8(&raw_cursor) else {
        return Ok(None);
    };
    let Ok(json_value) = serde_json::from_str::<serde_json::Value>(&decoded) else {
        return Ok(None);
    };
    let Ok(validated) = validate_cursor_payload(&json_value) else {
        return Ok(None);
    };
    if validated.get("sort").and_then(serde_json::Value::as_str) != Some(expected_sort_str) {
        return Ok(None);
    }
    Ok(Some(validated))
}

fn format_js_template_value(val: Option<&serde_json::Value>) -> String {
    match val {
        None => "undefined".into(),
        Some(v) if js::is_undefined(v) => "undefined".into(),
        Some(serde_json::Value::Null) => "null".into(),
        Some(serde_json::Value::Bool(b)) => b.to_string(),
        Some(serde_json::Value::Number(n)) => n.to_string(),
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    }
}

/// Port of `getExploreCardLabel` (`packages/shared/src/explore.ts:384`).
pub fn get_explore_card_label(post: serde_json::Value) -> Result<String, String> {
    if js::is_undefined(&post) || post.is_null() {
        return Err("TypeError: Cannot read properties of null/undefined (reading 'kind')".into());
    }
    let kind = post.get("kind").and_then(serde_json::Value::as_str);
    match kind {
        Some("trip_share") => {
            let Some(snapshot) = post
                .get("tripSnapshot")
                .filter(|v| !v.is_null() && !js::is_undefined(v))
            else {
                return Err(
                    "TypeError: Cannot read properties of undefined (reading 'dayCount')".into(),
                );
            };
            let day_count = format_js_template_value(snapshot.get("dayCount"));
            Ok(format!("Chia sẻ chuyến đi \u{00b7} {day_count} ngày"))
        }
        Some("place_story") => {
            let Some(facts) = post
                .get("placeFacts")
                .filter(|v| !v.is_null() && !js::is_undefined(v))
            else {
                return Err(
                    "TypeError: Cannot read properties of undefined (reading 'area')".into(),
                );
            };
            let area = format_js_template_value(facts.get("area"));
            Ok(format!("Câu chuyện địa điểm \u{00b7} {area}"))
        }
        _ => {
            let serialized = serde_json::to_string(&post).unwrap_or_default();
            Err(format!("Unhandled explore variant: {serialized}"))
        }
    }
}

fn shortener_spam_re() -> Result<&'static Regex, String> {
    static RE: OnceLock<Result<Regex, String>> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)https?://(?:bit\.ly|tinyurl\.com|t\.co|cutt\.ly|rb\.gy|shorturl\.at)/[^\s\u{feff}]+")
            .map_err(|e| e.to_string())
    })
    .as_ref()
    .map_err(Clone::clone)
}

fn spam_phone_re() -> Result<&'static Regex, String> {
    static RE: OnceLock<Result<Regex, String>> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(?:liên hệ|zalo|inbox|hotline|gọi ngay|đặt phòng giá rẻ)[\s\u{feff}:.-]*(?:\+84|0)(?:3|5|7|8|9)\d{8}")
            .map_err(|e| e.to_string())
    })
    .as_ref()
    .map_err(Clone::clone)
}

/// Port of `detectExploreSpamText` (`packages/shared/src/explore.ts:446`).
pub fn detect_explore_spam_text(plain_text: String) -> Result<Option<String>, String> {
    if shortener_spam_re()?.is_match(&plain_text) {
        return Ok(Some(
            "Nội dung chứa liên kết rút gọn không được phép. Vui lòng dùng đường dẫn đầy đủ rõ nguồn."
                .into(),
        ));
    }
    if spam_phone_re()?.is_match(&plain_text) {
        return Ok(Some(
            "Nội dung có dấu hiệu quảng cáo hoặc mời chào số điện thoại. Vui lòng chỉnh sửa lại."
                .into(),
        ));
    }
    Ok(None)
}
