-- M0 Foundation migration: enable required PostgreSQL extensions (ADR-B, REQ-LIB-03)
CREATE EXTENSION IF NOT EXISTS unaccent;
--> statement-breakpoint
CREATE EXTENSION IF NOT EXISTS pg_trgm;
--> statement-breakpoint
CREATE EXTENSION IF NOT EXISTS citext;
--> statement-breakpoint
CREATE TABLE IF NOT EXISTS "system_metadata" (
  "key" text PRIMARY KEY NOT NULL,
  "value" text NOT NULL,
  "updated_at" timestamp with time zone DEFAULT now() NOT NULL
);
--> statement-breakpoint
INSERT INTO "system_metadata" ("key", "value")
VALUES ('foundation_milestone', 'M0')
ON CONFLICT ("key") DO NOTHING;
