//! Community P1 providers: Slack (`slack`), Tumblr (`tumblr`), Dribbble (`dribbble`),
//! and Lemmy (`lemmy`).

use crate::ports::{HttpMethod, HttpRequest, MultipartPart};
use crate::providers::mastodon::validate_instance_url;
use crate::providers::{
    random_urlsafe, validate_against_capabilities, AnalyticsPoint, AnalyticsSeries, AuthKind,
    AuthTokenDetails, AuthUrlResponse, AuthenticateParams, Capabilities, CustomFieldSpec,
    EditorKind, IntegrationContext, MediaUploadMode, PostInput, ProviderError, ProviderRuntime,
    PublishOutcome, SocialProvider, TargetOption, ValidationIssue,
};
use async_trait::async_trait;
use serde_json::{json, Value};

// ===========================================================================
// 1. Slack (`slack`)
// ===========================================================================

const SLACK_API_BASE: &str = "https://slack.com/api";
const SLACK_SCOPES: &[&str] = &[
    "channels:read",
    "chat:write",
    "users:read",
    "channels:join",
    "chat:write.customize",
];

pub struct SlackProvider;

/// Splits long Slack mrkdwn text into Block Kit `section` blocks of at most `max_chars`
/// characters each (Slack rejects any single section block > 3,000 chars).
pub fn split_slack_section_blocks(text: &str, max_chars: usize) -> Vec<Value> {
    if text.is_empty() {
        return Vec::new();
    }
    let limit = max_chars.max(1);
    let mut blocks = Vec::new();
    let mut current = String::new();
    let mut current_len = 0usize;

    for ch in text.chars() {
        if current_len >= limit {
            blocks.push(json!({
                "type": "section",
                "text": { "type": "mrkdwn", "text": current },
            }));
            current = String::new();
            current_len = 0;
        }
        current.push(ch);
        current_len += 1;
    }
    if !current.is_empty() {
        blocks.push(json!({
            "type": "section",
            "text": { "type": "mrkdwn", "text": current },
        }));
    }
    blocks
}

fn check_slack_ok(
    provider: &SlackProvider,
    status: u16,
    raw: &str,
    retry_after: Option<u64>,
) -> Result<Value, ProviderError> {
    if status >= 400 {
        return Err(provider.classify_error(status, raw, retry_after));
    }
    let val: Value = serde_json::from_str(raw).unwrap_or_default();
    if !val.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
        return Err(provider.classify_error(status, raw, retry_after));
    }
    Ok(val)
}

async fn slack_send_message(
    provider: &SlackProvider,
    rt: &ProviderRuntime<'_>,
    ctx: &IntegrationContext,
    post: &PostInput,
    thread_ts: Option<&str>,
) -> Result<PublishOutcome, ProviderError> {
    let channel = post
        .settings
        .get("channel")
        .or_else(|| post.settings.get("channel_id"))
        .and_then(|v| v.as_str())
        .or_else(|| ctx.metadata.get("channel_id").and_then(|v| v.as_str()))
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| ProviderError::Fatal {
            provider: "slack",
            message: "Slack requires a target channel ID in settings.".into(),
            raw_body: String::new(),
        })?;

    // Best-effort join public channel before posting
    let _ = rt
        .http
        .send(
            HttpRequest::new(
                HttpMethod::Post,
                format!("{SLACK_API_BASE}/conversations.join"),
            )
            .bearer(&ctx.access_token)
            .json(json!({ "channel": channel })),
        )
        .await;

    let mut blocks = split_slack_section_blocks(&post.message, 3_000);
    for img in post.media.iter().filter(|m| m.is_image()) {
        let public_url = rt.media.public_https_url(img)?;
        blocks.push(json!({
            "type": "image",
            "image_url": public_url,
            "alt_text": img.alt_text.clone().filter(|s| !s.is_empty()).unwrap_or_else(|| "Image".into()),
        }));
    }
    blocks.truncate(50);

    let mut body = json!({
        "channel": channel,
        "text": post.message,
        "blocks": blocks,
    });
    if let Some(ts) = thread_ts {
        body["thread_ts"] = json!(ts);
    }
    if let Some(u) = post
        .settings
        .get("username")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
    {
        body["username"] = json!(u);
    }
    if let Some(icon) = post
        .settings
        .get("icon_url")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
    {
        body["icon_url"] = json!(icon);
    }

    let resp = rt
        .http
        .send(
            HttpRequest::new(
                HttpMethod::Post,
                format!("{SLACK_API_BASE}/chat.postMessage"),
            )
            .bearer(&ctx.access_token)
            .json(body),
        )
        .await
        .map_err(|e| ProviderError::Retryable {
            provider: "slack",
            message: e.to_string(),
            raw_body: String::new(),
        })?;
    let val = check_slack_ok(provider, resp.status, &resp.text(), resp.retry_after_secs())?;
    let ts = val
        .get("ts")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ProviderError::Fatal {
            provider: "slack",
            message: "Slack chat.postMessage response missing ts".into(),
            raw_body: resp.text(),
        })?
        .to_string();

    // Best-effort permalink lookup
    let mut release_url = format!(
        "https://slack.com/archives/{channel}/p{}",
        ts.replace('.', "")
    );
    let perm_url = format!(
        "{SLACK_API_BASE}/chat.getPermalink?channel={}&message_ts={}",
        urlencoding::encode(channel),
        urlencoding::encode(&ts)
    );
    if let Ok(pr) = rt
        .http
        .send(HttpRequest::new(HttpMethod::Get, perm_url).bearer(&ctx.access_token))
        .await
    {
        if let Ok(pv) = pr.json() {
            if let Some(link) = pv.get("permalink").and_then(|v| v.as_str()) {
                release_url = link.to_string();
            }
        }
    }

    Ok(PublishOutcome::Completed {
        post_id: format!("{channel}:{ts}"),
        release_url,
    })
}

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl SocialProvider for SlackProvider {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            identifier: "slack",
            display_name: "Slack",
            tier: "P1",
            category: "community",
            color: "#4A154B",
            auth_kind: AuthKind::OAuth2,
            editor: EditorKind::Markdown,
            media_upload_mode: MediaUploadMode::UrlPull,
            env_client_id_var: Some("SLACK_ID"),
            env_client_secret_var: Some("SLACK_SECRET"),
            required_scopes: SLACK_SCOPES,
            custom_fields: &[],
            requires_two_step_target: false,
            supports_multi_target_add: false,
            supports_token_refresh: false,
            requires_proactive_cron_refresh: false,
            supports_idempotency_key: false,
            supports_text_only: true,
            supports_images: true,
            max_images: 10,
            supports_video: false,
            max_videos: 0,
            supports_mixed_media: false,
            supports_carousel: false,
            supports_stories: false,
            supports_threads_or_comments: true,
            supports_media_in_comments: true,
            supports_alt_text: true,
            supports_ai_disclosure: false,
            max_chars_text: 40_000,
            max_chars_with_media: 40_000,
            count_chars_as_graphemes: false,
            supports_account_analytics: false,
            account_analytics_days: &[],
            supports_post_analytics: false,
            deprecated: false,
            caveats: &[
                "Long messages are automatically split into <=3,000-character Block Kit section blocks.",
                "Block Kit image blocks support PNG/JPG/GIF URLs only (no MP4 video).",
                "Slack Web API does not expose message analytics.",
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
                message: "Slack message must contain text or images.".into(),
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
        let err_code = serde_json::from_str::<Value>(body)
            .ok()
            .and_then(|v| {
                v.get("error")
                    .and_then(|s| s.as_str())
                    .map(|s| s.to_string())
            })
            .unwrap_or_else(|| format!("http_{status}"));
        if status == 401
            || matches!(
                err_code.as_str(),
                "invalid_auth" | "token_revoked" | "token_expired" | "account_inactive"
            )
        {
            return ProviderError::RefreshNeeded {
                provider: "slack",
                message: format!("Slack authentication error: {err_code}"),
                raw_body: body.to_string(),
            };
        }
        if status == 429 || err_code == "ratelimited" {
            return ProviderError::RateLimited {
                provider: "slack",
                message: format!("Slack rate limited: {err_code}"),
                retry_after_secs: retry_after_header.or(Some(30)),
                raw_body: body.to_string(),
            };
        }
        if status >= 500 || matches!(err_code.as_str(), "internal_error" | "service_unavailable") {
            return ProviderError::Retryable {
                provider: "slack",
                message: format!("Slack transient error: {err_code}"),
                raw_body: body.to_string(),
            };
        }
        ProviderError::Fatal {
            provider: "slack",
            message: format!("Slack API error: {err_code}"),
            raw_body: body.to_string(),
        }
    }

    async fn generate_auth_url(
        &self,
        rt: &ProviderRuntime<'_>,
    ) -> Result<AuthUrlResponse, ProviderError> {
        let state = random_urlsafe(24);
        let scope = SLACK_SCOPES.join(",");
        let url = format!(
            "https://slack.com/oauth/v2/authorize?client_id={}&redirect_uri={}&scope={}&state={}",
            urlencoding::encode(&rt.config.client_id),
            urlencoding::encode(&rt.config.redirect_uri),
            urlencoding::encode(&scope),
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
        let secret = rt
            .config
            .client_secret
            .as_deref()
            .ok_or_else(|| ProviderError::Fatal {
                provider: "slack",
                message: "Missing SLACK_SECRET configuration".into(),
                raw_body: String::new(),
            })?;
        let resp = rt
            .http
            .send(
                HttpRequest::new(
                    HttpMethod::Post,
                    format!("{SLACK_API_BASE}/oauth.v2.access"),
                )
                .form(vec![
                    ("client_id".into(), rt.config.client_id.clone()),
                    ("client_secret".into(), secret.to_string()),
                    ("code".into(), params.code),
                    ("redirect_uri".into(), rt.config.redirect_uri.clone()),
                ]),
            )
            .await
            .map_err(|e| ProviderError::Retryable {
                provider: "slack",
                message: e.to_string(),
                raw_body: String::new(),
            })?;
        let val = check_slack_ok(self, resp.status, &resp.text(), resp.retry_after_secs())?;
        let access_token = val
            .get("access_token")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let team_id = val
            .pointer("/team/id")
            .and_then(|v| v.as_str())
            .unwrap_or("slack")
            .to_string();
        let team_name = val
            .pointer("/team/name")
            .and_then(|v| v.as_str())
            .unwrap_or("Slack Workspace")
            .to_string();
        Ok(AuthTokenDetails {
            account_id: team_id,
            name: team_name.clone(),
            username: team_name,
            picture_url: None,
            access_token,
            refresh_token: val
                .get("refresh_token")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string()),
            expires_in_secs: val.get("expires_in").and_then(|v| v.as_i64()),
            granted_scopes: SLACK_SCOPES.iter().map(|s| s.to_string()).collect(),
            instance_url: None,
            metadata: json!({ "bot_user_id": val.get("bot_user_id") }),
        })
    }

    async fn list_targets(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
    ) -> Result<Vec<TargetOption>, ProviderError> {
        let resp = rt
            .http
            .send(
                HttpRequest::new(
                    HttpMethod::Get,
                    format!("{SLACK_API_BASE}/conversations.list?types=public_channel&limit=200"),
                )
                .bearer(&ctx.access_token),
            )
            .await
            .map_err(|e| ProviderError::Retryable {
                provider: "slack",
                message: e.to_string(),
                raw_body: String::new(),
            })?;
        let val = check_slack_ok(self, resp.status, &resp.text(), resp.retry_after_secs())?;
        let mut out = Vec::new();
        if let Some(channels) = val.get("channels").and_then(|v| v.as_array()) {
            for ch in channels {
                let Some(id) = ch.get("id").and_then(|v| v.as_str()) else {
                    continue;
                };
                let name = ch.get("name").and_then(|v| v.as_str()).unwrap_or(id);
                out.push(TargetOption {
                    id: id.to_string(),
                    name: format!("#{name}"),
                    username: Some(name.to_string()),
                    picture_url: None,
                    access_token: None,
                    metadata: json!({ "is_archived": ch.get("is_archived") }),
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
        slack_send_message(self, rt, ctx, post, None).await
    }

    async fn comment(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        parent_post_id: &str,
        _last_comment_id: Option<&str>,
        comment: &PostInput,
    ) -> Result<PublishOutcome, ProviderError> {
        let ts = parent_post_id
            .split_once(':')
            .map(|(_, t)| t)
            .unwrap_or(parent_post_id);
        slack_send_message(self, rt, ctx, comment, Some(ts)).await
    }
}

// ===========================================================================
// 2. Tumblr (`tumblr`)
// ===========================================================================

const TUMBLR_API_BASE: &str = "https://api.tumblr.com/v2";
const TUMBLR_SCOPES: &[&str] = &["write", "offline_access"];

pub struct TumblrProvider;

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl SocialProvider for TumblrProvider {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            identifier: "tumblr",
            display_name: "Tumblr",
            tier: "P1",
            category: "community",
            color: "#35465C",
            auth_kind: AuthKind::OAuth2,
            editor: EditorKind::Plain,
            media_upload_mode: MediaUploadMode::Multipart,
            env_client_id_var: Some("TUMBLR_CLIENT_ID"),
            env_client_secret_var: Some("TUMBLR_CLIENT_SECRET"),
            required_scopes: TUMBLR_SCOPES,
            custom_fields: &[],
            requires_two_step_target: true,
            supports_multi_target_add: true,
            supports_token_refresh: true,
            requires_proactive_cron_refresh: false,
            supports_idempotency_key: false,
            supports_text_only: true,
            supports_images: true,
            max_images: 30,
            supports_video: true,
            max_videos: 1,
            supports_mixed_media: false,
            supports_carousel: false,
            supports_stories: false,
            supports_threads_or_comments: false,
            supports_media_in_comments: false,
            supports_alt_text: true,
            supports_ai_disclosure: false,
            max_chars_text: 32_768,
            max_chars_with_media: 32_768,
            count_chars_as_graphemes: false,
            supports_account_analytics: false,
            account_analytics_days: &[],
            supports_post_analytics: true,
            deprecated: false,
            caveats: &[
                "Uses Tumblr Neue Post Format (NPF) JSON for text posts and multipart NPF for images/video.",
                "Post analytics (notes, likes, reblogs) authenticate using the app consumer api_key.",
            ],
        }
    }

    fn validate_post(
        &self,
        post: &PostInput,
        comments: &[PostInput],
    ) -> Result<(), Vec<ValidationIssue>> {
        let issues = validate_against_capabilities(&self.capabilities(), post, comments);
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
        let code = parsed
            .as_ref()
            .and_then(|v| v.pointer("/errors/0/code").and_then(|c| c.as_i64()));
        let message = parsed
            .as_ref()
            .and_then(|v| {
                v.pointer("/errors/0/detail")
                    .or_else(|| v.pointer("/meta/msg"))
                    .and_then(|s| s.as_str())
                    .map(|s| s.to_string())
            })
            .unwrap_or_else(|| format!("Tumblr API error (HTTP {status})"));

        if status == 401 || body.contains("invalid_grant") || body.contains("invalid_token") {
            return ProviderError::RefreshNeeded {
                provider: "tumblr",
                message,
                raw_body: body.to_string(),
            };
        }
        if status == 429 || matches!(code, Some(8023) | Some(8004) | Some(8011) | Some(8022)) {
            return ProviderError::RateLimited {
                provider: "tumblr",
                message,
                retry_after_secs: retry_after_header.or(Some(300)),
                raw_body: body.to_string(),
            };
        }
        if status >= 500 || matches!(code, Some(8006) | Some(8009) | Some(8010)) {
            return ProviderError::Retryable {
                provider: "tumblr",
                message,
                raw_body: body.to_string(),
            };
        }
        ProviderError::Fatal {
            provider: "tumblr",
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
            "https://www.tumblr.com/oauth2/authorize?client_id={}&response_type=code&scope=write%20offline_access&state={}&redirect_uri={}",
            urlencoding::encode(&rt.config.client_id),
            urlencoding::encode(&state),
            urlencoding::encode(&rt.config.redirect_uri),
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
        let secret = rt
            .config
            .client_secret
            .as_deref()
            .ok_or_else(|| ProviderError::Fatal {
                provider: "tumblr",
                message: "Missing TUMBLR_CLIENT_SECRET configuration".into(),
                raw_body: String::new(),
            })?;
        let resp =
            rt.http
                .send(
                    HttpRequest::new(HttpMethod::Post, format!("{TUMBLR_API_BASE}/oauth2/token"))
                        .form(vec![
                            ("grant_type".into(), "authorization_code".into()),
                            ("client_id".into(), rt.config.client_id.clone()),
                            ("client_secret".into(), secret.to_string()),
                            ("code".into(), params.code),
                            ("redirect_uri".into(), rt.config.redirect_uri.clone()),
                        ]),
                )
                .await
                .map_err(|e| ProviderError::Retryable {
                    provider: "tumblr",
                    message: e.to_string(),
                    raw_body: String::new(),
                })?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let tok = resp.json().unwrap_or_default();
        let access_token = tok
            .get("access_token")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let refresh_token = tok
            .get("refresh_token")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let expires_in = tok
            .get("expires_in")
            .and_then(|v| v.as_i64())
            .or(Some(3600));

        let info_resp = rt
            .http
            .send(
                HttpRequest::new(HttpMethod::Get, format!("{TUMBLR_API_BASE}/user/info"))
                    .bearer(&access_token),
            )
            .await
            .map_err(|e| ProviderError::Retryable {
                provider: "tumblr",
                message: e.to_string(),
                raw_body: String::new(),
            })?;
        if info_resp.status >= 400 {
            return Err(self.classify_error(
                info_resp.status,
                &info_resp.text(),
                info_resp.retry_after_secs(),
            ));
        }
        let info = info_resp.json().unwrap_or_default();
        let name = info
            .pointer("/response/user/name")
            .and_then(|v| v.as_str())
            .unwrap_or("tumblr-user")
            .to_string();
        Ok(AuthTokenDetails {
            account_id: name.clone(),
            name: name.clone(),
            username: name,
            picture_url: None,
            access_token,
            refresh_token,
            expires_in_secs: expires_in,
            granted_scopes: TUMBLR_SCOPES.iter().map(|s| s.to_string()).collect(),
            instance_url: None,
            metadata: json!({}),
        })
    }

    async fn refresh_token(
        &self,
        rt: &ProviderRuntime<'_>,
        refresh_token: &str,
        ctx: Option<&IntegrationContext>,
    ) -> Result<AuthTokenDetails, ProviderError> {
        let secret = rt
            .config
            .client_secret
            .as_deref()
            .ok_or_else(|| ProviderError::Fatal {
                provider: "tumblr",
                message: "Missing TUMBLR_CLIENT_SECRET configuration".into(),
                raw_body: String::new(),
            })?;
        let resp =
            rt.http
                .send(
                    HttpRequest::new(HttpMethod::Post, format!("{TUMBLR_API_BASE}/oauth2/token"))
                        .form(vec![
                            ("grant_type".into(), "refresh_token".into()),
                            ("client_id".into(), rt.config.client_id.clone()),
                            ("client_secret".into(), secret.to_string()),
                            ("refresh_token".into(), refresh_token.to_string()),
                        ]),
                )
                .await
                .map_err(|e| ProviderError::Retryable {
                    provider: "tumblr",
                    message: e.to_string(),
                    raw_body: String::new(),
                })?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let tok = resp.json().unwrap_or_default();
        let access_token = tok
            .get("access_token")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let new_refresh = tok
            .get("refresh_token")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .or_else(|| Some(refresh_token.to_string()));
        Ok(AuthTokenDetails {
            account_id: ctx.map(|c| c.account_id.clone()).unwrap_or_default(),
            name: ctx.map(|c| c.profile_handle.clone()).unwrap_or_default(),
            username: ctx.map(|c| c.profile_handle.clone()).unwrap_or_default(),
            picture_url: None,
            access_token,
            refresh_token: new_refresh,
            expires_in_secs: tok
                .get("expires_in")
                .and_then(|v| v.as_i64())
                .or(Some(3600)),
            granted_scopes: TUMBLR_SCOPES.iter().map(|s| s.to_string()).collect(),
            instance_url: None,
            metadata: json!({}),
        })
    }

    async fn list_targets(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
    ) -> Result<Vec<TargetOption>, ProviderError> {
        let resp = rt
            .http
            .send(
                HttpRequest::new(HttpMethod::Get, format!("{TUMBLR_API_BASE}/user/info"))
                    .bearer(&ctx.access_token),
            )
            .await
            .map_err(|e| ProviderError::Retryable {
                provider: "tumblr",
                message: e.to_string(),
                raw_body: String::new(),
            })?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let mut out = Vec::new();
        if let Ok(val) = resp.json() {
            if let Some(blogs) = val
                .pointer("/response/user/blogs")
                .and_then(|v| v.as_array())
            {
                for b in blogs {
                    let Some(name) = b.get("name").and_then(|v| v.as_str()) else {
                        continue;
                    };
                    let title = b.get("title").and_then(|v| v.as_str()).unwrap_or(name);
                    let pic = b
                        .pointer("/avatar/0/url")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                    out.push(TargetOption {
                        id: name.to_string(),
                        name: title.to_string(),
                        username: Some(name.to_string()),
                        picture_url: pic,
                        access_token: Some(ctx.access_token.clone()),
                        metadata: json!({ "url": b.get("url") }),
                    });
                }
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
        let blog = post
            .settings
            .get("blog")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(&ctx.account_id);
        let mut content = Vec::new();
        if let Some(title) = post.title.as_deref().filter(|s| !s.trim().is_empty()) {
            content.push(json!({
                "type": "text",
                "subtype": "heading1",
                "text": title,
            }));
        }
        // Split paragraphs into <= 4,096 char NPF text blocks
        for para in post.message.split("\n\n").filter(|p| !p.trim().is_empty()) {
            let mut buf = String::new();
            let mut count = 0usize;
            for ch in para.chars() {
                if count >= 4096 {
                    content.push(json!({ "type": "text", "text": buf }));
                    buf = String::new();
                    count = 0;
                }
                buf.push(ch);
                count += 1;
            }
            if !buf.is_empty() {
                content.push(json!({ "type": "text", "text": buf }));
            }
        }

        let mut parts = Vec::new();
        for (idx, item) in post.media.iter().enumerate() {
            let ident = format!("media-{idx}");
            let bytes = rt.media.read_all_capped(item, 25 * 1024 * 1024).await?;
            let w = item.width.unwrap_or(800);
            let h = item.height.unwrap_or(600);
            if item.is_video() {
                content.push(json!({
                    "type": "video",
                    "provider": "tumblr",
                    "media": {
                        "type": item.mime_type,
                        "identifier": ident,
                        "width": w,
                        "height": h,
                    }
                }));
            } else {
                let mut img_blk = json!({
                    "type": "image",
                    "media": [{
                        "type": item.mime_type,
                        "identifier": ident,
                        "width": w,
                        "height": h,
                    }]
                });
                if let Some(alt) = &item.alt_text {
                    if !alt.is_empty() {
                        img_blk["alt_text"] = json!(alt);
                    }
                }
                content.push(img_blk);
            }
            parts.push(MultipartPart {
                name: ident,
                filename: Some(if item.is_video() {
                    format!("video_{idx}.mp4")
                } else {
                    format!("image_{idx}.jpg")
                }),
                content_type: Some(item.mime_type.clone()),
                data: bytes,
            });
        }

        let mut payload = json!({
            "content": content,
            "state": post.settings.get("state").and_then(|v| v.as_str()).unwrap_or("published"),
        });
        if let Some(tags) = post.settings.get("tags").and_then(|v| v.as_array()) {
            let csv: Vec<&str> = tags.iter().filter_map(|v| v.as_str()).collect();
            if !csv.is_empty() {
                payload["tags"] = json!(csv.join(","));
            }
        }
        if let Some(src) = post.settings.get("source_url").and_then(|v| v.as_str()) {
            if !src.is_empty() {
                payload["source_url"] = json!(src);
            }
        }

        let url = format!("{TUMBLR_API_BASE}/blog/{blog}/posts");
        let req = if parts.is_empty() {
            HttpRequest::new(HttpMethod::Post, url)
                .bearer(&ctx.access_token)
                .json(payload)
        } else {
            parts.insert(
                0,
                MultipartPart {
                    name: "json".into(),
                    filename: None,
                    content_type: Some("application/json".into()),
                    data: payload.to_string().into_bytes(),
                },
            );
            HttpRequest::new(HttpMethod::Post, url)
                .bearer(&ctx.access_token)
                .multipart(parts)
        };

        let resp = rt
            .http
            .send(req)
            .await
            .map_err(|e| ProviderError::Retryable {
                provider: "tumblr",
                message: e.to_string(),
                raw_body: String::new(),
            })?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let val = resp.json().unwrap_or_default();
        let post_id = val
            .pointer("/response/id_string")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .or_else(|| {
                val.pointer("/response/id")
                    .and_then(|v| v.as_u64())
                    .map(|n| n.to_string())
            })
            .ok_or_else(|| ProviderError::Fatal {
                provider: "tumblr",
                message: "Tumblr post response missing response.id".into(),
                raw_body: resp.text(),
            })?;
        Ok(PublishOutcome::Completed {
            release_url: format!("https://www.tumblr.com/{blog}/{post_id}"),
            post_id,
        })
    }

    async fn post_analytics(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        post_id: &str,
    ) -> Result<Vec<AnalyticsSeries>, ProviderError> {
        let blog = &ctx.account_id;
        let api_key = &rt.config.client_id;
        let url = format!(
            "{TUMBLR_API_BASE}/blog/{blog}/notes?id={}&mode=conversation&api_key={}",
            urlencoding::encode(post_id),
            urlencoding::encode(api_key),
        );
        let resp = rt
            .http
            .send(HttpRequest::new(HttpMethod::Get, url))
            .await
            .map_err(|e| ProviderError::Retryable {
                provider: "tumblr",
                message: e.to_string(),
                raw_body: String::new(),
            })?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let val = resp.json().unwrap_or_default();
        let res = val.get("response").unwrap_or(&val);
        let today = chrono::DateTime::from_timestamp(rt.now_unix, 0)
            .map(|dt| dt.format("%Y-%m-%d").to_string())
            .unwrap_or_else(|| "1970-01-01".to_string());
        let metrics = [
            ("total_notes", "Notes"),
            ("total_likes", "Likes"),
            ("total_reblogs", "Reblogs"),
        ];
        Ok(metrics
            .iter()
            .map(|(k, label)| {
                let v = res.get(*k).and_then(|x| x.as_f64()).unwrap_or(0.0);
                AnalyticsSeries {
                    label: (*label).to_string(),
                    metric_key: (*k).to_string(),
                    total: v,
                    points: vec![AnalyticsPoint {
                        date: today.clone(),
                        value: v,
                    }],
                }
            })
            .collect())
    }
}

// ===========================================================================
// 3. Dribbble (`dribbble`) — honest `supports_token_refresh: false`!
// ===========================================================================

const DRIBBBLE_API_BASE: &str = "https://api.dribbble.com/v2";
const DRIBBBLE_SCOPES: &[&str] = &["public", "upload"];

pub struct DribbbleProvider;

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl SocialProvider for DribbbleProvider {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            identifier: "dribbble",
            display_name: "Dribbble",
            tier: "P1",
            category: "community",
            color: "#EA4C89",
            auth_kind: AuthKind::OAuth2,
            editor: EditorKind::Html,
            media_upload_mode: MediaUploadMode::Multipart,
            env_client_id_var: Some("DRIBBBLE_CLIENT_ID"),
            env_client_secret_var: Some("DRIBBBLE_CLIENT_SECRET"),
            required_scopes: DRIBBBLE_SCOPES,
            custom_fields: &[],
            requires_two_step_target: false,
            supports_multi_target_add: false,
            supports_token_refresh: false,
            requires_proactive_cron_refresh: false,
            supports_idempotency_key: false,
            supports_text_only: false,
            supports_images: true,
            max_images: 1,
            supports_video: false,
            max_videos: 0,
            supports_mixed_media: false,
            supports_carousel: false,
            supports_stories: false,
            supports_threads_or_comments: false,
            supports_media_in_comments: false,
            supports_alt_text: false,
            supports_ai_disclosure: false,
            max_chars_text: 40_000,
            max_chars_with_media: 40_000,
            count_chars_as_graphemes: false,
            supports_account_analytics: false,
            account_analytics_days: &[],
            supports_post_analytics: false,
            deprecated: false,
            caveats: &[
                "Dribbble OAuth2 tokens do not expire and do not support programmatic refresh.",
                "Shots require exactly 1 image (4:3 aspect ratio, e.g. 800x600 or 1600x1200, <=10 MB).",
                "Dribbble API v2 removed public analytics endpoints.",
            ],
        }
    }

    fn validate_post(
        &self,
        post: &PostInput,
        comments: &[PostInput],
    ) -> Result<(), Vec<ValidationIssue>> {
        let mut issues = validate_against_capabilities(&self.capabilities(), post, comments);
        let title = post
            .title
            .as_deref()
            .or_else(|| post.settings.get("title").and_then(|v| v.as_str()))
            .unwrap_or("");
        if title.trim().is_empty() {
            issues.push(ValidationIssue {
                field: "title".into(),
                message: "Dribbble shots require a title.".into(),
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
        if status == 401 {
            return ProviderError::Disconnect {
                provider: "dribbble",
                message: format!("Dribbble token invalid/revoked; reconnect required: {body}"),
                raw_body: body.to_string(),
            };
        }
        if status == 429 {
            return ProviderError::RateLimited {
                provider: "dribbble",
                message: format!("Dribbble rate limit exceeded: {body}"),
                retry_after_secs: retry_after_header.or(Some(60)),
                raw_body: body.to_string(),
            };
        }
        if status >= 500 {
            return ProviderError::Retryable {
                provider: "dribbble",
                message: format!("Dribbble transient error (HTTP {status})"),
                raw_body: body.to_string(),
            };
        }
        ProviderError::Fatal {
            provider: "dribbble",
            message: format!("Dribbble API error (HTTP {status}): {body}"),
            raw_body: body.to_string(),
        }
    }

    async fn generate_auth_url(
        &self,
        rt: &ProviderRuntime<'_>,
    ) -> Result<AuthUrlResponse, ProviderError> {
        let state = random_urlsafe(24);
        let url = format!(
            "https://dribbble.com/oauth/authorize?client_id={}&redirect_uri={}&response_type=code&scope=public+upload&state={}",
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
        let secret = rt
            .config
            .client_secret
            .as_deref()
            .ok_or_else(|| ProviderError::Fatal {
                provider: "dribbble",
                message: "Missing DRIBBBLE_CLIENT_SECRET configuration".into(),
                raw_body: String::new(),
            })?;
        let resp = rt
            .http
            .send(
                HttpRequest::new(HttpMethod::Post, "https://dribbble.com/oauth/token").form(vec![
                    ("client_id".into(), rt.config.client_id.clone()),
                    ("client_secret".into(), secret.to_string()),
                    ("code".into(), params.code),
                    ("redirect_uri".into(), rt.config.redirect_uri.clone()),
                ]),
            )
            .await
            .map_err(|e| ProviderError::Retryable {
                provider: "dribbble",
                message: e.to_string(),
                raw_body: String::new(),
            })?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let tok = resp.json().unwrap_or_default();
        let access_token = tok
            .get("access_token")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ProviderError::Fatal {
                provider: "dribbble",
                message: "Dribbble token response missing access_token".into(),
                raw_body: resp.text(),
            })?
            .to_string();

        let me_resp = rt
            .http
            .send(
                HttpRequest::new(HttpMethod::Get, format!("{DRIBBBLE_API_BASE}/user"))
                    .bearer(&access_token),
            )
            .await
            .map_err(|e| ProviderError::Retryable {
                provider: "dribbble",
                message: e.to_string(),
                raw_body: String::new(),
            })?;
        if me_resp.status >= 400 {
            return Err(self.classify_error(
                me_resp.status,
                &me_resp.text(),
                me_resp.retry_after_secs(),
            ));
        }
        let me = me_resp.json().unwrap_or_default();
        let id = me
            .get("id")
            .and_then(|v| v.as_u64())
            .map(|n| n.to_string())
            .unwrap_or_default();
        let login = me
            .get("login")
            .and_then(|v| v.as_str())
            .unwrap_or(&id)
            .to_string();
        let name = me
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or(&login)
            .to_string();
        let avatar = me
            .get("avatar_url")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        Ok(AuthTokenDetails {
            account_id: id,
            name,
            username: login,
            picture_url: avatar,
            access_token,
            refresh_token: None,
            expires_in_secs: None,
            granted_scopes: DRIBBBLE_SCOPES.iter().map(|s| s.to_string()).collect(),
            instance_url: None,
            metadata: json!({ "teams": me.get("teams") }),
        })
    }

    async fn post(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        post: &PostInput,
    ) -> Result<PublishOutcome, ProviderError> {
        let img = post
            .media
            .iter()
            .find(|m| m.is_image())
            .ok_or_else(|| ProviderError::Fatal {
                provider: "dribbble",
                message: "Dribbble shots require exactly 1 image.".into(),
                raw_body: String::new(),
            })?;
        let bytes = rt.media.read_all_capped(img, 10 * 1024 * 1024).await?;
        let title = post
            .title
            .as_deref()
            .or_else(|| post.settings.get("title").and_then(|v| v.as_str()))
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("New Shot");
        let mut parts = vec![
            MultipartPart {
                name: "image".into(),
                filename: Some("shot.png".into()),
                content_type: Some(img.mime_type.clone()),
                data: bytes,
            },
            MultipartPart {
                name: "title".into(),
                filename: None,
                content_type: None,
                data: title.as_bytes().to_vec(),
            },
            MultipartPart {
                name: "description".into(),
                filename: None,
                content_type: None,
                data: post.message.as_bytes().to_vec(),
            },
        ];
        if let Some(team_id) = post
            .settings
            .get("team_id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            parts.push(MultipartPart {
                name: "team_id".into(),
                filename: None,
                content_type: None,
                data: team_id.as_bytes().to_vec(),
            });
        }
        if let Some(tags) = post.settings.get("tags").and_then(|v| v.as_array()) {
            for t in tags.iter().filter_map(|v| v.as_str()) {
                parts.push(MultipartPart {
                    name: "tags[]".into(),
                    filename: None,
                    content_type: None,
                    data: t.as_bytes().to_vec(),
                });
            }
        }

        let resp = rt
            .http
            .send(
                HttpRequest::new(HttpMethod::Post, format!("{DRIBBBLE_API_BASE}/shots"))
                    .bearer(&ctx.access_token)
                    .multipart(parts),
            )
            .await
            .map_err(|e| ProviderError::Retryable {
                provider: "dribbble",
                message: e.to_string(),
                raw_body: String::new(),
            })?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let shot_id = resp
            .header("location")
            .and_then(|loc| loc.rsplit('/').next())
            .map(|s| s.to_string())
            .or_else(|| {
                resp.json()
                    .ok()
                    .and_then(|v| v.get("id").and_then(|x| x.as_u64()).map(|n| n.to_string()))
            })
            .unwrap_or_else(|| "accepted".to_string());
        Ok(PublishOutcome::Completed {
            release_url: format!("https://dribbble.com/shots/{shot_id}"),
            post_id: shot_id,
        })
    }
}

// ===========================================================================
// 4. Lemmy (`lemmy`)
// ===========================================================================

const DEFAULT_LEMMY_URL: &str = "https://lemmy.world";

const LEMMY_CUSTOM_FIELDS: &[CustomFieldSpec] = &[
    CustomFieldSpec {
        key: "service",
        label: "Lemmy Instance URL",
        placeholder: "https://lemmy.world",
        secret: false,
        required: false,
        default_value: Some("https://lemmy.world"),
    },
    CustomFieldSpec {
        key: "identifier",
        label: "Username or Email",
        placeholder: "alice",
        secret: false,
        required: true,
        default_value: None,
    },
    CustomFieldSpec {
        key: "password",
        label: "Password",
        placeholder: "••••••••",
        secret: true,
        required: true,
        default_value: None,
    },
];

pub struct LemmyProvider;

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl SocialProvider for LemmyProvider {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            identifier: "lemmy",
            display_name: "Lemmy",
            tier: "P1",
            category: "community",
            color: "#00BC8C",
            auth_kind: AuthKind::UsernamePasswordJwt,
            editor: EditorKind::Markdown,
            media_upload_mode: MediaUploadMode::UrlPull,
            env_client_id_var: None,
            env_client_secret_var: None,
            required_scopes: &[],
            custom_fields: LEMMY_CUSTOM_FIELDS,
            requires_two_step_target: false,
            supports_multi_target_add: false,
            supports_token_refresh: false,
            requires_proactive_cron_refresh: false,
            supports_idempotency_key: false,
            supports_text_only: true,
            supports_images: true,
            max_images: 1,
            supports_video: false,
            max_videos: 0,
            supports_mixed_media: false,
            supports_carousel: false,
            supports_stories: false,
            supports_threads_or_comments: true,
            supports_media_in_comments: false,
            supports_alt_text: false,
            supports_ai_disclosure: false,
            max_chars_text: 10_000,
            max_chars_with_media: 10_000,
            count_chars_as_graphemes: false,
            supports_account_analytics: false,
            account_analytics_days: &[],
            supports_post_analytics: true,
            deprecated: false,
            caveats: &[
                "Authenticates via username/password JWT (stored and reused to avoid /user/login rate limits).",
                "Images use external public URLs; native video hosting is unsupported.",
            ],
        }
    }

    fn validate_post(
        &self,
        post: &PostInput,
        comments: &[PostInput],
    ) -> Result<(), Vec<ValidationIssue>> {
        let mut issues = validate_against_capabilities(&self.capabilities(), post, comments);
        let title = post
            .title
            .as_deref()
            .or_else(|| post.settings.get("title").and_then(|v| v.as_str()))
            .unwrap_or("");
        if title.trim().is_empty() {
            issues.push(ValidationIssue {
                field: "title".into(),
                message: "Lemmy posts require a title.".into(),
            });
        }
        if post.settings.get("community_id").is_none() {
            issues.push(ValidationIssue {
                field: "settings.community_id".into(),
                message: "Lemmy requires a numeric community_id in settings.".into(),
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
        if status == 401 || body.contains("not_logged_in") || body.contains("incorrect_login") {
            return ProviderError::RefreshNeeded {
                provider: "lemmy",
                message: "Lemmy JWT expired or invalid; reconnect required.".into(),
                raw_body: body.to_string(),
            };
        }
        if status == 429 || body.contains("rate_limit_error") {
            return ProviderError::RateLimited {
                provider: "lemmy",
                message: "Lemmy instance rate limit reached.".into(),
                retry_after_secs: retry_after_header.or(Some(120)),
                raw_body: body.to_string(),
            };
        }
        if status >= 500 {
            return ProviderError::Retryable {
                provider: "lemmy",
                message: format!("Lemmy instance transient error (HTTP {status})"),
                raw_body: body.to_string(),
            };
        }
        ProviderError::Fatal {
            provider: "lemmy",
            message: format!("Lemmy API error (HTTP {status}): {body}"),
            raw_body: body.to_string(),
        }
    }

    async fn generate_auth_url(
        &self,
        _rt: &ProviderRuntime<'_>,
    ) -> Result<AuthUrlResponse, ProviderError> {
        Ok(AuthUrlResponse {
            url: DEFAULT_LEMMY_URL.into(),
            state: "credentials".into(),
            code_verifier: None,
        })
    }

    async fn authenticate(
        &self,
        rt: &ProviderRuntime<'_>,
        params: AuthenticateParams,
    ) -> Result<AuthTokenDetails, ProviderError> {
        let raw_service = params
            .custom_fields
            .get("service")
            .map(|s| s.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(DEFAULT_LEMMY_URL);
        let service = validate_instance_url("lemmy", raw_service)?;
        let identifier = params
            .custom_fields
            .get("identifier")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| ProviderError::Fatal {
                provider: "lemmy",
                message: "Lemmy username/email is required.".into(),
                raw_body: String::new(),
            })?;
        let password = params
            .custom_fields
            .get("password")
            .filter(|s| !s.is_empty())
            .ok_or_else(|| ProviderError::Fatal {
                provider: "lemmy",
                message: "Lemmy password is required.".into(),
                raw_body: String::new(),
            })?;

        let resp =
            rt.http
                .send(
                    HttpRequest::new(HttpMethod::Post, format!("{service}/api/v3/user/login"))
                        .json(json!({
                            "username_or_email": identifier,
                            "password": password,
                        })),
                )
                .await
                .map_err(|e| ProviderError::Retryable {
                    provider: "lemmy",
                    message: e.to_string(),
                    raw_body: String::new(),
                })?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let val = resp.json().unwrap_or_default();
        let jwt = val
            .get("jwt")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ProviderError::Fatal {
                provider: "lemmy",
                message: "Lemmy login response missing jwt".into(),
                raw_body: String::new(),
            })?
            .to_string();

        Ok(AuthTokenDetails {
            account_id: identifier.to_string(),
            name: identifier.to_string(),
            username: identifier.to_string(),
            picture_url: None,
            access_token: jwt,
            refresh_token: None,
            expires_in_secs: None,
            granted_scopes: Vec::new(),
            instance_url: Some(service),
            metadata: json!({}),
        })
    }

    async fn post(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        post: &PostInput,
    ) -> Result<PublishOutcome, ProviderError> {
        let service = validate_instance_url(
            "lemmy",
            ctx.instance_url.as_deref().unwrap_or(DEFAULT_LEMMY_URL),
        )?;
        let community_id = post
            .settings
            .get("community_id")
            .and_then(|v| {
                v.as_i64()
                    .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
            })
            .ok_or_else(|| ProviderError::Fatal {
                provider: "lemmy",
                message: "Lemmy requires a numeric community_id in settings.".into(),
                raw_body: String::new(),
            })?;
        let title = post
            .title
            .as_deref()
            .or_else(|| post.settings.get("title").and_then(|v| v.as_str()))
            .unwrap_or("New Post");

        let mut body = json!({
            "community_id": community_id,
            "name": title,
            "body": post.message,
            "nsfw": post.settings.get("nsfw").and_then(|v| v.as_bool()).unwrap_or(false),
        });
        if let Some(link) = post
            .settings
            .get("url")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            body["url"] = json!(link);
        }
        if let Some(img) = post.media.first() {
            let public_url = rt.media.public_https_url(img)?;
            if body.get("url").is_none() {
                body["url"] = json!(public_url);
            } else {
                body["custom_thumbnail"] = json!(public_url);
            }
        }

        let resp = rt
            .http
            .send(
                HttpRequest::new(HttpMethod::Post, format!("{service}/api/v3/post"))
                    .bearer(&ctx.access_token)
                    .json(body),
            )
            .await
            .map_err(|e| ProviderError::Retryable {
                provider: "lemmy",
                message: e.to_string(),
                raw_body: String::new(),
            })?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let val = resp.json().unwrap_or_default();
        let pid = val
            .pointer("/post_view/post/id")
            .and_then(|v| v.as_i64())
            .map(|n| n.to_string())
            .ok_or_else(|| ProviderError::Fatal {
                provider: "lemmy",
                message: "Lemmy /api/v3/post response missing post_view.post.id".into(),
                raw_body: resp.text(),
            })?;
        Ok(PublishOutcome::Completed {
            release_url: format!("{service}/post/{pid}"),
            post_id: pid,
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
        let service = validate_instance_url(
            "lemmy",
            ctx.instance_url.as_deref().unwrap_or(DEFAULT_LEMMY_URL),
        )?;
        let post_id = parent_post_id
            .parse::<i64>()
            .map_err(|_| ProviderError::Fatal {
                provider: "lemmy",
                message: format!("Invalid Lemmy numeric post_id: {parent_post_id}"),
                raw_body: String::new(),
            })?;
        let mut body = json!({
            "post_id": post_id,
            "content": comment.message,
        });
        if let Some(cid) = last_comment_id.and_then(|s| s.parse::<i64>().ok()) {
            body["parent_id"] = json!(cid);
        }
        let resp = rt
            .http
            .send(
                HttpRequest::new(HttpMethod::Post, format!("{service}/api/v3/comment"))
                    .bearer(&ctx.access_token)
                    .json(body),
            )
            .await
            .map_err(|e| ProviderError::Retryable {
                provider: "lemmy",
                message: e.to_string(),
                raw_body: String::new(),
            })?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let val = resp.json().unwrap_or_default();
        let cid = val
            .pointer("/comment_view/comment/id")
            .and_then(|v| v.as_i64())
            .map(|n| n.to_string())
            .unwrap_or_else(|| parent_post_id.to_string());
        Ok(PublishOutcome::Completed {
            post_id: cid,
            release_url: format!("{service}/post/{parent_post_id}"),
        })
    }

    async fn post_analytics(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        post_id: &str,
    ) -> Result<Vec<AnalyticsSeries>, ProviderError> {
        let service = validate_instance_url(
            "lemmy",
            ctx.instance_url.as_deref().unwrap_or(DEFAULT_LEMMY_URL),
        )?;
        let resp = rt
            .http
            .send(
                HttpRequest::new(
                    HttpMethod::Get,
                    format!("{service}/api/v3/post?id={}", urlencoding::encode(post_id)),
                )
                .bearer(&ctx.access_token),
            )
            .await
            .map_err(|e| ProviderError::Retryable {
                provider: "lemmy",
                message: e.to_string(),
                raw_body: String::new(),
            })?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let val = resp.json().unwrap_or_default();
        let counts = val
            .pointer("/post_view/counts")
            .cloned()
            .unwrap_or_default();
        let today = chrono::DateTime::from_timestamp(rt.now_unix, 0)
            .map(|dt| dt.format("%Y-%m-%d").to_string())
            .unwrap_or_else(|| "1970-01-01".to_string());
        let metrics = [
            ("score", "Score"),
            ("upvotes", "Upvotes"),
            ("downvotes", "Downvotes"),
            ("comments", "Comments"),
        ];
        Ok(metrics
            .iter()
            .map(|(k, label)| {
                let v = counts.get(*k).and_then(|x| x.as_f64()).unwrap_or(0.0);
                AnalyticsSeries {
                    label: (*label).to_string(),
                    metric_key: (*k).to_string(),
                    total: v,
                    points: vec![AnalyticsPoint {
                        date: today.clone(),
                        value: v,
                    }],
                }
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::{AppError, HttpClient, HttpResponse};
    use crate::providers::{ClientConfig, MediaItem, MediaSource};
    use std::collections::HashMap;

    struct DummyHttp;

    #[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
    #[cfg_attr(not(target_arch = "wasm32"), async_trait)]
    impl HttpClient for DummyHttp {
        async fn send(&self, _req: HttpRequest) -> Result<HttpResponse, AppError> {
            Ok(HttpResponse {
                status: 200,
                headers: HashMap::new(),
                body: b"{}".to_vec(),
            })
        }
    }

    struct DummyMedia;

    #[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
    #[cfg_attr(not(target_arch = "wasm32"), async_trait)]
    impl MediaSource for DummyMedia {
        async fn size_bytes(&self, _i: &MediaItem) -> Result<u64, ProviderError> {
            Ok(0)
        }
        async fn read_range(
            &self,
            _i: &MediaItem,
            _s: u64,
            _e: u64,
        ) -> Result<Vec<u8>, ProviderError> {
            Ok(vec![])
        }
        async fn read_all_capped(&self, _i: &MediaItem, _m: u64) -> Result<Vec<u8>, ProviderError> {
            Ok(vec![])
        }
        fn public_https_url(&self, i: &MediaItem) -> Result<String, ProviderError> {
            Ok(i.url.clone())
        }
    }

    #[test]
    fn slack_splits_long_text_into_3000_char_blocks_and_catches_ok_false() {
        let blocks = split_slack_section_blocks(&"x".repeat(6500), 3000);
        assert_eq!(blocks.len(), 3);
        assert_eq!(blocks[0]["text"]["text"].as_str().unwrap().len(), 3000);
        assert_eq!(blocks[1]["text"]["text"].as_str().unwrap().len(), 3000);
        assert_eq!(blocks[2]["text"]["text"].as_str().unwrap().len(), 500);

        let err = check_slack_ok(
            &SlackProvider,
            200,
            r#"{"ok":false,"error":"channel_not_found"}"#,
            None,
        )
        .unwrap_err();
        assert!(matches!(err, ProviderError::Fatal { .. }));
    }

    #[tokio::test]
    async fn dribbble_honestly_does_not_support_token_refresh() {
        let provider = DribbbleProvider;
        assert!(!provider.capabilities().supports_token_refresh);

        let http = DummyHttp;
        let media = DummyMedia;
        let cfg = ClientConfig::default();
        let rt = ProviderRuntime {
            http: &http,
            media: &media,
            config: &cfg,
            now_unix: 1_700_000_000,
        };
        let err = provider.refresh_token(&rt, "fake", None).await.unwrap_err();
        assert!(matches!(err, ProviderError::Fatal { .. }));
    }
}
