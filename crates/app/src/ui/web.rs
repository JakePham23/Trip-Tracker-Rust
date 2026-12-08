use std::collections::HashMap;
use std::path::PathBuf;

use askama::Template;
use axum::Json;
use axum::Router;
use axum::extract::{Path, Query, Request};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use serde::Deserialize;
use serde_json::json;
use sqlx::Row;
use tower_http::services::{ServeDir, ServeFile};

use crate::http::{AuthUser, apply_security_headers, authenticate_request};
use crate::state::{AppState, get_state};

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct PlaceCard {
    pub id: String,
    pub name: String,
    pub area: String,
    pub region_name: String,
    pub category_label: String,
    pub description_short: String,
    pub price_range: String,
    pub best_time: String,
    pub note_short: String,
    pub tags: Vec<String>,
    pub likes_count: i64,
    pub has_editorial: bool,
    pub thumb_url: String,
    pub hot: bool,
    pub duration_min: i32,
    pub lat: Option<f64>,
    pub lng: Option<f64>,
}

#[derive(Clone, Debug)]
pub struct PlaceFactItem {
    pub label: String,
    pub value: String,
    pub confidence_pct: i32,
}

#[derive(Clone, Debug)]
pub struct PlaceHistoryItem {
    pub date_text: String,
    pub title: String,
    pub description: String,
}

#[derive(Clone, Debug)]
pub struct PlaceSourceItem {
    pub kind_label: String,
    pub title: String,
    pub url: String,
    pub license: String,
}

#[derive(Clone, Debug)]
pub struct PlaceMediaItem {
    pub platform: String,
    pub title: String,
    pub url: String,
}

#[derive(Clone, Debug)]
pub struct PlaceDetailView {
    pub id: String,
    pub name: String,
    pub area: String,
    pub region_id: String,
    pub region_name: String,
    pub region_merged_name: String,
    pub region_note: String,
    pub category_label: String,
    pub description: String,
    pub note: String,
    pub map_query: String,
    pub tags: Vec<String>,
    pub price_range: String,
    pub best_time: String,
    pub duration_min: i32,
    pub hot: bool,
    pub image_url: String,
    pub has_coords: bool,
    pub lat_str: String,
    pub lng_str: String,
    pub editorial_summary: String,
    pub editorial_body_html: String,
    pub has_editorial: bool,
    pub pros: Vec<String>,
    pub cons: Vec<String>,
    pub tips: Vec<String>,
    pub has_digest: bool,
}

#[derive(Clone, Debug)]
pub struct ReviewItem {
    pub author_name: String,
    pub rating: i32,
    pub body: String,
}

#[derive(Clone, Debug)]
pub struct RegionOption {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug)]
pub struct TagChip {
    pub slug: String,
    pub name: String,
    pub post_count: i64,
}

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
struct TripStats {
    total_stops: usize,
    done_stops: usize,
    total_cost_formatted: String,
    budget_formatted: String,
    budget_pct: u32,
    budget_over: bool,
}

#[derive(Clone, Debug)]
pub struct PostCard {
    pub slug: String,
    pub title: String,
    pub excerpt: String,
    pub post_kind: String,
    pub post_kind_label: String,
    pub purpose_label: String,
    pub author_name: String,
    pub region_name: String,
    pub cover_url: String,
    pub likes_count: i64,
    pub comments_count: i64,
    pub duration_days: i32,
}

#[derive(Clone, Debug)]
pub struct PostDetailView {
    pub slug: String,
    pub title: String,
    pub post_kind: String,
    pub plain_text: String,
    pub author_name: String,
    pub created_at: String,
    pub trip_id: String,
    pub like_count: i64,
    pub is_author: bool,
    pub tags: Vec<TagChip>,
}

#[derive(Clone, Debug)]
pub struct CommentItem {
    pub author_name: String,
    pub body: String,
    pub created_at: String,
}

#[derive(Clone, Debug)]
pub struct SessionItem {
    pub id: String,
    pub device_kind: String,
    pub ip_prefix: String,
    pub last_used_at: String,
    pub is_current: bool,
}

#[derive(Clone, Debug)]
pub struct NotificationItem {
    pub title: String,
    pub body: String,
    pub created_at: String,
}

#[derive(Clone, Debug)]
pub struct DevMailItem {
    pub subject: String,
    pub to: String,
    pub created_at: String,
    pub preview: String,
}

#[derive(Template)]
#[template(path = "web/home.html")]
struct HomeTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
    region_count: i64,
    place_count: i64,
    public_trip_count: i64,
    post_count: i64,
    featured_places: Vec<PlaceCard>,
    public_trips: Vec<TripCard>,
    recent_posts: Vec<PostCard>,
}

#[derive(Template)]
#[template(path = "web/explore.html")]
struct ExploreTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
    query: String,
    selected_kind: String,
    selected_sort: String,
    selected_region: String,
    selected_purpose: String,
    selected_tag: String,
    regions: Vec<RegionOption>,
    tags: Vec<TagChip>,
    posts: Vec<PostCard>,
    public_trips: Vec<TripCard>,
    total_places_count: i64,
}

#[derive(Clone, Debug)]
pub struct RegionDetailInfo {
    pub name: String,
    pub merged_name: String,
    pub aka: String,
    pub note: String,
}

#[derive(Template)]
#[template(path = "web/library.html")]
struct LibraryTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
    total_count: i64,
    matched_count: i64,
    query: String,
    selected_tab: String,
    selected_region: String,
    selected_category: String,
    selected_tag: String,
    hot_only: bool,
    page: i64,
    total_pages: i64,
    has_prev: bool,
    has_next: bool,
    prev_page: i64,
    next_page: i64,
    region_info: Option<RegionDetailInfo>,
    regions: Vec<RegionOption>,
    tags: Vec<TagChip>,
    places: Vec<PlaceCard>,
    has_map: bool,
    map_json: String,
}

#[derive(Template)]
#[template(path = "web/place_detail.html")]
struct PlaceDetailTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
    place: PlaceDetailView,
    like_count: i64,
    facts: Vec<PlaceFactItem>,
    history_events: Vec<PlaceHistoryItem>,
    sources: Vec<PlaceSourceItem>,
    media_links: Vec<PlaceMediaItem>,
    nearby_places: Vec<PlaceCard>,
    featured_trips: Vec<TripCard>,
    reviews: Vec<ReviewItem>,
}

#[derive(Template)]
#[template(path = "web/place_review.html")]
struct PlaceReviewTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
    place_id: String,
    place_name: String,
}

#[derive(Template)]
#[template(path = "web/trips.html")]
struct TripsTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
    trips: Vec<TripCard>,
}

#[derive(Template)]
#[template(path = "web/trips_public.html")]
struct TripsPublicTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
    query: String,
    trips: Vec<TripCard>,
}

#[derive(Template)]
#[template(path = "web/trip_public_detail.html")]
struct TripPublicDetailTemplate {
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
struct TripsCompareTemplate {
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
struct TripDetailTemplate {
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
struct TripEditTemplate {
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
struct ShareTripTemplate {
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
struct JoinTripTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
    token: String,
}

#[derive(Template)]
#[template(path = "web/blog_detail.html")]
struct BlogDetailTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
    post: PostDetailView,
    comments: Vec<CommentItem>,
}

#[derive(Template)]
#[template(path = "web/blog_editor.html")]
struct BlogEditorTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
    is_edit: bool,
    slug: String,
    title: String,
    post_kind: String,
    status: String,
    body: String,
}

#[derive(Template)]
#[template(path = "web/tag_detail.html")]
struct TagDetailTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
    tag_slug: String,
    tag_name: String,
    posts: Vec<PostCard>,
}

#[derive(Template)]
#[template(path = "web/me.html")]
struct MeTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
    user_email: String,
    user_role: String,
    trip_count: i64,
    post_count: i64,
    liked_count: i64,
    unread_notifications: i64,
}

#[derive(Template)]
#[template(path = "web/profile.html")]
struct ProfileTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
    display_name: String,
    username: String,
    bio: String,
}

#[derive(Template)]
#[template(path = "web/moderation.html")]
struct ModerationTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
    queue_count: i64,
}

#[derive(Template)]
#[template(path = "web/auth_login.html")]
struct AuthLoginTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
}

#[derive(Template)]
#[template(path = "web/auth_register.html")]
struct AuthRegisterTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
}

#[derive(Template)]
#[template(path = "web/auth_forgot.html")]
struct AuthForgotTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
}

#[derive(Template)]
#[template(path = "web/auth_reset.html")]
struct AuthResetTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
    token: String,
}

#[derive(Template)]
#[template(path = "web/auth_magic.html")]
struct AuthMagicTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
    token: String,
}

#[derive(Template)]
#[template(path = "web/auth_verify.html")]
struct AuthVerifyTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
    token: String,
}

#[derive(Template)]
#[template(path = "web/settings_devices.html")]
struct SettingsDevicesTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
    sessions: Vec<SessionItem>,
}

#[derive(Template)]
#[template(path = "web/settings_notifications.html")]
struct SettingsNotificationsTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
    notifications: Vec<NotificationItem>,
}

#[derive(Template)]
#[template(path = "web/settings_security.html")]
struct SettingsSecurityTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
    has_2fa: bool,
}

#[derive(Template)]
#[template(path = "web/info_page.html")]
struct InfoPageTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
    badge: &'static str,
    page_title: &'static str,
    subtitle: &'static str,
    paragraphs: Vec<&'static str>,
    cta_href: String,
    cta_label: &'static str,
}

#[derive(Template)]
#[template(path = "web/dev_mail.html")]
struct DevMailTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
    emails: Vec<DevMailItem>,
}

#[derive(Template)]
#[template(path = "web/not_found.html")]
struct NotFoundTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
}

#[derive(Debug, Deserialize, Default)]
struct SearchQuery {
    q: Option<String>,
    region: Option<String>,
    category: Option<String>,
    tag: Option<String>,
    hot: Option<String>,
    tab: Option<String>,
    kind: Option<String>,
    sort: Option<String>,
    purpose: Option<String>,
    page: Option<i64>,
}

#[derive(Debug, Deserialize, Default)]
struct CompareQuery {
    a: Option<String>,
    b: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
struct TokenQuery {
    token: Option<String>,
}

fn render_html<T: Template>(tmpl: T, status: StatusCode) -> Response {
    match tmpl.render() {
        Ok(html) => {
            let mut res = (status, Html(html)).into_response();
            apply_security_headers(res.headers_mut(), false);
            res
        }
        Err(err) => {
            tracing::error!(?err, "askama template render failed");
            let mut res = (
                StatusCode::INTERNAL_SERVER_ERROR,
                Html("<h1>Lỗi kết xuất giao diện</h1>".to_string()),
            )
                .into_response();
            apply_security_headers(res.headers_mut(), false);
            res
        }
    }
}

fn auth_ctx(user: &Option<AuthUser>) -> (bool, String) {
    match user {
        Some(u) => (true, u.display_name.clone()),
        None => (false, String::new()),
    }
}

fn category_label(cat: &str) -> String {
    match cat {
        "check-in" | "chup-hinh" | "visit" => "Chụp hình & Check-in".to_string(),
        "an-uong" | "food" => "Ăn uống & Đặc sản".to_string(),
        "cafe" | "ca-phe" => "Cà phê & View biển".to_string(),
        "luu-tru" | "stay" => "Lưu trú".to_string(),
        "hoat-dong" => "Hoạt động & Trải nghiệm".to_string(),
        "binh-minh-hoang-hon" | "binh-minh" => "Bình minh & Hoàng hôn".to_string(),
        "di-chuyen" | "transport" => "Di chuyển".to_string(),
        _ => "Tham quan".to_string(),
    }
}

fn format_vnd(amount: i64) -> String {
    if amount <= 0 {
        return "Miễn phí".to_string();
    }
    let s = amount.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3 + 4);
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push('.');
        }
        out.push(ch);
    }
    let formatted: String = out.chars().rev().collect();
    format!("{formatted} ₫")
}

fn trip_status_label(status: &str) -> String {
    match status {
        "planning" => "Đang lên kế hoạch".to_string(),
        "ongoing" => "Đang đi".to_string(),
        "done" | "completed" => "Đã hoàn thành".to_string(),
        "archived" => "Đã lưu trữ".to_string(),
        other => other.to_string(),
    }
}

fn trip_visibility_label(vis: &str) -> String {
    match vis {
        "public" => "Công khai".to_string(),
        "link" | "unlisted" => "Có liên kết".to_string(),
        "members" => "Chỉ thành viên".to_string(),
        "private" => "Riêng tư".to_string(),
        other => other.to_string(),
    }
}

fn stop_status_label(status: &str) -> String {
    match status {
        "done" => "Đã đi".to_string(),
        "skipped" => "Bỏ qua".to_string(),
        _ => "Dự kiến".to_string(),
    }
}

fn transport_mode_label(mode: &str) -> String {
    match mode.trim().to_ascii_lowercase().as_str() {
        "" => String::new(),
        "walk" | "walking" | "di-bo" => "Đi bộ".to_string(),
        "bike" => "Xe máy / Xe đạp".to_string(),
        "motorbike" | "xe-may" | "scooter" => "Xe máy".to_string(),
        "car" | "o-to" | "taxi" | "grab" => "Ô tô / Taxi".to_string(),
        "bus" | "xe-khach" => "Xe khách / Bus".to_string(),
        "train" | "tau-hoa" => "Tàu hỏa".to_string(),
        "flight" | "plane" | "may-bay" => "Máy bay".to_string(),
        "boat" | "ferry" | "cano" => "Tàu / Cano".to_string(),
        "bicycle" | "xe-dap" => "Xe đạp".to_string(),
        _ => mode.trim().to_string(),
    }
}

fn format_duration_vi(min: i32) -> String {
    if min <= 0 {
        return String::new();
    }
    if min < 60 {
        return format!("{min} phút");
    }
    let h = min / 60;
    let m = min % 60;
    if m == 0 {
        format!("{h} giờ")
    } else {
        format!("{h}g {m}p")
    }
}

fn day_accent_color(idx: usize) -> String {
    const PALETTE: [&str; 6] = [
        "#0369a1", "#059669", "#d97706", "#7c3aed", "#dc2626", "#0891b2",
    ];
    PALETTE[idx % PALETTE.len()].to_string()
}

fn summarize_trip_days(days: &[DaySection], budget: i64) -> TripStats {
    let total_stops: usize = days.iter().map(|d| d.stops.len()).sum();
    let done_stops: usize = days
        .iter()
        .flat_map(|d| d.stops.iter())
        .filter(|s| s.status == "done")
        .count();
    let total_cost: i64 = days.iter().map(|d| d.total_cost).sum();
    let (budget_pct, budget_over) = if budget > 0 {
        let pct = ((total_cost as f64 / budget as f64) * 100.0).round() as u32;
        (pct.min(100), total_cost > budget)
    } else {
        (0, false)
    };
    TripStats {
        total_stops,
        done_stops,
        total_cost_formatted: format_vnd(total_cost),
        budget_formatted: if budget > 0 {
            format_vnd(budget)
        } else {
            "Chưa đặt".to_string()
        },
        budget_pct,
        budget_over,
    }
}

fn escape_html_text(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn render_inline_md(escaped: &str) -> String {
    let mut out = String::with_capacity(escaped.len());
    let mut rest = escaped;
    while let Some(start) = rest.find("**") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        if let Some(end) = after.find("**") {
            out.push_str("<strong>");
            out.push_str(&after[..end]);
            out.push_str("</strong>");
            rest = &after[end + 2..];
        } else {
            out.push_str("**");
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

fn render_safe_markdown(mdx: &str) -> String {
    let mut html = String::new();
    let mut in_list = false;
    for raw_line in mdx.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            if in_list {
                html.push_str("</ul>");
                in_list = false;
            }
            continue;
        }
        let esc = render_inline_md(&escape_html_text(trimmed));
        if let Some(h3) = esc.strip_prefix("### ") {
            if in_list {
                html.push_str("</ul>");
                in_list = false;
            }
            html.push_str("<h3>");
            html.push_str(h3);
            html.push_str("</h3>");
        } else if let Some(h2) = esc.strip_prefix("## ") {
            if in_list {
                html.push_str("</ul>");
                in_list = false;
            }
            html.push_str("<h2>");
            html.push_str(h2);
            html.push_str("</h2>");
        } else if let Some(li) = esc.strip_prefix("- ").or_else(|| esc.strip_prefix("* ")) {
            if !in_list {
                html.push_str("<ul>");
                in_list = true;
            }
            html.push_str("<li>");
            html.push_str(li);
            html.push_str("</li>");
        } else if let Some(bq) = esc.strip_prefix("&gt; ") {
            if in_list {
                html.push_str("</ul>");
                in_list = false;
            }
            html.push_str("<blockquote>");
            html.push_str(bq);
            html.push_str("</blockquote>");
        } else {
            if in_list {
                html.push_str("</ul>");
                in_list = false;
            }
            html.push_str("<p>");
            html.push_str(&esc);
            html.push_str("</p>");
        }
    }
    if in_list {
        html.push_str("</ul>");
    }
    html
}

fn fact_key_label(key: &str) -> String {
    match key {
        "opening_hours" => "Giờ mở cửa".to_string(),
        "ticket_price" => "Giá vé".to_string(),
        "best_time" => "Thời điểm đẹp".to_string(),
        "access" => "Cách di chuyển".to_string(),
        "altitude" => "Độ cao".to_string(),
        "duration" => "Thời lượng gợi ý".to_string(),
        "address" => "Địa chỉ".to_string(),
        "highlight" => "Điểm nổi bật".to_string(),
        "parking" => "Gửi xe".to_string(),
        "dress_code" => "Trang phục".to_string(),
        other => other.replace('_', " "),
    }
}

fn source_kind_label(kind: &str) -> String {
    match kind {
        "wikipedia" => "Wikipedia".to_string(),
        "wikidata" => "Wikidata".to_string(),
        "osm" => "OpenStreetMap".to_string(),
        "google_places" => "Google Places".to_string(),
        "official" => "Cổng chính thức".to_string(),
        "community" => "Cộng đồng".to_string(),
        _ => "Tham khảo".to_string(),
    }
}

fn extract_json_strings(val: &serde_json::Value) -> Vec<String> {
    let Some(arr) = val.as_array() else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| {
            if let Some(s) = item.as_str() {
                Some(s.to_string())
            } else {
                item.get("text")
                    .and_then(|t| t.as_str())
                    .map(str::to_string)
            }
        })
        .collect()
}

fn place_thumb_url(id: &str) -> String {
    if id == "sys-place-py-nui-chop-chai" {
        "/icon.svg".to_string()
    } else {
        format!("/seed-images/thumbs/{id}.webp")
    }
}

fn place_image_url(id: &str) -> String {
    if id == "sys-place-py-nui-chop-chai" {
        "/icon.svg".to_string()
    } else {
        format!("/seed-images/{id}.webp")
    }
}

fn short_text(s: &str, max_chars: usize) -> String {
    let mut out: String = s.chars().take(max_chars).collect();
    if s.chars().count() > max_chars {
        out.push_str("...");
    }
    out
}

fn empty_trip() -> TripCard {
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
        budget: 0,
        budget_formatted: String::new(),
        cover_url: String::new(),
    }
}

async fn load_regions(state: &AppState) -> Vec<RegionOption> {
    sqlx::query("SELECT id, name FROM regions ORDER BY name ASC LIMIT 100")
        .fetch_all(state.pool())
        .await
        .unwrap_or_default()
        .into_iter()
        .filter_map(|r| {
            Some(RegionOption {
                id: r.try_get("id").ok()?,
                name: r.try_get("name").ok()?,
            })
        })
        .collect()
}

fn map_place_card_row(r: &sqlx::postgres::PgRow) -> Option<PlaceCard> {
    let id: String = r.try_get("id").ok()?;
    let cat: String = r
        .try_get("category")
        .unwrap_or_else(|_| "check-in".to_string());
    let desc: String = r.try_get("description").unwrap_or_default();
    let note: String = r.try_get("note").unwrap_or_default();
    let tags_val: serde_json::Value = r
        .try_get("tags")
        .unwrap_or_else(|_| serde_json::Value::Array(vec![]));
    let tags: Vec<String> = tags_val
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .take(4)
                .collect()
        })
        .unwrap_or_default();
    Some(PlaceCard {
        thumb_url: place_thumb_url(&id),
        id,
        name: r.try_get("name").ok()?,
        area: r.try_get("area").unwrap_or_default(),
        region_name: r.try_get("region_name").unwrap_or_default(),
        category_label: category_label(&cat),
        description_short: short_text(&desc, 130),
        price_range: r.try_get("price_range").unwrap_or_default(),
        best_time: r.try_get("best_time").unwrap_or_default(),
        note_short: short_text(&note, 90),
        tags,
        likes_count: r.try_get("likes_count").unwrap_or(0),
        has_editorial: r.try_get("has_editorial").unwrap_or(false),
        hot: r.try_get("hot").unwrap_or(false),
        duration_min: r.try_get("duration_min").unwrap_or(60),
        lat: r.try_get("lat").ok().flatten(),
        lng: r.try_get("lng").ok().flatten(),
    })
}

async fn load_places(
    state: &AppState,
    q: &str,
    region: &str,
    category: &str,
    limit: i64,
) -> Vec<PlaceCard> {
    let pattern = if q.trim().is_empty() {
        None
    } else {
        Some(format!("%{}%", q.trim()))
    };
    let region_opt = if region.trim().is_empty() {
        None
    } else {
        Some(region.trim().to_string())
    };
    let cat_opt = if category.trim().is_empty() {
        None
    } else {
        Some(category.trim().to_string())
    };

    sqlx::query(
        r#"
        SELECT p.id, p.name, p.area, p.category, p.description, p.hot, p.duration_min,
               COALESCE(p.price_range, '') AS price_range,
               COALESCE(p.best_time, '') AS best_time,
               COALESCE(p.note, '') AS note,
               p.tags,
               p.lat::float8 AS lat, p.lng::float8 AS lng,
               COALESCE(r.name, '') AS region_name,
               (SELECT COUNT(*) FROM place_likes plk WHERE plk.place_id = p.id)::bigint AS likes_count,
               EXISTS(SELECT 1 FROM place_content pc WHERE pc.place_id = p.id AND pc.status = 'published') AS has_editorial
        FROM places p
        LEFT JOIN regions r ON r.id = p.region_id
        WHERE p.is_active = true
          AND ($1::text IS NULL OR p.name ILIKE $1 OR p.area ILIKE $1 OR p.description ILIKE $1 OR p.search_text ILIKE $1)
          AND ($2::text IS NULL OR p.region_id = $2)
          AND ($3::text IS NULL OR p.category = $3)
        ORDER BY p.hot DESC, p.name ASC
        LIMIT $4
        "#,
    )
    .bind(pattern)
    .bind(region_opt)
    .bind(cat_opt)
    .bind(limit)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default()
    .iter()
    .filter_map(map_place_card_row)
    .collect()
}

fn safe_json_script(val: &serde_json::Value) -> String {
    serde_json::to_string(val)
        .unwrap_or_else(|_| "{}".to_string())
        .replace("</", "<\\/")
}

fn build_trip_map_json(title: &str, days: &[DaySection]) -> (bool, String) {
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

fn build_trip_stops_json(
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

fn build_trip_editor_json(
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

fn build_places_map_json(title: &str, places: &[PlaceCard]) -> (bool, String) {
    let mut items = Vec::new();
    for (idx, p) in places.iter().enumerate() {
        if let (Some(lat), Some(lng)) = (p.lat, p.lng)
            && lat.is_finite()
            && lng.is_finite()
        {
            items.push(json!({
                "id": p.id,
                "dayIndex": 0,
                "dayLabel": p.area,
                "order": idx + 1,
                "name": p.name,
                "meta": format!("{} • {} phút", p.category_label, p.duration_min),
                "href": format!("/library/{}", p.id),
                "lat": lat,
                "lng": lng,
            }));
        }
    }
    let has_map = !items.is_empty();
    let payload = json!({
        "title": title,
        "drawRoutes": false,
        "items": items,
    });
    (has_map, safe_json_script(&payload))
}

fn build_compare_map_json(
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

async fn load_public_trips(state: &AppState, q: &str, limit: i64) -> Vec<TripCard> {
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

fn post_kind_label(kind: &str) -> String {
    match kind {
        "trip_share" => "Chia sẻ chuyến đi".to_string(),
        "place_story" => "Câu chuyện địa điểm".to_string(),
        "story" => "Ký sự / Trải nghiệm".to_string(),
        "guide" => "Cẩm nang".to_string(),
        "review" => "Đánh giá".to_string(),
        _ => "Bài viết".to_string(),
    }
}

fn trip_purpose_label(purpose: &str) -> String {
    match purpose {
        "resort" => "Nghỉ dưỡng".to_string(),
        "backpacking" => "Phượt & Khám phá".to_string(),
        "group_hangout" => "Tụ tập nhóm".to_string(),
        "sightseeing" => "Tham quan".to_string(),
        _ => String::new(),
    }
}

fn post_card_from_row(r: sqlx::postgres::PgRow) -> Option<PostCard> {
    let post_kind = r
        .try_get("post_kind")
        .unwrap_or_else(|_| "place_story".to_string());
    let purpose: String = r.try_get("purpose").unwrap_or_default();
    let cover_pid: String = r.try_get("cover_place_id").unwrap_or_default();
    Some(PostCard {
        slug: r.try_get("slug").ok()?,
        title: r.try_get("title").ok()?,
        excerpt: r.try_get("excerpt").unwrap_or_default(),
        post_kind_label: post_kind_label(&post_kind),
        post_kind,
        purpose_label: trip_purpose_label(&purpose),
        author_name: r.try_get("author_name").unwrap_or_default(),
        region_name: r.try_get("region_name").unwrap_or_default(),
        cover_url: if cover_pid.is_empty() {
            String::new()
        } else {
            place_thumb_url(&cover_pid)
        },
        likes_count: r.try_get("likes_count").unwrap_or(0),
        comments_count: r.try_get("comments_count").unwrap_or(0),
        duration_days: r.try_get("duration_days").unwrap_or(0),
    })
}

async fn load_recent_posts(state: &AppState, q: &str, limit: i64) -> Vec<PostCard> {
    load_explore_posts(state, q, "", "newest", "", "", "", limit).await
}

#[allow(clippy::too_many_arguments)]
async fn load_explore_posts(
    state: &AppState,
    q: &str,
    kind: &str,
    sort: &str,
    region: &str,
    purpose: &str,
    tag: &str,
    limit: i64,
) -> Vec<PostCard> {
    let pattern = if q.trim().is_empty() {
        None
    } else {
        Some(format!("%{}%", q.trim()))
    };
    let kind_opt = match kind.trim() {
        "trip_share" | "place_story" => Some(kind.trim().to_string()),
        _ => None,
    };
    let region_opt = if region.trim().is_empty() {
        None
    } else {
        Some(region.trim().to_string())
    };
    let purpose_opt = if purpose.trim().is_empty() {
        None
    } else {
        Some(purpose.trim().to_string())
    };
    let tag_opt = if tag.trim().is_empty() {
        None
    } else {
        Some(tag.trim().to_string())
    };
    let order_clause = if sort == "hot" {
        "p.hot_score DESC, p.created_at DESC"
    } else {
        "p.created_at DESC"
    };
    let sql = format!(
        r#"
        SELECT p.slug, p.title, COALESCE(p.excerpt, '') AS excerpt,
               COALESCE(p.post_kind, 'place_story') AS post_kind,
               COALESCE(p.purpose, '') AS purpose,
               COALESCE(u.display_name, 'Thành viên') AS author_name,
               COALESCE(rg.name, '') AS region_name,
               COALESCE(p.likes_count, 0)::bigint AS likes_count,
               COALESCE(p.comments_count, 0)::bigint AS comments_count,
               COALESCE(p.duration_days, 0) AS duration_days,
               COALESCE(
                   NULLIF(p.primary_place_id, ''),
                   (SELECT pp.place_id FROM post_places pp WHERE pp.post_id = p.id ORDER BY pp.is_primary DESC, pp.sort_order ASC LIMIT 1),
                   (SELECT s.place_id FROM stops s WHERE s.trip_id = p.trip_id AND s.place_id IS NOT NULL ORDER BY s.position ASC LIMIT 1),
                   ''
               ) AS cover_place_id
        FROM posts p
        LEFT JOIN users u ON u.id = p.author_id
        LEFT JOIN regions rg ON rg.id = p.region_id
        WHERE p.deleted_at IS NULL
          AND p.status = 'published'
          AND p.visibility = 'public'
          AND p.quarantined_at IS NULL
          AND ($1::text IS NULL OR p.title ILIKE $1 OR COALESCE(p.excerpt, '') ILIKE $1 OR p.plain_text ILIKE $1)
          AND ($2::text IS NULL OR p.post_kind = $2)
          AND ($3::text IS NULL OR p.region_id = $3)
          AND ($4::text IS NULL OR p.purpose = $4)
          AND ($5::text IS NULL OR EXISTS (
              SELECT 1 FROM post_tags pt JOIN tags t ON t.id = pt.tag_id
              WHERE pt.post_id = p.id AND t.slug = $5
          ))
        ORDER BY {order_clause}
        LIMIT $6
        "#
    );
    sqlx::query(&sql)
        .bind(pattern)
        .bind(kind_opt)
        .bind(region_opt)
        .bind(purpose_opt)
        .bind(tag_opt)
        .bind(limit)
        .fetch_all(state.pool())
        .await
        .unwrap_or_default()
        .into_iter()
        .filter_map(post_card_from_row)
        .collect()
}

async fn load_trip_days(state: &AppState, trip_id: &str, hide_costs: bool) -> Vec<DaySection> {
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
            let encoded: String =
                url::form_urlencoded::byte_serialize(query_raw.as_bytes()).collect();
            format!("https://www.google.com/maps/search/?api=1&query={encoded}")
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

async fn home_handler(headers: HeaderMap) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);

    let region_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM regions")
        .fetch_one(state.pool())
        .await
        .unwrap_or(0);
    let place_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM places WHERE is_active = true")
        .fetch_one(state.pool())
        .await
        .unwrap_or(0);
    let public_trip_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM trips WHERE deleted_at IS NULL AND visibility = 'public'",
    )
    .fetch_one(state.pool())
    .await
    .unwrap_or(0);
    let post_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM posts WHERE deleted_at IS NULL AND status = 'published' AND visibility = 'public'",
    )
    .fetch_one(state.pool())
    .await
    .unwrap_or(0);

    let featured_places = load_places(&state, "", "", "", 6).await;
    let public_trips = load_public_trips(&state, "", 6).await;
    let recent_posts = load_recent_posts(&state, "", 6).await;

    render_html(
        HomeTemplate {
            active_nav: "home",
            is_authenticated,
            user_display_name,
            region_count,
            place_count,
            public_trip_count,
            post_count,
            featured_places,
            public_trips,
            recent_posts,
        },
        StatusCode::OK,
    )
}

async fn explore_handler(headers: HeaderMap, Query(q): Query<SearchQuery>) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);
    let query = q.q.unwrap_or_default();
    let selected_kind = match q.kind.as_deref() {
        Some("trip_share") => "trip_share".to_string(),
        Some("place_story") => "place_story".to_string(),
        _ => "all".to_string(),
    };
    let selected_sort = if q.sort.as_deref() == Some("hot") {
        "hot".to_string()
    } else {
        "newest".to_string()
    };
    let selected_region = q.region.unwrap_or_default();
    let selected_purpose = q.purpose.unwrap_or_default();
    let selected_tag = q.tag.unwrap_or_default();

    let regions = load_regions(&state).await;
    let posts = load_explore_posts(
        &state,
        &query,
        &selected_kind,
        &selected_sort,
        &selected_region,
        &selected_purpose,
        &selected_tag,
        18,
    )
    .await;
    let public_trips = load_public_trips(&state, &query, 6).await;
    let total_places_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM places WHERE is_active = true")
            .fetch_one(state.pool())
            .await
            .unwrap_or(0);
    let tags = sqlx::query(
        r#"
        SELECT t.slug, t.name, COUNT(pt.post_id)::bigint AS cnt
        FROM tags t
        LEFT JOIN post_tags pt ON pt.tag_id = t.id
        GROUP BY t.id, t.slug, t.name
        ORDER BY cnt DESC, t.name ASC
        LIMIT 16
        "#,
    )
    .fetch_all(state.pool())
    .await
    .unwrap_or_default()
    .into_iter()
    .filter_map(|r| {
        Some(TagChip {
            slug: r.try_get("slug").ok()?,
            name: r.try_get("name").ok()?,
            post_count: r.try_get("cnt").unwrap_or(0),
        })
    })
    .collect();

    render_html(
        ExploreTemplate {
            active_nav: "explore",
            is_authenticated,
            user_display_name,
            query,
            selected_kind,
            selected_sort,
            selected_region,
            selected_purpose,
            selected_tag,
            regions,
            tags,
            posts,
            public_trips,
            total_places_count,
        },
        StatusCode::OK,
    )
}

async fn library_handler(headers: HeaderMap, Query(q): Query<SearchQuery>) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);
    let query = q.q.unwrap_or_default();
    let selected_region = q.region.unwrap_or_default();
    let selected_category = q.category.unwrap_or_default();
    let selected_tag = q.tag.unwrap_or_default();
    let hot_only = q.hot.as_deref() == Some("1") || q.hot.as_deref() == Some("true");
    let selected_tab = match q.tab.as_deref() {
        Some("mine") if user.is_some() => "mine".to_string(),
        Some("community") => "community".to_string(),
        _ => "system".to_string(),
    };
    let page_size: i64 = 48;
    let page = q.page.unwrap_or(1).max(1);
    let offset = (page - 1) * page_size;

    let pattern = if query.trim().is_empty() {
        None
    } else {
        Some(format!("%{}%", query.trim()))
    };
    let region_opt = if selected_region.trim().is_empty() {
        None
    } else {
        Some(selected_region.trim().to_string())
    };
    let cat_opt = if selected_category.trim().is_empty() {
        None
    } else {
        Some(selected_category.trim().to_string())
    };
    let tag_opt = if selected_tag.trim().is_empty() {
        None
    } else {
        Some(selected_tag.trim().to_string())
    };
    let owner_opt = if selected_tab == "mine" {
        user.as_ref().map(|u| u.id.clone())
    } else {
        None
    };

    let total_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM places WHERE is_active = true")
        .fetch_one(state.pool())
        .await
        .unwrap_or(0);

    let matched_count: i64 = sqlx::query_scalar(
        r#"
        SELECT COUNT(*)
        FROM places p
        WHERE p.is_active = true
          AND (
            ($5::text = 'system' AND p.scope = 'system')
            OR ($5::text = 'community' AND p.scope = 'public')
            OR ($5::text = 'mine' AND p.owner_id = $6)
          )
          AND ($1::text IS NULL OR p.name ILIKE $1 OR p.area ILIKE $1 OR p.description ILIKE $1 OR p.note ILIKE $1 OR p.search_text ILIKE $1)
          AND ($2::text IS NULL OR p.region_id = $2)
          AND ($3::text IS NULL OR p.category = $3)
          AND ($4::text IS NULL OR p.tags ? $4)
          AND (NOT $7::bool OR p.hot = true)
        "#,
    )
    .bind(&pattern)
    .bind(&region_opt)
    .bind(&cat_opt)
    .bind(&tag_opt)
    .bind(&selected_tab)
    .bind(&owner_opt)
    .bind(hot_only)
    .fetch_one(state.pool())
    .await
    .unwrap_or(0);

    let total_pages = ((matched_count + page_size - 1) / page_size).max(1);
    let page = page.min(total_pages);

    let places: Vec<PlaceCard> = sqlx::query(
        r#"
        SELECT p.id, p.name, p.area, p.category, p.description, p.hot, p.duration_min,
               COALESCE(p.price_range, '') AS price_range,
               COALESCE(p.best_time, '') AS best_time,
               COALESCE(p.note, '') AS note,
               p.tags,
               p.lat::float8 AS lat, p.lng::float8 AS lng,
               COALESCE(r.name, '') AS region_name,
               (SELECT COUNT(*) FROM place_likes plk WHERE plk.place_id = p.id)::bigint AS likes_count,
               EXISTS(SELECT 1 FROM place_content pc WHERE pc.place_id = p.id AND pc.status = 'published') AS has_editorial
        FROM places p
        LEFT JOIN regions r ON r.id = p.region_id
        WHERE p.is_active = true
          AND (
            ($5::text = 'system' AND p.scope = 'system')
            OR ($5::text = 'community' AND p.scope = 'public')
            OR ($5::text = 'mine' AND p.owner_id = $6)
          )
          AND ($1::text IS NULL OR p.name ILIKE $1 OR p.area ILIKE $1 OR p.description ILIKE $1 OR p.note ILIKE $1 OR p.search_text ILIKE $1)
          AND ($2::text IS NULL OR p.region_id = $2)
          AND ($3::text IS NULL OR p.category = $3)
          AND ($4::text IS NULL OR p.tags ? $4)
          AND (NOT $7::bool OR p.hot = true)
        ORDER BY p.hot DESC, p.name ASC
        LIMIT $8 OFFSET $9
        "#,
    )
    .bind(&pattern)
    .bind(&region_opt)
    .bind(&cat_opt)
    .bind(&tag_opt)
    .bind(&selected_tab)
    .bind(&owner_opt)
    .bind(hot_only)
    .bind(page_size)
    .bind(offset)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default()
    .iter()
    .filter_map(map_place_card_row)
    .collect();

    let region_info = if let Some(ref rid) = region_opt {
        sqlx::query(
            "SELECT name, COALESCE(merged_name, '') AS merged_name, COALESCE(aka, '') AS aka, COALESCE(note, '') AS note FROM regions WHERE id = $1 LIMIT 1",
        )
        .bind(rid)
        .fetch_optional(state.pool())
        .await
        .ok()
        .flatten()
        .map(|r| RegionDetailInfo {
            name: r.try_get("name").unwrap_or_default(),
            merged_name: r.try_get("merged_name").unwrap_or_default(),
            aka: r.try_get("aka").unwrap_or_default(),
            note: r.try_get("note").unwrap_or_default(),
        })
    } else {
        None
    };

    let tags: Vec<TagChip> = sqlx::query(
        "SELECT slug, name, 0::bigint AS cnt FROM tags WHERE is_system = true ORDER BY sort_order ASC, name ASC LIMIT 16",
    )
    .fetch_all(state.pool())
    .await
    .unwrap_or_default()
    .into_iter()
    .filter_map(|r| {
        Some(TagChip {
            slug: r.try_get("slug").ok()?,
            name: r.try_get("name").ok()?,
            post_count: 0,
        })
    })
    .collect();

    let regions = load_regions(&state).await;
    let (has_map, map_json) = build_places_map_json("Bản đồ thư viện địa điểm", &places);

    render_html(
        LibraryTemplate {
            active_nav: "library",
            is_authenticated,
            user_display_name,
            total_count,
            matched_count,
            query,
            selected_tab,
            selected_region,
            selected_category,
            selected_tag,
            hot_only,
            page,
            total_pages,
            has_prev: page > 1,
            has_next: page < total_pages,
            prev_page: (page - 1).max(1),
            next_page: (page + 1).min(total_pages),
            region_info,
            regions,
            tags,
            places,
            has_map,
            map_json,
        },
        StatusCode::OK,
    )
}

async fn place_detail_handler(headers: HeaderMap, Path(id): Path<String>) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);

    let row = sqlx::query(
        r#"
        SELECT p.id, p.name, p.area, p.category, p.description,
               COALESCE(p.note, '') AS note,
               COALESCE(p.map_query, '') AS map_query,
               p.tags,
               COALESCE(p.region_id, '') AS region_id,
               COALESCE(p.price_range, '') AS price_range,
               COALESCE(p.best_time, '') AS best_time,
               COALESCE(p.duration_min, 60) AS duration_min,
               COALESCE(p.hot, false) AS hot,
               p.lat::float8 AS lat, p.lng::float8 AS lng,
               COALESCE(r.name, '') AS region_name,
               COALESCE(r.merged_name, '') AS region_merged_name,
               COALESCE(r.note, '') AS region_note
        FROM places p
        LEFT JOIN regions r ON r.id = p.region_id
        WHERE p.id = $1 AND p.is_active = true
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

    let lat: Option<f64> = row.try_get("lat").ok().flatten();
    let lng: Option<f64> = row.try_get("lng").ok().flatten();
    let cat: String = row
        .try_get("category")
        .unwrap_or_else(|_| "check-in".to_string());
    let region_id: String = row.try_get("region_id").unwrap_or_default();
    let tags_val: serde_json::Value = row
        .try_get("tags")
        .unwrap_or_else(|_| serde_json::Value::Array(vec![]));
    let tags: Vec<String> = tags_val
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();

    let like_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM place_likes WHERE place_id = $1")
            .bind(&id)
            .fetch_one(state.pool())
            .await
            .unwrap_or(0);

    let content_row = sqlx::query(
        "SELECT COALESCE(summary, '') AS summary, COALESCE(body_mdx, '') AS body_mdx, COALESCE(hero_image_url, '') AS hero_image_url FROM place_content WHERE place_id = $1 AND status = 'published' LIMIT 1",
    )
    .bind(&id)
    .fetch_optional(state.pool())
    .await
    .ok()
    .flatten();

    let (editorial_summary, editorial_body_html, hero_override) = match content_row {
        Some(cr) => {
            let summary: String = cr.try_get("summary").unwrap_or_default();
            let body_mdx: String = cr.try_get("body_mdx").unwrap_or_default();
            let hero: String = cr.try_get("hero_image_url").unwrap_or_default();
            (summary, render_safe_markdown(&body_mdx), hero)
        }
        None => (String::new(), String::new(), String::new()),
    };
    let has_editorial = !editorial_summary.is_empty() || !editorial_body_html.is_empty();

    let facts: Vec<PlaceFactItem> = sqlx::query(
        "SELECT key, value_json, COALESCE(confidence, 0.9)::float8 AS confidence FROM place_facts WHERE place_id = $1 ORDER BY id ASC",
    )
    .bind(&id)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default()
    .into_iter()
    .filter_map(|r| {
        let key: String = r.try_get("key").ok()?;
        let val: serde_json::Value = r.try_get("value_json").ok()?;
        let value = match val {
            serde_json::Value::String(s) => s,
            other => other.to_string(),
        };
        let conf: f64 = r.try_get("confidence").unwrap_or(0.9);
        Some(PlaceFactItem {
            label: fact_key_label(&key),
            value,
            confidence_pct: (conf * 100.0).round() as i32,
        })
    })
    .collect();

    let history_events: Vec<PlaceHistoryItem> = sqlx::query(
        "SELECT date_text, title, description FROM place_history_events WHERE place_id = $1 ORDER BY order_index ASC",
    )
    .bind(&id)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default()
    .into_iter()
    .filter_map(|r| {
        Some(PlaceHistoryItem {
            date_text: r.try_get("date_text").unwrap_or_default(),
            title: r.try_get("title").ok()?,
            description: r.try_get("description").unwrap_or_default(),
        })
    })
    .collect();

    let sources: Vec<PlaceSourceItem> = sqlx::query(
        "SELECT kind, title, url, COALESCE(license, '') AS license FROM place_sources WHERE place_id = $1 ORDER BY id ASC",
    )
    .bind(&id)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default()
    .into_iter()
    .filter_map(|r| {
        let kind: String = r.try_get("kind").unwrap_or_default();
        Some(PlaceSourceItem {
            kind_label: source_kind_label(&kind),
            title: r.try_get("title").ok()?,
            url: r.try_get("url").ok()?,
            license: r.try_get("license").unwrap_or_default(),
        })
    })
    .collect();

    let media_links: Vec<PlaceMediaItem> = sqlx::query(
        "SELECT platform, title, url FROM place_media_links WHERE place_id = $1 AND status = 'approved' ORDER BY created_at DESC",
    )
    .bind(&id)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default()
    .into_iter()
    .filter_map(|r| {
        Some(PlaceMediaItem {
            platform: r.try_get("platform").unwrap_or_default(),
            title: r.try_get("title").ok()?,
            url: r.try_get("url").ok()?,
        })
    })
    .collect();

    let digest_row =
        sqlx::query("SELECT pros, cons, tips FROM place_review_digest WHERE place_id = $1 LIMIT 1")
            .bind(&id)
            .fetch_optional(state.pool())
            .await
            .ok()
            .flatten();

    let (pros, cons, tips) = match digest_row {
        Some(dr) => (
            extract_json_strings(&dr.try_get("pros").unwrap_or(serde_json::Value::Null)),
            extract_json_strings(&dr.try_get("cons").unwrap_or(serde_json::Value::Null)),
            extract_json_strings(&dr.try_get("tips").unwrap_or(serde_json::Value::Null)),
        ),
        None => (Vec::new(), Vec::new(), Vec::new()),
    };
    let has_digest = !pros.is_empty() || !cons.is_empty() || !tips.is_empty();

    let nearby_places: Vec<PlaceCard> = if !region_id.is_empty() {
        sqlx::query(
            r#"
            SELECT p.id, p.name, p.area, p.category, p.description, p.hot, p.duration_min,
                   COALESCE(p.price_range, '') AS price_range,
                   COALESCE(p.best_time, '') AS best_time,
                   COALESCE(p.note, '') AS note,
                   p.tags,
                   p.lat::float8 AS lat, p.lng::float8 AS lng,
                   COALESCE(r.name, '') AS region_name,
                   0::bigint AS likes_count,
                   false AS has_editorial
            FROM places p
            LEFT JOIN regions r ON r.id = p.region_id
            WHERE p.is_active = true AND p.region_id = $1 AND p.id <> $2
            ORDER BY p.hot DESC, p.name ASC
            LIMIT 6
            "#,
        )
        .bind(&region_id)
        .bind(&id)
        .fetch_all(state.pool())
        .await
        .unwrap_or_default()
        .iter()
        .filter_map(map_place_card_row)
        .collect()
    } else {
        Vec::new()
    };

    let featured_trips: Vec<TripCard> = sqlx::query(
        r#"
        SELECT DISTINCT t.id, t.name, t.departure, COALESCE(t.start_date::text, '') AS start_date,
               t.status, t.visibility, COALESCE(t.budget, 0)::bigint AS budget,
               COALESCE(u.display_name, 'Ẩn danh') AS owner_name
        FROM stops s
        JOIN trips t ON t.id = s.trip_id
        LEFT JOIN users u ON u.id = t.owner_id
        WHERE s.place_id = $1 AND t.deleted_at IS NULL AND t.visibility = 'public'
        LIMIT 4
        "#,
    )
    .bind(&id)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default()
    .into_iter()
    .filter_map(|r| {
        let status: String = r.try_get("status").unwrap_or_default();
        let visibility: String = r.try_get("visibility").unwrap_or_default();
        let budget: i64 = r.try_get("budget").unwrap_or(0);
        Some(TripCard {
            id: r.try_get("id").ok()?,
            name: r.try_get("name").ok()?,
            departure: r.try_get("departure").unwrap_or_default(),
            start_date: r.try_get("start_date").unwrap_or_default(),
            status_label: trip_status_label(&status),
            status,
            visibility_label: trip_visibility_label(&visibility),
            visibility,
            owner_name: r.try_get("owner_name").unwrap_or_default(),
            day_count: 0,
            stop_count: 0,
            budget,
            budget_formatted: if budget > 0 {
                format_vnd(budget)
            } else {
                "Chưa đặt".to_string()
            },
            cover_url: String::new(),
        })
    })
    .collect();

    let reviews = sqlx::query(
        r#"
        SELECT r.rating, r.body, COALESCE(u.display_name, 'Thành viên') AS author_name
        FROM place_reviews r
        LEFT JOIN users u ON u.id = r.author_id
        WHERE r.place_id = $1 AND r.deleted_at IS NULL
        ORDER BY r.created_at DESC
        LIMIT 30
        "#,
    )
    .bind(&id)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default()
    .into_iter()
    .map(|rv| ReviewItem {
        author_name: rv.try_get("author_name").unwrap_or_default(),
        rating: rv.try_get("rating").unwrap_or(5),
        body: rv.try_get("body").unwrap_or_default(),
    })
    .collect();

    let image_url = if !hero_override.is_empty() {
        hero_override
    } else {
        place_image_url(&id)
    };

    render_html(
        PlaceDetailTemplate {
            active_nav: "library",
            is_authenticated,
            user_display_name,
            place: PlaceDetailView {
                image_url,
                id,
                name: row.try_get("name").unwrap_or_default(),
                area: row.try_get("area").unwrap_or_default(),
                region_id,
                region_name: row.try_get("region_name").unwrap_or_default(),
                region_merged_name: row.try_get("region_merged_name").unwrap_or_default(),
                region_note: row.try_get("region_note").unwrap_or_default(),
                category_label: category_label(&cat),
                description: row.try_get("description").unwrap_or_default(),
                note: row.try_get("note").unwrap_or_default(),
                map_query: row.try_get("map_query").unwrap_or_default(),
                tags,
                price_range: row.try_get("price_range").unwrap_or_default(),
                best_time: row.try_get("best_time").unwrap_or_default(),
                duration_min: row.try_get("duration_min").unwrap_or(60),
                hot: row.try_get("hot").unwrap_or(false),
                has_coords: lat.is_some() && lng.is_some(),
                lat_str: lat.map(|v| v.to_string()).unwrap_or_default(),
                lng_str: lng.map(|v| v.to_string()).unwrap_or_default(),
                editorial_summary,
                editorial_body_html,
                has_editorial,
                pros,
                cons,
                tips,
                has_digest,
            },
            like_count,
            facts,
            history_events,
            sources,
            media_links,
            nearby_places,
            featured_trips,
            reviews,
        },
        StatusCode::OK,
    )
}

async fn place_review_handler(headers: HeaderMap, Path(id): Path<String>) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);

    let place_name: Option<String> =
        sqlx::query_scalar("SELECT name FROM places WHERE id = $1 AND is_active = true LIMIT 1")
            .bind(&id)
            .fetch_optional(state.pool())
            .await
            .ok()
            .flatten();

    let Some(place_name) = place_name else {
        return not_found_response(is_authenticated, user_display_name);
    };

    render_html(
        PlaceReviewTemplate {
            active_nav: "library",
            is_authenticated,
            user_display_name,
            place_id: id,
            place_name,
        },
        StatusCode::OK,
    )
}

async fn trips_handler(headers: HeaderMap) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);

    let trips = if let Some(u) = &user {
        sqlx::query(
            r#"
            SELECT t.id, t.name, t.departure, COALESCE(t.start_date::text, '') AS start_date,
                   t.status, t.visibility, COALESCE(t.budget, 0)::bigint AS budget,
                   (SELECT COUNT(*) FROM days d WHERE d.trip_id = t.id) AS day_count,
                   (SELECT COUNT(*) FROM stops s WHERE s.trip_id = t.id) AS stop_count,
                   COALESCE((SELECT s.place_id FROM stops s WHERE s.trip_id = t.id AND s.place_id IS NOT NULL AND s.place_id <> '' ORDER BY s.position ASC LIMIT 1), '') AS cover_place_id
            FROM trips t
            WHERE t.deleted_at IS NULL
              AND (t.owner_id = $1 OR t.id IN (SELECT trip_id FROM trip_members WHERE user_id = $1))
            ORDER BY t.created_at DESC
            LIMIT 50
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

    render_html(
        TripsTemplate {
            active_nav: "trips",
            is_authenticated,
            user_display_name,
            trips,
        },
        StatusCode::OK,
    )
}

async fn trips_public_handler(headers: HeaderMap, Query(q): Query<SearchQuery>) -> Response {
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

async fn trip_public_detail_handler(headers: HeaderMap, Path(id): Path<String>) -> Response {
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

async fn trips_compare_handler(headers: HeaderMap, Query(q): Query<CompareQuery>) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);

    let candidates = load_public_trips(&state, "", 24).await;
    let selected_a = q.a.unwrap_or_default();
    let selected_b = q.b.unwrap_or_default();
    let left = candidates
        .iter()
        .find(|t| t.id == selected_a)
        .cloned()
        .unwrap_or_else(empty_trip);
    let right = candidates
        .iter()
        .find(|t| t.id == selected_b)
        .cloned()
        .unwrap_or_else(empty_trip);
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

async fn load_accessible_trip(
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
        budget,
        budget_formatted: if budget > 0 {
            format_vnd(budget)
        } else {
            "Chưa đặt".to_string()
        },
        cover_url: String::new(),
    })
}

async fn load_trip_ui_access(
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

fn trip_member_role_meta(role: &str) -> (&'static str, &'static str, Vec<&'static str>) {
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

fn format_member_joined_at(ts: chrono::DateTime<chrono::Utc>) -> String {
    match chrono::FixedOffset::east_opt(7 * 3600) {
        Some(tz) => ts.with_timezone(&tz).format("%d/%m/%Y %H:%M").to_string(),
        None => ts.format("%d/%m/%Y %H:%M").to_string(),
    }
}

async fn load_trip_members_ui(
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

async fn trip_detail_handler(headers: HeaderMap, Path(id): Path<String>) -> Response {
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

    render_html(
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

async fn trip_edit_handler(headers: HeaderMap, Path(id): Path<String>) -> Response {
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

    render_html(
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

async fn share_trip_handler(headers: HeaderMap, Path(token): Path<String>) -> Response {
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

async fn join_trip_handler(headers: HeaderMap, Path(token): Path<String>) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);

    render_html(
        JoinTripTemplate {
            active_nav: "trips",
            is_authenticated,
            user_display_name,
            token,
        },
        StatusCode::OK,
    )
}

async fn blog_detail_handler(headers: HeaderMap, Path(slug): Path<String>) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);

    let row = sqlx::query(
        r#"
        SELECT p.id, p.slug, p.title, COALESCE(p.post_kind, 'story') AS post_kind,
               COALESCE(p.plain_text, '') AS plain_text, p.author_id,
               COALESCE(p.trip_id, '') AS trip_id,
               to_char(p.created_at, 'YYYY-MM-DD') AS created_at,
               COALESCE(u.display_name, 'Thành viên') AS author_name
        FROM posts p
        LEFT JOIN users u ON u.id = p.author_id
        WHERE p.slug = $1 AND p.deleted_at IS NULL
        LIMIT 1
        "#,
    )
    .bind(&slug)
    .fetch_optional(state.pool())
    .await
    .ok()
    .flatten();

    let Some(row) = row else {
        return not_found_response(is_authenticated, user_display_name);
    };

    let post_id: String = row.try_get("id").unwrap_or_default();
    let author_id: String = row.try_get("author_id").unwrap_or_default();
    let is_author = user.as_ref().is_some_and(|u| u.id == author_id);
    let like_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM post_likes WHERE post_id = $1")
        .bind(&post_id)
        .fetch_one(state.pool())
        .await
        .unwrap_or(0);

    let tags = sqlx::query(
        "SELECT t.slug, t.name FROM post_tags pt JOIN tags t ON t.id = pt.tag_id WHERE pt.post_id = $1",
    )
    .bind(&post_id)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default()
    .into_iter()
    .filter_map(|t| {
        Some(TagChip {
            slug: t.try_get("slug").ok()?,
            name: t.try_get("name").ok()?,
            post_count: 0,
        })
    })
    .collect();

    let comments = sqlx::query(
        r#"
        SELECT c.body, to_char(c.created_at, 'YYYY-MM-DD HH24:MI') AS created_at,
               COALESCE(u.display_name, 'Thành viên') AS author_name
        FROM post_comments c
        LEFT JOIN users u ON u.id = c.author_id
        WHERE c.post_id = $1 AND c.deleted_at IS NULL
        ORDER BY c.created_at ASC
        LIMIT 50
        "#,
    )
    .bind(&post_id)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default()
    .into_iter()
    .map(|c| CommentItem {
        author_name: c.try_get("author_name").unwrap_or_default(),
        body: c.try_get("body").unwrap_or_default(),
        created_at: c.try_get("created_at").unwrap_or_default(),
    })
    .collect();

    render_html(
        BlogDetailTemplate {
            active_nav: "explore",
            is_authenticated,
            user_display_name,
            post: PostDetailView {
                slug,
                title: row.try_get("title").unwrap_or_default(),
                post_kind: row.try_get("post_kind").unwrap_or_default(),
                plain_text: row.try_get("plain_text").unwrap_or_default(),
                author_name: row.try_get("author_name").unwrap_or_default(),
                created_at: row.try_get("created_at").unwrap_or_default(),
                trip_id: row.try_get("trip_id").unwrap_or_default(),
                like_count,
                is_author,
                tags,
            },
            comments,
        },
        StatusCode::OK,
    )
}

async fn blog_new_handler(headers: HeaderMap) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);

    render_html(
        BlogEditorTemplate {
            active_nav: "explore",
            is_authenticated,
            user_display_name,
            is_edit: false,
            slug: String::new(),
            title: String::new(),
            post_kind: "story".to_string(),
            status: "published".to_string(),
            body: String::new(),
        },
        StatusCode::OK,
    )
}

async fn blog_edit_handler(headers: HeaderMap, Path(slug): Path<String>) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);

    let row = sqlx::query(
        "SELECT title, COALESCE(post_kind, 'story') AS post_kind, status, COALESCE(plain_text, '') AS plain_text FROM posts WHERE slug = $1 AND deleted_at IS NULL LIMIT 1",
    )
    .bind(&slug)
    .fetch_optional(state.pool())
    .await
    .ok()
    .flatten();

    let Some(row) = row else {
        return not_found_response(is_authenticated, user_display_name);
    };

    render_html(
        BlogEditorTemplate {
            active_nav: "explore",
            is_authenticated,
            user_display_name,
            is_edit: true,
            slug,
            title: row.try_get("title").unwrap_or_default(),
            post_kind: row
                .try_get("post_kind")
                .unwrap_or_else(|_| "story".to_string()),
            status: row
                .try_get("status")
                .unwrap_or_else(|_| "published".to_string()),
            body: row.try_get("plain_text").unwrap_or_default(),
        },
        StatusCode::OK,
    )
}

async fn tag_detail_handler(headers: HeaderMap, Path(slug): Path<String>) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);

    let tag_name: String = sqlx::query_scalar("SELECT name FROM tags WHERE slug = $1 LIMIT 1")
        .bind(&slug)
        .fetch_optional(state.pool())
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| slug.clone());

    let posts = sqlx::query(
        r#"
        SELECT p.slug, p.title, COALESCE(p.excerpt, '') AS excerpt,
               COALESCE(p.post_kind, 'place_story') AS post_kind,
               COALESCE(p.purpose, '') AS purpose,
               COALESCE(u.display_name, 'Thành viên') AS author_name,
               COALESCE(rg.name, '') AS region_name,
               COALESCE(p.likes_count, 0)::bigint AS likes_count,
               COALESCE(p.comments_count, 0)::bigint AS comments_count,
               COALESCE(p.duration_days, 0) AS duration_days,
               COALESCE(
                   NULLIF(p.primary_place_id, ''),
                   (SELECT pp.place_id FROM post_places pp WHERE pp.post_id = p.id ORDER BY pp.is_primary DESC, pp.sort_order ASC LIMIT 1),
                   (SELECT s.place_id FROM stops s WHERE s.trip_id = p.trip_id AND s.place_id IS NOT NULL ORDER BY s.position ASC LIMIT 1),
                   ''
               ) AS cover_place_id
        FROM posts p
        JOIN post_tags pt ON pt.post_id = p.id
        JOIN tags t ON t.id = pt.tag_id
        LEFT JOIN users u ON u.id = p.author_id
        LEFT JOIN regions rg ON rg.id = p.region_id
        WHERE t.slug = $1 AND p.deleted_at IS NULL AND p.status = 'published' AND p.visibility = 'public'
        ORDER BY p.created_at DESC
        LIMIT 30
        "#,
    )
    .bind(&slug)
    .fetch_all(state.pool())
    .await
    .unwrap_or_default()
    .into_iter()
    .filter_map(post_card_from_row)
    .collect();

    render_html(
        TagDetailTemplate {
            active_nav: "explore",
            is_authenticated,
            user_display_name,
            tag_slug: slug,
            tag_name,
            posts,
        },
        StatusCode::OK,
    )
}

async fn me_handler(headers: HeaderMap) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);

    let (user_email, user_role, trip_count, post_count, liked_count, unread_notifications) =
        if let Some(u) = &user {
            let tc: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM trips WHERE deleted_at IS NULL AND (owner_id = $1 OR id IN (SELECT trip_id FROM trip_members WHERE user_id = $1))",
            )
            .bind(&u.id)
            .fetch_one(state.pool())
            .await
            .unwrap_or(0);
            let pc: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM posts WHERE author_id = $1 AND deleted_at IS NULL",
            )
            .bind(&u.id)
            .fetch_one(state.pool())
            .await
            .unwrap_or(0);
            let lc: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM place_likes WHERE user_id = $1")
                .bind(&u.id)
                .fetch_one(state.pool())
                .await
                .unwrap_or(0);
            let nc: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM notifications WHERE user_id = $1 AND read_at IS NULL",
            )
            .bind(&u.id)
            .fetch_one(state.pool())
            .await
            .unwrap_or(0);
            (u.email.clone(), u.role.clone(), tc, pc, lc, nc)
        } else {
            (String::new(), String::new(), 0, 0, 0, 0)
        };

    render_html(
        MeTemplate {
            active_nav: "me",
            is_authenticated,
            user_display_name,
            user_email,
            user_role,
            trip_count,
            post_count,
            liked_count,
            unread_notifications,
        },
        StatusCode::OK,
    )
}

async fn profile_handler(headers: HeaderMap) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);

    let (display_name, username, bio) = if let Some(u) = &user {
        let row = sqlx::query(
            "SELECT display_name, COALESCE(username, '') AS username, COALESCE(bio, '') AS bio FROM users WHERE id = $1 LIMIT 1",
        )
        .bind(&u.id)
        .fetch_optional(state.pool())
        .await
        .ok()
        .flatten();
        match row {
            Some(r) => (
                r.try_get("display_name")
                    .unwrap_or_else(|_| u.display_name.clone()),
                r.try_get("username").unwrap_or_default(),
                r.try_get("bio").unwrap_or_default(),
            ),
            None => (u.display_name.clone(), String::new(), String::new()),
        }
    } else {
        (String::new(), String::new(), String::new())
    };

    render_html(
        ProfileTemplate {
            active_nav: "me",
            is_authenticated,
            user_display_name,
            display_name,
            username,
            bio,
        },
        StatusCode::OK,
    )
}

async fn moderation_handler(headers: HeaderMap) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);
    let queue_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM moderation_reports WHERE status = 'pending'")
            .fetch_one(state.pool())
            .await
            .unwrap_or(0);

    render_html(
        ModerationTemplate {
            active_nav: "me",
            is_authenticated,
            user_display_name,
            queue_count,
        },
        StatusCode::OK,
    )
}

async fn login_handler(headers: HeaderMap) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);
    render_html(
        AuthLoginTemplate {
            active_nav: "me",
            is_authenticated,
            user_display_name,
        },
        StatusCode::OK,
    )
}

async fn register_handler(headers: HeaderMap) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);
    render_html(
        AuthRegisterTemplate {
            active_nav: "me",
            is_authenticated,
            user_display_name,
        },
        StatusCode::OK,
    )
}

async fn forgot_password_handler(headers: HeaderMap) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);
    render_html(
        AuthForgotTemplate {
            active_nav: "me",
            is_authenticated,
            user_display_name,
        },
        StatusCode::OK,
    )
}

async fn reset_password_handler(headers: HeaderMap, Query(q): Query<TokenQuery>) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);
    render_html(
        AuthResetTemplate {
            active_nav: "me",
            is_authenticated,
            user_display_name,
            token: q.token.unwrap_or_default(),
        },
        StatusCode::OK,
    )
}

async fn magic_link_handler(headers: HeaderMap, Query(q): Query<TokenQuery>) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);
    render_html(
        AuthMagicTemplate {
            active_nav: "me",
            is_authenticated,
            user_display_name,
            token: q.token.unwrap_or_default(),
        },
        StatusCode::OK,
    )
}

async fn verify_email_handler(headers: HeaderMap, Query(q): Query<TokenQuery>) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);
    render_html(
        AuthVerifyTemplate {
            active_nav: "me",
            is_authenticated,
            user_display_name,
            token: q.token.unwrap_or_default(),
        },
        StatusCode::OK,
    )
}

async fn settings_devices_handler(headers: HeaderMap) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);

    let sessions = if let Some(u) = &user {
        sqlx::query(
            "SELECT id, COALESCE(device_kind, 'Trình duyệt') AS device_kind, COALESCE(ip_prefix, '') AS ip_prefix, to_char(last_used_at, 'YYYY-MM-DD HH24:MI') AS last_used_at FROM sessions WHERE user_id = $1 AND expires_at > now() ORDER BY last_used_at DESC",
        )
        .bind(&u.id)
        .fetch_all(state.pool())
        .await
        .unwrap_or_default()
        .into_iter()
        .filter_map(|r| {
            let id: String = r.try_get("id").ok()?;
            Some(SessionItem {
                is_current: id == u.session_id,
                id,
                device_kind: r.try_get("device_kind").unwrap_or_default(),
                ip_prefix: r.try_get("ip_prefix").unwrap_or_default(),
                last_used_at: r.try_get("last_used_at").unwrap_or_default(),
            })
        })
        .collect()
    } else {
        vec![]
    };

    render_html(
        SettingsDevicesTemplate {
            active_nav: "me",
            is_authenticated,
            user_display_name,
            sessions,
        },
        StatusCode::OK,
    )
}

async fn settings_notifications_handler(headers: HeaderMap) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);

    let notifications = if let Some(u) = &user {
        sqlx::query(
            "SELECT COALESCE(title, 'Thông báo') AS title, COALESCE(body, '') AS body, to_char(created_at, 'YYYY-MM-DD HH24:MI') AS created_at FROM notifications WHERE user_id = $1 ORDER BY created_at DESC LIMIT 30",
        )
        .bind(&u.id)
        .fetch_all(state.pool())
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|r| NotificationItem {
            title: r.try_get("title").unwrap_or_default(),
            body: r.try_get("body").unwrap_or_default(),
            created_at: r.try_get("created_at").unwrap_or_default(),
        })
        .collect()
    } else {
        vec![]
    };

    render_html(
        SettingsNotificationsTemplate {
            active_nav: "me",
            is_authenticated,
            user_display_name,
            notifications,
        },
        StatusCode::OK,
    )
}

async fn settings_security_handler(headers: HeaderMap) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);

    let has_2fa = if let Some(u) = &user {
        sqlx::query_scalar::<_, bool>(
            "SELECT totp_secret_enc IS NOT NULL FROM users WHERE id = $1 LIMIT 1",
        )
        .bind(&u.id)
        .fetch_one(state.pool())
        .await
        .unwrap_or(false)
    } else {
        false
    };

    render_html(
        SettingsSecurityTemplate {
            active_nav: "me",
            is_authenticated,
            user_display_name,
            has_2fa,
        },
        StatusCode::OK,
    )
}

async fn about_handler(headers: HeaderMap) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);
    render_html(
        InfoPageTemplate {
            active_nav: "home",
            is_authenticated,
            user_display_name,
            badge: "Giới thiệu",
            page_title: "Về TripTracker",
            subtitle: "Nền tảng lập lịch trình du lịch Việt Nam theo triết lý local-first, zero-cost.",
            paragraphs: vec![
                "TripTracker giúp bạn tổng hợp địa điểm trên khắp 63 tỉnh thành, sắp xếp lịch trình theo từng ngày và chia sẻ nhanh cho nhóm bạn đồng hành.",
                "Mọi dữ liệu cá nhân được bảo vệ theo tiêu chuẩn Nghị định 13/2023/NĐ-CP với khả năng xuất và xóa dữ liệu chủ động.",
            ],
            cta_href: "/explore".to_string(),
            cta_label: "Bắt đầu khám phá",
        },
        StatusCode::OK,
    )
}

async fn terms_handler(headers: HeaderMap) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);
    render_html(
        InfoPageTemplate {
            active_nav: "home",
            is_authenticated,
            user_display_name,
            badge: "Pháp lý",
            page_title: "Điều khoản sử dụng",
            subtitle: "Quy định chung khi sử dụng dịch vụ TripTracker.",
            paragraphs: vec![
                "Người dùng chịu trách nhiệm về nội dung lịch trình, đánh giá địa điểm và bài viết chia sẻ công khai.",
                "Nghiêm cấm hành vi spam, phát tán thông tin sai lệch hoặc xâm phạm quyền riêng tư của thành viên khác.",
            ],
            cta_href: "/".to_string(),
            cta_label: "Về trang chủ",
        },
        StatusCode::OK,
    )
}

async fn posting_policy_handler(headers: HeaderMap) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);
    render_html(
        InfoPageTemplate {
            active_nav: "home",
            is_authenticated,
            user_display_name,
            badge: "Cộng đồng",
            page_title: "Quy tắc đăng bài &amp; Đánh giá",
            subtitle: "Giữ cộng đồng du lịch trung thực, hữu ích và tôn trọng lẫn nhau.",
            paragraphs: vec![
                "Bài viết và đánh giá địa điểm cần phản ánh trải nghiệm thực tế, rõ ràng về thời điểm và chi phí tham khảo.",
                "Nội dung vi phạm có thể bị báo cáo qua công cụ kiểm duyệt và ẩn khỏi trang công khai.",
            ],
            cta_href: "/blog/new".to_string(),
            cta_label: "Viết bài chia sẻ",
        },
        StatusCode::OK,
    )
}

async fn admin_portal_handler(headers: HeaderMap) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);
    render_html(
        InfoPageTemplate {
            active_nav: "me",
            is_authenticated,
            user_display_name,
            badge: "Quản trị",
            page_title: "Cổng quản trị TripTracker",
            subtitle: "Cổng quản trị vận hành độc lập tại cổng :3100.",
            paragraphs: vec![
                "Cổng quản trị hỗ trợ theo dõi sức khỏe hệ thống, kiểm duyệt nội dung, quản lý người dùng và thống kê hành vi ẩn danh.",
                "Chỉ tài khoản có vai trò quản trị viên mới có thể thực hiện handoff phiên đăng nhập sang cổng quản trị.",
            ],
            cta_href: state.config.admin_public_url.clone(),
            cta_label: "Mở cổng quản trị",
        },
        StatusCode::OK,
    )
}

async fn dev_mail_handler(headers: HeaderMap) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);

    let is_prod = std::env::var("NODE_ENV")
        .ok()
        .map(|v| v.trim().to_ascii_lowercase())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "production".to_string())
        == "production";
    let mail_driver = std::env::var("MAIL_DRIVER")
        .ok()
        .map(|v| v.trim().to_ascii_lowercase())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "local-outbox".to_string());
    if is_prod || mail_driver != "local-outbox" {
        return not_found_response(is_authenticated, user_display_name);
    }

    let mut emails = Vec::new();
    if let Ok(mut entries) = tokio::fs::read_dir(&state.config.outbox_dir).await {
        while let Ok(Some(entry)) = entries.next_entry().await {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            if let Ok(raw) = tokio::fs::read_to_string(&path).await
                && let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
            {
                emails.push(DevMailItem {
                    subject: val["subject"]
                        .as_str()
                        .unwrap_or("(Không tiêu đề)")
                        .to_string(),
                    to: val["to"].as_str().unwrap_or("").to_string(),
                    created_at: val["createdAt"].as_str().unwrap_or("").to_string(),
                    preview: short_text(val["text"].as_str().unwrap_or(""), 240),
                });
            }
            if emails.len() >= 25 {
                break;
            }
        }
    }

    render_html(
        DevMailTemplate {
            active_nav: "home",
            is_authenticated,
            user_display_name,
            emails,
        },
        StatusCode::OK,
    )
}

async fn manifest_handler() -> Response {
    let body = json!({
        "id": "/",
        "name": "Trip Tracker — Lên lịch trình & Theo dõi chuyến đi",
        "short_name": "TripTracker",
        "description": "Ứng dụng lập lịch trình du lịch, quản lý thư viện địa điểm, nhắc lịch khi đang đi và chia sẻ cùng nhóm bạn.",
        "start_url": "/",
        "scope": "/",
        "display": "standalone",
        "background_color": "#f8fafc",
        "theme_color": "#0369a1",
        "icons": [
            { "src": "/pwa-192x192.png", "sizes": "192x192", "type": "image/png", "purpose": "any" },
            { "src": "/pwa-512x512.png", "sizes": "512x512", "type": "image/png", "purpose": "any" },
            { "src": "/pwa-maskable-512x512.png", "sizes": "512x512", "type": "image/png", "purpose": "maskable" }
        ]
    });
    let mut res = (StatusCode::OK, Json(body)).into_response();
    apply_security_headers(res.headers_mut(), false);
    res
}

fn not_found_response(is_authenticated: bool, user_display_name: String) -> Response {
    render_html(
        NotFoundTemplate {
            active_nav: "home",
            is_authenticated,
            user_display_name,
        },
        StatusCode::NOT_FOUND,
    )
}

async fn fallback_not_found(headers: HeaderMap) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);
    not_found_response(is_authenticated, user_display_name)
}

fn resolve_public_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("PUBLIC_DIR")
        && !dir.trim().is_empty()
    {
        return PathBuf::from(dir);
    }
    for candidate in [
        PathBuf::from("public"),
        PathBuf::from("../../public"),
        PathBuf::from("apps/web/public"),
    ] {
        if candidate.exists() {
            return candidate;
        }
    }
    PathBuf::from("public")
}

const LEAFLET_JS: &[u8] = include_bytes!("../../assets/vendor/leaflet/leaflet.js");
const LEAFLET_CSS: &[u8] = include_bytes!("../../assets/vendor/leaflet/leaflet.css");
const LEAFLET_MARKER_ICON: &[u8] =
    include_bytes!("../../assets/vendor/leaflet/images/marker-icon.png");
const LEAFLET_MARKER_ICON_2X: &[u8] =
    include_bytes!("../../assets/vendor/leaflet/images/marker-icon-2x.png");
const LEAFLET_MARKER_SHADOW: &[u8] =
    include_bytes!("../../assets/vendor/leaflet/images/marker-shadow.png");
const LEAFLET_LAYERS: &[u8] = include_bytes!("../../assets/vendor/leaflet/images/layers.png");
const LEAFLET_LAYERS_2X: &[u8] = include_bytes!("../../assets/vendor/leaflet/images/layers-2x.png");
const GSAP_JS: &[u8] = include_bytes!("../../assets/vendor/gsap/gsap.min.js");
const GSAP_SCROLLTRIGGER_JS: &[u8] =
    include_bytes!("../../assets/vendor/gsap/ScrollTrigger.min.js");
const TT3D_ENGINE_JS: &[u8] = include_bytes!("../../assets/vendor/tt3d/ribbon-engine.min.js");
const TT3D_SHOWCASE_JS: &[u8] = include_bytes!("../../assets/vendor/tt3d/showcase.js");

fn static_asset_response(bytes: &'static [u8], content_type: &'static str) -> Response {
    let mut res = (StatusCode::OK, bytes).into_response();
    if let Ok(ct) = axum::http::HeaderValue::from_str(content_type) {
        res.headers_mut()
            .insert(axum::http::header::CONTENT_TYPE, ct);
    }
    res.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("public, max-age=86400"),
    );
    res
}

async fn leaflet_js_handler() -> Response {
    static_asset_response(LEAFLET_JS, "application/javascript; charset=utf-8")
}

async fn leaflet_css_handler() -> Response {
    static_asset_response(LEAFLET_CSS, "text/css; charset=utf-8")
}

async fn leaflet_image_handler(Path(file): Path<String>) -> Response {
    match file.as_str() {
        "marker-icon.png" => static_asset_response(LEAFLET_MARKER_ICON, "image/png"),
        "marker-icon-2x.png" => static_asset_response(LEAFLET_MARKER_ICON_2X, "image/png"),
        "marker-shadow.png" => static_asset_response(LEAFLET_MARKER_SHADOW, "image/png"),
        "layers.png" => static_asset_response(LEAFLET_LAYERS, "image/png"),
        "layers-2x.png" => static_asset_response(LEAFLET_LAYERS_2X, "image/png"),
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn gsap_js_handler() -> Response {
    static_asset_response(GSAP_JS, "application/javascript; charset=utf-8")
}

async fn gsap_scrolltrigger_handler() -> Response {
    static_asset_response(
        GSAP_SCROLLTRIGGER_JS,
        "application/javascript; charset=utf-8",
    )
}

async fn tt3d_engine_js_handler() -> Response {
    static_asset_response(TT3D_ENGINE_JS, "application/javascript; charset=utf-8")
}

async fn tt3d_showcase_js_handler() -> Response {
    static_asset_response(TT3D_SHOWCASE_JS, "application/javascript; charset=utf-8")
}

fn build_router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    let public_dir = resolve_public_dir();
    Router::new()
        .route("/vendor/leaflet/leaflet.js", get(leaflet_js_handler))
        .route("/vendor/leaflet/leaflet.css", get(leaflet_css_handler))
        .route("/vendor/leaflet/images/{file}", get(leaflet_image_handler))
        .route("/vendor/gsap/gsap.min.js", get(gsap_js_handler))
        .route(
            "/vendor/gsap/ScrollTrigger.min.js",
            get(gsap_scrolltrigger_handler),
        )
        .route(
            "/vendor/tt3d/ribbon-engine.min.js",
            get(tt3d_engine_js_handler),
        )
        .route("/vendor/tt3d/showcase.js", get(tt3d_showcase_js_handler))
        .route("/", get(home_handler))
        .route("/explore", get(explore_handler))
        .route("/library", get(library_handler))
        .route("/library/{id}", get(place_detail_handler))
        .route("/places/{id}", get(place_detail_handler))
        .route("/library/{id}/review", get(place_review_handler))
        .route("/trips", get(trips_handler))
        .route("/trips/public", get(trips_public_handler))
        .route("/trips/public/{id}", get(trip_public_detail_handler))
        .route("/trips/compare", get(trips_compare_handler))
        .route("/trips/{id}", get(trip_detail_handler))
        .route("/trips/{id}/edit", get(trip_edit_handler))
        .route("/s/{shareToken}", get(share_trip_handler))
        .route("/join/{token}", get(join_trip_handler))
        .route("/b/{slug}", get(blog_detail_handler))
        .route("/blog/new", get(blog_new_handler))
        .route("/blog/{slug}/edit", get(blog_edit_handler))
        .route("/tags/{slug}", get(tag_detail_handler))
        .route("/me", get(me_handler))
        .route("/profile", get(profile_handler))
        .route("/moderation", get(moderation_handler))
        .route("/login", get(login_handler))
        .route("/register", get(register_handler))
        .route("/forgot-password", get(forgot_password_handler))
        .route("/reset-password", get(reset_password_handler))
        .route("/magic-link", get(magic_link_handler))
        .route("/verify-email", get(verify_email_handler))
        .route("/settings/devices", get(settings_devices_handler))
        .route(
            "/settings/notifications",
            get(settings_notifications_handler),
        )
        .route("/settings/security", get(settings_security_handler))
        .route("/about", get(about_handler))
        .route("/terms", get(terms_handler))
        .route("/posting-policy", get(posting_policy_handler))
        .route("/admin-portal", get(admin_portal_handler))
        .route("/dev/mail", get(dev_mail_handler))
        .route("/manifest.webmanifest", get(manifest_handler))
        .nest_service(
            "/seed-images",
            ServeDir::new(public_dir.join("seed-images")),
        )
        .nest_service("/images", ServeDir::new(public_dir.join("images")))
        .route_service("/icon.svg", ServeFile::new(public_dir.join("icon.svg")))
        .route_service(
            "/apple-touch-icon.png",
            ServeFile::new(public_dir.join("apple-touch-icon.png")),
        )
        .route_service(
            "/pwa-192x192.png",
            ServeFile::new(public_dir.join("pwa-192x192.png")),
        )
        .route_service(
            "/pwa-512x512.png",
            ServeFile::new(public_dir.join("pwa-512x512.png")),
        )
        .route_service(
            "/pwa-maskable-512x512.png",
            ServeFile::new(public_dir.join("pwa-maskable-512x512.png")),
        )
        .route_service("/sw.js", ServeFile::new(public_dir.join("sw.js")))
        .fallback(fallback_not_found)
}

pub fn ssr_router() -> Router {
    build_router()
}

#[allow(dead_code)]
pub async fn handle_ui(req: Request) -> Response {
    let path = req.uri().path().to_string();
    let query_str = req.uri().query().unwrap_or("");
    let headers = req.headers().clone();

    let parse_search = || -> SearchQuery {
        let mut out = SearchQuery::default();
        for (k, v) in url::form_urlencoded::parse(query_str.as_bytes()) {
            match k.as_ref() {
                "q" => out.q = Some(v.into_owned()),
                "region" => out.region = Some(v.into_owned()),
                "category" => out.category = Some(v.into_owned()),
                "tag" => out.tag = Some(v.into_owned()),
                "hot" => out.hot = Some(v.into_owned()),
                "tab" => out.tab = Some(v.into_owned()),
                "kind" => out.kind = Some(v.into_owned()),
                "sort" => out.sort = Some(v.into_owned()),
                "purpose" => out.purpose = Some(v.into_owned()),
                "page" => out.page = v.parse::<i64>().ok(),
                _ => {}
            }
        }
        out
    };
    let parse_token = || -> TokenQuery {
        let mut out = TokenQuery::default();
        for (k, v) in url::form_urlencoded::parse(query_str.as_bytes()) {
            if k == "token" {
                out.token = Some(v.into_owned());
            }
        }
        out
    };
    let parse_compare = || -> CompareQuery {
        let mut out = CompareQuery::default();
        for (k, v) in url::form_urlencoded::parse(query_str.as_bytes()) {
            match k.as_ref() {
                "a" => out.a = Some(v.into_owned()),
                "b" => out.b = Some(v.into_owned()),
                _ => {}
            }
        }
        out
    };

    match path.as_str() {
        "/" => home_handler(headers).await,
        "/explore" => explore_handler(headers, Query(parse_search())).await,
        "/library" => library_handler(headers, Query(parse_search())).await,
        "/trips" => trips_handler(headers).await,
        "/trips/public" => trips_public_handler(headers, Query(parse_search())).await,
        "/trips/compare" => trips_compare_handler(headers, Query(parse_compare())).await,
        "/blog/new" => blog_new_handler(headers).await,
        "/me" => me_handler(headers).await,
        "/profile" => profile_handler(headers).await,
        "/moderation" => moderation_handler(headers).await,
        "/login" => login_handler(headers).await,
        "/register" => register_handler(headers).await,
        "/forgot-password" => forgot_password_handler(headers).await,
        "/reset-password" => reset_password_handler(headers, Query(parse_token())).await,
        "/magic-link" => magic_link_handler(headers, Query(parse_token())).await,
        "/verify-email" => verify_email_handler(headers, Query(parse_token())).await,
        "/settings/devices" => settings_devices_handler(headers).await,
        "/settings/notifications" => settings_notifications_handler(headers).await,
        "/settings/security" => settings_security_handler(headers).await,
        "/about" => about_handler(headers).await,
        "/terms" => terms_handler(headers).await,
        "/posting-policy" => posting_policy_handler(headers).await,
        "/admin-portal" => admin_portal_handler(headers).await,
        "/dev/mail" => dev_mail_handler(headers).await,
        "/manifest.webmanifest" => manifest_handler().await,
        _ => {
            let segs: Vec<&str> = path.trim_matches('/').split('/').collect();
            match segs.as_slice() {
                ["library", id] => place_detail_handler(headers, Path((*id).to_string())).await,
                ["library", id, "review"] => {
                    place_review_handler(headers, Path((*id).to_string())).await
                }
                ["trips", "public", id] => {
                    trip_public_detail_handler(headers, Path((*id).to_string())).await
                }
                ["trips", id] => trip_detail_handler(headers, Path((*id).to_string())).await,
                ["trips", id, "edit"] => trip_edit_handler(headers, Path((*id).to_string())).await,
                ["s", tok] => share_trip_handler(headers, Path((*tok).to_string())).await,
                ["join", tok] => join_trip_handler(headers, Path((*tok).to_string())).await,
                ["b", slug] => blog_detail_handler(headers, Path((*slug).to_string())).await,
                ["blog", slug, "edit"] => {
                    blog_edit_handler(headers, Path((*slug).to_string())).await
                }
                ["tags", slug] => tag_detail_handler(headers, Path((*slug).to_string())).await,
                _ => fallback_not_found(headers).await,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DaySection, StopItem, TT3D_ENGINE_JS, TT3D_SHOWCASE_JS, TripCard, build_trip_editor_json,
        category_label, format_vnd, transport_mode_label, trip_member_role_meta, trip_status_label,
        trip_visibility_label,
    };

    #[test]
    fn test_transport_mode_label() {
        assert_eq!(transport_mode_label(""), "");
        assert_eq!(transport_mode_label("walk"), "Đi bộ");
        assert_eq!(transport_mode_label("bike"), "Xe máy / Xe đạp");
        assert_eq!(transport_mode_label("MOTORBIKE"), "Xe máy");
        assert_eq!(transport_mode_label("taxi"), "Ô tô / Taxi");
        assert_eq!(transport_mode_label("bus"), "Xe khách / Bus");
        assert_eq!(transport_mode_label("train"), "Tàu hỏa");
        assert_eq!(transport_mode_label("flight"), "Máy bay");
        assert_eq!(transport_mode_label("cano"), "Tàu / Cano");
        assert_eq!(transport_mode_label("bicycle"), "Xe đạp");
        assert_eq!(transport_mode_label("cable-car"), "cable-car");
    }

    #[test]
    fn test_trip_status_and_visibility_labels() {
        assert_eq!(trip_status_label("planning"), "Đang lên kế hoạch");
        assert_eq!(trip_status_label("ongoing"), "Đang đi");
        assert_eq!(trip_status_label("done"), "Đã hoàn thành");
        assert_eq!(trip_status_label("completed"), "Đã hoàn thành");

        assert_eq!(trip_visibility_label("public"), "Công khai");
        assert_eq!(trip_visibility_label("link"), "Có liên kết");
        assert_eq!(trip_visibility_label("unlisted"), "Có liên kết");
        assert_eq!(trip_visibility_label("members"), "Chỉ thành viên");
        assert_eq!(trip_visibility_label("private"), "Riêng tư");
    }

    #[test]
    fn test_build_trip_editor_json_escapes_script_close() {
        let trip = TripCard {
            id: "trip-1".to_string(),
            name: "Đà Lạt </script><script>alert(1)</script>".to_string(),
            departure: "TP.HCM".to_string(),
            start_date: "2026-12-20".to_string(),
            status: "done".to_string(),
            status_label: trip_status_label("done"),
            visibility: "link".to_string(),
            visibility_label: trip_visibility_label("link"),
            owner_name: "Minh".to_string(),
            day_count: 1,
            stop_count: 1,
            budget: 3_500_000,
            budget_formatted: format_vnd(3_500_000),
            cover_url: String::new(),
        };
        let stop = StopItem {
            id: "stop-1".to_string(),
            version: 2,
            order: 1,
            name: "Đồi chè Cầu Đất".to_string(),
            place_id: "sys-place-dl-cau-dat".to_string(),
            thumb_url: String::new(),
            hero_url: String::new(),
            category: "check-in".to_string(),
            category_label: category_label("check-in"),
            start_time: "06:30".to_string(),
            duration_min: 90,
            duration_text: "1g 30p".to_string(),
            note: "Mang áo ấm </script>".to_string(),
            cost: 120_000,
            cost_formatted: format_vnd(120_000),
            status: "todo".to_string(),
            status_label: "Dự kiến".to_string(),
            transport_mode: "bike".to_string(),
            transport_label: transport_mode_label("bike"),
            photo_tips: "Chụp bình minh".to_string(),
            trend_idea: "Timelapse mây".to_string(),
            reference_url: String::new(),
            personal_review: String::new(),
            personal_rating: 0,
            origin_name: String::new(),
            origin_map_url: String::new(),
            destination_name: String::new(),
            map_url: "https://maps.google.com/?q=11.8,108.5".to_string(),
            google_maps_url: "https://maps.google.com/?q=11.8,108.5".to_string(),
            place_area: "Đà Lạt".to_string(),
            place_description: String::new(),
            place_note: String::new(),
            place_price_range: String::new(),
            place_best_time: String::new(),
            has_geo: true,
            lat: Some(11.8),
            lng: Some(108.5),
        };
        let day = DaySection {
            id: "day-1".to_string(),
            day_index: 0,
            color: "#0369a1".to_string(),
            label: "Ngày 1".to_string(),
            title: "Săn mây".to_string(),
            date: "2026-12-20".to_string(),
            stop_count: 1,
            total_cost: 120_000,
            total_cost_formatted: format_vnd(120_000),
            total_duration_text: "1g 30p".to_string(),
            stops: vec![stop],
        };

        let raw = build_trip_editor_json(&trip, &[day], true, true, true);
        assert!(!raw.contains("</script>"));
        assert!(raw.contains("<\\/script>"));

        let parsed: serde_json::Value =
            serde_json::from_str(&raw).expect("escaped editor json must remain valid JSON");
        assert_eq!(parsed["trip"]["id"], "trip-1");
        assert_eq!(parsed["trip"]["hideCostsInShare"], true);
        assert_eq!(parsed["canEdit"], true);
        assert_eq!(parsed["canManage"], true);
        assert_eq!(parsed["days"][0]["id"], "day-1");
        assert_eq!(parsed["days"][0]["date"], "2026-12-20");
        assert_eq!(parsed["days"][0]["stops"][0]["category"], "check-in");
        assert_eq!(parsed["days"][0]["stops"][0]["transportMode"], "bike");
        assert_eq!(
            parsed["days"][0]["stops"][0]["transportLabel"],
            "Xe máy / Xe đạp"
        );
    }

    #[test]
    fn test_format_vnd() {
        assert_eq!(format_vnd(0), "Miễn phí");
        assert_eq!(format_vnd(-500), "Miễn phí");
        assert_eq!(format_vnd(150000), "150.000 ₫");
        assert_eq!(format_vnd(2500000), "2.500.000 ₫");
    }

    #[test]
    fn test_trip_member_role_meta() {
        let (owner_lbl, _, owner_badges) = trip_member_role_meta("owner");
        assert_eq!(owner_lbl, "Chủ chuyến đi");
        assert_eq!(owner_badges.len(), 3);

        let (editor_lbl, _, editor_badges) = trip_member_role_meta("editor");
        assert_eq!(editor_lbl, "Chỉnh sửa (Edit)");
        assert!(editor_badges.contains(&"Chỉnh sửa lịch trình"));

        let (viewer_lbl, _, viewer_badges) = trip_member_role_meta("viewer");
        assert_eq!(viewer_lbl, "Chỉ xem (View)");
        assert!(viewer_badges.contains(&"Xem lịch trình & bản đồ"));
    }

    #[test]
    fn test_tt3d_vendor_assets_embedded() {
        assert!(!TT3D_ENGINE_JS.is_empty());
        assert!(!TT3D_SHOWCASE_JS.is_empty());
        let engine = std::str::from_utf8(TT3D_ENGINE_JS).expect("engine utf8");
        let showcase = std::str::from_utf8(TT3D_SHOWCASE_JS).expect("showcase utf8");
        assert!(engine.contains("createWebglRibbonRenderer"));
        assert!(showcase.contains("TTShowcase"));
    }
}
