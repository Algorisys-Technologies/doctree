//! A page's content read out of its doc: plain text for search, and
//! ProseMirror JSON for published pages.

use serde_json::{Map, Value, json};
use yrs::types::text::YChange;
use yrs::{Out, ReadTxn, Text, Transact, Xml, XmlElementRef, XmlFragment, XmlOut, XmlTextRef};

use crate::{CollabError, load};

/// At most this much of a page is indexed.
const MAX_CHARS: usize = 200_000;

/// At most this many links are read from a page.
const MAX_LINKS: usize = 1_000;

/// What the server reads out of a page doc: its text and the pages it links to.
#[derive(Debug, Default, PartialEq)]
pub struct PageContent {
    /// One block per line, formatting dropped; a mention reads as its label.
    pub text: String,
    /// Pages named by mentions, each once, in order.
    pub links: Vec<uuid::Uuid>,
}

/// A page doc's text, one block per line. Formatting is dropped.
pub fn plain_text(state: &[u8]) -> Result<String, CollabError> {
    Ok(page_content(state)?.text)
}

/// A page doc's text and the pages it links to.
pub fn page_content(state: &[u8]) -> Result<PageContent, CollabError> {
    let doc = load(state, &[])?;
    let txn = doc.transact();
    let mut out = String::new();
    let mut links = Vec::new();
    let Some(content) = txn.get_xml_fragment("content") else {
        return Ok(PageContent::default());
    };
    let mut full = false;
    // Blocks in reading order: the blocks of a columns block, column by column, stand in for it.
    let mut blocks = Vec::new();
    for block in content.children(&txn) {
        match &block {
            XmlOut::Element(el) if el.tag().as_ref() == "columns" => {
                for column in el.children(&txn) {
                    if let XmlOut::Element(c) = column {
                        blocks.extend(c.children(&txn));
                    }
                }
            }
            _ => blocks.push(block),
        }
    }
    for block in blocks {
        let mut line = String::new();
        match block {
            XmlOut::Element(el) => {
                // A file block's text is its name.
                if el.tag().as_ref() == "file"
                    && let Some(Out::Any(yrs::Any::String(name))) = el.get_attribute(&txn, "name")
                {
                    line.push_str(&name);
                }
                for node in el.successors(&txn) {
                    match node {
                        XmlOut::Text(t) => push_text(&mut line, &t, &txn),
                        XmlOut::Element(m) if m.tag().as_ref() == "mention" => {
                            if let Some(Out::Any(yrs::Any::String(label))) =
                                m.get_attribute(&txn, "label")
                            {
                                line.push_str(&label);
                            }
                            let is_page = matches!(m.get_attribute(&txn, "kind"), Some(Out::Any(yrs::Any::String(k))) if &*k == "page");
                            if let (true, Some(Out::Any(yrs::Any::String(id)))) =
                                (is_page, m.get_attribute(&txn, "id"))
                                && let Ok(id) = id.parse::<uuid::Uuid>()
                                && links.len() < MAX_LINKS
                                && !links.contains(&id)
                            {
                                links.push(id);
                            }
                        }
                        // Cells of a table: keep their words apart.
                        XmlOut::Element(c)
                            if c.tag().as_ref() == "table_cell"
                                && !line.is_empty()
                                && !line.ends_with(char::is_whitespace) =>
                        {
                            line.push(' ');
                        }
                        _ => {}
                    }
                }
            }
            XmlOut::Text(t) => push_text(&mut line, &t, &txn),
            XmlOut::Fragment(_) => {}
        }
        let line = line.trim();
        if line.is_empty() || full {
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(line);
        if !full && out.len() >= MAX_CHARS {
            let mut end = MAX_CHARS;
            while !out.is_char_boundary(end) {
                end -= 1;
            }
            out.truncate(end);
            // Keep reading for links; the text is full.
            full = true;
        }
    }
    Ok(PageContent { text: out, links })
}

/// A page doc's content as a ProseMirror document (`{"type": "doc", "content": […]}`),
/// as y-prosemirror lays it out: elements are nodes with their attributes,
/// and text formatting attributes are marks. Only what is there now: no history.
pub fn page_json(state: &[u8], updates: &[Vec<u8>]) -> Result<Value, CollabError> {
    let doc = load(state, updates)?;
    let txn = doc.transact();
    let mut content = Vec::new();
    if let Some(fragment) = txn.get_xml_fragment("content") {
        for child in fragment.children(&txn) {
            content.extend(node_json(child, &txn));
        }
    }
    Ok(json!({ "type": "doc", "content": content }))
}

fn node_json<T: ReadTxn>(node: XmlOut, txn: &T) -> Vec<Value> {
    match node {
        XmlOut::Element(el) => vec![element_json(&el, txn)],
        XmlOut::Text(t) => text_json(&t, txn),
        XmlOut::Fragment(_) => vec![],
    }
}

fn element_json<T: ReadTxn>(el: &XmlElementRef, txn: &T) -> Value {
    let mut attrs = Map::new();
    for (key, value) in el.attributes(txn) {
        if let Out::Any(any) = value {
            attrs.insert(
                key.to_owned(),
                serde_json::to_value(&any).unwrap_or(Value::Null),
            );
        }
    }
    let content: Vec<Value> = el.children(txn).flat_map(|c| node_json(c, txn)).collect();
    let mut node = Map::new();
    node.insert("type".into(), Value::String(el.tag().to_string()));
    if !attrs.is_empty() {
        node.insert("attrs".into(), Value::Object(attrs));
    }
    if !content.is_empty() {
        node.insert("content".into(), Value::Array(content));
    }
    Value::Object(node)
}

fn text_json<T: ReadTxn>(text: &XmlTextRef, txn: &T) -> Vec<Value> {
    let mut out = Vec::new();
    for run in text.diff(txn, YChange::identity) {
        let Out::Any(yrs::Any::String(s)) = run.insert else {
            continue;
        };
        if s.is_empty() {
            continue;
        }
        let mut node = json!({ "type": "text", "text": s.to_string() });
        let marks: Vec<Value> = run
            .attributes
            .iter()
            .flat_map(|a| a.iter())
            .filter(|(_, v)| !matches!(v, yrs::Any::Null | yrs::Any::Undefined))
            .map(|(name, v)| {
                // y-prosemirror names a repeated mark "name--hash".
                let name = name.split("--").next().unwrap_or(name);
                match serde_json::to_value(v) {
                    Ok(Value::Object(a)) if !a.is_empty() => json!({ "type": name, "attrs": a }),
                    _ => json!({ "type": name }),
                }
            })
            .collect();
        if !marks.is_empty() {
            node["marks"] = Value::Array(marks);
        }
        out.push(node);
    }
    out
}

fn push_text<T: ReadTxn>(line: &mut String, text: &XmlTextRef, txn: &T) {
    for run in text.diff(txn, YChange::identity) {
        if let Out::Any(yrs::Any::String(s)) = run.insert {
            line.push_str(&s);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use yrs::types::Attrs;
    use yrs::{Any, Doc, StateVector, XmlElementPrelim, XmlTextPrelim};

    #[test]
    fn reads_blocks_without_formatting() {
        let doc = Doc::new();
        let content = doc.get_or_insert_xml_fragment("content");
        {
            let mut txn = doc.transact_mut();
            let p = content.push_back(&mut txn, XmlElementPrelim::empty("heading"));
            let t = p.push_back(&mut txn, XmlTextPrelim::new("Trip "));
            let bold = Attrs::from([("bold".into(), Any::from(true))]);
            t.insert_with_attributes(&mut txn, 5, "plans", bold);
            content.push_back(&mut txn, XmlElementPrelim::empty("divider"));
            let q = content.push_back(&mut txn, XmlElementPrelim::empty("paragraph"));
            q.push_back(&mut txn, XmlTextPrelim::new("Pack light."));
        }
        let state = doc
            .transact()
            .encode_state_as_update_v1(&StateVector::default());
        assert_eq!(plain_text(&state).unwrap(), "Trip plans\nPack light.");
        assert_eq!(plain_text(&[]).unwrap(), "");
    }

    #[test]
    fn reads_file_names() {
        let doc = Doc::new();
        let frag = doc.get_or_insert_xml_fragment("content");
        {
            let mut txn = doc.transact_mut();
            let file = frag.push_back(&mut txn, XmlElementPrelim::empty("file"));
            file.insert_attribute(&mut txn, "name", "Q1 budget.xlsx");
        }
        let state = doc
            .transact()
            .encode_state_as_update_v1(&StateVector::default());
        assert_eq!(plain_text(&state).unwrap(), "Q1 budget.xlsx");
    }

    #[test]
    fn reads_columns_block_by_block() {
        let doc = Doc::new();
        let frag = doc.get_or_insert_xml_fragment("content");
        {
            let mut txn = doc.transact_mut();
            let cols = frag.push_back(&mut txn, XmlElementPrelim::empty("columns"));
            for words in [["Left", "side"], ["Right", "side"]] {
                let col = cols.push_back(&mut txn, XmlElementPrelim::empty("column"));
                for w in words {
                    let p = col.push_back(&mut txn, XmlElementPrelim::empty("paragraph"));
                    p.push_back(&mut txn, XmlTextPrelim::new(w));
                }
            }
            let p = frag.push_back(&mut txn, XmlElementPrelim::empty("paragraph"));
            p.push_back(&mut txn, XmlTextPrelim::new("After"));
        }
        let state = doc
            .transact()
            .encode_state_as_update_v1(&StateVector::default());
        assert_eq!(
            plain_text(&state).unwrap(),
            "Left\nside\nRight\nside\nAfter"
        );
    }

    #[test]
    fn reads_table_cells_apart() {
        let doc = Doc::new();
        let content = doc.get_or_insert_xml_fragment("content");
        {
            let mut txn = doc.transact_mut();
            let table = content.push_back(&mut txn, XmlElementPrelim::empty("table"));
            for cells in [["Name", "Score"], ["Ada", "10"]] {
                let row = table.push_back(&mut txn, XmlElementPrelim::empty("table_row"));
                for text in cells {
                    let cell = row.push_back(&mut txn, XmlElementPrelim::empty("table_cell"));
                    cell.push_back(&mut txn, XmlTextPrelim::new(text));
                }
            }
        }
        let state = doc
            .transact()
            .encode_state_as_update_v1(&StateVector::default());
        assert_eq!(plain_text(&state).unwrap(), "Name Score Ada 10");
    }

    #[test]
    fn reads_mentions_as_text_and_links() {
        let target = uuid::Uuid::new_v4();
        let doc = Doc::new();
        let content = doc.get_or_insert_xml_fragment("content");
        {
            let mut txn = doc.transact_mut();
            let p = content.push_back(&mut txn, XmlElementPrelim::empty("paragraph"));
            p.push_back(&mut txn, XmlTextPrelim::new("See "));
            for kind in ["page", "page", "person"] {
                let m = p.push_back(&mut txn, XmlElementPrelim::empty("mention"));
                m.insert_attribute(&mut txn, "kind", Any::from(kind));
                m.insert_attribute(&mut txn, "id", Any::from(target.to_string()));
                m.insert_attribute(&mut txn, "label", Any::from("Plans"));
            }
            p.push_back(&mut txn, XmlTextPrelim::new(" now"));
        }
        let state = doc
            .transact()
            .encode_state_as_update_v1(&StateVector::default());
        let read = page_content(&state).unwrap();
        assert_eq!(read.text, "See PlansPlansPlans now");
        assert_eq!(read.links, vec![target]);
    }

    #[test]
    fn page_json_is_prosemirror_shaped() {
        let doc = Doc::new();
        let content = doc.get_or_insert_xml_fragment("content");
        {
            let mut txn = doc.transact_mut();
            let h = content.push_back(&mut txn, XmlElementPrelim::empty("heading"));
            h.insert_attribute(&mut txn, "level", Any::from(2));
            let t = h.push_back(&mut txn, XmlTextPrelim::new("Hi "));
            let link = Attrs::from([(
                "link".into(),
                Any::from(std::collections::HashMap::from([(
                    "href".to_owned(),
                    Any::from("https://a.test"),
                )])),
            )]);
            t.insert_with_attributes(&mut txn, 3, "there", link);
            t.insert(&mut txn, 0, "removed");
            t.remove_range(&mut txn, 0, 7);
            content.push_back(&mut txn, XmlElementPrelim::empty("divider"));
        }
        let state = doc
            .transact()
            .encode_state_as_update_v1(&StateVector::default());
        assert_eq!(
            page_json(&state, &[]).unwrap(),
            json!({"type": "doc", "content": [
                {"type": "heading", "attrs": {"level": 2}, "content": [
                    {"type": "text", "text": "Hi "},
                    {"type": "text", "text": "there", "marks": [{"type": "link", "attrs": {"href": "https://a.test"}}]},
                ]},
                {"type": "divider"},
            ]})
        );
    }
}
