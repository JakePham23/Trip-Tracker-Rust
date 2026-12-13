use std::collections::HashMap;
use std::time::{Duration, Instant};

use chrono::{DateTime, Duration as ChronoDuration, LocalResult, NaiveDate, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
use uuid::Uuid;

pub const EARTH_RADIUS_METERS: f64 = 6_371_000.0;
const OSRM_MAX_TABLE_COORDS: usize = 25;

pub fn haversine_m(lat1: f64, lng1: f64, lat2: f64, lng2: f64) -> f64 {
    let d_lat = (lat2 - lat1).to_radians();
    let d_lng = (lng2 - lng1).to_radians();
    let r_lat1 = lat1.to_radians();
    let r_lat2 = lat2.to_radians();
    let a = (d_lat / 2.0).sin().powi(2) + r_lat1.cos() * r_lat2.cos() * (d_lng / 2.0).sin().powi(2);
    let clamped = a.clamp(0.0, 1.0);
    let c = 2.0 * clamped.sqrt().atan2((1.0 - clamped).sqrt());
    EARTH_RADIUS_METERS * c
}

pub fn round_coord(val: f64, decimals: i32) -> f64 {
    let factor = 10f64.powi(decimals);
    (val * factor).round() / factor
}

fn encode_signed_number(num: i64, out: &mut String) {
    let mut sgn_num = num << 1;
    if num < 0 {
        sgn_num = !sgn_num;
    }
    while sgn_num >= 0x20 {
        let ch = ((0x20 | (sgn_num & 0x1f)) + 63) as u8 as char;
        out.push(ch);
        sgn_num >>= 5;
    }
    out.push(((sgn_num + 63) as u8) as char);
}

pub fn encode_polyline(points: &[(f64, f64)]) -> String {
    let factor = 100_000.0;
    let mut out = String::new();
    let mut prev_lat = 0i64;
    let mut prev_lng = 0i64;
    for &(lat, lng) in points {
        let ilat = (lat * factor).round() as i64;
        let ilng = (lng * factor).round() as i64;
        encode_signed_number(ilat - prev_lat, &mut out);
        encode_signed_number(ilng - prev_lng, &mut out);
        prev_lat = ilat;
        prev_lng = ilng;
    }
    out
}

pub fn build_fallback_leg(from: (f64, f64), to: (f64, f64), profile: &str) -> (i64, i64, String) {
    let dist_m = haversine_m(from.0, from.1, to.0, to.1).round() as i64;
    let speed_mps = if profile == "walking" { 1.25 } else { 8.33 };
    let dur_s = ((dist_m as f64) / speed_mps).round().max(60.0) as i64;
    let geom = encode_polyline(&[from, to]);
    (dist_m, dur_s, geom)
}

fn osrm_base_url() -> String {
    std::env::var("OSRM_BASE_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "https://router.project-osrm.org".to_string())
        .trim_end_matches('/')
        .to_string()
}

pub async fn fetch_osrm_leg(
    client: &tt_auth::reqwest::Client,
    from: (f64, f64),
    to: (f64, f64),
    profile: &str,
) -> Option<(i64, i64, String, &'static str)> {
    let base = osrm_base_url();
    let osrm_prof = if profile == "walking" { "foot" } else { "car" };
    let url = format!(
        "{base}/route/v1/{osrm_prof}/{},{};{},{}?overview=full&geometries=polyline",
        from.1, from.0, to.1, to.0
    );
    let res = client
        .get(&url)
        .header("Accept", "application/json")
        .header("User-Agent", "TripTracker/1.0")
        .send()
        .await
        .ok()?;
    if !res.status().is_success() {
        return None;
    }
    let data: Value = res.json().await.ok()?;
    if data["code"].as_str() != Some("Ok") {
        return None;
    }
    let route = data["routes"].as_array()?.first()?;
    let dist = route["distance"].as_f64()?.round() as i64;
    let dur = route["duration"].as_f64()?.round() as i64;
    let geom = route["geometry"].as_str()?.to_string();
    Some((dist, dur, geom, "osrm"))
}

pub async fn calculate_route_legs(
    pool: &PgPool,
    points: &[(f64, f64)],
    profile: &str,
) -> Vec<Value> {
    let client = tt_auth::reqwest::Client::builder()
        .timeout(Duration::from_secs(4))
        .build()
        .unwrap_or_default();
    let started = Instant::now();
    let mut legs = Vec::with_capacity(points.len().saturating_sub(1));

    for pair in points.windows(2) {
        let from = pair[0];
        let to = pair[1];
        if (from.0 - to.0).abs() < f64::EPSILON && (from.1 - to.1).abs() < f64::EPSILON {
            legs.push(json!({
                "from": { "lat": from.0, "lng": from.1 },
                "to": { "lat": to.0, "lng": to.1 },
                "distanceM": 0,
                "durationS": 0,
                "geometry": "",
                "source": "cache",
            }));
            continue;
        }

        let cached = sqlx::query(
            r#"SELECT distance_m, duration_s, geometry FROM route_legs
               WHERE profile = $1 AND from_lat = $2 AND from_lng = $3 AND to_lat = $4 AND to_lng = $5
               LIMIT 1"#,
        )
        .bind(profile)
        .bind(from.0)
        .bind(from.1)
        .bind(to.0)
        .bind(to.1)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();

        if let Some(c) = cached {
            let dist = c.try_get::<f64, _>("distance_m").unwrap_or(0.0).round() as i64;
            let dur = c.try_get::<f64, _>("duration_s").unwrap_or(0.0).round() as i64;
            let geom: String = c.try_get("geometry").unwrap_or_default();
            legs.push(json!({
                "from": { "lat": from.0, "lng": from.1 },
                "to": { "lat": to.0, "lng": to.1 },
                "distanceM": dist,
                "durationS": dur,
                "geometry": geom,
                "source": "cache",
            }));
            continue;
        }

        let fetched = if started.elapsed().as_millis() < 6_000 {
            fetch_osrm_leg(&client, from, to, profile).await
        } else {
            None
        };

        if let Some((dist, dur, geom, provider)) = fetched {
            let _ = sqlx::query(
                r#"INSERT INTO route_legs (id, profile, from_lat, from_lng, to_lat, to_lng, distance_m, duration_s, geometry, provider)
                   VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
                   ON CONFLICT DO NOTHING"#,
            )
            .bind(Uuid::new_v4().to_string())
            .bind(profile)
            .bind(from.0)
            .bind(from.1)
            .bind(to.0)
            .bind(to.1)
            .bind(dist as f64)
            .bind(dur as f64)
            .bind(&geom)
            .bind(provider)
            .execute(pool)
            .await;

            legs.push(json!({
                "from": { "lat": from.0, "lng": from.1 },
                "to": { "lat": to.0, "lng": to.1 },
                "distanceM": dist,
                "durationS": dur,
                "geometry": geom,
                "source": "provider",
            }));
        } else {
            let (dist, dur, geom) = build_fallback_leg(from, to, profile);
            legs.push(json!({
                "from": { "lat": from.0, "lng": from.1 },
                "to": { "lat": to.0, "lng": to.1 },
                "distanceM": dist,
                "durationS": dur,
                "geometry": geom,
                "source": "fallback",
            }));
        }
    }

    legs
}

pub struct TravelMatrix {
    pub durations_s: Vec<Vec<f64>>,
    pub distances_m: Vec<Vec<f64>>,
    pub source: &'static str,
}

pub async fn fetch_osrm_table_matrix(
    client: &tt_auth::reqwest::Client,
    coords: &[(f64, f64)],
    profile: &str,
) -> Option<(Vec<Vec<Option<f64>>>, Vec<Vec<Option<f64>>>)> {
    if coords.len() < 2 || coords.len() > OSRM_MAX_TABLE_COORDS {
        return None;
    }
    let base = osrm_base_url();
    let osrm_prof = if profile == "walking" { "foot" } else { "car" };
    let coord_str: String = coords
        .iter()
        .map(|&(lat, lng)| format!("{lng:.5},{lat:.5}"))
        .collect::<Vec<_>>()
        .join(";");
    let url = format!("{base}/table/v1/{osrm_prof}/{coord_str}?annotations=duration,distance");

    let res = client
        .get(&url)
        .header("Accept", "application/json")
        .header("User-Agent", "TripTracker/1.0")
        .timeout(Duration::from_secs(2))
        .send()
        .await
        .ok()?;
    if !res.status().is_success() {
        return None;
    }
    let data: Value = res.json().await.ok()?;
    if data["code"].as_str() != Some("Ok") {
        return None;
    }
    let dur_rows = data["durations"].as_array()?;
    let dist_rows = data["distances"].as_array()?;
    if dur_rows.len() != coords.len() || dist_rows.len() != coords.len() {
        return None;
    }

    let n = coords.len();
    let mut durations = vec![vec![None; n]; n];
    let mut distances = vec![vec![None; n]; n];
    for i in 0..n {
        let d_row = dur_rows[i].as_array()?;
        let s_row = dist_rows[i].as_array()?;
        if d_row.len() != n || s_row.len() != n {
            return None;
        }
        for j in 0..n {
            durations[i][j] = d_row[j].as_f64();
            distances[i][j] = s_row[j].as_f64();
        }
    }
    Some((durations, distances))
}

#[derive(Hash, Eq, PartialEq)]
struct RoundedPairKey(i64, i64, i64, i64);

fn pair_key(from: (f64, f64), to: (f64, f64)) -> RoundedPairKey {
    RoundedPairKey(
        (round_coord(from.0, 5) * 100_000.0).round() as i64,
        (round_coord(from.1, 5) * 100_000.0).round() as i64,
        (round_coord(to.0, 5) * 100_000.0).round() as i64,
        (round_coord(to.1, 5) * 100_000.0).round() as i64,
    )
}

pub async fn build_travel_matrix(
    pool: &PgPool,
    coords: &[(f64, f64)],
    profile: &str,
) -> TravelMatrix {
    let n = coords.len();
    if n <= 1 {
        return TravelMatrix {
            durations_s: vec![vec![0.0; n]; n],
            distances_m: vec![vec![0.0; n]; n],
            source: "cache",
        };
    }

    let rounded: Vec<(f64, f64)> = coords
        .iter()
        .map(|&(lat, lng)| (round_coord(lat, 5), round_coord(lng, 5)))
        .collect();

    let mut dur_opt: Vec<Vec<Option<f64>>> = vec![vec![None; n]; n];
    let mut dist_opt: Vec<Vec<Option<f64>>> = vec![vec![None; n]; n];
    for i in 0..n {
        dur_opt[i][i] = Some(0.0);
        dist_opt[i][i] = Some(0.0);
    }

    let lats: Vec<f64> = rounded.iter().map(|c| c.0).collect();
    let lngs: Vec<f64> = rounded.iter().map(|c| c.1).collect();
    let cached_rows = sqlx::query(
        r#"SELECT from_lat, from_lng, to_lat, to_lng, distance_m, duration_s
           FROM route_legs
           WHERE profile = $1
             AND from_lat = ANY($2) AND from_lng = ANY($3)
             AND to_lat = ANY($2) AND to_lng = ANY($3)"#,
    )
    .bind(profile)
    .bind(&lats)
    .bind(&lngs)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let mut cache_map: HashMap<RoundedPairKey, (f64, f64)> = HashMap::new();
    for row in cached_rows {
        if let (Ok(fl), Ok(fg), Ok(tl), Ok(tg), Ok(dm), Ok(ds)) = (
            row.try_get::<f64, _>("from_lat"),
            row.try_get::<f64, _>("from_lng"),
            row.try_get::<f64, _>("to_lat"),
            row.try_get::<f64, _>("to_lng"),
            row.try_get::<f64, _>("distance_m"),
            row.try_get::<f64, _>("duration_s"),
        ) {
            cache_map.insert(pair_key((fl, fg), (tl, tg)), (ds, dm));
        }
    }

    let mut missing_any = false;
    for i in 0..n {
        for j in 0..n {
            if i == j {
                continue;
            }
            if (rounded[i].0 - rounded[j].0).abs() < f64::EPSILON
                && (rounded[i].1 - rounded[j].1).abs() < f64::EPSILON
            {
                dur_opt[i][j] = Some(0.0);
                dist_opt[i][j] = Some(0.0);
            } else if let Some(&(ds, dm)) = cache_map.get(&pair_key(rounded[i], rounded[j])) {
                dur_opt[i][j] = Some(ds);
                dist_opt[i][j] = Some(dm);
            } else {
                missing_any = true;
            }
        }
    }

    if !missing_any {
        return TravelMatrix {
            durations_s: dur_opt
                .into_iter()
                .map(|r| r.into_iter().map(|v| v.unwrap_or(0.0)).collect())
                .collect(),
            distances_m: dist_opt
                .into_iter()
                .map(|r| r.into_iter().map(|v| v.unwrap_or(0.0)).collect())
                .collect(),
            source: "cache",
        };
    }

    let mut used_osrm = false;
    let mut used_fallback = false;
    if n <= OSRM_MAX_TABLE_COORDS {
        let client = tt_auth::reqwest::Client::builder()
            .timeout(Duration::from_secs(2))
            .build()
            .unwrap_or_default();
        if let Some((osrm_dur, osrm_dist)) = fetch_osrm_table_matrix(&client, &rounded, profile).await
        {
            used_osrm = true;
            for i in 0..n {
                for j in 0..n {
                    if dur_opt[i][j].is_none()
                        && let (Some(d), Some(m)) = (osrm_dur[i][j], osrm_dist[i][j])
                    {
                        dur_opt[i][j] = Some(d);
                        dist_opt[i][j] = Some(m);
                    }
                }
            }
        }
    }

    let mut durations_s = vec![vec![0.0; n]; n];
    let mut distances_m = vec![vec![0.0; n]; n];
    for i in 0..n {
        for j in 0..n {
            if i == j {
                continue;
            }
            if let (Some(d), Some(m)) = (dur_opt[i][j], dist_opt[i][j]) {
                durations_s[i][j] = d;
                distances_m[i][j] = m;
            } else {
                used_fallback = true;
                let (dist_m, dur_s, _) = build_fallback_leg(rounded[i], rounded[j], profile);
                durations_s[i][j] = dur_s as f64;
                distances_m[i][j] = dist_m as f64;
            }
        }
    }

    let source = if used_osrm && !used_fallback {
        "osrm"
    } else if used_osrm {
        "osrm+fallback"
    } else {
        "fallback"
    };

    TravelMatrix {
        durations_s,
        distances_m,
        source,
    }
}

#[derive(Debug, Clone)]
pub struct OptimizableStop {
    pub id: String,
    pub lat: Option<f64>,
    pub lng: Option<f64>,
    pub start_time: String,
    pub duration_min: i32,
    pub locked: bool,
}

#[derive(Debug, Clone)]
pub struct OptimizedDayResult {
    pub ordered_stop_ids: Vec<String>,
    pub updated_start_times: Vec<(String, String)>,
    pub total_distance_m: i64,
    pub total_duration_s: i64,
    pub changed: bool,
    pub time_cascade_overflow: bool,
    pub overflow_stop_ids: Vec<String>,
}

pub fn parse_hhmm_minutes(hhmm: &str) -> i32 {
    let mut parts = hhmm.trim().split(':');
    let h = parts
        .next()
        .and_then(|s| s.parse::<i32>().ok())
        .unwrap_or(9)
        .clamp(0, 23);
    let m = parts
        .next()
        .and_then(|s| s.parse::<i32>().ok())
        .unwrap_or(0)
        .clamp(0, 59);
    h * 60 + m
}

pub fn format_minutes_hhmm(total_min: i32) -> String {
    let clamped = total_min.clamp(0, 23 * 60 + 59);
    format!("{:02}:{:02}", clamped / 60, clamped % 60)
}

fn route_totals_for_order(
    order: &[usize],
    geo_index_by_stop: &[Option<usize>],
    durations_s: &[Vec<f64>],
    distances_m: &[Vec<f64>],
) -> (f64, f64) {
    let mut total_dur = 0.0;
    let mut total_dist = 0.0;
    let mut prev_geo: Option<usize> = None;
    for &slot in order {
        if let Some(g) = geo_index_by_stop[slot] {
            if let Some(pg) = prev_geo {
                total_dur += durations_s[pg][g];
                total_dist += distances_m[pg][g];
            }
            prev_geo = Some(g);
        }
    }
    (total_dur, total_dist)
}

pub fn optimize_day_stops(
    stops: &[OptimizableStop],
    durations_s: &[Vec<f64>],
    distances_m: &[Vec<f64>],
    geo_index_by_stop: &[Option<usize>],
    cascade_times: bool,
) -> OptimizedDayResult {
    let n = stops.len();
    if n == 0 {
        return OptimizedDayResult {
            ordered_stop_ids: Vec::new(),
            updated_start_times: Vec::new(),
            total_distance_m: 0,
            total_duration_s: 0,
            changed: false,
            time_cascade_overflow: false,
            overflow_stop_ids: Vec::new(),
        };
    }

    let movable_slots: Vec<usize> = (0..n)
        .filter(|&i| !stops[i].locked && geo_index_by_stop[i].is_some())
        .collect();

    let original_order: Vec<usize> = (0..n).collect();
    if movable_slots.len() < 2 {
        let (tot_dur, tot_dist) = route_totals_for_order(
            &original_order,
            geo_index_by_stop,
            durations_s,
            distances_m,
        );
        return OptimizedDayResult {
            ordered_stop_ids: stops.iter().map(|s| s.id.clone()).collect(),
            updated_start_times: stops
                .iter()
                .map(|s| (s.id.clone(), s.start_time.clone()))
                .collect(),
            total_distance_m: tot_dist.round() as i64,
            total_duration_s: tot_dur.round() as i64,
            changed: false,
            time_cascade_overflow: false,
            overflow_stop_ids: Vec::new(),
        };
    }

    // Nearest-neighbor construction over movable slots, anchored by preceding fixed geocoded stop if present.
    let anchor_geo: Option<usize> = (0..movable_slots[0])
        .rev()
        .find_map(|idx| geo_index_by_stop[idx]);

    let m = movable_slots.len();
    let mut remaining: Vec<usize> = movable_slots.clone();
    let mut nn_slots: Vec<usize> = Vec::with_capacity(m);

    let mut current_geo = if let Some(ag) = anchor_geo {
        ag
    } else {
        let first_slot = remaining.remove(0);
        nn_slots.push(first_slot);
        geo_index_by_stop[first_slot].expect("movable slot must have geo")
    };

    while !remaining.is_empty() {
        let mut best_pos = 0;
        let mut best_cost = f64::INFINITY;
        for (idx, &slot) in remaining.iter().enumerate() {
            let g = geo_index_by_stop[slot].expect("movable slot must have geo");
            let cost = durations_s[current_geo][g];
            if cost < best_cost {
                best_cost = cost;
                best_pos = idx;
            }
        }
        let chosen_slot = remaining.remove(best_pos);
        nn_slots.push(chosen_slot);
        current_geo = geo_index_by_stop[chosen_slot].expect("movable slot must have geo");
    }

    // Build full interleaved order and run deterministic 2-opt on movable_slots.
    let build_full_order = |movable_seq: &[usize]| -> Vec<usize> {
        let mut full: Vec<usize> = (0..n).collect();
        for (idx, &slot_pos) in movable_slots.iter().enumerate() {
            full[slot_pos] = movable_seq[idx];
        }
        full
    };

    let mut best_movable = nn_slots;
    let mut best_full = build_full_order(&best_movable);
    let (mut best_dur, mut best_dist) =
        route_totals_for_order(&best_full, geo_index_by_stop, durations_s, distances_m);

    let mut improved = true;
    while improved {
        improved = false;
        for i in 0..(m.saturating_sub(1)) {
            for j in (i + 1)..m {
                let mut candidate_movable = best_movable.clone();
                candidate_movable[i..=j].reverse();
                let candidate_full = build_full_order(&candidate_movable);
                let (cand_dur, cand_dist) = route_totals_for_order(
                    &candidate_full,
                    geo_index_by_stop,
                    durations_s,
                    distances_m,
                );
                if cand_dur + 1e-6 < best_dur {
                    best_movable = candidate_movable;
                    best_full = candidate_full;
                    best_dur = cand_dur;
                    best_dist = cand_dist;
                    improved = true;
                }
            }
        }
    }

    let order_changed = best_full.iter().enumerate().any(|(i, &slot)| i != slot);
    let ordered_stop_ids: Vec<String> = best_full.iter().map(|&s| stops[s].id.clone()).collect();

    let mut updated_start_times: Vec<(String, String)> = Vec::with_capacity(n);
    let mut time_cascade_overflow = false;
    let mut overflow_stop_ids = Vec::new();

    if cascade_times {
        let mut prev_min = parse_hhmm_minutes(&stops[0].start_time);
        updated_start_times.push((
            stops[best_full[0]].id.clone(),
            format_minutes_hhmm(prev_min),
        ));
        let mut overflow_mode = false;

        for pos in 1..n {
            let prev_idx = best_full[pos - 1];
            let curr_idx = best_full[pos];
            let leg_s = match (geo_index_by_stop[prev_idx], geo_index_by_stop[curr_idx]) {
                (Some(g1), Some(g2)) => durations_s[g1][g2],
                _ => 0.0,
            };
            let travel_min = if leg_s > 0.0 {
                (leg_s / 60.0).ceil() as i32
            } else {
                0
            };
            let candidate = prev_min + stops[prev_idx].duration_min.max(0) + travel_min;

            if !overflow_mode && candidate <= 1439 {
                prev_min = candidate;
                updated_start_times
                    .push((stops[curr_idx].id.clone(), format_minutes_hhmm(prev_min)));
            } else {
                overflow_mode = true;
                let remaining_stops = (n - pos) as i32;
                if prev_min + remaining_stops <= 1439 {
                    prev_min += 1;
                    updated_start_times
                        .push((stops[curr_idx].id.clone(), format_minutes_hhmm(prev_min)));
                } else {
                    time_cascade_overflow = true;
                    overflow_stop_ids.push(stops[curr_idx].id.clone());
                    updated_start_times.push((
                        stops[curr_idx].id.clone(),
                        stops[curr_idx].start_time.clone(),
                    ));
                }
            }
        }
    } else {
        for &slot in &best_full {
            updated_start_times.push((stops[slot].id.clone(), stops[slot].start_time.clone()));
        }
    }

    OptimizedDayResult {
        ordered_stop_ids,
        updated_start_times,
        total_distance_m: best_dist.round() as i64,
        total_duration_s: best_dur.round() as i64,
        changed: order_changed,
        time_cascade_overflow,
        overflow_stop_ids,
    }
}

// ─── RFC 5545 iCalendar Helpers ───────────────────────────────────────────────

pub fn escape_ical_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => out.push_str("\\\\"),
            ';' => out.push_str("\\;"),
            ',' => out.push_str("\\,"),
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push_str("\\n");
            }
            '\n' => out.push_str("\\n"),
            _ => out.push(ch),
        }
    }
    out
}

pub fn fold_ical_line(line: &str) -> String {
    if line.len() <= 75 {
        return line.to_string();
    }
    let mut out = String::with_capacity(line.len() + 16);
    let mut start = 0;
    let mut first = true;
    while start < line.len() {
        let max_bytes = if first { 75 } else { 74 };
        if line.len() - start <= max_bytes {
            if !first {
                out.push_str("\r\n ");
            }
            out.push_str(&line[start..]);
            break;
        }
        let mut end = start;
        for (offset, ch) in line[start..].char_indices() {
            let next_end = start + offset + ch.len_utf8();
            if next_end - start > max_bytes {
                break;
            }
            end = next_end;
        }
        if end == start {
            // Single char > max_bytes (unreachable for UTF-8 <= 4 bytes, safety guard).
            let ch = line[start..].chars().next().unwrap();
            end = start + ch.len_utf8();
        }
        if !first {
            out.push_str("\r\n ");
        }
        out.push_str(&line[start..end]);
        start = end;
        first = false;
    }
    out
}

// ─── Chunked Multi-Stop Google Maps Export ────────────────────────────────────

#[derive(Debug, Clone)]
pub struct MapsExportStop {
    pub name: String,
    pub category: String,
    pub lat: Option<f64>,
    pub lng: Option<f64>,
    pub map_query: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MapsExportLeg {
    pub leg_index: usize,
    pub from_label: String,
    pub to_label: String,
    pub stop_count: usize,
    pub url: String,
}

pub fn build_chunked_google_maps_urls(
    stops: &[MapsExportStop],
    travel_mode: &str,
    hide_lodging: bool,
) -> Vec<MapsExportLeg> {
    let mode = if travel_mode == "walking" {
        "walking"
    } else {
        "driving"
    };

    let points: Vec<(String, String)> = stops
        .iter()
        .filter(|s| !(hide_lodging && s.category == "luu-tru"))
        .filter_map(|s| {
            let label = if s.name.trim().is_empty() {
                "Điểm dừng".to_string()
            } else {
                s.name.trim().to_string()
            };
            let query = match (s.lat, s.lng) {
                (Some(lat), Some(lng)) if lat.is_finite() && lng.is_finite() => {
                    format!("{lat:.5},{lng:.5}")
                }
                _ => {
                    let q = s
                        .map_query
                        .as_deref()
                        .map(str::trim)
                        .filter(|v| !v.is_empty())
                        .unwrap_or(label.as_str());
                    if q.is_empty() {
                        return None;
                    }
                    q.to_string()
                }
            };
            Some((label, query))
        })
        .collect();

    if points.len() < 2 {
        return Vec::new();
    }

    let mut legs = Vec::new();
    let mut start = 0usize;
    let mut leg_index = 1usize;
    while start + 1 < points.len() {
        // origin (1) + up to 9 waypoints + destination (1) = 11 points max => end = start + 10
        let end = (start + 10).min(points.len() - 1);
        let origin = &points[start];
        let dest = &points[end];
        let waypoints = &points[(start + 1)..end];

        let mut url = url::Url::parse("https://www.google.com/maps/dir/")
            .expect("static Google Maps URL must parse");
        {
            let mut qp = url.query_pairs_mut();
            qp.append_pair("api", "1");
            qp.append_pair("origin", &origin.1);
            qp.append_pair("destination", &dest.1);
            if !waypoints.is_empty() {
                let wp_str: String = waypoints
                    .iter()
                    .map(|p| p.1.as_str())
                    .collect::<Vec<_>>()
                    .join("|");
                qp.append_pair("waypoints", &wp_str);
            }
            qp.append_pair("travelmode", mode);
        }

        legs.push(MapsExportLeg {
            leg_index,
            from_label: origin.0.clone(),
            to_label: dest.0.clone(),
            stop_count: end - start + 1,
            url: url.to_string(),
        });

        leg_index += 1;
        start = end;
    }

    legs
}

fn resolve_local_to_utc(tz: Tz, date: NaiveDate, time: NaiveTime) -> DateTime<Utc> {
    let naive = date.and_time(time);
    match tz.from_local_datetime(&naive) {
        LocalResult::Single(dt) => dt.with_timezone(&Utc),
        LocalResult::Ambiguous(earliest, _) => earliest.with_timezone(&Utc),
        LocalResult::None => {
            // Spring-forward DST gap: shift forward in 15-min increments up to 3 hours.
            for step in 1..=12 {
                let shifted = naive + ChronoDuration::minutes(step * 15);
                if let Some(dt) = tz.from_local_datetime(&shifted).earliest() {
                    return dt.with_timezone(&Utc);
                }
            }
            Utc.from_utc_datetime(&naive)
        }
    }
}

pub fn build_trip_ics(
    trip: &Value,
    anchor_date: Option<&str>,
    now_utc: DateTime<Utc>,
) -> Result<String, &'static str> {
    let tz_str = trip
        .get("timezone")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Asia/Ho_Chi_Minh");
    let tz: Tz = tz_str.parse().unwrap_or(chrono_tz::Asia::Ho_Chi_Minh);

    let trip_start_date = trip
        .get("startDate")
        .or_else(|| trip.get("start_date"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok());

    let anchor_parsed = anchor_date
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok());

    let base_date = trip_start_date.or(anchor_parsed);

    let days_arr = trip
        .get("days")
        .and_then(|v| v.as_array())
        .map(|a| a.as_slice())
        .unwrap_or(&[]);

    let mut lines: Vec<String> = vec![
        "BEGIN:VCALENDAR".to_string(),
        "VERSION:2.0".to_string(),
        "PRODID:-//TripTracker//Itinerary//VI".to_string(),
        "CALSCALE:GREGORIAN".to_string(),
        "METHOD:PUBLISH".to_string(),
    ];

    if let Some(trip_name) = trip
        .get("name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        lines.push(format!("X-WR-CALNAME:{}", escape_ical_text(trip_name)));
    }

    let dtstamp = now_utc.format("%Y%m%dT%H%M%SZ").to_string();
    let mut dated_days = 0usize;

    for (idx, day) in days_arr.iter().enumerate() {
        let day_pos = day
            .get("position")
            .and_then(|v| v.as_i64())
            .unwrap_or(idx as i64);
        let day_date = day
            .get("date")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
            .or_else(|| base_date.and_then(|b| b.checked_add_signed(ChronoDuration::days(day_pos))));

        let Some(resolved_date) = day_date else {
            continue;
        };
        dated_days += 1;

        let stops_arr = day
            .get("stops")
            .and_then(|v| v.as_array())
            .map(|a| a.as_slice())
            .unwrap_or(&[]);

        for stop in stops_arr {
            let stop_id = stop
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("stop");
            let start_str = stop
                .get("startTime")
                .and_then(|v| v.as_str())
                .unwrap_or("09:00");
            let total_min = parse_hhmm_minutes(start_str);
            let h = (total_min / 60).clamp(0, 23) as u32;
            let m = (total_min % 60).clamp(0, 59) as u32;
            let start_time = NaiveTime::from_hms_opt(h, m, 0)
                .unwrap_or_else(|| NaiveTime::from_hms_opt(9, 0, 0).unwrap());

            let duration_min = stop
                .get("durationMin")
                .and_then(|v| v.as_i64())
                .unwrap_or(60)
                .max(1);

            let dt_start = resolve_local_to_utc(tz, resolved_date, start_time);
            let dt_end = dt_start + ChronoDuration::minutes(duration_min);

            let summary = stop
                .get("customName")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    stop.get("place")
                        .and_then(|p| p.get("name"))
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                })
                .unwrap_or("Điểm dừng");

            lines.push("BEGIN:VEVENT".to_string());
            lines.push(format!("UID:{stop_id}@triptracker.local"));
            lines.push(format!("DTSTAMP:{dtstamp}"));
            lines.push(format!("DTSTART:{}", dt_start.format("%Y%m%dT%H%M%SZ")));
            lines.push(format!("DTEND:{}", dt_end.format("%Y%m%dT%H%M%SZ")));
            lines.push(format!("SUMMARY:{}", escape_ical_text(summary)));

            let location = stop
                .get("place")
                .and_then(|p| {
                    p.get("mapQuery")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .or_else(|| {
                            p.get("area")
                                .and_then(|v| v.as_str())
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                        })
                });
            if let Some(loc) = location {
                lines.push(format!("LOCATION:{}", escape_ical_text(loc)));
            }

            let lat = stop
                .get("lat")
                .and_then(|v| v.as_f64())
                .or_else(|| stop.get("place").and_then(|p| p.get("lat")).and_then(|v| v.as_f64()));
            let lng = stop
                .get("lng")
                .and_then(|v| v.as_f64())
                .or_else(|| stop.get("place").and_then(|p| p.get("lng")).and_then(|v| v.as_f64()));
            if let (Some(la), Some(ln)) = (lat, lng)
                && la.is_finite()
                && ln.is_finite()
            {
                lines.push(format!("GEO:{la:.6};{ln:.6}"));
            }

            if let Some(note) = stop
                .get("note")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                lines.push(format!("DESCRIPTION:{}", escape_ical_text(note)));
            }

            lines.push("END:VEVENT".to_string());
        }
    }

    if dated_days == 0 {
        return Err("Chuyến đi chưa có ngày khởi hành để xuất lịch .ics.");
    }

    lines.push("END:VCALENDAR".to_string());

    let folded: Vec<String> = lines.iter().map(|l| fold_ical_line(l)).collect();
    let mut out = folded.join("\r\n");
    out.push_str("\r\n");
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_optimize_12_stops_under_2s_and_locks_anchors() {
        let started = Instant::now();
        // 12 stops along a line, scrambled, with index 0 locked and index 5 un-geocoded.
        let coords_pool = [
            (11.9400, 108.4300), // 0: locked anchor
            (11.9490, 108.4390), // 9
            (11.9420, 108.4320), // 2
            (11.9470, 108.4370), // 7
            (11.9440, 108.4340), // 4
            // index 5 is un-geocoded
            (11.9410, 108.4310), // 1
            (11.9480, 108.4380), // 8
            (11.9430, 108.4330), // 3
            (11.9460, 108.4360), // 6
            (11.9450, 108.4350), // 5
            (11.9500, 108.4400), // 10
        ];

        let mut stops = Vec::new();
        let mut geo_coords = Vec::new();
        let mut geo_idx = Vec::new();
        let mut c_ptr = 0;

        for i in 0..12 {
            if i == 5 {
                stops.push(OptimizableStop {
                    id: format!("stop-{i}"),
                    lat: None,
                    lng: None,
                    start_time: "10:00".to_string(),
                    duration_min: 30,
                    locked: false,
                });
                geo_idx.push(None);
            } else {
                let (la, ln) = coords_pool[c_ptr];
                c_ptr += 1;
                let g = geo_coords.len();
                geo_coords.push((la, ln));
                geo_idx.push(Some(g));
                stops.push(OptimizableStop {
                    id: format!("stop-{i}"),
                    lat: Some(la),
                    lng: Some(ln),
                    start_time: "08:00".to_string(),
                    duration_min: 30,
                    locked: i == 0,
                });
            }
        }

        let m = geo_coords.len();
        let mut durations = vec![vec![0.0; m]; m];
        let mut distances = vec![vec![0.0; m]; m];
        for i in 0..m {
            for j in 0..m {
                if i != j {
                    let (dm, ds, _) = build_fallback_leg(geo_coords[i], geo_coords[j], "driving");
                    distances[i][j] = dm as f64;
                    durations[i][j] = ds as f64;
                }
            }
        }

        let res = optimize_day_stops(&stops, &durations, &distances, &geo_idx, true);
        assert!(started.elapsed().as_secs_f64() < 2.0);
        assert!(res.changed);
        assert_eq!(res.ordered_stop_ids.len(), 12);
        assert_eq!(res.ordered_stop_ids[0], "stop-0");
        assert_eq!(res.ordered_stop_ids[5], "stop-5");
    }

    #[test]
    fn test_cascade_times_no_2359_collapse() {
        let stops = vec![
            OptimizableStop {
                id: "s1".to_string(),
                lat: Some(10.77),
                lng: Some(106.69),
                start_time: "23:30".to_string(),
                duration_min: 25,
                locked: true,
            },
            OptimizableStop {
                id: "s2".to_string(),
                lat: Some(10.78),
                lng: Some(106.70),
                start_time: "23:40".to_string(),
                duration_min: 20,
                locked: false,
            },
            OptimizableStop {
                id: "s3".to_string(),
                lat: Some(10.79),
                lng: Some(106.71),
                start_time: "23:50".to_string(),
                duration_min: 20,
                locked: false,
            },
        ];
        let durations = vec![
            vec![0.0, 600.0, 1200.0],
            vec![600.0, 0.0, 600.0],
            vec![1200.0, 600.0, 0.0],
        ];
        let distances = vec![
            vec![0.0, 1000.0, 2000.0],
            vec![1000.0, 0.0, 1000.0],
            vec![2000.0, 1000.0, 0.0],
        ];
        let geo_idx = vec![Some(0), Some(1), Some(2)];

        let res = optimize_day_stops(&stops, &durations, &distances, &geo_idx, true);
        let times: Vec<&str> = res
            .updated_start_times
            .iter()
            .map(|(_, t)| t.as_str())
            .collect();
        // Tail stops should never collapse onto identical 23:59 values.
        assert_ne!(times[1], times[2]);
    }

    #[test]
    fn test_rfc5545_ics_export_and_utf8_folding() {
        let trip = json!({
            "name": "Chuyến đi Đà Lạt — Hồ Xuân Hương & Đồi Chè Cầu Đất siêu dài để kiểm tra ngắt dòng UTF-8 75 byte",
            "timezone": "Asia/Ho_Chi_Minh",
            "startDate": null,
            "days": [
                {
                    "position": 0,
                    "date": "2026-12-20",
                    "stops": [
                        {
                            "id": "stop-viet-1",
                            "startTime": "08:30",
                            "durationMin": 90,
                            "customName": "Ăn sáng Bánh Căn, Chả Ram; Gần Hồ Xuân Hương",
                            "note": "Ghi chú dòng 1\nGhi chú dòng 2, có dấu phẩy; và dấu chấm phẩy",
                            "lat": 11.940419,
                            "lng": 108.458313,
                            "place": {
                                "name": "Bánh Căn Đà Lạt",
                                "area": "Phường 1, Đà Lạt"
                            }
                        }
                    ]
                }
            ]
        });

        let now = Utc.with_ymd_and_hms(2026, 12, 13, 8, 0, 0).unwrap();
        let ics = build_trip_ics(&trip, None, now).expect("dated day should export");
        assert!(ics.contains("\r\n"));
        assert!(ics.contains("BEGIN:VCALENDAR\r\nVERSION:2.0\r\n"));
        // 08:30 ICT (UTC+7) == 01:30Z
        assert!(ics.contains("DTSTART:20261220T013000Z\r\n"));
        assert!(ics.contains("DTEND:20261220T030000Z\r\n"));
        assert!(ics.contains("GEO:11.940419;108.458313\r\n"));
        let unfolded = ics.replace("\r\n ", "");
        assert!(unfolded.contains("SUMMARY:Ăn sáng Bánh Căn\\, Chả Ram\\; Gần Hồ Xuân Hương"));
        assert!(unfolded.contains("DESCRIPTION:Ghi chú dòng 1\\nGhi chú dòng 2\\, có dấu phẩy\\; và dấu chấm phẩy"));

        for line in ics.split("\r\n").filter(|l| !l.is_empty()) {
            assert!(
                line.len() <= 75,
                "RFC 5545 line exceeds 75 octets ({} bytes): {line}",
                line.len()
            );
        }

        // Nullable start_date and nullable days.date without anchorDate must return error.
        let undated = json!({
            "name": "Chuyến đi chưa có ngày",
            "days": [{ "position": 0, "date": null, "stops": [] }]
        });
        assert!(build_trip_ics(&undated, None, now).is_err());
        assert!(build_trip_ics(&undated, Some("2026-12-25"), now).is_ok());
    }

    #[test]
    fn test_chunked_google_maps_urls_max_9_waypoints() {
        let mut stops = Vec::new();
        for i in 0..25 {
            stops.push(MapsExportStop {
                name: format!("Stop {i}"),
                category: if i == 12 {
                    "luu-tru".to_string()
                } else {
                    "hoat-dong".to_string()
                },
                lat: Some(10.7 + (i as f64) * 0.01),
                lng: Some(106.6 + (i as f64) * 0.01),
                map_query: None,
            });
        }

        let legs = build_chunked_google_maps_urls(&stops, "driving", false);
        assert_eq!(legs.len(), 3);
        assert_eq!(legs[0].stop_count, 11); // origin + 9 waypoints + dest
        assert_eq!(legs[1].stop_count, 11);
        assert_eq!(legs[2].stop_count, 5);
        assert_eq!(legs[0].to_label, legs[1].from_label);
        assert_eq!(legs[1].to_label, legs[2].from_label);

        let redacted_legs = build_chunked_google_maps_urls(&stops, "walking", true);
        assert!(redacted_legs
            .iter()
            .all(|l| !l.url.contains("10.82000%2C106.72000") && l.from_label != "Stop 12" && l.to_label != "Stop 12"));
    }
}
