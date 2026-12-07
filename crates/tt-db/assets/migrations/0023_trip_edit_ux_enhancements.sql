-- Migration 0023: Trip Edit UX Enhancements (PLAN-036)
-- Idempotent for both PGlite embedded Postgres and standalone PostgreSQL 16.

ALTER TABLE "days" ADD COLUMN IF NOT EXISTS "date" text;
--> statement-breakpoint
ALTER TABLE "stops" ADD COLUMN IF NOT EXISTS "category" text;
--> statement-breakpoint
ALTER TABLE "stops" ADD COLUMN IF NOT EXISTS "map_url" text;
--> statement-breakpoint
ALTER TABLE "stops" ADD COLUMN IF NOT EXISTS "origin_name" text;
--> statement-breakpoint
ALTER TABLE "stops" ADD COLUMN IF NOT EXISTS "origin_map_url" text;
--> statement-breakpoint
ALTER TABLE "stops" ADD COLUMN IF NOT EXISTS "origin_lat" double precision;
--> statement-breakpoint
ALTER TABLE "stops" ADD COLUMN IF NOT EXISTS "origin_lng" double precision;
--> statement-breakpoint
ALTER TABLE "stops" ADD COLUMN IF NOT EXISTS "destination_name" text;
--> statement-breakpoint
ALTER TABLE "stops" ADD COLUMN IF NOT EXISTS "transport_mode" text;
--> statement-breakpoint
ALTER TABLE "stops" ADD COLUMN IF NOT EXISTS "photo_tips" text;
--> statement-breakpoint
ALTER TABLE "stops" ADD COLUMN IF NOT EXISTS "trend_idea" text;
--> statement-breakpoint
ALTER TABLE "stops" ADD COLUMN IF NOT EXISTS "reference_url" text;
--> statement-breakpoint
ALTER TABLE "stops" ADD COLUMN IF NOT EXISTS "personal_review" text;
--> statement-breakpoint
ALTER TABLE "stops" ADD COLUMN IF NOT EXISTS "personal_rating" integer;
