use askama::Template;
use axum::extract::Path;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use sqlx::Row;

use crate::http::authenticate_request;
use crate::state::{AppState, get_state};

use super::catalog::{ExplorePostsQuery, TagChip, load_explore_posts};
use super::format::{place_thumb_url, post_kind_label, trip_purpose_label};
use super::{auth_ctx, not_found_response, render_html, render_private_html};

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

#[derive(Template)]
#[template(path = "web/blog_detail.html")]
pub(crate) struct BlogDetailTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
    post: PostDetailView,
    comments: Vec<CommentItem>,
}

#[derive(Template)]
#[template(path = "web/blog_editor.html")]
pub(crate) struct BlogEditorTemplate {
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
pub(crate) struct TagDetailTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
    tag_slug: String,
    tag_name: String,
    posts: Vec<PostCard>,
}

#[derive(Template)]
#[template(path = "web/moderation.html")]
pub(crate) struct ModerationTemplate {
    active_nav: &'static str,
    is_authenticated: bool,
    user_display_name: String,
    queue_count: i64,
}

pub(crate) fn post_card_from_row(r: sqlx::postgres::PgRow) -> Option<PostCard> {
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

pub(crate) async fn load_recent_posts(state: &AppState, q: &str, limit: i64) -> Vec<PostCard> {
    load_explore_posts(
        state,
        ExplorePostsQuery {
            q,
            kind: "",
            sort: "newest",
            region: "",
            purpose: "",
            tag: "",
            limit,
        },
    )
    .await
}


pub(crate) async fn blog_detail_handler(headers: HeaderMap, Path(slug): Path<String>) -> Response {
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

pub(crate) async fn blog_new_handler(headers: HeaderMap) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);

    render_private_html(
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

pub(crate) async fn blog_edit_handler(headers: HeaderMap, Path(slug): Path<String>) -> Response {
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

    render_private_html(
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

pub(crate) async fn tag_detail_handler(headers: HeaderMap, Path(slug): Path<String>) -> Response {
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

pub(crate) async fn moderation_handler(headers: HeaderMap) -> Response {
    let state = get_state().await;
    let user = authenticate_request(&state, &headers).await;
    let (is_authenticated, user_display_name) = auth_ctx(&user);
    let queue_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM moderation_reports WHERE status = 'pending'")
            .fetch_one(state.pool())
            .await
            .unwrap_or(0);

    render_private_html(
        ModerationTemplate {
            active_nav: "me",
            is_authenticated,
            user_display_name,
            queue_count,
        },
        StatusCode::OK,
    )
}
