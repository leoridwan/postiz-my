//! Authentication endpoints (`/api/v1/auth/*`).

use crate::api::{
    authenticate_session, build_session_cookie, clear_session_cookie, enforce_rate_limit,
    record_audit,
};
use crate::crypto::{
    hash_password, sha256_hex, sign_token, verify_password, verify_token, DOMAIN_PASSWORD_RESET,
    DOMAIN_SESSION,
};
use crate::domain::{parse_rfc3339_utc, validate_timezone, OrgDto, UserDto};
use crate::jobs::AppServices;
use crate::ports::{ApiRequest, ApiResponse, AppError, DbValue};
use serde::Deserialize;
use serde_json::json;

const SESSION_TTL_SECS: i64 = 60 * 60 * 24 * 30; // 30 days
const RESET_TTL_SECS: i64 = 60 * 30; // 30 minutes

pub async fn handle(
    services: &AppServices,
    req: &ApiRequest,
    method: &str,
    path: &str,
) -> Result<ApiResponse, AppError> {
    match (method, path) {
        ("GET", "/api/v1/auth/status") => status(services).await,
        ("POST", "/api/v1/auth/register") => register(services, req).await,
        ("POST", "/api/v1/auth/login") => login(services, req).await,
        ("POST", "/api/v1/auth/logout") => logout(services, req).await,
        ("POST", "/api/v1/auth/forgot") => forgot(services, req).await,
        ("POST", "/api/v1/auth/reset") => reset(services, req).await,
        _ => Err(AppError::NotFound("Auth route not found".into())),
    }
}

async fn status(services: &AppServices) -> Result<ApiResponse, AppError> {
    let count_row = services
        .db
        .query_one(
            "SELECT COUNT(*) AS cnt FROM users WHERE deleted_at IS NULL",
            &[],
        )
        .await?;
    let has_users = count_row.and_then(|r| r.get_i64("cnt")).unwrap_or(0) > 0;

    Ok(ApiResponse::ok(&json!({
        "registration_enabled": services.config.registration_enabled || !has_users,
        "has_users": has_users,
        "source_repo": services.config.source_repo_url,
        "license": "AGPL-3.0-only",
    })))
}

#[derive(Deserialize)]
struct RegisterReq {
    email: String,
    password: String,
    name: Option<String>,
    org_name: Option<String>,
    timezone_name: Option<String>,
    invite_token: Option<String>,
}

fn slugify(input: &str) -> String {
    let mut slug: String = input
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    while slug.contains("--") {
        slug = slug.replace("--", "-");
    }
    let trimmed = slug.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "workspace".to_string()
    } else {
        trimmed.chars().take(48).collect()
    }
}

async fn register(services: &AppServices, req: &ApiRequest) -> Result<ApiResponse, AppError> {
    enforce_rate_limit(services, req, "auth_register", None, 10, 900).await?;
    let body: RegisterReq = req.json()?;
    let email = body.email.trim().to_ascii_lowercase();
    if !email.contains('@') || email.len() < 5 || email.len() > 254 {
        return Err(AppError::BadRequest(
            "Please provide a valid email address".into(),
        ));
    }
    if body.password.len() < 8 {
        return Err(AppError::BadRequest(
            "Password must be at least 8 characters long".into(),
        ));
    }

    let tz_name = body.timezone_name.unwrap_or_else(|| "UTC".into());
    validate_timezone(&tz_name)?;

    let user_count = services
        .db
        .query_one(
            "SELECT COUNT(*) AS cnt FROM users WHERE deleted_at IS NULL",
            &[],
        )
        .await?
        .and_then(|r| r.get_i64("cnt"))
        .unwrap_or(0);

    let mut is_first_user = user_count == 0;
    let has_valid_invite = if let Some(raw_inv) = body
        .invite_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let inv_hash = sha256_hex(raw_inv.as_bytes());
        let inv_row = services
            .db
            .query_one(
                "SELECT id, email, expires_at FROM org_invitations \
                 WHERE token_hash = ? AND accepted_at IS NULL",
                &[DbValue::from(inv_hash)],
            )
            .await?;
        if let Some(ir) = inv_row {
            let inv_email = ir.get_str("email").unwrap_or_default();
            let not_expired = ir
                .get_str("expires_at")
                .and_then(|e| parse_rfc3339_utc(&e).ok())
                .map(|dt| services.now_unix() <= dt.timestamp())
                .unwrap_or(false);
            inv_email.eq_ignore_ascii_case(&email) && not_expired
        } else {
            false
        }
    } else {
        false
    };

    if !is_first_user && !services.config.registration_enabled && !has_valid_invite {
        return Err(AppError::Forbidden(
            "New registrations are disabled on this instance".into(),
        ));
    }

    let exists = services
        .db
        .query_one(
            "SELECT id FROM users WHERE email = ?",
            &[DbValue::from(email.clone())],
        )
        .await?;
    if exists.is_some() {
        return Err(AppError::Conflict(
            "An account with that email already exists".into(),
        ));
    }

    let now = services.now_rfc3339();
    let user_id = services.new_id();
    let org_id = services.new_id();
    let membership_id = services.new_id();
    let display_name = body
        .name
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| email.split('@').next().unwrap_or("User").to_string());
    let org_name = body
        .org_name
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("{display_name}'s Workspace"));
    let org_slug = format!("{}-{}", slugify(&org_name), &org_id[..8]);
    let pw_hash = hash_password(&body.password)?;

    services
        .db
        .execute(
            "INSERT INTO users (id, email, password_hash, name, is_super_admin, timezone_name, activated, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, 1, ?, ?)",
            &[
                DbValue::from(user_id.clone()),
                DbValue::from(email.clone()),
                DbValue::from(pw_hash),
                DbValue::from(display_name),
                DbValue::from(is_first_user),
                DbValue::from(tz_name),
                DbValue::from(now.clone()),
                DbValue::from(now.clone()),
            ],
        )
        .await?;

    // S-8: Atomic tie-breaker preventing two concurrent first-user registrations from both winning is_super_admin
    if is_first_user {
        let demoted = services
            .db
            .execute(
                "UPDATE users SET is_super_admin = 0 \
                 WHERE id = ? AND EXISTS ( \
                   SELECT 1 FROM users u2 \
                   WHERE u2.is_super_admin = 1 AND u2.id < ? AND u2.deleted_at IS NULL \
                 )",
                &[
                    DbValue::from(user_id.clone()),
                    DbValue::from(user_id.clone()),
                ],
            )
            .await?;
        if demoted > 0 {
            is_first_user = false;
        }
    }

    services
        .db
        .execute(
            "INSERT INTO organizations (id, name, slug, created_at, updated_at) VALUES (?, ?, ?, ?, ?)",
            &[
                DbValue::from(org_id.clone()),
                DbValue::from(org_name),
                DbValue::from(org_slug),
                DbValue::from(now.clone()),
                DbValue::from(now.clone()),
            ],
        )
        .await?;

    services
        .db
        .execute(
            "INSERT INTO user_organizations (id, user_id, organization_id, role, created_at) \
             VALUES (?, ?, ?, 'OWNER', ?)",
            &[
                DbValue::from(membership_id),
                DbValue::from(user_id.clone()),
                DbValue::from(org_id.clone()),
                DbValue::from(now),
            ],
        )
        .await?;

    let now_unix = services.now_unix();
    let now_ms = parse_rfc3339_utc(&services.now_rfc3339())
        .map(|dt| dt.timestamp_millis())
        .unwrap_or(now_unix * 1000);
    let token = sign_token(
        &services.config.master_key,
        DOMAIN_SESSION,
        &json!({ "sub": user_id, "email": email, "iat_ms": now_ms }),
        SESSION_TTL_SECS,
        now_unix,
    )?;

    let user_row = services
        .db
        .query_one(
            "SELECT * FROM users WHERE id = ?",
            &[DbValue::from(user_id.clone())],
        )
        .await?
        .ok_or_else(|| AppError::Internal("Failed to load created user".into()))?;
    let org_row = services
        .db
        .query_one(
            "SELECT o.*, 'OWNER' AS role FROM organizations o WHERE o.id = ?",
            &[DbValue::from(org_id.clone())],
        )
        .await?
        .ok_or_else(|| AppError::Internal("Failed to load created org".into()))?;

    let user_dto = UserDto::from_row(&user_row)?;
    let org_dto = OrgDto::from_row(&org_row)?;

    record_audit(
        services,
        Some(&org_id),
        Some(&user_id),
        "auth.register",
        "user",
        Some(&user_id),
        Some(json!({ "is_super_admin": is_first_user })),
    )
    .await;

    let cookie = build_session_cookie(services, &token, SESSION_TTL_SECS);
    Ok(ApiResponse::created(&json!({
        "user": user_dto,
        "org": org_dto,
        "organizations": [org_dto],
        "token": token,
    }))
    .with_header("set-cookie", cookie))
}

#[derive(Deserialize)]
struct LoginReq {
    email: String,
    password: String,
}

// Pre-computed dummy PBKDF2 hash used on unknown-email login to prevent timing enumeration (S-7).
const DUMMY_PBKDF2_HASH: &str =
    "pbkdf2_sha256$10000$AAAAAAAAAAAAAAAAAAAAAA$AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

async fn login(services: &AppServices, req: &ApiRequest) -> Result<ApiResponse, AppError> {
    let body: LoginReq = req.json()?;
    let email = body.email.trim().to_ascii_lowercase();
    enforce_rate_limit(services, req, "auth_login", Some(&email), 15, 300).await?;

    let user_row_opt = services
        .db
        .query_one(
            "SELECT * FROM users WHERE email = ? AND deleted_at IS NULL",
            &[DbValue::from(email)],
        )
        .await?;

    let Some(user_row) = user_row_opt else {
        let _ = verify_password(&body.password, DUMMY_PBKDF2_HASH);
        return Err(AppError::Unauthorized("Invalid email or password".into()));
    };

    let stored_hash = user_row
        .get_str("password_hash")
        .ok_or_else(|| AppError::Unauthorized("Invalid email or password".into()))?;

    if !verify_password(&body.password, &stored_hash) {
        return Err(AppError::Unauthorized("Invalid email or password".into()));
    }

    let user_id = user_row.req_str("id")?;
    let user_email = user_row.req_str("email")?;
    let org_rows = services
        .db
        .query(
            "SELECT o.*, uo.role FROM organizations o \
             JOIN user_organizations uo ON uo.organization_id = o.id \
             WHERE uo.user_id = ? AND uo.disabled = 0 AND o.deleted_at IS NULL \
             ORDER BY uo.created_at ASC",
            &[DbValue::from(user_id.clone())],
        )
        .await?;

    let organizations: Vec<OrgDto> = org_rows
        .iter()
        .filter_map(|r| OrgDto::from_row(r).ok())
        .collect();
    let active_org = organizations
        .first()
        .cloned()
        .ok_or_else(|| AppError::Forbidden("No active workspace for this account".into()))?;

    let now_unix = services.now_unix();
    let now_ms = parse_rfc3339_utc(&services.now_rfc3339())
        .map(|dt| dt.timestamp_millis())
        .unwrap_or(now_unix * 1000);
    let token = sign_token(
        &services.config.master_key,
        DOMAIN_SESSION,
        &json!({ "sub": user_id, "email": user_email, "iat_ms": now_ms }),
        SESSION_TTL_SECS,
        now_unix,
    )?;

    record_audit(
        services,
        Some(&active_org.id),
        Some(&user_id),
        "auth.login",
        "user",
        Some(&user_id),
        None,
    )
    .await;

    let cookie = build_session_cookie(services, &token, SESSION_TTL_SECS);
    Ok(ApiResponse::ok(&json!({
        "user": UserDto::from_row(&user_row)?,
        "org": active_org,
        "organizations": organizations,
        "token": token,
    }))
    .with_header("set-cookie", cookie))
}

async fn logout(services: &AppServices, req: &ApiRequest) -> Result<ApiResponse, AppError> {
    // S-8: Server-side session revocation on logout if a valid session was presented
    if let Ok(ctx) = authenticate_session(services, req).await {
        let now = services.now_rfc3339();
        let _ = services
            .db
            .execute(
                "UPDATE users SET sessions_valid_after = ?, updated_at = ? WHERE id = ?",
                &[
                    DbValue::from(now.clone()),
                    DbValue::from(now),
                    DbValue::from(ctx.user_id),
                ],
            )
            .await;
    }
    let cookie = clear_session_cookie(services);
    Ok(ApiResponse::ok(&json!({ "ok": true })).with_header("set-cookie", cookie))
}

#[derive(Deserialize)]
struct ForgotReq {
    email: String,
}

async fn forgot(services: &AppServices, req: &ApiRequest) -> Result<ApiResponse, AppError> {
    let body: ForgotReq = req.json()?;
    let email = body.email.trim().to_ascii_lowercase();
    enforce_rate_limit(services, req, "auth_forgot", Some(&email), 5, 900).await?;

    let user_opt = services
        .db
        .query_one(
            "SELECT id, email, password_hash FROM users WHERE email = ? AND deleted_at IS NULL",
            &[DbValue::from(email)],
        )
        .await?;

    let mut reset_token_dev: Option<String> = None;
    if let Some(user) = user_opt {
        let user_id = user.req_str("id")?;
        let pwh = user
            .get_str("password_hash")
            .map(|h| sha256_hex(h.as_bytes())[..16].to_string())
            .unwrap_or_default();
        // Signed under DOMAIN_PASSWORD_RESET with password-hash fingerprint (single-use: invalidated on password change)
        let reset_token = sign_token(
            &services.config.master_key,
            DOMAIN_PASSWORD_RESET,
            &json!({ "sub": user_id, "pwh": pwh }),
            RESET_TTL_SECS,
            services.now_unix(),
        )?;

        let explicit_dev_expose = services
            .config
            .env_var("DEV_EXPOSE_TOKENS")
            .or_else(|| services.config.env_var("DEV_EXPOSE_RESET_TOKEN"))
            .map(|v| v.eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        if !services.config.is_production() && explicit_dev_expose {
            reset_token_dev = Some(reset_token);
        }
    }

    if let Some(tok) = reset_token_dev {
        Ok(ApiResponse::ok(&json!({
            "ok": true,
            "reset_token_dev": tok,
        })))
    } else {
        Ok(ApiResponse::ok(&json!({ "ok": true })))
    }
}

#[derive(Deserialize)]
struct ResetReq {
    token: String,
    new_password: String,
}

async fn reset(services: &AppServices, req: &ApiRequest) -> Result<ApiResponse, AppError> {
    enforce_rate_limit(services, req, "auth_reset", None, 10, 900).await?;
    let body: ResetReq = req.json()?;
    if body.new_password.len() < 8 {
        return Err(AppError::BadRequest(
            "New password must be at least 8 characters long".into(),
        ));
    }

    let claims = verify_token(
        &services.config.master_key,
        DOMAIN_PASSWORD_RESET,
        &body.token,
        services.now_unix(),
    )?;
    let user_id = claims
        .get("sub")
        .and_then(|v| v.as_str())
        .ok_or_else(|| AppError::Unauthorized("Invalid reset token".into()))?;
    let iat = claims.get("iat").and_then(|v| v.as_i64()).unwrap_or(0);

    let user = services
        .db
        .query_one(
            "SELECT id, password_hash, sessions_valid_after FROM users WHERE id = ? AND deleted_at IS NULL",
            &[DbValue::from(user_id)],
        )
        .await?
        .ok_or_else(|| AppError::Unauthorized("Invalid or expired reset token".into()))?;

    // Prevent reset token replay after sessions_valid_after or password change
    if let Some(valid_after) = user.get_str("sessions_valid_after") {
        if let Ok(dt) = parse_rfc3339_utc(&valid_after) {
            if iat < dt.timestamp() {
                return Err(AppError::Unauthorized(
                    "Reset token has already been used or invalidated".into(),
                ));
            }
        }
    }
    if let Some(token_pwh) = claims.get("pwh").and_then(|v| v.as_str()) {
        let current_pwh = user
            .get_str("password_hash")
            .map(|h| sha256_hex(h.as_bytes())[..16].to_string())
            .unwrap_or_default();
        use subtle::ConstantTimeEq;
        let eq: bool = token_pwh.as_bytes().ct_eq(current_pwh.as_bytes()).into();
        if !eq {
            return Err(AppError::Unauthorized(
                "Reset token has already been used or invalidated".into(),
            ));
        }
    }

    let pw_hash = hash_password(&body.new_password)?;
    let now = services.now_rfc3339();

    services
        .db
        .execute(
            "UPDATE users SET password_hash = ?, sessions_valid_after = ?, updated_at = ? \
             WHERE id = ? AND deleted_at IS NULL",
            &[
                DbValue::from(pw_hash),
                DbValue::from(now.clone()),
                DbValue::from(now),
                DbValue::from(user_id),
            ],
        )
        .await?;

    record_audit(
        services,
        None,
        Some(user_id),
        "auth.password_reset",
        "user",
        Some(user_id),
        None,
    )
    .await;

    Ok(ApiResponse::ok(&json!({ "ok": true })))
}
