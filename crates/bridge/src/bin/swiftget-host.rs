//! Started by the browser. Relays between its length-prefixed messages and the app's lines.
use std::{
    io::{BufRead, BufReader, Error, Read, Result, Write},
    net::TcpStream,
    path::PathBuf,
    process::{Command, Stdio},
    time::Duration,
};
use swiftget_bridge::{Address, MAX_MESSAGE};

fn data_dir() -> Option<PathBuf> {
    let var = |k| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    let base = if cfg!(windows) {
        var("APPDATA")
    } else {
        var("XDG_DATA_HOME").or_else(|| Some(var("HOME")?.join(".local/share")))
    };
    Some(base?.join("app.swiftget.desktop"))
}

fn connect() -> Result<TcpStream> {
    let dir = data_dir().ok_or_else(|| Error::other("no home folder"))?;
    let address: Address = serde_json::from_slice(&std::fs::read(dir.join("bridge.json"))?)?;
    let mut sock = TcpStream::connect(("127.0.0.1", address.port))?;
    sock.write_all(format!("{}\n", address.token).as_bytes())?;
    Ok(sock)
}

fn start_app() -> Result<()> {
    let name = if cfg!(windows) { "swiftget-desktop.exe" } else { "swiftget-desktop" };
    let here = std::env::current_exe()?;
    // Copied out of an AppImage, the app is somewhere else.
    let app = match std::fs::read_to_string(here.with_file_name("app-path")) {
        Ok(path) => PathBuf::from(path),
        Err(_) => here.with_file_name(name),
    };
    // Our stdout belongs to the browser, so the app must not inherit it.
    Command::new(app)
        .arg("--hidden")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    Ok(())
}

fn main() -> Result<()> {
    let sock = match connect() {
        Ok(s) => s,
        Err(_) => {
            start_app()?;
            let mut tries = 0;
            loop {
                std::thread::sleep(Duration::from_millis(250));
                match connect() {
                    Ok(s) => break s,
                    Err(e) if tries >= 60 => return Err(e),
                    Err(_) => tries += 1,
                }
            }
        }
    };
    let mut to_app = sock.try_clone()?;
    std::thread::spawn(move || {
        let _ = from_browser(&mut to_app);
        std::process::exit(0); // the browser closed the connection
    });
    let mut out = std::io::stdout().lock();
    for line in BufReader::new(sock).lines() {
        let line = line?;
        out.write_all(&(line.len() as u32).to_ne_bytes())?;
        out.write_all(line.as_bytes())?;
        out.flush()?;
    }
    Ok(())
}

fn from_browser(app: &mut TcpStream) -> Result<()> {
    let mut input = std::io::stdin().lock();
    loop {
        let mut len = [0; 4];
        input.read_exact(&mut len)?;
        let len = u32::from_ne_bytes(len) as usize;
        if len > MAX_MESSAGE {
            return Err(Error::other("message too large"));
        }
        let mut message = vec![0; len];
        input.read_exact(&mut message)?;
        // Re-encoding guarantees one line per message.
        let value: serde_json::Value = serde_json::from_slice(&message)?;
        app.write_all(format!("{value}\n").as_bytes())?;
    }
}
