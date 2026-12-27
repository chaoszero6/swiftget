//! Sign-ins that belong to a connection, and what is kept in the database.
use base64::{prelude::BASE64_STANDARD as B64, Engine};
use std::{sync::{atomic::{AtomicUsize, Ordering::SeqCst}, Arc}, time::Duration};
use swiftget_engine::{
    proxy::{Auth, Mode, Proxy}, vault::Vault, Cookie, Downloader, Login, Manager, Options, Outcome, Prefs, Source, Status, Store,
};
use tokio::{io::{AsyncReadExt, AsyncWriteExt}, net::{TcpListener, TcpStream}};
use tokio_util::sync::CancellationToken;

const FILE: usize = 1_500_000;

fn file() -> Vec<u8> {
    (0..FILE).map(|i| (i * 7 % 251) as u8).collect()
}

async fn head(s: &mut TcpStream) -> Option<String> {
    let mut b = Vec::new();
    while !b.ends_with(b"\r\n\r\n") {
        b.push(s.read_u8().await.ok()?);
    }
    String::from_utf8(b).ok()
}

fn field<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.lines().find_map(|l| l.split_once(": ").filter(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v))
}

fn challenge() -> String {
    let mut m = b"NTLMSSP\0\x02\0\0\0".to_vec();
    m.extend([0, 0, 0, 0, 56, 0, 0, 0]);
    m.extend(0x0088_8205u32.to_le_bytes());
    m.extend(b"12345678");
    m.extend([0; 8]);
    m.extend([4, 0, 4, 0, 48, 0, 0, 0, 0, 0, 0, 0]);
    B64.encode(m)
}

fn user(message: &[u8]) -> String {
    let at = |i: usize| u16::from_le_bytes([message[i], message[i + 1]]) as usize;
    let text = &message[at(40)..at(40) + at(36)];
    String::from_utf16(&text.chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>()).unwrap()
}

/// Returns true once this connection is signed in; otherwise it has already answered.
async fn gate(s: &mut TcpStream, head: &str, state: &mut u8, code: &str, ask: &str, answer: &str) -> bool {
    let token = field(head, answer).and_then(|v| v.strip_prefix("NTLM ")).map(|t| B64.decode(t).unwrap());
    let offer = match token.as_ref().map(|t| t[8]) {
        Some(1) => { *state = 1; format!("NTLM {}", challenge()) }
        Some(3) if *state == 1 && user(&token.unwrap()) == "maria" => { *state = 2; return true }
        _ if *state == 2 => return true,
        _ => "NTLM".into(),
    };
    // Chunked, which a reader must skip correctly to go on.
    let page = format!("HTTP/1.1 {code} No\r\n{ask}: {offer}\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nsorry\r\n0\r\n\r\n");
    s.write_all(page.as_bytes()).await.unwrap();
    false
}

async fn serve_file(s: &mut TcpStream, head: &str) {
    let data = file();
    let range = field(head, "range").and_then(|r| r.strip_prefix("bytes=")?.split_once('-')).map(|(a, b)| {
        (a.parse().unwrap(), b.parse::<usize>().unwrap().min(data.len() - 1))
    });
    let (a, b) = range.unwrap_or((0, data.len() - 1));
    let top = format!("HTTP/1.1 206 OK\r\nETag: \"x\"\r\nContent-Range: bytes {a}-{b}/{}\r\nContent-Length: {}\r\n\r\n", data.len(), b - a + 1);
    let _ = s.write_all(top.as_bytes()).await;
    let _ = s.write_all(&data[a..=b]).await;
}

async fn site(locked: bool, served: Arc<AtomicUsize>) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            let served = served.clone();
            tokio::spawn(async move {
                let mut state = 0;
                while let Some(h) = head(&mut s).await {
                    assert!(!h.contains("Basic") && field(&h, "proxy-authorization").is_none(), "leaked: {h}");
                    if !locked || gate(&mut s, &h, &mut state, "401", "WWW-Authenticate", "authorization").await {
                        served.fetch_add(1, SeqCst);
                        serve_file(&mut s, &h).await;
                    }
                }
            });
        }
    });
    port
}

/// A company proxy: plain requests and tunnels, both only after NTLM.
async fn company_proxy() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            tokio::spawn(async move {
                let mut state = 0;
                while let Some(h) = head(&mut s).await {
                    if !gate(&mut s, &h, &mut state, "407", "Proxy-Authenticate", "proxy-authorization").await {
                        continue;
                    }
                    let target = h.split_whitespace().nth(1).unwrap().to_string();
                    let place = target.trim_start_matches("http://").split('/').next().unwrap().to_string();
                    let mut far = TcpStream::connect(&place).await.unwrap();
                    if h.starts_with("CONNECT") {
                        s.write_all(b"HTTP/1.1 200 Yes\r\n\r\n").await.unwrap();
                    } else {
                        let own: String = h.lines().filter(|l| !l.to_ascii_lowercase().starts_with("proxy-")).map(|l| format!("{l}\r\n")).collect();
                        far.write_all(own.replace(&format!("http://{place}"), "").as_bytes()).await.unwrap();
                    }
                    let _ = tokio::io::copy_bidirectional(&mut s, &mut far).await;
                    return;
                }
            });
        }
    });
    port
}

fn direct() -> Proxy {
    Proxy { mode: Mode::Direct, ..Proxy::default() }
}

async fn fetch(url: &str, logins: Vec<Login>) -> swiftget_engine::Result<Vec<u8>> {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(&dir.path().join("db")).unwrap());
    let id = store.add(url, dir.path()).unwrap();
    let opts = Options { proxy: direct(), logins: Arc::new(logins), connections: 4, ..Options::default() };
    match Downloader::new(store, opts)?.run(id, CancellationToken::new()).await? {
        Outcome::Done(p) => Ok(std::fs::read(p).unwrap()),
        Outcome::Paused => panic!("paused"),
    }
}

#[tokio::test]
async fn signs_in_every_connection_with_ntlm() {
    let served = Arc::new(AtomicUsize::new(0));
    let url = format!("http://127.0.0.1:{}/a.bin", site(true, served.clone()).await);
    let login = |site: &str, user: &str| Login { site: site.into(), user: user.into(), password: "pw".into(), ..Login::default() };
    assert!(fetch(&url, vec![login("127.0.0.1", "OFFICE\\maria")]).await.unwrap() == file());
    assert!(served.load(SeqCst) > 3, "several connections took part");
    let refused = |r: swiftget_engine::Result<Vec<u8>>| matches!(r, Err(swiftget_engine::Error::Status(401)));
    assert!(refused(fetch(&url, vec![login("127.0.0.1", "eve")]).await));
    assert!(refused(fetch(&url, vec![login("other.example", "maria")]).await));
}

#[tokio::test(flavor = "multi_thread")]
async fn goes_through_a_proxy_that_wants_ntlm() {
    let url = format!("http://127.0.0.1:{}/b.bin", site(false, Arc::default()).await);
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("db");
    let open = |key: u8| Arc::new(Store::open_with(&db, Vault::new(&[key; 32])).unwrap());
    let manager = |store| Manager::new(store, Options { proxy: direct(), retries: 1, ..Options::default() }, 2, tokio::runtime::Handle::current()).unwrap();
    let m = manager(open(1));
    let proxy = Proxy { mode: Mode::Http, host: "127.0.0.1".into(), port: company_proxy().await, user: "maria".into(), password: "hidden-pw".into(), auth: Auth::Ntlm, bypass: vec![] };
    m.set_prefs(Prefs { proxy: proxy.clone(), ..m.prefs() }).unwrap();
    let id = m.add(&url, dir.path()).unwrap();
    for _ in 0..200 {
        if m.get(id).unwrap().status == Status::Done { break }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let item = m.get(id).unwrap();
    assert_eq!(item.status, Status::Done, "{:?}", item.error);
    assert!(std::fs::read(item.path.unwrap()).unwrap() == file());
    // The user's own settings are what is shown and saved, not the relay's.
    assert_eq!(m.prefs().proxy, proxy);
    drop(m);
    assert_eq!(manager(open(1)).prefs().proxy.password, "hidden-pw");
    let mut wrong = manager(open(2)).prefs().proxy;
    assert_eq!(std::mem::take(&mut wrong.password), "");
    assert_eq!(wrong.host, proxy.host, "the rest survives a lost key");
}

#[test]
fn secrets_are_sealed_in_the_database() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("db");
    let source = Source {
        url: "http://x.example/a".into(), cookie: Some("sid=SECRET1".into()), login: Some(("me".into(), "SECRET2".into())),
        cookies: vec![Cookie { value: "SECRET3".into(), ..Cookie::default() }], ..Source::default()
    };
    // Saved openly by an earlier version, then opened by one with a keychain.
    let id = Store::open(&db).unwrap().add_source(&source, dir.path()).unwrap();
    let store = Store::open_with(&db, Vault::new(&[1; 32])).unwrap();
    assert_eq!(store.get(id).unwrap().source, source);
    let second = store.add_source(&source, dir.path()).unwrap();
    assert_eq!(store.get(second).unwrap().source, source);
    drop(store);
    let bytes = std::fs::read(&db).unwrap();
    assert!(!bytes.windows(6).any(|w| w == b"SECRET"), "found a secret in the file");
    let store = Store::open_with(&db, Vault::new(&[1; 32])).unwrap();
    store.set_status(id, Status::Done, None).unwrap();
    assert_eq!(store.get(id).unwrap().source.cookie, None);
    assert_eq!(Store::open(&db).unwrap().get(second).unwrap().source.cookie, None);
}
