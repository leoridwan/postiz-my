//! Posts, Calendar, Scheduling, Validation, Approvals, Bulk CSV Import/Export,
//! Comments, and External Client Review Links (`/api/v1/posts*`, `/api/v1/review-links*`,
//! `/api/v1/public/review/:token*`).

use crate::api::{enforce_rate_limit, record_audit, AuthContext};
use crate::crypto::{generate_opaque_token, generate_short_code, sha256_hex};
use crate::domain::{
    append_utm_params, export_posts_csv, find_next_slot, format_rfc3339_utc, parse_bulk_csv,
    parse_rfc3339_utc, unix_to_rfc3339, validate_recurrence_rule, validate_timezone, MediaDto,
    PostCsvExportRow, PostDto, UtmParams,
};
use crate::jobs::{fanout_webhooks, process_publish_post, AppServices};
use crate::ports::{ApiRequest, ApiResponse, AppError, DbValue};
use crate::providers::{MediaItem, PostInput};
use crate::security::can_access_customer;
use serde::Deserialize;
use serde_json::{json, Value};

pub async fn handle(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
    method: &str,
    path: &str,
) -> Result<ApiResponse, AppError> {
    // External Client Review Links
    if path == "/api/v1/review-links" {
        return match method {
            "GET" => list_review_links(services, ctx).await,
            "POST" => create_review_link(services, ctx, req).await,
            _ => Err(AppError::NotFound("Review links route not found".into())),
        };
    }
    if let Some(id) = path.strip_prefix("/api/v1/review-links/") {
        if !id.contains('/') && method == "DELETE" {
            return delete_review_link(services, ctx, id).await;
        }
    }

    // Static /api/v1/posts/* sub-routes
    match (method, path) {
        ("GET", "/api/v1/posts") => return list_posts(services, ctx, req).await,
        ("POST", "/api/v1/posts") => return create_posts(services, ctx, req).await,
        ("GET", "/api/v1/posts/calendar") => return calendar_posts(services, ctx, req).await,
        ("GET", "/api/v1/posts/find-slot") => return find_slot(services, ctx, req).await,
        ("POST", "/api/v1/posts/validate") => return validate_posts(services, ctx, req).await,
        ("POST", "/api/v1/posts/bulk-csv/preview") => return bulk_csv_preview(ctx, req).await,
        ("POST", "/api/v1/posts/bulk-csv/import") => {
            return bulk_csv_import(services, ctx, req).await
        }
        ("GET", "/api/v1/posts/export") => return export_posts(services, ctx, req).await,
        _ => {}
    }

    // PUT /api/v1/posts/comments/:comment_id/resolve
    if let Some(rest) = path.strip_prefix("/api/v1/posts/comments/") {
        if let Some(comment_id) = rest.strip_suffix("/resolve") {
            if method == "PUT" && !comment_id.contains('/') {
                return resolve_comment(services, ctx, comment_id, req).await;
            }
        }
    }

    // Dynamic /api/v1/posts/:id/*
    if let Some(rest) = path.strip_prefix("/api/v1/posts/") {
        if let Some((id, sub)) = rest.split_once('/') {
            return match (method, sub) {
                ("PUT", "reschedule") => reschedule_post(services, ctx, id, req).await,
                ("POST", "publish-now") => publish_now(services, ctx, id).await,
                ("POST", "retry") => retry_post(services, ctx, id).await,
                ("POST", "duplicate") => duplicate_post(services, ctx, id).await,
                ("POST", "approve") => approve_post(services, ctx, id, req).await,
                ("POST", "request-changes") => request_changes(services, ctx, id, req).await,
                ("GET", "attempts") => list_attempts(services, ctx, id).await,
                ("GET", "comments") => list_comments(services, ctx, id).await,
                ("POST", "comments") => create_comment(services, ctx, id, req).await,
                _ => Err(AppError::NotFound("Post action route not found".into())),
            };
        } else if !rest.is_empty() {
            return match method {
                "GET" => get_post(services, ctx, rest).await,
                "PUT" => update_post(services, ctx, rest, req).await,
                "DELETE" => delete_post(services, ctx, rest, req).await,
                _ => Err(AppError::NotFound("Post route not found".into())),
            };
        }
    }

    Err(AppError::NotFound("Posts route not found".into()))
}

pub async fn list_posts(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    let limit: i64 = req
        .query
        .get("limit")
        .and_then(|s| s.parse().ok())
        .unwrap_or(100)
        .clamp(1, 500);
    let offset: i64 = req
        .query
        .get("offset")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0)
        .max(0);

    let mut sql = String::from(
        "SELECT p.*, i.provider_id, COALESCE(i.custom_name, i.name) AS channel_name, \
                i.picture_url AS channel_picture, i.customer_id AS channel_customer_id \
         FROM posts p \
         JOIN integrations i ON i.id = p.integration_id \
         WHERE p.organization_id = ? AND p.deleted_at IS NULL AND p.parent_post_id IS NULL",
    );
    let mut params: Vec<DbValue> = vec![DbValue::from(ctx.org_id.clone())];

    if let Some(start) = req.query.get("start").filter(|s| !s.is_empty()) {
        sql.push_str(" AND p.publish_at >= ?");
        params.push(DbValue::from(start.clone()));
    }
    if let Some(end) = req.query.get("end").filter(|s| !s.is_empty()) {
        sql.push_str(" AND p.publish_at <= ?");
        params.push(DbValue::from(end.clone()));
    }
    if let Some(state) = req.query.get("state").filter(|s| !s.is_empty()) {
        sql.push_str(" AND p.state = ?");
        params.push(DbValue::from(state.to_ascii_uppercase()));
    }
    if let Some(iid) = req.query.get("integration_id").filter(|s| !s.is_empty()) {
        sql.push_str(" AND p.integration_id = ?");
        params.push(DbValue::from(iid.clone()));
    }
    if let Some(cid) = req.query.get("customer_id").filter(|s| !s.is_empty()) {
        sql.push_str(" AND i.customer_id = ?");
        params.push(DbValue::from(cid.clone()));
    }
    if let Some(tid) = req.query.get("tag_id").filter(|s| !s.is_empty()) {
        sql.push_str(
            " AND EXISTS (SELECT 1 FROM post_tags pt WHERE pt.post_id = p.id AND pt.tag_id = ?)",
        );
        params.push(DbValue::from(tid.clone()));
    }
    if let Some(search) = req.query.get("search").filter(|s| !s.trim().is_empty()) {
        let like = format!("%{}%", search.trim());
        sql.push_str(" AND (p.content LIKE ? OR p.title LIKE ?)");
        params.push(DbValue::from(like.clone()));
        params.push(DbValue::from(like));
    }

    sql.push_str(" ORDER BY p.publish_at DESC LIMIT ? OFFSET ?");
    params.push(DbValue::from(limit));
    params.push(DbValue::from(offset));

    let rows = services.db.query(&sql, &params).await?;
    let posts: Vec<PostDto> = rows
        .iter()
        .filter(|r| {
            can_access_customer(
                ctx.customer_ids.as_deref(),
                r.get_str("channel_customer_id").as_deref(),
            )
        })
        .filter_map(|r| PostDto::from_row(r).ok())
        .collect();

    Ok(ApiResponse::ok(&json!({ "posts": posts })))
}

async fn calendar_posts(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    let mut sql = String::from(
        "SELECT p.id, p.group_id, p.integration_id, p.state, p.publish_at, p.timezone_name, \
                p.published_at, p.title, SUBSTR(p.content, 1, 200) AS content, p.media_ids_json, \
                p.release_url, p.recurrence_rule, p.last_error_code, \
                i.provider_id, COALESCE(i.custom_name, i.name) AS channel_name, \
                i.picture_url AS channel_picture, i.customer_id AS channel_customer_id \
         FROM posts p \
         JOIN integrations i ON i.id = p.integration_id \
         WHERE p.organization_id = ? AND p.deleted_at IS NULL AND p.parent_post_id IS NULL",
    );
    let mut params: Vec<DbValue> = vec![DbValue::from(ctx.org_id.clone())];

    if let Some(start) = req.query.get("start").filter(|s| !s.is_empty()) {
        sql.push_str(" AND p.publish_at >= ?");
        params.push(DbValue::from(start.clone()));
    }
    if let Some(end) = req.query.get("end").filter(|s| !s.is_empty()) {
        sql.push_str(" AND p.publish_at <= ?");
        params.push(DbValue::from(end.clone()));
    }
    if let Some(iid) = req.query.get("integration_id").filter(|s| !s.is_empty()) {
        sql.push_str(" AND p.integration_id = ?");
        params.push(DbValue::from(iid.clone()));
    }
    if let Some(cid) = req.query.get("customer_id").filter(|s| !s.is_empty()) {
        sql.push_str(" AND i.customer_id = ?");
        params.push(DbValue::from(cid.clone()));
    }
    if let Some(tid) = req.query.get("tag_id").filter(|s| !s.is_empty()) {
        sql.push_str(
            " AND EXISTS (SELECT 1 FROM post_tags pt WHERE pt.post_id = p.id AND pt.tag_id = ?)",
        );
        params.push(DbValue::from(tid.clone()));
    }

    sql.push_str(" ORDER BY p.publish_at ASC LIMIT 500");

    let rows = services.db.query(&sql, &params).await?;
    let posts: Vec<Value> = rows
        .into_iter()
        .filter(|r| {
            can_access_customer(
                ctx.customer_ids.as_deref(),
                r.get_str("channel_customer_id").as_deref(),
            )
        })
        .map(|r| {
            let media_ids: Vec<String> = r
                .get_str("media_ids_json")
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default();
            let ch_name = r.get_str("channel_name");
            let ch_pic = r.get_str("channel_picture");
            json!({
                "id": r.get_str("id"),
                "group_id": r.get_str("group_id"),
                "integration_id": r.get_str("integration_id"),
                "provider_id": r.get_str("provider_id"),
                "channel_name": ch_name,
                "channel_picture": ch_pic,
                "integration_name": ch_name,
                "integration_picture": ch_pic,
                "state": r.get_str("state"),
                "publish_at": r.get_str("publish_at"),
                "timezone_name": r.get_str("timezone_name"),
                "published_at": r.get_str("published_at"),
                "title": r.get_str("title"),
                "content": r.get_str("content"),
                "media_count": media_ids.len(),
                "release_url": r.get_str("release_url"),
                "recurrence_rule": r.get_str("recurrence_rule"),
                "last_error_code": r.get_str("last_error_code"),
            })
        })
        .collect();

    Ok(ApiResponse::ok(&json!({ "posts": posts })))
}

pub async fn find_slot(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    let integration_id = req
        .query
        .get("integration_id")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::BadRequest("integration_id query parameter is required".into()))?;

    let integ = services
        .db
        .query_one(
            "SELECT posting_times_json, customer_id FROM integrations \
             WHERE id = ? AND organization_id = ? AND deleted_at IS NULL",
            &[
                DbValue::from(integration_id.clone()),
                DbValue::from(ctx.org_id.clone()),
            ],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("Integration not found".into()))?;
    ctx.require_customer_access(integ.get_str("customer_id").as_deref())?;

    let user_tz = services
        .db
        .query_one(
            "SELECT timezone_name FROM users WHERE id = ?",
            &[DbValue::from(ctx.user_id.clone())],
        )
        .await?
        .and_then(|r| r.get_str("timezone_name"))
        .unwrap_or_else(|| "UTC".into());

    let existing_rows = services
        .db
        .query(
            "SELECT publish_at FROM posts \
             WHERE organization_id = ? AND integration_id = ? AND state IN ('QUEUE', 'PENDING_APPROVAL') AND deleted_at IS NULL",
            &[DbValue::from(ctx.org_id.clone()), DbValue::from(integration_id.clone())],
        )
        .await?;
    let existing: Vec<String> = existing_rows
        .into_iter()
        .filter_map(|r| r.get_str("publish_at"))
        .collect();

    let pt = integ
        .get_str("posting_times_json")
        .unwrap_or_else(|| r#"[{"time":480},{"time":720},{"time":1080}]"#.into());
    let next_slot_at = find_next_slot(&pt, &existing, &user_tz, services.now_unix())?;

    Ok(ApiResponse::ok(&json!({ "next_slot_at": next_slot_at })))
}

/// Hydrate `post.media` with `MediaDto` objects in order of `post.media_ids` (M-9).
async fn hydrate_post_media(services: &AppServices, org_id: &str, post: &mut PostDto) {
    if post.media_ids.is_empty() {
        return;
    }
    let mut media_list = Vec::with_capacity(post.media_ids.len());
    for mid in &post.media_ids {
        if let Ok(Some(m)) = services
            .db
            .query_one(
                "SELECT * FROM media WHERE id = ? AND organization_id = ? AND deleted_at IS NULL",
                &[DbValue::from(mid.clone()), DbValue::from(org_id)],
            )
            .await
        {
            if let Ok(dto) = MediaDto::from_row(&m, |k| services.storage.public_url(k)) {
                media_list.push(dto);
            }
        }
    }
    post.media = media_list;
}

/// Load a post row joined with its integration's customer_id and enforce org + customer ACL (H-7).
async fn require_post_access(
    services: &AppServices,
    ctx: &AuthContext,
    post_id: &str,
) -> Result<crate::ports::DbRow, AppError> {
    let row = services
        .db
        .query_one(
            "SELECT p.*, i.provider_id, COALESCE(i.custom_name, i.name) AS channel_name, \
                    i.picture_url AS channel_picture, i.customer_id AS channel_customer_id \
             FROM posts p JOIN integrations i ON i.id = p.integration_id \
             WHERE p.id = ? AND p.organization_id = ? AND p.deleted_at IS NULL",
            &[DbValue::from(post_id), DbValue::from(ctx.org_id.clone())],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("Post not found".into()))?;
    ctx.require_customer_access(row.get_str("channel_customer_id").as_deref())?;
    Ok(row)
}

async fn get_post(
    services: &AppServices,
    ctx: &AuthContext,
    id: &str,
) -> Result<ApiResponse, AppError> {
    let row = require_post_access(services, ctx, id).await?;

    let children_rows = services
        .db
        .query(
            "SELECT * FROM posts WHERE parent_post_id = ? AND organization_id = ? AND deleted_at IS NULL ORDER BY thread_order ASC",
            &[DbValue::from(id), DbValue::from(ctx.org_id.clone())],
        )
        .await?;
    let mut children: Vec<PostDto> = children_rows
        .iter()
        .filter_map(|r| PostDto::from_row(r).ok())
        .collect();
    for ch in &mut children {
        hydrate_post_media(services, &ctx.org_id, ch).await;
    }

    let tag_rows = services
        .db
        .query(
            "SELECT t.id, t.name, t.color FROM tags t \
             JOIN post_tags pt ON pt.tag_id = t.id \
             WHERE pt.post_id = ? AND t.organization_id = ? AND t.deleted_at IS NULL",
            &[DbValue::from(id), DbValue::from(ctx.org_id.clone())],
        )
        .await?;
    let tags: Vec<Value> = tag_rows
        .into_iter()
        .map(|r| json!({ "id": r.get_str("id"), "name": r.get_str("name"), "color": r.get_str("color") }))
        .collect();

    let attempts = fetch_attempts(services, &ctx.org_id, id).await?;
    let comments = fetch_comments(services, &ctx.org_id, id).await?;
    let mut post_dto = PostDto::from_row(&row)?;
    hydrate_post_media(services, &ctx.org_id, &mut post_dto).await;

    Ok(ApiResponse::ok(&json!({
        "post": post_dto,
        "children": children,
        "tags": tags,
        "attempts": attempts,
        "comments": comments,
    })))
}

#[derive(Deserialize)]
struct CreatePostCommentItem {
    content: String,
    #[serde(default)]
    delay_minutes: i64,
    #[serde(default)]
    media_ids: Vec<String>,
}

#[derive(Deserialize)]
struct CreatePostItem {
    integration_id: String,
    content: String,
    title: Option<String>,
    #[serde(default)]
    media_ids: Vec<String>,
    #[serde(default)]
    settings: Value,
    #[serde(default)]
    comments: Vec<CreatePostCommentItem>,
}

#[derive(Deserialize)]
struct CreatePostsReq {
    #[serde(default = "default_mode")]
    mode: String,
    publish_at: Option<String>,
    #[serde(default = "default_tz")]
    timezone_name: String,
    #[serde(default)]
    short_link: bool,
    recurrence_rule: Option<String>,
    recurrence_end_at: Option<String>,
    recurrence_max_count: Option<i64>,
    evergreen_queue_id: Option<String>,
    #[serde(default)]
    tag_ids: Vec<String>,
    posts: Vec<CreatePostItem>,
}

fn default_mode() -> String {
    "schedule".into()
}
fn default_tz() -> String {
    "UTC".into()
}

async fn shorten_urls_in_text(
    services: &AppServices,
    org_id: &str,
    post_id: &str,
    text: &str,
) -> String {
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    let bytes = text.as_bytes();
    let app_origin = services.config.app_url.trim_end_matches('/');

    while i < bytes.len() {
        let slice = &text[i..];
        if slice.starts_with("https://") || slice.starts_with("http://") {
            let mut end = i;
            while end < bytes.len() {
                let c = text[end..].chars().next().unwrap();
                if c.is_whitespace() || matches!(c, ')' | ']' | '>' | '"' | '\'') {
                    break;
                }
                end += c.len_utf8();
            }
            let raw_url = &text[i..end];
            if !raw_url.starts_with(&format!("{app_origin}/s/")) {
                if let Ok(code) = generate_short_code(7) {
                    let link_id = services.new_id();
                    let now = services.now_rfc3339();
                    if services
                        .db
                        .execute(
                            "INSERT INTO short_links (id, organization_id, code, target_url, post_id, created_at) \
                             VALUES (?, ?, ?, ?, ?, ?)",
                            &[
                                DbValue::from(link_id),
                                DbValue::from(org_id),
                                DbValue::from(code.clone()),
                                DbValue::from(raw_url),
                                DbValue::from(post_id),
                                DbValue::from(now),
                            ],
                        )
                        .await
                        .is_ok()
                    {
                        out.push_str(&format!("{app_origin}/s/{code}"));
                        i = end;
                        continue;
                    }
                }
            }
            out.push_str(raw_url);
            i = end;
        } else {
            let c = slice.chars().next().unwrap();
            out.push(c);
            i += c.len_utf8();
        }
    }
    out
}

pub async fn create_posts(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_edit_posts() {
        return Err(AppError::Forbidden(
            "Insufficient permissions to create posts".into(),
        ));
    }
    let body: CreatePostsReq = req.json()?;
    if body.posts.is_empty() {
        return Err(AppError::BadRequest(
            "At least one target channel post is required".into(),
        ));
    }
    validate_timezone(&body.timezone_name)?;
    if let Some(ref rule) = body.recurrence_rule {
        validate_recurrence_rule(rule)?;
    }
    // H-6: Verify evergreen_queue_id belongs to ctx.org_id if provided
    if let Some(ref eq_id) = body.evergreen_queue_id {
        if !eq_id.trim().is_empty() {
            let exists = services
                .db
                .query_one(
                    "SELECT id FROM evergreen_queues WHERE id = ? AND organization_id = ? AND deleted_at IS NULL",
                    &[DbValue::from(eq_id.clone()), DbValue::from(ctx.org_id.clone())],
                )
                .await?;
            if exists.is_none() {
                return Err(AppError::NotFound(
                    "Evergreen queue not found in workspace".into(),
                ));
            }
        }
    }

    let mode = body.mode.to_ascii_lowercase();
    let target_state = match mode.as_str() {
        "draft" => "DRAFT",
        "approval" => "PENDING_APPROVAL",
        "schedule" | "now" => {
            if !ctx.role.can_schedule_direct() {
                return Err(AppError::Forbidden(
                    "Your role (CONTRIBUTOR) cannot schedule or publish directly; submit with mode='approval' or 'draft'".into(),
                ));
            }
            "QUEUE"
        }
        other => {
            return Err(AppError::BadRequest(format!(
                "Invalid mode '{other}'; expected draft, schedule, now, or approval"
            )))
        }
    };

    let publish_at = if mode == "now" {
        services.now_rfc3339()
    } else if let Some(ref pa) = body.publish_at {
        format_rfc3339_utc(parse_rfc3339_utc(pa)?)
    } else {
        unix_to_rfc3339(services.now_unix() + 300)
    };

    // Load org default UTM if configured
    let default_utm: Option<UtmParams> = services
        .db
        .query_one(
            "SELECT default_utm_json FROM organizations WHERE id = ?",
            &[DbValue::from(ctx.org_id.clone())],
        )
        .await?
        .and_then(|r| r.get_str("default_utm_json"))
        .and_then(|s| serde_json::from_str(&s).ok());

    let now = services.now_rfc3339();
    let group_id = services.new_id();
    let creation_method = if ctx.is_api_key { "API" } else { "WEB" };
    let created_by = if ctx.is_api_key {
        None
    } else {
        Some(ctx.user_id.clone())
    };

    let mut created_ids = Vec::new();

    for item in body.posts {
        let integ = services
            .db
            .query_one(
                "SELECT id, provider_id, customer_id FROM integrations \
                 WHERE id = ? AND organization_id = ? AND deleted_at IS NULL",
                &[
                    DbValue::from(item.integration_id.clone()),
                    DbValue::from(ctx.org_id.clone()),
                ],
            )
            .await?
            .ok_or_else(|| {
                AppError::NotFound(format!("Channel '{}' not found", item.integration_id))
            })?;
        ctx.require_customer_access(integ.get_str("customer_id").as_deref())?;

        let post_id = services.new_id();
        let mut final_content = item.content.clone();
        if let Some(ref utm) = default_utm {
            final_content = append_utm_params(&final_content, utm);
        }

        // S-10: Verify all referenced media_ids belong to ctx.org_id
        for mid in &item.media_ids {
            let exists = services
                .db
                .query_one(
                    "SELECT id FROM media WHERE id = ? AND organization_id = ? AND deleted_at IS NULL",
                    &[DbValue::from(mid.clone()), DbValue::from(ctx.org_id.clone())],
                )
                .await?;
            if exists.is_none() {
                return Err(AppError::NotFound(format!(
                    "Media asset '{mid}' not found in workspace"
                )));
            }
        }
        let media_json = serde_json::to_string(&item.media_ids).unwrap_or_else(|_| "[]".into());
        let settings_json = if item.settings.is_null() {
            "{}".to_string()
        } else {
            item.settings.to_string()
        };

        // H-8: Insert `posts` row FIRST so FK `short_links.post_id -> posts.id` succeeds!
        services
            .db
            .execute(
                "INSERT INTO posts \
                 (id, organization_id, integration_id, group_id, state, content, title, \
                  media_ids_json, settings_json, publish_at, timezone_name, \
                  recurrence_rule, recurrence_end_at, recurrence_max_count, evergreen_queue_id, \
                  creation_method, created_by, created_at, updated_at) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                &[
                    DbValue::from(post_id.clone()),
                    DbValue::from(ctx.org_id.clone()),
                    DbValue::from(item.integration_id.clone()),
                    DbValue::from(group_id.clone()),
                    DbValue::from(target_state),
                    DbValue::from(final_content.clone()),
                    DbValue::from(item.title),
                    DbValue::from(media_json),
                    DbValue::from(settings_json),
                    DbValue::from(publish_at.clone()),
                    DbValue::from(body.timezone_name.clone()),
                    DbValue::from(body.recurrence_rule.clone()),
                    DbValue::from(body.recurrence_end_at.clone()),
                    DbValue::from(body.recurrence_max_count),
                    DbValue::from(body.evergreen_queue_id.clone()),
                    DbValue::from(creation_method),
                    DbValue::from(created_by.clone()),
                    DbValue::from(now.clone()),
                    DbValue::from(now.clone()),
                ],
            )
            .await?;

        if body.short_link {
            let shortened =
                shorten_urls_in_text(services, &ctx.org_id, &post_id, &final_content).await;
            if shortened != final_content {
                services
                    .db
                    .execute(
                        "UPDATE posts SET content = ? WHERE id = ? AND organization_id = ?",
                        &[
                            DbValue::from(shortened),
                            DbValue::from(post_id.clone()),
                            DbValue::from(ctx.org_id.clone()),
                        ],
                    )
                    .await?;
            }
        }

        // H-6: Attach only tags belonging to ctx.org_id
        for tag_id in &body.tag_ids {
            let _ = services
                .db
                .execute(
                    "INSERT OR IGNORE INTO post_tags (post_id, tag_id) \
                     SELECT ?, id FROM tags WHERE id = ? AND organization_id = ? AND deleted_at IS NULL",
                    &[
                        DbValue::from(post_id.clone()),
                        DbValue::from(tag_id.clone()),
                        DbValue::from(ctx.org_id.clone()),
                    ],
                )
                .await;
        }

        // Insert child thread replies / delayed first comments
        for (idx, c) in item.comments.into_iter().enumerate() {
            let child_id = services.new_id();
            let c_media_json = serde_json::to_string(&c.media_ids).unwrap_or_else(|_| "[]".into());
            let _ = services
                .db
                .execute(
                    "INSERT INTO posts \
                     (id, organization_id, integration_id, group_id, parent_post_id, thread_order, delay_minutes, \
                      state, content, media_ids_json, publish_at, timezone_name, creation_method, created_by, created_at, updated_at) \
                     VALUES (?, ?, ?, ?, ?, ?, ?, 'DRAFT', ?, ?, ?, ?, ?, ?, ?, ?)",
                    &[
                        DbValue::from(child_id),
                        DbValue::from(ctx.org_id.clone()),
                        DbValue::from(item.integration_id.clone()),
                        DbValue::from(group_id.clone()),
                        DbValue::from(post_id.clone()),
                        DbValue::from((idx + 1) as i64),
                        DbValue::from(c.delay_minutes.max(0)),
                        DbValue::from(c.content),
                        DbValue::from(c_media_json),
                        DbValue::from(publish_at.clone()),
                        DbValue::from(body.timezone_name.clone()),
                        DbValue::from(creation_method),
                        DbValue::from(created_by.clone()),
                        DbValue::from(now.clone()),
                        DbValue::from(now.clone()),
                    ],
                )
                .await;
        }

        created_ids.push(post_id);
    }

    // If mode == "now", immediately run the two-phase publisher!
    if mode == "now" {
        for pid in &created_ids {
            let _ = process_publish_post(services, pid).await;
        }
    }

    let mut posts_out = Vec::new();
    for pid in &created_ids {
        if let Some(r) = services
            .db
            .query_one(
                "SELECT p.*, i.provider_id, COALESCE(i.custom_name, i.name) AS channel_name, i.picture_url AS channel_picture \
                 FROM posts p JOIN integrations i ON i.id = p.integration_id WHERE p.id = ?",
                &[DbValue::from(pid.clone())],
            )
            .await?
        {
            posts_out.push(PostDto::from_row(&r)?);
        }
    }

    Ok(ApiResponse::created(&json!({
        "group_id": group_id,
        "posts": posts_out,
    })))
}

async fn validate_posts(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    let body: CreatePostsReq = req.json()?;
    let mut errors = Vec::new();

    for item in body.posts {
        let Some(integ) = services
            .db
            .query_one(
                "SELECT provider_id, internal_id FROM integrations WHERE id = ? AND organization_id = ? AND deleted_at IS NULL",
                &[DbValue::from(item.integration_id.clone()), DbValue::from(ctx.org_id.clone())],
            )
            .await?
        else {
            errors.push(json!({
                "integration_id": item.integration_id,
                "issues": [{ "field": "integration_id", "message": "Channel not found" }]
            }));
            continue;
        };

        let provider_id = integ.req_str("provider_id")?;
        let account_id = integ.req_str("internal_id")?;
        let Some(provider) = services.providers.get(&provider_id) else {
            continue;
        };

        let mut media = Vec::new();
        for mid in &item.media_ids {
            if let Some(m) = services
                .db
                .query_one(
                    "SELECT storage_key, mime_type, file_size, width, height, alt_text FROM media WHERE id = ? AND organization_id = ?",
                    &[DbValue::from(mid.clone()), DbValue::from(ctx.org_id.clone())],
                )
                .await?
            {
                let key = m.req_str("storage_key")?;
                media.push(MediaItem {
                    url: services.storage.public_url(&key),
                    storage_key: Some(key),
                    mime_type: m.req_str("mime_type")?,
                    size_bytes: m.get_i64("file_size").map(|v| v.max(0) as u64),
                    width: m.get_i64("width").map(|v| v.max(0) as u32),
                    height: m.get_i64("height").map(|v| v.max(0) as u32),
                    alt_text: m.get_str("alt_text"),
                    thumbnail_url: None,
                    thumbnail_timestamp_ms: None,
                });
            }
        }

        let post_input = PostInput {
            post_db_id: String::new(),
            account_id: account_id.clone(),
            message: item.content,
            title: item.title,
            media,
            settings: item.settings,
            idempotency_key: None,
        };
        let comment_inputs: Vec<PostInput> = item
            .comments
            .into_iter()
            .map(|c| PostInput {
                post_db_id: String::new(),
                account_id: account_id.clone(),
                message: c.content,
                title: None,
                media: Vec::new(),
                settings: json!({}),
                idempotency_key: None,
            })
            .collect();

        if let Err(issues) = provider.validate_post(&post_input, &comment_inputs) {
            if !issues.is_empty() {
                errors.push(json!({
                    "integration_id": item.integration_id,
                    "provider_id": provider_id,
                    "issues": issues,
                }));
            }
        }
    }

    Ok(ApiResponse::ok(&json!({
        "valid": errors.is_empty(),
        "errors": errors,
    })))
}

#[derive(Deserialize)]
struct UpdatePostReq {
    content: Option<String>,
    title: Option<String>,
    media_ids: Option<Vec<String>>,
    settings: Option<Value>,
    publish_at: Option<String>,
    timezone_name: Option<String>,
    state: Option<String>,
    tag_ids: Option<Vec<String>>,
    recurrence_rule: Option<Option<String>>,
}

async fn update_post(
    services: &AppServices,
    ctx: &AuthContext,
    id: &str,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_edit_posts() {
        return Err(AppError::Forbidden("Insufficient permissions".into()));
    }
    let existing = require_post_access(services, ctx, id).await?;

    // M-4: Reject edits/state transitions on PUBLISHED or PUBLISHING posts
    let current_state = existing.req_str("state")?;
    if matches!(current_state.as_str(), "PUBLISHED" | "PUBLISHING") {
        return Err(AppError::Conflict(format!(
            "Cannot modify a post in '{current_state}' state"
        )));
    }

    let body: UpdatePostReq = req.json()?;
    if let Some(ref tz) = body.timezone_name {
        validate_timezone(tz)?;
    }
    if let Some(Some(ref rule)) = body.recurrence_rule {
        validate_recurrence_rule(rule)?;
    }
    let publish_at = match &body.publish_at {
        Some(pa) => Some(format_rfc3339_utc(parse_rfc3339_utc(pa)?)),
        None => None,
    };
    if let Some(ref st) = body.state {
        let up = st.to_ascii_uppercase();
        if !matches!(up.as_str(), "DRAFT" | "PENDING_APPROVAL" | "QUEUE") {
            return Err(AppError::BadRequest(
                "Manual state updates may only set DRAFT, PENDING_APPROVAL, or QUEUE".into(),
            ));
        }
        if up == "QUEUE" && !ctx.role.can_schedule_direct() {
            return Err(AppError::Forbidden(
                "Insufficient role to move post directly into QUEUE".into(),
            ));
        }
    }

    // S-10: Verify all referenced media_ids in update_post belong to ctx.org_id
    if let Some(ref mids) = body.media_ids {
        for mid in mids {
            let exists = services
                .db
                .query_one(
                    "SELECT id FROM media WHERE id = ? AND organization_id = ? AND deleted_at IS NULL",
                    &[DbValue::from(mid.clone()), DbValue::from(ctx.org_id.clone())],
                )
                .await?;
            if exists.is_none() {
                return Err(AppError::NotFound(format!(
                    "Media asset '{mid}' not found in workspace"
                )));
            }
        }
    }

    let recurrence_rule = match body.recurrence_rule {
        Some(opt) => opt,
        None => existing.get_str("recurrence_rule"),
    };
    let now = services.now_rfc3339();

    services
        .db
        .execute(
            "UPDATE posts SET \
             content = COALESCE(?, content), \
             title = COALESCE(?, title), \
             media_ids_json = COALESCE(?, media_ids_json), \
             settings_json = COALESCE(?, settings_json), \
             publish_at = COALESCE(?, publish_at), \
             timezone_name = COALESCE(?, timezone_name), \
             state = COALESCE(?, state), \
             recurrence_rule = ?, \
             updated_at = ? \
             WHERE id = ? AND organization_id = ?",
            &[
                DbValue::from(body.content),
                DbValue::from(body.title),
                DbValue::from(
                    body.media_ids
                        .map(|m| serde_json::to_string(&m).unwrap_or_else(|_| "[]".into())),
                ),
                DbValue::from(body.settings.map(|v| v.to_string())),
                DbValue::from(publish_at),
                DbValue::from(body.timezone_name),
                DbValue::from(body.state.map(|s| s.to_ascii_uppercase())),
                DbValue::from(recurrence_rule),
                DbValue::from(now),
                DbValue::from(id),
                DbValue::from(ctx.org_id.clone()),
            ],
        )
        .await?;

    if let Some(tag_ids) = body.tag_ids {
        let _ = services
            .db
            .execute(
                "DELETE FROM post_tags WHERE post_id = ?",
                &[DbValue::from(id)],
            )
            .await;
        for tid in tag_ids {
            let _ = services
                .db
                .execute(
                    "INSERT OR IGNORE INTO post_tags (post_id, tag_id) \
                     SELECT ?, id FROM tags WHERE id = ? AND organization_id = ? AND deleted_at IS NULL",
                    &[
                        DbValue::from(id),
                        DbValue::from(tid),
                        DbValue::from(ctx.org_id.clone()),
                    ],
                )
                .await;
        }
    }

    let row = services
        .db
        .query_one(
            "SELECT p.*, i.provider_id, COALESCE(i.custom_name, i.name) AS channel_name, i.picture_url AS channel_picture \
             FROM posts p JOIN integrations i ON i.id = p.integration_id WHERE p.id = ?",
            &[DbValue::from(id)],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("Post not found".into()))?;

    Ok(ApiResponse::ok(
        &json!({ "post": PostDto::from_row(&row)? }),
    ))
}

#[derive(Deserialize)]
struct RescheduleReq {
    publish_at: String,
    timezone_name: Option<String>,
    #[serde(default)]
    apply_to_group: bool,
}

async fn reschedule_post(
    services: &AppServices,
    ctx: &AuthContext,
    id: &str,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_edit_posts() {
        return Err(AppError::Forbidden("Insufficient permissions".into()));
    }
    let body: RescheduleReq = req.json()?;
    if let Some(ref tz) = body.timezone_name {
        validate_timezone(tz)?;
    }
    let publish_at = format_rfc3339_utc(parse_rfc3339_utc(&body.publish_at)?);
    let now = services.now_rfc3339();

    let existing = require_post_access(services, ctx, id).await?;

    if body.apply_to_group {
        let group_id = existing.req_str("group_id")?;
        // Verify customer ACL for all posts in the group if caller is customer-scoped
        if ctx.customer_ids.is_some() {
            let group_rows = services
                .db
                .query(
                    "SELECT i.customer_id AS channel_customer_id FROM posts p \
                     JOIN integrations i ON i.id = p.integration_id \
                     WHERE p.group_id = ? AND p.organization_id = ? AND p.deleted_at IS NULL",
                    &[
                        DbValue::from(group_id.clone()),
                        DbValue::from(ctx.org_id.clone()),
                    ],
                )
                .await?;
            for gr in &group_rows {
                ctx.require_customer_access(gr.get_str("channel_customer_id").as_deref())?;
            }
        }
        services
            .db
            .execute(
                "UPDATE posts SET publish_at = ?, timezone_name = COALESCE(?, timezone_name), updated_at = ? \
                 WHERE group_id = ? AND organization_id = ? AND state NOT IN ('PUBLISHED', 'PUBLISHING') AND deleted_at IS NULL",
                &[
                    DbValue::from(publish_at),
                    DbValue::from(body.timezone_name),
                    DbValue::from(now),
                    DbValue::from(group_id),
                    DbValue::from(ctx.org_id.clone()),
                ],
            )
            .await?;
    } else {
        services
            .db
            .execute(
                "UPDATE posts SET publish_at = ?, timezone_name = COALESCE(?, timezone_name), updated_at = ? \
                 WHERE id = ? AND organization_id = ? AND state NOT IN ('PUBLISHED', 'PUBLISHING') AND deleted_at IS NULL",
                &[
                    DbValue::from(publish_at),
                    DbValue::from(body.timezone_name),
                    DbValue::from(now),
                    DbValue::from(id),
                    DbValue::from(ctx.org_id.clone()),
                ],
            )
            .await?;
    }

    Ok(ApiResponse::ok(&json!({ "ok": true })))
}

pub async fn publish_now(
    services: &AppServices,
    ctx: &AuthContext,
    id: &str,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_schedule_direct() {
        return Err(AppError::Forbidden(
            "Insufficient role to publish immediately".into(),
        ));
    }
    let _ = require_post_access(services, ctx, id).await?;
    let now = services.now_rfc3339();
    let updated = services
        .db
        .execute(
            "UPDATE posts SET state = 'QUEUE', publish_at = ?, updated_at = ? \
             WHERE id = ? AND organization_id = ? AND state IN ('DRAFT', 'QUEUE', 'ERROR', 'CHANGES_REQUESTED') AND deleted_at IS NULL",
            &[
                DbValue::from(now.clone()),
                DbValue::from(now),
                DbValue::from(id),
                DbValue::from(ctx.org_id.clone()),
            ],
        )
        .await?;
    if updated == 0 {
        return Err(AppError::Conflict(
            "Post cannot be published immediately (already published, in progress, or not found)"
                .into(),
        ));
    }

    let outcome = process_publish_post(services, id).await?;
    let row = services
        .db
        .query_one(
            "SELECT p.*, i.provider_id, COALESCE(i.custom_name, i.name) AS channel_name, i.picture_url AS channel_picture \
             FROM posts p JOIN integrations i ON i.id = p.integration_id WHERE p.id = ?",
            &[DbValue::from(id)],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("Post not found".into()))?;

    Ok(ApiResponse::ok(&json!({
        "post": PostDto::from_row(&row)?,
        "outcome": outcome,
    })))
}

async fn retry_post(
    services: &AppServices,
    ctx: &AuthContext,
    id: &str,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_schedule_direct() {
        return Err(AppError::Forbidden(
            "Insufficient role to retry failed posts".into(),
        ));
    }
    let _ = require_post_access(services, ctx, id).await?;
    let now = services.now_rfc3339();
    let updated = services
        .db
        .execute(
            "UPDATE posts SET state = 'QUEUE', publish_at = ?, attempt_count = 0, \
             locked_by = NULL, locked_until = NULL, last_error_code = NULL, last_error_message = NULL, updated_at = ? \
             WHERE id = ? AND organization_id = ? AND state IN ('ERROR', 'UNCONFIRMED') AND deleted_at IS NULL",
            &[
                DbValue::from(now.clone()),
                DbValue::from(now),
                DbValue::from(id),
                DbValue::from(ctx.org_id.clone()),
            ],
        )
        .await?;

    if updated == 0 {
        return Err(AppError::BadRequest(
            "Only posts in ERROR or UNCONFIRMED state can be retried".into(),
        ));
    }

    let _ = process_publish_post(services, id).await?;
    let row = services
        .db
        .query_one(
            "SELECT p.*, i.provider_id, COALESCE(i.custom_name, i.name) AS channel_name, i.picture_url AS channel_picture \
             FROM posts p JOIN integrations i ON i.id = p.integration_id WHERE p.id = ?",
            &[DbValue::from(id)],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("Post not found".into()))?;

    Ok(ApiResponse::ok(
        &json!({ "post": PostDto::from_row(&row)? }),
    ))
}

async fn duplicate_post(
    services: &AppServices,
    ctx: &AuthContext,
    id: &str,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_edit_posts() {
        return Err(AppError::Forbidden("Insufficient permissions".into()));
    }
    let src = require_post_access(services, ctx, id).await?;

    let new_id = services.new_id();
    let new_group_id = services.new_id();
    let now = services.now_rfc3339();
    let next_publish_at = unix_to_rfc3339(services.now_unix() + 86_400);

    services
        .db
        .execute(
            "INSERT INTO posts \
             (id, organization_id, integration_id, group_id, state, content, title, \
              media_ids_json, settings_json, publish_at, timezone_name, creation_method, created_by, created_at, updated_at) \
             VALUES (?, ?, ?, ?, 'DRAFT', ?, ?, ?, ?, ?, ?, 'WEB', ?, ?, ?)",
            &[
                DbValue::from(new_id.clone()),
                DbValue::from(ctx.org_id.clone()),
                DbValue::from(src.req_str("integration_id")?),
                DbValue::from(new_group_id),
                DbValue::from(src.get_str("content").unwrap_or_default()),
                DbValue::from(src.get_str("title")),
                DbValue::from(src.get_str("media_ids_json").unwrap_or_else(|| "[]".into())),
                DbValue::from(src.get_str("settings_json").unwrap_or_else(|| "{}".into())),
                DbValue::from(next_publish_at),
                DbValue::from(src.get_str("timezone_name").unwrap_or_else(|| "UTC".into())),
                DbValue::from(ctx.user_id.clone()),
                DbValue::from(now.clone()),
                DbValue::from(now),
            ],
        )
        .await?;

    let row = services
        .db
        .query_one(
            "SELECT p.*, i.provider_id, COALESCE(i.custom_name, i.name) AS channel_name, i.picture_url AS channel_picture \
             FROM posts p JOIN integrations i ON i.id = p.integration_id WHERE p.id = ?",
            &[DbValue::from(new_id)],
        )
        .await?
        .ok_or_else(|| AppError::Internal("Failed to load duplicated post".into()))?;

    Ok(ApiResponse::created(
        &json!({ "post": PostDto::from_row(&row)? }),
    ))
}

#[derive(Deserialize)]
struct ApprovalReq {
    comment: Option<String>,
}

async fn approve_post(
    services: &AppServices,
    ctx: &AuthContext,
    id: &str,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_approve_posts() {
        return Err(AppError::Forbidden(
            "APPROVER, ADMIN, or OWNER role required to approve posts".into(),
        ));
    }
    let _ = require_post_access(services, ctx, id).await?;
    let body: ApprovalReq = if req.body.is_empty() {
        ApprovalReq { comment: None }
    } else {
        req.json()?
    };
    let now = services.now_rfc3339();

    let updated = services
        .db
        .execute(
            "UPDATE posts SET state = 'QUEUE', approved_by = ?, approved_at = ?, updated_at = ? \
             WHERE id = ? AND organization_id = ? AND state IN ('PENDING_APPROVAL', 'CHANGES_REQUESTED', 'DRAFT') AND deleted_at IS NULL",
            &[
                DbValue::from(ctx.user_id.clone()),
                DbValue::from(now.clone()),
                DbValue::from(now.clone()),
                DbValue::from(id),
                DbValue::from(ctx.org_id.clone()),
            ],
        )
        .await?;
    if updated == 0 {
        return Err(AppError::NotFound(
            "Post not found or not awaiting approval".into(),
        ));
    }

    if let Some(text) = body.comment.filter(|s| !s.trim().is_empty()) {
        let cid = services.new_id();
        let _ = services
            .db
            .execute(
                "INSERT INTO comments (id, organization_id, post_id, user_id, content, created_at) VALUES (?, ?, ?, ?, ?, ?)",
                &[
                    DbValue::from(cid),
                    DbValue::from(ctx.org_id.clone()),
                    DbValue::from(id),
                    DbValue::from(ctx.user_id.clone()),
                    DbValue::from(format!("[Approved] {}", text.trim())),
                    DbValue::from(now),
                ],
            )
            .await;
    }

    fanout_webhooks(
        services,
        &ctx.org_id,
        None,
        "post.approved",
        json!({ "event": "post.approved", "post_id": id, "approved_by": ctx.user_id }),
    )
    .await;

    record_audit(
        services,
        Some(&ctx.org_id),
        Some(&ctx.user_id),
        "post.approved",
        "post",
        Some(id),
        None,
    )
    .await;

    let row = services
        .db
        .query_one(
            "SELECT p.*, i.provider_id, COALESCE(i.custom_name, i.name) AS channel_name, i.picture_url AS channel_picture \
             FROM posts p JOIN integrations i ON i.id = p.integration_id WHERE p.id = ?",
            &[DbValue::from(id)],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("Post not found".into()))?;

    Ok(ApiResponse::ok(
        &json!({ "post": PostDto::from_row(&row)? }),
    ))
}

#[derive(Deserialize)]
struct RequestChangesReq {
    comment: String,
}

async fn request_changes(
    services: &AppServices,
    ctx: &AuthContext,
    id: &str,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_approve_posts() {
        return Err(AppError::Forbidden(
            "APPROVER, ADMIN, or OWNER role required to request changes".into(),
        ));
    }
    let _ = require_post_access(services, ctx, id).await?;
    let body: RequestChangesReq = req.json()?;
    if body.comment.trim().is_empty() {
        return Err(AppError::BadRequest("Feedback comment is required".into()));
    }
    let now = services.now_rfc3339();

    // M-4: Reject state transitions on PUBLISHED or PUBLISHING posts and check updated == 0
    let updated = services
        .db
        .execute(
            "UPDATE posts SET state = 'CHANGES_REQUESTED', updated_at = ? \
             WHERE id = ? AND organization_id = ? AND state NOT IN ('PUBLISHED', 'PUBLISHING') AND deleted_at IS NULL",
            &[DbValue::from(now.clone()), DbValue::from(id), DbValue::from(ctx.org_id.clone())],
        )
        .await?;
    if updated == 0 {
        return Err(AppError::Conflict(
            "Cannot request changes on a post that is already publishing or published".into(),
        ));
    }

    let cid = services.new_id();
    let _ = services
        .db
        .execute(
            "INSERT INTO comments (id, organization_id, post_id, user_id, content, created_at) VALUES (?, ?, ?, ?, ?, ?)",
            &[
                DbValue::from(cid),
                DbValue::from(ctx.org_id.clone()),
                DbValue::from(id),
                DbValue::from(ctx.user_id.clone()),
                DbValue::from(format!("[Changes Requested] {}", body.comment.trim())),
                DbValue::from(now),
            ],
        )
        .await;

    let row = services
        .db
        .query_one(
            "SELECT p.*, i.provider_id, COALESCE(i.custom_name, i.name) AS channel_name, i.picture_url AS channel_picture \
             FROM posts p JOIN integrations i ON i.id = p.integration_id WHERE p.id = ?",
            &[DbValue::from(id)],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("Post not found".into()))?;

    Ok(ApiResponse::ok(
        &json!({ "post": PostDto::from_row(&row)? }),
    ))
}

pub async fn delete_post(
    services: &AppServices,
    ctx: &AuthContext,
    id: &str,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_edit_posts() {
        return Err(AppError::Forbidden("Insufficient permissions".into()));
    }
    let existing = require_post_access(services, ctx, id).await?;
    let delete_group = req
        .query
        .get("group")
        .map(|v| v == "true" || v == "1")
        .unwrap_or(false);
    let now = services.now_rfc3339();

    if delete_group {
        let gid = existing.req_str("group_id")?;
        if ctx.customer_ids.is_some() {
            let group_rows = services
                .db
                .query(
                    "SELECT i.customer_id AS channel_customer_id FROM posts p \
                     JOIN integrations i ON i.id = p.integration_id \
                     WHERE p.group_id = ? AND p.organization_id = ? AND p.deleted_at IS NULL",
                    &[
                        DbValue::from(gid.clone()),
                        DbValue::from(ctx.org_id.clone()),
                    ],
                )
                .await?;
            for gr in &group_rows {
                ctx.require_customer_access(gr.get_str("channel_customer_id").as_deref())?;
            }
        }
        services
            .db
            .execute(
                "UPDATE posts SET deleted_at = ?, updated_at = ? WHERE group_id = ? AND organization_id = ?",
                &[
                    DbValue::from(now.clone()),
                    DbValue::from(now),
                    DbValue::from(gid),
                    DbValue::from(ctx.org_id.clone()),
                ],
            )
            .await?;
    } else {
        services
            .db
            .execute(
                "UPDATE posts SET deleted_at = ?, updated_at = ? WHERE (id = ? OR parent_post_id = ?) AND organization_id = ?",
                &[
                    DbValue::from(now.clone()),
                    DbValue::from(now),
                    DbValue::from(id),
                    DbValue::from(id),
                    DbValue::from(ctx.org_id.clone()),
                ],
            )
            .await?;
    }

    Ok(ApiResponse::ok(&json!({ "ok": true })))
}

// =============================================================================
// Bulk CSV Import & Export
// =============================================================================

#[derive(Deserialize)]
struct BulkCsvPreviewReq {
    csv_text: String,
    #[serde(default = "default_tz")]
    timezone_name: String,
    #[serde(default)]
    default_integration_ids: Vec<String>,
}

async fn bulk_csv_preview(ctx: &AuthContext, req: &ApiRequest) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_edit_posts() {
        return Err(AppError::Forbidden("Insufficient permissions".into()));
    }
    let body: BulkCsvPreviewReq = req.json()?;
    let mut parsed = parse_bulk_csv(&body.csv_text, &body.timezone_name)?;
    for row in &mut parsed.rows {
        if row.integration_ids.is_empty() && !body.default_integration_ids.is_empty() {
            row.integration_ids = body.default_integration_ids.clone();
        }
    }
    Ok(ApiResponse::ok(&parsed))
}

#[derive(Deserialize)]
struct BulkCsvImportReq {
    csv_text: String,
    #[serde(default = "default_tz")]
    timezone_name: String,
    #[serde(default)]
    default_integration_ids: Vec<String>,
    target_state: Option<String>,
}

async fn bulk_csv_import(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_edit_posts() {
        return Err(AppError::Forbidden("Insufficient permissions".into()));
    }
    let body: BulkCsvImportReq = req.json()?;
    let parsed = parse_bulk_csv(&body.csv_text, &body.timezone_name)?;
    let default_state = body
        .target_state
        .as_deref()
        .unwrap_or("QUEUE")
        .to_ascii_uppercase();
    if default_state == "QUEUE" && !ctx.role.can_schedule_direct() {
        return Err(AppError::Forbidden(
            "Contributors must import bulk CSV posts as DRAFT or PENDING_APPROVAL".into(),
        ));
    }

    let batch_id = services.new_id();
    let now = services.now_rfc3339();
    let mut created_count = 0usize;
    let mut skipped_count = 0usize;
    let mut errors = Vec::new();

    for row in parsed.rows {
        if !row.errors.is_empty() {
            skipped_count += 1;
            errors.push(json!({ "row": row.row_number, "errors": row.errors }));
            continue;
        }
        let channels = if row.integration_ids.is_empty() {
            body.default_integration_ids.clone()
        } else {
            row.integration_ids
        };
        if channels.is_empty() {
            skipped_count += 1;
            errors.push(json!({
                "row": row.row_number,
                "errors": ["No integration_id specified in row or default_integration_ids"]
            }));
            continue;
        }

        let state = row.state.unwrap_or_else(|| default_state.clone());
        // H-7: Enforce Contributor RBAC on per-row CSV state too!
        if state == "QUEUE" && !ctx.role.can_schedule_direct() {
            return Err(AppError::Forbidden(
                "Contributors cannot import CSV rows with state='QUEUE'; use DRAFT or PENDING_APPROVAL".into(),
            ));
        }
        let publish_at = row
            .publish_at
            .unwrap_or_else(|| unix_to_rfc3339(services.now_unix() + 3600));
        let group_id = services.new_id();

        for iid in channels {
            let exists = services
                .db
                .query_one(
                    "SELECT id, customer_id FROM integrations WHERE id = ? AND organization_id = ? AND deleted_at IS NULL",
                    &[DbValue::from(iid.clone()), DbValue::from(ctx.org_id.clone())],
                )
                .await?;
            let Some(integ_row) = exists else {
                skipped_count += 1;
                errors.push(json!({
                    "row": row.row_number,
                    "errors": [format!("Integration '{iid}' not found in workspace")]
                }));
                continue;
            };
            if ctx
                .require_customer_access(integ_row.get_str("customer_id").as_deref())
                .is_err()
            {
                skipped_count += 1;
                errors.push(json!({
                    "row": row.row_number,
                    "errors": [format!("No access to client integration '{iid}'")]
                }));
                continue;
            }
            let post_id = services.new_id();
            services
                .db
                .execute(
                    "INSERT INTO posts \
                     (id, organization_id, integration_id, group_id, batch_id, state, content, title, \
                      publish_at, timezone_name, creation_method, created_by, created_at, updated_at) \
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'BULK_CSV', ?, ?, ?)",
                    &[
                        DbValue::from(post_id),
                        DbValue::from(ctx.org_id.clone()),
                        DbValue::from(iid),
                        DbValue::from(group_id.clone()),
                        DbValue::from(batch_id.clone()),
                        DbValue::from(state.clone()),
                        DbValue::from(row.content.clone()),
                        DbValue::from(row.title.clone()),
                        DbValue::from(publish_at.clone()),
                        DbValue::from(body.timezone_name.clone()),
                        DbValue::from(ctx.user_id.clone()),
                        DbValue::from(now.clone()),
                        DbValue::from(now.clone()),
                    ],
                )
                .await?;
            created_count += 1;
        }
    }

    Ok(ApiResponse::created(&json!({
        "batch_id": batch_id,
        "created_count": created_count,
        "skipped_count": skipped_count,
        "errors": errors,
    })))
}

async fn export_posts(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    let format = req
        .query
        .get("format")
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_else(|| "csv".into());

    let mut sql = String::from(
        "SELECT p.*, i.provider_id, i.customer_id AS channel_customer_id, \
                COALESCE(i.custom_name, i.name) AS channel_name \
         FROM posts p JOIN integrations i ON i.id = p.integration_id \
         WHERE p.organization_id = ? AND p.deleted_at IS NULL AND p.parent_post_id IS NULL",
    );
    let mut params: Vec<DbValue> = vec![DbValue::from(ctx.org_id.clone())];
    if let Some(start) = req.query.get("start").filter(|s| !s.is_empty()) {
        sql.push_str(" AND p.publish_at >= ?");
        params.push(DbValue::from(start.clone()));
    }
    if let Some(end) = req.query.get("end").filter(|s| !s.is_empty()) {
        sql.push_str(" AND p.publish_at <= ?");
        params.push(DbValue::from(end.clone()));
    }
    sql.push_str(" ORDER BY p.publish_at DESC LIMIT 2000");

    let raw_rows = services.db.query(&sql, &params).await?;
    let rows: Vec<_> = raw_rows
        .into_iter()
        .filter(|r| {
            can_access_customer(
                ctx.customer_ids.as_deref(),
                r.get_str("channel_customer_id").as_deref(),
            )
        })
        .collect();

    if format == "json" {
        let posts: Vec<PostDto> = rows
            .iter()
            .filter_map(|r| PostDto::from_row(r).ok())
            .collect();
        return Ok(ApiResponse::ok(&json!({ "posts": posts })).with_header(
            "content-disposition",
            "attachment; filename=\"postiz-posts.json\"",
        ));
    }

    let csv_rows: Vec<PostCsvExportRow> = rows
        .into_iter()
        .map(|r| PostCsvExportRow {
            id: r.get_str("id").unwrap_or_default(),
            integration_id: r.get_str("integration_id").unwrap_or_default(),
            provider_id: r.get_str("provider_id").unwrap_or_default(),
            channel_name: r.get_str("channel_name").unwrap_or_default(),
            state: r.get_str("state").unwrap_or_default(),
            publish_at: r.get_str("publish_at").unwrap_or_default(),
            published_at: r.get_str("published_at").unwrap_or_default(),
            title: r.get_str("title").unwrap_or_default(),
            content: r.get_str("content").unwrap_or_default(),
            release_url: r.get_str("release_url").unwrap_or_default(),
        })
        .collect();

    let csv = export_posts_csv(&csv_rows);
    Ok(
        ApiResponse::bytes(200, "text/csv; charset=utf-8", csv.into_bytes()).with_header(
            "content-disposition",
            "attachment; filename=\"postiz-posts.csv\"",
        ),
    )
}

// =============================================================================
// Execution Attempts & Threaded Inline Comments
// =============================================================================

async fn fetch_attempts(
    services: &AppServices,
    org_id: &str,
    post_id: &str,
) -> Result<Vec<Value>, AppError> {
    let rows = services
        .db
        .query(
            "SELECT * FROM post_execution_attempts \
             WHERE post_id = ? AND organization_id = ? ORDER BY attempt_no DESC",
            &[DbValue::from(post_id), DbValue::from(org_id)],
        )
        .await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            json!({
                "id": r.get_str("id"),
                "attempt_no": r.get_i64("attempt_no"),
                "started_at": r.get_str("started_at"),
                "finished_at": r.get_str("finished_at"),
                "outcome": r.get_str("outcome"),
                "http_status": r.get_i64("http_status"),
                "error_code": r.get_str("error_code"),
                "provider_message": r.get_str("provider_message"),
                "remediation_hint": r.get_str("remediation_hint"),
            })
        })
        .collect())
}

async fn list_attempts(
    services: &AppServices,
    ctx: &AuthContext,
    post_id: &str,
) -> Result<ApiResponse, AppError> {
    let _ = require_post_access(services, ctx, post_id).await?;
    let attempts = fetch_attempts(services, &ctx.org_id, post_id).await?;
    Ok(ApiResponse::ok(&json!({ "attempts": attempts })))
}

async fn fetch_comments(
    services: &AppServices,
    org_id: &str,
    post_id: &str,
) -> Result<Vec<Value>, AppError> {
    let rows = services
        .db
        .query(
            "SELECT c.*, u.name AS user_name, u.email AS user_email \
             FROM comments c LEFT JOIN users u ON u.id = c.user_id \
             WHERE c.post_id = ? AND c.organization_id = ? AND c.deleted_at IS NULL \
             ORDER BY c.created_at ASC",
            &[DbValue::from(post_id), DbValue::from(org_id)],
        )
        .await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            json!({
                "id": r.get_str("id"),
                "post_id": r.get_str("post_id"),
                "user_id": r.get_str("user_id"),
                "author_name": r.get_str("display_name").or_else(|| r.get_str("user_name")).or_else(|| r.get_str("user_email")),
                "parent_id": r.get_str("parent_id"),
                "content": r.get_str("content"),
                "anchor_start": r.get_i64("anchor_start"),
                "anchor_end": r.get_i64("anchor_end"),
                "anchor_quote": r.get_str("anchor_quote"),
                "resolved_at": r.get_str("resolved_at"),
                "created_at": r.get_str("created_at"),
            })
        })
        .collect())
}

async fn list_comments(
    services: &AppServices,
    ctx: &AuthContext,
    post_id: &str,
) -> Result<ApiResponse, AppError> {
    let _ = require_post_access(services, ctx, post_id).await?;
    let comments = fetch_comments(services, &ctx.org_id, post_id).await?;
    Ok(ApiResponse::ok(&json!({ "comments": comments })))
}

#[derive(Deserialize)]
struct CreateCommentReq {
    content: String,
    parent_id: Option<String>,
    anchor_start: Option<i64>,
    anchor_end: Option<i64>,
    anchor_quote: Option<String>,
}

async fn create_comment(
    services: &AppServices,
    ctx: &AuthContext,
    post_id: &str,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_comment() {
        return Err(AppError::Forbidden("Viewers cannot add comments".into()));
    }
    // H-6 & H-7: Verify post exists in ctx.org_id and passes customer ACL
    let _ = require_post_access(services, ctx, post_id).await?;

    let body: CreateCommentReq = req.json()?;
    if body.content.trim().is_empty() {
        return Err(AppError::BadRequest("Comment content is required".into()));
    }
    if let Some(ref pid) = body.parent_id {
        if !pid.trim().is_empty() {
            let parent = services
                .db
                .query_one(
                    "SELECT id FROM comments WHERE id = ? AND post_id = ? AND organization_id = ? AND deleted_at IS NULL",
                    &[
                        DbValue::from(pid.clone()),
                        DbValue::from(post_id),
                        DbValue::from(ctx.org_id.clone()),
                    ],
                )
                .await?;
            if parent.is_none() {
                return Err(AppError::NotFound("Parent comment not found".into()));
            }
        }
    }

    let id = services.new_id();
    let now = services.now_rfc3339();
    services
        .db
        .execute(
            "INSERT INTO comments \
             (id, organization_id, post_id, user_id, parent_id, content, anchor_start, anchor_end, anchor_quote, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            &[
                DbValue::from(id.clone()),
                DbValue::from(ctx.org_id.clone()),
                DbValue::from(post_id),
                DbValue::from(ctx.user_id.clone()),
                DbValue::from(body.parent_id.clone()),
                DbValue::from(body.content.trim()),
                DbValue::from(body.anchor_start),
                DbValue::from(body.anchor_end),
                DbValue::from(body.anchor_quote.clone()),
                DbValue::from(now.clone()),
            ],
        )
        .await?;

    Ok(ApiResponse::created(&json!({
        "comment": {
            "id": id,
            "post_id": post_id,
            "user_id": ctx.user_id,
            "parent_id": body.parent_id,
            "content": body.content.trim(),
            "anchor_start": body.anchor_start,
            "anchor_end": body.anchor_end,
            "anchor_quote": body.anchor_quote,
            "resolved_at": Value::Null,
            "created_at": now,
        }
    })))
}

#[derive(Deserialize)]
struct ResolveCommentReq {
    resolved: bool,
}

async fn resolve_comment(
    services: &AppServices,
    ctx: &AuthContext,
    comment_id: &str,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_comment() {
        return Err(AppError::Forbidden("Insufficient permissions".into()));
    }
    let comment_row = services
        .db
        .query_one(
            "SELECT post_id FROM comments WHERE id = ? AND organization_id = ? AND deleted_at IS NULL",
            &[DbValue::from(comment_id), DbValue::from(ctx.org_id.clone())],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("Comment not found".into()))?;
    let post_id = comment_row.req_str("post_id")?;
    let _ = require_post_access(services, ctx, &post_id).await?;
    let body: ResolveCommentReq = req.json()?;
    let resolved_at = if body.resolved {
        Some(services.now_rfc3339())
    } else {
        None
    };

    services
        .db
        .execute(
            "UPDATE comments SET resolved_at = ? WHERE id = ? AND organization_id = ?",
            &[
                DbValue::from(resolved_at.clone()),
                DbValue::from(comment_id),
                DbValue::from(ctx.org_id.clone()),
            ],
        )
        .await?;

    Ok(ApiResponse::ok(&json!({
        "comment": {
            "id": comment_id,
            "resolved_at": resolved_at,
        }
    })))
}

// =============================================================================
// External Client Review Links (Authenticated management + Public Portal)
// =============================================================================

async fn list_review_links(
    services: &AppServices,
    ctx: &AuthContext,
) -> Result<ApiResponse, AppError> {
    let rows = services
        .db
        .query(
            "SELECT id, scope_type, target_id, allow_approval, allow_comments, expires_at, revoked_at, created_at \
             FROM review_links WHERE organization_id = ? AND revoked_at IS NULL ORDER BY created_at DESC",
            &[DbValue::from(ctx.org_id.clone())],
        )
        .await?;

    let links: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            json!({
                "id": r.get_str("id"),
                "scope_type": r.get_str("scope_type"),
                "target_id": r.get_str("target_id"),
                "allow_approval": r.get_bool("allow_approval"),
                "allow_comments": r.get_bool("allow_comments"),
                "expires_at": r.get_str("expires_at"),
                "created_at": r.get_str("created_at"),
            })
        })
        .collect();

    Ok(ApiResponse::ok(&json!({ "links": links })))
}

#[derive(Deserialize)]
struct CreateReviewLinkReq {
    scope_type: String,
    target_id: String,
    #[serde(default = "default_true")]
    allow_approval: bool,
    #[serde(default = "default_true")]
    allow_comments: bool,
    expires_in_days: Option<i64>,
}

fn default_true() -> bool {
    true
}

async fn create_review_link(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_edit_posts() {
        return Err(AppError::Forbidden("Insufficient permissions".into()));
    }
    let body: CreateReviewLinkReq = req.json()?;
    if !matches!(body.scope_type.as_str(), "post" | "group" | "calendar") {
        return Err(AppError::BadRequest(
            "scope_type must be 'post', 'group', or 'calendar'".into(),
        ));
    }

    // C-2 & H-16: Verify target_id belongs to ctx.org_id and passes customer ACL
    let normalized_target_id = match body.scope_type.as_str() {
        "post" => {
            let _ = require_post_access(services, ctx, &body.target_id).await?;
            body.target_id.clone()
        }
        "group" => {
            let group_posts = services
                .db
                .query(
                    "SELECT p.id, i.customer_id AS channel_customer_id \
                     FROM posts p JOIN integrations i ON i.id = p.integration_id \
                     WHERE p.group_id = ? AND p.organization_id = ? AND p.deleted_at IS NULL",
                    &[
                        DbValue::from(body.target_id.clone()),
                        DbValue::from(ctx.org_id.clone()),
                    ],
                )
                .await?;
            if group_posts.is_empty() {
                return Err(AppError::NotFound(
                    "Post group not found in workspace".into(),
                ));
            }
            for gp in &group_posts {
                ctx.require_customer_access(gp.get_str("channel_customer_id").as_deref())?;
            }
            body.target_id.clone()
        }
        "calendar" => {
            if body.target_id == "all" || body.target_id == ctx.org_id {
                if ctx.customer_ids.is_some() {
                    return Err(AppError::Forbidden(
                        "Client-scoped members cannot create workspace-wide review links".into(),
                    ));
                }
                "all".to_string()
            } else {
                let exists = services
                    .db
                    .query_one(
                        "SELECT id FROM customers WHERE id = ? AND organization_id = ? AND deleted_at IS NULL",
                        &[DbValue::from(body.target_id.clone()), DbValue::from(ctx.org_id.clone())],
                    )
                    .await?;
                if exists.is_none() {
                    return Err(AppError::NotFound("Customer not found in workspace".into()));
                }
                ctx.require_customer_access(Some(&body.target_id))?;
                body.target_id.clone()
            }
        }
        _ => unreachable!(),
    };

    let token = generate_opaque_token(24)?;
    let token_hash = sha256_hex(token.as_bytes());
    let id = services.new_id();
    let now = services.now_rfc3339();
    let expires_at = body
        .expires_in_days
        .map(|d| unix_to_rfc3339(services.now_unix() + d.clamp(1, 365) * 86_400));

    services
        .db
        .execute(
            "INSERT INTO review_links \
             (id, organization_id, token_hash, scope_type, target_id, allow_approval, allow_comments, expires_at, created_by, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            &[
                DbValue::from(id.clone()),
                DbValue::from(ctx.org_id.clone()),
                DbValue::from(token_hash),
                DbValue::from(body.scope_type.clone()),
                DbValue::from(normalized_target_id.clone()),
                DbValue::from(body.allow_approval),
                DbValue::from(body.allow_comments),
                DbValue::from(expires_at.clone()),
                DbValue::from(ctx.user_id.clone()),
                DbValue::from(now.clone()),
            ],
        )
        .await?;

    let url = format!(
        "{}/review/{token}",
        services.config.app_url.trim_end_matches('/')
    );
    Ok(ApiResponse::created(&json!({
        "link": {
            "id": id,
            "scope_type": body.scope_type,
            "target_id": normalized_target_id,
            "allow_approval": body.allow_approval,
            "allow_comments": body.allow_comments,
            "expires_at": expires_at,
            "created_at": now,
        },
        "token": token,
        "url": url,
    })))
}

async fn delete_review_link(
    services: &AppServices,
    ctx: &AuthContext,
    id: &str,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_edit_posts() {
        return Err(AppError::Forbidden("Insufficient permissions".into()));
    }
    let now = services.now_rfc3339();
    services
        .db
        .execute(
            "UPDATE review_links SET revoked_at = ? WHERE id = ? AND organization_id = ?",
            &[
                DbValue::from(now),
                DbValue::from(id),
                DbValue::from(ctx.org_id.clone()),
            ],
        )
        .await?;
    Ok(ApiResponse::ok(&json!({ "ok": true })))
}

async fn load_valid_review_link(
    services: &AppServices,
    token: &str,
) -> Result<crate::ports::DbRow, AppError> {
    let token_hash = sha256_hex(token.trim().as_bytes());
    let link = services
        .db
        .query_one(
            "SELECT * FROM review_links WHERE token_hash = ? AND revoked_at IS NULL",
            &[DbValue::from(token_hash)],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("Review link not found or revoked".into()))?;

    if let Some(exp) = link.get_str("expires_at") {
        if let Ok(dt) = parse_rfc3339_utc(&exp) {
            if services.now_unix() > dt.timestamp() {
                return Err(AppError::Unauthorized("Review link has expired".into()));
            }
        }
    }
    Ok(link)
}

/// C-2: Strictly verify that `post_id` is inside the review link's `organization_id` AND
/// matches its `scope_type` (`post`, `group`, or `calendar`) + `target_id`.
async fn assert_post_in_review_scope(
    services: &AppServices,
    link: &crate::ports::DbRow,
    post_id: &str,
) -> Result<crate::ports::DbRow, AppError> {
    let org_id = link.req_str("organization_id")?;
    let scope_type = link.req_str("scope_type")?;
    let target_id = link.req_str("target_id")?;

    let post = services
        .db
        .query_one(
            "SELECT p.*, i.customer_id AS channel_customer_id \
             FROM posts p JOIN integrations i ON i.id = p.integration_id \
             WHERE p.id = ? AND p.organization_id = ? AND p.deleted_at IS NULL",
            &[DbValue::from(post_id), DbValue::from(org_id.clone())],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("Post not found in review scope".into()))?;

    let in_scope = match scope_type.as_str() {
        "post" => post.req_str("id")? == target_id,
        "group" => post.req_str("group_id")? == target_id,
        "calendar" => {
            if target_id == "all" || target_id == org_id {
                true
            } else {
                post.get_str("channel_customer_id").as_deref() == Some(target_id.as_str())
            }
        }
        _ => false,
    };

    if !in_scope {
        return Err(AppError::Forbidden(
            "Post is outside the scope of this review link".into(),
        ));
    }

    Ok(post)
}

pub async fn public_review_get(
    services: &AppServices,
    token: &str,
) -> Result<ApiResponse, AppError> {
    let link = load_valid_review_link(services, token).await?;
    let org_id = link.req_str("organization_id")?;
    let scope_type = link.req_str("scope_type")?;
    let target_id = link.req_str("target_id")?;

    let rows = match scope_type.as_str() {
        "post" => {
            services
                .db
                .query(
                    "SELECT p.*, i.provider_id, COALESCE(i.custom_name, i.name) AS channel_name, i.picture_url AS channel_picture \
                     FROM posts p JOIN integrations i ON i.id = p.integration_id \
                     WHERE p.id = ? AND p.organization_id = ? AND p.deleted_at IS NULL",
                    &[DbValue::from(target_id), DbValue::from(org_id.clone())],
                )
                .await?
        }
        "group" => {
            services
                .db
                .query(
                    "SELECT p.*, i.provider_id, COALESCE(i.custom_name, i.name) AS channel_name, i.picture_url AS channel_picture \
                     FROM posts p JOIN integrations i ON i.id = p.integration_id \
                     WHERE p.group_id = ? AND p.organization_id = ? AND p.deleted_at IS NULL ORDER BY p.publish_at ASC",
                    &[DbValue::from(target_id), DbValue::from(org_id.clone())],
                )
                .await?
        }
        _ => {
            // H-16: calendar (either all org posts when target_id is "all" or org_id, or scoped to customer_id)
            if target_id == "all" || target_id == org_id {
                services
                    .db
                    .query(
                        "SELECT p.*, i.provider_id, COALESCE(i.custom_name, i.name) AS channel_name, i.picture_url AS channel_picture \
                         FROM posts p JOIN integrations i ON i.id = p.integration_id \
                         WHERE p.organization_id = ? AND p.deleted_at IS NULL AND p.parent_post_id IS NULL \
                         ORDER BY p.publish_at ASC LIMIT 200",
                        &[DbValue::from(org_id.clone())],
                    )
                    .await?
            } else {
                services
                    .db
                    .query(
                        "SELECT p.*, i.provider_id, COALESCE(i.custom_name, i.name) AS channel_name, i.picture_url AS channel_picture \
                         FROM posts p JOIN integrations i ON i.id = p.integration_id \
                         WHERE p.organization_id = ? AND i.customer_id = ? AND p.deleted_at IS NULL AND p.parent_post_id IS NULL \
                         ORDER BY p.publish_at ASC LIMIT 200",
                        &[DbValue::from(org_id.clone()), DbValue::from(target_id)],
                    )
                    .await?
            }
        }
    };

    let mut posts: Vec<PostDto> = rows
        .iter()
        .filter_map(|r| PostDto::from_row(r).ok())
        .collect();
    for p in &mut posts {
        hydrate_post_media(services, &org_id, p).await;
    }

    let mut all_comments = Vec::new();
    for p in &posts {
        let mut cs = fetch_comments(services, &org_id, &p.id).await?;
        all_comments.append(&mut cs);
    }

    Ok(ApiResponse::ok(&json!({
        "scope_type": scope_type,
        "allow_approval": link.get_bool("allow_approval"),
        "allow_comments": link.get_bool("allow_comments"),
        "posts": posts,
        "comments": all_comments,
    })))
}

#[derive(Deserialize)]
struct PublicReviewCommentReq {
    post_id: String,
    display_name: String,
    content: String,
    parent_id: Option<String>,
    anchor_start: Option<i64>,
    anchor_end: Option<i64>,
    anchor_quote: Option<String>,
}

pub async fn public_review_comment(
    services: &AppServices,
    token: &str,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    enforce_rate_limit(services, req, "public_review_comment", None, 30, 300).await?;
    let link = load_valid_review_link(services, token).await?;
    if !link.get_bool("allow_comments") {
        return Err(AppError::Forbidden(
            "Commenting is disabled on this review link".into(),
        ));
    }
    let org_id = link.req_str("organization_id")?;
    let body: PublicReviewCommentReq = req.json()?;
    if body.content.trim().is_empty() || body.display_name.trim().is_empty() {
        return Err(AppError::BadRequest(
            "display_name and content are required".into(),
        ));
    }

    // C-2: Strictly verify post is within the review link's org & scope_type/target_id
    let _ = assert_post_in_review_scope(services, &link, &body.post_id).await?;
    if let Some(ref pid) = body.parent_id {
        if !pid.trim().is_empty() {
            let parent = services
                .db
                .query_one(
                    "SELECT id FROM comments WHERE id = ? AND post_id = ? AND organization_id = ? AND deleted_at IS NULL",
                    &[
                        DbValue::from(pid.clone()),
                        DbValue::from(body.post_id.clone()),
                        DbValue::from(org_id.clone()),
                    ],
                )
                .await?;
            if parent.is_none() {
                return Err(AppError::NotFound("Parent comment not found".into()));
            }
        }
    }

    let id = services.new_id();
    let now = services.now_rfc3339();
    services
        .db
        .execute(
            "INSERT INTO comments \
             (id, organization_id, post_id, display_name, parent_id, content, anchor_start, anchor_end, anchor_quote, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            &[
                DbValue::from(id.clone()),
                DbValue::from(org_id),
                DbValue::from(body.post_id.clone()),
                DbValue::from(body.display_name.trim()),
                DbValue::from(body.parent_id.clone()),
                DbValue::from(body.content.trim()),
                DbValue::from(body.anchor_start),
                DbValue::from(body.anchor_end),
                DbValue::from(body.anchor_quote.clone()),
                DbValue::from(now.clone()),
            ],
        )
        .await?;

    Ok(ApiResponse::created(&json!({
        "comment": {
            "id": id,
            "post_id": body.post_id,
            "author_name": body.display_name.trim(),
            "parent_id": body.parent_id,
            "content": body.content.trim(),
            "anchor_start": body.anchor_start,
            "anchor_end": body.anchor_end,
            "anchor_quote": body.anchor_quote,
            "created_at": now,
        }
    })))
}

#[derive(Deserialize)]
struct PublicReviewDecisionReq {
    post_id: String,
    decision: String,
    display_name: String,
    note: Option<String>,
}

pub async fn public_review_decision(
    services: &AppServices,
    token: &str,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    enforce_rate_limit(services, req, "public_review_decision", None, 20, 300).await?;
    let link = load_valid_review_link(services, token).await?;
    if !link.get_bool("allow_approval") {
        return Err(AppError::Forbidden(
            "Approvals are disabled on this review link".into(),
        ));
    }
    let org_id = link.req_str("organization_id")?;
    let body: PublicReviewDecisionReq = req.json()?;
    let new_state = match body.decision.as_str() {
        "approve" => "QUEUE",
        "request_changes" => "CHANGES_REQUESTED",
        _ => {
            return Err(AppError::BadRequest(
                "decision must be 'approve' or 'request_changes'".into(),
            ))
        }
    };

    // C-2: Strictly verify post is within the review link's org & scope_type/target_id
    let scoped_post = assert_post_in_review_scope(services, &link, &body.post_id).await?;
    let current_state = scoped_post.req_str("state")?;
    if !matches!(
        current_state.as_str(),
        "PENDING_APPROVAL" | "CHANGES_REQUESTED" | "DRAFT"
    ) {
        return Err(AppError::Conflict(format!(
            "Post in '{current_state}' state cannot be approved or sent back for changes"
        )));
    }

    let now = services.now_rfc3339();
    let updated = services
        .db
        .execute(
            "UPDATE posts SET state = ?, approved_at = CASE WHEN ? = 'QUEUE' THEN ? ELSE approved_at END, updated_at = ? \
             WHERE id = ? AND organization_id = ? AND state IN ('PENDING_APPROVAL', 'CHANGES_REQUESTED', 'DRAFT') AND deleted_at IS NULL",
            &[
                DbValue::from(new_state),
                DbValue::from(new_state),
                DbValue::from(now.clone()),
                DbValue::from(now.clone()),
                DbValue::from(body.post_id.clone()),
                DbValue::from(org_id.clone()),
            ],
        )
        .await?;
    if updated == 0 {
        return Err(AppError::Conflict(
            "Post is no longer eligible for review decision".into(),
        ));
    }

    let label = if new_state == "QUEUE" {
        "Client Approved"
    } else {
        "Client Requested Changes"
    };
    let comment_text = match body.note.filter(|s| !s.trim().is_empty()) {
        Some(n) => format!("[{label}] {}", n.trim()),
        None => format!("[{label}]"),
    };
    let cid = services.new_id();
    let _ = services
        .db
        .execute(
            "INSERT INTO comments (id, organization_id, post_id, display_name, content, created_at) VALUES (?, ?, ?, ?, ?, ?)",
            &[
                DbValue::from(cid),
                DbValue::from(org_id),
                DbValue::from(body.post_id.clone()),
                DbValue::from(body.display_name.trim()),
                DbValue::from(comment_text),
                DbValue::from(now),
            ],
        )
        .await;

    let row = services
        .db
        .query_one(
            "SELECT p.*, i.provider_id, COALESCE(i.custom_name, i.name) AS channel_name, i.picture_url AS channel_picture \
             FROM posts p JOIN integrations i ON i.id = p.integration_id WHERE p.id = ?",
            &[DbValue::from(body.post_id)],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("Post not found".into()))?;

    Ok(ApiResponse::ok(
        &json!({ "post": PostDto::from_row(&row)? }),
    ))
}
