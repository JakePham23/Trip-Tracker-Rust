ALTER TABLE "places" ADD COLUMN IF NOT EXISTS "likes_count" integer DEFAULT 0 NOT NULL;
--> statement-breakpoint
CREATE TABLE IF NOT EXISTS "place_likes" (
  "place_id" text NOT NULL REFERENCES "places"("id") ON DELETE CASCADE,
  "user_id" text NOT NULL REFERENCES "users"("id") ON DELETE CASCADE,
  "created_at" timestamp with time zone DEFAULT now() NOT NULL,
  PRIMARY KEY ("place_id", "user_id")
);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "place_likes_user_created_idx" ON "place_likes" ("user_id", "created_at" DESC);
--> statement-breakpoint
CREATE TABLE IF NOT EXISTS "user_place_history" (
  "id" text PRIMARY KEY NOT NULL,
  "user_id" text NOT NULL REFERENCES "users"("id") ON DELETE CASCADE,
  "place_id" text NOT NULL REFERENCES "places"("id") ON DELETE CASCADE,
  "action" text NOT NULL,
  "created_at" timestamp with time zone DEFAULT now() NOT NULL
);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "user_place_history_user_created_idx" ON "user_place_history" ("user_id", "created_at" DESC);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "user_place_history_user_place_action_idx" ON "user_place_history" ("user_id", "place_id", "action", "created_at" DESC);
