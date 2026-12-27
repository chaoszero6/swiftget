//! The app's side: answers the plugin's requests, one JSON object per line.
use crate::Address;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use swiftget_engine::{Exclusions, Manager, Source};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::{broadcast, mpsc},
};

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Request {
    Exclusions,
    Inspect { source: Source },
    Download { source: Source },
}

pub struct Bridge {
    manager: Arc<Manager>,
    folder: PathBuf,
    changed: broadcast::Sender<Exclusions>,
}

fn random_token() -> std::io::Result<String> {
    let mut bytes = [0u8; 32];
    #[cfg(unix)]
    std::io::Read::read_exact(&mut std::fs::File::open("/dev/urandom")?, &mut bytes)?;
    #[cfg(windows)]
    {
        #[link(name = "bcryptprimitives", kind = "raw-dylib")]
        extern "system" {
            fn ProcessPrng(data: *mut u8, len: usize) -> i32;
        }
        // SAFETY: the pointer and length describe `bytes`; the call cannot fail.
        unsafe { ProcessPrng(bytes.as_mut_ptr(), bytes.len()) };
    }
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    let _ = std::fs::remove_file(path);
    let mut f = std::fs::OpenOptions::new();
    f.create_new(true).write(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut f, 0o600);
    std::io::Write::write_all(&mut f.open(path)?, text.as_bytes())
}

impl Bridge {
    pub fn new(manager: Arc<Manager>, folder: PathBuf) -> Arc<Self> {
        Arc::new(Self { manager, folder, changed: broadcast::channel(8).0 })
    }

    /// Saves the user's exclusions and tells every connected browser at once.
    pub fn set_exclusions(&self, ex: Exclusions) -> swiftget_engine::Result<()> {
        self.manager.store().set_exclusions(&ex)?;
        let _ = self.changed.send(ex);
        Ok(())
    }

    /// Listens until the app ends. `address_file` tells the host where to connect.
    pub async fn serve(self: Arc<Self>, address_file: PathBuf) -> std::io::Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = Address { port: listener.local_addr()?.port(), token: random_token()? };
        write_private(&address_file, &serde_json::to_string(&address)?)?;
        loop {
            let (sock, _) = listener.accept().await?;
            let (me, token) = (self.clone(), address.token.clone());
            tokio::spawn(async move {
                let _ = me.client(sock, &token).await;
            });
        }
    }

    async fn client(self: Arc<Self>, sock: TcpStream, token: &str) -> std::io::Result<()> {
        let (read, mut write) = sock.into_split();
        let mut read = BufReader::new(read);
        let mut first = String::new();
        let mut hello = (&mut read).take(200);
        tokio::time::timeout(Duration::from_secs(5), hello.read_line(&mut first)).await??;
        if !same(first.trim_end(), token) {
            return Ok(());
        }
        let mut changed = self.changed.subscribe();
        let (out, mut replies) = mpsc::channel::<Value>(32);
        let mut lines = read.lines();
        loop {
            let message = tokio::select! {
                line = lines.next_line() => {
                    let Some(line) = line? else { return Ok(()) };
                    let (me, out) = (self.clone(), out.clone());
                    // Listing a page's videos takes seconds, so requests do not wait for each other.
                    tokio::spawn(async move {
                        let _ = out.send(me.answer(&line).await).await;
                    });
                    continue;
                }
                Some(reply) = replies.recv() => reply,
                Ok(ex) = changed.recv() => json!({ "type": "exclusions", "result": ex }),
            };
            write.write_all(format!("{message}\n").as_bytes()).await?;
        }
    }

    async fn answer(&self, line: &str) -> Value {
        let Ok(message) = serde_json::from_str::<Value>(line) else {
            return json!({ "error": "unreadable message" });
        };
        let id = message["id"].clone();
        let result = match serde_json::from_value::<Request>(message) {
            Err(e) => Err(e.to_string()),
            Ok(request) => self.perform(request).await.map_err(|e| e.to_string()),
        };
        match result {
            Ok(v) => json!({ "id": id, "result": v }),
            Err(e) => json!({ "id": id, "error": e }),
        }
    }

    async fn perform(&self, request: Request) -> swiftget_engine::Result<Value> {
        Ok(match request {
            Request::Exclusions => json!(self.manager.store().exclusions()?),
            Request::Inspect { source } => json!(self.manager.video(&source).await?),
            Request::Download { source } => json!(self.manager.add_source(source, &self.folder)?),
        })
    }
}

/// Compares without revealing through timing how much matched.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}
