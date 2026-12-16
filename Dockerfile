# ==============================================================================
# postiz-my — Multi-Stage Production Dockerfile (< 50 MB final image)
# ==============================================================================
# Stage 1: Build Vite + React SPA -> frontend/dist
# Stage 2: Build release Rust binary (postiz-server) with embedded frontend
# Stage 3: Minimal Alpine Linux runtime (~25-35 MB), non-root user, /healthz
# ==============================================================================

# ------------------------------------------------------------------------------
# Stage 1: Frontend Build
# ------------------------------------------------------------------------------
FROM node:22-alpine AS frontend-builder
WORKDIR /app/frontend

COPY frontend/package.json frontend/package-lock.json* ./
RUN if [ -f package-lock.json ]; then npm ci --no-audit --no-fund; else npm install --no-audit --no-fund; fi

COPY frontend/ ./
RUN npm run build

# ------------------------------------------------------------------------------
# Stage 2: Rust Release Build (postiz-server)
# ------------------------------------------------------------------------------
FROM rust:1-alpine AS rust-builder
WORKDIR /app

# Build deps for musl linking, ring, and bundled SQLite (no OpenSSL required; uses rustls)
RUN apk add --no-cache musl-dev gcc pkgconfig linux-headers

# Copy workspace manifests, Rust crates, SQL migrations, and built SPA assets
COPY Cargo.toml ./
COPY Cargo.lock* ./
COPY crates/ ./crates/
COPY migrations/ ./migrations/
COPY --from=frontend-builder /app/frontend/dist ./frontend/dist

# Build only the native server binary (Cargo.toml release profile uses opt-level="s", lto=true, strip=true)
RUN cargo build --release -p postiz-server \
    && ls -lh /app/target/release/postiz-server

# ------------------------------------------------------------------------------
# Stage 3: Minimal Non-Root Runtime (< 50 MB)
# ------------------------------------------------------------------------------
FROM alpine:3.21 AS runtime

# Only CA certs for outbound HTTPS to social APIs + libgcc for musl unwinding.
# IANA timezones are compiled directly into the Rust binary via chrono-tz.
RUN apk add --no-cache ca-certificates libgcc \
    && addgroup -g 10001 -S postiz \
    && adduser -u 10001 -S -G postiz -H -s /sbin/nologin postiz \
    && mkdir -p /app /data/media \
    && chown -R postiz:postiz /app /data

WORKDIR /app

COPY --from=rust-builder --chown=postiz:postiz /app/target/release/postiz-server /usr/local/bin/postiz-server
COPY --from=frontend-builder --chown=postiz:postiz /app/frontend/dist /app/frontend/dist
COPY --from=rust-builder --chown=postiz:postiz /app/migrations /app/migrations

USER postiz

ENV HOST=0.0.0.0 \
    PORT=8080 \
    ENVIRONMENT=production \
    LOG_LEVEL=info \
    DATABASE_URL=sqlite:///data/postiz.db?mode=rwc \
    MEDIA_DIR=/data/media \
    STORAGE_DIR=/data/media \
    FRONTEND_DIST_DIR=/app/frontend/dist \
    STATIC_DIR=/app/frontend/dist

EXPOSE 8080
VOLUME ["/data"]

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
    CMD wget -q -O /dev/null "http://127.0.0.1:${PORT:-8080}/healthz" || exit 1

ENTRYPOINT ["/usr/local/bin/postiz-server"]
