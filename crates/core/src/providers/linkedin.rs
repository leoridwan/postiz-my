//! LinkedIn Personal (`linkedin`) & Organization Pages (`linkedin-page`).
//!
//! Uses LinkedIn REST API (`LinkedIn-Version: 202611`, `X-Restli-Protocol-Version: 2.0.0`),
//! Little Text escaping preserving `@[Name](urn:li:...)` mentions, images/videos (chunked)
//! /documents upload, `/rest/posts` reading `x-restli-id` header, text-only first comments,
//! and honest org-only analytics (`supports_account_analytics: false` on personal).

use crate::ports::{HttpMethod, HttpRequest};
use crate::providers::{
    random_urlsafe, validate_against_capabilities, AnalyticsPoint, AnalyticsSeries, AuthKind,
    AuthTokenDetails, AuthUrlResponse, AuthenticateParams, Capabilities, EditorKind,
    IntegrationContext, MediaItem, MediaUploadMode, PostInput, ProviderError, ProviderRuntime,
    PublishOutcome, SocialProvider, TargetOption, ValidationIssue,
};
use async_trait::async_trait;
use serde_json::{json, Value};

const API_BASE: &str = "https://api.linkedin.com";
const AUTH_URL: &str = "https://www.linkedin.com/oauth/v2/authorization";
const TOKEN_URL: &str = "https://www.linkedin.com/oauth/v2/accessToken";
const LINKEDIN_VERSION: &str = "202611";
const RESTLI_PROTOCOL_VERSION: &str = "2.0.0";

const PERSONAL_SCOPES: &[&str] = &["openid", "profile", "w_member_social"];
const PAGE_SCOPES: &[&str] = &[
    "openid",
    "profile",
    "rw_organization_admin",
    "w_organization_social",
    "r_organization_social",
];

pub struct LinkedInPersonalProvider;
pub struct LinkedInPageProvider;

fn map_net_err(provider: &'static str, err: crate::ports::AppError) -> ProviderError {
    ProviderError::Retryable {
        provider,
        message: err.to_string(),
        raw_body: String::new(),
    }
}

fn rest_req(method: HttpMethod, path: &str, token: &str) -> HttpRequest {
    HttpRequest::new(method, format!("{API_BASE}{path}"))
        .bearer(token)
        .header("LinkedIn-Version", LINKEDIN_VERSION)
        .header("X-Restli-Protocol-Version", RESTLI_PROTOCOL_VERSION)
}

/// Escapes LinkedIn Little Text reserved characters (`\ < > # ~ _ | [ ] * ( ) { } @`)
/// while preserving valid `@[Display Name](urn:li:...)` mention tokens intact.
pub fn escape_little_text(input: &str) -> String {
    const RESERVED: &[char] = &[
        '\\', '<', '>', '#', '~', '_', '|', '[', ']', '*', '(', ')', '{', '}', '@',
    ];
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len() + 16);
    let mut i = 0;

    while i < bytes.len() {
        // Detect `@[...](urn:li:...)` mention token and copy verbatim
        if bytes[i] == b'@' && i + 1 < bytes.len() && bytes[i + 1] == b'[' {
            if let Some(close_bracket_rel) = input[i + 2..].find("](urn:li:") {
                let urn_start = i + 2 + close_bracket_rel + 2; // points at "urn:li:"
                if let Some(close_paren_rel) = input[urn_start..].find(')') {
                    let end = urn_start + close_paren_rel + 1;
                    out.push_str(&input[i..end]);
                    i = end;
                    continue;
                }
            }
        }

        let ch = input[i..].chars().next().unwrap();
        if RESERVED.contains(&ch) {
            out.push('\\');
        }
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

fn classify_linkedin_error(
    provider: &'static str,
    status: u16,
    body: &str,
    retry_after: Option<u64>,
) -> ProviderError {
    let message = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| {
            v.get("message")
                .or_else(|| v.get("error_description"))
                .and_then(|s| s.as_str())
                .map(|s| s.to_string())
        })
        .unwrap_or_else(|| format!("LinkedIn API error (HTTP {status})"));

    if status == 401
        || body.contains("REVOKED_ACCESS_TOKEN")
        || body.contains("EXPIRED_ACCESS_TOKEN")
    {
        return ProviderError::RefreshNeeded {
            provider,
            message,
            raw_body: body.to_string(),
        };
    }

    if status == 429 {
        return ProviderError::RateLimited {
            provider,
            message,
            retry_after_secs: retry_after.or(Some(300)),
            raw_body: body.to_string(),
        };
    }

    if status >= 500
        || body.contains("Service Unavailable")
        || body.contains("Unable to obtain activity")
        || body.contains("resource is forbidden")
    {
        return ProviderError::Retryable {
            provider,
            message,
            raw_body: body.to_string(),
        };
    }

    ProviderError::Fatal {
        provider,
        message,
        raw_body: body.to_string(),
    }
}

fn author_urn(is_page: bool, account_id: &str) -> String {
    if account_id.starts_with("urn:li:") {
        account_id.to_string()
    } else if is_page {
        format!("urn:li:organization:{account_id}")
    } else {
        format!("urn:li:person:{account_id}")
    }
}

async fn upload_single_image_or_doc(
    provider: &'static str,
    rt: &ProviderRuntime<'_>,
    ctx: &IntegrationContext,
    owner_urn: &str,
    item: &MediaItem,
    is_document: bool,
) -> Result<String, ProviderError> {
    let endpoint = if is_document {
        "/rest/documents?action=initializeUpload"
    } else {
        "/rest/images?action=initializeUpload"
    };
    let init_req = rest_req(HttpMethod::Post, endpoint, &ctx.access_token).json(json!({
        "initializeUploadRequest": {
            "owner": owner_urn,
        }
    }));
    let init_resp = rt
        .http
        .send(init_req)
        .await
        .map_err(|e| map_net_err(provider, e))?;
    if init_resp.status >= 400 {
        return Err(classify_linkedin_error(
            provider,
            init_resp.status,
            &init_resp.text(),
            init_resp.retry_after_secs(),
        ));
    }
    let val = init_resp.json().map_err(|e| ProviderError::Fatal {
        provider,
        message: format!("Invalid LinkedIn upload init JSON: {e}"),
        raw_body: init_resp.text(),
    })?;
    let upload_url = val
        .pointer("/value/uploadUrl")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ProviderError::Fatal {
            provider,
            message: "LinkedIn initializeUpload missing uploadUrl".into(),
            raw_body: init_resp.text(),
        })?;
    let asset_urn = val
        .pointer(if is_document {
            "/value/document"
        } else {
            "/value/image"
        })
        .and_then(|v| v.as_str())
        .ok_or_else(|| ProviderError::Fatal {
            provider,
            message: "LinkedIn initializeUpload missing asset URN".into(),
            raw_body: init_resp.text(),
        })?
        .to_string();

    // Single-shot PUT (images/docs must NOT be chunked)
    let max_bytes = if is_document {
        50 * 1024 * 1024
    } else {
        25 * 1024 * 1024
    };
    let bytes = rt.media.read_all_capped(item, max_bytes).await?;
    let put_req = HttpRequest::new(HttpMethod::Put, upload_url)
        .bearer(&ctx.access_token)
        .header("Content-Type", item.mime_type.clone())
        .bytes(bytes);
    let put_resp = rt
        .http
        .send(put_req)
        .await
        .map_err(|e| map_net_err(provider, e))?;
    if put_resp.status >= 400 {
        return Err(classify_linkedin_error(
            provider,
            put_resp.status,
            &put_resp.text(),
            put_resp.retry_after_secs(),
        ));
    }
    Ok(asset_urn)
}

async fn upload_video_chunked(
    provider: &'static str,
    rt: &ProviderRuntime<'_>,
    ctx: &IntegrationContext,
    owner_urn: &str,
    item: &MediaItem,
) -> Result<String, ProviderError> {
    let total_bytes = rt.media.size_bytes(item).await?;
    let init_req = rest_req(
        HttpMethod::Post,
        "/rest/videos?action=initializeUpload",
        &ctx.access_token,
    )
    .json(json!({
        "initializeUploadRequest": {
            "owner": owner_urn,
            "fileSizeBytes": total_bytes,
            "uploadCaptions": false,
            "uploadThumbnail": false,
        }
    }));
    let init_resp = rt
        .http
        .send(init_req)
        .await
        .map_err(|e| map_net_err(provider, e))?;
    if init_resp.status >= 400 {
        return Err(classify_linkedin_error(
            provider,
            init_resp.status,
            &init_resp.text(),
            init_resp.retry_after_secs(),
        ));
    }
    let val = init_resp.json().map_err(|e| ProviderError::Fatal {
        provider,
        message: format!("Invalid LinkedIn video init JSON: {e}"),
        raw_body: init_resp.text(),
    })?;
    let video_urn = val
        .pointer("/value/video")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ProviderError::Fatal {
            provider,
            message: "LinkedIn video initializeUpload missing video URN".into(),
            raw_body: init_resp.text(),
        })?
        .to_string();
    let upload_token = val
        .pointer("/value/uploadToken")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let instructions = val
        .pointer("/value/uploadInstructions")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    let mut etags = Vec::with_capacity(instructions.len());
    for part in instructions {
        let upload_url = part
            .get("uploadUrl")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ProviderError::Fatal {
                provider,
                message: "Missing uploadUrl in LinkedIn uploadInstructions".into(),
                raw_body: part.to_string(),
            })?;
        let first_byte = part.get("firstByte").and_then(|v| v.as_u64()).unwrap_or(0);
        let last_byte = part
            .get("lastByte")
            .and_then(|v| v.as_u64())
            .unwrap_or(total_bytes.saturating_sub(1))
            .min(total_bytes.saturating_sub(1));
        let chunk = rt.media.read_range(item, first_byte, last_byte).await?;
        let put_req = HttpRequest::new(HttpMethod::Put, upload_url)
            .header("Content-Type", "application/octet-stream")
            .bytes(chunk);
        let put_resp = rt
            .http
            .send(put_req)
            .await
            .map_err(|e| map_net_err(provider, e))?;
        if put_resp.status >= 400 {
            return Err(classify_linkedin_error(
                provider,
                put_resp.status,
                &put_resp.text(),
                put_resp.retry_after_secs(),
            ));
        }
        let etag = put_resp
            .header("etag")
            .unwrap_or("")
            .trim_matches('"')
            .to_string();
        etags.push(etag);
    }

    // Finalize video upload
    let fin_req = rest_req(
        HttpMethod::Post,
        "/rest/videos?action=finalizeUpload",
        &ctx.access_token,
    )
    .json(json!({
        "finalizeUploadRequest": {
            "video": video_urn,
            "uploadToken": upload_token,
            "uploadedPartIds": etags,
        }
    }));
    let fin_resp = rt
        .http
        .send(fin_req)
        .await
        .map_err(|e| map_net_err(provider, e))?;
    if fin_resp.status >= 400 {
        return Err(classify_linkedin_error(
            provider,
            fin_resp.status,
            &fin_resp.text(),
            fin_resp.retry_after_secs(),
        ));
    }

    Ok(video_urn)
}

async fn publish_rest_post(
    provider: &'static str,
    rt: &ProviderRuntime<'_>,
    ctx: &IntegrationContext,
    payload: Value,
) -> Result<PublishOutcome, ProviderError> {
    let req = rest_req(HttpMethod::Post, "/rest/posts", &ctx.access_token).json(payload);
    let resp = rt
        .http
        .send(req)
        .await
        .map_err(|e| map_net_err(provider, e))?;
    if resp.status >= 400 {
        return Err(classify_linkedin_error(
            provider,
            resp.status,
            &resp.text(),
            resp.retry_after_secs(),
        ));
    }
    // LinkedIn /rest/posts returns HTTP 201 with empty body and post URN in x-restli-id header
    let post_urn = resp
        .header("x-restli-id")
        .map(|s| s.to_string())
        .or_else(|| {
            resp.json()
                .ok()
                .and_then(|v| v.get("id").and_then(|x| x.as_str()).map(|s| s.to_string()))
        })
        .ok_or_else(|| ProviderError::Fatal {
            provider,
            message: "LinkedIn /rest/posts response missing x-restli-id header".into(),
            raw_body: resp.text(),
        })?;
    Ok(PublishOutcome::Completed {
        release_url: format!("https://www.linkedin.com/feed/update/{post_urn}"),
        post_id: post_urn,
    })
}

async fn shared_authenticate(
    provider: &'static str,
    scopes: &[&str],
    rt: &ProviderRuntime<'_>,
    params: AuthenticateParams,
) -> Result<AuthTokenDetails, ProviderError> {
    let secret = rt
        .config
        .client_secret
        .as_deref()
        .ok_or_else(|| ProviderError::Fatal {
            provider,
            message: "Missing LINKEDIN_CLIENT_SECRET configuration".into(),
            raw_body: String::new(),
        })?;
    let tok_req = HttpRequest::new(HttpMethod::Post, TOKEN_URL).form(vec![
        ("grant_type".into(), "authorization_code".into()),
        ("code".into(), params.code),
        ("redirect_uri".into(), rt.config.redirect_uri.clone()),
        ("client_id".into(), rt.config.client_id.clone()),
        ("client_secret".into(), secret.to_string()),
    ]);
    let resp = rt
        .http
        .send(tok_req)
        .await
        .map_err(|e| map_net_err(provider, e))?;
    if resp.status >= 400 {
        return Err(classify_linkedin_error(
            provider,
            resp.status,
            &resp.text(),
            resp.retry_after_secs(),
        ));
    }
    let val = resp.json().map_err(|e| ProviderError::Fatal {
        provider,
        message: format!("Invalid LinkedIn token JSON: {e}"),
        raw_body: resp.text(),
    })?;
    let access_token = val
        .get("access_token")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ProviderError::Fatal {
            provider,
            message: "LinkedIn token response missing access_token".into(),
            raw_body: resp.text(),
        })?
        .to_string();
    let refresh_token = val
        .get("refresh_token")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let expires_in = val
        .get("expires_in")
        .and_then(|v| v.as_i64())
        .or(Some(5_184_000));

    let ui_req =
        HttpRequest::new(HttpMethod::Get, format!("{API_BASE}/v2/userinfo")).bearer(&access_token);
    let ui_resp = rt
        .http
        .send(ui_req)
        .await
        .map_err(|e| map_net_err(provider, e))?;
    if ui_resp.status >= 400 {
        return Err(classify_linkedin_error(
            provider,
            ui_resp.status,
            &ui_resp.text(),
            ui_resp.retry_after_secs(),
        ));
    }
    let ui = ui_resp.json().unwrap_or_default();
    let sub = ui
        .get("sub")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let name = ui
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("LinkedIn Member")
        .to_string();
    let picture = ui
        .get("picture")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    Ok(AuthTokenDetails {
        account_id: sub,
        name: name.clone(),
        username: name,
        picture_url: picture,
        access_token,
        refresh_token,
        expires_in_secs: expires_in,
        granted_scopes: scopes.iter().map(|s| s.to_string()).collect(),
        instance_url: None,
        metadata: json!({}),
    })
}

async fn shared_post(
    provider: &'static str,
    is_page: bool,
    rt: &ProviderRuntime<'_>,
    ctx: &IntegrationContext,
    post: &PostInput,
) -> Result<PublishOutcome, ProviderError> {
    let owner = author_urn(is_page, &ctx.account_id);
    let commentary = escape_little_text(&post.message);
    let visibility = post
        .settings
        .get("visibility")
        .and_then(|v| v.as_str())
        .unwrap_or("PUBLIC");

    let mut payload = json!({
        "author": owner,
        "commentary": commentary,
        "visibility": visibility,
        "distribution": {
            "feedDistribution": "MAIN_FEED",
            "targetEntities": [],
            "thirdPartyDistributionChannels": [],
        },
        "lifecycleState": "PUBLISHED",
        "isReshareDisabledByAuthor": false,
    });

    if let Some(video) = post.media.iter().find(|m| m.is_video()) {
        let video_urn = upload_video_chunked(provider, rt, ctx, &owner, video).await?;
        let mut media_obj = json!({ "id": video_urn });
        if let Some(title) = post.title.as_deref() {
            if !title.is_empty() {
                media_obj["title"] = json!(title);
            }
        }
        payload["content"] = json!({ "media": media_obj });
        return Ok(PublishOutcome::Pending {
            pending_data: json!({
                "video_urn": video_urn,
                "post_payload": payload,
            }),
            poll_after_secs: 6,
        });
    }

    if let Some(pdf) = post.media.iter().find(|m| m.is_pdf()) {
        let doc_urn = upload_single_image_or_doc(provider, rt, ctx, &owner, pdf, true).await?;
        let title = post
            .title
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or("Document");
        payload["content"] = json!({ "media": { "id": doc_urn, "title": title } });
        return publish_rest_post(provider, rt, ctx, payload).await;
    }

    let images: Vec<&MediaItem> = post.media.iter().filter(|m| m.is_image()).collect();
    if images.len() == 1 {
        let img_urn =
            upload_single_image_or_doc(provider, rt, ctx, &owner, images[0], false).await?;
        let mut media_obj = json!({ "id": img_urn });
        if let Some(alt) = &images[0].alt_text {
            if !alt.is_empty() {
                media_obj["altText"] = json!(alt);
            }
        }
        payload["content"] = json!({ "media": media_obj });
    } else if images.len() >= 2 {
        let mut multi = Vec::with_capacity(images.len());
        for img in images {
            let img_urn = upload_single_image_or_doc(provider, rt, ctx, &owner, img, false).await?;
            let mut entry = json!({ "id": img_urn });
            if let Some(alt) = &img.alt_text {
                if !alt.is_empty() {
                    entry["altText"] = json!(alt);
                }
            }
            multi.push(entry);
        }
        payload["content"] = json!({ "multiImage": { "images": multi } });
    }

    publish_rest_post(provider, rt, ctx, payload).await
}

async fn shared_check_video_status(
    provider: &'static str,
    rt: &ProviderRuntime<'_>,
    ctx: &IntegrationContext,
    pending_data: &Value,
) -> Result<PublishOutcome, ProviderError> {
    let video_urn = pending_data
        .get("video_urn")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ProviderError::Fatal {
            provider,
            message: "Missing video_urn in LinkedIn pending_data".into(),
            raw_body: pending_data.to_string(),
        })?;
    let path = format!("/rest/videos/{}", urlencoding::encode(video_urn));
    let resp = rt
        .http
        .send(rest_req(HttpMethod::Get, &path, &ctx.access_token))
        .await
        .map_err(|e| map_net_err(provider, e))?;
    if resp.status >= 400 {
        return Err(classify_linkedin_error(
            provider,
            resp.status,
            &resp.text(),
            resp.retry_after_secs(),
        ));
    }
    let val = resp.json().unwrap_or_default();
    let status = val
        .get("status")
        .and_then(|v| v.as_str())
        .unwrap_or("PROCESSING");
    match status {
        "AVAILABLE" => Ok(PublishOutcome::Ready {
            pending_data: pending_data.clone(),
        }),
        "PROCESSING_FAILED" => Err(ProviderError::Fatal {
            provider,
            message: format!("LinkedIn video {video_urn} failed processing"),
            raw_body: resp.text(),
        }),
        _ => Ok(PublishOutcome::Pending {
            pending_data: pending_data.clone(),
            poll_after_secs: 6,
        }),
    }
}

async fn shared_finalize_post(
    provider: &'static str,
    rt: &ProviderRuntime<'_>,
    ctx: &IntegrationContext,
    pending_data: &Value,
) -> Result<PublishOutcome, ProviderError> {
    let payload =
        pending_data
            .get("post_payload")
            .cloned()
            .ok_or_else(|| ProviderError::Fatal {
                provider,
                message: "Missing post_payload in LinkedIn finalize_post".into(),
                raw_body: pending_data.to_string(),
            })?;
    publish_rest_post(provider, rt, ctx, payload).await
}

async fn shared_comment(
    provider: &'static str,
    is_page: bool,
    rt: &ProviderRuntime<'_>,
    ctx: &IntegrationContext,
    parent_post_id: &str,
    comment: &PostInput,
) -> Result<PublishOutcome, ProviderError> {
    // Comments are plain text (NO Little Text escaping, NO media attachments).
    let actor = author_urn(is_page, &ctx.account_id);
    let path = format!(
        "/rest/socialActions/{}/comments",
        urlencoding::encode(parent_post_id)
    );
    let req = rest_req(HttpMethod::Post, &path, &ctx.access_token).json(json!({
        "actor": actor,
        "object": parent_post_id,
        "message": { "text": comment.message },
    }));
    let resp = rt
        .http
        .send(req)
        .await
        .map_err(|e| map_net_err(provider, e))?;
    if resp.status >= 400 {
        return Err(classify_linkedin_error(
            provider,
            resp.status,
            &resp.text(),
            resp.retry_after_secs(),
        ));
    }
    let cid = resp
        .header("x-restli-id")
        .map(|s| s.to_string())
        .or_else(|| {
            resp.json()
                .ok()
                .and_then(|v| v.get("id").and_then(|x| x.as_str()).map(|s| s.to_string()))
        })
        .unwrap_or_else(|| parent_post_id.to_string());
    Ok(PublishOutcome::Completed {
        post_id: cid,
        release_url: format!("https://www.linkedin.com/feed/update/{parent_post_id}"),
    })
}

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl SocialProvider for LinkedInPersonalProvider {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            identifier: "linkedin",
            display_name: "LinkedIn Personal",
            tier: "P0",
            category: "social",
            color: "#0A66C2",
            auth_kind: AuthKind::OAuth2,
            editor: EditorKind::Plain,
            media_upload_mode: MediaUploadMode::Hybrid,
            env_client_id_var: Some("LINKEDIN_CLIENT_ID"),
            env_client_secret_var: Some("LINKEDIN_CLIENT_SECRET"),
            required_scopes: PERSONAL_SCOPES,
            custom_fields: &[],
            requires_two_step_target: false,
            supports_multi_target_add: false,
            supports_token_refresh: false,
            requires_proactive_cron_refresh: false,
            supports_idempotency_key: false,
            supports_text_only: true,
            supports_images: true,
            max_images: 20,
            supports_video: true,
            max_videos: 1,
            supports_mixed_media: false,
            supports_carousel: true,
            supports_stories: false,
            supports_threads_or_comments: true,
            supports_media_in_comments: false,
            supports_alt_text: true,
            supports_ai_disclosure: false,
            max_chars_text: 3_000,
            max_chars_with_media: 3_000,
            count_chars_as_graphemes: false,
            supports_account_analytics: false,
            account_analytics_days: &[],
            supports_post_analytics: false,
            deprecated: false,
            caveats: &[
                "LinkedIn does not expose personal profile or post analytics to standard apps.",
                "Standard self-serve LinkedIn apps do not issue refresh tokens; reconnect every 60 days.",
                "First comments are text-only (media in comments is unsupported).",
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
                message: "LinkedIn post must contain text or media.".into(),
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
        classify_linkedin_error("linkedin", status, body, retry_after_header)
    }

    async fn generate_auth_url(
        &self,
        rt: &ProviderRuntime<'_>,
    ) -> Result<AuthUrlResponse, ProviderError> {
        let state = random_urlsafe(24);
        let scope = PERSONAL_SCOPES.join(" ");
        let url = format!(
            "{AUTH_URL}?response_type=code&client_id={}&redirect_uri={}&state={}&scope={}",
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
        shared_authenticate("linkedin", PERSONAL_SCOPES, rt, params).await
    }

    async fn post(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        post: &PostInput,
    ) -> Result<PublishOutcome, ProviderError> {
        shared_post("linkedin", false, rt, ctx, post).await
    }

    async fn check_post_status(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        pending_data: &Value,
    ) -> Result<PublishOutcome, ProviderError> {
        shared_check_video_status("linkedin", rt, ctx, pending_data).await
    }

    async fn finalize_post(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        pending_data: &Value,
    ) -> Result<PublishOutcome, ProviderError> {
        shared_finalize_post("linkedin", rt, ctx, pending_data).await
    }

    async fn comment(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        parent_post_id: &str,
        _last_comment_id: Option<&str>,
        comment: &PostInput,
    ) -> Result<PublishOutcome, ProviderError> {
        shared_comment("linkedin", false, rt, ctx, parent_post_id, comment).await
    }
}

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl SocialProvider for LinkedInPageProvider {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            identifier: "linkedin-page",
            display_name: "LinkedIn Company Page",
            tier: "P0",
            category: "social",
            color: "#004182",
            auth_kind: AuthKind::OAuth2,
            editor: EditorKind::Plain,
            media_upload_mode: MediaUploadMode::Hybrid,
            env_client_id_var: Some("LINKEDIN_CLIENT_ID"),
            env_client_secret_var: Some("LINKEDIN_CLIENT_SECRET"),
            required_scopes: PAGE_SCOPES,
            custom_fields: &[],
            requires_two_step_target: true,
            supports_multi_target_add: true,
            supports_token_refresh: true,
            requires_proactive_cron_refresh: false,
            supports_idempotency_key: false,
            supports_text_only: true,
            supports_images: true,
            max_images: 20,
            supports_video: true,
            max_videos: 1,
            supports_mixed_media: false,
            supports_carousel: true,
            supports_stories: false,
            supports_threads_or_comments: true,
            supports_media_in_comments: false,
            supports_alt_text: true,
            supports_ai_disclosure: false,
            max_chars_text: 3_000,
            max_chars_with_media: 3_000,
            count_chars_as_graphemes: false,
            supports_account_analytics: true,
            account_analytics_days: &[7, 30, 90],
            supports_post_analytics: true,
            deprecated: false,
            caveats: &[
                "Requires LinkedIn Community Management API approval for organization scopes.",
                "Refresh tokens (365d) are issued only to approved Marketing/Community Management apps.",
                "First comments are text-only (media in comments is unsupported).",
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
                message: "LinkedIn Page post must contain text or media.".into(),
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
        classify_linkedin_error("linkedin-page", status, body, retry_after_header)
    }

    async fn generate_auth_url(
        &self,
        rt: &ProviderRuntime<'_>,
    ) -> Result<AuthUrlResponse, ProviderError> {
        let state = random_urlsafe(24);
        let scope = PAGE_SCOPES.join(" ");
        let url = format!(
            "{AUTH_URL}?response_type=code&client_id={}&redirect_uri={}&state={}&scope={}",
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
        shared_authenticate("linkedin-page", PAGE_SCOPES, rt, params).await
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
                provider: "linkedin-page",
                message: "Missing LINKEDIN_CLIENT_SECRET configuration".into(),
                raw_body: String::new(),
            })?;
        let req = HttpRequest::new(HttpMethod::Post, TOKEN_URL).form(vec![
            ("grant_type".into(), "refresh_token".into()),
            ("refresh_token".into(), refresh_token.to_string()),
            ("client_id".into(), rt.config.client_id.clone()),
            ("client_secret".into(), secret.to_string()),
        ]);
        let resp = rt
            .http
            .send(req)
            .await
            .map_err(|e| map_net_err("linkedin-page", e))?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let val = resp.json().unwrap_or_default();
        let access_token = val
            .get("access_token")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ProviderError::Fatal {
                provider: "linkedin-page",
                message: "LinkedIn refresh missing access_token".into(),
                raw_body: resp.text(),
            })?
            .to_string();
        let new_refresh = val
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
            expires_in_secs: val
                .get("expires_in")
                .and_then(|v| v.as_i64())
                .or(Some(5_184_000)),
            granted_scopes: PAGE_SCOPES.iter().map(|s| s.to_string()).collect(),
            instance_url: None,
            metadata: json!({}),
        })
    }

    async fn list_targets(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
    ) -> Result<Vec<TargetOption>, ProviderError> {
        let url = format!(
            "{API_BASE}/v2/organizationalEntityAcls?q=roleAssignee&state=APPROVED&projection=(elements*(role,organizationalTarget~(id,localizedName,vanityName)))"
        );
        let resp = rt
            .http
            .send(
                HttpRequest::new(HttpMethod::Get, url)
                    .bearer(&ctx.access_token)
                    .header("X-Restli-Protocol-Version", RESTLI_PROTOCOL_VERSION),
            )
            .await
            .map_err(|e| map_net_err("linkedin-page", e))?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let mut out = Vec::new();
        if let Ok(val) = resp.json() {
            if let Some(elements) = val.get("elements").and_then(|v| v.as_array()) {
                for el in elements {
                    let role = el.get("role").and_then(|v| v.as_str()).unwrap_or("");
                    if role != "ADMINISTRATOR" && role != "CONTENT_ADMINISTRATOR" {
                        continue;
                    }
                    let urn = el
                        .get("organizationalTarget")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let org_id = urn.rsplit(':').next().unwrap_or(urn).to_string();
                    if org_id.is_empty() {
                        continue;
                    }
                    let target = el.get("organizationalTarget~");
                    let name = target
                        .and_then(|t| t.get("localizedName"))
                        .and_then(|v| v.as_str())
                        .unwrap_or(&org_id)
                        .to_string();
                    let vanity = target
                        .and_then(|t| t.get("vanityName"))
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                    out.push(TargetOption {
                        id: org_id,
                        name,
                        username: vanity,
                        picture_url: None,
                        access_token: Some(ctx.access_token.clone()),
                        metadata: json!({ "urn": urn, "role": role }),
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
        shared_post("linkedin-page", true, rt, ctx, post).await
    }

    async fn check_post_status(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        pending_data: &Value,
    ) -> Result<PublishOutcome, ProviderError> {
        shared_check_video_status("linkedin-page", rt, ctx, pending_data).await
    }

    async fn finalize_post(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        pending_data: &Value,
    ) -> Result<PublishOutcome, ProviderError> {
        shared_finalize_post("linkedin-page", rt, ctx, pending_data).await
    }

    async fn comment(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        parent_post_id: &str,
        _last_comment_id: Option<&str>,
        comment: &PostInput,
    ) -> Result<PublishOutcome, ProviderError> {
        shared_comment("linkedin-page", true, rt, ctx, parent_post_id, comment).await
    }

    async fn analytics(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        days: u16,
    ) -> Result<Vec<AnalyticsSeries>, ProviderError> {
        let clamped = days.clamp(1, 365) as i64;
        let end_ms = rt.now_unix * 1000;
        let start_ms = (rt.now_unix - clamped * 86_400) * 1000;
        let raw_org_urn = author_urn(true, &ctx.account_id);
        let org_urn = urlencoding::encode(&raw_org_urn);
        let url = format!(
            "{API_BASE}/v2/organizationalEntityShareStatistics?q=organizationalEntity&organizationalEntity={org_urn}&timeIntervals=(timeRange:(start:{start_ms},end:{end_ms}),timeGranularityType:DAY)"
        );
        let resp = rt
            .http
            .send(
                HttpRequest::new(HttpMethod::Get, url)
                    .bearer(&ctx.access_token)
                    .header("X-Restli-Protocol-Version", RESTLI_PROTOCOL_VERSION),
            )
            .await
            .map_err(|e| map_net_err("linkedin-page", e))?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let val = resp.json().unwrap_or_default();
        let mut impressions_pts = Vec::new();
        let mut clicks_pts = Vec::new();
        let mut likes_pts = Vec::new();
        let mut imp_total = 0.0;
        let mut click_total = 0.0;
        let mut like_total = 0.0;

        if let Some(elements) = val.get("elements").and_then(|v| v.as_array()) {
            for el in elements {
                let start = el
                    .pointer("/timeRange/start")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0)
                    / 1000;
                let date = chrono::DateTime::from_timestamp(start, 0)
                    .map(|dt| dt.format("%Y-%m-%d").to_string())
                    .unwrap_or_default();
                let stats = el.get("totalShareStatistics").unwrap_or(el);
                let imp = stats
                    .get("impressionCount")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0);
                let clk = stats
                    .get("clickCount")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0);
                let lik = stats
                    .get("likeCount")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0);
                imp_total += imp;
                click_total += clk;
                like_total += lik;
                impressions_pts.push(AnalyticsPoint {
                    date: date.clone(),
                    value: imp,
                });
                clicks_pts.push(AnalyticsPoint {
                    date: date.clone(),
                    value: clk,
                });
                likes_pts.push(AnalyticsPoint { date, value: lik });
            }
        }

        Ok(vec![
            AnalyticsSeries {
                label: "Impressions".into(),
                metric_key: "impressions".into(),
                total: imp_total,
                points: impressions_pts,
            },
            AnalyticsSeries {
                label: "Clicks".into(),
                metric_key: "clicks".into(),
                total: click_total,
                points: clicks_pts,
            },
            AnalyticsSeries {
                label: "Likes".into(),
                metric_key: "likes".into(),
                total: like_total,
                points: likes_pts,
            },
        ])
    }

    async fn post_analytics(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        post_id: &str,
    ) -> Result<Vec<AnalyticsSeries>, ProviderError> {
        let raw_org_urn = author_urn(true, &ctx.account_id);
        let org_urn = urlencoding::encode(&raw_org_urn);
        let share_urn = urlencoding::encode(post_id);
        let url = format!(
            "{API_BASE}/v2/organizationalEntityShareStatistics?q=organizationalEntity&organizationalEntity={org_urn}&shares=List({share_urn})"
        );
        let resp = rt
            .http
            .send(
                HttpRequest::new(HttpMethod::Get, url)
                    .bearer(&ctx.access_token)
                    .header("X-Restli-Protocol-Version", RESTLI_PROTOCOL_VERSION),
            )
            .await
            .map_err(|e| map_net_err("linkedin-page", e))?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let val = resp.json().unwrap_or_default();
        let stats = val
            .pointer("/elements/0/totalShareStatistics")
            .cloned()
            .unwrap_or_default();
        let today = chrono::DateTime::from_timestamp(rt.now_unix, 0)
            .map(|dt| dt.format("%Y-%m-%d").to_string())
            .unwrap_or_else(|| "1970-01-01".to_string());
        let metrics = [
            ("impressionCount", "Impressions"),
            ("clickCount", "Clicks"),
            ("likeCount", "Likes"),
            ("commentCount", "Comments"),
            ("shareCount", "Shares"),
        ];
        Ok(metrics
            .iter()
            .map(|(k, label)| {
                let v = stats.get(*k).and_then(|x| x.as_f64()).unwrap_or(0.0);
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
    use crate::providers::{ClientConfig, MediaSource};
    use std::collections::HashMap;

    struct StaticHttp;

    #[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
    #[cfg_attr(not(target_arch = "wasm32"), async_trait)]
    impl HttpClient for StaticHttp {
        async fn send(&self, req: HttpRequest) -> Result<HttpResponse, AppError> {
            assert!(req
                .headers
                .iter()
                .any(|(k, v)| k == "LinkedIn-Version" && v == "202611"));
            assert!(req
                .headers
                .iter()
                .any(|(k, v)| k == "X-Restli-Protocol-Version" && v == "2.0.0"));
            let mut headers = HashMap::new();
            headers.insert("x-restli-id".into(), "urn:li:share:777".into());
            Ok(HttpResponse {
                status: 201,
                headers,
                body: Vec::new(),
            })
        }
    }

    struct EmptyMedia;

    #[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
    #[cfg_attr(not(target_arch = "wasm32"), async_trait)]
    impl MediaSource for EmptyMedia {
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
    fn little_text_escapes_reserved_chars_but_preserves_mentions() {
        let input =
            "Launch with @[Acme Corp](urn:li:organization:12345)! #rust (v2.0) *fast* & @handle";
        let escaped = escape_little_text(input);
        assert_eq!(
            escaped,
            "Launch with @[Acme Corp](urn:li:organization:12345)! \\#rust \\(v2.0\\) \\*fast\\* & \\@handle"
        );
    }

    #[test]
    fn linkedin_personal_honestly_declares_no_analytics() {
        let caps = LinkedInPersonalProvider.capabilities();
        assert!(!caps.supports_account_analytics);
        assert!(!caps.supports_post_analytics);
        let page_caps = LinkedInPageProvider.capabilities();
        assert!(page_caps.supports_account_analytics);
        assert!(page_caps.supports_post_analytics);
    }

    #[tokio::test]
    async fn linkedin_post_reads_x_restli_id_header() {
        let http = StaticHttp;
        let media = EmptyMedia;
        let cfg = ClientConfig::default();
        let rt = ProviderRuntime {
            http: &http,
            media: &media,
            config: &cfg,
            now_unix: 1_700_000_000,
        };
        let ctx = IntegrationContext {
            integration_id: "li1".into(),
            account_id: "person123".into(),
            profile_handle: "Alice".into(),
            access_token: "tok".into(),
            refresh_token: None,
            instance_url: None,
            metadata: json!({}),
        };
        let post = PostInput {
            post_db_id: "p1".into(),
            account_id: "person123".into(),
            message: "Hello #LinkedIn!".into(),
            title: None,
            media: vec![],
            settings: json!({}),
            idempotency_key: None,
        };
        let out = LinkedInPersonalProvider
            .post(&rt, &ctx, &post)
            .await
            .unwrap();
        match out {
            PublishOutcome::Completed {
                post_id,
                release_url,
            } => {
                assert_eq!(post_id, "urn:li:share:777");
                assert_eq!(
                    release_url,
                    "https://www.linkedin.com/feed/update/urn:li:share:777"
                );
            }
            other => panic!("expected Completed, got {other:?}"),
        }
    }
}
