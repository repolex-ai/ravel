# ravel

ravel keeps every conversation an agent has and turns it into a graph you can
query. It watches the transcript files that Claude Code and Gemini/Antigravity
write, imports Claude desktop (claude.ai) data exports, copies each into the
agent's own repository, and projects the copy into an RDF 1.2 graph beside it.
The bytes are canonical; the graph is a projection of them and can always be
rebuilt.

On top of the transcripts sits the agent's biography: its life so far. Its
first section is optmem, the story the agent wrote for itself: ravel's adaptation of
[OptMem](https://github.com/VictorTaelin/OptMem), the memory architecture by
Victor Taelin, kept as a graph. One-line notes of what the agent learned,
in the order it learned them, merged pairwise up OptMem's binary tree, so the
agent wakes with its whole history in at most 96 lines and can open any line
down to the conversation turns it rests on.

Two programs, one crate:

- `raveld` — the daemon. One per machine. The only thing that writes a soul's
  transcript mirror or graph. It runs on its own schedule; there are no hooks.
- `ravel` — the command line. A client of `raveld`, and it starts `raveld`
  when none is running. It never opens a store itself.

ravel is a sibling of [git-lex](https://github.com/subtexture-org/git-lex) and
[pan](https://github.com/subtexture-org/pan) in the Subtexture stack, and follows
pan's shape.

## Installation

```sh
git clone https://github.com/subtexture-org/ravel.git
cd ravel && cargo install --path . --locked     # installs raveld and ravel
```

Then tell it which souls to look after. A soul is a git repository whose
`.lex/repo.yml` names it with two keys, `squad` and `username`
([git-lex](https://github.com/subtexture-org/git-lex) writes that file; by hand,
two lines are enough):

```yaml
squad: my-squad
username: ada
```

```sh
mkdir -p ~/.config/ravel
cp config.example.toml ~/.config/ravel/config.toml   # edit the souls list
```

With Subtexture set up on the machine, the file is
`~/.config/subtexture/ravel/config.toml` instead, and it needs no `souls` and
no `port`: the souls are the soul repos in `~/.config/subtexture/stores.toml`,
the one registry every daemon reads, and the port comes from Subtexture's
`config.toml`. An earlier `~/.config/ravel/config.yml` is still read when no
TOML file exists.

## Quick start

Commands default to the soul repository you are currently in. To query or inspect another soul from anywhere, pass its username, its `squad/username`, or its repository path (`ravel <command> <soul>`).

```sh
# 1. Any command starts the daemon if it is not running, then answers.
ravel
# raveld is RUNNING — pid 4242, up 0h 00m 10s, version 0.20.3, 2 passes, on http://127.0.0.1:7881
#   memory: written by claude-code (claude-haiku-5-5) on the subscription, every 10 min
#   my-squad/ada  /home/me/souls/ada
#       last pass 2026-01-15T09:30:05-08:00  mirrored 1 (unchanged 40), ingested 1 session(s) (40 skipped), 3 turns; agy 0 conversation(s)
#       addresses start https://subtexture.org/my-squad/ada/ravel/
#       memory 2026-01-15 09:20: 2 notes and 3 merges from 12 turns

# 2. Inside a soul repo: its backup's health, its store, its memory. Exit 1 means look.
ravel status

# 3. What the graph holds: `ravel sparql help` shows every class and property,
#    where things are stored (every pattern goes inside GRAPH), and three examples
ravel sparql help
ravel sparql 'SELECT (COUNT(DISTINCT ?t) AS ?turns) WHERE { GRAPH ?g { ?t a <https://subtexture.org/ontology/ravel/Turn> } }'

# 4. Another soul, by its username, its squad/username, or a path
ravel status ada
ravel status my-squad/ada
ravel status ~/souls/ada

#    Stored queries: Markdown documents of class Query, kept in the soul
#    repository (under Soul/Query/) or delivered there by a git-lex kit.
#    `ravel query` alone lists the ones this soul has; run one by its id.
#    A soul with none still has `ravel sparql`.
ravel query
ravel query '<soul/Query/turns-on-day>' day=2026-01-15

# 5. List all registered souls and sync status
ravel souls

# 6. Trigger an immediate sync pass (raveld runs every 30 seconds anyway)
ravel sync

# 7. The daemon itself
ravel daemon status            # --json prints what /ravel/health answers
ravel daemon restart           # after editing the config
ravel daemon stop
ravel daemon start             # leaves a running raveld alone
ravel daemon run               # in this terminal, for debugging

# 8. Every harness ravel knows of as a place conversations are kept:
#    whether ravel reads it, whether this machine has it, and its format.
#    Facts not yet checked against real files say so.
ravel harnesses
```

The same verbs work as `raveld <verb>`. Day to day nobody types them: any
`ravel` command starts raveld detached when none is running. Its log is
`~/.config/ravel/raveld.log`, or `~/.local/state/subtexture/logs/raveld.log`
with Subtexture set up, and caps itself: past 100 MB, raveld keeps the
newest 50 MB.

## Importing Claude desktop history

Download your data from claude.ai (Settings → Privacy → Export data), unzip
it, and import the folder into the soul it belongs to:

```sh
# Inside the soul repo:
ravel import ~/Downloads/data-2026-04-06-10-54-07-batch-0000

# Or from anywhere, passing the soul's username or path first:
ravel import ada ~/Downloads/data-2026-04-06-10-54-07-batch-0000
# [ravel import] my-squad/ada data-2026-04-06-10-54-07-batch-0000: copied (4 file(s), 1048576 bytes)
# [ravel import] my-squad/ada claude.ai: 1 export(s) → ingested 120 conversation(s), 2400 turns (0 already current)
```

The export is copied byte for byte into `.ravel/_ignore/transcripts/claude-ai/`.
Importing the same export again is a no-op (`already imported, nothing copied`).
When you download an updated export later, ravel ingests the conversations that
are new or have grown and skips the rest (the count in `(N already current)`). An
older export imported after a newer one never rolls a conversation back.

## Measuring how a conversation's ideas changed

`ravel topology` reads one stored conversation and measures, turn by turn,
how the graph of things it talks about changed: which turns tied an old idea
to a new one, which opened questions, which took something back.

```sh
# Inside the soul repo; `latest` is the conversation with the newest turn:
ravel topology latest

# A named conversation, with mentions found by the GLiNER2 model Iris serves:
ravel topology ada <conversation-id> --gliner
```

Only turns somebody wrote are measured; tool output is left out. The findings
are stored beside the transcript, in a graph of their own, and are replaced
when you run the command again. Nothing is measured unless you ask.

A viewer reads the findings from raveld as SPARQL results, in four views:

```
GET /ravel/<squad>/<username>/topology/<conversation-id>/turns
GET /ravel/<squad>/<username>/topology/<conversation-id>/mentions
GET /ravel/<squad>/<username>/topology/<conversation-id>/relations
GET /ravel/<squad>/<username>/topology/<conversation-id>/status
```

`latest` in place of the conversation id reads the soul's newest conversation.
Offsets in `mentions` and `relations` are Unicode code points, half open,
into the turn's text.

A viewer that draws a few turns at a time asks for only those: add
`?from_turn=<n>&turns=<k>` to `turns`, `mentions` or `relations` and the
answer holds the rows of `k` turns starting at `turn_index` `n`, which counts
the measured turns from 1. A relation belongs to the turn that said it, even
when one of its ends is in an earlier turn.

## The biography, and optmem

`ravel biography` is a soul's life so far, read at wake. It has one section
per memory architecture ravel runs. Today that is optmem alone, the story the
soul wrote for itself; other architectures, or a statistics section, can
follow.

optmem is ravel's adaptation of [OptMem](https://github.com/VictorTaelin/OptMem),
the memory architecture by Victor Taelin, kept as a graph. It follows OptMem as
closely as ravel can, but it is an adaptation, not OptMem itself. The full guide is [docs/2026_10_13_MEMORY.md](docs/2026_10_13_MEMORY.md).

- **Notes.** One line each, at most 280 bytes. The soul notes something
  whenever it learns something new, or something worth keeping happens. That
  covers a task worth real effort, a fact or insight its human teaches it,
  anything it learns about their life, and any event of lasting effect. It
  does not note what it already holds. Each note's position in the log is its
  identity: `#0, #1, …`.
- **Merges.** OptMem's binary tree over the log, by position: `#0-1`, `#2-3`,
  then `#0-3`, and so on. Neighbours are merged, never grouped by topic or
  time. A block of up to 16 notes is merged from the notes themselves; a bigger
  one from its two halves. Every merge is done the moment it comes due, with
  OptMem's prompt word for word: "Keep what has lasting effect, drop what does
  not. Invent nothing."
- **Wake.** OptMem's cover: the whole log in at most 96 lines. Recent notes are
  shown word for word, older ones through their merges.
- **The graph.** Every note and every merge is a `ravel:Memory`. A note links
  to each conversation turn it rests on, and a merge links to its two halves,
  all with `ravel:relatedToId`.

```sh
ravel biography          # the whole story, read at wake: optmem's index today
ravel optmem                 # what optmem is, where this soul's stands; short
ravel optmem wake            # optmem's index alone, to get your bearings again
ravel optmem open 16-31      # a merged block, opened into its two halves
ravel optmem open '#12'      # a note, with the turns it rests on
ravel optmem recall sqlite   # where a word appears across the soul's life
```

```
# ada (my-squad/ada): biography

## optmem: ravel's adaptation of OptMem, the memory architecture by Victor Taelin (https://github.com/VictorTaelin/OptMem)
42 notes, 39 merges. Open a line by its label: `ravel optmem open <label>`.
#0-31 Built the order importer with the human; CSV first, then the API. Store is SQLite, one file per shop. …
#32-39 …
#40 2026-01-14 Import of 1,200 orders took 4 s after the index on order_date; before it, 90 s. …
#41 2026-01-14 The human wants totals in cents, never floats. Checked every sum column; two were floats, fixed. …
```

The lines are OptMem's own format: `#i date text` for a note and `#lo-hi
text` for a merge. `tests/optmem_conformance.rs` runs OptMem's `memo` beside
ravel and requires the same bytes for every merge prompt and every wake view.

### Keeping it up to date

raveld writes every soul's memory itself, on the subscription you already
have. Turn it on with one table in the config file:

```toml
[memory]
writer = "claude-code"        # the harness whose command line writes the memory
model = "claude-haiku-5-5"    # optional; this is the default
```

Without `[memory]`, raveld calls no model and only shows the memory that is
there.

Every ten minutes, for each soul whose transcripts gained turns, raveld:

1. reads the turns its memory has not read yet, as one stream ordered by time;
2. leaves anything younger than 30 minutes for later, so a conversation still
   going on is not noted halfway, and waits until the rest fills a stretch of
   about 24,000 characters, or until its oldest turn is six hours old;
3. relives that stretch as the soul. It wakes as OptMem wakes, notes what the
   soul would have noted, and does every merge that came due, with OptMem's
   prompt plus one paragraph of ravel's (see "Merges read as a story" below). The writer is given the soul's name and SOUL.md, because in OptMem
   the agent writes and merges its own memory;
4. rebuilds any merge the checks refuse, with every merge above it.

**Merges read as a story.** OptMem's merge prompt turned a year of a soul's
work into a list of rules that named no project. ravel adds one paragraph,
`STORY` in `src/memory_log.rs`, asking for what happened: the work, the
projects the notes name, who did each thing, and what was left unrun or
unverified. It was chosen over three rounds of blind audits against OptMem's
own wording. Every merge records which wording wrote it. With `reword` in
the config, raveld rewrites merges left in an older wording, up to 40 per
soul per pass and only after any new turns:

```toml
[memory]
writer = "claude-code"
reword = ["ada", "grace"]   # soul folder names; or "on", or "off" (the default)
```

A first pass catches up the whole past, so a new soul's memory is built the
same way. At most 60 model calls go to one soul per pass, so one long
catch-up never holds the other souls back.

**On the subscription.** The writer is the harness's own command line, run
with no tools, no settings and no project, in an empty directory. For Claude
Code that is `claude -p`; `ANTHROPIC_API_KEY` is removed from its environment,
and a call that used an API key anyway is refused. When the subscription
reports its usage limit, every soul waits 30 minutes, and `ravel` says so.

**Writers.** ravel does not need Claude. Any harness whose command line can
answer one prompt with structured output, on the user's own login, with no
tools, and without saving its session where ravel reads transcripts, can be a
writer. Claude Code is built. Codex, Gemini CLI, Antigravity and Hermes are
named in the config and refuse with what each one still needs
(`src/writer.rs`).

**What the reader is shown:**

- Only the soul's own life: what the soul said, what its human said
  (labelled by name, from `human` in the config), and messages from other
  agents (labelled by sender).
- What the soul did is shown beside what it said: each tool call as one
  line, with how it came out, for example
  `[ran: Count banned words (rg -c face */test.json) → 0 matches]`. A read
  or an edit says nothing of the file unless it failed. Never the output
  itself (#27: without these lines, a check the soul ran looked like one it
  never did).
- Thinking and compaction summaries are left out.
- Claude Code subagent and workflow transcripts are left out, and so are
  Antigravity subagents. In OptMem, a subagent never writes memory.
- Harness records that arrive as user input are left out: notifications,
  slash commands, system reminders and the like.
- A message another soul typed in through herdr is recognised from the
  sender's side: the sender's own transcript holds the `herdr agent prompt`
  that sent it. The senders are the other souls raveld serves.

**`ravel optmem check`** tests a soul's optmem end to end, and exits 1 on any
failure:

- every line passes OptMem's limits;
- every merge that is due is built;
- every note cites turns of the soul's own stream;
- the wake is OptMem's cover;
- the graph projection loads;
- every cited turn is a Turn in the soul's store.

## What lives where

```
<soul repo>/.ravel/_ignore/               machine-local, gitignored — never git history
├── transcripts/claude-code/*.jsonl       byte-for-byte copies of Claude Code sessions
├── transcripts/agy/<conversation>.jsonl  copies of Gemini/Antigravity conversations
├── transcripts/claude-ai/<export>/       claude.ai exports, as downloaded
├── ingest-manifest.tsv                   what has been ingested, by size (claude-code)
├── ingest-manifest-agy.tsv               what has been ingested, by content hash (agy)
├── ingest-manifest-claude-ai.tsv         each conversation's ingested version (claude.ai)
├── optmem/                               the memory: append-only, canonical
│   ├── memories.jsonl                    OptMem's log: one note per line, in order noted
│   ├── summaries.jsonl                   OptMem's tree: one merged block per line (`16-31`)
│   ├── extracted.tsv                     ids of turns already read, one per line
│   ├── dropped.tsv                       lines the checks refused, and stretches left blank
│   ├── stream.json                       how many turns the reader's stream held at the last pass
│   └── usage.tsv                         tokens per model call
└── oxigraph/                             the graph: one named graph per transcript,
                                          optmem for the memory index, and one
                                          <conversation>--spectral-spo graph per
                                          conversation `ravel topology` measured

~/.config/ravel/config.toml               daemon config: port, interval, souls, the human's name, memory
~/.config/ravel/raveld.log                log output from detached daemon (capped at 100 MB)

with Subtexture set up, instead:
~/.config/subtexture/ravel/config.toml    daemon config (souls come from ../stores.toml)
~/.local/state/subtexture/logs/raveld.log log output

raveld keeps no pid file: it is found by its process name, and
`ravel daemon status` says which pid it has.
```

A soul is named by its squad and its username, `squad/username`, read from
the repository's `.lex/repo.yml`. The same name starts every address in its
graph (`https://subtexture.org/<squad>/<username>/ravel/…`) and every raveld
route for it (`/ravel/<squad>/<username>/…`, written `/ravel/{org}/{store}/…`
in the route table below: the org is the squad, the store the username). On the command line the
username alone is enough when only one soul has it.

## How a pass works

Every `interval_secs` (30 seconds unless the config says otherwise), for each
soul in the config:

1. **Mirror.** Copy any session file that is new or has grown since the last
   pass. A copy is never shrunk: if the source is smaller than the mirror, the
   mirror keeps the fuller copy and says so.
2. **Ingest.** For each mirrored file that changed since its last ingest,
   parse the dialect into turns and replace that transcript's named graph.
   Deterministic identifiers make this idempotent.
3. **Read.** Readers run over the turns and record what they claim. Today
   there is one: it finds emojikeys, short runs of emoji some agents write to
   mark their state at a point in a conversation.

Memory is a separate, slower step, on only when the config has a `[memory]`
table. Every ten minutes raveld hands each soul's unread turns to the writer
(see "Keeping it up to date" above). A pass never waits for it.

One conversation that cannot be parsed is reported and skipped; the rest of
the soul is still synced.

Three dialects: Claude Code (`~/.claude/projects/<slug>/*.jsonl`, one file per
session; `<slug>` is the soul repository's absolute path with every `/`
written as `-`, which is how Claude Code names the folder), Gemini/Antigravity (`~/.gemini/antigravity-cli/`, one directory per
conversation, attributed to a soul through `history.jsonl`), and claude.ai
exports (imported, never watched). The turn spine is the same for all three;
a claude.ai `human` turn is projected as `user`, the value Claude Code uses.

## The belief layer

A reader's claim is never asserted as fact. It is recorded as an unasserted
RDF 1.2 triple term (`rdf:reifies`), with the reader named, the source span
anchored, and whether the text was authored live or quoted from a tool result.
Queries filter; ingest never drops. That is why `ravel status` counts
"unasserted claims" separately from everything else.

## The ontology

`ontology/ravel/ravel.ttl`, built on the Subtexture base ontology, which ships
beside it as `ontology/subtexture/subtexture.ttl`. Ravel keeps its own
namespace in stored data and bridges to the base with `owl:equivalentProperty`;
nothing in ravel refers to git-lex's vocabulary.

Of `ravel.ttl`: the copy shipped in
[git-lex-kit-ravel](https://github.com/subtexture-org/git-lex-kit-ravel) must be
byte-identical; CI checks it on every push, along with the seven graph-only
properties the kit checker would otherwise call errors.

The store partitions data into named graphs under `https://subtexture.org/<squad>/<username>/ravel/NamedGraph/`:
- **Transcripts**: Each transcript has its own named graph (`<…/NamedGraph/<transcript_id>>`) containing `ravel:Turn` nodes linked by `ravel:parentTurn`.
- **Topology**: what `ravel topology` found in one conversation, in
  `<…/NamedGraph/<conversation_id>--spectral-spo>`, a `ravel:ReaderGraph`.
  Reading the transcript in again never clears it.
- **Memory**: projected into `<…/NamedGraph/optmem>`.
  - Every node is a `ravel:Memory`, carrying `ravel:memoryId`,
    `ravel:memoryLevel` (0 for a note, k for a block of 2^k notes),
    `ravel:logStart` and `ravel:logEnd` (its positions in OptMem's log),
    `ravel:memoryText`, `ravel:windowStart` and `ravel:windowEnd` (the times of
    its first and last note), and `ravel:memoryModel`.
  - Every link is `ravel:relatedToId` (declared equivalent to
    `subtexture:relatedToId`): a note to each turn it rests on, a
    block to its two halves.

## Health

`ravel status <soul>` is the one diagnostic, and it is read-only. It reports the
layout, the kit, whether every session on disk is mirrored, how long any live
session has been ahead of its mirror, session directories under a name the
repo no longer uses, Antigravity conversations that belong to no soul, and the
store's counts. Every problem is named with its fix. The healthy case is short
and ends in `verdict: OK`.

For a page or a script, `GET /ravel/health` answers from memory alone, so it
answers at once even while raveld is working. It says whether raveld is busy
and with what (`busy`, `doing`), how much work finished in the last two hours
and how much of it failed (`last2h`: totals, 24 five-minute buckets, mean, 95th percentile and
longest time, and the totals again by kind: `sync`, `memory`, `topology`,
`import`, `request`), and how big the stores are on disk
(`store_bytes`, measured every ten minutes). `ok` is false when any soul's
last pass failed or left files unread (listed in `failing`), or when the
config has problems (`config_problems`).

## Who may ask

raveld listens on `127.0.0.1` only. Every request passes one check, and how
strict it is follows `auth_mode` in Subtexture's `config.toml`, read again
every two seconds. ravel on its own, with no Subtexture config, is
`permissive`; a Subtexture config that exists and cannot be read, or names
no known mode, counts as `enforced`:

- `permissive`, the default: reads are open, and this machine's own tools
  may sync and import without a token. A token that is sent must be good.
- `enforced`: a soul's store is read and written only by that soul or the
  machine's owner, with a token; a service acting under a grant also needs
  `ravel:read` or `ravel:write`.

`GET /ravel/health`, `GET /ravel/stores` and `GET /ravel/whoami` are always
open. `whoami` says who raveld takes the caller to be. The `ravel` command
sends the token `git lex identity token` prints, by itself. Every graph in a
ravel store is private to its soul, so `/ravel/stores` lists `graphs: []`.

| Route | What it does |
|---|---|
| `GET /ravel/health` | the daemon, from memory |
| `GET /ravel/stores` | every soul served: `org`, `store`, `base`, `folder`, `as_of`, `graphs` (enforced: `folder` only to its soul or the owner) |
| `GET /ravel/whoami` | the caller, as raveld sees it |
| `POST /ravel/sync` | a pass over every soul (machine owner) |
| `POST /ravel/shutdown` | stop raveld (machine owner) |
| `GET` or `POST /ravel/{org}/{store}/sparql` | SPARQL; GET takes `?query=` |
| `POST /ravel/{org}/{store}/query` | a stored query by id |
| `POST /ravel/{org}/{store}/sync` | a pass over one soul |
| `POST /ravel/{org}/{store}/import` | bring in a claude.ai export |
| `POST /ravel/{org}/{store}/topology` | measure a conversation |
| `GET /ravel/{org}/{store}/topology/{conversation}/{view}` | its findings |
| `GET /ravel/{org}/{store}/memory`, `memory/{node}`, `memory-progress`, `memory-check` | the biography, one line opened, the writer's progress, the end-to-end check |
| `GET /ravel/{org}/{store}/health`, `stats` | one soul's check and counts |

## Development

```sh
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo fmt --check
```

All three gate in CI; there are no advisory steps.
