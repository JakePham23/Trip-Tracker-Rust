//! Embedded SQL migrations matching `apps/web/src/server/db/migrations/` (`0000`..`0028`, skipping `0017`).

use sqlx::PgPool;

use crate::DbError;

pub struct MigrationEntry {
    pub tag: &'static str,
    pub sql: &'static str,
}

pub const MIGRATIONS: &[MigrationEntry] = &[
    MigrationEntry {
        tag: "0000_enable_extensions",
        sql: include_str!("../assets/migrations/0000_enable_extensions.sql"),
    },
    MigrationEntry {
        tag: "0001_auth_tables",
        sql: include_str!("../assets/migrations/0001_auth_tables.sql"),
    },
    MigrationEntry {
        tag: "0002_core_domain",
        sql: include_str!("../assets/migrations/0002_core_domain.sql"),
    },
    MigrationEntry {
        tag: "0003_sharing_realtime",
        sql: include_str!("../assets/migrations/0003_sharing_realtime.sql"),
    },
    MigrationEntry {
        tag: "0004_notifications_push",
        sql: include_str!("../assets/migrations/0004_notifications_push.sql"),
    },
    MigrationEntry {
        tag: "0005_proposals_versions",
        sql: include_str!("../assets/migrations/0005_proposals_versions.sql"),
    },
    MigrationEntry {
        tag: "0006_expenses_checklists",
        sql: include_str!("../assets/migrations/0006_expenses_checklists.sql"),
    },
    MigrationEntry {
        tag: "0007_photos_media",
        sql: include_str!("../assets/migrations/0007_photos_media.sql"),
    },
    MigrationEntry {
        tag: "0008_blog_explore_ugc",
        sql: include_str!("../assets/migrations/0008_blog_explore_ugc.sql"),
    },
    MigrationEntry {
        tag: "0009_trip_map_route_legs",
        sql: include_str!("../assets/migrations/0009_trip_map_route_legs.sql"),
    },
    MigrationEntry {
        tag: "0010_place_detail_content",
        sql: include_str!("../assets/migrations/0010_place_detail_content.sql"),
    },
    MigrationEntry {
        tag: "0011_content_pipeline_runs_and_jobs",
        sql: include_str!("../assets/migrations/0011_content_pipeline_runs_and_jobs.sql"),
    },
    MigrationEntry {
        tag: "0012_recommendations_events_and_similarity",
        sql: include_str!("../assets/migrations/0012_recommendations_events_and_similarity.sql"),
    },
    MigrationEntry {
        tag: "0013_authz_moderation_audit",
        sql: include_str!("../assets/migrations/0013_authz_moderation_audit.sql"),
    },
    MigrationEntry {
        tag: "0014_scale_search_indexes_pagination",
        sql: include_str!("../assets/migrations/0014_scale_search_indexes_pagination.sql"),
    },
    MigrationEntry {
        tag: "0015_tags_taxonomy_and_place_tags",
        sql: include_str!("../assets/migrations/0015_tags_taxonomy_and_place_tags.sql"),
    },
    MigrationEntry {
        tag: "0016_place_likes_and_history",
        sql: include_str!("../assets/migrations/0016_place_likes_and_history.sql"),
    },
    MigrationEntry {
        tag: "0018_admin_app_sessions_and_audit",
        sql: include_str!("../assets/migrations/0018_admin_app_sessions_and_audit.sql"),
    },
    MigrationEntry {
        tag: "0019_feedback_tickets_and_replies",
        sql: include_str!("../assets/migrations/0019_feedback_tickets_and_replies.sql"),
    },
    MigrationEntry {
        tag: "0020_explore_posts_and_trip_purposes",
        sql: include_str!("../assets/migrations/0020_explore_posts_and_trip_purposes.sql"),
    },
    MigrationEntry {
        tag: "0021_curated_benchmark_trips",
        sql: include_str!("../assets/migrations/0021_curated_benchmark_trips.sql"),
    },
    MigrationEntry {
        tag: "0022_web_analytics_events_and_rollups",
        sql: include_str!("../assets/migrations/0022_web_analytics_events_and_rollups.sql"),
    },
    MigrationEntry {
        tag: "0023_trip_edit_ux_enhancements",
        sql: include_str!("../assets/migrations/0023_trip_edit_ux_enhancements.sql"),
    },
    MigrationEntry {
        tag: "0024_performance_indexes_and_meta",
        sql: include_str!("../assets/migrations/0024_performance_indexes_and_meta.sql"),
    },
    MigrationEntry {
        tag: "0025_admin_performance_indexes",
        sql: include_str!("../assets/migrations/0025_admin_performance_indexes.sql"),
    },
    MigrationEntry {
        tag: "0026_moderation_diff_legal_consent",
        sql: include_str!("../assets/migrations/0026_moderation_diff_legal_consent.sql"),
    },
    MigrationEntry {
        tag: "0027_rate_limits_cleanup_idx",
        sql: include_str!("../assets/migrations/0027_rate_limits_cleanup_idx.sql"),
    },
    MigrationEntry {
        tag: "0028_share_link_reusable_tokens",
        sql: include_str!("../assets/migrations/0028_share_link_reusable_tokens.sql"),
    },
];

pub async fn run_all(pool: &PgPool) -> Result<usize, DbError> {
    sqlx::raw_sql(
        "CREATE SCHEMA IF NOT EXISTS rust_tt;\n\
         CREATE TABLE IF NOT EXISTS rust_tt.migrations (\n\
           tag TEXT PRIMARY KEY,\n\
           applied_at TIMESTAMPTZ NOT NULL DEFAULT NOW()\n\
         );",
    )
    .execute(pool)
    .await?;

    let mut applied = 0usize;
    for entry in MIGRATIONS {
        let tag = entry.tag;
        let sql = entry.sql;
        let already: Option<String> =
            sqlx::query_scalar("SELECT tag FROM rust_tt.migrations WHERE tag = $1")
                .bind(tag)
                .fetch_optional(pool)
                .await?;
        if already.is_some() {
            continue;
        }
        sqlx::raw_sql(sql)
            .execute(pool)
            .await
            .map_err(|e| DbError::Migration {
                file: tag,
                message: e.to_string(),
            })?;
        sqlx::query("INSERT INTO rust_tt.migrations (tag) VALUES ($1)")
            .bind(tag)
            .execute(pool)
            .await?;
        applied += 1;
    }

    Ok(applied)
}
