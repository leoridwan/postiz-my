//! YouTube Data API v3 & YouTube Analytics API v2 provider (`youtube`).
//!
//! Uses Google OAuth 2.0 (`access_type=offline&prompt=select_account consent`, so a different Google account/channel can be added each time), channel `list_targets`,
//! resumable video upload (`upload/youtube/v3/videos?uploadType=resumable` with 8 MiB
//! range chunks via `rt.media.read_range`), optional custom thumbnail with
//! `PublishedWithError` protection, `commentThreads`, and Analytics v2 + Data v3 stats.

use crate::ports::{HttpMethod, HttpRequest};
use crate::providers::{
    random_urlsafe, validate_against_capabilities, AnalyticsPoint, AnalyticsSeries, AuthKind,
    AuthTokenDetails, AuthUrlResponse, AuthenticateParams, Capabilities, EditorKind,
    IntegrationContext, MediaItem, MediaUploadMode, PostInput, ProviderError, ProviderRuntime,
    PublishOutcome, SocialProvider, TargetOption, ValidationIssue,
};
use async_trait::async_trait;
use serde_json::{json, Value};

const DATA_API_BASE: &str = "https://www.googleapis.com/youtube/v3";
const UPLOAD_API_BASE: &str = "https://www.googleapis.com/upload/youtube/v3";
const ANALYTICS_API_BASE: &str = "https://youtubeanalytics.googleapis.com/v2";
const AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const PROVIDER_ID: &str = "youtube";
const CHUNK_SIZE_BYTES: u64 = 8 * 1024 * 1024; // 8 MiB (exact multiple of 256 KiB)
const MAX_CHUNKS_PER_STEP: usize = 4; // 32 MiB per Worker invocation before yielding Pending

const SCOPES: &[&str] = &[
    "https://www.googleapis.com/auth/userinfo.profile",
    "https://www.googleapis.com/auth/userinfo.email",
    "https://www.googleapis.com/auth/youtube",
    "https://www.googleapis.com/auth/youtube.force-ssl",
    "https://www.googleapis.com/auth/youtube.readonly",
    "https://www.googleapis.com/auth/youtube.upload",
    "https://www.googleapis.com/auth/yt-analytics.readonly",
];

pub struct YouTubeProvider;

fn map_net_err(err: crate::ports::AppError) -> ProviderError {
    ProviderError::Retryable {
        provider: PROVIDER_ID,
        message: err.to_string(),
        raw_body: String::new(),
    }
}

async fn upload_thumbnail_if_present(
    rt: &ProviderRuntime<'_>,
    ctx: &IntegrationContext,
    video_id: &str,
    thumbnail_item: Option<&MediaItem>,
    thumbnail_url: Option<&str>,
) -> Result<(), String> {
    let (content_type, bytes) = if let Some(item) = thumbnail_item {
        let data = rt
            .media
            .read_all_capped(item, 5 * 1024 * 1024)
            .await
            .map_err(|e| e.to_string())?;
        (item.mime_type.clone(), data)
    } else if let Some(url) = thumbnail_url.filter(|u| !u.is_empty()) {
        let resp = rt
            .http
            .send(HttpRequest::new(HttpMethod::Get, url))
            .await
            .map_err(|e| e.to_string())?;
        if resp.status >= 400 {
            return Err(format!("Failed to download thumbnail ({})", resp.status));
        }
        let ct = resp
            .header("content-type")
            .unwrap_or("image/jpeg")
            .to_string();
        (ct, resp.body)
    } else {
        return Ok(());
    };

    let thumb_url = format!(
        "{UPLOAD_API_BASE}/thumbnails/set?videoId={}&uploadType=media",
        urlencoding::encode(video_id)
    );
    let resp = rt
        .http
        .send(
            HttpRequest::new(HttpMethod::Post, thumb_url)
                .bearer(&ctx.access_token)
                .header("Content-Type", content_type)
                .bytes(bytes),
        )
        .await
        .map_err(|e| e.to_string())?;
    if resp.status >= 400 {
        return Err(format!(
            "YouTube thumbnail rejected (HTTP {}): {}",
            resp.status,
            resp.text()
        ));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn upload_resumable_batch(
    provider: &YouTubeProvider,
    rt: &ProviderRuntime<'_>,
    ctx: &IntegrationContext,
    upload_uri: &str,
    video: &MediaItem,
    total_bytes: u64,
    mut offset: u64,
    thumb_item: Option<&MediaItem>,
    thumb_url: Option<&str>,
) -> Result<PublishOutcome, ProviderError> {
    let mut chunks_sent = 0usize;
    while offset < total_bytes && chunks_sent < MAX_CHUNKS_PER_STEP {
        let end_inclusive = (offset + CHUNK_SIZE_BYTES - 1).min(total_bytes - 1);
        let chunk = rt.media.read_range(video, offset, end_inclusive).await?;
        let chunk_len = chunk.len();
        let req = HttpRequest::new(HttpMethod::Put, upload_uri)
            .bearer(&ctx.access_token)
            .header("Content-Type", video.mime_type.clone())
            .header("Content-Length", chunk_len.to_string())
            .header(
                "Content-Range",
                format!("bytes {offset}-{end_inclusive}/{total_bytes}"),
            )
            .bytes(chunk);
        let resp = rt.http.send(req).await.map_err(map_net_err)?;

        if resp.status == 308 {
            // Advance offset from Range header if provided, else end_inclusive + 1
            if let Some(range) = resp.header("range") {
                if let Some((_, end_str)) = range.rsplit_once('-') {
                    if let Ok(committed_end) = end_str.trim().parse::<u64>() {
                        offset = committed_end + 1;
                    } else {
                        offset = end_inclusive + 1;
                    }
                } else {
                    offset = end_inclusive + 1;
                }
            } else {
                offset = end_inclusive + 1;
            }
            chunks_sent += 1;
            continue;
        }

        if resp.status == 200 || resp.status == 201 {
            let val = resp.json().map_err(|e| ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: format!("Invalid YouTube upload completion JSON: {e}"),
                raw_body: resp.text(),
            })?;
            let video_id = val
                .get("id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| ProviderError::Fatal {
                    provider: PROVIDER_ID,
                    message: "YouTube upload response missing video id".into(),
                    raw_body: resp.text(),
                })?
                .to_string();
            let release_url = format!("https://www.youtube.com/watch?v={video_id}");

            if let Err(thumb_err) =
                upload_thumbnail_if_present(rt, ctx, &video_id, thumb_item, thumb_url).await
            {
                return Err(ProviderError::PublishedWithError {
                    provider: PROVIDER_ID,
                    post_id: video_id,
                    release_url,
                    message: thumb_err,
                });
            }

            return Ok(PublishOutcome::Completed {
                post_id: video_id,
                release_url,
            });
        }

        return Err(provider.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
    }

    Ok(PublishOutcome::Pending {
        pending_data: json!({
            "upload_uri": upload_uri,
            "offset": offset,
            "total_bytes": total_bytes,
            "video": video,
            "thumbnail_url": thumb_url,
        }),
        poll_after_secs: 1,
    })
}

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl SocialProvider for YouTubeProvider {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            identifier: PROVIDER_ID,
            display_name: "YouTube",
            tier: "P0",
            category: "video",
            color: "#FF0000",
            auth_kind: AuthKind::OAuth2,
            editor: EditorKind::Plain,
            media_upload_mode: MediaUploadMode::ChunkedResumable,
            env_client_id_var: Some("YOUTUBE_CLIENT_ID"),
            env_client_secret_var: Some("YOUTUBE_CLIENT_SECRET"),
            required_scopes: SCOPES,
            custom_fields: &[],
            requires_two_step_target: true,
            supports_multi_target_add: true,
            supports_token_refresh: true,
            requires_proactive_cron_refresh: false,
            supports_idempotency_key: false,
            supports_text_only: false,
            supports_images: false,
            max_images: 0,
            supports_video: true,
            max_videos: 1,
            supports_mixed_media: false,
            supports_carousel: false,
            supports_stories: false,
            supports_threads_or_comments: true,
            supports_media_in_comments: false,
            supports_alt_text: false,
            supports_ai_disclosure: true,
            max_chars_text: 5_000,
            max_chars_with_media: 5_000,
            count_chars_as_graphemes: false,
            supports_account_analytics: true,
            account_analytics_days: &[7, 30, 90],
            supports_post_analytics: true,
            deprecated: false,
            caveats: &[
                "Video upload only (YouTube does not expose a public API for Community text/image posts).",
                "Unaudited Google Cloud projects have uploads forced to private until YouTube API audit passes.",
                "Custom thumbnails require a phone-verified YouTube channel.",
                "Add another channel any time: the Google account chooser lets you pick a different account, and each channel is saved separately.",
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
                message: "YouTube videos require a title (1-100 characters).".into(),
            });
        } else if title.chars().count() > 100 {
            issues.push(ValidationIssue {
                field: "title".into(),
                message: "YouTube video title cannot exceed 100 characters.".into(),
            });
        }
        if post.message.contains('<') || post.message.contains('>') {
            issues.push(ValidationIssue {
                field: "content".into(),
                message: "YouTube descriptions cannot contain '<' or '>' characters.".into(),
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
        let message = serde_json::from_str::<Value>(body)
            .ok()
            .and_then(|v| {
                v.pointer("/error/message")
                    .or_else(|| v.get("error_description"))
                    .and_then(|s| s.as_str())
                    .map(|s| s.to_string())
            })
            .unwrap_or_else(|| format!("YouTube API error (HTTP {status})"));

        if status == 401
            || body.contains("UNAUTHENTICATED")
            || body.contains("invalid_grant")
            || body.contains("invalid_rapt")
        {
            return ProviderError::RefreshNeeded {
                provider: PROVIDER_ID,
                message,
                raw_body: body.to_string(),
            };
        }

        if status == 429
            || body.contains("rateLimitExceeded")
            || body.contains("quotaExceeded")
            || body.contains("uploadLimitExceeded")
            || body.contains("defaultVideoInsertPerDayPerProject")
        {
            return ProviderError::RateLimited {
                provider: PROVIDER_ID,
                message,
                retry_after_secs: retry_after_header.or(Some(3600)),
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
        let scope = SCOPES.join(" ");
        let url = format!(
            "{AUTH_URL}?client_id={}&redirect_uri={}&response_type=code&scope={}&access_type=offline&prompt=select_account%20consent&state={}",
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
                provider: PROVIDER_ID,
                message: "Missing YOUTUBE_CLIENT_SECRET configuration".into(),
                raw_body: String::new(),
            })?;

        let resp = rt
            .http
            .send(HttpRequest::new(HttpMethod::Post, TOKEN_URL).form(vec![
                ("client_id".into(), rt.config.client_id.clone()),
                ("client_secret".into(), secret.to_string()),
                ("code".into(), params.code),
                ("grant_type".into(), "authorization_code".into()),
                ("redirect_uri".into(), rt.config.redirect_uri.clone()),
            ]))
            .await
            .map_err(map_net_err)?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let tok = resp.json().map_err(|e| ProviderError::Fatal {
            provider: PROVIDER_ID,
            message: format!("Invalid Google OAuth token JSON: {e}"),
            raw_body: resp.text(),
        })?;
        let access_token = tok
            .get("access_token")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: "Google token response missing access_token".into(),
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
            .or(Some(3600));

        // Fetch primary channel info (or fallback to Google userinfo)
        let ch_url = format!("{DATA_API_BASE}/channels?part=snippet&mine=true");
        let ch_resp = rt
            .http
            .send(HttpRequest::new(HttpMethod::Get, ch_url).bearer(&access_token))
            .await
            .map_err(map_net_err)?;
        let (account_id, name, username, picture_url) = if ch_resp.status < 400 {
            let val = ch_resp.json().unwrap_or_default();
            if let Some(ch) = val.pointer("/items/0") {
                let id = ch
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string();
                let title = ch
                    .pointer("/snippet/title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("YouTube Channel")
                    .to_string();
                let custom = ch
                    .pointer("/snippet/customUrl")
                    .and_then(|v| v.as_str())
                    .unwrap_or(&title)
                    .to_string();
                let pic = ch
                    .pointer("/snippet/thumbnails/high/url")
                    .or_else(|| ch.pointer("/snippet/thumbnails/default/url"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                (id, title, custom, pic)
            } else {
                (
                    "mine".into(),
                    "YouTube Account".into(),
                    "youtube".into(),
                    None,
                )
            }
        } else {
            return Err(self.classify_error(
                ch_resp.status,
                &ch_resp.text(),
                ch_resp.retry_after_secs(),
            ));
        };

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
                provider: PROVIDER_ID,
                message: "Missing YOUTUBE_CLIENT_SECRET configuration".into(),
                raw_body: String::new(),
            })?;
        let resp = rt
            .http
            .send(HttpRequest::new(HttpMethod::Post, TOKEN_URL).form(vec![
                ("client_id".into(), rt.config.client_id.clone()),
                ("client_secret".into(), secret.to_string()),
                ("refresh_token".into(), refresh_token.to_string()),
                ("grant_type".into(), "refresh_token".into()),
            ]))
            .await
            .map_err(map_net_err)?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let tok = resp.json().unwrap_or_default();
        let access_token = tok
            .get("access_token")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: "Google refresh response missing access_token".into(),
                raw_body: resp.text(),
            })?
            .to_string();
        Ok(AuthTokenDetails {
            account_id: ctx.map(|c| c.account_id.clone()).unwrap_or_default(),
            name: ctx.map(|c| c.profile_handle.clone()).unwrap_or_default(),
            username: ctx.map(|c| c.profile_handle.clone()).unwrap_or_default(),
            picture_url: None,
            access_token,
            refresh_token: Some(refresh_token.to_string()),
            expires_in_secs: tok
                .get("expires_in")
                .and_then(|v| v.as_i64())
                .or(Some(3600)),
            granted_scopes: SCOPES.iter().map(|s| s.to_string()).collect(),
            instance_url: None,
            metadata: json!({}),
        })
    }

    async fn list_targets(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
    ) -> Result<Vec<TargetOption>, ProviderError> {
        let url =
            format!("{DATA_API_BASE}/channels?part=snippet,contentDetails,statistics&mine=true");
        let resp = rt
            .http
            .send(HttpRequest::new(HttpMethod::Get, url).bearer(&ctx.access_token))
            .await
            .map_err(map_net_err)?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let mut out = Vec::new();
        if let Ok(val) = resp.json() {
            if let Some(items) = val.get("items").and_then(|v| v.as_array()) {
                for ch in items {
                    let Some(id) = ch.get("id").and_then(|v| v.as_str()) else {
                        continue;
                    };
                    let name = ch
                        .pointer("/snippet/title")
                        .and_then(|v| v.as_str())
                        .unwrap_or(id)
                        .to_string();
                    let handle = ch
                        .pointer("/snippet/customUrl")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                    let picture_url = ch
                        .pointer("/snippet/thumbnails/high/url")
                        .or_else(|| ch.pointer("/snippet/thumbnails/default/url"))
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                    out.push(TargetOption {
                        id: id.to_string(),
                        name,
                        username: handle,
                        picture_url,
                        access_token: Some(ctx.access_token.clone()),
                        metadata: json!({ "statistics": ch.get("statistics") }),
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
        let video =
            post.media
                .iter()
                .find(|m| m.is_video())
                .ok_or_else(|| ProviderError::Fatal {
                    provider: PROVIDER_ID,
                    message: "YouTube requires a video file.".into(),
                    raw_body: String::new(),
                })?;
        let total_bytes = rt.media.size_bytes(video).await?;
        let title = post
            .title
            .as_deref()
            .or_else(|| post.settings.get("title").and_then(|v| v.as_str()))
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Untitled Video");
        let privacy = post
            .settings
            .get("privacy_status")
            .or_else(|| post.settings.get("type"))
            .and_then(|v| v.as_str())
            .unwrap_or("public");
        let made_for_kids = post
            .settings
            .get("self_declared_made_for_kids")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let synthetic = post
            .settings
            .get("contains_synthetic_media")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let tags: Vec<String> = post
            .settings
            .get("tags")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();

        let mut snippet = json!({
            "title": title,
            "description": post.message,
        });
        if !tags.is_empty() {
            snippet["tags"] = json!(tags);
        }

        let init_body = json!({
            "snippet": snippet,
            "status": {
                "privacyStatus": privacy,
                "selfDeclaredMadeForKids": made_for_kids,
                "containsSyntheticMedia": synthetic,
            }
        });

        let init_url = format!(
            "{UPLOAD_API_BASE}/videos?uploadType=resumable&part=id,snippet,status&notifySubscribers=true"
        );
        let init_resp = rt
            .http
            .send(
                HttpRequest::new(HttpMethod::Post, init_url)
                    .bearer(&ctx.access_token)
                    .header("X-Upload-Content-Type", video.mime_type.clone())
                    .header("X-Upload-Content-Length", total_bytes.to_string())
                    .json(init_body),
            )
            .await
            .map_err(map_net_err)?;
        if init_resp.status >= 400 {
            return Err(self.classify_error(
                init_resp.status,
                &init_resp.text(),
                init_resp.retry_after_secs(),
            ));
        }
        let upload_uri = init_resp
            .header("location")
            .ok_or_else(|| ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: "YouTube resumable upload initiation missing Location header".into(),
                raw_body: init_resp.text(),
            })?
            .to_string();

        let thumb_url = video
            .thumbnail_url
            .as_deref()
            .or_else(|| post.settings.get("thumbnail_url").and_then(|v| v.as_str()));

        upload_resumable_batch(
            self,
            rt,
            ctx,
            &upload_uri,
            video,
            total_bytes,
            0,
            None,
            thumb_url,
        )
        .await
    }

    async fn check_post_status(
        &self,
        _rt: &ProviderRuntime<'_>,
        _ctx: &IntegrationContext,
        pending_data: &Value,
    ) -> Result<PublishOutcome, ProviderError> {
        Ok(PublishOutcome::Ready {
            pending_data: pending_data.clone(),
        })
    }

    async fn finalize_post(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        pending_data: &Value,
    ) -> Result<PublishOutcome, ProviderError> {
        let upload_uri = pending_data
            .get("upload_uri")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: "Missing upload_uri in YouTube finalize_post".into(),
                raw_body: pending_data.to_string(),
            })?;
        let offset = pending_data
            .get("offset")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let total_bytes = pending_data
            .get("total_bytes")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let video: MediaItem =
            serde_json::from_value(pending_data.get("video").cloned().unwrap_or(Value::Null))
                .map_err(|e| ProviderError::Fatal {
                    provider: PROVIDER_ID,
                    message: format!("Invalid video metadata in pending_data: {e}"),
                    raw_body: pending_data.to_string(),
                })?;
        let thumb_url = pending_data.get("thumbnail_url").and_then(|v| v.as_str());

        upload_resumable_batch(
            self,
            rt,
            ctx,
            upload_uri,
            &video,
            total_bytes,
            offset,
            None,
            thumb_url,
        )
        .await
    }

    async fn comment(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        parent_post_id: &str,
        _last_comment_id: Option<&str>,
        comment: &PostInput,
    ) -> Result<PublishOutcome, ProviderError> {
        let url = format!("{DATA_API_BASE}/commentThreads?part=snippet");
        let resp = rt
            .http
            .send(
                HttpRequest::new(HttpMethod::Post, url)
                    .bearer(&ctx.access_token)
                    .json(json!({
                        "snippet": {
                            "videoId": parent_post_id,
                            "topLevelComment": {
                                "snippet": { "textOriginal": comment.message }
                            }
                        }
                    })),
            )
            .await
            .map_err(map_net_err)?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let cid = resp
            .json()
            .ok()
            .and_then(|v| v.get("id").and_then(|x| x.as_str()).map(|s| s.to_string()))
            .unwrap_or_else(|| parent_post_id.to_string());
        Ok(PublishOutcome::Completed {
            post_id: cid,
            release_url: format!("https://www.youtube.com/watch?v={parent_post_id}"),
        })
    }

    async fn analytics(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        days: u16,
    ) -> Result<Vec<AnalyticsSeries>, ProviderError> {
        let clamped = days.clamp(1, 90) as i64;
        let end_date = chrono::DateTime::from_timestamp(rt.now_unix, 0)
            .map(|dt| dt.format("%Y-%m-%d").to_string())
            .unwrap_or_else(|| "1970-01-01".to_string());
        let start_date = chrono::DateTime::from_timestamp(rt.now_unix - clamped * 86_400, 0)
            .map(|dt| dt.format("%Y-%m-%d").to_string())
            .unwrap_or_else(|| "1970-01-01".to_string());

        let metrics = [
            ("views", "Views"),
            ("estimatedMinutesWatched", "Watch Time (min)"),
            ("averageViewDuration", "Avg View Duration (s)"),
            ("subscribersGained", "Subscribers Gained"),
            ("likes", "Likes"),
            ("subscribersLost", "Subscribers Lost"),
        ];
        let metrics_csv = metrics
            .iter()
            .map(|(k, _)| *k)
            .collect::<Vec<_>>()
            .join(",");
        let url = format!(
            "{ANALYTICS_API_BASE}/reports?ids=channel==MINE&startDate={start_date}&endDate={end_date}&metrics={metrics_csv}&dimensions=day&sort=day"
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
        let mut points_by_metric: Vec<Vec<AnalyticsPoint>> = vec![Vec::new(); metrics.len()];
        let mut totals: Vec<f64> = vec![0.0; metrics.len()];

        if let Some(rows) = val.get("rows").and_then(|v| v.as_array()) {
            for row in rows {
                if let Some(cols) = row.as_array() {
                    let day = cols
                        .first()
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    for (idx, _) in metrics.iter().enumerate() {
                        let v = cols.get(idx + 1).and_then(|x| x.as_f64()).unwrap_or(0.0);
                        totals[idx] += v;
                        points_by_metric[idx].push(AnalyticsPoint {
                            date: day.clone(),
                            value: v,
                        });
                    }
                }
            }
        }

        Ok(metrics
            .iter()
            .enumerate()
            .map(|(idx, (key, label))| AnalyticsSeries {
                label: (*label).to_string(),
                metric_key: (*key).to_string(),
                total: totals[idx],
                points: std::mem::take(&mut points_by_metric[idx]),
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
            "{DATA_API_BASE}/videos?part=statistics,snippet&id={}",
            urlencoding::encode(post_id)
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
        let stats = val
            .pointer("/items/0/statistics")
            .cloned()
            .unwrap_or_default();
        let today = chrono::DateTime::from_timestamp(rt.now_unix, 0)
            .map(|dt| dt.format("%Y-%m-%d").to_string())
            .unwrap_or_else(|| "1970-01-01".to_string());

        let metrics = [
            ("viewCount", "Views"),
            ("likeCount", "Likes"),
            ("commentCount", "Comments"),
            ("favoriteCount", "Favorites"),
        ];
        Ok(metrics
            .iter()
            .map(|(k, label)| {
                let v = stats
                    .get(*k)
                    .and_then(|x| {
                        x.as_f64()
                            .or_else(|| x.as_str().and_then(|s| s.parse::<f64>().ok()))
                    })
                    .unwrap_or(0.0);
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
