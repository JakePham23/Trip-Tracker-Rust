use axum::Json;
use axum::extract::{Path, Query};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::Response;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::Row;
use uuid::Uuid;

use crate::admin::analytics::{AnalyticsQuery, query_analytics_overview};
use crate::admin::auth::{append_admin_audit_log, require_admin_bff_access};
use crate::admin::feedback::query_feedback_metrics;
use crate::http::{api_error, api_json};
use crate::state::get_state;

fn next_moderation_status(current: &str, action: &str) -> Option<&'static str> {
    match (current, action) {
        ("pending_review", "approve") => Some("approved"),
        ("pending_review", "approve_and_publish") => Some("published"),
        ("pending_review", "reject") => Some("rejected"),
        ("approved", "publish") => Some("published"),
        ("approved", "reject") => Some("rejected"),
        ("published", "unpublish") => Some("archived"),
        _ => None,
    }
}

fn compute_line_diff(published: Option<&str>, draft: &str) -> (Vec<Value>, Value) {
    let old_lines: Vec<&str> = published.map(|s| s.lines().collect()).unwrap_or_default();
    let new_lines: Vec<&str> = draft.lines().collect();
    let mut lines = Vec::new();
    let mut added = 0_i64;
    let mut removed = 0_i64;
    let mut unchanged = 0_i64;

    if published.is_none() {
        for (i, line) in new_lines.iter().enumerate() {
            added += 1;
            lines.push(json!({
                "type": "added",
                "lineNumber": i + 1,
                "text": line,
            }));
        }
    } else {
        let max_len = old_lines.len().max(new_lines.len());
        for i in 0..max_len {
            match (old_lines.get(i), new_lines.get(i)) {
                (Some(o), Some(n)) if o == n => {
                    unchanged += 1;
                    lines.push(json!({
                        "type": "unchanged",
                        "lineNumber": i + 1,
                        "text": n,
                    }));
                }
                (Some(o), Some(n)) => {
                    removed += 1;
                    added += 1;
                    lines.push(json!({
                        "type": "removed",
                        "lineNumber": i + 1,
                        "text": o,
                    }));
                    lines.push(json!({
                        "type": "added",
                        "lineNumber": i + 1,
                        "text": n,
                    }));
                }
                (Some(o), None) => {
                    removed += 1;
                    lines.push(json!({
                        "type": "removed",
                        "lineNumber": i + 1,
                        "text": o,
                    }));
                }
                (None, Some(n)) => {
                    added += 1;
                    lines.push(json!({
                        "type": "added",
                        "lineNumber": i + 1,
                        "text": n,
                    }));
                }
                (None, None) => {}
            }
        }
    }

    (
        lines,
        json!({
            "added": added,
            "removed": removed,
            "unchanged": unchanged,
        }),
    )
}

/// `GET /api/overview`
pub async fn get_overview(headers: HeaderMap) -> Response {
    let state = get_state().await;
    if let Err(resp) = require_admin_bff_access(&state, &headers, &Method::GET, false, false).await
    {
        return resp;
    }

    let pool = state.pool();
    let (pending_posts, pending_places, open_reports, total_users, audit_row) = tokio::join!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*)::bigint FROM posts WHERE status = 'pending_review' AND deleted_at IS NULL",
        )
        .fetch_one(pool),
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*)::bigint FROM place_content WHERE status = 'pending_review'",
        )
        .fetch_one(pool),
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*)::bigint FROM ugc_reports WHERE status = 'open'",
        )
        .fetch_one(pool),
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*)::bigint FROM users WHERE deleted_at IS NULL",
        )
        .fetch_one(pool),
        sqlx::query(
            r#"
            SELECT
                count(*)::bigint AS total_24h,
                count(*) FILTER (WHERE outcome = 'denied')::bigint AS denied_24h
            FROM audit_log
            WHERE created_at >= now() - interval '24 hours'
            "#,
        )
        .fetch_one(pool),
    );

    let (recent_audit, denied_24h) = match audit_row {
        Ok(r) => (
            r.try_get::<i64, _>("total_24h").unwrap_or(0),
            r.try_get::<i64, _>("denied_24h").unwrap_or(0),
        ),
        Err(_) => (0, 0),
    };

    let health = json!({
        "status": "ok",
        "driver": "postgres",
        "timestamp": Utc::now().to_rfc3339(),
        "counts": {
            "pendingPosts": pending_posts.unwrap_or(0),
            "pendingPlaceContents": pending_places.unwrap_or(0),
            "openReports": open_reports.unwrap_or(0),
            "totalUsers": total_users.unwrap_or(0),
            "recentAuditLogs": recent_audit,
            "deniedAuditLogs24h": denied_24h,
        }
    });

    let q7 = AnalyticsQuery::default_7d();
    let analytics7d = match query_analytics_overview(pool, &q7).await {
        Ok(v) => v,
        Err(_) => {
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "Đã xảy ra lỗi hệ thống, vui lòng thử lại sau.",
            );
        }
    };
    let feedback7d = query_feedback_metrics(pool, 7).await.ok();

    api_json(
        StatusCode::OK,
        json!({
            "data": {
                "health": health,
                "analytics7d": analytics7d,
                "feedback7d": feedback7d,
            }
        }),
    )
}

/// `GET /api/moderation`
pub async fn get_moderation_queue(headers: HeaderMap) -> Response {
    let state = get_state().await;
    if let Err(resp) = require_admin_bff_access(&state, &headers, &Method::GET, false, false).await
    {
        return resp;
    }

    let pool = state.pool();
    let (posts_res, place_res, report_res, velocity_res) = tokio::join!(
        sqlx::query(
            r#"
            SELECT p.id, p.slug, p.title, p.post_kind, p.purpose, p.is_flagged_high_priority,
                   p.status, p.version, p.author_id, u.display_name AS author_name,
                   rv.display_name AS reviewer_name, p.reviewed_at,
                   p.review_note, p.region_id, rg.name AS region_name,
                   p.created_at, p.updated_at
            FROM posts p
            LEFT JOIN users u ON u.id = p.author_id
            LEFT JOIN users rv ON rv.id = p.reviewed_by
            LEFT JOIN regions rg ON rg.id = p.region_id
            WHERE p.deleted_at IS NULL AND p.status IN ('pending_review', 'approved')
            ORDER BY p.updated_at DESC
            LIMIT 100
            "#,
        )
        .fetch_all(pool),
        sqlx::query(
            r#"
            SELECT pc.place_id, pl.name AS place_name, pc.status, pc.version,
                   pc.author_id, u.display_name AS author_name,
                   rv.display_name AS reviewer_name, pc.reviewed_at,
                   pc.review_note, pc.run_id, pl.area, pl.category,
                   pl.region_id, rg.name AS region_name,
                   (pc.published_body_mdx IS NOT NULL) AS has_published,
                   pc.created_at, pc.updated_at
            FROM place_content pc
            LEFT JOIN places pl ON pl.id = pc.place_id
            LEFT JOIN regions rg ON rg.id = pl.region_id
            LEFT JOIN users u ON u.id = pc.author_id
            LEFT JOIN users rv ON rv.id = pc.reviewed_by
            WHERE pc.status IN ('pending_review', 'approved')
            ORDER BY pc.updated_at DESC
            LIMIT 100
            "#,
        )
        .fetch_all(pool),
        sqlx::query(
            r#"
            SELECT r.id, r.target_type, r.target_id, r.reason, r.details, r.status,
                   r.reporter_id, u.display_name AS reporter_name,
                   rv.display_name AS reviewer_name, r.reviewed_at,
                   r.resolution_note, r.created_at
            FROM ugc_reports r
            LEFT JOIN users u ON u.id = r.reporter_id
            LEFT JOIN users rv ON rv.id = r.reviewed_by
            WHERE r.status = 'open'
            ORDER BY r.created_at DESC
            LIMIT 100
            "#,
        )
        .fetch_all(pool),
        sqlx::query(
            r#"
            SELECT
                to_char(date_trunc('day', created_at), 'YYYY-MM-DD') AS day,
                count(*) FILTER (WHERE action LIKE 'moderation.%.approve%' OR action LIKE 'moderation.%.publish')::bigint AS approved,
                count(*) FILTER (WHERE action LIKE 'moderation.%.reject' OR action LIKE 'moderation.%.dismiss')::bigint AS rejected,
                count(*) FILTER (WHERE action LIKE 'moderation.report.resolve')::bigint AS resolved
            FROM audit_log
            WHERE created_at >= now() - interval '14 days'
              AND action LIKE 'moderation.%'
              AND outcome = 'allowed'
            GROUP BY 1
            ORDER BY 1 ASC
            "#,
        )
        .fetch_all(pool),
    );

    let (Ok(post_rows), Ok(place_rows), Ok(report_rows), Ok(vel_rows)) =
        (posts_res, place_res, report_res, velocity_res)
    else {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Đã xảy ra lỗi hệ thống, vui lòng thử lại sau.",
        );
    };

    let now = Utc::now();
    let mut oldest_wait_hours: f64 = 0.0;
    let mut b_posts = [0_i64; 4];
    let mut b_places = [0_i64; 4];
    let mut b_reports = [0_i64; 4];

    let mut classify = |ts: DateTime<Utc>, arr: &mut [i64; 4]| {
        let hours = ((now - ts).num_seconds().max(0) as f64) / 3600.0;
        if hours > oldest_wait_hours {
            oldest_wait_hours = hours;
        }
        let idx = if hours < 6.0 {
            0
        } else if hours < 24.0 {
            1
        } else if hours < 72.0 {
            2
        } else {
            3
        };
        arr[idx] += 1;
    };

    let posts: Vec<Value> = post_rows
        .into_iter()
        .map(|r| {
            let created_at: DateTime<Utc> = r.try_get("created_at").unwrap_or(now);
            let updated_at: DateTime<Utc> = r.try_get("updated_at").unwrap_or(now);
            let reviewed_at: Option<DateTime<Utc>> = r.try_get("reviewed_at").ok().flatten();
            classify(created_at, &mut b_posts);
            json!({
                "id": r.try_get::<String, _>("id").unwrap_or_default(),
                "slug": r.try_get::<String, _>("slug").unwrap_or_default(),
                "title": r.try_get::<String, _>("title").unwrap_or_default(),
                "postKind": r.try_get::<Option<String>, _>("post_kind").ok().flatten(),
                "purpose": r.try_get::<Option<String>, _>("purpose").ok().flatten(),
                "isFlaggedHighPriority": r.try_get::<Option<bool>, _>("is_flagged_high_priority").ok().flatten().unwrap_or(false),
                "status": r.try_get::<String, _>("status").unwrap_or_default(),
                "version": r.try_get::<i32, _>("version").unwrap_or(1),
                "authorId": r.try_get::<String, _>("author_id").unwrap_or_default(),
                "authorName": r.try_get::<Option<String>, _>("author_name").ok().flatten().unwrap_or_else(|| "Ẩn danh".to_string()),
                "reviewerName": r.try_get::<Option<String>, _>("reviewer_name").ok().flatten(),
                "reviewedAt": reviewed_at.map(|d| d.to_rfc3339()),
                "reviewNote": r.try_get::<Option<String>, _>("review_note").ok().flatten(),
                "regionId": r.try_get::<Option<String>, _>("region_id").ok().flatten(),
                "regionName": r.try_get::<Option<String>, _>("region_name").ok().flatten(),
                "createdAt": created_at.to_rfc3339(),
                "updatedAt": updated_at.to_rfc3339(),
            })
        })
        .collect();

    let place_contents: Vec<Value> = place_rows
        .into_iter()
        .map(|r| {
            let created_at: DateTime<Utc> = r.try_get("created_at").unwrap_or(now);
            let updated_at: DateTime<Utc> = r.try_get("updated_at").unwrap_or(now);
            let reviewed_at: Option<DateTime<Utc>> = r.try_get("reviewed_at").ok().flatten();
            let place_id: String = r.try_get("place_id").unwrap_or_default();
            let place_name: Option<String> = r.try_get("place_name").ok().flatten();
            let run_id: Option<String> = r.try_get("run_id").ok().flatten();
            let author_name: Option<String> = r.try_get("author_name").ok().flatten();
            let has_pub: bool = r.try_get("has_published").unwrap_or(false);
            classify(created_at, &mut b_places);
            json!({
                "placeId": place_id,
                "placeName": place_name.unwrap_or(place_id),
                "status": r.try_get::<String, _>("status").unwrap_or_default(),
                "version": r.try_get::<i32, _>("version").unwrap_or(1),
                "authorId": r.try_get::<Option<String>, _>("author_id").ok().flatten(),
                "authorName": author_name.unwrap_or_else(|| if run_id.is_some() { "Hệ thống AI/Seed".to_string() } else { "Ẩn danh".to_string() }),
                "reviewerName": r.try_get::<Option<String>, _>("reviewer_name").ok().flatten(),
                "reviewedAt": reviewed_at.map(|d| d.to_rfc3339()),
                "reviewNote": r.try_get::<Option<String>, _>("review_note").ok().flatten(),
                "runId": run_id,
                "area": r.try_get::<Option<String>, _>("area").ok().flatten(),
                "category": r.try_get::<Option<String>, _>("category").ok().flatten(),
                "regionId": r.try_get::<Option<String>, _>("region_id").ok().flatten(),
                "regionName": r.try_get::<Option<String>, _>("region_name").ok().flatten(),
                "isInitialPublish": !has_pub,
                "createdAt": created_at.to_rfc3339(),
                "updatedAt": updated_at.to_rfc3339(),
            })
        })
        .collect();

    let reports: Vec<Value> = report_rows
        .into_iter()
        .map(|r| {
            let created_at: DateTime<Utc> = r.try_get("created_at").unwrap_or(now);
            let reviewed_at: Option<DateTime<Utc>> = r.try_get("reviewed_at").ok().flatten();
            classify(created_at, &mut b_reports);
            json!({
                "id": r.try_get::<String, _>("id").unwrap_or_default(),
                "targetType": r.try_get::<String, _>("target_type").unwrap_or_default(),
                "targetId": r.try_get::<String, _>("target_id").unwrap_or_default(),
                "reason": r.try_get::<String, _>("reason").unwrap_or_default(),
                "details": r.try_get::<Option<String>, _>("details").ok().flatten(),
                "status": r.try_get::<String, _>("status").unwrap_or_default(),
                "reporterId": r.try_get::<String, _>("reporter_id").unwrap_or_default(),
                "reporterName": r.try_get::<Option<String>, _>("reporter_name").ok().flatten().unwrap_or_else(|| "Ẩn danh".to_string()),
                "reviewerName": r.try_get::<Option<String>, _>("reviewer_name").ok().flatten(),
                "reviewedAt": reviewed_at.map(|d| d.to_rfc3339()),
                "resolutionNote": r.try_get::<Option<String>, _>("resolution_note").ok().flatten(),
                "createdAt": created_at.to_rfc3339(),
            })
        })
        .collect();

    let daily_velocity: Vec<Value> = vel_rows
        .into_iter()
        .map(|r| {
            json!({
                "date": r.try_get::<String, _>("day").unwrap_or_default(),
                "approved": r.try_get::<i64, _>("approved").unwrap_or(0),
                "rejected": r.try_get::<i64, _>("rejected").unwrap_or(0),
                "resolved": r.try_get::<i64, _>("resolved").unwrap_or(0),
            })
        })
        .collect();

    let age_buckets = vec![
        json!({ "key": "under_6h", "label": "< 6 giờ", "posts": b_posts[0], "placeContents": b_places[0], "reports": b_reports[0] }),
        json!({ "key": "6h_24h", "label": "6–24 giờ", "posts": b_posts[1], "placeContents": b_places[1], "reports": b_reports[1] }),
        json!({ "key": "24h_72h", "label": "24–72 giờ", "posts": b_posts[2], "placeContents": b_places[2], "reports": b_reports[2] }),
        json!({ "key": "over_72h", "label": "> 72 giờ", "posts": b_posts[3], "placeContents": b_places[3], "reports": b_reports[3] }),
    ];

    api_json(
        StatusCode::OK,
        json!({
            "data": {
                "posts": posts,
                "placeContents": place_contents,
                "reports": reports,
                "stats": {
                    "oldestWaitHours": (oldest_wait_hours * 10.0).round() / 10.0,
                    "ageBuckets": age_buckets,
                    "dailyVelocity": daily_velocity,
                }
            }
        }),
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModerationActionBody {
    pub target_type: String,
    pub target_id: String,
    pub action: String,
    pub note: Option<String>,
}

/// `POST /api/moderation`
pub async fn post_moderation_action(
    headers: HeaderMap,
    Json(body): Json<ModerationActionBody>,
) -> Response {
    let state = get_state().await;
    let actor = match require_admin_bff_access(&state, &headers, &Method::POST, false, true).await {
        Ok(a) => a,
        Err(resp) => return resp,
    };

    let target_id = body.target_id.trim();
    if target_id.is_empty() {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Mã đối tượng kiểm duyệt không được để trống.",
        );
    }

    let pool = state.pool();
    let note = body
        .note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    match body.target_type.as_str() {
        "post" => {
            let row = match sqlx::query(
                "SELECT id, slug, title, status, author_id, version FROM posts WHERE (id = $1 OR slug = $1) AND deleted_at IS NULL LIMIT 1",
            )
            .bind(target_id)
            .fetch_optional(pool)
            .await
            {
                Ok(Some(r)) => r,
                Ok(None) => {
                    return api_error(
                        StatusCode::NOT_FOUND,
                        "NOT_FOUND",
                        "Không tìm thấy bài viết cần kiểm duyệt.",
                    );
                }
                Err(_) => {
                    return api_error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "INTERNAL_ERROR",
                        "Đã xảy ra lỗi hệ thống, vui lòng thử lại sau.",
                    );
                }
            };

            let post_id: String = row.try_get("id").unwrap_or_default();
            let slug: String = row.try_get("slug").unwrap_or_default();
            let title: String = row.try_get("title").unwrap_or_default();
            let status: String = row.try_get("status").unwrap_or_default();
            let author_id: String = row.try_get("author_id").unwrap_or_default();
            let version: i32 = row.try_get("version").unwrap_or(1);

            if author_id == actor.id
                && matches!(
                    body.action.as_str(),
                    "approve" | "approve_and_publish" | "publish"
                )
            {
                return api_error(
                    StatusCode::FORBIDDEN,
                    "FORBIDDEN",
                    "Không được tự phê duyệt hoặc tự xuất bản bài viết của chính mình.",
                );
            }

            let Some(next_status) = next_moderation_status(&status, &body.action) else {
                return api_error(
                    StatusCode::CONFLICT,
                    "CONFLICT",
                    &format!(
                        "Không thể chuyển trạng thái bài viết từ \"{status}\" bằng hành động \"{}\".",
                        body.action
                    ),
                );
            };

            let updated = sqlx::query_scalar::<_, String>(
                r#"
                UPDATE posts
                SET status = $1, version = version + 1, reviewed_by = $2,
                    reviewed_at = now(), review_note = $3,
                    published_at = CASE WHEN $1 = 'published' THEN now() ELSE published_at END,
                    updated_at = now()
                WHERE id = $4 AND version = $5
                RETURNING id
                "#,
            )
            .bind(next_status)
            .bind(&actor.id)
            .bind(note)
            .bind(&post_id)
            .bind(version)
            .fetch_optional(pool)
            .await;

            if !matches!(updated, Ok(Some(_))) {
                return api_error(
                    StatusCode::CONFLICT,
                    "CONFLICT",
                    "Xung đột phiên bản bài viết. Vui lòng tải lại hàng đợi kiểm duyệt.",
                );
            }

            let audit_log_id = append_admin_audit_log(
                pool,
                &actor.id,
                &format!("moderation.post.{}", body.action),
                "post",
                Some(&post_id),
                Some(json!({ "status": status, "version": version })),
                Some(json!({ "status": next_status, "version": version + 1 })),
                Some(json!({ "note": note })),
            )
            .await
            .unwrap_or_default();

            if author_id != actor.id && !author_id.is_empty() {
                let n_title = match next_status {
                    "rejected" => "Bài viết cần chỉnh sửa",
                    "published" => "Bài viết đã được xuất bản",
                    _ => "Bài viết đã được phê duyệt",
                };
                let n_body = match note {
                    Some(n) => format!("\"{title}\": {n}"),
                    None => {
                        format!("Bài viết \"{title}\" đã chuyển sang trạng thái {next_status}.")
                    }
                };
                let _ = sqlx::query(
                    r#"
                    INSERT INTO notifications (id, user_id, singleton_key, kind, title, body, url, created_at)
                    VALUES ($1, $2, $3, 'system', $4, $5, $6, now())
                    ON CONFLICT (singleton_key) DO NOTHING
                    "#,
                )
                .bind(Uuid::new_v4().to_string())
                .bind(&author_id)
                .bind(format!("mod:post:{post_id}:v{}", version + 1))
                .bind(n_title)
                .bind(&n_body)
                .bind(format!("/b/{slug}"))
                .execute(pool)
                .await;
            }

            api_json(
                StatusCode::OK,
                json!({
                    "data": {
                        "ok": true,
                        "targetType": "post",
                        "targetId": post_id,
                        "newStatus": next_status,
                        "auditLogId": audit_log_id,
                    }
                }),
            )
        }
        "place_content" => {
            let row = match sqlx::query(
                r#"
                SELECT pc.place_id, pl.name AS place_name, pc.status, pc.author_id, pc.version
                FROM place_content pc
                LEFT JOIN places pl ON pl.id = pc.place_id
                WHERE pc.place_id = $1 LIMIT 1
                "#,
            )
            .bind(target_id)
            .fetch_optional(pool)
            .await
            {
                Ok(Some(r)) => r,
                Ok(None) => {
                    return api_error(
                        StatusCode::NOT_FOUND,
                        "NOT_FOUND",
                        "Không tìm thấy nội dung địa điểm cần kiểm duyệt.",
                    );
                }
                Err(_) => {
                    return api_error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "INTERNAL_ERROR",
                        "Đã xảy ra lỗi hệ thống, vui lòng thử lại sau.",
                    );
                }
            };

            let place_id: String = row.try_get("place_id").unwrap_or_default();
            let place_name: String = row
                .try_get::<Option<String>, _>("place_name")
                .ok()
                .flatten()
                .unwrap_or_else(|| place_id.clone());
            let status: String = row.try_get("status").unwrap_or_default();
            let author_id: Option<String> = row.try_get("author_id").ok().flatten();
            let version: i32 = row.try_get("version").unwrap_or(1);

            if author_id.as_deref() == Some(actor.id.as_str())
                && matches!(
                    body.action.as_str(),
                    "approve" | "approve_and_publish" | "publish"
                )
            {
                return api_error(
                    StatusCode::FORBIDDEN,
                    "FORBIDDEN",
                    "Không được tự phê duyệt hoặc tự xuất bản nội dung địa điểm của chính mình.",
                );
            }

            let Some(next_status) = next_moderation_status(&status, &body.action) else {
                return api_error(
                    StatusCode::CONFLICT,
                    "CONFLICT",
                    &format!(
                        "Không thể chuyển trạng thái địa điểm từ \"{status}\" bằng hành động \"{}\".",
                        body.action
                    ),
                );
            };

            let updated = sqlx::query_scalar::<_, String>(
                r#"
                UPDATE place_content
                SET status = $1, version = version + 1, reviewed_by = $2,
                    reviewed_at = now(), review_note = $3,
                    published_at = CASE WHEN $1 = 'published' THEN now() ELSE published_at END,
                    published_body_mdx = CASE WHEN $1 = 'published' THEN body_mdx ELSE published_body_mdx END,
                    published_summary = CASE WHEN $1 = 'published' THEN summary ELSE published_summary END,
                    published_version = CASE WHEN $1 = 'published' THEN version + 1 ELSE published_version END,
                    updated_at = now()
                WHERE place_id = $4 AND version = $5
                RETURNING place_id
                "#,
            )
            .bind(next_status)
            .bind(&actor.id)
            .bind(note)
            .bind(&place_id)
            .bind(version)
            .fetch_optional(pool)
            .await;

            if !matches!(updated, Ok(Some(_))) {
                return api_error(
                    StatusCode::CONFLICT,
                    "CONFLICT",
                    "Xung đột phiên bản nội dung địa điểm. Vui lòng tải lại hàng đợi kiểm duyệt.",
                );
            }

            if next_status == "published" {
                let _ = sqlx::query(
                    "UPDATE places SET is_active = true, updated_at = now() WHERE id = $1",
                )
                .bind(&place_id)
                .execute(pool)
                .await;
            }

            let audit_log_id = append_admin_audit_log(
                pool,
                &actor.id,
                &format!("moderation.place_content.{}", body.action),
                "place_content",
                Some(&place_id),
                Some(json!({ "status": status, "version": version })),
                Some(json!({ "status": next_status, "version": version + 1 })),
                Some(json!({ "note": note })),
            )
            .await
            .unwrap_or_default();

            if let Some(ref aid) = author_id
                && aid != &actor.id
            {
                let n_title = match next_status {
                    "rejected" => "Nội dung địa điểm bị từ chối",
                    "published" => "Nội dung địa điểm đã xuất bản",
                    _ => "Nội dung địa điểm đã được duyệt",
                };
                let n_body = match note {
                    Some(n) => format!("{place_name}: {n}"),
                    None => format!(
                        "Nội dung địa điểm \"{place_name}\" đã chuyển sang trạng thái {next_status}."
                    ),
                };
                let _ = sqlx::query(
                    r#"
                    INSERT INTO notifications (id, user_id, singleton_key, kind, title, body, url, created_at)
                    VALUES ($1, $2, $3, 'system', $4, $5, $6, now())
                    ON CONFLICT (singleton_key) DO NOTHING
                    "#,
                )
                .bind(Uuid::new_v4().to_string())
                .bind(aid)
                .bind(format!("mod:place:{place_id}:v{}", version + 1))
                .bind(n_title)
                .bind(&n_body)
                .bind(format!("/library/{place_id}"))
                .execute(pool)
                .await;
            }

            api_json(
                StatusCode::OK,
                json!({
                    "data": {
                        "ok": true,
                        "targetType": "place_content",
                        "targetId": place_id,
                        "newStatus": next_status,
                        "auditLogId": audit_log_id,
                    }
                }),
            )
        }
        "report" => {
            if body.action != "resolve" && body.action != "dismiss" {
                return api_error(
                    StatusCode::BAD_REQUEST,
                    "VALIDATION_ERROR",
                    "Báo cáo vi phạm chỉ hỗ trợ hành động \"resolve\" hoặc \"dismiss\".",
                );
            }
            let next_status = if body.action == "resolve" {
                "resolved"
            } else {
                "dismissed"
            };
            let row = match sqlx::query(
                "SELECT id, status, reporter_id FROM ugc_reports WHERE id = $1 LIMIT 1",
            )
            .bind(target_id)
            .fetch_optional(pool)
            .await
            {
                Ok(Some(r)) => r,
                Ok(None) => {
                    return api_error(
                        StatusCode::NOT_FOUND,
                        "NOT_FOUND",
                        "Không tìm thấy báo cáo vi phạm.",
                    );
                }
                Err(_) => {
                    return api_error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "INTERNAL_ERROR",
                        "Đã xảy ra lỗi hệ thống, vui lòng thử lại sau.",
                    );
                }
            };

            let report_id: String = row.try_get("id").unwrap_or_default();
            let old_status: String = row.try_get("status").unwrap_or_default();
            let reporter_id: String = row.try_get("reporter_id").unwrap_or_default();

            let _ = sqlx::query(
                "UPDATE ugc_reports SET status = $1, reviewed_by = $2, reviewed_at = now(), resolution_note = $3 WHERE id = $4",
            )
            .bind(next_status)
            .bind(&actor.id)
            .bind(note)
            .bind(&report_id)
            .execute(pool)
            .await;

            let audit_log_id = append_admin_audit_log(
                pool,
                &actor.id,
                &format!("moderation.report.{}", body.action),
                "ugc_report",
                Some(&report_id),
                Some(json!({ "status": old_status })),
                Some(json!({ "status": next_status })),
                Some(json!({ "note": note })),
            )
            .await
            .unwrap_or_default();

            if !reporter_id.is_empty() && reporter_id != actor.id {
                let n_title = if next_status == "resolved" {
                    "Báo cáo vi phạm đã được xử lý"
                } else {
                    "Báo cáo vi phạm đã được đóng"
                };
                let short_id: String = report_id.chars().take(8).collect();
                let n_body = match note {
                    Some(n) => format!("Ghi chú xử lý: {n}"),
                    None => format!("Báo cáo #{short_id} đã chuyển sang trạng thái {next_status}."),
                };
                let _ = sqlx::query(
                    r#"
                    INSERT INTO notifications (id, user_id, singleton_key, kind, title, body, url, created_at)
                    VALUES ($1, $2, $3, 'system', $4, $5, NULL, now())
                    ON CONFLICT (singleton_key) DO NOTHING
                    "#,
                )
                .bind(Uuid::new_v4().to_string())
                .bind(&reporter_id)
                .bind(format!("mod:report:{report_id}:{next_status}"))
                .bind(n_title)
                .bind(&n_body)
                .execute(pool)
                .await;
            }

            api_json(
                StatusCode::OK,
                json!({
                    "data": {
                        "ok": true,
                        "targetType": "report",
                        "targetId": report_id,
                        "newStatus": next_status,
                        "auditLogId": audit_log_id,
                    }
                }),
            )
        }
        _ => api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Loại đối tượng kiểm duyệt không hợp lệ.",
        ),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModerationDetailParams {
    pub target_type: Option<String>,
    pub target_id: Option<String>,
}

/// `GET /api/moderation/detail`
pub async fn get_moderation_detail(
    headers: HeaderMap,
    Query(params): Query<ModerationDetailParams>,
) -> Response {
    let state = get_state().await;
    if let Err(resp) = require_admin_bff_access(&state, &headers, &Method::GET, false, false).await
    {
        return resp;
    }

    let target_type = params.target_type.as_deref().unwrap_or("");
    let target_id = params.target_id.as_deref().map(str::trim).unwrap_or("");
    if !matches!(target_type, "post" | "place_content" | "report") || target_id.is_empty() {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Tham số targetType hoặc targetId không hợp lệ.",
        );
    }

    let pool = state.pool();
    match target_type {
        "place_content" => {
            let row = match sqlx::query(
                r#"
                SELECT pc.place_id, pl.name AS place_name, pc.status, pc.version, pc.published_version,
                       pc.author_id, u.display_name AS author_name,
                       rv.display_name AS reviewer_name, pc.reviewed_at, pc.review_note, pc.run_id,
                       pl.region_id, rg.name AS region_name, pl.area, pl.category,
                       pc.summary, pc.published_summary, pc.body_mdx, pc.published_body_mdx,
                       pc.created_at, pc.updated_at, pc.published_at
                FROM place_content pc
                LEFT JOIN places pl ON pl.id = pc.place_id
                LEFT JOIN regions rg ON rg.id = pl.region_id
                LEFT JOIN users u ON u.id = pc.author_id
                LEFT JOIN users rv ON rv.id = pc.reviewed_by
                WHERE pc.place_id = $1
                LIMIT 1
                "#,
            )
            .bind(target_id)
            .fetch_optional(pool)
            .await
            {
                Ok(Some(r)) => r,
                Ok(None) => {
                    return api_error(
                        StatusCode::NOT_FOUND,
                        "NOT_FOUND",
                        "Không tìm thấy nội dung địa điểm cần xem chi tiết.",
                    );
                }
                Err(_) => {
                    return api_error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "INTERNAL_ERROR",
                        "Đã xảy ra lỗi hệ thống, vui lòng thử lại sau.",
                    );
                }
            };

            let pub_body: Option<String> = row.try_get("published_body_mdx").ok().flatten();
            let draft_body: String = row.try_get("body_mdx").unwrap_or_default();
            let (diff_lines, diff_stats) = compute_line_diff(pub_body.as_deref(), &draft_body);
            let place_id: String = row.try_get("place_id").unwrap_or_default();
            let run_id: Option<String> = row.try_get("run_id").ok().flatten();
            let author_name: Option<String> = row.try_get("author_name").ok().flatten();
            let created_at: DateTime<Utc> =
                row.try_get("created_at").unwrap_or_else(|_| Utc::now());
            let updated_at: DateTime<Utc> =
                row.try_get("updated_at").unwrap_or_else(|_| Utc::now());
            let reviewed_at: Option<DateTime<Utc>> = row.try_get("reviewed_at").ok().flatten();
            let published_at: Option<DateTime<Utc>> = row.try_get("published_at").ok().flatten();

            api_json(
                StatusCode::OK,
                json!({
                    "data": {
                        "targetType": "place_content",
                        "placeId": place_id,
                        "placeName": row.try_get::<Option<String>, _>("place_name").ok().flatten().unwrap_or(place_id),
                        "status": row.try_get::<String, _>("status").unwrap_or_default(),
                        "version": row.try_get::<i32, _>("version").unwrap_or(1),
                        "publishedVersion": row.try_get::<Option<i32>, _>("published_version").ok().flatten(),
                        "isInitialPublish": pub_body.is_none(),
                        "authorId": row.try_get::<Option<String>, _>("author_id").ok().flatten(),
                        "authorName": author_name.unwrap_or_else(|| if run_id.is_some() { "Hệ thống AI/Seed".to_string() } else { "Ẩn danh".to_string() }),
                        "reviewerName": row.try_get::<Option<String>, _>("reviewer_name").ok().flatten(),
                        "reviewedAt": reviewed_at.map(|d| d.to_rfc3339()),
                        "reviewNote": row.try_get::<Option<String>, _>("review_note").ok().flatten(),
                        "runId": run_id,
                        "regionId": row.try_get::<Option<String>, _>("region_id").ok().flatten(),
                        "regionName": row.try_get::<Option<String>, _>("region_name").ok().flatten(),
                        "area": row.try_get::<Option<String>, _>("area").ok().flatten(),
                        "category": row.try_get::<Option<String>, _>("category").ok().flatten(),
                        "summary": row.try_get::<Option<String>, _>("summary").ok().flatten(),
                        "publishedSummary": row.try_get::<Option<String>, _>("published_summary").ok().flatten(),
                        "bodyMdx": draft_body,
                        "publishedBodyMdx": pub_body,
                        "diffLines": diff_lines,
                        "diffStats": diff_stats,
                        "createdAt": created_at.to_rfc3339(),
                        "updatedAt": updated_at.to_rfc3339(),
                        "publishedAt": published_at.map(|d| d.to_rfc3339()),
                    }
                }),
            )
        }
        "post" => {
            let row = match sqlx::query(
                r#"
                SELECT p.id, p.slug, p.title, p.post_kind, p.purpose, p.status, p.version,
                       p.is_flagged_high_priority, p.author_id, u.display_name AS author_name,
                       rv.display_name AS reviewer_name, p.reviewed_at, p.review_note,
                       p.region_id, rg.name AS region_name,
                       p.excerpt, p.plain_text, p.structured_meta,
                       p.created_at, p.updated_at, p.published_at
                FROM posts p
                LEFT JOIN users u ON u.id = p.author_id
                LEFT JOIN users rv ON rv.id = p.reviewed_by
                LEFT JOIN regions rg ON rg.id = p.region_id
                WHERE (p.id = $1 OR p.slug = $1) AND p.deleted_at IS NULL
                LIMIT 1
                "#,
            )
            .bind(target_id)
            .fetch_optional(pool)
            .await
            {
                Ok(Some(r)) => r,
                Ok(None) => {
                    return api_error(
                        StatusCode::NOT_FOUND,
                        "NOT_FOUND",
                        "Không tìm thấy bài viết cần xem chi tiết.",
                    );
                }
                Err(_) => {
                    return api_error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "INTERNAL_ERROR",
                        "Đã xảy ra lỗi hệ thống, vui lòng thử lại sau.",
                    );
                }
            };

            let created_at: DateTime<Utc> =
                row.try_get("created_at").unwrap_or_else(|_| Utc::now());
            let updated_at: DateTime<Utc> =
                row.try_get("updated_at").unwrap_or_else(|_| Utc::now());
            let reviewed_at: Option<DateTime<Utc>> = row.try_get("reviewed_at").ok().flatten();
            let published_at: Option<DateTime<Utc>> = row.try_get("published_at").ok().flatten();

            api_json(
                StatusCode::OK,
                json!({
                    "data": {
                        "targetType": "post",
                        "id": row.try_get::<String, _>("id").unwrap_or_default(),
                        "slug": row.try_get::<String, _>("slug").unwrap_or_default(),
                        "title": row.try_get::<String, _>("title").unwrap_or_default(),
                        "postKind": row.try_get::<Option<String>, _>("post_kind").ok().flatten().unwrap_or_else(|| "place_story".to_string()),
                        "purpose": row.try_get::<Option<String>, _>("purpose").ok().flatten(),
                        "status": row.try_get::<String, _>("status").unwrap_or_default(),
                        "version": row.try_get::<i32, _>("version").unwrap_or(1),
                        "isFlaggedHighPriority": row.try_get::<Option<bool>, _>("is_flagged_high_priority").ok().flatten().unwrap_or(false),
                        "authorId": row.try_get::<String, _>("author_id").unwrap_or_default(),
                        "authorName": row.try_get::<Option<String>, _>("author_name").ok().flatten().unwrap_or_else(|| "Ẩn danh".to_string()),
                        "reviewerName": row.try_get::<Option<String>, _>("reviewer_name").ok().flatten(),
                        "reviewedAt": reviewed_at.map(|d| d.to_rfc3339()),
                        "reviewNote": row.try_get::<Option<String>, _>("review_note").ok().flatten(),
                        "regionId": row.try_get::<Option<String>, _>("region_id").ok().flatten(),
                        "regionName": row.try_get::<Option<String>, _>("region_name").ok().flatten(),
                        "excerpt": row.try_get::<Option<String>, _>("excerpt").ok().flatten().unwrap_or_default(),
                        "plainText": row.try_get::<Option<String>, _>("plain_text").ok().flatten().unwrap_or_default(),
                        "structuredMeta": row.try_get::<Option<Value>, _>("structured_meta").ok().flatten().unwrap_or_else(|| json!({})),
                        "createdAt": created_at.to_rfc3339(),
                        "updatedAt": updated_at.to_rfc3339(),
                        "publishedAt": published_at.map(|d| d.to_rfc3339()),
                    }
                }),
            )
        }
        _ => {
            let report = match sqlx::query(
                r#"
                SELECT r.id, r.target_type, r.target_id, r.reason, r.details, r.status,
                       r.reporter_id, u.display_name AS reporter_name,
                       rv.display_name AS reviewer_name, r.reviewed_at,
                       r.resolution_note, r.created_at
                FROM ugc_reports r
                LEFT JOIN users u ON u.id = r.reporter_id
                LEFT JOIN users rv ON rv.id = r.reviewed_by
                WHERE r.id = $1
                LIMIT 1
                "#,
            )
            .bind(target_id)
            .fetch_optional(pool)
            .await
            {
                Ok(Some(r)) => r,
                Ok(None) => {
                    return api_error(
                        StatusCode::NOT_FOUND,
                        "NOT_FOUND",
                        "Không tìm thấy báo cáo vi phạm.",
                    );
                }
                Err(_) => {
                    return api_error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "INTERNAL_ERROR",
                        "Đã xảy ra lỗi hệ thống, vui lòng thử lại sau.",
                    );
                }
            };

            let r_target_type: String = report.try_get("target_type").unwrap_or_default();
            let r_target_id: String = report.try_get("target_id").unwrap_or_default();
            let mut preview_title: Option<String> = None;
            let mut preview_body: Option<String> = None;
            let mut target_author: Option<String> = None;

            if r_target_type == "post" {
                if let Ok(Some(pr)) = sqlx::query(
                    "SELECT p.title, p.plain_text, u.display_name AS author_name FROM posts p LEFT JOIN users u ON u.id = p.author_id WHERE p.id = $1 LIMIT 1",
                )
                .bind(&r_target_id)
                .fetch_optional(pool)
                .await
                {
                    preview_title = pr.try_get("title").ok();
                    preview_body = pr
                        .try_get::<Option<String>, _>("plain_text")
                        .ok()
                        .flatten()
                        .map(|s| s.chars().take(600).collect());
                    target_author = pr.try_get("author_name").ok().flatten();
                }
            } else if r_target_type == "place_review" {
                if let Ok(Some(rr)) = sqlx::query(
                    "SELECT pr.body, pl.name AS place_name, u.display_name AS author_name FROM place_reviews pr LEFT JOIN places pl ON pl.id = pr.place_id LEFT JOIN users u ON u.id = pr.author_id WHERE pr.id = $1 LIMIT 1",
                )
                .bind(&r_target_id)
                .fetch_optional(pool)
                .await
                {
                    let pn: Option<String> = rr.try_get("place_name").ok().flatten();
                    preview_title = Some(match pn {
                        Some(name) => format!("Đánh giá tại {name}"),
                        None => "Đánh giá địa điểm".to_string(),
                    });
                    preview_body = rr.try_get("body").ok().flatten();
                    target_author = rr.try_get("author_name").ok().flatten();
                }
            } else if (r_target_type == "place_content" || r_target_type == "place")
                && let Ok(Some(pl)) =
                    sqlx::query("SELECT name, description FROM places WHERE id = $1 LIMIT 1")
                        .bind(&r_target_id)
                        .fetch_optional(pool)
                        .await
            {
                preview_title = pl.try_get("name").ok();
                preview_body = pl.try_get("description").ok().flatten();
            }

            let created_at: DateTime<Utc> =
                report.try_get("created_at").unwrap_or_else(|_| Utc::now());
            let reviewed_at: Option<DateTime<Utc>> = report.try_get("reviewed_at").ok().flatten();

            api_json(
                StatusCode::OK,
                json!({
                    "data": {
                        "targetType": "report",
                        "id": report.try_get::<String, _>("id").unwrap_or_default(),
                        "targetTypeRef": r_target_type,
                        "targetId": r_target_id,
                        "reason": report.try_get::<String, _>("reason").unwrap_or_default(),
                        "details": report.try_get::<Option<String>, _>("details").ok().flatten(),
                        "status": report.try_get::<String, _>("status").unwrap_or_default(),
                        "reporterId": report.try_get::<String, _>("reporter_id").unwrap_or_default(),
                        "reporterName": report.try_get::<Option<String>, _>("reporter_name").ok().flatten().unwrap_or_else(|| "Ẩn danh".to_string()),
                        "reviewerName": report.try_get::<Option<String>, _>("reviewer_name").ok().flatten(),
                        "reviewedAt": reviewed_at.map(|d| d.to_rfc3339()),
                        "resolutionNote": report.try_get::<Option<String>, _>("resolution_note").ok().flatten(),
                        "createdAt": created_at.to_rfc3339(),
                        "targetPreviewTitle": preview_title,
                        "targetPreviewBody": preview_body,
                        "targetAuthorName": target_author,
                    }
                }),
            )
        }
    }
}

#[derive(Deserialize)]
pub struct AuditQueryParams {
    pub limit: Option<String>,
    pub scope: Option<String>,
    pub outcome: Option<String>,
    pub action: Option<String>,
    pub q: Option<String>,
    pub window: Option<String>,
}

/// `GET /api/audit`
pub async fn get_audit_summary(
    headers: HeaderMap,
    Query(params): Query<AuditQueryParams>,
) -> Response {
    let state = get_state().await;
    if let Err(resp) = require_admin_bff_access(&state, &headers, &Method::GET, true, false).await {
        return resp;
    }

    let pool = state.pool();
    let limit = params
        .limit
        .as_deref()
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(100)
        .clamp(1, 200);
    let is_24h = params.window.as_deref().map(str::trim) == Some("24h");
    let clean_opt = |v: Option<String>| -> Option<String> {
        v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
    };
    let scope_f = clean_opt(params.scope);
    let outcome_f = params
        .outcome
        .as_deref()
        .map(str::trim)
        .filter(|s| *s == "allowed" || *s == "denied")
        .map(str::to_string);
    let action_f = clean_opt(params.action);
    let q_f = clean_opt(params.q).map(|s| format!("%{s}%"));

    let (items_res, totals_res, timeline_res, top_actions_res) = tokio::join!(
        sqlx::query(
            r#"
            SELECT id, user_id, action, resource_type, resource_id, outcome,
                   app_scope, request_id, created_at
            FROM audit_log
            WHERE ($1::text IS NULL OR app_scope = $1)
              AND ($2::text IS NULL OR outcome = $2)
              AND ($3::text IS NULL OR action = $3)
              AND ($4::text IS NULL OR (
                  action ILIKE $4 OR COALESCE(resource_id, '') ILIKE $4 OR COALESCE(user_id, '') ILIKE $4
              ))
            ORDER BY created_at DESC
            LIMIT $5
            "#,
        )
        .bind(scope_f.as_deref())
        .bind(outcome_f.as_deref())
        .bind(action_f.as_deref())
        .bind(q_f.as_deref())
        .bind(limit)
        .fetch_all(pool),
        sqlx::query(
            r#"
            SELECT
                count(*)::bigint AS total,
                count(*) FILTER (WHERE outcome = 'allowed')::bigint AS allowed,
                count(*) FILTER (WHERE outcome = 'denied')::bigint AS denied,
                count(*) FILTER (WHERE outcome = 'denied' AND created_at >= now() - interval '24 hours')::bigint AS denied_24h,
                count(*) FILTER (WHERE app_scope = 'admin')::bigint AS admin_scope
            FROM audit_log
            WHERE created_at >= CASE WHEN $1 THEN now() - interval '24 hours' ELSE now() - interval '14 days' END
            "#,
        )
        .bind(is_24h)
        .fetch_one(pool),
        sqlx::query(
            r#"
            SELECT
                CASE WHEN $1
                    THEN to_char(date_trunc('hour', created_at), 'YYYY-MM-DD HH24:00')
                    ELSE to_char(date_trunc('day', created_at), 'YYYY-MM-DD')
                END AS bucket_key,
                count(*) FILTER (WHERE outcome = 'allowed')::bigint AS allowed,
                count(*) FILTER (WHERE outcome = 'denied')::bigint AS denied
            FROM audit_log
            WHERE created_at >= CASE WHEN $1 THEN now() - interval '24 hours' ELSE now() - interval '14 days' END
            GROUP BY 1
            ORDER BY 1 ASC
            "#,
        )
        .bind(is_24h)
        .fetch_all(pool),
        sqlx::query(
            r#"
            SELECT
                action,
                count(*)::bigint AS count,
                count(*) FILTER (WHERE outcome = 'denied')::bigint AS denied_count
            FROM audit_log
            WHERE created_at >= CASE WHEN $1 THEN now() - interval '24 hours' ELSE now() - interval '14 days' END
            GROUP BY action
            ORDER BY count(*) DESC
            LIMIT 8
            "#,
        )
        .bind(is_24h)
        .fetch_all(pool),
    );

    let (Ok(item_rows), Ok(tot), Ok(tl_rows), Ok(act_rows)) =
        (items_res, totals_res, timeline_res, top_actions_res)
    else {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Đã xảy ra lỗi hệ thống, vui lòng thử lại sau.",
        );
    };

    let items: Vec<Value> = item_rows
        .into_iter()
        .map(|r| {
            let created_at: DateTime<Utc> = r.try_get("created_at").unwrap_or_else(|_| Utc::now());
            json!({
                "id": r.try_get::<String, _>("id").unwrap_or_default(),
                "userId": r.try_get::<Option<String>, _>("user_id").ok().flatten(),
                "action": r.try_get::<String, _>("action").unwrap_or_default(),
                "resourceType": r.try_get::<Option<String>, _>("resource_type").ok().flatten(),
                "resourceId": r.try_get::<Option<String>, _>("resource_id").ok().flatten(),
                "outcome": r.try_get::<String, _>("outcome").unwrap_or_default(),
                "appScope": r.try_get::<Option<String>, _>("app_scope").ok().flatten().unwrap_or_else(|| "web".to_string()),
                "requestId": r.try_get::<Option<String>, _>("request_id").ok().flatten(),
                "createdAt": created_at.to_rfc3339(),
            })
        })
        .collect();

    let timeline: Vec<Value> = tl_rows
        .into_iter()
        .map(|r| {
            let key: String = r.try_get("bucket_key").unwrap_or_default();
            let label = if is_24h {
                key.chars().skip(11).take(5).collect::<String>()
            } else {
                key.chars().skip(5).collect::<String>()
            };
            json!({
                "key": key,
                "label": label,
                "allowed": r.try_get::<i64, _>("allowed").unwrap_or(0),
                "denied": r.try_get::<i64, _>("denied").unwrap_or(0),
            })
        })
        .collect();

    let top_actions: Vec<Value> = act_rows
        .into_iter()
        .map(|r| {
            json!({
                "action": r.try_get::<String, _>("action").unwrap_or_default(),
                "count": r.try_get::<i64, _>("count").unwrap_or(0),
                "deniedCount": r.try_get::<i64, _>("denied_count").unwrap_or(0),
            })
        })
        .collect();

    let summary = json!({
        "items": items,
        "totals": {
            "total": tot.try_get::<i64, _>("total").unwrap_or(0),
            "allowed": tot.try_get::<i64, _>("allowed").unwrap_or(0),
            "denied": tot.try_get::<i64, _>("denied").unwrap_or(0),
            "denied24h": tot.try_get::<i64, _>("denied_24h").unwrap_or(0),
            "adminScope": tot.try_get::<i64, _>("admin_scope").unwrap_or(0),
        },
        "timeline": timeline,
        "topActions": top_actions,
    });

    api_json(StatusCode::OK, json!({ "data": items, "summary": summary }))
}

#[derive(Deserialize)]
pub struct UsersListParams {
    pub q: Option<String>,
    pub limit: Option<String>,
}

/// `GET /api/users`
pub async fn get_users_list(headers: HeaderMap, Query(params): Query<UsersListParams>) -> Response {
    let state = get_state().await;
    if let Err(resp) = require_admin_bff_access(&state, &headers, &Method::GET, true, false).await {
        return resp;
    }

    let limit = params
        .limit
        .as_deref()
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(100)
        .clamp(1, 200);
    let q_pattern = params
        .q
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("%{s}%"));

    let rows = match sqlx::query(
        r#"
        SELECT id, email::text AS email, username, display_name, role, email_verified_at, created_at
        FROM users
        WHERE deleted_at IS NULL
          AND ($1::text IS NULL OR (email::text ILIKE $1 OR username ILIKE $1 OR display_name ILIKE $1))
        ORDER BY created_at DESC
        LIMIT $2
        "#,
    )
    .bind(q_pattern.as_deref())
    .bind(limit)
    .fetch_all(state.pool())
    .await
    {
        Ok(r) => r,
        Err(_) => {
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "Đã xảy ra lỗi hệ thống, vui lòng thử lại sau.",
            );
        }
    };

    let data: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            let verified: Option<DateTime<Utc>> = r.try_get("email_verified_at").ok().flatten();
            let created: DateTime<Utc> = r.try_get("created_at").unwrap_or_else(|_| Utc::now());
            json!({
                "id": r.try_get::<String, _>("id").unwrap_or_default(),
                "email": r.try_get::<String, _>("email").unwrap_or_default(),
                "username": r.try_get::<String, _>("username").unwrap_or_default(),
                "displayName": r.try_get::<String, _>("display_name").unwrap_or_default(),
                "role": r.try_get::<String, _>("role").unwrap_or_default(),
                "emailVerifiedAt": verified.map(|d| d.to_rfc3339()),
                "createdAt": created.to_rfc3339(),
            })
        })
        .collect();

    api_json(StatusCode::OK, json!({ "data": data }))
}

/// `GET /api/users/stats`
pub async fn get_users_stats(headers: HeaderMap) -> Response {
    let state = get_state().await;
    if let Err(resp) = require_admin_bff_access(&state, &headers, &Method::GET, true, false).await {
        return resp;
    }

    let pool = state.pool();
    let (agg_res, sess_res, signups_res) = tokio::join!(
        sqlx::query(
            r#"
            SELECT
                count(*)::bigint AS total_users,
                count(*) FILTER (WHERE created_at >= now() - interval '30 days')::bigint AS new_users_30d,
                count(*) FILTER (WHERE email_verified_at IS NOT NULL)::bigint AS verified_count,
                count(*) FILTER (WHERE totp_secret_enc IS NOT NULL)::bigint AS totp_enabled_count,
                count(*) FILTER (WHERE role = 'user')::bigint AS user_role_count,
                count(*) FILTER (WHERE role = 'moderator')::bigint AS moderator_role_count,
                count(*) FILTER (WHERE role = 'admin')::bigint AS admin_role_count
            FROM users
            WHERE deleted_at IS NULL
            "#,
        )
        .fetch_one(pool),
        sqlx::query(
            r#"
            SELECT
                count(*) FILTER (WHERE device_kind = 'web')::bigint AS web_sessions,
                count(*) FILTER (WHERE device_kind = 'ios')::bigint AS ios_sessions
            FROM sessions
            WHERE revoked_at IS NULL AND expires_at > now()
            "#,
        )
        .fetch_one(pool),
        sqlx::query(
            r#"
            SELECT
                to_char(date_trunc('day', created_at), 'YYYY-MM-DD') AS day,
                count(*)::bigint AS count
            FROM users
            WHERE deleted_at IS NULL AND created_at >= now() - interval '30 days'
            GROUP BY 1
            ORDER BY 1 ASC
            "#,
        )
        .fetch_all(pool),
    );

    let (Ok(agg), Ok(sess), Ok(signups)) = (agg_res, sess_res, signups_res) else {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Đã xảy ra lỗi hệ thống, vui lòng thử lại sau.",
        );
    };

    api_json(
        StatusCode::OK,
        json!({
            "data": {
                "totalUsers": agg.try_get::<i64, _>("total_users").unwrap_or(0),
                "newUsers30d": agg.try_get::<i64, _>("new_users_30d").unwrap_or(0),
                "verifiedCount": agg.try_get::<i64, _>("verified_count").unwrap_or(0),
                "totpEnabledCount": agg.try_get::<i64, _>("totp_enabled_count").unwrap_or(0),
                "byRole": {
                    "user": agg.try_get::<i64, _>("user_role_count").unwrap_or(0),
                    "moderator": agg.try_get::<i64, _>("moderator_role_count").unwrap_or(0),
                    "admin": agg.try_get::<i64, _>("admin_role_count").unwrap_or(0),
                },
                "activeSessionsByDevice": {
                    "web": sess.try_get::<i64, _>("web_sessions").unwrap_or(0),
                    "ios": sess.try_get::<i64, _>("ios_sessions").unwrap_or(0),
                },
                "dailySignups": signups.into_iter().map(|r| json!({
                    "date": r.try_get::<String, _>("day").unwrap_or_default(),
                    "count": r.try_get::<i64, _>("count").unwrap_or(0),
                })).collect::<Vec<_>>(),
            }
        }),
    )
}

#[derive(Deserialize)]
pub struct UpdateUserRoleBody {
    pub role: String,
}

/// `PATCH /api/users/{id}/role`
pub async fn patch_user_role(
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<UpdateUserRoleBody>,
) -> Response {
    let state = get_state().await;
    let actor = match require_admin_bff_access(&state, &headers, &Method::PATCH, true, true).await {
        Ok(a) => a,
        Err(resp) => return resp,
    };

    let target_id = id.trim();
    if target_id.is_empty() {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Thiếu mã tài khoản người dùng.",
        );
    }

    let role = body.role.trim();
    if !matches!(role, "user" | "moderator" | "admin") {
        return api_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Vai trò người dùng không hợp lệ.",
        );
    }

    if actor.id == target_id && role != "admin" {
        return api_error(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "Quản trị viên không thể tự hạ vai trò của chính mình.",
        );
    }

    let pool = state.pool();
    let existing = match sqlx::query(
        "SELECT id, email::text AS email, username, display_name, role, email_verified_at, created_at FROM users WHERE id = $1 AND deleted_at IS NULL LIMIT 1",
    )
    .bind(target_id)
    .fetch_optional(pool)
    .await
    {
        Ok(Some(r)) => r,
        Ok(None) => {
            return api_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "Không tìm thấy tài khoản người dùng.",
            );
        }
        Err(_) => {
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "Đã xảy ra lỗi hệ thống, vui lòng thử lại sau.",
            );
        }
    };

    let old_role: String = existing.try_get("role").unwrap_or_default();
    if sqlx::query("UPDATE users SET role = $1, updated_at = now() WHERE id = $2")
        .bind(role)
        .bind(target_id)
        .execute(pool)
        .await
        .is_err()
    {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Không thể cập nhật vai trò người dùng.",
        );
    }

    if role == "user" {
        let _ = sqlx::query("DELETE FROM admin_sessions WHERE user_id = $1")
            .bind(target_id)
            .execute(pool)
            .await;
    }

    let _ = append_admin_audit_log(
        pool,
        &actor.id,
        "admin.user.role_updated",
        "user",
        Some(target_id),
        Some(json!({ "role": old_role })),
        Some(json!({ "role": role })),
        None,
    )
    .await;

    let verified: Option<DateTime<Utc>> = existing.try_get("email_verified_at").ok().flatten();
    let created: DateTime<Utc> = existing
        .try_get("created_at")
        .unwrap_or_else(|_| Utc::now());

    api_json(
        StatusCode::OK,
        json!({
            "data": {
                "id": existing.try_get::<String, _>("id").unwrap_or_default(),
                "email": existing.try_get::<String, _>("email").unwrap_or_default(),
                "username": existing.try_get::<String, _>("username").unwrap_or_default(),
                "displayName": existing.try_get::<String, _>("display_name").unwrap_or_default(),
                "role": role,
                "emailVerifiedAt": verified.map(|d| d.to_rfc3339()),
                "createdAt": created.to_rfc3339(),
            }
        }),
    )
}
