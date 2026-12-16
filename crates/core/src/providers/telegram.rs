//! Telegram Bot API provider (`telegram`).
//!
//! Uses direct HTTP fetch against `https://api.telegram.org/bot{token}/{method}`
//! (`sendMessage`, `sendPhoto`, `sendVideo`, `sendDocument`, `sendMediaGroup`),
//! HTML parse mode, `reply_to_message_id`, and **honest** limits: 4,096 chars for
//! text-only messages vs **1,024 chars** for media captions.

use crate::ports::{HttpMethod, HttpRequest, MultipartPart};
use crate::providers::{
    random_urlsafe, validate_against_capabilities, AuthKind, AuthTokenDetails, AuthUrlResponse,
    AuthenticateParams, Capabilities, CustomFieldSpec, EditorKind, IntegrationContext,
    MediaUploadMode, PostInput, ProviderError, ProviderRuntime, PublishOutcome, SocialProvider,
    ValidationIssue,
};
use async_trait::async_trait;
use serde_json::{json, Value};

const API_BASE: &str = "https://api.telegram.org";
const PROVIDER_ID: &str = "telegram";

const CUSTOM_FIELDS: &[CustomFieldSpec] = &[
    CustomFieldSpec {
        key: "chat_id",
        label: "Channel / Group Chat ID",
        placeholder: "-1001234567890 or @channelusername",
        secret: false,
        required: true,
        default_value: None,
    },
    CustomFieldSpec {
        key: "bot_token",
        label: "Custom Bot Token (optional, defaults to TELEGRAM_TOKEN)",
        placeholder: "123456:ABC-DEF...",
        secret: true,
        required: false,
        default_value: None,
    },
];

pub struct TelegramProvider;

fn map_net_err(err: crate::ports::AppError) -> ProviderError {
    ProviderError::Retryable {
        provider: PROVIDER_ID,
        message: err.to_string(),
        raw_body: String::new(),
    }
}

fn resolve_bot_token(
    rt: &ProviderRuntime<'_>,
    ctx: Option<&IntegrationContext>,
) -> Result<String, ProviderError> {
    if let Some(c) = ctx {
        if let Some(tok) = c
            .metadata
            .get("bot_token")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
        {
            return Ok(tok.trim().to_string());
        }
    }
    if !rt.config.client_id.trim().is_empty() {
        return Ok(rt.config.client_id.trim().to_string());
    }
    if let Some(tok) = rt
        .config
        .extra
        .get("TELEGRAM_TOKEN")
        .filter(|s| !s.trim().is_empty())
    {
        return Ok(tok.trim().to_string());
    }
    Err(ProviderError::Fatal {
        provider: PROVIDER_ID,
        message: "Missing TELEGRAM_TOKEN (configure env var or provide custom bot_token).".into(),
        raw_body: String::new(),
    })
}

fn telegram_release_url(chat_id: &str, username: &str, message_id: &str) -> String {
    let clean_user = username.trim_start_matches('@');
    if !clean_user.is_empty()
        && !clean_user.starts_with('-')
        && !clean_user.chars().all(|c| c.is_ascii_digit())
    {
        return format!("https://t.me/{clean_user}/{message_id}");
    }
    if let Some(stripped) = chat_id.strip_prefix("-100") {
        return format!("https://t.me/c/{stripped}/{message_id}");
    }
    format!("https://t.me/{message_id}")
}

async fn send_telegram_post(
    provider: &TelegramProvider,
    rt: &ProviderRuntime<'_>,
    ctx: &IntegrationContext,
    post: &PostInput,
    reply_to_message_id: Option<i64>,
) -> Result<PublishOutcome, ProviderError> {
    let bot_token = resolve_bot_token(rt, Some(ctx))?;
    let chat_id = if !ctx.access_token.trim().is_empty() {
        ctx.access_token.trim()
    } else {
        ctx.account_id.trim()
    };

    let (method, req) = if post.media.is_empty() {
        let mut body = json!({
            "chat_id": chat_id,
            "text": post.message,
            "parse_mode": "HTML",
        });
        if let Some(rid) = reply_to_message_id {
            body["reply_to_message_id"] = json!(rid);
        }
        (
            "sendMessage",
            HttpRequest::new(
                HttpMethod::Post,
                format!("{API_BASE}/bot{bot_token}/sendMessage"),
            )
            .json(body),
        )
    } else if post.media.len() == 1 {
        let item = &post.media[0];
        let (method, field_name, url_max) = if item.is_video() {
            ("sendVideo", "video", 20 * 1024 * 1024u64)
        } else if item.is_image() {
            ("sendPhoto", "photo", 5 * 1024 * 1024u64)
        } else {
            ("sendDocument", "document", 20 * 1024 * 1024u64)
        };
        let use_url = item.size_bytes.map(|sz| sz <= url_max).unwrap_or(true);
        let url_endpoint = format!("{API_BASE}/bot{bot_token}/{method}");

        let request = if use_url {
            if let Ok(public_url) = rt.media.public_https_url(item) {
                let mut body = json!({
                    "chat_id": chat_id,
                    field_name: public_url,
                    "parse_mode": "HTML",
                });
                if !post.message.is_empty() {
                    body["caption"] = json!(post.message);
                }
                if let Some(rid) = reply_to_message_id {
                    body["reply_to_message_id"] = json!(rid);
                }
                HttpRequest::new(HttpMethod::Post, url_endpoint).json(body)
            } else {
                let data = rt.media.read_all_capped(item, 50 * 1024 * 1024).await?;
                let mut parts = vec![
                    MultipartPart {
                        name: "chat_id".into(),
                        filename: None,
                        content_type: None,
                        data: chat_id.as_bytes().to_vec(),
                    },
                    MultipartPart {
                        name: "parse_mode".into(),
                        filename: None,
                        content_type: None,
                        data: b"HTML".to_vec(),
                    },
                    MultipartPart {
                        name: field_name.into(),
                        filename: Some(if item.is_video() {
                            "video.mp4".into()
                        } else {
                            "photo.jpg".into()
                        }),
                        content_type: Some(item.mime_type.clone()),
                        data,
                    },
                ];
                if !post.message.is_empty() {
                    parts.push(MultipartPart {
                        name: "caption".into(),
                        filename: None,
                        content_type: None,
                        data: post.message.as_bytes().to_vec(),
                    });
                }
                if let Some(rid) = reply_to_message_id {
                    parts.push(MultipartPart {
                        name: "reply_to_message_id".into(),
                        filename: None,
                        content_type: None,
                        data: rid.to_string().into_bytes(),
                    });
                }
                HttpRequest::new(HttpMethod::Post, url_endpoint).multipart(parts)
            }
        } else {
            let data = rt.media.read_all_capped(item, 50 * 1024 * 1024).await?;
            let mut parts = vec![
                MultipartPart {
                    name: "chat_id".into(),
                    filename: None,
                    content_type: None,
                    data: chat_id.as_bytes().to_vec(),
                },
                MultipartPart {
                    name: "parse_mode".into(),
                    filename: None,
                    content_type: None,
                    data: b"HTML".to_vec(),
                },
                MultipartPart {
                    name: field_name.into(),
                    filename: Some(if item.is_video() {
                        "video.mp4".into()
                    } else {
                        "photo.jpg".into()
                    }),
                    content_type: Some(item.mime_type.clone()),
                    data,
                },
            ];
            if !post.message.is_empty() {
                parts.push(MultipartPart {
                    name: "caption".into(),
                    filename: None,
                    content_type: None,
                    data: post.message.as_bytes().to_vec(),
                });
            }
            if let Some(rid) = reply_to_message_id {
                parts.push(MultipartPart {
                    name: "reply_to_message_id".into(),
                    filename: None,
                    content_type: None,
                    data: rid.to_string().into_bytes(),
                });
            }
            HttpRequest::new(HttpMethod::Post, url_endpoint).multipart(parts)
        };
        (method, request)
    } else {
        // Multi-media album (2-10 items via sendMediaGroup)
        let mut media_arr = Vec::with_capacity(post.media.len().min(10));
        for (idx, item) in post.media.iter().take(10).enumerate() {
            let public_url = rt.media.public_https_url(item)?;
            let media_type = if item.is_video() { "video" } else { "photo" };
            let mut entry = json!({
                "type": media_type,
                "media": public_url,
            });
            if idx == 0 && !post.message.is_empty() {
                entry["caption"] = json!(post.message);
                entry["parse_mode"] = json!("HTML");
            }
            media_arr.push(entry);
        }
        let mut body = json!({
            "chat_id": chat_id,
            "media": media_arr,
        });
        if let Some(rid) = reply_to_message_id {
            body["reply_to_message_id"] = json!(rid);
        }
        (
            "sendMediaGroup",
            HttpRequest::new(
                HttpMethod::Post,
                format!("{API_BASE}/bot{bot_token}/sendMediaGroup"),
            )
            .json(body),
        )
    };

    let resp = rt.http.send(req).await.map_err(map_net_err)?;
    let raw = resp.text();
    let val: Value = serde_json::from_str(&raw).unwrap_or_default();
    let ok = val.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
    if resp.status >= 400 || !ok {
        let retry_after = val
            .pointer("/parameters/retry_after")
            .and_then(|v| v.as_u64())
            .or_else(|| resp.retry_after_secs());
        return Err(provider.classify_error(resp.status, &raw, retry_after));
    }

    let message_id = if method == "sendMediaGroup" {
        val.pointer("/result/0/message_id")
            .and_then(|v| v.as_i64())
            .map(|n| n.to_string())
    } else {
        val.pointer("/result/message_id")
            .and_then(|v| v.as_i64())
            .map(|n| n.to_string())
    }
    .ok_or_else(|| ProviderError::Fatal {
        provider: PROVIDER_ID,
        message: format!("Telegram {method} response missing result.message_id"),
        raw_body: raw,
    })?;

    let release_url = telegram_release_url(chat_id, &ctx.profile_handle, &message_id);
    Ok(PublishOutcome::Completed {
        post_id: message_id,
        release_url,
    })
}

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl SocialProvider for TelegramProvider {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            identifier: PROVIDER_ID,
            display_name: "Telegram",
            tier: "P0",
            category: "community",
            color: "#26A5E4",
            auth_kind: AuthKind::BotPairing,
            editor: EditorKind::Html,
            media_upload_mode: MediaUploadMode::Hybrid,
            env_client_id_var: Some("TELEGRAM_TOKEN"),
            env_client_secret_var: None,
            required_scopes: &[],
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
            supports_carousel: true,
            supports_stories: false,
            supports_threads_or_comments: true,
            supports_media_in_comments: true,
            supports_alt_text: false,
            supports_ai_disclosure: false,
            max_chars_text: 4_096,
            max_chars_with_media: 1_024,
            count_chars_as_graphemes: false,
            supports_account_analytics: false,
            account_analytics_days: &[],
            supports_post_analytics: false,
            deprecated: false,
            caveats: &[
                "Text messages allow up to 4,096 characters, but media captions are strictly limited to 1,024 characters.",
                "Telegram Bot API exposes no message views or channel analytics.",
                "Public Bot API limits uploads to 20 MB via URL (5 MB photo) or 50 MB via multipart.",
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
                message: "Telegram message must contain text or media.".into(),
            });
        }
        if post.media.len() > 10 {
            issues.push(ValidationIssue {
                field: "media".into(),
                message: "Telegram media groups allow at most 10 items.".into(),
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
        let desc = parsed
            .as_ref()
            .and_then(|v| v.get("description").and_then(|s| s.as_str()))
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("Telegram Bot API error (HTTP {status})"));
        let lower = desc.to_ascii_lowercase();

        if status == 403
            || lower.contains("bot was kicked")
            || lower.contains("bot is not a member")
            || lower.contains("chat not found")
        {
            return ProviderError::Disconnect {
                provider: PROVIDER_ID,
                message: desc,
                raw_body: body.to_string(),
            };
        }
        if status == 429 || lower.contains("too many requests") {
            let retry = parsed
                .as_ref()
                .and_then(|v| {
                    v.pointer("/parameters/retry_after")
                        .and_then(|x| x.as_u64())
                })
                .or(retry_after_header)
                .or(Some(30));
            return ProviderError::RateLimited {
                provider: PROVIDER_ID,
                message: desc,
                retry_after_secs: retry,
                raw_body: body.to_string(),
            };
        }
        if status >= 500 {
            return ProviderError::Retryable {
                provider: PROVIDER_ID,
                message: desc,
                raw_body: body.to_string(),
            };
        }
        ProviderError::Fatal {
            provider: PROVIDER_ID,
            message: desc,
            raw_body: body.to_string(),
        }
    }

    async fn generate_auth_url(
        &self,
        rt: &ProviderRuntime<'_>,
    ) -> Result<AuthUrlResponse, ProviderError> {
        let state = random_urlsafe(16);
        let mut bot_username = "BotFather".to_string();
        if let Ok(token) = resolve_bot_token(rt, None) {
            if let Ok(resp) = rt
                .http
                .send(HttpRequest::new(
                    HttpMethod::Get,
                    format!("{API_BASE}/bot{token}/getMe"),
                ))
                .await
            {
                if resp.status < 400 {
                    if let Ok(val) = resp.json() {
                        if let Some(u) = val.pointer("/result/username").and_then(|v| v.as_str()) {
                            bot_username = u.to_string();
                        }
                    }
                }
            }
        }
        let url =
            format!("https://t.me/{bot_username}?startchannel&admin=post_messages+delete_messages");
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
        let chat_id = params
            .custom_fields
            .get("chat_id")
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                if !params.code.trim().is_empty() {
                    Some(params.code.trim().to_string())
                } else {
                    None
                }
            })
            .ok_or_else(|| ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: "Telegram pairing requires chat_id (e.g. -1001234567890 or @channel)."
                    .into(),
                raw_body: String::new(),
            })?;

        let custom_bot = params
            .custom_fields
            .get("bot_token")
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let bot_token = match &custom_bot {
            Some(t) => t.clone(),
            None => resolve_bot_token(rt, None)?,
        };

        let resp = rt
            .http
            .send(
                HttpRequest::new(
                    HttpMethod::Post,
                    format!("{API_BASE}/bot{bot_token}/getChat"),
                )
                .json(json!({ "chat_id": chat_id })),
            )
            .await
            .map_err(map_net_err)?;
        let raw = resp.text();
        let val: Value = serde_json::from_str(&raw).unwrap_or_default();
        if resp.status >= 400 || !val.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
            return Err(self.classify_error(resp.status, &raw, resp.retry_after_secs()));
        }
        let res = val.get("result").unwrap_or(&val);
        let numeric_id = res
            .get("id")
            .and_then(|v| v.as_i64())
            .map(|n| n.to_string())
            .unwrap_or_else(|| chat_id.clone());
        let username = res
            .get("username")
            .and_then(|v| v.as_str())
            .unwrap_or(&numeric_id)
            .to_string();
        let title = res
            .get("title")
            .or_else(|| res.get("first_name"))
            .and_then(|v| v.as_str())
            .unwrap_or(&username)
            .to_string();

        let mut meta = json!({ "chat_type": res.get("type") });
        if let Some(bt) = custom_bot {
            meta["bot_token"] = json!(bt);
        }

        Ok(AuthTokenDetails {
            account_id: numeric_id.clone(),
            name: title,
            username,
            picture_url: None,
            access_token: numeric_id,
            refresh_token: None,
            expires_in_secs: None,
            granted_scopes: Vec::new(),
            instance_url: None,
            metadata: meta,
        })
    }

    async fn post(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        post: &PostInput,
    ) -> Result<PublishOutcome, ProviderError> {
        send_telegram_post(self, rt, ctx, post, None).await
    }

    async fn comment(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        parent_post_id: &str,
        last_comment_id: Option<&str>,
        comment: &PostInput,
    ) -> Result<PublishOutcome, ProviderError> {
        let reply_id = last_comment_id
            .unwrap_or(parent_post_id)
            .parse::<i64>()
            .ok();
        send_telegram_post(self, rt, ctx, comment, reply_id).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::MediaItem;

    fn sample_post(msg_len: usize, with_media: bool) -> PostInput {
        PostInput {
            post_db_id: "p1".into(),
            account_id: "-100123".into(),
            message: "a".repeat(msg_len),
            title: None,
            media: if with_media {
                vec![MediaItem {
                    storage_key: None,
                    url: "https://cdn.example/img.jpg".into(),
                    mime_type: "image/jpeg".into(),
                    size_bytes: Some(1000),
                    width: None,
                    height: None,
                    alt_text: None,
                    thumbnail_url: None,
                    thumbnail_timestamp_ms: None,
                }]
            } else {
                vec![]
            },
            settings: json!({}),
            idempotency_key: None,
        }
    }

    #[test]
    fn telegram_enforces_4096_text_vs_1024_media_caption_honestly() {
        let provider = TelegramProvider;
        let caps = provider.capabilities();
        assert_eq!(caps.max_chars_text, 4_096);
        assert_eq!(caps.max_chars_with_media, 1_024);

        // Text-only 4096 chars passes, 4097 fails
        assert!(provider
            .validate_post(&sample_post(4096, false), &[])
            .is_ok());
        assert!(provider
            .validate_post(&sample_post(4097, false), &[])
            .is_err());

        // Media caption 1024 chars passes, 1025 fails
        assert!(provider
            .validate_post(&sample_post(1024, true), &[])
            .is_ok());
        let err = provider
            .validate_post(&sample_post(1025, true), &[])
            .unwrap_err();
        assert!(err[0].message.contains("1024"));
    }
}
