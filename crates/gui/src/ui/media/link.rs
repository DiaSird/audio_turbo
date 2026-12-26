//! URL detection and Open Graph link previews.

use super::{
    DISPLAY_MAX, HTML_LIMIT, HTTP_TIMEOUT, LinkPreview, PREVIEW_IMAGE_LIMIT, PREVIEW_MAX,
    to_color_image,
};
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

/// Finds `http(s)://` URLs in `text` and returns their byte ranges.
pub fn find_urls(text: &str) -> Vec<std::ops::Range<usize>> {
    let mut out = Vec::new();
    let mut search = 0;
    while let Some(rel) = ["https://", "http://"]
        .iter()
        .filter_map(|p| text[search..].find(p))
        .min()
    {
        let start = search + rel;
        let rest = &text[start..];
        let mut end = start
            + rest
                .find(|c: char| c.is_whitespace() || "<>\"'`「」（）、。".contains(c))
                .unwrap_or(rest.len());
        // Trailing punctuation is usually not part of the URL.
        while end > start && text[..end].ends_with(['.', ',', '!', '?', ':', ';', ')', ']']) {
            // Keep a closing parenthesis that has a matching opening one
            // (e.g. Wikipedia links).
            if text[..end].ends_with(')')
                && text[start..end].matches('(').count() >= text[start..end].matches(')').count()
            {
                break;
            }
            end -= 1;
        }
        let scheme_len = if rest.starts_with("https://") { 8 } else { 7 };
        if end > start + scheme_len {
            out.push(start..end);
        }
        search = end.max(start + scheme_len);
    }
    out
}

fn http_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(HTTP_TIMEOUT))
        .max_redirects(5)
        .tls_config(
            TlsConfig::builder()
                .provider(TlsProvider::NativeTls)
                .root_certs(RootCerts::PlatformVerifier)
                .build(),
        )
        .user_agent(concat!(
            "audio_turbo/",
            env!("CARGO_PKG_VERSION"),
            " (link preview)"
        ))
        .build()
        .into()
}

pub(super) fn link_preview(url: &str) -> anyhow::Result<Option<LinkPreview>> {
    let agent = http_agent();
    let mut resp = agent.get(url).call()?;
    let content_type = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let host = host_of(url).unwrap_or_default();

    if content_type.starts_with("image/") {
        let bytes = resp
            .body_mut()
            .with_config()
            .limit(PREVIEW_IMAGE_LIMIT)
            .read_to_vec()?;
        let img = image::load_from_memory(&bytes)?;
        return Ok(Some(LinkPreview {
            site: host,
            title: None,
            description: None,
            image: Some(to_color_image(&img, DISPLAY_MAX)),
            is_image: true,
        }));
    }
    if !content_type.contains("html") {
        return Ok(None);
    }
    let body = resp
        .body_mut()
        .with_config()
        .limit(HTML_LIMIT)
        .read_to_vec();
    // A page larger than the limit still has its <head> in the first part.
    let body = match body {
        Ok(b) => b,
        Err(_) => return Ok(None),
    };
    let html = String::from_utf8_lossy(&body);
    let meta = parse_meta(&html);
    if meta.title.is_none() && meta.description.is_none() && meta.image.is_none() {
        return Ok(None);
    }
    let image = meta.image.as_deref().and_then(|src| {
        let abs = absolutize(url, src)?;
        let mut r = agent.get(&abs).call().ok()?;
        let bytes = r
            .body_mut()
            .with_config()
            .limit(PREVIEW_IMAGE_LIMIT)
            .read_to_vec()
            .ok()?;
        let img = image::load_from_memory(&bytes).ok()?;
        Some(to_color_image(&img, PREVIEW_MAX))
    });
    Ok(Some(LinkPreview {
        site: meta.site.unwrap_or(host),
        title: meta.title,
        description: meta.description,
        image,
        is_image: false,
    }))
}

/// Metadata found in an HTML document.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct PageMeta {
    /// `og:site_name`.
    pub site: Option<String>,
    /// `og:title`, `twitter:title` or `<title>`.
    pub title: Option<String>,
    /// `og:description`, `twitter:description` or `description`.
    pub description: Option<String>,
    /// `og:image` or `twitter:image` (may be relative).
    pub image: Option<String>,
}

/// Extracts Open Graph / Twitter card / basic metadata from HTML.
pub fn parse_meta(html: &str) -> PageMeta {
    let lower = html.to_ascii_lowercase();
    let mut meta = PageMeta::default();
    let mut pos = 0;
    while let Some(rel) = lower[pos..].find("<meta") {
        let start = pos + rel;
        let Some(len) = lower[start..].find('>') else {
            break;
        };
        let attrs = parse_attrs(&html[start + 5..start + len]);
        pos = start + len;
        let get = |name: &str| {
            attrs
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.clone())
        };
        let (Some(key), Some(content)) = (get("property").or_else(|| get("name")), get("content"))
        else {
            continue;
        };
        let content = decode_entities(content.trim());
        if content.is_empty() {
            continue;
        }
        let slot = match key.to_ascii_lowercase().as_str() {
            "og:site_name" => &mut meta.site,
            "og:title" | "twitter:title" => &mut meta.title,
            "og:description" | "twitter:description" | "description" => &mut meta.description,
            "og:image"
            | "og:image:url"
            | "og:image:secure_url"
            | "twitter:image"
            | "twitter:image:src" => &mut meta.image,
            _ => continue,
        };
        // The first (Open Graph) value wins.
        slot.get_or_insert(content);
    }
    if meta.title.is_none()
        && let Some(s) = lower.find("<title")
        && let Some(gt) = lower[s..].find('>')
        && let Some(e) = lower[s + gt..].find("</title")
    {
        let t = decode_entities(html[s + gt + 1..s + gt + e].trim());
        if !t.is_empty() {
            meta.title = Some(t);
        }
    }
    meta
}

/// Parses `key="value"` pairs of a tag (keys lower-cased).
fn parse_attrs(s: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut chars = s.char_indices().peekable();
    while let Some(&(i, c)) = chars.peek() {
        if c.is_whitespace() || c == '/' {
            chars.next();
            continue;
        }
        // Key.
        let mut end = i;
        while let Some(&(j, c)) = chars.peek() {
            if c == '=' || c.is_whitespace() || c == '/' {
                break;
            }
            end = j + c.len_utf8();
            chars.next();
        }
        let key = s[i..end].to_ascii_lowercase();
        while chars.peek().is_some_and(|&(_, c)| c.is_whitespace()) {
            chars.next();
        }
        if chars.peek().is_none_or(|&(_, c)| c != '=') {
            out.push((key, String::new()));
            continue;
        }
        chars.next(); // '='
        while chars.peek().is_some_and(|&(_, c)| c.is_whitespace()) {
            chars.next();
        }
        let value = match chars.peek() {
            Some(&(j, q @ ('"' | '\''))) => {
                chars.next();
                let start = j + 1;
                let mut end = s.len();
                for (k, c) in chars.by_ref() {
                    if c == q {
                        end = k;
                        break;
                    }
                }
                &s[start..end.max(start)]
            }
            Some(&(j, _)) => {
                let mut end = s.len();
                while let Some(&(k, c)) = chars.peek() {
                    if c.is_whitespace() {
                        end = k;
                        break;
                    }
                    chars.next();
                }
                &s[j..end]
            }
            None => "",
        };
        out.push((key, value.to_owned()));
    }
    out
}

/// Decodes the HTML entities that commonly appear in metadata.
fn decode_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp..];
        let Some(semi) = rest[..rest.len().min(12)].find(';') else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let entity = &rest[1..semi];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            _ => entity
                .strip_prefix("#x")
                .or_else(|| entity.strip_prefix("#X"))
                .and_then(|h| u32::from_str_radix(h, 16).ok())
                .or_else(|| entity.strip_prefix('#').and_then(|d| d.parse().ok()))
                .and_then(char::from_u32),
        };
        match decoded {
            Some(c) => {
                out.push(c);
                rest = &rest[semi + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// `https://example.com/a/b` -> `example.com`.
pub fn host_of(url: &str) -> Option<String> {
    let after = url.split_once("://")?.1;
    let host = after.split(['/', '?', '#']).next()?;
    let host = host.rsplit_once('@').map_or(host, |(_, h)| h);
    Some(host.to_owned())
}

/// Resolves `src` (absolute, protocol-relative, root-relative or relative)
/// against the page URL `base`.
fn absolutize(base: &str, src: &str) -> Option<String> {
    let src = src.trim();
    if src.starts_with("http://") || src.starts_with("https://") {
        return Some(src.to_owned());
    }
    let (scheme, after) = base.split_once("://")?;
    if let Some(rest) = src.strip_prefix("//") {
        return Some(format!("{scheme}://{rest}"));
    }
    let host_end = after.find(['/', '?', '#']).unwrap_or(after.len());
    let origin = format!("{scheme}://{}", &after[..host_end]);
    if src.starts_with('/') {
        return Some(format!("{origin}{src}"));
    }
    let path = after[host_end..].split(['?', '#']).next().unwrap_or("");
    let dir = path.rsplit_once('/').map_or("", |(d, _)| d);
    Some(format!("{origin}{dir}/{src}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_urls() {
        let t = "see https://example.com/a?b=1, and (http://x.org/wiki/Foo_(bar)). 「https://日本.jp/」";
        let urls: Vec<_> = find_urls(t).into_iter().map(|r| &t[r]).collect();
        assert_eq!(
            urls,
            [
                "https://example.com/a?b=1",
                "http://x.org/wiki/Foo_(bar)",
                "https://日本.jp/"
            ]
        );
        assert!(find_urls("https:// nothing").is_empty());
    }

    #[test]
    fn parses_open_graph() {
        let html = r#"<html><head><title>Fallback</title>
            <meta property="og:title" content="Tom &amp; Jerry">
            <meta name='description' content='Desc &#x27;quoted&#39;'>
            <meta content="/img/a.png" property="og:image" />
            <meta property="og:site_name" content=Example>
            </head></html>"#;
        let m = parse_meta(html);
        assert_eq!(m.title.as_deref(), Some("Tom & Jerry"));
        assert_eq!(m.description.as_deref(), Some("Desc 'quoted'"));
        assert_eq!(m.image.as_deref(), Some("/img/a.png"));
        assert_eq!(m.site.as_deref(), Some("Example"));
        assert_eq!(
            parse_meta("<title>Only &lt;title&gt;</title>")
                .title
                .as_deref(),
            Some("Only <title>")
        );
    }

    #[test]
    fn resolves_relative_urls() {
        let base = "https://example.com/news/item?id=3";
        assert_eq!(
            absolutize(base, "/a.png").unwrap(),
            "https://example.com/a.png"
        );
        assert_eq!(
            absolutize(base, "a.png").unwrap(),
            "https://example.com/news/a.png"
        );
        assert_eq!(
            absolutize(base, "//cdn.x/a.png").unwrap(),
            "https://cdn.x/a.png"
        );
        assert_eq!(
            absolutize(base, "http://o/a.png").unwrap(),
            "http://o/a.png"
        );
        assert_eq!(host_of(base).unwrap(), "example.com");
    }

    /// Hits the network; run with `cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn fetches_real_previews() {
        let page = link_preview("https://www.rust-lang.org/").unwrap().unwrap();
        assert!(page.title.is_some(), "no title");
        assert!(!page.is_image);
        let img = link_preview("https://www.rust-lang.org/static/images/rust-social.jpg")
            .unwrap()
            .unwrap();
        assert!(img.is_image && img.image.is_some());
    }
}
