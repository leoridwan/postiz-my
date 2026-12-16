//! Outbound `reqwest` HTTP client (rustls-tls) with SSRF redirect & DNS rebinding protection,
//! plus UTC `SystemClock`.

use async_trait::async_trait;
use postiz_core::ports::{
    AppError, Clock, HttpBody, HttpClient, HttpMethod, HttpRequest, HttpResponse,
};
use postiz_core::security::{is_blocked_ip, validate_outbound_url};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::multipart::{Form, Part};
use reqwest::redirect::Policy;
use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// DNS resolver that validates every resolved IP address against `is_blocked_ip`,
/// preventing SSRF via DNS rebinding or private A/AAAA records (H-2).
struct SsrfSafeDnsResolver {
    allow_http_local: bool,
}

impl Resolve for SsrfSafeDnsResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_string();
        let allow_local = self.allow_http_local;
        Box::pin(async move {
            let addrs = tokio::net::lookup_host((host.as_str(), 0))
                .await
                .map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync>)?;
            let mut safe = Vec::new();
            for addr in addrs {
                if is_blocked_ip(addr.ip(), allow_local) {
                    return Err(Box::new(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        format!(
                            "Blocked outbound connection to private/reserved IP {} resolved for '{}'",
                            addr.ip(),
                            host
                        ),
                    ))
                        as Box<dyn std::error::Error + Send + Sync>);
                }
                safe.push(addr);
            }
            if safe.is_empty() {
                return Err(Box::new(io::Error::new(
                    io::ErrorKind::AddrNotAvailable,
                    format!("DNS lookup returned no addresses for '{host}'"),
                ))
                    as Box<dyn std::error::Error + Send + Sync>);
            }
            let iter: Addrs = Box::new(safe.into_iter());
            Ok(iter)
        })
    }
}

pub struct ReqwestHttpClient {
    client: reqwest::Client,
}

impl ReqwestHttpClient {
    pub fn new(allow_http_local: bool) -> Result<Self, AppError> {
        // H-2: Re-validate every HTTP 3xx redirect target against SSRF policy
        let redirect_policy = Policy::custom(move |attempt| {
            if attempt.previous().len() >= 5 {
                return attempt.error("Too many HTTP redirects (max 5)");
            }
            if let Err(e) = validate_outbound_url(attempt.url().as_str(), allow_http_local) {
                return attempt.error(format!("Redirect blocked by SSRF policy: {e}"));
            }
            attempt.follow()
        });

        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(60))
            .connect_timeout(Duration::from_secs(15))
            .user_agent("postiz-my/0.1")
            .redirect(redirect_policy)
            .dns_resolver(Arc::new(SsrfSafeDnsResolver { allow_http_local }))
            .build()
            .map_err(|e| AppError::Internal(format!("Failed to initialize HTTP client: {e}")))?;
        Ok(Self { client })
    }
}

#[async_trait]
impl HttpClient for ReqwestHttpClient {
    async fn send(&self, req: HttpRequest) -> Result<HttpResponse, AppError> {
        let method = match req.method {
            HttpMethod::Get => reqwest::Method::GET,
            HttpMethod::Post => reqwest::Method::POST,
            HttpMethod::Put => reqwest::Method::PUT,
            HttpMethod::Patch => reqwest::Method::PATCH,
            HttpMethod::Delete => reqwest::Method::DELETE,
            HttpMethod::Head => reqwest::Method::HEAD,
        };

        let mut builder = self.client.request(method, &req.url);
        for (k, v) in req.headers {
            builder = builder.header(k, v);
        }

        builder = match req.body {
            HttpBody::Empty => builder,
            HttpBody::Bytes(b) => builder.body(b),
            HttpBody::Text(t) => builder.body(t),
            HttpBody::Json(j) => builder.json(&j),
            HttpBody::Form(pairs) => builder.form(&pairs),
            HttpBody::Multipart(parts) => {
                let mut form = Form::new();
                for p in parts {
                    let mut part = Part::bytes(p.data);
                    if let Some(fname) = p.filename {
                        part = part.file_name(fname);
                    }
                    if let Some(ct) = p.content_type {
                        part = part.mime_str(&ct).map_err(|e| {
                            AppError::External(format!("Invalid multipart mime '{ct}': {e}"))
                        })?;
                    }
                    form = form.part(p.name, part);
                }
                builder.multipart(form)
            }
        };

        let resp = builder
            .send()
            .await
            .map_err(|e| AppError::External(format!("Outbound HTTP request failed: {e}")))?;

        let status = resp.status().as_u16();
        let mut headers = HashMap::new();
        for (k, v) in resp.headers() {
            if let Ok(val) = v.to_str() {
                headers.insert(k.as_str().to_ascii_lowercase(), val.to_string());
            }
        }
        let body = resp
            .bytes()
            .await
            .map_err(|e| AppError::External(format!("Failed reading HTTP response body: {e}")))?
            .to_vec();

        Ok(HttpResponse {
            status,
            headers,
            body,
        })
    }
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now_unix(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0)
    }
}
