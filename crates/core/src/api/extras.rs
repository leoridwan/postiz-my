//! Tags, Signatures, Reusable Sets/Templates, Evergreen Queues, Short Links,
//! Notifications, and System Announcements.

use crate::api::AuthContext;
use crate::crypto::generate_short_code;
use crate::domain::validate_timezone;
use crate::jobs::AppServices;
use crate::ports::{ApiRequest, ApiResponse, AppError, DbValue};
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
    // Tags
    if path == "/api/v1/tags" {
        return match method {
            "GET" => list_tags(services, ctx).await,
            "POST" => create_tag(services, ctx, req).await,
            _ => Err(AppError::NotFound("Tags route not found".into())),
        };
    }
    if let Some(id) = path.strip_prefix("/api/v1/tags/") {
        return match method {
            "PUT" => update_tag(services, ctx, id, req).await,
            "DELETE" => delete_tag(services, ctx, id).await,
            _ => Err(AppError::NotFound("Tag route not found".into())),
        };
    }

    // Signatures
    if path == "/api/v1/signatures" {
        return match method {
            "GET" => list_signatures(services, ctx).await,
            "POST" => create_signature(services, ctx, req).await,
            _ => Err(AppError::NotFound("Signatures route not found".into())),
        };
    }
    if let Some(id) = path.strip_prefix("/api/v1/signatures/") {
        return match method {
            "PUT" => update_signature(services, ctx, id, req).await,
            "DELETE" => delete_signature(services, ctx, id).await,
            _ => Err(AppError::NotFound("Signature route not found".into())),
        };
    }

    // Sets / Templates / Hashtag Groups / Snippets
    if path == "/api/v1/sets" {
        return match method {
            "GET" => list_sets(services, ctx, req).await,
            "POST" => create_set(services, ctx, req).await,
            _ => Err(AppError::NotFound("Sets route not found".into())),
        };
    }
    if let Some(id) = path.strip_prefix("/api/v1/sets/") {
        return match method {
            "PUT" => update_set(services, ctx, id, req).await,
            "DELETE" => delete_set(services, ctx, id).await,
            _ => Err(AppError::NotFound("Set route not found".into())),
        };
    }

    // Evergreen Queues
    if path == "/api/v1/evergreen" {
        return match method {
            "GET" => list_evergreen(services, ctx).await,
            "POST" => create_evergreen(services, ctx, req).await,
            _ => Err(AppError::NotFound("Evergreen route not found".into())),
        };
    }
    if let Some(id) = path.strip_prefix("/api/v1/evergreen/") {
        return match method {
            "PUT" => update_evergreen(services, ctx, id, req).await,
            "DELETE" => delete_evergreen(services, ctx, id).await,
            _ => Err(AppError::NotFound("Evergreen route not found".into())),
        };
    }

    // Short Links
    if path == "/api/v1/short-links" {
        return match method {
            "GET" => list_short_links(services, ctx).await,
            "POST" => create_short_link(services, ctx, req).await,
            _ => Err(AppError::NotFound("Short links route not found".into())),
        };
    }
    if let Some(id) = path.strip_prefix("/api/v1/short-links/") {
        if method == "DELETE" {
            return delete_short_link(services, ctx, id).await;
        }
    }

    // Notifications
    if path == "/api/v1/notifications" && method == "GET" {
        return list_notifications(services, ctx).await;
    }
    if path == "/api/v1/notifications/read-all" && method == "POST" {
        return mark_notifications_read(services, ctx).await;
    }

    // Announcements
    if path == "/api/v1/announcements" {
        return match method {
            "GET" => list_announcements(services).await,
            "POST" => create_announcement(services, ctx, req).await,
            _ => Err(AppError::NotFound("Announcements route not found".into())),
        };
    }
    if let Some(id) = path.strip_prefix("/api/v1/announcements/") {
        if method == "DELETE" {
            return delete_announcement(services, ctx, id).await;
        }
    }

    Err(AppError::NotFound("Route not found".into()))
}

/// Public short link redirect (`GET /s/:code`) with atomic click counter increment.
pub async fn redirect_short_link(
    services: &AppServices,
    code: &str,
) -> Result<ApiResponse, AppError> {
    let row = services
        .db
        .query_one(
            "UPDATE short_links SET clicks = clicks + 1 WHERE code = ? RETURNING target_url",
            &[DbValue::from(code)],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("Short link not found".into()))?;

    let target_url = row.req_str("target_url")?;
    Ok(ApiResponse::redirect(&target_url, false))
}

// =============================================================================
// Tags
// =============================================================================

async fn list_tags(services: &AppServices, ctx: &AuthContext) -> Result<ApiResponse, AppError> {
    let rows = services
        .db
        .query(
            "SELECT id, name, color, created_at FROM tags WHERE organization_id = ? AND deleted_at IS NULL ORDER BY name ASC",
            &[DbValue::from(ctx.org_id.clone())],
        )
        .await?;
    let tags: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            json!({
                "id": r.get_str("id"),
                "name": r.get_str("name"),
                "color": r.get_str("color"),
                "created_at": r.get_str("created_at"),
            })
        })
        .collect();
    Ok(ApiResponse::ok(&json!({ "tags": tags })))
}

#[derive(Deserialize)]
struct TagReq {
    name: String,
    #[serde(default = "default_tag_color")]
    color: String,
}
fn default_tag_color() -> String {
    "#612bd3".into()
}

async fn create_tag(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_edit_posts() {
        return Err(AppError::Forbidden("Insufficient permissions".into()));
    }
    let body: TagReq = req.json()?;
    let id = services.new_id();
    let now = services.now_rfc3339();
    services
        .db
        .execute(
            "INSERT INTO tags (id, organization_id, name, color, created_at) VALUES (?, ?, ?, ?, ?)",
            &[
                DbValue::from(id.clone()),
                DbValue::from(ctx.org_id.clone()),
                DbValue::from(body.name.trim()),
                DbValue::from(body.color.trim()),
                DbValue::from(now.clone()),
            ],
        )
        .await?;
    Ok(ApiResponse::created(&json!({
        "tag": { "id": id, "name": body.name.trim(), "color": body.color.trim(), "created_at": now }
    })))
}

#[derive(Deserialize)]
struct UpdateTagReq {
    name: Option<String>,
    color: Option<String>,
}

async fn update_tag(
    services: &AppServices,
    ctx: &AuthContext,
    id: &str,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_edit_posts() {
        return Err(AppError::Forbidden("Insufficient permissions".into()));
    }
    let body: UpdateTagReq = req.json()?;
    services
        .db
        .execute(
            "UPDATE tags SET name = COALESCE(?, name), color = COALESCE(?, color) \
             WHERE id = ? AND organization_id = ? AND deleted_at IS NULL",
            &[
                DbValue::from(
                    body.name
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty()),
                ),
                DbValue::from(
                    body.color
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty()),
                ),
                DbValue::from(id),
                DbValue::from(ctx.org_id.clone()),
            ],
        )
        .await?;
    let row = services
        .db
        .query_one(
            "SELECT id, name, color, created_at FROM tags WHERE id = ? AND organization_id = ? AND deleted_at IS NULL",
            &[DbValue::from(id), DbValue::from(ctx.org_id.clone())],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("Tag not found".into()))?;
    Ok(ApiResponse::ok(&json!({
        "tag": {
            "id": row.get_str("id"),
            "name": row.get_str("name"),
            "color": row.get_str("color"),
            "created_at": row.get_str("created_at"),
        }
    })))
}

async fn delete_tag(
    services: &AppServices,
    ctx: &AuthContext,
    id: &str,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_edit_posts() {
        return Err(AppError::Forbidden("Insufficient permissions".into()));
    }
    let now = services.now_rfc3339();
    services
        .db
        .execute(
            "UPDATE tags SET deleted_at = ? WHERE id = ? AND organization_id = ?",
            &[
                DbValue::from(now),
                DbValue::from(id),
                DbValue::from(ctx.org_id.clone()),
            ],
        )
        .await?;
    Ok(ApiResponse::ok(&json!({ "ok": true })))
}

// =============================================================================
// Signatures
// =============================================================================

async fn list_signatures(
    services: &AppServices,
    ctx: &AuthContext,
) -> Result<ApiResponse, AppError> {
    let rows = services
        .db
        .query(
            "SELECT * FROM signatures WHERE organization_id = ? AND deleted_at IS NULL ORDER BY created_at DESC",
            &[DbValue::from(ctx.org_id.clone())],
        )
        .await?;
    let signatures: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            json!({
                "id": r.get_str("id"),
                "name": r.get_str("name"),
                "content": r.get_str("content"),
                "auto_add": r.get_bool("auto_add"),
                "channel_ids": r.get_str("channel_ids_json").and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok()),
                "created_at": r.get_str("created_at"),
            })
        })
        .collect();
    Ok(ApiResponse::ok(&json!({ "signatures": signatures })))
}

#[derive(Deserialize)]
struct SignatureReq {
    name: String,
    content: String,
    #[serde(default)]
    auto_add: bool,
    channel_ids: Option<Vec<String>>,
}

async fn create_signature(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_edit_posts() {
        return Err(AppError::Forbidden("Insufficient permissions".into()));
    }
    let body: SignatureReq = req.json()?;
    let id = services.new_id();
    let now = services.now_rfc3339();
    let cids_json = body
        .channel_ids
        .as_ref()
        .map(|v| serde_json::to_string(v).unwrap_or_else(|_| "[]".into()));
    services
        .db
        .execute(
            "INSERT INTO signatures (id, organization_id, name, content, auto_add, channel_ids_json, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?)",
            &[
                DbValue::from(id.clone()),
                DbValue::from(ctx.org_id.clone()),
                DbValue::from(body.name.trim()),
                DbValue::from(body.content.clone()),
                DbValue::from(body.auto_add),
                DbValue::from(cids_json),
                DbValue::from(now.clone()),
            ],
        )
        .await?;
    Ok(ApiResponse::created(&json!({
        "signature": {
            "id": id,
            "name": body.name.trim(),
            "content": body.content,
            "auto_add": body.auto_add,
            "channel_ids": body.channel_ids,
            "created_at": now,
        }
    })))
}

#[derive(Deserialize)]
struct UpdateSignatureReq {
    name: Option<String>,
    content: Option<String>,
    auto_add: Option<bool>,
    channel_ids: Option<Option<Vec<String>>>,
}

async fn update_signature(
    services: &AppServices,
    ctx: &AuthContext,
    id: &str,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_edit_posts() {
        return Err(AppError::Forbidden("Insufficient permissions".into()));
    }
    let existing = services
        .db
        .query_one(
            "SELECT * FROM signatures WHERE id = ? AND organization_id = ? AND deleted_at IS NULL",
            &[DbValue::from(id), DbValue::from(ctx.org_id.clone())],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("Signature not found".into()))?;
    let body: UpdateSignatureReq = req.json()?;
    let cids_json = match body.channel_ids {
        Some(Some(v)) => Some(serde_json::to_string(&v).unwrap_or_else(|_| "[]".into())),
        Some(None) => None,
        None => existing.get_str("channel_ids_json"),
    };
    services
        .db
        .execute(
            "UPDATE signatures SET name = COALESCE(?, name), content = COALESCE(?, content), \
             auto_add = COALESCE(?, auto_add), channel_ids_json = ? \
             WHERE id = ? AND organization_id = ? AND deleted_at IS NULL",
            &[
                DbValue::from(
                    body.name
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty()),
                ),
                DbValue::from(body.content),
                DbValue::from(body.auto_add),
                DbValue::from(cids_json),
                DbValue::from(id),
                DbValue::from(ctx.org_id.clone()),
            ],
        )
        .await?;
    let row = services
        .db
        .query_one(
            "SELECT * FROM signatures WHERE id = ? AND organization_id = ?",
            &[DbValue::from(id), DbValue::from(ctx.org_id.clone())],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("Signature not found".into()))?;
    Ok(ApiResponse::ok(&json!({
        "signature": {
            "id": row.get_str("id"),
            "name": row.get_str("name"),
            "content": row.get_str("content"),
            "auto_add": row.get_bool("auto_add"),
            "channel_ids": row.get_str("channel_ids_json").and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok()),
            "created_at": row.get_str("created_at"),
        }
    })))
}

async fn delete_signature(
    services: &AppServices,
    ctx: &AuthContext,
    id: &str,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_edit_posts() {
        return Err(AppError::Forbidden("Insufficient permissions".into()));
    }
    let now = services.now_rfc3339();
    services
        .db
        .execute(
            "UPDATE signatures SET deleted_at = ? WHERE id = ? AND organization_id = ?",
            &[
                DbValue::from(now),
                DbValue::from(id),
                DbValue::from(ctx.org_id.clone()),
            ],
        )
        .await?;
    Ok(ApiResponse::ok(&json!({ "ok": true })))
}

// =============================================================================
// Sets (Templates, Hashtags, Snippets, Channel Sets)
// =============================================================================

async fn list_sets(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    let mut sql =
        String::from("SELECT * FROM sets WHERE organization_id = ? AND deleted_at IS NULL");
    let mut params = vec![DbValue::from(ctx.org_id.clone())];
    if let Some(cat) = req.query.get("category").filter(|s| !s.is_empty()) {
        sql.push_str(" AND category = ?");
        params.push(DbValue::from(cat.clone()));
    }
    sql.push_str(" ORDER BY created_at DESC");

    let rows = services.db.query(&sql, &params).await?;
    let sets: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            let content: Value = r
                .get_str("content_json")
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_else(|| json!({}));
            json!({
                "id": r.get_str("id"),
                "name": r.get_str("name"),
                "category": r.get_str("category"),
                "content": content,
                "created_at": r.get_str("created_at"),
            })
        })
        .collect();
    Ok(ApiResponse::ok(&json!({ "sets": sets })))
}

#[derive(Deserialize)]
struct SetReq {
    name: String,
    #[serde(default = "default_set_cat")]
    category: String,
    content: Value,
}
fn default_set_cat() -> String {
    "template".into()
}

async fn create_set(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_edit_posts() {
        return Err(AppError::Forbidden("Insufficient permissions".into()));
    }
    let body: SetReq = req.json()?;
    if !matches!(
        body.category.as_str(),
        "template" | "hashtags" | "snippet" | "channel_set"
    ) {
        return Err(AppError::BadRequest("Invalid set category".into()));
    }
    let id = services.new_id();
    let now = services.now_rfc3339();
    services
        .db
        .execute(
            "INSERT INTO sets (id, organization_id, name, category, content_json, created_at) VALUES (?, ?, ?, ?, ?, ?)",
            &[
                DbValue::from(id.clone()),
                DbValue::from(ctx.org_id.clone()),
                DbValue::from(body.name.trim()),
                DbValue::from(body.category.clone()),
                DbValue::from(body.content.to_string()),
                DbValue::from(now.clone()),
            ],
        )
        .await?;
    Ok(ApiResponse::created(&json!({
        "set": {
            "id": id,
            "name": body.name.trim(),
            "category": body.category,
            "content": body.content,
            "created_at": now,
        }
    })))
}

#[derive(Deserialize)]
struct UpdateSetReq {
    name: Option<String>,
    category: Option<String>,
    content: Option<Value>,
}

async fn update_set(
    services: &AppServices,
    ctx: &AuthContext,
    id: &str,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_edit_posts() {
        return Err(AppError::Forbidden("Insufficient permissions".into()));
    }
    let body: UpdateSetReq = req.json()?;
    if let Some(ref cat) = body.category {
        if !matches!(
            cat.as_str(),
            "template" | "hashtags" | "snippet" | "channel_set"
        ) {
            return Err(AppError::BadRequest("Invalid set category".into()));
        }
    }
    services
        .db
        .execute(
            "UPDATE sets SET name = COALESCE(?, name), category = COALESCE(?, category), content_json = COALESCE(?, content_json) \
             WHERE id = ? AND organization_id = ? AND deleted_at IS NULL",
            &[
                DbValue::from(body.name.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())),
                DbValue::from(body.category),
                DbValue::from(body.content.map(|v| v.to_string())),
                DbValue::from(id),
                DbValue::from(ctx.org_id.clone()),
            ],
        )
        .await?;
    let row = services
        .db
        .query_one(
            "SELECT * FROM sets WHERE id = ? AND organization_id = ? AND deleted_at IS NULL",
            &[DbValue::from(id), DbValue::from(ctx.org_id.clone())],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("Set not found".into()))?;
    let content: Value = row
        .get_str("content_json")
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| json!({}));
    Ok(ApiResponse::ok(&json!({
        "set": {
            "id": row.get_str("id"),
            "name": row.get_str("name"),
            "category": row.get_str("category"),
            "content": content,
            "created_at": row.get_str("created_at"),
        }
    })))
}

async fn delete_set(
    services: &AppServices,
    ctx: &AuthContext,
    id: &str,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_edit_posts() {
        return Err(AppError::Forbidden("Insufficient permissions".into()));
    }
    let now = services.now_rfc3339();
    services
        .db
        .execute(
            "UPDATE sets SET deleted_at = ? WHERE id = ? AND organization_id = ?",
            &[
                DbValue::from(now),
                DbValue::from(id),
                DbValue::from(ctx.org_id.clone()),
            ],
        )
        .await?;
    Ok(ApiResponse::ok(&json!({ "ok": true })))
}

// =============================================================================
// Evergreen Queues
// =============================================================================

async fn list_evergreen(
    services: &AppServices,
    ctx: &AuthContext,
) -> Result<ApiResponse, AppError> {
    let rows = services
        .db
        .query(
            "SELECT * FROM evergreen_queues WHERE organization_id = ? AND deleted_at IS NULL ORDER BY created_at DESC",
            &[DbValue::from(ctx.org_id.clone())],
        )
        .await?;
    let queues: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            json!({
                "id": r.get_str("id"),
                "name": r.get_str("name"),
                "color": r.get_str("color"),
                "schedule_slots": r.get_str("schedule_slots_json").and_then(|s| serde_json::from_str::<Value>(&s).ok()).unwrap_or_else(|| json!([])),
                "timezone_name": r.get_str("timezone_name"),
                "paused": r.get_bool("paused"),
                "shuffle": r.get_bool("shuffle"),
                "created_at": r.get_str("created_at"),
            })
        })
        .collect();
    Ok(ApiResponse::ok(&json!({ "queues": queues })))
}

#[derive(Deserialize)]
struct EvergreenReq {
    name: String,
    color: Option<String>,
    #[serde(default)]
    schedule_slots: Value,
    #[serde(default = "default_utc")]
    timezone_name: String,
    #[serde(default)]
    paused: bool,
    #[serde(default)]
    shuffle: bool,
}
fn default_utc() -> String {
    "UTC".into()
}

async fn create_evergreen(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_schedule_direct() {
        return Err(AppError::Forbidden("Insufficient permissions".into()));
    }
    let body: EvergreenReq = req.json()?;
    validate_timezone(&body.timezone_name)?;
    let id = services.new_id();
    let now = services.now_rfc3339();
    let slots = if body.schedule_slots.is_null() {
        json!([])
    } else {
        body.schedule_slots
    };
    services
        .db
        .execute(
            "INSERT INTO evergreen_queues \
             (id, organization_id, name, color, schedule_slots_json, timezone_name, paused, shuffle, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            &[
                DbValue::from(id.clone()),
                DbValue::from(ctx.org_id.clone()),
                DbValue::from(body.name.trim()),
                DbValue::from(body.color.clone()),
                DbValue::from(slots.to_string()),
                DbValue::from(body.timezone_name.clone()),
                DbValue::from(body.paused),
                DbValue::from(body.shuffle),
                DbValue::from(now.clone()),
            ],
        )
        .await?;
    Ok(ApiResponse::created(&json!({
        "queue": {
            "id": id,
            "name": body.name.trim(),
            "color": body.color,
            "schedule_slots": slots,
            "timezone_name": body.timezone_name,
            "paused": body.paused,
            "shuffle": body.shuffle,
            "created_at": now,
        }
    })))
}

#[derive(Deserialize)]
struct UpdateEvergreenReq {
    name: Option<String>,
    color: Option<String>,
    schedule_slots: Option<Value>,
    timezone_name: Option<String>,
    paused: Option<bool>,
    shuffle: Option<bool>,
}

async fn update_evergreen(
    services: &AppServices,
    ctx: &AuthContext,
    id: &str,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_schedule_direct() {
        return Err(AppError::Forbidden("Insufficient permissions".into()));
    }
    let body: UpdateEvergreenReq = req.json()?;
    if let Some(ref tz) = body.timezone_name {
        validate_timezone(tz)?;
    }
    let slots_json = body.schedule_slots.map(|v| {
        if v.is_null() {
            "[]".into()
        } else {
            v.to_string()
        }
    });
    services
        .db
        .execute(
            "UPDATE evergreen_queues SET \
             name = COALESCE(?, name), color = COALESCE(?, color), \
             schedule_slots_json = COALESCE(?, schedule_slots_json), \
             timezone_name = COALESCE(?, timezone_name), \
             paused = COALESCE(?, paused), shuffle = COALESCE(?, shuffle) \
             WHERE id = ? AND organization_id = ? AND deleted_at IS NULL",
            &[
                DbValue::from(
                    body.name
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty()),
                ),
                DbValue::from(body.color),
                DbValue::from(slots_json),
                DbValue::from(body.timezone_name),
                DbValue::from(body.paused),
                DbValue::from(body.shuffle),
                DbValue::from(id),
                DbValue::from(ctx.org_id.clone()),
            ],
        )
        .await?;
    let row = services
        .db
        .query_one(
            "SELECT * FROM evergreen_queues WHERE id = ? AND organization_id = ? AND deleted_at IS NULL",
            &[DbValue::from(id), DbValue::from(ctx.org_id.clone())],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("Evergreen queue not found".into()))?;
    Ok(ApiResponse::ok(&json!({
        "queue": {
            "id": row.get_str("id"),
            "name": row.get_str("name"),
            "color": row.get_str("color"),
            "schedule_slots": row.get_str("schedule_slots_json").and_then(|s| serde_json::from_str::<Value>(&s).ok()).unwrap_or_else(|| json!([])),
            "timezone_name": row.get_str("timezone_name"),
            "paused": row.get_bool("paused"),
            "shuffle": row.get_bool("shuffle"),
            "created_at": row.get_str("created_at"),
        }
    })))
}

async fn delete_evergreen(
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
            "UPDATE evergreen_queues SET deleted_at = ? WHERE id = ? AND organization_id = ?",
            &[
                DbValue::from(now),
                DbValue::from(id),
                DbValue::from(ctx.org_id.clone()),
            ],
        )
        .await?;
    Ok(ApiResponse::ok(&json!({ "ok": true })))
}

// =============================================================================
// Short Links
// =============================================================================

async fn list_short_links(
    services: &AppServices,
    ctx: &AuthContext,
) -> Result<ApiResponse, AppError> {
    let rows = services
        .db
        .query(
            "SELECT * FROM short_links WHERE organization_id = ? ORDER BY created_at DESC LIMIT 200",
            &[DbValue::from(ctx.org_id.clone())],
        )
        .await?;
    let origin = services.config.app_url.trim_end_matches('/');
    let links: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            let code = r.get_str("code").unwrap_or_default();
            json!({
                "id": r.get_str("id"),
                "code": code,
                "short_url": format!("{origin}/s/{code}"),
                "target_url": r.get_str("target_url"),
                "post_id": r.get_str("post_id"),
                "clicks": r.get_i64("clicks").unwrap_or(0),
                "created_at": r.get_str("created_at"),
            })
        })
        .collect();
    Ok(ApiResponse::ok(
        &json!({ "links": links, "short_links": links }),
    ))
}

#[derive(Deserialize)]
struct CreateShortLinkReq {
    target_url: String,
    post_id: Option<String>,
    custom_code: Option<String>,
}

async fn create_short_link(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_edit_posts() {
        return Err(AppError::Forbidden("Insufficient permissions".into()));
    }
    let body: CreateShortLinkReq = req.json()?;
    validate_outbound_url(&body.target_url, !services.config.is_production())?;
    if let Some(ref pid) = body.post_id {
        if !pid.trim().is_empty() {
            let exists = services
                .db
                .query_one(
                    "SELECT id FROM posts WHERE id = ? AND organization_id = ? AND deleted_at IS NULL",
                    &[DbValue::from(pid.clone()), DbValue::from(ctx.org_id.clone())],
                )
                .await?;
            if exists.is_none() {
                return Err(AppError::NotFound(
                    "Referenced post not found in workspace".into(),
                ));
            }
        }
    }

    let code = match body
        .custom_code
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(custom) => {
            if custom.len() < 3
                || custom.len() > 32
                || !custom
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            {
                return Err(AppError::BadRequest(
                    "custom_code must be 3..32 alphanumeric, hyphen, or underscore chars".into(),
                ));
            }
            custom.to_string()
        }
        None => generate_short_code(7)?,
    };

    let id = services.new_id();
    let now = services.now_rfc3339();
    services
        .db
        .execute(
            "INSERT INTO short_links (id, organization_id, code, target_url, post_id, created_at) VALUES (?, ?, ?, ?, ?, ?)",
            &[
                DbValue::from(id.clone()),
                DbValue::from(ctx.org_id.clone()),
                DbValue::from(code.clone()),
                DbValue::from(body.target_url.trim()),
                DbValue::from(body.post_id.clone()),
                DbValue::from(now.clone()),
            ],
        )
        .await?;

    let origin = services.config.app_url.trim_end_matches('/');
    let link_obj = json!({
        "id": id,
        "code": code,
        "short_url": format!("{origin}/s/{code}"),
        "target_url": body.target_url.trim(),
        "post_id": body.post_id,
        "clicks": 0,
        "created_at": now,
    });
    Ok(ApiResponse::created(&json!({
        "link": link_obj,
        "short_link": link_obj,
    })))
}

async fn delete_short_link(
    services: &AppServices,
    ctx: &AuthContext,
    id: &str,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_edit_posts() {
        return Err(AppError::Forbidden("Insufficient permissions".into()));
    }
    services
        .db
        .execute(
            "DELETE FROM short_links WHERE id = ? AND organization_id = ?",
            &[DbValue::from(id), DbValue::from(ctx.org_id.clone())],
        )
        .await?;
    Ok(ApiResponse::ok(&json!({ "ok": true })))
}

// =============================================================================
// Notifications & Announcements
// =============================================================================

async fn list_notifications(
    services: &AppServices,
    ctx: &AuthContext,
) -> Result<ApiResponse, AppError> {
    let rows = services
        .db
        .query(
            "SELECT * FROM notifications \
             WHERE organization_id = ? AND (user_id IS NULL OR user_id = ?) \
             ORDER BY created_at DESC LIMIT 100",
            &[
                DbValue::from(ctx.org_id.clone()),
                DbValue::from(ctx.user_id.clone()),
            ],
        )
        .await?;

    let mut unread_count = 0i64;
    let notifications: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            if r.get_str("read_at").is_none() {
                unread_count += 1;
            }
            json!({
                "id": r.get_str("id"),
                "level": r.get_str("level"),
                "title": r.get_str("title"),
                "content": r.get_str("content"),
                "link": r.get_str("link"),
                "read_at": r.get_str("read_at"),
                "created_at": r.get_str("created_at"),
            })
        })
        .collect();

    Ok(ApiResponse::ok(&json!({
        "notifications": notifications,
        "unread_count": unread_count,
    })))
}

async fn mark_notifications_read(
    services: &AppServices,
    ctx: &AuthContext,
) -> Result<ApiResponse, AppError> {
    let now = services.now_rfc3339();
    services
        .db
        .execute(
            "UPDATE notifications SET read_at = ? \
             WHERE organization_id = ? AND (user_id IS NULL OR user_id = ?) AND read_at IS NULL",
            &[
                DbValue::from(now.clone()),
                DbValue::from(ctx.org_id.clone()),
                DbValue::from(ctx.user_id.clone()),
            ],
        )
        .await?;
    let _ = services
        .db
        .execute(
            "UPDATE users SET last_read_notifications_at = ? WHERE id = ?",
            &[DbValue::from(now), DbValue::from(ctx.user_id.clone())],
        )
        .await;
    Ok(ApiResponse::ok(&json!({ "ok": true })))
}

async fn list_announcements(services: &AppServices) -> Result<ApiResponse, AppError> {
    let rows = services
        .db
        .query(
            "SELECT * FROM announcements WHERE active = 1 ORDER BY created_at DESC LIMIT 20",
            &[],
        )
        .await?;
    let announcements: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            json!({
                "id": r.get_str("id"),
                "title": r.get_str("title"),
                "description": r.get_str("description"),
                "color": r.get_str("color"),
                "created_at": r.get_str("created_at"),
            })
        })
        .collect();
    Ok(ApiResponse::ok(&json!({ "announcements": announcements })))
}

#[derive(Deserialize)]
struct CreateAnnouncementReq {
    title: String,
    description: String,
    #[serde(default = "default_info")]
    color: String,
}
fn default_info() -> String {
    "INFO".into()
}

async fn create_announcement(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.is_super_admin {
        return Err(AppError::Forbidden("SuperAdmin privileges required".into()));
    }
    let body: CreateAnnouncementReq = req.json()?;
    let color = body.color.to_ascii_uppercase();
    if !matches!(color.as_str(), "INFO" | "WARNING" | "ERROR") {
        return Err(AppError::BadRequest(
            "color must be INFO, WARNING, or ERROR".into(),
        ));
    }
    let id = services.new_id();
    let now = services.now_rfc3339();
    services
        .db
        .execute(
            "INSERT INTO announcements (id, title, description, color, active, created_at) VALUES (?, ?, ?, ?, 1, ?)",
            &[
                DbValue::from(id.clone()),
                DbValue::from(body.title.trim()),
                DbValue::from(body.description.trim()),
                DbValue::from(color.clone()),
                DbValue::from(now.clone()),
            ],
        )
        .await?;
    Ok(ApiResponse::created(&json!({
        "announcement": {
            "id": id,
            "title": body.title.trim(),
            "description": body.description.trim(),
            "color": color,
            "created_at": now,
        }
    })))
}

async fn delete_announcement(
    services: &AppServices,
    ctx: &AuthContext,
    id: &str,
) -> Result<ApiResponse, AppError> {
    if !ctx.is_super_admin {
        return Err(AppError::Forbidden("SuperAdmin privileges required".into()));
    }
    services
        .db
        .execute(
            "UPDATE announcements SET active = 0 WHERE id = ?",
            &[DbValue::from(id)],
        )
        .await?;
    Ok(ApiResponse::ok(&json!({ "ok": true })))
}
