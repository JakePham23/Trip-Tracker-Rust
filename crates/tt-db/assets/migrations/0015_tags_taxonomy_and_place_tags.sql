ALTER TABLE "tags" ADD COLUMN IF NOT EXISTS "tag_type" text DEFAULT 'topic' NOT NULL;
--> statement-breakpoint
ALTER TABLE "tags" ADD COLUMN IF NOT EXISTS "description" text;
--> statement-breakpoint
ALTER TABLE "tags" ADD COLUMN IF NOT EXISTS "icon" text;
--> statement-breakpoint
ALTER TABLE "tags" ADD COLUMN IF NOT EXISTS "is_system" boolean DEFAULT false NOT NULL;
--> statement-breakpoint
ALTER TABLE "tags" ADD COLUMN IF NOT EXISTS "sort_order" integer DEFAULT 100 NOT NULL;
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "tags_type_sort_idx" ON "tags" ("tag_type", "sort_order", "name");
--> statement-breakpoint
CREATE TABLE IF NOT EXISTS "place_tags" (
  "place_id" text NOT NULL REFERENCES "places"("id") ON DELETE CASCADE,
  "tag_id" text NOT NULL REFERENCES "tags"("id") ON DELETE CASCADE,
  PRIMARY KEY ("place_id", "tag_id")
);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "place_tags_tag_id_idx" ON "place_tags" ("tag_id");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "places_tags_gin_idx" ON "places" USING gin ("tags");
