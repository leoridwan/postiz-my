//! X / Twitter provider — X API v2 (`https://api.x.com/2`).
//!
//! Uses OAuth 2.0 PKCE (S256) with rotating refresh tokens, v2 chunked media upload
//! (`/2/media/upload/initialize|append|finalize` reading byte ranges via `rt.media.read_range`),
//! `/2/tweets` with threads/replies, polls, and timeline/tweet public metrics analytics.

use crate::ports::{HttpMethod, HttpRequest, MultipartPart};
use crate::providers::{
    pkce_s256_challenge, random_urlsafe, validate_against_capabilities, AnalyticsPoint,
    AnalyticsSeries, AuthKind, AuthTokenDetails, AuthUrlResponse, AuthenticateParams, Capabilities,
    EditorKind, IntegrationContext, MediaItem, MediaUploadMode, PostInput, ProviderError,
    ProviderRuntime, PublishOutcome, SocialProvider, ValidationIssue,
};
use async_trait::async_trait;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::{json, Value};
use std::collections::BTreeMap;

const API_BASE: &str = "https://api.x.com/2";
const AUTH_URL: &str = "https://x.com/i/oauth2/authorize";
const PROVIDER_ID: &str = "x";
const CHUNK_SIZE_BYTES: u64 = 1_048_576; // 1 MiB per APPEND segment

const SCOPES: &[&str] = &[
    "tweet.read",
    "tweet.write",
    "users.read",
    "media.write",
    "like.read",
    "offline.access",
];

pub struct XProvider;

fn map_net_err(err: crate::ports::AppError) -> ProviderError {
    ProviderError::Retryable {
        provider: PROVIDER_ID,
        message: err.to_string(),
        raw_body: String::new(),
    }
}

fn media_category_for(item: &MediaItem) -> &'static str {
    if item.is_video() {
        "tweet_video"
    } else if item.mime_type.eq_ignore_ascii_case("image/gif") {
        "tweet_gif"
    } else {
        "tweet_image"
    }
}

fn basic_auth_header(client_id: &str, client_secret: &str) -> String {
    let encoded = STANDARD.encode(format!("{client_id}:{client_secret}"));
    format!("Basic {encoded}")
}

/// Uploads a single media item via X API v2 chunked upload (`initialize` -> `append` -> `finalize`).
/// Returns `(media_id, needs_async_processing, check_after_secs)`.
async fn upload_media_v2_chunked(
    provider: &XProvider,
    rt: &ProviderRuntime<'_>,
    ctx: &IntegrationContext,
    item: &MediaItem,
) -> Result<(String, bool, u64), ProviderError> {
    let total_bytes = rt.media.size_bytes(item).await?;
    if total_bytes == 0 {
        return Err(ProviderError::Fatal {
            provider: PROVIDER_ID,
            message: "Cannot upload empty media file to X.".into(),
            raw_body: String::new(),
        });
    }

    // 1. Initialize
    let init_req = HttpRequest::new(
        HttpMethod::Post,
        format!("{API_BASE}/media/upload/initialize"),
    )
    .bearer(&ctx.access_token)
    .json(json!({
        "media_type": item.mime_type,
        "total_bytes": total_bytes,
        "media_category": media_category_for(item),
    }));
    let init_resp = rt.http.send(init_req).await.map_err(map_net_err)?;
    if init_resp.status >= 400 {
        return Err(provider.classify_error(
            init_resp.status,
            &init_resp.text(),
            init_resp.retry_after_secs(),
        ));
    }
    let init_json = init_resp.json().map_err(|e| ProviderError::Fatal {
        provider: PROVIDER_ID,
        message: format!("Invalid X media initialize JSON: {e}"),
        raw_body: init_resp.text(),
    })?;
    let media_id = init_json
        .pointer("/data/id")
        .or_else(|| init_json.get("media_id_string"))
        .and_then(|v| v.as_str())
        .ok_or_else(|| ProviderError::Fatal {
            provider: PROVIDER_ID,
            message: "X media initialize response missing data.id".into(),
            raw_body: init_resp.text(),
        })?
        .to_string();

    // 2. Append chunks via rt.media.read_range
    let mut offset: u64 = 0;
    let mut segment_index: u64 = 0;
    while offset < total_bytes {
        let end_inclusive = (offset + CHUNK_SIZE_BYTES - 1).min(total_bytes - 1);
        let chunk = rt.media.read_range(item, offset, end_inclusive).await?;
        let append_req = HttpRequest::new(
            HttpMethod::Post,
            format!("{API_BASE}/media/upload/{media_id}/append"),
        )
        .bearer(&ctx.access_token)
        .multipart(vec![
            MultipartPart {
                name: "segment_index".into(),
                filename: None,
                content_type: None,
                data: segment_index.to_string().into_bytes(),
            },
            MultipartPart {
                name: "media".into(),
                filename: Some("chunk.bin".into()),
                content_type: Some(item.mime_type.clone()),
                data: chunk,
            },
        ]);
        let append_resp = rt.http.send(append_req).await.map_err(map_net_err)?;
        if append_resp.status >= 400 {
            return Err(provider.classify_error(
                append_resp.status,
                &append_resp.text(),
                append_resp.retry_after_secs(),
            ));
        }
        offset = end_inclusive + 1;
        segment_index += 1;
    }

    // 3. Finalize
    let fin_req = HttpRequest::new(
        HttpMethod::Post,
        format!("{API_BASE}/media/upload/{media_id}/finalize"),
    )
    .bearer(&ctx.access_token);
    let fin_resp = rt.http.send(fin_req).await.map_err(map_net_err)?;
    if fin_resp.status >= 400 {
        return Err(provider.classify_error(
            fin_resp.status,
            &fin_resp.text(),
            fin_resp.retry_after_secs(),
        ));
    }
    let fin_json = fin_resp.json().unwrap_or_default();
    let proc_info = fin_json
        .pointer("/data/processing_info")
        .or_else(|| fin_json.get("processing_info"));

    if let Some(info) = proc_info {
        let state = info.get("state").and_then(|v| v.as_str()).unwrap_or("");
        if state == "failed" {
            return Err(ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: format!("X media processing failed for {media_id}"),
                raw_body: fin_resp.text(),
            });
        }
        if state == "pending" || state == "in_progress" {
            let secs = info
                .get("check_after_secs")
                .and_then(|v| v.as_u64())
                .unwrap_or(5);
            return Ok((media_id, true, secs));
        }
    }

    Ok((media_id, false, 0))
}

fn build_tweet_payload(post: &PostInput, media_ids: &[String], reply_to: Option<&str>) -> Value {
    let mut body = json!({ "text": post.message });

    if !media_ids.is_empty() {
        body["media"] = json!({ "media_ids": media_ids });
    }
    if let Some(parent) = reply_to {
        body["reply"] = json!({ "in_reply_to_tweet_id": parent });
    }
    if let Some(rs) = post.settings.get("reply_settings").and_then(|v| v.as_str()) {
        if !rs.is_empty() && rs != "everyone" {
            body["reply_settings"] = json!(rs);
        }
    }
    if let Some(cid) = post.settings.get("community_id").and_then(|v| v.as_str()) {
        if !cid.is_empty() {
            body["community_id"] = json!(cid);
        }
    }
    if let Some(share) = post
        .settings
        .get("share_with_followers")
        .and_then(|v| v.as_bool())
    {
        body["share_with_followers"] = json!(share);
    }
    if post
        .settings
        .get("made_with_ai")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        body["made_with_ai"] = json!(true);
    }
    if post
        .settings
        .get("paid_partnership")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        body["paid_partnership"] = json!(true);
    }
    // Polls (mutually exclusive with media)
    if media_ids.is_empty() {
        if let Some(poll) = post.settings.get("poll") {
            if let Some(options) = poll.get("options").and_then(|v| v.as_array()) {
                let opts: Vec<String> = options
                    .iter()
                    .filter_map(|v| v.as_str().map(|s| s.trim().to_string()))
                    .filter(|s| !s.is_empty())
                    .collect();
                if opts.len() >= 2 {
                    let duration = poll
                        .get("duration_minutes")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(1440)
                        .clamp(5, 10_080);
                    body["poll"] = json!({
                        "options": opts,
                        "duration_minutes": duration,
                    });
                }
            }
        }
    }

    body
}

async fn publish_tweet_payload(
    provider: &XProvider,
    rt: &ProviderRuntime<'_>,
    ctx: &IntegrationContext,
    payload: Value,
) -> Result<PublishOutcome, ProviderError> {
    let req = HttpRequest::new(HttpMethod::Post, format!("{API_BASE}/tweets"))
        .bearer(&ctx.access_token)
        .json(payload);
    let resp = rt.http.send(req).await.map_err(map_net_err)?;
    if resp.status >= 400 {
        return Err(provider.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
    }
    let val = resp.json().map_err(|e| ProviderError::Fatal {
        provider: PROVIDER_ID,
        message: format!("Invalid X /2/tweets JSON: {e}"),
        raw_body: resp.text(),
    })?;
    let tweet_id = val
        .pointer("/data/id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ProviderError::Fatal {
            provider: PROVIDER_ID,
            message: "X /2/tweets response missing data.id".into(),
            raw_body: resp.text(),
        })?
        .to_string();
    let handle = ctx.profile_handle.trim_start_matches('@');
    let release_url = if handle.is_empty() {
        format!("https://x.com/i/web/status/{tweet_id}")
    } else {
        format!("https://x.com/{handle}/status/{tweet_id}")
    };

    Ok(PublishOutcome::Completed {
        post_id: tweet_id,
        release_url,
    })
}

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl SocialProvider for XProvider {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            identifier: PROVIDER_ID,
            display_name: "X (Twitter)",
            tier: "P0",
            category: "social",
            color: "#000000",
            auth_kind: AuthKind::OAuth2Pkce,
            editor: EditorKind::Plain,
            media_upload_mode: MediaUploadMode::ChunkedResumable,
            env_client_id_var: Some("X_CLIENT_ID"),
            env_client_secret_var: Some("X_CLIENT_SECRET"),
            required_scopes: SCOPES,
            custom_fields: &[],
            requires_two_step_target: false,
            supports_multi_target_add: false,
            supports_token_refresh: true,
            requires_proactive_cron_refresh: false,
            supports_idempotency_key: false,
            supports_text_only: true,
            supports_images: true,
            max_images: 4,
            supports_video: true,
            max_videos: 1,
            supports_mixed_media: false,
            supports_carousel: false,
            supports_stories: false,
            supports_threads_or_comments: true,
            supports_media_in_comments: true,
            supports_alt_text: false,
            supports_ai_disclosure: true,
            max_chars_text: 280,
            max_chars_with_media: 280,
            count_chars_as_graphemes: false,
            supports_account_analytics: true,
            account_analytics_days: &[7, 30],
            supports_post_analytics: true,
            deprecated: false,
            caveats: &[
                "Standard accounts limited to 280 characters (X Premium allows up to 4,000-25,000).",
                "OAuth 2.0 refresh tokens rotate on every use (single-use); concurrent refreshes must be serialized.",
                "X API v2 read/analytics endpoints require a paid Basic/Pro tier.",
            ],
        }
    }

    fn validate_post(
        &self,
        post: &PostInput,
        comments: &[PostInput],
    ) -> Result<(), Vec<ValidationIssue>> {
        let is_premium = post
            .settings
            .get("is_premium")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let mut caps = self.capabilities();
        if is_premium {
            caps.max_chars_text = 25_000;
            caps.max_chars_with_media = 25_000;
        }
        let mut issues = validate_against_capabilities(&caps, post, comments);

        if post.message.trim().is_empty() && post.media.is_empty() {
            issues.push(ValidationIssue {
                field: "content".into(),
                message: "Tweet must contain text or media.".into(),
            });
        }
        if !post.media.is_empty() && post.settings.get("poll").is_some_and(|v| !v.is_null()) {
            issues.push(ValidationIssue {
                field: "settings.poll".into(),
                message: "X does not allow combining a poll with media attachments.".into(),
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
        let lower = body.to_ascii_lowercase();
        let message = serde_json::from_str::<Value>(body)
            .ok()
            .and_then(|v| {
                v.get("detail")
                    .or_else(|| v.get("title"))
                    .or_else(|| v.pointer("/errors/0/message"))
                    .and_then(|s| s.as_str())
                    .map(|s| s.to_string())
            })
            .unwrap_or_else(|| format!("X API error (HTTP {status})"));

        if status == 401
            || lower.contains("unauthorized")
            || lower.contains("unsupported authentication")
        {
            return ProviderError::RefreshNeeded {
                provider: PROVIDER_ID,
                message,
                raw_body: body.to_string(),
            };
        }

        if status == 429 || lower.contains("too many requests") || lower.contains("usage-capped") {
            return ProviderError::RateLimited {
                provider: PROVIDER_ID,
                message,
                retry_after_secs: retry_after_header.or(Some(900)),
                raw_body: body.to_string(),
            };
        }

        if status >= 500 || lower.contains("service unavailable") {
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
        let code_verifier = random_urlsafe(48);
        let challenge = pkce_s256_challenge(&code_verifier);
        let scope = SCOPES.join(" ");
        let url = format!(
            "{AUTH_URL}?response_type=code&client_id={}&redirect_uri={}&scope={}&state={}&code_challenge={}&code_challenge_method=S256",
            urlencoding::encode(&rt.config.client_id),
            urlencoding::encode(&rt.config.redirect_uri),
            urlencoding::encode(&scope),
            urlencoding::encode(&state),
            urlencoding::encode(&challenge),
        );
        Ok(AuthUrlResponse {
            url,
            state,
            code_verifier: Some(code_verifier),
        })
    }

    async fn authenticate(
        &self,
        rt: &ProviderRuntime<'_>,
        params: AuthenticateParams,
    ) -> Result<AuthTokenDetails, ProviderError> {
        let verifier = params.code_verifier.ok_or_else(|| ProviderError::Fatal {
            provider: PROVIDER_ID,
            message: "Missing PKCE code_verifier for X OAuth 2.0".into(),
            raw_body: String::new(),
        })?;
        let mut req =
            HttpRequest::new(HttpMethod::Post, format!("{API_BASE}/oauth2/token")).form(vec![
                ("grant_type".into(), "authorization_code".into()),
                ("code".into(), params.code),
                ("redirect_uri".into(), rt.config.redirect_uri.clone()),
                ("client_id".into(), rt.config.client_id.clone()),
                ("code_verifier".into(), verifier),
            ]);
        if let Some(secret) = rt.config.client_secret.as_deref() {
            if !secret.is_empty() {
                req = req.header(
                    "Authorization",
                    basic_auth_header(&rt.config.client_id, secret),
                );
            }
        }
        let resp = rt.http.send(req).await.map_err(map_net_err)?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let tok = resp.json().map_err(|e| ProviderError::Fatal {
            provider: PROVIDER_ID,
            message: format!("Invalid X token JSON: {e}"),
            raw_body: resp.text(),
        })?;
        let access_token = tok
            .get("access_token")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: "X token response missing access_token".into(),
                raw_body: resp.text(),
            })?
            .to_string();
        let refresh_token = tok
            .get("refresh_token")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let expires_in = tok
            .get("expires_in")
            .and_then(|v| v.as_i64())
            .or(Some(7200));
        let granted_scopes = tok
            .get("scope")
            .and_then(|v| v.as_str())
            .map(|s| s.split_whitespace().map(|x| x.to_string()).collect())
            .unwrap_or_else(|| SCOPES.iter().map(|s| s.to_string()).collect());

        // Fetch user profile
        let me_req = HttpRequest::new(
            HttpMethod::Get,
            format!("{API_BASE}/users/me?user.fields=username,verified,verified_type,profile_image_url,name"),
        )
        .bearer(&access_token);
        let me_resp = rt.http.send(me_req).await.map_err(map_net_err)?;
        if me_resp.status >= 400 {
            return Err(self.classify_error(
                me_resp.status,
                &me_resp.text(),
                me_resp.retry_after_secs(),
            ));
        }
        let me = me_resp.json().unwrap_or_default();
        let data = me.get("data").unwrap_or(&me);
        let account_id = data
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let username = data
            .get("username")
            .and_then(|v| v.as_str())
            .unwrap_or(&account_id)
            .to_string();
        let name = data
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or(&username)
            .to_string();
        let picture_url = data
            .get("profile_image_url")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let verified_type = data
            .get("verified_type")
            .and_then(|v| v.as_str())
            .unwrap_or("none");

        Ok(AuthTokenDetails {
            account_id,
            name,
            username,
            picture_url,
            access_token,
            refresh_token,
            expires_in_secs: expires_in,
            granted_scopes,
            instance_url: None,
            metadata: json!({
                "verified": data.get("verified").and_then(|v| v.as_bool()).unwrap_or(false),
                "verified_type": verified_type,
            }),
        })
    }

    async fn refresh_token(
        &self,
        rt: &ProviderRuntime<'_>,
        refresh_token: &str,
        ctx: Option<&IntegrationContext>,
    ) -> Result<AuthTokenDetails, ProviderError> {
        let mut req =
            HttpRequest::new(HttpMethod::Post, format!("{API_BASE}/oauth2/token")).form(vec![
                ("grant_type".into(), "refresh_token".into()),
                ("refresh_token".into(), refresh_token.to_string()),
                ("client_id".into(), rt.config.client_id.clone()),
            ]);
        if let Some(secret) = rt.config.client_secret.as_deref() {
            if !secret.is_empty() {
                req = req.header(
                    "Authorization",
                    basic_auth_header(&rt.config.client_id, secret),
                );
            }
        }
        let resp = rt.http.send(req).await.map_err(map_net_err)?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let tok = resp.json().map_err(|e| ProviderError::Fatal {
            provider: PROVIDER_ID,
            message: format!("Invalid X refresh JSON: {e}"),
            raw_body: resp.text(),
        })?;
        let access_token = tok
            .get("access_token")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: "X refresh response missing access_token".into(),
                raw_body: resp.text(),
            })?
            .to_string();
        let rotated_refresh = tok
            .get("refresh_token")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .or_else(|| Some(refresh_token.to_string()));
        let expires_in = tok
            .get("expires_in")
            .and_then(|v| v.as_i64())
            .or(Some(7200));

        Ok(AuthTokenDetails {
            account_id: ctx.map(|c| c.account_id.clone()).unwrap_or_default(),
            name: ctx.map(|c| c.profile_handle.clone()).unwrap_or_default(),
            username: ctx.map(|c| c.profile_handle.clone()).unwrap_or_default(),
            picture_url: None,
            access_token,
            refresh_token: rotated_refresh,
            expires_in_secs: expires_in,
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
        let mut media_ids = Vec::new();
        let mut processing_ids = Vec::new();
        let mut max_wait = 5u64;

        for item in &post.media {
            let (id, pending, wait) = upload_media_v2_chunked(self, rt, ctx, item).await?;
            if pending {
                processing_ids.push(id.clone());
                max_wait = max_wait.max(wait);
            }
            media_ids.push(id);
        }

        let payload = build_tweet_payload(post, &media_ids, None);

        if !processing_ids.is_empty() {
            return Ok(PublishOutcome::Pending {
                pending_data: json!({
                    "processing_media_ids": processing_ids,
                    "tweet_payload": payload,
                }),
                poll_after_secs: max_wait,
            });
        }

        publish_tweet_payload(self, rt, ctx, payload).await
    }

    async fn check_post_status(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        pending_data: &Value,
    ) -> Result<PublishOutcome, ProviderError> {
        let ids: Vec<String> = pending_data
            .get("processing_media_ids")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();

        let mut remaining = Vec::new();
        let mut next_wait = 5u64;

        for id in ids {
            let url = format!(
                "{API_BASE}/media/upload?command=STATUS&media_id={}",
                urlencoding::encode(&id)
            );
            let resp = rt
                .http
                .send(HttpRequest::new(HttpMethod::Get, url).bearer(&ctx.access_token))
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
            let info = val
                .pointer("/data/processing_info")
                .or_else(|| val.get("processing_info"));
            if let Some(pi) = info {
                let state = pi
                    .get("state")
                    .and_then(|v| v.as_str())
                    .unwrap_or("succeeded");
                match state {
                    "succeeded" => {}
                    "failed" => {
                        return Err(ProviderError::Fatal {
                            provider: PROVIDER_ID,
                            message: format!("X media {id} transcoding failed"),
                            raw_body: resp.text(),
                        });
                    }
                    _ => {
                        next_wait = next_wait.max(
                            pi.get("check_after_secs")
                                .and_then(|v| v.as_u64())
                                .unwrap_or(5),
                        );
                        remaining.push(id);
                    }
                }
            }
        }

        if remaining.is_empty() {
            Ok(PublishOutcome::Ready {
                pending_data: pending_data.clone(),
            })
        } else {
            let mut next = pending_data.clone();
            next["processing_media_ids"] = json!(remaining);
            Ok(PublishOutcome::Pending {
                pending_data: next,
                poll_after_secs: next_wait,
            })
        }
    }

    async fn finalize_post(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        pending_data: &Value,
    ) -> Result<PublishOutcome, ProviderError> {
        let payload =
            pending_data
                .get("tweet_payload")
                .cloned()
                .ok_or_else(|| ProviderError::Fatal {
                    provider: PROVIDER_ID,
                    message: "Missing tweet_payload in X finalize_post".into(),
                    raw_body: pending_data.to_string(),
                })?;
        publish_tweet_payload(self, rt, ctx, payload).await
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
        let mut media_ids = Vec::new();
        let mut processing_ids = Vec::new();
        let mut max_wait = 5u64;

        for item in &comment.media {
            let (id, pending, wait) = upload_media_v2_chunked(self, rt, ctx, item).await?;
            if pending {
                processing_ids.push(id.clone());
                max_wait = max_wait.max(wait);
            }
            media_ids.push(id);
        }

        let payload = build_tweet_payload(comment, &media_ids, Some(reply_to));
        if !processing_ids.is_empty() {
            return Ok(PublishOutcome::Pending {
                pending_data: json!({
                    "processing_media_ids": processing_ids,
                    "tweet_payload": payload,
                }),
                poll_after_secs: max_wait,
            });
        }
        publish_tweet_payload(self, rt, ctx, payload).await
    }

    async fn analytics(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        days: u16,
    ) -> Result<Vec<AnalyticsSeries>, ProviderError> {
        let clamped = days.clamp(1, 30) as i64;
        let end_ts = rt.now_unix;
        let start_ts = end_ts - clamped * 86_400;
        let start_iso = chrono::DateTime::from_timestamp(start_ts, 0)
            .map(|dt| dt.format("%Y-%m-%dT%H:%M:%SZ").to_string())
            .unwrap_or_default();
        let end_iso = chrono::DateTime::from_timestamp(end_ts, 0)
            .map(|dt| dt.format("%Y-%m-%dT%H:%M:%SZ").to_string())
            .unwrap_or_default();

        let url = format!(
            "{API_BASE}/users/{}/tweets?tweet.fields=public_metrics,created_at&exclude=replies,retweets&start_time={}&end_time={}&max_results=100",
            ctx.account_id,
            urlencoding::encode(&start_iso),
            urlencoding::encode(&end_iso),
        );
        let resp = rt
            .http
            .send(HttpRequest::new(HttpMethod::Get, url).bearer(&ctx.access_token))
            .await
            .map_err(map_net_err)?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }

        let val = resp.json().unwrap_or_default();
        let metrics = [
            ("impression_count", "Impressions"),
            ("like_count", "Likes"),
            ("retweet_count", "Reposts"),
            ("reply_count", "Replies"),
            ("quote_count", "Quotes"),
            ("bookmark_count", "Bookmarks"),
        ];
        let mut buckets: BTreeMap<&str, BTreeMap<String, f64>> = BTreeMap::new();
        for (k, _) in metrics {
            buckets.insert(k, BTreeMap::new());
        }

        if let Some(tweets) = val.get("data").and_then(|v| v.as_array()) {
            for t in tweets {
                let day = t
                    .get("created_at")
                    .and_then(|v| v.as_str())
                    .map(|s| s.chars().take(10).collect::<String>())
                    .unwrap_or_else(|| "1970-01-01".into());
                if let Some(pm) = t.get("public_metrics") {
                    for (k, _) in metrics {
                        let v = pm.get(k).and_then(|x| x.as_f64()).unwrap_or(0.0);
                        *buckets
                            .get_mut(k)
                            .unwrap()
                            .entry(day.clone())
                            .or_insert(0.0) += v;
                    }
                }
            }
        }

        let mut out = Vec::new();
        for (k, label) in metrics {
            let day_map = buckets.remove(k).unwrap_or_default();
            let total: f64 = day_map.values().sum();
            let points = day_map
                .into_iter()
                .map(|(date, value)| AnalyticsPoint { date, value })
                .collect();
            out.push(AnalyticsSeries {
                label: label.to_string(),
                metric_key: k.to_string(),
                total,
                points,
            });
        }
        Ok(out)
    }

    async fn post_analytics(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        post_id: &str,
    ) -> Result<Vec<AnalyticsSeries>, ProviderError> {
        let url = format!("{API_BASE}/tweets/{post_id}?tweet.fields=public_metrics,created_at");
        let resp = rt
            .http
            .send(HttpRequest::new(HttpMethod::Get, url).bearer(&ctx.access_token))
            .await
            .map_err(map_net_err)?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let val = resp.json().unwrap_or_default();
        let today = chrono::DateTime::from_timestamp(rt.now_unix, 0)
            .map(|dt| dt.format("%Y-%m-%d").to_string())
            .unwrap_or_else(|| "1970-01-01".to_string());
        let pm = val
            .pointer("/data/public_metrics")
            .cloned()
            .unwrap_or_default();
        let metrics = [
            ("impression_count", "Impressions"),
            ("like_count", "Likes"),
            ("retweet_count", "Reposts"),
            ("reply_count", "Replies"),
            ("quote_count", "Quotes"),
            ("bookmark_count", "Bookmarks"),
        ];
        let mut out = Vec::new();
        for (k, label) in metrics {
            let v = pm.get(k).and_then(|x| x.as_f64()).unwrap_or(0.0);
            out.push(AnalyticsSeries {
                label: label.to_string(),
                metric_key: k.to_string(),
                total: v,
                points: vec![AnalyticsPoint {
                    date: today.clone(),
                    value: v,
                }],
            });
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::{AppError, HttpBody, HttpClient, HttpResponse};
    use crate::providers::{ClientConfig, MediaSource};
    use std::collections::{HashMap, VecDeque};
    use std::sync::Mutex;

    struct RecordingHttp {
        requests: Mutex<Vec<HttpRequest>>,
        responses: Mutex<VecDeque<HttpResponse>>,
    }

    #[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
    #[cfg_attr(not(target_arch = "wasm32"), async_trait)]
    impl HttpClient for RecordingHttp {
        async fn send(&self, req: HttpRequest) -> Result<HttpResponse, AppError> {
            self.requests.lock().unwrap().push(req);
            Ok(self.responses.lock().unwrap().pop_front().unwrap())
        }
    }

    struct RangeMedia(Vec<u8>);

    #[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
    #[cfg_attr(not(target_arch = "wasm32"), async_trait)]
    impl MediaSource for RangeMedia {
        async fn size_bytes(&self, _item: &MediaItem) -> Result<u64, ProviderError> {
            Ok(self.0.len() as u64)
        }
        async fn read_range(
            &self,
            _item: &MediaItem,
            start: u64,
            end_inclusive: u64,
        ) -> Result<Vec<u8>, ProviderError> {
            Ok(self.0[start as usize..=end_inclusive as usize].to_vec())
        }
        async fn read_all_capped(
            &self,
            _item: &MediaItem,
            _max: u64,
        ) -> Result<Vec<u8>, ProviderError> {
            Ok(self.0.clone())
        }
        fn public_https_url(&self, item: &MediaItem) -> Result<String, ProviderError> {
            Ok(item.url.clone())
        }
    }

    fn json_resp(status: u16, val: Value) -> HttpResponse {
        HttpResponse {
            status,
            headers: HashMap::new(),
            body: val.to_string().into_bytes(),
        }
    }

    #[tokio::test]
    async fn x_chunked_media_upload_and_tweet_post() {
        // 1.5 MiB payload -> 2 APPEND chunks (1 MiB + 0.5 MiB)
        let bytes = vec![0xAB; 1_572_864];
        let http = RecordingHttp {
            requests: Mutex::new(Vec::new()),
            responses: Mutex::new(VecDeque::from([
                json_resp(200, json!({ "data": { "id": "m_42" } })), // initialize
                json_resp(204, json!({})),                           // append 0
                json_resp(204, json!({})),                           // append 1
                json_resp(200, json!({ "data": { "id": "m_42" } })), // finalize
                json_resp(201, json!({ "data": { "id": "tw_999" } })), // create tweet
            ])),
        };
        let media = RangeMedia(bytes);
        let cfg = ClientConfig::default();
        let rt = ProviderRuntime {
            http: &http,
            media: &media,
            config: &cfg,
            now_unix: 1_700_000_000,
        };
        let ctx = IntegrationContext {
            integration_id: "i1".into(),
            account_id: "u1".into(),
            profile_handle: "rustacean".into(),
            access_token: "tok".into(),
            refresh_token: Some("ref".into()),
            instance_url: None,
            metadata: json!({}),
        };
        let post = PostInput {
            post_db_id: "p1".into(),
            account_id: "u1".into(),
            message: "Testing v2 chunked upload".into(),
            title: None,
            media: vec![MediaItem {
                storage_key: Some("vid.mp4".into()),
                url: "https://cdn.example/vid.mp4".into(),
                mime_type: "video/mp4".into(),
                size_bytes: Some(1_572_864),
                width: None,
                height: None,
                alt_text: None,
                thumbnail_url: None,
                thumbnail_timestamp_ms: None,
            }],
            settings: json!({}),
            idempotency_key: None,
        };

        let out = XProvider.post(&rt, &ctx, &post).await.unwrap();
        match out {
            PublishOutcome::Completed {
                post_id,
                release_url,
            } => {
                assert_eq!(post_id, "tw_999");
                assert_eq!(release_url, "https://x.com/rustacean/status/tw_999");
            }
            other => panic!("expected Completed, got {other:?}"),
        }

        let reqs = http.requests.lock().unwrap();
        assert_eq!(reqs.len(), 5);
        assert!(reqs[0].url.ends_with("/2/media/upload/initialize"));
        assert!(reqs[1].url.ends_with("/2/media/upload/m_42/append"));
        assert!(reqs[2].url.ends_with("/2/media/upload/m_42/append"));
        assert!(reqs[3].url.ends_with("/2/media/upload/m_42/finalize"));
        assert!(reqs[4].url.ends_with("/2/tweets"));
        if let HttpBody::Multipart(parts) = &reqs[1].body {
            assert_eq!(parts[1].data.len(), 1_048_576);
        } else {
            panic!("expected multipart append body");
        }
    }

    #[tokio::test]
    async fn x_pkce_auth_url_uses_s256() {
        let http = RecordingHttp {
            requests: Mutex::new(Vec::new()),
            responses: Mutex::new(VecDeque::new()),
        };
        let media = RangeMedia(vec![]);
        let cfg = ClientConfig {
            client_id: "cid".into(),
            client_secret: Some("csec".into()),
            redirect_uri: "https://app.example/cb".into(),
            instance_url: None,
            extra: HashMap::new(),
        };
        let rt = ProviderRuntime {
            http: &http,
            media: &media,
            config: &cfg,
            now_unix: 1_700_000_000,
        };
        let auth = XProvider.generate_auth_url(&rt).await.unwrap();
        assert!(auth.code_verifier.is_some());
        assert!(auth.url.contains("code_challenge_method=S256"));
        assert!(auth.url.contains("media.write"));
    }
}
