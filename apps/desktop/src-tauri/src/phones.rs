//! Links sent from paired phones. The PC listens only after the user has opened the Phones window.
use crate::{text, Res};
use std::{
    net::{IpAddr, Ipv4Addr, UdpSocket},
    path::PathBuf,
    sync::{Arc, Mutex},
};
use swiftget_engine::{Manager, Source};
use swiftget_share::server::{Device, Incoming, Server};
use tauri::{AppHandle, Manager as _, State};
use tauri_plugin_opener::OpenerExt;
use tokio::sync::Mutex as AsyncMutex;

pub struct Phones {
    file: PathBuf,
    server: AsyncMutex<Option<Arc<Server>>>,
    /// Something that went wrong after the phone was already answered.
    notice: Mutex<Option<String>>,
}

impl Phones {
    pub fn new(file: PathBuf) -> Self {
        Self { file, server: AsyncMutex::default(), notice: Mutex::default() }
    }

    /// Shows a message in the main window.
    pub fn say(&self, message: String) {
        *self.notice.lock().unwrap_or_else(|e| e.into_inner()) = Some(message);
    }

    async fn server(&self, app: &AppHandle) -> Res<Arc<Server>> {
        let mut slot = self.server.lock().await;
        if let Some(s) = &*slot {
            return Ok(s.clone());
        }
        let name = pc_name();
        let app = app.clone();
        let handler = Box::new(move |i| Box::pin(receive(app.clone(), i)) as _);
        let server = Server::open(self.file.clone(), &name, handler).map_err(text)?;
        let listener = server.bind(IpAddr::V4(Ipv4Addr::UNSPECIFIED)).await.map_err(text)?;
        tauri::async_runtime::spawn(server.clone().serve(listener));
        match server.announce() {
            // Announces for as long as the app runs.
            Ok(daemon) => std::mem::forget(daemon),
            Err(e) => eprintln!("phones will only find this PC at its current address: {e}"),
        }
        *slot = Some(server.clone());
        Ok(server)
    }
}

fn pc_name() -> String {
    let from_file = || std::fs::read_to_string("/etc/hostname").ok();
    std::env::var("COMPUTERNAME").ok().or_else(from_file).unwrap_or_else(|| "My PC".into())
}

/// Listens again after a restart, but only if a phone was paired before.
pub fn resume(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let phones = app.state::<Phones>();
        if phones.file.exists() {
            if let Err(e) = phones.server(&app).await {
                eprintln!("phones cannot connect: {e}");
            }
        }
    });
}

async fn receive(app: AppHandle, link: Incoming) -> Res<()> {
    if link.open {
        return app.opener().open_url(link.url, None::<&str>).map_err(text);
    }
    let folder = app.path().download_dir().or_else(|_| app.path().home_dir()).map_err(text)?;
    let manager = app.state::<Arc<Manager>>().inner().clone();
    let source = Source { url: link.url, ..Source::default() };
    if !manager.is_page(&source).await.map_err(text)? {
        return manager.add_source(source, &folder).map(|_| ()).map_err(text);
    }
    // Looking up a video takes longer than the phone waits, so problems are shown on the PC.
    tauri::async_runtime::spawn(async move {
        let result = async {
            let video = manager.video(&source).await?;
            let best = video.choices.into_iter().next();
            let source = Source { format: best.map(|c| c.format), title: Some(video.title), ..source.clone() };
            manager.add_source(source, &folder)
        };
        if let Err(e) = result.await {
            let message = format!("The link from {} could not be downloaded: {e}", link.device);
            app.state::<Phones>().say(message);
        }
    });
    Ok(())
}

/// This PC's addresses, the one used for outgoing traffic first.
fn addresses() -> Vec<IpAddr> {
    // Choosing a route sends nothing.
    let main = UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| s.connect("192.0.2.1:9").and_then(|()| s.local_addr()))
        .map(|a| a.ip());
    let mut all: Vec<IpAddr> = main.into_iter().collect();
    for i in if_addrs::get_if_addrs().unwrap_or_default() {
        let private = matches!(i.ip(), IpAddr::V4(v4) if v4.is_private());
        if private && !all.contains(&i.ip()) {
            all.push(i.ip());
        }
    }
    all.truncate(4);
    all
}

#[tauri::command]
pub async fn phones(p: State<'_, Phones>) -> Res<Vec<Device>> {
    Ok(p.server.lock().await.as_ref().map(|s| s.devices()).unwrap_or_default())
}

/// The pairing code as an SVG picture.
#[tauri::command]
pub async fn phone_code(app: AppHandle, p: State<'_, Phones>) -> Res<String> {
    let server = p.server(&app).await?;
    let addresses = addresses();
    if addresses.is_empty() {
        return Err("Connect this PC to a network first".into());
    }
    let code = server.new_code(addresses).map_err(text)?.to_text();
    let qr = qrcode::QrCode::new(code).map_err(text)?;
    Ok(qr.render::<qrcode::render::svg::Color>().min_dimensions(230, 230).build())
}

#[tauri::command]
pub async fn close_phone_code(p: State<'_, Phones>) -> Res<()> {
    if let Some(s) = &*p.server.lock().await {
        s.cancel_code();
    }
    Ok(())
}

#[tauri::command]
pub async fn remove_phone(p: State<'_, Phones>, id: String) -> Res<()> {
    match &*p.server.lock().await {
        Some(s) => s.remove_device(&id).map_err(text),
        None => Ok(()),
    }
}

#[tauri::command]
pub fn notice(p: State<Phones>) -> Option<String> {
    p.notice.lock().unwrap_or_else(|e| e.into_inner()).take()
}
