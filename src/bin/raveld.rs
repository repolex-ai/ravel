//! raveld — the ravel daemon.
//!
//!   raveld          run in the foreground; refuses if a raveld is already up
//!   raveld restart  kill EVERY raveld on this machine, then start one detached
//!                   (logging to ~/.config/ravel/raveld.log), the way `ravel` does
//!   raveld start    the same as restart, kept because fingers remember it
//!   raveld stop     kill EVERY raveld on this machine and exit
//!   raveld status   say whether one is running, and what it has been doing
//!   raveld reword-api <soul folder> [workers] [limit] [--within lo-hi] [--log dir]
//!                   one-off: rewrite that soul's merges left in an older
//!                   wording, through Claude Code on the subscription,
//!                   `workers` calls at once (default 8). Refuses unless
//!                   `memory.reword` is off, so the daemon is not rewording
//!                   the same memory at the same time.
//!   raveld renote-api <soul folder> [workers] [limit] [--within lo-hi] [--log dir]
//!                   one-off, the same way: write again each note that judges
//!                   conduct ("breach", "without his OK"), from its own turns.
//!                   Run reword-api after it, so the merges above are rebuilt.
//!
//!   --api           write through the Anthropic API on the key in the
//!                   keychain instead: faster, and billed per call, so only
//!                   after the cost is agreed
//!   --touched       reword-api only: just the merges that hold a note
//!                   renote-api wrote again
//!   --within lo-hi  only notes and merges in positions lo to hi, inclusive
//!   --log dir       read and write a copy of the memory in `dir` instead of
//!                   the soul's own: a sample, read before the real run
//!
//! No flags. Everything else is in the config file (port,
//! interval, souls). A missing file means no souls, and status says so.
//!
//! `ravel` (the command line) starts raveld detached when none is running,
//! so most days nobody types `raveld` at all.
//!
//! "Every raveld" means: every process named raveld other than this one gets
//! SIGTERM, then SIGKILL if it is still there five seconds later. Two daemons
//! alive at once fight over the same stores; start and stop must leave
//! exactly one or zero.

use anyhow::Result;
use ravel::client::{self, Client};
use ravel::daemon::{self, config::DaemonConfig, Daemon};
use std::sync::Arc;

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        [] | ["run"] => {
            refuse_if_already_running();
            serve()
        }
        // Detached, not in this terminal: a daemon tied to the shell that
        // typed the command dies when that window closes. Both return once
        // /ravel/health answers.
        ["start"] => {
            // A raveld that is already answering is left alone.
            let cfg = DaemonConfig::load()?;
            client::ensure_running(&cfg)?;
            status()
        }
        ["restart"] => {
            stop_all();
            let cfg = DaemonConfig::load()?;
            client::ensure_running(&cfg)?;
            status()
        }
        ["stop"] => {
            stop_all();
            Ok(())
        }
        ["status"] => status(),
        ["status", "--json"] => {
            let cfg = DaemonConfig::load()?;
            let h = Client::new(&cfg).health()?;
            println!("{}", serde_json::to_string_pretty(&h)?);
            Ok(())
        }
        ["reword-api", path, rest @ ..] => reword_api(path, rest),
        ["renote-api", path, rest @ ..] => renote_api(path, rest),
        ["--version"] | ["-V"] => {
            println!("raveld {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        _ => {
            eprintln!(
                "raveld {}\n\nusage: raveld run | start | stop | restart | status [--json]\n  run stays in this terminal; start and restart detach and return once raveld answers.\n  The same verbs are `ravel daemon <verb>`. Configure in {}",
                env!("CARGO_PKG_VERSION"),
                daemon::config::config_path().display()
            );
            std::process::exit(2);
        }
    }
}

/// Say so and stop, rather than letting the store layer fail on a lock file
/// somebody has to recognise.
fn refuse_if_already_running() {
    let pids = client::other_daemons();
    if pids.is_empty() {
        return;
    }
    let who = pids
        .iter()
        .map(|p| p.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    eprintln!("raveld is already running (pid {who}).");
    match DaemonConfig::load().map(|c| Client::new(&c).health()) {
        Ok(Ok(h)) => {
            let up = h["uptime_secs"].as_u64().unwrap_or(0);
            eprintln!(
                "  it is answering, version {}, up {}h {:02}m.",
                h["version"].as_str().unwrap_or("?"),
                up / 3600,
                (up % 3600) / 60
            );
        }
        _ => eprintln!("  it is not answering on its port, so it may be wedged."),
    }
    eprintln!("  raveld restart   stop it and run this build here");
    eprintln!("  raveld stop      stop it and leave nothing running");
    eprintln!("  raveld status    what it is doing right now");
    std::process::exit(1);
}

fn stop_all() {
    // Ask nicely first, so an in-flight sync pass finishes its write.
    if let Ok(cfg) = DaemonConfig::load() {
        let _ = Client::new(&cfg).post("/ravel/shutdown", None);
    }
    let pids = client::other_daemons();
    if pids.is_empty() {
        return;
    }
    for p in &pids {
        let _ = std::process::Command::new("kill")
            .args(["-TERM", &p.to_string()])
            .status();
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < deadline && !client::other_daemons().is_empty() {
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    for p in client::other_daemons() {
        eprintln!("raveld pid {p} ignored SIGTERM; sending SIGKILL");
        let _ = std::process::Command::new("kill")
            .args(["-KILL", &p.to_string()])
            .status();
    }
    eprintln!(
        "stopped raveld (pid {})",
        pids.iter()
            .map(|p| p.to_string())
            .collect::<Vec<_>>()
            .join(", ")
    );
}

fn serve() -> Result<()> {
    let cfg = DaemonConfig::load()?;
    daemon::log(format!(
        "raveld {} starting; config {}{}; {} soul(s); every {}s",
        env!("CARGO_PKG_VERSION"),
        cfg.path.display(),
        if cfg.present { "" } else { " (absent)" },
        cfg.souls.len(),
        cfg.interval_secs
    ));
    ravel::graph::keep_stores_open();
    let d = Arc::new(Daemon::open(cfg)?);
    for p in &d.problems {
        daemon::log(format!("config problem: {p}"));
    }
    for s in &d.souls {
        daemon::log(format!("soul {} at {}", s.id, s.path.display()));
    }
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let served = rt.block_on(async {
        let looper = d.clone();
        tokio::spawn(daemon::run_sync_loop(looper));
        tokio::spawn(daemon::run_memory_loop(d.clone()));
        tokio::spawn(daemon::run_store_measure_loop(d.clone()));
        daemon::http::serve(d).await
    });
    // A memory pass in flight makes no new call once stopping is set; one
    // already waiting on the writer is not waited for.
    rt.shutdown_timeout(std::time::Duration::from_secs(5));
    ravel::graph::flush_held_stores();
    served
}

/// Plain words, exit 0 when running and answering, 1 otherwise — so a
/// script can ask too.
fn status() -> Result<()> {
    let cfg = DaemonConfig::load()?;
    let client = Client::new(&cfg);
    let pids: Vec<String> = client::other_daemons()
        .iter()
        .map(|p| p.to_string())
        .collect();
    match client.health() {
        Ok(h) => {
            let up = h["uptime_secs"].as_u64().unwrap_or(0);
            println!(
                "raveld is RUNNING — pid {}, up {}h {:02}m {:02}s, version {}",
                h["pid"].as_u64().unwrap_or(0),
                up / 3600,
                (up % 3600) / 60,
                up % 60,
                h["version"].as_str().unwrap_or("?")
            );
            println!(
                "  serving {} for {} soul(s); {} pass(es) since start; config {}{}",
                cfg.base_url(),
                h["served"].as_u64().unwrap_or(0),
                h["passes"].as_u64().unwrap_or(0),
                h["config"].as_str().unwrap_or("?"),
                if h["config_present"].as_bool().unwrap_or(false) {
                    ""
                } else {
                    " (ABSENT — no souls will be synced)"
                }
            );
            if let Some(problems) = h["config_problems"].as_array() {
                for p in problems {
                    println!("  CONFIG PROBLEM: {}", p.as_str().unwrap_or("?"));
                }
            }
            if let Ok(souls) = client.get("/ravel/stores") {
                for s in souls.as_array().unwrap_or(&Vec::new()) {
                    let last = &s["last"];
                    println!(
                        "  {}  {}  last pass {}  {}",
                        s["store"].as_str().unwrap_or("(no username yet)"),
                        s["folder"].as_str().unwrap_or("?"),
                        s["last_sync"].as_str().unwrap_or("never"),
                        match s["last_error"].as_str() {
                            Some(e) => format!("ERROR: {e}"),
                            None if last.is_null() => String::new(),
                            None => format!(
                                "({} session(s) ingested, {} turns; agy {} conversation(s))",
                                last["sessions"], last["turns"], last["agy_sessions"]
                            ),
                        }
                    );
                }
            }
            Ok(())
        }
        Err(_) if !pids.is_empty() => {
            println!(
                "raveld is running (pid {}) but NOT answering on {} — `raveld restart`",
                pids.join(", "),
                cfg.base_url()
            );
            std::process::exit(1);
        }
        Err(_) => {
            println!(
                "raveld is not running. Any `ravel` command starts it; or run `raveld` in a terminal."
            );
            std::process::exit(1);
        }
    }
}

/// The options `reword-api` and `renote-api` share: workers, limit, a range
/// and another log folder.
struct ApiRun {
    repo: std::path::PathBuf,
    name: String,
    log: ravel::memory_log::MemoryLog,
    workers: usize,
    limit: usize,
    within: Option<ravel::memory::Block>,
    touched: bool,
    llm: Box<dyn ravel::writer::Llm>,
    cfg: DaemonConfig,
}

fn api_run(path: &str, rest: &[&str]) -> Result<ApiRun> {
    use ravel::{daemon::memory::soul_name, memory_log::MemoryLog, writer};
    let mut pos = Vec::new();
    let (mut within, mut log_dir, mut api, mut touched) = (None, None, false, false);
    let mut it = rest.iter();
    while let Some(a) = it.next() {
        match *a {
            "--within" => {
                let v = it
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("--within needs lo-hi"))?;
                let (lo, hi) = v
                    .split_once('-')
                    .ok_or_else(|| anyhow::anyhow!("--within is lo-hi, not {v}"))?;
                within = Some((lo.parse::<usize>()?, hi.parse::<usize>()? + 1));
            }
            "--log" => {
                log_dir = Some(std::path::PathBuf::from(
                    it.next()
                        .ok_or_else(|| anyhow::anyhow!("--log needs a folder"))?,
                ))
            }
            "--api" => api = true,
            // The default; still accepted so an older command line reads the same.
            "--subscription" => {}
            "--touched" => touched = true,
            x => pos.push(x),
        }
    }
    let workers: usize = pos.first().map(|s| s.parse()).transpose()?.unwrap_or(8);
    let limit: usize = pos
        .get(1)
        .map(|s| s.parse())
        .transpose()?
        .unwrap_or(usize::MAX);
    let cfg = DaemonConfig::load()?;
    let m = cfg
        .memory
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("no memory writer in the config"))?;
    let repo = std::fs::canonicalize(path)?;
    let log = match &log_dir {
        Some(d) => {
            let d = std::fs::canonicalize(d)?;
            anyhow::ensure!(!d.starts_with(&repo), "--log must be outside the soul");
            MemoryLog::at(d)
        }
        None => {
            anyhow::ensure!(
                m.reword == daemon::config::Reword::Off,
                "memory.reword is on in {}: set it to off and `raveld restart` first, \
                 so raveld is not rewording this memory at the same time",
                daemon::config::config_path().display()
            );
            MemoryLog::for_soul(&repo)
        }
    };
    let llm: Box<dyn writer::Llm> = if api {
        Box::new(writer::AnthropicApi::from_keychain(&m.model)?)
    } else {
        Box::new(writer::ClaudeCode::new(&m.model)?)
    };
    Ok(ApiRun {
        name: soul_name(&repo),
        repo,
        log,
        workers,
        limit,
        within,
        touched,
        llm,
        cfg,
    })
}

/// `raveld reword-api`: see the header.
fn reword_api(path: &str, rest: &[&str]) -> Result<()> {
    use ravel::memory_relive;
    let ApiRun {
        repo,
        name,
        log,
        workers,
        limit,
        within,
        touched,
        llm,
        ..
    } = api_run(path, rest)?;
    let llm = llm.as_ref();
    let left = memory_relive::to_reword_where(&log, within, touched)?.len();
    println!(
        "{name}: {left} merges in an older wording; {workers} at once, model {}",
        llm.model()
    );
    let t0 = std::time::Instant::now();
    let r = memory_relive::reword_parallel(
        llm,
        &repo,
        &name,
        &log,
        workers,
        limit,
        within,
        touched,
        &Default::default(),
        &|r, of| {
            println!(
                "  {} of {of} rewritten, {} tokens in, {} out, {:.0}s",
                r.merges,
                r.input_tokens,
                r.output_tokens,
                t0.elapsed().as_secs_f64()
            )
        },
    )?;
    println!(
        "{name}: rewrote {} merges, {} left; {} tokens in, {} out{}",
        r.merges,
        left - r.merges,
        r.input_tokens,
        r.output_tokens,
        r.stopped
            .map(|s| format!("; stopped: {s}"))
            .unwrap_or_default()
    );
    Ok(())
}

/// `raveld renote-api`: see the header.
fn renote_api(path: &str, rest: &[&str]) -> Result<()> {
    use ravel::{
        daemon::memory::soul_name, memory_extract::Speakers, memory_relive, peers::PeerIndex,
    };
    let ApiRun {
        repo,
        name,
        log,
        workers,
        limit,
        within,
        llm,
        cfg,
        ..
    } = api_run(path, rest)?;
    let llm = llm.as_ref();
    let todo: Vec<usize> = memory_relive::to_renote(&log, within)?
        .into_iter()
        .take(limit)
        .collect();
    println!(
        "{name}: {} notes judge conduct; {workers} at once, model {}",
        todo.len(),
        llm.model()
    );
    if todo.is_empty() {
        return Ok(());
    }
    let souls: Vec<(std::path::PathBuf, String)> = cfg
        .souls
        .iter()
        .map(|p| (p.clone(), soul_name(p)))
        .collect();
    let sp = Speakers {
        agent: name.clone(),
        peers: souls
            .iter()
            .map(|s| s.1.clone())
            .filter(|n| *n != name)
            .collect(),
        human: cfg.human.clone().unwrap_or_else(|| "human".into()),
    };
    let t0 = std::time::Instant::now();
    let convs = memory_relive::load(&repo, &sp, &PeerIndex::build(&souls))?;
    println!(
        "  read the conversations in {:.0}s",
        t0.elapsed().as_secs_f64()
    );
    let r = memory_relive::renote_parallel(
        llm,
        &repo,
        &sp,
        &log,
        &convs,
        &todo,
        workers,
        &Default::default(),
        &|r, of| {
            println!(
                "  {} of {of} written again, {} tokens in, {} out, {:.0}s",
                r.notes,
                r.input_tokens,
                r.output_tokens,
                t0.elapsed().as_secs_f64()
            )
        },
    )?;
    println!(
        "{name}: wrote {} notes again, {} left as they were; {} tokens in, {} out{}",
        r.notes,
        r.dropped,
        r.input_tokens,
        r.output_tokens,
        r.stopped
            .map(|s| format!("; stopped: {s}"))
            .unwrap_or_default()
    );
    Ok(())
}
