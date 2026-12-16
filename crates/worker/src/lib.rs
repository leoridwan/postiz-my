//! `postiz-worker`: Cloudflare Workers edge entrypoint for `postiz-my`.
//!
//! Adapters over:
//! - Cloudflare D1 (`env.d1("DB")`)
//! - Cloudflare R2 (`env.bucket("MEDIA_BUCKET")`)
//! - Cloudflare Fetch API (`worker::Fetch`)
//! - Cloudflare Queues (`env.queue("PUBLISH_QUEUE")`, with automatic DB fallback on Workers Free)
//! - Workers Static Assets (`env.assets("ASSETS")`) for same-origin React SPA serving

use async_trait::async_trait;
use postiz_core::api::handle_request;
use postiz_core::crypto::{generate_opaque_token, parse_master_key};
use postiz_core::jobs::{dispatch_queue_message, run_scheduler_tick, AppServices, DbJobQueue};
use postiz_core::ports::{
    ApiRequest, ApiResponse, AppConfig, AppError, Clock, Database, DbRow, DbValue, HttpBody,
    HttpClient, HttpMethod, HttpRequest, HttpResponse, JobQueue, ObjectStorage, QueueMessage,
    UploadedPartInfo,
};
use postiz_core::providers::ProviderRegistry;
use postiz_core::security::{validate_outbound_url, validate_storage_key};
use serde_json::Value as JsonValue;
use std::collections::HashMap;
use std::sync::Arc;
use wasm_bindgen::JsValue;
use worker::*;

/// Single-threaded Wasm wrapper allowing `worker::*` JS handles to satisfy
/// `postiz-core`'s `Send + Sync` trait bounds (sound because wasm32 is single-threaded).
struct WasmCell<T>(T);
unsafe impl<T> Send for WasmCell<T> {}
unsafe impl<T> Sync for WasmCell<T> {}

// =============================================================================
// Cloudflare D1 Database Adapter
// =============================================================================

struct D1DatabaseAdapter {
    db: WasmCell<D1Database>,
}

fn db_value_to_js(v: &DbValue) -> JsValue {
    match v {
        DbValue::Null => JsValue::NULL,
        DbValue::Int(i) => JsValue::from_f64(*i as f64),
        DbValue::Float(f) => JsValue::from_f64(*f),
        DbValue::Text(s) => JsValue::from_str(s),
        DbValue::Blob(bytes) => {
            let arr = js_sys::Uint8Array::from(bytes.as_slice());
            arr.into()
        }
    }
}

#[async_trait(?Send)]
impl Database for D1DatabaseAdapter {
    async fn query(
        &self,
        sql: &str,
        params: &[DbValue],
    ) -> std::result::Result<Vec<DbRow>, AppError> {
        let js_params: Vec<JsValue> = params.iter().map(db_value_to_js).collect();
        let stmt = self
            .db
            .0
            .prepare(sql)
            .bind(&js_params)
            .map_err(|e| AppError::Database(format!("D1 bind failed: {e}")))?;

        let result = stmt
            .all()
            .await
            .map_err(|e| AppError::Database(format!("D1 query failed: {e}")))?;

        let raw_rows: Vec<JsonValue> = result
            .results()
            .map_err(|e| AppError::Database(format!("D1 results decode failed: {e}")))?;

        let mut rows = Vec::with_capacity(raw_rows.len());
        for val in raw_rows {
            if let JsonValue::Object(map) = val {
                rows.push(DbRow {
                    cols: map.into_iter().collect(),
                });
            }
        }
        Ok(rows)
    }

    async fn execute(&self, sql: &str, params: &[DbValue]) -> std::result::Result<u64, AppError> {
        let js_params: Vec<JsValue> = params.iter().map(db_value_to_js).collect();
        let stmt = self
            .db
            .0
            .prepare(sql)
            .bind(&js_params)
            .map_err(|e| AppError::Database(format!("D1 bind failed: {e}")))?;

        let res = stmt.run().await.map_err(|e| {
            let msg = e.to_string();
            if msg.contains("UNIQUE constraint failed") {
                AppError::Conflict(format!("Resource already exists: {msg}"))
            } else {
                AppError::Database(format!("D1 execute failed: {msg}"))
            }
        })?;

        // M-1: Default to 0 (not 1) when D1 metadata omits `changes` so `updated == 0` guards work
        let changes = res
            .meta()
            .ok()
            .flatten()
            .and_then(|m| m.changes)
            .unwrap_or(0);
        Ok(changes as u64)
    }
}

// =============================================================================
// Cloudflare R2 Object Storage Adapter
// =============================================================================

struct R2ObjectStorage {
    bucket: WasmCell<Bucket>,
    public_base_url: String,
}

#[async_trait(?Send)]
impl ObjectStorage for R2ObjectStorage {
    async fn put(
        &self,
        key: &str,
        content_type: &str,
        bytes: Vec<u8>,
    ) -> std::result::Result<(), AppError> {
        validate_storage_key(key)?;
        let meta = HttpMetadata {
            content_type: Some(content_type.to_string()),
            ..Default::default()
        };
        self.bucket
            .0
            .put(key, bytes)
            .http_metadata(meta)
            .execute()
            .await
            .map_err(|e| AppError::Storage(format!("R2 put failed: {e}")))?;
        Ok(())
    }

    async fn get(&self, key: &str) -> std::result::Result<Option<(String, Vec<u8>)>, AppError> {
        validate_storage_key(key)?;
        let Some(obj) = self
            .bucket
            .0
            .get(key)
            .execute()
            .await
            .map_err(|e| AppError::Storage(format!("R2 get failed: {e}")))?
        else {
            return Ok(None);
        };
        let ct = obj
            .http_metadata()
            .content_type
            .unwrap_or_else(|| "application/octet-stream".into());
        let body = obj
            .body()
            .ok_or_else(|| AppError::Storage("R2 object missing body".into()))?
            .bytes()
            .await
            .map_err(|e| AppError::Storage(format!("R2 body read failed: {e}")))?;
        Ok(Some((ct, body)))
    }

    async fn head_size(&self, key: &str) -> std::result::Result<Option<u64>, AppError> {
        validate_storage_key(key)?;
        let obj = self
            .bucket
            .0
            .head(key)
            .await
            .map_err(|e| AppError::Storage(format!("R2 head failed: {e}")))?;
        Ok(obj.map(|o| o.size()))
    }

    async fn get_range(
        &self,
        key: &str,
        start: u64,
        end_inclusive: u64,
    ) -> std::result::Result<Vec<u8>, AppError> {
        validate_storage_key(key)?;
        if end_inclusive < start {
            return Ok(Vec::new());
        }
        let length = end_inclusive - start + 1;
        let Some(obj) = self
            .bucket
            .0
            .get(key)
            .range(Range::OffsetWithLength {
                offset: start,
                length,
            })
            .execute()
            .await
            .map_err(|e| AppError::Storage(format!("R2 range get failed: {e}")))?
        else {
            return Err(AppError::NotFound(format!("R2 object '{key}' not found")));
        };
        obj.body()
            .ok_or_else(|| AppError::Storage("R2 range object missing body".into()))?
            .bytes()
            .await
            .map_err(|e| AppError::Storage(format!("R2 range body read failed: {e}")))
    }

    async fn delete(&self, key: &str) -> std::result::Result<(), AppError> {
        validate_storage_key(key)?;
        self.bucket
            .0
            .delete(key)
            .await
            .map_err(|e| AppError::Storage(format!("R2 delete failed: {e}")))?;
        Ok(())
    }

    fn public_url(&self, key: &str) -> String {
        format!("{}/{key}", self.public_base_url)
    }

    async fn create_multipart(
        &self,
        key: &str,
        content_type: &str,
    ) -> std::result::Result<String, AppError> {
        validate_storage_key(key)?;
        let mp = self
            .bucket
            .0
            .create_multipart_upload(key)
            .http_metadata(HttpMetadata {
                content_type: Some(content_type.to_string()),
                ..Default::default()
            })
            .execute()
            .await
            .map_err(|e| AppError::Storage(format!("R2 create_multipart failed: {e}")))?;
        Ok(mp.upload_id().await)
    }

    async fn upload_part(
        &self,
        key: &str,
        upload_id: &str,
        part_number: u16,
        bytes: Vec<u8>,
    ) -> std::result::Result<UploadedPartInfo, AppError> {
        validate_storage_key(key)?;
        let mp = self
            .bucket
            .0
            .resume_multipart_upload(key, upload_id)
            .map_err(|e| AppError::Storage(format!("R2 resume_multipart failed: {e}")))?;
        let uploaded = mp
            .upload_part(part_number, bytes)
            .await
            .map_err(|e| AppError::Storage(format!("R2 upload_part {part_number} failed: {e}")))?;
        Ok(UploadedPartInfo {
            part_number: uploaded.part_number(),
            etag: uploaded.etag(),
        })
    }

    async fn complete_multipart(
        &self,
        key: &str,
        _content_type: &str,
        upload_id: &str,
        mut parts: Vec<UploadedPartInfo>,
    ) -> std::result::Result<u64, AppError> {
        validate_storage_key(key)?;
        parts.sort_by_key(|p| p.part_number);
        let mp = self
            .bucket
            .0
            .resume_multipart_upload(key, upload_id)
            .map_err(|e| AppError::Storage(format!("R2 resume_multipart failed: {e}")))?;
        let r2_parts: Vec<UploadedPart> = parts
            .into_iter()
            .map(|p| UploadedPart::new(p.part_number, p.etag))
            .collect();
        let obj = mp
            .complete(r2_parts)
            .await
            .map_err(|e| AppError::Storage(format!("R2 complete_multipart failed: {e}")))?;
        Ok(obj.size())
    }

    async fn abort_multipart(
        &self,
        key: &str,
        upload_id: &str,
    ) -> std::result::Result<(), AppError> {
        validate_storage_key(key)?;
        if let Ok(mp) = self.bucket.0.resume_multipart_upload(key, upload_id) {
            let _ = mp.abort().await;
        }
        Ok(())
    }
}

/// D1-backed media storage fallback for Cloudflare Workers Free accounts without R2 enabled.
/// Stores small media assets (up to 1.5 MiB) in `media_blobs` and serves them via `/media/files/:key`.
struct D1BlobObjectStorage {
    db: Arc<dyn Database>,
    public_base_url: String,
}

#[async_trait(?Send)]
impl ObjectStorage for D1BlobObjectStorage {
    async fn put(
        &self,
        key: &str,
        content_type: &str,
        bytes: Vec<u8>,
    ) -> std::result::Result<(), AppError> {
        use base64::Engine;
        validate_storage_key(key)?;
        const MAX_D1_BLOB: usize = 1_500_000;
        if bytes.len() > MAX_D1_BLOB {
            return Err(AppError::BadRequest(
                "File exceeds 1.5 MB D1 Free-tier storage limit. Enable Cloudflare R2 (MEDIA_BUCKET) for larger files.".into(),
            ));
        }
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
        self.db
            .execute(
                "INSERT INTO media_blobs (storage_key, content_type, data_b64, byte_size) \
                 VALUES (?, ?, ?, ?) \
                 ON CONFLICT(storage_key) DO UPDATE SET content_type = excluded.content_type, data_b64 = excluded.data_b64, byte_size = excluded.byte_size",
                &[
                    DbValue::from(key),
                    DbValue::from(content_type),
                    DbValue::from(b64),
                    DbValue::from(bytes.len() as i64),
                ],
            )
            .await?;
        Ok(())
    }

    async fn get(&self, key: &str) -> std::result::Result<Option<(String, Vec<u8>)>, AppError> {
        use base64::Engine;
        validate_storage_key(key)?;
        let Some(row) = self
            .db
            .query_one(
                "SELECT content_type, data_b64 FROM media_blobs WHERE storage_key = ?",
                &[DbValue::from(key)],
            )
            .await?
        else {
            return Ok(None);
        };
        let ct = row
            .get_str("content_type")
            .unwrap_or_else(|| "application/octet-stream".into());
        let b64 = row.get_str("data_b64").unwrap_or_default();
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .map_err(|e| AppError::Storage(format!("Corrupt D1 media blob: {e}")))?;
        Ok(Some((ct, bytes)))
    }

    async fn head_size(&self, key: &str) -> std::result::Result<Option<u64>, AppError> {
        validate_storage_key(key)?;
        let row = self
            .db
            .query_one(
                "SELECT byte_size FROM media_blobs WHERE storage_key = ?",
                &[DbValue::from(key)],
            )
            .await?;
        Ok(row
            .and_then(|r| r.get_i64("byte_size"))
            .map(|s| s.max(0) as u64))
    }

    async fn get_range(
        &self,
        key: &str,
        start: u64,
        end_inclusive: u64,
    ) -> std::result::Result<Vec<u8>, AppError> {
        let Some((_, bytes)) = self.get(key).await? else {
            return Err(AppError::NotFound(format!(
                "Media object '{key}' not found"
            )));
        };
        let s = (start as usize).min(bytes.len());
        let e = ((end_inclusive as usize) + 1).min(bytes.len());
        if e <= s {
            return Ok(Vec::new());
        }
        Ok(bytes[s..e].to_vec())
    }

    async fn delete(&self, key: &str) -> std::result::Result<(), AppError> {
        validate_storage_key(key)?;
        self.db
            .execute(
                "DELETE FROM media_blobs WHERE storage_key = ?",
                &[DbValue::from(key)],
            )
            .await?;
        Ok(())
    }

    fn public_url(&self, key: &str) -> String {
        format!("{}/{key}", self.public_base_url)
    }
}

// =============================================================================
// Cloudflare Fetch HTTP Client Adapter
// =============================================================================

struct WorkerHttpClient {
    allow_http_local: bool,
}

fn sanitize_mime_param(val: &str) -> String {
    val.chars()
        .filter(|&c| c != '\r' && c != '\n' && c != '"')
        .collect()
}

#[async_trait(?Send)]
impl HttpClient for WorkerHttpClient {
    async fn send(&self, req: HttpRequest) -> std::result::Result<HttpResponse, AppError> {
        let mut current_url = req.url.clone();
        let mut current_method = req.method.clone();
        let mut current_body = req.body.clone();
        let mut current_headers = req.headers.clone();

        // H-2: Manually validate up to 5 HTTP redirect hops against SSRF policy
        for hop in 0..=5 {
            let method = match current_method {
                HttpMethod::Get => Method::Get,
                HttpMethod::Post => Method::Post,
                HttpMethod::Put => Method::Put,
                HttpMethod::Patch => Method::Patch,
                HttpMethod::Delete => Method::Delete,
                HttpMethod::Head => Method::Head,
            };

            let headers = Headers::new();
            for (k, v) in &current_headers {
                let _ = headers.set(k, v);
            }

            let mut init = RequestInit::new();
            init.with_method(method);
            init.with_redirect(RequestRedirect::Manual);

            match &current_body {
                HttpBody::Empty => {}
                HttpBody::Bytes(b) => {
                    let arr = js_sys::Uint8Array::from(b.as_slice());
                    init.with_body(Some(arr.into()));
                }
                HttpBody::Text(t) => {
                    init.with_body(Some(JsValue::from_str(t)));
                }
                HttpBody::Json(j) => {
                    let _ = headers.set("Content-Type", "application/json");
                    let text = serde_json::to_string(j).unwrap_or_else(|_| "{}".into());
                    init.with_body(Some(JsValue::from_str(&text)));
                }
                HttpBody::Form(pairs) => {
                    let _ = headers.set("Content-Type", "application/x-www-form-urlencoded");
                    let encoded: String = pairs
                        .iter()
                        .map(|(k, v)| {
                            format!("{}={}", urlencoding::encode(k), urlencoding::encode(v))
                        })
                        .collect::<Vec<_>>()
                        .join("&");
                    init.with_body(Some(JsValue::from_str(&encoded)));
                }
                HttpBody::Multipart(parts) => {
                    let boundary = format!(
                        "----PostizBoundary{}",
                        generate_opaque_token(12).unwrap_or_else(|_| "abcdef123456".into())
                    );
                    let _ = headers.set(
                        "Content-Type",
                        &format!("multipart/form-data; boundary={boundary}"),
                    );
                    let mut buf = Vec::new();
                    for p in parts {
                        let safe_name = sanitize_mime_param(&p.name);
                        buf.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
                        if let Some(ref fname) = p.filename {
                            let safe_fname = sanitize_mime_param(fname);
                            buf.extend_from_slice(
                                format!(
                                    "Content-Disposition: form-data; name=\"{safe_name}\"; filename=\"{safe_fname}\"\r\n",
                                )
                                .as_bytes(),
                            );
                        } else {
                            buf.extend_from_slice(
                                format!("Content-Disposition: form-data; name=\"{safe_name}\"\r\n")
                                    .as_bytes(),
                            );
                        }
                        if let Some(ref ct) = p.content_type {
                            let safe_ct = sanitize_mime_param(ct);
                            buf.extend_from_slice(
                                format!("Content-Type: {safe_ct}\r\n").as_bytes(),
                            );
                        }
                        buf.extend_from_slice(b"\r\n");
                        buf.extend_from_slice(&p.data);
                        buf.extend_from_slice(b"\r\n");
                    }
                    buf.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
                    let arr = js_sys::Uint8Array::from(buf.as_slice());
                    init.with_body(Some(arr.into()));
                }
            }

            init.with_headers(headers);

            let worker_req = Request::new_with_init(&current_url, &init)
                .map_err(|e| AppError::External(format!("Worker Request init failed: {e}")))?;

            let mut resp = Fetch::Request(worker_req)
                .send()
                .await
                .map_err(|e| AppError::External(format!("Worker Fetch failed: {e}")))?;

            let status = resp.status_code();
            let mut resp_headers = HashMap::new();
            for (k, v) in resp.headers().entries() {
                resp_headers.insert(k.to_ascii_lowercase(), v);
            }

            if matches!(status, 301 | 302 | 303 | 307 | 308) {
                if let Some(loc) = resp_headers.get("location") {
                    if hop >= 5 {
                        return Err(AppError::External("Too many HTTP redirects (max 5)".into()));
                    }
                    let base = url::Url::parse(&current_url)
                        .map_err(|e| AppError::External(format!("Invalid base URL: {e}")))?;
                    let next = base
                        .join(loc)
                        .map_err(|e| AppError::External(format!("Invalid redirect URL: {e}")))?;
                    validate_outbound_url(next.as_str(), self.allow_http_local)?;
                    // Drop Authorization header when redirecting across origins
                    if base.origin() != next.origin() {
                        current_headers.retain(|(k, _)| !k.eq_ignore_ascii_case("authorization"));
                    }
                    if status == 303
                        || ((status == 301 || status == 302)
                            && matches!(current_method, HttpMethod::Post))
                    {
                        current_method = HttpMethod::Get;
                        current_body = HttpBody::Empty;
                    }
                    current_url = next.to_string();
                    continue;
                }
            }

            let body = resp
                .bytes()
                .await
                .map_err(|e| AppError::External(format!("Worker Fetch body read failed: {e}")))?;

            return Ok(HttpResponse {
                status,
                headers: resp_headers,
                body,
            });
        }

        Err(AppError::External("Exceeded redirect limit".into()))
    }
}

// =============================================================================
// Cloudflare Queues Adapter (with transparent DB fallback for Workers Free)
// =============================================================================

struct CloudflareJobQueue {
    queue: Option<WasmCell<Queue>>,
    fallback: DbJobQueue,
}

#[async_trait(?Send)]
impl JobQueue for CloudflareJobQueue {
    async fn enqueue(
        &self,
        msg: QueueMessage,
        delay_secs: Option<u64>,
    ) -> std::result::Result<(), AppError> {
        if delay_secs.unwrap_or(0) == 0 {
            if let Some(ref q) = self.queue {
                if q.0.send(&msg).await.is_ok() {
                    return Ok(());
                }
            }
        }
        self.fallback.enqueue(msg, delay_secs).await
    }

    fn is_async(&self) -> bool {
        self.queue.is_some()
    }
}

// =============================================================================
// Cloudflare Clock Adapter
// =============================================================================

struct WorkerClock;

impl Clock for WorkerClock {
    fn now_unix(&self) -> i64 {
        (Date::now().as_millis() / 1000) as i64
    }
}

// =============================================================================
// Environment & Service Wiring
// =============================================================================

fn get_env_str(env: &Env, name: &str) -> Option<String> {
    env.secret(name)
        .ok()
        .or_else(|| env.var(name).ok())
        .map(|v| v.to_string())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn build_services(env: &Env) -> std::result::Result<AppServices, AppError> {
    let d1 = env
        .d1("DB")
        .map_err(|e| AppError::Database(format!("Missing D1 binding 'DB': {e}")))?;
    let r2_bucket = env.bucket("MEDIA_BUCKET").ok();

    let app_url =
        get_env_str(env, "APP_URL").unwrap_or_else(|| "https://postiz.example.com".into());
    let media_public_url = get_env_str(env, "MEDIA_PUBLIC_URL");
    let environment = get_env_str(env, "ENVIRONMENT").unwrap_or_else(|| "production".into());
    let registration_enabled = get_env_str(env, "REGISTRATION_ENABLED")
        .map(|v| v.eq_ignore_ascii_case("true"))
        .unwrap_or(true);

    let raw_master_key = get_env_str(env, "MASTER_KEY").ok_or_else(|| {
        AppError::Internal(
            "MASTER_KEY secret is required (set via `wrangler secret put MASTER_KEY`)".into(),
        )
    })?;
    let master_key = parse_master_key(&raw_master_key)?;

    // Collect known optional provider & AI env secrets into env_overrides (M-2 aligned aliases)
    let mut env_overrides = HashMap::new();
    for key in [
        "DEV_EXPOSE_TOKENS",
        "DEV_EXPOSE_RESET_TOKEN",
        "AI_API_KEY",
        "OPENAI_API_KEY",
        "OPENROUTER_API_KEY",
        "GROQ_API_KEY",
        "GEMINI_API_KEY",
        "FACEBOOK_APP_ID",
        "FACEBOOK_APP_SECRET",
        "INSTAGRAM_APP_ID",
        "INSTAGRAM_APP_SECRET",
        "THREADS_APP_ID",
        "THREADS_APP_SECRET",
        "X_CLIENT_ID",
        "X_CLIENT_SECRET",
        "LINKEDIN_CLIENT_ID",
        "LINKEDIN_CLIENT_SECRET",
        "GOOGLE_CLIENT_ID",
        "GOOGLE_CLIENT_SECRET",
        "YOUTUBE_CLIENT_ID",
        "YOUTUBE_CLIENT_SECRET",
        "GOOGLE_GMB_CLIENT_ID",
        "GOOGLE_GMB_CLIENT_SECRET",
        "TIKTOK_CLIENT_ID",
        "TIKTOK_CLIENT_SECRET",
        "PINTEREST_APP_ID",
        "PINTEREST_APP_SECRET",
        "PINTEREST_CLIENT_ID",
        "PINTEREST_CLIENT_SECRET",
        "REDDIT_CLIENT_ID",
        "REDDIT_CLIENT_SECRET",
        "DISCORD_CLIENT_ID",
        "DISCORD_CLIENT_SECRET",
        "DISCORD_BOT_TOKEN",
        "DISCORD_BOT_TOKEN_ID",
        "SLACK_CLIENT_ID",
        "SLACK_CLIENT_SECRET",
        "SLACK_ID",
        "SLACK_SECRET",
        "TELEGRAM_BOT_TOKEN",
        "TELEGRAM_TOKEN",
        "MASTODON_CLIENT_ID",
        "MASTODON_CLIENT_SECRET",
        "MASTODON_URL",
        "TUMBLR_CLIENT_ID",
        "TUMBLR_CLIENT_SECRET",
        "DRIBBBLE_CLIENT_ID",
        "DRIBBBLE_CLIENT_SECRET",
    ] {
        if let Some(v) = get_env_str(env, key) {
            env_overrides.insert(key.to_string(), v);
        }
    }

    let is_prod = environment.eq_ignore_ascii_case("production");
    let config = AppConfig {
        app_url: app_url.clone(),
        media_public_url: media_public_url.clone(),
        master_key,
        environment,
        registration_enabled,
        ai_api_key: get_env_str(env, "AI_API_KEY").or_else(|| get_env_str(env, "OPENAI_API_KEY")),
        ai_base_url: get_env_str(env, "AI_BASE_URL")
            .unwrap_or_else(|| "https://api.openai.com/v1".into()),
        ai_model: get_env_str(env, "AI_MODEL").unwrap_or_else(|| "gpt-4o-mini".into()),
        resend_api_key: get_env_str(env, "RESEND_API_KEY"),
        email_from: get_env_str(env, "EMAIL_FROM"),
        env_overrides,
        source_repo_url: get_env_str(env, "SOURCE_REPO_URL")
            .unwrap_or_else(|| "https://github.com/leoridwan/postiz-my".into()),
    };

    let db: Arc<dyn Database> = Arc::new(D1DatabaseAdapter { db: WasmCell(d1) });
    let public_media_base = media_public_url
        .unwrap_or_else(|| format!("{}/media/files", app_url.trim_end_matches('/')));
    let storage: Arc<dyn ObjectStorage> = match r2_bucket {
        Some(bucket) => Arc::new(R2ObjectStorage {
            bucket: WasmCell(bucket),
            public_base_url: public_media_base.trim_end_matches('/').to_string(),
        }),
        None => Arc::new(D1BlobObjectStorage {
            db: db.clone(),
            public_base_url: public_media_base.trim_end_matches('/').to_string(),
        }),
    };
    let http: Arc<dyn HttpClient> = Arc::new(WorkerHttpClient {
        allow_http_local: !is_prod,
    });
    let clock: Arc<dyn Clock> = Arc::new(WorkerClock);
    let cf_queue = env.queue("PUBLISH_QUEUE").ok().map(WasmCell);
    let queue: Arc<dyn JobQueue> = Arc::new(CloudflareJobQueue {
        queue: cf_queue,
        fallback: DbJobQueue {
            db: db.clone(),
            clock: clock.clone(),
        },
    });
    let providers = Arc::new(ProviderRegistry::new());

    Ok(AppServices {
        db,
        storage,
        http,
        queue,
        clock,
        config,
        providers,
    })
}

fn is_backend_route(path: &str) -> bool {
    path == "/healthz"
        || path == "/readyz"
        || path == "/api/docs"
        || path.starts_with("/api/")
        || path.starts_with("/public/v1")
        || path.starts_with("/s/")
        || path.starts_with("/media/files/")
}

fn api_response_to_worker(resp: ApiResponse) -> Result<Response> {
    let mut out = Response::from_bytes(resp.body)?.with_status(resp.status);
    let headers = out.headers_mut();
    // S-2: `Response::from_bytes` pre-populates `content-type: application/octet-stream`.
    // Use `set` for single-valued headers and `append` ONLY for `set-cookie`.
    for (k, v) in resp.headers {
        if k.eq_ignore_ascii_case("set-cookie") {
            let _ = headers.append(&k, &v);
        } else {
            let _ = headers.set(&k, &v);
        }
    }
    Ok(out)
}

#[event(fetch)]
async fn fetch(mut req: Request, env: Env, _ctx: Context) -> Result<Response> {
    console_error_panic_hook::set_once();

    let url = req.url()?;
    let path = url.path().to_string();

    if !is_backend_route(&path) {
        if let Ok(assets) = env.assets("ASSETS") {
            let mut resp = assets.fetch_request(req).await?;
            let is_html = resp
                .headers()
                .get("content-type")
                .ok()
                .flatten()
                .map(|ct| ct.to_ascii_lowercase().starts_with("text/html"))
                .unwrap_or(false);
            let h = resp.headers_mut();
            let _ = h.set("x-content-type-options", "nosniff");
            let _ = h.set("x-frame-options", "DENY");
            let _ = h.set("referrer-policy", "strict-origin-when-cross-origin");
            let _ = h.set(
                "permissions-policy",
                "camera=(), microphone=(), geolocation=()",
            );
            if is_html {
                let _ = h.set(
                    "content-security-policy",
                    "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline' https://fonts.googleapis.com; \
                     img-src 'self' https: data: blob:; media-src 'self' https: blob:; \
                     font-src 'self' data: https://fonts.gstatic.com; connect-src 'self'; frame-ancestors 'none'; \
                     base-uri 'self'; form-action 'self'",
                );
            }
            return Ok(resp);
        }
    }

    let services = match build_services(&env) {
        Ok(s) => s,
        Err(e) => return api_response_to_worker(ApiResponse::from_error(e)),
    };

    let method = req.method().to_string();
    let mut query = HashMap::new();
    for (k, v) in url.query_pairs() {
        query.insert(k.into_owned(), v.into_owned());
    }

    let mut headers = HashMap::new();
    for (k, v) in req.headers().entries() {
        headers.insert(k.to_ascii_lowercase(), v);
    }

    // S-3: Guard Cloudflare Worker 128 MB isolate memory against unbounded request bodies
    let is_media_upload = path == "/api/v1/media/upload"
        || path == "/public/v1/upload"
        || path == "/public/v1/media/upload"
        || path == "/public/v1/upload-and-schedule"
        || path == "/public/v1/media/upload-and-schedule"
        || path.starts_with("/public/v1/media/multipart/")
        || path.starts_with("/api/v1/media/multipart/");
    let max_body_bytes: usize = if is_media_upload {
        50 * 1024 * 1024 // 50 MiB single-request cap (use /media/multipart/* for 50-500+ MiB videos)
    } else {
        2 * 1024 * 1024 // 2 MiB cap for JSON / CSV API requests
    };
    if let Some(cl) = headers
        .get("content-length")
        .and_then(|v| v.trim().parse::<usize>().ok())
    {
        if cl > max_body_bytes {
            return api_response_to_worker(ApiResponse::json(
                413,
                &serde_json::json!({
                    "error": "PAYLOAD_TOO_LARGE",
                    "message": format!("Request body exceeds maximum allowed size ({max_body_bytes} bytes)")
                }),
            ));
        }
    }

    let body = req.bytes().await.unwrap_or_default();
    if body.len() > max_body_bytes {
        return api_response_to_worker(ApiResponse::json(
            413,
            &serde_json::json!({
                "error": "PAYLOAD_TOO_LARGE",
                "message": format!("Request body exceeds maximum allowed size ({max_body_bytes} bytes)")
            }),
        ));
    }

    let api_req = ApiRequest {
        method,
        path,
        query,
        headers,
        body,
    };

    let api_resp = handle_request(&services, api_req).await;
    api_response_to_worker(api_resp)
}

#[event(scheduled)]
async fn scheduled(_event: ScheduledEvent, env: Env, _ctx: ScheduleContext) {
    console_error_panic_hook::set_once();
    if let Ok(services) = build_services(&env) {
        if let Err(e) = run_scheduler_tick(&services).await {
            console_error!("postiz-my scheduled tick failed: {}", e);
        }
    }
}

#[event(queue)]
async fn queue(message_batch: MessageBatch<QueueMessage>, env: Env, _ctx: Context) -> Result<()> {
    console_error_panic_hook::set_once();
    let services = match build_services(&env) {
        Ok(s) => s,
        Err(e) => {
            console_error!("postiz-my queue init failed: {}", e);
            return Ok(());
        }
    };

    for msg in message_batch.messages()? {
        match dispatch_queue_message(&services, msg.body().clone()).await {
            Ok(()) => msg.ack(),
            Err(e) => {
                console_error!("postiz-my queue job failed, retrying: {}", e);
                msg.retry();
            }
        }
    }
    Ok(())
}
