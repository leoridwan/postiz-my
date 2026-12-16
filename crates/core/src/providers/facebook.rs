//! Facebook Pages provider — Meta Graph API v25.0.
//!
//! Supports 2-step Page selection (`list_targets`), text/link/multi-photo feed posts,
//! videos/reels, photo & video stories (async `check_post_status` + `finalize_post`),
//! comments/replies, and v25.0 insights (`page_total_media_view_unique` / `page_media_view`).

use crate::ports::{HttpMethod, HttpRequest};
use crate::providers::{
    random_urlsafe, validate_against_capabilities, AnalyticsPoint, AnalyticsSeries, AuthKind,
    AuthTokenDetails, AuthUrlResponse, AuthenticateParams, Capabilities, EditorKind,
    IntegrationContext, MediaUploadMode, PostInput, ProviderError, ProviderRuntime, PublishOutcome,
    SocialProvider, TargetOption, ValidationIssue,
};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::collections::HashSet;

const GRAPH_BASE: &str = "https://graph.facebook.com/v25.0";
const GRAPH_V27_BASE: &str = "https://graph.facebook.com/v27.0";
const AUTH_BASE: &str = "https://www.facebook.com/v25.0/dialog/oauth";
const PROVIDER_ID: &str = "facebook";

const SCOPES: &[&str] = &[
    "pages_show_list",
    "business_management",
    "pages_manage_posts",
    "pages_manage_engagement",
    "pages_read_engagement",
    "read_insights",
];

pub struct FacebookProvider;

fn map_net_err(err: crate::ports::AppError) -> ProviderError {
    ProviderError::Retryable {
        provider: PROVIDER_ID,
        message: err.to_string(),
        raw_body: String::new(),
    }
}

fn classify_meta_error(status: u16, body: &str, retry_after: Option<u64>) -> ProviderError {
    let parsed: Option<Value> = serde_json::from_str(body).ok();
    let err_obj = parsed.as_ref().and_then(|v| v.get("error"));
    let code = err_obj.and_then(|e| e.get("code")).and_then(|v| v.as_i64());
    let subcode = err_obj
        .and_then(|e| e.get("error_subcode"))
        .and_then(|v| v.as_i64());
    let message = err_obj
        .and_then(|e| e.get("message"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| format!("Facebook Graph API error (HTTP {status})"));

    // Disconnect conditions (checkpoint or lost Page role — refresh cannot fix)
    if matches!(subcode, Some(459) | Some(492)) {
        return ProviderError::Disconnect {
            provider: PROVIDER_ID,
            message,
            raw_body: body.to_string(),
        };
    }

    // Token / auth refresh needed
    if status == 401
        || matches!(code, Some(190))
        || matches!(subcode, Some(490) | Some(1404078))
        || body.contains("Error validating access token")
        || body.contains("REVOKED_ACCESS_TOKEN")
        || body.contains("must be granted before impersonating")
        || body.contains("Unpublished posts must be posted to a page as the page itself")
    {
        return ProviderError::RefreshNeeded {
            provider: PROVIDER_ID,
            message,
            raw_body: body.to_string(),
        };
    }

    // Rate limiting
    if status == 429
        || matches!(code, Some(4) | Some(17) | Some(32) | Some(613))
        || matches!(subcode, Some(1390008))
    {
        return ProviderError::RateLimited {
            provider: PROVIDER_ID,
            message,
            retry_after_secs: retry_after.or(Some(300)),
            raw_body: body.to_string(),
        };
    }

    // Transient server / Graph API errors
    if status >= 500
        || matches!(code, Some(1) | Some(2))
        || body.contains("Sorry, something went wrong")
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

fn push_page_targets(data: &Value, seen: &mut HashSet<String>, out: &mut Vec<TargetOption>) {
    if let Some(arr) = data.get("data").and_then(|v| v.as_array()) {
        for item in arr {
            let Some(id) = item.get("id").and_then(|v| v.as_str()) else {
                continue;
            };
            if !seen.insert(id.to_string()) {
                continue;
            }
            let name = item
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or(id)
                .to_string();
            let username = item
                .get("username")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            let picture_url = item
                .pointer("/picture/data/url")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            let access_token = item
                .get("access_token")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            out.push(TargetOption {
                id: id.to_string(),
                name,
                username,
                picture_url,
                access_token,
                metadata: json!({ "type": "facebook_page" }),
            });
        }
    }
}

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl SocialProvider for FacebookProvider {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            identifier: PROVIDER_ID,
            display_name: "Facebook Pages",
            tier: "P0",
            category: "social",
            color: "#1877F2",
            auth_kind: AuthKind::OAuth2,
            editor: EditorKind::Plain,
            media_upload_mode: MediaUploadMode::UrlPull,
            env_client_id_var: Some("FACEBOOK_APP_ID"),
            env_client_secret_var: Some("FACEBOOK_APP_SECRET"),
            required_scopes: SCOPES,
            custom_fields: &[],
            requires_two_step_target: true,
            supports_multi_target_add: true,
            supports_token_refresh: false,
            requires_proactive_cron_refresh: false,
            supports_idempotency_key: false,
            supports_text_only: true,
            supports_images: true,
            max_images: 10,
            supports_video: true,
            max_videos: 1,
            supports_mixed_media: false,
            supports_carousel: false,
            supports_stories: true,
            supports_threads_or_comments: true,
            supports_media_in_comments: true,
            supports_alt_text: false,
            supports_ai_disclosure: true,
            max_chars_text: 63_206,
            max_chars_with_media: 63_206,
            count_chars_as_graphemes: false,
            supports_account_analytics: true,
            account_analytics_days: &[7, 30, 90],
            supports_post_analytics: true,
            deprecated: false,
            caveats: &[
                "Publishes to Facebook Pages only (Meta discontinued personal profile APIs).",
                "Does not support mixing images and videos in a single feed post.",
                "Page Access Tokens do not expire unless revoked; reconnect manually if revoked.",
                "Facebook Stories do not expose post-level insights via Graph API.",
            ],
        }
    }

    fn validate_post(
        &self,
        post: &PostInput,
        comments: &[PostInput],
    ) -> Result<(), Vec<ValidationIssue>> {
        let mut issues = validate_against_capabilities(&self.capabilities(), post, comments);
        let is_story = post
            .settings
            .get("post_type")
            .and_then(|v| v.as_str())
            .map(|s| s.eq_ignore_ascii_case("story"))
            .unwrap_or(false);

        if is_story && post.media.is_empty() {
            issues.push(ValidationIssue {
                field: "media".into(),
                message: "Facebook Stories require at least one image or video.".into(),
            });
        }
        if !is_story && post.message.trim().is_empty() && post.media.is_empty() {
            issues.push(ValidationIssue {
                field: "content".into(),
                message: "Facebook feed posts require text or media.".into(),
            });
        }
        if let Some(link) = post.settings.get("link").and_then(|v| v.as_str()) {
            if link.contains("facebook.com") || link.contains("fb.com") {
                issues.push(ValidationIssue {
                    field: "settings.link".into(),
                    message: "Facebook rejects facebook.com/fb.com links in the link parameter."
                        .into(),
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
        classify_meta_error(status, body, retry_after_header)
    }

    async fn generate_auth_url(
        &self,
        rt: &ProviderRuntime<'_>,
    ) -> Result<AuthUrlResponse, ProviderError> {
        let state = random_urlsafe(24);
        let scopes = SCOPES.join(",");
        let url = format!(
            "{AUTH_BASE}?client_id={}&redirect_uri={}&state={}&scope={}&auth_type=rerequest",
            urlencoding::encode(&rt.config.client_id),
            urlencoding::encode(&rt.config.redirect_uri),
            urlencoding::encode(&state),
            urlencoding::encode(&scopes),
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
                message: "Missing FACEBOOK_APP_SECRET configuration".into(),
                raw_body: String::new(),
            })?;

        // 1. Exchange code for short-lived user token
        let token_url = format!(
            "{GRAPH_BASE}/oauth/access_token?client_id={}&client_secret={}&redirect_uri={}&code={}",
            urlencoding::encode(&rt.config.client_id),
            urlencoding::encode(secret),
            urlencoding::encode(&rt.config.redirect_uri),
            urlencoding::encode(&params.code),
        );
        let resp = rt
            .http
            .send(HttpRequest::new(HttpMethod::Get, token_url))
            .await
            .map_err(map_net_err)?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let short_json = resp.json().map_err(|e| ProviderError::Fatal {
            provider: PROVIDER_ID,
            message: format!("Invalid Facebook token JSON: {e}"),
            raw_body: resp.text(),
        })?;
        let short_token = short_json
            .get("access_token")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: "Facebook token response missing access_token".into(),
                raw_body: resp.text(),
            })?
            .to_string();

        // 2. Exchange short-lived token for long-lived (~60d) user token
        let ll_url = format!(
            "{GRAPH_BASE}/oauth/access_token?grant_type=fb_exchange_token&client_id={}&client_secret={}&fb_exchange_token={}",
            urlencoding::encode(&rt.config.client_id),
            urlencoding::encode(secret),
            urlencoding::encode(&short_token),
        );
        let ll_resp = rt
            .http
            .send(HttpRequest::new(HttpMethod::Get, ll_url))
            .await
            .map_err(map_net_err)?;
        if ll_resp.status >= 400 {
            return Err(self.classify_error(
                ll_resp.status,
                &ll_resp.text(),
                ll_resp.retry_after_secs(),
            ));
        }
        let ll_json = ll_resp.json().unwrap_or(short_json);
        let user_token = ll_json
            .get("access_token")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or(short_token);
        let expires_in = ll_json.get("expires_in").and_then(|v| v.as_i64());

        // 3. Fetch user identity (used before 2-step Page picker)
        let me_url = format!(
            "{GRAPH_BASE}/me?fields=id,name,picture.type(large)&access_token={}",
            urlencoding::encode(&user_token)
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
        let me = me_resp.json().map_err(|e| ProviderError::Fatal {
            provider: PROVIDER_ID,
            message: format!("Invalid Facebook /me JSON: {e}"),
            raw_body: me_resp.text(),
        })?;

        let account_id = me
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let name = me
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("Facebook User")
            .to_string();
        let picture_url = me
            .pointer("/picture/data/url")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        Ok(AuthTokenDetails {
            account_id,
            name: name.clone(),
            username: name,
            picture_url,
            access_token: user_token,
            refresh_token: None,
            expires_in_secs: expires_in,
            granted_scopes: SCOPES.iter().map(|s| s.to_string()).collect(),
            instance_url: None,
            metadata: json!({ "requires_page_selection": true }),
        })
    }

    async fn list_targets(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
    ) -> Result<Vec<TargetOption>, ProviderError> {
        let mut seen = HashSet::new();
        let mut targets = Vec::new();
        let tok = urlencoding::encode(&ctx.access_token);

        // Primary: /me/accounts
        let acc_url = format!(
            "{GRAPH_BASE}/me/accounts?fields=id,username,name,access_token,picture.type(large)&limit=100&access_token={tok}"
        );
        let resp = rt
            .http
            .send(HttpRequest::new(HttpMethod::Get, acc_url))
            .await
            .map_err(map_net_err)?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        if let Ok(val) = resp.json() {
            push_page_targets(&val, &mut seen, &mut targets);
        }

        // Business Manager fallback: /me/businesses -> owned_pages & client_pages
        let biz_url = format!("{GRAPH_BASE}/me/businesses?fields=id&limit=50&access_token={tok}");
        if let Ok(biz_resp) = rt
            .http
            .send(HttpRequest::new(HttpMethod::Get, biz_url))
            .await
        {
            if biz_resp.status < 400 {
                if let Ok(biz_json) = biz_resp.json() {
                    if let Some(businesses) = biz_json.get("data").and_then(|v| v.as_array()) {
                        for biz in businesses {
                            if let Some(biz_id) = biz.get("id").and_then(|v| v.as_str()) {
                                for edge in ["owned_pages", "client_pages"] {
                                    let edge_url = format!(
                                        "{GRAPH_BASE}/{biz_id}/{edge}?fields=id,username,name,access_token,picture.type(large)&limit=100&access_token={tok}"
                                    );
                                    if let Ok(r) = rt
                                        .http
                                        .send(HttpRequest::new(HttpMethod::Get, edge_url))
                                        .await
                                    {
                                        if r.status < 400 {
                                            if let Ok(v) = r.json() {
                                                push_page_targets(&v, &mut seen, &mut targets);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        Ok(targets)
    }

    async fn post(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        post: &PostInput,
    ) -> Result<PublishOutcome, ProviderError> {
        let page_id = &ctx.account_id;
        let tok = urlencoding::encode(&ctx.access_token);
        let is_ai = post
            .settings
            .get("is_ai_generated")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let is_story = post
            .settings
            .get("post_type")
            .and_then(|v| v.as_str())
            .map(|s| s.eq_ignore_ascii_case("story"))
            .unwrap_or(false);

        // --- Story Flow ---
        if is_story {
            let item = post.media.first().ok_or_else(|| ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: "Facebook Story requires a photo or video.".into(),
                raw_body: String::new(),
            })?;
            let public_url = rt.media.public_https_url(item)?;

            if item.is_video() {
                // Phase 1: start upload session
                let start_url = format!(
                    "{GRAPH_BASE}/{page_id}/video_stories?upload_phase=start&access_token={tok}"
                );
                let start_resp = rt
                    .http
                    .send(HttpRequest::new(HttpMethod::Post, start_url))
                    .await
                    .map_err(map_net_err)?;
                if start_resp.status >= 400 {
                    return Err(self.classify_error(
                        start_resp.status,
                        &start_resp.text(),
                        start_resp.retry_after_secs(),
                    ));
                }
                let start_json = start_resp.json().map_err(|e| ProviderError::Fatal {
                    provider: PROVIDER_ID,
                    message: format!("Invalid video_stories start JSON: {e}"),
                    raw_body: start_resp.text(),
                })?;
                let video_id = start_json
                    .get("video_id")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| ProviderError::Fatal {
                        provider: PROVIDER_ID,
                        message: "Missing video_id from video_stories start".into(),
                        raw_body: start_resp.text(),
                    })?
                    .to_string();
                let upload_url = start_json
                    .get("upload_url")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| ProviderError::Fatal {
                        provider: PROVIDER_ID,
                        message: "Missing upload_url from video_stories start".into(),
                        raw_body: start_resp.text(),
                    })?
                    .to_string();

                // Phase 2: URL-pull transfer to rupload upload_url
                let upload_req = HttpRequest::new(HttpMethod::Post, upload_url)
                    .header("Authorization", format!("OAuth {}", ctx.access_token))
                    .header("file_url", public_url);
                let up_resp = rt.http.send(upload_req).await.map_err(map_net_err)?;
                if up_resp.status >= 400 {
                    return Err(self.classify_error(
                        up_resp.status,
                        &up_resp.text(),
                        up_resp.retry_after_secs(),
                    ));
                }

                return Ok(PublishOutcome::Pending {
                    pending_data: json!({
                        "kind": "video_story",
                        "page_id": page_id,
                        "video_id": video_id,
                        "is_ai_generated": is_ai,
                    }),
                    poll_after_secs: 5,
                });
            }

            // Photo Story: upload unpublished photo -> publish photo_story
            let photo_url = format!("{GRAPH_BASE}/{page_id}/photos?access_token={tok}");
            let photo_resp = rt
                .http
                .send(
                    HttpRequest::new(HttpMethod::Post, photo_url)
                        .json(json!({ "url": public_url, "published": false })),
                )
                .await
                .map_err(map_net_err)?;
            if photo_resp.status >= 400 {
                return Err(self.classify_error(
                    photo_resp.status,
                    &photo_resp.text(),
                    photo_resp.retry_after_secs(),
                ));
            }
            let photo_id = photo_resp
                .json()
                .ok()
                .and_then(|v| v.get("id").and_then(|x| x.as_str()).map(|s| s.to_string()))
                .ok_or_else(|| ProviderError::Fatal {
                    provider: PROVIDER_ID,
                    message: "Missing photo id for Facebook Photo Story".into(),
                    raw_body: photo_resp.text(),
                })?;

            let mut story_url = format!(
                "{GRAPH_BASE}/{page_id}/photo_stories?photo_id={}&access_token={tok}",
                urlencoding::encode(&photo_id)
            );
            if is_ai {
                story_url.push_str("&is_ai_generated=true");
            }
            let story_resp = rt
                .http
                .send(HttpRequest::new(HttpMethod::Post, story_url))
                .await
                .map_err(map_net_err)?;
            if story_resp.status >= 400 {
                return Err(self.classify_error(
                    story_resp.status,
                    &story_resp.text(),
                    story_resp.retry_after_secs(),
                ));
            }
            let post_id = story_resp
                .json()
                .ok()
                .and_then(|v| {
                    v.get("post_id")
                        .or_else(|| v.get("id"))
                        .and_then(|x| x.as_str())
                        .map(|s| s.to_string())
                })
                .unwrap_or(photo_id);

            return Ok(PublishOutcome::Completed {
                release_url: format!("https://www.facebook.com/stories/{page_id}/{post_id}"),
                post_id,
            });
        }

        // --- Video / Reel Feed Post ---
        if let Some(video) = post.media.iter().find(|m| m.is_video()) {
            let file_url = rt.media.public_https_url(video)?;
            let mut body = json!({
                "file_url": file_url,
                "description": post.message,
                "published": true,
            });
            if let Some(title) = post
                .title
                .as_deref()
                .or_else(|| post.settings.get("title").and_then(|v| v.as_str()))
            {
                if !title.is_empty() {
                    body["title"] = json!(title);
                }
            }
            let vid_url =
                format!("{GRAPH_BASE}/{page_id}/videos?access_token={tok}&fields=id,permalink_url");
            let resp = rt
                .http
                .send(HttpRequest::new(HttpMethod::Post, vid_url).json(body))
                .await
                .map_err(map_net_err)?;
            if resp.status >= 400 {
                return Err(self.classify_error(
                    resp.status,
                    &resp.text(),
                    resp.retry_after_secs(),
                ));
            }
            let val = resp.json().map_err(|e| ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: format!("Invalid Facebook video response: {e}"),
                raw_body: resp.text(),
            })?;
            let vid_id = val
                .get("id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| ProviderError::Fatal {
                    provider: PROVIDER_ID,
                    message: "Missing id from Facebook /videos response".into(),
                    raw_body: resp.text(),
                })?
                .to_string();
            let release_url = val
                .get("permalink_url")
                .and_then(|v| v.as_str())
                .map(|p| {
                    if p.starts_with("http") {
                        p.to_string()
                    } else {
                        format!("https://www.facebook.com{p}")
                    }
                })
                .unwrap_or_else(|| format!("https://www.facebook.com/reel/{vid_id}"));

            return Ok(PublishOutcome::Completed {
                post_id: vid_id,
                release_url,
            });
        }

        // --- Text / Link / Multi-Photo Feed Post ---
        let mut attached_media = Vec::new();
        for img in post.media.iter().filter(|m| m.is_image()) {
            let public_url = rt.media.public_https_url(img)?;
            let photo_url = format!("{GRAPH_BASE}/{page_id}/photos?access_token={tok}");
            let photo_resp = rt
                .http
                .send(
                    HttpRequest::new(HttpMethod::Post, photo_url)
                        .json(json!({ "url": public_url, "published": false })),
                )
                .await
                .map_err(map_net_err)?;
            if photo_resp.status >= 400 {
                return Err(self.classify_error(
                    photo_resp.status,
                    &photo_resp.text(),
                    photo_resp.retry_after_secs(),
                ));
            }
            let photo_id = photo_resp
                .json()
                .ok()
                .and_then(|v| v.get("id").and_then(|x| x.as_str()).map(|s| s.to_string()))
                .ok_or_else(|| ProviderError::Fatal {
                    provider: PROVIDER_ID,
                    message: "Facebook photo upload missing id".into(),
                    raw_body: photo_resp.text(),
                })?;
            attached_media.push(json!({ "media_fbid": photo_id }));
        }

        let mut feed_body = json!({
            "message": post.message,
            "published": true,
        });
        if !attached_media.is_empty() {
            feed_body["attached_media"] = json!(attached_media);
        } else {
            if let Some(link) = post.settings.get("link").and_then(|v| v.as_str()) {
                if !link.trim().is_empty() {
                    feed_body["link"] = json!(link.trim());
                }
            }
            if let Some(preset) = post
                .settings
                .get("text_format_preset_id")
                .and_then(|v| v.as_str())
            {
                if !preset.is_empty() && post.message.chars().count() <= 130 {
                    feed_body["text_format_preset_id"] = json!(preset);
                }
            }
        }

        let feed_url =
            format!("{GRAPH_BASE}/{page_id}/feed?access_token={tok}&fields=id,permalink_url");
        let resp = rt
            .http
            .send(HttpRequest::new(HttpMethod::Post, feed_url).json(feed_body))
            .await
            .map_err(map_net_err)?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let val = resp.json().map_err(|e| ProviderError::Fatal {
            provider: PROVIDER_ID,
            message: format!("Invalid Facebook /feed JSON: {e}"),
            raw_body: resp.text(),
        })?;
        let post_id = val
            .get("id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: "Missing id from Facebook /feed response".into(),
                raw_body: resp.text(),
            })?
            .to_string();
        let release_url = val
            .get("permalink_url")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("https://www.facebook.com/{post_id}"));

        // Best-effort v27.0 AI disclosure label (never fail live post)
        if is_ai {
            let ai_url = format!("{GRAPH_V27_BASE}/{post_id}?access_token={tok}");
            let _ = rt
                .http
                .send(
                    HttpRequest::new(HttpMethod::Post, ai_url)
                        .json(json!({ "is_ai_generated": true })),
                )
                .await;
        }

        Ok(PublishOutcome::Completed {
            post_id,
            release_url,
        })
    }

    async fn check_post_status(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        pending_data: &Value,
    ) -> Result<PublishOutcome, ProviderError> {
        let video_id = pending_data
            .get("video_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: "Missing video_id in pending_data".into(),
                raw_body: pending_data.to_string(),
            })?;
        let tok = urlencoding::encode(&ctx.access_token);
        let url = format!("{GRAPH_BASE}/{video_id}?fields=status&access_token={tok}");
        let resp = rt
            .http
            .send(HttpRequest::new(HttpMethod::Get, url))
            .await
            .map_err(map_net_err)?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let val = resp.json().unwrap_or_default();
        let status_str = val
            .pointer("/status/video_status")
            .and_then(|v| v.as_str())
            .unwrap_or("processing");

        match status_str {
            "upload_complete" | "ready" => Ok(PublishOutcome::Ready {
                pending_data: pending_data.clone(),
            }),
            "error" | "expired" => Err(ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: format!("Facebook video story processing failed: {status_str}"),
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
        let page_id = pending_data
            .get("page_id")
            .and_then(|v| v.as_str())
            .unwrap_or(&ctx.account_id);
        let video_id = pending_data
            .get("video_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: "Missing video_id in finalize_post".into(),
                raw_body: pending_data.to_string(),
            })?;
        let tok = urlencoding::encode(&ctx.access_token);
        let url = format!(
            "{GRAPH_BASE}/{page_id}/video_stories?upload_phase=finish&video_id={}&access_token={tok}",
            urlencoding::encode(video_id)
        );
        let resp = rt
            .http
            .send(HttpRequest::new(HttpMethod::Post, url))
            .await
            .map_err(map_net_err)?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let post_id = resp
            .json()
            .ok()
            .and_then(|v| {
                v.get("post_id")
                    .or_else(|| v.get("id"))
                    .and_then(|x| x.as_str())
                    .map(|s| s.to_string())
            })
            .unwrap_or_else(|| video_id.to_string());

        Ok(PublishOutcome::Completed {
            release_url: format!("https://www.facebook.com/stories/{page_id}/{post_id}"),
            post_id,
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
        let target_id = last_comment_id.unwrap_or(parent_post_id);
        let tok = urlencoding::encode(&ctx.access_token);
        let mut body = json!({ "message": comment.message });
        if let Some(first_img) = comment.media.iter().find(|m| m.is_image()) {
            let public_url = rt.media.public_https_url(first_img)?;
            body["attachment_url"] = json!(public_url);
        }
        let url =
            format!("{GRAPH_BASE}/{target_id}/comments?access_token={tok}&fields=id,permalink_url");
        let resp = rt
            .http
            .send(HttpRequest::new(HttpMethod::Post, url).json(body))
            .await
            .map_err(map_net_err)?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let val = resp.json().unwrap_or_default();
        let comment_id = val
            .get("id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: "Facebook comment response missing id".into(),
                raw_body: resp.text(),
            })?
            .to_string();
        let release_url = val
            .get("permalink_url")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("https://www.facebook.com/{comment_id}"));
        Ok(PublishOutcome::Completed {
            post_id: comment_id,
            release_url,
        })
    }

    async fn analytics(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        days: u16,
    ) -> Result<Vec<AnalyticsSeries>, ProviderError> {
        let clamped_days = days.clamp(1, 90) as i64;
        let until = rt.now_unix;
        let since = until - clamped_days * 86_400;
        let tok = urlencoding::encode(&ctx.access_token);
        let metrics =
            "page_total_media_view_unique,page_media_view,page_post_engagements,page_daily_follows";
        let url = format!(
            "{GRAPH_BASE}/{}/insights?metric={metrics}&period=day&since={since}&until={until}&access_token={tok}",
            ctx.account_id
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
        let mut series = Vec::new();
        if let Some(items) = val.get("data").and_then(|v| v.as_array()) {
            for metric in items {
                let key = metric
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("metric");
                let label = match key {
                    "page_total_media_view_unique" => "Unique Media Views",
                    "page_media_view" => "Total Media Views",
                    "page_post_engagements" => "Post Engagements",
                    "page_daily_follows" => "Daily Follows",
                    other => other,
                };
                let mut points = Vec::new();
                let mut total = 0.0;
                if let Some(values) = metric.get("values").and_then(|v| v.as_array()) {
                    for pt in values {
                        let date = pt
                            .get("end_time")
                            .and_then(|v| v.as_str())
                            .map(|s| s.chars().take(10).collect::<String>())
                            .unwrap_or_default();
                        let v = pt.get("value").and_then(|x| x.as_f64()).unwrap_or(0.0);
                        total += v;
                        points.push(AnalyticsPoint { date, value: v });
                    }
                }
                series.push(AnalyticsSeries {
                    label: label.to_string(),
                    metric_key: key.to_string(),
                    total,
                    points,
                });
            }
        }
        Ok(series)
    }

    async fn post_analytics(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        post_id: &str,
    ) -> Result<Vec<AnalyticsSeries>, ProviderError> {
        let tok = urlencoding::encode(&ctx.access_token);
        let url = if post_id.contains('_') {
            format!(
                "{GRAPH_BASE}/{post_id}/insights?metric=post_total_media_view_unique,post_reactions_by_type_total,post_clicks&access_token={tok}"
            )
        } else {
            format!(
                "{GRAPH_BASE}/{post_id}/video_insights?metric=total_video_views,fb_reels_total_plays,total_video_reactions_by_type_total&access_token={tok}"
            )
        };
        let resp = rt
            .http
            .send(HttpRequest::new(HttpMethod::Get, url))
            .await
            .map_err(map_net_err)?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let val = resp.json().unwrap_or_default();
        let today = chrono::DateTime::from_timestamp(rt.now_unix, 0)
            .map(|dt| dt.format("%Y-%m-%d").to_string())
            .unwrap_or_else(|| "1970-01-01".to_string());
        let mut out = Vec::new();
        if let Some(items) = val.get("data").and_then(|v| v.as_array()) {
            for item in items {
                let key = item
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("metric");
                let raw_val = item
                    .pointer("/values/0/value")
                    .cloned()
                    .unwrap_or(Value::Null);
                let total = match raw_val {
                    Value::Number(n) => n.as_f64().unwrap_or(0.0),
                    Value::Object(map) => map.values().filter_map(|v| v.as_f64()).sum(),
                    _ => 0.0,
                };
                out.push(AnalyticsSeries {
                    label: key.replace('_', " "),
                    metric_key: key.to_string(),
                    total,
                    points: vec![AnalyticsPoint {
                        date: today.clone(),
                        value: total,
                    }],
                });
            }
        }
        Ok(out)
    }
}
