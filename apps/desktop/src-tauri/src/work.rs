//! The once-a-moment work: schedule, download windows, and what happens when things finish.
use crate::{desk::{self, Desk, Update}, grabs::Grabs, phones::Phones, show_window, text, Res};
use std::{
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};
use swiftget_engine::{After, Event, Manager};
use tauri::{AppHandle, Manager as _, State, WebviewUrl, WebviewWindowBuilder};

/// Time to change one's mind.
const COUNTDOWN: Duration = Duration::from_secs(60);

/// Quitting or shutting down that is about to happen.
#[derive(Default)]
pub struct Ending(Mutex<Option<(After, Instant)>>);

impl Ending {
    fn lock(&self) -> MutexGuard<'_, Option<(After, Instant)>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[derive(serde::Serialize)]
pub struct Pulse {
    /// Seconds until the data allowance is back.
    quota_wait: Option<u64>,
    ending: Option<(After, u64)>,
    /// A link that was just copied; handed out once.
    copied: Option<String>,
    update: Option<Update>,
    scanning: bool,
}

#[tauri::command]
pub fn pulse(m: State<Arc<Manager>>, e: State<Ending>, d: State<Desk>) -> Pulse {
    let left = |at: Instant| at.saturating_duration_since(Instant::now()).as_secs();
    Pulse {
        quota_wait: m.limits().quota_wait().map(|w| w.as_secs()),
        ending: e.lock().map(|(what, at)| (what, left(at))),
        copied: d.take_copied(),
        update: d.update(),
        scanning: d.scans.load(std::sync::atomic::Ordering::Relaxed) > 0,
    }
}

#[tauri::command]
pub fn cancel_ending(e: State<Ending>) {
    *e.lock() = None;
}

/// Opens the window of one download, or brings it forward.
// Not a plain function: on Windows, making a window from one of those hangs the app.
#[tauri::command]
pub async fn show_download(app: AppHandle, id: i64) -> Res<()> {
    open(&app, id)
}

fn open(app: &AppHandle, id: i64) -> Res<()> {
    let label = format!("download-{id}");
    if let Some(w) = app.get_webview_window(&label) {
        let _ = w.unminimize();
        return w.set_focus().map_err(text);
    }
    let name = app.state::<Arc<Manager>>().get(id).map_err(text)?.name;
    WebviewWindowBuilder::new(app, label, WebviewUrl::default())
        .title(name)
        .inner_size(560.0, 500.0)
        .min_inner_size(440.0, 270.0)
        .center()
        .build()
        .map(|_| ())
        .map_err(text)
}

pub fn run(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_millis(500));
        loop {
            tick.tick().await;
            let m = app.state::<Arc<Manager>>().inner().clone();
            if let Err(e) = m.tick(chrono::Local::now().naive_local()) {
                eprintln!("schedule: {e}");
            }
            let events = m.take_events();
            let added: Vec<i64> =
                events.iter().filter_map(|e| if let Event::Added(id) = e { Some(*id) } else { None }).collect();
            // "Download all links" would otherwise cover the screen.
            if m.prefs().show_window && added.len() <= 3 {
                added.iter().for_each(|id| drop(open(&app, *id)));
            }
            for event in events {
                let after = match event {
                    Event::Added(_) => After::Nothing,
                    Event::Done(id) => {
                        desk::scan(&app, id);
                        m.store().get(id).map(|d| d.extra.after).unwrap_or_default()
                    }
                    Event::QueueStarted(q) => {
                        app.state::<Grabs>().feed(&app, q);
                        After::Nothing
                    }
                    Event::QueueDone(q) => {
                        m.queues().into_iter().find(|o| o.id == q).map(|o| o.after).unwrap_or_default()
                    }
                };
                if after != After::Nothing {
                    *app.state::<Ending>().lock() = Some((after, Instant::now() + COUNTDOWN));
                    show_window(&app);
                }
            }
            finish(&app, &m).await;
        }
    });
}

async fn finish(app: &AppHandle, m: &Manager) {
    if app.state::<Desk>().scans.load(std::sync::atomic::Ordering::Relaxed) > 0 {
        return;
    }
    let what = {
        let ending = app.state::<Ending>();
        let mut slot = ending.lock();
        match *slot {
            Some((what, at)) if at <= Instant::now() => {
                *slot = None;
                what
            }
            _ => return,
        }
    };
    m.pause_all().await;
    if what == After::Shutdown {
        let mut c = if cfg!(windows) {
            let mut c = std::process::Command::new("shutdown");
            c.args(["/s", "/t", "0"]);
            c
        } else {
            let mut c = std::process::Command::new("systemctl");
            c.arg("poweroff");
            c
        };
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000);
        if !c.status().is_ok_and(|s| s.success()) {
            app.state::<Phones>().say("The computer could not be turned off".into());
            return;
        }
    }
    app.exit(0);
}
