# QA, Security & Performance Verification Report — `postiz-my`

> Executed against the live compiled `postiz-server` binary (`127.0.0.1:18088`, production security mode, clean SQLite WAL database) serving the production-built Vite + React 19 SPA (`frontend/dist`).

## 1. Automated Build & Unit Test Verification

| Check | Command | Result |
|---|---|---|
| Rust Unit & Security Regression Suite | `cargo test` | **PASS** — 34/34 passed, 0 failed, 0 warnings |
| Cloudflare Worker Wasm32 Target | `cargo check -p postiz-worker --target wasm32-unknown-unknown` | **PASS** — 0 errors |
| Frontend TypeScript Check | `cd frontend && npx tsc --noEmit` | **PASS** — 0 errors |
| Frontend Production Bundle | `cd frontend && npm run build` | **PASS** — 131 kB gzip JS, 7.3 kB gzip CSS, 0 `dangerouslySetInnerHTML` |
| SQLite / D1 Schema Integrity | `migrations/0001_initial.sql` (34 tables, 74 indexes) | **PASS** — `integrity_check = ok`, `foreign_key_check = []`, indexed `EXPLAIN QUERY PLAN` |

## 2. Live End-to-End, Security, RBAC & Performance Suites (15/15 PASS)

| # | Suite | Verified Behaviours & Metrics | Status |
|---:|---|---|---|
| 1 | Health, AGPL-3.0 & Security Headers | `GET /healthz` (`4.9ms`), `AGPL-3.0-only`, `X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY` | **PASS** |
| 2 | Database Readiness | `GET /readyz` DB connectivity ping (`db: "ok"`) | **PASS** |
| 3 | OpenAPI 3.1 Docs | `GET /api/docs` returns valid OpenAPI 3.1 schema | **PASS** |
| 4 | Same-Origin SPA + CSP | `GET /` serves built React SPA with `Content-Security-Policy` | **PASS** |
| 5 | Registration & Bootstrap | First user promoted to `OWNER` + `is_super_admin = true` | **PASS** |
| 6 | Multi-Tenant Registration | Second user isolated in separate Org B (`is_super_admin = false`) | **PASS** |
| 7 | Profile & Session Revocation | IANA timezone (`Asia/Dhaka`) saved; password change immediately revokes prior JWT (`401`) via `sessions_valid_after` | **PASS** |
| 8 | 25 Social Providers & Honest Flags | All 25 providers returned; verified `medium.deprecated=true`, `linkedin.supports_account_analytics=false`, `telegram.max_chars_with_media=1024`, `dribbble.supports_token_refresh=false` | **PASS** |
| 9 | Provider Setup Wizard Encryption | `PUT /api/v1/providers/configs/x` encrypts secret at rest; `GET` returns `has_secret: true` with zero plaintext leakage | **PASS** |
| 10 | Client Folders & Channels | Customer folder CRUD + Sandbox channels; zero `access_token_enc`/`refresh_token_enc` serialized | **PASS** |
| 11 | Media Security & Library | Valid PNG served with `CSP: default-src 'none'; sandbox`; `.html`/`.svg` uploads rejected (`4xx`); path traversal `..%2F..%2FCargo.toml` rejected; SSRF (`169.254.169.254` & `127.0.0.1`) rejected (`400`); folders & bulk-move verified | **PASS** |
| 12 | Posts, Validation, Short Links, CSV & Calendar Speed | Pre-flight rejects Bluesky >300 graphemes & Telegram >1024 with image; `short_link: true` succeeds with FK integrity & `/s/:code` redirects (`302`) incrementing clicks; `publish-now` logs `post_execution_attempts`; 60-post CSV preview/import succeeds; **61-post calendar query completed in `13.7ms`** (target `<50ms`) | **PASS** |
| 13 | Approvals & Public Client Review | `PENDING_APPROVAL` -> Review Link -> unauthenticated guest comment & approve transitions post to `QUEUE`; **scope-escape attempt on another post in same org blocked (`403`/`404`)** | **PASS** |
| 14 | Productivity, Webhooks SSRF, Public API v1 & Scheduler | Evergreen partial `PUT` pause; Webhook SSRF to `127.0.0.1` rejected (`400`); valid webhook saved; rotated API key authenticates `/public/v1/me` & `/public/v1/posts`; Admin Overview & Scheduler Tick succeed | **PASS** |
| 15 | Cross-Tenant IDOR & RBAC Escalation | Org B blocked (`403`/`404`) from Org A posts, plugs, and comments; non-SuperAdmin blocked (`403`) from `scheduler/tick`; invited `ADMIN` blocked (`403`) from inviting `OWNER` | **PASS** |

## 3. Code Review & Bug Fix Closure

- **7/7 Critical**, **16/16 High**, **11/11 Medium**, and **4 Low** findings from [code-review-report.md](./code-review-report.md) were resolved at root cause and documented in [bug-fixes.md](./bug-fixes.md).
- Zero open Critical/High defects remain.
