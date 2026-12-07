CREATE TABLE IF NOT EXISTS "change_proposals" (
  "id" TEXT PRIMARY KEY NOT NULL,
  "trip_id" TEXT NOT NULL REFERENCES "trips"("id") ON DELETE CASCADE,
  "author_id" TEXT NOT NULL REFERENCES "users"("id") ON DELETE CASCADE,
  "kind" TEXT NOT NULL,
  "reason" TEXT NOT NULL,
  "payload" JSONB NOT NULL,
  "status" TEXT NOT NULL DEFAULT 'pending',
  "decided_by" TEXT REFERENCES "users"("id") ON DELETE SET NULL,
  "decided_at" TIMESTAMPTZ,
  "created_at" TIMESTAMPTZ NOT NULL DEFAULT NOW(),
  "updated_at" TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "change_proposals_trip_status_idx" ON "change_proposals" ("trip_id", "status");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "change_proposals_trip_created_idx" ON "change_proposals" ("trip_id", "created_at" DESC);
--> statement-breakpoint
CREATE TABLE IF NOT EXISTS "proposal_votes" (
  "id" TEXT PRIMARY KEY NOT NULL,
  "proposal_id" TEXT NOT NULL REFERENCES "change_proposals"("id") ON DELETE CASCADE,
  "user_id" TEXT NOT NULL REFERENCES "users"("id") ON DELETE CASCADE,
  "vote" TEXT NOT NULL,
  "created_at" TIMESTAMPTZ NOT NULL DEFAULT NOW(),
  "updated_at" TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
--> statement-breakpoint
CREATE UNIQUE INDEX IF NOT EXISTS "proposal_votes_proposal_user_uidx" ON "proposal_votes" ("proposal_id", "user_id");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "proposal_votes_proposal_id_idx" ON "proposal_votes" ("proposal_id");
--> statement-breakpoint
CREATE TABLE IF NOT EXISTS "trip_versions" (
  "id" TEXT PRIMARY KEY NOT NULL,
  "trip_id" TEXT NOT NULL REFERENCES "trips"("id") ON DELETE CASCADE,
  "version_number" INTEGER NOT NULL,
  "label" TEXT NOT NULL,
  "proposal_id" TEXT REFERENCES "change_proposals"("id") ON DELETE SET NULL,
  "created_by" TEXT REFERENCES "users"("id") ON DELETE SET NULL,
  "snapshot" JSONB NOT NULL,
  "created_at" TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
--> statement-breakpoint
CREATE UNIQUE INDEX IF NOT EXISTS "trip_versions_trip_version_uidx" ON "trip_versions" ("trip_id", "version_number");
--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "trip_versions_trip_created_idx" ON "trip_versions" ("trip_id", "created_at" DESC);
