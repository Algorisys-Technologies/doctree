//! Databases: their fields and views, and their rows with every cell worked
//! out as the app shows it (formulas and rollups included).

use std::collections::HashMap;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use doctree_collab::database::{
    self, CellContext, DatabaseData, DatabaseSchema, FieldInfo, NewField, RollupConfig, RowData,
};
use doctree_collab::markdown;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;
use yrs::Transact;

use super::caller::Caller;
use super::pages::Folders;
use super::store::{Place, Store, new_doc, now_ms};
use super::{ErrorBody, rfc3339};
use crate::AppState;
use crate::access::AccessLevel;
use crate::error::{ApiError, ApiResult};

/// Most rows made or read in one request.
const MAX_ROWS_WRITTEN: usize = 500;
const MAX_ROWS_READ: usize = 1000;
const DEFAULT_ROWS_READ: usize = 100;

#[derive(Debug, Serialize, ToSchema)]
pub struct SelectOption {
    pub id: String,
    pub name: String,
    pub color: String,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct Rollup {
    /// A relation field of this database.
    pub relation_field: Option<String>,
    /// A field of the related database.
    pub target_field: Option<String>,
    /// show, count, countValues, sum, average, min or max.
    pub calc: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Field {
    pub id: String,
    pub name: String,
    /// text, number, select, multiSelect, checkbox, date, url, checklist,
    /// media, person, relation, rollup, formula, createdTime, editedTime,
    /// createdBy or editedBy.
    #[serde(rename = "type")]
    pub kind: String,
    /// The row's title. There is exactly one.
    pub primary: bool,
    /// Worked out by Doctree; cannot be written.
    pub computed: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<SelectOption>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relation_database_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rollup: Option<Rollup>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub formula: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Sort {
    pub field_id: String,
    pub desc: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Filter {
    pub field_id: String,
    pub op: String,
    #[schema(value_type = Option<Object>)]
    pub value: Option<Value>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct View {
    pub id: String,
    pub name: String,
    /// grid, board, calendar, gallery, list or timeline.
    pub layout: String,
    /// Shown fields, in order.
    pub fields: Vec<String>,
    pub sorts: Vec<Sort>,
    pub filters: Vec<Filter>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_by: Option<String>,
    /// Calendars and timelines: the date that places a row (a timeline's start).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub date_field: Option<String>,
    /// Timelines: the date a row's bar ends (none: one day).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_field: Option<String>,
    /// Galleries: the media field whose first picture tops each card.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cover_field: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Database {
    pub id: String,
    pub name: String,
    /// The title first, then in the first view's order.
    pub fields: Vec<Field>,
    pub views: Vec<View>,
    pub row_count: usize,
}

fn field_view(f: &FieldInfo) -> Field {
    Field {
        id: f.id.clone(),
        name: f.name.clone(),
        kind: f.kind.clone(),
        primary: f.primary,
        computed: database::is_computed(&f.kind),
        options: if matches!(f.kind.as_str(), "select" | "multiSelect") {
            f.options
                .iter()
                .map(|o| SelectOption {
                    id: o.id.clone(),
                    name: o.name.clone(),
                    color: o.color.clone(),
                })
                .collect()
        } else {
            Vec::new()
        },
        relation_database_id: f.relation.clone(),
        rollup: f.rollup.as_ref().map(|r| Rollup {
            relation_field: r.relation_field.clone(),
            target_field: r.target_field.clone(),
            calc: r.calc.clone(),
        }),
        formula: f.formula.clone(),
    }
}

fn database_view(id: Uuid, name: &str, db: &DatabaseSchema) -> Database {
    Database {
        id: id.to_string(),
        name: name.to_owned(),
        fields: db.ordered_fields().into_iter().map(field_view).collect(),
        views: db
            .views
            .iter()
            .map(|v| View {
                id: v.id.clone(),
                name: v.name.clone(),
                layout: v.layout.clone(),
                fields: v
                    .field_order
                    .iter()
                    .filter(|f| {
                        db.fields.get(*f).is_some_and(|f| f.primary) || !v.hidden.contains(f)
                    })
                    .cloned()
                    .collect(),
                sorts: v
                    .sorts
                    .iter()
                    .map(|s| Sort {
                        field_id: s.field_id.clone(),
                        desc: s.desc,
                    })
                    .collect(),
                filters: v
                    .filters
                    .iter()
                    .map(|f| Filter {
                        field_id: f.field_id.clone(),
                        op: f.op.clone(),
                        value: f.value.clone(),
                    })
                    .collect(),
                group_by: v.group_by.clone(),
                date_field: v.date_field.clone(),
                end_field: v.end_field.clone(),
                cover_field: v.cover_field.clone(),
            })
            .collect(),
        row_count: db.rows.len(),
    }
}

/// A database the caller may read: its page name and schema, where it lives
/// (its new rows go there too), and what the caller may do.
pub(super) struct Opened {
    pub(super) name: String,
    pub(super) schema: Arc<DatabaseSchema>,
    pub(super) place: Place,
    pub(super) level: AccessLevel,
}

pub(super) async fn open(store: &Store<'_>, id: Uuid) -> ApiResult<Opened> {
    let folders = Folders::load(store).await?;
    let (_, _, meta) = folders.live(id).map_err(|_| no_database())?;
    if meta.kind != "database" {
        return Err(no_database());
    }
    let name = meta.name.clone();
    let db = store.state.db()?;
    let version = doctree_db::collab_version(db, id)
        .await?
        .filter(|v| v.workspace_id == store.workspace && v.kind == "database")
        .ok_or_else(no_database)?;
    let level =
        crate::access::doc_level(store.state, version.owner_id, version.scope_id, store.user)
            .await?
            .ok_or_else(no_database)?;
    let place = Place::of(version.owner_id, version.scope_id);
    let key = (version.compacted_seq, version.pending, version.last_seq);
    if let Some(schema) = schemas().get(id, key) {
        return Ok(Opened {
            name,
            schema,
            place,
            level,
        });
    }
    // Read after the version: what is read is at least as new as the version it is kept under.
    let loaded = store.read(id).await?.ok_or_else(no_database)?;
    let schema = Arc::new(database::read_database(&loaded.doc.transact()));
    if schema.rows.len() >= SCHEMA_CACHE_ROWS {
        schemas().put(id, key, schema.clone());
    }
    Ok(Opened {
        name,
        schema,
        place: loaded.place,
        level: loaded.level,
    })
}

/// A database the caller may change.
pub(super) async fn open_to_write(store: &Store<'_>, id: Uuid) -> ApiResult<Opened> {
    let db = open(store, id).await?;
    crate::access::require(Some(db.level), AccessLevel::Edit)?;
    Ok(db)
}

/// Databases with at least this many rows keep their read schema: reading a
/// big database doc takes a while, and every request starts with it.
const SCHEMA_CACHE_ROWS: usize = 500;
/// Most schemas kept at once.
const MAX_SCHEMAS: usize = 32;

type Version = (i64, i64, i64);
/// A kept schema: its version, when last used, and it.
type KeptSchema = (Version, std::time::Instant, Arc<DatabaseSchema>);

#[derive(Default)]
struct Schemas {
    kept: std::sync::Mutex<HashMap<Uuid, KeptSchema>>,
}

impl Schemas {
    fn get(&self, id: Uuid, version: Version) -> Option<Arc<DatabaseSchema>> {
        let mut kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        let entry = kept.get_mut(&id).filter(|(v, ..)| *v == version)?;
        entry.1 = std::time::Instant::now();
        Some(entry.2.clone())
    }

    fn put(&self, id: Uuid, version: Version, schema: Arc<DatabaseSchema>) {
        let mut kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        if !kept.contains_key(&id) && kept.len() >= MAX_SCHEMAS {
            let oldest = kept
                .iter()
                .min_by_key(|(_, (_, at, _))| *at)
                .map(|(k, _)| *k);
            if let Some(oldest) = oldest {
                kept.remove(&oldest);
            }
        }
        kept.insert(id, (version, std::time::Instant::now(), schema));
    }
}

fn schemas() -> &'static Schemas {
    static KEPT: std::sync::OnceLock<Schemas> = std::sync::OnceLock::new();
    KEPT.get_or_init(Schemas::default)
}

fn no_database() -> ApiError {
    ApiError::not_found("no_database", "There is no such database.")
}

fn no_row() -> ApiError {
    ApiError::not_found("no_row", "There is no such row in this database.")
}

#[utoipa::path(
    get,
    path = "/api/v1/workspaces/{workspace}/databases/{database}",
    tag = "databases",
    params(("workspace" = Uuid, Path), ("database" = Uuid, Path, description = "The database page's id")),
    responses((status = 200, body = Database), (status = 404, body = ErrorBody)),
    security(("token" = []))
)]
/// A database's fields and views.
pub async fn get(
    State(state): State<AppState>,
    caller: Caller,
    Path((workspace, id)): Path<(Uuid, Uuid)>,
) -> ApiResult<Json<Database>> {
    caller.check(&state, workspace).await?;
    let store = Store {
        state: &state,
        workspace,
        user: caller.user,
    };
    let db = open(&store, id).await?;
    Ok(Json(database_view(id, &db.name, &db.schema)))
}

// ---- computing cells -------------------------------------------------------

struct Ctx {
    dbs: HashMap<String, DatabaseData>,
    /// Members: id → (name, email).
    people: HashMap<String, (String, String)>,
}

impl CellContext for Ctx {
    fn database(&self, id: &str) -> Option<&DatabaseData> {
        self.dbs.get(id)
    }
    fn person_name(&self, id: &str) -> Option<String> {
        self.people.get(id).map(|(name, email)| {
            if name.is_empty() {
                email.clone()
            } else {
                name.clone()
            }
        })
    }
}

pub(super) async fn people(
    state: &AppState,
    workspace: Uuid,
) -> ApiResult<HashMap<String, (String, String)>> {
    Ok(doctree_db::members(state.db()?, workspace)
        .await?
        .into_iter()
        .map(|m| (m.user_id.to_string(), (m.name, m.email)))
        .collect())
}

fn parse_ids(ids: impl IntoIterator<Item = String>) -> Vec<Uuid> {
    ids.into_iter().filter_map(|id| id.parse().ok()).collect()
}

/// Rows of a database, read from their docs.
async fn read_rows(store: &Store<'_>, ids: &[String]) -> ApiResult<HashMap<String, RowData>> {
    let rows = store
        .read_many(&parse_ids(ids.iter().cloned()), |doc| {
            database::read_row(&doc.transact())
        })
        .await?;
    Ok(rows.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

/// What cells of `rows` need: the databases rollups read (only the rows they link to).
async fn context(
    store: &Store<'_>,
    id: Uuid,
    schema: &DatabaseSchema,
    rows: &HashMap<String, RowData>,
) -> ApiResult<Ctx> {
    let mut ctx = Ctx {
        dbs: HashMap::new(),
        people: people(store.state, store.workspace).await?,
    };
    let mut wanted: HashMap<String, Vec<String>> = HashMap::new();
    for f in schema.fields.values().filter(|f| f.kind == "rollup") {
        let Some(rel) = f
            .rollup
            .as_ref()
            .and_then(|r| r.relation_field.as_ref())
            .and_then(|r| schema.fields.get(r))
        else {
            continue;
        };
        let Some(other) = &rel.relation else { continue };
        let linked = wanted.entry(other.clone()).or_default();
        for row in rows.values() {
            if let Value::Array(ids) = database::read_cell(rel, row.cells.get(&rel.id)) {
                linked.extend(
                    ids.into_iter()
                        .filter_map(|v| v.as_str().map(str::to_owned)),
                );
            }
        }
    }
    for (other, mut linked) in wanted {
        linked.sort();
        linked.dedup();
        let Ok(other_id) = other.parse::<Uuid>() else {
            continue;
        };
        let data = if other_id == id {
            let mut missing: Vec<String> = linked
                .into_iter()
                .filter(|r| !rows.contains_key(r))
                .collect();
            let mut all = rows.clone();
            all.extend(read_rows(store, &std::mem::take(&mut missing)).await?);
            DatabaseData {
                schema: schema.clone(),
                rows: all,
            }
        } else {
            let Some(loaded) = store.read(other_id).await? else {
                continue;
            };
            // Read before awaiting: a transaction cannot be held across an await.
            let schema = database::read_database(&loaded.doc.transact());
            drop(loaded);
            DatabaseData {
                schema,
                rows: read_rows(store, &linked).await?,
            }
        };
        ctx.dbs.insert(other, data);
    }
    Ok(ctx)
}

/// A cell as the API gives it.
fn api_value(field: &FieldInfo, value: Value, ctx: &Ctx) -> Value {
    let option = |id: &str| {
        field
            .options
            .iter()
            .find(|o| o.id == id)
            .map(|o| json!({"id": o.id, "name": o.name, "color": o.color}))
    };
    match field.kind.as_str() {
        "select" => value.as_str().and_then(option).unwrap_or(Value::Null),
        "multiSelect" => Value::Array(
            value
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().and_then(option))
                        .collect()
                })
                .unwrap_or_default(),
        ),
        "person" | "createdBy" | "editedBy" => Value::Array(
            value
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(|id| json!({"id": id, "name": ctx.person_name(id)}))
                        .collect()
                })
                .unwrap_or_default(),
        ),
        "checklist" => Value::Array(
            database::read_checklist(&value)
                .into_iter()
                .map(|(done, text)| json!({"text": text, "done": done}))
                .collect(),
        ),
        _ => value,
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Row {
    pub id: String,
    /// The title field's text.
    pub title: String,
    /// By field id (or by name, with `keys=name`). Empty cells are left out.
    #[schema(value_type = HashMap<String, Object>)]
    pub cells: Map<String, Value>,
    pub created_at: Option<String>,
    pub created_by: Option<String>,
    pub edited_at: Option<String>,
    pub edited_by: Option<String>,
}

fn row_view(
    schema: &DatabaseSchema,
    id: &str,
    row: Option<&RowData>,
    ctx: &Ctx,
    by_name: bool,
) -> Row {
    let created = schema.rows.get(id).cloned().unwrap_or((None, None));
    let mut cells = Map::new();
    let mut title = String::new();
    for f in schema.ordered_fields() {
        let value = match f.kind.as_str() {
            // Full times for programs; the app shows them to the minute.
            "createdTime" => created
                .0
                .map_or(Value::Null, |ms| Value::String(rfc3339(ms))),
            "editedTime" => row
                .and_then(|r| r.edited_at)
                .or(created.0)
                .map_or(Value::Null, |ms| Value::String(rfc3339(ms))),
            _ => schema.cell(f, id, row, ctx),
        };
        if f.primary {
            title = database::cell_text(f, &value, ctx);
        }
        let value = api_value(f, value, ctx);
        let empty = value.is_null()
            || value.as_str() == Some("")
            || value.as_array().is_some_and(Vec::is_empty);
        if !empty {
            cells.insert(
                if by_name {
                    f.name.clone()
                } else {
                    f.id.clone()
                },
                value,
            );
        }
    }
    Row {
        id: id.to_owned(),
        title,
        cells,
        created_at: created.0.map(rfc3339),
        created_by: created.1.clone(),
        edited_at: row.and_then(|r| r.edited_at).or(created.0).map(rfc3339),
        edited_by: row.and_then(|r| r.edited_by.clone()).or(created.1),
    }
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct RowsQuery {
    /// The view whose filters, sorts and order apply (default: the first).
    pub view: Option<String>,
    /// At most this many rows (default 100, at most 1000).
    pub limit: Option<usize>,
    /// `next_cursor` from the previous page.
    pub cursor: Option<String>,
    /// `id` (default) or `name`: what `cells` are keyed by.
    pub keys: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct RowPage {
    pub rows: Vec<Row>,
    /// Rows that pass the view's filters.
    pub total: usize,
    /// Pass as `cursor` for the next page; null on the last.
    pub next_cursor: Option<String>,
}

#[utoipa::path(
    get,
    path = "/api/v1/workspaces/{workspace}/databases/{database}/rows",
    tag = "databases",
    params(("workspace" = Uuid, Path), ("database" = Uuid, Path), RowsQuery),
    responses((status = 200, body = RowPage), (status = 404, body = ErrorBody)),
    security(("token" = []))
)]
/// Rows as a view shows them: filtered, sorted, cells worked out.
pub async fn rows(
    State(state): State<AppState>,
    caller: Caller,
    Path((workspace, id)): Path<(Uuid, Uuid)>,
    Query(q): Query<RowsQuery>,
) -> ApiResult<Json<RowPage>> {
    caller.check(&state, workspace).await?;
    let store = Store {
        state: &state,
        workspace,
        user: caller.user,
    };
    let db = open(&store, id).await?;
    let schema = &db.schema;
    let view = match &q.view {
        Some(v) => schema
            .view(v)
            .ok_or_else(|| ApiError::not_found("no_view", "This database has no such view."))?,
        None => schema.views.first().ok_or_else(no_database)?,
    };
    let limit = q.limit.unwrap_or(DEFAULT_ROWS_READ).clamp(1, MAX_ROWS_READ);
    let by_name = q.keys.as_deref() == Some("name");
    let view_id = view.id.clone();
    let key = SnapshotKey {
        workspace,
        user: caller.user,
        database: id,
        view: view_id,
    };
    let cursor = q.cursor.as_deref().map(Cursor::parse).transpose()?;
    // A later page of a filtered or sorted view reads only its own rows: the
    // order was worked out once, on the first page, and kept for a while.
    let kept = cursor
        .as_ref()
        .and_then(|c| c.snapshot)
        .and_then(|token| snapshots().get(token, &key));
    let start = cursor.as_ref().map_or(0, |c| c.offset);
    let (ordered, token) = match kept {
        Some(ids) => (ids, cursor.and_then(|c| c.snapshot)),
        None if view.filters.is_empty() && view.sorts.is_empty() => {
            // The view's own order: nothing to read to know it.
            (Arc::new(view.row_order.clone()), None)
        }
        None => {
            let rows = read_rows(&store, &view.row_order).await?;
            let ctx = context(&store, id, schema, &rows).await?;
            let ordered = database::view_rows(schema, view, &rows, &ctx);
            if ordered.len() <= limit {
                // One page: no need to keep the order.
                let page = ordered
                    .iter()
                    .map(|r| row_view(schema, r, rows.get(r), &ctx, by_name))
                    .collect();
                return Ok(Json(RowPage {
                    rows: page,
                    total: ordered.len(),
                    next_cursor: None,
                }));
            }
            let ordered = Arc::new(ordered);
            let token = snapshots().put(key, ordered.clone());
            (ordered, Some(token))
        }
    };
    let end = (start + limit).min(ordered.len());
    // Rows deleted since the order was kept are left out of their page.
    let ids: Vec<String> = ordered
        .get(start.min(end)..end)
        .unwrap_or_default()
        .iter()
        .filter(|r| schema.rows.contains_key(*r))
        .cloned()
        .collect();
    let rows = read_rows(&store, &ids).await?;
    let ctx = context(&store, id, schema, &rows).await?;
    let page = ids
        .iter()
        .map(|r| row_view(schema, r, rows.get(r), &ctx, by_name))
        .collect();
    Ok(Json(RowPage {
        rows: page,
        total: ordered.len(),
        next_cursor: (end < ordered.len()).then(|| Cursor::format(token, end)),
    }))
}

// ---- paging -----------------------------------------------------------------

/// How long a filtered or sorted view's order is kept for its later pages.
const SNAPSHOT_TTL: std::time::Duration = std::time::Duration::from_secs(10 * 60);
/// Most orders kept at once; the oldest goes first.
const MAX_SNAPSHOTS: usize = 256;

/// Whose order it is: a cursor works only for the caller, database and view it was made for.
#[derive(Clone, PartialEq, Eq)]
struct SnapshotKey {
    workspace: Uuid,
    user: Uuid,
    database: Uuid,
    view: String,
}

type Order = Arc<Vec<String>>;

#[derive(Default)]
struct Snapshots {
    kept: std::sync::Mutex<HashMap<u64, (std::time::Instant, SnapshotKey, Order)>>,
}

impl Snapshots {
    fn get(&self, token: u64, key: &SnapshotKey) -> Option<Order> {
        let kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        kept.get(&token)
            .filter(|(at, k, _)| k == key && at.elapsed() < SNAPSHOT_TTL)
            .map(|(_, _, ids)| ids.clone())
    }

    fn put(&self, key: SnapshotKey, ids: Order) -> u64 {
        let mut kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        kept.retain(|_, (at, _, _)| at.elapsed() < SNAPSHOT_TTL);
        while kept.len() >= MAX_SNAPSHOTS {
            let Some(oldest) = kept
                .iter()
                .min_by_key(|(_, (at, _, _))| *at)
                .map(|(t, _)| *t)
            else {
                break;
            };
            kept.remove(&oldest);
        }
        let token = loop {
            let mut b = [0u8; 8];
            getrandom::fill(&mut b).expect("random bytes");
            let t = u64::from_le_bytes(b);
            if !kept.contains_key(&t) {
                break t;
            }
        };
        kept.insert(token, (std::time::Instant::now(), key, ids));
        token
    }
}

fn snapshots() -> &'static Snapshots {
    static KEPT: std::sync::OnceLock<Snapshots> = std::sync::OnceLock::new();
    KEPT.get_or_init(Snapshots::default)
}

/// `next_cursor`: where the next page starts, and the kept order it is in
/// (`<token>.<offset>`), or just the offset in the view's own order. If the
/// kept order has gone, the order is worked out again.
struct Cursor {
    snapshot: Option<u64>,
    offset: usize,
}

impl Cursor {
    fn parse(s: &str) -> ApiResult<Cursor> {
        let bad = || ApiError::bad_request("bad_cursor", "Pass the cursor you were given.");
        let (snapshot, offset) = match s.split_once('.') {
            Some((t, o)) => (Some(u64::from_str_radix(t, 16).map_err(|_| bad())?), o),
            None => (None, s),
        };
        Ok(Cursor {
            snapshot,
            offset: offset.parse().map_err(|_| bad())?,
        })
    }

    fn format(snapshot: Option<u64>, offset: usize) -> String {
        match snapshot {
            Some(t) => format!("{t:x}.{offset}"),
            None => offset.to_string(),
        }
    }
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct KeysQuery {
    /// `id` (default) or `name`: what `cells` are keyed by.
    pub keys: Option<String>,
}

async fn one_row(
    store: &Store<'_>,
    id: Uuid,
    schema: &DatabaseSchema,
    row: Uuid,
    by_name: bool,
) -> ApiResult<Row> {
    let key = row.to_string();
    if !schema.rows.contains_key(&key) {
        return Err(no_row());
    }
    let rows = read_rows(store, std::slice::from_ref(&key)).await?;
    let ctx = context(store, id, schema, &rows).await?;
    Ok(row_view(schema, &key, rows.get(&key), &ctx, by_name))
}

#[utoipa::path(
    get,
    path = "/api/v1/workspaces/{workspace}/databases/{database}/rows/{row}",
    tag = "databases",
    params(("workspace" = Uuid, Path), ("database" = Uuid, Path), ("row" = Uuid, Path), KeysQuery),
    responses((status = 200, body = Row), (status = 404, body = ErrorBody)),
    security(("token" = []))
)]
/// One row.
pub async fn row(
    State(state): State<AppState>,
    caller: Caller,
    Path((workspace, id, row)): Path<(Uuid, Uuid, Uuid)>,
    Query(q): Query<KeysQuery>,
) -> ApiResult<Json<Row>> {
    caller.check(&state, workspace).await?;
    let store = Store {
        state: &state,
        workspace,
        user: caller.user,
    };
    let db = open(&store, id).await?;
    Ok(Json(
        one_row(
            &store,
            id,
            &db.schema,
            row,
            q.keys.as_deref() == Some("name"),
        )
        .await?,
    ))
}

// ---- rows' bodies ----------------------------------------------------------

/// A row's body: the page under its properties, as Markdown.
#[derive(Debug, Serialize, ToSchema)]
pub struct RowBody {
    /// The row's id.
    pub id: String,
    pub markdown: String,
}

/// A row's body doc: a document whose id comes from the row's, as the app makes it.
pub(super) fn body_id(row: Uuid) -> Uuid {
    Uuid::new_v5(&row, b"body")
}

/// Check the row is in the database the caller may read.
async fn opened_row(store: &Store<'_>, id: Uuid, row: Uuid) -> ApiResult<Opened> {
    let db = open(store, id).await?;
    if !db.schema.rows.contains_key(&row.to_string()) {
        return Err(no_row());
    }
    Ok(db)
}

async fn body_view(store: &Store<'_>, row: Uuid) -> ApiResult<RowBody> {
    let markdown = match store.read(body_id(row)).await? {
        Some(l) if l.kind == "document" => {
            let folders = Folders::load(store).await?;
            super::pages::page_markdown(store, &l.doc, &folders).await?
        }
        _ => String::new(),
    };
    Ok(RowBody {
        id: row.to_string(),
        markdown,
    })
}

#[utoipa::path(
    get,
    path = "/api/v1/workspaces/{workspace}/databases/{database}/rows/{row}/body",
    tag = "databases",
    params(("workspace" = Uuid, Path), ("database" = Uuid, Path), ("row" = Uuid, Path)),
    responses((status = 200, body = RowBody), (status = 404, body = ErrorBody)),
    security(("token" = []))
)]
/// A row's body as Markdown (empty if it has none).
pub async fn row_body(
    State(state): State<AppState>,
    caller: Caller,
    Path((workspace, id, row)): Path<(Uuid, Uuid, Uuid)>,
) -> ApiResult<Json<RowBody>> {
    caller.check(&state, workspace).await?;
    let store = Store {
        state: &state,
        workspace,
        user: caller.user,
    };
    opened_row(&store, id, row).await?;
    Ok(Json(body_view(&store, row).await?))
}

async fn write_body(
    state: &AppState,
    caller: &Caller,
    (workspace, id, row): (Uuid, Uuid, Uuid),
    md: &str,
    replace: bool,
) -> ApiResult<RowBody> {
    caller.check_write(state, workspace).await?;
    let store = Store {
        state,
        workspace,
        user: caller.user,
    };
    let db = opened_row(&store, id, row).await?;
    crate::access::require(Some(db.level), AccessLevel::Edit)?;
    let blocks = super::pages::markdown_blocks(md)?;
    let fill = |doc: &yrs::Doc| {
        let content = doc.get_or_insert_xml_fragment("content");
        let mut txn = doc.transact_mut();
        if replace {
            markdown::clear_content(&mut txn, &content);
        }
        let at = yrs::XmlFragment::len(&content, &txn);
        markdown::write_blocks(&mut txn, &content, at, &blocks);
    };
    let body = body_id(row);
    match store.read(body).await? {
        Some(l) if l.kind != "document" => return Err(no_row()),
        Some(_) => {
            store
                .edit(body, |doc| {
                    fill(doc);
                    Ok(())
                })
                .await?
        }
        // No body yet: make it, private with the database if it is.
        None => {
            store
                .create(vec![new_doc(body, "document", fill)], db.place)
                .await?
        }
    }
    body_view(&store, row).await
}

#[utoipa::path(
    put,
    path = "/api/v1/workspaces/{workspace}/databases/{database}/rows/{row}/body",
    tag = "databases",
    params(("workspace" = Uuid, Path), ("database" = Uuid, Path), ("row" = Uuid, Path)),
    request_body = super::pages::ContentBody,
    responses((status = 200, body = RowBody), (status = 400, body = ErrorBody), (status = 404, body = ErrorBody)),
    security(("token" = []))
)]
/// Replace a row's body with Markdown.
pub async fn replace_row_body(
    State(state): State<AppState>,
    caller: Caller,
    Path(ids): Path<(Uuid, Uuid, Uuid)>,
    Json(body): Json<super::pages::ContentBody>,
) -> ApiResult<Json<RowBody>> {
    Ok(Json(
        write_body(&state, &caller, ids, &body.markdown, true).await?,
    ))
}

#[utoipa::path(
    post,
    path = "/api/v1/workspaces/{workspace}/databases/{database}/rows/{row}/body",
    tag = "databases",
    params(("workspace" = Uuid, Path), ("database" = Uuid, Path), ("row" = Uuid, Path)),
    request_body = super::pages::ContentBody,
    responses((status = 200, body = RowBody), (status = 400, body = ErrorBody), (status = 404, body = ErrorBody)),
    security(("token" = []))
)]
/// Add Markdown at the end of a row's body.
pub async fn append_row_body(
    State(state): State<AppState>,
    caller: Caller,
    Path(ids): Path<(Uuid, Uuid, Uuid)>,
    Json(body): Json<super::pages::ContentBody>,
) -> ApiResult<Json<RowBody>> {
    Ok(Json(
        write_body(&state, &caller, ids, &body.markdown, false).await?,
    ))
}

// ---- writing rows ----------------------------------------------------------

#[derive(Debug, Deserialize, ToSchema)]
pub struct RowInput {
    /// By field id or name. Select options by name or id; people by id or
    /// email; relations and media as lists of ids; checklists as
    /// `[{"text", "done"}]`; dates as `YYYY-MM-DD`; null empties a cell.
    #[schema(value_type = HashMap<String, Object>)]
    pub cells: Map<String, Value>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewRows {
    /// One row…
    #[schema(value_type = Option<HashMap<String, Object>>)]
    pub cells: Option<Map<String, Value>>,
    /// …or several (at most 500).
    pub rows: Option<Vec<RowInput>>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct RowList {
    pub rows: Vec<Row>,
}

/// Cells given through the API, checked and turned into what row docs store.
pub(super) fn cells_input(
    schema: &DatabaseSchema,
    cells: &Map<String, Value>,
    people: &HashMap<String, (String, String)>,
) -> ApiResult<Vec<(String, Value)>> {
    let mut out = Vec::new();
    for (key, value) in cells {
        let field = schema.find_field(key).ok_or_else(|| {
            ApiError::bad_request("no_field", format!("This database has no field \"{key}\"."))
        })?;
        let value = if field.kind == "person" {
            // People by id or email, members only.
            let list: Vec<Value> = match value {
                Value::Array(a) => a.clone(),
                Value::Null => vec![],
                v => vec![v.clone()],
            };
            let mut ids = Vec::new();
            for p in list {
                let Some(s) = p.as_str() else {
                    return Err(ApiError::bad_request(
                        "bad_value",
                        format!("\"{}\" takes people's ids or emails.", field.name),
                    ));
                };
                let id = if people.contains_key(s) {
                    s.to_owned()
                } else if let Some((id, _)) =
                    people.iter().find(|(_, (_, e))| e.eq_ignore_ascii_case(s))
                {
                    id.clone()
                } else {
                    return Err(ApiError::bad_request(
                        "bad_value",
                        format!("\"{s}\" is not a member of this workspace."),
                    ));
                };
                ids.push(Value::String(id));
            }
            Value::Array(ids)
        } else {
            database::cell_input(field, value).map_err(|m| ApiError::bad_request("bad_value", m))?
        };
        if field.kind == "relation"
            && let Value::Array(ids) = &value
            && ids
                .iter()
                .any(|v| v.as_str().is_none_or(|s| s.parse::<Uuid>().is_err()))
        {
            return Err(ApiError::bad_request(
                "bad_value",
                format!("\"{}\" takes row ids.", field.name),
            ));
        }
        out.push((field.id.clone(), value));
    }
    Ok(out)
}

#[utoipa::path(
    post,
    path = "/api/v1/workspaces/{workspace}/databases/{database}/rows",
    tag = "databases",
    params(("workspace" = Uuid, Path), ("database" = Uuid, Path)),
    request_body = NewRows,
    responses((status = 201, body = RowList), (status = 400, body = ErrorBody)),
    security(("token" = []))
)]
/// Add rows at the end of every view.
pub async fn create_rows(
    State(state): State<AppState>,
    caller: Caller,
    Path((workspace, id)): Path<(Uuid, Uuid)>,
    Json(body): Json<NewRows>,
) -> ApiResult<(StatusCode, Json<RowList>)> {
    caller.check_write(&state, workspace).await?;
    let store = Store {
        state: &state,
        workspace,
        user: caller.user,
    };
    let inputs: Vec<Map<String, Value>> = match (body.cells, body.rows) {
        (Some(c), None) => vec![c],
        (None, Some(rows)) => rows.into_iter().map(|r| r.cells).collect(),
        _ => {
            return Err(ApiError::bad_request(
                "bad_rows",
                "Send `cells` for one row or `rows` for several.",
            ));
        }
    };
    if inputs.is_empty() || inputs.len() > MAX_ROWS_WRITTEN {
        return Err(ApiError::bad_request(
            "bad_rows",
            format!("Send 1 to {MAX_ROWS_WRITTEN} rows at once."),
        ));
    }
    let db = open_to_write(&store, id).await?;
    let people = people(&state, workspace).await?;
    let user = caller.user.to_string();
    let now = now_ms();
    let mut docs = Vec::new();
    let mut ids = Vec::new();
    for cells in &inputs {
        let values = cells_input(&db.schema, cells, &people)?;
        let row = Uuid::new_v4();
        ids.push(row.to_string());
        docs.push(new_doc(row, "row", |doc| {
            let (c, m) = (
                doc.get_or_insert_map("cells"),
                doc.get_or_insert_map("meta"),
            );
            database::set_cells(&mut doc.transact_mut(), &c, &m, &values, &user, now);
        }));
    }
    // Rows of a private database are private too.
    store.create(docs, db.place).await?;
    store
        .edit(id, |doc| {
            let maps = database::database_maps(doc);
            database::add_rows(&mut doc.transact_mut(), &maps, &ids, &user, now);
            Ok(())
        })
        .await?;
    let schema = open_to_write(&store, id).await?.schema;
    let rows = read_rows(&store, &ids).await?;
    let ctx = context(&store, id, &schema, &rows).await?;
    let rows = ids
        .iter()
        .map(|r| row_view(&schema, r, rows.get(r), &ctx, false))
        .collect();
    Ok((StatusCode::CREATED, Json(RowList { rows })))
}

#[utoipa::path(
    patch,
    path = "/api/v1/workspaces/{workspace}/databases/{database}/rows/{row}",
    tag = "databases",
    params(("workspace" = Uuid, Path), ("database" = Uuid, Path), ("row" = Uuid, Path)),
    request_body = RowInput,
    responses((status = 200, body = Row), (status = 400, body = ErrorBody), (status = 404, body = ErrorBody)),
    security(("token" = []))
)]
/// Change some cells of a row (the others stay as they are).
pub async fn update_row(
    State(state): State<AppState>,
    caller: Caller,
    Path((workspace, id, row)): Path<(Uuid, Uuid, Uuid)>,
    Json(body): Json<RowInput>,
) -> ApiResult<Json<Row>> {
    caller.check_write(&state, workspace).await?;
    let store = Store {
        state: &state,
        workspace,
        user: caller.user,
    };
    let db = open_to_write(&store, id).await?;
    if !db.schema.rows.contains_key(&row.to_string()) {
        return Err(no_row());
    }
    let values = cells_input(&db.schema, &body.cells, &people(&state, workspace).await?)?;
    let user = caller.user.to_string();
    let fill = |doc: &yrs::Doc| {
        let (c, m) = (
            doc.get_or_insert_map("cells"),
            doc.get_or_insert_map("meta"),
        );
        database::set_cells(&mut doc.transact_mut(), &c, &m, &values, &user, now_ms());
    };
    if store.read(row).await?.is_some() {
        store
            .edit(row, |doc| {
                fill(doc);
                Ok(())
            })
            .await?;
    } else {
        store
            .create(vec![new_doc(row, "row", fill)], db.place)
            .await?;
    }
    Ok(Json(one_row(&store, id, &db.schema, row, false).await?))
}

#[utoipa::path(
    delete,
    path = "/api/v1/workspaces/{workspace}/databases/{database}/rows/{row}",
    tag = "databases",
    params(("workspace" = Uuid, Path), ("database" = Uuid, Path), ("row" = Uuid, Path)),
    responses((status = 204), (status = 404, body = ErrorBody)),
    security(("token" = []))
)]
/// Delete a row for good.
pub async fn delete_row(
    State(state): State<AppState>,
    caller: Caller,
    Path((workspace, id, row)): Path<(Uuid, Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
    caller.check_write(&state, workspace).await?;
    let store = Store {
        state: &state,
        workspace,
        user: caller.user,
    };
    let db = open_to_write(&store, id).await?;
    let key = row.to_string();
    if !db.schema.rows.contains_key(&key) {
        return Err(no_row());
    }
    store
        .edit(id, |doc| {
            let maps = database::database_maps(doc);
            database::delete_rows(&mut doc.transact_mut(), &maps, &[key]);
            Ok(())
        })
        .await?;
    // The row's cells and its page body go too, as when the app deletes it.
    let body = Uuid::new_v5(&row, b"body");
    doctree_db::delete_collabs(state.db()?, workspace, &[row, body], caller.user).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---- fields ----------------------------------------------------------------

#[derive(Debug, Deserialize, ToSchema)]
#[serde(untagged)]
pub enum OptionInput {
    Name(String),
    Full { name: String, color: Option<String> },
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct FieldInput {
    pub name: String,
    /// The field type (see `Field.type`).
    #[serde(rename = "type")]
    pub kind: String,
    /// For select and multiSelect: the choices.
    #[serde(default)]
    pub options: Vec<OptionInput>,
    /// For relations: the database it links to.
    pub relation_database_id: Option<Uuid>,
    /// For rollups.
    pub rollup: Option<Rollup>,
    /// For formulas: the expression, like `prop("Price") * prop("Qty")`.
    pub formula: Option<String>,
}

/// A field to add, checked. `schema` is the database it goes into (None for a new one).
pub(super) fn new_field(f: &FieldInput, schema: Option<&DatabaseSchema>) -> ApiResult<NewField> {
    let bad = |m: String| ApiError::bad_request("bad_field", m);
    let name: String = f.name.trim().chars().take(200).collect();
    if name.is_empty() {
        return Err(bad("Give the field a name.".into()));
    }
    if !database::FIELD_TYPES.contains(&f.kind.as_str()) {
        return Err(bad(format!(
            "Unknown field type \"{}\". Use one of: {}.",
            f.kind,
            database::FIELD_TYPES.join(", ")
        )));
    }
    let mut field = NewField {
        name,
        kind: f.kind.clone(),
        ..NewField::default()
    };
    if matches!(f.kind.as_str(), "select" | "multiSelect") {
        field.options = f
            .options
            .iter()
            .map(|o| match o {
                OptionInput::Name(n) => (n.clone(), None),
                OptionInput::Full { name, color } => (name.clone(), color.clone()),
            })
            .filter(|(n, _)| !n.trim().is_empty())
            .collect();
    }
    if f.kind == "relation" {
        let target = f
            .relation_database_id
            .ok_or_else(|| bad("A relation needs `relation_database_id`.".into()))?;
        field.relation = Some(target.to_string());
    }
    if f.kind == "rollup" {
        let r = f
            .rollup
            .as_ref()
            .ok_or_else(|| bad("A rollup needs `rollup`.".into()))?;
        let schema =
            schema.ok_or_else(|| bad("Add rollups once the database has its relation.".into()))?;
        let rel = r
            .relation_field
            .as_deref()
            .and_then(|k| schema.find_field(k))
            .filter(|f| f.kind == "relation")
            .ok_or_else(|| {
                bad("`rollup.relation_field` must be a relation field of this database.".into())
            })?;
        if !database::ROLLUP_CALCS.contains(&r.calc.as_str()) {
            return Err(bad(format!(
                "`rollup.calc` is one of: {}.",
                database::ROLLUP_CALCS.join(", ")
            )));
        }
        field.rollup = Some(RollupConfig {
            relation_field: Some(rel.id.clone()),
            target_field: r.target_field.clone(),
            calc: r.calc.clone(),
        });
    }
    if f.kind == "formula" {
        let src = f.formula.clone().unwrap_or_default();
        if let Some(e) = doctree_collab::formula::formula_error(&src) {
            return Err(ApiError::bad_request("bad_formula", e));
        }
        field.formula = Some(src);
    }
    Ok(field)
}

#[utoipa::path(
    post,
    path = "/api/v1/workspaces/{workspace}/databases/{database}/fields",
    tag = "databases",
    params(("workspace" = Uuid, Path), ("database" = Uuid, Path)),
    request_body = FieldInput,
    responses((status = 201, body = Field), (status = 400, body = ErrorBody)),
    security(("token" = []))
)]
/// Add a field at the end of every view.
pub async fn create_field(
    State(state): State<AppState>,
    caller: Caller,
    Path((workspace, id)): Path<(Uuid, Uuid)>,
    Json(body): Json<FieldInput>,
) -> ApiResult<(StatusCode, Json<Field>)> {
    caller.check_write(&state, workspace).await?;
    let store = Store {
        state: &state,
        workspace,
        user: caller.user,
    };
    let db = open_to_write(&store, id).await?;
    let field = new_field(&body, Some(&db.schema))?;
    let field_id = store
        .edit(id, |doc| {
            let maps = database::database_maps(doc);
            Ok(database::add_field(&mut doc.transact_mut(), &maps, &field))
        })
        .await?;
    let schema = open_to_write(&store, id).await?.schema;
    let f = schema
        .fields
        .get(&field_id)
        .ok_or_else(|| ApiError::internal("field vanished"))?;
    Ok((StatusCode::CREATED, Json(field_view(f))))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct FieldChange {
    pub name: String,
}

#[utoipa::path(
    patch,
    path = "/api/v1/workspaces/{workspace}/databases/{database}/fields/{field}",
    tag = "databases",
    params(("workspace" = Uuid, Path), ("database" = Uuid, Path), ("field" = String, Path)),
    request_body = FieldChange,
    responses((status = 200, body = Field), (status = 404, body = ErrorBody)),
    security(("token" = []))
)]
/// Rename a field.
pub async fn update_field(
    State(state): State<AppState>,
    caller: Caller,
    Path((workspace, id, field)): Path<(Uuid, Uuid, String)>,
    Json(body): Json<FieldChange>,
) -> ApiResult<Json<Field>> {
    caller.check_write(&state, workspace).await?;
    let store = Store {
        state: &state,
        workspace,
        user: caller.user,
    };
    let db = open_to_write(&store, id).await?;
    let f = db.schema.fields.get(&field).ok_or_else(no_field)?;
    let name: String = body.name.trim().chars().take(200).collect();
    if name.is_empty() {
        return Err(ApiError::bad_request("bad_field", "Give the field a name."));
    }
    let fid = f.id.clone();
    store
        .edit(id, |doc| {
            let fields = doc.get_or_insert_map("fields");
            let mut txn = doc.transact_mut();
            if let Some(yrs::Out::YMap(f)) = yrs::Map::get(&fields, &txn, &fid) {
                yrs::Map::insert(&f, &mut txn, "name", name.as_str());
            }
            Ok(())
        })
        .await?;
    let schema = open_to_write(&store, id).await?.schema;
    Ok(Json(field_view(
        schema.fields.get(&field).ok_or_else(no_field)?,
    )))
}

fn no_field() -> ApiError {
    ApiError::not_found("no_field", "This database has no such field.")
}

#[utoipa::path(
    delete,
    path = "/api/v1/workspaces/{workspace}/databases/{database}/fields/{field}",
    tag = "databases",
    params(("workspace" = Uuid, Path), ("database" = Uuid, Path), ("field" = String, Path)),
    responses((status = 204), (status = 400, body = ErrorBody), (status = 404, body = ErrorBody)),
    security(("token" = []))
)]
/// Delete a field (not the title). Rows keep their values, unseen.
pub async fn delete_field(
    State(state): State<AppState>,
    caller: Caller,
    Path((workspace, id, field)): Path<(Uuid, Uuid, String)>,
) -> ApiResult<StatusCode> {
    caller.check_write(&state, workspace).await?;
    let store = Store {
        state: &state,
        workspace,
        user: caller.user,
    };
    let db = open_to_write(&store, id).await?;
    let f = db.schema.fields.get(&field).ok_or_else(no_field)?;
    if f.primary {
        return Err(ApiError::bad_request(
            "primary_field",
            "The title field cannot be deleted.",
        ));
    }
    store
        .edit(id, |doc| {
            database::delete_field(doc, &field);
            Ok(())
        })
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---- views -----------------------------------------------------------------

fn no_view() -> ApiError {
    ApiError::not_found("no_view", "This database has no such view.")
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewView {
    pub name: String,
    /// grid, board, calendar, gallery, list or timeline. Boards, calendars,
    /// timelines and galleries start with the first fields of the right type.
    pub layout: String,
}

#[utoipa::path(
    post,
    path = "/api/v1/workspaces/{workspace}/databases/{database}/views",
    tag = "databases",
    params(("workspace" = Uuid, Path), ("database" = Uuid, Path)),
    request_body = NewView,
    responses((status = 201, body = View), (status = 400, body = ErrorBody)),
    security(("token" = []))
)]
/// Add a view, with the fields and row order of the first.
pub async fn create_view(
    State(state): State<AppState>,
    caller: Caller,
    Path((workspace, id)): Path<(Uuid, Uuid)>,
    Json(body): Json<NewView>,
) -> ApiResult<(StatusCode, Json<View>)> {
    caller.check_write(&state, workspace).await?;
    let store = Store {
        state: &state,
        workspace,
        user: caller.user,
    };
    if !database::LAYOUTS.contains(&body.layout.as_str()) {
        return Err(ApiError::bad_request(
            "bad_layout",
            format!(
                "A view's layout is one of: {}.",
                database::LAYOUTS.join(", ")
            ),
        ));
    }
    let name: String = body.name.trim().chars().take(100).collect();
    if name.is_empty() {
        return Err(ApiError::bad_request("bad_view", "Give the view a name."));
    }
    open_to_write(&store, id).await?;
    let view_id = store
        .edit(id, |doc| {
            let maps = database::database_maps(doc);
            Ok(database::add_view(
                &mut doc.transact_mut(),
                &maps,
                &name,
                &body.layout,
            ))
        })
        .await?;
    let db = open_to_write(&store, id).await?;
    let view = database_view(id, &db.name, &db.schema)
        .views
        .into_iter()
        .find(|v| v.id == view_id)
        .ok_or_else(no_view)?;
    Ok((StatusCode::CREATED, Json(view)))
}

/// A setting that may be left as it is (absent), cleared (null) or set.
fn setting<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(d).map(Some)
}

#[derive(Debug, Default, Deserialize, ToSchema)]
pub struct ViewChange {
    pub name: Option<String>,
    /// Boards: a select field. Null to clear.
    #[serde(default, deserialize_with = "setting")]
    #[schema(value_type = Option<String>)]
    pub group_by: Option<Option<String>>,
    /// Calendars and timelines: a date field.
    #[serde(default, deserialize_with = "setting")]
    #[schema(value_type = Option<String>)]
    pub date_field: Option<Option<String>>,
    /// Timelines: a date field. Null for one-day bars.
    #[serde(default, deserialize_with = "setting")]
    #[schema(value_type = Option<String>)]
    pub end_field: Option<Option<String>>,
    /// Galleries: a media field. Null for no pictures.
    #[serde(default, deserialize_with = "setting")]
    #[schema(value_type = Option<String>)]
    pub cover_field: Option<Option<String>>,
    /// Replace the sorts, first sort first (`[]` for the manual order).
    pub sorts: Option<Vec<SortInput>>,
    /// Replace the filters; a row must pass them all (`[]` for none).
    pub filters: Option<Vec<FilterInput>>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct SortInput {
    /// A field's id or name.
    pub field: String,
    #[serde(default)]
    pub desc: bool,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct FilterInput {
    /// A field's id or name.
    pub field: String,
    /// Which ops a field takes depends on its type: is, isNot, contains,
    /// notContains, gt, lt, checked, unchecked, isEmpty, isNotEmpty.
    pub op: String,
    /// What `op` compares with (a select option's name or id for selects).
    #[schema(value_type = Option<Object>)]
    pub value: Option<Value>,
}

#[utoipa::path(
    patch,
    path = "/api/v1/workspaces/{workspace}/databases/{database}/views/{view}",
    tag = "databases",
    params(("workspace" = Uuid, Path), ("database" = Uuid, Path), ("view" = String, Path)),
    request_body = ViewChange,
    responses((status = 200, body = View), (status = 400, body = ErrorBody), (status = 404, body = ErrorBody)),
    security(("token" = []))
)]
/// Rename a view, change what it groups, dates or pictures by, or set its
/// sorts and filters (fields by id or name).
pub async fn update_view(
    State(state): State<AppState>,
    caller: Caller,
    Path((workspace, id, view)): Path<(Uuid, Uuid, String)>,
    Json(body): Json<ViewChange>,
) -> ApiResult<Json<View>> {
    caller.check_write(&state, workspace).await?;
    let store = Store {
        state: &state,
        workspace,
        user: caller.user,
    };
    let db = open_to_write(&store, id).await?;
    if db.schema.view(&view).is_none() {
        return Err(no_view());
    }
    // A field of the right type, by id or name.
    let pick = |value: &Option<Option<String>>,
                kind: &str,
                what: &str|
     -> ApiResult<Option<Option<String>>> {
        match value {
            Some(Some(key)) => {
                let f = db
                    .schema
                    .find_field(key)
                    .filter(|f| f.kind == kind)
                    .ok_or_else(|| {
                        ApiError::bad_request(
                            "bad_view",
                            format!("`{what}` must be a {kind} field of this database."),
                        )
                    })?;
                Ok(Some(Some(f.id.clone())))
            }
            other => Ok(other.clone()),
        }
    };
    let name = match &body.name {
        Some(n) => {
            let n: String = n.trim().chars().take(100).collect();
            if n.is_empty() {
                return Err(ApiError::bad_request("bad_view", "Give the view a name."));
            }
            Some(n)
        }
        None => None,
    };
    let change = database::ViewChange {
        name,
        group_by: pick(&body.group_by, "select", "group_by")?,
        date_field: pick(&body.date_field, "date", "date_field")?,
        end_field: pick(&body.end_field, "date", "end_field")?,
        cover_field: pick(&body.cover_field, "media", "cover_field")?,
        sorts: body
            .sorts
            .as_ref()
            .map(|list| {
                list.iter()
                    .map(|s| {
                        Ok(database::Sort {
                            field_id: field_of(&db.schema, &s.field)?.id.clone(),
                            desc: s.desc,
                        })
                    })
                    .collect::<ApiResult<Vec<_>>>()
            })
            .transpose()?,
        filters: body
            .filters
            .as_ref()
            .map(|list| list.iter().map(|f| filter_of(&db.schema, f)).collect())
            .transpose()?,
    };
    store
        .edit(id, |doc| {
            database::update_view(doc, &view, &change);
            Ok(())
        })
        .await?;
    let db = open_to_write(&store, id).await?;
    let found = database_view(id, &db.name, &db.schema)
        .views
        .into_iter()
        .find(|v| v.id == view)
        .ok_or_else(no_view)?;
    Ok(Json(found))
}

fn field_of<'a>(schema: &'a DatabaseSchema, key: &str) -> ApiResult<&'a FieldInfo> {
    schema.find_field(key).ok_or_else(|| {
        ApiError::bad_request("bad_view", format!("This database has no field \"{key}\"."))
    })
}

/// A filter as the app stores it: a select's option by id, a value only where the op takes one.
fn filter_of(schema: &DatabaseSchema, f: &FilterInput) -> ApiResult<database::Filter> {
    let field = field_of(schema, &f.field)?;
    let ops = database::filter_ops(&field.kind);
    if !ops.contains(&f.op.as_str()) {
        return Err(ApiError::bad_request(
            "bad_view",
            format!("\"{}\" takes these ops: {}.", field.name, ops.join(", ")),
        ));
    }
    let takes_value = !matches!(
        f.op.as_str(),
        "isEmpty" | "isNotEmpty" | "checked" | "unchecked"
    );
    let value = match (&f.value, takes_value) {
        (_, false) | (None | Some(Value::Null), true) => None,
        (Some(Value::String(v)), true) if field.kind == "select" => {
            let option = field
                .options
                .iter()
                .find(|o| &o.id == v || &o.name == v)
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "bad_view",
                        format!("\"{}\" has no option \"{v}\".", field.name),
                    )
                })?;
            Some(Value::String(option.id.clone()))
        }
        (Some(v), true) => Some(v.clone()),
    };
    Ok(database::Filter {
        field_id: field.id.clone(),
        op: f.op.clone(),
        value,
    })
}

#[utoipa::path(
    delete,
    path = "/api/v1/workspaces/{workspace}/databases/{database}/views/{view}",
    tag = "databases",
    params(("workspace" = Uuid, Path), ("database" = Uuid, Path), ("view" = String, Path)),
    responses((status = 204), (status = 400, body = ErrorBody), (status = 404, body = ErrorBody)),
    security(("token" = []))
)]
/// Delete a view (not the last one).
pub async fn delete_view(
    State(state): State<AppState>,
    caller: Caller,
    Path((workspace, id, view)): Path<(Uuid, Uuid, String)>,
) -> ApiResult<StatusCode> {
    caller.check_write(&state, workspace).await?;
    let store = Store {
        state: &state,
        workspace,
        user: caller.user,
    };
    let db = open_to_write(&store, id).await?;
    if db.schema.view(&view).is_none() {
        return Err(no_view());
    }
    if db.schema.views.len() <= 1 {
        return Err(ApiError::bad_request(
            "last_view",
            "A database keeps at least one view.",
        ));
    }
    store
        .edit(id, |doc| {
            database::delete_view(doc, &view);
            Ok(())
        })
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
