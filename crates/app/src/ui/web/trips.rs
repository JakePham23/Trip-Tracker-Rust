use std::collections::{HashMap, HashSet};

use askama::Template;
use axum::extract::{Path, Query};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::json;
use sqlx::Row;

use crate::http::{AuthUser, apply_security_headers, authenticate_request};
use crate::state::{AppState, get_state};

use super::format::{
    category_label, day_accent_color, format_duration_vi, format_vnd, place_image_url,
    place_thumb_url, safe_json_script, stop_status_label, summarize_trip_days,
    transport_mode_label, trip_status_label, trip_visibility_label,
};
use super::{
    CompareQuery, SearchQuery, auth_ctx, not_found_response, render_html, render_private_html,
};

#[derive(Clone, Debug)]
pub struct TripCard {
    pub id: String,
    pub name: String,
    pub departure: String,
    pub start_date: String,
    pub status: String,
    pub status_label: String,
    pub visibility: String,
    pub visibility_label: String,
    pub owner_name: String,
    pub day_count: i64,
    pub stop_count: i64,
    pub done_stop_count: i64,
    pub member_count: i64,
    pub budget: i64,
    pub budget_formatted: String,
    pub cover_url: String,
}

#[derive(Clone, Debug)]
pub struct StopItem {
    pub id: String,
    pub version: i32,
    pub order: usize,
    pub name: String,
    pub place_id: String,
    pub thumb_url: String,
    pub hero_url: String,
    pub category: String,
    pub category_label: String,
    pub start_time: String,
    pub duration_min: i32,
    pub duration_text: String,
    pub note: String,
    pub cost: i64,
    pub cost_formatted: String,
    pub status: String,
    pub status_label: String,
    pub transport_mode: String,
    pub transport_label: String,
    pub photo_tips: String,
    pub trend_idea: String,
    pub reference_url: String,
    pub personal_review: String,
    pub personal_rating: i32,
    pub origin_name: String,
    pub origin_map_url: String,
    pub destination_name: String,
    pub map_url: String,
    pub google_maps_url: String,
    pub place_area: String,
    pub place_description: String,
    pub place_note: String,
    pub place_price_range: String,
    pub place_best_time: String,
    pub has_geo: bool,
    pub lat: Option<f64>,
    pub lng: Option<f64>,
}

#[derive(Clone, Debug)]
pub struct DaySection {
    pub id: String,
    pub day_index: usize,
    pub color: String,
    pub label: String,
    pub title: String,
    pub date: String,
    pub stop_count: usize,
    pub total_cost: i64,
    pub total_cost_formatted: String,
    pub total_duration_text: String,
    pub stops: Vec<StopItem>,
}

#[derive(Clone, Debug)]
pub(crate) struct TripStats {
    pub total_stops: usize,
    pub done_stops: usize,
    pub total_cost_formatted: String,
    pub budget_formatted: String,
    pub budget_pct: u32,
    pub budget_over: bool,
}

#[derive(Template)]
#[template(path = "web/trips.html")]
pub(crate) struct TripsTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
    trips: Vec<TripCard>,
    total_trips: usize,
    ongoing_count: usize,
    planning_count: usize,
    completed_count: usize,
    total_stops: i64,
}

#[derive(Template)]
#[template(path = "web/trips_public.html")]
pub(crate) struct TripsPublicTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
    query: String,
    trips: Vec<TripCard>,
}

#[derive(Template)]
#[template(path = "web/trip_public_detail.html")]
pub(crate) struct TripPublicDetailTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
    trip: TripCard,
    days: Vec<DaySection>,
    has_map: bool,
    map_json: String,
    stops_json: String,
    status_label: String,
    visibility_label: String,
    budget_formatted: String,
    total_cost_formatted: String,
    total_stops: usize,
    day_count: usize,
    hide_costs: bool,
}

#[derive(Template)]
#[template(path = "web/trips_compare.html")]
pub(crate) struct TripsCompareTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
    candidates: Vec<TripCard>,
    selected_a: String,
    selected_b: String,
    has_comparison: bool,
    left: TripCard,
    right: TripCard,
    has_map: bool,
    map_json: String,
}

#[derive(Clone, Debug)]
pub struct TripMemberItem {
    pub user_id: String,
    pub display_name: String,
    pub username: String,
    pub role: String,
    pub role_label: String,
    pub joined_at_text: String,
    pub notify: bool,
    pub is_me: bool,
    pub permissions_summary: String,
    pub permissions_badges: Vec<&'static str>,
}

#[derive(Template)]
#[template(path = "web/trip_detail.html")]
pub(crate) struct TripDetailTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
    trip: TripCard,
    days: Vec<DaySection>,
    has_map: bool,
    map_json: String,
    stops_json: String,
    status_label: String,
    visibility_label: String,
    budget_formatted: String,
    total_cost_formatted: String,
    budget_pct: u32,
    budget_over: bool,
    total_stops: usize,
    done_stops: usize,
    day_count: usize,
    is_member: bool,
    can_edit: bool,
    can_manage: bool,
    hide_costs_in_share: bool,
    current_user_id: String,
    current_user_role_label: String,
    members: Vec<TripMemberItem>,
    member_count: usize,
    editor_count: usize,
    viewer_count: usize,
}

#[derive(Template)]
#[template(path = "web/trip_edit.html")]
pub(crate) struct TripEditTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
    trip: TripCard,
    has_map: bool,
    map_json: String,
    can_edit: bool,
    can_manage: bool,
    hide_costs_in_share: bool,
    editor_json: String,
}

#[derive(Template)]
#[template(path = "web/share_trip.html")]
pub(crate) struct ShareTripTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
    share_token: String,
    trip: TripCard,
    days: Vec<DaySection>,
    has_map: bool,
    map_json: String,
    stops_json: String,
    status_label: String,
    budget_formatted: String,
    total_cost_formatted: String,
    total_stops: usize,
    day_count: usize,
    hide_costs: bool,
}

#[derive(Template)]
#[template(path = "web/join_trip.html")]
pub(crate) struct JoinTripTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
    token: String,
}

pub(crate) fn empty_trip() -> TripCard {
    TripCard {
        id: String::new(),
        name: String::new(),
        departure: String::new(),
        start_date: String::new(),
        status: String::new(),
        status_label: String::new(),
        visibility: String::new(),
        visibility_label: String::new(),
        owner_name: String::new(),
        day_count: 0,
        stop_count: 0,
        done_stop_count: 0,
        member_count: 1,
        budget: 0,
        budget_formatted: String::new(),
        cover_url: String::new(),
    }
}

pub(crate) fn build_trip_map_json(title: &str, days: &[DaySection]) -> (bool, String) {
    let mut items = Vec::new();
    for (day_idx, day) in days.iter().enumerate() {
        for (stop_idx, stop) in day.stops.iter().enumerate() {
            if let (Some(lat), Some(lng)) = (stop.lat, stop.lng)
                && lat.is_finite()
                && lng.is_finite()
            {
                let href = if stop.place_id.is_empty() {
                    String::new()
                } else {
                    format!("/library/{}", stop.place_id)
                };
                items.push(json!({
                    "id": stop.id,
                    "dayIndex": day_idx,
                    "dayLabel": day.label,
                    "order": stop_idx + 1,
                    "name": stop.name,
                    "meta": format!("{} • {} phút", stop.start_time, stop.duration_min),
                    "href": href,
                    "lat": lat,
                    "lng": lng,
                }));
            }
        }
    }
    let has_map = !items.is_empty();
    let payload = json!({
        "title": title,
        "drawRoutes": true,
        "items": items,
    });
    (has_map, safe_json_script(&payload))
}

pub(crate) fn build_trip_stops_json(
    trip_id: &str,
    days: &[DaySection],
    can_edit: bool,
    hide_costs: bool,
) -> String {
    let mut stops = Vec::new();
    for day in days {
        for s in &day.stops {
            stops.push(json!({
                "id": s.id,
                "version": s.version,
                "dayIndex": day.day_index,
                "dayLabel": day.label,
                "dayColor": day.color,
                "order": s.order,
                "name": s.name,
                "placeId": s.place_id,
                "thumbUrl": s.thumb_url,
                "heroUrl": s.hero_url,
                "category": s.category,
                "categoryLabel": s.category_label,
                "startTime": s.start_time,
                "durationMin": s.duration_min,
                "durationText": s.duration_text,
                "note": s.note,
                "cost": s.cost,
                "costFormatted": s.cost_formatted,
                "status": s.status,
                "statusLabel": s.status_label,
                "transportMode": s.transport_mode,
                "transportLabel": s.transport_label,
                "photoTips": s.photo_tips,
                "trendIdea": s.trend_idea,
                "referenceUrl": s.reference_url,
                "personalReview": s.personal_review,
                "personalRating": s.personal_rating,
                "originName": s.origin_name,
                "originMapUrl": s.origin_map_url,
                "destinationName": s.destination_name,
                "mapUrl": s.map_url,
                "googleMapsUrl": s.google_maps_url,
                "placeArea": s.place_area,
                "placeDescription": s.place_description,
                "placeNote": s.place_note,
                "placePriceRange": s.place_price_range,
                "placeBestTime": s.place_best_time,
                "hasGeo": s.has_geo,
                "lat": s.lat,
                "lng": s.lng,
            }));
        }
    }
    let payload = json!({
        "tripId": trip_id,
        "canEdit": can_edit,
        "hideCosts": hide_costs,
        "stops": stops,
    });
    safe_json_script(&payload)
}

pub(crate) fn build_trip_editor_json(
    trip: &TripCard,
    days: &[DaySection],
    can_edit: bool,
    can_manage: bool,
    hide_costs_in_share: bool,
) -> String {
    let day_items: Vec<serde_json::Value> = days
        .iter()
        .map(|day| {
            let stop_items: Vec<serde_json::Value> = day
                .stops
                .iter()
                .map(|s| {
                    json!({
                        "id": s.id,
                        "version": s.version,
                        "order": s.order,
                        "name": s.name,
                        "placeId": s.place_id,
                        "category": s.category,
                        "categoryLabel": s.category_label,
                        "startTime": s.start_time,
                        "durationMin": s.duration_min,
                        "cost": s.cost,
                        "status": s.status,
                        "transportMode": s.transport_mode,
                        "transportLabel": s.transport_label,
                        "note": s.note,
                        "mapUrl": s.map_url,
                        "photoTips": s.photo_tips,
                        "trendIdea": s.trend_idea,
                    })
                })
                .collect();
            json!({
                "id": day.id,
                "dayIndex": day.day_index,
                "color": day.color,
                "label": day.label,
                "title": day.title,
                "date": day.date,
                "stops": stop_items,
            })
        })
        .collect();

    let payload = json!({
        "trip": {
            "id": trip.id,
            "name": trip.name,
            "departure": trip.departure,
            "startDate": trip.start_date,
            "budget": trip.budget,
            "status": trip.status,
            "visibility": trip.visibility,
            "hideCostsInShare": hide_costs_in_share,
        },
        "canEdit": can_edit,
        "canManage": can_manage,
        "days": day_items,
    });
    safe_json_script(&payload)
}

pub(crate) fn build_compare_map_json(
    left: &TripCard,
    left_days: &[DaySection],
    right: &TripCard,
    right_days: &[DaySection],
) -> (bool, String) {
    let mut items = Vec::new();
    for (trip_idx, (trip, days)) in [(left, left_days), (right, right_days)]
        .into_iter()
        .enumerate()
    {
        let mut order = 0usize;
        for day in days {
            for stop in &day.stops {
                if let (Some(lat), Some(lng)) = (stop.lat, stop.lng)
                    && lat.is_finite()
                    && lng.is_finite()
                {
                    order += 1;
                    items.push(json!({
                        "id": format!("cmp-{trip_idx}-{}", stop.id),
                        "dayIndex": trip_idx,
                        "dayLabel": trip.name,
                        "order": order,
                        "name": stop.name,
                        "meta": format!("{} • {}", day.label, stop.start_time),
                        "href": if stop.place_id.is_empty() { String::new() } else { format!("/library/{}", stop.place_id) },
                        "lat": lat,
                        "lng": lng,
                    }));
                }
            }
        }
    }
    let has_map = !items.is_empty();
    let payload = json!({
        "title": "Bản đồ so sánh lộ trình",
        "drawRoutes": true,
        "items": items,
    });
    (has_map, safe_json_script(&payload))
}

pub(crate) async fn load_public_trips(state: &AppState, q: &str, limit: i64) -> Vec<TripCard> {
    let pattern = if q.trim().is_empty() {
        None
    } else {
        Some(format!("%{}%", q.trim()))
    };
    sqlx::query(
        r#"
        SELECT t.id, t.name, t.departure, COALESCE(t.start_date::text, '') AS start_date,
               t.status, t.visibility, COALESCE(t.budget, 0)::bigint AS budget,
               COALESCE(u.display_name, 'Ẩn danh') AS owner_name,
               (SELECT COUNT(*) FROM days d WHERE d.trip_id = t.id) AS day_count,
               (SELECT COUNT(*) FROM stops s WHERE s.trip_id = t.id) AS stop_count,
               COALESCE((SELECT s.place_id FROM stops s WHERE s.trip_id = t.id AND s.place_id IS NOT NULL AND s.place_id <> '' ORDER BY s.position ASC LIMIT 1), '') AS cover_place_id
        FROM trips t
        LEFT JOIN users u ON u.id = t.owner_id
        WHERE t.deleted_at IS NULL AND t.visibility = 'public'
          AND ($1::text IS NULL OR t.name ILIKE $1 OR t.departure ILIKE $1)
        ORDER BY t.created_at DESC
        LIMIT $2
        "#,
    )
    .bind(pattern)
    .bind(limit)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default()
    .into_iter()
    .filter_map(|r| {
        let status = r
            .try_get("status")
            .unwrap_or_else(|_| "planning".to_string());
        let visibility = r
            .try_get("visibility")
            .unwrap_or_else(|_| "public".to_string());
        let budget: i64 = r.try_get("budget").unwrap_or(0);
        let cover_pid: String = r.try_get("cover_place_id").unwrap_or_default();
        Some(TripCard {
            id: r.try_get("id").ok()?,
            name: r.try_get("name").ok()?,
            departure: r.try_get("departure").unwrap_or_default(),
            start_date: r.try_get("start_date").unwrap_or_default(),
            status_label: trip_status_label(&status),
            status,
            visibility_label: trip_visibility_label(&visibility),
            visibility,
            owner_name: r
                .try_get("owner_name")
                .unwrap_or_else(|_| "Ẩn danh".to_string()),
            day_count: r.try_get("day_count").unwrap_or(0),
            stop_count: r.try_get("stop_count").unwrap_or(0),
            done_stop_count: 0,
            member_count: 1,
            budget,
            budget_formatted: if budget > 0 {
                format_vnd(budget)
            } else {
                "Chưa đặt".to_string()
            },
            cover_url: if cover_pid.is_empty() {
                String::new()
            } else {
                place_thumb_url(&cover_pid)
            },
        })
    })
    .collect()
}

pub(crate) async fn load_trip_days(
    state: &AppState,
    trip_id: &str,
    hide_costs: bool,
) -> Vec<DaySection> {
    let day_rows = sqlx::query(
        "SELECT id, label, COALESCE(title, '') AS title, COALESCE(date::text, '') AS date FROM days WHERE trip_id = $1 ORDER BY position ASC",
    )
    .bind(trip_id)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default();

    let stop_rows = sqlx::query(
        r#"
        SELECT s.id, COALESCE(s.version, 1) AS version, s.day_id,
               COALESCE(NULLIF(s.custom_name, ''), pl.name, 'Điểm dừng') AS stop_name,
               COALESCE(s.place_id, '') AS place_id,
               COALESCE(NULLIF(s.category, ''), pl.category, '') AS category,
               COALESCE(s.start_time, '') AS start_time,
               COALESCE(s.duration_min, 60) AS duration_min,
               COALESCE(s.note, '') AS note,
               COALESCE(s.cost, 0)::bigint AS cost,
               COALESCE(s.status, 'todo') AS status,
               COALESCE(s.transport_mode, '') AS transport_mode,
               COALESCE(s.photo_tips, '') AS photo_tips,
               COALESCE(s.trend_idea, '') AS trend_idea,
               COALESCE(s.reference_url, '') AS reference_url,
               COALESCE(s.personal_review, '') AS personal_review,
               COALESCE(s.personal_rating, 0) AS personal_rating,
               COALESCE(s.origin_name, '') AS origin_name,
               COALESCE(s.origin_map_url, '') AS origin_map_url,
               COALESCE(s.destination_name, '') AS destination_name,
               COALESCE(s.map_url, '') AS map_url,
               COALESCE(pl.area, '') AS place_area,
               COALESCE(pl.description, '') AS place_description,
               COALESCE(pl.note, '') AS place_note,
               COALESCE(pl.price_range, '') AS place_price_range,
               COALESCE(pl.best_time, '') AS place_best_time,
               COALESCE(s.lat, pl.lat)::float8 AS lat,
               COALESCE(s.lng, pl.lng)::float8 AS lng
        FROM stops s
        LEFT JOIN places pl ON pl.id = s.place_id
        WHERE s.trip_id = $1
        ORDER BY s.position ASC
        "#,
    )
    .bind(trip_id)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default();

    let mut stops_by_day: HashMap<String, Vec<StopItem>> = HashMap::new();
    for s in stop_rows {
        let day_id: String = s.try_get("day_id").unwrap_or_default();
        let place_id: String = s.try_get("place_id").unwrap_or_default();
        let cat: String = s.try_get("category").unwrap_or_default();
        let duration_min: i32 = s.try_get("duration_min").unwrap_or(60);
        let cost: i64 = if hide_costs {
            0
        } else {
            s.try_get("cost").unwrap_or(0)
        };
        let status: String = s.try_get("status").unwrap_or_else(|_| "todo".to_string());
        let lat: Option<f64> = s.try_get("lat").ok().flatten();
        let lng: Option<f64> = s.try_get("lng").ok().flatten();
        let stop_name: String = s.try_get("stop_name").unwrap_or_default();
        let map_url: String = s.try_get("map_url").unwrap_or_default();
        let place_area: String = s.try_get("place_area").unwrap_or_default();
        let google_maps_url = if map_url.starts_with("https://") || map_url.starts_with("http://") {
            map_url.clone()
        } else if let (Some(la), Some(ln)) = (lat, lng) {
            format!("https://www.google.com/maps/search/?api=1&query={la},{ln}")
        } else {
            let query_raw = if place_area.is_empty() {
                stop_name.clone()
            } else {
                format!("{stop_name} {place_area}")
            };
            crate::shared::build_google_maps_url(&query_raw)
        };
        let transport_mode: String = s.try_get("transport_mode").unwrap_or_default();
        let entry = stops_by_day.entry(day_id).or_default();
        let order = entry.len() + 1;
        entry.push(StopItem {
            id: s.try_get("id").unwrap_or_default(),
            version: s.try_get("version").unwrap_or(1),
            order,
            name: stop_name,
            thumb_url: if place_id.is_empty() {
                String::new()
            } else {
                place_thumb_url(&place_id)
            },
            hero_url: if place_id.is_empty() {
                String::new()
            } else {
                place_image_url(&place_id)
            },
            place_id,
            category_label: if cat.is_empty() {
                String::new()
            } else {
                category_label(&cat)
            },
            category: cat,
            start_time: s.try_get("start_time").unwrap_or_default(),
            duration_min,
            duration_text: format_duration_vi(duration_min),
            note: s.try_get("note").unwrap_or_default(),
            cost,
            cost_formatted: if hide_costs {
                "Đang ẩn".to_string()
            } else {
                format_vnd(cost)
            },
            status_label: stop_status_label(&status),
            status,
            transport_label: transport_mode_label(&transport_mode),
            transport_mode,
            photo_tips: s.try_get("photo_tips").unwrap_or_default(),
            trend_idea: s.try_get("trend_idea").unwrap_or_default(),
            reference_url: s.try_get("reference_url").unwrap_or_default(),
            personal_review: s.try_get("personal_review").unwrap_or_default(),
            personal_rating: s.try_get("personal_rating").unwrap_or(0),
            origin_name: s.try_get("origin_name").unwrap_or_default(),
            origin_map_url: s.try_get("origin_map_url").unwrap_or_default(),
            destination_name: s.try_get("destination_name").unwrap_or_default(),
            map_url,
            google_maps_url,
            place_area,
            place_description: s.try_get("place_description").unwrap_or_default(),
            place_note: s.try_get("place_note").unwrap_or_default(),
            place_price_range: if hide_costs {
                String::new()
            } else {
                s.try_get("place_price_range").unwrap_or_default()
            },
            place_best_time: s.try_get("place_best_time").unwrap_or_default(),
            has_geo: lat.is_some() && lng.is_some(),
            lat,
            lng,
        });
    }

    day_rows
        .into_iter()
        .enumerate()
        .map(|(day_index, d)| {
            let id: String = d.try_get("id").unwrap_or_default();
            let stops = stops_by_day.remove(&id).unwrap_or_default();
            let stop_count = stops.len();
            let total_cost: i64 = stops.iter().map(|s| s.cost).sum();
            let total_duration_min: i32 = stops.iter().map(|s| s.duration_min).sum();
            DaySection {
                id,
                day_index,
                color: day_accent_color(day_index),
                label: d.try_get("label").unwrap_or_default(),
                title: d.try_get("title").unwrap_or_default(),
                date: d.try_get("date").unwrap_or_default(),
                stop_count,
                total_cost,
                total_cost_formatted: format_vnd(total_cost),
                total_duration_text: format_duration_vi(total_duration_min),
                stops,
            }
        })
        .collect()
}

pub(crate) async fn trips_handler(headers: HeaderMap) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);

    let trips: Vec<TripCard> = if let Some(u) = &user {
        sqlx::query(
            r#"
            WITH scoped_trips AS (
                SELECT t.id, t.name, t.departure, COALESCE(t.start_date::text, '') AS start_date,
                       t.status, t.visibility, COALESCE(t.budget, 0)::bigint AS budget,
                       t.created_at
                FROM trips t
                WHERE t.deleted_at IS NULL
                  AND (t.owner_id = $1 OR EXISTS (
                      SELECT 1 FROM trip_members tm WHERE tm.trip_id = t.id AND tm.user_id = $1
                  ))
                ORDER BY t.created_at DESC
                LIMIT 50
            ),
            day_agg AS (
                SELECT trip_id, COUNT(*)::bigint AS day_count
                FROM days
                WHERE trip_id IN (SELECT id FROM scoped_trips)
                GROUP BY trip_id
            ),
            stop_agg AS (
                SELECT trip_id,
                       COUNT(*)::bigint AS stop_count,
                       COUNT(*) FILTER (WHERE status = 'done')::bigint AS done_stop_count
                FROM stops
                WHERE trip_id IN (SELECT id FROM scoped_trips)
                GROUP BY trip_id
            ),
            member_agg AS (
                SELECT trip_id, COUNT(*)::bigint AS member_count
                FROM trip_members
                WHERE trip_id IN (SELECT id FROM scoped_trips)
                GROUP BY trip_id
            )
            SELECT st.id, st.name, st.departure, st.start_date,
                   st.status, st.visibility, st.budget,
                   COALESCE(da.day_count, 0) AS day_count,
                   COALESCE(sa.stop_count, 0) AS stop_count,
                   COALESCE(sa.done_stop_count, 0) AS done_stop_count,
                   GREATEST(1, COALESCE(ma.member_count, 0))::bigint AS member_count,
                   COALESCE(cover.place_id, '') AS cover_place_id
            FROM scoped_trips st
            LEFT JOIN day_agg da ON da.trip_id = st.id
            LEFT JOIN stop_agg sa ON sa.trip_id = st.id
            LEFT JOIN member_agg ma ON ma.trip_id = st.id
            LEFT JOIN LATERAL (
                SELECT s.place_id
                FROM stops s
                WHERE s.trip_id = st.id
                  AND s.place_id IS NOT NULL
                  AND s.place_id <> ''
                ORDER BY s.position ASC
                LIMIT 1
            ) cover ON TRUE
            ORDER BY st.created_at DESC
            "#,
        )
        .bind(&u.id)
        .fetch_all(state.pool())
        .await
        .unwrap_or_default()
        .into_iter()
        .filter_map(|r| {
            let status = r
                .try_get("status")
                .unwrap_or_else(|_| "planning".to_string());
            let visibility = r
                .try_get("visibility")
                .unwrap_or_else(|_| "private".to_string());
            let budget: i64 = r.try_get("budget").unwrap_or(0);
            let cover_pid: String = r.try_get("cover_place_id").unwrap_or_default();
            Some(TripCard {
                id: r.try_get("id").ok()?,
                name: r.try_get("name").ok()?,
                departure: r.try_get("departure").unwrap_or_default(),
                start_date: r.try_get("start_date").unwrap_or_default(),
                status_label: trip_status_label(&status),
                status,
                visibility_label: trip_visibility_label(&visibility),
                visibility,
                owner_name: u.display_name.clone(),
                day_count: r.try_get("day_count").unwrap_or(0),
                stop_count: r.try_get("stop_count").unwrap_or(0),
                done_stop_count: r.try_get("done_stop_count").unwrap_or(0),
                member_count: r.try_get("member_count").unwrap_or(1),
                budget,
                budget_formatted: if budget > 0 {
                    format_vnd(budget)
                } else {
                    "Chưa đặt".to_string()
                },
                cover_url: if cover_pid.is_empty() {
                    String::new()
                } else {
                    place_thumb_url(&cover_pid)
                },
            })
        })
        .collect()
    } else {
        vec![]
    };

    let total_trips = trips.len();
    let ongoing_count = trips.iter().filter(|t| t.status == "ongoing").count();
    let planning_count = trips
        .iter()
        .filter(|t| t.status == "planning" || t.status == "planned")
        .count();
    let completed_count = trips
        .iter()
        .filter(|t| t.status == "completed" || t.status == "done")
        .count();
    let total_stops: i64 = trips.iter().map(|t| t.stop_count).sum();

    render_private_html(
        TripsTemplate {
            active_nav: "trips",
            is_authenticated,
            user_display_name,
            trips,
            total_trips,
            ongoing_count,
            planning_count,
            completed_count,
            total_stops,
        },
        StatusCode::OK,
    )
}

pub(crate) async fn trips_public_handler(
    headers: HeaderMap,
    Query(q): Query<SearchQuery>,
) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);
    let query = q.q.unwrap_or_default();
    let trips = load_public_trips(&state, &query, 36).await;

    render_html(
        TripsPublicTemplate {
            active_nav: "public",
            is_authenticated,
            user_display_name,
            query,
            trips,
        },
        StatusCode::OK,
    )
}

pub(crate) async fn trip_public_detail_handler(
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);

    let row = sqlx::query(
        r#"
        SELECT t.id, t.name, t.departure, COALESCE(t.start_date::text, '') AS start_date,
               t.status, t.visibility, COALESCE(t.budget, 0)::bigint AS budget,
               COALESCE(t.hide_costs_in_share, false) AS hide_costs,
               COALESCE(u.display_name, 'Ẩn danh') AS owner_name
        FROM trips t
        LEFT JOIN users u ON u.id = t.owner_id
        WHERE t.id = $1 AND t.deleted_at IS NULL AND t.visibility = 'public'
        LIMIT 1
        "#,
    )
    .bind(&id)
    .fetch_optional(state.pool())
    .await
    .ok()
    .flatten();

    let Some(row) = row else {
        return not_found_response(is_authenticated, user_display_name);
    };
    let hide_costs: bool = row.try_get("hide_costs").unwrap_or(false);
    let days = load_trip_days(&state, &id, hide_costs).await;
    let (has_map, map_json) = build_trip_map_json("Bản đồ lộ trình", &days);
    let stops_json = build_trip_stops_json(&id, &days, false, hide_costs);
    let budget: i64 = if hide_costs {
        0
    } else {
        row.try_get("budget").unwrap_or(0)
    };
    let status: String = row.try_get("status").unwrap_or_default();
    let visibility: String = row.try_get("visibility").unwrap_or_default();
    let stats = summarize_trip_days(&days, budget);
    let day_count = days.len();

    render_html(
        TripPublicDetailTemplate {
            active_nav: "public",
            is_authenticated,
            user_display_name,
            trip: TripCard {
                id,
                name: row.try_get("name").unwrap_or_default(),
                departure: row.try_get("departure").unwrap_or_default(),
                start_date: row.try_get("start_date").unwrap_or_default(),
                status: status.clone(),
                status_label: trip_status_label(&status),
                visibility: visibility.clone(),
                visibility_label: trip_visibility_label(&visibility),
                owner_name: row.try_get("owner_name").unwrap_or_default(),
                day_count: day_count as i64,
                stop_count: stats.total_stops as i64,
                done_stop_count: stats.done_stops as i64,
                member_count: 1,
                budget,
                budget_formatted: stats.budget_formatted.clone(),
                cover_url: String::new(),
            },
            days,
            has_map,
            map_json,
            stops_json,
            status_label: trip_status_label(&status),
            visibility_label: trip_visibility_label(&visibility),
            budget_formatted: stats.budget_formatted,
            total_cost_formatted: stats.total_cost_formatted,
            total_stops: stats.total_stops,
            day_count,
            hide_costs,
        },
        StatusCode::OK,
    )
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PopularTripsFile {
    #[serde(default)]
    trips: Vec<PopularTripItem>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PopularTripItem {
    id: String,
    #[serde(default)]
    destination_slug: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    duration_days: i64,
    #[serde(default)]
    estimated_budget_range_vnd: Option<PopularBudgetRange>,
    #[serde(default)]
    days: Vec<PopularTripDay>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PopularBudgetRange {
    #[serde(default)]
    per_person_estimate: i64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PopularTripDay {
    #[serde(default)]
    stops: Vec<serde_json::Value>,
}

pub(crate) fn parse_curated_compare_fallback() -> Vec<TripCard> {
    let raw = include_str!("../../../assets/popular-trips-v1.json");
    let parsed: PopularTripsFile = match serde_json::from_str(raw) {
        Ok(p) => p,
        Err(_) => return Vec::new(),
    };
    parsed
        .trips
        .into_iter()
        .map(|t| {
            let stop_count: i64 = t.days.iter().map(|d| d.stops.len() as i64).sum();
            let day_count = if t.duration_days > 0 {
                t.duration_days
            } else {
                t.days.len() as i64
            };
            let budget = t
                .estimated_budget_range_vnd
                .map(|b| b.per_person_estimate)
                .unwrap_or(0);
            TripCard {
                id: t.id,
                name: t.title,
                departure: t.destination_slug,
                start_date: String::new(),
                status: "planned".to_string(),
                status_label: trip_status_label("planned"),
                visibility: "public".to_string(),
                visibility_label: trip_visibility_label("public"),
                owner_name: "TripTracker Curated".to_string(),
                day_count,
                stop_count,
                done_stop_count: 0,
                member_count: 1,
                budget,
                budget_formatted: if budget > 0 {
                    format_vnd(budget)
                } else {
                    "Chưa đặt".to_string()
                },
                cover_url: String::new(),
            }
        })
        .collect()
}

pub(crate) fn map_trip_card_row(r: &sqlx::postgres::PgRow) -> Option<TripCard> {
    let status = r
        .try_get("status")
        .unwrap_or_else(|_| "planning".to_string());
    let visibility = r
        .try_get("visibility")
        .unwrap_or_else(|_| "public".to_string());
    let budget: i64 = r.try_get("budget").unwrap_or(0);
    let cover_pid: String = r.try_get("cover_place_id").unwrap_or_default();
    Some(TripCard {
        id: r.try_get("id").ok()?,
        name: r.try_get("name").ok()?,
        departure: r.try_get("departure").unwrap_or_default(),
        start_date: r.try_get("start_date").unwrap_or_default(),
        status_label: trip_status_label(&status),
        status,
        visibility_label: trip_visibility_label(&visibility),
        visibility,
        owner_name: r
            .try_get("owner_name")
            .unwrap_or_else(|_| "Ẩn danh".to_string()),
        day_count: r.try_get("day_count").unwrap_or(0),
        stop_count: r.try_get("stop_count").unwrap_or(0),
        done_stop_count: 0,
        member_count: 1,
        budget,
        budget_formatted: if budget > 0 {
            format_vnd(budget)
        } else {
            "Chưa đặt".to_string()
        },
        cover_url: if cover_pid.is_empty() {
            String::new()
        } else {
            place_thumb_url(&cover_pid)
        },
    })
}

pub(crate) async fn load_curated_compare_candidates(state: &AppState) -> Vec<TripCard> {
    let db_rows = sqlx::query(
        r#"
        SELECT t.id, t.name, t.departure, COALESCE(t.start_date::text, '') AS start_date,
               t.status, t.visibility, COALESCE(t.budget, 0)::bigint AS budget,
               COALESCE(u.display_name, 'TripTracker Curated') AS owner_name,
               (SELECT COUNT(*) FROM days d WHERE d.trip_id = t.id) AS day_count,
               (SELECT COUNT(*) FROM stops s WHERE s.trip_id = t.id) AS stop_count,
               COALESCE((SELECT s.place_id FROM stops s WHERE s.trip_id = t.id AND s.place_id IS NOT NULL AND s.place_id <> '' ORDER BY s.position ASC LIMIT 1), '') AS cover_place_id
        FROM trips t
        LEFT JOIN users u ON u.id = t.owner_id
        WHERE t.is_curated_benchmark = true AND t.deleted_at IS NULL
        ORDER BY t.created_at DESC
        "#,
    )
    .fetch_all(state.pool())
    .await
    .unwrap_or_default();

    if !db_rows.is_empty() {
        return db_rows.iter().filter_map(map_trip_card_row).collect();
    }
    parse_curated_compare_fallback()
}

pub(crate) async fn load_user_compare_candidates(state: &AppState, user_id: &str) -> Vec<TripCard> {
    sqlx::query(
        r#"
        SELECT t.id, t.name, t.departure, COALESCE(t.start_date::text, '') AS start_date,
               t.status, t.visibility, COALESCE(t.budget, 0)::bigint AS budget,
               COALESCE(u.display_name, 'Ẩn danh') AS owner_name,
               (SELECT COUNT(*) FROM days d WHERE d.trip_id = t.id) AS day_count,
               (SELECT COUNT(*) FROM stops s WHERE s.trip_id = t.id) AS stop_count,
               COALESCE((SELECT s.place_id FROM stops s WHERE s.trip_id = t.id AND s.place_id IS NOT NULL AND s.place_id <> '' ORDER BY s.position ASC LIMIT 1), '') AS cover_place_id
        FROM trips t
        LEFT JOIN users u ON u.id = t.owner_id
        WHERE t.deleted_at IS NULL
          AND (
            t.owner_id = $1
            OR EXISTS (SELECT 1 FROM trip_members tm WHERE tm.trip_id = t.id AND tm.user_id = $1)
          )
        ORDER BY t.updated_at DESC
        LIMIT 24
        "#,
    )
    .bind(user_id)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default()
    .iter()
    .filter_map(map_trip_card_row)
    .collect()
}

pub(crate) async fn load_compare_candidates(
    state: &AppState,
    user: &Option<AuthUser>,
) -> Vec<TripCard> {
    let mut merged = Vec::new();
    let mut seen = HashSet::new();

    if let Some(u) = user {
        for t in load_user_compare_candidates(state, &u.id).await {
            if seen.insert(t.id.clone()) {
                merged.push(t);
            }
        }
    }
    for t in load_public_trips(state, "", 24).await {
        if seen.insert(t.id.clone()) {
            merged.push(t);
        }
    }
    for t in load_curated_compare_candidates(state).await {
        if seen.insert(t.id.clone()) {
            merged.push(t);
        }
    }
    merged
}

pub(crate) async fn trips_compare_handler(
    headers: HeaderMap,
    Query(q): Query<CompareQuery>,
) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);

    let candidates = load_compare_candidates(&state, &user).await;
    let selected_a = q.a.unwrap_or_default();
    let selected_b = q.b.unwrap_or_default();
    let left = if selected_a.is_empty() {
        empty_trip()
    } else if let Some(found) = candidates.iter().find(|t| t.id == selected_a).cloned() {
        found
    } else {
        load_accessible_trip(&state, &selected_a, &user)
            .await
            .unwrap_or_else(empty_trip)
    };
    let right = if selected_b.is_empty() {
        empty_trip()
    } else if let Some(found) = candidates.iter().find(|t| t.id == selected_b).cloned() {
        found
    } else {
        load_accessible_trip(&state, &selected_b, &user)
            .await
            .unwrap_or_else(empty_trip)
    };
    let has_comparison = !left.id.is_empty() && !right.id.is_empty();
    let (has_map, map_json) = if has_comparison {
        let (ld, rd) = tokio::join!(
            load_trip_days(&state, &left.id, false),
            load_trip_days(&state, &right.id, false),
        );
        build_compare_map_json(&left, &ld, &right, &rd)
    } else {
        (false, "{}".to_string())
    };

    render_html(
        TripsCompareTemplate {
            active_nav: "compare",
            is_authenticated,
            user_display_name,
            candidates,
            selected_a,
            selected_b,
            has_comparison,
            left,
            right,
            has_map,
            map_json,
        },
        StatusCode::OK,
    )
}

pub(crate) async fn load_accessible_trip(
    state: &AppState,
    id: &str,
    user: &Option<AuthUser>,
) -> Option<TripCard> {
    let row = sqlx::query(
        r#"
        SELECT t.id, t.owner_id, t.name, t.departure, COALESCE(t.start_date::text, '') AS start_date,
               t.status, t.visibility, COALESCE(t.budget, 0)::bigint AS budget,
               COALESCE(u.display_name, 'Thành viên') AS owner_name
        FROM trips t
        LEFT JOIN users u ON u.id = t.owner_id
        WHERE t.id = $1 AND t.deleted_at IS NULL
        LIMIT 1
        "#,
    )
    .bind(id)
    .fetch_optional(state.pool())
    .await
    .ok()??;

    let visibility: String = row.try_get("visibility").unwrap_or_default();
    let owner_id: Option<String> = row.try_get("owner_id").ok().flatten();
    let allowed = if visibility == "public" {
        true
    } else if let Some(u) = user {
        if u.role == "admin" || owner_id.as_deref() == Some(u.id.as_str()) {
            true
        } else {
            sqlx::query("SELECT 1 FROM trip_members WHERE trip_id = $1 AND user_id = $2 LIMIT 1")
                .bind(id)
                .bind(&u.id)
                .fetch_optional(state.pool())
                .await
                .ok()
                .flatten()
                .is_some()
        }
    } else {
        false
    };
    if !allowed {
        return None;
    }

    let status: String = row.try_get("status").unwrap_or_default();
    let budget: i64 = row.try_get("budget").unwrap_or(0);
    Some(TripCard {
        id: row.try_get("id").ok()?,
        name: row.try_get("name").ok()?,
        departure: row.try_get("departure").unwrap_or_default(),
        start_date: row.try_get("start_date").unwrap_or_default(),
        status_label: trip_status_label(&status),
        status,
        visibility_label: trip_visibility_label(&visibility),
        visibility,
        owner_name: row.try_get("owner_name").unwrap_or_default(),
        day_count: 0,
        stop_count: 0,
        done_stop_count: 0,
        member_count: 1,
        budget,
        budget_formatted: if budget > 0 {
            format_vnd(budget)
        } else {
            "Chưa đặt".to_string()
        },
        cover_url: String::new(),
    })
}

pub(crate) async fn load_trip_ui_access(
    state: &AppState,
    trip_id: &str,
    user: &Option<AuthUser>,
) -> (bool, bool, bool, bool) {
    let row = sqlx::query(
        "SELECT owner_id, COALESCE(hide_costs_in_share, false) AS hide_costs_in_share FROM trips WHERE id = $1 AND deleted_at IS NULL LIMIT 1",
    )
    .bind(trip_id)
    .fetch_optional(state.pool())
    .await
    .ok()
    .flatten();

    let owner_id: Option<String> = row.as_ref().and_then(|r| r.try_get("owner_id").ok());
    let hide_costs_in_share: bool = row
        .as_ref()
        .and_then(|r| r.try_get("hide_costs_in_share").ok())
        .unwrap_or(false);

    let Some(u) = user else {
        return (false, false, false, hide_costs_in_share);
    };
    if u.role == "admin" {
        return (true, true, true, hide_costs_in_share);
    }
    if owner_id.as_deref() == Some(u.id.as_str()) {
        return (true, true, true, hide_costs_in_share);
    }
    let member_role: Option<String> = sqlx::query_scalar(
        "SELECT role FROM trip_members WHERE trip_id = $1 AND user_id = $2 LIMIT 1",
    )
    .bind(trip_id)
    .bind(&u.id)
    .fetch_optional(state.pool())
    .await
    .ok()
    .flatten();
    let is_member = member_role.is_some();
    let can_edit = matches!(member_role.as_deref(), Some("owner" | "editor"));
    (is_member, can_edit, false, hide_costs_in_share)
}

pub(crate) fn trip_member_role_meta(role: &str) -> (&'static str, &'static str, Vec<&'static str>) {
    match role {
        "owner" => (
            "Chủ chuyến đi",
            "Toàn quyền chỉnh sửa lịch trình, phân quyền thành viên, chia sẻ và kết thúc chuyến đi.",
            vec![
                "Chỉnh sửa lịch trình",
                "Quản lý thành viên & quyền",
                "Chia sẻ & kết thúc chuyến",
            ],
        ),
        "editor" => (
            "Chỉnh sửa (Edit)",
            "Thêm/sửa/xóa điểm dừng, ghi chi phí, checklist, tải ảnh và gửi thông báo.",
            vec![
                "Chỉnh sửa lịch trình",
                "Chi phí, checklist & ảnh",
                "Gửi thông báo & đề xuất",
            ],
        ),
        _ => (
            "Chỉ xem (View)",
            "Xem lịch trình, bản đồ, bình chọn đề xuất và nhận cập nhật trực tiếp.",
            vec![
                "Xem lịch trình & bản đồ",
                "Bình chọn đề xuất",
                "Nhận cập nhật trực tiếp",
            ],
        ),
    }
}

pub(crate) fn format_member_joined_at(ts: chrono::DateTime<chrono::Utc>) -> String {
    match chrono::FixedOffset::east_opt(7 * 3600) {
        Some(tz) => ts.with_timezone(&tz).format("%d/%m/%Y %H:%M").to_string(),
        None => ts.format("%d/%m/%Y %H:%M").to_string(),
    }
}

pub(crate) async fn load_trip_members_ui(
    state: &AppState,
    trip_id: &str,
    current_user_id: &str,
) -> Vec<TripMemberItem> {
    let trip_meta = sqlx::query(
        "SELECT owner_id, created_at FROM trips WHERE id = $1 AND deleted_at IS NULL LIMIT 1",
    )
    .bind(trip_id)
    .fetch_optional(state.pool())
    .await
    .ok()
    .flatten();

    let Some(trow) = trip_meta else {
        return Vec::new();
    };
    let owner_id: String = trow.try_get("owner_id").unwrap_or_default();
    let trip_created_at: chrono::DateTime<chrono::Utc> = trow
        .try_get("created_at")
        .unwrap_or_else(|_| chrono::Utc::now());

    let rows = sqlx::query(
        r#"
        SELECT tm.user_id, tm.role, tm.notify, tm.joined_at,
               COALESCE(u.display_name, '') AS display_name,
               COALESCE(u.username, '') AS username
        FROM trip_members tm
        INNER JOIN users u ON tm.user_id = u.id
        WHERE tm.trip_id = $1
        ORDER BY tm.joined_at ASC
        "#,
    )
    .bind(trip_id)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default();

    let mut entries: Vec<(u8, chrono::DateTime<chrono::Utc>, TripMemberItem)> = Vec::new();
    let mut has_owner = false;

    for r in rows {
        let uid: String = r.try_get("user_id").unwrap_or_default();
        if uid == owner_id {
            has_owner = true;
        }
        let raw_role: String = r.try_get("role").unwrap_or_else(|_| "viewer".to_string());
        let role = if uid == owner_id {
            "owner".to_string()
        } else {
            raw_role
        };
        let joined_at: chrono::DateTime<chrono::Utc> =
            r.try_get("joined_at").unwrap_or(trip_created_at);
        let dn: String = r.try_get("display_name").unwrap_or_default();
        let un: String = r.try_get("username").unwrap_or_default();
        let display_name = if !dn.is_empty() {
            dn
        } else if !un.is_empty() {
            un.clone()
        } else {
            "Thành viên".to_string()
        };
        let (role_label, summary, badges) = trip_member_role_meta(&role);
        let prio = match role.as_str() {
            "owner" => 0,
            "editor" => 1,
            _ => 2,
        };
        entries.push((
            prio,
            joined_at,
            TripMemberItem {
                is_me: !current_user_id.is_empty() && uid == current_user_id,
                user_id: uid,
                display_name,
                username: un,
                role,
                role_label: role_label.to_string(),
                joined_at_text: format_member_joined_at(joined_at),
                notify: r.try_get("notify").unwrap_or(true),
                permissions_summary: summary.to_string(),
                permissions_badges: badges,
            },
        ));
    }

    if !has_owner
        && !owner_id.is_empty()
        && let Ok(Some(orow)) = sqlx::query(
            "SELECT COALESCE(display_name, '') AS display_name, COALESCE(username, '') AS username FROM users WHERE id = $1 LIMIT 1",
        )
        .bind(&owner_id)
        .fetch_optional(state.pool())
        .await
    {
        let dn: String = orow.try_get("display_name").unwrap_or_default();
        let un: String = orow.try_get("username").unwrap_or_default();
        let display_name = if !dn.is_empty() {
            dn
        } else if !un.is_empty() {
            un.clone()
        } else {
            "Chủ chuyến đi".to_string()
        };
        let (role_label, summary, badges) = trip_member_role_meta("owner");
        entries.push((
            0,
            trip_created_at,
            TripMemberItem {
                is_me: !current_user_id.is_empty() && owner_id == current_user_id,
                user_id: owner_id,
                display_name,
                username: un,
                role: "owner".to_string(),
                role_label: role_label.to_string(),
                joined_at_text: format_member_joined_at(trip_created_at),
                notify: true,
                permissions_summary: summary.to_string(),
                permissions_badges: badges,
            },
        ));
    }

    entries.sort_by(|a, b| {
        a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)).then_with(|| {
            a.2.display_name
                .to_lowercase()
                .cmp(&b.2.display_name.to_lowercase())
        })
    });

    entries.into_iter().map(|(_, _, item)| item).collect()
}

pub(crate) async fn trip_detail_handler(headers: HeaderMap, Path(id): Path<String>) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);

    let Some(mut trip) = load_accessible_trip(&state, &id, &user).await else {
        return not_found_response(is_authenticated, user_display_name);
    };
    let (is_member, can_edit, can_manage, hide_costs_in_share) =
        load_trip_ui_access(&state, &id, &user).await;
    let hide_costs_for_viewer = !is_member && hide_costs_in_share;
    let current_user_id = user.as_ref().map(|u| u.id.clone()).unwrap_or_default();
    let (days, members) = if is_member {
        tokio::join!(
            load_trip_days(&state, &id, hide_costs_for_viewer),
            load_trip_members_ui(&state, &id, &current_user_id),
        )
    } else {
        (
            load_trip_days(&state, &id, hide_costs_for_viewer).await,
            Vec::new(),
        )
    };
    if hide_costs_for_viewer {
        trip.budget = 0;
        trip.budget_formatted = "Đang ẩn".to_string();
    }
    let member_count = members.len();
    let editor_count = members.iter().filter(|m| m.role == "editor").count();
    let viewer_count = members.iter().filter(|m| m.role == "viewer").count();
    let current_user_role_label = members
        .iter()
        .find(|m| m.is_me)
        .map(|m| m.role_label.clone())
        .unwrap_or_else(|| {
            if is_member && user.as_ref().is_some_and(|u| u.role == "admin") {
                "Quản trị viên".to_string()
            } else {
                String::new()
            }
        });
    let (has_map, map_json) = build_trip_map_json("Bản đồ lịch trình", &days);
    let stops_json = build_trip_stops_json(&id, &days, can_edit, hide_costs_for_viewer);
    let stats = summarize_trip_days(&days, trip.budget);
    let status_label = trip_status_label(&trip.status);
    let visibility_label = trip_visibility_label(&trip.visibility);
    let day_count = days.len();

    render_private_html(
        TripDetailTemplate {
            active_nav: "trips",
            is_authenticated,
            user_display_name,
            trip,
            days,
            has_map,
            map_json,
            stops_json,
            status_label,
            visibility_label,
            budget_formatted: if hide_costs_for_viewer {
                "Đang ẩn".to_string()
            } else {
                stats.budget_formatted
            },
            total_cost_formatted: if hide_costs_for_viewer {
                "Đang ẩn".to_string()
            } else {
                stats.total_cost_formatted
            },
            budget_pct: if hide_costs_for_viewer {
                0
            } else {
                stats.budget_pct
            },
            budget_over: if hide_costs_for_viewer {
                false
            } else {
                stats.budget_over
            },
            total_stops: stats.total_stops,
            done_stops: stats.done_stops,
            day_count,
            is_member,
            can_edit,
            can_manage,
            hide_costs_in_share,
            current_user_id,
            current_user_role_label,
            members,
            member_count,
            editor_count,
            viewer_count,
        },
        StatusCode::OK,
    )
}

pub(crate) async fn trip_edit_handler(headers: HeaderMap, Path(id): Path<String>) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);
    if !is_authenticated {
        let safe_id: String = id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .collect();
        let next_path = if safe_id.is_empty() {
            "/trips".to_string()
        } else {
            format!("/trips/{safe_id}/edit")
        };
        let encoded_next: String =
            url::form_urlencoded::byte_serialize(next_path.as_bytes()).collect();
        let mut res =
            axum::response::Redirect::to(&format!("/login?next={encoded_next}")).into_response();
        apply_security_headers(res.headers_mut(), false);
        return res;
    }

    let Some(trip) = load_accessible_trip(&state, &id, &user).await else {
        return not_found_response(is_authenticated, user_display_name);
    };
    let (_is_member, can_edit, can_manage, hide_costs_in_share) =
        load_trip_ui_access(&state, &id, &user).await;
    let (has_map, map_json, editor_json) = if can_edit {
        let days = load_trip_days(&state, &id, false).await;
        let (has_map, map_json) = build_trip_map_json("Bản đồ các điểm dừng", &days);
        let editor_json =
            build_trip_editor_json(&trip, &days, can_edit, can_manage, hide_costs_in_share);
        (has_map, map_json, editor_json)
    } else {
        (false, "{}".to_string(), "{}".to_string())
    };

    render_private_html(
        TripEditTemplate {
            active_nav: "trips",
            is_authenticated,
            user_display_name,
            trip,
            has_map,
            map_json,
            can_edit,
            can_manage,
            hide_costs_in_share,
            editor_json,
        },
        StatusCode::OK,
    )
}

pub(crate) async fn share_trip_handler(headers: HeaderMap, Path(token): Path<String>) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);

    let token_hash = tt_auth::hash_token_sha256(&token);
    let link_row = sqlx::query(
        r#"
        SELECT trip_id, COALESCE(hide_costs, false) AS hide_costs
        FROM share_links
        WHERE token_hash = $1
          AND revoked_at IS NULL
          AND (expires_at IS NULL OR expires_at > now())
          AND (max_uses IS NULL OR use_count < max_uses)
        LIMIT 1
        "#,
    )
    .bind(&token_hash)
    .fetch_optional(state.pool())
    .await
    .ok()
    .flatten();

    let (trip_id, hide_costs, via_valid_share_link) = match link_row {
        Some(r) => (
            r.try_get::<String, _>("trip_id").unwrap_or_default(),
            r.try_get::<bool, _>("hide_costs").unwrap_or(false),
            true,
        ),
        None => (token.clone(), true, false),
    };

    let row = sqlx::query(
        "SELECT id, name, departure, COALESCE(start_date::text, '') AS start_date, status, visibility, COALESCE(budget, 0)::bigint AS budget, COALESCE(hide_costs_in_share, false) AS hide_costs_in_share FROM trips WHERE id = $1 AND deleted_at IS NULL LIMIT 1",
    )
    .bind(&trip_id)
    .fetch_optional(state.pool())
    .await
    .ok()
    .flatten();

    let Some(row) = row else {
        return not_found_response(is_authenticated, user_display_name);
    };
    let trip_visibility: String = row.try_get("visibility").unwrap_or_default();
    if !via_valid_share_link && trip_visibility != "public" {
        return not_found_response(is_authenticated, user_display_name);
    }
    let hide_costs = if via_valid_share_link {
        hide_costs
    } else {
        row.try_get("hide_costs_in_share").unwrap_or(true)
    };
    let days = load_trip_days(&state, &trip_id, hide_costs).await;
    let (has_map, map_json) = build_trip_map_json("Bản đồ lịch trình", &days);
    let stops_json = build_trip_stops_json(&trip_id, &days, false, hide_costs);
    let budget: i64 = if hide_costs {
        0
    } else {
        row.try_get("budget").unwrap_or(0)
    };
    let status: String = row.try_get("status").unwrap_or_default();
    let visibility: String = row.try_get("visibility").unwrap_or_default();
    let stats = summarize_trip_days(&days, budget);
    let day_count = days.len();

    render_html(
        ShareTripTemplate {
            active_nav: "public",
            is_authenticated,
            user_display_name,
            share_token: token,
            trip: TripCard {
                id: trip_id,
                name: row.try_get("name").unwrap_or_default(),
                departure: row.try_get("departure").unwrap_or_default(),
                start_date: row.try_get("start_date").unwrap_or_default(),
                status: status.clone(),
                status_label: trip_status_label(&status),
                visibility: visibility.clone(),
                visibility_label: trip_visibility_label(&visibility),
                owner_name: String::new(),
                day_count: day_count as i64,
                stop_count: stats.total_stops as i64,
                done_stop_count: stats.done_stops as i64,
                member_count: 1,
                budget,
                budget_formatted: stats.budget_formatted.clone(),
                cover_url: String::new(),
            },
            days,
            has_map,
            map_json,
            stops_json,
            status_label: trip_status_label(&status),
            budget_formatted: stats.budget_formatted,
            total_cost_formatted: stats.total_cost_formatted,
            total_stops: stats.total_stops,
            day_count,
            hide_costs,
        },
        StatusCode::OK,
    )
}

pub(crate) async fn join_trip_handler(headers: HeaderMap, Path(token): Path<String>) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);

    render_private_html(
        JoinTripTemplate {
            active_nav: "trips",
            is_authenticated,
            user_display_name,
            token,
        },
        StatusCode::OK,
    )
}
