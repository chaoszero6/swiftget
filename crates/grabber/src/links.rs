//! Finds the addresses in a web page or style sheet, and swaps them for others.
use lol_html::{element, html_content::ContentType, text, AsciiCompatibleEncoding, HtmlRewriter, Settings};
use reqwest::Url;
use std::cell::RefCell;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Something to click on.
    Link,
    /// Part of the page: pictures, styles, scripts.
    Part,
}

/// Called with every address; may return a replacement.
pub type Visit<'a> = dyn FnMut(Kind, &Url) -> Option<String> + 'a;

/// Attributes that hold one address.
fn attributes(tag: &str) -> (&'static [&'static str], Kind) {
    match tag {
        "a" | "area" => (&["href"], Kind::Link),
        "iframe" | "frame" => (&["src"], Kind::Link),
        "img" => (&["src", "data-src"], Kind::Part),
        "video" => (&["src", "poster"], Kind::Part),
        "source" | "audio" | "track" | "embed" | "script" | "input" => (&["src"], Kind::Part),
        "object" => (&["data"], Kind::Part),
        _ => (&[], Kind::Part),
    }
}

fn swap(raw: &str, base: &Url, kind: Kind, visit: &mut Visit) -> Option<String> {
    let raw = raw.trim().replace("&amp;", "&").replace("&#38;", "&").replace("&#038;", "&");
    if raw.is_empty() || raw.starts_with('#') {
        return None;
    }
    let mut url = base.join(&raw).ok()?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return None;
    }
    let fragment = url.fragment().map(str::to_string);
    url.set_fragment(None);
    let new = visit(kind, &url)?;
    Some(match fragment {
        Some(f) => format!("{new}#{f}"),
        None => new,
    })
}

/// A list such as `small.jpg 1x, large.jpg 2x`.
fn swap_set(raw: &str, base: &Url, visit: &mut Visit) -> Option<String> {
    if raw.contains("data:") {
        return None;
    }
    let mut changed = false;
    let parts: Vec<String> = raw
        .split(',')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (url, size) = p.split_once(char::is_whitespace).unwrap_or((p, ""));
            match swap(url, base, Kind::Part, visit) {
                Some(new) => {
                    changed = true;
                    format!("{new} {size}").trim_end().to_string()
                }
                None => p.to_string(),
            }
        })
        .collect();
    changed.then(|| parts.join(", "))
}

pub fn css(text: &str, base: &Url, visit: &mut Visit) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    loop {
        // ASCII lowercasing keeps every position the same.
        let low = rest.to_ascii_lowercase();
        let (at, skip) = match (low.find("url("), low.find("@import")) {
            (Some(u), Some(i)) if i < u && !low[i + 7..u].trim().is_empty() => (i, 7),
            (Some(u), _) => (u, 4),
            (None, Some(i)) => (i, 7),
            (None, None) => break,
        };
        let from = at + skip;
        let from = from + (rest[from..].len() - rest[from..].trim_start().len());
        let body = &rest[from..];
        let quote = body.chars().next().filter(|c| matches!(c, '"' | '\''));
        let start = from + quote.map_or(0, |_| 1);
        let end = match (quote, skip) {
            (Some(q), _) => rest[start..].find(q),
            (None, 4) => rest[start..].find(')'),
            // An @import followed by something unexpected.
            _ => None,
        };
        let Some(end) = end.map(|e| start + e) else {
            out.push_str(&rest[..from]);
            rest = &rest[from..];
            continue;
        };
        match swap(&rest[start..end], base, Kind::Part, visit) {
            Some(new) if quote.is_none() => {
                out.push_str(&rest[..start]);
                out.push_str(&format!("\"{new}\""));
            }
            Some(new) => {
                out.push_str(&rest[..start]);
                out.push_str(&new);
            }
            None => out.push_str(&rest[..end]),
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

/// Returns the page with replacements made. `offline` also drops what stops a saved copy from working.
pub fn html(
    page: &[u8],
    charset: Option<&str>,
    base: &Url,
    offline: bool,
    visit: &mut Visit,
) -> Result<Vec<u8>, String> {
    let known = charset
        .and_then(|c| encoding_rs::Encoding::for_label(c.as_bytes()))
        .and_then(AsciiCompatibleEncoding::new);
    let base = RefCell::new(base.clone());
    let visit = RefCell::new(visit);
    let style = RefCell::new(String::new());
    let mut out = Vec::with_capacity(page.len());
    let on_element = element!("*", |el| {
        let tag = el.tag_name();
        if tag == "base" {
            let new = el.get_attribute("href").and_then(|h| base.borrow().join(h.trim()).ok());
            if let Some(new) = new {
                *base.borrow_mut() = new;
            }
            if offline {
                el.remove();
            }
            return Ok(());
        }
        let base = base.borrow();
        let mut visit = visit.borrow_mut();
        let (names, kind) = attributes(&tag);
        for name in names {
            if let Some(new) = el.get_attribute(name).and_then(|v| swap(&v, &base, kind, *visit)) {
                el.set_attribute(name, &new)?;
            }
        }
        if tag == "link" {
            let rel = el.get_attribute("rel").unwrap_or_default().to_ascii_lowercase();
            let kind = if rel.split_whitespace().any(|r| matches!(r, "stylesheet" | "icon" | "preload" | "apple-touch-icon")) {
                Some(Kind::Part)
            } else {
                matches!(rel.as_str(), "next" | "prev").then_some(Kind::Link)
            };
            let new = kind.and_then(|k| swap(&el.get_attribute("href")?, &base, k, *visit));
            if let Some(new) = new {
                el.set_attribute("href", &new)?;
            }
        }
        if let Some(new) = el.get_attribute("srcset").and_then(|v| swap_set(&v, &base, *visit)) {
            el.set_attribute("srcset", &new)?;
        }
        if let Some(v) = el.get_attribute("style").filter(|v| v.contains("url(")) {
            // Quotes inside the attribute would end it early.
            let new = css(&v.replace("&quot;", "'"), &base, *visit).replace('"', "'");
            el.set_attribute("style", &new)?;
        }
        if offline {
            // Changed files no longer match their checksums.
            el.remove_attribute("integrity");
            el.remove_attribute("crossorigin");
            let policy = el.get_attribute("http-equiv").unwrap_or_default();
            if tag == "meta" && policy.eq_ignore_ascii_case("content-security-policy") {
                el.remove();
            }
        }
        Ok(())
    });
    let on_style = text!("style", |t| {
        style.borrow_mut().push_str(t.as_str());
        if t.last_in_text_node() {
            let all = std::mem::take(&mut *style.borrow_mut());
            let new = css(&all, &base.borrow(), *visit.borrow_mut());
            t.replace(&new, ContentType::Html);
        } else {
            t.remove();
        }
        Ok(())
    });
    let settings = Settings::new()
        .append_element_content_handler(on_element)
        .append_element_content_handler(on_style)
        .with_encoding(known.unwrap_or_else(AsciiCompatibleEncoding::utf_8))
        .with_adjust_charset_on_meta_tag(known.is_none())
        .with_strict(false);
    let mut rewriter = HtmlRewriter::new(settings, |c: &[u8]| out.extend_from_slice(c));
    rewriter.write(page).map_err(|e| e.to_string())?;
    rewriter.end().map_err(|e| e.to_string())?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(page: &str) -> (Vec<String>, String) {
        let mut all = Vec::new();
        let base = Url::parse("http://a.test/dir/page.html").unwrap();
        let out = html(page.as_bytes(), None, &base, true, &mut |kind, url| {
            all.push(format!("{kind:?} {url}"));
            Some(format!("new{}", all.len()))
        });
        (all, String::from_utf8(out.unwrap()).unwrap())
    }

    #[test]
    fn finds_and_swaps_addresses() {
        let (all, out) = seen(
            "<a href='x?a=1&amp;b=2#part'>x</a><img srcset='s.png 1x, l.png 2x'><a href='mailto:a@b'>m</a>\
             <a href='#top'>t</a><style>@import \"i.css\"; b{background:url( c.png )}</style>\
             <p style=\"background:url('d.png')\"><link rel=canonical href=z>",
        );
        let want = [
            "Link http://a.test/dir/x?a=1&b=2", "Part http://a.test/dir/s.png", "Part http://a.test/dir/l.png",
            "Part http://a.test/dir/i.css", "Part http://a.test/dir/c.png", "Part http://a.test/dir/d.png",
        ];
        assert_eq!(all, want);
        assert!(out.contains("new1#part") && out.contains("new2 1x, new3 2x"), "{out}");
        assert!(out.contains("@import \"new4\"; b{background:url( \"new5\")}"), "{out}");
        assert!(out.contains("url('new6')") && out.contains("mailto:a@b") && out.contains("'#top'"), "{out}");
    }

    #[test]
    fn follows_the_base_address() {
        let (all, out) = seen("<base href='http://b.test/q/'><img src=i.png>");
        assert_eq!(all, ["Part http://b.test/q/i.png"]);
        assert!(!out.contains("<base"));
    }

    #[test]
    fn survives_broken_styles() {
        let base = Url::parse("http://a.test/").unwrap();
        for bad in ["url(", "@import", "@import url(", "a{b:url('x}", "é url( é", "@import x; url(y)"] {
            css(bad, &base, &mut |_, _| Some("n".into()));
        }
        let kept = css("a{b:url(data:image/png;base64,AA)}", &base, &mut |_, _| Some("n".into()));
        assert_eq!(kept, "a{b:url(data:image/png;base64,AA)}");
    }
}
