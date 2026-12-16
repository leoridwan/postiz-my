//! Instagram Graph API (`instagram`) and Standalone Instagram Login (`instagram-standalone`).
//!
//! Both variants share the Meta Container Publishing state machine (`post` ->
//! `check_post_status` -> `finalize_post`), including the critical `2207051` / `2207032`
//! post-publish probe guard, 2-20 item carousels, Reels, Stories, first comments,
//! and v25.0 insights.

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

const FB_GRAPH_HOST: &str = "https://graph.facebook.com";
const IG_GRAPH_HOST: &str = "https://graph.instagram.com";
const API_VERSION: &str = "v25.0";

const GRAPH_SCOPES: &[&str] = &[
    "instagram_basic",
    "pages_show_list",
    "pages_read_engagement",
    "business_management",
    "instagram_content_publish",
    "instagram_manage_comments",
    "instagram_manage_insights",
];

const STANDALONE_SCOPES: &[&str] = &[
    "instagram_business_basic",
    "instagram_business_content_publish",
    "instagram_business_manage_comments",
    "instagram_business_manage_insights",
];

pub struct InstagramGraphProvider;
pub struct InstagramStandaloneProvider;

fn map_net_err(provider: &'static str, err: crate::ports::AppError) -> ProviderError {
    ProviderError::Retryable {
        provider,
        message: err.to_string(),
        raw_body: String::new(),
    }
}

fn classify_ig_error(
    provider: &'static str,
    status: u16,
    body: &str,
    retry_after: Option<u64>,
) -> ProviderError {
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
        .unwrap_or_else(|| format!("Instagram API error (HTTP {status})"));

    // Account checkpoint / malformed session -> Disconnect
    if body.contains("You cannot access the app till you log in to")
        || body.contains("Session key is malformed")
    {
        return ProviderError::Disconnect {
            provider,
            message,
            raw_body: body.to_string(),
        };
    }

    // Token expired / invalidated -> RefreshNeeded
    if status == 401
        || matches!(code, Some(190))
        || matches!(subcode, Some(33))
        || body.contains("REVOKED_ACCESS_TOKEN")
        || body.contains("session has been invalidated")
        || body.contains("the user is not an instagram business")
    {
        return ProviderError::RefreshNeeded {
            provider,
            message,
            raw_body: body.to_string(),
        };
    }

    // Rate limited / daily publishing cap
    if status == 429
        || matches!(subcode, Some(2207042) | Some(2207078))
        || matches!(code, Some(4) | Some(17) | Some(32) | Some(613))
        || body.contains("Page request limit reached")
    {
        return ProviderError::RateLimited {
            provider,
            message,
            retry_after_secs: retry_after.or(Some(300)),
            raw_body: body.to_string(),
        };
    }

    // Transient server / media fetch errors
    if status >= 500
        || matches!(subcode, Some(2207052) | Some(2207027) | Some(2207082))
        || body.contains("An unknown error occurred")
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

fn error_subcode(body: &str) -> Option<i64> {
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| v.pointer("/error/error_subcode").and_then(|s| s.as_i64()))
}

fn clean_collaborators(settings: &Value) -> Vec<String> {
    settings
        .get("collaborators")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str())
                .map(|s| s.trim().trim_start_matches('@').to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn build_query_params(pairs: &[(String, String)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", urlencoding::encode(k), urlencoding::encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

async fn create_container(
    provider: &'static str,
    graph_host: &str,
    rt: &ProviderRuntime<'_>,
    ctx: &IntegrationContext,
    params: &[(String, String)],
) -> Result<String, ProviderError> {
    let mut all_params = params.to_vec();
    all_params.push(("access_token".into(), ctx.access_token.clone()));
    let url = format!(
        "{graph_host}/{API_VERSION}/{}/media?{}",
        ctx.account_id,
        build_query_params(&all_params)
    );

    // Retry up to 3x on transient 2207032 container creation flake
    let mut last_err = None;
    for attempt in 0..3 {
        let resp = rt
            .http
            .send(HttpRequest::new(HttpMethod::Post, url.clone()))
            .await
            .map_err(|e| map_net_err(provider, e))?;
        if resp.status < 400 {
            let val = resp.json().map_err(|e| ProviderError::Fatal {
                provider,
                message: format!("Invalid Instagram container JSON: {e}"),
                raw_body: resp.text(),
            })?;
            return val
                .get("id")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .ok_or_else(|| ProviderError::Fatal {
                    provider,
                    message: "Instagram container response missing id".into(),
                    raw_body: resp.text(),
                });
        }
        let body = resp.text();
        let sc = error_subcode(&body);
        last_err = Some(classify_ig_error(
            provider,
            resp.status,
            &body,
            resp.retry_after_secs(),
        ));
        if sc == Some(2207032) && attempt < 2 {
            continue;
        }
        break;
    }
    Err(last_err.unwrap_or_else(|| ProviderError::Fatal {
        provider,
        message: "Instagram container creation failed".into(),
        raw_body: String::new(),
    }))
}

async fn poll_container_status(
    provider: &'static str,
    graph_host: &str,
    rt: &ProviderRuntime<'_>,
    ctx: &IntegrationContext,
    container_id: &str,
) -> Result<(String, String), ProviderError> {
    let url = format!(
        "{graph_host}/{API_VERSION}/{container_id}?fields=status_code,status&access_token={}",
        urlencoding::encode(&ctx.access_token)
    );
    let resp = rt
        .http
        .send(HttpRequest::new(HttpMethod::Get, url))
        .await
        .map_err(|e| map_net_err(provider, e))?;
    if resp.status >= 400 {
        return Err(classify_ig_error(
            provider,
            resp.status,
            &resp.text(),
            resp.retry_after_secs(),
        ));
    }
    let val = resp.json().unwrap_or_default();
    let code = val
        .get("status_code")
        .and_then(|v| v.as_str())
        .unwrap_or("IN_PROGRESS")
        .to_string();
    let detail = val
        .get("status")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    Ok((code, detail))
}

async fn fetch_permalink(
    graph_host: &str,
    rt: &ProviderRuntime<'_>,
    ctx: &IntegrationContext,
    media_id: &str,
) -> String {
    let url = format!(
        "{graph_host}/{API_VERSION}/{media_id}?fields=permalink&access_token={}",
        urlencoding::encode(&ctx.access_token)
    );
    if let Ok(resp) = rt.http.send(HttpRequest::new(HttpMethod::Get, url)).await {
        if resp.status < 400 {
            if let Ok(val) = resp.json() {
                if let Some(link) = val.get("permalink").and_then(|v| v.as_str()) {
                    return link.to_string();
                }
            }
        }
    }
    format!("https://www.instagram.com/{}/", ctx.profile_handle)
}

async fn shared_post(
    provider: &'static str,
    graph_host: &str,
    is_standalone: bool,
    rt: &ProviderRuntime<'_>,
    ctx: &IntegrationContext,
    post: &PostInput,
) -> Result<PublishOutcome, ProviderError> {
    let is_story = post
        .settings
        .get("post_type")
        .and_then(|v| v.as_str())
        .map(|s| s.eq_ignore_ascii_case("story"))
        .unwrap_or(false);
    let is_ai = post
        .settings
        .get("is_ai_generated")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let is_paid = !is_standalone
        && post
            .settings
            .get("is_paid_partnership")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
    let collaborators = clean_collaborators(&post.settings);

    // 1. Story (single media per story container)
    if is_story {
        let item = post.media.first().ok_or_else(|| ProviderError::Fatal {
            provider,
            message: "Instagram Story requires an image or video.".into(),
            raw_body: String::new(),
        })?;
        let public_url = rt.media.public_https_url(item)?;
        let mut params = vec![("media_type".into(), "STORIES".into())];
        if item.is_video() {
            params.push(("video_url".into(), public_url));
        } else {
            params.push(("image_url".into(), public_url));
        }
        let container_id = create_container(provider, graph_host, rt, ctx, &params).await?;
        return Ok(PublishOutcome::Pending {
            pending_data: json!({
                "stage": "publish_single",
                "container_id": container_id,
            }),
            poll_after_secs: 5,
        });
    }

    // 2. Carousel (2-20 items, mixed images/videos allowed)
    if post.media.len() >= 2 {
        let mut child_ids = Vec::with_capacity(post.media.len());
        for item in &post.media {
            let public_url = rt.media.public_https_url(item)?;
            let mut params = vec![("is_carousel_item".into(), "true".into())];
            if item.is_video() {
                params.push(("media_type".into(), "VIDEO".into()));
                params.push(("video_url".into(), public_url));
                if let Some(ms) = item.thumbnail_timestamp_ms {
                    params.push(("thumb_offset".into(), ms.to_string()));
                }
            } else {
                params.push(("image_url".into(), public_url));
                if let Some(alt) = &item.alt_text {
                    if !alt.is_empty() {
                        params.push(("alt_text".into(), alt.chars().take(1000).collect()));
                    }
                }
            }
            // Note: Meta rejects caption/collaborators/is_ai_generated/is_paid_partnership on child items.
            let cid = create_container(provider, graph_host, rt, ctx, &params).await?;
            child_ids.push(cid);
        }

        return Ok(PublishOutcome::Pending {
            pending_data: json!({
                "stage": "carousel_children",
                "child_ids": child_ids,
                "caption": post.message,
                "collaborators": collaborators,
                "is_ai_generated": is_ai,
                "is_paid_partnership": is_paid,
            }),
            poll_after_secs: 5,
        });
    }

    // 3. Single Image or Reel
    let item = post.media.first().ok_or_else(|| ProviderError::Fatal {
        provider,
        message: "Instagram requires at least one image or video attachment.".into(),
        raw_body: String::new(),
    })?;
    let public_url = rt.media.public_https_url(item)?;
    let mut params = Vec::new();
    if !post.message.is_empty() {
        params.push(("caption".into(), post.message.clone()));
    }
    if item.is_video() {
        params.push(("media_type".into(), "REELS".into()));
        params.push(("video_url".into(), public_url));
        if let Some(cover) = &item.thumbnail_url {
            if !cover.is_empty() {
                params.push(("cover_url".into(), cover.clone()));
            }
        } else if let Some(ms) = item.thumbnail_timestamp_ms {
            params.push(("thumb_offset".into(), ms.to_string()));
        }
        if let Some(trial) = post.settings.get("trial_params") {
            if !trial.is_null() {
                params.push(("trial_params".into(), trial.to_string()));
            }
        }
        if !is_standalone {
            if let Some(audio) = post.settings.get("audio_configuration") {
                if !audio.is_null() {
                    params.push(("audio_configuration".into(), audio.to_string()));
                }
            }
        }
    } else {
        params.push(("image_url".into(), public_url));
        if let Some(alt) = &item.alt_text {
            if !alt.is_empty() {
                params.push(("alt_text".into(), alt.chars().take(1000).collect()));
            }
        }
    }

    if !collaborators.is_empty() {
        params.push((
            "collaborators".into(),
            serde_json::to_string(&collaborators).unwrap_or_else(|_| "[]".into()),
        ));
    }
    if is_ai {
        params.push(("is_ai_generated".into(), "true".into()));
    }
    if is_paid {
        params.push(("is_paid_partnership".into(), "true".into()));
    }

    let container_id = create_container(provider, graph_host, rt, ctx, &params).await?;
    Ok(PublishOutcome::Pending {
        pending_data: json!({
            "stage": "publish_single",
            "container_id": container_id,
        }),
        poll_after_secs: 5,
    })
}

async fn shared_check_post_status(
    provider: &'static str,
    graph_host: &str,
    rt: &ProviderRuntime<'_>,
    ctx: &IntegrationContext,
    pending_data: &Value,
) -> Result<PublishOutcome, ProviderError> {
    let stage = pending_data
        .get("stage")
        .and_then(|v| v.as_str())
        .unwrap_or("publish_single");

    if stage == "carousel_children" {
        let child_ids: Vec<String> = pending_data
            .get("child_ids")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        if child_ids.is_empty() {
            return Err(ProviderError::Fatal {
                provider,
                message: "Carousel state missing child_ids".into(),
                raw_body: pending_data.to_string(),
            });
        }
        let mut all_finished = true;
        for cid in &child_ids {
            let (code, detail) = poll_container_status(provider, graph_host, rt, ctx, cid).await?;
            match code.as_str() {
                "FINISHED" | "PUBLISHED" => {}
                "ERROR" | "EXPIRED" => {
                    return Err(ProviderError::Fatal {
                        provider,
                        message: format!("Instagram carousel child {cid} failed: {code} {detail}"),
                        raw_body: detail,
                    });
                }
                _ => {
                    all_finished = false;
                }
            }
        }
        if all_finished {
            let mut next = pending_data.clone();
            next["stage"] = json!("create_carousel_parent");
            return Ok(PublishOutcome::Ready { pending_data: next });
        }
        return Ok(PublishOutcome::Pending {
            pending_data: pending_data.clone(),
            poll_after_secs: 5,
        });
    }

    let container_id = pending_data
        .get("container_id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ProviderError::Fatal {
            provider,
            message: "Missing container_id in pending_data".into(),
            raw_body: pending_data.to_string(),
        })?;
    let (code, detail) = poll_container_status(provider, graph_host, rt, ctx, container_id).await?;
    match code.as_str() {
        "PUBLISHED" => Ok(PublishOutcome::Ready {
            pending_data: json!({
                "stage": "already_published",
                "container_id": container_id,
            }),
        }),
        "FINISHED" => Ok(PublishOutcome::Ready {
            pending_data: json!({
                "stage": "publish",
                "container_id": container_id,
            }),
        }),
        "ERROR" | "EXPIRED" => Err(ProviderError::Fatal {
            provider,
            message: format!("Instagram container {container_id} failed: {code} {detail}"),
            raw_body: detail,
        }),
        _ => Ok(PublishOutcome::Pending {
            pending_data: pending_data.clone(),
            poll_after_secs: 5,
        }),
    }
}

async fn shared_finalize_post(
    provider: &'static str,
    graph_host: &str,
    rt: &ProviderRuntime<'_>,
    ctx: &IntegrationContext,
    pending_data: &Value,
) -> Result<PublishOutcome, ProviderError> {
    let stage = pending_data
        .get("stage")
        .and_then(|v| v.as_str())
        .unwrap_or("publish");

    if stage == "create_carousel_parent" {
        let child_ids: Vec<String> = pending_data
            .get("child_ids")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        let mut params = vec![
            ("media_type".into(), "CAROUSEL".into()),
            ("children".into(), child_ids.join(",")),
        ];
        if let Some(caption) = pending_data.get("caption").and_then(|v| v.as_str()) {
            if !caption.is_empty() {
                params.push(("caption".into(), caption.to_string()));
            }
        }
        if let Some(collabs) = pending_data.get("collaborators").and_then(|v| v.as_array()) {
            if !collabs.is_empty() {
                params.push((
                    "collaborators".into(),
                    serde_json::to_string(collabs).unwrap_or_else(|_| "[]".into()),
                ));
            }
        }
        if pending_data
            .get("is_ai_generated")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            params.push(("is_ai_generated".into(), "true".into()));
        }
        if pending_data
            .get("is_paid_partnership")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            params.push(("is_paid_partnership".into(), "true".into()));
        }

        let parent_id = create_container(provider, graph_host, rt, ctx, &params).await?;
        return Ok(PublishOutcome::Pending {
            pending_data: json!({
                "stage": "publish_carousel",
                "container_id": parent_id,
            }),
            poll_after_secs: 4,
        });
    }

    let container_id = pending_data
        .get("container_id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ProviderError::Fatal {
            provider,
            message: "Missing container_id in finalize_post".into(),
            raw_body: pending_data.to_string(),
        })?;

    if stage == "already_published" {
        let release_url = fetch_permalink(graph_host, rt, ctx, container_id).await;
        return Ok(PublishOutcome::Completed {
            post_id: container_id.to_string(),
            release_url,
        });
    }

    let publish_url = format!(
        "{graph_host}/{API_VERSION}/{}/media_publish?creation_id={}&access_token={}",
        ctx.account_id,
        urlencoding::encode(container_id),
        urlencoding::encode(&ctx.access_token)
    );
    let resp = rt
        .http
        .send(HttpRequest::new(HttpMethod::Post, publish_url))
        .await
        .map_err(|e| map_net_err(provider, e))?;

    if resp.status >= 400 {
        let body = resp.text();
        let sc = error_subcode(&body);
        // Critical 2207051 / 2207032 probe guard: Meta sometimes returns 2207051/2207032
        // even after publishing the container! Probe status_code before failing.
        if matches!(sc, Some(2207051) | Some(2207032)) {
            if let Ok((status_code, _)) =
                poll_container_status(provider, graph_host, rt, ctx, container_id).await
            {
                if status_code == "PUBLISHED" {
                    let release_url = fetch_permalink(graph_host, rt, ctx, container_id).await;
                    return Ok(PublishOutcome::Completed {
                        post_id: container_id.to_string(),
                        release_url,
                    });
                }
            }
        }
        return Err(classify_ig_error(
            provider,
            resp.status,
            &body,
            resp.retry_after_secs(),
        ));
    }

    let val = resp.json().map_err(|e| ProviderError::Fatal {
        provider,
        message: format!("Invalid Instagram media_publish JSON: {e}"),
        raw_body: resp.text(),
    })?;
    let media_id = val
        .get("id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ProviderError::Fatal {
            provider,
            message: "Instagram media_publish response missing id".into(),
            raw_body: resp.text(),
        })?
        .to_string();
    let release_url = fetch_permalink(graph_host, rt, ctx, &media_id).await;

    Ok(PublishOutcome::Completed {
        post_id: media_id,
        release_url,
    })
}

async fn shared_comment(
    provider: &'static str,
    graph_host: &str,
    rt: &ProviderRuntime<'_>,
    ctx: &IntegrationContext,
    parent_post_id: &str,
    comment: &PostInput,
) -> Result<PublishOutcome, ProviderError> {
    let url = format!(
        "{graph_host}/{API_VERSION}/{parent_post_id}/comments?message={}&access_token={}",
        urlencoding::encode(&comment.message),
        urlencoding::encode(&ctx.access_token)
    );
    let resp = rt
        .http
        .send(HttpRequest::new(HttpMethod::Post, url))
        .await
        .map_err(|e| map_net_err(provider, e))?;
    if resp.status >= 400 {
        return Err(classify_ig_error(
            provider,
            resp.status,
            &resp.text(),
            resp.retry_after_secs(),
        ));
    }
    let cid = resp
        .json()
        .ok()
        .and_then(|v| v.get("id").and_then(|x| x.as_str()).map(|s| s.to_string()))
        .ok_or_else(|| ProviderError::Fatal {
            provider,
            message: "Instagram comment response missing id".into(),
            raw_body: resp.text(),
        })?;
    Ok(PublishOutcome::Completed {
        post_id: cid,
        release_url: format!("https://www.instagram.com/{}/", ctx.profile_handle),
    })
}

async fn shared_analytics(
    provider: &'static str,
    graph_host: &str,
    rt: &ProviderRuntime<'_>,
    ctx: &IntegrationContext,
    days: u16,
) -> Result<Vec<AnalyticsSeries>, ProviderError> {
    let clamped = days.clamp(1, 30) as i64;
    let until = rt.now_unix;
    let since = until - clamped * 86_400;
    let tok = urlencoding::encode(&ctx.access_token);
    let today = chrono::DateTime::from_timestamp(until, 0)
        .map(|dt| dt.format("%Y-%m-%d").to_string())
        .unwrap_or_else(|| "1970-01-01".to_string());

    let mut out = Vec::new();

    // Daily time-series metrics
    let ts_url = format!(
        "{graph_host}/{API_VERSION}/{}/insights?metric=follower_count,reach&period=day&since={since}&until={until}&access_token={tok}",
        ctx.account_id
    );
    let resp = rt
        .http
        .send(HttpRequest::new(HttpMethod::Get, ts_url))
        .await
        .map_err(|e| map_net_err(provider, e))?;
    if resp.status >= 400 {
        return Err(classify_ig_error(
            provider,
            resp.status,
            &resp.text(),
            resp.retry_after_secs(),
        ));
    }
    if let Ok(val) = resp.json() {
        if let Some(items) = val.get("data").and_then(|v| v.as_array()) {
            for item in items {
                let key = item
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("metric");
                let mut pts = Vec::new();
                let mut total = 0.0;
                if let Some(vals) = item.get("values").and_then(|v| v.as_array()) {
                    for pt in vals {
                        let date = pt
                            .get("end_time")
                            .and_then(|v| v.as_str())
                            .map(|s| s.chars().take(10).collect::<String>())
                            .unwrap_or_else(|| today.clone());
                        let v = pt.get("value").and_then(|x| x.as_f64()).unwrap_or(0.0);
                        total += v;
                        pts.push(AnalyticsPoint { date, value: v });
                    }
                }
                out.push(AnalyticsSeries {
                    label: key.replace('_', " "),
                    metric_key: key.to_string(),
                    total,
                    points: pts,
                });
            }
        }
    }

    // Total-value engagement metrics
    let tv_url = format!(
        "{graph_host}/{API_VERSION}/{}/insights?metric_type=total_value&metric=likes,views,comments,shares,saves,replies&period=day&since={since}&until={until}&access_token={tok}",
        ctx.account_id
    );
    if let Ok(tv_resp) = rt
        .http
        .send(HttpRequest::new(HttpMethod::Get, tv_url))
        .await
    {
        if tv_resp.status < 400 {
            if let Ok(val) = tv_resp.json() {
                if let Some(items) = val.get("data").and_then(|v| v.as_array()) {
                    for item in items {
                        let key = item
                            .get("name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("metric");
                        let total = item
                            .pointer("/total_value/value")
                            .and_then(|v| v.as_f64())
                            .unwrap_or(0.0);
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
            }
        }
    }

    Ok(out)
}

async fn shared_post_analytics(
    provider: &'static str,
    graph_host: &str,
    rt: &ProviderRuntime<'_>,
    ctx: &IntegrationContext,
    post_id: &str,
) -> Result<Vec<AnalyticsSeries>, ProviderError> {
    let tok = urlencoding::encode(&ctx.access_token);
    let meta_url = format!(
        "{graph_host}/{API_VERSION}/{post_id}?fields=media_product_type&access_token={tok}"
    );
    let product_type = rt
        .http
        .send(HttpRequest::new(HttpMethod::Get, meta_url))
        .await
        .ok()
        .filter(|r| r.status < 400)
        .and_then(|r| r.json().ok())
        .and_then(|v| {
            v.get("media_product_type")
                .and_then(|x| x.as_str())
                .map(|s| s.to_string())
        })
        .unwrap_or_else(|| "FEED".to_string());

    let metrics = match product_type.as_str() {
        "REELS" => "views,reach,saved,likes,comments,shares,total_interactions",
        "STORY" => "views,reach,shares,replies,total_interactions",
        _ => "views,reach,saved,likes,comments,shares,total_interactions",
    };

    let ins_url = format!(
        "{graph_host}/{API_VERSION}/{post_id}/insights?metric={metrics}&access_token={tok}"
    );
    let resp = rt
        .http
        .send(HttpRequest::new(HttpMethod::Get, ins_url))
        .await
        .map_err(|e| map_net_err(provider, e))?;
    if resp.status >= 400 {
        return Err(classify_ig_error(
            provider,
            resp.status,
            &resp.text(),
            resp.retry_after_secs(),
        ));
    }
    let today = chrono::DateTime::from_timestamp(rt.now_unix, 0)
        .map(|dt| dt.format("%Y-%m-%d").to_string())
        .unwrap_or_else(|| "1970-01-01".to_string());
    let mut out = Vec::new();
    if let Ok(val) = resp.json() {
        if let Some(items) = val.get("data").and_then(|v| v.as_array()) {
            for item in items {
                let key = item
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("metric");
                let total = item
                    .pointer("/values/0/value")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0);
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
    }
    Ok(out)
}

fn validate_ig_post(
    caps: &Capabilities,
    post: &PostInput,
    comments: &[PostInput],
) -> Result<(), Vec<ValidationIssue>> {
    let mut issues = validate_against_capabilities(caps, post, comments);
    if post.media.len() > 20 {
        issues.push(ValidationIssue {
            field: "media".into(),
            message: "Instagram supports at most 20 media items in a carousel.".into(),
        });
    }
    if issues.is_empty() {
        Ok(())
    } else {
        Err(issues)
    }
}

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl SocialProvider for InstagramGraphProvider {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            identifier: "instagram",
            display_name: "Instagram (Business / Graph)",
            tier: "P0",
            category: "social",
            color: "#E1306C",
            auth_kind: AuthKind::OAuth2,
            editor: EditorKind::Plain,
            media_upload_mode: MediaUploadMode::UrlPull,
            env_client_id_var: Some("FACEBOOK_APP_ID"),
            env_client_secret_var: Some("FACEBOOK_APP_SECRET"),
            required_scopes: GRAPH_SCOPES,
            custom_fields: &[],
            requires_two_step_target: true,
            supports_multi_target_add: true,
            supports_token_refresh: false,
            requires_proactive_cron_refresh: false,
            supports_idempotency_key: false,
            supports_text_only: false,
            supports_images: true,
            max_images: 20,
            supports_video: true,
            max_videos: 20,
            supports_mixed_media: true,
            supports_carousel: true,
            supports_stories: true,
            supports_threads_or_comments: true,
            supports_media_in_comments: false,
            supports_alt_text: true,
            supports_ai_disclosure: true,
            max_chars_text: 2_200,
            max_chars_with_media: 2_200,
            count_chars_as_graphemes: false,
            supports_account_analytics: true,
            account_analytics_days: &[7, 30],
            supports_post_analytics: true,
            deprecated: false,
            caveats: &[
                "Requires an Instagram Business or Creator account linked to a Facebook Page.",
                "Media attachment is mandatory; text-only posts are not supported by Instagram.",
                "Account follower_count insights retain only the last 30 days.",
            ],
        }
    }

    fn validate_post(
        &self,
        post: &PostInput,
        comments: &[PostInput],
    ) -> Result<(), Vec<ValidationIssue>> {
        validate_ig_post(&self.capabilities(), post, comments)
    }

    fn classify_error(
        &self,
        status: u16,
        body: &str,
        retry_after_header: Option<u64>,
    ) -> ProviderError {
        classify_ig_error("instagram", status, body, retry_after_header)
    }

    async fn generate_auth_url(
        &self,
        rt: &ProviderRuntime<'_>,
    ) -> Result<AuthUrlResponse, ProviderError> {
        let state = random_urlsafe(24);
        let scopes = GRAPH_SCOPES.join(",");
        let url = format!(
            "https://www.facebook.com/{API_VERSION}/dialog/oauth?client_id={}&redirect_uri={}&state={}&scope={}&auth_type=rerequest",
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
                provider: "instagram",
                message: "Missing FACEBOOK_APP_SECRET configuration".into(),
                raw_body: String::new(),
            })?;
        let token_url = format!(
            "{FB_GRAPH_HOST}/{API_VERSION}/oauth/access_token?client_id={}&client_secret={}&redirect_uri={}&code={}",
            urlencoding::encode(&rt.config.client_id),
            urlencoding::encode(secret),
            urlencoding::encode(&rt.config.redirect_uri),
            urlencoding::encode(&params.code),
        );
        let resp = rt
            .http
            .send(HttpRequest::new(HttpMethod::Get, token_url))
            .await
            .map_err(|e| map_net_err("instagram", e))?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let short_json = resp.json().unwrap_or_default();
        let short_token = short_json
            .get("access_token")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ProviderError::Fatal {
                provider: "instagram",
                message: "Facebook OAuth response missing access_token".into(),
                raw_body: resp.text(),
            })?;

        let ll_url = format!(
            "{FB_GRAPH_HOST}/{API_VERSION}/oauth/access_token?grant_type=fb_exchange_token&client_id={}&client_secret={}&fb_exchange_token={}",
            urlencoding::encode(&rt.config.client_id),
            urlencoding::encode(secret),
            urlencoding::encode(short_token),
        );
        let ll_resp = rt
            .http
            .send(HttpRequest::new(HttpMethod::Get, ll_url))
            .await
            .map_err(|e| map_net_err("instagram", e))?;
        let user_token = if ll_resp.status < 400 {
            ll_resp
                .json()
                .ok()
                .and_then(|v| {
                    v.get("access_token")
                        .and_then(|t| t.as_str())
                        .map(|s| s.to_string())
                })
                .unwrap_or_else(|| short_token.to_string())
        } else {
            short_token.to_string()
        };

        let me_url = format!(
            "{FB_GRAPH_HOST}/{API_VERSION}/me?fields=id,name&access_token={}",
            urlencoding::encode(&user_token)
        );
        let me_resp = rt
            .http
            .send(HttpRequest::new(HttpMethod::Get, me_url))
            .await
            .map_err(|e| map_net_err("instagram", e))?;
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
        let name = me
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("Instagram User")
            .to_string();

        Ok(AuthTokenDetails {
            account_id,
            name: name.clone(),
            username: name,
            picture_url: None,
            access_token: user_token,
            refresh_token: None,
            expires_in_secs: Some(5_184_000),
            granted_scopes: GRAPH_SCOPES.iter().map(|s| s.to_string()).collect(),
            instance_url: None,
            metadata: json!({ "requires_ig_account_selection": true }),
        })
    }

    async fn list_targets(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
    ) -> Result<Vec<TargetOption>, ProviderError> {
        let tok = urlencoding::encode(&ctx.access_token);
        let url = format!(
            "{FB_GRAPH_HOST}/{API_VERSION}/me/accounts?fields=id,name,access_token,instagram_business_account{{id,username,name,profile_picture_url}}&limit=100&access_token={tok}"
        );
        let resp = rt
            .http
            .send(HttpRequest::new(HttpMethod::Get, url))
            .await
            .map_err(|e| map_net_err("instagram", e))?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        if let Ok(val) = resp.json() {
            if let Some(pages) = val.get("data").and_then(|v| v.as_array()) {
                for page in pages {
                    let Some(ig) = page.get("instagram_business_account") else {
                        continue;
                    };
                    let Some(ig_id) = ig.get("id").and_then(|v| v.as_str()) else {
                        continue;
                    };
                    if !seen.insert(ig_id.to_string()) {
                        continue;
                    }
                    let username = ig
                        .get("username")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                    let name = ig
                        .get("name")
                        .and_then(|v| v.as_str())
                        .or(username.as_deref())
                        .unwrap_or(ig_id)
                        .to_string();
                    let picture_url = ig
                        .get("profile_picture_url")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                    let page_token = page
                        .get("access_token")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                    out.push(TargetOption {
                        id: ig_id.to_string(),
                        name,
                        username,
                        picture_url,
                        access_token: page_token,
                        metadata: json!({
                            "page_id": page.get("id").and_then(|v| v.as_str()),
                            "user_token": ctx.access_token,
                        }),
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
        shared_post("instagram", FB_GRAPH_HOST, false, rt, ctx, post).await
    }

    async fn check_post_status(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        pending_data: &Value,
    ) -> Result<PublishOutcome, ProviderError> {
        shared_check_post_status("instagram", FB_GRAPH_HOST, rt, ctx, pending_data).await
    }

    async fn finalize_post(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        pending_data: &Value,
    ) -> Result<PublishOutcome, ProviderError> {
        shared_finalize_post("instagram", FB_GRAPH_HOST, rt, ctx, pending_data).await
    }

    async fn comment(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        parent_post_id: &str,
        _last_comment_id: Option<&str>,
        comment: &PostInput,
    ) -> Result<PublishOutcome, ProviderError> {
        shared_comment("instagram", FB_GRAPH_HOST, rt, ctx, parent_post_id, comment).await
    }

    async fn analytics(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        days: u16,
    ) -> Result<Vec<AnalyticsSeries>, ProviderError> {
        shared_analytics("instagram", FB_GRAPH_HOST, rt, ctx, days).await
    }

    async fn post_analytics(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        post_id: &str,
    ) -> Result<Vec<AnalyticsSeries>, ProviderError> {
        shared_post_analytics("instagram", FB_GRAPH_HOST, rt, ctx, post_id).await
    }
}

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl SocialProvider for InstagramStandaloneProvider {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            identifier: "instagram-standalone",
            display_name: "Instagram (Direct Login)",
            tier: "P0",
            category: "social",
            color: "#C13584",
            auth_kind: AuthKind::OAuth2,
            editor: EditorKind::Plain,
            media_upload_mode: MediaUploadMode::UrlPull,
            env_client_id_var: Some("INSTAGRAM_APP_ID"),
            env_client_secret_var: Some("INSTAGRAM_APP_SECRET"),
            required_scopes: STANDALONE_SCOPES,
            custom_fields: &[],
            requires_two_step_target: false,
            supports_multi_target_add: false,
            supports_token_refresh: true,
            requires_proactive_cron_refresh: true,
            supports_idempotency_key: false,
            supports_text_only: false,
            supports_images: true,
            max_images: 20,
            supports_video: true,
            max_videos: 20,
            supports_mixed_media: true,
            supports_carousel: true,
            supports_stories: true,
            supports_threads_or_comments: true,
            supports_media_in_comments: false,
            supports_alt_text: true,
            supports_ai_disclosure: true,
            max_chars_text: 2_200,
            max_chars_with_media: 2_200,
            count_chars_as_graphemes: false,
            supports_account_analytics: true,
            account_analytics_days: &[7, 30],
            supports_post_analytics: true,
            deprecated: false,
            caveats: &[
                "No Facebook Page required (Professional Business/Creator account still required).",
                "Long-lived token expires every 60 days and MUST be refreshed proactively before expiry.",
                "Does not support is_paid_partnership or Reels audio_configuration.",
            ],
        }
    }

    fn validate_post(
        &self,
        post: &PostInput,
        comments: &[PostInput],
    ) -> Result<(), Vec<ValidationIssue>> {
        validate_ig_post(&self.capabilities(), post, comments)
    }

    fn classify_error(
        &self,
        status: u16,
        body: &str,
        retry_after_header: Option<u64>,
    ) -> ProviderError {
        classify_ig_error("instagram-standalone", status, body, retry_after_header)
    }

    async fn generate_auth_url(
        &self,
        rt: &ProviderRuntime<'_>,
    ) -> Result<AuthUrlResponse, ProviderError> {
        let state = random_urlsafe(24);
        let scopes = STANDALONE_SCOPES.join(",");
        let url = format!(
            "https://www.instagram.com/oauth/authorize?enable_fb_login=0&force_authentication=1&client_id={}&redirect_uri={}&response_type=code&scope={}&state={}",
            urlencoding::encode(&rt.config.client_id),
            urlencoding::encode(&rt.config.redirect_uri),
            urlencoding::encode(&scopes),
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
                provider: "instagram-standalone",
                message: "Missing INSTAGRAM_APP_SECRET configuration".into(),
                raw_body: String::new(),
            })?;

        // 1. Short-lived token via api.instagram.com
        let token_req = HttpRequest::new(
            HttpMethod::Post,
            "https://api.instagram.com/oauth/access_token",
        )
        .form(vec![
            ("client_id".into(), rt.config.client_id.clone()),
            ("client_secret".into(), secret.to_string()),
            ("grant_type".into(), "authorization_code".into()),
            ("redirect_uri".into(), rt.config.redirect_uri.clone()),
            ("code".into(), params.code),
        ]);
        let resp = rt
            .http
            .send(token_req)
            .await
            .map_err(|e| map_net_err("instagram-standalone", e))?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let short_json = resp.json().unwrap_or_default();
        let short_token = short_json
            .get("access_token")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ProviderError::Fatal {
                provider: "instagram-standalone",
                message: "Instagram token response missing access_token".into(),
                raw_body: resp.text(),
            })?;

        // 2. Exchange for 60-day long-lived token
        let ll_url = format!(
            "{IG_GRAPH_HOST}/access_token?grant_type=ig_exchange_token&client_secret={}&access_token={}",
            urlencoding::encode(secret),
            urlencoding::encode(short_token),
        );
        let ll_resp = rt
            .http
            .send(HttpRequest::new(HttpMethod::Get, ll_url))
            .await
            .map_err(|e| map_net_err("instagram-standalone", e))?;
        let ll_json = ll_resp.json().unwrap_or_default();
        let access_token = ll_json
            .get("access_token")
            .and_then(|v| v.as_str())
            .unwrap_or(short_token)
            .to_string();
        let expires_in = ll_json
            .get("expires_in")
            .and_then(|v| v.as_i64())
            .or(Some(5_184_000));

        // 3. Fetch profile directly from graph.instagram.com
        let me_url = format!(
            "{IG_GRAPH_HOST}/{API_VERSION}/me?fields=user_id,username,name,profile_picture_url&access_token={}",
            urlencoding::encode(&access_token)
        );
        let me_resp = rt
            .http
            .send(HttpRequest::new(HttpMethod::Get, me_url))
            .await
            .map_err(|e| map_net_err("instagram-standalone", e))?;
        if me_resp.status >= 400 {
            return Err(self.classify_error(
                me_resp.status,
                &me_resp.text(),
                me_resp.retry_after_secs(),
            ));
        }
        let me = me_resp.json().unwrap_or_default();
        let account_id = me
            .get("user_id")
            .or_else(|| me.get("id"))
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let username = me
            .get("username")
            .and_then(|v| v.as_str())
            .unwrap_or(&account_id)
            .to_string();
        let name = me
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or(&username)
            .to_string();
        let picture_url = me
            .get("profile_picture_url")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        Ok(AuthTokenDetails {
            account_id,
            name,
            username,
            picture_url,
            refresh_token: Some(access_token.clone()),
            access_token,
            expires_in_secs: expires_in,
            granted_scopes: STANDALONE_SCOPES.iter().map(|s| s.to_string()).collect(),
            instance_url: None,
            metadata: json!({ "standalone": true }),
        })
    }

    async fn refresh_token(
        &self,
        rt: &ProviderRuntime<'_>,
        refresh_token: &str,
        ctx: Option<&IntegrationContext>,
    ) -> Result<AuthTokenDetails, ProviderError> {
        let token = ctx
            .map(|c| c.access_token.as_str())
            .unwrap_or(refresh_token);
        let url = format!(
            "{IG_GRAPH_HOST}/refresh_access_token?grant_type=ig_refresh_token&access_token={}",
            urlencoding::encode(token)
        );
        let resp = rt
            .http
            .send(HttpRequest::new(HttpMethod::Get, url))
            .await
            .map_err(|e| map_net_err("instagram-standalone", e))?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let val = resp.json().map_err(|e| ProviderError::Fatal {
            provider: "instagram-standalone",
            message: format!("Invalid Instagram refresh JSON: {e}"),
            raw_body: resp.text(),
        })?;
        let new_token = val
            .get("access_token")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ProviderError::Fatal {
                provider: "instagram-standalone",
                message: "Instagram refresh response missing access_token".into(),
                raw_body: resp.text(),
            })?
            .to_string();
        let expires_in = val
            .get("expires_in")
            .and_then(|v| v.as_i64())
            .or(Some(5_184_000));

        Ok(AuthTokenDetails {
            account_id: ctx.map(|c| c.account_id.clone()).unwrap_or_default(),
            name: ctx.map(|c| c.profile_handle.clone()).unwrap_or_default(),
            username: ctx.map(|c| c.profile_handle.clone()).unwrap_or_default(),
            picture_url: None,
            refresh_token: Some(new_token.clone()),
            access_token: new_token,
            expires_in_secs: expires_in,
            granted_scopes: STANDALONE_SCOPES.iter().map(|s| s.to_string()).collect(),
            instance_url: None,
            metadata: json!({ "standalone": true }),
        })
    }

    async fn post(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        post: &PostInput,
    ) -> Result<PublishOutcome, ProviderError> {
        shared_post("instagram-standalone", IG_GRAPH_HOST, true, rt, ctx, post).await
    }

    async fn check_post_status(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        pending_data: &Value,
    ) -> Result<PublishOutcome, ProviderError> {
        shared_check_post_status("instagram-standalone", IG_GRAPH_HOST, rt, ctx, pending_data).await
    }

    async fn finalize_post(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        pending_data: &Value,
    ) -> Result<PublishOutcome, ProviderError> {
        shared_finalize_post("instagram-standalone", IG_GRAPH_HOST, rt, ctx, pending_data).await
    }

    async fn comment(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        parent_post_id: &str,
        _last_comment_id: Option<&str>,
        comment: &PostInput,
    ) -> Result<PublishOutcome, ProviderError> {
        shared_comment(
            "instagram-standalone",
            IG_GRAPH_HOST,
            rt,
            ctx,
            parent_post_id,
            comment,
        )
        .await
    }

    async fn analytics(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        days: u16,
    ) -> Result<Vec<AnalyticsSeries>, ProviderError> {
        shared_analytics("instagram-standalone", IG_GRAPH_HOST, rt, ctx, days).await
    }

    async fn post_analytics(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        post_id: &str,
    ) -> Result<Vec<AnalyticsSeries>, ProviderError> {
        shared_post_analytics("instagram-standalone", IG_GRAPH_HOST, rt, ctx, post_id).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::{AppError, HttpClient, HttpResponse};
    use crate::providers::{ClientConfig, MediaItem, MediaSource};
    use std::collections::{HashMap, VecDeque};
    use std::sync::Mutex;

    struct QueueHttp(Mutex<VecDeque<HttpResponse>>);

    #[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
    #[cfg_attr(not(target_arch = "wasm32"), async_trait)]
    impl HttpClient for QueueHttp {
        async fn send(&self, _req: HttpRequest) -> Result<HttpResponse, AppError> {
            Ok(self.0.lock().unwrap().pop_front().expect("mock response"))
        }
    }

    struct MockMedia;

    #[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
    #[cfg_attr(not(target_arch = "wasm32"), async_trait)]
    impl MediaSource for MockMedia {
        async fn size_bytes(&self, _item: &MediaItem) -> Result<u64, ProviderError> {
            Ok(1024)
        }
        async fn read_range(
            &self,
            _item: &MediaItem,
            _s: u64,
            _e: u64,
        ) -> Result<Vec<u8>, ProviderError> {
            Ok(vec![0; 16])
        }
        async fn read_all_capped(
            &self,
            _item: &MediaItem,
            _m: u64,
        ) -> Result<Vec<u8>, ProviderError> {
            Ok(vec![0; 16])
        }
        fn public_https_url(&self, item: &MediaItem) -> Result<String, ProviderError> {
            Ok(item.url.clone())
        }
    }

    fn resp(status: u16, body: Value) -> HttpResponse {
        HttpResponse {
            status,
            headers: HashMap::new(),
            body: body.to_string().into_bytes(),
        }
    }

    #[tokio::test]
    async fn instagram_container_state_machine_and_2207051_probe_guard() {
        let http = QueueHttp(Mutex::new(VecDeque::from([
            // 1. create container
            resp(200, json!({ "id": "container_99" })),
            // 2. check_post_status -> IN_PROGRESS
            resp(200, json!({ "status_code": "IN_PROGRESS" })),
            // 3. check_post_status -> FINISHED
            resp(200, json!({ "status_code": "FINISHED" })),
            // 4. finalize_post -> media_publish fails with 2207051
            resp(
                400,
                json!({ "error": { "code": 36003, "error_subcode": 2207051, "message": "Action blocked" } }),
            ),
            // 5. 2207051 probe check -> container actually PUBLISHED!
            resp(200, json!({ "status_code": "PUBLISHED" })),
            // 6. permalink fetch
            resp(
                200,
                json!({ "permalink": "https://www.instagram.com/p/ABC123/" }),
            ),
        ])));
        let media = MockMedia;
        let cfg = ClientConfig::default();
        let rt = ProviderRuntime {
            http: &http,
            media: &media,
            config: &cfg,
            now_unix: 1_700_000_000,
        };
        let ctx = IntegrationContext {
            integration_id: "int1".into(),
            account_id: "ig_123".into(),
            profile_handle: "postiz_test".into(),
            access_token: "tok".into(),
            refresh_token: None,
            instance_url: None,
            metadata: json!({}),
        };
        let post = PostInput {
            post_db_id: "p1".into(),
            account_id: "ig_123".into(),
            message: "Hello IG!".into(),
            title: None,
            media: vec![MediaItem {
                storage_key: None,
                url: "https://cdn.example.com/photo.jpg".into(),
                mime_type: "image/jpeg".into(),
                size_bytes: Some(2048),
                width: Some(1080),
                height: Some(1080),
                alt_text: Some("A photo".into()),
                thumbnail_url: None,
                thumbnail_timestamp_ms: None,
            }],
            settings: json!({}),
            idempotency_key: None,
        };

        let provider = InstagramGraphProvider;
        let p1 = provider.post(&rt, &ctx, &post).await.unwrap();
        let pending_data = match p1 {
            PublishOutcome::Pending { pending_data, .. } => pending_data,
            other => panic!("expected Pending, got {other:?}"),
        };

        let p2 = provider
            .check_post_status(&rt, &ctx, &pending_data)
            .await
            .unwrap();
        assert!(matches!(p2, PublishOutcome::Pending { .. }));

        let p3 = provider
            .check_post_status(&rt, &ctx, &pending_data)
            .await
            .unwrap();
        let ready_data = match p3 {
            PublishOutcome::Ready { pending_data } => pending_data,
            other => panic!("expected Ready, got {other:?}"),
        };

        let p4 = provider
            .finalize_post(&rt, &ctx, &ready_data)
            .await
            .unwrap();
        match p4 {
            PublishOutcome::Completed {
                post_id,
                release_url,
            } => {
                assert_eq!(post_id, "container_99");
                assert_eq!(release_url, "https://www.instagram.com/p/ABC123/");
            }
            other => panic!("expected Completed via 2207051 probe guard, got {other:?}"),
        }
    }
}
