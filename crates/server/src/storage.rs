//! Local filesystem `ObjectStorage` implementation with strict UUID storage key validation.

use async_trait::async_trait;
use postiz_core::crypto::{generate_opaque_token, sha256_hex};
use postiz_core::ports::{AppError, ObjectStorage, UploadedPartInfo};
use postiz_core::security::validate_storage_key;
use std::io::SeekFrom;
use std::path::PathBuf;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

pub struct LocalFileStorage {
    root_dir: PathBuf,
    public_base_url: String,
}

impl LocalFileStorage {
    pub fn new(root_dir: impl Into<PathBuf>, public_base_url: String) -> Result<Self, AppError> {
        let root = root_dir.into();
        std::fs::create_dir_all(&root).map_err(|e| {
            AppError::Storage(format!(
                "Failed to create media directory '{}': {e}",
                root.display()
            ))
        })?;
        Ok(Self {
            root_dir: root,
            public_base_url: public_base_url.trim_end_matches('/').to_string(),
        })
    }

    fn key_path(&self, key: &str) -> Result<PathBuf, AppError> {
        validate_storage_key(key)?;
        Ok(self.root_dir.join(key))
    }

    fn meta_path(&self, key: &str) -> Result<PathBuf, AppError> {
        validate_storage_key(key)?;
        Ok(self.root_dir.join(format!("{key}.ct")))
    }

    fn guess_mime(key: &str) -> String {
        match key.rsplit_once('.').map(|(_, ext)| ext) {
            Some("jpg") | Some("jpeg") => "image/jpeg",
            Some("png") => "image/png",
            Some("gif") => "image/gif",
            Some("webp") => "image/webp",
            Some("avif") => "image/avif",
            Some("mp4") => "video/mp4",
            Some("mov") => "video/quicktime",
            Some("webm") => "video/webm",
            Some("pdf") => "application/pdf",
            _ => "application/octet-stream",
        }
        .to_string()
    }
}

#[async_trait]
impl ObjectStorage for LocalFileStorage {
    async fn put(&self, key: &str, content_type: &str, bytes: Vec<u8>) -> Result<(), AppError> {
        let path = self.key_path(key)?;
        let meta = self.meta_path(key)?;
        tokio::fs::write(&path, bytes)
            .await
            .map_err(|e| AppError::Storage(format!("Write failed: {e}")))?;
        let _ = tokio::fs::write(&meta, content_type.as_bytes()).await;
        Ok(())
    }

    async fn get(&self, key: &str) -> Result<Option<(String, Vec<u8>)>, AppError> {
        let path = self.key_path(key)?;
        let meta = self.meta_path(key)?;
        match tokio::fs::read(&path).await {
            Ok(bytes) => {
                let ct = tokio::fs::read_to_string(&meta)
                    .await
                    .ok()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| Self::guess_mime(key));
                Ok(Some((ct, bytes)))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(AppError::Storage(format!("Read failed: {e}"))),
        }
    }

    async fn head_size(&self, key: &str) -> Result<Option<u64>, AppError> {
        let path = self.key_path(key)?;
        match tokio::fs::metadata(&path).await {
            Ok(meta) => Ok(Some(meta.len())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(AppError::Storage(format!("Stat failed: {e}"))),
        }
    }

    async fn get_range(
        &self,
        key: &str,
        start: u64,
        end_inclusive: u64,
    ) -> Result<Vec<u8>, AppError> {
        let path = self.key_path(key)?;
        if end_inclusive < start {
            return Ok(Vec::new());
        }
        let len = (end_inclusive - start + 1) as usize;
        let mut file = tokio::fs::File::open(&path)
            .await
            .map_err(|e| AppError::Storage(format!("Open failed: {e}")))?;
        file.seek(SeekFrom::Start(start))
            .await
            .map_err(|e| AppError::Storage(format!("Seek failed: {e}")))?;
        let mut buf = vec![0u8; len];
        let n = file
            .read(&mut buf)
            .await
            .map_err(|e| AppError::Storage(format!("Range read failed: {e}")))?;
        buf.truncate(n);
        Ok(buf)
    }

    async fn delete(&self, key: &str) -> Result<(), AppError> {
        let path = self.key_path(key)?;
        let meta = self.meta_path(key)?;
        let _ = tokio::fs::remove_file(path).await;
        let _ = tokio::fs::remove_file(meta).await;
        Ok(())
    }

    fn public_url(&self, key: &str) -> String {
        format!("{}/{key}", self.public_base_url)
    }

    async fn create_multipart(&self, key: &str, _content_type: &str) -> Result<String, AppError> {
        validate_storage_key(key)?;
        let upload_id = generate_opaque_token(16)?;
        let dir = self.root_dir.join("_multipart").join(&upload_id);
        tokio::fs::create_dir_all(&dir)
            .await
            .map_err(|e| AppError::Storage(format!("Failed to init multipart dir: {e}")))?;
        Ok(upload_id)
    }

    async fn upload_part(
        &self,
        key: &str,
        upload_id: &str,
        part_number: u16,
        bytes: Vec<u8>,
    ) -> Result<UploadedPartInfo, AppError> {
        validate_storage_key(key)?;
        if upload_id.is_empty()
            || !upload_id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err(AppError::BadRequest("Invalid multipart upload_id".into()));
        }
        let dir = self.root_dir.join("_multipart").join(upload_id);
        let part_path = dir.join(format!("part_{part_number:05}"));
        let etag = sha256_hex(&bytes)[..32].to_string();
        tokio::fs::write(&part_path, bytes)
            .await
            .map_err(|e| AppError::Storage(format!("Failed to write part {part_number}: {e}")))?;
        Ok(UploadedPartInfo { part_number, etag })
    }

    async fn complete_multipart(
        &self,
        key: &str,
        content_type: &str,
        upload_id: &str,
        mut parts: Vec<UploadedPartInfo>,
    ) -> Result<u64, AppError> {
        let final_path = self.key_path(key)?;
        let meta = self.meta_path(key)?;
        if upload_id.is_empty()
            || !upload_id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err(AppError::BadRequest("Invalid multipart upload_id".into()));
        }
        parts.sort_by_key(|p| p.part_number);
        let dir = self.root_dir.join("_multipart").join(upload_id);
        let mut out = tokio::fs::File::create(&final_path)
            .await
            .map_err(|e| AppError::Storage(format!("Failed to create final file: {e}")))?;
        let mut total = 0u64;
        for part in &parts {
            let part_path = dir.join(format!("part_{:05}", part.part_number));
            let chunk = tokio::fs::read(&part_path).await.map_err(|e| {
                AppError::BadRequest(format!("Missing uploaded part {}: {e}", part.part_number))
            })?;
            total += chunk.len() as u64;
            out.write_all(&chunk)
                .await
                .map_err(|e| AppError::Storage(format!("Failed to assemble part: {e}")))?;
        }
        out.flush()
            .await
            .map_err(|e| AppError::Storage(format!("Flush failed: {e}")))?;
        let _ = tokio::fs::write(&meta, content_type.as_bytes()).await;
        let _ = tokio::fs::remove_dir_all(&dir).await;
        Ok(total)
    }

    async fn abort_multipart(&self, key: &str, upload_id: &str) -> Result<(), AppError> {
        validate_storage_key(key)?;
        if !upload_id.is_empty()
            && upload_id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            let dir = self.root_dir.join("_multipart").join(upload_id);
            let _ = tokio::fs::remove_dir_all(&dir).await;
        }
        Ok(())
    }
}
