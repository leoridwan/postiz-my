//! Social platform provider trait, honest capabilities, typed error classification,
//! and registry for all 13 P0 + 9 P1 platforms.

pub mod bluesky;
pub mod community;
pub mod discord;
pub mod facebook;
pub mod gmb;
pub mod instagram;
pub mod linkedin;
pub mod mastodon;
pub mod pinterest;
pub mod publishing_blogs;
pub mod reddit;
pub mod telegram;
pub mod threads;
pub mod tiktok;
pub mod x;
pub mod youtube;

use crate::ports::{HttpClient, ObjectStorage};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Debug, Clone, Serialize, Deserialize, thiserror::Error)]
pub enum ProviderError {
    #[error("retryable error ({provider}): {message}")]
    Retryable {
        provider: &'static str,
        message: String,
        raw_body: String,
    },

    #[error("rate limited ({provider}): {message}")]
    RateLimited {
        provider: &'static str,
        message: String,
        retry_after_secs: Option<u64>,
        raw_body: String,
    },

    #[error("token refresh needed ({provider}): {message}")]
    RefreshNeeded {
        provider: &'static str,
        message: String,
        raw_body: String,
    },

    #[error("channel disconnect required ({provider}): {message}")]
    Disconnect {
        provider: &'static str,
        message: String,
        raw_body: String,
    },

    #[error("published with follow-up error ({provider}): {message}")]
    PublishedWithError {
        provider: &'static str,
        post_id: String,
        release_url: String,
        message: String,
    },

    #[error("fatal error ({provider}): {message}")]
    Fatal {
        provider: &'static str,
        message: String,
        raw_body: String,
    },
}

impl ProviderError {
    pub fn outcome_code(&self) -> &'static str {
        match self {
            ProviderError::Retryable { .. } => "retryable_error",
            ProviderError::RateLimited { .. } => "rate_limited",
            ProviderError::RefreshNeeded { .. } | ProviderError::Disconnect { .. } => "auth_error",
            ProviderError::PublishedWithError { .. } => "success",
            ProviderError::Fatal { .. } => "fatal_error",
        }
    }

    pub fn remediation_hint(&self) -> String {
        match self {
            ProviderError::Retryable { provider, .. } => {
                format!("Temporary {provider} API issue — postiz-my will automatically retry with backoff.")
            }
            ProviderError::RateLimited {
                retry_after_secs,
                provider,
                ..
            } => match retry_after_secs {
                Some(s) => {
                    format!("{provider} rate limit reached. Automatically retrying after {s}s.")
                }
                None => format!("{provider} rate limit reached. Spread posts out or retry later."),
            },
            ProviderError::RefreshNeeded { provider, .. } => {
                format!("{provider} access token expired. Refreshing automatically or reconnect channel in Channels.")
            }
            ProviderError::Disconnect { provider, .. } => {
                format!("{provider} requires manual reconnection (account checkpoint, revoked access, or role change).")
            }
            ProviderError::PublishedWithError { .. } => {
                "Post was published live, but an optional follow-up step failed. Do not republish."
                    .to_string()
            }
            ProviderError::Fatal { message, .. } => {
                format!("Fix post content/settings and retry: {message}")
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthKind {
    OAuth2,
    OAuth2Pkce,
    OAuth2DynamicInstance,
    AtProtoAppPassword,
    ApiKey,
    BasicAuth,
    BotPairing,
    WebhookOrBot,
    UsernamePasswordJwt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaUploadMode {
    None,
    UrlPull,
    UrlPullVerifiedDomain,
    Multipart,
    ChunkedResumable,
    Hybrid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EditorKind {
    Plain,
    Markdown,
    Html,
}

#[derive(Debug, Clone, Serialize)]
pub struct CustomFieldSpec {
    pub key: &'static str,
    pub label: &'static str,
    pub placeholder: &'static str,
    pub secret: bool,
    pub required: bool,
    pub default_value: Option<&'static str>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Capabilities {
    pub identifier: &'static str,
    pub display_name: &'static str,
    pub tier: &'static str,     // "P0" | "P1"
    pub category: &'static str, // "social" | "video" | "community" | "blog" | "local"
    pub color: &'static str,
    pub auth_kind: AuthKind,
    pub editor: EditorKind,
    pub media_upload_mode: MediaUploadMode,
    pub env_client_id_var: Option<&'static str>,
    pub env_client_secret_var: Option<&'static str>,
    pub required_scopes: &'static [&'static str],
    pub custom_fields: &'static [CustomFieldSpec],

    pub requires_two_step_target: bool,
    pub supports_multi_target_add: bool,
    pub supports_token_refresh: bool,
    pub requires_proactive_cron_refresh: bool,
    pub supports_idempotency_key: bool,

    pub supports_text_only: bool,
    pub supports_images: bool,
    pub max_images: u8,
    pub supports_video: bool,
    pub max_videos: u8,
    pub supports_mixed_media: bool,
    pub supports_carousel: bool,
    pub supports_stories: bool,
    pub supports_threads_or_comments: bool,
    pub supports_media_in_comments: bool,
    pub supports_alt_text: bool,
    pub supports_ai_disclosure: bool,
    pub max_chars_text: usize,
    pub max_chars_with_media: usize,
    pub count_chars_as_graphemes: bool,

    pub supports_account_analytics: bool,
    pub account_analytics_days: &'static [u16],
    pub supports_post_analytics: bool,

    pub deprecated: bool,
    pub caveats: &'static [&'static str],
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ClientConfig {
    pub client_id: String,
    pub client_secret: Option<String>,
    pub redirect_uri: String,
    pub instance_url: Option<String>,
    pub extra: HashMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthUrlResponse {
    pub url: String,
    pub state: String,
    pub code_verifier: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AuthenticateParams {
    pub code: String,
    pub code_verifier: Option<String>,
    pub state: Option<String>,
    pub custom_fields: HashMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthTokenDetails {
    pub account_id: String,
    pub name: String,
    pub username: String,
    pub picture_url: Option<String>,
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_in_secs: Option<i64>,
    pub granted_scopes: Vec<String>,
    pub instance_url: Option<String>,
    pub metadata: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaItem {
    pub storage_key: Option<String>,
    pub url: String,
    pub mime_type: String,
    pub size_bytes: Option<u64>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub alt_text: Option<String>,
    pub thumbnail_url: Option<String>,
    pub thumbnail_timestamp_ms: Option<u64>,
}

impl MediaItem {
    pub fn is_video(&self) -> bool {
        self.mime_type.starts_with("video/")
    }
    pub fn is_image(&self) -> bool {
        self.mime_type.starts_with("image/")
    }
    pub fn is_pdf(&self) -> bool {
        self.mime_type == "application/pdf"
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PostInput {
    pub post_db_id: String,
    pub account_id: String,
    pub message: String,
    pub title: Option<String>,
    pub media: Vec<MediaItem>,
    pub settings: Value,
    pub idempotency_key: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IntegrationContext {
    pub integration_id: String,
    pub account_id: String,
    pub profile_handle: String,
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub instance_url: Option<String>,
    pub metadata: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum PublishOutcome {
    Completed {
        post_id: String,
        release_url: String,
    },
    Pending {
        pending_data: Value,
        poll_after_secs: u64,
    },
    Ready {
        pending_data: Value,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TargetOption {
    pub id: String,
    pub name: String,
    pub username: Option<String>,
    pub picture_url: Option<String>,
    #[serde(default, skip_serializing)]
    pub access_token: Option<String>,
    pub metadata: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalyticsPoint {
    pub date: String,
    pub value: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalyticsSeries {
    pub label: String,
    pub metric_key: String,
    pub total: f64,
    pub points: Vec<AnalyticsPoint>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ValidationIssue {
    pub field: String,
    pub message: String,
}

/// Media reader passed to providers: reads directly from `ObjectStorage` (R2/Local FS)
/// without SSRF-prone self-fetches, and resolves public HTTPS URLs for URL-pull APIs.
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
pub trait MediaSource: Send + Sync {
    async fn size_bytes(&self, item: &MediaItem) -> Result<u64, ProviderError>;
    async fn read_range(
        &self,
        item: &MediaItem,
        start: u64,
        end_inclusive: u64,
    ) -> Result<Vec<u8>, ProviderError>;
    async fn read_all_capped(
        &self,
        item: &MediaItem,
        max_bytes: u64,
    ) -> Result<Vec<u8>, ProviderError>;
    fn public_https_url(&self, item: &MediaItem) -> Result<String, ProviderError>;
}

pub struct StorageMediaSource<'a> {
    pub storage: &'a dyn ObjectStorage,
    pub http: &'a dyn HttpClient,
}

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl<'a> MediaSource for StorageMediaSource<'a> {
    async fn size_bytes(&self, item: &MediaItem) -> Result<u64, ProviderError> {
        if let Some(sz) = item.size_bytes {
            if sz > 0 {
                return Ok(sz);
            }
        }
        if let Some(key) = &item.storage_key {
            if let Ok(Some(sz)) = self.storage.head_size(key).await {
                return Ok(sz);
            }
        }
        Err(ProviderError::Fatal {
            provider: "media",
            message: format!("Unable to determine media size for {}", item.url),
            raw_body: String::new(),
        })
    }

    async fn read_range(
        &self,
        item: &MediaItem,
        start: u64,
        end_inclusive: u64,
    ) -> Result<Vec<u8>, ProviderError> {
        if let Some(key) = &item.storage_key {
            return self
                .storage
                .get_range(key, start, end_inclusive)
                .await
                .map_err(|e| ProviderError::Retryable {
                    provider: "media",
                    message: e.to_string(),
                    raw_body: String::new(),
                });
        }
        let req = crate::ports::HttpRequest::new(crate::ports::HttpMethod::Get, &item.url)
            .header("Range", format!("bytes={start}-{end_inclusive}"));
        let resp = self
            .http
            .send(req)
            .await
            .map_err(|e| ProviderError::Retryable {
                provider: "media",
                message: e.to_string(),
                raw_body: String::new(),
            })?;
        if resp.status >= 400 {
            return Err(ProviderError::Fatal {
                provider: "media",
                message: format!("Failed to fetch media range ({})", resp.status),
                raw_body: resp.text(),
            });
        }
        Ok(resp.body)
    }

    async fn read_all_capped(
        &self,
        item: &MediaItem,
        max_bytes: u64,
    ) -> Result<Vec<u8>, ProviderError> {
        if let Some(key) = &item.storage_key {
            let (_, bytes) = self
                .storage
                .get(key)
                .await
                .map_err(|e| ProviderError::Retryable {
                    provider: "media",
                    message: e.to_string(),
                    raw_body: String::new(),
                })?
                .ok_or_else(|| ProviderError::Fatal {
                    provider: "media",
                    message: format!("Media object '{key}' not found in storage"),
                    raw_body: String::new(),
                })?;
            if (bytes.len() as u64) > max_bytes {
                return Err(ProviderError::Fatal {
                    provider: "media",
                    message: format!(
                        "Media file ({} bytes) exceeds maximum allowed size ({} bytes)",
                        bytes.len(),
                        max_bytes
                    ),
                    raw_body: String::new(),
                });
            }
            return Ok(bytes);
        }
        let req = crate::ports::HttpRequest::new(crate::ports::HttpMethod::Get, &item.url);
        let resp = self
            .http
            .send(req)
            .await
            .map_err(|e| ProviderError::Retryable {
                provider: "media",
                message: e.to_string(),
                raw_body: String::new(),
            })?;
        if resp.status >= 400 {
            return Err(ProviderError::Fatal {
                provider: "media",
                message: format!("Failed to download media ({})", resp.status),
                raw_body: resp.text(),
            });
        }
        if (resp.body.len() as u64) > max_bytes {
            return Err(ProviderError::Fatal {
                provider: "media",
                message: format!("Media exceeds max size of {max_bytes} bytes"),
                raw_body: String::new(),
            });
        }
        Ok(resp.body)
    }

    fn public_https_url(&self, item: &MediaItem) -> Result<String, ProviderError> {
        let candidate = if let Some(key) = &item.storage_key {
            self.storage.public_url(key)
        } else {
            item.url.clone()
        };
        if !candidate.starts_with("https://") && !candidate.starts_with("http://") {
            return Err(ProviderError::Fatal {
                provider: "media",
                message: format!("Media URL must be a publicly reachable HTTP(S) URL: {candidate}"),
                raw_body: String::new(),
            });
        }
        Ok(candidate)
    }
}

pub struct ProviderRuntime<'a> {
    pub http: &'a dyn HttpClient,
    pub media: &'a dyn MediaSource,
    pub config: &'a ClientConfig,
    pub now_unix: i64,
}

/// Core dual-target (`wasm32` + native) trait implemented by every social platform provider.
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
pub trait SocialProvider: Send + Sync {
    fn capabilities(&self) -> Capabilities;

    fn validate_post(
        &self,
        post: &PostInput,
        comments: &[PostInput],
    ) -> Result<(), Vec<ValidationIssue>>;

    fn classify_error(
        &self,
        status: u16,
        body: &str,
        retry_after_header: Option<u64>,
    ) -> ProviderError;

    async fn generate_auth_url(
        &self,
        rt: &ProviderRuntime<'_>,
    ) -> Result<AuthUrlResponse, ProviderError>;

    async fn authenticate(
        &self,
        rt: &ProviderRuntime<'_>,
        params: AuthenticateParams,
    ) -> Result<AuthTokenDetails, ProviderError>;

    async fn refresh_token(
        &self,
        _rt: &ProviderRuntime<'_>,
        _refresh_token: &str,
        _ctx: Option<&IntegrationContext>,
    ) -> Result<AuthTokenDetails, ProviderError> {
        Err(ProviderError::Fatal {
            provider: self.capabilities().identifier,
            message: "This platform does not support programmatic token refresh; please reconnect."
                .into(),
            raw_body: String::new(),
        })
    }

    /// Optional 2-step target discovery (Facebook Pages, IG Business accounts, LinkedIn Orgs,
    /// YouTube Channels, Pinterest Boards, Discord/Slack Channels, Tumblr Blogs, GMB Locations).
    async fn list_targets(
        &self,
        _rt: &ProviderRuntime<'_>,
        _ctx: &IntegrationContext,
    ) -> Result<Vec<TargetOption>, ProviderError> {
        Ok(Vec::new())
    }

    async fn post(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        post: &PostInput,
    ) -> Result<PublishOutcome, ProviderError>;

    async fn check_post_status(
        &self,
        _rt: &ProviderRuntime<'_>,
        _ctx: &IntegrationContext,
        _pending_data: &Value,
    ) -> Result<PublishOutcome, ProviderError> {
        Err(ProviderError::Fatal {
            provider: self.capabilities().identifier,
            message: "check_post_status is not applicable to synchronous providers".into(),
            raw_body: String::new(),
        })
    }

    async fn finalize_post(
        &self,
        _rt: &ProviderRuntime<'_>,
        _ctx: &IntegrationContext,
        _pending_data: &Value,
    ) -> Result<PublishOutcome, ProviderError> {
        Err(ProviderError::Fatal {
            provider: self.capabilities().identifier,
            message: "finalize_post is not applicable to synchronous providers".into(),
            raw_body: String::new(),
        })
    }

    async fn comment(
        &self,
        _rt: &ProviderRuntime<'_>,
        _ctx: &IntegrationContext,
        _parent_post_id: &str,
        _last_comment_id: Option<&str>,
        _comment: &PostInput,
    ) -> Result<PublishOutcome, ProviderError> {
        Err(ProviderError::Fatal {
            provider: self.capabilities().identifier,
            message: "Comments/threads are not supported by this platform's official API".into(),
            raw_body: String::new(),
        })
    }

    async fn analytics(
        &self,
        _rt: &ProviderRuntime<'_>,
        _ctx: &IntegrationContext,
        _days: u16,
    ) -> Result<Vec<AnalyticsSeries>, ProviderError> {
        Ok(Vec::new())
    }

    async fn post_analytics(
        &self,
        _rt: &ProviderRuntime<'_>,
        _ctx: &IntegrationContext,
        _post_id: &str,
    ) -> Result<Vec<AnalyticsSeries>, ProviderError> {
        Ok(Vec::new())
    }
}

/// Helper: standard capability-driven validation shared across providers before platform-specific checks.
pub fn validate_against_capabilities(
    caps: &Capabilities,
    post: &PostInput,
    comments: &[PostInput],
) -> Vec<ValidationIssue> {
    use unicode_segmentation::UnicodeSegmentation;
    let mut issues = Vec::new();
    let img_count = post.media.iter().filter(|m| m.is_image()).count();
    let vid_count = post.media.iter().filter(|m| m.is_video()).count();
    let has_media = !post.media.is_empty();

    let text_len = if caps.count_chars_as_graphemes {
        post.message.graphemes(true).count()
    } else {
        post.message.chars().count()
    };
    let limit = if has_media {
        caps.max_chars_with_media
    } else {
        caps.max_chars_text
    };
    if text_len > limit {
        issues.push(ValidationIssue {
            field: "content".into(),
            message: format!(
                "{} allows at most {limit} {} (got {text_len})",
                caps.display_name,
                if caps.count_chars_as_graphemes {
                    "graphemes"
                } else {
                    "characters"
                }
            ),
        });
    }

    if !has_media && !caps.supports_text_only {
        issues.push(ValidationIssue {
            field: "media".into(),
            message: format!(
                "{} requires at least one image or video attachment",
                caps.display_name
            ),
        });
    }

    if img_count > 0 && !caps.supports_images {
        issues.push(ValidationIssue {
            field: "media".into(),
            message: format!("{} does not support image posts", caps.display_name),
        });
    } else if img_count > caps.max_images as usize {
        issues.push(ValidationIssue {
            field: "media".into(),
            message: format!(
                "{} allows at most {} image(s) per post (got {img_count})",
                caps.display_name, caps.max_images
            ),
        });
    }

    if vid_count > 0 && !caps.supports_video {
        issues.push(ValidationIssue {
            field: "media".into(),
            message: format!("{} does not support video posts", caps.display_name),
        });
    } else if vid_count > caps.max_videos as usize {
        issues.push(ValidationIssue {
            field: "media".into(),
            message: format!(
                "{} allows at most {} video(s) per post (got {vid_count})",
                caps.display_name, caps.max_videos
            ),
        });
    }

    if img_count > 0 && vid_count > 0 && !caps.supports_mixed_media {
        issues.push(ValidationIssue {
            field: "media".into(),
            message: format!(
                "{} does not support mixing images and videos in one post",
                caps.display_name
            ),
        });
    }

    if !comments.is_empty() && !caps.supports_threads_or_comments {
        issues.push(ValidationIssue {
            field: "comments".into(),
            message: format!(
                "{} API does not support automated first comments or threads",
                caps.display_name
            ),
        });
    }

    for (idx, c) in comments.iter().enumerate() {
        if !c.media.is_empty() && !caps.supports_media_in_comments {
            issues.push(ValidationIssue {
                field: format!("comments[{idx}].media"),
                message: format!(
                    "{} does not support media attachments in comments",
                    caps.display_name
                ),
            });
        }
    }

    issues
}

/// Cryptographically random URL-safe state & PKCE helpers for OAuth flows.
pub fn random_urlsafe(byte_len: usize) -> String {
    use base64::Engine;
    let mut buf = vec![0u8; byte_len];
    let _ = getrandom::getrandom(&mut buf);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(buf)
}

pub fn pkce_s256_challenge(verifier: &str) -> String {
    use base64::Engine;
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(verifier.as_bytes());
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest)
}

/// Central registry of all 22+ social platform providers.
pub struct ProviderRegistry {
    providers: Vec<Arc<dyn SocialProvider>>,
}

impl Default for ProviderRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ProviderRegistry {
    pub fn new() -> Self {
        let providers: Vec<Arc<dyn SocialProvider>> = vec![
            // P0 Core Platforms (13 platforms, 16 provider IDs including variants)
            Arc::new(facebook::FacebookProvider),
            Arc::new(instagram::InstagramGraphProvider),
            Arc::new(instagram::InstagramStandaloneProvider),
            Arc::new(x::XProvider),
            Arc::new(linkedin::LinkedInPersonalProvider),
            Arc::new(linkedin::LinkedInPageProvider),
            Arc::new(tiktok::TikTokProvider),
            Arc::new(youtube::YouTubeProvider),
            Arc::new(pinterest::PinterestProvider),
            Arc::new(reddit::RedditProvider),
            Arc::new(threads::ThreadsProvider),
            Arc::new(telegram::TelegramProvider),
            Arc::new(discord::DiscordProvider),
            Arc::new(mastodon::MastodonProvider::default_instance()),
            Arc::new(mastodon::MastodonProvider::custom_instance()),
            Arc::new(bluesky::BlueskyProvider),
            // P1 Extended Platforms (9 platforms)
            Arc::new(community::SlackProvider),
            Arc::new(publishing_blogs::DevToProvider),
            Arc::new(publishing_blogs::HashnodeProvider),
            Arc::new(publishing_blogs::MediumProvider),
            Arc::new(publishing_blogs::WordPressProvider),
            Arc::new(community::TumblrProvider),
            Arc::new(community::DribbbleProvider),
            Arc::new(community::LemmyProvider),
            Arc::new(gmb::GmbProvider),
        ];
        Self { providers }
    }

    pub fn get(&self, identifier: &str) -> Option<Arc<dyn SocialProvider>> {
        self.providers
            .iter()
            .find(|p| p.capabilities().identifier == identifier)
            .cloned()
    }

    pub fn list_capabilities(&self) -> Vec<Capabilities> {
        self.providers.iter().map(|p| p.capabilities()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn c3_target_option_never_serializes_access_token() {
        let target = TargetOption {
            id: "page_123".into(),
            name: "Acme Page".into(),
            username: Some("acme".into()),
            picture_url: None,
            access_token: Some("EAAB_SUPER_SECRET_PAGE_TOKEN".into()),
            metadata: serde_json::json!({ "category": "Brand" }),
        };
        let serialized = serde_json::to_string(&target).unwrap();
        assert!(!serialized.contains("EAAB_SUPER_SECRET_PAGE_TOKEN"));
        assert!(!serialized.contains("access_token"));
        assert!(serialized.contains("page_123"));
    }
}
