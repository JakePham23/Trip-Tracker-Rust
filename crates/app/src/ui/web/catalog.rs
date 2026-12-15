use askama::Template;
use axum::extract::{Path, Query};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::json;
use sqlx::Row;

use crate::http::authenticate_request;
use crate::state::{AppState, get_state};

use super::community::{PostCard, load_recent_posts, post_card_from_row};
use super::format::{
    category_label, extract_json_strings, fact_key_label, format_vnd, place_image_url,
    place_thumb_url, render_safe_markdown, safe_json_script, short_text, source_kind_label,
    trip_status_label, trip_visibility_label,
};
use super::trips::{TripCard, load_public_trips};
use super::{SearchQuery, auth_ctx, not_found_response, render_html};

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

#[derive(Template)]
#[template(path = "web/home.html")]
pub(crate) struct HomeTemplate {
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
pub(crate) struct ExploreTemplate {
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
pub(crate) struct LibraryTemplate {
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
pub(crate) struct PlaceDetailTemplate {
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
pub(crate) struct PlaceReviewTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
    place_id: String,
    place_name: String,
}

pub(crate) async fn load_regions(state: &AppState) -> Vec<RegionOption> {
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

pub(crate) fn map_place_card_row(r: &sqlx::postgres::PgRow) -> Option<PlaceCard> {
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

pub(crate) async fn load_places(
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

pub(crate) fn build_places_map_json(title: &str, places: &[PlaceCard]) -> (bool, String) {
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

pub(crate) struct ExplorePostsQuery<'a> {
    pub q: &'a str,
    pub kind: &'a str,
    pub sort: &'a str,
    pub region: &'a str,
    pub purpose: &'a str,
    pub tag: &'a str,
    pub limit: i64,
}

pub(crate) async fn load_explore_posts(
    state: &AppState,
    filter: ExplorePostsQuery<'_>,
) -> Vec<PostCard> {
    let pattern = if filter.q.trim().is_empty() {
        None
    } else {
        Some(format!("%{}%", filter.q.trim()))
    };
    let kind_opt = match filter.kind.trim() {
        "trip_share" | "place_story" => Some(filter.kind.trim().to_string()),
        _ => None,
    };
    let region_opt = if filter.region.trim().is_empty() {
        None
    } else {
        Some(filter.region.trim().to_string())
    };
    let purpose_opt = if filter.purpose.trim().is_empty() {
        None
    } else {
        Some(filter.purpose.trim().to_string())
    };
    let tag_opt = if filter.tag.trim().is_empty() {
        None
    } else {
        Some(filter.tag.trim().to_string())
    };
    let order_clause = if filter.sort == "hot" {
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
        .bind(filter.limit)
        .fetch_all(state.pool())
        .await
        .unwrap_or_default()
        .into_iter()
        .filter_map(post_card_from_row)
        .collect()
}

pub(crate) async fn home_handler(headers: HeaderMap) -> Response {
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

pub(crate) async fn explore_handler(headers: HeaderMap, Query(q): Query<SearchQuery>) -> Response {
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
        ExplorePostsQuery {
            q: &query,
            kind: &selected_kind,
            sort: &selected_sort,
            region: &selected_region,
            purpose: &selected_purpose,
            tag: &selected_tag,
            limit: 18,
        },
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

pub(crate) async fn library_handler(headers: HeaderMap, Query(q): Query<SearchQuery>) -> Response {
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

pub(crate) async fn place_detail_handler(headers: HeaderMap, Path(id): Path<String>) -> Response {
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

pub(crate) async fn place_review_handler(headers: HeaderMap, Path(id): Path<String>) -> Response {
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
