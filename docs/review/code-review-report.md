# `postiz-my` Security, Architecture & API-Contract Code Review Report

**Reviewer:** Code Reviewer Agent  
**Scope:** `crates/core/src/`, `crates/server/src/`, `crates/worker/src/`, `frontend/src/`, `migrations/0001_initial.sql`, `wrangler.toml`, `Dockerfile`, `docker-compose.yml`, `.env.example`, `LICENSE`, `NOTICE`  
**Status:** Read-only adversarial audit complete (no source files modified).

---

## Executive Summary

The core cryptographic primitives (`crypto.rs`: AES-256-GCM, PBKDF2-HMAC-SHA256 with `subtle::ConstantTimeEq`, domain-separated HS256 JWTs), UUID storage-key validation (`security::validate_storage_key`), 6-role RBAC helper (`security::Role`), and Wasm portability of `postiz-core` (zero non-Wasm imports outside `#[cfg(test)]`) are well-engineered.

However, this review uncovered **7 CRITICAL**, **16 HIGH**, **11 MEDIUM**, and **6 LOW** findings across:
1. **Security (Postiz CVE classes):** Same-origin stored XSS via `/media/files/:key`, plaintext secret storage/leakage (Discord webhook URL & two-step OAuth `TargetOption.access_token`), unauthenticated public review link scope escape, cross-tenant IDORs (`create_plug`, `create_comment`, `admin_overview` global `job_queue`), OAuth state/CSRF bypass, SSRF redirect bypass + broken IPv6 check in duplicate `validate_instance_url`, and password reset token replay / dev-mode exposure.
2. **Frontend ↔ Backend API Contract:** **14 concrete mismatches** that break core user flows at runtime (OAuth browser callback path, Short Links list/create, Webhook test crash, Evergreen partial updates, Comment-to-DM `reply`/`dm`, Analytics KPIs/charts/heatmap/top posts, Bulk CSV preview icons/row numbers, Recurrence `RRULE:` prefix, Org Default UTM keys, Workspace Calendar Review Link `target_id`, AI Setup `extra_config`).
3. **Database, Docker & Cloudflare Workers:** `short_links` FK violation on post creation (`short_link: true`), `wrangler.toml` `run_worker_first` missing `/public/*` & `/media/files/*`, `D1DatabaseAdapter::execute` `.unwrap_or(1)` breaking `updated == 0` guards, `Dockerfile`/`docker-compose.yml` env var mismatches (`STORAGE_DIR` vs `MEDIA_DIR`, `?mode=rwc` not stripped in `sqlite.rs`), and 6 provider env var name mismatches in `worker/src/lib.rs` & `.env.example`.

| Severity | Security | API Contract | DB / Runtime / CF / Docker | AGPL-3.0 | Total |
|---|---:|---:|---:|---:|---:|
| **CRITICAL** | 4 | 2 | 1 | 0 | **7** |
| **HIGH** | 7 | 7 | 2 | 0 | **16** |
| **MEDIUM** | 3 | 3 | 4 | 1 | **11** |
| **LOW** | 2 | 2 | 1 | 1 | **6** |
| **Total** | **16** | **14** | **8** | **2** | **40** |

---

## CRITICAL Findings

### C-1. Same-Origin Stored XSS via Unrestricted Media Upload MIME/Extension on `/media/files/:key`
- **Category:** Security (XSS / CSP)
- **Location:**
  - `crates/core/src/api/media.rs:52-61` (`serve_media_file`)
  - `crates/core/src/api/media.rs:73-101` (`safe_extension`)
  - `crates/core/src/api/media.rs:189-235, 354-402, 405-474` (`upload_media`, `import_media_from_url`, `persist_media_bytes`)
  - `crates/core/src/ports.rs:494-504` (`ApiResponse::bytes`)
- **Details:** `upload_media` and `import_media_from_url` do not restrict uploaded `mime_type` or file extension to a safe media allowlist. `safe_extension` falls back to preserving user-supplied extensions (`html`, `htm`, `svg`, `xml`, `xhtml`, `js`). `serve_media_file` then serves those files directly on the **same origin** as the app and `/api/v1/*` with the attacker's `Content-Type` (`text/html`, `image/svg+xml`) and no `Content-Security-Policy: sandbox` or `Content-Disposition: attachment`. Because the frontend also stores the session JWT in `localStorage` (`frontend/src/lib/api.ts:45, 72`), any Contributor/Editor who uploads an HTML or SVG file can execute JavaScript in the origin of an Admin/Owner who views the URL, enabling full workspace takeover.
- **Fix:**
  1. Enforce a strict MIME + extension allowlist on upload/import (`image/jpeg`, `image/png`, `image/gif`, `image/webp`, `image/avif`, `video/mp4`, `video/quicktime`, `video/webm`, `application/pdf`) and reject `text/html`, `image/svg+xml`, `application/xhtml+xml`, `application/javascript`, etc.
  2. On `/media/files/:key`, always set `Content-Security-Policy: default-src 'none'; sandbox` and `X-Content-Type-Options: nosniff`, and set `Content-Disposition: attachment` for non-image/non-video MIME types.

### C-2. Public Client Review Link Scope Escape (Unauthenticated Cross-Post Approval, Comment & Read)
- **Category:** Security (Broken Access Control / IDOR)
- **Location:**
  - `crates/core/src/api/posts.rs:1939-2002` (`public_review_comment`)
  - `crates/core/src/api/posts.rs:2012-2089` (`public_review_decision`)
  - `crates/core/src/api/posts.rs:1745-1803` (`create_review_link`)
- **Details:**
  - `public_review_decision` (lines 2037-2047) updates `WHERE id = ? AND organization_id = ?` without verifying that `body.post_id` falls within the review link's `scope_type` (`post`, `group`, or `calendar`) and `target_id`. It also does **not** guard against already-`PUBLISHED` or `PUBLISHING` states. An unauthenticated external client holding a link for a single post can submit any `post_id` in the organization to approve (move to `QUEUE`, even re-queueing an already published post or private draft for another client), request changes, and receive the full `PostDto` in the response (line 2088).
  - `public_review_comment` (lines 1957-1964) has the identical missing scope check.
  - `create_review_link` (line 1745) never verifies that `target_id` belongs to `ctx.org_id` or passes `ctx.require_customer_access`.
- **Fix:** Implement a shared `assert_post_in_review_scope(services, &link, &post_id)` helper enforcing `scope_type`/`target_id` (matching `public_review_get` logic) and require `state IN ('PENDING_APPROVAL', 'CHANGES_REQUESTED', 'DRAFT')` in `public_review_decision`. Validate `target_id` ownership and customer ACL in `create_review_link`.

### C-3. Plaintext Secret Storage & API Response Leakage (Discord Webhook URL + Two-Step OAuth Tokens)
- **Category:** Security (Token Encryption at Rest / Secret Exposure)
- **Location:**
  - `crates/core/src/providers/discord.rs:343-351` (stores raw `webhook_url` in unencrypted `metadata` -> `integrations.additional_settings_json`, returned verbatim in `GET /api/v1/integrations` via `IntegrationDto` to all org members including `VIEWER`s)
  - `crates/core/src/api/integrations.rs:753-783` (`connect_provider` serializes `TargetOption` containing plaintext `access_token` in the HTTP JSON response)
  - `crates/core/src/providers/facebook.rs:406-418`, `instagram.rs:1140`, `linkedin.rs:1074`, `youtube.rs:561`, `gmb.rs:405`, `community.rs:777` (populate `TargetOption.access_token`)
  - `crates/core/src/api/integrations.rs:786-847` (`select_target` trusts client-supplied `access_token` instead of resolving server-side)
- **Details:**
  - A Discord Incoming Webhook URL embeds its secret bearer token in the URL path; storing it in `additional_settings_json` violates mandatory AES-256-GCM encryption at rest and leaks it via `GET /api/v1/integrations`. It is already encrypted in `access_token_enc` and should be read exclusively from `ctx.access_token`.
  - During 2-step target selection (Facebook Pages, Instagram Business, LinkedIn Orgs, YouTube, GMB, Tumblr), plaintext OAuth access tokens are sent to the browser in `targets[].access_token` and round-tripped back via `select_target`.
- **Fix:**
  1. Remove `"webhook_url"` from `discord.rs` `metadata` (read solely from `ctx.access_token`).
  2. Add `#[serde(skip_serializing)]` on `TargetOption.access_token` (or remove it from API responses), cache/re-fetch targets server-side in `select_target` using the integration's stored encrypted token, and look up the chosen target's token server-side by `target_id`.

### C-4. Cross-Tenant IDOR in `create_plug` (Overwrite / Attach Plugs to Another Org's Integration)
- **Category:** Security (Multi-Tenant Isolation / IDOR)
- **Location:** `crates/core/src/api/automations.rs:768-795`
- **Details:** `POST /api/v1/plugs` executes:
  `INSERT INTO plugs ... ON CONFLICT(integration_id, plug_type) DO UPDATE SET config_json = excluded.config_json, active = excluded.active`
  without checking that `body.integration_id` belongs to `ctx.org_id`. An authenticated Editor+ in Org A can overwrite Org B's plug configuration or create plugs bound to Org B's channel.
- **Fix:** Verify `SELECT id, customer_id FROM integrations WHERE id = ? AND organization_id = ? AND deleted_at IS NULL` (plus `ctx.require_customer_access`) before inserting/upserting into `plugs`.

### C-5. OAuth 2.0 Browser Callback Path Mismatch Breaks All OAuth Channel Connections
- **Category:** API Contract (Runtime Broken Flow)
- **Location:**
  - `crates/core/src/api/integrations.rs:106-120` (`oauth_browser_callback`)
  - `frontend/src/App.tsx:95`
  - `frontend/src/pages/settings/SettingsPanels.tsx:86`
- **Details:** After a social provider redirects to `/api/v1/integrations/callback/:provider_id`, the backend redirects the browser to `{APP_URL}/channels?oauth_provider={provider_id}&code=...&state=...`. However, `frontend/src/App.tsx:95` only mounts `OAuthCallbackHandler` on `/integrations/callback/:provider` or `/integrations/social/:provider` (no `/channels` route exists!). The browser falls through to `CalendarPage`, silently discarding `code` and `state` so no OAuth channel can ever finish connecting. Additionally, `SettingsPanels.tsx:86` displays fallback URL `${origin}/integrations/callback/${id}` instead of `/api/v1/integrations/callback/${id}`.
- **Fix:** Redirect `oauth_browser_callback` to `{APP_URL}/integrations/callback/{provider_id}?code=...&state=...` (matching `App.tsx:95`), and fix the fallback URL in `SettingsPanels.tsx:86` to `/api/v1/integrations/callback/${selectedId}`.

### C-6. Short Links API Response Wrapper Key Mismatch (`short_links`/`short_link` vs `links`/`link`)
- **Category:** API Contract (Runtime Broken Feature)
- **Location:**
  - `crates/core/src/api/extras.rs:705, 757` (returns `{ "short_links": [...] }` and `{ "short_link": {...} }`)
  - `frontend/src/lib/api.ts:546-548` & `frontend/src/pages/SettingsPage.tsx:131, 594` (expects `{ links: ShortLink[] }` and `{ link: ShortLink }`)
- **Details:** `SettingsPage.tsx` reads `r.links`, which is always `undefined`, so the Short Links manager always renders an empty table even after creating links.
- **Fix:** Align both sides (recommended: return `{ "links": ... }` and `{ "link": ... }` in `extras.rs`, or update `api.ts` and `SettingsPage.tsx` to read `short_links` / `short_link`).

### C-7. Cloudflare `wrangler.toml` `run_worker_first` Missing `/public/*` and `/media/files/*`
- **Category:** Cloudflare Workers Deployment
- **Location:** `wrangler.toml:49-55`, `crates/worker/src/lib.rs:506-514`
- **Details:** `wrangler.toml` sets `not_found_handling = "single-page-application"` with `run_worker_first = ["/api/*", "/healthz", "/readyz", "/s/*", "/webhooks/*"]`. It **omits** `"/public/*"` (Public REST API v1) and `"/media/files/*"` (media binary fallback when `MEDIA_PUBLIC_URL` is unset). On Cloudflare Workers, all requests to `/public/v1/*` and `/media/files/*` will be intercepted by Workers Static Assets and return `200 OK` with `index.html` instead of invoking the Rust Worker.
- **Fix:** Add `"/public/*"` and `"/media/files/*"` to `run_worker_first` in `wrangler.toml` (and remove unused `"/webhooks/*"` or add it to `is_backend_route` if inbound webhooks are added later).

---

## HIGH Findings

### H-1. OAuth `state` Verification Bypass (CSRF on Channel Connection)
- **Category:** Security (Auth / CSRF)
- **Location:** `crates/core/src/api/integrations.rs:620-647` (`connect_provider`)
- **Details:** `connect_provider` only looks up `oauth_states` *if* `body.state` is `Some(...)`, and even then silently proceeds if the `state` row does not exist! It also fails to check `expires_at > now` or `user_id = ctx.user_id`. For OAuth2 providers (`AuthKind::OAuth2 | OAuth2Pkce | OAuth2DynamicInstance`), an attacker can omit or forge `state` and bind an attacker-controlled social account to a victim's workspace (login CSRF).
- **Fix:** For OAuth2 providers, require `body.state` to be present, look up `WHERE state = ? AND organization_id = ? AND user_id = ? AND provider_id = ? AND expires_at > ?`, atomically delete it, and return `400 Bad Request` / `401 Unauthorized` if missing or expired.

### H-2. SSRF Bypass via HTTP Redirects, DNS Rebinding, and Broken IPv6 Check in `mastodon::validate_instance_url`
- **Category:** Security (SSRF)
- **Location:**
  - `crates/core/src/providers/mastodon.rs:62-105` (used by Mastodon, Bluesky, WordPress, Lemmy)
  - `crates/server/src/http_client.rs:14-22` (`ReqwestHttpClient`)
  - `crates/worker/src/lib.rs:235-324` (`WorkerHttpClient`)
- **Details:**
  1. `mastodon::validate_instance_url` duplicates SSRF logic imperfectly: `url::Url::host_str()` returns bracketed IPv6 literals like `"[::1]"`, so `host == "::1"` is **always false** — `https://[::1]/`, `[fc00::1]`, `[fe80::1]`, `[::ffff:169.254.169.254]`, `100.64.x.x` (CGNAT), `0.x.x.x`, and `localhost.` all bypass `validate_instance_url`.
  2. Both `ReqwestHttpClient` (default `Policy::limited(10)`) and Cloudflare `Fetch` automatically follow HTTP `3xx` redirects without re-validating redirect target URLs! An attacker URL that passes `validate_outbound_url` can 302-redirect to `http://169.254.169.254/latest/meta-data/` or `http://127.0.0.1:8080/...` across webhooks, RSS AutoPost, media-from-URL, and custom instances.
  3. On `postiz-server`, hostname-only checks without resolved-IP verification remain vulnerable to DNS rebinding / private A-records (e.g., domains resolving to `127.0.0.1` or `10.0.0.1`).
- **Fix:**
  1. Replace `mastodon::validate_instance_url` internals with `crate::security::validate_outbound_url(raw, false)`.
  2. In `ReqwestHttpClient`, configure a custom `reqwest::redirect::Policy` that runs `validate_outbound_url` on every redirect hop (or disable redirects on untrusted outbound fetches) and validate resolved socket IPs via a custom DNS resolver (`Resolve`) before connecting. In `WorkerHttpClient`, set `redirect: manual` for user-supplied outbound URLs or re-validate `Location` headers on redirect hops.

### H-3. Password Reset Token Replay & Unsafe Default `ENVIRONMENT=development` Account Takeover
- **Category:** Security (Authentication)
- **Location:**
  - `crates/core/src/api/auth.rs:335-344, 356-404` (`forgot`, `reset`)
  - `crates/server/src/main.rs:261` (`let environment = env_or("ENVIRONMENT", "development");`)
- **Details:**
  1. `reset` verifies the stateless `DOMAIN_PASSWORD_RESET` JWT but never checks `iat < sessions_valid_after` (or single-use nonce). The same reset token can be replayed repeatedly for 30 minutes even after the password has already been changed.
  2. `forgot` returns `reset_token_dev` directly in the unauthenticated HTTP response whenever `ENVIRONMENT != "production"`. Because `crates/server/src/main.rs:261` defaults `ENVIRONMENT` to `"development"`, any self-hosted binary launched without explicitly exporting `ENVIRONMENT=production` allows **unauthenticated takeover of any account (including SuperAdmin)** via `POST /api/v1/auth/forgot` -> `POST /api/v1/auth/reset`.
- **Fix:**
  1. Check `iat < sessions_valid_after` in `reset` (so using a reset token immediately invalidates it when `sessions_valid_after = now` is written) — or store one-time reset token hashes in DB.
  2. Never return `reset_token_dev` unless an explicit opt-in flag (e.g., `DEV_EXPOSE_RESET_TOKEN=true`) is set in non-production, and default `main.rs` to `"production"` (or require explicit `ENVIRONMENT=development` for dev shortcuts).

### H-4. Team Invitation Acceptance Missing Email Verification & Non-Atomic Consumption
- **Category:** Security (Privilege Escalation / Auth)
- **Location:** `crates/core/src/api/orgs.rs:517-581` (`accept_invitation`)
- **Details:** `accept_invitation` never verifies that `ctx.email` matches `inv.email` (case-insensitively). Any authenticated user who obtains an invite token can join the organization with the invited role (including `OWNER` or `ADMIN`). Additionally, checking `accepted_at IS NULL` and updating it are separate non-atomic queries (TOCTOU race allowing multiple users to accept the same token).
- **Fix:** Enforce `inv.req_str("email")?.eq_ignore_ascii_case(&ctx.email)` (returning `403 Forbidden` on mismatch) and atomically claim the invite via `UPDATE org_invitations SET accepted_at = ? WHERE id = ? AND accepted_at IS NULL RETURNING *`.

### H-5. Cross-Tenant Data Leak in `GET /api/v1/admin/overview` & Global Trigger in `POST /api/v1/admin/scheduler/tick`
- **Category:** Security (Multi-Tenant Information Disclosure)
- **Location:**
  - `crates/core/src/api/admin.rs:33-45, 62-63, 116-123`
  - `crates/core/src/jobs.rs:2066-2079` (`DbJobQueue::enqueue`)
- **Details:** Any organization's `ADMIN`/`OWNER` (not only `is_super_admin`) can call `/api/v1/admin/overview` and `/api/v1/admin/scheduler/tick`. `admin_overview` queries `job_queue` globally **without** `WHERE organization_id = ?`, exposing pending/failed job counts and `last_error` strings from all other tenants (and `DbJobQueue::enqueue` leaves `organization_id` NULL). `scheduler/tick` also runs globally across all orgs and leaks global counts.
- **Fix:** Populate `organization_id` when enqueueing jobs and filter `job_queue` by `organization_id = ?` for non-SuperAdmin org admins; restrict `POST /api/v1/admin/scheduler/tick` strictly to `ctx.is_super_admin`.

### H-6. Cross-Tenant & Cross-User IDORs (`create_comment`, `ai_routes::list_messages`, `autoposts`, `media` folders, `post_tags`)
- **Category:** Security (IDOR / Multi-Tenant Isolation)
- **Location:**
  - `crates/core/src/api/posts.rs:1601-1636` (`create_comment`: never verifies `post_id` or `parent_id` belong to `ctx.org_id`)
  - `crates/core/src/api/ai_routes.rs:135-165` (`list_messages`: queries `ai_messages WHERE conversation_id = ? AND organization_id = ?` without checking `ai_conversations.user_id = ctx.user_id`, letting any org member read another user's private Copilot chats; also `create_conversation`/`chat_in_conversation` allow `VIEWER`s to burn paid AI tokens)
  - `crates/core/src/api/automations.rs:385-483` (`create_autopost`/`update_autopost`: never verifies `body.integration_ids` belong to `ctx.org_id`, and `jobs.rs:1612` queries `posts` by `integration_id` without `organization_id`)
  - `crates/core/src/api/media.rs:445, 514, 638, 705` (never verifies `folder_id` / `parent_id` belong to `ctx.org_id`)
  - `crates/core/src/api/posts.rs:575, 585-593, 850-858` (never verifies `tag_ids` or `evergreen_queue_id` belong to `ctx.org_id`)
  - `crates/core/src/api/integrations.rs:950` (`update_integration` never verifies `body.customer_id` belongs to `ctx.org_id`)
- **Fix:** Validate that every referenced foreign ID (`post_id`, `parent_id`, `integration_id`, `folder_id`, `tag_id`, `evergreen_queue_id`, `customer_id`, `conversation_id`) exists in `ctx.org_id` (and `ctx.user_id` for AI conversations) before reading or writing. Enforce `ctx.role.can_edit_posts()` on AI chat endpoints.

### H-7. RBAC Bypass in `bulk_csv_import` + Widespread Customer-Scoped ACL Bypass
- **Category:** Security (RBAC / Authorization)
- **Location:**
  - `crates/core/src/api/posts.rs:1354-1358, 1386` (`bulk_csv_import`: checks `ctx.role.can_schedule_direct()` on `body.target_state` ONLY, then accepts per-row `row.state = "QUEUE"` from CSV, allowing a `CONTRIBUTOR` to bypass approval and directly schedule `QUEUE` posts!)
  - `crates/core/src/api/posts.rs:882, 943, 988, 1032, 1097, 1189, 1244, 1396, 1445, 1539, 1583, 1601, 1659` (`reschedule_post`, `publish_now`, `retry_post`, `duplicate_post`, `approve_post`, `request_changes`, `delete_post`, `bulk_csv_import`, `export_posts`, `list_attempts`, `list_comments`, `create_comment`, `resolve_comment` do NOT enforce `ctx.require_customer_access(...)`)
  - `crates/core/src/api/analytics.rs:30, 224, 245` (`overview`, `sync_integration`, `export_csv` ignore `ctx.customer_ids`)
- **Fix:** Check `if state == "QUEUE" && !ctx.role.can_schedule_direct()` on the resolved per-row `state` in `bulk_csv_import`. Enforce `ctx.require_customer_access` consistently across all post, comment, integration, and analytics endpoints.

### H-8. `shorten_urls_in_text` Fails 100% of the Time Due to Foreign Key Ordering Bug
- **Category:** Database Integrity / Runtime Bug
- **Location:** `crates/core/src/api/posts.rs:535-582` & `migrations/0001_initial.sql:741`
- **Details:** `create_posts` calls `shorten_urls_in_text(services, &ctx.org_id, &post_id, &final_content)` on line 541, which executes `INSERT INTO short_links (..., post_id, ...)`, **before** `INSERT INTO posts` executes on line 551! Because `short_links.post_id REFERENCES posts(id)` and SQLite enforces `PRAGMA foreign_keys = ON` (`sqlite.rs:48`), the `INSERT INTO short_links` always fails with `FOREIGN KEY constraint failed` and is silently ignored by `.is_ok()` (line 439). URL shortening in posts never works.
- **Fix:** Either insert the `posts` row first and then update `content` after creating `short_links`, or insert `short_links` with `post_id = NULL` first and `UPDATE short_links SET post_id = ?` after `INSERT INTO posts`.

### H-9. `Dockerfile`, `docker-compose.yml` & `.env.example` Mismatches Break Docker Persistence & DB Path
- **Category:** Deployment / Runtime Bug
- **Location:**
  - `Dockerfile:66-68`, `docker-compose.yml:30, 33`, `.env.example:17, 38`
  - `crates/server/src/main.rs:265-268`
  - `crates/server/src/sqlite.rs:20-23`
- **Details:**
  1. `Dockerfile`, `docker-compose.yml`, and `.env.example` set `STORAGE_DIR=/data/media` and `STATIC_DIR=/app/frontend/dist`, but `main.rs:266, 268` read `MEDIA_DIR` and `FRONTEND_DIST_DIR`! Inside Docker, uploaded media goes to `/app/data/media` (ephemeral container layer) instead of `/data/media` (persistent volume), causing **complete media loss on container recreate**.
  2. `Dockerfile`/`docker-compose.yml`/`.env.example` set `DATABASE_URL=sqlite:///data/postiz.db?mode=rwc`, but `sqlite.rs:20-23` only strips `sqlite://` and does **not** strip the `?mode=rwc` query string! `rusqlite::Connection::open` literally creates a file named `/data/postiz.db?mode=rwc`.
- **Fix:** In `main.rs`, support `env_opt("MEDIA_DIR").or_else(|| env_opt("STORAGE_DIR"))` and `env_opt("FRONTEND_DIST_DIR").or_else(|| env_opt("STATIC_DIR"))` (and align `Dockerfile`/`docker-compose.yml`). In `sqlite.rs:20-23`, strip any `?.*` query suffix before passing the path to `Connection::open`.

### H-10. Webhook "Send Test" Crashes Frontend (`{ ok }` vs `{ delivery }`)
- **Category:** API Contract (Runtime Crash)
- **Location:**
  - `crates/core/src/api/automations.rs:283` (returns `{ "ok": delivered }`)
  - `frontend/src/lib/api.ts:587` & `frontend/src/pages/settings/SettingsPanels.tsx:446-450` (accesses `res.delivery.status_code` & `res.delivery.success`)
- **Details:** Clicking "Send Test" throws `TypeError: Cannot read properties of undefined (reading 'status_code')`.
- **Fix:** Return `{ "ok": delivered, "delivery": <latest webhook_deliveries row> }` from `test_webhook`.

### H-11. Analytics Overview Field Mismatches Break KPIs, Trend Chart, Heatmap & Top Posts
- **Category:** API Contract (Runtime Broken UI)
- **Location:**
  - `crates/core/src/api/analytics.rs:153-221`
  - `frontend/src/types/api.ts:432-475` & `frontend/src/pages/AnalyticsPage.tsx:79-110, 190, 271-278, 332, 369-382`
- **Details:** Five separate field mismatches:
  - `summary.engagement` (backend) vs `summary.engagements` (frontend) -> KPI always `0`.
  - `series[].engagement` (backend, omits `reach`/`followers`) vs `series[].engagements` & `series[].reach` (frontend) -> trend lines always flat `0`.
  - `by_platform[].engagement` (backend) vs `by_platform[].engagements` (frontend).
  - `heatmap[].count` (backend) vs `heatmap[].score` (frontend) -> heatmap always blank.
  - `top_posts[].id` (backend, omits `impressions`/`engagements`) vs `top_posts[].post_id` (frontend) -> React duplicate `undefined` keys & `0` stats.
- **Fix:** Align `analytics.rs` response keys (`engagements`, `reach`, `score`, `post_id`, plus per-day `reach` in `series`) with `AnalyticsOverview` in `frontend/src/types/api.ts`.

### H-12. Evergreen Queue Pause/Shuffle Buttons Always Return `400 Bad Request`
- **Category:** API Contract (Runtime Broken UI)
- **Location:**
  - `crates/core/src/api/extras.rs:556-567, 622-656` (`EvergreenReq` requires non-optional `name: String`; returns `{ ok: true }`)
  - `frontend/src/pages/AutomationsPage.tsx:416, 427` (sends `{ paused: !eq.paused }` or `{ shuffle: !eq.shuffle }` without `name`)
- **Details:** Clicking Pause/Resume or Shuffle on any Evergreen Queue always fails with `400 Invalid JSON body: missing field 'name'`.
- **Fix:** Create an `UpdateEvergreenReq` struct with all `Option<...>` fields (using `COALESCE` / existing values) and return `{ "queue": ... }`.

### H-13. Comment-to-DM Automations Silently Drop Reply & DM Templates (`reply`/`dm` vs `replies`/`dms`)
- **Category:** API Contract (Silent Data Loss)
- **Location:**
  - `crates/core/src/api/automations.rs:578-579, 595-597, 641-642` (expects/returns `replies` and `dms`)
  - `frontend/src/types/api.ts:528-529` & `frontend/src/pages/AutomationsPage.tsx:169-170` (sends `reply` and `dm`)
- **Details:** Because `replies` and `dms` have `#[serde(default)]`, the backend silently ignores `reply`/`dm` and stores empty arrays `"[]"`.
- **Fix:** Add `#[serde(alias = "reply")]` / `#[serde(alias = "dm")]` or standardize both backend & frontend on `replies`/`dms`.

### H-14. Bulk CSV Preview Shows Every Valid Row as Invalid (`row_number` vs `row_no`, missing `valid`)
- **Category:** API Contract (Runtime Broken UI)
- **Location:**
  - `crates/core/src/domain.rs:330-340` (`BulkCsvRow` has `row_number` and no `valid` field)
  - `frontend/src/types/api.ts:358-366` & `frontend/src/components/BulkCsvModal.tsx:183-186` (reads `r.row_no` and `r.valid`)
- **Details:** `r.valid` is always `undefined` (falsy), so every valid CSV row displays a red error icon and blank row number (`key={undefined}`).
- **Fix:** Align field names (`row_no` / `row_number`, compute `valid: row.errors.is_empty()` in frontend or include `valid` on `BulkCsvRow`).

### H-15. Recurring Posts Never Re-Schedule (`FREQ=...` Missing `RRULE:` Prefix) & Default UTMs Never Apply (`utm_source` vs `source`)
- **Category:** API Contract (Silent Feature Failure)
- **Location:**
  - Recurrence: `frontend/src/components/ComposerModal.tsx:252-258` sends `"FREQ=DAILY;INTERVAL=1"` (no `RRULE:` prefix), while `crates/core/src/domain.rs:103-149` rejects anything without `"RRULE:"`, and `jobs.rs:501` silently ignores the error.
  - Default UTM: `frontend/src/pages/SettingsPage.tsx:108-110, 254-258` saves `{ utm_source, utm_medium, utm_campaign }`, while `crates/core/src/domain.rs:256-262` (`UtmParams`) expects `{ source, medium, campaign }`. All fields deserialize as `None` in `posts.rs:508`, so UTMs are never appended.
- **Fix:** Accept optional `RRULE:` prefix in `next_occurrence` (and validate `recurrence_rule` in `create_posts`/`update_post`), and add `#[serde(alias = "utm_source")]` etc. on `UtmParams` (or align keys in `SettingsPage.tsx`).

### H-16. Workspace Calendar Review Links Always Show 0 Posts (`org.id` vs `"all"`) & AI Setup Overwrites Custom `base_url`
- **Category:** API Contract (Runtime Broken UI)
- **Location:**
  - `frontend/src/pages/ApprovalsPage.tsx:127` passes `org.id` as `target_id` for `'calendar'` review links, whereas `crates/core/src/api/posts.rs:1882-1904` expects `"all"` for workspace-wide links and treats any other value as `i.customer_id = target_id` (returning 0 posts).
  - `crates/core/src/api/integrations.rs:202-210` (`GET /api/v1/providers/configs`) omits `extra_config` for `"ai"`, whereas `frontend/src/pages/settings/SettingsPanels.tsx:60-64` reads `map['ai'].extra_config?.base_url`. Reloading resets `aiBaseUrl` to OpenAI's URL and overwrites custom OpenRouter/Ollama URLs on save.
- **Fix:** Treat `target_id == "all" || target_id == org_id` as workspace-wide in `public_review_get` (or pass `"all"` from `ApprovalsPage.tsx`), and decrypt & include non-secret `extra_config` (`base_url`, `model`) for `"ai"` in `list_provider_configs`.

---

## MEDIUM Findings

### M-1. `D1DatabaseAdapter::execute` Defaults `changes` to `1` Instead of `0`
- **Category:** Cloudflare Workers / DB Reliability
- **Location:** `crates/worker/src/lib.rs:102-108`
- **Details:** `.and_then(|m| m.changes).unwrap_or(1)` returns `1` when D1 metadata omits `changes`. Handlers like `publish_now`, `retry_post`, `approve_post`, `bulk_move`, and `public_review_decision` rely on `if updated == 0` to detect missing/ineligible rows.
- **Fix:** Change `.unwrap_or(1)` to `.unwrap_or(0)`.

### M-2. Cloudflare Worker & `.env.example` Secret Name Mismatches for 6 Social Providers
- **Category:** Cloudflare Workers / Configuration
- **Location:** `crates/worker/src/lib.rs:419-457`, `wrangler.toml:144-170`, `.env.example:102-123` vs `crates/core/src/providers/*.rs`
- **Details:** Providers read different env var names than Worker/wrangler/env-example supply:
  - Slack: `SLACK_ID`/`SLACK_SECRET` vs `SLACK_CLIENT_ID`/`SLACK_CLIENT_SECRET`
  - YouTube: `YOUTUBE_CLIENT_ID`/`YOUTUBE_CLIENT_SECRET` vs `GOOGLE_CLIENT_ID`/`GOOGLE_CLIENT_SECRET`
  - GMB: `GOOGLE_GMB_CLIENT_ID`/`GOOGLE_GMB_CLIENT_SECRET` (not collected in `worker/src/lib.rs`)
  - Pinterest: `PINTEREST_CLIENT_ID`/`PINTEREST_CLIENT_SECRET` vs `PINTEREST_APP_ID`/`PINTEREST_APP_SECRET`
  - Telegram: `TELEGRAM_TOKEN` vs `TELEGRAM_BOT_TOKEN`
  - Discord Bot: `DISCORD_BOT_TOKEN_ID` (`discord.rs:66`) vs `DISCORD_BOT_TOKEN`
  - Mastodon: `MASTODON_CLIENT_ID`/`MASTODON_CLIENT_SECRET` (not collected in `worker/src/lib.rs`)
- **Fix:** Align env var names across providers, `worker/src/lib.rs`, `wrangler.toml`, and `.env.example` (or check both aliases in `resolve_provider_client_config`).

### M-3. `run_scheduler_tick` Never Reclaims Crashed `job_queue` Rows & Runs Publishing Synchronously
- **Category:** Scheduler Reliability / Cloudflare Workers
- **Location:** `crates/core/src/jobs.rs:1897-1914, 1957-2030`
- **Details:**
  1. Step 5 claims `job_queue` rows into `status = 'running'` with `locked_until`, but there is no step reclaiming rows where `status = 'running' AND locked_until < now` (despite `idx_job_queue_running` existing in `migrations/0001_initial.sql:831`). A crashed worker leaves jobs stuck in `running` forever.
  2. Step 2 calls `process_publish_post` inline synchronously for up to 20 posts in a single cron tick instead of enqueueing `QueueMessage::PublishPost` to `services.queue`, risking Cloudflare Workers subrequest/CPU timeouts and bypassing Cloudflare Queue concurrency & DLQ.
  3. Evergreen queue recycling (`evergreen_queues`) has no scheduler step in `run_scheduler_tick`.
- **Fix:** Add a `job_queue` expired-lease reclaim query (`UPDATE job_queue SET status = 'pending', locked_by = NULL, locked_until = NULL WHERE status = 'running' AND locked_until < ?`); enqueue due posts to `services.queue` when a real queue is configured; implement evergreen recycling tick.

### M-4. Editing / Changing State of Already `PUBLISHED` or `PUBLISHING` Posts Allowed
- **Category:** State Machine Integrity
- **Location:** `crates/core/src/api/posts.rs:766-844` (`update_post`), `crates/core/src/api/posts.rs:1189-1230` (`request_changes`)
- **Details:** Neither `update_post` nor `request_changes` checks `state NOT IN ('PUBLISHED', 'PUBLISHING')`. A user can transition a `PUBLISHED` post back to `QUEUE` via `PUT /api/v1/posts/:id` causing accidental double-posting, or set a published post to `CHANGES_REQUESTED`.
- **Fix:** Reject mutations to `PUBLISHED` / `PUBLISHING` posts with `409 Conflict` (and check `updated == 0` in `request_changes` before inserting a comment).

### M-5. Missing HTTP Security Headers (`CSP`, `HSTS`) & Duplicate `Cache-Control` Header on SPA Assets
- **Category:** Security (XSS / Headers)
- **Location:**
  - `crates/core/src/api/mod.rs:254-255`
  - `crates/server/src/main.rs:172-175, 188-194`
- **Details:** API and SPA responses lack `Content-Security-Policy`, `Strict-Transport-Security` (when `app_url` is `https://`), and `Permissions-Policy`. SPA assets bypass `handle_request` (missing `X-Frame-Options` and `Referrer-Policy`) and `serve_spa_asset` calls `ApiResponse::bytes(...).with_header("cache-control", cache)`, which emits **two conflicting `cache-control` headers** (`public, max-age=31536000, immutable` AND `no-cache`) for `index.html`.
- **Fix:** Add centralized security headers (`CSP`, `HSTS`, `X-Frame-Options: DENY`, `Referrer-Policy`, `X-Content-Type-Options: nosniff`) to both API and SPA responses, and replace rather than append `cache-control` in `serve_spa_asset`.

### M-6. Session JWT Stored in `localStorage` Alongside `HttpOnly` Cookie
- **Category:** Security (Session Management)
- **Location:** `crates/core/src/api/auth.rs:218, 296`, `frontend/src/lib/api.ts:45, 70-77, 121-125`
- **Details:** Even though the backend sets an `HttpOnly; SameSite=Lax; Secure` cookie (`postiz_session`), it also returns the raw JWT in JSON and the frontend stores it in `localStorage` and sends it in `Authorization: Bearer`. Any XSS vulnerability can immediately exfiltrate the 30-day session token from `localStorage`.
- **Fix:** Rely on the `HttpOnly` cookie for browser SPA auth (`credentials: 'include'`) and stop persisting session JWTs in `localStorage` (reserve Bearer JWTs for CLI/mobile clients if needed).

### M-7. Unbounded Request Body Read in `postiz-server` (OOM / DoS)
- **Category:** Security / Availability
- **Location:** `crates/server/src/main.rs:222-227`
- **Details:** `req.into_body().collect().await` buffers arbitrarily large request bodies into RAM before `MAX_UPLOAD_BYTES` is ever checked in `media.rs`.
- **Fix:** Wrap `Incoming` with `http_body_util::Limited::new(req.into_body(), MAX_BODY_BYTES)` (e.g., 105 MB for `/api/v1/media/upload` and 2 MB for all other routes), returning `413 Payload Too Large` on limit exceeded.

### M-8. Multiple `PUT` Update Endpoints Reject Partial Payloads Typed as Partial in `frontend/src/lib/api.ts`
- **Category:** API Contract
- **Location:**
  - `crates/core/src/api/automations.rs:195, 437, 650, 808` (`update_webhook`, `update_autopost`, `update_automation`, `update_plug`)
  - `crates/core/src/api/extras.rs:206, 332, 478` (`update_tag`, `update_signature`, `update_set`)
  - `crates/core/src/api/integrations.rs:428` (`update_customer`)
  - `frontend/src/lib/api.ts:273, 498, 505, 516, 574, 594, 613, 626`
- **Details:** All of these `PUT` handlers reuse the `POST` request struct with required non-`Option` fields, whereas `api.ts` exposes partial update signatures. Also `update_autopost` (`automations.rs:448`) and `update_set` (`extras.rs:488`) omit enum validation before SQL `UPDATE`, causing 500 CHECK constraint errors instead of 400.
- **Fix:** Make update request fields `Option<T>` with `COALESCE` updates and validate enum fields (`target_state`, `category`).

### M-9. `PostDto` Channel Field Names (`channel_name` vs `integration_name`) & Unhydrated `post.media`
- **Category:** API Contract
- **Location:**
  - `crates/core/src/domain.rs:992-993` (`channel_name`, `channel_picture`) vs `frontend/src/types/api.ts:280-282` (`integration_name`, `integration_picture`)
  - `crates/core/src/api/posts.rs:294-348, 1848-1926` (`get_post` & `public_review_get` return `media_ids` only, not hydrated `media: MediaAsset[]`) vs `frontend/src/pages/PublicReviewPage.tsx:159` & `ComposerModal.tsx:156` (read `post.media`)
- **Fix:** Hydrate `media` assets for `get_post` and `public_review_get`, and align `channel_name`/`integration_name` fields.

### M-10. Mastodon Dynamic App Registration Discards `client_secret`
- **Category:** Provider Bug
- **Location:** `crates/core/src/providers/mastodon.rs:490-494`
- **Details:** `let (client_id, _) = register_dynamic_app(self, rt, &instance_base).await?;` discards `client_secret`, causing `authenticate` (line 537) to fail with `"Missing Mastodon client_secret"` on custom instances.
- **Fix:** Return/persist the dynamically registered `(client_id, client_secret)` in `oauth_states.extra_json` (encrypted) or org `provider_configs` so `authenticate` can exchange the OAuth code.

### M-11. AGPL-3.0 Compliance: Placeholder `SOURCE_REPO_URL` (`OWNER/postiz-my`) & Missing Link on Public Review Portal
- **Category:** AGPL-3.0 Compliance
- **Location:**
  - `crates/server/src/main.rs:286`, `crates/worker/src/lib.rs:473` (default `"https://github.com/OWNER/postiz-my"`)
  - `frontend/src/pages/PublicReviewPage.tsx` (no AGPL-3.0 source offer link for unauthenticated network users)
- **Details:** `LICENSE` (full AGPL-3.0 text), `NOTICE` (attribution to Postiz), `/healthz`, `/api/v1/auth/status`, `AuthViews.tsx`, and `SettingsPage.tsx` are present, which is great. However, the default `source_repo_url` is a broken placeholder (`https://github.com/OWNER/postiz-my`), and `PublicReviewPage.tsx` (an interactive network interface under AGPL-3.0 Section 13) omits any link to the license and source repository.
- **Fix:** Replace the `OWNER` placeholder with the real repository URL (or document `SOURCE_REPO_URL` in `.env.example` & `wrangler.toml`) and add a subtle AGPL-3.0 + source repository footer link to `PublicReviewPage.tsx`.

---

## LOW Findings

### L-1. `update_member` Allows Demoting or Disabling the Last `OWNER`
- **Category:** RBAC / Operational Safety
- **Location:** `crates/core/src/api/orgs.rs:590-664`
- **Details:** Unlike `delete_member` (line 692), `update_member` does not guard against demoting or disabling the last active `OWNER`, which can permanently orphan an organization.
- **Fix:** Add the same `owner_count <= 1` check when `existing_role == Role::Owner && (new_role != Role::Owner || disabled)`.

### L-2. `invite_member` Silently Discards `customer_ids`
- **Category:** API Contract / RBAC
- **Location:** `crates/core/src/api/orgs.rs:440-441, 474`
- **Details:** `SettingsPage.tsx:333` sends `customer_ids` when creating an invite, but `InviteReq.customer_ids` is marked `#[allow(dead_code)]` and never stored on `org_invitations` or applied in `accept_invitation`. Invited members get unrestricted workspace access until manually edited later.
- **Fix:** Add `customer_ids_json` to `org_invitations` (new migration) and copy it into `user_organizations` on acceptance.

### L-3. Raw SQLite Error Messages Returned in HTTP Responses
- **Category:** Security (Information Disclosure)
- **Location:** `crates/server/src/sqlite.rs:175-179`, `crates/worker/src/lib.rs:94-99`, `crates/core/src/ports.rs:80-83`
- **Details:** `AppError::Database` embeds raw SQLite/D1 error text directly in the JSON `message` field returned to clients.
- **Fix:** Log detailed DB errors server-side and return a generic `"Internal database error"` message to HTTP clients in production.

### L-4. No Brute-Force Rate Limiting on `/api/v1/auth/login` & `/api/v1/auth/forgot`, Plus First-User Race Condition
- **Category:** Security (Authentication)
- **Location:** `crates/core/src/api/auth.rs:90-147, 229-299, 311-348`
- **Details:** No rate-limiting/lockout on login/forgot endpoints; concurrent initial registrations could both observe `user_count == 0` and become `is_super_admin = 1`.
- **Fix:** Add per-IP/per-email rate limiting middleware (or Cloudflare WAF rule guidance) and serialize first-user check or use a partial unique constraint / transactional check.

### L-5. `WorkerHttpClient` Multipart Header Values Not Sanitized Against Quotes/CRLF
- **Category:** Security (Header Injection)
- **Location:** `crates/worker/src/lib.rs:288-304`
- **Details:** `p.name`, `p.filename`, and `p.content_type` are interpolated directly into multipart MIME headers without stripping `\r`, `\n`, or `"`.
- **Fix:** Sanitize `\r`, `\n`, and `"` in multipart `name`, `filename`, and `content_type`.

### L-6. `bulk_csv_import` Error Array Type Mismatch & `create_short_link` Unchecked `post_id`
- **Category:** API Contract / Data Integrity
- **Location:**
  - `crates/core/src/api/posts.rs:1369` returns `errors: [{ row, errors }]` vs `frontend/src/lib/api.ts:400` expecting `errors: string[]`.
  - `crates/core/src/api/extras.rs:749` does not verify `body.post_id` belongs to `ctx.org_id` before inserting into `short_links`.
- **Fix:** Align `importBulkCsv` return type in `api.ts` and validate `post_id` ownership in `create_short_link`.

---

## Security Checklist Verification Summary (8 Postiz CVE Classes)

| # | CVE / Security Control | Verdict | Notes |
|---|---|---|---|
| 1 | Token encryption at rest (AES-256-GCM mandatory, no plaintext leaks) | **FAIL (C-3)** | AES-256-GCM itself is solid, but Discord `webhook_url` is stored plaintext in `additional_settings_json` & leaked in `GET /integrations`, and 2-step `targets[].access_token` is leaked in `POST /integrations/connect/:provider`. |
| 2 | Password hashing & constant-time compare | **PASS** | PBKDF2-HMAC-SHA256 (100k iters, 16B CSPRNG salt) + `subtle::ConstantTimeEq` in `verify_password`, `verify_token`, `verify_hmac_hex`. |
| 3 | Domain-separated JWT & `sessions_valid_after` | **PARTIAL (H-3)** | `DOMAIN_SESSION` vs `DOMAIN_PASSWORD_RESET` key derivation prevents cross-domain use and `authenticate_session` checks `sessions_valid_after`, but `reset` allows token replay and `forgot` exposes `reset_token_dev` under default `ENVIRONMENT=development`. |
| 4 | Path traversal on `/media/files/:key` & local storage | **PASS** | `validate_storage_key` strictly enforces canonical lowercase UUID + single alphanumeric ext in `media.rs`, `storage.rs`, and `worker/src/lib.rs`. |
| 5 | SSRF protection (webhooks, RSS, media-from-url, custom instances) | **FAIL (H-2)** | `security::validate_outbound_url` is strong, but `mastodon::validate_instance_url` fails on bracketed IPv6 (`[::1]`, `[::ffff:169.254.169.254]`, ULA/link-local) and neither HTTP client blocks SSRF via HTTP `3xx` redirects or DNS rebinding. |
| 6 | RBAC, anti-escalation & org-scoping (IDORs) | **FAIL (C-2, C-4, H-1, H-4..H-7)** | `can_assign_role` / `can_modify_member` are solid, but review link scope escape, `create_plug` & `create_comment` cross-org IDORs, `admin_overview` global `job_queue` leak, `ai_messages` cross-user IDOR, `bulk_csv_import` Contributor bypass, and missing `customer_ids` ACL checks exist. |
| 7 | XSS / CSP / Security Headers | **FAIL (C-1, M-5, M-6)** | Zero `dangerouslySetInnerHTML`/`innerHTML` in React frontend (good!), but `/media/files/:key` allows same-origin HTML/SVG stored XSS, CSP/HSTS headers are absent, and session JWTs are stored in `localStorage`. |
| 8 | Refusal of weak/missing `MASTER_KEY` in production | **PARTIAL (H-3)** | `worker/src/lib.rs:410` always requires valid 32-byte `MASTER_KEY`; `server/src/main.rs:63-85` exits in production, but defaults `ENVIRONMENT` to `"development"` when unset. |

---

## Priority Fix Order for Bug Hunter

1. **Immediate Security Blockers:** C-1 (media MIME allowlist + sandbox CSP), C-2 (public review link scope + state guard), C-3 (remove Discord `webhook_url` from metadata & strip `TargetOption.access_token` from HTTP response), C-4 (`create_plug` org check), H-1 (mandatory OAuth state/expiry/user validation), H-2 (delegate `validate_instance_url` to `validate_outbound_url` + redirect SSRF protection), H-3 (`reset` replay check + remove implicit dev reset token leak), H-4 (`accept_invitation` email match + atomic claim).
2. **Runtime-Breaking API Contract & Infra Fixes:** C-5 (OAuth callback redirect path), C-6 (Short Links wrapper key), C-7 (`wrangler.toml` `run_worker_first`), H-8 (`shorten_urls_in_text` FK ordering), H-9 (Docker `STORAGE_DIR`/`MEDIA_DIR` + `sqlite.rs` `?mode=rwc`), H-10..H-16 (Webhook test, Analytics fields, Evergreen partial PUT, Automations `reply`/`dm`, CSV preview, Recurrence `RRULE:`, UTM keys, Calendar review `target_id`, AI `extra_config`), M-1 (`D1` `changes` `.unwrap_or(0)`).
3. **Hardening & Compliance:** H-5..H-7 (remaining IDOR/ACL/RBAC checks), M-2 (Worker/env var names), M-3 (scheduler `job_queue` lease reclaim), M-4..M-11 (post state guard, security headers, body size cap, Mastodon dynamic secret, AGPL `SOURCE_REPO_URL` & `PublicReviewPage` footer).
