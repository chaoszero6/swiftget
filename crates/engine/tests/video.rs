//! Lists and downloads a local HLS stream with two resolutions and separate audio.
//! Needs yt-dlp, ffmpeg and ffprobe.
mod common;

use std::{path::Path, process::Command, sync::Arc, time::Duration};
use swiftget_engine::{Cookie, Exclusions, Manager, Options, Prefs, Source, Status, Store};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    runtime::Handle,
};

fn make_stream(dir: &Path) {
    let status = Command::new("ffmpeg")
        .current_dir(dir)
        .args(["-v", "error", "-f", "lavfi", "-i", "testsrc2=s=640x360:r=10:d=4"])
        .args(["-f", "lavfi", "-i", "sine=d=4"])
        .args(["-filter_complex", "[0:v]split[a][b0];[b0]scale=320:180[b]"])
        .args(["-map", "[a]", "-map", "[b]", "-map", "1:a", "-c:v", "libx264", "-preset", "ultrafast"])
        .args(["-g", "10", "-c:a", "aac", "-b:v:0", "400k", "-b:v:1", "100k"])
        .args(["-f", "hls", "-hls_time", "1", "-hls_playlist_type", "vod"])
        .args(["-var_stream_map", "v:0,agroup:s v:1,agroup:s a:0,agroup:s,default:yes"])
        .args(["-master_pl_name", "master.m3u8", "s%v.m3u8"])
        .status()
        .expect("ffmpeg is needed for this test");
    assert!(status.success());
}

async fn serve(dir: std::path::PathBuf) -> String {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            let dir = dir.clone();
            tokio::spawn(async move {
                let mut buf = vec![0; 8192];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).into_owned();
                let name = head.split(' ').nth(1).unwrap_or("/").trim_start_matches('/').to_string();
                let signed_in = head.contains("session=abc");
                let (code, body) = match std::fs::read(dir.join(&name)) {
                    _ if !signed_in => (403, Vec::new()),
                    Ok(b) => (200, b),
                    Err(_) => (404, Vec::new()),
                };
                let kind = if name.ends_with("m3u8") { "application/vnd.apple.mpegurl" } else { "video/mp2t" };
                let head = format!(
                    "HTTP/1.1 {code} X\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                let _ = s.write_all(head.as_bytes()).await;
                let _ = s.write_all(&body).await;
            });
        }
    });
    base
}

fn probe(path: &Path) -> String {
    let out = Command::new("ffprobe")
        .args(["-v", "error", "-show_entries", "stream=codec_type,height:format=duration", "-of", "json"])
        .arg(path)
        .output()
        .unwrap();
    String::from_utf8(out.stdout).unwrap().split_whitespace().collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn offers_every_resolution_and_joins_sound() {
    let tmp = tempfile::tempdir().unwrap();
    make_stream(tmp.path());
    let base = serve(tmp.path().to_path_buf()).await;
    let store = Arc::new(Store::open(&tmp.path().join("s.db")).unwrap());
    let private = tmp.path().join("private");
    let opts = Options { private_dir: private.clone(), ..Options::default() };
    let m = Manager::new(store, opts, 3, Handle::current()).unwrap();
    let source = Source { url: format!("{base}/master.m3u8"), ..Source::default() };
    assert!(m.video(&source).await.is_err(), "the stream must need a sign-in");
    let cookie = |name: &str, value: &str| Cookie {
        domain: "127.0.0.1".into(),
        path: "/".into(),
        name: name.into(),
        value: value.into(),
        host_only: true,
        ..Cookie::default()
    };
    let cookies = vec![cookie("bad", "x\nforged"), cookie("session", "abc")];
    let source = Source { cookies, ..source };
    let video = m.video(&source).await.unwrap();
    let labels: Vec<_> = video.choices.iter().map(|c| c.label.as_str()).collect();
    assert_eq!(labels, ["360p", "180p", "Audio only"]);

    let out = tmp.path().join("out");
    let mut ids = Vec::new();
    for c in &video.choices {
        let source = Source { format: Some(c.format.clone()), title: Some("My 100% clip".into()), ..source.clone() };
        ids.push(m.add_source(source, &out).unwrap());
    }
    let wait = async {
        while m.list().unwrap().iter().any(|i| matches!(i.status, Status::Queued | Status::Running)) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(50), wait).await.expect("videos did not finish");
    for (item, height) in m.list().unwrap().iter().zip([Some(360), Some(180), None]) {
        assert_eq!(item.status, Status::Done, "{:?}", item.error);
        assert!(item.name.starts_with("My 100% clip"), "{}", item.name);
        let info = probe(Path::new(item.path.as_ref().unwrap()));
        assert!(info.contains("\"codec_type\":\"audio\""), "no sound: {info}");
        match height {
            Some(h) => assert!(info.contains(&format!("\"height\":{h}")), "{info}"),
            None => assert!(!info.contains("\"codec_type\":\"video\""), "{info}"),
        }
        assert!(info.contains("\"duration\":\"4."), "wrong length: {info}");
    }
    assert_eq!(std::fs::read_dir(&out).unwrap().count(), 3, "working files remain");
    assert_eq!(std::fs::read_dir(&private).unwrap().count(), 0, "sign-in files remain");
    for id in ids {
        assert!(m.store().get(id).unwrap().source.cookies.is_empty(), "cookies kept after the download");
    }
}

#[test]
fn exclusions_start_empty_and_are_kept() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("s.db");
    let ex = Exclusions { video_sites: vec!["example.com".into()], ..Exclusions::default() };
    {
        let store = Store::open(&path).unwrap();
        assert_eq!(store.exclusions().unwrap(), Exclusions::default());
        store.set_exclusions(&ex).unwrap();
    }
    assert_eq!(Store::open(&path).unwrap().exclusions().unwrap(), ex);
}

#[tokio::test(flavor = "multi_thread")]
async fn videos_follow_the_limit_and_the_proxy() {
    let tmp = tempfile::tempdir().unwrap();
    make_stream(tmp.path());
    let base = serve(tmp.path().to_path_buf()).await;
    let store = Arc::new(Store::open(&tmp.path().join("s.db")).unwrap());
    let opts = Options { private_dir: tmp.path().join("private"), ..Options::default() };
    let m = Manager::new(store, opts, 3, Handle::current()).unwrap();
    let (proxy, visits) = common::proxy(swiftget_engine::proxy::Mode::Http).await;
    let slow = Prefs { proxy, limited: true, speed_limit: 20_000, ..m.prefs() };
    m.set_prefs(slow.clone()).unwrap();
    let cookie = Cookie {
        domain: "127.0.0.1".into(), path: "/".into(), name: "session".into(), value: "abc".into(), host_only: true,
        ..Cookie::default()
    };
    let mut source = Source {
        url: format!("{base}/master.m3u8"), cookies: vec![cookie], title: Some("clip".into()), ..Source::default()
    };
    source.format = Some(m.video(&source).await.unwrap().choices[0].format.clone());
    let id = m.add_source(source, tmp.path()).unwrap();
    // Over 200 KB at 20 KB/s: far from done after a few seconds.
    tokio::time::sleep(Duration::from_secs(4)).await;
    let item = m.get(id).unwrap();
    assert_eq!(item.status, Status::Running, "{:?}", item.error);
    assert!(visits.load(std::sync::atomic::Ordering::SeqCst) > 1, "the proxy was not used");
    let size = item.size.expect("the size is known from the start");
    assert!(item.approximate && size > item.done && size < 2_000_000, "{size}");
    m.pause(id).await;
    let paused = m.get(id).unwrap();
    assert!(paused.size.is_some() && paused.done > 0, "size and progress stay while paused");
    m.start(id).unwrap();
    // Turning the limit off restarts the tool, which keeps what it has.
    m.set_prefs(Prefs { limited: false, ..slow }).unwrap();
    for _ in 0..200 {
        if !matches!(m.get(id).unwrap().status, Status::Running | Status::Queued) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let item = m.get(id).unwrap();
    assert_eq!(item.status, Status::Done, "{:?}", item.error);
    let path = item.path.unwrap();
    assert!(!item.approximate && item.size == Some(std::fs::metadata(&path).unwrap().len()));
    assert!(probe(Path::new(&path)).contains("\"height\":360"));
}

/// Picture and sound as two plain files, the way large sites offer them.
#[tokio::test(flavor = "multi_thread")]
async fn plain_streams_come_over_many_connections() {
    many(false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_swapped_sound_stream_does_not_restart_the_picture() {
    many(true).await;
}

/// With `swap`, the site offers another sound stream after the pause.
async fn many(swap: bool) {
    let tmp = tempfile::tempdir().unwrap();
    let www = tmp.path().join("www");
    std::fs::create_dir(&www).unwrap();
    let made = Command::new("ffmpeg").current_dir(&www)
        .args(["-v", "error", "-f", "lavfi", "-i", "testsrc2=s=640x360:r=25:d=20", "-f", "lavfi", "-i", "anoisesrc=d=20"])
        .args(["-map", "0:v", "-c:v", "libx264", "-preset", "ultrafast", "-b:v", "3M", "v.mp4", "-map", "1:a", "-c:a", "aac", "-b:a", "256k", "a.m4a", "-map", "1:a", "-c:a", "aac", "-b:a", "96k", "b.m4a"])
        .status().unwrap();
    assert!(made.success());
    let mpd = r#"<?xml version="1.0"?><MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" mediaPresentationDuration="PT20S"><Period>
<AdaptationSet mimeType="video/mp4"><Representation id="v" width="640" height="360" bandwidth="3000000" codecs="avc1.42c01e"><BaseURL>v.mp4</BaseURL></Representation></AdaptationSet>
<AdaptationSet mimeType="audio/mp4"><Representation id="a" bandwidth="256000" codecs="mp4a.40.2"><BaseURL>a.m4a</BaseURL></Representation></AdaptationSet></Period></MPD>"#;
    let busy = Arc::new((std::sync::atomic::AtomicUsize::new(0), std::sync::atomic::AtomicUsize::new(0)));
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let swapped = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let served = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (folder, count, other, bytes) = (www.clone(), busy.clone(), swapped.clone(), served.clone());
    tokio::spawn(async move {
        use std::sync::atomic::Ordering::SeqCst;
        while let Ok((mut s, _)) = l.accept().await {
            let (www, busy, other, bytes) = (folder.clone(), count.clone(), other.clone(), bytes.clone());
            tokio::spawn(async move {
                let mut buf = vec![0; 8192];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
                let name = head.split(' ').nth(1).unwrap_or("/").trim_start_matches('/').to_string();
                let list = if other.load(SeqCst) { mpd.replace("id=\"a\"", "id=\"b\"").replace("a.m4a", "b.m4a") } else { mpd.to_string() };
                let body = if name == "clip.mpd" { list.into_bytes() } else { std::fs::read(www.join(&name)).unwrap_or_default() };
                let range = head.lines().find_map(|l| l.strip_prefix("range: bytes=")?.split_once('-')).map(|(a, b)| {
                    (a.parse::<usize>().unwrap(), b.trim().parse().map_or(body.len(), |b: usize| (b + 1).min(body.len())))
                });
                let (a, b) = range.unwrap_or((0, body.len()));
                let kind = if name.ends_with("mpd") { "application/dash+xml" } else { "video/mp4" };
                let code = if range.is_some() { "206 Part" } else { "200 OK" };
                let top = format!("HTTP/1.1 {code}\r\ncontent-type: {kind}\r\netag: \"{name}\"\r\ncontent-length: {}\r\ncontent-range: bytes {a}-{}/{}\r\nconnection: close\r\n\r\n", b - a, b.max(1) - 1, body.len());
                let _ = s.write_all(top.as_bytes()).await;
                busy.1.fetch_max(busy.0.fetch_add(1, SeqCst) + 1, SeqCst);
                for piece in body[a..b].chunks(16 * 1024) {
                    if s.write_all(piece).await.is_err() { break }
                    bytes.fetch_add(piece.len(), SeqCst);
                    tokio::time::sleep(Duration::from_millis(30)).await;
                }
                busy.0.fetch_sub(1, SeqCst);
            });
        }
    });
    let out = tmp.path().join("out");
    let store = Arc::new(Store::open(&tmp.path().join("s.db")).unwrap());
    // A tool that fails to join the first time.
    let tool = tmp.path().join("tool");
    let script = format!("#!/bin/sh\ncase \"$*\" in *--load-info-json*) [ -e {0} ] || {{ touch {0}; echo 'ERROR: file in use' >&2; exit 1; }};; esac\nexec yt-dlp \"$@\"\n", tmp.path().join("failed").display());
    std::fs::write(&tool, script).unwrap();
    std::fs::set_permissions(&tool, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    // Saved rarely, as on a slow disk: what is shown must move all the same.
    let opts = Options { video_tool: tool, private_dir: tmp.path().join("private"), save_every: Duration::from_secs(60), ..Options::default() };
    let m = Manager::new(store, opts, 3, Handle::current()).unwrap();
    let mut source = Source { url: format!("{base}/clip.mpd"), title: Some("1/2 двa.parts".into()), ..Source::default() };
    source.format = Some(m.video(&source).await.unwrap().choices[0].format.clone());
    let id = m.add_source(source, &out).unwrap();
    let until = async |what: &str, f: &dyn Fn() -> bool| {
        for _ in 0..600 {
            if f() { return }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("{what}: {:?}", m.get(id).unwrap());
    };
    until("several connections", &|| m.get(id).unwrap().receiving >= 6 && m.get(id).unwrap().done > 3_000_000).await;
    let item = m.get(id).unwrap();
    assert!(item.parts.len() >= 6 && item.parts.iter().filter(|p| p[1] > p[0]).count() >= 6, "{:?}", item.parts);
    assert_eq!(m.details(id).unwrap().connections.len(), 8);
    m.pause(id).await;
    let paused = m.get(id).unwrap();
    assert!(paused.done > 500_000 && paused.done < paused.size.unwrap() && !paused.parts.is_empty());
    swapped.store(swap, std::sync::atomic::Ordering::SeqCst);
    let sound = if swap { std::fs::metadata(www.join("a.m4a")).unwrap().len() } else { 0 };
    m.start(id).unwrap();
    until("resumed", &|| m.get(id).unwrap().receiving > 0).await;
    assert!(m.get(id).unwrap().done >= paused.done - sound, "it began again");
    until("failed to join", &|| m.get(id).unwrap().status == Status::Failed).await;
    let sent = served.load(std::sync::atomic::Ordering::SeqCst);
    m.start(id).unwrap();
    until("done", &|| m.get(id).unwrap().status == Status::Done).await;
    assert!(served.load(std::sync::atomic::Ordering::SeqCst) - sent < 1_000_000, "fetched again");
    let item = m.get(id).unwrap();
    assert_eq!(item.name, "1_2 двa.parts [360p].mp4");
    assert!(busy.1.load(std::sync::atomic::Ordering::SeqCst) >= 6);
    // Every packet must match a plain join of the originals.
    let sums = |inputs: &[&Path]| {
        let mut c = Command::new("ffmpeg");
        c.args(["-v", "error"]);
        inputs.iter().for_each(|i| { c.arg("-i").arg(i); });
        let out = c.args(["-map", "0:v", "-map", if inputs.len() > 1 { "1:a" } else { "0:a" }, "-f", "streamhash", "-"]).output().unwrap();
        assert!(out.status.success() && !out.stdout.is_empty());
        out.stdout
    };
    assert_eq!(sums(&[Path::new(&item.path.unwrap())]), sums(&[&www.join("v.mp4"), &www.join(if swap { "b.m4a" } else { "a.m4a" })]));
    assert_eq!(std::fs::read_dir(&out).unwrap().count(), 1, "working files remain");
    assert_eq!(std::fs::read_dir(tmp.path().join("private")).unwrap().count(), 0);
}
