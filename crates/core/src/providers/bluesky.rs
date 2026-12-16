//! Bluesky / AT Protocol XRPC provider (`bluesky`).
//!
//! Uses direct XRPC fetch calls (`createSession` / `refreshSession` reusing stored JWTs),
//! pure-Rust UTF-8 byte-offset RichText facets (URLs, `#tags`, `@mentions`),
//! 300-grapheme validation via `unicode_segmentation`, `uploadBlob` for images,
//! `video.bsky.app` async video upload + polling, `createRecord`, and public AppView
//! `getPosts` engagement analytics.

use crate::ports::{HttpMethod, HttpRequest};
use crate::providers::mastodon::validate_instance_url;
use crate::providers::{
    validate_against_capabilities, AnalyticsPoint, AnalyticsSeries, AuthKind, AuthTokenDetails,
    AuthUrlResponse, AuthenticateParams, Capabilities, CustomFieldSpec, EditorKind,
    IntegrationContext, MediaUploadMode, PostInput, ProviderError, ProviderRuntime, PublishOutcome,
    SocialProvider, ValidationIssue,
};
use async_trait::async_trait;
use serde_json::{json, Value};

const DEFAULT_PDS: &str = "https://bsky.social";
const VIDEO_SERVICE: &str = "https://video.bsky.app";
const PUBLIC_APPVIEW: &str = "https://public.api.bsky.app";
const PROVIDER_ID: &str = "bluesky";
const MAX_IMAGE_BYTES: u64 = 2 * 1024 * 1024; // 2 MiB
const MAX_VIDEO_BYTES: u64 = 50 * 1024 * 1024; // safe Wasm single-shot cap

const CUSTOM_FIELDS: &[CustomFieldSpec] = &[
    CustomFieldSpec {
        key: "service",
        label: "PDS Service URL",
        placeholder: "https://bsky.social",
        secret: false,
        required: false,
        default_value: Some("https://bsky.social"),
    },
    CustomFieldSpec {
        key: "identifier",
        label: "Handle or Email",
        placeholder: "alice.bsky.social",
        secret: false,
        required: true,
        default_value: None,
    },
    CustomFieldSpec {
        key: "password",
        label: "App Password",
        placeholder: "xxxx-xxxx-xxxx-xxxx",
        secret: true,
        required: true,
        default_value: None,
    },
];

pub struct BlueskyProvider;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RawFacetKind {
    Link(String),
    Tag(String),
    Mention(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawFacetSpan {
    pub byte_start: usize,
    pub byte_end: usize,
    pub kind: RawFacetKind,
}

fn map_net_err(err: crate::ports::AppError) -> ProviderError {
    ProviderError::Retryable {
        provider: PROVIDER_ID,
        message: err.to_string(),
        raw_body: String::new(),
    }
}

/// Pure-Rust scanner detecting URLs, `#hashtags`, and `@mentions` with exact UTF-8 byte offsets
/// required by AT Protocol RichText facets (`index.byteStart` / `index.byteEnd`).
pub fn detect_facet_spans(text: &str) -> Vec<RawFacetSpan> {
    let mut facets = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        let prev_is_boundary = i == 0 || {
            let prev_char = text[..i].chars().next_back().unwrap_or(' ');
            prev_char.is_whitespace() || "([{\"'".contains(prev_char)
        };

        if prev_is_boundary {
            // 1. Links: http:// or https://
            if text[i..].starts_with("https://") || text[i..].starts_with("http://") {
                let mut end = i;
                for (rel, ch) in text[i..].char_indices() {
                    if ch.is_whitespace() {
                        break;
                    }
                    end = i + rel + ch.len_utf8();
                }
                let mut trimmed = &text[i..end];
                while let Some(last) = trimmed.chars().next_back() {
                    if ".,!?;:)]}\"'".contains(last) {
                        trimmed = &trimmed[..trimmed.len() - last.len_utf8()];
                    } else {
                        break;
                    }
                }
                let final_end = i + trimmed.len();
                if trimmed.len() > "https://".len() {
                    facets.push(RawFacetSpan {
                        byte_start: i,
                        byte_end: final_end,
                        kind: RawFacetKind::Link(trimmed.to_string()),
                    });
                    i = end;
                    continue;
                }
            }

            // 2. Mentions: @handle.domain
            if bytes[i] == b'@' {
                let mut end = i + 1;
                while end < bytes.len() {
                    let ch = text[end..].chars().next().unwrap();
                    if ch.is_ascii_alphanumeric() || ch == '.' || ch == '-' {
                        end += ch.len_utf8();
                    } else {
                        break;
                    }
                }
                let mut token = &text[i + 1..end];
                while token.ends_with('.') {
                    token = &token[..token.len() - 1];
                }
                let final_end = i + 1 + token.len();
                if token.contains('.') && token.len() >= 3 {
                    facets.push(RawFacetSpan {
                        byte_start: i,
                        byte_end: final_end,
                        kind: RawFacetKind::Mention(token.to_string()),
                    });
                    i = final_end;
                    continue;
                }
            }

            // 3. Hashtags: #tag (not pure digits)
            if bytes[i] == b'#' {
                let mut end = i + 1;
                while end < bytes.len() {
                    let ch = text[end..].chars().next().unwrap();
                    if ch.is_alphanumeric() || ch == '_' {
                        end += ch.len_utf8();
                    } else {
                        break;
                    }
                }
                let tag = &text[i + 1..end];
                if !tag.is_empty() && tag.len() <= 64 && !tag.chars().all(|c| c.is_ascii_digit()) {
                    facets.push(RawFacetSpan {
                        byte_start: i,
                        byte_end: end,
                        kind: RawFacetKind::Tag(tag.to_string()),
                    });
                    i = end;
                    continue;
                }
            }
        }

        let ch = text[i..].chars().next().unwrap();
        i += ch.len_utf8();
    }

    facets
}

async fn resolve_facets_json(rt: &ProviderRuntime<'_>, pds: &str, text: &str) -> Vec<Value> {
    let spans = detect_facet_spans(text);
    let mut out = Vec::new();
    for span in spans {
        match span.kind {
            RawFacetKind::Link(uri) => {
                out.push(json!({
                    "index": { "byteStart": span.byte_start, "byteEnd": span.byte_end },
                    "features": [{ "$type": "app.bsky.richtext.facet#link", "uri": uri }],
                }));
            }
            RawFacetKind::Tag(tag) => {
                out.push(json!({
                    "index": { "byteStart": span.byte_start, "byteEnd": span.byte_end },
                    "features": [{ "$type": "app.bsky.richtext.facet#tag", "tag": tag }],
                }));
            }
            RawFacetKind::Mention(handle) => {
                let url = format!(
                    "{pds}/xrpc/com.atproto.identity.resolveHandle?handle={}",
                    urlencoding::encode(&handle)
                );
                if let Ok(resp) = rt.http.send(HttpRequest::new(HttpMethod::Get, url)).await {
                    if resp.status < 400 {
                        if let Ok(val) = resp.json() {
                            if let Some(did) = val.get("did").and_then(|v| v.as_str()) {
                                out.push(json!({
                                    "index": { "byteStart": span.byte_start, "byteEnd": span.byte_end },
                                    "features": [{ "$type": "app.bsky.richtext.facet#mention", "did": did }],
                                }));
                            }
                        }
                    }
                }
            }
        }
    }
    out
}

fn pds_host_from_url(pds: &str) -> String {
    url::Url::parse(pds)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_string()))
        .unwrap_or_else(|| "bsky.social".to_string())
}

fn format_rfc3339(now_unix: i64) -> String {
    chrono::DateTime::from_timestamp(now_unix, 0)
        .map(|dt| dt.format("%Y-%m-%dT%H:%M:%S.000Z").to_string())
        .unwrap_or_else(|| "1970-01-01T00:00:00.000Z".to_string())
}

async fn create_post_record(
    provider: &BlueskyProvider,
    rt: &ProviderRuntime<'_>,
    ctx: &IntegrationContext,
    pds: &str,
    record: Value,
) -> Result<PublishOutcome, ProviderError> {
    let req = HttpRequest::new(
        HttpMethod::Post,
        format!("{pds}/xrpc/com.atproto.repo.createRecord"),
    )
    .bearer(&ctx.access_token)
    .json(json!({
        "repo": ctx.account_id,
        "collection": "app.bsky.feed.post",
        "record": record,
    }));
    let resp = rt.http.send(req).await.map_err(map_net_err)?;
    if resp.status >= 400 {
        return Err(provider.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
    }
    let val = resp.json().map_err(|e| ProviderError::Fatal {
        provider: PROVIDER_ID,
        message: format!("Invalid Bluesky createRecord JSON: {e}"),
        raw_body: resp.text(),
    })?;
    let uri = val
        .get("uri")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ProviderError::Fatal {
            provider: PROVIDER_ID,
            message: "Bluesky createRecord response missing uri".into(),
            raw_body: resp.text(),
        })?
        .to_string();
    let rkey = uri.rsplit('/').next().unwrap_or("");
    let handle = if ctx.profile_handle.is_empty() {
        &ctx.account_id
    } else {
        ctx.profile_handle.trim_start_matches('@')
    };
    Ok(PublishOutcome::Completed {
        release_url: format!("https://bsky.app/profile/{handle}/post/{rkey}"),
        post_id: uri,
    })
}

async fn build_and_publish(
    provider: &BlueskyProvider,
    rt: &ProviderRuntime<'_>,
    ctx: &IntegrationContext,
    post: &PostInput,
    reply_ref: Option<Value>,
) -> Result<PublishOutcome, ProviderError> {
    let raw_pds = ctx
        .instance_url
        .as_deref()
        .or(rt.config.instance_url.as_deref())
        .unwrap_or(DEFAULT_PDS);
    let pds = validate_instance_url(PROVIDER_ID, raw_pds)?;
    let facets = resolve_facets_json(rt, &pds, &post.message).await;

    let mut record = json!({
        "$type": "app.bsky.feed.post",
        "text": post.message,
        "createdAt": format_rfc3339(rt.now_unix),
    });
    if !facets.is_empty() {
        record["facets"] = json!(facets);
    }
    if let Some(reply) = reply_ref {
        record["reply"] = reply;
    }

    // Video upload (async via video.bsky.app)
    if let Some(video) = post.media.iter().find(|m| m.is_video()) {
        let pds_host = pds_host_from_url(&pds);
        let exp = rt.now_unix + 1800;
        let auth_url = format!(
            "{pds}/xrpc/com.atproto.server.getServiceAuth?aud={}&lxm=com.atproto.repo.uploadBlob&exp={exp}",
            urlencoding::encode(&format!("did:web:{pds_host}"))
        );
        let sa_resp = rt
            .http
            .send(HttpRequest::new(HttpMethod::Get, auth_url).bearer(&ctx.access_token))
            .await
            .map_err(map_net_err)?;
        if sa_resp.status >= 400 {
            return Err(provider.classify_error(
                sa_resp.status,
                &sa_resp.text(),
                sa_resp.retry_after_secs(),
            ));
        }
        let service_token = sa_resp
            .json()
            .ok()
            .and_then(|v| {
                v.get("token")
                    .and_then(|t| t.as_str())
                    .map(|s| s.to_string())
            })
            .ok_or_else(|| ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: "Bluesky getServiceAuth missing token".into(),
                raw_body: sa_resp.text(),
            })?;

        let bytes = rt.media.read_all_capped(video, MAX_VIDEO_BYTES).await?;
        let up_url = format!(
            "{VIDEO_SERVICE}/xrpc/app.bsky.video.uploadVideo?did={}&name=video.mp4",
            urlencoding::encode(&ctx.account_id)
        );
        let up_resp = rt
            .http
            .send(
                HttpRequest::new(HttpMethod::Post, up_url)
                    .bearer(&service_token)
                    .header("Content-Type", video.mime_type.clone())
                    .header("Content-Length", bytes.len().to_string())
                    .bytes(bytes),
            )
            .await
            .map_err(map_net_err)?;
        if up_resp.status >= 400 {
            return Err(provider.classify_error(
                up_resp.status,
                &up_resp.text(),
                up_resp.retry_after_secs(),
            ));
        }
        let up_val = up_resp.json().unwrap_or_default();
        let js = up_val.get("jobStatus").unwrap_or(&up_val);
        if let Some(blob) = js.get("blob").filter(|b| !b.is_null()) {
            let mut embed = json!({
                "$type": "app.bsky.embed.video",
                "video": blob,
            });
            if let Some(alt) = &video.alt_text {
                if !alt.is_empty() {
                    embed["alt"] = json!(alt);
                }
            }
            record["embed"] = embed;
            return create_post_record(provider, rt, ctx, &pds, record).await;
        }
        let job_id =
            js.get("jobId")
                .and_then(|v| v.as_str())
                .ok_or_else(|| ProviderError::Fatal {
                    provider: PROVIDER_ID,
                    message: "Bluesky uploadVideo missing jobStatus.jobId".into(),
                    raw_body: up_resp.text(),
                })?;
        return Ok(PublishOutcome::Pending {
            pending_data: json!({
                "pds": pds,
                "job_id": job_id,
                "record": record,
                "alt": video.alt_text,
            }),
            poll_after_secs: 4,
        });
    }

    // Images (1-4 blobs via com.atproto.repo.uploadBlob)
    let images: Vec<_> = post.media.iter().filter(|m| m.is_image()).take(4).collect();
    if !images.is_empty() {
        let mut embed_images = Vec::with_capacity(images.len());
        for img in images {
            let bytes = rt.media.read_all_capped(img, MAX_IMAGE_BYTES).await?;
            let blob_resp = rt
                .http
                .send(
                    HttpRequest::new(
                        HttpMethod::Post,
                        format!("{pds}/xrpc/com.atproto.repo.uploadBlob"),
                    )
                    .bearer(&ctx.access_token)
                    .header("Content-Type", img.mime_type.clone())
                    .bytes(bytes),
                )
                .await
                .map_err(map_net_err)?;
            if blob_resp.status >= 400 {
                return Err(provider.classify_error(
                    blob_resp.status,
                    &blob_resp.text(),
                    blob_resp.retry_after_secs(),
                ));
            }
            let blob_val = blob_resp.json().unwrap_or_default();
            let blob = blob_val
                .get("blob")
                .cloned()
                .ok_or_else(|| ProviderError::Fatal {
                    provider: PROVIDER_ID,
                    message: "Bluesky uploadBlob missing blob field".into(),
                    raw_body: blob_resp.text(),
                })?;
            let mut entry = json!({
                "alt": img.alt_text.clone().unwrap_or_default(),
                "image": blob,
            });
            if let (Some(w), Some(h)) = (img.width, img.height) {
                if w > 0 && h > 0 {
                    entry["aspectRatio"] = json!({ "width": w, "height": h });
                }
            }
            embed_images.push(entry);
        }
        record["embed"] = json!({
            "$type": "app.bsky.embed.images",
            "images": embed_images,
        });
    }

    create_post_record(provider, rt, ctx, &pds, record).await
}

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl SocialProvider for BlueskyProvider {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            identifier: PROVIDER_ID,
            display_name: "Bluesky",
            tier: "P0",
            category: "social",
            color: "#0085FF",
            auth_kind: AuthKind::AtProtoAppPassword,
            editor: EditorKind::Plain,
            media_upload_mode: MediaUploadMode::Multipart,
            env_client_id_var: None,
            env_client_secret_var: None,
            required_scopes: &[],
            custom_fields: CUSTOM_FIELDS,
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
            supports_alt_text: true,
            supports_ai_disclosure: false,
            max_chars_text: 300,
            max_chars_with_media: 300,
            count_chars_as_graphemes: true,
            supports_account_analytics: false,
            account_analytics_days: &[],
            supports_post_analytics: true,
            deprecated: false,
            caveats: &[
                "Strictly limited to 300 Unicode graphemes per post (not raw bytes or UTF-16 code units).",
                "Images must be <= 2 MB each (max 4 images, or 1 video; mixing is unsupported).",
                "AT Protocol does not track impressions/views; public post likes/reposts/replies/quotes/bookmarks are supported.",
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
                message: "Bluesky post must contain text or media.".into(),
            });
        }
        for (idx, item) in post.media.iter().enumerate() {
            if item.is_image() {
                if let Some(sz) = item.size_bytes {
                    if sz > MAX_IMAGE_BYTES {
                        issues.push(ValidationIssue {
                            field: format!("media[{idx}]"),
                            message: "Bluesky images must be at most 2 MB each.".into(),
                        });
                    }
                }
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
        let err_code = parsed
            .as_ref()
            .and_then(|v| v.get("error").and_then(|s| s.as_str()))
            .unwrap_or("");
        let message = parsed
            .as_ref()
            .and_then(|v| v.get("message").and_then(|s| s.as_str()))
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("Bluesky ATProto error (HTTP {status})"));

        if status == 401 || matches!(err_code, "ExpiredToken" | "InvalidToken" | "AuthMissing") {
            return ProviderError::RefreshNeeded {
                provider: PROVIDER_ID,
                message,
                raw_body: body.to_string(),
            };
        }
        if status == 429 || err_code == "RateLimitExceeded" {
            return ProviderError::RateLimited {
                provider: PROVIDER_ID,
                message,
                retry_after_secs: retry_after_header.or(Some(300)),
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
        _rt: &ProviderRuntime<'_>,
    ) -> Result<AuthUrlResponse, ProviderError> {
        Ok(AuthUrlResponse {
            url: "https://bsky.app/settings/app-passwords".into(),
            state: "app-password".into(),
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
            .or(rt.config.instance_url.as_deref())
            .unwrap_or(DEFAULT_PDS);
        let pds = validate_instance_url(PROVIDER_ID, raw_service)?;
        let identifier = params
            .custom_fields
            .get("identifier")
            .map(|s| s.trim().trim_start_matches('@'))
            .filter(|s| !s.is_empty())
            .ok_or_else(|| ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: "Bluesky handle/identifier is required.".into(),
                raw_body: String::new(),
            })?;
        let password = params
            .custom_fields
            .get("password")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: "Bluesky App Password is required.".into(),
                raw_body: String::new(),
            })?;

        let resp = rt
            .http
            .send(
                HttpRequest::new(
                    HttpMethod::Post,
                    format!("{pds}/xrpc/com.atproto.server.createSession"),
                )
                .json(json!({
                    "identifier": identifier,
                    "password": password,
                })),
            )
            .await
            .map_err(map_net_err)?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let val = resp.json().map_err(|e| ProviderError::Fatal {
            provider: PROVIDER_ID,
            message: format!("Invalid Bluesky createSession JSON: {e}"),
            raw_body: resp.text(),
        })?;
        let access_jwt = val
            .get("accessJwt")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: "Bluesky createSession missing accessJwt".into(),
                raw_body: resp.text(),
            })?
            .to_string();
        let refresh_jwt = val
            .get("refreshJwt")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let did = val
            .get("did")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let handle = val
            .get("handle")
            .and_then(|v| v.as_str())
            .unwrap_or(identifier)
            .to_string();

        // Fetch display name & avatar best-effort
        let mut display_name = handle.clone();
        let mut picture_url = None;
        let prof_url = format!(
            "{PUBLIC_APPVIEW}/xrpc/app.bsky.actor.getProfile?actor={}",
            urlencoding::encode(&did)
        );
        if let Ok(pr) = rt
            .http
            .send(HttpRequest::new(HttpMethod::Get, prof_url))
            .await
        {
            if pr.status < 400 {
                if let Ok(pv) = pr.json() {
                    if let Some(dn) = pv
                        .get("displayName")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                    {
                        display_name = dn.to_string();
                    }
                    picture_url = pv
                        .get("avatar")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                }
            }
        }

        Ok(AuthTokenDetails {
            account_id: did,
            name: display_name,
            username: handle,
            picture_url,
            access_token: access_jwt,
            refresh_token: refresh_jwt,
            expires_in_secs: Some(7200),
            granted_scopes: Vec::new(),
            instance_url: Some(pds),
            metadata: json!({}),
        })
    }

    async fn refresh_token(
        &self,
        rt: &ProviderRuntime<'_>,
        refresh_token: &str,
        ctx: Option<&IntegrationContext>,
    ) -> Result<AuthTokenDetails, ProviderError> {
        let raw_pds = ctx
            .and_then(|c| c.instance_url.as_deref())
            .or(rt.config.instance_url.as_deref())
            .unwrap_or(DEFAULT_PDS);
        let pds = validate_instance_url(PROVIDER_ID, raw_pds)?;
        let resp = rt
            .http
            .send(
                HttpRequest::new(
                    HttpMethod::Post,
                    format!("{pds}/xrpc/com.atproto.server.refreshSession"),
                )
                .bearer(refresh_token),
            )
            .await
            .map_err(map_net_err)?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let val = resp.json().unwrap_or_default();
        let access_jwt = val
            .get("accessJwt")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: "Bluesky refreshSession missing accessJwt".into(),
                raw_body: resp.text(),
            })?
            .to_string();
        let new_refresh = val
            .get("refreshJwt")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .or_else(|| Some(refresh_token.to_string()));
        let did = val
            .get("did")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .or_else(|| ctx.map(|c| c.account_id.clone()))
            .unwrap_or_default();
        let handle = val
            .get("handle")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .or_else(|| ctx.map(|c| c.profile_handle.clone()))
            .unwrap_or_default();

        Ok(AuthTokenDetails {
            account_id: did,
            name: handle.clone(),
            username: handle,
            picture_url: None,
            access_token: access_jwt,
            refresh_token: new_refresh,
            expires_in_secs: Some(7200),
            granted_scopes: Vec::new(),
            instance_url: Some(pds),
            metadata: json!({}),
        })
    }

    async fn post(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        post: &PostInput,
    ) -> Result<PublishOutcome, ProviderError> {
        build_and_publish(self, rt, ctx, post, None).await
    }

    async fn check_post_status(
        &self,
        rt: &ProviderRuntime<'_>,
        _ctx: &IntegrationContext,
        pending_data: &Value,
    ) -> Result<PublishOutcome, ProviderError> {
        let job_id = pending_data
            .get("job_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: "Missing job_id in Bluesky pending_data".into(),
                raw_body: pending_data.to_string(),
            })?;
        // Public endpoint — no login required!
        let url = format!(
            "{VIDEO_SERVICE}/xrpc/app.bsky.video.getJobStatus?jobId={}",
            urlencoding::encode(job_id)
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
        let js = val.get("jobStatus").unwrap_or(&val);
        let state = js.get("state").and_then(|v| v.as_str()).unwrap_or("");
        if state == "JOB_STATE_FAILED" {
            let err = js
                .get("error")
                .and_then(|v| v.as_str())
                .unwrap_or("video transcoding failed");
            return Err(ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: format!("Bluesky video job failed: {err}"),
                raw_body: resp.text(),
            });
        }
        if let Some(blob) = js.get("blob").filter(|b| !b.is_null()) {
            let mut next = pending_data.clone();
            next["video_blob"] = blob.clone();
            return Ok(PublishOutcome::Ready { pending_data: next });
        }
        Ok(PublishOutcome::Pending {
            pending_data: pending_data.clone(),
            poll_after_secs: 4,
        })
    }

    async fn finalize_post(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        pending_data: &Value,
    ) -> Result<PublishOutcome, ProviderError> {
        let pds = pending_data
            .get("pds")
            .and_then(|v| v.as_str())
            .unwrap_or(DEFAULT_PDS);
        let mut record =
            pending_data
                .get("record")
                .cloned()
                .ok_or_else(|| ProviderError::Fatal {
                    provider: PROVIDER_ID,
                    message: "Missing record in Bluesky finalize_post".into(),
                    raw_body: pending_data.to_string(),
                })?;
        let blob = pending_data
            .get("video_blob")
            .cloned()
            .ok_or_else(|| ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: "Missing video_blob in Bluesky finalize_post".into(),
                raw_body: pending_data.to_string(),
            })?;
        let mut embed = json!({
            "$type": "app.bsky.embed.video",
            "video": blob,
        });
        if let Some(alt) = pending_data
            .get("alt")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            embed["alt"] = json!(alt);
        }
        record["embed"] = embed;
        create_post_record(self, rt, ctx, pds, record).await
    }

    async fn comment(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        parent_post_id: &str,
        last_comment_id: Option<&str>,
        comment: &PostInput,
    ) -> Result<PublishOutcome, ProviderError> {
        let parent_uri = last_comment_id.unwrap_or(parent_post_id);
        // Resolve parent & root strong refs via public AppView getPosts
        let url = format!(
            "{PUBLIC_APPVIEW}/xrpc/app.bsky.feed.getPosts?uris={}",
            urlencoding::encode(parent_uri)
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
        let parent_post = val
            .pointer("/posts/0")
            .ok_or_else(|| ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: format!("Could not resolve parent Bluesky post {parent_uri}"),
                raw_body: resp.text(),
            })?;
        let parent_cid = parent_post
            .get("cid")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let parent_ref = json!({ "uri": parent_uri, "cid": parent_cid });
        let root_ref = parent_post
            .pointer("/record/reply/root")
            .filter(|v| !v.is_null())
            .cloned()
            .unwrap_or_else(|| parent_ref.clone());

        build_and_publish(
            self,
            rt,
            ctx,
            comment,
            Some(json!({ "root": root_ref, "parent": parent_ref })),
        )
        .await
    }

    async fn post_analytics(
        &self,
        rt: &ProviderRuntime<'_>,
        _ctx: &IntegrationContext,
        post_id: &str,
    ) -> Result<Vec<AnalyticsSeries>, ProviderError> {
        // Public AppView — NO auth header needed!
        let url = format!(
            "{PUBLIC_APPVIEW}/xrpc/app.bsky.feed.getPosts?uris={}",
            urlencoding::encode(post_id)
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
        let p = val.pointer("/posts/0").cloned().unwrap_or_default();
        let today = chrono::DateTime::from_timestamp(rt.now_unix, 0)
            .map(|dt| dt.format("%Y-%m-%d").to_string())
            .unwrap_or_else(|| "1970-01-01".to_string());

        let metrics = [
            ("likeCount", "Likes"),
            ("repostCount", "Reposts"),
            ("replyCount", "Replies"),
            ("quoteCount", "Quotes"),
            ("bookmarkCount", "Bookmarks"),
        ];
        Ok(metrics
            .iter()
            .map(|(k, label)| {
                let v = p.get(*k).and_then(|x| x.as_f64()).unwrap_or(0.0);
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
    fn bluesky_utf8_byte_offsets_with_emojis_and_multibyte_chars() {
        // "🚀 日本語 " = 4 + 1 + 9 + 1 = 15 UTF-8 bytes
        let text = "🚀 日本語 #rustlang @alice.bsky.social https://example.com/ok!";
        let spans = detect_facet_spans(text);
        assert_eq!(spans.len(), 3);

        assert_eq!(spans[0].kind, RawFacetKind::Tag("rustlang".into()));
        assert_eq!(&text[spans[0].byte_start..spans[0].byte_end], "#rustlang");
        assert_eq!(spans[0].byte_start, 15);
        assert_eq!(spans[0].byte_end, 24);

        assert_eq!(
            spans[1].kind,
            RawFacetKind::Mention("alice.bsky.social".into())
        );
        assert_eq!(
            &text[spans[1].byte_start..spans[1].byte_end],
            "@alice.bsky.social"
        );

        assert_eq!(
            spans[2].kind,
            RawFacetKind::Link("https://example.com/ok".into())
        );
        assert_eq!(
            &text[spans[2].byte_start..spans[2].byte_end],
            "https://example.com/ok"
        );
    }

    #[test]
    fn bluesky_enforces_300_grapheme_cap() {
        let provider = BlueskyProvider;
        // Family emoji ZWJ sequence = 1 grapheme cluster, 7 Unicode scalar values, 25 UTF-8 bytes!
        let family = "👨‍👩‍👧‍👦";
        let post_ok = PostInput {
            post_db_id: "p1".into(),
            account_id: "did:plc:1".into(),
            message: family.repeat(300),
            title: None,
            media: vec![],
            settings: json!({}),
            idempotency_key: None,
        };
        assert!(provider.validate_post(&post_ok, &[]).is_ok());

        let post_over = PostInput {
            message: family.repeat(301),
            ..post_ok
        };
        let errs = provider.validate_post(&post_over, &[]).unwrap_err();
        assert!(errs[0].message.contains("300 graphemes"));
    }
}
