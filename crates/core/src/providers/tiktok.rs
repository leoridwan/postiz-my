//! TikTok Content Posting API v2 provider (`tiktok`).
//!
//! Supports `FILE_UPLOAD` chunked video (5-64 MiB chunks via `rt.media.read_range`),
//! `PULL_FROM_URL` photo carousels (1-35 photos, verified domain required),
//! async `status/fetch` parsing `publicaly_available_post_id` safely as u64/string,
//! `user/info` + `video/query` stats, and honest unaudited `SELF_ONLY` caveat.

use crate::ports::{HttpMethod, HttpRequest};
use crate::providers::{
    random_urlsafe, validate_against_capabilities, AnalyticsPoint, AnalyticsSeries, AuthKind,
    AuthTokenDetails, AuthUrlResponse, AuthenticateParams, Capabilities, EditorKind,
    IntegrationContext, MediaUploadMode, PostInput, ProviderError, ProviderRuntime, PublishOutcome,
    SocialProvider, ValidationIssue,
};
use async_trait::async_trait;
use serde_json::{json, Value};

const API_BASE: &str = "https://open.tiktokapis.com/v2";
const AUTH_URL: &str = "https://www.tiktok.com/v2/auth/authorize/";
const PROVIDER_ID: &str = "tiktok";
const MIN_CHUNK_BYTES: u64 = 5 * 1024 * 1024; // 5 MiB
const DEFAULT_CHUNK_BYTES: u64 = 10 * 1024 * 1024; // 10 MiB (within 5-64 MiB range)
const MAX_SINGLE_CHUNK_BYTES: u64 = 64 * 1024 * 1024; // 64 MiB

const SCOPES: &[&str] = &[
    "user.info.basic",
    "user.info.profile",
    "user.info.stats",
    "video.list",
    "video.publish",
    "video.upload",
];

pub struct TikTokProvider;

fn map_net_err(err: crate::ports::AppError) -> ProviderError {
    ProviderError::Retryable {
        provider: PROVIDER_ID,
        message: err.to_string(),
        raw_body: String::new(),
    }
}

/// Computes TikTok v2 `FILE_UPLOAD` `(chunk_size, total_chunk_count)`.
/// Rules: <= 64 MiB => single chunk; > 64 MiB => 5-64 MiB chunks with floor count so
/// the final chunk carries any trailing remainder (up to 128 MiB).
pub fn compute_tiktok_chunks(video_size: u64) -> (u64, u64) {
    if video_size <= MAX_SINGLE_CHUNK_BYTES {
        return (video_size.max(1), 1);
    }
    let chunk_size = DEFAULT_CHUNK_BYTES.max(MIN_CHUNK_BYTES);
    let total_chunks = (video_size / chunk_size).max(1);
    (chunk_size, total_chunks)
}

/// Safely extracts TikTok's misspelled `publicaly_available_post_id` without f64 precision loss.
pub fn extract_tiktok_public_post_id(data: &Value) -> Option<String> {
    let field = data.get("publicaly_available_post_id")?;
    if let Some(arr) = field.as_array() {
        let first = arr.first()?;
        if let Some(s) = first.as_str() {
            return Some(s.to_string());
        }
        if let Some(u) = first.as_u64() {
            return Some(u.to_string());
        }
        if let Some(i) = first.as_i64() {
            return Some(i.to_string());
        }
    } else if let Some(s) = field.as_str() {
        return Some(s.to_string());
    } else if let Some(u) = field.as_u64() {
        return Some(u.to_string());
    }
    None
}

fn check_tiktok_body_error(
    provider: &TikTokProvider,
    status: u16,
    body: &str,
    retry_after: Option<u64>,
) -> Result<(), ProviderError> {
    if status >= 400 {
        return Err(provider.classify_error(status, body, retry_after));
    }
    if let Ok(val) = serde_json::from_str::<Value>(body) {
        if let Some(code) = val.pointer("/error/code").and_then(|v| v.as_str()) {
            if !code.is_empty() && code != "ok" {
                return Err(provider.classify_error(status, body, retry_after));
            }
        }
    }
    Ok(())
}

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl SocialProvider for TikTokProvider {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            identifier: PROVIDER_ID,
            display_name: "TikTok",
            tier: "P0",
            category: "video",
            color: "#010101",
            auth_kind: AuthKind::OAuth2,
            editor: EditorKind::Plain,
            media_upload_mode: MediaUploadMode::Hybrid,
            env_client_id_var: Some("TIKTOK_CLIENT_ID"),
            env_client_secret_var: Some("TIKTOK_CLIENT_SECRET"),
            required_scopes: SCOPES,
            custom_fields: &[],
            requires_two_step_target: false,
            supports_multi_target_add: false,
            supports_token_refresh: true,
            requires_proactive_cron_refresh: false,
            supports_idempotency_key: false,
            supports_text_only: false,
            supports_images: true,
            max_images: 35,
            supports_video: true,
            max_videos: 1,
            supports_mixed_media: false,
            supports_carousel: true,
            supports_stories: false,
            supports_threads_or_comments: false,
            supports_media_in_comments: false,
            supports_alt_text: false,
            supports_ai_disclosure: true,
            max_chars_text: 2_200,
            max_chars_with_media: 2_200,
            count_chars_as_graphemes: false,
            supports_account_analytics: true,
            account_analytics_days: &[],
            supports_post_analytics: true,
            deprecated: false,
            caveats: &[
                "Unaudited TikTok apps are forced to SELF_ONLY (private) privacy and capped at 5 posting users/24h.",
                "Photo posts (1-35 images) use PULL_FROM_URL and require a TikTok-verified R2/media domain with no redirects.",
                "TikTok Open API v2 does not support posting comments or historical daily account time-series (snapshot only).",
            ],
        }
    }

    fn validate_post(
        &self,
        post: &PostInput,
        comments: &[PostInput],
    ) -> Result<(), Vec<ValidationIssue>> {
        let mut issues = validate_against_capabilities(&self.capabilities(), post, comments);
        if let Some(title) = post.title.as_deref() {
            if post.media.iter().any(|m| m.is_image()) && title.chars().count() > 90 {
                issues.push(ValidationIssue {
                    field: "title".into(),
                    message: "TikTok photo post title must be at most 90 characters.".into(),
                });
            }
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
        let code = parsed
            .as_ref()
            .and_then(|v| v.pointer("/error/code").and_then(|s| s.as_str()))
            .unwrap_or("");
        let message = parsed
            .as_ref()
            .and_then(|v| {
                v.pointer("/error/message")
                    .or_else(|| v.get("error_description"))
                    .and_then(|s| s.as_str())
                    .map(|s| s.to_string())
            })
            .unwrap_or_else(|| format!("TikTok API error (HTTP {status})"));

        if code == "reached_active_user_cap" {
            return ProviderError::Disconnect {
                provider: PROVIDER_ID,
                message,
                raw_body: body.to_string(),
            };
        }

        if status == 401 || code == "access_token_invalid" {
            return ProviderError::RefreshNeeded {
                provider: PROVIDER_ID,
                message,
                raw_body: body.to_string(),
            };
        }

        if status == 429
            || matches!(
                code,
                "rate_limit_exceeded"
                    | "spam_risk_too_many_posts"
                    | "spam_risk_too_many_pending_share"
            )
        {
            return ProviderError::RateLimited {
                provider: PROVIDER_ID,
                message,
                retry_after_secs: retry_after_header.or(Some(60)),
                raw_body: body.to_string(),
            };
        }

        if status >= 500 || code == "internal" {
            return ProviderError::Retryable {
                provider: PROVIDER_ID,
                message,
                raw_body: body.to_string(),
            };
        }

        ProviderError::Fatal {
            provider: PROVIDER_ID,
            message: if code.is_empty() {
                message
            } else {
                format!("{code}: {message}")
            },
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
            "{AUTH_URL}?client_key={}&redirect_uri={}&state={}&response_type=code&scope={}",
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
                message: "Missing TIKTOK_CLIENT_SECRET configuration".into(),
                raw_body: String::new(),
            })?;

        let mut form = vec![
            ("client_key".into(), rt.config.client_id.clone()),
            ("client_secret".into(), secret.to_string()),
            ("code".into(), params.code),
            ("grant_type".into(), "authorization_code".into()),
            ("redirect_uri".into(), rt.config.redirect_uri.clone()),
        ];
        if let Some(cv) = params.code_verifier {
            form.push(("code_verifier".into(), cv));
        }

        let resp = rt
            .http
            .send(HttpRequest::new(HttpMethod::Post, format!("{API_BASE}/oauth/token/")).form(form))
            .await
            .map_err(map_net_err)?;
        let body = resp.text();
        check_tiktok_body_error(self, resp.status, &body, resp.retry_after_secs())?;
        let tok: Value = serde_json::from_str(&body).map_err(|e| ProviderError::Fatal {
            provider: PROVIDER_ID,
            message: format!("Invalid TikTok token JSON: {e}"),
            raw_body: body.clone(),
        })?;
        let access_token = tok
            .get("access_token")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: "TikTok token response missing access_token".into(),
                raw_body: body.clone(),
            })?
            .to_string();
        let refresh_token = tok
            .get("refresh_token")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let expires_in = tok
            .get("expires_in")
            .and_then(|v| v.as_i64())
            .or(Some(86_400));

        // Fetch profile
        let u_url = format!(
            "{API_BASE}/user/info/?fields=open_id,avatar_url,display_name,union_id,username"
        );
        let u_resp = rt
            .http
            .send(HttpRequest::new(HttpMethod::Get, u_url).bearer(&access_token))
            .await
            .map_err(map_net_err)?;
        let u_body = u_resp.text();
        check_tiktok_body_error(self, u_resp.status, &u_body, u_resp.retry_after_secs())?;
        let u_json: Value = serde_json::from_str(&u_body).unwrap_or_default();
        let user = u_json.pointer("/data/user").unwrap_or(&u_json);

        let account_id = user
            .get("open_id")
            .or_else(|| tok.get("open_id"))
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let username = user
            .get("username")
            .and_then(|v| v.as_str())
            .unwrap_or(&account_id)
            .to_string();
        let name = user
            .get("display_name")
            .and_then(|v| v.as_str())
            .unwrap_or(&username)
            .to_string();
        let picture_url = user
            .get("avatar_url")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        Ok(AuthTokenDetails {
            account_id,
            name,
            username,
            picture_url,
            access_token,
            refresh_token,
            expires_in_secs: expires_in,
            granted_scopes: SCOPES.iter().map(|s| s.to_string()).collect(),
            instance_url: None,
            metadata: json!({
                "union_id": user.get("union_id"),
            }),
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
                provider: PROVIDER_ID,
                message: "Missing TIKTOK_CLIENT_SECRET configuration".into(),
                raw_body: String::new(),
            })?;
        let resp = rt
            .http
            .send(
                HttpRequest::new(HttpMethod::Post, format!("{API_BASE}/oauth/token/")).form(vec![
                    ("client_key".into(), rt.config.client_id.clone()),
                    ("client_secret".into(), secret.to_string()),
                    ("grant_type".into(), "refresh_token".into()),
                    ("refresh_token".into(), refresh_token.to_string()),
                ]),
            )
            .await
            .map_err(map_net_err)?;
        let body = resp.text();
        check_tiktok_body_error(self, resp.status, &body, resp.retry_after_secs())?;
        let tok: Value = serde_json::from_str(&body).unwrap_or_default();
        let access_token = tok
            .get("access_token")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: "TikTok refresh response missing access_token".into(),
                raw_body: body.clone(),
            })?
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
                .or(Some(86_400)),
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
        let privacy = post
            .settings
            .get("privacy_level")
            .and_then(|v| v.as_str())
            .unwrap_or("PUBLIC_TO_EVERYONE");
        let is_inbox = post
            .settings
            .get("post_mode")
            .and_then(|v| v.as_str())
            .map(|s| s.eq_ignore_ascii_case("UPLOAD") || s.eq_ignore_ascii_case("MEDIA_UPLOAD"))
            .unwrap_or(false);
        let disable_comment = post
            .settings
            .get("disable_comment")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let disable_duet = post
            .settings
            .get("disable_duet")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let disable_stitch = post
            .settings
            .get("disable_stitch")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let is_aigc = post
            .settings
            .get("is_aigc")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let brand_content = post
            .settings
            .get("brand_content_toggle")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let brand_organic = post
            .settings
            .get("brand_organic_toggle")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        // --- Video FILE_UPLOAD (chunked via read_range) ---
        if let Some(video) = post.media.iter().find(|m| m.is_video()) {
            let video_size = rt.media.size_bytes(video).await?;
            let (chunk_size, total_chunk_count) = compute_tiktok_chunks(video_size);

            let init_url = if is_inbox {
                format!("{API_BASE}/post/publish/inbox/video/init/")
            } else {
                format!("{API_BASE}/post/publish/video/init/")
            };

            let mut init_body = json!({
                "source_info": {
                    "source": "FILE_UPLOAD",
                    "video_size": video_size,
                    "chunk_size": chunk_size,
                    "total_chunk_count": total_chunk_count,
                }
            });
            if !is_inbox {
                let mut post_info = json!({
                    "title": post.message,
                    "privacy_level": privacy,
                    "disable_duet": disable_duet,
                    "disable_comment": disable_comment,
                    "disable_stitch": disable_stitch,
                    "is_aigc": is_aigc,
                    "brand_content_toggle": brand_content,
                    "brand_organic_toggle": brand_organic,
                });
                if let Some(ts) = video.thumbnail_timestamp_ms {
                    post_info["video_cover_timestamp_ms"] = json!(ts);
                }
                init_body["post_info"] = post_info;
            }

            let init_resp = rt
                .http
                .send(
                    HttpRequest::new(HttpMethod::Post, init_url)
                        .bearer(&ctx.access_token)
                        .json(init_body),
                )
                .await
                .map_err(map_net_err)?;
            let body = init_resp.text();
            check_tiktok_body_error(self, init_resp.status, &body, init_resp.retry_after_secs())?;
            let val: Value = serde_json::from_str(&body).unwrap_or_default();
            let publish_id = val
                .pointer("/data/publish_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| ProviderError::Fatal {
                    provider: PROVIDER_ID,
                    message: "TikTok video init missing data.publish_id".into(),
                    raw_body: body.clone(),
                })?
                .to_string();
            let upload_url = val
                .pointer("/data/upload_url")
                .and_then(|v| v.as_str())
                .ok_or_else(|| ProviderError::Fatal {
                    provider: PROVIDER_ID,
                    message: "TikTok video init missing data.upload_url".into(),
                    raw_body: body.clone(),
                })?
                .to_string();

            // Upload each chunk using exact Content-Range
            for idx in 0..total_chunk_count {
                let start = idx * chunk_size;
                let end_inclusive = if idx + 1 == total_chunk_count {
                    video_size - 1
                } else {
                    start + chunk_size - 1
                };
                let bytes = rt.media.read_range(video, start, end_inclusive).await?;
                let len = bytes.len();
                let put_req = HttpRequest::new(HttpMethod::Put, upload_url.clone())
                    .header("Content-Type", video.mime_type.clone())
                    .header("Content-Length", len.to_string())
                    .header(
                        "Content-Range",
                        format!("bytes {start}-{end_inclusive}/{video_size}"),
                    )
                    .bytes(bytes);
                let put_resp = rt.http.send(put_req).await.map_err(map_net_err)?;
                if put_resp.status >= 400 {
                    return Err(self.classify_error(
                        put_resp.status,
                        &put_resp.text(),
                        put_resp.retry_after_secs(),
                    ));
                }
            }

            return Ok(PublishOutcome::Pending {
                pending_data: json!({
                    "publish_id": publish_id,
                    "media_type": "video",
                    "username": ctx.profile_handle,
                }),
                poll_after_secs: 5,
            });
        }

        // --- Photos (1-35 images via PULL_FROM_URL) ---
        let mut photo_urls = Vec::new();
        for img in post.media.iter().filter(|m| m.is_image()) {
            photo_urls.push(rt.media.public_https_url(img)?);
        }
        if photo_urls.is_empty() {
            return Err(ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: "TikTok requires a video or 1-35 images.".into(),
                raw_body: String::new(),
            });
        }

        let cover_index = post
            .settings
            .get("photo_cover_index")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let auto_add_music = post
            .settings
            .get("auto_add_music")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);

        let mut post_info = json!({
            "description": post.message,
            "privacy_level": privacy,
            "disable_comment": disable_comment,
            "auto_add_music": auto_add_music,
            "brand_content_toggle": brand_content,
            "brand_organic_toggle": brand_organic,
        });
        if let Some(title) = post.title.as_deref() {
            if !title.is_empty() {
                post_info["title"] = json!(title.chars().take(90).collect::<String>());
            }
        }

        let init_body = json!({
            "post_mode": if is_inbox { "MEDIA_UPLOAD" } else { "DIRECT_POST" },
            "media_type": "PHOTO",
            "post_info": post_info,
            "source_info": {
                "source": "PULL_FROM_URL",
                "photo_cover_index": cover_index,
                "photo_images": photo_urls,
            }
        });

        let init_resp = rt
            .http
            .send(
                HttpRequest::new(
                    HttpMethod::Post,
                    format!("{API_BASE}/post/publish/content/init/"),
                )
                .bearer(&ctx.access_token)
                .json(init_body),
            )
            .await
            .map_err(map_net_err)?;
        let body = init_resp.text();
        check_tiktok_body_error(self, init_resp.status, &body, init_resp.retry_after_secs())?;
        let val: Value = serde_json::from_str(&body).unwrap_or_default();
        let publish_id = val
            .pointer("/data/publish_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: "TikTok photo init missing data.publish_id".into(),
                raw_body: body,
            })?
            .to_string();

        Ok(PublishOutcome::Pending {
            pending_data: json!({
                "publish_id": publish_id,
                "media_type": "photo",
                "username": ctx.profile_handle,
            }),
            poll_after_secs: 5,
        })
    }

    async fn check_post_status(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        pending_data: &Value,
    ) -> Result<PublishOutcome, ProviderError> {
        let publish_id = pending_data
            .get("publish_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: "Missing publish_id in TikTok pending_data".into(),
                raw_body: pending_data.to_string(),
            })?;
        let resp = rt
            .http
            .send(
                HttpRequest::new(
                    HttpMethod::Post,
                    format!("{API_BASE}/post/publish/status/fetch/"),
                )
                .bearer(&ctx.access_token)
                .json(json!({ "publish_id": publish_id })),
            )
            .await
            .map_err(map_net_err)?;
        let body = resp.text();
        check_tiktok_body_error(self, resp.status, &body, resp.retry_after_secs())?;
        let val: Value = serde_json::from_str(&body).unwrap_or_default();
        let data = val.get("data").unwrap_or(&val);
        let status = data
            .get("status")
            .and_then(|v| v.as_str())
            .unwrap_or("PROCESSING_UPLOAD");

        match status {
            "PUBLISH_COMPLETE" | "SEND_TO_USER_INBOX" => {
                let public_id = extract_tiktok_public_post_id(data);
                let post_id = public_id.clone().unwrap_or_else(|| publish_id.to_string());
                let handle = ctx.profile_handle.trim_start_matches('@');
                let release_url = match public_id {
                    Some(pid) if !handle.is_empty() => {
                        format!("https://www.tiktok.com/@{handle}/video/{pid}")
                    }
                    _ if !handle.is_empty() => format!("https://www.tiktok.com/@{handle}"),
                    _ => "https://www.tiktok.com/".to_string(),
                };
                Ok(PublishOutcome::Completed {
                    post_id,
                    release_url,
                })
            }
            "FAILED" => {
                let reason = data
                    .get("fail_reason")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown");
                Err(ProviderError::Fatal {
                    provider: PROVIDER_ID,
                    message: format!("TikTok publish failed: {reason}"),
                    raw_body: body,
                })
            }
            _ => Ok(PublishOutcome::Pending {
                pending_data: pending_data.clone(),
                poll_after_secs: 5,
            }),
        }
    }

    async fn analytics(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        _days: u16,
    ) -> Result<Vec<AnalyticsSeries>, ProviderError> {
        let url = format!(
            "{API_BASE}/user/info/?fields=follower_count,following_count,likes_count,video_count"
        );
        let resp = rt
            .http
            .send(HttpRequest::new(HttpMethod::Get, url).bearer(&ctx.access_token))
            .await
            .map_err(map_net_err)?;
        let body = resp.text();
        check_tiktok_body_error(self, resp.status, &body, resp.retry_after_secs())?;
        let val: Value = serde_json::from_str(&body).unwrap_or_default();
        let user = val.pointer("/data/user").unwrap_or(&val);
        let today = chrono::DateTime::from_timestamp(rt.now_unix, 0)
            .map(|dt| dt.format("%Y-%m-%d").to_string())
            .unwrap_or_else(|| "1970-01-01".to_string());

        let metrics = [
            ("follower_count", "Followers"),
            ("likes_count", "Total Likes"),
            ("video_count", "Videos"),
            ("following_count", "Following"),
        ];
        Ok(metrics
            .iter()
            .map(|(k, label)| {
                let v = user.get(*k).and_then(|x| x.as_f64()).unwrap_or(0.0);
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

    async fn post_analytics(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        post_id: &str,
    ) -> Result<Vec<AnalyticsSeries>, ProviderError> {
        let url = format!(
            "{API_BASE}/video/query/?fields=id,like_count,comment_count,share_count,view_count"
        );
        let resp = rt
            .http
            .send(
                HttpRequest::new(HttpMethod::Post, url)
                    .bearer(&ctx.access_token)
                    .json(json!({ "filters": { "video_ids": [post_id] } })),
            )
            .await
            .map_err(map_net_err)?;
        let body = resp.text();
        check_tiktok_body_error(self, resp.status, &body, resp.retry_after_secs())?;
        let val: Value = serde_json::from_str(&body).unwrap_or_default();
        let video = val.pointer("/data/videos/0").cloned().unwrap_or_default();
        let today = chrono::DateTime::from_timestamp(rt.now_unix, 0)
            .map(|dt| dt.format("%Y-%m-%d").to_string())
            .unwrap_or_else(|| "1970-01-01".to_string());

        let metrics = [
            ("view_count", "Views"),
            ("like_count", "Likes"),
            ("comment_count", "Comments"),
            ("share_count", "Shares"),
        ];
        Ok(metrics
            .iter()
            .map(|(k, label)| {
                let v = video.get(*k).and_then(|x| x.as_f64()).unwrap_or(0.0);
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

    #[test]
    fn tiktok_parses_large_u64_and_string_publicaly_available_post_id() {
        let as_u64 = json!({ "publicaly_available_post_id": [7412345678901234567u64] });
        assert_eq!(
            extract_tiktok_public_post_id(&as_u64).as_deref(),
            Some("7412345678901234567")
        );

        let as_str = json!({ "publicaly_available_post_id": ["7412345678901234568"] });
        assert_eq!(
            extract_tiktok_public_post_id(&as_str).as_deref(),
            Some("7412345678901234568")
        );
    }

    #[test]
    fn tiktok_chunk_math_respects_5_to_64_mb_rule() {
        assert_eq!(
            compute_tiktok_chunks(12 * 1024 * 1024),
            (12 * 1024 * 1024, 1)
        );
        assert_eq!(
            compute_tiktok_chunks(75 * 1024 * 1024),
            (10 * 1024 * 1024, 7)
        );
    }
}
