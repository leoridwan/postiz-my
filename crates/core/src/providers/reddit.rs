//! Reddit OAuth2 API provider (`reddit`).
//!
//! Uses Basic-auth OAuth2 (`duration=permanent`) with mandatory custom `User-Agent`,
//! subreddit posting via `/api/submit`, S3 media lease upload (`/api/media/asset`),
//! fetch-only listing polling in `check_post_status` (NO WebSockets!), `/api/comment`,
//! and post score/ratio analytics (`/api/info`).

use crate::ports::{HttpMethod, HttpRequest, MultipartPart};
use crate::providers::{
    random_urlsafe, validate_against_capabilities, AnalyticsPoint, AnalyticsSeries, AuthKind,
    AuthTokenDetails, AuthUrlResponse, AuthenticateParams, Capabilities, EditorKind,
    IntegrationContext, MediaItem, MediaUploadMode, PostInput, ProviderError, ProviderRuntime,
    PublishOutcome, SocialProvider, ValidationIssue,
};
use async_trait::async_trait;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::{json, Value};

const OAUTH_API_BASE: &str = "https://oauth.reddit.com";
const AUTH_URL: &str = "https://www.reddit.com/api/v1/authorize";
const TOKEN_URL: &str = "https://www.reddit.com/api/v1/access_token";
const DEFAULT_USER_AGENT: &str = "rust:postiz-my:v0.1.0 (by /u/postiz_my)";
const PROVIDER_ID: &str = "reddit";
const MAX_MEDIA_BYTES: u64 = 50 * 1024 * 1024;

const SCOPES: &[&str] = &["read", "identity", "submit", "flair"];

pub struct RedditProvider;

fn map_net_err(err: crate::ports::AppError) -> ProviderError {
    ProviderError::Retryable {
        provider: PROVIDER_ID,
        message: err.to_string(),
        raw_body: String::new(),
    }
}

fn user_agent(rt: &ProviderRuntime<'_>) -> String {
    rt.config
        .extra
        .get("REDDIT_USER_AGENT")
        .or_else(|| rt.config.extra.get("user_agent"))
        .filter(|s| !s.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| DEFAULT_USER_AGENT.to_string())
}

fn basic_auth(id: &str, secret: &str) -> String {
    format!("Basic {}", STANDARD.encode(format!("{id}:{secret}")))
}

fn extract_xml_location(xml: &str) -> Option<String> {
    let start_tag = "<Location>";
    let end_tag = "</Location>";
    let s = xml.find(start_tag)? + start_tag.len();
    let e = xml[s..].find(end_tag)?;
    Some(xml[s..s + e].trim().to_string())
}

fn check_reddit_json_errors(
    provider: &RedditProvider,
    val: &Value,
    raw: &str,
) -> Result<(), ProviderError> {
    if let Some(errs) = val.pointer("/json/errors").and_then(|v| v.as_array()) {
        if let Some(first) = errs.first().and_then(|e| e.as_array()) {
            let code = first
                .first()
                .and_then(|v| v.as_str())
                .unwrap_or("REDDIT_ERROR");
            let msg = first.get(1).and_then(|v| v.as_str()).unwrap_or(code);
            if code == "RATELIMIT" {
                return Err(ProviderError::RateLimited {
                    provider: PROVIDER_ID,
                    message: format!("{code}: {msg}"),
                    retry_after_secs: Some(300),
                    raw_body: raw.to_string(),
                });
            }
            return Err(provider.classify_error(400, &format!("{code}: {msg}"), None));
        }
    }
    Ok(())
}

async fn upload_media_lease(
    provider: &RedditProvider,
    rt: &ProviderRuntime<'_>,
    ctx: &IntegrationContext,
    filename: &str,
    mime_type: &str,
    bytes: Vec<u8>,
) -> Result<String, ProviderError> {
    let ua = user_agent(rt);
    let lease_resp = rt
        .http
        .send(
            HttpRequest::new(
                HttpMethod::Post,
                format!("{OAUTH_API_BASE}/api/media/asset"),
            )
            .bearer(&ctx.access_token)
            .header("User-Agent", ua)
            .form(vec![
                ("filepath".into(), filename.to_string()),
                ("mimetype".into(), mime_type.to_string()),
            ]),
        )
        .await
        .map_err(map_net_err)?;
    if lease_resp.status >= 400 {
        return Err(provider.classify_error(
            lease_resp.status,
            &lease_resp.text(),
            lease_resp.retry_after_secs(),
        ));
    }
    let lease = lease_resp.json().unwrap_or_default();
    let raw_action = lease
        .pointer("/args/action")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ProviderError::Fatal {
            provider: PROVIDER_ID,
            message: "Reddit media lease response missing args.action".into(),
            raw_body: lease_resp.text(),
        })?;
    let action_url = if raw_action.starts_with("//") {
        format!("https:{raw_action}")
    } else {
        raw_action.to_string()
    };

    let mut parts = Vec::new();
    if let Some(fields) = lease.pointer("/args/fields").and_then(|v| v.as_array()) {
        for f in fields {
            if let (Some(k), Some(v)) = (
                f.get("name").and_then(|x| x.as_str()),
                f.get("value").and_then(|x| x.as_str()),
            ) {
                parts.push(MultipartPart {
                    name: k.to_string(),
                    filename: None,
                    content_type: None,
                    data: v.as_bytes().to_vec(),
                });
            }
        }
    }
    parts.push(MultipartPart {
        name: "file".into(),
        filename: Some(filename.to_string()),
        content_type: Some(mime_type.to_string()),
        data: bytes,
    });

    let s3_resp = rt
        .http
        .send(HttpRequest::new(HttpMethod::Post, action_url).multipart(parts))
        .await
        .map_err(map_net_err)?;
    let s3_text = s3_resp.text();
    if s3_resp.status >= 400 {
        return Err(provider.classify_error(s3_resp.status, &s3_text, s3_resp.retry_after_secs()));
    }
    extract_xml_location(&s3_text).ok_or_else(|| ProviderError::Fatal {
        provider: PROVIDER_ID,
        message: "Reddit S3 media upload response missing <Location>".into(),
        raw_body: s3_text,
    })
}

async fn upload_media_item(
    provider: &RedditProvider,
    rt: &ProviderRuntime<'_>,
    ctx: &IntegrationContext,
    item: &MediaItem,
) -> Result<String, ProviderError> {
    let bytes = rt.media.read_all_capped(item, MAX_MEDIA_BYTES).await?;
    let filename = if item.is_video() {
        "upload.mp4"
    } else if item.mime_type.contains("png") {
        "upload.png"
    } else {
        "upload.jpg"
    };
    upload_media_lease(provider, rt, ctx, filename, &item.mime_type, bytes).await
}

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl SocialProvider for RedditProvider {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            identifier: PROVIDER_ID,
            display_name: "Reddit",
            tier: "P0",
            category: "community",
            color: "#FF4500",
            auth_kind: AuthKind::OAuth2,
            editor: EditorKind::Markdown,
            media_upload_mode: MediaUploadMode::Multipart,
            env_client_id_var: Some("REDDIT_CLIENT_ID"),
            env_client_secret_var: Some("REDDIT_CLIENT_SECRET"),
            required_scopes: SCOPES,
            custom_fields: &[],
            requires_two_step_target: false,
            supports_multi_target_add: false,
            supports_token_refresh: true,
            requires_proactive_cron_refresh: false,
            supports_idempotency_key: false,
            supports_text_only: true,
            supports_images: true,
            max_images: 1,
            supports_video: true,
            max_videos: 1,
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
                "Requires a target subreddit in post settings and a title (<=300 chars).",
                "Reddit has no account-level daily analytics API; post score/ratio/comments are supported.",
                "Image/video submissions confirm asynchronously via user listing polling (no WebSockets).",
            ],
        }
    }

    fn validate_post(
        &self,
        post: &PostInput,
        comments: &[PostInput],
    ) -> Result<(), Vec<ValidationIssue>> {
        let mut issues = validate_against_capabilities(&self.capabilities(), post, comments);
        let sr = post
            .settings
            .get("subreddit")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if sr.trim().is_empty() {
            issues.push(ValidationIssue {
                field: "settings.subreddit".into(),
                message: "Reddit requires a target subreddit.".into(),
            });
        }
        let title = post
            .title
            .as_deref()
            .or_else(|| post.settings.get("title").and_then(|v| v.as_str()))
            .unwrap_or("");
        if title.trim().is_empty() {
            issues.push(ValidationIssue {
                field: "title".into(),
                message: "Reddit posts require a title (1-300 characters).".into(),
            });
        } else if title.chars().count() > 300 {
            issues.push(ValidationIssue {
                field: "title".into(),
                message: "Reddit title cannot exceed 300 characters.".into(),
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
            return ProviderError::RefreshNeeded {
                provider: PROVIDER_ID,
                message: format!("Reddit unauthorized (HTTP 401): {body}"),
                raw_body: body.to_string(),
            };
        }
        if status == 429 || body.contains("RATELIMIT") {
            return ProviderError::RateLimited {
                provider: PROVIDER_ID,
                message: format!("Reddit rate limit reached: {body}"),
                retry_after_secs: retry_after_header.or(Some(300)),
                raw_body: body.to_string(),
            };
        }
        if status >= 500 || body.contains("blocked by network security") {
            return ProviderError::Retryable {
                provider: PROVIDER_ID,
                message: format!("Reddit transient error (HTTP {status})"),
                raw_body: body.to_string(),
            };
        }
        ProviderError::Fatal {
            provider: PROVIDER_ID,
            message: format!("Reddit API error (HTTP {status}): {body}"),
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
            "{AUTH_URL}?client_id={}&response_type=code&state={}&redirect_uri={}&duration=permanent&scope={}",
            urlencoding::encode(&rt.config.client_id),
            urlencoding::encode(&state),
            urlencoding::encode(&rt.config.redirect_uri),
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
                message: "Missing REDDIT_CLIENT_SECRET configuration".into(),
                raw_body: String::new(),
            })?;
        let ua = user_agent(rt);
        let resp = rt
            .http
            .send(
                HttpRequest::new(HttpMethod::Post, TOKEN_URL)
                    .header("Authorization", basic_auth(&rt.config.client_id, secret))
                    .header("User-Agent", ua.clone())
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
        let tok = resp.json().unwrap_or_default();
        let access_token = tok
            .get("access_token")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: "Reddit token response missing access_token".into(),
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

        let me_resp = rt
            .http
            .send(
                HttpRequest::new(HttpMethod::Get, format!("{OAUTH_API_BASE}/api/v1/me"))
                    .bearer(&access_token)
                    .header("User-Agent", ua),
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
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let username = me
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or(&account_id)
            .to_string();
        let picture_url = me
            .get("icon_img")
            .and_then(|v| v.as_str())
            .map(|s| s.split('?').next().unwrap_or(s).to_string());

        Ok(AuthTokenDetails {
            account_id,
            name: format!("u/{username}"),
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
                message: "Missing REDDIT_CLIENT_SECRET configuration".into(),
                raw_body: String::new(),
            })?;
        let resp = rt
            .http
            .send(
                HttpRequest::new(HttpMethod::Post, TOKEN_URL)
                    .header("Authorization", basic_auth(&rt.config.client_id, secret))
                    .header("User-Agent", user_agent(rt))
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
                message: "Reddit refresh response missing access_token".into(),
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

    async fn post(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        post: &PostInput,
    ) -> Result<PublishOutcome, ProviderError> {
        let raw_sr = post
            .settings
            .get("subreddit")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let subreddit = raw_sr
            .trim()
            .trim_start_matches("r/")
            .trim_start_matches("/r/");
        if subreddit.is_empty() {
            return Err(ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: "Reddit requires a target subreddit in settings.".into(),
                raw_body: String::new(),
            });
        }
        let title = post
            .title
            .as_deref()
            .or_else(|| post.settings.get("title").and_then(|v| v.as_str()))
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("New Post")
            .trim()
            .to_string();

        let mut form = vec![
            ("api_type".into(), "json".into()),
            ("sr".into(), subreddit.to_string()),
            ("title".into(), title.clone()),
            ("resubmit".into(), "true".into()),
        ];
        if let Some(flair) = post.settings.get("flair_id").and_then(|v| v.as_str()) {
            if !flair.is_empty() {
                form.push(("flair_id".into(), flair.to_string()));
            }
        }

        if let Some(item) = post.media.first() {
            let s3_url = upload_media_item(self, rt, ctx, item).await?;
            if item.is_video() {
                form.push(("kind".into(), "video".into()));
                form.push(("url".into(), s3_url));
                if let Some(thumb_url) = item.thumbnail_url.as_deref().filter(|s| !s.is_empty()) {
                    if let Ok(t_resp) = rt
                        .http
                        .send(HttpRequest::new(HttpMethod::Get, thumb_url))
                        .await
                    {
                        if t_resp.status < 400 {
                            let ct = t_resp
                                .header("content-type")
                                .unwrap_or("image/jpeg")
                                .to_string();
                            if let Ok(poster_s3) =
                                upload_media_lease(self, rt, ctx, "poster.jpg", &ct, t_resp.body)
                                    .await
                            {
                                form.push(("video_poster_url".into(), poster_s3));
                            }
                        }
                    }
                }
            } else {
                form.push(("kind".into(), "image".into()));
                form.push(("url".into(), s3_url));
            }
        } else if let Some(link) = post
            .settings
            .get("url")
            .or_else(|| post.settings.get("link"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
        {
            form.push(("kind".into(), "link".into()));
            form.push(("url".into(), link.trim().to_string()));
        } else {
            form.push(("kind".into(), "self".into()));
            form.push(("text".into(), post.message.clone()));
        }

        let resp = rt
            .http
            .send(
                HttpRequest::new(HttpMethod::Post, format!("{OAUTH_API_BASE}/api/submit"))
                    .bearer(&ctx.access_token)
                    .header("User-Agent", user_agent(rt))
                    .form(form),
            )
            .await
            .map_err(map_net_err)?;
        let raw = resp.text();
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &raw, resp.retry_after_secs()));
        }
        let val: Value = serde_json::from_str(&raw).unwrap_or_default();
        check_reddit_json_errors(self, &val, &raw)?;

        if let Some(id) = val.pointer("/json/data/id").and_then(|v| v.as_str()) {
            let release_url = val
                .pointer("/json/data/url")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| format!("https://www.reddit.com/r/{subreddit}/comments/{id}/"));
            return Ok(PublishOutcome::Completed {
                post_id: id.to_string(),
                release_url,
            });
        }

        // Async media submit (Reddit returns websocket_url instead of id).
        // Confirm via fetch-only listing polling in check_post_status (no WebSockets!).
        Ok(PublishOutcome::Pending {
            pending_data: json!({
                "subreddit": subreddit,
                "title": title,
                "armed_at": rt.now_unix,
                "username": ctx.profile_handle.trim_start_matches("u/"),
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
        let username = pending_data
            .get("username")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(ctx.profile_handle.trim_start_matches("u/"));
        let subreddit = pending_data
            .get("subreddit")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let title = pending_data
            .get("title")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let armed_at = pending_data
            .get("armed_at")
            .and_then(|v| v.as_i64())
            .unwrap_or(0);

        let url = format!(
            "{OAUTH_API_BASE}/user/{}/submitted?limit=25&sort=new",
            urlencoding::encode(username)
        );
        let resp = rt
            .http
            .send(
                HttpRequest::new(HttpMethod::Get, url)
                    .bearer(&ctx.access_token)
                    .header("User-Agent", user_agent(rt)),
            )
            .await
            .map_err(map_net_err)?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let val = resp.json().unwrap_or_default();
        if let Some(children) = val.pointer("/data/children").and_then(|v| v.as_array()) {
            for child in children {
                let Some(d) = child.get("data") else {
                    continue;
                };
                let sr = d.get("subreddit").and_then(|v| v.as_str()).unwrap_or("");
                let t = d.get("title").and_then(|v| v.as_str()).unwrap_or("");
                let created = d.get("created_utc").and_then(|v| v.as_f64()).unwrap_or(0.0) as i64;
                if sr.eq_ignore_ascii_case(subreddit)
                    && t == title
                    && created >= armed_at.saturating_sub(60)
                {
                    let id = d
                        .get("id")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string();
                    let permalink = d
                        .get("permalink")
                        .and_then(|v| v.as_str())
                        .map(|p| format!("https://www.reddit.com{p}"))
                        .unwrap_or_else(|| {
                            format!("https://www.reddit.com/r/{subreddit}/comments/{id}/")
                        });
                    return Ok(PublishOutcome::Completed {
                        post_id: id,
                        release_url: permalink,
                    });
                }
            }
        }

        if rt.now_unix - armed_at > 180 {
            return Err(ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: "Timed out waiting for Reddit media post to appear in user submissions."
                    .into(),
                raw_body: pending_data.to_string(),
            });
        }

        Ok(PublishOutcome::Pending {
            pending_data: pending_data.clone(),
            poll_after_secs: 6,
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
        let thing_id = match last_comment_id {
            Some(cid) if cid.starts_with("t1_") => cid.to_string(),
            Some(cid) => format!("t1_{cid}"),
            None if parent_post_id.starts_with("t3_") => parent_post_id.to_string(),
            None => format!("t3_{parent_post_id}"),
        };
        let resp = rt
            .http
            .send(
                HttpRequest::new(HttpMethod::Post, format!("{OAUTH_API_BASE}/api/comment"))
                    .bearer(&ctx.access_token)
                    .header("User-Agent", user_agent(rt))
                    .form(vec![
                        ("api_type".into(), "json".into()),
                        ("thing_id".into(), thing_id),
                        ("text".into(), comment.message.clone()),
                    ]),
            )
            .await
            .map_err(map_net_err)?;
        let raw = resp.text();
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &raw, resp.retry_after_secs()));
        }
        let val: Value = serde_json::from_str(&raw).unwrap_or_default();
        check_reddit_json_errors(self, &val, &raw)?;
        let data = val.pointer("/json/data/things/0/data");
        let cid = data
            .and_then(|d| d.get("id").and_then(|v| v.as_str()))
            .unwrap_or(parent_post_id)
            .to_string();
        let release_url = data
            .and_then(|d| d.get("permalink").and_then(|v| v.as_str()))
            .map(|p| format!("https://www.reddit.com{p}"))
            .unwrap_or_else(|| format!("https://www.reddit.com/comments/{parent_post_id}/"));
        Ok(PublishOutcome::Completed {
            post_id: cid,
            release_url,
        })
    }

    async fn post_analytics(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        post_id: &str,
    ) -> Result<Vec<AnalyticsSeries>, ProviderError> {
        let full_id = if post_id.starts_with("t3_") {
            post_id.to_string()
        } else {
            format!("t3_{post_id}")
        };
        let url = format!(
            "{OAUTH_API_BASE}/api/info?id={}",
            urlencoding::encode(&full_id)
        );
        let resp = rt
            .http
            .send(
                HttpRequest::new(HttpMethod::Get, url)
                    .bearer(&ctx.access_token)
                    .header("User-Agent", user_agent(rt)),
            )
            .await
            .map_err(map_net_err)?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let val = resp.json().unwrap_or_default();
        let data = val
            .pointer("/data/children/0/data")
            .cloned()
            .unwrap_or_default();
        let today = chrono::DateTime::from_timestamp(rt.now_unix, 0)
            .map(|dt| dt.format("%Y-%m-%d").to_string())
            .unwrap_or_else(|| "1970-01-01".to_string());

        let metrics = [
            ("score", "Score"),
            ("num_comments", "Comments"),
            ("upvote_ratio", "Upvote Ratio"),
        ];
        Ok(metrics
            .iter()
            .map(|(k, label)| {
                let v = data.get(*k).and_then(|x| x.as_f64()).unwrap_or(0.0);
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
