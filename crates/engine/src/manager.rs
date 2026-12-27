//! Runs downloads in the background, a limited number at a time.
use crate::{
    filename,
    limits::{Bucket, Limits, Quota, Used},
    live::{Connection, Live, State},
    media,
    proxy::Proxy,
    signin::{Login, Session},
    store::Checked,
    queue::{After, Queue, Run},
    Download, Downloader, Error, Extra, Options, Outcome, Result, Source, Status, Store, Video,
};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::{
        atomic::{AtomicUsize, Ordering::Relaxed},
        Arc, Mutex, MutexGuard,
    },
};
use chrono::NaiveDateTime;
use tokio::{runtime::Handle, sync::Notify, task::JoinHandle};
use tokio_util::sync::CancellationToken;

/// One row of the download list.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Item {
    pub id: i64,
    pub url: String,
    pub name: String,
    pub path: Option<String>,
    pub size: Option<u64>,
    /// The size is an estimate until a video is complete.
    pub approximate: bool,
    /// A video page, whose name has no file ending until it is complete.
    pub video: bool,
    pub done: u64,
    pub status: Status,
    pub error: Option<String>,
    /// What each connection has done: start, position and end as fractions of the file.
    pub parts: Vec<[f64; 3]>,
    /// How many connections are receiving data right now.
    pub receiving: usize,
    pub queue: Option<i64>,
    pub speed_limit: Option<u64>,
    pub checked: Option<Checked>,
    pub after: After,
}

/// What the details window shows besides the list row.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Details {
    pub connections: Vec<Connection>,
    /// Unknown until the server has answered.
    pub resumable: Option<bool>,
    pub video: bool,
}

/// Things that happened since the app last asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// Added and started right away, rather than put in a queue.
    Added(i64),
    Done(i64),
    QueueStarted(i64),
    /// Nothing left to do in this queue.
    QueueDone(i64),
}

/// Settings that apply to everything.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Prefs {
    /// Downloads at the same time, not counting queues, which have their own number.
    pub at_once: usize,
    pub connections: usize,
    /// Bytes per second for everything together, used while `limited` is on.
    pub speed_limit: u64,
    pub limited: bool,
    pub quota: Option<Quota>,
    pub proxy: Proxy,
    /// Open a window for each download that starts.
    pub show_window: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            at_once: 3,
            connections: 8,
            speed_limit: 1024 * 1024,
            limited: false,
            quota: None,
            proxy: Proxy::default(),
            show_window: true,
        }
    }
}

struct Job {
    cancel: CancellationToken,
    live: Arc<Live>,
    own: Arc<Bucket>,
    task: JoinHandle<()>,
}

impl Job {
    fn active(&self) -> bool {
        !self.task.is_finished()
    }
}

/// Places for running downloads. The number can change at any time.
#[derive(Default)]
struct Slots {
    max: AtomicUsize,
    used: Mutex<usize>,
    freed: Notify,
}

struct Slot(Arc<Slots>);

impl Slots {
    fn used(&self) -> MutexGuard<'_, usize> {
        self.used.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn resize(&self, max: usize) {
        self.max.store(max.max(1), Relaxed);
        self.freed.notify_waiters();
    }
    async fn take(self: Arc<Self>) -> Slot {
        loop {
            let freed = self.freed.notified();
            {
                let mut used = self.used();
                if *used < self.max.load(Relaxed) {
                    *used += 1;
                    return Slot(self.clone());
                }
            }
            freed.await;
        }
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        *self.0.used() -= 1;
        self.0.freed.notify_one();
    }
}

/// A queue that is running now.
#[derive(Default)]
struct Round {
    /// Each download gets one try per round, so pausing one by hand sticks.
    tried: HashSet<i64>,
    old: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Start {
    /// Waits for a free place among all downloads.
    ByHand,
    /// Its queue already counted it.
    Queued,
    /// Finished before: fetch it again only if the server has a newer version.
    Sync,
}

pub struct Manager {
    store: Arc<Store>,
    downloader: Mutex<Downloader>,
    limits: Arc<Limits>,
    slots: Arc<Slots>,
    jobs: Mutex<HashMap<i64, Job>>,
    prefs: Mutex<Prefs>,
    queues: Mutex<Vec<Queue>>,
    rounds: Mutex<HashMap<i64, Round>>,
    /// Queues that are still being filled and must not finish yet.
    filling: Mutex<HashSet<i64>>,
    events: Arc<Mutex<Vec<Event>>>,
    saved_used: Mutex<Used>,
    /// Sizes from the last lists of qualities, by address and format.
    sizes: Mutex<HashMap<(String, String), u64>>,
    runtime: Handle,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn report(events: &Mutex<Vec<Event>>, event: Event) {
    let mut events = lock(events);
    // Nobody may be listening.
    if events.len() < 1000 {
        events.push(event);
    }
}

fn save_prefs(store: &Store, p: &Prefs) -> Result<()> {
    let mut p = p.clone();
    p.proxy.password = store.vault().seal(&p.proxy.password);
    store.set_setting("prefs", &p)
}

fn save_logins(store: &Store, logins: &[Login]) -> Result<()> {
    let seal = |l: &Login| Login { password: store.vault().seal(&l.password), ..l.clone() };
    store.set_setting("logins", &logins.iter().map(seal).collect::<Vec<_>>())
}

/// The proxy as our own connections use it.
fn reachable(p: &Proxy, runtime: &Handle) -> Result<Proxy> {
    if p.needs_relay() { crate::relay::start(p, runtime) } else { Ok(p.clone()) }
}

impl Manager {
    pub fn new(store: Arc<Store>, opts: Options, at_once: usize, runtime: Handle) -> Result<Self> {
        let first = Prefs { at_once, connections: opts.connections, ..Prefs::default() };
        let mut prefs: Prefs = store.setting("prefs")?.unwrap_or(first);
        prefs.proxy.password = store.vault().open(&prefs.proxy.password).unwrap_or_default();
        let mut logins: Vec<Login> = store.setting("logins")?.unwrap_or_default();
        for l in &mut logins {
            l.password = store.vault().open(&l.password).unwrap_or_default();
        }
        // Also seals what an earlier version saved openly.
        save_prefs(&store, &prefs)?;
        save_logins(&store, &logins)?;
        let proxy = reachable(&prefs.proxy, &runtime)?;
        let opts = Options { proxy, connections: prefs.connections, logins: Arc::new(logins), ..opts };
        let downloader = Downloader::new(store.clone(), opts)?;
        let limits = downloader.limits.clone();
        let used = store.setting("quota_used")?.unwrap_or_default();
        limits.set_used(used);
        let m = Self {
            downloader: Mutex::new(downloader),
            limits,
            slots: Arc::default(),
            jobs: Mutex::default(),
            queues: Mutex::new(store.setting("queues")?.unwrap_or_default()),
            store,
            rounds: Mutex::default(),
            filling: Mutex::default(),
            events: Arc::default(),
            saved_used: Mutex::new(used),
            sizes: Mutex::default(),
            prefs: Mutex::new(prefs),
            runtime,
        };
        m.apply_limits();
        Ok(m)
    }

    fn jobs(&self) -> MutexGuard<'_, HashMap<i64, Job>> {
        lock(&self.jobs)
    }

    fn downloader(&self) -> Downloader {
        lock(&self.downloader).clone()
    }

    pub fn take_events(&self) -> Vec<Event> {
        std::mem::take(&mut lock(&self.events))
    }

    pub fn limits(&self) -> Arc<Limits> {
        self.limits.clone()
    }

    /// The connection settings in use, for other parts of the app that fetch pages.
    pub fn session(&self) -> Session {
        self.downloader().session
    }

    pub fn prefs(&self) -> Prefs {
        lock(&self.prefs).clone()
    }

    /// Limits apply at once; the proxy and number of connections from the next start of a download.
    pub fn set_prefs(&self, mut new: Prefs) -> Result<()> {
        new.at_once = new.at_once.clamp(1, 32);
        new.connections = new.connections.clamp(1, 32);
        let old = self.downloader();
        let same_proxy = new.proxy == self.prefs().proxy;
        if !same_proxy || new.connections != old.opts.connections {
            let proxy = if same_proxy { old.opts.proxy.clone() } else { reachable(&new.proxy, &self.runtime)? };
            let opts = Options { proxy, connections: new.connections, ..old.opts.clone() };
            *lock(&self.downloader) = old.with_options(opts)?;
        }
        save_prefs(&self.store, &new)?;
        *lock(&self.prefs) = new;
        self.apply_limits();
        Ok(())
    }

    /// Saved sign-ins for servers.
    pub fn logins(&self) -> Vec<Login> {
        self.downloader().opts.logins.to_vec()
    }

    pub fn set_logins(&self, new: Vec<Login>) -> Result<()> {
        save_logins(&self.store, &new)?;
        let old = self.downloader();
        *lock(&self.downloader) = old.with_options(Options { logins: Arc::new(new), ..old.opts.clone() })?;
        Ok(())
    }

    pub fn set_checked(&self, id: i64, checked: Checked) -> Result<()> {
        let extra = self.store.get(id)?.extra;
        self.store.set_extra(id, &Extra { checked: Some(checked), ..extra })
    }

    fn apply_limits(&self) {
        let p = self.prefs();
        self.limits.speed.set(p.limited.then_some(p.speed_limit));
        self.limits.set_quota(p.quota);
        self.slots.resize(p.at_once);
    }

    /// Changes what the user chose for one download, also while it runs.
    pub fn set_extra(&self, id: i64, new: Extra) -> Result<()> {
        let Extra { replace, estimate, checked, .. } = self.store.get(id)?.extra;
        self.store.set_extra(id, &Extra { replace, estimate, checked, ..new.clone() })?;
        if let Some(j) = self.jobs().get(&id) {
            j.own.set(new.speed_limit);
        }
        Ok(())
    }

    pub fn queues(&self) -> Vec<Queue> {
        lock(&self.queues).clone()
    }

    /// Adds a queue (id 0) or changes one. Returns its id.
    pub fn save_queue(&self, mut q: Queue, now: NaiveDateTime) -> Result<i64> {
        let mut queues = lock(&self.queues);
        q.at_once = q.at_once.clamp(1, 32);
        // A slot that is open right now starts at once; a bare start time waits for its next turn.
        q.last = q.stop.is_none().then_some(now);
        match queues.iter_mut().find(|o| o.id == q.id && q.id != 0) {
            Some(old) => {
                q.run = old.run.take();
                let same = |a: &Queue, b: &Queue| {
                    (a.when, a.date, &a.days, &a.start, &a.stop, a.every_hours)
                        == (b.when, b.date, &b.days, &b.start, &b.stop, b.every_hours)
                };
                if same(old, &q) {
                    q.last = old.last;
                }
                *old = q.clone();
            }
            None => {
                q.id = queues.iter().map(|q| q.id).max().unwrap_or(0) + 1;
                q.run = None;
                queues.push(q.clone());
            }
        }
        self.store.set_setting("queues", &*queues)?;
        Ok(q.id)
    }

    /// Its downloads stay in the list, without a queue.
    pub fn delete_queue(&self, id: i64) -> Result<()> {
        self.stop_queue(id)?;
        for d in self.store.list()?.into_iter().filter(|d| d.extra.queue == Some(id)) {
            self.store.set_extra(d.id, &Extra { queue: None, ..d.extra })?;
        }
        let mut queues = lock(&self.queues);
        queues.retain(|q| q.id != id);
        self.store.set_setting("queues", &*queues)
    }

    pub fn start_queue(&self, id: i64) -> Result<()> {
        let mut queues = lock(&self.queues);
        if let Some(q) = queues.iter_mut().find(|q| q.id == id && q.run.is_none()) {
            self.begin(q, None);
        }
        self.store.set_setting("queues", &*queues)
    }

    pub fn stop_queue(&self, id: i64) -> Result<()> {
        let mut queues = lock(&self.queues);
        if let Some(q) = queues.iter_mut().find(|q| q.id == id) {
            self.halt(q);
        }
        self.store.set_setting("queues", &*queues)
    }

    /// While on, a running queue waits for more downloads instead of finishing.
    pub fn fill_queue(&self, id: i64, on: bool) {
        let mut filling = lock(&self.filling);
        if on {
            filling.insert(id);
        } else {
            filling.remove(&id);
        }
    }

    fn begin(&self, q: &mut Queue, until: Option<NaiveDateTime>) {
        q.run = Some(Run { until });
        lock(&self.rounds).insert(q.id, Round::default());
        report(&self.events, Event::QueueStarted(q.id));
    }

    fn halt(&self, q: &mut Queue) {
        q.run = None;
        let round = lock(&self.rounds).remove(&q.id).unwrap_or_default();
        let jobs = self.jobs();
        round.tried.iter().filter_map(|id| jobs.get(id)).for_each(|j| j.cancel.cancel());
    }

    /// Runs the schedule. Call about once a second with the local time.
    pub fn tick(&self, now: NaiveDateTime) -> Result<()> {
        let used = self.limits.used();
        if std::mem::replace(&mut *lock(&self.saved_used), used) != used {
            self.store.set_setting("quota_used", &used)?;
        }
        let mut queues = lock(&self.queues);
        let before = queues.clone();
        for q in queues.iter_mut() {
            if q.run.as_ref().is_some_and(|r| r.until.is_some_and(|t| now >= t)) {
                self.halt(q);
            }
            if q.run.is_none() {
                if let Some((from, until)) = q.due(now).filter(|(from, _)| q.last.is_none_or(|l| l < *from)) {
                    q.last = Some(from);
                    self.begin(q, until);
                }
            }
            if q.run.is_some() && !self.advance(q)? {
                q.run = None;
                lock(&self.rounds).remove(&q.id);
                report(&self.events, Event::QueueDone(q.id));
            }
        }
        if *queues != before {
            self.store.set_setting("queues", &*queues)?;
        }
        Ok(())
    }

    /// Starts what fits. Returns whether the queue still has something to do.
    fn advance(&self, q: &Queue) -> Result<bool> {
        let mut rounds = lock(&self.rounds);
        let round = rounds.entry(q.id).or_default();
        let running = |id| self.jobs().get(&id).is_some_and(Job::active);
        let mine: Vec<Download> =
            self.store.list()?.into_iter().filter(|d| d.extra.queue == Some(q.id)).collect();
        let mut active = mine.iter().filter(|d| running(d.id)).count();
        for d in &mine {
            if active >= q.at_once {
                break;
            }
            let start = match d.status {
                Status::Done if q.sync && d.source.format.is_none() => Start::Sync,
                Status::Done => continue,
                _ => Start::Queued,
            };
            if running(d.id) || !round.tried.insert(d.id) {
                continue;
            }
            self.start_as(d.id, start)?;
            active += 1;
        }
        // The first look never ends a round, so whoever fills the queue has time to say so.
        let more = active > 0 || !std::mem::replace(&mut round.old, true) || lock(&self.filling).contains(&q.id);
        Ok(more)
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    pub fn add(&self, url: &str, dir: &Path) -> Result<i64> {
        self.add_source(Source { url: url.into(), ..Source::default() }, dir)
    }

    pub async fn is_page(&self, source: &Source) -> Result<bool> {
        self.downloader().is_page(source).await
    }

    /// The qualities a web page or stream offers.
    pub async fn video(&self, source: &Source) -> Result<Video> {
        check_url(&source.url, &["http", "https"])?;
        let dl = self.downloader();
        let video = media::inspect(&dl.opts, &dl.client, source).await?;
        let mut sizes = lock(&self.sizes);
        if sizes.len() > 1000 {
            sizes.clear();
        }
        for c in &video.choices {
            if let Some(size) = c.size {
                sizes.insert((source.url.clone(), c.format.clone()), size);
            }
        }
        Ok(video)
    }

    pub fn add_source(&self, source: Source, dir: &Path) -> Result<i64> {
        let id = self.insert(source, dir)?;
        self.start(id)?;
        report(&self.events, Event::Added(id));
        Ok(id)
    }

    /// Adds without starting. The queue, if any, starts it when its time comes.
    pub fn add_later(&self, source: Source, dir: &Path, queue: Option<i64>) -> Result<i64> {
        let id = self.insert(source, dir)?;
        self.store.set_status(id, Status::Paused, None)?;
        self.store.set_extra(id, &Extra { queue, ..self.store.get(id)?.extra })?;
        Ok(id)
    }

    fn insert(&self, mut source: Source, dir: &Path) -> Result<i64> {
        let schemes: &[&str] =
            if source.format.is_some() { &["http", "https"] } else { &["http", "https", "ftp"] };
        let estimate = source.format.clone().and_then(|f| lock(&self.sizes).get(&(source.url.clone(), f)).copied());
        source.url = check_url(&source.url, schemes)?;
        let id = self.store.add_source(&source, dir)?;
        if let Some(bytes) = estimate {
            self.store.set_estimate(id, bytes)?;
        }
        Ok(id)
    }

    /// Starts, resumes or retries. Does nothing if it is already running or finished.
    pub fn start(&self, id: i64) -> Result<()> {
        self.start_as(id, Start::ByHand)
    }

    fn start_as(&self, id: i64, how: Start) -> Result<()> {
        let mut jobs = self.jobs();
        let d = self.store.get(id)?;
        if jobs.get(&id).is_some_and(Job::active) || (d.status == Status::Done && how != Start::Sync) {
            return Ok(());
        }
        let live = Arc::new(Live::default());
        if how != Start::Sync {
            self.store.set_status(id, Status::Queued, None)?;
            live.set_done(self.saved_bytes(id)?);
        }
        let own = Arc::new(Bucket::default());
        own.set(d.extra.speed_limit);
        let cancel = CancellationToken::new();
        let dl = self.downloader().tracked(live.clone(), own.clone());
        let (slots, store, stop, events) =
            (self.slots.clone(), self.store.clone(), cancel.clone(), self.events.clone());
        let task = self.runtime.spawn(async move {
            let _slot = match how {
                Start::ByHand => tokio::select! {
                    _ = stop.cancelled() => {
                        let _ = store.set_status(id, Status::Paused, None);
                        return;
                    }
                    slot = slots.take() => Some(slot),
                },
                Start::Queued => None,
                Start::Sync => {
                    let newer = tokio::select! {
                        _ = stop.cancelled() => return,
                        r = dl.outdated(&d) => r.unwrap_or(false),
                    };
                    // The finished file stays until the new one is complete.
                    let ready = newer
                        && store.set_extra(id, &Extra { replace: true, ..d.extra }).is_ok()
                        && store.save_segments(id, &[]).is_ok();
                    if !ready {
                        return;
                    }
                    None
                }
            };
            // Failures are recorded in the store, where the list shows them.
            if let Ok(Outcome::Done(_)) = dl.run(id, stop).await {
                report(&events, Event::Done(id));
            }
        });
        jobs.insert(id, Job { cancel, live, own, task });
        Ok(())
    }

    /// Stops a download and waits until its progress is saved.
    pub async fn pause(&self, id: i64) {
        let job = self.jobs().remove(&id);
        if let Some(job) = job {
            job.cancel.cancel();
            let _ = job.task.await;
        }
    }

    pub async fn pause_all(&self) {
        let jobs: Vec<Job> = self.jobs().drain().map(|(_, j)| j).collect();
        jobs.iter().for_each(|j| j.cancel.cancel());
        for job in jobs {
            let _ = job.task.await;
        }
    }

    /// Takes a download off the list and drops its partial data. Finished files are kept.
    pub async fn remove(&self, id: i64) -> Result<()> {
        self.pause(id).await;
        let d = self.store.get(id)?;
        if d.source.format.is_some() && d.status != Status::Done {
            media::discard(&d);
        }
        if let (Some(target), true) = (&d.target, d.status != Status::Done) {
            match std::fs::remove_file(filename::part_path(target)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
        }
        self.store.remove(id)
    }

    pub fn details(&self, id: i64) -> Result<Details> {
        let d = self.store.get(id)?;
        let live = self.jobs().get(&id).map(|j| j.live.clone());
        let video = d.source.format.is_some();
        let known = live.as_ref().and_then(|l| l.resumable());
        let saved = || (video || !self.store.segments(id).ok()?.is_empty()).then_some(true);
        Ok(Details {
            connections: match (&live, d.status) {
                (Some(l), Status::Running) => l.connections(),
                _ => Vec::new(),
            },
            resumable: known.or_else(saved),
            video,
        })
    }

    fn saved_bytes(&self, id: i64) -> Result<u64> {
        Ok(self.store.segments(id)?.iter().map(|s| s.pos - s.start).sum())
    }

    pub fn list(&self) -> Result<Vec<Item>> {
        self.store.list()?.into_iter().map(|d| self.item(d)).collect()
    }

    pub fn get(&self, id: i64) -> Result<Item> {
        self.item(self.store.get(id)?)
    }

    fn item(&self, d: Download) -> Result<Item> {
        let live = self.jobs().get(&d.id).map(|j| j.live.clone());
        let receiving = match (&live, d.status) {
            (Some(l), Status::Running) => {
                l.connections().iter().filter(|c| c.state == State::Receiving).count()
            }
            _ => 0,
        };
        let expected = live.as_ref().and_then(|l| l.total()).or(d.extra.estimate);
        let now = live.as_ref().filter(|_| d.status == Status::Running).and_then(|l| l.segments());
        let live = live.map(|l| l.done());
        let done = match (d.status, d.size, live) {
            (Status::Done, Some(size), _) => size,
            (_, _, Some(n)) => n,
            _ => self.saved_bytes(d.id)?,
        };
        let parts = match d.size.or(expected) {
            Some(size) if size > 0 && d.status != Status::Done => {
                let part = |n: u64| (n as f64 / size as f64).min(1.0);
                let segments = now.map_or_else(|| self.store.segments(d.id), Ok)?;
                segments.iter().map(|s| [part(s.start), part(s.pos), part(s.end)]).collect()
            }
            _ => Vec::new(),
        };
        let name = match d.target.as_ref().and_then(|t| t.file_name()) {
            Some(n) => n.to_string_lossy().into_owned(),
            None if d.source.title.is_some() => d.source.title.clone().unwrap_or_default(),
            None => reqwest::Url::parse(&d.url).map(|u| filename::from_response(None, &u)).unwrap_or_default(),
        };
        Ok(Item {
            id: d.id,
            url: d.url,
            name,
            path: d.target.map(|t| t.to_string_lossy().into_owned()),
            size: d.size.or(expected),
            video: d.source.format.is_some(),
            approximate: d.size.is_none() && expected.is_some() && d.source.format.is_some(),
            done,
            status: d.status,
            error: d.error,
            parts,
            receiving,
            queue: d.extra.queue,
            speed_limit: d.extra.speed_limit,
            checked: d.extra.checked,
            after: d.extra.after,
        })
    }
}

fn check_url(url: &str, schemes: &[&str]) -> Result<String> {
    let url = reqwest::Url::parse(url.trim()).map_err(|_| Error::BadUrl)?;
    if !schemes.contains(&url.scheme()) || url.host_str().is_none() {
        return Err(Error::BadUrl);
    }
    Ok(url.into())
}
