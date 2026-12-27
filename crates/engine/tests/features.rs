//! Speed limits, proxies and queues.
mod common;

use chrono::NaiveDateTime;
use common::{proxy, site};
use std::{
    path::Path,
    sync::{atomic::Ordering::SeqCst, Arc},
    time::{Duration, Instant},
};
use swiftget_engine::{proxy::Mode, Event, Extra, Manager, Options, Prefs, Proxy, Queue, Quota, Source, Status, Store, When};
use tokio::runtime::Handle;

fn manager(dir: &Path) -> Manager {
    let store = Arc::new(Store::open(&dir.join("s.db")).unwrap());
    let opts = Options { min_split: 64 * 1024, retry_delay: Duration::from_millis(5), retries: 1, ..Options::default() };
    Manager::new(store, opts, 3, Handle::current()).unwrap()
}

fn data(n: usize) -> Vec<u8> {
    (0..n as u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect()
}

fn at(text: &str) -> NaiveDateTime {
    NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M").unwrap()
}

async fn until(what: &str, f: impl Fn() -> bool) {
    let wait = async {
        while !f() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(15), wait).await.unwrap_or_else(|_| panic!("timed out: {what}"));
}

fn status(m: &Manager, id: i64) -> Status {
    m.get(id).unwrap().status
}

fn source(url: &str) -> Source {
    Source { url: url.into(), ..Source::default() }
}

#[tokio::test(flavor = "multi_thread")]
async fn keeps_to_the_speed_limits_and_lets_them_change() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manager(tmp.path());
    let s = site(data(2_000_000)).await;
    let limit = |n, on| m.set_prefs(Prefs { speed_limit: n, limited: on, ..m.prefs() }).unwrap();
    limit(1_000_000, true);
    let begin = Instant::now();
    let a = m.add(&format!("{}/a", s.url), tmp.path()).unwrap();
    let b = m.add(&format!("{}/b", s.url), tmp.path()).unwrap();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let so_far = m.get(a).unwrap().done + m.get(b).unwrap().done;
    let secs = begin.elapsed().as_secs_f64();
    // Both together, with room for one small piece per connection.
    assert!((so_far as f64) < 1_000_000.0 * secs + 250_000.0, "{so_far} bytes in {secs} s");
    assert!(so_far > 700_000, "{so_far} is too slow");
    limit(1_000_000, false);
    until("full speed once the limit is off", || status(&m, a) == Status::Done && status(&m, b) == Status::Done).await;
    assert!(begin.elapsed() < Duration::from_secs(3), "the limit was still on");
    assert_eq!(std::fs::read(tmp.path().join("a")).unwrap(), data(2_000_000));

    // One download's own limit, set while it is paused.
    let c = m.add_later(source(&format!("{}/c", s.url)), tmp.path(), None).unwrap();
    m.set_extra(c, Extra { speed_limit: Some(500_000), ..Extra::default() }).unwrap();
    m.start(c).unwrap();
    tokio::time::sleep(Duration::from_millis(1000)).await;
    assert_eq!(status(&m, c), Status::Running);
    m.set_extra(c, Extra::default()).unwrap();
    until("limit removed while running", || status(&m, c) == Status::Done).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn waits_when_the_allowance_is_used_up() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manager(tmp.path());
    let s = site(data(3_000_000)).await;
    m.set_prefs(Prefs { quota: Some(Quota { megabytes: 1, hours: 1 }), ..m.prefs() }).unwrap();
    let a = m.add(&format!("{}/a", s.url), tmp.path()).unwrap();
    until("the allowance runs out", || m.limits().quota_wait().is_some()).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let done = m.get(a).unwrap().done;
    assert_eq!(status(&m, a), Status::Running);
    assert!(done < 2_500_000, "{done}");
    // It is remembered across a restart.
    m.tick(at("2026-12-25 12:00")).unwrap();
    m.pause_all().await;
    drop(m);
    let m = manager(tmp.path());
    assert!(m.limits().quota_wait().is_some());
    m.start(a).unwrap();
    m.set_prefs(Prefs { quota: None, ..m.prefs() }).unwrap();
    until("goes on without a limit", || status(&m, a) == Status::Done).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn downloads_through_proxies() {
    let s = site(data(500_000)).await;
    for mode in [Mode::Http, Mode::Socks] {
        let tmp = tempfile::tempdir().unwrap();
        let m = manager(tmp.path());
        let (p, visits) = proxy(mode).await;
        m.set_prefs(Prefs { proxy: p.clone(), ..m.prefs() }).unwrap();
        let a = m.add(&format!("{}/a", s.url), tmp.path()).unwrap();
        until("through the proxy", || status(&m, a) == Status::Done).await;
        assert!(visits.load(SeqCst) > 0, "{mode:?} was not used");
        assert_eq!(std::fs::read(tmp.path().join("a")).unwrap(), data(500_000));

        let before = visits.load(SeqCst);
        m.set_prefs(Prefs { proxy: Proxy { bypass: vec!["127.0.0.1".into()], ..p.clone() }, ..m.prefs() }).unwrap();
        let b = m.add(&format!("{}/b", s.url), tmp.path()).unwrap();
        until("a site on the exception list", || status(&m, b) == Status::Done).await;
        assert_eq!(visits.load(SeqCst), before);

        // A broken proxy must never mean connecting without it.
        let asked = s.requests.lock().unwrap().len();
        m.set_prefs(Prefs { proxy: Proxy { password: "wrong".into(), ..p.clone() }, ..m.prefs() }).unwrap();
        let c = m.add(&format!("{}/c", s.url), tmp.path()).unwrap();
        until("a wrong password", || status(&m, c) == Status::Failed).await;
        assert_eq!(s.requests.lock().unwrap().len(), asked, "{mode:?} was bypassed");
        assert!(m.set_prefs(Prefs { proxy: Proxy { port: 0, ..p }, ..m.prefs() }).is_err());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_queue_follows_its_schedule() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manager(tmp.path());
    let s = site(data(400_000)).await;
    let q = Queue {
        name: "Night".into(), at_once: 1, when: When::Days, days: vec![4], start: "23:00".into(),
        stop: Some("06:00".into()), ..Queue::default()
    };
    let q = m.save_queue(q, at("2026-12-25 20:00")).unwrap();
    let ids: Vec<i64> = ["a", "b"]
        .map(|n| m.add_later(source(&format!("{}/{n}", s.url)), tmp.path(), Some(q)).unwrap())
        .to_vec();
    m.set_prefs(Prefs { limited: true, speed_limit: 100_000, ..m.prefs() }).unwrap();
    m.tick(at("2026-12-25 22:59")).unwrap();
    assert!(ids.iter().all(|i| status(&m, *i) == Status::Paused), "started early");

    m.tick(at("2026-12-25 23:00")).unwrap();
    assert_eq!(m.take_events(), [Event::QueueStarted(q)]);
    m.tick(at("2026-12-25 23:01")).unwrap();
    until("the first one runs", || m.get(ids[0]).unwrap().done > 0).await;
    assert_eq!(status(&m, ids[1]), Status::Paused, "only one at a time");

    m.tick(at("2026-12-26 06:00")).unwrap();
    until("stops on time", || status(&m, ids[0]) == Status::Paused).await;
    assert!(m.queues()[0].run.is_none());

    // The next slot finishes the work, and carries on after the app was restarted.
    m.set_prefs(Prefs { limited: false, ..m.prefs() }).unwrap();
    m.tick(at("2027-01-01 23:00")).unwrap();
    m.pause_all().await;
    drop(m);
    let m = manager(tmp.path());
    until("both finish", || {
        m.tick(at("2027-01-01 23:05")).unwrap();
        ids.iter().all(|i| status(&m, *i) == Status::Done) && m.queues()[0].run.is_none()
    })
    .await;
    assert_eq!(m.take_events().last(), Some(&Event::QueueDone(q)));
    m.tick(at("2027-01-01 23:10")).unwrap();
    assert!(m.queues()[0].run.is_none(), "ran twice in one slot");
}

#[tokio::test(flavor = "multi_thread")]
async fn sync_replaces_changed_files_only() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manager(tmp.path());
    let s = site(data(300_000)).await;
    let now = at("2026-12-25 12:00");
    let q = m.save_queue(Queue { name: "Sync".into(), at_once: 2, sync: true, ..Queue::default() }, now).unwrap();
    let a = m.add_later(source(&format!("{}/a.bin", s.url)), tmp.path(), Some(q)).unwrap();
    let round = || async {
        m.start_queue(q).unwrap();
        until("a round ends", || {
            m.tick(now).unwrap();
            m.queues()[0].run.is_none()
        })
        .await;
        assert_eq!(status(&m, a), Status::Done);
        m.take_events().contains(&Event::Done(a))
    };
    assert!(round().await, "first download");
    assert!(!round().await, "nothing changed");
    *s.file.lock().unwrap() = (data(350_000), "\"2\"".into());
    assert!(round().await, "newer version");
    assert_eq!(std::fs::read(tmp.path().join("a.bin")).unwrap(), data(350_000));
    let names: Vec<_> = std::fs::read_dir(tmp.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(names.iter().filter(|n| n.to_string_lossy().starts_with('a')).count(), 1, "{names:?}");
    assert!(!round().await, "up to date again");
}

#[tokio::test(flavor = "multi_thread")]
async fn sends_and_then_forgets_a_sign_in() {
    let tmp = tempfile::tempdir().unwrap();
    let m = manager(tmp.path());
    let s = site(data(1000)).await;
    let src = Source { login: Some(("me".into(), "pw".into())), ..source(&format!("{}/locked", s.url)) };
    let a = m.add_source(src.clone(), tmp.path()).unwrap();
    until("done", || status(&m, a) == Status::Done).await;
    let open = site(data(1000)).await;
    // A server that does not ask never sees the password.
    let b = m.add_source(Source { url: format!("{}/open", open.url), ..src }, tmp.path()).unwrap();
    until("done", || status(&m, b) == Status::Done).await;
    assert!(!open.requests.lock().unwrap().iter().any(|r| r.contains("Basic")));
    assert_eq!(m.store().get(a).unwrap().source.login, None);
}
