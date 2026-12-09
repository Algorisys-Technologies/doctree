//! Markdown in and out of page docs, as the editor does it
//! (packages/block-editor-core/src/markdown.ts), on the Yjs layout that
//! y-prosemirror gives the editor's document: one XML element per block
//! (attributes are the node's attributes), text formatting as attributes of
//! the text (a mark's attributes, `{}` for most).
//!
//! Blocks are flat with an `indent`; nesting is two spaces per level. Blocks
//! with no Markdown form come back as their nearest kind (a toggle is a
//! bullet, a callout a quote that starts with its icon). A mention is a link
//! to `kind:id`.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use regex::Regex;
use serde_json::Value;
use yrs::types::Attrs;
use yrs::types::text::YChange;
use yrs::{
    Any, Out, ReadTxn, Text, TransactionMut, Xml, XmlElementPrelim, XmlElementRef, XmlFragment,
    XmlFragmentRef, XmlOut, XmlTextPrelim, XmlTextRef,
};

pub const MAX_INDENT: u32 = 8;

/// Inline content of a block.
#[derive(Debug, Clone, PartialEq)]
pub enum Inline {
    Text {
        text: String,
        marks: Vec<Mark>,
    },
    Mention {
        kind: String,
        id: String,
        label: String,
    },
    Math {
        tex: String,
    },
}

/// A text format: bold, italic, underline, strike, inlineCode, or a link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mark {
    pub name: String,
    pub href: Option<String>,
}

impl Mark {
    fn new(name: &str) -> Self {
        Self {
            name: name.into(),
            href: None,
        }
    }
}

/// One block, before it is written into a doc.
#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    pub kind: String,
    pub indent: u32,
    /// Attributes besides `id` and `indent`.
    pub attrs: Vec<(String, Any)>,
    pub inline: Vec<Inline>,
    /// For code blocks: the text, as it is.
    pub code: Option<String>,
    /// For tables: rows of cells.
    pub rows: Option<Vec<Vec<Vec<Inline>>>>,
}

impl Block {
    fn new(kind: &str, indent: u32) -> Self {
        Self {
            kind: kind.into(),
            indent,
            attrs: Vec::new(),
            inline: Vec::new(),
            code: None,
            rows: None,
        }
    }
    fn attr(mut self, k: &str, v: impl Into<Any>) -> Self {
        self.attrs.push((k.into(), v.into()));
        self
    }
}

macro_rules! re {
    ($name:ident, $src:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($src).expect("regex"));
    };
}

re!(TABLE_RULE, r"^\|?\s*:?-+:?\s*(\|\s*:?-+:?\s*)*\|?$");
re!(FENCE, r"^(`{3,}|~{3,})\s*([\w+#.-]*)");
re!(TABLE_END, r"^(#{1,6}\s|>|```|~~~|[-*+]\s|\d{1,9}[.)]\s)");
re!(MATH_LINE, r"^\$\$(.+)\$\$$");
re!(HEADING, r"^(#{1,6})\s+(.*?)\s*#*$");
re!(
    DIVIDER,
    r"^(?:-(?:\s*-){2,}|\*(?:\s*\*){2,}|_(?:\s*_){2,})$"
);
re!(TODO, r"^[-*+]\s+\[([ xX])\](?:\s+(.*))?$");
re!(BULLET, r"^[-*+](?:\s+(.*))?$");
re!(NUMBERED, r"^\d{1,9}[.)](?:\s+(.*))?$");
re!(CALLOUT, r"^(\p{Extended_Pictographic}\x{FE0F}?)\s+(.*)$");
re!(IMAGE, r#"^!\[([^\]]*)\]\(<?([^)\s>]+)>?(?:\s+"[^"]*")?\)$"#);
re!(BREAK_AT_END, r"(\\| {2,})$");
re!(LINK_TARGET, r#"^\(<?([^)\s>]*)>?(?:\s+"[^"]*")?\)"#);
re!(MENTION_TARGET, r"^([a-z][a-z0-9-]*):([\w-]+)$");
re!(BR, r"(?i)^<br\s*/?>");
re!(UNDERLINE, r"^<u>([\s\S]*?)</u>");
re!(AUTOLINK, r"^<(https?://[^\s>]+)>");
re!(INLINE_IMAGE, r"^!\[([^\]]*)\]\(([^)]*)\)");
re!(INLINE_MATH, r"^\$([^\s$](?:[^$]*?[^\s$\\])?)\$");
re!(LINE_START, r"^(\s*)(#{1,6}\s|>|[-+]\s|\d+[.)]\s|---|```)");

fn is_word(c: Option<char>) -> bool {
    c.is_some_and(char::is_alphanumeric)
}

/// Read Markdown into blocks. Links to `kind:id` for `mention_kinds` become mentions.
pub fn markdown_blocks(markdown: &str, mention_kinds: &[&str]) -> Vec<Block> {
    let text = markdown.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = text.split('\n').collect();
    let mut blocks: Vec<Block> = Vec::new();
    let mut levels: Vec<usize> = vec![0];
    let level_of = |levels: &mut Vec<usize>, spaces: usize| -> u32 {
        while levels.len() > 1 && *levels.last().unwrap() > spaces {
            levels.pop();
        }
        if *levels.last().unwrap() < spaces {
            levels.push(spaces);
        }
        ((levels.len() - 1) as u32).min(MAX_INDENT)
    };
    let inline = |s: &str| parse_inline(s, &[], mention_kinds);
    let mut para: Vec<String> = Vec::new();
    let mut para_indent = 0;
    // A line break that ends a line: kept as \0 until the next line arrives.
    let flush = |para: &mut Vec<String>, para_indent: u32, blocks: &mut Vec<Block>| {
        if !para.is_empty() {
            let joined = para.join(" ");
            let joined = joined.strip_suffix('\0').unwrap_or(&joined).to_owned();
            let mut b = Block::new("paragraph", para_indent);
            b.inline = inline(&joined);
            blocks.push(b);
        }
        para.clear();
    };

    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        if line.trim().is_empty() {
            flush(&mut para, para_indent, &mut blocks);
            i += 1;
            continue;
        }
        let lead: String = line
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect();
        let spaces = lead.replace('\t', "    ").len();
        let body = line.trim();
        if spaces == 0 {
            levels = vec![0];
        }

        if let Some(fence) = FENCE.captures(body) {
            flush(&mut para, para_indent, &mut blocks);
            let indent = level_of(&mut levels, spaces);
            let mark = fence[1].to_owned();
            let lang = fence.get(2).map_or("", |m| m.as_str()).to_owned();
            let mut code = Vec::new();
            i += 1;
            while i < lines.len() {
                let l = lines[i];
                if l.trim().starts_with(&mark) && l.trim().replace(['`', '~'], "").is_empty() {
                    break;
                }
                let lead = l.chars().take_while(|c| *c == ' ').count();
                code.push(l.chars().skip(spaces.min(lead)).collect::<String>());
                i += 1;
            }
            let mut b = Block::new("code", indent).attr("language", lang);
            b.code = Some(code.join("\n"));
            blocks.push(b);
            i += 1;
            continue;
        }
        if body.contains('|')
            && i + 1 < lines.len()
            && TABLE_RULE.is_match(lines[i + 1].trim())
            && table_cells(lines[i + 1]).len() == table_cells(body).len()
        {
            flush(&mut para, para_indent, &mut blocks);
            let indent = level_of(&mut levels, spaces);
            let head = table_cells(body);
            let mut rows = vec![head.clone()];
            i += 2;
            while i < lines.len()
                && !lines[i].trim().is_empty()
                && !TABLE_END.is_match(lines[i].trim())
            {
                rows.push(table_cells(lines[i]));
                i += 1;
            }
            let header = head.iter().any(|c| !c.is_empty());
            let rows = if header || rows.len() == 1 {
                rows
            } else {
                rows[1..].to_vec()
            };
            let mut b = Block::new("table", indent).attr("header", header);
            b.rows = Some(
                rows.iter()
                    .map(|r| r.iter().map(|c| inline(c)).collect())
                    .collect(),
            );
            blocks.push(b);
            continue;
        }
        let one_line = MATH_LINE.captures(body);
        if one_line.is_some() || body == "$$" {
            flush(&mut para, para_indent, &mut blocks);
            let indent = level_of(&mut levels, spaces);
            let tex = match one_line {
                Some(c) => c[1].to_owned(),
                None => {
                    let mut tex = Vec::new();
                    i += 1;
                    while i < lines.len() && lines[i].trim() != "$$" {
                        tex.push(lines[i].trim().to_owned());
                        i += 1;
                    }
                    tex.join("\n")
                }
            };
            blocks.push(Block::new("math", indent).attr("tex", tex.trim()));
            i += 1;
            continue;
        }
        let with_text = |kind: &str, indent: u32, text: &str| {
            let mut b = Block::new(kind, indent);
            b.inline = inline(text);
            b
        };
        if let Some(m) = HEADING.captures(body) {
            flush(&mut para, para_indent, &mut blocks);
            let level = m[1].len().min(3) as f64;
            let b = with_text("heading", level_of(&mut levels, spaces), &m[2]).attr("level", level);
            blocks.push(b);
        } else if DIVIDER.is_match(body) {
            flush(&mut para, para_indent, &mut blocks);
            blocks.push(Block::new("divider", level_of(&mut levels, spaces)));
        } else if let Some(m) = TODO.captures(body) {
            flush(&mut para, para_indent, &mut blocks);
            let text = m.get(2).map_or("", |m| m.as_str());
            let b = with_text("todo", level_of(&mut levels, spaces), text)
                .attr("checked", &m[1] != " ");
            blocks.push(b);
        } else if let Some(m) = BULLET.captures(body) {
            flush(&mut para, para_indent, &mut blocks);
            let text = m.get(1).map_or("", |m| m.as_str());
            blocks.push(with_text("bullet", level_of(&mut levels, spaces), text));
        } else if let Some(m) = NUMBERED.captures(body) {
            flush(&mut para, para_indent, &mut blocks);
            let text = m.get(1).map_or("", |m| m.as_str());
            blocks.push(with_text("numbered", level_of(&mut levels, spaces), text));
        } else if body.starts_with('>') {
            flush(&mut para, para_indent, &mut blocks);
            let strip = |s: &str| {
                let s = &s[1..];
                s.strip_prefix(' ').unwrap_or(s).to_owned()
            };
            let mut parts = vec![strip(body)];
            while i + 1 < lines.len() && lines[i + 1].trim().starts_with('>') {
                i += 1;
                parts.push(strip(lines[i].trim()));
            }
            let text = parts
                .into_iter()
                .filter(|p| !p.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            let indent = level_of(&mut levels, spaces);
            if let Some(c) = CALLOUT.captures(&text) {
                blocks.push(with_text("callout", indent, &c[2]).attr("icon", &c[1]));
            } else {
                blocks.push(with_text("quote", indent, &text));
            }
        } else if let Some(m) = IMAGE.captures(body) {
            flush(&mut para, para_indent, &mut blocks);
            let b = Block::new("image", level_of(&mut levels, spaces))
                .attr("src", &m[2])
                .attr("alt", &m[1]);
            blocks.push(b);
        } else {
            if para.is_empty() {
                para_indent = level_of(&mut levels, spaces);
            }
            match para.last_mut() {
                Some(last) if last.ends_with('\0') => {
                    last.pop();
                    last.push('\n');
                    last.push_str(body);
                }
                Some(last) => {
                    last.push(' ');
                    last.push_str(body);
                }
                None => para.push(body.to_owned()),
            }
            if BREAK_AT_END.is_match(line) {
                let last = para.last_mut().unwrap();
                if last.ends_with('\\') {
                    last.pop();
                }
                last.push('\0');
            }
        }
        i += 1;
    }
    flush(&mut para, para_indent, &mut blocks);
    if blocks.is_empty() {
        blocks.push(Block::new("paragraph", 0));
    }
    blocks
}

/// The cells of a Markdown table row: split on unescaped pipes, outer pipes optional.
fn table_cells(line: &str) -> Vec<String> {
    let mut body = line.trim();
    if let Some(b) = body.strip_prefix('|') {
        body = b;
    }
    if body.ends_with('|') && !body.ends_with("\\|") {
        body = &body[..body.len() - 1];
    }
    let mut cells = Vec::new();
    let mut cur = String::new();
    let chars: Vec<char> = body.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' && chars.get(i + 1) == Some(&'|') {
            cur.push('|');
            i += 1;
        } else if c == '|' {
            cells.push(cur.trim().to_owned());
            cur.clear();
        } else {
            cur.push(c);
        }
        i += 1;
    }
    cells.push(cur.trim().to_owned());
    cells
}

fn with_mark(marks: &[Mark], m: Mark) -> Vec<Mark> {
    let mut out: Vec<Mark> = marks.iter().filter(|x| x.name != m.name).cloned().collect();
    out.push(m);
    out
}

/// Inline Markdown: emphasis, strike, code, links, `<u>`, math and escapes.
pub fn parse_inline(src: &str, marks: &[Mark], mention_kinds: &[&str]) -> Vec<Inline> {
    let chars: Vec<char> = src.chars().collect();
    let byte_at: Vec<usize> = src
        .char_indices()
        .map(|(b, _)| b)
        .chain([src.len()])
        .collect();
    let rest = |i: usize| &src[byte_at[i]..];
    let char_index = |byte: usize| {
        byte_at
            .iter()
            .position(|b| *b == byte)
            .unwrap_or(chars.len())
    };
    let mut out: Vec<Inline> = Vec::new();
    let mut text = String::new();
    let push = |text: &mut String, out: &mut Vec<Inline>| {
        if !text.is_empty() {
            out.push(Inline::Text {
                text: std::mem::take(text),
                marks: marks.to_vec(),
            });
        }
    };
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let r = rest(i);
        if c == '\\' && i + 1 < chars.len() && chars[i + 1].is_ascii_punctuation() {
            text.push(chars[i + 1]);
            i += 2;
            continue;
        }
        if c == '`' {
            let ticks: String = chars[i..].iter().take_while(|c| **c == '`').collect();
            let from = byte_at[i] + ticks.len();
            if let Some(end) = src[from..].find(&ticks) {
                push(&mut text, &mut out);
                let mut code = &src[from..from + end];
                if code.starts_with(' ') && code.ends_with(' ') && !code.trim().is_empty() {
                    code = &code[1..code.len() - 1];
                }
                if !code.is_empty() {
                    out.push(Inline::Text {
                        text: code.into(),
                        marks: vec![Mark::new("inlineCode")],
                    });
                }
                i = char_index(from + end + ticks.len());
                continue;
            }
        }
        if c == '$'
            && !is_word(i.checked_sub(1).map(|j| chars[j]))
            && let Some(m) = INLINE_MATH.captures(r)
        {
            let after = r[m[0].len()..].chars().next();
            if !after.is_some_and(|c| c.is_ascii_digit()) {
                push(&mut text, &mut out);
                out.push(Inline::Math {
                    tex: m[1].to_owned(),
                });
                i = char_index(byte_at[i] + m[0].len());
                continue;
            }
        }
        if c == '<' {
            if let Some(m) = BR.find(r) {
                text.push('\n');
                i = char_index(byte_at[i] + m.end());
                continue;
            }
            if let Some(m) = UNDERLINE.captures(r) {
                push(&mut text, &mut out);
                out.extend(parse_inline(
                    &m[1],
                    &with_mark(marks, Mark::new("underline")),
                    mention_kinds,
                ));
                i = char_index(byte_at[i] + m[0].len());
                continue;
            }
            if let Some(m) = AUTOLINK.captures(r) {
                push(&mut text, &mut out);
                out.push(Inline::Text {
                    text: m[1].to_owned(),
                    marks: with_mark(
                        marks,
                        Mark {
                            name: "link".into(),
                            href: Some(m[1].to_owned()),
                        },
                    ),
                });
                i = char_index(byte_at[i] + m[0].len());
                continue;
            }
        }
        if c == '[' {
            let close = matching_bracket(&chars, i);
            if let Some(close) = close
                && let Some(m) = LINK_TARGET.captures(rest(close + 1))
            {
                push(&mut text, &mut out);
                let label_src: String = chars[i + 1..close].iter().collect();
                let target = m[1].to_owned();
                let next = char_index(byte_at[close + 1] + m[0].len());
                if let Some(mm) = MENTION_TARGET.captures(&target)
                    && mention_kinds.contains(&&mm[1])
                {
                    let label: String = parse_inline(&label_src, &[], mention_kinds)
                        .iter()
                        .map(|n| match n {
                            Inline::Text { text, .. } => text.clone(),
                            Inline::Mention { label, .. } => label.clone(),
                            Inline::Math { tex } => tex.clone(),
                        })
                        .collect();
                    out.push(Inline::Mention {
                        kind: mm[1].to_owned(),
                        id: mm[2].to_owned(),
                        label,
                    });
                } else {
                    let link = Mark {
                        name: "link".into(),
                        href: Some(target),
                    };
                    out.extend(parse_inline(
                        &label_src,
                        &with_mark(marks, link),
                        mention_kinds,
                    ));
                }
                i = next;
                continue;
            }
        }
        if c == '!'
            && chars.get(i + 1) == Some(&'[')
            && let Some(m) = INLINE_IMAGE.captures(r)
        {
            text.push_str(&m[1]);
            i = char_index(byte_at[i] + m[0].len());
            continue;
        }
        let delim = if r.starts_with("**") {
            "**"
        } else if r.starts_with("__") {
            "__"
        } else if r.starts_with("~~") {
            "~~"
        } else if c == '*' {
            "*"
        } else if c == '_' {
            "_"
        } else {
            ""
        };
        let dl = delim.len();
        if !delim.is_empty() && !chars.get(i + dl).is_none_or(|c| c.is_whitespace()) {
            let underscore = delim.starts_with('_');
            if !(underscore && is_word(i.checked_sub(1).map(|j| chars[j]))) {
                let d: Vec<char> = delim.chars().collect();
                let mut end = i + dl;
                let found = loop {
                    // The next occurrence of the delimiter at or after `end`.
                    let Some(at) = (end..chars.len().saturating_sub(dl - 1))
                        .find(|&k| chars[k..k + dl] == d[..])
                    else {
                        break None;
                    };
                    let before = at.checked_sub(1).map(|j| chars[j]);
                    let ok = !before.is_some_and(char::is_whitespace)
                        && before != Some('\\')
                        && !(underscore && is_word(chars.get(at + dl).copied()))
                        && !(dl == 1 && (chars.get(at + 1) == Some(&d[0]) || before == Some(d[0])));
                    if ok && at > i + dl {
                        break Some(at);
                    }
                    end = at + 1;
                };
                if let Some(at) = found {
                    push(&mut text, &mut out);
                    let name = if delim == "~~" {
                        "strike"
                    } else if dl == 2 {
                        "bold"
                    } else {
                        "italic"
                    };
                    let inner: String = chars[i + dl..at].iter().collect();
                    out.extend(parse_inline(
                        &inner,
                        &with_mark(marks, Mark::new(name)),
                        mention_kinds,
                    ));
                    i = at + dl;
                    continue;
                }
            }
        }
        text.push(c);
        i += 1;
    }
    push(&mut text, &mut out);
    out
}

fn matching_bracket(chars: &[char], open: usize) -> Option<usize> {
    let mut depth = 0;
    let mut i = open;
    while i < chars.len() {
        match chars[i] {
            '\\' => i += 1,
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

// ---- writing blocks into a doc ---------------------------------------------

fn mark_attrs(marks: &[Mark]) -> Attrs {
    let mut attrs = Attrs::new();
    for m in marks {
        let mut a: HashMap<String, Any> = HashMap::new();
        if let Some(href) = &m.href {
            a.insert("href".into(), Any::from(href.as_str()));
        }
        attrs.insert(Arc::from(m.name.as_str()), Any::from(a));
    }
    attrs
}

fn write_inline(txn: &mut TransactionMut, el: &XmlElementRef, inline: &[Inline]) {
    let mut text: Option<XmlTextRef> = None;
    for node in inline {
        match node {
            Inline::Text { text: s, marks } => {
                let t = text.get_or_insert_with(|| el.push_back(txn, XmlTextPrelim::new("")));
                let at = t.len(txn);
                t.insert_with_attributes(txn, at, s, mark_attrs(marks));
            }
            Inline::Mention { kind, id, label } => {
                text = None;
                let m = el.push_back(txn, XmlElementPrelim::empty("mention"));
                m.insert_attribute(txn, "kind", Any::from(kind.as_str()));
                m.insert_attribute(txn, "id", Any::from(id.as_str()));
                m.insert_attribute(txn, "label", Any::from(label.as_str()));
            }
            Inline::Math { tex } => {
                text = None;
                let m = el.push_back(txn, XmlElementPrelim::empty("math_inline"));
                m.insert_attribute(txn, "tex", Any::from(tex.as_str()));
            }
        }
    }
}

/// Insert blocks into a page's content at `index` (each gets a new block id).
pub fn write_blocks(
    txn: &mut TransactionMut,
    content: &XmlFragmentRef,
    index: u32,
    blocks: &[Block],
) {
    for (n, b) in blocks.iter().enumerate() {
        let el = content.insert(
            txn,
            index + n as u32,
            XmlElementPrelim::empty(b.kind.as_str()),
        );
        el.insert_attribute(txn, "id", Any::from(uuid::Uuid::new_v4().to_string()));
        el.insert_attribute(txn, "indent", Any::from(f64::from(b.indent)));
        for (k, v) in &b.attrs {
            el.insert_attribute(txn, k.as_str(), v.clone());
        }
        if let Some(code) = &b.code {
            if !code.is_empty() {
                el.push_back(txn, XmlTextPrelim::new(code.as_str()));
            }
        } else if let Some(rows) = &b.rows {
            let cols = rows.iter().map(Vec::len).max().unwrap_or(1).max(1);
            for r in rows {
                let row = el.push_back(txn, XmlElementPrelim::empty("table_row"));
                for c in 0..cols {
                    let cell = row.push_back(txn, XmlElementPrelim::empty("table_cell"));
                    if let Some(content) = r.get(c) {
                        write_inline(txn, &cell, content);
                    }
                }
            }
        } else {
            write_inline(txn, &el, &b.inline);
        }
    }
}

/// Remove everything from a page's content.
pub fn clear_content(txn: &mut TransactionMut, content: &XmlFragmentRef) {
    let n = content.len(txn);
    if n > 0 {
        content.remove_range(txn, 0, n);
    }
}

// ---- reading a doc as Markdown -----------------------------------------------

/// How a caller writes what has no Markdown of its own.
pub struct MarkdownOptions<'a> {
    /// Markdown for an embed (a database's table), or "" to leave it out.
    pub embed: &'a dyn Fn(&str, &str) -> String,
    /// Markdown for a mention; None writes a link to `kind:id`.
    pub mention: &'a dyn Fn(&str, &str, &str) -> Option<String>,
}

impl Default for MarkdownOptions<'_> {
    fn default() -> Self {
        Self {
            embed: &|_, _| String::new(),
            mention: &|_, _, _| None,
        }
    }
}

/// A block as read from the doc.
struct ReadBlock {
    kind: String,
    attrs: HashMap<String, Value>,
    el: XmlElementRef,
    indent_shift: u32,
}

fn attr_json<T: ReadTxn>(el: &XmlElementRef, txn: &T) -> HashMap<String, Value> {
    el.attributes(txn)
        .filter_map(|(k, v)| match v {
            Out::Any(a) => Some((
                k.to_owned(),
                serde_json::to_value(&a).unwrap_or(Value::Null),
            )),
            _ => None,
        })
        .collect()
}

/// The docs of a page's synced blocks, once each, in reading order.
pub fn synced_blocks<T: ReadTxn>(content: &XmlFragmentRef, txn: &T) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for block in reading_order(content, txn) {
        if block.kind == "embed"
            && str_attr(&block.attrs, "kind") == "synced"
            && let Some(id) = Some(str_attr(&block.attrs, "ref")).filter(|r| !r.is_empty())
            && !out.iter().any(|o| o == id)
        {
            out.push(id.to_owned());
        }
    }
    out
}

/// A page's blocks in reading order: the blocks of a columns block, column by
/// column, shifted by its indent.
fn reading_order<T: ReadTxn>(content: &XmlFragmentRef, txn: &T) -> Vec<ReadBlock> {
    let mut out = Vec::new();
    for child in content.children(txn) {
        let XmlOut::Element(el) = child else { continue };
        let attrs = attr_json(&el, txn);
        if el.tag().as_ref() == "columns" {
            let shift = attrs.get("indent").and_then(Value::as_f64).unwrap_or(0.0) as u32;
            for column in el.children(txn) {
                let XmlOut::Element(col) = column else {
                    continue;
                };
                for b in col.children(txn) {
                    if let XmlOut::Element(b) = b {
                        out.push(ReadBlock {
                            kind: b.tag().to_string(),
                            attrs: attr_json(&b, txn),
                            el: b,
                            indent_shift: shift,
                        });
                    }
                }
            }
        } else {
            out.push(ReadBlock {
                kind: el.tag().to_string(),
                attrs,
                el,
                indent_shift: 0,
            });
        }
    }
    out
}

/// Inline content of an element: (text, marks) runs and inline nodes.
fn read_inline<T: ReadTxn>(el: &XmlElementRef, txn: &T) -> Vec<Inline> {
    let mut out = Vec::new();
    for child in el.children(txn) {
        match child {
            XmlOut::Text(t) => {
                for run in t.diff(txn, YChange::identity) {
                    let Out::Any(Any::String(s)) = run.insert else {
                        continue;
                    };
                    let mut marks: Vec<Mark> = Vec::new();
                    for (name, v) in run.attributes.iter().flat_map(|a| a.iter()) {
                        if matches!(v, Any::Null | Any::Undefined) {
                            continue;
                        }
                        let name = name.split("--").next().unwrap_or(name);
                        let href = match serde_json::to_value(v) {
                            Ok(Value::Object(o)) => {
                                o.get("href").and_then(Value::as_str).map(str::to_owned)
                            }
                            _ => None,
                        };
                        marks.push(Mark {
                            name: name.to_owned(),
                            href,
                        });
                    }
                    out.push(Inline::Text {
                        text: s.to_string(),
                        marks,
                    });
                }
            }
            XmlOut::Element(e) => {
                let a = attr_json(&e, txn);
                let s = |k: &str| a.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
                match e.tag().as_ref() {
                    "mention" => out.push(Inline::Mention {
                        kind: s("kind"),
                        id: s("id"),
                        label: s("label"),
                    }),
                    "math_inline" => out.push(Inline::Math { tex: s("tex") }),
                    _ => {}
                }
            }
            XmlOut::Fragment(_) => {}
        }
    }
    out
}

fn text_content(inline: &[Inline]) -> String {
    inline
        .iter()
        .map(|n| match n {
            Inline::Text { text, .. } => text.as_str(),
            _ => "",
        })
        .collect()
}

fn longest_run(s: &str, ch: char) -> usize {
    let (mut best, mut run) = (0, 0);
    for c in s.chars() {
        run = if c == ch { run + 1 } else { 0 };
        best = best.max(run);
    }
    best
}

fn link_target(url: &str) -> String {
    if url.chars().any(|c| c.is_whitespace() || "()<>".contains(c)) {
        format!("<{}>", url.replace('>', "%3E"))
    } else {
        url.to_owned()
    }
}

pub fn escape_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if "\\`*_[]~<".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

const MARK_ORDER: &[&str] = &["link", "bold", "italic", "strike", "underline"];

fn open_mark(m: &Mark) -> String {
    match m.name.as_str() {
        "link" => "[".into(),
        "bold" => "**".into(),
        "italic" => "_".into(),
        "strike" => "~~".into(),
        "underline" => "<u>".into(),
        _ => String::new(),
    }
}

fn close_mark(m: &Mark) -> String {
    match m.name.as_str() {
        "link" => format!("]({})", link_target(m.href.as_deref().unwrap_or(""))),
        "bold" => "**".into(),
        "italic" => "_".into(),
        "strike" => "~~".into(),
        "underline" => "</u>".into(),
        _ => String::new(),
    }
}

fn inline_markdown(inline: &[Inline], opts: &MarkdownOptions<'_>) -> String {
    let mut s = String::new();
    let mut active: Vec<Mark> = Vec::new();
    let mut pending_space = String::new();
    let close_from = |s: &mut String, active: &mut Vec<Mark>, i: usize| {
        while active.len() > i {
            let m = active.pop().unwrap();
            s.push_str(&close_mark(&m));
        }
    };
    for node in inline {
        match node {
            Inline::Math { tex } => {
                close_from(&mut s, &mut active, 0);
                s.push_str(&std::mem::take(&mut pending_space));
                let tex = tex.trim();
                if !tex.is_empty() {
                    s.push_str(&format!("${tex}$"));
                }
            }
            Inline::Mention { kind, id, label } => {
                close_from(&mut s, &mut active, 0);
                s.push_str(&std::mem::take(&mut pending_space));
                let md = (opts.mention)(kind, id, label).unwrap_or_else(|| {
                    let shown = if label.is_empty() { id } else { label };
                    format!(
                        "[{}]({})",
                        escape_text(shown),
                        link_target(&format!("{kind}:{id}"))
                    )
                });
                s.push_str(&md);
            }
            Inline::Text { text: raw, marks } => {
                let code = marks.iter().any(|m| m.name == "inlineCode");
                let core = raw.trim();
                if core.is_empty() {
                    pending_space.push_str(raw);
                    continue;
                }
                let start = raw.find(core).unwrap_or(0);
                let lead = &raw[..start];
                let trail = &raw[start + core.len()..];
                let mut want: Vec<Mark> = marks
                    .iter()
                    .filter(|m| MARK_ORDER.contains(&m.name.as_str()))
                    .cloned()
                    .collect();
                want.sort_by_key(|m| MARK_ORDER.iter().position(|n| *n == m.name));
                let mut keep = 0;
                while keep < active.len() && keep < want.len() && active[keep] == want[keep] {
                    keep += 1;
                }
                close_from(&mut s, &mut active, keep);
                s.push_str(&std::mem::take(&mut pending_space));
                s.push_str(lead);
                for m in &want[keep..] {
                    s.push_str(&open_mark(m));
                    active.push(m.clone());
                }
                if code {
                    let ticks = "`".repeat(longest_run(core, '`') + 1);
                    let pad = if core.starts_with('`') || core.ends_with('`') {
                        " "
                    } else {
                        ""
                    };
                    s.push_str(&format!("{ticks}{pad}{core}{pad}{ticks}"));
                } else {
                    s.push_str(&escape_text(core));
                }
                pending_space = trail.to_owned();
            }
        }
    }
    close_from(&mut s, &mut active, 0);
    s.push_str(&pending_space);
    let s = s.replace('\n', "<br>");
    // Characters that would start a block at the beginning of a line.
    LINE_START.replace(&s, "${1}\\${2}").into_owned()
}

fn num_attr(attrs: &HashMap<String, Value>, k: &str) -> f64 {
    attrs.get(k).and_then(Value::as_f64).unwrap_or(0.0)
}

fn str_attr<'a>(attrs: &'a HashMap<String, Value>, k: &str) -> &'a str {
    attrs.get(k).and_then(Value::as_str).unwrap_or("")
}

const LIST_TYPES: &[&str] = &["bullet", "numbered", "todo", "toggle"];

/// A page's content as Markdown.
/// A table of contents: the headings, as a list nested by level.
fn toc_markdown<T: ReadTxn>(blocks: &[ReadBlock], txn: &T, opts: &MarkdownOptions<'_>) -> String {
    let headings: Vec<(usize, String)> = blocks
        .iter()
        .filter(|b| b.kind == "heading")
        .map(|b| {
            let level = (num_attr(&b.attrs, "level") as usize).clamp(1, 3);
            let inline = read_inline(&b.el, txn);
            (level, text_content(&inline), inline_markdown(&inline, opts))
        })
        .filter(|(_, plain, _)| !plain.trim().is_empty())
        .map(|(level, _, md)| (level, md))
        .collect();
    let top = headings.iter().map(|h| h.0).min().unwrap_or(1);
    headings
        .iter()
        .map(|(level, md)| format!("{}- {md}", "  ".repeat(level - top)))
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn content_markdown<T: ReadTxn>(
    content: &XmlFragmentRef,
    txn: &T,
    opts: &MarkdownOptions<'_>,
) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut prev: Option<String> = None;
    let mut last_at: Vec<String> = Vec::new();
    let mut counters: Vec<u32> = Vec::new();
    let blocks = reading_order(content, txn);
    // A table of contents lists the headings (written once, if there is one).
    let mut toc: Option<String> = None;
    for block in &blocks {
        let indent = ((num_attr(&block.attrs, "indent") as u32) + block.indent_shift)
            .min(MAX_INDENT) as usize;
        let pad = "  ".repeat(indent);
        let kind = block.kind.as_str();
        if counters.len() <= indent {
            counters.resize(indent + 1, 0);
        }
        if kind == "numbered" {
            counters[indent] = if last_at.get(indent).map(String::as_str) == Some("numbered") {
                counters[indent] + 1
            } else {
                1
            };
        }
        last_at.truncate(indent);
        while last_at.len() < indent {
            last_at.push(String::new());
        }
        last_at.push(kind.to_owned());
        let inline = read_inline(&block.el, txn);
        let text = inline_markdown(&inline, opts);
        let md = match kind {
            "heading" => {
                let level = (num_attr(&block.attrs, "level") as usize).clamp(1, 3);
                format!("{} {text}", "#".repeat(level))
            }
            "bullet" | "toggle" => format!("- {text}"),
            "numbered" => format!("{}. {text}", counters[indent]),
            "todo" => {
                let checked = block.attrs.get("checked") == Some(&Value::Bool(true));
                format!("- [{}] {text}", if checked { "x" } else { " " })
            }
            "quote" => format!("> {text}"),
            "callout" => {
                let icon = str_attr(&block.attrs, "icon");
                format!("> {} {text}", if icon.is_empty() { "💡" } else { icon })
            }
            "code" => {
                let body = text_content(&inline);
                let fence = "`".repeat((longest_run(&body, '`') + 1).max(3));
                let lang = str_attr(&block.attrs, "language");
                let mut lines = vec![format!("{fence}{lang}")];
                lines.extend(body.split('\n').map(str::to_owned));
                lines.push(fence);
                lines.join("\n")
            }
            "divider" => "---".into(),
            "image" => {
                let src = str_attr(&block.attrs, "src");
                if src.is_empty() {
                    String::new()
                } else {
                    format!(
                        "![{}]({})",
                        escape_text(str_attr(&block.attrs, "alt")),
                        link_target(src)
                    )
                }
            }
            "file" => {
                let name = str_attr(&block.attrs, "name");
                if name.is_empty() {
                    String::new()
                } else {
                    format!("📎 {}", escape_text(name))
                }
            }
            "table" => table_markdown(block, txn, opts),
            "math" => {
                let tex = str_attr(&block.attrs, "tex").trim();
                if tex.is_empty() {
                    String::new()
                } else {
                    format!("$$\n{tex}\n$$")
                }
            }
            "embed" if str_attr(&block.attrs, "kind") == "toc" => toc
                .get_or_insert_with(|| toc_markdown(&blocks, txn, opts))
                .clone(),
            // Bookmarks and embedded web pages: their address, as a link.
            "embed" if matches!(str_attr(&block.attrs, "kind"), "bookmark" | "web") => {
                let url = str_attr(&block.attrs, "ref");
                let lower = url.to_ascii_lowercase();
                if lower.starts_with("http://") || lower.starts_with("https://") {
                    format!("[{}]({})", escape_text(url), link_target(url))
                } else {
                    String::new()
                }
            }
            "embed" => (opts.embed)(
                str_attr(&block.attrs, "kind"),
                str_attr(&block.attrs, "ref"),
            ),
            _ => text.clone(),
        };
        if md.is_empty() && kind != "paragraph" {
            continue;
        }
        let tight = prev
            .as_deref()
            .is_some_and(|p| LIST_TYPES.contains(&kind) && LIST_TYPES.contains(&p));
        if prev.is_some() && !tight {
            out.push(String::new());
        }
        prev = Some(kind.to_owned());
        if kind == "paragraph" && text.is_empty() {
            continue;
        }
        out.extend(md.split('\n').map(|l| {
            if l.is_empty() {
                String::new()
            } else {
                format!("{pad}{l}")
            }
        }));
    }
    let mut joined = out.join("\n");
    while joined.contains("\n\n\n") {
        joined = joined.replace("\n\n\n", "\n\n");
    }
    format!("{}\n", joined.trim())
}

fn table_markdown<T: ReadTxn>(block: &ReadBlock, txn: &T, opts: &MarkdownOptions<'_>) -> String {
    let mut rows: Vec<Vec<String>> = Vec::new();
    for row in block.el.children(txn) {
        let XmlOut::Element(row) = row else { continue };
        let mut cells = Vec::new();
        for cell in row.children(txn) {
            if let XmlOut::Element(cell) = cell {
                let md = inline_markdown(&read_inline(&cell, txn), opts);
                cells.push(md.replace("<br>", " ").replace('|', "\\|"));
            }
        }
        rows.push(cells);
    }
    let cols = rows.iter().map(Vec::len).max().unwrap_or(1).max(1);
    let line = |cells: &[String]| {
        let all: Vec<&str> = (0..cols)
            .map(|i| cells.get(i).map_or("", String::as_str))
            .collect();
        format!("| {} |", all.join(" | "))
    };
    let header = block.attrs.get("header") != Some(&Value::Bool(false));
    let head = if header && !rows.is_empty() {
        rows.remove(0)
    } else {
        Vec::new()
    };
    let mut out = vec![line(&head), format!("|{}", " --- |".repeat(cols))];
    out.extend(rows.iter().map(|r| line(r)));
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use yrs::{Doc, Transact};

    fn round_trip(md: &str) -> String {
        let doc = Doc::new();
        let content = doc.get_or_insert_xml_fragment("content");
        let blocks = markdown_blocks(md, &["page"]);
        write_blocks(&mut doc.transact_mut(), &content, 0, &blocks);
        content_markdown(&content, &doc.transact(), &MarkdownOptions::default())
    }

    #[test]
    fn markdown_comes_back_as_it_went_in() {
        let md = "# Trip plans\n\nPack **light** and _early_, see [the list](https://example.com/a) or `code`.\n\n- one\n  - nested\n- [x] done\n- [ ] to do\n1. first\n2. second\n\n> 💡 A callout\n\n> A quote\n\n```rust\nfn main() {}\n```\n\n---\n\n| A | B |\n| --- | --- |\n| 1 | 2 |\n\n$$\nx^2\n$$\n\nSee [Plans](page:0b6f1c9e-3c1d-4a7e-9d2f-5e8b7a6c4d3e) and $e=mc^2$ and <u>under</u> ~~gone~~.\n";
        assert_eq!(round_trip(md), md);
    }

    #[test]
    fn a_table_of_contents_lists_the_headings() {
        let doc = Doc::new();
        let content = doc.get_or_insert_xml_fragment("content");
        let mut blocks = markdown_blocks("## Plan\n\n### Week **1**\n\n## Budget", &[]);
        blocks.insert(
            0,
            Block {
                kind: "embed".into(),
                indent: 0,
                attrs: vec![
                    ("kind".into(), Any::from("toc")),
                    ("ref".into(), Any::from("")),
                ],
                inline: vec![],
                code: None,
                rows: None,
            },
        );
        write_blocks(&mut doc.transact_mut(), &content, 0, &blocks);
        let md = content_markdown(&content, &doc.transact(), &MarkdownOptions::default());
        // As the editor's own writer gives it.
        assert_eq!(
            md,
            "- Plan\n  - Week **1**\n- Budget\n\n## Plan\n\n### Week **1**\n\n## Budget\n"
        );
    }

    #[test]
    fn synced_blocks_are_found_in_columns_too() {
        let doc = Doc::new();
        let content = doc.get_or_insert_xml_fragment("content");
        let embed = |kind: &str, id: &str| Block {
            kind: "embed".into(),
            indent: 0,
            attrs: vec![
                ("kind".into(), Any::from(kind)),
                ("ref".into(), Any::from(id)),
            ],
            inline: vec![],
            code: None,
            rows: None,
        };
        let blocks = vec![
            embed("synced", "a"),
            embed("database", "d"),
            embed("synced", "a"),
            embed("synced", ""),
        ];
        write_blocks(&mut doc.transact_mut(), &content, 0, &blocks);
        // And one in a column.
        {
            let mut txn = doc.transact_mut();
            let columns = content.push_back(&mut txn, XmlElementPrelim::empty("columns"));
            let column = columns.push_back(&mut txn, XmlElementPrelim::empty("column"));
            let b = column.push_back(&mut txn, XmlElementPrelim::empty("embed"));
            b.insert_attribute(&mut txn, "kind", "synced");
            b.insert_attribute(&mut txn, "ref", "b");
        }
        assert_eq!(synced_blocks(&content, &doc.transact()), vec!["a", "b"]);
    }

    #[test]
    fn bookmarks_and_web_embeds_are_links() {
        let doc = Doc::new();
        let content = doc.get_or_insert_xml_fragment("content");
        let embed = |kind: &str, url: &str| Block {
            kind: "embed".into(),
            indent: 0,
            attrs: vec![
                ("kind".into(), Any::from(kind)),
                ("ref".into(), Any::from(url)),
            ],
            inline: vec![],
            code: None,
            rows: None,
        };
        let blocks = vec![
            embed("bookmark", "https://example.com/a_b"),
            embed("web", "https://www.youtube.com/watch?v=x"),
            embed("bookmark", "javascript:alert(1)"),
            embed("bookmark", ""),
        ];
        write_blocks(&mut doc.transact_mut(), &content, 0, &blocks);
        let md = content_markdown(&content, &doc.transact(), &MarkdownOptions::default());
        // As the editor's own writer gives it.
        assert_eq!(
            md,
            "[https://example.com/a\\_b](https://example.com/a_b)\n\n[https://www.youtube.com/watch?v=x](https://www.youtube.com/watch?v=x)\n"
        );
    }

    #[test]
    fn blocks_have_the_editor_layout() {
        let doc = Doc::new();
        let content = doc.get_or_insert_xml_fragment("content");
        let blocks = markdown_blocks("## Hi **there**\n\n- [x] done", &[]);
        write_blocks(&mut doc.transact_mut(), &content, 0, &blocks);
        let state = doc
            .transact()
            .encode_state_as_update_v1(&yrs::StateVector::default());
        let json = crate::page_json(&state, &[]).unwrap();
        let heading = &json["content"][0];
        assert_eq!(heading["type"], "heading");
        assert_eq!(heading["attrs"]["level"], 2.0);
        assert_eq!(heading["attrs"]["indent"], 0.0);
        assert!(
            heading["attrs"]["id"]
                .as_str()
                .is_some_and(|s| s.len() == 36)
        );
        assert_eq!(heading["content"][0]["text"], "Hi ");
        assert!(heading["content"][0].get("marks").is_none(), "{json}");
        assert_eq!(heading["content"][1]["marks"][0]["type"], "bold");
        assert_eq!(json["content"][1]["attrs"]["checked"], true);
    }

    #[test]
    fn inline_corners() {
        let text = |s: &str| {
            parse_inline(s, &[], &[])
                .into_iter()
                .map(|n| match n {
                    Inline::Text { text, marks } => {
                        format!(
                            "{text}{}",
                            marks
                                .iter()
                                .map(|m| format!("<{}>", m.name))
                                .collect::<String>()
                        )
                    }
                    other => format!("{other:?}"),
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(text("snake_case_name"), ["snake_case_name"]);
        assert_eq!(text("$5 to $10"), ["$5 to $10"]);
        assert_eq!(text("a \\*b\\*"), ["a *b*"]);
        assert_eq!(text("**bold** x"), ["bold<bold>", " x"]);
        assert_eq!(text("line<br>break"), ["line\nbreak"]);
    }
}
