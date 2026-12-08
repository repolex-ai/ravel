//! What raveld is doing right now, kept so the memory watch can say it.
//!
//! On 2026-11-21 raveld's memory rose by gigabytes twice (09:02, 09:12) with
//! no log line to say why: a sync pass, a memory pass and a request each log
//! only when they finish, and only some of them. Each now holds a [`Doing`]
//! while it runs, and the watch in `http` writes the list when memory is high.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

fn board() -> &'static Mutex<HashMap<u64, (Instant, String)>> {
    static B: OnceLock<Mutex<HashMap<u64, (Instant, String)>>> = OnceLock::new();
    B.get_or_init(Default::default)
}

/// One thing under way; gone from the list when dropped.
pub struct Doing {
    id: u64,
    began: Instant,
    /// The kind it is counted under when it ends; `None` is not counted.
    kind: Option<&'static str>,
    failed: bool,
}

/// Put `what` on the list until the returned value is dropped.
pub fn now(what: impl Into<String>) -> Doing {
    start(None, what.into())
}

/// As [`now`], and counted under `kind` in [`last_two_hours`] when it ends.
pub fn counted(kind: &'static str, what: impl Into<String>) -> Doing {
    start(Some(kind), what.into())
}

fn start(kind: Option<&'static str>, what: String) -> Doing {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let began = Instant::now();
    if let Ok(mut b) = board().lock() {
        b.insert(id, (began, what));
    }
    Doing {
        id,
        began,
        kind,
        failed: false,
    }
}

impl Doing {
    /// Count this one as failed when it ends.
    pub fn failed(&mut self) {
        self.failed = true;
    }

    /// Count this one as failed if `r` is an error.
    pub fn outcome<T, E>(&mut self, r: &Result<T, E>) {
        self.failed = r.is_err();
    }
}

impl Drop for Doing {
    fn drop(&mut self) {
        if let Ok(mut b) = board().lock() {
            b.remove(&self.id);
        }
        if let Some(kind) = self.kind {
            let ms = self.began.elapsed().as_secs_f64() * 1000.0;
            if let Ok(mut t) = tally().lock() {
                t.record(slot_now(), kind, ms, self.failed);
            }
        }
    }
}

/// How long one slot of the tally covers, and how many slots it keeps: two
/// hours in five-minute steps.
const SLOT_SECS: u64 = 300;
const SLOTS: usize = 24;

#[derive(Default, Clone, Copy)]
struct Count {
    processed: u64,
    failed: u64,
    total_ms: f64,
}

impl Count {
    fn add(&mut self, other: &Count) {
        self.processed += other.processed;
        self.failed += other.failed;
        self.total_ms += other.total_ms;
    }

    fn json(&self) -> serde_json::Value {
        let mean = if self.processed == 0 {
            0.0
        } else {
            (self.total_ms / self.processed as f64 * 10.0).round() / 10.0
        };
        serde_json::json!({ "processed": self.processed, "failed": self.failed, "meanMs": mean })
    }
}

/// Counts of finished work in a ring of slots. A slot is reused once it is
/// two hours old, so nothing has to sweep it.
#[derive(Default)]
struct Tally {
    slots: [(u64, HashMap<&'static str, Count>); SLOTS],
}

impl Tally {
    fn record(&mut self, slot: u64, kind: &'static str, ms: f64, failed: bool) {
        let (held, counts) = &mut self.slots[(slot % SLOTS as u64) as usize];
        if *held != slot {
            *held = slot;
            counts.clear();
        }
        let c = counts.entry(kind).or_default();
        c.processed += 1;
        c.failed += u64::from(failed);
        c.total_ms += ms;
    }

    fn since(&self, slot: u64) -> serde_json::Value {
        let mut by_kind: std::collections::BTreeMap<&str, Count> = Default::default();
        for (held, counts) in &self.slots {
            if *held + SLOTS as u64 > slot && *held <= slot {
                for (kind, c) in counts {
                    by_kind.entry(kind).or_default().add(c);
                }
            }
        }
        let mut all = Count::default();
        by_kind.values().for_each(|c| all.add(c));
        let mut out = all.json();
        out["byKind"] = by_kind
            .iter()
            .map(|(k, c)| (k.to_string(), c.json()))
            .collect();
        out
    }
}

fn tally() -> &'static Mutex<Tally> {
    static T: OnceLock<Mutex<Tally>> = OnceLock::new();
    T.get_or_init(Default::default)
}

fn slot_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() / SLOT_SECS)
}

/// The work that finished in the last two hours: how much, how much of it
/// failed, the mean time it took, and the same per kind. Held in memory;
/// asking costs a lock and a sum over 24 slots.
pub fn last_two_hours() -> serde_json::Value {
    match tally().lock() {
        Ok(t) => t.since(slot_now()),
        Err(_) => serde_json::Value::Null,
    }
}

/// Everything under way, longest-running first: `what (for 12s)`.
pub fn list() -> Vec<String> {
    let Ok(b) = board().lock() else {
        return Vec::new();
    };
    let mut all: Vec<_> = b.values().cloned().collect();
    all.sort_by_key(|(t, _)| *t);
    all.into_iter()
        .map(|(t, what)| format!("{what} (for {:.0}s)", t.elapsed().as_secs_f64()))
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_thing_is_listed_while_it_runs_and_not_after() {
        let d = super::now("counting sheep 7f3a");
        assert!(super::list()
            .iter()
            .any(|l| l.starts_with("counting sheep 7f3a (for ")));
        drop(d);
        assert!(!super::list()
            .iter()
            .any(|l| l.contains("counting sheep 7f3a")));
    }

    #[test]
    fn the_tally_sums_two_hours_and_forgets_what_is_older() {
        let mut t = super::Tally::default();
        t.record(100, "sync", 10.0, false);
        t.record(100, "sync", 30.0, true);
        t.record(110, "memory", 500.0, false);
        let now = t.since(110);
        assert_eq!(now["processed"], 3);
        assert_eq!(now["failed"], 1);
        assert_eq!(now["byKind"]["sync"]["meanMs"], 20.0);
        assert_eq!(now["byKind"]["memory"]["processed"], 1);
        // 24 slots later the first slot has aged out, whether or not it
        // was reused.
        let later = t.since(124);
        assert_eq!(later["processed"], 1);
        assert!(later["byKind"].get("sync").is_none());
        // A slot that comes round again starts from nothing.
        t.record(124, "sync", 8.0, false);
        assert_eq!(t.since(124)["byKind"]["sync"]["processed"], 1);
    }
}
