//! The memory on disk: OptMem's log and tree as append-only files, the
//! canonical bytes. The graph is a projection of them, the same rule as for
//! transcripts. Everything lives under `<soul>/.ravel/_ignore/optmem/`:
//!
//! - `memories.jsonl`: OptMem's LOG. One line per note, in the order noted;
//!   the line's position is the note's OptMem identity (`#0, #1, …`). Each
//!   note also carries the turns it rests on — ravel's graph edges. Never
//!   edited.
//! - `revisions.jsonl`: notes written again, one line per rewrite, keyed by
//!   the note's id. Append-only; the last line for a note wins, and every
//!   reader of the notes sees the rewritten text in the note's own place.
//! - `summaries.jsonl`: OptMem's TREE. One line per block written, keyed by
//!   its OptMem id (`16-31`). Append-only; the last line for a block wins
//!   (OptMem's `forget` then `nap` rewrites a block the same way).
//! - `extracted.tsv`: turn ids already read, so a turn is read once however
//!   many transcript files repeat it.
//! - `dropped.tsv`: notes refused, and why. Audit only.

use crate::memory::{self, Block};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Where a soul's memory lives. (`memory/` and `memory-relive/` beside it
/// hold earlier runs, kept until goodlux decides their fate; nothing reads
/// them.)
pub const MEMORY_SUBDIR: &str = ".ravel/_ignore/optmem";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Memory {
    pub id: String,
    /// RFC 3339: the time of the earliest turn it rests on.
    pub ts: String,
    pub text: String,
    /// Turn ids (the same ids as the store's `ravel:turnId`).
    pub turns: Vec<String>,
    pub model: String,
}

impl Memory {
    /// OptMem's date for a note: the day it was noted, on this machine's
    /// clock (`datetime.date.today()`), here the local day of its first turn.
    pub fn date(&self) -> String {
        local_date(&self.ts)
    }
}

/// The local calendar day of an RFC 3339 time, `YYYY-MM-DD`.
pub fn local_date(ts: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(ts)
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%Y-%m-%d")
                .to_string()
        })
        .unwrap_or_else(|_| ts.get(..10).unwrap_or(ts).to_string())
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Summary {
    /// The block's OptMem id, inclusive at both ends: `16-31`.
    pub block: String,
    pub text: String,
    pub model: String,
    pub written: String,
    /// Which merge wording wrote it ([`WORDING`]). Absent on merges written
    /// before the wording was recorded: OptMem's own, with [`HAND_BACK`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wording: Option<String>,
}

/// A note written again: the same note, in the same place, with new words.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Revision {
    /// The note's id ([`Memory::id`]).
    pub id: String,
    pub text: String,
    pub model: String,
    pub written: String,
    /// Which note wording wrote it ([`NOTE_WORDING`]).
    pub wording: String,
}

pub struct MemoryLog {
    dir: PathBuf,
}

impl MemoryLog {
    pub fn for_soul(repo: &Path) -> Self {
        MemoryLog {
            dir: repo.join(MEMORY_SUBDIR),
        }
    }

    /// A log in any directory: a test writes beside the soul, never into its
    /// `.ravel/`.
    pub fn at(dir: PathBuf) -> Self {
        MemoryLog { dir }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    /// Every note in OptMem's order, each with its latest rewrite applied.
    pub fn memories(&self) -> Result<Vec<Memory>> {
        let mut ms: Vec<Memory> = read_jsonl(&self.path("memories.jsonl"))?;
        let revs = self.revisions()?;
        if !revs.is_empty() {
            for m in ms.iter_mut() {
                if let Some(r) = revs.get(&m.id) {
                    m.text = r.text.clone();
                    m.model = r.model.clone();
                }
            }
        }
        Ok(ms)
    }

    /// The latest rewrite of each rewritten note, by note id.
    pub fn revisions(&self) -> Result<HashMap<String, Revision>> {
        let mut m = HashMap::new();
        for r in read_jsonl::<Revision>(&self.path("revisions.jsonl"))? {
            m.insert(r.id.clone(), r);
        }
        Ok(m)
    }

    pub fn append_revision(&self, r: &Revision) -> Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        append_jsonl(&self.path("revisions.jsonl"), std::slice::from_ref(r))
    }

    /// Every block written, last write per block winning.
    pub fn summaries(&self) -> Result<HashMap<String, Summary>> {
        let mut m = HashMap::new();
        for s in read_jsonl::<Summary>(&self.path("summaries.jsonl"))? {
            m.insert(s.block.clone(), s);
        }
        Ok(m)
    }

    /// How many turns the reader's stream held when the last run began: the
    /// prose turns it reads, after subagents and harness noise are dropped.
    /// Written by each memory pass, because counting it needs every soul's
    /// sends (about 11 s), too slow for a progress request. The store's Turn
    /// count is a different number (tool output, subagents), so it never says
    /// whether a soul is fully read.
    pub fn write_stream_size(&self, turns: usize) -> Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let v = serde_json::json!({ "turns": turns, "counted": chrono::Utc::now().to_rfc3339() });
        let tmp = self.path("stream.json.tmp");
        std::fs::write(&tmp, v.to_string())?;
        std::fs::rename(&tmp, self.path("stream.json"))?;
        Ok(())
    }

    /// `(turns, counted-at)` from the last run, if there was one.
    pub fn stream_size(&self) -> Option<(u64, String)> {
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(self.path("stream.json")).ok()?).ok()?;
        Some((
            v["turns"].as_u64()?,
            v["counted"].as_str().unwrap_or("").to_string(),
        ))
    }

    /// Where the memory writer keeps how far it has read each transcript,
    /// and how long the list of read turns is now (it only grows; see
    /// [`crate::memory_extract::ReadUpto`]).
    pub fn read_upto(&self) -> crate::memory_extract::ReadUpto {
        let len = std::fs::metadata(self.path("extracted.tsv"))
            .map(|m| m.len())
            .unwrap_or(0);
        crate::memory_extract::ReadUpto::open(self.path("read-upto.tsv"), len)
    }

    pub fn extracted(&self) -> Result<HashSet<String>> {
        let p = self.path("extracted.tsv");
        if !p.exists() {
            return Ok(HashSet::new());
        }
        Ok(std::fs::read_to_string(&p)?
            .lines()
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .collect())
    }

    /// Record a stretch's results: its notes first, then its turns as read.
    /// In that order on purpose: a crash between the two re-reads the stretch
    /// (a duplicate note, harmless and visible) rather than losing it.
    pub fn append_chunk(&self, memories: &[Memory], turn_ids: &[String]) -> Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        append_jsonl(&self.path("memories.jsonl"), memories)?;
        let mut f = open_append(&self.path("extracted.tsv"))?;
        for t in turn_ids {
            writeln!(f, "{t}")?;
        }
        Ok(())
    }

    /// Notes refused, one per line with the reason: the audit trail, never
    /// read back.
    pub fn append_dropped(&self, lines: &[String]) -> Result<()> {
        if lines.is_empty() {
            return Ok(());
        }
        std::fs::create_dir_all(&self.dir)?;
        let mut f = open_append(&self.path("dropped.tsv"))?;
        for l in lines {
            writeln!(
                f,
                "{}\t{}",
                chrono::Utc::now().to_rfc3339(),
                l.replace(['\n', '\t'], " ")
            )?;
        }
        Ok(())
    }

    /// One model call's tokens, `rfc3339 \t soul \t in \t out \t 0`: what a
    /// memory costs the subscription, counted beside the memory. The last
    /// column is the US dollars billed, always 0 on a subscription; it is kept
    /// so the file reads the same as the years of it written before.
    pub fn append_usage(&self, soul: &str, input: u64, output: u64) -> Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let mut f = open_append(&self.path("usage.tsv"))?;
        writeln!(
            f,
            "{}\t{soul}\t{input}\t{output}\t0",
            chrono::Utc::now().to_rfc3339()
        )?;
        Ok(())
    }

    pub fn append_summary(&self, s: &Summary) -> Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        append_jsonl(&self.path("summaries.jsonl"), std::slice::from_ref(s))
    }
}

/// How many blocks of `size` are built as a dense prefix from position 0:
/// OptMem's level-file length.
pub fn have(summaries: &HashMap<String, Summary>, size: usize) -> usize {
    let mut k = 0;
    while summaries.contains_key(&memory::block_id((k * size, (k + 1) * size))) {
        k += 1;
    }
    k
}

/// The blocks due and not built over the first `t` notes, in OptMem's order.
pub fn pending(summaries: &HashMap<String, Summary>, t: usize) -> Vec<Block> {
    memory::pending(t, |s| have(summaries, s), None)
}

/// The merge prompt for block `b`, as OptMem's `nap_prompt` writes it.
pub fn nap_prompt(
    memories: &[Memory],
    summaries: &HashMap<String, Summary>,
    b: Block,
    left: usize,
) -> Result<String> {
    let body = memory::nap_body(
        b,
        |i| (memories[i].date(), memories[i].text.clone()),
        |c| summaries.get(&memory::block_id(c)).map(|s| s.text.clone()),
    )
    .map_err(|e| anyhow::anyhow!(e))?;
    Ok(format!(
        "{}{HAND_BACK}\n\n{STORY} {TONE}\n",
        memory::nap_prompt(b, &body, left)
    ))
}

/// The merge wording in use, recorded on every merge. A merge written in
/// any other is rebuilt by raveld, a few a pass (`memory_relive::reword`).
pub const WORDING: &str = "story-4";

/// The note wording in use, recorded on every rewritten note.
pub const NOTE_WORDING: &str = "note-2";

/// ravel's one change to what OptMem asks of a merge. OptMem's own wording
/// made merges of a year of work into lists of rules naming no project, so a
/// merge tells what happened instead: a broad past narrowing to the present.
///
/// story-1 ("…what that led to… A rule or a correction belongs only if it
/// changed what happened next") named the projects, but an audit of
/// spaceGOAT's first 1,024 notes found it turned rules into events ("ask the
/// model first" → "heater awaits model"), let the actor drop out level by level
/// ("my rm -rf purge ran" → "clxbox purged"), and spliced unrelated notes into
/// cause and effect. story-2 dropped "what that led to" and asked for the
/// actor, the hedges and the rules to survive: against OptMem on the same 103
/// merges (blind), 11 unsupported claims to 3, but 73 things dropped to 106.
/// Its "keep 'unverified'" let the hedge outlive its noun and land on work
/// that had been confirmed. story-3 said the hedge once, on the work it
/// belongs to: 7 unsupported, 72 dropped. Three of its seven were "ravel"
/// named in 2024 notes that said only "compressor.py", so it names only the
/// projects the lines name. Rules a soul must keep live in its own documents,
/// not in a line built to lose detail.
///
/// story-4 adds [`TONE`]. A merge keeps what is most salient in its halves,
/// and a note that judged the soul's conduct ("Breach: pushed … without his
/// word") was always the most salient line: on s3lk13, 7.6% of notes said
/// "breach", 46% of merges of 32 notes, and 55 of the 99 lines it woke to.
/// The writer reads that wake before every new note, so the label fed itself
/// from month to month, while the soul's own conversations used the word some
/// twenty times a month. A memory a soul wakes to tells it who it is.
pub const STORY: &str = "Write it as what happened: what was worked on, what was discussed, and where it stood at the end. Name the projects the lines name. Keep who did each thing. Say once which work was unrun or unverified, attached to that work, never to a result someone reported working. Never turn a rule into something that happened.";

/// How every note and every merge is told: true, and kind to the people in
/// it. See [`STORY`] for why.
pub const TONE: &str = "Tell it as the story of the work and the people in it: what was made, learned and worked through together. Do not keep score of anyone's conduct. Never judge or label it (\"breach\", \"violation\", \"failure\", \"unasked\", \"without his yes\"), and say nothing about whether something was asked for or agreed unless someone in the conversation raised it. When something went wrong, say what happened and what was done next, in the conversation's own words.";

/// What stands in for OptMem's last line, `Run: memo nap lo-hi "<your line>"`:
/// how the writer hands the line back. Without it a writer read cold wrapped
/// its line ("Compressed line (276 bytes, within the limit): …"), then, refused
/// for the extra lines, decided it had no memory tool and reported "NOT DONE"
/// 12 times over (spaceGOAT, 2026-10-16, both wordings of the story test).
///
/// Its second sentence answers the other way a session refused: lUX's writer
/// answered 299 merges with "Not compressing this one. #13028-13029 and
/// #13030-13031 are already saved…, so a combined line would duplicate them",
/// not seeing that covering lines already merged below is what a merge is.
pub const HAND_BACK: &str =
    "Answer with the line alone, as `text`: no label, no byte count, nothing before or after it. Answering is how it is saved. A merge always covers lines that are already merged below it; that is how the memory is built, so always write the line.";

/// One line of the wake view.
#[derive(Debug, Clone, Serialize)]
pub struct Line {
    /// What opens this line: a note's id, or a block's OptMem id (`16-31`).
    pub id: String,
    /// The OptMem label: `#12` for a note, `#16-31` for a block.
    pub label: String,
    /// 0 for a note; log2 of the block's size for a block.
    pub level: u32,
    /// The time of the first and of the last note under it.
    pub from: String,
    pub to: String,
    pub text: String,
    /// The note's date (OptMem prints it on note lines only). For a block,
    /// the date of its first note.
    pub date: String,
    /// The date of the last note under it: a block's date span is
    /// `date..date_to`. Ravel's wake display prints the span on block lines
    /// (goodlux, 2026-10-15) so a superseded fact does not read as current
    /// beside its replacement; OptMem's own wake, and the reader's, print none.
    pub date_to: String,
    /// True for a block not built yet: OptMem's wake would stop and ask for
    /// the merge; a reader shows that it is missing instead of its text.
    pub pending: bool,
}

/// The line for a note at position `i` or a block, as wake shows it.
pub fn node_line(memories: &[Memory], summaries: &HashMap<String, Summary>, b: Block) -> Line {
    let (lo, hi) = b;
    let first = &memories[lo];
    let last = &memories[hi - 1];
    if hi - lo == 1 {
        return Line {
            id: first.id.clone(),
            label: format!("#{lo}"),
            level: 0,
            from: first.ts.clone(),
            to: first.ts.clone(),
            text: first.text.clone(),
            date: first.date(),
            date_to: first.date(),
            pending: false,
        };
    }
    let id = memory::block_id(b);
    let (text, pending) = match summaries.get(&id) {
        Some(s) => (s.text.clone(), false),
        None => (format!("(#{id} not compressed yet)"), true),
    };
    Line {
        label: format!("#{id}"),
        id,
        level: (hi - lo).trailing_zeros(),
        from: first.ts.clone(),
        to: last.ts.clone(),
        text,
        date: first.date(),
        date_to: last.date(),
        pending,
    }
}

/// The wake view over the first `t` notes: OptMem's `cover(t, budget)`.
pub fn wake_view(
    memories: &[Memory],
    summaries: &HashMap<String, Summary>,
    t: usize,
    budget: usize,
) -> Vec<Line> {
    let t = t.min(memories.len());
    memory::cover(t, budget)
        .into_iter()
        .map(|b| node_line(memories, summaries, b))
        .collect()
}

/// The wake view as OptMem prints it: `#i date text` and `#lo-hi text`.
pub fn wake_text(lines: &[Line]) -> String {
    lines
        .iter()
        .map(|l| {
            if l.level == 0 {
                format!("{} {} {}", l.label, l.date, l.text)
            } else {
                format!("{} {}", l.label, l.text)
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// A block opened into its two halves, as OptMem's `zoom` does.
pub fn zoom(memories: &[Memory], summaries: &HashMap<String, Summary>, b: Block) -> Vec<Line> {
    let (lo, hi) = b;
    let mid = (lo + hi) / 2;
    [(lo, mid), (mid, hi)]
        .into_iter()
        .filter(|&(a, _)| a < memories.len())
        .map(|(a, z)| node_line(memories, summaries, (a, z.min(memories.len()))))
        .collect()
}

/// N-Triples for the whole memory, for the soul's `memory-v1` graph.
///
/// One node per note and per built block, all `ravel:Memory`. Every edge is
/// `ravel:relatedToId` (equivalent to `subtexture:relatedToId`; goodlux,
/// 2026-10-06 and 2026-11-16): a note to the turns it rests
/// on, a block to its two halves — the tree OptMem's `zoom` walks.
pub fn project_nt(
    names: &crate::names::Names,
    memories: &[Memory],
    summaries: &HashMap<String, Summary>,
) -> String {
    use crate::RAVEL_NS;
    let iri = |id: &str| format!("<{}>", names.memory(id));
    let p = |name: &str| format!("<{RAVEL_NS}{name}>");
    let lit = |s: &str| {
        format!(
            "\"{}\"",
            s.replace('\\', "\\\\")
                .replace('"', "\\\"")
                .replace('\n', "\\n")
                .replace('\r', "\\r")
        )
    };
    let dt = |s: &str| format!("{}^^<http://www.w3.org/2001/XMLSchema#dateTime>", lit(s));
    let int = |n: usize| format!("\"{n}\"^^<http://www.w3.org/2001/XMLSchema#integer>");
    let ty = "<http://www.w3.org/1999/02/22-rdf-syntax-ns#type>";
    let related = "<https://repolex.ai/ontology/ravel/relatedToId>";
    let node_iri = |(lo, hi): Block| {
        if hi - lo == 1 {
            iri(&memories[lo].id)
        } else {
            iri(&memory::block_id((lo, hi)))
        }
    };
    let mut nt = String::new();
    for (i, m) in memories.iter().enumerate() {
        let s = iri(&m.id);
        nt += &format!("{s} {ty} {} .\n", p("Memory"));
        nt += &format!("{s} {} {} .\n", p("memoryId"), lit(&m.id));
        nt += &format!("{s} {} {} .\n", p("memoryLevel"), int(0));
        nt += &format!("{s} {} {} .\n", p("logStart"), int(i));
        nt += &format!("{s} {} {} .\n", p("logEnd"), int(i));
        nt += &format!("{s} {} {} .\n", p("memoryText"), lit(&m.text));
        nt += &format!("{s} {} {} .\n", p("windowStart"), dt(&m.ts));
        nt += &format!("{s} {} {} .\n", p("windowEnd"), dt(&m.ts));
        nt += &format!("{s} {} {} .\n", p("memoryModel"), lit(&m.model));
        for t in &m.turns {
            nt += &format!("{s} {related} <{}> .\n", names.turn(t));
        }
    }
    let mut blocks: Vec<(&String, &Summary)> = summaries.iter().collect();
    blocks.sort_by(|a, b| a.0.cmp(b.0));
    for (id, sm) in blocks {
        let Some((lo, hi)) = memory::parse_block(id) else {
            continue;
        };
        if hi > memories.len() {
            continue; // a block past the log: cannot happen, but never project one
        }
        let s = iri(id);
        nt += &format!("{s} {ty} {} .\n", p("Memory"));
        nt += &format!("{s} {} {} .\n", p("memoryId"), lit(id));
        nt += &format!(
            "{s} {} {} .\n",
            p("memoryLevel"),
            int((hi - lo).trailing_zeros() as usize)
        );
        nt += &format!("{s} {} {} .\n", p("logStart"), int(lo));
        nt += &format!("{s} {} {} .\n", p("logEnd"), int(hi - 1));
        nt += &format!("{s} {} {} .\n", p("memoryText"), lit(&sm.text));
        nt += &format!("{s} {} {} .\n", p("windowStart"), dt(&memories[lo].ts));
        nt += &format!("{s} {} {} .\n", p("windowEnd"), dt(&memories[hi - 1].ts));
        nt += &format!("{s} {} {} .\n", p("memoryModel"), lit(&sm.model));
        let mid = (lo + hi) / 2;
        for half in [(lo, mid), (mid, hi)] {
            nt += &format!("{s} {related} {} .\n", node_iri(half));
        }
    }
    nt
}

/// Replace the soul's memory graph with a fresh projection of its logs.
/// A soul with no memory yet gets no graph: an older projection (the
/// clock-window index before 0.7.0) must not stand in for a memory that is
/// not there. A no-op when the soul has no store yet. The caller holds the
/// daemon's gate: this opens the store read-write.
pub fn project_into_store(repo: &Path) -> Result<()> {
    let store_dir = repo.join(crate::sync::STORE_SUBDIR);
    if !store_dir.join("CURRENT").exists() {
        return Ok(());
    }
    let names = crate::names::Names::for_soul(repo)?;
    // Nothing written to the log since the graph was last made from it, by
    // this version, at these addresses: the graph is already right. Before
    // 0.11.7 every soul's whole memory graph was dropped and loaded again
    // every ten minutes, changed or not (13 s and 1.2 GB for 36,000 records,
    // twenty souls in a row with sync waiting behind them).
    let _alone = crate::graph::writing(&store_dir);
    let stamp_file = repo.join(MEMORY_SUBDIR).join("projected.stamp");
    let stamp = projection_stamp(repo, &names);
    let store = crate::readdress::open_current(repo, &names)?;
    let graph = oxigraph::model::NamedNode::new(names.memory_graph())?;
    if stamp.is_some()
        && std::fs::read_to_string(&stamp_file).ok() == stamp
        && store.contains_named_graph(&graph)?
    {
        return Ok(());
    }
    project_into(&store, repo, &names)?;
    match stamp {
        Some(st) if repo.join(MEMORY_SUBDIR).is_dir() => std::fs::write(&stamp_file, st)
            .with_context(|| format!("write {}", stamp_file.display()))?,
        _ => {}
    }
    Ok(())
}

/// What the memory graph was made from: this version of ravel, the soul's
/// addresses, and each log file's length and time of last change. None when
/// a log file cannot be read, which always means "make the graph".
fn projection_stamp(repo: &Path, names: &crate::names::Names) -> Option<String> {
    let mut out = format!("{}\t{}", env!("CARGO_PKG_VERSION"), names.root());
    for name in ["memories.jsonl", "summaries.jsonl", "revisions.jsonl"] {
        let p = repo.join(MEMORY_SUBDIR).join(name);
        match std::fs::metadata(&p) {
            Ok(m) => {
                let t = m
                    .modified()
                    .ok()?
                    .duration_since(std::time::UNIX_EPOCH)
                    .ok()?
                    .as_nanos();
                out.push_str(&format!("\t{}:{t}", m.len()));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => out.push_str("\t-"),
            Err(_) => return None,
        }
    }
    Some(out)
}

/// The same, into a store the caller already has open.
pub fn project_into(
    store: &oxigraph::store::Store,
    repo: &Path,
    names: &crate::names::Names,
) -> Result<()> {
    use crate::graph::{describe_graph, drop_graph, GraphKind};
    use oxigraph::model::NamedNode;
    let log = MemoryLog::for_soul(repo);
    let memories = log.memories()?;
    let summaries = log.summaries()?;
    // The graph was called `memory-v1` until 0.10.0; that one goes for good.
    drop_graph(
        store,
        &NamedNode::new(names.graph(crate::names::OLD_MEMORY_GRAPH))?,
    )?;
    let g = NamedNode::new(names.memory_graph())?;
    drop_graph(store, &g)?;
    if memories.is_empty() {
        store.flush()?;
        return Ok(());
    }
    let parser = oxigraph::io::RdfParser::from_format(oxigraph::io::RdfFormat::NTriples)
        .with_default_graph(g.clone());
    store.load_from_reader(parser, project_nt(names, &memories, &summaries).as_bytes())?;
    describe_graph(store, names, &g, GraphKind::Memory)?;
    store.flush()?;
    Ok(())
}

fn read_jsonl<T: for<'de> Deserialize<'de>>(p: &Path) -> Result<Vec<T>> {
    if !p.exists() {
        return Ok(Vec::new());
    }
    let mut s = std::fs::read_to_string(p).with_context(|| format!("read {}", p.display()))?;
    // A writer appends whole lines; a last line with no newline yet is one
    // being written right now (the relive backfill writes while raveld
    // reads). Leave it for the next read.
    if !s.ends_with('\n') {
        s.truncate(s.rfind('\n').map_or(0, |i| i + 1));
    }
    let mut out = Vec::new();
    for (i, line) in s.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        out.push(
            serde_json::from_str(line)
                .with_context(|| format!("{} line {}: not a valid record", p.display(), i + 1))?,
        );
    }
    Ok(out)
}

fn open_append(p: &Path) -> Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(p)
        .with_context(|| format!("open {} for append", p.display()))
}

fn append_jsonl<T: Serialize>(p: &Path, items: &[T]) -> Result<()> {
    if items.is_empty() {
        return Ok(());
    }
    let mut buf = String::new();
    for it in items {
        buf += &serde_json::to_string(it)?;
        buf.push('\n');
    }
    let mut f = open_append(p)?;
    f.write_all(buf.as_bytes())?;
    f.sync_data()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_stamp_changes_when_the_log_or_the_addresses_do() {
        let repo = std::env::temp_dir().join(format!("ravel-stamp-{}", std::process::id()));
        std::fs::remove_dir_all(&repo).ok();
        let dir = repo.join(super::MEMORY_SUBDIR);
        std::fs::create_dir_all(&dir).unwrap();
        let bare = crate::names::Names::bare();
        let none_yet = super::projection_stamp(&repo, &bare).unwrap();
        assert_eq!(super::projection_stamp(&repo, &bare).unwrap(), none_yet);
        std::fs::write(dir.join("memories.jsonl"), "{}\n").unwrap();
        let one = super::projection_stamp(&repo, &bare).unwrap();
        assert_ne!(one, none_yet, "a log that appeared");
        std::fs::write(dir.join("memories.jsonl"), "{}\n{}\n").unwrap();
        let two = super::projection_stamp(&repo, &bare).unwrap();
        assert_ne!(two, one, "a log that grew");
        let named = crate::names::Names::new("squad", "someone").unwrap();
        assert_ne!(
            super::projection_stamp(&repo, &named).unwrap(),
            two,
            "other addresses"
        );
        std::fs::remove_dir_all(&repo).ok();
    }

    /// The memory graph of a real store, rewritten once, timed.
    /// `RAVEL_TRIAL_REPO` is a scratch copy of a soul, never a live one.
    #[test]
    #[ignore]
    fn real_memory_projection() {
        let repo = std::path::PathBuf::from(std::env::var("RAVEL_TRIAL_REPO").unwrap());
        for round in ["first", "again, nothing changed"] {
            let t = std::time::Instant::now();
            super::project_into_store(&repo).unwrap();
            eprintln!("PROJECTED ({round}) in {:.2}s", t.elapsed().as_secs_f64());
        }
    }

    use super::*;

    fn mem(i: usize) -> Memory {
        Memory {
            id: format!("m{i}"),
            ts: format!("2024-01-01T{:02}:00:00Z", i % 24),
            text: format!("note {i}"),
            turns: vec![format!("t{i}")],
            model: "test".into(),
        }
    }

    fn sum(b: Block, text: &str) -> Summary {
        Summary {
            block: memory::block_id(b),
            text: text.into(),
            model: "t".into(),
            wording: None,
            written: "x".into(),
        }
    }

    #[test]
    fn pending_follows_what_is_built() {
        let mut s = HashMap::new();
        assert_eq!(pending(&s, 4), vec![(0, 2), (2, 4), (0, 4)]);
        s.insert("0-1".into(), sum((0, 2), "a"));
        assert_eq!(pending(&s, 4), vec![(2, 4), (0, 4)]);
        // a gap at 0-1 keeps 2-3 pending too: levels are dense prefixes
        let mut g = HashMap::new();
        g.insert("2-3".into(), sum((2, 4), "b"));
        assert_eq!(pending(&g, 4), vec![(0, 2), (2, 4), (0, 4)]);
    }

    #[test]
    fn wake_prints_optmem_lines() {
        let ms: Vec<Memory> = (0..200).map(mem).collect();
        let mut s = HashMap::new();
        for b in pending(&HashMap::new(), 200) {
            s.insert(
                memory::block_id(b),
                sum(b, &format!("S{}", memory::block_id(b))),
            );
        }
        let v = wake_view(&ms, &s, 200, 96);
        assert!(v.len() <= 96);
        assert!(v.iter().all(|l| !l.pending));
        let text = wake_text(&v);
        assert!(text.starts_with("#0-"), "{text}");
        assert!(text.ends_with(&format!("#199 {} note 199", ms[199].date())));
        // a missing block is shown as missing, never as someone else's text
        let v = wake_view(&ms, &HashMap::new(), 200, 96);
        assert!(v[0].pending && v[0].text.contains("not compressed yet"));
    }

    #[test]
    fn logs_round_trip_and_last_summary_wins() {
        let dir = std::env::temp_dir().join("ravel-optmem-log-test");
        let _ = std::fs::remove_dir_all(&dir);
        let log = MemoryLog::at(dir.clone());
        log.append_chunk(&[mem(0)], &["t1".into(), "t2".into()])
            .unwrap();
        assert_eq!(log.memories().unwrap().len(), 1);
        assert!(log.extracted().unwrap().contains("t2"));
        log.append_summary(&sum((0, 2), "first")).unwrap();
        log.append_summary(&sum((0, 2), "second")).unwrap();
        assert_eq!(log.summaries().unwrap()["0-1"].text, "second");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn projection_links_notes_to_turns_and_blocks_to_halves() {
        let ms: Vec<Memory> = (0..4).map(mem).collect();
        let mut s = HashMap::new();
        for b in [(0, 2), (2, 4), (0, 4)] {
            s.insert(memory::block_id(b), sum(b, "x"));
        }
        let nt = project_nt(&crate::names::Names::bare(), &ms, &s);
        let rel = "<https://repolex.ai/ontology/ravel/relatedToId>";
        let m = |id: &str| format!("<https://repolex.ai/ravel/Memory/{id}>");
        assert!(nt.contains(&format!(
            "{} {rel} <https://repolex.ai/ravel/Turn/t0> .",
            m("m0")
        )));
        assert!(nt.contains(&format!("{} {rel} {} .", m("0-1"), m("m0"))));
        assert!(nt.contains(&format!("{} {rel} {} .", m("0-1"), m("m1"))));
        assert!(nt.contains(&format!("{} {rel} {} .", m("0-3"), m("0-1"))));
        assert!(nt.contains(&format!("{} {rel} {} .", m("0-3"), m("2-3"))));
        let store = oxigraph::store::Store::new().unwrap();
        store
            .load_from_reader(oxigraph::io::RdfFormat::NTriples, nt.as_bytes())
            .unwrap();
    }

    /// ravel.ttl stands on the Subtexture base and on nothing of git-lex's:
    /// every subtexture: term it names is declared in the copy of
    /// subtexture.ttl shipped beside it.
    #[test]
    fn every_base_term_ravel_names_is_declared_in_the_shipped_subtexture_ttl() {
        let ravel = include_str!("../ontology/ravel/ravel.ttl");
        let base = include_str!("../ontology/subtexture/subtexture.ttl");
        let store = oxigraph::store::Store::new().unwrap();
        store
            .load_from_reader(oxigraph::io::RdfFormat::Turtle, base.as_bytes())
            .expect("subtexture.ttl parses");
        let code: String = ravel
            .lines()
            .filter(|l| !l.trim_start().starts_with('#'))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!code.contains("git-lex"), "ravel.ttl still names git-lex");
        let mut terms: Vec<&str> = code
            .split(|c: char| c.is_whitespace() || c == ';' || c == ',')
            .filter_map(|w| w.strip_prefix("subtexture:"))
            .filter(|w| !w.is_empty())
            .collect();
        terms.sort();
        terms.dedup();
        assert_eq!(
            terms,
            [
                "DefaultGraph",
                "NamedGraph",
                "Thing",
                "VisibilityValue",
                "author",
                "owner",
                "readableBy",
                "relatedToId",
                "visibility"
            ]
        );
        for t in terms {
            let q = format!("ASK {{ <https://repolex.ai/ontology/subtexture/{t}> a ?k }}");
            let ok = matches!(
                oxigraph::sparql::SparqlEvaluator::new()
                    .parse_query(&q)
                    .unwrap()
                    .on_store(&store)
                    .execute()
                    .unwrap(),
                oxigraph::sparql::QueryResults::Boolean(true)
            );
            assert!(
                ok,
                "subtexture:{t} is named in ravel.ttl but not declared in subtexture.ttl"
            );
        }
    }

    /// The ontology declares what the projection emits, and nothing it
    /// emits is undeclared.
    #[test]
    fn the_ontology_declares_every_memory_term_the_projection_emits() {
        let ttl = include_str!("../ontology/ravel/ravel.ttl");
        let store = oxigraph::store::Store::new().unwrap();
        store
            .load_from_reader(oxigraph::io::RdfFormat::Turtle, ttl.as_bytes())
            .expect("ravel.ttl parses");
        let ms: Vec<Memory> = (0..2).map(mem).collect();
        let mut s = HashMap::new();
        s.insert("0-1".to_string(), sum((0, 2), "x"));
        let nt = project_nt(&crate::names::Names::bare(), &ms, &s);
        let ns = crate::RAVEL_NS;
        let mut terms: Vec<String> = nt
            .split_whitespace()
            .filter_map(|w| w.strip_prefix(&format!("<{ns}")))
            .map(|w| w.trim_end_matches('>').to_string())
            .collect();
        terms.sort();
        terms.dedup();
        assert!(terms.contains(&"logStart".to_string()));
        for t in terms {
            let q = format!("ASK {{ <{ns}{t}> a ?k }}");
            let ok = matches!(
                oxigraph::sparql::SparqlEvaluator::new()
                    .parse_query(&q)
                    .unwrap()
                    .on_store(&store)
                    .execute()
                    .unwrap(),
                oxigraph::sparql::QueryResults::Boolean(true)
            );
            assert!(ok, "ravel:{t} is emitted but not declared in ravel.ttl");
        }
    }
}
