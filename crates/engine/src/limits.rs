//! Speed limits and the "so many megabytes per so many hours" allowance.
use std::{
    sync::{
        atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed},
        Mutex, MutexGuard,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// Lets bytes through at a steady rate. A rate of 0 means no limit.
#[derive(Debug)]
pub struct Bucket {
    rate: AtomicU64,
    /// Bytes that may pass now (negative when ahead of schedule), and when that was worked out.
    state: Mutex<(f64, Instant)>,
}

impl Default for Bucket {
    fn default() -> Self {
        Self { rate: AtomicU64::new(0), state: Mutex::new((0.0, Instant::now())) }
    }
}

impl Bucket {
    pub fn set(&self, rate: Option<u64>) {
        self.rate.store(rate.unwrap_or(0), Relaxed);
    }
    pub fn rate(&self) -> Option<u64> {
        Some(self.rate.load(Relaxed)).filter(|r| *r > 0)
    }

    fn refill(&self, rate: f64) -> MutexGuard<'_, (f64, Instant)> {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        // Short bursts only, or a pause would be followed by a rush.
        s.0 = (s.0 + (now - s.1).as_secs_f64() * rate).min(rate * 0.1);
        s.1 = now;
        s
    }

    /// Counts bytes that already arrived; at most two seconds' worth is held against the rest.
    pub fn charge(&self, n: u64) {
        if let Some(rate) = self.rate() {
            let mut s = self.refill(rate as f64);
            s.0 = (s.0 - n as f64).max(-2.0 * rate as f64);
        }
    }

    /// Waits until `n` bytes may pass. A changed rate is noticed within a tenth of a second.
    pub async fn take(&self, n: u64) {
        while let Some(rate) = self.rate() {
            let wait = {
                let mut s = self.refill(rate as f64);
                if s.0 > 0.0 {
                    s.0 -= n as f64;
                    return;
                }
                (1.0 - s.0) / rate as f64
            };
            tokio::time::sleep(Duration::from_secs_f64(wait.clamp(0.001, 0.1))).await;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Quota {
    pub megabytes: u64,
    pub hours: u64,
}

/// How much of the allowance is gone. Saved, so restarting the app does not reset it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Used {
    /// Seconds since 1970 when the current period began.
    pub since: u64,
    pub bytes: u64,
}

/// Limits that apply to all downloads together.
#[derive(Debug, Default)]
pub struct Limits {
    pub speed: Bucket,
    quota: Mutex<(Option<Quota>, Used)>,
    videos: AtomicUsize,
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

impl Limits {
    fn quota(&self) -> MutexGuard<'_, (Option<Quota>, Used)> {
        self.quota.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn set_quota(&self, quota: Option<Quota>) {
        self.quota().0 = quota.filter(|q| q.megabytes > 0 && q.hours > 0);
    }
    pub fn used(&self) -> Used {
        self.quota().1
    }
    pub fn set_used(&self, used: Used) {
        self.quota().1 = used;
    }

    pub fn count(&self, n: u64) {
        let mut q = self.quota();
        let Some(rule) = q.0 else { return };
        let now = unix_now();
        // A clock set back must not stretch the period.
        if now >= q.1.since + rule.hours * 3600 || now < q.1.since {
            q.1 = Used { since: now, bytes: 0 };
        }
        q.1.bytes += n;
    }

    /// Time until downloads may go on, if the allowance is used up.
    pub fn quota_wait(&self) -> Option<Duration> {
        let q = self.quota();
        let rule = q.0?;
        let (now, end) = (unix_now(), q.1.since + rule.hours * 3600);
        let over = q.1.bytes >= rule.megabytes * 1024 * 1024 && now >= q.1.since && now < end;
        over.then(|| Duration::from_secs(end - now))
    }

    pub async fn quota_ready(&self) {
        while let Some(wait) = self.quota_wait() {
            tokio::time::sleep(wait.min(Duration::from_secs(1))).await;
        }
    }

    /// Counts what the video tool received; it does its own waiting.
    pub fn charge(&self, n: u64) {
        self.count(n);
        self.speed.charge(n);
    }

    pub(crate) fn video(&self) -> VideoShare<'_> {
        self.videos.fetch_add(1, Relaxed);
        VideoShare(self)
    }
}

/// Held while a video downloads; running videos split the overall limit evenly.
pub(crate) struct VideoShare<'a>(&'a Limits);

impl VideoShare<'_> {
    pub fn rate(&self, own: &Bucket) -> Option<u64> {
        let videos = self.0.videos.load(Relaxed).max(1) as u64;
        let all = self.0.speed.rate().map(|r| (r / videos).max(1));
        all.into_iter().chain(own.rate()).min()
    }
}

impl Drop for VideoShare<'_> {
    fn drop(&mut self) {
        self.0.videos.fetch_sub(1, Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_allowance_runs_out_and_returns() {
        let l = Limits::default();
        l.set_quota(Some(Quota { megabytes: 1, hours: 2 }));
        l.count(600_000);
        assert!(l.quota_wait().is_none());
        l.count(600_000);
        assert!(l.quota_wait().is_some_and(|w| w.as_secs() > 7000 && w.as_secs() <= 7200));
        l.set_used(Used { since: unix_now() - 7200, ..l.used() });
        assert!(l.quota_wait().is_none(), "a new period starts");
        l.count(1);
        assert_eq!(l.used().bytes, 1);
    }

    #[test]
    fn videos_share_the_limit() {
        let (l, own) = (Limits::default(), Bucket::default());
        l.speed.set(Some(1000));
        let a = l.video();
        assert_eq!(a.rate(&own), Some(1000));
        let b = l.video();
        assert_eq!(a.rate(&own), Some(500));
        own.set(Some(100));
        assert_eq!(b.rate(&own), Some(100));
        drop(b);
        own.set(None);
        assert_eq!(a.rate(&own), Some(1000));
    }
}
