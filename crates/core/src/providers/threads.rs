//! Meta Threads API v1.0 provider (`threads`).
//!
//! Supports Meta Threads OAuth2 + 60-day long-lived token exchange & proactive refresh,
//! container create -> poll (`check_post_status`) -> publish (`finalize_post`),
//! mixed carousels (2-20), reply threads, insights, and pre-flight >3 URL validation.

use crate::ports::{HttpMethod, HttpRequest};
use crate::providers::{
    random_urlsafe, validate_against_capabilities, AnalyticsPoint, AnalyticsSeries, AuthKind,
    AuthTokenDetails, AuthUrlResponse, AuthenticateParams, Capabilities, EditorKind,
    IntegrationContext, MediaUploadMode, PostInput, ProviderError, ProviderRuntime, PublishOutcome,
    SocialProvider, ValidationIssue,
};
use async_trait::async_trait;
use serde_json::{json, Value};

const GRAPH_BASE: &str = "https://graph.threads.net";
const API_VERSION: &str = "v1.0";
const AUTH_URL: &str = "https://www.threads.net/oauth/authorize";
const PROVIDER_ID: &str = "threads";

const SCOPES: &[&str] = &[
    "threads_basic",
    "threads_content_publish",
    "threads_manage_replies",
    "threads_manage_insights",
];

pub struct ThreadsProvider;

fn map_net_err(err: crate::ports::AppError) -> ProviderError {
    ProviderError::Retryable {
        provider: PROVIDER_ID,
        message: err.to_string(),
        raw_body: String::new(),
    }
}

fn count_urls_in_text(text: &str) -> usize {
    text.split_whitespace()
        .filter(|tok| {
            let t = tok.trim_matches(|c: char| "()[]<>\"'.,;:!?".contains(c));
            t.starts_with("http://") || t.starts_with("https://")
        })
        .count()
}

fn encode_query(pairs: &[(String, String)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", urlencoding::encode(k), urlencoding::encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

async fn create_thread_container(
    provider: &ThreadsProvider,
    rt: &ProviderRuntime<'_>,
    ctx: &IntegrationContext,
    params: &[(String, String)],
) -> Result<String, ProviderError> {
    let mut all = params.to_vec();
    all.push(("access_token".into(), ctx.access_token.clone()));
    let url = format!(
        "{GRAPH_BASE}/{API_VERSION}/{}/threads?{}",
        ctx.account_id,
        encode_query(&all)
    );
    let resp = rt
        .http
        .send(HttpRequest::new(HttpMethod::Post, url))
        .await
        .map_err(map_net_err)?;
    if resp.status >= 400 {
        return Err(provider.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
    }
    let val = resp.json().map_err(|e| ProviderError::Fatal {
        provider: PROVIDER_ID,
        message: format!("Invalid Threads container JSON: {e}"),
        raw_body: resp.text(),
    })?;
    val.get("id")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| ProviderError::Fatal {
            provider: PROVIDER_ID,
            message: "Threads container response missing id".into(),
            raw_body: resp.text(),
        })
}

async fn poll_thread_container(
    provider: &ThreadsProvider,
    rt: &ProviderRuntime<'_>,
    ctx: &IntegrationContext,
    container_id: &str,
) -> Result<(String, String), ProviderError> {
    let url = format!(
        "{GRAPH_BASE}/{API_VERSION}/{container_id}?fields=status,error_message&access_token={}",
        urlencoding::encode(&ctx.access_token)
    );
    let resp = rt
        .http
        .send(HttpRequest::new(HttpMethod::Get, url))
        .await
        .map_err(map_net_err)?;
    if resp.status >= 400 {
        return Err(provider.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
    }
    let val = resp.json().unwrap_or_default();
    let status = val
        .get("status")
        .and_then(|v| v.as_str())
        .unwrap_or("IN_PROGRESS")
        .to_string();
    let err_msg = val
        .get("error_message")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    Ok((status, err_msg))
}

async fn fetch_thread_permalink(
    rt: &ProviderRuntime<'_>,
    ctx: &IntegrationContext,
    thread_id: &str,
) -> String {
    let url = format!(
        "{GRAPH_BASE}/{API_VERSION}/{thread_id}?fields=id,permalink&access_token={}",
        urlencoding::encode(&ctx.access_token)
    );
    if let Ok(resp) = rt.http.send(HttpRequest::new(HttpMethod::Get, url)).await {
        if resp.status < 400 {
            if let Ok(val) = resp.json() {
                if let Some(link) = val.get("permalink").and_then(|v| v.as_str()) {
                    return link.to_string();
                }
            }
        }
    }
    let handle = ctx.profile_handle.trim_start_matches('@');
    if handle.is_empty() {
        format!("https://www.threads.net/t/{thread_id}")
    } else {
        format!("https://www.threads.net/@{handle}/post/{thread_id}")
    }
}

async fn publish_thread_container(
    provider: &ThreadsProvider,
    rt: &ProviderRuntime<'_>,
    ctx: &IntegrationContext,
    container_id: &str,
) -> Result<PublishOutcome, ProviderError> {
    let url = format!(
        "{GRAPH_BASE}/{API_VERSION}/{}/threads_publish?creation_id={}&access_token={}",
        ctx.account_id,
        urlencoding::encode(container_id),
        urlencoding::encode(&ctx.access_token)
    );
    let resp = rt
        .http
        .send(HttpRequest::new(HttpMethod::Post, url))
        .await
        .map_err(map_net_err)?;
    if resp.status >= 400 {
        return Err(provider.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
    }
    let val = resp.json().map_err(|e| ProviderError::Fatal {
        provider: PROVIDER_ID,
        message: format!("Invalid Threads publish JSON: {e}"),
        raw_body: resp.text(),
    })?;
    let tid = val
        .get("id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ProviderError::Fatal {
            provider: PROVIDER_ID,
            message: "Threads publish response missing id".into(),
            raw_body: resp.text(),
        })?
        .to_string();
    let release_url = fetch_thread_permalink(rt, ctx, &tid).await;
    Ok(PublishOutcome::Completed {
        post_id: tid,
        release_url,
    })
}

async fn initiate_thread_post(
    provider: &ThreadsProvider,
    rt: &ProviderRuntime<'_>,
    ctx: &IntegrationContext,
    post: &PostInput,
    reply_to_id: Option<&str>,
) -> Result<PublishOutcome, ProviderError> {
    let is_ai = post
        .settings
        .get("is_made_with_ai")
        .or_else(|| post.settings.get("is_ai_generated"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let quote_id = post
        .settings
        .get("quote_post_id")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty());

    // Carousel (2-20 mixed items)
    if post.media.len() >= 2 {
        let mut child_ids = Vec::with_capacity(post.media.len());
        for item in &post.media {
            let public_url = rt.media.public_https_url(item)?;
            let mut params = vec![("is_carousel_item".into(), "true".into())];
            if item.is_video() {
                params.push(("media_type".into(), "VIDEO".into()));
                params.push(("video_url".into(), public_url));
            } else {
                params.push(("media_type".into(), "IMAGE".into()));
                params.push(("image_url".into(), public_url));
                if let Some(alt) = &item.alt_text {
                    if !alt.is_empty() {
                        params.push(("alt_text".into(), alt.clone()));
                    }
                }
            }
            // Do NOT send is_made_with_ai on carousel children
            let cid = create_thread_container(provider, rt, ctx, &params).await?;
            child_ids.push(cid);
        }

        return Ok(PublishOutcome::Pending {
            pending_data: json!({
                "stage": "carousel_children",
                "child_ids": child_ids,
                "text": post.message,
                "reply_to_id": reply_to_id,
                "quote_post_id": quote_id,
                "is_made_with_ai": is_ai,
            }),
            poll_after_secs: 4,
        });
    }

    // Single media or text-only
    let mut params = Vec::new();
    if !post.message.is_empty() {
        params.push(("text".into(), post.message.clone()));
    }
    if let Some(reply) = reply_to_id {
        params.push(("reply_to_id".into(), reply.to_string()));
    }
    if let Some(q) = quote_id {
        params.push(("quote_post_id".into(), q.to_string()));
    }
    if is_ai {
        params.push(("is_made_with_ai".into(), "true".into()));
    }

    if let Some(item) = post.media.first() {
        let public_url = rt.media.public_https_url(item)?;
        if item.is_video() {
            params.push(("media_type".into(), "VIDEO".into()));
            params.push(("video_url".into(), public_url));
        } else {
            params.push(("media_type".into(), "IMAGE".into()));
            params.push(("image_url".into(), public_url));
        }
        if let Some(alt) = &item.alt_text {
            if !alt.is_empty() {
                params.push(("alt_text".into(), alt.clone()));
            }
        }
    } else {
        params.push(("media_type".into(), "TEXT".into()));
        if let Some(link) = post
            .settings
            .get("link_attachment")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            params.push(("link_attachment".into(), link.to_string()));
        }
    }

    let container_id = create_thread_container(provider, rt, ctx, &params).await?;
    Ok(PublishOutcome::Pending {
        pending_data: json!({
            "stage": "publish_single",
            "container_id": container_id,
        }),
        poll_after_secs: 3,
    })
}

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl SocialProvider for ThreadsProvider {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            identifier: PROVIDER_ID,
            display_name: "Threads",
            tier: "P0",
            category: "social",
            color: "#101010",
            auth_kind: AuthKind::OAuth2,
            editor: EditorKind::Plain,
            media_upload_mode: MediaUploadMode::UrlPull,
            env_client_id_var: Some("THREADS_APP_ID"),
            env_client_secret_var: Some("THREADS_APP_SECRET"),
            required_scopes: SCOPES,
            custom_fields: &[],
            requires_two_step_target: false,
            supports_multi_target_add: false,
            supports_token_refresh: true,
            requires_proactive_cron_refresh: true,
            supports_idempotency_key: false,
            supports_text_only: true,
            supports_images: true,
            max_images: 20,
            supports_video: true,
            max_videos: 20,
            supports_mixed_media: true,
            supports_carousel: true,
            supports_stories: false,
            supports_threads_or_comments: true,
            supports_media_in_comments: true,
            supports_alt_text: true,
            supports_ai_disclosure: true,
            max_chars_text: 500,
            max_chars_with_media: 500,
            count_chars_as_graphemes: false,
            supports_account_analytics: true,
            account_analytics_days: &[7, 30],
            supports_post_analytics: true,
            deprecated: false,
            caveats: &[
                "Posts are limited to 500 characters and at most 3 links per post.",
                "Long-lived tokens expire after 60 days and must be refreshed proactively before expiry.",
                "Does not support Stories.",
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
                message: "Threads post must contain text or media.".into(),
            });
        }
        if post.media.len() > 20 {
            issues.push(ValidationIssue {
                field: "media".into(),
                message: "Threads allows at most 20 media items per carousel.".into(),
            });
        }
        // Pre-flight >3 URL guard
        let url_count = count_urls_in_text(&post.message);
        if url_count > 3 {
            issues.push(ValidationIssue {
                field: "content".into(),
                message: format!(
                    "Threads rejects posts with more than 3 URLs (found {url_count} URLs)."
                ),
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
        let err = parsed.as_ref().and_then(|v| v.get("error"));
        let code = err.and_then(|e| e.get("code")).and_then(|v| v.as_i64());
        let subcode = err
            .and_then(|e| e.get("error_subcode"))
            .and_then(|v| v.as_i64());
        let message = err
            .and_then(|e| e.get("message"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("Threads API error (HTTP {status})"));

        if status == 401
            || matches!(code, Some(190))
            || body.contains("Error validating access token")
        {
            return ProviderError::RefreshNeeded {
                provider: PROVIDER_ID,
                message,
                raw_body: body.to_string(),
            };
        }
        if status == 429 || body.contains("publishing limit") {
            return ProviderError::RateLimited {
                provider: PROVIDER_ID,
                message,
                retry_after_secs: retry_after_header.or(Some(300)),
                raw_body: body.to_string(),
            };
        }
        if status >= 500 || matches!(subcode, Some(4279009)) {
            return ProviderError::Retryable {
                provider: PROVIDER_ID,
                message,
                raw_body: body.to_string(),
            };
        }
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
        let scope = SCOPES.join(",");
        let url = format!(
            "{AUTH_URL}?client_id={}&redirect_uri={}&state={}&scope={}&response_type=code",
            urlencoding::encode(&rt.config.client_id),
            urlencoding::encode(&rt.config.redirect_uri),
            urlencoding::encode(&state),
            urlencoding::encode(&scope),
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
                provider: PROVIDER_ID,
                message: "Missing THREADS_APP_SECRET configuration".into(),
                raw_body: String::new(),
            })?;

        // 1. Short-lived token
        let resp = rt
            .http
            .send(
                HttpRequest::new(HttpMethod::Post, format!("{GRAPH_BASE}/oauth/access_token"))
                    .form(vec![
                        ("client_id".into(), rt.config.client_id.clone()),
                        ("client_secret".into(), secret.to_string()),
                        ("grant_type".into(), "authorization_code".into()),
                        ("redirect_uri".into(), rt.config.redirect_uri.clone()),
                        ("code".into(), params.code),
                    ]),
            )
            .await
            .map_err(map_net_err)?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let short_val = resp.json().unwrap_or_default();
        let short_token = short_val
            .get("access_token")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: "Threads token response missing access_token".into(),
                raw_body: resp.text(),
            })?;

        // 2. Exchange for 60-day long-lived token
        let ll_url = format!(
            "{GRAPH_BASE}/access_token?grant_type=th_exchange_token&client_secret={}&access_token={}",
            urlencoding::encode(secret),
            urlencoding::encode(short_token),
        );
        let ll_resp = rt
            .http
            .send(HttpRequest::new(HttpMethod::Get, ll_url))
            .await
            .map_err(map_net_err)?;
        let ll_val = ll_resp.json().unwrap_or_default();
        let access_token = ll_val
            .get("access_token")
            .and_then(|v| v.as_str())
            .unwrap_or(short_token)
            .to_string();
        let expires_in = ll_val
            .get("expires_in")
            .and_then(|v| v.as_i64())
            .or(Some(5_184_000));

        // 3. Profile
        let me_url = format!(
            "{GRAPH_BASE}/{API_VERSION}/me?fields=id,username,threads_profile_picture_url&access_token={}",
            urlencoding::encode(&access_token)
        );
        let me_resp = rt
            .http
            .send(HttpRequest::new(HttpMethod::Get, me_url))
            .await
            .map_err(map_net_err)?;
        if me_resp.status >= 400 {
            return Err(self.classify_error(
                me_resp.status,
                &me_resp.text(),
                me_resp.retry_after_secs(),
            ));
        }
        let me = me_resp.json().unwrap_or_default();
        let account_id = me
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let username = me
            .get("username")
            .and_then(|v| v.as_str())
            .unwrap_or(&account_id)
            .to_string();
        let picture_url = me
            .get("threads_profile_picture_url")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        Ok(AuthTokenDetails {
            account_id,
            name: username.clone(),
            username,
            picture_url,
            refresh_token: Some(access_token.clone()),
            access_token,
            expires_in_secs: expires_in,
            granted_scopes: SCOPES.iter().map(|s| s.to_string()).collect(),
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
        let token = ctx
            .map(|c| c.access_token.as_str())
            .unwrap_or(refresh_token);
        let url = format!(
            "{GRAPH_BASE}/refresh_access_token?grant_type=th_refresh_token&access_token={}",
            urlencoding::encode(token)
        );
        let resp = rt
            .http
            .send(HttpRequest::new(HttpMethod::Get, url))
            .await
            .map_err(map_net_err)?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let val = resp.json().unwrap_or_default();
        let new_token = val
            .get("access_token")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: "Threads refresh response missing access_token".into(),
                raw_body: resp.text(),
            })?
            .to_string();
        Ok(AuthTokenDetails {
            account_id: ctx.map(|c| c.account_id.clone()).unwrap_or_default(),
            name: ctx.map(|c| c.profile_handle.clone()).unwrap_or_default(),
            username: ctx.map(|c| c.profile_handle.clone()).unwrap_or_default(),
            picture_url: None,
            refresh_token: Some(new_token.clone()),
            access_token: new_token,
            expires_in_secs: val
                .get("expires_in")
                .and_then(|v| v.as_i64())
                .or(Some(5_184_000)),
            granted_scopes: SCOPES.iter().map(|s| s.to_string()).collect(),
            instance_url: None,
            metadata: json!({}),
        })
    }

    async fn post(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        post: &PostInput,
    ) -> Result<PublishOutcome, ProviderError> {
        initiate_thread_post(self, rt, ctx, post, None).await
    }

    async fn check_post_status(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        pending_data: &Value,
    ) -> Result<PublishOutcome, ProviderError> {
        let stage = pending_data
            .get("stage")
            .and_then(|v| v.as_str())
            .unwrap_or("publish_single");

        if stage == "carousel_children" {
            let child_ids: Vec<String> = pending_data
                .get("child_ids")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            let mut all_finished = true;
            for cid in &child_ids {
                let (status, err) = poll_thread_container(self, rt, ctx, cid).await?;
                match status.as_str() {
                    "FINISHED" | "PUBLISHED" => {}
                    "ERROR" | "EXPIRED" => {
                        return Err(ProviderError::Fatal {
                            provider: PROVIDER_ID,
                            message: format!("Threads carousel child {cid} failed: {status} {err}"),
                            raw_body: err,
                        });
                    }
                    _ => all_finished = false,
                }
            }
            if all_finished {
                let mut next = pending_data.clone();
                next["stage"] = json!("create_carousel_parent");
                return Ok(PublishOutcome::Ready { pending_data: next });
            }
            return Ok(PublishOutcome::Pending {
                pending_data: pending_data.clone(),
                poll_after_secs: 4,
            });
        }

        let container_id = pending_data
            .get("container_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: "Missing container_id in Threads pending_data".into(),
                raw_body: pending_data.to_string(),
            })?;
        let (status, err) = poll_thread_container(self, rt, ctx, container_id).await?;
        match status.as_str() {
            "PUBLISHED" => Ok(PublishOutcome::Ready {
                pending_data: json!({
                    "stage": "already_published",
                    "container_id": container_id,
                }),
            }),
            "FINISHED" => Ok(PublishOutcome::Ready {
                pending_data: json!({
                    "stage": "publish",
                    "container_id": container_id,
                }),
            }),
            "ERROR" | "EXPIRED" => Err(ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: format!("Threads container {container_id} failed: {status} {err}"),
                raw_body: err,
            }),
            _ => Ok(PublishOutcome::Pending {
                pending_data: pending_data.clone(),
                poll_after_secs: 4,
            }),
        }
    }

    async fn finalize_post(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        pending_data: &Value,
    ) -> Result<PublishOutcome, ProviderError> {
        let stage = pending_data
            .get("stage")
            .and_then(|v| v.as_str())
            .unwrap_or("publish");

        if stage == "create_carousel_parent" {
            let child_ids: Vec<String> = pending_data
                .get("child_ids")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            let mut params = vec![
                ("media_type".into(), "CAROUSEL".into()),
                ("children".into(), child_ids.join(",")),
            ];
            if let Some(t) = pending_data.get("text").and_then(|v| v.as_str()) {
                if !t.is_empty() {
                    params.push(("text".into(), t.to_string()));
                }
            }
            if let Some(r) = pending_data.get("reply_to_id").and_then(|v| v.as_str()) {
                if !r.is_empty() {
                    params.push(("reply_to_id".into(), r.to_string()));
                }
            }
            if let Some(q) = pending_data.get("quote_post_id").and_then(|v| v.as_str()) {
                if !q.is_empty() {
                    params.push(("quote_post_id".into(), q.to_string()));
                }
            }
            if pending_data
                .get("is_made_with_ai")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
            {
                params.push(("is_made_with_ai".into(), "true".into()));
            }
            let parent_id = create_thread_container(self, rt, ctx, &params).await?;
            return Ok(PublishOutcome::Pending {
                pending_data: json!({
                    "stage": "publish_carousel",
                    "container_id": parent_id,
                }),
                poll_after_secs: 3,
            });
        }

        let container_id = pending_data
            .get("container_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: "Missing container_id in Threads finalize_post".into(),
                raw_body: pending_data.to_string(),
            })?;

        if stage == "already_published" {
            let release_url = fetch_thread_permalink(rt, ctx, container_id).await;
            return Ok(PublishOutcome::Completed {
                post_id: container_id.to_string(),
                release_url,
            });
        }

        publish_thread_container(self, rt, ctx, container_id).await
    }

    async fn comment(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        parent_post_id: &str,
        last_comment_id: Option<&str>,
        comment: &PostInput,
    ) -> Result<PublishOutcome, ProviderError> {
        let reply_to = last_comment_id.unwrap_or(parent_post_id);
        initiate_thread_post(self, rt, ctx, comment, Some(reply_to)).await
    }

    async fn analytics(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        days: u16,
    ) -> Result<Vec<AnalyticsSeries>, ProviderError> {
        let clamped = days.clamp(1, 30) as i64;
        let until = rt.now_unix;
        let since = until - clamped * 86_400;
        let today = chrono::DateTime::from_timestamp(until, 0)
            .map(|dt| dt.format("%Y-%m-%d").to_string())
            .unwrap_or_else(|| "1970-01-01".to_string());
        let url = format!(
            "{GRAPH_BASE}/{API_VERSION}/{}/threads_insights?metric=views,likes,replies,reposts,quotes&period=day&since={since}&until={until}&access_token={}",
            ctx.account_id,
            urlencoding::encode(&ctx.access_token)
        );
        let resp = rt
            .http
            .send(HttpRequest::new(HttpMethod::Get, url))
            .await
            .map_err(map_net_err)?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let val = resp.json().unwrap_or_default();
        let mut out = Vec::new();
        if let Some(items) = val.get("data").and_then(|v| v.as_array()) {
            for item in items {
                let key = item
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("metric");
                if let Some(vals) = item.get("values").and_then(|v| v.as_array()) {
                    let mut pts = Vec::new();
                    let mut total = 0.0;
                    for pt in vals {
                        let date = pt
                            .get("end_time")
                            .and_then(|v| v.as_str())
                            .map(|s| s.chars().take(10).collect::<String>())
                            .unwrap_or_else(|| today.clone());
                        let v = pt.get("value").and_then(|x| x.as_f64()).unwrap_or(0.0);
                        total += v;
                        pts.push(AnalyticsPoint { date, value: v });
                    }
                    out.push(AnalyticsSeries {
                        label: key.to_string(),
                        metric_key: key.to_string(),
                        total,
                        points: pts,
                    });
                } else {
                    let total = item
                        .pointer("/total_value/value")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(0.0);
                    out.push(AnalyticsSeries {
                        label: key.to_string(),
                        metric_key: key.to_string(),
                        total,
                        points: vec![AnalyticsPoint {
                            date: today.clone(),
                            value: total,
                        }],
                    });
                }
            }
        }
        Ok(out)
    }

    async fn post_analytics(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        post_id: &str,
    ) -> Result<Vec<AnalyticsSeries>, ProviderError> {
        let url = format!(
            "{GRAPH_BASE}/{API_VERSION}/{post_id}/insights?metric=views,likes,replies,reposts,quotes&access_token={}",
            urlencoding::encode(&ctx.access_token)
        );
        let resp = rt
            .http
            .send(HttpRequest::new(HttpMethod::Get, url))
            .await
            .map_err(map_net_err)?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let today = chrono::DateTime::from_timestamp(rt.now_unix, 0)
            .map(|dt| dt.format("%Y-%m-%d").to_string())
            .unwrap_or_else(|| "1970-01-01".to_string());
        let mut out = Vec::new();
        if let Ok(val) = resp.json() {
            if let Some(items) = val.get("data").and_then(|v| v.as_array()) {
                for item in items {
                    let key = item
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("metric");
                    let total = item
                        .pointer("/values/0/value")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(0.0);
                    out.push(AnalyticsSeries {
                        label: key.to_string(),
                        metric_key: key.to_string(),
                        total,
                        points: vec![AnalyticsPoint {
                            date: today.clone(),
                            value: total,
                        }],
                    });
                }
            }
        }
        Ok(out)
    }
}
