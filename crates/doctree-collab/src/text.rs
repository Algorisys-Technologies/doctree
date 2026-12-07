//! The plain text of a page, for full-text search.

use yrs::types::text::YChange;
use yrs::{Out, ReadTxn, Text, Transact, XmlFragment, XmlOut, XmlTextRef};

use crate::{CollabError, load};

/// At most this much of a page is indexed.
const MAX_CHARS: usize = 200_000;

/// A page doc's text, one block per line. Formatting is dropped.
pub fn plain_text(state: &[u8]) -> Result<String, CollabError> {
    let doc = load(state, &[])?;
    let txn = doc.transact();
    let mut out = String::new();
    let Some(content) = txn.get_xml_fragment("content") else {
        return Ok(out);
    };
    for block in content.children(&txn) {
        let mut line = String::new();
        match block {
            XmlOut::Element(el) => {
                for node in el.successors(&txn) {
                    if let XmlOut::Text(t) = node {
                        push_text(&mut line, &t, &txn);
                    }
                }
            }
            XmlOut::Text(t) => push_text(&mut line, &t, &txn),
            XmlOut::Fragment(_) => {}
        }
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(line);
        if out.len() >= MAX_CHARS {
            let mut end = MAX_CHARS;
            while !out.is_char_boundary(end) {
                end -= 1;
            }
            out.truncate(end);
            break;
        }
    }
    Ok(out)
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
}
