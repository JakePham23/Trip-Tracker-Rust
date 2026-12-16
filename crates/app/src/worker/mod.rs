use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use chrono::{DateTime, Datelike, NaiveDate, Timelike, Utc};
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::state::{AppState, get_state};

const LOCK_REMINDERS_SCAN: i64 = 100_001;
const LOCK_ANALYTICS_ROLLUP: i64 = 100_002;
const LOCK_CLEANUP_HOURLY: i64 = 100_003;

const ANALYTICS_RAW_RETENTION_DAYS: i64 = 90;
const ANALYTICS_ROLLUP_RETENTION_MONTHS: u32 = 24;
const ANALYTICS_SEARCH_GAP_K_ANONYMITY: i64 = 5;
const CLEANUP_PURGE_BATCH_SIZE: i64 = 5_000;

/// Entrypoint for the background worker (`worker` subcommand).
/// - When `once` is `Some(job_name)`, executes that single job deterministically and returns.
/// - When `once` is `None`, runs the three periodic cron loops (`reminders.scan`,
///   `analytics.rollup`, `cleanup.hourly`) until `SIGINT` or `SIGTERM`.
pub async fn run(once: Option<String>) {
    let state = get_state().await;

    if let Some(job) = once {
        let trimmed = job.trim();
        let res = match trimmed {
            "reminders.scan" => {
                run_with_advisory_lock(state.pool(), LOCK_REMINDERS_SCAN, trimmed, || {
                    run_reminders_scan(state.clone())
                })
                .await
            }
            "analytics.rollup" => {
                run_with_advisory_lock(state.pool(), LOCK_ANALYTICS_ROLLUP, trimmed, || {
                    run_analytics_rollup(state.clone())
                })
                .await
            }
            "cleanup.hourly" => {
                run_with_advisory_lock(state.pool(), LOCK_CLEANUP_HOURLY, trimmed, || {
                    run_cleanup_hourly(state.clone())
                })
                .await
            }
            other => {
                tracing::error!(
                    job = other,
                    "Unknown --once job name (expected reminders.scan | analytics.rollup | cleanup.hourly)"
                );
                std::process::exit(1);
            }
        };

        if let Err(err) = res {
            tracing::error!(job = trimmed, error = %err, "Worker --once job failed");
            std::process::exit(1);
        }
        return;
    }

    tracing::info!("Starting pure-Rust worker cron loops");

    let s1 = state.clone();
    let h_reminders = tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(60));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            if let Err(err) =
                run_with_advisory_lock(s1.pool(), LOCK_REMINDERS_SCAN, "reminders.scan", || {
                    run_reminders_scan(s1.clone())
                })
                .await
            {
                tracing::error!(job = "reminders.scan", error = %err, "Reminder scanner tick failed");
            }
        }
    });

    let s2 = state.clone();
    let h_rollup = tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(900));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            if let Err(err) =
                run_with_advisory_lock(s2.pool(), LOCK_ANALYTICS_ROLLUP, "analytics.rollup", || {
                    run_analytics_rollup(s2.clone())
                })
                .await
            {
                tracing::error!(job = "analytics.rollup", error = %err, "Analytics rollup tick failed");
            }
        }
    });

    let s3 = state.clone();
    let h_cleanup = tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(3600));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            if let Err(err) =
                run_with_advisory_lock(s3.pool(), LOCK_CLEANUP_HOURLY, "cleanup.hourly", || {
                    run_cleanup_hourly(s3.clone())
                })
                .await
            {
                tracing::error!(job = "cleanup.hourly", error = %err, "Hourly cleanup tick failed");
            }
        }
    });

    shutdown_signal().await;
    tracing::info!("Worker shutdown signal received, aborting cron tasks");
    h_reminders.abort();
    h_rollup.abort();
    h_cleanup.abort();
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        } else {
            std::future::pending::<()>().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
}

async fn run_with_advisory_lock<F, Fut>(
    pool: &PgPool,
    lock_key: i64,
    job_name: &str,
    task: F,
) -> Result<(), String>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<(), String>>,
{
    let mut conn = pool
        .acquire()
        .await
        .map_err(|e| format!("acquire db connection: {e}"))?;

    let acquired: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
        .bind(lock_key)
        .fetch_one(&mut *conn)
        .await
        .map_err(|e| format!("pg_try_advisory_lock({lock_key}): {e}"))?;

    if !acquired {
        tracing::info!(
            job = job_name,
            lock_key,
            "Skipping job; advisory lock held by another worker"
        );
        return Ok(());
    }

    let result = task().await;

    let _ = sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(lock_key)
        .execute(&mut *conn)
        .await;

    result
}

#[derive(Debug, Clone)]
struct ReminderSettings {
    enabled: bool,
    before_stop_enabled: bool,
    before_stop_minutes: i64,
    departure_enabled: bool,
    quiet_hours_enabled: bool,
    quiet_hours_start: i32,
    quiet_hours_end: i32,
    allow_early_sunrise_in_quiet_hours: bool,
    muted_trip_ids: HashSet<String>,
}

impl Default for ReminderSettings {
    fn default() -> Self {
        Self {
            enabled: crate::api::ops::DEFAULT_REMINDER_ENABLED,
            before_stop_enabled: crate::api::ops::DEFAULT_BEFORE_STOP_ENABLED,
            before_stop_minutes: crate::api::ops::DEFAULT_BEFORE_STOP_MINUTES,
            departure_enabled: crate::api::ops::DEFAULT_DEPARTURE_ENABLED,
            quiet_hours_enabled: crate::api::ops::DEFAULT_QUIET_HOURS_ENABLED,
            quiet_hours_start: crate::api::ops::DEFAULT_QUIET_HOURS_START_MINUTES,
            quiet_hours_end: crate::api::ops::DEFAULT_QUIET_HOURS_END_MINUTES,
            allow_early_sunrise_in_quiet_hours:
                crate::api::ops::DEFAULT_ALLOW_EARLY_SUNRISE_IN_QUIET_HOURS,
            muted_trip_ids: HashSet::new(),
        }
    }
}

fn parse_hhmm_minutes(s: &str) -> Option<i32> {
    crate::api::ops::parse_hhmm_minutes(s)
}

fn extract_departure_hhmm(departure: Option<&str>) -> Option<String> {
    let text = departure?;
    let bytes = text.as_bytes();
    for i in 0..bytes.len() {
        if bytes[i] == b':' && i >= 1 && i + 2 < bytes.len() {
            let m1 = bytes[i + 1];
            let m2 = bytes[i + 2];
            if !m1.is_ascii_digit() || !m2.is_ascii_digit() {
                continue;
            }
            let m: u8 = (m1 - b'0') * 10 + (m2 - b'0');
            if m > 59 {
                continue;
            }
            let h_start = if i >= 2 && bytes[i - 2].is_ascii_digit() {
                i - 2
            } else if bytes[i - 1].is_ascii_digit() {
                i - 1
            } else {
                continue;
            };
            let h_str = std::str::from_utf8(&bytes[h_start..i]).ok()?;
            let h: u8 = h_str.parse().ok()?;
            if h <= 23 {
                return Some(format!("{h:02}:{m:02}"));
            }
        }
    }
    None
}

fn parse_reminder_settings(val: &Value) -> ReminderSettings {
    let mut s = ReminderSettings::default();
    let Some(obj) = val.as_object() else {
        return s;
    };
    if let Some(v) = obj.get("enabled").and_then(Value::as_bool) {
        s.enabled = v;
    }
    if let Some(v) = obj.get("beforeStopEnabled").and_then(Value::as_bool) {
        s.before_stop_enabled = v;
    }
    if let Some(v) = obj.get("beforeStopMinutes").and_then(Value::as_i64) {
        s.before_stop_minutes = v.clamp(5, 180);
    }
    if let Some(v) = obj.get("departureEnabled").and_then(Value::as_bool) {
        s.departure_enabled = v;
    }
    if let Some(v) = obj.get("quietHoursEnabled").and_then(Value::as_bool) {
        s.quiet_hours_enabled = v;
    }
    if let Some(v) = obj.get("quietHoursStart").and_then(Value::as_str)
        && let Some(m) = parse_hhmm_minutes(v)
    {
        s.quiet_hours_start = m;
    }
    if let Some(v) = obj.get("quietHoursEnd").and_then(Value::as_str)
        && let Some(m) = parse_hhmm_minutes(v)
    {
        s.quiet_hours_end = m;
    }
    if let Some(v) = obj
        .get("allowEarlySunriseInQuietHours")
        .and_then(Value::as_bool)
    {
        s.allow_early_sunrise_in_quiet_hours = v;
    }
    if let Some(arr) = obj.get("mutedTripIds").and_then(Value::as_array) {
        for item in arr {
            if let Some(id) = item.as_str() {
                s.muted_trip_ids.insert(id.to_string());
            }
        }
    }
    s
}

fn is_in_quiet_hours(minutes_of_day: i32, start: i32, end: i32) -> bool {
    if start == end {
        return false;
    }
    if start < end {
        minutes_of_day >= start && minutes_of_day < end
    } else {
        minutes_of_day >= start || minutes_of_day < end
    }
}

fn zoned_local_to_utc_ms(date_ymd: &str, hhmm: &str, tz: &str) -> Option<i64> {
    crate::shared::zoned_local_to_utc(date_ymd, hhmm, tz).map(|dt| dt.timestamp_millis())
}

fn utc_ms_to_local_date_and_minutes(utc_ms: i64, tz: &str) -> (String, i32) {
    let offset_mins: i64 = match tz {
        "Asia/Ho_Chi_Minh" | "Asia/Bangkok" | "Asia/Phnom_Penh" => 7 * 60,
        "UTC" | "Etc/UTC" => 0,
        _ => 7 * 60,
    };
    let local_ms = utc_ms + offset_mins * 60_000;
    let dt = DateTime::from_timestamp_millis(local_ms).unwrap_or_else(Utc::now);
    let date_ymd = dt.format("%Y-%m-%d").to_string();
    let minutes_of_day = (dt.hour() * 60 + dt.minute()) as i32;
    (date_ymd, minutes_of_day)
}

#[derive(Debug, Clone)]
struct DueReminderItem {
    id: String,
    trip_id: String,
    stop_id: Option<String>,
    kind: String,
    title: String,
    body: String,
    fire_at_ms: i64,
    local_date_ymd: String,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ReminderScanSummary {
    pub scanned_trips: usize,
    pub created_count: u64,
    pub skipped_duplicate_count: u64,
    pub stops_marked_count: usize,
    pub push_delivered_count: usize,
    pub email_delivered_count: usize,
}

pub(crate) async fn run_reminders_scan_internal(
    state: Arc<AppState>,
) -> Result<ReminderScanSummary, String> {
    let mut conn = state
        .pool()
        .acquire()
        .await
        .map_err(|e| format!("acquire advisory lock conn: {e}"))?;
    let acquired: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
        .bind(LOCK_REMINDERS_SCAN)
        .fetch_one(&mut *conn)
        .await
        .map_err(|e| format!("pg_try_advisory_lock: {e}"))?;
    if !acquired {
        return Ok(ReminderScanSummary::default());
    }
    let res = run_reminders_scan_with_summary(state, false).await;
    let _ = sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(LOCK_REMINDERS_SCAN)
        .execute(&mut *conn)
        .await;
    res
}

/// Executes `reminders.scan` directly against PostgreSQL.
async fn run_reminders_scan(state: Arc<AppState>) -> Result<(), String> {
    run_reminders_scan_with_summary(state, true)
        .await
        .map(|_| ())
}

pub(crate) async fn run_reminders_scan_with_summary(
    state: Arc<AppState>,
    cross_process: bool,
) -> Result<ReminderScanSummary, String> {
    let pool = state.pool();
    let now = Utc::now();
    let now_ms = now.timestamp_millis();
    let window_start_ms = now_ms - 5 * 60_000;
    let window_end_ms = now_ms + 60_000;

    let trip_rows = sqlx::query(
        r#"
        SELECT id, owner_id, name, start_date, departure, timezone
        FROM trips
        WHERE status IN ('planning', 'ongoing')
          AND is_curated_benchmark = false
          AND deleted_at IS NULL
        "#,
    )
    .fetch_all(pool)
    .await
    .map_err(|e| format!("fetch active trips: {e}"))?;

    if trip_rows.is_empty() {
        tracing::info!(scanned_trips = 0, created = 0, "reminders.scan complete");
        return Ok(ReminderScanSummary::default());
    }

    let trip_ids: Vec<String> = trip_rows
        .iter()
        .filter_map(|r| r.try_get::<String, _>("id").ok())
        .collect();

    let day_rows = sqlx::query(
        r#"
        SELECT id, trip_id, position
        FROM days
        WHERE trip_id = ANY($1::text[])
        ORDER BY position ASC
        "#,
    )
    .bind(&trip_ids)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("fetch days: {e}"))?;

    let stop_rows = sqlx::query(
        r#"
        SELECT s.id, s.trip_id, s.day_id, s.position, s.custom_name, s.start_time, s.status,
               p.name AS place_name
        FROM stops s
        LEFT JOIN places p ON p.id = s.place_id
        WHERE s.trip_id = ANY($1::text[])
        ORDER BY s.position ASC
        "#,
    )
    .bind(&trip_ids)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("fetch stops: {e}"))?;

    let member_rows = sqlx::query(
        r#"
        SELECT trip_id, user_id, notify
        FROM trip_members
        WHERE trip_id = ANY($1::text[])
        "#,
    )
    .bind(&trip_ids)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("fetch trip_members: {e}"))?;

    let mut members_by_trip: HashMap<String, HashSet<String>> = HashMap::new();
    for tr in &trip_rows {
        let tid: String = tr.try_get("id").unwrap_or_default();
        let owner: String = tr.try_get("owner_id").unwrap_or_default();
        let mut set = HashSet::new();
        if !owner.is_empty() {
            set.insert(owner);
        }
        members_by_trip.insert(tid, set);
    }
    for mr in &member_rows {
        let tid: String = mr.try_get("trip_id").unwrap_or_default();
        let uid: String = mr.try_get("user_id").unwrap_or_default();
        let notify: bool = mr.try_get("notify").unwrap_or(true);
        if let Some(set) = members_by_trip.get_mut(&tid) {
            if notify {
                set.insert(uid);
            } else {
                set.remove(&uid);
            }
        }
    }

    let all_user_ids: Vec<String> = members_by_trip
        .values()
        .flat_map(|s| s.iter().cloned())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();

    let mut pref_map: HashMap<String, ReminderSettings> = HashMap::new();
    let mut user_email_map: HashMap<String, String> = HashMap::new();
    if !all_user_ids.is_empty() {
        let pref_rows = sqlx::query(
            r#"
            SELECT user_id, settings
            FROM user_reminder_preferences
            WHERE user_id = ANY($1::text[])
            "#,
        )
        .bind(&all_user_ids)
        .fetch_all(pool)
        .await
        .map_err(|e| format!("fetch user_reminder_preferences: {e}"))?;

        for pr in pref_rows {
            if let (Ok(uid), Ok(settings_val)) = (
                pr.try_get::<String, _>("user_id"),
                pr.try_get::<Value, _>("settings"),
            ) {
                pref_map.insert(uid, parse_reminder_settings(&settings_val));
            }
        }

        if crate::mail::system_email_notify_enabled() {
            let email_rows = sqlx::query(
                r#"
                SELECT id, email
                FROM users
                WHERE id = ANY($1::text[])
                "#,
            )
            .bind(&all_user_ids)
            .fetch_all(pool)
            .await
            .unwrap_or_default();

            for er in email_rows {
                if let (Ok(uid), Ok(email)) = (
                    er.try_get::<String, _>("id"),
                    er.try_get::<String, _>("email"),
                ) {
                    let trimmed = email.trim().to_string();
                    if crate::mail::is_valid_email_addr(&trimmed) {
                        user_email_map.insert(uid, trimmed);
                    }
                }
            }
        }
    }

    let mut days_by_trip: HashMap<String, Vec<(String, i32)>> = HashMap::new();
    for dr in &day_rows {
        let tid: String = dr.try_get("trip_id").unwrap_or_default();
        let did: String = dr.try_get("id").unwrap_or_default();
        let pos: i32 = dr.try_get("position").unwrap_or(0);
        days_by_trip.entry(tid).or_default().push((did, pos));
    }

    #[derive(Clone)]
    struct StopMeta {
        id: String,
        name: String,
        start_time: Option<String>,
        status: String,
    }
    let mut stops_by_day: HashMap<String, Vec<StopMeta>> = HashMap::new();
    for sr in &stop_rows {
        let did: String = sr.try_get("day_id").unwrap_or_default();
        let id: String = sr.try_get("id").unwrap_or_default();
        let custom: Option<String> = sr.try_get("custom_name").ok().flatten();
        let place_name: Option<String> = sr.try_get("place_name").ok().flatten();
        let name = custom
            .filter(|s| !s.trim().is_empty())
            .or(place_name)
            .unwrap_or_else(|| "Điểm dừng".to_string());
        let start_time: Option<String> = sr.try_get("start_time").ok().flatten();
        let status: String = sr
            .try_get("status")
            .unwrap_or_else(|_| "planned".to_string());
        stops_by_day.entry(did).or_default().push(StopMeta {
            id,
            name,
            start_time,
            status,
        });
    }

    let mut created_count: u64 = 0;
    let mut skipped_duplicate_count: u64 = 0;
    let mut marked_stop_ids: HashSet<String> = HashSet::new();
    let mut push_delivered_count: usize = 0;
    let mut email_delivered_count: usize = 0;
    let sys_email = crate::mail::system_notify_email();
    let email_notify_enabled = crate::mail::system_email_notify_enabled();
    let copy_all_to_sys = std::env::var("SYSTEM_NOTIFY_COPY_ALL")
        .map(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(false);
    let base_web_url = state.config.web_app_url.trim_end_matches('/').to_string();

    for tr in &trip_rows {
        let trip_id: String = tr.try_get("id").unwrap_or_default();
        let trip_name: String = tr.try_get("name").unwrap_or_default();
        let start_date: Option<String> = tr.try_get("start_date").ok().flatten();
        let departure: Option<String> = tr.try_get("departure").ok().flatten();
        let tz: String = tr
            .try_get::<Option<String>, _>("timezone")
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "Asia/Ho_Chi_Minh".to_string());

        let Some(ref start_ymd) = start_date else {
            continue;
        };
        let trip_days = days_by_trip.get(&trip_id).cloned().unwrap_or_default();
        let recipients: Vec<String> = members_by_trip
            .get(&trip_id)
            .map(|s| s.iter().cloned().collect())
            .unwrap_or_default();

        for user_id in recipients {
            let settings = pref_map.get(&user_id).cloned().unwrap_or_default();
            if !settings.enabled || settings.muted_trip_ids.contains(&trip_id) {
                continue;
            }

            let mut due_items: Vec<DueReminderItem> = Vec::new();

            // (d) Departure reminders (120m and 30m before departure)
            if settings.departure_enabled
                && let Some(dep_hhmm) = extract_departure_hhmm(departure.as_deref())
            {
                let dep_mins = parse_hhmm_minutes(&dep_hhmm);
                let first_stop_min = trip_days
                    .first()
                    .and_then(|(did, _)| stops_by_day.get(did))
                    .and_then(|s| s.first())
                    .and_then(|s| s.start_time.as_deref())
                    .and_then(parse_hhmm_minutes);
                let is_night_before = matches!(
                    (dep_mins, first_stop_min),
                    (Some(d), Some(f)) if d >= 18 * 60 && f < d
                );
                let dep_ymd = if is_night_before {
                    crate::shared::add_days_ymd(start_ymd, -1)
                } else {
                    Some(start_ymd.clone())
                };
                if let Some(ref d_ymd) = dep_ymd
                    && let Some(dep_utc_ms) = zoned_local_to_utc_ms(d_ymd, &dep_hhmm, &tz)
                {
                    for lead in [120_i64, 30_i64] {
                        let fire_at_ms = dep_utc_ms - lead * 60_000;
                        if fire_at_ms >= window_start_ms && fire_at_ms <= window_end_ms {
                            let (local_ymd, local_min) =
                                utc_ms_to_local_date_and_minutes(fire_at_ms, &tz);
                            if settings.quiet_hours_enabled
                                && is_in_quiet_hours(
                                    local_min,
                                    settings.quiet_hours_start,
                                    settings.quiet_hours_end,
                                )
                            {
                                continue;
                            }
                            due_items.push(DueReminderItem {
                                id: format!("trip:{trip_id}:dep-{lead}"),
                                trip_id: trip_id.clone(),
                                stop_id: None,
                                kind: "departure".to_string(),
                                title: format!("Sắp khởi hành: {trip_name}"),
                                body: format!(
                                    "Còn {lead} phút nữa đến giờ xuất phát ({dep_hhmm})."
                                ),
                                fire_at_ms,
                                local_date_ymd: local_ymd,
                            });
                        }
                    }
                }
            }

            // (a) Before-stop reminders
            if settings.before_stop_enabled {
                for (day_idx, (day_id, _pos)) in trip_days.iter().enumerate() {
                    let Some(day_ymd) = crate::shared::add_days_ymd(start_ymd, day_idx as i64)
                    else {
                        continue;
                    };
                    let Some(day_stops) = stops_by_day.get(day_id) else {
                        continue;
                    };
                    for st in day_stops {
                        if st.status == "done" || st.status == "skipped" {
                            continue;
                        }
                        let Some(ref st_time) = st.start_time else {
                            continue;
                        };
                        let Some(st_mins) = parse_hhmm_minutes(st_time) else {
                            continue;
                        };
                        let Some(st_utc_ms) = zoned_local_to_utc_ms(&day_ymd, st_time, &tz) else {
                            continue;
                        };
                        let fire_at_ms = st_utc_ms - settings.before_stop_minutes * 60_000;
                        if fire_at_ms >= window_start_ms && fire_at_ms <= window_end_ms {
                            let (local_ymd, local_min) =
                                utc_ms_to_local_date_and_minutes(fire_at_ms, &tz);
                            let is_early_sunrise = st_mins <= 6 * 60 + 30;
                            if settings.quiet_hours_enabled
                                && is_in_quiet_hours(
                                    local_min,
                                    settings.quiet_hours_start,
                                    settings.quiet_hours_end,
                                )
                                && !(is_early_sunrise
                                    && settings.allow_early_sunrise_in_quiet_hours)
                            {
                                continue;
                            }
                            due_items.push(DueReminderItem {
                                id: format!("stop:{}:before", st.id),
                                trip_id: trip_id.clone(),
                                stop_id: Some(st.id.clone()),
                                kind: "before_stop".to_string(),
                                title: format!("Sắp đến điểm dừng: {}", st.name),
                                body: format!(
                                    "Lịch trình \"{trip_name}\" bắt đầu lúc {st_time} (còn {} phút).",
                                    settings.before_stop_minutes
                                ),
                                fire_at_ms,
                                local_date_ymd: local_ymd,
                            });
                        }
                    }
                }
            }

            for item in due_items {
                let _ = item.fire_at_ms;
                let singleton_key = format!("rem:{user_id}:{}:{}", item.id, item.local_date_ymd);
                let url = match &item.stop_id {
                    Some(sid) => format!("/trips/{}?stop={}", item.trip_id, sid),
                    None => format!("/trips/{}", item.trip_id),
                };
                let notif_id = Uuid::new_v4().to_string();

                let inserted = sqlx::query(
                    r#"
                    INSERT INTO notifications (
                        id, user_id, trip_id, stop_id, singleton_key, kind, title, body, url, read_at, created_at
                    ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, NULL, now())
                    ON CONFLICT (singleton_key) DO NOTHING
                    RETURNING id, created_at
                    "#,
                )
                .bind(&notif_id)
                .bind(&user_id)
                .bind(&item.trip_id)
                .bind(&item.stop_id)
                .bind(&singleton_key)
                .bind(&item.kind)
                .bind(&item.title)
                .bind(&item.body)
                .bind(&url)
                .fetch_optional(pool)
                .await
                .map_err(|e| format!("insert notification: {e}"))?;

                if inserted.is_none() {
                    skipped_duplicate_count += 1;
                    continue;
                }

                created_count += 1;
                let envelope = crate::services::realtime::RealtimeEnvelope::new(
                    format!("user:{user_id}"),
                    "notification",
                    json!({
                        "id": notif_id,
                        "userId": user_id,
                        "tripId": item.trip_id,
                        "stopId": item.stop_id,
                        "kind": item.kind,
                        "title": item.title,
                        "body": item.body,
                        "url": url,
                    }),
                )
                .with_trip_id(&item.trip_id);
                if cross_process {
                    crate::services::realtime::publish_cross_process(&state, envelope).await;
                } else {
                    crate::services::realtime::publish(&state, envelope);
                }

                let push_report = crate::services::push::deliver_to_user(
                    pool,
                    &user_id,
                    &crate::services::push::PushPayload {
                        title: item.title.clone(),
                        body: item.body.clone(),
                        url: url.clone(),
                        tag: format!("tt-{}", item.kind),
                    },
                )
                .await;
                push_delivered_count += push_report.delivered;

                if email_notify_enabled && email_delivered_count < 50 {
                    let full_url = format!("{base_web_url}{url}");
                    let (email_subj, email_txt, email_html) =
                        crate::mail::build_system_notify_email(
                            &item.kind,
                            &item.title,
                            &item.body,
                            &full_url,
                        );
                    let primary_to = user_email_map
                        .get(&user_id)
                        .cloned()
                        .unwrap_or_else(|| sys_email.clone());
                    let mut email_targets = vec![primary_to.clone()];
                    if copy_all_to_sys && !primary_to.eq_ignore_ascii_case(&sys_email) {
                        email_targets.push(sys_email.clone());
                    }
                    for target in email_targets {
                        if email_delivered_count >= 50 {
                            break;
                        }
                        if crate::mail::send_email(
                            &state,
                            &target,
                            &email_subj,
                            &email_txt,
                            &email_html,
                        )
                        .await
                        .is_ok()
                        {
                            email_delivered_count += 1;
                        }
                    }
                }

                if item.kind == "before_stop"
                    && let Some(ref sid) = item.stop_id
                    && marked_stop_ids.insert(sid.clone())
                {
                    let _ = sqlx::query(
                        "UPDATE stops SET reminder_sent_at = now() WHERE id = $1 AND reminder_sent_at IS NULL",
                    )
                    .bind(sid)
                    .execute(pool)
                    .await;
                }
            }
        }
    }

    tracing::info!(
        scanned_trips = trip_rows.len(),
        created = created_count,
        skipped_duplicates = skipped_duplicate_count,
        stops_marked = marked_stop_ids.len(),
        push_delivered = push_delivered_count,
        email_delivered = email_delivered_count,
        "reminders.scan complete"
    );
    Ok(ReminderScanSummary {
        scanned_trips: trip_rows.len(),
        created_count,
        skipped_duplicate_count,
        stops_marked_count: marked_stop_ids.len(),
        push_delivered_count,
        email_delivered_count,
    })
}

/// Executes `analytics.rollup` for the default 2-day rolling window.
async fn run_analytics_rollup(state: Arc<AppState>) -> Result<(), String> {
    let pool = state.pool();
    let now = Utc::now();
    let window_start = now - chrono::Duration::days(1);
    let window_start_date = window_start.date_naive();
    let window_start_ts = DateTime::<Utc>::from_naive_utc_and_offset(
        window_start_date
            .and_hms_opt(0, 0, 0)
            .ok_or_else(|| "invalid window_start_date".to_string())?,
        Utc,
    );

    let mut tx = pool
        .begin()
        .await
        .map_err(|e| format!("begin analytics rollup tx: {e}"))?;

    sqlx::query("DELETE FROM analytics_daily_metrics WHERE metric_date >= $1")
        .bind(window_start_date)
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("delete analytics_daily_metrics: {e}"))?;

    sqlx::query("DELETE FROM analytics_entity_rollups WHERE metric_date >= $1")
        .bind(window_start_date)
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("delete analytics_entity_rollups: {e}"))?;

    sqlx::query(
        r#"
        INSERT INTO analytics_daily_metrics (
            metric_date,
            domain,
            event_name,
            region_key,
            purpose_key,
            event_count,
            unique_users,
            unique_sessions,
            total_dwell_ms,
            updated_at
        )
        SELECT
            (occurred_at AT TIME ZONE 'UTC')::date AS metric_date,
            domain,
            event_name,
            COALESCE(NULLIF(region_id, ''), '__all__') AS region_key,
            COALESCE(NULLIF(purpose, ''), '__all__') AS purpose_key,
            COUNT(*)::int AS event_count,
            COUNT(DISTINCT user_id)::int AS unique_users,
            COUNT(DISTINCT session_bucket)::int AS unique_sessions,
            COALESCE(SUM(COALESCE(dwell_ms, 0)), 0)::bigint AS total_dwell_ms,
            $2 AS updated_at
        FROM web_analytics_events
        WHERE occurred_at >= $1
        GROUP BY 1, 2, 3, 4, 5
        ON CONFLICT (metric_date, domain, event_name, region_key, purpose_key)
        DO UPDATE SET
            event_count = EXCLUDED.event_count,
            unique_users = EXCLUDED.unique_users,
            unique_sessions = EXCLUDED.unique_sessions,
            total_dwell_ms = EXCLUDED.total_dwell_ms,
            updated_at = EXCLUDED.updated_at
        "#,
    )
    .bind(window_start_ts)
    .bind(now)
    .execute(&mut *tx)
    .await
    .map_err(|e| format!("rollup analytics_daily_metrics: {e}"))?;

    sqlx::query(
        r#"
        INSERT INTO analytics_entity_rollups (
            metric_date, entity_type, entity_id, purpose_key, entity_label, region_id,
            views_count, saves_count, adds_count, forks_count, empty_search_count,
            unique_users, updated_at
        )
        SELECT
            (e.occurred_at AT TIME ZONE 'UTC')::date AS metric_date,
            'place' AS entity_type,
            e.target_id AS entity_id,
            COALESCE(NULLIF(e.purpose, ''), '__all__') AS purpose_key,
            COALESCE(MAX(p.name), e.target_id) AS entity_label,
            COALESCE(MAX(e.region_id), MAX(p.region_id)) AS region_id,
            COUNT(*) FILTER (WHERE e.event_name = 'place.viewed')::int AS views_count,
            COUNT(*) FILTER (WHERE e.event_name = 'place.saved')::int AS saves_count,
            COUNT(*) FILTER (WHERE e.event_name = 'trip.place_added')::int AS adds_count,
            0::int AS forks_count,
            0::int AS empty_search_count,
            COUNT(DISTINCT e.user_id)::int AS unique_users,
            $2 AS updated_at
        FROM web_analytics_events e
        LEFT JOIN places p ON p.id = e.target_id
        WHERE e.occurred_at >= $1
          AND e.target_type = 'place'
          AND e.target_id IS NOT NULL
          AND e.target_id <> ''
        GROUP BY 1, 3, 4
        ON CONFLICT (metric_date, entity_type, entity_id, purpose_key)
        DO UPDATE SET
            entity_label = EXCLUDED.entity_label,
            region_id = EXCLUDED.region_id,
            views_count = EXCLUDED.views_count,
            saves_count = EXCLUDED.saves_count,
            adds_count = EXCLUDED.adds_count,
            unique_users = EXCLUDED.unique_users,
            updated_at = EXCLUDED.updated_at
        "#,
    )
    .bind(window_start_ts)
    .bind(now)
    .execute(&mut *tx)
    .await
    .map_err(|e| format!("rollup place entities: {e}"))?;

    sqlx::query(
        r#"
        INSERT INTO analytics_entity_rollups (
            metric_date, entity_type, entity_id, purpose_key, entity_label, region_id,
            views_count, saves_count, adds_count, forks_count, empty_search_count,
            unique_users, updated_at
        )
        SELECT
            (e.occurred_at AT TIME ZONE 'UTC')::date AS metric_date,
            'trip' AS entity_type,
            e.target_id AS entity_id,
            COALESCE(NULLIF(e.purpose, ''), '__all__') AS purpose_key,
            COALESCE(MAX(t.name), e.target_id) AS entity_label,
            MAX(e.region_id) AS region_id,
            COUNT(*) FILTER (WHERE e.event_name IN ('trip.created', 'trip.compare_open'))::int AS views_count,
            COUNT(*) FILTER (WHERE e.event_name = 'trip.shared')::int AS saves_count,
            COUNT(*) FILTER (WHERE e.event_name = 'trip.place_added')::int AS adds_count,
            COUNT(*) FILTER (WHERE e.event_name IN ('trip.forked', 'trip.fork_from_compare'))::int AS forks_count,
            0::int AS empty_search_count,
            COUNT(DISTINCT e.user_id)::int AS unique_users,
            $2 AS updated_at
        FROM web_analytics_events e
        LEFT JOIN trips t ON t.id = e.target_id
        WHERE e.occurred_at >= $1
          AND e.target_type = 'trip'
          AND e.target_id IS NOT NULL
          AND e.target_id <> ''
        GROUP BY 1, 3, 4
        ON CONFLICT (metric_date, entity_type, entity_id, purpose_key)
        DO UPDATE SET
            entity_label = EXCLUDED.entity_label,
            region_id = EXCLUDED.region_id,
            views_count = EXCLUDED.views_count,
            saves_count = EXCLUDED.saves_count,
            adds_count = EXCLUDED.adds_count,
            forks_count = EXCLUDED.forks_count,
            unique_users = EXCLUDED.unique_users,
            updated_at = EXCLUDED.updated_at
        "#,
    )
    .bind(window_start_ts)
    .bind(now)
    .execute(&mut *tx)
    .await
    .map_err(|e| format!("rollup trip entities: {e}"))?;

    sqlx::query(
        r#"
        INSERT INTO analytics_entity_rollups (
            metric_date, entity_type, entity_id, purpose_key, entity_label, region_id,
            views_count, saves_count, adds_count, forks_count, empty_search_count,
            unique_users, updated_at
        )
        SELECT
            (e.occurred_at AT TIME ZONE 'UTC')::date AS metric_date,
            'library_filter' AS entity_type,
            COALESCE(NULLIF(e.region_id, ''), '__all__') || ':' || COALESCE(NULLIF(e.metadata->>'category', ''), '__all__') AS entity_id,
            COALESCE(NULLIF(e.purpose, ''), '__all__') AS purpose_key,
            MAX(COALESCE(NULLIF(e.region_id, ''), 'Tất cả khu vực') || ' · ' || COALESCE(NULLIF(e.metadata->>'category', ''), 'Tất cả danh mục')) AS entity_label,
            MAX(e.region_id) AS region_id,
            COUNT(*)::int AS views_count,
            0::int AS saves_count,
            0::int AS adds_count,
            0::int AS forks_count,
            0::int AS empty_search_count,
            COUNT(DISTINCT e.user_id)::int AS unique_users,
            $2 AS updated_at
        FROM web_analytics_events e
        WHERE e.occurred_at >= $1
          AND e.event_name = 'library.filter_applied'
        GROUP BY 1, 3, 4
        ON CONFLICT (metric_date, entity_type, entity_id, purpose_key)
        DO UPDATE SET
            entity_label = EXCLUDED.entity_label,
            region_id = EXCLUDED.region_id,
            views_count = EXCLUDED.views_count,
            unique_users = EXCLUDED.unique_users,
            updated_at = EXCLUDED.updated_at
        "#,
    )
    .bind(window_start_ts)
    .bind(now)
    .execute(&mut *tx)
    .await
    .map_err(|e| format!("rollup library_filter entities: {e}"))?;

    sqlx::query(
        r#"
        INSERT INTO analytics_entity_rollups (
            metric_date, entity_type, entity_id, purpose_key, entity_label, region_id,
            views_count, saves_count, adds_count, forks_count, empty_search_count,
            unique_users, updated_at
        )
        SELECT
            (e.occurred_at AT TIME ZONE 'UTC')::date AS metric_date,
            'search_gap' AS entity_type,
            e.normalized_query AS entity_id,
            '__all__' AS purpose_key,
            e.normalized_query AS entity_label,
            MAX(e.region_id) AS region_id,
            0::int AS views_count,
            0::int AS saves_count,
            0::int AS adds_count,
            0::int AS forks_count,
            COUNT(*)::int AS empty_search_count,
            COUNT(DISTINCT e.user_id)::int AS unique_users,
            $2 AS updated_at
        FROM web_analytics_events e
        WHERE e.occurred_at >= $1
          AND e.event_name = 'library.search_empty'
          AND e.normalized_query IS NOT NULL
          AND e.normalized_query <> ''
        GROUP BY 1, 3
        HAVING COUNT(DISTINCT e.user_id) >= $3
        ON CONFLICT (metric_date, entity_type, entity_id, purpose_key)
        DO UPDATE SET
            region_id = EXCLUDED.region_id,
            empty_search_count = EXCLUDED.empty_search_count,
            unique_users = EXCLUDED.unique_users,
            updated_at = EXCLUDED.updated_at
        "#,
    )
    .bind(window_start_ts)
    .bind(now)
    .bind(ANALYTICS_SEARCH_GAP_K_ANONYMITY)
    .execute(&mut *tx)
    .await
    .map_err(|e| format!("rollup search_gap entities: {e}"))?;

    tx.commit()
        .await
        .map_err(|e| format!("commit analytics rollup tx: {e}"))?;

    tracing::info!(
        window_start_date = %window_start_date,
        "analytics.rollup complete"
    );
    Ok(())
}

fn subtract_months_naive(date: NaiveDate, months: u32) -> NaiveDate {
    let total_months = date.year() * 12 + (date.month0() as i32) - (months as i32);
    let year = total_months.div_euclid(12);
    let month0 = total_months.rem_euclid(12) as u32;
    let month = month0 + 1;
    let day = date.day().min(28);
    NaiveDate::from_ymd_opt(year, month, day).unwrap_or(date)
}

/// Executes `cleanup.hourly`: purges expired sessions/tokens/invites/rate_limits/soft-deletes,
/// reclaims orphaned photo files on disk, and purges expired analytics rows.
async fn run_cleanup_hourly(state: Arc<AppState>) -> Result<(), String> {
    let pool = state.pool();
    let now = Utc::now();
    let seven_days_ago = now - chrono::Duration::days(7);
    let one_day_ago = now - chrono::Duration::days(1);
    let thirty_days_ago = now - chrono::Duration::days(30);
    let raw_cutoff = now - chrono::Duration::days(ANALYTICS_RAW_RETENTION_DAYS);
    let today_utc = now.date_naive();
    let rollup_cutoff_date = subtract_months_naive(today_utc, ANALYTICS_ROLLUP_RETENTION_MONTHS);

    let expired_sessions = sqlx::query("DELETE FROM sessions WHERE expires_at <= $1")
        .bind(now)
        .execute(pool)
        .await
        .map_err(|e| format!("cleanup sessions: {e}"))?
        .rows_affected();

    let _ = sqlx::query(
        "DELETE FROM admin_sessions WHERE expires_at <= $1 OR absolute_expires_at <= $1",
    )
    .bind(now)
    .execute(pool)
    .await;

    let expired_auth_tokens = sqlx::query(
        "DELETE FROM auth_tokens WHERE expires_at <= $1 OR (used_at IS NOT NULL AND used_at <= $2)",
    )
    .bind(now)
    .bind(seven_days_ago)
    .execute(pool)
    .await
    .map_err(|e| format!("cleanup auth_tokens: {e}"))?
    .rows_affected();

    let expired_invites = sqlx::query(
        "DELETE FROM trip_invites WHERE expires_at <= $1 OR (revoked_at IS NOT NULL AND revoked_at <= $2)",
    )
    .bind(now)
    .bind(thirty_days_ago)
    .execute(pool)
    .await
    .map_err(|e| format!("cleanup trip_invites: {e}"))?
    .rows_affected();

    let stale_rate_limits = sqlx::query(
        "DELETE FROM rate_limits WHERE window_started_at <= $1 AND (blocked_until IS NULL OR blocked_until <= $2)",
    )
    .bind(one_day_ago)
    .bind(now)
    .execute(pool)
    .await
    .map_err(|e| format!("cleanup rate_limits: {e}"))?
    .rows_affected();

    let soft_deleted_posts =
        sqlx::query("DELETE FROM posts WHERE deleted_at IS NOT NULL AND deleted_at <= $1")
            .bind(thirty_days_ago)
            .execute(pool)
            .await
            .map_err(|e| format!("cleanup posts: {e}"))?
            .rows_affected();

    let soft_deleted_trips =
        sqlx::query("DELETE FROM trips WHERE deleted_at IS NOT NULL AND deleted_at <= $1")
            .bind(thirty_days_ago)
            .execute(pool)
            .await
            .map_err(|e| format!("cleanup trips: {e}"))?
            .rows_affected();

    let _ = sqlx::query("DELETE FROM photos WHERE deleted_at IS NOT NULL AND deleted_at <= $1")
        .bind(seven_days_ago)
        .execute(pool)
        .await;

    let mut orphan_photo_files_deleted: u64 = 0;
    if state.config.storage_dir.exists() {
        let active_rows = sqlx::query("SELECT storage_key, thumb_key FROM photos")
            .fetch_all(pool)
            .await
            .unwrap_or_default();
        let mut active_keys: HashSet<String> = HashSet::new();
        for row in active_rows {
            if let Ok(sk) = row.try_get::<String, _>("storage_key") {
                active_keys.insert(sk);
            }
            if let Ok(tk) = row.try_get::<String, _>("thumb_key") {
                active_keys.insert(tk);
            }
        }
        orphan_photo_files_deleted = reclaim_orphan_files(
            &state.config.storage_dir,
            &active_keys,
            Duration::from_secs(3600),
        );
    }

    let raw_analytics_purged = sqlx::query(
        r#"
        DELETE FROM web_analytics_events
        WHERE id IN (
            SELECT id FROM web_analytics_events
            WHERE occurred_at < $1
            ORDER BY occurred_at ASC
            LIMIT $2
        )
        "#,
    )
    .bind(raw_cutoff)
    .bind(CLEANUP_PURGE_BATCH_SIZE)
    .execute(pool)
    .await
    .map_err(|e| format!("purge web_analytics_events: {e}"))?
    .rows_affected();

    let legacy_events_purged = sqlx::query(
        r#"
        DELETE FROM user_events
        WHERE id IN (
            SELECT id FROM user_events
            WHERE created_at < $1
            ORDER BY created_at ASC
            LIMIT $2
        )
        "#,
    )
    .bind(raw_cutoff)
    .bind(CLEANUP_PURGE_BATCH_SIZE)
    .execute(pool)
    .await
    .map_err(|e| format!("purge user_events: {e}"))?
    .rows_affected();

    let salts_purged = sqlx::query("DELETE FROM analytics_daily_salts WHERE salt_date < $1")
        .bind(today_utc)
        .execute(pool)
        .await
        .map_err(|e| format!("purge analytics_daily_salts: {e}"))?
        .rows_affected();

    let daily_rollups_purged =
        sqlx::query("DELETE FROM analytics_daily_metrics WHERE metric_date < $1")
            .bind(rollup_cutoff_date)
            .execute(pool)
            .await
            .map_err(|e| format!("purge analytics_daily_metrics: {e}"))?
            .rows_affected();

    let entity_rollups_purged =
        sqlx::query("DELETE FROM analytics_entity_rollups WHERE metric_date < $1")
            .bind(rollup_cutoff_date)
            .execute(pool)
            .await
            .map_err(|e| format!("purge analytics_entity_rollups: {e}"))?
            .rows_affected();

    tracing::info!(
        expired_sessions,
        expired_auth_tokens,
        expired_invites,
        stale_rate_limits,
        soft_deleted_posts,
        soft_deleted_trips,
        orphan_photo_files_deleted,
        raw_analytics_purged,
        legacy_events_purged,
        salts_purged,
        analytics_rollups_purged = daily_rollups_purged + entity_rollups_purged,
        "cleanup.hourly complete"
    );
    Ok(())
}

fn reclaim_orphan_files(root: &Path, active_keys: &HashSet<String>, grace: Duration) -> u64 {
    let mut deleted: u64 = 0;
    let now = SystemTime::now();
    let mut stack = vec![root.to_path_buf()];

    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let Ok(rel) = path.strip_prefix(root) else {
                continue;
            };
            let key = rel.to_string_lossy().replace('\\', "/");
            if active_keys.contains(&key) {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let Ok(modified) = meta.modified() else {
                continue;
            };
            if let Ok(age) = now.duration_since(modified)
                && age >= grace
                && std::fs::remove_file(&path).is_ok()
            {
                deleted += 1;
            }
        }
    }
    deleted
}
