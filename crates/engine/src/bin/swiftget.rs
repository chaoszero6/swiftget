//! Command-line downloader: `swiftget <state.db> <url> <folder> [connections]`. Repeating a command resumes it.
use std::{path::Path, sync::Arc, time::Duration};
use swiftget_engine::{Downloader, Options, Outcome, Status, Store};
use tokio_util::sync::CancellationToken;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (db, url, dir, connections) = match args.as_slice() {
        [db, url, dir] => (db, url, dir, Options::default().connections),
        [db, url, dir, n] => (db, url, dir, n.parse()?),
        _ => return Err("usage: swiftget <state.db> <url> <folder> [connections]".into()),
    };
    let store = Arc::new(Store::open(Path::new(db))?);
    let old = store
        .list()?
        .into_iter()
        .find(|d| d.url == *url && d.dir == Path::new(dir) && d.status != Status::Done);
    let id = match old {
        Some(d) => d.id,
        None => store.add(url, Path::new(dir))?,
    };
    let opts = Options { connections, save_every: Duration::from_millis(250), ..Options::default() };
    match Downloader::new(store, opts)?.run(id, CancellationToken::new()).await? {
        Outcome::Done(path) => println!("{}", path.display()),
        Outcome::Paused => println!("paused"),
    }
    Ok(())
}
