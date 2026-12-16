# `postiz-my` v1.0 — Product Specification & QA Acceptance Criteria

> **Version:** 1.0.0-spec  
> **License:** GNU AGPL-3.0-only (including Section 13 Network Interaction compliance)  
> **Architecture:** Dual-target Rust (`crates/core` shared by `crates/server` native Axum binary and `crates/worker` Cloudflare Workers Wasm) + React SPA (mobile-first PWA) + SQLite / Cloudflare D1 (optional PostgreSQL for large self-hosted) + Local FS / S3 / Cloudflare R2  
> **Sources:** Synthesized from [postiz-feature-inventory.md](./research/postiz-feature-inventory.md), [user-feedback.md](./research/user-feedback.md), [platform-api-matrix.md](./research/platform-api-matrix.md), and [cloudflare-compatibility.md](./architecture/cloudflare-compatibility.md).

---

## 1. Product Vision, Goals & Non-Goals

### 1.1 Vision
`postiz-my` is a fast, secure, self-hostable and edge-deployable open-source social media scheduling and collaboration platform built in Rust and React. It delivers **full core feature parity with Postiz** while eliminating Postiz's 9-container Temporal/Elasticsearch infrastructure bloat, fixing every verified security vulnerability class, upgrading scheduling reliability to two-phase idempotency, and shipping the top agency/creator workflows requested by the community.

### 1.2 Core Engineering & Product Targets
| Metric | Original Postiz (`v1.47.0`) | `postiz-my` v1.0 Target |
|---|---|---|
| Docker deployment footprint | 9 containers, ~4.4 GB image | **1 container** (`postiz-my` + embedded SQLite; optional external Postgres), **< 50 MB image** |
| Idle memory consumption | ~1.5–4+ GB (Temporal + ES 7.17 + 36 workers) | **< 50 MB idle RAM** (native) / **< 128 MB isolate cap** (CF Workers) |
| Required env vars to boot | 150+ vars across `.env.example` | **3 required env vars** (`DATABASE_URL`, `APP_URL`, `MASTER_KEY`) |
| Calendar load time (100+ posts) | 30s+ reported lag | **< 150 ms p95 API**, smooth virtualized UI |
| Token encryption at rest | Plaintext by default (`EmptyProvider`) | **Mandatory AEAD** (AES-256-GCM) with zero opt-out |
| Edge deployment | Impossible (Node/Temporal/sharp/ES) | **Native Cloudflare Workers + D1 + R2 + Queues** |

### 1.3 Explicit Non-Goals (Excluded from v1.0 AGPL Core)
- Cloud SaaS billing engines (Stripe checkout/subscriptions, RevenueCat webhooks, AppSumo lifetime codes, CASL paid-tier quota locks).
- Marketing/tracking pixels (Plausible, Datafast, Dub, FB/X/LinkedIn/GTM, Chatbase, affiliate/review-ask banners).
- Legacy Gitroom marketplace & GitHub stars/trending models (`GitHub`, `Orders`, `SocialMediaAgency`, `MessagesGroup`).
- Heavy 25-table Mastra AI runtime or mandatory paid RunPod video transcoding.
- Unofficial/fragile scraping or browser-cookie providers (e.g., Skool Chrome extension cookies) in v1.0 core.

---

## 2. Deployment Modes & Infrastructure Parity

1. **Self-Hosted Native (`crates/server`)**:
   - Single static binary or `< 50 MB` multi-stage Docker image serving the compiled React SPA and REST API from the **same origin** (eliminating split-domain CORS/cookie/`Invalid state` bugs).
   - Embedded SQLite (WAL mode, `foreign_keys=ON`) by default; PostgreSQL optional for multi-node/high-volume agencies.
   - Forward-only versioned SQL migrations (`migrations/0001_initial.sql`, ...) applied cleanly at startup (never `prisma db push`).
   - Built-in Tokio scheduler worker pool with lazy per-provider concurrency semaphores; optional local `ffmpeg` for video thumbnailing/transcoding.
   - Health probes: `GET /healthz` (liveness) and `GET /readyz` (DB + migration + key verification).
2. **Cloudflare Edge (`crates/worker` -> `wasm32-unknown-unknown`)**:
   - Runs on Cloudflare Workers (`fetch`, minute `scheduled` cron, `queue` consumer) + Static Assets + D1 (unified SQLite schema, atomic `D1Database::batch`) + R2 (public/presigned media) + Cloudflare Queues & DLQ.
   - Zero Node SDKs (`googleapis`, `twitter-api-v2`, `@atproto/api`, `sharp`, `image-to-pdf`). All providers use runtime-agnostic `HttpClient` + `MediaSource` traits.
   - Honest UI/doc ceilings for Workers Free (10 ms CPU, 50 subrequests, 500 MB D1, no Queues) vs. Paid ($5/mo+, Queues + 1,000 subrequests) vs. Native Binary.

---

## 3. Security-by-Default Requirements (Eliminating All Verified Postiz CVE Classes)

Every verified Postiz vulnerability class MUST be structurally prevented:

| Threat / Postiz Advisory | Structural Mitigation in `postiz-my` |
|---|---|
| **Path traversal / arbitrary file read** (`GHSA-5m7p-wphr-xjp7` / `CVE-2026-19264`, `GHSA-q6r4-5ph8-gr45`, `GHSA-jwv2-hpxf-9gwr`) | Media stored exclusively under opaque **UUIDv7** keys (`^[0-9a-f-]+\.[a-z0-9]+$`). Local FS driver canonicalizes root + rejects `..`/symlinks. Zero dynamic provider method dispatch over HTTP. |
| **Forged signed tokens / cross-org takeover** (`GHSA-fw23-6gv6-pr5p`) | Strict **domain-separated tokens** (distinct purpose/HKDF subkeys for `session`, `oauth_state`, `review_link`, `org_invite`, `password_reset`, `email_verify`). Every tenant-scoped SQL query enforces `organization_id` membership middleware. |
| **Predictable PRNG tokens** (`GHSA-629m-99qx-356r`) | OS CSPRNG (`getrandom` / `OsRng` / WebCrypto) exclusively for all session IDs, OAuth state/PKCE verifiers, API keys, invite/review tokens, and short codes. API keys stored only as SHA-256 hashes + short prefix (`pm_live_xxxx`). |
| **Webhook & Media SSRF** (`GHSA-89v5-38xr-9m4j` / `CVE-2026-34590`) | Centralized `SafeHttpClient`: HTTPS-only in prod, resolves DNS once and blocks RFC1918, loopback, link-local (`169.254.0.0/16`), CGNAT, IPv6 ULA/loopback at socket-connect time (anti-DNS-rebinding), disables unsafe redirects. Local media read directly from storage backend — never self-fetched via `APP_URL`. |
| **Stored XSS** (`GHSA-hhxq-3wg7-4rj8`, `GHSA-95x5-2rrg-fpwj`) | Ban `dangerouslySetInnerHTML` across React frontend (ESLint rule). Server-side HTML sanitization (`ammonia`) + client `DOMPurify` where rich text renders. Strict `Content-Security-Policy`, `X-Content-Type-Options: nosniff`, `Referrer-Policy`, and `HttpOnly; SameSite=Lax; Secure` cookies. |
| **Plaintext OAuth tokens at rest** | Mandatory AEAD (**AES-256-GCM**) encryption for all `*_enc` columns (`access_token_enc`, `refresh_token_enc`, `client_secret_enc`, `secret_enc`, `custom_instance_enc`). Refuse production startup if `MASTER_KEY` is missing, `< 32` bytes decoded, or matches a known placeholder. |
| **Secret leakage in API responses** (`GHSA-jhfm-m4vp-jcpc`) | Strict separation between DB row structs and API DTO structs; sensitive fields are structurally absent from serialized responses and redacted from logs. |
| **Privilege escalation & weak HMAC** (`Issue #866`, `GHSA-4hw5-43cf-g9wp`) | Central RBAC guard enforces `actor.role_rank > target.role_rank` (except Owner managing Admins). Constant-time HMAC verification (`subtle::ConstantTimeEq`) on all inbound/outbound webhook signatures. |

---

## 4. Prioritized Feature Specification (v1.0)

### 4.1 Identity, Tenancy, 6-Role RBAC & Approval Workflows (`P0`)
- **Authentication**: Email/password registration (Argon2id on native; WebCrypto PBKDF2-SHA256 on CF Workers), email activation, password reset, session invalidation (`sessions_valid_after`), OAuth/OIDC SSO login (Google, GitHub, Generic OIDC), optional `DISABLE_REGISTRATION=true`.
- **Multi-Organization**: Users belong to 1..N workspaces (`organizations`), instant workspace switcher in top bar, email invitations (`org_invitations` with hashed expiring tokens), self-service account deletion.
- **6-Role Granular RBAC**:
  | Role | Rank | Capabilities |
  |---|---|---|
  | `OWNER` | 60 | Full workspace control, delete org, manage all roles including Admins, API keys, provider credentials. |
  | `ADMIN` | 50 | Manage team (Editor and below), provider configs, channels, webhooks, settings, approve/publish posts. |
  | `EDITOR` | 40 | Create, edit, schedule, publish posts, manage media/templates/tags within assigned client scope. |
  | `APPROVER` | 30 | Review, comment, approve (`PENDING_APPROVAL -> SCHEDULED`), or request changes (`CHANGES_REQUESTED`) on posts in scope. |
  | `CONTRIBUTOR` | 20 | Create/edit drafts and submit for approval (`DRAFT -> PENDING_APPROVAL`); **cannot** directly schedule or publish. |
  | `VIEWER` | 10 | Read-only access to calendar, posts, media, and analytics within assigned client scope. |
- **Client / Channel Group ACLs**: Optional `customer_ids_json` on `user_organizations` restricts agency contractors/clients strictly to assigned `customers` (brands) and their channels across calendar, composer, media, analytics, and API.
- **Native Approval State Machine**:
  `DRAFT -> PENDING_APPROVAL -> CHANGES_REQUESTED | SCHEDULED -> PUBLISHING -> PUBLISHED | PARTIAL | FAILED`
  - Scheduler strictly ignores posts not in `SCHEDULED` (a `PENDING_APPROVAL` post can NEVER auto-publish even if `publish_at` passes).
  - Full audit trail recorded in `audit_logs` (who submitted, approved, requested changes, published, deleted, and when).
- **External Client Review Links (`/review/:token`)**:
  - Generate cryptographically signed, expiring, revocable links scoped to a single post, a post group, or a client/date-range calendar view (`review_links`).
  - Zero-login client experience: live platform preview, inline text-anchored threaded comments (`comments` with `anchor_start`/`anchor_end`/`anchor_quote` + resolve), and one-click **Approve** or **Request Changes** (when `allow_approve=1`).

### 4.2 Bulletproof Two-Phase Idempotent Scheduler & Publishing Engine (`P0`)
- **Transactional Job Queue (`job_queue`)**:
  - Lease-based claiming (`locked_until`, `lease_token`, `attempts`, `max_attempts`) with atomic SQLite/D1 batch or PostgreSQL `FOR UPDATE SKIP LOCKED`.
  - Stale lease reclamation automatically recovers crashed workers; hourly missing-post watchdog sweeps any orphaned `SCHEDULED` posts.
- **Two-Phase Async State Machine**:
  - `post()` -> returns `Completed { external_post_id, permalink }` OR `Pending { state_json, poll_after_secs }`.
  - Durable polling calls `check_post_status()` (no in-request `sleep` loops) until ready -> `finalize_post()`.
  - **Arm -> Confirm -> Publish** handshake for platforms without native idempotency keys (X, LinkedIn, Pinterest, FB Stories, Bluesky, Reddit) to prevent duplicate posts on network timeout.
  - Persist `idempotency_key` + `external_post_id` + `release_url` atomically upon provider ACK.
  - **Decoupled Side Effects**: Webhooks, notifications, digest emails, streaks, and plugs run as separate downstream jobs — a downstream error NEVER retries publishing.
- **IANA Timezone & DST Correctness**:
  - All DB timestamps stored as UTC ISO-8601 (`YYYY-MM-DDTHH:MM:SS.sssZ`).
  - Users and schedules store canonical IANA timezone names (e.g., `America/New_York`, `Asia/Kuala_Lumpur`) resolved via compiled-in `chrono-tz` — zero dependence on host OS tzdata or `TZ` env var.
  - Recurring/evergreen occurrences compute next UTC timestamp from local wall-clock time + IANA zone so DST changes never drift posting times by ±1 hour.
- **Typed Error Classification & Execution Diagnostics**:
  - `ProviderError` variants: `Retryable`, `RateLimited { retry_after_secs }`, `RefreshNeeded`, `Disconnect`, `PublishedWithError`, `Fatal`.
  - Every attempt appends a row to `post_execution_attempts` (`attempt_no`, `http_status`, `error_code`, `provider_message`, `remediation_hint`, `request_id`).
  - UI displays a clickable **"Failed — View Diagnostics & Retry"** drawer directly on failed calendar cards.

### 4.3 Social Channels, Provider Setup Wizard & 22 Platforms (`P0` + `P1`)
- **Interactive Provider Setup Wizard (Admin UI)**:
  - Stores per-org/instance OAuth credentials encrypted in `provider_configs` (with env-var override support — zero container restart needed to add platforms).
  - Auto-generates copyable Callback URL (`{APP_URL}/api/integrations/callback/{provider}`), displays exact required scopes checklist, links to official developer portal, and offers a **"Test Credentials"** validation probe.
  - Preserves raw OAuth `error` + `error_description` (with secrets redacted) and displays actionable fix hints instead of generic "Not enough scopes".
- **Resilient OAuth & Proactive Token Refresh**:
  - Server-side PKCE + CSRF state stored in `oauth_states` (bound to user/session, 10m TTL, single-use).
  - **Never overwrite `refresh_token_enc` with `NULL`** when a provider omits it on reconnect (`COALESCE(excluded.refresh_token_enc, refresh_token_enc)`).
  - Serialized per-integration refresh locking (critical for X's single-use rotating refresh tokens).
  - Proactive background refresh worker renews tokens when `< 25%` TTL remains (or `< 50` days for 60-day IG Standalone / Threads tokens) + pre-expiry alert banners/emails + daily channel health check.
- **Channel Organization**: Customer/brand grouping (`customers`), custom channel nickname/avatar, per-channel posting time slots (`posting_times_json`), enable/disable toggle, multi-step page/board/channel picker (`is_between_steps`), shareable client connect links.
- **22 Platforms with Honest Capability Badges**:
  Every provider exposes static `Capabilities` consumed by composer validation and UI badges so users never hit silent API mismatches.

  | Tier | # | Platform (`id`) | Auth | Media Upload | Honest Capability Badges & Caveats |
  |---|---|---|---|---|---|
  | **P0** | 1 | Facebook Pages (`facebook`) | OAuth2 (2-step) | URL-pull (R2) | Pages only (no personal profiles); no mixed photo+video carousels; no Story analytics; non-expiring page token. |
  | **P0** | 2a | Instagram Graph (`instagram`) | FB OAuth2 (2-step) | URL-pull (R2) | Business/Creator only; media mandatory (no text-only); Reels/Carousels(2–20)/Stories/first comment; AI & paid partnership tags. |
  | **P0** | 2b | Instagram Standalone (`instagram-standalone`) | IG OAuth2 (1-step) | URL-pull (R2) | No FB Page required; 60d token auto-refreshed by cron; no `is_paid_partnership` or Reels audio config. |
  | **P0** | 3 | X / Twitter (`x`) | OAuth2 PKCE (S256) | Chunked v2 (`media.write`) | 280 chars (4k+ Premium); native JPEG/PNG/WebP (no GIF bloat); 2h access / rotating 6m refresh; analytics gated behind paid X API tier. |
  | **P0** | 4a | LinkedIn Personal (`linkedin`) | OAuth2 (1-step) | Multipart / Chunked | 3,000 chars (Little Text escaping); 20 images or 1 video or PDF carousel; text-only comments; **no personal analytics**; 60d token (no refresh unless MDP). |
  | **P0** | 4b | LinkedIn Page (`linkedin-page`) | OAuth2 (2-step) | Multipart / Chunked | Same publishing as Personal + **Organization page & post analytics** (12m lookback); 365d refresh (MDP). |
  | **P0** | 5 | TikTok (`tiktok`) | OAuth2 (+PKCE) | Chunked (vid) / Verified URL (photo) | Direct Post & Inbox Draft; unaudited apps forced `SELF_ONLY`; photos require domain-verified R2 URL; no API comments; snapshot stats only. |
  | **P0** | 6 | YouTube (`youtube`) | Google OAuth2 (2-step) | 8 MiB Resumable | Video & Shorts + custom thumbnail (phone-verified); unaudited projects forced `private`; no Community/image posts; Data v3 + Analytics v2. |
  | **P0** | 7 | Pinterest (`pinterest`) | OAuth2 Basic | URL (img) / S3 MP (vid) | Requires Board + media; 2–5 carousel images require identical W×H; video requires cover image; 90d analytics; 60d continuous refresh. |
  | **P0** | 8 | Reddit (`reddit`) | OAuth2 Basic + UA | S3 Lease MP | Multi-subreddit sequential step publishing; async media via listing recovery (no WS); post stats only (no account analytics). |
  | **P0** | 9 | Threads (`threads`) | Meta OAuth2 | URL-pull (R2) | 500 chars; mixed 2–20 carousels; reply threads; 60d cron refresh; account & post insights. |
  | **P0** | 10 | Telegram (`telegram`) | Bot Token + Webhook Pair | URL (<=20MB) / MP (<=50MB) | **4,096 text / 1,024 media caption** strictly enforced; HTML parse mode; albums (2–10); Webhook pairing; **no analytics** (member count only). |
  | **P0** | 11 | Discord (`discord`) | Bot OAuth2 **or** Webhook | Multipart (<=20MB) | Markdown <=2,000 chars; up to 10 attachments; proper thread channel ID tracking for multi-comments; **no analytics**. |
  | **P0** | 12 | Mastodon (+Custom) (`mastodon`, `mastodon-custom`) | OAuth2 + Dynamic `/apps` | Multipart v2 async | Native `Idempotency-Key`; SSRF-validated custom instance URL; dynamic char limit; public post counts (no views). |
  | **P0** | 13 | Bluesky (`bluesky`) | AT OAuth (DPoP+PKCE+PAR) or App Password | Raw Blob / Video Stream | 300 graphemes (`unicode-segmentation`); pure-Rust UTF-8 byte facets; persisted `refreshSession`; public post counts (no views). |
  | **P1** | 14 | Slack (`slack`) | OAuth2 v2 Bot | URL (Block Kit img) | Auto-chunk >3,000 chars across Block Kit sections; threaded replies; no Block Kit video; no analytics. |
  | **P1** | 15 | Dev.to (`devto`) | User API Key | URL-pull (cover/MD) | Markdown articles, max 4 tags, canonical URL, org publishing, article lifetime totals. |
  | **P1** | 16 | Hashnode (`hashnode`) | PAT (`gql.hashnode.com`) | URL-pull (cover/MD) | Uses `coverImageOptions`; **Pro plan badge** (Hashnode restricts GraphQL API to Pro); article lifetime stats. |
  | **P1** | 17 | Medium (`medium`) | Legacy Token | URL-pull (MD) | Marked **`deprecated: true`** with clear UI banner (Medium discontinued new Integration Tokens); legacy-token Markdown only. |
  | **P1** | 18 | WordPress (`wordpress`) | App Password (Basic) | Binary Media + HTML | SSRF-validated domain; custom post types, categories, tags, featured media, draft/publish; no analytics. |
  | **P1** | 19 | Tumblr (`tumblr`) | OAuth2 (2-step) | Multipart NPF | Pure-Rust `imagesize` header dims; up to 30 images or 1 video; post notes/likes/reblogs via `api_key`. |
  | **P1** | 20 | Dribbble (`dribbble`) | OAuth2 | Multipart (<=10MB) | Single 4:3 image Shot (`400x300`/`800x600`); **no token refresh** (fixed Postiz bug); no analytics. |
  | **P1** | 21 | Lemmy (`lemmy`) | Password -> JWT | URL-pull (thumb) | SSRF-validated instance; persisted JWT; Markdown posts & comments; post score/comments stats. |
  | **P1** | 22 | Google Business Profile (`gmb`) | Google OAuth2 (2-step) | URL-pull (1 photo) | `STANDARD`/`EVENT`/`OFFER` posts + CTA; **API approval required badge** (0 QPM unapproved); location daily analytics; no video/post analytics. |

### 4.4 Calendar, Composer, First-Comment, Threads & Content Productivity (`P0` + `P1`)
- **Fast Virtualized Calendar (`/launches`)**:
  - Views: **Day** (posting-slot rows + live now-line), **Week**, **Month**, and **List**.
  - Lightweight date-bounded projection endpoint (`GET /api/posts/calendar?start=&end=&customer_id=&channel_id=&tag_id=&state=`) excluding heavy bodies/settings; virtualized rendering (`@tanstack/react-virtual`).
  - Drag-and-drop rescheduling (`PUT /api/posts/:id/date`), full-text search, multi-channel group split/merge, manual `release_id` linker, status/creation-method/recurring badges.
- **Multi-Channel Post Composer**:
  - Split-pane Global vs. Per-Channel tabs with live platform-accurate previews and real-time pre-flight validation (char/grapheme count, media count/type/size/dimensions, URL counts, Telegram 1,024-char media caption).
  - Rich editors per provider `EditorKind` (`Plain`, `Markdown`, `Html` via TipTap) + `@mention` autocomplete + `/snippet` template insertion.
  - **First-Comment & Thread Automation**: Multi-item thread/follow-up comments (`parent_post_id`) with configurable delay (`0s` to `24h`) on all comment/thread-capable platforms.
  - Actions: Save Draft, Submit for Approval, Schedule at Date/Time (IANA-aware), Add to Next Available Slot (`find-slot`), Post Now.
- **Hashtag Sets, Signatures & Templates (`sets`, `signatures`)**:
  - Reusable caption templates, hashtag groups, and channel presets supporting `{{variable}}` interpolation (e.g., `{{utm_campaign}}`, `{{link}}`, `{{brand}}`) and `/snippet` autocomplete.
  - Reusable Signatures with optional `auto_add` default per workspace/channel.
- **Evergreen & Recurring Queues (`evergreen_queues`)**:
  - Category-based evergreen queues with weekly time-slot rules, pause/resume, shuffle, and auto-recycling.
  - Flexible recurring schedules supporting **RFC-5545 RRULE / Cron**, explicit end date (`recurrence_end_at`), and max occurrence cap (`max_occurrences`), computed in the schedule's IANA timezone.
- **CSV / JSON Bulk Import & Export**:
  - Wizard accepting CSV or JSON uploads -> interactive column mapping -> **dry-run validation preview** highlighting row-level errors (invalid dates, over-limit text, unknown channel, bad media URL) -> atomic batch import as `DRAFT`, `PENDING_APPROVAL`, or `SCHEDULED`.
  - One-click Calendar export to CSV or JSON respecting active filters.

### 4.5 Organized Media Library (`P0` + `P1`)
- **Organization**: Nested/flat **Folders** (`media_folders`), color/text **Tags** (`tags_json`), full-text search by name/alt/tag, **newest-first default sort**, and **auto-select newly uploaded media** inside the composer picker.
- **Bulk Operations**: Multi-select toolbar for bulk delete (soft delete + storage cleanup) and bulk move to folder.
- **Upload & Deduplication**:
  - Pluggable storage backends: **Local FS**, **S3 / MinIO**, and **Cloudflare R2**.
  - SHA-256 content hash deduplication (`sha256`) per workspace (reuses stored object without duplicating storage bytes).
  - Direct streamed upload (`<= 50 MB`) + **Presigned Multipart Upload** (`POST /api/media/presign`) for large videos (`> 50 MB`, bypassing Cloudflare's 100 MB proxy cap).
  - Media metadata badges: dimensions (`width × height`), `duration_ms`, file size, mime type, alt text editor, video thumbnail timestamp picker, and optional native `ffmpeg` thumbnailing/transcoding.

### 4.6 Automation: RSS/Atom Auto-Post, Outbound Webhooks, Plugs & UTM/Short Links (`P1`)
- **RSS / Atom Auto-Post (`autoposts`)**:
  - Conditional HTTP polling (`ETag` / `Last-Modified`), GUID/URL deduplication (`last_guid`, `last_item_url`).
  - Include & exclude keyword filters (`include_keywords_json`, `exclude_keywords_json`), customizable caption template (`{{title}} {{url}} {{summary}}`), daily rate cap (`max_per_day`), optional AI rewrite, optional cover image attach.
  - **Target State Choice**: Publish immediately, add to next slot, or land in **`DRAFT` / `PENDING_APPROVAL`** for human review.
- **Outbound Webhooks (`webhooks`, `webhook_deliveries`)**:
  - Subscribe to events (`post.published`, `post.failed`, `post.approval_requested`, `post.approved`, `channel.token_expiring`, `channel.disconnected`), optionally scoped to specific channels.
  - Signed with **HMAC-SHA256** (`X-Postiz-Signature: sha256=...`, `X-Postiz-Timestamp`), SSRF-validated via `SafeHttpClient`, automatic exponential backoff retries, test-send button, and searchable `webhook_deliveries` log (status, response snippet, latency, replay).
- **UTM Presets & Built-in Short Links (`short_links`)**:
  - Workspace & per-channel automatic UTM parameter presets (`utm_source`, `utm_medium`, `utm_campaign`, `utm_content`).
  - Native `/s/:code` HTTP 302 redirector with CSPRNG short codes, click counter, and optional workspace preference (`ASK` / `YES` / `NO`) — zero external Dub/Short.io dependency required.
- **Plugs & Meta Comment-to-DM Automations (`plugs`, `automations`)**:
  - Engagement plugs (auto-repost / auto-plug on threshold) and Meta Instagram/Facebook webhook comment-to-DM rules with `STOP` opt-out handling and rate-limited queue execution.

### 4.7 Historical Analytics Dashboard (`P1`)
- **Persisted Daily Snapshots (`analytics_snapshots`)**: Background sync fetches channel & post metrics from analytics-capable providers and persists daily rows so historical trends survive platform API lookback expiration (e.g., Instagram 30-day follower window, Pinterest 90-day window).
- **Views**:
  - Unified **Cross-Channel Overview** + per-channel drilldown (7d / 30d / 90d / custom date range).
  - KPI cards with period-over-period % delta, multi-series trend charts, dimension breakdowns, top posts table, and **Best-Time-to-Post heatmap**.
  - Branded **CSV / PDF report export** for client reporting.
  - Graceful inline error states (React Error Boundaries + typed API responses — never crashes on single-provider 500s) and honest capability badges explaining platforms without API analytics.

### 4.8 AI Generator & Copilot (`P1`)
- **Provider-Agnostic BYOK**: Configure OpenAI, Anthropic, Google Gemini, OpenRouter, or self-hosted Ollama API keys encrypted in DB (`provider_configs`).
- **Inline Composer AI**: Generate hooks/captions, rewrite for platform tone/length, shorten to X/Bluesky limits, suggest hashtags, generate alt text, and create multi-post threads.
- **AI Copilot Workspace (`/agents`)**: Lightweight conversational assistant persisted in `ai_conversations` / `ai_messages` with safe tool calling (draft posts, find best slots, summarize analytics, rewrite RSS items) respecting the signed-in user's RBAC and client ACLs.

### 4.9 Observability, Admin Inspector, Public REST API & AGPL-3.0 Compliance (`P0` + `P1`)
- **Admin Job & Error Inspector (`/admin`)**:
  - Searchable UI for `job_queue` (pending/running/dead-lettered jobs with manual Retry/Cancel), `post_execution_attempts`, `webhook_deliveries`, `audit_logs`, connected channel health, and global `announcements`.
  - Structured JSON logging (`tracing`) + Prometheus `GET /metrics` endpoint (native).
- **Public REST API v1 (`/public/v1/*`) & OpenAPI 3.1**:
  - Authenticated via hashed workspace API keys (`Authorization: Bearer pm_live_...`), supporting `Idempotency-Key` header on `POST /public/v1/posts`.
  - Parity endpoints for channels, posts, find-slot, media upload, analytics, and notifications, plus auto-generated OpenAPI 3.1 spec (`utoipa`).
- **AGPL-3.0 Section 13 Compliance**:
  - Repository ships complete `LICENSE` (AGPL-3.0-only) and `NOTICE` files (attributing original Postiz inspiration/research cleanly).
  - Every authenticated and public UI shell (including `/review/:token` and `/auth`) renders a prominent footer/About link to the exact Corresponding Source repository URL (`APP_SOURCE_URL`), and `GET /api/meta` returns `{ name, version, license: "AGPL-3.0-only", source_url }`.

### 4.10 Design System & Mobile-First PWA (`P0` + `P1`)
- **Visual Parity with Postiz**: Dark mode default (`#0e0e0e` canvas, `#1a1919` surface, `#252525` border, `#612bd3` primary purple, `#d82d7e` AI magenta) + calibrated Light mode (`#f0f2f4` canvas, `#ffffff` surface), **Plus Jakarta Sans** typography, 80px desktop icon rail + 80px top header bar.
- **Mobile-First Responsive PWA**: Installable Web App Manifest, bottom navigation bar on mobile (`<= 1024px`), calendar automatically switching to touch-friendly Agenda/Day view (zero iOS date overlap), and Route/Widget React Error Boundaries everywhere.

---

## 5. QA Acceptance Criteria

Every release candidate for `postiz-my` v1.0 MUST pass all criteria below before shipping.

### AC-01: Deployment, Footprint & Boot Safety
- [ ] Native Docker image size is **< 50 MB** and idle RSS memory with 0 active jobs is **< 50 MB**.
- [ ] Cold boot succeeds with only `DATABASE_URL`, `APP_URL`, and a valid 32-byte `MASTER_KEY`; migrations apply cleanly once and are idempotent on restart.
- [ ] Starting in production mode with missing, `< 32`-byte, or placeholder `MASTER_KEY` exits non-zero with a clear diagnostic message.
- [ ] `GET /healthz` returns `200 OK` and `GET /readyz` verifies DB readiness and returns `200 OK` (or `503` if DB unreachable).
- [ ] Cloudflare Workers build (`wasm32-unknown-unknown`) compiles cleanly via `wrangler` with zero Node/native crate failures and runs `migrations/0001_initial.sql` on local D1 without error.

### AC-02: Security & Vulnerability Prevention
- [ ] **No Path Traversal**: Requesting `/api/media/../../etc/passwd`, URL-encoded variants, or symlinked filenames returns `400`/`404` and never reads outside the media root.
- [ ] **Mandatory Encryption at Rest**: Inspecting raw SQLite/D1 rows in `integrations` and `provider_configs` confirms zero plaintext OAuth tokens or client secrets exist; API responses (`GET /api/integrations`, `GET /api/providers`, etc.) never contain token/secret fields.
- [ ] **SSRF Protection**: Creating a webhook, RSS feed, Mastodon custom instance, WordPress site, or upload-from-URL pointing to `127.0.0.1`, `localhost`, `169.254.169.254`, `10.0.0.1`, `[::1]`, or a domain resolving to a private IP is blocked with a structured `400` error.
- [ ] **XSS & CSP**: Submitting `<script>alert(1)</script><img src=x onerror=alert(1)>` in post content, channel names, review comments, and org names renders escaped/sanitized across the app and `/review/:token`; ESLint check confirms zero `dangerouslySetInnerHTML` usages; HTTP responses include `Content-Security-Policy` and `X-Content-Type-Options: nosniff`.
- [ ] **Token Domain Separation & Tenant Isolation**: A session token cannot be accepted as a review token or invite token; a user in Org A receives `403`/`404` on every Org B post, channel, media, webhook, and analytics endpoint.

### AC-03: 6-Role RBAC, Client ACLs & Approval Workflow
- [ ] Each of the 6 roles (`OWNER`, `ADMIN`, `EDITOR`, `APPROVER`, `CONTRIBUTOR`, `VIEWER`) is verified by automated integration tests for both allowed and denied actions.
- [ ] Privilege escalation is blocked: `ADMIN` cannot promote a user to `OWNER` or demote `OWNER`; `EDITOR`/`CONTRIBUTOR` cannot invite users or rotate API keys.
- [ ] A user scoped via `customer_ids_json = ["cust_A"]` cannot view, edit, or publish posts/channels belonging to `cust_B`.
- [ ] A `CONTRIBUTOR` creating a post can only save `DRAFT` or submit `PENDING_APPROVAL`; even when `publish_at` is in the past, the scheduler NEVER publishes a `PENDING_APPROVAL` or `CHANGES_REQUESTED` post until an `APPROVER`/`ADMIN`/`OWNER` (or authorized `/review/:token` reviewer) transitions it to `SCHEDULED`.
- [ ] External `/review/:token` link works in an incognito browser (no auth cookie) to preview posts, post anchored comments, and Approve/Request Changes; expired or revoked tokens return `410`/`404`.

### AC-04: Two-Phase Idempotent Scheduler & IANA Timezones
- [ ] Publishing a post writes `idempotency_key`, `external_post_id`, `release_url`, `state = 'PUBLISHED'`, and a `post_execution_attempts` row atomically.
- [ ] Injecting a simulated downstream webhook/email/notification failure after provider ACK does **not** re-invoke `SocialProvider::post()` (verified via mock provider call count == `1`).
- [ ] Injecting a simulated worker crash mid-lease allows another worker to reclaim the expired lease; for async pending platforms (`Pending -> check_post_status -> finalize_post`), polling resumes cleanly without duplicate posts.
- [ ] Scheduling a recurring post at `09:00` in `America/New_York` across both Spring-Forward and Fall-Back DST transitions computes exact `09:00` local wall-clock UTC instants regardless of server `TZ`.
- [ ] Simulated transient `503`/`429` errors retry with backoff/respect `Retry-After`; simulated `400` validation errors fail fast with `remediation_hint` visible in the calendar error drawer and one-click Retry.

### AC-05: Social Providers, OAuth Resilience & Honest Capabilities
- [ ] Provider Setup Wizard saves encrypted credentials, displays exact copyable callback URL, and "Test Credentials" returns structured pass/fail feedback.
- [ ] Reconnecting an OAuth channel when the provider omits `refresh_token` preserves the previously stored encrypted `refresh_token_enc`.
- [ ] Concurrent refresh requests for an X channel are serialized so single-use rotating refresh tokens are never invalidated by a race.
- [ ] All 13 P0 and 9 P1 providers pass contract tests against mock HTTP servers covering `validate_post`, `classify_error`, auth URL/token exchange, publish (`Completed` and `Pending`/`check_post_status`/`finalize_post` where applicable), and honest `Capabilities` flags (e.g., Telegram rejects >1,024-char media captions; Bluesky counts graphemes not bytes; Medium displays `deprecated` warning; Hashnode displays Pro warning; Dribbble sets `supports_token_refresh = false`).

### AC-06: Calendar, Composer, Bulk CSV, Evergreen, Templates & First Comments
- [ ] Calendar API with 500 seeded posts in a 30-day window responds in **< 150 ms p95** and renders without frame drops on desktop and mobile (`375px` viewport with zero overlapping dates).
- [ ] Composer enforces live platform limits, supports Global + per-channel edits, inserts `/snippet` templates with `{{vars}}` expansion, and schedules delayed first comments (`delay_seconds` > 0) executed sequentially after parent publish.
- [ ] CSV bulk importer catches malformed rows during dry-run preview without inserting partial garbage, imports valid batches accurately, and Calendar CSV/JSON export round-trips cleanly.
- [ ] Evergreen queue assigns queued items into configured weekly slots, respects pause/shuffle, and RFC-5545 RRULE recurring posts stop after `max_occurrences` or `recurrence_end_at`.

### AC-07: Media Library, RSS, Webhooks, Short Links, Analytics, AI & AGPL
- [ ] Media Library supports folder creation/move, tag filtering, newest-first sort, auto-selection on upload, multi-select bulk delete, and SHA-256 deduplication (uploading identical file twice stores 1 object).
- [ ] RSS autopost deduplicates by GUID, respects include/exclude keyword filters and `max_per_day`, and honors `target_state = 'PENDING_APPROVAL'`.
- [ ] Outbound webhook delivers valid `X-Postiz-Signature` HMAC-SHA256 verified by a test receiver, logs status/latency in `webhook_deliveries`, and supports manual replay.
- [ ] Auto-UTM appends configured query params without breaking existing query strings/fragments; `GET /s/:code` returns `302` and increments click count.
- [ ] Analytics dashboard renders persisted daily snapshots, survives a single-provider API failure via inline error state (no blank crash), and exports CSV.
- [ ] AI composer & Copilot operate with configured BYOK provider and respect user's RBAC/client ACLs.
- [ ] AGPL-3.0 Section 13 source link is visible in the UI footer/About screen and `GET /api/meta` returns `license: "AGPL-3.0-only"` + `source_url`.
