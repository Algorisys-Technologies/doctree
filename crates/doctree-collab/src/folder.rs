//! The page tree in a folder doc, read and written as the app does
//! (packages/doctree-model/src/folder.ts):
//!
//!   pages:    Map<pageId, Map<prop, value>>   name, kind, icon, createdAt, createdBy, template?
//!   children: Map<parentId, Array<pageId>>    order lives here
//!   trash:    Map<pageId, {deletedAt, deletedBy}>

use std::collections::HashMap;

use serde_json::Value;
use yrs::{
    Any, Array, ArrayPrelim, ArrayRef, Doc, Map, MapPrelim, MapRef, Out, ReadTxn, TransactionMut,
};

#[derive(Debug, Clone, PartialEq)]
pub struct FolderPage {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub icon: String,
    pub created_at: Option<f64>,
    pub created_by: Option<String>,
    pub template: bool,
}

/// A folder doc, read.
#[derive(Debug, Clone, Default)]
pub struct FolderData {
    pub pages: HashMap<String, FolderPage>,
    pub children: HashMap<String, Vec<String>>,
    pub parent: HashMap<String, String>,
    /// Page id → deleted at (ms).
    pub trash: HashMap<String, Option<f64>>,
}

fn any_json(out: Option<Out>) -> Value {
    match out {
        Some(Out::Any(any)) => serde_json::to_value(&any).unwrap_or(Value::Null),
        _ => Value::Null,
    }
}

pub fn read_folder<T: ReadTxn>(txn: &T) -> FolderData {
    let mut f = FolderData::default();
    if let Some(pages) = txn.get_map("pages") {
        for (id, p) in pages.iter(txn) {
            let Out::YMap(p) = p else { continue };
            let s = |k: &str| any_json(p.get(txn, k)).as_str().map(str::to_owned);
            f.pages.insert(
                id.to_owned(),
                FolderPage {
                    id: id.to_owned(),
                    name: s("name").unwrap_or_default(),
                    kind: s("kind").unwrap_or_else(|| "document".into()),
                    icon: s("icon").unwrap_or_default(),
                    created_at: any_json(p.get(txn, "createdAt")).as_f64(),
                    created_by: s("createdBy"),
                    template: any_json(p.get(txn, "template")) == Value::Bool(true),
                },
            );
        }
    }
    if let Some(children) = txn.get_map("children") {
        for (parent, list) in children.iter(txn) {
            let Out::YArray(list) = list else { continue };
            let ids: Vec<String> = list
                .iter(txn)
                .filter_map(|v| any_json(Some(v)).as_str().map(str::to_owned))
                .collect();
            for id in &ids {
                f.parent
                    .entry(id.clone())
                    .or_insert_with(|| parent.to_owned());
            }
            f.children.insert(parent.to_owned(), ids);
        }
    }
    if let Some(trash) = txn.get_map("trash") {
        for (id, info) in trash.iter(txn) {
            let at = any_json(Some(info))
                .get("deletedAt")
                .and_then(Value::as_f64);
            f.trash.insert(id.to_owned(), at);
        }
    }
    f
}

impl FolderData {
    /// The page and its ancestors, nearest first.
    pub fn path(&self, id: &str) -> Vec<String> {
        let mut out = vec![id.to_owned()];
        let mut at = id;
        while let Some(p) = self.parent.get(at) {
            if out.contains(p) || out.len() > 1000 {
                break; // a cycle from concurrent moves: stop
            }
            out.push(p.clone());
            at = p;
        }
        out
    }

    /// The page, or one above it, is in the trash.
    pub fn is_trashed(&self, id: &str) -> bool {
        self.path(id).iter().any(|p| self.trash.contains_key(p))
    }

    /// The page and everything under it, depth first.
    pub fn subtree(&self, id: &str) -> Vec<String> {
        let mut out = vec![id.to_owned()];
        let mut i = 0;
        while i < out.len() {
            if let Some(kids) = self.children.get(&out[i]) {
                for k in kids {
                    if !out.contains(k) {
                        out.push(k.clone());
                    }
                }
            }
            i += 1;
        }
        out
    }

    /// Whether `ancestor` is above `id`.
    pub fn is_ancestor(&self, ancestor: &str, id: &str) -> bool {
        self.path(id)[1..].iter().any(|p| p == ancestor)
    }
}

fn maps(doc: &Doc) -> (MapRef, MapRef, MapRef) {
    (
        doc.get_or_insert_map("pages"),
        doc.get_or_insert_map("children"),
        doc.get_or_insert_map("trash"),
    )
}

/// The maps a folder doc needs (call before opening a transaction).
pub fn folder_maps(doc: &Doc) -> (MapRef, MapRef, MapRef) {
    maps(doc)
}

fn child_list(txn: &mut TransactionMut, children: &MapRef, parent: &str) -> ArrayRef {
    match children.get(txn, parent) {
        Some(Out::YArray(a)) => a,
        _ => children.insert(txn, parent, ArrayPrelim::default()),
    }
}

fn insert_child(
    txn: &mut TransactionMut,
    children: &MapRef,
    parent: &str,
    id: &str,
    after: Option<&str>,
) {
    let list = child_list(txn, children, parent);
    let items: Vec<Value> = list.iter(txn).map(|v| any_json(Some(v))).collect();
    let at = after
        .and_then(|a| items.iter().position(|v| v.as_str() == Some(a)))
        .map_or(items.len(), |i| i + 1);
    list.insert(txn, at as u32, Any::from(id));
}

/// A new page under `parent`, after `after` or at the end.
pub struct NewPage<'a> {
    pub id: &'a str,
    pub parent: &'a str,
    pub name: &'a str,
    pub kind: &'a str,
    pub icon: &'a str,
    pub after: Option<&'a str>,
}

pub fn add_page(
    txn: &mut TransactionMut,
    folder: &(MapRef, MapRef, MapRef),
    page: &NewPage<'_>,
    by: &str,
    now_ms: f64,
) {
    let (pages, children, _) = folder;
    pages.insert(
        txn,
        page.id,
        MapPrelim::from([
            ("name", Any::from(page.name)),
            ("kind", Any::from(page.kind)),
            ("icon", Any::from(page.icon)),
            ("createdAt", Any::from(now_ms)),
            ("createdBy", Any::from(by)),
        ]),
    );
    insert_child(txn, children, page.parent, page.id, page.after);
}

/// Set a page's name or icon (whichever is given).
pub fn update_page(
    txn: &mut TransactionMut,
    folder: &(MapRef, MapRef, MapRef),
    id: &str,
    name: Option<&str>,
    icon: Option<&str>,
) {
    let Some(Out::YMap(p)) = folder.0.get(txn, id) else {
        return;
    };
    if let Some(name) = name {
        p.insert(txn, "name", Any::from(name));
    }
    if let Some(icon) = icon {
        p.insert(txn, "icon", Any::from(icon));
    }
}

/// Move a page within this folder. The caller checks it is not moved into itself.
pub fn move_page(
    txn: &mut TransactionMut,
    folder: &(MapRef, MapRef, MapRef),
    id: &str,
    to: &str,
    after: Option<&str>,
) {
    let (_, children, _) = folder;
    let data = read_folder(txn);
    if let Some(from) = data.parent.get(id) {
        let list = child_list(txn, children, from);
        let items: Vec<Value> = list.iter(txn).map(|v| any_json(Some(v))).collect();
        for i in (0..items.len()).rev() {
            if items[i].as_str() == Some(id) {
                list.remove(txn, i as u32);
            }
        }
    }
    insert_child(txn, children, to, id, after);
}

pub fn move_to_trash(
    txn: &mut TransactionMut,
    folder: &(MapRef, MapRef, MapRef),
    id: &str,
    by: &str,
    now_ms: f64,
) {
    let mut info = HashMap::new();
    info.insert("deletedAt".to_owned(), Any::from(now_ms));
    info.insert("deletedBy".to_owned(), Any::from(by));
    folder.2.insert(txn, id, Any::from(info));
}

pub fn restore(txn: &mut TransactionMut, folder: &(MapRef, MapRef, MapRef), id: &str) {
    folder.2.remove(txn, id);
}

#[cfg(test)]
mod tests {
    use super::*;
    use yrs::Transact;

    #[test]
    fn pages_are_added_moved_renamed_and_trashed() {
        let doc = Doc::new();
        let f = folder_maps(&doc);
        {
            let mut txn = doc.transact_mut();
            for (id, parent, after) in [
                ("a", "root", None),
                ("b", "root", None),
                ("c", "root", Some("a")),
            ] {
                let page = NewPage {
                    id,
                    parent,
                    name: id,
                    kind: "document",
                    icon: "",
                    after,
                };
                add_page(&mut txn, &f, &page, "u", 1.0);
            }
        }
        let data = read_folder(&doc.transact());
        assert_eq!(data.children["root"], ["a", "c", "b"]);
        {
            let mut txn = doc.transact_mut();
            move_page(&mut txn, &f, "b", "a", None);
            update_page(&mut txn, &f, "b", Some("Bee"), Some("🐝"));
            move_to_trash(&mut txn, &f, "a", "u", 2.0);
        }
        let data = read_folder(&doc.transact());
        assert_eq!(data.children["root"], ["a", "c"]);
        assert_eq!(data.children["a"], ["b"]);
        assert_eq!(data.pages["b"].name, "Bee");
        assert_eq!(data.pages["b"].icon, "🐝");
        assert!(data.is_trashed("b"));
        assert!(!data.is_trashed("c"));
        assert!(data.is_ancestor("root", "b"));
        assert_eq!(data.subtree("a"), ["a", "b"]);
        restore(&mut doc.transact_mut(), &f, "a");
        assert!(!read_folder(&doc.transact()).is_trashed("b"));
    }
}
