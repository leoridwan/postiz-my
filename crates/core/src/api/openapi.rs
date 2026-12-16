//! OpenAPI 3.1 JSON specification served at `GET /api/docs`.

use crate::jobs::AppServices;
use crate::ports::ApiResponse;
use serde_json::{json, Map, Value};

pub fn openapi_spec_response(services: &AppServices) -> ApiResponse {
    let mut paths = Map::new();
    let entries: &[(&str, &str, &str)] = &[
        ("/healthz", "get", "Health & AGPL-3.0 metadata"),
        ("/readyz", "get", "Database readiness probe"),
        (
            "/api/v1/auth/status",
            "get",
            "Registration & instance status",
        ),
        (
            "/api/v1/auth/register",
            "post",
            "Register user & default workspace",
        ),
        (
            "/api/v1/auth/login",
            "post",
            "Sign in with email & password",
        ),
        ("/api/v1/auth/logout", "post", "Clear session cookie"),
        (
            "/api/v1/auth/forgot",
            "post",
            "Request domain-separated password reset token",
        ),
        (
            "/api/v1/auth/reset",
            "post",
            "Reset password & revoke old sessions",
        ),
        (
            "/api/v1/user/me",
            "get",
            "Current user, active workspace, role, unread count, streak",
        ),
        (
            "/api/v1/user/profile",
            "put",
            "Update user profile and timezone",
        ),
        (
            "/api/v1/user/password",
            "put",
            "Change password and revoke older sessions",
        ),
        ("/api/v1/orgs", "post", "Create workspace"),
        (
            "/api/v1/orgs/current",
            "put",
            "Update active workspace settings",
        ),
        (
            "/api/v1/orgs/api-key/rotate",
            "post",
            "Generate/rotate Public API v1 key (ADMIN+)",
        ),
        (
            "/api/v1/orgs/team",
            "get",
            "List organization members & pending invitations",
        ),
        (
            "/api/v1/orgs/team/invite",
            "post",
            "Invite team member (ADMIN+)",
        ),
        (
            "/api/v1/orgs/team/accept",
            "post",
            "Accept workspace invitation",
        ),
        (
            "/api/v1/providers",
            "get",
            "List all 22+ social provider capabilities & config status",
        ),
        (
            "/api/v1/providers/configs",
            "get",
            "List encrypted provider credential summaries (ADMIN+)",
        ),
        (
            "/api/v1/providers/configs/{provider_id}",
            "put",
            "Upsert encrypted provider credentials (ADMIN+)",
        ),
        (
            "/api/v1/providers/configs/{provider_id}/test",
            "post",
            "Validate provider credentials (ADMIN+)",
        ),
        ("/api/v1/customers", "get", "List agency clients"),
        (
            "/api/v1/integrations",
            "get",
            "List connected social channels (never returns tokens)",
        ),
        (
            "/api/v1/integrations/auth-url/{provider_id}",
            "get",
            "Generate OAuth2/PKCE authorization URL",
        ),
        (
            "/api/v1/integrations/connect/{provider_id}",
            "post",
            "Complete OAuth or API-key channel connection",
        ),
        (
            "/api/v1/integrations/demo-connect",
            "post",
            "Connect clearly labeled sandbox demo channel",
        ),
        ("/api/v1/posts", "get", "List posts with filters"),
        (
            "/api/v1/posts",
            "post",
            "Create/schedule/publish multi-channel posts & threads",
        ),
        (
            "/api/v1/posts/calendar",
            "get",
            "Lightweight sub-50ms calendar projection",
        ),
        (
            "/api/v1/posts/find-slot",
            "get",
            "Calculate next open posting slot for channel",
        ),
        (
            "/api/v1/posts/validate",
            "post",
            "Pre-flight capability & media validation",
        ),
        (
            "/api/v1/posts/bulk-csv/preview",
            "post",
            "Parse & validate bulk CSV upload",
        ),
        (
            "/api/v1/posts/bulk-csv/import",
            "post",
            "Import validated bulk CSV posts",
        ),
        ("/api/v1/posts/export", "get", "Export posts as CSV or JSON"),
        (
            "/api/v1/posts/{id}/publish-now",
            "post",
            "Immediately publish a post via two-phase engine",
        ),
        (
            "/api/v1/posts/{id}/retry",
            "post",
            "Retry failed or unconfirmed post",
        ),
        (
            "/api/v1/posts/{id}/approve",
            "post",
            "Approve post (APPROVER+)",
        ),
        (
            "/api/v1/posts/{id}/request-changes",
            "post",
            "Request edits on post (APPROVER+)",
        ),
        (
            "/api/v1/review-links",
            "get",
            "List external client review links",
        ),
        (
            "/api/v1/review-links",
            "post",
            "Create external client review link",
        ),
        (
            "/api/v1/public/review/{token}",
            "get",
            "Public client review portal view",
        ),
        ("/api/v1/media", "get", "List media library items & folders"),
        (
            "/api/v1/media/upload",
            "post",
            "Upload media via multipart/form-data, raw binary body, or JSON base64",
        ),
        (
            "/api/v1/media/upload-and-schedule",
            "post",
            "Upload media/video and immediately schedule/publish in one call",
        ),
        (
            "/api/v1/media/multipart/init",
            "post",
            "Start chunked multipart upload for large videos (50-500+ MiB)",
        ),
        (
            "/api/v1/media/multipart/{upload_id}/part/{part_number}",
            "put",
            "Upload one binary chunk of a multipart video upload",
        ),
        (
            "/api/v1/media/multipart/{upload_id}/complete",
            "post",
            "Assemble multipart video upload and optionally auto-schedule",
        ),
        (
            "/api/v1/media/multipart/{upload_id}",
            "delete",
            "Abort an in-progress multipart upload",
        ),
        (
            "/api/v1/media/from-url",
            "post",
            "Import remote media with SSRF validation",
        ),
        (
            "/api/v1/analytics/overview",
            "get",
            "Cross-platform analytics overview & heatmap",
        ),
        (
            "/api/v1/analytics/sync/{integration_id}",
            "post",
            "Sync platform analytics into snapshots",
        ),
        ("/api/v1/analytics/export", "get", "Export analytics CSV"),
        ("/api/v1/webhooks", "get", "List outbound HMAC webhooks"),
        ("/api/v1/webhooks", "post", "Create outbound webhook"),
        ("/api/v1/autoposts", "get", "List RSS/Atom AutoPosts"),
        ("/api/v1/autoposts", "post", "Create RSS AutoPost"),
        (
            "/api/v1/automations",
            "get",
            "List comment-to-DM automations",
        ),
        ("/api/v1/plugs", "get", "List engagement plugs"),
        (
            "/api/v1/ai/generate",
            "post",
            "Generate social copy variants via OpenAI-compatible API",
        ),
        (
            "/api/v1/ai/conversations",
            "get",
            "List Copilot conversations",
        ),
        (
            "/api/v1/admin/overview",
            "get",
            "Ops inspector: stats, attempts, jobs, audit logs",
        ),
        (
            "/api/v1/admin/scheduler/tick",
            "post",
            "Manually run one scheduler tick (ADMIN+)",
        ),
        ("/public/v1/me", "get", "Public API v1 workspace info"),
        (
            "/public/v1/integrations",
            "get",
            "Public API v1 connected channels",
        ),
        ("/public/v1/posts", "get", "Public API v1 list posts"),
        (
            "/public/v1/posts",
            "post",
            "Public API v1 create/schedule post",
        ),
        ("/public/v1/media", "get", "Public API v1 list media"),
        (
            "/public/v1/upload",
            "post",
            "Public API v1 direct media/video upload (multipart/form-data, raw binary, or JSON base64)",
        ),
        (
            "/public/v1/media/upload",
            "post",
            "Public API v1 direct media/video upload (alias of /public/v1/upload)",
        ),
        (
            "/public/v1/upload-and-schedule",
            "post",
            "Public API v1 one-shot video/media upload + automatic scheduling or publishing",
        ),
        (
            "/public/v1/media/upload-and-schedule",
            "post",
            "Public API v1 one-shot upload + schedule (alias)",
        ),
        (
            "/public/v1/media/multipart/init",
            "post",
            "Public API v1 initialize chunked multipart upload for large videos (50-500+ MiB)",
        ),
        (
            "/public/v1/media/multipart/{upload_id}/part/{part_number}",
            "put",
            "Public API v1 upload a binary chunk (1..10000) for a multipart upload",
        ),
        (
            "/public/v1/media/multipart/{upload_id}/complete",
            "post",
            "Public API v1 complete multipart upload and optionally schedule across channels",
        ),
        (
            "/public/v1/media/multipart/{upload_id}",
            "delete",
            "Public API v1 abort an in-progress multipart upload",
        ),
        (
            "/public/v1/find-slot",
            "get",
            "Public API v1 find next open posting slot",
        ),
        (
            "/public/v1/posts/{id}/publish-now",
            "post",
            "Public API v1 immediately publish an existing post",
        ),
        (
            "/public/v1/analytics/overview",
            "get",
            "Public API v1 analytics overview",
        ),
    ];

    for (path, method, summary) in entries {
        let entry = paths
            .entry((*path).to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        if let Value::Object(ref mut methods) = entry {
            methods.insert((*method).to_string(), json!({ "summary": summary }));
        }
    }

    let spec = json!({
        "openapi": "3.1.0",
        "info": {
            "title": "postiz-my API",
            "version": env!("CARGO_PKG_VERSION"),
            "license": {
                "name": "AGPL-3.0-only",
                "url": "https://www.gnu.org/licenses/agpl-3.0.en.html"
            },
            "description": "Self-hosted & Cloudflare Workers Rust social media scheduling platform API."
        },
        "servers": [
            { "url": services.config.app_url }
        ],
        "components": {
            "securitySchemes": {
                "bearerAuth": { "type": "http", "scheme": "bearer", "bearerFormat": "JWT" },
                "sessionCookie": { "type": "apiKey", "in": "cookie", "name": "postiz_session" },
                "apiKeyAuth": { "type": "apiKey", "in": "header", "name": "X-API-Key" }
            }
        },
        "paths": Value::Object(paths)
    });

    ApiResponse::ok(&spec)
}
