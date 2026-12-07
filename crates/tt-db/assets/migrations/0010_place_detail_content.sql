CREATE TABLE IF NOT EXISTS "place_content" (
	"place_id" text PRIMARY KEY NOT NULL REFERENCES "places"("id") ON DELETE cascade,
	"status" text DEFAULT 'draft' NOT NULL,
	"version" integer DEFAULT 1 NOT NULL,
	"body_mdx" text DEFAULT '' NOT NULL,
	"summary" text,
	"hero_image_url" text,
	"run_id" text,
	"published_at" timestamp with time zone,
	"created_at" timestamp with time zone DEFAULT now() NOT NULL,
	"updated_at" timestamp with time zone DEFAULT now() NOT NULL
);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "place_content_status_idx" ON "place_content" USING btree ("status");
--> statement-breakpoint
CREATE TABLE IF NOT EXISTS "place_sources" (
	"id" text PRIMARY KEY NOT NULL,
	"place_id" text NOT NULL REFERENCES "places"("id") ON DELETE cascade,
	"kind" text NOT NULL,
	"url" text NOT NULL,
	"title" text NOT NULL,
	"license" text,
	"fetched_at" timestamp with time zone DEFAULT now() NOT NULL,
	"expires_at" timestamp with time zone,
	"content_hash" text
);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "place_sources_place_id_idx" ON "place_sources" USING btree ("place_id");
--> statement-breakpoint
CREATE TABLE IF NOT EXISTS "place_facts" (
	"id" text PRIMARY KEY NOT NULL,
	"place_id" text NOT NULL REFERENCES "places"("id") ON DELETE cascade,
	"key" text NOT NULL,
	"value_json" jsonb NOT NULL,
	"source_id" text REFERENCES "place_sources"("id") ON DELETE set null,
	"confidence" double precision,
	"verified_at" timestamp with time zone
);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "place_facts_place_id_idx" ON "place_facts" USING btree ("place_id");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "place_facts_source_id_idx" ON "place_facts" USING btree ("source_id");
--> statement-breakpoint
CREATE TABLE IF NOT EXISTS "place_history_events" (
	"id" text PRIMARY KEY NOT NULL,
	"place_id" text NOT NULL REFERENCES "places"("id") ON DELETE cascade,
	"date_text" text NOT NULL,
	"title" text NOT NULL,
	"description" text NOT NULL,
	"source_id" text REFERENCES "place_sources"("id") ON DELETE set null,
	"order_index" integer DEFAULT 0 NOT NULL
);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "place_history_events_place_id_idx" ON "place_history_events" USING btree ("place_id");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "place_history_events_source_id_idx" ON "place_history_events" USING btree ("source_id");
--> statement-breakpoint
CREATE TABLE IF NOT EXISTS "place_media_links" (
	"id" text PRIMARY KEY NOT NULL,
	"place_id" text NOT NULL REFERENCES "places"("id") ON DELETE cascade,
	"platform" text NOT NULL,
	"url" text NOT NULL,
	"title" text NOT NULL,
	"added_by" text REFERENCES "users"("id") ON DELETE set null,
	"status" text DEFAULT 'approved' NOT NULL,
	"created_at" timestamp with time zone DEFAULT now() NOT NULL
);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "place_media_links_place_id_idx" ON "place_media_links" USING btree ("place_id");
--> statement-breakpoint
CREATE TABLE IF NOT EXISTS "place_review_digest" (
	"place_id" text PRIMARY KEY NOT NULL REFERENCES "places"("id") ON DELETE cascade,
	"pros" jsonb NOT NULL,
	"cons" jsonb NOT NULL,
	"tips" jsonb NOT NULL,
	"source_ids" jsonb NOT NULL,
	"model_id" text,
	"run_id" text,
	"generated_at" timestamp with time zone DEFAULT now() NOT NULL
);
--> statement-breakpoint
CREATE UNIQUE INDEX IF NOT EXISTS "place_reviews_place_author_uidx" ON "place_reviews" USING btree ("place_id", "author_id");
