//! Site grabber projects.
use crate::{text, Res};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::{Arc, Mutex, MutexGuard},
};
use swiftget_engine::{Manager, Source};
use swiftget_grabber::{Found, Grab, Progress, Project};
use tauri::{AppHandle, Manager as _, State};
use tauri_plugin_opener::OpenerExt;
use tokio_util::sync::CancellationToken;

type Running = (Arc<Grab>, CancellationToken);

#[derive(Default)]
pub struct Grabs(Mutex<HashMap<i64, Running>>);

fn load(m: &Manager) -> Res<Vec<Project>> {
    let mut all: Vec<Project> = m.store().setting("projects").map_err(text)?.unwrap_or_default();
    for p in &mut all {
        p.password = m.store().vault().open(&p.password).unwrap_or_default();
    }
    Ok(all)
}

fn store(m: &Manager, mut all: Vec<Project>) -> Res<()> {
    for p in &mut all {
        p.password = m.store().vault().seal(&p.password);
    }
    m.store().set_setting("projects", &all).map_err(text)
}

/// Seals passwords that an earlier version saved openly.
pub fn seal(m: &Manager) -> Res<()> {
    store(m, load(m)?)
}

fn find(m: &Manager, id: i64) -> Res<Project> {
    load(m)?.into_iter().find(|p| p.id == id).ok_or_else(|| "This project was deleted".into())
}

fn source(p: &Project, f: Found) -> Source {
    Source { login: p.login(&f.url), url: f.url, referer: Some(f.page), ..Source::default() }
}

impl Grabs {
    fn lock(&self) -> MutexGuard<'_, HashMap<i64, Running>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn start(&self, m: &Manager, p: Project) -> Option<(Arc<Grab>, tauri::async_runtime::JoinHandle<()>)> {
        let mut all = self.lock();
        if all.get(&p.id).is_some_and(|(g, _)| g.progress().running) {
            return None;
        }
        let (grab, cancel) = (Arc::new(Grab::starting()), CancellationToken::new());
        all.insert(p.id, (grab.clone(), cancel.clone()));
        let task = swiftget_grabber::run(p, m.session(), m.limits(), grab.clone(), cancel);
        Some((grab, tauri::async_runtime::spawn(task)))
    }

    /// Runs the projects tied to a queue that just started, and gives it the files that are new.
    pub fn feed(&self, app: &AppHandle, queue: i64) {
        let m = app.state::<Arc<Manager>>().inner().clone();
        let projects = load(&m).unwrap_or_default().into_iter().filter(|p| p.queue == Some(queue));
        let started: Vec<_> =
            projects.filter_map(|p| self.start(&m, p.clone()).map(|(grab, task)| (p, grab, task))).collect();
        if started.is_empty() {
            return;
        }
        m.fill_queue(queue, true);
        tauri::async_runtime::spawn(async move {
            for (p, grab, task) in started {
                let _ = task.await;
                let known: HashSet<String> =
                    m.store().list().unwrap_or_default().into_iter().map(|d| d.url).collect();
                for f in grab.found(0).into_iter().filter(|f| !p.offline && !known.contains(&f.url)) {
                    if let Err(e) = m.add_later(source(&p, f), Path::new(&p.folder), Some(queue)) {
                        eprintln!("grabber: {e}");
                    }
                }
            }
            m.fill_queue(queue, false);
        });
    }
}

/// The page never sees saved passwords.
#[tauri::command]
pub fn projects(m: State<Arc<Manager>>) -> Res<Vec<Project>> {
    Ok(load(&m)?.into_iter().map(|p| Project { password: String::new(), ..p }).collect())
}

#[tauri::command]
pub fn save_project(m: State<Arc<Manager>>, mut value: Project, keep_password: bool) -> Res<i64> {
    let address = reqwest::Url::parse(value.url.trim()).ok().filter(|u| matches!(u.scheme(), "http" | "https"));
    let address = address.ok_or("Enter an address that starts with http:// or https://")?;
    if !Path::new(&value.folder).is_absolute() {
        return Err("Choose a full folder path".into());
    }
    value.url = address.to_string();
    if value.name.trim().is_empty() {
        value.name = address.host_str().unwrap_or("Site").to_string();
    }
    let mut all = load(&m)?;
    if value.id == 0 {
        value.id = all.iter().map(|p| p.id).max().unwrap_or(0) + 1;
        all.push(value.clone());
    } else {
        let old = all.iter_mut().find(|p| p.id == value.id).ok_or("This project was deleted")?;
        // A kept password must not follow the project to another site.
        let same_site = reqwest::Url::parse(&old.url).is_ok_and(|u| u.origin() == address.origin());
        if keep_password && same_site {
            value.password = old.password.clone();
        }
        *old = value.clone();
    }
    store(&m, all)?;
    Ok(value.id)
}

#[tauri::command]
pub fn delete_project(m: State<Arc<Manager>>, g: State<Grabs>, id: i64) -> Res<()> {
    if let Some((_, cancel)) = g.lock().remove(&id) {
        cancel.cancel();
    }
    let mut all = load(&m)?;
    all.retain(|p| p.id != id);
    store(&m, all)
}

#[tauri::command]
pub fn run_project(m: State<Arc<Manager>>, g: State<Grabs>, id: i64) -> Res<()> {
    g.start(&m, find(&m, id)?);
    Ok(())
}

#[tauri::command]
pub fn stop_project(g: State<Grabs>, id: i64) {
    if let Some((_, cancel)) = g.lock().get(&id) {
        cancel.cancel();
    }
}

#[tauri::command]
pub fn grab_progress(g: State<Grabs>, id: i64) -> Option<Progress> {
    g.lock().get(&id).map(|(g, _)| g.progress())
}

#[tauri::command]
pub fn grab_found(g: State<Grabs>, id: i64, from: usize) -> Vec<Found> {
    g.lock().get(&id).map(|(g, _)| g.found(from)).unwrap_or_default()
}

/// Downloads the chosen files, by their place in the list, now or later.
#[tauri::command]
pub fn grab_add(
    m: State<Arc<Manager>>,
    g: State<Grabs>,
    id: i64,
    chosen: HashSet<usize>,
    queue: Option<i64>,
    later: bool,
) -> Res<usize> {
    let p = find(&m, id)?;
    let found = g.lock().get(&id).map(|(g, _)| g.found(0)).unwrap_or_default();
    let mut count = 0;
    for (_, f) in found.into_iter().enumerate().filter(|(i, _)| chosen.contains(i)) {
        let (source, folder) = (source(&p, f), Path::new(&p.folder));
        if later { m.add_later(source, folder, queue) } else { m.add_source(source, folder) }.map_err(text)?;
        count += 1;
    }
    Ok(count)
}

#[tauri::command]
pub fn open_copy(app: AppHandle, g: State<Grabs>, id: i64) -> Res<()> {
    let index = g.lock().get(&id).and_then(|(g, _)| g.progress().index).ok_or("Nothing was saved yet")?;
    app.opener().open_path(index.to_string_lossy(), None::<&str>).map_err(text)
}
