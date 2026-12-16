//! Pinterest API v5 provider (`pinterest`).
//!
//! Uses Basic-auth OAuth 2.0 with `continuous_refresh=true`, board `list_targets`,
//! image URL-pull (single & 2-5 carousel), video S3 presigned media registration +
//! async `check_post_status` / `finalize_post`, `/v5/pins`, and 90-day user/pin analytics.

use crate::ports::{HttpMethod, HttpRequest, MultipartPart};
use crate::providers::{
    random_urlsafe, validate_against_capabilities, AnalyticsPoint, AnalyticsSeries, AuthKind,
    AuthTokenDetails, AuthUrlResponse, AuthenticateParams, Capabilities, EditorKind,
    IntegrationContext, MediaUploadMode, PostInput, ProviderError, ProviderRuntime, PublishOutcome,
    SocialProvider, TargetOption, ValidationIssue,
};
use async_trait::async_trait;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::{json, Value};

const API_BASE: &str = "https://api.pinterest.com/v5";
const AUTH_URL: &str = "https://www.pinterest.com/oauth/";
const PROVIDER_ID: &str = "pinterest";
const MAX_VIDEO_BYTES: u64 = 50 * 1024 * 1024; // safe Wasm cap for single-shot S3 POST

const SCOPES: &[&str] = &[
    "boards:read",
    "boards:write",
    "pins:read",
    "pins:write",
    "user_accounts:read",
];

pub struct PinterestProvider;

fn map_net_err(err: crate::ports::AppError) -> ProviderError {
    ProviderError::Retryable {
        provider: PROVIDER_ID,
        message: err.to_string(),
        raw_body: String::new(),
    }
}

fn basic_auth(id: &str, secret: &str) -> String {
    format!("Basic {}", STANDARD.encode(format!("{id}:{secret}")))
}

fn resolve_board_id(ctx: &IntegrationContext, post: &PostInput) -> Result<String, ProviderError> {
    let candidate = post
        .settings
        .get("board_id")
        .or_else(|| post.settings.get("board"))
        .and_then(|v| v.as_str())
        .or_else(|| ctx.metadata.get("board_id").and_then(|v| v.as_str()))
        .unwrap_or("");
    if candidate.trim().is_empty() {
        return Err(ProviderError::Fatal {
            provider: PROVIDER_ID,
            message: "Pinterest requires a target board_id in settings.".into(),
            raw_body: String::new(),
        });
    }
    Ok(candidate.trim().to_string())
}

async fn create_pin(
    provider: &PinterestProvider,
    rt: &ProviderRuntime<'_>,
    ctx: &IntegrationContext,
    payload: Value,
) -> Result<PublishOutcome, ProviderError> {
    let resp = rt
        .http
        .send(
            HttpRequest::new(HttpMethod::Post, format!("{API_BASE}/pins"))
                .bearer(&ctx.access_token)
                .json(payload),
        )
        .await
        .map_err(map_net_err)?;
    if resp.status >= 400 {
        return Err(provider.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
    }
    let val = resp.json().map_err(|e| ProviderError::Fatal {
        provider: PROVIDER_ID,
        message: format!("Invalid Pinterest /v5/pins JSON: {e}"),
        raw_body: resp.text(),
    })?;
    let pin_id = val
        .get("id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ProviderError::Fatal {
            provider: PROVIDER_ID,
            message: "Pinterest /v5/pins response missing id".into(),
            raw_body: resp.text(),
        })?
        .to_string();
    Ok(PublishOutcome::Completed {
        release_url: format!("https://www.pinterest.com/pin/{pin_id}/"),
        post_id: pin_id,
    })
}

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl SocialProvider for PinterestProvider {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            identifier: PROVIDER_ID,
            display_name: "Pinterest",
            tier: "P0",
            category: "social",
            color: "#E60023",
            auth_kind: AuthKind::OAuth2,
            editor: EditorKind::Plain,
            media_upload_mode: MediaUploadMode::Hybrid,
            env_client_id_var: Some("PINTEREST_CLIENT_ID"),
            env_client_secret_var: Some("PINTEREST_CLIENT_SECRET"),
            required_scopes: SCOPES,
            custom_fields: &[],
            requires_two_step_target: false,
            supports_multi_target_add: false,
            supports_token_refresh: true,
            requires_proactive_cron_refresh: true,
            supports_idempotency_key: false,
            supports_text_only: false,
            supports_images: true,
            max_images: 5,
            supports_video: true,
            max_videos: 1,
            supports_mixed_media: false,
            supports_carousel: true,
            supports_stories: false,
            supports_threads_or_comments: false,
            supports_media_in_comments: false,
            supports_alt_text: true,
            supports_ai_disclosure: false,
            max_chars_text: 500,
            max_chars_with_media: 500,
            count_chars_as_graphemes: false,
            supports_account_analytics: true,
            account_analytics_days: &[7, 30, 90],
            supports_post_analytics: true,
            deprecated: false,
            caveats: &[
                "Requires a board_id and at least one image (up to 5 identical-dimension carousel images) or video.",
                "Pinterest Trial Access apps publish sandbox-only pins; Standard Access is required for public pins.",
                "Analytics lookback is capped at 90 days.",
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
            if title.chars().count() > 100 {
                issues.push(ValidationIssue {
                    field: "title".into(),
                    message: "Pinterest Pin title cannot exceed 100 characters.".into(),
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
        let message = serde_json::from_str::<Value>(body)
            .ok()
            .and_then(|v| {
                v.get("message")
                    .or_else(|| v.get("error_description"))
                    .and_then(|s| s.as_str())
                    .map(|s| s.to_string())
            })
            .unwrap_or_else(|| format!("Pinterest API error (HTTP {status})"));

        if status == 401 {
            return ProviderError::RefreshNeeded {
                provider: PROVIDER_ID,
                message,
                raw_body: body.to_string(),
            };
        }
        if status == 429 {
            return ProviderError::RateLimited {
                provider: PROVIDER_ID,
                message,
                retry_after_secs: retry_after_header.or(Some(60)),
                raw_body: body.to_string(),
            };
        }
        if status >= 500
            || body.contains("Something went wrong on our end")
            || body.contains("Unable to reach the URL")
        {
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
            "{AUTH_URL}?client_id={}&redirect_uri={}&response_type=code&scope={}&state={}",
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
                message: "Missing PINTEREST_CLIENT_SECRET configuration".into(),
                raw_body: String::new(),
            })?;
        let resp = rt
            .http
            .send(
                HttpRequest::new(HttpMethod::Post, format!("{API_BASE}/oauth/token"))
                    .header("Authorization", basic_auth(&rt.config.client_id, secret))
                    .form(vec![
                        ("grant_type".into(), "authorization_code".into()),
                        ("code".into(), params.code),
                        ("redirect_uri".into(), rt.config.redirect_uri.clone()),
                        ("continuous_refresh".into(), "true".into()),
                    ]),
            )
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
                message: "Pinterest token response missing access_token".into(),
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
            .or(Some(2_592_000));

        let me_resp = rt
            .http
            .send(
                HttpRequest::new(HttpMethod::Get, format!("{API_BASE}/user_account"))
                    .bearer(&access_token),
            )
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
            .or_else(|| me.get("username"))
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let username = me
            .get("username")
            .and_then(|v| v.as_str())
            .unwrap_or(&account_id)
            .to_string();
        let name = me
            .get("business_name")
            .or_else(|| me.get("username"))
            .and_then(|v| v.as_str())
            .unwrap_or(&username)
            .to_string();
        let picture_url = me
            .get("profile_image")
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
            metadata: json!({ "account_type": me.get("account_type") }),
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
                message: "Missing PINTEREST_CLIENT_SECRET configuration".into(),
                raw_body: String::new(),
            })?;
        let resp = rt
            .http
            .send(
                HttpRequest::new(HttpMethod::Post, format!("{API_BASE}/oauth/token"))
                    .header("Authorization", basic_auth(&rt.config.client_id, secret))
                    .form(vec![
                        ("grant_type".into(), "refresh_token".into()),
                        ("refresh_token".into(), refresh_token.to_string()),
                    ]),
            )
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
                message: "Pinterest refresh response missing access_token".into(),
                raw_body: resp.text(),
            })?
            .to_string();
        let rotated_refresh = tok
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
            refresh_token: rotated_refresh,
            expires_in_secs: tok
                .get("expires_in")
                .and_then(|v| v.as_i64())
                .or(Some(2_592_000)),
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
        let resp = rt
            .http
            .send(
                HttpRequest::new(HttpMethod::Get, format!("{API_BASE}/boards?page_size=250"))
                    .bearer(&ctx.access_token),
            )
            .await
            .map_err(map_net_err)?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let mut out = Vec::new();
        if let Ok(val) = resp.json() {
            if let Some(items) = val.get("items").and_then(|v| v.as_array()) {
                for b in items {
                    let Some(id) = b.get("id").and_then(|v| v.as_str()) else {
                        continue;
                    };
                    let name = b
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or(id)
                        .to_string();
                    let pic = b
                        .pointer("/media/image_cover_url")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                    out.push(TargetOption {
                        id: id.to_string(),
                        name,
                        username: None,
                        picture_url: pic,
                        access_token: None,
                        metadata: json!({ "privacy": b.get("privacy") }),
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
        let board_id = resolve_board_id(ctx, post)?;
        let mut pin = json!({
            "board_id": board_id,
            "description": post.message,
        });
        if let Some(title) = post
            .title
            .as_deref()
            .or_else(|| post.settings.get("title").and_then(|v| v.as_str()))
        {
            if !title.trim().is_empty() {
                pin["title"] = json!(title.trim());
            }
        }
        if let Some(link) = post.settings.get("link").and_then(|v| v.as_str()) {
            if !link.trim().is_empty() {
                pin["link"] = json!(link.trim());
            }
        }
        if let Some(color) = post.settings.get("dominant_color").and_then(|v| v.as_str()) {
            if !color.trim().is_empty() {
                pin["dominant_color"] = json!(color.trim());
            }
        }
        if let Some(alt) = post.media.first().and_then(|m| m.alt_text.as_deref()) {
            if !alt.is_empty() {
                pin["alt_text"] = json!(alt.chars().take(500).collect::<String>());
            }
        }

        // Video Pin: register media -> S3 presigned multipart POST -> async poll
        if let Some(video) = post.media.iter().find(|m| m.is_video()) {
            let reg_resp = rt
                .http
                .send(
                    HttpRequest::new(HttpMethod::Post, format!("{API_BASE}/media"))
                        .bearer(&ctx.access_token)
                        .json(json!({ "media_type": "video" })),
                )
                .await
                .map_err(map_net_err)?;
            if reg_resp.status >= 400 {
                return Err(self.classify_error(
                    reg_resp.status,
                    &reg_resp.text(),
                    reg_resp.retry_after_secs(),
                ));
            }
            let reg = reg_resp.json().unwrap_or_default();
            let media_id = reg
                .get("media_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| ProviderError::Fatal {
                    provider: PROVIDER_ID,
                    message: "Pinterest /v5/media response missing media_id".into(),
                    raw_body: reg_resp.text(),
                })?
                .to_string();
            let upload_url = reg
                .get("upload_url")
                .and_then(|v| v.as_str())
                .ok_or_else(|| ProviderError::Fatal {
                    provider: PROVIDER_ID,
                    message: "Pinterest /v5/media response missing upload_url".into(),
                    raw_body: reg_resp.text(),
                })?;

            // Build S3 presigned POST multipart (upload_parameters FIRST, file LAST)
            let mut parts = Vec::new();
            if let Some(params_obj) = reg.get("upload_parameters").and_then(|v| v.as_object()) {
                for (k, v) in params_obj {
                    if let Some(s) = v.as_str() {
                        parts.push(MultipartPart {
                            name: k.clone(),
                            filename: None,
                            content_type: None,
                            data: s.as_bytes().to_vec(),
                        });
                    }
                }
            }
            let video_bytes = rt.media.read_all_capped(video, MAX_VIDEO_BYTES).await?;
            parts.push(MultipartPart {
                name: "file".into(),
                filename: Some("video.mp4".into()),
                content_type: Some(video.mime_type.clone()),
                data: video_bytes,
            });

            let s3_resp = rt
                .http
                .send(HttpRequest::new(HttpMethod::Post, upload_url).multipart(parts))
                .await
                .map_err(map_net_err)?;
            if s3_resp.status >= 400 {
                return Err(self.classify_error(
                    s3_resp.status,
                    &s3_resp.text(),
                    s3_resp.retry_after_secs(),
                ));
            }

            let cover_url = video.thumbnail_url.as_deref().or_else(|| {
                post.settings
                    .get("cover_image_url")
                    .and_then(|v| v.as_str())
            });

            return Ok(PublishOutcome::Pending {
                pending_data: json!({
                    "media_id": media_id,
                    "pin_payload": pin,
                    "cover_image_url": cover_url,
                }),
                poll_after_secs: 5,
            });
        }

        // Images (single or 2-5 carousel via URL-pull)
        let images: Vec<_> = post.media.iter().filter(|m| m.is_image()).collect();
        if images.is_empty() {
            return Err(ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: "Pinterest requires at least one image or video.".into(),
                raw_body: String::new(),
            });
        }

        if images.len() == 1 {
            let url = rt.media.public_https_url(images[0])?;
            pin["media_source"] = json!({
                "source_type": "image_url",
                "url": url,
            });
        } else {
            let mut items = Vec::with_capacity(images.len());
            for img in images {
                let url = rt.media.public_https_url(img)?;
                items.push(json!({ "url": url }));
            }
            pin["media_source"] = json!({
                "source_type": "multiple_image_urls",
                "items": items,
            });
        }

        create_pin(self, rt, ctx, pin).await
    }

    async fn check_post_status(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        pending_data: &Value,
    ) -> Result<PublishOutcome, ProviderError> {
        let media_id = pending_data
            .get("media_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: "Missing media_id in Pinterest pending_data".into(),
                raw_body: pending_data.to_string(),
            })?;
        let resp = rt
            .http
            .send(
                HttpRequest::new(HttpMethod::Get, format!("{API_BASE}/media/{media_id}"))
                    .bearer(&ctx.access_token),
            )
            .await
            .map_err(map_net_err)?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let val = resp.json().unwrap_or_default();
        let status = val
            .get("status")
            .and_then(|v| v.as_str())
            .unwrap_or("processing");
        match status {
            "succeeded" => Ok(PublishOutcome::Ready {
                pending_data: pending_data.clone(),
            }),
            "failed" => Err(ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: format!("Pinterest video media {media_id} failed processing"),
                raw_body: resp.text(),
            }),
            _ => Ok(PublishOutcome::Pending {
                pending_data: pending_data.clone(),
                poll_after_secs: 5,
            }),
        }
    }

    async fn finalize_post(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        pending_data: &Value,
    ) -> Result<PublishOutcome, ProviderError> {
        let media_id = pending_data
            .get("media_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: "Missing media_id in Pinterest finalize_post".into(),
                raw_body: pending_data.to_string(),
            })?;
        let mut pin = pending_data
            .get("pin_payload")
            .cloned()
            .unwrap_or_else(|| json!({}));
        let mut media_source = json!({
            "source_type": "video_id",
            "media_id": media_id,
        });
        if let Some(cover) = pending_data
            .get("cover_image_url")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            media_source["cover_image_url"] = json!(cover);
        } else {
            media_source["cover_image_key_frame_time"] = json!(1);
        }
        pin["media_source"] = media_source;

        create_pin(self, rt, ctx, pin).await
    }

    async fn analytics(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        days: u16,
    ) -> Result<Vec<AnalyticsSeries>, ProviderError> {
        let clamped = days.clamp(1, 89) as i64;
        let end_date = chrono::DateTime::from_timestamp(rt.now_unix, 0)
            .map(|dt| dt.format("%Y-%m-%d").to_string())
            .unwrap_or_else(|| "1970-01-01".to_string());
        let start_date = chrono::DateTime::from_timestamp(rt.now_unix - clamped * 86_400, 0)
            .map(|dt| dt.format("%Y-%m-%d").to_string())
            .unwrap_or_else(|| "1970-01-01".to_string());
        let url = format!(
            "{API_BASE}/user_account/analytics?start_date={start_date}&end_date={end_date}"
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
            ("IMPRESSION", "Impressions"),
            ("PIN_CLICK", "Pin Clicks"),
            ("ENGAGEMENT", "Engagements"),
            ("SAVE", "Saves"),
        ];
        let mut pts: Vec<Vec<AnalyticsPoint>> = vec![Vec::new(); metrics.len()];
        let mut totals: Vec<f64> = vec![0.0; metrics.len()];

        if let Some(days_arr) = val.pointer("/all/daily_metrics").and_then(|v| v.as_array()) {
            for d in days_arr {
                let date = d
                    .get("date")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let dm = d.get("metrics").unwrap_or(d);
                for (idx, (k, _)) in metrics.iter().enumerate() {
                    let v = dm.get(*k).and_then(|x| x.as_f64()).unwrap_or(0.0);
                    totals[idx] += v;
                    pts[idx].push(AnalyticsPoint {
                        date: date.clone(),
                        value: v,
                    });
                }
            }
        }

        Ok(metrics
            .iter()
            .enumerate()
            .map(|(idx, (k, label))| AnalyticsSeries {
                label: (*label).to_string(),
                metric_key: k.to_ascii_lowercase(),
                total: totals[idx],
                points: std::mem::take(&mut pts[idx]),
            })
            .collect())
    }

    async fn post_analytics(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        post_id: &str,
    ) -> Result<Vec<AnalyticsSeries>, ProviderError> {
        let end_date = chrono::DateTime::from_timestamp(rt.now_unix, 0)
            .map(|dt| dt.format("%Y-%m-%d").to_string())
            .unwrap_or_else(|| "1970-01-01".to_string());
        let start_date = chrono::DateTime::from_timestamp(rt.now_unix - 89 * 86_400, 0)
            .map(|dt| dt.format("%Y-%m-%d").to_string())
            .unwrap_or_else(|| "1970-01-01".to_string());
        let url = format!(
            "{API_BASE}/pins/{post_id}/analytics?start_date={start_date}&end_date={end_date}&metric_types=IMPRESSION,PIN_CLICK,OUTBOUND_CLICK,SAVE"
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
        let summary = val
            .pointer("/all/summary_metrics")
            .cloned()
            .unwrap_or_default();
        let metrics = [
            ("IMPRESSION", "Impressions"),
            ("PIN_CLICK", "Pin Clicks"),
            ("OUTBOUND_CLICK", "Outbound Clicks"),
            ("SAVE", "Saves"),
        ];
        Ok(metrics
            .iter()
            .map(|(k, label)| {
                let v = summary.get(*k).and_then(|x| x.as_f64()).unwrap_or(0.0);
                AnalyticsSeries {
                    label: (*label).to_string(),
                    metric_key: k.to_ascii_lowercase(),
                    total: v,
                    points: vec![AnalyticsPoint {
                        date: end_date.clone(),
                        value: v,
                    }],
                }
            })
            .collect())
    }
}
