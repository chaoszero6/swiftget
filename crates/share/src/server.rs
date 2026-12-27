//! The PC's side.
use crate::{check_url, clean_name, provider, random, sha256, Code, Error, Reply, Request, Result, MAX_LINE, SERVICE};
use mdns_sd::{ServiceDaemon, ServiceInfo};
use rustls::pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer};
use serde::{Deserialize, Serialize};
use std::{
    future::Future,
    net::IpAddr,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::Semaphore,
};
use tokio_rustls::TlsAcceptor;

const CODE_LIFETIME: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    pub name: String,
    /// Only a hash: the file alone does not let anyone pose as the phone.
    token_hash: String,
}

/// A link from a paired phone. `open` asks for the browser instead of a download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Incoming {
    pub device: String,
    pub url: String,
    pub open: bool,
}

pub type Handler =
    Box<dyn Fn(Incoming) -> Pin<Box<dyn Future<Output = std::result::Result<(), String>> + Send>> + Send + Sync>;

#[derive(Serialize, Deserialize)]
struct Saved {
    certificate: String,
    key: String,
    port: u16,
    devices: Vec<Device>,
}

pub struct Server {
    file: PathBuf,
    name: String,
    fingerprint: String,
    saved: Mutex<Saved>,
    pairing: Mutex<Option<(String, Instant)>>,
    handler: Handler,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    let part = path.with_extension("part");
    let _ = std::fs::remove_file(&part);
    let mut f = std::fs::OpenOptions::new();
    f.create_new(true).write(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut f, 0o600);
    std::io::Write::write_all(&mut f.open(&part)?, text.as_bytes())?;
    std::fs::rename(&part, path)
}

impl Server {
    /// Loads this PC's identity and paired phones, or creates them on first use.
    pub fn open(file: PathBuf, name: &str, handler: Handler) -> Result<Arc<Self>> {
        let saved = match std::fs::read_to_string(&file) {
            Ok(text) => serde_json::from_str(&text)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let made = rcgen::generate_simple_self_signed(vec!["swiftget.local".into()])?;
                Saved {
                    certificate: made.cert.pem(),
                    key: made.signing_key.serialize_pem(),
                    port: 0,
                    devices: Vec::new(),
                }
            }
            Err(e) => return Err(e.into()),
        };
        let der = CertificateDer::from_pem_slice(saved.certificate.as_bytes()).map_err(std::io::Error::other)?;
        let me = Self {
            file,
            name: clean_name(name),
            fingerprint: sha256(&der),
            saved: Mutex::new(saved),
            pairing: Mutex::default(),
            handler,
        };
        me.save()?;
        Ok(Arc::new(me))
    }

    fn save(&self) -> Result<()> {
        let text = serde_json::to_string(&*lock(&self.saved))?;
        Ok(write_private(&self.file, &text)?)
    }

    pub fn devices(&self) -> Vec<Device> {
        lock(&self.saved).devices.clone()
    }

    pub fn remove_device(&self, id: &str) -> Result<()> {
        lock(&self.saved).devices.retain(|d| d.id != id);
        self.save()
    }

    /// A fresh one-time pairing code. Any earlier code stops working.
    pub fn new_code(&self, addresses: Vec<IpAddr>) -> Result<Code> {
        let secret = random()?;
        *lock(&self.pairing) = Some((secret.clone(), Instant::now()));
        Ok(Code {
            name: self.name.clone(),
            addresses,
            port: lock(&self.saved).port,
            fingerprint: self.fingerprint.clone(),
            secret,
        })
    }

    pub fn cancel_code(&self) {
        *lock(&self.pairing) = None;
    }

    /// Takes the port used last time if it is free, so phones find the PC without searching.
    pub async fn bind(&self, ip: IpAddr) -> Result<TcpListener> {
        let last = lock(&self.saved).port;
        let listener = match TcpListener::bind((ip, last)).await {
            Ok(l) => l,
            Err(_) => TcpListener::bind((ip, 0)).await?,
        };
        lock(&self.saved).port = listener.local_addr()?.port();
        self.save()?;
        Ok(listener)
    }

    /// Announces the PC on the local network until the returned value is dropped or shut down.
    pub fn announce(&self) -> std::result::Result<ServiceDaemon, mdns_sd::Error> {
        let daemon = ServiceDaemon::new()?;
        let id = &self.fingerprint[..32];
        let port = lock(&self.saved).port;
        let info = ServiceInfo::new(SERVICE, id, &format!("{id}.local."), "", port, None)?.enable_addr_auto();
        daemon.register(info)?;
        Ok(daemon)
    }

    pub async fn serve(self: Arc<Self>, listener: TcpListener) -> Result<()> {
        let config = {
            let saved = lock(&self.saved);
            let cert = CertificateDer::from_pem_slice(saved.certificate.as_bytes()).map_err(std::io::Error::other)?;
            let key = PrivateKeyDer::from_pem_slice(saved.key.as_bytes()).map_err(std::io::Error::other)?;
            rustls::ServerConfig::builder_with_provider(provider())
                .with_safe_default_protocol_versions()?
                .with_no_client_auth()
                .with_single_cert(vec![cert], key)?
        };
        let acceptor = TlsAcceptor::from(Arc::new(config));
        let slots = Arc::new(Semaphore::new(16));
        loop {
            let Ok((sock, _)) = listener.accept().await else {
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            };
            // Beyond the limit, connections are dropped rather than queued.
            let Ok(slot) = slots.clone().try_acquire_owned() else { continue };
            let (me, acceptor) = (self.clone(), acceptor.clone());
            tokio::spawn(async move {
                let _slot = slot;
                let _ = tokio::time::timeout(Duration::from_secs(20), me.client(sock, acceptor)).await;
            });
        }
    }

    async fn client(&self, sock: TcpStream, acceptor: TlsAcceptor) -> Result<()> {
        let mut tls = acceptor.accept(sock).await?;
        let mut line = String::new();
        BufReader::new((&mut tls).take(MAX_LINE)).read_line(&mut line).await?;
        let reply = match self.answer(serde_json::from_str(&line)?).await {
            Ok(v) => Reply::Ok(v),
            Err(e) => Reply::Error(e.to_string()),
        };
        tls.write_all(format!("{}\n", serde_json::to_string(&reply)?).as_bytes()).await?;
        tls.shutdown().await?;
        Ok(())
    }

    async fn answer(&self, request: Request) -> Result<Option<String>> {
        let refuse = |why: &str| Error::Refused(why.into());
        match request {
            Request::Pair { secret, name } => {
                {
                    let mut pairing = lock(&self.pairing);
                    let valid = pairing.as_ref().is_some_and(|(s, at)| {
                        sha256(s.as_bytes()) == sha256(secret.as_bytes()) && at.elapsed() < CODE_LIFETIME
                    });
                    if !valid {
                        return Err(refuse("this pairing code has expired; show a new one on the PC"));
                    }
                    *pairing = None;
                }
                let token = random()?;
                let device =
                    Device { id: random()?[..16].into(), name: clean_name(&name), token_hash: sha256(token.as_bytes()) };
                lock(&self.saved).devices.push(device);
                self.save()?;
                Ok(Some(token))
            }
            Request::Send { token, url, open } => {
                let hash = sha256(token.as_bytes());
                let device = lock(&self.saved).devices.iter().find(|d| d.token_hash == hash).map(|d| d.name.clone());
                let device = device.ok_or_else(|| refuse("this phone is not paired with the PC"))?;
                if !check_url(&url, open) {
                    return Err(refuse("this kind of link cannot be sent"));
                }
                (self.handler)(Incoming { device, url, open }).await.map_err(Error::Refused)?;
                Ok(None)
            }
        }
    }
}
