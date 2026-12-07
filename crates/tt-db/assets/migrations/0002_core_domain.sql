CREATE TABLE IF NOT EXISTS "regions" (
  "id" text PRIMARY KEY NOT NULL,
  "owner_id" text REFERENCES "users"("id") ON DELETE cascade,
  "scope" text NOT NULL,
  "name" text NOT NULL,
  "merged_name" text,
  "aka" text,
  "note" text,
  "created_at" timestamp with time zone DEFAULT now() NOT NULL,
  "updated_at" timestamp with time zone DEFAULT now() NOT NULL
);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "regions_owner_id_idx" ON "regions" USING btree ("owner_id");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "regions_scope_idx" ON "regions" USING btree ("scope");
--> statement-breakpoint
CREATE TABLE IF NOT EXISTS "places" (
  "id" text PRIMARY KEY NOT NULL,
  "region_id" text NOT NULL REFERENCES "regions"("id") ON DELETE cascade,
  "owner_id" text REFERENCES "users"("id") ON DELETE cascade,
  "scope" text NOT NULL,
  "name" text NOT NULL,
  "area" text NOT NULL,
  "category" text NOT NULL,
  "description" text DEFAULT '' NOT NULL,
  "map_query" text NOT NULL,
  "price_range" text,
  "best_time" text,
  "duration_min" integer DEFAULT 60 NOT NULL,
  "tags" jsonb DEFAULT '[]'::jsonb NOT NULL,
  "hot" boolean DEFAULT false NOT NULL,
  "note" text,
  "lat" double precision,
  "lng" double precision,
  "forked_from" text,
  "created_at" timestamp with time zone DEFAULT now() NOT NULL,
  "updated_at" timestamp with time zone DEFAULT now() NOT NULL
);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "places_region_id_idx" ON "places" USING btree ("region_id");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "places_owner_id_idx" ON "places" USING btree ("owner_id");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "places_scope_idx" ON "places" USING btree ("scope");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "places_category_idx" ON "places" USING btree ("category");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "places_name_trgm_idx" ON "places" USING gin ("name" gin_trgm_ops);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "places_area_trgm_idx" ON "places" USING gin ("area" gin_trgm_ops);
--> statement-breakpoint
CREATE TABLE IF NOT EXISTS "trips" (
  "id" text PRIMARY KEY NOT NULL,
  "owner_id" text NOT NULL REFERENCES "users"("id") ON DELETE cascade,
  "name" text NOT NULL,
  "start_date" text,
  "departure" text,
  "timezone" text DEFAULT 'Asia/Ho_Chi_Minh' NOT NULL,
  "budget" integer,
  "status" text DEFAULT 'planning' NOT NULL,
  "visibility" text DEFAULT 'private' NOT NULL,
  "share_token_hash" text,
  "forked_from" text,
  "deleted_at" timestamp with time zone,
  "created_at" timestamp with time zone DEFAULT now() NOT NULL,
  "updated_at" timestamp with time zone DEFAULT now() NOT NULL
);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "trips_owner_id_idx" ON "trips" USING btree ("owner_id");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "trips_status_idx" ON "trips" USING btree ("status");
--> statement-breakpoint
CREATE TABLE IF NOT EXISTS "trip_members" (
  "trip_id" text NOT NULL REFERENCES "trips"("id") ON DELETE cascade,
  "user_id" text NOT NULL REFERENCES "users"("id") ON DELETE cascade,
  "role" text NOT NULL,
  "notify" boolean DEFAULT true NOT NULL,
  "joined_at" timestamp with time zone DEFAULT now() NOT NULL,
  CONSTRAINT "trip_members_trip_id_user_id_pk" PRIMARY KEY("trip_id","user_id")
);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "trip_members_user_id_idx" ON "trip_members" USING btree ("user_id");
--> statement-breakpoint
CREATE TABLE IF NOT EXISTS "days" (
  "id" text PRIMARY KEY NOT NULL,
  "trip_id" text NOT NULL REFERENCES "trips"("id") ON DELETE cascade,
  "position" integer DEFAULT 0 NOT NULL,
  "label" text NOT NULL,
  "title" text DEFAULT '' NOT NULL,
  "created_at" timestamp with time zone DEFAULT now() NOT NULL,
  "updated_at" timestamp with time zone DEFAULT now() NOT NULL
);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "days_trip_id_pos_idx" ON "days" USING btree ("trip_id","position");
--> statement-breakpoint
CREATE TABLE IF NOT EXISTS "stops" (
  "id" text PRIMARY KEY NOT NULL,
  "trip_id" text NOT NULL REFERENCES "trips"("id") ON DELETE cascade,
  "day_id" text NOT NULL REFERENCES "days"("id") ON DELETE cascade,
  "position" integer DEFAULT 0 NOT NULL,
  "place_id" text REFERENCES "places"("id") ON DELETE set null,
  "custom_name" text,
  "start_time" text NOT NULL,
  "duration_min" integer DEFAULT 60 NOT NULL,
  "note" text,
  "cost" integer,
  "status" text DEFAULT 'todo' NOT NULL,
  "checked_in_at" timestamp with time zone,
  "checked_in_by" text REFERENCES "users"("id") ON DELETE set null,
  "version" integer DEFAULT 1 NOT NULL,
  "created_at" timestamp with time zone DEFAULT now() NOT NULL,
  "updated_at" timestamp with time zone DEFAULT now() NOT NULL
);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "stops_trip_id_idx" ON "stops" USING btree ("trip_id");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "stops_day_id_pos_idx" ON "stops" USING btree ("day_id","position");
