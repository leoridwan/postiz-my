# `postiz-my` Database Architecture (SQLite & Cloudflare D1)

> **Migration Source of Truth:** [`migrations/0001_initial.sql`](../../migrations/0001_initial.sql)  
> **Targets:** Cloudflare D1 (SQLite 3.x) **and** Self-Hosted SQLite (`rusqlite`, WAL mode, `foreign_keys = ON`)  
> **Scope:** 34 tables, 74 explicit indexes — 100% Postiz feature parity plus verified P0/P1 security, reliability, RBAC, approval, media, and analytics improvements.

---

## 1. Design Goals

1. **One Schema, Two Deployment Modes:** Identical forward-only SQL migrations (`migrations/NNNN_*.sql`) execute unmodified on both **Cloudflare D1** (edge serverless) and **self-hosted SQLite** (`rusqlite` inside the single Rust binary). Zero Temporal, zero Elasticsearch, zero mandatory Redis.
2. **Security-by-Default at Rest:** Every OAuth token (`access_token_enc`, `refresh_token_enc`), provider app secret (`client_secret_enc`, `extra_config_enc`), and webhook HMAC secret (`secret_enc`) is stored exclusively as an AEAD-encrypted ciphertext column (`*_enc`). API keys, invitation tokens, and review links are stored strictly as cryptographic hashes (`*_hash`). Media files use opaque `UUID`-keyed `storage_key` values to eliminate path-traversal vulnerabilities.
3. **Strict Idempotency & Crash-Safe Scheduling:** `posts` carries a `UNIQUE` `idempotency_key`, lease columns (`locked_by`, `locked_until`), and an immutable `post_execution_attempts` diagnostic ledger. Post-publish side effects (webhooks, notifications, plugs, streaks) are decoupled into `job_queue` so downstream failures can never cause duplicate social-media publishing loops.
4. **Sub-50 ms Calendar & Hot-Path Queries:** Partial B-tree indexes isolate active, top-level, due, and in-flight rows so calendar windows remain fast (< 2 ms in SQLite on 2,000+ posts) with zero full table scans and zero temporary B-tree sorts.
5. **DST-Safe Scheduling:** Every timestamp is stored as canonical ISO-8601 UTC (`YYYY-MM-DDTHH:MM:SS.sssZ`), paired with explicit IANA timezone strings (`timezone_name`, e.g., `Asia/Kuala_Lumpur`, `America/New_York`) rather than legacy integer UTC offsets.

---

## 2. Table Groups (34 Tables)

### Group 1 — Identity, Tenancy & Granular RBAC
| Table | Purpose & Key Improvements |
|---|---|
| `users` | Account credentials (`password_hash` Argon2id), `is_super_admin`, IANA `timezone_name`, JSON `email_prefs`, `last_read_notifications_at`, and `sessions_valid_after` for instant global session revocation. |
| `organizations` | Multi-tenant workspace root with unique `slug`, hashed org API key (`api_key_hash` + non-secret `api_key_prefix`), `shortlink_mode` (`ASK`/`YES`/`NO`), `default_utm_json`, and `streak_since`. |
| `user_organizations` | Granular 6-tier RBAC (`OWNER`, `ADMIN`, `EDITOR`, `APPROVER`, `CONTRIBUTOR`, `VIEWER`) plus `customer_ids_json` (`NULL` = full workspace access; JSON array = client/brand-scoped ACL). |
| `org_invitations` | Expiring, hashed (`token_hash`) team invites with target role and inviter tracking. |

### Group 2 — Provider Credentials, OAuth State, Clients & Channels
| Table | Purpose & Key Improvements |
|---|---|
| `provider_configs` | Admin-UI-managed OAuth app credentials (`client_id`, `client_secret_enc`, `extra_config_enc`) scoped globally (`organization_id IS NULL`) or per-org, with env-var fallback. Eliminates editing 150+ `.env` vars and restarting containers. |
| `oauth_states` | Short-lived server-side PKCE (`pkce_verifier`) and CSRF `state` store, eliminating cross-domain/reverse-proxy `"Invalid state"` loops. |
| `customers` | Client/brand channel folders (agency workspace scoping). |
| `integrations` | Connected social channels with mandatory encrypted `access_token_enc` / `refresh_token_enc`, `token_expires_at` (indexed for proactive refresh), `scopes_json`, `posting_times_json`, `custom_instance_url`, `in_between_steps` (page picker), `refresh_needed`, and health telemetry (`last_health_check_at`, `last_error`). |

### Group 3 — Organized Media Library
| Table | Purpose & Key Improvements |
|---|---|
| `media_folders` | Hierarchical folders (`parent_id` self-FK) with sibling name uniqueness. |
| `media` | UUID-keyed `storage_key` (path-traversal proof), `media_type` (`image`/`video`/`document`), `sha256` (org-level dedup), dimensions/duration, `alt_text`, `thumbnail_url`, `tags_json`, and async transcoding `status` (`ready`/`processing`/`error`). Indexed newest-first (`created_at DESC`). |

### Group 4 — Evergreen Queues, Posts, Execution History & Tags
| Table | Purpose & Key Improvements |
|---|---|
| `evergreen_queues` | Category-based recycling queues with weekly `schedule_slots_json`, IANA `timezone_name`, `paused`, and `shuffle`. |
| `posts` | Unified post, thread/first-comment (`parent_post_id`, `thread_order`, `delay_minutes`), and multi-channel group (`group_id`) model. Full approval + publishing state machine (`DRAFT`, `PENDING_APPROVAL`, `CHANGES_REQUESTED`, `QUEUE`, `PUBLISHING`, `PUBLISHED`, `UNCONFIRMED`, `ERROR`), `idempotency_key`, `pending_data_json` (async container polling), lease columns (`locked_by`, `locked_until`), RFC-5545 `recurrence_rule` + limits, `evergreen_queue_id`, `batch_id` (CSV import), `creation_method`, and `approved_by`/`approved_at`. |
| `post_execution_attempts` | Structured per-attempt diagnostic log (`outcome`, `http_status`, `error_code`, `provider_message`, `remediation_hint`, `request_id`) powering actionable UI error drawers and Admin Inspector. |
| `tags` / `post_tags` | Color-coded many-to-many post taxonomy. |

### Group 5 — Collaboration, Client Review & Reusable Content
| Table | Purpose & Key Improvements |
|---|---|
| `comments` | Internal and guest (`display_name`) threaded (`parent_id`) inline text-anchored (`anchor_start`, `anchor_end`, `anchor_quote`) review comments with `resolved_at`. |
| `review_links` | Expiring, revocable, hashed (`token_hash`) client review links scoped to `post`, `group`, or `calendar` with `allow_approval` and `allow_comments` toggles. |
| `signatures` | Reusable footers with `auto_add` and optional per-channel scoping (`channel_ids_json`). |
| `sets` | Reusable `template`, `hashtags`, `snippet`, and `channel_set` presets (`content_json`). |

### Group 6 — Webhooks, RSS Auto-Post, Plugs & Social Automations
| Table | Purpose & Key Improvements |
|---|---|
| `webhooks` / `webhook_deliveries` | Outbound HTTP webhooks with encrypted HMAC secret (`secret_enc`), event/channel filters, and full delivery audit history (`status_code`, `response_snippet`, `success`, `attempt_no`). |
| `autoposts` | Conditional RSS/Atom poller (`last_etag`, `last_modified`, `last_guid`), keyword include/exclude filters, daily cap (`max_per_day`, `posted_today_count`, `posted_today_date`), caption `template`, optional `ai_rewrite`, and `target_state` (`QUEUE`/`DRAFT`/`PENDING_APPROVAL`). |
| `plugs` / `plug_runs` | Per-channel engagement triggers (auto-repost / auto-plug) with `(plug_id, post_id)` deduplication. |
| `automations` / `automation_runs` | Comment-to-DM / auto-reply rules with FIFO per-channel queue (`status = 'QUEUED'`) and dual deduplication `(integration_id, event_id)` and `(automation_id, release_id, sender_id)`. |

### Group 7 — Historical Analytics & Native Short Links
| Table | Purpose & Key Improvements |
|---|---|
| `analytics_snapshots` | Persisted daily account-level (`post_id IS NULL`) and post-level (`post_id IS NOT NULL`) metric snapshots (`impressions`, `reach`, `likes`, `comments`, `shares`, `saves`, `clicks`, `followers`, `video_views`, `raw_json`) so historical trends survive platform API retention windows. |
| `short_links` | Built-in `/s/:code` redirector with click counter and optional `post_id` attribution. |

### Group 8 — Notifications, Announcements, Audit & Job Queue
| Table | Purpose & Key Improvements |
|---|---|
| `notifications` | Per-user or org-wide (`user_id IS NULL`) in-app alerts with `level` and `read_at`. |
| `announcements` | Global SuperAdmin top banners (`INFO`, `WARNING`, `ERROR`). |
| `audit_logs` | Immutable security & workflow audit trail (approvals, role changes, API key rotations, provider config updates). |
| `job_queue` | Transactional SQLite/D1 background job queue (`pending`, `running`, `done`, `failed`) with `run_at`, lease expiry (`locked_by`, `locked_until`), and retry counters. |

### Group 9 — AI Copilot / Agent History
| Table | Purpose & Key Improvements |
|---|---|
| `ai_conversations` / `ai_messages` | Lightweight replacement for Postiz's ~25 Mastra tables, storing multi-turn agent threads, tool calls/results (`tool_calls_json`, `tool_result_json`), and token accounting. |

---

## 3. Indexing Strategy & Sub-50 ms Calendar Performance

### Why Original Postiz Calendar Slowed Down (30s+ with 50+ posts)
Original Postiz loaded heavy relational graphs (full HTML content, nested settings JSON, comments, tags) without a tight partial range index on top-level scheduled posts.

### How `postiz-my` Keeps Calendar Queries < 50 ms (Even with 1,000–10,000+ Posts)

1. **Bounded Lightweight Projection Query:**
   The Calendar endpoint (`GET /api/posts/calendar?start=...&end=...`) selects **only** display fields (`id`, `integration_id`, `group_id`, `state`, `publish_at`, `title`, `substr(content, 1, 160)`, thumbnail preview) — never full article bodies, `settings_json`, or `pending_data_json` — strictly bounded to the visible window (`[start, end)`).
2. **Dedicated Partial Range Index (`idx_posts_calendar_window`):**
   ```sql
   CREATE INDEX idx_posts_calendar_window
       ON posts (organization_id, publish_at, state, integration_id)
       WHERE deleted_at IS NULL AND parent_post_id IS NULL;
   ```
   - Excludes soft-deleted rows and thread child comments (`parent_post_id IS NULL`), shrinking the index B-tree dramatically.
   - Leading columns `(organization_id, publish_at)` serve both the tenant isolation filter and the date range scan (`publish_at >= ? AND publish_at < ?`) in exact `ORDER BY publish_at ASC` order — **zero temp B-tree sort**.
   - Trailing columns `(state, integration_id)` allow index-level filtering when users toggle channels or post states in the sidebar.
3. **Single-Equality Partial Indexes for SQLite's Query Planner:**
   SQLite's partial-index matcher checks syntactic implication (`WHERE x = 'A'` does **not** automatically match an index defined with `WHERE x IN ('A', 'B')`). Therefore, hot worker states use dedicated single-equality partial indexes:
   - `idx_posts_scheduler_queue` (`WHERE deleted_at IS NULL AND state = 'QUEUE'`)
   - `idx_posts_scheduler_publishing` (`WHERE deleted_at IS NULL AND state = 'PUBLISHING'`)
   - `idx_job_queue_pending` (`WHERE status = 'pending'`)
   - `idx_job_queue_running` (`WHERE status = 'running'`)
4. **Verified `EXPLAIN QUERY PLAN` (SQLite 3.49.1, 2,000 seeded posts & 500 jobs):**
   | Hot Query | Index Used | Plan Result | Measured Time |
   |---|---|---|---|
   | Calendar month window (166 rows) | `idx_posts_calendar_window` | `SEARCH posts USING INDEX` (no sort) | **~1.1 ms** |
   | Due posts to publish (`LIMIT 25`) | `idx_posts_scheduler_queue` | `SEARCH posts USING INDEX` (no sort) | **~0.13 ms** |
   | Expired publish lease reclaim | `idx_posts_scheduler_publishing` | `SEARCH posts USING INDEX` (no sort) | **~0.10 ms** |
   | Approval inbox (`PENDING_APPROVAL`) | `idx_posts_org_state_publish` | `SEARCH posts USING INDEX` (no sort) | **~0.05 ms** |
   | Background job claim (`LIMIT 10`) | `idx_job_queue_pending` | `SEARCH job_queue USING INDEX` (no sort) | **~0.06 ms** |
   | Expired job lease reclaim | `idx_job_queue_running` | `SEARCH job_queue USING INDEX` (no sort) | **~0.05 ms** |
   | Completed job cleanup | `idx_job_queue_cleanup` | `SEARCH job_queue USING INDEX` | **~0.04 ms** |

5. **Split Partial Unique Indexes for Nullable Keys (Idempotent Upserts):**
   In SQLite, standard `UNIQUE(a, b, c)` treats multiple `NULL` values in `c` as distinct. To guarantee true idempotent `INSERT ... ON CONFLICT DO UPDATE` upserts on tables with nullable scoping columns, we pair two partial unique indexes:
   - `analytics_snapshots`: `uq_analytics_snapshots_account (... WHERE post_id IS NULL)` and `uq_analytics_snapshots_post (... WHERE post_id IS NOT NULL)`
   - `provider_configs`: `uq_provider_configs_global (... WHERE organization_id IS NULL)` and `uq_provider_configs_org (... WHERE organization_id IS NOT NULL)`
   - `media_folders`: `uq_media_folders_root (... WHERE parent_id IS NULL)` and `uq_media_folders_nested (... WHERE parent_id IS NOT NULL)`

   Example idempotent account-level analytics upsert:
   ```sql
   INSERT INTO analytics_snapshots (
       id, organization_id, integration_id, post_id, snapshot_date, impressions, reach, likes
   ) VALUES (?1, ?2, ?3, NULL, ?4, ?5, ?6, ?7)
   ON CONFLICT (organization_id, integration_id, snapshot_date) WHERE post_id IS NULL
   DO UPDATE SET
       impressions  = excluded.impressions,
       reach        = excluded.reach,
       likes        = excluded.likes,
       collected_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now');
   ```

---

## 4. Cloudflare D1 & Self-Hosted SQLite Compatibility Rules

All future migrations (`0002_*.sql`, `0003_*.sql`, ...) **must** adhere to these rules so D1 and `rusqlite` stay 100% compatible:

| Rule | Standard in `postiz-my` | Forbidden (Breaks D1 or SQLite) |
|---|---|---|
| **Primary Keys** | `TEXT PRIMARY KEY` (UUIDv7) | `UUID`, `SERIAL`, `BIGSERIAL`, `GEN_RANDOM_UUID()` |
| **Timestamps** | `TEXT` ISO-8601 UTC (`(strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))`) | `TIMESTAMPTZ`, `NOW()`, `CURRENT_TIMESTAMP` (lacks `T`/`Z` milliseconds) |
| **Booleans** | `INTEGER NOT NULL DEFAULT 0 CHECK (col IN (0, 1))` | `BOOLEAN`, `TRUE`/`FALSE` literals in DDL |
| **Enums** | `TEXT NOT NULL CHECK (col IN (...))` | `CREATE TYPE ... AS ENUM` |
| **JSON** | `TEXT` (validated via `serde_json` in Rust/Worker) | `JSONB`, Postgres `->` / `@>` operators, `TEXT[]` arrays |
| **PRAGMAs** | Configured at **connection open** in Rust (never in `.sql` files) | `PRAGMA journal_mode = WAL;` inside `migrations/*.sql` (rejected by D1) |
| **Row Locking** | Optimistic atomic `UPDATE ... WHERE id IN (SELECT ...) AND state = 'QUEUE' RETURNING *` | `SELECT ... FOR UPDATE SKIP LOCKED` |
| **Schema Changes** | Forward-only `ALTER TABLE ADD COLUMN` or table-rebuild pattern | `ALTER TABLE ... ADD CONSTRAINT`, `ALTER COLUMN TYPE` |
| **Token Preservation** | On OAuth reconnect, use `refresh_token_enc = COALESCE(?new_rt, refresh_token_enc)` | Blind `SET refresh_token_enc = ?new_rt` (causes YouTube/GMB 1-hour expiry loop) |

### Atomic Job / Post Claim Pattern (SQLite & D1 Safe)
Instead of PostgreSQL's `FOR UPDATE SKIP LOCKED`, workers atomically claim a batch inside a single statement (supported since SQLite 3.35 and in Cloudflare D1):

```sql
UPDATE posts
SET state        = 'PUBLISHING',
    locked_by    = ?worker_id,
    locked_until = ?lease_expiry_iso,
    updated_at   = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
WHERE id IN (
    SELECT id
    FROM posts
    WHERE deleted_at IS NULL
      AND state = 'QUEUE'
      AND publish_at <= ?now_iso
    ORDER BY publish_at ASC
    LIMIT ?batch_size
)
  AND state = 'QUEUE'
RETURNING *;
```
Because SQLite serializes writers atomically per transaction (and D1 executes each query/batch atomically on its single-threaded Durable Object SQLite instance), two concurrent workers can never claim the same post.

---

## 5. Running Migrations on Both Targets

### Target A: Cloudflare D1
D1 tracks applied migrations automatically in its built-in `d1_migrations` table using the `migrations/` directory configured in `wrangler.toml`:

```toml
[[d1_databases]]
binding = "DB"
database_name = "postiz-my"
database_id = "<your-d1-database-id>"
migrations_dir = "migrations"
```

```bash
# Local D1 (Miniflare)
wrangler d1 migrations apply postiz-my --local

# Remote production D1
wrangler d1 migrations apply postiz-my --remote
```

### Target B: Self-Hosted SQLite (`rusqlite`)
1. **Connection Initialization (every connection opened from the pool):**
   ```sql
   PRAGMA journal_mode = WAL;
   PRAGMA synchronous = NORMAL;
   PRAGMA foreign_keys = ON;
   PRAGMA busy_timeout = 5000;
   PRAGMA temp_store = MEMORY;
   PRAGMA cache_size = -64000; -- 64 MiB page cache
   ```
2. **Embedded Forward-Only Migration Runner:**
   At server boot (before starting HTTP listeners or Tokio scheduler workers), the Rust binary embeds `migrations/*.sql` via `include_str!`, creates `d1_migrations (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT UNIQUE NOT NULL, applied_at TEXT NOT NULL)` if absent, and executes each unapplied migration in lexical order inside an `IMMEDIATE` transaction. Using the same `d1_migrations` tracking table name makes migrating a database file directly between self-hosted SQLite and Cloudflare D1 seamless.
