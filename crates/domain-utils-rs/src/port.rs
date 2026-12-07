//! The Rust port of `packages/shared/src/domain-utils.ts`.
//!
//! Replace each `unimplemented!` with the port of the source function. Return `Err` where
//! the source throws or raises: the caller gets an error there too. After changing a
//! signature, run `rust-anything refresh` to regenerate the bindings. `rust-anything diff` checks
//! behavior against what the source recorded.

#![forbid(unsafe_code)]

use chrono::Datelike as _;
use icu_normalizer::DecomposingNormalizerBorrowed;
use serde_json::Value;

const WEEKDAY_SHORT_VI: [&str; 7] = ["CN", "T2", "T3", "T4", "T5", "T6", "T7"];
const WEEKDAY_FULL_VI: [&str; 7] = [
    "Chủ Nhật",
    "Thứ Hai",
    "Thứ Ba",
    "Thứ Tư",
    "Thứ Năm",
    "Thứ Sáu",
    "Thứ Bảy",
];

fn is_js_whitespace(c: char) -> bool {
    c != '\u{0085}' && (c.is_whitespace() || c == '\u{feff}')
}

fn js_trim(s: &str) -> &str {
    s.trim_matches(is_js_whitespace)
}

fn js_join_elem(v: Option<&Value>) -> String {
    let Some(v) = v else {
        return String::new();
    };
    if v.is_null() || crate::js::is_undefined(v) {
        return String::new();
    }
    match v {
        Value::String(s) => s.clone(),
        Value::Bool(b) => if *b { "true" } else { "false" }.to_string(),
        Value::Number(n) => crate::js::number_to_string(n.as_f64().unwrap_or(0.0)),
        Value::Array(arr) => arr
            .iter()
            .map(|x| js_join_elem(Some(x)))
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(o) => {
            if let Some(s) = o.get("$num").and_then(Value::as_str) {
                return s.to_string();
            }
            "[object Object]".to_string()
        }
        Value::Null => String::new(),
    }
}

fn encode_uri_component(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        let is_unreserved = matches!(
            b,
            b'A'..=b'Z'
                | b'a'..=b'z'
                | b'0'..=b'9'
                | b'-'
                | b'_'
                | b'.'
                | b'!'
                | b'~'
                | b'*'
                | b'\''
                | b'('
                | b')'
        );
        if is_unreserved {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
    out
}

fn js_parse_int_10(s: &str) -> Option<f64> {
    let s = s.trim_start_matches(is_js_whitespace);
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let mut idx = 0;
    let mut neg = false;
    if bytes[idx] == b'-' {
        neg = true;
        idx += 1;
    } else if bytes[idx] == b'+' {
        idx += 1;
    }
    let start = idx;
    while idx < bytes.len() && bytes[idx].is_ascii_digit() {
        idx += 1;
    }
    if idx == start {
        return None;
    }
    let digits = &s[start..idx];
    let val = digits.parse::<f64>().ok()?;
    Some(if neg { -val } else { val })
}

fn pad_start_2(s: String) -> String {
    match s.encode_utf16().count() {
        0 => "00".to_string(),
        1 => format!("0{s}"),
        _ => s,
    }
}

fn parse_ymd_parts(date_ymd: Option<&str>) -> Option<(i32, u32, u32, usize)> {
    let raw = date_ymd?;
    if raw.is_empty() {
        return None;
    }
    let trimmed = js_trim(raw);
    let b = trimmed.as_bytes();
    if b.len() != 10
        || b[4] != b'-'
        || b[7] != b'-'
        || !b[0..4].iter().all(u8::is_ascii_digit)
        || !b[5..7].iter().all(u8::is_ascii_digit)
        || !b[8..10].iter().all(u8::is_ascii_digit)
    {
        return None;
    }
    let y: i32 = trimmed[0..4].parse().ok()?;
    let m: u32 = trimmed[5..7].parse().ok()?;
    let d: u32 = trimmed[8..10].parse().ok()?;
    let date = chrono::NaiveDate::from_ymd_opt(y, m, d)?;
    let weekday = date.weekday().num_days_from_sunday() as usize;
    Some((y, m, d, weekday))
}

/// Port of `normalizeVietnameseSearch` (`packages/shared/src/domain-utils.ts:7`).
pub fn normalize_vietnamese_search(input: String) -> Result<String, String> {
    let nfd = DecomposingNormalizerBorrowed::new_nfd().normalize(&input);
    let mut stripped = String::with_capacity(nfd.len());
    for c in nfd.chars() {
        if ('\u{0300}'..='\u{036f}').contains(&c) {
            continue;
        }
        match c {
            'đ' | 'Đ' => stripped.push('d'),
            _ => stripped.push(c),
        }
    }
    let lowered = stripped.to_lowercase();
    let collapsed = lowered
        .split(is_js_whitespace)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    Ok(collapsed)
}

/// Port of `buildPlaceSearchText` (`packages/shared/src/domain-utils.ts:18`).
pub fn build_place_search_text(input: serde_json::Value) -> Result<String, String> {
    if input.is_null() || crate::js::is_undefined(&input) {
        return Err("TypeError: Cannot read properties of null/undefined".to_string());
    }
    let Some(obj) = input.as_object() else {
        return Ok(String::new());
    };
    let mut parts = Vec::with_capacity(4);
    parts.push(js_join_elem(obj.get("name")));
    parts.push(js_join_elem(obj.get("area")));
    parts.push(js_join_elem(obj.get("description")));

    if let Some(tags) = obj.get("tags")
        && !tags.is_null()
        && !crate::js::is_undefined(tags)
    {
        match tags {
            Value::Array(arr) => {
                for item in arr {
                    parts.push(js_join_elem(Some(item)));
                }
            }
            Value::String(s) => {
                for c in s.chars() {
                    parts.push(c.to_string());
                }
            }
            _ => {
                return Err("TypeError: input.tags is not iterable".to_string());
            }
        }
    }

    normalize_vietnamese_search(parts.join(" "))
}

/// Port of `buildRegionSearchText` (`packages/shared/src/domain-utils.ts:29`).
pub fn build_region_search_text(input: serde_json::Value) -> Result<String, String> {
    if input.is_null() || crate::js::is_undefined(&input) {
        return Err("TypeError: Cannot read properties of null/undefined".to_string());
    }
    let Some(obj) = input.as_object() else {
        return Ok(String::new());
    };
    let parts = [
        js_join_elem(obj.get("name")),
        js_join_elem(obj.get("mergedName")),
        js_join_elem(obj.get("aka")),
    ];
    normalize_vietnamese_search(parts.join(" "))
}

/// Port of `buildGoogleMapsUrl` (`packages/shared/src/domain-utils.ts:42`).
pub fn build_google_maps_url(map_query: String) -> Result<String, String> {
    let trimmed = js_trim(&map_query);
    Ok(format!(
        "https://www.google.com/maps/search/?api=1&query={}",
        encode_uri_component(trimmed)
    ))
}

/// Port of `shiftHHmmTime` (`packages/shared/src/domain-utils.ts:63`).
pub fn shift_h_hmm_time(hhmm: String, delta_minutes: f64) -> Result<String, String> {
    let mut parts = hhmm.split(':');
    let h_str = parts.next().unwrap_or("");
    let m_str = parts.next().unwrap_or("0");
    let (Some(hours), Some(minutes)) = (js_parse_int_10(h_str), js_parse_int_10(m_str)) else {
        return Ok(hhmm);
    };
    let sum = hours * 60.0 + minutes + delta_minutes;
    if sum.is_nan() {
        return Ok("NaN:NaN".to_string());
    }
    let total = sum.clamp(0.0, 23.0 * 60.0 + 59.0);
    let next_h = (total / 60.0).floor();
    let next_m = total % 60.0;
    Ok(format!(
        "{}:{}",
        pad_start_2(crate::js::number_to_string(next_h)),
        pad_start_2(crate::js::number_to_string(next_m))
    ))
}

/// Port of `formatVnd` (`packages/shared/src/domain-utils.ts:146`).
pub fn format_vnd(amount: f64) -> Result<String, String> {
    if amount.is_nan() {
        return Ok("NaN ₫".to_string());
    }
    if amount == f64::INFINITY {
        return Ok("∞ ₫".to_string());
    }
    if amount == f64::NEG_INFINITY {
        return Ok("-∞ ₫".to_string());
    }

    let neg = amount.is_sign_negative();
    let abs_str = crate::js::number_to_string(amount.abs());

    let (mantissa, exp) = match abs_str.find(['e', 'E']) {
        Some(i) => (
            &abs_str[..i],
            abs_str[i + 1..].parse::<isize>().unwrap_or(0),
        ),
        None => (abs_str.as_str(), 0),
    };
    let (int_part, frac_part) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let all_digits: Vec<u8> = int_part.bytes().chain(frac_part.bytes()).collect();
    let point_pos = int_part.len() as isize + exp;

    let mut int_digits: Vec<u8> = if point_pos <= 0 {
        vec![b'0']
    } else {
        let p = point_pos as usize;
        if p <= all_digits.len() {
            all_digits[..p].to_vec()
        } else {
            let mut v = all_digits.clone();
            v.resize(p, b'0');
            v
        }
    };

    let mut frac_digits: Vec<u8> = if point_pos <= 0 {
        let zeros = (-point_pos) as usize;
        let mut v = vec![b'0'; zeros.min(4)];
        if zeros < 4 {
            let take = (4 - zeros).min(all_digits.len());
            v.extend_from_slice(&all_digits[..take]);
        }
        v
    } else {
        let p = point_pos as usize;
        if p < all_digits.len() {
            let end = (p + 4).min(all_digits.len());
            all_digits[p..end].to_vec()
        } else {
            Vec::new()
        }
    };

    // Half-away-from-zero rounding at 3 decimal places (vi-VN default maximumFractionDigits = 3).
    if frac_digits.len() > 3 {
        let round_up = frac_digits[3] >= b'5';
        frac_digits.truncate(3);
        if round_up {
            let mut carry = true;
            for d in frac_digits.iter_mut().rev() {
                if *d < b'9' {
                    *d += 1;
                    carry = false;
                    break;
                }
                *d = b'0';
            }
            if carry {
                for d in int_digits.iter_mut().rev() {
                    if *d < b'9' {
                        *d += 1;
                        carry = false;
                        break;
                    }
                    *d = b'0';
                }
                if carry {
                    int_digits.insert(0, b'1');
                }
            }
        }
    }

    while frac_digits.last() == Some(&b'0') {
        frac_digits.pop();
    }

    let mut out = String::with_capacity(int_digits.len() + int_digits.len() / 3 + 8);
    if neg {
        out.push('-');
    }
    let len = int_digits.len();
    for (i, &d) in int_digits.iter().enumerate() {
        if i > 0 && (len - i).is_multiple_of(3) {
            out.push('.');
        }
        out.push(d as char);
    }
    if !frac_digits.is_empty() {
        out.push(',');
        for &d in &frac_digits {
            out.push(d as char);
        }
    }
    out.push_str(" ₫");
    Ok(out)
}

/// Port of `formatDayDateShortVi` (`packages/shared/src/domain-utils.ts:227`).
pub fn format_day_date_short_vi(date_ymd: Option<String>) -> Result<Option<String>, String> {
    let Some((_y, m, d, wd)) = parse_ymd_parts(date_ymd.as_deref()) else {
        return Ok(None);
    };
    let wd_str = WEEKDAY_SHORT_VI.get(wd).copied().unwrap_or("");
    Ok(Some(format!("{wd_str}, {d:02}/{m:02}")))
}

/// Port of `formatDayDateFullVi` (`packages/shared/src/domain-utils.ts:234`).
pub fn format_day_date_full_vi(date_ymd: Option<String>) -> Result<Option<String>, String> {
    let Some((y, m, d, wd)) = parse_ymd_parts(date_ymd.as_deref()) else {
        return Ok(None);
    };
    let wd_str = WEEKDAY_FULL_VI.get(wd).copied().unwrap_or("");
    Ok(Some(format!("{wd_str}, {d:02}/{m:02}/{y}")))
}

/// Port of `formatDurationCompactVi` (`packages/shared/src/domain-utils.ts:263`).
pub fn format_duration_compact_vi(minutes: f64) -> Result<String, String> {
    if !minutes.is_finite() || minutes <= 0.0 {
        return Ok("0p".to_string());
    }
    let rounded = crate::js::math_round(minutes);
    if rounded < 60.0 {
        return Ok(format!("{}p", crate::js::number_to_string(rounded)));
    }
    let h = (rounded / 60.0).floor();
    let m = rounded % 60.0;
    if m == 0.0 {
        Ok(format!("{}g", crate::js::number_to_string(h)))
    } else {
        Ok(format!(
            "{}g {}p",
            crate::js::number_to_string(h),
            crate::js::number_to_string(m)
        ))
    }
}
