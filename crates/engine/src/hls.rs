//! Reads the qualities of an HLS stream directly. Anything unusual is left to yt-dlp.
use crate::{Choice, Error, Result, Source, Video};
use futures_util::StreamExt;
use reqwest::{
    header::{COOKIE, REFERER, USER_AGENT},
    Client, Url,
};
use std::{collections::BTreeMap, time::Duration};

const MAX_LIST: usize = 2 * 1024 * 1024;

/// By its name; other addresses need a look.
pub fn is_list(url: &str) -> bool {
    Url::parse(url).is_ok_and(|u| u.path().to_ascii_lowercase().ends_with(".m3u8"))
}

pub async fn inspect(client: &Client, src: &Source) -> Option<Result<Video>> {
    let url = Url::parse(&src.url).ok()?;
    if !url.path().to_ascii_lowercase().ends_with(".m3u8") {
        return None;
    }
    let work = async {
        let text = fetch(client, src, &url).await?;
        let found = parse(&text)?;
        if found.protected {
            return Some(Err(Error::Protected));
        }
        // One of the lists of pieces tells the length, which gives the sizes.
        let first = url.join(&found.first).ok()?;
        let pieces = fetch(client, src, &first).await.unwrap_or_default();
        if protected(&pieces) {
            return Some(Err(Error::Protected));
        }
        let seconds: f64 = pieces
            .lines()
            .filter_map(|l| l.strip_prefix("#EXTINF:")?.split(',').next()?.trim().parse::<f64>().ok())
            .sum();
        let size = |bits: u64| (seconds > 0.0 && bits > 0).then_some((bits as f64 / 8.0 * seconds) as u64);
        let mut choices: Vec<Choice> = found
            .heights
            .iter()
            .rev()
            .map(|(h, bits)| Choice {
                format: format!("bv*[height={h}]+ba/b[height={h}]/bv*[height={h}]"),
                label: format!("{h}p"),
                size: size(*bits),
            })
            .collect();
        if found.audio {
            choices.push(Choice { format: "ba".into(), label: "Audio only".into(), size: None });
        }
        Some(Ok(Video { title: "video".into(), choices }))
    };
    tokio::time::timeout(Duration::from_secs(8), work).await.ok().flatten()
}

async fn fetch(client: &Client, src: &Source, url: &Url) -> Option<String> {
    let mut req = client.get(url.clone());
    if let Some(r) = &src.referer {
        req = req.header(REFERER, r);
    }
    if let Some(ua) = &src.user_agent {
        req = req.header(USER_AGENT, ua);
    }
    let host = url.host_str()?;
    let cookies: Vec<String> = src
        .cookies
        .iter()
        .filter(|c| {
            let domain = c.domain.trim_start_matches('.');
            let site = host == domain || (!c.host_only && host.ends_with(&format!(".{domain}")));
            site && url.path().starts_with(&c.path) && (!c.secure || url.scheme() == "https")
        })
        .map(|c| format!("{}={}", c.name, c.value))
        .collect();
    if let Ok(v) = reqwest::header::HeaderValue::from_str(&cookies.join("; ")) {
        if !v.is_empty() {
            req = req.header(COOKIE, v);
        }
    }
    let resp = req.send().await.ok()?.error_for_status().ok()?;
    let (mut body, mut bytes) = (resp.bytes_stream(), Vec::new());
    while let Some(chunk) = body.next().await {
        bytes.extend_from_slice(&chunk.ok()?);
        if bytes.len() > MAX_LIST {
            return None;
        }
    }
    let text = String::from_utf8(bytes).ok()?;
    text.trim_start_matches('\u{feff}').starts_with("#EXTM3U").then_some(text)
}

struct Master {
    /// Best bit rate for each picture height.
    heights: BTreeMap<u64, u64>,
    first: String,
    audio: bool,
    protected: bool,
}

/// Plain AES-128 is ordinary encryption that yt-dlp handles; these are copy protection.
fn protected(text: &str) -> bool {
    let keys = text.lines().filter(|l| l.starts_with("#EXT-X-KEY:") || l.starts_with("#EXT-X-SESSION-KEY:"));
    let mut keys = keys.map(str::to_ascii_lowercase);
    keys.any(|k| ["sample-aes", "skd://", "widevine", "playready", "edef8ba9"].iter().any(|w| k.contains(w)))
}

fn attribute<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    let line = &line[line.find(':')? + 1..];
    let (mut from, mut quoted) = (0, false);
    let mut parts = Vec::new();
    for (i, c) in line.char_indices() {
        match c {
            '"' => quoted = !quoted,
            ',' if !quoted => {
                parts.push(&line[from..i]);
                from = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&line[from..]);
    parts.into_iter().find_map(|p| p.trim().strip_prefix(name)?.strip_prefix('=')).map(|v| v.trim_matches('"'))
}

/// None unless this is a master list in which every picture height is known.
fn parse(text: &str) -> Option<Master> {
    let mut out = Master { heights: BTreeMap::new(), first: String::new(), audio: false, protected: protected(text) };
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    while let Some(line) = lines.next() {
        if line.starts_with("#EXT-X-MEDIA:") && attribute(line, "TYPE") == Some("AUDIO") {
            out.audio |= attribute(line, "URI").is_some();
        }
        if line.starts_with("#EXT-X-STREAM-INF:") {
            let address = lines.next().filter(|l| !l.starts_with('#'))?;
            let number = |k| attribute(line, k).and_then(|v| v.parse::<u64>().ok());
            let bits = number("AVERAGE-BANDWIDTH").or_else(|| number("BANDWIDTH")).unwrap_or(0);
            let Some(size) = attribute(line, "RESOLUTION") else {
                // Sound-only entries name no picture codec; anything else is unclear.
                let codecs = attribute(line, "CODECS")?;
                if codecs.split(',').all(|c| c.trim().starts_with("mp4a")) {
                    continue;
                }
                return None;
            };
            let height = size.split_once(['x', 'X'])?.1.parse().ok()?;
            let best = out.heights.entry(height).or_insert(0);
            *best = bits.max(*best);
            if out.first.is_empty() {
                out.first = address.into();
            }
        }
    }
    (!out.heights.is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_heights_rates_and_separate_sound() {
        let m = parse(
            "#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"x,y\",URI=\"a.m3u8\"\n\
             #EXT-X-STREAM-INF:BANDWIDTH=900,CODECS=\"avc1,mp4a\",RESOLUTION=1280x720\n720.m3u8\n\
             #EXT-X-STREAM-INF:BANDWIDTH=1200,RESOLUTION=1280x720\nhigh.m3u8\n\
             #EXT-X-STREAM-INF:BANDWIDTH=300,RESOLUTION=640x360\n360.m3u8\n",
        )
        .unwrap();
        assert_eq!(m.heights.into_iter().collect::<Vec<_>>(), [(360, 300), (720, 1200)]);
        assert_eq!(m.first, "720.m3u8");
        assert!(m.audio && !m.protected);
    }

    #[test]
    fn leaves_unclear_lists_to_the_video_tool() {
        assert!(parse("#EXTM3U\n#EXTINF:4,\na.ts\n").is_none());
        assert!(parse("#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1\na.m3u8\n").is_none());
    }

    #[test]
    fn tells_copy_protection_from_plain_encryption() {
        assert!(protected("#EXT-X-SESSION-KEY:METHOD=SAMPLE-AES,URI=\"skd://x\""));
        assert!(!protected("#EXT-X-KEY:METHOD=AES-128,URI=\"key\""));
    }
}
