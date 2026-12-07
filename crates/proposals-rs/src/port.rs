//! The Rust port of `packages/shared/src/proposals.ts`.
//!
//! Replace each `unimplemented!` with the port of the source function. Return `Err` where
//! the source throws or raises: the caller gets an error there too. After changing a
//! signature, run `rust-anything refresh` to regenerate the bindings. `rust-anything diff` checks
//! behavior against what the source recorded.

#![forbid(unsafe_code)]

mod fdlibm;

const EARTH_RADIUS_METERS: f64 = 6_371_000.0;

fn to_rad(deg: f64) -> f64 {
    (deg * std::f64::consts::PI) / 180.0
}

fn haversine_m(lat1: f64, lng1: f64, lat2: f64, lng2: f64) -> f64 {
    let d_lat = to_rad(lat2 - lat1);
    let d_lng = to_rad(lng2 - lng1);
    let r_lat1 = to_rad(lat1);
    let r_lat2 = to_rad(lat2);

    let sin_dlat = fdlibm::sin(d_lat / 2.0);
    let sin_dlng = fdlibm::sin(d_lng / 2.0);
    let a = sin_dlat * sin_dlat + fdlibm::cos(r_lat1) * fdlibm::cos(r_lat2) * sin_dlng * sin_dlng;
    let clamped_a = if a.is_nan() {
        f64::NAN
    } else {
        a.clamp(0.0, 1.0)
    };
    let c = 2.0 * fdlibm::atan2(clamped_a.sqrt(), (1.0 - clamped_a).sqrt());
    EARTH_RADIUS_METERS * c
}

/// Port of `computeHaversineKm` (`packages/shared/src/proposals.ts:237`).
pub fn compute_haversine_km(lat1: f64, lng1: f64, lat2: f64, lng2: f64) -> Result<f64, String> {
    Ok(haversine_m(lat1, lng1, lat2, lng2) / 1000.0)
}

fn js_value_to_string(val: Option<&serde_json::Value>) -> String {
    match val {
        None => "undefined".to_string(),
        Some(v) if crate::js::is_undefined(v) => "undefined".to_string(),
        Some(serde_json::Value::Null) => "null".to_string(),
        Some(serde_json::Value::Bool(b)) => b.to_string(),
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(v) => {
            if let Some(n) = crate::js::as_number(v) {
                crate::js::number_to_string(n)
            } else {
                v.to_string()
            }
        }
    }
}

fn format_thousands_dot(digits: &str) -> String {
    let len = digits.len();
    if len <= 3 {
        return digits.to_string();
    }
    let mut out = String::with_capacity(len + len / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (len - i).is_multiple_of(3) {
            out.push('.');
        }
        out.push(ch);
    }
    out
}

fn format_vi_vn_positive(n: f64) -> String {
    if n.is_infinite() {
        return "∞".to_string();
    }
    if n.is_nan() {
        return "NaN".to_string();
    }
    // JS Intl.NumberFormat('vi-VN') defaults to maximumFractionDigits = 3.
    let rounded = if n < 1e12 {
        (n * 1000.0).round() / 1000.0
    } else {
        n.round()
    };
    let s = crate::js::number_to_string(rounded);
    if let Some((int_part, frac_part)) = s.split_once('.') {
        format!("{},{frac_part}", format_thousands_dot(int_part))
    } else if !s.contains('e') && !s.contains('E') {
        format_thousands_dot(&s)
    } else {
        s
    }
}

/// Port of `formatCompletedStatsSummaryVi` (`packages/shared/src/proposals.ts:352`).
pub fn format_completed_stats_summary_vi(stats: serde_json::Value) -> Result<String, String> {
    if stats.is_null() || crate::js::is_undefined(&stats) {
        return Err("TypeError: Cannot read properties of null or undefined".to_string());
    }

    let obj = match &stats {
        serde_json::Value::Object(map)
            if !crate::js::is_undefined(&stats) && crate::js::as_number(&stats).is_none() =>
        {
            Some(map)
        }
        _ => None,
    };

    let completed = js_value_to_string(obj.and_then(|m| m.get("completedStops")));
    let total = js_value_to_string(obj.and_then(|m| m.get("totalStops")));
    let mut parts = vec![format!("{completed}/{total} điểm")];

    if let Some(cost) = obj
        .and_then(|m| m.get("totalCostVnd"))
        .and_then(crate::js::as_number)
        && cost > 0.0
    {
        parts.push(format!("{} ₫", format_vi_vn_positive(cost)));
    }

    let est = obj.and_then(|m| m.get("estimatedDistanceKm"));
    if !matches!(est, Some(serde_json::Value::Null)) {
        parts.push(format!("~{} km", js_value_to_string(est)));
    }

    Ok(parts.join(" · "))
}
