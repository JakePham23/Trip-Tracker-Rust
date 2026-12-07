use std::collections::HashMap;

use axum::extract::Query;
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::Response;
use chrono::{NaiveDate, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{PgPool, Row};

use crate::admin::auth::require_admin_bff_access;
use crate::http::{api_error, api_json};
use crate::state::get_state;

const ANALYTICS_SEARCH_GAP_K_ANONYMITY: i64 = 5;

const TRIP_PURPOSES: &[(&str, &str)] = &[
    ("resort", "Nghỉ dưỡng"),
    ("backpacking", "Phượt / Khám phá"),
    ("family", "Gia đình"),
    ("couple", "Cặp đôi"),
    ("solo", "Độc hành"),
    ("group_hangout", "Nhóm bạn"),
    ("food_tour", "Food tour"),
    ("sightseeing", "Ngắm cảnh"),
    ("workation", "Workation"),
];

fn normalize_purpose(raw: Option<&str>) -> Option<String> {
    let s = raw?.trim().to_ascii_lowercase();
    if s.is_empty() {
        return None;
    }
    let mapped = match s.as_str() {
        "nghi-duong" => "resort",
        "phuot" => "backpacking",
        "nhom-ban" => "group_hangout",
        "ngam-canh" => "sightseeing",
        other => other,
    };
    if TRIP_PURPOSES.iter().any(|(k, _)| *k == mapped) {
        Some(mapped.to_string())
    } else {
        None
    }
}

#[allow(dead_code)]
fn purpose_label(purpose: &str) -> &'static str {
    TRIP_PURPOSES
        .iter()
        .find(|(k, _)| *k == purpose)
        .map(|(_, v)| *v)
        .unwrap_or("Khác")
}

fn place_category_label(cat: &str) -> &'static str {
    match cat {
        "checkin" => "Check-in & Ngắm cảnh",
        "food" => "Ẩm thực & Đặc sản",
        "cafe" => "Cà phê & Đồ uống",
        "stay" => "Lưu trú",
        "nature" => "Thiên nhiên",
        "culture" => "Văn hóa & Di tích",
        "nightlife" => "Giải trí & Về đêm",
        _ => "Khác",
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnalyticsQueryParams {
    pub range: Option<String>,
    pub region_id: Option<String>,
    pub area: Option<String>,
    pub category: Option<String>,
    pub tag: Option<String>,
    pub scope: Option<String>,
    pub hot_only: Option<String>,
    pub purpose: Option<String>,
    pub group_by: Option<String>,
    pub entity_type: Option<String>,
    pub limit: Option<String>,
}

#[derive(Debug, Clone)]
pub struct AnalyticsQuery {
    pub range: String,
    pub region_id: Option<String>,
    pub area: Option<String>,
    pub category: Option<String>,
    pub tag: Option<String>,
    pub scope: Option<String>,
    pub hot_only: bool,
    pub purpose: Option<String>,
    pub group_by: String,
    pub entity_type: String,
    pub limit: i64,
}

impl AnalyticsQuery {
    pub fn default_7d() -> Self {
        Self {
            range: "7d".to_string(),
            region_id: None,
            area: None,
            category: None,
            tag: None,
            scope: None,
            hot_only: false,
            purpose: None,
            group_by: "purpose".to_string(),
            entity_type: "place".to_string(),
            limit: 20,
        }
    }

    pub fn from_params(p: AnalyticsQueryParams) -> Result<Self, Response> {
        let range = match p.range.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            None => "7d".to_string(),
            Some("7d" | "30d" | "90d" | "all") => p.range.unwrap().trim().to_string(),
            Some(_) => {
                return Err(api_error(
                    StatusCode::BAD_REQUEST,
                    "VALIDATION_ERROR",
                    "Tham số range không hợp lệ (chỉ hỗ trợ 7d, 30d, 90d, all).",
                ));
            }
        };

        let entity_type = match p
            .entity_type
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            None => "place".to_string(),
            Some("place" | "trip" | "library_filter" | "search_gap") => {
                p.entity_type.unwrap().trim().to_string()
            }
            Some(_) => {
                return Err(api_error(
                    StatusCode::BAD_REQUEST,
                    "VALIDATION_ERROR",
                    "Tham số entityType không hợp lệ.",
                ));
            }
        };

        let group_by = match p
            .group_by
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            None => "purpose".to_string(),
            Some("region" | "purpose") => p.group_by.unwrap().trim().to_string(),
            Some(_) => {
                return Err(api_error(
                    StatusCode::BAD_REQUEST,
                    "VALIDATION_ERROR",
                    "Tham số groupBy không hợp lệ.",
                ));
            }
        };

        let purpose = if let Some(raw) = p
            .purpose
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            match normalize_purpose(Some(raw)) {
                Some(norm) => Some(norm),
                None => {
                    return Err(api_error(
                        StatusCode::BAD_REQUEST,
                        "VALIDATION_ERROR",
                        "Tham số purpose không hợp lệ.",
                    ));
                }
            }
        } else {
            None
        };

        let scope = match p.scope.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            None | Some("all") => None,
            Some("system" | "public") => p.scope.map(|s| s.trim().to_string()),
            Some(_) => {
                return Err(api_error(
                    StatusCode::BAD_REQUEST,
                    "VALIDATION_ERROR",
                    "Tham số scope không hợp lệ.",
                ));
            }
        };

        let limit = match p.limit.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            None => 20,
            Some(s) => s.parse::<i64>().map(|n| n.clamp(1, 100)).map_err(|_| {
                api_error(
                    StatusCode::BAD_REQUEST,
                    "VALIDATION_ERROR",
                    "Tham số limit phải là số nguyên hợp lệ.",
                )
            })?,
        };

        let hot_only = matches!(
            p.hot_only.as_deref().map(str::trim),
            Some("1" | "true" | "TRUE")
        );

        let clean_opt = |v: Option<String>| -> Option<String> {
            v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
        };

        Ok(Self {
            range,
            region_id: clean_opt(p.region_id),
            area: clean_opt(p.area),
            category: clean_opt(p.category),
            tag: clean_opt(p.tag),
            scope,
            hot_only,
            purpose,
            group_by,
            entity_type,
            limit,
        })
    }
}

struct DateWindow {
    is_all_time: bool,
    from_date: NaiveDate,
    to_date: NaiveDate,
    prev_from_date: NaiveDate,
    prev_to_date: NaiveDate,
}

fn build_date_window(range: &str) -> DateWindow {
    let today = Utc::now().date_naive();
    if range == "all" {
        return DateWindow {
            is_all_time: true,
            from_date: NaiveDate::from_ymd_opt(2020, 1, 1).unwrap(),
            to_date: today,
            prev_from_date: NaiveDate::from_ymd_opt(2020, 1, 1).unwrap(),
            prev_to_date: NaiveDate::from_ymd_opt(2019, 12, 31).unwrap(),
        };
    }
    let days: i64 = match range {
        "30d" => 30,
        "90d" => 90,
        _ => 7,
    };
    let from = today - chrono::Duration::days(days - 1);
    let prev_to = from - chrono::Duration::days(1);
    let prev_from = prev_to - chrono::Duration::days(days - 1);
    DateWindow {
        is_all_time: false,
        from_date: from,
        to_date: today,
        prev_from_date: prev_from,
        prev_to_date: prev_to,
    }
}

fn compute_delta_percent(current: f64, previous: f64) -> f64 {
    if previous <= 0.0 {
        if current > 0.0 { 100.0 } else { 0.0 }
    } else {
        (((current - previous) / previous) * 1000.0).round() / 10.0
    }
}

fn safe_rate_percent(numerator: f64, denominator: f64) -> f64 {
    if denominator <= 0.0 {
        0.0
    } else {
        ((numerator / denominator) * 1000.0).round() / 10.0
    }
}

pub async fn query_analytics_overview(pool: &PgPool, q: &AnalyticsQuery) -> Result<Value, String> {
    let win = build_date_window(&q.range);
    let region = q.region_id.as_deref();
    let purpose = q.purpose.as_deref();

    let agg_row = sqlx::query(
        r#"
        WITH daily_users AS (
            SELECT metric_date, COALESCE(MAX(unique_users), 0)::int AS max_users
            FROM analytics_daily_metrics
            WHERE metric_date >= $1 AND metric_date <= $2
              AND ($5::text IS NULL OR region_key = $5)
              AND ($6::text IS NULL OR purpose_key = $6)
            GROUP BY metric_date
        )
        SELECT
            COALESCE(SUM(event_count) FILTER (WHERE metric_date >= $3), 0)::bigint AS curr_total_events,
            COALESCE((SELECT SUM(max_users) FROM daily_users WHERE metric_date >= $3), 0)::bigint AS curr_active_users,
            COALESCE(SUM(event_count) FILTER (WHERE metric_date >= $3 AND event_name = 'place.viewed'), 0)::bigint AS curr_place_views,
            COALESCE(SUM(event_count) FILTER (WHERE metric_date >= $3 AND event_name = 'place.saved'), 0)::bigint AS curr_place_saves,
            COALESCE(SUM(event_count) FILTER (WHERE metric_date >= $3 AND event_name = 'trip.place_added'), 0)::bigint AS curr_trip_adds,
            COALESCE(SUM(event_count) FILTER (WHERE metric_date >= $3 AND event_name IN ('trip.forked', 'trip.fork_from_compare')), 0)::bigint AS curr_trip_forks,
            COALESCE(SUM(event_count) FILTER (WHERE metric_date <= $4), 0)::bigint AS prev_total_events,
            COALESCE((SELECT SUM(max_users) FROM daily_users WHERE metric_date <= $4), 0)::bigint AS prev_active_users,
            COALESCE(SUM(event_count) FILTER (WHERE metric_date <= $4 AND event_name = 'place.viewed'), 0)::bigint AS prev_place_views,
            COALESCE(SUM(event_count) FILTER (WHERE metric_date <= $4 AND event_name = 'place.saved'), 0)::bigint AS prev_place_saves,
            COALESCE(SUM(event_count) FILTER (WHERE metric_date <= $4 AND event_name = 'trip.place_added'), 0)::bigint AS prev_trip_adds,
            COALESCE(SUM(event_count) FILTER (WHERE metric_date <= $4 AND event_name IN ('trip.forked', 'trip.fork_from_compare')), 0)::bigint AS prev_trip_forks
        FROM analytics_daily_metrics
        WHERE metric_date >= $1 AND metric_date <= $2
          AND ($5::text IS NULL OR region_key = $5)
          AND ($6::text IS NULL OR purpose_key = $6)
        "#,
    )
    .bind(win.prev_from_date)
    .bind(win.to_date)
    .bind(win.from_date)
    .bind(win.prev_to_date)
    .bind(region)
    .bind(purpose)
    .fetch_one(pool)
    .await
    .map_err(|e| e.to_string())?;

    let series_rows = sqlx::query(
        r#"
        SELECT
            metric_date::text AS metric_date,
            COALESCE(SUM(event_count), 0)::bigint AS total_events,
            COALESCE(MAX(unique_users), 0)::bigint AS unique_users,
            COALESCE(SUM(event_count) FILTER (WHERE domain = 'library'), 0)::bigint AS library_events,
            COALESCE(SUM(event_count) FILTER (WHERE domain = 'place'), 0)::bigint AS place_events,
            COALESCE(SUM(event_count) FILTER (WHERE domain = 'trip'), 0)::bigint AS trip_events,
            COALESCE(SUM(event_count) FILTER (WHERE domain = 'explore'), 0)::bigint AS explore_events
        FROM analytics_daily_metrics
        WHERE metric_date >= $1 AND metric_date <= $2
          AND ($3::text IS NULL OR region_key = $3)
          AND ($4::text IS NULL OR purpose_key = $4)
        GROUP BY metric_date
        ORDER BY metric_date ASC
        "#,
    )
    .bind(win.from_date)
    .bind(win.to_date)
    .bind(region)
    .bind(purpose)
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())?;

    let last_rollup_at: Option<chrono::DateTime<Utc>> =
        sqlx::query_scalar("SELECT MAX(updated_at) FROM analytics_daily_metrics")
            .fetch_one(pool)
            .await
            .unwrap_or(None);

    let curr_total_events = agg_row.try_get::<i64, _>("curr_total_events").unwrap_or(0) as f64;
    let prev_total_events = agg_row.try_get::<i64, _>("prev_total_events").unwrap_or(0) as f64;
    let curr_active_users = agg_row.try_get::<i64, _>("curr_active_users").unwrap_or(0) as f64;
    let prev_active_users = agg_row.try_get::<i64, _>("prev_active_users").unwrap_or(0) as f64;
    let curr_views = agg_row.try_get::<i64, _>("curr_place_views").unwrap_or(0) as f64;
    let prev_views = agg_row.try_get::<i64, _>("prev_place_views").unwrap_or(0) as f64;
    let curr_saves = agg_row.try_get::<i64, _>("curr_place_saves").unwrap_or(0) as f64;
    let prev_saves = agg_row.try_get::<i64, _>("prev_place_saves").unwrap_or(0) as f64;
    let curr_adds = agg_row.try_get::<i64, _>("curr_trip_adds").unwrap_or(0) as f64;
    let prev_adds = agg_row.try_get::<i64, _>("prev_trip_adds").unwrap_or(0) as f64;
    let curr_forks = agg_row.try_get::<i64, _>("curr_trip_forks").unwrap_or(0) as f64;
    let prev_forks = agg_row.try_get::<i64, _>("prev_trip_forks").unwrap_or(0) as f64;

    let save_to_trip_rate = safe_rate_percent(curr_adds, curr_saves);
    let prev_save_to_trip_rate = safe_rate_percent(prev_adds, prev_saves);
    let fork_rate = safe_rate_percent(curr_forks, curr_views);
    let prev_fork_rate = safe_rate_percent(prev_forks, prev_views);

    let daily_series: Vec<Value> = series_rows
        .into_iter()
        .map(|r| {
            let date_str: String = r.try_get("metric_date").unwrap_or_default();
            json!({
                "date": date_str.chars().take(10).collect::<String>(),
                "totalEvents": r.try_get::<i64, _>("total_events").unwrap_or(0),
                "uniqueUsers": r.try_get::<i64, _>("unique_users").unwrap_or(0),
                "libraryEvents": r.try_get::<i64, _>("library_events").unwrap_or(0),
                "placeEvents": r.try_get::<i64, _>("place_events").unwrap_or(0),
                "tripEvents": r.try_get::<i64, _>("trip_events").unwrap_or(0),
                "exploreEvents": r.try_get::<i64, _>("explore_events").unwrap_or(0),
            })
        })
        .collect();

    Ok(json!({
        "range": q.range,
        "fromDate": win.from_date.to_string(),
        "toDate": win.to_date.to_string(),
        "lastRollupAt": last_rollup_at.map(|d| d.to_rfc3339()),
        "kpis": [
            {
                "key": "active_users",
                "label": "Lượt người dùng hoạt động",
                "value": curr_active_users as i64,
                "unit": "count",
                "previousValue": prev_active_users as i64,
                "deltaPercent": compute_delta_percent(curr_active_users, prev_active_users),
            },
            {
                "key": "total_events",
                "label": "Tổng sự kiện ghi nhận",
                "value": curr_total_events as i64,
                "unit": "count",
                "previousValue": prev_total_events as i64,
                "deltaPercent": compute_delta_percent(curr_total_events, prev_total_events),
            },
            {
                "key": "save_to_trip_rate",
                "label": "Tỷ lệ Lưu -> Thêm lịch trình",
                "value": save_to_trip_rate,
                "unit": "percent",
                "previousValue": prev_save_to_trip_rate,
                "deltaPercent": compute_delta_percent(save_to_trip_rate, prev_save_to_trip_rate),
            },
            {
                "key": "fork_rate",
                "label": "Tỷ lệ Xem -> Sao chép chuyến",
                "value": fork_rate,
                "unit": "percent",
                "previousValue": prev_fork_rate,
                "deltaPercent": compute_delta_percent(fork_rate, prev_fork_rate),
            }
        ],
        "dailySeries": daily_series,
    }))
}

pub async fn query_analytics_funnel(pool: &PgPool, q: &AnalyticsQuery) -> Result<Value, String> {
    let win = build_date_window(&q.range);
    let rows = sqlx::query(
        r#"
        SELECT
            CASE
                WHEN event_name = 'trip.fork_from_compare' THEN 'trip.forked'
                ELSE event_name
            END AS event_name,
            COALESCE(SUM(event_count), 0)::bigint AS event_count,
            COALESCE(MAX(unique_users), 0)::bigint AS unique_users
        FROM analytics_daily_metrics
        WHERE metric_date >= $1 AND metric_date <= $2
          AND event_name IN ('place.viewed', 'place.saved', 'trip.place_added', 'trip.forked', 'trip.fork_from_compare')
          AND ($3::text IS NULL OR region_key = $3)
          AND ($4::text IS NULL OR purpose_key = $4)
        GROUP BY 1
        "#,
    )
    .bind(win.from_date)
    .bind(win.to_date)
    .bind(q.region_id.as_deref())
    .bind(q.purpose.as_deref())
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())?;

    let mut map: HashMap<String, (i64, i64)> = HashMap::new();
    for r in rows {
        let name: String = r.try_get("event_name").unwrap_or_default();
        let ev: i64 = r.try_get("event_count").unwrap_or(0);
        let us: i64 = r.try_get("unique_users").unwrap_or(0);
        map.insert(name, (ev, us));
    }

    let ordered = [
        ("place.viewed", "Xem địa điểm"),
        ("place.saved", "Lưu địa điểm"),
        ("trip.place_added", "Thêm vào lịch trình"),
        ("trip.forked", "Sao chép chuyến đi"),
    ];
    let top_count = map.get("place.viewed").map(|v| v.0).unwrap_or(0) as f64;
    let mut prev_count = top_count;
    let mut steps = Vec::with_capacity(ordered.len());

    for (idx, (key, label)) in ordered.iter().enumerate() {
        let (ev, us) = map.get(*key).copied().unwrap_or((0, 0));
        let ev_f = ev as f64;
        let from_prev = if idx == 0 {
            if ev > 0 { 100.0 } else { 0.0 }
        } else {
            safe_rate_percent(ev_f, prev_count)
        };
        let from_top = if idx == 0 {
            if ev > 0 { 100.0 } else { 0.0 }
        } else {
            safe_rate_percent(ev_f, top_count)
        };
        prev_count = ev_f;
        steps.push(json!({
            "stepKey": key,
            "label": label,
            "eventCount": ev,
            "uniqueUsers": us,
            "conversionFromPreviousPercent": from_prev,
            "conversionFromTopPercent": from_top,
        }));
    }

    Ok(json!({
        "range": q.range,
        "fromDate": win.from_date.to_string(),
        "toDate": win.to_date.to_string(),
        "steps": steps,
    }))
}

pub async fn query_analytics_trends(pool: &PgPool, q: &AnalyticsQuery) -> Result<Value, String> {
    let win = build_date_window(&q.range);
    let safe_limit = q.limit.clamp(1, 100);

    let purpose_rows = sqlx::query(
        r#"
        SELECT
            purpose_key,
            COALESCE(SUM(event_count) FILTER (WHERE metric_date >= $3), 0)::bigint AS curr_event_count,
            COALESCE(MAX(unique_users) FILTER (WHERE metric_date >= $3), 0)::bigint AS curr_unique_users,
            COALESCE(SUM(event_count) FILTER (WHERE metric_date <= $4), 0)::bigint AS prev_event_count
        FROM analytics_daily_metrics
        WHERE metric_date >= $1 AND metric_date <= $2
          AND purpose_key <> '__all__'
          AND ($5::text IS NULL OR region_key = $5)
        GROUP BY purpose_key
        "#,
    )
    .bind(win.prev_from_date)
    .bind(win.to_date)
    .bind(win.from_date)
    .bind(win.prev_to_date)
    .bind(q.region_id.as_deref())
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())?;

    let region_rows = sqlx::query(
        r#"
        SELECT
            m.region_key,
            MAX(r.name) AS region_name,
            COALESCE(SUM(m.event_count) FILTER (WHERE m.metric_date >= $3), 0)::bigint AS curr_event_count,
            COALESCE(MAX(m.unique_users) FILTER (WHERE m.metric_date >= $3), 0)::bigint AS curr_unique_users,
            COALESCE(SUM(m.event_count) FILTER (WHERE m.metric_date <= $4), 0)::bigint AS prev_event_count
        FROM analytics_daily_metrics m
        LEFT JOIN regions r ON r.id = m.region_key
        WHERE m.metric_date >= $1 AND m.metric_date <= $2
          AND m.region_key <> '__all__'
          AND ($5::text IS NULL OR m.purpose_key = $5)
        GROUP BY m.region_key
        ORDER BY curr_event_count DESC
        LIMIT $6
        "#,
    )
    .bind(win.prev_from_date)
    .bind(win.to_date)
    .bind(win.from_date)
    .bind(win.prev_to_date)
    .bind(q.purpose.as_deref())
    .bind(safe_limit)
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())?;

    let mut curr_purpose: HashMap<String, (i64, i64)> = HashMap::new();
    let mut prev_purpose: HashMap<String, i64> = HashMap::new();
    for r in purpose_rows {
        let pk: String = r.try_get("purpose_key").unwrap_or_default();
        let ce: i64 = r.try_get("curr_event_count").unwrap_or(0);
        let cu: i64 = r.try_get("curr_unique_users").unwrap_or(0);
        let pe: i64 = r.try_get("prev_event_count").unwrap_or(0);
        curr_purpose.insert(pk.clone(), (ce, cu));
        prev_purpose.insert(pk, pe);
    }

    let total_purpose_events: f64 = TRIP_PURPOSES
        .iter()
        .map(|(p, _)| curr_purpose.get(*p).map(|v| v.0).unwrap_or(0) as f64)
        .sum();

    let purposes: Vec<Value> = TRIP_PURPOSES
        .iter()
        .map(|(p, label)| {
            let (ev, us) = curr_purpose.get(*p).copied().unwrap_or((0, 0));
            let prev = prev_purpose.get(*p).copied().unwrap_or(0);
            json!({
                "purpose": p,
                "label": label,
                "eventCount": ev,
                "uniqueUsers": us,
                "previousEventCount": prev,
                "growthPercent": compute_delta_percent(ev as f64, prev as f64),
                "sharePercent": safe_rate_percent(ev as f64, total_purpose_events),
            })
        })
        .collect();

    let destinations: Vec<Value> = region_rows
        .into_iter()
        .filter_map(|r| {
            let ev: i64 = r.try_get("curr_event_count").unwrap_or(0);
            if ev <= 0 {
                return None;
            }
            let rk: String = r.try_get("region_key").unwrap_or_default();
            let rn: Option<String> = r.try_get("region_name").ok().flatten();
            let cu: i64 = r.try_get("curr_unique_users").unwrap_or(0);
            let pe: i64 = r.try_get("prev_event_count").unwrap_or(0);
            Some(json!({
                "regionId": rk,
                "regionName": rn.unwrap_or(rk),
                "eventCount": ev,
                "uniqueUsers": cu,
                "previousEventCount": pe,
                "growthPercent": compute_delta_percent(ev as f64, pe as f64),
            }))
        })
        .collect();

    Ok(json!({
        "range": q.range,
        "fromDate": win.from_date.to_string(),
        "toDate": win.to_date.to_string(),
        "purposes": purposes,
        "destinations": destinations,
    }))
}

pub async fn query_analytics_drilldown(pool: &PgPool, q: &AnalyticsQuery) -> Result<Value, String> {
    let win = build_date_window(&q.range);
    let rows = sqlx::query(
        r#"
        SELECT
            entity_id,
            MAX(entity_label) AS entity_label,
            MAX(region_id) AS region_id,
            COALESCE(MAX(NULLIF(purpose_key, '__all__')), '__all__') AS purpose_key,
            COALESCE(SUM(views_count), 0)::bigint AS views_count,
            COALESCE(SUM(saves_count), 0)::bigint AS saves_count,
            COALESCE(SUM(adds_count), 0)::bigint AS adds_count,
            COALESCE(SUM(forks_count), 0)::bigint AS forks_count,
            COALESCE(SUM(empty_search_count), 0)::bigint AS empty_search_count,
            COALESCE(MAX(unique_users), 0)::bigint AS unique_users
        FROM analytics_entity_rollups
        WHERE metric_date >= $1 AND metric_date <= $2
          AND entity_type = $3
          AND ($4::text IS NULL OR region_id = $4)
          AND ($5::text IS NULL OR purpose_key = $5)
        GROUP BY entity_id
        ORDER BY (SUM(views_count) + SUM(saves_count) + SUM(adds_count) + SUM(forks_count) + SUM(empty_search_count)) DESC
        LIMIT $6
        "#,
    )
    .bind(win.from_date)
    .bind(win.to_date)
    .bind(&q.entity_type)
    .bind(q.region_id.as_deref())
    .bind(q.purpose.as_deref())
    .bind(q.limit)
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())?;

    let items: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            let pk: String = r
                .try_get("purpose_key")
                .unwrap_or_else(|_| "__all__".to_string());
            let purpose = if pk == "__all__" {
                None
            } else {
                normalize_purpose(Some(&pk))
            };
            json!({
                "entityType": q.entity_type,
                "entityId": r.try_get::<String, _>("entity_id").unwrap_or_default(),
                "entityLabel": r.try_get::<String, _>("entity_label").unwrap_or_default(),
                "regionId": r.try_get::<Option<String>, _>("region_id").ok().flatten(),
                "purpose": purpose,
                "viewsCount": r.try_get::<i64, _>("views_count").unwrap_or(0),
                "savesCount": r.try_get::<i64, _>("saves_count").unwrap_or(0),
                "addsCount": r.try_get::<i64, _>("adds_count").unwrap_or(0),
                "forksCount": r.try_get::<i64, _>("forks_count").unwrap_or(0),
                "emptySearchCount": r.try_get::<i64, _>("empty_search_count").unwrap_or(0),
                "uniqueUsers": r.try_get::<i64, _>("unique_users").unwrap_or(0),
            })
        })
        .collect();

    Ok(json!({
        "range": q.range,
        "entityType": q.entity_type,
        "items": items,
    }))
}

pub async fn query_analytics_content_gaps(
    pool: &PgPool,
    q: &AnalyticsQuery,
) -> Result<Value, String> {
    let win = build_date_window(&q.range);
    let rows = sqlx::query(
        r#"
        SELECT
            entity_id,
            MAX(region_id) AS region_id,
            COALESCE(SUM(empty_search_count), 0)::bigint AS empty_search_count,
            COALESCE(SUM(unique_users), 0)::bigint AS unique_users,
            MAX(metric_date)::text AS last_seen_date
        FROM analytics_entity_rollups
        WHERE metric_date >= $1 AND metric_date <= $2
          AND entity_type = 'search_gap'
          AND ($4::text IS NULL OR region_id = $4)
        GROUP BY entity_id
        HAVING COALESCE(SUM(unique_users), 0) >= $3
        ORDER BY empty_search_count DESC, unique_users DESC
        LIMIT $5
        "#,
    )
    .bind(win.from_date)
    .bind(win.to_date)
    .bind(ANALYTICS_SEARCH_GAP_K_ANONYMITY)
    .bind(q.region_id.as_deref())
    .bind(q.limit)
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())?;

    let items: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            let last_seen: String = r.try_get("last_seen_date").unwrap_or_default();
            json!({
                "normalizedQuery": r.try_get::<String, _>("entity_id").unwrap_or_default(),
                "regionId": r.try_get::<Option<String>, _>("region_id").ok().flatten(),
                "emptySearchCount": r.try_get::<i64, _>("empty_search_count").unwrap_or(0),
                "uniqueUsers": r.try_get::<i64, _>("unique_users").unwrap_or(0),
                "lastSeenDate": last_seen.chars().take(10).collect::<String>(),
            })
        })
        .collect();

    Ok(json!({
        "range": q.range,
        "kAnonymityThreshold": ANALYTICS_SEARCH_GAP_K_ANONYMITY,
        "items": items,
    }))
}

pub async fn query_analytics_product_insights(
    pool: &PgPool,
    q: &AnalyticsQuery,
) -> Result<Value, String> {
    let win = build_date_window(&q.range);
    let safe_limit = q.limit.clamp(1, 50);
    let scope = q.scope.as_deref();
    let region_id = q.region_id.as_deref();
    let area = q.area.as_deref();
    let category = q.category.as_deref();
    let tag = q.tag.as_deref();
    let purpose = q.purpose.as_deref();
    let hot_only = q.hot_only;
    let has_place_filter = region_id.is_some()
        || area.is_some()
        || category.is_some()
        || tag.is_some()
        || hot_only
        || scope.is_some();

    let top_trips_rows = sqlx::query(
        r#"
        WITH fork_counts AS (
            SELECT forked_from AS parent_id, COUNT(*)::int AS cnt
            FROM trips
            WHERE deleted_at IS NULL
              AND forked_from IS NOT NULL
              AND created_at >= $1::date
              AND created_at < ($2::date + interval '1 day')
            GROUP BY forked_from
        ),
        stop_counts AS (
            SELECT trip_id, COUNT(*)::int AS cnt
            FROM stops
            GROUP BY trip_id
        ),
        tel_forks AS (
            SELECT entity_id, COALESCE(SUM(forks_count), 0)::int AS cnt
            FROM analytics_entity_rollups
            WHERE entity_type = 'trip'
              AND metric_date >= $1
              AND metric_date <= $2
            GROUP BY entity_id
        )
        SELECT
            t.id AS trip_id,
            t.name AS trip_name,
            t.purpose,
            t.is_curated_benchmark,
            COALESCE(fc.cnt, 0)::bigint AS fork_count,
            COALESCE(tf.cnt, 0)::bigint AS telemetry_forks,
            COALESCE(sc.cnt, 0)::bigint AS stop_count
        FROM trips t
        LEFT JOIN fork_counts fc ON fc.parent_id = t.id
        LEFT JOIN stop_counts sc ON sc.trip_id = t.id
        LEFT JOIN tel_forks tf ON tf.entity_id = t.id
        WHERE t.deleted_at IS NULL
          AND ($3::text IS NULL OR t.purpose = $3)
          AND (
              NOT $4::boolean
              OR EXISTS (
                  SELECT 1 FROM stops st_t
                  INNER JOIN places pl_t ON pl_t.id = st_t.place_id
                  WHERE st_t.trip_id = t.id
                    AND pl_t.is_active = true
                    AND (($5::text IS NULL AND pl_t.scope IN ('system', 'public')) OR pl_t.scope = $5)
                    AND ($6::text IS NULL OR pl_t.region_id = $6)
                    AND ($7::text IS NULL OR pl_t.area = $7)
                    AND ($8::text IS NULL OR pl_t.category = $8)
                    AND (NOT $9::boolean OR pl_t.hot = true)
                    AND ($10::text IS NULL OR EXISTS (
                        SELECT 1 FROM place_tags pt_f
                        INNER JOIN tags t_f ON t_f.id = pt_f.tag_id
                        WHERE pt_f.place_id = pl_t.id AND t_f.slug = $10
                    ))
              )
          )
          AND (COALESCE(fc.cnt, 0) > 0 OR COALESCE(tf.cnt, 0) > 0 OR t.is_curated_benchmark = true)
        ORDER BY (COALESCE(fc.cnt, 0) + COALESCE(tf.cnt, 0)) DESC, COALESCE(sc.cnt, 0) DESC
        LIMIT $11
        "#,
    )
    .bind(win.from_date)
    .bind(win.to_date)
    .bind(purpose)
    .bind(has_place_filter)
    .bind(scope)
    .bind(region_id)
    .bind(area)
    .bind(category)
    .bind(hot_only)
    .bind(tag)
    .bind(safe_limit)
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())?;

    let top_places_rows = sqlx::query(
        r#"
        WITH like_win AS (
            SELECT place_id, COUNT(*)::int AS cnt
            FROM place_likes
            WHERE created_at >= $1::date AND created_at < ($2::date + interval '1 day')
            GROUP BY place_id
        ),
        stop_win AS (
            SELECT st.place_id, COUNT(*)::int AS cnt
            FROM stops st
            INNER JOIN trips t_s ON t_s.id = st.trip_id AND t_s.deleted_at IS NULL
            WHERE st.place_id IS NOT NULL
              AND st.created_at >= $1::date AND st.created_at < ($2::date + interval '1 day')
            GROUP BY st.place_id
        ),
        rev_agg AS (
            SELECT place_id, COUNT(*)::int AS cnt, ROUND(AVG(rating)::numeric, 1)::float8 AS avg_r
            FROM place_reviews
            WHERE deleted_at IS NULL
            GROUP BY place_id
        )
        SELECT
            pl.id AS place_id,
            pl.name AS place_name,
            pl.region_id,
            rg.name AS region_name,
            pl.area,
            pl.category,
            pl.hot,
            GREATEST(pl.likes_count, COALESCE(lw.cnt, 0))::bigint AS likes_count,
            COALESCE(sw.cnt, 0)::bigint AS stop_inclusions,
            COALESCE(ra.cnt, 0)::bigint AS review_count,
            ra.avg_r AS avg_rating
        FROM places pl
        LEFT JOIN regions rg ON rg.id = pl.region_id
        LEFT JOIN like_win lw ON lw.place_id = pl.id
        LEFT JOIN stop_win sw ON sw.place_id = pl.id
        LEFT JOIN rev_agg ra ON ra.place_id = pl.id
        WHERE pl.is_active = true
          AND (($3::text IS NULL AND pl.scope IN ('system', 'public')) OR pl.scope = $3)
          AND ($4::text IS NULL OR pl.region_id = $4)
          AND ($5::text IS NULL OR pl.area = $5)
          AND ($6::text IS NULL OR pl.category = $6)
          AND (NOT $7::boolean OR pl.hot = true)
          AND ($8::text IS NULL OR EXISTS (
              SELECT 1 FROM place_tags pt_f
              INNER JOIN tags t_f ON t_f.id = pt_f.tag_id
              WHERE pt_f.place_id = pl.id AND t_f.slug = $8
          ))
        ORDER BY GREATEST(pl.likes_count, COALESCE(lw.cnt, 0)) DESC, COALESCE(sw.cnt, 0) DESC, pl.hot DESC
        LIMIT $9
        "#,
    )
    .bind(win.from_date)
    .bind(win.to_date)
    .bind(scope)
    .bind(region_id)
    .bind(area)
    .bind(category)
    .bind(hot_only)
    .bind(tag)
    .bind(safe_limit)
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())?;

    let top_posts_rows = sqlx::query(
        r#"
        WITH pl_win AS (
            SELECT post_id, COUNT(*)::int AS cnt
            FROM post_likes
            WHERE created_at >= $1::date AND created_at < ($2::date + interval '1 day')
            GROUP BY post_id
        ),
        pb_win AS (
            SELECT post_id, COUNT(*)::int AS cnt
            FROM post_bookmarks
            WHERE created_at >= $1::date AND created_at < ($2::date + interval '1 day')
            GROUP BY post_id
        )
        SELECT
            p.id AS post_id,
            p.slug,
            p.title,
            p.post_kind,
            p.purpose,
            p.region_id,
            rg.name AS region_name,
            GREATEST(p.likes_count, COALESCE(plw.cnt, 0))::bigint AS likes_count,
            GREATEST(p.bookmarks_count, COALESCE(pbw.cnt, 0))::bigint AS bookmarks_count,
            p.comments_count::bigint AS comments_count
        FROM posts p
        LEFT JOIN regions rg ON rg.id = p.region_id
        LEFT JOIN pl_win plw ON plw.post_id = p.id
        LEFT JOIN pb_win pbw ON pbw.post_id = p.id
        WHERE p.deleted_at IS NULL
          AND p.status = 'published'
          AND ($3::text IS NULL OR p.purpose = $3)
          AND ($4::text IS NULL OR p.region_id = $4)
          AND (
              (p.created_at >= $1::date AND p.created_at < ($2::date + interval '1 day'))
              OR COALESCE(plw.cnt, 0) > 0
              OR COALESCE(pbw.cnt, 0) > 0
          )
        ORDER BY (GREATEST(p.likes_count, COALESCE(plw.cnt, 0)) * 2 + GREATEST(p.bookmarks_count, COALESCE(pbw.cnt, 0)) * 2 + p.comments_count) DESC, p.published_at DESC NULLS LAST
        LIMIT $5
        "#,
    )
    .bind(win.from_date)
    .bind(win.to_date)
    .bind(purpose)
    .bind(region_id)
    .bind(safe_limit)
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())?;

    let trending_rows = sqlx::query(
        r#"
        WITH curr_likes AS (
            SELECT place_id, COUNT(*)::int AS cnt
            FROM place_likes
            WHERE created_at >= $3::date AND created_at < ($4::date + interval '1 day')
            GROUP BY place_id
        ),
        prev_likes AS (
            SELECT place_id, COUNT(*)::int AS cnt
            FROM place_likes
            WHERE created_at >= $1::date AND created_at < ($2::date + interval '1 day')
            GROUP BY place_id
        ),
        curr_stops AS (
            SELECT place_id, COUNT(*)::int AS cnt
            FROM stops
            WHERE place_id IS NOT NULL
              AND created_at >= $3::date AND created_at < ($4::date + interval '1 day')
            GROUP BY place_id
        ),
        prev_stops AS (
            SELECT place_id, COUNT(*)::int AS cnt
            FROM stops
            WHERE place_id IS NOT NULL
              AND created_at >= $1::date AND created_at < ($2::date + interval '1 day')
            GROUP BY place_id
        ),
        tel AS (
            SELECT
                entity_id,
                COALESCE(SUM(views_count + saves_count + adds_count) FILTER (WHERE metric_date >= $3), 0)::int AS curr_tel,
                COALESCE(SUM(views_count + saves_count + adds_count) FILTER (WHERE metric_date <= $2), 0)::int AS prev_tel
            FROM analytics_entity_rollups
            WHERE entity_type = 'place'
              AND metric_date >= $1 AND metric_date <= $4
            GROUP BY entity_id
        )
        SELECT
            pl.id AS place_id,
            pl.name AS place_name,
            rg.name AS region_name,
            pl.area,
            pl.category,
            (COALESCE(cl.cnt, 0) + COALESCE(cs.cnt, 0) + COALESCE(tel.curr_tel, 0))::bigint AS curr_interactions,
            (COALESCE(plk.cnt, 0) + COALESCE(ps.cnt, 0) + COALESCE(tel.prev_tel, 0))::bigint AS prev_interactions
        FROM places pl
        LEFT JOIN regions rg ON rg.id = pl.region_id
        LEFT JOIN curr_likes cl ON cl.place_id = pl.id
        LEFT JOIN prev_likes plk ON plk.place_id = pl.id
        LEFT JOIN curr_stops cs ON cs.place_id = pl.id
        LEFT JOIN prev_stops ps ON ps.place_id = pl.id
        LEFT JOIN tel ON tel.entity_id = pl.id
        WHERE pl.is_active = true
          AND (($5::text IS NULL AND pl.scope IN ('system', 'public')) OR pl.scope = $5)
          AND ($6::text IS NULL OR pl.region_id = $6)
          AND ($7::text IS NULL OR pl.area = $7)
          AND ($8::text IS NULL OR pl.category = $8)
          AND (NOT $9::boolean OR pl.hot = true)
          AND ($10::text IS NULL OR EXISTS (
              SELECT 1 FROM place_tags pt_f
              INNER JOIN tags t_f ON t_f.id = pt_f.tag_id
              WHERE pt_f.place_id = pl.id AND t_f.slug = $10
          ))
        ORDER BY (COALESCE(cl.cnt, 0) + COALESCE(cs.cnt, 0) + COALESCE(tel.curr_tel, 0)) DESC, pl.likes_count DESC
        LIMIT $11
        "#,
    )
    .bind(win.prev_from_date)
    .bind(win.prev_to_date)
    .bind(win.from_date)
    .bind(win.to_date)
    .bind(scope)
    .bind(region_id)
    .bind(area)
    .bind(category)
    .bind(hot_only)
    .bind(tag)
    .bind(safe_limit)
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())?;

    let by_region_rows = sqlx::query(
        r#"
        WITH stop_win AS (
            SELECT place_id, COUNT(*)::int AS cnt
            FROM stops
            WHERE place_id IS NOT NULL
              AND created_at >= $1::date AND created_at < ($2::date + interval '1 day')
            GROUP BY place_id
        )
        SELECT
            pl.region_id,
            MAX(rg.name) AS region_name,
            COUNT(*)::bigint AS place_count,
            COALESCE(SUM(pl.likes_count), 0)::bigint AS likes_count,
            COALESCE(SUM(COALESCE(sw.cnt, 0)), 0)::bigint AS stop_inclusions
        FROM places pl
        LEFT JOIN regions rg ON rg.id = pl.region_id
        LEFT JOIN stop_win sw ON sw.place_id = pl.id
        WHERE pl.is_active = true
          AND (($3::text IS NULL AND pl.scope IN ('system', 'public')) OR pl.scope = $3)
          AND ($4::text IS NULL OR pl.region_id = $4)
          AND ($5::text IS NULL OR pl.area = $5)
          AND ($6::text IS NULL OR pl.category = $6)
          AND (NOT $7::boolean OR pl.hot = true)
          AND ($8::text IS NULL OR EXISTS (
              SELECT 1 FROM place_tags pt_f
              INNER JOIN tags t_f ON t_f.id = pt_f.tag_id
              WHERE pt_f.place_id = pl.id AND t_f.slug = $8
          ))
        GROUP BY pl.region_id
        ORDER BY likes_count DESC, stop_inclusions DESC, place_count DESC
        LIMIT 15
        "#,
    )
    .bind(win.from_date)
    .bind(win.to_date)
    .bind(scope)
    .bind(region_id)
    .bind(area)
    .bind(category)
    .bind(hot_only)
    .bind(tag)
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())?;

    let by_area_rows = sqlx::query(
        r#"
        WITH stop_win AS (
            SELECT place_id, COUNT(*)::int AS cnt
            FROM stops
            WHERE place_id IS NOT NULL
              AND created_at >= $1::date AND created_at < ($2::date + interval '1 day')
            GROUP BY place_id
        )
        SELECT
            pl.area,
            pl.region_id,
            MAX(rg.name) AS region_name,
            COUNT(*)::bigint AS place_count,
            COALESCE(SUM(pl.likes_count), 0)::bigint AS likes_count,
            COALESCE(SUM(COALESCE(sw.cnt, 0)), 0)::bigint AS stop_inclusions
        FROM places pl
        LEFT JOIN regions rg ON rg.id = pl.region_id
        LEFT JOIN stop_win sw ON sw.place_id = pl.id
        WHERE pl.is_active = true
          AND (($3::text IS NULL AND pl.scope IN ('system', 'public')) OR pl.scope = $3)
          AND ($4::text IS NULL OR pl.region_id = $4)
          AND ($5::text IS NULL OR pl.area = $5)
          AND ($6::text IS NULL OR pl.category = $6)
          AND (NOT $7::boolean OR pl.hot = true)
          AND ($8::text IS NULL OR EXISTS (
              SELECT 1 FROM place_tags pt_f
              INNER JOIN tags t_f ON t_f.id = pt_f.tag_id
              WHERE pt_f.place_id = pl.id AND t_f.slug = $8
          ))
        GROUP BY pl.area, pl.region_id
        ORDER BY likes_count DESC, stop_inclusions DESC, place_count DESC
        LIMIT 15
        "#,
    )
    .bind(win.from_date)
    .bind(win.to_date)
    .bind(scope)
    .bind(region_id)
    .bind(area)
    .bind(category)
    .bind(hot_only)
    .bind(tag)
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())?;

    let by_cat_rows = sqlx::query(
        r#"
        WITH stop_win AS (
            SELECT place_id, COUNT(*)::int AS cnt
            FROM stops
            WHERE place_id IS NOT NULL
              AND created_at >= $1::date AND created_at < ($2::date + interval '1 day')
            GROUP BY place_id
        )
        SELECT
            pl.category,
            COUNT(*)::bigint AS place_count,
            COALESCE(SUM(pl.likes_count), 0)::bigint AS likes_count,
            COALESCE(SUM(COALESCE(sw.cnt, 0)), 0)::bigint AS stop_inclusions
        FROM places pl
        LEFT JOIN stop_win sw ON sw.place_id = pl.id
        WHERE pl.is_active = true
          AND (($3::text IS NULL AND pl.scope IN ('system', 'public')) OR pl.scope = $3)
          AND ($4::text IS NULL OR pl.region_id = $4)
          AND ($5::text IS NULL OR pl.area = $5)
          AND ($6::text IS NULL OR pl.category = $6)
          AND (NOT $7::boolean OR pl.hot = true)
          AND ($8::text IS NULL OR EXISTS (
              SELECT 1 FROM place_tags pt_f
              INNER JOIN tags t_f ON t_f.id = pt_f.tag_id
              WHERE pt_f.place_id = pl.id AND t_f.slug = $8
          ))
        GROUP BY pl.category
        ORDER BY likes_count DESC, place_count DESC
        "#,
    )
    .bind(win.from_date)
    .bind(win.to_date)
    .bind(scope)
    .bind(region_id)
    .bind(area)
    .bind(category)
    .bind(hot_only)
    .bind(tag)
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())?;

    let by_tag_rows = sqlx::query(
        r#"
        SELECT
            t.slug AS tag_slug,
            t.name AS tag_name,
            COUNT(DISTINCT pl.id)::bigint AS place_count,
            COALESCE(SUM(pl.likes_count), 0)::bigint AS likes_count
        FROM place_tags pt
        INNER JOIN tags t ON t.id = pt.tag_id
        INNER JOIN places pl ON pl.id = pt.place_id
        WHERE pl.is_active = true
          AND (($1::text IS NULL AND pl.scope IN ('system', 'public')) OR pl.scope = $1)
          AND ($2::text IS NULL OR pl.region_id = $2)
          AND ($3::text IS NULL OR pl.area = $3)
          AND ($4::text IS NULL OR pl.category = $4)
          AND (NOT $5::boolean OR pl.hot = true)
          AND ($6::text IS NULL OR EXISTS (
              SELECT 1 FROM place_tags pt_f
              INNER JOIN tags t_f ON t_f.id = pt_f.tag_id
              WHERE pt_f.place_id = pl.id AND t_f.slug = $6
          ))
        GROUP BY t.slug, t.name
        ORDER BY likes_count DESC, place_count DESC
        LIMIT 15
        "#,
    )
    .bind(scope)
    .bind(region_id)
    .bind(area)
    .bind(category)
    .bind(hot_only)
    .bind(tag)
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())?;

    let regions_opt = sqlx::query(
        "SELECT id, name FROM regions WHERE scope IN ('system', 'public') ORDER BY name ASC LIMIT 100",
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    let areas_opt = sqlx::query(
        "SELECT DISTINCT area FROM places WHERE is_active = true AND scope IN ('system', 'public') ORDER BY area ASC LIMIT 200",
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    let tags_opt =
        sqlx::query("SELECT slug, name FROM tags ORDER BY sort_order ASC, name ASC LIMIT 100")
            .fetch_all(pool)
            .await
            .unwrap_or_default();

    Ok(json!({
        "range": q.range,
        "topTrips": top_trips_rows.into_iter().map(|r| {
            let fc: i64 = r.try_get("fork_count").unwrap_or(0);
            let tf: i64 = r.try_get("telemetry_forks").unwrap_or(0);
            let raw_p: Option<String> = r.try_get("purpose").ok().flatten();
            json!({
                "tripId": r.try_get::<String, _>("trip_id").unwrap_or_default(),
                "tripName": r.try_get::<String, _>("trip_name").unwrap_or_default(),
                "purpose": normalize_purpose(raw_p.as_deref()),
                "isCuratedBenchmark": r.try_get::<bool, _>("is_curated_benchmark").unwrap_or(false),
                "forkCount": fc,
                "telemetryForks": tf,
                "stopCount": r.try_get::<i64, _>("stop_count").unwrap_or(0),
                "totalScore": fc + tf,
            })
        }).collect::<Vec<_>>(),
        "topLikedPlaces": top_places_rows.into_iter().map(|r| {
            let rid: String = r.try_get("region_id").unwrap_or_default();
            let rname: Option<String> = r.try_get("region_name").ok().flatten();
            let avg: Option<f64> = r.try_get("avg_rating").ok().flatten();
            json!({
                "placeId": r.try_get::<String, _>("place_id").unwrap_or_default(),
                "placeName": r.try_get::<String, _>("place_name").unwrap_or_default(),
                "regionId": rid,
                "regionName": rname.unwrap_or(rid),
                "area": r.try_get::<String, _>("area").unwrap_or_default(),
                "category": r.try_get::<String, _>("category").unwrap_or_default(),
                "hot": r.try_get::<bool, _>("hot").unwrap_or(false),
                "likesCount": r.try_get::<i64, _>("likes_count").unwrap_or(0),
                "stopInclusions": r.try_get::<i64, _>("stop_inclusions").unwrap_or(0),
                "reviewCount": r.try_get::<i64, _>("review_count").unwrap_or(0),
                "avgRating": avg,
            })
        }).collect::<Vec<_>>(),
        "topLikedPosts": top_posts_rows.into_iter().map(|r| {
            let raw_p: Option<String> = r.try_get("purpose").ok().flatten();
            json!({
                "postId": r.try_get::<String, _>("post_id").unwrap_or_default(),
                "slug": r.try_get::<String, _>("slug").unwrap_or_default(),
                "title": r.try_get::<String, _>("title").unwrap_or_default(),
                "postKind": r.try_get::<String, _>("post_kind").unwrap_or_default(),
                "purpose": normalize_purpose(raw_p.as_deref()),
                "regionId": r.try_get::<Option<String>, _>("region_id").ok().flatten(),
                "regionName": r.try_get::<Option<String>, _>("region_name").ok().flatten(),
                "likesCount": r.try_get::<i64, _>("likes_count").unwrap_or(0),
                "bookmarksCount": r.try_get::<i64, _>("bookmarks_count").unwrap_or(0),
                "commentsCount": r.try_get::<i64, _>("comments_count").unwrap_or(0),
            })
        }).collect::<Vec<_>>(),
        "trendingPlaces": trending_rows.into_iter().map(|r| {
            let curr = r.try_get::<i64, _>("curr_interactions").unwrap_or(0);
            let prev = r.try_get::<i64, _>("prev_interactions").unwrap_or(0);
            let growth = if win.is_all_time {
                Value::Null
            } else {
                json!(compute_delta_percent(curr as f64, prev as f64))
            };
            json!({
                "placeId": r.try_get::<String, _>("place_id").unwrap_or_default(),
                "placeName": r.try_get::<String, _>("place_name").unwrap_or_default(),
                "regionName": r.try_get::<Option<String>, _>("region_name").ok().flatten().unwrap_or_else(|| "—".to_string()),
                "area": r.try_get::<String, _>("area").unwrap_or_default(),
                "category": r.try_get::<String, _>("category").unwrap_or_default(),
                "currentInteractions": curr,
                "previousInteractions": prev,
                "growthPercent": growth,
            })
        }).collect::<Vec<_>>(),
        "byRegion": by_region_rows.into_iter().map(|r| {
            let rid: String = r.try_get("region_id").unwrap_or_default();
            let rname: Option<String> = r.try_get("region_name").ok().flatten();
            json!({
                "regionId": rid,
                "regionName": rname.unwrap_or(rid),
                "placeCount": r.try_get::<i64, _>("place_count").unwrap_or(0),
                "likesCount": r.try_get::<i64, _>("likes_count").unwrap_or(0),
                "stopInclusions": r.try_get::<i64, _>("stop_inclusions").unwrap_or(0),
            })
        }).collect::<Vec<_>>(),
        "byArea": by_area_rows.into_iter().map(|r| {
            let rid: String = r.try_get("region_id").unwrap_or_default();
            let rname: Option<String> = r.try_get("region_name").ok().flatten();
            json!({
                "area": r.try_get::<String, _>("area").unwrap_or_default(),
                "regionId": rid,
                "regionName": rname.unwrap_or(rid),
                "placeCount": r.try_get::<i64, _>("place_count").unwrap_or(0),
                "likesCount": r.try_get::<i64, _>("likes_count").unwrap_or(0),
                "stopInclusions": r.try_get::<i64, _>("stop_inclusions").unwrap_or(0),
            })
        }).collect::<Vec<_>>(),
        "byCategory": by_cat_rows.into_iter().map(|r| {
            let cat: String = r.try_get("category").unwrap_or_default();
            json!({
                "category": cat,
                "label": place_category_label(&cat),
                "placeCount": r.try_get::<i64, _>("place_count").unwrap_or(0),
                "likesCount": r.try_get::<i64, _>("likes_count").unwrap_or(0),
                "stopInclusions": r.try_get::<i64, _>("stop_inclusions").unwrap_or(0),
            })
        }).collect::<Vec<_>>(),
        "byTag": by_tag_rows.into_iter().map(|r| {
            json!({
                "tagSlug": r.try_get::<String, _>("tag_slug").unwrap_or_default(),
                "tagName": r.try_get::<String, _>("tag_name").unwrap_or_default(),
                "placeCount": r.try_get::<i64, _>("place_count").unwrap_or(0),
                "likesCount": r.try_get::<i64, _>("likes_count").unwrap_or(0),
            })
        }).collect::<Vec<_>>(),
        "filterOptions": {
            "regions": regions_opt.into_iter().map(|r| json!({
                "id": r.try_get::<String, _>("id").unwrap_or_default(),
                "name": r.try_get::<String, _>("name").unwrap_or_default(),
            })).collect::<Vec<_>>(),
            "areas": areas_opt.into_iter().filter_map(|r| r.try_get::<String, _>("area").ok()).collect::<Vec<_>>(),
            "tags": tags_opt.into_iter().map(|r| json!({
                "slug": r.try_get::<String, _>("slug").unwrap_or_default(),
                "name": r.try_get::<String, _>("name").unwrap_or_default(),
            })).collect::<Vec<_>>(),
        }
    }))
}

pub async fn get_analytics_overview(
    headers: HeaderMap,
    Query(params): Query<AnalyticsQueryParams>,
) -> Response {
    let state = get_state().await;
    if let Err(resp) = require_admin_bff_access(&state, &headers, &Method::GET, false, false).await
    {
        return resp;
    }
    let q = match AnalyticsQuery::from_params(params) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    match query_analytics_overview(state.pool(), &q).await {
        Ok(data) => api_json(StatusCode::OK, json!({ "data": data })),
        Err(_) => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Đã xảy ra lỗi hệ thống, vui lòng thử lại sau.",
        ),
    }
}

pub async fn get_analytics_trends(
    headers: HeaderMap,
    Query(params): Query<AnalyticsQueryParams>,
) -> Response {
    let state = get_state().await;
    if let Err(resp) = require_admin_bff_access(&state, &headers, &Method::GET, false, false).await
    {
        return resp;
    }
    let q = match AnalyticsQuery::from_params(params) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    match query_analytics_trends(state.pool(), &q).await {
        Ok(data) => api_json(StatusCode::OK, json!({ "data": data })),
        Err(_) => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Đã xảy ra lỗi hệ thống, vui lòng thử lại sau.",
        ),
    }
}

pub async fn get_analytics_funnel(
    headers: HeaderMap,
    Query(params): Query<AnalyticsQueryParams>,
) -> Response {
    let state = get_state().await;
    if let Err(resp) = require_admin_bff_access(&state, &headers, &Method::GET, false, false).await
    {
        return resp;
    }
    let q = match AnalyticsQuery::from_params(params) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    match query_analytics_funnel(state.pool(), &q).await {
        Ok(data) => api_json(StatusCode::OK, json!({ "data": data })),
        Err(_) => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Đã xảy ra lỗi hệ thống, vui lòng thử lại sau.",
        ),
    }
}

pub async fn get_analytics_drilldown(
    headers: HeaderMap,
    Query(params): Query<AnalyticsQueryParams>,
) -> Response {
    let state = get_state().await;
    if let Err(resp) = require_admin_bff_access(&state, &headers, &Method::GET, false, false).await
    {
        return resp;
    }
    let q = match AnalyticsQuery::from_params(params) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    match query_analytics_drilldown(state.pool(), &q).await {
        Ok(data) => api_json(StatusCode::OK, json!({ "data": data })),
        Err(_) => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Đã xảy ra lỗi hệ thống, vui lòng thử lại sau.",
        ),
    }
}

pub async fn get_analytics_content_gaps(
    headers: HeaderMap,
    Query(params): Query<AnalyticsQueryParams>,
) -> Response {
    let state = get_state().await;
    if let Err(resp) = require_admin_bff_access(&state, &headers, &Method::GET, false, false).await
    {
        return resp;
    }
    let q = match AnalyticsQuery::from_params(params) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    match query_analytics_content_gaps(state.pool(), &q).await {
        Ok(data) => api_json(StatusCode::OK, json!({ "data": data })),
        Err(_) => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Đã xảy ra lỗi hệ thống, vui lòng thử lại sau.",
        ),
    }
}

pub async fn get_analytics_bundle(
    headers: HeaderMap,
    Query(params): Query<AnalyticsQueryParams>,
) -> Response {
    let state = get_state().await;
    if let Err(resp) = require_admin_bff_access(&state, &headers, &Method::GET, false, false).await
    {
        return resp;
    }
    let q = match AnalyticsQuery::from_params(params) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let pool = state.pool();
    let (overview, funnel, trends, drilldown, content_gaps, product_insights) = tokio::join!(
        query_analytics_overview(pool, &q),
        query_analytics_funnel(pool, &q),
        query_analytics_trends(pool, &q),
        query_analytics_drilldown(pool, &q),
        query_analytics_content_gaps(pool, &q),
        query_analytics_product_insights(pool, &q),
    );

    match (
        overview,
        funnel,
        trends,
        drilldown,
        content_gaps,
        product_insights,
    ) {
        (Ok(o), Ok(f), Ok(t), Ok(d), Ok(c), Ok(p)) => api_json(
            StatusCode::OK,
            json!({
                "data": {
                    "overview": o,
                    "funnel": f,
                    "trends": t,
                    "drilldown": d,
                    "contentGaps": c,
                    "productInsights": p,
                }
            }),
        ),
        _ => api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Đã xảy ra lỗi hệ thống, vui lòng thử lại sau.",
        ),
    }
}
