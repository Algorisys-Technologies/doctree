//! Import a Notion export ("Markdown & CSV", as a .zip) through the API. It
//! does what the app's importer does (`apps/web/src/notion.ts` and
//! `notionImport.ts`): pages with their pictures and the links between them,
//! databases from their CSV with typed fields, and the rows' pages as the
//! rows' bodies. The two must agree; the tests use the app's cases.
//!
//! In the export, a page is `Name <id>.md`, and the pages inside it are in a
//! folder of the same name. A database is `Name <id>.csv` (or `_all.csv`, with
//! every row), and its rows' pages are in its folder. Links and pictures are
//! paths relative to the page.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Cursor, Read};

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use doctree_collab::csv;
use doctree_collab::database::{self, NewField};
use doctree_collab::folder::{self, NewPage};
use doctree_collab::markdown::{self, Block, Inline};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;
use yrs::{Doc, ReadTxn, StateVector, Transact};

use super::ErrorBody;
use super::caller::Caller;
use super::databases::{cells_input, people};
use super::pages::{Folders, ensure_private_folder};
use super::store::Place;
use super::store::{NewDoc, Store, now_ms};
use crate::AppState;
use crate::error::{ApiError, ApiResult};

/// The largest export taken.
pub const MAX_EXPORT: usize = 256 * 1024 * 1024;
/// The most files read from an export (nested ZIPs included).
pub(super) const MAX_ENTRIES: usize = 50_000;
/// The largest page or CSV read.
pub(super) const MAX_TEXT: u64 = 10 * 1024 * 1024;
/// The most text read in all.
pub(super) const MAX_TEXTS: u64 = 256 * 1024 * 1024;
/// The most pages and databases made.
pub(super) const MAX_PAGES: usize = 10_000;
/// The most rows of one database.
const MAX_ROWS: usize = 50_000;

// ---- planning ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    Document,
    Database,
}

/// A page or database to make.
#[derive(Debug, Clone)]
pub struct NotionPage {
    /// Its path in the export (its .md or .csv).
    pub path: String,
    pub name: String,
    pub kind: Kind,
    /// The path of the page it goes in; None: at the top.
    pub parent: Option<String>,
    /// A document's Markdown, its title line taken off.
    pub markdown: String,
    /// A database's rows, as CSV.
    pub csv: String,
    /// A database's row pages: row name → Markdown of its body.
    pub rows: HashMap<String, String>,
}

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("a valid pattern")
}

pub(super) fn ext(p: &str) -> String {
    match p.rfind('.') {
        Some(i)
            if !p[i + 1..].is_empty() && p[i + 1..].bytes().all(|b| b.is_ascii_alphanumeric()) =>
        {
            p[i + 1..].to_ascii_lowercase()
        }
        _ => String::new(),
    }
}

fn stem(p: &str) -> &str {
    match p.rfind('.') {
        Some(i)
            if !p[i + 1..].is_empty() && p[i + 1..].bytes().all(|b| b.is_ascii_alphanumeric()) =>
        {
            &p[..i]
        }
        _ => p,
    }
}

fn dir_of(p: &str) -> &str {
    p.rfind('/').map_or("", |i| &p[..i])
}

pub(super) fn base_of(p: &str) -> &str {
    p.rfind('/').map_or(p, |i| &p[i + 1..])
}

fn without_all(s: &str) -> &str {
    s.strip_suffix("_all").unwrap_or(s)
}

/// A page's name from its file name: Notion adds a space and the page id.
pub fn notion_name(path: &str) -> String {
    let name = without_all(stem(base_of(path)));
    let name = re(r"(?i)\s+[0-9a-f]{32}$").replace(name, "");
    let name = name.trim();
    if name.is_empty() {
        "Untitled".into()
    } else {
        name.into()
    }
}

pub(super) fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// `to`, a link written in the page at `from`, as a path in the export (None for web links).
pub fn resolve_path(from: &str, to: &str) -> Option<String> {
    if re(r"(?i)^[a-z][a-z0-9+.-]*:").is_match(to) || to.starts_with('#') || to.starts_with('/') {
        return None;
    }
    let bare = to.split('#').next().unwrap_or("");
    let bare = bare.split('?').next().unwrap_or("");
    let target = percent_decode(bare).unwrap_or_else(|| bare.to_owned());
    let mut parts: Vec<&str> = if dir_of(from).is_empty() {
        Vec::new()
    } else {
        dir_of(from).split('/').collect()
    };
    for seg in target.split('/') {
        match seg {
            ".." => {
                parts.pop();
            }
            "" | "." => {}
            s => parts.push(s),
        }
    }
    Some(parts.join("/"))
}

/// Take off a `# Title` first line; returns the title (if any) and the rest.
fn split_title(md: &str) -> (Option<String>, String) {
    let lead = re(r"^\s*\n");
    match re(r"^\x{feff}?#\s+(.+?)\s*(?:\r?\n|$)").captures(md) {
        Some(c) => {
            let rest = &md[c.get(0).map_or(0, |m| m.end())..];
            (Some(c[1].to_owned()), lead.replace(rest, "").into_owned())
        }
        None => (None, md.to_owned()),
    }
}

/// A row page starts with its properties ("Status: Done" lines): the CSV has those.
fn drop_properties(body: &str) -> String {
    let property = re(r"^[^\s:#>*\-|`\[][^:\n]{0,80}:\s");
    let lines: Vec<&str> = re(r"\r?\n").split(body).collect();
    let i = lines.iter().take_while(|l| property.is_match(l)).count();
    if i == 0 {
        return body.to_owned();
    }
    re(r"^\s*\n")
        .replace(&lines[i..].join("\n"), "")
        .into_owned()
}

/// The page a path sits in, and the database when that page is one.
type Owner<'a> = dyn Fn(&str) -> (Option<String>, Option<String>) + 'a;

/// The pages to make from an export: `texts` has each .md and .csv file's
/// text, by path. Parents come before what is inside them.
pub fn plan_notion(texts: &BTreeMap<String, String>) -> Vec<NotionPage> {
    let texts: BTreeMap<String, &String> = texts
        .iter()
        .map(|(p, t)| (p.replace('\\', "/"), t))
        .collect();
    // Databases by the path of their folder ("a/Tasks <id>"); `_all.csv` wins over the plain one.
    let mut databases: HashMap<String, String> = HashMap::new();
    for p in texts.keys().filter(|p| ext(p) == "csv") {
        let key = without_all(stem(p)).to_owned();
        if !databases.contains_key(&key) || p.to_ascii_lowercase().ends_with("_all.csv") {
            databases.insert(key, p.clone());
        }
    }
    let mut documents: HashMap<String, String> = HashMap::new(); // folder path → .md path
    for p in texts.keys().filter(|p| ext(p) == "md") {
        documents.insert(stem(p).to_owned(), p.clone());
    }
    // The page a path sits in: the nearest folder that is a page's or a database's.
    let owner = |p: &str| -> (Option<String>, Option<String>) {
        let mut d = dir_of(p);
        while !d.is_empty() {
            if let Some(db) = databases.get(d) {
                return (Some(db.clone()), Some(db.clone()));
            }
            if let Some(doc) = documents.get(d) {
                return (Some(doc.clone()), None);
            }
            d = dir_of(d);
        }
        (None, None)
    };

    let mut pages: BTreeMap<String, NotionPage> = BTreeMap::new();
    for (key, p) in &databases {
        pages.insert(
            p.clone(),
            NotionPage {
                path: p.clone(),
                name: notion_name(key),
                kind: Kind::Database,
                parent: owner(p).0,
                markdown: String::new(),
                csv: texts.get(p).map(|t| (*t).clone()).unwrap_or_default(),
                rows: HashMap::new(),
            },
        );
    }
    let mut docs: Vec<&String> = documents.values().collect();
    docs.sort();
    for p in docs {
        let (title, body) = split_title(texts.get(p).map_or("", |t| t.as_str()));
        let (page, database) = owner(p);
        // A row's page: its body goes to the row (only directly in the database's folder).
        if let Some(db) = &database
            && dir_of(p) == without_all(stem(db))
        {
            let name = title.clone().unwrap_or_else(|| notion_name(p));
            if let Some(d) = pages.get_mut(db) {
                d.rows.insert(name, drop_properties(&body));
            }
            continue;
        }
        let name = title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map_or_else(|| notion_name(p), str::to_owned);
        pages.insert(
            p.clone(),
            NotionPage {
                path: p.clone(),
                name,
                kind: Kind::Document,
                parent: page,
                markdown: body,
                csv: String::new(),
                rows: HashMap::new(),
            },
        );
    }
    // Parents first. A page inside a row's page goes in the database (rows are not pages here).
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    fn visit(
        path: &str,
        pages: &mut BTreeMap<String, NotionPage>,
        owner: &Owner<'_>,
        seen: &mut HashSet<String>,
        out: &mut Vec<NotionPage>,
    ) {
        if !seen.insert(path.to_owned()) {
            return;
        }
        let mut parent = pages.get(path).and_then(|p| p.parent.clone());
        while let Some(p) = &parent {
            if pages.contains_key(p) {
                break;
            }
            parent = owner(p).0;
        }
        if let Some(p) = &parent {
            visit(p, pages, owner, seen, out);
        }
        if let Some(page) = pages.get_mut(path) {
            page.parent = parent;
            out.push(page.clone());
        }
    }
    let paths: Vec<String> = pages.keys().cloned().collect();
    for p in paths {
        visit(&p, &mut pages, &owner, &mut seen, &mut out);
    }
    out
}

/// A page's Markdown with its links to other imported pages as page mentions
/// (`[name](page:<id>)`), and its pictures in the export as `notion-file:<n>`
/// (`pictures[n]` is the picture's path). `ids` maps export paths to new ids.
pub fn rewrite_links(
    from: &str,
    markdown: &str,
    ids: &HashMap<String, Uuid>,
    exists: &dyn Fn(&str) -> bool,
    pictures: &mut Vec<String>,
) -> String {
    let find = |target: &str| -> Option<Uuid> {
        if let Some(id) = ids.get(target) {
            return Some(*id);
        }
        // A link to a database may name either of its CSV files.
        if ext(target) == "csv" {
            let base = without_all(stem(target));
            return ids
                .get(&format!("{base}_all.csv"))
                .or_else(|| ids.get(&format!("{base}.csv")))
                .copied();
        }
        None
    };
    // ![alt](src) and [text](href); hrefs may be <wrapped> and have spaces then.
    let link = re(r#"(!?)\[((?:[^\]\\]|\\.)*)\]\((<[^>]*>|[^)\s]*)(\s+"[^"]*")?\)"#);
    link.replace_all(markdown, |c: &regex::Captures| {
        let all = c[0].to_owned();
        let (bang, text, href) = (&c[1], &c[2], &c[3]);
        let raw = if href.starts_with('<') {
            &href[1..href.len() - 1]
        } else {
            href
        };
        let Some(path) = resolve_path(from, raw) else {
            return all;
        };
        if !bang.is_empty() {
            if !exists(&path) {
                return all;
            }
            let n = match pictures.iter().position(|p| *p == path) {
                Some(n) => n,
                None => {
                    pictures.push(path);
                    pictures.len() - 1
                }
            };
            return format!("![{text}](notion-file:{n})");
        }
        match find(&path) {
            Some(id) => format!("[{text}](page:{id})"),
            None => all,
        }
    })
    .into_owned()
}

/// Paragraphs that only link to a page inside this one become that page's block, as in Notion.
fn child_blocks(blocks: Vec<Block>, children: &HashSet<String>) -> Vec<Block> {
    blocks
        .into_iter()
        .map(|b| match b.inline.as_slice() {
            [Inline::Mention { kind, id, .. }]
                if b.kind == "paragraph" && kind == "page" && children.contains(id) =>
            {
                Block {
                    kind: "embed".into(),
                    indent: b.indent,
                    attrs: vec![
                        ("kind".into(), "page".into()),
                        ("ref".into(), id.as_str().into()),
                    ],
                    inline: Vec::new(),
                    code: None,
                    rows: None,
                }
            }
            _ => b,
        })
        .collect()
}

/// A block's text attribute.
fn attr(b: &Block, key: &str) -> Option<String> {
    b.attrs
        .iter()
        .find(|(k, _)| k == key)
        .and_then(|(_, v)| match v {
            yrs::Any::String(s) => Some(s.to_string()),
            _ => None,
        })
}

pub(super) const PICTURE: [&str; 8] = ["png", "jpg", "jpeg", "gif", "webp", "avif", "svg", "bmp"];

// ---- reading the ZIP --------------------------------------------------------

/// The export's files: each archive (the export, and the ZIPs inside it), and
/// where each path is.
pub(super) struct Export {
    archives: Vec<zip::ZipArchive<Cursor<Bytes>>>,
    pub(super) files: HashMap<String, (usize, usize)>,
}

pub(super) fn bad_export(message: impl Into<String>) -> ApiError {
    ApiError::bad_request("bad_export", message)
}

fn read_limited(
    archive: &mut zip::ZipArchive<Cursor<Bytes>>,
    index: usize,
    max: u64,
) -> ApiResult<Vec<u8>> {
    let entry = archive
        .by_index(index)
        .map_err(|e| bad_export(format!("The export cannot be read: {e}")))?;
    if entry.size() > max {
        let name = entry.name().map(|n| n.into_owned()).unwrap_or_default();
        return Err(bad_export(format!("{name} is too large.")));
    }
    let mut out = Vec::with_capacity(entry.size() as usize);
    entry
        .take(max + 1)
        .read_to_end(&mut out)
        .map_err(|e| bad_export(format!("The export cannot be read: {e}")))?;
    if out.len() as u64 > max {
        return Err(bad_export("A file in the export is larger than it says."));
    }
    Ok(out)
}

/// An archive's files (not folders), by index, with `/` paths.
fn entry_names(archive: &mut zip::ZipArchive<Cursor<Bytes>>) -> ApiResult<Vec<(usize, String)>> {
    if archive.len() > MAX_ENTRIES {
        return Err(bad_export(format!(
            "The export has more than {MAX_ENTRIES} files."
        )));
    }
    let mut out = Vec::new();
    for i in 0..archive.len() {
        let entry = archive
            .by_index_raw(i)
            .map_err(|e| bad_export(format!("The export cannot be read: {e}")))?;
        let name = entry
            .name()
            .map_err(|e| bad_export(format!("The export cannot be read: {e}")))?
            .replace('\\', "/");
        if !entry.is_dir() && !name.ends_with('/') {
            out.push((i, name));
        }
    }
    Ok(out)
}

impl Export {
    fn open(bytes: Bytes) -> ApiResult<Export> {
        Self::open_zip(
            bytes,
            "This is not a ZIP file: export from Notion as \"Markdown & CSV\".",
        )
    }

    /// Open an export: a ZIP, and the ZIPs inside it. `not_zip`: what to say
    /// when it is not one.
    pub(super) fn open_zip(bytes: Bytes, not_zip: &str) -> ApiResult<Export> {
        let first = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|_| bad_export(not_zip))?;
        let mut export = Export {
            archives: vec![first],
            files: HashMap::new(),
        };
        // Notion splits big exports into ZIPs inside the ZIP.
        let mut inner = Vec::new();
        for (index, name) in entry_names(&mut export.archives[0])? {
            if ext(&name) == "zip" {
                inner.push(index);
            } else {
                export.files.insert(name, (0, index));
            }
        }
        for index in inner {
            let bytes = read_limited(&mut export.archives[0], index, MAX_EXPORT as u64 * 4)?;
            let mut archive = zip::ZipArchive::new(Cursor::new(Bytes::from(bytes)))
                .map_err(|_| bad_export("A ZIP inside the export cannot be read."))?;
            let n = export.archives.len();
            for (i, name) in entry_names(&mut archive)? {
                export.files.insert(name, (n, i));
            }
            export.archives.push(archive);
        }
        if export.files.len() > MAX_ENTRIES {
            return Err(bad_export(format!(
                "The export has more than {MAX_ENTRIES} files."
            )));
        }
        Ok(export)
    }

    /// A file of the export, to read as it unpacks.
    pub(super) fn reader(&mut self, path: &str) -> ApiResult<impl Read + '_> {
        let (a, i) = *self
            .files
            .get(path)
            .ok_or_else(|| bad_export(format!("{path} is not in the export.")))?;
        self.archives[a]
            .by_index(i)
            .map_err(|e| bad_export(format!("The export cannot be read: {e}")))
    }

    pub(super) fn read(&mut self, path: &str, max: u64) -> ApiResult<Vec<u8>> {
        let (a, i) = *self
            .files
            .get(path)
            .ok_or_else(|| bad_export(format!("{path} is not in the export.")))?;
        read_limited(&mut self.archives[a], i, max)
    }

    /// Every page's and CSV's text.
    fn texts(&mut self) -> ApiResult<BTreeMap<String, String>> {
        self.texts_of(&["md", "csv"])
    }

    /// The text of every file with one of these extensions.
    pub(super) fn texts_of(&mut self, exts: &[&str]) -> ApiResult<BTreeMap<String, String>> {
        let mut paths: Vec<String> = self
            .files
            .keys()
            .filter(|p| exts.contains(&ext(p).as_str()))
            .cloned()
            .collect();
        paths.sort();
        let mut total = 0u64;
        let mut out = BTreeMap::new();
        for p in paths {
            let bytes = self.read(&p, MAX_TEXT)?;
            total += bytes.len() as u64;
            if total > MAX_TEXTS {
                return Err(bad_export("The export has too much text."));
            }
            out.insert(p, String::from_utf8_lossy(&bytes).into_owned());
        }
        Ok(out)
    }
}

// ---- making the pages --------------------------------------------------------

#[derive(Debug, Deserialize, IntoParams)]
pub struct ImportQuery {
    /// The page the import goes under (default: the top of the workspace).
    pub parent_id: Option<Uuid>,
    /// With no `parent_id`: at the top of the caller's private pages.
    #[serde(default)]
    pub private: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Imported {
    /// The first page made at the top of the import.
    pub first_id: Option<Uuid>,
    pub pages: usize,
    pub databases: usize,
    pub rows: usize,
    /// Pictures the pages show that could not be stored (not pictures, or too large).
    pub missing_pictures: usize,
}

pub(super) fn finish(oid: Uuid, kind: &'static str, doc: &Doc) -> NewDoc {
    NewDoc {
        oid,
        kind,
        update: doc
            .transact()
            .encode_state_as_update_v1(&StateVector::default()),
    }
}

pub(super) fn document(oid: Uuid, blocks: &[Block]) -> NewDoc {
    let doc = Doc::new();
    let content = doc.get_or_insert_xml_fragment("content");
    markdown::write_blocks(&mut doc.transact_mut(), &content, 0, blocks);
    finish(oid, "document", &doc)
}

/// A database's doc, its rows' docs, and each row's (title, id).
type FromCsv = (NewDoc, Vec<NewDoc>, Vec<(String, Uuid)>);

/// A database's doc and its rows' docs from its CSV. Returns them, the rows
/// made, and each row's id by its title.
fn database_from_csv(
    oid: Uuid,
    name: &str,
    text: &str,
    people: &HashMap<String, (String, String)>,
    user: &str,
    now: f64,
) -> ApiResult<FromCsv> {
    let mut table = csv::parse_csv(text);
    if table.is_empty() {
        table.push(vec!["Name".into()]);
    }
    let header = table.remove(0);
    if table.len() > MAX_ROWS {
        return Err(bad_export(format!(
            "\"{name}\" has more than {MAX_ROWS} rows."
        )));
    }
    let doc = Doc::new();
    let maps = database::database_maps(&doc);
    let mut columns: Vec<Option<(String, &'static str)>> = Vec::new();
    {
        let mut txn = doc.transact_mut();
        let title = csv::unguard(header.first().map_or("", String::as_str))
            .trim()
            .to_owned();
        database::init_database(
            &mut txn,
            &maps,
            if title.is_empty() { "Name" } else { &title },
        );
        columns.push(None); // the title: read from the schema below
        for (i, raw) in header.iter().enumerate().skip(1) {
            let field_name: String = csv::unguard(raw).trim().chars().take(200).collect();
            if field_name.is_empty() {
                columns.push(None);
                continue;
            }
            let values: Vec<&str> = table
                .iter()
                .map(|r| r.get(i).map_or("", String::as_str))
                .collect();
            let kind = csv::infer_field_type(&values);
            // Choices in the order they are met, first spelling kept.
            let mut options: Vec<(String, Option<String>)> = Vec::new();
            let mut seen = HashSet::new();
            if matches!(kind, "select" | "multiSelect") {
                for v in &values {
                    let v = csv::unguard(v).trim();
                    let items = if kind == "select" {
                        vec![v.to_owned()]
                    } else {
                        csv::split_list(v)
                    };
                    for item in items.into_iter().filter(|s| !s.is_empty()) {
                        if seen.insert(item.to_lowercase()) {
                            options.push((item, None));
                        }
                    }
                }
            }
            let id = database::add_field(
                &mut txn,
                &maps,
                &NewField {
                    name: field_name,
                    kind: kind.into(),
                    options,
                    ..NewField::default()
                },
            );
            columns.push(Some((id, kind)));
        }
    }
    let schema = database::read_database(&doc.transact());
    let title_id = schema
        .fields
        .values()
        .find(|f| f.primary)
        .map(|f| f.id.clone())
        .unwrap_or_default();
    let option_by_name = |field: &str, name: &str| -> Option<String> {
        schema.fields.get(field).and_then(|f| {
            f.options
                .iter()
                .find(|o| o.name.eq_ignore_ascii_case(name))
                .map(|o| o.id.clone())
        })
    };

    let mut rows = Vec::new();
    let mut made = Vec::new();
    for record in &table {
        let mut cells = Map::new();
        let cell = |i: usize| {
            csv::unguard(record.get(i).map_or("", String::as_str))
                .trim()
                .to_owned()
        };
        let title = cell(0);
        if !title.is_empty() {
            cells.insert(title_id.clone(), Value::String(title.clone()));
        }
        for (i, column) in columns.iter().enumerate().skip(1) {
            let Some((field, kind)) = column else {
                continue;
            };
            let text = cell(i);
            if text.is_empty() {
                continue;
            }
            let value = match *kind {
                "number" => csv::csv_number(&text).map_or(Value::String(text), Value::from),
                "checkbox" if csv::csv_bool(&text) => Value::Bool(true),
                "checkbox" => continue,
                "date" => match csv::csv_date(&text) {
                    Some(d) => Value::String(d),
                    None => continue,
                },
                "select" => match option_by_name(field, &text) {
                    Some(o) => Value::String(o),
                    None => continue,
                },
                "multiSelect" => {
                    let mut ids: Vec<Value> = Vec::new();
                    for item in csv::split_list(&text) {
                        if let Some(o) = option_by_name(field, &item)
                            && !ids.contains(&Value::String(o.clone()))
                        {
                            ids.push(Value::String(o));
                        }
                    }
                    Value::Array(ids)
                }
                _ => Value::String(text),
            };
            cells.insert(field.clone(), value);
        }
        if cells.is_empty() {
            continue;
        }
        let values = cells_input(&schema, &cells, people)?;
        let row = Uuid::new_v4();
        let row_doc = Doc::new();
        {
            let (c, m) = (
                row_doc.get_or_insert_map("cells"),
                row_doc.get_or_insert_map("meta"),
            );
            database::set_cells(&mut row_doc.transact_mut(), &c, &m, &values, user, now);
        }
        rows.push(finish(row, "row", &row_doc));
        made.push((title, row));
    }
    let ids: Vec<String> = made.iter().map(|(_, r)| r.to_string()).collect();
    database::add_rows(&mut doc.transact_mut(), &maps, &ids, user, now);
    Ok((finish(oid, "database", &doc), rows, made))
}

/// Where an import goes: under `parent_id` (a page, not a database), or at the
/// top of the workspace's or the caller's private pages. The caller must be
/// able to edit there.
pub(super) fn import_target(
    folders: &Folders,
    q: &ImportQuery,
    user: Uuid,
) -> ApiResult<(String, Place)> {
    let (parent, place) = match q.parent_id {
        Some(p) => {
            let (_, place, meta) = folders.live(p)?;
            if meta.kind == "database" {
                return Err(ApiError::bad_request(
                    "bad_parent",
                    "Import under a page, not a database.",
                ));
            }
            (p.to_string(), place)
        }
        None if q.private => {
            let place = Place::Private(user);
            (folders.root_of(place), place)
        }
        None => (folders.root_of(Place::Shared), Place::Shared),
    };
    crate::access::require(Some(folders.level(place)), crate::access::AccessLevel::Edit)?;
    Ok((parent, place))
}

/// Make an import's docs, then add its pages to the folder doc: `entries`
/// are (id, parent, name, kind), parents before their children.
pub(super) async fn add_imported(
    store: &Store<'_>,
    folders: &Folders,
    place: Place,
    docs: Vec<NewDoc>,
    entries: &[(Uuid, String, String, &'static str)],
    user: &str,
    now: f64,
) -> ApiResult<()> {
    store.create(docs, place).await?;
    let folder_oid = match place {
        Place::Private(_) => ensure_private_folder(store, folders).await?,
        _ => folders.folder_oid(place),
    };
    store
        .edit(folder_oid, |doc| {
            let f = folder::folder_maps(doc);
            let mut txn = doc.transact_mut();
            for (id, under, name, kind) in entries {
                let name: String = name.chars().take(500).collect();
                folder::add_page(
                    &mut txn,
                    &f,
                    &NewPage {
                        id: &id.to_string(),
                        parent: under,
                        name: &name,
                        kind,
                        icon: "",
                        after: None,
                    },
                    user,
                    now,
                );
            }
            Ok(())
        })
        .await?;
    Ok(())
}

#[utoipa::path(
    post,
    path = "/api/v1/workspaces/{workspace}/import/notion",
    tag = "pages",
    params(("workspace" = Uuid, Path), ImportQuery),
    request_body(content = Vec<u8>, content_type = "application/zip", description = "A Notion export, \"Markdown & CSV\" (up to 256 MB)"),
    responses((status = 201, body = Imported), (status = 400, body = ErrorBody), (status = 413, body = ErrorBody)),
    security(("token" = []))
)]
/// Import a Notion export: its pages with their pictures and the links
/// between them, and its databases with their rows and the rows' pages.
pub async fn import(
    State(state): State<AppState>,
    caller: Caller,
    Path(workspace): Path<Uuid>,
    Query(q): Query<ImportQuery>,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<Imported>)> {
    caller.check_write(&state, workspace).await?;
    if body.len() > MAX_EXPORT {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "too_large",
            "Exports up to 256 MB can be imported.",
        ));
    }
    let store = Store {
        state: &state,
        workspace,
        user: caller.user,
    };
    let folders = Folders::load(&store).await?;
    let (parent, place) = import_target(&folders, &q, caller.user)?;

    // Read the export (off the async threads) and plan.
    let (mut export, texts) = tokio::task::spawn_blocking(move || {
        let mut export = Export::open(body)?;
        let texts = export.texts()?;
        Ok::<_, ApiError>((export, texts))
    })
    .await
    .map_err(ApiError::internal)??;
    let plan = plan_notion(&texts);
    drop(texts);
    if plan.is_empty() {
        return Err(bad_export(
            "The export has no pages: export from Notion as \"Markdown & CSV\".",
        ));
    }
    if plan.len() > MAX_PAGES {
        return Err(bad_export(format!(
            "The export has more than {MAX_PAGES} pages."
        )));
    }
    let ids: HashMap<String, Uuid> = plan
        .iter()
        .map(|p| (p.path.clone(), Uuid::new_v4()))
        .collect();
    let mut children: HashMap<String, HashSet<String>> = HashMap::new();
    for p in &plan {
        if let Some(parent) = &p.parent {
            children
                .entry(parent.clone())
                .or_default()
                .insert(ids[&p.path].to_string());
        }
    }
    let files: HashSet<String> = export.files.keys().cloned().collect();
    let exists = |path: &str| PICTURE.contains(&ext(path).as_str()) && files.contains(path);

    // Every page's Markdown with links rewritten, and the pictures they show.
    let mut pictures: Vec<String> = Vec::new();
    let mut rewrite = |from: &str, md: &str| -> String {
        let mut mine = Vec::new();
        let out = rewrite_links(from, md, &ids, &exists, &mut mine);
        // Number pictures across the whole import.
        let link = re(r"\]\(notion-file:(\d+)\)");
        link.replace_all(&out, |c: &regex::Captures| {
            let path = &mine[c[1].parse::<usize>().unwrap_or(0)];
            let n = match pictures.iter().position(|p| p == path) {
                Some(n) => n,
                None => {
                    pictures.push(path.clone());
                    pictures.len() - 1
                }
            };
            format!("](notion-file:{n})")
        })
        .into_owned()
    };
    struct Prepared {
        page: NotionPage,
        markdown: String,
        rows: HashMap<String, String>,
    }
    let prepared: Vec<Prepared> = plan
        .into_iter()
        .map(|page| {
            let markdown = rewrite(&page.path, &page.markdown);
            let row_path = format!("{}/row.md", without_all(stem(&page.path)));
            let rows = page
                .rows
                .iter()
                .map(|(k, v)| (k.clone(), rewrite(&row_path, v)))
                .collect();
            Prepared {
                page,
                markdown,
                rows,
            }
        })
        .collect();

    // Store the pictures.
    let picture_paths = pictures.clone();
    let (_, bytes) = tokio::task::spawn_blocking(move || {
        let max = 64 * 1024 * 1024;
        let bytes: Vec<Option<Vec<u8>>> = picture_paths
            .iter()
            .map(|p| export.read(p, max).ok())
            .collect();
        (export, bytes)
    })
    .await
    .map_err(ApiError::internal)?;
    let mut sources: Vec<Option<String>> = Vec::new();
    for (path, b) in pictures.iter().zip(bytes) {
        sources.push(match b {
            Some(b) => {
                crate::files::store_picture(&state, workspace, caller.user, b.into(), base_of(path))
                    .await?
            }
            None => None,
        });
    }
    let mut missing = 0;
    let mut to_blocks = |md: &str, kids: &HashSet<String>| -> Vec<Block> {
        let blocks = child_blocks(markdown::markdown_blocks(md, &["page"]), kids);
        let mut out = Vec::with_capacity(blocks.len());
        for mut b in blocks {
            let src = attr(&b, "src");
            let n = src
                .as_deref()
                .and_then(|s| s.strip_prefix("notion-file:"))
                .and_then(|n| n.parse::<usize>().ok());
            match (b.kind.as_str(), n) {
                ("image", Some(n)) => match sources.get(n).cloned().flatten() {
                    Some(stored) => {
                        for (k, v) in &mut b.attrs {
                            if k == "src" {
                                *v = stored.as_str().into();
                            }
                        }
                        out.push(b);
                    }
                    None => {
                        missing += 1;
                        let alt = attr(&b, "alt").unwrap_or_default();
                        if !alt.is_empty() {
                            out.extend(markdown::markdown_blocks(&format!("[{alt}]"), &[]));
                        }
                    }
                },
                _ => out.push(b),
            }
        }
        out
    };

    // The docs, and the folder's new pages.
    let people = people(&state, workspace).await?;
    let user = caller.user.to_string();
    let now = now_ms();
    let mut docs = Vec::new();
    let mut entries: Vec<(Uuid, String, String, &'static str)> = Vec::new();
    let mut result = Imported {
        first_id: None,
        pages: 0,
        databases: 0,
        rows: 0,
        missing_pictures: 0,
    };
    let none = HashSet::new();
    for Prepared {
        page,
        markdown,
        rows,
    } in &prepared
    {
        let id = ids[&page.path];
        let under = match &page.parent {
            Some(p) => ids[p].to_string(),
            None => {
                result.first_id.get_or_insert(id);
                parent.clone()
            }
        };
        match page.kind {
            Kind::Document => {
                let blocks = to_blocks(markdown, children.get(&page.path).unwrap_or(&none));
                docs.push(document(id, &blocks));
                entries.push((id, under, page.name.clone(), "document"));
                result.pages += 1;
            }
            Kind::Database => {
                let (db, row_docs, made) =
                    database_from_csv(id, &page.name, &page.csv, &people, &user, now)?;
                docs.push(db);
                result.rows += row_docs.len();
                docs.extend(row_docs);
                // Rows' pages, matched by the row's title.
                for (title, row) in made {
                    if let Some(body) = rows.get(&title).filter(|b| !b.trim().is_empty()) {
                        let blocks = to_blocks(body, &none);
                        docs.push(document(Uuid::new_v5(&row, b"body"), &blocks));
                    }
                }
                entries.push((id, under, page.name.clone(), "database"));
                result.databases += 1;
            }
        }
    }
    result.missing_pictures = missing;

    add_imported(&store, &folders, place, docs, &entries, &user, now).await?;
    crate::audit::record(
        &state,
        workspace,
        Some(caller.user),
        "workspace.imported",
        serde_json::json!({
            "source": "notion",
            "pages": result.pages,
            "databases": result.databases,
            "rows": result.rows,
        }),
    )
    .await;
    Ok((StatusCode::CREATED, Json(result)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(files: &[(&str, &str)]) -> BTreeMap<String, String> {
        files
            .iter()
            .map(|(p, t)| ((*p).to_owned(), (*t).to_owned()))
            .collect()
    }

    const ID: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn names_drop_notions_ids() {
        assert_eq!(notion_name(&format!("a/Trip plans {ID}.md")), "Trip plans");
        assert_eq!(notion_name(&format!("Tasks {ID}_all.csv")), "Tasks");
        assert_eq!(notion_name(&format!("{ID}.md")), ID);
        assert_eq!(notion_name(" .md"), "Untitled");
    }

    #[test]
    fn resolves_relative_links() {
        assert_eq!(
            resolve_path("A/B.md", "C%20d/E.md").as_deref(),
            Some("A/C d/E.md")
        );
        assert_eq!(
            resolve_path("A/B.md", "../X.md#top").as_deref(),
            Some("X.md")
        );
        assert_eq!(resolve_path("A/B.md", "https://x.com/a"), None);
        assert_eq!(resolve_path("A/B.md", "#here"), None);
        assert_eq!(resolve_path("A/B.md", "mailto:a@b.c"), None);
    }

    #[test]
    fn plans_pages_databases_and_rows() {
        let plan = plan_notion(&texts(&[
            (
                &format!("Home {ID}.md"),
                "# Home\n\nWelcome. See [Child](Home%20{ID}/Child%20{ID}.md)\n",
            ),
            (&format!("Home {ID}/Child {ID}.md"), "# Child\n\nHi.\n"),
            (
                &format!("Home {ID}/Tasks {ID}.csv"),
                "Name,Status\nShip,Done\n",
            ),
            (
                &format!("Home {ID}/Tasks {ID}_all.csv"),
                "Name,Status\nShip,Done\nPlan,Open\n",
            ),
            (
                &format!("Home {ID}/Tasks {ID}/Ship {ID}.md"),
                "# Ship\n\nStatus: Done\nOwner: Me\n\nThe body.\n",
            ),
            (
                &format!("Home {ID}/Tasks {ID}/Ship {ID}/Deep {ID}.md"),
                "# Deep\n\nInside a row.\n",
            ),
        ]));
        let got: Vec<(&str, Kind, Option<String>)> = plan
            .iter()
            .map(|p| {
                (
                    p.name.as_str(),
                    p.kind.clone(),
                    p.parent.as_ref().map(|p| notion_name(p)),
                )
            })
            .collect();
        assert_eq!(
            got,
            vec![
                ("Home", Kind::Document, None),
                ("Child", Kind::Document, Some("Home".into())),
                ("Tasks", Kind::Database, Some("Home".into())),
                ("Deep", Kind::Document, Some("Tasks".into())),
            ]
        );
        assert!(
            plan[0].markdown.starts_with("Welcome. See [Child]("),
            "{}",
            plan[0].markdown
        );
        let tasks = &plan[2];
        assert!(tasks.path.ends_with("_all.csv"));
        assert!(tasks.csv.contains("Plan"));
        assert_eq!(tasks.rows["Ship"], "The body.\n");
    }

    #[test]
    fn rewrites_links_to_mentions_and_pictures() {
        let child = Uuid::new_v4();
        let db = Uuid::new_v4();
        let ids = HashMap::from([
            (format!("Home {ID}/Child {ID}.md"), child),
            (format!("Home {ID}/Tasks {ID}_all.csv"), db),
        ]);
        let mut pictures = Vec::new();
        let md = format!(
            "[Child](Child%20{ID}.md) [Tasks](<Tasks {ID}.csv>) [web](https://x.com) ![a pic](pic.png) ![gone](nope.png) ![again](pic.png \"t\")"
        );
        let exists = |p: &str| p == format!("Home {ID}/pic.png");
        let out = rewrite_links(
            &format!("Home {ID}/Page.md"),
            &md,
            &ids,
            &exists,
            &mut pictures,
        );
        assert_eq!(
            out,
            format!(
                "[Child](page:{child}) [Tasks](page:{db}) [web](https://x.com) ![a pic](notion-file:0) ![gone](nope.png) ![again](notion-file:0)"
            )
        );
        assert_eq!(pictures, vec![format!("Home {ID}/pic.png")]);
    }

    #[test]
    fn a_csv_becomes_typed_fields_and_rows() {
        let (db, rows, made) = database_from_csv(
            Uuid::new_v4(),
            "Tasks",
            "Name,Status,Due,Done,Tags,Cost\nShip,Done,\"December 9, 2026\",Yes,\"a, b\",$5\nPlan,Open,2026-01-02,No,a,7\nTest,Done,,No,b,\nLaunch,Open,,No,a,3\n",
            &HashMap::new(),
            "u",
            0.0,
        )
        .unwrap();
        let doc = Doc::new();
        doc.transact_mut()
            .apply_update(
                <yrs::Update as yrs::updates::decoder::Decode>::decode_v1(&db.update).unwrap(),
            )
            .unwrap();
        let schema = database::read_database(&doc.transact());
        let kind = |name: &str| {
            schema
                .fields
                .values()
                .find(|f| f.name == name)
                .map(|f| f.kind.clone())
                .unwrap()
        };
        assert_eq!(kind("Name"), "text");
        assert_eq!(kind("Status"), "select");
        assert_eq!(kind("Due"), "date");
        assert_eq!(kind("Done"), "checkbox");
        assert_eq!(kind("Tags"), "multiSelect");
        assert_eq!(kind("Cost"), "number");
        assert_eq!(rows.len(), 4);
        assert_eq!(schema.rows.len(), 4);
        assert_eq!(
            made.iter().map(|(t, _)| t.as_str()).collect::<Vec<_>>(),
            vec!["Ship", "Plan", "Test", "Launch"]
        );
    }
}
