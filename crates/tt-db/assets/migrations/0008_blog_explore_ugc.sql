-- M10 (PLAN-011): Travel Blog (Tiptap), Tags, Explore, Full-Text Search, Place Reviews & UGC Moderation
-- Idempotent migration (REQ-BLOG-01..05, REQ-SEC-01, REQ-SEC-02).

CREATE TABLE IF NOT EXISTS "posts" (
  "id" text PRIMARY KEY NOT NULL,
  "author_id" text NOT NULL REFERENCES "users"("id") ON DELETE CASCADE,
  "trip_id" text REFERENCES "trips"("id") ON DELETE SET NULL,
  "region_id" text REFERENCES "regions"("id") ON DELETE SET NULL,
  "cover_photo_id" text REFERENCES "photos"("id") ON DELETE SET NULL,
  "cover_image_url" text,
  "slug" text NOT NULL,
  "title" text NOT NULL,
  "excerpt" text NOT NULL DEFAULT '',
  "content_json" jsonb NOT NULL,
  "plain_text" text NOT NULL DEFAULT '',
  "search_text" text NOT NULL DEFAULT '',
  "status" text NOT NULL DEFAULT 'draft',
  "visibility" text NOT NULL DEFAULT 'public',
  "hide_costs" boolean NOT NULL DEFAULT true,
  "likes_count" integer NOT NULL DEFAULT 0,
  "bookmarks_count" integer NOT NULL DEFAULT 0,
  "comments_count" integer NOT NULL DEFAULT 0,
  "published_at" timestamp with time zone,
  "deleted_at" timestamp with time zone,
  "created_at" timestamp with time zone DEFAULT now() NOT NULL,
  "updated_at" timestamp with time zone DEFAULT now() NOT NULL
);
--> statement-breakpoint
CREATE UNIQUE INDEX IF NOT EXISTS "posts_slug_uidx" ON "posts" ("slug");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "posts_author_id_idx" ON "posts" ("author_id");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "posts_status_visibility_pub_idx" ON "posts" ("status", "visibility", "published_at");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "posts_region_id_idx" ON "posts" ("region_id");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "posts_trip_id_idx" ON "posts" ("trip_id");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "posts_search_tsv_idx" ON "posts" USING gin (to_tsvector('simple', "search_text"));
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "posts_search_trgm_idx" ON "posts" USING gin ("search_text" gin_trgm_ops);
--> statement-breakpoint

CREATE TABLE IF NOT EXISTS "tags" (
  "id" text PRIMARY KEY NOT NULL,
  "slug" text NOT NULL,
  "name" text NOT NULL,
  "created_at" timestamp with time zone DEFAULT now() NOT NULL
);
--> statement-breakpoint
CREATE UNIQUE INDEX IF NOT EXISTS "tags_slug_uidx" ON "tags" ("slug");
--> statement-breakpoint

CREATE TABLE IF NOT EXISTS "post_tags" (
  "post_id" text NOT NULL REFERENCES "posts"("id") ON DELETE CASCADE,
  "tag_id" text NOT NULL REFERENCES "tags"("id") ON DELETE CASCADE,
  CONSTRAINT "post_tags_pk" PRIMARY KEY ("post_id", "tag_id")
);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "post_tags_tag_id_idx" ON "post_tags" ("tag_id");
--> statement-breakpoint

CREATE TABLE IF NOT EXISTS "post_places" (
  "post_id" text NOT NULL REFERENCES "posts"("id") ON DELETE CASCADE,
  "place_id" text NOT NULL REFERENCES "places"("id") ON DELETE CASCADE,
  CONSTRAINT "post_places_pk" PRIMARY KEY ("post_id", "place_id")
);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "post_places_place_id_idx" ON "post_places" ("place_id");
--> statement-breakpoint

CREATE TABLE IF NOT EXISTS "post_likes" (
  "post_id" text NOT NULL REFERENCES "posts"("id") ON DELETE CASCADE,
  "user_id" text NOT NULL REFERENCES "users"("id") ON DELETE CASCADE,
  "created_at" timestamp with time zone DEFAULT now() NOT NULL,
  CONSTRAINT "post_likes_pk" PRIMARY KEY ("post_id", "user_id")
);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "post_likes_user_id_idx" ON "post_likes" ("user_id");
--> statement-breakpoint

CREATE TABLE IF NOT EXISTS "post_bookmarks" (
  "post_id" text NOT NULL REFERENCES "posts"("id") ON DELETE CASCADE,
  "user_id" text NOT NULL REFERENCES "users"("id") ON DELETE CASCADE,
  "created_at" timestamp with time zone DEFAULT now() NOT NULL,
  CONSTRAINT "post_bookmarks_pk" PRIMARY KEY ("post_id", "user_id")
);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "post_bookmarks_user_id_idx" ON "post_bookmarks" ("user_id");
--> statement-breakpoint

CREATE TABLE IF NOT EXISTS "post_comments" (
  "id" text PRIMARY KEY NOT NULL,
  "post_id" text NOT NULL REFERENCES "posts"("id") ON DELETE CASCADE,
  "author_id" text NOT NULL REFERENCES "users"("id") ON DELETE CASCADE,
  "body" text NOT NULL,
  "deleted_at" timestamp with time zone,
  "created_at" timestamp with time zone DEFAULT now() NOT NULL,
  "updated_at" timestamp with time zone DEFAULT now() NOT NULL
);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "post_comments_post_id_created_idx" ON "post_comments" ("post_id", "created_at");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "post_comments_author_id_idx" ON "post_comments" ("author_id");
--> statement-breakpoint

CREATE TABLE IF NOT EXISTS "place_reviews" (
  "id" text PRIMARY KEY NOT NULL,
  "place_id" text NOT NULL REFERENCES "places"("id") ON DELETE CASCADE,
  "author_id" text NOT NULL REFERENCES "users"("id") ON DELETE CASCADE,
  "rating" integer NOT NULL,
  "body" text NOT NULL,
  "deleted_at" timestamp with time zone,
  "created_at" timestamp with time zone DEFAULT now() NOT NULL,
  "updated_at" timestamp with time zone DEFAULT now() NOT NULL
);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "place_reviews_place_id_created_idx" ON "place_reviews" ("place_id", "created_at");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "place_reviews_author_id_idx" ON "place_reviews" ("author_id");
--> statement-breakpoint

CREATE TABLE IF NOT EXISTS "ugc_reports" (
  "id" text PRIMARY KEY NOT NULL,
  "reporter_id" text NOT NULL REFERENCES "users"("id") ON DELETE CASCADE,
  "target_type" text NOT NULL,
  "target_id" text NOT NULL,
  "reason" text NOT NULL,
  "details" text,
  "status" text NOT NULL DEFAULT 'open',
  "created_at" timestamp with time zone DEFAULT now() NOT NULL
);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "ugc_reports_reporter_id_idx" ON "ugc_reports" ("reporter_id");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "ugc_reports_target_idx" ON "ugc_reports" ("target_type", "target_id");
--> statement-breakpoint

CREATE TABLE IF NOT EXISTS "user_blocks" (
  "blocker_id" text NOT NULL REFERENCES "users"("id") ON DELETE CASCADE,
  "blocked_user_id" text NOT NULL REFERENCES "users"("id") ON DELETE CASCADE,
  "reason" text,
  "created_at" timestamp with time zone DEFAULT now() NOT NULL,
  CONSTRAINT "user_blocks_pk" PRIMARY KEY ("blocker_id", "blocked_user_id")
);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "user_blocks_blocked_user_idx" ON "user_blocks" ("blocked_user_id");
