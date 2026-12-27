//! Downloads from a local server that misbehaves on purpose.
use sha2::{Digest, Sha256};
use std::{
    path::Path,
    sync::{
        atomic::{AtomicUsize, Ordering::SeqCst},
        Arc, Mutex,
    },
    time::Duration,
};
use swiftget_engine::{Downloader, Error, Options, Outcome, Status, Store};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct Server {
    body: Mutex<(Vec<u8>, String)>,
    no_ranges: bool,
    /// Cut every body response after this many bytes.
    drop_after: Option<usize>,
    /// Pause after each 16 KiB.
    delay: Option<Duration>,
    /// Swap in this body after the given number of requests.
    swap: Option<(usize, Vec<u8>)>,
    status: Option<u16>,
    requests: AtomicUsize,
    sent: AtomicUsize,
}

fn data(len: usize, seed: u32) -> Vec<u8> {
    let mut x = seed | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as u8
        })
        .collect()
}

async fn start(server: Server) -> (String, Arc<Server>) {
    let server = Arc::new(server);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/file.bin", listener.local_addr().unwrap());
    let s = server.clone();
    tokio::spawn(async move {
        while let Ok((sock, _)) = listener.accept().await {
            let s = s.clone();
            tokio::spawn(async move {
                let _ = serve(sock, s).await;
            });
        }
    });
    (url, server)
}

async fn serve(mut sock: TcpStream, s: Arc<Server>) -> std::io::Result<()> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(sock.read_u8().await?);
    }
    let n = s.requests.fetch_add(1, SeqCst) + 1;
    if let Some((after, body)) = &s.swap {
        if n > *after {
            *s.body.lock().unwrap() = (body.clone(), "\"v2\"".into());
        }
    }
    let (body, tag) = s.body.lock().unwrap().clone();
    let head = String::from_utf8_lossy(&head).to_lowercase();
    let header = |k: &str| head.lines().find_map(|l| l.strip_prefix(k)).map(|v| v.trim().to_string());
    if let Some(code) = s.status {
        let r = format!("HTTP/1.1 {code} X\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
        return sock.write_all(r.as_bytes()).await;
    }
    let total = body.len();
    let fresh = header("if-range:").is_none_or(|v| v == tag);
    let range = header("range: bytes=").filter(|_| !s.no_ranges && fresh).map(|r| {
        let (a, b) = r.split_once('-').unwrap();
        (a.parse::<usize>().unwrap(), b.parse::<usize>().unwrap() + 1)
    });
    let common = format!("etag: {tag}\r\nconnection: close\r\n");
    let (from, to) = match range {
        Some((a, _)) if a >= total => {
            let r = format!("HTTP/1.1 416 X\r\ncontent-range: bytes */{total}\r\ncontent-length: 0\r\n{common}\r\n");
            return sock.write_all(r.as_bytes()).await;
        }
        Some((a, b)) => {
            let b = b.min(total);
            let r = format!(
                "HTTP/1.1 206 X\r\ncontent-range: bytes {a}-{}/{total}\r\ncontent-length: {}\r\n{common}\r\n",
                b - 1,
                b - a
            );
            sock.write_all(r.as_bytes()).await?;
            (a, b)
        }
        None => {
            let r = format!("HTTP/1.1 200 X\r\ncontent-length: {total}\r\n{common}\r\n");
            sock.write_all(r.as_bytes()).await?;
            (0, total)
        }
    };
    let stop = s.drop_after.map_or(to, |d| to.min(from + d));
    for chunk in body[from..stop].chunks(16 * 1024) {
        sock.write_all(chunk).await?;
        s.sent.fetch_add(chunk.len(), SeqCst);
        if let Some(d) = s.delay {
            tokio::time::sleep(d).await;
        }
    }
    sock.shutdown().await
}

/// Kills the real program with no chance to clean up, then starts it again.
#[tokio::test(flavor = "multi_thread")]
async fn resumes_after_being_killed() {
    let body = data(4_000_000, 7);
    let tmp = tempfile::tempdir().unwrap();
    // Slow enough that the program saves its progress (every 250 ms) before the kill.
    let server = Server { delay: Some(Duration::from_millis(25)), ..with_body(&body) };
    let (url, server) = start(server).await;
    let run = || {
        std::process::Command::new(env!("CARGO_BIN_EXE_swiftget"))
            .arg(tmp.path().join("state.db"))
            .arg(&url)
            .arg(tmp.path().join("out"))
            .spawn()
            .unwrap()
    };
    let saved = || {
        let store = Store::open(&tmp.path().join("state.db")).unwrap();
        store.segments(1).unwrap().iter().map(|s| s.pos - s.start).sum::<u64>()
    };
    let mut child = run();
    let wait = async {
        while server.sent.load(SeqCst) < 2_500_000 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(20), wait).await.expect("download never progressed");
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(!tmp.path().join("out/file.bin").exists());
    let kept = saved();
    assert!(kept > 0, "nothing was saved before the kill");

    server.sent.store(0, SeqCst);
    let mut child = run();
    let status = tokio::task::spawn_blocking(move || child.wait().unwrap()).await.unwrap();
    assert!(status.success());
    check(&tmp.path().join("out/file.bin"), &body);
    let resent = server.sent.load(SeqCst);
    assert!(resent < body.len(), "resume fetched the whole file again: {resent}");
}

fn opts() -> Options {
    Options {
        min_split: 32 * 1024,
        retry_delay: Duration::from_millis(5),
        save_every: Duration::from_millis(20),
        stall_timeout: Duration::from_secs(5),
        ..Options::default()
    }
}

fn with_body(body: &[u8]) -> Server {
    Server { body: Mutex::new((body.to_vec(), "\"v1\"".into())), ..Server::default() }
}

fn check(path: &Path, want: &[u8]) {
    let got = std::fs::read(path).unwrap();
    assert_eq!(got.len(), want.len());
    assert_eq!(Sha256::digest(&got), Sha256::digest(want));
}

fn setup(dir: &Path) -> (Arc<Store>, Downloader) {
    let store = Arc::new(Store::open(&dir.join("state.db")).unwrap());
    (store.clone(), Downloader::new(store, opts()).unwrap())
}

async fn download(server: Server, want: &[u8]) -> Arc<Server> {
    let tmp = tempfile::tempdir().unwrap();
    let (url, server) = start(server).await;
    let (store, dl) = setup(tmp.path());
    let id = store.add(&url, &tmp.path().join("out")).unwrap();
    let Outcome::Done(path) = dl.run(id, CancellationToken::new()).await.unwrap() else { panic!("paused") };
    check(&path, want);
    assert_eq!(store.get(id).unwrap().status, Status::Done);
    assert_eq!(std::fs::read_dir(tmp.path().join("out")).unwrap().count(), 1, "part file left behind");
    server
}

#[tokio::test(flavor = "multi_thread")]
async fn segmented_download_matches() {
    let body = data(3_000_000, 1);
    let s = download(with_body(&body), &body).await;
    assert!(s.requests.load(SeqCst) > 2, "expected several connections");
}

#[tokio::test(flavor = "multi_thread")]
async fn survives_dropped_connections() {
    let body = data(2_000_000, 2);
    download(Server { drop_after: Some(90_000), ..with_body(&body) }, &body).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn falls_back_without_range_support() {
    let body = data(500_000, 3);
    let s = download(Server { no_ranges: true, ..with_body(&body) }, &body).await;
    assert_eq!(s.requests.load(SeqCst), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn restarts_when_file_changes_midway() {
    let (old, new) = (data(1_000_000, 4), data(1_000_000, 5));
    let server = Server {
        swap: Some((4, new.clone())),
        delay: Some(Duration::from_millis(2)),
        ..with_body(&old)
    };
    download(server, &new).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn empty_file() {
    download(with_body(&[]), &[]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn missing_file_fails_without_retrying() {
    let tmp = tempfile::tempdir().unwrap();
    let (url, server) = start(Server { status: Some(404), ..with_body(b"x") }).await;
    let (store, dl) = setup(tmp.path());
    let id = store.add(&url, tmp.path()).unwrap();
    assert!(matches!(dl.run(id, CancellationToken::new()).await, Err(Error::Status(404))));
    assert_eq!(store.get(id).unwrap().status, Status::Failed);
    assert_eq!(server.requests.load(SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn pause_then_resume_after_reopening() {
    let body = data(4_000_000, 6);
    let tmp = tempfile::tempdir().unwrap();
    let server = Server { delay: Some(Duration::from_millis(5)), ..with_body(&body) };
    let (url, server) = start(server).await;
    let (store, dl) = setup(tmp.path());
    let id = store.add(&url, &tmp.path().join("out")).unwrap();
    let cancel = CancellationToken::new();
    let task = tokio::spawn({
        let cancel = cancel.clone();
        async move { dl.run(id, cancel).await }
    });
    while server.sent.load(SeqCst) < 1_500_000 {
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    cancel.cancel();
    assert_eq!(task.await.unwrap().unwrap(), Outcome::Paused);
    let kept: u64 = store.segments(id).unwrap().iter().map(|s| s.pos - s.start).sum();
    assert!(kept > 500_000 && kept < body.len() as u64, "kept {kept}");
    drop(store);

    server.sent.store(0, SeqCst);
    let (_store, dl) = setup(tmp.path());
    let Outcome::Done(path) = dl.run(id, CancellationToken::new()).await.unwrap() else { panic!("paused") };
    check(&path, &body);
    let resent = server.sent.load(SeqCst) as u64;
    assert!(resent < body.len() as u64, "resume fetched the whole file again: {resent}");
}
