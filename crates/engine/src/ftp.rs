//! FTP transport. Each connection opens its own session and starts at an offset.
use crate::{filename, http::{Options, Remote}, Error, Result};
use futures_util::{stream, Stream};
use percent_encoding::percent_decode_str;
use reqwest::Url;
use suppaftp::{tokio::AsyncFtpStream, types::FileType, FtpError, Status};
use tokio::io::AsyncReadExt;

pub fn is_ftp(url: &str) -> bool {
    url.get(..6).is_some_and(|s| s.eq_ignore_ascii_case("ftp://"))
}

/// Decodes a URL part. Line breaks would let a link smuggle in extra FTP commands.
fn decode(part: &str) -> Result<String> {
    let text = percent_decode_str(part).decode_utf8().map_err(|_| Error::BadUrl)?;
    if text.chars().any(char::is_control) {
        return Err(Error::BadUrl);
    }
    Ok(text.into_owned())
}

async fn connect(url: &str, opts: &Options) -> Result<(AsyncFtpStream, String, Url)> {
    let url = Url::parse(url).map_err(|_| Error::BadUrl)?;
    let host = url.host_str().ok_or(Error::BadUrl)?.trim_matches(['[', ']']).to_string();
    let path = decode(url.path())?;
    let proxy = &opts.proxy;
    let (user, password) = match url.username() {
        "" => match opts.logins.iter().find(|l| !l.current && l.covers(&url)) {
            Some(l) if !(l.user.clone() + &l.password).chars().any(char::is_control) => (l.user.clone(), l.password.clone()),
            _ => ("anonymous".to_string(), "anonymous@".to_string()),
        },
        name => (decode(name)?, decode(url.password().unwrap_or(""))?),
    };
    let stream = proxy.connect(&host, url.port().unwrap_or(21)).await.map_err(FtpError::ConnectionError)?;
    let mut ftp = AsyncFtpStream::connect_with_stream(stream).await?;
    if proxy.tunnels(&host) {
        // The data connection goes through the proxy too, to the server we named ourselves.
        let proxy = proxy.clone();
        ftp = ftp.passive_stream_builder(move |address| {
            let (proxy, host) = (proxy.clone(), host.clone());
            let open = tokio::spawn(async move { proxy.connect(&host, address.port()).await });
            Box::pin(async move {
                open.await.map_err(std::io::Error::other).flatten().map_err(FtpError::ConnectionError)
            })
        });
    } else {
        ftp.set_passive_nat_workaround(true);
    }
    ftp.login(user, password).await?;
    ftp.transfer_type(FileType::Binary).await?;
    Ok((ftp, path, url))
}

pub async fn probe(url: &str, opts: &Options) -> Result<Remote> {
    let (mut ftp, path, url) = connect(url, opts).await?;
    let size = ftp.size(&path).await.ok().map(|n| n as u64);
    let validator = ftp.mdtm(&path).await.ok().map(|t| t.to_string());
    // REST with offset 0 is harmless and shows whether offsets work at all.
    let ranges = size.is_some() && ftp.custom_command("REST 0", &[Status::RequestFilePending]).await.is_ok();
    let _ = ftp.quit().await;
    Ok(Remote { size, ranges, validator, name: filename::from_response(None, &url) })
}

/// Streams the file from `offset` to its end; the caller stops reading when it has enough.
pub async fn open(url: &str, offset: u64, opts: &Options) -> Result<impl Stream<Item = Result<Vec<u8>>>> {
    let (mut ftp, path, _) = connect(url, opts).await?;
    ftp.resume_transfer(offset as usize).await?;
    let data = ftp.retr_as_stream(&path).await?;
    // The session travels with the stream so the control connection stays open.
    Ok(stream::try_unfold((data, ftp), |(mut data, ftp)| async move {
        let mut buf = vec![0; 32 * 1024];
        let n = data.read(&mut buf).await.map_err(FtpError::ConnectionError)?;
        if n == 0 {
            // Without a known size, only the server's reply tells a finished file from a cut one.
            data.finish().await?;
            return Ok(None);
        }
        buf.truncate(n);
        Ok(Some((buf, (data, ftp))))
    }))
}

pub fn transient(e: &FtpError) -> bool {
    match e {
        FtpError::ConnectionError(_) => true,
        // 4xx replies are temporary by definition, such as "too many connections".
        FtpError::UnexpectedResponse(r) => (400..500).contains(&r.status.code()),
        _ => false,
    }
}
