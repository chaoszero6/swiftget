//! Grabs a small local site.
use std::sync::{Arc, Mutex};
use swiftget_grabber::{run, Grab, Project};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};
use tokio_util::sync::CancellationToken;

fn answer(path: &str) -> Option<(&'static str, String)> {
    let html = |s: &str| Some(("text/html; charset=utf-8", s.to_string()));
    match path {
        "/" => html(
            "<link rel=stylesheet href=/s/main.css><a href='/deep/one'>1</a><a href='/files/report.pdf'>r</a>\
             <a href='/logout'>bye</a><a href='http://127.0.0.2:1/secret'>x</a><a href='https://other.test/'>o</a>\
             <img src='/s/logo.png?v=1&amp;w=2'><a href='/get?id=7'>g</a>",
        ),
        "/deep/one" => html("<a href='two#end'>2</a><a href='/'>home</a>"),
        "/deep/two" => html("<a href='three'>3</a><a href='/files/song.mp3'>s</a>"),
        "/deep/three" => html("<a href='/files/hidden.pdf'>too deep</a>"),
        "/s/main.css" => Some(("text/css", "body{background:url(bg.png)}".into())),
        "/s/logo.png?v=1&w=2" | "/s/bg.png" => Some(("image/png", "png".into())),
        "/get?id=7" => Some(("application/zip", "zipdata".into())),
        "/files/report.pdf" | "/files/song.mp3" => Some(("application/octet-stream", "12345".into())),
        _ => None,
    }
}

async fn site() -> (String, Arc<Mutex<Vec<String>>>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", l.local_addr().unwrap());
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = asked.clone();
    tokio::spawn(async move {
        while let Ok((s, _)) = l.accept().await {
            let log = log.clone();
            tokio::spawn(async move {
                let (r, mut w) = s.into_split();
                let mut lines = BufReader::new(r).lines();
                while let Ok(Some(first)) = lines.next_line().await {
                    while lines.next_line().await.is_ok_and(|l| l.is_some_and(|l| !l.is_empty())) {}
                    let mut words = first.split(' ');
                    let (method, path) = (words.next().unwrap(), words.next().unwrap_or(""));
                    log.lock().unwrap().push(path.to_string());
                    let (status, (kind, body)) = match answer(path) {
                        Some(a) => ("200 OK", a),
                        None => ("404 Not Found", ("text/plain", String::new())),
                    };
                    let head =
                        format!("HTTP/1.1 {status}\r\ncontent-type: {kind}\r\ncontent-length: {}\r\n\r\n", body.len());
                    let body = if method == "HEAD" { "" } else { &body };
                    let _ = w.write_all(format!("{head}{body}").as_bytes()).await;
                }
            });
        }
    });
    (url, asked)
}

async fn grab(p: Project) -> Arc<Grab> {
    let grab = Arc::new(Grab::default());
    let client = swiftget_engine::Session::new(swiftget_engine::Proxy { mode: swiftget_engine::proxy::Mode::Direct, ..Default::default() }, Arc::default()).unwrap();
    run(p, client, Arc::default(), grab.clone(), CancellationToken::new()).await;
    grab
}

#[tokio::test(flavor = "multi_thread")]
async fn lists_files_within_the_depth() {
    let (url, asked) = site().await;
    let types = vec!["pdf".into(), "mp3".into()];
    let g = grab(Project { url: url.clone(), depth: 2, types, ..Project::default() }).await;
    let mut names: Vec<_> = g.found(0).into_iter().map(|f| (f.name, f.size)).collect();
    names.sort();
    assert_eq!(names, [("report.pdf".to_string(), Some(5)), ("song.mp3".to_string(), Some(5))]);
    let p = g.progress();
    assert!(!p.running && p.note.is_none() && p.pages == 3, "{p:?}");
    let asked = asked.lock().unwrap().clone();
    assert!(!asked.iter().any(|a| a.contains("logout") || a.contains("three")), "{asked:?}");

    // Every type: files without an ending are recognised by what the server says.
    let g = grab(Project { url: url.clone(), depth: 1, ..Project::default() }).await;
    assert!(g.found(0).iter().any(|f| f.url.ends_with("/get?id=7") && f.size == Some(7)));

    let g = grab(Project { url, depth: 5, max_pages: 2, ..Project::default() }).await;
    assert!(g.progress().note.unwrap().contains("2 pages"));
}

#[tokio::test(flavor = "multi_thread")]
async fn saves_a_copy_that_works_offline() {
    let (url, _) = site().await;
    let tmp = tempfile::tempdir().unwrap();
    let folder = tmp.path().to_string_lossy().into_owned();
    let g = grab(Project { url: url.clone(), depth: 1, folder, offline: true, ..Project::default() }).await;
    let p = g.progress();
    assert!(p.note.is_none() && p.failed == 0, "{p:?}");
    let index = p.index.unwrap();
    let home = std::fs::read_to_string(&index).unwrap();
    let dir = index.parent().unwrap();
    for link in ["s/main.css", "deep/one.html", "files/report.pdf"] {
        assert!(home.contains(link) && dir.join(link).exists(), "{link} in {home}");
    }
    let logo = home.split("<img src=").nth(1).unwrap()[1..].split(['\'', '"']).next().unwrap();
    assert_eq!(std::fs::read(dir.join(logo)).unwrap(), b"png");
    // Not saved, so it still leads to the live site.
    assert!(home.contains("https://other.test/"));
    let one = std::fs::read_to_string(dir.join("deep/one.html")).unwrap();
    assert!(one.contains("../index.html") && one.contains(&format!("{url}deep/two#end")), "{one}");
    assert!(std::fs::read_to_string(dir.join("s/main.css")).unwrap().contains("url(\"bg.png\")"));
    assert!(dir.join("s/bg.png").exists() && !dir.join("logout.html").exists());
}

#[tokio::test]
async fn says_when_the_address_is_wrong() {
    let g = grab(Project { url: "file:///etc/passwd".into(), ..Project::default() }).await;
    assert!(g.progress().note.is_some());
}
