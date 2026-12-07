CREATE TABLE IF NOT EXISTS "system_meta" (
  "key" text PRIMARY KEY NOT NULL,
  "value" text NOT NULL,
  "updated_at" timestamp with time zone DEFAULT now() NOT NULL
);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "stops_place_id_idx"
  ON "stops" ("place_id")
  WHERE "place_id" IS NOT NULL;
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "places_scope_active_sort_idx"
  ON "places" ("scope", "is_active", "hot" DESC, "area", "name", "id");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "places_scope_active_region_sort_idx"
  ON "places" ("scope", "is_active", "region_id", "hot" DESC, "area", "name", "id");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "places_geo_active_idx"
  ON "places" ("lat", "lng")
  WHERE "scope" IN ('system', 'public') AND "is_active" = true AND "lat" IS NOT NULL AND "lng" IS NOT NULL;
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "trips_visibility_active_idx"
  ON "trips" ("visibility")
  WHERE "deleted_at" IS NULL;
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "trips_reminder_scan_idx"
  ON "trips" ("status", "is_curated_benchmark")
  WHERE "deleted_at" IS NULL;
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "analytics_daily_metrics_updated_at_idx"
  ON "analytics_daily_metrics" ("updated_at" DESC);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "posts_author_status_active_idx"
  ON "posts" ("author_id", "status")
  WHERE "deleted_at" IS NULL;
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "post_comments_author_created_idx"
  ON "post_comments" ("author_id", "created_at" DESC);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "ugc_reports_reporter_created_idx"
  ON "ugc_reports" ("reporter_id", "created_at" DESC);
