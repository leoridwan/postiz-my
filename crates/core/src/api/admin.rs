//! Health checks, Admin Ops Inspector, Manual Scheduler Trigger, and Public REST API v1.

use crate::api::{analytics, integrations, media, posts, AuthContext};
use crate::domain::OrgDto;
use crate::jobs::{run_scheduler_tick, AppServices};
use crate::ports::{ApiRequest, ApiResponse, AppError, DbValue};
use serde_json::{json, Value};

pub async fn healthz(services: &AppServices) -> Result<ApiResponse, AppError> {
    Ok(ApiResponse::ok(&json!({
        "status": "ok",
        "version": env!("CARGO_PKG_VERSION"),
        "license": "AGPL-3.0-only",
        "source_repo": services.config.source_repo_url,
    })))
}

pub async fn readyz(services: &AppServices) -> Result<ApiResponse, AppError> {
    services.db.ping().await?;
    Ok(ApiResponse::ok(&json!({
        "status": "ready",
        "db": "ok",
    })))
}

pub async fn handle_admin(
    services: &AppServices,
    ctx: &AuthContext,
    _req: &ApiRequest,
    method: &str,
    path: &str,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_manage_org() && !ctx.is_super_admin {
        return Err(AppError::Forbidden("ADMIN or OWNER role required".into()));
    }

    match (method, path) {
        ("GET", "/api/v1/admin/overview") => admin_overview(services, ctx).await,
        ("POST", "/api/v1/admin/scheduler/tick") => {
            if !ctx.is_super_admin {
                return Err(AppError::Forbidden(
                    "SuperAdmin privileges required to trigger global scheduler".into(),
                ));
            }
            let report = run_scheduler_tick(services).await?;
            Ok(ApiResponse::ok(&report))
        }
        _ => Err(AppError::NotFound("Admin route not found".into())),
    }
}

async fn admin_overview(
    services: &AppServices,
    ctx: &AuthContext,
) -> Result<ApiResponse, AppError> {
    let counts = if ctx.is_super_admin {
        services
            .db
            .query_one(
                "SELECT \
                   (SELECT COUNT(*) FROM integrations WHERE organization_id = ? AND deleted_at IS NULL) AS channels, \
                   (SELECT COUNT(*) FROM integrations WHERE organization_id = ? AND deleted_at IS NULL AND refresh_needed = 1) AS channels_need_refresh, \
                   (SELECT COUNT(*) FROM posts WHERE organization_id = ? AND deleted_at IS NULL AND state = 'QUEUE') AS queued_posts, \
                   (SELECT COUNT(*) FROM posts WHERE organization_id = ? AND deleted_at IS NULL AND state = 'PUBLISHED') AS published_posts, \
                   (SELECT COUNT(*) FROM posts WHERE organization_id = ? AND deleted_at IS NULL AND state IN ('ERROR', 'UNCONFIRMED')) AS failed_posts, \
                   (SELECT COUNT(*) FROM posts WHERE organization_id = ? AND deleted_at IS NULL AND state = 'PENDING_APPROVAL') AS pending_approval, \
                   (SELECT COUNT(*) FROM media WHERE organization_id = ? AND deleted_at IS NULL) AS media_count, \
                   (SELECT COUNT(*) FROM job_queue WHERE status = 'pending') AS pending_jobs, \
                   (SELECT COUNT(*) FROM job_queue WHERE status = 'failed') AS failed_jobs",
                &[
                    DbValue::from(ctx.org_id.clone()),
                    DbValue::from(ctx.org_id.clone()),
                    DbValue::from(ctx.org_id.clone()),
                    DbValue::from(ctx.org_id.clone()),
                    DbValue::from(ctx.org_id.clone()),
                    DbValue::from(ctx.org_id.clone()),
                    DbValue::from(ctx.org_id.clone()),
                ],
            )
            .await?
    } else {
        services
            .db
            .query_one(
                "SELECT \
                   (SELECT COUNT(*) FROM integrations WHERE organization_id = ? AND deleted_at IS NULL) AS channels, \
                   (SELECT COUNT(*) FROM integrations WHERE organization_id = ? AND deleted_at IS NULL AND refresh_needed = 1) AS channels_need_refresh, \
                   (SELECT COUNT(*) FROM posts WHERE organization_id = ? AND deleted_at IS NULL AND state = 'QUEUE') AS queued_posts, \
                   (SELECT COUNT(*) FROM posts WHERE organization_id = ? AND deleted_at IS NULL AND state = 'PUBLISHED') AS published_posts, \
                   (SELECT COUNT(*) FROM posts WHERE organization_id = ? AND deleted_at IS NULL AND state IN ('ERROR', 'UNCONFIRMED')) AS failed_posts, \
                   (SELECT COUNT(*) FROM posts WHERE organization_id = ? AND deleted_at IS NULL AND state = 'PENDING_APPROVAL') AS pending_approval, \
                   (SELECT COUNT(*) FROM media WHERE organization_id = ? AND deleted_at IS NULL) AS media_count, \
                   (SELECT COUNT(*) FROM job_queue WHERE organization_id = ? AND status = 'pending') AS pending_jobs, \
                   (SELECT COUNT(*) FROM job_queue WHERE organization_id = ? AND status = 'failed') AS failed_jobs",
                &[
                    DbValue::from(ctx.org_id.clone()),
                    DbValue::from(ctx.org_id.clone()),
                    DbValue::from(ctx.org_id.clone()),
                    DbValue::from(ctx.org_id.clone()),
                    DbValue::from(ctx.org_id.clone()),
                    DbValue::from(ctx.org_id.clone()),
                    DbValue::from(ctx.org_id.clone()),
                    DbValue::from(ctx.org_id.clone()),
                    DbValue::from(ctx.org_id.clone()),
                ],
            )
            .await?
    };

    let stats = if let Some(c) = counts {
        json!({
            "channels": c.get_i64("channels").unwrap_or(0),
            "channels_need_refresh": c.get_i64("channels_need_refresh").unwrap_or(0),
            "queued_posts": c.get_i64("queued_posts").unwrap_or(0),
            "published_posts": c.get_i64("published_posts").unwrap_or(0),
            "failed_posts": c.get_i64("failed_posts").unwrap_or(0),
            "pending_approval": c.get_i64("pending_approval").unwrap_or(0),
            "media_count": c.get_i64("media_count").unwrap_or(0),
            "pending_jobs": c.get_i64("pending_jobs").unwrap_or(0),
            "failed_jobs": c.get_i64("failed_jobs").unwrap_or(0),
        })
    } else {
        json!({})
    };

    let attempt_rows = services
        .db
        .query(
            "SELECT * FROM post_execution_attempts WHERE organization_id = ? ORDER BY started_at DESC LIMIT 30",
            &[DbValue::from(ctx.org_id.clone())],
        )
        .await?;
    let recent_attempts: Vec<Value> = attempt_rows
        .into_iter()
        .map(|r| {
            json!({
                "id": r.get_str("id"),
                "post_id": r.get_str("post_id"),
                "attempt_no": r.get_i64("attempt_no"),
                "started_at": r.get_str("started_at"),
                "finished_at": r.get_str("finished_at"),
                "outcome": r.get_str("outcome"),
                "error_code": r.get_str("error_code"),
                "provider_message": r.get_str("provider_message"),
                "remediation_hint": r.get_str("remediation_hint"),
            })
        })
        .collect();

    let job_rows = if ctx.is_super_admin {
        services
            .db
            .query(
                "SELECT id, job_type, status, run_at, attempts, max_attempts, last_error, created_at \
                 FROM job_queue ORDER BY created_at DESC LIMIT 30",
                &[],
            )
            .await?
    } else {
        services
            .db
            .query(
                "SELECT id, job_type, status, run_at, attempts, max_attempts, last_error, created_at \
                 FROM job_queue WHERE organization_id = ? ORDER BY created_at DESC LIMIT 30",
                &[DbValue::from(ctx.org_id.clone())],
            )
            .await?
    };
    let recent_jobs: Vec<Value> = job_rows
        .into_iter()
        .map(|r| {
            json!({
                "id": r.get_str("id"),
                "job_type": r.get_str("job_type"),
                "status": r.get_str("status"),
                "run_at": r.get_str("run_at"),
                "attempts": r.get_i64("attempts"),
                "max_attempts": r.get_i64("max_attempts"),
                "last_error": r.get_str("last_error"),
                "created_at": r.get_str("created_at"),
            })
        })
        .collect();

    let audit_rows = services
        .db
        .query(
            "SELECT id, actor_user_id, action, target_type, target_id, metadata_json, created_at \
             FROM audit_logs WHERE organization_id = ? ORDER BY created_at DESC LIMIT 50",
            &[DbValue::from(ctx.org_id.clone())],
        )
        .await?;
    let recent_audit_logs: Vec<Value> = audit_rows
        .into_iter()
        .map(|r| {
            json!({
                "id": r.get_str("id"),
                "actor_user_id": r.get_str("actor_user_id"),
                "action": r.get_str("action"),
                "target_type": r.get_str("target_type"),
                "target_id": r.get_str("target_id"),
                "metadata": r.get_str("metadata_json").and_then(|s| serde_json::from_str::<Value>(&s).ok()),
                "created_at": r.get_str("created_at"),
            })
        })
        .collect();

    Ok(ApiResponse::ok(&json!({
        "stats": stats,
        "recent_attempts": recent_attempts,
        "recent_jobs": recent_jobs,
        "recent_audit_logs": recent_audit_logs,
    })))
}

/// Public REST API v1 (`/public/v1/*`) authenticated via organization API key.
pub async fn handle_public_v1(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
    method: &str,
    path: &str,
) -> Result<ApiResponse, AppError> {
    match (method, path) {
        ("GET", "/public/v1/me") => {
            let org_row = services
                .db
                .query_one(
                    "SELECT o.*, 'API' AS role FROM organizations o WHERE o.id = ?",
                    &[DbValue::from(ctx.org_id.clone())],
                )
                .await?
                .ok_or_else(|| AppError::NotFound("Organization not found".into()))?;
            Ok(ApiResponse::ok(&json!({
                "org": OrgDto::from_row(&org_row)?,
                "api_version": "v1",
            })))
        }
        ("GET", "/public/v1/integrations") => integrations::list_integrations(services, ctx).await,
        ("GET", "/public/v1/posts") => posts::list_posts(services, ctx, req).await,
        ("POST", "/public/v1/posts") => posts::create_posts(services, ctx, req).await,
        ("GET", "/public/v1/find-slot") => posts::find_slot(services, ctx, req).await,
        ("GET", "/public/v1/media") => media::list_media(services, ctx, req).await,
        ("POST", "/public/v1/upload") | ("POST", "/public/v1/media/upload") => {
            media::upload_media(services, ctx, req).await
        }
        ("POST", "/public/v1/upload-and-schedule")
        | ("POST", "/public/v1/media/upload-and-schedule") => {
            media::upload_and_schedule(services, ctx, req).await
        }
        ("POST", "/public/v1/media/multipart/init") => {
            media::multipart_init(services, ctx, req).await
        }
        ("POST", "/public/v1/media/from-url") => {
            media::import_media_from_url(services, ctx, req).await
        }
        ("GET", "/public/v1/analytics/overview") => analytics::overview(services, ctx, req).await,
        _ => {
            if let Some(rest) = path.strip_prefix("/public/v1/media/multipart/") {
                return media::handle_multipart_subroute(services, ctx, req, method, rest).await;
            }
            if let Some(rest) = path.strip_prefix("/public/v1/posts/") {
                if let Some(id) = rest.strip_suffix("/publish-now") {
                    if method == "POST" && !id.contains('/') {
                        return posts::publish_now(services, ctx, id).await;
                    }
                }
                if method == "DELETE" && !rest.contains('/') {
                    return posts::delete_post(services, ctx, rest, req).await;
                }
            }
            Err(AppError::NotFound(format!(
                "Public API v1 route {method} {path} not found"
            )))
        }
    }
}
