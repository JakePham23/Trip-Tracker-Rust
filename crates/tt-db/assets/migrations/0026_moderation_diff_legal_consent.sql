ALTER TABLE "place_content" ADD COLUMN IF NOT EXISTS "published_body_mdx" text;
--> statement-breakpoint
ALTER TABLE "place_content" ADD COLUMN IF NOT EXISTS "published_summary" text;
--> statement-breakpoint
ALTER TABLE "place_content" ADD COLUMN IF NOT EXISTS "published_version" integer;
--> statement-breakpoint
UPDATE "place_content"
SET
  "published_body_mdx" = "body_mdx",
  "published_summary" = "summary",
  "published_version" = "version"
WHERE "status" = 'published' AND "published_body_mdx" IS NULL;
--> statement-breakpoint
ALTER TABLE "users" ADD COLUMN IF NOT EXISTS "terms_accepted_at" timestamp with time zone;
--> statement-breakpoint
ALTER TABLE "users" ADD COLUMN IF NOT EXISTS "terms_accepted_version" text;
