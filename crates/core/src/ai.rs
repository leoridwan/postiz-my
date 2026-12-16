//! OpenAI-compatible AI content generator & multi-turn Copilot chat.
//!
//! Works with OpenAI, OpenRouter, Gemini OpenAI-compatible endpoint, Groq, and local Ollama.
//! Resolves configuration from encrypted DB `provider_configs` (`provider_id = "ai"`) first,
//! then environment variables (`AI_API_KEY`, `OPENAI_API_KEY`, etc.). Never fakes AI output.

use crate::crypto::{decrypt_secret, new_uuid_v7};
use crate::jobs::AppServices;
use crate::ports::{AppError, DbValue, HttpMethod, HttpRequest};
use crate::security::validate_outbound_url;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Debug, Clone)]
pub struct AiConfig {
    pub api_key: String,
    pub base_url: String,
    pub model: String,
    pub provider_label: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AiGenerateRequest {
    pub prompt: String,
    #[serde(default)]
    pub platform: Option<String>,
    #[serde(default)]
    pub tone: Option<String>,
    #[serde(default = "default_action")]
    pub action: String,
    #[serde(default = "default_count")]
    pub count: usize,
}

fn default_action() -> String {
    "generate".to_string()
}

fn default_count() -> usize {
    3
}

#[derive(Debug, Clone, Serialize)]
pub struct AiGenerateResponse {
    pub variants: Vec<String>,
    pub model: String,
    pub provider: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct AiMessageDto {
    pub id: String,
    pub conversation_id: String,
    pub role: String,
    pub content: String,
    pub tokens_used: Option<i64>,
    pub created_at: String,
}

/// Resolve AI provider config from org DB config -> global DB config -> env vars.
pub async fn resolve_ai_config(services: &AppServices, org_id: &str) -> Result<AiConfig, AppError> {
    // 1. Check org-level then global provider_configs for provider_id = 'ai'
    let row = services
        .db
        .query_one(
            "SELECT client_id, client_secret_enc, extra_config_enc \
             FROM provider_configs \
             WHERE provider_id = 'ai' AND enabled = 1 \
               AND (organization_id = ? OR organization_id IS NULL) \
             ORDER BY CASE WHEN organization_id IS NOT NULL THEN 0 ELSE 1 END \
             LIMIT 1",
            &[DbValue::from(org_id)],
        )
        .await?;

    if let Some(r) = row {
        let secret_opt = r
            .get_str("client_secret_enc")
            .map(|enc| decrypt_secret(&services.config.master_key, &enc))
            .transpose()?;

        let extra: Value = r
            .get_str("extra_config_enc")
            .map(|enc| decrypt_secret(&services.config.master_key, &enc))
            .transpose()?
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_else(|| json!({}));

        let base_url = extra
            .get("base_url")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .unwrap_or_else(|| {
                services
                    .config
                    .ai_base_url
                    .trim_end_matches('/')
                    .to_string()
            });

        let model = extra
            .get("model")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.trim().to_string())
            .or_else(|| r.get_str("client_id").filter(|s| !s.trim().is_empty()))
            .unwrap_or_else(|| services.config.ai_model.clone());

        if let Some(api_key) = secret_opt.filter(|k| !k.trim().is_empty()) {
            return Ok(AiConfig {
                api_key,
                provider_label: infer_provider_label(&base_url),
                base_url,
                model,
            });
        }
    }

    // 2. Fallback to AppConfig / env vars
    if let Some(key) = services
        .config
        .ai_api_key
        .clone()
        .or_else(|| services.config.env_var("AI_API_KEY"))
        .or_else(|| services.config.env_var("OPENAI_API_KEY"))
        .or_else(|| services.config.env_var("OPENROUTER_API_KEY"))
        .or_else(|| services.config.env_var("GROQ_API_KEY"))
        .or_else(|| services.config.env_var("GEMINI_API_KEY"))
    {
        let base_url = services
            .config
            .ai_base_url
            .trim_end_matches('/')
            .to_string();
        return Ok(AiConfig {
            api_key: key,
            provider_label: infer_provider_label(&base_url),
            base_url,
            model: services.config.ai_model.clone(),
        });
    }

    Err(AppError::BadRequest(
        "No AI API key configured. Add an OpenAI-compatible API key in Settings -> AI / Providers (or set AI_API_KEY / OPENAI_API_KEY).".into(),
    ))
}

fn infer_provider_label(base_url: &str) -> String {
    let lower = base_url.to_ascii_lowercase();
    if lower.contains("openrouter.ai") {
        "openrouter".into()
    } else if lower.contains("generativelanguage.googleapis.com") {
        "gemini".into()
    } else if lower.contains("groq.com") {
        "groq".into()
    } else if lower.contains("localhost") || lower.contains("127.0.0.1") {
        "ollama".into()
    } else if lower.contains("openai.com") {
        "openai".into()
    } else {
        "openai-compatible".into()
    }
}

async fn call_chat_completions(
    services: &AppServices,
    cfg: &AiConfig,
    messages: Vec<Value>,
    temperature: f32,
) -> Result<(String, Option<i64>), AppError> {
    let endpoint = if cfg.base_url.ends_with("/chat/completions") {
        cfg.base_url.clone()
    } else {
        format!("{}/chat/completions", cfg.base_url)
    };

    // Allow http://localhost only in non-production (for local Ollama)
    validate_outbound_url(&endpoint, !services.config.is_production())?;

    let req = HttpRequest::new(HttpMethod::Post, endpoint)
        .bearer(&cfg.api_key)
        .header("Content-Type", "application/json")
        .json(json!({
            "model": cfg.model,
            "messages": messages,
            "temperature": temperature,
        }));

    let resp = services.http.send(req).await?;
    if resp.status >= 400 {
        let snippet: String = resp.text().chars().take(400).collect();
        return Err(AppError::External(format!(
            "AI provider returned HTTP {}: {}",
            resp.status, snippet
        )));
    }

    let body = resp
        .json()
        .map_err(|e| AppError::External(format!("Invalid JSON from AI provider: {e}")))?;

    let text = body
        .pointer("/choices/0/message/content")
        .and_then(|v| v.as_str())
        .ok_or_else(|| {
            AppError::External("AI provider response missing choices[0].message.content".into())
        })?
        .trim()
        .to_string();

    let tokens = body.pointer("/usage/total_tokens").and_then(|v| v.as_i64());

    Ok((text, tokens))
}

/// Generate social copy variants, rewrites, hashtags, threads, shortened posts, or alt-text.
pub async fn generate_content(
    services: &AppServices,
    org_id: &str,
    req: AiGenerateRequest,
) -> Result<AiGenerateResponse, AppError> {
    if req.prompt.trim().is_empty() {
        return Err(AppError::BadRequest("prompt is required".into()));
    }
    let cfg = resolve_ai_config(services, org_id).await?;
    let count = req.count.clamp(1, 5);
    let platform = req.platform.as_deref().unwrap_or("social media");
    let tone = req.tone.as_deref().unwrap_or("clear, authentic, engaging");

    let task_instruction = match req.action.as_str() {
        "rewrite" => format!(
            "Rewrite the user's draft for {platform} in a {tone} tone. Return {count} distinct options separated by the exact line '---VARIANT---'."
        ),
        "hashtags" => format!(
            "Generate relevant, high-signal hashtags for {platform} based on the user's post. Return {count} grouped hashtag sets separated by '---VARIANT---'."
        ),
        "thread" => format!(
            "Turn the user's topic/draft into a cohesive multi-post thread for {platform} in a {tone} tone. Return each post in the thread separated by '---VARIANT---'."
        ),
        "shorten" => format!(
            "Condense the user's draft for {platform} while preserving the core hook and CTA. Return {count} concise options separated by '---VARIANT---'."
        ),
        "alt_text" => {
            "Write concise, accessible image alt-text (under 200 characters, no 'Image of' prefix). Return 1-3 clear options separated by '---VARIANT---'."
                .to_string()
        }
        _ => format!(
            "Write {count} high-performing {platform} posts in a {tone} tone based on the user's brief. Separate each variant with the exact line '---VARIANT---'. Output only the post text without meta-commentary."
        ),
    };

    let messages = vec![
        json!({
            "role": "system",
            "content": format!("You are an expert social media copywriter inside postiz-my. {task_instruction}")
        }),
        json!({
            "role": "user",
            "content": req.prompt.trim()
        }),
    ];

    let (raw_text, _tokens) = call_chat_completions(services, &cfg, messages, 0.7).await?;
    let variants: Vec<String> = raw_text
        .split("---VARIANT---")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    Ok(AiGenerateResponse {
        variants: if variants.is_empty() {
            vec![raw_text]
        } else {
            variants
        },
        model: cfg.model,
        provider: cfg.provider_label,
    })
}

/// Multi-turn AI Copilot chat persisted into `ai_conversations` and `ai_messages`.
pub async fn copilot_chat(
    services: &AppServices,
    org_id: &str,
    user_id: &str,
    conversation_id: &str,
    user_message: &str,
) -> Result<AiMessageDto, AppError> {
    if user_message.trim().is_empty() {
        return Err(AppError::BadRequest("message is required".into()));
    }

    // Verify conversation belongs to org & user
    let conv = services
        .db
        .query_one(
            "SELECT id, title, model FROM ai_conversations \
             WHERE id = ? AND organization_id = ? AND user_id = ? AND deleted_at IS NULL",
            &[
                DbValue::from(conversation_id),
                DbValue::from(org_id),
                DbValue::from(user_id),
            ],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("AI conversation not found".into()))?;

    let cfg = resolve_ai_config(services, org_id).await?;
    let now_unix = services.clock.now_unix();
    let now_str = services.clock.now_rfc3339();

    // Persist user message
    let user_msg_id = new_uuid_v7(now_unix * 1000);
    services
        .db
        .execute(
            "INSERT INTO ai_messages (id, conversation_id, organization_id, role, content, created_at) \
             VALUES (?, ?, ?, 'user', ?, ?)",
            &[
                DbValue::from(user_msg_id),
                DbValue::from(conversation_id),
                DbValue::from(org_id),
                DbValue::from(user_message.trim()),
                DbValue::from(now_str.clone()),
            ],
        )
        .await?;

    // Build compact workspace context for the assistant
    let channels = services
        .db
        .query(
            "SELECT provider_id, name FROM integrations \
             WHERE organization_id = ? AND deleted_at IS NULL AND disabled = 0 LIMIT 20",
            &[DbValue::from(org_id)],
        )
        .await?;
    let channel_summary = if channels.is_empty() {
        "No connected channels yet.".to_string()
    } else {
        channels
            .iter()
            .filter_map(|r| {
                Some(format!(
                    "{} ({})",
                    r.get_str("name")?,
                    r.get_str("provider_id")?
                ))
            })
            .collect::<Vec<_>>()
            .join(", ")
    };

    // Load recent conversation history (last 20 messages)
    let history = services
        .db
        .query(
            "SELECT role, content FROM ai_messages \
             WHERE conversation_id = ? AND organization_id = ? \
             ORDER BY created_at ASC LIMIT 24",
            &[DbValue::from(conversation_id), DbValue::from(org_id)],
        )
        .await?;

    let mut messages = vec![json!({
        "role": "system",
        "content": format!(
            "You are postiz-my Copilot, a sharp social media strategist and content assistant. \
             Connected channels in this workspace: {channel_summary}. \
             Help the user brainstorm, draft, repurpose, and plan posts cleanly."
        )
    })];
    for row in history {
        if let (Some(role), Some(content)) = (row.get_str("role"), row.get_str("content")) {
            messages.push(json!({ "role": role, "content": content }));
        }
    }

    let (assistant_text, tokens_used) =
        call_chat_completions(services, &cfg, messages, 0.7).await?;
    let assistant_ts = services.clock.now_rfc3339();
    let assistant_msg_id = new_uuid_v7(services.clock.now_unix() * 1000 + 1);

    services
        .db
        .execute(
            "INSERT INTO ai_messages (id, conversation_id, organization_id, role, content, tokens_used, created_at) \
             VALUES (?, ?, ?, 'assistant', ?, ?, ?)",
            &[
                DbValue::from(assistant_msg_id.clone()),
                DbValue::from(conversation_id),
                DbValue::from(org_id),
                DbValue::from(assistant_text.clone()),
                DbValue::from(tokens_used),
                DbValue::from(assistant_ts.clone()),
            ],
        )
        .await?;

    // Set initial title from first message if untitled
    let title = conv
        .get_str("title")
        .filter(|t| !t.trim().is_empty())
        .unwrap_or_else(|| user_message.trim().chars().take(60).collect());

    services
        .db
        .execute(
            "UPDATE ai_conversations SET title = ?, model = ?, updated_at = ? WHERE id = ?",
            &[
                DbValue::from(title),
                DbValue::from(cfg.model),
                DbValue::from(assistant_ts.clone()),
                DbValue::from(conversation_id),
            ],
        )
        .await?;

    Ok(AiMessageDto {
        id: assistant_msg_id,
        conversation_id: conversation_id.to_string(),
        role: "assistant".into(),
        content: assistant_text,
        tokens_used,
        created_at: assistant_ts,
    })
}
