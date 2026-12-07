CREATE TABLE IF NOT EXISTS "feedback_tickets" (
  "id" text PRIMARY KEY NOT NULL,
  "ticket_code" text NOT NULL,
  "type" text DEFAULT 'question' NOT NULL CHECK ("type" IN ('question', 'place_correction', 'feature_request', 'bug_report')),
  "status" text DEFAULT 'new' NOT NULL CHECK ("status" IN ('new', 'triaged', 'in_progress', 'waiting_user', 'answered', 'closed', 'spam')),
  "priority" text DEFAULT 'normal' NOT NULL CHECK ("priority" IN ('low', 'normal', 'high', 'urgent')),
  "category" text DEFAULT 'general' NOT NULL CHECK ("category" IN ('general', 'place_info', 'itinerary', 'account', 'bug', 'other')),
  "tags" jsonb DEFAULT '[]'::jsonb NOT NULL,
  "subject" text NOT NULL,
  "body" text NOT NULL,
  "context_kind" text DEFAULT 'general' NOT NULL CHECK ("context_kind" IN ('general', 'place', 'trip', 'post')),
  "context_entity_id" text,
  "page_path" text NOT NULL,
  "viewport_json" jsonb,
  "app_version" text,
  "author_user_id" text REFERENCES "users"("id") ON DELETE SET NULL,
  "guest_contact_email" text,
  "lookup_token_hash" text,
  "ip_prefix" text,
  "assignee_id" text REFERENCES "users"("id") ON DELETE SET NULL,
  "sla_target_hours" integer DEFAULT 24 NOT NULL,
  "sla_due_at" timestamp with time zone NOT NULL,
  "first_response_at" timestamp with time zone,
  "resolved_at" timestamp with time zone,
  "promoted_faq_id" text,
  "escalated_ugc_report_id" text REFERENCES "ugc_reports"("id") ON DELETE SET NULL,
  "source_ugc_report_id" text REFERENCES "ugc_reports"("id") ON DELETE SET NULL,
  "created_at" timestamp with time zone DEFAULT now() NOT NULL,
  "updated_at" timestamp with time zone DEFAULT now() NOT NULL
);
--> statement-breakpoint
CREATE UNIQUE INDEX IF NOT EXISTS "feedback_tickets_ticket_code_uidx"
  ON "feedback_tickets" ("ticket_code");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "feedback_tickets_status_sla_idx"
  ON "feedback_tickets" ("status", "sla_due_at");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "feedback_tickets_author_created_idx"
  ON "feedback_tickets" ("author_user_id", "created_at" DESC);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "feedback_tickets_assignee_status_idx"
  ON "feedback_tickets" ("assignee_id", "status");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "feedback_tickets_type_created_idx"
  ON "feedback_tickets" ("type", "created_at" DESC);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "feedback_tickets_context_idx"
  ON "feedback_tickets" ("context_kind", "context_entity_id");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "feedback_tickets_ugc_report_idx"
  ON "feedback_tickets" ("escalated_ugc_report_id", "source_ugc_report_id");
--> statement-breakpoint
CREATE TABLE IF NOT EXISTS "feedback_messages" (
  "id" text PRIMARY KEY NOT NULL,
  "ticket_id" text NOT NULL REFERENCES "feedback_tickets"("id") ON DELETE CASCADE,
  "author_user_id" text REFERENCES "users"("id") ON DELETE SET NULL,
  "author_role" text NOT NULL CHECK ("author_role" IN ('user', 'guest', 'moderator', 'admin', 'system')),
  "visibility" text DEFAULT 'public' NOT NULL CHECK ("visibility" IN ('public', 'internal')),
  "body" text NOT NULL,
  "canned_response_key" text,
  "created_at" timestamp with time zone DEFAULT now() NOT NULL
);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "feedback_messages_ticket_created_idx"
  ON "feedback_messages" ("ticket_id", "created_at" ASC);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "feedback_messages_ticket_visibility_idx"
  ON "feedback_messages" ("ticket_id", "visibility", "created_at" ASC);
--> statement-breakpoint
CREATE TABLE IF NOT EXISTS "feedback_faq_items" (
  "id" text PRIMARY KEY NOT NULL,
  "source_ticket_id" text REFERENCES "feedback_tickets"("id") ON DELETE SET NULL,
  "place_id" text REFERENCES "places"("id") ON DELETE SET NULL,
  "category" text NOT NULL CHECK ("category" IN ('general', 'place_info', 'itinerary', 'account', 'bug', 'other')),
  "tags" jsonb DEFAULT '[]'::jsonb NOT NULL,
  "question" text NOT NULL,
  "answer" text NOT NULL,
  "published" boolean DEFAULT true NOT NULL,
  "promoted_by" text REFERENCES "users"("id") ON DELETE SET NULL,
  "created_at" timestamp with time zone DEFAULT now() NOT NULL,
  "updated_at" timestamp with time zone DEFAULT now() NOT NULL
);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "feedback_faq_items_published_cat_idx"
  ON "feedback_faq_items" ("published", "category", "updated_at" DESC);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "feedback_faq_items_place_pub_idx"
  ON "feedback_faq_items" ("place_id", "published");
