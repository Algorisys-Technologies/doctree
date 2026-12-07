//! Uploaded files (images for now). Bytes live in an object store: a local
//! folder in development, S3 (or anything S3-compatible) in production. The
//! database records which workspace owns each file; only its members can
//! read it.

use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use object_store::path::Path as StorePath;
use object_store::{ObjectStore, PutPayload};
use serde::Serialize;
use uuid::Uuid;

use crate::AppState;
use crate::auth::AuthUser;
use crate::error::{ApiError, ApiResult};
use crate::workspaces::require_role;

/// Largest single upload.
pub const MAX_FILE_BYTES: usize = 20 * 1024 * 1024;
/// Storage per workspace.
const WORKSPACE_QUOTA_BYTES: i64 = 5 * 1024 * 1024 * 1024;
const UPLOADS_PER_HOUR: usize = 300;

/// The configured object store.
pub fn store_from_env() -> anyhow::Result<Arc<dyn ObjectStore>> {
    if let Ok(bucket) = std::env::var("DOCTREE_S3_BUCKET") {
        // Credentials, region and endpoint come from the usual AWS_* variables.
        let s3 = object_store::aws::AmazonS3Builder::from_env()
            .with_bucket_name(bucket)
            .build()?;
        tracing::info!("files: S3 bucket");
        return Ok(Arc::new(s3));
    }
    let dir = std::env::var("DOCTREE_FILES_DIR").unwrap_or_else(|_| "data/files".into());
    std::fs::create_dir_all(&dir)?;
    tracing::info!(%dir, "files: local folder");
    Ok(Arc::new(
        object_store::local::LocalFileSystem::new_with_prefix(dir)?,
    ))
}

pub fn memory_store() -> Arc<dyn ObjectStore> {
    Arc::new(object_store::memory::InMemory::new())
}

/// The image type, judged from the bytes themselves, never from what the
/// client claims. SVG is refused: it can carry scripts.
fn sniff_image(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, ..] => Some("image/png"),
        [0xFF, 0xD8, 0xFF, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => Some("image/gif"),
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => Some("image/webp"),
        [
            _,
            _,
            _,
            _,
            b'f',
            b't',
            b'y',
            b'p',
            b'a',
            b'v',
            b'i',
            b'f',
            ..,
        ] => Some("image/avif"),
        _ => None,
    }
}

#[derive(Serialize)]
pub struct Uploaded {
    id: Uuid,
    content_type: &'static str,
    size: usize,
}

pub async fn upload(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Path(workspace): Path<Uuid>,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<Uploaded>)> {
    // Guests upload only if they can edit some page.
    if require_role(&state, workspace, user).await? == "guest"
        && !doctree_db::grants_of(state.db()?, workspace, user)
            .await?
            .values()
            .any(|w| *w)
    {
        return Err(ApiError::forbidden());
    }
    let db = state.db()?;
    if body.is_empty() {
        return Err(ApiError::bad_request("empty_file", "The file is empty."));
    }
    let content_type = sniff_image(&body).ok_or_else(|| {
        ApiError::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "unsupported_file",
            "Upload a PNG, JPEG, GIF, WebP or AVIF image.",
        )
    })?;
    if !state.limits.allow(
        &format!("uploads:{user}"),
        UPLOADS_PER_HOUR,
        std::time::Duration::from_secs(3600),
    ) {
        return Err(crate::auth::too_many());
    }
    if doctree_db::workspace_file_bytes(db, workspace).await? + body.len() as i64
        > WORKSPACE_QUOTA_BYTES
    {
        return Err(ApiError::new(
            StatusCode::INSUFFICIENT_STORAGE,
            "quota_exceeded",
            "This workspace is out of file storage.",
        ));
    }
    let id = Uuid::new_v4();
    let key = format!("{workspace}/{id}");
    let size = body.len();
    state
        .files
        .put(&StorePath::from(key.as_str()), PutPayload::from_bytes(body))
        .await
        .map_err(|e| ApiError::internal(format!("storing a file: {e}")))?;
    doctree_db::create_file(db, id, workspace, user, &key, content_type, size as i64).await?;
    Ok((
        StatusCode::CREATED,
        Json(Uploaded {
            id,
            content_type,
            size,
        }),
    ))
}

pub async fn download(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Path((workspace, id)): Path<(Uuid, Uuid)>,
) -> ApiResult<Response> {
    // Guests too: file ids are unguessable and appear only in pages they can see.
    require_role(&state, workspace, user).await?;
    let row = doctree_db::file(state.db()?, workspace, id)
        .await?
        .ok_or_else(|| ApiError::not_found("file_not_found", "No such file."))?;
    let bytes = state
        .files
        .get(&StorePath::from(row.object_key.as_str()))
        .await
        .map_err(|e| ApiError::internal(format!("reading a file: {e}")))?
        .bytes()
        .await
        .map_err(|e| ApiError::internal(format!("reading a file: {e}")))?;
    let mut headers = HeaderMap::new();
    let ct = HeaderValue::from_str(&row.content_type)
        .unwrap_or(HeaderValue::from_static("application/octet-stream"));
    headers.insert(header::CONTENT_TYPE, ct);
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(row.size_bytes));
    // Files never change once uploaded.
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=31536000, immutable"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; sandbox"),
    );
    Ok((headers, bytes).into_response())
}

#[cfg(test)]
mod tests {
    use super::sniff_image;

    #[test]
    fn sniffs_images_and_refuses_the_rest() {
        assert_eq!(sniff_image(b"\x89PNG\r\n\x1a\nrest"), Some("image/png"));
        assert_eq!(sniff_image(b"\xff\xd8\xff\xe0"), Some("image/jpeg"));
        assert_eq!(sniff_image(b"GIF89a.."), Some("image/gif"));
        assert_eq!(sniff_image(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
        assert_eq!(
            sniff_image(b"<svg xmlns='http://www.w3.org/2000/svg'><script/></svg>"),
            None
        );
        assert_eq!(sniff_image(b"<html>"), None);
    }
}
