//! Durable two-phase idempotent publishing engine, webhook delivery,
//! proactive token refresh, RSS AutoPost polling, and cron scheduler tick.

use crate::crypto::{decrypt_secret, encrypt_secret, new_uuid_v7, sign_webhook_payload};
use crate::domain::{
    find_next_slot, next_occurrence, parse_feed_xml, parse_rfc3339_utc, render_template,
    unix_to_rfc3339,
};
use crate::ports::{
    AppConfig, AppError, Clock, Database, DbRow, DbValue, HttpClient, HttpMethod, HttpRequest,
    JobQueue, ObjectStorage, QueueMessage,
};
use crate::providers::{
    ClientConfig, IntegrationContext, MediaItem, PostInput, ProviderError, ProviderRegistry,
    ProviderRuntime, PublishOutcome, StorageMediaSource,
};
use crate::security::validate_outbound_url;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

/// Shared runtime services passed across API handlers, scheduler ticks, and queue consumers.
#[derive(Clone)]
pub struct AppServices {
    pub db: Arc<dyn Database>,
    pub storage: Arc<dyn ObjectStorage>,
    pub http: Arc<dyn HttpClient>,
    pub queue: Arc<dyn JobQueue>,
    pub clock: Arc<dyn Clock>,
    pub config: AppConfig,
    pub providers: Arc<ProviderRegistry>,
}

impl AppServices {
    pub fn now_unix(&self) -> i64 {
        self.clock.now_unix()
    }

    pub fn now_rfc3339(&self) -> String {
        self.clock.now_rfc3339()
    }

    pub fn new_id(&self) -> String {
        new_uuid_v7(self.clock.now_unix() * 1000)
    }

    pub fn callback_url(&self, provider_id: &str) -> String {
        format!(
            "{}/api/v1/integrations/callback/{provider_id}",
            self.config.app_url.trim_end_matches('/')
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublishResult {
    pub post_id: String,
    pub state: String,
    pub release_id: Option<String>,
    pub release_url: Option<String>,
    pub message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SchedulerTickReport {
    pub reclaimed_leases: usize,
    pub claimed_posts: usize,
    pub checked_pending: usize,
    pub refreshed_tokens: usize,
    pub polled_autoposts: usize,
    pub processed_jobs: usize,
}

/// Resolve OAuth/API `ClientConfig` for a provider, preferring:
/// 1. Organization-level encrypted `provider_configs`
/// 2. Global encrypted `provider_configs`
/// 3. Environment variables defined on `Capabilities`
pub async fn resolve_provider_client_config(
    services: &AppServices,
    org_id: &str,
    provider_id: &str,
    instance_url_override: Option<String>,
) -> Result<(ClientConfig, &'static str), AppError> {
    let provider = services
        .providers
        .get(provider_id)
        .ok_or_else(|| AppError::NotFound(format!("Unknown social provider '{provider_id}'")))?;
    let caps = provider.capabilities();

    let row = services
        .db
        .query_one(
            "SELECT client_id, client_secret_enc, extra_config_enc, enabled \
             FROM provider_configs \
             WHERE provider_id = ? AND (organization_id = ? OR organization_id IS NULL) \
             ORDER BY CASE WHEN organization_id IS NOT NULL THEN 0 ELSE 1 END \
             LIMIT 1",
            &[DbValue::from(provider_id), DbValue::from(org_id)],
        )
        .await?;

    let mut client_id = String::new();
    let mut client_secret: Option<String> = None;
    let mut extra: HashMap<String, String> = HashMap::new();
    let mut source: &'static str = "none";

    if let Some(r) = row {
        if let Some(cid) = r.get_str("client_id").filter(|s| !s.trim().is_empty()) {
            client_id = cid;
            source = "db";
        }
        if let Some(enc) = r
            .get_str("client_secret_enc")
            .filter(|s| !s.trim().is_empty())
        {
            client_secret = Some(decrypt_secret(&services.config.master_key, &enc)?);
            source = "db";
        }
        if let Some(extra_enc) = r
            .get_str("extra_config_enc")
            .filter(|s| !s.trim().is_empty())
        {
            if let Ok(plain) = decrypt_secret(&services.config.master_key, &extra_enc) {
                if let Ok(map) = serde_json::from_str::<HashMap<String, String>>(&plain) {
                    extra = map;
                    source = "db";
                }
            }
        }
    }

    // M-2: Support canonical env var names + common aliases across providers, .env.example & Cloudflare Worker
    let id_aliases: &[&str] = match provider_id {
        "slack" => &["SLACK_CLIENT_ID", "SLACK_ID"],
        "youtube" => &["YOUTUBE_CLIENT_ID", "GOOGLE_CLIENT_ID"],
        "gmb" => &["GOOGLE_GMB_CLIENT_ID", "GOOGLE_CLIENT_ID"],
        "pinterest" => &["PINTEREST_CLIENT_ID", "PINTEREST_APP_ID"],
        "telegram" => &["TELEGRAM_BOT_TOKEN", "TELEGRAM_TOKEN"],
        _ => &[],
    };
    let secret_aliases: &[&str] = match provider_id {
        "slack" => &["SLACK_CLIENT_SECRET", "SLACK_SECRET"],
        "youtube" => &["YOUTUBE_CLIENT_SECRET", "GOOGLE_CLIENT_SECRET"],
        "gmb" => &["GOOGLE_GMB_CLIENT_SECRET", "GOOGLE_CLIENT_SECRET"],
        "pinterest" => &["PINTEREST_CLIENT_SECRET", "PINTEREST_APP_SECRET"],
        _ => &[],
    };

    if client_id.is_empty() {
        let env_val = caps
            .env_client_id_var
            .and_then(|n| services.config.env_var(n))
            .or_else(|| id_aliases.iter().find_map(|n| services.config.env_var(n)));
        if let Some(v) = env_val {
            client_id = v;
            if source == "none" {
                source = "env";
            }
        }
    }
    if client_secret.is_none() {
        let env_val = caps
            .env_client_secret_var
            .and_then(|n| services.config.env_var(n))
            .or_else(|| {
                secret_aliases
                    .iter()
                    .find_map(|n| services.config.env_var(n))
            });
        if let Some(v) = env_val {
            client_secret = Some(v);
            if source == "none" {
                source = "env";
            }
        }
    }
    if provider_id == "discord"
        && !extra.contains_key("DISCORD_BOT_TOKEN_ID")
        && !extra.contains_key("DISCORD_BOT_TOKEN")
    {
        if let Some(bt) = services
            .config
            .env_var("DISCORD_BOT_TOKEN_ID")
            .or_else(|| services.config.env_var("DISCORD_BOT_TOKEN"))
        {
            extra.insert("DISCORD_BOT_TOKEN".into(), bt);
        }
    }

    let instance_url = instance_url_override
        .or_else(|| extra.get("instance_url").cloned())
        .filter(|s| !s.trim().is_empty());

    Ok((
        ClientConfig {
            client_id,
            client_secret,
            redirect_uri: services.callback_url(provider_id),
            instance_url,
            extra,
        },
        source,
    ))
}

async fn load_media_items(
    services: &AppServices,
    org_id: &str,
    media_ids_json: &str,
) -> Result<Vec<MediaItem>, AppError> {
    let ids: Vec<String> = serde_json::from_str(media_ids_json).unwrap_or_default();
    let mut items = Vec::with_capacity(ids.len());

    for media_id in ids {
        let row = services
            .db
            .query_one(
                "SELECT storage_key, mime_type, file_size, width, height, alt_text, thumbnail_url \
                 FROM media WHERE id = ? AND organization_id = ? AND deleted_at IS NULL",
                &[DbValue::from(media_id), DbValue::from(org_id)],
            )
            .await?;

        if let Some(r) = row {
            let key = r.req_str("storage_key")?;
            let url = services.storage.public_url(&key);
            items.push(MediaItem {
                storage_key: Some(key),
                url,
                mime_type: r.req_str("mime_type")?,
                size_bytes: r.get_i64("file_size").map(|v| v.max(0) as u64),
                width: r.get_i64("width").map(|v| v.max(0) as u32),
                height: r.get_i64("height").map(|v| v.max(0) as u32),
                alt_text: r.get_str("alt_text"),
                thumbnail_url: r.get_str("thumbnail_url"),
                thumbnail_timestamp_ms: None,
            });
        }
    }
    Ok(items)
}

fn build_integration_context(
    services: &AppServices,
    row: &DbRow,
) -> Result<(IntegrationContext, bool), AppError> {
    let access_token = decrypt_secret(
        &services.config.master_key,
        &row.req_str("access_token_enc")?,
    )?;
    let refresh_token = match row.get_str("refresh_token_enc") {
        Some(enc) if !enc.is_empty() => Some(decrypt_secret(&services.config.master_key, &enc)?),
        _ => None,
    };
    let metadata: Value = row
        .get_str("additional_settings_json")
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| json!({}));
    let is_demo = metadata
        .get("sandbox_demo")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    Ok((
        IntegrationContext {
            integration_id: row.req_str("id")?,
            account_id: row.req_str("internal_id")?,
            profile_handle: row.get_str("profile_handle").unwrap_or_default(),
            access_token,
            refresh_token,
            instance_url: row.get_str("custom_instance_url"),
            metadata,
        },
        is_demo,
    ))
}

#[allow(clippy::too_many_arguments)]
async fn record_attempt(
    services: &AppServices,
    post_id: &str,
    org_id: &str,
    attempt_no: i64,
    started_at: &str,
    outcome: &str,
    error_code: Option<&str>,
    provider_message: Option<&str>,
    remediation_hint: Option<&str>,
) {
    let attempt_id = services.new_id();
    let finished_at = services.now_rfc3339();
    let _ = services
        .db
        .execute(
            "INSERT INTO post_execution_attempts \
             (id, post_id, organization_id, attempt_no, started_at, finished_at, outcome, error_code, provider_message, remediation_hint) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT(post_id, attempt_no) DO UPDATE SET \
             finished_at = excluded.finished_at, outcome = excluded.outcome, \
             error_code = excluded.error_code, provider_message = excluded.provider_message, \
             remediation_hint = excluded.remediation_hint",
            &[
                DbValue::from(attempt_id),
                DbValue::from(post_id),
                DbValue::from(org_id),
                DbValue::from(attempt_no.max(1)),
                DbValue::from(started_at),
                DbValue::from(finished_at),
                DbValue::from(outcome),
                DbValue::from(error_code.map(|s| s.to_string())),
                DbValue::from(provider_message.map(|s| s.chars().take(1000).collect::<String>())),
                DbValue::from(remediation_hint.map(|s| s.to_string())),
            ],
        )
        .await;
}

async fn emit_org_notification(
    services: &AppServices,
    org_id: &str,
    level: &str,
    title: &str,
    content: &str,
    link: Option<&str>,
) {
    let id = services.new_id();
    let now = services.now_rfc3339();
    let _ = services
        .db
        .execute(
            "INSERT INTO notifications (id, organization_id, level, title, content, link, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?)",
            &[
                DbValue::from(id),
                DbValue::from(org_id),
                DbValue::from(level),
                DbValue::from(title),
                DbValue::from(content),
                DbValue::from(link.map(|s| s.to_string())),
                DbValue::from(now),
            ],
        )
        .await;
}

/// Queue webhook deliveries for all active org webhooks subscribed to `event_type`.
pub async fn fanout_webhooks(
    services: &AppServices,
    org_id: &str,
    integration_id: Option<&str>,
    event_type: &str,
    payload: Value,
) {
    let rows = match services
        .db
        .query(
            "SELECT id, events_json, integration_ids_json FROM webhooks \
             WHERE organization_id = ? AND active = 1 AND deleted_at IS NULL",
            &[DbValue::from(org_id)],
        )
        .await
    {
        Ok(r) => r,
        Err(_) => return,
    };

    for row in rows {
        let Ok(webhook_id) = row.req_str("id") else {
            continue;
        };
        let events: Vec<String> = row
            .get_str("events_json")
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        if !events.iter().any(|e| e == event_type || e == "*") {
            continue;
        }
        if let Some(filter_ids) = row
            .get_str("integration_ids_json")
            .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
        {
            if !filter_ids.is_empty() {
                let matches = integration_id
                    .map(|iid| filter_ids.iter().any(|f| f == iid))
                    .unwrap_or(false);
                if !matches {
                    continue;
                }
            }
        }
        let _ = services
            .queue
            .enqueue(
                QueueMessage::DeliverWebhook {
                    webhook_id,
                    event_type: event_type.to_string(),
                    payload: payload.clone(),
                },
                None,
            )
            .await;
    }
}

/// Finalize a successfully published post: update DB row, record streak, trigger
/// webhooks/notifications, schedule child comments, and spawn next recurrence row.
#[allow(clippy::too_many_arguments)]
async fn mark_post_published(
    services: &AppServices,
    post: &DbRow,
    provider_id: &str,
    release_id: &str,
    release_url: &str,
    warning_message: Option<&str>,
    attempt_no: i64,
    started_at: &str,
) -> Result<PublishResult, AppError> {
    let post_id = post.req_str("id")?;
    let org_id = post.req_str("organization_id")?;
    let integration_id = post.req_str("integration_id")?;
    let now = services.now_rfc3339();

    services
        .db
        .execute(
            "UPDATE posts SET \
             state = 'PUBLISHED', published_at = ?, release_id = ?, release_url = ?, \
             pending_data_json = NULL, locked_by = NULL, locked_until = NULL, \
             last_error_code = NULL, last_error_message = ?, remediation_hint = NULL, updated_at = ? \
             WHERE id = ?",
            &[
                DbValue::from(now.clone()),
                DbValue::from(release_id),
                DbValue::from(release_url),
                DbValue::from(warning_message.map(|s| s.to_string())),
                DbValue::from(now.clone()),
                DbValue::from(post_id.clone()),
            ],
        )
        .await?;

    // Set streak_since on organization if not yet set
    let _ = services
        .db
        .execute(
            "UPDATE organizations SET streak_since = COALESCE(streak_since, ?), updated_at = ? WHERE id = ?",
            &[
                DbValue::from(now.clone()),
                DbValue::from(now.clone()),
                DbValue::from(org_id.clone()),
            ],
        )
        .await;

    record_attempt(
        services,
        &post_id,
        &org_id,
        attempt_no,
        started_at,
        "success",
        None,
        warning_message,
        None,
    )
    .await;

    emit_org_notification(
        services,
        &org_id,
        "success",
        &format!("Published to {provider_id}"),
        &format!("Your post is now live: {release_url}"),
        Some(&format!("/posts/{post_id}")),
    )
    .await;

    fanout_webhooks(
        services,
        &org_id,
        Some(&integration_id),
        "post.published",
        json!({
            "event": "post.published",
            "post_id": post_id,
            "organization_id": org_id,
            "integration_id": integration_id,
            "provider_id": provider_id,
            "release_id": release_id,
            "release_url": release_url,
            "published_at": now,
        }),
    )
    .await;

    // Schedule/enqueue child thread replies or delayed first comments
    let children = services
        .db
        .query(
            "SELECT id, delay_minutes FROM posts \
             WHERE parent_post_id = ? AND state IN ('DRAFT', 'QUEUE') AND deleted_at IS NULL \
             ORDER BY thread_order ASC",
            &[DbValue::from(post_id.clone())],
        )
        .await
        .unwrap_or_default();

    for child in children {
        if let Ok(child_id) = child.req_str("id") {
            let delay_mins = child.get_i64("delay_minutes").unwrap_or(0).max(0);
            let child_publish_at = unix_to_rfc3339(services.now_unix() + delay_mins * 60);
            let _ = services
                .db
                .execute(
                    "UPDATE posts SET state = 'QUEUE', publish_at = ?, updated_at = ? WHERE id = ?",
                    &[
                        DbValue::from(child_publish_at),
                        DbValue::from(now.clone()),
                        DbValue::from(child_id.clone()),
                    ],
                )
                .await;
            let _ = services
                .queue
                .enqueue(
                    QueueMessage::PublishPost { post_id: child_id },
                    if delay_mins > 0 {
                        Some((delay_mins * 60) as u64)
                    } else {
                        None
                    },
                )
                .await;
        }
    }

    // Spawn next recurring occurrence (DST-safe) if recurrence_rule is set
    if let Some(rule) = post
        .get_str("recurrence_rule")
        .filter(|s| !s.trim().is_empty())
    {
        let tz = post
            .get_str("timezone_name")
            .unwrap_or_else(|| "UTC".into());
        let current_publish_at = post.req_str("publish_at")?;
        let next_count = post.get_i64("recurrence_count").unwrap_or(0) + 1;
        let max_count = post.get_i64("recurrence_max_count");
        let end_at = post.get_str("recurrence_end_at");

        let under_limit = max_count.map(|m| next_count < m).unwrap_or(true);
        if under_limit {
            if let Ok(Some(next_publish_at)) = next_occurrence(&current_publish_at, &tz, &rule) {
                let before_end = match &end_at {
                    Some(end_s) => match (
                        parse_rfc3339_utc(&next_publish_at),
                        parse_rfc3339_utc(end_s),
                    ) {
                        (Ok(n), Ok(e)) => n <= e,
                        _ => true,
                    },
                    None => true,
                };
                if before_end {
                    let new_id = services.new_id();
                    let new_group_id = services.new_id();
                    let _ = services
                        .db
                        .execute(
                            "INSERT INTO posts \
                             (id, organization_id, integration_id, group_id, state, content, title, \
                              media_ids_json, settings_json, publish_at, timezone_name, \
                              recurrence_rule, recurrence_end_at, recurrence_max_count, recurrence_count, \
                              evergreen_queue_id, creation_method, created_by, created_at, updated_at) \
                             VALUES (?, ?, ?, ?, 'QUEUE', ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'RECURRENCE', ?, ?, ?)",
                            &[
                                DbValue::from(new_id),
                                DbValue::from(org_id),
                                DbValue::from(integration_id),
                                DbValue::from(new_group_id),
                                DbValue::from(post.get_str("content").unwrap_or_default()),
                                DbValue::from(post.get_str("title")),
                                DbValue::from(post.get_str("media_ids_json").unwrap_or_else(|| "[]".into())),
                                DbValue::from(post.get_str("settings_json").unwrap_or_else(|| "{}".into())),
                                DbValue::from(next_publish_at),
                                DbValue::from(tz),
                                DbValue::from(rule),
                                DbValue::from(end_at),
                                DbValue::from(max_count),
                                DbValue::from(next_count),
                                DbValue::from(post.get_str("evergreen_queue_id")),
                                DbValue::from(post.get_str("created_by")),
                                DbValue::from(now.clone()),
                                DbValue::from(now),
                            ],
                        )
                        .await;
                }
            }
        }
    }

    Ok(PublishResult {
        post_id,
        state: "PUBLISHED".into(),
        release_id: Some(release_id.to_string()),
        release_url: Some(release_url.to_string()),
        message: warning_message.map(|s| s.to_string()),
    })
}

async fn handle_provider_error(
    services: &AppServices,
    post: &DbRow,
    provider_id: &str,
    err: ProviderError,
    attempt_no: i64,
    started_at: &str,
) -> Result<PublishResult, AppError> {
    let post_id = post.req_str("id")?;
    let org_id = post.req_str("organization_id")?;
    let integration_id = post.req_str("integration_id")?;
    let max_attempts = post.get_i64("max_attempts").unwrap_or(5);
    let now = services.now_rfc3339();

    if let ProviderError::PublishedWithError {
        post_id: release_id,
        release_url,
        message,
        ..
    } = err
    {
        return mark_post_published(
            services,
            post,
            provider_id,
            &release_id,
            &release_url,
            Some(&message),
            attempt_no,
            started_at,
        )
        .await;
    }

    let outcome_code = err.outcome_code();
    let hint = err.remediation_hint();
    let err_msg = err.to_string();

    record_attempt(
        services,
        &post_id,
        &org_id,
        attempt_no,
        started_at,
        outcome_code,
        Some(outcome_code),
        Some(&err_msg),
        Some(&hint),
    )
    .await;

    match err {
        ProviderError::RateLimited { .. } | ProviderError::Retryable { .. }
            if attempt_no < max_attempts =>
        {
            let backoff_secs = match err {
                ProviderError::RateLimited {
                    retry_after_secs: Some(s),
                    ..
                } => s.clamp(30, 3600) as i64,
                _ => (30i64 * (1i64 << (attempt_no.min(6) as u32))).min(3600),
            };
            let next_run = unix_to_rfc3339(services.now_unix() + backoff_secs);

            services
                .db
                .execute(
                    "UPDATE posts SET \
                     state = 'QUEUE', publish_at = ?, locked_by = NULL, locked_until = NULL, \
                     last_error_code = ?, last_error_message = ?, remediation_hint = ?, updated_at = ? \
                     WHERE id = ?",
                    &[
                        DbValue::from(next_run),
                        DbValue::from(outcome_code),
                        DbValue::from(err_msg.clone()),
                        DbValue::from(hint),
                        DbValue::from(now),
                        DbValue::from(post_id.clone()),
                    ],
                )
                .await?;

            let _ = services
                .queue
                .enqueue(
                    QueueMessage::PublishPost {
                        post_id: post_id.clone(),
                    },
                    Some(backoff_secs as u64),
                )
                .await;

            Ok(PublishResult {
                post_id,
                state: "QUEUE".into(),
                release_id: None,
                release_url: None,
                message: Some(format!("Scheduled retry in {backoff_secs}s: {err_msg}")),
            })
        }
        ProviderError::Disconnect { .. } => {
            // Flag channel for reconnection
            let _ = services
                .db
                .execute(
                    "UPDATE integrations SET refresh_needed = 1, last_error = ?, updated_at = ? WHERE id = ?",
                    &[
                        DbValue::from(err_msg.clone()),
                        DbValue::from(now.clone()),
                        DbValue::from(integration_id.clone()),
                    ],
                )
                .await;

            mark_post_error(
                services,
                &post_id,
                &org_id,
                &integration_id,
                provider_id,
                outcome_code,
                &err_msg,
                &hint,
            )
            .await
        }
        _ => {
            mark_post_error(
                services,
                &post_id,
                &org_id,
                &integration_id,
                provider_id,
                outcome_code,
                &err_msg,
                &hint,
            )
            .await
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn mark_post_error(
    services: &AppServices,
    post_id: &str,
    org_id: &str,
    integration_id: &str,
    provider_id: &str,
    error_code: &str,
    error_message: &str,
    remediation_hint: &str,
) -> Result<PublishResult, AppError> {
    let now = services.now_rfc3339();
    services
        .db
        .execute(
            "UPDATE posts SET \
             state = 'ERROR', locked_by = NULL, locked_until = NULL, \
             last_error_code = ?, last_error_message = ?, remediation_hint = ?, updated_at = ? \
             WHERE id = ?",
            &[
                DbValue::from(error_code),
                DbValue::from(error_message),
                DbValue::from(remediation_hint),
                DbValue::from(now),
                DbValue::from(post_id),
            ],
        )
        .await?;

    emit_org_notification(
        services,
        org_id,
        "error",
        &format!("Publishing failed on {provider_id}"),
        &format!("{error_message} — {remediation_hint}"),
        Some(&format!("/posts/{post_id}")),
    )
    .await;

    fanout_webhooks(
        services,
        org_id,
        Some(integration_id),
        "post.failed",
        json!({
            "event": "post.failed",
            "post_id": post_id,
            "organization_id": org_id,
            "integration_id": integration_id,
            "provider_id": provider_id,
            "error_code": error_code,
            "error_message": error_message,
            "remediation_hint": remediation_hint,
        }),
    )
    .await;

    Ok(PublishResult {
        post_id: post_id.to_string(),
        state: "ERROR".into(),
        release_id: None,
        release_url: None,
        message: Some(error_message.to_string()),
    })
}

/// Two-phase idempotent publishing engine.
/// Atomically leases a `QUEUE` post -> resolves secrets/media -> publishes via `SocialProvider`.
pub async fn process_publish_post(
    services: &AppServices,
    post_id: &str,
) -> Result<PublishResult, AppError> {
    let now_unix = services.now_unix();
    let started_at = services.now_rfc3339();
    let worker_id = format!("worker-{}", services.new_id());
    let locked_until = unix_to_rfc3339(now_unix + 300); // 5-minute publish lease

    // Atomic lease claim — only claims if state is QUEUE and not deleted
    let claimed = services
        .db
        .query_one(
            "UPDATE posts SET \
             state = 'PUBLISHING', locked_by = ?, locked_until = ?, \
             attempt_count = attempt_count + 1, updated_at = ? \
             WHERE id = ? AND state = 'QUEUE' AND deleted_at IS NULL \
             RETURNING *",
            &[
                DbValue::from(worker_id),
                DbValue::from(locked_until),
                DbValue::from(started_at.clone()),
                DbValue::from(post_id),
            ],
        )
        .await?;

    let Some(post) = claimed else {
        // Already claimed, published, or deleted
        let existing = services
            .db
            .query_one(
                "SELECT state, release_id, release_url FROM posts WHERE id = ?",
                &[DbValue::from(post_id)],
            )
            .await?;
        let state = existing
            .as_ref()
            .and_then(|r| r.get_str("state"))
            .unwrap_or_else(|| "UNKNOWN".into());
        return Ok(PublishResult {
            post_id: post_id.to_string(),
            state,
            release_id: existing.as_ref().and_then(|r| r.get_str("release_id")),
            release_url: existing.as_ref().and_then(|r| r.get_str("release_url")),
            message: Some("Post was not in QUEUE state; skipped duplicate execution".into()),
        });
    };

    let org_id = post.req_str("organization_id")?;
    let integration_id = post.req_str("integration_id")?;
    let attempt_no = post.get_i64("attempt_count").unwrap_or(1);

    let integration_row = match services
        .db
        .query_one(
            "SELECT * FROM integrations WHERE id = ? AND organization_id = ? AND deleted_at IS NULL",
            &[DbValue::from(integration_id.clone()), DbValue::from(org_id.clone())],
        )
        .await?
    {
        Some(r) => r,
        None => {
            return mark_post_error(
                services,
                post_id,
                &org_id,
                &integration_id,
                "unknown",
                "fatal_error",
                "Target channel no longer exists",
                "Reconnect or reassign this post to an active channel.",
            )
            .await;
        }
    };

    let provider_id = integration_row.req_str("provider_id")?;
    if integration_row.get_bool("disabled") {
        return mark_post_error(
            services,
            post_id,
            &org_id,
            &integration_id,
            &provider_id,
            "fatal_error",
            "Target channel is disabled",
            "Enable the channel in Channels and retry this post.",
        )
        .await;
    }

    let (mut ctx, is_sandbox_demo) = build_integration_context(services, &integration_row)?;

    // Sandbox demo channel: cleanly simulates publish with an explicit demo:// URL
    if is_sandbox_demo {
        let demo_release_id = format!("demo_{}", services.new_id());
        let demo_url = format!("demo://{provider_id}/{post_id}");
        return mark_post_published(
            services,
            &post,
            &provider_id,
            &demo_release_id,
            &demo_url,
            Some("Published to sandbox demo channel (no external social API call made)."),
            attempt_no,
            &started_at,
        )
        .await;
    }

    let Some(provider) = services.providers.get(&provider_id) else {
        return mark_post_error(
            services,
            post_id,
            &org_id,
            &integration_id,
            &provider_id,
            "fatal_error",
            &format!("Provider '{provider_id}' is not registered"),
            "Check provider configuration.",
        )
        .await;
    };

    let (client_cfg, _) =
        resolve_provider_client_config(services, &org_id, &provider_id, ctx.instance_url.clone())
            .await?;

    let media = load_media_items(
        services,
        &org_id,
        &post
            .get_str("media_ids_json")
            .unwrap_or_else(|| "[]".into()),
    )
    .await?;

    let settings: Value = post
        .get_str("settings_json")
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| json!({}));

    let post_input = PostInput {
        post_db_id: post_id.to_string(),
        account_id: ctx.account_id.clone(),
        message: post.get_str("content").unwrap_or_default(),
        title: post.get_str("title"),
        media,
        settings,
        idempotency_key: post
            .get_str("idempotency_key")
            .or_else(|| Some(post_id.to_string())),
    };

    let media_source = StorageMediaSource {
        storage: services.storage.as_ref(),
        http: services.http.as_ref(),
    };
    let rt = ProviderRuntime {
        http: services.http.as_ref(),
        media: &media_source,
        config: &client_cfg,
        now_unix,
    };

    // Determine if this is a child comment/thread reply
    let parent_release_id = if let Some(parent_id) = post.get_str("parent_post_id") {
        services
            .db
            .query_one(
                "SELECT release_id FROM posts WHERE id = ?",
                &[DbValue::from(parent_id)],
            )
            .await?
            .and_then(|r| r.get_str("release_id"))
    } else {
        None
    };

    let mut outcome_res = if let Some(ref parent_rel) = parent_release_id {
        provider
            .comment(&rt, &ctx, parent_rel, None, &post_input)
            .await
    } else {
        provider.post(&rt, &ctx, &post_input).await
    };

    // If provider reports RefreshNeeded and we have a refresh token, refresh once & retry!
    if matches!(outcome_res, Err(ProviderError::RefreshNeeded { .. }))
        && process_refresh_token(services, &integration_id)
            .await
            .is_ok()
    {
        if let Ok(Some(reloaded)) = services
            .db
            .query_one(
                "SELECT * FROM integrations WHERE id = ?",
                &[DbValue::from(integration_id.clone())],
            )
            .await
        {
            if let Ok((new_ctx, _)) = build_integration_context(services, &reloaded) {
                ctx = new_ctx;
                outcome_res = if let Some(ref parent_rel) = parent_release_id {
                    provider
                        .comment(&rt, &ctx, parent_rel, None, &post_input)
                        .await
                } else {
                    provider.post(&rt, &ctx, &post_input).await
                };
            }
        }
    }

    match outcome_res {
        Ok(PublishOutcome::Completed {
            post_id: release_id,
            release_url,
        }) => {
            mark_post_published(
                services,
                &post,
                &provider_id,
                &release_id,
                &release_url,
                None,
                attempt_no,
                &started_at,
            )
            .await
        }
        Ok(PublishOutcome::Ready { pending_data }) => {
            match provider.finalize_post(&rt, &ctx, &pending_data).await {
                Ok(PublishOutcome::Completed {
                    post_id: release_id,
                    release_url,
                }) => {
                    mark_post_published(
                        services,
                        &post,
                        &provider_id,
                        &release_id,
                        &release_url,
                        None,
                        attempt_no,
                        &started_at,
                    )
                    .await
                }
                Ok(PublishOutcome::Pending {
                    pending_data: next_pending,
                    poll_after_secs,
                }) => {
                    store_pending_state(
                        services,
                        &post,
                        &next_pending,
                        poll_after_secs,
                        attempt_no,
                        &started_at,
                    )
                    .await
                }
                Ok(PublishOutcome::Ready {
                    pending_data: next_pending,
                }) => {
                    store_pending_state(services, &post, &next_pending, 15, attempt_no, &started_at)
                        .await
                }
                Err(err) => {
                    handle_provider_error(
                        services,
                        &post,
                        &provider_id,
                        err,
                        attempt_no,
                        &started_at,
                    )
                    .await
                }
            }
        }
        Ok(PublishOutcome::Pending {
            pending_data,
            poll_after_secs,
        }) => {
            store_pending_state(
                services,
                &post,
                &pending_data,
                poll_after_secs,
                attempt_no,
                &started_at,
            )
            .await
        }
        Err(err) => {
            handle_provider_error(services, &post, &provider_id, err, attempt_no, &started_at).await
        }
    }
}

async fn store_pending_state(
    services: &AppServices,
    post: &DbRow,
    pending_data: &Value,
    poll_after_secs: u64,
    attempt_no: i64,
    started_at: &str,
) -> Result<PublishResult, AppError> {
    let post_id = post.req_str("id")?;
    let org_id = post.req_str("organization_id")?;
    let now = services.now_rfc3339();
    let delay = poll_after_secs.clamp(5, 300);
    let next_lock = unix_to_rfc3339(services.now_unix() + (delay as i64) + 300);

    services
        .db
        .execute(
            "UPDATE posts SET pending_data_json = ?, locked_until = ?, updated_at = ? WHERE id = ?",
            &[
                DbValue::from(pending_data.to_string()),
                DbValue::from(next_lock),
                DbValue::from(now),
                DbValue::from(post_id.clone()),
            ],
        )
        .await?;

    record_attempt(
        services,
        &post_id,
        &org_id,
        attempt_no,
        started_at,
        "pending",
        None,
        Some("Async media container processing; polling status"),
        None,
    )
    .await;

    let _ = services
        .queue
        .enqueue(
            QueueMessage::CheckPendingPost {
                post_id: post_id.clone(),
            },
            Some(delay),
        )
        .await;

    Ok(PublishResult {
        post_id,
        state: "PUBLISHING".into(),
        release_id: None,
        release_url: None,
        message: Some(format!(
            "Async upload processing; checking again in {delay}s"
        )),
    })
}

/// Poll an async transcoding container (`check_post_status`) and call `finalize_post` when ready.
pub async fn process_check_pending_post(
    services: &AppServices,
    post_id: &str,
) -> Result<PublishResult, AppError> {
    let started_at = services.now_rfc3339();
    let Some(post) = services
        .db
        .query_one(
            "SELECT * FROM posts WHERE id = ? AND state = 'PUBLISHING' AND pending_data_json IS NOT NULL AND deleted_at IS NULL",
            &[DbValue::from(post_id)],
        )
        .await?
    else {
        return Ok(PublishResult {
            post_id: post_id.to_string(),
            state: "SKIPPED".into(),
            release_id: None,
            release_url: None,
            message: Some("Post is no longer pending".into()),
        });
    };

    let org_id = post.req_str("organization_id")?;
    let integration_id = post.req_str("integration_id")?;
    let attempt_no = post.get_i64("attempt_count").unwrap_or(1);
    let pending_data: Value = post
        .get_str("pending_data_json")
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| json!({}));

    let integration_row = services
        .db
        .query_one(
            "SELECT * FROM integrations WHERE id = ?",
            &[DbValue::from(integration_id.clone())],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("Integration not found".into()))?;

    let provider_id = integration_row.req_str("provider_id")?;
    let provider = services
        .providers
        .get(&provider_id)
        .ok_or_else(|| AppError::NotFound(format!("Provider '{provider_id}' not found")))?;
    let (ctx, _) = build_integration_context(services, &integration_row)?;
    let (client_cfg, _) =
        resolve_provider_client_config(services, &org_id, &provider_id, ctx.instance_url.clone())
            .await?;

    let media_source = StorageMediaSource {
        storage: services.storage.as_ref(),
        http: services.http.as_ref(),
    };
    let rt = ProviderRuntime {
        http: services.http.as_ref(),
        media: &media_source,
        config: &client_cfg,
        now_unix: services.now_unix(),
    };

    match provider.check_post_status(&rt, &ctx, &pending_data).await {
        Ok(PublishOutcome::Completed {
            post_id: release_id,
            release_url,
        }) => {
            mark_post_published(
                services,
                &post,
                &provider_id,
                &release_id,
                &release_url,
                None,
                attempt_no,
                &started_at,
            )
            .await
        }
        Ok(PublishOutcome::Ready {
            pending_data: ready_data,
        }) => match provider.finalize_post(&rt, &ctx, &ready_data).await {
            Ok(PublishOutcome::Completed {
                post_id: release_id,
                release_url,
            }) => {
                mark_post_published(
                    services,
                    &post,
                    &provider_id,
                    &release_id,
                    &release_url,
                    None,
                    attempt_no,
                    &started_at,
                )
                .await
            }
            Ok(PublishOutcome::Pending {
                pending_data: next,
                poll_after_secs,
            }) => {
                store_pending_state(
                    services,
                    &post,
                    &next,
                    poll_after_secs,
                    attempt_no,
                    &started_at,
                )
                .await
            }
            Ok(PublishOutcome::Ready { pending_data: next }) => {
                store_pending_state(services, &post, &next, 15, attempt_no, &started_at).await
            }
            Err(err) => {
                handle_provider_error(services, &post, &provider_id, err, attempt_no, &started_at)
                    .await
            }
        },
        Ok(PublishOutcome::Pending {
            pending_data: next,
            poll_after_secs,
        }) => {
            store_pending_state(
                services,
                &post,
                &next,
                poll_after_secs,
                attempt_no,
                &started_at,
            )
            .await
        }
        Err(err) => {
            handle_provider_error(services, &post, &provider_id, err, attempt_no, &started_at).await
        }
    }
}

/// Deliver an outbound webhook with strict SSRF validation, HMAC-SHA256 signing,
/// and delivery audit logging into `webhook_deliveries`.
pub async fn process_deliver_webhook(
    services: &AppServices,
    webhook_id: &str,
    event_type: &str,
    payload: &Value,
) -> Result<bool, AppError> {
    let Some(wh) = services
        .db
        .query_one(
            "SELECT id, organization_id, url, secret_enc, active FROM webhooks WHERE id = ? AND deleted_at IS NULL",
            &[DbValue::from(webhook_id)],
        )
        .await?
    else {
        return Ok(false);
    };

    let org_id = wh.req_str("organization_id")?;
    let url = wh.req_str("url")?;
    let payload_str = serde_json::to_string(payload).unwrap_or_else(|_| "{}".into());

    // Strict SSRF validation before making any outbound HTTP call
    if let Err(e) = validate_outbound_url(&url, !services.config.is_production()) {
        log_webhook_delivery(
            services,
            webhook_id,
            &org_id,
            event_type,
            &payload_str,
            None,
            Some(&e.to_string()),
            false,
        )
        .await;
        return Err(e);
    }

    let mut req = HttpRequest::new(HttpMethod::Post, &url)
        .header("Content-Type", "application/json")
        .header("User-Agent", "postiz-my-webhooks/1.0")
        .header("X-Postiz-Event", event_type)
        .bytes(payload_str.as_bytes().to_vec());

    if let Some(secret_enc) = wh.get_str("secret_enc").filter(|s| !s.is_empty()) {
        if let Ok(secret) = decrypt_secret(&services.config.master_key, &secret_enc) {
            let sig = sign_webhook_payload(&secret, payload_str.as_bytes());
            req = req.header("X-Postiz-Signature-256", sig);
        }
    }

    match services.http.send(req).await {
        Ok(resp) => {
            let success = (200..300).contains(&resp.status);
            let snippet: String = resp.text().chars().take(500).collect();
            log_webhook_delivery(
                services,
                webhook_id,
                &org_id,
                event_type,
                &payload_str,
                Some(resp.status as i64),
                Some(&snippet),
                success,
            )
            .await;
            Ok(success)
        }
        Err(e) => {
            log_webhook_delivery(
                services,
                webhook_id,
                &org_id,
                event_type,
                &payload_str,
                None,
                Some(&e.to_string()),
                false,
            )
            .await;
            Ok(false)
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn log_webhook_delivery(
    services: &AppServices,
    webhook_id: &str,
    org_id: &str,
    event_type: &str,
    payload_json: &str,
    status_code: Option<i64>,
    response_snippet: Option<&str>,
    success: bool,
) {
    let id = services.new_id();
    let now = services.now_rfc3339();
    let _ = services
        .db
        .execute(
            "INSERT INTO webhook_deliveries \
             (id, webhook_id, organization_id, event_type, payload_json, status_code, response_snippet, success, attempt_no, delivered_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, 1, ?)",
            &[
                DbValue::from(id),
                DbValue::from(webhook_id),
                DbValue::from(org_id),
                DbValue::from(event_type),
                DbValue::from(payload_json),
                DbValue::from(status_code),
                DbValue::from(response_snippet.map(|s| s.to_string())),
                DbValue::from(success),
                DbValue::from(now),
            ],
        )
        .await;
}

/// Proactively refresh an integration's OAuth token, safely coalescing `refresh_token_enc`
/// so a NULL/omitted refresh token in the provider response NEVER wipes an existing one.
pub async fn process_refresh_token(
    services: &AppServices,
    integration_id: &str,
) -> Result<(), AppError> {
    let row = services
        .db
        .query_one(
            "SELECT * FROM integrations WHERE id = ? AND deleted_at IS NULL",
            &[DbValue::from(integration_id)],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("Integration not found".into()))?;

    let org_id = row.req_str("organization_id")?;
    let provider_id = row.req_str("provider_id")?;
    let (ctx, is_demo) = build_integration_context(services, &row)?;
    if is_demo {
        return Ok(());
    }

    let Some(refresh_tok) = ctx.refresh_token.clone() else {
        return Err(AppError::BadRequest(
            "This channel has no refresh token stored; please reconnect it.".into(),
        ));
    };

    let provider = services
        .providers
        .get(&provider_id)
        .ok_or_else(|| AppError::NotFound(format!("Provider '{provider_id}' not found")))?;
    let (client_cfg, _) =
        resolve_provider_client_config(services, &org_id, &provider_id, ctx.instance_url.clone())
            .await?;

    let media_source = StorageMediaSource {
        storage: services.storage.as_ref(),
        http: services.http.as_ref(),
    };
    let rt = ProviderRuntime {
        http: services.http.as_ref(),
        media: &media_source,
        config: &client_cfg,
        now_unix: services.now_unix(),
    };

    let now = services.now_rfc3339();
    match provider.refresh_token(&rt, &refresh_tok, Some(&ctx)).await {
        Ok(details) => {
            let new_access_enc =
                encrypt_secret(&services.config.master_key, &details.access_token)?;
            let new_refresh_enc = match details.refresh_token.as_deref() {
                Some(rtok) if !rtok.trim().is_empty() => {
                    Some(encrypt_secret(&services.config.master_key, rtok)?)
                }
                _ => None,
            };
            let new_expires_at = details
                .expires_in_secs
                .map(|secs| unix_to_rfc3339(services.now_unix() + secs));

            // COALESCE(?, refresh_token_enc) guarantees NULL never erases the existing refresh token!
            services
                .db
                .execute(
                    "UPDATE integrations SET \
                     access_token_enc = ?, \
                     refresh_token_enc = COALESCE(?, refresh_token_enc), \
                     token_expires_at = COALESCE(?, token_expires_at), \
                     refresh_needed = 0, last_error = NULL, last_health_check_at = ?, updated_at = ? \
                     WHERE id = ?",
                    &[
                        DbValue::from(new_access_enc),
                        DbValue::from(new_refresh_enc),
                        DbValue::from(new_expires_at),
                        DbValue::from(now.clone()),
                        DbValue::from(now),
                        DbValue::from(integration_id),
                    ],
                )
                .await?;
            Ok(())
        }
        Err(err) => {
            let msg = err.to_string();
            let flag_reconnect = matches!(
                err,
                ProviderError::Disconnect { .. } | ProviderError::RefreshNeeded { .. }
            );
            let _ = services
                .db
                .execute(
                    "UPDATE integrations SET refresh_needed = ?, last_error = ?, last_health_check_at = ?, updated_at = ? WHERE id = ?",
                    &[
                        DbValue::from(flag_reconnect),
                        DbValue::from(msg.clone()),
                        DbValue::from(now.clone()),
                        DbValue::from(now),
                        DbValue::from(integration_id),
                    ],
                )
                .await;
            Err(AppError::External(msg))
        }
    }
}

/// Poll an RSS/Atom AutoPost feed with SSRF checks, conditional ETag/Last-Modified caching,
/// `last_guid` deduplication, include/exclude keyword filters, and daily caps.
pub async fn process_poll_autopost(
    services: &AppServices,
    autopost_id: &str,
) -> Result<usize, AppError> {
    let Some(ap) = services
        .db
        .query_one(
            "SELECT * FROM autoposts WHERE id = ? AND deleted_at IS NULL",
            &[DbValue::from(autopost_id)],
        )
        .await?
    else {
        return Ok(0);
    };

    let org_id = ap.req_str("organization_id")?;
    let feed_url = ap.req_str("feed_url")?;
    let now = services.now_rfc3339();
    let today = now.chars().take(10).collect::<String>();

    validate_outbound_url(&feed_url, !services.config.is_production())?;

    let mut req = HttpRequest::new(HttpMethod::Get, &feed_url)
        .header("User-Agent", "postiz-my-rss/1.0")
        .header(
            "Accept",
            "application/rss+xml, application/atom+xml, application/xml, text/xml",
        );

    if let Some(etag) = ap.get_str("last_etag").filter(|s| !s.is_empty()) {
        req = req.header("If-None-Match", etag);
    }
    if let Some(lm) = ap.get_str("last_modified").filter(|s| !s.is_empty()) {
        req = req.header("If-Modified-Since", lm);
    }

    let resp = match services.http.send(req).await {
        Ok(r) => r,
        Err(e) => {
            let _ = services
                .db
                .execute(
                    "UPDATE autoposts SET last_checked_at = ?, last_error = ? WHERE id = ?",
                    &[
                        DbValue::from(now),
                        DbValue::from(e.to_string()),
                        DbValue::from(autopost_id),
                    ],
                )
                .await;
            return Err(e);
        }
    };

    if resp.status == 304 {
        let _ = services
            .db
            .execute(
                "UPDATE autoposts SET last_checked_at = ?, last_error = NULL WHERE id = ?",
                &[DbValue::from(now), DbValue::from(autopost_id)],
            )
            .await;
        return Ok(0);
    }

    if resp.status >= 400 {
        let msg = format!("Feed returned HTTP {}", resp.status);
        let _ = services
            .db
            .execute(
                "UPDATE autoposts SET last_checked_at = ?, last_error = ? WHERE id = ?",
                &[
                    DbValue::from(now),
                    DbValue::from(msg.clone()),
                    DbValue::from(autopost_id),
                ],
            )
            .await;
        return Err(AppError::External(msg));
    }

    let items = parse_feed_xml(&resp.text())?;
    let last_guid = ap.get_str("last_guid");
    let include_kw: Vec<String> = ap
        .get_str("include_keywords_json")
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let exclude_kw: Vec<String> = ap
        .get_str("exclude_keywords_json")
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let integration_ids: Vec<String> = ap
        .get_str("integration_ids_json")
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let max_per_day = ap.get_i64("max_per_day").unwrap_or(5).max(1) as usize;
    let prev_today_date = ap.get_str("posted_today_date");
    let mut posted_today = if prev_today_date.as_deref() == Some(today.as_str()) {
        ap.get_i64("posted_today_count").unwrap_or(0).max(0) as usize
    } else {
        0
    };
    let target_state = ap.get_str("target_state").unwrap_or_else(|| "QUEUE".into());
    let on_slot = ap.get_bool("on_slot");
    let template = ap
        .get_str("template")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "{{title}}\n\n{{summary}}\n\n{{url}}".into());

    let mut new_items = Vec::new();
    for item in &items {
        if last_guid.as_deref() == Some(item.guid.as_str()) {
            break;
        }
        new_items.push(item);
    }

    let newest_guid = items.first().map(|i| i.guid.clone()).or(last_guid);
    let mut created_count = 0usize;

    // Process oldest new item first up to daily cap
    for item in new_items.into_iter().rev() {
        if posted_today >= max_per_day {
            break;
        }

        let haystack = format!("{} {}", item.title, item.summary).to_ascii_lowercase();
        if !include_kw.is_empty()
            && !include_kw
                .iter()
                .any(|kw| haystack.contains(&kw.to_ascii_lowercase()))
        {
            continue;
        }
        if exclude_kw
            .iter()
            .any(|kw| !kw.trim().is_empty() && haystack.contains(&kw.to_ascii_lowercase()))
        {
            continue;
        }

        let mut vars = HashMap::new();
        vars.insert("title".into(), item.title.clone());
        vars.insert("url".into(), item.link.clone());
        vars.insert("link".into(), item.link.clone());
        vars.insert("summary".into(), item.summary.chars().take(280).collect());
        let content = render_template(&template, &vars);

        let group_id = services.new_id();
        for iid in &integration_ids {
            // H-6: Verify integration belongs to org_id before scheduling autopost
            let Some(integ_row) = services
                .db
                .query_one(
                    "SELECT posting_times_json FROM integrations WHERE id = ? AND organization_id = ? AND deleted_at IS NULL",
                    &[DbValue::from(iid.clone()), DbValue::from(org_id.clone())],
                )
                .await
                .ok()
                .flatten()
            else {
                continue;
            };
            let publish_at = if on_slot {
                let pt = integ_row
                    .get_str("posting_times_json")
                    .unwrap_or_else(|| "[]".into());
                let existing: Vec<String> = services
                    .db
                    .query(
                        "SELECT publish_at FROM posts WHERE integration_id = ? AND organization_id = ? AND state = 'QUEUE' AND deleted_at IS NULL",
                        &[DbValue::from(iid.clone()), DbValue::from(org_id.clone())],
                    )
                    .await
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|r| r.get_str("publish_at"))
                    .collect();
                find_next_slot(&pt, &existing, "UTC", services.now_unix())
                    .unwrap_or_else(|_| unix_to_rfc3339(services.now_unix() + 300))
            } else {
                unix_to_rfc3339(services.now_unix() + 120)
            };

            let post_id = services.new_id();
            let _ = services
                .db
                .execute(
                    "INSERT INTO posts \
                     (id, organization_id, integration_id, group_id, state, content, title, \
                      publish_at, timezone_name, creation_method, created_at, updated_at) \
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?, 'UTC', 'AUTOPOST', ?, ?)",
                    &[
                        DbValue::from(post_id),
                        DbValue::from(org_id.clone()),
                        DbValue::from(iid.clone()),
                        DbValue::from(group_id.clone()),
                        DbValue::from(target_state.clone()),
                        DbValue::from(content.clone()),
                        DbValue::from(item.title.clone()),
                        DbValue::from(publish_at),
                        DbValue::from(now.clone()),
                        DbValue::from(now.clone()),
                    ],
                )
                .await;
            created_count += 1;
        }
        posted_today += 1;
    }

    let new_etag = resp.header("etag").map(|s| s.to_string());
    let new_lm = resp.header("last-modified").map(|s| s.to_string());

    services
        .db
        .execute(
            "UPDATE autoposts SET \
             last_guid = COALESCE(?, last_guid), \
             last_etag = COALESCE(?, last_etag), \
             last_modified = COALESCE(?, last_modified), \
             posted_today_count = ?, posted_today_date = ?, \
             last_checked_at = ?, last_error = NULL \
             WHERE id = ?",
            &[
                DbValue::from(newest_guid),
                DbValue::from(new_etag),
                DbValue::from(new_lm),
                DbValue::from(posted_today as i64),
                DbValue::from(today),
                DbValue::from(now),
                DbValue::from(autopost_id),
            ],
        )
        .await?;

    Ok(created_count)
}

/// Sync analytics snapshots from a connected social platform into `analytics_snapshots`.
pub async fn process_collect_analytics(
    services: &AppServices,
    integration_id: &str,
    days: u16,
) -> Result<usize, AppError> {
    let row = services
        .db
        .query_one(
            "SELECT * FROM integrations WHERE id = ? AND deleted_at IS NULL",
            &[DbValue::from(integration_id)],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("Integration not found".into()))?;

    let org_id = row.req_str("organization_id")?;
    let provider_id = row.req_str("provider_id")?;
    let (ctx, is_demo) = build_integration_context(services, &row)?;
    if is_demo {
        return Ok(0);
    }

    let provider = services
        .providers
        .get(&provider_id)
        .ok_or_else(|| AppError::NotFound(format!("Provider '{provider_id}' not found")))?;
    let (client_cfg, _) =
        resolve_provider_client_config(services, &org_id, &provider_id, ctx.instance_url.clone())
            .await?;

    let media_source = StorageMediaSource {
        storage: services.storage.as_ref(),
        http: services.http.as_ref(),
    };
    let rt = ProviderRuntime {
        http: services.http.as_ref(),
        media: &media_source,
        config: &client_cfg,
        now_unix: services.now_unix(),
    };

    let series_list = provider
        .analytics(&rt, &ctx, days)
        .await
        .map_err(|e| AppError::External(e.to_string()))?;

    // Aggregate points by date into daily snapshot columns
    #[derive(Default)]
    struct DailyMetrics {
        impressions: i64,
        reach: i64,
        likes: i64,
        comments: i64,
        shares: i64,
        saves: i64,
        clicks: i64,
        followers: i64,
        video_views: i64,
    }

    let mut by_date: HashMap<String, DailyMetrics> = HashMap::new();
    for series in &series_list {
        let key = series.metric_key.to_ascii_lowercase();
        for pt in &series.points {
            let date = pt.date.chars().take(10).collect::<String>();
            let entry = by_date.entry(date).or_default();
            let val = pt.value.round() as i64;
            match key.as_str() {
                "impressions" | "views" => entry.impressions += val,
                "reach" => entry.reach += val,
                "likes" | "reactions" => entry.likes += val,
                "comments" | "replies" => entry.comments += val,
                "shares" | "reposts" | "retweets" => entry.shares += val,
                "saves" | "bookmarks" => entry.saves += val,
                "clicks" | "link_clicks" => entry.clicks += val,
                "followers" | "subscribers" => entry.followers = val,
                "video_views" => entry.video_views += val,
                _ => entry.impressions += val,
            }
        }
    }

    let now = services.now_rfc3339();
    let mut upserted = 0usize;
    for (date, m) in by_date {
        let id = services.new_id();
        services
            .db
            .execute(
                "INSERT INTO analytics_snapshots \
                 (id, organization_id, integration_id, post_id, snapshot_date, \
                  impressions, reach, likes, comments, shares, saves, clicks, followers, video_views, collected_at) \
                 VALUES (?, ?, ?, NULL, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
                 ON CONFLICT(organization_id, integration_id, snapshot_date) WHERE post_id IS NULL \
                 DO UPDATE SET \
                   impressions = excluded.impressions, reach = excluded.reach, likes = excluded.likes, \
                   comments = excluded.comments, shares = excluded.shares, saves = excluded.saves, \
                   clicks = excluded.clicks, followers = excluded.followers, video_views = excluded.video_views, \
                   collected_at = excluded.collected_at",
                &[
                    DbValue::from(id),
                    DbValue::from(org_id.clone()),
                    DbValue::from(integration_id),
                    DbValue::from(date),
                    DbValue::from(m.impressions),
                    DbValue::from(m.reach),
                    DbValue::from(m.likes),
                    DbValue::from(m.comments),
                    DbValue::from(m.shares),
                    DbValue::from(m.saves),
                    DbValue::from(m.clicks),
                    DbValue::from(m.followers),
                    DbValue::from(m.video_views),
                    DbValue::from(now.clone()),
                ],
            )
            .await?;
        upserted += 1;
    }

    Ok(upserted)
}

/// Dispatch a `QueueMessage` (invoked by Cloudflare Queue consumer or local `job_queue` drainer).
pub async fn dispatch_queue_message(
    services: &AppServices,
    msg: QueueMessage,
) -> Result<(), AppError> {
    match msg {
        QueueMessage::PublishPost { post_id } => {
            let _ = process_publish_post(services, &post_id).await?;
        }
        QueueMessage::CheckPendingPost { post_id } => {
            let _ = process_check_pending_post(services, &post_id).await?;
        }
        QueueMessage::DeliverWebhook {
            webhook_id,
            event_type,
            payload,
        } => {
            let _ = process_deliver_webhook(services, &webhook_id, &event_type, &payload).await?;
        }
        QueueMessage::RefreshToken { integration_id } => {
            process_refresh_token(services, &integration_id).await?;
        }
        QueueMessage::PollAutopost { autopost_id } => {
            let _ = process_poll_autopost(services, &autopost_id).await?;
        }
        QueueMessage::CollectAnalytics { integration_id } => {
            let _ = process_collect_analytics(services, &integration_id, 30).await?;
        }
    }
    Ok(())
}

/// Periodic scheduler tick invoked every minute by Cloudflare Cron or Tokio loop.
pub async fn run_scheduler_tick(services: &AppServices) -> Result<SchedulerTickReport, AppError> {
    let now_unix = services.now_unix();
    let now = services.now_rfc3339();
    let mut report = SchedulerTickReport {
        reclaimed_leases: 0,
        claimed_posts: 0,
        checked_pending: 0,
        refreshed_tokens: 0,
        polled_autoposts: 0,
        processed_jobs: 0,
    };

    // 1. Safely reclaim expired PUBLISHING leases
    //    - If pending_data_json exists -> check_post_status
    //    - Otherwise -> mark UNCONFIRMED (NEVER blindly double-post!)
    let expired = services
        .db
        .query(
            "SELECT id, organization_id, pending_data_json FROM posts \
             WHERE state = 'PUBLISHING' AND locked_until IS NOT NULL AND locked_until < ? AND deleted_at IS NULL \
             LIMIT 25",
            &[DbValue::from(now.clone())],
        )
        .await?;

    for row in expired {
        let Ok(post_id) = row.req_str("id") else {
            continue;
        };
        if row.get_str("pending_data_json").is_some() {
            if process_check_pending_post(services, &post_id).await.is_ok() {
                report.checked_pending += 1;
            }
        } else {
            let org_id = row.get_str("organization_id").unwrap_or_default();
            let hint = "Worker lease expired mid-publish. Verify on the social platform whether the post went live before retrying to avoid duplicates.";
            let _ = services
                .db
                .execute(
                    "UPDATE posts SET state = 'UNCONFIRMED', locked_by = NULL, locked_until = NULL, \
                     last_error_code = 'unconfirmed', last_error_message = 'Publish lease expired without confirmation', \
                     remediation_hint = ?, updated_at = ? WHERE id = ? AND state = 'PUBLISHING'",
                    &[DbValue::from(hint), DbValue::from(now.clone()), DbValue::from(post_id.clone())],
                )
                .await;
            if !org_id.is_empty() {
                emit_org_notification(
                    services,
                    &org_id,
                    "warning",
                    "Post publish status unconfirmed",
                    hint,
                    Some(&format!("/posts/{post_id}")),
                )
                .await;
            }
            report.reclaimed_leases += 1;
        }
    }

    // 2. Claim/dispatch due QUEUE posts (bounded batch per tick).
    // M-3: When backed by an async queue (Cloudflare Queues), fan out via queue instead of blocking the cron tick.
    let due_posts = services
        .db
        .query(
            "SELECT id FROM posts \
             WHERE state = 'QUEUE' AND publish_at <= ? AND deleted_at IS NULL \
             ORDER BY publish_at ASC LIMIT 20",
            &[DbValue::from(now.clone())],
        )
        .await?;

    for row in due_posts {
        if let Ok(post_id) = row.req_str("id") {
            if services.queue.is_async() {
                let _ = services
                    .queue
                    .enqueue(QueueMessage::PublishPost { post_id }, None)
                    .await;
            } else {
                let _ = process_publish_post(services, &post_id).await;
            }
            report.claimed_posts += 1;
        }
    }

    // 2b. M-3: Evergreen queue recycling — if an active evergreen queue has no queued post,
    //     schedule the next eligible published post into its next configured slot.
    let active_evergreen = services
        .db
        .query(
            "SELECT id, organization_id, schedule_slots_json, timezone_name, shuffle \
             FROM evergreen_queues WHERE paused = 0 AND deleted_at IS NULL LIMIT 20",
            &[],
        )
        .await
        .unwrap_or_default();

    for eq in active_evergreen {
        let Ok(eq_id) = eq.req_str("id") else {
            continue;
        };
        let Ok(eq_org) = eq.req_str("organization_id") else {
            continue;
        };
        let slots_json = eq
            .get_str("schedule_slots_json")
            .unwrap_or_else(|| "[]".into());
        if slots_json.trim() == "[]" {
            continue;
        }
        let queued_cnt = services
            .db
            .query_one(
                "SELECT COUNT(*) AS cnt FROM posts \
                 WHERE evergreen_queue_id = ? AND organization_id = ? \
                   AND state IN ('QUEUE', 'PUBLISHING') AND deleted_at IS NULL",
                &[DbValue::from(eq_id.clone()), DbValue::from(eq_org.clone())],
            )
            .await
            .ok()
            .flatten()
            .and_then(|r| r.get_i64("cnt"))
            .unwrap_or(0);
        if queued_cnt > 0 {
            continue;
        }
        let order_clause = if eq.get_bool("shuffle") {
            "RANDOM()"
        } else {
            "COALESCE(published_at, created_at) ASC"
        };
        let pick_sql = format!(
            "SELECT * FROM posts WHERE evergreen_queue_id = ? AND organization_id = ? \
             AND state = 'PUBLISHED' AND deleted_at IS NULL ORDER BY {order_clause} LIMIT 1"
        );
        if let Ok(Some(src)) = services
            .db
            .query_one(
                &pick_sql,
                &[DbValue::from(eq_id.clone()), DbValue::from(eq_org.clone())],
            )
            .await
        {
            let Ok(iid) = src.req_str("integration_id") else {
                continue;
            };
            let tz = eq.get_str("timezone_name").unwrap_or_else(|| "UTC".into());
            let existing: Vec<String> = services
                .db
                .query(
                    "SELECT publish_at FROM posts WHERE integration_id = ? AND organization_id = ? AND state = 'QUEUE' AND deleted_at IS NULL",
                    &[DbValue::from(iid.clone()), DbValue::from(eq_org.clone())],
                )
                .await
                .unwrap_or_default()
                .into_iter()
                .filter_map(|r| r.get_str("publish_at"))
                .collect();
            if let Ok(next_at) = find_next_slot(&slots_json, &existing, &tz, now_unix) {
                let new_id = services.new_id();
                let new_group = services.new_id();
                let _ = services
                    .db
                    .execute(
                        "INSERT INTO posts \
                         (id, organization_id, integration_id, group_id, state, content, title, \
                          media_ids_json, settings_json, publish_at, timezone_name, evergreen_queue_id, \
                          creation_method, created_by, created_at, updated_at) \
                         VALUES (?, ?, ?, ?, 'QUEUE', ?, ?, ?, ?, ?, ?, ?, 'EVERGREEN', ?, ?, ?)",
                        &[
                            DbValue::from(new_id),
                            DbValue::from(eq_org),
                            DbValue::from(iid),
                            DbValue::from(new_group),
                            DbValue::from(src.get_str("content").unwrap_or_default()),
                            DbValue::from(src.get_str("title")),
                            DbValue::from(src.get_str("media_ids_json").unwrap_or_else(|| "[]".into())),
                            DbValue::from(src.get_str("settings_json").unwrap_or_else(|| "{}".into())),
                            DbValue::from(next_at),
                            DbValue::from(tz),
                            DbValue::from(eq_id),
                            DbValue::from(src.get_str("created_by")),
                            DbValue::from(now.clone()),
                            DbValue::from(now.clone()),
                        ],
                    )
                    .await;
            }
        }
    }

    // 3. Proactively refresh OAuth tokens expiring within 24 hours
    let refresh_horizon = unix_to_rfc3339(now_unix + 86_400);
    let expiring = services
        .db
        .query(
            "SELECT id FROM integrations \
             WHERE deleted_at IS NULL AND disabled = 0 AND refresh_needed = 0 \
               AND refresh_token_enc IS NOT NULL AND token_expires_at IS NOT NULL \
               AND token_expires_at <= ? \
             LIMIT 10",
            &[DbValue::from(refresh_horizon)],
        )
        .await?;

    for row in expiring {
        if let Ok(iid) = row.req_str("id") {
            if process_refresh_token(services, &iid).await.is_ok() {
                report.refreshed_tokens += 1;
            }
        }
    }

    // 4. Poll active RSS AutoPosts not checked in the last 15 minutes
    let rss_cutoff = unix_to_rfc3339(now_unix - 900);
    let due_feeds = services
        .db
        .query(
            "SELECT id FROM autoposts \
             WHERE active = 1 AND deleted_at IS NULL \
               AND (last_checked_at IS NULL OR last_checked_at <= ?) \
             LIMIT 10",
            &[DbValue::from(rss_cutoff)],
        )
        .await?;

    for row in due_feeds {
        if let Ok(ap_id) = row.req_str("id") {
            let _ = process_poll_autopost(services, &ap_id).await;
            report.polled_autoposts += 1;
        }
    }

    // 5a. M-3: Reclaim crashed `job_queue` rows whose running lease has expired
    let _ = services
        .db
        .execute(
            "UPDATE job_queue SET status = 'pending', locked_by = NULL, locked_until = NULL, updated_at = ? \
             WHERE status = 'running' AND locked_until IS NOT NULL AND locked_until < ?",
            &[DbValue::from(now.clone()), DbValue::from(now.clone())],
        )
        .await;

    // 5b. Process due transactional `job_queue` items (used on native server & Cloudflare Free fallback)
    let pending_jobs = services
        .db
        .query(
            "SELECT id, payload_json, attempts, max_attempts FROM job_queue \
             WHERE status = 'pending' AND run_at <= ? \
             ORDER BY run_at ASC LIMIT 25",
            &[DbValue::from(now.clone())],
        )
        .await?;

    let job_lock_until = unix_to_rfc3339(now_unix + 120);
    for job in pending_jobs {
        let Ok(job_id) = job.req_str("id") else {
            continue;
        };
        let claimed_job = services
            .db
            .query_one(
                "UPDATE job_queue SET status = 'running', locked_until = ?, attempts = attempts + 1, updated_at = ? \
                 WHERE id = ? AND status = 'pending' RETURNING *",
                &[
                    DbValue::from(job_lock_until.clone()),
                    DbValue::from(now.clone()),
                    DbValue::from(job_id.clone()),
                ],
            )
            .await?;

        let Some(j) = claimed_job else {
            continue;
        };

        let payload_str = j.get_str("payload_json").unwrap_or_else(|| "{}".into());
        let attempts = j.get_i64("attempts").unwrap_or(1);
        let max_attempts = j.get_i64("max_attempts").unwrap_or(5);

        let exec_res: Result<(), AppError> =
            match serde_json::from_str::<QueueMessage>(&payload_str) {
                Ok(msg) => dispatch_queue_message(services, msg).await,
                Err(e) => Err(AppError::Internal(format!("Invalid job payload JSON: {e}"))),
            };

        let done_ts = services.now_rfc3339();
        match exec_res {
            Ok(()) => {
                let _ = services
                    .db
                    .execute(
                        "UPDATE job_queue SET status = 'done', last_error = NULL, updated_at = ? WHERE id = ?",
                        &[DbValue::from(done_ts), DbValue::from(job_id)],
                    )
                    .await;
                report.processed_jobs += 1;
            }
            Err(e) => {
                let next_status = if attempts >= max_attempts {
                    "failed"
                } else {
                    "pending"
                };
                let retry_at = unix_to_rfc3339(services.now_unix() + 60 * attempts);
                let _ = services
                    .db
                    .execute(
                        "UPDATE job_queue SET status = ?, run_at = ?, last_error = ?, updated_at = ? WHERE id = ?",
                        &[
                            DbValue::from(next_status),
                            DbValue::from(retry_at),
                            DbValue::from(e.to_string()),
                            DbValue::from(done_ts),
                            DbValue::from(job_id),
                        ],
                    )
                    .await;
            }
        }
    }

    // 6. Clean up expired OAuth states
    let _ = services
        .db
        .execute(
            "DELETE FROM oauth_states WHERE expires_at < ?",
            &[DbValue::from(now)],
        )
        .await;

    Ok(report)
}

/// DB-backed `JobQueue` implementation (shared by `postiz-server` and Workers Free fallback).
pub struct DbJobQueue {
    pub db: Arc<dyn Database>,
    pub clock: Arc<dyn Clock>,
}

#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
impl JobQueue for DbJobQueue {
    async fn enqueue(&self, msg: QueueMessage, delay_secs: Option<u64>) -> Result<(), AppError> {
        let now_unix = self.clock.now_unix();
        let now = self.clock.now_rfc3339();
        let run_at = unix_to_rfc3339(now_unix + delay_secs.unwrap_or(0) as i64);
        let id = new_uuid_v7(now_unix * 1000);
        let job_type = match &msg {
            QueueMessage::PublishPost { .. } => "publish_post",
            QueueMessage::CheckPendingPost { .. } => "check_pending_post",
            QueueMessage::DeliverWebhook { .. } => "deliver_webhook",
            QueueMessage::RefreshToken { .. } => "refresh_token",
            QueueMessage::PollAutopost { .. } => "poll_autopost",
            QueueMessage::CollectAnalytics { .. } => "collect_analytics",
        };
        let payload_json =
            serde_json::to_string(&msg).map_err(|e| AppError::Internal(e.to_string()))?;

        // H-5: Populate `organization_id` so org-scoped admin overview only sees its own tenant's jobs
        let org_id: Option<String> = match &msg {
            QueueMessage::PublishPost { post_id } | QueueMessage::CheckPendingPost { post_id } => {
                self.db
                    .query_one(
                        "SELECT organization_id FROM posts WHERE id = ?",
                        &[DbValue::from(post_id.clone())],
                    )
                    .await
                    .ok()
                    .flatten()
                    .and_then(|r| r.get_str("organization_id"))
            }
            QueueMessage::DeliverWebhook { webhook_id, .. } => self
                .db
                .query_one(
                    "SELECT organization_id FROM webhooks WHERE id = ?",
                    &[DbValue::from(webhook_id.clone())],
                )
                .await
                .ok()
                .flatten()
                .and_then(|r| r.get_str("organization_id")),
            QueueMessage::RefreshToken { integration_id }
            | QueueMessage::CollectAnalytics { integration_id } => self
                .db
                .query_one(
                    "SELECT organization_id FROM integrations WHERE id = ?",
                    &[DbValue::from(integration_id.clone())],
                )
                .await
                .ok()
                .flatten()
                .and_then(|r| r.get_str("organization_id")),
            QueueMessage::PollAutopost { autopost_id } => self
                .db
                .query_one(
                    "SELECT organization_id FROM autoposts WHERE id = ?",
                    &[DbValue::from(autopost_id.clone())],
                )
                .await
                .ok()
                .flatten()
                .and_then(|r| r.get_str("organization_id")),
        };

        self.db
            .execute(
                "INSERT INTO job_queue (id, organization_id, job_type, payload_json, run_at, status, created_at, updated_at) \
                 VALUES (?, ?, ?, ?, ?, 'pending', ?, ?)",
                &[
                    DbValue::from(id),
                    DbValue::from(org_id),
                    DbValue::from(job_type),
                    DbValue::from(payload_json),
                    DbValue::from(run_at),
                    DbValue::from(now.clone()),
                    DbValue::from(now),
                ],
            )
            .await?;
        Ok(())
    }
}
