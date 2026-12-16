#!/usr/bin/env bash
# ==============================================================================
# postiz-my — Safe, Interactive Cloudflare Workers Deployment Script
# ==============================================================================
# Checks Cloudflare auth (`wrangler whoami`), creates D1, R2, and Queues
# resources if missing, patches `database_id` in `wrangler.toml`, verifies
# `MASTER_KEY`, applies remote D1 migrations, builds the React SPA, and deploys
# the Rust Wasm Worker.
#
# Usage:
#   ./scripts/deploy-cloudflare.sh --dry-run
#   ./scripts/deploy-cloudflare.sh
#   ./scripts/deploy-cloudflare.sh --yes
# ==============================================================================

set -euo pipefail

DRY_RUN=false
AUTO_YES=false
DB_NAME="${DB_NAME:-postiz-my-db}"
R2_BUCKET="${R2_BUCKET:-postiz-my-media}"
R2_PREVIEW_BUCKET="${R2_PREVIEW_BUCKET:-postiz-my-media-preview}"
QUEUE_NAME="${QUEUE_NAME:-postiz-publish-queue}"
DLQ_NAME="${DLQ_NAME:-postiz-publish-dlq}"

for arg in "$@"; do
  case "$arg" in
    --dry-run) DRY_RUN=true ;;
    --yes|-y)  AUTO_YES=true ;;
    --help|-h)
      echo "Usage: $0 [--dry-run] [--yes]"
      exit 0
      ;;
    *)
      echo "Unknown option: $arg" >&2
      exit 1
      ;;
  esac
done

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
WRANGLER_TOML="${REPO_ROOT}/wrangler.toml"
FRONTEND_DIR="${REPO_ROOT}/frontend"

step() { printf '\n==> %s\n' "$1"; }
ok()   { printf '    [OK] %s\n' "$1"; }
warn() { printf '    [WARN] %s\n' "$1" >&2; }
fail() { printf '    [ERROR] %s\n' "$1" >&2; exit 1; }

require_cmd() {
  command -v "$1" >/dev/null 2>&1 || fail "Required command '$1' not found. $2"
}

confirm() {
  if [[ "$AUTO_YES" == "true" ]]; then
    return 0
  fi
  local reply=""
  read -r -p "$1 [y/N] " reply
  [[ "$reply" =~ ^[Yy]([Ee][Ss])?$ ]]
}

run_cmd() {
  if [[ "$DRY_RUN" == "true" ]]; then
    printf '    [DRY-RUN] %s\n' "$*"
    return 0
  fi
  printf '    $ %s\n' "$*"
  "$@"
}

cd "$REPO_ROOT"

step "1/8 Checking prerequisites"
require_cmd wrangler     "Install with: npm install -g wrangler"
require_cmd node         "Install Node.js 22+ from https://nodejs.org"
require_cmd npm          "Install Node.js 22+ from https://nodejs.org"
require_cmd cargo        "Install Rust from https://rustup.rs"
require_cmd worker-build "Install with: cargo install worker-build"

if ! rustup target list --installed | grep -qx "wasm32-unknown-unknown"; then
  fail "Rust target 'wasm32-unknown-unknown' is not installed. Run: rustup target add wasm32-unknown-unknown"
fi
[[ -f "$WRANGLER_TOML" ]] || fail "wrangler.toml not found at $WRANGLER_TOML"
ok "All build and CLI prerequisites present."

step "2/8 Verifying Cloudflare authentication (wrangler whoami)"
if ! wrangler whoami; then
  fail "Not authenticated with Cloudflare. Run 'wrangler login' first."
fi
ok "Authenticated with Cloudflare."

step "3/8 Ensuring D1 database '${DB_NAME}' exists"
DB_ID="$(wrangler d1 list --json | node -e '
  const data = JSON.parse(require("fs").readFileSync(0, "utf8"));
  const found = data.find((d) => d.name === process.argv[1]);
  if (found && found.uuid) process.stdout.write(found.uuid);
' "$DB_NAME")"

if [[ -n "$DB_ID" ]]; then
  ok "Found existing D1 database '${DB_NAME}' (id: ${DB_ID})."
elif [[ "$DRY_RUN" == "true" ]]; then
  echo "    [DRY-RUN] wrangler d1 create ${DB_NAME}"
else
  CREATE_OUT="$(wrangler d1 create "$DB_NAME" 2>&1)"
  echo "$CREATE_OUT"
  DB_ID="$(printf '%s\n' "$CREATE_OUT" | sed -nE 's/.*database_id[[:space:]]*=[[:space:]]*"([0-9a-fA-F-]+)".*/\1/p' | head -n 1)"
  [[ -n "$DB_ID" ]] || fail "Created D1 database, but could not parse database_id."
  ok "Created D1 database '${DB_NAME}' (id: ${DB_ID})."
fi

if [[ -n "$DB_ID" ]] && grep -q "REPLACE_WITH_D1_DATABASE_ID" "$WRANGLER_TOML"; then
  if [[ "$DRY_RUN" == "true" ]]; then
    echo "    [DRY-RUN] Would update database_id in wrangler.toml to ${DB_ID}"
  else
    node -e '
      const fs = require("fs");
      const file = process.argv[1];
      const id = process.argv[2];
      const next = fs.readFileSync(file, "utf8").replace("REPLACE_WITH_D1_DATABASE_ID", id);
      fs.writeFileSync(file, next, "utf8");
    ' "$WRANGLER_TOML" "$DB_ID"
    ok "Updated wrangler.toml with database_id = ${DB_ID}."
  fi
fi

step "4/8 Ensuring R2 buckets exist ('${R2_BUCKET}', '${R2_PREVIEW_BUCKET}')"
for bucket in "$R2_BUCKET" "$R2_PREVIEW_BUCKET"; do
  if wrangler r2 bucket info "$bucket" >/dev/null 2>&1; then
    ok "R2 bucket '${bucket}' already exists."
  else
    run_cmd wrangler r2 bucket create "$bucket"
    ok "Created R2 bucket '${bucket}'."
  fi
done

step "5/8 Ensuring Cloudflare Queues exist ('${DLQ_NAME}', '${QUEUE_NAME}')"
if QUEUE_LIST="$(wrangler queues list 2>&1)"; then
  for q in "$DLQ_NAME" "$QUEUE_NAME"; do
    if printf '%s\n' "$QUEUE_LIST" | grep -Fq "$q"; then
      ok "Queue '${q}' already exists."
    else
      if [[ "$DRY_RUN" == "true" ]]; then
        echo "    [DRY-RUN] wrangler queues create ${q}"
      elif wrangler queues create "$q"; then
        ok "Created queue '${q}'."
      else
        warn "Failed to create queue '${q}'. Verify Workers Paid plan is enabled."
      fi
    fi
  done
else
  warn "Could not list Cloudflare Queues (Queues requires Workers Paid \$5/mo)."
  warn "If using Workers Free, comment out [[queues.*]] in wrangler.toml before deploying."
fi

step "6/8 Checking MASTER_KEY secret"
if wrangler secret list 2>/dev/null | grep -Fq '"MASTER_KEY"'; then
  ok "MASTER_KEY secret is already configured on Cloudflare."
elif [[ "$DRY_RUN" == "true" ]]; then
  echo "    [DRY-RUN] Would prompt/generate MASTER_KEY and run: wrangler secret put MASTER_KEY"
else
  warn "MASTER_KEY secret is not yet set on Cloudflare (Worker may not exist yet on first deploy)."
  if confirm "Generate a cryptographically secure 32-byte hex MASTER_KEY and upload it now?"; then
    GENERATED_KEY="$(node -e 'process.stdout.write(require("crypto").randomBytes(32).toString("hex"))')"
    if printf '%s' "$GENERATED_KEY" | wrangler secret put MASTER_KEY; then
      ok "Uploaded generated MASTER_KEY secret to Cloudflare."
    else
      warn "Could not upload secret before initial Worker deploy. Run 'wrangler secret put MASTER_KEY' right after deploy."
    fi
  else
    warn "Skipping MASTER_KEY upload. Remember to run: wrangler secret put MASTER_KEY"
  fi
fi

step "7/8 Applying remote D1 migrations & building frontend"
run_cmd wrangler d1 migrations apply "$DB_NAME" --remote

(
  cd "$FRONTEND_DIR"
  if [[ -f package-lock.json ]]; then
    run_cmd npm ci --no-audit --no-fund
  else
    run_cmd npm install --no-audit --no-fund
  fi
  run_cmd npm run build
)
ok "Frontend built to frontend/dist."

step "8/8 Deploying postiz-my Worker + Static Assets"
if [[ "$DRY_RUN" == "true" ]]; then
  echo "    [DRY-RUN] wrangler deploy"
  ok "Dry run complete — no remote changes were applied."
  exit 0
fi

if ! confirm "Ready to deploy postiz-my to Cloudflare production?"; then
  warn "Deployment cancelled by user."
  exit 0
fi

run_cmd wrangler deploy
ok "postiz-my deployed successfully!"

cat <<EOF

Next steps:
  1. Verify MASTER_KEY is set: wrangler secret list (or: wrangler secret put MASTER_KEY)
  2. Attach a public custom domain to R2 bucket '${R2_BUCKET}' and set MEDIA_PUBLIC_URL in wrangler.toml
  3. Set your production APP_URL in wrangler.toml [vars] and attach your custom domain route
  4. Check health endpoint: <APP_URL>/healthz
EOF
