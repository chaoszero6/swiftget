//! Small servers shared by the tests.
#![allow(dead_code)]
use std::sync::{
    atomic::{AtomicUsize, Ordering::SeqCst},
    Arc, Mutex,
};
use swiftget_engine::{proxy::Mode, Proxy};
use tokio::{
    io::{copy_bidirectional, AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

/// Reads up to the empty line that ends the headers.
async fn head(s: &mut TcpStream) -> String {
    let mut all = Vec::new();
    while !all.ends_with(b"\r\n\r\n") {
        match s.read_u8().await {
            Ok(b) => all.push(b),
            Err(_) => break,
        }
    }
    String::from_utf8_lossy(&all).into_owned()
}

/// A proxy that wants the login "me" / "p:ss". Returns how often it was used.
pub async fn proxy(mode: Mode) -> (Proxy, Arc<AtomicUsize>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let visits = Arc::new(AtomicUsize::new(0));
    let seen = visits.clone();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            let seen = seen.clone();
            tokio::spawn(async move {
                let target = if mode == Mode::Socks {
                    let n = { s.read_u8().await?; s.read_u8().await? };
                    s.read_exact(&mut vec![0; n as usize]).await?;
                    s.write_all(&[5, 2]).await?;
                    s.read_u8().await?;
                    let mut login = Vec::new();
                    for _ in 0..2 {
                        let mut part = vec![0; s.read_u8().await? as usize];
                        s.read_exact(&mut part).await?;
                        login.push(part);
                    }
                    let ok = login == [b"me".to_vec(), b"p:ss".to_vec()];
                    s.write_all(&[1, !ok as u8]).await?;
                    let mut m = [0; 4];
                    s.read_exact(&mut m).await?;
                    let host = match m[3] {
                        1 => { let mut a = [0; 4]; s.read_exact(&mut a).await?; std::net::Ipv4Addr::from(a).to_string() }
                        _ => {
                            let mut a = vec![0; s.read_u8().await? as usize];
                            s.read_exact(&mut a).await?;
                            String::from_utf8_lossy(&a).into_owned()
                        }
                    };
                    let target = format!("{host}:{}", s.read_u16().await?);
                    s.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
                    seen.fetch_add(1, SeqCst);
                    let mut out = TcpStream::connect(target).await?;
                    copy_bidirectional(&mut s, &mut out).await?;
                    return Ok::<_, std::io::Error>(());
                } else {
                    let ask = head(&mut s).await;
                    // "me:p:ss"
                    if !ask.to_ascii_lowercase().contains("proxy-authorization: basic bwu6cdpzcw==") {
                        return s.write_all(b"HTTP/1.1 407 No\r\ncontent-length: 0\r\n\r\n").await;
                    }
                    seen.fetch_add(1, SeqCst);
                    let target = ask.split_whitespace().nth(1).unwrap_or("").to_string();
                    if ask.starts_with("CONNECT") {
                        s.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await?;
                        let mut out = TcpStream::connect(target).await?;
                        copy_bidirectional(&mut s, &mut out).await?;
                        return Ok(());
                    }
                    let host = target.trim_start_matches("http://").split('/').next().unwrap_or("").to_string();
                    // Sites expect only the path.
                    let ask = ask.replacen(&format!("http://{host}"), "", 1).replacen("\r\n", "\r\nconnection: close\r\n", 1);
                    (host, ask)
                };
                let mut out = TcpStream::connect(target.0).await?;
                out.write_all(target.1.as_bytes()).await?;
                copy_bidirectional(&mut s, &mut out).await?;
                Ok(())
            });
        }
    });
    let proxy = Proxy { mode, host: "127.0.0.1".into(), port, user: "me".into(), password: "p:ss".into(), auth: Default::default(), bypass: vec![] };
    (proxy, visits)
}

pub struct Site {
    pub url: String,
    /// The file and its ETag.
    pub file: Arc<Mutex<(Vec<u8>, String)>>,
    pub requests: Arc<Mutex<Vec<String>>>,
}

/// Serves one file at every address, with ranges.
pub async fn site(body: Vec<u8>) -> Site {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let (file, requests) = (Arc::new(Mutex::new((body, "\"1\"".to_string()))), Arc::new(Mutex::new(Vec::new())));
    let (f, r) = (file.clone(), requests.clone());
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            let (f, r) = (f.clone(), r.clone());
            tokio::spawn(async move {
                loop {
                    let ask = head(&mut s).await;
                    if ask.is_empty() {
                        return;
                    }
                    r.lock().unwrap().push(ask.clone());
                    if ask.contains(" /locked") && !ask.contains("Basic bWU6cHc=") {
                        let no = "HTTP/1.1 401 No\r\nwww-authenticate: Basic realm=\"x\"\r\ncontent-length: 0\r\n\r\n";
                        s.write_all(no.as_bytes()).await.unwrap();
                        continue;
                    }
                    let (body, tag) = f.lock().unwrap().clone();
                    let low = ask.to_ascii_lowercase();
                    let range = low.lines().find_map(|l| l.strip_prefix("range: bytes=")).and_then(|v| v.split_once('-'));
                    let (a, b) = match range {
                        Some((a, b)) => (a.parse().unwrap(), b.parse().map_or(body.len(), |b: usize| (b + 1).min(body.len()))),
                        None => (0, body.len()),
                    };
                    let status = if range.is_some() { "206 Partial Content" } else { "200 OK" };
                    let head = format!(
                        "HTTP/1.1 {status}\r\ncontent-length: {}\r\ncontent-range: bytes {a}-{}/{}\r\netag: {tag}\r\n\r\n",
                        b - a, b.max(1) - 1, body.len()
                    );
                    if s.write_all(head.as_bytes()).await.is_err() || s.write_all(&body[a..b]).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    Site { url, file, requests }
}
