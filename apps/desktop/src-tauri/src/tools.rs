//! The video programs that come with the app, and updates for yt-dlp, which must keep up with sites.
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use swiftget_engine::Options;

const X: &str = std::env::consts::EXE_SUFFIX;
const RELEASES: &str = "https://github.com/yt-dlp/yt-dlp/releases";
/// The name of the unpacked build in a release, and of the program inside it.
const PACKAGE: (&str, &str) =
    if cfg!(windows) { ("yt-dlp_win.zip", "yt-dlp.exe") } else { ("yt-dlp_linux.zip", "yt-dlp_linux") };

type Any = Box<dyn std::error::Error + Send + Sync>;

fn bundled() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = if cfg!(windows) { exe.with_file_name("tools") } else { exe.parent()?.join("../lib/swiftget/tools") };
    dir.is_dir().then_some(dir)
}

fn bundled_version(dir: &Path) -> String {
    std::fs::read_to_string(dir.join("yt-dlp/VERSION")).unwrap_or_default().trim().to_string()
}

/// Versions are dates such as 2026.12.12, so they sort as text.
fn is_version(v: &str) -> bool {
    v.len() >= 10 && v.bytes().all(|b| b.is_ascii_digit() || b == b'.')
}

fn updated(data: &Path) -> Vec<String> {
    let entries = std::fs::read_dir(data.join("tools")).into_iter().flatten().flatten();
    let mut found: Vec<String> =
        entries.filter_map(|e| e.file_name().into_string().ok()).filter(|n| is_version(n)).collect();
    found.sort();
    found
}

/// Uses the bundled programs, or a newer yt-dlp fetched since. Development builds without them fall
/// back to the system's.
pub fn locate(data: &Path) -> Options {
    let Some(dir) = bundled() else { return Options::default() };
    let mut versions = updated(data);
    let newest = versions.pop().filter(|v| *v > bundled_version(&dir));
    // Nothing is running yet, so older updates can go.
    for old in versions {
        let _ = std::fs::remove_dir_all(data.join("tools").join(old));
    }
    let video_tool = match newest {
        Some(v) => data.join("tools").join(v).join(PACKAGE.1),
        None => dir.join("yt-dlp").join(format!("yt-dlp{X}")),
    };
    Options {
        video_tool,
        ffmpeg_dir: Some(dir.join("ffmpeg").join("bin")),
        deno: Some(dir.join(format!("deno{X}"))),
        ..Options::default()
    }
}

/// Looks for a new yt-dlp at most every three days. It is used from the next start on.
pub async fn update(data: PathBuf) {
    let Some(dir) = bundled() else { return };
    let stamp = data.join("tools").join("last-update");
    let age = std::fs::metadata(&stamp).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
    if age.is_some_and(|a| a < Duration::from_secs(3 * 24 * 3600)) {
        return;
    }
    let have = updated(&data).pop().unwrap_or_default().max(bundled_version(&dir));
    match fetch(&data.join("tools"), &have).await {
        Ok(()) => drop(std::fs::write(&stamp, "")),
        Err(e) => eprintln!("yt-dlp could not be updated: {e}"),
    }
}

async fn fetch(tools: &Path, have: &str) -> Result<(), Any> {
    let client = reqwest::Client::builder().timeout(Duration::from_secs(600)).build()?;
    std::fs::create_dir_all(tools)?;
    // This address leads to the newest release, whose version is the last part.
    let latest = client.get(format!("{RELEASES}/latest")).send().await?.error_for_status()?;
    let version = latest.url().path_segments().and_then(|mut s| s.next_back()).unwrap_or("").to_string();
    if !is_version(&version) || version.as_str() <= have {
        return Ok(());
    }
    let get = async |name: &str| -> Result<Vec<u8>, reqwest::Error> {
        let answer = client.get(format!("{RELEASES}/download/{version}/{name}")).send().await?;
        Ok(answer.error_for_status()?.bytes().await?.to_vec())
    };
    let sums = String::from_utf8(get("SHA2-256SUMS").await?)?;
    let package = get(PACKAGE.0).await?;
    let sum: String = Sha256::digest(&package).iter().map(|b| format!("{b:02x}")).collect();
    let wanted = sums.lines().filter_map(|l| l.split_once("  ")).find(|(_, name)| *name == PACKAGE.0);
    if wanted.map(|(s, _)| s) != Some(sum.as_str()) {
        return Err("the checksum does not match".into());
    }
    let part = tools.join("incoming");
    let _ = std::fs::remove_dir_all(&part);
    zip::ZipArchive::new(std::io::Cursor::new(package))?.extract(&part)?;
    #[cfg(unix)]
    std::fs::set_permissions(part.join(PACKAGE.1), std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
    std::fs::rename(part, tools.join(version))?;
    Ok(())
}
