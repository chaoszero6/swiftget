//! What only the desktop app does: keychain, copied links, virus check and news of a new version.
use crate::{show_window, text, Res};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
        Arc, Mutex, MutexGuard,
    },
    time::Duration,
};
use swiftget_engine::{store::Checked, vault::Vault, Manager};
use tauri::{AppHandle, Manager as _, State};
use tauri_plugin_opener::OpenerExt;

#[derive(Clone, Copy, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scan {
    #[default]
    Off,
    /// Microsoft Defender or ClamAV.
    Auto,
    Custom,
}

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Options {
    /// Offer to download links that are copied.
    clipboard: bool,
    scan: Scan,
    scan_program: String,
    /// `{file}` stands for the file.
    scan_arguments: String,
    /// Address of a small file that names the newest version.
    updates: String,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Update {
    version: String,
    url: String,
}

#[derive(Default)]
pub struct Desk {
    copied: Mutex<Option<String>>,
    watching: AtomicBool,
    update: Mutex<Option<Update>>,
    /// Virus checks that are going on.
    pub scans: Arc<AtomicUsize>,
    pub keychain: AtomicBool,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Desk {
    pub fn take_copied(&self) -> Option<String> {
        lock(&self.copied).take()
    }
    pub fn update(&self) -> Option<Update> {
        lock(&self.update).clone()
    }
}

fn load(m: &Manager) -> Options {
    m.store().setting("desktop").ok().flatten().unwrap_or_default()
}

#[tauri::command]
pub fn desk_options(m: State<Arc<Manager>>) -> Options {
    load(&m)
}

#[tauri::command]
pub fn set_desk_options(app: AppHandle, m: State<Arc<Manager>>, d: State<Desk>, value: Options) -> Res<()> {
    if value.scan == Scan::Custom && !Path::new(value.scan_program.trim()).is_file() {
        return Err("The virus scanner was not found at that path".into());
    }
    let updates = value.updates.trim();
    if !updates.is_empty() && !updates.starts_with("https://") {
        return Err("The address for updates must start with https://".into());
    }
    m.store().set_setting("desktop", &value).map_err(text)?;
    d.watching.store(value.clipboard, Relaxed);
    *lock(&d.update) = None;
    tauri::async_runtime::spawn(async move { look_for_update(&app).await });
    Ok(())
}

#[derive(serde::Serialize)]
pub struct About {
    version: String,
    keychain: bool,
}

#[tauri::command]
pub fn about(app: AppHandle, d: State<Desk>) -> About {
    About { version: app.package_info().version.to_string(), keychain: d.keychain.load(Relaxed) }
}

/// The key for saved passwords and cookies, from the system's keychain; made on first use.
pub fn vault() -> Option<Vault> {
    let (send, receive) = std::sync::mpsc::channel();
    // The keychain may ask the user to unlock it, or its service may hang.
    std::thread::spawn(move || drop(send.send(key())));
    match receive.recv_timeout(Duration::from_secs(60)) {
        Ok(Ok(key)) => Some(Vault::new(&key)),
        Ok(Err(e)) => {
            eprintln!("no keychain: {e}");
            None
        }
        Err(_) => None,
    }
}

fn key() -> Result<[u8; 32], Box<dyn std::error::Error + Send + Sync>> {
    let entry = keyring::Entry::new("app.swiftget.desktop", "database")?;
    match entry.get_secret() {
        Ok(key) => Ok(key.as_slice().try_into()?),
        Err(keyring::Error::NoEntry) => {
            let mut key = [0; 32];
            getrandom::fill(&mut key).map_err(|e| e.to_string())?;
            entry.set_secret(&key)?;
            // Only a key that can be read back may lock anything up.
            if entry.get_secret()? != key {
                return Err("the keychain did not keep the key".into());
            }
            Ok(key)
        }
        Err(e) => Err(e.into()),
    }
}

/// Changes whenever something is copied, without opening the clipboard.
#[cfg(windows)]
fn turn() -> Option<u32> {
    // SAFETY: takes nothing and only returns a number.
    Some(unsafe { windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber() })
}
#[cfg(not(windows))]
fn turn() -> Option<u32> {
    None
}

/// The link, if that is all that was copied and it leads to a file.
fn file_link(copied: &str) -> Option<String> {
    let copied = copied.trim();
    if copied.len() > 4096 || copied.contains(char::is_whitespace) {
        return None;
    }
    let url = reqwest::Url::parse(copied).ok().filter(|u| matches!(u.scheme(), "http" | "https" | "ftp"))?;
    swiftget_grabber::is_file(&url).then(|| copied.to_string())
}

pub fn run(app: AppHandle) {
    let desk = app.state::<Desk>();
    desk.watching.store(load(&app.state::<Arc<Manager>>()).clipboard, Relaxed);
    let watcher = app.clone();
    std::thread::spawn(move || watch(&watcher));
    tauri::async_runtime::spawn(async move {
        loop {
            look_for_update(&app).await;
            tokio::time::sleep(Duration::from_secs(24 * 3600)).await;
        }
    });
}

fn watch(app: &AppHandle) {
    let mut clipboard = None;
    let (mut last, mut last_turn, mut fresh) = (String::new(), None, true);
    loop {
        std::thread::sleep(Duration::from_millis(700));
        if !app.state::<Desk>().watching.load(Relaxed) {
            // Whatever is copied when this is turned on again is old.
            (clipboard, fresh) = (None, true);
            continue;
        }
        let now = turn();
        if !fresh && now.is_some() && now == last_turn {
            continue;
        }
        if clipboard.is_none() {
            clipboard = arboard::Clipboard::new().ok();
        }
        // An error means it is empty, holds a picture, or another program is using it.
        let Some(copied) = clipboard.as_mut().and_then(|c| c.get_text().ok()) else {
            fresh = false;
            continue;
        };
        last_turn = now;
        let new = !fresh && copied != last;
        fresh = false;
        last = copied;
        if let Some(link) = file_link(&last).filter(|_| new) {
            *lock(&app.state::<Desk>().copied) = Some(link);
            show_window(app);
        }
    }
}

/// Splits like a command line: spaces separate, quotes keep together.
fn split(line: &str) -> Vec<String> {
    let (mut parts, mut part, mut quoted, mut any) = (Vec::new(), String::new(), false, false);
    for c in line.chars() {
        match c {
            '"' => (quoted, any) = (!quoted, true),
            c if c.is_whitespace() && !quoted => {
                if any {
                    parts.push(std::mem::take(&mut part));
                }
                any = false;
            }
            c => {
                part.push(c);
                any = true;
            }
        }
    }
    if any {
        parts.push(part);
    }
    parts
}

fn system_scanner() -> Option<(PathBuf, Vec<String>)> {
    let list = |a: &[&str]| a.iter().map(|s| s.to_string()).collect();
    if cfg!(windows) {
        let folder = std::env::var_os("ProgramFiles")?;
        let program = Path::new(&folder).join("Windows Defender").join("MpCmdRun.exe");
        let arguments = list(&["-Scan", "-ScanType", "3", "-DisableRemediation", "-File", "{file}"]);
        return program.is_file().then_some((program, arguments));
    }
    // The first needs its service running and is much faster.
    [("clamdscan", &["--no-summary", "--fdpass", "{file}"]), ("clamscan", &["--no-summary", "--", "{file}"])]
        .into_iter()
        .map(|(name, arguments)| (Path::new("/usr/bin").join(name), list(arguments)))
        .find(|(p, _)| p.is_file() && (!p.ends_with("clamdscan") || Path::new("/run/clamav/clamd.ctl").exists()))
}

async fn check(o: &Options, file: &Path) -> Checked {
    let scanner = match o.scan {
        Scan::Custom => {
            let mut arguments = split(&o.scan_arguments);
            if !arguments.iter().any(|a| a.contains("{file}")) {
                arguments.push("{file}".into());
            }
            Some((PathBuf::from(o.scan_program.trim()), arguments))
        }
        _ => system_scanner(),
    };
    let Some((program, arguments)) = scanner else { return Checked::Unknown };
    let file = file.to_string_lossy();
    let mut c = tokio::process::Command::new(program);
    c.args(arguments.iter().map(|a| a.replace("{file}", &file)));
    c.stdin(Stdio::null()).kill_on_drop(true);
    #[cfg(windows)]
    c.creation_flags(0x0800_0000); // no console window
    let Ok(Ok(out)) = tokio::time::timeout(Duration::from_secs(1800), c.output()).await else {
        return Checked::Unknown;
    };
    match (out.status.code(), o.scan) {
        (Some(0), _) => Checked::Clean,
        // Defender uses 2 for its own errors as well, so it must also name a threat.
        (Some(2), Scan::Auto) if cfg!(windows) && String::from_utf8_lossy(&out.stdout).contains("Threat ") => Checked::Threat,
        (Some(1), Scan::Auto) if !cfg!(windows) => Checked::Threat,
        (Some(1), Scan::Custom) => Checked::Threat,
        _ => Checked::Unknown,
    }
}

/// Checks a finished download in the background, if the user wants that.
pub fn scan(app: &AppHandle, id: i64) {
    let m = app.state::<Arc<Manager>>().inner().clone();
    let options = load(&m);
    let Some(path) = m.get(id).ok().and_then(|i| i.path).filter(|_| options.scan != Scan::Off) else { return };
    let scans = app.state::<Desk>().scans.clone();
    scans.fetch_add(1, Relaxed);
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let result = check(&options, Path::new(&path)).await;
        let _ = m.set_checked(id, result);
        scans.fetch_sub(1, Relaxed);
        if result == Checked::Threat {
            let name = Path::new(&path).file_name().unwrap_or_default().to_string_lossy().into_owned();
            app.state::<crate::phones::Phones>().say(format!("The virus check found a threat in {name}"));
            show_window(&app);
        }
    });
}

fn newer(theirs: &str, ours: &str) -> bool {
    let numbers = |v: &str| v.trim_start_matches('v').split('.').map(|n| n.parse().ok()).collect::<Option<Vec<u64>>>();
    matches!((numbers(theirs), numbers(ours)), (Some(a), Some(b)) if a > b)
}

/// Only tells; installing is up to the user.
async fn look_for_update(app: &AppHandle) {
    let m = app.state::<Arc<Manager>>().inner().clone();
    let address = load(&m).updates.trim().to_string();
    if address.is_empty() {
        return;
    }
    let ask = async {
        let answer = m.session().client().get(&address).timeout(Duration::from_secs(20)).send().await?;
        answer.error_for_status()?.text().await
    };
    let Ok(found) = ask.await else { return };
    let Ok(found) = serde_json::from_str::<Update>(&found) else {
        eprintln!("the update address does not hold a version file");
        return;
    };
    if newer(&found.version, &app.package_info().version.to_string()) && found.url.starts_with("https://") {
        *lock(&app.state::<Desk>().update) = Some(found);
    }
}

#[tauri::command]
pub fn open_update(app: AppHandle, d: State<Desk>) -> Res<()> {
    let update = d.update().ok_or("There is no newer version")?;
    app.opener().open_url(update.url, None::<&str>).map_err(text)
}

/// An AppImage is only reachable while it runs, so what the browser needs is copied out of it.
#[cfg(unix)]
pub fn settle(data: &Path, host: PathBuf) -> std::io::Result<PathBuf> {
    let Some(image) = std::env::var_os("APPIMAGE") else { return Ok(host) };
    let bin = data.join("browser");
    std::fs::create_dir_all(&bin)?;
    let own = bin.join("swiftget-host");
    // Replaced in one step, since a browser may be running the old one.
    let part = bin.join("swiftget-host.part");
    std::fs::copy(&host, &part)?;
    std::fs::rename(&part, &own)?;
    std::fs::write(bin.join("app-path"), std::os::unix::ffi::OsStrExt::as_bytes(image.as_os_str()))?;
    for name in ["extension", "extension-firefox"] {
        if let Some(from) = host.parent().map(|p| p.join("../share/swiftget").join(name)).filter(|p| p.is_dir()) {
            copy_folder(&from, &data.join(name))?;
        }
    }
    Ok(own)
}

#[cfg(unix)]
fn copy_folder(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_folder(&entry.path(), &target)?;
        } else {
            std::fs::write(target, std::fs::read(entry.path())?)?;
        }
    }
    Ok(())
}

#[cfg(windows)]
pub fn settle(_: &Path, host: PathBuf) -> std::io::Result<PathBuf> {
    Ok(host)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_a_command_line() {
        assert_eq!(split(r#"-a  "b c" d"e f" """#), ["-a", "b c", "de f", ""]);
    }

    #[test]
    fn compares_versions_as_numbers() {
        assert!(newer("0.10.0", "0.9.1") && newer("v1.0", "0.9.1") && !newer("0.1.0", "0.1.0") && !newer("x", "0.1.0"));
    }

    #[test]
    fn offers_only_links_to_files() {
        assert!(file_link(" https://x.example/a.zip?k=1\n").is_some());
        for no in ["https://x.example/page", "see https://x.example/a.zip", "file:///a.zip", "a.zip"] {
            assert!(file_link(no).is_none(), "{no}");
        }
    }
}
