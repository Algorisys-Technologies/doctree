//! Databases, as the app reads and writes them (packages/doctree-model/src/database.ts):
//! the schema and views in the database doc, each row's cells in its own row
//! doc. Reading works out computed cells (formulas, rollups, times and people)
//! the way the app does, so the API returns what people see; writing makes the
//! same changes the app would.
//!
//!   fields: Map<fieldId, Map{name, type, primary?, options: Map<kind, Map>}>
//!   rows:   Map<rowId, Map{createdAt, createdBy}>
//!   views:  Map<viewId, Map{name, layout, position, rowOrder, fieldOrder,
//!                           widths, hidden, sorts, filters, groupBy?, dateField?}>
//!   row doc: cells: Map<fieldId, value>, meta: Map{editedAt, editedBy, …}

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use yrs::types::ToJson;
use yrs::{
    Any, Array, ArrayPrelim, ArrayRef, Doc, Map, MapPrelim, MapRef, Out, ReadTxn, Transact,
    TransactionMut,
};

use crate::formula::{Formula, FormulaValue, js_number, js_round};

pub const FIELD_TYPES: &[&str] = &[
    "text",
    "number",
    "select",
    "multiSelect",
    "checkbox",
    "date",
    "url",
    "checklist",
    "media",
    "person",
    "relation",
    "rollup",
    "formula",
    "createdTime",
    "editedTime",
    "createdBy",
    "editedBy",
];

/// Fields whose value is worked out; nobody types into them.
pub const COMPUTED_TYPES: &[&str] = &[
    "rollup",
    "formula",
    "createdTime",
    "editedTime",
    "createdBy",
    "editedBy",
];

pub const ROLLUP_CALCS: &[&str] = &[
    "show",
    "count",
    "countValues",
    "sum",
    "average",
    "min",
    "max",
];
pub const OPTION_COLORS: &[&str] = &[
    "gray", "brown", "orange", "yellow", "green", "blue", "purple", "pink", "red",
];
pub const LAYOUTS: &[&str] = &["grid", "board", "calendar", "gallery", "list", "timeline"];

pub fn is_computed(kind: &str) -> bool {
    COMPUTED_TYPES.contains(&kind)
}
pub fn is_person_like(kind: &str) -> bool {
    matches!(kind, "person" | "createdBy" | "editedBy")
}

/// How deep computed fields may read other computed fields.
const MAX_DEPTH: usize = 6;
/// The option kind both select types share.
const SELECT: &str = "select";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SelectOption {
    pub id: String,
    pub name: String,
    pub color: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RollupConfig {
    pub relation_field: Option<String>,
    pub target_field: Option<String>,
    pub calc: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FieldInfo {
    pub id: String,
    pub name: String,
    /// The field type, as the app names it.
    pub kind: String,
    pub primary: bool,
    pub options: Vec<SelectOption>,
    /// For relations: the database it links to.
    pub relation: Option<String>,
    pub rollup: Option<RollupConfig>,
    pub formula: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Sort {
    pub field_id: String,
    pub desc: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Filter {
    pub field_id: String,
    pub op: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ViewInfo {
    pub id: String,
    pub name: String,
    pub layout: String,
    pub group_by: Option<String>,
    /// Calendars and timelines: the date that places a row (a timeline's start).
    pub date_field: Option<String>,
    /// Timelines: where a row's bar ends.
    pub end_field: Option<String>,
    /// Galleries: the media field whose first picture tops a card.
    pub cover_field: Option<String>,
    /// Every field, hidden ones included, in the view's order.
    pub field_order: Vec<String>,
    pub hidden: Vec<String>,
    /// Every row, in the view's manual order.
    pub row_order: Vec<String>,
    pub sorts: Vec<Sort>,
    pub filters: Vec<Filter>,
}

/// A database doc, read.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DatabaseSchema {
    /// By id.
    pub fields: HashMap<String, FieldInfo>,
    /// In the order they were made.
    pub views: Vec<ViewInfo>,
    /// Row id → (created at in ms, created by).
    pub rows: HashMap<String, (Option<f64>, Option<String>)>,
}

/// A row doc, read.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RowData {
    pub cells: HashMap<String, Value>,
    pub edited_at: Option<f64>,
    pub edited_by: Option<String>,
    pub icon: Option<String>,
}

fn any_json(out: Option<Out>) -> Value {
    match out {
        Some(Out::Any(any)) => serde_json::to_value(&any).unwrap_or(Value::Null),
        _ => Value::Null,
    }
}

fn str_of(out: Option<Out>) -> Option<String> {
    any_json(out).as_str().map(str::to_owned)
}

fn strings<T: ReadTxn>(txn: &T, out: Option<Out>) -> Vec<String> {
    match out {
        Some(Out::YArray(a)) => a
            .iter(txn)
            .filter_map(|v| any_json(Some(v)).as_str().map(str::to_owned))
            .collect(),
        _ => Vec::new(),
    }
}

/// A Y.Array of plain objects (sorts, filters).
fn objects<T: ReadTxn, D: for<'de> Deserialize<'de>>(txn: &T, out: Option<Out>) -> Vec<D> {
    match out {
        Some(Out::YArray(a)) => a
            .iter(txn)
            .filter_map(|v| serde_json::from_value(v.to_json(txn).into_json()).ok())
            .collect(),
        _ => Vec::new(),
    }
}

trait IntoJson {
    fn into_json(self) -> Value;
}
impl IntoJson for Any {
    fn into_json(self) -> Value {
        serde_json::to_value(&self).unwrap_or(Value::Null)
    }
}

/// `first` (those `keep` allows), then the ids of `all` it lacks, without duplicates.
fn with_rest(first: &[String], all: &[String], keep: impl Fn(&str) -> bool) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    first
        .iter()
        .chain(all)
        .filter(|id| keep(id) && seen.insert(id.as_str()))
        .cloned()
        .collect()
}

fn config<T: ReadTxn>(txn: &T, f: &MapRef, kind: &str) -> Option<MapRef> {
    match f.get(txn, "options") {
        Some(Out::YMap(all)) => match all.get(txn, kind) {
            Some(Out::YMap(m)) => Some(m),
            _ => None,
        },
        _ => None,
    }
}

fn read_field<T: ReadTxn>(txn: &T, id: &str, f: &MapRef) -> FieldInfo {
    let kind = str_of(f.get(txn, "type")).unwrap_or_else(|| "text".into());
    let mut options = Vec::new();
    if let Some(select) = config(txn, f, SELECT)
        && let Some(Out::YArray(choices)) = select.get(txn, "choices")
    {
        for c in choices.iter(txn) {
            if let Out::YMap(c) = c {
                options.push(SelectOption {
                    id: str_of(c.get(txn, "id")).unwrap_or_default(),
                    name: str_of(c.get(txn, "name")).unwrap_or_default(),
                    color: str_of(c.get(txn, "color")).unwrap_or_else(|| "gray".into()),
                });
            }
        }
    }
    let relation = (kind == "relation")
        .then(|| config(txn, f, "relation").and_then(|c| str_of(c.get(txn, "databaseId"))))
        .flatten();
    let rollup = (kind == "rollup").then(|| {
        let c = config(txn, f, "rollup");
        let get = |k: &str| c.as_ref().and_then(|c| str_of(c.get(txn, k)));
        let calc = get("calc").filter(|c| ROLLUP_CALCS.contains(&c.as_str()));
        RollupConfig {
            relation_field: get("relationField"),
            target_field: get("targetField"),
            calc: calc.unwrap_or_else(|| "show".into()),
        }
    });
    let formula = (kind == "formula").then(|| {
        config(txn, f, "formula")
            .and_then(|c| str_of(c.get(txn, "expression")))
            .unwrap_or_default()
    });
    FieldInfo {
        id: id.to_owned(),
        name: str_of(f.get(txn, "name")).unwrap_or_default(),
        primary: any_json(f.get(txn, "primary")) == Value::Bool(true),
        kind,
        options,
        relation,
        rollup,
        formula,
    }
}

/// Read a database doc.
pub fn read_database<T: ReadTxn>(txn: &T) -> DatabaseSchema {
    let mut db = DatabaseSchema::default();
    if let Some(fields) = txn.get_map("fields") {
        for (id, f) in fields.iter(txn) {
            if let Out::YMap(f) = f {
                db.fields.insert(id.to_owned(), read_field(txn, id, &f));
            }
        }
    }
    if let Some(rows) = txn.get_map("rows") {
        for (id, r) in rows.iter(txn) {
            let (at, by) = match r {
                Out::YMap(r) => (
                    any_json(r.get(txn, "createdAt")).as_f64(),
                    str_of(r.get(txn, "createdBy")),
                ),
                _ => (None, None),
            };
            db.rows.insert(id.to_owned(), (at, by));
        }
    }
    let mut all_fields: Vec<String> = db.fields.keys().cloned().collect();
    all_fields.sort();
    let mut all_rows: Vec<String> = db.rows.keys().cloned().collect();
    all_rows.sort();
    let mut views = Vec::new();
    if let Some(vs) = txn.get_map("views") {
        for (id, v) in vs.iter(txn) {
            let Out::YMap(v) = v else { continue };
            let position = any_json(v.get(txn, "position")).as_f64().unwrap_or(0.0);
            let field_order =
                with_rest(&strings(txn, v.get(txn, "fieldOrder")), &all_fields, |f| {
                    db.fields.contains_key(f)
                });
            let row_order = with_rest(&strings(txn, v.get(txn, "rowOrder")), &all_rows, |r| {
                db.rows.contains_key(r)
            });
            let hidden = match v.get(txn, "hidden") {
                Some(Out::YMap(h)) => h
                    .iter(txn)
                    .filter(|(_, x)| any_json(Some(x.clone())) == Value::Bool(true))
                    .map(|(k, _)| k.to_owned())
                    .collect(),
                _ => Vec::new(),
            };
            let sorts: Vec<Sort> = objects(txn, v.get(txn, "sorts"));
            let filters: Vec<Filter> = objects(txn, v.get(txn, "filters"));
            views.push((
                position,
                ViewInfo {
                    id: id.to_owned(),
                    name: str_of(v.get(txn, "name")).unwrap_or_default(),
                    layout: str_of(v.get(txn, "layout")).unwrap_or_else(|| "grid".into()),
                    group_by: str_of(v.get(txn, "groupBy")),
                    date_field: str_of(v.get(txn, "dateField")),
                    end_field: str_of(v.get(txn, "endField")),
                    cover_field: str_of(v.get(txn, "coverField")),
                    field_order,
                    hidden,
                    row_order,
                    sorts: sorts
                        .into_iter()
                        .filter(|s| db.fields.contains_key(&s.field_id))
                        .collect(),
                    filters: filters
                        .into_iter()
                        .filter(|f| db.fields.contains_key(&f.field_id))
                        .collect(),
                },
            ));
        }
    }
    views.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.id.cmp(&b.1.id)));
    db.views = views.into_iter().map(|(_, v)| v).collect();
    db
}

/// Read a row doc.
pub fn read_row<T: ReadTxn>(txn: &T) -> RowData {
    let mut row = RowData::default();
    if let Some(cells) = txn.get_map("cells") {
        for (id, v) in cells.iter(txn) {
            row.cells.insert(id.to_owned(), v.to_json(txn).into_json());
        }
    }
    if let Some(meta) = txn.get_map("meta") {
        row.edited_at = any_json(meta.get(txn, "editedAt")).as_f64();
        row.edited_by = str_of(meta.get(txn, "editedBy"));
        row.icon = str_of(meta.get(txn, "icon"));
    }
    row
}

impl DatabaseSchema {
    pub fn primary_field(&self) -> Option<&FieldInfo> {
        self.fields.values().find(|f| f.primary)
    }

    /// A field by name, as formulas refer to them (case and spaces aside);
    /// with two of a name, the one with the smaller id.
    pub fn field_by_name(&self, name: &str) -> Option<&FieldInfo> {
        let wanted = name.trim().to_lowercase();
        self.fields
            .values()
            .filter(|f| f.name.trim().to_lowercase() == wanted)
            .min_by(|a, b| a.id.cmp(&b.id))
    }

    /// A field by id, or else by name.
    pub fn find_field(&self, key: &str) -> Option<&FieldInfo> {
        self.fields.get(key).or_else(|| self.field_by_name(key))
    }

    pub fn view(&self, id: &str) -> Option<&ViewInfo> {
        self.views.iter().find(|v| v.id == id)
    }

    /// Fields in the first view's order (all of them when there is no view).
    pub fn ordered_fields(&self) -> Vec<&FieldInfo> {
        let mut ids: Vec<&String> = match self.views.first() {
            Some(v) => v.field_order.iter().collect(),
            None => {
                let mut all: Vec<&String> = self.fields.keys().collect();
                all.sort();
                all
            }
        };
        // The title first.
        ids.sort_by_key(|id| !self.fields.get(*id).is_some_and(|f| f.primary));
        ids.iter().filter_map(|id| self.fields.get(*id)).collect()
    }
}

/// Other databases a cell may need (a rollup's), and people's names.
pub trait CellContext {
    fn database(&self, id: &str) -> Option<&DatabaseData>;
    fn person_name(&self, _id: &str) -> Option<String> {
        None
    }
}

/// A database with its rows, as computed cells read them.
#[derive(Debug, Clone, Default)]
pub struct DatabaseData {
    pub schema: DatabaseSchema,
    pub rows: HashMap<String, RowData>,
}

/// No other databases and no names.
pub struct NoContext;
impl CellContext for NoContext {
    fn database(&self, _id: &str) -> Option<&DatabaseData> {
        None
    }
}

/// ms since 1970 as YYYY-MM-DDTHH:MM in UTC (the app shows local time; the
/// server has none).
pub fn stamp(ms: f64) -> String {
    let secs = (ms / 1000.0).floor() as i64;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}",
        rem / 3600,
        (rem % 3600) / 60
    )
}

/// Days since 1970-01-01 to (year, month, day). Howard Hinnant's algorithm.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn is_empty_value(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::String(s) => s.is_empty(),
        Value::Bool(b) => !b,
        Value::Array(a) => a.is_empty(),
        _ => false,
    }
}

/// Empty as a stored cell: removed rather than written.
pub fn is_blank_cell(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::String(s) => s.is_empty(),
        Value::Array(a) => a.is_empty(),
        _ => false,
    }
}

fn option_ids(field: &FieldInfo, raw: &Value) -> Vec<String> {
    let values: Vec<&Value> = match raw {
        Value::Array(a) => a.iter().collect(),
        v @ Value::String(_) => vec![v],
        _ => vec![],
    };
    let mut out: Vec<String> = Vec::new();
    for v in values {
        let Some(v) = v.as_str() else { continue };
        let wanted = v.trim().to_lowercase();
        let option = field.options.iter().find(|o| o.id == v).or_else(|| {
            field
                .options
                .iter()
                .find(|o| o.name.to_lowercase() == wanted)
        });
        if let Some(o) = option
            && !out.contains(&o.id)
        {
            out.push(o.id.clone());
        }
    }
    out
}

fn option_names(field: &FieldInfo, ids: &[Value]) -> Vec<String> {
    ids.iter()
        .filter_map(|id| {
            let id = id.as_str()?;
            field
                .options
                .iter()
                .find(|o| o.id == id)
                .map(|o| o.name.clone())
        })
        .collect()
}

fn string_list(raw: &Value) -> Vec<Value> {
    match raw {
        Value::Array(a) => a
            .iter()
            .filter(|x| x.as_str().is_some_and(|s| !s.is_empty()))
            .cloned()
            .collect(),
        Value::String(s) if !s.is_empty() => vec![Value::String(s.clone())],
        _ => vec![],
    }
}

/// A stored cell as the field's current type sees it (`readCell`).
pub fn read_cell(field: &FieldInfo, raw: Option<&Value>) -> Value {
    let Some(raw) = raw.filter(|r| !r.is_null()) else {
        return Value::Null;
    };
    if is_computed(&field.kind) {
        return Value::Null;
    }
    match field.kind.as_str() {
        "text" | "url" => match raw {
            Value::Array(a) => {
                let names = option_names(field, a);
                let joined = if names.is_empty() {
                    a.iter()
                        .map(|x| match x {
                            Value::String(s) => s.clone(),
                            other => other.to_string(),
                        })
                        .collect::<Vec<_>>()
                        .join(", ")
                } else {
                    names.join(", ")
                };
                Value::String(joined)
            }
            Value::Bool(b) => {
                if *b {
                    Value::String("Yes".into())
                } else {
                    Value::String(String::new())
                }
            }
            Value::String(s) => Value::String(s.clone()),
            Value::Number(n) => Value::String(js_number(n.as_f64().unwrap_or(0.0))),
            other => Value::String(other.to_string()),
        },
        "number" => {
            let n = match raw {
                Value::Number(n) => n.as_f64(),
                Value::String(s) if !s.is_empty() => {
                    let cleaned: String = s.chars().filter(|c| *c != ',' && *c != ' ').collect();
                    if cleaned.is_empty() {
                        Some(0.0) // Number("") is 0 in JS
                    } else {
                        cleaned.parse::<f64>().ok()
                    }
                }
                _ => None,
            };
            n.filter(|n| n.is_finite())
                .map_or(Value::Null, |n| serde_json::json!(n))
        }
        "checkbox" => Value::Bool(
            *raw == Value::Bool(true)
                || raw.as_str().is_some_and(|s| s == "true" || s == "Yes")
                || raw.as_f64() == Some(1.0),
        ),
        "date" => match raw.as_str() {
            Some(s) if is_day(s) => Value::String(s[..10].to_owned()),
            _ => Value::Null,
        },
        "select" => option_ids(field, raw)
            .into_iter()
            .next()
            .map_or(Value::Null, Value::String),
        "multiSelect" => {
            let ids = option_ids(field, raw);
            if ids.is_empty() {
                Value::Null
            } else {
                Value::Array(ids.into_iter().map(Value::String).collect())
            }
        }
        "checklist" => match raw {
            Value::Array(a) => Value::Array(a.iter().filter(|x| x.is_string()).cloned().collect()),
            Value::String(s) if !s.trim().is_empty() => Value::Array(
                s.split('\n')
                    .flat_map(|l| l.split(", "))
                    .map(|t| Value::String(format!("o:{}", t.trim())))
                    .collect(),
            ),
            _ => Value::Array(vec![]),
        },
        "media" => match raw {
            Value::Array(_) => Value::Array(string_list(raw)),
            _ => Value::Array(vec![]),
        },
        "person" | "relation" => Value::Array(string_list(raw)),
        _ => Value::Null,
    }
}

fn is_day(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 10
        && b[..4].iter().all(u8::is_ascii_digit)
        && b[4] == b'-'
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[7] == b'-'
        && b[8..10].iter().all(u8::is_ascii_digit)
}

/// Checklist items: (done, text).
pub fn read_checklist(v: &Value) -> Vec<(bool, String)> {
    match v {
        Value::Array(a) => a
            .iter()
            .filter_map(Value::as_str)
            .map(|s| {
                let done = s.starts_with("x:");
                let text = if s.starts_with("x:") || s.starts_with("o:") {
                    &s[2..]
                } else {
                    s
                };
                (done, text.to_owned())
            })
            .collect(),
        _ => vec![],
    }
}

pub fn checklist_progress(v: &Value) -> Option<f64> {
    let items = read_checklist(v);
    if items.is_empty() {
        return None;
    }
    Some(items.iter().filter(|(d, _)| *d).count() as f64 / items.len() as f64)
}

/// The cell as plain text (`cellText`).
pub fn cell_text(field: &FieldInfo, value: &Value, ctx: &dyn CellContext) -> String {
    if value.is_null() {
        return String::new();
    }
    if is_person_like(&field.kind) {
        let ids: Vec<String> = match value {
            Value::Array(a) => a.iter().map(plain).collect(),
            other => vec![plain(other)],
        };
        return ids
            .iter()
            .map(|id| ctx.person_name(id).unwrap_or_else(|| id.clone()))
            .collect::<Vec<_>>()
            .join(", ");
    }
    match field.kind.as_str() {
        "select" | "multiSelect" => {
            let ids = match value {
                Value::Array(a) => a.clone(),
                other => vec![Value::String(plain(other))],
            };
            return option_names(field, &ids).join(", ");
        }
        "checkbox" => {
            return if value == &Value::Bool(true) {
                "Yes"
            } else {
                "No"
            }
            .into();
        }
        "relation" => {
            return match value {
                Value::Array(a) => format!("{} linked", a.len()),
                _ => String::new(),
            };
        }
        "media" => {
            return match value {
                Value::Array(a) if a.len() == 1 => "1 file".into(),
                Value::Array(a) => format!("{} files", a.len()),
                _ => String::new(),
            };
        }
        "checklist" => {
            let items = read_checklist(value);
            return if items.is_empty() {
                String::new()
            } else {
                format!(
                    "{}/{}",
                    items.iter().filter(|(d, _)| *d).count(),
                    items.len()
                )
            };
        }
        _ => {}
    }
    match value {
        Value::Bool(b) => if *b { "Yes" } else { "No" }.into(),
        Value::Number(n) => js_number(js_round(n.as_f64().unwrap_or(0.0) * 1e6) / 1e6),
        other => plain(other),
    }
}

fn plain(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        Value::Number(n) => js_number(n.as_f64().unwrap_or(0.0)),
        Value::Array(a) => a.iter().map(plain).collect::<Vec<_>>().join(","),
        other => other.to_string(),
    }
}

fn formula_value(field: &FieldInfo, value: &Value, ctx: &dyn CellContext) -> FormulaValue {
    use FormulaValue as F;
    if value.is_null() {
        return F::Null;
    }
    let text_or_null = |s: String| if s.is_empty() { F::Null } else { F::Text(s) };
    if is_person_like(&field.kind) {
        return text_or_null(cell_text(field, value, ctx));
    }
    match field.kind.as_str() {
        "relation" => F::Number(value.as_array().map_or(0, Vec::len) as f64),
        "checklist" => checklist_progress(value).map_or(F::Null, F::Number),
        "select" | "multiSelect" => text_or_null(cell_text(field, value, ctx)),
        _ => match value {
            Value::Array(a) => F::Text(a.iter().map(plain).collect::<Vec<_>>().join(", ")),
            Value::Number(n) => F::Number(n.as_f64().unwrap_or(0.0)),
            Value::Bool(b) => F::Bool(*b),
            Value::String(s) => F::Text(s.clone()),
            _ => F::Null,
        },
    }
}

fn from_formula(v: FormulaValue) -> Value {
    match v {
        FormulaValue::Null => Value::Null,
        FormulaValue::Number(n) if n.is_finite() => serde_json::json!(n),
        FormulaValue::Number(_) => Value::Null,
        FormulaValue::Text(s) => Value::String(s),
        FormulaValue::Bool(b) => Value::Bool(b),
    }
}

impl DatabaseSchema {
    /// A cell as a view shows it: stored cells through their type, computed ones worked out.
    pub fn cell(
        &self,
        field: &FieldInfo,
        row_id: &str,
        row: Option<&RowData>,
        ctx: &dyn CellContext,
    ) -> Value {
        self.cell_at(field, row_id, row, ctx, 0)
    }

    fn cell_at(
        &self,
        field: &FieldInfo,
        row_id: &str,
        row: Option<&RowData>,
        ctx: &dyn CellContext,
        depth: usize,
    ) -> Value {
        let created = self.rows.get(row_id).cloned().unwrap_or((None, None));
        match field.kind.as_str() {
            "createdTime" => created.0.map_or(Value::Null, |ms| Value::String(stamp(ms))),
            "editedTime" => row
                .and_then(|r| r.edited_at)
                .or(created.0)
                .map_or(Value::Null, |ms| Value::String(stamp(ms))),
            "createdBy" => created
                .1
                .map_or(Value::Null, |by| Value::Array(vec![Value::String(by)])),
            "editedBy" => row
                .and_then(|r| r.edited_by.clone())
                .or(created.1)
                .map_or(Value::Null, |by| Value::Array(vec![Value::String(by)])),
            "rollup" => {
                if depth > MAX_DEPTH {
                    Value::Null
                } else {
                    self.rollup(field, row, ctx, depth)
                }
            }
            "formula" => {
                let Some(src) = field.formula.as_deref().filter(|s| !s.is_empty()) else {
                    return Value::Null;
                };
                if depth > MAX_DEPTH {
                    return Value::Null;
                }
                let Ok(formula) = Formula::parse(src) else {
                    return Value::Null;
                };
                let v = formula.run(&mut |name| match self.field_by_name(name) {
                    Some(f) if f.id != field.id => {
                        let v = self.cell_at(f, row_id, row, ctx, depth + 1);
                        formula_value(f, &v, ctx)
                    }
                    _ => FormulaValue::Null,
                });
                from_formula(v)
            }
            _ => read_cell(field, row.and_then(|r| r.cells.get(&field.id))),
        }
    }

    fn rollup(
        &self,
        field: &FieldInfo,
        row: Option<&RowData>,
        ctx: &dyn CellContext,
        depth: usize,
    ) -> Value {
        let Some(cfg) = &field.rollup else {
            return Value::Null;
        };
        let Some(rel) = cfg
            .relation_field
            .as_ref()
            .and_then(|id| self.fields.get(id))
        else {
            return Value::Null;
        };
        let Some(other_id) = rel.relation.as_ref().filter(|_| rel.kind == "relation") else {
            return Value::Null;
        };
        let linked: Vec<String> = match read_cell(rel, row.and_then(|r| r.cells.get(&rel.id))) {
            Value::Array(a) => a
                .iter()
                .filter_map(|x| x.as_str().map(str::to_owned))
                .collect(),
            _ => vec![],
        };
        if cfg.calc == "count" {
            return serde_json::json!(linked.len());
        }
        let Some(other) = ctx.database(other_id) else {
            return Value::Null;
        };
        let Some(target) = cfg
            .target_field
            .as_ref()
            .and_then(|id| other.schema.fields.get(id))
        else {
            return Value::Null;
        };
        let values: Vec<Value> = linked
            .iter()
            .map(|id| {
                other
                    .schema
                    .cell_at(target, id, other.rows.get(id), ctx, depth + 1)
            })
            .collect();
        let filled: Vec<&Value> = values.iter().filter(|v| !is_blank_cell(v)).collect();
        match cfg.calc.as_str() {
            "countValues" => return serde_json::json!(filled.len()),
            "show" => {
                let s = filled
                    .iter()
                    .map(|v| cell_text(target, v, ctx))
                    .collect::<Vec<_>>()
                    .join(", ");
                return if s.is_empty() {
                    Value::Null
                } else {
                    Value::String(s)
                };
            }
            _ => {}
        }
        let nums: Vec<f64> = filled
            .iter()
            .filter_map(|v| match v {
                Value::Number(n) => n.as_f64(),
                Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
                Value::String(s) => {
                    let t = s.trim();
                    if t.is_empty() {
                        Some(0.0)
                    } else {
                        t.parse().ok()
                    }
                }
                _ => None,
            })
            .filter(|n| n.is_finite())
            .collect();
        if nums.is_empty() {
            return Value::Null;
        }
        let sum: f64 = nums.iter().sum();
        let v = match cfg.calc.as_str() {
            "sum" => sum,
            "average" => sum / nums.len() as f64,
            "min" => nums.iter().copied().fold(f64::INFINITY, f64::min),
            "max" => nums.iter().copied().fold(f64::NEG_INFINITY, f64::max),
            _ => return Value::Null,
        };
        serde_json::json!(v)
    }
}

fn text_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    natural_cmp(&a.to_lowercase(), &b.to_lowercase())
}

/// Numbers inside text compare as numbers ("Row 2" before "Row 10"), as
/// `localeCompare(…, {numeric: true})` does.
fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let mut n = String::new();
                while let Some(c) = x.peek().copied().filter(char::is_ascii_digit) {
                    n.push(c);
                    x.next();
                }
                let mut m = String::new();
                while let Some(d) = y.peek().copied().filter(char::is_ascii_digit) {
                    m.push(d);
                    y.next();
                }
                let (n, m) = (n.trim_start_matches('0'), m.trim_start_matches('0'));
                let o = n.len().cmp(&m.len()).then_with(|| n.cmp(m));
                if o != Ordering::Equal {
                    return o;
                }
            }
            (Some(c), Some(d)) => {
                if c != d {
                    return c.cmp(&d);
                }
                x.next();
                y.next();
            }
        }
    }
}

/// Compare two cells of one field for sorting. Empty cells go last either way.
pub fn compare_cells(
    field: &FieldInfo,
    a: &Value,
    b: &Value,
    ctx: &dyn CellContext,
) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let (ea, eb) = (is_empty_value(a), is_empty_value(b));
    if field.kind != "checkbox" && (ea || eb) {
        return match (ea, eb) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Greater,
            _ => Ordering::Less,
        };
    }
    let f = |v: &Value| v.as_f64().unwrap_or(0.0);
    let len = |v: &Value| v.as_array().map_or(0, Vec::len);
    match field.kind.as_str() {
        "number" => f(a).total_cmp(&f(b)),
        "checkbox" => (a == &Value::Bool(true)).cmp(&(b == &Value::Bool(true))),
        "relation" => len(a).cmp(&len(b)),
        "checklist" => checklist_progress(a)
            .unwrap_or(0.0)
            .total_cmp(&checklist_progress(b).unwrap_or(0.0)),
        "person" | "createdBy" | "editedBy" => {
            text_cmp(&cell_text(field, a, ctx), &cell_text(field, b, ctx))
        }
        "rollup" | "formula" => match (a, b) {
            (Value::Number(_), Value::Number(_)) => f(a).total_cmp(&f(b)),
            (Value::Bool(x), Value::Bool(y)) => x.cmp(y),
            _ => text_cmp(&cell_text(field, a, ctx), &cell_text(field, b, ctx)),
        },
        "select" | "multiSelect" => {
            let rank = |v: &Value| {
                let id = match v {
                    Value::Array(x) => x.first().and_then(Value::as_str),
                    other => other.as_str(),
                };
                field
                    .options
                    .iter()
                    .position(|o| Some(o.id.as_str()) == id)
                    .map_or(-1, |p| p as i64)
            };
            rank(a).cmp(&rank(b))
        }
        _ => text_cmp(&cell_text(field, a, ctx), &cell_text(field, b, ctx)),
    }
}

/// The filter operators that make sense for a field type, the default first.
pub fn filter_ops(kind: &str) -> &'static [&'static str] {
    match kind {
        "number" => &["is", "isNot", "gt", "lt", "isEmpty", "isNotEmpty"],
        "checkbox" => &["checked", "unchecked"],
        "select" => &["is", "isNot", "isEmpty", "isNotEmpty"],
        "multiSelect" | "person" | "createdBy" | "editedBy" => {
            &["contains", "notContains", "isEmpty", "isNotEmpty"]
        }
        "date" => &["is", "gt", "lt", "isEmpty", "isNotEmpty"],
        "createdTime" | "editedTime" => &["is", "gt", "lt"],
        "relation" | "media" => &["isNotEmpty", "isEmpty"],
        "checklist" => &["checked", "unchecked", "isEmpty", "isNotEmpty"],
        "rollup" | "formula" => &[
            "is",
            "isNot",
            "contains",
            "gt",
            "lt",
            "isEmpty",
            "isNotEmpty",
        ],
        _ => &[
            "contains",
            "notContains",
            "is",
            "isNot",
            "isEmpty",
            "isNotEmpty",
        ],
    }
}

/// Whether a cell passes a filter. A filter with no value lets everything through.
pub fn matches_filter(
    field: &FieldInfo,
    value: &Value,
    filter: &Filter,
    ctx: &dyn CellContext,
) -> bool {
    let op = filter.op.as_str();
    match op {
        "isEmpty" => return is_empty_value(value),
        "isNotEmpty" => return !is_empty_value(value),
        _ => {}
    }
    if field.kind == "checklist" && (op == "checked" || op == "unchecked") {
        let done = checklist_progress(value) == Some(1.0);
        return if op == "checked" { done } else { !done };
    }
    if op == "checked" {
        return value == &Value::Bool(true);
    }
    if op == "unchecked" {
        return value != &Value::Bool(true);
    }
    let target = match &filter.value {
        None | Some(Value::Null) => return true,
        Some(Value::String(s)) if s.is_empty() => return true,
        Some(v) => v.clone(),
    };
    let target_text = plain(&target);
    let target_num = match &target {
        Value::Number(n) => n.as_f64(),
        Value::String(s) if !s.trim().is_empty() => s.trim().parse().ok(),
        _ => None,
    }
    .filter(|n: &f64| n.is_finite());
    match field.kind.as_str() {
        "number" => {
            let (Some(v), Some(n)) = (value.as_f64(), target_num) else {
                return op == "isNot";
            };
            match op {
                "is" => v == n,
                "isNot" => v != n,
                "gt" => v > n,
                "lt" => v < n,
                _ => true,
            }
        }
        "select" => match op {
            "is" => value.as_str() == Some(target_text.as_str()),
            "isNot" => value.as_str() != Some(target_text.as_str()),
            _ => true,
        },
        "multiSelect" | "person" | "createdBy" | "editedBy" => {
            let has = value
                .as_array()
                .is_some_and(|a| a.iter().any(|x| x.as_str() == Some(target_text.as_str())));
            match op {
                "contains" => has,
                "notContains" => !has,
                _ => true,
            }
        }
        "rollup" | "formula" => {
            if let (Some(v), Some(n)) = (value.as_f64().filter(|_| value.is_number()), target_num) {
                return match op {
                    "is" => v == n,
                    "isNot" => v != n,
                    "gt" => v > n,
                    "lt" => v < n,
                    _ => plain(value).contains(&target_text),
                };
            }
            let v = cell_text(field, value, ctx).to_lowercase();
            let t = target_text.to_lowercase();
            match op {
                "gt" => !value.is_null() && v > t,
                "lt" => !value.is_null() && v < t,
                "is" => v == t,
                "isNot" => v != t,
                "contains" => v.contains(&t),
                _ => true,
            }
        }
        "date" | "createdTime" | "editedTime" => {
            let Some(v) = value.as_str() else {
                return false;
            };
            let v = &v[..v.len().min(10)];
            let t = target_text.as_str();
            match op {
                "is" => v == t,
                "gt" => v > t,
                "lt" => v < t,
                _ => true,
            }
        }
        _ => {
            let v = cell_text(field, value, ctx).to_lowercase();
            let t = target_text.to_lowercase();
            match op {
                "contains" => v.contains(&t),
                "notContains" => !v.contains(&t),
                "is" => v == t,
                "isNot" => v != t,
                _ => true,
            }
        }
    }
}

/// A view's rows after its filters and sorts (manual order when unsorted).
pub fn view_rows(
    db: &DatabaseSchema,
    view: &ViewInfo,
    rows: &HashMap<String, RowData>,
    ctx: &dyn CellContext,
) -> Vec<String> {
    let mut ids: Vec<String> = view
        .row_order
        .iter()
        .filter(|id| {
            view.filters.iter().all(|f| {
                db.fields.get(&f.field_id).is_none_or(|field| {
                    let v = db.cell(field, id, rows.get(*id), ctx);
                    matches_filter(field, &v, f, ctx)
                })
            })
        })
        .cloned()
        .collect();
    if !view.sorts.is_empty() {
        let keys: HashMap<&String, Vec<Value>> = ids
            .iter()
            .map(|id| {
                let vals = view
                    .sorts
                    .iter()
                    .map(|s| {
                        db.fields
                            .get(&s.field_id)
                            .map_or(Value::Null, |f| db.cell(f, id, rows.get(id), ctx))
                    })
                    .collect();
                (id, vals)
            })
            .collect();
        let mut sorted = ids.clone();
        sorted.sort_by(|a, b| {
            for (i, s) in view.sorts.iter().enumerate() {
                let Some(field) = db.fields.get(&s.field_id) else {
                    continue;
                };
                let (x, y) = (&keys[a][i], &keys[b][i]);
                let mut o = compare_cells(field, x, y, ctx);
                // Empty cells stay last whichever the direction.
                let empty = |v: &Value| v.is_null() || v.as_str() == Some("");
                if s.desc && !(empty(x) || empty(y)) {
                    o = o.reverse();
                }
                if o != std::cmp::Ordering::Equal {
                    return o;
                }
            }
            std::cmp::Ordering::Equal
        });
        ids = sorted;
    }
    ids
}

// ---- writing ----------------------------------------------------------------

/// A JSON value as a Yjs value.
pub fn json_any(v: &Value) -> Any {
    match v {
        Value::Null => Any::Null,
        Value::Bool(b) => Any::Bool(*b),
        Value::Number(n) => Any::from(n.as_f64().unwrap_or(0.0)),
        Value::String(s) => Any::from(s.as_str()),
        Value::Array(a) => Any::from(a.iter().map(json_any).collect::<Vec<_>>()),
        Value::Object(o) => Any::from(
            o.iter()
                .map(|(k, v)| (k.clone(), json_any(v)))
                .collect::<HashMap<String, Any>>(),
        ),
    }
}

fn get_map(doc: &Doc, name: &str) -> MapRef {
    doc.get_or_insert_map(name)
}

fn view_maps<T: ReadTxn>(txn: &T, views: &MapRef) -> Vec<(String, MapRef)> {
    views
        .iter(txn)
        .filter_map(|(id, v)| match v {
            Out::YMap(m) => Some((id.to_owned(), m)),
            _ => None,
        })
        .collect()
}

fn array_in<T: ReadTxn>(txn: &T, m: &MapRef, key: &str) -> Option<ArrayRef> {
    match m.get(txn, key) {
        Some(Out::YArray(a)) => Some(a),
        _ => None,
    }
}

/// Make the maps a database doc needs (call before opening a transaction).
pub fn database_maps(doc: &Doc) -> (MapRef, MapRef, MapRef) {
    (
        get_map(doc, "fields"),
        get_map(doc, "rows"),
        get_map(doc, "views"),
    )
}

/// Add a view, with the fields and rows of the first one in its order.
pub fn add_view(
    txn: &mut TransactionMut,
    doc_maps: &(MapRef, MapRef, MapRef),
    name: &str,
    layout: &str,
) -> String {
    let (fields, rows, views) = doc_maps;
    let id = uuid::Uuid::new_v4().to_string();
    let db = read_database(txn);
    let (field_order, row_order) = match db.views.first() {
        Some(v) => (v.field_order.clone(), v.row_order.clone()),
        None => (
            fields.keys(txn).map(str::to_owned).collect::<Vec<_>>(),
            rows.keys(txn).map(str::to_owned).collect::<Vec<_>>(),
        ),
    };
    let position = db.views.len() as f64 + 1.0;
    let mut props: Vec<(&str, yrs::In)> = vec![
        ("name", Any::from(name).into()),
        ("layout", Any::from(layout).into()),
        ("position", Any::from(position).into()),
        (
            "fieldOrder",
            ArrayPrelim::from_iter(field_order.iter().map(|f| Any::from(f.as_str()))).into(),
        ),
        (
            "rowOrder",
            ArrayPrelim::from_iter(row_order.into_iter().map(Any::from)).into(),
        ),
        ("widths", MapPrelim::default().into()),
        ("hidden", MapPrelim::default().into()),
        ("sorts", ArrayPrelim::default().into()),
        ("filters", ArrayPrelim::default().into()),
    ];
    // As the app does: the first fields of the right type, in the view's order.
    let of_kind = |kind: &str| -> Vec<String> {
        field_order
            .iter()
            .filter(|id| db.fields.get(*id).is_some_and(|f| f.kind == kind))
            .cloned()
            .collect()
    };
    let (selects, dates, media) = (of_kind("select"), of_kind("date"), of_kind("media"));
    if layout == "board"
        && let Some(f) = selects.first()
    {
        props.push(("groupBy", Any::from(f.as_str()).into()));
    }
    if matches!(layout, "calendar" | "timeline")
        && let Some(f) = dates.first()
    {
        props.push(("dateField", Any::from(f.as_str()).into()));
    }
    if layout == "timeline"
        && let Some(f) = dates.get(1)
    {
        props.push(("endField", Any::from(f.as_str()).into()));
    }
    if layout == "gallery"
        && let Some(f) = media.first()
    {
        props.push(("coverField", Any::from(f.as_str()).into()));
    }
    views.insert(txn, id.as_str(), MapPrelim::from_iter(props));
    id
}

/// A view's settings to change: `Some(None)` clears one.
#[derive(Debug, Clone, Default)]
pub struct ViewChange {
    pub name: Option<String>,
    pub group_by: Option<Option<String>>,
    pub date_field: Option<Option<String>>,
    pub end_field: Option<Option<String>>,
    pub cover_field: Option<Option<String>>,
    /// Replace the sorts, first sort first.
    pub sorts: Option<Vec<Sort>>,
    /// Replace the filters (a row must pass them all).
    pub filters: Option<Vec<Filter>>,
}

/// Change a view's name and settings. False: there is no such view.
pub fn update_view(doc: &Doc, id: &str, change: &ViewChange) -> bool {
    let (_, _, views) = database_maps(doc);
    let mut txn = doc.transact_mut();
    let Some(Out::YMap(v)) = views.get(&txn, id) else {
        return false;
    };
    if let Some(name) = &change.name {
        v.insert(&mut txn, "name", name.as_str());
    }
    for (key, value) in [
        ("groupBy", &change.group_by),
        ("dateField", &change.date_field),
        ("endField", &change.end_field),
        ("coverField", &change.cover_field),
    ] {
        match value {
            Some(Some(f)) => {
                v.insert(&mut txn, key, f.as_str());
            }
            Some(None) => {
                v.remove(&mut txn, key);
            }
            None => {}
        }
    }
    let lists = [
        ("sorts", change.sorts.as_ref().map(serde_json::to_value)),
        ("filters", change.filters.as_ref().map(serde_json::to_value)),
    ];
    for (key, list) in lists {
        let Some(Ok(Value::Array(items))) = list else {
            continue;
        };
        let items: Vec<Any> = items.iter().map(json_any).collect();
        match array_in(&txn, &v, key) {
            Some(a) => {
                let n = a.len(&txn);
                a.remove_range(&mut txn, 0, n);
                a.insert_range(&mut txn, 0, items);
            }
            None => {
                v.insert(&mut txn, key, ArrayPrelim::from_iter(items));
            }
        }
    }
    true
}

/// Delete a view, never the last one. False: nothing was deleted.
pub fn delete_view(doc: &Doc, id: &str) -> bool {
    let (_, _, views) = database_maps(doc);
    let mut txn = doc.transact_mut();
    if views.len(&txn) <= 1 || views.get(&txn, id).is_none() {
        return false;
    }
    views.remove(&mut txn, id);
    true
}

/// What a new field is set up with.
#[derive(Debug, Clone, Default)]
pub struct NewField {
    pub name: String,
    pub kind: String,
    pub primary: bool,
    /// Select choices: (name, color).
    pub options: Vec<(String, Option<String>)>,
    pub relation: Option<String>,
    pub rollup: Option<RollupConfig>,
    pub formula: Option<String>,
}

/// Add a field at the end of every view (the title at the start). Returns its id.
pub fn add_field(
    txn: &mut TransactionMut,
    doc_maps: &(MapRef, MapRef, MapRef),
    field: &NewField,
) -> String {
    let (fields, _, views) = doc_maps;
    let id = uuid::Uuid::new_v4().to_string();
    let mut options: Vec<(&str, yrs::In)> = Vec::new();
    if !field.options.is_empty() {
        let choices: Vec<yrs::In> = field
            .options
            .iter()
            .enumerate()
            .map(|(i, (name, color))| {
                let color = color
                    .clone()
                    .filter(|c| OPTION_COLORS.contains(&c.as_str()))
                    .unwrap_or_else(|| OPTION_COLORS[(i + 1) % OPTION_COLORS.len()].into());
                MapPrelim::from([
                    ("id", Any::from(uuid::Uuid::new_v4().to_string())),
                    ("name", Any::from(name.as_str())),
                    ("color", Any::from(color)),
                ])
                .into()
            })
            .collect();
        options.push((
            SELECT,
            MapPrelim::from_iter([("choices", ArrayPrelim::from_iter(choices))]).into(),
        ));
    }
    if let Some(db) = &field.relation {
        options.push((
            "relation",
            MapPrelim::from([("databaseId", Any::from(db.as_str()))]).into(),
        ));
    }
    if let Some(r) = &field.rollup {
        let mut m: Vec<(&str, Any)> = vec![("calc", Any::from(r.calc.as_str()))];
        if let Some(f) = &r.relation_field {
            m.push(("relationField", Any::from(f.as_str())));
        }
        if let Some(f) = &r.target_field {
            m.push(("targetField", Any::from(f.as_str())));
        }
        options.push(("rollup", MapPrelim::from_iter(m).into()));
    }
    if let Some(expr) = &field.formula {
        options.push((
            "formula",
            MapPrelim::from([("expression", Any::from(expr.as_str()))]).into(),
        ));
    }
    let mut props: Vec<(&str, yrs::In)> = vec![
        ("name", Any::from(field.name.as_str()).into()),
        ("type", Any::from(field.kind.as_str()).into()),
        ("options", MapPrelim::from_iter(options).into()),
    ];
    if field.primary {
        props.push(("primary", Any::Bool(true).into()));
    }
    fields.insert(txn, id.as_str(), MapPrelim::from_iter(props));
    for (_, v) in view_maps(txn, views) {
        if let Some(order) = array_in(txn, &v, "fieldOrder") {
            if field.primary {
                order.insert(txn, 0, Any::from(id.as_str()));
            } else {
                order.push_back(txn, Any::from(id.as_str()));
            }
        }
    }
    id
}

/// Give a new database its title field and first view. Returns the title field's id.
pub fn init_database(
    txn: &mut TransactionMut,
    doc_maps: &(MapRef, MapRef, MapRef),
    title: &str,
) -> String {
    add_view(txn, doc_maps, "Grid", "grid");
    add_field(
        txn,
        doc_maps,
        &NewField {
            name: title.into(),
            kind: "text".into(),
            primary: true,
            ..NewField::default()
        },
    )
}

/// Add rows with these ids at the end of every view (their row docs hold the cells).
pub fn add_rows(
    txn: &mut TransactionMut,
    doc_maps: &(MapRef, MapRef, MapRef),
    ids: &[String],
    by: &str,
    now_ms: f64,
) {
    let (_, rows, views) = doc_maps;
    for id in ids {
        rows.insert(
            txn,
            id.as_str(),
            MapPrelim::from([
                ("createdAt", Any::from(now_ms)),
                ("createdBy", Any::from(by)),
            ]),
        );
    }
    for (_, v) in view_maps(txn, views) {
        if let Some(order) = array_in(txn, &v, "rowOrder") {
            order.insert_range(
                txn,
                order.len(txn),
                ids.iter().map(|id| Any::from(id.as_str())),
            );
        }
    }
}

/// Remove rows from the database and its views. Returns those that were there.
pub fn delete_rows(
    txn: &mut TransactionMut,
    doc_maps: &(MapRef, MapRef, MapRef),
    ids: &[String],
) -> Vec<String> {
    let (_, rows, views) = doc_maps;
    let gone: Vec<String> = ids
        .iter()
        .filter(|id| rows.contains_key(txn, id))
        .cloned()
        .collect();
    for id in &gone {
        rows.remove(txn, id);
    }
    for (_, v) in view_maps(txn, views) {
        if let Some(order) = array_in(txn, &v, "rowOrder") {
            let items: Vec<Option<String>> = order
                .iter(txn)
                .map(|x| any_json(Some(x)).as_str().map(str::to_owned))
                .collect();
            for i in (0..items.len()).rev() {
                if items[i].as_ref().is_some_and(|x| gone.contains(x)) {
                    order.remove(txn, i as u32);
                }
            }
        }
    }
    gone
}

/// Set cells of a row doc (empty values remove theirs) and stamp the edit.
pub fn set_cells(
    txn: &mut TransactionMut,
    cells: &MapRef,
    meta: &MapRef,
    values: &[(String, Value)],
    by: &str,
    now_ms: f64,
) {
    for (field, value) in values {
        if is_blank_cell(value) {
            cells.remove(txn, field);
        } else {
            cells.insert(txn, field.as_str(), json_any(value));
        }
    }
    meta.insert(txn, "editedAt", Any::from(now_ms));
    meta.insert(txn, "editedBy", Any::from(by));
}

/// Delete a field (never the title) and every view's mention of it. Row
/// docs keep their values, unseen, as the app does.
pub fn delete_field(doc: &Doc, id: &str) {
    let (fields, _, views) = database_maps(doc);
    let mut txn = doc.transact_mut();
    match fields.get(&txn, id) {
        Some(Out::YMap(f)) if any_json(f.get(&txn, "primary")) != Value::Bool(true) => {}
        _ => return,
    }
    fields.remove(&mut txn, id);
    for (_, v) in view_maps(&txn, &views) {
        if let Some(order) = array_in(&txn, &v, "fieldOrder") {
            let items: Vec<Value> = order.iter(&txn).map(|x| any_json(Some(x))).collect();
            for i in (0..items.len()).rev() {
                if items[i].as_str() == Some(id) {
                    order.remove(&mut txn, i as u32);
                }
            }
        }
        for key in ["widths", "hidden"] {
            if let Some(Out::YMap(m)) = v.get(&txn, key) {
                m.remove(&mut txn, id);
            }
        }
        for key in ["sorts", "filters"] {
            if let Some(list) = array_in(&txn, &v, key) {
                let items: Vec<Value> = list
                    .iter(&txn)
                    .map(|x| x.to_json(&txn).into_json())
                    .collect();
                for i in (0..items.len()).rev() {
                    if items[i].get("fieldId").and_then(Value::as_str) == Some(id) {
                        list.remove(&mut txn, i as u32);
                    }
                }
            }
        }
        for key in ["groupBy", "dateField", "endField", "coverField"] {
            if str_of(v.get(&txn, key)).as_deref() == Some(id) {
                v.remove(&mut txn, key);
            }
        }
    }
}

/// Turn a value given through the API into what the cell stores, for this
/// field. Select options may be named; people and rows are ids. Errors are
/// messages for people.
pub fn cell_input(field: &FieldInfo, value: &Value) -> Result<Value, String> {
    if is_computed(&field.kind) {
        return Err(format!("\"{}\" is worked out, not written.", field.name));
    }
    if value.is_null() {
        return Ok(Value::Null);
    }
    let bad = |what: &str| Err(format!("\"{}\" takes {what}.", field.name));
    match field.kind.as_str() {
        "text" | "url" => match value {
            Value::String(_) => Ok(value.clone()),
            Value::Number(n) => Ok(Value::String(js_number(n.as_f64().unwrap_or(0.0)))),
            _ => bad("text"),
        },
        "number" => match value {
            Value::Number(_) => Ok(value.clone()),
            Value::String(s) if s.trim().is_empty() => Ok(Value::Null),
            Value::String(s) => match s.trim().replace([',', ' '], "").parse::<f64>() {
                Ok(n) if n.is_finite() => Ok(serde_json::json!(n)),
                _ => bad("a number"),
            },
            _ => bad("a number"),
        },
        "checkbox" => match value {
            Value::Bool(_) => Ok(value.clone()),
            _ => bad("true or false"),
        },
        "date" => match value.as_str() {
            Some("") => Ok(Value::Null),
            Some(s) if is_day(s) && s.len() == 10 => Ok(value.clone()),
            _ => bad("a day, like 2026-12-31"),
        },
        "select" | "multiSelect" => {
            let wanted: Vec<&Value> = match value {
                Value::Array(a) if field.kind == "multiSelect" => a.iter().collect(),
                Value::String(_) => vec![value],
                _ => {
                    return bad(if field.kind == "select" {
                        "an option's name or id"
                    } else {
                        "a list of options' names or ids"
                    });
                }
            };
            let mut ids = Vec::new();
            for w in wanted {
                let Some(s) = w.as_str() else {
                    return bad("options' names or ids");
                };
                if s.is_empty() {
                    continue;
                }
                let ids_found = option_ids(field, &Value::String(s.to_owned()));
                let Some(id) = ids_found.into_iter().next() else {
                    return Err(format!("\"{}\" has no option \"{s}\".", field.name));
                };
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
            Ok(if field.kind == "select" {
                ids.into_iter().next().map_or(Value::Null, Value::String)
            } else {
                Value::Array(ids.into_iter().map(Value::String).collect())
            })
        }
        "person" | "relation" | "media" => match value {
            Value::Array(a) if a.iter().all(Value::is_string) => Ok(value.clone()),
            Value::String(s) if field.kind != "media" => {
                Ok(Value::Array(vec![Value::String(s.clone())]))
            }
            _ => bad("a list of ids"),
        },
        "checklist" => match value {
            Value::Array(a) => {
                let mut items = Vec::new();
                for item in a {
                    match item {
                        Value::String(s) => items.push(Value::String(format!("o:{s}"))),
                        Value::Object(o) => {
                            let text = o.get("text").and_then(Value::as_str).unwrap_or("");
                            let done = o.get("done").and_then(Value::as_bool).unwrap_or(false);
                            items.push(Value::String(format!(
                                "{}:{text}",
                                if done { "x" } else { "o" }
                            )));
                        }
                        _ => return bad("a list of items ({\"text\", \"done\"})"),
                    }
                }
                Ok(Value::Array(items))
            }
            _ => bad("a list of items ({\"text\", \"done\"})"),
        },
        _ => bad("nothing"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Ctx(HashMap<String, DatabaseData>);
    impl CellContext for Ctx {
        fn database(&self, id: &str) -> Option<&DatabaseData> {
            self.0.get(id)
        }
        fn person_name(&self, id: &str) -> Option<String> {
            (id == "u1").then(|| "Ada".into())
        }
    }

    fn row(doc: &Doc, values: &[(String, Value)]) -> RowData {
        let (cells, meta) = (
            doc.get_or_insert_map("cells"),
            doc.get_or_insert_map("meta"),
        );
        set_cells(&mut doc.transact_mut(), &cells, &meta, values, "u1", 0.0);
        read_row(&doc.transact())
    }

    #[test]
    fn builds_a_database_and_reads_it_back_with_computed_cells() {
        let doc = Doc::new();
        let maps = database_maps(&doc);
        let (title, price, qty, total, status, row_ids) = {
            let mut txn = doc.transact_mut();
            let title = init_database(&mut txn, &maps, "Item");
            let f = |name: &str, kind: &str| NewField {
                name: name.into(),
                kind: kind.into(),
                ..NewField::default()
            };
            let price = add_field(&mut txn, &maps, &f("Price", "number"));
            let qty = add_field(&mut txn, &maps, &f("Qty", "number"));
            let total = add_field(
                &mut txn,
                &maps,
                &NewField {
                    formula: Some(r#"prop("Price") * prop("Qty")"#.into()),
                    ..f("Total", "formula")
                },
            );
            let status = add_field(
                &mut txn,
                &maps,
                &NewField {
                    options: vec![("Open".into(), None), ("Done".into(), Some("green".into()))],
                    ..f("Status", "select")
                },
            );
            let ids: Vec<String> = vec!["r1".into(), "r2".into(), "r3".into()];
            add_rows(&mut txn, &maps, &ids, "u1", 1_765_000_000_000.0);
            (title, price, qty, total, status, ids)
        };
        let db = read_database(&doc.transact());
        assert_eq!(db.views.len(), 1);
        assert_eq!(db.views[0].row_order, row_ids);
        assert_eq!(db.ordered_fields()[0].id, title);
        assert_eq!(db.fields[&status].options.len(), 2);

        let status_field = db.fields[&status].clone();
        let done = cell_input(&status_field, &Value::String("done".into())).unwrap();
        assert_eq!(
            done,
            Value::String(db.fields[&status].options[1].id.clone())
        );
        assert!(cell_input(&status_field, &Value::String("Nope".into())).is_err());

        let mut rows = HashMap::new();
        for (i, id) in row_ids.iter().enumerate() {
            let d = Doc::new();
            rows.insert(
                id.clone(),
                row(
                    &d,
                    &[
                        (
                            title.clone(),
                            Value::String(format!("Row {}", [2, 10, 1][i])),
                        ),
                        (price.clone(), serde_json::json!(2.5)),
                        (qty.clone(), serde_json::json!(i as f64 + 1.0)),
                        (
                            status.clone(),
                            if i == 0 { done.clone() } else { Value::Null },
                        ),
                    ],
                ),
            );
        }
        let ctx = Ctx(HashMap::new());
        let total_field = &db.fields[&total];
        assert_eq!(
            db.cell(total_field, "r2", rows.get("r2"), &ctx),
            serde_json::json!(5.0)
        );
        let by = &db.cell(
            &FieldInfo {
                kind: "createdBy".into(),
                ..total_field.clone()
            },
            "r1",
            rows.get("r1"),
            &ctx,
        );
        assert_eq!(
            cell_text(total_field, &serde_json::json!(0.1 + 0.2), &ctx),
            "0.3"
        );
        assert_eq!(by, &serde_json::json!(["u1"]));
        let created = db.cell(
            &FieldInfo {
                kind: "createdTime".into(),
                ..total_field.clone()
            },
            "r1",
            None,
            &ctx,
        );
        assert_eq!(created, Value::String("2025-12-06T05:46".into()));

        // Sorted by title, naturally; then filtered by status.
        let mut view = db.views[0].clone();
        view.sorts = vec![Sort {
            field_id: title.clone(),
            desc: false,
        }];
        assert_eq!(view_rows(&db, &view, &rows, &ctx), ["r3", "r1", "r2"]);
        view.sorts[0].desc = true;
        assert_eq!(view_rows(&db, &view, &rows, &ctx), ["r2", "r1", "r3"]);
        view.filters = vec![Filter {
            field_id: status.clone(),
            op: "isEmpty".into(),
            value: None,
        }];
        assert_eq!(view_rows(&db, &view, &rows, &ctx), ["r2", "r3"]);

        // Deleting a row takes it out of every view.
        {
            let mut txn = doc.transact_mut();
            add_view(&mut txn, &maps, "Board", "board");
            assert_eq!(
                delete_rows(&mut txn, &maps, &["r2".into(), "nope".into()]),
                ["r2"]
            );
        }
        let db = read_database(&doc.transact());
        assert_eq!(db.views[1].group_by.as_deref(), Some(status.as_str()));
        for v in &db.views {
            assert_eq!(v.row_order, ["r1", "r3"]);
        }
        delete_field(&doc, &status);
        delete_field(&doc, &title); // the title stays
        let db = read_database(&doc.transact());
        assert!(!db.fields.contains_key(&status) && db.fields.contains_key(&title));
        assert!(
            db.views
                .iter()
                .all(|v| v.group_by.is_none() && !v.field_order.contains(&status))
        );
    }

    #[test]
    fn rollups_read_the_related_database() {
        let (tasks_doc, projects_doc) = (Doc::new(), Doc::new());
        let (tm, pm) = (database_maps(&tasks_doc), database_maps(&projects_doc));
        let hours = {
            let mut txn = tasks_doc.transact_mut();
            init_database(&mut txn, &tm, "Task");
            let h = add_field(
                &mut txn,
                &tm,
                &NewField {
                    name: "Hours".into(),
                    kind: "number".into(),
                    ..NewField::default()
                },
            );
            add_rows(&mut txn, &tm, &["t1".into(), "t2".into()], "u1", 0.0);
            h
        };
        let (link, sum) = {
            let mut txn = projects_doc.transact_mut();
            init_database(&mut txn, &pm, "Project");
            let link = add_field(
                &mut txn,
                &pm,
                &NewField {
                    name: "Tasks".into(),
                    kind: "relation".into(),
                    relation: Some("tasks".into()),
                    ..NewField::default()
                },
            );
            let sum = add_field(
                &mut txn,
                &pm,
                &NewField {
                    name: "Hours".into(),
                    kind: "rollup".into(),
                    rollup: Some(RollupConfig {
                        relation_field: Some(link.clone()),
                        target_field: Some(hours.clone()),
                        calc: "sum".into(),
                    }),
                    ..NewField::default()
                },
            );
            (link, sum)
        };
        let mut task_rows = HashMap::new();
        for (id, h) in [("t1", 1.5), ("t2", 2.0)] {
            task_rows.insert(
                id.to_owned(),
                row(&Doc::new(), &[(hours.clone(), serde_json::json!(h))]),
            );
        }
        let ctx = Ctx(HashMap::from([(
            "tasks".to_owned(),
            DatabaseData {
                schema: read_database(&tasks_doc.transact()),
                rows: task_rows,
            },
        )]));
        let projects = read_database(&projects_doc.transact());
        let p = row(&Doc::new(), &[(link, serde_json::json!(["t1", "t2"]))]);
        assert_eq!(
            projects.cell(&projects.fields[&sum], "p1", Some(&p), &ctx),
            serde_json::json!(3.5)
        );
    }

    #[test]
    fn new_views_pick_their_fields_as_the_app_does_and_can_be_changed() {
        let doc = Doc::new();
        let maps = database_maps(&doc);
        let f = |name: &str, kind: &str| NewField {
            name: name.into(),
            kind: kind.into(),
            ..NewField::default()
        };
        let (start, end, pics, timeline, gallery) = {
            let mut txn = doc.transact_mut();
            init_database(&mut txn, &maps, "Name");
            let start = add_field(&mut txn, &maps, &f("Start", "date"));
            let end = add_field(&mut txn, &maps, &f("End", "date"));
            let pics = add_field(&mut txn, &maps, &f("Pictures", "media"));
            let timeline = add_view(&mut txn, &maps, "Plan", "timeline");
            let gallery = add_view(&mut txn, &maps, "Pictures", "gallery");
            (start, end, pics, timeline, gallery)
        };
        let db = read_database(&doc.transact());
        let tl = db.view(&timeline).unwrap();
        assert_eq!(
            (
                tl.layout.as_str(),
                tl.date_field.as_ref(),
                tl.end_field.as_ref()
            ),
            ("timeline", Some(&start), Some(&end))
        );
        assert_eq!(db.view(&gallery).unwrap().cover_field.as_ref(), Some(&pics));

        let change = ViewChange {
            name: Some("Roadmap".into()),
            end_field: Some(None),
            ..ViewChange::default()
        };
        assert!(update_view(&doc, &timeline, &change));
        assert!(!update_view(&doc, "nope", &change));
        let db = read_database(&doc.transact());
        let tl = db.view(&timeline).unwrap();
        assert_eq!((tl.name.as_str(), tl.end_field.as_ref()), ("Roadmap", None));

        assert!(delete_view(&doc, &timeline) && delete_view(&doc, &gallery));
        let last = read_database(&doc.transact()).views[0].id.clone();
        assert!(!delete_view(&doc, &last), "the last view stays");
    }

    #[test]
    fn natural_order() {
        assert_eq!(natural_cmp("row 2", "row 10"), std::cmp::Ordering::Less);
        assert_eq!(natural_cmp("a", "b"), std::cmp::Ordering::Less);
    }
}
