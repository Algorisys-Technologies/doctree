//! Pages as standalone HTML files, made from their Markdown.
//!
//! The HTML is safe to open anywhere: raw HTML in the Markdown is shown as
//! text, links keep only http(s), mailto and in-page targets, and pictures are
//! inlined (stored ones as data URLs) or dropped for their description.

use std::collections::HashMap;

use pulldown_cmark::{CowStr, Event, Options, Parser, Tag, TagEnd};
use pulldown_cmark_escape::escape_html;
use uuid::Uuid;

use crate::AppState;

/// Stored pictures inlined at most, each and altogether.
const MAX_PICTURE: i64 = 5 * 1024 * 1024;
const MAX_PICTURES: i64 = 25 * 1024 * 1024;

const STYLE: &str = r#"
:root { color-scheme: light dark; }
body { margin: 0; font: 16px/1.6 system-ui, -apple-system, "Segoe UI", sans-serif; color: #1f2328; background: #fff; }
article { max-width: 760px; margin: 0 auto; padding: 48px 24px 96px; }
h1, h2, h3 { line-height: 1.25; margin: 1.6em 0 0.5em; }
h1.title { margin-top: 0; font-size: 2.25rem; }
p, ul, ol, blockquote, pre, table, figure { margin: 0.5em 0; }
a { color: #0969da; }
img { max-width: 100%; height: auto; border-radius: 6px; }
blockquote { border-left: 3px solid #d0d7de; padding: 2px 14px; color: #57606a; }
code { font: 0.875em ui-monospace, SFMono-Regular, Menlo, monospace; background: #f6f8fa; padding: 1px 4px; border-radius: 4px; }
pre { background: #f6f8fa; padding: 12px 14px; border-radius: 6px; overflow-x: auto; }
pre code { background: none; padding: 0; }
table { border-collapse: collapse; width: 100%; font-size: 0.9375rem; }
th, td { border: 1px solid #d0d7de; padding: 6px 10px; text-align: left; vertical-align: top; }
th { background: #f6f8fa; }
hr { border: 0; border-top: 1px solid #d0d7de; margin: 1.5em 0; }
li input[type=checkbox] { margin-right: 6px; }
.math { font-family: "Latin Modern Math", "Cambria Math", serif; }
.math-display { display: block; text-align: center; margin: 0.75em 0; }
@media (prefers-color-scheme: dark) {
  body { color: #e6edf3; background: #0d1117; }
  a { color: #4493f8; }
  blockquote { border-color: #3d444d; color: #9198a1; }
  code, pre, th { background: #161b22; }
  th, td, hr { border-color: #3d444d; }
}
@media print { article { padding: 0; } a { color: inherit; } pre, blockquote, table, img { break-inside: avoid; } }
"#;

fn options() -> Options {
    Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_MATH
}

fn safe_link(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("mailto:")
        || lower.starts_with('#')
}

fn safe_picture(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || ["png", "jpeg", "gif", "webp", "avif"]
            .iter()
            .any(|t| lower.starts_with(&format!("data:image/{t};base64,")))
}

/// The pictures a page's Markdown shows (their addresses, once each).
pub fn pictures(markdown: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for event in Parser::new_ext(markdown, options()) {
        if let Event::Start(Tag::Image { dest_url, .. }) = event
            && !out.iter().any(|u| u == dest_url.as_ref())
        {
            out.push(dest_url.into_string());
        }
    }
    out
}

/// A page as a standalone HTML document. `pictures` maps picture addresses
/// to what to show instead (data URLs of stored pictures).
pub fn page_html(title: &str, markdown: &str, pictures: &HashMap<String, String>) -> String {
    let mut events = Vec::new();
    // Links that are not kept: their text stays, without the link.
    let mut dropped_links = 0usize;
    let mut skip_image = 0usize;
    for event in Parser::new_ext(markdown, options()) {
        match event {
            Event::Html(h) | Event::InlineHtml(h) => events.push(Event::Text(h)),
            Event::Start(Tag::Link {
                link_type,
                dest_url,
                title,
                id,
            }) => {
                if safe_link(&dest_url) {
                    events.push(Event::Start(Tag::Link {
                        link_type,
                        dest_url,
                        title,
                        id,
                    }));
                } else {
                    dropped_links += 1;
                    events.push(Event::Start(Tag::Emphasis));
                }
            }
            Event::End(TagEnd::Link) if dropped_links > 0 => {
                dropped_links -= 1;
                events.push(Event::End(TagEnd::Emphasis));
            }
            Event::Start(Tag::Image {
                link_type,
                dest_url,
                title,
                id,
            }) => {
                let src = pictures
                    .get(dest_url.as_ref())
                    .cloned()
                    .unwrap_or_else(|| dest_url.to_string());
                if safe_picture(&src) {
                    events.push(Event::Start(Tag::Image {
                        link_type,
                        dest_url: CowStr::from(src),
                        title,
                        id,
                    }));
                } else {
                    // Its description instead, as text.
                    skip_image += 1;
                }
            }
            Event::End(TagEnd::Image) if skip_image > 0 => skip_image -= 1,
            Event::InlineMath(tex) => {
                let mut s = String::from("<span class=\"math\">");
                let _ = escape_html(&mut s, &tex);
                s.push_str("</span>");
                events.push(Event::InlineHtml(CowStr::from(s)));
            }
            Event::DisplayMath(tex) => {
                let mut s = String::from("<span class=\"math math-display\">");
                let _ = escape_html(&mut s, &tex);
                s.push_str("</span>");
                events.push(Event::InlineHtml(CowStr::from(s)));
            }
            other => events.push(other),
        }
    }
    let mut body = String::new();
    pulldown_cmark::html::push_html(&mut body, events.into_iter());
    let mut escaped_title = String::new();
    let _ = escape_html(
        &mut escaped_title,
        if title.is_empty() { "Untitled" } else { title },
    );
    format!(
        "<!doctype html>\n<html>\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<title>{escaped_title}</title>\n<style>{STYLE}</style>\n</head>\n<body>\n<article>\n<h1 class=\"title\">{escaped_title}</h1>\n{body}</article>\n</body>\n</html>\n"
    )
}

/// Data URLs for the stored pictures among `srcs` (of this workspace), within the size limits.
pub async fn stored_pictures(
    state: &AppState,
    workspace: Uuid,
    srcs: &[String],
) -> HashMap<String, String> {
    use base64::Engine as _;
    let mut out = HashMap::new();
    let Ok(db) = state.db() else {
        return out;
    };
    let prefix = format!("doctree-file:{workspace}/");
    let mut total = 0i64;
    for src in srcs {
        let Some(id) = src
            .strip_prefix(&prefix)
            .and_then(|id| Uuid::parse_str(id).ok())
        else {
            continue;
        };
        let Ok(Some(row)) = doctree_db::file(db, workspace, id).await else {
            continue;
        };
        if !row.content_type.starts_with("image/")
            || row.size_bytes > MAX_PICTURE
            || total + row.size_bytes > MAX_PICTURES
        {
            continue;
        }
        let path = object_store::path::Path::from(row.object_key.as_str());
        let Ok(got) = state.files.get(&path).await else {
            continue;
        };
        let Ok(bytes) = got.bytes().await else {
            continue;
        };
        total += row.size_bytes;
        out.insert(
            src.clone(),
            format!(
                "data:{};base64,{}",
                row.content_type,
                base64::engine::general_purpose::STANDARD.encode(&bytes)
            ),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_become_html() {
        let md = "## Plan\n\n- [x] Book rooms\n- [ ] Print *badges*\n\n| Who | When |\n| --- | --- |\n| Ana | 9am |\n\n$$\nE = mc^2\n$$\n\n![Map](doctree-file:ws/1)\n";
        let mut pics = HashMap::new();
        pics.insert(
            "doctree-file:ws/1".to_owned(),
            "data:image/png;base64,AAAA".to_owned(),
        );
        let html = page_html("Offsite <2027>", md, &pics);
        assert!(
            html.contains("<title>Offsite &lt;2027&gt;</title>"),
            "{html}"
        );
        assert!(html.contains("<h2>Plan</h2>"));
        assert!(
            html.contains("<input disabled=\"\" type=\"checkbox\" checked=\"\"/>"),
            "{html}"
        );
        assert!(html.contains("<td>Ana</td>"));
        assert!(
            html.contains("<span class=\"math math-display\">\nE = mc^2\n</span>")
                || html.contains("E = mc^2")
        );
        assert!(
            html.contains("<img src=\"data:image/png;base64,AAAA\" alt=\"Map\""),
            "{html}"
        );
        assert_eq!(pictures(md), vec!["doctree-file:ws/1"]);
    }

    #[test]
    fn nothing_unsafe_gets_through() {
        let md = "<script>alert(1)</script>\n\nHi <img src=x onerror=alert(1)> [click](javascript:alert(1)) [ok](https://example.com)\n\n![x](javascript:alert(1)) ![y](data:text/html;base64,PHNjcmlwdD4=) ![gone](doctree-file:ws/missing)\n";
        let html = page_html("t", md, &HashMap::new());
        let body = &html[html.find("<article>").unwrap()..];
        assert!(!body.contains("<script"), "{body}");
        assert!(!body.contains("<img src=\"x\""), "{body}");
        assert!(!body.to_lowercase().contains("javascript:"), "{body}");
        assert!(!body.contains("data:text/html"), "{body}");
        assert!(body.contains("&lt;script&gt;"), "{body}");
        assert!(body.contains("<em>click</em>"), "{body}");
        assert!(
            body.contains("<a href=\"https://example.com\">ok</a>"),
            "{body}"
        );
        assert!(body.contains("gone"), "{body}");
    }
}
