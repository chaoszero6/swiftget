//! The phone's side.
use crate::{check_url, provider, sha256, Code, Error, Reply, Request, Result, MAX_LINE, SERVICE};
use mdns_sd::{ServiceDaemon, ServiceEvent};
use rustls::{
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{verify_tls12_signature, verify_tls13_signature, CryptoProvider},
    pki_types::{CertificateDer, ServerName, UnixTime},
    CertificateError, DigitallySignedStruct, SignatureScheme,
};
use serde::{Deserialize, Serialize};
use std::{net::IpAddr, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
    time::timeout,
};
use tokio_rustls::TlsConnector;

/// A paired PC, as the phone remembers it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pc {
    pub name: String,
    pub addresses: Vec<IpAddr>,
    pub port: u16,
    pub fingerprint: String,
    pub token: String,
}

/// Accepts exactly the certificate named in the QR code.
#[derive(Debug)]
struct Pinned(String, Arc<CryptoProvider>);

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        cert: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        if sha256(cert) == self.0 {
            return Ok(ServerCertVerified::assertion());
        }
        Err(CertificateError::ApplicationVerificationFailure.into())
    }
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(message, cert, signed, &self.1.signature_verification_algorithms)
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, cert, signed, &self.1.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.1.signature_verification_algorithms.supported_schemes()
    }
}

async fn ask(addresses: &[IpAddr], port: u16, fingerprint: &str, request: &Request) -> Result<Option<String>> {
    let config = rustls::ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Pinned(fingerprint.into(), provider())))
        .with_no_client_auth();
    let connector = TlsConnector::from(Arc::new(config));
    for ip in addresses {
        let Ok(Ok(sock)) = timeout(Duration::from_secs(3), TcpStream::connect((*ip, port))).await else { continue };
        let name = ServerName::try_from("swiftget.local").map_err(|_| Error::BadCode)?;
        // Another machine may have this address now, so a wrong certificate means "keep looking".
        let Ok(Ok(mut tls)) = timeout(Duration::from_secs(5), connector.connect(name, sock)).await else { continue };
        tls.write_all(format!("{}\n", serde_json::to_string(request)?).as_bytes()).await?;
        let mut line = String::new();
        let mut reader = BufReader::new((&mut tls).take(MAX_LINE));
        timeout(Duration::from_secs(20), reader.read_line(&mut line)).await.map_err(|_| Error::Unreachable)??;
        return match serde_json::from_str(&line)? {
            Reply::Ok(v) => Ok(v),
            Reply::Error(e) => Err(Error::Refused(e)),
        };
    }
    Err(Error::Unreachable)
}

pub async fn pair(code: &Code, phone: &str) -> Result<Pc> {
    let request = Request::Pair { secret: code.secret.clone(), name: phone.into() };
    let token = ask(&code.addresses, code.port, &code.fingerprint, &request).await?.ok_or(Error::BadCode)?;
    Ok(Pc {
        name: code.name.clone(),
        addresses: code.addresses.clone(),
        port: code.port,
        fingerprint: code.fingerprint.clone(),
        token,
    })
}

/// Sends a link, searching the network if the PC has moved. `pc` is updated when it has.
pub async fn send(pc: &mut Pc, url: &str, open: bool) -> Result<()> {
    if !check_url(url, open) {
        return Err(Error::Refused("this kind of link cannot be sent".into()));
    }
    let request = Request::Send { token: pc.token.clone(), url: url.into(), open };
    match ask(&pc.addresses, pc.port, &pc.fingerprint, &request).await {
        Err(Error::Unreachable) => {}
        other => return other.map(|_| ()),
    }
    let (addresses, port) = find(&pc.fingerprint).await.ok_or(Error::Unreachable)?;
    ask(&addresses, port, &pc.fingerprint, &request).await?;
    (pc.addresses, pc.port) = (addresses, port);
    Ok(())
}

async fn find(fingerprint: &str) -> Option<(Vec<IpAddr>, u16)> {
    let daemon = ServiceDaemon::new().ok()?;
    let events = daemon.browse(SERVICE).ok()?;
    let wanted = fingerprint.get(..32)?;
    let search = async {
        while let Ok(event) = events.recv_async().await {
            if let ServiceEvent::ServiceResolved(info) = event {
                if info.get_fullname().starts_with(wanted) {
                    let found = info.get_addresses_v4().into_iter().map(IpAddr::V4).collect();
                    return Some((found, info.get_port()));
                }
            }
        }
        None
    };
    let found = timeout(Duration::from_secs(5), search).await.ok().flatten();
    let _ = daemon.shutdown();
    found
}
