-- =============================================================================
-- postiz-my Migration 0002: D1 Media Blobs Fallback (Zero-Card Cloudflare Free)
-- =============================================================================
-- Used automatically by postiz-worker when no R2 bucket binding (`MEDIA_BUCKET`)
-- is configured (e.g. Cloudflare Workers Free accounts without R2 enabled).
-- When R2 IS bound, postiz-worker uses R2 and leaves this table empty.
-- =============================================================================

CREATE TABLE IF NOT EXISTS media_blobs (
    storage_key  TEXT PRIMARY KEY,
    content_type TEXT NOT NULL,
    data_b64     TEXT NOT NULL,
    byte_size    INTEGER NOT NULL CHECK (byte_size >= 0),
    created_at   TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
