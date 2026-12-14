//! Thin facade over the nine `crates/*-rs` JS-parity crates.
//!
//! Keeps every `crates/*-rs/src/port.rs` untouched for `rust-anything` JS parity
//! while providing ergonomic Rust signatures and preserving legacy `crates/app`
//! semantics (`format_vnd_or_free` vs `format_vnd_currency`, non-`Z` RFC 3339
//! explore cursors, and punctuation-splitting Vietnamese search normalization).

#![allow(dead_code)]

use base64::Engine as _;
use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

// ─── time-rs ─────────────────────────────────────────────────────────────────

/// Returns `true` if `time_zone` is a valid IANA time zone identifier.
pub fn is_valid_time_zone(time_zone: &str) -> bool {
    time_rs::port::is_valid_time_zone(time_zone.to_string()).unwrap_or(false)
}

/// Normalizes an optional time zone, falling back to `"Asia/Ho_Chi_Minh"`.
pub fn normalize_time_zone(time_zone: Option<&str>) -> String {
    time_rs::port::normalize_time_zone(time_zone.map(str::to_string))
        .unwrap_or_else(|_| "Asia/Ho_Chi_Minh".to_string())
}

/// Shifts a `YYYY-MM-DD` date string by `offset_days`.
pub fn add_days_ymd(date_ymd: &str, offset_days: i64) -> Option<String> {
    time_rs::port::add_days_ymd(date_ymd.to_string(), offset_days as f64)
        .ok()
        .flatten()
}

/// Converts a local `(YYYY-MM-DD, HH:mm)` wall-clock time in `time_zone` to UTC.
pub fn zoned_local_to_utc(date_ymd: &str, hhmm: &str, time_zone: &str) -> Option<DateTime<Utc>> {
    let val = time_rs::port::zoned_local_to_utc_date(
        date_ymd.to_string(),
        hhmm.to_string(),
        time_zone.to_string(),
    )
    .ok()
    .flatten()?;

    if let Some(iso) = val.get("$date").and_then(Value::as_str) {
        return DateTime::parse_from_rfc3339(iso)
            .ok()
            .map(|dt| dt.with_timezone(&Utc));
    }
    if let Some(iso) = val.as_str() {
        return DateTime::parse_from_rfc3339(iso)
            .ok()
            .map(|dt| dt.with_timezone(&Utc));
    }
    val.as_f64()
        .and_then(|ms| DateTime::from_timestamp_millis(ms as i64))
}

// ─── auth-rs ─────────────────────────────────────────────────────────────────

/// Returns `true` if `password` is a known weak password or repeated single UTF-16 unit.
pub fn is_common_weak_password(password: &str) -> bool {
    auth_rs::port::is_common_weak_password(password.to_string()).unwrap_or(false)
}

// ─── account-rs ──────────────────────────────────────────────────────────────

/// Validates that an avatar URL is a safe relative media/seed path or `https://` URL.
pub fn is_safe_avatar_url(raw_url: &str) -> bool {
    account_rs::port::is_safe_avatar_url(raw_url.to_string()).unwrap_or(false)
}

// ─── tags-rs ─────────────────────────────────────────────────────────────────

/// Returns `true` if `slug` is one of the built-in system tag slugs.
pub fn is_system_tag_slug(slug: &str) -> bool {
    tags_rs::port::is_system_tag_slug(slug.to_string()).unwrap_or(false)
}

// ─── domain-utils-rs ─────────────────────────────────────────────────────────

fn split_non_alnum_spaces(normalized: &str) -> String {
    let mut out = String::with_capacity(normalized.len());
    let mut prev_space = true;
    for ch in normalized.chars() {
        if ch.is_alphanumeric() {
            out.push(ch);
            prev_space = false;
        } else if !prev_space {
            out.push(' ');
            prev_space = true;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Normalizes Vietnamese text (NFC or NFD) for search indexing, converting
/// non-alphanumeric punctuation to spaces for SQL `search_text` consistency.
pub fn normalize_vietnamese_search(input: &str) -> String {
    let base =
        domain_utils_rs::port::normalize_vietnamese_search(input.to_string()).unwrap_or_default();
    split_non_alnum_spaces(&base)
}

/// Builds a hyphenated ASCII slug from Vietnamese text with an optional character cap.
pub fn slugify_vi(input: &str, fallback: &str, max_len: Option<usize>) -> String {
    let norm = normalize_vietnamese_search(input);
    let slug: String = norm
        .split_whitespace()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if slug.is_empty() {
        fallback.to_string()
    } else if let Some(limit) = max_len {
        slug.chars().take(limit).collect()
    } else {
        slug
    }
}

/// Builds normalized `search_text` for a place record.
pub fn build_place_search_text(
    name: &str,
    area: &str,
    description: &str,
    tags: &[String],
) -> String {
    let raw = domain_utils_rs::port::build_place_search_text(json!({
        "name": name,
        "area": area,
        "description": description,
        "tags": tags,
    }))
    .unwrap_or_default();
    split_non_alnum_spaces(&raw)
}

/// Builds normalized `search_text` for a region record.
pub fn build_region_search_text(name: &str, merged: Option<&str>, aka: Option<&str>) -> String {
    let raw = domain_utils_rs::port::build_region_search_text(json!({
        "name": name,
        "mergedName": merged.unwrap_or(""),
        "aka": aka.unwrap_or(""),
    }))
    .unwrap_or_default();
    split_non_alnum_spaces(&raw)
}

/// Builds a Google Maps search URL for a query string.
pub fn build_google_maps_url(map_query: &str) -> String {
    domain_utils_rs::port::build_google_maps_url(map_query.to_string()).unwrap_or_default()
}

/// Shifts an `HH:mm` string by `delta_minutes`, clamped to `[00:00, 23:59]`.
pub fn shift_hhmm_time(hhmm: &str, delta_minutes: i32) -> String {
    domain_utils_rs::port::shift_h_hmm_time(hhmm.to_string(), f64::from(delta_minutes))
        .unwrap_or_else(|_| hhmm.to_string())
}

/// Formats an integer VND amount as currency (e.g., `0` -> `"0 ₫"`, `-500` -> `"-500 ₫"`).
/// Used by expense ledgers, split summaries, and API responses.
pub fn format_vnd_currency(amount: i64) -> String {
    domain_utils_rs::port::format_vnd(amount as f64).unwrap_or_else(|_| format!("{amount} ₫"))
}

/// Formats an integer VND amount for UI cards (`amount <= 0` -> `"Miễn phí"`).
pub fn format_vnd_or_free(amount: i64) -> String {
    if amount <= 0 {
        "Miễn phí".to_string()
    } else {
        format_vnd_currency(amount)
    }
}

/// Formats `YYYY-MM-DD` as a short Vietnamese weekday + date (e.g. `"T2, 01/05"`).
pub fn format_day_date_short_vi(date_ymd: Option<&str>) -> Option<String> {
    domain_utils_rs::port::format_day_date_short_vi(date_ymd.map(str::to_string))
        .ok()
        .flatten()
}

/// Formats `YYYY-MM-DD` as a full Vietnamese weekday + date (e.g. `"Thứ Hai, 01/05/2026"`).
pub fn format_day_date_full_vi(date_ymd: Option<&str>) -> Option<String> {
    domain_utils_rs::port::format_day_date_full_vi(date_ymd.map(str::to_string))
        .ok()
        .flatten()
}

/// Formats a duration in minutes using compact Vietnamese format (e.g. `"1g 30p"`).
pub fn format_duration_compact_vi(minutes: f64) -> String {
    domain_utils_rs::port::format_duration_compact_vi(minutes).unwrap_or_else(|_| "0p".to_string())
}

// ─── proposals-rs ────────────────────────────────────────────────────────────

/// Computes great-circle distance in kilometers using `proposals-rs` (fdlibm parity).
pub fn haversine_km(lat1: f64, lng1: f64, lat2: f64, lng2: f64) -> f64 {
    proposals_rs::port::compute_haversine_km(lat1, lng1, lat2, lng2).unwrap_or(0.0)
}

/// Computes great-circle distance in meters.
pub fn haversine_m(lat1: f64, lng1: f64, lat2: f64, lng2: f64) -> f64 {
    haversine_km(lat1, lng1, lat2, lng2) * 1000.0
}

/// Formats completed trip stats summary in Vietnamese.
pub fn format_completed_stats_summary_vi(stats: Value) -> Result<String, String> {
    proposals_rs::port::format_completed_stats_summary_vi(stats)
}

// ─── expenses-rs ─────────────────────────────────────────────────────────────

/// Splits `amount_vnd` equally among `participant_user_ids` with remainder distributed
/// 1 VND per participant from the start.
pub fn split_expense_equal(
    amount_vnd: i64,
    participant_user_ids: &[String],
) -> Result<Vec<(String, i32)>, String> {
    let items =
        expenses_rs::port::split_expense_equal(amount_vnd as f64, participant_user_ids.to_vec())?;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let uid = item
            .get("userId")
            .and_then(Value::as_str)
            .ok_or_else(|| "missing userId in split".to_string())?
            .to_string();
        let amt = item
            .get("amountVnd")
            .and_then(Value::as_f64)
            .ok_or_else(|| "missing amountVnd in split".to_string())? as i32;
        out.push((uid, amt));
    }
    Ok(out)
}

/// Validates custom expense splits against `amount_vnd`.
pub fn validate_custom_splits(amount_vnd: i64, splits: Value) -> Result<Value, String> {
    expenses_rs::port::validate_custom_splits(amount_vnd as f64, splits)
}

/// Formats a settlement transfer summary in Vietnamese.
pub fn format_transfer_vi(
    from_display_name: &str,
    to_display_name: &str,
    amount_vnd: i64,
) -> String {
    expenses_rs::port::format_transfer_vi(json!({
        "fromDisplayName": from_display_name,
        "toDisplayName": to_display_name,
        "amountVnd": amount_vnd,
    }))
    .unwrap_or_default()
}

// ─── explore-rs ──────────────────────────────────────────────────────────────

/// Cursor payload for `/api/explore` keyset pagination.
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ExploreCursor {
    pub v: u8,
    pub sort: String,
    #[serde(default)]
    pub hot_score: Option<i32>,
    pub published_at: String,
    pub id: String,
}

/// Returns `true` if `input` is a valid post ID.
pub fn is_post_id(input: &str) -> bool {
    explore_rs::port::is_post_id(input.to_string()).unwrap_or(false)
}

/// Returns `true` if `input` is a valid trip ID.
pub fn is_trip_id(input: &str) -> bool {
    explore_rs::port::is_trip_id(input.to_string()).unwrap_or(false)
}

/// Returns `true` if `input` is a valid place ID.
pub fn is_place_id(input: &str) -> bool {
    explore_rs::port::is_place_id(input.to_string()).unwrap_or(false)
}

/// Returns `true` if `input` is a valid region ID.
pub fn is_region_id(input: &str) -> bool {
    explore_rs::port::is_region_id(input.to_string()).unwrap_or(false)
}

/// Encodes an `ExploreCursor`, normalizing `published_at` to UTC `Z` for `explore-rs` parity.
pub fn encode_explore_cursor(cursor: &ExploreCursor) -> Result<String, String> {
    let dt = DateTime::parse_from_rfc3339(&cursor.published_at)
        .map_err(|e| format!("Invalid publishedAt timestamp: {e}"))?;
    let utc_iso = dt
        .with_timezone(&Utc)
        .to_rfc3339_opts(SecondsFormat::Millis, true);

    let mut payload = serde_json::Map::new();
    payload.insert("v".into(), Value::Number(cursor.v.into()));
    payload.insert("sort".into(), Value::String(cursor.sort.clone()));
    if let Some(hs) = cursor.hot_score {
        payload.insert("hotScore".into(), Value::Number(hs.into()));
    }
    payload.insert("publishedAt".into(), Value::String(utc_iso));
    payload.insert("id".into(), Value::String(cursor.id.clone()));

    explore_rs::port::encode_explore_cursor(Value::Object(payload))
}

/// Decodes an `/api/explore` pagination cursor, normalizing legacy non-`Z` RFC 3339
/// `publishedAt` offsets (such as `+07:00` or `+00:00`) to UTC `Z` before delegating
/// canonical validation to `explore_rs::port::decode_explore_cursor`.
pub fn decode_explore_cursor(raw: &str, expected_sort: &str) -> Option<ExploreCursor> {
    let cleaned: String = raw
        .chars()
        .filter(|c| !matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c'))
        .map(|c| match c {
            '-' => '+',
            '_' => '/',
            other => other,
        })
        .collect();
    let unpadded = cleaned.trim_end_matches('=');
    let bytes = base64::engine::general_purpose::STANDARD_NO_PAD
        .decode(unpadded)
        .ok()?;
    let mut payload: Value = serde_json::from_slice(&bytes).ok()?;

    if let Some(obj) = payload.as_object_mut() {
        if let Some(pub_str) = obj.get("publishedAt").and_then(Value::as_str)
            && let Ok(dt) = DateTime::parse_from_rfc3339(pub_str)
        {
            let utc_iso = dt
                .with_timezone(&Utc)
                .to_rfc3339_opts(SecondsFormat::Millis, true);
            obj.insert("publishedAt".into(), Value::String(utc_iso));
        }
        if expected_sort == "hot" {
            let hs = obj.get("hotScore").and_then(Value::as_f64)?;
            if !hs.is_finite() || hs < 0.0 || hs.fract() != 0.0 {
                return None;
            }
        }
    }

    let normalized_json = serde_json::to_vec(&payload).ok()?;
    let normalized_b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(normalized_json);

    let validated = explore_rs::port::decode_explore_cursor(
        normalized_b64,
        Value::String(expected_sort.to_string()),
    )
    .ok()
    .flatten()?;

    serde_json::from_value(validated).ok()
}

/// Formats the explore card label for a post payload.
pub fn get_explore_card_label(post: Value) -> Result<String, String> {
    explore_rs::port::get_explore_card_label(post)
}

/// Detects spam links, phone numbers, or prohibited promotional patterns in post text.
pub fn detect_explore_spam_text(plain_text: &str) -> Option<String> {
    if let Ok(Some(msg)) = explore_rs::port::detect_explore_spam_text(plain_text.to_string()) {
        return Some(msg);
    }
    let lower = normalize_vietnamese_search(plain_text);
    const LEGACY_SPAM_PATTERNS: &[&str] = &[
        "ca do",
        "nha cai",
        "casino",
        "slot game",
        "vay von nhanh",
        "ban sim so dep",
        "telegram @",
        "zalo 09",
    ];
    for pat in LEGACY_SPAM_PATTERNS {
        if lower.contains(pat) {
            return Some("Nội dung có dấu hiệu quảng cáo hoặc tin rác không phù hợp.".to_string());
        }
    }
    None
}

// ─── notifications-rs ────────────────────────────────────────────────────────

/// Validates that a Web Push endpoint is `https://` and not a private/loopback address.
pub fn is_safe_web_push_endpoint(raw_url: &str) -> bool {
    notifications_rs::port::is_safe_web_push_endpoint(raw_url.to_string()).unwrap_or(false)
}

// ─── Parity Tests ────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vietnamese_search_nfc_nfd_and_punctuation_parity() {
        // NFC vs NFD
        let nfc = "Đà Nẵng, Phố Cổ Hội An!";
        let nfd = "Đa\u{0300} Na\u{0303}ng, Pho\u{0302}\u{0301} Co\u{0302}\u{0309} Ho\u{0323}\u{0302}i An!";
        assert_eq!(normalize_vietnamese_search(nfc), "da nang pho co hoi an");
        assert_eq!(normalize_vietnamese_search(nfd), "da nang pho co hoi an");

        // Punctuation boundaries split into spaces for SQL search_text consistency
        assert_eq!(normalize_vietnamese_search("a.b/c-d"), "a b c d");
        assert_eq!(
            build_place_search_text("Bãi Xép", "Phú Yên", "Biển đẹp, sóng êm", &["biển".into()]),
            "bai xep phu yen bien dep song em bien"
        );
        assert_eq!(
            build_region_search_text("Đà Lạt", Some("Lâm Đồng"), Some("Dalat")),
            "da lat lam dong dalat"
        );
    }

    #[test]
    fn slugify_vi_and_80_char_cap_parity() {
        assert_eq!(slugify_vi("Đà Nẵng 2026!", "post", None), "da-nang-2026");
        assert_eq!(slugify_vi("...", "fallback", None), "fallback");

        let long_title = "Kinh nghiệm du lịch Phú Yên tự túc 4 ngày 3 đêm cực kỳ chi tiết và tiết kiệm cho nhóm bạn trẻ";
        let capped = slugify_vi(long_title, "post", Some(80));
        assert!(capped.chars().count() <= 80);
        assert_eq!(capped.chars().count(), 80);
    }

    #[test]
    fn format_vnd_semantic_split_parity() {
        assert_eq!(format_vnd_or_free(0), "Miễn phí");
        assert_eq!(format_vnd_or_free(-500), "Miễn phí");
        assert_eq!(format_vnd_or_free(1_500_000), "1.500.000 ₫");

        assert_eq!(format_vnd_currency(0), "0 ₫");
        assert_eq!(format_vnd_currency(-500), "-500 ₫");
        assert_eq!(format_vnd_currency(1_500_000), "1.500.000 ₫");
    }

    #[test]
    fn explore_cursor_non_z_rfc3339_parity() {
        // Legacy +07:00 offset cursor
        let legacy_payload = json!({
            "v": 1,
            "sort": "newest",
            "publishedAt": "2026-05-01T10:00:00+07:00",
            "id": "post_abc123"
        });
        let raw_b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(serde_json::to_vec(&legacy_payload).unwrap());
        let decoded =
            decode_explore_cursor(&raw_b64, "newest").expect("should decode +07:00 cursor");
        assert_eq!(decoded.id, "post_abc123");
        assert_eq!(decoded.published_at, "2026-05-01T03:00:00.000Z");

        // Hot sort cursor with +00:00 offset
        let hot_payload = json!({
            "v": 1,
            "sort": "hot",
            "hotScore": 42,
            "publishedAt": "2026-05-01T10:00:00+00:00",
            "id": "post_hot_1"
        });
        let hot_b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(serde_json::to_vec(&hot_payload).unwrap());
        let hot_decoded =
            decode_explore_cursor(&hot_b64, "hot").expect("should decode +00:00 hot cursor");
        assert_eq!(hot_decoded.hot_score, Some(42));
        assert_eq!(hot_decoded.published_at, "2026-05-01T10:00:00.000Z");

        // Roundtrip encode -> decode
        let encoded = encode_explore_cursor(&hot_decoded).unwrap();
        assert_eq!(decode_explore_cursor(&encoded, "hot"), Some(hot_decoded));
    }

    #[test]
    fn remaining_crate_wrappers_smoke() {
        assert!(is_valid_time_zone("Asia/Ho_Chi_Minh"));
        assert_eq!(
            normalize_time_zone(Some("Invalid/Zone")),
            "Asia/Ho_Chi_Minh"
        );
        assert_eq!(add_days_ymd("2026-05-01", 2).as_deref(), Some("2026-05-03"));
        assert!(zoned_local_to_utc("2026-05-01", "08:00", "Asia/Ho_Chi_Minh").is_some());

        assert!(is_common_weak_password("password123"));
        assert!(!is_common_weak_password("a"));
        assert!(is_safe_avatar_url("/api/media/avatar.png"));
        assert!(is_system_tag_slug("an-uong"));
        assert!(is_safe_web_push_endpoint(
            "https://fcm.googleapis.com/fcm/send/abc"
        ));
        assert!(!is_safe_web_push_endpoint("http://localhost:8080/push"));

        assert!(haversine_km(10.77, 106.70, 10.77, 106.70).abs() < 1e-6);
        assert!(haversine_m(10.77, 106.70, 10.78, 106.70) > 1000.0);

        let splits = split_expense_equal(100, &["u1".into(), "u2".into(), "u3".into()]).unwrap();
        assert_eq!(
            splits,
            vec![("u1".into(), 34), ("u2".into(), 33), ("u3".into(), 33)]
        );
        assert_eq!(
            format_transfer_vi("An", "Bình", 50_000),
            "An chuyển Bình 50.000 ₫"
        );

        assert!(is_post_id("post_123"));
        assert!(is_trip_id("trip_123"));
        assert!(is_place_id("place_123"));
        assert!(is_region_id("reg_123"));
        assert!(detect_explore_spam_text("Xem ngay https://bit.ly/spam").is_some());
        assert!(detect_explore_spam_text("Chuyến đi Tuy Hòa rất vui").is_none());
    }
}
