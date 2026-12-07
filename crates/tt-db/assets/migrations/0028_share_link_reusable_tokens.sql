ALTER TABLE "trips" ADD COLUMN IF NOT EXISTS "share_token_encrypted" text;
--> statement-breakpoint
ALTER TABLE "share_links" ADD COLUMN IF NOT EXISTS "token_encrypted" text;
