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
    max_ms: f64,
}

impl Count {
    fn add(&mut self, other: &Count) {
        self.processed += other.processed;
        self.failed += other.failed;
        self.total_ms += other.total_ms;
        self.max_ms = self.max_ms.max(other.max_ms);
    }

    fn mean_ms(&self) -> f64 {
        if self.processed == 0 {
            0.0
        } else {
            hundredths(self.total_ms / self.processed as f64)
        }
    }
}

fn hundredths(ms: f64) -> f64 {
    (ms * 100.0).round() / 100.0
}

/// How many durations one slot keeps for the 95th percentile. A slot that
/// sees more keeps an even sample of them.
const SAMPLES_PER_SLOT: usize = 256;

#[derive(Default)]
struct Slot {
    /// Which five minutes this slot holds, as a count of slots since 1970.
    at: u64,
    counts: HashMap<&'static str, Count>,
    samples: Vec<f64>,
    seen: u64,
}

/// Counts of finished work in a ring of slots. A slot is reused once it is
/// two hours old, so nothing has to sweep it.
#[derive(Default)]
struct Tally {
    slots: [Slot; SLOTS],
}

impl Tally {
    fn record(&mut self, at: u64, kind: &'static str, ms: f64, failed: bool) {
        let slot = &mut self.slots[(at % SLOTS as u64) as usize];
        if slot.at != at {
            *slot = Slot {
                at,
                ..Default::default()
            };
        }
        let c = slot.counts.entry(kind).or_default();
        c.processed += 1;
        c.failed += u64::from(failed);
        c.total_ms += ms;
        c.max_ms = c.max_ms.max(ms);
        // Reservoir sampling: every duration the slot saw is equally likely
        // to be among the ones kept.
        slot.seen += 1;
        if slot.samples.len() < SAMPLES_PER_SLOT {
            slot.samples.push(ms);
        } else {
            let pick = slot
                .seen
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407)
                >> 33;
            let i = (pick % slot.seen) as usize;
            if i < SAMPLES_PER_SLOT {
                slot.samples[i] = ms;
            }
        }
    }

    /// The two hours ending with slot `now`, in the field names every
    /// daemon's health route uses, plus the same totals per kind.
    fn since(&self, now: u64) -> serde_json::Value {
        let first = now.saturating_sub(SLOTS as u64 - 1);
        let mut by_kind: std::collections::BTreeMap<&str, Count> = Default::default();
        let (mut processed, mut failed) = (vec![0u64; SLOTS], vec![0u64; SLOTS]);
        let mut samples = Vec::new();
        for slot in &self.slots {
            if slot.at < first || slot.at > now {
                continue;
            }
            let i = (slot.at - first) as usize;
            for (kind, c) in &slot.counts {
                by_kind.entry(kind).or_default().add(c);
                processed[i] += c.processed;
                failed[i] += c.failed;
            }
            samples.extend_from_slice(&slot.samples);
        }
        let mut all = Count::default();
        by_kind.values().for_each(|c| all.add(c));
        samples.sort_by(|a, b| a.total_cmp(b));
        let p95 = match samples.len() {
            0 => 0.0,
            n => samples[((n * 95).div_ceil(100)).clamp(1, n) - 1],
        };
        let kinds: serde_json::Map<String, serde_json::Value> = by_kind
            .iter()
            .map(|(k, c)| {
                (
                    k.to_string(),
                    serde_json::json!({
                        "processed": c.processed,
                        "failed": c.failed,
                        "meanMs": c.mean_ms(),
                        "maxMs": hundredths(c.max_ms),
                    }),
                )
            })
            .collect();
        serde_json::json!({
            "bucketSeconds": SLOT_SECS,
            "bucketStartEpoch": first * SLOT_SECS,
            "processed": all.processed,
            "failed": all.failed,
            "processedBuckets": processed,
            "failedBuckets": failed,
            "meanMs": all.mean_ms(),
            "p95Ms": hundredths(p95),
            "maxMs": hundredths(all.max_ms),
            "byKind": kinds,
        })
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
        assert_eq!(now["maxMs"], 500.0);
        assert_eq!(now["p95Ms"], 500.0);
        assert_eq!(now["bucketSeconds"], 300);
        // 24 slots, oldest first; slot 110 is the last, slot 100 ten before.
        assert_eq!(now["bucketStartEpoch"], 87 * 300);
        assert_eq!(now["processedBuckets"][23], 1);
        assert_eq!(now["processedBuckets"][13], 2);
        assert_eq!(now["failedBuckets"][13], 1);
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

    #[test]
    fn a_busy_slot_keeps_a_bounded_sample_and_a_sound_percentile() {
        let mut t = super::Tally::default();
        for i in 0..10_000 {
            t.record(7, "request", f64::from(i % 100), false);
        }
        assert_eq!(t.slots[7].samples.len(), super::SAMPLES_PER_SLOT);
        let now = t.since(7);
        assert_eq!(now["processed"], 10_000);
        let p95 = now["p95Ms"].as_f64().unwrap();
        assert!((85.0..=99.0).contains(&p95), "p95 was {p95}");
    }
}
