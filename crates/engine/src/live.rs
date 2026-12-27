//! What a running download is doing right now, for display.
use crate::segments::{Segment, SegmentMap};
use std::sync::{
    atomic::{AtomicU64, AtomicU8, Ordering::Relaxed},
    Arc, Mutex, MutexGuard,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Connecting,
    Receiving,
    /// Lost its connection and waits a moment before trying again.
    Retrying,
    /// Waits for the data allowance to come back.
    Held,
    /// Nothing left for it to do.
    Finished,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct Connection {
    pub state: State,
    /// Bytes this connection fetched since the download was started or resumed.
    pub received: u64,
}

#[derive(Debug, Default)]
pub struct Live {
    done: AtomicU64,
    /// Expected size, often approximate; 0 while unknown.
    total: AtomicU64,
    /// 0 unknown, 1 no, 2 yes.
    resumable: AtomicU8,
    connections: Mutex<Vec<Connection>>,
    /// The positions of a segmented download. Those on disk lag behind, by a lot when flushing is slow.
    map: Mutex<Option<Arc<Mutex<SegmentMap>>>>,
}

impl Live {
    fn list(&self) -> MutexGuard<'_, Vec<Connection>> {
        self.connections.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn done(&self) -> u64 {
        self.done.load(Relaxed)
    }
    pub fn set_done(&self, n: u64) {
        self.done.store(n, Relaxed);
    }
    pub fn total(&self) -> Option<u64> {
        Some(self.total.load(Relaxed)).filter(|n| *n > 0)
    }
    pub fn set_total(&self, n: u64) {
        self.total.store(n, Relaxed);
    }
    pub fn resumable(&self) -> Option<bool> {
        [None, Some(false), Some(true)][self.resumable.load(Relaxed) as usize]
    }
    pub fn set_resumable(&self, yes: bool) {
        self.resumable.store(1 + yes as u8, Relaxed);
    }
    pub fn follow(&self, map: Arc<Mutex<SegmentMap>>) {
        *self.map.lock().unwrap_or_else(|e| e.into_inner()) = Some(map);
    }
    pub fn segments(&self) -> Option<Vec<Segment>> {
        let map = self.map.lock().unwrap_or_else(|e| e.into_inner()).clone()?;
        let map = map.lock().unwrap_or_else(|e| e.into_inner());
        let mut all = map.snapshot();
        all.sort_by_key(|s| s.start);
        Some(all)
    }
    pub fn connections(&self) -> Vec<Connection> {
        self.list().clone()
    }
    pub fn open(&self, count: usize) {
        *self.list() = vec![Connection { state: State::Connecting, received: 0 }; count];
    }
    pub fn state(&self, number: usize, state: State) {
        if let Some(c) = self.list().get_mut(number) {
            c.state = state;
        }
    }
    pub fn received(&self, number: usize, bytes: u64, done: u64) {
        self.set_done(done);
        if let Some(c) = self.list().get_mut(number) {
            c.received += bytes;
        }
    }
}
