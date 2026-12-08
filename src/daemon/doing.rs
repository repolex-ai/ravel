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

/// The durations are counted in a fixed log-scale histogram, the same layout
/// on every daemon so their numbers agree: bin `i` holds times from
/// `BIN_BASE_MS * BIN_RATIO^i` up to the next bin's start, the first bin also
/// holds anything shorter and the last anything longer. 128 bins of 12.5%
/// each run from 1 ms to just under an hour. Exact counts, a fixed size, and
/// two histograms merge by adding them.
pub const BINS: usize = 128;
pub const BIN_BASE_MS: f64 = 1.0;
pub const BIN_RATIO: f64 = 1.125;

fn bin_of(ms: f64) -> usize {
    if ms <= BIN_BASE_MS {
        return 0;
    }
    let i = ((ms / BIN_BASE_MS).ln() / BIN_RATIO.ln()).floor();
    (i as usize).min(BINS - 1)
}

/// The time a bin stands for: the geometric middle of its range.
fn middle_of(bin: usize) -> f64 {
    BIN_BASE_MS * BIN_RATIO.powf(bin as f64 + 0.5)
}

/// What finished of one kind in one slot. `processed` counts the ones that
/// succeeded and `failed` the ones that did not, so the two add up to all
/// that finished; times are over both, as punctumd counts them.
#[derive(Clone)]
struct Count {
    processed: u64,
    failed: u64,
    total_ms: f64,
    max_ms: f64,
    bins: Vec<u32>,
}

impl Default for Count {
    fn default() -> Self {
        Count {
            processed: 0,
            failed: 0,
            total_ms: 0.0,
            max_ms: 0.0,
            bins: vec![0; BINS],
        }
    }
}

impl Count {
    fn record(&mut self, ms: f64, failed: bool) {
        if failed {
            self.failed += 1;
        } else {
            self.processed += 1;
        }
        self.total_ms += ms;
        self.max_ms = self.max_ms.max(ms);
        let b = &mut self.bins[bin_of(ms)];
        *b = b.saturating_add(1);
    }

    fn add(&mut self, other: &Count) {
        self.processed += other.processed;
        self.failed += other.failed;
        self.total_ms += other.total_ms;
        self.max_ms = self.max_ms.max(other.max_ms);
        for (a, b) in self.bins.iter_mut().zip(&other.bins) {
            *a = a.saturating_add(*b);
        }
    }

    fn finished(&self) -> u64 {
        self.processed + self.failed
    }

    fn mean_ms(&self) -> f64 {
        match self.finished() {
            0 => 0.0,
            n => hundredths(self.total_ms / n as f64),
        }
    }

    /// The 95th percentile, to within one bin, and never above the longest
    /// time seen.
    fn p95_ms(&self) -> f64 {
        let n: u64 = self.bins.iter().map(|&c| u64::from(c)).sum();
        if n == 0 {
            return 0.0;
        }
        let rank = (n * 95).div_ceil(100).max(1);
        let mut seen = 0u64;
        for (i, &c) in self.bins.iter().enumerate() {
            seen += u64::from(c);
            if seen >= rank {
                return hundredths(middle_of(i).min(self.max_ms));
            }
        }
        hundredths(self.max_ms)
    }
}

fn hundredths(ms: f64) -> f64 {
    (ms * 100.0).round() / 100.0
}

#[derive(Default)]
struct Slot {
    /// Which five minutes this slot holds, as a count of slots since 1970.
    at: u64,
    counts: HashMap<&'static str, Count>,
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
        slot.counts.entry(kind).or_default().record(ms, failed);
    }

    /// The two hours ending with slot `now`, in the field names every
    /// daemon's health route uses, and the same block for each kind.
    fn since(&self, now: u64) -> serde_json::Value {
        let first = now.saturating_sub(SLOTS as u64 - 1);
        let mut kinds: std::collections::BTreeMap<&str, Vec<Option<&Count>>> = Default::default();
        for slot in &self.slots {
            if slot.at < first || slot.at > now {
                continue;
            }
            let i = (slot.at - first) as usize;
            for (kind, c) in &slot.counts {
                kinds.entry(kind).or_insert_with(|| vec![None; SLOTS])[i] = Some(c);
            }
        }
        let block = |per_slot: &[Option<&Count>]| {
            let mut all = Count::default();
            per_slot.iter().flatten().for_each(|c| all.add(c));
            let each = |f: fn(&Count) -> u64| -> Vec<u64> {
                per_slot.iter().map(|c| c.map_or(0, f)).collect()
            };
            serde_json::json!({
                "bucketSeconds": SLOT_SECS,
                "bucketStartEpoch": first * SLOT_SECS,
                "processed": all.processed,
                "failed": all.failed,
                "processedBuckets": each(|c| c.processed),
                "failedBuckets": each(|c| c.failed),
                "meanMs": all.mean_ms(),
                "p95Ms": all.p95_ms(),
                "maxMs": hundredths(all.max_ms),
            })
        };
        let mut together: Vec<Option<Count>> = vec![None; SLOTS];
        for per_slot in kinds.values() {
            for (i, c) in per_slot.iter().enumerate() {
                if let Some(c) = c {
                    together[i].get_or_insert_with(Count::default).add(c);
                }
            }
        }
        let together: Vec<Option<&Count>> = together.iter().map(Option::as_ref).collect();
        let mut out = block(&together);
        out["byKind"] = kinds
            .iter()
            .map(|(k, per_slot)| (k.to_string(), block(per_slot)))
            .collect::<serde_json::Map<_, _>>()
            .into();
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
        // processed counts successes; failed is separate, as in punctumd.
        assert_eq!(now["processed"], 2);
        assert_eq!(now["failed"], 1);
        assert_eq!(now["maxMs"], 500.0);
        assert_eq!(now["bucketSeconds"], 300);
        // 24 slots, oldest first; slot 110 is the last, slot 100 ten before.
        assert_eq!(now["bucketStartEpoch"], 87 * 300);
        assert_eq!(now["processedBuckets"][23], 1);
        assert_eq!(now["processedBuckets"][13], 1);
        assert_eq!(now["failedBuckets"][13], 1);
        let sync = &now["byKind"]["sync"];
        assert_eq!(sync["meanMs"], 20.0);
        assert_eq!(sync["processedBuckets"][13], 1);
        assert_eq!(sync["failedBuckets"][13], 1);
        assert_eq!(sync["bucketStartEpoch"], 87 * 300);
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
    fn p95_holds_within_a_bin_whatever_the_rate_and_a_busy_slot_weighs_more() {
        let mut t = super::Tally::default();
        // A busy slot of fast calls and a quiet slot of slow ones: the busy
        // slot is 99% of all calls, so p95 is a fast time.
        for i in 0..20_000 {
            t.record(7, "request", 10.0 + f64::from(i % 10), false);
        }
        for _ in 0..200 {
            t.record(8, "request", 5_000.0, false);
        }
        let now = t.since(8);
        assert_eq!(now["processed"], 20_200);
        let p95 = now["p95Ms"].as_f64().unwrap();
        assert!((10.0..=22.0).contains(&p95), "p95 was {p95}");
        assert_eq!(now["maxMs"], 5000.0);
    }

    #[test]
    fn the_bins_run_from_a_millisecond_to_about_an_hour() {
        assert_eq!(super::bin_of(0.2), 0);
        assert_eq!(super::bin_of(1.0), 0);
        assert_eq!(super::bin_of(1.2), 1);
        assert_eq!(super::bin_of(10_000_000.0), super::BINS - 1);
        let top = super::BIN_BASE_MS * super::BIN_RATIO.powi(super::BINS as i32);
        assert!((3_000_000.0..4_000_000.0).contains(&top), "top {top}");
    }
}
