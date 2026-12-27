//! Talks to the real host program the way a browser does.
use serde_json::{json, Value};
use std::{
    io::{Read, Write},
    process::{Child, Command, Stdio},
    sync::Arc,
    time::Duration,
};
use swiftget_bridge::{server::Bridge, Address};
use swiftget_engine::{Exclusions, Manager, Options, Store};

fn send(c: &mut Child, v: Value) {
    let text = v.to_string();
    let w = c.stdin.as_mut().unwrap();
    w.write_all(&(text.len() as u32).to_ne_bytes()).unwrap();
    w.write_all(text.as_bytes()).unwrap();
}

fn receive(c: &mut Child) -> Value {
    let r = c.stdout.as_mut().unwrap();
    let mut len = [0; 4];
    r.read_exact(&mut len).unwrap();
    let mut text = vec![0; u32::from_ne_bytes(len) as usize];
    r.read_exact(&mut text).unwrap();
    serde_json::from_slice(&text).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn relays_requests_and_pushes_exclusions() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("app.swiftget.desktop");
    std::fs::create_dir_all(&data).unwrap();
    let store = Arc::new(Store::open(&data.join("s.db")).unwrap());
    let runtime = tokio::runtime::Handle::current();
    let manager = Arc::new(Manager::new(store, Options::default(), 1, runtime).unwrap());
    let bridge = Bridge::new(manager.clone(), tmp.path().join("out"));
    let file = data.join("bridge.json");
    tokio::spawn(bridge.clone().serve(file.clone()));
    while !file.exists() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    #[cfg(unix)]
    {
        let mode = std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&file).unwrap().permissions());
        assert_eq!(mode & 0o777, 0o600);
    }

    let work = tokio::task::spawn_blocking({
        let (home, file) = (tmp.path().to_path_buf(), file.clone());
        move || {
            // A wrong token gets no answer at all.
            let address: Address = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
            let mut bad = std::net::TcpStream::connect(("127.0.0.1", address.port)).unwrap();
            bad.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            bad.write_all(b"wrong\n").unwrap();
            assert_eq!(bad.read(&mut [0; 16]).unwrap(), 0);

            let mut c = Command::new(env!("CARGO_BIN_EXE_swiftget-host"))
                .env("XDG_DATA_HOME", &home)
                .env("APPDATA", &home)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            send(&mut c, json!({ "id": 1, "type": "exclusions" }));
            assert_eq!(receive(&mut c)["result"]["video_sites"], json!([]));
            send(&mut c, json!({ "id": 2, "type": "download", "source": { "url": "file:///etc/passwd" } }));
            let refused = receive(&mut c);
            assert_eq!(refused["id"], 2);
            assert!(refused["error"].as_str().unwrap().contains("only http"));
            send(&mut c, json!({ "id": 3, "type": "download", "source": { "url": "http://127.0.0.1:9/a.zip" } }));
            assert!(receive(&mut c)["result"].is_i64());
            c
        }
    });
    let mut child = work.await.unwrap();
    assert_eq!(manager.list().unwrap().len(), 1);
    let ex = Exclusions { video_sites: vec!["example.com".into()], ..Exclusions::default() };
    bridge.set_exclusions(ex).unwrap();
    let pushed = receive(&mut child);
    assert_eq!(pushed["type"], "exclusions");
    assert_eq!(pushed["result"]["video_sites"][0], "example.com");
    drop(child.stdin.take());
    assert!(child.wait().unwrap().success(), "host must stop with the browser");
    manager.pause_all().await;
}
