//! Runtime-agnostic HTTP API router and authentication/RBAC middleware for `postiz-my`.
//!
//! Covers 100% of `docs/architecture/api-contract.md` across both native `postiz-server`
//! and Cloudflare Workers `postiz-worker`.

pub mod admin;
pub mod ai_routes;
pub mod analytics;
pub mod auth;
pub mod automations;
pub mod extras;
pub mod integrations;
pub mod media;
pub mod openapi;
pub mod orgs;
pub mod posts;

use crate::crypto::{sha256_hex, verify_token, DOMAIN_SESSION};
use crate::domain::parse_rfc3339_utc;
use crate::jobs::AppServices;
use crate::ports::{ApiRequest, ApiResponse, AppError, DbValue};
use crate::security::{can_access_customer, Role};
use serde_json::Value;

pub const SESSION_COOKIE_NAME: &str = "postiz_session";

/// Authenticated caller context injected into protected handlers.
#[derive(Debug, Clone)]
pub struct AuthContext {
    pub user_id: String,
    pub email: String,
    pub is_super_admin: bool,
    pub org_id: String,
    pub role: Role,
    pub customer_ids: Option<Vec<String>>,
    pub is_api_key: bool,
}

impl AuthContext {
    pub fn require_customer_access(&self, customer_id: Option<&str>) -> Result<(), AppError> {
        if can_access_customer(self.customer_ids.as_deref(), customer_id) {
            Ok(())
        } else {
            Err(AppError::Forbidden(
                "You do not have access to this client's channels or posts".into(),
            ))
        }
    }
}

/// Build `Set-Cookie` header for session cookie (`HttpOnly; SameSite=Lax; Path=/`).
pub fn build_session_cookie(services: &AppServices, token: &str, max_age_secs: i64) -> String {
    let secure = if services.config.app_url.starts_with("https://") {
        "; Secure"
    } else {
        ""
    };
    format!(
        "{SESSION_COOKIE_NAME}={token}; HttpOnly; SameSite=Lax; Path=/; Max-Age={max_age_secs}{secure}"
    )
}

pub fn clear_session_cookie(services: &AppServices) -> String {
    let secure = if services.config.app_url.starts_with("https://") {
        "; Secure"
    } else {
        ""
    };
    format!("{SESSION_COOKIE_NAME}=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0{secure}")
}

/// Extract best-effort client IP for sliding-window rate limiting (Cloudflare `CF-Connecting-IP`
/// -> `X-Forwarded-For` -> `"unknown"`).
pub fn client_ip_key(req: &ApiRequest) -> String {
    req.header("cf-connecting-ip")
        .or_else(|| {
            req.header("x-forwarded-for")
                .and_then(|v| v.split(',').next())
        })
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".into())
}

/// S-7: DB-backed sliding-window rate limiter compatible with both stateless Cloudflare Workers
/// (D1) and native SQLite. Gracefully returns `Ok(())` if `rate_limits` table is unavailable.
pub async fn enforce_rate_limit(
    services: &AppServices,
    req: &ApiRequest,
    scope: &str,
    discriminator: Option<&str>,
    max_hits: i64,
    window_secs: i64,
) -> Result<(), AppError> {
    let ip = client_ip_key(req);
    let raw_key = match discriminator {
        Some(d) if !d.is_empty() => format!("{scope}:{ip}:{}", d.to_ascii_lowercase()),
        _ => format!("{scope}:{ip}"),
    };
    let bucket_key = sha256_hex(raw_key.as_bytes());
    let now = services.now_unix();
    let expires_at = now + window_secs;

    let res = services
        .db
        .query_one(
            "INSERT INTO rate_limits (bucket_key, window_start, hit_count, expires_at) \
             VALUES (?, ?, 1, ?) \
             ON CONFLICT(bucket_key) DO UPDATE SET \
               window_start = CASE WHEN rate_limits.expires_at <= ? THEN excluded.window_start ELSE rate_limits.window_start END, \
               hit_count = CASE WHEN rate_limits.expires_at <= ? THEN 1 ELSE rate_limits.hit_count + 1 END, \
               expires_at = CASE WHEN rate_limits.expires_at <= ? THEN excluded.expires_at ELSE rate_limits.expires_at END \
             RETURNING hit_count",
            &[
                DbValue::from(bucket_key),
                DbValue::from(now),
                DbValue::from(expires_at),
                DbValue::from(now),
                DbValue::from(now),
                DbValue::from(now),
            ],
        )
        .await;

    if let Ok(Some(row)) = res {
        let hits = row.get_i64("hit_count").unwrap_or(1);
        if hits > max_hits {
            return Err(AppError::RateLimited(format!(
                "Too many requests; please try again in {window_secs} seconds"
            )));
        }
    }
    Ok(())
}

fn origins_match(app_url: &str, origin: &str) -> bool {
    let (Ok(a), Ok(b)) = (url::Url::parse(app_url), url::Url::parse(origin)) else {
        return false;
    };
    a.scheme().eq_ignore_ascii_case(b.scheme())
        && a.host_str()
            .zip(b.host_str())
            .map(|(ah, bh)| ah.eq_ignore_ascii_case(bh))
            .unwrap_or(false)
        && a.port_or_known_default() == b.port_or_known_default()
}

/// Authenticate a session request via `Authorization: Bearer <jwt>` or `postiz_session` cookie.
/// Enforces domain separation (`DOMAIN_SESSION`), `sessions_valid_after` (ms precision),
/// cross-site Origin CSRF check on cookie mutations, and active org membership.
pub async fn authenticate_session(
    services: &AppServices,
    req: &ApiRequest,
) -> Result<AuthContext, AppError> {
    let bearer_token = req
        .header("authorization")
        .and_then(|v| {
            v.strip_prefix("Bearer ")
                .or_else(|| v.strip_prefix("bearer "))
        })
        .map(|s| s.trim().to_string())
        .filter(|t| !t.is_empty());

    let (token, used_cookie) = match bearer_token {
        Some(t) => (t, false),
        None => {
            let ct = req
                .cookie(SESSION_COOKIE_NAME)
                .filter(|t| !t.is_empty())
                .ok_or_else(|| AppError::Unauthorized("Authentication required".into()))?;
            (ct, true)
        }
    };

    // S-9: Cross-site CSRF defense-in-depth for cookie-authenticated mutating requests
    let is_mutation = matches!(
        req.method.to_ascii_uppercase().as_str(),
        "POST" | "PUT" | "PATCH" | "DELETE"
    );
    if used_cookie && is_mutation {
        if let Some(origin) = req.header("origin").filter(|o| !o.trim().is_empty()) {
            if !origins_match(&services.config.app_url, origin.trim()) {
                return Err(AppError::Forbidden(
                    "Cross-origin cookie mutation blocked by CSRF policy".into(),
                ));
            }
        }
    }

    let claims = verify_token(
        &services.config.master_key,
        DOMAIN_SESSION,
        &token,
        services.now_unix(),
    )?;

    let user_id = claims
        .get("sub")
        .and_then(|v| v.as_str())
        .ok_or_else(|| AppError::Unauthorized("Session token missing subject".into()))?
        .to_string();
    let iat = claims.get("iat").and_then(|v| v.as_i64()).unwrap_or(0);
    let iat_ms = claims
        .get("iat_ms")
        .and_then(|v| v.as_i64())
        .unwrap_or(iat * 1000);

    let user = services
        .db
        .query_one(
            "SELECT id, email, is_super_admin, sessions_valid_after \
             FROM users WHERE id = ? AND deleted_at IS NULL",
            &[DbValue::from(user_id.clone())],
        )
        .await?
        .ok_or_else(|| AppError::Unauthorized("User account not found or deactivated".into()))?;

    if let Some(valid_after) = user.get_str("sessions_valid_after") {
        if let Ok(dt) = parse_rfc3339_utc(&valid_after) {
            if iat_ms < dt.timestamp_millis() {
                return Err(AppError::Unauthorized(
                    "Session has been revoked; please sign in again".into(),
                ));
            }
        }
    }

    let requested_org = req
        .header("x-org-id")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let membership = if let Some(oid) = requested_org {
        services
            .db
            .query_one(
                "SELECT uo.organization_id, uo.role, uo.customer_ids_json \
                 FROM user_organizations uo \
                 JOIN organizations o ON o.id = uo.organization_id \
                 WHERE uo.user_id = ? AND uo.organization_id = ? \
                   AND uo.disabled = 0 AND o.deleted_at IS NULL",
                &[DbValue::from(user_id.clone()), DbValue::from(oid)],
            )
            .await?
            .ok_or_else(|| {
                AppError::Forbidden(
                    "You are not an active member of the requested workspace".into(),
                )
            })?
    } else {
        services
            .db
            .query_one(
                "SELECT uo.organization_id, uo.role, uo.customer_ids_json \
                 FROM user_organizations uo \
                 JOIN organizations o ON o.id = uo.organization_id \
                 WHERE uo.user_id = ? AND uo.disabled = 0 AND o.deleted_at IS NULL \
                 ORDER BY uo.created_at ASC LIMIT 1",
                &[DbValue::from(user_id.clone())],
            )
            .await?
            .ok_or_else(|| AppError::Forbidden("No active workspace found for user".into()))?
    };

    let role = Role::parse(&membership.req_str("role")?)?;
    let customer_ids: Option<Vec<String>> = membership
        .get_str("customer_ids_json")
        .and_then(|s| serde_json::from_str(&s).ok());

    Ok(AuthContext {
        user_id,
        email: user.req_str("email")?,
        is_super_admin: user.get_bool("is_super_admin"),
        org_id: membership.req_str("organization_id")?,
        role,
        customer_ids,
        is_api_key: false,
    })
}

/// Authenticate a Public API v1 request via `Authorization: Bearer <org_api_key>` or `X-API-Key`.
pub async fn authenticate_public_api(
    services: &AppServices,
    req: &ApiRequest,
) -> Result<AuthContext, AppError> {
    let raw_key = req
        .header("x-api-key")
        .map(|s| s.trim().to_string())
        .or_else(|| {
            req.header("authorization")
                .and_then(|v| {
                    v.strip_prefix("Bearer ")
                        .or_else(|| v.strip_prefix("bearer "))
                })
                .map(|s| s.trim().to_string())
        })
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            AppError::Unauthorized(
                "API key required via Authorization: Bearer <key> or X-API-Key".into(),
            )
        })?;

    let key_hash = sha256_hex(raw_key.as_bytes());
    let org = services
        .db
        .query_one(
            "SELECT id, name FROM organizations WHERE api_key_hash = ? AND deleted_at IS NULL",
            &[DbValue::from(key_hash)],
        )
        .await?
        .ok_or_else(|| AppError::Unauthorized("Invalid API key".into()))?;

    let org_id = org.req_str("id")?;
    Ok(AuthContext {
        user_id: format!("api-key:{org_id}"),
        email: format!("api@{org_id}.local"),
        is_super_admin: false,
        org_id,
        role: Role::Admin,
        customer_ids: None,
        is_api_key: true,
    })
}

/// Record an immutable audit log entry.
pub async fn record_audit(
    services: &AppServices,
    org_id: Option<&str>,
    actor_user_id: Option<&str>,
    action: &str,
    target_type: &str,
    target_id: Option<&str>,
    metadata: Option<Value>,
) {
    let id = services.new_id();
    let now = services.now_rfc3339();
    let actor = actor_user_id.filter(|u| !u.starts_with("api-key:"));
    let _ = services
        .db
        .execute(
            "INSERT INTO audit_logs (id, organization_id, actor_user_id, action, target_type, target_id, metadata_json, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            &[
                DbValue::from(id),
                DbValue::from(org_id.map(|s| s.to_string())),
                DbValue::from(actor.map(|s| s.to_string())),
                DbValue::from(action),
                DbValue::from(target_type),
                DbValue::from(target_id.map(|s| s.to_string())),
                DbValue::from(metadata.map(|m| m.to_string())),
                DbValue::from(now),
            ],
        )
        .await;
}

/// Top-level API entrypoint called by both `postiz-server` and `postiz-worker`.
pub async fn handle_request(services: &AppServices, req: ApiRequest) -> ApiResponse {
    if req.method.eq_ignore_ascii_case("OPTIONS") {
        return ApiResponse::empty(204)
            .with_header("allow", "GET, POST, PUT, PATCH, DELETE, OPTIONS");
    }

    let res = route_request(services, &req).await;
    let is_prod = services.config.is_production();
    let mut resp = match res {
        Ok(r) => r,
        Err(err) => ApiResponse::from_error_for_env(err, is_prod),
    };

    // M-5: Centralized HTTP security headers on all API responses (preserve custom CSP on /media/files/*)
    let has_csp = resp
        .headers
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("content-security-policy"));
    if !has_csp {
        resp = resp.set_header(
            "content-security-policy",
            "default-src 'none'; frame-ancestors 'none'",
        );
    }
    resp = resp
        .set_header("x-content-type-options", "nosniff")
        .set_header("referrer-policy", "strict-origin-when-cross-origin")
        .set_header("x-frame-options", "DENY")
        .set_header(
            "permissions-policy",
            "camera=(), microphone=(), geolocation=()",
        );

    if services.config.app_url.starts_with("https://") {
        resp = resp.set_header(
            "strict-transport-security",
            "max-age=31536000; includeSubDomains",
        );
    }
    resp
}

async fn route_request(services: &AppServices, req: &ApiRequest) -> Result<ApiResponse, AppError> {
    let method = req.method.as_str();
    let path = req.path.trim_end_matches('/');
    let path = if path.is_empty() { "/" } else { path };

    // -------------------------------------------------------------------------
    // Public / Health / Docs / Shortlinks / Media Files
    // -------------------------------------------------------------------------
    match (method, path) {
        ("GET", "/healthz") => return admin::healthz(services).await,
        ("GET", "/readyz") => return admin::readyz(services).await,
        ("GET", "/api/docs") => return Ok(openapi::openapi_spec_response(services)),
        _ => {}
    }

    if method == "GET" {
        if let Some(code) = path.strip_prefix("/s/") {
            if !code.is_empty() && !code.contains('/') {
                return extras::redirect_short_link(services, code).await;
            }
        }
        if let Some(key) = path.strip_prefix("/media/files/") {
            if !key.is_empty() && !key.contains('/') {
                return media::serve_media_file(services, key).await;
            }
        }
    }

    // -------------------------------------------------------------------------
    // Public Client Review Links (/api/v1/public/review/:token*)
    // -------------------------------------------------------------------------
    if let Some(rest) = path.strip_prefix("/api/v1/public/review/") {
        if let Some((token, sub)) = rest.split_once('/') {
            return match (method, sub) {
                ("POST", "comment") => posts::public_review_comment(services, token, req).await,
                ("POST", "decision") => posts::public_review_decision(services, token, req).await,
                _ => Err(AppError::NotFound("Review route not found".into())),
            };
        } else if method == "GET" && !rest.is_empty() {
            return posts::public_review_get(services, rest).await;
        }
    }

    // -------------------------------------------------------------------------
    // Auth endpoints (/api/v1/auth/*)
    // -------------------------------------------------------------------------
    if path.starts_with("/api/v1/auth") {
        return auth::handle(services, req, method, path).await;
    }

    // -------------------------------------------------------------------------
    // OAuth Browser Callback helper (/api/v1/integrations/callback/:provider_id)
    // -------------------------------------------------------------------------
    if method == "GET" {
        if let Some(provider_id) = path.strip_prefix("/api/v1/integrations/callback/") {
            return integrations::oauth_browser_callback(services, req, provider_id).await;
        }
    }

    // -------------------------------------------------------------------------
    // Public REST API v1 (/public/v1/*)
    // -------------------------------------------------------------------------
    if path.starts_with("/public/v1") {
        let ctx = authenticate_public_api(services, req).await?;
        return admin::handle_public_v1(services, &ctx, req, method, path).await;
    }

    // -------------------------------------------------------------------------
    // Authenticated Session API (/api/v1/*)
    // -------------------------------------------------------------------------
    if !path.starts_with("/api/v1") {
        return Err(AppError::NotFound(format!(
            "Route {method} {path} not found"
        )));
    }

    let ctx = authenticate_session(services, req).await?;

    if path.starts_with("/api/v1/user") || path.starts_with("/api/v1/orgs") {
        return orgs::handle(services, &ctx, req, method, path).await;
    }
    if path.starts_with("/api/v1/providers")
        || path.starts_with("/api/v1/customers")
        || path.starts_with("/api/v1/integrations")
    {
        return integrations::handle(services, &ctx, req, method, path).await;
    }
    if path.starts_with("/api/v1/posts") || path.starts_with("/api/v1/review-links") {
        return posts::handle(services, &ctx, req, method, path).await;
    }
    if path.starts_with("/api/v1/media") {
        return media::handle(services, &ctx, req, method, path).await;
    }
    if path.starts_with("/api/v1/analytics") {
        return analytics::handle(services, &ctx, req, method, path).await;
    }
    if path.starts_with("/api/v1/webhooks")
        || path.starts_with("/api/v1/autoposts")
        || path.starts_with("/api/v1/automations")
        || path.starts_with("/api/v1/plugs")
    {
        return automations::handle(services, &ctx, req, method, path).await;
    }
    if path.starts_with("/api/v1/ai") {
        return ai_routes::handle(services, &ctx, req, method, path).await;
    }
    if path.starts_with("/api/v1/tags")
        || path.starts_with("/api/v1/signatures")
        || path.starts_with("/api/v1/sets")
        || path.starts_with("/api/v1/evergreen")
        || path.starts_with("/api/v1/short-links")
        || path.starts_with("/api/v1/notifications")
        || path.starts_with("/api/v1/announcements")
    {
        return extras::handle(services, &ctx, req, method, path).await;
    }
    if path.starts_with("/api/v1/admin") {
        return admin::handle_admin(services, &ctx, req, method, path).await;
    }

    Err(AppError::NotFound(format!(
        "Route {method} {path} not found"
    )))
}

#[cfg(test)]
mod tests {
    use super::origins_match;

    #[test]
    fn s9_origins_match_blocks_cross_origin_csrf() {
        assert!(origins_match(
            "https://mcp.amarshop.win",
            "https://mcp.amarshop.win"
        ));
        assert!(origins_match(
            "https://mcp.amarshop.win/",
            "https://MCP.AMARSHOP.WIN"
        ));
        assert!(origins_match(
            "http://localhost:8080",
            "http://localhost:8080"
        ));
        assert!(!origins_match(
            "https://mcp.amarshop.win",
            "https://evil.example"
        ));
        assert!(!origins_match(
            "https://mcp.amarshop.win",
            "http://mcp.amarshop.win"
        ));
        assert!(!origins_match(
            "https://mcp.amarshop.win",
            "https://mcp.amarshop.win.evil.com"
        ));
        assert!(!origins_match("https://mcp.amarshop.win", "null"));
    }
}
