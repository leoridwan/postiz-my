//! Runtime-agnostic ports (traits) implemented by `postiz-server` (SQLite/FS/Reqwest/Tokio)
//! and `postiz-worker` (Cloudflare D1/R2/Fetch/Queues).

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

/// Unified application error mapped cleanly to HTTP responses.
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("bad request: {0}")]
    BadRequest(String),
    #[error("unauthorized: {0}")]
    Unauthorized(String),
    #[error("forbidden: {0}")]
    Forbidden(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("rate limited: {0}")]
    RateLimited(String),
    #[error("validation failed")]
    Validation(Vec<FieldError>),
    #[error("database error: {0}")]
    Database(String),
    #[error("storage error: {0}")]
    Storage(String),
    #[error("external error: {0}")]
    External(String),
    #[error("internal error: {0}")]
    Internal(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FieldError {
    pub field: String,
    pub message: String,
}

impl AppError {
    pub fn status_code(&self) -> u16 {
        match self {
            AppError::BadRequest(_) => 400,
            AppError::Unauthorized(_) => 401,
            AppError::Forbidden(_) => 403,
            AppError::NotFound(_) => 404,
            AppError::Conflict(_) => 409,
            AppError::Validation(_) => 422,
            AppError::RateLimited(_) => 429,
            AppError::External(_) => 502,
            AppError::Database(_) | AppError::Storage(_) | AppError::Internal(_) => 500,
        }
    }

    pub fn code(&self) -> &'static str {
        match self {
            AppError::BadRequest(_) => "BAD_REQUEST",
            AppError::Unauthorized(_) => "UNAUTHORIZED",
            AppError::Forbidden(_) => "FORBIDDEN",
            AppError::NotFound(_) => "NOT_FOUND",
            AppError::Conflict(_) => "CONFLICT",
            AppError::Validation(_) => "VALIDATION_ERROR",
            AppError::RateLimited(_) => "RATE_LIMITED",
            AppError::External(_) => "EXTERNAL_ERROR",
            AppError::Database(_) => "DATABASE_ERROR",
            AppError::Storage(_) => "STORAGE_ERROR",
            AppError::Internal(_) => "INTERNAL_ERROR",
        }
    }

    pub fn to_json(&self) -> Value {
        self.to_json_for_env(false)
    }

    pub fn to_json_for_env(&self, is_production: bool) -> Value {
        match self {
            AppError::Validation(fields) => serde_json::json!({
                "error": self.code(),
                "message": "Validation failed",
                "fields": fields,
            }),
            AppError::Database(_) if is_production => serde_json::json!({
                "error": self.code(),
                "message": "Internal database error",
            }),
            other => serde_json::json!({
                "error": self.code(),
                "message": other.to_string(),
            }),
        }
    }
}

/// Bind parameter value for SQLite / Cloudflare D1 queries.
#[derive(Debug, Clone, PartialEq)]
pub enum DbValue {
    Null,
    Int(i64),
    Float(f64),
    Text(String),
    Blob(Vec<u8>),
}

impl From<String> for DbValue {
    fn from(s: String) -> Self {
        DbValue::Text(s)
    }
}
impl From<&str> for DbValue {
    fn from(s: &str) -> Self {
        DbValue::Text(s.to_string())
    }
}
impl From<i64> for DbValue {
    fn from(v: i64) -> Self {
        DbValue::Int(v)
    }
}
impl From<i32> for DbValue {
    fn from(v: i32) -> Self {
        DbValue::Int(v as i64)
    }
}
impl From<bool> for DbValue {
    fn from(v: bool) -> Self {
        DbValue::Int(if v { 1 } else { 0 })
    }
}
impl From<f64> for DbValue {
    fn from(v: f64) -> Self {
        DbValue::Float(v)
    }
}
impl<T: Into<DbValue>> From<Option<T>> for DbValue {
    fn from(opt: Option<T>) -> Self {
        match opt {
            Some(v) => v.into(),
            None => DbValue::Null,
        }
    }
}

/// Generic row returned by `Database::query`.
#[derive(Debug, Clone, Default)]
pub struct DbRow {
    pub cols: HashMap<String, Value>,
}

impl DbRow {
    pub fn get_str(&self, key: &str) -> Option<String> {
        self.cols.get(key).and_then(|v| match v {
            Value::String(s) => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        })
    }

    pub fn req_str(&self, key: &str) -> Result<String, AppError> {
        self.get_str(key)
            .ok_or_else(|| AppError::Database(format!("missing column '{key}'")))
    }

    pub fn get_i64(&self, key: &str) -> Option<i64> {
        self.cols.get(key).and_then(|v| match v {
            Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
            Value::String(s) => s.parse().ok(),
            _ => None,
        })
    }

    pub fn get_bool(&self, key: &str) -> bool {
        self.cols
            .get(key)
            .map(|v| match v {
                Value::Bool(b) => *b,
                Value::Number(n) => n.as_i64().unwrap_or(0) != 0,
                Value::String(s) => s == "1" || s.eq_ignore_ascii_case("true"),
                _ => false,
            })
            .unwrap_or(false)
    }
}

/// Relational database port (SQLite via `rusqlite` or Cloudflare D1).
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
pub trait Database: Send + Sync {
    async fn query(&self, sql: &str, params: &[DbValue]) -> Result<Vec<DbRow>, AppError>;

    async fn query_one(&self, sql: &str, params: &[DbValue]) -> Result<Option<DbRow>, AppError> {
        let rows = self.query(sql, params).await?;
        Ok(rows.into_iter().next())
    }

    async fn execute(&self, sql: &str, params: &[DbValue]) -> Result<u64, AppError>;

    async fn execute_batch(&self, statements: &[(String, Vec<DbValue>)]) -> Result<(), AppError> {
        for (sql, params) in statements {
            self.execute(sql, params).await?;
        }
        Ok(())
    }

    async fn ping(&self) -> Result<(), AppError> {
        let _ = self.query_one("SELECT 1 AS ok", &[]).await?;
        Ok(())
    }
}

/// Metadata for one uploaded chunk of a multipart object upload.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UploadedPartInfo {
    pub part_number: u16,
    pub etag: String,
}

/// Binary media object storage port (Local filesystem / S3 / Cloudflare R2).
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
pub trait ObjectStorage: Send + Sync {
    async fn put(&self, key: &str, content_type: &str, bytes: Vec<u8>) -> Result<(), AppError>;
    async fn get(&self, key: &str) -> Result<Option<(String, Vec<u8>)>, AppError>;
    async fn head_size(&self, key: &str) -> Result<Option<u64>, AppError>;
    async fn get_range(
        &self,
        key: &str,
        start: u64,
        end_inclusive: u64,
    ) -> Result<Vec<u8>, AppError>;
    async fn delete(&self, key: &str) -> Result<(), AppError>;
    fn public_url(&self, key: &str) -> String;

    /// Initiate a chunked multipart upload for large videos (R2 native multipart / Local FS parts).
    async fn create_multipart(&self, _key: &str, _content_type: &str) -> Result<String, AppError> {
        Err(AppError::BadRequest(
            "Chunked multipart uploads require R2 or local filesystem storage".into(),
        ))
    }

    async fn upload_part(
        &self,
        _key: &str,
        _upload_id: &str,
        _part_number: u16,
        _bytes: Vec<u8>,
    ) -> Result<UploadedPartInfo, AppError> {
        Err(AppError::BadRequest(
            "Chunked multipart uploads require R2 or local filesystem storage".into(),
        ))
    }

    async fn complete_multipart(
        &self,
        _key: &str,
        _content_type: &str,
        _upload_id: &str,
        _parts: Vec<UploadedPartInfo>,
    ) -> Result<u64, AppError> {
        Err(AppError::BadRequest(
            "Chunked multipart uploads require R2 or local filesystem storage".into(),
        ))
    }

    async fn abort_multipart(&self, _key: &str, _upload_id: &str) -> Result<(), AppError> {
        Ok(())
    }
}

/// Outbound HTTP request/response types for fetch-only Wasm + native reqwest compatibility.
#[derive(Debug, Clone)]
pub enum HttpMethod {
    Get,
    Post,
    Put,
    Patch,
    Delete,
    Head,
}

impl HttpMethod {
    pub fn as_str(&self) -> &'static str {
        match self {
            HttpMethod::Get => "GET",
            HttpMethod::Post => "POST",
            HttpMethod::Put => "PUT",
            HttpMethod::Patch => "PATCH",
            HttpMethod::Delete => "DELETE",
            HttpMethod::Head => "HEAD",
        }
    }
}

#[derive(Debug, Clone)]
pub struct MultipartPart {
    pub name: String,
    pub filename: Option<String>,
    pub content_type: Option<String>,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone)]
pub enum HttpBody {
    Empty,
    Bytes(Vec<u8>),
    Text(String),
    Json(Value),
    Form(Vec<(String, String)>),
    Multipart(Vec<MultipartPart>),
}

#[derive(Debug, Clone)]
pub struct HttpRequest {
    pub method: HttpMethod,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: HttpBody,
}

impl HttpRequest {
    pub fn new(method: HttpMethod, url: impl Into<String>) -> Self {
        Self {
            method,
            url: url.into(),
            headers: Vec::new(),
            body: HttpBody::Empty,
        }
    }

    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    pub fn bearer(self, token: &str) -> Self {
        self.header("Authorization", format!("Bearer {token}"))
    }

    pub fn json(mut self, body: Value) -> Self {
        self.body = HttpBody::Json(body);
        self
    }

    pub fn form(mut self, pairs: Vec<(String, String)>) -> Self {
        self.body = HttpBody::Form(pairs);
        self
    }

    pub fn bytes(mut self, bytes: Vec<u8>) -> Self {
        self.body = HttpBody::Bytes(bytes);
        self
    }

    pub fn multipart(mut self, parts: Vec<MultipartPart>) -> Self {
        self.body = HttpBody::Multipart(parts);
        self
    }
}

#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    pub fn json(&self) -> Result<Value, String> {
        serde_json::from_slice(&self.body).map_err(|e| e.to_string())
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        let lower = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(k, _)| k.to_ascii_lowercase() == lower)
            .map(|(_, v)| v.as_str())
    }

    pub fn retry_after_secs(&self) -> Option<u64> {
        self.header("retry-after")
            .and_then(|v| v.trim().parse().ok())
    }
}

/// Outbound HTTP client port.
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
pub trait HttpClient: Send + Sync {
    async fn send(&self, req: HttpRequest) -> Result<HttpResponse, AppError>;
}

/// Optional queue publisher port (Cloudflare Queues or DB-backed local job queue).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum QueueMessage {
    PublishPost {
        post_id: String,
    },
    CheckPendingPost {
        post_id: String,
    },
    DeliverWebhook {
        webhook_id: String,
        event_type: String,
        payload: Value,
    },
    RefreshToken {
        integration_id: String,
    },
    PollAutopost {
        autopost_id: String,
    },
    CollectAnalytics {
        integration_id: String,
    },
}

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
pub trait JobQueue: Send + Sync {
    async fn enqueue(&self, msg: QueueMessage, delay_secs: Option<u64>) -> Result<(), AppError>;

    /// Returns true when backed by a decoupled async worker queue (e.g. Cloudflare Queues)
    /// rather than the in-band DB `job_queue` fallback.
    fn is_async(&self) -> bool {
        false
    }
}

/// Clock port so tests and Wasm/native runtimes share deterministic UTC time.
pub trait Clock: Send + Sync {
    fn now_unix(&self) -> i64;
    fn now_rfc3339(&self) -> String {
        chrono::DateTime::from_timestamp(self.now_unix(), 0)
            .unwrap_or_else(|| chrono::DateTime::from_timestamp(0, 0).unwrap())
            .format("%Y-%m-%dT%H:%M:%S%.3fZ")
            .to_string()
    }
}

/// Application configuration passed from env vars / wrangler `[vars]` + secrets.
#[derive(Debug, Clone)]
pub struct AppConfig {
    pub app_url: String,
    pub media_public_url: Option<String>,
    pub master_key: [u8; 32],
    pub environment: String,
    pub registration_enabled: bool,
    pub ai_api_key: Option<String>,
    pub ai_base_url: String,
    pub ai_model: String,
    pub resend_api_key: Option<String>,
    pub email_from: Option<String>,
    pub env_overrides: HashMap<String, String>,
    pub source_repo_url: String,
}

impl AppConfig {
    pub fn env_var(&self, key: &str) -> Option<String> {
        self.env_overrides
            .get(key)
            .filter(|v| !v.trim().is_empty())
            .cloned()
    }

    pub fn is_production(&self) -> bool {
        self.environment.eq_ignore_ascii_case("production")
    }
}

/// Runtime-agnostic inbound HTTP request & response for our API router.
#[derive(Debug, Clone)]
pub struct ApiRequest {
    pub method: String,
    pub path: String,
    pub query: HashMap<String, String>,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

impl ApiRequest {
    pub fn header(&self, name: &str) -> Option<&str> {
        let lower = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(k, _)| k.to_ascii_lowercase() == lower)
            .map(|(_, v)| v.as_str())
    }

    pub fn cookie(&self, name: &str) -> Option<String> {
        let raw = self.header("cookie")?;
        for part in raw.split(';') {
            let trimmed = part.trim();
            if let Some((k, v)) = trimmed.split_once('=') {
                if k.trim() == name {
                    return Some(v.trim().to_string());
                }
            }
        }
        None
    }

    pub fn json<T: serde::de::DeserializeOwned>(&self) -> Result<T, AppError> {
        serde_json::from_slice(&self.body)
            .map_err(|e| AppError::BadRequest(format!("Invalid JSON body: {e}")))
    }
}

#[derive(Debug, Clone)]
pub struct ApiResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl ApiResponse {
    pub fn json(status: u16, value: &impl Serialize) -> Self {
        let body = serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec());
        Self {
            status,
            headers: vec![
                (
                    "content-type".into(),
                    "application/json; charset=utf-8".into(),
                ),
                ("x-content-type-options".into(), "nosniff".into()),
            ],
            body,
        }
    }

    pub fn ok(value: &impl Serialize) -> Self {
        Self::json(200, value)
    }

    pub fn created(value: &impl Serialize) -> Self {
        Self::json(201, value)
    }

    pub fn empty(status: u16) -> Self {
        Self {
            status,
            headers: vec![("x-content-type-options".into(), "nosniff".into())],
            body: Vec::new(),
        }
    }

    pub fn redirect(location: &str, permanent: bool) -> Self {
        Self {
            status: if permanent { 301 } else { 302 },
            headers: vec![("location".into(), location.to_string())],
            body: Vec::new(),
        }
    }

    pub fn html(status: u16, html: String) -> Self {
        Self {
            status,
            headers: vec![
                ("content-type".into(), "text/html; charset=utf-8".into()),
                ("x-content-type-options".into(), "nosniff".into()),
            ],
            body: html.into_bytes(),
        }
    }

    pub fn bytes(status: u16, content_type: &str, data: Vec<u8>) -> Self {
        Self {
            status,
            headers: vec![
                ("content-type".into(), content_type.to_string()),
                ("x-content-type-options".into(), "nosniff".into()),
                (
                    "cache-control".into(),
                    "public, max-age=31536000, immutable".into(),
                ),
            ],
            body: data,
        }
    }

    pub fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    /// Replace any existing header matching `name` (case-insensitive) and append the new value.
    pub fn set_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        let name_str = name.into();
        let lower = name_str.to_ascii_lowercase();
        self.headers
            .retain(|(k, _)| k.to_ascii_lowercase() != lower);
        self.headers.push((name_str, value.into()));
        self
    }

    pub fn from_error(err: AppError) -> Self {
        Self::json(err.status_code(), &err.to_json())
    }

    pub fn from_error_for_env(err: AppError, is_production: bool) -> Self {
        Self::json(err.status_code(), &err.to_json_for_env(is_production))
    }
}
