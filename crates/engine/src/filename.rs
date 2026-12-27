//! Safe file names from servers and URLs, which are untrusted input.
use percent_encoding::percent_decode_str;
use std::path::{Path, PathBuf};

pub fn from_response(disposition: Option<&str>, url: &reqwest::Url) -> String {
    let name = disposition.and_then(from_disposition).or_else(|| {
        let last = url.path_segments()?.rfind(|s| !s.is_empty())?;
        Some(percent_decode_str(last).decode_utf8_lossy().into_owned())
    });
    sanitize(&name.unwrap_or_default())
}

fn from_disposition(value: &str) -> Option<String> {
    let mut plain = None;
    for part in split_params(value) {
        let Some((key, val)) = part.split_once('=') else { continue };
        let val = val.trim().trim_matches('"');
        match key.trim().to_ascii_lowercase().as_str() {
            "filename*" => {
                let encoded = val.splitn(3, '\'').nth(2)?;
                return Some(percent_decode_str(encoded).decode_utf8_lossy().into_owned());
            }
            "filename" => plain = Some(val.to_string()),
            _ => {}
        }
    }
    plain
}

/// Splits on `;` outside quotes.
fn split_params(value: &str) -> Vec<&str> {
    let (mut out, mut from, mut quoted) = (Vec::new(), 0, false);
    for (i, c) in value.char_indices() {
        match c {
            '"' => quoted = !quoted,
            ';' if !quoted => {
                out.push(&value[from..i]);
                from = i + 1;
            }
            _ => {}
        }
    }
    out.push(&value[from..]);
    out
}

/// Drops directories and anything Windows or Linux cannot store.
pub fn sanitize(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let clean: String = base
        .chars()
        .map(|c| if c.is_control() || "<>:\"|?*".contains(c) { '_' } else { c })
        .collect();
    let clean = clean.trim().trim_matches('.').trim();
    let (stem, ext) = match clean.rsplit_once('.') {
        Some((s, e)) if e.len() <= 16 => (s, Some(e)),
        _ => (clean, None),
    };
    let mut short = String::new();
    for c in stem.chars() {
        if short.len() + c.len_utf8() > 180 {
            break;
        }
        short.push(c);
    }
    let device = short.split('.').next().unwrap_or("").to_ascii_uppercase();
    let numbered = device.len() == 4
        && (device.starts_with("COM") || device.starts_with("LPT"))
        && device.ends_with(|c: char| c.is_ascii_digit());
    if numbered || ["CON", "PRN", "AUX", "NUL"].contains(&device.as_str()) {
        short.insert(0, '_');
    }
    if short.is_empty() {
        short.push_str("download");
    }
    match ext {
        Some(e) => format!("{short}.{e}"),
        None => short,
    }
}

/// First of `name.ext`, `name (1).ext`, ... for which neither it nor its part file exists.
pub fn unique(dir: &Path, name: &str) -> PathBuf {
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) => (s, format!(".{e}")),
        None => (name, String::new()),
    };
    (0u32..)
        .map(|n| if n == 0 { dir.join(name) } else { dir.join(format!("{stem} ({n}){ext}")) })
        .find(|p| !p.exists() && !part_path(p).exists())
        .expect("an unused name exists")
}

pub fn part_path(target: &Path) -> PathBuf {
    let mut s = target.as_os_str().to_owned();
    s.push(".sgpart");
    s.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_cannot_escape_the_folder() {
        assert_eq!(sanitize("../../etc/passwd"), "passwd");
        assert_eq!(sanitize("..\\..\\evil.exe"), "evil.exe");
        assert_eq!(sanitize(".."), "download");
        assert_eq!(sanitize("CON.txt"), "_CON.txt");
        assert_eq!(sanitize("a:b?.zip"), "a_b_.zip");
    }

    #[test]
    fn reads_disposition_then_url() {
        let url = reqwest::Url::parse("https://x.test/a/my%20file.zip?x=1").unwrap();
        assert_eq!(from_response(None, &url), "my file.zip");
        assert_eq!(from_response(Some("attachment; filename=\"a;b.txt\""), &url), "a;b.txt");
        let star = "attachment; filename=x.txt; filename*=UTF-8''%e2%82%ac.txt";
        assert_eq!(from_response(Some(star), &url), "€.txt");
    }
}
