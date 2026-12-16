# `postiz-my` Bug Fix Log

**Author:** Bug Hunter Agent  
**Reference Audit:** `docs/review/code-review-report.md`  
**Status:** All **7/7 CRITICAL**, **16/16 HIGH**, **11/11 MEDIUM**, plus **4 LOW** (`L-1`, `L-3`, `L-5`, `L-6`) findings fixed at root cause and verified.

---

## Verification Results

| Check | Command | Result |
|---|---|---|
| Rust Core + Server Unit & Regression Tests | `cargo test` | **PASS** — 34/34 tests (`postiz-core`: 33, `postiz-server`: 1 E2E SQLite+HTTP suite) |
| Cloudflare Worker Wasm Build Check | `cargo check -p postiz-worker --target wasm32-unknown-unknown` | **PASS** — 0 errors |
| Frontend TypeScript + Vite Build | `cd frontend && npx tsc --noEmit && npm run build` | **PASS** — 0 errors (`dist/` built cleanly) |

---

## CRITICAL Fixes (7/7)

| ID | Root-Cause Fix | Modified Files | Verification |
|---|---|---|---|
| **C-1** | Enforced strict MIME & extension allowlist (`validate_media_type`: JPEG, PNG, GIF, WebP, AVIF, MP4, MOV, WebM, PDF; explicitly blocks HTML/SVG/JS/XML/etc.) on upload & `from-url`. On `/media/files/:key`, always emit `Content-Security-Policy: default-src 'none'; sandbox`, `X-Content-Type-Options: nosniff`, and `Content-Disposition: attachment` for PDFs/unknown types (coercing unknown types to `application/octet-stream`). | `crates/core/src/api/media.rs` | Unit test `c1_media_allowlist_blocks_xss_types_and_allows_safe_media` + E2E test |
| **C-2** | Added `assert_post_in_review_scope` enforcing `organization_id` + `scope_type`/`target_id` (`post`, `group`, `calendar`) in `public_review_comment` and `public_review_decision`; guarded decisions to `state IN ('PENDING_APPROVAL', 'CHANGES_REQUESTED', 'DRAFT')` (rejecting `PUBLISHED`/`PUBLISHING` with `409 Conflict`); validated `target_id` ownership & customer ACL in `create_review_link`. | `crates/core/src/api/posts.rs` | E2E test verifies `403` on out-of-scope post & `409` on `PUBLISHED` post |
| **C-3** | Removed plaintext `"webhook_url"` from Discord `metadata` (read exclusively from decrypted `ctx.access_token`). Added `#[serde(default, skip_serializing)]` on `TargetOption.access_token`, stored pending 2-step target tokens AES-256-GCM encrypted server-side in `oauth_states`, and resolved chosen target tokens strictly server-side in `select_target` (with live `list_targets` fallback). Removed `access_token` from frontend `TargetOption` & `selectIntegrationTarget`. | `crates/core/src/providers/discord.rs`, `crates/core/src/providers/mod.rs`, `crates/core/src/api/integrations.rs`, `frontend/src/types/api.ts`, `frontend/src/lib/api.ts`, `frontend/src/components/AuthViews.tsx`, `frontend/src/components/ConnectChannelModal.tsx` | Unit test `c3_target_option_never_serializes_access_token` + `tsc` |
| **C-4** | Verified `integration_id` belongs to `ctx.org_id` and passes `ctx.require_customer_access` (`verify_integrations_in_org`) before upserting into `plugs`. | `crates/core/src/api/automations.rs` | E2E test verifies cross-org `POST /api/v1/plugs` returns `404` |
| **C-5** | Fixed `oauth_browser_callback` redirect target to `{app_url}/integrations/callback/{provider_id}?code=...&state=...&error=...` matching `App.tsx:95`; fixed fallback callback URL in `SettingsPanels.tsx` to `/api/v1/integrations/callback/${selectedId}`. | `crates/core/src/api/integrations.rs`, `frontend/src/pages/settings/SettingsPanels.tsx` | E2E test verifies `302` Location header |
| **C-6** | Returned `links` (and `short_links`) from `GET /api/v1/short-links` and `link` (and `short_link`) from `POST /api/v1/short-links` to match frontend `api.ts` & `SettingsPage.tsx`. | `crates/core/src/api/extras.rs` | E2E test verifies `link` & `links` keys |
| **C-7** | Added `"/public/*"` and `"/media/files/*"` to `run_worker_first` in `wrangler.toml` and removed unused `"/webhooks/*"`. | `wrangler.toml` | Static review + wasm check |

---

## HIGH Fixes (16/16)

| ID | Root-Cause Fix | Modified Files | Verification |
|---|---|---|---|
| **H-1** | Required `body.state` for all OAuth2 flows in `connect_provider`, validated `state + organization_id + user_id + provider_id + expires_at > now`, and atomically deleted it for single use. | `crates/core/src/api/integrations.rs` | E2E test verifies missing state (`400`) & forged state (`401`) |
| **H-2** | Delegated `mastodon::validate_instance_url` to `security::validate_outbound_url` (blocking `[::1]`, ULA, link-local, IPv4-mapped IPv6, CGNAT, `0.0.0.0`, `localhost.`). Added custom redirect SSRF policy + `SsrfSafeDnsResolver` (blocking private resolved IPs / DNS rebinding) in `ReqwestHttpClient`, and manual redirect-hop SSRF validation in `WorkerHttpClient`. | `crates/core/src/security.rs`, `crates/core/src/providers/mastodon.rs`, `crates/server/src/http_client.rs`, `crates/worker/src/lib.rs` | Unit test `mastodon_ssrf_blocks_private_hosts` + wasm check |
| **H-3** | Bound password reset JWTs to `sessions_valid_after` AND a constant-time hash fingerprint (`pwh`) of the current `password_hash` (immediate single-use invalidation). Gated `reset_token_dev` behind explicit `DEV_EXPOSE_TOKENS=true` / `DEV_EXPOSE_RESET_TOKEN=true` in non-prod. Defaulted `ENVIRONMENT` in `postiz-server` to `"production"`. | `crates/core/src/api/auth.rs`, `crates/server/src/main.rs` | E2E test verifies no default `reset_token_dev` and `401` on reset token replay |
| **H-4** | Verified `inv.email.eq_ignore_ascii_case(&ctx.email)` (`403` on mismatch) and atomically claimed invitations via `UPDATE org_invitations SET accepted_at = ? WHERE id = ? AND accepted_at IS NULL` before granting membership. | `crates/core/src/api/orgs.rs` | E2E test verifies wrong-email `403` & valid accept `200` |
| **H-5** | Populated `organization_id` in `DbJobQueue::enqueue`; scoped `admin_overview` `job_queue` counts & rows to `ctx.org_id` for non-SuperAdmin org admins; restricted `POST /api/v1/admin/scheduler/tick` strictly to `ctx.is_super_admin`. | `crates/core/src/api/admin.rs`, `crates/core/src/jobs.rs` | `cargo test` |
| **H-6** | Enforced `organization_id` (and `user_id` for AI chats) ownership checks on `create_comment` (`post_id` & `parent_id`), `ai_routes::list_messages` + `can_edit_posts()` on AI chat/create, `autoposts`/`webhooks`/`automations` integration IDs, `process_poll_autopost` org filter, `media` folder IDs (`folder_id`/`parent_id`), `posts` `tag_ids` & `evergreen_queue_id`, and `update_integration` `customer_id`. | `crates/core/src/api/posts.rs`, `crates/core/src/api/ai_routes.rs`, `crates/core/src/api/automations.rs`, `crates/core/src/api/media.rs`, `crates/core/src/api/integrations.rs`, `crates/core/src/jobs.rs` | `cargo test` |
| **H-7** | Enforced `can_schedule_direct()` on resolved per-row CSV `state` in `bulk_csv_import` (blocking Contributor `QUEUE` bypass). Enforced `ctx.require_customer_access` / `can_access_customer` across all post mutations/reads/exports/comments/attempts and all analytics endpoints. | `crates/core/src/api/posts.rs`, `crates/core/src/api/analytics.rs` | E2E test verifies Contributor CSV `QUEUE` returns `403` |
| **H-8** | Inserted the `posts` row BEFORE calling `shorten_urls_in_text`, then updated `posts.content` with shortened URLs so FK `short_links.post_id -> posts.id` always succeeds. | `crates/core/src/api/posts.rs` | E2E test verifies `short_link: true` creates valid `/s/` link |
| **H-9** | Supported `MEDIA_DIR`/`STORAGE_DIR` and `FRONTEND_DIST_DIR`/`STATIC_DIR` in `main.rs`, aligned `Dockerfile`/`docker-compose.yml`/`.env.example`, and stripped `sqlite://`/`sqlite:`/`file:` prefixes AND `?mode=rwc` query strings in `sqlite.rs`. | `crates/server/src/main.rs`, `crates/server/src/sqlite.rs`, `Dockerfile`, `docker-compose.yml`, `.env.example` | E2E test opens `sqlite://:memory:?mode=rwc` cleanly |
| **H-10** | Updated `test_webhook` to query and return `{ "ok": delivered, "delivery": <latest webhook_deliveries row> }`. | `crates/core/src/api/automations.rs` | `cargo test` |
| **H-11** | Aligned `analytics::overview` JSON response keys with frontend `AnalyticsOverview` (`engagements`, `reach`, `followers`, `posts_published`, `heatmap[].score`, `top_posts[].post_id` with per-post `impressions`/`engagements`/`clicks`). | `crates/core/src/api/analytics.rs` | `cargo test` |
| **H-12** | Added `UpdateEvergreenReq` with all `Option<...>` fields and `COALESCE` SQL update returning `{ "queue": ... }`. | `crates/core/src/api/extras.rs` | E2E test verifies partial `{ "paused": true }` returns `200` + `{ queue }` |
| **H-13** | Added `#[serde(alias = "reply")]` / `#[serde(alias = "dm")]` on `AutomationReq`/`UpdateAutomationReq` and returned both `reply`/`dm` and `replies`/`dms` in responses. | `crates/core/src/api/automations.rs` | `cargo test` |
| **H-14** | Added `row_no` and `valid: bool` fields to `BulkCsvRow` (alongside `row_number`). | `crates/core/src/domain.rs` | Unit test `h14_h15_recurrence_bare_freq_utm_aliases_and_csv_fields` |
| **H-15** | Accepted both `RRULE:FREQ=...` and bare `FREQ=...` in `next_occurrence`, added `validate_recurrence_rule` on post create/update, normalized `ComposerModal.tsx` to `RRULE:FREQ=...`, and added `#[serde(alias = "utm_*")]` on `UtmParams`. | `crates/core/src/domain.rs`, `crates/core/src/api/posts.rs`, `frontend/src/components/ComposerModal.tsx` | Unit test `h14_h15_recurrence_bare_freq_utm_aliases_and_csv_fields` |
| **H-16** | Treated `target_id == "all" || target_id == org_id` as workspace-wide in `public_review_get` & `create_review_link` (and updated `ApprovalsPage.tsx` to send `"all"`). Decrypted and returned non-secret `extra_config` (`base_url`, `model`) for `"ai"` in `list_provider_configs`. | `crates/core/src/api/posts.rs`, `crates/core/src/api/integrations.rs`, `frontend/src/pages/ApprovalsPage.tsx` | `cargo test` + `tsc` |

---

## MEDIUM & Bonus LOW Fixes (11/11 MEDIUM + 4 LOW)

| ID | Root-Cause Fix | Modified Files |
|---|---|---|
| **M-1** | Changed `D1DatabaseAdapter::execute` `.unwrap_or(1)` to `.unwrap_or(0)`. | `crates/worker/src/lib.rs` |
| **M-2** | Added provider env var aliases in `resolve_provider_client_config` (`SLACK_*`, `YOUTUBE_*`/`GOOGLE_*`, `GOOGLE_GMB_*`, `PINTEREST_*`, `TELEGRAM_*`, `DISCORD_BOT_TOKEN*`) and exported all keys in `worker/src/lib.rs`, `wrangler.toml`, and `.env.example`. | `crates/core/src/jobs.rs`, `crates/worker/src/lib.rs`, `wrangler.toml`, `.env.example` |
| **M-3** | Added expired `job_queue` lease reclaim (`status = 'running' AND locked_until < now`), async Cloudflare Queue dispatch (`JobQueue::is_async()`) for due `QUEUE` posts, and evergreen queue recycling in `run_scheduler_tick`. | `crates/core/src/ports.rs`, `crates/core/src/jobs.rs`, `crates/worker/src/lib.rs` |
| **M-4** | Rejected edits/state changes to `PUBLISHED` or `PUBLISHING` posts (`409 Conflict`) in `update_post` and `request_changes` (verifying `updated == 0` before inserting comment). | `crates/core/src/api/posts.rs` |
| **M-5** | Added centralized security headers (`CSP`, `HSTS` on HTTPS, `X-Frame-Options: DENY`, `X-Content-Type-Options: nosniff`, `Referrer-Policy`, `Permissions-Policy`) across API responses, `postiz-server` SPA assets, and `postiz-worker` `ASSETS`; used `ApiResponse::set_header` to prevent duplicate `Cache-Control` headers. | `crates/core/src/ports.rs`, `crates/core/src/api/mod.rs`, `crates/server/src/main.rs`, `crates/worker/src/lib.rs` |
| **M-6** | Stopped storing session JWTs in `localStorage` in `frontend/src/lib/api.ts` (purging any legacy key and relying solely on the `HttpOnly; SameSite=Lax` cookie via `credentials: 'include'`). | `frontend/src/lib/api.ts` |
| **M-7** | Wrapped `postiz-server` request body reads in `http_body_util::Limited` (105 MB for `/api/v1/media/upload`, 2 MB for all other routes), returning `413 Payload Too Large`. | `crates/server/src/main.rs` |
| **M-8** | Converted `update_webhook`, `update_autopost`, `update_automation`, `update_plug`, `update_tag`, `update_signature`, `update_set`, `update_customer` to partial `Option<T>` + `COALESCE` updates with enum validation and full entity responses. | `crates/core/src/api/automations.rs`, `crates/core/src/api/extras.rs`, `crates/core/src/api/integrations.rs` |
| **M-9** | Hydrated `post.media` (`MediaDto[]`) in `get_post` and `public_review_get`, and emitted `integration_name` / `integration_picture` alongside `channel_name` / `channel_picture` in `PostDto` & `calendar_posts`. | `crates/core/src/domain.rs`, `crates/core/src/api/posts.rs` |
| **M-10** | Persisted dynamically registered Mastodon custom-instance `(client_id, client_secret)` AES-256-GCM encrypted in `oauth_states.extra_json` and restored them during `connect_provider`. | `crates/core/src/providers/mastodon.rs`, `crates/core/src/api/integrations.rs` |
| **M-11** | Replaced `OWNER/postiz-my` placeholder with `https://github.com/postiz-my/postiz-my` across server/worker/wrangler/env-example and added an AGPL-3.0 + source repository footer to `PublicReviewPage.tsx`. | `crates/server/src/main.rs`, `crates/worker/src/lib.rs`, `wrangler.toml`, `.env.example`, `frontend/src/pages/PublicReviewPage.tsx` |
| **L-1, L-3, L-5, L-6** | Guarded against demoting/disabling the last active `OWNER` (`orgs.rs`), sanitized raw DB error strings in production HTTP responses (`ports.rs`, `api/mod.rs`), sanitized `\r`/`\n`/`"` in `WorkerHttpClient` multipart headers (`worker/src/lib.rs`), verified `post_id` org ownership in `create_short_link` (`extras.rs`), and aligned `importBulkCsv` error type (`frontend/src/lib/api.ts`). | `crates/core/src/api/orgs.rs`, `crates/core/src/ports.rs`, `crates/core/src/api/mod.rs`, `crates/worker/src/lib.rs`, `crates/core/src/api/extras.rs`, `frontend/src/lib/api.ts` |
