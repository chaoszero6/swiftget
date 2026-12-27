//! "Send to PC": a phone hands links to the desktop app over the local network.
//!
//! The QR code carries the PC's certificate fingerprint and a one-time secret. The phone accepts
//! only that certificate, so nobody on the network can read or redirect links, and the PC accepts
//! only phones that hold a token it gave out while pairing.
pub mod client;
pub mod server;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{net::IpAddr, sync::Arc};

pub const SERVICE: &str = "_swiftget._tcp.local.";
const MAX_LINE: u64 = 16 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Refused(String),
    #[error("this is not a SwiftGet pairing code")]
    BadCode,
    #[error("the PC could not be reached; check that SwiftGet is running there and both use the same Wi-Fi")]
    Unreachable,
    #[error("connection problem: {0}")]
    Io(#[from] std::io::Error),
    #[error("encryption problem: {0}")]
    Tls(#[from] rustls::Error),
    #[error("certificate problem: {0}")]
    Certificate(#[from] rcgen::Error),
    #[error("unreadable message")]
    Message(#[from] serde_json::Error),
}
pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Request {
    Pair { secret: String, name: String },
    Send { token: String, url: String, open: bool },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Reply {
    Ok(Option<String>),
    Error(String),
}

/// What the QR code says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Code {
    pub name: String,
    pub addresses: Vec<IpAddr>,
    pub port: u16,
    pub fingerprint: String,
    pub secret: String,
}

impl Code {
    pub fn to_text(&self) -> String {
        let name = percent_encoding::utf8_percent_encode(&self.name, percent_encoding::NON_ALPHANUMERIC);
        let list: Vec<String> = self.addresses.iter().map(IpAddr::to_string).collect();
        let (port, fp, secret) = (self.port, &self.fingerprint, &self.secret);
        format!("swiftget:pair?n={name}&a={}&p={port}&f={fp}&s={secret}", list.join(","))
    }

    pub fn parse(text: &str) -> Result<Self> {
        let query = text.trim().strip_prefix("swiftget:pair?").ok_or(Error::BadCode)?;
        let get = |key: &str| {
            query.split('&').find_map(|p| p.split_once('=').filter(|(k, _)| *k == key)).map(|(_, v)| v)
        };
        let hex = |key| {
            get(key).filter(|v| v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit())).ok_or(Error::BadCode)
        };
        let addresses: Option<Vec<IpAddr>> =
            get("a").and_then(|a| a.split(',').take(8).map(|a| a.parse().ok()).collect());
        let name = percent_encoding::percent_decode_str(get("n").unwrap_or("PC")).decode_utf8_lossy();
        Ok(Self {
            name: clean_name(&name),
            addresses: addresses.ok_or(Error::BadCode)?,
            port: get("p").and_then(|p| p.parse().ok()).ok_or(Error::BadCode)?,
            fingerprint: hex("f")?.to_string(),
            secret: hex("s")?.to_string(),
        })
    }
}

fn clean_name(name: &str) -> String {
    let name: String = name.chars().filter(|c| !c.is_control()).take(40).collect();
    if name.trim().is_empty() { "Unnamed".into() } else { name.trim().into() }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn sha256(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

fn random() -> Result<String> {
    let mut bytes = [0; 32];
    provider().secure_random.fill(&mut bytes).map_err(|_| rustls::Error::FailedToGetRandomBytes)?;
    Ok(hex(&bytes))
}

/// Links a phone may send: web and FTP addresses, nothing that reaches into the PC.
fn check_url(url: &str, open: bool) -> bool {
    let schemes: &[&str] = if open { &["http://", "https://"] } else { &["http://", "https://", "ftp://"] };
    let start = url.get(..8.min(url.len())).unwrap_or("").to_ascii_lowercase();
    schemes.iter().any(|s| start.starts_with(s)) && !url.chars().any(|c| c.is_control() || c == ' ')
}
