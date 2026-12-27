//! Site grabber: walks through a site and lists its files, or saves a copy to read offline.
pub mod links;

use futures_util::StreamExt;
use links::Kind;
use percent_encoding::{percent_decode_str, utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use reqwest::{
    header::{CONTENT_DISPOSITION, CONTENT_TYPE, REFERER},
    Response, Url,
};
use std::{
    collections::{hash_map::DefaultHasher, HashMap, HashSet, VecDeque},
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};
use swiftget_engine::{filename, Limits, Session};
use tokio::{io::AsyncWriteExt, task::JoinSet, time::timeout};
use tokio_util::sync::CancellationToken;

/// Gentle enough for small sites.
const AT_ONCE: usize = 4;
const MAX_PAGE: usize = 20 * 1024 * 1024;
const MAX_FILES: usize = 20_000;
const PATIENCE: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Project {
    pub id: i64,
    pub name: String,
    pub url: String,
    pub folder: String,
    /// How many clicks away from the first page to go.
    pub depth: u32,
    /// Also follow links to pages on other sites.
    pub other_sites: bool,
    pub max_pages: usize,
    /// File types to list, such as "pdf". Empty means all.
    pub types: Vec<String>,
    /// Addresses containing one of these are left out.
    pub skip: Vec<String>,
    /// Save pages with everything they need, instead of listing files.
    pub offline: bool,
    pub user: String,
    pub password: String,
    /// Runs whenever this queue starts, and puts new files into it.
    pub queue: Option<i64>,
}

impl Default for Project {
    fn default() -> Self {
        Self {
            id: 0, name: String::new(), url: String::new(), folder: String::new(), depth: 2, other_sites: false,
            max_pages: 500, types: Vec::new(), skip: Vec::new(), offline: false, user: String::new(),
            password: String::new(), queue: None,
        }
    }
}

impl Project {
    /// The sign-in, for files on the project's own site only.
    pub fn login(&self, url: &str) -> Option<(String, String)> {
        let (own, other) = (Url::parse(&self.url).ok()?, Url::parse(url).ok()?);
        (!self.user.is_empty() && own.origin() == other.origin()).then(|| (self.user.clone(), self.password.clone()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Found {
    pub url: String,
    pub name: String,
    pub size: Option<u64>,
    /// The page that links to it.
    pub page: String,
}

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct Progress {
    pub running: bool,
    pub pages: usize,
    pub waiting: usize,
    pub saved: usize,
    pub failed: usize,
    pub found: usize,
    /// Why it stopped early or could not start.
    pub note: Option<String>,
    /// First page of the offline copy.
    pub index: Option<PathBuf>,
}

/// A running or finished walk, as others see it.
#[derive(Default)]
pub struct Grab(Mutex<(Progress, Vec<Found>)>);

impl Grab {
    /// Counts as running from the start, so it cannot be started twice.
    pub fn starting() -> Self {
        let grab = Self::default();
        grab.lock().0.running = true;
        grab
    }
    fn lock(&self) -> MutexGuard<'_, (Progress, Vec<Found>)> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn progress(&self) -> Progress {
        self.lock().0.clone()
    }
    /// Files found, leaving out the first `from`.
    pub fn found(&self, from: usize) -> Vec<Found> {
        self.lock().1.get(from..).unwrap_or_default().to_vec()
    }
}

enum Task {
    Page { url: Url, depth: u32, from: String },
    /// Offline: a picture, style sheet or linked file to save.
    Part { url: Url, from: String },
    /// Otherwise: look up a file's size and name.
    File { url: Url, from: String },
}

enum Got {
    Page { asked: Url, url: Url, depth: u32, body: Vec<u8>, charset: Option<String> },
    File(Found),
    Saved { asked: Url, url: Url, path: PathBuf, css: bool },
    Nothing,
    Failed,
}

struct Saved {
    url: Url,
    path: PathBuf,
    /// Pages have addresses to rewrite, and so have style sheets.
    page: Option<Option<String>>,
}

struct Walk {
    p: Project,
    start: Url,
    session: Session,
    limits: Arc<Limits>,
    folder: PathBuf,
}

const FILES: &str = " 7z aac apk appimage avi bin bmp bz2 csv deb dmg doc docx epub exe flac gif gz ico iso jpeg jpg \
    m4a m4v mkv mobi mov mp3 mp4 mpeg mpg msi odt ogg ogv opus pdf png ppt pptx rar rpm rtf svg tar tgz tif tiff \
    torrent ts txt wav webm webp wma wmv xls xlsx xz zip zst ";

fn extension(name: &str) -> String {
    name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default()
}

fn last_part(url: &Url) -> &str {
    url.path().rsplit('/').next().unwrap_or("")
}

/// Known file types need no visit to tell them from pages.
pub fn is_file(url: &Url) -> bool {
    let ext = extension(last_part(url));
    !ext.is_empty() && FILES.contains(&format!(" {ext} "))
}

fn site(url: &Url) -> &str {
    let host = url.host_str().unwrap_or("");
    host.strip_prefix("www.").unwrap_or(host)
}

/// Addresses on this computer or home network, which a public site has no business sending us to.
fn is_private(url: &Url) -> bool {
    let host = url.host_str().unwrap_or("").trim_matches(['[', ']']);
    match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(a)) => a.is_private() || a.is_loopback() || a.is_link_local() || a.is_unspecified(),
        Ok(std::net::IpAddr::V6(a)) => {
            a.is_loopback() || a.is_unspecified() || a.to_ipv4_mapped().is_some() || matches!(a.segments()[0] & 0xfe00, 0xfc00 | 0xfe00)
        }
        Err(_) => !host.contains('.') || host.ends_with(".local") || host.ends_with(".localhost"),
    }
}

/// Following these would end the user's own sign-in.
fn signs_out(url: &Url) -> bool {
    let path = url.path().to_ascii_lowercase().replace(['-', '_'], "");
    ["logout", "logoff", "signout"].iter().any(|w| path.contains(w))
}

impl Walk {
    fn allowed(&self, url: &Url) -> bool {
        let text = url.as_str().to_lowercase();
        !self.p.skip.iter().any(|w| !w.is_empty() && text.contains(&w.to_lowercase()))
            && !signs_out(url)
            && (url.host_str() == self.start.host_str() || !is_private(url))
    }

    fn wanted(&self, name: &str) -> bool {
        self.p.types.is_empty() || self.p.types.contains(&extension(name))
    }

    async fn ask(&self, url: &Url, from: &str) -> Option<Response> {
        for attempt in 0..3 {
            self.limits.quota_ready().await;
            let own = self.p.login(url.as_str());
            let req = self.session.send(url.as_str(), own.as_ref(), |client, at| {
                let req = client.get(at);
                if from.is_empty() { req } else { req.header(REFERER, from) }
            });
            match timeout(PATIENCE, req).await {
                Ok(Ok(r)) if r.status().is_success() => return Some(r),
                Ok(Ok(r)) if !(r.status().is_server_error() || r.status().as_u16() == 429) => return None,
                _ => tokio::time::sleep(Duration::from_secs(1 << attempt)).await,
            }
        }
        None
    }

    async fn run(self: Arc<Self>, task: Task) -> Got {
        match task {
            Task::Page { url, depth, from } => self.page(url, depth, from).await,
            Task::Part { url, from } => match self.ask(&url, &from).await {
                Some(r) => self.save(url, r).await,
                None => Got::Failed,
            },
            Task::File { url, from } => {
                let mut found = Found {
                    name: filename::from_response(None, &url), url: url.into(), size: None, page: from,
                };
                let own = self.p.login(&found.url);
                let head =
                    self.session.send(&found.url, own.as_ref(), |client, at| client.head(at).header(REFERER, &found.page));
                // Some servers refuse this question; the file is listed all the same.
                if let Ok(Ok(r)) = timeout(Duration::from_secs(10), head).await {
                    if r.status().is_success() {
                        found.size = length(&r);
                    }
                }
                Got::File(found)
            }
        }
    }

    async fn page(&self, asked: Url, depth: u32, from: String) -> Got {
        let Some(r) = self.ask(&asked, &from).await else { return Got::Failed };
        let url = r.url().clone();
        // A redirect may lead somewhere we would not have gone.
        if !self.allowed(&url) || !(self.p.other_sites || depth == 0 || site(&url) == site(&self.start)) {
            return Got::Nothing;
        }
        let kind = header(&r, CONTENT_TYPE).to_ascii_lowercase();
        let attached = header(&r, CONTENT_DISPOSITION);
        if !kind.contains("html") || attached.starts_with("attachment") {
            if self.p.offline {
                return self.save(asked, r).await;
            }
            let name = filename::from_response(Some(&attached).filter(|a| !a.is_empty()).map(|a| a.as_str()), &url);
            return Got::File(Found { name, size: length(&r), url: asked.into(), page: from });
        }
        let charset = kind.split_once("charset=").map(|(_, c)| c.trim_matches(['"', ' ', ';']).to_string());
        let (mut body, mut stream) = (Vec::new(), r.bytes_stream());
        while let Ok(chunk) = timeout(PATIENCE, stream.next()).await {
            match chunk {
                None => return Got::Page { asked, url, depth, body, charset },
                Some(Ok(c)) if body.len() + c.len() <= MAX_PAGE => {
                    self.limits.count(c.len() as u64);
                    self.limits.speed.take(c.len() as u64).await;
                    body.extend_from_slice(&c);
                }
                Some(_) => break,
            }
        }
        Got::Failed
    }

    async fn save(&self, asked: Url, r: Response) -> Got {
        let url = r.url().clone();
        if !self.allowed(&url) {
            return Got::Nothing;
        }
        let css = header(&r, CONTENT_TYPE).starts_with("text/css");
        let path = place(&url, false);
        match self.write(&path, r).await {
            Ok(()) => Got::Saved { asked, url, path, css },
            Err(_) => Got::Failed,
        }
    }

    async fn write(&self, path: &Path, r: Response) -> std::io::Result<()> {
        let full = self.folder.join(path);
        tokio::fs::create_dir_all(full.parent().unwrap_or(&self.folder)).await?;
        let part = filename::part_path(&full);
        let copy = async {
            let mut file = tokio::fs::File::create(&part).await?;
            let mut stream = r.bytes_stream();
            while let Some(chunk) = timeout(PATIENCE, stream.next()).await? {
                let chunk = chunk.map_err(std::io::Error::other)?;
                file.write_all(&chunk).await?;
                self.limits.count(chunk.len() as u64);
                self.limits.quota_ready().await;
                self.limits.speed.take(chunk.len() as u64).await;
            }
            file.flush().await
        };
        let done = copy.await;
        match done {
            Ok(()) => tokio::fs::rename(&part, &full).await,
            Err(e) => {
                let _ = tokio::fs::remove_file(&part).await;
                Err(e)
            }
        }
    }
}

fn header(r: &Response, name: reqwest::header::HeaderName) -> String {
    r.headers().get(name).map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned()).unwrap_or_default()
}

fn length(r: &Response) -> Option<u64> {
    r.headers().get("content-length")?.to_str().ok()?.parse().ok()
}

fn short_hash(text: &str) -> String {
    let mut h = DefaultHasher::new();
    text.hash(&mut h);
    format!("{:08x}", h.finish() as u32)
}

/// Where an address is kept in the offline copy, below the project's folder. Every piece is cleaned,
/// so no address can lead outside it.
fn place(url: &Url, page: bool) -> PathBuf {
    let clean = |s: &str| filename::sanitize(&percent_decode_str(s).decode_utf8_lossy().replace(['/', '\\'], "_"));
    let mut path = PathBuf::from(clean(&url.host_str().unwrap_or("site").replace(['[', ']', ':'], "_")));
    if let Some(port) = url.port() {
        path.as_mut_os_string().push(format!("_{port}"));
    }
    let parts: Vec<&str> = url.path().split('/').skip(1).collect();
    let (last, folders) = parts.split_last().unwrap_or((&"", &[]));
    folders.iter().filter(|s| !s.is_empty()).for_each(|s| path.push(clean(s)));
    let mut name = if last.is_empty() { "index.html".to_string() } else { clean(last) };
    // Pages must end in .html, or a browser will not show them from disk.
    if page && !matches!(extension(&name).as_str(), "html" | "htm") {
        name += ".html";
    }
    if let Some(q) = url.query() {
        let (stem, ext) = name.rsplit_once('.').map_or((name.as_str(), ""), |(s, e)| (s, e));
        name = format!("{stem}-{}{}{ext}", short_hash(q), if ext.is_empty() { "" } else { "." });
    }
    path.push(name);
    path
}

/// A link from one saved file to another.
fn relative(from: &Path, to: &Path) -> String {
    const KEEP: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'.').remove(b'_').remove(b'~');
    let text = |p: &Path| -> Vec<String> { p.iter().map(|c| c.to_string_lossy().into_owned()).collect() };
    let (from, to) = (text(from.parent().unwrap_or(Path::new(""))), text(to));
    let same = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let mut out = "../".repeat(from.len() - same);
    let rest: Vec<String> = to[same..].iter().map(|s| utf8_percent_encode(s, KEEP).to_string()).collect();
    out += &rest.join("/");
    out
}

/// Walks the site until nothing is left, a limit is reached or `cancel` stops it.
pub async fn run(p: Project, session: Session, limits: Arc<Limits>, grab: Arc<Grab>, cancel: CancellationToken) {
    grab.lock().0.running = true;
    let note = match Url::parse(p.url.trim()) {
        Ok(start) if matches!(start.scheme(), "http" | "https") => {
            let folder = PathBuf::from(&p.folder);
            let walk = Arc::new(Walk { p, start, session, limits, folder });
            tokio::select! {
                _ = cancel.cancelled() => Some("Stopped".to_string()),
                note = walk_site(walk, &grab) => note,
            }
        }
        _ => Some("Enter an address that starts with http:// or https://".to_string()),
    };
    let mut state = grab.lock();
    state.0.running = false;
    state.0.waiting = 0;
    state.0.note = note;
}

async fn walk_site(w: Arc<Walk>, grab: &Grab) -> Option<String> {
    let mut start = w.start.clone();
    start.set_fragment(None);
    let mut seen = HashSet::from([start.to_string()]);
    let mut listed = HashSet::new();
    let mut todo = VecDeque::from([Task::Page { url: start.clone(), depth: 0, from: String::new() }]);
    let mut working = JoinSet::new();
    let mut saved: HashMap<String, usize> = HashMap::new();
    let mut files: Vec<Saved> = Vec::new();
    let mut taken = HashSet::new();
    let (mut asked_pages, mut note) = (0, None);
    loop {
        while working.len() < AT_ONCE {
            let Some(task) = todo.pop_front() else { break };
            if matches!(task, Task::Page { .. }) {
                if asked_pages >= w.p.max_pages.max(1) {
                    note = Some(format!("Stopped at the limit of {} pages", w.p.max_pages));
                    continue;
                }
                asked_pages += 1;
            }
            working.spawn(w.clone().run(task));
        }
        grab.lock().0.waiting = todo.len() + working.len();
        let Some(got) = working.join_next().await else { break };
        match got.unwrap_or(Got::Failed) {
            Got::Nothing => {}
            Got::Failed => grab.lock().0.failed += 1,
            Got::File(f) => {
                if w.wanted(&f.name) && listed.insert(f.url.clone()) {
                    let mut state = grab.lock();
                    state.1.push(f);
                    state.0.found = state.1.len();
                }
            }
            Got::Saved { asked, url, path, css } => {
                if css {
                    if let Ok(bytes) = tokio::fs::read(w.folder.join(&path)).await {
                        let from = url.to_string();
                        links::css(&String::from_utf8_lossy(&bytes), &url, &mut |_, link| {
                            if w.allowed(link) && seen.len() < MAX_FILES && seen.insert(link.to_string()) {
                                todo.push_back(Task::Part { url: link.clone(), from: from.clone() });
                            }
                            None
                        });
                    }
                }
                saved.insert(asked.into(), files.len());
                saved.insert(url.to_string(), files.len());
                files.push(Saved { url, path, page: css.then_some(None) });
                grab.lock().0.saved += 1;
            }
            Got::Page { asked, url, depth, body, charset } => {
                // Two addresses may lead to the same page.
                if let Some(i) = saved.get(url.as_str()).copied() {
                    saved.insert(asked.into(), i);
                    continue;
                }
                seen.insert(url.to_string());
                let from = url.to_string();
                let read = links::html(&body, charset.as_deref(), &url, false, &mut |kind, link| {
                    if !w.allowed(link) || seen.len() >= MAX_FILES || seen.contains(link.as_str()) {
                        return None;
                    }
                    let (link, from) = (link.clone(), from.clone());
                    let same = site(&link) == site(&w.start);
                    let task = match kind {
                        Kind::Part if w.p.offline => Task::Part { url: link, from },
                        Kind::Part if w.wanted(last_part(&link)) => Task::File { url: link, from },
                        Kind::Part => return None,
                        Kind::Link if is_file(&link) => match w.p.offline {
                            true if same => Task::Part { url: link, from },
                            false if w.wanted(last_part(&link)) => Task::File { url: link, from },
                            _ => return None,
                        },
                        Kind::Link if depth < w.p.depth && (same || w.p.other_sites) => {
                            Task::Page { url: link, depth: depth + 1, from }
                        }
                        // Not marked as seen: another page may be allowed to follow it.
                        Kind::Link => return None,
                    };
                    let (Task::Page { url, .. } | Task::Part { url, .. } | Task::File { url, .. }) = &task;
                    seen.insert(url.to_string());
                    todo.push_back(task);
                    None
                });
                if w.p.offline {
                    let mut path = place(&url, true);
                    if !taken.insert(path.to_string_lossy().to_lowercase()) {
                        path = path.with_extension(format!("{}.html", short_hash(url.as_str())));
                    }
                    let full = w.folder.join(&path);
                    let folder = full.parent().unwrap_or(&w.folder);
                    let write = std::fs::create_dir_all(folder).and_then(|_| std::fs::write(&full, &body));
                    if let Err(e) = write {
                        return Some(format!("Could not save to the folder: {e}"));
                    }
                    if depth == 0 {
                        grab.lock().0.index = Some(full);
                    }
                    saved.insert(asked.into(), files.len());
                    saved.insert(url.to_string(), files.len());
                    files.push(Saved { url, path, page: Some(charset) });
                    grab.lock().0.saved += 1;
                }
                let mut state = grab.lock();
                state.0.pages += 1;
                if read.is_err() {
                    state.0.failed += 1;
                }
            }
        }
    }
    if grab.progress().pages == 0 && files.is_empty() && grab.progress().found == 0 {
        return Some("The first page could not be opened".into());
    }
    if w.p.offline {
        let done = tokio::task::spawn_blocking(move || rewrite(&w.folder, &files, &saved)).await;
        if !matches!(done, Ok(Ok(()))) {
            return Some("Some links in the saved copy could not be changed".into());
        }
    }
    note
}

/// Points links in the saved copy at the saved files, and all others at the live site.
fn rewrite(folder: &Path, files: &[Saved], saved: &HashMap<String, usize>) -> std::io::Result<()> {
    for f in files {
        let Some(charset) = &f.page else { continue };
        let full = folder.join(&f.path);
        let body = std::fs::read(&full)?;
        let mut visit = |_: Kind, url: &Url| {
            Some(match saved.get(url.as_str()) {
                Some(i) => relative(&f.path, &files[*i].path),
                None => url.to_string(),
            })
        };
        let is_css = !matches!(extension(&f.path.to_string_lossy()).as_str(), "html" | "htm");
        let new = if is_css {
            links::css(&String::from_utf8_lossy(&body), &f.url, &mut visit).into_bytes()
        } else {
            links::html(&body, charset.as_deref(), &f.url, true, &mut visit).map_err(std::io::Error::other)?
        };
        std::fs::write(full, new)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    #[test]
    fn saved_files_stay_inside_the_folder() {
        for bad in ["http://a.test/%2e%2e/%2e%2e/x", "http://a.test/..%2f..%2fetc%2fpasswd", "http://a.test/a/%5c..%5cb"] {
            let path = place(&url(bad), false);
            assert!(path.is_relative() && path.iter().all(|c| c != "..") && path.starts_with("a.test"), "{path:?}");
        }
        assert_eq!(place(&url("http://a.test/docs/"), true), Path::new("a.test/docs/index.html"));
        assert_eq!(place(&url("http://a.test/docs"), true), Path::new("a.test/docs.html"));
        assert_ne!(place(&url("http://a.test/p?x=1"), true), place(&url("http://a.test/p?x=2"), true));
    }

    #[test]
    fn links_between_saved_files() {
        assert_eq!(relative(Path::new("a/b/c.html"), Path::new("a/d e.png")), "../d%20e.png");
        assert_eq!(relative(Path::new("a/c.html"), Path::new("a/x/y.css")), "x/y.css");
        assert_eq!(relative(Path::new("a/c.html"), Path::new("b/y.css")), "../b/y.css");
    }

    #[test]
    fn stays_off_the_home_network() {
        for u in ["http://127.0.0.1/", "http://192.168.1.1/", "http://localhost:8080/", "http://router/", "http://[::1]/", "http://[fe80::1]/"] {
            assert!(is_private(&url(u)), "{u}");
        }
        assert!(!is_private(&url("http://example.com/")) && !is_private(&url("http://8.8.8.8/")));
        assert!(signs_out(&url("http://a.test/user/log-out?x")));
    }
}
