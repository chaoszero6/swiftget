//! Download runner, plus the HTTP and HTTPS transport.
use crate::{
    filename, ftp,
    limits::{Bucket, Limits},
    live::{Live, State},
    proxy::Proxy,
    signin::{Login, Session},
    segments::{Segment, SegmentMap},
    store::{Source, Status, Store},
    Error, Result,
};
use futures_util::{Stream, StreamExt};
use reqwest::{
    header::{
        HeaderMap, ACCEPT_ENCODING, CONTENT_DISPOSITION, CONTENT_RANGE, CONTENT_TYPE, COOKIE, ETAG, IF_RANGE, LAST_MODIFIED, RANGE, REFERER,
        USER_AGENT,
    },
    Client, RequestBuilder, Response, StatusCode,
};
use std::{
    fs::{File, OpenOptions},
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};
use tokio::{task::JoinSet, time::timeout};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone)]
pub struct Options {
    pub connections: usize,
    pub min_split: u64,
    /// Failures in a row, without progress, before a connection gives up.
    pub retries: u32,
    pub retry_delay: Duration,
    pub stall_timeout: Duration,
    pub save_every: Duration,
    /// The yt-dlp program, used for videos.
    pub video_tool: PathBuf,
    /// Folder with ffmpeg and ffprobe; without it they are looked up on the system.
    pub ffmpeg_dir: Option<PathBuf>,
    /// The Deno program, which yt-dlp needs for YouTube.
    pub deno: Option<PathBuf>,
    /// Folder for short-lived sign-in files. The app empties it at start.
    pub private_dir: PathBuf,
    pub proxy: Proxy,
    /// Saved sign-ins, by server.
    pub logins: Arc<Vec<Login>>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            connections: 8,
            min_split: 256 * 1024,
            retries: 8,
            retry_delay: Duration::from_millis(500),
            stall_timeout: Duration::from_secs(30),
            save_every: Duration::from_secs(1),
            video_tool: "yt-dlp".into(),
            ffmpeg_dir: None,
            deno: None,
            private_dir: std::env::temp_dir(),
            proxy: Proxy::default(),
            logins: Arc::default(),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Done(PathBuf),
    Paused,
}

pub(crate) struct Remote {
    pub size: Option<u64>,
    pub ranges: bool,
    pub validator: Option<String>,
    pub name: String,
}

#[derive(Clone)]
pub struct Downloader {
    pub(crate) session: Session,
    pub(crate) client: Client,
    store: Arc<Store>,
    pub(crate) opts: Options,
    live: Arc<Live>,
    pub(crate) limits: Arc<Limits>,
    /// This download's own speed limit.
    own: Arc<Bucket>,
}

type Shared = Arc<Mutex<SegmentMap>>;

/// One file on a server, and where it begins in ours. A video has two: picture and sound.
#[derive(Clone)]
pub(crate) struct Part {
    pub src: Source,
    pub start: u64,
    pub size: u64,
    pub validator: Option<String>,
    /// The most to ask for at once, for servers that slow down larger requests.
    pub chunk: Option<u64>,
}

/// Everything one connection needs.
struct Work {
    number: usize,
    streams: Arc<Vec<Part>>,
    map: Shared,
    file: Arc<File>,
}

fn lock(m: &Shared) -> MutexGuard<'_, SegmentMap> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Downloader {
    pub fn new(store: Arc<Store>, opts: Options) -> Result<Self> {
        let session = Session::new(opts.proxy.clone(), opts.logins.clone())?;
        let client = session.client().clone();
        Ok(Self { session, client, store, opts, live: Arc::default(), limits: Arc::default(), own: Arc::default() })
    }

    /// The same with other options; limits and running downloads carry on.
    pub(crate) fn with_options(&self, opts: Options) -> Result<Self> {
        Ok(Self { limits: self.limits.clone(), ..Self::new(self.store.clone(), opts)? })
    }

    /// A copy that reports what it is doing through `live`.
    pub fn tracked(&self, live: Arc<Live>, own: Arc<Bucket>) -> Self {
        Self { live, own, ..self.clone() }
    }

    /// Runs or resumes a download until it finishes, fails, or `cancel` pauses it.
    pub async fn run(&self, id: i64, cancel: CancellationToken) -> Result<Outcome> {
        self.store.set_status(id, Status::Running, None)?;
        let result = match self.store.get(id)? {
            d if d.source.format.is_some() => {
                crate::media::download(self, &self.store, &d, &self.live, &self.own, &cancel).await
            }
            _ => self.run_inner(id, &cancel).await,
        };
        match &result {
            Ok(Outcome::Done(_)) => self.store.set_status(id, Status::Done, None)?,
            Ok(Outcome::Paused) => self.store.set_status(id, Status::Paused, None)?,
            Err(e) => self.store.set_status(id, Status::Failed, Some(&e.to_string()))?,
        }
        result
    }

    async fn run_inner(&self, id: i64, cancel: &CancellationToken) -> Result<Outcome> {
        let mut restarts = 0;
        loop {
            match self.attempt(id, cancel).await {
                // The old bytes belong to a different file, so start over with a fresh probe.
                Err(Error::Changed) if restarts < 2 => {
                    restarts += 1;
                    self.store.save_segments(id, &[])?;
                }
                other => return other,
            }
        }
    }

    async fn attempt(&self, id: i64, cancel: &CancellationToken) -> Result<Outcome> {
        let dl = self.store.get(id)?;
        let remote = tokio::select! {
            _ = cancel.cancelled() => return Ok(Outcome::Paused),
            r = self.probe_with_retry(&dl.source) => r?,
        };
        let target = match &dl.target {
            Some(t) => t.clone(),
            None => {
                std::fs::create_dir_all(&dl.dir)?;
                filename::unique(&dl.dir, &remote.name)
            }
        };
        let part = filename::part_path(&target);
        self.live.set_resumable(remote.ranges);

        let mut segs = self.store.segments(id)?;
        let same = dl.size == remote.size && dl.validator == remote.validator;
        if !same || !remote.ranges || !part.exists() {
            segs.clear();
        }
        self.store.set_file(id, &target, remote.size, remote.validator.as_deref())?;
        let file = OpenOptions::new().create(true).truncate(false).write(true).open(&part)?;
        let file = Arc::new(file);

        let finished = match remote.size {
            Some(size) if remote.ranges => {
                if segs.is_empty() {
                    segs.push(Segment { start: 0, pos: 0, end: size });
                }
                spread(&file);
                file.set_len(size)?;
                let stream =
                    Part { src: dl.source.clone(), start: 0, size, validator: remote.validator.clone(), chunk: None };
                self.segmented(id, vec![stream], segs, file.clone(), cancel).await?
            }
            _ => {
                self.store.save_segments(id, &[])?;
                self.single(&dl.source, &remote, file.clone(), cancel).await?
            }
        };
        if !finished {
            return Ok(Outcome::Paused);
        }
        file.sync_all()?;
        drop(file);
        // Another program may have created the name while we were downloading.
        let target = if target.exists() && !dl.extra.replace {
            let name = target.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let free = filename::unique(target.parent().unwrap_or(&dl.dir), &name);
            self.store.set_file(id, &free, remote.size, remote.validator.as_deref())?;
            free
        } else {
            target
        };
        std::fs::rename(&part, &target)?;
        if dl.extra.replace {
            // Read again: the user may have changed the other choices meanwhile.
            let extra = self.store.get(id)?.extra;
            self.store.set_extra(id, &crate::Extra { replace: false, ..extra })?;
        }
        Ok(Outcome::Done(target))
    }

    pub(crate) async fn probe_with_retry(&self, src: &Source) -> Result<Remote> {
        let mut failures = 0;
        loop {
            match self.probe(src).await {
                Err(e) if failures < self.opts.retries && transient(&e) => {
                    failures += 1;
                    tokio::time::sleep(self.backoff(failures)).await;
                }
                other => return other,
            }
        }
    }

    /// Asks for one byte, which shows whether ranges really work (HEAD often lies).
    async fn probe(&self, src: &Source) -> Result<Remote> {
        let url = &src.url;
        if ftp::is_ftp(url) {
            return timeout(self.opts.stall_timeout, ftp::probe(url, &self.opts)).await.map_err(|_| Error::Stalled)?;
        }
        let req = self.get(src, |r| r.header(RANGE, "bytes=0-0"));
        let resp = timeout(self.opts.stall_timeout, req).await.map_err(|_| Error::Stalled)??;
        let status = resp.status();
        let range = content_range(resp.headers());
        let (size, ranges) = match status {
            StatusCode::PARTIAL_CONTENT => (range.and_then(|r| r.1), matches!(range, Some((Some(0), Some(_))))),
            // An empty file has no byte 0 to serve.
            StatusCode::RANGE_NOT_SATISFIABLE if matches!(range, Some((_, Some(0)))) => (Some(0), true),
            s if s.is_success() => (body_size(&resp), false),
            s => return Err(Error::Status(s.as_u16())),
        };
        let disposition =
            resp.headers().get(CONTENT_DISPOSITION).map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned());
        Ok(Remote {
            size,
            ranges,
            validator: validator(resp.headers()),
            name: filename::from_response(disposition.as_deref(), resp.url()),
        })
    }

    /// Whether the server now has a different file than the one downloaded.
    pub(crate) async fn outdated(&self, d: &crate::Download) -> Result<bool> {
        let now = self.probe(&d.source).await?;
        Ok(now.validator != d.validator || (now.size.is_some() && now.size != d.size))
    }

    /// Whether an address is a web page rather than a file.
    pub(crate) async fn is_page(&self, src: &Source) -> Result<bool> {
        if ftp::is_ftp(&src.url) {
            return Ok(false);
        }
        let request = self.get(src, |r| r.header(RANGE, "bytes=0-0"));
        let resp = timeout(Duration::from_secs(10), request).await.map_err(|_| Error::Stalled)??;
        let kind = resp.headers().get(CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("");
        Ok(kind.starts_with("text/html") && !resp.headers().contains_key(CONTENT_DISPOSITION))
    }

    async fn get(&self, src: &Source, more: impl Fn(RequestBuilder) -> RequestBuilder) -> Result<Response> {
        let make = |client: &Client, url: &str| more(Self::request(client, url, src));
        self.session.send(&src.url, src.login.as_ref(), make).await
    }

    fn request(client: &Client, url: &str, src: &Source) -> RequestBuilder {
        let mut req = client.get(url).header(ACCEPT_ENCODING, "identity");
        for (name, value) in [(REFERER, &src.referer), (USER_AGENT, &src.user_agent), (COOKIE, &src.cookie)] {
            if let Some(v) = value {
                req = req.header(name, v);
            }
        }
        req
    }

    fn backoff(&self, failures: u32) -> Duration {
        (self.opts.retry_delay * 2u32.pow(failures.saturating_sub(1).min(6))).min(Duration::from_secs(30))
    }

    /// Fetches all streams over several connections. False means it was paused.
    pub(crate) async fn segmented(
        &self,
        id: i64,
        streams: Vec<Part>,
        segs: Vec<Segment>,
        file: Arc<File>,
        cancel: &CancellationToken,
    ) -> Result<bool> {
        let map: Shared = Arc::new(Mutex::new(SegmentMap::new(segs, self.opts.min_split)));
        self.live.set_done(lock(&map).done_bytes());
        self.live.follow(map.clone());
        self.live.open(self.opts.connections.max(1));
        self.checkpoint(id, &map, &file).await?;
        let streams = Arc::new(streams);
        // Dropping the set aborts every connection, including on an early error return.
        let mut workers = JoinSet::new();
        for number in 0..self.opts.connections.max(1) {
            let (me, cancel) = (self.clone(), cancel.clone());
            let work = Work {
                number,
                streams: streams.clone(),
                map: map.clone(),
                file: file.clone(),
            };
            workers.spawn(async move {
                let result = me.worker(&work, &cancel).await;
                me.live.state(number, State::Finished);
                result
            });
        }
        let mut tick = tokio::time::interval(self.opts.save_every);
        let mut last_error = None;
        loop {
            tokio::select! {
                _ = tick.tick() => self.checkpoint(id, &map, &file).await?,
                joined = workers.join_next() => match joined {
                    None => break,
                    Some(Ok(Ok(()))) => {}
                    Some(Ok(Err(Error::Changed))) => return Err(Error::Changed),
                    // The others carry on and pick up the segment this one left behind.
                    Some(Ok(Err(e))) => last_error = Some(e),
                    Some(Err(e)) => last_error = Some(Error::Io(std::io::Error::other(e))),
                },
            }
        }
        self.checkpoint(id, &map, &file).await?;
        if lock(&map).is_complete() {
            return Ok(true);
        }
        if cancel.is_cancelled() {
            return Ok(false);
        }
        Err(last_error.unwrap_or(Error::Truncated))
    }

    /// Positions are read before the flush, so the database never claims bytes the disk lacks.
    async fn checkpoint(&self, id: i64, map: &Shared, file: &Arc<File>) -> Result<()> {
        let snapshot = lock(map).snapshot();
        let (file, store) = (file.clone(), self.store.clone());
        tokio::task::spawn_blocking(move || {
            file.sync_data()?;
            store.save_segments(id, &snapshot)
        })
        .await
        .map_err(std::io::Error::other)?
    }

    async fn worker(&self, w: &Work, cancel: &CancellationToken) -> Result<()> {
        let mut failures = 0;
        loop {
            if cancel.is_cancelled() {
                return Ok(());
            }
            let Some(i) = lock(&w.map).claim() else { return Ok(()) };
            let before = lock(&w.map).get(i).pos;
            let result = tokio::select! {
                _ = cancel.cancelled() => Ok(()),
                r = self.fetch(w, i) => r,
            };
            let progressed = {
                let mut m = lock(&w.map);
                m.release(i);
                m.get(i).pos > before
            };
            let Err(e) = result else {
                failures = 0;
                continue;
            };
            if !transient(&e) {
                return Err(e);
            }
            failures = if progressed { 1 } else { failures + 1 };
            if failures > self.opts.retries {
                return Err(e);
            }
            self.live.state(w.number, State::Retrying);
            tokio::select! {
                _ = cancel.cancelled() => return Ok(()),
                _ = tokio::time::sleep(self.backoff(failures)) => {}
            }
        }
    }

    async fn fetch(&self, w: &Work, i: usize) -> Result<()> {
        let Segment { pos, end, .. } = lock(&w.map).get(i).clone();
        if pos >= end {
            return Ok(());
        }
        self.hold(w.number).await;
        self.live.state(w.number, State::Connecting);
        let stream = w.streams.iter().rev().find(|s| s.start <= pos).ok_or(Error::Changed)?;
        let validator = stream.validator.as_deref();
        let from = pos - stream.start;
        let until = end.min(stream.start + stream.size).min(stream.chunk.map_or(end, |c| pos + c));
        if ftp::is_ftp(&stream.src.url) {
            let open = ftp::open(&stream.src.url, from, &self.opts);
            let body = timeout(self.opts.stall_timeout, open).await.map_err(|_| Error::Stalled)??;
            return self.receive(body, w, i, pos, until).await;
        }
        let req = self.get(&stream.src, |r| {
            let r = r.header(RANGE, format!("bytes={from}-{}", until - stream.start - 1));
            // Weak ETags are not allowed in If-Range; those are compared below instead.
            match validator.filter(|v| !v.starts_with("W/")) {
                Some(v) => r.header(IF_RANGE, v),
                None => r,
            }
        });
        let resp = timeout(self.opts.stall_timeout, req).await.map_err(|_| Error::Stalled)??;
        match resp.status() {
            StatusCode::PARTIAL_CONTENT => {}
            StatusCode::OK | StatusCode::RANGE_NOT_SATISFIABLE => return Err(Error::Changed),
            s => return Err(Error::Status(s.as_u16())),
        }
        if content_range(resp.headers()) != Some((Some(from), Some(stream.size)))
            || self::validator(resp.headers()).as_deref() != validator
        {
            return Err(Error::Changed);
        }
        self.receive(resp.bytes_stream().map(|r| r.map_err(Error::from)), w, i, pos, until).await
    }

    /// Waits while the data allowance is used up.
    async fn hold(&self, number: usize) {
        if self.limits.quota_wait().is_some() {
            self.live.state(number, State::Held);
            self.limits.quota_ready().await;
        }
    }

    /// How much to handle at a time. Large pieces would make a limited download come in bursts.
    fn piece(&self) -> usize {
        if self.limits.speed.rate().or(self.own.rate()).is_some() { 8 * 1024 } else { usize::MAX }
    }

    /// Slows down to the speed limits after receiving `n` bytes.
    async fn throttle(&self, number: usize, n: u64) {
        self.limits.count(n);
        if self.limits.quota_wait().is_some() {
            self.hold(number).await;
            self.live.state(number, State::Receiving);
        }
        self.limits.speed.take(n).await;
        self.own.take(n).await;
    }

    /// Writes body bytes into segment `i` until it is complete, or up to `until` if that comes first.
    async fn receive<B: AsRef<[u8]>>(
        &self,
        body: impl Stream<Item = Result<B>>,
        w: &Work,
        i: usize,
        mut at: u64,
        until: u64,
    ) -> Result<()> {
        self.live.state(w.number, State::Receiving);
        let mut body = std::pin::pin!(body);
        loop {
            let chunk = timeout(self.opts.stall_timeout, body.next()).await.map_err(|_| Error::Stalled)?;
            let Some(chunk) = chunk else { return Err(Error::Truncated) };
            let chunk = chunk?;
            let mut rest = chunk.as_ref();
            while !rest.is_empty() {
                let piece;
                (piece, rest) = rest.split_at(rest.len().min(self.piece()));
                // Another connection may have taken the tail of this segment meanwhile.
                let room = lock(&w.map).get(i).end.min(until) - at;
                let n = (piece.len() as u64).min(room);
                write_at(&w.file, &piece[..n as usize], at)?;
                at += n;
                let complete = {
                    let mut m = lock(&w.map);
                    let complete = m.advance(i, n);
                    self.live.received(w.number, n, m.done_bytes());
                    complete
                };
                self.throttle(w.number, n).await;
                if complete || at == until {
                    return Ok(());
                }
            }
        }
    }

    /// One connection from the start, for servers without range support.
    async fn single(&self, src: &Source, remote: &Remote, file: Arc<File>, cancel: &CancellationToken) -> Result<bool> {
        let mut failures = 0;
        loop {
            let result = tokio::select! {
                _ = cancel.cancelled() => return Ok(false),
                r = self.fetch_whole(src, remote.size, &file) => r,
            };
            match result {
                Ok(()) => return Ok(true),
                Err(e) if transient(&e) && failures < self.opts.retries => failures += 1,
                Err(e) => return Err(e),
            }
            tokio::select! {
                _ = cancel.cancelled() => return Ok(false),
                _ = tokio::time::sleep(self.backoff(failures)) => {}
            }
        }
    }

    async fn fetch_whole(&self, src: &Source, size: Option<u64>, file: &File) -> Result<()> {
        file.set_len(0)?;
        if ftp::is_ftp(&src.url) {
            let body = timeout(self.opts.stall_timeout, ftp::open(&src.url, 0, &self.opts)).await.map_err(|_| Error::Stalled)??;
            return self.receive_all(body, size, file).await;
        }
        let resp = timeout(self.opts.stall_timeout, self.get(src, |r| r)).await.map_err(|_| Error::Stalled)??;
        if resp.status() != StatusCode::OK {
            return Err(Error::Status(resp.status().as_u16()));
        }
        let expected = body_size(&resp).or(size);
        self.receive_all(resp.bytes_stream().map(|r| r.map_err(Error::from)), expected, file).await
    }

    async fn receive_all<B: AsRef<[u8]>>(
        &self,
        body: impl Stream<Item = Result<B>>,
        expected: Option<u64>,
        file: &File,
    ) -> Result<()> {
        self.live.set_total(expected.unwrap_or(0));
        self.live.open(1);
        self.live.state(0, State::Receiving);
        let mut body = std::pin::pin!(body);
        let mut at = 0;
        while let Some(chunk) =
            timeout(self.opts.stall_timeout, body.next()).await.map_err(|_| Error::Stalled)?
        {
            let chunk = chunk?;
            let mut rest = chunk.as_ref();
            while !rest.is_empty() {
                let piece;
                (piece, rest) = rest.split_at(rest.len().min(self.piece()));
                write_at(file, piece, at)?;
                at += piece.len() as u64;
                self.live.received(0, piece.len() as u64, at);
                self.throttle(0, piece.len() as u64).await;
            }
        }
        if expected.is_some_and(|n| n != at) {
            return Err(Error::Truncated);
        }
        Ok(())
    }
}

fn transient(e: &Error) -> bool {
    match e {
        Error::Network(_) | Error::Truncated | Error::Stalled => true,
        Error::Ftp(e) => ftp::transient(e),
        Error::Status(s) => matches!(s, 408 | 425 | 429 | 500..=599),
        _ => false,
    }
}

fn validator(h: &HeaderMap) -> Option<String> {
    h.get(ETAG).or_else(|| h.get(LAST_MODIFIED)).and_then(|v| v.to_str().ok()).map(str::to_string)
}

fn body_size(r: &Response) -> Option<u64> {
    r.headers().get("content-length")?.to_str().ok()?.parse().ok()
}

/// Parses `bytes 0-9/100` or `bytes */100` into (first byte, total size).
fn content_range(h: &HeaderMap) -> Option<(Option<u64>, Option<u64>)> {
    let v = h.get(CONTENT_RANGE)?.to_str().ok()?.strip_prefix("bytes ")?;
    let (range, total) = v.split_once('/')?;
    Some((range.split_once('-').and_then(|(a, _)| a.parse().ok()), total.parse().ok()))
}

/// Lets a file be written at several places at once. Otherwise Windows fills everything before each
/// place with zeros first, which can take minutes for large files.
#[cfg(windows)]
pub(crate) fn spread(f: &File) {
    use windows_sys::Win32::System::{Ioctl::FSCTL_SET_SPARSE, IO::DeviceIoControl};
    let mut n = 0;
    // SAFETY: the handle is open and no buffers are passed. Failing, as on USB sticks, only costs speed.
    unsafe {
        DeviceIoControl(
            std::os::windows::io::AsRawHandle::as_raw_handle(f) as _, FSCTL_SET_SPARSE, std::ptr::null(), 0,
            std::ptr::null_mut(), 0, &mut n, std::ptr::null_mut(),
        );
    }
}

#[cfg(unix)]
pub(crate) fn spread(_: &File) {}

#[cfg(unix)]
fn write_at(f: &File, buf: &[u8], at: u64) -> std::io::Result<()> {
    std::os::unix::fs::FileExt::write_all_at(f, buf, at)
}

#[cfg(windows)]
fn write_at(f: &File, mut buf: &[u8], mut at: u64) -> std::io::Result<()> {
    while !buf.is_empty() {
        let n = std::os::windows::fs::FileExt::seek_write(f, buf, at)?;
        if n == 0 {
            return Err(std::io::ErrorKind::WriteZero.into());
        }
        buf = &buf[n..];
        at += n as u64;
    }
    Ok(())
}
