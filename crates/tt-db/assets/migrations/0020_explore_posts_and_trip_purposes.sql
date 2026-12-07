-- 0020_explore_posts_and_trip_purposes.sql (Milestone 2 / SPEC-010-w1 / PLAN-038-w1)
-- Compatible with PGlite and PostgreSQL 16. Idempotent DDL with statement breakpoints.

ALTER TABLE "trips"
  ADD COLUMN IF NOT EXISTS "purpose" text;
--> statement-breakpoint
DO $$
BEGIN
  IF NOT EXISTS (
    SELECT 1 FROM pg_constraint WHERE conname = 'trips_purpose_check'
  ) THEN
    ALTER TABLE "trips"
      ADD CONSTRAINT "trips_purpose_check"
      CHECK ("purpose" IS NULL OR "purpose" IN ('resort', 'backpacking', 'group_hangout', 'sightseeing'));
  END IF;
END $$;
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "trips_purpose_idx"
  ON "trips" ("purpose")
  WHERE "deleted_at" IS NULL;
--> statement-breakpoint

ALTER TABLE "posts"
  ADD COLUMN IF NOT EXISTS "post_kind" text NOT NULL DEFAULT 'place_story',
  ADD COLUMN IF NOT EXISTS "purpose" text,
  ADD COLUMN IF NOT EXISTS "primary_place_id" text REFERENCES "places"("id") ON DELETE SET NULL,
  ADD COLUMN IF NOT EXISTS "duration_days" integer,
  ADD COLUMN IF NOT EXISTS "budget_min_vnd" integer,
  ADD COLUMN IF NOT EXISTS "budget_max_vnd" integer,
  ADD COLUMN IF NOT EXISTS "structured_meta" jsonb NOT NULL DEFAULT '{}'::jsonb,
  ADD COLUMN IF NOT EXISTS "hot_score" integer NOT NULL DEFAULT 0,
  ADD COLUMN IF NOT EXISTS "is_flagged_high_priority" boolean NOT NULL DEFAULT false,
  ADD COLUMN IF NOT EXISTS "body_sha256" text,
  ADD COLUMN IF NOT EXISTS "quarantined_at" timestamp with time zone;
--> statement-breakpoint
DO $$
BEGIN
  IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'posts_post_kind_check') THEN
    ALTER TABLE "posts"
      ADD CONSTRAINT "posts_post_kind_check"
      CHECK ("post_kind" IN ('trip_share', 'place_story'));
  END IF;
  IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'posts_purpose_check') THEN
    ALTER TABLE "posts"
      ADD CONSTRAINT "posts_purpose_check"
      CHECK ("purpose" IS NULL OR "purpose" IN ('resort', 'backpacking', 'group_hangout', 'sightseeing'));
  END IF;
  IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'posts_duration_days_check') THEN
    ALTER TABLE "posts"
      ADD CONSTRAINT "posts_duration_days_check"
      CHECK ("duration_days" IS NULL OR ("duration_days" >= 1 AND "duration_days" <= 30));
  END IF;
  IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'posts_budget_range_check') THEN
    ALTER TABLE "posts"
      ADD CONSTRAINT "posts_budget_range_check"
      CHECK ("budget_min_vnd" IS NULL OR "budget_max_vnd" IS NULL OR "budget_min_vnd" <= "budget_max_vnd");
  END IF;
END $$;
--> statement-breakpoint

ALTER TABLE "post_places"
  ADD COLUMN IF NOT EXISTS "sort_order" integer NOT NULL DEFAULT 0,
  ADD COLUMN IF NOT EXISTS "is_primary" boolean NOT NULL DEFAULT false;
--> statement-breakpoint
CREATE UNIQUE INDEX IF NOT EXISTS "post_places_one_primary_uidx"
  ON "post_places" ("post_id")
  WHERE "is_primary" = true;
--> statement-breakpoint

UPDATE "posts"
SET "post_kind" = 'trip_share'
WHERE "trip_id" IS NOT NULL;
--> statement-breakpoint
UPDATE "posts"
SET "hot_score" = ("likes_count" * 3 + "bookmarks_count" * 2 + "comments_count" * 2)
WHERE "hot_score" = 0;
--> statement-breakpoint
UPDATE "posts" p
SET "primary_place_id" = sub."place_id"
FROM (
  SELECT DISTINCT ON ("post_id") "post_id", "place_id"
  FROM "post_places"
  ORDER BY "post_id", "sort_order" ASC, "place_id" ASC
) AS sub
WHERE p."id" = sub."post_id"
  AND p."post_kind" = 'place_story'
  AND p."primary_place_id" IS NULL;
--> statement-breakpoint

CREATE INDEX IF NOT EXISTS "posts_explore_newest_keyset_idx"
  ON "posts" ("post_kind", "published_at" DESC, "id" DESC)
  WHERE "status" = 'published' AND "visibility" = 'public' AND "deleted_at" IS NULL AND "quarantined_at" IS NULL;
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "posts_explore_hot_keyset_idx"
  ON "posts" ("hot_score" DESC, "published_at" DESC, "id" DESC)
  WHERE "status" = 'published' AND "visibility" = 'public' AND "deleted_at" IS NULL AND "quarantined_at" IS NULL;
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "posts_explore_purpose_region_idx"
  ON "posts" ("purpose", "region_id", "published_at" DESC, "id" DESC)
  WHERE "status" = 'published' AND "visibility" = 'public' AND "deleted_at" IS NULL AND "quarantined_at" IS NULL;
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "posts_author_body_sha256_created_idx"
  ON "posts" ("author_id", "body_sha256", "created_at" DESC)
  WHERE "deleted_at" IS NULL AND "body_sha256" IS NOT NULL;
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "posts_flagged_priority_idx"
  ON "posts" ("is_flagged_high_priority", "updated_at" DESC)
  WHERE "deleted_at" IS NULL AND "is_flagged_high_priority" = true;
--> statement-breakpoint
CREATE UNIQUE INDEX IF NOT EXISTS "ugc_reports_open_dedupe_uidx"
  ON "ugc_reports" ("reporter_id", "target_type", "target_id")
  WHERE "status" = 'open';
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "ugc_reports_target_status_created_idx"
  ON "ugc_reports" ("target_type", "target_id", "status", "created_at" DESC);
