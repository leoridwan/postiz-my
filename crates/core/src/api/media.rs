//! Organized Media Library (`/api/v1/media*`) and UUID-validated binary file serving (`/media/files/:key`).

use crate::api::posts;
use crate::api::AuthContext;
use crate::crypto::sha256_hex;
use crate::domain::{find_next_slot, MediaDto};
use crate::jobs::AppServices;
use crate::ports::{
    ApiRequest, ApiResponse, AppError, DbValue, HttpMethod, HttpRequest, UploadedPartInfo,
};
use crate::security::{can_access_customer, validate_outbound_url, validate_storage_key};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;

const MAX_UPLOAD_BYTES: usize = 100 * 1024 * 1024; // 100 MB

pub async fn handle(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
    method: &str,
    path: &str,
) -> Result<ApiResponse, AppError> {
    match (method, path) {
        ("GET", "/api/v1/media") => list_media(services, ctx, req).await,
        ("POST", "/api/v1/media/upload") => upload_media(services, ctx, req).await,
        ("POST", "/api/v1/media/upload-and-schedule") => {
            upload_and_schedule(services, ctx, req).await
        }
        ("POST", "/api/v1/media/multipart/init") => multipart_init(services, ctx, req).await,
        ("POST", "/api/v1/media/from-url") => import_media_from_url(services, ctx, req).await,
        ("POST", "/api/v1/media/bulk-delete") => bulk_delete(services, ctx, req).await,
        ("POST", "/api/v1/media/bulk-move") => bulk_move(services, ctx, req).await,
        ("GET", "/api/v1/media/folders") => list_folders(services, ctx).await,
        ("POST", "/api/v1/media/folders") => create_folder(services, ctx, req).await,
        _ => {
            if let Some(rest) = path.strip_prefix("/api/v1/media/multipart/") {
                return handle_multipart_subroute(services, ctx, req, method, rest).await;
            }
            if let Some(fid) = path.strip_prefix("/api/v1/media/folders/") {
                if !fid.contains('/') && method == "DELETE" {
                    return delete_folder(services, ctx, fid).await;
                }
            }
            if let Some(id) = path.strip_prefix("/api/v1/media/") {
                if !id.contains('/') {
                    return match method {
                        "PUT" => update_media(services, ctx, id, req).await,
                        "DELETE" => delete_media(services, ctx, id).await,
                        _ => Err(AppError::NotFound("Media route not found".into())),
                    };
                }
            }
            Err(AppError::NotFound("Media route not found".into()))
        }
    }
}

/// Publicly serve a stored media binary strictly validated against UUID.ext format (CVE-2026-19264).
/// Always sets strict sandbox CSP and `X-Content-Type-Options: nosniff` to prevent same-origin stored XSS.
pub async fn serve_media_file(
    services: &AppServices,
    storage_key: &str,
) -> Result<ApiResponse, AppError> {
    validate_storage_key(storage_key)?;
    let Some((raw_content_type, bytes)) = services.storage.get(storage_key).await? else {
        return Err(AppError::NotFound("Media file not found".into()));
    };
    let normalized_ct = raw_content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();

    let (serve_ct, force_attachment) = match normalized_ct.as_str() {
        "image/jpeg" | "image/png" | "image/gif" | "image/webp" | "image/avif" | "video/mp4"
        | "video/quicktime" | "video/webm" => (normalized_ct.as_str(), false),
        "application/pdf" => ("application/pdf", true),
        _ => ("application/octet-stream", true),
    };

    let mut resp = ApiResponse::bytes(200, serve_ct, bytes)
        .set_header("content-security-policy", "default-src 'none'; sandbox")
        .set_header("x-content-type-options", "nosniff");
    if force_attachment {
        resp = resp.set_header("content-disposition", "attachment");
    }
    Ok(resp)
}

fn infer_media_type(mime: &str) -> &'static str {
    if mime.starts_with("video/") {
        "video"
    } else if mime.starts_with("image/") {
        "image"
    } else {
        "document"
    }
}

/// Strictly validate uploaded/imported media MIME type and filename extension against
/// a safe allowlist to prevent same-origin stored XSS (`text/html`, `image/svg+xml`, JS, etc.).
pub fn validate_media_type(
    filename: &str,
    raw_mime: &str,
) -> Result<(&'static str, &'static str), AppError> {
    let lower_ext = filename
        .rsplit_once('.')
        .map(|(_, e)| e.trim().to_ascii_lowercase());

    // Explicitly reject dangerous active-content extensions regardless of claimed MIME
    if let Some(ref ext) = lower_ext {
        if matches!(
            ext.as_str(),
            "html"
                | "htm"
                | "xhtml"
                | "svg"
                | "svgz"
                | "xml"
                | "js"
                | "mjs"
                | "cjs"
                | "css"
                | "php"
                | "shtml"
                | "swf"
                | "exe"
                | "sh"
                | "bat"
                | "cmd"
        ) {
            return Err(AppError::BadRequest(format!(
                "Disallowed file extension '.{ext}'; only raster images, videos, and PDFs are permitted"
            )));
        }
    }

    let normalized = raw_mime
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();

    match normalized.as_str() {
        "image/jpeg" | "image/jpg" => Ok(("image/jpeg", "jpg")),
        "image/png" => Ok(("image/png", "png")),
        "image/gif" => Ok(("image/gif", "gif")),
        "image/webp" => Ok(("image/webp", "webp")),
        "image/avif" => Ok(("image/avif", "avif")),
        "video/mp4" => Ok(("video/mp4", "mp4")),
        "video/quicktime" => Ok(("video/quicktime", "mov")),
        "video/webm" => Ok(("video/webm", "webm")),
        "application/pdf" => Ok(("application/pdf", "pdf")),
        "application/octet-stream" | "" => match lower_ext.as_deref() {
            Some("jpg") | Some("jpeg") => Ok(("image/jpeg", "jpg")),
            Some("png") => Ok(("image/png", "png")),
            Some("gif") => Ok(("image/gif", "gif")),
            Some("webp") => Ok(("image/webp", "webp")),
            Some("avif") => Ok(("image/avif", "avif")),
            Some("mp4") => Ok(("video/mp4", "mp4")),
            Some("mov") => Ok(("video/quicktime", "mov")),
            Some("webm") => Ok(("video/webm", "webm")),
            Some("pdf") => Ok(("application/pdf", "pdf")),
            _ => Err(AppError::BadRequest(
                "Unsupported media type; allowed: JPEG, PNG, GIF, WebP, AVIF, MP4, MOV, WebM, PDF".into(),
            )),
        },
        other => Err(AppError::BadRequest(format!(
            "Unsupported or disallowed media MIME type '{other}'; allowed: JPEG, PNG, GIF, WebP, AVIF, MP4, MOV, WebM, PDF"
        ))),
    }
}

/// S-5: Verify binary file magic bytes match the claimed MIME type so attackers cannot upload
/// HTML/JS/SVG polyglots spoofed as `image/png` or `video/mp4`.
pub fn verify_magic_bytes(canonical_mime: &str, bytes: &[u8]) -> Result<(), AppError> {
    let matches = match canonical_mime {
        "image/jpeg" => {
            bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF
        }
        "image/png" => bytes.len() >= 8 && &bytes[0..8] == b"\x89PNG\r\n\x1A\n",
        "image/gif" => bytes.len() >= 6 && (&bytes[0..6] == b"GIF87a" || &bytes[0..6] == b"GIF89a"),
        "image/webp" => bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP",
        "image/avif" => bytes.len() >= 12 && &bytes[4..8] == b"ftyp",
        "video/mp4" | "video/quicktime" => {
            bytes.len() >= 12
                && (&bytes[4..8] == b"ftyp"
                    || &bytes[4..8] == b"moov"
                    || &bytes[4..8] == b"mdat"
                    || &bytes[4..8] == b"wide")
        }
        "video/webm" => bytes.len() >= 4 && bytes[0..4] == [0x1A, 0x45, 0xDF, 0xA3],
        "application/pdf" => bytes.len() >= 5 && &bytes[0..5] == b"%PDF-",
        _ => false,
    };
    if !matches {
        return Err(AppError::BadRequest(format!(
            "File contents do not match declared media type '{canonical_mime}'"
        )));
    }
    Ok(())
}

async fn verify_folder_in_org(
    services: &AppServices,
    org_id: &str,
    folder_id: &Option<String>,
) -> Result<(), AppError> {
    if let Some(ref fid) = folder_id {
        if !fid.trim().is_empty() {
            let exists = services
                .db
                .query_one(
                    "SELECT id FROM media_folders WHERE id = ? AND organization_id = ?",
                    &[DbValue::from(fid.clone()), DbValue::from(org_id)],
                )
                .await?;
            if exists.is_none() {
                return Err(AppError::NotFound(
                    "Media folder not found in workspace".into(),
                ));
            }
        }
    }
    Ok(())
}

pub async fn list_media(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    let page: i64 = req
        .query
        .get("page")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1)
        .max(1);
    let limit: i64 = req
        .query
        .get("limit")
        .and_then(|s| s.parse().ok())
        .unwrap_or(50)
        .clamp(1, 200);
    let offset = (page - 1) * limit;

    let mut sql =
        String::from("SELECT * FROM media WHERE organization_id = ? AND deleted_at IS NULL");
    let mut count_sql = String::from(
        "SELECT COUNT(*) AS cnt FROM media WHERE organization_id = ? AND deleted_at IS NULL",
    );
    let mut params: Vec<DbValue> = vec![DbValue::from(ctx.org_id.clone())];

    if let Some(folder_id) = req.query.get("folder_id").filter(|s| !s.is_empty()) {
        if folder_id == "root" {
            sql.push_str(" AND folder_id IS NULL");
            count_sql.push_str(" AND folder_id IS NULL");
        } else {
            sql.push_str(" AND folder_id = ?");
            count_sql.push_str(" AND folder_id = ?");
            params.push(DbValue::from(folder_id.clone()));
        }
    }
    if let Some(mtype) = req.query.get("media_type").filter(|s| !s.is_empty()) {
        sql.push_str(" AND media_type = ?");
        count_sql.push_str(" AND media_type = ?");
        params.push(DbValue::from(mtype.clone()));
    }
    if let Some(search) = req.query.get("search").filter(|s| !s.trim().is_empty()) {
        let like = format!("%{}%", search.trim());
        sql.push_str(" AND (original_name LIKE ? OR alt_text LIKE ? OR tags_json LIKE ?)");
        count_sql.push_str(" AND (original_name LIKE ? OR alt_text LIKE ? OR tags_json LIKE ?)");
        params.push(DbValue::from(like.clone()));
        params.push(DbValue::from(like.clone()));
        params.push(DbValue::from(like));
    }
    if let Some(tag) = req.query.get("tag").filter(|s| !s.trim().is_empty()) {
        let like = format!("%\"{}\"%", tag.trim());
        sql.push_str(" AND tags_json LIKE ?");
        count_sql.push_str(" AND tags_json LIKE ?");
        params.push(DbValue::from(like));
    }

    let total = services
        .db
        .query_one(&count_sql, &params)
        .await?
        .and_then(|r| r.get_i64("cnt"))
        .unwrap_or(0);

    sql.push_str(" ORDER BY created_at DESC LIMIT ? OFFSET ?");
    params.push(DbValue::from(limit));
    params.push(DbValue::from(offset));

    let rows = services.db.query(&sql, &params).await?;
    let items: Vec<MediaDto> = rows
        .iter()
        .filter_map(|r| MediaDto::from_row(r, |k| services.storage.public_url(k)).ok())
        .collect();

    let folders = fetch_folders(services, &ctx.org_id).await?;

    Ok(ApiResponse::ok(&json!({
        "items": items,
        "total": total,
        "folders": folders,
    })))
}

#[derive(Deserialize)]
struct JsonUploadReq {
    filename: String,
    mime_type: String,
    data_base64: String,
    folder_id: Option<String>,
    alt_text: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
}

/// Direct media/video upload supporting:
/// 1. `multipart/form-data` (`file` field + optional `folder_id`, `alt_text`, `tags`)
/// 2. Raw binary body (`Content-Type: video/mp4`, `image/*`, `application/pdf`, `application/octet-stream`
///    + optional `X-Filename` header or `?filename=&alt_text=&folder_id=&tags=`)
/// 3. JSON base64 (`{ filename, mime_type, data_base64, ... }`)
pub async fn upload_media(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_edit_posts() {
        return Err(AppError::Forbidden(
            "Insufficient permissions to upload media".into(),
        ));
    }

    let (filename, mime_type, bytes, folder_id, alt_text, tags, _extra) =
        extract_upload_payload(req)?;

    let dto = persist_media_record(
        services, ctx, &filename, &mime_type, bytes, folder_id, alt_text, tags,
    )
    .await?;

    Ok(ApiResponse::created(&json!({
        "id": dto.id,
        "path": dto.url,
        "url": dto.url,
        "media": dto,
    })))
}

struct ParsedUpload {
    filename: String,
    mime_type: String,
    bytes: Vec<u8>,
    folder_id: Option<String>,
    alt_text: Option<String>,
    tags: Vec<String>,
    fields: HashMap<String, String>,
}

fn parse_tags_str(val: &str) -> Vec<String> {
    serde_json::from_str(val).unwrap_or_else(|_| {
        val.split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect()
    })
}

fn is_raw_binary_content_type(ct: &str) -> bool {
    ct.starts_with("video/")
        || ct.starts_with("image/")
        || ct.starts_with("application/pdf")
        || ct.starts_with("application/octet-stream")
}

#[allow(clippy::type_complexity)]
fn extract_upload_payload(
    req: &ApiRequest,
) -> Result<
    (
        String,
        String,
        Vec<u8>,
        Option<String>,
        Option<String>,
        Vec<String>,
        HashMap<String, String>,
    ),
    AppError,
> {
    let raw_content_type = req.header("content-type").unwrap_or("");
    let content_type = raw_content_type.to_ascii_lowercase();

    if content_type.starts_with("multipart/form-data") {
        let parsed = parse_multipart_upload(req, raw_content_type)?;
        Ok((
            parsed.filename,
            parsed.mime_type,
            parsed.bytes,
            parsed.folder_id,
            parsed.alt_text,
            parsed.tags,
            parsed.fields,
        ))
    } else if is_raw_binary_content_type(&content_type) {
        let raw_mime = content_type
            .split(';')
            .next()
            .unwrap_or("application/octet-stream")
            .trim()
            .to_string();
        let default_ext = match raw_mime.as_str() {
            "video/mp4" => "mp4",
            "video/quicktime" => "mov",
            "video/webm" => "webm",
            "image/jpeg" | "image/jpg" => "jpg",
            "image/png" => "png",
            "image/gif" => "gif",
            "image/webp" => "webp",
            "image/avif" => "avif",
            "application/pdf" => "pdf",
            _ => "bin",
        };
        let filename = req
            .query
            .get("filename")
            .cloned()
            .or_else(|| req.header("x-filename").map(|s| s.to_string()))
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("upload.{default_ext}"));
        let folder_id = req
            .query
            .get("folder_id")
            .filter(|s| !s.trim().is_empty())
            .cloned();
        let alt_text = req
            .query
            .get("alt_text")
            .filter(|s| !s.trim().is_empty())
            .cloned();
        let tags = req
            .query
            .get("tags")
            .filter(|s| !s.trim().is_empty())
            .map(|s| parse_tags_str(s))
            .unwrap_or_default();
        Ok((
            filename,
            raw_mime,
            req.body.clone(),
            folder_id,
            alt_text,
            tags,
            req.query.clone(),
        ))
    } else {
        let body: JsonUploadReq = req.json()?;
        let cleaned_b64 = body
            .data_base64
            .split_once(",")
            .map(|(_, b)| b)
            .unwrap_or(&body.data_base64)
            .trim();
        let decoded = STANDARD
            .decode(cleaned_b64)
            .map_err(|e| AppError::BadRequest(format!("Invalid base64 data: {e}")))?;
        Ok((
            body.filename,
            body.mime_type,
            decoded,
            body.folder_id,
            body.alt_text,
            body.tags,
            HashMap::new(),
        ))
    }
}

/// Pure-Rust multipart/form-data parser compatible with both native and wasm32.
fn parse_multipart_upload(req: &ApiRequest, content_type: &str) -> Result<ParsedUpload, AppError> {
    let boundary = content_type
        .split(';')
        .find_map(|part| {
            let trimmed = part.trim();
            let (k, v) = trimmed.split_once('=')?;
            if k.trim().eq_ignore_ascii_case("boundary") {
                Some(v.trim().trim_matches('"').to_string())
            } else {
                None
            }
        })
        .ok_or_else(|| AppError::BadRequest("Missing multipart boundary".into()))?;

    let delimiter = format!("--{boundary}").into_bytes();
    let body = &req.body;
    let mut positions = Vec::new();
    let mut start = 0;
    while start + delimiter.len() <= body.len() {
        if let Some(rel) = body[start..]
            .windows(delimiter.len())
            .position(|w| w == delimiter.as_slice())
        {
            positions.push(start + rel);
            start = start + rel + delimiter.len();
        } else {
            break;
        }
    }

    let mut filename = "upload.bin".to_string();
    let mut mime_type = "application/octet-stream".to_string();
    let mut file_bytes: Option<Vec<u8>> = None;
    let mut folder_id: Option<String> = None;
    let mut alt_text: Option<String> = None;
    let mut tags: Vec<String> = Vec::new();
    let mut fields: HashMap<String, String> = HashMap::new();

    for pair in positions.windows(2) {
        let mut part = &body[pair[0] + delimiter.len()..pair[1]];
        if part.starts_with(b"\r\n") {
            part = &part[2..];
        } else if part.starts_with(b"\n") {
            part = &part[1..];
        }
        if part.ends_with(b"\r\n") {
            part = &part[..part.len() - 2];
        } else if part.ends_with(b"\n") {
            part = &part[..part.len() - 1];
        }

        let Some(hdr_end) = part.windows(4).position(|w| w == b"\r\n\r\n") else {
            continue;
        };
        let header_str = String::from_utf8_lossy(&part[..hdr_end]);
        let payload = &part[hdr_end + 4..];

        let mut field_name = String::new();
        let mut part_filename: Option<String> = None;
        let mut part_ct: Option<String> = None;

        for line in header_str.lines() {
            let lower = line.to_ascii_lowercase();
            if lower.starts_with("content-disposition:") {
                for seg in line.split(';') {
                    let s = seg.trim();
                    if let Some(v) = s.strip_prefix("name=") {
                        field_name = v.trim_matches('"').to_string();
                    } else if let Some(v) = s.strip_prefix("filename=") {
                        part_filename = Some(v.trim_matches('"').to_string());
                    }
                }
            } else if lower.starts_with("content-type:") {
                part_ct = line.split_once(':').map(|(_, v)| v.trim().to_string());
            }
        }

        if part_filename.is_some() || field_name == "file" {
            if let Some(fnm) = part_filename.filter(|s| !s.is_empty()) {
                filename = fnm;
            }
            if let Some(ct) = part_ct.filter(|s| !s.is_empty()) {
                mime_type = ct;
            }
            file_bytes = Some(payload.to_vec());
        } else {
            let val = String::from_utf8_lossy(payload).trim().to_string();
            if !field_name.is_empty() && !val.is_empty() {
                fields.insert(field_name.clone(), val.clone());
            }
            match field_name.as_str() {
                "folder_id" if !val.is_empty() => folder_id = Some(val),
                "alt_text" if !val.is_empty() => alt_text = Some(val),
                "tags" if !val.is_empty() => tags = parse_tags_str(&val),
                _ => {}
            }
        }
    }

    let bytes = file_bytes
        .ok_or_else(|| AppError::BadRequest("No file field found in multipart upload".into()))?;
    Ok(ParsedUpload {
        filename,
        mime_type,
        bytes,
        folder_id,
        alt_text,
        tags,
        fields,
    })
}

#[derive(Deserialize)]
struct FromUrlReq {
    url: String,
    folder_id: Option<String>,
    alt_text: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
}

pub async fn import_media_from_url(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_edit_posts() {
        return Err(AppError::Forbidden("Insufficient permissions".into()));
    }
    let body: FromUrlReq = req.json()?;
    let parsed = validate_outbound_url(&body.url, !services.config.is_production())?;

    let resp = services
        .http
        .send(
            HttpRequest::new(HttpMethod::Get, parsed.as_str())
                .header("User-Agent", "postiz-my-media/1.0"),
        )
        .await?;

    if resp.status >= 400 {
        return Err(AppError::BadRequest(format!(
            "Remote URL returned HTTP {}",
            resp.status
        )));
    }

    let mime_type = resp
        .header("content-type")
        .and_then(|ct| ct.split(';').next())
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "application/octet-stream".into());

    let filename = parsed
        .path_segments()
        .and_then(|mut s| s.next_back())
        .filter(|s| !s.is_empty())
        .unwrap_or("remote-media")
        .to_string();

    persist_media_bytes(
        services,
        ctx,
        &filename,
        &mime_type,
        resp.body,
        body.folder_id,
        body.alt_text,
        body.tags,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn persist_media_record(
    services: &AppServices,
    ctx: &AuthContext,
    original_name: &str,
    mime_type: &str,
    bytes: Vec<u8>,
    folder_id: Option<String>,
    alt_text: Option<String>,
    tags: Vec<String>,
) -> Result<MediaDto, AppError> {
    if bytes.is_empty() {
        return Err(AppError::BadRequest("Uploaded file is empty".into()));
    }
    if bytes.len() > MAX_UPLOAD_BYTES {
        return Err(AppError::BadRequest(format!(
            "File exceeds maximum allowed size of {} MB",
            MAX_UPLOAD_BYTES / (1024 * 1024)
        )));
    }

    let (canonical_mime, ext) = validate_media_type(original_name, mime_type)?;
    verify_magic_bytes(canonical_mime, &bytes)?;
    verify_folder_in_org(services, &ctx.org_id, &folder_id).await?;

    let id = services.new_id();
    let storage_key = format!("{id}.{ext}");
    validate_storage_key(&storage_key)?;

    let digest = sha256_hex(&bytes);
    let file_size = bytes.len() as i64;
    let media_type = infer_media_type(canonical_mime);
    let now = services.now_rfc3339();
    let clean_name: String = original_name
        .chars()
        .filter(|c| !matches!(c, '/' | '\\' | '\0'))
        .take(200)
        .collect();

    services
        .storage
        .put(&storage_key, canonical_mime, bytes)
        .await?;

    services
        .db
        .execute(
            "INSERT INTO media \
             (id, organization_id, folder_id, storage_key, original_name, mime_type, media_type, \
              file_size, sha256, alt_text, tags_json, status, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'ready', ?)",
            &[
                DbValue::from(id.clone()),
                DbValue::from(ctx.org_id.clone()),
                DbValue::from(folder_id),
                DbValue::from(storage_key),
                DbValue::from(if clean_name.is_empty() {
                    "file".into()
                } else {
                    clean_name
                }),
                DbValue::from(canonical_mime),
                DbValue::from(media_type),
                DbValue::from(file_size),
                DbValue::from(digest),
                DbValue::from(alt_text),
                DbValue::from(serde_json::to_string(&tags).unwrap_or_else(|_| "[]".into())),
                DbValue::from(now),
            ],
        )
        .await?;

    let row = services
        .db
        .query_one("SELECT * FROM media WHERE id = ?", &[DbValue::from(id)])
        .await?
        .ok_or_else(|| AppError::Internal("Failed to load uploaded media".into()))?;

    MediaDto::from_row(&row, |k| services.storage.public_url(k))
}

#[allow(clippy::too_many_arguments)]
async fn persist_media_bytes(
    services: &AppServices,
    ctx: &AuthContext,
    original_name: &str,
    mime_type: &str,
    bytes: Vec<u8>,
    folder_id: Option<String>,
    alt_text: Option<String>,
    tags: Vec<String>,
) -> Result<ApiResponse, AppError> {
    let dto = persist_media_record(
        services,
        ctx,
        original_name,
        mime_type,
        bytes,
        folder_id,
        alt_text,
        tags,
    )
    .await?;
    Ok(ApiResponse::created(&json!({
        "id": dto.id,
        "path": dto.url,
        "url": dto.url,
        "media": dto,
    })))
}

#[derive(Debug, Deserialize)]
pub struct ScheduleUploadSpec {
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub integration_ids: Vec<String>,
    #[serde(default = "default_schedule_mode")]
    pub mode: String,
    #[serde(default)]
    pub publish_at: Option<String>,
    #[serde(default = "default_utc")]
    pub timezone_name: String,
    #[serde(default)]
    pub first_comment: Option<String>,
    #[serde(default)]
    pub first_comment_delay: i64,
    #[serde(default)]
    pub settings: Value,
}

fn default_schedule_mode() -> String {
    "schedule".to_string()
}

fn default_utc() -> String {
    "UTC".to_string()
}

async fn resolve_target_integration_ids(
    services: &AppServices,
    ctx: &AuthContext,
    raw_ids: &[String],
) -> Result<Vec<String>, AppError> {
    let wants_all = raw_ids.is_empty()
        || raw_ids
            .iter()
            .any(|s| s.eq_ignore_ascii_case("all") || s == "*");

    if wants_all {
        let rows = services
            .db
            .query(
                "SELECT id, customer_id FROM integrations \
                 WHERE organization_id = ? AND deleted_at IS NULL AND disabled = 0 \
                 ORDER BY created_at ASC",
                &[DbValue::from(ctx.org_id.clone())],
            )
            .await?;
        let ids: Vec<String> = rows
            .into_iter()
            .filter(|r| {
                can_access_customer(
                    ctx.customer_ids.as_deref(),
                    r.get_str("customer_id").as_deref(),
                )
            })
            .filter_map(|r| r.get_str("id"))
            .collect();
        if ids.is_empty() {
            return Err(AppError::BadRequest(
                "No active connected social channels found in workspace. Connect a channel first."
                    .into(),
            ));
        }
        return Ok(ids);
    }

    Ok(raw_ids.to_vec())
}

async fn compute_auto_slot(
    services: &AppServices,
    ctx: &AuthContext,
    integration_id: &str,
    timezone_name: &str,
) -> Result<String, AppError> {
    let integ = services
        .db
        .query_one(
            "SELECT posting_times_json FROM integrations \
             WHERE id = ? AND organization_id = ? AND deleted_at IS NULL",
            &[
                DbValue::from(integration_id),
                DbValue::from(ctx.org_id.clone()),
            ],
        )
        .await?;
    let posting_times = integ
        .and_then(|r| r.get_str("posting_times_json"))
        .unwrap_or_else(|| r#"[{"time":540},{"time":840},{"time":1080}]"#.into());

    let existing_rows = services
        .db
        .query(
            "SELECT publish_at FROM posts \
             WHERE organization_id = ? AND integration_id = ? AND deleted_at IS NULL \
               AND state IN ('QUEUE', 'PENDING_APPROVAL', 'PUBLISHING') \
               AND publish_at >= ?",
            &[
                DbValue::from(ctx.org_id.clone()),
                DbValue::from(integration_id),
                DbValue::from(services.now_rfc3339()),
            ],
        )
        .await?;
    let existing: Vec<String> = existing_rows
        .into_iter()
        .filter_map(|r| r.get_str("publish_at"))
        .collect();

    find_next_slot(
        &posting_times,
        &existing,
        timezone_name,
        services.now_unix(),
    )
}

async fn schedule_uploaded_media(
    services: &AppServices,
    ctx: &AuthContext,
    media_id: &str,
    spec: ScheduleUploadSpec,
) -> Result<Value, AppError> {
    let target_ids = resolve_target_integration_ids(services, ctx, &spec.integration_ids).await?;
    let mode = spec.mode.trim().to_ascii_lowercase();
    let mode = if mode.is_empty() {
        "schedule".to_string()
    } else {
        mode
    };
    let tz = if spec.timezone_name.trim().is_empty() {
        "UTC".to_string()
    } else {
        spec.timezone_name.trim().to_string()
    };

    let publish_at = match spec
        .publish_at
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(pa) => pa.to_string(),
        None if mode == "schedule" => compute_auto_slot(services, ctx, &target_ids[0], &tz).await?,
        None => services.now_rfc3339(),
    };

    let comments: Vec<Value> = match spec
        .first_comment
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(fc) => vec![json!({
            "content": fc,
            "delay_minutes": spec.first_comment_delay.max(0),
            "media_ids": [],
        })],
        None => vec![],
    };

    let post_items: Vec<Value> = target_ids
        .iter()
        .map(|iid| {
            json!({
                "integration_id": iid,
                "content": spec.content,
                "title": spec.title,
                "media_ids": [media_id],
                "settings": if spec.settings.is_null() { json!({}) } else { spec.settings.clone() },
                "comments": comments,
            })
        })
        .collect();

    let payload = json!({
        "mode": mode,
        "publish_at": publish_at,
        "timezone_name": tz,
        "posts": post_items,
    });

    let synthetic_req = ApiRequest {
        method: "POST".into(),
        path: "/api/v1/posts".into(),
        query: HashMap::new(),
        headers: HashMap::new(),
        body: serde_json::to_vec(&payload).unwrap_or_default(),
    };
    let resp = posts::create_posts(services, ctx, &synthetic_req).await?;
    let parsed: Value = serde_json::from_slice(&resp.body).unwrap_or_else(|_| json!({}));
    Ok(json!({
        "publish_at": publish_at,
        "mode": mode,
        "group_id": parsed.get("group_id"),
        "posts": parsed.get("posts").cloned().unwrap_or_else(|| json!([])),
    }))
}

/// One-shot direct upload + schedule (`POST /public/v1/upload-and-schedule`).
/// Designed for unattended 24/7 automation (n8n, curl, AI agents, cron jobs):
/// uploads video/image directly to R2 and schedules it in a single HTTP request.
pub async fn upload_and_schedule(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_edit_posts() {
        return Err(AppError::Forbidden(
            "Insufficient permissions to upload and schedule media".into(),
        ));
    }

    let (filename, mime_type, bytes, folder_id, alt_text, tags, fields) =
        extract_upload_payload(req)?;

    let field_or_query = |k: &str| -> Option<String> {
        fields
            .get(k)
            .or_else(|| req.query.get(k))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    };

    let raw_channels = field_or_query("integration_ids")
        .or_else(|| field_or_query("channels"))
        .or_else(|| field_or_query("integration_id"))
        .unwrap_or_else(|| "all".into());
    let integration_ids: Vec<String> = serde_json::from_str(&raw_channels).unwrap_or_else(|_| {
        raw_channels
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect()
    });

    let settings: Value = field_or_query("settings")
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| json!({}));

    let spec = ScheduleUploadSpec {
        content: field_or_query("content")
            .or_else(|| field_or_query("caption"))
            .unwrap_or_default(),
        title: field_or_query("title"),
        integration_ids,
        mode: field_or_query("mode").unwrap_or_else(|| "schedule".into()),
        publish_at: field_or_query("publish_at"),
        timezone_name: field_or_query("timezone_name").unwrap_or_else(|| "UTC".into()),
        first_comment: field_or_query("first_comment"),
        first_comment_delay: field_or_query("first_comment_delay")
            .and_then(|s| s.parse().ok())
            .unwrap_or(0),
        settings,
    };

    // Validate target channels BEFORE persisting media so invalid channel requests fail cleanly
    let _ = resolve_target_integration_ids(services, ctx, &spec.integration_ids).await?;

    let dto = persist_media_record(
        services, ctx, &filename, &mime_type, bytes, folder_id, alt_text, tags,
    )
    .await?;

    let scheduled = schedule_uploaded_media(services, ctx, &dto.id, spec).await?;

    Ok(ApiResponse::created(&json!({
        "id": dto.id,
        "path": dto.url,
        "url": dto.url,
        "media": dto,
        "publish_at": scheduled.get("publish_at"),
        "mode": scheduled.get("mode"),
        "group_id": scheduled.get("group_id"),
        "posts": scheduled.get("posts"),
    })))
}

// =============================================================================
// Chunked Multipart Upload for Large Videos (50–500+ MiB via R2 / Local FS)
// =============================================================================

#[derive(Deserialize)]
struct MultipartInitReq {
    filename: String,
    #[serde(alias = "content_type")]
    mime_type: String,
    folder_id: Option<String>,
    alt_text: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
}

pub async fn multipart_init(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_edit_posts() {
        return Err(AppError::Forbidden(
            "Insufficient permissions to upload media".into(),
        ));
    }
    let body: MultipartInitReq = req.json()?;
    let (canonical_mime, ext) = validate_media_type(&body.filename, &body.mime_type)?;
    verify_folder_in_org(services, &ctx.org_id, &body.folder_id).await?;

    let id = services.new_id();
    let storage_key = format!("{id}.{ext}");
    validate_storage_key(&storage_key)?;

    let r2_upload_id = services
        .storage
        .create_multipart(&storage_key, canonical_mime)
        .await?;

    let media_type = infer_media_type(canonical_mime);
    let now = services.now_rfc3339();
    let clean_name: String = body
        .filename
        .chars()
        .filter(|c| !matches!(c, '/' | '\\' | '\0'))
        .take(200)
        .collect();

    services
        .db
        .execute(
            "INSERT INTO media \
             (id, organization_id, folder_id, storage_key, original_name, mime_type, media_type, \
              file_size, sha256, alt_text, tags_json, status, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, 0, ?, ?, ?, 'processing', ?)",
            &[
                DbValue::from(id.clone()),
                DbValue::from(ctx.org_id.clone()),
                DbValue::from(body.folder_id),
                DbValue::from(storage_key.clone()),
                DbValue::from(if clean_name.is_empty() {
                    "video".into()
                } else {
                    clean_name
                }),
                DbValue::from(canonical_mime),
                DbValue::from(media_type),
                DbValue::from(format!("mp:{r2_upload_id}")),
                DbValue::from(body.alt_text),
                DbValue::from(serde_json::to_string(&body.tags).unwrap_or_else(|_| "[]".into())),
                DbValue::from(now),
            ],
        )
        .await?;

    Ok(ApiResponse::created(&json!({
        "upload_id": id,
        "media_id": id,
        "storage_key": storage_key,
        "mime_type": canonical_mime,
        "recommended_part_size_bytes": 10 * 1024 * 1024,
    })))
}

pub async fn handle_multipart_subroute(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
    method: &str,
    rest: &str,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_edit_posts() {
        return Err(AppError::Forbidden(
            "Insufficient permissions to upload media".into(),
        ));
    }

    if let Some((upload_id, sub)) = rest.split_once('/') {
        if method == "PUT" {
            if let Some(part_str) = sub.strip_prefix("part/") {
                let part_number: u16 = part_str
                    .parse()
                    .map_err(|_| AppError::BadRequest("Invalid part_number (1..10000)".into()))?;
                return multipart_upload_part(services, ctx, upload_id, part_number, req).await;
            }
        } else if method == "POST" && sub == "complete" {
            return multipart_complete(services, ctx, upload_id, req).await;
        }
    } else if method == "DELETE" && !rest.is_empty() {
        return multipart_abort(services, ctx, rest).await;
    }

    Err(AppError::NotFound(
        "Multipart upload route not found".into(),
    ))
}

async fn load_active_multipart(
    services: &AppServices,
    ctx: &AuthContext,
    media_id: &str,
) -> Result<(String, String, String), AppError> {
    let row = services
        .db
        .query_one(
            "SELECT storage_key, mime_type, sha256 FROM media \
             WHERE id = ? AND organization_id = ? AND status = 'processing' AND deleted_at IS NULL",
            &[DbValue::from(media_id), DbValue::from(ctx.org_id.clone())],
        )
        .await?
        .ok_or_else(|| {
            AppError::NotFound("Active multipart upload not found in workspace".into())
        })?;
    let storage_key = row.req_str("storage_key")?;
    let mime_type = row.req_str("mime_type")?;
    let raw_mp = row.get_str("sha256").unwrap_or_default();
    let r2_upload_id = raw_mp
        .strip_prefix("mp:")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::BadRequest("Upload session is not a multipart upload".into()))?
        .to_string();
    Ok((storage_key, mime_type, r2_upload_id))
}

async fn multipart_upload_part(
    services: &AppServices,
    ctx: &AuthContext,
    media_id: &str,
    part_number: u16,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if part_number == 0 || part_number > 10_000 {
        return Err(AppError::BadRequest(
            "part_number must be between 1 and 10000".into(),
        ));
    }
    if req.body.is_empty() {
        return Err(AppError::BadRequest("Part body cannot be empty".into()));
    }

    let (storage_key, mime_type, r2_upload_id) =
        load_active_multipart(services, ctx, media_id).await?;

    // Verify magic bytes on the first chunk to prevent spoofed HTML/SVG/JS uploads
    if part_number == 1 {
        verify_magic_bytes(&mime_type, &req.body)?;
    }

    let byte_len = req.body.len();
    let uploaded = services
        .storage
        .upload_part(&storage_key, &r2_upload_id, part_number, req.body.clone())
        .await?;

    Ok(ApiResponse::ok(&json!({
        "part_number": uploaded.part_number,
        "etag": uploaded.etag,
        "bytes": byte_len,
    })))
}

#[derive(Deserialize)]
struct MultipartCompleteReq {
    parts: Vec<UploadedPartInfo>,
    schedule: Option<ScheduleUploadSpec>,
}

async fn multipart_complete(
    services: &AppServices,
    ctx: &AuthContext,
    media_id: &str,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    let body: MultipartCompleteReq = req.json()?;
    if body.parts.is_empty() {
        return Err(AppError::BadRequest(
            "parts list must contain at least one uploaded part".into(),
        ));
    }

    let (storage_key, mime_type, r2_upload_id) =
        load_active_multipart(services, ctx, media_id).await?;

    let total_size = services
        .storage
        .complete_multipart(&storage_key, &mime_type, &r2_upload_id, body.parts)
        .await?;

    services
        .db
        .execute(
            "UPDATE media SET status = 'ready', file_size = ?, sha256 = NULL \
             WHERE id = ? AND organization_id = ?",
            &[
                DbValue::from(total_size as i64),
                DbValue::from(media_id),
                DbValue::from(ctx.org_id.clone()),
            ],
        )
        .await?;

    let row = services
        .db
        .query_one(
            "SELECT * FROM media WHERE id = ?",
            &[DbValue::from(media_id)],
        )
        .await?
        .ok_or_else(|| AppError::Internal("Failed to load finalized media".into()))?;
    let dto = MediaDto::from_row(&row, |k| services.storage.public_url(k))?;

    let scheduled = match body.schedule {
        Some(spec) => Some(schedule_uploaded_media(services, ctx, &dto.id, spec).await?),
        None => None,
    };

    Ok(ApiResponse::ok(&json!({
        "id": dto.id,
        "path": dto.url,
        "url": dto.url,
        "media": dto,
        "scheduled": scheduled,
    })))
}

async fn multipart_abort(
    services: &AppServices,
    ctx: &AuthContext,
    media_id: &str,
) -> Result<ApiResponse, AppError> {
    if let Ok((storage_key, _mime_type, r2_upload_id)) =
        load_active_multipart(services, ctx, media_id).await
    {
        let _ = services
            .storage
            .abort_multipart(&storage_key, &r2_upload_id)
            .await;
        let now = services.now_rfc3339();
        let _ = services
            .db
            .execute(
                "UPDATE media SET status = 'error', processing_error = 'aborted', deleted_at = ? \
                 WHERE id = ? AND organization_id = ?",
                &[
                    DbValue::from(now),
                    DbValue::from(media_id),
                    DbValue::from(ctx.org_id.clone()),
                ],
            )
            .await;
    }
    Ok(ApiResponse::ok(&json!({ "ok": true })))
}

#[derive(Deserialize)]
struct UpdateMediaReq {
    alt_text: Option<String>,
    folder_id: Option<Option<String>>,
    tags: Option<Vec<String>>,
    original_name: Option<String>,
}

async fn update_media(
    services: &AppServices,
    ctx: &AuthContext,
    id: &str,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_edit_posts() {
        return Err(AppError::Forbidden("Insufficient permissions".into()));
    }
    let existing = services
        .db
        .query_one(
            "SELECT * FROM media WHERE id = ? AND organization_id = ? AND deleted_at IS NULL",
            &[DbValue::from(id), DbValue::from(ctx.org_id.clone())],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("Media item not found".into()))?;

    let body: UpdateMediaReq = req.json()?;
    let folder_id = match body.folder_id {
        Some(v) => {
            verify_folder_in_org(services, &ctx.org_id, &v).await?;
            v
        }
        None => existing.get_str("folder_id"),
    };
    let tags_json = body
        .tags
        .map(|t| serde_json::to_string(&t).unwrap_or_else(|_| "[]".into()));

    services
        .db
        .execute(
            "UPDATE media SET \
             alt_text = COALESCE(?, alt_text), \
             folder_id = ?, \
             tags_json = COALESCE(?, tags_json), \
             original_name = COALESCE(?, original_name) \
             WHERE id = ? AND organization_id = ?",
            &[
                DbValue::from(body.alt_text),
                DbValue::from(folder_id),
                DbValue::from(tags_json),
                DbValue::from(body.original_name),
                DbValue::from(id),
                DbValue::from(ctx.org_id.clone()),
            ],
        )
        .await?;

    let row = services
        .db
        .query_one("SELECT * FROM media WHERE id = ?", &[DbValue::from(id)])
        .await?
        .ok_or_else(|| AppError::NotFound("Media item not found".into()))?;

    let dto = MediaDto::from_row(&row, |k| services.storage.public_url(k))?;
    Ok(ApiResponse::ok(&json!({ "media": dto })))
}

async fn delete_media(
    services: &AppServices,
    ctx: &AuthContext,
    id: &str,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_edit_posts() {
        return Err(AppError::Forbidden("Insufficient permissions".into()));
    }
    let existing = services
        .db
        .query_one(
            "SELECT storage_key FROM media WHERE id = ? AND organization_id = ? AND deleted_at IS NULL",
            &[DbValue::from(id), DbValue::from(ctx.org_id.clone())],
        )
        .await?
        .ok_or_else(|| AppError::NotFound("Media item not found".into()))?;

    let now = services.now_rfc3339();
    services
        .db
        .execute(
            "UPDATE media SET deleted_at = ? WHERE id = ? AND organization_id = ?",
            &[
                DbValue::from(now),
                DbValue::from(id),
                DbValue::from(ctx.org_id.clone()),
            ],
        )
        .await?;

    if let Some(key) = existing.get_str("storage_key") {
        let _ = services.storage.delete(&key).await;
    }

    Ok(ApiResponse::ok(&json!({ "ok": true })))
}

#[derive(Deserialize)]
struct BulkDeleteReq {
    ids: Vec<String>,
}

async fn bulk_delete(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_edit_posts() {
        return Err(AppError::Forbidden("Insufficient permissions".into()));
    }
    let body: BulkDeleteReq = req.json()?;
    let now = services.now_rfc3339();
    let mut deleted = 0usize;

    for id in body.ids {
        if let Ok(Some(row)) = services
            .db
            .query_one(
                "SELECT storage_key FROM media WHERE id = ? AND organization_id = ? AND deleted_at IS NULL",
                &[DbValue::from(id.clone()), DbValue::from(ctx.org_id.clone())],
            )
            .await
        {
            let _ = services
                .db
                .execute(
                    "UPDATE media SET deleted_at = ? WHERE id = ? AND organization_id = ?",
                    &[DbValue::from(now.clone()), DbValue::from(id), DbValue::from(ctx.org_id.clone())],
                )
                .await;
            if let Some(k) = row.get_str("storage_key") {
                let _ = services.storage.delete(&k).await;
            }
            deleted += 1;
        }
    }

    Ok(ApiResponse::ok(&json!({ "deleted_count": deleted })))
}

#[derive(Deserialize)]
struct BulkMoveReq {
    ids: Vec<String>,
    folder_id: Option<String>,
}

async fn bulk_move(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_edit_posts() {
        return Err(AppError::Forbidden("Insufficient permissions".into()));
    }
    let body: BulkMoveReq = req.json()?;
    verify_folder_in_org(services, &ctx.org_id, &body.folder_id).await?;
    let mut moved = 0usize;

    for id in body.ids {
        let affected = services
            .db
            .execute(
                "UPDATE media SET folder_id = ? WHERE id = ? AND organization_id = ? AND deleted_at IS NULL",
                &[
                    DbValue::from(body.folder_id.clone()),
                    DbValue::from(id),
                    DbValue::from(ctx.org_id.clone()),
                ],
            )
            .await?;
        if affected > 0 {
            moved += 1;
        }
    }

    Ok(ApiResponse::ok(&json!({ "moved_count": moved })))
}

async fn fetch_folders(services: &AppServices, org_id: &str) -> Result<Vec<Value>, AppError> {
    let rows = services
        .db
        .query(
            "SELECT id, name, parent_id, created_at FROM media_folders WHERE organization_id = ? ORDER BY name ASC",
            &[DbValue::from(org_id)],
        )
        .await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            json!({
                "id": r.get_str("id"),
                "name": r.get_str("name"),
                "parent_id": r.get_str("parent_id"),
                "created_at": r.get_str("created_at"),
            })
        })
        .collect())
}

async fn list_folders(services: &AppServices, ctx: &AuthContext) -> Result<ApiResponse, AppError> {
    let folders = fetch_folders(services, &ctx.org_id).await?;
    Ok(ApiResponse::ok(&json!({ "folders": folders })))
}

#[derive(Deserialize)]
struct CreateFolderReq {
    name: String,
    parent_id: Option<String>,
}

async fn create_folder(
    services: &AppServices,
    ctx: &AuthContext,
    req: &ApiRequest,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_edit_posts() {
        return Err(AppError::Forbidden("Insufficient permissions".into()));
    }
    let body: CreateFolderReq = req.json()?;
    let name = body.name.trim().to_string();
    if name.is_empty() {
        return Err(AppError::BadRequest("Folder name is required".into()));
    }
    verify_folder_in_org(services, &ctx.org_id, &body.parent_id).await?;

    let id = services.new_id();
    let now = services.now_rfc3339();
    services
        .db
        .execute(
            "INSERT INTO media_folders (id, organization_id, name, parent_id, created_at) VALUES (?, ?, ?, ?, ?)",
            &[
                DbValue::from(id.clone()),
                DbValue::from(ctx.org_id.clone()),
                DbValue::from(name.clone()),
                DbValue::from(body.parent_id.clone()),
                DbValue::from(now.clone()),
            ],
        )
        .await?;

    Ok(ApiResponse::created(&json!({
        "folder": {
            "id": id,
            "name": name,
            "parent_id": body.parent_id,
            "created_at": now,
        }
    })))
}

async fn delete_folder(
    services: &AppServices,
    ctx: &AuthContext,
    id: &str,
) -> Result<ApiResponse, AppError> {
    if !ctx.role.can_edit_posts() {
        return Err(AppError::Forbidden("Insufficient permissions".into()));
    }
    services
        .db
        .execute(
            "DELETE FROM media_folders WHERE id = ? AND organization_id = ?",
            &[DbValue::from(id), DbValue::from(ctx.org_id.clone())],
        )
        .await?;
    Ok(ApiResponse::ok(&json!({ "ok": true })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn c1_media_allowlist_blocks_xss_types_and_allows_safe_media() {
        // Reject active content / XSS vectors
        assert!(validate_media_type("evil.html", "text/html").is_err());
        assert!(validate_media_type("evil.htm", "text/html; charset=utf-8").is_err());
        assert!(validate_media_type("vector.svg", "image/svg+xml").is_err());
        assert!(validate_media_type("script.js", "application/javascript").is_err());
        assert!(validate_media_type("spoof.svg", "image/png").is_err());
        assert!(validate_media_type("spoof.html", "image/jpeg").is_err());
        assert!(validate_media_type("payload.xhtml", "application/octet-stream").is_err());

        // Accept safe raster images, videos, and PDFs
        assert_eq!(
            validate_media_type("photo.jpg", "image/jpeg").unwrap(),
            ("image/jpeg", "jpg")
        );
        assert_eq!(
            validate_media_type("shot.png", "image/png; charset=binary").unwrap(),
            ("image/png", "png")
        );
        assert_eq!(
            validate_media_type("clip.mp4", "video/mp4").unwrap(),
            ("video/mp4", "mp4")
        );
        assert_eq!(
            validate_media_type("deck.pdf", "application/pdf").unwrap(),
            ("application/pdf", "pdf")
        );
        assert_eq!(
            validate_media_type("photo.webp", "application/octet-stream").unwrap(),
            ("image/webp", "webp")
        );
    }

    #[test]
    fn s5_magic_bytes_blocks_spoofed_html_and_allows_valid_headers() {
        // HTML/SVG payload spoofed as PNG or JPEG must be rejected
        assert!(
            verify_magic_bytes("image/png", b"<html><script>alert(1)</script></html>").is_err()
        );
        assert!(verify_magic_bytes("image/jpeg", b"<svg onload=alert(1)/>").is_err());
        assert!(verify_magic_bytes("application/pdf", b"not a pdf").is_err());

        // Real magic headers must pass
        assert!(verify_magic_bytes("image/png", b"\x89PNG\r\n\x1A\n\x00\x00\x00\x0DIHDR").is_ok());
        assert!(verify_magic_bytes("image/jpeg", b"\xFF\xD8\xFF\xE0\x00\x10JFIF").is_ok());
        assert!(verify_magic_bytes("image/gif", b"GIF89a\x01\x00").is_ok());
        assert!(verify_magic_bytes("image/webp", b"RIFF\x12\x00\x00\x00WEBP").is_ok());
        assert!(verify_magic_bytes("video/mp4", b"\x00\x00\x00\x18ftypmp42\x00\x00").is_ok());
        assert!(verify_magic_bytes("application/pdf", b"%PDF-1.7\n").is_ok());
    }
}
