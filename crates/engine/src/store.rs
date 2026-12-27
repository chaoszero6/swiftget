//! Durable download state in SQLite.
use crate::{queue::After, segments::Segment, vault::Vault, Error, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Queued,
    Running,
    Paused,
    Done,
    Failed,
}

impl Status {
    fn text(self) -> &'static str {
        match self {
            Status::Queued => "queued",
            Status::Running => "running",
            Status::Paused => "paused",
            Status::Done => "done",
            Status::Failed => "failed",
        }
    }
    fn parse(s: &str) -> Self {
        match s {
            "running" => Status::Running,
            "paused" => Status::Paused,
            "done" => Status::Done,
            "failed" => Status::Failed,
            _ => Status::Queued,
        }
    }
}

/// One browser cookie, for the video tool, which follows links across several sites.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Cookie {
    pub domain: String,
    pub path: String,
    pub name: String,
    pub value: String,
    pub secure: bool,
    pub host_only: bool,
    /// Seconds since 1970; 0 lasts until the browser closes.
    pub expires: i64,
}

/// Where a download comes from and what the browser knew about it.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Source {
    pub url: String,
    pub referer: Option<String>,
    pub user_agent: Option<String>,
    pub cookie: Option<String>,
    /// Set for videos instead of `cookie`.
    pub cookies: Vec<Cookie>,
    /// Set for videos: which of the offered qualities to fetch.
    pub format: Option<String>,
    /// Name and password for sites that ask with a sign-in box.
    pub login: Option<(String, String)>,
    /// Name to show until the real one is known.
    pub title: Option<String>,
}

/// Sites and file types the browser plugin leaves alone. Empty until the user adds some.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Exclusions {
    pub download_sites: Vec<String>,
    pub video_sites: Vec<String>,
    pub file_types: Vec<String>,
}

/// What the virus scanner said.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Checked {
    Clean,
    Threat,
    /// The scanner did not run or gave no clear answer.
    Unknown,
}

/// What the user chose for one download.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Extra {
    pub queue: Option<i64>,
    /// Bytes per second.
    pub speed_limit: Option<u64>,
    pub after: After,
    /// Expected size of a video, from the list of qualities or the video tool.
    pub estimate: Option<u64>,
    /// A newer version is being fetched; it takes the old file's place.
    pub replace: bool,
    pub checked: Option<Checked>,
}

#[derive(Debug, Clone)]
pub struct Download {
    pub id: i64,
    pub url: String,
    pub source: Source,
    pub dir: PathBuf,
    /// Final path, known after the first contact with the server.
    pub target: Option<PathBuf>,
    pub size: Option<u64>,
    /// ETag or Last-Modified, used to notice a changed file.
    pub validator: Option<String>,
    pub status: Status,
    pub error: Option<String>,
    pub extra: Extra,
}

pub struct Store {
    db: Mutex<Connection>,
    vault: Vault,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        Self::open_with(path, Vault::default())
    }

    /// Secrets are kept sealed by `vault`; those saved before are sealed now.
    pub fn open_with(path: &Path, vault: Vault) -> Result<Self> {
        // Create the file ourselves so sign-in cookies in it are readable by this user only.
        let mut file = std::fs::OpenOptions::new();
        file.create(true).append(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut file, 0o600);
        drop(file.open(path)?);
        let c = Connection::open(path)?;
        c.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON; PRAGMA secure_delete=ON;
             CREATE TABLE IF NOT EXISTS downloads(
               id INTEGER PRIMARY KEY, url TEXT NOT NULL, source TEXT NOT NULL, dir TEXT NOT NULL, target TEXT,
               size INTEGER, validator TEXT, status TEXT NOT NULL DEFAULT 'queued', error TEXT);
             CREATE TABLE IF NOT EXISTS segments(
               download_id INTEGER NOT NULL REFERENCES downloads(id) ON DELETE CASCADE,
               start INTEGER NOT NULL, pos INTEGER NOT NULL, end INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS settings(key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE INDEX IF NOT EXISTS segments_download ON segments(download_id);
             -- Anything still marked running was cut off by a crash or power loss.
             UPDATE downloads SET status='paused' WHERE status='running';",
        )?;
        // Lists made by earlier versions lack this column.
        let known: bool = c.query_row(
            "SELECT count(*)>0 FROM pragma_table_info('downloads') WHERE name='extra'",
            [],
            |r| r.get(0),
        )?;
        if !known {
            c.execute("ALTER TABLE downloads ADD COLUMN extra TEXT NOT NULL DEFAULT '{}'", [])?;
        }
        let store = Self { db: Mutex::new(c), vault };
        store.seal_old()?;
        Ok(store)
    }

    fn seal_old(&self) -> Result<()> {
        let old: Vec<(i64, String)> = {
            let db = self.db();
            let mut q = db.prepare(
                "SELECT id,source FROM downloads WHERE source->'$.cookie' NOT NULL AND source->>'$.cookie' NOT NULL
                 OR json_array_length(source,'$.cookies')>0 OR source->>'$.login' NOT NULL",
            )?;
            let rows = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
            rows
        };
        for (id, text) in old {
            let source: Source = serde_json::from_str(&text).unwrap_or_default();
            let sealed = self.write_source(&source)?;
            if sealed != text {
                self.db().execute("UPDATE downloads SET source=?2 WHERE id=?1", params![id, sealed])?;
            }
        }
        Ok(())
    }

    pub fn vault(&self) -> &Vault {
        &self.vault
    }

    /// Sign-in details go into one sealed part.
    fn write_source(&self, source: &Source) -> Result<String> {
        let mut value = serde_json::to_value(source).map_err(std::io::Error::other)?;
        let secret = Source {
            cookie: source.cookie.clone(), cookies: source.cookies.clone(), login: source.login.clone(),
            ..Source::default()
        };
        if secret != Source::default() {
            let text = serde_json::to_string(&secret).map_err(std::io::Error::other)?;
            let sealed = self.vault.seal(&text);
            if sealed != text {
                for part in ["cookie", "cookies", "login"] {
                    value.as_object_mut().map(|o| o.remove(part));
                }
                value["sealed"] = sealed.into();
            }
        }
        Ok(value.to_string())
    }

    fn read_source(&self, text: &str) -> Source {
        let value: serde_json::Value = serde_json::from_str(text).unwrap_or_default();
        let secret = value["sealed"].as_str().and_then(|s| self.vault.open(s));
        let mut source: Source = serde_json::from_value(value).unwrap_or_default();
        if let Some(s) = secret.and_then(|s| serde_json::from_str::<Source>(&s).ok()) {
            (source.cookie, source.cookies, source.login) = (s.cookie, s.cookies, s.login);
        }
        source
    }

    fn db(&self) -> MutexGuard<'_, Connection> {
        self.db.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn add(&self, url: &str, dir: &Path) -> Result<i64> {
        self.add_source(&Source { url: url.into(), ..Source::default() }, dir)
    }

    pub fn add_source(&self, source: &Source, dir: &Path) -> Result<i64> {
        let json = self.write_source(source)?;
        let db = self.db();
        db.execute(
            "INSERT INTO downloads(url,source,dir) VALUES(?1,?2,?3)",
            params![source.url, json, dir.to_string_lossy()],
        )?;
        Ok(db.last_insert_rowid())
    }

    pub fn get(&self, id: i64) -> Result<Download> {
        self.db()
            .query_row(
                "SELECT id,url,dir,target,size,validator,status,error,source,extra FROM downloads WHERE id=?1",
                [id],
                |r| self.row(r),
            )
            .optional()?
            .ok_or(Error::NotFound(id))
    }

    pub fn list(&self) -> Result<Vec<Download>> {
        let db = self.db();
        let mut q = db
            .prepare("SELECT id,url,dir,target,size,validator,status,error,source,extra FROM downloads ORDER BY id")?;
        let rows = q.query_map([], |r| self.row(r))?.collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// Removes the list entry only; files are left alone.
    pub fn remove(&self, id: i64) -> Result<()> {
        self.db().execute("DELETE FROM downloads WHERE id=?1", [id])?;
        Ok(())
    }

    pub fn set_status(&self, id: i64, status: Status, error: Option<&str>) -> Result<()> {
        self.db().execute(
            "UPDATE downloads SET status=?2,error=?3 WHERE id=?1",
            params![id, status.text(), error],
        )?;
        if status == Status::Done {
            // Sign-in cookies have served their purpose.
            self.db().execute(
                "UPDATE downloads SET source=json_remove(source,'$.cookie','$.cookies','$.login','$.sealed') WHERE id=?1",
                [id],
            )?;
        }
        Ok(())
    }

    pub fn set_file(&self, id: i64, target: &Path, size: Option<u64>, validator: Option<&str>) -> Result<()> {
        self.db().execute(
            "UPDATE downloads SET target=?2,size=?3,validator=?4 WHERE id=?1",
            params![id, target.to_string_lossy(), size.map(|n| n as i64), validator],
        )?;
        Ok(())
    }

    pub fn set_extra(&self, id: i64, extra: &Extra) -> Result<()> {
        let json = serde_json::to_string(extra).map_err(std::io::Error::other)?;
        self.db().execute("UPDATE downloads SET extra=?2 WHERE id=?1", params![id, json])?;
        Ok(())
    }

    pub fn set_estimate(&self, id: i64, bytes: u64) -> Result<()> {
        self.db().execute(
            "UPDATE downloads SET extra=json_set(extra,'$.estimate',?2) WHERE id=?1",
            params![id, bytes as i64],
        )?;
        Ok(())
    }

    /// Reads a saved setting; None if it was never saved.
    pub fn setting<T: serde::de::DeserializeOwned>(&self, key: &str) -> Result<Option<T>> {
        let text: Option<String> =
            self.db().query_row("SELECT value FROM settings WHERE key=?1", [key], |r| r.get(0)).optional()?;
        Ok(text.and_then(|t| serde_json::from_str(&t).ok()))
    }

    pub fn set_setting<T: serde::Serialize>(&self, key: &str, value: &T) -> Result<()> {
        let json = serde_json::to_string(value).map_err(std::io::Error::other)?;
        self.db().execute("INSERT OR REPLACE INTO settings VALUES(?1,?2)", [key, &json])?;
        Ok(())
    }

    pub fn exclusions(&self) -> Result<Exclusions> {
        Ok(self.setting("exclusions")?.unwrap_or_default())
    }

    pub fn set_exclusions(&self, ex: &Exclusions) -> Result<()> {
        self.set_setting("exclusions", ex)
    }

    pub fn segments(&self, id: i64) -> Result<Vec<Segment>> {
        let db = self.db();
        let mut q = db.prepare("SELECT start,pos,end FROM segments WHERE download_id=?1 ORDER BY start")?;
        let rows = q
            .query_map([id], |r| {
                Ok(Segment {
                    start: r.get::<_, i64>(0)? as u64,
                    pos: r.get::<_, i64>(1)? as u64,
                    end: r.get::<_, i64>(2)? as u64,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    pub fn save_segments(&self, id: i64, segs: &[Segment]) -> Result<()> {
        let mut db = self.db();
        let tx = db.transaction()?;
        tx.execute("DELETE FROM segments WHERE download_id=?1", [id])?;
        for s in segs {
            tx.execute(
                "INSERT INTO segments VALUES(?1,?2,?3,?4)",
                params![id, s.start as i64, s.pos as i64, s.end as i64],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    fn row(&self, r: &rusqlite::Row) -> rusqlite::Result<Download> {
        Ok(Download {
            id: r.get(0)?,
            url: r.get(1)?,
            dir: PathBuf::from(r.get::<_, String>(2)?),
            target: r.get::<_, Option<String>>(3)?.map(PathBuf::from),
            size: r.get::<_, Option<i64>>(4)?.map(|n| n as u64),
            validator: r.get(5)?,
            status: Status::parse(&r.get::<_, String>(6)?),
            error: r.get(7)?,
            source: self.read_source(&r.get::<_, String>(8)?),
            extra: serde_json::from_str(&r.get::<_, String>(9)?).unwrap_or_default(),
        })
    }
}
