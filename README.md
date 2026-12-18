# postiz-my

> A fast, secure, single-binary **Rust + React** social media scheduling platform inspired by [Postiz](https://github.com/gitroomhq/postiz-app) — engineered to eliminate multi-container bloat, close verified CVE classes by design, and deploy cleanly either as a **single self-hosted Rust binary** or natively on **Cloudflare Workers + D1 + R2 + Queues**.

**License:** GNU Affero General Public License v3.0 ([LICENSE](./LICENSE) · [NOTICE](./NOTICE))

---

## Why `postiz-my`?

Based on an audit of `gitroomhq/postiz-app` issues, security advisories, and community feedback (see [docs/research/user-feedback.md](./docs/research/user-feedback.md)):

| Area | Original Postiz | `postiz-my` |
|---|---|---|
| **Runtime & Deployment** | 9 Docker containers (Temporal, EOL Elasticsearch 7.17, 2× Postgres, Redis, Spotlight), ~4.4 GB image, 150+ env vars | **Single Rust binary + SQLite** (<50 MB Docker image, <50 MB RAM, **3 required env vars**) **or** **Cloudflare Workers + D1 + R2 + Queues** |
| **Scheduling Reliability** | Temporal startup races, silent `QUEUE` hangs, duplicate-post retry storms, `TZ='UTC'` 1h shifts | **Two-phase atomic-lease idempotent engine** (`DRAFT → PENDING_APPROVAL → QUEUE → PUBLISHING → PUBLISHED / UNCONFIRMED / ERROR`), **IANA `chrono-tz`** DST-safe recurrence, decoupled post-publish events |
| **Security by Default** | Plaintext DB tokens by default, historical path traversal (`CVE-2026-19264`), forged signed tokens, `Math.random()` tokens, webhook SSRF (`CVE-2026-34590`), stored XSS | **Mandatory AES-256-GCM token encryption at rest**, CSPRNG (`getrandom`), domain-separated HS256 JWTs, strict UUID media keys, SSRF-blocking outbound HTTP validator, zero `dangerouslySetInnerHTML`, strict CSP, privilege-escalation RBAC guards |
| **Team & Approvals** | 3 coarse roles (`SUPERADMIN`, `ADMIN`, `USER`), no native approval state | **6-role RBAC** (`OWNER`, `ADMIN`, `EDITOR`, `APPROVER`, `CONTRIBUTOR`, `VIEWER`) + **per-Client ACLs** + native `PENDING_APPROVAL` / `CHANGES_REQUESTED` workflow + **unauthenticated expiring Client Review Links (`/review/:token`)** |
| **Diagnostics & Ops** | Opaque error strings requiring Docker/Temporal log diving | Structured **`post_execution_attempts`** audit trace with HTTP status, error code, remediation hints, one-click retry, webhook delivery logs, and in-app **Admin Ops Inspector** |
| **Productivity & Media** | Flat media library, limited recurrence, external shorteners | **Folders, tags, bulk delete/move, SHA-256 dedup**, **Bulk CSV Import/Export** with dry-run validation, **Evergreen Queues**, **Templates & Hashtag Sets** (`{{vars}}`), **First-Comment automation**, **RSS Auto-Post with keyword filters & daily caps**, **built-in `/s/:code` short links + UTM presets**, **BYOK AI Generator & Copilot** |
| **UI & Mobile** | 30s+ calendar lag on 50+ posts, broken mobile/iOS layout | Indexed sub-50ms calendar window API, Day/Week/Month/List views (auto-List on mobile), drag-and-drop rescheduling, responsive mobile drawer & bottom nav, Dark & Light Postiz themes |

---

## Supported Social Platforms (25 Providers across 22 Platforms)

Every provider declares honest static `Capabilities` surfaced directly in the UI — unsupported API features are never faked:

- **P0 Core Platforms (16 providers):** Facebook Pages, Instagram (Graph API + Standalone Login), X / Twitter (API v2 OAuth2 PKCE + chunked media upload), LinkedIn (Personal + Organization Pages with Little Text escaping), TikTok (Content Posting API v2), YouTube (Data API v3 resumable upload), Pinterest (API v5), Reddit (OAuth2 + fetch-only polling), Threads, Telegram (Bot API with honest 4,096 text / 1,024 media caption limits), Discord (Bot + Incoming Webhooks), Mastodon (`mastodon.social` + Custom Instance with dynamic app registration & `Idempotency-Key`), Bluesky (AT Protocol with pure-Rust UTF-8 byte-offset facets & 300-grapheme validation).
- **P1 Extended Platforms (9 providers):** Slack (3,000-char Block Kit chunking), Dev.to, Hashnode (`gql.hashnode.com`, Pro plan caveat), Medium (honestly flagged `deprecated: true`), WordPress (Application Passwords), Tumblr (NPF), Dribbble (honest no-refresh flag), Lemmy, Google Business Profile.

See [docs/research/platform-api-matrix.md](./docs/research/platform-api-matrix.md) for full API details and honest caveats.

**Multiple channels in one profile:** several Facebook Pages and several YouTube channels can be connected in the same workspace. The connect flow offers checkbox multi-select for the Pages/channels an account grants, and YouTube shows the Google account chooser so a channel under a different Google account can be added too; each Page/channel is its own integration with its own token, and reconnecting one never overwrites another. A personal Facebook profile cannot be auto-posted to through Meta's official API (`publish_actions` was removed in 2018; the Pages API covers Pages only), so no such provider is faked here.

---

## Architecture

```
postiz-my/
├── crates/
│   ├── core/       # Runtime-agnostic Rust core (compiles to native x86_64 AND wasm32-unknown-unknown)
│   │               #   ports, crypto, security, domain, providers (25), jobs, ai, api (12 modules)
│   ├── server/     # Native self-hosted binary (Tokio + Hyper 1 + bundled SQLite + Local FS + SPA)
│   └── worker/     # Cloudflare Worker (workers-rs 0.9 + D1 + R2 + Queues + Cron + Static Assets)
├── frontend/       # Vite 6 + React 19 + TypeScript + Tailwind CSS v3 SPA
├── migrations/     # Shared SQLite / Cloudflare D1 SQL migrations (0001_initial.sql — 34 tables, 74 indexes)
├── scripts/        # Safe Cloudflare deploy helpers (deploy-cloudflare.sh / .ps1)
├── docs/           # Research, product spec, database & Cloudflare architecture, API contract, progress
├── wrangler.toml   # Ready-to-deploy Cloudflare Workers + D1 + R2 + Queues + Assets config
├── Dockerfile      # Multi-stage <50 MB production image
└── docker-compose.yml
```

---

## Quick Start (Self-Hosted Native Binary)

### Prerequisites
- Rust 1.85+ (`cargo`)
- Node.js 20+ (`npm`)

### 1. Build Frontend
```bash
cd frontend
npm ci
npm run build
cd ..
```

### 2. Run `postiz-server`
```bash
# Required in production (optional in development — dev key auto-generated if unset):
# export MASTER_KEY=$(openssl rand -hex 32)
export APP_URL=http://localhost:8080
export DATABASE_URL=data/postiz.db

cargo run --release -p postiz-server
```
Open `http://localhost:8080`, register the first account (automatically promoted to workspace `OWNER` + `SuperAdmin`), and configure social OAuth credentials in **Settings → Providers** (encrypted at rest in SQLite/D1) or via environment variables (see [.env.example](./.env.example)).

### Docker (1 Container)
```bash
export MASTER_KEY=$(openssl rand -hex 32)
docker compose up -d --build
```

---

## Cloudflare Deployment (Workers + D1 + R2 + Queues + Static Assets)

Deployment configs are pre-configured in [wrangler.toml](./wrangler.toml) and evaluated in [docs/architecture/cloudflare-compatibility.md](./docs/architecture/cloudflare-compatibility.md).

The production instance deploys through **Cloudflare Workers Builds on every push to `main`** (free plan): the build installs Rust + `worker-build`, builds the frontend, and the deploy step runs `npx wrangler deploy`, keeping the existing D1/R2 bindings, cron trigger, variables and secrets untouched. The guided script below remains the route for first-time setup.

```bash
# 1. Authenticate Wrangler
npx wrangler login

# 2. Run the guided deployment script (supports --dry-run)
./scripts/deploy-cloudflare.sh
# or on Windows PowerShell:
./scripts/deploy-cloudflare.ps1
```

---

## Testing & Verification

```bash
# Rust core + provider + security + domain tests
cargo test

# Verify Cloudflare Worker wasm32 build
cargo check -p postiz-worker --target wasm32-unknown-unknown

# Frontend type-check & production build
cd frontend && npx tsc --noEmit && npm run build
```

---

## License & AGPL-3.0 Compliance

`postiz-my` is licensed under the **GNU Affero General Public License v3.0 (AGPL-3.0-only)**.
See [LICENSE](./LICENSE) and [NOTICE](./NOTICE) for full license text and upstream attribution to Postiz (`gitroomhq/postiz-app`).
