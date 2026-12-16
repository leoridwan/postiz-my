-- =============================================================================
-- postiz-my Migration 0003: Security Hardening
-- =============================================================================
-- 1. Persist client-scoped ACLs (`customer_ids_json`) on org invitations (S-4).
-- 2. Edge/SQLite-compatible sliding-window `rate_limits` table (S-7).
-- =============================================================================

ALTER TABLE org_invitations ADD COLUMN customer_ids_json TEXT;

CREATE TABLE IF NOT EXISTS rate_limits (
    bucket_key    TEXT PRIMARY KEY,
    window_start  INTEGER NOT NULL,
    hit_count     INTEGER NOT NULL DEFAULT 1 CHECK (hit_count >= 0),
    expires_at    INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_rate_limits_expires
    ON rate_limits (expires_at);
