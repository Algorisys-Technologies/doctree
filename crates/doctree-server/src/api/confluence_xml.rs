//! Import a Confluence XML export (Space settings → Export space → XML, or a
//! site export): `entities.xml` describes everything as Hibernate objects;
//! pages' bodies are in the storage format; attachments are files at
//! `attachments/<page id>/<attachment id>/<version>`.
//!
//! Besides what the HTML export gives (the tree, text, pictures, attachments
//! and links), it has comments, which become comment threads (inline ones on
//! the text they were on), and restrictions, which become restricted pages
//! with the people (matched by email) and groups (by name) of this workspace.

use std::collections::{HashMap, HashSet};
use std::io::BufReader;

use axum::Json;
use axum::extract::{Path, State};
use doctree_collab::markdown::{self, Block, Inline};
use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};
use quick_xml::name::QName;
use uuid::Uuid;
use yrs::updates::encoder::Encode;
use yrs::{Assoc, Doc, IndexedSequence, OffsetKind, Options, Transact, XmlFragment, XmlOut};

use super::caller::Caller;
use super::confluence::{
    Anchor, ConfluenceImported, Ctx, Made, Storage, audit_import, new_block, point_blocks,
    storage_blocks, store_files, take_markers, text_block, too_many_files, with_attr,
};
use super::notion::{Export, MAX_PAGES, add_imported, bad_export, finish};
use super::pages::Folders;
use super::permissions::{GrantInput, PermissionsChange};
use super::store::{NewDoc, Place, Store, now_ms};
use crate::AppState;
use crate::access::AccessLevel;
use crate::error::{ApiError, ApiResult};

/// The objects read from entities.xml; the rest are passed over.
const WANTED: &[&str] = &[
    "Page",
    "BodyContent",
    "Comment",
    "Attachment",
    "ConfluenceUserImpl",
    "InternalUser",
    "ContentPermissionSet",
    "ContentPermission",
    "ContentProperty",
    "Space",
];
/// The most text kept from entities.xml (bodies of every version included).
const MAX_KEPT: usize = 1024 * 1024 * 1024;
/// The longest comment kept (the comments' own limit).
const MAX_COMMENT: usize = 10_000;
const MAX_QUOTE: usize = 1_000;
/// The heading footer comments are on.
const COMMENTS_HEADING: &str = "Comments";

/// The export's entities.xml, if it is an XML export: the one nearest the top.
pub(super) fn entities_path(export: &Export) -> Option<String> {
    export
        .files
        .keys()
        .filter(|p| p.rsplit('/').next() == Some("entities.xml"))
        .min_by_key(|p| p.matches('/').count())
        .cloned()
}

// ---- entities.xml --------------------------------------------------------------

/// A Hibernate object: its class, id, properties and collections.
#[derive(Debug, Default)]
pub struct Obj {
    pub class: String,
    pub id: String,
    pub props: HashMap<String, Prop>,
    /// Collections: the ids of their elements.
    pub colls: HashMap<String, Vec<String>>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Prop {
    Text(String),
    /// Another object, by id.
    Ref(String),
}

impl Obj {
    fn text(&self, k: &str) -> &str {
        match self.props.get(k) {
            Some(Prop::Text(t)) => t,
            _ => "",
        }
    }

    fn reference(&self, k: &str) -> Option<&str> {
        match self.props.get(k) {
            Some(Prop::Ref(r)) if !r.is_empty() => Some(r),
            _ => None,
        }
    }

    fn coll(&self, k: &str) -> &[String] {
        self.colls.get(k).map_or(&[], Vec::as_slice)
    }

    /// The latest version of something neither deleted nor a draft.
    fn current(&self) -> bool {
        let status = self.text("contentStatus").trim();
        (status.is_empty() || status == "current")
            && self.reference("originalVersion").is_none()
            && self.text("originalVersion").trim().is_empty()
            && self.text("originalVersionId").trim().is_empty()
            && self.reference("originalVersionId").is_none()
    }
}

fn attr(e: &BytesStart, name: &[u8]) -> Option<String> {
    e.try_get_attribute(name)
        .ok()
        .flatten()
        .and_then(|a| a.unescape_value().ok().map(|v| v.into_owned()))
}

/// Read the objects of the classes we use from entities.xml.
pub fn parse_entities(r: impl std::io::BufRead) -> ApiResult<Vec<Obj>> {
    let bad = |e: &dyn std::fmt::Display| bad_export(format!("entities.xml cannot be read: {e}"));
    let mut reader = Reader::from_reader(r);
    let mut buf = Vec::new();
    let mut skip = Vec::new();
    let mut out = Vec::new();
    let mut obj: Option<Obj> = None;
    // The property being read: its name, and whether it refers to an object.
    let mut prop: Option<(String, bool)> = None;
    let mut coll: Option<String> = None;
    let mut in_id = false;
    let mut text = String::new();
    let mut kept = 0usize;
    loop {
        buf.clear();
        let capturing = obj.is_some() && (in_id || matches!(prop, Some((_, false))));
        match reader.read_event_into(&mut buf).map_err(|e| bad(&e))? {
            Event::Start(e) => match (e.name().as_ref(), obj.is_some()) {
                (b"object", false) => {
                    let class = attr(&e, b"class").unwrap_or_default();
                    if WANTED.contains(&class.as_str()) {
                        obj = Some(Obj {
                            class,
                            ..Default::default()
                        });
                        (prop, coll, in_id) = (None, None, false);
                    } else {
                        let end = e.name().as_ref().to_vec();
                        skip.clear();
                        reader
                            .read_to_end_into(QName(&end), &mut skip)
                            .map_err(|e| bad(&e))?;
                    }
                }
                (b"id", true) => {
                    in_id = true;
                    text.clear();
                }
                (b"property", true) if prop.is_none() => {
                    let name = attr(&e, b"name").unwrap_or_default();
                    prop = Some((name, attr(&e, b"class").is_some()));
                    text.clear();
                }
                (b"collection", true) => coll = attr(&e, b"name"),
                _ => {}
            },
            Event::Empty(e) => {
                if let Some(o) = obj.as_mut()
                    && e.name().as_ref() == b"property"
                    && prop.is_none()
                    && let Some(name) = attr(&e, b"name")
                {
                    o.props.insert(name, Prop::Text(String::new()));
                }
            }
            Event::Text(t) if capturing => text.push_str(&t.decode().map_err(|e| bad(&e))?),
            Event::CData(t) if capturing => text.push_str(&t.decode().map_err(|e| bad(&e))?),
            Event::GeneralRef(r) if capturing => {
                if let Ok(Some(c)) = r.resolve_char_ref() {
                    text.push(c);
                } else if let Some(v) =
                    quick_xml::escape::resolve_predefined_entity(&r.decode().map_err(|e| bad(&e))?)
                {
                    text.push_str(v);
                }
            }
            Event::End(e) => {
                let Some(o) = obj.as_mut() else {
                    continue;
                };
                match e.name().as_ref() {
                    b"id" => {
                        in_id = false;
                        let v = text.trim().to_owned();
                        text.clear();
                        match (&prop, &coll) {
                            (Some((n, true)), _) => {
                                o.props.insert(n.clone(), Prop::Ref(v));
                            }
                            (Some(_), _) => {}
                            (None, Some(c)) => o.colls.entry(c.clone()).or_default().push(v),
                            (None, None) => o.id = v,
                        }
                    }
                    b"property" => {
                        if let Some((n, is_ref)) = prop.take() {
                            if is_ref {
                                o.props.entry(n).or_insert(Prop::Ref(String::new()));
                            } else {
                                kept += text.len();
                                o.props.insert(n, Prop::Text(std::mem::take(&mut text)));
                            }
                        }
                        text.clear();
                    }
                    b"collection" => coll = None,
                    b"object" => out.extend(obj.take()),
                    _ => {}
                }
                if kept > MAX_KEPT {
                    return Err(bad_export("The export has too much text."));
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(out)
}

// ---- what the objects say ---------------------------------------------------------

/// Someone on a restriction: a person (by user key) or a group (by name).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Subject {
    User(String),
    Group(String),
}

#[derive(Debug, Default)]
pub struct Person {
    pub name: String,
    pub email: Option<String>,
}

#[derive(Debug)]
pub struct XPage {
    pub conf: String,
    pub id: Uuid,
    pub title: String,
    pub parent: Option<Uuid>,
    pub body: String,
    /// Its attachments: (file in the export, name).
    pub attachments: Vec<(String, String)>,
    /// Who may view it and edit it, if it says (its own restrictions).
    pub view: Option<Vec<Subject>>,
    pub edit: Option<Vec<Subject>>,
}

#[derive(Debug)]
pub struct XComment {
    pub page: String,
    /// The person's user key, if known.
    pub author: Option<String>,
    pub body: String,
    /// Inline comments: the marker in the page's text, and the text.
    pub marker: Option<String>,
    pub selection: String,
    pub resolved: bool,
}

/// What an XML export holds, ready to import.
#[derive(Debug, Default)]
pub struct Plan {
    /// Pages, parents before their children.
    pub pages: Vec<XPage>,
    /// Comment threads, each in order, by page.
    pub threads: Vec<Vec<XComment>>,
    pub people: HashMap<String, Person>,
    pub storage: Storage,
    /// Attachments' names by their file.
    pub names: HashMap<String, String>,
}

/// Read the plan from entities.xml's objects. `files`: every file of the
/// export; `base`: the folder entities.xml is in.
pub fn plan(objs: &[Obj], files: &HashSet<String>, base: &str) -> Plan {
    let by = |class: &str| -> HashMap<&str, &Obj> {
        objs.iter()
            .filter(|o| o.class == class)
            .map(|o| (o.id.as_str(), o))
            .collect()
    };
    let bodies = by("BodyContent");
    let props = by("ContentProperty");
    let mut body_of_content: HashMap<&str, &Obj> = HashMap::new();
    for b in bodies.values() {
        if let Some(c) = b.reference("content") {
            body_of_content.entry(c).or_insert(b);
        }
    }
    let body_of = |o: &Obj| -> String {
        let listed: Vec<&Obj> = o
            .coll("bodyContents")
            .iter()
            .filter_map(|id| bodies.get(id.as_str()).copied())
            .collect();
        listed
            .iter()
            .find(|b| matches!(b.text("bodyType").trim(), "2" | ""))
            .or(listed.first())
            .copied()
            .or_else(|| body_of_content.get(o.id.as_str()).copied())
            .map(|b| b.text("body").to_owned())
            .unwrap_or_default()
    };
    let props_of = |o: &Obj| -> HashMap<String, String> {
        o.coll("contentProperties")
            .iter()
            .filter_map(|id| props.get(id.as_str()))
            .map(|p| (p.text("name").to_owned(), p.text("stringValue").to_owned()))
            .collect()
    };

    // People: user keys → name and email.
    let mut plan = Plan::default();
    let internal: HashMap<String, (&str, &str)> = objs
        .iter()
        .filter(|o| o.class == "InternalUser")
        .map(|o| {
            let lower = match o.text("lowerName") {
                "" => o.text("name").to_lowercase(),
                l => l.to_owned(),
            };
            (lower, (o.text("emailAddress"), o.text("displayName")))
        })
        .collect();
    let mut key_of_name: HashMap<String, String> = HashMap::new();
    for u in objs.iter().filter(|o| o.class == "ConfluenceUserImpl") {
        let name = u.text("name").trim().to_owned();
        let lower = name.to_lowercase();
        let found = internal.get(&lower);
        let email = [u.text("email"), found.map_or("", |f| f.0)]
            .into_iter()
            .map(str::trim)
            .find(|e| e.contains('@'))
            .map(str::to_owned)
            .or_else(|| name.contains('@').then(|| name.clone()));
        let display = found
            .map(|f| f.1.trim())
            .filter(|d| !d.is_empty())
            .unwrap_or(&name)
            .to_owned();
        for k in [u.id.as_str(), u.text("atlassianAccountId"), name.as_str()] {
            if !k.is_empty() {
                plan.storage.users.insert(k.to_owned(), display.clone());
            }
        }
        key_of_name.insert(lower, u.id.clone());
        plan.people.insert(
            u.id.clone(),
            Person {
                name: display,
                email,
            },
        );
    }

    // Pages, and their tree.
    let pages: HashMap<&str, &Obj> = objs
        .iter()
        .filter(|o| o.class == "Page" && o.current())
        .map(|o| (o.id.as_str(), o))
        .collect();
    let spaces: HashMap<&str, &Obj> = by("Space");
    let ids: HashMap<&str, Uuid> = pages.keys().map(|k| (*k, Uuid::new_v4())).collect();
    fn parent_of<'a>(p: &'a Obj, pages: &HashMap<&str, &Obj>) -> Option<&'a str> {
        p.reference("parent").filter(|q| pages.contains_key(q))
    }
    let mut children: HashMap<Option<&str>, Vec<&Obj>> = HashMap::new();
    for p in pages.values() {
        children.entry(parent_of(p, &pages)).or_default().push(p);
    }
    let homes: HashSet<&str> = spaces
        .values()
        .filter_map(|s| s.reference("homePage"))
        .collect();
    let order = |list: &mut Vec<&Obj>| {
        list.sort_by(|a, b| {
            let key = |o: &Obj| {
                (
                    !homes.contains(o.id.as_str()),
                    o.text("position").trim().parse::<f64>().unwrap_or(f64::MAX),
                    o.text("title").to_lowercase(),
                    o.id.parse::<u64>().unwrap_or(u64::MAX),
                )
            };
            key(a)
                .partial_cmp(&key(b))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
    };
    for list in children.values_mut() {
        order(list);
    }
    // More than one space: a page for each, with its pages under it.
    let mut roots: Vec<(Option<Uuid>, &Obj)> = Vec::new();
    let tops = children.get(&None).cloned().unwrap_or_default();
    let space_of = |p: &Obj| p.reference("space").unwrap_or("").to_owned();
    let mut space_ids: Vec<String> = tops.iter().map(|p| space_of(p)).collect();
    space_ids.dedup();
    let distinct: HashSet<&String> = space_ids.iter().collect();
    if distinct.len() > 1 {
        let mut seen = HashSet::new();
        for s in space_ids.iter().filter(|s| seen.insert((*s).clone())) {
            let id = Uuid::new_v4();
            let title = spaces
                .get(s.as_str())
                .map(|o| o.text("name").trim().to_owned())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| "Space".into());
            plan.pages.push(XPage {
                conf: format!("space:{s}"),
                id,
                title,
                parent: None,
                body: String::new(),
                attachments: Vec::new(),
                view: None,
                edit: None,
            });
            roots.extend(
                tops.iter()
                    .filter(|p| space_of(p) == *s)
                    .map(|p| (Some(id), *p)),
            );
        }
    } else {
        roots.extend(tops.iter().map(|p| (None, *p)));
    }
    let mut stack: Vec<(Option<Uuid>, &Obj)> = roots.into_iter().rev().collect();
    let mut visited = HashSet::new();
    while let Some((parent, p)) = stack.pop() {
        if !visited.insert(p.id.as_str()) {
            continue;
        }
        let id = ids[p.id.as_str()];
        let title = match p.text("title").trim() {
            "" => "Untitled".to_owned(),
            t => t.to_owned(),
        };
        plan.storage
            .titles
            .entry(title.clone())
            .or_insert((id, p.id.clone()));
        plan.pages.push(XPage {
            conf: p.id.clone(),
            id,
            title,
            parent,
            body: body_of(p),
            attachments: Vec::new(),
            view: None,
            edit: None,
        });
        if let Some(kids) = children.get(&Some(p.id.as_str())) {
            stack.extend(kids.iter().rev().map(|k| (Some(id), *k)));
        }
    }

    // Attachments: the latest version's file.
    let mut latest: HashMap<(String, String), (u64, String)> = HashMap::new();
    let prefix = format!("{base}attachments/");
    for f in files {
        let Some(rest) = f.strip_prefix(&prefix) else {
            continue;
        };
        let parts: Vec<&str> = rest.split('/').collect();
        if let [page, att, version] = parts[..] {
            let v = version.parse::<u64>().unwrap_or(0);
            let e = latest
                .entry((page.to_owned(), att.to_owned()))
                .or_insert((v, f.clone()));
            if v >= e.0 {
                *e = (v, f.clone());
            }
        }
    }
    let at: HashMap<String, usize> = plan
        .pages
        .iter()
        .enumerate()
        .map(|(n, p)| (p.conf.clone(), n))
        .collect();
    let mut atts: Vec<&Obj> = objs
        .iter()
        .filter(|o| o.class == "Attachment" && o.current())
        .collect();
    atts.sort_by_key(|o| o.id.parse::<u64>().unwrap_or(u64::MAX));
    for a in atts {
        let Some(page) = a
            .reference("containerContent")
            .or_else(|| a.reference("content"))
            .or_else(|| a.reference("page"))
        else {
            continue;
        };
        let name = a.text("title").trim().to_owned();
        let exact = format!("{prefix}{page}/{}/{}", a.id, a.text("version").trim());
        let path = if files.contains(&exact) {
            Some(exact)
        } else {
            latest
                .get(&(page.to_owned(), a.id.clone()))
                .map(|(_, p)| p.clone())
        };
        let Some(path) = path else {
            continue;
        };
        plan.storage
            .attachments
            .insert((page.to_owned(), name.clone()), path.clone());
        plan.names.insert(path.clone(), name.clone());
        if let Some(n) = at.get(page) {
            plan.pages[*n].attachments.push((path, name));
        }
    }

    // Restrictions.
    let sets = by("ContentPermissionSet");
    let mut set_of: HashMap<&str, &str> = HashMap::new();
    for s in sets.values() {
        for p in s.coll("contentPermissions") {
            set_of.insert(p.as_str(), s.id.as_str());
        }
    }
    let mut lists: HashMap<(&str, String), Vec<Subject>> = HashMap::new();
    for s in sets.values() {
        if let Some(page) = s.reference("owningContent") {
            lists
                .entry((page, s.text("type").trim().to_owned()))
                .or_default();
        }
    }
    for p in objs.iter().filter(|o| o.class == "ContentPermission") {
        let Some(set) = p
            .reference("owningSet")
            .or_else(|| set_of.get(p.id.as_str()).copied())
            .and_then(|s| sets.get(s))
        else {
            continue;
        };
        let Some(page) = set.reference("owningContent") else {
            continue;
        };
        let subject = if let Some(key) = p.reference("userSubject") {
            Subject::User(key.to_owned())
        } else if !p.text("groupName").trim().is_empty() {
            Subject::Group(p.text("groupName").trim().to_owned())
        } else if let Some(key) = key_of_name.get(&p.text("userName").trim().to_lowercase()) {
            Subject::User(key.clone())
        } else {
            continue;
        };
        let list = lists
            .entry((page, set.text("type").trim().to_owned()))
            .or_default();
        if !list.contains(&subject) {
            list.push(subject);
        }
    }
    for ((page, kind), list) in lists {
        let Some(n) = at.get(page) else {
            continue;
        };
        if list.is_empty() {
            continue;
        }
        match kind.as_str() {
            "View" => plan.pages[*n].view = Some(list),
            "Edit" => plan.pages[*n].edit = Some(list),
            _ => {}
        }
    }

    // Comments, as threads in order.
    let comments: HashMap<&str, &Obj> = objs
        .iter()
        .filter(|o| o.class == "Comment" && o.current())
        .map(|o| (o.id.as_str(), o))
        .collect();
    fn page_of<'a>(c: &'a Obj, at: &HashMap<String, usize>) -> Option<&'a str> {
        c.reference("containerContent")
            .or_else(|| c.reference("owner"))
            .or_else(|| c.reference("content"))
            .filter(|p| at.contains_key(*p))
    }
    fn root_of<'a>(c: &'a Obj, comments: &HashMap<&str, &'a Obj>) -> &'a str {
        let mut at = c;
        let mut seen = HashSet::new();
        while let Some(p) = at.reference("parent").and_then(|p| comments.get(p)) {
            if !seen.insert(p.id.as_str()) {
                break;
            }
            at = p;
        }
        at.id.as_str()
    }
    let when = |c: &Obj| {
        (
            c.text("creationDate").to_owned(),
            c.id.parse::<u64>().unwrap_or(u64::MAX),
        )
    };
    let mut by_root: HashMap<&str, Vec<&Obj>> = HashMap::new();
    for c in comments.values() {
        if page_of(c, &at).is_some() {
            by_root.entry(root_of(c, &comments)).or_default().push(c);
        }
    }
    let mut threads: Vec<Vec<&Obj>> = Vec::new();
    for (root, mut t) in by_root {
        // The first comment first (the thread's marker and status are its).
        t.sort_by_key(|c| (c.id != root, when(c)));
        threads.push(t);
    }
    threads.sort_by_key(|t| when(t[0]));
    for t in threads {
        let root = props_of(t[0]);
        let page = page_of(t[0], &at).unwrap_or_default().to_owned();
        plan.threads.push(
            t.iter()
                .map(|c| XComment {
                    page: page.clone(),
                    author: c.reference("creator").map(str::to_owned).or_else(|| {
                        let name = c.text("creatorName").trim();
                        key_of_name.get(&name.to_lowercase()).cloned().or_else(|| {
                            // Older exports: a user name, with no user object.
                            (!name.is_empty()).then(|| {
                                let key = format!("name:{name}");
                                plan.people.entry(key.clone()).or_insert_with(|| Person {
                                    name: name.to_owned(),
                                    email: name.contains('@').then(|| name.to_owned()),
                                });
                                key
                            })
                        })
                    }),
                    body: body_of(c),
                    marker: root
                        .get("inline-marker-ref")
                        .filter(|r| !r.is_empty())
                        .cloned(),
                    selection: root
                        .get("inline-original-selection")
                        .cloned()
                        .unwrap_or_default(),
                    // "dangling": taken off the page; shown as resolved there.
                    resolved: root
                        .get("status")
                        .is_some_and(|s| s == "resolved" || s == "dangling"),
                })
                .collect(),
        );
    }
    plan
}

// ---- making it ------------------------------------------------------------------

/// A page's doc with comment anchors in it: the doc, and each anchor's
/// encoded (start, end), as the app's comments make them (Yjs relative
/// positions, UTF-16 offsets).
/// An anchor's start and end, encoded.
type Encoded = (Vec<u8>, Vec<u8>);

/// A thread read from the export: its page (by index), anchor, quote,
/// whether resolved, and comments (author's user key, text).
type Thread = (
    usize,
    Option<Anchor>,
    String,
    bool,
    Vec<(Option<String>, String)>,
);

fn anchored_doc(oid: Uuid, blocks: &[Block], anchors: &[Anchor]) -> (NewDoc, Vec<Option<Encoded>>) {
    let doc = Doc::with_options(Options {
        offset_kind: OffsetKind::Utf16,
        ..Options::default()
    });
    let content = doc.get_or_insert_xml_fragment("content");
    let mut out = Vec::with_capacity(anchors.len());
    {
        let mut txn = doc.transact_mut();
        markdown::write_blocks(&mut txn, &content, 0, blocks);
        for a in anchors {
            let el = match content.get(&txn, a.block as u32) {
                Some(XmlOut::Element(el)) => el,
                _ => {
                    out.push(None);
                    continue;
                }
            };
            let at = |(child, offset): (u32, u32)| match el.get(&txn, child) {
                Some(XmlOut::Text(t)) => t
                    .sticky_index(&txn, offset, Assoc::After)
                    .map(|s| s.encode_v1()),
                _ => None,
            };
            out.push(at(a.start).zip(at(a.end)));
        }
    }
    (finish(oid, "document", &doc), out)
}

/// A comment's text: its blocks' text, a line each.
fn plain_text(blocks: &[Block]) -> String {
    let line = |inline: &[Inline]| -> String {
        inline
            .iter()
            .map(|i| match i {
                Inline::Text { text, .. } => text.clone(),
                Inline::Mention { label, .. } => label.clone(),
                Inline::Math { tex } => tex.clone(),
            })
            .collect()
    };
    blocks
        .iter()
        .map(|b| {
            if let Some(code) = &b.code {
                code.clone()
            } else if let Some(rows) = &b.rows {
                rows.iter()
                    .map(|r| r.iter().map(|c| line(c)).collect::<Vec<_>>().join(" | "))
                    .collect::<Vec<_>>()
                    .join("\n")
            } else {
                line(&b.inline)
            }
        })
        .filter(|l| !l.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// A thread ready to make: its page, anchor, quote and comments
/// (author's user key, text).
struct NewThread {
    page: Uuid,
    anchor: (Vec<u8>, Vec<u8>),
    quote: String,
    resolved: bool,
    comments: Vec<(Option<String>, String)>,
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn import(
    state: &AppState,
    caller: &Caller,
    workspace: Uuid,
    store: &Store<'_>,
    folders: &Folders,
    parent: String,
    place: Place,
    export: Export,
    entities: String,
) -> ApiResult<ConfluenceImported> {
    // Read entities.xml and the pages (off the async threads).
    let (export, plan, made, threads, used) = tokio::task::spawn_blocking(move || {
        let mut export = export;
        let base = entities[..entities.len() - "entities.xml".len()].to_owned();
        let objs = parse_entities(BufReader::new(export.reader(&entities)?))?;
        let files: HashSet<String> = export.files.keys().cloned().collect();
        let plan = plan(&objs, &files, &base);
        drop(objs);
        if plan.pages.is_empty() {
            return Err(bad_export("The export has no pages."));
        }
        if plan.pages.len() > MAX_PAGES {
            return Err(bad_export(format!(
                "The export has more than {MAX_PAGES} pages."
            )));
        }
        let by_id: HashMap<String, Uuid> =
            plan.pages.iter().map(|p| (p.conf.clone(), p.id)).collect();
        let empty = HashMap::new();
        let mut used: Vec<String> = Vec::new();
        let mut made = Vec::with_capacity(plan.pages.len());
        // Each page's blocks, and where its inline comments' markers are.
        let mut anchors_of: HashMap<String, HashMap<String, Anchor>> = HashMap::new();
        for p in &plan.pages {
            let mut ctx = Ctx {
                from: "",
                pages: &empty,
                by_id: &by_id,
                files: &files,
                base: &base,
                used: &mut used,
                storage: Some(&plan.storage),
                owner: &p.conf,
                markers: Vec::new(),
            };
            let mut blocks = storage_blocks(&p.body, &mut ctx);
            // Attachments the text does not show: files at the end.
            let shown: HashSet<String> = blocks
                .iter()
                .filter_map(|b| b.attrs.iter().find(|(k, _)| k == "src"))
                .filter_map(|(_, v)| match v {
                    yrs::Any::String(s) => s.strip_prefix("confluence-file:").map(str::to_owned),
                    _ => None,
                })
                .collect();
            for (path, name) in &p.attachments {
                let src = ctx.file_ref(path.clone());
                if !shown.contains(src.trim_start_matches("confluence-file:")) {
                    blocks.push(with_attr(
                        with_attr(new_block("file", 0), "src", src),
                        "name",
                        name.clone(),
                    ));
                }
            }
            let markers = std::mem::take(&mut ctx.markers);
            let found = take_markers(&mut blocks);
            anchors_of.insert(
                p.conf.clone(),
                found
                    .into_iter()
                    .filter_map(|(n, a)| Some((markers.get(n)?.clone(), a)))
                    .collect(),
            );
            made.push(Made {
                id: p.id,
                parent: p.parent,
                title: p.title.clone(),
                blocks,
            });
        }
        too_many_files(&used)?;

        // Comments: their text, and where they go.
        let page_index: HashMap<&str, usize> = plan
            .pages
            .iter()
            .enumerate()
            .map(|(n, p)| (p.conf.as_str(), n))
            .collect();
        let mut threads: Vec<Thread> = Vec::new();
        for t in &plan.threads {
            let Some(&n) = page_index.get(t[0].page.as_str()) else {
                continue;
            };
            let mut scratch = Vec::new();
            let comments = t
                .iter()
                .map(|c| {
                    let mut ctx = Ctx {
                        from: "",
                        pages: &empty,
                        by_id: &by_id,
                        files: &files,
                        base: &base,
                        used: &mut scratch,
                        storage: Some(&plan.storage),
                        owner: &c.page,
                        markers: Vec::new(),
                    };
                    let mut blocks = storage_blocks(&c.body, &mut ctx);
                    take_markers(&mut blocks);
                    (c.author.clone(), plain_text(&blocks))
                })
                .collect();
            let anchor = t[0]
                .marker
                .as_ref()
                .and_then(|m| anchors_of.get(&t[0].page)?.get(m).copied());
            threads.push((n, anchor, t[0].selection.clone(), t[0].resolved, comments));
        }
        Ok::<_, ApiError>((export, plan, made, threads, used))
    })
    .await
    .map_err(ApiError::internal)??;

    let stored = store_files(state, workspace, caller.user, export, &used, &plan.names).await?;
    let mut result = ConfluenceImported {
        pages: made.len(),
        files: stored.iter().flatten().count(),
        ..Default::default()
    };

    // The docs, with footer comments on a heading at the end of their page.
    let mut docs = Vec::new();
    let mut entries: Vec<(Uuid, String, String, &'static str)> = Vec::new();
    let mut new_threads: Vec<NewThread> = Vec::new();
    for (n, page) in made.into_iter().enumerate() {
        let (mut blocks, missing) = point_blocks(page.blocks, &stored, &used, &plan.names);
        result.missing_files += missing;
        let mine: Vec<_> = threads.iter().filter(|t| t.0 == n).collect();
        let footer = mine.iter().any(|t| t.1.is_none());
        if footer {
            blocks.push(with_attr(
                text_block(
                    "heading",
                    0,
                    vec![Inline::Text {
                        text: COMMENTS_HEADING.into(),
                        marks: Vec::new(),
                    }],
                ),
                "level",
                2.0,
            ));
        }
        let heading = Anchor {
            block: blocks.len().saturating_sub(1),
            start: (0, 0),
            end: (0, COMMENTS_HEADING.len() as u32),
        };
        let anchors: Vec<Anchor> = mine.iter().map(|t| t.1.unwrap_or(heading)).collect();
        let (doc, encoded) = anchored_doc(page.id, &blocks, &anchors);
        docs.push(doc);
        for (t, anchor) in mine.into_iter().zip(encoded) {
            let Some(anchor) = anchor else {
                continue;
            };
            new_threads.push(NewThread {
                page: page.id,
                anchor,
                quote: match t.2.trim() {
                    "" if t.1.is_none() => COMMENTS_HEADING.to_owned(),
                    q => q.chars().take(MAX_QUOTE).collect(),
                },
                resolved: t.3,
                comments: t.4.clone(),
            });
        }
        let under = match page.parent {
            Some(p) => p.to_string(),
            None => {
                result.first_id.get_or_insert(page.id);
                parent.clone()
            }
        };
        entries.push((page.id, under, page.title, "document"));
    }
    let user = caller.user.to_string();
    add_imported(store, folders, place, docs, &entries, &user, now_ms()).await?;

    // People: members by email.
    let db = state.db()?;
    let members = doctree_db::members(db, workspace).await?;
    let member = |key: &str| -> Option<&doctree_db::Member> {
        let email = plan.people.get(key)?.email.as_deref()?;
        members
            .iter()
            .find(|m| !m.bot && m.email.eq_ignore_ascii_case(email.trim()))
    };
    let mut not_found: Vec<String> = Vec::new();
    let missed = |key: &str, not_found: &mut Vec<String>| {
        let who = plan.people.get(key).map_or_else(
            || format!("a Confluence user (key {key})"),
            |p| match &p.email {
                Some(e) if !p.name.eq_ignore_ascii_case(e) => format!("{} <{e}>", p.name),
                Some(e) => e.clone(),
                None => p.name.clone(),
            },
        );
        if !not_found.contains(&who) {
            not_found.push(who);
        }
    };

    // Comments.
    for t in new_threads {
        let thread = Uuid::new_v4();
        let mut first = true;
        // One transaction each: a comment's time is its transaction's, and
        // replies are shown in the order of their times.
        for (author, text) in &t.comments {
            let mut tx = db.begin().await?;
            let found = author.as_deref().and_then(&member);
            let (by, body) = match found {
                Some(m) => (m.user_id, text.clone()),
                None => {
                    let name = author
                        .as_deref()
                        .and_then(|a| plan.people.get(a))
                        .map_or("Someone", |p| p.name.as_str());
                    if let Some(a) = author {
                        missed(a, &mut not_found);
                    }
                    (caller.user, format!("{name} wrote:\n{text}"))
                }
            };
            let body = if body.trim().is_empty() {
                "(no text)".to_owned()
            } else {
                body.chars().take(MAX_COMMENT).collect()
            };
            if first {
                doctree_db::create_thread(
                    &mut tx,
                    doctree_db::NewThread {
                        id: thread,
                        workspace,
                        oid: t.page,
                        anchor_start: &t.anchor.0,
                        anchor_end: &t.anchor.1,
                        quote: &t.quote,
                        created_by: by,
                    },
                )
                .await?;
                first = false;
            }
            doctree_db::add_comment(&mut tx, Uuid::new_v4(), thread, by, &body, &[]).await?;
            tx.commit().await?;
            result.comments += 1;
        }
        if t.resolved && !first {
            doctree_db::set_resolved(db, thread, Some(caller.user)).await?;
        }
    }

    // Restrictions: outer pages first (the plan's order), each inside the
    // restricted page above it also needing that one's people.
    let groups = doctree_db::groups(db, workspace).await?;
    let mut restricted: HashSet<Uuid> = HashSet::new();
    let parent_of: HashMap<Uuid, Uuid> = plan
        .pages
        .iter()
        .filter_map(|p| Some((p.id, p.parent?)))
        .collect();
    for p in &plan.pages {
        // Only who may edit, not who may view: everyone may view it, which a
        // restricted page cannot say. Left open.
        let Some(view) = &p.view else {
            continue;
        };
        let mut access: Vec<GrantInput> = Vec::new();
        for s in view {
            let level = match &p.edit {
                Some(edit) if !edit.contains(s) => AccessLevel::View,
                _ => AccessLevel::Edit,
            };
            match s {
                Subject::User(key) => match member(key) {
                    Some(m) if m.role != "guest" => access.push(GrantInput {
                        user_id: Some(m.user_id),
                        email: None,
                        group_id: None,
                        level,
                    }),
                    _ => missed(key, &mut not_found),
                },
                Subject::Group(name) => {
                    match groups.iter().find(|g| g.name.eq_ignore_ascii_case(name)) {
                        Some(g) => access.push(GrantInput {
                            user_id: None,
                            email: None,
                            group_id: Some(g.id),
                            level,
                        }),
                        None => {
                            let who = format!("group \"{name}\"");
                            if !not_found.contains(&who) {
                                not_found.push(who);
                            }
                        }
                    }
                }
            }
        }
        let mut above = parent_of.get(&p.id);
        let mut inherit = false;
        while let Some(a) = above {
            if restricted.contains(a) {
                inherit = true;
                break;
            }
            above = parent_of.get(a);
        }
        let _ = super::permissions::set(
            State(state.clone()),
            Caller {
                user: caller.user,
                token_workspace: caller.token_workspace,
                can_write: caller.can_write,
            },
            Path((workspace, p.id)),
            Json(PermissionsChange {
                restricted: true,
                access,
                inherit: Some(inherit),
            }),
        )
        .await?;
        restricted.insert(p.id);
        result.restricted += 1;
    }
    not_found.sort();
    not_found.truncate(200);
    result.people_not_found = not_found;
    audit_import(state, workspace, caller.user, &result).await;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENTITIES: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<hibernate-generic datetime="2024-01-01 00:00:00">
<object class="Space" package="com.atlassian.confluence.spaces">
<id name="id">1</id>
<property name="name"><![CDATA[Team]]></property>
<property name="homePage" class="Page" package="p"><id name="id">10</id></property>
</object>
<object class="BandanaRecord" package="x"><id name="id">5</id><property name="value"><![CDATA[<object class="Page"><id name="id">666</id></object>]]></property></object>
<object class="Page" package="com.atlassian.confluence.pages">
<id name="id">10</id>
<property name="title"><![CDATA[Home]]></property>
<property name="space" class="Space" package="s"><id name="id">1</id></property>
<collection name="bodyContents" class="java.util.Collection"><element class="BodyContent" package="c"><id name="id">100</id></element></collection>
<property name="contentStatus"><![CDATA[current]]></property>
</object>
<object class="Page" package="com.atlassian.confluence.pages">
<id name="id">11</id>
<property name="title">Runbook &amp; more&#33;</property>
<property name="position">2</property>
<property name="parent" class="Page" package="p"><id name="id">10</id></property>
<property name="space" class="Space" package="s"><id name="id">1</id></property>
<property name="contentStatus">current</property>
</object>
<object class="Page" package="com.atlassian.confluence.pages">
<id name="id">12</id>
<property name="title"><![CDATA[Runbook &amp; more]]></property>
<property name="originalVersion" class="Page" package="p"><id name="id">11</id></property>
<property name="contentStatus"><![CDATA[current]]></property>
</object>
<object class="Page" package="com.atlassian.confluence.pages">
<id name="id">13</id>
<property name="title"><![CDATA[Secrets]]></property>
<property name="position">1</property>
<property name="parent" class="Page" package="p"><id name="id">10</id></property>
<property name="contentStatus"><![CDATA[current]]></property>
</object>
<object class="Page" package="com.atlassian.confluence.pages">
<id name="id">14</id>
<property name="title"><![CDATA[Gone]]></property>
<property name="contentStatus"><![CDATA[deleted]]></property>
</object>
<object class="BodyContent" package="com.atlassian.confluence.core">
<id name="id">100</id>
<property name="body"><![CDATA[<p>Hi <ac:inline-comment-marker ac:ref="m1">there</ac:inline-comment-marker>.</p><p><ac:image><ri:attachment ri:filename="dot.png" /></ac:image></p><ac:structured-macro ac:name="code"><ac:plain-text-body><![CDATA[x < 1]] ></ac:plain-text-body></ac:structured-macro>]]></property>
<property name="content" class="Page" package="p"><id name="id">10</id></property>
<property name="bodyType">2</property>
</object>
<object class="BodyContent" package="com.atlassian.confluence.core">
<id name="id">101</id>
<property name="body"><![CDATA[<p>Steps</p>]]></property>
<property name="content" class="Page" package="p"><id name="id">11</id></property>
<property name="bodyType">2</property>
</object>
<object class="Attachment" package="com.atlassian.confluence.pages">
<id name="id">200</id>
<property name="title"><![CDATA[dot.png]]></property>
<property name="version">2</property>
<property name="containerContent" class="Page" package="p"><id name="id">10</id></property>
<property name="contentStatus"><![CDATA[current]]></property>
</object>
<object class="Attachment" package="com.atlassian.confluence.pages">
<id name="id">201</id>
<property name="title"><![CDATA[plan.pdf]]></property>
<property name="version">1</property>
<property name="containerContent" class="Page" package="p"><id name="id">10</id></property>
<property name="contentStatus"><![CDATA[current]]></property>
</object>
<object class="ConfluenceUserImpl" package="com.atlassian.confluence.user">
<id name="key"><![CDATA[k-ann]]></id>
<property name="name"><![CDATA[ann]]></property>
<property name="lowerName"><![CDATA[ann]]></property>
</object>
<object class="InternalUser" package="com.atlassian.crowd.model.user">
<id name="id">7</id>
<property name="name"><![CDATA[ann]]></property>
<property name="lowerName"><![CDATA[ann]]></property>
<property name="displayName"><![CDATA[Ann Lee]]></property>
<property name="emailAddress"><![CDATA[ann@example.test]]></property>
</object>
<object class="ConfluenceUserImpl" package="com.atlassian.confluence.user">
<id name="key"><![CDATA[k-bob]]></id>
<property name="name"><![CDATA[bob@example.test]]></property>
</object>
<object class="Comment" package="com.atlassian.confluence.pages">
<id name="id">300</id>
<collection name="bodyContents"><element class="BodyContent" package="c"><id name="id">301</id></element></collection>
<collection name="contentProperties"><element class="ContentProperty" package="c"><id name="id">400</id></element><element class="ContentProperty" package="c"><id name="id">401</id></element></collection>
<property name="creator" class="ConfluenceUserImpl" package="u"><id name="key"><![CDATA[k-ann]]></id></property>
<property name="creationDate">2024-01-02 10:00:00.000</property>
<property name="containerContent" class="Page" package="p"><id name="id">10</id></property>
<property name="contentStatus"><![CDATA[current]]></property>
</object>
<object class="Comment" package="com.atlassian.confluence.pages">
<id name="id">302</id>
<collection name="bodyContents"><element class="BodyContent" package="c"><id name="id">303</id></element></collection>
<property name="creator" class="ConfluenceUserImpl" package="u"><id name="key"><![CDATA[k-bob]]></id></property>
<property name="creationDate">2024-01-03 10:00:00.000</property>
<property name="parent" class="Comment" package="p"><id name="id">300</id></property>
<property name="containerContent" class="Page" package="p"><id name="id">10</id></property>
<property name="contentStatus"><![CDATA[current]]></property>
</object>
<object class="Comment" package="com.atlassian.confluence.pages">
<id name="id">304</id>
<collection name="bodyContents"><element class="BodyContent" package="c"><id name="id">305</id></element></collection>
<property name="creator" class="ConfluenceUserImpl" package="u"><id name="key"><![CDATA[k-bob]]></id></property>
<property name="creationDate">2024-01-01 09:00:00.000</property>
<property name="containerContent" class="Page" package="p"><id name="id">11</id></property>
<property name="contentStatus"><![CDATA[current]]></property>
</object>
<object class="BodyContent" package="c"><id name="id">301</id><property name="body"><![CDATA[<p>Which <strong>one</strong>?</p>]]></property><property name="bodyType">2</property></object>
<object class="BodyContent" package="c"><id name="id">303</id><property name="body"><![CDATA[<p>This one.</p>]]></property><property name="bodyType">2</property></object>
<object class="BodyContent" package="c"><id name="id">305</id><property name="body"><![CDATA[<p>Looks good.</p>]]></property><property name="bodyType">2</property></object>
<object class="ContentProperty" package="c"><id name="id">400</id><property name="name"><![CDATA[inline-marker-ref]]></property><property name="stringValue"><![CDATA[m1]]></property></object>
<object class="ContentProperty" package="c"><id name="id">401</id><property name="name"><![CDATA[inline-original-selection]]></property><property name="stringValue"><![CDATA[there]]></property></object>
<object class="ContentPermissionSet" package="s">
<id name="id">500</id>
<property name="type"><![CDATA[View]]></property>
<collection name="contentPermissions"><element class="ContentPermission" package="s"><id name="id">501</id></element></collection>
<property name="owningContent" class="Page" package="p"><id name="id">13</id></property>
</object>
<object class="ContentPermission" package="s">
<id name="id">501</id>
<property name="type"><![CDATA[View]]></property>
<property name="userSubject" class="ConfluenceUserImpl" package="u"><id name="key"><![CDATA[k-ann]]></id></property>
<property name="groupName"/>
<property name="owningSet" class="ContentPermissionSet" package="s"><id name="id">500</id></property>
</object>
<object class="ContentPermission" package="s">
<id name="id">502</id>
<property name="type"><![CDATA[View]]></property>
<property name="groupName"><![CDATA[finance]]></property>
<property name="owningSet" class="ContentPermissionSet" package="s"><id name="id">500</id></property>
</object>
</hibernate-generic>"#;

    fn files() -> HashSet<String> {
        [
            "attachments/10/200/1",
            "attachments/10/200/2",
            "attachments/10/201/1",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect()
    }

    #[test]
    fn entities_are_read_and_planned() {
        let objs = parse_entities(ENTITIES.as_bytes()).unwrap();
        assert!(objs.iter().all(|o| o.class != "BandanaRecord"));
        let page = objs.iter().find(|o| o.id == "11").unwrap();
        assert_eq!(page.text("title"), "Runbook & more!");
        assert_eq!(page.reference("parent"), Some("10"));
        assert_eq!(
            objs.iter()
                .find(|o| o.id == "10")
                .unwrap()
                .coll("bodyContents"),
            ["100"]
        );

        let plan = plan(&objs, &files(), "");
        let titles: Vec<(&str, Option<Uuid>)> = plan
            .pages
            .iter()
            .map(|p| (p.title.as_str(), p.parent))
            .collect();
        let home = plan.pages[0].id;
        // Old versions and deleted pages are left out; children by position.
        assert_eq!(
            titles,
            vec![
                ("Home", None),
                ("Secrets", Some(home)),
                ("Runbook & more!", Some(home))
            ]
        );
        assert_eq!(
            plan.pages[0].attachments,
            vec![
                ("attachments/10/200/2".to_owned(), "dot.png".to_owned()),
                ("attachments/10/201/1".to_owned(), "plan.pdf".to_owned())
            ]
        );
        assert_eq!(
            plan.pages[1].view,
            Some(vec![
                Subject::User("k-ann".into()),
                Subject::Group("finance".into())
            ])
        );
        assert_eq!(
            plan.people["k-ann"].email.as_deref(),
            Some("ann@example.test")
        );
        assert_eq!(plan.people["k-ann"].name, "Ann Lee");
        assert_eq!(
            plan.people["k-bob"].email.as_deref(),
            Some("bob@example.test")
        );
        // Threads in order of their first comment; replies in theirs.
        assert_eq!(plan.threads.len(), 2);
        assert_eq!(plan.threads[0][0].page, "11");
        assert_eq!(plan.threads[1].len(), 2);
        assert_eq!(plan.threads[1][0].marker.as_deref(), Some("m1"));
        assert_eq!(plan.threads[1][0].selection, "there");
        assert_eq!(plan.threads[1][1].author.as_deref(), Some("k-bob"));
    }

    #[test]
    fn anchors_are_relative_positions_in_the_text() {
        use yrs::{GetString, ReadTxn, StickyIndex, Update, updates::decoder::Decode};
        let blocks = vec![text_block(
            "paragraph",
            0,
            vec![Inline::Text {
                text: "Hi there.".into(),
                marks: Vec::new(),
            }],
        )];
        let a = Anchor {
            block: 0,
            start: (0, 3),
            end: (0, 8),
        };
        let (doc, enc) = anchored_doc(Uuid::new_v4(), &blocks, &[a]);
        let (s, e) = enc[0].clone().unwrap();
        // Read back in a fresh doc, as the app does.
        let fresh = Doc::new();
        fresh
            .transact_mut()
            .apply_update(Update::decode_v1(&doc.update).unwrap())
            .unwrap();
        let txn = fresh.transact();
        let content = txn.get_xml_fragment("content").unwrap();
        let Some(XmlOut::Element(p)) = content.get(&txn, 0) else {
            panic!("no paragraph")
        };
        let Some(XmlOut::Text(t)) = p.get(&txn, 0) else {
            panic!("no text")
        };
        let s = StickyIndex::decode_v1(&s)
            .unwrap()
            .get_offset(&txn)
            .unwrap();
        let e = StickyIndex::decode_v1(&e)
            .unwrap()
            .get_offset(&txn)
            .unwrap();
        assert_eq!(
            &t.get_string(&txn)[s.index as usize..e.index as usize],
            "there"
        );
    }
}
