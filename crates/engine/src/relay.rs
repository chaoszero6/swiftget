//! A small proxy on this computer that signs in to a company proxy with NTLM or Kerberos. Everything
//! else, including the video tool, then needs only an ordinary proxy address.
use crate::{
    proxy::{Auth, Mode, Proxy},
    signin::{Login, Scheme, Talk},
    Error, Result,
};
use base64::{prelude::BASE64_STANDARD as B64, Engine};
use std::{io::Error as Io, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    runtime::Handle,
};

const LARGEST_HEAD: usize = 64 * 1024;

/// Starts a relay for `real` and returns how to reach it.
pub(crate) fn start(real: &Proxy, runtime: &Handle) -> Result<Proxy> {
    let mut secret = [0; 24];
    getrandom::fill(&mut secret).map_err(|e| Io::other(e.to_string()))?;
    let password: String = secret.iter().map(|b| format!("{b:02x}")).collect();
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port();
    // Other users of this computer must not be able to borrow the sign-in.
    let ticket = format!("Basic {}", B64.encode(format!("swiftget:{password}")));
    let shared = Arc::new((real.clone(), ticket));
    let _inside = runtime.enter();
    let listener = TcpListener::from_std(listener)?;
    runtime.spawn(async move {
        loop {
            match listener.accept().await {
                Ok((sock, _)) => {
                    let shared = shared.clone();
                    tokio::spawn(async move { serve(sock, &shared.0, &shared.1).await });
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        }
    });
    Ok(Proxy {
        mode: Mode::Http, host: "127.0.0.1".into(), port, user: "swiftget".into(), password, auth: Auth::Basic,
        bypass: real.bypass.clone(),
    })
}

/// Reads up to and including the empty line. One byte at a time, so nothing after it is swallowed.
async fn head(s: &mut (impl AsyncReadExt + Unpin)) -> std::io::Result<Vec<String>> {
    let mut bytes = Vec::new();
    while !bytes.ends_with(b"\r\n\r\n") {
        if bytes.len() > LARGEST_HEAD {
            return Err(Io::other("the headers are too long"));
        }
        bytes.push(s.read_u8().await?);
    }
    Ok(String::from_utf8_lossy(&bytes).lines().filter(|l| !l.is_empty()).map(str::to_string).collect())
}

fn header<'a>(lines: &'a [String], name: &'a str) -> impl Iterator<Item = &'a str> {
    lines.iter().skip(1).filter_map(|l| l.split_once(':')).filter(move |(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.trim())
}

fn code(answer: &[String]) -> &str {
    answer.first().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("")
}

/// Skips the page that comes with a refusal, so the next answer can be read.
async fn skip_body(s: &mut (impl AsyncReadExt + Unpin), answer: &[String]) -> std::io::Result<()> {
    if header(answer, "transfer-encoding").any(|v| v.to_ascii_lowercase().contains("chunked")) {
        loop {
            let mut line = Vec::new();
            while !line.ends_with(b"\r\n") {
                if line.len() > 1024 {
                    return Err(Io::other("unreadable answer"));
                }
                line.push(s.read_u8().await?);
            }
            let text = String::from_utf8_lossy(&line);
            let size = u64::from_str_radix(text.split(';').next().unwrap_or("").trim(), 16).map_err(Io::other)?;
            tokio::io::copy(&mut s.take(size + 2), &mut tokio::io::sink()).await?;
            if size == 0 {
                return Ok(());
            }
        }
    }
    let size = header(answer, "content-length").next().and_then(|v| v.parse().ok()).unwrap_or(0);
    tokio::io::copy(&mut s.take(size), &mut tokio::io::sink()).await.map(|_| ())
}

async fn serve(mut sock: TcpStream, real: &Proxy, ticket: &str) {
    let Ok(Ok(ask)) = tokio::time::timeout(Duration::from_secs(30), head(&mut sock)).await else { return };
    if !header(&ask, "proxy-authorization").any(|v| v == ticket) {
        let no = "HTTP/1.1 407 Sign-in needed\r\nProxy-Authenticate: Basic realm=\"SwiftGet\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let _ = sock.write_all(no.as_bytes()).await;
        return;
    }
    let tunnel = ask[0].starts_with("CONNECT ");
    let ready = tokio::time::timeout(Duration::from_secs(60), open(real, &ask, tunnel)).await;
    let (mut far, answer) = match ready.unwrap_or(Err(Error::Stalled)) {
        Ok(done) => done,
        Err(e) => {
            let code = if matches!(e, Error::Proxy(_) | Error::SignIn(_)) { "407 Sign-in failed" } else { "502 Bad Gateway" };
            let text = format!("the company proxy could not be used: {e}");
            // Signing in is the likeliest reason, and the one that the user can do something about.
            let head = format!("HTTP/1.1 {code}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", text.len());
            let _ = sock.write_all((head + &text).as_bytes()).await;
            return;
        }
    };
    if sock.write_all(answer.as_bytes()).await.is_err() {
        return;
    }
    if tunnel {
        let _ = tokio::io::copy_bidirectional(&mut sock, &mut far).await;
        return;
    }
    // One request per connection; more bytes from our side mean the reader has left.
    let (mut from, mut to) = sock.split();
    tokio::select! {
        _ = tokio::io::copy(&mut far, &mut to) => {}
        _ = from.read_u8() => {}
    }
}

/// Connects, signs in and passes the request on. Returns the connection and the answer's headers.
async fn open(real: &Proxy, ask: &[String], tunnel: bool) -> Result<(TcpStream, String)> {
    let host = real.host.trim().trim_matches(['[', ']']);
    let mut far = TcpStream::connect((host, real.port)).await?;
    let has_body = header(ask, "transfer-encoding").next().is_some() || header(ask, "content-length").any(|v| v != "0");
    if !tunnel && has_body {
        return Err(Error::Proxy("only plain requests can be passed on".into()));
    }
    let own = ["proxy-authorization", "proxy-connection", "connection"];
    let keep = |l: &&String| !own.iter().any(|n| l.split(':').next().is_some_and(|name| name.eq_ignore_ascii_case(n)));
    let plain: String = ask.iter().filter(keep).map(|l| format!("{l}\r\n")).collect();
    let login =
        Login { user: real.user.clone(), password: real.password.clone(), current: real.auth == Auth::Account, ..Login::default() };
    let scheme = if login.current { Scheme::Negotiate } else { Scheme::Ntlm };
    let mut talk = Talk::new(&login, host)?;
    let (mut offers, mut first) = (Vec::new(), true);
    loop {
        let Some((next, text)) = talk.header(scheme, &offers, first).await? else {
            return Err(Error::Proxy("the proxy did not accept the sign-in".into()));
        };
        (talk, first) = (next, false);
        let request = format!("{plain}Proxy-Connection: Keep-Alive\r\nProxy-Authorization: {text}\r\n\r\n");
        far.write_all(request.as_bytes()).await?;
        let answer = head(&mut far).await?;
        if code(&answer) == "407" {
            offers = header(&answer, "proxy-authenticate").map(str::to_string).collect();
            skip_body(&mut far, &answer).await?;
            continue;
        }
        let mut out: String = answer.iter().filter(keep).map(|l| format!("{l}\r\n")).collect();
        if !tunnel {
            out += "Connection: close\r\n";
        }
        return Ok((far, out + "\r\n"));
    }
}
