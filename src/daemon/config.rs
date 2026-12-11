//! raveld's configuration, one per machine.
//!
//! Where it is read from, first match:
//!
//! 1. `~/.config/subtexture/ravel/config.toml` when Subtexture is set up on
//!    this machine. The souls are then the soul repos listed in
//!    `~/.config/subtexture/stores.toml`, the one registry every daemon
//!    reads, and the port falls back to `[ports] ravel` in Subtexture's
//!    `config.toml`.
//! 2. `~/.config/ravel/config.toml`, ravel on its own.
//! 3. `~/.config/ravel/config.yml`, the earlier format, same keys.
//!
//! ```toml
//! port = 7881
//! interval_secs = 30
//! souls = ["~/repos/squad/juniper"]   # ravel on its own only
//! human = "Sam"             # optional; the human the souls work with, by name
//!
//! [memory]                  # optional; without it raveld never calls a model
//! writer = "claude-code"    # the harness whose command line writes the memory
//! model = "claude-haiku-5-5" # optional; the writer's default otherwise
//! reword = "on"             # optional: rewrite merges left in an older wording,
//!                           # "on", "off" (the default), or a list of soul names
//! ```
//!
//! A missing file is not an error: the daemon starts with no souls and says
//! so in `/health` by name. "No config file" and "a config with zero souls"
//! must never be the same silent state.

use anyhow::{Context, Result};
use serde::Deserialize;
use std::path::{Path, PathBuf};

/// 7881 for now, per goodlux.
pub const DEFAULT_PORT: u16 = 7881;
/// How often the daemon looks for new or grown transcripts. A pass over an
/// unchanged soul costs about a second (the ingest manifest skips everything
/// it has seen), so this can be short.
pub const DEFAULT_INTERVAL_SECS: u64 = 30;

#[derive(Debug, Clone, Deserialize, Default)]
struct Raw {
    port: Option<u16>,
    interval_secs: Option<u64>,
    #[serde(default)]
    souls: Vec<String>,
    human: Option<String>,
    memory: Option<RawMemory>,
    /// Retired with the API path. Read only to say so.
    memory_budget_usd: Option<serde::de::IgnoredAny>,
}

#[derive(Debug, Clone, Deserialize, Default)]
struct RawMemory {
    writer: Option<String>,
    model: Option<String>,
    reword: Option<RawReword>,
}

/// `reword` as either format writes it: true or false, a word, or a list.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum RawReword {
    Flag(bool),
    Word(String),
    Souls(Vec<String>),
}

/// `stores.toml`: one `[[stores]]` table per registered repo.
#[derive(Debug, Deserialize, Default)]
struct Registry {
    #[serde(default)]
    stores: Vec<RegistryStore>,
}

#[derive(Debug, Deserialize)]
struct RegistryStore {
    path: String,
}

/// Subtexture's own `config.toml`, as far as ravel reads it.
#[derive(Debug, Deserialize, Default)]
struct Global {
    #[serde(default)]
    ports: std::collections::HashMap<String, toml::Value>,
}

/// Which souls have their merges rewritten into the current wording.
#[derive(Debug, Clone, PartialEq)]
pub enum Reword {
    Off,
    All,
    /// By soul name (the repo folder's), so a big soul can wait its turn.
    Souls(Vec<String>),
}

impl Reword {
    pub fn covers(&self, name: &str) -> bool {
        match self {
            Reword::Off => false,
            Reword::All => true,
            Reword::Souls(v) => v.iter().any(|n| n == name),
        }
    }
}

/// Who writes the souls' memories, and with which model.
#[derive(Debug, Clone)]
pub struct MemoryWriter {
    pub harness: crate::writer::Harness,
    pub model: String,
    pub reword: Reword,
}

#[derive(Debug, Clone)]
pub struct DaemonConfig {
    /// Where the file is (or would be).
    pub path: PathBuf,
    /// Whether it was there.
    pub present: bool,
    pub port: u16,
    /// Whether the file itself names the port.
    pub port_set: bool,
    pub interval_secs: u64,
    /// Soul repo paths, `~` expanded, in file order.
    pub souls: Vec<PathBuf>,
    /// The human these souls work with, by name: how a memory reader labels
    /// the human's turns. `None`: "human".
    pub human: Option<String>,
    /// Who keeps the memories up to date. `None`: nobody, and raveld never
    /// calls a model — a machine's subscription is spent only when a human
    /// wrote `memory:` here (per goodlux).
    pub memory: Option<MemoryWriter>,
    /// Lines of the file that parse but do nothing, said on every /health.
    pub warnings: Vec<String>,
}

/// Where this machine keeps Subtexture's files and ravel's own.
pub fn paths() -> tessera::SubtexturePaths {
    tessera::SubtexturePaths::from_env().unwrap_or_else(|_| tessera::SubtexturePaths::for_home("."))
}

/// The config file in use: the TOML where the machine's layout puts it, else
/// the earlier YAML when only that exists, else where the TOML would be.
pub fn config_path() -> PathBuf {
    config_path_in(&paths())
}

fn config_path_in(paths: &tessera::SubtexturePaths) -> PathBuf {
    let toml = paths.app_config_file("ravel");
    let yml = legacy_dir(paths).join("config.yml");
    if !toml.exists() && yml.exists() {
        yml
    } else {
        toml
    }
}

fn legacy_dir(paths: &tessera::SubtexturePaths) -> PathBuf {
    paths.home_dir().join(".config").join("ravel")
}

/// Where a detached raveld writes what it would have said to a terminal:
/// with the other daemons' logs under Subtexture, beside its config alone.
pub fn log_path() -> PathBuf {
    let paths = paths();
    if paths.is_subtexture_installed() {
        paths.log_file("raveld")
    } else {
        legacy_dir(&paths).join("raveld.log")
    }
}

/// A registered repo that is a soul: it carries the soul kit or a `SOUL.md`.
/// The registry lists every git-lex repo; ravel keeps conversations for souls.
fn is_soul(repo: &Path) -> bool {
    repo.join(".lex/kit/subtexture-org/git-lex-kit-soul")
        .is_dir()
        || repo.join(".lex/kit/repolex-ai/git-lex-kit-soul").is_dir()
        || repo.join("SOUL.md").is_file()
}

/// The soul repos in the registry at `file`, in file order.
fn registered_souls(file: &Path) -> Result<Vec<PathBuf>> {
    let text = std::fs::read_to_string(file).with_context(|| format!("read {}", file.display()))?;
    let reg: Registry =
        toml::from_str(&text).with_context(|| format!("parse {}", file.display()))?;
    Ok(reg
        .stores
        .iter()
        .map(|s| expand_tilde(&s.path))
        .filter(|p| is_soul(p))
        .collect())
}

/// The log's cap: past [`LOG_CAP`] bytes raveld keeps only its newest
/// [`LOG_KEEP`], so a log nobody remembers exists cannot fill the disk
/// (per goodlux).
pub const LOG_CAP: u64 = 100 * 1024 * 1024;
pub const LOG_KEEP: u64 = 50 * 1024 * 1024;

/// Trim the log at `path` to its newest `keep` bytes, starting on a whole
/// line, once it is over `cap`. In place: a detached raveld writes it in
/// append mode, so its next line lands at the new end. True when it trimmed.
pub fn cap_log(path: &std::path::Path, cap: u64, keep: u64) -> std::io::Result<bool> {
    use std::io::{Read, Seek, SeekFrom, Write};
    let len = match std::fs::metadata(path) {
        Ok(m) => m.len(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    if len <= cap {
        return Ok(false);
    }
    let mut f = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)?;
    f.seek(SeekFrom::Start(len - keep.min(len)))?;
    let mut tail = Vec::new();
    f.read_to_end(&mut tail)?;
    let start = tail.iter().position(|&b| b == b'\n').map_or(0, |i| i + 1);
    f.set_len(0)?;
    f.seek(SeekFrom::Start(0))?;
    f.write_all(&tail[start..])?;
    Ok(true)
}

pub fn expand_tilde(p: &str) -> PathBuf {
    if let Some(home) = std::env::var_os("HOME") {
        if p == "~" {
            return PathBuf::from(home);
        }
        if let Some(rest) = p.strip_prefix("~/") {
            return PathBuf::from(home).join(rest);
        }
    }
    PathBuf::from(p)
}

impl DaemonConfig {
    pub fn load() -> Result<Self> {
        let paths = paths();
        let mut cfg = Self::load_from(&config_path_in(&paths))?;
        // Under Subtexture the registry is the list of souls and the shared
        // config names the port; the YAML keeps its own list until it is
        // replaced.
        let registry = paths.stores_registry_file();
        if cfg.path.extension().is_some_and(|e| e == "toml") && registry.exists() {
            if !cfg.souls.is_empty() {
                cfg.warnings.push(format!(
                    "souls in {} is not read: the souls are the soul repos in {}",
                    cfg.path.display(),
                    registry.display()
                ));
            }
            cfg.souls = registered_souls(&registry)?;
            if !cfg.port_set {
                if let Some(port) = shared_port(&paths.global_config_file())? {
                    cfg.port = port;
                }
            }
        }
        Ok(cfg)
    }

    pub fn load_from(path: &Path) -> Result<Self> {
        let is_toml = path.extension().is_some_and(|e| e == "toml");
        let (raw, present) = match std::fs::read_to_string(path) {
            Ok(s) if s.trim().is_empty() => (Raw::default(), true),
            Ok(s) => {
                let raw = if is_toml {
                    toml::from_str::<Raw>(&s).map_err(anyhow::Error::from)
                } else {
                    serde_yaml::from_str::<Raw>(&s).map_err(anyhow::Error::from)
                };
                (
                    raw.with_context(|| format!("parse {}", path.display()))?,
                    true,
                )
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Raw::default(), false),
            Err(e) => return Err(e).with_context(|| format!("read {}", path.display())),
        };
        let memory = match raw.memory.as_ref().and_then(|m| m.writer.as_deref()) {
            None | Some("none") => None,
            Some(w) => {
                let harness = crate::writer::Harness::parse(w)
                    .with_context(|| format!("memory.writer in {}", path.display()))?;
                let model = raw
                    .memory
                    .as_ref()
                    .and_then(|m| m.model.clone())
                    .filter(|m| !m.trim().is_empty())
                    .unwrap_or_else(|| harness.default_model().to_string());
                let reword = match raw.memory.as_ref().and_then(|m| m.reword.clone()) {
                    None | Some(RawReword::Flag(false)) => Reword::Off,
                    Some(RawReword::Flag(true)) => Reword::All,
                    Some(RawReword::Word(s)) if s == "on" || s == "all" => Reword::All,
                    Some(RawReword::Word(s)) if s == "off" => Reword::Off,
                    Some(RawReword::Souls(v)) => Reword::Souls(v),
                    Some(other) => anyhow::bail!(
                        "memory.reword in {} is on, off or a list of soul names, not {other:?}",
                        path.display()
                    ),
                };
                Some(MemoryWriter {
                    harness,
                    model,
                    reword,
                })
            }
        };
        let mut warnings = Vec::new();
        if raw.memory_budget_usd.is_some() {
            warnings.push("memory_budget_usd is no longer read: ravel no longer calls the API. Remove the line; `memory:` says who writes the memories".to_string());
        }
        Ok(Self {
            path: path.to_path_buf(),
            present,
            port: raw.port.unwrap_or(DEFAULT_PORT),
            port_set: raw.port.is_some(),
            interval_secs: raw.interval_secs.unwrap_or(DEFAULT_INTERVAL_SECS),
            souls: raw.souls.iter().map(|s| expand_tilde(s)).collect(),
            human: raw.human.filter(|h| !h.trim().is_empty()),
            memory,
            warnings,
        })
    }

    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
}

/// `[ports] ravel` in Subtexture's shared config, when it names one.
fn shared_port(file: &Path) -> Result<Option<u16>> {
    let text = match std::fs::read_to_string(file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("read {}", file.display())),
    };
    let global: Global =
        toml::from_str(&text).with_context(|| format!("parse {}", file.display()))?;
    match global.ports.get("ravel") {
        None => Ok(None),
        Some(v) => v
            .as_integer()
            .and_then(|n| u16::try_from(n).ok())
            .map(Some)
            .with_context(|| format!("[ports] ravel in {} is not a port", file.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_cap_keeps_the_newest_whole_lines_and_appends_after() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("ravel-logcap-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("raveld.log");
        std::fs::write(&p, "line one\nline two\nline three\n").unwrap();
        // Under the cap: untouched.
        assert!(!cap_log(&p, 100, 10).unwrap());
        // Over it: the newest 12 bytes, from the first whole line in them.
        let mut held = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
        assert!(cap_log(&p, 20, 12).unwrap());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "line three\n");
        // The writer raveld already holds lands at the new end.
        writeln!(held, "line four").unwrap();
        assert_eq!(
            std::fs::read_to_string(&p).unwrap(),
            "line three\nline four\n"
        );
        assert!(!cap_log(&dir.join("absent.log"), 1, 1).unwrap());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn missing_file_is_defaults_and_says_so() {
        let cfg = DaemonConfig::load_from(Path::new("/nonexistent/ravel/config.yml")).unwrap();
        assert!(!cfg.present);
        assert_eq!(cfg.port, DEFAULT_PORT);
        assert_eq!(cfg.interval_secs, DEFAULT_INTERVAL_SECS);
        assert!(cfg.souls.is_empty());
    }

    #[test]
    fn file_parses_and_expands_tilde() {
        let dir = std::env::temp_dir().join("ravel-config-test");
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("config.yml");
        std::fs::write(&p, "port: 9999\nsouls:\n  - ~/repos/x\n  - /abs/y\n").unwrap();
        let cfg = DaemonConfig::load_from(&p).unwrap();
        assert!(cfg.present);
        assert_eq!(cfg.port, 9999);
        assert_eq!(cfg.interval_secs, DEFAULT_INTERVAL_SECS);
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        assert_eq!(cfg.souls[0], home.join("repos/x"));
        assert_eq!(cfg.souls[1], PathBuf::from("/abs/y"));
    }

    #[test]
    fn memory_writer_is_off_unless_named_and_an_unknown_one_refuses() {
        let dir = std::env::temp_dir().join("ravel-config-test-memory");
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("config.yml");
        std::fs::write(&p, "souls: []\nmemory_budget_usd: 0\n").unwrap();
        let cfg = DaemonConfig::load_from(&p).unwrap();
        assert!(cfg.memory.is_none());
        assert_eq!(cfg.warnings.len(), 1, "a retired key is said, not ignored");
        std::fs::write(&p, "memory:\n  writer: claude-code\n").unwrap();
        let m = DaemonConfig::load_from(&p).unwrap().memory.unwrap();
        assert_eq!(m.harness, crate::writer::Harness::ClaudeCode);
        assert_eq!(m.model, "claude-haiku-5-5");
        std::fs::write(&p, "memory:\n  writer: codex\n  model: gpt-x\n").unwrap();
        assert_eq!(
            DaemonConfig::load_from(&p).unwrap().memory.unwrap().model,
            "gpt-x"
        );
        std::fs::write(
            &p,
            "memory:\n  writer: claude-code\n  reword: [m4xx, h4nk]\n",
        )
        .unwrap();
        let m = DaemonConfig::load_from(&p).unwrap().memory.unwrap();
        assert!(m.reword.covers("h4nk") && !m.reword.covers("lUX"));
        std::fs::write(&p, "memory:\n  writer: claude-code\n  reword: on\n").unwrap();
        let m = DaemonConfig::load_from(&p).unwrap().memory.unwrap();
        assert_eq!(m.reword, Reword::All);
        std::fs::write(&p, "memory:\n  writer: vim\n").unwrap();
        assert!(DaemonConfig::load_from(&p).is_err());
    }

    #[test]
    fn empty_file_is_present_with_defaults() {
        let dir = std::env::temp_dir().join("ravel-config-test-empty");
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("config.yml");
        std::fs::write(&p, "\n").unwrap();
        let cfg = DaemonConfig::load_from(&p).unwrap();
        assert!(cfg.present);
        assert!(cfg.souls.is_empty());
    }

    /// A home folder with Subtexture set up: a registry of three repos, two
    /// of them souls, and a shared config that names ravel's port.
    fn subtexture_home(tag: &str) -> (PathBuf, tessera::SubtexturePaths) {
        let home = std::env::temp_dir().join(format!("ravel-cfg-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let sub = home.join(".config/subtexture");
        std::fs::create_dir_all(sub.join("ravel")).unwrap();
        let repos = home.join("repos");
        std::fs::create_dir_all(repos.join("juniper/.lex/kit/subtexture-org/git-lex-kit-soul"))
            .unwrap();
        std::fs::create_dir_all(repos.join("sorrel")).unwrap();
        std::fs::write(repos.join("sorrel/SOUL.md"), "# sorrel\n").unwrap();
        std::fs::create_dir_all(repos.join("some-code")).unwrap();
        let reg: String = ["juniper", "some-code", "sorrel"]
            .iter()
            .map(|n| format!("[[stores]]\npath = \"{}\"\n\n", repos.join(n).display()))
            .collect();
        std::fs::write(sub.join("stores.toml"), reg).unwrap();
        std::fs::write(
            sub.join("config.toml"),
            "auth_mode = \"permissive\"\n\n[ports]\nravel = 7999\n",
        )
        .unwrap();
        let paths = tessera::SubtexturePaths::for_home(&home);
        (home, paths)
    }

    #[test]
    fn under_subtexture_the_souls_come_from_the_registry_and_only_souls() {
        let (home, paths) = subtexture_home("registry");
        let souls = registered_souls(&paths.stores_registry_file()).unwrap();
        let names: Vec<_> = souls
            .iter()
            .map(|p| p.file_name().unwrap().to_str().unwrap())
            .collect();
        assert_eq!(names, ["juniper", "sorrel"]);
        assert_eq!(
            shared_port(&paths.global_config_file()).unwrap(),
            Some(7999)
        );
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn soul_kit_is_recognized_under_current_and_legacy_orgs() {
        let dir = std::env::temp_dir().join(format!("ravel-cfg-soul-orgs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let current = dir.join("current-kit");
        let legacy = dir.join("legacy-kit");
        let plain_soul = dir.join("plain-soul");
        let plain_code = dir.join("plain-code");

        std::fs::create_dir_all(current.join(".lex/kit/subtexture-org/git-lex-kit-soul")).unwrap();
        std::fs::create_dir_all(legacy.join(".lex/kit/repolex-ai/git-lex-kit-soul")).unwrap();
        std::fs::create_dir_all(&plain_soul).unwrap();
        std::fs::write(plain_soul.join("SOUL.md"), "# soul\n").unwrap();
        std::fs::create_dir_all(&plain_code).unwrap();

        assert!(is_soul(&current));
        assert!(is_soul(&legacy));
        assert!(is_soul(&plain_soul));
        assert!(!is_soul(&plain_code));

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_toml_is_used_where_the_layout_puts_it_and_the_yaml_only_alone() {
        let (home, paths) = subtexture_home("which");
        let toml = home.join(".config/subtexture/ravel/config.toml");
        let yml = home.join(".config/ravel/config.yml");
        // Neither exists: the TOML is where a config would go.
        assert_eq!(config_path_in(&paths), toml);
        // Only the YAML exists: it is still read.
        std::fs::create_dir_all(yml.parent().unwrap()).unwrap();
        std::fs::write(&yml, "port: 9001\n").unwrap();
        assert_eq!(config_path_in(&paths), yml);
        // Both exist: the TOML wins.
        std::fs::write(&toml, "interval_secs = 7\n").unwrap();
        assert_eq!(config_path_in(&paths), toml);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_toml_file_reads_the_same_keys_as_the_yaml() {
        let dir = std::env::temp_dir().join(format!("ravel-cfg-toml-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("config.toml");
        std::fs::write(
            &p,
            "interval_secs = 5\nhuman = \"Sam\"\nsouls = [\"/abs/y\"]\n\n[memory]\nwriter = \"claude-code\"\nreword = [\"juniper\"]\n",
        )
        .unwrap();
        let cfg = DaemonConfig::load_from(&p).unwrap();
        assert_eq!(cfg.port, DEFAULT_PORT);
        assert!(!cfg.port_set);
        assert_eq!(cfg.interval_secs, 5);
        assert_eq!(cfg.human.as_deref(), Some("Sam"));
        assert_eq!(cfg.souls, [PathBuf::from("/abs/y")]);
        let m = cfg.memory.unwrap();
        assert_eq!(m.reword, Reword::Souls(vec!["juniper".into()]));
        std::fs::write(&p, "[memory]\nwriter = \"claude-code\"\nreword = true\n").unwrap();
        assert_eq!(
            DaemonConfig::load_from(&p).unwrap().memory.unwrap().reword,
            Reword::All
        );
        std::fs::write(
            &p,
            "[memory]\nwriter = \"claude-code\"\nreword = \"sometimes\"\n",
        )
        .unwrap();
        assert!(DaemonConfig::load_from(&p).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
