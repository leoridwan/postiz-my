# Cloudflare Technical Compatibility & Deployment Architecture (`postiz-my`)

> **Audience:** Operators, contributors, and self-hosters choosing between **Cloudflare Edge (Workers + D1 + R2 + Queues + Static Assets)** and **Self-Hosted Rust (`postiz-server` + Docker/binary)**.  
> **Principle:** Honest engineering trade-offs — no marketing hype. Where Cloudflare excels, we use it idiomatically; where Cloudflare's sandbox limits hurt (e.g., >100 MB Free-tier uploads, local `ffmpeg` transcoding), we document the ceiling clearly and recommend the self-hosted binary.

---

## 1. Executive Summary & Deployment Mode Comparison

`postiz-my` shares a single runtime-agnostic Rust core (`crates/core`) compiled to two targets:

1. **Cloudflare Edge (`crates/worker` -> `wasm32-unknown-unknown`)**: Zero-maintenance global edge deployment using Workers, Workers Static Assets, D1, R2, and Queues.
2. **Self-Hosted Native (`crates/server` -> native Tokio + Axum binary)**: Single `<50 MB` Docker image or bare binary with embedded SQLite (default) or PostgreSQL, local or S3/R2 storage, and optional local `ffmpeg`.

| Dimension | Cloudflare Workers **Free** | Cloudflare Workers **Paid (\$5/mo+)** | Self-Hosted (`postiz-server` Docker / Binary) |
|---|---|---|---|
| **Best For** | Solo creators testing text/image posts, low volume | Production creators, SMBs & agencies wanting zero-ops serverless | Privacy-first self-hosters, heavy video creators, agencies needing `ffmpeg` / huge uploads |
| **Worker CPU Limit** | **10 ms CPU** / invocation | **30 s default** (configurable up to **5 min**) | Unlimited (host CPU) |
| **Worker RAM Limit** | **128 MB** / isolate (shared) | **128 MB** / isolate (shared) | Host RAM (< 50 MB idle) |
| **Subrequests / Invocation** | **50** (R2 + D1 + `fetch` combined) | **1,000** (up to **10,000** on Unbound/high limits) | Unlimited |
| **HTTP Upload Body Cap** | **100 MB** (bypassed via R2 presigned uploads) | **100 MB** Free/Pro zone (bypassed via R2 presigned uploads) | Configurable (`MAX_UPLOAD_MB`, multi-GB streaming) |
| **Cloudflare Queues + DLQ** | **Not available** (Cron fallback only) | **Included** (`postiz-publish-queue` + `postiz-publish-dlq`) | Native transactional SQLite/Postgres queue (`FOR UPDATE SKIP LOCKED`) |
| **Database** | D1 (500 MB / DB) | D1 (10 GB / DB + Read Replicas) | SQLite (unlimited disk) or PostgreSQL |
| **Media Storage** | R2 (10 GB free, zero egress) | R2 (\$0.015/GB-mo, zero egress) | Local disk (`/data/media`) or any S3/R2/MinIO |
| **Video Transcoding (`ffmpeg`)** | Not possible in Wasm | Not possible in Wasm (requires external/browser pre-encode) | Supported natively via optional host/container `ffmpeg` |
| **Ops Overhead** | Zero servers to patch | Zero servers to patch | 1 container, 3 env vars (`docker compose up -d`) |

---

## 2. Cloudflare Workers (`workers-rs` / `wasm32-unknown-unknown`)

`crates/worker` compiles `postiz-core` into a single WebAssembly module (`opt-level = "s"`, `lto = true`, `codegen-units = 1`, `strip = true`) handling three entrypoints:

1. **HTTP `fetch()` handler**: Serves `/api/*`, `/healthz`, `/readyz`, `/webhooks/*`, and `/s/*` short links.
2. **Scheduled `scheduled()` handler (`* * * * *`)**: Every minute, claims due scheduled posts, pending async status polls, proactive OAuth token refreshes, and RSS feeds from D1 and dispatches work.
3. **Queue `queue()` consumer**: Processes decoupled publishing, status-polling, webhook delivery, and notification jobs with per-message `ack()` / `retry()`.

### 2.1 Hard Runtime Limits & Engineering Mitigations

#### 1. 128 MB Isolate Memory Limit
A Cloudflare Worker isolate shares **128 MB total RAM** across the V8 runtime, Wasm linear memory, and all concurrent requests routed to that isolate. Buffering a 50–500 MB video in a `Vec<u8>` will immediately OOM-kill the isolate (`Error 1102`).

- **How `postiz-my` stays well under 128 MB**:
  - **URL-Pull Platforms** (Facebook Pages, Instagram Graph & Standalone, Threads, TikTok Photos, Pinterest Images, Google Business Profile, Slack blocks, Dev.to/Hashnode covers): The Worker never reads media bytes at all. It hands the social API a direct public HTTPS R2 URL (`https://media.example.com/<uuid>.<ext>`). Memory usage is `< 1 MB`.
  - **Range-Chunked Video Platforms** (X v2 chunked media, LinkedIn video upload, TikTok `FILE_UPLOAD`, YouTube resumable upload): The Worker reads **one 5–10 MB byte range at a time** via R2 `get_range` (`Range: bytes=start-end`) and `PUT`s that chunk to the provider's upload URL before dropping the buffer. Peak resident memory stays around **10–15 MB** regardless of total video size.
  - **Single-Shot Binary/Multipart Platforms** (Discord, Telegram, Mastodon, Bluesky, Reddit S3 lease, Pinterest video S3, Tumblr, WordPress): Where possible, stream the R2 `ReadableStream` directly as the outbound `fetch` body. Where an API requires wrapping bytes in a `multipart/form-data` envelope, enforce an explicit Wasm safety ceiling (**25 MB on Free, 50 MB on Paid**) and return a clear pre-flight validation message rather than crashing the isolate.
  - **No Node/Native Media Libs**: `postiz-my` never bundles `sharp`, `ffmpeg`, or `image-to-pdf` in Wasm. Client-side browser pre-flight resizing/compression handles images (e.g., Bluesky 2 MB limit, TikTok 1080px photo cap) before upload.

#### 2. CPU Time Limits (10 ms Free vs. 30 s–5 min Paid)
Cloudflare measures **active CPU execution time**, NOT wall-clock I/O wait while waiting on D1, R2, or external social API HTTP responses.

- **Workers Free (10 ms CPU)**: Sufficient for standard REST API CRUD, calendar queries, and URL-pull publishing, **but tight** for:
  - Password hashing: High-cost Argon2id exceeds 10 ms CPU in Wasm and causes `Error 1102`. `postiz-my` uses WebCrypto PBKDF2-SHA256 (`SubtleCrypto` runs in native BoringSSL outside Wasm CPU budget!) for password derivation on Workers, while keeping AES-256-GCM token encryption fast (`< 0.2 ms`).
  - Large multi-chunk video uploads or bulk CSV imports (hundreds of rows).
- **Workers Paid (30 s default, up to 300,000 ms / 5 min via `[limits] cpu_ms`)**: Comfortably handles chunked video uploads, bulk CSV imports, and high-concurrency queue batches.

#### 3. Subrequest Caps (50 Free vs. 1,000–10,000 Paid)
Every external `fetch()`, R2 operation, and Queue send counts against the per-invocation subrequest budget.

- **Example math for a 100 MB TikTok/YouTube video** using 10 MB chunks:
  - `init` (1) + 10 chunks × (1 R2 range read + 1 provider `PUT` = 20) + `finalize` (1) = **22 subrequests** -> succeeds even within a 50-subrequest budget.
- **Example math for a 300 MB video** (30 chunks):
  - `1 + 60 + 1 = 62 subrequests` -> **exceeds Free tier (50)**, succeeds easily on **Paid tier (1,000)**, or can be checkpointed across multiple Queue steps (`offset` persisted in D1).
- **Bulk / Fan-Out protection**: Publishing a post to 10 channels enqueues **10 separate Queue messages** rather than calling 10 platforms inside a single Worker invocation.

#### 4. Request Body Size Cap (100 MB on Free/Pro)
Cloudflare's edge proxy rejects HTTP requests larger than **100 MB** on Free/Pro zones (`HTTP 413`).
- For files `<= 50 MB`, the browser can upload directly to `/api/media/upload` (streamed into R2).
- For files `> 50 MB` (e.g., 200 MB–4 GB YouTube/TikTok videos), the API issues a **short-lived R2 Presigned Multipart Upload URL** (`POST /api/media/presign`), allowing the browser to upload chunks directly to R2 with **zero Worker proxy traffic and zero 100 MB cap**.

#### 5. Durable Async Publishing (No In-Request `sleep` Loops)
Platforms like Instagram Reels, Threads, Facebook Video Stories, TikTok, X, LinkedIn, and Bluesky transcode videos asynchronously for 10 seconds to 10+ minutes. Holding a Worker open in a `sleep` loop wastes invocation lifetime and risks premature termination.
- `postiz-my` models publishing as a durable state machine: `post()` -> `check_post_status()` -> `finalize_post()`.
- If a provider returns `IN_PROGRESS` / `PROCESSING_UPLOAD`, the Queue consumer saves the provider container/upload ID to D1 and calls `message.retry({ delaySeconds: 15 })` (exponential backoff up to 60 s), freeing the Worker immediately.

### 2.2 Where Native Self-Hosted Binary Is Strictly Better

Be realistic — choose the **self-hosted Rust binary** instead of Cloudflare Workers when you need:
1. **Local `ffmpeg` video transcoding / thumbnail generation / codec normalization** (H.264/AAC re-encoding, aspect-ratio padding, video cover extraction).
2. **Large single-shot binary uploads (> 50 MB)** to platforms that do not support URL-pull or byte-range chunking.
3. **Zero recurring SaaS fees at high agency volume** (Workers Paid + Queues + R2 operations scale very cheaply, but a \$5 VPS runs unlimited jobs, unlimited subrequests, and local disk storage with predictable flat billing).
4. **Private / internal network access** (publishing to self-hosted Mastodon/WordPress/Lemmy instances behind a private LAN/VPN, where Cloudflare Workers cannot connect to RFC1918 addresses).

---

## 3. Cloudflare D1 (Relational Database)

`postiz-my` uses a **single unified SQLite schema** (`migrations/0001_initial.sql`, forward-only versioned SQL) that runs identically on **Cloudflare D1** and **self-hosted SQLite** (`sqlx`), with a compatible PostgreSQL dialect option for large self-hosted deployments.

- **Atomic Transactional Batching (`D1Database::batch`)**:
  - D1 does not support interactive long-lived SQL transactions across multiple network round-trips. Instead, `postiz-my` bundles multi-statement mutations into `DB.batch([...])` (which D1 executes sequentially inside an implicit SQLite transaction — rolling back all statements on error).
  - Critical atomic transitions using `batch`:
    - **Idempotent publish commit**: Record `external_post_id`, `permalink`, `published_at`, transition `posts.state = 'PUBLISHED'`, and append `post_execution_attempts` in one atomic batch so a crash never leaves an orphaned or double-published state.
    - **Job leasing**: `UPDATE scheduled_jobs SET locked_until = ?, lease_token = ? WHERE id = ? AND (locked_until IS NULL OR locked_until < ?)` prevents duplicate concurrent pickup by overlapping cron ticks.
- **D1 Limits & Operational Notes**:
  - Max database size: **500 MB** (Free) / **10 GB** (Paid) — easily holds millions of posts, execution attempt logs, and daily analytics snapshots because media binaries live in R2, never in D1.
  - Single-writer serialization: Keep write batches small and indexed; never hold write locks while waiting on external HTTP calls (always release DB before calling Meta/X/YouTube!).
  - **D1 Read Replicas (Sessions API)**: For globally distributed teams, enable D1 Read Replicas and use `DB.withSession()` with bookmark tokens propagated via an `X-D1-Bookmark` cookie/header. Mutations always route to the primary (`first-primary`), while read-heavy calendar/analytics queries execute at the nearest replica with **read-your-own-writes consistency**.

---

## 4. Cloudflare R2 (Object Storage & Public Media Origin)

R2 is the backbone of media publishing on Cloudflare because it provides **zero egress fees** when social platforms pull images and videos.

- **Public Custom Domain (`MEDIA_PUBLIC_URL`)**:
  - Attach a custom domain (e.g., `https://media.yourdomain.com`) to the `postiz-my-media` R2 bucket.
  - **Why this is mandatory for URL-pull platforms**: Instagram, Facebook, Threads, TikTok Photos (`PULL_FROM_URL`), and Pinterest require a direct `HTTPS 200 OK` response with **no 3xx redirects**, accurate `Content-Type`, and `Accept-Ranges: bytes`.
  - **TikTok Photo Verification**: TikTok `PULL_FROM_URL` requires uploading TikTok's domain-verification `.txt` file at the root of your R2 custom domain (`https://media.yourdomain.com/tiktok<token>.txt`). With R2, you upload that file once to the bucket root.
- **Security (Eliminating Postiz Path Traversal & SSRF CVEs)**:
  - Media objects are keyed strictly by opaque **UUIDv7 + allowlisted extension** (e.g., `media/{org_id}/{uuidv7}.mp4`). User filenames are stored as metadata in D1 only and never interpolated into storage keys.
  - For internal/chunked reads, the Worker reads directly via the native `MEDIA_BUCKET` binding — zero loopback HTTP requests and zero SSRF surface.
- **Lifecycle Hygiene**:
  - Configure an R2 lifecycle rule to auto-expire uncommitted `tmp/` presigned uploads after 24 hours.

---

## 5. Cloudflare Queues (`postiz-publish-queue` + `postiz-publish-dlq`)

Postiz's #1 self-hosting and reliability pain point was **Temporal + Elasticsearch + Redis** (9 containers, startup race conditions, silent worker failures, and infinite retry storms when a downstream notification/streak error retried social publishing).

On Cloudflare Paid, `postiz-my` replaces Temporal entirely with **Cloudflare Queues**:

```text
Cron (* * * * *) ──▶ D1 (claim due jobs) ──▶ postiz-publish-queue
                                                    │
           ┌────────────────────┬───────────────────┼────────────────────┐
           ▼                    ▼                   ▼                    ▼
     PublishPost        CheckPostStatus      DeliverWebhook       SendNotification
  (idempotent publish)  (async video poll)  (HMAC + backoff)    (email/Slack/Discord)
           │
           └── After max_retries (5) ──▶ postiz-publish-dlq (Admin Inspector UI)
```

- **Strict Decoupling (Zero Duplicate-Post Loops)**:
  - Publishing a post emits separate `DeliverWebhook` and `SendNotification` queue messages *after* persisting `external_post_id` in D1. A broken SMTP server or webhook endpoint can **never** cause `PublishPost` to retry and double-post.
- **Per-Message `ack()` / `retry({ delaySeconds })`**:
  - Batch consumer (`max_batch_size = 10`, `max_concurrency = 10`) processes messages independently:
    - `Fatal` / `ValidationFailed` / `TokenRevoked` -> log structured `post_execution_attempts` row, mark post `FAILED` with remediation hint, and **`ack()`** immediately (never waste retries!).
    - `RateLimited` / `TransientUpstream` / `ProcessingInProgress` -> **`retry({ delaySeconds })`** using `Retry-After` or exponential backoff + jitter.
    - Exhausted retries (`max_retries = 5`) -> routed automatically to **`postiz-publish-dlq`** so failed messages are never silently dropped and can be inspected or replayed.
- **Message Size**: Messages contain only compact JSON references (`< 1 KB`, well below the 128 KB Queues limit), never media payloads.
- **Free Tier Reality**: Cloudflare Queues requires **Workers Paid (\$5/month)**. On the Workers Free tier, comment out the `[[queues.*]]` blocks in `wrangler.toml`; the `* * * * *` cron handler falls back to executing a bounded batch of due jobs directly in-band (suitable for solo hobbyists, without DLQ or 5-minute CPU).

---

## 6. Cloudflare Workers Static Assets (`[assets]` in `wrangler.toml`)

Instead of deploying the React frontend separately on Cloudflare Pages (`app.example.com`) and the API on Workers (`api.example.com`), `postiz-my` serves `frontend/dist` directly through **Workers Static Assets (`[assets]`)** on the **exact same origin** as `/api/*`.

- **Why Same-Origin Eliminates Classic Postiz Bugs**:
  - **Zero CORS preflight overhead** and zero misconfigured `MAIN_URL` vs `FRONTEND_URL` vs `NEXT_PUBLIC_BACKEND_URL` env var mismatches.
  - **Zero split-domain OAuth `"Invalid state"` cookie loops**: Session and OAuth PKCE/state cookies use `SameSite=Lax; HttpOnly; Secure` on a single origin.
  - **Atomic deploys**: Frontend assets and backend API schema ship together in a single `wrangler deploy` — never out of sync.
  - **Cost efficiency**: Static JS/CSS/image requests are served directly by Cloudflare's edge asset layer and **do not invoke the Worker or count as billable Worker requests**.
  - `run_worker_first = ["/api/*", "/healthz", "/readyz", "/s/*", "/webhooks/*"]` guarantees API and webhook routes always hit the Rust Worker, while `not_found_handling = "single-page-application"` serves `index.html` for all React Router paths.

---

## 7. Self-Hosted Alternative (`postiz-server` + Docker)

For users who prefer full data sovereignty, zero cloud dependencies, large local video uploads, or local `ffmpeg` processing, `postiz-my` ships as a **single statically-linked Rust binary** (`postiz-server`):

- **1-Container Default (`docker-compose.yml`)**:
  - `postiz` container only — **zero Temporal, zero Elasticsearch, zero Redis, zero Spotlight, zero 2nd Postgres**.
  - Default storage: embedded **SQLite** (`/data/postiz.db`, WAL mode) + local media (`/data/media`) on one named Docker volume (`postiz_data`).
  - Optional `postgres` profile (`docker compose --profile postgres up -d`) for high-concurrency multi-worker agencies.
- **Minimal `< 50 MB` Multi-Stage Docker Image (`Dockerfile`)**:
  - Stage 1 (`node:22-alpine`): builds Vite React SPA into `frontend/dist`.
  - Stage 2 (`rust:1-alpine`): compiles `postiz-server` in release mode (`opt-level = "s"`, `lto = true`, `strip = true`) with embedded frontend assets and bundled SQLite.
  - Stage 3 (`alpine:3.21`): non-root `postiz` user (UID `10001`), `ca-certificates` only, built-in BusyBox `/healthz` `HEALTHCHECK`. Typical final image: **~25–35 MB** (vs. original Postiz's ~4.4 GB image — a **>100× reduction**).
- **Only 3 Required Environment Variables**:
  1. `DATABASE_URL` (default `sqlite:///data/postiz.db?mode=rwc` or `postgres://...`)
  2. `APP_URL` (single origin, e.g., `https://postiz.yourdomain.com`)
  3. `MASTER_KEY` (32-byte random key for mandatory AES-256-GCM encryption of all OAuth tokens at rest — `postiz-server` refuses to start in production if missing or weak)
  - All social provider OAuth keys, AI keys, and SMTP/Resend settings can be configured interactively inside the Admin UI (stored encrypted in the DB) without editing `.env` or restarting containers.

---

## 8. Quick Decision Guide

- **Pick Cloudflare Workers Paid (\$5/mo) + D1 + R2 + Queues** if you want zero server maintenance, global edge speed, zero-egress R2 media URLs for Instagram/Facebook/Threads/TikTok/Pinterest, and rock-solid Queues + DLQ.
- **Pick Self-Hosted Docker (`docker-compose.yml`)** if you want 100% self-contained infrastructure on a VPS/homelab, local `ffmpeg` video transcoding, multi-GB local uploads, or private-network integrations.
- **Pick Cloudflare Workers Free** only for lightweight personal/evaluation use (text + image URL-pull posts, no Queues/DLQ, staying under 10 ms CPU and 50 subrequests).
