-- =============================================================================
-- postiz-my Initial Database Schema (Migration 0001)
-- =============================================================================
-- Engine Compatibility:
--   - Cloudflare D1 (SQLite 3.x)
--   - Self-hosted SQLite via rusqlite (WAL mode & foreign_keys=ON set at connect)
--
-- Conventions:
--   - Primary keys: TEXT (UUIDv7 strings, lexicographically time-sortable)
--   - Timestamps:   TEXT ISO-8601 UTC ('YYYY-MM-DDTHH:MM:SS.sssZ')
--   - Booleans:     INTEGER 0/1 with CHECK (col IN (0, 1))
--   - JSON fields:  TEXT containing UTF-8 JSON (validated in application layer)
--   - Secrets:      *_enc columns store AEAD-encrypted payloads (mandatory at rest)
--   - No PRAGMA statements in migration SQL for clean Cloudflare D1 execution
-- =============================================================================


-- -----------------------------------------------------------------------------
-- 1. IDENTITY, TENANCY & ACCESS CONTROL
-- -----------------------------------------------------------------------------

CREATE TABLE users (
    id                         TEXT PRIMARY KEY,
    email                      TEXT NOT NULL UNIQUE COLLATE NOCASE,
    password_hash              TEXT,
    name                       TEXT,
    avatar_url                 TEXT,
    is_super_admin             INTEGER NOT NULL DEFAULT 0 CHECK (is_super_admin IN (0, 1)),
    timezone_name              TEXT NOT NULL DEFAULT 'UTC',
    email_prefs                TEXT NOT NULL DEFAULT '{"success":true,"failure":true,"streak":true,"info":true}',
    last_read_notifications_at TEXT,
    sessions_valid_after       TEXT,
    activated                  INTEGER NOT NULL DEFAULT 0 CHECK (activated IN (0, 1)),
    created_at                 TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at                 TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    deleted_at                 TEXT
);

CREATE INDEX idx_users_active_email
    ON users (email)
    WHERE deleted_at IS NULL;


CREATE TABLE organizations (
    id               TEXT PRIMARY KEY,
    name             TEXT NOT NULL,
    slug             TEXT NOT NULL UNIQUE COLLATE NOCASE,
    description      TEXT,
    api_key_hash     TEXT,
    api_key_prefix   TEXT,
    shortlink_mode   TEXT NOT NULL DEFAULT 'ASK' CHECK (shortlink_mode IN ('ASK', 'YES', 'NO')),
    default_utm_json TEXT,
    streak_since     TEXT,
    created_at       TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at       TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    deleted_at       TEXT
);

CREATE UNIQUE INDEX uq_organizations_api_key_hash
    ON organizations (api_key_hash)
    WHERE api_key_hash IS NOT NULL AND deleted_at IS NULL;


CREATE TABLE user_organizations (
    id                TEXT PRIMARY KEY,
    user_id           TEXT NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    organization_id   TEXT NOT NULL REFERENCES organizations (id) ON DELETE CASCADE,
    role              TEXT NOT NULL DEFAULT 'EDITOR'
                      CHECK (role IN ('OWNER', 'ADMIN', 'EDITOR', 'APPROVER', 'CONTRIBUTOR', 'VIEWER')),
    customer_ids_json TEXT, -- NULL = all clients/channels; JSON array of customer IDs for scoped ACLs
    disabled          INTEGER NOT NULL DEFAULT 0 CHECK (disabled IN (0, 1)),
    created_at        TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    UNIQUE (user_id, organization_id)
);

CREATE INDEX idx_user_organizations_org_active
    ON user_organizations (organization_id, role)
    WHERE disabled = 0;

CREATE INDEX idx_user_organizations_user_active
    ON user_organizations (user_id)
    WHERE disabled = 0;


CREATE TABLE org_invitations (
    id              TEXT PRIMARY KEY,
    organization_id TEXT NOT NULL REFERENCES organizations (id) ON DELETE CASCADE,
    email           TEXT NOT NULL COLLATE NOCASE,
    role            TEXT NOT NULL DEFAULT 'EDITOR'
                    CHECK (role IN ('OWNER', 'ADMIN', 'EDITOR', 'APPROVER', 'CONTRIBUTOR', 'VIEWER')),
    token_hash      TEXT NOT NULL UNIQUE,
    invited_by      TEXT REFERENCES users (id) ON DELETE SET NULL,
    expires_at      TEXT NOT NULL,
    accepted_at     TEXT,
    created_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE INDEX idx_org_invitations_org_pending
    ON org_invitations (organization_id, expires_at)
    WHERE accepted_at IS NULL;

CREATE INDEX idx_org_invitations_email
    ON org_invitations (email)
    WHERE accepted_at IS NULL;


-- -----------------------------------------------------------------------------
-- 2. PROVIDER CREDENTIALS, OAUTH STATE, CLIENTS & CHANNELS
-- -----------------------------------------------------------------------------

CREATE TABLE provider_configs (
    id                TEXT PRIMARY KEY,
    organization_id   TEXT REFERENCES organizations (id) ON DELETE CASCADE, -- NULL = global default
    provider_id       TEXT NOT NULL,
    client_id         TEXT,
    client_secret_enc TEXT,
    extra_config_enc  TEXT,
    enabled           INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    updated_at        TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE UNIQUE INDEX uq_provider_configs_global
    ON provider_configs (provider_id)
    WHERE organization_id IS NULL;

CREATE UNIQUE INDEX uq_provider_configs_org
    ON provider_configs (organization_id, provider_id)
    WHERE organization_id IS NOT NULL;


CREATE TABLE oauth_states (
    state           TEXT PRIMARY KEY,
    organization_id TEXT NOT NULL REFERENCES organizations (id) ON DELETE CASCADE,
    user_id         TEXT REFERENCES users (id) ON DELETE CASCADE,
    provider_id     TEXT NOT NULL,
    pkce_verifier   TEXT,
    redirect_uri    TEXT,
    extra_json      TEXT,
    expires_at      TEXT NOT NULL
);

CREATE INDEX idx_oauth_states_expires
    ON oauth_states (expires_at);


CREATE TABLE customers (
    id              TEXT PRIMARY KEY,
    organization_id TEXT NOT NULL REFERENCES organizations (id) ON DELETE CASCADE,
    name            TEXT NOT NULL,
    color           TEXT,
    notes           TEXT,
    created_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    deleted_at      TEXT
);

CREATE UNIQUE INDEX uq_customers_org_name
    ON customers (organization_id, name)
    WHERE deleted_at IS NULL;

CREATE INDEX idx_customers_org_active
    ON customers (organization_id)
    WHERE deleted_at IS NULL;


CREATE TABLE integrations (
    id                       TEXT PRIMARY KEY,
    organization_id          TEXT NOT NULL REFERENCES organizations (id) ON DELETE CASCADE,
    customer_id              TEXT REFERENCES customers (id) ON DELETE SET NULL,
    provider_id              TEXT NOT NULL,
    internal_id              TEXT NOT NULL,
    name                     TEXT NOT NULL,
    custom_name              TEXT,
    profile_handle           TEXT,
    picture_url              TEXT,
    access_token_enc         TEXT NOT NULL,
    refresh_token_enc        TEXT,
    token_expires_at         TEXT,
    scopes_json              TEXT,
    posting_times_json       TEXT NOT NULL DEFAULT '[{"time":480},{"time":720},{"time":1080}]',
    additional_settings_json TEXT,
    custom_instance_url      TEXT,
    in_between_steps         INTEGER NOT NULL DEFAULT 0 CHECK (in_between_steps IN (0, 1)),
    disabled                 INTEGER NOT NULL DEFAULT 0 CHECK (disabled IN (0, 1)),
    refresh_needed           INTEGER NOT NULL DEFAULT 0 CHECK (refresh_needed IN (0, 1)),
    last_health_check_at     TEXT,
    last_error               TEXT,
    created_at               TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at               TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    deleted_at               TEXT
);

CREATE UNIQUE INDEX uq_integrations_org_provider_internal
    ON integrations (organization_id, provider_id, internal_id)
    WHERE deleted_at IS NULL;

CREATE INDEX idx_integrations_org_active
    ON integrations (organization_id, customer_id, disabled)
    WHERE deleted_at IS NULL;

CREATE INDEX idx_integrations_token_expiry
    ON integrations (token_expires_at)
    WHERE deleted_at IS NULL AND disabled = 0 AND token_expires_at IS NOT NULL;

CREATE INDEX idx_integrations_refresh_needed
    ON integrations (organization_id)
    WHERE deleted_at IS NULL AND refresh_needed = 1;


-- -----------------------------------------------------------------------------
-- 3. ORGANIZED MEDIA LIBRARY
-- -----------------------------------------------------------------------------

CREATE TABLE media_folders (
    id              TEXT PRIMARY KEY,
    organization_id TEXT NOT NULL REFERENCES organizations (id) ON DELETE CASCADE,
    name            TEXT NOT NULL,
    parent_id       TEXT REFERENCES media_folders (id) ON DELETE CASCADE,
    created_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE UNIQUE INDEX uq_media_folders_root
    ON media_folders (organization_id, name)
    WHERE parent_id IS NULL;

CREATE UNIQUE INDEX uq_media_folders_nested
    ON media_folders (organization_id, parent_id, name)
    WHERE parent_id IS NOT NULL;

CREATE INDEX idx_media_folders_org_parent
    ON media_folders (organization_id, parent_id);


CREATE TABLE media (
    id               TEXT PRIMARY KEY,
    organization_id  TEXT NOT NULL REFERENCES organizations (id) ON DELETE CASCADE,
    folder_id        TEXT REFERENCES media_folders (id) ON DELETE SET NULL,
    storage_key      TEXT NOT NULL UNIQUE, -- UUID-keyed path preventing traversal
    original_name    TEXT NOT NULL,
    mime_type        TEXT NOT NULL,
    media_type       TEXT NOT NULL CHECK (media_type IN ('image', 'video', 'document')),
    file_size        INTEGER NOT NULL DEFAULT 0 CHECK (file_size >= 0),
    sha256           TEXT,
    width            INTEGER CHECK (width IS NULL OR width > 0),
    height           INTEGER CHECK (height IS NULL OR height > 0),
    duration_ms      INTEGER CHECK (duration_ms IS NULL OR duration_ms >= 0),
    alt_text         TEXT,
    thumbnail_url    TEXT,
    tags_json        TEXT NOT NULL DEFAULT '[]',
    status           TEXT NOT NULL DEFAULT 'ready' CHECK (status IN ('ready', 'processing', 'error')),
    processing_error TEXT,
    created_at       TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    deleted_at       TEXT
);

CREATE INDEX idx_media_org_library
    ON media (organization_id, created_at DESC)
    WHERE deleted_at IS NULL;

CREATE INDEX idx_media_org_folder
    ON media (organization_id, folder_id, created_at DESC)
    WHERE deleted_at IS NULL;

CREATE INDEX idx_media_org_sha256
    ON media (organization_id, sha256)
    WHERE deleted_at IS NULL AND sha256 IS NOT NULL;

CREATE INDEX idx_media_org_status
    ON media (organization_id, status)
    WHERE deleted_at IS NULL;


-- -----------------------------------------------------------------------------
-- 4. EVERGREEN QUEUES, POSTS, EXECUTION DIAGNOSTICS & TAGS
-- -----------------------------------------------------------------------------

CREATE TABLE evergreen_queues (
    id                  TEXT PRIMARY KEY,
    organization_id     TEXT NOT NULL REFERENCES organizations (id) ON DELETE CASCADE,
    name                TEXT NOT NULL,
    color               TEXT,
    schedule_slots_json TEXT NOT NULL DEFAULT '[]',
    timezone_name       TEXT NOT NULL DEFAULT 'UTC',
    paused              INTEGER NOT NULL DEFAULT 0 CHECK (paused IN (0, 1)),
    shuffle             INTEGER NOT NULL DEFAULT 0 CHECK (shuffle IN (0, 1)),
    created_at          TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    deleted_at          TEXT
);

CREATE UNIQUE INDEX uq_evergreen_queues_org_name
    ON evergreen_queues (organization_id, name)
    WHERE deleted_at IS NULL;

CREATE INDEX idx_evergreen_queues_org_active
    ON evergreen_queues (organization_id, paused)
    WHERE deleted_at IS NULL;


CREATE TABLE posts (
    id                   TEXT PRIMARY KEY,
    organization_id      TEXT NOT NULL REFERENCES organizations (id) ON DELETE CASCADE,
    integration_id       TEXT NOT NULL REFERENCES integrations (id) ON DELETE CASCADE,
    group_id             TEXT NOT NULL,
    batch_id             TEXT,
    parent_post_id       TEXT REFERENCES posts (id) ON DELETE CASCADE,
    thread_order         INTEGER NOT NULL DEFAULT 0 CHECK (thread_order >= 0),
    delay_minutes        INTEGER NOT NULL DEFAULT 0 CHECK (delay_minutes >= 0),
    state                TEXT NOT NULL DEFAULT 'DRAFT'
                         CHECK (state IN (
                             'DRAFT',
                             'PENDING_APPROVAL',
                             'CHANGES_REQUESTED',
                             'QUEUE',
                             'PUBLISHING',
                             'PUBLISHED',
                             'UNCONFIRMED',
                             'ERROR'
                         )),
    content              TEXT NOT NULL DEFAULT '',
    title                TEXT,
    media_ids_json       TEXT NOT NULL DEFAULT '[]',
    settings_json        TEXT NOT NULL DEFAULT '{}',
    publish_at           TEXT NOT NULL,
    timezone_name        TEXT NOT NULL DEFAULT 'UTC',
    published_at         TEXT,
    release_id           TEXT,
    release_url          TEXT,
    idempotency_key      TEXT UNIQUE,
    pending_data_json    TEXT,
    locked_by            TEXT,
    locked_until         TEXT,
    attempt_count        INTEGER NOT NULL DEFAULT 0 CHECK (attempt_count >= 0),
    max_attempts         INTEGER NOT NULL DEFAULT 5 CHECK (max_attempts >= 1),
    last_error_code      TEXT,
    last_error_message   TEXT,
    remediation_hint     TEXT,
    recurrence_rule      TEXT,
    recurrence_end_at    TEXT,
    recurrence_max_count INTEGER CHECK (recurrence_max_count IS NULL OR recurrence_max_count > 0),
    recurrence_count     INTEGER NOT NULL DEFAULT 0 CHECK (recurrence_count >= 0),
    evergreen_queue_id   TEXT REFERENCES evergreen_queues (id) ON DELETE SET NULL,
    creation_method      TEXT NOT NULL DEFAULT 'WEB'
                         CHECK (creation_method IN (
                             'WEB', 'API', 'MCP', 'CLI', 'AUTOPOST', 'BULK_CSV', 'EVERGREEN', 'RECURRENCE'
                         )),
    approved_by          TEXT REFERENCES users (id) ON DELETE SET NULL,
    approved_at          TEXT,
    created_by           TEXT REFERENCES users (id) ON DELETE SET NULL,
    created_at           TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at           TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    deleted_at           TEXT
);

-- Primary Calendar range index: sub-50ms window scans for top-level active posts
CREATE INDEX idx_posts_calendar_window
    ON posts (organization_id, publish_at, state, integration_id)
    WHERE deleted_at IS NULL AND parent_post_id IS NULL;

-- Per-channel calendar & next-slot lookup index
CREATE INDEX idx_posts_calendar_channel
    ON posts (organization_id, integration_id, publish_at)
    WHERE deleted_at IS NULL AND parent_post_id IS NULL;

-- Scheduler due-post claim index (tiny partial B-tree, zero temp sort)
CREATE INDEX idx_posts_scheduler_queue
    ON posts (publish_at ASC)
    WHERE deleted_at IS NULL AND state = 'QUEUE';

-- Scheduler expired-lease crash-recovery index (only in-flight publishing rows)
CREATE INDEX idx_posts_scheduler_publishing
    ON posts (locked_until ASC)
    WHERE deleted_at IS NULL AND state = 'PUBLISHING';

-- Cross-channel post group & thread ordering
CREATE INDEX idx_posts_group
    ON posts (organization_id, group_id, thread_order)
    WHERE deleted_at IS NULL;

-- Thread / delayed first-comment child fetch
CREATE INDEX idx_posts_parent
    ON posts (parent_post_id, thread_order)
    WHERE deleted_at IS NULL AND parent_post_id IS NOT NULL;

-- State-filtered lists (approval inbox, drafts, error/unconfirmed diagnostics)
CREATE INDEX idx_posts_org_state_publish
    ON posts (organization_id, state, publish_at ASC)
    WHERE deleted_at IS NULL;

-- Bulk CSV / batch import tracking
CREATE INDEX idx_posts_batch
    ON posts (organization_id, batch_id)
    WHERE deleted_at IS NULL AND batch_id IS NOT NULL;

-- Evergreen recycling selection
CREATE INDEX idx_posts_evergreen
    ON posts (evergreen_queue_id, state, published_at)
    WHERE deleted_at IS NULL AND evergreen_queue_id IS NOT NULL;

-- External platform release_id lookup (webhooks, automations, analytics)
CREATE INDEX idx_posts_release
    ON posts (integration_id, release_id)
    WHERE deleted_at IS NULL AND release_id IS NOT NULL;


CREATE TABLE post_execution_attempts (
    id               TEXT PRIMARY KEY,
    post_id          TEXT NOT NULL REFERENCES posts (id) ON DELETE CASCADE,
    organization_id  TEXT NOT NULL REFERENCES organizations (id) ON DELETE CASCADE,
    attempt_no       INTEGER NOT NULL CHECK (attempt_no >= 1),
    started_at       TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    finished_at      TEXT,
    outcome          TEXT NOT NULL CHECK (outcome IN (
                         'success',
                         'pending',
                         'retryable_error',
                         'rate_limited',
                         'auth_error',
                         'fatal_error',
                         'unconfirmed'
                     )),
    http_status      INTEGER,
    error_code       TEXT,
    provider_message TEXT,
    remediation_hint TEXT,
    request_id       TEXT
);

CREATE UNIQUE INDEX uq_post_execution_attempts_post_no
    ON post_execution_attempts (post_id, attempt_no);

CREATE INDEX idx_post_execution_attempts_org_recent
    ON post_execution_attempts (organization_id, started_at DESC);

CREATE INDEX idx_post_execution_attempts_outcome
    ON post_execution_attempts (organization_id, outcome, started_at DESC);


CREATE TABLE tags (
    id              TEXT PRIMARY KEY,
    organization_id TEXT NOT NULL REFERENCES organizations (id) ON DELETE CASCADE,
    name            TEXT NOT NULL,
    color           TEXT NOT NULL DEFAULT '#612bd3',
    created_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    deleted_at      TEXT
);

CREATE UNIQUE INDEX uq_tags_org_name
    ON tags (organization_id, name)
    WHERE deleted_at IS NULL;


CREATE TABLE post_tags (
    post_id TEXT NOT NULL REFERENCES posts (id) ON DELETE CASCADE,
    tag_id  TEXT NOT NULL REFERENCES tags (id) ON DELETE CASCADE,
    PRIMARY KEY (post_id, tag_id)
);

CREATE INDEX idx_post_tags_tag
    ON post_tags (tag_id, post_id);


-- -----------------------------------------------------------------------------
-- 5. COLLABORATION, CLIENT REVIEW & CONTENT REUSE
-- -----------------------------------------------------------------------------

CREATE TABLE comments (
    id              TEXT PRIMARY KEY,
    organization_id TEXT NOT NULL REFERENCES organizations (id) ON DELETE CASCADE,
    post_id         TEXT NOT NULL REFERENCES posts (id) ON DELETE CASCADE,
    user_id         TEXT REFERENCES users (id) ON DELETE SET NULL,
    display_name    TEXT,
    parent_id       TEXT REFERENCES comments (id) ON DELETE CASCADE,
    content         TEXT NOT NULL,
    anchor_start    INTEGER CHECK (anchor_start IS NULL OR anchor_start >= 0),
    anchor_end      INTEGER CHECK (anchor_end IS NULL OR anchor_end >= 0),
    anchor_quote    TEXT,
    resolved_at     TEXT,
    created_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    deleted_at      TEXT
);

CREATE INDEX idx_comments_post
    ON comments (post_id, created_at ASC)
    WHERE deleted_at IS NULL;

CREATE INDEX idx_comments_parent
    ON comments (parent_id)
    WHERE deleted_at IS NULL AND parent_id IS NOT NULL;


CREATE TABLE review_links (
    id              TEXT PRIMARY KEY,
    organization_id TEXT NOT NULL REFERENCES organizations (id) ON DELETE CASCADE,
    token_hash      TEXT NOT NULL UNIQUE,
    scope_type      TEXT NOT NULL CHECK (scope_type IN ('post', 'group', 'calendar')),
    target_id       TEXT NOT NULL,
    allow_approval  INTEGER NOT NULL DEFAULT 1 CHECK (allow_approval IN (0, 1)),
    allow_comments  INTEGER NOT NULL DEFAULT 1 CHECK (allow_comments IN (0, 1)),
    expires_at      TEXT,
    revoked_at      TEXT,
    created_by      TEXT REFERENCES users (id) ON DELETE SET NULL,
    created_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE INDEX idx_review_links_org_target
    ON review_links (organization_id, scope_type, target_id)
    WHERE revoked_at IS NULL;


CREATE TABLE signatures (
    id               TEXT PRIMARY KEY,
    organization_id  TEXT NOT NULL REFERENCES organizations (id) ON DELETE CASCADE,
    name             TEXT NOT NULL,
    content          TEXT NOT NULL,
    auto_add         INTEGER NOT NULL DEFAULT 0 CHECK (auto_add IN (0, 1)),
    channel_ids_json TEXT, -- NULL = all channels; JSON array of integration IDs
    created_at       TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    deleted_at       TEXT
);

CREATE INDEX idx_signatures_org_active
    ON signatures (organization_id, auto_add)
    WHERE deleted_at IS NULL;


CREATE TABLE sets (
    id              TEXT PRIMARY KEY,
    organization_id TEXT NOT NULL REFERENCES organizations (id) ON DELETE CASCADE,
    name            TEXT NOT NULL,
    category        TEXT NOT NULL DEFAULT 'template'
                    CHECK (category IN ('template', 'hashtags', 'snippet', 'channel_set')),
    content_json    TEXT NOT NULL,
    created_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    deleted_at      TEXT
);

CREATE INDEX idx_sets_org_category
    ON sets (organization_id, category)
    WHERE deleted_at IS NULL;


-- -----------------------------------------------------------------------------
-- 6. WEBHOOKS, RSS AUTOPOST, PLUGS & COMMENT-TO-DM AUTOMATIONS
-- -----------------------------------------------------------------------------

CREATE TABLE webhooks (
    id                   TEXT PRIMARY KEY,
    organization_id      TEXT NOT NULL REFERENCES organizations (id) ON DELETE CASCADE,
    name                 TEXT NOT NULL,
    url                  TEXT NOT NULL,
    secret_enc           TEXT,
    events_json          TEXT NOT NULL DEFAULT '["post.published"]',
    integration_ids_json TEXT, -- NULL = all channels; JSON array of integration IDs
    active               INTEGER NOT NULL DEFAULT 1 CHECK (active IN (0, 1)),
    created_at           TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    deleted_at           TEXT
);

CREATE INDEX idx_webhooks_org_active
    ON webhooks (organization_id, active)
    WHERE deleted_at IS NULL;


CREATE TABLE webhook_deliveries (
    id               TEXT PRIMARY KEY,
    webhook_id       TEXT NOT NULL REFERENCES webhooks (id) ON DELETE CASCADE,
    organization_id  TEXT NOT NULL REFERENCES organizations (id) ON DELETE CASCADE,
    event_type       TEXT NOT NULL,
    payload_json     TEXT NOT NULL,
    status_code      INTEGER,
    response_snippet TEXT,
    success          INTEGER NOT NULL DEFAULT 0 CHECK (success IN (0, 1)),
    attempt_no       INTEGER NOT NULL DEFAULT 1 CHECK (attempt_no >= 1),
    delivered_at     TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE INDEX idx_webhook_deliveries_webhook
    ON webhook_deliveries (webhook_id, delivered_at DESC);

CREATE INDEX idx_webhook_deliveries_org
    ON webhook_deliveries (organization_id, delivered_at DESC);


CREATE TABLE autoposts (
    id                    TEXT PRIMARY KEY,
    organization_id       TEXT NOT NULL REFERENCES organizations (id) ON DELETE CASCADE,
    title                 TEXT NOT NULL,
    feed_url              TEXT NOT NULL,
    last_guid             TEXT,
    last_etag             TEXT,
    last_modified         TEXT,
    template              TEXT,
    include_keywords_json TEXT NOT NULL DEFAULT '[]',
    exclude_keywords_json TEXT NOT NULL DEFAULT '[]',
    max_per_day           INTEGER NOT NULL DEFAULT 5 CHECK (max_per_day >= 1),
    posted_today_count    INTEGER NOT NULL DEFAULT 0 CHECK (posted_today_count >= 0),
    posted_today_date     TEXT, -- 'YYYY-MM-DD' UTC
    target_state          TEXT NOT NULL DEFAULT 'QUEUE'
                          CHECK (target_state IN ('QUEUE', 'DRAFT', 'PENDING_APPROVAL')),
    on_slot               INTEGER NOT NULL DEFAULT 1 CHECK (on_slot IN (0, 1)),
    add_picture           INTEGER NOT NULL DEFAULT 1 CHECK (add_picture IN (0, 1)),
    ai_rewrite            INTEGER NOT NULL DEFAULT 0 CHECK (ai_rewrite IN (0, 1)),
    integration_ids_json  TEXT NOT NULL DEFAULT '[]',
    active                INTEGER NOT NULL DEFAULT 1 CHECK (active IN (0, 1)),
    last_checked_at       TEXT,
    last_error            TEXT,
    created_at            TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    deleted_at            TEXT
);

CREATE INDEX idx_autoposts_org_active
    ON autoposts (organization_id)
    WHERE deleted_at IS NULL;

CREATE INDEX idx_autoposts_due
    ON autoposts (last_checked_at)
    WHERE deleted_at IS NULL AND active = 1;


CREATE TABLE plugs (
    id              TEXT PRIMARY KEY,
    organization_id TEXT NOT NULL REFERENCES organizations (id) ON DELETE CASCADE,
    integration_id  TEXT NOT NULL REFERENCES integrations (id) ON DELETE CASCADE,
    plug_type       TEXT NOT NULL,
    config_json     TEXT NOT NULL DEFAULT '{}',
    active          INTEGER NOT NULL DEFAULT 1 CHECK (active IN (0, 1)),
    created_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    UNIQUE (integration_id, plug_type)
);

CREATE INDEX idx_plugs_org_active
    ON plugs (organization_id, active);


CREATE TABLE plug_runs (
    id          TEXT PRIMARY KEY,
    plug_id     TEXT NOT NULL REFERENCES plugs (id) ON DELETE CASCADE,
    post_id     TEXT NOT NULL REFERENCES posts (id) ON DELETE CASCADE,
    executed_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    result_json TEXT
);

CREATE UNIQUE INDEX uq_plug_runs_plug_post
    ON plug_runs (plug_id, post_id);

CREATE INDEX idx_plug_runs_post
    ON plug_runs (post_id);


CREATE TABLE automations (
    id               TEXT PRIMARY KEY,
    organization_id  TEXT NOT NULL REFERENCES organizations (id) ON DELETE CASCADE,
    name             TEXT NOT NULL,
    platform         TEXT NOT NULL,
    trigger_json     TEXT NOT NULL,
    reply_json       TEXT NOT NULL DEFAULT '[]',
    dm_json          TEXT NOT NULL DEFAULT '[]',
    channel_ids_json TEXT NOT NULL DEFAULT '[]',
    active           INTEGER NOT NULL DEFAULT 1 CHECK (active IN (0, 1)),
    created_at       TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    deleted_at       TEXT
);

CREATE INDEX idx_automations_org_active
    ON automations (organization_id, platform, active)
    WHERE deleted_at IS NULL;


CREATE TABLE automation_runs (
    id              TEXT PRIMARY KEY,
    automation_id   TEXT NOT NULL REFERENCES automations (id) ON DELETE CASCADE,
    organization_id TEXT NOT NULL REFERENCES organizations (id) ON DELETE CASCADE,
    integration_id  TEXT NOT NULL REFERENCES integrations (id) ON DELETE CASCADE,
    event_id        TEXT NOT NULL,
    release_id      TEXT NOT NULL,
    sender_id       TEXT NOT NULL,
    status          TEXT NOT NULL DEFAULT 'QUEUED'
                    CHECK (status IN ('QUEUED', 'SENT', 'SKIPPED', 'FAILED')),
    reason          TEXT,
    created_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE UNIQUE INDEX uq_automation_runs_event
    ON automation_runs (integration_id, event_id);

CREATE UNIQUE INDEX uq_automation_runs_sender
    ON automation_runs (automation_id, release_id, sender_id);

CREATE INDEX idx_automation_runs_queue
    ON automation_runs (integration_id, created_at ASC)
    WHERE status = 'QUEUED';

CREATE INDEX idx_automation_runs_org_recent
    ON automation_runs (organization_id, created_at DESC);


-- -----------------------------------------------------------------------------
-- 7. HISTORICAL ANALYTICS & NATIVE SHORT LINKS
-- -----------------------------------------------------------------------------

CREATE TABLE analytics_snapshots (
    id              TEXT PRIMARY KEY,
    organization_id TEXT NOT NULL REFERENCES organizations (id) ON DELETE CASCADE,
    integration_id  TEXT NOT NULL REFERENCES integrations (id) ON DELETE CASCADE,
    post_id         TEXT REFERENCES posts (id) ON DELETE CASCADE, -- NULL = account-level daily snapshot
    snapshot_date   TEXT NOT NULL, -- 'YYYY-MM-DD'
    impressions     INTEGER NOT NULL DEFAULT 0,
    reach           INTEGER NOT NULL DEFAULT 0,
    likes           INTEGER NOT NULL DEFAULT 0,
    comments        INTEGER NOT NULL DEFAULT 0,
    shares          INTEGER NOT NULL DEFAULT 0,
    saves           INTEGER NOT NULL DEFAULT 0,
    clicks          INTEGER NOT NULL DEFAULT 0,
    followers       INTEGER NOT NULL DEFAULT 0,
    video_views     INTEGER NOT NULL DEFAULT 0,
    raw_json        TEXT,
    collected_at    TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

-- Split partial unique indexes guarantee idempotent upserts for both NULL and non-NULL post_id
CREATE UNIQUE INDEX uq_analytics_snapshots_account
    ON analytics_snapshots (organization_id, integration_id, snapshot_date)
    WHERE post_id IS NULL;

CREATE UNIQUE INDEX uq_analytics_snapshots_post
    ON analytics_snapshots (organization_id, integration_id, post_id, snapshot_date)
    WHERE post_id IS NOT NULL;

CREATE INDEX idx_analytics_snapshots_org_date
    ON analytics_snapshots (organization_id, snapshot_date DESC, integration_id);

CREATE INDEX idx_analytics_snapshots_post_date
    ON analytics_snapshots (post_id, snapshot_date DESC)
    WHERE post_id IS NOT NULL;


CREATE TABLE short_links (
    id              TEXT PRIMARY KEY,
    organization_id TEXT NOT NULL REFERENCES organizations (id) ON DELETE CASCADE,
    code            TEXT NOT NULL UNIQUE,
    target_url      TEXT NOT NULL,
    post_id         TEXT REFERENCES posts (id) ON DELETE SET NULL,
    clicks          INTEGER NOT NULL DEFAULT 0 CHECK (clicks >= 0),
    created_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE INDEX idx_short_links_org_recent
    ON short_links (organization_id, created_at DESC);

CREATE INDEX idx_short_links_post
    ON short_links (post_id)
    WHERE post_id IS NOT NULL;


-- -----------------------------------------------------------------------------
-- 8. NOTIFICATIONS, ANNOUNCEMENTS, AUDIT LOGS & TRANSACTIONAL JOB QUEUE
-- -----------------------------------------------------------------------------

CREATE TABLE notifications (
    id              TEXT PRIMARY KEY,
    organization_id TEXT NOT NULL REFERENCES organizations (id) ON DELETE CASCADE,
    user_id         TEXT REFERENCES users (id) ON DELETE CASCADE, -- NULL = org-wide
    level           TEXT NOT NULL DEFAULT 'info' CHECK (level IN ('info', 'success', 'warning', 'error')),
    title           TEXT NOT NULL,
    content         TEXT NOT NULL,
    link            TEXT,
    read_at         TEXT,
    created_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE INDEX idx_notifications_org_user
    ON notifications (organization_id, user_id, created_at DESC);

CREATE INDEX idx_notifications_unread
    ON notifications (organization_id, user_id, created_at DESC)
    WHERE read_at IS NULL;


CREATE TABLE announcements (
    id          TEXT PRIMARY KEY,
    title       TEXT NOT NULL,
    description TEXT NOT NULL,
    color       TEXT NOT NULL DEFAULT 'INFO' CHECK (color IN ('INFO', 'WARNING', 'ERROR')),
    active      INTEGER NOT NULL DEFAULT 1 CHECK (active IN (0, 1)),
    created_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE INDEX idx_announcements_active
    ON announcements (created_at DESC)
    WHERE active = 1;


CREATE TABLE audit_logs (
    id              TEXT PRIMARY KEY,
    organization_id TEXT REFERENCES organizations (id) ON DELETE SET NULL,
    actor_user_id   TEXT REFERENCES users (id) ON DELETE SET NULL,
    action          TEXT NOT NULL,
    target_type     TEXT NOT NULL,
    target_id       TEXT,
    metadata_json   TEXT,
    created_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE INDEX idx_audit_logs_org_recent
    ON audit_logs (organization_id, created_at DESC);

CREATE INDEX idx_audit_logs_target
    ON audit_logs (target_type, target_id, created_at DESC);


CREATE TABLE job_queue (
    id              TEXT PRIMARY KEY,
    organization_id TEXT REFERENCES organizations (id) ON DELETE CASCADE,
    job_type        TEXT NOT NULL,
    payload_json    TEXT NOT NULL DEFAULT '{}',
    run_at          TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    status          TEXT NOT NULL DEFAULT 'pending'
                    CHECK (status IN ('pending', 'running', 'done', 'failed')),
    locked_by       TEXT,
    locked_until    TEXT,
    attempts        INTEGER NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    max_attempts    INTEGER NOT NULL DEFAULT 5 CHECK (max_attempts >= 1),
    last_error      TEXT,
    created_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE INDEX idx_job_queue_pending
    ON job_queue (run_at ASC)
    WHERE status = 'pending';

CREATE INDEX idx_job_queue_running
    ON job_queue (locked_until ASC)
    WHERE status = 'running';

CREATE INDEX idx_job_queue_org_recent
    ON job_queue (organization_id, created_at DESC);

CREATE INDEX idx_job_queue_cleanup
    ON job_queue (status, updated_at);


-- -----------------------------------------------------------------------------
-- 9. AI COPILOT / AGENT CHAT HISTORY
-- -----------------------------------------------------------------------------

CREATE TABLE ai_conversations (
    id              TEXT PRIMARY KEY,
    organization_id TEXT NOT NULL REFERENCES organizations (id) ON DELETE CASCADE,
    user_id         TEXT NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    title           TEXT,
    model           TEXT,
    context_json    TEXT,
    created_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    updated_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    deleted_at      TEXT
);

CREATE INDEX idx_ai_conversations_org_user
    ON ai_conversations (organization_id, user_id, updated_at DESC)
    WHERE deleted_at IS NULL;


CREATE TABLE ai_messages (
    id               TEXT PRIMARY KEY,
    conversation_id  TEXT NOT NULL REFERENCES ai_conversations (id) ON DELETE CASCADE,
    organization_id  TEXT NOT NULL REFERENCES organizations (id) ON DELETE CASCADE,
    role             TEXT NOT NULL CHECK (role IN ('system', 'user', 'assistant', 'tool')),
    content          TEXT NOT NULL,
    tool_calls_json  TEXT,
    tool_result_json TEXT,
    tokens_used      INTEGER CHECK (tokens_used IS NULL OR tokens_used >= 0),
    created_at       TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE INDEX idx_ai_messages_conversation
    ON ai_messages (conversation_id, created_at ASC);
