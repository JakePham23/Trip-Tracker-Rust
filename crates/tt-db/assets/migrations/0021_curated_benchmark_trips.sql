ALTER TABLE "places" ADD COLUMN IF NOT EXISTS "is_active" boolean DEFAULT true NOT NULL;
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "places_scope_active_idx" ON "places" USING btree ("scope","is_active");
--> statement-breakpoint
ALTER TABLE "trips" ADD COLUMN IF NOT EXISTS "purpose" text;
--> statement-breakpoint
ALTER TABLE "trips" ADD COLUMN IF NOT EXISTS "is_curated_benchmark" boolean DEFAULT false NOT NULL;
--> statement-breakpoint
ALTER TABLE "trips" ADD COLUMN IF NOT EXISTS "curated_meta_json" jsonb;
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "trips_curated_benchmark_idx" ON "trips" USING btree ("is_curated_benchmark","purpose");
