//! ravel — the command line. A thin client of raveld; it never opens a store.
//! When raveld is not running, any command here starts it first
//! (per goodlux). Every command is explained in [`HELP`], which
//! `ravel --help` prints: what it does, what it reads, and when to use it.
//! No flags.

use anyhow::{anyhow, Context, Result};
use ravel::client::{ensure_running, Client};
use ravel::daemon::config::DaemonConfig;
use serde_json::Value;

/// `ravel --help`. Each command says what it does, what it reads, and when
/// to reach for it: a list of names alone tells a reader nothing.
const HELP: &str = "\
ravel {version}: keeps every conversation a soul has, in every harness, as a
graph. Talks to raveld, the background daemon, and starts it if it is not
running.

`ravel query '<id>'` runs a stored query: a Query document saved in your
soul or delivered by a kit. `ravel sparql \"<text>\"` runs SPARQL you type.

USAGE:

  ravel
      What raveld is doing: whether it runs, which souls it serves, and each
      one's backup and memory. The first look when something seems off.

  ravel status [<soul>]
      One soul in detail: its health check (exit 1 = needs attention), what
      its store holds, and where its memory stands.

  ravel souls
      Every soul this machine's raveld serves, with its id and folder.

  ravel harnesses
      Every harness ravel knows of as a place conversations are kept:
      whether ravel reads it, and whether this machine has it.

  ravel daemon run | start | stop | restart | status [--json]
      raveld itself. run stays in this terminal; start and restart detach
      and return once it answers; start leaves a running raveld alone.
      status --json prints what /ravel/health answers.

  ravel sync [<soul> [<sessions-dir>]]
      Back up and read in new conversations now. raveld does this every 30
      seconds on its own; run it when you cannot wait. <sessions-dir> reads
      session files from another folder into this soul.

  ravel import [<soul>] <export-dir>
      Bring in a claude.ai data export. Safe to repeat; a newer export adds
      to what is there.

  ravel topology [<soul>] <conversation-id | latest> [--gliner]
      Measure how one conversation's graph of ideas changed turn by turn,
      and store the findings beside the transcript (the spectral-spo
      extractor). Run it again after the conversation grows. Mentions are
      found by fixed patterns; --gliner asks the GLiNER2 model that Iris
      serves instead, and needs Iris running. The findings
      are read back at /ravel/<squad>/<username>/topology/<conversation-id>/
      turns, mentions, relations or status.

  ravel biography [<soul>]
      The soul's life so far: read it at wake. One section per memory
      architecture ravel runs; today that is optmem alone, the story the
      soul wrote for itself. About 25,000 characters.

  ravel optmem [<soul>]
      What optmem is, where this soul's stands, and its commands. Short.
      optmem is ravel's adaptation of OptMem, the memory architecture by
      Victor Taelin (https://github.com/VictorTaelin/OptMem).

  ravel optmem wake [<soul>]
      optmem's whole index, about 96 lines and 25,000 characters, into your
      context at once: the optmem section of `ravel biography`. Only to
      get your bearings again, for example after a compaction lost what you
      read at wake. If you know what you are looking for, use recall or open.

  ravel optmem open [<soul>] <label>
      Drill into one line of the index. A merged line (#0-1023) shows the two
      lines it was made from; a note (#12) shows the note and the
      conversation turns it was written from, each cut at 600 characters.

  ravel optmem recall [<soul>] <words>
      Where words appear across the soul's life, matched whole and ignoring
      case: how many conversation turns said them and when (every harness,
      from the graph), how many optmem notes recorded them and in which
      months, the highest merged line that still names them, and the five
      latest notes, with labels to open.

  ravel optmem check [<soul>]
      Test optmem end to end: every line within its limits, every note citing
      real turns, the graph matching the record. Exit 1 on any failure.
      Maintenance, not reading.

  ravel query [<soul>] '<id>' [name=value ...] [--json]
      Run a stored query: a Query document in your soul's Soul/Query/ or
      delivered by a kit, named by its id exactly as stored, angle brackets
      included and quoted for the shell: '<soul/Query/turns-on-day>'.
      Fetched from gitlexd with its parameters filled in. Only queries whose service is ravel run here; for any other
      service ravel names the syrinx command to use. One row per line;
      --json prints W3C SPARQL JSON results.

  ravel query [<soul>]
      The stored queries your soul has: id, service and title.

  ravel sparql [<soul>] \"<sparql>\" [--json]
      Ask the transcript graph anything, in SPARQL you type. One row per
      line; --json prints W3C SPARQL JSON results.

  ravel sparql help
      What can be queried and where it is stored: every class and property,
      the graph layout a query must name, and three queries that work as
      written. About 4,000 characters. Read it before a first query.

<soul> = which soul: its username or squad/username (from `ravel souls`),
or a path inside its folder. Leave it off for the soul whose folder you are in.

Config: {config}
";

fn help() -> String {
    HELP.replace("{version}", env!("CARGO_PKG_VERSION"))
        .replace(
            "{config}",
            &ravel::daemon::config::config_path().display().to_string(),
        )
}

/// Asked for: the help on stdout. Misused: on stderr, exit 2.
fn usage() -> ! {
    eprint!("{}", help());
    std::process::exit(2);
}

/// What optmem's index starts with, wherever it is shown.
const OPTMEM_IS: &str = "optmem: ravel's adaptation of OptMem, the memory architecture by Victor Taelin (https://github.com/VictorTaelin/OptMem)";

/// True when a word starting with `-` is not a flag its command takes.
/// `--gliner` is taken only as the last word of `topology`.
fn has_unknown_flag(args: &[&str]) -> bool {
    let allowed_last = matches!(args, ["topology", .., "--gliner"]);
    args.iter()
        .enumerate()
        .any(|(i, x)| x.starts_with('-') && !(allowed_last && i == args.len() - 1))
}

/// `ravel harnesses`: see the help.
fn harnesses() -> Result<()> {
    let home = std::path::PathBuf::from(
        std::env::var_os("HOME").ok_or_else(|| anyhow::anyhow!("HOME is not set"))?,
    );
    for s in ravel::harness::KNOWN {
        let here = match s.found_in(&home) {
            Some(p) => format!("on this machine at {}", p.display()),
            None if s.places.is_empty() => "nothing kept on disk".to_string(),
            None => "not on this machine".to_string(),
        };
        let checked = if s.checked {
            ""
        } else {
            " (reported, unchecked)"
        };
        println!("{}  {}  {}", s.name, s.reads.word(), here);
        println!("    form{checked}: {}", s.form);
        println!("    folder: {}", s.folder);
    }
    Ok(())
}

fn main() -> Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    // `--json` is the one flag, and only `query` and `sparql` take it
    // (stored-query spec).
    let json = matches!(args.first().map(String::as_str), Some("query" | "sparql"))
        && args.iter().any(|x| x == "--json");
    if json {
        args.retain(|x| x != "--json");
    }
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    match a.as_slice() {
        ["--version"] | ["-V"] => {
            println!("ravel {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        ["--help"] | ["-h"] | ["help"] => {
            print!("{}", help());
            return Ok(());
        }
        // Reads only the home folder, so it needs no raveld.
        ["harnesses"] => return harnesses(),
        // The daemon's lifecycle, handed to raveld as it stands: `stop` must
        // not start one first, so this comes before the client is made.
        ["daemon", verb @ ("run" | "start" | "stop" | "restart" | "status"), rest @ ..]
            if rest.is_empty() || (*verb == "status" && rest == ["--json"]) =>
        {
            let bin = ravel::client::raveld_binary();
            let code = std::process::Command::new(&bin)
                .arg(verb)
                .args(rest)
                .status()
                .with_context(|| format!("run {}", bin.display()))?
                .code()
                .unwrap_or(1);
            std::process::exit(code);
        }
        // The old `memory` command points to `biography` and `optmem`: the
        // word is too general for one of many memories.
        ["memory", ..] => {
            eprintln!("ravel memory is gone: the whole story is `ravel biography`, and its tools are `ravel optmem` (open, recall, check, wake). `ravel --help` explains each.");
            std::process::exit(2);
        }
        // A stray flag must not be read as a soul id.
        args if has_unknown_flag(args) => usage(),
        _ => {}
    }
    match a.as_slice() {
        ["sparql"] => {
            println!("ravel sparql [<soul>] \"<sparql>\" [--json]: ask the transcript graph anything, in SPARQL you type.\n`ravel sparql help` shows what can be queried, where it is stored, and three queries that work as written.\nA query saved in your soul runs with `ravel query '<id>'`.");
            return Ok(());
        }
        ["sparql", "help"] | ["query", "help"] => {
            print!("{}", query_help()?);
            return Ok(());
        }
        // A script that passed text to `query` is told the fix in one line.
        ["query", rest @ ..] if rest.iter().any(|x| is_sparql_text(x)) => {
            eprintln!("That is SPARQL text. `ravel query` runs a stored query by its id; run text with `ravel sparql`.");
            std::process::exit(2);
        }
        _ => {}
    }
    let cfg = DaemonConfig::load()?;
    let client = ensure_running(&cfg)?;
    match a.as_slice() {
        [] => status(&cfg, &client),
        ["status"] => soul_status(&client, &resolve(&client, None)?),
        ["status", s] => soul_status(&client, &resolve(&client, Some(s))?),
        ["souls"] => souls(&client),
        ["sync"] => sync(&client, &resolve(&client, None)?, None),
        ["sync", s] => sync(&client, &resolve(&client, Some(s))?, None),
        ["sync", s, dir] => sync(&client, &resolve(&client, Some(s))?, Some(dir)),
        ["topology", conv] => topology(&client, &resolve(&client, None)?, conv, "pattern"),
        ["topology", conv, "--gliner"] => {
            topology(&client, &resolve(&client, None)?, conv, "gliner")
        }
        ["topology", s, conv] => topology(&client, &resolve(&client, Some(s))?, conv, "pattern"),
        ["topology", s, conv, "--gliner"] => {
            topology(&client, &resolve(&client, Some(s))?, conv, "gliner")
        }
        ["import", dir] => import(&client, &resolve(&client, None)?, dir),
        ["import", s, dir] => import(&client, &resolve(&client, Some(s))?, dir),
        ["biography"] => biography(&client, &resolve(&client, None)?),
        ["biography", s] => biography(&client, &resolve(&client, Some(s))?),
        ["optmem"] => optmem(&client, &resolve(&client, None)?),
        ["optmem", "wake"] => optmem_wake(&client, &resolve(&client, None)?),
        ["optmem", "wake", s] => optmem_wake(&client, &resolve(&client, Some(s))?),
        ["optmem", "open", n] => optmem_open(&client, &resolve(&client, None)?, n),
        ["optmem", "open", s, n] => optmem_open(&client, &resolve(&client, Some(s))?, n),
        ["optmem", "recall", words @ ..] if !words.is_empty() => {
            // A first word that names a soul is the soul; the rest are the
            // words. A single word is always the words.
            match words {
                [s, rest @ ..] if !rest.is_empty() && names_soul(&client, s) => {
                    optmem_recall(&client, &resolve(&client, Some(s))?, &rest.join(" "))
                }
                _ => optmem_recall(&client, &resolve(&client, None)?, &words.join(" ")),
            }
        }
        ["optmem", "check"] => optmem_check(&client, &resolve(&client, None)?),
        ["optmem", "check", s] => optmem_check(&client, &resolve(&client, Some(s))?),
        ["optmem", s] if !["wake", "open", "recall", "check"].contains(s) => {
            optmem(&client, &resolve(&client, Some(s))?)
        }
        ["sparql", q] => query(&client, &resolve(&client, None)?, q, json),
        ["sparql", s, q] => query(&client, &resolve(&client, Some(s))?, q, json),
        ["query", rest @ ..] => {
            // A first word that names a soul is the soul, when a query id
            // follows it or nothing does; otherwise it is the query's name.
            let (soul, rest) = match rest {
                [s, more @ ..]
                    if !s.contains('=')
                        && more.first().is_none_or(|m| !m.contains('='))
                        && names_soul(&client, s) =>
                {
                    (Some(*s), more)
                }
                _ => (None, rest),
            };
            let id = resolve(&client, soul)?;
            match rest {
                [] => stored_list(&client, &id),
                [qid, params @ ..] => stored_query(&client, &id, qid, params, json),
            }
        }
        _ => usage(),
    }
}

/// Which soul: the id given, the soul whose repo contains the path given, or
/// the soul whose repo contains the current directory.
fn resolve(client: &Client, given: Option<&str>) -> Result<String> {
    let souls = client.get("/ravel/stores")?;
    let souls = souls.as_array().cloned().unwrap_or_default();
    if let Some(g) = given {
        // A username, or squad/username when two squads share one.
        let named: Vec<String> = souls
            .iter()
            .filter(|s| s["store"] == g || address(s).as_deref() == Some(g))
            .filter_map(address)
            .collect();
        match named.as_slice() {
            [one] => return Ok(one.clone()),
            [] => {}
            many => anyhow::bail!(
                "{g:?} names more than one soul; say which: {}",
                many.join(", ")
            ),
        }
        let p = std::path::Path::new(g)
            .canonicalize()
            .with_context(|| format!("{g:?} is neither a soul's username nor a path"))?;
        return by_path(&souls, &p).ok_or_else(|| not_registered(&p, &souls));
    }
    let here = std::env::current_dir()?.canonicalize()?;
    by_path(&souls, &here).ok_or_else(|| not_registered(&here, &souls))
}

/// Whether `s` names a soul raveld serves, by id or by a path inside it.
fn names_soul(client: &Client, s: &str) -> bool {
    let Ok(souls) = client.get("/ravel/stores") else {
        return false;
    };
    let souls = souls.as_array().cloned().unwrap_or_default();
    souls
        .iter()
        .any(|x| x["store"] == s || address(x).as_deref() == Some(s))
        || std::path::Path::new(s)
            .canonicalize()
            .is_ok_and(|p| by_path(&souls, &p).is_some())
}

/// A soul's name: its folder's.
fn soul_name(client: &Client, id: &str) -> String {
    client
        .get("/ravel/stores")
        .ok()
        .and_then(|v| {
            v.as_array()?
                .iter()
                .find(|s| address(s).as_deref() == Some(id))
                .and_then(|s| {
                    std::path::Path::new(s["folder"].as_str()?)
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                })
        })
        .unwrap_or_else(|| id.to_string())
}

fn by_path(souls: &[Value], p: &std::path::Path) -> Option<String> {
    souls
        .iter()
        .find(|s| {
            s["folder"]
                .as_str()
                .map(|sp| p.starts_with(sp))
                .unwrap_or(false)
        })
        .and_then(address)
}

/// How a soul is named to raveld: `squad/username`, the two path segments
/// after `/ravel/`. None for a repo with no squad and username yet.
fn address(s: &Value) -> Option<String> {
    Some(format!("{}/{}", s["org"].as_str()?, s["store"].as_str()?))
}

fn not_registered(p: &std::path::Path, souls: &[Value]) -> anyhow::Error {
    let list = if souls.is_empty() {
        "    (none)".to_string()
    } else {
        souls
            .iter()
            .map(|s| {
                format!(
                    "    {}  {}",
                    s["store"].as_str().unwrap_or("(no username yet)"),
                    s["folder"].as_str().unwrap_or("?")
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    let eg = souls
        .first()
        .and_then(|s| s["store"].as_str())
        .unwrap_or("<username>");
    anyhow!(
        "{} is not inside a registered soul.\n  Run the command inside a soul repo, or name the soul right after the command, by username or path:\n    ravel status {eg}\n    ravel import {eg} ~/Downloads/<export-folder>\n  Registered souls:\n{list}\n  To add this repo as a soul: put it under souls: in {} and run `raveld restart`.",
        p.display(),
        ravel::daemon::config::config_path().display()
    )
}

fn status(cfg: &DaemonConfig, client: &Client) -> Result<()> {
    let h = client.health()?;
    let up = h["uptime_secs"].as_u64().unwrap_or(0);
    println!(
        "raveld is RUNNING — pid {}, up {}h {:02}m {:02}s, version {}, {} passes, on {}",
        h["pid"].as_u64().unwrap_or(0),
        up / 3600,
        (up % 3600) / 60,
        up % 60,
        h["version"].as_str().unwrap_or("?"),
        h["passes"].as_u64().unwrap_or(0),
        cfg.base_url()
    );
    if !h["config_present"].as_bool().unwrap_or(false) {
        println!(
            "  NO CONFIG at {} — no souls are being synced. Create it with a souls: list.",
            h["config"].as_str().unwrap_or("?")
        );
    }
    for p in h["config_problems"].as_array().unwrap_or(&Vec::new()) {
        println!("  CONFIG PROBLEM: {}", p.as_str().unwrap_or("?"));
    }
    println!("  memory: {}", h["memory"].as_str().unwrap_or("?"));
    souls(client)
}

fn souls(client: &Client) -> Result<()> {
    let souls = client.get("/ravel/stores")?;
    let rows = souls.as_array().cloned().unwrap_or_default();
    if rows.is_empty() {
        println!("  (no souls registered)");
    }
    for s in rows {
        let last = &s["last"];
        println!(
            "  {}  {}\n      last pass {}  {}",
            address(&s).as_deref().unwrap_or("(no username yet)"),
            s["folder"].as_str().unwrap_or("?"),
            s["last_sync"].as_str().unwrap_or("never"),
            match s["last_error"].as_str() {
                Some(e) => format!("ERROR: {e}"),
                None if last.is_null() => String::new(),
                None => format!(
                    "mirrored {} (unchanged {}), ingested {} session(s) ({} skipped), {} turns; agy {} conversation(s)",
                    last["mirrored"], last["unchanged"], last["sessions"], last["skipped"], last["turns"], last["agy_sessions"]
                ),
            }
        );
        match (s["base"].as_str(), s["names_error"].as_str()) {
            (Some(root), _) => println!("      addresses start {root}ravel/"),
            (None, Some(e)) => println!("      ADDRESSES: {e}"),
            (None, None) => {}
        }
        if let Some(m) = memory_line(&s["memory"]) {
            println!("      memory {m}");
        }
    }
    Ok(())
}

/// An RFC 3339 instant in this machine's local time: `2024-03-07 06:22`.
/// Memories are stored in UTC; shown in UTC, a late-evening event lands on
/// the next day.
fn short(ts: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(ts)
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|_| ts.get(..16).unwrap_or(ts).replace('T', " "))
}

/// Wake lines as OptMem prints them: `#i date text` and `#lo-hi text`.
fn print_lines(lines: &[Value]) {
    for l in lines {
        let label = l["label"].as_str().unwrap_or("");
        let text = l["text"].as_str().unwrap_or("");
        let date = l["date"].as_str().unwrap_or("");
        if l["level"].as_u64().unwrap_or(0) == 0 {
            println!("{label} {date} {text}");
        } else {
            println!(
                "{label} {} {text}",
                span(date, l["date_to"].as_str().unwrap_or(""))
            );
        }
    }
}

/// A block's date span as the wake shows it: `2026-04-03..04-08`, with the
/// end's year left off when it repeats the start's.
fn span(from: &str, to: &str) -> String {
    if from.is_empty() || to.is_empty() || from == to {
        return from.to_string();
    }
    let end = if from.get(..4) == to.get(..4) {
        to.get(5..).unwrap_or(to)
    } else {
        to
    };
    format!("{from}..{end}")
}

/// `ravel biography`: the soul's life so far, one section per memory
/// architecture. Today optmem's index, which the soul wrote for itself, is
/// the only section; a statistics section, or another architecture's, would
/// follow it. "biography", not "autobiography": not every section will be
/// self-written (per goodlux).
fn biography(client: &Client, id: &str) -> Result<()> {
    println!("# {} ({id}): biography\n", soul_name(client, id));
    optmem_wake(client, id)
}

/// `ravel optmem wake`: optmem's whole index, as its section of the
/// biography.
fn optmem_wake(client: &Client, id: &str) -> Result<()> {
    let v = client.get(&format!("/ravel/{id}/memory"))?;
    println!("## {OPTMEM_IS}");
    let lines = v["lines"].as_array().cloned().unwrap_or_default();
    if lines.is_empty() {
        println!("No notes yet.");
        return Ok(());
    }
    println!(
        "{} notes, {} merges. Open a line by its label: `ravel optmem open <label>`.",
        v["memories"], v["summaries"]
    );
    // A merge reads like a statement of fact, but it is how things stood over
    // its dates: a rule it records may have changed since.
    println!("Oldest first. Each line is how things stood over its dates; where two disagree, the later one is current.");
    print_lines(&lines);
    Ok(())
}

/// `ravel optmem`: a short page, never the index. What optmem is, where this
/// soul's stands, and the commands, so a bare `ravel optmem` cannot pour
/// tens of thousands of characters into a context.
fn optmem(client: &Client, id: &str) -> Result<()> {
    let v = client.get(&format!("/ravel/{id}/memory"))?;
    println!("{OPTMEM_IS}.");
    println!("raveld writes it every 10 minutes from new conversation turns.\n");
    println!(
        "{} ({id}): {} notes, {} merges.",
        soul_name(client, id),
        v["memories"],
        v["summaries"]
    );
    let row = client.get("/ravel/stores").ok().and_then(|s| {
        s.as_array()?
            .iter()
            .find(|x| address(x).as_deref() == Some(id))
            .and_then(|x| memory_line(&x["memory"]))
    });
    if let Some(l) = row {
        println!("Last pass {l}");
    }
    println!(
        "\n  ravel optmem wake [<soul>]            the whole index, about 25,000 characters:\n\
         \x20                                       only to get your bearings again\n\
         \x20 ravel optmem open [<soul>] <label>    drill into one line\n\
         \x20 ravel optmem recall [<soul>] <words>  where words appear across the soul's life\n\
         \x20 ravel optmem check [<soul>]           test it end to end\n\n\
         `ravel --help` says what each reads."
    );
    Ok(())
}

fn optmem_open(client: &Client, id: &str, node: &str) -> Result<()> {
    // `#12` is how a note is written, but `#` would end the URL path, so the
    // daemon would only ever see `/memory/` and answer 404.
    let node = node.trim_start_matches('#');
    let v = client.get(&format!("/ravel/{id}/memory/{node}"))?;
    if v["kind"] == "block" {
        print_lines(v["children"].as_array().map(Vec::as_slice).unwrap_or(&[]));
        return Ok(());
    }
    let m = &v["memory"];
    println!(
        "#{} {}  {}",
        v["position"],
        short(m["ts"].as_str().unwrap_or("")),
        m["text"].as_str().unwrap_or("")
    );
    for t in v["turns"].as_array().cloned().unwrap_or_default() {
        let text = t["text"].as_str().unwrap_or("(no text)");
        let clipped: String = text.chars().take(600).collect();
        println!(
            "\n--- {} {} turn {}\n{}{}",
            short(t["ts"].as_str().unwrap_or("")),
            t["role"].as_str().unwrap_or("?"),
            t["turn"].as_str().unwrap_or("?"),
            clipped,
            if text.chars().count() > 600 {
                " […]"
            } else {
                ""
            }
        );
    }
    Ok(())
}

/// `ravel optmem recall <words>`: a compact picture of one term across a
/// soul's whole history, for the notes the wake has compressed away. How often
/// it was said and when, how often it was noted and in which months, the
/// highest merge that still names it, and the latest notes, with the ids
/// `optmem open` takes. Matched as a whole word or phrase, ignoring case.
fn optmem_recall(client: &Client, id: &str, term: &str) -> Result<()> {
    // Read against the soul's own root by raveld, so it is that soul's graph.
    const MEM: &str = "<ravel/NamedGraph/optmem>";
    let ns = ravel::RAVEL_NS;
    let lower = term.to_lowercase();
    let lit = serde_json::to_string(&lower)?;
    let word = "[^A-Za-z0-9_]";
    let re = serde_json::to_string(&format!("(^|{word}){}($|{word})", regex_escape(&lower)))?;
    let hit =
        |var: &str| format!("FILTER(CONTAINS(LCASE({var}), {lit}) && REGEX({var}, {re}, \"i\"))");
    let q = |sparql: String| -> Result<Vec<Value>> {
        let v = client.post(
            &format!("/ravel/{id}/query"),
            Some(serde_json::json!({ "query": format!("PREFIX ravel: <{ns}>\n{sparql}") })),
        )?;
        Ok(v["results"]["bindings"]
            .as_array()
            .cloned()
            .unwrap_or_default())
    };
    let val = |b: &Value, k: &str| b[k]["value"].as_str().unwrap_or("").to_string();
    let notes = q(format!(
        "SELECT ?i ?ts ?x WHERE {{ GRAPH {MEM} {{ ?m ravel:memoryLevel 0 ; ravel:logStart ?i ; ravel:windowStart ?ts ; ravel:memoryText ?x . {} }} }} ORDER BY ?i",
        hit("?x")
    ))?;
    let top = q(format!(
        "SELECT ?a ?b ?x WHERE {{ GRAPH {MEM} {{ ?m ravel:memoryLevel ?l ; ravel:logStart ?a ; ravel:logEnd ?b ; ravel:memoryText ?x . FILTER(?l > 0) {} }} }} ORDER BY DESC(?l) ?a LIMIT 1",
        hit("?x")
    ))?;
    let turns = q(format!(
        "SELECT (COUNT(DISTINCT ?u) AS ?n) (MIN(STR(?ts)) AS ?first) (MAX(STR(?ts)) AS ?last) WHERE {{ GRAPH ?g {{ ?u a ravel:Turn ; ravel:text ?x ; ravel:timestamp ?ts . {} }} }}",
        hit("?x")
    ))?;
    let t = turns.first().cloned().unwrap_or_default();
    let said = val(&t, "n");
    if said.is_empty() || said == "0" {
        println!("«{term}»: never said in this soul's turns.");
    } else {
        println!(
            "«{term}»: said in {said} turns, {} to {}",
            &val(&t, "first")[..10.min(val(&t, "first").len())],
            &val(&t, "last")[..10.min(val(&t, "last").len())]
        );
    }
    if notes.is_empty() {
        println!("  never noted.");
        return Ok(());
    }
    let mut months: std::collections::BTreeMap<String, usize> = Default::default();
    for n in &notes {
        *months
            .entry(val(n, "ts").chars().take(7).collect())
            .or_default() += 1;
    }
    let by: Vec<String> = months.iter().map(|(m, c)| format!("{m} {c}")).collect();
    println!("  noted {} times: {}", notes.len(), by.join(" · "));
    if let Some(b) = top.first() {
        // logEnd is inclusive, as OptMem writes a block id.
        println!(
            "  highest merge naming it: #{}-{} {}",
            val(b, "a"),
            val(b, "b"),
            val(b, "x")
        );
    }
    for n in notes.iter().rev().take(5).rev() {
        println!(
            "  #{} {} {}",
            val(n, "i"),
            short(&val(n, "ts")),
            val(n, "x")
        );
    }
    Ok(())
}

/// Escape a literal for an XPath regex (SPARQL REGEX).
fn regex_escape(s: &str) -> String {
    s.chars()
        .flat_map(|c| {
            if "\\.^$|?*+()[]{}-".contains(c) {
                vec!['\\', c]
            } else {
                vec![c]
            }
        })
        .collect()
}

fn topology(client: &Client, id: &str, conversation: &str, backend: &str) -> Result<()> {
    let v = client.post(
        &format!("/ravel/{id}/topology"),
        Some(serde_json::json!({ "conversation": conversation, "backend": backend })),
    )?;
    println!(
        "[ravel topology] {id} {}: {} of {} stored turns are authored dialogue ({} assistant, {} human, {} peer)",
        v["conversation"].as_str().unwrap_or("?"),
        v["turns"], v["stored_turns"], v["assistant_turns"], v["human_turns"], v["peer_turns"]
    );
    println!(
        "[ravel topology] {} mentions, {} relations ({} retractions), {} statements stored in {} s",
        v["mentions"], v["relations"], v["retractions"], v["statements"], v["seconds"]
    );
    println!(
        "[ravel topology] true order scores {} times the shuffled order; mention finder: {}, version {}",
        v["permutation_gate"],
        v["backend"].as_str().unwrap_or("?"),
        v["version"].as_str().unwrap_or("?")
    );
    if let Some(authors) = v["by_assistant_author"].as_object() {
        for (author, s) in authors {
            println!(
                "[ravel topology]   after {author}: {} pairs, assistant open flux {} on average, next human turn's structural gain {}",
                s["pairs"], s["mean_assistant_f_open"], s["mean_human_delta_s"]
            );
        }
    }
    Ok(())
}

fn import(client: &Client, id: &str, dir: &str) -> Result<()> {
    let abs = std::path::Path::new(dir)
        .canonicalize()
        .with_context(|| format!("{dir} does not exist"))?;
    let v = client.post(
        &format!("/ravel/{id}/import"),
        Some(serde_json::json!({ "path": abs.display().to_string() })),
    )?;
    let s = &v["summary"];
    let export = v["export"].as_str().unwrap_or("?");
    if v["status"] == "copied" {
        println!(
            "[ravel import] {id} {export}: copied ({} file(s), {} bytes)",
            v["files"], v["bytes"]
        );
    } else {
        println!("[ravel import] {id} {export}: already imported, nothing copied");
    }
    println!(
        "[ravel import] {id} claude.ai: {} export(s) → ingested {} conversation(s), {} turns ({} already current)",
        s["claude_ai_exports"], s["claude_ai_conversations"], s["claude_ai_turns"], s["claude_ai_skipped"]
    );
    if let Some(f) = s["claude_ai_failed"].as_array().filter(|f| !f.is_empty()) {
        for x in f {
            eprintln!("[ravel import] FAILED {}", x.as_str().unwrap_or("?"));
        }
        std::process::exit(1);
    }
    Ok(())
}

fn sync(client: &Client, id: &str, sessions_dir: Option<&str>) -> Result<()> {
    let body = sessions_dir.map(|d| {
        let abs = std::path::Path::new(d)
            .canonicalize()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| d.to_string());
        serde_json::json!({ "sessions_dir": abs })
    });
    let v = client.post(&format!("/ravel/{id}/sync"), body)?;
    let s = &v["summary"];
    println!(
        "[ravel sync] {id} claude-code: mirrored {} (unchanged {}) → ingested {} session(s) ({} skipped unchanged), {} turns, {} emojikeys",
        s["mirrored"], s["unchanged"], s["sessions"], s["skipped"], s["turns"], s["keys"]
    );
    let agy_any = [
        "agy_mirrored",
        "agy_unchanged",
        "agy_sessions",
        "agy_skipped",
    ]
    .iter()
    .map(|k| s[k].as_u64().unwrap_or(0))
    .sum::<u64>();
    if agy_any > 0 {
        println!(
            "[ravel sync] {id} agy:         mirrored {} (unchanged {}) → ingested {} conversation(s) ({} skipped unchanged), {} turns, {} spine gap(s)",
            s["agy_mirrored"], s["agy_unchanged"], s["agy_sessions"], s["agy_skipped"], s["agy_turns"], s["agy_gaps"]
        );
    }
    for k in ["failed", "agy_lossy", "agy_unattributed", "agy_failed"] {
        if let Some(list) = s[k].as_array() {
            if !list.is_empty() {
                println!(
                    "[ravel sync] {id} {}: {}",
                    k.trim_start_matches("agy_"),
                    list.iter()
                        .filter_map(|v| v.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            }
        }
    }
    Ok(())
}

/// A soul's memory pass in words, or `None` before the first one.
fn memory_line(m: &Value) -> Option<String> {
    let last = m["last"].as_str()?;
    let when = m["last_pass"].as_str().map(short).unwrap_or_default();
    Some(match m["error"].as_str() {
        Some(e) => format!(
            "{when}: FAILED — {e}; next try after {}",
            m["retry_after"].as_str().map(short).unwrap_or_default()
        ),
        None => format!("{when}: {last}"),
    })
}

/// `ravel status <soul>`: the health check, the store's counts and the
/// memory, in one place. Exit 1 when the health check wants attention.
fn soul_status(client: &Client, id: &str) -> Result<()> {
    let v = client.get(&format!("/ravel/{id}/health"))?;
    println!("[ravel status] {id} {}", v["path"].as_str().unwrap_or("?"));
    for f in v["findings"].as_array().unwrap_or(&Vec::new()) {
        println!(
            "  {}{}",
            if f["attention"].as_bool().unwrap_or(false) {
                "ATTENTION — "
            } else {
                ""
            },
            f["line"].as_str().unwrap_or("")
        );
    }
    let attention = v["attention"].as_bool().unwrap_or(false);
    if let Ok(st) = client.get(&format!("/ravel/{id}/stats")) {
        println!(
            "  store: {} turns ({} dated, {} to {}), {} quads in {} graphs, {} unasserted claims",
            st["turns"],
            st["dated_turns"],
            st["earliest"].as_str().map(short).unwrap_or_default(),
            st["latest"].as_str().map(short).unwrap_or_default(),
            st["quads"],
            st["graphs"],
            st["claims"]
        );
    }
    if let Ok(p) = client.get(&format!("/ravel/{id}/memory-progress")) {
        println!(
            "  memory: {} notes, {} merges ({} due), {} of {} turns read",
            p["memories"], p["blocks"], p["pending_blocks"], p["turns_read"], p["turns"]
        );
    }
    let souls = client.get("/ravel/stores")?;
    if let Some(m) = souls
        .as_array()
        .and_then(|a| a.iter().find(|s| address(s).as_deref() == Some(id)))
        .and_then(|s| memory_line(&s["memory"]))
    {
        println!("  last memory pass {m}");
    }
    println!(
        "  verdict: {}",
        if attention {
            "ATTENTION (see above)"
        } else {
            "OK"
        }
    );
    if attention {
        std::process::exit(1);
    }
    Ok(())
}

/// `ravel optmem check`: every failure by name; exit 1 on any.
fn optmem_check(client: &Client, id: &str) -> Result<()> {
    let v = client.get(&format!("/ravel/{id}/memory-check"))?;
    let c = &v["check"];
    println!(
        "[ravel optmem check] {id}: {} notes, {} merges, {} turn links, {} wake lines",
        c["notes"], c["blocks"], c["turn_links"], c["wake_lines"]
    );
    let failures = c["failures"].as_array().cloned().unwrap_or_default();
    for f in &failures {
        println!("  FAILED: {}", f.as_str().unwrap_or("?"));
    }
    if failures.is_empty() {
        println!("  every check passed");
        return Ok(());
    }
    std::process::exit(1);
}

/// Whether a word given to `query` is SPARQL text rather than a query's
/// name. A name is one word: no space, no brace, no `?variable`.
fn is_sparql_text(s: &str) -> bool {
    s.contains(char::is_whitespace) || s.contains('{') || s.trim_start().starts_with('?')
}

/// `ravel query '<id>' [k=v ...]`: fetch the stored query from the caller's
/// soul through gitlexd, parameters bound there, never pasted here; run it
/// only when its service is ravel.
fn stored_query(client: &Client, id: &str, qid: &str, params: &[&str], json: bool) -> Result<()> {
    // Another service's query is refused before its parameters are asked
    // for: telling someone to give image=<iri> to a query ravel will never
    // run sends them the wrong way. The list knows each query's service.
    if let Ok(list) = client.gitlexd().get(&format!("/git-lex/{id}/query")) {
        let other = list["queries"]
            .as_array()
            .into_iter()
            .flatten()
            .find_map(|q| {
                (q["id"].as_str() == Some(qid))
                    .then(|| {
                        q["service"]
                            .as_str()
                            .filter(|s| *s != "ravel")
                            .map(str::to_string)
                    })
                    .flatten()
            });
        if let Some(service) = other {
            eprintln!("This query runs against {service}. Ravel runs only ravel queries.\nRun it with: syrinx query '{qid}'");
            std::process::exit(2);
        }
    }
    let mut p = serde_json::Map::new();
    for kv in params {
        let (k, v) = kv.split_once('=').ok_or_else(|| {
            anyhow!("{kv:?} is not a parameter. Parameters are name=value, for example since=2026-11-01.")
        })?;
        if k.is_empty() {
            anyhow::bail!("{kv:?} has no parameter name before the =.");
        }
        p.insert(k.to_string(), Value::String(v.to_string()));
    }
    let q = client
        .gitlexd()
        .post(
            // The id goes in the body: `<` cannot go in an address. A bare
            // name is refused by gitlexd, with the quoted form to copy.
            &format!("/git-lex/{id}/query"),
            Some(serde_json::json!({ "id": qid, "params": p })),
        )
        .with_context(|| format!("gitlexd could not give stored query {qid}"))?;
    let qid = q["id"].as_str().unwrap_or(qid);
    let service = q["service"].as_str().unwrap_or("");
    if service != "ravel" {
        let service = if service.is_empty() {
            "(no service)"
        } else {
            service
        };
        eprintln!("This query runs against {service}. Ravel runs only ravel queries.\nRun it with: syrinx query '{qid}'");
        std::process::exit(2);
    }
    let sparql = q["sparql"]
        .as_str()
        .ok_or_else(|| anyhow!("gitlexd answered for {qid} with no SPARQL text"))?;
    query(client, id, sparql, json)
}

/// `ravel query` with no id: the stored queries the caller's soul has.
fn stored_list(client: &Client, id: &str) -> Result<()> {
    let v = client
        .gitlexd()
        .get(&format!("/git-lex/{id}/query"))
        .context("gitlexd could not list the stored queries")?;
    let list = v["queries"]
        .as_array()
        .or_else(|| v.as_array())
        .cloned()
        .unwrap_or_default();
    for q in &list {
        let params: Vec<&str> = q["parameters"]
            .as_array()
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        println!(
            "  {:<36} {:<10} {}{}",
            q["id"].as_str().unwrap_or("?"),
            q["service"].as_str().unwrap_or("(none)"),
            q["title"].as_str().unwrap_or(""),
            if params.is_empty() {
                String::new()
            } else {
                format!("  [{}]", params.join(", "))
            }
        );
    }
    println!(
        "[{} stored quer{}] run one with: ravel query '<id>' [name=value ...]",
        list.len(),
        if list.len() == 1 { "y" } else { "ies" }
    );
    Ok(())
}

fn query(client: &Client, id: &str, q: &str, json: bool) -> Result<()> {
    let v = client.post(
        &format!("/ravel/{id}/query"),
        Some(serde_json::json!({ "query": q })),
    )?;
    for n in v["notes"].as_array().into_iter().flatten() {
        eprintln!("note: {}", n.as_str().unwrap_or(""));
    }
    if json {
        let mut out = v.clone();
        if let Some(o) = out.as_object_mut() {
            o.remove("notes");
        }
        println!("{}", serde_json::to_string_pretty(&out)?);
        return Ok(());
    }
    if let Some(b) = v["boolean"].as_bool() {
        println!("{b}");
        return Ok(());
    }
    if let Some(triples) = v["triples"].as_array() {
        for t in triples {
            println!("{}", t.as_str().unwrap_or(""));
        }
        return Ok(());
    }
    let vars: Vec<&str> = v["head"]["vars"]
        .as_array()
        .map(|a| a.iter().filter_map(|x| x.as_str()).collect())
        .unwrap_or_default();
    let rows = v["results"]["bindings"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    for row in &rows {
        let cells: Vec<String> = vars
            .iter()
            .map(|var| {
                let t = &row[*var];
                match t["type"].as_str() {
                    Some("uri") => format!("{var}=<{}>", t["value"].as_str().unwrap_or("")),
                    Some(_) => format!("{var}={}", t["value"].as_str().unwrap_or("")),
                    None => format!("{var}="),
                }
            })
            .collect();
        println!("  {}", cells.join("   "));
    }
    println!("[{} row(s)]", rows.len());
    Ok(())
}

/// `ravel sparql help`: what a query can ask, read from the ontology built
/// into this binary, so it can never drift from what ravel declares. The
/// layout and the examples are what the ontology cannot say, and what a first
/// query trips on: without `GRAPH`, nothing matches.
fn query_help() -> Result<String> {
    use oxigraph::io::{RdfFormat, RdfParser};
    use oxigraph::model::{Term, TermRef};
    use std::collections::BTreeMap;
    const TTL: &str = include_str!("../../ontology/ravel/ravel.ttl");
    const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
    const COMMENT: &str = "http://www.w3.org/2000/01/rdf-schema#comment";
    const DOMAIN: &str = "http://www.w3.org/2000/01/rdf-schema#domain";
    const RANGE: &str = "http://www.w3.org/2000/01/rdf-schema#range";
    let ns = ravel::RAVEL_NS;
    #[derive(Default)]
    struct Term_ {
        kind: String,
        comment: String,
        domain: String,
        range: String,
    }
    let mut terms: BTreeMap<String, Term_> = BTreeMap::new();
    let local = |t: &Term| -> String {
        match t.as_ref() {
            TermRef::NamedNode(n) => {
                let s = n.as_str();
                s.rsplit(['/', '#']).next().unwrap_or(s).to_string()
            }
            TermRef::Literal(l) => l.value().to_string(),
            _ => String::new(),
        }
    };
    for q in RdfParser::from_format(RdfFormat::Turtle).for_slice(TTL.as_bytes()) {
        let q = q.context("ravel.ttl does not parse")?;
        let oxigraph::model::NamedOrBlankNode::NamedNode(subj) = &q.subject else {
            continue;
        };
        let Some(name) = subj.as_str().strip_prefix(ns) else {
            continue;
        };
        let e = terms.entry(name.to_string()).or_default();
        match q.predicate.as_str() {
            RDF_TYPE => e.kind = local(&q.object),
            COMMENT => e.comment = local(&q.object),
            DOMAIN => e.domain = local(&q.object),
            RANGE => e.range = local(&q.object),
            _ => {}
        }
    }
    // A comment's first sentence, which is its claim; the rest is detail.
    // "e.g." and "i.e." are not the end of a sentence.
    let first = |c: &str| -> String {
        let mut from = 0;
        while let Some(i) = c[from..].find(". ").map(|i| i + from) {
            if !(c[..i].ends_with("e.g") || c[..i].ends_with("i.e")) {
                return c[..=i].trim().to_string();
            }
            from = i + 2;
        }
        c.trim().to_string()
    };
    let mut out = String::from(
        "ravel sparql help: what the transcript graph holds, and how to ask it.\n\n\
         VOCABULARY (from ravel's ontology; prefix ravel: <https://subtexture.org/ontology/ravel/>)\n",
    );
    let classes: Vec<&String> = terms
        .iter()
        .filter(|(_, t)| t.kind == "Class")
        .map(|(n, _)| n)
        .collect();
    let mut groups: Vec<(String, String)> = classes
        .iter()
        .map(|c| {
            (
                (*c).clone(),
                format!("ravel:{c}: {}", first(&terms[*c].comment)),
            )
        })
        .collect();
    // ravel:relatedToId lands on any Thing (it is Subtexture's one link
    // property under ravel's own name), so it has no ravel class to sit under.
    groups.push((
        "Thing".into(),
        "Links, on any ravel thing (the same property as subtexture:relatedToId)".into(),
    ));
    groups.push((
        String::new(),
        "Reader annotations: what a reader found in a turn, as W3C annotations (oa:, prov:)".into(),
    ));
    for (class, heading) in &groups {
        out += &format!("\n  {heading}\n");
        for (n, t) in &terms {
            if !t.kind.ends_with("Property") || t.domain != *class {
                continue;
            }
            if class.is_empty() && (classes.contains(&&t.domain) || t.domain == "Thing") {
                continue;
            }
            out += &format!("    ravel:{n} ({}): {}\n", t.range, first(&t.comment));
        }
    }
    out += r#"
WHERE THINGS ARE STORED (each soul has its own store; `ravel sparql <soul> ...`)
  A pattern outside GRAPH sees every graph in the store at once. Write
  GRAPH only to narrow a question to one graph, or to learn which graph a
  thing is in (GRAPH ?g { ... }).
  - Each transcript is its own graph.
  - A name from the shared base works too: subtexture:Thing finds turns and
    memory, subtexture:relatedToId finds ravel:relatedToId. A base name
    inside FILTER is compared as written and matches nothing; ravel prints
    a note when a query has one.
  - Every address starts with the soul's own root,
    https://subtexture.org/<squad>/<username>/ (`ravel souls` prints it), and
    ravel's things sit under ravel/<Class>/<id> below it, for example
    https://subtexture.org/7r1pl3f0rc3/spacegoat/ravel/Turn/<event id>.
  - A short address is read against that root, so <ravel/Turn/<event id>>
    and GRAPH <ravel/NamedGraph/optmem> work on any soul as written.
  - optmem is the graph <ravel/NamedGraph/optmem>. A note (memoryLevel 0)
    links to each turn it was written from, and a merge to its two halves,
    with <https://subtexture.org/ontology/ravel/relatedToId>.
  - Each graph is described in the store's unnamed graph: its class
    (ravel:TranscriptGraph or ravel:MemoryGraph), ravel:owner and
    ravel:visibility. `SELECT ?g WHERE { ?g a subtexture:NamedGraph }`
    lists them.

THREE QUERIES THAT WORK AS WRITTEN
  Who wrote this soul's turns, and how often:
    PREFIX ravel: <https://subtexture.org/ontology/ravel/>
    SELECT ?author (COUNT(?t) AS ?turns)
    WHERE { ?t a ravel:Turn ; ravel:author ?author }
    GROUP BY ?author ORDER BY DESC(?turns)
  (An author is "username-on-model" when the record names the model, else
  the bare username; a person is always bare. One soul on every model:
  FILTER(?author = "s3lk13" || STRSTARTS(?author, "s3lk13-on-")).)

  One day's turns, in order:
    PREFIX ravel: <https://subtexture.org/ontology/ravel/>
    SELECT ?ts ?role (SUBSTR(?text, 1, 80) AS ?start)
    WHERE { GRAPH ?g { ?t a ravel:Turn ; ravel:timestamp ?ts ;
                         ravel:role ?role ; ravel:text ?text .
                       FILTER(STRSTARTS(STR(?ts), "2026-11-11")) } }
    ORDER BY ?ts LIMIT 50

  An optmem note, with the turns it was written from (note #12):
    PREFIX ravel: <https://subtexture.org/ontology/ravel/>
    SELECT ?note ?ts (SUBSTR(?said, 1, 80) AS ?start) WHERE {
      GRAPH <ravel/NamedGraph/optmem> {
        ?m ravel:memoryLevel 0 ; ravel:logStart 12 ;
           ravel:memoryText ?note ; ravel:relatedToId ?t }
      GRAPH ?g { ?t ravel:timestamp ?ts ; ravel:text ?said } }
    ORDER BY ?ts
"#;
    Ok(out)
}

#[cfg(test)]
mod tests {
    #[test]
    fn query_tells_sparql_text_from_a_stored_querys_name() {
        for text in [
            "SELECT ?t WHERE { ?t a ?c }",
            "select*{?s ?p ?o}",
            "PREFIX ravel: <x>",
            "ASK{}",
            "?t",
        ] {
            assert!(super::is_sparql_text(text), "{text:?} is text");
        }
        for name in [
            "<soul/Query/recent>",
            "<copia/Query/being-description>",
            "recent",
            "since=2026-11-01",
        ] {
            assert!(
                !super::is_sparql_text(name),
                "{name:?} is a name or a parameter"
            );
        }
    }

    #[test]
    fn a_span_drops_only_a_repeated_year() {
        assert_eq!(super::span("2026-04-03", "2026-04-08"), "2026-04-03..04-08");
        assert_eq!(
            super::span("2025-12-30", "2026-01-02"),
            "2025-12-30..2026-01-02"
        );
        assert_eq!(super::span("2026-04-03", "2026-04-03"), "2026-04-03");
    }

    #[test]
    fn query_help_names_every_declared_property_with_its_description() {
        let h = super::query_help().unwrap();
        let ttl = include_str!("../../ontology/ravel/ravel.ttl");
        for line in ttl.lines() {
            let Some(rest) = line.strip_prefix("ravel:") else {
                continue;
            };
            if line.contains("Property ;") {
                let name = rest.split_whitespace().next().unwrap();
                assert!(h.contains(&format!("ravel:{name} (")), "{name} missing");
            }
        }
        assert!(!h.contains("): \n"), "a property without a description");
        assert!(h.contains("GRAPH ?g"));
    }
    #[test]
    fn topology_takes_gliner_and_nothing_else_takes_a_flag() {
        assert!(!super::has_unknown_flag(&[
            "topology", "latest", "--gliner"
        ]));
        assert!(!super::has_unknown_flag(&[
            "topology", "mysoul", "latest", "--gliner"
        ]));
        assert!(super::has_unknown_flag(&["topology", "--gliner", "latest"]));
        assert!(super::has_unknown_flag(&["topology", "latest", "--other"]));
        assert!(super::has_unknown_flag(&["optmem", "--help"]));
        assert!(super::has_unknown_flag(&["status", "--gliner"]));
        assert!(!super::has_unknown_flag(&["status", "mysoul"]));
    }
}
