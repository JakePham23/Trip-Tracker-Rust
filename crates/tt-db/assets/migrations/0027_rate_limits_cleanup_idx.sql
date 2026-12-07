CREATE INDEX IF NOT EXISTS "idx_rate_limits_cleanup" ON "rate_limits" ("window_started_at", "blocked_until");
