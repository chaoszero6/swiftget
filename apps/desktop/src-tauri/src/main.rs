#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod desk;
mod grabs;
mod phones;
mod tools;
mod work;

use std::{path::Path, sync::Arc};
use swiftget_bridge::{register::register, server::Bridge};
use swiftget_engine::{
    Details, Exclusions, Extra, Item, Login, Manager, Options, Prefs, Queue, Source, Status, Store, Video,
    store::Checked,
};
use tauri::{
    menu::{Menu, MenuItem},
    tray::TrayIconBuilder,
    AppHandle, Manager as _, State, WindowEvent,
};
use tauri_plugin_opener::OpenerExt;

type Engine<'a> = State<'a, Arc<Manager>>;
type Res<T> = Result<T, String>;

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

#[tauri::command]
fn list(m: Engine) -> Res<Vec<Item>> {
    m.list().map_err(text)
}

#[tauri::command]
fn details(m: Engine, id: i64) -> Res<Details> {
    m.details(id).map_err(text)
}

#[tauri::command]
fn item(m: Engine, id: i64) -> Res<Item> {
    m.get(id).map_err(text)
}

#[tauri::command]
fn set_extra(m: Engine, id: i64, value: Extra) -> Res<()> {
    m.set_extra(id, value).map_err(text)
}

/// The page never sees the saved proxy password.
#[tauri::command]
fn prefs(m: Engine) -> Prefs {
    let mut p = m.prefs();
    p.proxy.password.clear();
    p
}

#[tauri::command]
fn set_prefs(m: Engine, mut value: Prefs, keep_password: bool) -> Res<()> {
    let old = m.prefs().proxy;
    // A kept password must not be sent to a different proxy.
    if keep_password && (&old.host, old.port) == (&value.proxy.host, value.proxy.port) {
        value.proxy.password = old.password;
    }
    m.set_prefs(value).map_err(text)
}

/// Without passwords, like the proxy settings.
#[tauri::command]
fn logins(m: Engine) -> Vec<Login> {
    m.logins().into_iter().map(|l| Login { password: String::new(), ..l }).collect()
}

/// An empty password keeps the one saved for the same site and name.
#[tauri::command]
fn set_logins(m: Engine, mut value: Vec<Login>) -> Res<()> {
    let old = m.logins();
    for l in value.iter_mut().filter(|l| l.password.is_empty()) {
        if let Some(o) = old.iter().find(|o| o.site == l.site && o.user == l.user) {
            l.password = o.password.clone();
        }
    }
    m.set_logins(value).map_err(text)
}

#[tauri::command]
fn queues(m: Engine) -> Vec<Queue> {
    m.queues()
}

#[tauri::command]
fn save_queue(m: Engine, value: Queue) -> Res<i64> {
    m.save_queue(value, chrono::Local::now().naive_local()).map_err(text)
}

#[tauri::command]
fn delete_queue(m: Engine, id: i64) -> Res<()> {
    m.delete_queue(id).map_err(text)
}

#[tauri::command]
fn start_queue(m: Engine, id: i64) -> Res<()> {
    m.start_queue(id).map_err(text)
}

#[tauri::command]
fn stop_queue(m: Engine, id: i64) -> Res<()> {
    m.stop_queue(id).map_err(text)
}

#[tauri::command]
fn default_folder(app: AppHandle) -> Res<String> {
    let dir = app.path().download_dir().or_else(|_| app.path().home_dir()).map_err(text)?;
    Ok(dir.to_string_lossy().into_owned())
}

#[tauri::command]
fn add(
    m: Engine,
    url: String,
    folder: String,
    format: Option<String>,
    title: Option<String>,
    queue: Option<i64>,
    later: bool,
) -> Res<i64> {
    let folder = Path::new(&folder);
    if !folder.is_absolute() {
        return Err("Choose a full folder path".into());
    }
    let source = Source { url, format, title, ..Source::default() };
    if later { m.add_later(source, folder, queue) } else { m.add_source(source, folder) }.map_err(text)
}

#[tauri::command]
async fn find_video(m: Engine<'_>, url: String) -> Res<Video> {
    m.video(&Source { url, ..Source::default() }).await.map_err(text)
}

#[tauri::command]
fn exclusions(m: Engine) -> Res<Exclusions> {
    m.store().exclusions().map_err(text)
}

#[tauri::command]
fn set_exclusions(b: State<Arc<Bridge>>, value: Exclusions) -> Res<()> {
    b.set_exclusions(value).map_err(text)
}

#[tauri::command]
fn start(m: Engine, id: i64) -> Res<()> {
    m.start(id).map_err(text)
}

#[tauri::command]
async fn pause(m: Engine<'_>, id: i64) -> Res<()> {
    m.pause(id).await;
    Ok(())
}

#[tauri::command]
async fn remove(m: Engine<'_>, id: i64) -> Res<()> {
    m.remove(id).await.map_err(text)
}

/// Paths come from our own records, never from the page.
fn finished_path(m: &Manager, id: i64) -> Res<String> {
    let item = m.list().map_err(text)?.into_iter().find(|i| i.id == id && i.status == Status::Done);
    let path = item.and_then(|i| i.path).ok_or("This download is not finished")?;
    if !Path::new(&path).exists() {
        return Err("The file was moved or deleted".into());
    }
    Ok(path)
}

#[tauri::command]
fn open_file(app: AppHandle, m: Engine, id: i64) -> Res<()> {
    if m.get(id).map_err(text)?.checked == Some(Checked::Threat) {
        return Err("The virus check found a threat in this file, so it was not opened".into());
    }
    app.opener().open_path(finished_path(&m, id)?, None::<&str>).map_err(text)
}

#[tauri::command]
fn show_in_folder(app: AppHandle, m: Engine, id: i64) -> Res<()> {
    app.opener().reveal_item_in_dir(finished_path(&m, id)?).map_err(text)
}

fn show_window(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

fn setup(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let data = app.path().app_data_dir()?;
    std::fs::create_dir_all(&data)?;
    let vault = desk::vault();
    let desk = desk::Desk::default();
    desk.keychain.store(vault.is_some(), std::sync::atomic::Ordering::Relaxed);
    app.manage(desk);
    let store = Arc::new(Store::open_with(&data.join("downloads.db"), vault.unwrap_or_default())?);
    let runtime = tauri::async_runtime::handle().inner().clone();
    // Sign-in files left behind by a crash.
    let private = data.join("private");
    let _ = std::fs::remove_dir_all(&private);
    let opts = Options { private_dir: private, ..tools::locate(&data) };
    tauri::async_runtime::spawn(tools::update(data.clone()));
    let manager = Arc::new(Manager::new(store, opts, 3, runtime)?);
    let folder = app.path().download_dir().or_else(|_| app.path().home_dir())?;
    let bridge = Bridge::new(manager.clone(), folder);
    grabs::seal(&manager)?;
    app.manage(manager);
    app.manage(bridge.clone());
    app.manage(phones::Phones::new(data.join("phones.json")));
    phones::resume(app.handle());
    app.manage(grabs::Grabs::default());
    app.manage(work::Ending::default());
    work::run(app.handle().clone());
    desk::run(app.handle().clone());
    let address = data.join("bridge.json");
    tauri::async_runtime::spawn(async move {
        if let Err(e) = bridge.serve(address).await {
            eprintln!("browser link stopped: {e}");
        }
    });
    let host = std::env::current_exe()?.with_file_name(if cfg!(windows) { "swiftget-host.exe" } else { "swiftget-host" });
    let host = desk::settle(&data, host)?;
    if let Err(e) = register(&host, &app.path().config_dir()?, &data) {
        eprintln!("could not register with browsers: {e}");
    }
    // Started by the browser: stay in the tray.
    if !std::env::args().any(|a| a == "--hidden") {
        show_window(app.handle());
    }

    let show = MenuItem::with_id(app, "show", "Show SwiftGet", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    let mut tray = TrayIconBuilder::new()
        .tooltip("SwiftGet")
        .menu(&Menu::with_items(app, &[&show, &quit])?)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "show" => show_window(app),
            "quit" => {
                let app = app.clone();
                tauri::async_runtime::spawn(async move {
                    app.state::<Arc<Manager>>().pause_all().await;
                    app.exit(0);
                });
            }
            _ => {}
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    Ok(())
}

fn main() {
    tauri::Builder::default()
        // Must come first: a second launch only brings the first window forward.
        .plugin(tauri_plugin_single_instance::init(|app, _, _| show_window(app)))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(setup)
        .on_window_event(|window, event| {
            // Closing the window keeps downloads going in the tray.
            if let (WindowEvent::CloseRequested { api, .. }, "main") = (event, window.label()) {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .invoke_handler(tauri::generate_handler![
            list,
            details,
            item,
            set_extra,
            prefs,
            set_prefs,
            queues,
            save_queue,
            delete_queue,
            start_queue,
            stop_queue,
            logins,
            set_logins,
            desk::desk_options,
            desk::set_desk_options,
            desk::about,
            desk::open_update,
            work::pulse,
            work::cancel_ending,
            work::show_download,
            grabs::projects,
            grabs::save_project,
            grabs::delete_project,
            grabs::run_project,
            grabs::stop_project,
            grabs::grab_progress,
            grabs::grab_found,
            grabs::grab_add,
            grabs::open_copy,
            default_folder,
            add,
            find_video,
            exclusions,
            set_exclusions,
            start,
            pause,
            remove,
            open_file,
            show_in_folder,
            phones::phones,
            phones::phone_code,
            phones::close_phone_code,
            phones::remove_phone,
            phones::notice
        ])
        .run(tauri::generate_context!())
        .expect("SwiftGet could not start");
}
