CREATE INDEX IF NOT EXISTS "analytics_daily_metrics_region_date_idx"
  ON "analytics_daily_metrics" ("region_key", "metric_date");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "posts_moderation_queue_idx"
  ON "posts" ("updated_at" DESC)
  WHERE "deleted_at" IS NULL AND "status" IN ('pending_review', 'approved');
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "place_content_moderation_queue_idx"
  ON "place_content" ("updated_at" DESC)
  WHERE "status" IN ('pending_review', 'approved');
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "ugc_reports_open_created_idx"
  ON "ugc_reports" ("created_at" DESC)
  WHERE "status" = 'open';
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "users_active_created_at_idx"
  ON "users" ("created_at" DESC)
  WHERE "deleted_at" IS NULL;
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "feedback_tickets_created_at_idx"
  ON "feedback_tickets" ("created_at" DESC);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "feedback_tickets_open_sla_idx"
  ON "feedback_tickets" ("sla_due_at")
  WHERE "status" NOT IN ('closed', 'spam', 'duplicate');
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "audit_log_outcome_scope_created_idx"
  ON "audit_log" ("created_at" DESC, "outcome", "app_scope");
