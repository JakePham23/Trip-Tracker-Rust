use askama::Template;
use axum::Router;
use axum::extract::Query;
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::get;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::Value;
use sqlx::Row;

use crate::admin::analytics::{
    AnalyticsQuery, AnalyticsQueryParams, query_analytics_content_gaps, query_analytics_funnel,
    query_analytics_overview, query_analytics_trends,
};
use crate::admin::auth::{
    AdminActor, AdminDeploymentMode, require_admin_bff_access, validate_admin_startup_security,
};
use crate::admin::feedback::query_feedback_metrics;
use crate::http::apply_security_headers;
use crate::state::{AppState, get_state};
use crate::ui::svg_charts::{
    ChartColor, CohortBarItem, CohortBarsChartData, DonutChartData, DonutSliceItem,
    FunnelChartData, FunnelStepItem, HeatmapChartData, HorizontalBarItem, HorizontalBarsChartData,
    SparklineChartData, TrendSeries, TrendsChartData, format_int, render_cohort_bars_svg,
    render_donut_svg, render_funnel_svg, render_heatmap_svg, render_horizontal_bars_svg,
    render_sparkline_svg, render_trends_line_svg,
};

// ============================================================================
// Helpers
// ============================================================================

fn render_html<T: Template>(tpl: T) -> Response {
    match tpl.render() {
        Ok(html) => {
            let mut res = (StatusCode::OK, Html(html)).into_response();
            apply_security_headers(res.headers_mut(), false);
            res
        }
        Err(err) => {
            tracing::error!(error = %err, "failed to render admin template");
            let mut res = (
                StatusCode::INTERNAL_SERVER_ERROR,
                Html("<h1>Lỗi kết xuất giao diện quản trị</h1>".to_string()),
            )
                .into_response();
            apply_security_headers(res.headers_mut(), false);
            res
        }
    }
}

async fn require_page_actor(
    state: &AppState,
    headers: &HeaderMap,
    require_admin_role: bool,
) -> Result<AdminActor, Response> {
    match require_admin_bff_access(state, headers, &Method::GET, require_admin_role, false).await {
        Ok(actor) => Ok(actor),
        Err(err_resp) => {
            let status = err_resp.status();
            if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
                let mut redir = Redirect::to("/login").into_response();
                redir
                    .headers_mut()
                    .insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
                apply_security_headers(redir.headers_mut(), false);
                Err(redir)
            } else {
                Err(err_resp)
            }
        }
    }
}

async fn fetch_nav_counts(state: &AppState) -> (i64, i64) {
    let pool = state.pool();
    let (pending_posts, pending_places, unanswered_fb) = tokio::join!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*)::bigint FROM posts WHERE status = 'pending_review' AND deleted_at IS NULL",
        )
        .fetch_one(pool),
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*)::bigint FROM place_content WHERE status = 'pending_review'",
        )
        .fetch_one(pool),
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*)::bigint FROM feedback_tickets WHERE status IN ('new', 'triaged', 'in_progress', 'waiting_user')",
        )
        .fetch_one(pool),
    );
    (
        pending_posts.unwrap_or(0) + pending_places.unwrap_or(0),
        unanswered_fb.unwrap_or(0),
    )
}

fn mode_display_label(mode: &str) -> &'static str {
    match mode {
        "cloudflare-access" => "Cloudflare Access",
        "session-handoff" => "Phiên Quản trị viên",
        _ => "Nội bộ Loopback",
    }
}

// ============================================================================
// Template View Models & Structs
// ============================================================================

pub struct AuditRowView {
    pub created_at: String,
    pub actor_id: String,
    pub action: String,
    pub target_type: String,
    pub target_id: String,
    pub metadata: String,
}

#[derive(Template)]
#[template(path = "admin/overview.html")]
struct OverviewTemplate {
    active_nav: &'static str,
    deployment_mode: &'static str,
    actor_email: String,
    web_app_url: String,
    pending_moderation: i64,
    unanswered_feedback: i64,
    pending_posts: i64,
    pending_places: i64,
    open_reports: i64,
    sla_breached: i64,
    total_users: i64,
    activity_sparkline_svg: String,
    recent_audit: Vec<AuditRowView>,
}

pub struct ContentGapView {
    pub query: String,
    pub searches: i64,
    pub avg_results: String,
}

#[derive(Template)]
#[template(path = "admin/analytics.html")]
struct AnalyticsTemplate {
    active_nav: &'static str,
    deployment_mode: &'static str,
    actor_email: String,
    web_app_url: String,
    pending_moderation: i64,
    unanswered_feedback: i64,
    range: String,
    group_by: String,
    trips_created: String,
    place_views: String,
    public_trips: String,
    funnel_conversion_pct: String,
    sparkline_svg: String,
    trends_svg: String,
    funnel_svg: String,
    donut_svg: String,
    regions_svg: String,
    heatmap_svg: String,
    cohort_svg: String,
    content_gaps: Vec<ContentGapView>,
}

#[derive(Template)]
#[template(path = "admin/audit.html")]
struct AuditTemplate {
    active_nav: &'static str,
    deployment_mode: &'static str,
    actor_email: String,
    web_app_url: String,
    pending_moderation: i64,
    unanswered_feedback: i64,
    filter_action: String,
    filter_target_type: String,
    items: Vec<AuditRowView>,
}

pub struct FeedbackRowView {
    pub id: String,
    pub ticket_code: String,
    pub fb_type: String,
    pub status_label: &'static str,
    pub priority: String,
    pub category: String,
    pub subject: String,
    pub page_path: String,
    pub sla_breached: bool,
}

#[derive(Template)]
#[template(path = "admin/feedback.html")]
struct FeedbackTemplate {
    active_nav: &'static str,
    deployment_mode: &'static str,
    actor_email: String,
    web_app_url: String,
    pending_moderation: i64,
    unanswered_feedback: i64,
    filter_status: String,
    filter_priority: String,
    open_count: i64,
    sla_breached_count: i64,
    answered_count: i64,
    tickets: Vec<FeedbackRowView>,
}

pub struct ModerationRowView {
    pub id: String,
    pub target_type: String,
    pub title: String,
    pub status: String,
    pub author_label: String,
    pub created_at: String,
}

#[derive(Template)]
#[template(path = "admin/moderation.html")]
struct ModerationTemplate {
    active_nav: &'static str,
    deployment_mode: &'static str,
    actor_email: String,
    web_app_url: String,
    pending_moderation: i64,
    unanswered_feedback: i64,
    filter_status: String,
    filter_target_type: String,
    items: Vec<ModerationRowView>,
}

pub struct UserRowView {
    pub id: String,
    pub email: String,
    pub display_name: String,
    pub role: String,
    pub email_verified: bool,
    pub created_at: String,
}

#[derive(Template)]
#[template(path = "admin/users.html")]
struct UsersTemplate {
    active_nav: &'static str,
    deployment_mode: &'static str,
    actor_email: String,
    web_app_url: String,
    pending_moderation: i64,
    unanswered_feedback: i64,
    filter_q: String,
    filter_role: String,
    total_users: i64,
    admin_count: i64,
    moderator_count: i64,
    verified_count: i64,
    users: Vec<UserRowView>,
}

#[derive(Template)]
#[template(path = "admin/login.html")]
struct LoginTemplate {
    is_cf_access: bool,
    is_session_handoff: bool,
    mode_label: &'static str,
    web_app_url: String,
}

#[derive(Template)]
#[template(path = "admin/handoff.html")]
struct HandoffTemplate {
    has_token: bool,
    token: String,
    web_app_url: String,
}

// ============================================================================
// Page Handlers
// ============================================================================

/// `GET /`
pub async fn overview_page(headers: HeaderMap) -> Response {
    let state = get_state().await;
    let actor = match require_page_actor(&state, &headers, false).await {
        Ok(a) => a,
        Err(r) => return r,
    };

    let pool = state.pool();
    let default_7d = AnalyticsQuery::default_7d();
    let (pending_posts, pending_places, open_reports, total_users, audit_rows, fb_metrics, ov_7d) =
        tokio::join!(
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
                SELECT user_id, action, resource_type, resource_id, outcome, created_at
                FROM audit_log
                ORDER BY created_at DESC
                LIMIT 8
                "#,
            )
            .fetch_all(pool),
            query_feedback_metrics(pool, 7),
            query_analytics_overview(pool, &default_7d),
        );

    let p_posts = pending_posts.unwrap_or(0);
    let p_places = pending_places.unwrap_or(0);
    let (unanswered_fb, sla_breached) = match fb_metrics {
        Ok(v) => (
            v.get("openCount").and_then(Value::as_i64).unwrap_or(0),
            v.get("slaBreachedCount")
                .and_then(Value::as_i64)
                .unwrap_or(0),
        ),
        Err(_) => (0, 0),
    };

    let spark_vals: Vec<f64> = ov_7d
        .ok()
        .and_then(|v| v.get("dailySeries").and_then(Value::as_array).cloned())
        .unwrap_or_default()
        .into_iter()
        .map(|d| d.get("totalEvents").and_then(Value::as_f64).unwrap_or(0.0))
        .collect();

    let activity_sparkline_svg = render_sparkline_svg(&SparklineChartData {
        label: "Nhịp sự kiện 7 ngày".to_string(),
        values: spark_vals,
        color: ChartColor::Sage,
        width: 120,
        height: 30,
        show_area: true,
    });

    let recent_audit = audit_rows
        .unwrap_or_default()
        .into_iter()
        .map(|r| {
            let created: DateTime<Utc> = r.try_get("created_at").unwrap_or_else(|_| Utc::now());
            AuditRowView {
                created_at: created.format("%d/%m %H:%M").to_string(),
                actor_id: r
                    .try_get::<Option<String>, _>("user_id")
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| "system".to_string()),
                action: r.try_get::<String, _>("action").unwrap_or_default(),
                target_type: r.try_get::<String, _>("resource_type").unwrap_or_default(),
                target_id: r
                    .try_get::<Option<String>, _>("resource_id")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                metadata: r.try_get::<String, _>("outcome").unwrap_or_default(),
            }
        })
        .collect();

    render_html(OverviewTemplate {
        active_nav: "overview",
        deployment_mode: mode_display_label(&state.config.admin_deployment_mode),
        actor_email: actor.email,
        web_app_url: state.config.web_app_url.trim_end_matches('/').to_string(),
        pending_moderation: p_posts + p_places,
        unanswered_feedback: unanswered_fb,
        pending_posts: p_posts,
        pending_places: p_places,
        open_reports: open_reports.unwrap_or(0),
        sla_breached,
        total_users: total_users.unwrap_or(0),
        activity_sparkline_svg,
        recent_audit,
    })
}

/// `GET /analytics`
pub async fn analytics_page(
    headers: HeaderMap,
    Query(params): Query<AnalyticsQueryParams>,
) -> Response {
    let state = get_state().await;
    let actor = match require_page_actor(&state, &headers, false).await {
        Ok(a) => a,
        Err(r) => return r,
    };

    let q = AnalyticsQuery::from_params(params).unwrap_or_else(|_| AnalyticsQuery::default_7d());
    let pool = state.pool();

    let (
        (pending_mod, unanswered_fb),
        ov_res,
        funnel_res,
        trends_res,
        gaps_res,
        public_trips,
        heatmap_rows,
    ) = tokio::join!(
        fetch_nav_counts(&state),
        query_analytics_overview(pool, &q),
        query_analytics_funnel(pool, &q),
        query_analytics_trends(pool, &q),
        query_analytics_content_gaps(pool, &q),
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*)::bigint FROM trips WHERE visibility = 'public' AND deleted_at IS NULL",
        )
        .fetch_one(pool),
        sqlx::query(
            r#"
                SELECT
                    EXTRACT(ISODOW FROM created_at)::int AS dow,
                    EXTRACT(HOUR FROM created_at)::int AS hr,
                    count(*)::bigint AS cnt
                FROM analytics_events
                WHERE created_at >= now() - interval '30 days'
                GROUP BY 1, 2
                "#,
        )
        .fetch_all(pool),
    );

    let ov = ov_res.unwrap_or_default();
    let funnel = funnel_res.unwrap_or_default();
    let trends = trends_res.unwrap_or_default();
    let gaps = gaps_res.unwrap_or_default();

    // Chart 1: Trends Line SVG
    let daily = ov
        .get("dailySeries")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let labels: Vec<String> = daily
        .iter()
        .map(|d| {
            d.get("date")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        })
        .collect();
    let total_vals: Vec<f64> = daily
        .iter()
        .map(|d| d.get("totalEvents").and_then(Value::as_f64).unwrap_or(0.0))
        .collect();
    let trip_vals: Vec<f64> = daily
        .iter()
        .map(|d| d.get("tripEvents").and_then(Value::as_f64).unwrap_or(0.0))
        .collect();
    let place_vals: Vec<f64> = daily
        .iter()
        .map(|d| d.get("placeEvents").and_then(Value::as_f64).unwrap_or(0.0))
        .collect();

    let total_events_sum: i64 = total_vals.iter().map(|v| *v as i64).sum();
    let trip_events_sum: i64 = trip_vals.iter().map(|v| *v as i64).sum();
    let place_events_sum: i64 = place_vals.iter().map(|v| *v as i64).sum();

    let trends_svg = render_trends_line_svg(&TrendsChartData {
        title: "Xu hướng sự kiện theo ngày".to_string(),
        labels: labels.clone(),
        series: vec![
            TrendSeries {
                label: "Tổng sự kiện".to_string(),
                color: ChartColor::Sky,
                values: total_vals.clone(),
            },
            TrendSeries {
                label: "Địa điểm".to_string(),
                color: ChartColor::Teal,
                values: place_vals,
            },
            TrendSeries {
                label: "Chuyến đi".to_string(),
                color: ChartColor::Sage,
                values: trip_vals.clone(),
            },
        ],
        width: 560,
        height: 240,
    });

    // Chart 7: Sparkline SVG
    let sparkline_svg = render_sparkline_svg(&SparklineChartData {
        label: "Xu hướng tạo chuyến".to_string(),
        values: if trip_vals.is_empty() {
            total_vals
        } else {
            trip_vals
        },
        color: ChartColor::Sage,
        width: 112,
        height: 28,
        show_area: true,
    });

    // Chart 2: Funnel SVG
    let funnel_steps: Vec<FunnelStepItem> = funnel
        .get("steps")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(|s| FunnelStepItem {
            label: s
                .get("label")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            count: s.get("count").and_then(Value::as_i64).unwrap_or(0),
            unique_users: s.get("uniqueUsers").and_then(Value::as_i64).unwrap_or(0),
            from_previous_pct: s
                .get("fromPreviousPercent")
                .and_then(Value::as_f64)
                .unwrap_or(0.0),
            from_top_pct: s
                .get("fromTopPercent")
                .and_then(Value::as_f64)
                .unwrap_or(0.0),
        })
        .collect();
    let conv_pct = funnel_steps
        .last()
        .map(|s| format!("{:.1}", s.from_top_pct))
        .unwrap_or_else(|| "0.0".to_string());
    let funnel_svg = render_funnel_svg(&FunnelChartData {
        title: "Phễu chuyển đổi người dùng".to_string(),
        steps: funnel_steps,
        width: 560,
    });

    // Chart 3: Donut SVG (Purposes)
    let purposes: Vec<DonutSliceItem> = trends
        .get("purposes")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .enumerate()
        .filter_map(|(idx, p)| {
            let ev = p.get("eventCount").and_then(Value::as_f64).unwrap_or(0.0);
            if ev <= 0.0 {
                return None;
            }
            Some(DonutSliceItem {
                label: p
                    .get("label")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                value: ev,
                share_pct: p.get("sharePercent").and_then(Value::as_f64).unwrap_or(0.0),
                color: ChartColor::from_index(idx),
            })
        })
        .collect();
    let donut_svg = render_donut_svg(&DonutChartData {
        title: "Phân bổ mục đích chuyến đi".to_string(),
        center_label: "Sự kiện".to_string(),
        center_value: format_int(total_events_sum),
        slices: purposes,
        size: 168,
    });

    // Chart 4: Horizontal Bars SVG (Top Regions)
    let regions: Vec<HorizontalBarItem> = trends
        .get("destinations")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .take(8)
        .enumerate()
        .map(|(idx, d)| {
            let ev = d.get("eventCount").and_then(Value::as_i64).unwrap_or(0);
            HorizontalBarItem {
                label: d
                    .get("regionName")
                    .and_then(Value::as_str)
                    .unwrap_or("Khác")
                    .to_string(),
                value: ev as f64,
                value_label: format_int(ev),
                color: ChartColor::from_index(idx),
            }
        })
        .collect();
    let regions_svg = render_horizontal_bars_svg(&HorizontalBarsChartData {
        title: "Top vùng miền được quan tâm".to_string(),
        items: regions,
        width: 520,
    });

    // Chart 5: Heatmap SVG (7 days x 24 hours)
    let mut grid = vec![vec![0_i64; 24]; 7];
    for r in heatmap_rows.unwrap_or_default() {
        let dow = r.try_get::<i32, _>("dow").unwrap_or(1).clamp(1, 7) as usize - 1;
        let hr = r.try_get::<i32, _>("hr").unwrap_or(0).clamp(0, 23) as usize;
        let cnt = r.try_get::<i64, _>("cnt").unwrap_or(0);
        grid[dow][hr] = cnt;
    }
    let heatmap_svg = render_heatmap_svg(&HeatmapChartData {
        title: "Mật độ hoạt động theo thứ và giờ".to_string(),
        row_labels: vec!["T2", "T3", "T4", "T5", "T6", "T7", "CN"]
            .into_iter()
            .map(String::from)
            .collect(),
        col_labels: (0..24).map(|h| format!("{h:02}h")).collect(),
        values: grid,
        width: 540,
    });

    // Chart 6: Cohort Bars SVG (grouped recent days/cohorts)
    let cohort_items: Vec<CohortBarItem> = daily
        .iter()
        .rev()
        .take(7)
        .rev()
        .map(|d| {
            let lbl = d.get("date").and_then(Value::as_str).unwrap_or("");
            let short = lbl.get(5..).unwrap_or(lbl).to_string();
            CohortBarItem {
                label: short,
                value: d.get("uniqueUsers").and_then(Value::as_f64).unwrap_or(0.0),
                secondary_value: Some(d.get("tripEvents").and_then(Value::as_f64).unwrap_or(0.0)),
            }
        })
        .collect();
    let cohort_svg = render_cohort_bars_svg(&CohortBarsChartData {
        title: "Người dùng hoạt động & tương tác chuyến đi".to_string(),
        primary_label: "Người dùng".to_string(),
        secondary_label: Some("Tương tác chuyến".to_string()),
        items: cohort_items,
        width: 540,
        height: 220,
    });

    let content_gaps: Vec<ContentGapView> = gaps
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(|g| ContentGapView {
            query: g
                .get("query")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            searches: g.get("searches").and_then(Value::as_i64).unwrap_or(0),
            avg_results: format!(
                "{:.1}",
                g.get("avgResults").and_then(Value::as_f64).unwrap_or(0.0)
            ),
        })
        .collect();

    render_html(AnalyticsTemplate {
        active_nav: "analytics",
        deployment_mode: mode_display_label(&state.config.admin_deployment_mode),
        actor_email: actor.email,
        web_app_url: state.config.web_app_url.trim_end_matches('/').to_string(),
        pending_moderation: pending_mod,
        unanswered_feedback: unanswered_fb,
        range: q.range,
        group_by: q.group_by,
        trips_created: format_int(trip_events_sum),
        place_views: format_int(place_events_sum),
        public_trips: format_int(public_trips.unwrap_or(0)),
        funnel_conversion_pct: conv_pct,
        sparkline_svg,
        trends_svg,
        funnel_svg,
        donut_svg,
        regions_svg,
        heatmap_svg,
        cohort_svg,
        content_gaps,
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditPageQuery {
    pub action: Option<String>,
    pub target_type: Option<String>,
}

/// `GET /audit`
pub async fn audit_page(headers: HeaderMap, Query(q): Query<AuditPageQuery>) -> Response {
    let state = get_state().await;
    let actor = match require_page_actor(&state, &headers, true).await {
        Ok(a) => a,
        Err(r) => return r,
    };

    let action_f = q.action.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let target_f = q
        .target_type
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let action_like = action_f.map(|s| format!("%{s}%"));
    let target_like = target_f.map(|s| format!("%{s}%"));
    let ((pending_mod, unanswered_fb), rows) = tokio::join!(
        fetch_nav_counts(&state),
        sqlx::query(
            r#"
            SELECT user_id, action, resource_type, resource_id, outcome, app_scope, created_at
            FROM audit_log
            WHERE ($1::text IS NULL OR action ILIKE $1)
              AND ($2::text IS NULL OR resource_type ILIKE $2)
            ORDER BY created_at DESC
            LIMIT 100
            "#,
        )
        .bind(action_like.as_deref())
        .bind(target_like.as_deref())
        .fetch_all(state.pool()),
    );

    let items = rows
        .unwrap_or_default()
        .into_iter()
        .map(|r| {
            let created: DateTime<Utc> = r.try_get("created_at").unwrap_or_else(|_| Utc::now());
            let outcome = r.try_get::<String, _>("outcome").unwrap_or_default();
            let scope = r.try_get::<String, _>("app_scope").unwrap_or_default();
            AuditRowView {
                created_at: created.format("%Y-%m-%d %H:%M").to_string(),
                actor_id: r
                    .try_get::<Option<String>, _>("user_id")
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| "system".to_string()),
                action: r.try_get::<String, _>("action").unwrap_or_default(),
                target_type: r.try_get::<String, _>("resource_type").unwrap_or_default(),
                target_id: r
                    .try_get::<Option<String>, _>("resource_id")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                metadata: format!("{scope} · {outcome}"),
            }
        })
        .collect();

    render_html(AuditTemplate {
        active_nav: "audit",
        deployment_mode: mode_display_label(&state.config.admin_deployment_mode),
        actor_email: actor.email,
        web_app_url: state.config.web_app_url.trim_end_matches('/').to_string(),
        pending_moderation: pending_mod,
        unanswered_feedback: unanswered_fb,
        filter_action: action_f.unwrap_or("").to_string(),
        filter_target_type: target_f.unwrap_or("").to_string(),
        items,
    })
}

#[derive(Deserialize)]
pub struct FeedbackPageQuery {
    pub status: Option<String>,
    pub priority: Option<String>,
}

fn fb_status_vi(status: &str) -> &'static str {
    match status {
        "new" => "Mới tiếp nhận",
        "triaged" => "Đã phân loại",
        "in_progress" => "Đang xử lý",
        "waiting_user" => "Chờ người dùng",
        "answered" => "Đã trả lời",
        "closed" => "Đã đóng",
        "spam" => "Spam",
        _ => "Khác",
    }
}

/// `GET /feedback`
pub async fn feedback_page(headers: HeaderMap, Query(q): Query<FeedbackPageQuery>) -> Response {
    let state = get_state().await;
    let actor = match require_page_actor(&state, &headers, false).await {
        Ok(a) => a,
        Err(r) => return r,
    };

    let status_f = q.status.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let prio_f = q
        .priority
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let now = Utc::now();

    let ((pending_mod, unanswered_fb), metrics_res, rows_res) = tokio::join!(
        fetch_nav_counts(&state),
        query_feedback_metrics(state.pool(), 30),
        sqlx::query(
            r#"
            SELECT id, ticket_code, type, status, priority, category, subject, page_path,
                   sla_due_at, first_response_at
            FROM feedback_tickets
            WHERE ($1::text IS NULL OR status = $1)
              AND ($2::text IS NULL OR priority = $2)
            ORDER BY created_at DESC
            LIMIT 80
            "#,
        )
        .bind(status_f)
        .bind(prio_f)
        .fetch_all(state.pool()),
    );

    let metrics = metrics_res.unwrap_or_default();
    let tickets: Vec<FeedbackRowView> = rows_res
        .unwrap_or_default()
        .into_iter()
        .map(|r| {
            let status: String = r.try_get("status").unwrap_or_else(|_| "new".to_string());
            let sla_due: DateTime<Utc> = r.try_get("sla_due_at").unwrap_or(now);
            let first_resp: Option<DateTime<Utc>> = r.try_get("first_response_at").ok().flatten();
            let is_open = matches!(
                status.as_str(),
                "new" | "triaged" | "in_progress" | "waiting_user"
            );
            let sla_breached = is_open && first_resp.is_none() && sla_due < now;
            FeedbackRowView {
                id: r.try_get::<String, _>("id").unwrap_or_default(),
                ticket_code: r.try_get::<String, _>("ticket_code").unwrap_or_default(),
                fb_type: r.try_get::<String, _>("type").unwrap_or_default(),
                status_label: fb_status_vi(&status),
                priority: r.try_get::<String, _>("priority").unwrap_or_default(),
                category: r.try_get::<String, _>("category").unwrap_or_default(),
                subject: r.try_get::<String, _>("subject").unwrap_or_default(),
                page_path: r.try_get::<String, _>("page_path").unwrap_or_default(),
                sla_breached,
            }
        })
        .collect();

    render_html(FeedbackTemplate {
        active_nav: "feedback",
        deployment_mode: mode_display_label(&state.config.admin_deployment_mode),
        actor_email: actor.email,
        web_app_url: state.config.web_app_url.trim_end_matches('/').to_string(),
        pending_moderation: pending_mod,
        unanswered_feedback: unanswered_fb,
        filter_status: status_f.unwrap_or("").to_string(),
        filter_priority: prio_f.unwrap_or("").to_string(),
        open_count: metrics
            .get("openCount")
            .and_then(Value::as_i64)
            .unwrap_or(0),
        sla_breached_count: metrics
            .get("slaBreachedCount")
            .and_then(Value::as_i64)
            .unwrap_or(0),
        answered_count: metrics
            .get("answeredCount")
            .and_then(Value::as_i64)
            .unwrap_or(0),
        tickets,
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModerationPageQuery {
    pub status: Option<String>,
    pub target_type: Option<String>,
}

/// `GET /moderation`
pub async fn moderation_page(headers: HeaderMap, Query(q): Query<ModerationPageQuery>) -> Response {
    let state = get_state().await;
    let actor = match require_page_actor(&state, &headers, false).await {
        Ok(a) => a,
        Err(r) => return r,
    };

    let status_f = q
        .status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("pending_review");
    let target_f = q
        .target_type
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("all");

    let ((pending_mod, unanswered_fb), post_rows, place_rows) = tokio::join!(
        fetch_nav_counts(&state),
        sqlx::query(
            r#"
            SELECT p.id, p.title, p.status, COALESCE(u.display_name, u.email::text, p.author_id) AS author_label, p.created_at
            FROM posts p
            LEFT JOIN users u ON u.id = p.author_id
            WHERE p.deleted_at IS NULL AND p.status = $1
            ORDER BY p.created_at DESC
            LIMIT 40
            "#,
        )
        .bind(status_f)
        .fetch_all(state.pool()),
        sqlx::query(
            r#"
            SELECT pc.id, COALESCE(pl.name, pc.place_id) AS title, pc.status, pc.updated_at
            FROM place_content pc
            LEFT JOIN places pl ON pl.id = pc.place_id
            WHERE pc.status = $1
            ORDER BY pc.updated_at DESC
            LIMIT 40
            "#,
        )
        .bind(status_f)
        .fetch_all(state.pool()),
    );

    let mut items = Vec::new();
    if target_f == "all" || target_f == "post" {
        for r in post_rows.unwrap_or_default() {
            let created: DateTime<Utc> = r.try_get("created_at").unwrap_or_else(|_| Utc::now());
            items.push(ModerationRowView {
                id: r.try_get::<String, _>("id").unwrap_or_default(),
                target_type: "post".to_string(),
                title: r.try_get::<String, _>("title").unwrap_or_default(),
                status: r.try_get::<String, _>("status").unwrap_or_default(),
                author_label: r.try_get::<String, _>("author_label").unwrap_or_default(),
                created_at: created.format("%Y-%m-%d %H:%M").to_string(),
            });
        }
    }
    if target_f == "all" || target_f == "place_content" {
        for r in place_rows.unwrap_or_default() {
            let updated: DateTime<Utc> = r.try_get("updated_at").unwrap_or_else(|_| Utc::now());
            items.push(ModerationRowView {
                id: r.try_get::<String, _>("id").unwrap_or_default(),
                target_type: "place_content".to_string(),
                title: r.try_get::<String, _>("title").unwrap_or_default(),
                status: r.try_get::<String, _>("status").unwrap_or_default(),
                author_label: "Hệ thống / Biên tập".to_string(),
                created_at: updated.format("%Y-%m-%d %H:%M").to_string(),
            });
        }
    }

    render_html(ModerationTemplate {
        active_nav: "moderation",
        deployment_mode: mode_display_label(&state.config.admin_deployment_mode),
        actor_email: actor.email,
        web_app_url: state.config.web_app_url.trim_end_matches('/').to_string(),
        pending_moderation: pending_mod,
        unanswered_feedback: unanswered_fb,
        filter_status: status_f.to_string(),
        filter_target_type: target_f.to_string(),
        items,
    })
}

#[derive(Deserialize)]
pub struct UsersPageQuery {
    pub q: Option<String>,
    pub role: Option<String>,
}

/// `GET /users`
pub async fn users_page(headers: HeaderMap, Query(q): Query<UsersPageQuery>) -> Response {
    let state = get_state().await;
    let actor = match require_page_actor(&state, &headers, true).await {
        Ok(a) => a,
        Err(r) => return r,
    };

    let q_str = q.q.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let role_str = q.role.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let q_pattern = q_str.map(|s| format!("%{s}%"));

    let ((pending_mod, unanswered_fb), stats_row, user_rows) = tokio::join!(
        fetch_nav_counts(&state),
        sqlx::query(
            r#"
            SELECT
                count(*)::bigint AS total,
                count(*) FILTER (WHERE role = 'admin')::bigint AS admins,
                count(*) FILTER (WHERE role = 'moderator')::bigint AS mods,
                count(*) FILTER (WHERE email_verified_at IS NOT NULL)::bigint AS verified
            FROM users
            WHERE deleted_at IS NULL
            "#,
        )
        .fetch_one(state.pool()),
        sqlx::query(
            r#"
            SELECT id, email::text AS email, display_name, role, email_verified_at, created_at
            FROM users
            WHERE deleted_at IS NULL
              AND ($1::text IS NULL OR (email::text ILIKE $1 OR display_name ILIKE $1 OR username ILIKE $1))
              AND ($2::text IS NULL OR role = $2)
            ORDER BY created_at DESC
            LIMIT 100
            "#,
        )
        .bind(q_pattern.as_deref())
        .bind(role_str)
        .fetch_all(state.pool()),
    );

    let (total_users, admin_count, moderator_count, verified_count) = match stats_row {
        Ok(r) => (
            r.try_get::<i64, _>("total").unwrap_or(0),
            r.try_get::<i64, _>("admins").unwrap_or(0),
            r.try_get::<i64, _>("mods").unwrap_or(0),
            r.try_get::<i64, _>("verified").unwrap_or(0),
        ),
        Err(_) => (0, 0, 0, 0),
    };

    let users = user_rows
        .unwrap_or_default()
        .into_iter()
        .map(|r| {
            let verified: Option<DateTime<Utc>> = r.try_get("email_verified_at").ok().flatten();
            let created: DateTime<Utc> = r.try_get("created_at").unwrap_or_else(|_| Utc::now());
            UserRowView {
                id: r.try_get::<String, _>("id").unwrap_or_default(),
                email: r.try_get::<String, _>("email").unwrap_or_default(),
                display_name: r.try_get::<String, _>("display_name").unwrap_or_default(),
                role: r.try_get::<String, _>("role").unwrap_or_default(),
                email_verified: verified.is_some(),
                created_at: created.format("%Y-%m-%d").to_string(),
            }
        })
        .collect();

    render_html(UsersTemplate {
        active_nav: "users",
        deployment_mode: mode_display_label(&state.config.admin_deployment_mode),
        actor_email: actor.email,
        web_app_url: state.config.web_app_url.trim_end_matches('/').to_string(),
        pending_moderation: pending_mod,
        unanswered_feedback: unanswered_fb,
        filter_q: q_str.unwrap_or("").to_string(),
        filter_role: role_str.unwrap_or("").to_string(),
        total_users,
        admin_count,
        moderator_count,
        verified_count,
        users,
    })
}

/// `GET /login`
pub async fn login_page() -> Response {
    let state = get_state().await;
    let mode = validate_admin_startup_security()
        .map(|c| c.mode)
        .unwrap_or(AdminDeploymentMode::Loopback);
    let is_cf_access = mode == AdminDeploymentMode::CloudflareAccess;
    let is_session_handoff = mode == AdminDeploymentMode::SessionHandoff;

    render_html(LoginTemplate {
        is_cf_access,
        is_session_handoff,
        mode_label: mode_display_label(mode.as_str()),
        web_app_url: state.config.web_app_url.trim_end_matches('/').to_string(),
    })
}

#[derive(Deserialize)]
pub struct HandoffPageQuery {
    pub token: Option<String>,
}

/// `GET /auth/handoff`
pub async fn handoff_page(Query(q): Query<HandoffPageQuery>) -> Response {
    let state = get_state().await;
    let clean_token = q.token.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let has_token = clean_token.is_some();
    let token = clean_token.unwrap_or("").to_string();

    render_html(HandoffTemplate {
        has_token,
        token,
        web_app_url: state.config.web_app_url.trim_end_matches('/').to_string(),
    })
}

// ============================================================================
// Router
// ============================================================================

/// Builds the Axum router serving all 8 Admin Askama SSR pages.
pub fn ui_router() -> Router {
    Router::new()
        .route("/", get(overview_page))
        .route("/analytics", get(analytics_page))
        .route("/audit", get(audit_page))
        .route("/feedback", get(feedback_page))
        .route("/moderation", get(moderation_page))
        .route("/users", get(users_page))
        .route("/login", get(login_page))
        .route("/auth/handoff", get(handoff_page))
}
