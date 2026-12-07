CREATE TABLE IF NOT EXISTS "expenses" (
  "id" text PRIMARY KEY NOT NULL,
  "trip_id" text NOT NULL REFERENCES "trips"("id") ON DELETE CASCADE,
  "stop_id" text REFERENCES "stops"("id") ON DELETE SET NULL,
  "paid_by_user_id" text NOT NULL REFERENCES "users"("id") ON DELETE CASCADE,
  "title" text NOT NULL,
  "category" text NOT NULL DEFAULT 'khac',
  "amount_vnd" integer NOT NULL,
  "split_mode" text NOT NULL DEFAULT 'equal',
  "note" text,
  "spent_at" timestamp with time zone DEFAULT now() NOT NULL,
  "created_by" text NOT NULL REFERENCES "users"("id") ON DELETE CASCADE,
  "created_at" timestamp with time zone DEFAULT now() NOT NULL,
  "updated_at" timestamp with time zone DEFAULT now() NOT NULL
);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "expenses_trip_spent_idx" ON "expenses" ("trip_id", "spent_at");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "expenses_paid_by_idx" ON "expenses" ("paid_by_user_id");
--> statement-breakpoint
CREATE TABLE IF NOT EXISTS "expense_splits" (
  "id" text PRIMARY KEY NOT NULL,
  "expense_id" text NOT NULL REFERENCES "expenses"("id") ON DELETE CASCADE,
  "user_id" text NOT NULL REFERENCES "users"("id") ON DELETE CASCADE,
  "amount_vnd" integer NOT NULL,
  "created_at" timestamp with time zone DEFAULT now() NOT NULL
);
--> statement-breakpoint
CREATE UNIQUE INDEX IF NOT EXISTS "expense_splits_expense_user_uniq" ON "expense_splits" ("expense_id", "user_id");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "expense_splits_user_idx" ON "expense_splits" ("user_id");
--> statement-breakpoint
CREATE TABLE IF NOT EXISTS "checklist_items" (
  "id" text PRIMARY KEY NOT NULL,
  "trip_id" text NOT NULL REFERENCES "trips"("id") ON DELETE CASCADE,
  "title" text NOT NULL,
  "category" text NOT NULL DEFAULT 'do-chung',
  "quantity" integer NOT NULL DEFAULT 1,
  "assigned_to_user_id" text REFERENCES "users"("id") ON DELETE SET NULL,
  "checked" boolean NOT NULL DEFAULT false,
  "checked_by" text REFERENCES "users"("id") ON DELETE SET NULL,
  "checked_at" timestamp with time zone,
  "source_template" text,
  "position" integer NOT NULL DEFAULT 0,
  "created_by" text NOT NULL REFERENCES "users"("id") ON DELETE CASCADE,
  "created_at" timestamp with time zone DEFAULT now() NOT NULL,
  "updated_at" timestamp with time zone DEFAULT now() NOT NULL
);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "checklist_items_trip_pos_idx" ON "checklist_items" ("trip_id", "position");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "checklist_items_assignee_idx" ON "checklist_items" ("assigned_to_user_id");
