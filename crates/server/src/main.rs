//! `postiz-server`: Single-binary self-hosted Rust HTTP server & durable background scheduler.
//!
//! Serves both the `/api/*`, `/public/v1/*`, `/s/*`, `/media/files/*`, `/healthz`, `/readyz`
//! endpoints AND the React SPA static assets from `FRONTEND_DIST_DIR` on the same origin.

mod http_client;
mod sqlite;
mod storage;

use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use postiz_core::api::handle_request;
use postiz_core::crypto::{generate_master_key, parse_master_key};
use postiz_core::jobs::{run_scheduler_tick, AppServices, DbJobQueue};
use postiz_core::ports::{ApiRequest, ApiResponse, AppConfig};
use postiz_core::providers::ProviderRegistry;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::time::{interval, Duration};
use tracing_subscriber::EnvFilter;

fn load_dotenv_if_present() {
    if let Ok(content) = std::fs::read_to_string(".env") {
        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if let Some((k, v)) = trimmed.split_once('=') {
                let key = k.trim();
                let val = v.trim().trim_matches('"').trim_matches('\'');
                if !key.is_empty() && std::env::var_os(key).is_none() {
                    std::env::set_var(key, val);
                }
            }
        }
    }
}

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| default.to_string())
}

fn env_opt(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn resolve_master_key(environment: &str) -> [u8; 32] {
    let is_prod = environment.eq_ignore_ascii_case("production");
    match env_opt("MASTER_KEY") {
        Some(raw) => match parse_master_key(&raw) {
            Ok(key) => key,
            Err(e) => {
                if is_prod {
                    eprintln!("FATAL: Invalid MASTER_KEY in production: {e}");
                    std::process::exit(1);
                }
                tracing::warn!("Invalid MASTER_KEY ({e}); generating ephemeral development key");
                generate_master_key().expect("CSPRNG failure")
            }
        },
        None => {
            if is_prod {
                eprintln!(
                    "FATAL: MASTER_KEY is required in production (generate with: openssl rand -hex 32)"
                );
                std::process::exit(1);
            }
            // Persist a stable local dev key in data/.dev-master-key so restarts keep DB secrets decryptable
            let dev_key_path = Path::new("data/.dev-master-key");
            if let Ok(existing) = std::fs::read_to_string(dev_key_path) {
                if let Ok(key) = parse_master_key(&existing) {
                    tracing::warn!(
                        "MASTER_KEY not set — loaded local development key from data/.dev-master-key (DO NOT use in production)"
                    );
                    return key;
                }
            }
            let key = generate_master_key().expect("CSPRNG failure");
            let _ = std::fs::create_dir_all("data");
            let _ = std::fs::write(dev_key_path, hex::encode(key));
            tracing::warn!(
                "MASTER_KEY not set — generated local development key at data/.dev-master-key (DO NOT use in production)"
            );
            key
        }
    }
}

fn is_api_or_backend_path(path: &str) -> bool {
    path == "/healthz"
        || path == "/readyz"
        || path == "/api/docs"
        || path.starts_with("/api/")
        || path.starts_with("/public/v1")
        || path.starts_with("/s/")
        || path.starts_with("/media/files/")
}

fn content_type_for_path(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "application/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

const MAX_UPLOAD_BODY_BYTES: usize = 105 * 1024 * 1024; // 105 MB for /api/v1/media/upload
const MAX_DEFAULT_BODY_BYTES: usize = 2 * 1024 * 1024; // 2 MB for standard JSON/API routes

fn apply_spa_security_headers(mut resp: ApiResponse, is_html: bool, app_url: &str) -> ApiResponse {
    resp = resp
        .set_header("x-content-type-options", "nosniff")
        .set_header("x-frame-options", "DENY")
        .set_header("referrer-policy", "strict-origin-when-cross-origin")
        .set_header(
            "permissions-policy",
            "camera=(), microphone=(), geolocation=()",
        );
    if is_html {
        resp = resp.set_header(
            "content-security-policy",
            "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; \
             img-src 'self' https: data: blob:; media-src 'self' https: blob:; \
             font-src 'self' data:; connect-src 'self'; frame-ancestors 'none'; \
             base-uri 'self'; form-action 'self'",
        );
    }
    if app_url.starts_with("https://") {
        resp = resp.set_header(
            "strict-transport-security",
            "max-age=31536000; includeSubDomains",
        );
    }
    resp
}

async fn serve_spa_asset(dist_dir: &Path, req_path: &str, app_url: &str) -> Option<ApiResponse> {
    if !dist_dir.exists() {
        return None;
    }

    let trimmed = req_path.trim_start_matches('/');
    // Reject traversal attempts
    if trimmed.contains("..") || trimmed.contains('\\') || trimmed.contains('\0') {
        return None;
    }

    let candidate = if trimmed.is_empty() {
        dist_dir.join("index.html")
    } else {
        dist_dir.join(trimmed)
    };

    let target = if candidate.is_file() {
        candidate
    } else {
        // SPA client-side route fallback -> index.html
        let index = dist_dir.join("index.html");
        if index.is_file() {
            index
        } else {
            return None;
        }
    };

    let bytes = tokio::fs::read(&target).await.ok()?;
    let ct = content_type_for_path(&target);
    let cache = if trimmed.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    let is_html = ct.starts_with("text/html");
    let resp = ApiResponse::bytes(200, ct, bytes).set_header("cache-control", cache);
    Some(apply_spa_security_headers(resp, is_html, app_url))
}

async fn handle_hyper_request(
    req: Request<Incoming>,
    services: Arc<AppServices>,
    frontend_dist: Arc<PathBuf>,
) -> Result<Response<Full<Bytes>>, hyper::Error> {
    let method = req.method().as_str().to_string();
    let uri = req.uri().clone();
    let path = uri.path().to_string();

    // Serve SPA static assets for GET/HEAD non-API routes
    if (method == "GET" || method == "HEAD") && !is_api_or_backend_path(&path) {
        if let Some(mut asset_resp) =
            serve_spa_asset(&frontend_dist, &path, &services.config.app_url).await
        {
            if method == "HEAD" {
                asset_resp.body.clear();
            }
            return Ok(to_hyper_response(asset_resp));
        }
        // Friendly HTML landing fallback if frontend/dist hasn't been built yet
        let fallback = apply_spa_security_headers(
            ApiResponse::html(
                200,
                "<!doctype html><html><body style=\"font-family:sans-serif;padding:2rem;background:#0e0e0e;color:#f5f5f5\">\
                 <h1>postiz-my server is running</h1>\
                 <p>Build the React frontend with <code>cd frontend && npm install && npm run build</code> to serve the web UI here.</p>\
                 <p>API health: <a href=\"/healthz\" style=\"color:#a78bfa\">/healthz</a> | OpenAPI spec: <a href=\"/api/docs\" style=\"color:#a78bfa\">/api/docs</a></p>\
                 </body></html>"
                    .into(),
            ),
            true,
            &services.config.app_url,
        );
        return Ok(to_hyper_response(fallback));
    }

    let mut query = HashMap::new();
    if let Some(q) = uri.query() {
        for (k, v) in url::form_urlencoded::parse(q.as_bytes()) {
            query.insert(k.into_owned(), v.into_owned());
        }
    }

    let mut headers = HashMap::new();
    for (k, v) in req.headers() {
        if let Ok(val) = v.to_str() {
            headers.insert(k.as_str().to_ascii_lowercase(), val.to_string());
        }
    }

    // M-7: Enforce bounded request body read (105 MB for media upload, 2 MB for other routes)
    let max_body = if path == "/api/v1/media/upload" {
        MAX_UPLOAD_BODY_BYTES
    } else {
        MAX_DEFAULT_BODY_BYTES
    };
    let body = match Limited::new(req.into_body(), max_body).collect().await {
        Ok(collected) => collected.to_bytes().to_vec(),
        Err(_) => {
            let err_resp = ApiResponse::json(
                413,
                &serde_json::json!({
                    "error": "PAYLOAD_TOO_LARGE",
                    "message": format!("Request body exceeds maximum allowed size ({} MB)", max_body / (1024 * 1024)),
                }),
            );
            return Ok(to_hyper_response(err_resp));
        }
    };

    let api_req = ApiRequest {
        method,
        path,
        query,
        headers,
        body,
    };

    let api_resp = handle_request(&services, api_req).await;
    Ok(to_hyper_response(api_resp))
}

fn to_hyper_response(resp: ApiResponse) -> Response<Full<Bytes>> {
    let status = StatusCode::from_u16(resp.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut builder = Response::builder().status(status);
    for (k, v) in resp.headers {
        builder = builder.header(k, v);
    }
    builder
        .body(Full::new(Bytes::from(resp.body)))
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::new())))
}

#[tokio::main]
async fn main() {
    load_dotenv_if_present();

    let log_level = env_or("LOG_LEVEL", "info");
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::new(log_level))
        .init();

    let environment = env_or("ENVIRONMENT", "production");
    let host = env_or("HOST", "0.0.0.0");
    let port: u16 = env_or("PORT", "8080").parse().unwrap_or(8080);
    let app_url = env_or("APP_URL", &format!("http://localhost:{port}"));
    let database_url = env_or("DATABASE_URL", "data/postiz.db");
    // H-9: Accept both MEDIA_DIR and STORAGE_DIR, and both FRONTEND_DIST_DIR and STATIC_DIR
    let media_dir = env_opt("MEDIA_DIR")
        .or_else(|| env_opt("STORAGE_DIR"))
        .unwrap_or_else(|| "data/media".into());
    let media_public_url = env_opt("MEDIA_PUBLIC_URL");
    let frontend_dist = PathBuf::from(
        env_opt("FRONTEND_DIST_DIR")
            .or_else(|| env_opt("STATIC_DIR"))
            .unwrap_or_else(|| "frontend/dist".into()),
    );
    let registration_enabled = env_or("REGISTRATION_ENABLED", "true").eq_ignore_ascii_case("true");
    let master_key = resolve_master_key(&environment);

    let env_overrides: HashMap<String, String> = std::env::vars().collect();

    let config = AppConfig {
        app_url: app_url.clone(),
        media_public_url: media_public_url.clone(),
        master_key,
        environment: environment.clone(),
        registration_enabled,
        ai_api_key: env_opt("AI_API_KEY").or_else(|| env_opt("OPENAI_API_KEY")),
        ai_base_url: env_or("AI_BASE_URL", "https://api.openai.com/v1"),
        ai_model: env_or("AI_MODEL", "gpt-4o-mini"),
        resend_api_key: env_opt("RESEND_API_KEY"),
        email_from: env_opt("EMAIL_FROM"),
        env_overrides,
        source_repo_url: env_or("SOURCE_REPO_URL", "https://github.com/leoridwan/postiz-my"),
    };

    let db = Arc::new(
        sqlite::SqliteDatabase::open(&database_url).expect("Failed to open SQLite database"),
    );
    let public_media_base = media_public_url
        .unwrap_or_else(|| format!("{}/media/files", app_url.trim_end_matches('/')));
    let storage = Arc::new(
        storage::LocalFileStorage::new(&media_dir, public_media_base)
            .expect("Failed to initialize local media storage"),
    );
    let http = Arc::new(
        http_client::ReqwestHttpClient::new(!environment.eq_ignore_ascii_case("production"))
            .expect("Failed to initialize HTTP client"),
    );
    let clock = Arc::new(http_client::SystemClock);
    let queue = Arc::new(DbJobQueue {
        db: db.clone(),
        clock: clock.clone(),
    });
    let providers = Arc::new(ProviderRegistry::new());

    let services = Arc::new(AppServices {
        db,
        storage,
        http,
        queue,
        clock,
        config,
        providers,
    });

    // Spawn durable background scheduler loop (every 30 seconds)
    let sched_services = Arc::clone(&services);
    tokio::spawn(async move {
        let mut ticker = interval(Duration::from_secs(30));
        loop {
            ticker.tick().await;
            match run_scheduler_tick(&sched_services).await {
                Ok(report) => {
                    if report.claimed_posts > 0
                        || report.processed_jobs > 0
                        || report.reclaimed_leases > 0
                        || report.refreshed_tokens > 0
                    {
                        tracing::info!(?report, "Scheduler tick completed");
                    }
                }
                Err(e) => {
                    tracing::error!(error = %e, "Scheduler tick error");
                }
            }
        }
    });

    let addr: SocketAddr = format!("{host}:{port}")
        .parse()
        .expect("Invalid HOST:PORT socket address");
    let listener = TcpListener::bind(addr)
        .await
        .expect("Failed to bind TCP listener");
    tracing::info!(
        "postiz-my server listening on http://{addr} (APP_URL={app_url}, env={environment}, db={database_url})"
    );

    let dist_arc = Arc::new(frontend_dist);
    loop {
        let (stream, _) = match listener.accept().await {
            Ok(pair) => pair,
            Err(e) => {
                tracing::error!(error = %e, "Accept failed");
                continue;
            }
        };

        let io = TokioIo::new(stream);
        let svc_clone = Arc::clone(&services);
        let dist_clone = Arc::clone(&dist_arc);

        tokio::spawn(async move {
            let service = service_fn(move |req| {
                handle_hyper_request(req, Arc::clone(&svc_clone), Arc::clone(&dist_clone))
            });
            if let Err(err) = http1::Builder::new().serve_connection(io, service).await {
                tracing::debug!(error = %err, "HTTP connection ended");
            }
        });
    }
}

#[cfg(test)]
mod security_regression_tests {
    use super::*;
    use async_trait::async_trait;
    use postiz_core::ports::{DbValue, HttpClient, HttpRequest, HttpResponse, ObjectStorage};
    use serde_json::{json, Value};
    use std::sync::Mutex;

    struct InMemStorage(Mutex<HashMap<String, (String, Vec<u8>)>>);
    impl InMemStorage {
        fn new() -> Self {
            Self(Mutex::new(HashMap::new()))
        }
    }
    #[async_trait]
    impl ObjectStorage for InMemStorage {
        async fn put(
            &self,
            key: &str,
            content_type: &str,
            bytes: Vec<u8>,
        ) -> Result<(), postiz_core::ports::AppError> {
            self.0
                .lock()
                .unwrap()
                .insert(key.to_string(), (content_type.to_string(), bytes));
            Ok(())
        }
        async fn get(
            &self,
            key: &str,
        ) -> Result<Option<(String, Vec<u8>)>, postiz_core::ports::AppError> {
            Ok(self.0.lock().unwrap().get(key).cloned())
        }
        async fn head_size(&self, key: &str) -> Result<Option<u64>, postiz_core::ports::AppError> {
            Ok(self.0.lock().unwrap().get(key).map(|(_, b)| b.len() as u64))
        }
        async fn get_range(
            &self,
            key: &str,
            start: u64,
            end_inclusive: u64,
        ) -> Result<Vec<u8>, postiz_core::ports::AppError> {
            let map = self.0.lock().unwrap();
            let (_, b) = map.get(key).unwrap();
            let s = start as usize;
            let e = (end_inclusive as usize + 1).min(b.len());
            Ok(b[s..e].to_vec())
        }
        async fn delete(&self, key: &str) -> Result<(), postiz_core::ports::AppError> {
            self.0.lock().unwrap().remove(key);
            Ok(())
        }
        fn public_url(&self, key: &str) -> String {
            format!("https://app.example.com/media/files/{key}")
        }
    }

    struct DummyHttp;
    #[async_trait]
    impl HttpClient for DummyHttp {
        async fn send(
            &self,
            _req: HttpRequest,
        ) -> Result<HttpResponse, postiz_core::ports::AppError> {
            Ok(HttpResponse {
                status: 200,
                headers: HashMap::new(),
                body: b"{}".to_vec(),
            })
        }
    }

    fn build_test_services() -> AppServices {
        // H-9: verify sqlite://:memory:?mode=rwc strips prefix and query params cleanly
        let db = Arc::new(sqlite::SqliteDatabase::open("sqlite://:memory:?mode=rwc").unwrap());
        let storage = Arc::new(InMemStorage::new());
        let http = Arc::new(DummyHttp);
        let clock = Arc::new(http_client::SystemClock);
        let queue = Arc::new(DbJobQueue {
            db: db.clone(),
            clock: clock.clone(),
        });
        let config = AppConfig {
            app_url: "https://app.example.com".into(),
            media_public_url: None,
            master_key: [0x42u8; 32],
            environment: "development".into(),
            registration_enabled: true,
            ai_api_key: None,
            ai_base_url: "https://api.openai.com/v1".into(),
            ai_model: "gpt-4o-mini".into(),
            resend_api_key: None,
            email_from: None,
            env_overrides: HashMap::new(),
            source_repo_url: "https://github.com/leoridwan/postiz-my".into(),
        };
        AppServices {
            db,
            storage,
            http,
            queue,
            clock,
            config,
            providers: Arc::new(ProviderRegistry::new()),
        }
    }

    async fn call_api(
        svc: &AppServices,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> (u16, Value, Vec<(String, String)>) {
        let mut headers = HashMap::new();
        if let Some(t) = token {
            headers.insert("authorization".into(), format!("Bearer {t}"));
        }
        let mut query = HashMap::new();
        let (clean_path, qs) = match path.split_once('?') {
            Some((p, q)) => (p, Some(q)),
            None => (path, None),
        };
        if let Some(q) = qs {
            for (k, v) in url::form_urlencoded::parse(q.as_bytes()) {
                query.insert(k.into_owned(), v.into_owned());
            }
        }
        let req = ApiRequest {
            method: method.into(),
            path: clean_path.into(),
            query,
            headers,
            body: body
                .map(|v| serde_json::to_vec(&v).unwrap())
                .unwrap_or_default(),
        };
        let resp = handle_request(svc, req).await;
        let json_val = serde_json::from_slice(&resp.body).unwrap_or(Value::Null);
        (resp.status, json_val, resp.headers)
    }

    #[tokio::test]
    async fn critical_and_high_security_regressions() {
        let svc = build_test_services();

        // Register Owner A (Org A) and Owner B (Org B)
        let (st, reg_a, _) = call_api(
            &svc,
            "POST",
            "/api/v1/auth/register",
            None,
            Some(
                json!({ "email": "alice@org-a.test", "password": "password123", "name": "Alice" }),
            ),
        )
        .await;
        assert_eq!(st, 201);
        let tok_a = reg_a["token"].as_str().unwrap().to_string();

        let (st, reg_b, _) = call_api(
            &svc,
            "POST",
            "/api/v1/auth/register",
            None,
            Some(json!({ "email": "bob@org-b.test", "password": "password123", "name": "Bob" })),
        )
        .await;
        assert_eq!(st, 201);
        let tok_b = reg_b["token"].as_str().unwrap().to_string();

        // Connect demo channels in Org A and Org B
        let (_, ch_a, _) = call_api(
            &svc,
            "POST",
            "/api/v1/integrations/demo-connect",
            Some(&tok_a),
            Some(json!({ "provider_id": "x" })),
        )
        .await;
        let ch_a_id = ch_a["integration"]["id"].as_str().unwrap().to_string();

        let (_, ch_b, _) = call_api(
            &svc,
            "POST",
            "/api/v1/integrations/demo-connect",
            Some(&tok_b),
            Some(json!({ "provider_id": "x" })),
        )
        .await;
        let ch_b_id = ch_b["integration"]["id"].as_str().unwrap().to_string();

        // C-1: Reject HTML & SVG uploads, and verify sandbox CSP on /media/files/:key
        let (st, _, _) = call_api(
            &svc,
            "POST",
            "/api/v1/media/upload",
            Some(&tok_a),
            Some(json!({
                "filename": "xss.html",
                "mime_type": "text/html",
                "data_base64": "PHNjcmlwdD5hbGVydCgxKTwvc2NyaXB0Pg=="
            })),
        )
        .await;
        assert_eq!(st, 400);

        let (st, _, _) = call_api(
            &svc,
            "POST",
            "/api/v1/media/upload",
            Some(&tok_a),
            Some(json!({
                "filename": "xss.svg",
                "mime_type": "image/svg+xml",
                "data_base64": "PHN2ZyBvbmxvYWQ9YWxlcnQoMSk+PC9zdmc+"
            })),
        )
        .await;
        assert_eq!(st, 400);

        let (st, media_ok, _) = call_api(
            &svc,
            "POST",
            "/api/v1/media/upload",
            Some(&tok_a),
            Some(json!({
                "filename": "photo.png",
                "mime_type": "image/png",
                "data_base64": "iVBORw0KGgo="
            })),
        )
        .await;
        assert_eq!(st, 201);
        let key = media_ok["media"]["storage_key"].as_str().unwrap();
        let (st, _, hdrs) = call_api(&svc, "GET", &format!("/media/files/{key}"), None, None).await;
        assert_eq!(st, 200);
        assert!(hdrs
            .iter()
            .any(|(k, v)| k == "content-security-policy" && v.contains("sandbox")));
        assert!(hdrs
            .iter()
            .any(|(k, v)| k == "x-content-type-options" && v == "nosniff"));

        // C-4: Cross-tenant IDOR in create_plug must fail
        let (st, _, _) = call_api(
            &svc,
            "POST",
            "/api/v1/plugs",
            Some(&tok_a),
            Some(json!({ "integration_id": ch_b_id, "plug_type": "auto_repost", "config": {} })),
        )
        .await;
        assert_eq!(st, 404);

        // C-5: OAuth browser callback redirects to /integrations/callback/:provider_id
        let (st, _, hdrs) = call_api(
            &svc,
            "GET",
            "/api/v1/integrations/callback/x?code=abc&state=xyz",
            None,
            None,
        )
        .await;
        assert_eq!(st, 302);
        let loc = hdrs
            .iter()
            .find(|(k, _)| k == "location")
            .unwrap()
            .1
            .as_str();
        assert_eq!(
            loc,
            "https://app.example.com/integrations/callback/x?code=abc&state=xyz"
        );

        // H-1: OAuth2 connect without state or with forged state must be rejected
        let (st, _, _) = call_api(
            &svc,
            "POST",
            "/api/v1/integrations/connect/x",
            Some(&tok_a),
            Some(json!({ "code": "abc" })),
        )
        .await;
        assert_eq!(st, 400);
        let (st, _, _) = call_api(
            &svc,
            "POST",
            "/api/v1/integrations/connect/x",
            Some(&tok_a),
            Some(json!({ "code": "abc", "state": "forged-state" })),
        )
        .await;
        assert_eq!(st, 401);

        // C-6: Short links returns `link` and `links`
        let (st, sl_create, _) = call_api(
            &svc,
            "POST",
            "/api/v1/short-links",
            Some(&tok_a),
            Some(json!({ "target_url": "https://example.com/product" })),
        )
        .await;
        assert_eq!(st, 201);
        assert!(sl_create["link"]["code"].is_string());
        let (st, sl_list, _) =
            call_api(&svc, "GET", "/api/v1/short-links", Some(&tok_a), None).await;
        assert_eq!(st, 200);
        assert_eq!(sl_list["links"].as_array().unwrap().len(), 1);

        // H-8: Creating post with short_link: true succeeds without FK constraint violation
        let (st, post1_res, _) = call_api(
            &svc,
            "POST",
            "/api/v1/posts",
            Some(&tok_a),
            Some(json!({
                "mode": "approval",
                "short_link": true,
                "posts": [{ "integration_id": ch_a_id, "content": "Visit https://example.com/launch today!" }]
            })),
        )
        .await;
        assert_eq!(st, 201);
        let post1_id = post1_res["posts"][0]["id"].as_str().unwrap().to_string();
        assert!(post1_res["posts"][0]["content"]
            .as_str()
            .unwrap()
            .contains("https://app.example.com/s/"));

        // Create a second post in Org A for C-2 review link scope escape test
        let (_, post2_res, _) = call_api(
            &svc,
            "POST",
            "/api/v1/posts",
            Some(&tok_a),
            Some(json!({
                "mode": "approval",
                "posts": [{ "integration_id": ch_a_id, "content": "Private draft 2" }]
            })),
        )
        .await;
        let post2_id = post2_res["posts"][0]["id"].as_str().unwrap().to_string();

        // C-2: Review link scoped to post1 must block decisions & comments on post2
        let (st, rl_res, _) = call_api(
            &svc,
            "POST",
            "/api/v1/review-links",
            Some(&tok_a),
            Some(json!({ "scope_type": "post", "target_id": post1_id })),
        )
        .await;
        assert_eq!(st, 201);
        let rl_tok = rl_res["token"].as_str().unwrap().to_string();

        let (st, _, _) = call_api(
            &svc,
            "POST",
            &format!("/api/v1/public/review/{rl_tok}/decision"),
            None,
            Some(json!({ "post_id": post2_id, "decision": "approve", "display_name": "Evil" })),
        )
        .await;
        assert_eq!(st, 403);

        let (st, _, _) = call_api(
            &svc,
            "POST",
            &format!("/api/v1/public/review/{rl_tok}/comment"),
            None,
            Some(json!({ "post_id": post2_id, "display_name": "Evil", "content": "Hi" })),
        )
        .await;
        assert_eq!(st, 403);

        // Mark post1 PUBLISHED and verify M-4 & C-2 reject edits and review decisions
        svc.db
            .execute(
                "UPDATE posts SET state = 'PUBLISHED' WHERE id = ?",
                &[DbValue::from(post1_id.clone())],
            )
            .await
            .unwrap();
        let (st, _, _) = call_api(
            &svc,
            "PUT",
            &format!("/api/v1/posts/{post1_id}"),
            Some(&tok_a),
            Some(json!({ "state": "QUEUE" })),
        )
        .await;
        assert_eq!(st, 409);
        let (st, _, _) = call_api(
            &svc,
            "POST",
            &format!("/api/v1/public/review/{rl_tok}/decision"),
            None,
            Some(json!({ "post_id": post1_id, "decision": "approve", "display_name": "Client" })),
        )
        .await;
        assert_eq!(st, 409);

        // H-3: forgot does NOT expose reset_token_dev by default, and password reset token cannot replay
        let (st, forgot_res, _) = call_api(
            &svc,
            "POST",
            "/api/v1/auth/forgot",
            None,
            Some(json!({ "email": "alice@org-a.test" })),
        )
        .await;
        assert_eq!(st, 200);
        assert!(forgot_res.get("reset_token_dev").is_none());

        // Mint reset token directly (simulating email delivery) and verify single-use
        let user_row = svc
            .db
            .query_one(
                "SELECT id, password_hash FROM users WHERE email = 'alice@org-a.test'",
                &[],
            )
            .await
            .unwrap()
            .unwrap();
        let pwh =
            postiz_core::crypto::sha256_hex(user_row.get_str("password_hash").unwrap().as_bytes())
                [..16]
                .to_string();
        let reset_tok = postiz_core::crypto::sign_token(
            &svc.config.master_key,
            postiz_core::crypto::DOMAIN_PASSWORD_RESET,
            &json!({ "sub": user_row.req_str("id").unwrap(), "pwh": pwh }),
            1800,
            svc.now_unix(),
        )
        .unwrap();
        let (st, _, _) = call_api(
            &svc,
            "POST",
            "/api/v1/auth/reset",
            None,
            Some(json!({ "token": reset_tok, "new_password": "newpassword123" })),
        )
        .await;
        assert_eq!(st, 200);
        // Replay MUST fail immediately!
        let (st, _, _) = call_api(
            &svc,
            "POST",
            "/api/v1/auth/reset",
            None,
            Some(json!({ "token": reset_tok, "new_password": "anotherpassword123" })),
        )
        .await;
        assert_eq!(st, 401);

        // H-4: Invite email mismatch rejected & single-use atomic accept
        // Re-login Alice after password reset
        let (_, login_a, _) = call_api(
            &svc,
            "POST",
            "/api/v1/auth/login",
            None,
            Some(json!({ "email": "alice@org-a.test", "password": "newpassword123" })),
        )
        .await;
        let tok_a = login_a["token"].as_str().unwrap().to_string();

        let (st, inv_res, _) = call_api(
            &svc,
            "POST",
            "/api/v1/orgs/team/invite",
            Some(&tok_a),
            Some(json!({ "email": "carol@org-c.test", "role": "CONTRIBUTOR" })),
        )
        .await;
        assert_eq!(st, 201);
        let inv_tok = inv_res["invite_token"].as_str().unwrap().to_string();

        // Bob tries to steal Carol's invite -> 403 Forbidden
        let (st, _, _) = call_api(
            &svc,
            "POST",
            "/api/v1/orgs/team/accept",
            Some(&tok_b),
            Some(json!({ "token": inv_tok })),
        )
        .await;
        assert_eq!(st, 403);

        // Carol registers & accepts -> 200 OK; second accept -> 404/409
        let (_, reg_c, _) = call_api(
            &svc,
            "POST",
            "/api/v1/auth/register",
            None,
            Some(
                json!({ "email": "carol@org-c.test", "password": "password123", "name": "Carol" }),
            ),
        )
        .await;
        let tok_c = reg_c["token"].as_str().unwrap().to_string();
        let (st, _, _) = call_api(
            &svc,
            "POST",
            "/api/v1/orgs/team/accept",
            Some(&tok_c),
            Some(json!({ "token": inv_tok })),
        )
        .await;
        assert_eq!(st, 200);

        // H-7: Carol (CONTRIBUTOR in Org A) cannot bypass approval via per-row CSV state=QUEUE
        let org_a_id = reg_a["org"]["id"].as_str().unwrap().to_string();
        let mut csv_headers = HashMap::new();
        csv_headers.insert("authorization".into(), format!("Bearer {tok_c}"));
        csv_headers.insert("x-org-id".into(), org_a_id);
        let csv_req = ApiRequest {
            method: "POST".into(),
            path: "/api/v1/posts/bulk-csv/import".into(),
            query: HashMap::new(),
            headers: csv_headers,
            body: serde_json::to_vec(&json!({
                "csv_text": "content,state\nSneaky post,QUEUE",
                "timezone_name": "UTC",
                "default_integration_ids": [ch_a_id],
                "target_state": "DRAFT"
            }))
            .unwrap(),
        };
        let csv_resp = handle_request(&svc, csv_req).await;
        assert_eq!(csv_resp.status, 403);

        // H-12: Partial PUT on evergreen queue succeeds and returns { queue }
        let (st, eg_res, _) = call_api(
            &svc,
            "POST",
            "/api/v1/evergreen",
            Some(&tok_a),
            Some(json!({ "name": "Tips", "schedule_slots": [{"time": 540}] })),
        )
        .await;
        assert_eq!(st, 201);
        let eg_id = eg_res["queue"]["id"].as_str().unwrap();
        let (st, eg_upd, _) = call_api(
            &svc,
            "PUT",
            &format!("/api/v1/evergreen/{eg_id}"),
            Some(&tok_a),
            Some(json!({ "paused": true })),
        )
        .await;
        assert_eq!(st, 200);
        assert_eq!(eg_upd["queue"]["paused"], json!(true));
    }

    #[tokio::test]
    async fn public_api_direct_upload_and_schedule_tests() {
        let mut svc = build_test_services();
        let tmp_uploads = std::env::temp_dir().join(format!("postiz_upload_test_{}", svc.new_id()));
        let storage = Arc::new(
            storage::LocalFileStorage::new(tmp_uploads.clone(), "https://app.example.com".into())
                .unwrap(),
        );
        svc.storage = storage;

        // Register Org A and Org B, connect a channel in Org A, and mint Public API keys.
        let (st, reg_a, _) = call_api(
            &svc,
            "POST",
            "/api/v1/auth/register",
            None,
            Some(json!({ "email": "up-a@test.local", "password": "password123", "name": "Uploader A" })),
        )
        .await;
        assert_eq!(st, 201);
        let tok_a = reg_a["token"].as_str().unwrap().to_string();

        let (st, reg_b, _) = call_api(
            &svc,
            "POST",
            "/api/v1/auth/register",
            None,
            Some(json!({ "email": "up-b@test.local", "password": "password123", "name": "Uploader B" })),
        )
        .await;
        assert_eq!(st, 201);
        let tok_b = reg_b["token"].as_str().unwrap().to_string();

        let (st, ch_a, _) = call_api(
            &svc,
            "POST",
            "/api/v1/integrations/demo-connect",
            Some(&tok_a),
            Some(json!({ "provider_id": "youtube" })),
        )
        .await;
        assert_eq!(st, 201);
        let ch_a_id = ch_a["integration"]["id"].as_str().unwrap().to_string();

        let (st, key_a_res, _) = call_api(
            &svc,
            "POST",
            "/api/v1/orgs/api-key/rotate",
            Some(&tok_a),
            None,
        )
        .await;
        assert_eq!(st, 200);
        let api_key_a = key_a_res["api_key"].as_str().unwrap().to_string();

        let (st, key_b_res, _) = call_api(
            &svc,
            "POST",
            "/api/v1/orgs/api-key/rotate",
            Some(&tok_b),
            None,
        )
        .await;
        assert_eq!(st, 200);
        let api_key_b = key_b_res["api_key"].as_str().unwrap().to_string();

        // 1. Unauthenticated call to /public/v1/upload-and-schedule must be rejected with 401
        let unauth_resp = handle_request(
            &svc,
            ApiRequest {
                method: "POST".into(),
                path: "/public/v1/upload-and-schedule".into(),
                query: HashMap::new(),
                headers: HashMap::new(),
                body: Vec::new(),
            },
        )
        .await;
        assert_eq!(unauth_resp.status, 401);

        // Minimal valid ISO-BMFF MP4 header (`ftypisom`) + payload bytes
        let mut fake_mp4 = b"\x00\x00\x00\x18ftypisom\x00\x00\x02\x00isomiso2mp41".to_vec();
        fake_mp4.extend_from_slice(&[0xAB; 64]);

        // 2. Spoofed HTML with video/mp4 Content-Type must be rejected by magic-byte check
        let mut bad_hdrs = HashMap::new();
        bad_hdrs.insert("authorization".into(), format!("Bearer {api_key_a}"));
        bad_hdrs.insert("content-type".into(), "video/mp4".into());
        bad_hdrs.insert("x-filename".into(), "evil.mp4".into());
        let bad_resp = handle_request(
            &svc,
            ApiRequest {
                method: "POST".into(),
                path: "/public/v1/upload".into(),
                query: HashMap::new(),
                headers: bad_hdrs,
                body: b"<html><script>alert(1)</script></html>".to_vec(),
            },
        )
        .await;
        assert_eq!(bad_resp.status, 400);

        // 3. Raw binary direct upload via /public/v1/upload
        let mut raw_hdrs = HashMap::new();
        raw_hdrs.insert("x-api-key".into(), api_key_a.clone());
        raw_hdrs.insert("content-type".into(), "video/mp4".into());
        let mut raw_q = HashMap::new();
        raw_q.insert("filename".into(), "clip.mp4".into());
        let raw_resp = handle_request(
            &svc,
            ApiRequest {
                method: "POST".into(),
                path: "/public/v1/upload".into(),
                query: raw_q,
                headers: raw_hdrs,
                body: fake_mp4.clone(),
            },
        )
        .await;
        assert_eq!(raw_resp.status, 201);
        let raw_json: Value = serde_json::from_slice(&raw_resp.body).unwrap();
        assert!(raw_json["id"].is_string());
        let raw_key = raw_json["media"]["storage_key"].as_str().unwrap();
        let dl_resp = handle_request(
            &svc,
            ApiRequest {
                method: "GET".into(),
                path: format!("/media/files/{raw_key}"),
                query: HashMap::new(),
                headers: HashMap::new(),
                body: Vec::new(),
            },
        )
        .await;
        assert_eq!(dl_resp.status, 200);
        assert_eq!(dl_resp.body, fake_mp4);

        // 4. One-shot multipart/form-data upload + auto-schedule (`integration_ids=all`, auto slot)
        let boundary = "----PostizTestBoundary7MA4YWxkTrZu0gW";
        let mut mp_body = Vec::new();
        mp_body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"content\"\r\n\r\nAuto-scheduled video caption!\r\n"
            )
            .as_bytes(),
        );
        mp_body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"integration_ids\"\r\n\r\nall\r\n"
            )
            .as_bytes(),
        );
        mp_body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"mode\"\r\n\r\nschedule\r\n"
            )
            .as_bytes(),
        );
        mp_body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"short.mp4\"\r\nContent-Type: video/mp4\r\n\r\n"
            )
            .as_bytes(),
        );
        mp_body.extend_from_slice(&fake_mp4);
        mp_body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

        let mut mp_hdrs = HashMap::new();
        mp_hdrs.insert("authorization".into(), format!("Bearer {api_key_a}"));
        mp_hdrs.insert(
            "content-type".into(),
            format!("multipart/form-data; boundary={boundary}"),
        );
        let sched_resp = handle_request(
            &svc,
            ApiRequest {
                method: "POST".into(),
                path: "/public/v1/upload-and-schedule".into(),
                query: HashMap::new(),
                headers: mp_hdrs,
                body: mp_body,
            },
        )
        .await;
        assert_eq!(
            sched_resp.status,
            201,
            "upload-and-schedule failed: {}",
            String::from_utf8_lossy(&sched_resp.body)
        );
        let sched_json: Value = serde_json::from_slice(&sched_resp.body).unwrap();
        assert!(sched_json["media"]["id"].is_string());
        let posts = sched_json["posts"].as_array().unwrap();
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0]["state"], json!("QUEUE"));
        assert_eq!(posts[0]["integration_id"], json!(ch_a_id));
        assert!(posts[0]["publish_at"].as_str().unwrap().contains('T'));

        // 5. 3-step chunked multipart upload + cross-tenant isolation + complete with auto-schedule
        let mut init_hdrs = HashMap::new();
        init_hdrs.insert("authorization".into(), format!("Bearer {api_key_a}"));
        let init_resp = handle_request(
            &svc,
            ApiRequest {
                method: "POST".into(),
                path: "/public/v1/media/multipart/init".into(),
                query: HashMap::new(),
                headers: init_hdrs,
                body: serde_json::to_vec(&json!({
                    "filename": "big-video.mp4",
                    "content_type": "video/mp4"
                }))
                .unwrap(),
            },
        )
        .await;
        assert_eq!(init_resp.status, 201);
        let init_json: Value = serde_json::from_slice(&init_resp.body).unwrap();
        let upload_id = init_json["upload_id"].as_str().unwrap().to_string();

        // Org B must NOT be allowed to upload parts to Org A's upload_id
        let mut cross_hdrs = HashMap::new();
        cross_hdrs.insert("authorization".into(), format!("Bearer {api_key_b}"));
        let cross_resp = handle_request(
            &svc,
            ApiRequest {
                method: "PUT".into(),
                path: format!("/public/v1/media/multipart/{upload_id}/part/1"),
                query: HashMap::new(),
                headers: cross_hdrs,
                body: fake_mp4.clone(),
            },
        )
        .await;
        assert_eq!(cross_resp.status, 404);

        // Org A uploads Part 1 and Part 2
        let part2 = vec![0xCDu8; 48];
        let mut p1_hdrs = HashMap::new();
        p1_hdrs.insert("authorization".into(), format!("Bearer {api_key_a}"));
        let p1_resp = handle_request(
            &svc,
            ApiRequest {
                method: "PUT".into(),
                path: format!("/public/v1/media/multipart/{upload_id}/part/1"),
                query: HashMap::new(),
                headers: p1_hdrs,
                body: fake_mp4.clone(),
            },
        )
        .await;
        assert_eq!(p1_resp.status, 200);
        let p1_json: Value = serde_json::from_slice(&p1_resp.body).unwrap();

        let mut p2_hdrs = HashMap::new();
        p2_hdrs.insert("authorization".into(), format!("Bearer {api_key_a}"));
        let p2_resp = handle_request(
            &svc,
            ApiRequest {
                method: "PUT".into(),
                path: format!("/public/v1/media/multipart/{upload_id}/part/2"),
                query: HashMap::new(),
                headers: p2_hdrs,
                body: part2.clone(),
            },
        )
        .await;
        assert_eq!(p2_resp.status, 200);
        let p2_json: Value = serde_json::from_slice(&p2_resp.body).unwrap();

        // Complete multipart upload and auto-schedule in one call
        let mut comp_hdrs = HashMap::new();
        comp_hdrs.insert("authorization".into(), format!("Bearer {api_key_a}"));
        let comp_resp = handle_request(
            &svc,
            ApiRequest {
                method: "POST".into(),
                path: format!("/public/v1/media/multipart/{upload_id}/complete"),
                query: HashMap::new(),
                headers: comp_hdrs,
                body: serde_json::to_vec(&json!({
                    "parts": [
                        { "part_number": 1, "etag": p1_json["etag"] },
                        { "part_number": 2, "etag": p2_json["etag"] }
                    ],
                    "schedule": {
                        "integration_ids": ["all"],
                        "content": "Chunked 4K video ready!",
                        "mode": "schedule"
                    }
                }))
                .unwrap(),
            },
        )
        .await;
        assert_eq!(
            comp_resp.status,
            200,
            "multipart complete failed: {}",
            String::from_utf8_lossy(&comp_resp.body)
        );
        let comp_json: Value = serde_json::from_slice(&comp_resp.body).unwrap();
        let assembled_key = comp_json["media"]["storage_key"].as_str().unwrap();
        assert_eq!(comp_json["scheduled"]["posts"].as_array().unwrap().len(), 1);
        assert_eq!(comp_json["scheduled"]["posts"][0]["state"], json!("QUEUE"));

        // Verify downloaded assembled bytes equal part1 || part2
        let dl_assembled = handle_request(
            &svc,
            ApiRequest {
                method: "GET".into(),
                path: format!("/media/files/{assembled_key}"),
                query: HashMap::new(),
                headers: HashMap::new(),
                body: Vec::new(),
            },
        )
        .await;
        assert_eq!(dl_assembled.status, 200);
        let mut expected_assembled = fake_mp4.clone();
        expected_assembled.extend_from_slice(&part2);
        assert_eq!(dl_assembled.body, expected_assembled);

        let _ = std::fs::remove_dir_all(&tmp_uploads);
    }
}
