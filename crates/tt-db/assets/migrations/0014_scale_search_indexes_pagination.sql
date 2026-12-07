ALTER TABLE "places" ADD COLUMN IF NOT EXISTS "search_text" text DEFAULT '' NOT NULL;
--> statement-breakpoint
ALTER TABLE "regions" ADD COLUMN IF NOT EXISTS "search_text" text DEFAULT '' NOT NULL;
--> statement-breakpoint
UPDATE "places"
SET "search_text" = trim(regexp_replace(replace(unaccent(lower(concat_ws(' ', "name", "area", "description"))), 'đ', 'd'), '\s+', ' ', 'g'))
WHERE "search_text" = '';
--> statement-breakpoint
UPDATE "regions"
SET "search_text" = trim(regexp_replace(replace(unaccent(lower(concat_ws(' ', "name", coalesce("merged_name", ''), coalesce("aka", '')))), 'đ', 'd'), '\s+', ' ', 'g'))
WHERE "search_text" = '';
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "places_search_tsv_idx" ON "places" USING gin (to_tsvector('simple', "search_text"));
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "places_search_trgm_idx" ON "places" USING gin ("search_text" gin_trgm_ops);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "places_scope_hot_area_name_id_idx" ON "places" ("scope", "hot" DESC, "area" ASC, "name" ASC, "id" ASC);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "places_owner_hot_area_name_id_idx" ON "places" ("owner_id", "hot" DESC, "area" ASC, "name" ASC, "id" ASC);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "posts_public_published_idx" ON "posts" ("published_at" DESC, "created_at" DESC) WHERE "status" = 'published' AND "visibility" = 'public' AND "deleted_at" IS NULL;
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "photos_uploaded_by_created_idx" ON "photos" ("uploaded_by", "created_at" DESC) WHERE "deleted_at" IS NULL;
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "photos_storage_key_idx" ON "photos" ("storage_key" text_pattern_ops);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "photos_thumb_key_idx" ON "photos" ("thumb_key" text_pattern_ops);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "sessions_user_expires_idx" ON "sessions" ("user_id", "expires_at" DESC);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "post_comments_active_post_created_idx" ON "post_comments" ("post_id", "created_at" ASC) WHERE "deleted_at" IS NULL;
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "user_events_created_at_idx" ON "user_events" ("created_at" DESC);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "notifications_created_at_idx" ON "notifications" ("created_at" DESC);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "route_legs_created_at_idx" ON "route_legs" ("created_at" DESC);
