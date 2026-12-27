use std::{
    net::{IpAddr, Ipv4Addr},
    path::Path,
    sync::{Arc, Mutex},
};
use swiftget_share::{
    client::{pair, send},
    server::{Incoming, Server},
    Code, Error,
};

const HOME: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
type Got = Arc<Mutex<Vec<Incoming>>>;

async fn start(dir: &Path) -> (Arc<Server>, Got) {
    let got = Got::default();
    let list = got.clone();
    let handler = Box::new(move |i: Incoming| {
        list.lock().unwrap().push(i);
        Box::pin(async { Ok(()) }) as _
    });
    let server = Server::open(dir.join("share.json"), "Desk PC", handler).unwrap();
    let listener = server.bind(HOME).await.unwrap();
    tokio::spawn(server.clone().serve(listener));
    (server, got)
}

fn refused(e: Error, word: &str) {
    assert!(matches!(&e, Error::Refused(m) if m.contains(word)), "{e:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_paired_phone_can_send_and_be_removed() {
    let tmp = tempfile::tempdir().unwrap();
    let (server, got) = start(tmp.path()).await;
    let code = Code::parse(&server.new_code(vec![HOME]).unwrap().to_text()).unwrap();
    assert_eq!(code.name, "Desk PC");
    let mut pc = pair(&code, "My phone").await.unwrap();
    send(&mut pc, "https://example.com/a.zip", false).await.unwrap();
    send(&mut pc, "https://example.com/", true).await.unwrap();
    {
        let got = got.lock().unwrap();
        assert_eq!(got[0], Incoming { device: "My phone".into(), url: "https://example.com/a.zip".into(), open: false });
        assert!(got[1].open);
    }
    let saved = std::fs::read_to_string(tmp.path().join("share.json")).unwrap();
    assert!(!saved.contains(&pc.token), "the token itself must not be stored");

    server.remove_device(&server.devices()[0].id).unwrap();
    refused(send(&mut pc, "https://example.com/b", false).await.unwrap_err(), "not paired");
    assert_eq!(got.lock().unwrap().len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn codes_work_once_and_strangers_are_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let (server, got) = start(tmp.path()).await;
    let old = server.new_code(vec![HOME]).unwrap();
    let code = server.new_code(vec![HOME]).unwrap();
    refused(pair(&old, "x").await.unwrap_err(), "expired");
    let pc = pair(&code, "first").await.unwrap();
    refused(pair(&code, "second").await.unwrap_err(), "expired");
    assert_eq!(server.devices().len(), 1);

    let mut stranger = pc.clone();
    stranger.token = "0".repeat(64);
    refused(send(&mut stranger, "https://example.com/", false).await.unwrap_err(), "not paired");
    assert!(got.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_phone_refuses_an_impostor_pc() {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (_real, _) = start(a.path()).await;
    let (impostor, _) = start(b.path()).await;
    let mut code = impostor.new_code(vec![HOME]).unwrap();
    code.fingerprint = _real.new_code(vec![HOME]).unwrap().fingerprint;
    assert!(matches!(pair(&code, "x").await, Err(Error::Unreachable)));
    assert!(impostor.devices().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn only_web_links_are_accepted_and_pairing_survives_a_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let (server, _) = start(tmp.path()).await;
    let mut pc = pair(&server.new_code(vec![HOME]).unwrap(), "p").await.unwrap();
    for (url, open) in [("file:///etc/passwd", true), ("javascript:alert(1)", true), ("ftp://x/a", true), ("smb://x", false)] {
        refused(send(&mut pc, url, open).await.unwrap_err(), "kind of link");
    }
    // A second server from the same file has a new port, as after a restart with the old one taken.
    let (again, got) = start(tmp.path()).await;
    pc.port = again.new_code(vec![HOME]).unwrap().port;
    send(&mut pc, "ftp://example.com/a", false).await.unwrap();
    assert_eq!(got.lock().unwrap().len(), 1);
}

#[test]
fn damaged_codes_are_refused() {
    for bad in ["", "https://example.com", "swiftget:pair?n=x", "swiftget:pair?a=1.2.3.4&p=1&f=zz&s=zz"] {
        assert!(Code::parse(bad).is_err(), "{bad}");
    }
}
