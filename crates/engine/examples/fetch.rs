//! For trying things out. FORMAT picks a video quality and TITLE names it; VIDEO_TOOLS is the folder from docker/fetch-tools.sh.
//! Downloads one address with a sign-in: fetch <url> <folder> <site> <user|-> <password> [proxy host:port ntlm|account]
use std::{path::Path, sync::Arc};
use swiftget_engine::{proxy::{Auth, Mode, Proxy}, Login, Manager, Options, Prefs, Source, Status, Store};

#[tokio::main]
async fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let folder = Path::new(&a[1]);
    let store = Arc::new(Store::open(&folder.join("fetch.db")).unwrap());
    let mut opts = Options { retries: 1, private_dir: folder.join("private"), ..Options::default() };
    if let Some(tools) = std::env::var_os("VIDEO_TOOLS").map(std::path::PathBuf::from) {
        opts.video_tool = tools.join("yt-dlp/yt-dlp");
        opts.ffmpeg_dir = Some(tools.join("ffmpeg/bin"));
        opts.deno = Some(tools.join("deno"));
    }
    let m = Manager::new(store, opts, 1, tokio::runtime::Handle::current()).unwrap();
    m.set_logins(vec![Login { site: a[2].clone(), user: a[3].clone(), password: a[4].clone(), current: a[3] == "-" }]).unwrap();
    let mut proxy = Proxy { mode: Mode::Direct, ..Proxy::default() };
    if let Some(p) = a.get(5) {
        let (host, port) = p.split_once(':').unwrap();
        let auth = if a[6] == "ntlm" { Auth::Ntlm } else { Auth::Account };
        proxy = Proxy { mode: Mode::Http, host: host.into(), port: port.parse().unwrap(), auth, user: a[3].clone(), password: a[4].clone(), bypass: vec![] };
    }
    m.set_prefs(Prefs { proxy, ..m.prefs() }).unwrap();
    let id = m.add_source(Source { url: a[0].clone(), format: std::env::var("FORMAT").ok(), title: std::env::var("TITLE").ok(), ..Source::default() }, folder).unwrap();
    let mut most = 0;
    loop {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let d = m.get(id).unwrap();
        most = most.max(d.done);
        match d.status {
            Status::Done => return println!("{} (size {:?}, most counted {most})", d.path.unwrap(), d.size),
            Status::Failed => return println!("failed: {} (most counted {most})", d.error.unwrap()),
            _ => {}
        }
    }
}
