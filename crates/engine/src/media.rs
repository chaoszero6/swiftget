//! Videos: lists the qualities a page offers and downloads one, through yt-dlp and ffmpeg.
use crate::{
    filename, hls, http::Part, limits::Bucket, live::{Live, State}, segments::Segment, Cookie, Download, Downloader, Error, Options, Outcome, Result, Source, Store,
};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::Stdio,
    sync::atomic::{AtomicU64, Ordering::Relaxed},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    process::Command,
    time::timeout,
};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Choice {
    /// Passed back unchanged as `Source::format`.
    pub format: String,
    pub label: String,
    /// Approximate, because servers often do not say.
    pub size: Option<u64>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct Video {
    pub title: String,
    pub choices: Vec<Choice>,
}

/// Sign-in details for yt-dlp to read. Deleted as soon as it is dropped.
struct PrivateFile(Option<PathBuf>);

impl PrivateFile {
    /// The browser's cookies in the format yt-dlp reads.
    fn cookies(opts: &Options, cookies: &[Cookie]) -> Result<Self> {
        if cookies.is_empty() {
            return Ok(Self(None));
        }
        let mut text = String::from("# Netscape HTTP Cookie File\n");
        for c in cookies {
            let fields = [&c.domain, &c.path, &c.name, &c.value];
            // A tab or line break would let one cookie forge another.
            if fields.iter().any(|f| f.chars().any(char::is_control)) || c.domain.starts_with('#') {
                continue;
            }
            let flag = |b: bool| if b { "TRUE" } else { "FALSE" };
            let host = c.domain.trim_start_matches('.');
            let domain = if c.host_only { host.to_string() } else { format!(".{host}") };
            text += &format!(
                "{domain}\t{}\t{}\t{}\t{}\t{}\t{}\n",
                flag(!c.host_only),
                c.path,
                flag(c.secure),
                c.expires,
                c.name,
                c.value
            );
        }
        Self::write(opts, &text)
    }

    fn write(opts: &Options, text: &str) -> Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        std::fs::create_dir_all(&opts.private_dir)?;
        let name = format!("swiftget-{}-{}.private", std::process::id(), NEXT.fetch_add(1, Relaxed));
        let path = opts.private_dir.join(name);
        let mut file = std::fs::OpenOptions::new();
        file.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut file, 0o600);
        let mut file = file.open(&path)?;
        let guard = Self(Some(path));
        std::io::Write::write_all(&mut file, text.as_bytes())?;
        Ok(guard)
    }
}

impl Drop for PrivateFile {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn command(opts: &Options, src: &Source, cookies: &PrivateFile) -> Result<Command> {
    let mut c = Command::new(&opts.video_tool);
    // --ignore-config: only our own options apply, whatever is set up on this computer.
    // --encoding: Windows would otherwise report names in an old character set and drop the rest.
    c.args(["--ignore-config", "--encoding", "utf-8", "--no-playlist", "--no-warnings", "--socket-timeout", "20"]);
    if let Some(dir) = &opts.ffmpeg_dir {
        c.arg("--ffmpeg-location").arg(dir);
    }
    if let Some(deno) = &opts.deno {
        let mut value = std::ffi::OsString::from("deno:");
        value.push(deno);
        c.arg("--js-runtimes").arg(value);
    }
    if let Some(path) = &cookies.0 {
        c.arg("--cookies").arg(path);
    }
    if let Some(r) = &src.referer {
        c.args(["--referer", r]);
    }
    if let Some(ua) = &src.user_agent {
        c.args(["--user-agent", ua]);
    }
    c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    #[cfg(windows)]
    c.creation_flags(0x0800_0000); // no console window
    opts.proxy.command(&mut c)?;
    Ok(c)
}

fn start_error(e: std::io::Error) -> Error {
    if e.kind() == std::io::ErrorKind::NotFound {
        return Error::Video("yt-dlp is missing; please reinstall SwiftGet".into());
    }
    Error::Io(e)
}

fn tool_error(stderr: &str) -> Error {
    let line = stderr.lines().rev().find(|l| l.starts_with("ERROR:")).or(stderr.lines().last());
    let line = line.unwrap_or("stopped unexpectedly").trim_start_matches("ERROR:").trim();
    if line.contains("DRM") {
        return Error::Protected;
    }
    Error::Video(line.chars().take(300).collect())
}

pub async fn inspect(opts: &Options, client: &reqwest::Client, src: &Source) -> Result<Video> {
    // Reading an ordinary stream list takes milliseconds; starting yt-dlp takes far longer.
    if let Some(found) = hls::inspect(client, src).await {
        return found;
    }
    let cookies = PrivateFile::cookies(opts, &src.cookies)?;
    let run = command(opts, src, &cookies)?.args(["--playlist-items", "1", "-J", "--", &src.url]).output();
    let out = timeout(Duration::from_secs(90), run).await.map_err(|_| Error::Stalled)?.map_err(start_error)?;
    if !out.status.success() {
        return Err(tool_error(&String::from_utf8_lossy(&out.stderr)));
    }
    let info: Value =
        serde_json::from_slice(&out.stdout).map_err(|_| Error::Video("gave an unreadable answer".into()))?;
    // Pages with several players come back as a list; the first is the main one.
    let info = info["entries"].get(0).unwrap_or(&info);
    let choices = choices(info);
    if choices.is_empty() {
        return Err(Error::Video("no downloadable video was found".into()));
    }
    Ok(Video { title: info["title"].as_str().unwrap_or("video").to_string(), choices })
}

fn choices(info: &Value) -> Vec<Choice> {
    let none = Vec::new();
    let formats: Vec<&Value> = info["formats"]
        .as_array()
        .unwrap_or(&none)
        .iter()
        .filter(|f| f["has_drm"].as_bool() != Some(true))
        .collect();
    let seconds = info["duration"].as_f64();
    let size = |f: &Value| {
        f["filesize"].as_u64().or_else(|| f["filesize_approx"].as_f64().map(|n| n as u64)).or_else(|| {
            let kbit = f["tbr"].as_f64().filter(|n| *n > 0.0)?;
            Some((kbit * 125.0 * seconds?) as u64)
        })
    };
    let no = |f: &Value, key: &str| f[key].as_str() == Some("none");
    // yt-dlp lists formats from worst to best, so the last match is the one it would pick.
    let audio = formats.iter().rfind(|f| no(f, "vcodec") && !no(f, "acodec"));
    let mut heights: BTreeMap<u64, &Value> = BTreeMap::new();
    for f in formats.iter().filter(|f| !no(f, "vcodec")) {
        if let Some(h) = f["height"].as_u64() {
            heights.insert(h, f);
        }
    }
    let mut out: Vec<Choice> = heights
        .iter()
        .rev()
        .map(|(h, f)| Choice {
            format: format!("bv*[height={h}]+ba/b[height={h}]/bv*[height={h}]"),
            label: format!("{h}p"),
            size: match (size(f), no(f, "acodec").then_some(audio).flatten()) {
                (Some(v), Some(a)) => size(a).map(|a| v + a),
                (v, _) => v,
            },
        })
        .collect();
    if out.is_empty() && formats.iter().any(|f| !no(f, "vcodec")) {
        out.push(Choice { format: "bv*+ba/b".into(), label: "Best available".into(), size: None });
    }
    if let Some(a) = audio {
        out.push(Choice { format: "ba".into(), label: "Audio only".into(), size: size(a) });
    }
    out
}

/// Each video downloads into its own hidden folder, so unfinished pieces are easy to find.
fn work_dir(d: &Download) -> PathBuf {
    d.dir.join(format!(".swiftget-video-{}", d.id))
}

pub fn discard(d: &Download) {
    let _ = std::fs::remove_dir_all(work_dir(d));
}

enum End {
    Finished(PathBuf),
    Paused,
    /// Stopped to start again with a new speed limit, or once the data allowance is back.
    Again,
}

pub async fn download(
    dl: &Downloader,
    store: &Store,
    d: &Download,
    live: &Live,
    own: &Bucket,
    cancel: &CancellationToken,
) -> Result<Outcome> {
    let work = work_dir(d);
    std::fs::create_dir_all(&work)?;
    let ready = match streams(dl, store, d, live, &work, cancel).await? {
        Streams::Ready(info) => Some(info),
        Streams::Paused => return Ok(Outcome::Paused),
        Streams::Unsuitable => None,
    };
    let share = dl.limits.video();
    let file = loop {
        tokio::select! {
            _ = cancel.cancelled() => return Ok(Outcome::Paused),
            _ = dl.limits.quota_ready() => {}
        }
        match run_tool(dl, store, d, live, &work, ready.as_ref(), &|| share.rate(own), cancel).await? {
            End::Finished(file) => break file,
            End::Paused => return Ok(Outcome::Paused),
            End::Again => {}
        }
    };
    let name = filename::sanitize(&file.file_name().unwrap_or_default().to_string_lossy());
    let target = filename::unique(&d.dir, &name);
    std::fs::rename(&file, &target)?;
    store.set_file(d.id, &target, Some(std::fs::metadata(&target)?.len()), None)?;
    discard(d);
    Ok(Outcome::Done(target))
}

/// Bytes of the picture or sound streams that are complete but not yet joined.
fn finished_streams(work: &Path) -> u64 {
    let files = std::fs::read_dir(work).into_iter().flatten().flatten();
    files
        .filter(|f| {
            let name = f.file_name().to_string_lossy().into_owned();
            name != LABEL && ![".part", ".ytdl", ".temp."].iter().any(|w| name.contains(w))
        })
        .filter_map(|f| f.metadata().ok().filter(|m| m.is_file()).map(|m| m.len()))
        .sum()
}

/// Name and place of the file, the same for every run of the tool.
fn naming(d: &Download, work: &Path) -> [std::ffi::OsString; 4] {
    // Streams are often just called "master"; the page's title says more.
    let title = match &d.source.title {
        Some(t) => filename::sanitize(&t.replace(['/', '\\'], "_")).replace('%', "%%"),
        None => "%(title).150B".into(),
    };
    ["-o".into(), format!("{title}%(height& [{{}}p]|)s.%(ext)s").into(), "-P".into(), work.into()]
}

fn what(d: &Download, ready: Option<&Ready>, prefer: &str) -> Vec<std::ffi::OsString> {
    let prefer = ready.map_or(prefer, |r| &r.format);
    let format = ["-f".into(), (prefer.to_string() + d.source.format.as_deref().unwrap_or("b")).into()];
    let from: Vec<_> = match ready.and_then(|r| r.info.0.as_ref()) {
        Some(info) => vec!["--load-info-json".into(), info.into()],
        None => vec!["--".into(), d.source.url.clone().into()],
    };
    format.into_iter().chain(from).collect()
}

enum Streams {
    /// Everything is on disk under the names the tool expects; it only has to join them.
    Ready(Ready),
    Paused,
    /// Made of many small pieces, or the server does not cooperate: the tool does it all.
    Unsuitable,
}

/// Picture and sound, one after the other in one file, so one set of connections fetches both.
const PART: &str = "streams.part";
/// Says which streams `PART` holds.
const LABEL: &str = "streams.id";

/// Fetches picture and sound over our own connections, where the site offers them as plain files.
async fn streams(
    dl: &Downloader,
    store: &Store,
    d: &Download,
    live: &Live,
    work: &Path,
    cancel: &CancellationToken,
) -> Result<Streams> {
    let (part, label) = (work.join(PART), work.join(LABEL));
    let foreign = std::fs::read_dir(work)?.flatten().any(|f| f.file_name() != PART && f.file_name() != LABEL);
    // The tool has begun this one.
    if foreign && !part.exists() && !label.exists() {
        return Ok(Streams::Unsuitable);
    }
    // Everything was fetched, but joining it did not work out.
    let mut whole = foreign && !part.exists();
    let give_up = || {
        let _ = std::fs::remove_file(&part);
        let _ = std::fs::remove_file(&label);
        store.save_segments(d.id, &[]).map(|_| Streams::Unsuitable)
    };
    let mut tries = 0;
    loop {
        tries += 1;
        let before: u64 = store.segments(d.id)?.iter().map(|s| s.pos - s.start).sum();
        let old = if part.exists() || whole { std::fs::read_to_string(&label).unwrap_or_default() } else { String::new() };
        // Addresses of streams expire, so they are looked up on every start.
        let plan = tokio::select! {
            _ = cancel.cancelled() => return Ok(Streams::Paused),
            p = plan(dl, d, work, &old) => p?,
        };
        let Some(plan) = plan else { return give_up() };
        let total = plan.streams.iter().map(|s| s.size).sum();
        if std::mem::take(&mut whole) {
            let sizes = plan.streams.iter().map(|s| s.size);
            let there = plan.files.iter().zip(sizes).all(|((path, _), size)| std::fs::metadata(path).is_ok_and(|m| m.len() == size));
            if old == plan.label && there {
                live.set_total(total);
                return Ok(Streams::Ready(plan.ready));
            }
            // Other streams are offered now. The old ones would only be counted on top of them.
            for f in std::fs::read_dir(work)?.flatten() {
                let _ = std::fs::remove_file(f.path());
            }
        }
        // Splitting the file was cut short if it is smaller than what was fetched.
        let on_disk = std::fs::metadata(&part).map_or(0, |m| m.len());
        // Streams that are the same as before keep what they have, even if a later one was swapped.
        let kept = old.lines().zip(plan.label.lines()).take_while(|(a, b)| a == b).count();
        let had = store.segments(d.id)?;
        let mut segs = Vec::new();
        for (i, s) in plan.streams.iter().enumerate() {
            let end = s.start + s.size;
            let mut own: Vec<_> = had.iter().filter(|g| g.start >= s.start && g.end <= end).cloned().collect();
            if i >= kept || end > on_disk || own.iter().map(|g| g.end - g.start).sum::<u64>() != s.size {
                own = vec![Segment { start: s.start, pos: s.start, end }];
            }
            segs.append(&mut own);
        }
        // Saved before the label changes, so a crash cannot pair old positions with new streams.
        store.save_segments(d.id, &segs)?;
        std::fs::write(&label, &plan.label)?;
        store.set_estimate(d.id, total)?;
        live.set_total(total);
        live.set_resumable(true);
        let file = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(&part)?;
        crate::http::spread(&file);
        file.set_len(total)?;
        let file = std::sync::Arc::new(file);
        match dl.segmented(d.id, plan.streams.clone(), segs, file, cancel).await {
            Ok(false) => return Ok(Streams::Paused),
            Ok(true) => {
                let (part, files) = (part.clone(), plan.files);
                tokio::task::spawn_blocking(move || separate(&part, &files)).await.map_err(std::io::Error::other)??;
                return Ok(Streams::Ready(plan.ready));
            }
            Err(Error::Status(_) | Error::Changed) => {
                let now: u64 = store.segments(d.id)?.iter().map(|s| s.pos - s.start).sum();
                if now <= before || tries >= 5 {
                    return give_up();
                }
            }
            Err(e) => return Err(e),
        }
    }
}

/// Cuts the streams apart, the last one first, so only the smaller sound is copied.
/// The label stays: with it, a failed join can be repeated without fetching anything again.
fn separate(part: &Path, files: &[(PathBuf, u64)]) -> std::io::Result<()> {
    let file = std::fs::OpenOptions::new().read(true).write(true).open(part)?;
    for (path, start) in files.iter().skip(1).rev() {
        std::io::Seek::seek(&mut &file, std::io::SeekFrom::Start(*start))?;
        let mut out = std::fs::File::create(path)?;
        std::io::copy(&mut &file, &mut out)?;
        file.set_len(*start)?;
    }
    drop(file);
    std::fs::rename(part, &files[0].0)
}

struct Plan {
    streams: Vec<Part>,
    /// Where each stream belongs once complete, and where it starts in `PART`.
    files: Vec<(PathBuf, u64)>,
    label: String,
    ready: Ready,
}

/// What the tool needs to join the streams.
struct Ready {
    info: PrivateFile,
    format: String,
}

/// Asks for exactly the streams of a label, with a slash for what follows. Empty if there are none.
fn same(label: &str) -> String {
    let ids: Vec<_> = label.lines().filter_map(|l| l.split(' ').next()).collect();
    let plain = |id: &&str| !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c));
    if ids.is_empty() || !ids.iter().all(plain) { String::new() } else { ids.join("+") + "/" }
}

/// `before` is the label of an earlier start, whose streams are preferred.
async fn plan(dl: &Downloader, d: &Download, work: &Path, before: &str) -> Result<Option<Plan>> {
    let opts = &dl.opts;
    // A stream list is made of pieces, and asking about it would only take time.
    if hls::is_list(&d.source.url) {
        return Ok(None);
    }
    let cookies = PrivateFile::cookies(opts, &d.source.cookies)?;
    let mut tool = command(opts, &d.source, &cookies)?;
    let run = tool.args(["--windows-filenames", "--merge-output-format", "mp4/mkv", "--print", "filename", "-J"]).args(naming(d, work)).args(what(d, None, &same(before))).output();
    let out = timeout(Duration::from_secs(90), run).await.map_err(|_| Error::Stalled)?.map_err(start_error)?;
    if !out.status.success() {
        return Err(tool_error(&String::from_utf8_lossy(&out.stderr)));
    }
    // The name comes first, on a line of its own.
    let answer = String::from_utf8_lossy(&out.stdout);
    let Some((name, info)) = answer.trim().split_once('\n') else { return Ok(None) };
    let name = name.trim_end();
    let Ok(info) = serde_json::from_str::<Value>(info) else { return Ok(None) };
    let single = [info.clone()];
    let formats = info["requested_formats"].as_array().map_or(&single[..], |a| a);
    let (mut streams, mut files, mut label, mut start) = (Vec::new(), Vec::new(), String::new(), 0);
    for f in formats {
        let (Some(url), Some(id), Some(ext)) = (f["url"].as_str(), f["format_id"].as_str(), f["ext"].as_str()) else {
            return Ok(None);
        };
        let plain = matches!(f["protocol"].as_str(), Some("http" | "https")) && f["fragments"].is_null();
        let header = |name: &str| f["http_headers"][name].as_str().map(str::to_string);
        let src = Source {
            url: url.into(), referer: header("Referer"), user_agent: header("User-Agent"),
            cookie: cookie_header(&d.source.cookies, url), ..Source::default()
        };
        if !plain {
            return Ok(None);
        }
        let Ok(remote) = dl.probe_with_retry(&src).await else { return Ok(None) };
        let (true, Some(size @ 1..)) = (remote.ranges, remote.size) else { return Ok(None) };
        label += &format!("{id} {size} {}\n", remote.validator.as_deref().unwrap_or(""));
        let path = match formats.len() {
            1 => PathBuf::from(name),
            _ => Path::new(name).with_extension(format!("f{id}.{ext}")),
        };
        // The name comes from a web page; it must stay in our folder.
        if path.parent() != Some(work) {
            return Ok(None);
        }
        let chunk = f["downloader_options"]["http_chunk_size"].as_u64().filter(|n| *n > 0);
        streams.push(Part { src, start, size, validator: remote.validator, chunk });
        files.push((path, start));
        start += size;
    }
    let info = PrivateFile::write(opts, &info.to_string())?;
    let ready = Ready { info, format: same(&label) };
    Ok(Some(Plan { streams, files, label, ready }))
}

/// The cookies a browser would send to this address.
fn cookie_header(cookies: &[Cookie], url: &str) -> Option<String> {
    let url = reqwest::Url::parse(url).ok()?;
    let host = url.host_str()?;
    let fits = |c: &&Cookie| {
        let domain = c.domain.trim_start_matches('.');
        let same = host.eq_ignore_ascii_case(domain);
        let below = !c.host_only && host.to_ascii_lowercase().ends_with(&format!(".{}", domain.to_ascii_lowercase()));
        let path = c.path.trim_end_matches('/');
        let inside = url.path().strip_prefix(path).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
        !domain.is_empty() && (same || below) && inside && (!c.secure || url.scheme() == "https")
            && !(c.name.clone() + &c.value).chars().any(|c| c.is_control() || c == ';')
    };
    let text = cookies.iter().filter(fits).map(|c| format!("{}={}", c.name, c.value)).collect::<Vec<_>>().join("; ");
    (!text.is_empty()).then_some(text)
}

#[allow(clippy::too_many_arguments)]
async fn run_tool(
    dl: &Downloader,
    store: &Store,
    d: &Download,
    live: &Live,
    work: &Path,
    ready: Option<&Ready>,
    rate: &(dyn Fn() -> Option<u64> + Send + Sync),
    cancel: &CancellationToken,
) -> Result<End> {
    let opts = &dl.opts;
    let cookies = PrivateFile::cookies(opts, &d.source.cookies)?;
    let limit = rate();
    let mut tool = command(opts, &d.source, &cookies)?;
    // The tool limits each connection by itself, so a limited download uses only one.
    match limit {
        Some(n) => tool.args(["--limit-rate", &n.to_string()]),
        None => tool.args(["--concurrent-fragments", &opts.connections.to_string()]),
    };
    let mut child = tool
        .args(["--newline", "--progress", "--no-simulate", "--continue", "--windows-filenames"])
        .args(["--progress-template", "download:SGP %(progress.downloaded_bytes)s %(progress.total_bytes,progress.total_bytes_estimate)s"])
        .args(["--print", "before_dl:SGS %(filesize,filesize_approx)s"])
        .args(["--print", "after_move:SGF %(filepath)s", "--merge-output-format", "mp4/mkv"])
        .args(naming(d, work))
        .args(what(d, ready, ""))
        .spawn()
        .map_err(start_error)?;
    let (Some(stdout), Some(mut stderr)) = (child.stdout.take(), child.stderr.take()) else {
        return Err(Error::Video("could not be read".into()));
    };
    // Drained separately, or a chatty tool would block on a full pipe.
    let errors = tokio::spawn(async move {
        let mut text = Vec::new();
        let _ = stderr.read_to_end(&mut text).await;
        String::from_utf8_lossy(&text).into_owned()
    });
    let mut lines = BufReader::new(stdout).lines();
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    // Video and audio arrive one after the other and each count from zero.
    // Streams an earlier run completed are not reported again.
    let (mut earlier, mut current, mut file) = (finished_streams(work), 0, None);
    let mut plan = d.extra.estimate.unwrap_or(0);
    live.set_total(plan);
    // Its pieces come over several connections, which it reports as one.
    if ready.is_none() {
        live.open(1);
        live.state(0, State::Receiving);
    }
    // The first report includes what an earlier run fetched.
    let mut counted = None;
    loop {
        let line = tokio::select! {
            _ = cancel.cancelled() => {
                child.kill().await?;
                let done = earlier + current;
                store.save_segments(d.id, &[Segment { start: 0, pos: done, end: done }])?;
                return Ok(End::Paused);
            }
            // Not once the file is there: joining picture and sound needs no network.
            _ = tick.tick(), if file.is_none() => {
                if rate() != limit || dl.limits.quota_wait().is_some() {
                    child.kill().await?;
                    return Ok(End::Again);
                }
                continue;
            }
            line = lines.next_line() => line?,
        };
        let Some(line) = line else { break };
        let number = |text: &str| text.trim().parse::<f64>().ok().map(|n| n as u64);
        if let Some(size) = line.strip_prefix("SGS ").and_then(number) {
            plan = size;
            live.set_total(plan);
            store.set_estimate(d.id, plan)?;
        } else if let Some((Some(n), size)) =
            line.strip_prefix("SGP ").and_then(|l| l.split_once(' ')).map(|(n, size)| (number(n), number(size)))
        {
            if n < current {
                earlier += current;
            }
            current = n;
            let total = earlier + current;
            let news = total.saturating_sub(counted.unwrap_or(total));
            dl.limits.charge(news);
            counted = Some(total);
            live.received(0, if ready.is_none() { news } else { 0 }, total);
            live.set_total(plan.max(earlier + size.unwrap_or(0)).max(total));
        } else if let Some(path) = line.strip_prefix("SGF ") {
            file = Some(PathBuf::from(path));
        }
    }
    let status = child.wait().await?;
    let errors = errors.await.unwrap_or_default();
    match file {
        Some(file) if status.success() => Ok(End::Finished(file)),
        _ => Err(tool_error(&errors)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookies_go_only_where_they_belong() {
        let c = |domain: &str, path: &str, host_only, secure| Cookie {
            domain: domain.into(), path: path.into(), name: "a".into(), value: "1".into(), host_only, secure, expires: 0,
        };
        let sent = |c: Cookie, url| cookie_header(&[c], url).is_some();
        assert!(sent(c(".x.test", "/", false, false), "http://v.x.test/f"));
        assert!(sent(c("x.test", "/a", true, false), "http://x.test/a/f"));
        assert!(!sent(c("x.test", "/", true, false), "http://v.x.test/f"));
        assert!(!sent(c(".x.test", "/", false, false), "http://evilx.test/f"));
        assert!(!sent(c("x.test", "/a", true, false), "http://x.test/ab"));
        assert!(!sent(c("x.test", "/", true, true), "http://x.test/f"));
    }

    #[test]
    fn lists_each_height_once_with_audio_size_added() {
        let info = serde_json::json!({ "duration": 10.0, "formats": [
            { "vcodec": "none", "acodec": "aac", "filesize": 100 },
            { "vcodec": "h264", "acodec": "none", "height": 720, "filesize": 900 },
            { "vcodec": "vp9", "acodec": "none", "height": 720, "filesize": 1000 },
            { "vcodec": "h264", "acodec": "none", "height": 1080, "tbr": 8.0 },
            { "vcodec": "h264", "acodec": "none", "height": 2160, "has_drm": true }
        ]});
        let got: Vec<_> = choices(&info).into_iter().map(|c| (c.label, c.size)).collect();
        let want = [("1080p", 10_100), ("720p", 1_100), ("Audio only", 100)];
        assert_eq!(got, want.map(|(l, s)| (l.to_string(), Some(s))));
    }

    #[test]
    fn names_copy_protection() {
        assert!(matches!(tool_error("ERROR: [x] This video is DRM protected"), Error::Protected));
    }
}
