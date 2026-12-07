-- Migration 0009: Trip Map & Route Legs Cache (SPEC-001 / PLAN-001)
-- Idempotent for both PGlite embedded Postgres and standalone PostgreSQL 16.

ALTER TABLE "stops" ADD COLUMN IF NOT EXISTS "lat" double precision;
--> statement-breakpoint
ALTER TABLE "stops" ADD COLUMN IF NOT EXISTS "lng" double precision;
--> statement-breakpoint
CREATE TABLE IF NOT EXISTS "route_legs" (
  "id" text PRIMARY KEY NOT NULL,
  "profile" text NOT NULL,
  "from_lat" double precision NOT NULL,
  "from_lng" double precision NOT NULL,
  "to_lat" double precision NOT NULL,
  "to_lng" double precision NOT NULL,
  "distance_m" double precision NOT NULL,
  "duration_s" double precision NOT NULL,
  "geometry" text NOT NULL,
  "provider" text DEFAULT 'osrm' NOT NULL,
  "created_at" timestamp with time zone DEFAULT now() NOT NULL
);
--> statement-breakpoint
CREATE UNIQUE INDEX IF NOT EXISTS "route_legs_profile_coords_uidx" ON "route_legs" ("profile", "from_lat", "from_lng", "to_lat", "to_lng");
