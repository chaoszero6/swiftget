//! Downloads from a small local FTP server.
mod common;

use common::proxy;
use std::{
    sync::{
        atomic::{AtomicUsize, Ordering::SeqCst},
        Arc,
    },
    time::Duration,
};
use swiftget_engine::{proxy::Mode, Downloader, Options, Outcome, Proxy, Store};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
};
use tokio_util::sync::CancellationToken;

struct Server {
    body: Vec<u8>,
    rest: bool,
    /// Hide the size and cut the first transfer short, reporting 426.
    hidden_size: bool,
    drop_after: Option<usize>,
    transfers: AtomicUsize,
    commands: std::sync::Mutex<Vec<String>>,
}

async fn session(sock: TcpStream, s: Arc<Server>) -> std::io::Result<()> {
    let (r, mut w) = sock.into_split();
    let mut lines = BufReader::new(r).lines();
    w.write_all(b"220 ready\r\n").await?;
    let (mut data, mut offset) = (None, 0);
    while let Some(line) = lines.next_line().await? {
        s.commands.lock().unwrap().push(line.clone());
        let (cmd, arg) = line.split_once(' ').unwrap_or((&line, ""));
        let reply = match cmd {
            "USER" => "331 password".into(),
            "PASS" => "230 in".into(),
            "TYPE" => "200 ok".into(),
            "SIZE" if !s.hidden_size => format!("213 {}", s.body.len()),
            "MDTM" => "213 20260102030405".into(),
            "REST" if s.rest => {
                offset = arg.parse().unwrap();
                "350 ok".into()
            }
            "PASV" => {
                let l = TcpListener::bind("127.0.0.1:0").await?;
                let p = l.local_addr()?.port();
                data = Some(l);
                format!("227 Entering Passive Mode (127,0,0,1,{},{})", p / 256, p % 256)
            }
            "RETR" => {
                let (mut out, _) = data.take().unwrap().accept().await?;
                w.write_all(b"150 go\r\n").await?;
                let cut = s.transfers.fetch_add(1, SeqCst) == 0 && s.hidden_size;
                let limit = if cut { Some(50_000) } else { s.drop_after };
                let end = limit.map_or(s.body.len(), |d| s.body.len().min(offset + d));
                let sent = out.write_all(&s.body[offset..end]).await;
                drop(out);
                offset = 0;
                if sent.is_ok() && !cut { "226 done".into() } else { "426 aborted".into() }
            }
            "QUIT" => "221 bye".into(),
            _ => "502 no".to_string(),
        };
        w.write_all(format!("{reply}\r\n").as_bytes()).await?;
    }
    Ok(())
}

async fn run(rest: bool, drop_after: Option<usize>) -> Arc<Server> {
    run_with(rest, drop_after, false).await
}

async fn run_with(rest: bool, drop_after: Option<usize>, hidden_size: bool) -> Arc<Server> {
    run_through(rest, drop_after, hidden_size, Proxy::default()).await
}

async fn run_through(rest: bool, drop_after: Option<usize>, hidden_size: bool, proxy: Proxy) -> Arc<Server> {
    let body: Vec<u8> = (0..1_500_000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
    let s = Arc::new(Server {
        body,
        rest,
        hidden_size,
        drop_after,
        transfers: AtomicUsize::new(0),
        commands: Default::default(),
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ftp://me:p%40ss@{}/dir/a%20file.bin", listener.local_addr().unwrap());
    let server = s.clone();
    tokio::spawn(async move {
        while let Ok((sock, _)) = listener.accept().await {
            tokio::spawn(session(sock, server.clone()));
        }
    });
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(&tmp.path().join("state.db")).unwrap());
    let id = store.add(&url, tmp.path()).unwrap();
    let opts = Options {
        min_split: 32 * 1024,
        retry_delay: Duration::from_millis(5),
        stall_timeout: Duration::from_secs(5),
        proxy,
        ..Options::default()
    };
    let out = Downloader::new(store, opts).unwrap().run(id, CancellationToken::new()).await.unwrap();
    let Outcome::Done(path) = out else { panic!("paused") };
    assert_eq!(path.file_name().unwrap(), "a file.bin");
    assert!(std::fs::read(path).unwrap() == s.body, "content differs");
    let sent = s.commands.lock().unwrap().clone();
    assert!(sent.contains(&"PASS p@ss".to_string()));
    s
}

#[tokio::test(flavor = "multi_thread")]
async fn segmented() {
    assert!(run(true, None).await.transfers.load(SeqCst) > 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn survives_dropped_transfers() {
    run(true, Some(100_000)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn falls_back_without_offsets() {
    assert_eq!(run(false, None).await.transfers.load(SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn cut_transfer_of_unknown_size_is_not_taken_as_complete() {
    assert_eq!(run_with(true, None, true).await.transfers.load(SeqCst), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn line_breaks_in_links_are_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(&tmp.path().join("state.db")).unwrap());
    let id = store.add("ftp://127.0.0.1:1/a%0d%0aDELE%20b", tmp.path()).unwrap();
    let out = Downloader::new(store, Options::default()).unwrap().run(id, CancellationToken::new()).await;
    assert!(matches!(out, Err(swiftget_engine::Error::BadUrl)));
}

#[tokio::test(flavor = "multi_thread")]
async fn through_a_proxy() {
    for mode in [Mode::Http, Mode::Socks] {
        let (proxy, visits) = proxy(mode).await;
        let s = run_through(true, None, false, proxy).await;
        // Every session and every data connection.
        assert!(visits.load(SeqCst) > s.transfers.load(SeqCst), "{mode:?}");
    }
}
