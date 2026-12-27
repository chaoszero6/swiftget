//! Signing in to servers and proxies: Basic, NTLM, and Negotiate (Kerberos).
use crate::{account, ntlm, proxy::Proxy, Error, Result};
use base64::{prelude::BASE64_STANDARD as B64, Engine};
use reqwest::{
    header::{HeaderMap, HeaderName, AUTHORIZATION, WWW_AUTHENTICATE},
    Client, RequestBuilder, Response, StatusCode, Url,
};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

/// A saved sign-in for one server.
#[derive(Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Login {
    /// `files.example.com`, optionally with a port.
    pub site: String,
    /// NTLM accounts may be written `DOMAIN\name`.
    pub user: String,
    pub password: String,
    /// Use the account this computer is signed in with instead.
    pub current: bool,
}

// Keeps the password out of logs.
impl std::fmt::Debug for Login {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Login({})", self.site)
    }
}

impl Login {
    pub(crate) fn covers(&self, url: &Url) -> bool {
        let host = url.host_str().unwrap_or("");
        let site = self.site.trim();
        site.eq_ignore_ascii_case(host)
            || url.port_or_known_default().is_some_and(|p| site.eq_ignore_ascii_case(&format!("{host}:{p}")))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Scheme {
    Negotiate,
    Ntlm,
    Basic,
}

impl Scheme {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Scheme::Negotiate => "Negotiate",
            Scheme::Ntlm => "NTLM",
            Scheme::Basic => "Basic",
        }
    }

    /// The best of what a server offers that this login can do.
    fn pick(offers: &[String], login: &Login) -> Option<Self> {
        let wanted: &[Self] = if login.current { &[Self::Negotiate, Self::Ntlm] } else { &[Self::Ntlm, Self::Basic] };
        wanted.iter().copied().find(|w| {
            offers.iter().any(|o| o.split_whitespace().next().is_some_and(|s| s.eq_ignore_ascii_case(w.name())))
        })
    }
}

/// One conversation of sign-in messages.
pub(crate) enum Talk {
    Ntlm { user: String, password: String },
    Account(account::Context),
}

impl Talk {
    pub(crate) fn new(login: &Login, host: &str) -> Result<Self> {
        Ok(match login.current {
            true => Self::Account(account::Context::new(host).map_err(Error::SignIn)?),
            false => Self::Ntlm { user: login.user.clone(), password: login.password.clone() },
        })
    }

    /// The next message. The system's library may ask a server on the network, so this can block.
    fn next(&mut self, theirs: &[u8]) -> Result<Vec<u8>> {
        match self {
            Self::Ntlm { .. } if theirs.is_empty() => Ok(ntlm::hello()),
            Self::Ntlm { user, password } => ntlm::answer(theirs, user, password)
                .ok_or_else(|| Error::SignIn("the server sent an unreadable sign-in message".into())),
            Self::Account(c) => c.step(theirs).map_err(Error::SignIn),
        }
    }

    /// The next message as header text, given the server's offers, or None when it has nothing to answer.
    pub(crate) async fn header(mut self, scheme: Scheme, offers: &[String], first: bool) -> Result<Option<(Self, String)>> {
        let theirs = offers.iter().find_map(|o| {
            let (name, data) = o.split_once(' ')?;
            name.eq_ignore_ascii_case(scheme.name()).then(|| B64.decode(data.trim()).ok()).flatten()
        });
        if theirs.is_none() && !first {
            return Ok(None); // refused
        }
        let (me, token) = tokio::task::spawn_blocking(move || {
            let token = self.next(&theirs.unwrap_or_default());
            (self, token)
        })
        .await
        .map_err(std::io::Error::other)?;
        Ok(Some((me, format!("{} {}", scheme.name(), B64.encode(token?)))))
    }
}

/// A program with its proxy, saved sign-ins, and what it learned about servers.
#[derive(Clone)]
pub struct Session {
    client: Client,
    proxy: Proxy,
    logins: Arc<Vec<Login>>,
    known: Arc<Mutex<HashMap<String, Scheme>>>,
}

fn builder() -> reqwest::ClientBuilder {
    let client = Client::builder().connect_timeout(Duration::from_secs(20));
    // Reading Android's own certificate list needs Java glue; Mozilla's list is built in instead.
    #[cfg(target_os = "android")]
    let client = client.tls_certs_only(
        webpki_root_certs::TLS_SERVER_ROOT_CERTS.iter().filter_map(|c| reqwest::Certificate::from_der(c).ok()),
    );
    client
}

fn values(h: &HeaderMap, name: HeaderName) -> Vec<String> {
    h.get_all(name).iter().filter_map(|v| v.to_str().ok()).map(str::to_string).collect()
}

impl Session {
    pub fn new(proxy: Proxy, logins: Arc<Vec<Login>>) -> Result<Self> {
        let client = proxy.client(builder())?.build()?;
        Ok(Self { client, proxy, logins, known: Arc::default() })
    }

    /// For requests that never need a sign-in box.
    pub fn client(&self) -> &Client {
        &self.client
    }

    /// Sends a request and signs in if the server asks. `own` belongs to the address's own server and
    /// goes before the saved sign-ins. `make` may be called several times.
    pub async fn send(
        &self,
        url: &str,
        own: Option<&(String, String)>,
        make: impl Fn(&Client, &str) -> RequestBuilder,
    ) -> Result<Response> {
        let asked = Url::parse(url).map_err(|_| Error::BadUrl)?;
        let login_for = |at: &Url| match own {
            // A redirect must not carry the password to another server.
            Some((user, password)) if at.origin() == asked.origin() => {
                Some(Login { user: user.clone(), password: password.clone(), ..Login::default() })
            }
            _ => self.logins.iter().find(|l| l.covers(at)).cloned().filter(|_| at.scheme() == "https" || asked.scheme() == "http"),
        };
        let place = |at: &Url| at.origin().ascii_serialization();
        let known = |at: &Url| self.known.lock().unwrap_or_else(|e| e.into_inner()).get(&place(at)).copied();

        let mut at = asked.clone();
        if let (Some(login), Some(scheme)) = (login_for(&asked), known(&asked)) {
            if scheme == Scheme::Basic {
                return Ok(make(&self.client, url).basic_auth(&login.user, Some(&login.password)).send().await?);
            }
        } else {
            let first = make(&self.client, url).send().await?;
            at = first.url().clone();
            let (true, Some(login)) = (first.status() == StatusCode::UNAUTHORIZED, login_for(&at)) else {
                return Ok(first);
            };
            let Some(scheme) = Scheme::pick(&values(first.headers(), WWW_AUTHENTICATE), &login) else {
                return Ok(first);
            };
            self.known.lock().unwrap_or_else(|e| e.into_inner()).insert(place(&at), scheme);
            if scheme == Scheme::Basic {
                let again = make(&self.client, at.as_str()).basic_auth(&login.user, Some(&login.password));
                return Ok(again.send().await?);
            }
        }
        let (Some(login), Some(scheme)) = (login_for(&at), known(&at)) else { return Err(Error::Status(401)) };

        // These sign in a connection, not a request. A client of our own that keeps one connection
        // makes sure that all messages travel on the same one.
        let client = self.proxy.client(builder())?.http1_only().pool_max_idle_per_host(1).build()?;
        let mut talk = Talk::new(&login, at.host_str().unwrap_or(""))?;
        let (mut offers, mut first) = (Vec::new(), true);
        loop {
            let Some((next, text)) = talk.header(scheme, &offers, first).await? else {
                return Err(Error::Status(401));
            };
            (talk, first) = (next, false);
            let answer = make(&client, at.as_str()).header(AUTHORIZATION, text).send().await?;
            if answer.status() != StatusCode::UNAUTHORIZED {
                return Ok(answer);
            }
            offers = values(answer.headers(), WWW_AUTHENTICATE);
            // Read to the end, or the connection cannot be used again.
            answer.bytes().await?;
        }
    }
}
