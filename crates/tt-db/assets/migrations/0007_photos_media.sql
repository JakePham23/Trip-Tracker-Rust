-- Migration 0007: Photos & Media Pipeline (M9 — REQ-MEDIA-01)
-- Idempotent for both PGlite embedded Postgres and standalone PostgreSQL 16.

CREATE TABLE IF NOT EXISTS "photos" (
  "id" text PRIMARY KEY NOT NULL,
  "trip_id" text NOT NULL REFERENCES "trips"("id") ON DELETE CASCADE,
  "stop_id" text REFERENCES "stops"("id") ON DELETE SET NULL,
  "uploaded_by" text NOT NULL REFERENCES "users"("id") ON DELETE CASCADE,
  "caption" text,
  "storage_key" text NOT NULL,
  "thumb_key" text NOT NULL,
  "mime_type" text NOT NULL DEFAULT 'image/webp',
  "width" integer NOT NULL CHECK ("width" > 0),
  "height" integer NOT NULL CHECK ("height" > 0),
  "size_bytes" integer NOT NULL CHECK ("size_bytes" > 0),
  "thumb_size_bytes" integer NOT NULL CHECK ("thumb_size_bytes" > 0),
  "created_at" timestamptz NOT NULL DEFAULT now(),
  "deleted_at" timestamptz
);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "photos_trip_created_idx" ON "photos" ("trip_id", "created_at");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "photos_uploader_created_idx" ON "photos" ("uploaded_by", "created_at");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "photos_stop_idx" ON "photos" ("stop_id");
