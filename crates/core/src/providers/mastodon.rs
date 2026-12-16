//! Mastodon REST API v1/v2 provider (`mastodon` & `mastodon-custom`).
//!
//! Supports dynamic `/api/v1/apps` registration for custom instances (with SSRF validation),
//! `/api/v2/media` async upload + `check_post_status` polling, `/api/v1/statuses` with
//! native `Idempotency-Key` header, reply threads, and public status analytics sent
//! WITHOUT an Authorization header (preventing 403 on write-only tokens).

use crate::ports::{HttpMethod, HttpRequest, MultipartPart};
use crate::providers::{
    random_urlsafe, validate_against_capabilities, AnalyticsPoint, AnalyticsSeries, AuthKind,
    AuthTokenDetails, AuthUrlResponse, AuthenticateParams, Capabilities, CustomFieldSpec,
    EditorKind, IntegrationContext, MediaUploadMode, PostInput, ProviderError, ProviderRuntime,
    PublishOutcome, SocialProvider, ValidationIssue,
};
use async_trait::async_trait;
use serde_json::{json, Value};

const DEFAULT_INSTANCE_URL: &str = "https://mastodon.social";
const SCOPES: &[&str] = &["write:statuses", "profile", "write:media"];
const MAX_MEDIA_BYTES: u64 = 50 * 1024 * 1024;

const CUSTOM_FIELDS: &[CustomFieldSpec] = &[CustomFieldSpec {
    key: "instance_url",
    label: "Mastodon Instance URL",
    placeholder: "https://mastodon.social",
    secret: false,
    required: true,
    default_value: Some("https://mastodon.social"),
}];

pub struct MastodonProvider {
    custom: bool,
}

impl MastodonProvider {
    pub fn default_instance() -> Self {
        Self { custom: false }
    }

    pub fn custom_instance() -> Self {
        Self { custom: true }
    }

    fn id(&self) -> &'static str {
        if self.custom {
            "mastodon-custom"
        } else {
            "mastodon"
        }
    }
}

fn map_net_err(provider: &'static str, err: crate::ports::AppError) -> ProviderError {
    ProviderError::Retryable {
        provider,
        message: err.to_string(),
        raw_body: String::new(),
    }
}

/// Validates user-supplied instance URLs against SSRF (HTTPS only, blocks loopback/private/link-local/metadata/IPv6).
pub fn validate_instance_url(provider: &'static str, raw: &str) -> Result<String, ProviderError> {
    let trimmed = raw.trim().trim_end_matches('/');
    let with_scheme = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_string()
    } else {
        format!("https://{trimmed}")
    };
    let parsed = crate::security::validate_outbound_url(&with_scheme, false).map_err(|e| {
        ProviderError::Fatal {
            provider,
            message: format!("Instance URL rejected by SSRF policy: {e}"),
            raw_body: String::new(),
        }
    })?;
    let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
    Ok(format!(
        "https://{}{}",
        host,
        parsed.port().map(|p| format!(":{p}")).unwrap_or_default()
    ))
}

/// Public helper for `integrations.rs` to dynamically register an OAuth app on a custom
/// Mastodon instance and persist `(client_id, client_secret)` encrypted in `oauth_states`.
pub async fn register_dynamic_app_for_instance(
    rt: &ProviderRuntime<'_>,
    raw_instance: Option<&str>,
) -> Result<(String, String, String), ProviderError> {
    let provider = MastodonProvider::custom_instance();
    let instance_base = match raw_instance.filter(|s| !s.trim().is_empty()) {
        Some(raw) => validate_instance_url(provider.id(), raw)?,
        None => resolve_instance_base(provider.id(), rt, None)?,
    };
    let (cid, csec) = register_dynamic_app(&provider, rt, &instance_base).await?;
    Ok((instance_base, cid, csec))
}

fn resolve_instance_base(
    provider: &'static str,
    rt: &ProviderRuntime<'_>,
    ctx: Option<&IntegrationContext>,
) -> Result<String, ProviderError> {
    let raw = ctx
        .and_then(|c| c.instance_url.as_deref())
        .or(rt.config.instance_url.as_deref())
        .or_else(|| rt.config.extra.get("MASTODON_URL").map(|s| s.as_str()))
        .unwrap_or(DEFAULT_INSTANCE_URL);
    validate_instance_url(provider, raw)
}

async fn register_dynamic_app(
    provider: &MastodonProvider,
    rt: &ProviderRuntime<'_>,
    instance_base: &str,
) -> Result<(String, String), ProviderError> {
    let resp = rt
        .http
        .send(
            HttpRequest::new(HttpMethod::Post, format!("{instance_base}/api/v1/apps")).json(
                json!({
                    "client_name": "postiz-my",
                    "redirect_uris": rt.config.redirect_uri,
                    "scopes": SCOPES.join(" "),
                    "website": rt.config.extra.get("FRONTEND_URL").cloned().unwrap_or_else(|| "https://postiz.local".into()),
                }),
            ),
        )
        .await
        .map_err(|e| map_net_err(provider.id(), e))?;
    if resp.status >= 400 {
        return Err(provider.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
    }
    let val = resp.json().unwrap_or_default();
    let cid = val
        .get("client_id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ProviderError::Fatal {
            provider: provider.id(),
            message: "Mastodon /api/v1/apps response missing client_id".into(),
            raw_body: resp.text(),
        })?
        .to_string();
    let csec = val
        .get("client_secret")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ProviderError::Fatal {
            provider: provider.id(),
            message: "Mastodon /api/v1/apps response missing client_secret".into(),
            raw_body: resp.text(),
        })?
        .to_string();
    Ok((cid, csec))
}

async fn publish_status(
    provider: &MastodonProvider,
    rt: &ProviderRuntime<'_>,
    ctx: &IntegrationContext,
    instance_base: &str,
    payload: Value,
    idempotency_key: &str,
) -> Result<PublishOutcome, ProviderError> {
    let req = HttpRequest::new(HttpMethod::Post, format!("{instance_base}/api/v1/statuses"))
        .bearer(&ctx.access_token)
        .header("Idempotency-Key", idempotency_key)
        .json(payload);
    let resp = rt
        .http
        .send(req)
        .await
        .map_err(|e| map_net_err(provider.id(), e))?;
    if resp.status >= 400 {
        return Err(provider.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
    }
    let val = resp.json().map_err(|e| ProviderError::Fatal {
        provider: provider.id(),
        message: format!("Invalid Mastodon status JSON: {e}"),
        raw_body: resp.text(),
    })?;
    let id = val
        .get("id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ProviderError::Fatal {
            provider: provider.id(),
            message: "Mastodon /api/v1/statuses response missing id".into(),
            raw_body: resp.text(),
        })?
        .to_string();
    let release_url = val
        .get("url")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| format!("{instance_base}/@{}/{id}", ctx.profile_handle));

    Ok(PublishOutcome::Completed {
        post_id: id,
        release_url,
    })
}

async fn initiate_mastodon_status(
    provider: &MastodonProvider,
    rt: &ProviderRuntime<'_>,
    ctx: &IntegrationContext,
    post: &PostInput,
    in_reply_to_id: Option<&str>,
) -> Result<PublishOutcome, ProviderError> {
    let instance_base = resolve_instance_base(provider.id(), rt, Some(ctx))?;
    let mut media_ids = Vec::new();
    let mut pending_media_ids = Vec::new();

    for (idx, item) in post.media.iter().enumerate() {
        let bytes = rt.media.read_all_capped(item, MAX_MEDIA_BYTES).await?;
        let filename = if item.is_video() {
            format!("media_{idx}.mp4")
        } else {
            format!("media_{idx}.jpg")
        };
        let mut parts = vec![MultipartPart {
            name: "file".into(),
            filename: Some(filename),
            content_type: Some(item.mime_type.clone()),
            data: bytes,
        }];
        if let Some(alt) = &item.alt_text {
            if !alt.is_empty() {
                parts.push(MultipartPart {
                    name: "description".into(),
                    filename: None,
                    content_type: None,
                    data: alt.chars().take(1500).collect::<String>().into_bytes(),
                });
            }
        }

        let v2_resp = rt
            .http
            .send(
                HttpRequest::new(HttpMethod::Post, format!("{instance_base}/api/v2/media"))
                    .bearer(&ctx.access_token)
                    .multipart(parts.clone()),
            )
            .await
            .map_err(|e| map_net_err(provider.id(), e))?;

        let resp = if v2_resp.status == 404 || v2_resp.status == 405 {
            // Fallback to /api/v1/media for older forks
            rt.http
                .send(
                    HttpRequest::new(HttpMethod::Post, format!("{instance_base}/api/v1/media"))
                        .bearer(&ctx.access_token)
                        .multipart(parts),
                )
                .await
                .map_err(|e| map_net_err(provider.id(), e))?
        } else {
            v2_resp
        };

        if resp.status >= 400 {
            return Err(provider.classify_error(
                resp.status,
                &resp.text(),
                resp.retry_after_secs(),
            ));
        }
        let val = resp.json().unwrap_or_default();
        let mid = val
            .get("id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ProviderError::Fatal {
                provider: provider.id(),
                message: "Mastodon media upload response missing id".into(),
                raw_body: resp.text(),
            })?
            .to_string();
        if resp.status == 202 {
            pending_media_ids.push(mid.clone());
        }
        media_ids.push(mid);
    }

    let visibility = post
        .settings
        .get("visibility")
        .and_then(|v| v.as_str())
        .unwrap_or("public");
    let mut payload = json!({
        "status": post.message,
        "visibility": visibility,
    });
    if !media_ids.is_empty() {
        payload["media_ids"] = json!(media_ids);
    }
    if let Some(reply) = in_reply_to_id {
        payload["in_reply_to_id"] = json!(reply);
    }
    if let Some(cw) = post
        .settings
        .get("spoiler_text")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
    {
        payload["spoiler_text"] = json!(cw);
    }
    if post
        .settings
        .get("sensitive")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        payload["sensitive"] = json!(true);
    }

    let idem_key = post
        .idempotency_key
        .clone()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("postiz-{}", post.post_db_id));

    if !pending_media_ids.is_empty() {
        return Ok(PublishOutcome::Pending {
            pending_data: json!({
                "instance_base": instance_base,
                "pending_media_ids": pending_media_ids,
                "status_payload": payload,
                "idempotency_key": idem_key,
            }),
            poll_after_secs: 4,
        });
    }

    publish_status(provider, rt, ctx, &instance_base, payload, &idem_key).await
}

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl SocialProvider for MastodonProvider {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            identifier: self.id(),
            display_name: if self.custom {
                "Mastodon (Custom Instance)"
            } else {
                "Mastodon"
            },
            tier: "P0",
            category: "social",
            color: "#6364FF",
            auth_kind: if self.custom {
                AuthKind::OAuth2DynamicInstance
            } else {
                AuthKind::OAuth2
            },
            editor: EditorKind::Plain,
            media_upload_mode: MediaUploadMode::Multipart,
            env_client_id_var: if self.custom {
                None
            } else {
                Some("MASTODON_CLIENT_ID")
            },
            env_client_secret_var: if self.custom {
                None
            } else {
                Some("MASTODON_CLIENT_SECRET")
            },
            required_scopes: SCOPES,
            custom_fields: if self.custom { CUSTOM_FIELDS } else { &[] },
            requires_two_step_target: false,
            supports_multi_target_add: false,
            supports_token_refresh: false,
            requires_proactive_cron_refresh: false,
            supports_idempotency_key: true,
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
            supports_alt_text: true,
            supports_ai_disclosure: false,
            max_chars_text: 500,
            max_chars_with_media: 500,
            count_chars_as_graphemes: false,
            supports_account_analytics: false,
            account_analytics_days: &[],
            supports_post_analytics: true,
            deprecated: false,
            caveats: &[
                "Mastodon tokens do not expire until revoked (no refresh token flow).",
                "ActivityPub does not track view/impression counts; public engagement stats (favorites, boosts, replies) are supported.",
                "Native Idempotency-Key deduplicates retries safely.",
            ],
        }
    }

    fn validate_post(
        &self,
        post: &PostInput,
        comments: &[PostInput],
    ) -> Result<(), Vec<ValidationIssue>> {
        let mut caps = self.capabilities();
        if let Some(limit) = post.settings.get("max_characters").and_then(|v| v.as_u64()) {
            caps.max_chars_text = limit as usize;
            caps.max_chars_with_media = limit as usize;
        }
        let mut issues = validate_against_capabilities(&caps, post, comments);
        if post.message.trim().is_empty() && post.media.is_empty() {
            issues.push(ValidationIssue {
                field: "content".into(),
                message: "Mastodon status must contain text or media.".into(),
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
                v.get("error")
                    .and_then(|s| s.as_str())
                    .map(|s| s.to_string())
            })
            .unwrap_or_else(|| format!("Mastodon API error (HTTP {status})"));

        if status == 401 || body.contains("Your login is currently disabled") {
            return ProviderError::RefreshNeeded {
                provider: self.id(),
                message,
                raw_body: body.to_string(),
            };
        }
        if status == 429 {
            return ProviderError::RateLimited {
                provider: self.id(),
                message,
                retry_after_secs: retry_after_header.or(Some(300)),
                raw_body: body.to_string(),
            };
        }
        if status >= 500 {
            return ProviderError::Retryable {
                provider: self.id(),
                message,
                raw_body: body.to_string(),
            };
        }
        ProviderError::Fatal {
            provider: self.id(),
            message,
            raw_body: body.to_string(),
        }
    }

    async fn generate_auth_url(
        &self,
        rt: &ProviderRuntime<'_>,
    ) -> Result<AuthUrlResponse, ProviderError> {
        let instance_base = resolve_instance_base(self.id(), rt, None)?;
        let (client_id, _) = if self.custom && rt.config.client_id.trim().is_empty() {
            register_dynamic_app(self, rt, &instance_base).await?
        } else {
            (rt.config.client_id.clone(), String::new())
        };
        let state = random_urlsafe(24);
        let scope = SCOPES.join(" ");
        let url = format!(
            "{instance_base}/oauth/authorize?client_id={}&response_type=code&redirect_uri={}&scope={}&state={}",
            urlencoding::encode(&client_id),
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
        let raw_instance = params
            .custom_fields
            .get("instance_url")
            .map(|s| s.as_str())
            .or(rt.config.instance_url.as_deref())
            .or_else(|| rt.config.extra.get("MASTODON_URL").map(|s| s.as_str()))
            .unwrap_or(DEFAULT_INSTANCE_URL);
        let instance_base = validate_instance_url(self.id(), raw_instance)?;

        let client_id = params
            .custom_fields
            .get("client_id")
            .cloned()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| rt.config.client_id.clone());
        let client_secret = params
            .custom_fields
            .get("client_secret")
            .cloned()
            .filter(|s| !s.is_empty())
            .or_else(|| rt.config.client_secret.clone())
            .ok_or_else(|| ProviderError::Fatal {
                provider: self.id(),
                message: "Missing Mastodon client_secret".into(),
                raw_body: String::new(),
            })?;

        let tok_resp =
            rt.http
                .send(
                    HttpRequest::new(HttpMethod::Post, format!("{instance_base}/oauth/token"))
                        .form(vec![
                            ("client_id".into(), client_id),
                            ("client_secret".into(), client_secret),
                            ("code".into(), params.code),
                            ("grant_type".into(), "authorization_code".into()),
                            ("redirect_uri".into(), rt.config.redirect_uri.clone()),
                            ("scope".into(), SCOPES.join(" ")),
                        ]),
                )
                .await
                .map_err(|e| map_net_err(self.id(), e))?;
        if tok_resp.status >= 400 {
            return Err(self.classify_error(
                tok_resp.status,
                &tok_resp.text(),
                tok_resp.retry_after_secs(),
            ));
        }
        let tok = tok_resp.json().unwrap_or_default();
        let access_token = tok
            .get("access_token")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ProviderError::Fatal {
                provider: self.id(),
                message: "Mastodon token response missing access_token".into(),
                raw_body: tok_resp.text(),
            })?
            .to_string();

        let me_resp = rt
            .http
            .send(
                HttpRequest::new(
                    HttpMethod::Get,
                    format!("{instance_base}/api/v1/accounts/verify_credentials"),
                )
                .bearer(&access_token),
            )
            .await
            .map_err(|e| map_net_err(self.id(), e))?;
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
            .or_else(|| me.get("acct"))
            .and_then(|v| v.as_str())
            .unwrap_or(&account_id)
            .to_string();
        let display_name = me
            .get("display_name")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(&username)
            .to_string();
        let picture_url = me
            .get("avatar")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        Ok(AuthTokenDetails {
            account_id,
            name: display_name,
            username,
            picture_url,
            access_token,
            refresh_token: None,
            expires_in_secs: None,
            granted_scopes: SCOPES.iter().map(|s| s.to_string()).collect(),
            instance_url: Some(instance_base),
            metadata: json!({ "acct": me.get("acct") }),
        })
    }

    async fn post(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        post: &PostInput,
    ) -> Result<PublishOutcome, ProviderError> {
        initiate_mastodon_status(self, rt, ctx, post, None).await
    }

    async fn check_post_status(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        pending_data: &Value,
    ) -> Result<PublishOutcome, ProviderError> {
        let instance_base = pending_data
            .get("instance_base")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ProviderError::Fatal {
                provider: self.id(),
                message: "Missing instance_base in Mastodon pending_data".into(),
                raw_body: pending_data.to_string(),
            })?;
        let ids: Vec<String> = pending_data
            .get("pending_media_ids")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();

        let mut remaining = Vec::new();
        for mid in ids {
            let resp = rt
                .http
                .send(
                    HttpRequest::new(
                        HttpMethod::Get,
                        format!("{instance_base}/api/v1/media/{mid}"),
                    )
                    .bearer(&ctx.access_token),
                )
                .await
                .map_err(|e| map_net_err(self.id(), e))?;
            match resp.status {
                200 | 404 | 410 => {} // 200 ready; 404/410 may already be attached -> let idempotent finalize proceed
                206 => remaining.push(mid),
                422 => {
                    return Err(ProviderError::Fatal {
                        provider: self.id(),
                        message: format!("Mastodon media {mid} failed processing"),
                        raw_body: resp.text(),
                    });
                }
                s if s >= 400 => {
                    return Err(self.classify_error(s, &resp.text(), resp.retry_after_secs()));
                }
                _ => {}
            }
        }

        if remaining.is_empty() {
            Ok(PublishOutcome::Ready {
                pending_data: pending_data.clone(),
            })
        } else {
            let mut next = pending_data.clone();
            next["pending_media_ids"] = json!(remaining);
            Ok(PublishOutcome::Pending {
                pending_data: next,
                poll_after_secs: 4,
            })
        }
    }

    async fn finalize_post(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        pending_data: &Value,
    ) -> Result<PublishOutcome, ProviderError> {
        let instance_base = pending_data
            .get("instance_base")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ProviderError::Fatal {
                provider: self.id(),
                message: "Missing instance_base in Mastodon finalize_post".into(),
                raw_body: pending_data.to_string(),
            })?;
        let payload =
            pending_data
                .get("status_payload")
                .cloned()
                .ok_or_else(|| ProviderError::Fatal {
                    provider: self.id(),
                    message: "Missing status_payload in Mastodon finalize_post".into(),
                    raw_body: pending_data.to_string(),
                })?;
        let idem_key = pending_data
            .get("idempotency_key")
            .and_then(|v| v.as_str())
            .unwrap_or("postiz-mastodon");
        publish_status(self, rt, ctx, instance_base, payload, idem_key).await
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
        initiate_mastodon_status(self, rt, ctx, comment, Some(reply_to)).await
    }

    async fn post_analytics(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        post_id: &str,
    ) -> Result<Vec<AnalyticsSeries>, ProviderError> {
        let instance_base = resolve_instance_base(self.id(), rt, Some(ctx))?;
        // IMPORTANT: Send WITHOUT Authorization header so write-only tokens do not get 403!
        let resp = rt
            .http
            .send(HttpRequest::new(
                HttpMethod::Get,
                format!("{instance_base}/api/v1/statuses/{post_id}"),
            ))
            .await
            .map_err(|e| map_net_err(self.id(), e))?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let val = resp.json().unwrap_or_default();
        let today = chrono::DateTime::from_timestamp(rt.now_unix, 0)
            .map(|dt| dt.format("%Y-%m-%d").to_string())
            .unwrap_or_else(|| "1970-01-01".to_string());

        let metrics = [
            ("favourites_count", "Favorites"),
            ("reblogs_count", "Boosts"),
            ("replies_count", "Replies"),
            ("quotes_count", "Quotes"),
        ];
        Ok(metrics
            .iter()
            .map(|(k, label)| {
                let v = val.get(*k).and_then(|x| x.as_f64()).unwrap_or(0.0);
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
    use std::collections::{HashMap, VecDeque};
    use std::sync::Mutex;

    struct CaptureHttp {
        reqs: Mutex<Vec<HttpRequest>>,
        resps: Mutex<VecDeque<HttpResponse>>,
    }

    #[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
    #[cfg_attr(not(target_arch = "wasm32"), async_trait)]
    impl HttpClient for CaptureHttp {
        async fn send(&self, req: HttpRequest) -> Result<HttpResponse, AppError> {
            self.reqs.lock().unwrap().push(req);
            Ok(self.resps.lock().unwrap().pop_front().unwrap())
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

    #[tokio::test]
    async fn mastodon_sends_idempotency_key_and_public_analytics_omits_auth() {
        let http = CaptureHttp {
            reqs: Mutex::new(Vec::new()),
            resps: Mutex::new(VecDeque::from([
                HttpResponse {
                    status: 200,
                    headers: HashMap::new(),
                    body: json!({ "id": "st_55", "url": "https://mastodon.social/@bob/st_55" })
                        .to_string()
                        .into_bytes(),
                },
                HttpResponse {
                    status: 200,
                    headers: HashMap::new(),
                    body: json!({
                        "favourites_count": 12,
                        "reblogs_count": 4,
                        "replies_count": 2,
                        "quotes_count": 1
                    })
                    .to_string()
                    .into_bytes(),
                },
            ])),
        };
        let media = DummyMedia;
        let cfg = ClientConfig::default();
        let rt = ProviderRuntime {
            http: &http,
            media: &media,
            config: &cfg,
            now_unix: 1_700_000_000,
        };
        let ctx = IntegrationContext {
            integration_id: "m1".into(),
            account_id: "1".into(),
            profile_handle: "bob".into(),
            access_token: "secret-tok".into(),
            refresh_token: None,
            instance_url: Some("https://mastodon.social".into()),
            metadata: json!({}),
        };
        let post = PostInput {
            post_db_id: "db_1".into(),
            account_id: "1".into(),
            message: "Hello Fediverse!".into(),
            title: None,
            media: vec![],
            settings: json!({}),
            idempotency_key: Some("idem-xyz-123".into()),
        };

        let provider = MastodonProvider::default_instance();
        let out = provider.post(&rt, &ctx, &post).await.unwrap();
        assert!(matches!(out, PublishOutcome::Completed { post_id, .. } if post_id == "st_55"));

        let stats = provider.post_analytics(&rt, &ctx, "st_55").await.unwrap();
        assert_eq!(stats[0].total, 12.0);

        let reqs = http.reqs.lock().unwrap();
        assert!(reqs[0]
            .headers
            .iter()
            .any(|(k, v)| k == "Idempotency-Key" && v == "idem-xyz-123"));
        assert!(!reqs[1]
            .headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("authorization")));
    }

    #[test]
    fn mastodon_ssrf_blocks_private_hosts() {
        assert!(validate_instance_url("mastodon-custom", "https://127.0.0.1").is_err());
        assert!(validate_instance_url("mastodon-custom", "https://169.254.169.254").is_err());
        assert!(validate_instance_url("mastodon-custom", "http://mastodon.social").is_err());
        // H-2: Bracketed IPv6, CGNAT, IPv4-mapped IPv6, 0.0.0.0, trailing-dot localhost
        assert!(validate_instance_url("mastodon-custom", "https://[::1]/").is_err());
        assert!(validate_instance_url("mastodon-custom", "https://[fc00::1]/").is_err());
        assert!(validate_instance_url("mastodon-custom", "https://[fe80::1]/").is_err());
        assert!(
            validate_instance_url("mastodon-custom", "https://[::ffff:169.254.169.254]/").is_err()
        );
        assert!(validate_instance_url("mastodon-custom", "https://100.64.0.1/").is_err());
        assert!(validate_instance_url("mastodon-custom", "https://0.0.0.0/").is_err());
        assert!(validate_instance_url("mastodon-custom", "https://localhost./").is_err());
        assert_eq!(
            validate_instance_url("mastodon-custom", "https://fosstodon.org/").unwrap(),
            "https://fosstodon.org"
        );
    }
}
