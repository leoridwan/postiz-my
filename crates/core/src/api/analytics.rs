//! Cross-platform Analytics Overview, Platform Sync, and CSV Export (`/api/v1/analytics/*`).

use crate::api::AuthContext;
use crate::domain::{export_analytics_csv, unix_to_rfc3339, AnalyticsCsvExportRow};
use crate::jobs::{process_collect_analytics, AppServices};
use crate::ports::{ApiRequest, ApiResponse, AppError, DbValue};
use crate::security::can_access_customer;
use serde_json::{json, Value};

pub async fn handle(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
    method: &str,
    path: &str,
) -> Result<ApiResponse, AppError> {
    if path == "/api/v1/analytics/overview" && method == "GET" {
        return overview(services, ctx, req).await;
    }
    if path == "/api/v1/analytics/export" && method == "GET" {
        return export_csv(services, ctx, req).await;
    }
    if let Some(iid) = path.strip_prefix("/api/v1/analytics/sync/") {
        if method == "POST" && !iid.contains('/') {
            return sync_integration(services, ctx, iid).await;
        }
    }
    Err(AppError::NotFound("Analytics route not found".into()))
}

pub async fn overview(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    let days: i64 = req
        .query
        .get("days")
        .and_then(|s| s.parse().ok())
        .unwrap_or(30)
        .clamp(1, 365);
    let since_date = unix_to_rfc3339(services.now_unix() - days * 86_400)
        .chars()
        .take(10)
        .collect::<String>();
    let integration_filter = req
        .query
        .get("integration_id")
        .filter(|s| !s.is_empty())
        .cloned();

    let mut snap_sql = String::from(
        "SELECT a.snapshot_date, a.post_id, a.impressions, a.reach, a.likes, a.comments, a.shares, \
                a.saves, a.clicks, a.followers, a.video_views, \
                i.provider_id, i.customer_id AS channel_customer_id, \
                COALESCE(i.custom_name, i.name) AS channel_name \
         FROM analytics_snapshots a \
         JOIN integrations i ON i.id = a.integration_id \
         WHERE a.organization_id = ? AND a.snapshot_date >= ?",
    );
    let mut params = vec![
        DbValue::from(ctx.org_id.clone()),
        DbValue::from(since_date.clone()),
    ];
    if let Some(ref iid) = integration_filter {
        snap_sql.push_str(" AND a.integration_id = ?");
        params.push(DbValue::from(iid.clone()));
    }
    snap_sql.push_str(" ORDER BY a.snapshot_date ASC");

    let snaps = services.db.query(&snap_sql, &params).await?;

    let mut total_impressions = 0i64;
    let mut total_reach = 0i64;
    let mut total_likes = 0i64;
    let mut total_comments = 0i64;
    let mut total_shares = 0i64;
    let mut total_clicks = 0i64;
    let mut total_followers = 0i64;

    // (impressions, reach, engagements, followers, clicks)
    let mut by_date: std::collections::BTreeMap<String, (i64, i64, i64, i64, i64)> =
        std::collections::BTreeMap::new();
    // (impressions, reach, engagements, followers, posts)
    let mut by_platform: std::collections::HashMap<String, (i64, i64, i64, i64, i64)> =
        std::collections::HashMap::new();
    // post_id -> (impressions, engagements, clicks)
    let mut post_metrics: std::collections::HashMap<String, (i64, i64, i64)> =
        std::collections::HashMap::new();

    for r in &snaps {
        if !can_access_customer(
            ctx.customer_ids.as_deref(),
            r.get_str("channel_customer_id").as_deref(),
        ) {
            continue;
        }
        let imp = r.get_i64("impressions").unwrap_or(0);
        let reach = r.get_i64("reach").unwrap_or(0);
        let likes = r.get_i64("likes").unwrap_or(0);
        let comments = r.get_i64("comments").unwrap_or(0);
        let shares = r.get_i64("shares").unwrap_or(0);
        let clicks = r.get_i64("clicks").unwrap_or(0);
        let followers = r.get_i64("followers").unwrap_or(0);
        let engagement = likes + comments + shares;

        total_impressions += imp;
        total_reach += reach;
        total_likes += likes;
        total_comments += comments;
        total_shares += shares;
        total_clicks += clicks;
        total_followers = total_followers.max(followers);

        if let Some(pid_post) = r.get_str("post_id").filter(|s| !s.is_empty()) {
            let pm = post_metrics.entry(pid_post).or_insert((0, 0, 0));
            pm.0 += imp;
            pm.1 += engagement;
            pm.2 += clicks;
        }
        if let Some(date) = r.get_str("snapshot_date") {
            let e = by_date.entry(date).or_insert((0, 0, 0, 0, 0));
            e.0 += imp;
            e.1 += reach;
            e.2 += engagement;
            e.3 = e.3.max(followers);
            e.4 += clicks;
        }
        if let Some(pid) = r.get_str("provider_id") {
            let e = by_platform.entry(pid).or_insert((0, 0, 0, 0, 0));
            e.0 += imp;
            e.1 += reach;
            e.2 += engagement;
            e.3 = e.3.max(followers);
        }
    }

    // Add native short-link clicks across the workspace (only for unrestricted workspace members)
    let short_clicks = if ctx.customer_ids.is_none() {
        services
            .db
            .query_one(
                "SELECT COALESCE(SUM(clicks), 0) AS c FROM short_links WHERE organization_id = ?",
                &[DbValue::from(ctx.org_id.clone())],
            )
            .await?
            .and_then(|r| r.get_i64("c"))
            .unwrap_or(0)
    } else {
        0
    };
    total_clicks += short_clicks;

    // Count published posts in period + compute posting activity heatmap (day_of_week x hour)
    let since_ts = unix_to_rfc3339(services.now_unix() - days * 86_400);
    let mut pub_sql = String::from(
        "SELECT p.id, p.content, p.title, p.published_at, p.release_url, \
                i.provider_id, i.customer_id AS channel_customer_id, \
                COALESCE(i.custom_name, i.name) AS channel_name \
         FROM posts p JOIN integrations i ON i.id = p.integration_id \
         WHERE p.organization_id = ? AND p.state = 'PUBLISHED' AND p.published_at >= ? AND p.deleted_at IS NULL",
    );
    let mut pub_params = vec![DbValue::from(ctx.org_id.clone()), DbValue::from(since_ts)];
    if let Some(ref iid) = integration_filter {
        pub_sql.push_str(" AND p.integration_id = ?");
        pub_params.push(DbValue::from(iid.clone()));
    }
    pub_sql.push_str(" ORDER BY p.published_at DESC LIMIT 200");
    let raw_pub_rows = services.db.query(&pub_sql, &pub_params).await?;
    let pub_rows: Vec<_> = raw_pub_rows
        .into_iter()
        .filter(|r| {
            can_access_customer(
                ctx.customer_ids.as_deref(),
                r.get_str("channel_customer_id").as_deref(),
            )
        })
        .collect();

    let published_count = pub_rows.len();
    let mut heatmap_counts: std::collections::HashMap<(u32, u32), i64> =
        std::collections::HashMap::new();

    for r in &pub_rows {
        if let Some(pid) = r.get_str("provider_id") {
            let e = by_platform.entry(pid).or_insert((0, 0, 0, 0, 0));
            e.4 += 1;
        }
        if let Some(ts) = r.get_str("published_at") {
            if let Ok(dt) = crate::domain::parse_rfc3339_utc(&ts) {
                use chrono::{Datelike, Timelike};
                let dow = dt.weekday().num_days_from_sunday();
                let hour = dt.hour();
                *heatmap_counts.entry((dow, hour)).or_insert(0) += 1;
            }
        }
    }

    let series: Vec<Value> = by_date
        .into_iter()
        .map(
            |(date, (impressions, reach, engagements, followers, clicks))| {
                json!({
                    "date": date,
                    "impressions": impressions,
                    "reach": reach,
                    "engagements": engagements,
                    "engagement": engagements,
                    "followers": followers,
                    "clicks": clicks,
                })
            },
        )
        .collect();

    let by_platform_vec: Vec<Value> = by_platform
        .into_iter()
        .map(
            |(provider_id, (impressions, reach, engagements, followers, posts))| {
                json!({
                    "provider_id": provider_id,
                    "impressions": impressions,
                    "reach": reach,
                    "engagements": engagements,
                    "engagement": engagements,
                    "followers": followers,
                    "posts": posts,
                })
            },
        )
        .collect();

    let top_posts: Vec<Value> = pub_rows
        .into_iter()
        .take(10)
        .map(|r| {
            let pid = r.get_str("id").unwrap_or_default();
            let (imp, eng, clk) = post_metrics.get(&pid).copied().unwrap_or((0, 0, 0));
            json!({
                "post_id": pid,
                "id": pid,
                "provider_id": r.get_str("provider_id"),
                "channel_name": r.get_str("channel_name"),
                "title": r.get_str("title"),
                "content": r.get_str("content").unwrap_or_default().chars().take(160).collect::<String>(),
                "published_at": r.get_str("published_at"),
                "release_url": r.get_str("release_url"),
                "impressions": imp,
                "engagements": eng,
                "clicks": clk,
            })
        })
        .collect();

    let heatmap: Vec<Value> = heatmap_counts
        .into_iter()
        .map(|((day, hour), score)| json!({ "day": day, "hour": hour, "score": score, "count": score }))
        .collect();

    let total_engagement = total_likes + total_comments + total_shares;
    let engagement_rate = if total_impressions > 0 {
        (total_engagement as f64 / total_impressions as f64) * 100.0
    } else {
        0.0
    };

    Ok(ApiResponse::ok(&json!({
        "summary": {
            "days": days,
            "published_posts": published_count,
            "posts_published": published_count,
            "impressions": total_impressions,
            "reach": total_reach,
            "engagements": total_engagement,
            "engagement": total_engagement,
            "likes": total_likes,
            "comments": total_comments,
            "shares": total_shares,
            "clicks": total_clicks,
            "short_link_clicks": short_clicks,
            "followers": total_followers,
            "engagement_rate": (engagement_rate * 100.0).round() / 100.0,
        },
        "series": series,
        "by_platform": by_platform_vec,
        "top_posts": top_posts,
        "heatmap": heatmap,
    })))
}

async fn sync_integration(
    services: &AppServices,
    ctx: &AuthContext,
    integration_id: &str,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_edit_posts() {
        return Err(AppError::Forbidden("Insufficient permissions".into()));
    }
    let integ = services
        .db
        .query_one(
            "SELECT id, customer_id FROM integrations WHERE id = ? AND organization_id = ? AND deleted_at IS NULL",
            &[DbValue::from(integration_id), DbValue::from(ctx.org_id.clone())],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("Integration not found".into()))?;
    ctx.require_customer_access(integ.get_str("customer_id").as_deref())?;

    let synced = process_collect_analytics(services, integration_id, 30).await?;
    Ok(ApiResponse::ok(&json!({ "synced_snapshots": synced })))
}

async fn export_csv(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    let days: i64 = req
        .query
        .get("days")
        .and_then(|s| s.parse().ok())
        .unwrap_or(30)
        .clamp(1, 365);
    let since_date = unix_to_rfc3339(services.now_unix() - days * 86_400)
        .chars()
        .take(10)
        .collect::<String>();

    let rows = services
        .db
        .query(
            "SELECT a.*, i.provider_id, i.customer_id AS channel_customer_id, \
                    COALESCE(i.custom_name, i.name) AS channel_name \
             FROM analytics_snapshots a JOIN integrations i ON i.id = a.integration_id \
             WHERE a.organization_id = ? AND a.snapshot_date >= ? ORDER BY a.snapshot_date DESC",
            &[DbValue::from(ctx.org_id.clone()), DbValue::from(since_date)],
        )
        .await?;

    let csv_rows: Vec<AnalyticsCsvExportRow> = rows
        .into_iter()
        .filter(|r| {
            can_access_customer(
                ctx.customer_ids.as_deref(),
                r.get_str("channel_customer_id").as_deref(),
            )
        })
        .map(|r| AnalyticsCsvExportRow {
            snapshot_date: r.get_str("snapshot_date").unwrap_or_default(),
            integration_id: r.get_str("integration_id").unwrap_or_default(),
            provider_id: r.get_str("provider_id").unwrap_or_default(),
            channel_name: r.get_str("channel_name").unwrap_or_default(),
            impressions: r.get_i64("impressions").unwrap_or(0),
            reach: r.get_i64("reach").unwrap_or(0),
            likes: r.get_i64("likes").unwrap_or(0),
            comments: r.get_i64("comments").unwrap_or(0),
            shares: r.get_i64("shares").unwrap_or(0),
            saves: r.get_i64("saves").unwrap_or(0),
            clicks: r.get_i64("clicks").unwrap_or(0),
            followers: r.get_i64("followers").unwrap_or(0),
            video_views: r.get_i64("video_views").unwrap_or(0),
        })
        .collect();

    let csv = export_analytics_csv(&csv_rows);
    Ok(
        ApiResponse::bytes(200, "text/csv; charset=utf-8", csv.into_bytes()).with_header(
            "content-disposition",
            "attachment; filename=\"postiz-analytics.csv\"",
        ),
    )
}
