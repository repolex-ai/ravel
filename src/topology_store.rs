//! Storing the `spectral-spo` extractor's findings, and reading them back.
//!
//! One conversation's findings live in one named graph of their own, a
//! `ravel:ReaderGraph`, apart from the transcript. Storing again replaces
//! that graph. Nothing the extractor found is asserted about the world: a
//! turn's label and a relation between two entities are both held as triple
//! terms that are reified, never stated.
//!
//! Stored per conversation:
//!   - each mention: an `oa:Annotation` with its text span, linked by
//!     `ravel:mentions` to the `ravel:Entity` it names;
//!   - each turn: an annotation over the whole turn carrying the turn's
//!     scores, and the unasserted claim that the turn exhibits its label;
//!   - each relation: a `ravel:RelationClaim` reifying
//!     `<<( subject-entity predicate object-entity )>>`, with its polarity,
//!     its turn, the two mentions it was read from, and for a retraction the
//!     claim it withdraws.

use crate::annotate::{annotation_iri, annotation_nt_with};
use crate::graph::{describe_graph, drop_graph, safe, GraphKind};
use crate::names::Names;
use crate::reader::{Annotation, SignalValue};
use crate::topology::{ClaimRef, Mention, RawTurn, TurnText, TurnTopology, READER_NAME};
use crate::{SourceKind, RAVEL_NS};
use anyhow::{Context, Result};
use oxigraph::io::{RdfFormat, RdfParser};
use oxigraph::model::{GraphName, Literal, NamedNode, NamedOrBlankNode, Quad};
use oxigraph::store::Store;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};

/// The version of the method. Raised when the same conversation would be
/// scored differently.
pub const READER_VERSION: &str = "1";

const PROV: &str = "http://www.w3.org/ns/prov#";
const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const XSD: &str = "http://www.w3.org/2001/XMLSchema#";

/// The named graph holding this extractor's findings for one conversation.
pub fn reader_graph_iri(names: &Names, conversation_id: &str) -> String {
    names.graph(&format!("{}--{READER_NAME}", safe(conversation_id)))
}

/// Everything under this address belongs to the extractor within one soul:
/// its entities, its predicates and its relation claims.
fn reader_base(names: &Names) -> String {
    format!("{}reader/{READER_NAME}/", names.base())
}

/// A string as one IRI path segment.
fn segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn entity_iri(names: &Names, node: &str) -> String {
    format!("{}entity/{}", reader_base(names), segment(node))
}

/// A relation claim's address, from the five fields that identify it within
/// its conversation.
fn relation_iri(names: &Names, conversation_id: &str, c: &ClaimRef) -> String {
    let mut h = Sha256::new();
    for part in [
        conversation_id,
        &c.event_id,
        &c.subj,
        &c.pred,
        &c.obj,
        c.polarity,
    ] {
        h.update(part.as_bytes());
        h.update([0]);
    }
    let hex: String = h.finalize()[..12]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("{}relation/{hex}", reader_base(names))
}

fn decimal(x: f64) -> SignalValue {
    SignalValue::Decimal(x.to_string())
}

fn mention_annotation(turn: &TurnText, m: &Mention) -> Annotation {
    let mut signal: BTreeMap<String, SignalValue> = BTreeMap::new();
    signal.insert("surface".into(), m.surface.as_str().into());
    signal.insert("canonical".into(), m.node.as_str().into());
    if let Some(score) = m.score {
        signal.insert("score".into(), decimal(score));
    }
    Annotation {
        reader: READER_NAME.into(),
        event_type: m.event_type.clone(),
        ts: turn.timestamp.clone(),
        event_id: turn.event_id.clone(),
        start: m.start,
        end: m.end,
        source_kind: Some(SourceKind::Authored),
        signal,
    }
}

fn turn_annotation(turn: &TurnText, index: usize, r: &TurnTopology) -> Annotation {
    let int = |n: usize| SignalValue::Int(n as i64);
    let signal = BTreeMap::from([
        ("turn_index".to_string(), int(index)),
        ("speaker".to_string(), r.speaker.as_str().into()),
        ("delta_s".to_string(), decimal(r.delta_s)),
        ("f_open".to_string(), decimal(r.f_open)),
        ("delta_h".to_string(), decimal(r.delta_h)),
        ("fiedler".to_string(), decimal(r.fiedler)),
        ("bridges".to_string(), int(r.bridges)),
        ("retractions".to_string(), int(r.retractions)),
        ("max_span".to_string(), int(r.max_span)),
    ]);
    Annotation {
        reader: READER_NAME.into(),
        event_type: r.regime.into(),
        ts: turn.timestamp.clone(),
        event_id: turn.event_id.clone(),
        start: 0,
        end: r.text_len,
        source_kind: Some(SourceKind::Authored),
        signal,
    }
}

fn lit(s: &str) -> String {
    let escaped = s
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r");
    format!("\"{escaped}\"")
}

/// The findings of one conversation as N-Triples.
pub fn topology_nt(
    turns: &[TurnText],
    trajectory: &[TurnTopology],
    conversation_id: &str,
    names: &Names,
) -> Result<String> {
    let ravel = |name: &str| format!("<{RAVEL_NS}{name}>");
    let a = format!("<{RDF}type>");
    let mut mentions = Vec::new();
    let mut labels = Vec::new();
    let mut nt = String::new();
    let mut entities: HashSet<&str> = HashSet::new();
    let mut stored: HashSet<String> = HashSet::new();

    for (i, (turn, r)) in turns.iter().zip(trajectory).enumerate() {
        labels.push(turn_annotation(turn, i + 1, r));
        let mut at: BTreeMap<(usize, usize), String> = BTreeMap::new();
        for m in &r.mentions {
            let ann = mention_annotation(turn, m);
            let ann_iri = annotation_iri(&ann, conversation_id, names);
            let entity = entity_iri(names, &m.node);
            if entities.insert(&m.node) {
                nt.push_str(&format!("<{entity}> {a} {} .\n", ravel("Entity")));
                nt.push_str(&format!(
                    "<{entity}> {} {} .\n",
                    ravel("entityId"),
                    lit(&m.node)
                ));
                nt.push_str(&format!(
                    "<{entity}> {} {} .\n",
                    ravel("readerName"),
                    lit(READER_NAME)
                ));
            }
            nt.push_str(&format!("<{ann_iri}> {} <{entity}> .\n", ravel("mentions")));
            at.insert((m.start, m.end), ann_iri);
            mentions.push(ann);
        }

        let turn_iri = names.turn(&turn.event_id);
        for rel in &r.relations {
            let this = ClaimRef {
                event_id: turn.event_id.clone(),
                subj: rel.subj.clone(),
                pred: rel.pred.clone(),
                obj: rel.obj.clone(),
                polarity: rel.polarity,
            };
            let claim = relation_iri(names, conversation_id, &this);
            // one turn saying the same thing twice is one claim
            if !stored.insert(claim.clone()) {
                continue;
            }
            let (head, tail) = (
                at.get(&rel.head_span)
                    .context("a relation's subject is not a mention of its turn")?,
                at.get(&rel.tail_span)
                    .context("a relation's object is not a mention of its turn")?,
            );
            let predicate = format!("{}pred/{}", reader_base(names), segment(&rel.pred));
            let mut say = |p: String, o: String| nt.push_str(&format!("<{claim}> {p} {o} .\n"));
            say(a.clone(), ravel("RelationClaim"));
            say(
                format!("<{RDF}reifies>"),
                format!(
                    "<<( <{}> <{predicate}> <{}> )>>",
                    entity_iri(names, &rel.subj),
                    entity_iri(names, &rel.obj)
                ),
            );
            say(ravel("polarity"), lit(rel.polarity));
            say(ravel("atTurn"), format!("<{turn_iri}>"));
            say(format!("<{PROV}wasDerivedFrom>"), format!("<{head}>"));
            say(format!("<{PROV}wasDerivedFrom>"), format!("<{tail}>"));
            say(ravel("detectorName"), lit(READER_NAME));
            say(ravel("sig_channel"), lit(rel.channel));
            say(
                ravel("sig_span_turns"),
                format!("\"{}\"^^<{XSD}integer>", rel.span_turns),
            );
            if let Some(score) = rel.score {
                say(ravel("sig_score"), format!("\"{score}\"^^<{XSD}decimal>"));
            }
            if let Some(prior) = &rel.supersedes {
                say(
                    ravel("supersedes"),
                    format!("<{}>", relation_iri(names, conversation_id, prior)),
                );
            }
        }
    }
    nt.push_str(&annotation_nt_with(
        &mentions,
        conversation_id,
        names,
        false,
    )?);
    nt.push_str(&annotation_nt_with(&labels, conversation_id, names, true)?);
    Ok(nt)
}

/// Store one conversation's findings, replacing any stored before. `backend`
/// names the mention finder that produced them. Returns the number of
/// statements now in the conversation's reader graph.
pub fn store_topology(
    store: &Store,
    names: &Names,
    conversation_id: &str,
    turns: &[TurnText],
    trajectory: &[TurnTopology],
    backend: &str,
) -> Result<usize> {
    let graph =
        NamedNode::new(reader_graph_iri(names, conversation_id)).context("reader graph IRI")?;
    let nt = topology_nt(turns, trajectory, conversation_id, names)?;
    drop_graph(store, &graph)?;
    let parser = RdfParser::from_format(RdfFormat::NTriples).with_default_graph(graph.clone());
    store.load_from_reader(parser, nt.as_bytes())?;
    describe_graph(store, names, &graph, GraphKind::Reader)?;

    let subject = NamedOrBlankNode::NamedNode(graph.clone());
    let said = |name: &str, value: &str| {
        Quad::new(
            subject.clone(),
            NamedNode::new_unchecked(format!("{RAVEL_NS}{name}")),
            Literal::new_simple_literal(value),
            GraphName::DefaultGraph,
        )
    };
    store.insert(&said("readerName", READER_NAME))?;
    store.insert(&said("readerVersion", READER_VERSION))?;
    store.insert(&said("readerBackend", backend))?;
    if let Some(last) = turns.last() {
        store.insert(&Quad::new(
            subject.clone(),
            NamedNode::new_unchecked(format!("{RAVEL_NS}computedThrough")),
            NamedNode::new(names.turn(&last.event_id)).context("turn IRI")?,
            GraphName::DefaultGraph,
        ))?;
    }
    store.insert(&Quad::new(
        subject,
        NamedNode::new_unchecked(format!("{PROV}generatedAtTime")),
        Literal::new_typed_literal(
            chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            NamedNode::new_unchecked(format!("{XSD}dateTime")),
        ),
        GraphName::DefaultGraph,
    ))?;
    store.flush()?;
    Ok(store
        .quads_for_pattern(None, None, None, Some(graph.as_ref().into()))
        .count())
}

/// The query that finds the conversation whose newest turn is the newest
/// in the store: what `latest` means wherever a conversation is named.
pub fn newest_conversation_sparql() -> String {
    format!(
        "{PREFIXES}SELECT ?g (MAX(?ts) AS ?last) WHERE {{ GRAPH ?g {{ ?t a ravel:Turn ; ravel:timestamp ?ts }} }} \
         GROUP BY ?g ORDER BY DESC(?last) LIMIT 1"
    )
}

/// The conversation id in the answer to `newest_conversation_sparql`, given
/// as SPARQL results.
pub fn newest_conversation_in(names: &Names, answer: &Value) -> Result<String> {
    let graph = bindings(answer)
        .first()
        .and_then(|b| cell(b, "g"))
        .context("this soul's store holds no conversation")?;
    Ok(graph.trim_start_matches(&names.graph_prefix()).to_string())
}

fn newest_conversation(store: &Store, names: &Names) -> Result<String> {
    let rows = crate::graph::query_rows(store, &newest_conversation_sparql())?;
    let graph = rows
        .first()
        .and_then(|r| r.get("g"))
        .context("this soul's store holds no conversation")?;
    Ok(graph.trim_start_matches(&names.graph_prefix()).to_string())
}

/// A stored conversation's turns, oldest first, as the source wrote them.
fn conversation_turns(store: &Store, names: &Names, conversation_id: &str) -> Result<Vec<RawTurn>> {
    let graph = crate::graph::transcript_graph_iri(names, conversation_id);
    let rows = crate::graph::query_rows(
        store,
        &format!(
            "{PREFIXES}SELECT ?t ?text ?role ?author ?ts ?sender ?pane WHERE {{ GRAPH <{graph}> {{ ?t a ravel:Turn ; ravel:text ?text . \
             OPTIONAL {{ ?t ravel:role ?role }} OPTIONAL {{ ?t ravel:author ?author }} \
             OPTIONAL {{ ?t ravel:timestamp ?ts }} OPTIONAL {{ ?t ravel:claimedSender ?sender }} \
             OPTIONAL {{ ?t ravel:claimedSenderPane ?pane }} }} }}"
        ),
    )?;
    let partition = names.turn_partition();
    let field = |r: &std::collections::HashMap<String, String>, k: &str| {
        r.get(k).cloned().unwrap_or_default()
    };
    let mut turns: Vec<(i64, RawTurn)> = rows
        .iter()
        .map(|r| {
            let ts = r.get("ts").cloned();
            let instant = ts
                .as_deref()
                .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
                .map_or(i64::MIN, |t| t.timestamp_micros());
            let turn = RawTurn {
                event_id: field(r, "t").trim_start_matches(&partition).to_string(),
                role: field(r, "role"),
                author: field(r, "author"),
                text: field(r, "text"),
                timestamp: ts,
                relayed_from: r.get("sender").or_else(|| r.get("pane")).cloned(),
            };
            (instant, turn)
        })
        .collect();
    turns.sort_by(|a, b| (a.0, &a.1.event_id).cmp(&(b.0, &b.1.event_id)));
    Ok(turns.into_iter().map(|(_, t)| t).collect())
}

/// What finds the mentions and relations in a turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MentionFinder {
    /// Fixed patterns. Needs no model.
    Pattern,
    /// GLiNER2, served by Iris at this address.
    Gliner(String),
}

impl MentionFinder {
    /// The name stored with the findings.
    pub fn name(&self) -> &'static str {
        match self {
            MentionFinder::Pattern => "pattern",
            MentionFinder::Gliner(_) => "gliner",
        }
    }
}

/// Measure one stored conversation of the soul at `repo` and store the
/// findings, replacing any stored before. `conversation` is its id, its
/// graph's address, or `latest`. Returns what was found, for showing.
pub fn measure_conversation(
    repo: &std::path::Path,
    conversation: &str,
    finder: &MentionFinder,
) -> Result<serde_json::Value> {
    use crate::topology::{
        extract_pattern, filter_and_classify, permutation_gate, run_trajectory,
        summarize_by_author, Speaker,
    };
    let dir = repo.join(crate::sync::STORE_SUBDIR);
    let names = Names::for_soul(repo)?;
    // The turns are read as a reader; the measuring, which can wait minutes
    // on a model, holds nothing; only the writing holds the store alone.
    let (store, id, stored) = {
        let _reading = crate::graph::reading(&dir);
        let store = crate::graph::open(&dir)?;
        let id = match conversation {
            "latest" => newest_conversation(&store, &names)?,
            other => other.trim_start_matches(&names.graph_prefix()).to_string(),
        };
        let stored = conversation_turns(&store, &names, &id)?;
        (store, id, stored)
    };
    let turns = filter_and_classify(&stored, None);
    if turns.is_empty() {
        anyhow::bail!("no conversation {id:?} with authored turns in this soul's store");
    }
    let count = |who: Speaker| turns.iter().filter(|t| t.speaker == who).count();
    let started = std::time::Instant::now();
    let found: Vec<_> = match finder {
        MentionFinder::Pattern => turns.iter().map(|t| extract_pattern(&t.text)).collect(),
        MentionFinder::Gliner(url) => crate::topology::extract_with_model(url, &turns)?,
    };
    let trajectory = run_trajectory(&turns, &found, true);
    let statements = {
        let _alone = crate::graph::writing(&dir);
        store_topology(&store, &names, &id, &turns, &trajectory, finder.name())?
    };
    let by_author: serde_json::Map<String, serde_json::Value> = summarize_by_author(&trajectory)
        .into_iter()
        .map(|(author, s)| {
            let summary = serde_json::json!({
                "pairs": s.pairs,
                "mean_assistant_f_open": s.mean_assistant_f_open,
                "mean_human_delta_s": s.mean_human_delta_s,
                "human_retractions": s.human_retractions,
            });
            (author, summary)
        })
        .collect();
    Ok(serde_json::json!({
        "conversation": id,
        "graph": reader_graph_iri(&names, &id),
        "backend": finder.name(),
        "version": READER_VERSION,
        "stored_turns": stored.len(),
        "turns": turns.len(),
        "assistant_turns": count(Speaker::Assistant),
        "human_turns": count(Speaker::Human),
        "peer_turns": count(Speaker::Peer),
        "mentions": trajectory.iter().map(|r| r.mentions.len()).sum::<usize>(),
        "relations": trajectory.iter().map(|r| r.relations.len()).sum::<usize>(),
        "retractions": trajectory.iter().map(|r| r.retractions).sum::<usize>(),
        "statements": statements,
        "permutation_gate": permutation_gate(&turns, &found, &trajectory, 5, 42),
        "by_assistant_author": by_author,
        "seconds": (started.elapsed().as_secs_f64() * 10.0).round() / 10.0,
    }))
}

const PREFIXES: &str = "PREFIX ravel: <https://subtexture.org/ontology/ravel/>\n\
PREFIX oa: <http://www.w3.org/ns/oa#>\n\
PREFIX prov: <http://www.w3.org/ns/prov#>\n\
PREFIX rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#>\n";

/// The four questions a viewer asks of one conversation's findings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TopologyQuery {
    /// One row per measured turn, with its text and scores.
    Turns,
    /// One row per mention, with its span.
    Mentions,
    /// One row per relation, with both ends' spans.
    Relations,
    /// One row saying what computed the findings and how far they reach.
    Status,
}

impl TopologyQuery {
    /// The query's name, as a viewer asks for it.
    pub fn name(self) -> &'static str {
        match self {
            TopologyQuery::Turns => "ravel-topology-turns",
            TopologyQuery::Mentions => "ravel-topology-mentions",
            TopologyQuery::Relations => "ravel-topology-relations",
            TopologyQuery::Status => "ravel-topology-status",
        }
    }

    /// The query a route names by its last word.
    pub fn named(which: &str) -> Option<TopologyQuery> {
        TopologyQuery::all()
            .into_iter()
            .find(|q| q.name().ends_with(&format!("-{which}")))
    }

    pub fn all() -> [TopologyQuery; 4] {
        [
            TopologyQuery::Turns,
            TopologyQuery::Mentions,
            TopologyQuery::Relations,
            TopologyQuery::Status,
        ]
    }

    /// The view's main query for one conversation of one soul. For
    /// `Relations` this is the claims alone: `queries` adds what the ends
    /// need and `assemble` joins them.
    pub fn sparql(self, names: &Names, conversation_id: &str) -> String {
        let r = reader_graph_iri(names, conversation_id);
        let t = crate::graph::transcript_graph_iri(names, conversation_id);
        let turn = names.turn_partition();
        let pred = format!("{}pred/", reader_base(names));
        let body = match self {
            TopologyQuery::Turns => format!(
                "SELECT ?event_id ?turn_index ?role ?speaker ?author ?timestamp ?text ?regime ?delta_s ?f_open \
                 ?delta_h ?bridges ?retractions ?max_span ?fiedler WHERE {{\n\
                 GRAPH <{r}> {{ ?ann ravel:detectionType ?regime ; oa:hasTarget/ravel:atTurn ?turn ; oa:hasBody ?b .\n\
                 ?b ravel:sig_turn_index ?turn_index ; ravel:sig_speaker ?speaker ; ravel:sig_delta_s ?delta_s ; ravel:sig_f_open ?f_open ;\n\
                 ravel:sig_delta_h ?delta_h ; ravel:sig_bridges ?bridges ; ravel:sig_retractions ?retractions ;\n\
                 ravel:sig_max_span ?max_span ; ravel:sig_fiedler ?fiedler . }}\n\
                 OPTIONAL {{ GRAPH <{t}> {{ ?turn ravel:text ?text }} }}\n\
                 OPTIONAL {{ GRAPH <{t}> {{ ?turn ravel:role ?role }} }}\n\
                 OPTIONAL {{ GRAPH <{t}> {{ ?turn ravel:author ?author }} }}\n\
                 OPTIONAL {{ GRAPH <{t}> {{ ?turn ravel:timestamp ?timestamp }} }}\n\
                 BIND(STRAFTER(STR(?turn), \"{turn}\") AS ?event_id)\n}} ORDER BY ?turn_index"
            ),
            TopologyQuery::Mentions => format!(
                "SELECT ?event_id ?start ?end ?event_type ?surface ?canonical ?score WHERE {{\n\
                 GRAPH <{r}> {{ ?ann ravel:mentions ?entity ; ravel:detectionType ?event_type ; \
                 oa:hasTarget ?target ; oa:hasBody ?b .\n\
                 ?target ravel:atTurn ?turn ; oa:hasSelector ?sel . ?sel oa:start ?start ; oa:end ?end .\n\
                 ?entity ravel:entityId ?canonical . ?b ravel:sig_surface ?surface .\n\
                 OPTIONAL {{ ?b ravel:sig_score ?score }} }}\n\
                 BIND(STRAFTER(STR(?turn), \"{turn}\") AS ?event_id)\n}} ORDER BY ?event_id ?start"
            ),
            TopologyQuery::Relations => format!(
                "SELECT ?claim ?s ?o ?event_id ?subj ?pred ?obj ?polarity ?channel ?span_turns ?score \
                 ?supersedes_event_id ?supersedes_subj ?supersedes_pred ?supersedes_obj WHERE {{\n\
                 GRAPH <{r}> {{ ?claim a ravel:RelationClaim ; rdf:reifies <<( ?s ?p ?o )>> ; ravel:polarity ?polarity ;\n\
                 ravel:atTurn ?turn ; ravel:sig_channel ?channel ; ravel:sig_span_turns ?span_turns .\n\
                 ?s ravel:entityId ?subj . ?o ravel:entityId ?obj .\n\
                 OPTIONAL {{ ?claim ravel:sig_score ?score }}\n\
                 OPTIONAL {{ ?claim ravel:supersedes ?prior . ?prior rdf:reifies <<( ?ws ?wp ?wo )>> ; ravel:atTurn ?pturn .\n\
                 ?ws ravel:entityId ?supersedes_subj . ?wo ravel:entityId ?supersedes_obj .\n\
                 BIND(STRAFTER(STR(?wp), \"{pred}\") AS ?supersedes_pred)\n\
                 BIND(STRAFTER(STR(?pturn), \"{turn}\") AS ?supersedes_event_id) }} }}\n\
                 BIND(STRAFTER(STR(?p), \"{pred}\") AS ?pred)\n\
                 BIND(STRAFTER(STR(?turn), \"{turn}\") AS ?event_id)\n}}"
            ),
            TopologyQuery::Status => format!(
                "SELECT ?reader ?version ?backend ?computed_at ?through_event_id (COUNT(?b) AS ?turns) WHERE {{\n\
                 <{r}> ravel:readerName ?reader ; ravel:readerVersion ?version ; ravel:readerBackend ?backend ;\n\
                 prov:generatedAtTime ?computed_at .\n\
                 OPTIONAL {{ <{r}> ravel:computedThrough ?last }}\n\
                 OPTIONAL {{ GRAPH <{r}> {{ ?b ravel:sig_turn_index ?i }} }}\n\
                 BIND(STRAFTER(STR(?last), \"{turn}\") AS ?through_event_id)\n\
                 }} GROUP BY ?reader ?version ?backend ?computed_at ?through_event_id"
            ),
        };
        format!("{PREFIXES}{body}")
    }

    /// Every query the view is answered from, in the order `assemble` takes
    /// their answers. Each stays small on its own: the relations view never
    /// asks the store to pair mentions with each other, which on a long
    /// conversation is hundreds of millions of rows.
    pub fn queries(self, names: &Names, conversation_id: &str, windowed: bool) -> Vec<String> {
        let mut out = vec![self.sparql(names, conversation_id)];
        let r = reader_graph_iri(names, conversation_id);
        let turn = names.turn_partition();
        if self == TopologyQuery::Relations {
            out.push(format!(
                "{PREFIXES}SELECT ?claim ?entity ?event_id ?start ?end WHERE {{\n\
                 GRAPH <{r}> {{ ?claim a ravel:RelationClaim ; prov:wasDerivedFrom ?ann .\n\
                 ?ann ravel:mentions ?entity ; oa:hasTarget ?target .\n\
                 ?target ravel:atTurn ?turn ; oa:hasSelector ?sel . ?sel oa:start ?start ; oa:end ?end . }}\n\
                 BIND(STRAFTER(STR(?turn), \"{turn}\") AS ?event_id)\n}}"
            ));
        }
        let needs_positions = match self {
            TopologyQuery::Relations => true,
            TopologyQuery::Mentions => windowed,
            TopologyQuery::Turns | TopologyQuery::Status => false,
        };
        if needs_positions {
            out.push(format!(
                "{PREFIXES}SELECT ?event_id ?turn_index WHERE {{\n\
                 GRAPH <{r}> {{ ?ann oa:hasBody ?b ; oa:hasTarget ?target . ?b ravel:sig_turn_index ?turn_index .\n\
                 ?target ravel:atTurn ?turn . }}\n\
                 BIND(STRAFTER(STR(?turn), \"{turn}\") AS ?event_id)\n}}"
            ));
        }
        out
    }

    /// The view's rows, as SPARQL results, from the answers to `queries`.
    /// A window keeps the rows whose own turn lies inside it; a relation's
    /// own turn is the one that said it, wherever its two ends are.
    pub fn assemble(self, mut answers: Vec<Value>, window: Option<Window>) -> Result<Value> {
        let positions: HashMap<String, u64> = match self {
            TopologyQuery::Relations | TopologyQuery::Mentions if answers.len() > 1 => {
                let last = answers.pop().expect("more than one answer");
                bindings(&last)
                    .iter()
                    .filter_map(|b| {
                        Some((
                            cell(b, "event_id")?.to_string(),
                            cell(b, "turn_index")?.parse().ok()?,
                        ))
                    })
                    .collect()
            }
            _ => HashMap::new(),
        };
        let position = |b: &Value| -> Option<u64> {
            match self {
                TopologyQuery::Turns => cell(b, "turn_index")?.parse().ok(),
                _ => positions.get(cell(b, "event_id")?).copied(),
            }
        };
        let mut main = answers
            .first()
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("a topology view had no answer"))?;
        if self == TopologyQuery::Relations {
            let ends = answers
                .get(1)
                .ok_or_else(|| anyhow::anyhow!("the relations view had no answer for its ends"))?;
            main = relations_with_ends(&main, ends);
        }
        let mut rows: Vec<Value> = bindings(&main).to_vec();
        if let Some(w) = window {
            rows.retain(|b| {
                position(b).is_some_and(|i| i >= w.from_turn && i - w.from_turn < w.turns)
            });
        }
        if self == TopologyQuery::Relations {
            let number =
                |b: &Value, k: &str| cell(b, k).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
            rows.sort_by_cached_key(|b| {
                (
                    position(b).unwrap_or(u64::MAX),
                    number(b, "head_start"),
                    number(b, "tail_start"),
                )
            });
        }
        main["results"]["bindings"] = Value::Array(rows);
        Ok(main)
    }
}

/// A run of turns, by `turn_index`, which counts the measured turns from 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Window {
    pub from_turn: u64,
    pub turns: u64,
}

/// A view's rows as plain values, read straight from a store: for a caller
/// that holds the store itself and wants no SPARQL results document.
pub fn view_rows(
    store: &Store,
    names: &Names,
    conversation_id: &str,
    query: TopologyQuery,
    window: Option<Window>,
) -> Result<Vec<HashMap<String, String>>> {
    let mut answers = Vec::new();
    for text in query.queries(names, conversation_id, window.is_some()) {
        let rows: Vec<Value> = crate::graph::query_rows(store, &text)?
            .into_iter()
            .map(|r| {
                Value::Object(
                    r.into_iter()
                        .map(|(k, v)| (k, serde_json::json!({ "type": "literal", "value": v })))
                        .collect(),
                )
            })
            .collect();
        answers
            .push(serde_json::json!({ "head": { "vars": [] }, "results": { "bindings": rows } }));
    }
    let out = query.assemble(answers, window)?;
    Ok(bindings(&out)
        .iter()
        .filter_map(Value::as_object)
        .map(|b| {
            b.iter()
                .filter_map(|(k, v)| Some((k.clone(), v["value"].as_str()?.to_string())))
                .collect()
        })
        .collect())
}

fn bindings(answer: &Value) -> &[Value] {
    answer["results"]["bindings"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

fn cell<'a>(binding: &'a Value, name: &str) -> Option<&'a str> {
    binding[name]["value"].as_str()
}

/// Each claim joined to the spans of its two ends. A claim is derived from
/// the annotation of its subject and the annotation of its object; the end
/// whose entity is the claim's subject is its head. Where both ends name one
/// entity, the earlier span is the head.
fn relations_with_ends(claims: &Value, ends: &Value) -> Value {
    const COLUMNS: [&str; 18] = [
        "event_id",
        "subj",
        "pred",
        "obj",
        "polarity",
        "head_event_id",
        "head_start",
        "head_end",
        "tail_event_id",
        "tail_start",
        "tail_end",
        "channel",
        "span_turns",
        "score",
        "supersedes_event_id",
        "supersedes_subj",
        "supersedes_pred",
        "supersedes_obj",
    ];
    let mut by_claim: HashMap<&str, Vec<&Value>> = HashMap::new();
    for e in bindings(ends) {
        if let Some(c) = cell(e, "claim") {
            by_claim.entry(c).or_default().push(e);
        }
    }
    for of_claim in by_claim.values_mut() {
        of_claim.sort_by_key(|e| {
            (
                cell(e, "event_id").unwrap_or("").to_string(),
                cell(e, "start")
                    .and_then(|v| v.parse::<u64>().ok())
                    .unwrap_or(0),
            )
        });
    }
    let mut rows = Vec::new();
    for c in bindings(claims) {
        let Some(of_claim) = cell(c, "claim").and_then(|id| by_claim.get(id)) else {
            continue;
        };
        let (s, o) = (cell(c, "s"), cell(c, "o"));
        let head = of_claim.iter().find(|e| cell(e, "entity") == s);
        let tail = of_claim.iter().rev().find(|e| cell(e, "entity") == o);
        let (Some(head), Some(tail)) = (head, tail) else {
            continue;
        };
        let mut row = serde_json::Map::new();
        for k in COLUMNS {
            if let Some(v) = c.get(k) {
                row.insert(k.to_string(), v.clone());
            }
        }
        for (side, end) in [("head", head), ("tail", tail)] {
            for (from, to) in [("event_id", "event_id"), ("start", "start"), ("end", "end")] {
                row.insert(format!("{side}_{to}"), end[from].clone());
            }
        }
        rows.push(Value::Object(row));
    }
    serde_json::json!({ "head": { "vars": COLUMNS }, "results": { "bindings": rows } })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::query_rows;
    use crate::topology::{extract_pattern, run_trajectory};

    fn turn(id: &str, text: &str) -> TurnText {
        TurnText {
            event_id: id.into(),
            role: "user".into(),
            speaker: crate::topology::Speaker::Human,
            author: "someone".into(),
            text: text.into(),
            timestamp: Some("2026-01-01T00:00:00Z".into()),
        }
    }

    fn stored() -> (Store, Names, Vec<TurnTopology>) {
        let turns = vec![
            turn("t1", "The `event-router` writes `audit-ledger`."),
            turn("t2", "Does `event-router` use `index-cache`?"),
            turn("t3", "No, `event-router` never writes `audit-ledger`."),
        ];
        let found: Vec<_> = turns.iter().map(|t| extract_pattern(&t.text)).collect();
        let out = run_trajectory(&turns, &found, true);
        let store = Store::new().unwrap();
        let names = Names::new("squad", "soul").unwrap();
        store_topology(&store, &names, "conv-1", &turns, &out, "pattern").unwrap();
        // a second run replaces the first
        store_topology(&store, &names, "conv-1", &turns, &out, "pattern").unwrap();
        (store, names, out)
    }

    fn rows(
        store: &Store,
        names: &Names,
        q: TopologyQuery,
    ) -> Vec<std::collections::HashMap<String, String>> {
        view(store, names, q, None)
    }

    fn view(
        store: &Store,
        names: &Names,
        q: TopologyQuery,
        window: Option<Window>,
    ) -> Vec<std::collections::HashMap<String, String>> {
        view_rows(store, names, "conv-1", q, window).unwrap()
    }

    #[test]
    fn a_window_keeps_only_the_rows_of_its_turns() {
        let (store, names, out) = stored();
        let second = Some(Window {
            from_turn: 2,
            turns: 1,
        });
        let turns = view(&store, &names, TopologyQuery::Turns, second);
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0]["event_id"], "t2");
        let mentions = view(&store, &names, TopologyQuery::Mentions, second);
        assert_eq!(mentions.len(), out[1].mentions.len());
        assert!(mentions.iter().all(|m| m["event_id"] == "t2"));
        let relations = view(&store, &names, TopologyQuery::Relations, second);
        assert_eq!(relations.len(), out[1].relations.len());
        assert!(relations.iter().all(|r| r["event_id"] == "t2"));
        let past_the_end = Some(Window {
            from_turn: 4,
            turns: 10,
        });
        assert!(view(&store, &names, TopologyQuery::Relations, past_the_end).is_empty());
    }

    #[test]
    fn every_turn_comes_back_with_its_scores() {
        let (store, names, out) = stored();
        let got = rows(&store, &names, TopologyQuery::Turns);
        assert_eq!(got.len(), 3);
        assert_eq!(got[2]["event_id"], "t3");
        assert_eq!(got[2]["regime"], out[2].regime);
        assert_eq!(got[2]["retractions"], "1");
        assert_eq!(got[2]["speaker"], "human");
        assert_eq!(got[0]["delta_s"].parse::<f64>().unwrap(), out[0].delta_s);
    }

    #[test]
    fn every_mention_comes_back_with_its_span() {
        let (store, names, out) = stored();
        let got = rows(&store, &names, TopologyQuery::Mentions);
        assert_eq!(
            got.len(),
            out.iter().map(|r| r.mentions.len()).sum::<usize>()
        );
        let first = &got[0];
        assert_eq!(
            (first["event_id"].as_str(), first["canonical"].as_str()),
            ("t1", "event-router")
        );
        assert_eq!(
            (first["start"].as_str(), first["end"].as_str()),
            ("4", "18")
        );
    }

    #[test]
    fn a_retraction_comes_back_naming_what_it_withdraws() {
        let (store, names, out) = stored();
        let got = rows(&store, &names, TopologyQuery::Relations);
        assert_eq!(
            got.len(),
            out.iter().map(|r| r.relations.len()).sum::<usize>()
        );
        let asserted = got.iter().find(|r| r["event_id"] == "t1").unwrap();
        assert_eq!(
            (asserted["subj"].as_str(), asserted["pred"].as_str()),
            ("event-router", "writes")
        );
        assert_eq!(
            (
                asserted["head_start"].as_str(),
                asserted["tail_start"].as_str()
            ),
            ("4", "26")
        );
        let withdrawn = got.iter().find(|r| r["polarity"] == "retract").unwrap();
        assert_eq!(withdrawn["supersedes_event_id"], "t1");
        assert_eq!(withdrawn["supersedes_pred"], "writes");
        assert!(!asserted.contains_key("supersedes_event_id"));
    }

    #[test]
    fn status_says_what_computed_it_and_how_far() {
        let (store, names, _) = stored();
        let got = rows(&store, &names, TopologyQuery::Status);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0]["backend"], "pattern");
        assert_eq!(got[0]["version"], READER_VERSION);
        assert_eq!(got[0]["through_event_id"], "t3");
        assert_eq!(got[0]["turns"], "3");
    }

    #[test]
    fn nothing_the_extractor_found_is_asserted() {
        let (store, names, _) = stored();
        let asserted = query_rows(
            &store,
            &format!(
                "SELECT ?s WHERE {{ GRAPH ?g {{ ?s ?p ?o . FILTER(STRSTARTS(STR(?p), \"{}pred/\")) }} }}",
                reader_base(&names)
            ),
        )
        .unwrap();
        assert!(asserted.is_empty());
    }
}
