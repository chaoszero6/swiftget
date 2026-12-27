use std::{sync::Arc, time::Duration};
use swiftget_engine::{Error, Manager, Options, Status, Store};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    runtime::Handle,
};

/// Serves an endless trickle, so downloads stay running until they are paused.
async fn trickle() -> String {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/slow.bin", l.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            tokio::spawn(async move {
                let _ = s.read(&mut [0; 4096]).await;
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 1000000\r\n\r\n").await;
                while s.write_all(&[7; 100]).await.is_ok() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            });
        }
    });
    url
}

async fn until(m: &Manager, what: &str, f: impl Fn(&Manager) -> bool) {
    let wait = async {
        while !f(m) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), wait).await.unwrap_or_else(|_| panic!("timed out: {what}"));
}

#[tokio::test(flavor = "multi_thread")]
async fn queues_pauses_and_removes() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(&tmp.path().join("s.db")).unwrap());
    let m = Manager::new(store, Options::default(), 1, Handle::current()).unwrap();
    let out = tmp.path().join("out");
    let url = trickle().await;
    let status = |m: &Manager, id| m.list().unwrap().into_iter().find(|i| i.id == id).unwrap().status;

    let a = m.add(&url, &out).unwrap();
    until(&m, "first download progresses", |m| m.list().unwrap()[0].done > 0).await;
    let b = m.add(&url, &out).unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(status(&m, b), Status::Queued, "only one may run at a time");

    m.pause(a).await;
    assert_eq!(status(&m, a), Status::Paused);
    until(&m, "second download takes the free slot", |m| status(m, b) == Status::Running).await;

    m.start(a).unwrap();
    m.pause(a).await;
    assert_eq!(status(&m, a), Status::Paused, "a queued download can be paused");

    m.remove(a).await.unwrap();
    m.remove(b).await.unwrap();
    assert!(m.list().unwrap().is_empty());
    assert_eq!(std::fs::read_dir(&out).unwrap().count(), 0, "partial files remain");
}

#[tokio::test]
async fn refuses_other_kinds_of_links() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(&tmp.path().join("s.db")).unwrap());
    let m = Manager::new(store, Options::default(), 1, Handle::current()).unwrap();
    for bad in ["file:///etc/passwd", "javascript:alert(1)", "nonsense"] {
        assert!(matches!(m.add(bad, tmp.path()), Err(Error::BadUrl)), "{bad}");
    }
}
