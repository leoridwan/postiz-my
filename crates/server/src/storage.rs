//! Local filesystem `ObjectStorage` implementation with strict UUID storage key validation.

use async_trait::async_trait;
use postiz_core::ports::{AppError, ObjectStorage};
use postiz_core::security::validate_storage_key;
use std::io::SeekFrom;
use std::path::PathBuf;
use tokio::io::{AsyncReadExt, AsyncSeekExt};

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
}
