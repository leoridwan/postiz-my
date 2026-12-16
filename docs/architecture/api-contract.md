# postiz-my HTTP API Contract

Canonical contract shared between `crates/core/src/api` (Rust backend) and `frontend/src/lib/api.ts` (React SPA).
All responses are JSON (`Content-Type: application/json`) unless noted otherwise.
Errors always use:
```json
{ "error": "CODE", "message": "Human readable message", "fields": [{"field":"...","message":"..."}] }
```

## Authentication
- Session cookie `postiz_session` (HttpOnly, SameSite=Lax, Path=/) **or** `Authorization: Bearer <jwt>`
- Active workspace header `X-Org-Id: <org_id>` (defaults to user's first active org)
- Public API v1 (`/public/v1/*`): `Authorization: Bearer <org_api_key>` or `X-API-Key: <org_api_key>`

## Health, Docs & Public Routes
- `GET /healthz` -> `{ status: "ok", version, license: "AGPL-3.0-only", source_repo }`
- `GET /readyz` -> `{ status: "ready", db: "ok" }`
- `GET /api/docs` -> OpenAPI 3.1 JSON spec
- `GET /s/:code` -> 302 redirect to `target_url` (+ atomic click increment)
- `GET /media/files/:storage_key` -> streams media bytes safely (UUID-validated key only)

## 1. Auth (`/api/v1/auth`)
- `GET /api/v1/auth/status` -> `{ registration_enabled, has_users, source_repo, license }`
- `POST /api/v1/auth/register` `{ email, password, name, org_name?, timezone_name? }` -> `201 { user, org, organizations, token }` (+ sets session cookie; first user auto-becomes `is_super_admin = true` & `OWNER`)
- `POST /api/v1/auth/login` `{ email, password }` -> `200 { user, org, organizations, token }` (+ sets session cookie)
- `POST /api/v1/auth/logout` -> `200 { ok: true }` (+ clears session cookie)
- `POST /api/v1/auth/forgot` `{ email }` -> `200 { ok: true, reset_token_dev? }`
- `POST /api/v1/auth/reset` `{ token, new_password }` -> `200 { ok: true }`

## 2. User & Organizations (`/api/v1/user`, `/api/v1/orgs`)
- `GET /api/v1/user/me` -> `{ user, org, role, organizations, unread_notifications, streak_days }`
- `PUT /api/v1/user/profile` `{ name?, timezone_name?, email_prefs? }` -> `{ user }`
- `PUT /api/v1/user/password` `{ current_password, new_password }` -> `{ ok: true }`
- `POST /api/v1/orgs` `{ name, description? }` -> `201 { org }`
- `PUT /api/v1/orgs/current` `{ name?, description?, shortlink_mode?, default_utm? }` -> `{ org }`
- `POST /api/v1/orgs/api-key/rotate` (ADMIN+) -> `{ api_key, prefix }` (plaintext returned ONCE)
- `GET /api/v1/orgs/team` -> `{ members: [...], invitations: [...] }`
- `POST /api/v1/orgs/team/invite` (ADMIN+) `{ email, role, customer_ids? }` -> `201 { invitation, invite_token }`
- `POST /api/v1/orgs/team/accept` `{ token }` -> `{ org }`
- `PUT /api/v1/orgs/team/:member_id` (ADMIN+) `{ role?, customer_ids?, disabled? }` -> `{ member }`
- `DELETE /api/v1/orgs/team/:member_id` (ADMIN+) -> `{ ok: true }`

## 3. Providers, Setup Wizard, Clients & Channels (`/api/v1/providers`, `/api/v1/customers`, `/api/v1/integrations`)
- `GET /api/v1/providers` -> `{ providers: Capabilities[] }` (with `configured: bool` & `callback_url`!)
- `GET /api/v1/providers/configs` (ADMIN+) -> `{ configs: [{ provider_id, client_id, has_secret, enabled, source: "db"|"env"|"none" }] }`
- `PUT /api/v1/providers/configs/:provider_id` (ADMIN+) `{ client_id?, client_secret?, extra_config?, enabled? }` -> `{ ok: true }`
- `POST /api/v1/providers/configs/:provider_id/test` (ADMIN+) -> `{ ok, message, details? }`
- `GET /api/v1/customers` -> `{ customers: [...] }`
- `POST /api/v1/customers` `{ name, color?, notes? }` -> `201 { customer }`
- `PUT /api/v1/customers/:id` `{ name?, color?, notes? }` -> `{ customer }`
- `DELETE /api/v1/customers/:id` -> `{ ok: true }`
- `GET /api/v1/integrations` -> `{ integrations: [...] }` (NEVER returns tokens!)
- `GET /api/v1/integrations/auth-url/:provider_id?instance_url=` -> `{ url, state }`
- `POST /api/v1/integrations/connect/:provider_id` `{ code?, state?, custom_fields?, instance_url? }` -> `{ integration, requires_target_selection, targets? }`
- `POST /api/v1/integrations/:id/select-target` `{ target_id, name, username?, picture_url?, access_token?, metadata? }` -> `{ integration }`
- `POST /api/v1/integrations/demo-connect` `{ provider_id, name?, handle? }` (dev/sandbox helper clearly labeled as `sandbox_demo: true` in metadata for UI testing when user has no OAuth keys yet — clearly flagged!) -> `201 { integration }`
- `PUT /api/v1/integrations/:id` `{ custom_name?, customer_id?, disabled?, posting_times?, additional_settings? }` -> `{ integration }`
- `POST /api/v1/integrations/:id/refresh` -> `{ integration }`
- `DELETE /api/v1/integrations/:id` -> `{ ok: true }`

## 4. Posts, Calendar, Approvals, Bulk CSV & Comments (`/api/v1/posts`)
- `GET /api/v1/posts?start=&end=&state=&integration_id=&customer_id=&tag_id=&search=&limit=&offset=` -> `{ posts: [...] }`
- `GET /api/v1/posts/calendar?start=&end=&customer_id=&integration_id=&tag_id=` -> `{ posts: [...] }` (lightweight sub-50ms calendar projection)
- `GET /api/v1/posts/find-slot?integration_id=` -> `{ next_slot_at }`
- `GET /api/v1/posts/:id` -> `{ post, children, tags, attempts, comments }`
- `POST /api/v1/posts` `{ mode: "draft"|"schedule"|"now"|"approval", publish_at, timezone_name, short_link?, recurrence_rule?, recurrence_end_at?, recurrence_max_count?, evergreen_queue_id?, tag_ids?, posts: [{ integration_id, content, title?, media_ids?, settings?, comments?: [{ content, delay_minutes?, media_ids? }] }] }` -> `201 { group_id, posts: [...] }`
- `POST /api/v1/posts/validate` (same payload) -> `{ valid, errors: [{ integration_id, issues: [{ field, message }] }] }`
- `PUT /api/v1/posts/:id` `{ content?, title?, media_ids?, settings?, publish_at?, timezone_name?, state?, tag_ids?, recurrence_rule? }` -> `{ post }`
- `PUT /api/v1/posts/:id/reschedule` `{ publish_at, timezone_name?, apply_to_group? }` -> `{ ok: true }`
- `POST /api/v1/posts/:id/publish-now` -> `{ post, outcome }`
- `POST /api/v1/posts/:id/retry` -> `{ post }`
- `POST /api/v1/posts/:id/duplicate` -> `201 { post }`
- `POST /api/v1/posts/:id/approve` (APPROVER/ADMIN/OWNER) `{ comment? }` -> `{ post }`
- `POST /api/v1/posts/:id/request-changes` (APPROVER/ADMIN/OWNER) `{ comment }` -> `{ post }`
- `DELETE /api/v1/posts/:id?group=false` -> `{ ok: true }`
- `POST /api/v1/posts/bulk-csv/preview` `{ csv_text, timezone_name, default_integration_ids? }` -> `{ total_rows, valid_rows, invalid_rows, rows: [...] }`
- `POST /api/v1/posts/bulk-csv/import` `{ csv_text, timezone_name, default_integration_ids?, target_state? }` -> `201 { batch_id, created_count, skipped_count, errors }`
- `GET /api/v1/posts/export?format=csv|json&start=&end=` -> CSV or JSON download
- `GET /api/v1/posts/:id/attempts` -> `{ attempts: [...] }`
- `GET /api/v1/posts/:id/comments` -> `{ comments: [...] }`
- `POST /api/v1/posts/:id/comments` `{ content, parent_id?, anchor_start?, anchor_end?, anchor_quote? }` -> `201 { comment }`
- `PUT /api/v1/posts/comments/:comment_id/resolve` `{ resolved: bool }` -> `{ comment }`

## 5. External Client Review Links (`/api/v1/review-links`, `/api/v1/public/review/:token`)
- `GET /api/v1/review-links` -> `{ links: [...] }`
- `POST /api/v1/review-links` `{ scope_type: "post"|"group"|"calendar", target_id, allow_approval?, allow_comments?, expires_in_days? }` -> `201 { link, token, url }`
- `DELETE /api/v1/review-links/:id` -> `{ ok: true }`
- `GET /api/v1/public/review/:token` (PUBLIC, no auth) -> `{ scope_type, allow_approval, allow_comments, posts: [...], comments: [...] }`
- `POST /api/v1/public/review/:token/comment` (PUBLIC) `{ post_id, display_name, content, parent_id?, anchor_start?, anchor_end?, anchor_quote? }` -> `201 { comment }`
- `POST /api/v1/public/review/:token/decision` (PUBLIC) `{ post_id, decision: "approve"|"request_changes", display_name, note? }` -> `{ post }`

## 6. Media Library (`/api/v1/media`)
- `GET /api/v1/media?folder_id=&search=&media_type=&tag=&page=&limit=` -> `{ items: [...], total, folders: [...] }`
- `POST /api/v1/media/upload` (multipart/form-data OR JSON base64 `{ filename, mime_type, data_base64, folder_id?, alt_text?, tags? }`) -> `201 { media }`
- `POST /api/v1/media/from-url` `{ url, folder_id?, alt_text?, tags? }` (SSRF-validated!) -> `201 { media }`
- `PUT /api/v1/media/:id` `{ alt_text?, folder_id?, tags?, original_name? }` -> `{ media }`
- `DELETE /api/v1/media/:id` -> `{ ok: true }`
- `POST /api/v1/media/bulk-delete` `{ ids: string[] }` -> `{ deleted_count }`
- `POST /api/v1/media/bulk-move` `{ ids: string[], folder_id: string|null }` -> `{ moved_count }`
- `GET /api/v1/media/folders` / `POST /api/v1/media/folders` `{ name, parent_id? }` / `DELETE /api/v1/media/folders/:id`

## 7. Tags, Signatures, Sets/Templates, Evergreen Queues & Short Links
- `GET /api/v1/tags`, `POST /api/v1/tags` `{ name, color }`, `PUT /api/v1/tags/:id`, `DELETE /api/v1/tags/:id`
- `GET /api/v1/signatures`, `POST /api/v1/signatures` `{ name, content, auto_add?, channel_ids? }`, `PUT /api/v1/signatures/:id`, `DELETE /api/v1/signatures/:id`
- `GET /api/v1/sets?category=`, `POST /api/v1/sets` `{ name, category, content }`, `PUT /api/v1/sets/:id`, `DELETE /api/v1/sets/:id`
- `GET /api/v1/evergreen`, `POST /api/v1/evergreen` `{ name, color?, schedule_slots, timezone_name?, shuffle? }`, `PUT /api/v1/evergreen/:id`, `DELETE /api/v1/evergreen/:id`
- `GET /api/v1/short-links`, `POST /api/v1/short-links` `{ target_url, post_id?, custom_code? }`, `DELETE /api/v1/short-links/:id`

## 8. Analytics (`/api/v1/analytics`)
- `GET /api/v1/analytics/overview?days=30&integration_id=` -> `{ summary, series, by_platform, top_posts, heatmap }`
- `POST /api/v1/analytics/sync/:integration_id` -> `{ synced_snapshots }`
- `GET /api/v1/analytics/export?days=30&format=csv` -> CSV download

## 9. Automations, RSS AutoPost, Plugs & Webhooks
- `GET/POST/PUT/DELETE /api/v1/webhooks` (`POST /api/v1/webhooks/:id/test`, `GET /api/v1/webhooks/:id/deliveries`)
- `GET/POST/PUT/DELETE /api/v1/autoposts` (`POST /api/v1/autoposts/test` `{ feed_url }`, `POST /api/v1/autoposts/:id/run`)
- `GET/POST/PUT/DELETE /api/v1/automations` (`GET /api/v1/automations/:id/runs`)
- `GET/POST/PUT/DELETE /api/v1/plugs`

## 10. AI Content Generator & Copilot (`/api/v1/ai`)
- `POST /api/v1/ai/generate` `{ prompt, platform?, tone?, action: "generate"|"rewrite"|"hashtags"|"thread"|"shorten"|"alt_text", count? }` -> `{ variants: string[], model, provider }`
- `GET /api/v1/ai/conversations`, `POST /api/v1/ai/conversations`, `GET /api/v1/ai/conversations/:id/messages`, `POST /api/v1/ai/conversations/:id/chat` `{ message }` -> `{ assistant_message }`

## 11. Notifications, Announcements & Admin Ops Inspector
- `GET /api/v1/notifications` -> `{ notifications: [...], unread_count }`
- `POST /api/v1/notifications/read-all` -> `{ ok: true }`
- `GET /api/v1/announcements`, `POST /api/v1/announcements` (SuperAdmin), `DELETE /api/v1/announcements/:id` (SuperAdmin)
- `GET /api/v1/admin/overview` (ADMIN+) -> `{ stats, recent_attempts, recent_jobs, recent_audit_logs }`
- `POST /api/v1/admin/scheduler/tick` (ADMIN+) -> `{ claimed_posts, processed_jobs, refreshed_tokens }`

## 12. Public REST API v1 (`/public/v1/*`)
Authenticated via `Authorization: Bearer <org_api_key>`:
- `GET /public/v1/me`
- `GET /public/v1/integrations`
- `GET /public/v1/posts`, `POST /public/v1/posts`, `DELETE /public/v1/posts/:id`
- `GET /public/v1/media`, `POST /public/v1/media/from-url`
- `GET /public/v1/analytics/overview`
