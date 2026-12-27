//! Tells installed browsers where `swiftget-host` is.
use crate::{EXTENSION_ID, FIREFOX_ID, HOST_NAME};
use std::path::Path;

fn manifest(host: &Path, firefox: bool) -> String {
    let mut m = serde_json::json!({
        "name": HOST_NAME,
        "description": "SwiftGet download manager",
        "path": host,
        "type": "stdio"
    });
    if firefox {
        m["allowed_extensions"] = serde_json::json!([FIREFOX_ID]);
    } else {
        m["allowed_origins"] = serde_json::json!([format!("chrome-extension://{EXTENSION_ID}/")]);
    }
    m.to_string()
}

/// Registers with each supported browser that this user has.
#[cfg(unix)]
pub fn register(host: &Path, config: &Path, _data: &Path) -> std::io::Result<()> {
    let write = |dir: std::path::PathBuf, firefox: bool| {
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join(format!("{HOST_NAME}.json")), manifest(host, firefox))
    };
    // Opera looks where Chrome does.
    let opera = config.join("opera").is_dir();
    for browser in ["google-chrome", "chromium", "microsoft-edge", "BraveSoftware/Brave-Browser"] {
        let dir = config.join(browser);
        if dir.is_dir() || (opera && browser == "google-chrome") {
            write(dir.join("NativeMessagingHosts"), false)?;
        }
    }
    // Newer versions of Firefox moved to the folder for settings.
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from).unwrap_or_default();
    for dir in [home.join(".mozilla"), config.join("mozilla")] {
        if dir.is_dir() {
            write(dir.join("native-messaging-hosts"), true)?;
        }
    }
    Ok(())
}

/// Brave, Opera and other Chromium browsers also read Chrome's key.
#[cfg(windows)]
pub fn register(host: &Path, _config: &Path, data: &Path) -> std::io::Result<()> {
    let file = data.join(format!("{HOST_NAME}.json"));
    std::fs::write(&file, manifest(host, false))?;
    let firefox = data.join(format!("{HOST_NAME}.firefox.json"));
    std::fs::write(&firefox, manifest(host, true))?;
    let user = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER);
    for browser in ["Google\\Chrome", "Chromium", "Microsoft\\Edge", "BraveSoftware\\Brave-Browser"] {
        let (key, _) = user.create_subkey(format!("Software\\{browser}\\NativeMessagingHosts\\{HOST_NAME}"))?;
        key.set_value("", &file.to_string_lossy().as_ref())?;
    }
    let (key, _) = user.create_subkey(format!("Software\\Mozilla\\NativeMessagingHosts\\{HOST_NAME}"))?;
    key.set_value("", &firefox.to_string_lossy().as_ref())?;
    Ok(())
}
