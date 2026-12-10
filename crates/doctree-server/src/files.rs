//! Uploaded files: pictures for image blocks, and any file for file blocks.
//!
//! Bytes live in an object store, chosen per deployment (see `Settings`):
//! a folder on the server's own disk (the default, right for a VPS), or a
//! bucket in S3 or anything that speaks its API (DigitalOcean Spaces, Contabo
//! Object Storage, Cloudflare R2, Backblaze B2, MinIO). Uploads and downloads
//! stream through the server; nothing holds a whole file in memory. The
//! database records which workspace owns each file; only its members (and
//! published pages that show it) can read it.

use std::sync::Arc;

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt;
use object_store::path::Path as StorePath;
use object_store::{ObjectStore, WriteMultipart};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::AppState;
use crate::auth::AuthUser;
use crate::error::{ApiError, ApiResult};
use crate::workspaces::require_role;

/// Largest single upload unless `DOCTREE_MAX_UPLOAD_MB` says otherwise.
pub const DEFAULT_MAX_UPLOAD_MB: u64 = 100;
/// How long a file nothing refers to is kept, unless `DOCTREE_FILE_GRACE_DAYS` says otherwise.
pub const DEFAULT_GRACE_DAYS: u64 = 30;
/// How often unused files are looked for.
const SWEEP_EVERY: std::time::Duration = std::time::Duration::from_secs(6 * 3600);
/// Storage per workspace.
const WORKSPACE_QUOTA_BYTES: i64 = 5 * 1024 * 1024 * 1024;
const UPLOADS_PER_HOUR: usize = 300;
/// Longest file name kept.
const MAX_NAME_CHARS: usize = 255;

/// Where files go and how big they may be. From the environment:
///
/// - `DOCTREE_FILE_STORE`: `local` (the default) or `s3`.
/// - `local`: `DOCTREE_FILES_DIR`, a folder on the server (default `data/files`).
/// - `s3`: `DOCTREE_S3_BUCKET`, plus `DOCTREE_S3_ENDPOINT` for anything but AWS
///   (e.g. `https://fra1.digitaloceanspaces.com`, `https://eu2.contabostorage.com`),
///   `DOCTREE_S3_REGION`, `DOCTREE_S3_ACCESS_KEY_ID`, `DOCTREE_S3_SECRET_ACCESS_KEY`.
///   Requests name the bucket in the path (`endpoint/bucket/key`), which every
///   S3-compatible store accepts; `DOCTREE_S3_VIRTUAL_HOSTED=true` puts it in the
///   host name instead. Unset values fall back to the usual `AWS_*` variables.
/// - `DOCTREE_MAX_UPLOAD_MB`: the largest upload, 100 MB by default.
/// - `DOCTREE_FILE_GRACE_DAYS`: how long a file nothing refers to is kept, 30
///   days by default (see `sweep`).
pub struct Settings {
    pub store: Arc<dyn ObjectStore>,
    pub max_upload_bytes: u64,
    pub unused_grace: std::time::Duration,
}

impl Settings {
    pub fn from_env() -> anyhow::Result<Self> {
        let var = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
        let kind = var("DOCTREE_FILE_STORE").unwrap_or_else(|| {
            // Before DOCTREE_FILE_STORE, a bucket alone meant S3.
            if var("DOCTREE_S3_BUCKET").is_some() {
                "s3".into()
            } else {
                "local".into()
            }
        });
        let store: Arc<dyn ObjectStore> = match kind.as_str() {
            "local" => {
                let dir = var("DOCTREE_FILES_DIR").unwrap_or_else(|| "data/files".into());
                std::fs::create_dir_all(&dir)?;
                tracing::info!(%dir, "files: a folder on this server");
                Arc::new(object_store::local::LocalFileSystem::new_with_prefix(dir)?)
            }
            "s3" => {
                let bucket = var("DOCTREE_S3_BUCKET").ok_or_else(|| {
                    anyhow::anyhow!("DOCTREE_FILE_STORE=s3 needs DOCTREE_S3_BUCKET")
                })?;
                let mut b =
                    object_store::aws::AmazonS3Builder::from_env().with_bucket_name(&bucket);
                if let Some(endpoint) = var("DOCTREE_S3_ENDPOINT") {
                    // A local MinIO, say.
                    b = b
                        .with_allow_http(endpoint.starts_with("http://"))
                        .with_endpoint(endpoint);
                }
                if let Some(region) = var("DOCTREE_S3_REGION") {
                    b = b.with_region(region);
                }
                if let Some(key) = var("DOCTREE_S3_ACCESS_KEY_ID") {
                    b = b.with_access_key_id(key);
                }
                if let Some(secret) = var("DOCTREE_S3_SECRET_ACCESS_KEY") {
                    b = b.with_secret_access_key(secret);
                }
                let virtual_hosted =
                    var("DOCTREE_S3_VIRTUAL_HOSTED").is_some_and(|v| v == "true" || v == "1");
                b = b.with_virtual_hosted_style_request(virtual_hosted);
                tracing::info!(%bucket, "files: S3-compatible bucket");
                Arc::new(b.build()?)
            }
            other => anyhow::bail!("DOCTREE_FILE_STORE must be local or s3, not {other:?}"),
        };
        let max_mb = match var("DOCTREE_MAX_UPLOAD_MB") {
            Some(v) => v.parse::<u64>().ok().filter(|n| *n > 0).ok_or_else(|| {
                anyhow::anyhow!("DOCTREE_MAX_UPLOAD_MB must be a whole number of megabytes")
            })?,
            None => DEFAULT_MAX_UPLOAD_MB,
        };
        tracing::info!(max_mb, "files: largest upload");
        let grace_days = match var("DOCTREE_FILE_GRACE_DAYS") {
            Some(v) => v.parse::<u64>().ok().filter(|n| *n > 0).ok_or_else(|| {
                anyhow::anyhow!("DOCTREE_FILE_GRACE_DAYS must be a whole number of days")
            })?,
            None => DEFAULT_GRACE_DAYS,
        };
        Ok(Self {
            store,
            max_upload_bytes: max_mb * 1024 * 1024,
            unused_grace: std::time::Duration::from_secs(grace_days * 24 * 3600),
        })
    }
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

/// Types worth knowing for files that are not pictures. They are only
/// recorded: such files are always served as downloads.
fn sniff_other(bytes: &[u8]) -> &'static str {
    match bytes {
        [b'%', b'P', b'D', b'F', b'-', ..] => "application/pdf",
        [b'P', b'K', 3, 4, ..] => "application/zip",
        _ => "application/octet-stream",
    }
}

#[derive(Serialize)]
pub struct Uploaded {
    id: Uuid,
    content_type: String,
    size: u64,
    name: String,
}

#[derive(Deserialize)]
pub struct UploadQuery {
    /// The file's name. Without one, only pictures are taken (for image blocks).
    name: Option<String>,
    /// The id the client chose. Apps pick it themselves so a file can be put
    /// in a page before it is uploaded (offline, say). Sending the same id
    /// again is answered with the file already stored, so retries are safe.
    id: Option<Uuid>,
}

/// The file with this id, if this workspace has it already (a retried
/// upload); an error if another workspace does.
async fn already_stored(
    db: &doctree_db::PgPool,
    workspace: Uuid,
    id: Uuid,
) -> ApiResult<Option<Uploaded>> {
    match doctree_db::file_by_id(db, id).await? {
        None => Ok(None),
        Some((ws, content_type, size, name)) if ws == workspace => Ok(Some(Uploaded {
            id,
            content_type,
            size: size as u64,
            name,
        })),
        Some(_) => Err(ApiError::new(
            StatusCode::CONFLICT,
            "file_exists",
            "A file with this id exists already.",
        )),
    }
}

fn too_large(max: u64) -> ApiError {
    ApiError::new(
        StatusCode::PAYLOAD_TOO_LARGE,
        "too_large",
        format!("Files can be at most {} MB.", max / (1024 * 1024)),
    )
}

fn out_of_space() -> ApiError {
    ApiError::new(
        StatusCode::INSUFFICIENT_STORAGE,
        "quota_exceeded",
        "This workspace is out of file storage.",
    )
}

/// A name safe to keep and show: no paths, no control characters, not too long.
fn clean_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let kept: String = base
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_NAME_CHARS)
        .collect();
    let kept = kept.trim();
    if kept.is_empty() || kept == "." || kept == ".." {
        "file".into()
    } else {
        kept.into()
    }
}

/// `POST /api/workspaces/{id}/files[?name=…]`: the body is the file's bytes.
pub async fn upload(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Path(workspace): Path<Uuid>,
    Query(query): Query<UploadQuery>,
    headers: HeaderMap,
    body: Body,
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
    if let Some(id) = query.id
        && let Some(done) = already_stored(db, workspace, id).await?
    {
        return Ok((StatusCode::OK, Json(done)));
    }
    let max = state.max_upload_bytes;
    // Refuse early what says it is too big; the count below catches the rest.
    let claimed = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    if claimed.is_some_and(|n| n > max) {
        return Err(too_large(max));
    }
    if !state.limits.allow(
        &format!("uploads:{user}"),
        UPLOADS_PER_HOUR,
        std::time::Duration::from_secs(3600),
    ) {
        return Err(crate::auth::too_many());
    }
    let used = doctree_db::workspace_file_bytes(db, workspace).await?;
    if used + claimed.unwrap_or(0) as i64 > WORKSPACE_QUOTA_BYTES {
        return Err(out_of_space());
    }

    // The first bytes say what the file is.
    let mut stream = body.into_data_stream();
    let mut head: Vec<u8> = Vec::new();
    while head.len() < 16 {
        match stream.next().await {
            Some(Ok(chunk)) => head.extend_from_slice(&chunk),
            Some(Err(e)) => {
                return Err(ApiError::bad_request(
                    "upload_failed",
                    format!("The upload broke off: {e}"),
                ));
            }
            None => break,
        }
    }
    if head.is_empty() {
        return Err(ApiError::bad_request("empty_file", "The file is empty."));
    }
    if head.len() as u64 > max {
        return Err(too_large(max));
    }
    let name = query.name.as_deref().map(clean_name);
    let content_type = match (sniff_image(&head), &name) {
        (Some(t), _) => t,
        (None, Some(_)) => sniff_other(&head),
        (None, None) => {
            return Err(ApiError::new(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "unsupported_file",
                "Upload a PNG, JPEG, GIF, WebP or AVIF image.",
            ));
        }
    };

    let id = query.id.unwrap_or_else(Uuid::new_v4);
    let key = format!("{workspace}/{id}");
    let path = StorePath::from(key.as_str());
    let store_err = |e: object_store::Error| ApiError::internal(format!("storing a file: {e}"));
    let mut writer =
        WriteMultipart::new(state.files.put_multipart(&path).await.map_err(store_err)?);
    let mut size = head.len() as u64;
    writer.write(&head);
    while let Some(chunk) = stream.next().await {
        let chunk = match chunk {
            Ok(c) => c,
            Err(e) => {
                let _ = writer.abort().await;
                return Err(ApiError::bad_request(
                    "upload_failed",
                    format!("The upload broke off: {e}"),
                ));
            }
        };
        size += chunk.len() as u64;
        if size > max {
            let _ = writer.abort().await;
            return Err(too_large(max));
        }
        // Keep a few parts in flight at most, so a fast client cannot fill memory.
        if let Err(e) = writer.wait_for_capacity(4).await {
            return Err(store_err(e));
        }
        writer.write(&chunk);
    }
    writer.finish().await.map_err(store_err)?;
    // Others may have uploaded meanwhile: check the quota with the real size.
    if doctree_db::workspace_file_bytes(db, workspace).await? + size as i64 > WORKSPACE_QUOTA_BYTES
    {
        let _ = state.files.delete(&path).await;
        return Err(out_of_space());
    }
    let name = name.unwrap_or_default();
    let created = doctree_db::create_file(
        db,
        id,
        workspace,
        user,
        &key,
        content_type,
        size as i64,
        &name,
    )
    .await;
    if let Err(e) = created {
        // The same id uploaded twice at once: the other one won, with the same bytes.
        if let Some(done) = already_stored(db, workspace, id).await? {
            return Ok((StatusCode::OK, Json(done)));
        }
        return Err(e.into());
    }
    Ok((
        StatusCode::CREATED,
        Json(Uploaded {
            id,
            content_type: content_type.into(),
            size,
            name,
        }),
    ))
}

/// Store a picture the server was given (an import's, say) as `user`'s
/// upload. Returns its `src` for an image block, or None when the bytes are
/// not a picture or are too large. Out of space is an error.
pub async fn store_picture(
    state: &AppState,
    workspace: Uuid,
    user: Uuid,
    bytes: bytes::Bytes,
    name: &str,
) -> ApiResult<Option<String>> {
    if sniff_image(&bytes).is_none() {
        return Ok(None);
    }
    Ok(store_bytes(state, workspace, user, bytes, name)
        .await?
        .map(|(src, _, _)| src))
}

/// Store any file the server was given (an import's attachment) as `user`'s
/// upload. Returns its `src`, size, and whether it is a picture; None when
/// it is empty or too large. Out of space is an error.
pub async fn store_bytes(
    state: &AppState,
    workspace: Uuid,
    user: Uuid,
    bytes: bytes::Bytes,
    name: &str,
) -> ApiResult<Option<(String, i64, bool)>> {
    if bytes.is_empty() || bytes.len() as u64 > state.max_upload_bytes {
        return Ok(None);
    }
    let picture = sniff_image(&bytes);
    let content_type = picture.unwrap_or_else(|| sniff_other(&bytes));
    let db = state.db()?;
    let size = bytes.len() as i64;
    if doctree_db::workspace_file_bytes(db, workspace).await? + size > WORKSPACE_QUOTA_BYTES {
        return Err(out_of_space());
    }
    let id = Uuid::new_v4();
    let key = format!("{workspace}/{id}");
    state
        .files
        .put(&StorePath::from(key.as_str()), bytes.into())
        .await
        .map_err(|e| ApiError::internal(format!("storing a file: {e}")))?;
    doctree_db::create_file(
        db,
        id,
        workspace,
        user,
        &key,
        content_type,
        size,
        &clean_name(name),
    )
    .await?;
    Ok(Some((
        format!("doctree-file:{workspace}/{id}"),
        size,
        picture.is_some(),
    )))
}

/// `GET /api/workspaces/{id}/files/{file}`.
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
    // Files never change once uploaded.
    serve(&state, &row, "private, max-age=31536000, immutable").await
}

/// A stored file as a response, streamed from the store. Pictures show in
/// place; anything else is a download, whatever it claims to be.
pub async fn serve(
    state: &AppState,
    row: &doctree_db::FileRow,
    cache: &'static str,
) -> ApiResult<Response> {
    let got = state
        .files
        .get(&StorePath::from(row.object_key.as_str()))
        .await
        .map_err(|e| ApiError::internal(format!("reading a file: {e}")))?;
    let picture = row.content_type.starts_with("image/");
    let mut headers = HeaderMap::new();
    let ct = if picture {
        HeaderValue::from_str(&row.content_type)
            .unwrap_or(HeaderValue::from_static("application/octet-stream"))
    } else {
        HeaderValue::from_static("application/octet-stream")
    };
    headers.insert(header::CONTENT_TYPE, ct);
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(row.size_bytes));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; sandbox"),
    );
    if !picture && let Ok(v) = HeaderValue::from_str(&attachment(&row.name)) {
        headers.insert(header::CONTENT_DISPOSITION, v);
    }
    Ok((headers, Body::from_stream(got.into_stream())).into_response())
}

/// `Content-Disposition` for a download keeping its name (RFC 6266): an ASCII
/// stand-in, and the real name percent-encoded.
fn attachment(name: &str) -> String {
    let name = if name.is_empty() { "file" } else { name };
    let ascii: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() && c != '"' && c != '\\' || c == ' ' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let mut encoded = String::new();
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            encoded.push(b as char);
        } else {
            encoded.push_str(&format!("%{b:02X}"));
        }
    }
    format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{encoded}")
}

// ---- unused files ----------------------------------------------------------

/// Adds to `out` the ids of this workspace's files that `blob` mentions. Pages
/// and databases store files as `doctree-file:<workspace>/<id>`; in a Yjs
/// update a string is kept whole, so the bytes can be searched as they are.
pub fn mentioned_files(blob: &[u8], workspace: Uuid, out: &mut std::collections::HashSet<Uuid>) {
    let needle = format!("doctree-file:{workspace}/");
    let needle = needle.as_bytes();
    let mut at = 0;
    while at + needle.len() + 36 <= blob.len() {
        let Some(found) = blob[at..].windows(needle.len()).position(|w| w == needle) else {
            break;
        };
        let start = at + found + needle.len();
        if let Some(id) = blob
            .get(start..start + 36)
            .and_then(|b| std::str::from_utf8(b).ok())
            .and_then(|s| Uuid::parse_str(s).ok())
        {
            out.insert(id);
        }
        at = start;
    }
}

/// Deletes the files uploaded more than `grace` ago that nothing refers to
/// any more: no page, database or saved version of their workspace mentions
/// them. The grace leaves time for what may still bring a file back: undo on
/// a device, edits made offline and not yet synced, a version not yet saved.
/// Returns how many went.
pub async fn sweep(
    db: &doctree_db::PgPool,
    store: &dyn ObjectStore,
    grace: std::time::Duration,
) -> anyhow::Result<usize> {
    let old = doctree_db::files_older_than(db, grace.as_secs_f64()).await?;
    let mut gone = 0;
    let mut i = 0;
    while i < old.len() {
        let workspace = old[i].0;
        let end = old[i..]
            .iter()
            .position(|f| f.0 != workspace)
            .map_or(old.len(), |n| i + n);
        let mut used = std::collections::HashSet::new();
        doctree_db::each_workspace_blob(db, workspace, |b| {
            mentioned_files(b, workspace, &mut used)
        })
        .await?;
        for (_, id, key) in &old[i..end] {
            if used.contains(id) {
                continue;
            }
            // The record first: a file without one is unreachable, the reverse would be a broken link.
            doctree_db::delete_file(db, workspace, *id).await?;
            match store.delete(&StorePath::from(key.as_str())).await {
                Ok(()) | Err(object_store::Error::NotFound { .. }) => {}
                Err(e) => tracing::warn!(%key, "deleting an unused file: {e}"),
            }
            gone += 1;
        }
        i = end;
    }
    Ok(gone)
}

/// Looks for unused files every few hours, the first time a few minutes after starting.
pub fn spawn_sweeper(
    db: doctree_db::PgPool,
    store: Arc<dyn ObjectStore>,
    grace: std::time::Duration,
) {
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(300)).await;
        let mut tick = tokio::time::interval(SWEEP_EVERY);
        loop {
            tick.tick().await;
            match sweep(&db, store.as_ref(), grace).await {
                Ok(0) => {}
                Ok(n) => tracing::info!(n, "deleted unused files"),
                Err(e) => tracing::warn!("looking for unused files: {e}"),
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::{attachment, clean_name, mentioned_files, sniff_image};
    use uuid::Uuid;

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

    #[test]
    fn names_lose_paths_and_control_characters() {
        assert_eq!(clean_name("../../etc/passwd"), "passwd");
        assert_eq!(clean_name("C:\\Users\\me\\Report Q1.pdf"), "Report Q1.pdf");
        assert_eq!(clean_name("bad\nname.txt"), "badname.txt");
        assert_eq!(clean_name(".."), "file");
        assert_eq!(clean_name(""), "file");
    }

    #[test]
    fn downloads_keep_their_names() {
        assert_eq!(
            attachment("Q1 plan.pdf"),
            "attachment; filename=\"Q1 plan.pdf\"; filename*=UTF-8''Q1%20plan.pdf"
        );
        assert_eq!(
            attachment("résumé \"v2\".pdf"),
            "attachment; filename=\"r_sum_ _v2_.pdf\"; filename*=UTF-8''r%C3%A9sum%C3%A9%20%22v2%22.pdf"
        );
    }

    #[test]
    fn finds_the_files_a_doc_mentions() {
        let ws = Uuid::new_v4();
        let other = Uuid::new_v4();
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        let mut blob = b"\x01\x02junk".to_vec();
        blob.extend(format!("\x2cdoctree-file:{ws}/{a}\x00").bytes());
        blob.extend(format!("doctree-file:{other}/{b}").bytes());
        blob.extend(format!("doctree-file:{ws}/not-a-uuid").bytes());
        blob.extend(format!("doctree-file:{ws}/{b}").bytes());
        let mut found = std::collections::HashSet::new();
        mentioned_files(&blob, ws, &mut found);
        assert_eq!(found, [a, b].into());
        // Cut short: nothing.
        let mut none = std::collections::HashSet::new();
        mentioned_files(
            &format!("doctree-file:{ws}/{a}").as_bytes()[..60],
            ws,
            &mut none,
        );
        assert!(none.is_empty());
    }
}
