//! Going through a proxy server.
use crate::{Error, Result};
use base64::Engine;
use std::io::{Error as Io, ErrorKind};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Whatever this computer is set up to use.
    #[default]
    System,
    Direct,
    Http,
    Socks,
}

/// How to sign in to an HTTP proxy.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Auth {
    #[default]
    Basic,
    Ntlm,
    /// Kerberos or Windows, with the account this computer is signed in with.
    Account,
}

#[derive(Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Proxy {
    pub mode: Mode,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
    pub auth: Auth,
    /// Sites reached without the proxy.
    pub bypass: Vec<String>,
}

// Keeps the password out of logs.
impl std::fmt::Debug for Proxy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Proxy({:?} {}:{})", self.mode, self.host, self.port)
    }
}

impl Proxy {
    /// The proxy's address with its sign-in; None unless one was entered by hand.
    fn url(&self) -> Result<Option<reqwest::Url>> {
        let scheme = match self.mode {
            Mode::System | Mode::Direct => return Ok(None),
            Mode::Http => "http",
            // The h lets the proxy look up names, so they do not leak to the local network.
            Mode::Socks => "socks5h",
        };
        let bad = || Error::Proxy("enter the proxy's address and port".into());
        let host = self.host.trim();
        if host.is_empty() || self.port == 0 || host.contains(['/', '@', '?', '#', ' ']) {
            return Err(bad());
        }
        let host = if host.contains(':') && !host.starts_with('[') { format!("[{host}]") } else { host.into() };
        let mut url = reqwest::Url::parse(&format!("{scheme}://{host}:{}", self.port)).map_err(|_| bad())?;
        if !self.user.is_empty() {
            url.set_username(&self.user).map_err(|_| bad())?;
            url.set_password(Some(&self.password)).map_err(|_| bad())?;
        }
        Ok(Some(url))
    }

    /// Whether signing in takes several messages, which `relay` handles.
    pub(crate) fn needs_relay(&self) -> bool {
        self.mode == Mode::Http && self.auth != Auth::Basic
    }

    pub(crate) fn client(&self, builder: reqwest::ClientBuilder) -> Result<reqwest::ClientBuilder> {
        Ok(match (self.mode, self.url()?) {
            (Mode::System, _) => builder,
            (_, None) => builder.no_proxy(),
            (_, Some(url)) => {
                let except = reqwest::NoProxy::from_string(&self.bypass.join(","));
                builder.proxy(reqwest::Proxy::all(url)?.no_proxy(except))
            }
        })
    }

    /// Given through the environment: other users can see a command line, but not this.
    pub(crate) fn command(&self, c: &mut tokio::process::Command) -> Result<()> {
        if self.mode == Mode::Direct {
            c.args(["--proxy", ""]);
        }
        if let Some(url) = self.url()? {
            for name in ["http_proxy", "https_proxy", "all_proxy"] {
                c.env(name, url.as_str());
                // On Windows both spellings are the same variable.
                #[cfg(unix)]
                c.env(name.to_uppercase(), url.as_str());
            }
            c.env("no_proxy", self.bypass.join(","));
            #[cfg(unix)]
            c.env("NO_PROXY", self.bypass.join(","));
        }
        Ok(())
    }

    fn bypasses(&self, host: &str) -> bool {
        let host = host.to_ascii_lowercase();
        self.bypass.iter().map(|b| b.trim().trim_start_matches("*.").trim_start_matches('.').to_ascii_lowercase()).any(
            |b| !b.is_empty() && (host == b || host.strip_suffix(&b).is_some_and(|rest| rest.ends_with('.'))),
        )
    }

    /// Whether plain connections to `host` go through `connect`'s tunnel.
    pub(crate) fn tunnels(&self, host: &str) -> bool {
        matches!(self.mode, Mode::Http | Mode::Socks) && !self.bypasses(host)
    }

    /// Opens a plain connection, for FTP.
    pub(crate) async fn connect(&self, host: &str, port: u16) -> std::io::Result<TcpStream> {
        if !self.tunnels(host) {
            return TcpStream::connect((host, port)).await;
        }
        let mut s = TcpStream::connect((self.host.trim().trim_matches(['[', ']']), self.port)).await?;
        match self.mode {
            Mode::Socks => self.socks(&mut s, host, port).await?,
            _ => self.http(&mut s, host, port).await?,
        }
        Ok(s)
    }

    async fn http(&self, s: &mut TcpStream, host: &str, port: u16) -> std::io::Result<()> {
        let host = if host.contains(':') { format!("[{host}]") } else { host.into() };
        let mut ask = format!("CONNECT {host}:{port} HTTP/1.1\r\nHost: {host}:{port}\r\n");
        if !self.user.is_empty() {
            let login = base64::prelude::BASE64_STANDARD.encode(format!("{}:{}", self.user, self.password));
            ask += &format!("Proxy-Authorization: Basic {login}\r\n");
        }
        s.write_all(format!("{ask}\r\n").as_bytes()).await?;
        // One byte at a time, so nothing the server says after the headers is swallowed.
        let mut answer = Vec::new();
        while !answer.ends_with(b"\r\n\r\n") {
            if answer.len() > 8192 {
                return Err(Io::new(ErrorKind::InvalidData, "the proxy gave an unreadable answer"));
            }
            answer.push(s.read_u8().await?);
        }
        let line = String::from_utf8_lossy(&answer);
        let code = line.split_whitespace().nth(1).unwrap_or("");
        match code {
            "200" => Ok(()),
            "407" => Err(Io::new(ErrorKind::PermissionDenied, "the proxy did not accept the user name and password")),
            _ => Err(Io::other(format!("the proxy refused the connection ({code})"))),
        }
    }

    async fn socks(&self, s: &mut TcpStream, host: &str, port: u16) -> std::io::Result<()> {
        let short = |text: &str| u8::try_from(text.len()).map_err(|_| Io::new(ErrorKind::InvalidInput, "too long"));
        let login = !self.user.is_empty();
        s.write_all(if login { &[5, 2, 0, 2] } else { &[5, 1, 0] }).await?;
        let mut pick = [0; 2];
        s.read_exact(&mut pick).await?;
        match pick {
            [5, 0] => {}
            [5, 2] if login => {
                let mut m = vec![1, short(&self.user)?];
                m.extend(self.user.as_bytes());
                m.push(short(&self.password)?);
                m.extend(self.password.as_bytes());
                s.write_all(&m).await?;
                s.read_exact(&mut pick).await?;
                if pick[1] != 0 {
                    let text = "the proxy did not accept the user name and password";
                    return Err(Io::new(ErrorKind::PermissionDenied, text));
                }
            }
            _ => return Err(Io::new(ErrorKind::PermissionDenied, "the proxy wants a user name and password")),
        }
        let mut m = vec![5, 1, 0, 3, short(host)?];
        m.extend(host.as_bytes());
        m.extend(port.to_be_bytes());
        s.write_all(&m).await?;
        let mut head = [0; 4];
        s.read_exact(&mut head).await?;
        if head[1] != 0 {
            return Err(Io::other(format!("the proxy could not connect (code {})", head[1])));
        }
        let address = match head[3] {
            1 => 4,
            4 => 16,
            _ => s.read_u8().await? as usize,
        };
        s.read_exact(&mut vec![0; address + 2]).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_the_listed_sites() {
        let p = Proxy { mode: Mode::Http, bypass: vec!["example.com".into(), "*.lan".into()], ..Proxy::default() };
        assert!(!p.tunnels("example.com") && !p.tunnels("a.Example.com") && !p.tunnels("nas.lan"));
        assert!(p.tunnels("notexample.com"));
    }

    #[test]
    fn needs_a_usable_address() {
        let p = Proxy { mode: Mode::Socks, host: "p".into(), port: 1, user: "a@b".into(), password: "c:/d".into(), ..Proxy::default() };
        assert_eq!(p.url().unwrap().unwrap().as_str(), "socks5h://a%40b:c%3A%2Fd@p:1");
        assert!(Proxy { host: "p/x".into(), ..p.clone() }.url().is_err());
        assert!(Proxy { port: 0, ..p }.url().is_err());
    }
}
