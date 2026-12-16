//! Blog & long-form publishing P1 providers: Dev.to (`devto`), Hashnode (`hashnode`),
//! Medium (`medium` — honestly marked `deprecated: true`), and self-hosted WordPress (`wordpress`).

use crate::ports::{HttpMethod, HttpRequest};
use crate::providers::mastodon::validate_instance_url;
use crate::providers::{
    validate_against_capabilities, AnalyticsPoint, AnalyticsSeries, AuthKind, AuthTokenDetails,
    AuthUrlResponse, AuthenticateParams, Capabilities, CustomFieldSpec, EditorKind,
    IntegrationContext, MediaUploadMode, PostInput, ProviderError, ProviderRuntime, PublishOutcome,
    SocialProvider, TargetOption, ValidationIssue,
};
use async_trait::async_trait;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::{json, Value};

// ===========================================================================
// 1. Dev.to (`devto`) — Forem API v1
// ===========================================================================

const DEVTO_API_BASE: &str = "https://dev.to/api";
const DEVTO_FIELDS: &[CustomFieldSpec] = &[CustomFieldSpec {
    key: "api_key",
    label: "Dev.to API Key",
    placeholder: "Generate in Dev.to Settings -> Extensions",
    secret: true,
    required: true,
    default_value: None,
}];

pub struct DevToProvider;

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl SocialProvider for DevToProvider {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            identifier: "devto",
            display_name: "Dev.to",
            tier: "P1",
            category: "blog",
            color: "#0A0A0A",
            auth_kind: AuthKind::ApiKey,
            editor: EditorKind::Markdown,
            media_upload_mode: MediaUploadMode::UrlPull,
            env_client_id_var: None,
            env_client_secret_var: None,
            required_scopes: &[],
            custom_fields: DEVTO_FIELDS,
            requires_two_step_target: false,
            supports_multi_target_add: false,
            supports_token_refresh: false,
            requires_proactive_cron_refresh: false,
            supports_idempotency_key: false,
            supports_text_only: true,
            supports_images: true,
            max_images: 1,
            supports_video: false,
            max_videos: 0,
            supports_mixed_media: false,
            supports_carousel: false,
            supports_stories: false,
            supports_threads_or_comments: false,
            supports_media_in_comments: false,
            supports_alt_text: false,
            supports_ai_disclosure: false,
            max_chars_text: 100_000,
            max_chars_with_media: 100_000,
            count_chars_as_graphemes: false,
            supports_account_analytics: false,
            account_analytics_days: &[],
            supports_post_analytics: true,
            deprecated: false,
            caveats: &[
                "Supports at most 4 lowercase alphanumeric tags per article.",
                "Cover image uses public HTTPS URL-pull; no binary media upload endpoint.",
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
                message: "Dev.to articles require a title.".into(),
            });
        }
        if let Some(tags) = post.settings.get("tags").and_then(|v| v.as_array()) {
            if tags.len() > 4 {
                issues.push(ValidationIssue {
                    field: "settings.tags".into(),
                    message: "Dev.to allows at most 4 tags per article.".into(),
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
        if status == 401 {
            return ProviderError::RefreshNeeded {
                provider: "devto",
                message: format!("Invalid Dev.to API key: {body}"),
                raw_body: body.to_string(),
            };
        }
        if status == 429 {
            return ProviderError::RateLimited {
                provider: "devto",
                message: "Dev.to rate limit reached (10 articles/30s).".into(),
                retry_after_secs: retry_after_header.or(Some(30)),
                raw_body: body.to_string(),
            };
        }
        if status >= 500 {
            return ProviderError::Retryable {
                provider: "devto",
                message: format!("Dev.to server error (HTTP {status})"),
                raw_body: body.to_string(),
            };
        }
        ProviderError::Fatal {
            provider: "devto",
            message: format!("Dev.to API error (HTTP {status}): {body}"),
            raw_body: body.to_string(),
        }
    }

    async fn generate_auth_url(
        &self,
        _rt: &ProviderRuntime<'_>,
    ) -> Result<AuthUrlResponse, ProviderError> {
        Ok(AuthUrlResponse {
            url: "https://dev.to/settings/extensions".into(),
            state: "api-key".into(),
            code_verifier: None,
        })
    }

    async fn authenticate(
        &self,
        rt: &ProviderRuntime<'_>,
        params: AuthenticateParams,
    ) -> Result<AuthTokenDetails, ProviderError> {
        let api_key = params
            .custom_fields
            .get("api_key")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| ProviderError::Fatal {
                provider: "devto",
                message: "Dev.to api_key is required.".into(),
                raw_body: String::new(),
            })?;
        let resp = rt
            .http
            .send(
                HttpRequest::new(HttpMethod::Get, format!("{DEVTO_API_BASE}/users/me"))
                    .header("api-key", api_key)
                    .header("Accept", "application/vnd.forem.api-v1+json")
                    .header("User-Agent", "postiz-my/1.0"),
            )
            .await
            .map_err(|e| ProviderError::Retryable {
                provider: "devto",
                message: e.to_string(),
                raw_body: String::new(),
            })?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let me = resp.json().unwrap_or_default();
        let id = me
            .get("id")
            .and_then(|v| v.as_u64())
            .map(|n| n.to_string())
            .unwrap_or_default();
        let username = me
            .get("username")
            .and_then(|v| v.as_str())
            .unwrap_or(&id)
            .to_string();
        let name = me
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or(&username)
            .to_string();
        let pic = me
            .get("profile_image")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        Ok(AuthTokenDetails {
            account_id: id,
            name,
            username,
            picture_url: pic,
            access_token: api_key.to_string(),
            refresh_token: None,
            expires_in_secs: None,
            granted_scopes: Vec::new(),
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
        let title = post
            .title
            .as_deref()
            .or_else(|| post.settings.get("title").and_then(|v| v.as_str()))
            .unwrap_or("Untitled Article");
        let mut article = json!({
            "title": title,
            "body_markdown": post.message,
            "published": post.settings.get("published").and_then(|v| v.as_bool()).unwrap_or(true),
        });
        if let Some(img) = post.media.first() {
            article["main_image"] = json!(rt.media.public_https_url(img)?);
        }
        if let Some(tags) = post.settings.get("tags").and_then(|v| v.as_array()) {
            let clean: Vec<String> = tags
                .iter()
                .filter_map(|v| v.as_str())
                .take(4)
                .map(|t| {
                    t.chars()
                        .filter(|c| c.is_ascii_alphanumeric())
                        .collect::<String>()
                        .to_ascii_lowercase()
                })
                .filter(|t| !t.is_empty())
                .collect();
            if !clean.is_empty() {
                article["tags"] = json!(clean);
            }
        }
        if let Some(org_id) = post
            .settings
            .get("organization_id")
            .and_then(|v| v.as_i64())
        {
            article["organization_id"] = json!(org_id);
        }
        if let Some(canon) = post
            .settings
            .get("canonical_url")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            article["canonical_url"] = json!(canon);
        }

        let resp = rt
            .http
            .send(
                HttpRequest::new(HttpMethod::Post, format!("{DEVTO_API_BASE}/articles"))
                    .header("api-key", &ctx.access_token)
                    .header("Accept", "application/vnd.forem.api-v1+json")
                    .header("User-Agent", "postiz-my/1.0")
                    .json(json!({ "article": article })),
            )
            .await
            .map_err(|e| ProviderError::Retryable {
                provider: "devto",
                message: e.to_string(),
                raw_body: String::new(),
            })?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let val = resp.json().unwrap_or_default();
        let id = val
            .get("id")
            .and_then(|v| v.as_u64())
            .map(|n| n.to_string())
            .ok_or_else(|| ProviderError::Fatal {
                provider: "devto",
                message: "Dev.to /api/articles response missing id".into(),
                raw_body: resp.text(),
            })?;
        let url = val
            .get("url")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("https://dev.to/{}/{id}", ctx.profile_handle));
        Ok(PublishOutcome::Completed {
            post_id: id,
            release_url: url,
        })
    }

    async fn post_analytics(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        post_id: &str,
    ) -> Result<Vec<AnalyticsSeries>, ProviderError> {
        let url = format!(
            "{DEVTO_API_BASE}/analytics/totals?article_id={}",
            urlencoding::encode(post_id)
        );
        let resp = rt
            .http
            .send(
                HttpRequest::new(HttpMethod::Get, url)
                    .header("api-key", &ctx.access_token)
                    .header("Accept", "application/vnd.forem.api-v1+json")
                    .header("User-Agent", "postiz-my/1.0"),
            )
            .await
            .map_err(|e| ProviderError::Retryable {
                provider: "devto",
                message: e.to_string(),
                raw_body: String::new(),
            })?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let val = resp.json().unwrap_or_default();
        let today = chrono::DateTime::from_timestamp(rt.now_unix, 0)
            .map(|dt| dt.format("%Y-%m-%d").to_string())
            .unwrap_or_else(|| "1970-01-01".to_string());

        let views = val
            .pointer("/page_views/total")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);
        let reactions_total = val
            .pointer("/reactions/total")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);
        let readinglist = val
            .pointer("/reactions/readinglist")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);
        let likes = (reactions_total - readinglist).max(0.0);
        let comments = val
            .pointer("/comments/total")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);

        Ok(vec![
            AnalyticsSeries {
                label: "Page Views".into(),
                metric_key: "page_views".into(),
                total: views,
                points: vec![AnalyticsPoint {
                    date: today.clone(),
                    value: views,
                }],
            },
            AnalyticsSeries {
                label: "Likes".into(),
                metric_key: "likes".into(),
                total: likes,
                points: vec![AnalyticsPoint {
                    date: today.clone(),
                    value: likes,
                }],
            },
            AnalyticsSeries {
                label: "Bookmarks".into(),
                metric_key: "bookmarks".into(),
                total: readinglist,
                points: vec![AnalyticsPoint {
                    date: today.clone(),
                    value: readinglist,
                }],
            },
            AnalyticsSeries {
                label: "Comments".into(),
                metric_key: "comments".into(),
                total: comments,
                points: vec![AnalyticsPoint {
                    date: today,
                    value: comments,
                }],
            },
        ])
    }
}

// ===========================================================================
// 2. Hashnode (`hashnode`) — Production GraphQL `https://gql.hashnode.com`
// ===========================================================================

pub const HASHNODE_GQL_URL: &str = "https://gql.hashnode.com";
const HASHNODE_FIELDS: &[CustomFieldSpec] = &[CustomFieldSpec {
    key: "api_key",
    label: "Hashnode Personal Access Token (Pro plan required)",
    placeholder: "Generate in Hashnode Account -> Developer",
    secret: true,
    required: true,
    default_value: None,
}];

pub struct HashnodeProvider;

fn check_graphql_errors(
    provider: &HashnodeProvider,
    status: u16,
    raw: &str,
    retry_after: Option<u64>,
) -> Result<Value, ProviderError> {
    if status >= 400 {
        return Err(provider.classify_error(status, raw, retry_after));
    }
    let val: Value = serde_json::from_str(raw).unwrap_or_default();
    if let Some(errs) = val.get("errors").and_then(|v| v.as_array()) {
        if !errs.is_empty() {
            return Err(provider.classify_error(status, raw, retry_after));
        }
    }
    Ok(val)
}

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl SocialProvider for HashnodeProvider {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            identifier: "hashnode",
            display_name: "Hashnode",
            tier: "P1",
            category: "blog",
            color: "#2962FF",
            auth_kind: AuthKind::ApiKey,
            editor: EditorKind::Markdown,
            media_upload_mode: MediaUploadMode::UrlPull,
            env_client_id_var: None,
            env_client_secret_var: None,
            required_scopes: &[],
            custom_fields: HASHNODE_FIELDS,
            requires_two_step_target: false,
            supports_multi_target_add: false,
            supports_token_refresh: false,
            requires_proactive_cron_refresh: false,
            supports_idempotency_key: false,
            supports_text_only: true,
            supports_images: true,
            max_images: 1,
            supports_video: false,
            max_videos: 0,
            supports_mixed_media: false,
            supports_carousel: false,
            supports_stories: false,
            supports_threads_or_comments: false,
            supports_media_in_comments: false,
            supports_alt_text: false,
            supports_ai_disclosure: false,
            max_chars_text: 100_000,
            max_chars_with_media: 100_000,
            count_chars_as_graphemes: false,
            supports_account_analytics: false,
            account_analytics_days: &[],
            supports_post_analytics: true,
            deprecated: false,
            caveats: &[
                "Hashnode requires a Pro plan for GraphQL API access (free publications receive errors).",
                "Targets production endpoint https://gql.hashnode.com using coverImageOptions.",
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
                message: "Hashnode articles require a title.".into(),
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
        if status == 401 || body.contains("UNAUTHENTICATED") {
            return ProviderError::RefreshNeeded {
                provider: "hashnode",
                message: format!("Hashnode authentication error: {body}"),
                raw_body: body.to_string(),
            };
        }
        if status == 429 {
            return ProviderError::RateLimited {
                provider: "hashnode",
                message: "Hashnode GraphQL rate limit exceeded.".into(),
                retry_after_secs: retry_after_header.or(Some(60)),
                raw_body: body.to_string(),
            };
        }
        if status >= 500 {
            return ProviderError::Retryable {
                provider: "hashnode",
                message: format!("Hashnode transient error (HTTP {status})"),
                raw_body: body.to_string(),
            };
        }
        ProviderError::Fatal {
            provider: "hashnode",
            message: format!("Hashnode GraphQL error: {body}"),
            raw_body: body.to_string(),
        }
    }

    async fn generate_auth_url(
        &self,
        _rt: &ProviderRuntime<'_>,
    ) -> Result<AuthUrlResponse, ProviderError> {
        Ok(AuthUrlResponse {
            url: "https://hashnode.com/settings/developer".into(),
            state: "pat".into(),
            code_verifier: None,
        })
    }

    async fn authenticate(
        &self,
        rt: &ProviderRuntime<'_>,
        params: AuthenticateParams,
    ) -> Result<AuthTokenDetails, ProviderError> {
        let api_key = params
            .custom_fields
            .get("api_key")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| ProviderError::Fatal {
                provider: "hashnode",
                message: "Hashnode Personal Access Token is required.".into(),
                raw_body: String::new(),
            })?;
        let query = r#"query { me { id name username profilePicture publications(first: 50) { edges { node { id title } } } } }"#;
        let resp = rt
            .http
            .send(
                HttpRequest::new(HttpMethod::Post, HASHNODE_GQL_URL)
                    .header("Authorization", api_key)
                    .json(json!({ "query": query })),
            )
            .await
            .map_err(|e| ProviderError::Retryable {
                provider: "hashnode",
                message: e.to_string(),
                raw_body: String::new(),
            })?;
        let val = check_graphql_errors(self, resp.status, &resp.text(), resp.retry_after_secs())?;
        let me = val.pointer("/data/me").unwrap_or(&val);
        let id = me
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let username = me
            .get("username")
            .and_then(|v| v.as_str())
            .unwrap_or(&id)
            .to_string();
        let name = me
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or(&username)
            .to_string();
        let pic = me
            .get("profilePicture")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let default_pub = me
            .pointer("/publications/edges/0/node/id")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        Ok(AuthTokenDetails {
            account_id: id,
            name,
            username,
            picture_url: pic,
            access_token: api_key.to_string(),
            refresh_token: None,
            expires_in_secs: None,
            granted_scopes: Vec::new(),
            instance_url: None,
            metadata: json!({
                "publication_id": default_pub,
                "publications": me.pointer("/publications/edges"),
            }),
        })
    }

    async fn list_targets(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
    ) -> Result<Vec<TargetOption>, ProviderError> {
        let query = r#"query { me { publications(first: 50) { edges { node { id title } } } } }"#;
        let resp = rt
            .http
            .send(
                HttpRequest::new(HttpMethod::Post, HASHNODE_GQL_URL)
                    .header("Authorization", &ctx.access_token)
                    .json(json!({ "query": query })),
            )
            .await
            .map_err(|e| ProviderError::Retryable {
                provider: "hashnode",
                message: e.to_string(),
                raw_body: String::new(),
            })?;
        let val = check_graphql_errors(self, resp.status, &resp.text(), resp.retry_after_secs())?;
        let mut out = Vec::new();
        if let Some(edges) = val
            .pointer("/data/me/publications/edges")
            .and_then(|v| v.as_array())
        {
            for edge in edges {
                if let Some(node) = edge.get("node") {
                    if let Some(id) = node.get("id").and_then(|v| v.as_str()) {
                        let title = node.get("title").and_then(|v| v.as_str()).unwrap_or(id);
                        out.push(TargetOption {
                            id: id.to_string(),
                            name: title.to_string(),
                            username: None,
                            picture_url: None,
                            access_token: None,
                            metadata: json!({}),
                        });
                    }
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
        let publication_id = post
            .settings
            .get("publication_id")
            .or_else(|| post.settings.get("publication"))
            .and_then(|v| v.as_str())
            .or_else(|| ctx.metadata.get("publication_id").and_then(|v| v.as_str()))
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| ProviderError::Fatal {
                provider: "hashnode",
                message: "Hashnode requires a publication_id in settings.".into(),
                raw_body: String::new(),
            })?;
        let title = post
            .title
            .as_deref()
            .or_else(|| post.settings.get("title").and_then(|v| v.as_str()))
            .unwrap_or("Untitled Article");

        let mut input = json!({
            "title": title,
            "publicationId": publication_id,
            "contentMarkdown": post.message,
        });
        if let Some(sub) = post
            .settings
            .get("subtitle")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            input["subtitle"] = json!(sub);
        }
        if let Some(canon) = post
            .settings
            .get("canonical_url")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            input["originalArticleURL"] = json!(canon);
        }
        if let Some(img) = post.media.first() {
            input["coverImageOptions"] = json!({
                "coverImageURL": rt.media.public_https_url(img)?,
            });
        }
        if let Some(tags) = post.settings.get("tags").and_then(|v| v.as_array()) {
            let tag_objs: Vec<Value> = tags
                .iter()
                .filter_map(|v| v.as_str())
                .take(5)
                .map(|t| {
                    let slug = t.trim().to_ascii_lowercase().replace(' ', "-");
                    json!({ "slug": slug, "name": t.trim() })
                })
                .collect();
            if !tag_objs.is_empty() {
                input["tags"] = json!(tag_objs);
            }
        }

        let mutation = r#"mutation PublishPost($input: PublishPostInput!) { publishPost(input: $input) { post { id url } } }"#;
        let resp = rt
            .http
            .send(
                HttpRequest::new(HttpMethod::Post, HASHNODE_GQL_URL)
                    .header("Authorization", &ctx.access_token)
                    .json(json!({
                        "query": mutation,
                        "variables": { "input": input },
                    })),
            )
            .await
            .map_err(|e| ProviderError::Retryable {
                provider: "hashnode",
                message: e.to_string(),
                raw_body: String::new(),
            })?;
        let val = check_graphql_errors(self, resp.status, &resp.text(), resp.retry_after_secs())?;
        let post_obj = val.pointer("/data/publishPost/post").unwrap_or(&val);
        let id = post_obj
            .get("id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ProviderError::Fatal {
                provider: "hashnode",
                message: "Hashnode publishPost response missing post.id".into(),
                raw_body: resp.text(),
            })?
            .to_string();
        let url = post_obj
            .get("url")
            .and_then(|v| v.as_str())
            .unwrap_or("https://hashnode.com")
            .to_string();
        Ok(PublishOutcome::Completed {
            post_id: id,
            release_url: url,
        })
    }

    async fn post_analytics(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        post_id: &str,
    ) -> Result<Vec<AnalyticsSeries>, ProviderError> {
        let query = r#"query PostStats($id: ID!) { post(id: $id) { views reactionCount responseCount replyCount } }"#;
        let resp = rt
            .http
            .send(
                HttpRequest::new(HttpMethod::Post, HASHNODE_GQL_URL)
                    .header("Authorization", &ctx.access_token)
                    .json(json!({
                        "query": query,
                        "variables": { "id": post_id },
                    })),
            )
            .await
            .map_err(|e| ProviderError::Retryable {
                provider: "hashnode",
                message: e.to_string(),
                raw_body: String::new(),
            })?;
        let val = check_graphql_errors(self, resp.status, &resp.text(), resp.retry_after_secs())?;
        let p = val.pointer("/data/post").cloned().unwrap_or_default();
        let today = chrono::DateTime::from_timestamp(rt.now_unix, 0)
            .map(|dt| dt.format("%Y-%m-%d").to_string())
            .unwrap_or_else(|| "1970-01-01".to_string());
        let metrics = [
            ("views", "Views"),
            ("reactionCount", "Reactions"),
            ("responseCount", "Comments"),
            ("replyCount", "Replies"),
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

// ===========================================================================
// 3. Medium (`medium`) — DEPRECATED BY MEDIUM
// ===========================================================================

const MEDIUM_API_BASE: &str = "https://api.medium.com/v1";
const MEDIUM_FIELDS: &[CustomFieldSpec] = &[CustomFieldSpec {
    key: "api_key",
    label: "Legacy Medium Integration Token (Deprecated — no new tokens issued)",
    placeholder: "Existing legacy token only",
    secret: true,
    required: true,
    default_value: None,
}];

pub struct MediumProvider;

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl SocialProvider for MediumProvider {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            identifier: "medium",
            display_name: "Medium (Deprecated API)",
            tier: "P1",
            category: "blog",
            color: "#000000",
            auth_kind: AuthKind::ApiKey,
            editor: EditorKind::Markdown,
            media_upload_mode: MediaUploadMode::UrlPull,
            env_client_id_var: None,
            env_client_secret_var: None,
            required_scopes: &[],
            custom_fields: MEDIUM_FIELDS,
            requires_two_step_target: false,
            supports_multi_target_add: false,
            supports_token_refresh: false,
            requires_proactive_cron_refresh: false,
            supports_idempotency_key: false,
            supports_text_only: true,
            supports_images: true,
            max_images: 1,
            supports_video: false,
            max_videos: 0,
            supports_mixed_media: false,
            supports_carousel: false,
            supports_stories: false,
            supports_threads_or_comments: false,
            supports_media_in_comments: false,
            supports_alt_text: false,
            supports_ai_disclosure: false,
            max_chars_text: 100_000,
            max_chars_with_media: 100_000,
            count_chars_as_graphemes: false,
            supports_account_analytics: false,
            account_analytics_days: &[],
            supports_post_analytics: false,
            deprecated: true,
            caveats: &[
                "DEPRECATED: Medium archived its REST API and discontinued issuing new Integration Tokens.",
                "Only users holding an existing legacy Integration Token may still publish; Cloudflare challenges may still block requests.",
                "Medium never provided a public analytics API.",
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
                message: "Medium articles require a title.".into(),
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
            return ProviderError::Disconnect {
                provider: "medium",
                message: "Medium legacy Integration Token is invalid or revoked.".into(),
                raw_body: body.to_string(),
            };
        }
        if status == 429 {
            return ProviderError::RateLimited {
                provider: "medium",
                message: "Medium rate limit reached.".into(),
                retry_after_secs: retry_after_header.or(Some(300)),
                raw_body: body.to_string(),
            };
        }
        if status >= 500 {
            return ProviderError::Retryable {
                provider: "medium",
                message: format!("Medium transient error (HTTP {status})"),
                raw_body: body.to_string(),
            };
        }
        ProviderError::Fatal {
            provider: "medium",
            message: format!(
                "Medium API error (HTTP {status} — API is deprecated/restricted): {body}"
            ),
            raw_body: body.to_string(),
        }
    }

    async fn generate_auth_url(
        &self,
        _rt: &ProviderRuntime<'_>,
    ) -> Result<AuthUrlResponse, ProviderError> {
        Ok(AuthUrlResponse {
            url: "https://medium.com/me/settings/security".into(),
            state: "deprecated-legacy-token".into(),
            code_verifier: None,
        })
    }

    async fn authenticate(
        &self,
        rt: &ProviderRuntime<'_>,
        params: AuthenticateParams,
    ) -> Result<AuthTokenDetails, ProviderError> {
        let token = params
            .custom_fields
            .get("api_key")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| ProviderError::Fatal {
                provider: "medium",
                message: "Legacy Medium Integration Token is required.".into(),
                raw_body: String::new(),
            })?;
        let resp = rt
            .http
            .send(HttpRequest::new(HttpMethod::Get, format!("{MEDIUM_API_BASE}/me")).bearer(token))
            .await
            .map_err(|e| ProviderError::Retryable {
                provider: "medium",
                message: e.to_string(),
                raw_body: String::new(),
            })?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let val = resp.json().unwrap_or_default();
        let data = val.get("data").unwrap_or(&val);
        let id = data
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let username = data
            .get("username")
            .and_then(|v| v.as_str())
            .unwrap_or(&id)
            .to_string();
        let name = data
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or(&username)
            .to_string();
        let pic = data
            .get("imageUrl")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        Ok(AuthTokenDetails {
            account_id: id,
            name,
            username,
            picture_url: pic,
            access_token: token.to_string(),
            refresh_token: None,
            expires_in_secs: None,
            granted_scopes: Vec::new(),
            instance_url: None,
            metadata: json!({ "deprecated_api": true }),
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
                HttpRequest::new(
                    HttpMethod::Get,
                    format!("{MEDIUM_API_BASE}/users/{}/publications", ctx.account_id),
                )
                .bearer(&ctx.access_token),
            )
            .await
            .map_err(|e| ProviderError::Retryable {
                provider: "medium",
                message: e.to_string(),
                raw_body: String::new(),
            })?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let mut out = Vec::new();
        if let Ok(val) = resp.json() {
            if let Some(pubs) = val.get("data").and_then(|v| v.as_array()) {
                for p in pubs {
                    if let Some(id) = p.get("id").and_then(|v| v.as_str()) {
                        let name = p.get("name").and_then(|v| v.as_str()).unwrap_or(id);
                        out.push(TargetOption {
                            id: id.to_string(),
                            name: name.to_string(),
                            username: None,
                            picture_url: p
                                .get("imageUrl")
                                .and_then(|v| v.as_str())
                                .map(|s| s.to_string()),
                            access_token: None,
                            metadata: json!({ "url": p.get("url") }),
                        });
                    }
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
        let pub_id = post
            .settings
            .get("publication_id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty());
        let url = match pub_id {
            Some(pid) => format!("{MEDIUM_API_BASE}/publications/{pid}/posts"),
            None => format!("{MEDIUM_API_BASE}/users/{}/posts", ctx.account_id),
        };
        let title = post
            .title
            .as_deref()
            .or_else(|| post.settings.get("title").and_then(|v| v.as_str()))
            .unwrap_or("Untitled Story");
        let default_status = if pub_id.is_some() { "draft" } else { "public" };
        let publish_status = post
            .settings
            .get("publish_status")
            .and_then(|v| v.as_str())
            .unwrap_or(default_status);

        let mut body = json!({
            "title": title,
            "contentFormat": "markdown",
            "content": post.message,
            "publishStatus": publish_status,
        });
        if let Some(canon) = post
            .settings
            .get("canonical_url")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            body["canonicalUrl"] = json!(canon);
        }
        if let Some(tags) = post.settings.get("tags").and_then(|v| v.as_array()) {
            let list: Vec<&str> = tags.iter().filter_map(|v| v.as_str()).take(5).collect();
            if !list.is_empty() {
                body["tags"] = json!(list);
            }
        }

        let resp = rt
            .http
            .send(
                HttpRequest::new(HttpMethod::Post, url)
                    .bearer(&ctx.access_token)
                    .json(body),
            )
            .await
            .map_err(|e| ProviderError::Retryable {
                provider: "medium",
                message: e.to_string(),
                raw_body: String::new(),
            })?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let val = resp.json().unwrap_or_default();
        let id = val
            .pointer("/data/id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ProviderError::Fatal {
                provider: "medium",
                message: "Medium post response missing data.id".into(),
                raw_body: resp.text(),
            })?
            .to_string();
        let release_url = val
            .pointer("/data/url")
            .and_then(|v| v.as_str())
            .unwrap_or("https://medium.com")
            .to_string();
        Ok(PublishOutcome::Completed {
            post_id: id,
            release_url,
        })
    }
}

// ===========================================================================
// 4. WordPress (`wordpress`) — Self-hosted REST API v2 + Application Passwords
// ===========================================================================

const WP_FIELDS: &[CustomFieldSpec] = &[
    CustomFieldSpec {
        key: "domain",
        label: "WordPress Site URL",
        placeholder: "https://blog.example.com",
        secret: false,
        required: true,
        default_value: None,
    },
    CustomFieldSpec {
        key: "username",
        label: "WordPress Username",
        placeholder: "admin",
        secret: false,
        required: true,
        default_value: None,
    },
    CustomFieldSpec {
        key: "password",
        label: "Application Password",
        placeholder: "xxxx xxxx xxxx xxxx xxxx xxxx",
        secret: true,
        required: true,
        default_value: None,
    },
];

pub struct WordPressProvider;

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl SocialProvider for WordPressProvider {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            identifier: "wordpress",
            display_name: "WordPress (Self-Hosted)",
            tier: "P1",
            category: "blog",
            color: "#21759B",
            auth_kind: AuthKind::BasicAuth,
            editor: EditorKind::Html,
            media_upload_mode: MediaUploadMode::Multipart,
            env_client_id_var: None,
            env_client_secret_var: None,
            required_scopes: &[],
            custom_fields: WP_FIELDS,
            requires_two_step_target: false,
            supports_multi_target_add: false,
            supports_token_refresh: false,
            requires_proactive_cron_refresh: false,
            supports_idempotency_key: false,
            supports_text_only: true,
            supports_images: true,
            max_images: 1,
            supports_video: false,
            max_videos: 0,
            supports_mixed_media: false,
            supports_carousel: false,
            supports_stories: false,
            supports_threads_or_comments: false,
            supports_media_in_comments: false,
            supports_alt_text: false,
            supports_ai_disclosure: false,
            max_chars_text: 100_000,
            max_chars_with_media: 100_000,
            count_chars_as_graphemes: false,
            supports_account_analytics: false,
            account_analytics_days: &[],
            supports_post_analytics: false,
            deprecated: false,
            caveats: &[
                "Targets self-hosted WordPress 5.6+ REST API v2 with Application Passwords (Basic Auth).",
                "Does not support WordPress.com OAuth or built-in analytics.",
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
                message: "WordPress posts require a title.".into(),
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
        if status == 401 || body.contains("rest_not_logged_in") {
            return ProviderError::RefreshNeeded {
                provider: "wordpress",
                message: "WordPress Application Password rejected (or Authorization header stripped by WAF).".into(),
                raw_body: body.to_string(),
            };
        }
        if status == 429 {
            return ProviderError::RateLimited {
                provider: "wordpress",
                message: "WordPress host rate limited request.".into(),
                retry_after_secs: retry_after_header.or(Some(60)),
                raw_body: body.to_string(),
            };
        }
        if status >= 500 {
            return ProviderError::Retryable {
                provider: "wordpress",
                message: format!("WordPress origin error (HTTP {status})"),
                raw_body: body.to_string(),
            };
        }
        ProviderError::Fatal {
            provider: "wordpress",
            message: format!("WordPress REST API error (HTTP {status}): {body}"),
            raw_body: body.to_string(),
        }
    }

    async fn generate_auth_url(
        &self,
        _rt: &ProviderRuntime<'_>,
    ) -> Result<AuthUrlResponse, ProviderError> {
        Ok(AuthUrlResponse {
            url: "https://make.wordpress.org/core/2020/11/05/application-passwords-integration-guide/"
                .into(),
            state: "application-password".into(),
            code_verifier: None,
        })
    }

    async fn authenticate(
        &self,
        rt: &ProviderRuntime<'_>,
        params: AuthenticateParams,
    ) -> Result<AuthTokenDetails, ProviderError> {
        let raw_domain = params
            .custom_fields
            .get("domain")
            .map(|s| s.as_str())
            .ok_or_else(|| ProviderError::Fatal {
                provider: "wordpress",
                message: "WordPress site domain is required.".into(),
                raw_body: String::new(),
            })?;
        let domain = validate_instance_url("wordpress", raw_domain)?;
        let username = params
            .custom_fields
            .get("username")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| ProviderError::Fatal {
                provider: "wordpress",
                message: "WordPress username is required.".into(),
                raw_body: String::new(),
            })?;
        let password = params
            .custom_fields
            .get("password")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| ProviderError::Fatal {
                provider: "wordpress",
                message: "WordPress Application Password is required.".into(),
                raw_body: String::new(),
            })?;
        let basic_encoded = STANDARD.encode(format!("{username}:{password}"));

        let resp = rt
            .http
            .send(
                HttpRequest::new(HttpMethod::Get, format!("{domain}/wp-json/wp/v2/users/me"))
                    .header("Authorization", format!("Basic {basic_encoded}"))
                    .header("User-Agent", "postiz-my/1.0"),
            )
            .await
            .map_err(|e| ProviderError::Retryable {
                provider: "wordpress",
                message: e.to_string(),
                raw_body: String::new(),
            })?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let me = resp.json().unwrap_or_default();
        let id = me
            .get("id")
            .and_then(|v| v.as_u64())
            .map(|n| n.to_string())
            .unwrap_or_else(|| username.to_string());
        let name = me
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or(username)
            .to_string();
        let avatar = me
            .pointer("/avatar_urls/96")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        Ok(AuthTokenDetails {
            account_id: id,
            name,
            username: username.to_string(),
            picture_url: avatar,
            access_token: basic_encoded,
            refresh_token: None,
            expires_in_secs: None,
            granted_scopes: Vec::new(),
            instance_url: Some(domain),
            metadata: json!({}),
        })
    }

    async fn post(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        post: &PostInput,
    ) -> Result<PublishOutcome, ProviderError> {
        let domain = validate_instance_url("wordpress", ctx.instance_url.as_deref().unwrap_or(""))?;
        let auth_header = format!("Basic {}", ctx.access_token);

        // Optional featured image upload -> /wp-json/wp/v2/media
        let mut featured_media_id: Option<i64> = None;
        if let Some(img) = post.media.iter().find(|m| m.is_image()) {
            let bytes = rt.media.read_all_capped(img, 20 * 1024 * 1024).await?;
            let ext = if img.mime_type.contains("png") {
                "png"
            } else if img.mime_type.contains("webp") {
                "webp"
            } else {
                "jpg"
            };
            let m_resp = rt
                .http
                .send(
                    HttpRequest::new(HttpMethod::Post, format!("{domain}/wp-json/wp/v2/media"))
                        .header("Authorization", auth_header.clone())
                        .header("User-Agent", "postiz-my/1.0")
                        .header(
                            "Content-Disposition",
                            format!("attachment; filename=\"featured.{ext}\""),
                        )
                        .header("Content-Type", img.mime_type.clone())
                        .bytes(bytes),
                )
                .await
                .map_err(|e| ProviderError::Retryable {
                    provider: "wordpress",
                    message: e.to_string(),
                    raw_body: String::new(),
                })?;
            if m_resp.status >= 400 {
                return Err(self.classify_error(
                    m_resp.status,
                    &m_resp.text(),
                    m_resp.retry_after_secs(),
                ));
            }
            featured_media_id = m_resp
                .json()
                .ok()
                .and_then(|v| v.get("id").and_then(|x| x.as_i64()));
        }

        let rest_base = post
            .settings
            .get("post_type")
            .and_then(|v| v.as_str())
            .filter(|s| {
                !s.trim().is_empty()
                    && s.chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            })
            .unwrap_or("posts");
        let title = post
            .title
            .as_deref()
            .or_else(|| post.settings.get("title").and_then(|v| v.as_str()))
            .unwrap_or("Untitled Post");
        let status = post
            .settings
            .get("status")
            .and_then(|v| v.as_str())
            .unwrap_or("publish");

        let mut payload = json!({
            "title": title,
            "content": post.message,
            "status": status,
        });
        if let Some(slug) = post
            .settings
            .get("slug")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            payload["slug"] = json!(slug);
        }
        if let Some(cats) = post.settings.get("categories").and_then(|v| v.as_array()) {
            payload["categories"] = json!(cats);
        }
        if let Some(tags) = post.settings.get("tags").and_then(|v| v.as_array()) {
            payload["tags"] = json!(tags);
        }
        if let Some(fmid) = featured_media_id {
            payload["featured_media"] = json!(fmid);
        }

        let resp = rt
            .http
            .send(
                HttpRequest::new(
                    HttpMethod::Post,
                    format!("{domain}/wp-json/wp/v2/{rest_base}"),
                )
                .header("Authorization", auth_header)
                .header("User-Agent", "postiz-my/1.0")
                .json(payload),
            )
            .await
            .map_err(|e| ProviderError::Retryable {
                provider: "wordpress",
                message: e.to_string(),
                raw_body: String::new(),
            })?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let val = resp.json().unwrap_or_default();
        let id = val
            .get("id")
            .and_then(|v| v.as_i64())
            .map(|n| n.to_string())
            .ok_or_else(|| ProviderError::Fatal {
                provider: "wordpress",
                message: "WordPress post response missing id".into(),
                raw_body: resp.text(),
            })?;
        let link = val
            .get("link")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("{domain}/?p={id}"));
        Ok(PublishOutcome::Completed {
            post_id: id,
            release_url: link,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn medium_is_honestly_marked_deprecated() {
        let caps = MediumProvider.capabilities();
        assert!(caps.deprecated);
        assert!(!caps.supports_account_analytics);
        assert!(!caps.supports_post_analytics);
        assert!(caps.caveats.iter().any(|c| c.contains("DEPRECATED")));
    }

    #[test]
    fn hashnode_uses_production_gql_endpoint_and_pro_caveat() {
        assert_eq!(HASHNODE_GQL_URL, "https://gql.hashnode.com");
        let caps = HashnodeProvider.capabilities();
        assert!(caps.caveats.iter().any(|c| c.contains("Pro plan")));
    }
}
