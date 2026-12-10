//! The `spectral-spo` extractor: a conversation as a graph that changes turn by turn.
//!
//! Each turn's prose is searched for mentions of things, the mentions are linked
//! into subject, predicate, object relations, and the relations are applied in
//! turn order to one graph. Every turn is then scored by how it changed that
//! graph. The method and its constants are tr1pl3x's; this file is a port of
//! the reference implementation and is tested against that reference's output.
//!
//! Offsets are Unicode code points, half open, into the turn's stored text.
//! Pasted material is blanked with spaces before anything is searched, so an
//! offset found in the blanked text points at the same place in the original.

use anyhow::{anyhow, bail, Result};
use regex::Regex;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::OnceLock;

pub const READER_NAME: &str = "spectral-spo";

const STOPWORDS: &[&str] = &[
    "the", "a", "an", "and", "or", "but", "if", "then", "else", "when", "where", "how", "what",
    "why", "who", "which", "this", "that", "these", "those", "it", "its", "is", "are", "was",
    "were", "be", "been", "being", "have", "has", "had", "do", "does", "did", "will", "would",
    "can", "could", "should", "may", "might", "must", "to", "of", "in", "on", "at", "by", "for",
    "with", "from", "into", "onto", "over", "under", "about", "as", "up", "out", "so", "just",
    "very", "too", "also", "only", "even", "still", "already", "now", "here", "there", "all",
    "any", "some", "more", "most", "other", "such", "than", "like", "well", "yeah", "yes", "ok",
    "okay", "hey", "oh", "um", "uh", "right", "let", "lets", "make", "get", "got", "put", "see",
    "think", "know", "want", "need", "way", "thing", "things", "stuff", "one", "two", "three",
    "first", "second", "next", "last", "new", "good", "great", "nice", "sure", "really",
    "actually", "maybe", "going", "work", "working", "used", "using", "use", "each", "every",
    "both", "your",
];

const NEGATION_TOKENS: &[&str] = &[
    "not", "no", "never", "neither", "without", "drop", "remove", "revert", "wrong", "instead",
];

/// Line openings that mark a line as pasted or tool output, not prose.
const PASTED_LINE_PREFIXES: &[&str] = &[">", "|", "Created At:", "Completed At:", "Command exited"];

/// The entity types asked of the model, in the order their results are read.
pub const ENTITY_TYPES: &[(&str, &str)] = &[
    (
        "system_or_service",
        "software tool, daemon, service, CLI, repository, or library",
    ),
    (
        "ontology_term",
        "ontology class, property, namespace, query language, or data format",
    ),
    (
        "concept",
        "technical concept, algorithm, metric, architecture, or design pattern",
    ),
    ("model_or_agent", "AI model, substrate, or named agent"),
];

/// The relation names asked of the model, in the order their results are read.
pub const RELATION_NAMES: &[&str] = &[
    "uses_or_calls",
    "defines_or_models",
    "connects_or_maps_to",
    "replaces_or_removes",
];

/// The one relation name that withdraws by its own meaning.
const RETRACTING_RELATION: &str = "replaces_or_removes";

fn re(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("built-in pattern compiles"))
}

fn fence_re() -> &'static Regex {
    static C: OnceLock<Regex> = OnceLock::new();
    re(&C, r"(?s)```.*?```")
}

/// URLs and filesystem paths. The two path forms must not follow a word
/// character; that test is made by the caller, as this engine has no lookbehind.
fn path_url_re() -> &'static Regex {
    static C: OnceLock<Regex> = OnceLock::new();
    re(
        &C,
        concat!(
            r#"(?:(?:https?|file)://[^\s<>"')`\]]+"#,
            r#"|/(?:Users|Volumes|private|tmp|var|etc|opt|usr|Library|home)/[^\s<>"')`\]]+"#,
            r#"|~/[^\s<>"')`\]]+)"#
        ),
    )
}

fn concept_re() -> &'static Regex {
    static C: OnceLock<Regex> = OnceLock::new();
    re(
        &C,
        concat!(
            r"(?:`[A-Za-z0-9_.:/-]{2,40}`",
            r"|\b[a-z][a-z0-9-]*:[A-Za-z][A-Za-z0-9_-]*\b",
            r"|\b[A-Z][A-Za-z0-9_-]{2,30}(?:\s+[A-Z][A-Za-z0-9_-]{2,30}){0,2}\b",
            r"|\b[a-z][a-z0-9_-]{3,28}(?:-[a-z0-9_]{2,20})+\b",
            r"|\b(?:ontology|epiplexity|laplacian|eigenvalue|eigenvalues|eigenvector|flux|resonance|",
            r"wavefunction|graph|subgraph|clique|retraction|sparql|shacl|oxigraph|probe|embedding|",
            r"axis|axes|trial|trials|queue|scenario|shotlist|brief|transcript|memory|provenance|",
            r"model|harness|schema|router|daemon|extractor|selector|annotation)\b)"
        ),
    )
}

fn verb_re() -> &'static Regex {
    static C: OnceLock<Regex> = OnceLock::new();
    re(
        &C,
        concat!(
            r"(?i)\b(is|are|was|were|has|have|uses|used|reads|writes|emits|stores|tracks|links|bridges|",
            r"replaces|removes|adds|builds|runs|calls|returns|needs|requires|causes|fixes|breaks|",
            r"subclasses|extends|queries|scores|measures|maps|separates|resolves|retracts)\b"
        ),
    )
}

fn polite_negation_re() -> &'static Regex {
    static C: OnceLock<Regex> = OnceLock::new();
    re(
        &C,
        r"(?i)\b(no worries|no problem|no need|not bad|no kidding)\b",
    )
}

fn sentence_re() -> &'static Regex {
    static C: OnceLock<Regex> = OnceLock::new();
    re(&C, r"[^.!?\n]+[.!?]?")
}

fn word_re() -> &'static Regex {
    static C: OnceLock<Regex> = OnceLock::new();
    re(&C, r"[a-z']+")
}

/// Whitespace as the reference counts it: Unicode whitespace plus the four
/// ASCII separator controls.
fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

fn is_line_break(c: char) -> bool {
    matches!(
        c,
        '\n' | '\r'
            | '\u{0b}'
            | '\u{0c}'
            | '\u{1c}'
            | '\u{1d}'
            | '\u{1e}'
            | '\u{85}'
            | '\u{2028}'
            | '\u{2029}'
    )
}

/// Code point positions of a string, for moving between the byte offsets a
/// search returns and the code point offsets that are stored.
struct Index {
    /// Byte offset of each code point, then the string's byte length.
    starts: Vec<usize>,
}

impl Index {
    fn new(s: &str) -> Self {
        let mut starts: Vec<usize> = s.char_indices().map(|(i, _)| i).collect();
        starts.push(s.len());
        Index { starts }
    }
    fn len(&self) -> usize {
        self.starts.len() - 1
    }
    fn cp(&self, byte: usize) -> usize {
        self.starts
            .binary_search(&byte)
            .expect("a match ends on a code point boundary")
    }
    fn slice<'a>(&self, s: &'a str, start: usize, end: usize) -> &'a str {
        &s[self.starts[start]..self.starts[end]]
    }
}

/// Replace every code point inside the given byte spans with one space.
fn blank(s: &str, spans: &[(usize, usize)]) -> String {
    let mut out = String::with_capacity(s.len());
    let mut k = 0;
    for (i, c) in s.char_indices() {
        while k < spans.len() && i >= spans[k].1 {
            k += 1;
        }
        if k < spans.len() && i >= spans[k].0 {
            out.push(' ');
        } else {
            out.push(c);
        }
    }
    out
}

/// Blank everything that is not the speaker's own prose: fenced blocks, URLs,
/// filesystem paths, and quoted, table or tool-output lines. The result has
/// the same number of code points as the input.
pub fn mask_preserving_offsets(text: &str) -> String {
    let fences: Vec<(usize, usize)> = fence_re()
        .find_iter(text)
        .map(|m| (m.start(), m.end()))
        .collect();
    let step1 = blank(text, &fences);

    let mut spans = Vec::new();
    let mut pos = 0;
    while let Some(m) = path_url_re().find_at(&step1, pos) {
        let first = step1[m.start()..]
            .chars()
            .next()
            .expect("a match is not empty");
        let after_word = step1[..m.start()]
            .chars()
            .next_back()
            .is_some_and(|p| p.is_ascii_alphanumeric() || p == '_');
        if (first == '/' || first == '~') && after_word {
            pos = m.start() + 1;
            continue;
        }
        spans.push((m.start(), m.end()));
        pos = m.end();
    }
    let step2 = blank(&step1, &spans);

    let chars: Vec<char> = step2.chars().collect();
    let mut out = String::with_capacity(step2.len());
    let mut i = 0;
    while i < chars.len() {
        let mut end = i;
        while end < chars.len() && !is_line_break(chars[end]) {
            end += 1;
        }
        let body_end = end;
        if end < chars.len() {
            end += if chars[end] == '\r' && chars.get(end + 1) == Some(&'\n') {
                2
            } else {
                1
            };
        }
        let line = &chars[i..end];
        let rest: String = line.iter().skip_while(|c| is_space(**c)).collect();
        if PASTED_LINE_PREFIXES.iter().any(|p| rest.starts_with(p)) {
            // only "\n", "\r" and "\r\n" endings are kept; any other line
            // break is blanked with the line
            let keep = match &chars[body_end..end] {
                ['\r', '\n'] => 2,
                ['\n'] | ['\r'] => 1,
                _ => 0,
            };
            out.extend(std::iter::repeat_n(' ', line.len() - keep));
            out.extend(&line[line.len() - keep..]);
        } else {
            out.extend(line);
        }
        i = end;
    }
    out
}

/// A mention's canonical form: the entity it names, within this extractor.
pub fn canonical_node(raw: &str) -> String {
    let trimmed = raw
        .trim_matches(|c| "`'\".,:;!?()[]{}".contains(c))
        .to_lowercase();
    let mut out = String::with_capacity(trimmed.len());
    let mut in_space = false;
    for c in trimmed.chars() {
        if is_space(c) {
            if !in_space {
                out.push('_');
            }
            in_space = true;
        } else {
            out.push(c);
            in_space = false;
        }
    }
    out
}

fn is_stopword(s: &str) -> bool {
    STOPWORDS.contains(&s)
}

fn all_digits(s: &str) -> bool {
    !s.is_empty() && s.chars().all(char::is_numeric)
}

fn has_negation(lowered: &str) -> bool {
    word_re()
        .find_iter(lowered)
        .any(|w| NEGATION_TOKENS.contains(&w.as_str()))
}

/// Whose turn it is, for pairing an assistant's turn with the human's reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Speaker {
    Assistant,
    /// The person the conversation is with.
    Human,
    /// Anyone else writing on the user's side: another soul's message, or a
    /// second person. Their turns shape the graph but are nobody's reply.
    Peer,
}

impl Speaker {
    pub fn as_str(self) -> &'static str {
        match self {
            Speaker::Assistant => "assistant",
            Speaker::Human => "human",
            Speaker::Peer => "peer",
        }
    }
}

/// A turn as a source records it, before any is left out.
#[derive(Debug, Clone, Default)]
pub struct RawTurn {
    pub event_id: String,
    pub role: String,
    pub author: String,
    pub text: String,
    pub timestamp: Option<String>,
    /// Set when the turn is a message relayed from another pane or sender.
    pub relayed_from: Option<String>,
}

/// One turn as the extractor needs it.
#[derive(Debug, Clone)]
pub struct TurnText {
    pub event_id: String,
    /// `assistant` or `user`, whatever the source's own word for it.
    pub role: String,
    pub speaker: Speaker,
    pub author: String,
    pub text: String,
    /// When the turn was written, where the source records it.
    pub timestamp: Option<String>,
}

/// Keep the turns somebody wrote, and say whose each is. A turn with no
/// author or no text is left out, which removes tool output and harness
/// notices, and so is a turn whose role is neither side of the dialogue.
/// `human` names the person; left unset, it is the author of the most
/// unrelayed user turns.
pub fn filter_and_classify(raw: &[RawTurn], human: Option<&str>) -> Vec<TurnText> {
    let relayed = |t: &RawTurn| {
        t.relayed_from
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
    };
    let own_voice = |t: &RawTurn| !t.author.contains("-on-") && !relayed(t);
    let kept: Vec<(&RawTurn, &'static str)> = raw
        .iter()
        .filter(|t| !t.text.trim().is_empty() && !t.author.trim().is_empty())
        .filter_map(|t| match t.role.trim().to_lowercase().as_str() {
            "assistant" | "model" => Some((t, "assistant")),
            "user" | "user_explicit" => Some((t, "user")),
            _ => None,
        })
        .collect();
    let human: Option<String> = human
        .map(str::trim)
        .filter(|h| !h.is_empty())
        .map(str::to_string)
        .or_else(|| {
            let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
            for (t, role) in &kept {
                if *role == "user" && own_voice(t) {
                    *counts.entry(t.author.trim()).or_default() += 1;
                }
            }
            // the most turns; of equals, the name that sorts first
            counts
                .into_iter()
                .max_by_key(|(name, n)| (*n, std::cmp::Reverse(*name)))
                .map(|(name, _)| name.to_string())
        });
    kept.into_iter()
        .map(|(t, role)| {
            let author = t.author.trim();
            let speaker = if role == "assistant" {
                Speaker::Assistant
            } else if own_voice(t) && human.as_deref().is_none_or(|h| h == author) {
                Speaker::Human
            } else {
                Speaker::Peer
            };
            TurnText {
                event_id: t.event_id.clone(),
                role: role.to_string(),
                speaker,
                author: author.to_string(),
                text: t.text.clone(),
                timestamp: t.timestamp.clone(),
            }
        })
        .collect()
}

/// One place in a turn's text where a thing is named.
#[derive(Debug, Clone, PartialEq)]
pub struct Mention {
    pub surface: String,
    /// The canonical form: the entity this mention names.
    pub node: String,
    /// `entity/<type>`.
    pub event_type: String,
    pub start: usize,
    pub end: usize,
    pub score: Option<f64>,
}

type Span = (usize, usize);

/// A candidate relation between two mentions of one turn, before the graph
/// has been consulted.
#[derive(Debug, Clone)]
pub struct Link {
    pub u: String,
    pub p: String,
    pub v: String,
    pub u_span: Span,
    pub v_span: Span,
    pub question: bool,
    pub score: Option<f64>,
}

/// A relation the model proposed, awaiting the sentence scan.
struct PresetArc {
    link: Link,
    retracting: bool,
}

/// What was found in one turn.
#[derive(Debug, Clone)]
pub struct Extracted {
    pub mentions: Vec<Mention>,
    pub assertions: Vec<Link>,
    pub retractions: Vec<Link>,
    /// Entities named inside a question.
    pub open_nodes: BTreeSet<String>,
}

/// Link the mentions of each sentence, in order, into candidate assertions and
/// candidate retractions. Relations the model proposed are taken first and are
/// not proposed again by the sentence scan.
fn link_sentence_mentions(
    masked: &str,
    mentions: &[Mention],
    preset: &[PresetArc],
) -> (Vec<Link>, Vec<Link>, BTreeSet<String>) {
    let idx = Index::new(masked);
    let mut assertions = Vec::new();
    let mut retractions = Vec::new();
    let mut open_nodes = BTreeSet::new();
    let mut seen: HashSet<(Span, Span)> = HashSet::new();
    let valid: HashSet<Span> = mentions.iter().map(|m| (m.start, m.end)).collect();

    for arc in preset {
        let (u_sp, v_sp) = (arc.link.u_span, arc.link.v_span);
        if !valid.contains(&u_sp) || !valid.contains(&v_sp) || arc.link.u == arc.link.v {
            continue;
        }
        let lo = u_sp.0.min(v_sp.0).saturating_sub(40);
        let hi = idx.len().min(u_sp.1.max(v_sp.1) + 40);
        let ctx = idx.slice(masked, lo, hi);
        let negated = has_negation(&ctx.to_lowercase()) && !polite_negation_re().is_match(ctx);
        let mut link = arc.link.clone();
        link.question = ctx.contains('?');
        seen.insert((u_sp, v_sp));
        if arc.retracting || negated {
            retractions.push(link);
        } else {
            assertions.push(link);
        }
    }

    for sent in sentence_re().find_iter(masked) {
        let (s_start, s_end) = (idx.cp(sent.start()), idx.cp(sent.end()));
        let in_sentence: Vec<&Mention> = mentions
            .iter()
            .filter(|m| m.start >= s_start && m.end <= s_end)
            .collect();
        if in_sentence.is_empty() {
            continue;
        }
        let text = sent.as_str();
        let is_question = text.contains('?');
        let negated = has_negation(&text.to_lowercase()) && !polite_negation_re().is_match(text);
        if is_question {
            open_nodes.extend(in_sentence.iter().map(|m| m.node.clone()));
        }
        for (i, pair) in in_sentence.windows(2).enumerate() {
            let (m1, m2) = (pair[0], pair[1]);
            if m1.node == m2.node {
                continue;
            }
            let (sp1, sp2) = ((m1.start, m1.end), (m2.start, m2.end));
            if seen.contains(&(sp1, sp2)) || seen.contains(&(sp2, sp1)) {
                continue;
            }
            if m2.start - m1.end > 140 {
                continue;
            }
            let between = idx.slice(masked, m1.end, m2.start);
            let pred = match verb_re().captures(between) {
                Some(c) => c[1].to_lowercase(),
                None if is_question => "questions_link".to_string(),
                None => "relates_to".to_string(),
            };
            let link = Link {
                u: m1.node.clone(),
                p: pred,
                v: m2.node.clone(),
                u_span: sp1,
                v_span: sp2,
                question: is_question,
                score: None,
            };
            if negated && (has_negation(&between.to_lowercase()) || i == 0) {
                retractions.push(link);
            } else {
                assertions.push(link);
            }
        }
    }
    (assertions, retractions, open_nodes)
}

/// Find mentions by pattern alone. Needs no model.
pub fn extract_pattern(text: &str) -> Extracted {
    let masked = mask_preserving_offsets(text);
    let (raw_idx, idx) = (Index::new(text), Index::new(&masked));
    let mut mentions = Vec::new();
    for m in concept_re().find_iter(&masked) {
        let (start, end) = (idx.cp(m.start()), idx.cp(m.end()));
        let surface = raw_idx.slice(text, start, end);
        let node = canonical_node(surface);
        if node.chars().count() < 3 || is_stopword(&node) || all_digits(&node) {
            continue;
        }
        mentions.push(Mention {
            surface: surface.to_string(),
            node,
            event_type: "entity/concept".to_string(),
            start,
            end,
            score: None,
        });
    }
    let (assertions, retractions, open_nodes) = link_sentence_mentions(&masked, &mentions, &[]);
    Extracted {
        mentions,
        assertions,
        retractions,
        open_nodes,
    }
}

fn round4(x: f64) -> f64 {
    format!("{x:.4}")
        .parse()
        .expect("a formatted number parses")
}

fn round3(x: f64) -> f64 {
    format!("{x:.3}")
        .parse()
        .expect("a formatted number parses")
}

fn span_of(v: &Value, what: &str) -> Result<Span> {
    let get = |k: &str| {
        v.get(k)
            .and_then(Value::as_u64)
            .map(|n| n as usize)
            .ok_or_else(|| anyhow!("{what}: `{k}` is missing or is not a whole number"))
    };
    Ok((get("start")?, get("end")?))
}

fn confidence(v: &Value) -> f64 {
    v.get("confidence").and_then(Value::as_f64).unwrap_or(0.5)
}

/// Build one turn's findings from the model's answer for that turn: the
/// `entities` and `relation_extraction` objects GLiNER2 returns when asked for
/// spans and confidences over the masked text.
pub fn extract_from_model(text: &str, result: &Value) -> Result<Extracted> {
    let masked = mask_preserving_offsets(text);
    let raw_idx = Index::new(text);
    let slice = |(s, e): Span| -> Result<&str> {
        if s >= e || e > raw_idx.len() {
            bail!(
                "span {s}..{e} lies outside a text of {} code points",
                raw_idx.len()
            );
        }
        Ok(raw_idx.slice(text, s, e))
    };

    let mut order: Vec<Span> = Vec::new();
    let mut by_span: HashMap<Span, Mention> = HashMap::new();
    let entities = result.get("entities");
    for (etype, _) in ENTITY_TYPES {
        let Some(items) = entities
            .and_then(|e| e.get(*etype))
            .and_then(Value::as_array)
        else {
            continue;
        };
        for item in items {
            let span = span_of(item, "entity")?;
            let surface = slice(span)?;
            if item.get("text").and_then(Value::as_str) != Some(surface) {
                bail!(
                    "entity span {}..{} does not hold the text the model reported",
                    span.0,
                    span.1
                );
            }
            let node = canonical_node(surface);
            if node.chars().count() < 2 || is_stopword(&node) || all_digits(&node) {
                continue;
            }
            let score = round4(
                item.get("confidence")
                    .and_then(Value::as_f64)
                    .ok_or_else(|| anyhow!("entity: `confidence` is missing"))?,
            );
            if by_span
                .get(&span)
                .is_some_and(|prev| prev.score >= Some(score))
            {
                continue;
            }
            if !by_span.contains_key(&span) {
                order.push(span);
            }
            by_span.insert(
                span,
                Mention {
                    surface: surface.to_string(),
                    node,
                    event_type: format!("entity/{etype}"),
                    start: span.0,
                    end: span.1,
                    score: Some(score),
                },
            );
        }
    }

    let mut preset = Vec::new();
    let relations = result.get("relation_extraction");
    for rname in RELATION_NAMES {
        let Some(rels) = relations
            .and_then(|r| r.get(*rname))
            .and_then(Value::as_array)
        else {
            continue;
        };
        for rel in rels {
            let (head, tail) = (&rel["head"], &rel["tail"]);
            let (h_span, t_span) = (
                span_of(head, "relation head")?,
                span_of(tail, "relation tail")?,
            );
            let (hu, tv) = (
                canonical_node(slice(h_span)?),
                canonical_node(slice(t_span)?),
            );
            if hu.chars().count() < 2 || tv.chars().count() < 2 || hu == tv {
                continue;
            }
            if is_stopword(&hu) || is_stopword(&tv) {
                continue;
            }
            for (span, node, end) in [(h_span, &hu, head), (t_span, &tv, tail)] {
                if let std::collections::hash_map::Entry::Vacant(slot) = by_span.entry(span) {
                    order.push(span);
                    slot.insert(Mention {
                        surface: slice(span)?.to_string(),
                        node: node.clone(),
                        event_type: "entity/concept".to_string(),
                        start: span.0,
                        end: span.1,
                        score: Some(round4(confidence(end))),
                    });
                }
            }
            preset.push(PresetArc {
                link: Link {
                    u: hu,
                    p: rname.to_string(),
                    v: tv,
                    u_span: h_span,
                    v_span: t_span,
                    question: false,
                    score: Some(round4(confidence(rel))),
                },
                retracting: *rname == RETRACTING_RELATION,
            });
        }
    }

    // earliest first and, at one start, longest first; a mention overlapping
    // one already kept is dropped
    let mut ordered: Vec<Mention> = order.iter().map(|s| by_span[s].clone()).collect();
    ordered.sort_by_key(|m| (m.start, std::cmp::Reverse(m.end - m.start)));
    let mut mentions: Vec<Mention> = Vec::new();
    for m in ordered {
        if mentions
            .iter()
            .all(|k| m.end <= k.start || m.start >= k.end)
        {
            mentions.push(m);
        }
    }

    let (assertions, retractions, open_nodes) = link_sentence_mentions(&masked, &mentions, &preset);
    Ok(Extracted {
        mentions,
        assertions,
        retractions,
        open_nodes,
    })
}

/// Where Iris answers entity and relation extraction when nothing else is
/// configured.
pub const DEFAULT_IRIS_URL: &str = "http://127.0.0.1:1215/gliner2-extract";
/// The model's confidence below which a span is not reported.
const MODEL_THRESHOLD: f64 = 0.48;
/// Turns sent to the model in one request.
const MODEL_BATCH: usize = 16;

/// Find mentions and relations with GLiNER2, served by Iris at `url`. The
/// model is sent the masked text of each turn, in batches, and is asked to
/// read a long turn in overlapping windows so nothing past its input limit
/// is lost.
pub fn extract_with_model(url: &str, turns: &[TurnText]) -> Result<Vec<Extracted>> {
    // Written out by hand: the model's answer depends on the order the
    // types are named in, and a JSON object built in memory would sort them.
    let quoted = |text: &str| Value::from(text).to_string();
    let entities: Vec<String> = ENTITY_TYPES
        .iter()
        .map(|(name, meaning)| format!("{}:{}", quoted(name), quoted(meaning)))
        .collect();
    let relations: Vec<String> = RELATION_NAMES
        .iter()
        .map(|name| format!("{{{}:{{\"head\":\"\",\"tail\":\"\"}}}}", quoted(name)))
        .collect();
    let schemas = format!(
        "{{\"entities\":{{{}}},\"relations\":[{}]}}",
        entities.join(","),
        relations.join(",")
    );
    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(300))
        .build()?;
    let mut out = Vec::with_capacity(turns.len());
    for batch in turns.chunks(MODEL_BATCH) {
        let texts: Vec<String> = batch
            .iter()
            .map(|t| mask_preserving_offsets(&t.text))
            .collect();
        let body = format!(
            "{{\"texts\":{},\"schemas\":{schemas},\"threshold\":{MODEL_THRESHOLD},\
             \"include_spans\":true,\"include_confidence\":true,\"chunk_size\":384,\"chunk_overlap\":64}}",
            serde_json::to_string(&texts)?
        );
        // raveld's service token goes with the call; a 401 gets one fresh
        // token and one more try.
        let send = |fresh: bool| {
            let req = client
                .post(url)
                .header("content-type", "application/json")
                .body(body.clone());
            match crate::client::service_token(fresh) {
                Some(t) => req.bearer_auth(t),
                None => req,
            }
            .send()
            .map_err(|e| anyhow!("Iris did not answer at {url}: {e}"))
        };
        let mut response = send(false)?;
        if response.status() == reqwest::StatusCode::UNAUTHORIZED {
            response = send(true)?;
        }
        let status = response.status();
        let body: Value = response
            .json()
            .map_err(|e| anyhow!("Iris at {url} answered {status} with no JSON: {e}"))?;
        if !status.is_success() {
            bail!("Iris at {url} answered {status}: {body}");
        }
        let results = body
            .get("results")
            .and_then(Value::as_array)
            .filter(|r| r.len() == batch.len())
            .ok_or_else(|| anyhow!("Iris at {url} did not return one result per text"))?;
        for (turn, result) in batch.iter().zip(results) {
            out.push(
                extract_from_model(&turn.text, result)
                    .map_err(|e| anyhow!("turn {}: {e}", turn.event_id))?,
            );
        }
    }
    Ok(out)
}

/// The earlier claim a retraction withdraws, named by the fields its id is
/// made from.
#[derive(Debug, Clone, PartialEq)]
pub struct ClaimRef {
    pub event_id: String,
    pub subj: String,
    pub pred: String,
    pub obj: String,
    pub polarity: &'static str,
}

/// A relation as stated in one turn, after the graph has been consulted.
#[derive(Debug, Clone)]
pub struct Relation {
    pub subj: String,
    pub pred: String,
    pub obj: String,
    /// `assert`, `retract` or `question`.
    pub polarity: &'static str,
    pub head_span: Span,
    pub tail_span: Span,
    /// Present on a retraction and on nothing else.
    pub supersedes: Option<ClaimRef>,
    /// `bridge`, `open`, `local` or `retract`.
    pub channel: &'static str,
    /// How many turns back the older of its two entities was first named.
    pub span_turns: usize,
    pub score: Option<f64>,
}

/// One turn's findings and scores.
#[derive(Debug, Clone)]
pub struct TurnTopology {
    pub event_id: String,
    pub role: String,
    pub speaker: Speaker,
    pub author: String,
    /// The turn's length in code points.
    pub text_len: usize,
    pub mentions: Vec<Mention>,
    pub relations: Vec<Relation>,
    pub regime: &'static str,
    pub delta_s: f64,
    pub f_open: f64,
    pub delta_h: f64,
    pub bridges: usize,
    pub retractions: usize,
    pub max_span: usize,
    pub fiedler: f64,
}

type Adjacency = BTreeMap<String, BTreeMap<String, f64>>;

/// Hops between two entities, or 999 when either is absent or they are more
/// than `CAP` hops apart.
fn hop_distance(adj: &Adjacency, src: &str, dst: &str) -> usize {
    const CAP: usize = 5;
    if !adj.contains_key(src) || !adj.contains_key(dst) {
        return 999;
    }
    if src == dst {
        return 0;
    }
    let mut queue: VecDeque<(&str, usize)> = VecDeque::from([(src, 0)]);
    let mut visited: HashSet<&str> = HashSet::from([src]);
    while let Some((cur, dist)) = queue.pop_front() {
        if dist >= CAP {
            continue;
        }
        for next in adj[cur].keys() {
            if next == dst {
                return dist + 1;
            }
            if visited.insert(next) {
                queue.push_back((next, dist + 1));
            }
        }
    }
    999
}

/// A connected component up to this many entities is solved exactly.
const DENSE_COMPONENT_LIMIT: usize = 96;
/// Vectors carried by the approximate solve of a larger component.
const SUBSPACE_BLOCK: usize = 16;
/// Modes kept for the phase angle between two entities.
const PHASE_MODES: usize = 12;
/// An eigenvalue at or below this is the component's constant mode, which
/// says nothing about its shape, and is left out.
const TRIVIAL_EIGENVALUE: f64 = 1e-7;
const GOLDEN_RATIO_CONJUGATE: f64 = 0.6180339887498949;

/// The low modes of one connected component.
struct Spectrum {
    /// Each entity's row in `coords`.
    index: HashMap<String, usize>,
    /// Eigenvalues above the trivial one, ascending, at most `PHASE_MODES`.
    values: Vec<f64>,
    /// Each entity's coordinates in those modes.
    coords: Vec<Vec<f64>>,
}

/// Eigenvalues ascending, held to 0..=2, with the matching eigenvectors as
/// columns of the returned matrix.
fn symmetric_eigen(m: nalgebra::DMatrix<f64>) -> (Vec<f64>, nalgebra::DMatrix<f64>) {
    let n = m.nrows();
    let eig = nalgebra::SymmetricEigen::new(m);
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|x, y| eig.eigenvalues[*x].total_cmp(&eig.eigenvalues[*y]));
    let values = order
        .iter()
        .map(|k| eig.eigenvalues[*k].clamp(0.0, 2.0))
        .collect();
    let vectors = nalgebra::DMatrix::from_fn(n, n, |i, j| eig.eigenvectors[(i, order[j])]);
    (values, vectors)
}

type Columns = Vec<Vec<f64>>;

fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

fn subtract_along(v: &mut [f64], direction: &[f64]) {
    let c = dot(direction, v);
    v.iter_mut().zip(direction).for_each(|(x, d)| *x -= d * c);
}

/// Orthonormal columns spanning the input's, with the constant mode `z0`
/// removed. A column with nothing left is dropped.
fn orthonormalize(columns: &Columns, z0: &[f64]) -> Columns {
    let mut kept: Columns = Vec::with_capacity(columns.len());
    for column in columns {
        let mut v = column.clone();
        for _ in 0..2 {
            subtract_along(&mut v, z0);
            for q in &kept {
                subtract_along(&mut v, q);
            }
        }
        let norm = dot(&v, &v).sqrt();
        if norm > 1e-10 {
            v.iter_mut().for_each(|x| *x /= norm);
            kept.push(v);
        }
    }
    kept
}

/// The normalized Laplacian of one component, as its off-diagonal entries.
struct Laplacian {
    rows: Vec<usize>,
    cols: Vec<usize>,
    weights: Vec<f64>,
}

impl Laplacian {
    fn apply(&self, x: &[f64]) -> Vec<f64> {
        let mut out = x.to_vec();
        for ((r, c), w) in self.rows.iter().zip(&self.cols).zip(&self.weights) {
            out[*r] -= w * x[*c];
        }
        out
    }

    /// Strengthen the modes below `low_cut` and weaken those above it.
    fn chebyshev(&self, q: &Columns, z0: &[f64], degree: usize, low_cut: f64) -> Columns {
        let center = 0.5 * (2.0 + low_cut);
        let radius = 0.5 * (2.0 - low_cut);
        let filtered = q
            .iter()
            .map(|column| {
                let mut previous = column.clone();
                let lq = self.apply(column);
                let mut current: Vec<f64> = column
                    .iter()
                    .zip(&lq)
                    .map(|(x, l)| (center * x - l) / radius)
                    .collect();
                subtract_along(&mut current, z0);
                for _ in 2..=degree {
                    let lt = self.apply(&current);
                    let mut next: Vec<f64> = (0..current.len())
                        .map(|i| (2.0 / radius) * (center * current[i] - lt[i]) - previous[i])
                        .collect();
                    subtract_along(&mut next, z0);
                    previous = std::mem::replace(&mut current, next);
                }
                current
            })
            .collect();
        orthonormalize(&filtered, z0)
    }
}

/// The low modes of one connected component of the graph. A small component
/// is solved exactly. A large one is solved within a fixed block of vectors,
/// started from a fixed pattern and sharpened by three filter passes, so the
/// same graph always gives the same answer.
fn solve_component(nodes: &BTreeSet<String>, adj: &Adjacency) -> Spectrum {
    let m = nodes.len();
    let index: HashMap<String, usize> = nodes
        .iter()
        .enumerate()
        .map(|(i, u)| (u.clone(), i))
        .collect();
    if m < 2 {
        return Spectrum {
            index,
            values: Vec::new(),
            coords: vec![Vec::new(); m],
        };
    }
    let (mut rows, mut cols, mut weights) = (Vec::new(), Vec::new(), Vec::new());
    let mut deg = vec![0.0f64; m];
    for u in nodes {
        for (v, w) in &adj[u] {
            if u != v {
                if let Some(iv) = index.get(v) {
                    rows.push(index[u]);
                    cols.push(*iv);
                    weights.push(*w);
                    deg[index[u]] += *w;
                }
            }
        }
    }
    let inv_sqrt: Vec<f64> = deg
        .iter()
        .map(|d| {
            if *d > 0.0 {
                1.0 / d.max(1e-12).sqrt()
            } else {
                0.0
            }
        })
        .collect();
    for (w, (r, c)) in weights.iter_mut().zip(rows.iter().zip(&cols)) {
        *w *= inv_sqrt[*r] * inv_sqrt[*c];
    }
    let keep = |values: Vec<f64>, vector: &dyn Fn(usize, usize) -> f64| {
        let modes: Vec<usize> = (0..values.len())
            .filter(|k| values[*k] > TRIVIAL_EIGENVALUE)
            .take(PHASE_MODES)
            .collect();
        (
            modes.iter().map(|k| values[*k]).collect::<Vec<f64>>(),
            (0..m)
                .map(|i| modes.iter().map(|k| vector(i, *k)).collect())
                .collect::<Vec<Vec<f64>>>(),
        )
    };

    if m <= DENSE_COMPONENT_LIMIT {
        let mut lap = nalgebra::DMatrix::<f64>::identity(m, m);
        for ((r, c), w) in rows.iter().zip(&cols).zip(&weights) {
            lap[(*r, *c)] -= w;
        }
        let lap = (&lap + lap.transpose()) * 0.5;
        let (values, vectors) = symmetric_eigen(lap);
        let (values, coords) = keep(values, &|i, k| vectors[(i, k)]);
        return Spectrum {
            index,
            values,
            coords,
        };
    }

    let lap = Laplacian {
        rows,
        cols,
        weights,
    };
    let mut z0: Vec<f64> = deg.iter().map(|d| d.sqrt()).collect();
    let norm = dot(&z0, &z0).sqrt();
    z0.iter_mut().for_each(|x| *x /= norm);
    let block = SUBSPACE_BLOCK.min(m - 1);
    let start: Columns = (1..=block)
        .map(|j| {
            (1..=m)
                .map(|i| (i as f64 * j as f64 * GOLDEN_RATIO_CONJUGATE).sin())
                .collect()
        })
        .collect();
    let mut q = orthonormalize(&start, &z0);
    for (degree, low_cut) in [(10, 0.35), (12, 0.12), (12, 0.12)] {
        q = lap.chebyshev(&q, &z0, degree, low_cut);
    }
    let lq: Columns = q.iter().map(|column| lap.apply(column)).collect();
    let k = q.len();
    let projected =
        nalgebra::DMatrix::from_fn(k, k, |a, b| 0.5 * (dot(&q[a], &lq[b]) + dot(&q[b], &lq[a])));
    let (values, rotation) = symmetric_eigen(projected);
    let (values, coords) = keep(values, &|i, mode| {
        (0..k).map(|c| q[c][i] * rotation[(c, mode)]).sum()
    });
    Spectrum {
        index,
        values,
        coords,
    }
}

/// The whole-turn label, decided from the turn's scores alone.
pub fn classify_regime(
    bridges: usize,
    retractions: usize,
    f_open: f64,
    delta_s: f64,
    delta_h: f64,
) -> &'static str {
    if bridges >= 2 {
        "regime/muse-bridge"
    } else if retractions > 0 {
        "regime/structural-retraction"
    } else if f_open >= 8.0 && delta_s < 2.0 {
        "regime/phase-boundary"
    } else if delta_h >= 2.1 && delta_s < 1.0 {
        "regime/clique-spin"
    } else {
        "regime/steady"
    }
}

/// Apply each turn's findings to one graph, in order, and score every turn by
/// how it changed that graph. `with_spectrum` off leaves out the eigenvalue
/// terms (`fiedler`, and the phase part of `f_open`).
pub fn run_trajectory(
    turns: &[TurnText],
    extracted: &[Extracted],
    with_spectrum: bool,
) -> Vec<TurnTopology> {
    let mut first_seen: HashMap<String, usize> = HashMap::new();
    let mut volatility: HashMap<String, f64> = HashMap::new();
    let mut active: HashMap<(String, String), ClaimRef> = HashMap::new();
    let mut adj: Adjacency = BTreeMap::new();
    // each entity's component, named by the component's smallest entity,
    // and each component's solved modes
    let mut component_of: HashMap<String, String> = HashMap::new();
    let mut solved: BTreeMap<String, Spectrum> = BTreeMap::new();
    let mut results = Vec::with_capacity(turns.len());
    let pair_key = |u: &str, v: &str| {
        if u <= v {
            (u.to_string(), v.to_string())
        } else {
            (v.to_string(), u.to_string())
        }
    };

    for (i, (turn, ext)) in turns.iter().zip(extracted).enumerate() {
        let t = i + 1;
        let previous = volatility.clone();
        let turn_nodes: BTreeSet<&str> = ext.mentions.iter().map(|m| m.node.as_str()).collect();
        let mut new_nodes: BTreeSet<&str> = BTreeSet::new();
        for u in &turn_nodes {
            let asked = ext.open_nodes.contains(*u);
            if !first_seen.contains_key(*u) {
                first_seen.insert(u.to_string(), t);
                new_nodes.insert(u);
                volatility.insert(u.to_string(), if asked { 0.9 } else { 0.75 });
            } else if asked {
                let now = (volatility.get(*u).copied().unwrap_or(0.3) + 0.25).min(1.0);
                volatility.insert(u.to_string(), now);
            }
        }

        let (mut bridges, mut clique_edges, mut span_bits) = (0usize, 0usize, 0.0f64);
        let mut relations: Vec<Relation> = Vec::new();
        let mut touched: BTreeSet<String> = BTreeSet::new();
        for e in &ext.assertions {
            let before = hop_distance(&adj, &e.u, &e.v);
            let origin_u = first_seen.get(&e.u).copied().unwrap_or(t);
            let origin_v = first_seen.get(&e.v).copied().unwrap_or(t);
            let span = (t - origin_u).max(t - origin_v);
            let is_bridge = (origin_u < t || origin_v < t) && before >= 4;
            if is_bridge {
                bridges += 1;
            }
            if span >= 2 {
                span_bits += (1.0 + span as f64).log2();
            }
            if before <= 2 && span <= 1 {
                clique_edges += 1;
            }
            *adj.entry(e.u.clone())
                .or_default()
                .entry(e.v.clone())
                .or_default() += 1.0;
            *adj.entry(e.v.clone())
                .or_default()
                .entry(e.u.clone())
                .or_default() += 1.0;
            touched.extend([e.u.clone(), e.v.clone()]);

            let polarity = if e.question { "question" } else { "assert" };
            if polarity == "assert" {
                active.insert(
                    pair_key(&e.u, &e.v),
                    ClaimRef {
                        event_id: turn.event_id.clone(),
                        subj: e.u.clone(),
                        pred: e.p.clone(),
                        obj: e.v.clone(),
                        polarity: "assert",
                    },
                );
            }
            let channel = if is_bridge || span >= 3 {
                "bridge"
            } else if e.question || new_nodes.contains(e.v.as_str()) {
                "open"
            } else {
                "local"
            };
            relations.push(Relation {
                subj: e.u.clone(),
                pred: e.p.clone(),
                obj: e.v.clone(),
                polarity,
                head_span: e.u_span,
                tail_span: e.v_span,
                supersedes: None,
                channel,
                span_turns: span,
                score: e.score,
            });
        }

        let mut retracted = 0usize;
        for r in &ext.retractions {
            // negative wording about a pair nothing has asserted withdraws nothing
            let Some(prior) = active.remove(&pair_key(&r.u, &r.v)) else {
                continue;
            };
            retracted += 1;
            touched.extend([r.u.clone(), r.v.clone()]);
            for (a, b) in [(&r.u, &r.v), (&r.v, &r.u)] {
                if let Some(nbrs) = adj.get_mut(a) {
                    nbrs.remove(b);
                    if nbrs.is_empty() {
                        adj.remove(a);
                    }
                }
            }
            relations.push(Relation {
                subj: r.u.clone(),
                pred: r.p.clone(),
                obj: r.v.clone(),
                polarity: "retract",
                head_span: r.u_span,
                tail_span: r.v_span,
                supersedes: Some(prior),
                channel: "retract",
                span_turns: 0,
                score: r.score,
            });
        }

        let degree = |adj: &Adjacency, u: &str| adj.get(u).map_or(0, BTreeMap::len);
        let mut resolved = 0.0f64;
        for u in &turn_nodes {
            let mut now = 1.0 / (1.0 + 0.8 * degree(&adj, u) as f64);
            if ext.open_nodes.contains(*u) {
                now = (now + 0.25).min(1.0);
            }
            let before = previous.get(*u).copied().unwrap_or(now);
            if before > now && first_seen[*u] < t {
                resolved += before - now;
            }
            volatility.insert(u.to_string(), now);
        }

        let (mut fiedler, mut flux) = (0.0f64, 0.0f64);
        if with_spectrum {
            // every component an edge was added to or taken from is found
            // again and solved again; the rest keep their solved modes
            if !touched.is_empty() {
                let stale: HashSet<&String> =
                    touched.iter().filter_map(|u| component_of.get(u)).collect();
                let mut recheck = touched.clone();
                recheck.extend(
                    component_of
                        .iter()
                        .filter(|(_, root)| stale.contains(root))
                        .map(|(u, _)| u.clone()),
                );
                let stale: Vec<String> = stale.into_iter().cloned().collect();
                for root in &stale {
                    solved.remove(root);
                }
                component_of.retain(|_, root| !stale.contains(root));
                let mut visited: HashSet<String> = HashSet::new();
                for start in &recheck {
                    if visited.contains(start) {
                        continue;
                    }
                    if !adj.contains_key(start) {
                        component_of.remove(start);
                        continue;
                    }
                    let mut component: BTreeSet<String> = BTreeSet::from([start.clone()]);
                    let mut queue: VecDeque<&String> = VecDeque::from([start]);
                    while let Some(cur) = queue.pop_front() {
                        for next in adj[cur].keys() {
                            if component.insert(next.clone()) {
                                queue.push_back(next);
                            }
                        }
                    }
                    let root = component
                        .first()
                        .expect("a component holds its start")
                        .clone();
                    for u in &component {
                        component_of.insert(u.clone(), root.clone());
                    }
                    solved.insert(root, solve_component(&component, &adj));
                    visited.extend(component);
                }
            }
            // the largest component speaks for the graph; of equals, the one
            // whose name sorts last
            if let Some(primary) = solved
                .iter()
                .max_by_key(|(root, s)| (s.index.len(), *root))
                .map(|(_, s)| s)
            {
                fiedler = primary.values.first().copied().unwrap_or(0.0);
            }
            for e in &ext.assertions {
                let (Some(root), Some(other)) = (component_of.get(&e.u), component_of.get(&e.v))
                else {
                    continue;
                };
                let Some(spectrum) = solved.get(root).filter(|_| root == other) else {
                    continue;
                };
                let (tu, tv) = (
                    &spectrum.coords[spectrum.index[&e.u]],
                    &spectrum.coords[spectrum.index[&e.v]],
                );
                let (nu, nv) = (dot(tu, tu).sqrt(), dot(tv, tv).sqrt());
                if tu.is_empty() || nu <= 1e-9 || nv <= 1e-9 {
                    continue;
                }
                let cos = (dot(tu, tv) / (nu * nv)).clamp(-1.0, 1.0);
                let sin = (1.0 - cos * cos).max(0.0).sqrt();
                let anchor = |u: &str| ((degree(&adj, u) as f64).ln_1p() / 2.5 + 0.2).min(1.0);
                let open = |u: &str| volatility.get(u).copied().unwrap_or(0.5);
                flux += (anchor(&e.u) * open(&e.v) - anchor(&e.v) * open(&e.u)).abs() * sin;
            }
        }

        let isolated_new = new_nodes.iter().filter(|u| degree(&adj, u) == 0).count();
        let new_open: f64 = new_nodes.iter().map(|u| volatility[*u]).sum();
        let delta_s = round3(1.5 * bridges as f64 + 0.45 * span_bits + 1.2 * resolved);
        let f_open = round3(0.6 * new_open + 0.8 * flux);
        let delta_h = round3(0.7 * clique_edges as f64 + 0.4 * isolated_new as f64);
        results.push(TurnTopology {
            event_id: turn.event_id.clone(),
            role: turn.role.clone(),
            speaker: turn.speaker,
            author: turn.author.clone(),
            text_len: turn.text.chars().count(),
            mentions: ext.mentions.clone(),
            max_span: relations.iter().map(|r| r.span_turns).max().unwrap_or(0),
            relations,
            regime: classify_regime(bridges, retracted, f_open, delta_s, delta_h),
            delta_s,
            f_open,
            delta_h,
            bridges,
            retractions: retracted,
            fiedler: round4(fiedler),
        });
    }
    results
}

/// How strongly the human's turns build on the assistant turns just before
/// them: each such pair counts the human turn's `delta_s`, weighted by the
/// entities the two turns share.
fn dyadic_score(trajectory: &[TurnTopology]) -> f64 {
    let nodes = |r: &TurnTopology| {
        r.mentions
            .iter()
            .map(|m| m.node.clone())
            .collect::<BTreeSet<String>>()
    };
    trajectory
        .windows(2)
        .filter(|w| w[0].speaker == Speaker::Assistant && w[1].speaker == Speaker::Human)
        .map(|w| w[1].delta_s * (0.25 + nodes(&w[0]).intersection(&nodes(&w[1])).count() as f64))
        .sum()
}

/// One step of the SplitMix64 generator: the next state and its output.
fn splitmix64(state: u64) -> (u64, u64) {
    let state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    (state, z ^ (z >> 31))
}

/// The dyadic score of the turns in their true order, over its mean across
/// `shuffles` seeded reorderings of the same turns. Well above 1 means the
/// score depends on the order the conversation happened in.
pub fn permutation_gate(
    turns: &[TurnText],
    extracted: &[Extracted],
    forward: &[TurnTopology],
    shuffles: usize,
    seed: u64,
) -> f64 {
    let mut state = seed;
    let mut total = 0.0;
    for _ in 0..shuffles {
        let mut order: Vec<usize> = (0..turns.len()).collect();
        for i in (1..order.len()).rev() {
            let (next, random) = splitmix64(state);
            state = next;
            order.swap(i, (random % (i as u64 + 1)) as usize);
        }
        let shuffled_turns: Vec<TurnText> = order.iter().map(|i| turns[*i].clone()).collect();
        let shuffled_found: Vec<Extracted> = order.iter().map(|i| extracted[*i].clone()).collect();
        total += dyadic_score(&run_trajectory(&shuffled_turns, &shuffled_found, false));
    }
    let mean = total / shuffles.max(1) as f64;
    round3(dyadic_score(forward) / mean.max(1e-6))
}

/// What followed one assistant author's turns, over a conversation.
#[derive(Debug, Clone, PartialEq)]
pub struct AuthorSummary {
    /// Assistant turns of this author that a human turn followed.
    pub pairs: usize,
    pub mean_assistant_f_open: f64,
    pub mean_human_delta_s: f64,
    pub human_retractions: usize,
}

/// Group each assistant-then-human pair of turns by the assistant's author.
/// Consecutive turns of one speaker and author count as one turn. A peer's
/// turn between the two breaks the pair.
pub fn summarize_by_author(trajectory: &[TurnTopology]) -> BTreeMap<String, AuthorSummary> {
    // (speaker, author, delta_s, f_open, retractions)
    let mut merged: Vec<(Speaker, &str, f64, f64, usize)> = Vec::new();
    for r in trajectory {
        match merged.last_mut() {
            Some(last) if last.0 == r.speaker && last.1 == r.author => {
                last.2 = round3(last.2 + r.delta_s);
                last.3 = round3(last.3 + r.f_open);
                last.4 += r.retractions;
            }
            _ => merged.push((r.speaker, &r.author, r.delta_s, r.f_open, r.retractions)),
        }
    }
    let mut grouped: BTreeMap<String, Vec<(f64, f64, usize)>> = BTreeMap::new();
    for w in merged.windows(2) {
        if w[0].0 == Speaker::Assistant && w[1].0 == Speaker::Human {
            let author = if w[0].1.is_empty() { "unknown" } else { w[0].1 };
            grouped
                .entry(author.to_string())
                .or_default()
                .push((w[0].3, w[1].2, w[1].4));
        }
    }
    grouped
        .into_iter()
        .map(|(author, pairs)| {
            let n = pairs.len() as f64;
            let summary = AuthorSummary {
                pairs: pairs.len(),
                mean_assistant_f_open: round3(pairs.iter().map(|p| p.0).sum::<f64>() / n),
                mean_human_delta_s: round3(pairs.iter().map(|p| p.1).sum::<f64>() / n),
                human_retractions: pairs.iter().map(|p| p.2).sum(),
            };
            (author, summary)
        })
        .collect()
}

/// The findings as one JSON object per mention, relation and turn, in the
/// reference implementation's shape. A finding that breaks one of that shape's
/// rules is an error, not a row.
pub fn finding_rows(trajectory: &[TurnTopology]) -> Result<Vec<Value>> {
    let mut entities: HashSet<(&str, usize, usize)> = HashSet::new();
    let mut claims: HashSet<(&str, &str, &str, &str, &str)> = HashSet::new();
    let mut rows = Vec::new();
    for r in trajectory {
        let eid = r.event_id.as_str();
        if r.text_len == 0 {
            continue;
        }
        for m in &r.mentions {
            if m.start >= m.end || m.end > r.text_len {
                bail!(
                    "turn {eid}: mention span {}..{} is not inside the text",
                    m.start,
                    m.end
                );
            }
            let mut signal = json!({"surface": m.surface, "canonical": m.node});
            if let Some(s) = m.score {
                signal["score"] = json!(s);
            }
            entities.insert((eid, m.start, m.end));
            rows.push(json!({
                "kind": "entity", "reader": READER_NAME, "event_type": m.event_type,
                "event_id": eid, "start": m.start, "end": m.end,
                "source_kind": "authored", "signal": signal,
            }));
        }
        for rel in &r.relations {
            let ((hs, he), (ts, te)) = (rel.head_span, rel.tail_span);
            if !entities.contains(&(eid, hs, he)) || !entities.contains(&(eid, ts, te)) {
                bail!("turn {eid}: a relation's end is not one of the turn's mentions");
            }
            if (rel.polarity == "retract") != rel.supersedes.is_some() {
                bail!("turn {eid}: a retraction must name what it withdraws, and nothing else may");
            }
            let supersedes = match &rel.supersedes {
                None => Value::Null,
                Some(s) => {
                    if !claims.contains(&(
                        s.event_id.as_str(),
                        s.subj.as_str(),
                        s.pred.as_str(),
                        s.obj.as_str(),
                        s.polarity,
                    )) {
                        bail!("turn {eid}: a retraction names a claim that was never recorded");
                    }
                    json!({"event_id": s.event_id, "subj": s.subj, "pred": s.pred,
                           "obj": s.obj, "polarity": s.polarity})
                }
            };
            claims.insert((eid, &rel.subj, &rel.pred, &rel.obj, rel.polarity));
            let mut signal = json!({"channel": rel.channel, "span_turns": rel.span_turns});
            if let Some(s) = rel.score {
                signal["score"] = json!(s);
            }
            rows.push(json!({
                "kind": "relation", "reader": READER_NAME, "event_id": eid,
                "subj": rel.subj, "pred": rel.pred, "obj": rel.obj, "polarity": rel.polarity,
                "head": {"event_id": eid, "start": hs, "end": he},
                "tail": {"event_id": eid, "start": ts, "end": te},
                "supersedes": supersedes, "signal": signal,
            }));
        }
        rows.push(json!({
            "kind": "regime", "reader": READER_NAME, "event_type": r.regime,
            "event_id": eid, "start": 0, "end": r.text_len, "source_kind": "authored",
            "signal": {
                "delta_s": r.delta_s, "f_open": r.f_open, "delta_h": r.delta_h,
                "bridges": r.bridges, "retractions": r.retractions,
                "max_span": r.max_span, "fiedler": r.fiedler,
            },
        }));
    }
    Ok(rows)
}

/// Read turns from the reference implementation's input shape: a JSON list of
/// objects with `event_id`, `role`, `author` and `text`, and optionally
/// `timestamp`, `claimed_sender` and `claimed_sender_pane`.
pub fn turns_from_json(input: &str) -> Result<Vec<RawTurn>> {
    let list: Vec<Value> = serde_json::from_str(input)?;
    let field = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
    Ok(list
        .iter()
        .map(|v| RawTurn {
            event_id: field(v, "event_id").unwrap_or_default(),
            role: field(v, "role").unwrap_or_default(),
            author: field(v, "author").unwrap_or_default(),
            text: field(v, "text").unwrap_or_default(),
            timestamp: field(v, "timestamp"),
            relayed_from: field(v, "claimed_sender").or_else(|| field(v, "claimed_sender_pane")),
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masking_keeps_every_offset() {
        let text = "Caf\u{e9} \u{2014} see ```a\nb``` and https://example.org/x or /opt/a/b.yml\n> quoted\r\nplain";
        let masked = mask_preserving_offsets(text);
        assert_eq!(masked.chars().count(), text.chars().count());
        assert!(
            !masked.contains("example") && !masked.contains("/opt") && !masked.contains("quoted")
        );
        assert!(masked.starts_with("Caf\u{e9} \u{2014} see ") && masked.ends_with("\r\nplain"));
    }

    #[test]
    fn a_path_inside_a_word_is_not_masked() {
        assert_eq!(mask_preserving_offsets("a/tmp/b stays"), "a/tmp/b stays");
        assert_eq!(mask_preserving_offsets("at /tmp/b now"), "at        now");
    }

    #[test]
    fn canonical_form_trims_lowers_and_joins() {
        assert_eq!(canonical_node("`Event  Router`."), "event_router");
    }

    #[test]
    fn mention_offsets_count_code_points() {
        let text = "Caf\u{e9} \u{2014} the `event-router` writes `audit-ledger`.";
        let found = extract_pattern(text);
        let chars: Vec<char> = text.chars().collect();
        assert_eq!(found.mentions.len(), 2);
        for m in &found.mentions {
            assert_eq!(chars[m.start..m.end].iter().collect::<String>(), m.surface);
        }
        assert_eq!(found.assertions.len(), 1);
        assert_eq!(found.assertions[0].p, "writes");
    }

    #[test]
    fn negative_wording_withdraws_only_what_was_asserted() {
        let turn = |id: &str, text: &str| TurnText {
            event_id: id.into(),
            role: "user".into(),
            speaker: Speaker::Human,
            author: "someone".into(),
            text: text.into(),
            timestamp: None,
        };
        let turns = vec![
            turn("t1", "The `event-router` does not use `audit-ledger`."),
            turn("t2", "The `event-router` writes `audit-ledger`."),
            turn("t3", "No, `event-router` never writes `audit-ledger`."),
        ];
        let found: Vec<Extracted> = turns.iter().map(|t| extract_pattern(&t.text)).collect();
        let out = run_trajectory(&turns, &found, true);
        assert_eq!(out[0].retractions, 0);
        assert_eq!(out[2].retractions, 1);
        let withdrawn = out[2]
            .relations
            .iter()
            .find(|r| r.polarity == "retract")
            .unwrap();
        assert_eq!(withdrawn.supersedes.as_ref().unwrap().event_id, "t2");
        assert_eq!(out[2].regime, "regime/structural-retraction");
        finding_rows(&out).unwrap();
    }

    #[test]
    fn only_authored_dialogue_is_kept_and_only_the_person_is_human() {
        let raw = |role: &str, author: &str, relayed: Option<&str>| RawTurn {
            event_id: "e".into(),
            role: role.into(),
            author: author.into(),
            text: "words".into(),
            relayed_from: relayed.map(str::to_string),
            ..RawTurn::default()
        };
        let kept = filter_and_classify(
            &[
                raw("user", "person", None),
                raw("user", "", None),
                raw("MODEL", "soul-on-model", None),
                raw("USER_EXPLICIT", "colleague", Some("pane-1")),
                raw("SYSTEM", "person", None),
                raw("user", "visitor", None),
                raw("user", "person", None),
            ],
            None,
        );
        let speakers: Vec<Speaker> = kept.iter().map(|t| t.speaker).collect();
        assert_eq!(
            speakers,
            [
                Speaker::Human,
                Speaker::Assistant,
                Speaker::Peer,
                Speaker::Peer,
                Speaker::Human
            ]
        );
        assert_eq!(kept[1].role, "assistant");
    }

    #[test]
    fn model_answer_becomes_mentions_and_relations() {
        let text = "The router calls the ledger.";
        let answer = json!({
            "entities": {"system_or_service": [
                {"text": "router", "start": 4, "end": 10, "confidence": 0.91},
                {"text": "ledger", "start": 21, "end": 27, "confidence": 0.88}]},
            "relation_extraction": {"uses_or_calls": [
                {"head": {"text": "router", "start": 4, "end": 10},
                 "tail": {"text": "ledger", "start": 21, "end": 27}, "confidence": 0.8}]}
        });
        let found = extract_from_model(text, &answer).unwrap();
        assert_eq!(found.mentions.len(), 2);
        assert_eq!(found.assertions.len(), 1);
        assert_eq!(found.assertions[0].p, "uses_or_calls");
        let wrong = json!({"entities": {"concept": [
            {"text": "ledger", "start": 4, "end": 10, "confidence": 0.9}]}});
        assert!(extract_from_model(text, &wrong).is_err());
    }
}
