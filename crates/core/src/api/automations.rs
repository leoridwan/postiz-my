//! Webhooks, RSS AutoPost, Comment-to-DM Automations, and Engagement Plugs
//! (`/api/v1/webhooks*`, `/api/v1/autoposts*`, `/api/v1/automations*`, `/api/v1/plugs*`).

use crate::api::AuthContext;
use crate::crypto::encrypt_secret;
use crate::domain::{parse_feed_xml, WebhookDto};
use crate::jobs::{process_deliver_webhook, process_poll_autopost, AppServices};
use crate::ports::{ApiRequest, ApiResponse, AppError, DbValue, HttpMethod, HttpRequest};
use crate::security::validate_outbound_url;
use serde::Deserialize;
use serde_json::{json, Value};

pub async fn handle(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
    method: &str,
    path: &str,
) -> Result<ApiResponse, AppError> {
    // Webhooks
    if path == "/api/v1/webhooks" {
        return match method {
            "GET" => list_webhooks(services, ctx).await,
            "POST" => create_webhook(services, ctx, req).await,
            _ => Err(AppError::NotFound("Webhooks route not found".into())),
        };
    }
    if let Some(rest) = path.strip_prefix("/api/v1/webhooks/") {
        if let Some((id, sub)) = rest.split_once('/') {
            return match (method, sub) {
                ("POST", "test") => test_webhook(services, ctx, id).await,
                ("GET", "deliveries") => list_webhook_deliveries(services, ctx, id).await,
                _ => Err(AppError::NotFound("Webhook action not found".into())),
            };
        } else if !rest.is_empty() {
            return match method {
                "PUT" => update_webhook(services, ctx, rest, req).await,
                "DELETE" => delete_webhook(services, ctx, rest).await,
                _ => Err(AppError::NotFound("Webhook route not found".into())),
            };
        }
    }

    // RSS AutoPosts
    if path == "/api/v1/autoposts" {
        return match method {
            "GET" => list_autoposts(services, ctx).await,
            "POST" => create_autopost(services, ctx, req).await,
            _ => Err(AppError::NotFound("AutoPosts route not found".into())),
        };
    }
    if path == "/api/v1/autoposts/test" && method == "POST" {
        return test_autopost_feed(services, ctx, req).await;
    }
    if let Some(rest) = path.strip_prefix("/api/v1/autoposts/") {
        if let Some(id) = rest.strip_suffix("/run") {
            if method == "POST" && !id.contains('/') {
                return run_autopost_now(services, ctx, id).await;
            }
        } else if !rest.contains('/') {
            return match method {
                "PUT" => update_autopost(services, ctx, rest, req).await,
                "DELETE" => delete_autopost(services, ctx, rest).await,
                _ => Err(AppError::NotFound("AutoPost route not found".into())),
            };
        }
    }

    // Comment-to-DM Automations
    if path == "/api/v1/automations" {
        return match method {
            "GET" => list_automations(services, ctx).await,
            "POST" => create_automation(services, ctx, req).await,
            _ => Err(AppError::NotFound("Automations route not found".into())),
        };
    }
    if let Some(rest) = path.strip_prefix("/api/v1/automations/") {
        if let Some(id) = rest.strip_suffix("/runs") {
            if method == "GET" && !id.contains('/') {
                return list_automation_runs(services, ctx, id).await;
            }
        } else if !rest.contains('/') {
            return match method {
                "PUT" => update_automation(services, ctx, rest, req).await,
                "DELETE" => delete_automation(services, ctx, rest).await,
                _ => Err(AppError::NotFound("Automation route not found".into())),
            };
        }
    }

    // Plugs
    if path == "/api/v1/plugs" {
        return match method {
            "GET" => list_plugs(services, ctx).await,
            "POST" => create_plug(services, ctx, req).await,
            _ => Err(AppError::NotFound("Plugs route not found".into())),
        };
    }
    if let Some(id) = path.strip_prefix("/api/v1/plugs/") {
        if !id.contains('/') {
            return match method {
                "PUT" => update_plug(services, ctx, id, req).await,
                "DELETE" => delete_plug(services, ctx, id).await,
                _ => Err(AppError::NotFound("Plug route not found".into())),
            };
        }
    }

    Err(AppError::NotFound("Automations route not found".into()))
}

// =============================================================================
// Webhooks
// =============================================================================

async fn list_webhooks(services: &AppServices, ctx: &AuthContext) -> Result<ApiResponse, AppError> {
    let rows = services
        .db
        .query(
            "SELECT * FROM webhooks WHERE organization_id = ? AND deleted_at IS NULL ORDER BY created_at DESC",
            &[DbValue::from(ctx.org_id.clone())],
        )
        .await?;
    let webhooks: Vec<WebhookDto> = rows
        .iter()
        .filter_map(|r| WebhookDto::from_row(r).ok())
        .collect();
    Ok(ApiResponse::ok(&json!({ "webhooks": webhooks })))
}

#[derive(Deserialize)]
struct WebhookReq {
    name: String,
    url: String,
    secret: Option<String>,
    #[serde(default = "default_events")]
    events: Vec<String>,
    integration_ids: Option<Vec<String>>,
    #[serde(default = "default_true")]
    active: bool,
}
fn default_events() -> Vec<String> {
    vec!["post.published".into(), "post.failed".into()]
}
fn default_true() -> bool {
    true
}

/// Verify all referenced integration IDs belong to `ctx.org_id` and pass customer ACL.
async fn verify_integrations_in_org(
    services: &AppServices,
    ctx: &AuthContext,
    ids: &[String],
) -> Result<(), AppError> {
    for iid in ids {
        let row = services
            .db
            .query_one(
                "SELECT id, customer_id FROM integrations WHERE id = ? AND organization_id = ? AND deleted_at IS NULL",
                &[DbValue::from(iid.clone()), DbValue::from(ctx.org_id.clone())],
            )
            .await?
            .ok_or_else(|| AppError::NotFound(format!("Integration '{iid}' not found in workspace")))?;
        ctx.require_customer_access(row.get_str("customer_id").as_deref())?;
    }
    Ok(())
}

async fn create_webhook(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_manage_webhooks() {
        return Err(AppError::Forbidden("ADMIN or OWNER role required".into()));
    }
    let body: WebhookReq = req.json()?;
    validate_outbound_url(&body.url, !services.config.is_production())?;
    if let Some(ref iids) = body.integration_ids {
        verify_integrations_in_org(services, ctx, iids).await?;
    }

    let id = services.new_id();
    let now = services.now_rfc3339();
    let secret_enc = match body.secret.as_deref() {
        Some(s) if !s.trim().is_empty() => {
            Some(encrypt_secret(&services.config.master_key, s.trim())?)
        }
        _ => None,
    };

    services
        .db
        .execute(
            "INSERT INTO webhooks (id, organization_id, name, url, secret_enc, events_json, integration_ids_json, active, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            &[
                DbValue::from(id.clone()),
                DbValue::from(ctx.org_id.clone()),
                DbValue::from(body.name.trim()),
                DbValue::from(body.url.trim()),
                DbValue::from(secret_enc),
                DbValue::from(serde_json::to_string(&body.events).unwrap_or_else(|_| "[]".into())),
                DbValue::from(body.integration_ids.map(|v| serde_json::to_string(&v).unwrap_or_else(|_| "[]".into()))),
                DbValue::from(body.active),
                DbValue::from(now),
            ],
        )
        .await?;

    let row = services
        .db
        .query_one("SELECT * FROM webhooks WHERE id = ?", &[DbValue::from(id)])
        .await?
        .ok_or_else(|| AppError::Internal("Failed to load webhook".into()))?;

    Ok(ApiResponse::created(
        &json!({ "webhook": WebhookDto::from_row(&row)? }),
    ))
}

#[derive(Deserialize)]
struct UpdateWebhookReq {
    name: Option<String>,
    url: Option<String>,
    secret: Option<String>,
    events: Option<Vec<String>>,
    integration_ids: Option<Option<Vec<String>>>,
    active: Option<bool>,
}

async fn update_webhook(
    services: &AppServices,
    ctx: &AuthContext,
    id: &str,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_manage_webhooks() {
        return Err(AppError::Forbidden("ADMIN or OWNER role required".into()));
    }
    let existing = services
        .db
        .query_one(
            "SELECT * FROM webhooks WHERE id = ? AND organization_id = ? AND deleted_at IS NULL",
            &[DbValue::from(id), DbValue::from(ctx.org_id.clone())],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("Webhook not found".into()))?;

    let body: UpdateWebhookReq = req.json()?;
    if let Some(ref u) = body.url {
        validate_outbound_url(u, !services.config.is_production())?;
    }
    if let Some(Some(ref iids)) = body.integration_ids {
        verify_integrations_in_org(services, ctx, iids).await?;
    }
    let secret_enc = match body.secret.as_deref() {
        Some(s) if !s.trim().is_empty() => {
            Some(encrypt_secret(&services.config.master_key, s.trim())?)
        }
        _ => None,
    };
    let name = body
        .name
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let url = body
        .url
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let events_json = body
        .events
        .map(|e| serde_json::to_string(&e).unwrap_or_else(|_| "[]".into()));
    let integration_ids_json = match body.integration_ids {
        Some(Some(v)) => Some(serde_json::to_string(&v).unwrap_or_else(|_| "[]".into())),
        Some(None) => None,
        None => existing.get_str("integration_ids_json"),
    };
    let active = body.active.unwrap_or_else(|| existing.get_bool("active"));

    services
        .db
        .execute(
            "UPDATE webhooks SET \
             name = COALESCE(?, name), url = COALESCE(?, url), secret_enc = COALESCE(?, secret_enc), \
             events_json = COALESCE(?, events_json), integration_ids_json = ?, active = ? \
             WHERE id = ? AND organization_id = ? AND deleted_at IS NULL",
            &[
                DbValue::from(name),
                DbValue::from(url),
                DbValue::from(secret_enc),
                DbValue::from(events_json),
                DbValue::from(integration_ids_json),
                DbValue::from(active),
                DbValue::from(id),
                DbValue::from(ctx.org_id.clone()),
            ],
        )
        .await?;

    let row = services
        .db
        .query_one(
            "SELECT * FROM webhooks WHERE id = ? AND organization_id = ?",
            &[DbValue::from(id), DbValue::from(ctx.org_id.clone())],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("Webhook not found".into()))?;

    Ok(ApiResponse::ok(
        &json!({ "webhook": WebhookDto::from_row(&row)? }),
    ))
}

async fn delete_webhook(
    services: &AppServices,
    ctx: &AuthContext,
    id: &str,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_manage_webhooks() {
        return Err(AppError::Forbidden("ADMIN or OWNER role required".into()));
    }
    let now = services.now_rfc3339();
    services
        .db
        .execute(
            "UPDATE webhooks SET deleted_at = ? WHERE id = ? AND organization_id = ?",
            &[
                DbValue::from(now),
                DbValue::from(id),
                DbValue::from(ctx.org_id.clone()),
            ],
        )
        .await?;
    Ok(ApiResponse::ok(&json!({ "ok": true })))
}

async fn test_webhook(
    services: &AppServices,
    ctx: &AuthContext,
    id: &str,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_manage_webhooks() {
        return Err(AppError::Forbidden("ADMIN or OWNER role required".into()));
    }
    let _ = services
        .db
        .query_one(
            "SELECT id FROM webhooks WHERE id = ? AND organization_id = ? AND deleted_at IS NULL",
            &[DbValue::from(id), DbValue::from(ctx.org_id.clone())],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("Webhook not found".into()))?;

    let payload = json!({
        "event": "webhook.test",
        "organization_id": ctx.org_id,
        "timestamp": services.now_rfc3339(),
        "message": "Test delivery from postiz-my",
    });
    let delivered = process_deliver_webhook(services, id, "webhook.test", &payload).await?;
    let latest_delivery = services
        .db
        .query_one(
            "SELECT * FROM webhook_deliveries WHERE webhook_id = ? AND organization_id = ? ORDER BY delivered_at DESC LIMIT 1",
            &[DbValue::from(id), DbValue::from(ctx.org_id.clone())],
        )
        .await?;
    let delivery_json = match latest_delivery {
        Some(r) => json!({
            "id": r.get_str("id"),
            "webhook_id": r.get_str("webhook_id"),
            "event_type": r.get_str("event_type"),
            "status_code": r.get_i64("status_code"),
            "response_snippet": r.get_str("response_snippet"),
            "success": r.get_bool("success"),
            "attempt_no": r.get_i64("attempt_no").unwrap_or(1),
            "delivered_at": r.get_str("delivered_at"),
        }),
        None => json!({
            "id": services.new_id(),
            "webhook_id": id,
            "event_type": "webhook.test",
            "status_code": Value::Null,
            "response_snippet": Value::Null,
            "success": delivered,
            "attempt_no": 1,
            "delivered_at": services.now_rfc3339(),
        }),
    };
    Ok(ApiResponse::ok(
        &json!({ "ok": delivered, "delivery": delivery_json }),
    ))
}

async fn list_webhook_deliveries(
    services: &AppServices,
    ctx: &AuthContext,
    id: &str,
) -> Result<ApiResponse, AppError> {
    let rows = services
        .db
        .query(
            "SELECT * FROM webhook_deliveries WHERE webhook_id = ? AND organization_id = ? ORDER BY delivered_at DESC LIMIT 50",
            &[DbValue::from(id), DbValue::from(ctx.org_id.clone())],
        )
        .await?;
    let deliveries: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            json!({
                "id": r.get_str("id"),
                "event_type": r.get_str("event_type"),
                "status_code": r.get_i64("status_code"),
                "response_snippet": r.get_str("response_snippet"),
                "success": r.get_bool("success"),
                "attempt_no": r.get_i64("attempt_no"),
                "delivered_at": r.get_str("delivered_at"),
            })
        })
        .collect();
    Ok(ApiResponse::ok(&json!({ "deliveries": deliveries })))
}

// =============================================================================
// RSS AutoPosts
// =============================================================================

async fn list_autoposts(
    services: &AppServices,
    ctx: &AuthContext,
) -> Result<ApiResponse, AppError> {
    let rows = services
        .db
        .query(
            "SELECT * FROM autoposts WHERE organization_id = ? AND deleted_at IS NULL ORDER BY created_at DESC",
            &[DbValue::from(ctx.org_id.clone())],
        )
        .await?;
    let autoposts: Vec<Value> = rows.into_iter().map(autopost_row_to_json).collect();
    Ok(ApiResponse::ok(&json!({ "autoposts": autoposts })))
}

fn autopost_row_to_json(r: crate::ports::DbRow) -> Value {
    json!({
        "id": r.get_str("id"),
        "title": r.get_str("title"),
        "feed_url": r.get_str("feed_url"),
        "last_guid": r.get_str("last_guid"),
        "template": r.get_str("template"),
        "include_keywords": r.get_str("include_keywords_json").and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok()).unwrap_or_default(),
        "exclude_keywords": r.get_str("exclude_keywords_json").and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok()).unwrap_or_default(),
        "max_per_day": r.get_i64("max_per_day").unwrap_or(5),
        "posted_today_count": r.get_i64("posted_today_count").unwrap_or(0),
        "target_state": r.get_str("target_state"),
        "on_slot": r.get_bool("on_slot"),
        "add_picture": r.get_bool("add_picture"),
        "ai_rewrite": r.get_bool("ai_rewrite"),
        "integration_ids": r.get_str("integration_ids_json").and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok()).unwrap_or_default(),
        "active": r.get_bool("active"),
        "last_checked_at": r.get_str("last_checked_at"),
        "last_error": r.get_str("last_error"),
        "created_at": r.get_str("created_at"),
    })
}

#[derive(Deserialize)]
struct AutopostReq {
    title: String,
    feed_url: String,
    template: Option<String>,
    #[serde(default)]
    include_keywords: Vec<String>,
    #[serde(default)]
    exclude_keywords: Vec<String>,
    #[serde(default = "default_max_day")]
    max_per_day: i64,
    #[serde(default = "default_target_state")]
    target_state: String,
    #[serde(default = "default_true")]
    on_slot: bool,
    #[serde(default = "default_true")]
    add_picture: bool,
    #[serde(default)]
    ai_rewrite: bool,
    #[serde(default)]
    integration_ids: Vec<String>,
    #[serde(default = "default_true")]
    active: bool,
}
fn default_max_day() -> i64 {
    5
}
fn default_target_state() -> String {
    "QUEUE".into()
}

async fn create_autopost(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_schedule_direct() {
        return Err(AppError::Forbidden("Insufficient permissions".into()));
    }
    let body: AutopostReq = req.json()?;
    validate_outbound_url(&body.feed_url, !services.config.is_production())?;
    verify_integrations_in_org(services, ctx, &body.integration_ids).await?;
    let target_state = body.target_state.to_ascii_uppercase();
    if !matches!(
        target_state.as_str(),
        "QUEUE" | "DRAFT" | "PENDING_APPROVAL"
    ) {
        return Err(AppError::BadRequest("Invalid target_state".into()));
    }

    let id = services.new_id();
    let now = services.now_rfc3339();
    services
        .db
        .execute(
            "INSERT INTO autoposts \
             (id, organization_id, title, feed_url, template, include_keywords_json, exclude_keywords_json, \
              max_per_day, target_state, on_slot, add_picture, ai_rewrite, integration_ids_json, active, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            &[
                DbValue::from(id.clone()),
                DbValue::from(ctx.org_id.clone()),
                DbValue::from(body.title.trim()),
                DbValue::from(body.feed_url.trim()),
                DbValue::from(body.template),
                DbValue::from(serde_json::to_string(&body.include_keywords).unwrap_or_else(|_| "[]".into())),
                DbValue::from(serde_json::to_string(&body.exclude_keywords).unwrap_or_else(|_| "[]".into())),
                DbValue::from(body.max_per_day.clamp(1, 50)),
                DbValue::from(target_state),
                DbValue::from(body.on_slot),
                DbValue::from(body.add_picture),
                DbValue::from(body.ai_rewrite),
                DbValue::from(serde_json::to_string(&body.integration_ids).unwrap_or_else(|_| "[]".into())),
                DbValue::from(body.active),
                DbValue::from(now),
            ],
        )
        .await?;

    let row = services
        .db
        .query_one("SELECT * FROM autoposts WHERE id = ?", &[DbValue::from(id)])
        .await?
        .ok_or_else(|| AppError::Internal("Failed to load autopost".into()))?;
    Ok(ApiResponse::created(
        &json!({ "autopost": autopost_row_to_json(row) }),
    ))
}

#[derive(Deserialize)]
struct UpdateAutopostReq {
    title: Option<String>,
    feed_url: Option<String>,
    template: Option<Option<String>>,
    include_keywords: Option<Vec<String>>,
    exclude_keywords: Option<Vec<String>>,
    max_per_day: Option<i64>,
    target_state: Option<String>,
    on_slot: Option<bool>,
    add_picture: Option<bool>,
    ai_rewrite: Option<bool>,
    integration_ids: Option<Vec<String>>,
    active: Option<bool>,
}

async fn update_autopost(
    services: &AppServices,
    ctx: &AuthContext,
    id: &str,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_schedule_direct() {
        return Err(AppError::Forbidden("Insufficient permissions".into()));
    }
    let existing = services
        .db
        .query_one(
            "SELECT * FROM autoposts WHERE id = ? AND organization_id = ? AND deleted_at IS NULL",
            &[DbValue::from(id), DbValue::from(ctx.org_id.clone())],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("AutoPost not found".into()))?;

    let body: UpdateAutopostReq = req.json()?;
    if let Some(ref fu) = body.feed_url {
        validate_outbound_url(fu, !services.config.is_production())?;
    }
    if let Some(ref iids) = body.integration_ids {
        verify_integrations_in_org(services, ctx, iids).await?;
    }
    let target_state = match body.target_state {
        Some(ts) => {
            let up = ts.to_ascii_uppercase();
            if !matches!(up.as_str(), "QUEUE" | "DRAFT" | "PENDING_APPROVAL") {
                return Err(AppError::BadRequest("Invalid target_state".into()));
            }
            Some(up)
        }
        None => None,
    };
    let template = match body.template {
        Some(v) => v,
        None => existing.get_str("template"),
    };

    services
        .db
        .execute(
            "UPDATE autoposts SET \
             title = COALESCE(?, title), feed_url = COALESCE(?, feed_url), template = ?, \
             include_keywords_json = COALESCE(?, include_keywords_json), \
             exclude_keywords_json = COALESCE(?, exclude_keywords_json), \
             max_per_day = COALESCE(?, max_per_day), target_state = COALESCE(?, target_state), \
             on_slot = COALESCE(?, on_slot), add_picture = COALESCE(?, add_picture), \
             ai_rewrite = COALESCE(?, ai_rewrite), \
             integration_ids_json = COALESCE(?, integration_ids_json), \
             active = COALESCE(?, active) \
             WHERE id = ? AND organization_id = ? AND deleted_at IS NULL",
            &[
                DbValue::from(
                    body.title
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty()),
                ),
                DbValue::from(
                    body.feed_url
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty()),
                ),
                DbValue::from(template),
                DbValue::from(
                    body.include_keywords
                        .map(|v| serde_json::to_string(&v).unwrap_or_else(|_| "[]".into())),
                ),
                DbValue::from(
                    body.exclude_keywords
                        .map(|v| serde_json::to_string(&v).unwrap_or_else(|_| "[]".into())),
                ),
                DbValue::from(body.max_per_day.map(|m| m.clamp(1, 50))),
                DbValue::from(target_state),
                DbValue::from(body.on_slot),
                DbValue::from(body.add_picture),
                DbValue::from(body.ai_rewrite),
                DbValue::from(
                    body.integration_ids
                        .map(|v| serde_json::to_string(&v).unwrap_or_else(|_| "[]".into())),
                ),
                DbValue::from(body.active),
                DbValue::from(id),
                DbValue::from(ctx.org_id.clone()),
            ],
        )
        .await?;

    let row = services
        .db
        .query_one(
            "SELECT * FROM autoposts WHERE id = ? AND organization_id = ?",
            &[DbValue::from(id), DbValue::from(ctx.org_id.clone())],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("AutoPost not found".into()))?;
    Ok(ApiResponse::ok(
        &json!({ "autopost": autopost_row_to_json(row) }),
    ))
}

async fn delete_autopost(
    services: &AppServices,
    ctx: &AuthContext,
    id: &str,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_schedule_direct() {
        return Err(AppError::Forbidden("Insufficient permissions".into()));
    }
    let now = services.now_rfc3339();
    services
        .db
        .execute(
            "UPDATE autoposts SET deleted_at = ? WHERE id = ? AND organization_id = ?",
            &[
                DbValue::from(now),
                DbValue::from(id),
                DbValue::from(ctx.org_id.clone()),
            ],
        )
        .await?;
    Ok(ApiResponse::ok(&json!({ "ok": true })))
}

#[derive(Deserialize)]
struct TestFeedReq {
    feed_url: String,
}

async fn test_autopost_feed(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_edit_posts() {
        return Err(AppError::Forbidden("Insufficient permissions".into()));
    }
    let body: TestFeedReq = req.json()?;
    validate_outbound_url(&body.feed_url, !services.config.is_production())?;

    let resp = services
        .http
        .send(
            HttpRequest::new(HttpMethod::Get, body.feed_url.trim())
                .header("User-Agent", "postiz-my-rss/1.0"),
        )
        .await?;
    if resp.status >= 400 {
        return Err(AppError::BadRequest(format!(
            "Feed returned HTTP {}",
            resp.status
        )));
    }
    let items = parse_feed_xml(&resp.text())?;
    Ok(ApiResponse::ok(&json!({
        "ok": true,
        "count": items.len(),
        "items": items.into_iter().take(5).collect::<Vec<_>>(),
    })))
}

async fn run_autopost_now(
    services: &AppServices,
    ctx: &AuthContext,
    id: &str,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_schedule_direct() {
        return Err(AppError::Forbidden("Insufficient permissions".into()));
    }
    let _ = services
        .db
        .query_one(
            "SELECT id FROM autoposts WHERE id = ? AND organization_id = ? AND deleted_at IS NULL",
            &[DbValue::from(id), DbValue::from(ctx.org_id.clone())],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("AutoPost not found".into()))?;
    let created = process_poll_autopost(services, id).await?;
    Ok(ApiResponse::ok(
        &json!({ "ok": true, "created_posts": created }),
    ))
}

// =============================================================================
// Comment-to-DM Automations & Plugs
// =============================================================================

fn automation_row_to_json(r: crate::ports::DbRow) -> Value {
    let replies = r
        .get_str("reply_json")
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .unwrap_or_else(|| json!([]));
    let dms = r
        .get_str("dm_json")
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .unwrap_or_else(|| json!([]));
    json!({
        "id": r.get_str("id"),
        "name": r.get_str("name"),
        "platform": r.get_str("platform"),
        "trigger": r.get_str("trigger_json").and_then(|s| serde_json::from_str::<Value>(&s).ok()).unwrap_or_else(|| json!({})),
        "reply": replies,
        "dm": dms,
        "replies": replies,
        "dms": dms,
        "channel_ids": r.get_str("channel_ids_json").and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok()).unwrap_or_default(),
        "active": r.get_bool("active"),
        "created_at": r.get_str("created_at"),
    })
}

async fn list_automations(
    services: &AppServices,
    ctx: &AuthContext,
) -> Result<ApiResponse, AppError> {
    let rows = services
        .db
        .query(
            "SELECT * FROM automations WHERE organization_id = ? AND deleted_at IS NULL ORDER BY created_at DESC",
            &[DbValue::from(ctx.org_id.clone())],
        )
        .await?;
    let automations: Vec<Value> = rows.into_iter().map(automation_row_to_json).collect();
    Ok(ApiResponse::ok(&json!({ "automations": automations })))
}

#[derive(Deserialize)]
struct AutomationReq {
    name: String,
    platform: String,
    #[serde(default)]
    trigger: Value,
    #[serde(default, alias = "reply")]
    replies: Value,
    #[serde(default, alias = "dm")]
    dms: Value,
    #[serde(default)]
    channel_ids: Vec<String>,
    #[serde(default = "default_true")]
    active: bool,
}

#[derive(Deserialize)]
struct UpdateAutomationReq {
    name: Option<String>,
    platform: Option<String>,
    trigger: Option<Value>,
    #[serde(default, alias = "reply")]
    replies: Option<Value>,
    #[serde(default, alias = "dm")]
    dms: Option<Value>,
    channel_ids: Option<Vec<String>>,
    active: Option<bool>,
}

async fn create_automation(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_schedule_direct() {
        return Err(AppError::Forbidden("Insufficient permissions".into()));
    }
    let body: AutomationReq = req.json()?;
    verify_integrations_in_org(services, ctx, &body.channel_ids).await?;
    let id = services.new_id();
    let now = services.now_rfc3339();
    let trigger_val = if body.trigger.is_null() {
        json!({})
    } else {
        body.trigger
    };
    let replies_val = if body.replies.is_null() {
        json!([])
    } else {
        body.replies
    };
    let dms_val = if body.dms.is_null() {
        json!([])
    } else {
        body.dms
    };
    services
        .db
        .execute(
            "INSERT INTO automations \
             (id, organization_id, name, platform, trigger_json, reply_json, dm_json, channel_ids_json, active, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            &[
                DbValue::from(id.clone()),
                DbValue::from(ctx.org_id.clone()),
                DbValue::from(body.name.trim()),
                DbValue::from(body.platform.trim()),
                DbValue::from(trigger_val.to_string()),
                DbValue::from(replies_val.to_string()),
                DbValue::from(dms_val.to_string()),
                DbValue::from(serde_json::to_string(&body.channel_ids).unwrap_or_else(|_| "[]".into())),
                DbValue::from(body.active),
                DbValue::from(now.clone()),
            ],
        )
        .await?;
    Ok(ApiResponse::created(&json!({
        "automation": {
            "id": id,
            "name": body.name.trim(),
            "platform": body.platform,
            "trigger": trigger_val,
            "reply": replies_val,
            "dm": dms_val,
            "replies": replies_val,
            "dms": dms_val,
            "channel_ids": body.channel_ids,
            "active": body.active,
            "created_at": now,
        }
    })))
}

async fn update_automation(
    services: &AppServices,
    ctx: &AuthContext,
    id: &str,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_schedule_direct() {
        return Err(AppError::Forbidden("Insufficient permissions".into()));
    }
    let body: UpdateAutomationReq = req.json()?;
    if let Some(ref cids) = body.channel_ids {
        verify_integrations_in_org(services, ctx, cids).await?;
    }
    services
        .db
        .execute(
            "UPDATE automations SET \
             name = COALESCE(?, name), platform = COALESCE(?, platform), \
             trigger_json = COALESCE(?, trigger_json), reply_json = COALESCE(?, reply_json), \
             dm_json = COALESCE(?, dm_json), channel_ids_json = COALESCE(?, channel_ids_json), \
             active = COALESCE(?, active) \
             WHERE id = ? AND organization_id = ? AND deleted_at IS NULL",
            &[
                DbValue::from(
                    body.name
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty()),
                ),
                DbValue::from(
                    body.platform
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty()),
                ),
                DbValue::from(body.trigger.map(|v| v.to_string())),
                DbValue::from(body.replies.map(|v| {
                    if v.is_null() {
                        "[]".into()
                    } else {
                        v.to_string()
                    }
                })),
                DbValue::from(body.dms.map(|v| {
                    if v.is_null() {
                        "[]".into()
                    } else {
                        v.to_string()
                    }
                })),
                DbValue::from(
                    body.channel_ids
                        .map(|v| serde_json::to_string(&v).unwrap_or_else(|_| "[]".into())),
                ),
                DbValue::from(body.active),
                DbValue::from(id),
                DbValue::from(ctx.org_id.clone()),
            ],
        )
        .await?;
    let row = services
        .db
        .query_one(
            "SELECT * FROM automations WHERE id = ? AND organization_id = ? AND deleted_at IS NULL",
            &[DbValue::from(id), DbValue::from(ctx.org_id.clone())],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("Automation not found".into()))?;
    Ok(ApiResponse::ok(
        &json!({ "automation": automation_row_to_json(row) }),
    ))
}

async fn delete_automation(
    services: &AppServices,
    ctx: &AuthContext,
    id: &str,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_schedule_direct() {
        return Err(AppError::Forbidden("Insufficient permissions".into()));
    }
    let now = services.now_rfc3339();
    services
        .db
        .execute(
            "UPDATE automations SET deleted_at = ? WHERE id = ? AND organization_id = ?",
            &[
                DbValue::from(now),
                DbValue::from(id),
                DbValue::from(ctx.org_id.clone()),
            ],
        )
        .await?;
    Ok(ApiResponse::ok(&json!({ "ok": true })))
}

async fn list_automation_runs(
    services: &AppServices,
    ctx: &AuthContext,
    id: &str,
) -> Result<ApiResponse, AppError> {
    let rows = services
        .db
        .query(
            "SELECT * FROM automation_runs WHERE automation_id = ? AND organization_id = ? ORDER BY created_at DESC LIMIT 100",
            &[DbValue::from(id), DbValue::from(ctx.org_id.clone())],
        )
        .await?;
    let runs: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            json!({
                "id": r.get_str("id"),
                "integration_id": r.get_str("integration_id"),
                "event_id": r.get_str("event_id"),
                "release_id": r.get_str("release_id"),
                "sender_id": r.get_str("sender_id"),
                "status": r.get_str("status"),
                "reason": r.get_str("reason"),
                "created_at": r.get_str("created_at"),
            })
        })
        .collect();
    Ok(ApiResponse::ok(&json!({ "runs": runs })))
}

// =============================================================================
// Plugs
// =============================================================================

async fn list_plugs(services: &AppServices, ctx: &AuthContext) -> Result<ApiResponse, AppError> {
    let rows = services
        .db
        .query(
            "SELECT * FROM plugs WHERE organization_id = ? ORDER BY created_at DESC",
            &[DbValue::from(ctx.org_id.clone())],
        )
        .await?;
    let plugs: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            json!({
                "id": r.get_str("id"),
                "integration_id": r.get_str("integration_id"),
                "plug_type": r.get_str("plug_type"),
                "config": r.get_str("config_json").and_then(|s| serde_json::from_str::<Value>(&s).ok()).unwrap_or_else(|| json!({})),
                "active": r.get_bool("active"),
                "created_at": r.get_str("created_at"),
            })
        })
        .collect();
    Ok(ApiResponse::ok(&json!({ "plugs": plugs })))
}

#[derive(Deserialize)]
struct PlugReq {
    integration_id: String,
    plug_type: String,
    #[serde(default)]
    config: Value,
    #[serde(default = "default_true")]
    active: bool,
}

#[derive(Deserialize)]
struct UpdatePlugReq {
    config: Option<Value>,
    active: Option<bool>,
}

async fn create_plug(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_schedule_direct() {
        return Err(AppError::Forbidden("Insufficient permissions".into()));
    }
    let body: PlugReq = req.json()?;
    // C-4: Verify integration belongs to ctx.org_id and passes customer ACL before upserting plug
    verify_integrations_in_org(services, ctx, std::slice::from_ref(&body.integration_id)).await?;

    let id = services.new_id();
    let now = services.now_rfc3339();
    services
        .db
        .execute(
            "INSERT INTO plugs (id, organization_id, integration_id, plug_type, config_json, active, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT(integration_id, plug_type) DO UPDATE SET config_json = excluded.config_json, active = excluded.active",
            &[
                DbValue::from(id.clone()),
                DbValue::from(ctx.org_id.clone()),
                DbValue::from(body.integration_id.clone()),
                DbValue::from(body.plug_type.clone()),
                DbValue::from(if body.config.is_null() { "{}".into() } else { body.config.to_string() }),
                DbValue::from(body.active),
                DbValue::from(now.clone()),
            ],
        )
        .await?;
    Ok(ApiResponse::created(&json!({
        "plug": {
            "id": id,
            "integration_id": body.integration_id,
            "plug_type": body.plug_type,
            "config": body.config,
            "active": body.active,
            "created_at": now,
        }
    })))
}

async fn update_plug(
    services: &AppServices,
    ctx: &AuthContext,
    id: &str,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_schedule_direct() {
        return Err(AppError::Forbidden("Insufficient permissions".into()));
    }
    let body: UpdatePlugReq = req.json()?;
    services
        .db
        .execute(
            "UPDATE plugs SET config_json = COALESCE(?, config_json), active = COALESCE(?, active) \
             WHERE id = ? AND organization_id = ?",
            &[
                DbValue::from(body.config.map(|v| if v.is_null() { "{}".into() } else { v.to_string() })),
                DbValue::from(body.active),
                DbValue::from(id),
                DbValue::from(ctx.org_id.clone()),
            ],
        )
        .await?;
    let row = services
        .db
        .query_one(
            "SELECT * FROM plugs WHERE id = ? AND organization_id = ?",
            &[DbValue::from(id), DbValue::from(ctx.org_id.clone())],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("Plug not found".into()))?;
    Ok(ApiResponse::ok(&json!({
        "plug": {
            "id": row.get_str("id"),
            "integration_id": row.get_str("integration_id"),
            "plug_type": row.get_str("plug_type"),
            "config": row.get_str("config_json").and_then(|s| serde_json::from_str::<Value>(&s).ok()).unwrap_or_else(|| json!({})),
            "active": row.get_bool("active"),
            "created_at": row.get_str("created_at"),
        }
    })))
}

async fn delete_plug(
    services: &AppServices,
    ctx: &AuthContext,
    id: &str,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_schedule_direct() {
        return Err(AppError::Forbidden("Insufficient permissions".into()));
    }
    services
        .db
        .execute(
            "DELETE FROM plugs WHERE id = ? AND organization_id = ?",
            &[DbValue::from(id), DbValue::from(ctx.org_id.clone())],
        )
        .await?;
    Ok(ApiResponse::ok(&json!({ "ok": true })))
}
