//! A database as a plain table, for reading (search and AI): its fields, its
//! rows in the first view's order, and each row's cells as text. Computed
//! fields the app works out itself (formulas, rollups) stay empty here.

use std::collections::HashMap;

use serde_json::Value;
use yrs::{Array, Map, Out, ReadTxn, Transact};

use crate::{CollabError, load};

#[derive(Debug, Clone, PartialEq)]
pub struct Column {
    pub id: String,
    pub name: String,
    /// The field type, as the app names it (`text`, `select`, `date`…).
    pub kind: String,
    /// Select choices: option id → name.
    pub options: HashMap<String, String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Table {
    /// The fields in the first view's order, the row title first.
    pub columns: Vec<Column>,
    /// The row ids in the first view's order, then any it does not list.
    pub rows: Vec<String>,
    /// When each row was made (ms since 1970) and by whom.
    pub created: HashMap<String, (f64, String)>,
}

fn any_json(out: Option<Out>) -> Value {
    match out {
        Some(Out::Any(any)) => serde_json::to_value(&any).unwrap_or(Value::Null),
        _ => Value::Null,
    }
}

/// The fields and rows of a database doc.
pub fn database_table(state: &[u8], updates: &[Vec<u8>]) -> Result<Table, CollabError> {
    let doc = load(state, updates)?;
    let txn = doc.transact();
    let mut table = Table::default();

    let mut columns: HashMap<String, (bool, Column)> = HashMap::new();
    if let Some(fields) = txn.get_map("fields") {
        for (id, f) in fields.iter(&txn) {
            let Out::YMap(f) = f else { continue };
            let text = |k: &str| any_json(f.get(&txn, k)).as_str().unwrap_or("").to_owned();
            let primary = any_json(f.get(&txn, "primary")) == Value::Bool(true);
            let mut options = HashMap::new();
            if let Some(Out::YMap(all)) = f.get(&txn, "options")
                && let Some(Out::YMap(select)) = all.get(&txn, "select")
                && let Some(Out::YArray(choices)) = select.get(&txn, "choices")
            {
                for choice in choices.iter(&txn) {
                    if let Out::YMap(c) = choice {
                        let id = any_json(c.get(&txn, "id"));
                        let name = any_json(c.get(&txn, "name"));
                        if let (Some(id), Some(name)) = (id.as_str(), name.as_str()) {
                            options.insert(id.to_owned(), name.to_owned());
                        }
                    }
                }
            }
            let column = Column {
                id: id.to_owned(),
                name: text("name"),
                kind: text("type"),
                options,
            };
            columns.insert(id.to_owned(), (primary, column));
        }
    }

    // The first view by id, for a stable order.
    let (mut field_order, mut row_order) = (Vec::new(), Vec::new());
    if let Some(views) = txn.get_map("views") {
        let mut ids: Vec<(String, Out)> =
            views.iter(&txn).map(|(k, v)| (k.to_owned(), v)).collect();
        ids.sort_by(|a, b| a.0.cmp(&b.0));
        if let Some((_, Out::YMap(view))) = ids.into_iter().next() {
            let list = |key: &str| -> Vec<String> {
                match view.get(&txn, key) {
                    Some(Out::YArray(a)) => a
                        .iter(&txn)
                        .filter_map(|v| any_json(Some(v)).as_str().map(str::to_owned))
                        .collect(),
                    _ => Vec::new(),
                }
            };
            field_order = list("fieldOrder");
            row_order = list("rowOrder");
        }
    }
    let mut rest: Vec<&String> = columns
        .keys()
        .filter(|k| !field_order.contains(k))
        .collect();
    rest.sort();
    let order: Vec<String> = field_order.iter().chain(rest).cloned().collect();
    let mut ordered: Vec<(bool, Column)> = order
        .iter()
        .filter_map(|id| columns.get(id).cloned())
        .collect();
    ordered.sort_by_key(|(primary, _)| !primary); // stable: the title first
    table.columns = ordered.into_iter().map(|(_, c)| c).collect();

    if let Some(rows) = txn.get_map("rows") {
        for (id, r) in rows.iter(&txn) {
            let (mut at, mut by) = (0.0, String::new());
            if let Out::YMap(r) = r {
                at = any_json(r.get(&txn, "createdAt")).as_f64().unwrap_or(0.0);
                by = any_json(r.get(&txn, "createdBy"))
                    .as_str()
                    .unwrap_or("")
                    .to_owned();
            }
            table.created.insert(id.to_owned(), (at, by));
        }
    }
    let mut listed: Vec<String> = row_order
        .into_iter()
        .filter(|id| table.created.contains_key(id))
        .collect();
    let mut others: Vec<&String> = table
        .created
        .keys()
        .filter(|id| !listed.contains(id))
        .collect();
    others.sort_by(|a, b| table.created[*a].0.total_cmp(&table.created[*b].0));
    listed.extend(others.into_iter().cloned());
    table.rows = listed;
    Ok(table)
}

/// Keys of a Yjs map and their values.
pub type Values = HashMap<String, Value>;

/// A row doc's cells (field id → value) and meta (`updatedAt`, `updatedBy`…).
pub fn row_values(state: &[u8], updates: &[Vec<u8>]) -> Result<(Values, Values), CollabError> {
    let doc = load(state, updates)?;
    let txn = doc.transact();
    let read = |name: &str| -> HashMap<String, Value> {
        txn.get_map(name)
            .map(|m| {
                m.iter(&txn)
                    .map(|(k, v)| (k.to_owned(), any_json(Some(v))))
                    .collect()
            })
            .unwrap_or_default()
    };
    Ok((read("cells"), read("meta")))
}

/// A day or a time from ms since 1970, as `YYYY-MM-DD HH:MM` (UTC).
fn time_text(ms: f64) -> String {
    let secs = (ms / 1000.0) as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil date from days since 1970 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}",
        rem / 3600,
        rem % 3600 / 60
    )
}

/// One cell as text. `people` names users by id; `created` is the row's
/// creation (ms, user) and `meta` its row doc's meta.
pub fn cell_text(
    column: &Column,
    value: &Value,
    created: Option<&(f64, String)>,
    meta: &HashMap<String, Value>,
    people: &dyn Fn(&str) -> String,
) -> String {
    let strings = |v: &Value| -> Vec<String> {
        match v {
            Value::Array(a) => a
                .iter()
                .filter_map(|x| x.as_str().map(str::to_owned))
                .collect(),
            Value::String(s) if !s.is_empty() => vec![s.clone()],
            _ => Vec::new(),
        }
    };
    match column.kind.as_str() {
        "select" | "multiSelect" => strings(value)
            .iter()
            .filter_map(|id| column.options.get(id).cloned())
            .collect::<Vec<_>>()
            .join(", "),
        "person" => strings(value)
            .iter()
            .map(|id| people(id))
            .collect::<Vec<_>>()
            .join(", "),
        "createdBy" => created.map(|c| people(&c.1)).unwrap_or_default(),
        "editedBy" => meta
            .get("updatedBy")
            .and_then(Value::as_str)
            .map(people)
            .unwrap_or_default(),
        "createdTime" => created.map(|c| time_text(c.0)).unwrap_or_default(),
        "editedTime" => meta
            .get("updatedAt")
            .and_then(Value::as_f64)
            .map(time_text)
            .unwrap_or_default(),
        "checkbox" => if value == &Value::Bool(true) {
            "Yes"
        } else {
            "No"
        }
        .into(),
        "relation" => match strings(value).len() {
            0 => String::new(),
            n => format!("{n} linked"),
        },
        "media" => match strings(value).len() {
            0 => String::new(),
            1 => "1 file".into(),
            n => format!("{n} files"),
        },
        "checklist" => strings(value)
            .iter()
            .map(|s| match s.split_at_checked(2) {
                Some(("x:", t)) => format!("[x] {t}"),
                Some(("o:", t)) => format!("[ ] {t}"),
                _ => format!("[ ] {s}"),
            })
            .collect::<Vec<_>>()
            .join("; "),
        "formula" | "rollup" => String::new(),
        _ => match value {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            Value::Bool(b) => if *b { "Yes" } else { "No" }.into(),
            _ => String::new(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use yrs::{ArrayPrelim, Doc, MapPrelim, WriteTxn};

    #[test]
    fn a_database_reads_as_a_table() {
        let doc = Doc::new();
        {
            let mut txn = doc.transact_mut();
            let fields = txn.get_or_insert_map("fields");
            let f = fields.insert(
                &mut txn,
                "status",
                MapPrelim::from([
                    ("name", yrs::Any::from("Status")),
                    ("type", yrs::Any::from("select")),
                ]),
            );
            let options = f.insert(&mut txn, "options", MapPrelim::default());
            let select = options.insert(&mut txn, "select", MapPrelim::default());
            let choices = select.insert(&mut txn, "choices", ArrayPrelim::default());
            choices.push_back(
                &mut txn,
                MapPrelim::from([
                    ("id", yrs::Any::from("o1")),
                    ("name", yrs::Any::from("Done")),
                ]),
            );
            fields.insert(
                &mut txn,
                "name",
                MapPrelim::from([
                    ("name", yrs::Any::from("Name")),
                    ("type", yrs::Any::from("text")),
                    ("primary", yrs::Any::from(true)),
                ]),
            );
            let rows = txn.get_or_insert_map("rows");
            rows.insert(
                &mut txn,
                "r2",
                MapPrelim::from([("createdAt", yrs::Any::from(2.0))]),
            );
            rows.insert(
                &mut txn,
                "r1",
                MapPrelim::from([("createdAt", yrs::Any::from(1.0))]),
            );
            let views = txn.get_or_insert_map("views");
            let v = views.insert(&mut txn, "v1", MapPrelim::default());
            v.insert(
                &mut txn,
                "fieldOrder",
                ArrayPrelim::from(["status", "name"]),
            );
            v.insert(&mut txn, "rowOrder", ArrayPrelim::from(["r2"]));
        }
        let state = doc
            .transact()
            .encode_state_as_update_v1(&yrs::StateVector::default());
        let t = database_table(&state, &[]).unwrap();
        let names: Vec<&str> = t.columns.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["Name", "Status"], "the title goes first");
        assert_eq!(t.rows, ["r2", "r1"]);
        let status = &t.columns[1];
        let none = HashMap::new();
        let who = |id: &str| format!("<{id}>");
        assert_eq!(
            cell_text(status, &Value::from("o1"), None, &none, &who),
            "Done"
        );
        assert_eq!(
            cell_text(status, &Value::from("gone"), None, &none, &who),
            ""
        );
        let person = Column {
            kind: "person".into(),
            ..status.clone()
        };
        assert_eq!(
            cell_text(&person, &serde_json::json!(["u1", "u2"]), None, &none, &who),
            "<u1>, <u2>"
        );
        let created = Column {
            kind: "createdTime".into(),
            ..status.clone()
        };
        assert_eq!(
            cell_text(
                &created,
                &Value::Null,
                Some(&(1_767_225_600_000.0, String::new())),
                &none,
                &who
            ),
            "2026-01-01 00:00"
        );
        let list = Column {
            kind: "checklist".into(),
            ..status.clone()
        };
        assert_eq!(
            cell_text(
                &list,
                &serde_json::json!(["x:Buy", "o:Pay"]),
                None,
                &none,
                &who
            ),
            "[x] Buy; [ ] Pay"
        );
    }
}
