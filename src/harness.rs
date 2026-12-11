//! Every harness ravel knows of as a place conversations are kept: where on
//! disk, in what form, how a conversation says which folder it was had in,
//! and whether ravel reads it yet.
//!
//! The memory writers in [`crate::writer::Harness`] are the other half: a
//! harness ravel can ask to write. A writer's name is one of the names here.
//!
//! A source ravel does not read is a stub, the way an unbuilt writer is: it
//! says what is known so the reader can be built from it, and `checked`
//! says whether those facts were read off real bytes or are only reported.
//! Unchecked facts come from public exporters such as
//! sybil-solutions/ai-data-extraction; none of that code is used here.
//!
//! Places are macOS paths under the home folder. Other systems are later.

use std::path::{Path, PathBuf};

/// How ravel takes a harness's conversations in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reads {
    /// raveld mirrors and ingests them on every pass.
    EveryPass,
    /// Only what is handed to `ravel import`.
    OnImport,
    /// Not read yet.
    No,
}

impl Reads {
    pub fn word(self) -> &'static str {
        match self {
            Reads::EveryPass => "read every pass",
            Reads::OnImport => "read on import",
            Reads::No => "not read",
        }
    }
}

/// One harness, as a source of conversations.
#[derive(Debug)]
pub struct Source {
    /// Lowercase, dashed. A writer of the same harness uses the same name.
    pub name: &'static str,
    pub reads: Reads,
    /// Where its conversations live, relative to the home folder. The first
    /// that exists is the one in use. Empty when nothing is kept on disk.
    pub places: &'static [&'static str],
    /// The shape of what is there.
    pub form: &'static str,
    /// How a conversation names the folder it was had in, which is what
    /// files it under a soul.
    pub folder: &'static str,
    /// True when the facts above were read off real bytes.
    pub checked: bool,
}

pub const KNOWN: &[Source] = &[
    Source {
        name: "claude-code",
        reads: Reads::EveryPass,
        places: &[".claude/projects"],
        form: "JSONL, one file per session, a line per record; parentUuid links the turns",
        folder: "the session's folder name: the working directory with every / and . made -",
        checked: true,
    },
    Source {
        name: "antigravity",
        reads: Reads::EveryPass,
        places: &[".gemini/antigravity-cli"],
        form: "brain/<conversation id>/ holding the transcript logs, plus conversation_summaries.db (SQLite)",
        folder: "workspace_uris in conversation_summaries.db; a conversation with none is filed nowhere",
        checked: true,
    },
    Source {
        name: "claude-ai",
        reads: Reads::OnImport,
        places: &[],
        form: "the account export: conversations.json, projects.json, memories.json, users.json",
        folder: "none; the soul is named when importing",
        checked: true,
    },
    Source {
        name: "hermes",
        reads: Reads::No,
        places: &[".hermes/state.db"],
        form: "SQLite: sessions (id, parent_session_id, model, started_at, cwd, git_repo_root) and messages (session_id, role, content, tool_calls, reasoning, timestamp in epoch seconds)",
        folder: "sessions.cwd, or sessions.git_repo_root",
        checked: true,
    },
    Source {
        name: "codex",
        reads: Reads::No,
        places: &[".codex/sessions"],
        form: "JSONL, rollout-*.jsonl, in dated folders (reported); an older Codex kept one JSON per session, sessions/rollout-<date>-<uuid>.json, holding session (id, timestamp, instructions) and items (message by role, reasoning, function_call, function_call_output) (checked)",
        folder: "not in the older files; not known yet for the newer",
        checked: false,
    },
    Source {
        name: "gemini",
        reads: Reads::No,
        places: &[".gemini/tmp"],
        form: "JSON, <project hash>/chats/session-*.json, one file per session",
        folder: "a hash of the project folder; the folder itself is not known to be stored",
        checked: false,
    },
    Source {
        name: "cursor",
        reads: Reads::No,
        places: &["Library/Application Support/Cursor/User"],
        form: "SQLite state.vscdb: global cursorDiskKV keys composerData:* and bubbleId:*, and per-workspace ItemTable; the layout changed across versions",
        folder: "the workspaceStorage folder a workspace's state.vscdb sits in",
        checked: false,
    },
    Source {
        name: "cursor-agent",
        reads: Reads::No,
        places: &[".cursor/chats"],
        form: "SQLite <hash>/<id>/store.db per session: content-addressed blobs (JSON messages, protobuf-framed tree nodes) and a meta row",
        folder: "not known yet",
        checked: false,
    },
    Source {
        name: "windsurf",
        reads: Reads::No,
        places: &["Library/Application Support/Windsurf/User"],
        form: "SQLite state.vscdb in globalStorage, the same layout as Cursor's; agent conversations under cascade, flow and agent keys",
        folder: "not known yet",
        checked: false,
    },
    Source {
        name: "opencode",
        reads: Reads::No,
        places: &[".local/share/opencode", "Library/Application Support/ai.opencode.app"],
        form: "JSON files, msg_*.json and prt_*.json (messages and their parts); the desktop app keeps Tauri .dat files, and newer versions a .db",
        folder: "not known yet",
        checked: false,
    },
    Source {
        name: "continue",
        reads: Reads::No,
        places: &[".continue/sessions"],
        form: "JSON, one file per session",
        folder: "the workspace recorded in the session",
        checked: false,
    },
    Source {
        name: "pi",
        reads: Reads::No,
        places: &[".pi/agent/sessions"],
        form: "JSONL, <encoded folder>/<timestamp>_<uuid>.jsonl; id and parentId make a tree, because a session can branch",
        folder: "the encoded folder the file sits in",
        checked: false,
    },
    Source {
        name: "omp",
        reads: Reads::No,
        places: &[".omp/agent/sessions"],
        form: "as pi, of which it is a fork; a separate history.db holds the prompts",
        folder: "as pi",
        checked: false,
    },
    Source {
        name: "droid",
        reads: Reads::No,
        places: &[".factory/sessions"],
        form: "JSONL per session, with a settings file beside each",
        folder: "not known yet",
        checked: false,
    },
    Source {
        name: "trae",
        reads: Reads::No,
        places: &[".trae", "Library/Application Support/Trae"],
        form: "JSONL, plus SQLite (.db and state.vscdb) in the VS Code layout",
        folder: "not known yet",
        checked: false,
    },
];

pub fn find(name: &str) -> Option<&'static Source> {
    KNOWN.iter().find(|s| s.name == name)
}

impl Source {
    /// The place in use under `home`, if any exists.
    pub fn found_in(&self, home: &Path) -> Option<PathBuf> {
        self.places
            .iter()
            .map(|p| home.join(p))
            .find(|p| p.exists())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_unique_and_lowercase() {
        let mut seen = std::collections::BTreeSet::new();
        for s in KNOWN {
            assert!(seen.insert(s.name), "{} twice", s.name);
            assert!(
                s.name.chars().all(|c| c.is_ascii_lowercase() || c == '-'),
                "{} is not lowercase and dashed",
                s.name
            );
        }
    }

    #[test]
    fn every_writer_is_a_known_source() {
        for w in crate::writer::Harness::ALL {
            assert!(
                find(w.name()).is_some(),
                "writer {} has no source",
                w.name()
            );
        }
    }

    #[test]
    fn what_ravel_reads_has_been_checked() {
        for s in KNOWN.iter().filter(|s| s.reads != Reads::No) {
            assert!(s.checked, "{} is read but its facts are unchecked", s.name);
        }
    }

    #[test]
    fn the_place_in_use_is_the_first_that_exists() {
        let home = std::env::temp_dir().join(format!("ravel-harness-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let s = find("opencode").unwrap();
        assert_eq!(s.found_in(&home), None);
        std::fs::create_dir_all(home.join(s.places[1])).unwrap();
        assert_eq!(s.found_in(&home), Some(home.join(s.places[1])));
        std::fs::create_dir_all(home.join(s.places[0])).unwrap();
        assert_eq!(s.found_in(&home), Some(home.join(s.places[0])));
        std::fs::remove_dir_all(&home).unwrap();
    }
}
