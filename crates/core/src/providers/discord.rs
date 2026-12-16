//! Discord HTTP REST API v10 provider (`discord`).
//!
//! Supports both Bot OAuth2 mode (with guild channel `list_targets` and auto thread creation
//! tracking `thread_channel_id` for 2nd+ replies) and Incoming Webhook URL mode,
//! plus multipart attachment uploads (`files[n]` + `payload_json`).

use crate::ports::{HttpMethod, HttpRequest, MultipartPart};
use crate::providers::{
    random_urlsafe, validate_against_capabilities, AuthKind, AuthTokenDetails, AuthUrlResponse,
    AuthenticateParams, Capabilities, CustomFieldSpec, EditorKind, IntegrationContext,
    MediaUploadMode, PostInput, ProviderError, ProviderRuntime, PublishOutcome, SocialProvider,
    TargetOption, ValidationIssue,
};
use async_trait::async_trait;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::{json, Value};

const API_BASE: &str = "https://discord.com/api/v10";
const AUTH_URL: &str = "https://discord.com/oauth2/authorize";
const PROVIDER_ID: &str = "discord";
const MAX_ATTACHMENT_BYTES: u64 = 20 * 1024 * 1024; // 20 MiB safe ceiling for unboosted servers

const SCOPES: &[&str] = &["bot", "identify", "guilds"];

const CUSTOM_FIELDS: &[CustomFieldSpec] = &[CustomFieldSpec {
    key: "webhook_url",
    label: "Incoming Webhook URL (optional lightweight mode)",
    placeholder: "https://discord.com/api/webhooks/...",
    secret: true,
    required: false,
    default_value: None,
}];

pub struct DiscordProvider;

fn map_net_err(err: crate::ports::AppError) -> ProviderError {
    ProviderError::Retryable {
        provider: PROVIDER_ID,
        message: err.to_string(),
        raw_body: String::new(),
    }
}

fn bot_token(
    rt: &ProviderRuntime<'_>,
    ctx: Option<&IntegrationContext>,
) -> Result<String, ProviderError> {
    if let Some(c) = ctx {
        if let Some(t) = c
            .metadata
            .get("bot_token")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
        {
            return Ok(t.trim().to_string());
        }
    }
    if let Some(t) = rt
        .config
        .extra
        .get("DISCORD_BOT_TOKEN_ID")
        .or_else(|| rt.config.extra.get("DISCORD_BOT_TOKEN"))
        .filter(|s| !s.trim().is_empty())
    {
        return Ok(t.trim().to_string());
    }
    Err(ProviderError::Fatal {
        provider: PROVIDER_ID,
        message: "Missing DISCORD_BOT_TOKEN_ID configuration for Discord Bot mode.".into(),
        raw_body: String::new(),
    })
}

fn validate_webhook_url(raw: &str) -> Result<String, ProviderError> {
    let parsed = url::Url::parse(raw.trim()).map_err(|e| ProviderError::Fatal {
        provider: PROVIDER_ID,
        message: format!("Invalid Discord webhook URL: {e}"),
        raw_body: String::new(),
    })?;
    let host = parsed.host_str().unwrap_or("");
    let valid_host =
        host == "discord.com" || host == "discordapp.com" || host.ends_with(".discord.com");
    if parsed.scheme() != "https" || !valid_host || !parsed.path().contains("/webhooks/") {
        return Err(ProviderError::Fatal {
            provider: PROVIDER_ID,
            message: "Webhook URL must be an https://discord.com/api/webhooks/... URL.".into(),
            raw_body: String::new(),
        });
    }
    Ok(raw.trim().trim_end_matches('/').to_string())
}

async fn build_discord_message_request(
    rt: &ProviderRuntime<'_>,
    url: String,
    bot_auth: Option<&str>,
    post: &PostInput,
    extra_fields: Option<&Value>,
) -> Result<HttpRequest, ProviderError> {
    let mut payload = json!({ "content": post.message });
    if let Some(obj) = extra_fields.and_then(|v| v.as_object()) {
        for (k, v) in obj {
            payload[k] = v.clone();
        }
    }

    let mut req = HttpRequest::new(HttpMethod::Post, url);
    if let Some(bt) = bot_auth {
        req = req.header("Authorization", format!("Bot {bt}"));
    }

    if post.media.is_empty() {
        return Ok(req.json(payload));
    }

    let mut attachments = Vec::with_capacity(post.media.len().min(10));
    let mut parts = Vec::with_capacity(post.media.len().min(10) + 1);
    for (idx, item) in post.media.iter().take(10).enumerate() {
        let bytes = rt.media.read_all_capped(item, MAX_ATTACHMENT_BYTES).await?;
        let ext = if item.is_video() {
            "mp4"
        } else if item.mime_type.contains("png") {
            "png"
        } else if item.mime_type.contains("gif") {
            "gif"
        } else if item.mime_type.contains("webp") {
            "webp"
        } else {
            "jpg"
        };
        let filename = format!("attachment_{idx}.{ext}");
        let mut att = json!({ "id": idx, "filename": filename });
        if let Some(alt) = &item.alt_text {
            if !alt.is_empty() {
                att["description"] = json!(alt);
            }
        }
        attachments.push(att);
        parts.push(MultipartPart {
            name: format!("files[{idx}]"),
            filename: Some(filename),
            content_type: Some(item.mime_type.clone()),
            data: bytes,
        });
    }
    payload["attachments"] = json!(attachments);
    parts.insert(
        0,
        MultipartPart {
            name: "payload_json".into(),
            filename: None,
            content_type: Some("application/json".into()),
            data: payload.to_string().into_bytes(),
        },
    );

    Ok(req.multipart(parts))
}

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl SocialProvider for DiscordProvider {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            identifier: PROVIDER_ID,
            display_name: "Discord",
            tier: "P0",
            category: "community",
            color: "#5865F2",
            auth_kind: AuthKind::WebhookOrBot,
            editor: EditorKind::Markdown,
            media_upload_mode: MediaUploadMode::Multipart,
            env_client_id_var: Some("DISCORD_CLIENT_ID"),
            env_client_secret_var: Some("DISCORD_CLIENT_SECRET"),
            required_scopes: SCOPES,
            custom_fields: CUSTOM_FIELDS,
            requires_two_step_target: false,
            supports_multi_target_add: false,
            supports_token_refresh: false,
            requires_proactive_cron_refresh: false,
            supports_idempotency_key: false,
            supports_text_only: true,
            supports_images: true,
            max_images: 10,
            supports_video: true,
            max_videos: 10,
            supports_mixed_media: true,
            supports_carousel: false,
            supports_stories: false,
            supports_threads_or_comments: true,
            supports_media_in_comments: true,
            supports_alt_text: true,
            supports_ai_disclosure: false,
            max_chars_text: 2_000,
            max_chars_with_media: 2_000,
            count_chars_as_graphemes: false,
            supports_account_analytics: false,
            account_analytics_days: &[],
            supports_post_analytics: false,
            deprecated: false,
            caveats: &[
                "Supports both full Bot OAuth2 mode (with channel picker & auto thread creation) and lightweight Webhook URL mode.",
                "Discord REST API does not expose message view or engagement analytics.",
                "Attachments are capped at 20 MB per file on unboosted servers.",
            ],
        }
    }

    fn validate_post(
        &self,
        post: &PostInput,
        comments: &[PostInput],
    ) -> Result<(), Vec<ValidationIssue>> {
        let mut issues = validate_against_capabilities(&self.capabilities(), post, comments);
        if post.message.trim().is_empty() && post.media.is_empty() {
            issues.push(ValidationIssue {
                field: "content".into(),
                message: "Discord message must contain text or at least one attachment.".into(),
            });
        }
        if post.media.len() > 10 {
            issues.push(ValidationIssue {
                field: "media".into(),
                message: "Discord allows at most 10 attachments per message.".into(),
            });
        }
        if issues.is_empty() {
            Ok(())
        } else {
            Err(issues)
        }
    }

    fn classify_error(
        &self,
        status: u16,
        body: &str,
        retry_after_header: Option<u64>,
    ) -> ProviderError {
        let parsed: Option<Value> = serde_json::from_str(body).ok();
        let message = parsed
            .as_ref()
            .and_then(|v| v.get("message").and_then(|s| s.as_str()))
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("Discord API error (HTTP {status})"));
        let code = parsed
            .as_ref()
            .and_then(|v| v.get("code").and_then(|c| c.as_i64()));

        if status == 429 || matches!(code, Some(20028)) {
            let retry = parsed
                .as_ref()
                .and_then(|v| v.get("retry_after").and_then(|r| r.as_f64()))
                .map(|f| f.ceil() as u64)
                .or(retry_after_header)
                .or(Some(5));
            return ProviderError::RateLimited {
                provider: PROVIDER_ID,
                message,
                retry_after_secs: retry,
                raw_body: body.to_string(),
            };
        }

        if status >= 500 {
            return ProviderError::Retryable {
                provider: PROVIDER_ID,
                message,
                raw_body: body.to_string(),
            };
        }

        // Never blindly retry 401/403/404 on Discord (10k invalid requests -> Cloudflare IP ban)
        ProviderError::Fatal {
            provider: PROVIDER_ID,
            message,
            raw_body: body.to_string(),
        }
    }

    async fn generate_auth_url(
        &self,
        rt: &ProviderRuntime<'_>,
    ) -> Result<AuthUrlResponse, ProviderError> {
        let state = random_urlsafe(24);
        let url = format!(
            "{AUTH_URL}?client_id={}&permissions=377957124096&response_type=code&redirect_uri={}&integration_type=0&scope=bot+identify+guilds&state={}",
            urlencoding::encode(&rt.config.client_id),
            urlencoding::encode(&rt.config.redirect_uri),
            urlencoding::encode(&state),
        );
        Ok(AuthUrlResponse {
            url,
            state,
            code_verifier: None,
        })
    }

    async fn authenticate(
        &self,
        rt: &ProviderRuntime<'_>,
        params: AuthenticateParams,
    ) -> Result<AuthTokenDetails, ProviderError> {
        // Mode 1: Lightweight Incoming Webhook URL
        if let Some(raw_hook) = params
            .custom_fields
            .get("webhook_url")
            .filter(|s| !s.trim().is_empty())
        {
            let hook_url = validate_webhook_url(raw_hook)?;
            let resp = rt
                .http
                .send(HttpRequest::new(HttpMethod::Get, hook_url.clone()))
                .await
                .map_err(map_net_err)?;
            if resp.status >= 400 {
                return Err(self.classify_error(
                    resp.status,
                    &resp.text(),
                    resp.retry_after_secs(),
                ));
            }
            let val = resp.json().unwrap_or_default();
            let hook_id = val
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("webhook")
                .to_string();
            let name = val
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("Discord Webhook")
                .to_string();
            let channel_id = val
                .get("channel_id")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let guild_id = val
                .get("guild_id")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            return Ok(AuthTokenDetails {
                account_id: hook_id,
                name: name.clone(),
                username: name,
                picture_url: None,
                access_token: hook_url.clone(),
                refresh_token: None,
                expires_in_secs: None,
                granted_scopes: vec!["webhook.incoming".into()],
                instance_url: None,
                metadata: json!({
                    "mode": "webhook",
                    "channel_id": channel_id,
                    "guild_id": guild_id,
                }),
            });
        }

        // Mode 2: Bot OAuth2
        let secret = rt
            .config
            .client_secret
            .as_deref()
            .ok_or_else(|| ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: "Missing DISCORD_CLIENT_SECRET configuration".into(),
                raw_body: String::new(),
            })?;
        let basic = format!(
            "Basic {}",
            STANDARD.encode(format!("{}:{secret}", rt.config.client_id))
        );
        let resp = rt
            .http
            .send(
                HttpRequest::new(HttpMethod::Post, format!("{API_BASE}/oauth2/token"))
                    .header("Authorization", basic)
                    .form(vec![
                        ("grant_type".into(), "authorization_code".into()),
                        ("code".into(), params.code),
                        ("redirect_uri".into(), rt.config.redirect_uri.clone()),
                    ]),
            )
            .await
            .map_err(map_net_err)?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let val = resp.json().unwrap_or_default();
        let access_token = val
            .get("access_token")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let refresh_token = val
            .get("refresh_token")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let guild_id = val
            .pointer("/guild/id")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let guild_name = val
            .pointer("/guild/name")
            .and_then(|v| v.as_str())
            .unwrap_or("Discord Server")
            .to_string();
        let icon = val
            .pointer("/guild/icon")
            .and_then(|v| v.as_str())
            .map(|hash| format!("https://cdn.discordapp.com/icons/{guild_id}/{hash}.png"));

        Ok(AuthTokenDetails {
            account_id: guild_id.clone(),
            name: guild_name.clone(),
            username: guild_name,
            picture_url: icon,
            access_token,
            refresh_token,
            expires_in_secs: val.get("expires_in").and_then(|v| v.as_i64()),
            granted_scopes: SCOPES.iter().map(|s| s.to_string()).collect(),
            instance_url: None,
            metadata: json!({
                "mode": "bot",
                "guild_id": guild_id,
            }),
        })
    }

    async fn list_targets(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
    ) -> Result<Vec<TargetOption>, ProviderError> {
        if ctx.metadata.get("mode").and_then(|v| v.as_str()) == Some("webhook") {
            return Ok(Vec::new());
        }
        let bt = bot_token(rt, Some(ctx))?;
        let guild_id = ctx
            .metadata
            .get("guild_id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(&ctx.account_id);
        let resp = rt
            .http
            .send(
                HttpRequest::new(
                    HttpMethod::Get,
                    format!("{API_BASE}/guilds/{guild_id}/channels"),
                )
                .header("Authorization", format!("Bot {bt}")),
            )
            .await
            .map_err(map_net_err)?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let mut out = Vec::new();
        if let Ok(Value::Array(channels)) = resp.json() {
            for ch in channels {
                let kind = ch.get("type").and_then(|v| v.as_i64()).unwrap_or(-1);
                // 0 = Guild Text, 5 = Guild Announcement, 15 = Guild Forum
                if !matches!(kind, 0 | 5 | 15) {
                    continue;
                }
                let Some(id) = ch.get("id").and_then(|v| v.as_str()) else {
                    continue;
                };
                let name = ch
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or(id)
                    .to_string();
                out.push(TargetOption {
                    id: id.to_string(),
                    name: format!("#{name}"),
                    username: Some(name),
                    picture_url: None,
                    access_token: None,
                    metadata: json!({ "channel_type": kind, "guild_id": guild_id }),
                });
            }
        }
        Ok(out)
    }

    async fn post(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        post: &PostInput,
    ) -> Result<PublishOutcome, ProviderError> {
        let is_webhook = ctx.metadata.get("mode").and_then(|v| v.as_str()) == Some("webhook")
            || ctx.access_token.starts_with("https://discord.com/api/");

        if is_webhook {
            let hook_url = ctx.access_token.as_str();
            let mut extra = json!({});
            if let Some(u) = post.settings.get("username").and_then(|v| v.as_str()) {
                extra["username"] = json!(u);
            }
            if let Some(av) = post.settings.get("avatar_url").and_then(|v| v.as_str()) {
                extra["avatar_url"] = json!(av);
            }
            if let Some(tn) = post.settings.get("thread_name").and_then(|v| v.as_str()) {
                extra["thread_name"] = json!(tn);
            }
            let url = format!("{hook_url}?wait=true");
            let req = build_discord_message_request(rt, url, None, post, Some(&extra)).await?;
            let resp = rt.http.send(req).await.map_err(map_net_err)?;
            if resp.status >= 400 {
                return Err(self.classify_error(
                    resp.status,
                    &resp.text(),
                    resp.retry_after_secs(),
                ));
            }
            let val = resp.json().unwrap_or_default();
            let msg_id = val
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("sent")
                .to_string();
            let ch_id = val
                .get("channel_id")
                .and_then(|v| v.as_str())
                .or_else(|| ctx.metadata.get("channel_id").and_then(|v| v.as_str()))
                .unwrap_or("0");
            let guild_id = ctx
                .metadata
                .get("guild_id")
                .and_then(|v| v.as_str())
                .unwrap_or("@me");
            return Ok(PublishOutcome::Completed {
                release_url: format!("https://discord.com/channels/{guild_id}/{ch_id}/{msg_id}"),
                post_id: msg_id,
            });
        }

        // Bot mode
        let bt = bot_token(rt, Some(ctx))?;
        let channel_id = post
            .settings
            .get("channel_id")
            .or_else(|| post.settings.get("channel"))
            .and_then(|v| v.as_str())
            .or_else(|| ctx.metadata.get("channel_id").and_then(|v| v.as_str()))
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: "Discord Bot mode requires a channel_id in settings.".into(),
                raw_body: String::new(),
            })?;
        let url = format!("{API_BASE}/channels/{channel_id}/messages");
        let req = build_discord_message_request(rt, url, Some(&bt), post, None).await?;
        let resp = rt.http.send(req).await.map_err(map_net_err)?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let val = resp.json().unwrap_or_default();
        let msg_id = val
            .get("id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: "Discord message response missing id".into(),
                raw_body: resp.text(),
            })?
            .to_string();
        let guild_id = ctx
            .metadata
            .get("guild_id")
            .and_then(|v| v.as_str())
            .unwrap_or(&ctx.account_id);
        Ok(PublishOutcome::Completed {
            release_url: format!("https://discord.com/channels/{guild_id}/{channel_id}/{msg_id}"),
            post_id: format!("{channel_id}:{msg_id}"),
        })
    }

    async fn comment(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        parent_post_id: &str,
        last_comment_id: Option<&str>,
        comment: &PostInput,
    ) -> Result<PublishOutcome, ProviderError> {
        let is_webhook = ctx.metadata.get("mode").and_then(|v| v.as_str()) == Some("webhook")
            || ctx.access_token.starts_with("https://discord.com/api/");
        if is_webhook {
            return Err(ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: "Discord Incoming Webhooks cannot create threads from existing messages; use Bot OAuth2 mode for threaded replies.".into(),
                raw_body: String::new(),
            });
        }

        let bt = bot_token(rt, Some(ctx))?;
        let guild_id = ctx
            .metadata
            .get("guild_id")
            .and_then(|v| v.as_str())
            .unwrap_or(&ctx.account_id);

        // Reuse tracked `thread_channel_id` from previous comment (encoded as `thread_channel_id:msg_id`)
        let thread_channel_id = if let Some(prev) = last_comment_id {
            if let Some((tid, _)) = prev.split_once(':') {
                tid.to_string()
            } else {
                prev.to_string()
            }
        } else {
            // First comment: create a thread attached to the parent message
            let (channel_id, msg_id) = match parent_post_id.split_once(':') {
                Some((c, m)) => (c.to_string(), m.to_string()),
                None => {
                    let c = comment
                        .settings
                        .get("channel_id")
                        .and_then(|v| v.as_str())
                        .or_else(|| ctx.metadata.get("channel_id").and_then(|v| v.as_str()))
                        .unwrap_or_default()
                        .to_string();
                    (c, parent_post_id.to_string())
                }
            };
            let thread_url = format!("{API_BASE}/channels/{channel_id}/messages/{msg_id}/threads");
            let thread_name = comment
                .title
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("Thread");
            let t_resp = rt
                .http
                .send(
                    HttpRequest::new(HttpMethod::Post, thread_url)
                        .header("Authorization", format!("Bot {bt}"))
                        .json(json!({
                            "name": thread_name.chars().take(100).collect::<String>(),
                            "auto_archive_duration": 1440,
                        })),
                )
                .await
                .map_err(map_net_err)?;
            if t_resp.status >= 400 {
                return Err(self.classify_error(
                    t_resp.status,
                    &t_resp.text(),
                    t_resp.retry_after_secs(),
                ));
            }
            let t_val = t_resp.json().unwrap_or_default();
            t_val
                .get("id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| ProviderError::Fatal {
                    provider: PROVIDER_ID,
                    message: "Discord thread creation response missing thread id".into(),
                    raw_body: t_resp.text(),
                })?
                .to_string()
        };

        let msg_url = format!("{API_BASE}/channels/{thread_channel_id}/messages");
        let req = build_discord_message_request(rt, msg_url, Some(&bt), comment, None).await?;
        let resp = rt.http.send(req).await.map_err(map_net_err)?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let val = resp.json().unwrap_or_default();
        let msg_id = val
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("0")
            .to_string();

        // Preserve `thread_channel_id:msg_id` so 2nd+ comments post into the same thread!
        Ok(PublishOutcome::Completed {
            post_id: format!("{thread_channel_id}:{msg_id}"),
            release_url: format!(
                "https://discord.com/channels/{guild_id}/{thread_channel_id}/{msg_id}"
            ),
        })
    }
}
