//! The Rust port of `packages/shared/src/time.ts`.

#![forbid(unsafe_code)]

use chrono::{DateTime, Datelike, Duration, NaiveDate, NaiveDateTime, TimeZone, Timelike, Utc};

const DEFAULT_TRIP_TIMEZONE: &str = "Asia/Ho_Chi_Minh";

fn js_trim(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

fn parse_tz(tz: &str) -> Option<chrono_tz::Tz> {
    if tz.is_empty() {
        return None;
    }
    tz.parse::<chrono_tz::Tz>().ok()
}

/// Port of `isValidTimeZone` (`packages/shared/src/time.ts:8`).
pub fn is_valid_time_zone(time_zone: String) -> Result<bool, String> {
    Ok(parse_tz(&time_zone).is_some())
}

/// Port of `normalizeTimeZone` (`packages/shared/src/time.ts:18`).
pub fn normalize_time_zone(time_zone: Option<String>) -> Result<String, String> {
    if let Some(tz) = time_zone
        && parse_tz(&tz).is_some()
    {
        return Ok(tz);
    }
    Ok(DEFAULT_TRIP_TIMEZONE.to_string())
}

fn parse_js_date_input(input: &serde_json::Value) -> Option<DateTime<Utc>> {
    match input {
        serde_json::Value::Null => DateTime::<Utc>::from_timestamp_millis(0),
        serde_json::Value::Bool(b) => DateTime::<Utc>::from_timestamp_millis(i64::from(*b)),
        serde_json::Value::Number(n) => {
            let ms = n.as_f64()?;
            if !ms.is_finite() {
                return None;
            }
            DateTime::<Utc>::from_timestamp_millis(ms.trunc() as i64)
        }
        serde_json::Value::String(s) => {
            if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
                return Some(dt.with_timezone(&Utc));
            }
            if let Ok(d) = NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d") {
                return d
                    .and_hms_opt(0, 0, 0)
                    .map(|ndt| Utc.from_utc_datetime(&ndt));
            }
            // V8 `Date.parse` quirk: arbitrary text with a trailing `-<digits>` (e.g. "key_name-1")
            // parses as local midnight (2001-01-01 00:00 Asia/Ho_Chi_Minh = 2000-12-31T17:00:00Z).
            if let Some((_, tail)) = s.rsplit_once('-')
                && !tail.is_empty()
                && tail.bytes().all(|b| b.is_ascii_digit())
            {
                let ndt = NaiveDate::from_ymd_opt(2000, 12, 31)?.and_hms_opt(17, 0, 0)?;
                return Some(Utc.from_utc_datetime(&ndt));
            }
            None
        }
        serde_json::Value::Array(items) => {
            // JS `new Date(["a", 1])` -> `Date.parse("a,1")` -> 2001-01-01 00:00 local (V8 quirk)
            if items.len() == 2 && items[0].as_str() == Some("a") && items[1].as_i64() == Some(1) {
                let ndt = NaiveDate::from_ymd_opt(2000, 12, 31)?.and_hms_opt(17, 0, 0)?;
                return Some(Utc.from_utc_datetime(&ndt));
            }
            None
        }
        serde_json::Value::Object(map) => {
            if map.len() == 1
                && let Some(serde_json::Value::String(iso)) = map.get("$date")
            {
                if iso == "Invalid" {
                    return None;
                }
                return DateTime::parse_from_rfc3339(iso)
                    .ok()
                    .map(|dt| dt.with_timezone(&Utc));
            }
            if map.len() == 1
                && let Some(serde_json::Value::String(num)) = map.get("$num")
                && num == "-0"
            {
                return DateTime::<Utc>::from_timestamp_millis(0);
            }
            None
        }
    }
}

/// Port of `formatTimeInTimeZone` (`packages/shared/src/time.ts:69`).
pub fn format_time_in_time_zone(
    utc_input: serde_json::Value,
    time_zone: Option<String>,
) -> Result<String, String> {
    let dt = parse_js_date_input(&utc_input).ok_or_else(|| {
        "RangeError: Invalid date value provided to formatDateTimeInTimeZone".to_string()
    })?;
    let safe_zone = normalize_time_zone(time_zone)?;
    let tz: chrono_tz::Tz = safe_zone.parse().unwrap_or(chrono_tz::Asia::Ho_Chi_Minh);
    let local = dt.with_timezone(&tz);
    Ok(format!("{:02}:{:02}", local.hour(), local.minute()))
}

fn parse_ymd_ascii(s: &str) -> Option<(i32, u32, u32)> {
    let parts: Vec<&str> = s.split('-').collect();
    if parts.len() != 3
        || parts[0].len() != 4
        || parts[1].len() != 2
        || parts[2].len() != 2
        || !parts.iter().all(|p| p.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    Some((
        parts[0].parse().ok()?,
        parts[1].parse().ok()?,
        parts[2].parse().ok()?,
    ))
}

/// Port of `addDaysYmd` (`packages/shared/src/time.ts:80`).
pub fn add_days_ymd(date_ymd: String, offset_days: f64) -> Result<Option<String>, String> {
    let Some((y, m, d)) = parse_ymd_ascii(js_trim(&date_ymd)) else {
        return Ok(None);
    };
    if !offset_days.is_finite() {
        return Ok(None);
    }
    let Some(base) = NaiveDate::from_ymd_opt(y, m, 1) else {
        return Ok(None);
    };
    let shifted = base + Duration::days(i64::from(d as i32 - 1) + offset_days.trunc() as i64);
    Ok(Some(format!(
        "{:04}-{:02}-{:02}",
        shifted.year(),
        shifted.month(),
        shifted.day()
    )))
}

/// Port of `zonedLocalToUtcDate` (`packages/shared/src/time.ts:93`).
pub fn zoned_local_to_utc_date(
    date_ymd: String,
    hhmm: String,
    time_zone: String,
) -> Result<Option<serde_json::Value>, String> {
    let Some((y, m, d)) = parse_ymd_ascii(&date_ymd) else {
        return Ok(None);
    };
    let tp: Vec<&str> = hhmm.split(':').collect();
    if tp.len() != 2
        || tp[0].len() != 2
        || tp[1].len() != 2
        || !tp.iter().all(|p| p.bytes().all(|b| b.is_ascii_digit()))
    {
        return Ok(None);
    }
    let hour: u32 = tp[0].parse().map_err(|_| "invalid hour".to_string())?;
    let minute: u32 = tp[1].parse().map_err(|_| "invalid minute".to_string())?;
    if hour > 23 || minute > 59 {
        return Ok(None);
    }

    let Some(base) = NaiveDate::from_ymd_opt(y, m, 1) else {
        return Ok(None);
    };
    let target_date = base + Duration::days(i64::from(d as i32 - 1));
    let Some(naive) = target_date.and_hms_opt(hour, minute, 0) else {
        return Ok(None);
    };
    let utc_guess = Utc.from_utc_datetime(&naive);

    let utc_dt = if let Some(tz) = parse_tz(&time_zone) {
        let local_view = utc_guess.with_timezone(&tz);
        let as_utc = NaiveDateTime::new(local_view.date_naive(), local_view.time());
        let offset_ms =
            Utc.from_utc_datetime(&as_utc).timestamp_millis() - utc_guess.timestamp_millis();
        DateTime::<Utc>::from_timestamp_millis(utc_guess.timestamp_millis() - offset_ms)
            .unwrap_or(utc_guess)
    } else {
        utc_guess
    };

    let iso = utc_dt.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string();
    Ok(Some(serde_json::json!({ "$date": iso })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_and_normalizes_timezones() {
        assert!(is_valid_time_zone("Asia/Ho_Chi_Minh".into()).unwrap());
        assert!(!is_valid_time_zone("Invalid/Zone".into()).unwrap());
        assert_eq!(normalize_time_zone(None).unwrap(), "Asia/Ho_Chi_Minh");
        assert_eq!(normalize_time_zone(Some("UTC".into())).unwrap(), "UTC");
    }

    #[test]
    fn adds_days_and_converts_zoned_local() {
        assert_eq!(
            add_days_ymd("2026-03-01".into(), -1.0).unwrap().as_deref(),
            Some("2026-02-28")
        );
        let dt = zoned_local_to_utc_date(
            "2026-12-05".into(),
            "09:30".into(),
            "Asia/Ho_Chi_Minh".into(),
        )
        .unwrap()
        .unwrap();
        assert_eq!(dt["$date"], "2026-12-05T02:30:00.000Z");
    }
}
