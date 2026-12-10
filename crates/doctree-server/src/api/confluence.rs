//! Import a Confluence space export (HTML, as a .zip) through the API: its
//! pages in their tree, with their text, pictures, attachments and the links
//! between them.
//!
//! In the export, `index.html` lists the pages under "Available Pages" as
//! nested lists: a page's children are the links of the `<li>`s in the
//! `<ul>`s inside its own `<li>`, in order. Each page is its own HTML file
//! (`Title_<id>.html` or `<id>.html`), its body in `#main-content`; its
//! attachments are under `attachments/<page id>/`. The export has no comments
//! and no page restrictions (the XML export has those).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::LazyLock;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use doctree_collab::markdown::{Block, Inline, Mark};
use dom_query::{Document, NodeRef};
use regex::Regex;
use serde::Serialize;
use utoipa::ToSchema;
use uuid::Uuid;
use yrs::Any;

use super::ErrorBody;
use super::caller::Caller;
use super::notion::{
    Export, ImportQuery, MAX_PAGES, add_imported, bad_export, base_of, document, import_target,
    percent_decode,
};
use super::pages::Folders;
use super::store::{Store, now_ms};
use crate::AppState;
use crate::error::{ApiError, ApiResult};

/// The largest export taken.
pub const MAX_EXPORT: usize = 512 * 1024 * 1024;
/// The most attachments and pictures stored from one export.
const MAX_FILES: usize = 20_000;

static PAGE_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|[_/])(\d+)\.html$").expect("regex"));
static LINKED_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:pageId=|/pages/)(\d+)").expect("regex"));
static BRUSH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"brush:\s*([\w+#-]+)").expect("regex"));
static SPACES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[ \t\r\n\x0c]+").expect("regex"));

// ---- the page tree ------------------------------------------------------------

/// A page of the export, where it goes.
#[derive(Debug, Clone, PartialEq)]
pub struct TreePage {
    /// Its file in the export.
    pub path: String,
    pub title: String,
    /// The file of the page it is under; None: at the top.
    pub parent: Option<String>,
}

/// The folder an export's files are in: where its `index.html` is.
fn base_dir(paths: &[&str]) -> String {
    paths
        .iter()
        .filter(|p| base_of(p) == "index.html")
        .min_by_key(|p| p.matches('/').count())
        .map(|p| p[..p.len() - "index.html".len()].to_owned())
        .unwrap_or_default()
}

/// A page's title from its own HTML: `#title-text` is "Space : Title".
fn title_of_page(html: &str) -> String {
    let doc = Document::from(html);
    let full = doc.select("#title-text").text().trim().to_owned();
    let space = doc.select("#breadcrumbs .first").text().trim().to_owned();
    let title = if !space.is_empty() {
        full.strip_prefix(&format!("{space} : ")).unwrap_or(&full)
    } else {
        full.split_once(" : ").map_or(full.as_str(), |(_, t)| t)
    };
    let title = collapse(title).trim().to_owned();
    if title.is_empty() {
        "Untitled".into()
    } else {
        title
    }
}

/// The export's pages in tree order, from `index.html`'s "Available Pages";
/// pages it does not list go at the top, after it.
pub fn plan_tree(texts: &BTreeMap<String, String>) -> Vec<TreePage> {
    let paths: Vec<&str> = texts.keys().map(String::as_str).collect();
    let base = base_dir(&paths);
    let index = format!("{base}index.html");
    let mut out: Vec<TreePage> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    if let Some(html) = texts.get(&index) {
        let doc = Document::from(html.as_str());
        let heading = doc
            .select("h2")
            .nodes()
            .iter()
            .find(|h| h.text().contains("Available Pages"))
            .cloned();
        // The list follows the heading, or the box it is in.
        let mut list = None;
        let mut at = heading;
        while let Some(node) = at {
            let mut next = node.next_element_sibling();
            while let Some(n) = next {
                if name_of(&n) == "ul" {
                    list = Some(n);
                    break;
                }
                next = n.next_element_sibling();
            }
            if list.is_some() {
                break;
            }
            at = node.parent().filter(|p| name_of(p) != "body");
        }
        if let Some(ul) = list {
            walk_tree(&ul, None, &index, texts, &mut out, &mut seen);
        }
    }
    let mut rest: Vec<&String> = texts
        .keys()
        .filter(|p| p.ends_with(".html") && **p != index && p.starts_with(&base))
        .filter(|p| !seen.contains(*p))
        .filter(|p| !p[base.len()..].contains('/'))
        .collect();
    rest.sort();
    for p in rest {
        out.push(TreePage {
            path: p.clone(),
            title: title_of_page(&texts[p]),
            parent: None,
        });
    }
    out
}

fn walk_tree(
    ul: &NodeRef,
    parent: Option<&str>,
    index: &str,
    texts: &BTreeMap<String, String>,
    out: &mut Vec<TreePage>,
    seen: &mut HashSet<String>,
) {
    for li in ul.element_children() {
        if li.node_name().as_deref() != Some("li") {
            continue;
        }
        let link = li
            .element_children()
            .into_iter()
            .find(|c| c.node_name().as_deref() == Some("a"));
        let me = link.and_then(|a| {
            let href = a.attr("href")?;
            let path = find_file(index, &href, |p| texts.contains_key(p))?;
            if !seen.insert(path.clone()) {
                return None;
            }
            let title = collapse(&a.text()).trim().to_owned();
            let title = if title.is_empty() {
                title_of_page(&texts[&path])
            } else {
                title
            };
            out.push(TreePage {
                path: path.clone(),
                title,
                parent: parent.map(str::to_owned),
            });
            Some(path)
        });
        let under = me.as_deref().or(parent);
        for child in li.element_children() {
            if child.node_name().as_deref() == Some("ul") {
                walk_tree(&child, under, index, texts, out, seen);
            }
        }
    }
}

/// The export file `href` (relative to the file `from`) names, if it is one:
/// as written first (file names may hold `%23`), then percent-decoded.
pub fn find_file(from: &str, href: &str, exists: impl Fn(&str) -> bool) -> Option<String> {
    let href = href.trim();
    if href.is_empty()
        || href.starts_with('#')
        || href.starts_with('/')
        || href.contains("://")
        || href.starts_with("mailto:")
    {
        return None;
    }
    let href = href.split(['#', '?']).next().unwrap_or("");
    let dir = from.rfind('/').map_or("", |i| &from[..=i]);
    let join = |rel: &str| -> Option<String> {
        let mut parts: Vec<&str> = dir.split('/').filter(|s| !s.is_empty()).collect();
        for seg in rel.split('/') {
            match seg {
                "" | "." => {}
                ".." => {
                    parts.pop()?;
                }
                s => parts.push(s),
            }
        }
        Some(parts.join("/"))
    };
    let raw = join(href)?;
    if exists(&raw) {
        return Some(raw);
    }
    let decoded = join(&percent_decode(href)?)?;
    exists(&decoded).then_some(decoded)
}

/// A page's Confluence id, from its file name.
fn confluence_id(path: &str) -> Option<String> {
    PAGE_ID.captures(path).map(|c| c[1].to_owned())
}

// ---- a page's body --------------------------------------------------------------

/// What turning pages into blocks needs to know, and what it found.
pub struct Ctx<'a> {
    /// The page's file.
    pub from: &'a str,
    /// Every page of the export: its file → its new id.
    pub pages: &'a HashMap<String, Uuid>,
    /// Pages by Confluence id.
    pub by_id: &'a HashMap<String, Uuid>,
    /// Every file in the export.
    pub files: &'a HashSet<String>,
    /// The export's folder (where `index.html` is).
    pub base: &'a str,
    /// Files the pages use, in order: `confluence-file:<n>` is the n-th.
    pub used: &'a mut Vec<String>,
    /// For the XML export's storage format: what its references name.
    pub storage: Option<&'a Storage>,
    /// The Confluence id of the page (or comment) read: its attachments.
    pub owner: &'a str,
    /// Inline comment markers met, in order: `ac:ref`s.
    pub markers: Vec<String>,
}

/// What the XML export's storage format refers to.
#[derive(Debug, Default)]
pub struct Storage {
    /// Pages by title: their new id and Confluence id.
    pub titles: HashMap<String, (Uuid, String)>,
    /// Attachments by (Confluence page id, file name): their file in the export.
    pub attachments: HashMap<(String, String), String>,
    /// People's names by user key, account id and user name.
    pub users: HashMap<String, String>,
}

impl Ctx<'_> {
    pub(super) fn file_ref(&mut self, path: String) -> String {
        let n = match self.used.iter().position(|p| *p == path) {
            Some(n) => n,
            None => {
                self.used.push(path);
                self.used.len() - 1
            }
        };
        format!("confluence-file:{n}")
    }

    /// The export file for a picture or attachment address: relative to the
    /// page, or (Data Center) a `/download/attachments/…` address.
    fn attachment(&self, src: &str) -> Option<String> {
        let files = self.files;
        if let Some(p) = find_file(self.from, src, |p| files.contains(p)) {
            return Some(p);
        }
        let at = src.find("attachments/")?;
        let rel = src[at..].split(['?', '#']).next()?;
        let p = format!("{}{rel}", self.base);
        files.contains(&p).then_some(p)
    }

    /// The page a link goes to, if it is in the export.
    fn page_link(&self, a: &NodeRef) -> Option<Uuid> {
        if let Some(id) = a.attr("data-linked-resource-id")
            && a.attr("data-linked-resource-type").as_deref() != Some("attachment")
            && let Some(page) = self.by_id.get(&*id)
        {
            return Some(*page);
        }
        let href = a.attr("href")?;
        let pages = self.pages;
        if let Some(p) = find_file(self.from, &href, |p| pages.contains_key(p)) {
            return pages.get(&p).copied();
        }
        let id = LINKED_ID.captures(&href)?;
        self.by_id.get(&id[1]).copied()
    }
}

fn collapse(s: &str) -> String {
    SPACES.replace_all(s, " ").into_owned()
}

fn name_of(n: &NodeRef) -> String {
    n.node_name()
        .map(|t| t.to_ascii_lowercase())
        .unwrap_or_default()
}

pub(super) fn with_attr(mut b: Block, k: &str, v: impl Into<Any>) -> Block {
    b.attrs.push((k.into(), v.into()));
    b
}

pub(super) fn new_block(kind: &str, indent: u32) -> Block {
    Block {
        kind: kind.into(),
        indent: indent.min(doctree_collab::markdown::MAX_INDENT),
        attrs: Vec::new(),
        inline: Vec::new(),
        code: None,
        rows: None,
    }
}

pub(super) fn text_block(kind: &str, indent: u32, inline: Vec<Inline>) -> Block {
    let mut b = new_block(kind, indent);
    b.inline = inline;
    b
}

/// Elements read as text inside a block.
const INLINE: &[&str] = &[
    "a", "abbr", "b", "big", "br", "cite", "code", "del", "dfn", "em", "font", "i", "img", "ins",
    "kbd", "label", "mark", "q", "s", "samp", "small", "span", "strike", "strong", "sub", "sup",
    "time", "tt", "u", "var",
];
/// Elements with nothing to import.
const SKIP: &[&str] = &[
    "style",
    "script",
    "noscript",
    "colgroup",
    "col",
    "button",
    "input",
    "select",
    "textarea",
    "template",
    "svg",
    "iframe",
    "object",
    "embed",
    "ac:parameter",
    "ac:placeholder",
    "ac:task-id",
    "ac:task-uuid",
    "ac:task-status",
    "ac:adf-attribute",
    "ac:caption",
];

/// Text with its formats, gathered from inline elements.
#[derive(Default)]
struct Inlines {
    out: Vec<Inline>,
    /// Pictures met on the way: they become blocks after this one.
    pictures: Vec<Block>,
}

impl Inlines {
    fn push_text(&mut self, text: &str, marks: &[Mark]) {
        if text.is_empty() {
            return;
        }
        let code = marks.iter().any(|m| m.name == "inlineCode");
        let mut text = if code {
            text.to_owned()
        } else {
            collapse(text)
        };
        // One space between words, across elements.
        if text.starts_with(' ') {
            let after_space = match self.out.last() {
                None => true,
                Some(Inline::Text { text, .. }) => text.ends_with([' ', '\n']),
                Some(_) => false,
            };
            if after_space {
                text.remove(0);
            }
        }
        if text.is_empty() {
            return;
        }
        if let Some(Inline::Text {
            text: last,
            marks: m,
        }) = self.out.last_mut()
            && m.as_slice() == marks
        {
            last.push_str(&text);
            return;
        }
        self.out.push(Inline::Text {
            text,
            marks: marks.to_vec(),
        });
    }

    /// The text, trimmed at both ends.
    fn finish(mut self) -> (Vec<Inline>, Vec<Block>) {
        if let Some(Inline::Text { text, .. }) = self.out.first_mut() {
            *text = text.trim_start().to_owned();
        }
        if let Some(Inline::Text { text, .. }) = self.out.last_mut() {
            *text = text.trim_end().to_owned();
        }
        self.out
            .retain(|i| !matches!(i, Inline::Text { text, .. } if text.is_empty()));
        (self.out, self.pictures)
    }
}

fn with_mark(marks: &[Mark], name: &str, href: Option<String>) -> Vec<Mark> {
    let mut out = marks.to_vec();
    if !out.iter().any(|m| m.name == name) {
        out.push(Mark {
            name: name.into(),
            href,
        });
    }
    out
}

/// An emoticon's emoji: its fallback when that is one, else from its
/// code points (`1f468-200d-1f4bb`), else Confluence's own by name.
fn emoticon(img: &NodeRef) -> String {
    let fallback = img
        .attr("data-emoji-fallback")
        .unwrap_or_default()
        .to_string();
    if !fallback.is_empty() && !fallback.starts_with(':') {
        return fallback;
    }
    let id = img.attr("data-emoji-id").unwrap_or_default();
    let from_points: Option<String> = id
        .split('-')
        .map(|h| u32::from_str_radix(h, 16).ok().and_then(char::from_u32))
        .collect();
    if let Some(e) = from_points.filter(|e| !e.is_empty()) {
        return e;
    }
    let name = img
        .attr("data-emoticon-name")
        .map(|n| n.to_string())
        .unwrap_or_else(|| id.trim_start_matches("atlassian-").replace('_', "-"));
    match name.as_str() {
        "tick" | "check-mark" => "✅",
        "cross" | "cross-mark" => "❌",
        "warning" => "⚠️",
        "information" => "ℹ️",
        "plus" => "➕",
        "minus" => "➖",
        "question" => "❓",
        "light-on" | "light-off" => "💡",
        "yellow-star" | "red-star" | "green-star" | "blue-star" => "⭐",
        "smile" => "🙂",
        "sad" => "🙁",
        "cheeky" => "😛",
        "laugh" => "😀",
        "wink" => "😉",
        "thumbs-up" => "👍",
        "thumbs-down" => "👎",
        "heart" => "❤️",
        "broken-heart" => "💔",
        _ => return fallback,
    }
    .into()
}

/// A picture's block, if it shows one of the export's pictures.
fn picture(img: &NodeRef, indent: u32, ctx: &mut Ctx) -> Option<Block> {
    let src = img.attr("src").unwrap_or_default().to_string();
    let path = ctx.attachment(&src).or_else(|| {
        let full = img.attr("data-image-src")?;
        ctx.attachment(&full)
    })?;
    // Thumbnails stand for the picture: use the picture.
    let path = match path.find("attachments/thumbnails/") {
        Some(at) => {
            let full = format!(
                "{}attachments/{}",
                &path[..at],
                &path[at + "attachments/thumbnails/".len()..]
            );
            if ctx.files.contains(&full) {
                full
            } else {
                path
            }
        }
        None => path,
    };
    let alt = img
        .attr("data-linked-resource-default-alias")
        .or_else(|| img.attr("alt"))
        .map(|a| a.to_string())
        .unwrap_or_default();
    let src = ctx.file_ref(path);
    Some(with_attr(
        with_attr(new_block("image", indent), "src", src),
        "alt",
        alt,
    ))
}

/// Read inline content (text, formats, links, mentions) into `acc`.
fn inline(node: &NodeRef, marks: &[Mark], indent: u32, ctx: &mut Ctx, acc: &mut Inlines) {
    for child in node.children() {
        inline_node(&child, marks, indent, ctx, acc);
    }
}

/// One node read as inline content.
fn inline_node(child: &NodeRef, marks: &[Mark], indent: u32, ctx: &mut Ctx, acc: &mut Inlines) {
    {
        if child.is_text() {
            acc.push_text(&child.text(), marks);
            return;
        }
        if !child.is_element() {
            return;
        }
        let name = name_of(child);
        if SKIP.contains(&name.as_str()) || skipped(child) {
            return;
        }
        let child = *child;
        match name.as_str() {
            "br" => acc.push_text("\n", marks),
            "strong" | "b" => inline(&child, &with_mark(marks, "bold", None), indent, ctx, acc),
            "em" | "i" | "cite" | "dfn" | "var" => {
                inline(&child, &with_mark(marks, "italic", None), indent, ctx, acc)
            }
            "u" | "ins" => inline(
                &child,
                &with_mark(marks, "underline", None),
                indent,
                ctx,
                acc,
            ),
            "s" | "del" | "strike" => {
                inline(&child, &with_mark(marks, "strike", None), indent, ctx, acc)
            }
            "code" | "tt" | "kbd" | "samp" => {
                let text = child.text();
                acc.push_text(&text, &with_mark(marks, "inlineCode", None));
            }
            "img" => {
                if child.has_class("emoticon") {
                    acc.push_text(&emoticon(&child), marks);
                } else if let Some(p) = picture(&child, indent, ctx) {
                    acc.pictures.push(p);
                }
            }
            "a" => {
                let label = collapse(&child.text()).trim().to_owned();
                if child.has_class("confluence-userlink") || child.has_class("user-mention") {
                    // A picture of them alone says nothing.
                    if !label.is_empty() {
                        acc.push_text(&format!(" @{label} "), marks);
                    }
                } else if let Some(page) = ctx.page_link(&child) {
                    acc.out.push(Inline::Mention {
                        kind: "page".into(),
                        id: page.to_string(),
                        label,
                    });
                } else {
                    let href = child.attr("href").unwrap_or_default().to_string();
                    let web = href.starts_with("http://")
                        || href.starts_with("https://")
                        || href.starts_with("mailto:");
                    if ctx.attachment(&href).is_some() {
                        // An attachment: it is listed at the end of the page.
                        inline(&child, marks, indent, ctx, acc);
                    } else if web {
                        inline(
                            &child,
                            &with_mark(marks, "link", Some(href)),
                            indent,
                            ctx,
                            acc,
                        );
                    } else {
                        inline(&child, marks, indent, ctx, acc);
                    }
                }
            }
            "span" if child.has_class("status-macro") => {
                let text = collapse(&child.text()).trim().to_uppercase();
                acc.push_text(&format!(" {text} "), &with_mark(marks, "bold", None));
            }
            "time" if collapse(&child.text()).trim().is_empty() => {
                acc.push_text(&child.attr("datetime").unwrap_or_default(), marks);
            }
            "ac:inline-comment-marker" => {
                let n = ctx.markers.len();
                ctx.markers
                    .push(child.attr("ac:ref").unwrap_or_default().to_string());
                acc.push_text(&format!("{MARK_START}{n}{MARK_SEP}"), marks);
                inline(&child, marks, indent, ctx, acc);
                acc.push_text(&format!("{MARK_END}{n}{MARK_SEP}"), marks);
            }
            n if n.starts_with("ac:") || n.starts_with("ri:") => {
                storage_inline(&child, marks, indent, ctx, acc);
            }
            n if INLINE.contains(&n) => inline(&child, marks, indent, ctx, acc),
            // Blocks inside text (a paragraph in a list item, say): a new line.
            _ => {
                if !acc.out.is_empty() {
                    acc.push_text("\n", marks);
                }
                inline(&child, marks, indent, ctx, acc);
            }
        }
    }
}

/// A node's inline content and the pictures in it.
fn inline_of(node: &NodeRef, indent: u32, ctx: &mut Ctx) -> (Vec<Inline>, Vec<Block>) {
    let mut acc = Inlines::default();
    inline(node, &[], indent, ctx, &mut acc);
    acc.finish()
}

/// The first descendant (or the node itself) with this class.
fn find_class<'a>(node: &NodeRef<'a>, class: &str) -> Option<NodeRef<'a>> {
    if node.has_class(class) {
        return Some(*node);
    }
    node.element_children()
        .iter()
        .find_map(|c| find_class(c, class))
}

/// A paragraph of text (if any), then the pictures in it.
fn paragraph(node: &NodeRef, kind: &str, indent: u32, ctx: &mut Ctx, out: &mut Vec<Block>) {
    let (text, pictures) = inline_of(node, indent, ctx);
    if !text.is_empty() {
        out.push(text_block(kind, indent, text));
    }
    out.extend(pictures);
}

fn heading(level: u32, node: &NodeRef, indent: u32, ctx: &mut Ctx, out: &mut Vec<Block>) {
    let (text, pictures) = inline_of(node, indent, ctx);
    if !text.is_empty() {
        out.push(with_attr(
            text_block("heading", indent, text),
            "level",
            f64::from(level.min(3)),
        ));
    }
    out.extend(pictures);
}

fn code_language(pre: &NodeRef) -> String {
    let params = pre
        .attr("data-syntaxhighlighter-params")
        .unwrap_or_default();
    let lang = BRUSH
        .captures(&params)
        .map(|c| c[1].to_lowercase())
        .unwrap_or_default();
    match lang.as_str() {
        "js" | "jscript" => "javascript".into(),
        "py" => "python".into(),
        "sh" | "shell" => "bash".into(),
        "csharp" | "c#" => "csharp".into(),
        "text" | "plain" | "none" => String::new(),
        _ => lang,
    }
}

fn code(pre: &NodeRef, indent: u32, out: &mut Vec<Block>) {
    let text = pre.text().to_string();
    let text = text.strip_suffix('\n').unwrap_or(&text).to_owned();
    let mut b = with_attr(new_block("code", indent), "language", code_language(pre));
    b.code = Some(text);
    out.push(b);
}

fn list(node: &NodeRef, ordered: bool, indent: u32, ctx: &mut Ctx, out: &mut Vec<Block>) {
    let tasks = node.has_class("inline-task-list");
    for li in node.element_children() {
        if name_of(&li) != "li" {
            // A list inside a list, with no item around it.
            if matches!(name_of(&li).as_str(), "ul" | "ol") {
                list(&li, name_of(&li) == "ol", indent + 1, ctx, out);
            }
            continue;
        }
        // The item's own text: everything but lists and blocks.
        let mut acc = Inlines::default();
        let mut after: Vec<NodeRef> = Vec::new();
        for child in li.children() {
            let name = name_of(&child);
            let block = child.is_element()
                && matches!(
                    name.as_str(),
                    "ul" | "ol"
                        | "pre"
                        | "table"
                        | "blockquote"
                        | "hr"
                        | "h1"
                        | "h2"
                        | "h3"
                        | "h4"
                        | "h5"
                        | "h6"
                )
                || (name == "div" && !child.has_class("content-wrapper"))
                || (name.starts_with("ac:") && !is_storage_inline(&child));
            if block {
                after.push(child);
            } else if child.is_text() {
                acc.push_text(&child.text(), &[]);
            } else if child.is_element() && !SKIP.contains(&name.as_str()) && !skipped(&child) {
                let mut one = Inlines::default();
                inline_single(&child, ctx, indent + 1, &mut one);
                if !acc.out.is_empty() && name == "p" {
                    acc.push_text("\n", &[]);
                }
                acc.out.extend(one.out);
                acc.pictures.extend(one.pictures);
            }
        }
        let (text, pictures) = acc.finish();
        let kind = if tasks {
            "todo"
        } else if ordered {
            "numbered"
        } else {
            "bullet"
        };
        // An item with no text of its own: what is in it takes its place.
        let inner = if text.is_empty() && !tasks {
            indent
        } else {
            let mut item = text_block(kind, indent, text);
            if tasks {
                item = with_attr(item, "checked", li.has_class("checked"));
            }
            out.push(item);
            indent + 1
        };
        for mut p in pictures {
            p.indent = inner.min(doctree_collab::markdown::MAX_INDENT);
            out.push(p);
        }
        for child in after {
            match name_of(&child).as_str() {
                "ul" => list(&child, false, inner, ctx, out),
                "ol" => list(&child, true, inner, ctx, out),
                _ => blocks_of_node(&child, inner, ctx, out),
            }
        }
    }
}

/// One element read as inline content (itself, not only its children).
fn inline_single(node: &NodeRef, ctx: &mut Ctx, indent: u32, acc: &mut Inlines) {
    inline_node(node, &[], indent, ctx, acc);
}

fn table(node: &NodeRef, indent: u32, ctx: &mut Ctx, out: &mut Vec<Block>) {
    let mut rows: Vec<Vec<Vec<Inline>>> = Vec::new();
    let mut header = false;
    let mut pictures = Vec::new();
    let mut trs = Vec::new();
    collect_rows(node, &mut trs);
    for (n, tr) in trs.iter().enumerate() {
        let cells: Vec<NodeRef> = tr
            .element_children()
            .into_iter()
            .filter(|c| matches!(name_of(c).as_str(), "td" | "th"))
            .collect();
        if n == 0 {
            header = !cells.is_empty() && cells.iter().all(|c| name_of(c) == "th");
        }
        let mut row = Vec::new();
        for cell in cells {
            let (text, pics) = inline_of(&cell, indent + 1, ctx);
            pictures.extend(pics);
            row.push(text);
        }
        rows.push(row);
    }
    if rows.is_empty() {
        return;
    }
    let mut b = with_attr(new_block("table", indent), "header", header);
    b.rows = Some(rows);
    out.push(b);
    for mut p in pictures {
        p.indent = indent;
        out.push(p);
    }
}

/// A table's rows, not those of tables inside its cells.
fn collect_rows<'a>(node: &NodeRef<'a>, out: &mut Vec<NodeRef<'a>>) {
    for c in node.element_children() {
        match name_of(&c).as_str() {
            "tr" => out.push(c),
            "thead" | "tbody" | "tfoot" => collect_rows(&c, out),
            _ => {}
        }
    }
}

/// A callout: `title` (or the body's first paragraph) as its text, the rest
/// of the body under it.
fn callout(
    icon: &str,
    title: Option<String>,
    body: Option<NodeRef>,
    indent: u32,
    ctx: &mut Ctx,
    out: &mut Vec<Block>,
) {
    let mut inner = Vec::new();
    if let Some(body) = &body {
        blocks_into(body, indent + 1, ctx, &mut inner);
    }
    let text = match title.filter(|t| !t.trim().is_empty()) {
        Some(t) => vec![Inline::Text {
            text: t.trim().to_owned(),
            marks: vec![Mark {
                name: "bold".into(),
                href: None,
            }],
        }],
        None if inner
            .first()
            .is_some_and(|b| b.kind == "paragraph" && b.indent == indent + 1) =>
        {
            inner.remove(0).inline
        }
        None => Vec::new(),
    };
    out.push(with_attr(text_block("callout", indent, text), "icon", icon));
    out.extend(inner);
}

/// Elements left out: hidden ones, and snapshots of live macros (recent
/// activity) that were true only when the space was exported.
fn skipped(node: &NodeRef) -> bool {
    node.has_class("hidden")
        || node.has_class("recently-updated")
        || node
            .attr("style")
            .is_some_and(|s| s.replace(' ', "").contains("display:none"))
}

/// One block-level element.
fn blocks_of_node(node: &NodeRef, indent: u32, ctx: &mut Ctx, out: &mut Vec<Block>) {
    let name = name_of(node);
    if SKIP.contains(&name.as_str()) || skipped(node) {
        return;
    }
    match name.as_str() {
        "p" => paragraph(node, "paragraph", indent, ctx, out),
        "h1" => heading(1, node, indent, ctx, out),
        "h2" => heading(2, node, indent, ctx, out),
        "h3" | "h4" | "h5" | "h6" => heading(3, node, indent, ctx, out),
        "ul" => list(node, false, indent, ctx, out),
        "ol" => list(node, true, indent, ctx, out),
        "pre" => code(node, indent, out),
        "hr" => out.push(new_block("divider", indent)),
        "table" => table(node, indent, ctx, out),
        "blockquote" => {
            let (text, pictures) = inline_of(node, indent, ctx);
            if !text.is_empty() {
                out.push(text_block("quote", indent, text));
            }
            out.extend(pictures);
        }
        "img" => {
            if let Some(p) = picture(node, indent, ctx) {
                out.push(p);
            }
        }
        "div" | "section" | "article" | "main" | "aside" | "center" | "figure" | "dl"
        | "details" | "nav" | "header" | "footer" => {
            if node.has_class("toc-macro")
                || node.attr("class").is_some_and(|c| c.contains("toc-macro"))
            {
                out.push(with_attr(new_block("embed", indent), "kind", "toc"));
            } else if node.has_class("code") && node.has_class("panel") {
                if let Some(pre) = node.find(&["pre"]).into_iter().next() {
                    code(&pre, indent, out);
                }
            } else if node.has_class("confluence-information-macro") {
                let class = node.attr("class").unwrap_or_default();
                let icon = if class.contains("-warning") {
                    "⚠️"
                } else if class.contains("-note") {
                    "📝"
                } else if class.contains("-tip") {
                    "✅"
                } else {
                    "ℹ️"
                };
                let title = node
                    .element_children()
                    .into_iter()
                    .find(|c| c.has_class("title"))
                    .map(|t| collapse(&t.text()));
                let body = find_class(node, "confluence-information-macro-body");
                callout(icon, title, body, indent, ctx, out);
            } else if node.has_class("expand-container") {
                let title = find_class(node, "expand-control-text")
                    .map(|t| collapse(&t.text()).trim().to_owned())
                    .unwrap_or_default();
                out.push(with_attr(
                    text_block(
                        "toggle",
                        indent,
                        vec![Inline::Text {
                            text: if title.is_empty() {
                                "Details".into()
                            } else {
                                title
                            },
                            marks: Vec::new(),
                        }],
                    ),
                    "open",
                    false,
                ));
                if let Some(body) = find_class(node, "expand-content") {
                    blocks_into(&body, indent + 1, ctx, out);
                }
            } else if node.has_class("panel") {
                let title = find_class(node, "panelHeader").map(|t| collapse(&t.text()));
                let body = find_class(node, "panelContent");
                callout("📌", title, body, indent, ctx, out);
            } else {
                blocks_into(node, indent, ctx, out);
            }
        }
        "dt" | "dd" | "li" | "figcaption" | "summary" | "caption" | "address" => {
            paragraph(node, "paragraph", indent, ctx, out)
        }
        n if n.starts_with("ac:") => storage_block(node, indent, ctx, out),
        // Text where a block belongs.
        _ => paragraph(node, "paragraph", indent, ctx, out),
    }
}

/// Every block inside `node`: loose text and inline elements between blocks
/// become paragraphs.
fn blocks_into(node: &NodeRef, indent: u32, ctx: &mut Ctx, out: &mut Vec<Block>) {
    let mut loose = Inlines::default();
    let flush = |loose: &mut Inlines, out: &mut Vec<Block>| {
        let (text, pictures) = std::mem::take(loose).finish();
        if !text.is_empty() {
            out.push(text_block("paragraph", indent, text));
        }
        out.extend(pictures);
    };
    for child in node.children() {
        if child.is_text() {
            loose.push_text(&child.text(), &[]);
            continue;
        }
        if !child.is_element() {
            continue;
        }
        let name = name_of(&child);
        // A picture on its own is a block; text formats stay in the paragraph.
        if (INLINE.contains(&name.as_str()) || is_storage_inline(&child))
            && !(name == "span" && child.has_class("confluence-embedded-file-wrapper"))
        {
            inline_single(&child, ctx, indent, &mut loose);
            continue;
        }
        flush(&mut loose, out);
        if name == "span" {
            // A picture's wrapper.
            let (_, pictures) = inline_of(&child, indent, ctx);
            out.extend(pictures);
        } else {
            blocks_of_node(&child, indent, ctx, out);
        }
    }
    flush(&mut loose, out);
}

/// A page's blocks: its `#main-content`, then its attachments that the text
/// does not show (as files).
pub fn page_blocks(html: &str, ctx: &mut Ctx) -> Vec<Block> {
    let doc = Document::from(html);
    let mut out = Vec::new();
    let main = doc.select("#main-content");
    let body = main.nodes().first().cloned().or_else(|| doc.body());
    if let Some(body) = body {
        blocks_into(&body, 0, ctx, &mut out);
    }
    // The attachments listed under the page.
    let shown: HashSet<String> = ctx.used.iter().cloned().collect();
    let mut files: Vec<(String, String)> = Vec::new();
    for a in doc.select("a[href]").nodes() {
        if a.ancestors(None)
            .iter()
            .any(|p| p.id_attr().as_deref() == Some("main-content"))
        {
            continue;
        }
        let href = a.attr("href").unwrap_or_default().to_string();
        if !href.contains("attachments/") {
            continue;
        }
        let Some(path) = ctx.attachment(&href) else {
            continue;
        };
        if shown.contains(&path) || files.iter().any(|(p, _)| *p == path) {
            continue;
        }
        let name = collapse(&a.text()).trim().to_owned();
        let name = if name.is_empty() {
            base_of(&path).to_owned()
        } else {
            name
        };
        files.push((path, name));
    }
    for (path, name) in files {
        let src = ctx.file_ref(path);
        out.push(with_attr(
            with_attr(new_block("file", 0), "src", src),
            "name",
            name,
        ));
    }
    if out.is_empty() {
        out.push(new_block("paragraph", 0));
    }
    out
}

// ---- the storage format (XML exports) ---------------------------------------
//
// The XML export keeps each page's body in Confluence's storage format: XHTML
// with `ac:` elements for macros, pictures, links and tasks, and `ri:`
// elements for what they refer to. It is read as HTML (the `ac:` elements
// keep their names) by the same code as the HTML export.

/// Inline comment markers in text, until the blocks are written: a start
/// (`MARK_START n MARK_SEP`) and an end (`MARK_END n MARK_SEP`), n the marker's
/// place in `Ctx::markers`. Private-use characters, which pages do not hold.
const MARK_START: char = '\u{F8F0}';
const MARK_END: char = '\u{F8F1}';
const MARK_SEP: char = '\u{F8F2}';

static CDATA: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)<!\[CDATA\[(.*?)\]\]\s?>").expect("regex"));
static SELF_CLOSING: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<([A-Za-z][\w:.-]*)((?:\s[^<>]*?)?)\s*/>").expect("regex"));
const VOID: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track",
    "wbr",
];

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Storage format made fit for an HTML parser: CDATA as text (code), and
/// elements written `<x/>` closed (an HTML parser would leave them open).
pub fn storage_html(body: &str) -> String {
    let body = CDATA.replace_all(body, |c: &regex::Captures| escape_html(&c[1]));
    SELF_CLOSING
        .replace_all(&body, |c: &regex::Captures| {
            let name = &c[1];
            if VOID.contains(&name.to_ascii_lowercase().as_str()) {
                format!("<{name}{}>", &c[2])
            } else {
                format!("<{name}{}></{name}>", &c[2])
            }
        })
        .into_owned()
}

/// A page's (or comment's) blocks from its storage format body.
pub fn storage_blocks(body: &str, ctx: &mut Ctx) -> Vec<Block> {
    let html = format!(
        "<html><body><div id=\"main-content\">{}</div></body></html>",
        storage_html(body)
    );
    let doc = Document::from(html.as_str());
    let mut out = Vec::new();
    if let Some(main) = doc.select("#main-content").nodes().first() {
        blocks_into(main, 0, ctx, &mut out);
    }
    out
}

fn macro_name(node: &NodeRef) -> String {
    node.attr("ac:name")
        .map(|n| n.to_lowercase())
        .unwrap_or_default()
}

/// A macro's parameter.
fn param(node: &NodeRef, name: &str) -> Option<String> {
    node.element_children()
        .into_iter()
        .find(|c| {
            name_of(c) == "ac:parameter"
                && c.attr("ac:name")
                    .is_some_and(|n| n.eq_ignore_ascii_case(name))
        })
        .map(|c| collapse(&c.text()).trim().to_owned())
        .filter(|t| !t.is_empty())
}

/// The first element with this name: a child, else further down.
fn child_named<'a>(node: &NodeRef<'a>, name: &str) -> Option<NodeRef<'a>> {
    let kids = node.element_children();
    if let Some(c) = kids.iter().find(|c| name_of(c) == name) {
        return Some(*c);
    }
    kids.iter().find_map(|c| child_named(c, name))
}

/// Macros that are part of a line of text.
const INLINE_MACROS: &[&str] = &["status", "jira", "anchor", "emoticon", "mention", "date"];
/// Macros that showed what was true when the page was viewed, or the space's
/// structure (the tree has that): nothing to import.
const LIVE_MACROS: &[&str] = &[
    "children",
    "recently-updated",
    "contributors",
    "contributors-summary",
    "pagetree",
    "pagetreesearch",
    "livesearch",
    "attachments",
    "create-from-template",
    "content-by-label",
    "blog-posts",
    "popular-labels",
    "listlabels",
    "related-labels",
    "tasks-report-macro",
    "page-index",
    "recently-updated-dashboard",
    "space-details",
    "spaces",
    "network",
    "profile",
    "include",
    "excerpt-include",
    "createbutton",
];

fn is_storage_inline(node: &NodeRef) -> bool {
    match name_of(node).as_str() {
        "ac:link"
        | "ac:emoticon"
        | "ac:inline-comment-marker"
        | "ac:image"
        | "ri:user"
        | "ac:parameter"
        | "ac:placeholder" => true,
        "ac:structured-macro" | "ac:macro" => INLINE_MACROS.contains(&macro_name(node).as_str()),
        _ => false,
    }
}

/// A person's name from an `ri:user`.
fn user_name(user: &NodeRef, ctx: &Ctx) -> String {
    let users = ctx.storage.map(|s| &s.users);
    ["ri:userkey", "ri:account-id", "ri:username"]
        .iter()
        .filter_map(|a| user.attr(a))
        .find_map(|k| users.and_then(|u| u.get(&*k)).cloned())
        .or_else(|| user.attr("ri:username").map(|u| u.to_string()))
        .unwrap_or_else(|| "someone".into())
}

/// The export file of an attachment named in `ri:attachment` (on this page,
/// or on the page its `ri:page` names).
fn storage_attachment(att: &NodeRef, ctx: &Ctx) -> Option<String> {
    let storage = ctx.storage?;
    let file = att.attr("ri:filename")?.to_string();
    let owner = match att
        .element_children()
        .into_iter()
        .find(|c| name_of(c) == "ri:page")
    {
        Some(page) => {
            let title = page.attr("ri:content-title")?;
            storage.titles.get(&*title)?.1.clone()
        }
        None => ctx.owner.to_owned(),
    };
    storage.attachments.get(&(owner, file)).cloned()
}

fn storage_picture(img: &NodeRef, indent: u32, ctx: &mut Ctx) -> Option<Block> {
    let alt = img
        .attr("ac:alt")
        .or_else(|| img.attr("ac:title"))
        .unwrap_or_default()
        .to_string();
    if let Some(att) = child_named(img, "ri:attachment") {
        let path = storage_attachment(&att, ctx)?;
        let src = ctx.file_ref(path);
        return Some(with_attr(
            with_attr(new_block("image", indent), "src", src),
            "alt",
            alt,
        ));
    }
    let url = child_named(img, "ri:url")?.attr("ri:value")?.to_string();
    (url.starts_with("https://") || url.starts_with("http://")).then(|| {
        with_attr(
            with_attr(new_block("image", indent), "src", url),
            "alt",
            alt,
        )
    })
}

fn storage_inline(node: &NodeRef, marks: &[Mark], indent: u32, ctx: &mut Ctx, acc: &mut Inlines) {
    match name_of(node).as_str() {
        "ac:link" => {
            let label_node = child_named(node, "ac:link-body")
                .or_else(|| child_named(node, "ac:plain-text-link-body"));
            let label = label_node
                .as_ref()
                .map(|l| collapse(&l.text()).trim().to_owned())
                .unwrap_or_default();
            let target = node
                .element_children()
                .into_iter()
                .find(|c| name_of(c).starts_with("ri:"));
            match target.as_ref().map(|t| (name_of(t), t)) {
                Some((kind, t)) if kind == "ri:page" || kind == "ri:blog-post" => {
                    let title = t.attr("ri:content-title").unwrap_or_default().to_string();
                    let found = ctx
                        .storage
                        .and_then(|s| s.titles.get(&title))
                        .map(|(id, _)| *id);
                    match found {
                        Some(id) => acc.out.push(Inline::Mention {
                            kind: "page".into(),
                            id: id.to_string(),
                            label: if label.is_empty() { title } else { label },
                        }),
                        None => {
                            acc.push_text(if label.is_empty() { &title } else { &label }, marks)
                        }
                    }
                }
                Some((kind, t)) if kind == "ri:user" => {
                    let name = user_name(t, ctx);
                    acc.push_text(&format!(" @{name} "), marks);
                }
                Some((kind, t)) if kind == "ri:url" => {
                    let href = t.attr("ri:value").unwrap_or_default().to_string();
                    let text = if label.is_empty() {
                        href.clone()
                    } else {
                        label
                    };
                    acc.push_text(&text, &with_mark(marks, "link", Some(href)));
                }
                Some((_, t)) => {
                    let text = if label.is_empty() {
                        t.attr("ri:filename").unwrap_or_default().to_string()
                    } else {
                        label
                    };
                    acc.push_text(&text, marks);
                }
                None => {
                    if let Some(l) = label_node {
                        inline(&l, marks, indent, ctx, acc);
                    }
                }
            }
        }
        "ri:user" => {
            let name = user_name(node, ctx);
            acc.push_text(&format!(" @{name} "), marks);
        }
        "ac:emoticon" => {
            let fallback = node
                .attr("ac:emoji-fallback")
                .unwrap_or_default()
                .to_string();
            let e = if !fallback.is_empty() && !fallback.starts_with(':') {
                fallback
            } else {
                let name = node.attr("ac:name").unwrap_or_default().to_string();
                let html = format!(
                    r#"<img class="emoticon" data-emoji-id="{}" data-emoticon-name="{name}" data-emoji-fallback="{fallback}">"#,
                    node.attr("ac:emoji-id").unwrap_or_default()
                );
                emoticon(&Document::from(html.as_str()).select("img").nodes()[0])
            };
            acc.push_text(&e, marks);
        }
        "ac:image" => {
            if let Some(p) = storage_picture(node, indent, ctx) {
                acc.pictures.push(p);
            }
        }
        "ac:structured-macro" | "ac:macro" => match macro_name(node).as_str() {
            "status" => {
                let title = param(node, "title").unwrap_or_default().to_uppercase();
                acc.push_text(&format!(" {title} "), &with_mark(marks, "bold", None));
            }
            "jira" => {
                let key = param(node, "key").unwrap_or_default();
                acc.push_text(&key, marks);
            }
            "anchor" => {}
            _ => {
                if let Some(body) = child_named(node, "ac:rich-text-body")
                    .or_else(|| child_named(node, "ac:plain-text-body"))
                {
                    inline(&body, marks, indent, ctx, acc);
                }
            }
        },
        // Other elements: what they hold.
        _ => inline(node, marks, indent, ctx, acc),
    }
}

fn storage_block(node: &NodeRef, indent: u32, ctx: &mut Ctx, out: &mut Vec<Block>) {
    match name_of(node).as_str() {
        "ac:structured-macro" | "ac:macro" => storage_macro(node, indent, ctx, out),
        "ac:task-list" => {
            for task in node.element_children() {
                if name_of(&task) != "ac:task" {
                    continue;
                }
                let done = child_named(&task, "ac:task-status")
                    .is_some_and(|s| s.text().trim() == "complete");
                let (text, pictures) = match child_named(&task, "ac:task-body") {
                    Some(body) => inline_of(&body, indent + 1, ctx),
                    None => (Vec::new(), Vec::new()),
                };
                out.push(with_attr(text_block("todo", indent, text), "checked", done));
                out.extend(pictures);
            }
        }
        "ac:image" => {
            if let Some(p) = storage_picture(node, indent, ctx) {
                out.push(p);
            }
        }
        "ac:adf-extension" => match child_named(node, "ac:adf-fallback") {
            Some(fallback) => blocks_into(&fallback, indent, ctx, out),
            None => blocks_into(node, indent, ctx, out),
        },
        "ac:adf-node" | "ac:adf-content" | "ac:adf-fallback" | "ac:layout"
        | "ac:layout-section" | "ac:layout-cell" | "ac:rich-text-body" => {
            blocks_into(node, indent, ctx, out)
        }
        "ac:placeholder" | "ac:parameter" => {}
        _ => blocks_into(node, indent, ctx, out),
    }
}

fn storage_macro(node: &NodeRef, indent: u32, ctx: &mut Ctx, out: &mut Vec<Block>) {
    let name = macro_name(node);
    let body = child_named(node, "ac:rich-text-body");
    match name.as_str() {
        "code" | "noformat" | "sql" | "html" | "xml" | "json" => {
            let text = child_named(node, "ac:plain-text-body")
                .map(|b| b.text().to_string())
                .unwrap_or_default();
            let text = text.trim_matches('\n').to_owned();
            let lang = param(node, "language")
                .or_else(|| (name != "code" && name != "noformat").then(|| name.clone()))
                .unwrap_or_default()
                .to_lowercase();
            let pre = Document::from(format!(
                r#"<pre data-syntaxhighlighter-params="brush: {}"></pre>"#,
                escape_html(&lang).replace('"', "")
            ));
            let lang = code_language(&pre.select("pre").nodes()[0]);
            let mut b = with_attr(new_block("code", indent), "language", lang);
            b.code = Some(text);
            out.push(b);
        }
        "info" | "note" | "warning" | "tip" | "panel" => {
            let icon = match name.as_str() {
                "warning" => "⚠️",
                "note" => "📝",
                "tip" => "✅",
                "panel" => "📌",
                _ => "ℹ️",
            };
            callout(icon, param(node, "title"), body, indent, ctx, out);
        }
        "expand" => {
            let title = param(node, "title").unwrap_or_else(|| "Details".into());
            out.push(with_attr(
                text_block(
                    "toggle",
                    indent,
                    vec![Inline::Text {
                        text: title,
                        marks: Vec::new(),
                    }],
                ),
                "open",
                false,
            ));
            if let Some(body) = body {
                blocks_into(&body, indent + 1, ctx, out);
            }
        }
        "toc" | "toc-zone" => out.push(with_attr(new_block("embed", indent), "kind", "toc")),
        "view-file" | "viewpdf" | "viewdoc" | "viewxls" | "viewppt" | "multimedia" => {
            let Some(att) = child_named(node, "ri:attachment") else {
                return;
            };
            let Some(path) = storage_attachment(&att, ctx) else {
                return;
            };
            let name = att.attr("ri:filename").unwrap_or_default().to_string();
            let src = ctx.file_ref(path);
            out.push(with_attr(
                with_attr(new_block("file", indent), "src", src),
                "name",
                name,
            ));
        }
        n if LIVE_MACROS.contains(&n) => {}
        _ => match body {
            Some(body) => blocks_into(&body, indent, ctx, out),
            None => {
                if let Some(text) = child_named(node, "ac:plain-text-body") {
                    let t = text.text().trim().to_owned();
                    if !t.is_empty() {
                        out.push(text_block(
                            "paragraph",
                            indent,
                            vec![Inline::Text {
                                text: t,
                                marks: Vec::new(),
                            }],
                        ));
                    }
                } else if is_storage_inline(node) {
                    paragraph(node, "paragraph", indent, ctx, out);
                }
            }
        },
    }
}

/// Where an inline comment's text is in a page: its block (by index), and
/// the start and end as (child of the block, UTF-16 offset in that child).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Anchor {
    pub block: usize,
    pub start: (u32, u32),
    pub end: (u32, u32),
}

/// Take the comment markers out of the blocks' text; returns where each
/// marker (by its number) starts and ends. Markers in tables, and markers that
/// end in another block, are dropped without a place.
pub fn take_markers(blocks: &mut [Block]) -> HashMap<usize, Anchor> {
    // Text without its markers, and the markers met: (start?, n, UTF-16 offset).
    fn strip(text: &str) -> (String, Vec<(bool, usize, u32)>) {
        let mut out = String::with_capacity(text.len());
        let mut len: u32 = 0;
        let mut marks = Vec::new();
        let mut chars = text.chars();
        while let Some(c) = chars.next() {
            if c == MARK_START || c == MARK_END {
                let n: String = chars.by_ref().take_while(|d| *d != MARK_SEP).collect();
                if let Ok(n) = n.parse() {
                    marks.push((c == MARK_START, n, len));
                }
            } else {
                out.push(c);
                len += c.len_utf16() as u32;
            }
        }
        (out, marks)
    }
    let mut found = HashMap::new();
    for (bi, block) in blocks.iter_mut().enumerate() {
        if let Some(rows) = &mut block.rows {
            for item in rows.iter_mut().flatten().flatten() {
                if let Inline::Text { text, .. } = item {
                    *text = strip(text).0;
                }
            }
        }
        // As the block is written: a run of text items is one child (a Yjs
        // text), and each mention or formula one more.
        let mut starts: HashMap<usize, (u32, u32)> = HashMap::new();
        let mut child: u32 = 0;
        let mut run: u32 = 0;
        let mut in_text = false;
        for item in block.inline.iter_mut() {
            let Inline::Text { text, .. } = item else {
                if in_text {
                    child += 1;
                }
                child += 1;
                in_text = false;
                continue;
            };
            if !in_text {
                in_text = true;
                run = 0;
            }
            let (clean, marks) = strip(text);
            for (start, n, at) in marks {
                let at = (child, run + at);
                if start {
                    starts.insert(n, at);
                } else if let Some(s) = starts.remove(&n) {
                    found.insert(
                        n,
                        Anchor {
                            block: bi,
                            start: s,
                            end: at,
                        },
                    );
                }
            }
            run += clean.encode_utf16().count() as u32;
            *text = clean;
        }
    }
    found
}

// ---- the request --------------------------------------------------------------

#[derive(Debug, Default, Serialize, ToSchema)]
pub struct ConfluenceImported {
    /// The first page made at the top of the import.
    pub first_id: Option<Uuid>,
    pub pages: usize,
    /// Pictures and attachments stored.
    pub files: usize,
    /// Pictures and attachments the pages name that could not be stored
    /// (missing from the export, or too large).
    pub missing_files: usize,
    /// Comments made (XML exports).
    pub comments: usize,
    /// Pages restricted as they were in Confluence (XML exports).
    pub restricted: usize,
    /// People on restricted pages' lists, or who wrote comments, who are not
    /// members of this workspace (by email): invite them, then add them to
    /// the pages' lists. Their comments are the importer's, with their name.
    pub people_not_found: Vec<String>,
}

/// A page ready to make.
pub(super) struct Made {
    pub id: Uuid,
    /// Its parent's new id; None: at the top of the import.
    pub parent: Option<Uuid>,
    pub title: String,
    pub blocks: Vec<Block>,
}

#[utoipa::path(
    post,
    path = "/api/v1/workspaces/{workspace}/import/confluence",
    tag = "pages",
    params(("workspace" = Uuid, Path), ImportQuery),
    request_body(content = Vec<u8>, content_type = "application/zip", description = "A Confluence space export, HTML or XML (up to 512 MB)"),
    responses((status = 201, body = ConfluenceImported), (status = 400, body = ErrorBody), (status = 413, body = ErrorBody)),
    security(("token" = []))
)]
/// Import a Confluence space export (Space settings → Export space → HTML or
/// XML): its pages in their tree, with their pictures, attachments and the
/// links between them; from XML, their comments and restrictions too. Under
/// `parent_id`, or at the top of the workspace (or, with `private=true`, of
/// the caller's private pages).
pub async fn import(
    State(state): State<AppState>,
    caller: Caller,
    Path(workspace): Path<Uuid>,
    Query(q): Query<ImportQuery>,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<ConfluenceImported>)> {
    caller.check_write(&state, workspace).await?;
    if body.len() > MAX_EXPORT {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "too_large",
            "Exports up to 512 MB can be imported.",
        ));
    }
    let store = Store {
        state: &state,
        workspace,
        user: caller.user,
    };
    let folders = Folders::load(&store).await?;
    let (parent, place) = import_target(&folders, &q, caller.user)?;
    let export = tokio::task::spawn_blocking(move || {
        Export::open_zip(
            body,
            "This is not a ZIP file: in Confluence, export the space as HTML or XML.",
        )
    })
    .await
    .map_err(ApiError::internal)??;
    if let Some(entities) = super::confluence_xml::entities_path(&export) {
        let result = super::confluence_xml::import(
            &state, &caller, workspace, &store, &folders, parent, place, export, entities,
        )
        .await?;
        return Ok((StatusCode::CREATED, Json(result)));
    }

    // Read and convert the pages (off the async threads).
    let (export, made, used) = tokio::task::spawn_blocking(move || {
        let mut export = export;
        let texts = export.texts_of(&["html"])?;
        if !texts.keys().any(|p| base_of(p) == "index.html") {
            return Err(bad_export(
                "This is not a Confluence export: it has no index.html or entities.xml. In Confluence, export the space as HTML or XML.",
            ));
        }
        let tree = plan_tree(&texts);
        if tree.is_empty() {
            return Err(bad_export("The export has no pages."));
        }
        if tree.len() > MAX_PAGES {
            return Err(bad_export(format!("The export has more than {MAX_PAGES} pages.")));
        }
        let ids: HashMap<String, Uuid> =
            tree.iter().map(|p| (p.path.clone(), Uuid::new_v4())).collect();
        let by_id: HashMap<String, Uuid> = tree
            .iter()
            .filter_map(|p| Some((confluence_id(&p.path)?, ids[&p.path])))
            .collect();
        let files: HashSet<String> = export.files.keys().cloned().collect();
        let paths: Vec<&str> = files.iter().map(String::as_str).collect();
        let base = base_dir(&paths);
        let mut used: Vec<String> = Vec::new();
        let made: Vec<Made> = tree
            .iter()
            .map(|p| {
                let mut ctx = Ctx {
                    from: &p.path,
                    pages: &ids,
                    by_id: &by_id,
                    files: &files,
                    base: &base,
                    used: &mut used,
                    storage: None,
                    owner: "",
                    markers: Vec::new(),
                };
                Made {
                    id: ids[&p.path],
                    parent: p.parent.as_ref().map(|parent| ids[parent]),
                    title: p.title.clone(),
                    blocks: page_blocks(&texts[&p.path], &mut ctx),
                }
            })
            .collect();
        too_many_files(&used)?;
        Ok::<_, ApiError>((export, made, used))
    })
    .await
    .map_err(ApiError::internal)??;

    let stored = store_files(
        &state,
        workspace,
        caller.user,
        export,
        &used,
        &HashMap::new(),
    )
    .await?;
    let mut result = ConfluenceImported {
        pages: made.len(),
        files: stored.iter().flatten().count(),
        ..Default::default()
    };
    let mut docs = Vec::new();
    let mut entries: Vec<(Uuid, String, String, &'static str)> = Vec::new();
    for page in made {
        let (blocks, missing) = point_blocks(page.blocks, &stored, &used, &HashMap::new());
        result.missing_files += missing;
        docs.push(document(page.id, &blocks));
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
    add_imported(&store, &folders, place, docs, &entries, &user, now_ms()).await?;
    audit_import(&state, workspace, caller.user, &result).await;
    Ok((StatusCode::CREATED, Json(result)))
}

pub(super) fn too_many_files(used: &[String]) -> ApiResult<()> {
    if used.len() > MAX_FILES {
        return Err(bad_export(format!(
            "The pages use more than {MAX_FILES} pictures and attachments."
        )));
    }
    Ok(())
}

pub(super) async fn audit_import(
    state: &AppState,
    workspace: Uuid,
    user: Uuid,
    result: &ConfluenceImported,
) {
    crate::audit::record(
        state,
        workspace,
        Some(user),
        "workspace.imported",
        serde_json::json!({
            "source": "confluence",
            "pages": result.pages,
            "files": result.files,
            "comments": result.comments,
            "restricted": result.restricted,
        }),
    )
    .await;
}

/// A stored file: its `src`, size, and whether it is a picture.
pub(super) type Stored = Option<(String, i64, bool)>;

/// Store the files the pages use, one at a time, as `user`'s uploads, named
/// by `names` (else by their file name). None for each that is missing or
/// too large.
pub(super) async fn store_files(
    state: &AppState,
    workspace: Uuid,
    user: Uuid,
    mut export: Export,
    used: &[String],
    names: &HashMap<String, String>,
) -> ApiResult<Vec<Stored>> {
    let max = state.max_upload_bytes;
    let mut stored = Vec::with_capacity(used.len());
    for path in used {
        let p = path.clone();
        let (back, bytes) = tokio::task::spawn_blocking(move || {
            let bytes = export.read(&p, max).ok();
            (export, bytes)
        })
        .await
        .map_err(ApiError::internal)?;
        export = back;
        let name = names.get(path).map_or(base_of(path), String::as_str);
        stored.push(match bytes {
            Some(b) => crate::files::store_bytes(state, workspace, user, b.into(), name).await?,
            None => None,
        });
    }
    Ok(stored)
}

/// Point blocks at their stored files (`confluence-file:<n>`): a picture that
/// is not one becomes a file block, and blocks whose file is missing go.
/// Returns the blocks and how many files were missing.
pub(super) fn point_blocks(
    blocks: Vec<Block>,
    stored: &[Stored],
    used: &[String],
    names: &HashMap<String, String>,
) -> (Vec<Block>, usize) {
    let mut out = Vec::with_capacity(blocks.len());
    let mut missing = 0;
    for mut b in blocks {
        let n = b
            .attrs
            .iter()
            .find(|(k, _)| k == "src")
            .and_then(|(_, v)| match v {
                Any::String(s) => s.strip_prefix("confluence-file:")?.parse::<usize>().ok(),
                _ => None,
            });
        let Some(n) = n else {
            out.push(b);
            continue;
        };
        match stored.get(n).cloned().flatten() {
            Some((src, size, picture)) => {
                if b.kind == "image" && !picture {
                    let name = names
                        .get(&used[n])
                        .map_or(base_of(&used[n]), String::as_str);
                    b = with_attr(new_block("file", b.indent), "name", name.to_owned());
                }
                b.attrs.retain(|(k, _)| k != "src");
                b.attrs.push(("src".into(), src.into()));
                if b.kind == "file" {
                    b.attrs.retain(|(k, _)| k != "size");
                    b.attrs.push(("size".into(), (size as f64).into()));
                }
                out.push(b);
            }
            None => missing += 1,
        }
    }
    if out.is_empty() {
        out.push(new_block("paragraph", 0));
    }
    (out, missing)
}

#[cfg(test)]
mod tests {
    use super::*;

    const INDEX: &str = r#"<html><body><div id="main-content">
<div class="pageSection"><h2 class="pageSectionTitle">Available Pages:</h2></div>
<ul><li><a href="Home_100.html">Home</a> <img src="images/icons/home.png"/>
  <ul><li><a href="Guide_200.html">Guide</a>
        <ul><li><a href="300.html">Deep  page</a></li></ul></li>
      <li><a href="FAQ_400.html">FAQ</a></li></ul></li></ul>
</div></body></html>"#;

    fn page(title: &str, body: &str) -> String {
        format!(
            r#"<html><head><title>SP : {title}</title></head><body>
<div id="breadcrumbs"><span class="first"><a href="index.html">Space</a></span></div>
<h1 id="title-heading"><span id="title-text">Space : {title}</span></h1>
<div id="main-content" class="wiki-content group">{body}</div>
<div class="pageSection group"><h2 id="attachments">Attachments:</h2>
<div class="greybox"><img src="images/icons/bullet_blue.gif"/>
<a href="attachments/100/9.pdf">spec.pdf</a> (application/pdf)<br/>
<a href="attachments/100/8.png">shot.png</a> (image/png)</div></div>
</body></html>"#
        )
    }

    fn texts(files: &[(&str, String)]) -> BTreeMap<String, String> {
        files
            .iter()
            .map(|(p, t)| (format!("SP/{p}"), t.clone()))
            .collect()
    }

    #[test]
    fn the_tree_comes_from_the_index() {
        let t = texts(&[
            ("index.html", INDEX.into()),
            ("Home_100.html", page("Home", "")),
            ("Guide_200.html", page("Guide", "")),
            ("300.html", page("Deep page", "")),
            ("FAQ_400.html", page("FAQ", "")),
            ("Orphan_500.html", page("Lost & found", "")),
        ]);
        let tree = plan_tree(&t);
        let got: Vec<(&str, &str, Option<&str>)> = tree
            .iter()
            .map(|p| (p.path.as_str(), p.title.as_str(), p.parent.as_deref()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("SP/Home_100.html", "Home", None),
                ("SP/Guide_200.html", "Guide", Some("SP/Home_100.html")),
                ("SP/300.html", "Deep page", Some("SP/Guide_200.html")),
                ("SP/FAQ_400.html", "FAQ", Some("SP/Home_100.html")),
                // Not in the index: at the top, titled from its page.
                ("SP/Orphan_500.html", "Lost & found", None),
            ]
        );
    }

    #[test]
    fn finds_files_relative_to_a_page() {
        let has = |p: &str| p == "SP/attachments/1/2.png" || p == "SP/A b.html";
        assert_eq!(
            find_file("SP/x.html", "attachments/1/2.png?api=v2", has).as_deref(),
            Some("SP/attachments/1/2.png")
        );
        assert_eq!(
            find_file("SP/x.html", "A%20b.html#top", has).as_deref(),
            Some("SP/A b.html")
        );
        assert_eq!(find_file("SP/x.html", "../../etc", has), None);
        assert_eq!(
            find_file("SP/x.html", "https://x.atlassian.net/wiki", has),
            None
        );
    }

    /// The blocks of one page's body, with the page links and files it used.
    fn convert(body: &str, files: &[&str]) -> (Vec<Block>, Vec<String>, Uuid) {
        let other = Uuid::new_v4();
        let pages: HashMap<String, Uuid> = [
            ("SP/Home_100.html".to_owned(), Uuid::new_v4()),
            ("SP/Guide_200.html".to_owned(), other),
        ]
        .into();
        let by_id: HashMap<String, Uuid> = [("200".to_owned(), other)].into();
        let mut all: HashSet<String> = files.iter().map(|f| format!("SP/{f}")).collect();
        all.insert("SP/attachments/100/9.pdf".into());
        all.insert("SP/attachments/100/8.png".into());
        let mut used = Vec::new();
        let mut ctx = Ctx {
            from: "SP/Home_100.html",
            pages: &pages,
            by_id: &by_id,
            files: &all,
            base: "SP/",
            used: &mut used,
            storage: None,
            owner: "",
            markers: Vec::new(),
        };
        let blocks = page_blocks(&page("Home", body), &mut ctx);
        (blocks, used, other)
    }

    fn text(b: &Block) -> String {
        b.inline
            .iter()
            .map(|i| match i {
                Inline::Text { text, .. } => text.clone(),
                Inline::Mention { label, .. } => format!("[{label}]"),
                _ => String::new(),
            })
            .collect()
    }

    fn attr<'a>(b: &'a Block, k: &str) -> Option<&'a Any> {
        b.attrs.iter().find(|(n, _)| n == k).map(|(_, v)| v)
    }

    #[test]
    fn bodies_become_blocks() {
        let body = r#"
<h1>Intro</h1>
<p>Some <strong>bold</strong> and <em>tilted</em> text, <code>x = 1</code>,
   <a href="https://example.com/">a site</a> and
   <a href="Guide_200.html" data-linked-resource-id="200">the guide</a>.</p>
<ul><li>one<ul><li>one.a</li></ul></li><li><p>two</p></li></ul>
<ol><li>first</li></ol>
<ul class="inline-task-list"><li class="checked">done</li><li>todo</li></ul>
<div class="confluence-information-macro confluence-information-macro-warning">
  <p class="title">Careful</p>
  <span class="aui-icon confluence-information-macro-icon"></span>
  <div class="confluence-information-macro-body"><p>Hot surface.</p></div></div>
<div class="code panel pdl"><div class="codeContent panelContent pdl">
  <pre class="syntaxhighlighter-pre" data-syntaxhighlighter-params="brush: py; gutter: false">print(1)
print(2)</pre></div></div>
<div class="expand-container"><div class="expand-control"><span class="expand-control-text">More</span></div>
  <div class="expand-content"><p>Hidden</p></div></div>
<div class="toc-macro client-side-toc-macro"></div>
<div class="table-wrap"><table class="confluenceTable"><tbody>
  <tr><th class="confluenceTh">Name</th><th class="confluenceTh">Age</th></tr>
  <tr><td class="confluenceTd">Ann</td><td class="confluenceTd"><p>40</p></td></tr></tbody></table></div>
<p><span class="confluence-embedded-file-wrapper"><img class="confluence-embedded-image" src="attachments/100/8.png?width=300" alt="shot"/></span></p>
<p>Hi <a class="confluence-userlink user-mention" href="/display/~ann">Ann Lee</a>
 <span class="status-macro aui-lozenge aui-lozenge-success">done</span>
 <img class="emoticon emoticon-smile" data-emoji-fallback="🙂" src="images/icons/emoticons/smile.svg"/></p>
<hr/>
<div class="recently-updated"><ul><li><a class="confluence-userlink" href="/x"><img src="a.jpg"/></a></li></ul></div>
<p class="hidden">secret</p>"#;
        let (blocks, used, guide) = convert(body, &[]);
        let kinds: Vec<&str> = blocks.iter().map(|b| b.kind.as_str()).collect();
        assert_eq!(
            kinds,
            vec![
                "heading",
                "paragraph",
                "bullet",
                "bullet",
                "bullet",
                "numbered",
                "todo",
                "todo",
                "callout",
                "paragraph",
                "code",
                "toggle",
                "paragraph",
                "embed",
                "table",
                "image",
                "paragraph",
                "divider",
                // The attachment the text does not show.
                "file",
            ]
        );
        assert_eq!(text(&blocks[0]), "Intro");
        assert_eq!(
            text(&blocks[1]),
            "Some bold and tilted text, x = 1, a site and [the guide]."
        );
        let mention = blocks[1].inline.iter().find_map(|i| match i {
            Inline::Mention { kind, id, .. } => Some((kind.clone(), id.clone())),
            _ => None,
        });
        assert_eq!(mention, Some(("page".into(), guide.to_string())));
        let link = blocks[1].inline.iter().find_map(|i| match i {
            Inline::Text { marks, .. } => marks.iter().find_map(|m| m.href.clone()),
            _ => None,
        });
        assert_eq!(link.as_deref(), Some("https://example.com/"));
        assert_eq!((blocks[3].indent, text(&blocks[3])), (1, "one.a".into()));
        assert_eq!(text(&blocks[4]), "two");
        assert_eq!(attr(&blocks[6], "checked"), Some(&Any::Bool(true)));
        assert_eq!(attr(&blocks[7], "checked"), Some(&Any::Bool(false)));
        assert_eq!(attr(&blocks[8], "icon"), Some(&Any::from("⚠️")));
        assert_eq!(text(&blocks[8]), "Careful");
        assert_eq!(
            (blocks[9].indent, text(&blocks[9])),
            (1, "Hot surface.".into())
        );
        assert_eq!(blocks[10].code.as_deref(), Some("print(1)\nprint(2)"));
        assert_eq!(attr(&blocks[10], "language"), Some(&Any::from("python")));
        assert_eq!(text(&blocks[11]), "More");
        assert_eq!((blocks[12].indent, text(&blocks[12])), (1, "Hidden".into()));
        assert_eq!(attr(&blocks[13], "kind"), Some(&Any::from("toc")));
        let rows = blocks[14].rows.as_ref().unwrap();
        assert_eq!(attr(&blocks[14], "header"), Some(&Any::Bool(true)));
        assert_eq!(rows.len(), 2);
        assert_eq!(text(&text_block("x", 0, rows[1][1].clone())), "40");
        assert_eq!(
            attr(&blocks[15], "src"),
            Some(&Any::from("confluence-file:0"))
        );
        assert_eq!(text(&blocks[16]), "Hi @Ann Lee DONE 🙂");
        let emoji = |html: &str| {
            let doc = Document::from(html);
            emoticon(&doc.select("img").nodes()[0])
        };
        assert_eq!(
            emoji(
                r#"<img class="emoticon" data-emoji-id="atlassian-check_mark" data-emoji-fallback=":check_mark:" data-emoticon-name="tick">"#
            ),
            "✅"
        );
        assert_eq!(
            emoji(
                r#"<img class="emoticon" data-emoji-id="1f468-200d-1f4bb" data-emoji-fallback=":technologist:">"#
            ),
            "👨‍💻"
        );
        assert_eq!(attr(&blocks[18], "name"), Some(&Any::from("spec.pdf")));
        assert_eq!(
            used,
            vec![
                "SP/attachments/100/8.png".to_owned(),
                "SP/attachments/100/9.pdf".to_owned()
            ]
        );
    }

    #[test]
    fn items_with_no_text_give_way_to_what_is_in_them() {
        let body = "<ul><li><div><ul><li>inner</li></ul></div></li><li>next</li></ul>";
        let (blocks, _, _) = convert(body, &[]);
        let got: Vec<(String, u32, String)> = blocks
            .iter()
            .filter(|b| b.kind != "file")
            .map(|b| (b.kind.clone(), b.indent, text(b)))
            .collect();
        assert_eq!(
            got,
            vec![
                ("bullet".into(), 0, "inner".into()),
                ("bullet".into(), 0, "next".into())
            ]
        );
    }

    #[test]
    fn data_center_picture_addresses_and_thumbnails() {
        let body = r#"<p><img class="confluence-embedded-image confluence-thumbnail"
            src="/confluence/download/thumbnails/100/8.png?version=1"
            data-image-src="/confluence/download/attachments/100/8.png?version=1"/></p>"#;
        let (blocks, used, _) = convert(body, &[]);
        assert_eq!(blocks[0].kind, "image");
        assert_eq!(used[0], "SP/attachments/100/8.png");
    }

    #[test]
    fn storage_format_becomes_blocks() {
        let other = Uuid::new_v4();
        let mut storage = Storage::default();
        storage.titles.insert("Guide".into(), (other, "200".into()));
        storage.attachments.insert(
            ("100".into(), "shot.png".into()),
            "attachments/100/7/1".into(),
        );
        storage.users.insert("k1".into(), "Ann Lee".into());
        let body = r#"<h2>Intro</h2>
<p>See <ac:link><ri:page ri:content-title="Guide" /><ac:plain-text-link-body><![CDATA[the guide]]></ac:plain-text-link-body></ac:link>
and <ac:link><ri:user ri:userkey="k1" /></ac:link> <ac:emoticon ac:name="tick" /> ok.</p>
<ac:structured-macro ac:name="code"><ac:parameter ac:name="language">js</ac:parameter><ac:plain-text-body><![CDATA[if (a < b) {
  go();
}]] ></ac:plain-text-body></ac:structured-macro>
<ac:structured-macro ac:name="warning"><ac:parameter ac:name="title">Hot</ac:parameter><ac:rich-text-body><p>Do not touch.</p></ac:rich-text-body></ac:structured-macro>
<ac:task-list><ac:task><ac:task-id>1</ac:task-id><ac:task-status>complete</ac:task-status><ac:task-body>Done it</ac:task-body></ac:task>
<ac:task><ac:task-id>2</ac:task-id><ac:task-status>incomplete</ac:task-status><ac:task-body>Not yet</ac:task-body></ac:task></ac:task-list>
<p><ac:image ac:alt="a shot"><ri:attachment ri:filename="shot.png" /></ac:image></p>
<ac:structured-macro ac:name="children" />
<p>Line <ac:inline-comment-marker ac:ref="r1">two</ac:inline-comment-marker> and <ac:link><ri:page ri:content-title="Guide" /></ac:link> <ac:inline-comment-marker ac:ref="r2">three</ac:inline-comment-marker></p>"#;
        let empty = HashMap::new();
        let files = HashSet::new();
        let mut used = Vec::new();
        let mut ctx = Ctx {
            from: "",
            pages: &empty,
            by_id: &empty,
            files: &files,
            base: "",
            used: &mut used,
            storage: Some(&storage),
            owner: "100",
            markers: Vec::new(),
        };
        let mut blocks = storage_blocks(body, &mut ctx);
        let markers = ctx.markers.clone();
        let kinds: Vec<&str> = blocks.iter().map(|b| b.kind.as_str()).collect();
        assert_eq!(
            kinds,
            vec![
                "heading",
                "paragraph",
                "code",
                "callout",
                "paragraph",
                "todo",
                "todo",
                "image",
                "paragraph"
            ]
        );
        assert_eq!(text(&blocks[1]), "See [the guide] and @Ann Lee ✅ ok.");
        assert_eq!(blocks[2].code.as_deref(), Some("if (a < b) {\n  go();\n}"));
        assert_eq!(attr(&blocks[2], "language"), Some(&Any::from("javascript")));
        assert_eq!(text(&blocks[3]), "Hot");
        assert_eq!(text(&blocks[4]), "Do not touch.");
        assert_eq!(attr(&blocks[5], "checked"), Some(&Any::Bool(true)));
        assert_eq!(text(&blocks[6]), "Not yet");
        assert_eq!(attr(&blocks[7], "alt"), Some(&Any::from("a shot")));
        assert_eq!(used, vec!["attachments/100/7/1".to_owned()]);
        assert_eq!(markers, vec!["r1".to_owned(), "r2".to_owned()]);
        let anchors = take_markers(&mut blocks);
        assert_eq!(text(&blocks[8]), "Line two and [Guide] three");
        // "Line " is 5 long; the mention is the second child, " three" the third.
        assert_eq!(
            anchors[&0],
            Anchor {
                block: 8,
                start: (0, 5),
                end: (0, 8)
            }
        );
        assert_eq!(
            anchors[&1],
            Anchor {
                block: 8,
                start: (2, 1),
                end: (2, 6)
            }
        );
    }

    #[test]
    fn an_empty_page_has_a_paragraph() {
        let mut used = Vec::new();
        let empty = HashMap::new();
        let mut ctx = Ctx {
            from: "SP/a.html",
            pages: &empty,
            by_id: &empty,
            files: &HashSet::new(),
            base: "SP/",
            used: &mut used,
            storage: None,
            owner: "",
            markers: Vec::new(),
        };
        let blocks = page_blocks("<div id=main-content></div>", &mut ctx);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].kind, "paragraph");
    }
}
