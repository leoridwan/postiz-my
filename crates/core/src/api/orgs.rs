//! User profile, workspace/organization settings, API keys, and RBAC team management.

use crate::api::{record_audit, AuthContext};
use crate::crypto::{
    generate_api_key, generate_opaque_token, hash_password, sha256_hex, verify_password,
};
use crate::domain::{parse_rfc3339_utc, unix_to_rfc3339, validate_timezone, OrgDto, UserDto};
use crate::jobs::AppServices;
use crate::ports::{ApiRequest, ApiResponse, AppError, DbValue};
use crate::security::Role;
use serde::Deserialize;
use serde_json::{json, Value};

pub async fn handle(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
    method: &str,
    path: &str,
) -> Result<ApiResponse, AppError> {
    match (method, path) {
        ("GET", "/api/v1/user/me") => get_me(services, ctx).await,
        ("PUT", "/api/v1/user/profile") => update_profile(services, ctx, req).await,
        ("PUT", "/api/v1/user/password") => change_password(services, ctx, req).await,
        ("POST", "/api/v1/orgs") => create_org(services, ctx, req).await,
        ("PUT", "/api/v1/orgs/current") => update_current_org(services, ctx, req).await,
        ("POST", "/api/v1/orgs/api-key/rotate") => rotate_api_key(services, ctx).await,
        ("GET", "/api/v1/orgs/team") => list_team(services, ctx).await,
        ("POST", "/api/v1/orgs/team/invite") => invite_member(services, ctx, req).await,
        ("POST", "/api/v1/orgs/team/accept") => accept_invitation(services, ctx, req).await,
        _ => {
            if let Some(member_id) = path.strip_prefix("/api/v1/orgs/team/") {
                if !member_id.contains('/') {
                    return match method {
                        "PUT" => update_member(services, ctx, member_id, req).await,
                        "DELETE" => delete_member(services, ctx, member_id).await,
                        _ => Err(AppError::NotFound("Team route not found".into())),
                    };
                }
            }
            Err(AppError::NotFound("User/Org route not found".into()))
        }
    }
}

async fn get_me(services: &AppServices, ctx: &AuthContext) -> Result<ApiResponse, AppError> {
    let user_row = services
        .db
        .query_one(
            "SELECT * FROM users WHERE id = ? AND deleted_at IS NULL",
            &[DbValue::from(ctx.user_id.clone())],
        )
        .await?
        .ok_or_else(|| AppError::Unauthorized("User not found".into()))?;

    let org_rows = services
        .db
        .query(
            "SELECT o.*, uo.role FROM organizations o \
             JOIN user_organizations uo ON uo.organization_id = o.id \
             WHERE uo.user_id = ? AND uo.disabled = 0 AND o.deleted_at IS NULL \
             ORDER BY uo.created_at ASC",
            &[DbValue::from(ctx.user_id.clone())],
        )
        .await?;

    let organizations: Vec<OrgDto> = org_rows
        .iter()
        .filter_map(|r| OrgDto::from_row(r).ok())
        .collect();
    let current_org = organizations
        .iter()
        .find(|o| o.id == ctx.org_id)
        .cloned()
        .ok_or_else(|| AppError::NotFound("Active organization not found".into()))?;

    let unread = services
        .db
        .query_one(
            "SELECT COUNT(*) AS cnt FROM notifications \
             WHERE organization_id = ? AND (user_id IS NULL OR user_id = ?) AND read_at IS NULL",
            &[
                DbValue::from(ctx.org_id.clone()),
                DbValue::from(ctx.user_id.clone()),
            ],
        )
        .await?
        .and_then(|r| r.get_i64("cnt"))
        .unwrap_or(0);

    let streak_days = current_org
        .streak_since
        .as_deref()
        .and_then(|s| parse_rfc3339_utc(s).ok())
        .map(|dt| ((services.now_unix() - dt.timestamp()).max(0) / 86_400) + 1)
        .unwrap_or(0);

    Ok(ApiResponse::ok(&json!({
        "user": UserDto::from_row(&user_row)?,
        "org": current_org,
        "role": ctx.role.as_str(),
        "organizations": organizations,
        "unread_notifications": unread,
        "streak_days": streak_days,
    })))
}

#[derive(Deserialize)]
struct UpdateProfileReq {
    name: Option<String>,
    timezone_name: Option<String>,
    email_prefs: Option<Value>,
}

async fn update_profile(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    let body: UpdateProfileReq = req.json()?;
    if let Some(ref tz) = body.timezone_name {
        validate_timezone(tz)?;
    }

    let now = services.now_rfc3339();
    services
        .db
        .execute(
            "UPDATE users SET \
             name = COALESCE(?, name), \
             timezone_name = COALESCE(?, timezone_name), \
             email_prefs = COALESCE(?, email_prefs), \
             updated_at = ? \
             WHERE id = ?",
            &[
                DbValue::from(body.name.map(|s| s.trim().to_string())),
                DbValue::from(body.timezone_name),
                DbValue::from(body.email_prefs.map(|v| v.to_string())),
                DbValue::from(now),
                DbValue::from(ctx.user_id.clone()),
            ],
        )
        .await?;

    let row = services
        .db
        .query_one(
            "SELECT * FROM users WHERE id = ?",
            &[DbValue::from(ctx.user_id.clone())],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("User not found".into()))?;

    Ok(ApiResponse::ok(
        &json!({ "user": UserDto::from_row(&row)? }),
    ))
}

#[derive(Deserialize)]
struct ChangePasswordReq {
    current_password: String,
    new_password: String,
}

async fn change_password(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    let body: ChangePasswordReq = req.json()?;
    if body.new_password.len() < 8 {
        return Err(AppError::BadRequest(
            "New password must be at least 8 characters long".into(),
        ));
    }

    let user = services
        .db
        .query_one(
            "SELECT password_hash FROM users WHERE id = ?",
            &[DbValue::from(ctx.user_id.clone())],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("User not found".into()))?;

    let existing_hash = user
        .get_str("password_hash")
        .ok_or_else(|| AppError::BadRequest("Password not set for this account".into()))?;

    if !verify_password(&body.current_password, &existing_hash) {
        return Err(AppError::Unauthorized(
            "Current password is incorrect".into(),
        ));
    }

    let new_hash = hash_password(&body.new_password)?;
    let now = services.now_rfc3339();
    services
        .db
        .execute(
            "UPDATE users SET password_hash = ?, sessions_valid_after = ?, updated_at = ? WHERE id = ?",
            &[
                DbValue::from(new_hash),
                DbValue::from(now.clone()),
                DbValue::from(now),
                DbValue::from(ctx.user_id.clone()),
            ],
        )
        .await?;

    record_audit(
        services,
        Some(&ctx.org_id),
        Some(&ctx.user_id),
        "user.password_changed",
        "user",
        Some(&ctx.user_id),
        None,
    )
    .await;

    Ok(ApiResponse::ok(&json!({ "ok": true })))
}

#[derive(Deserialize)]
struct CreateOrgReq {
    name: String,
    description: Option<String>,
}

async fn create_org(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    let body: CreateOrgReq = req.json()?;
    let name = body.name.trim().to_string();
    if name.is_empty() || name.len() > 120 {
        return Err(AppError::BadRequest(
            "Workspace name must be 1..120 characters".into(),
        ));
    }

    let now = services.now_rfc3339();
    let org_id = services.new_id();
    let membership_id = services.new_id();
    let slug_base: String = name
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let slug = format!("{}-{}", slug_base.trim_matches('-'), &org_id[..8]);

    services
        .db
        .execute(
            "INSERT INTO organizations (id, name, slug, description, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?)",
            &[
                DbValue::from(org_id.clone()),
                DbValue::from(name),
                DbValue::from(slug),
                DbValue::from(body.description),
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
                DbValue::from(ctx.user_id.clone()),
                DbValue::from(org_id.clone()),
                DbValue::from(now),
            ],
        )
        .await?;

    let row = services
        .db
        .query_one(
            "SELECT o.*, 'OWNER' AS role FROM organizations o WHERE o.id = ?",
            &[DbValue::from(org_id.clone())],
        )
        .await?
        .ok_or_else(|| AppError::Internal("Failed to load org".into()))?;

    Ok(ApiResponse::created(
        &json!({ "org": OrgDto::from_row(&row)? }),
    ))
}

#[derive(Deserialize)]
struct UpdateOrgReq {
    name: Option<String>,
    description: Option<String>,
    shortlink_mode: Option<String>,
    default_utm: Option<Value>,
}

async fn update_current_org(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_manage_org() {
        return Err(AppError::Forbidden("ADMIN or OWNER role required".into()));
    }
    let body: UpdateOrgReq = req.json()?;
    if let Some(ref mode) = body.shortlink_mode {
        if !matches!(mode.as_str(), "ASK" | "YES" | "NO") {
            return Err(AppError::BadRequest(
                "shortlink_mode must be ASK, YES, or NO".into(),
            ));
        }
    }

    let now = services.now_rfc3339();
    services
        .db
        .execute(
            "UPDATE organizations SET \
             name = COALESCE(?, name), \
             description = COALESCE(?, description), \
             shortlink_mode = COALESCE(?, shortlink_mode), \
             default_utm_json = COALESCE(?, default_utm_json), \
             updated_at = ? \
             WHERE id = ?",
            &[
                DbValue::from(body.name.map(|s| s.trim().to_string())),
                DbValue::from(body.description),
                DbValue::from(body.shortlink_mode),
                DbValue::from(body.default_utm.map(|v| v.to_string())),
                DbValue::from(now),
                DbValue::from(ctx.org_id.clone()),
            ],
        )
        .await?;

    let row = services
        .db
        .query_one(
            "SELECT o.*, ? AS role FROM organizations o WHERE o.id = ?",
            &[
                DbValue::from(ctx.role.as_str()),
                DbValue::from(ctx.org_id.clone()),
            ],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("Organization not found".into()))?;

    Ok(ApiResponse::ok(&json!({ "org": OrgDto::from_row(&row)? })))
}

async fn rotate_api_key(
    services: &AppServices,
    ctx: &AuthContext,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_manage_org() {
        return Err(AppError::Forbidden(
            "ADMIN or OWNER role required to rotate API keys".into(),
        ));
    }

    let (plaintext, prefix, hash) = generate_api_key()?;
    let now = services.now_rfc3339();

    services
        .db
        .execute(
            "UPDATE organizations SET api_key_hash = ?, api_key_prefix = ?, updated_at = ? WHERE id = ?",
            &[
                DbValue::from(hash),
                DbValue::from(prefix.clone()),
                DbValue::from(now),
                DbValue::from(ctx.org_id.clone()),
            ],
        )
        .await?;

    record_audit(
        services,
        Some(&ctx.org_id),
        Some(&ctx.user_id),
        "org.api_key_rotated",
        "organization",
        Some(&ctx.org_id),
        Some(json!({ "prefix": prefix })),
    )
    .await;

    Ok(ApiResponse::ok(&json!({
        "api_key": plaintext,
        "prefix": prefix,
    })))
}

async fn list_team(services: &AppServices, ctx: &AuthContext) -> Result<ApiResponse, AppError> {
    let member_rows = services
        .db
        .query(
            "SELECT uo.id, uo.user_id, uo.role, uo.customer_ids_json, uo.disabled, uo.created_at, \
                    u.email, u.name, u.avatar_url \
             FROM user_organizations uo \
             JOIN users u ON u.id = uo.user_id \
             WHERE uo.organization_id = ? AND u.deleted_at IS NULL \
             ORDER BY uo.created_at ASC",
            &[DbValue::from(ctx.org_id.clone())],
        )
        .await?;

    let members: Vec<Value> = member_rows
        .into_iter()
        .map(|r| {
            let customer_ids: Option<Vec<String>> = r
                .get_str("customer_ids_json")
                .and_then(|s| serde_json::from_str(&s).ok());
            json!({
                "id": r.get_str("id"),
                "user_id": r.get_str("user_id"),
                "email": r.get_str("email"),
                "name": r.get_str("name"),
                "avatar_url": r.get_str("avatar_url"),
                "role": r.get_str("role"),
                "customer_ids": customer_ids,
                "disabled": r.get_bool("disabled"),
                "created_at": r.get_str("created_at"),
            })
        })
        .collect();

    let inv_rows = services
        .db
        .query(
            "SELECT id, email, role, expires_at, created_at FROM org_invitations \
             WHERE organization_id = ? AND accepted_at IS NULL \
             ORDER BY created_at DESC",
            &[DbValue::from(ctx.org_id.clone())],
        )
        .await?;

    let invitations: Vec<Value> = inv_rows
        .into_iter()
        .map(|r| {
            json!({
                "id": r.get_str("id"),
                "email": r.get_str("email"),
                "role": r.get_str("role"),
                "expires_at": r.get_str("expires_at"),
                "created_at": r.get_str("created_at"),
            })
        })
        .collect();

    Ok(ApiResponse::ok(&json!({
        "members": members,
        "invitations": invitations,
    })))
}

#[derive(Deserialize)]
struct InviteReq {
    email: String,
    role: String,
    #[allow(dead_code)]
    customer_ids: Option<Vec<String>>,
}

async fn invite_member(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_manage_team() {
        return Err(AppError::Forbidden(
            "ADMIN or OWNER role required to invite members".into(),
        ));
    }
    let body: InviteReq = req.json()?;
    let target_role = Role::parse(&body.role)?;
    if !Role::can_assign_role(ctx.role, target_role) {
        return Err(AppError::Forbidden(
            "You cannot invite a member with a role higher than your permissions allow".into(),
        ));
    }

    let email = body.email.trim().to_ascii_lowercase();
    if !email.contains('@') {
        return Err(AppError::BadRequest("Invalid email address".into()));
    }

    // S-4: Validate and persist client-scoped ACLs (`customer_ids`) on org invitations
    let customer_ids_json: Option<String> = match body.customer_ids {
        Some(ref cids) if !cids.is_empty() => {
            let mut valid = Vec::with_capacity(cids.len());
            for cid in cids {
                let exists = services
                    .db
                    .query_one(
                        "SELECT id FROM customers WHERE id = ? AND organization_id = ? AND deleted_at IS NULL",
                        &[DbValue::from(cid.clone()), DbValue::from(ctx.org_id.clone())],
                    )
                    .await?;
                if exists.is_none() {
                    return Err(AppError::NotFound(format!(
                        "Customer '{cid}' not found in workspace"
                    )));
                }
                valid.push(cid.clone());
            }
            Some(serde_json::to_string(&valid).unwrap_or_else(|_| "[]".into()))
        }
        _ => None,
    };

    let invite_token = generate_opaque_token(32)?;
    let token_hash = sha256_hex(invite_token.as_bytes());
    let id = services.new_id();
    let now = services.now_rfc3339();
    let expires_at = unix_to_rfc3339(services.now_unix() + 7 * 86_400);

    services
        .db
        .execute(
            "INSERT INTO org_invitations (id, organization_id, email, role, customer_ids_json, token_hash, invited_by, expires_at, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            &[
                DbValue::from(id.clone()),
                DbValue::from(ctx.org_id.clone()),
                DbValue::from(email.clone()),
                DbValue::from(target_role.as_str()),
                DbValue::from(customer_ids_json),
                DbValue::from(token_hash),
                DbValue::from(ctx.user_id.clone()),
                DbValue::from(expires_at.clone()),
                DbValue::from(now.clone()),
            ],
        )
        .await?;

    record_audit(
        services,
        Some(&ctx.org_id),
        Some(&ctx.user_id),
        "org.team_invited",
        "org_invitation",
        Some(&id),
        Some(json!({ "email": email, "role": target_role.as_str() })),
    )
    .await;

    Ok(ApiResponse::created(&json!({
        "invitation": {
            "id": id,
            "email": email,
            "role": target_role.as_str(),
            "expires_at": expires_at,
            "created_at": now,
        },
        "invite_token": invite_token,
    })))
}

#[derive(Deserialize)]
struct AcceptInviteReq {
    token: String,
}

async fn accept_invitation(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    let body: AcceptInviteReq = req.json()?;
    let token_hash = sha256_hex(body.token.trim().as_bytes());
    let now = services.now_rfc3339();

    let inv = services
        .db
        .query_one(
            "SELECT * FROM org_invitations WHERE token_hash = ? AND accepted_at IS NULL",
            &[DbValue::from(token_hash)],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("Invitation not found or already accepted".into()))?;

    let expires_at = inv.req_str("expires_at")?;
    if let Ok(exp_dt) = parse_rfc3339_utc(&expires_at) {
        if services.now_unix() > exp_dt.timestamp() {
            return Err(AppError::BadRequest("Invitation has expired".into()));
        }
    }

    // H-4: Verify invited email matches authenticated user email (case-insensitive)
    let invited_email = inv.req_str("email")?;
    if !invited_email.eq_ignore_ascii_case(&ctx.email) {
        return Err(AppError::Forbidden(
            "This invitation was issued for a different email address".into(),
        ));
    }

    let org_id = inv.req_str("organization_id")?;
    let role = inv.req_str("role")?;
    let inv_id = inv.req_str("id")?;
    let customer_ids_json = inv.get_str("customer_ids_json");

    // H-4: Atomically claim the invitation before creating membership (prevents TOCTOU race)
    let claimed = services
        .db
        .execute(
            "UPDATE org_invitations SET accepted_at = ? WHERE id = ? AND accepted_at IS NULL",
            &[DbValue::from(now.clone()), DbValue::from(inv_id)],
        )
        .await?;
    if claimed == 0 {
        return Err(AppError::Conflict(
            "Invitation has already been accepted".into(),
        ));
    }

    let membership_id = services.new_id();
    services
        .db
        .execute(
            "INSERT INTO user_organizations (id, user_id, organization_id, role, customer_ids_json, disabled, created_at) \
             VALUES (?, ?, ?, ?, ?, 0, ?) \
             ON CONFLICT(user_id, organization_id) DO UPDATE SET role = excluded.role, customer_ids_json = excluded.customer_ids_json, disabled = 0",
            &[
                DbValue::from(membership_id),
                DbValue::from(ctx.user_id.clone()),
                DbValue::from(org_id.clone()),
                DbValue::from(role.clone()),
                DbValue::from(customer_ids_json),
                DbValue::from(now),
            ],
        )
        .await?;

    let org_row = services
        .db
        .query_one(
            "SELECT o.*, ? AS role FROM organizations o WHERE o.id = ?",
            &[DbValue::from(role), DbValue::from(org_id)],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("Organization not found".into()))?;

    Ok(ApiResponse::ok(
        &json!({ "org": OrgDto::from_row(&org_row)? }),
    ))
}

#[derive(Deserialize)]
struct UpdateMemberReq {
    role: Option<String>,
    customer_ids: Option<Option<Vec<String>>>,
    disabled: Option<bool>,
}

async fn update_member(
    services: &AppServices,
    ctx: &AuthContext,
    member_id: &str,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_manage_team() {
        return Err(AppError::Forbidden("ADMIN or OWNER role required".into()));
    }
    let body: UpdateMemberReq = req.json()?;

    let existing = services
        .db
        .query_one(
            "SELECT * FROM user_organizations WHERE id = ? AND organization_id = ?",
            &[DbValue::from(member_id), DbValue::from(ctx.org_id.clone())],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("Team member not found".into()))?;

    let existing_role = Role::parse(&existing.req_str("role")?)?;
    let new_role = match &body.role {
        Some(r) => Role::parse(r)?,
        None => existing_role,
    };

    if !Role::can_modify_member(ctx.role, existing_role, new_role) {
        return Err(AppError::Forbidden(
            "Insufficient privileges to modify this member or assign that role".into(),
        ));
    }

    let customer_ids_json = match &body.customer_ids {
        Some(Some(ids)) => Some(serde_json::to_string(ids).unwrap_or_else(|_| "[]".into())),
        Some(None) => None,
        None => existing.get_str("customer_ids_json"),
    };
    let disabled = body
        .disabled
        .unwrap_or_else(|| existing.get_bool("disabled"));

    // L-1: Prevent demoting or disabling the last active OWNER of an organization
    if existing_role == Role::Owner
        && !existing.get_bool("disabled")
        && (new_role != Role::Owner || disabled)
    {
        let owner_count = services
            .db
            .query_one(
                "SELECT COUNT(*) AS cnt FROM user_organizations \
                 WHERE organization_id = ? AND role = 'OWNER' AND disabled = 0",
                &[DbValue::from(ctx.org_id.clone())],
            )
            .await?
            .and_then(|r| r.get_i64("cnt"))
            .unwrap_or(0);
        if owner_count <= 1 {
            return Err(AppError::BadRequest(
                "Cannot demote or disable the last OWNER of a workspace".into(),
            ));
        }
    }

    services
        .db
        .execute(
            "UPDATE user_organizations SET role = ?, customer_ids_json = ?, disabled = ? \
             WHERE id = ? AND organization_id = ?",
            &[
                DbValue::from(new_role.as_str()),
                DbValue::from(customer_ids_json.clone()),
                DbValue::from(disabled),
                DbValue::from(member_id),
                DbValue::from(ctx.org_id.clone()),
            ],
        )
        .await?;

    record_audit(
        services,
        Some(&ctx.org_id),
        Some(&ctx.user_id),
        "org.member_updated",
        "user_organization",
        Some(member_id),
        Some(json!({ "role": new_role.as_str(), "disabled": disabled })),
    )
    .await;

    Ok(ApiResponse::ok(&json!({
        "member": {
            "id": member_id,
            "user_id": existing.get_str("user_id"),
            "role": new_role.as_str(),
            "customer_ids": customer_ids_json.and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok()),
            "disabled": disabled,
        }
    })))
}

async fn delete_member(
    services: &AppServices,
    ctx: &AuthContext,
    member_id: &str,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_manage_team() {
        return Err(AppError::Forbidden("ADMIN or OWNER role required".into()));
    }

    let existing = services
        .db
        .query_one(
            "SELECT * FROM user_organizations WHERE id = ? AND organization_id = ?",
            &[DbValue::from(member_id), DbValue::from(ctx.org_id.clone())],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("Team member not found".into()))?;

    let existing_role = Role::parse(&existing.req_str("role")?)?;
    if !Role::can_modify_member(ctx.role, existing_role, existing_role) {
        return Err(AppError::Forbidden(
            "Insufficient privileges to remove this member".into(),
        ));
    }

    // Prevent removing the last OWNER of an organization
    if existing_role == Role::Owner {
        let owner_count = services
            .db
            .query_one(
                "SELECT COUNT(*) AS cnt FROM user_organizations \
                 WHERE organization_id = ? AND role = 'OWNER' AND disabled = 0",
                &[DbValue::from(ctx.org_id.clone())],
            )
            .await?
            .and_then(|r| r.get_i64("cnt"))
            .unwrap_or(0);
        if owner_count <= 1 {
            return Err(AppError::BadRequest(
                "Cannot remove the last OWNER of a workspace".into(),
            ));
        }
    }

    services
        .db
        .execute(
            "DELETE FROM user_organizations WHERE id = ? AND organization_id = ?",
            &[DbValue::from(member_id), DbValue::from(ctx.org_id.clone())],
        )
        .await?;

    Ok(ApiResponse::ok(&json!({ "ok": true })))
}
