CREATE TABLE IF NOT EXISTS "admin_sessions" (
  "id" text PRIMARY KEY NOT NULL,
  "user_id" text NOT NULL REFERENCES "users"("id") ON DELETE CASCADE,
  "expires_at" timestamp with time zone NOT NULL,
  "absolute_expires_at" timestamp with time zone NOT NULL,
  "totp_verified" boolean DEFAULT false NOT NULL,
  "mfa_verified_at" timestamp with time zone,
  "user_agent" text,
  "ip_prefix" text,
  "last_used_at" timestamp with time zone DEFAULT now() NOT NULL,
  "created_at" timestamp with time zone DEFAULT now() NOT NULL
);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "admin_sessions_user_id_idx" ON "admin_sessions" ("user_id");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "admin_sessions_expires_at_idx" ON "admin_sessions" ("expires_at");
--> statement-breakpoint
ALTER TABLE "audit_log" ADD COLUMN IF NOT EXISTS "app_scope" text DEFAULT 'web' NOT NULL;
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "audit_log_app_scope_created_idx" ON "audit_log" ("app_scope", "created_at" DESC);
