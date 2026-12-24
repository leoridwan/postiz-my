//! Providers Setup Wizard, Customers/Clients, and Social Integrations (`/api/v1/providers*`,
//! `/api/v1/customers*`, `/api/v1/integrations*`).

use crate::api::{record_audit, AuthContext};
use crate::crypto::{decrypt_secret, encrypt_secret, sha256_hex};
use crate::domain::{unix_to_rfc3339, IntegrationDto};
use crate::jobs::{process_refresh_token, resolve_provider_client_config, AppServices};
use crate::ports::{ApiRequest, ApiResponse, AppError, DbValue};
use crate::providers::{
    AuthKind, AuthenticateParams, IntegrationContext, ProviderRuntime, StorageMediaSource,
};
use crate::security::{can_access_customer, validate_outbound_url};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;

pub async fn handle(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
    method: &str,
    path: &str,
) -> Result<ApiResponse, AppError> {
    // Providers & Setup Wizard
    if path == "/api/v1/providers" && method == "GET" {
        return list_providers(services, ctx).await;
    }
    if path == "/api/v1/providers/configs" && method == "GET" {
        return list_provider_configs(services, ctx).await;
    }
    if let Some(rest) = path.strip_prefix("/api/v1/providers/configs/") {
        if let Some(pid) = rest.strip_suffix("/test") {
            if method == "POST" {
                return test_provider_config(services, ctx, pid).await;
            }
        } else if !rest.contains('/') && method == "PUT" {
            return upsert_provider_config(services, ctx, rest, req).await;
        }
    }

    // Customers / Agency Clients
    if path == "/api/v1/customers" {
        return match method {
            "GET" => list_customers(services, ctx).await,
            "POST" => create_customer(services, ctx, req).await,
            _ => Err(AppError::NotFound("Customers route not found".into())),
        };
    }
    if let Some(cid) = path.strip_prefix("/api/v1/customers/") {
        if !cid.contains('/') {
            return match method {
                "PUT" => update_customer(services, ctx, cid, req).await,
                "DELETE" => delete_customer(services, ctx, cid).await,
                _ => Err(AppError::NotFound("Customer route not found".into())),
            };
        }
    }

    // Integrations / Social Channels
    if path == "/api/v1/integrations" && method == "GET" {
        return list_integrations(services, ctx).await;
    }
    if path == "/api/v1/integrations/demo-connect" && method == "POST" {
        return demo_connect(services, ctx, req).await;
    }
    if path == "/api/v1/integrations/facebook/system-user-token" && method == "POST" {
        return facebook_system_user_token(services, ctx, req).await;
    }
    if let Some(pid) = path.strip_prefix("/api/v1/integrations/auth-url/") {
        if method == "GET" && !pid.contains('/') {
            return get_auth_url(services, ctx, pid, req).await;
        }
    }
    if let Some(pid) = path.strip_prefix("/api/v1/integrations/connect/") {
        if method == "POST" && !pid.contains('/') {
            return connect_provider(services, ctx, pid, req).await;
        }
    }
    if let Some(rest) = path.strip_prefix("/api/v1/integrations/") {
        if let Some((id, sub)) = rest.split_once('/') {
            return match (method, sub) {
                ("POST", "select-target") => select_target(services, ctx, id, req).await,
                ("POST", "refresh") => refresh_integration(services, ctx, id).await,
                _ => Err(AppError::NotFound("Integration action not found".into())),
            };
        } else if !rest.is_empty() {
            return match method {
                "PUT" => update_integration(services, ctx, rest, req).await,
                "DELETE" => delete_integration(services, ctx, rest).await,
                _ => Err(AppError::NotFound("Integration route not found".into())),
            };
        }
    }

    Err(AppError::NotFound("Integrations route not found".into()))
}

/// Public browser callback that redirects OAuth `code` & `state` back into the React SPA
/// on the same origin so the frontend can finalize `/api/v1/integrations/connect/:provider_id`.
pub async fn oauth_browser_callback(
    services: &AppServices,
    req: &ApiRequest,
    provider_id: &str,
) -> Result<ApiResponse, AppError> {
    let code = req.query.get("code").cloned().unwrap_or_default();
    let state = req.query.get("state").cloned().unwrap_or_default();
    let error = req.query.get("error").cloned().unwrap_or_default();

    let mut target = format!(
        "{}/integrations/callback/{}",
        services.config.app_url.trim_end_matches('/'),
        urlencoding::encode(provider_id)
    );
    let mut sep = '?';
    if !code.is_empty() {
        target.push_str(&format!("{sep}code={}", urlencoding::encode(&code)));
        sep = '&';
    }
    if !state.is_empty() {
        target.push_str(&format!("{sep}state={}", urlencoding::encode(&state)));
        sep = '&';
    }
    if !error.is_empty() {
        target.push_str(&format!("{sep}error={}", urlencoding::encode(&error)));
    }
    Ok(ApiResponse::redirect(&target, false))
}

async fn list_providers(
    services: &AppServices,
    ctx: &AuthContext,
) -> Result<ApiResponse, AppError> {
    let caps_list = services.providers.list_capabilities();
    let mut out = Vec::with_capacity(caps_list.len());

    for caps in caps_list {
        let (cfg, source) =
            resolve_provider_client_config(services, &ctx.org_id, caps.identifier, None)
                .await
                .unwrap_or_else(|_| (Default::default(), "none"));

        let requires_app_creds = matches!(
            caps.auth_kind,
            AuthKind::OAuth2 | AuthKind::OAuth2Pkce | AuthKind::OAuth2DynamicInstance
        );
        let configured = if requires_app_creds {
            !cfg.client_id.trim().is_empty() || caps.auth_kind == AuthKind::OAuth2DynamicInstance
        } else {
            true
        };

        let mut val = serde_json::to_value(&caps).unwrap_or_else(|_| json!({}));
        if let Value::Object(ref mut map) = val {
            map.insert("configured".into(), json!(configured));
            map.insert("config_source".into(), json!(source));
            map.insert(
                "callback_url".into(),
                json!(services.callback_url(caps.identifier)),
            );
        }
        out.push(val);
    }

    Ok(ApiResponse::ok(&json!({ "providers": out })))
}

async fn list_provider_configs(
    services: &AppServices,
    ctx: &AuthContext,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_manage_providers() {
        return Err(AppError::Forbidden("ADMIN or OWNER role required".into()));
    }

    let mut configs = Vec::new();
    for caps in services.providers.list_capabilities() {
        let (cfg, source) =
            resolve_provider_client_config(services, &ctx.org_id, caps.identifier, None).await?;
        configs.push(json!({
            "provider_id": caps.identifier,
            "display_name": caps.display_name,
            "client_id": if cfg.client_id.is_empty() { Value::Null } else { json!(cfg.client_id) },
            "has_secret": cfg.client_secret.as_ref().map(|s| !s.is_empty()).unwrap_or(false),
            "enabled": true,
            "source": source,
            "callback_url": services.callback_url(caps.identifier),
        }));
    }

    // Also include AI provider config summary (with safe non-secret extra_config: base_url & model)
    let ai_row = services
        .db
        .query_one(
            "SELECT client_id, client_secret_enc, extra_config_enc, enabled FROM provider_configs \
             WHERE provider_id = 'ai' AND (organization_id = ? OR organization_id IS NULL) \
             ORDER BY CASE WHEN organization_id IS NOT NULL THEN 0 ELSE 1 END LIMIT 1",
            &[DbValue::from(ctx.org_id.clone())],
        )
        .await?;
    let ai_has_env = services.config.ai_api_key.is_some()
        || services.config.env_var("OPENAI_API_KEY").is_some()
        || services.config.env_var("OPENROUTER_API_KEY").is_some();
    let (ai_source, ai_has_secret, ai_model, ai_base_url) = if let Some(r) = ai_row {
        let extra_val: Value = r
            .get_str("extra_config_enc")
            .and_then(|enc| decrypt_secret(&services.config.master_key, &enc).ok())
            .and_then(|plain| serde_json::from_str(&plain).ok())
            .unwrap_or_else(|| json!({}));
        let base_url = extra_val
            .get("base_url")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| services.config.ai_base_url.clone());
        let model = extra_val
            .get("model")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.to_string())
            .or_else(|| r.get_str("client_id").filter(|s| !s.trim().is_empty()))
            .unwrap_or_else(|| services.config.ai_model.clone());
        (
            "db",
            r.get_str("client_secret_enc")
                .map(|s| !s.is_empty())
                .unwrap_or(false),
            model,
            base_url,
        )
    } else if ai_has_env {
        (
            "env",
            true,
            services.config.ai_model.clone(),
            services.config.ai_base_url.clone(),
        )
    } else {
        (
            "none",
            false,
            services.config.ai_model.clone(),
            services.config.ai_base_url.clone(),
        )
    };
    configs.push(json!({
        "provider_id": "ai",
        "display_name": "AI Copywriter & Copilot (OpenAI-Compatible)",
        "client_id": ai_model,
        "has_secret": ai_has_secret,
        "enabled": true,
        "source": ai_source,
        "callback_url": Value::Null,
        "extra_config": {
            "base_url": ai_base_url,
            "model": ai_model,
        },
    }));

    Ok(ApiResponse::ok(&json!({ "configs": configs })))
}

#[derive(Deserialize)]
struct UpsertProviderConfigReq {
    client_id: Option<String>,
    client_secret: Option<String>,
    extra_config: Option<Value>,
    enabled: Option<bool>,
}

async fn upsert_provider_config(
    services: &AppServices,
    ctx: &AuthContext,
    provider_id: &str,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_manage_providers() {
        return Err(AppError::Forbidden("ADMIN or OWNER role required".into()));
    }
    if provider_id != "ai" && services.providers.get(provider_id).is_none() {
        return Err(AppError::NotFound(format!(
            "Unknown provider '{provider_id}'"
        )));
    }

    let body: UpsertProviderConfigReq = req.json()?;
    // S-10: SSRF-validate custom base_url / instance_url saved in provider_configs (e.g., AI provider)
    if let Some(ref extra) = body.extra_config {
        for url_key in ["base_url", "instance_url"] {
            if let Some(u) = extra
                .get(url_key)
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                validate_outbound_url(u, !services.config.is_production())?;
            }
        }
    }
    let now = services.now_rfc3339();
    let id = services.new_id();

    let secret_enc = match body.client_secret.as_deref() {
        Some(s) if !s.trim().is_empty() => {
            Some(encrypt_secret(&services.config.master_key, s.trim())?)
        }
        _ => None,
    };
    let extra_enc = match body.extra_config {
        Some(v) => Some(encrypt_secret(&services.config.master_key, &v.to_string())?),
        None => None,
    };
    let enabled = body.enabled.unwrap_or(true);

    services
        .db
        .execute(
            "INSERT INTO provider_configs (id, organization_id, provider_id, client_id, client_secret_enc, extra_config_enc, enabled, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT(organization_id, provider_id) WHERE organization_id IS NOT NULL \
             DO UPDATE SET \
               client_id = COALESCE(excluded.client_id, provider_configs.client_id), \
               client_secret_enc = COALESCE(excluded.client_secret_enc, provider_configs.client_secret_enc), \
               extra_config_enc = COALESCE(excluded.extra_config_enc, provider_configs.extra_config_enc), \
               enabled = excluded.enabled, \
               updated_at = excluded.updated_at",
            &[
                DbValue::from(id),
                DbValue::from(ctx.org_id.clone()),
                DbValue::from(provider_id),
                DbValue::from(body.client_id.map(|s| s.trim().to_string())),
                DbValue::from(secret_enc),
                DbValue::from(extra_enc),
                DbValue::from(enabled),
                DbValue::from(now),
            ],
        )
        .await?;

    record_audit(
        services,
        Some(&ctx.org_id),
        Some(&ctx.user_id),
        "provider.config_updated",
        "provider_config",
        Some(provider_id),
        Some(json!({ "enabled": enabled })),
    )
    .await;

    Ok(ApiResponse::ok(&json!({ "ok": true })))
}

async fn test_provider_config(
    services: &AppServices,
    ctx: &AuthContext,
    provider_id: &str,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_manage_providers() {
        return Err(AppError::Forbidden("ADMIN or OWNER role required".into()));
    }

    if provider_id == "ai" {
        return match crate::ai::test_ai_connection(services, &ctx.org_id).await {
            Ok((provider_label, actual_model, endpoint)) => Ok(ApiResponse::ok(&json!({
                "ok": true,
                "message": format!("AI connection verified ({provider_label} / {actual_model})"),
                "details": { "endpoint": endpoint, "model": actual_model },
            }))),
            Err(e) => Ok(ApiResponse::ok(&json!({
                "ok": false,
                "message": e.to_string(),
            }))),
        };
    }

    let provider = services
        .providers
        .get(provider_id)
        .ok_or_else(|| AppError::NotFound(format!("Unknown provider '{provider_id}'")))?;
    let (cfg, source) =
        resolve_provider_client_config(services, &ctx.org_id, provider_id, None).await?;
    let caps = provider.capabilities();

    let media_source = StorageMediaSource {
        storage: services.storage.as_ref(),
        http: services.http.as_ref(),
    };
    let rt = ProviderRuntime {
        http: services.http.as_ref(),
        media: &media_source,
        config: &cfg,
        now_unix: services.now_unix(),
    };

    match provider.generate_auth_url(&rt).await {
        Ok(resp) => Ok(ApiResponse::ok(&json!({
            "ok": true,
            "message": format!("{} credentials valid (source: {source})", caps.display_name),
            "details": { "auth_url_preview": resp.url, "callback_url": cfg.redirect_uri },
        }))),
        Err(e) => Ok(ApiResponse::ok(&json!({
            "ok": false,
            "message": e.to_string(),
            "details": { "source": source, "callback_url": cfg.redirect_uri },
        }))),
    }
}

// =============================================================================
// Customers (Agency Clients)
// =============================================================================

async fn list_customers(
    services: &AppServices,
    ctx: &AuthContext,
) -> Result<ApiResponse, AppError> {
    let rows = services
        .db
        .query(
            "SELECT id, name, color, notes, created_at FROM customers \
             WHERE organization_id = ? AND deleted_at IS NULL ORDER BY name ASC",
            &[DbValue::from(ctx.org_id.clone())],
        )
        .await?;

    let customers: Vec<Value> = rows
        .into_iter()
        .filter(|r| {
            let cid = r.get_str("id");
            can_access_customer(ctx.customer_ids.as_deref(), cid.as_deref())
        })
        .map(|r| {
            json!({
                "id": r.get_str("id"),
                "name": r.get_str("name"),
                "color": r.get_str("color"),
                "notes": r.get_str("notes"),
                "created_at": r.get_str("created_at"),
            })
        })
        .collect();

    Ok(ApiResponse::ok(&json!({ "customers": customers })))
}

#[derive(Deserialize)]
struct CustomerReq {
    name: String,
    color: Option<String>,
    notes: Option<String>,
}

async fn create_customer(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_edit_posts() {
        return Err(AppError::Forbidden("Insufficient permissions".into()));
    }
    let body: CustomerReq = req.json()?;
    let name = body.name.trim().to_string();
    if name.is_empty() {
        return Err(AppError::BadRequest("Customer name is required".into()));
    }

    let id = services.new_id();
    let now = services.now_rfc3339();
    services
        .db
        .execute(
            "INSERT INTO customers (id, organization_id, name, color, notes, created_at) VALUES (?, ?, ?, ?, ?, ?)",
            &[
                DbValue::from(id.clone()),
                DbValue::from(ctx.org_id.clone()),
                DbValue::from(name.clone()),
                DbValue::from(body.color.clone()),
                DbValue::from(body.notes.clone()),
                DbValue::from(now.clone()),
            ],
        )
        .await?;

    Ok(ApiResponse::created(&json!({
        "customer": {
            "id": id,
            "name": name,
            "color": body.color,
            "notes": body.notes,
            "created_at": now,
        }
    })))
}

#[derive(Deserialize)]
struct UpdateCustomerReq {
    name: Option<String>,
    color: Option<String>,
    notes: Option<String>,
}

async fn update_customer(
    services: &AppServices,
    ctx: &AuthContext,
    id: &str,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_edit_posts() {
        return Err(AppError::Forbidden("Insufficient permissions".into()));
    }
    ctx.require_customer_access(Some(id))?;
    let body: UpdateCustomerReq = req.json()?;
    let clean_name = body
        .name
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    services
        .db
        .execute(
            "UPDATE customers SET name = COALESCE(?, name), color = COALESCE(?, color), notes = COALESCE(?, notes) \
             WHERE id = ? AND organization_id = ? AND deleted_at IS NULL",
            &[
                DbValue::from(clean_name),
                DbValue::from(body.color),
                DbValue::from(body.notes),
                DbValue::from(id),
                DbValue::from(ctx.org_id.clone()),
            ],
        )
        .await?;

    let row = services
        .db
        .query_one(
            "SELECT id, name, color, notes, created_at FROM customers WHERE id = ? AND organization_id = ?",
            &[DbValue::from(id), DbValue::from(ctx.org_id.clone())],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("Customer not found".into()))?;

    Ok(ApiResponse::ok(&json!({
        "customer": {
            "id": row.get_str("id"),
            "name": row.get_str("name"),
            "color": row.get_str("color"),
            "notes": row.get_str("notes"),
            "created_at": row.get_str("created_at"),
        }
    })))
}

async fn delete_customer(
    services: &AppServices,
    ctx: &AuthContext,
    id: &str,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_manage_org() {
        return Err(AppError::Forbidden("ADMIN or OWNER role required".into()));
    }
    let now = services.now_rfc3339();
    services
        .db
        .execute(
            "UPDATE customers SET deleted_at = ? WHERE id = ? AND organization_id = ?",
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
// Social Integrations / Channels
// =============================================================================

pub async fn list_integrations(
    services: &AppServices,
    ctx: &AuthContext,
) -> Result<ApiResponse, AppError> {
    let rows = services
        .db
        .query(
            "SELECT * FROM integrations WHERE organization_id = ? AND deleted_at IS NULL ORDER BY created_at ASC",
            &[DbValue::from(ctx.org_id.clone())],
        )
        .await?;

    let integrations: Vec<IntegrationDto> = rows
        .iter()
        .filter(|r| {
            can_access_customer(
                ctx.customer_ids.as_deref(),
                r.get_str("customer_id").as_deref(),
            )
        })
        .filter_map(|r| IntegrationDto::from_row(r).ok())
        .collect();

    Ok(ApiResponse::ok(&json!({ "integrations": integrations })))
}

async fn get_auth_url(
    services: &AppServices,
    ctx: &AuthContext,
    provider_id: &str,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_schedule_direct() {
        return Err(AppError::Forbidden(
            "Insufficient permissions to connect channels".into(),
        ));
    }

    let provider = services
        .providers
        .get(provider_id)
        .ok_or_else(|| AppError::NotFound(format!("Unknown provider '{provider_id}'")))?;

    let instance_url = req
        .query
        .get("instance_url")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    if let Some(ref inst) = instance_url {
        validate_outbound_url(inst, !services.config.is_production())?;
    }

    let (mut client_cfg, _) =
        resolve_provider_client_config(services, &ctx.org_id, provider_id, instance_url.clone())
            .await?;

    let media_source = StorageMediaSource {
        storage: services.storage.as_ref(),
        http: services.http.as_ref(),
    };

    // M-10: Dynamically register Mastodon custom instance app and preserve client_secret encrypted in oauth_states
    let mut dynamic_client: Option<(String, String)> = None;
    let mut resolved_instance = instance_url.clone();
    if provider_id == "mastodon-custom" && client_cfg.client_id.trim().is_empty() {
        let rt_reg = ProviderRuntime {
            http: services.http.as_ref(),
            media: &media_source,
            config: &client_cfg,
            now_unix: services.now_unix(),
        };
        let (inst_base, cid, csec) = crate::providers::mastodon::register_dynamic_app_for_instance(
            &rt_reg,
            instance_url.as_deref(),
        )
        .await
        .map_err(|e| AppError::BadRequest(e.to_string()))?;
        resolved_instance = Some(inst_base.clone());
        client_cfg.instance_url = Some(inst_base);
        client_cfg.client_id = cid.clone();
        client_cfg.client_secret = Some(csec.clone());
        dynamic_client = Some((cid, csec));
    }

    let rt = ProviderRuntime {
        http: services.http.as_ref(),
        media: &media_source,
        config: &client_cfg,
        now_unix: services.now_unix(),
    };

    let auth_resp = provider
        .generate_auth_url(&rt)
        .await
        .map_err(|e| AppError::BadRequest(e.to_string()))?;

    // Persist OAuth state + PKCE verifier + encrypted extra (instance_url & dynamic Mastodon client_secret)
    let expires_at = unix_to_rfc3339(services.now_unix() + 900);
    let mut extra_obj = json!({ "instance_url": resolved_instance });
    if let Some((cid, csec)) = dynamic_client {
        extra_obj["client_id"] = json!(cid);
        extra_obj["client_secret"] = json!(csec);
    }
    let extra_enc = encrypt_secret(&services.config.master_key, &extra_obj.to_string())?;
    services
        .db
        .execute(
            "INSERT OR REPLACE INTO oauth_states (state, organization_id, user_id, provider_id, pkce_verifier, redirect_uri, extra_json, expires_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            &[
                DbValue::from(auth_resp.state.clone()),
                DbValue::from(ctx.org_id.clone()),
                DbValue::from(ctx.user_id.clone()),
                DbValue::from(provider_id),
                DbValue::from(auth_resp.code_verifier.clone()),
                DbValue::from(client_cfg.redirect_uri),
                DbValue::from(extra_enc),
                DbValue::from(expires_at),
            ],
        )
        .await?;

    Ok(ApiResponse::ok(&json!({
        "url": auth_resp.url,
        "state": auth_resp.state,
    })))
}

#[derive(Deserialize)]
struct ConnectProviderReq {
    code: Option<String>,
    state: Option<String>,
    #[serde(default)]
    custom_fields: HashMap<String, String>,
    instance_url: Option<String>,
}

async fn connect_provider(
    services: &AppServices,
    ctx: &AuthContext,
    provider_id: &str,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_schedule_direct() {
        return Err(AppError::Forbidden(
            "Insufficient permissions to connect channels".into(),
        ));
    }

    let provider = services
        .providers
        .get(provider_id)
        .ok_or_else(|| AppError::NotFound(format!("Unknown provider '{provider_id}'")))?;
    let caps = provider.capabilities();

    let mut body: ConnectProviderReq = req.json()?;
    let mut pkce_verifier: Option<String> = None;
    let mut instance_url = body.instance_url.clone();

    let is_oauth2_flow = matches!(
        caps.auth_kind,
        AuthKind::OAuth2 | AuthKind::OAuth2Pkce | AuthKind::OAuth2DynamicInstance
    ) || (caps.auth_kind == AuthKind::WebhookOrBot
        && body
            .custom_fields
            .get("webhook_url")
            .map(|s| s.trim().is_empty())
            .unwrap_or(true)
        && body
            .code
            .as_deref()
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false));

    // H-1: Strictly require and atomically consume server-side OAuth state for OAuth2 flows
    let now_rfc = services.now_rfc3339();
    if let Some(st) = body
        .state
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let state_row = services
            .db
            .query_one(
                "SELECT pkce_verifier, extra_json FROM oauth_states \
                 WHERE state = ? AND organization_id = ? AND user_id = ? AND provider_id = ? AND expires_at > ?",
                &[
                    DbValue::from(st),
                    DbValue::from(ctx.org_id.clone()),
                    DbValue::from(ctx.user_id.clone()),
                    DbValue::from(provider_id),
                    DbValue::from(now_rfc.clone()),
                ],
            )
            .await?;

        match state_row {
            Some(row) => {
                let deleted = services
                    .db
                    .execute(
                        "DELETE FROM oauth_states WHERE state = ? AND organization_id = ? AND user_id = ?",
                        &[
                            DbValue::from(st),
                            DbValue::from(ctx.org_id.clone()),
                            DbValue::from(ctx.user_id.clone()),
                        ],
                    )
                    .await?;
                if deleted == 0 {
                    return Err(AppError::Unauthorized(
                        "OAuth state has already been consumed".into(),
                    ));
                }
                pkce_verifier = row.get_str("pkce_verifier");
                if let Some(raw_extra) = row.get_str("extra_json") {
                    let plain = decrypt_secret(&services.config.master_key, &raw_extra)
                        .unwrap_or(raw_extra);
                    if let Ok(v) = serde_json::from_str::<Value>(&plain) {
                        if instance_url.is_none() {
                            instance_url = v
                                .get("instance_url")
                                .and_then(|u| u.as_str())
                                .map(|s| s.to_string());
                        }
                        // M-10: Restore dynamically registered Mastodon client_id & client_secret
                        if let Some(cid) = v.get("client_id").and_then(|s| s.as_str()) {
                            body.custom_fields
                                .entry("client_id".into())
                                .or_insert_with(|| cid.to_string());
                        }
                        if let Some(csec) = v.get("client_secret").and_then(|s| s.as_str()) {
                            body.custom_fields
                                .entry("client_secret".into())
                                .or_insert_with(|| csec.to_string());
                        }
                    }
                }
            }
            None if is_oauth2_flow => {
                return Err(AppError::Unauthorized(
                    "Invalid, expired, or mismatched OAuth state parameter".into(),
                ));
            }
            None => {}
        }
    } else if is_oauth2_flow {
        return Err(AppError::BadRequest(
            "Missing required OAuth state parameter".into(),
        ));
    }

    if let Some(ref inst) = instance_url {
        validate_outbound_url(inst, !services.config.is_production())?;
    }

    let (client_cfg, _) =
        resolve_provider_client_config(services, &ctx.org_id, provider_id, instance_url.clone())
            .await?;

    let media_source = StorageMediaSource {
        storage: services.storage.as_ref(),
        http: services.http.as_ref(),
    };
    let rt = ProviderRuntime {
        http: services.http.as_ref(),
        media: &media_source,
        config: &client_cfg,
        now_unix: services.now_unix(),
    };

    let auth_details = provider
        .authenticate(
            &rt,
            AuthenticateParams {
                code: body.code.unwrap_or_default(),
                code_verifier: pkce_verifier,
                state: body.state,
                custom_fields: body.custom_fields,
            },
        )
        .await
        .map_err(|e| AppError::BadRequest(e.to_string()))?;

    let access_enc = encrypt_secret(&services.config.master_key, &auth_details.access_token)?;
    let refresh_enc = match auth_details.refresh_token.as_deref() {
        Some(r) if !r.trim().is_empty() => Some(encrypt_secret(&services.config.master_key, r)?),
        _ => None,
    };
    let expires_at = auth_details
        .expires_in_secs
        .map(|s| unix_to_rfc3339(services.now_unix() + s));
    let scopes_json =
        serde_json::to_string(&auth_details.granted_scopes).unwrap_or_else(|_| "[]".into());
    let now = services.now_rfc3339();
    let new_id = services.new_id();
    let in_between = caps.requires_two_step_target;
    // Two-step providers (Facebook Pages, YouTube, ...) first land in a
    // separate pending row. Authenticating an account whose first channel
    // is already connected must never flip that live channel back to
    // in-between or overwrite it: the real channels are upserted by their
    // own Page/channel id in `select_target`, and the pending row is then
    // retired. This is what lets one org hold many Pages/channels.
    let stored_internal_id = if in_between {
        format!("pending:{}", auth_details.account_id)
    } else {
        auth_details.account_id.clone()
    };

    // Upsert by (organization_id, provider_id, internal_id)
    services
        .db
        .execute(
            "INSERT INTO integrations \
             (id, organization_id, provider_id, internal_id, name, profile_handle, picture_url, \
              access_token_enc, refresh_token_enc, token_expires_at, scopes_json, additional_settings_json, \
              custom_instance_url, in_between_steps, disabled, refresh_needed, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, 0, ?, ?) \
             ON CONFLICT(organization_id, provider_id, internal_id) WHERE deleted_at IS NULL \
             DO UPDATE SET \
               name = excluded.name, \
               profile_handle = excluded.profile_handle, \
               picture_url = COALESCE(excluded.picture_url, integrations.picture_url), \
               access_token_enc = excluded.access_token_enc, \
               refresh_token_enc = COALESCE(excluded.refresh_token_enc, integrations.refresh_token_enc), \
               token_expires_at = excluded.token_expires_at, \
               scopes_json = excluded.scopes_json, \
               additional_settings_json = excluded.additional_settings_json, \
               custom_instance_url = COALESCE(excluded.custom_instance_url, integrations.custom_instance_url), \
               in_between_steps = excluded.in_between_steps, \
               refresh_needed = 0, last_error = NULL, updated_at = excluded.updated_at",
            &[
                DbValue::from(new_id),
                DbValue::from(ctx.org_id.clone()),
                DbValue::from(provider_id),
                DbValue::from(stored_internal_id.clone()),
                DbValue::from(auth_details.name.clone()),
                DbValue::from(auth_details.username.clone()),
                DbValue::from(auth_details.picture_url.clone()),
                DbValue::from(access_enc),
                DbValue::from(refresh_enc),
                DbValue::from(expires_at),
                DbValue::from(scopes_json),
                DbValue::from(auth_details.metadata.to_string()),
                DbValue::from(auth_details.instance_url.clone().or(instance_url)),
                DbValue::from(in_between),
                DbValue::from(now.clone()),
                DbValue::from(now),
            ],
        )
        .await?;

    let row = services
        .db
        .query_one(
            "SELECT * FROM integrations WHERE organization_id = ? AND provider_id = ? AND internal_id = ? AND deleted_at IS NULL",
            &[
                DbValue::from(ctx.org_id.clone()),
                DbValue::from(provider_id),
                DbValue::from(stored_internal_id.clone()),
            ],
        )
        .await?
        .ok_or_else(|| AppError::Internal("Failed to reload integration".into()))?;

    let integration_dto = IntegrationDto::from_row(&row)?;

    // If 2-step target selection is required, fetch available targets now.
    // C-3: `TargetOption.access_token` is `#[serde(skip_serializing)]`, so it is NEVER returned
    // to the browser. We persist target access tokens AES-256-GCM encrypted server-side in `oauth_states`
    // so `select_target` resolves the chosen target's token securely server-side.
    let targets = if in_between {
        let ictx = IntegrationContext {
            integration_id: integration_dto.id.clone(),
            account_id: auth_details.account_id,
            profile_handle: auth_details.username,
            access_token: auth_details.access_token,
            refresh_token: auth_details.refresh_token,
            instance_url: auth_details.instance_url,
            metadata: auth_details.metadata,
        };
        let list = provider.list_targets(&rt, &ictx).await.unwrap_or_default();
        if !list.is_empty() {
            let mut target_map = serde_json::Map::new();
            for t in &list {
                target_map.insert(
                    t.id.clone(),
                    json!({
                        "name": t.name,
                        "username": t.username,
                        "picture_url": t.picture_url,
                        "access_token": t.access_token,
                        "metadata": t.metadata,
                    }),
                );
            }
            if let Ok(enc_targets) = encrypt_secret(
                &services.config.master_key,
                &Value::Object(target_map).to_string(),
            ) {
                let state_key = format!("targets:{}", integration_dto.id);
                let exp = unix_to_rfc3339(services.now_unix() + 900);
                let _ = services
                    .db
                    .execute(
                        "INSERT OR REPLACE INTO oauth_states (state, organization_id, user_id, provider_id, extra_json, expires_at) \
                         VALUES (?, ?, ?, ?, ?, ?)",
                        &[
                            DbValue::from(state_key),
                            DbValue::from(ctx.org_id.clone()),
                            DbValue::from(ctx.user_id.clone()),
                            DbValue::from(provider_id),
                            DbValue::from(enc_targets),
                            DbValue::from(exp),
                        ],
                    )
                    .await;
            }
        }
        list
    } else {
        Vec::new()
    };

    record_audit(
        services,
        Some(&ctx.org_id),
        Some(&ctx.user_id),
        "integration.connected",
        "integration",
        Some(&integration_dto.id),
        Some(json!({ "provider_id": provider_id })),
    )
    .await;

    Ok(ApiResponse::ok(&json!({
        "integration": integration_dto,
        "requires_target_selection": in_between,
        "targets": targets,
    })))
}

#[derive(Deserialize)]
struct SelectTargetReq {
    /// Legacy single-target field; `target_ids` is preferred.
    target_id: Option<String>,
    #[serde(default)]
    target_ids: Vec<String>,
    name: Option<String>,
    username: Option<String>,
    picture_url: Option<String>,
    metadata: Option<Value>,
}

/// One target (Facebook Page, YouTube channel, ...) resolved server-side.
struct ResolvedTarget {
    id: String,
    name: Option<String>,
    username: Option<String>,
    picture_url: Option<String>,
    access_token: Option<String>,
    metadata: Option<Value>,
}

/// Finalize a two-step connect by saving EVERY selected target as its own
/// channel. Each target is upserted by (organization, provider, target id),
/// so an org can hold many Facebook Pages and many YouTube channels,
/// reconnecting a Page/channel refreshes only that row (no unique-index
/// collision), and no other connected channel is overwritten or deleted.
async fn select_target(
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
            "SELECT * FROM integrations WHERE id = ? AND organization_id = ? AND deleted_at IS NULL",
            &[DbValue::from(id), DbValue::from(ctx.org_id.clone())],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("Integration not found".into()))?;
    ctx.require_customer_access(existing.get_str("customer_id").as_deref())?;

    let body: SelectTargetReq = req.json()?;
    let mut wanted: Vec<String> = Vec::new();
    for t in body
        .target_ids
        .iter()
        .chain(body.target_id.iter())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        if !wanted.contains(&t) {
            wanted.push(t);
        }
    }
    if wanted.is_empty() {
        return Err(AppError::BadRequest(
            "Select at least one Page/channel to connect".into(),
        ));
    }
    let now = services.now_rfc3339();
    let provider_id = existing.req_str("provider_id")?;

    // C-3: Resolve target tokens & metadata strictly server-side (never trust
    // client-supplied access_token). Client name/username/etc. are only a
    // display fallback for the legacy single-target request.
    let state_key = format!("targets:{id}");
    let mut available: HashMap<String, ResolvedTarget> = HashMap::new();

    if let Some(cached) = services
        .db
        .query_one(
            "SELECT extra_json FROM oauth_states WHERE state = ? AND organization_id = ? AND expires_at > ?",
            &[
                DbValue::from(state_key.clone()),
                DbValue::from(ctx.org_id.clone()),
                DbValue::from(now.clone()),
            ],
        )
        .await?
    {
        if let Some(enc) = cached.get_str("extra_json") {
            if let Ok(plain) = decrypt_secret(&services.config.master_key, &enc) {
                if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&plain) {
                    for (tid, entry) in map {
                        let s = |k: &str| {
                            entry
                                .get(k)
                                .and_then(|v| v.as_str())
                                .filter(|v| !v.trim().is_empty())
                                .map(|v| v.to_string())
                        };
                        available.insert(
                            tid.clone(),
                            ResolvedTarget {
                                id: tid,
                                name: s("name"),
                                username: s("username"),
                                picture_url: s("picture_url"),
                                access_token: s("access_token"),
                                metadata: entry
                                    .get("metadata")
                                    .filter(|m| !m.is_null())
                                    .cloned(),
                            },
                        );
                    }
                }
            }
        }
    }

    // Fallback: re-fetch targets live from provider using stored encrypted token if cache expired
    if available.is_empty() {
        let provider = services
            .providers
            .get(&provider_id)
            .ok_or_else(|| AppError::NotFound(format!("Unknown provider '{provider_id}'")))?;
        let stored_access = decrypt_secret(
            &services.config.master_key,
            &existing.req_str("access_token_enc")?,
        )?;
        let stored_refresh = match existing.get_str("refresh_token_enc") {
            Some(enc) if !enc.is_empty() => {
                Some(decrypt_secret(&services.config.master_key, &enc)?)
            }
            _ => None,
        };
        let existing_meta: Value = existing
            .get_str("additional_settings_json")
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_else(|| json!({}));
        let (client_cfg, _) = resolve_provider_client_config(
            services,
            &ctx.org_id,
            &provider_id,
            existing.get_str("custom_instance_url"),
        )
        .await?;
        let media_source = StorageMediaSource {
            storage: services.storage.as_ref(),
            http: services.http.as_ref(),
        };
        let rt = ProviderRuntime {
            http: services.http.as_ref(),
            media: &media_source,
            config: &client_cfg,
            now_unix: services.now_unix(),
        };
        let pending_internal = existing.req_str("internal_id")?;
        let ictx = IntegrationContext {
            integration_id: id.to_string(),
            account_id: pending_internal
                .strip_prefix("pending:")
                .unwrap_or(&pending_internal)
                .to_string(),
            profile_handle: existing.get_str("profile_handle").unwrap_or_default(),
            access_token: stored_access,
            refresh_token: stored_refresh,
            instance_url: existing.get_str("custom_instance_url"),
            metadata: existing_meta,
        };
        for t in provider
            .list_targets(&rt, &ictx)
            .await
            .map_err(|e| AppError::External(e.to_string()))?
        {
            available.insert(
                t.id.clone(),
                ResolvedTarget {
                    id: t.id,
                    name: Some(t.name),
                    username: t.username,
                    picture_url: t.picture_url,
                    access_token: t.access_token.filter(|s| !s.trim().is_empty()),
                    metadata: Some(t.metadata),
                },
            );
        }
    }

    // Every requested target must be one this account was actually granted.
    let mut selected: Vec<ResolvedTarget> = Vec::new();
    for tid in &wanted {
        match available.remove(tid) {
            Some(t) => selected.push(t),
            None => {
                return Err(AppError::BadRequest(
                    "Selected target_id is not authorized for this account".into(),
                ))
            }
        }
    }

    let single = selected.len() == 1;
    let mut saved: Vec<IntegrationDto> = Vec::new();
    for t in selected {
        // Facebook targets carry their own Page token; YouTube channels use
        // the Google account token from the pending row.
        let access_enc = match t.access_token.as_deref() {
            Some(tok) if !tok.trim().is_empty() => {
                encrypt_secret(&services.config.master_key, tok)?
            }
            _ => existing.req_str("access_token_enc")?,
        };
        let name = t
            .name
            .filter(|s| !s.trim().is_empty())
            .or_else(|| if single { body.name.clone() } else { None })
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| t.id.clone());
        let username = t
            .username
            .or_else(|| if single { body.username.clone() } else { None });
        let picture = t.picture_url.or_else(|| {
            if single {
                body.picture_url.clone()
            } else {
                None
            }
        });
        let metadata = t
            .metadata
            .or_else(|| if single { body.metadata.clone() } else { None })
            .map(|v| v.to_string())
            .or_else(|| existing.get_str("additional_settings_json"));

        services
            .db
            .execute(
                "INSERT INTO integrations \
                 (id, organization_id, customer_id, provider_id, internal_id, name, profile_handle, \
                  picture_url, access_token_enc, refresh_token_enc, token_expires_at, scopes_json, \
                  additional_settings_json, custom_instance_url, in_between_steps, disabled, \
                  refresh_needed, created_at, updated_at) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, 0, 0, ?, ?) \
                 ON CONFLICT(organization_id, provider_id, internal_id) WHERE deleted_at IS NULL \
                 DO UPDATE SET \
                   name = excluded.name, \
                   profile_handle = COALESCE(excluded.profile_handle, integrations.profile_handle), \
                   picture_url = COALESCE(excluded.picture_url, integrations.picture_url), \
                   access_token_enc = excluded.access_token_enc, \
                   refresh_token_enc = COALESCE(excluded.refresh_token_enc, integrations.refresh_token_enc), \
                   token_expires_at = excluded.token_expires_at, \
                   scopes_json = COALESCE(excluded.scopes_json, integrations.scopes_json), \
                   additional_settings_json = COALESCE(excluded.additional_settings_json, integrations.additional_settings_json), \
                   custom_instance_url = COALESCE(excluded.custom_instance_url, integrations.custom_instance_url), \
                   in_between_steps = 0, refresh_needed = 0, last_error = NULL, \
                   updated_at = excluded.updated_at",
                &[
                    DbValue::from(services.new_id()),
                    DbValue::from(ctx.org_id.clone()),
                    DbValue::from(existing.get_str("customer_id")),
                    DbValue::from(provider_id.clone()),
                    DbValue::from(t.id.clone()),
                    DbValue::from(name),
                    DbValue::from(username),
                    DbValue::from(picture),
                    DbValue::from(access_enc),
                    DbValue::from(existing.get_str("refresh_token_enc")),
                    DbValue::from(existing.get_str("token_expires_at")),
                    DbValue::from(existing.get_str("scopes_json")),
                    DbValue::from(metadata),
                    DbValue::from(existing.get_str("custom_instance_url")),
                    DbValue::from(now.clone()),
                    DbValue::from(now.clone()),
                ],
            )
            .await?;

        let row = services
            .db
            .query_one(
                "SELECT * FROM integrations WHERE organization_id = ? AND provider_id = ? AND internal_id = ? AND deleted_at IS NULL",
                &[
                    DbValue::from(ctx.org_id.clone()),
                    DbValue::from(provider_id.clone()),
                    DbValue::from(t.id.clone()),
                ],
            )
            .await?
            .ok_or_else(|| AppError::Internal("Failed to reload connected channel".into()))?;
        saved.push(IntegrationDto::from_row(&row)?);
    }

    // Retire only the temporary pending row (soft-delete, so nothing that
    // referenced it cascades). A real, already-final channel is never removed.
    if existing.get_bool("in_between_steps") && !saved.iter().any(|s| s.id == id) {
        let _ = services
            .db
            .execute(
                "UPDATE integrations SET deleted_at = ?, updated_at = ? \
                 WHERE id = ? AND organization_id = ? AND in_between_steps = 1 AND deleted_at IS NULL",
                &[
                    DbValue::from(now.clone()),
                    DbValue::from(now.clone()),
                    DbValue::from(id),
                    DbValue::from(ctx.org_id.clone()),
                ],
            )
            .await;
    }
    let _ = services
        .db
        .execute(
            "DELETE FROM oauth_states WHERE state = ?",
            &[DbValue::from(state_key)],
        )
        .await;

    Ok(ApiResponse::ok(&json!({
        "integration": saved.first(),
        "integrations": saved,
    })))
}

#[derive(Deserialize)]
struct DemoConnectReq {
    provider_id: String,
    name: Option<String>,
    handle: Option<String>,
}

/// Clearly labeled sandbox demo channel for UI/scheduler testing before OAuth keys are entered.
async fn demo_connect(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_schedule_direct() {
        return Err(AppError::Forbidden("Insufficient permissions".into()));
    }
    let body: DemoConnectReq = req.json()?;
    let provider = services
        .providers
        .get(&body.provider_id)
        .ok_or_else(|| AppError::NotFound(format!("Unknown provider '{}'", body.provider_id)))?;
    let caps = provider.capabilities();

    let id = services.new_id();
    let now = services.now_rfc3339();
    let internal_id = format!(
        "demo_{}_{}",
        body.provider_id,
        &sha256_hex(id.as_bytes())[..8]
    );
    let display_name = body
        .name
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("{} (Sandbox Demo)", caps.display_name));
    let handle = body
        .handle
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("@demo_{}", body.provider_id));
    let token_enc = encrypt_secret(&services.config.master_key, "sandbox_demo_token")?;
    let settings = json!({
        "sandbox_demo": true,
        "notice": "Sandbox demo channel for local scheduling & UI testing. Connect real credentials in Provider Setup for live publishing."
    });

    services
        .db
        .execute(
            "INSERT INTO integrations \
             (id, organization_id, provider_id, internal_id, name, profile_handle, \
              access_token_enc, additional_settings_json, in_between_steps, disabled, refresh_needed, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, 0, 0, 0, ?, ?)",
            &[
                DbValue::from(id.clone()),
                DbValue::from(ctx.org_id.clone()),
                DbValue::from(body.provider_id),
                DbValue::from(internal_id),
                DbValue::from(display_name),
                DbValue::from(handle),
                DbValue::from(token_enc),
                DbValue::from(settings.to_string()),
                DbValue::from(now.clone()),
                DbValue::from(now),
            ],
        )
        .await?;

    let row = services
        .db
        .query_one(
            "SELECT * FROM integrations WHERE id = ?",
            &[DbValue::from(id)],
        )
        .await?
        .ok_or_else(|| AppError::Internal("Failed to load demo channel".into()))?;

    Ok(ApiResponse::created(
        &json!({ "integration": IntegrationDto::from_row(&row)? }),
    ))
}

#[derive(Deserialize)]
struct UpdateIntegrationReq {
    custom_name: Option<String>,
    customer_id: Option<Option<String>>,
    disabled: Option<bool>,
    posting_times: Option<Value>,
    additional_settings: Option<Value>,
}

async fn update_integration(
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
            "SELECT * FROM integrations WHERE id = ? AND organization_id = ? AND deleted_at IS NULL",
            &[DbValue::from(id), DbValue::from(ctx.org_id.clone())],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("Integration not found".into()))?;

    ctx.require_customer_access(existing.get_str("customer_id").as_deref())?;

    let body: UpdateIntegrationReq = req.json()?;
    let customer_id = match body.customer_id {
        Some(Some(ref cid)) if !cid.trim().is_empty() => {
            let exists = services
                .db
                .query_one(
                    "SELECT id FROM customers WHERE id = ? AND organization_id = ? AND deleted_at IS NULL",
                    &[DbValue::from(cid.clone()), DbValue::from(ctx.org_id.clone())],
                )
                .await?;
            if exists.is_none() {
                return Err(AppError::NotFound("Customer not found in workspace".into()));
            }
            ctx.require_customer_access(Some(cid))?;
            Some(cid.clone())
        }
        Some(_) => None,
        None => existing.get_str("customer_id"),
    };
    let disabled = body
        .disabled
        .unwrap_or_else(|| existing.get_bool("disabled"));
    let now = services.now_rfc3339();

    // S-6: Strip server-reserved keys from user-supplied `additional_settings` and preserve
    // server-managed flags (`sandbox_demo`, `_pending_targets_enc`, `notice`).
    let merged_additional_settings = body.additional_settings.map(|user_val| {
        let existing_val: Value = existing
            .get_str("additional_settings_json")
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_else(|| json!({}));
        let mut out = match user_val {
            Value::Object(mut map) => {
                for reserved in [
                    "sandbox_demo",
                    "_pending_targets_enc",
                    "webhook_url",
                    "access_token",
                    "refresh_token",
                    "notice",
                ] {
                    map.remove(reserved);
                }
                map
            }
            _ => serde_json::Map::new(),
        };
        if let Value::Object(ex_map) = existing_val {
            for keep in ["sandbox_demo", "_pending_targets_enc", "notice"] {
                if let Some(v) = ex_map.get(keep) {
                    out.insert(keep.to_string(), v.clone());
                }
            }
        }
        Value::Object(out).to_string()
    });

    services
        .db
        .execute(
            "UPDATE integrations SET \
             custom_name = COALESCE(?, custom_name), \
             customer_id = ?, \
             disabled = ?, \
             posting_times_json = COALESCE(?, posting_times_json), \
             additional_settings_json = COALESCE(?, additional_settings_json), \
             updated_at = ? \
             WHERE id = ? AND organization_id = ?",
            &[
                DbValue::from(body.custom_name),
                DbValue::from(customer_id),
                DbValue::from(disabled),
                DbValue::from(body.posting_times.map(|v| v.to_string())),
                DbValue::from(merged_additional_settings),
                DbValue::from(now),
                DbValue::from(id),
                DbValue::from(ctx.org_id.clone()),
            ],
        )
        .await?;

    let row = services
        .db
        .query_one(
            "SELECT * FROM integrations WHERE id = ?",
            &[DbValue::from(id)],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("Integration not found".into()))?;

    Ok(ApiResponse::ok(
        &json!({ "integration": IntegrationDto::from_row(&row)? }),
    ))
}

async fn refresh_integration(
    services: &AppServices,
    ctx: &AuthContext,
    id: &str,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_schedule_direct() {
        return Err(AppError::Forbidden("Insufficient permissions".into()));
    }
    let existing = services
        .db
        .query_one(
            "SELECT id, customer_id FROM integrations WHERE id = ? AND organization_id = ? AND deleted_at IS NULL",
            &[DbValue::from(id), DbValue::from(ctx.org_id.clone())],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("Integration not found".into()))?;
    ctx.require_customer_access(existing.get_str("customer_id").as_deref())?;

    process_refresh_token(services, id).await?;

    let row = services
        .db
        .query_one(
            "SELECT * FROM integrations WHERE id = ?",
            &[DbValue::from(id)],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("Integration not found".into()))?;

    Ok(ApiResponse::ok(
        &json!({ "integration": IntegrationDto::from_row(&row)? }),
    ))
}

async fn delete_integration(
    services: &AppServices,
    ctx: &AuthContext,
    id: &str,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_manage_org() {
        return Err(AppError::Forbidden(
            "ADMIN or OWNER role required to disconnect channels".into(),
        ));
    }
    let now = services.now_rfc3339();
    services
        .db
        .execute(
            "UPDATE integrations SET deleted_at = ?, updated_at = ? WHERE id = ? AND organization_id = ?",
            &[
                DbValue::from(now.clone()),
                DbValue::from(now),
                DbValue::from(id),
                DbValue::from(ctx.org_id.clone()),
            ],
        )
        .await?;

    record_audit(
        services,
        Some(&ctx.org_id),
        Some(&ctx.user_id),
        "integration.deleted",
        "integration",
        Some(id),
        None,
    )
    .await;

    Ok(ApiResponse::ok(&json!({ "ok": true })))
}

#[derive(Deserialize)]
struct SystemUserTokenReq {
    token: String,
}

/// Permanent Facebook route: paste a Meta System User access token
/// (Business Settings > System Users, expiry "Never"). The token is
/// validated against Graph /me/accounts (via the Facebook provider's
/// list_targets, which also walks Business Manager pages); every Page it
/// can access is upserted with its own Page access token, encrypted at
/// rest like OAuth tokens. Page tokens derived from a never-expiring
/// System User token do not expire and survive personal password/session
/// changes. The System User token itself is never stored or returned.
/// Existing OAuth reconnect keeps working unchanged.
async fn facebook_system_user_token(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_manage_providers() {
        return Err(AppError::Forbidden("ADMIN or OWNER role required".into()));
    }
    let body: SystemUserTokenReq = req.json()?;
    let token = body.token.trim().to_string();
    if token.len() < 20 {
        return Err(AppError::BadRequest("Token looks too short".into()));
    }
    let provider = services
        .providers
        .get("facebook")
        .ok_or_else(|| AppError::NotFound("Unknown provider 'facebook'".into()))?;
    let (client_cfg, _) =
        resolve_provider_client_config(services, &ctx.org_id, "facebook", None).await?;
    let media_source = StorageMediaSource {
        storage: services.storage.as_ref(),
        http: services.http.as_ref(),
    };
    let rt = ProviderRuntime {
        http: services.http.as_ref(),
        media: &media_source,
        config: &client_cfg,
        now_unix: services.now_unix(),
    };
    let ictx = IntegrationContext {
        integration_id: String::new(),
        account_id: String::new(),
        profile_handle: String::new(),
        access_token: token,
        refresh_token: None,
        instance_url: None,
        metadata: json!({ "auth": "system_user" }),
    };
    let targets = provider
        .list_targets(&rt, &ictx)
        .await
        .map_err(|e| AppError::BadRequest(format!("Token validation failed: {e}")))?;
    let pages: Vec<_> = targets
        .into_iter()
        .filter(|t| {
            t.access_token
                .as_deref()
                .map(|s| !s.trim().is_empty())
                .unwrap_or(false)
        })
        .collect();
    if pages.is_empty() {
        return Err(AppError::BadRequest(
            "Token is valid but no Facebook Pages are assigned to this System User. Assign the Pages in Business Settings, then retry.".into(),
        ));
    }
    let now = services.now_rfc3339();
    let mut saved: Vec<IntegrationDto> = Vec::new();
    for t in pages {
        let access_enc = encrypt_secret(
            &services.config.master_key,
            t.access_token.as_deref().unwrap_or_default(),
        )?;
        let metadata = json!({ "type": "facebook_page", "auth": "system_user", "permanent": true });
        services
            .db
            .execute(
                "INSERT INTO integrations \
                 (id, organization_id, provider_id, internal_id, name, profile_handle, \
                  picture_url, access_token_enc, refresh_token_enc, token_expires_at, scopes_json, \
                  additional_settings_json, custom_instance_url, in_between_steps, disabled, \
                  refresh_needed, created_at, updated_at) \
                 VALUES (?, ?, 'facebook', ?, ?, ?, ?, ?, NULL, NULL, ?, ?, NULL, 0, 0, 0, ?, ?) \
                 ON CONFLICT(organization_id, provider_id, internal_id) WHERE deleted_at IS NULL \
                 DO UPDATE SET \
                   name = excluded.name, \
                   profile_handle = COALESCE(excluded.profile_handle, integrations.profile_handle), \
                   picture_url = COALESCE(excluded.picture_url, integrations.picture_url), \
                   access_token_enc = excluded.access_token_enc, \
                   token_expires_at = NULL, \
                   additional_settings_json = excluded.additional_settings_json, \
                   in_between_steps = 0, refresh_needed = 0, last_error = NULL, \
                   updated_at = excluded.updated_at",
                &[
                    DbValue::from(services.new_id()),
                    DbValue::from(ctx.org_id.clone()),
                    DbValue::from(t.id.clone()),
                    DbValue::from(t.name.clone()),
                    DbValue::from(t.username.clone()),
                    DbValue::from(t.picture_url.clone()),
                    DbValue::from(access_enc),
                    DbValue::from("[\"pages_manage_posts\",\"pages_read_engagement\"]"),
                    DbValue::from(metadata.to_string()),
                    DbValue::from(now.clone()),
                    DbValue::from(now.clone()),
                ],
            )
            .await?;
        let row = services
            .db
            .query_one(
                "SELECT * FROM integrations WHERE organization_id = ? AND provider_id = 'facebook' AND internal_id = ? AND deleted_at IS NULL",
                &[DbValue::from(ctx.org_id.clone()), DbValue::from(t.id.clone())],
            )
            .await?
            .ok_or_else(|| AppError::Internal("Failed to reload Page".into()))?;
        saved.push(IntegrationDto::from_row(&row)?);
    }
    record_audit(
        services,
        Some(&ctx.org_id),
        Some(&ctx.user_id),
        "integration.system_user_token",
        "integration",
        None,
        Some(json!({ "pages": saved.iter().map(|s| s.name.clone()).collect::<Vec<_>>() })),
    )
    .await;
    Ok(ApiResponse::ok(&json!({
        "ok": true,
        "message": format!("{} Facebook Page(s) connected with permanent System User tokens", saved.len()),
        "integrations": saved,
    })))
}
