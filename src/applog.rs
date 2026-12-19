//! In-memory event log the app shows on its Log page. Newest last, capped.
//!
//! The lock recovers from poisoning: a thread panicking while logging must
//! not silence every later log line. Entries dropped because the log was
//! busy (the mix thread's non-blocking path) and entries evicted past the
//! cap are counted and reported with each poll, and each process start has
//! its own epoch so a page polling across a restart can tell and start
//! again instead of waiting for ids that will never come back.

use serde::Serialize;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

const CAP: usize = 600;

/// (next id, entries, entries evicted past the cap)
type LogState = (u64, VecDeque<Entry>, u64);

#[derive(Clone, Serialize)]
pub struct Entry {
    pub id: u64,
    pub ms: u64,
    pub level: &'static str,
    pub area: &'static str,
    pub msg: String,
}

static LOG: Mutex<LogState> = Mutex::new((0, VecDeque::new(), 0));
/// Entries the non-blocking path dropped because the log was busy.
static BUSY_DROPPED: AtomicU64 = AtomicU64::new(0);
/// When this process started, in epoch milliseconds. Different every start.
static EPOCH: OnceLock<u64> = OnceLock::new();

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// This process's start stamp. A poller that saved a different epoch is
/// talking to a restarted server and should reset its `after` to 0.
pub fn epoch() -> u64 {
    *EPOCH.get_or_init(now_ms)
}

fn lock_log() -> MutexGuard<'static, LogState> {
    LOG.lock().unwrap_or_else(|e| e.into_inner())
}

fn push_locked(g: &mut LogState, level: &'static str, area: &'static str, msg: String) {
    g.0 += 1;
    let id = g.0;
    g.1.push_back(Entry { id, ms: now_ms(), level, area, msg });
    while g.1.len() > CAP {
        g.1.pop_front();
        g.2 += 1;
    }
}

fn push(level: &'static str, area: &'static str, msg: String) {
    let mut g = lock_log();
    push_locked(&mut g, level, area, msg);
}

pub fn info(area: &'static str, msg: impl Into<String>) {
    push("info", area, msg.into());
}

pub fn warn(area: &'static str, msg: impl Into<String>) {
    push("warn", area, msg.into());
}

/// A warning that gives up instead of waiting when the log is busy, for the
/// mix thread. Says whether it was written. A busy drop is counted, so the
/// Log page can say lines were dropped instead of going quiet.
pub fn try_warn(area: &'static str, msg: impl Into<String>) -> bool {
    match LOG.try_lock() {
        Ok(mut g) => {
            push_locked(&mut g, "warn", area, msg.into());
            true
        }
        Err(std::sync::TryLockError::Poisoned(e)) => {
            push_locked(&mut e.into_inner(), "warn", area, msg.into());
            true
        }
        Err(std::sync::TryLockError::WouldBlock) => {
            BUSY_DROPPED.fetch_add(1, Ordering::Relaxed);
            false
        }
    }
}

pub fn error(area: &'static str, msg: impl Into<String>) {
    push("error", area, msg.into());
}

/// Entries newer than `after` (0 = everything), with the high-water id, how
/// many entries were dropped or evicted along the way, and this process's
/// epoch. Ids restart at every process start, so a poller whose saved epoch
/// differs should reset `after` to 0.
pub fn since_info(after: u64) -> (Vec<Entry>, u64, u64, u64) {
    let g = lock_log();
    let entries: Vec<Entry> = g.1.iter().filter(|e| e.id > after).cloned().collect();
    (entries, g.0, g.2 + BUSY_DROPPED.load(Ordering::Relaxed), epoch())
}

/// Entries newer than `after` (0 = everything).
pub fn since(after: u64) -> Vec<Entry> {
    since_info(after).0
}

/// The highest entry id handed out so far (0 if none).
pub fn high_water() -> u64 {
    lock_log().0
}

/// How many entries were dropped along the way: evicted past the cap, plus
/// non-blocking writes refused while the log was busy.
pub fn dropped() -> u64 {
    lock_log().2 + BUSY_DROPPED.load(Ordering::Relaxed)
}

pub fn clear() {
    lock_log().1.clear();
}

#[cfg(test)]
mod tests {
    #[test]
    fn polling_reports_entries_next_dropped_and_a_stable_epoch() {
        assert_eq!(super::epoch(), super::epoch(), "one process, one epoch");
        super::info("test", "epoch-check-marker-08");
        let (entries, next, _dropped, ep) = super::since_info(0);
        assert_eq!(ep, super::epoch());
        assert!(next >= 1);
        assert!(entries.iter().any(|e| e.msg == "epoch-check-marker-08"));
        let (later, next2, _d2, _e2) = super::since_info(next);
        assert!(later.iter().all(|e| e.id > next), "nothing at or below the high-water mark");
        assert!(next2 >= next);
    }
}
