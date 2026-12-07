CREATE TABLE IF NOT EXISTS "user_event_consents" (
  "user_id" text PRIMARY KEY REFERENCES "users"("id") ON DELETE CASCADE,
  "consented" boolean DEFAULT false NOT NULL,
  "consented_at" timestamp with time zone DEFAULT now() NOT NULL,
  "revoked_at" timestamp with time zone,
  "updated_at" timestamp with time zone DEFAULT now() NOT NULL
);
--> statement-breakpoint
CREATE TABLE IF NOT EXISTS "user_events" (
  "id" text PRIMARY KEY,
  "user_id" text REFERENCES "users"("id") ON DELETE CASCADE,
  "event_type" text NOT NULL,
  "target_type" text NOT NULL,
  "target_id" text,
  "metadata" jsonb DEFAULT '{}'::jsonb NOT NULL,
  "created_at" timestamp with time zone DEFAULT now() NOT NULL
);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "user_events_user_id_idx" ON "user_events" ("user_id");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "user_events_event_type_idx" ON "user_events" ("event_type");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "user_events_target_idx" ON "user_events" ("target_type", "target_id");
--> statement-breakpoint
CREATE TABLE IF NOT EXISTS "place_similar" (
  "place_id" text NOT NULL REFERENCES "places"("id") ON DELETE CASCADE,
  "similar_place_id" text NOT NULL REFERENCES "places"("id") ON DELETE CASCADE,
  "score" double precision NOT NULL,
  "algorithm" text DEFAULT 'v2_embedding' NOT NULL,
  "content_hash" text,
  "computed_at" timestamp with time zone DEFAULT now() NOT NULL,
  CONSTRAINT "place_similar_pkey" PRIMARY KEY ("place_id", "similar_place_id")
);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "place_similar_place_id_score_idx" ON "place_similar" ("place_id", "score");
--> statement-breakpoint
CREATE TABLE IF NOT EXISTS "recommendation_explanations" (
  "cache_key" text PRIMARY KEY,
  "target_type" text NOT NULL,
  "target_id" text NOT NULL,
  "explanation" text NOT NULL,
  "features_json" jsonb DEFAULT '{}'::jsonb NOT NULL,
  "created_at" timestamp with time zone DEFAULT now() NOT NULL,
  "expires_at" timestamp with time zone
);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "rec_explanations_target_idx" ON "recommendation_explanations" ("target_type", "target_id");
