# Postiz (`gitroomhq/postiz-app`) — User Feedback, Pain Points & Improvement Research

> **Research Scope:** GitHub issues, discussions, and security advisories (`gitroomhq/postiz-app`), Reddit (`r/selfhosted`, `r/SaaS`), Hacker News, Product Hunt, G2, AlternativeTo, comparative reviews, and direct codebase verification against the local snapshot (`postiz-app-main`, `v1.47.0`).  
> **Goal:** Inform architectural and product requirements for **`postiz-my`** (AGPL-3.0 Rust + React alternative).

---

## 1. Executive Summary: Top 15 Verified Pain Points (Ranked by Frequency × Severity)

| Rank | Pain Point | Category | Frequency | Severity | Verification |
|---:|---|---|---|---|---|
| **1** | **Bloated 9-container stack (Temporal + Elasticsearch 7.17 + 2nd Postgres + Redis + Spotlight) & ~4.4 GB Docker image** | Self-Hosting | Very High | Critical | GitHub + Reddit + Local Repo (`docker-compose.yaml`, `Dockerfile.dev`) |
| **2** | **Critical Security Advisories (path traversal arbitrary file read, forged signed tokens, `Math.random()` token recovery, SSRF, stored XSS)** | Security | High | Critical | GitHub Security Advisories (`GHSA-5m7p-wphr-xjp7`, `GHSA-fw23-6gv6-pr5p`, `GHSA-629m-99qx-356r`, `GHSA-89v5-38xr-9m4j`, `GHSA-hhxq-3wg7-4rj8`) |
| **3** | **Scheduled posts silently stuck in `QUEUE` or missed (Temporal startup race, worker crash/no-retry, silent `null` completion)** | Scheduling | Very High | Critical | GitHub (`#1259`, `#2035`) + Local Repo (`docker-compose.yaml`, `temporal.module.ts`) |
| **4** | **OAuth token expiry, refresh-token loss on reconnect & "Invalid state" reverse-proxy loops** | Integrations | Very High | High | GitHub (`#2233`, `#1595`, `#1351`, `#1091`, `#1395`, `#127`, `#2486`) + Reddit |
| **5** | **Duplicate publishing & infinite retry storms (non-idempotent retries & workflow errors)** | Scheduling | High | Critical | GitHub (`#1321`, `#2557`, `#2558`) |
| **6** | **Timezone & DST calculation bugs (`TZ='UTC'` shift, legacy integer `timezone` offset)** | Scheduling | High | High | GitHub (`#1954`, `#1145`, `#1559`) + Local Repo (`apps/backend/src/main.ts#L10`, `schema.prisma#L96`) |
| **7** | **High idle RAM/CPU consumption (36+ unconditional Temporal long-polling workers + JVM Elasticsearch + 4 GB build OOM)** | Self-Hosting / Perf | High | High | GitHub + Reddit + Local Repo (`temporal.module.ts#L41-L96`, `Dockerfile.dev#L26`) |
| **8** | **Plaintext OAuth tokens stored in DB by default & 150+ fragile env vars / developer-app setup friction** | Security / Ops | High | High | Reddit + Local Repo (`.env.example#L60-L65`, `encryption.service.ts#L31-L59`) |
| **9** | **Opaque error messages & silent publishing failures (no structured error codes, retry trace, or UI remediation)** | Observability | High | High | GitHub (`#1126`, `#1144`, `#2011`, `#2486`, `#815`) + Local Repo (`schema.prisma#L503,L827-L842`) |
| **10** | **No built-in approval workflow or granular RBAC (only 3 coarse roles; no client/channel scoping or `PENDING_APPROVAL` state)** | Collaboration | High | High | GitHub (`#1758`, `#1481`, `#1255`, `#866`, `#608`) + Local Repo (`schema.prisma#L1874-L1907`) |
| **11** | **Calendar UI severe slowdown with 50+ posts (30s+ load) & broken mobile/iOS responsiveness** | Performance / UI | High | High | GitHub (`#1777`, `#1008`, `#1180`) + Reviews |
| **12** | **No Unified Social Inbox (comments/DMs/mentions) & weak engagement tooling** | Missing Features | High | Medium-High | GitHub (`#1944`, `#235`, `#964`) + G2 / Comparative Reviews |
| **13** | **Local storage media uploads blocked by self-hosted SSRF guards & video upload failures/limits** | Integrations / Media | Medium-High | High | GitHub (`#2011`, `#1198`) + Local Repo (`.env.example#L214-L219`) |
| **14** | **Missing bulk CSV import/export, evergreen queue slots, flexible recurring schedules & caption/hashtag templates** | Missing Features | High | Medium-High | GitHub (`#718`, `#1780`, `#1399`, `#536`) + Local Repo (`schema.prisma#L502`) |
| **15** | **Flat Media Library (no folders/tags/bulk delete, alphabetical sort hides new uploads) & elementary Analytics (crashes on API errors)** | Media / Analytics | Medium-High | Medium | GitHub (`#1198`, `#933`, `#815`) + Local Repo (`schema.prisma#L227-L252`) |

---

## 2. Categorized Pain-Point Analysis

### 2.1 Self-Hosting & Deployment Complexity (Temporal, Redis, Docker, Env Vars)

| Issue | Evidence / URLs | Verified? | Severity | Improvement for `postiz-my` |
|---|---|---|---|---|
| **9-container Docker Compose stack (Temporal + EOL Elasticsearch 7.17 + 2nd Postgres + Redis + Spotlight)** | Reddit `r/selfhosted` ("overkill" vs lightweight schedulers); Local repo `postiz-app-main/docker-compose.yaml` (lines 1–263: `postiz`, `postiz-postgres`, `postiz-redis`, `spotlight`, `temporal-elasticsearch:7.17.27`, `temporal-postgresql:16`, `temporal:1.28.1`, `temporal-admin-tools`, `temporal-ui`) | **Yes** (Reddit + Local Repo `v1.47.0`) | **Critical** | Ship a **single Rust binary + PostgreSQL (or SQLite for solo self-hosters)** with an embedded transactional job queue (`SELECT ... FOR UPDATE SKIP LOCKED` + `LISTEN/NOTIFY`). Zero Temporal, zero Elasticsearch, zero mandatory Redis. |
| **Massive ~4.4 GB single-stage Docker image & 4 GB build OOM** | Reddit `r/selfhosted` (4.4 GB footprint vs n8n); Local repo `Dockerfile.dev` (single-stage Node 22 + `g++`, `make`, `python3-pip`, `nginx`, `pm2`, `pnpm`, `NODE_OPTIONS="--max-old-space-size=4096"`); `package.json` (~300 lines of deps incl. Solana/LangChain/Mastra/Temporal) | **Yes** (Reddit + Local Repo `v1.47.0`) | **High** | Multi-stage Docker build: compile React static assets embedded into Rust binary (or `distroless`/`scratch` runtime) yielding a **< 50 MB Docker image** and **< 50 MB idle RAM**. |
| **Temporal startup race condition & silent worker failure on cold boot / Coolify** | GitHub issues (`#2035` orchestrator never retries failed initial Temporal connection; Docker/Coolify 502s & blank pages); Local repo `docker-compose.yaml#L133-L138` (`postiz` only `depends_on` Postgres & Redis — **no `temporal` healthcheck or dependency**) | **Yes** (GitHub + Local Repo `v1.47.0`) | **Critical** | Eliminate Temporal entirely. On boot, Rust server verifies DB connectivity with exponential backoff, exposes `/healthz` + `/readyz` endpoints, and starts in-process Tokio scheduler workers only after migrations succeed. |
| **Temporal search-attribute crash on fresh installs (`cannot have more than 3 search attribute of type Text`)** | GitHub issues (fresh `temporalio/auto-setup` crash requiring manual CLI attribute deletion) | **Yes** (GitHub) | **High** | Eliminated by removing Temporal and storing searchable job metadata directly in indexed PostgreSQL/SQLite columns. |
| **36+ unconditional Temporal long-polling workers wasting idle CPU/RAM** | GitHub issues (high idle CPU/RAM); Local repo `libraries/nestjs-libraries/src/temporal/temporal.module.ts#L41-L96` spawns `autoStart: true` worker per provider in `socialIntegrationList` (36 providers in `integration.manager.ts`) + email queues even with 0 channels connected | **Yes** (GitHub + Local Repo `v1.47.0`) | **High** | Use a single event-driven Tokio worker pool (`LISTEN/NOTIFY` or adaptive polling) with per-provider concurrency semaphores instantiated lazily only when jobs exist. |
| **150+ environment variables & fragile URL/cookie/reverse-proxy config (`MAIN_URL` vs `FRONTEND_URL` vs `NEXT_PUBLIC_BACKEND_URL`)** | Reddit `r/selfhosted` (Traefik/Nginx redirect loops, cookie issues); Postiz docs (`Invalid state` on split domains); Local repo `.env.example` (305 lines, 150+ vars) | **Yes** (Reddit + Docs + Local Repo `v1.47.0`) | **High** | Reduce required env vars to **3** (`DATABASE_URL`, `APP_URL`, `MASTER_KEY`). Serve React SPA and Rust API from the **same origin** by default (zero split-domain cookie issues). Support configuring OAuth provider keys securely in the Admin UI (encrypted in DB) instead of editing `.env` and restarting containers. |
| **Production schema pushed via `prisma db push` on every container start** | Local repo `package.json#L18,L34` (`pm2-run` executes `pnpm run prisma-db-push` on startup) | **Yes** (Local Repo `v1.47.0`) | **Medium** | Use strict, versioned, forward-only SQL migrations (`sqlx::migrate!`) with automatic pre-migration safety checks and clear rollback documentation. |

---

### 2.2 Scheduling Reliability (Missed/Duplicate Posts, Timezones, Retries, Stuck States)

| Issue | Evidence / URLs | Verified? | Severity | Improvement for `postiz-my` |
|---|---|---|---|---|
| **Scheduled posts silently stuck in `QUEUE` or missed (especially video/media posts)** | [Issue #1259](https://github.com/gitroomhq/postiz-app/issues/1259) (Temporal workers terminated prematurely; manual "Post Now" works while scheduled fails); [Issue #2035](https://github.com/gitroomhq/postiz-app/issues/2035) (orchestrator never retries failed initial connection) | **Yes** (GitHub) | **Critical** | Transactional PostgreSQL job queue with lease heartbeats + visibility timeout (`locked_until`). If a worker crashes mid-publish, another worker safely reclaims expired leases; stale jobs surface immediately in an Ops/Health banner. |
| **Infinite duplicate posting loops / double-publishing on retry** | [Issue #1321](https://github.com/gitroomhq/postiz-app/issues/1321) (unhandled `streakWorkflow` error triggered infinite social posting spam loop); [Issue #2557](https://github.com/gitroomhq/postiz-app/issues/2557) & [Issue #2558](https://github.com/gitroomhq/postiz-app/issues/2558) (non-idempotent fetch retries causing duplicate publishes) | **Yes** (GitHub) | **Critical** | Strict **two-phase idempotency**: (1) decouple side-effects (streaks, notifications, webhooks) into independent post-publish events so downstream errors NEVER retry publishing; (2) persist `idempotency_key` + `external_post_id` immediately upon provider ACK; (3) never auto-retry ambiguous timeout errors without checking provider state or requiring explicit user retry. |
| **1-hour timezone shift on minimal Docker images (`process.env.TZ = 'UTC'`)** | [Issue #1954](https://github.com/gitroomhq/postiz-app/issues/1954) (musl/Alpine misresolves `TZ='UTC'`, shifting posts by 1h); Local repo `apps/backend/src/main.ts#L10` (`process.env.TZ = 'UTC';`) | **Yes** (GitHub + Local Repo `v1.47.0`) | **High** | Store all timestamps as UTC `TIMESTAMPTZ` using Rust `chrono` / `jiff` with compiled-in IANA tzdata (`chrono-tz`) — completely independent of host OS `/usr/share/zoneinfo` or `TZ` env var. |
| **DST transition breaks recurring schedules & legacy integer timezone offset** | [Issue #1145](https://github.com/gitroomhq/postiz-app/issues/1145) (recurring posts shift ±1h or skip during DST); [Issue #1559](https://github.com/gitroomhq/postiz-app/issues/1559) (user timezone stored as integer offset); Local repo `schema.prisma#L96-L97` (`timezone Int` + optional `timezoneName String?`) | **Yes** (GitHub + Local Repo `v1.47.0`) | **High** | Require canonical IANA timezone strings (e.g., `America/New_York`, `Asia/Kuala_Lumpur`) everywhere. Compute each recurring occurrence from wall-clock local time + IANA zone at schedule time so DST shifts never drift posting hours. |
| **12 versioned workflow files needed for Temporal replay determinism** | Local repo `apps/orchestrator/src/workflows/post-workflows/post.workflow.v1.0.1.ts` .. `v1.1.2.ts` | **Yes** (Local Repo `v1.47.0`) | **Medium** | Stateless state-machine job runner in Rust (`DRAFT → PENDING_APPROVAL → SCHEDULED → PUBLISHING → PUBLISHED | FAILED | PARTIAL`) — zero replay determinism constraints, clean upgrades. |
| **Non-retryable classification bugs (e.g., Instagram container `error_subcode 2207032`)** | [Issue #2557](https://github.com/gitroomhq/postiz-app/issues/2557) (transient Instagram container creation error treated as non-retryable, failing first attempt) | **Yes** (GitHub) | **Medium-High** | Typed per-platform error classifier in Rust (`ProviderError::TransientRateLimit`, `ProviderError::TransientUpstream`, `ProviderError::TokenExpired`, `ProviderError::ValidationFailed`) with exponential backoff + jitter for transient subcodes and immediate fail-fast for validation errors. |

---

### 2.3 Platform Integration Bugs (OAuth, Token Expiry, Media Uploads, Reconnect Loops)

| Issue | Evidence / URLs | Verified? | Severity | Improvement for `postiz-my` |
|---|---|---|---|---|
| **YouTube & GMB refresh token loss / silent 1-hour expiry loop** | [Issue #2233](https://github.com/gitroomhq/postiz-app/issues/2233), [Issue #1595](https://github.com/gitroomhq/postiz-app/issues/1595), [Issue #1351](https://github.com/gitroomhq/postiz-app/issues/1351) (reconnecting YouTube drops `refreshToken` & `tokenExpiration`, breaking channel after ~1h); [Issue #1091](https://github.com/gitroomhq/postiz-app/issues/1091) (GMB requires daily manual reconnect) | **Yes** (GitHub) | **Critical** | Never overwrite an existing `refresh_token` with `NULL`/empty when a provider omits it on re-auth (`COALESCE($new, existing)`). Run a proactive background token-refresh worker (e.g., refresh when `< 25%` TTL remains) with automatic user alerts (email/webhook/UI badge) *before* expiry. |
| **Spontaneous Meta (Instagram/Facebook) disconnections & silent failures** | Reddit `r/selfhosted` (IG/FB channels spontaneously disconnecting); [Issue #1126](https://github.com/gitroomhq/postiz-app/issues/1126), [Issue #1144](https://github.com/gitroomhq/postiz-app/issues/1144) (Meta page publishing fails silently) | **Yes** (GitHub + Reddit) | **High** | Implement a daily channel health-check probe + explicit Meta token introspection (`debug_token`), surfacing exact permission/expiry status on a Channel Health dashboard with one-click reconnect. |
| **OAuth "Invalid state" & 504 timeouts behind reverse proxies** | [Issue #1395](https://github.com/gitroomhq/postiz-app/issues/1395), [Issue #127](https://github.com/gitroomhq/postiz-app/issues/127); Postiz troubleshooting docs | **Yes** (GitHub + Docs) | **High** | Store short-lived OAuth PKCE + CSRF state server-side in PostgreSQL/memory (bound to session ID, SameSite=Lax cookie on single origin), eliminating cross-domain cookie drops and tab-switch failures. |
| **Masked OAuth errors ("Not enough scopes" shown for `invalid_client`)** | [Issue #2486](https://github.com/gitroomhq/postiz-app/issues/2486) (token exchange error body dropped; generic "Not enough scopes" shown with suppressed logs) | **Yes** (GitHub) | **Medium-High** | Parse and preserve raw OAuth `error` + `error_description` (redacting secrets) and display actionable setup guidance (e.g., "Client secret mismatch" vs "Missing scope `publish_video`"). |
| **Scheduled video / YouTube Shorts upload failures & opaque confirmation** | [Issue #2011](https://github.com/gitroomhq/postiz-app/issues/2011) (resumable upload failures returning generic *"couldn't confirm it was published"* without release ID) | **Yes** (GitHub) | **High** | Stream chunked resumable uploads directly from disk/S3 in Rust (`reqwest` streaming, constant memory) with checkpointed byte offsets and per-step progress telemetry (`init → upload_chunk → poll_processing → published`). |
| **Platform-specific integration bugs (TikTok `client_key`/scopes, LinkedIn mentions, Threads >3 URLs, X connect crash, Telegram 1024-char caption)** | [Issue #1161](https://github.com/gitroomhq/postiz-app/issues/1161) (TikTok scopes/client_key), [Issue #2560](https://github.com/gitroomhq/postiz-app/issues/2560) (LinkedIn reserved chars in mentions), [Issue #1203](https://github.com/gitroomhq/postiz-app/issues/1203) (Threads `bad_body` >3 URLs), [Issue #1178](https://github.com/gitroomhq/postiz-app/issues/1178) (X connect glitch), Telegram caption limit issues | **Yes** (GitHub) | **Medium-High** | Implement **pre-flight client + server validators** per platform (exact char limits with/without media, URL count limits, aspect ratio & codec/bitrate/duration checks, proper escaping for LinkedIn Little Text) *before* scheduling, plus contract tests against mock provider servers. |
| **Developer App setup friction for self-hosters** | Reddit `r/selfhosted` ("filling in the blanks" in docs; tedious Meta/TikTok/X/LinkedIn app creation) | **Yes** (Reddit) | **High** | Add an interactive **in-app Provider Setup Wizard** with auto-generated copyable Callback URLs, exact required scopes checklist, and a **"Test Credentials"** button that validates client ID/secret before saving. |

---

### 2.4 Security Issues (CVEs, Auth, SSRF, Uploads, Secrets)

| Issue | Evidence / URLs | Verified? | Severity | Improvement for `postiz-my` |
|---|---|---|---|---|
| **Unauthenticated Path Traversal / Arbitrary File Read via `/uploads` (instance takeover)** | [GHSA-5m7p-wphr-xjp7](https://github.com/gitroomhq/postiz-app/security/advisories/GHSA-5m7p-wphr-xjp7) / `CVE-2026-19264` (Critical); [GHSA-q6r4-5ph8-gr45](https://github.com/gitroomhq/postiz-app/security/advisories/GHSA-q6r4-5ph8-gr45) (post media path traversal); [GHSA-jwv2-hpxf-9gwr](https://github.com/gitroomhq/postiz-app/security/advisories/GHSA-jwv2-hpxf-9gwr) (arbitrary file read via unrestricted provider methods) | **Yes** (GitHub Security Advisories) | **Critical** | Never construct filesystem paths from user input. Store media by opaque UUIDv7 keys in DB; canonicalize root path with `cap-std` / strict allowlist regex `^[0-9a-f-]+\.[a-z0-9]+$`; never expose dynamic method-name dispatch over HTTP. |
| **Forged signed tokens leading to cross-org account takeover** | [GHSA-fw23-6gv6-pr5p](https://github.com/gitroomhq/postiz-app/security/advisories/GHSA-fw23-6gv6-pr5p) (Critical: any registered user can take over other users & orgs) | **Yes** (GitHub Security Advisory) | **Critical** | Strict domain-separated token signing (distinct purpose claims/keys for session, OAuth state, share links, invites); enforce org-membership authorization middleware on every tenant-scoped SQL query. |
| **Predictable `Math.random()` used for OAuth tokens, auth codes, client secrets & API keys** | [GHSA-629m-99qx-356r](https://github.com/gitroomhq/postiz-app/security/advisories/GHSA-629m-99qx-356r) (High: unauthenticated recovery of PRNG state) | **Yes** (GitHub Security Advisory) | **Critical** | Use OS CSPRNG exclusively (`rand::rngs::OsRng` / `getrandom`) for all tokens, API keys, state nonces, and secrets; store hashed API keys (Argon2id/SHA-256) in DB, never plaintext. |
| **Webhook & Media URL SSRF (accessing internal services / cloud IMDS)** | [GHSA-89v5-38xr-9m4j](https://github.com/gitroomhq/postiz-app/security/advisories/GHSA-89v5-38xr-9m4j) / `CVE-2026-34590` (Webhook SSRF); `GHSA-vj2p-7pgw-g2wf` (Next.js SSRF); Local repo `webhooks.dto.ts` (patched) vs `.env.example#L214-L219` (self-hosted local media collisions) | **Yes** (GHSA + Local Repo `v1.47.0`) | **High** | Build a centralized Rust outbound HTTP client (`SafeHttpClient`) that resolves DNS once, rejects RFC1918/loopback/link-local/CGNAT/IPv6-ULA/metadata IPs at socket-connect time (preventing DNS rebinding), and disables unsafe redirects. For local media uploads, read files directly from internal storage driver rather than HTTP-fetching `FRONTEND_URL`! |
| **Stored XSS in Public Post Preview & Notification Channel Names** | [GHSA-hhxq-3wg7-4rj8](https://github.com/gitroomhq/postiz-app/security/advisories/GHSA-hhxq-3wg7-4rj8) (High: stored XSS via `dangerouslySetInnerHTML`); `GHSA-95x5-2rrg-fpwj` / `GHSA-mj92-v3r8-qgcq` | **Yes** (GitHub Security Advisories) | **High** | Ban `dangerouslySetInnerHTML` across the React frontend (enforced via ESLint rule); sanitize any rich-text HTML with `ammonia` (server) + `DOMPurify` (client); ship strict `Content-Security-Policy` headers by default. |
| **Channel OAuth tokens stored in plaintext in PostgreSQL by default** | Local repo `.env.example#L60-L65` (*"If it is commented out, the tokens are stored plain like before"*); `encryption.service.ts#L31-L59` (`EmptyProvider` default) | **Yes** (Local Repo `v1.47.0`) | **High** | **Encrypt OAuth tokens at rest by default (mandatory, zero-opt-out)** using AES-256-GCM / XChaCha20-Poly1305 with a required `MASTER_KEY` (and key-ID rotation support). |
| **Channel tokens & org API keys leaked in API responses** | [GHSA-jhfm-m4vp-jcpc](https://github.com/gitroomhq/postiz-app/security/advisories/GHSA-jhfm-m4vp-jcpc) (Moderate) | **Yes** (GitHub Security Advisory) | **High** | Separate DB entity structs from API response DTOs in Rust (`#[serde(skip_serializing)]` / dedicated response types that structurally cannot serialize `access_token`, `refresh_token`, or `api_key_hash`). |
| **Default weak secrets & unauthenticated billing/permission bypasses** | [GHSA-4hw5-43cf-g9wp](https://github.com/gitroomhq/postiz-app/security/advisories/GHSA-4hw5-43cf-g9wp), [GHSA-4hgh-5rhf-4qpm](https://github.com/gitroomhq/postiz-app/security/advisories/GHSA-4hgh-5rhf-4qpm), [GHSA-j7rp-5mgj-qgg9](https://github.com/gitroomhq/postiz-app/security/advisories/GHSA-j7rp-5mgj-qgg9); Local repo `docker-compose.yaml#L11` (`JWT_SECRET: 'random string...'`) | **Yes** (GHSA + Local Repo `v1.47.0`) | **High** | Refuse to start in production mode if `MASTER_KEY` / `JWT_SECRET` is missing, weak (`< 32` bytes), or matches a known placeholder; verify webhook HMAC signatures with constant-time comparison (`subtle::ConstantTimeEq`). |

---

### 2.5 Performance & UI/UX Problems (Speed, Mobile, Editor, Calendar)

| Issue | Evidence / URLs | Verified? | Severity | Improvement for `postiz-my` |
|---|---|---|---|---|
| **Calendar UI severe lag with 50+ scheduled posts (30s+ load time)** | [Issue #1777](https://github.com/gitroomhq/postiz-app/issues/1777) (Calendar takes 30s+ with 50+ posts; lacks pagination/virtualization/lightweight payload) | **Yes** (GitHub) | **High** | Serve a lightweight Calendar projection API (`id`, `title_snippet`, `state`, `publish_at`, `channel_id`, `thumb_url` — no full HTML/JSON blobs), bounded strictly to visible date range, with React virtualization (`@tanstack/react-virtual`) and sub-50 ms Rust query times. |
| **Broken mobile responsiveness & iOS calendar overlapping** | [Issue #1008](https://github.com/gitroomhq/postiz-app/issues/1008) (Responsive layout / mobile support); [Issue #1180](https://github.com/gitroomhq/postiz-app/issues/1180) (iOS calendar text/dates overlapping); Reviews noting lack of mobile usability | **Yes** (GitHub + Reviews) | **High** | Build a **mobile-first responsive PWA** from day one: adaptive calendar switching automatically from desktop week/month grid to a clean mobile Agenda/Day list view, bottom navigation bar, touch-friendly composer, and installable PWA manifest. |
| **Media preview pane sync & editor friction** | GitHub issues (newly uploaded media not auto-selected/previewed properly; platform-specific preview discrepancies) | **Yes** (GitHub) | **Medium** | Real-time side-by-side platform-accurate previews (X, LinkedIn, Instagram Feed/Reels, TikTok, YouTube Shorts, Bluesky, Threads) with live character/media validation badges and instant optimistic media attachment. |
| **Frontend client crash on backend 500 errors (`TypeError: c.map is not a function`)** | [Issue #815](https://github.com/gitroomhq/postiz-app/issues/815) (Analytics 500 crashes entire React page instead of displaying error state) | **Yes** (GitHub) | **Medium** | Strict typed API responses (shared OpenAPI/TypeScript types generated from Rust `utoipa` schemas), React Error Boundaries around every route/widget, and graceful inline error banners with Retry actions. |

---

### 2.6 Error Messages & Observability

| Issue | Evidence / URLs | Verified? | Severity | Improvement for `postiz-my` |
|---|---|---|---|---|
| **Silent publishing failures with zero actionable UI error** | [Issue #1126](https://github.com/gitroomhq/postiz-app/issues/1126), [Issue #1144](https://github.com/gitroomhq/postiz-app/issues/1144), [Issue #2011](https://github.com/gitroomhq/postiz-app/issues/2011); Local repo `temporal.module.ts#L38` (`logLevel: 'error'`), `schema.prisma#L503` (unstructured `error String?`) | **Yes** (GitHub + Local Repo `v1.47.0`) | **High** | Record a structured **`post_execution_attempts`** table (`attempt_no`, `started_at`, `finished_at`, `http_status`, `error_code`, `provider_message`, `remediation_hint`, `request_id`). Surface a clickable **"Failed — View Diagnostics & Retry"** drawer directly on the calendar/post card. |
| **Suppressed OAuth & worker diagnostics requiring Docker CLI log diving** | [Issue #2486](https://github.com/gitroomhq/postiz-app/issues/2486); Community reports of needing `docker logs` / Temporal UI to debug failures | **Yes** (GitHub + Reddit) | **Medium-High** | Built-in **Admin Activity & Job Inspector UI** (searchable recent publishes, retries, webhook deliveries, token refreshes, and structured `tracing` JSON logs + Prometheus `/metrics` endpoint). |
| **Email notification failure cascades into unrelated UI 500s** | [Issue #815](https://github.com/gitroomhq/postiz-app/issues/815) (email notification error breaks Analytics API) | **Yes** (GitHub) | **Medium** | Fully decouple notification dispatch (email/webhook/Slack/Discord) onto an asynchronous background queue so notification delivery errors never fail synchronous API requests. |

---

### 2.7 Team / Permissions / Approval Workflows / Client Collaboration

| Issue | Evidence / URLs | Verified? | Severity | Improvement for `postiz-my` |
|---|---|---|---|---|
| **Only 3 coarse roles (`SUPERADMIN`, `ADMIN`, `USER`) — no per-channel or per-client RBAC** | [Issue #1758](https://github.com/gitroomhq/postiz-app/issues/1758), [Issue #1481](https://github.com/gitroomhq/postiz-app/issues/1481) (requesting channel/customer-group scoping to prevent cross-posting across clients); Local repo `schema.prisma#L1903-L1907` | **Yes** (GitHub + Local Repo `v1.47.0`) | **High** | Implement **granular RBAC**: Workspace Owner, Admin, Editor, Contributor (draft-only / requires approval), Approver, Viewer — plus **per-Client / per-Channel group ACLs** so agency contractors only see assigned client channels. |
| **No native post approval workflow (`PENDING_APPROVAL` / `CHANGES_REQUESTED`)** | [Issue #1758](https://github.com/gitroomhq/postiz-app/issues/1758), [Issue #1255](https://github.com/gitroomhq/postiz-app/issues/1255); Reviews noting missing approval workflows; Local repo `schema.prisma#L1874-L1879` (`State` only has `QUEUE, PUBLISHED, ERROR, DRAFT`) | **Yes** (GitHub + Reviews + Local Repo `v1.47.0`) | **High** | First-class approval state machine (`DRAFT → PENDING_APPROVAL → CHANGES_REQUESTED | SCHEDULED`). Posts in `PENDING_APPROVAL` are strictly blocked from publishing until approved, with full audit log of who approved/rejected and when. |
| **No frictionless external client review links (without requiring account creation)** | [Issue #1255](https://github.com/gitroomhq/postiz-app/issues/1255) (requesting `/share/{token}` approve/reject links with feedback for clients) | **Yes** (GitHub) | **High** | Generate cryptographically signed, expiring, revocable **Client Review Links** (single post or full weekly/monthly calendar view) allowing external clients to preview, leave anchored comments, and Approve / Request Changes with zero login required. |
| **Permission loopholes & multi-team friction** | [Issue #866](https://github.com/gitroomhq/postiz-app/issues/866) (User-level role able to invite an Admin); [Issue #608](https://github.com/gitroomhq/postiz-app/issues/608) (users across multiple client teams) | **Yes** (GitHub) | **High** | Enforce strict privilege-escalation guards (`actor.role > target.role` checked centrally in Rust authorization layer + integration tests) and first-class multi-workspace switching in the top bar. |

---

### 2.8 Analytics & Media Library Gaps

| Issue | Evidence / URLs | Verified? | Severity | Improvement for `postiz-my` |
|---|---|---|---|---|
| **Elementary analytics & missing cross-channel rollup / historical snapshots** | [Issue #1944](https://github.com/gitroomhq/postiz-app/issues/1944) (combined analytics request), TikTok/Reddit historical analytics requests; G2 / comparative reviews (*"basic reporting compared to Sprout Social"*) | **Yes** (GitHub + Reviews) | **Medium-High** | Store **daily historical metric snapshots** (impressions, reach, likes, comments, shares, clicks, follower growth) in PostgreSQL so trends persist even after platform API windows expire; provide unified cross-channel dashboard, best-time-to-post heatmap, and CSV/PDF client report export. |
| **Flat Media Library: no folders/tags, alphabetical sorting hides new uploads, no bulk delete** | [Issue #1198](https://github.com/gitroomhq/postiz-app/issues/1198) (new uploads not auto-selected, alphabetical sort hides them); [Issue #933](https://github.com/gitroomhq/postiz-app/issues/933) (no bulk delete); Local repo `schema.prisma#L227-L252` (flat `Media` table, no folders/tags) | **Yes** (GitHub + Local Repo `v1.47.0`) | **Medium** | Build an organized Media Library with **Folders, Tags, Full-text Search, newest-first default sort, auto-select on upload, multi-select bulk delete/move, aspect-ratio/duration metadata badges, and deduplication by SHA-256 hash**. |
| **Hardcoded media size constraints & self-hosted local-storage fetch failures** | GitHub issues (expanding video upload >1 GiB for YouTube; local storage blocked by SSRF guard); Local repo `.env.example#L22-L26` (media transcoding requires paid RunPod + Cloudflare R2) | **Yes** (GitHub + Local Repo `v1.47.0`) | **Medium-High** | Support pluggable storage backends (**Local FS**, **S3/R2/MinIO**) with configurable max file size, streamed multipart uploads, and optional local `ffmpeg` thumbnail/transcode worker (no mandatory RunPod/Cloudflare lock-in). |

---

### 2.9 Top Missing & Most-Requested Features

| Feature Request | Evidence / URLs | Verified? | Demand / Severity | Improvement for `postiz-my` |
|---|---|---|---|---|
| **CSV / Bulk Scheduling Import & Calendar Export (CSV/JSON)** | [Issue #718](https://github.com/gitroomhq/postiz-app/issues/718) (bulk CSV upload & dynamic variables); [Issue #1780](https://github.com/gitroomhq/postiz-app/issues/1780) (export scheduled posts to CSV/JSON) | **Yes** (GitHub) | **High** | Native **Bulk CSV/JSON Importer** with column-mapping wizard, dry-run validation preview (flagging bad dates, over-limit text, broken media URLs), and one-click Calendar CSV/JSON export. |
| **Flexible Recurring & Evergreen Content Queues (beyond 1-month integer days)** | [Issue #1399](https://github.com/gitroomhq/postiz-app/issues/1399) (custom recurring intervals >1 month, repeat limits, end dates); Local repo `schema.prisma#L502` (`intervalInDays Int?` only) | **Yes** (GitHub + Local Repo `v1.47.0`) | **High** | Support **Category-based Evergreen Queues** (e.g., "Blog Tips" auto-recycling into weekly time slots), **RFC-5545 RRULE / Cron schedules** (monthly, nth-weekday, end-date, max-occurrences), and queue pause/shuffle. |
| **Reusable Caption Templates, Snippets & Hashtag Groups** | [Issue #536](https://github.com/gitroomhq/postiz-app/issues/536) (*Fields, defaults, templates and recipes*, default hashtag/link-in-bio blocks) | **Yes** (GitHub) | **High** | First-class **Snippet / Hashtag Groups & Post Templates** with `{{variables}}` (e.g., `{{utm_campaign}}`, `{{link}}`), per-channel default footers, and quick `/snippet` autocomplete inside the composer. |
| **First-Comment / Follow-Up Thread Automation (with configurable delay)** | [Issue #2564](https://github.com/gitroomhq/postiz-app/issues/2564) (first comments & delay handling); [Issue #1944](https://github.com/gitroomhq/postiz-app/issues/1944) (filtering auto first-comment links) | **Yes** (GitHub) | **High** | Native **Auto First Comment** field on every supported platform (LinkedIn, Instagram, Facebook, YouTube, X, Threads, Bluesky) with configurable delay (0s to 24h) to keep external links out of main captions without hurting reach. |
| **Reliable RSS / Atom / Sitemap Auto-Posting (with filtering & templates)** | [Issue #1280](https://github.com/gitroomhq/postiz-app/issues/1280) (RSS autopost stalling in Temporal); Local repo `schema.prisma#L777-L796` (`AutoPost` lacks keyword filters, rate limits, or draft-for-approval mode) | **Yes** (GitHub + Local Repo `v1.47.0`) | **Medium-High** | Reliable Rust RSS/Atom poller with ETag/If-Modified-Since caching, deduplication by GUID, include/exclude keyword filters, customizable caption template (`{{title}} {{url}}`), max-posts-per-day cap, and option to land in **Draft / Pending Approval** instead of auto-publishing blindly. |
| **Unified Social Inbox (Comments, Mentions & DMs)** | [Issue #1944](https://github.com/gitroomhq/postiz-app/issues/1944), [Discussion #235](https://github.com/gitroomhq/postiz-app/discussions/235), [Issue #964](https://github.com/gitroomhq/postiz-app/issues/964); G2 / Postify comparisons | **Yes** (GitHub + Reviews) | **Medium-High** | Phased **Unified Inbox** syncing comments/mentions (and DMs where platform APIs permit), status filters (Open / Resolved / Assigned), saved replies, and optional webhook triggers for external LLM/n8n workflows. |
| **Auto UTM Tagging & Built-in Link Shortener** | Community agency feedback & `.env.example#L284-L297` (requires external Dub/Short.io/Kutt setup) | **Yes** (Local Repo + Community) | **Medium** | Automatic per-channel/per-campaign **UTM parameter presets** (`utm_source`, `utm_medium`, `utm_campaign`) + optional built-in short-link redirector (`/s/:code`) with click analytics (no external service required). |

---

## 3. Prioritized Improvement Backlog for `postiz-my`

### P0 — Foundation & Critical Differentiators (Must-Have for v1.0 Launch)

1. **Single-Binary Rust + PostgreSQL Architecture (Zero Temporal / Zero Elasticsearch / Zero Mandatory Redis)**
   - Embed React SPA via `rust-embed` (or serve from same Axum origin) -> **< 50 MB Docker image**, **< 50 MB idle RAM**, **1–2 container `docker-compose.yaml`** (`postiz-my` + `postgres`, optional SQLite mode for solo users).
   - Strict versioned SQL migrations via `sqlx::migrate!` executed cleanly on startup; `/healthz` and `/readyz` probes.
   - Maximum **3 required env vars** (`DATABASE_URL`, `APP_URL`, `MASTER_KEY`); all provider OAuth credentials manageable securely inside Admin UI (encrypted in DB) with env-var override support.

2. **Bulletproof Transactional Scheduler & Idempotent Publishing Engine**
   - PostgreSQL `FOR UPDATE SKIP LOCKED` job queue with lease timeouts, heartbeat renewal, and crash recovery.
   - **Strict idempotency:** persist `idempotency_key` + `external_post_id` immediately on publish ACK; completely decouple post-publish side effects (notifications, webhooks, streaks) into separate events so failures can never cause duplicate posting loops.
   - **IANA Timezone & DST correctness:** store UTC `TIMESTAMPTZ` + mandatory IANA timezone names via `chrono-tz` (zero dependence on `TZ` env var or OS tzdata).
   - Typed per-platform error classification (transient retry with backoff+jitter vs permanent validation/auth failure).

3. **Security-by-Default Hardening (Eliminating All Postiz CVE Classes)**
   - **Mandatory encryption at rest** (AES-256-GCM / XChaCha20-Poly1305) for all OAuth `access_token`, `refresh_token`, and provider secrets; refuse production startup with weak/missing `MASTER_KEY`.
   - **CSPRNG everywhere** (`OsRng`); hashed API keys; domain-separated signed tokens; separate DB vs API DTO structs so secrets cannot serialize in responses.
   - **SSRF-safe outbound HTTP client** validating resolved IPs at socket connect time; local media served directly from storage backend (never self-fetching `APP_URL`).
   - **UUID-keyed media storage** with canonicalized root paths (zero path traversal); zero `dangerouslySetInnerHTML`, strict CSP headers, and server-side HTML sanitization.

4. **Resilient OAuth, Proactive Token Refresh & Interactive Provider Setup**
   - Never overwrite an existing `refresh_token` with `NULL` on reconnect; proactive background refresh worker with pre-expiry alerts.
   - Server-side PKCE/state storage + single-origin cookies (eliminating `Invalid state` reverse-proxy bugs).
   - Raw OAuth error parsing & actionable messages + Admin UI Provider Setup Wizard (copyable callback URLs + "Test Credentials" probe).
   - Streamed chunked media/video uploads (constant memory) + pre-flight platform validation (char limits, media aspect/codec/size, URL counts, LinkedIn mention escaping).

5. **Observability & Actionable Diagnostics**
   - Structured `post_execution_attempts` audit log with HTTP status, error code, provider message, and remediation hint visible right on failed posts with one-click Retry.
   - Built-in Job/Webhook Inspector UI + structured JSON logs (`tracing`) + Prometheus `/metrics`.

---

### P1 — High-Impact Usability, Collaboration & Content Productivity (v1.1–v1.2)

1. **Fast Virtualized Calendar & Mobile-First Responsive PWA**
   - Date-bounded lightweight Calendar projection API (< 50 ms even with 1,000+ scheduled posts) + virtualized rendering.
   - Responsive mobile PWA layout (auto-switching to Agenda/Day view on small screens, bottom nav, touch-friendly composer, Error Boundaries on all views).
2. **Granular RBAC, Native Approval Workflows & External Client Review Links**
   - Workspace roles (`Owner`, `Admin`, `Editor`, `Contributor`, `Approver`, `Viewer`) + per-Client/Channel group ACLs with privilege-escalation guards.
   - Native post states (`DRAFT`, `PENDING_APPROVAL`, `CHANGES_REQUESTED`, `SCHEDULED`, `PUBLISHING`, `PUBLISHED`, `FAILED`).
   - Expiring, revocable **Public Client Review Links** (`/review/:token`) supporting post/calendar preview, inline comments, and Approve/Reject without client login.
3. **Organized Media Library**
   - Folders, tags, full-text search, newest-first sort, auto-select on upload, multi-select bulk delete/move, SHA-256 dedup, pluggable Local/S3/R2 storage, and optional local `ffmpeg` thumbnailing/transcoding.
4. **Power-User Scheduling Features**
   - **First-Comment / Thread Automation** with configurable delay (0s–24h).
   - **Bulk CSV / JSON Importer** with dry-run validation & Calendar CSV/JSON exporter.
   - **Reusable Templates, Snippets & Hashtag Groups** with `{{variables}}` and `/snippet` composer autocomplete.
   - **Flexible Recurring & Evergreen Content Queues** (RFC-5545 RRULE/Cron, category-based time-slot recycling, end dates, max repeats).

---

### P2 — Growth, Engagement & Enterprise Polish (v1.3+)

1. **Historical Analytics & Client Reporting**
   - Daily persisted metric snapshots per post & channel, unified cross-channel overview, best-time-to-post heatmap, and branded CSV/PDF export.
2. **Reliable RSS / Atom Auto-Posting**
   - Conditional HTTP polling (ETag/Last-Modified), GUID dedup, keyword include/exclude filters, caption templates, daily rate caps, and Draft/Approval landing mode.
3. **Unified Social Inbox (Comments, Mentions & Supported DMs)**
   - Centralized conversation stream with Open/Resolved/Assigned states, saved replies, and outgoing webhook triggers for AI/n8n automation.
4. **Built-in UTM Presets & Native Short-Link Redirector**
   - Auto-append per-channel UTM parameters + optional built-in `/s/:code` shortener with click tracking.
5. **First-Class Public REST API, Webhooks (with HMAC & retry log), CLI & MCP Server**
   - Generated OpenAPI 3.1 spec from Rust handlers (`utoipa`), per-key scoped permissions, and idempotency-key header support.
