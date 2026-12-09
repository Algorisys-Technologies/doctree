//! Link previews for bookmark blocks: a page's title, description, picture
//! and icon, read from its HTML.
//!
//! The server fetches URLs people give it, so it guards against being used to
//! reach what it should not (SSRF): http(s) only, on the usual ports; every
//! address the name resolves to must be public, and the connection goes to the
//! address that was checked (so the name cannot change in between); redirects
//! are followed by hand, a few at most, each checked the same way; only HTML
//! is read, and only its start.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use regex::Regex;
use reqwest::Url;
use serde::Serialize;

const TIMEOUT: Duration = Duration::from_secs(5);
const MAX_BYTES: usize = 512 * 1024;
const MAX_REDIRECTS: usize = 3;
const CACHE_FOR: Duration = Duration::from_secs(6 * 3600);
const CACHE_SIZE: usize = 2000;

#[derive(Debug, Clone, Default, PartialEq, Serialize, utoipa::ToSchema)]
pub struct LinkPreview {
    /// The page's address, after redirects.
    pub url: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub site_name: Option<String>,
    /// A picture for the page (absolute URL).
    pub image: Option<String>,
    /// The site's icon (absolute URL).
    pub icon: Option<String>,
}

#[derive(Debug, PartialEq)]
pub enum PreviewError {
    /// Not an http(s) URL on a usual port.
    BadUrl,
    /// It leads somewhere private (or the name does not resolve).
    Blocked,
    /// The site did not answer well.
    Unreachable(String),
}

/// Whether the server may connect to this address: public unicast only.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, c, _] = v4.octets();
            !(v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_multicast()
                || v4.is_unspecified()
                || v4.is_documentation()
                || a == 0
                || (a == 100 && (64..128).contains(&b)) // shared address space (CGNAT)
                || (a == 192 && b == 0 && c == 0) // IETF protocol assignments
                || (a == 198 && (b == 18 || b == 19)) // benchmarking
                || a >= 240) // reserved
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_public(IpAddr::V4(v4));
            }
            let first = v6.segments()[0];
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (first & 0xfe00) == 0xfc00 // unique local
                || (first & 0xffc0) == 0xfe80 // link-local
                || (first == 0x2001 && v6.segments()[1] == 0xdb8) // documentation
                || first == 0x64 // NAT64 (could reach private IPv4)
                || first == 0x2002) // 6to4 (likewise)
        }
    }
}

/// A URL the server may fetch: http(s), port 80 or 443, a host.
fn checked_url(url: &str) -> Result<Url, PreviewError> {
    let url = Url::parse(url.trim()).map_err(|_| PreviewError::BadUrl)?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none_or(str::is_empty) {
        return Err(PreviewError::BadUrl);
    }
    if !matches!(url.port_or_known_default(), Some(80 | 443))
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(PreviewError::BadUrl);
    }
    Ok(url)
}

/// The address to connect to: every address of the host must be public.
pub async fn public_address(url: &Url) -> Result<SocketAddr, PreviewError> {
    let host = url.host_str().ok_or(PreviewError::BadUrl)?;
    let port = url.port_or_known_default().ok_or(PreviewError::BadUrl)?;
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let addrs: Vec<SocketAddr> = match host.parse::<IpAddr>() {
        Ok(ip) => vec![SocketAddr::new(ip, port)],
        Err(_) => tokio::time::timeout(TIMEOUT, tokio::net::lookup_host((host, port)))
            .await
            .map_err(|_| PreviewError::Blocked)?
            .map_err(|_| PreviewError::Blocked)?
            .collect(),
    };
    if addrs.is_empty() || !addrs.iter().all(|a| is_public(a.ip())) {
        return Err(PreviewError::Blocked);
    }
    Ok(addrs[0])
}

/// Fetch a page's preview (from the cache when it is fresh).
pub async fn preview(url: &str) -> Result<LinkPreview, PreviewError> {
    let start = checked_url(url)?;
    let key = start.to_string();
    if let Some(hit) = cache_get(&key) {
        return Ok(hit);
    }
    let found = fetch(start).await?;
    cache_put(key, found.clone());
    Ok(found)
}

async fn fetch(mut url: Url) -> Result<LinkPreview, PreviewError> {
    for _ in 0..=MAX_REDIRECTS {
        let addr = public_address(&url).await?;
        let host = url.host_str().unwrap_or_default().to_owned();
        let client = reqwest::Client::builder()
            .timeout(TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            // Connect to the address that was checked, whatever DNS says now.
            .resolve(&host, addr)
            .user_agent("Mozilla/5.0 (compatible; DoctreeBot/1.0; link preview)")
            .build()
            .map_err(|e| PreviewError::Unreachable(e.to_string()))?;
        let res = client
            .get(url.clone())
            .header("accept", "text/html,application/xhtml+xml;q=0.9,*/*;q=0.1")
            .send()
            .await
            .map_err(|e| PreviewError::Unreachable(e.without_url().to_string()))?;
        if res.status().is_redirection() {
            let next = res
                .headers()
                .get("location")
                .and_then(|l| l.to_str().ok())
                .and_then(|l| url.join(l).ok())
                .ok_or_else(|| {
                    PreviewError::Unreachable("a redirect without a place to go".into())
                })?;
            url = checked_url(next.as_str())?;
            continue;
        }
        if !res.status().is_success() {
            return Err(PreviewError::Unreachable(format!(
                "the site answered {}",
                res.status().as_u16()
            )));
        }
        let html_type = res
            .headers()
            .get("content-type")
            .and_then(|t| t.to_str().ok())
            .is_none_or(|t| t.contains("html"));
        if !html_type {
            // A file (a PDF, a picture): its name is all there is.
            return Ok(LinkPreview {
                url: url.to_string(),
                title: url
                    .path_segments()
                    .and_then(|mut s| s.next_back())
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
                ..LinkPreview::default()
            });
        }
        let mut body = Vec::new();
        let mut stream = res.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk =
                chunk.map_err(|e| PreviewError::Unreachable(e.without_url().to_string()))?;
            body.extend_from_slice(&chunk);
            if body.len() >= MAX_BYTES {
                body.truncate(MAX_BYTES);
                break;
            }
        }
        return Ok(parse_html(&String::from_utf8_lossy(&body), &url));
    }
    Err(PreviewError::Unreachable("too many redirects".into()))
}

fn cache() -> &'static Mutex<HashMap<String, (Instant, LinkPreview)>> {
    static CACHE: OnceLock<Mutex<HashMap<String, (Instant, LinkPreview)>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

fn cache_get(key: &str) -> Option<LinkPreview> {
    let map = cache().lock().ok()?;
    map.get(key)
        .filter(|(at, _)| at.elapsed() < CACHE_FOR)
        .map(|(_, p)| p.clone())
}

fn cache_put(key: String, value: LinkPreview) {
    if let Ok(mut map) = cache().lock() {
        if map.len() >= CACHE_SIZE {
            map.retain(|_, (at, _)| at.elapsed() < CACHE_FOR);
            if map.len() >= CACHE_SIZE {
                map.clear();
            }
        }
        map.insert(key, (Instant::now(), value));
    }
}

/// Read a page's preview from its HTML (`base` resolves relative links).
pub fn parse_html(html: &str, base: &Url) -> LinkPreview {
    static TAG: OnceLock<Regex> = OnceLock::new();
    static ATTR: OnceLock<Regex> = OnceLock::new();
    static TITLE: OnceLock<Regex> = OnceLock::new();
    let tag = TAG.get_or_init(|| Regex::new(r"(?is)<(meta|link)\b([^>]*)>").unwrap());
    let attr = ATTR.get_or_init(|| {
        Regex::new(r#"(?is)([a-z][a-z0-9:_-]*)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'>]+))"#).unwrap()
    });
    let title_tag = TITLE.get_or_init(|| Regex::new(r"(?is)<title[^>]*>(.*?)</title>").unwrap());

    let mut meta: HashMap<String, String> = HashMap::new();
    let mut icon: Option<String> = None;
    for t in tag.captures_iter(html) {
        let attrs: HashMap<String, String> = attr
            .captures_iter(&t[2])
            .map(|a| {
                let v = a
                    .get(2)
                    .or(a.get(3))
                    .or(a.get(4))
                    .map_or("", |m| m.as_str());
                (a[1].to_ascii_lowercase(), decode_entities(v))
            })
            .collect();
        if t[1].eq_ignore_ascii_case("meta") {
            let key = attrs
                .get("property")
                .or(attrs.get("name"))
                .map(|k| k.to_ascii_lowercase());
            if let (Some(k), Some(v)) = (key, attrs.get("content")) {
                meta.entry(k).or_insert_with(|| v.trim().to_owned());
            }
        } else if let (Some(rel), Some(href)) = (attrs.get("rel"), attrs.get("href")) {
            let rel = rel.to_ascii_lowercase();
            if icon.is_none() && rel.split_whitespace().any(|r| r == "icon") {
                icon = Some(href.clone());
            }
        }
    }
    let pick = |keys: &[&str]| {
        keys.iter()
            .find_map(|k| meta.get(*k).filter(|v| !v.is_empty()).cloned())
            .map(|v| clip(&v, 300))
    };
    let absolute = |u: Option<String>| {
        u.and_then(|u| base.join(&u).ok())
            .filter(|u| matches!(u.scheme(), "http" | "https"))
            .map(|u| u.to_string())
    };
    let title = pick(&["og:title", "twitter:title"]).or_else(|| {
        title_tag
            .captures(html)
            .map(|c| {
                clip(
                    decode_entities(c[1].trim())
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                        .as_str(),
                    300,
                )
            })
            .filter(|t| !t.is_empty())
    });
    LinkPreview {
        url: base.to_string(),
        title,
        description: pick(&["og:description", "twitter:description", "description"]),
        site_name: pick(&["og:site_name", "application-name"]),
        image: absolute(pick(&["og:image", "og:image:url", "twitter:image"])),
        icon: absolute(icon.or_else(|| Some("/favicon.ico".into()))),
    }
}

fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_owned()
    } else {
        format!("{}…", s.chars().take(max).collect::<String>().trim_end())
    }
}

/// The entities pages use in titles and descriptions.
fn decode_entities(s: &str) -> String {
    static ENTITY: OnceLock<Regex> = OnceLock::new();
    let re = ENTITY.get_or_init(|| Regex::new(r"&(#[0-9]+|#x[0-9a-fA-F]+|[a-zA-Z]+);").unwrap());
    re.replace_all(s, |c: &regex::Captures| {
        let e = &c[1];
        let ch = if let Some(hex) = e.strip_prefix("#x").or(e.strip_prefix("#X")) {
            u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
        } else if let Some(dec) = e.strip_prefix('#') {
            dec.parse().ok().and_then(char::from_u32)
        } else {
            match e {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some(' '),
                "ndash" => Some('–'),
                "mdash" => Some('—'),
                "hellip" => Some('…'),
                _ => None,
            }
        };
        ch.map_or_else(|| c[0].to_owned(), |ch| ch.to_string())
    })
    .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_public_addresses_are_fetched() {
        for ip in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "224.0.0.1",
            "255.255.255.255",
            "::1",
            "fc00::1",
            "fe80::1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "64:ff9b::a00:1",
            "2002:a00:1::",
        ] {
            assert!(!is_public(ip.parse().unwrap()), "{ip} must be refused");
        }
        for ip in ["93.184.216.34", "1.1.1.1", "2606:4700:4700::1111"] {
            assert!(is_public(ip.parse().unwrap()), "{ip} is public");
        }
    }

    #[test]
    fn urls_are_http_on_usual_ports() {
        assert!(checked_url("https://example.com/a?b").is_ok());
        assert!(checked_url("http://example.com:80/").is_ok());
        for bad in [
            "ftp://example.com",
            "file:///etc/passwd",
            "https://example.com:8080/",
            "https://user:pw@example.com/",
            "javascript:alert(1)",
            "nope",
        ] {
            assert_eq!(checked_url(bad).err(), Some(PreviewError::BadUrl), "{bad}");
        }
    }

    #[tokio::test]
    async fn private_hosts_are_refused_before_connecting() {
        for url in [
            "http://127.0.0.1/",
            "http://localhost/",
            "http://[::1]/",
            "http://169.254.169.254/latest/meta-data/",
        ] {
            assert_eq!(
                preview(url).await.err(),
                Some(PreviewError::Blocked),
                "{url}"
            );
        }
    }

    #[test]
    fn previews_come_from_open_graph_then_the_page() {
        let base = Url::parse("https://example.com/post/1").unwrap();
        let html = r#"<html><head>
            <title>  Fallback
              title </title>
            <meta property="og:title" content="Tom &amp; Jerry&#39;s &quot;Big&quot; Day">
            <meta name='description' content='A day out.'>
            <META PROPERTY="og:image" CONTENT="/img/cover.png">
            <meta property="og:site_name" content="Example">
            <link rel="shortcut icon" href="//cdn.example.com/fav.png">
        </head></html>"#;
        let p = parse_html(html, &base);
        assert_eq!(p.title.as_deref(), Some("Tom & Jerry's \"Big\" Day"));
        assert_eq!(p.description.as_deref(), Some("A day out."));
        assert_eq!(p.site_name.as_deref(), Some("Example"));
        assert_eq!(
            p.image.as_deref(),
            Some("https://example.com/img/cover.png")
        );
        assert_eq!(p.icon.as_deref(), Some("https://cdn.example.com/fav.png"));

        let plain = parse_html("<title>Just &lt;a&gt; page</title>", &base);
        assert_eq!(plain.title.as_deref(), Some("Just <a> page"));
        assert_eq!(
            plain.icon.as_deref(),
            Some("https://example.com/favicon.ico")
        );
        // Pictures must be web addresses.
        let sneaky = parse_html(
            r#"<meta property="og:image" content="javascript:alert(1)">"#,
            &base,
        );
        assert_eq!(sneaky.image, None);
    }
}
