CREATE TABLE IF NOT EXISTS "content_runs" (
	"id" text PRIMARY KEY NOT NULL,
	"place_id" text NOT NULL REFERENCES "places"("id") ON DELETE cascade,
	"status" text DEFAULT 'pending' NOT NULL,
	"current_step" text,
	"steps_json" jsonb DEFAULT '[]'::jsonb NOT NULL,
	"tokens_used" integer DEFAULT 0 NOT NULL,
	"cost_usd" double precision DEFAULT 0 NOT NULL,
	"max_rounds" integer DEFAULT 2 NOT NULL,
	"round_count" integer DEFAULT 0 NOT NULL,
	"review_reason" text,
	"started_at" timestamp with time zone DEFAULT now() NOT NULL,
	"finished_at" timestamp with time zone,
	"created_at" timestamp with time zone DEFAULT now() NOT NULL,
	"updated_at" timestamp with time zone DEFAULT now() NOT NULL
);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "content_runs_place_id_idx" ON "content_runs" USING btree ("place_id");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "content_runs_status_idx" ON "content_runs" USING btree ("status");
--> statement-breakpoint
CREATE TABLE IF NOT EXISTS "content_jobs" (
	"id" text PRIMARY KEY NOT NULL,
	"place_id" text NOT NULL REFERENCES "places"("id") ON DELETE cascade,
	"status" text DEFAULT 'queued' NOT NULL,
	"attempts" integer DEFAULT 0 NOT NULL,
	"max_attempts" integer DEFAULT 3 NOT NULL,
	"locked_by" text,
	"locked_at" timestamp with time zone,
	"scheduled_for" timestamp with time zone DEFAULT now() NOT NULL,
	"last_error" text,
	"created_at" timestamp with time zone DEFAULT now() NOT NULL,
	"updated_at" timestamp with time zone DEFAULT now() NOT NULL
);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "content_jobs_place_id_idx" ON "content_jobs" USING btree ("place_id");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "content_jobs_status_scheduled_idx" ON "content_jobs" USING btree ("status", "scheduled_for");
