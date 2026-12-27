//! Download engine shared by the SwiftGet apps.
mod account;
pub mod filename;
mod ftp;
mod hls;
pub mod http;
pub mod limits;
pub mod live;
pub mod manager;
pub mod media;
mod ntlm;
pub mod proxy;
pub mod queue;
mod relay;
pub mod segments;
pub mod signin;
pub mod store;
pub mod vault;

pub use http::{Downloader, Options, Outcome};
pub use limits::{Limits, Quota};
pub use live::{Connection, State};
pub use manager::{Details, Event, Item, Manager, Prefs};
pub use media::{Choice, Video};
pub use proxy::Proxy;
pub use queue::{After, Queue, When};
pub use signin::{Login, Session};
pub use store::{Checked, Cookie, Download, Exclusions, Extra, Source, Status, Store};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("network error: {0}")]
    Network(#[from] reqwest::Error),
    #[error("FTP error: {0}")]
    Ftp(#[from] suppaftp::FtpError),
    #[error("only http, https and ftp links can be downloaded")]
    BadUrl,
    #[error("file error: {0}")]
    Io(#[from] std::io::Error),
    #[error("database error: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("{}", status(*.0))]
    Status(u16),
    #[error("the file changed on the server during the download")]
    Changed,
    #[error("the server closed the connection early")]
    Truncated,
    #[error("the server sent no data for too long")]
    Stalled,
    #[error("this video is copy-protected (DRM) and cannot be downloaded")]
    Protected,
    #[error("video tool: {0}")]
    Video(String),
    #[error("sign-in: {0}")]
    SignIn(String),
    #[error("proxy: {0}")]
    Proxy(String),
    #[error("no download with id {0}")]
    NotFound(i64),
}

fn status(code: u16) -> String {
    match code {
        401 => "the server wants a name and password; add them under Settings > Sign-ins".into(),
        407 => "the proxy did not accept the sign-in; check it under Settings > Proxy".into(),
        _ => format!("server answered with status {code}"),
    }
}

pub type Result<T> = std::result::Result<T, Error>;
