ALTER TABLE "users" ADD COLUMN IF NOT EXISTS "analytics_consent_version" text;
--> statement-breakpoint
ALTER TABLE "users" ADD COLUMN IF NOT EXISTS "analytics_consent_updated_at" timestamp with time zone;
--> statement-breakpoint
ALTER TABLE "user_event_consents" ADD COLUMN IF NOT EXISTS "consent_version" text DEFAULT 'v1.0' NOT NULL;
--> statement-breakpoint
CREATE TABLE IF NOT EXISTS "analytics_daily_salts" (
  "salt_date" date PRIMARY KEY NOT NULL,
  "salt_hex" text NOT NULL,
  "created_at" timestamp with time zone DEFAULT now() NOT NULL
);
--> statement-breakpoint
CREATE TABLE IF NOT EXISTS "web_analytics_events" (
  "id" text PRIMARY KEY NOT NULL,
  "occurred_at" timestamp with time zone DEFAULT now() NOT NULL,
  "user_id" text REFERENCES "public"."users"("id") ON DELETE cascade,
  "session_bucket" text NOT NULL,
  "domain" text NOT NULL,
  "event_name" text NOT NULL,
  "target_type" text NOT NULL,
  "target_id" text,
  "region_id" text,
  "purpose" text,
  "normalized_query" text,
  "dwell_ms" integer,
  "metadata" jsonb DEFAULT '{}'::jsonb NOT NULL
);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "web_analytics_events_occurred_idx" ON "web_analytics_events" USING btree ("occurred_at");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "web_analytics_events_user_idx" ON "web_analytics_events" USING btree ("user_id", "occurred_at");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "web_analytics_events_domain_event_idx" ON "web_analytics_events" USING btree ("domain", "event_name", "occurred_at");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "web_analytics_events_target_idx" ON "web_analytics_events" USING btree ("target_type", "target_id", "occurred_at");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "web_analytics_events_purpose_idx" ON "web_analytics_events" USING btree ("purpose", "occurred_at");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "web_analytics_events_empty_query_idx" ON "web_analytics_events" USING btree ("normalized_query", "occurred_at");
--> statement-breakpoint
CREATE TABLE IF NOT EXISTS "analytics_daily_metrics" (
  "metric_date" date NOT NULL,
  "domain" text NOT NULL,
  "event_name" text NOT NULL,
  "region_key" text DEFAULT '__all__' NOT NULL,
  "purpose_key" text DEFAULT '__all__' NOT NULL,
  "event_count" integer DEFAULT 0 NOT NULL,
  "unique_users" integer DEFAULT 0 NOT NULL,
  "unique_sessions" integer DEFAULT 0 NOT NULL,
  "total_dwell_ms" bigint DEFAULT 0 NOT NULL,
  "updated_at" timestamp with time zone DEFAULT now() NOT NULL,
  CONSTRAINT "analytics_daily_metrics_pk" PRIMARY KEY ("metric_date", "domain", "event_name", "region_key", "purpose_key")
);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "analytics_daily_metrics_date_domain_idx" ON "analytics_daily_metrics" USING btree ("metric_date", "domain");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "analytics_daily_metrics_purpose_idx" ON "analytics_daily_metrics" USING btree ("purpose_key", "metric_date");
--> statement-breakpoint
CREATE TABLE IF NOT EXISTS "analytics_entity_rollups" (
  "metric_date" date NOT NULL,
  "entity_type" text NOT NULL,
  "entity_id" text NOT NULL,
  "purpose_key" text DEFAULT '__all__' NOT NULL,
  "entity_label" text NOT NULL,
  "region_id" text,
  "views_count" integer DEFAULT 0 NOT NULL,
  "saves_count" integer DEFAULT 0 NOT NULL,
  "adds_count" integer DEFAULT 0 NOT NULL,
  "forks_count" integer DEFAULT 0 NOT NULL,
  "empty_search_count" integer DEFAULT 0 NOT NULL,
  "unique_users" integer DEFAULT 0 NOT NULL,
  "updated_at" timestamp with time zone DEFAULT now() NOT NULL,
  CONSTRAINT "analytics_entity_rollups_pk" PRIMARY KEY ("metric_date", "entity_type", "entity_id", "purpose_key")
);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "analytics_entity_rollups_type_date_idx" ON "analytics_entity_rollups" USING btree ("entity_type", "metric_date");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "analytics_entity_rollups_region_idx" ON "analytics_entity_rollups" USING btree ("region_id", "metric_date");
