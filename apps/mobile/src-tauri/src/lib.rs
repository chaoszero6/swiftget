mod device;

use device::{Device, Folder, Link};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use swiftget_engine::{Item, Manager, Options, Source, Status, Store};
use swiftget_share::{
    client::{self, Pc},
    Code,
};
use tauri::{AppHandle, Manager as _, State};
use tokio::sync::Mutex;

type Res<T> = Result<T, String>;

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    wifi_only: bool,
    folder: Folder,
}

/// Small facts kept next to the download list, in the app's private storage.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Kept {
    settings: Settings,
    pcs: Vec<Pc>,
    /// Finished downloads that were moved to the user's folder.
    exported: BTreeMap<i64, Exported>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Exported {
    uri: String,
    name: String,
}

struct App {
    manager: Manager,
    device: Device,
    folder: PathBuf,
    file: PathBuf,
    kept: Mutex<Kept>,
    /// Paused by us because there is no Wi-Fi; resumed when it returns.
    waiting: Mutex<BTreeSet<i64>>,
    /// Files that could not be moved, with the reason.
    stuck: Mutex<BTreeMap<i64, String>>,
}

type Shared<'a> = State<'a, Arc<App>>;

fn load<T: DeserializeOwned + Default>(file: &Path) -> T {
    std::fs::read(file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

impl App {
    fn save(&self, kept: &Kept) -> Res<()> {
        let part = self.file.with_extension("part");
        std::fs::write(&part, serde_json::to_vec(kept).map_err(text)?).map_err(text)?;
        std::fs::rename(part, &self.file).map_err(text)
    }

    async fn blocked(&self) -> bool {
        self.kept.lock().await.settings.wifi_only && !self.device.info().await.is_ok_and(|i| i.unmetered)
    }

    /// One round of housekeeping: Wi-Fi rule, moving finished files, notification.
    async fn tick(&self) -> Res<()> {
        let blocked = self.blocked().await;
        let items = self.manager.list().map_err(text)?;
        let is_active = |i: &&Item| matches!(i.status, Status::Queued | Status::Running);
        if blocked {
            for i in items.iter().filter(is_active) {
                self.waiting.lock().await.insert(i.id);
                self.manager.pause(i.id).await;
            }
        } else {
            for id in std::mem::take(&mut *self.waiting.lock().await) {
                // It may have been removed meanwhile.
                let _ = self.manager.start(id);
            }
        }
        for i in items.iter().filter(|i| i.status == Status::Done) {
            self.export(i).await;
        }
        let items = self.manager.list().map_err(text)?;
        let active: Vec<&Item> = items.iter().filter(is_active).collect();
        let message = match active.as_slice() {
            [one] => match one.size.filter(|s| *s > 0) {
                Some(size) => format!("{} - {}%", one.name, one.done * 100 / size),
                None => one.name.clone(),
            },
            many => format!("{} downloads", many.len()),
        };
        self.device.active(active.len(), &message).await
    }

    async fn export(&self, i: &Item) {
        let Some(path) = &i.path else { return };
        if self.kept.lock().await.exported.contains_key(&i.id) || self.stuck.lock().await.contains_key(&i.id) {
            return;
        }
        let folder = self.kept.lock().await.settings.folder.uri.clone();
        match self.device.export(path, &i.name, folder.as_deref()).await {
            Ok(uri) => {
                let mut kept = self.kept.lock().await;
                kept.exported.insert(i.id, Exported { uri, name: i.name.clone() });
                let _ = self.save(&kept);
            }
            Err(e) => {
                self.stuck.lock().await.insert(i.id, e);
            }
        }
    }
}

#[derive(Serialize)]
struct Row {
    #[serde(flatten)]
    item: Item,
    waiting_for_wifi: bool,
    saved: bool,
}

#[tauri::command]
async fn list(app: Shared<'_>) -> Res<Vec<Row>> {
    let (kept, waiting, stuck) = (app.kept.lock().await, app.waiting.lock().await, app.stuck.lock().await);
    let rows = app.manager.list().map_err(text)?.into_iter().map(|mut item| {
        if let Some(e) = stuck.get(&item.id) {
            item.error = Some(e.clone());
        }
        Row { waiting_for_wifi: waiting.contains(&item.id), saved: kept.exported.contains_key(&item.id), item }
    });
    Ok(rows.collect())
}

#[tauri::command]
async fn shared(app: Shared<'_>) -> Res<Link> {
    app.device.shared().await
}

#[tauri::command]
async fn add(app: Shared<'_>, link: Link) -> Res<i64> {
    let source = Source {
        url: link.url.unwrap_or_default(),
        referer: link.referer,
        user_agent: link.user_agent,
        cookie: link.cookie,
        ..Source::default()
    };
    let id = app.manager.add_source(source, &app.folder).map_err(text)?;
    if app.blocked().await {
        app.waiting.lock().await.insert(id);
        app.manager.pause(id).await;
    }
    Ok(id)
}

#[tauri::command]
async fn start(app: Shared<'_>, id: i64) -> Res<()> {
    // Also retries a file that could not be moved.
    app.stuck.lock().await.remove(&id);
    app.manager.start(id).map_err(text)
}

#[tauri::command]
async fn pause(app: Shared<'_>, id: i64) -> Res<()> {
    app.waiting.lock().await.remove(&id);
    app.manager.pause(id).await;
    Ok(())
}

#[tauri::command]
async fn remove(app: Shared<'_>, id: i64) -> Res<()> {
    app.waiting.lock().await.remove(&id);
    app.manager.remove(id).await.map_err(text)?;
    let mut kept = app.kept.lock().await;
    kept.exported.remove(&id);
    app.save(&kept)
}

#[tauri::command]
async fn open_file(app: Shared<'_>, id: i64) -> Res<()> {
    let file = app.kept.lock().await.exported.get(&id).cloned().ok_or("The file is still being saved")?;
    app.device.open_file(&file.uri, &file.name).await
}

#[tauri::command]
async fn browse(app: Shared<'_>) -> Res<()> {
    app.device.browse().await
}

#[tauri::command]
async fn settings(app: Shared<'_>) -> Res<Settings> {
    Ok(app.kept.lock().await.settings.clone())
}

#[tauri::command]
async fn set_wifi_only(app: Shared<'_>, on: bool) -> Res<()> {
    let mut kept = app.kept.lock().await;
    kept.settings.wifi_only = on;
    app.save(&kept)
}

/// Asks for a folder; cancelling goes back to the normal Downloads folder.
#[tauri::command]
async fn pick_folder(app: Shared<'_>) -> Res<Settings> {
    let folder = app.device.pick_folder().await?;
    let mut kept = app.kept.lock().await;
    kept.settings.folder = folder;
    app.save(&kept)?;
    Ok(kept.settings.clone())
}

/// Names only: the page never sees the pairing secrets.
#[tauri::command]
async fn pcs(app: Shared<'_>) -> Res<Vec<String>> {
    Ok(app.kept.lock().await.pcs.iter().map(|p| p.name.clone()).collect())
}

#[tauri::command]
async fn pair(app: Shared<'_>, code: String) -> Res<String> {
    let code = Code::parse(&code).map_err(text)?;
    let phone = app.device.info().await.map_or_else(|_| "Phone".into(), |i| i.name);
    let pc = client::pair(&code, &phone).await.map_err(text)?;
    let name = pc.name.clone();
    let mut kept = app.kept.lock().await;
    kept.pcs.retain(|p| p.fingerprint != pc.fingerprint);
    kept.pcs.push(pc);
    app.save(&kept)?;
    Ok(name)
}

#[tauri::command]
async fn forget_pc(app: Shared<'_>, index: usize) -> Res<()> {
    let mut kept = app.kept.lock().await;
    if index < kept.pcs.len() {
        kept.pcs.remove(index);
    }
    app.save(&kept)
}

#[tauri::command]
async fn send_to_pc(app: Shared<'_>, index: usize, url: String, open: bool) -> Res<()> {
    let mut pc = app.kept.lock().await.pcs.get(index).cloned().ok_or("Pair a PC first")?;
    let before = pc.clone();
    let _ = app.device.multicast(true).await;
    let sent = client::send(&mut pc, &url, open).await;
    let _ = app.device.multicast(false).await;
    sent.map_err(text)?;
    if pc != before {
        let mut kept = app.kept.lock().await;
        if let Some(p) = kept.pcs.iter_mut().find(|p| p.fingerprint == pc.fingerprint) {
            *p = pc;
        }
        app.save(&kept)?;
    }
    Ok(())
}

fn setup(app: &AppHandle, device: Device) -> Result<(), Box<dyn std::error::Error>> {
    let data = app.path().app_data_dir()?;
    let folder = data.join("downloads");
    std::fs::create_dir_all(&folder)?;
    let store = Arc::new(Store::open(&data.join("downloads.db"))?);
    let runtime = tauri::async_runtime::handle().inner().clone();
    let opts = Options { connections: 6, ..Options::default() };
    let file = data.join("kept.json");
    let state = Arc::new(App {
        manager: Manager::new(store, opts, 2, runtime)?,
        device,
        folder,
        kept: Mutex::new(load(&file)),
        file,
        waiting: Mutex::default(),
        stuck: Mutex::default(),
    });
    app.manage(state.clone());
    tauri::async_runtime::spawn(async move {
        loop {
            let _ = state.tick().await;
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    });
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default();
    #[cfg(target_os = "android")]
    let builder = builder.plugin(tauri_plugin_barcode_scanner::init()).plugin(
        tauri::plugin::Builder::<tauri::Wry>::new("device")
            .setup(|app, api| {
                let handle = api.register_android_plugin("app.swiftget.mobile", "DevicePlugin")?;
                setup(app, Device(handle))
            })
            .build(),
    );
    #[cfg(not(target_os = "android"))]
    let builder = builder.setup(|app| setup(app.handle(), Device));
    builder
        .invoke_handler(tauri::generate_handler![
            list, shared, add, start, pause, remove, open_file, browse, settings, set_wifi_only, pick_folder, pcs,
            pair, forget_pc, send_to_pc
        ])
        .run(tauri::generate_context!())
        .expect("SwiftGet could not start");
}
