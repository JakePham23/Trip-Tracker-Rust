ALTER TABLE "trips" ADD COLUMN IF NOT EXISTS "hide_costs_in_share" boolean DEFAULT true NOT NULL;
--> statement-breakpoint
ALTER TABLE "trips" ADD COLUMN IF NOT EXISTS "hide_lodging_in_share" boolean DEFAULT true NOT NULL;
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "trips_share_token_hash_idx" ON "trips" ("share_token_hash");
--> statement-breakpoint
CREATE TABLE IF NOT EXISTS "trip_invites" (
  "id" text PRIMARY KEY NOT NULL,
  "trip_id" text NOT NULL REFERENCES "trips"("id") ON DELETE CASCADE,
  "created_by" text NOT NULL REFERENCES "users"("id") ON DELETE CASCADE,
  "token_hash" text NOT NULL,
  "role" text NOT NULL,
  "expires_at" timestamp with time zone NOT NULL,
  "max_uses" integer,
  "used_count" integer DEFAULT 0 NOT NULL,
  "revoked_at" timestamp with time zone,
  "created_at" timestamp with time zone DEFAULT now() NOT NULL
);
--> statement-breakpoint
CREATE UNIQUE INDEX IF NOT EXISTS "trip_invites_token_hash_uidx" ON "trip_invites" ("token_hash");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "trip_invites_trip_id_idx" ON "trip_invites" ("trip_id");
--> statement-breakpoint
CREATE TABLE IF NOT EXISTS "activity_log" (
  "id" text PRIMARY KEY NOT NULL,
  "seq" serial NOT NULL,
  "trip_id" text NOT NULL REFERENCES "trips"("id") ON DELETE CASCADE,
  "actor_id" text REFERENCES "users"("id") ON DELETE SET NULL,
  "event_type" text NOT NULL,
  "summary" text NOT NULL,
  "payload" jsonb DEFAULT '{}'::jsonb NOT NULL,
  "created_at" timestamp with time zone DEFAULT now() NOT NULL
);
--> statement-breakpoint
CREATE UNIQUE INDEX IF NOT EXISTS "activity_log_seq_uidx" ON "activity_log" ("seq");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "activity_log_trip_id_seq_idx" ON "activity_log" ("trip_id", "seq");
