//! Backups of a workspace, and restoring one.
//!
//! A backup is a ZIP: `manifest.json`, each doc's state as one Yjs update
//! (`docs/<id>`), each stored file (`files/<id>`), and since version 2
//! `records.json` (people, members, comments, saved versions, published pages,
//! reminders, synced blocks' homes; since version 3 groups and restricted
//! pages with their lists) with each saved version's state
//! (`versions/<id>`). API tokens, webhooks (their secrets), AI keys (sealed
//! with this server's key), invitations and the audit log stay behind. The owner who makes it
//! gets every page but other members' private ones (those stay private even
//! from the owner); their own private pages come along.
//!
//! Restoring makes the workspace again on a server that does not have it (a
//! new server, or after losing the database), with the same ids: pages, links
//! and files refer to each other by id, inside the docs. The person restoring
//! becomes its owner. Their private pages come back only if they made the
//! backup. Nobody else is made a member: the former members are listed, to
//! be invited again (an invitation is how someone agrees to join). Groups
//! come back empty, and restricted pages keep their groups' entries and the
//! restorer's: those invited again are put back in groups by an admin.

use std::io::{Read, Seek, SeekFrom, Write};

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt;
use object_store::path::Path as StorePath;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zip::write::SimpleFileOptions;

use crate::AppState;
use crate::api::caller::Caller;
use crate::auth::AuthUser;
use crate::error::{ApiError, ApiResult};

pub const FORMAT: &str = "doctree-backup";
pub const VERSION: u32 = 3;
/// The largest backup restored (the upload is written to disk as it comes).
pub const MAX_RESTORE: u64 = 8 * 1024 * 1024 * 1024;
/// The largest doc in a backup.
const MAX_DOC: u64 = 512 * 1024 * 1024;
const KINDS: [&str; 6] = ["folder", "user", "document", "database", "row", "block"];

#[derive(Debug, Serialize, Deserialize, utoipa::ToSchema)]
pub struct Manifest {
    pub format: String,
    pub version: u32,
    pub workspace: ManifestWorkspace,
    /// When it was made (RFC 3339).
    pub exported_at: String,
    /// Who made it: their private pages are in it.
    pub exported_by: Uuid,
    pub docs: Vec<ManifestDoc>,
    pub files: Vec<ManifestFile>,
}

#[derive(Debug, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ManifestWorkspace {
    pub id: Uuid,
    pub name: String,
    pub icon: String,
}

#[derive(Debug, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ManifestDoc {
    pub oid: Uuid,
    pub kind: String,
    /// Private to whoever made the backup.
    pub private: bool,
}

#[derive(Debug, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ManifestFile {
    pub id: Uuid,
    pub name: String,
    pub content_type: String,
    pub size: i64,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct Restored {
    pub workspace_id: Uuid,
    pub name: String,
    pub docs: usize,
    pub files: usize,
    /// Private pages of the person who made the backup, left out (someone else restored it).
    pub private_left_out: usize,
    /// Comments, versions, published pages and reminders brought back.
    #[schema(value_type = Object)]
    pub records: doctree_db::RestoredRecords,
    /// The workspace's other people when it was backed up: invite them again.
    pub former_members: Vec<FormerMember>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct FormerMember {
    pub email: String,
    pub name: String,
    /// member or guest (a former owner is a member now).
    pub role: String,
}

/// The people to invite again: the members in `records` but whoever restores it, and bots.
fn former_members(records: &serde_json::Value, restorer_email: &str) -> Vec<FormerMember> {
    let people: std::collections::HashMap<&str, &serde_json::Value> = records["people"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| Some((p["id"].as_str()?, p)))
        .collect();
    let mut out: Vec<FormerMember> = records["members"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let p = people.get(m["user_id"].as_str()?)?;
            let email = p["email"].as_str()?;
            if p["bot"].as_bool() == Some(true) || email.eq_ignore_ascii_case(restorer_email) {
                return None;
            }
            Some(FormerMember {
                email: email.to_owned(),
                name: p["name"].as_str().unwrap_or("").to_owned(),
                role: match m["role"].as_str() {
                    Some("guest") => "guest".into(),
                    Some("admin") => "admin".into(),
                    _ => "member".into(),
                },
            })
        })
        .collect();
    out.sort_by(|a, b| a.email.cmp(&b.email));
    out
}

fn zip_error(e: impl std::fmt::Display) -> ApiError {
    ApiError::internal(format!("writing the backup: {e}"))
}

fn bad_backup(why: impl Into<String>) -> ApiError {
    ApiError::bad_request("bad_backup", why.into())
}

/// Run blocking work on the archive, handing it back.
async fn blocking<T: Send + 'static, A: Send + 'static>(
    archive: A,
    work: impl FnOnce(&mut A) -> ApiResult<T> + Send + 'static,
) -> ApiResult<(A, T)> {
    tokio::task::spawn_blocking(move || {
        let mut archive = archive;
        let out = work(&mut archive)?;
        Ok((archive, out))
    })
    .await
    .map_err(ApiError::internal)?
}

#[utoipa::path(
    get,
    path = "/api/v1/workspaces/{workspace}/backup",
    tag = "workspace",
    params(("workspace" = Uuid, Path)),
    responses(
        (status = 200, description = "The backup, a ZIP file", content_type = "application/zip"),
        (status = 403, body = crate::api::ErrorBody, description = "Owners only")
    ),
    security(("token" = []))
)]
/// A backup of the workspace, for its owner: every page, database and file
/// (but other members' private pages), as a ZIP to restore elsewhere.
pub async fn backup(
    State(state): State<AppState>,
    caller: Caller,
    Path(workspace): Path<Uuid>,
) -> ApiResult<Response> {
    caller.check(&state, workspace).await?;
    if !crate::workspaces::is_admin(
        &crate::workspaces::require_role(&state, workspace, caller.user).await?,
    ) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "owners_only",
            "Only the workspace's owner can make a backup.",
        ));
    }
    let db = state.db()?;
    let ws = doctree_db::workspaces_of(db, caller.user)
        .await?
        .into_iter()
        .find(|w| w.id == workspace)
        .ok_or_else(ApiError::forbidden)?;
    let docs = doctree_db::workspace_docs(db, workspace, caller.user).await?;
    let files = doctree_db::workspace_files(db, workspace).await?;

    let file = tempfile::tempfile().map_err(zip_error)?;
    let mut zip = zip::ZipWriter::new(file);
    let packed = SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .large_file(true);
    let stored = SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Stored)
        .large_file(true);

    let mut listed = Vec::new();
    let kinds: std::collections::HashMap<Uuid, (String, Option<Uuid>)> =
        docs.iter().map(|(o, k, w)| (*o, (k.clone(), *w))).collect();
    let oids: Vec<Uuid> = docs.iter().map(|(o, ..)| *o).collect();
    for chunk in oids.chunks(500) {
        let read = doctree_db::docs_for_reading(db, workspace, caller.user, chunk).await?;
        let (z, names) = blocking(zip, move |zip| {
            let mut names = Vec::new();
            for (oid, state, updates) in read {
                // One update with everything: the stored state and what is not compacted yet.
                let merged =
                    doctree_collab::compact(&state, &updates).map_err(ApiError::internal)?;
                zip.start_file(format!("docs/{oid}"), packed)
                    .map_err(zip_error)?;
                zip.write_all(&merged.state).map_err(zip_error)?;
                names.push(oid);
            }
            Ok(names)
        })
        .await?;
        zip = z;
        for oid in names {
            let (kind, owner) = kinds[&oid].clone();
            listed.push(ManifestDoc {
                oid,
                kind,
                private: owner.is_some(),
            });
        }
    }

    // Everything else about the docs, and the saved versions' states.
    let doc_ids: Vec<Uuid> = listed.iter().map(|d| d.oid).collect();
    let records = doctree_db::backup_records(db, workspace, &doc_ids).await?;
    let version_ids: Vec<i64> = serde_json::from_str::<serde_json::Value>(&records)
        .map_err(zip_error)?["versions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v["id"].as_i64())
        .collect();
    let (z, ()) = blocking(zip, move |zip| {
        zip.start_file("records.json", packed).map_err(zip_error)?;
        zip.write_all(records.as_bytes()).map_err(zip_error)
    })
    .await?;
    zip = z;
    for chunk in version_ids.chunks(50) {
        let states = doctree_db::version_states(db, chunk).await?;
        let (z, ()) = blocking(zip, move |zip| {
            for (id, state) in states {
                zip.start_file(format!("versions/{id}"), packed)
                    .map_err(zip_error)?;
                zip.write_all(&state).map_err(zip_error)?;
            }
            Ok(())
        })
        .await?;
        zip = z;
    }

    let mut listed_files = Vec::new();
    for f in files {
        let got = match state
            .files
            .get(&StorePath::from(f.object_key.as_str()))
            .await
        {
            Ok(got) => got,
            // A file the store lost: the backup goes on without it.
            Err(e) => {
                tracing::warn!(file = %f.id, error = %e, "backup: file missing from the store");
                continue;
            }
        };
        let id = f.id;
        let (z, ()) = blocking(zip, move |zip| {
            zip.start_file(format!("files/{id}"), stored)
                .map_err(zip_error)?;
            Ok(())
        })
        .await?;
        zip = z;
        let mut stream = got.into_stream();
        let mut size = 0i64;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| ApiError::internal(format!("reading a file: {e}")))?;
            size += chunk.len() as i64;
            let (z, ()) =
                blocking(zip, move |zip| zip.write_all(&chunk).map_err(zip_error)).await?;
            zip = z;
        }
        listed_files.push(ManifestFile {
            id: f.id,
            name: f.name,
            content_type: f.content_type,
            size,
        });
    }

    let manifest = Manifest {
        format: FORMAT.into(),
        version: VERSION,
        workspace: ManifestWorkspace {
            id: workspace,
            name: ws.name.clone(),
            icon: ws.icon.clone(),
        },
        exported_at: crate::api::rfc3339(crate::api::store::now_ms()),
        exported_by: caller.user,
        docs: listed,
        files: listed_files,
    };
    let (docs_count, files_count) = (manifest.docs.len(), manifest.files.len());
    let json = serde_json::to_vec_pretty(&manifest).map_err(zip_error)?;
    let (file, len) = tokio::task::spawn_blocking(move || -> ApiResult<_> {
        zip.start_file("manifest.json", packed).map_err(zip_error)?;
        zip.write_all(&json).map_err(zip_error)?;
        let mut file = zip.finish().map_err(zip_error)?;
        let len = file.seek(SeekFrom::End(0)).map_err(zip_error)?;
        file.seek(SeekFrom::Start(0)).map_err(zip_error)?;
        Ok((file, len))
    })
    .await
    .map_err(ApiError::internal)??;

    // Stream it from the temporary file (gone once the response is sent).
    let stream = async_stream(file);
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/zip"),
    );
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
    let day = time::OffsetDateTime::now_utc().date();
    let name: String = ws
        .name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .take(60)
        .collect();
    if let Ok(v) = HeaderValue::from_str(&format!(
        "attachment; filename=\"doctree-backup-{name}-{day}.zip\""
    )) {
        headers.insert(header::CONTENT_DISPOSITION, v);
    }
    crate::audit::record(
        &state,
        workspace,
        Some(caller.user),
        "workspace.backed_up",
        serde_json::json!({"docs": docs_count, "files": files_count}),
    )
    .await;
    Ok((headers, Body::from_stream(stream)).into_response())
}

/// A file's bytes as a stream, read in chunks off the async threads.
fn async_stream(
    file: std::fs::File,
) -> impl futures_util::Stream<Item = Result<Vec<u8>, std::io::Error>> + Send {
    futures_util::stream::try_unfold(tokio::fs::File::from_std(file), |mut f| async move {
        use tokio::io::AsyncReadExt;
        let mut buf = vec![0u8; 256 * 1024];
        let n = f.read(&mut buf).await?;
        if n == 0 {
            return Ok(None);
        }
        buf.truncate(n);
        Ok(Some((buf, f)))
    })
}

/// Read an entry whole, refusing more than `max` bytes.
fn read_entry(
    archive: &mut zip::ZipArchive<std::fs::File>,
    name: &str,
    max: u64,
) -> ApiResult<Vec<u8>> {
    let entry = archive
        .by_name(name)
        .map_err(|_| bad_backup(format!("The backup has no {name}.")))?;
    if entry.size() > max {
        return Err(bad_backup(format!("{name} is too large.")));
    }
    let mut out = Vec::with_capacity(entry.size() as usize);
    entry
        .take(max + 1)
        .read_to_end(&mut out)
        .map_err(|e| bad_backup(format!("{name} is damaged: {e}")))?;
    if out.len() as u64 > max {
        return Err(bad_backup(format!("{name} is too large.")));
    }
    Ok(out)
}

#[utoipa::path(
    post,
    path = "/api/v1/workspaces/restore",
    tag = "workspace",
    request_body(content = Vec<u8>, content_type = "application/zip", description = "A backup made by GET .../backup"),
    responses(
        (status = 201, body = Restored),
        (status = 400, body = crate::api::ErrorBody, description = "Not a backup, or damaged"),
        (status = 409, body = crate::api::ErrorBody, description = "This workspace is on this server already")
    ),
    security(("token" = []))
)]
/// Make a workspace again from a backup, on a server that does not have it.
/// Signed-in people only (not API tokens): they become its owner.
pub async fn restore(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    body: Body,
) -> ApiResult<(StatusCode, axum::Json<Restored>)> {
    let db = state.db()?;
    // To disk as it comes: a backup can be larger than memory.
    let mut file = tokio::fs::File::from_std(tempfile::tempfile().map_err(ApiError::internal)?);
    let mut total = 0u64;
    let mut stream = body.into_data_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| bad_backup(format!("The upload stopped: {e}")))?;
        total += chunk.len() as u64;
        if total > MAX_RESTORE {
            return Err(ApiError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "too_large",
                "Backups up to 8 GB can be restored.",
            ));
        }
        tokio::io::AsyncWriteExt::write_all(&mut file, &chunk)
            .await
            .map_err(ApiError::internal)?;
    }
    let mut file = file.into_std().await;
    file.seek(SeekFrom::Start(0)).map_err(ApiError::internal)?;

    // Read and check everything before anything is written.
    let (archive, (manifest, docs, records, versions)) = blocking(file, |file| {
        let mut archive = zip::ZipArchive::new(file.try_clone().map_err(ApiError::internal)?)
            .map_err(|_| bad_backup("This is not a Doctree backup (not a ZIP file)."))?;
        let manifest: Manifest = serde_json::from_slice(&read_entry(
            &mut archive,
            "manifest.json",
            64 * 1024 * 1024,
        )?)
        .map_err(|e| bad_backup(format!("The backup's manifest cannot be read: {e}")))?;
        if manifest.format != FORMAT {
            return Err(bad_backup("This is not a Doctree backup."));
        }
        if manifest.version > VERSION {
            return Err(bad_backup(
                "This backup was made by a newer Doctree: update this server first.",
            ));
        }
        if !manifest
            .docs
            .iter()
            .any(|d| d.oid == manifest.workspace.id && d.kind == "folder")
        {
            return Err(bad_backup("The backup has no page tree."));
        }
        let mut docs = Vec::new();
        for d in &manifest.docs {
            if !KINDS.contains(&d.kind.as_str()) {
                return Err(bad_backup(format!("A doc of an unknown kind: {}.", d.kind)));
            }
            let bytes = read_entry(&mut archive, &format!("docs/{}", d.oid), MAX_DOC)?;
            let merged = doctree_collab::compact(&bytes, &[])
                .map_err(|e| bad_backup(format!("A page in the backup is damaged: {e}")))?;
            docs.push(merged);
        }
        for f in &manifest.files {
            let entry = archive
                .by_name(&format!("files/{}", f.id))
                .map_err(|_| bad_backup(format!("The backup has no file {}.", f.id)))?;
            if entry.size() as i64 != f.size {
                return Err(bad_backup(format!("The file {} is damaged.", f.id)));
            }
        }
        // Version 2 on: the records, and the saved versions' states.
        let mut records = None;
        let mut versions = Vec::new();
        if manifest.version >= 2 {
            let text = String::from_utf8(read_entry(&mut archive, "records.json", MAX_DOC)?)
                .map_err(|_| bad_backup("records.json is damaged."))?;
            let json: serde_json::Value = serde_json::from_str(&text)
                .map_err(|e| bad_backup(format!("records.json is damaged: {e}")))?;
            for v in json["versions"].as_array().into_iter().flatten() {
                let (Some(id), Some(oid), Some(at)) = (
                    v["id"].as_i64(),
                    v["oid"].as_str().and_then(|o| o.parse::<Uuid>().ok()),
                    v["created_at"].as_str(),
                ) else {
                    return Err(bad_backup("records.json lists a version it cannot."));
                };
                let state = read_entry(&mut archive, &format!("versions/{id}"), MAX_DOC)?;
                versions.push((oid, at.to_owned(), state));
            }
            records = Some((text, json));
        }
        Ok((archive, (manifest, docs, records, versions)))
    })
    .await
    .map(|(_, (archive, out))| (archive, out))?;
    let mut archive = archive;

    let ws = manifest.workspace.id;
    // The private pages of whoever made it: only for them.
    let mine = manifest.exported_by == user;
    let keep: Vec<usize> = (0..manifest.docs.len())
        .filter(|&i| mine || !manifest.docs[i].private)
        .collect();
    let oids: Vec<Uuid> = keep.iter().map(|&i| manifest.docs[i].oid).collect();
    let file_ids: Vec<Uuid> = manifest.files.iter().map(|f| f.id).collect();
    if doctree_db::restore_clashes(db, ws, &oids, &file_ids).await? {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "already_here",
            "This workspace (or some of it) is on this server already. Backups are restored on a server that does not have them.",
        ));
    }

    // Files first: if anything fails later, they are removed again.
    let mut stored: Vec<StorePath> = Vec::new();
    let result: ApiResult<doctree_db::RestoredRecords> = async {
        for f in &manifest.files {
            let name = format!("files/{}", f.id);
            let (a, bytes) = blocking(archive, move |a| {
                let mut entry = a
                    .by_name(&name)
                    .map_err(|_| bad_backup(format!("The backup has no {name}.")))?;
                let mut out = Vec::with_capacity(entry.size() as usize);
                entry
                    .read_to_end(&mut out)
                    .map_err(|e| bad_backup(format!("{name} is damaged: {e}")))?;
                Ok(out)
            })
            .await?;
            archive = a;
            let path = StorePath::from(format!("{ws}/{}", f.id));
            state
                .files
                .put(&path, bytes.into())
                .await
                .map_err(|e| ApiError::internal(format!("storing a file: {e}")))?;
            stored.push(path);
        }
        let mut tx = db.begin().await?;
        doctree_db::restore_workspace(
            &mut tx,
            ws,
            &manifest.workspace.name,
            &manifest.workspace.icon,
            user,
        )
        .await?;
        for &i in &keep {
            let d = &manifest.docs[i];
            let owner = d.private.then_some(user);
            doctree_db::restore_doc(
                &mut tx,
                d.oid,
                ws,
                &d.kind,
                &docs[i].state,
                &docs[i].state_vector,
                owner,
            )
            .await?;
        }
        for f in &manifest.files {
            doctree_db::restore_file(
                &mut tx,
                f.id,
                ws,
                user,
                &format!("{ws}/{}", f.id),
                &f.content_type,
                f.size,
                &f.name,
            )
            .await?;
        }
        let restored = match &records {
            Some((text, _)) => {
                doctree_db::restore_records(&mut tx, ws, user, text, &oids, &versions).await?
            }
            None => doctree_db::RestoredRecords::default(),
        };
        tx.commit().await?;
        Ok(restored)
    }
    .await;
    let restored = match result {
        Ok(r) => r,
        Err(e) => {
            for path in stored {
                let _ = state.files.delete(&path).await;
            }
            return Err(e);
        }
    };
    let me = doctree_db::user_by_id(db, user)
        .await?
        .ok_or_else(ApiError::unauthorized)?;
    let former = records
        .as_ref()
        .map(|(_, json)| former_members(json, &me.email))
        .unwrap_or_default();
    crate::audit::record(
        &state,
        ws,
        Some(user),
        "workspace.restored",
        serde_json::json!({
            "exported_at": manifest.exported_at,
            "docs": keep.len(),
            "files": manifest.files.len(),
            "private_left_out": manifest.docs.len() - keep.len(),
            "comments": restored.comments,
            "versions": restored.versions,
            "published": restored.published,
            "reminders": restored.reminders,
            "restricted": restored.restricted,
            "groups": restored.groups,
        }),
    )
    .await;
    Ok((
        StatusCode::CREATED,
        axum::Json(Restored {
            workspace_id: ws,
            name: manifest.workspace.name.clone(),
            docs: keep.len(),
            files: manifest.files.len(),
            private_left_out: manifest.docs.len() - keep.len(),
            records: restored,
            former_members: former,
        }),
    ))
}
