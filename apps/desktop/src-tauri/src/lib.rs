//! Doctree's desktop and mobile shell. It loads the Solid UI from `apps/web`
//! and gives it durable local storage (SQLite) for Yjs docs.

mod store;

use tauri::ipc::{InvokeBody, Request, Response};
use tauri::{Manager, State};

use store::DocStore;

type CmdResult<T> = Result<T, String>;

fn oid_header(request: &Request<'_>) -> CmdResult<String> {
    request
        .headers()
        .get("x-oid")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned)
        .ok_or_else(|| "missing x-oid header".into())
}

fn raw_body<'a>(request: &'a Request<'_>) -> CmdResult<&'a [u8]> {
    match request.body() {
        InvokeBody::Raw(bytes) => Ok(bytes),
        InvokeBody::Json(_) => Err("expected a binary body".into()),
    }
}

#[tauri::command]
fn app_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// All stored updates for a doc, framed as `[u32 LE len][bytes]...`.
#[tauri::command]
fn doc_load(store: State<'_, DocStore>, oid: String) -> CmdResult<Response> {
    let chunks = store.load(&oid).map_err(|e| e.to_string())?;
    Ok(Response::new(store::frame(&chunks)))
}

#[tauri::command]
fn doc_append(store: State<'_, DocStore>, request: Request<'_>) -> CmdResult<i64> {
    let oid = oid_header(&request)?;
    store
        .append(&oid, raw_body(&request)?)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn doc_compact(store: State<'_, DocStore>, request: Request<'_>) -> CmdResult<i64> {
    let oid = oid_header(&request)?;
    let replaces = request
        .headers()
        .get("x-replaces")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .split(',')
        .filter(|s| !s.is_empty())
        .map(|s| s.parse::<i64>().map_err(|e| e.to_string()))
        .collect::<CmdResult<Vec<_>>>()?;
    store
        .compact(&oid, raw_body(&request)?, &replaces)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn doc_remove(store: State<'_, DocStore>, oid: String) -> CmdResult<()> {
    store.remove(&oid).map_err(|e| e.to_string())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            let dir = app.path().app_data_dir()?;
            std::fs::create_dir_all(&dir)?;
            app.manage(DocStore::open(&dir.join("doctree.db"))?);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            app_version,
            doc_load,
            doc_append,
            doc_compact,
            doc_remove
        ])
        .run(tauri::generate_context!())
        .expect("error while running Doctree");
}
