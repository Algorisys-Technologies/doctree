//! What a guest may see of a workspace: the pages shared with them (and
//! everything under those), computed from the folder doc. Guests never get
//! the folder doc itself, since it names every page.

use std::collections::{HashMap, HashSet};

use serde::Serialize;
use yrs::{Array, Doc, Map, Out, ReadTxn, Transact};

use crate::{CollabError, load};

/// A page a guest can see, with the pages under it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SharedPage {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub icon: String,
    pub can_write: bool,
    pub children: Vec<SharedPage>,
}

#[derive(Debug, Default, PartialEq)]
pub struct SharedView {
    /// Every page the guest may open, and whether they may edit it.
    pub access: HashMap<String, bool>,
    /// The shared pages that are not under another shared page.
    pub roots: Vec<SharedPage>,
}

struct Tree {
    parent: HashMap<String, String>,
    children: HashMap<String, Vec<String>>,
    meta: HashMap<String, (String, String, String)>,
    trash: HashSet<String>,
}

fn string(out: Option<Out>) -> String {
    match out {
        Some(Out::Any(yrs::Any::String(s))) => s.to_string(),
        _ => String::new(),
    }
}

fn read_tree(doc: &Doc) -> Tree {
    let txn = doc.transact();
    let mut tree = Tree {
        parent: HashMap::new(),
        children: HashMap::new(),
        meta: HashMap::new(),
        trash: HashSet::new(),
    };
    if let Some(children) = txn.get_map("children") {
        for (parent, list) in children.iter(&txn) {
            if let Out::YArray(list) = list {
                let ids: Vec<String> = list
                    .iter(&txn)
                    .filter_map(|v| v.cast::<String>().ok())
                    .collect();
                for id in &ids {
                    tree.parent.insert(id.clone(), parent.to_string());
                }
                tree.children.insert(parent.to_string(), ids);
            }
        }
    }
    if let Some(pages) = txn.get_map("pages") {
        for (id, props) in pages.iter(&txn) {
            if let Out::YMap(props) = props {
                let get = |k: &str| string(props.get(&txn, k));
                tree.meta
                    .insert(id.to_string(), (get("name"), get("kind"), get("icon")));
            }
        }
    }
    if let Some(trash) = txn.get_map("trash") {
        tree.trash.extend(trash.keys(&txn).map(str::to_owned));
    }
    tree
}

impl Tree {
    /// The page and its ancestors, nearest first (cycles cut off).
    fn path(&self, id: &str) -> Vec<String> {
        let mut out = vec![id.to_owned()];
        while let Some(p) = self.parent.get(out.last().unwrap()) {
            if out.contains(p) {
                break;
            }
            out.push(p.clone());
        }
        out
    }

    fn build(
        &self,
        id: &str,
        can_write: bool,
        grants: &HashMap<String, bool>,
        view: &mut SharedView,
    ) -> Option<SharedPage> {
        if self.trash.contains(id) || view.access.contains_key(id) {
            return None;
        }
        let (name, kind, icon) = self.meta.get(id)?.clone();
        // A grant lower down can only add the right to edit.
        let can_write = can_write || grants.get(id).copied().unwrap_or(false);
        view.access.insert(id.to_owned(), can_write);
        let children = self
            .children
            .get(id)
            .map(|ids| {
                ids.iter()
                    .filter_map(|c| self.build(c, can_write, grants, view))
                    .collect()
            })
            .unwrap_or_default();
        Some(SharedPage {
            id: id.to_owned(),
            name,
            kind,
            icon,
            can_write,
            children,
        })
    }
}

/// What the folder says about one page.
#[derive(Debug, Clone, PartialEq)]
pub struct PageMeta {
    pub name: String,
    pub kind: String,
    pub icon: String,
    /// The page, or a page above it, is in the trash.
    pub trashed: bool,
}

/// A page's name, kind and icon from a folder doc; `None` if it is not there.
pub fn page_meta(
    state: &[u8],
    updates: &[Vec<u8>],
    id: &str,
) -> Result<Option<PageMeta>, CollabError> {
    let tree = read_tree(&load(state, updates)?);
    let Some((name, kind, icon)) = tree.meta.get(id).cloned() else {
        return Ok(None);
    };
    let trashed = tree.path(id).iter().any(|p| tree.trash.contains(p));
    Ok(Some(PageMeta {
        name,
        kind,
        icon,
        trashed,
    }))
}

/// Every page of a folder doc that is not in the trash: (id, name, kind).
pub fn live_pages(
    state: &[u8],
    updates: &[Vec<u8>],
) -> Result<Vec<(String, String, String)>, CollabError> {
    let tree = read_tree(&load(state, updates)?);
    let mut pages: Vec<(String, String, String)> = tree
        .meta
        .iter()
        .filter(|(id, _)| !tree.path(id).iter().any(|p| tree.trash.contains(p)))
        .map(|(id, (name, kind, _))| (id.clone(), name.clone(), kind.clone()))
        .collect();
    pages.sort();
    Ok(pages)
}

/// The ids of a database's rows (the keys of its `rows` map). Given one update alone (an empty `state`),
/// the rows that update adds: a new row is a new key in the root `rows` map,
/// which needs nothing earlier to read.
pub fn database_rows(state: &[u8], updates: &[Vec<u8>]) -> Result<Vec<String>, CollabError> {
    let doc = load(state, updates)?;
    let txn = doc.transact();
    Ok(txn
        .get_map("rows")
        .map(|rows| rows.keys(&txn).map(str::to_owned).collect())
        .unwrap_or_default())
}

/// The guest's view, given the folder doc and their grants (page id → can write).
pub fn shared_view(
    state: &[u8],
    updates: &[Vec<u8>],
    grants: &HashMap<String, bool>,
) -> Result<SharedView, CollabError> {
    let tree = read_tree(&load(state, updates)?);
    let mut view = SharedView::default();
    // Top-most grants first, so a grant inside another shows inside it.
    let mut roots: Vec<(usize, &String)> = grants
        .keys()
        .filter(|id| {
            let path = tree.path(id);
            !path.iter().any(|p| tree.trash.contains(p))
                && !path[1..].iter().any(|p| grants.contains_key(p))
        })
        .map(|id| (tree.path(id).len(), id))
        .collect();
    roots.sort();
    for (_, id) in roots {
        if let Some(page) = tree.build(id, false, grants, &mut view) {
            view.roots.push(page);
        }
    }
    Ok(view)
}

#[cfg(test)]
mod tests {
    use super::*;
    use yrs::{ArrayPrelim, MapPrelim, Transact, WriteTxn};

    /// root ─ space ─ a ─ a1
    ///              └ b (trashed) ─ b1
    ///        secret
    fn folder() -> Vec<u8> {
        let doc = Doc::new();
        {
            let mut txn = doc.transact_mut();
            let pages = txn.get_or_insert_map("pages");
            for id in ["space", "a", "a1", "b", "b1", "secret"] {
                pages.insert(
                    &mut txn,
                    id,
                    MapPrelim::from([
                        ("name", yrs::Any::from(id.to_uppercase())),
                        ("kind", yrs::Any::from("document")),
                    ]),
                );
            }
            let children = txn.get_or_insert_map("children");
            children.insert(&mut txn, "root", ArrayPrelim::from(["space", "secret"]));
            children.insert(&mut txn, "space", ArrayPrelim::from(["a", "b"]));
            children.insert(&mut txn, "a", ArrayPrelim::from(["a1"]));
            children.insert(&mut txn, "b", ArrayPrelim::from(["b1"]));
            let trash = txn.get_or_insert_map("trash");
            trash.insert(
                &mut txn,
                "b",
                MapPrelim::from([("deletedAt", yrs::Any::from(1.0))]),
            );
        }
        doc.transact()
            .encode_state_as_update_v1(&yrs::StateVector::default())
    }

    fn grants(list: &[(&str, bool)]) -> HashMap<String, bool> {
        list.iter().map(|(id, w)| (id.to_string(), *w)).collect()
    }

    #[test]
    fn a_grant_covers_the_subtree_and_nothing_else() {
        let view = shared_view(&folder(), &[], &grants(&[("a", false)])).unwrap();
        assert_eq!(view.access, grants(&[("a", false), ("a1", false)]));
        assert_eq!(view.roots.len(), 1);
        assert_eq!(view.roots[0].name, "A");
        assert_eq!(view.roots[0].children[0].id, "a1");
    }

    #[test]
    fn nested_grants_show_once_and_can_only_add_write() {
        let view = shared_view(&folder(), &[], &grants(&[("space", false), ("a1", true)])).unwrap();
        assert_eq!(
            view.roots.len(),
            1,
            "a1 shows inside space, not as its own root"
        );
        assert_eq!(view.access.get("a"), Some(&false));
        assert_eq!(view.access.get("a1"), Some(&true));
        assert!(!view.access.contains_key("secret"));
        // The trashed page and what is under it stay hidden.
        assert!(!view.access.contains_key("b") && !view.access.contains_key("b1"));
    }

    #[test]
    fn grants_in_the_trash_or_on_missing_pages_give_nothing() {
        let view = shared_view(&folder(), &[], &grants(&[("b1", true), ("gone", true)])).unwrap();
        assert_eq!(view, SharedView::default());
    }

    #[test]
    fn live_pages_leave_out_the_trash() {
        let ids: Vec<String> = live_pages(&folder(), &[])
            .unwrap()
            .into_iter()
            .map(|p| p.0)
            .collect();
        assert_eq!(ids, ["a", "a1", "secret", "space"]);
    }

    #[test]
    fn one_update_tells_the_rows_it_adds() {
        let doc = Doc::new();
        let add = |id: &str| {
            let before = doc.transact().state_vector();
            {
                let mut txn = doc.transact_mut();
                let rows = txn.get_or_insert_map("rows");
                rows.insert(
                    &mut txn,
                    id,
                    MapPrelim::from([("createdBy", yrs::Any::from("me"))]),
                );
                txn.get_or_insert_map("fields")
                    .insert(&mut txn, format!("f-{id}"), "x");
            }
            doc.transact().encode_state_as_update_v1(&before)
        };
        let first = add("r1");
        let second = add("r2");
        assert_eq!(
            database_rows(&[], std::slice::from_ref(&first)).unwrap(),
            vec!["r1"]
        );
        assert_eq!(
            database_rows(&[], std::slice::from_ref(&second)).unwrap(),
            vec!["r2"]
        );
        let mut both = database_rows(&[], &[first, second]).unwrap();
        both.sort();
        assert_eq!(both, vec!["r1", "r2"]);
    }
}
