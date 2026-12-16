//! AI Content Generator & Copilot Chat routes (`/api/v1/ai/*`).

use crate::ai::{copilot_chat, generate_content, AiGenerateRequest};
use crate::api::AuthContext;
use crate::jobs::AppServices;
use crate::ports::{ApiRequest, ApiResponse, AppError, DbValue};
use serde::Deserialize;
use serde_json::{json, Value};

pub async fn handle(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
    method: &str,
    path: &str,
) -> Result<ApiResponse, AppError> {
    if path == "/api/v1/ai/generate" && method == "POST" {
        if !ctx.role.can_edit_posts() {
            return Err(AppError::Forbidden("Insufficient permissions".into()));
        }
        let body: AiGenerateRequest = req.json()?;
        let out = generate_content(services, &ctx.org_id, body).await?;
        return Ok(ApiResponse::ok(&out));
    }

    if path == "/api/v1/ai/conversations" {
        return match method {
            "GET" => list_conversations(services, ctx).await,
            "POST" => create_conversation(services, ctx, req).await,
            _ => Err(AppError::NotFound(
                "AI conversations route not found".into(),
            )),
        };
    }

    if let Some(rest) = path.strip_prefix("/api/v1/ai/conversations/") {
        if let Some((id, sub)) = rest.split_once('/') {
            return match (method, sub) {
                ("GET", "messages") => list_messages(services, ctx, id).await,
                ("POST", "chat") => chat_in_conversation(services, ctx, id, req).await,
                _ => Err(AppError::NotFound(
                    "AI conversation action not found".into(),
                )),
            };
        } else if method == "DELETE" && !rest.is_empty() {
            let now = services.now_rfc3339();
            services
                .db
                .execute(
                    "UPDATE ai_conversations SET deleted_at = ? WHERE id = ? AND organization_id = ? AND user_id = ?",
                    &[
                        DbValue::from(now),
                        DbValue::from(rest),
                        DbValue::from(ctx.org_id.clone()),
                        DbValue::from(ctx.user_id.clone()),
                    ],
                )
                .await?;
            return Ok(ApiResponse::ok(&json!({ "ok": true })));
        }
    }

    Err(AppError::NotFound("AI route not found".into()))
}

async fn list_conversations(
    services: &AppServices,
    ctx: &AuthContext,
) -> Result<ApiResponse, AppError> {
    let rows = services
        .db
        .query(
            "SELECT id, title, model, created_at, updated_at FROM ai_conversations \
             WHERE organization_id = ? AND user_id = ? AND deleted_at IS NULL \
             ORDER BY updated_at DESC LIMIT 50",
            &[
                DbValue::from(ctx.org_id.clone()),
                DbValue::from(ctx.user_id.clone()),
            ],
        )
        .await?;

    let conversations: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            json!({
                "id": r.get_str("id"),
                "title": r.get_str("title"),
                "model": r.get_str("model"),
                "created_at": r.get_str("created_at"),
                "updated_at": r.get_str("updated_at"),
            })
        })
        .collect();

    Ok(ApiResponse::ok(&json!({ "conversations": conversations })))
}

#[derive(Deserialize, Default)]
struct CreateConvReq {
    title: Option<String>,
}

async fn create_conversation(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_edit_posts() {
        return Err(AppError::Forbidden(
            "Insufficient permissions to start AI conversations".into(),
        ));
    }
    let body: CreateConvReq = if req.body.is_empty() {
        CreateConvReq::default()
    } else {
        req.json()?
    };
    let id = services.new_id();
    let now = services.now_rfc3339();
    services
        .db
        .execute(
            "INSERT INTO ai_conversations (id, organization_id, user_id, title, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?)",
            &[
                DbValue::from(id.clone()),
                DbValue::from(ctx.org_id.clone()),
                DbValue::from(ctx.user_id.clone()),
                DbValue::from(body.title.clone()),
                DbValue::from(now.clone()),
                DbValue::from(now.clone()),
            ],
        )
        .await?;

    Ok(ApiResponse::created(&json!({
        "conversation": {
            "id": id,
            "title": body.title,
            "created_at": now,
            "updated_at": now,
        }
    })))
}

async fn list_messages(
    services: &AppServices,
    ctx: &AuthContext,
    conversation_id: &str,
) -> Result<ApiResponse, AppError> {
    // H-6: Verify conversation belongs to the authenticated user & org
    let _ = services
        .db
        .query_one(
            "SELECT id FROM ai_conversations \
             WHERE id = ? AND organization_id = ? AND user_id = ? AND deleted_at IS NULL",
            &[
                DbValue::from(conversation_id),
                DbValue::from(ctx.org_id.clone()),
                DbValue::from(ctx.user_id.clone()),
            ],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("AI conversation not found".into()))?;

    let rows = services
        .db
        .query(
            "SELECT id, conversation_id, role, content, tokens_used, created_at \
             FROM ai_messages WHERE conversation_id = ? AND organization_id = ? \
             ORDER BY created_at ASC LIMIT 200",
            &[
                DbValue::from(conversation_id),
                DbValue::from(ctx.org_id.clone()),
            ],
        )
        .await?;

    let messages: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            json!({
                "id": r.get_str("id"),
                "conversation_id": r.get_str("conversation_id"),
                "role": r.get_str("role"),
                "content": r.get_str("content"),
                "tokens_used": r.get_i64("tokens_used"),
                "created_at": r.get_str("created_at"),
            })
        })
        .collect();

    Ok(ApiResponse::ok(&json!({ "messages": messages })))
}

#[derive(Deserialize)]
struct ChatReq {
    message: String,
}

async fn chat_in_conversation(
    services: &AppServices,
    ctx: &AuthContext,
    conversation_id: &str,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_edit_posts() {
        return Err(AppError::Forbidden(
            "Insufficient permissions to chat with AI Copilot".into(),
        ));
    }
    let body: ChatReq = req.json()?;
    let assistant_message = copilot_chat(
        services,
        &ctx.org_id,
        &ctx.user_id,
        conversation_id,
        &body.message,
    )
    .await?;
    Ok(ApiResponse::ok(
        &json!({ "assistant_message": assistant_message }),
    ))
}
