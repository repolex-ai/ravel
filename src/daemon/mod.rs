//! raveld — the one daemon per machine that owns every soul's transcript store.
//!
//! What raveld is (goodlux, 2026-09-22, following pand): the only process
//! that writes a soul's `.ravel/_ignore/` — the transcript mirror and the
//! graph. It watches the harness's transcript folders itself and brings every
//! registered soul up to date on a schedule. There are no hooks. `ravel` (the
//! command line) is a client of raveld and starts it when it is not running.
//!
//! Each pass is `sync::sync_soul`: mirror what the harness wrote, ingest what
//! the mirror gained, both idempotent and manifest-keyed, so an unchanged
//! soul costs about a second. One pass at a time per soul; passes for
//! different souls do not overlap either — this is a backup, not a race.

pub mod config;
pub mod doing;
pub mod gate;
pub mod http;
pub mod memory;
pub mod registry;

pub use memory::run_memory_loop;

use crate::sync::{self, SyncStats};
use anyhow::{anyhow, Result};
use chrono::Local;
use config::DaemonConfig;
use registry::Soul;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::Notify;

/// What one sync pass did, in the numbers `ravel sync` prints.
#[derive(Debug, Clone, Serialize, Default)]
pub struct SyncSummary {
    pub mirrored: usize,
    pub unchanged: usize,
    pub sessions: usize,
    pub skipped: usize,
    pub turns: usize,
    pub keys: usize,
    pub failed: Vec<String>,
    pub agy_mirrored: usize,
    pub agy_unchanged: usize,
    pub agy_sessions: usize,
    pub agy_skipped: usize,
    pub agy_turns: usize,
    pub agy_gaps: usize,
    pub agy_unattributed: Vec<String>,
    pub agy_lossy: Vec<String>,
    pub agy_failed: Vec<String>,
    pub claude_ai_exports: usize,
    pub claude_ai_conversations: usize,
    pub claude_ai_turns: usize,
    pub claude_ai_skipped: usize,
    pub claude_ai_failed: Vec<String>,
}

impl From<&SyncStats> for SyncSummary {
    fn from(s: &SyncStats) -> Self {
        Self {
            mirrored: s.mirrored,
            unchanged: s.unchanged,
            sessions: s.sessions,
            skipped: s.skipped,
            turns: s.turns,
            keys: s.keys,
            failed: s.failed.clone(),
            agy_mirrored: s.agy.mirrored,
            agy_unchanged: s.agy.unchanged,
            agy_sessions: s.agy.sessions,
            agy_skipped: s.agy.skipped,
            agy_turns: s.agy.turns,
            agy_gaps: s.agy.gaps,
            agy_unattributed: s.agy.unattributed.clone(),
            agy_lossy: s.agy.lossy.clone(),
            agy_failed: s.agy.failed.clone(),
            claude_ai_exports: s.claude_ai.exports,
            claude_ai_conversations: s.claude_ai.conversations,
            claude_ai_turns: s.claude_ai.turns,
            claude_ai_skipped: s.claude_ai.skipped,
            claude_ai_failed: s.claude_ai.failed.clone(),
        }
    }
}

/// What the daemon remembers about one soul between passes. In memory only;
/// the truth is on disk and a restart re-derives it.
#[derive(Debug, Clone, Serialize, Default)]
pub struct SoulState {
    /// RFC 3339, local time. A string so it serializes without ceremony.
    pub last_sync: Option<String>,
    pub last_error: Option<String>,
    pub passes: u64,
    pub last: Option<SyncSummary>,
    /// Bytes the soul's store holds on disk, as last measured by
    /// [`Daemon::measure_stores`]. `None` until the first measure.
    pub store_bytes: Option<u64>,
}

pub struct Daemon {
    pub cfg: DaemonConfig,
    pub souls: Vec<Soul>,
    /// Configured paths that did not resolve. Reported on every /health.
    pub problems: Vec<String>,
    pub started: Instant,
    pub passes: AtomicU64,
    state: Mutex<HashMap<String, SoulState>>,
    /// One backup pass at a time: a pass copies files between souls'
    /// folders. Taken before a soul's own lock, never after.
    pub(crate) one_pass: tokio::sync::Mutex<()>,
    /// One piece of work at a time per soul: a pass, an import, a topology
    /// measure or a memory step. Work on one soul never waits on another's.
    soul_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    pub shutdown: Notify,
    /// Set once raveld is asked to stop: a memory pass makes no new call.
    pub stopping: std::sync::atomic::AtomicBool,
    /// What the memory writer has done, per soul.
    pub memory: Mutex<memory::MemoryState>,
    /// Souls whose transcripts gained turns their memory has not read. All
    /// of them at start: a restart catches up.
    memory_dirty: Mutex<std::collections::HashSet<String>>,
    /// The machine's key list, grants and owner (`~/.lex/identity/`), read
    /// through tessera. Checked on every request by `gate`.
    pub keys: tessera::HostKeys,
    /// The mode in force and when it was last read from the shared config.
    auth: Mutex<(Instant, tessera::AuthMode)>,
    /// A mode that is not read from the config: a test sets it.
    pub auth_fixed: Option<tessera::AuthMode>,
    /// Mirror files that hold turns taken in another soul's folder, by the
    /// folder of the soul they belong to, as each owner's pass reports them.
    handoffs: Mutex<HashMap<std::path::PathBuf, std::collections::BTreeSet<std::path::PathBuf>>>,
}

/// How long a mode read from the config is trusted before it is read again.
const AUTH_MODE_HOLDS: std::time::Duration = std::time::Duration::from_secs(2);

/// The mode the shared config names. One that cannot be read, or names no
/// known mode, is held as enforced and said in the log: a broken config must
/// not open the door.
fn read_auth_mode() -> tessera::AuthMode {
    match config::paths().auth_mode() {
        Ok(mode) => mode,
        Err(e) => {
            log(format!(
                "auth_mode cannot be read, holding enforced: {}",
                e.0
            ));
            tessera::AuthMode::Enforced
        }
    }
}

/// Where this machine's identity records are kept.
pub fn identity_dir() -> std::path::PathBuf {
    config::paths().identity_dir()
}

pub fn log(msg: impl AsRef<str>) {
    eprintln!(
        "{} raveld {}",
        Local::now().format("%Y-%m-%d %H:%M:%S"),
        msg.as_ref()
    );
}

/// A pass that finished but could not read some files has not succeeded:
/// the count and the first failure, or `None` when every file was read.
fn unread_files(stats: &crate::sync::SyncStats) -> Option<String> {
    let all: Vec<&String> = stats
        .failed
        .iter()
        .chain(&stats.agy.failed)
        .chain(&stats.claude_ai.failed)
        .collect();
    let first = all.first()?;
    Some(format!(
        "{} file(s) could not be read; first: {first}",
        all.len()
    ))
}

impl Daemon {
    pub fn open(cfg: DaemonConfig) -> Result<Self> {
        let (souls, mut problems) = registry::build(&cfg.souls);
        problems.extend(cfg.warnings.iter().cloned());
        let dirty = souls.iter().map(|s| s.id.clone()).collect();
        let state = souls
            .iter()
            .map(|s| (s.id.clone(), SoulState::default()))
            .collect();
        Ok(Self {
            cfg,
            souls,
            problems,
            started: Instant::now(),
            passes: AtomicU64::new(0),
            state: Mutex::new(state),
            one_pass: tokio::sync::Mutex::new(()),
            soul_locks: Mutex::new(HashMap::new()),
            shutdown: Notify::new(),
            stopping: std::sync::atomic::AtomicBool::new(false),
            memory: Mutex::new(memory::MemoryState::default()),
            memory_dirty: Mutex::new(dirty),
            keys: tessera::HostKeys::new(identity_dir().join("jwks.json")),
            auth: Mutex::new((Instant::now(), read_auth_mode())),
            auth_fixed: None,
            handoffs: Mutex::new(HashMap::new()),
        })
    }

    /// A soul as a URL names it: `/ravel/{org}/{store}/...`, org its squad
    /// and store its username. Never a hash: an id here is refused like any
    /// other unknown name, with the names that do work (goodlux,
    /// 2026-11-20: usernames across the board, one way to say who).
    pub fn soul_named(&self, org: &str, store: &str) -> Result<&Soul> {
        let want = format!("{org}/{store}");
        if let Some(s) = self
            .souls
            .iter()
            .find(|s| s.address().as_deref() == Some(want.as_str()))
        {
            return Ok(s);
        }
        let mut names: Vec<String> = self.souls.iter().filter_map(|s| s.address()).collect();
        names.sort();
        let nameless: Vec<String> = self
            .souls
            .iter()
            .filter(|s| s.address().is_none())
            .map(|s| s.path.display().to_string())
            .collect();
        let mut msg = format!(
            "raveld has no store {want:?}. A store is /ravel/{{squad}}/{{username}}: {}",
            names.join(", ")
        );
        if !nameless.is_empty() {
            msg += &format!(
                ". {} served repo(s) have no squad and username in .lex/repo.yml and cannot be \
                 named until `git lex kit-update` writes them: {}",
                nameless.len(),
                nameless.join(", ")
            );
        }
        Err(anyhow!(msg))
    }

    /// A soul by raveld's own six-character id. For raveld's own code only;
    /// no route takes this from a caller.
    pub fn soul(&self, id_or_path: &str) -> Result<&Soul> {
        if let Some(s) = self.souls.iter().find(|s| s.id == id_or_path) {
            return Ok(s);
        }
        if let Ok(p) = std::path::Path::new(id_or_path).canonicalize() {
            if let Some(s) = self.souls.iter().find(|s| p.starts_with(&s.path)) {
                return Ok(s);
            }
        }
        Err(anyhow!(
            "no registered soul {id_or_path:?} — ids: {}; add the repo to souls: in {} and run `raveld restart`",
            self.souls
                .iter()
                .map(|s| s.id.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            self.cfg.path.display()
        ))
    }

    /// The lock for one soul's work, made on first use.
    pub(crate) fn soul_lock(&self, id: &str) -> Arc<tokio::sync::Mutex<()>> {
        self.soul_locks
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .entry(id.to_string())
            .or_default()
            .clone()
    }

    /// Permissive or enforced, as the shared config says now.
    pub fn auth_mode(&self) -> tessera::AuthMode {
        if let Some(mode) = self.auth_fixed {
            return mode;
        }
        let Ok(mut held) = self.auth.lock() else {
            return tessera::AuthMode::Enforced;
        };
        if held.0.elapsed() >= AUTH_MODE_HOLDS {
            *held = (Instant::now(), read_auth_mode());
        }
        held.1
    }

    pub fn state_of(&self, id: &str) -> SoulState {
        self.state
            .lock()
            .map(|m| m.get(id).cloned().unwrap_or_default())
            .unwrap_or_default()
    }

    /// Copy a claude.ai export into one soul, then run a pass so it is in the
    /// graph when this returns. Under the same locks as a pass: the copy and
    /// the ingest never race a daemon pass over the same soul.
    pub async fn import(
        self: &Arc<Self>,
        id: &str,
        src: std::path::PathBuf,
    ) -> Result<(sync::ImportOutcome, SyncSummary)> {
        let soul = self.soul(id)?.clone();
        let outcome = {
            let _p = self.one_pass.lock().await;
            let lock = self.soul_lock(&soul.id);
            let _g = lock.lock().await;
            let path = soul.path.clone();
            let mut d = doing::counted("import", format!("import into {}", path.display()));
            let r = tokio::task::spawn_blocking(move || sync::import_claude_ai(&path, &src))
                .await
                .map_err(|e| anyhow!("import task panicked: {e}"))
                .and_then(|r| r);
            d.outcome(&r);
            r?
        };
        log(format!("{}: import {outcome:?}", soul.id));
        let summary = self.sync_one(&soul.id, None).await?;
        Ok((outcome, summary))
    }

    /// Measure one conversation's graph topology and store the findings.
    /// Under the soul's lock: it writes the soul's store, and other souls'
    /// backups carry on while it measures.
    pub async fn topology(
        self: &Arc<Self>,
        id: &str,
        conversation: String,
        finder: crate::topology_store::MentionFinder,
    ) -> Result<serde_json::Value> {
        let soul = self.soul(id)?.clone();
        let lock = self.soul_lock(&soul.id);
        let _g = lock.lock().await;
        let path = soul.path.clone();
        let mut d = doing::counted(
            "topology",
            format!("topology of {conversation} in {}", path.display()),
        );
        let r = tokio::task::spawn_blocking(move || {
            crate::topology_store::measure_conversation(&path, &conversation, &finder)
        })
        .await
        .map_err(|e| anyhow!("topology task panicked: {e}"))
        .and_then(|r| r);
        d.outcome(&r);
        r
    }

    /// Run one pass over one soul. Serialized: a second caller waits.
    /// `sessions_src` overrides where the harness's session files are read
    /// from — how a sibling slug's history is brought home; `None` is the
    /// soul's own directory.
    pub async fn sync_one(
        self: &Arc<Self>,
        id: &str,
        sessions_src: Option<std::path::PathBuf>,
    ) -> Result<SyncSummary> {
        let soul = self.soul(id)?.clone();
        let _p = self.one_pass.lock().await;
        let lock = self.soul_lock(&soul.id);
        let _g = lock.lock().await;
        let path = soul.path.clone();
        let nb = sync::Neighbours {
            others: self
                .souls
                .iter()
                .filter(|s| s.path != soul.path)
                .map(|s| s.path.clone())
                .collect(),
            handed: self
                .handoffs
                .lock()
                .map_err(|_| anyhow!("handoffs poisoned"))?
                .get(&soul.path)
                .map(|set| set.iter().cloned().collect())
                .unwrap_or_default(),
        };
        let mut d = doing::counted("sync", format!("sync pass over {}", path.display()));
        let res = tokio::task::spawn_blocking(move || {
            sync::sync_soul_among(&path, sessions_src.as_deref(), &nb)
        })
        .await
        .map_err(|e| anyhow!("sync task panicked: {e}"))?;
        if let (Ok(stats), Ok(mut h)) = (&res, self.handoffs.lock()) {
            for (file, owner) in &stats.handed_out {
                h.entry(owner.clone()).or_default().insert(file.clone());
            }
        }
        d.outcome(&res);
        drop(d);
        self.passes.fetch_add(1, Ordering::Relaxed);
        let mut m = self.state.lock().map_err(|_| anyhow!("state poisoned"))?;
        let st = m.entry(soul.id.clone()).or_default();
        st.passes += 1;
        st.last_sync = Some(Local::now().to_rfc3339());
        match &res {
            Ok(stats) => {
                st.last_error = unread_files(stats);
                let sum = SyncSummary::from(stats);
                if sum.sessions + sum.agy_sessions + sum.claude_ai_conversations > 0 {
                    self.mark(&soul.id);
                }
                st.last = Some(sum);
            }
            Err(e) => {
                st.last_error = Some(format!("{e:#}"));
                log(format!(
                    "{} ({}): sync FAILED — {e:#}",
                    soul.id,
                    soul.path.display()
                ));
            }
        }
        res.map(|s| SyncSummary::from(&s))
    }

    /// Every soul, in config order. A failure on one is recorded and the
    /// pass continues; one broken soul must not cost the others their backup.
    pub async fn sync_all(self: &Arc<Self>) -> Vec<(String, Result<SyncSummary>)> {
        let ids: Vec<String> = self.souls.iter().map(|s| s.id.clone()).collect();
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            let r = self.sync_one(&id, None).await;
            out.push((id, r));
        }
        out
    }

    pub fn uptime(&self) -> Duration {
        self.started.elapsed()
    }

    /// Measure every soul's store on disk and keep the sizes, so /health can
    /// report them without touching a disk.
    pub async fn measure_stores(self: &Arc<Self>) {
        for soul in self.souls.clone() {
            let dir = soul.path.join(sync::STORE_SUBDIR);
            let Ok(bytes) = tokio::task::spawn_blocking(move || bytes_under(&dir)).await else {
                continue;
            };
            if let Ok(mut m) = self.state.lock() {
                m.entry(soul.id.clone()).or_default().store_bytes = Some(bytes);
            }
        }
    }

    /// Each store's size by its `org/store` name, and the sum. Sizes not
    /// measured yet are left out.
    pub fn store_sizes(&self) -> (std::collections::BTreeMap<String, u64>, u64) {
        let state = self.state.lock().ok();
        let mut by_store = std::collections::BTreeMap::new();
        for soul in &self.souls {
            let bytes = state
                .as_ref()
                .and_then(|m| m.get(&soul.id))
                .and_then(|st| st.store_bytes);
            if let (Some(name), Some(bytes)) = (soul.address(), bytes) {
                by_store.insert(name, bytes);
            }
        }
        let total = by_store.values().sum();
        (by_store, total)
    }
}

/// How often the stores are measured.
pub const STORES_ARE_MEASURED_EVERY: Duration = Duration::from_secs(600);

/// Measure the stores now and then on a timer, for as long as raveld runs.
pub async fn run_store_measure_loop(d: Arc<Daemon>) {
    loop {
        d.measure_stores().await;
        tokio::time::sleep(STORES_ARE_MEASURED_EVERY).await;
    }
}

/// The bytes of every file under `dir`. A missing folder is zero.
fn bytes_under(dir: &std::path::Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .filter_map(|e| e.ok())
        .map(|e| match e.metadata() {
            Ok(m) if m.is_dir() => bytes_under(&e.path()),
            Ok(m) => m.len(),
            Err(_) => 0,
        })
        .sum()
}

static CAP_FAILED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The schedule: a pass over every soul, then wait `interval_secs`, forever.
/// The first pass starts immediately so a fresh daemon catches up at once.
pub async fn run_sync_loop(d: Arc<Daemon>) {
    let interval = Duration::from_secs(d.cfg.interval_secs.max(1));
    loop {
        let results = d.sync_all().await;
        for (id, r) in &results {
            if let Ok(s) = r {
                if s.mirrored
                    + s.sessions
                    + s.agy_mirrored
                    + s.agy_sessions
                    + s.claude_ai_conversations
                    > 0
                {
                    log(format!(
                        "{id}: mirrored {} → ingested {} session(s), {} turns; agy mirrored {} → {} conversation(s); claude.ai {} conversation(s), {} turns",
                        s.mirrored, s.sessions, s.turns, s.agy_mirrored, s.agy_sessions,
                        s.claude_ai_conversations, s.claude_ai_turns
                    ));
                }
            }
        }
        let path = config::log_path();
        match config::cap_log(&path, config::LOG_CAP, config::LOG_KEEP) {
            Ok(true) => log(format!(
                "raveld.log passed {} MB: kept the newest {} MB",
                config::LOG_CAP >> 20,
                config::LOG_KEEP >> 20
            )),
            Ok(false) => {}
            // Said once, not every pass: a failing cap must not become the
            // next thing that fills the log.
            Err(e) if !CAP_FAILED.swap(true, std::sync::atomic::Ordering::Relaxed) => {
                log(format!("raveld.log: could not cap it — {e}"))
            }
            Err(_) => {}
        }
        tokio::time::sleep(interval).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::config::DaemonConfig;

    fn daemon() -> Daemon {
        let cfg = DaemonConfig {
            path: std::env::temp_dir().join("ravel-locks-test.yml"),
            present: false,
            port: 0,
            port_set: true,
            interval_secs: 3600,
            souls: vec![],
            human: None,
            memory: None,
            warnings: vec![],
        };
        Daemon::open(cfg).unwrap()
    }

    #[tokio::test]
    async fn one_souls_work_does_not_wait_on_anothers() {
        let d = daemon();
        let a = d.soul_lock("aaaaaa");
        let _held = a.lock().await;
        // Another soul's lock is free while this one is held.
        assert!(d.soul_lock("bbbbbb").try_lock().is_ok());
        // The same soul's lock is the one already held.
        assert!(d.soul_lock("aaaaaa").try_lock().is_err());
    }
}
