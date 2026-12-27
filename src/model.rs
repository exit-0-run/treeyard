//! Core data model: entries, manifests, changesets, changes and conflicts.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub const MODE_FILE: u32 = 0o100644;
pub const MODE_EXEC: u32 = 0o100755;
pub const MODE_LINK: u32 = 0o120000;
pub const MODE_GITLINK: u32 = 0o160000;

/// One file in a tree: its git blob id and its git mode.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub blob: String,
    pub mode: u32,
}

/// The full tree of a changeset, path -> entry. Persistent map, so clones share structure.
pub type Manifest = im::OrdMap<String, Entry>;

/// Changed paths relative to the first parent; `None` is a deletion.
pub type Changes = BTreeMap<String, Option<Entry>>;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Meta {
    pub change: Option<String>,
    pub agent: String,
    pub model: Option<String>,
    pub session: Option<String>,
    pub intent: String,
    pub message: Option<String>,
    /// Unix seconds; the git commit takes its dates from here, so export is deterministic.
    pub time: i64,
    /// Conflicted paths whose content the conflict resolver wrote (`[merge.resolver]`), and its
    /// name. Absent from the JSON when unset, so older changeset ids stay as they are.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved: Option<Resolved>,
}

/// What the conflict resolver wrote in a change: its name and the paths.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resolved {
    pub by: String,
    pub paths: Vec<String>,
}

impl Resolved {
    /// Adds `paths` written by resolver `by`; the names of several resolvers are joined by commas.
    pub fn add(&mut self, by: &str, paths: &[String]) {
        if !self.by.split(',').any(|n| n == by) {
            if !self.by.is_empty() {
                self.by.push(',');
            }
            self.by.push_str(by);
        }
        for p in paths {
            if !self.paths.contains(p) {
                self.paths.push(p.clone());
            }
        }
        self.paths.sort();
    }
}

/// The resolver's answer for one conflicted path that did not land by itself: the agent takes it
/// with `resolve` `take: "proposal"`, or writes the path itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Proposal {
    /// The proposed file; `None` proposes to delete the path.
    pub entry: Option<Entry>,
    pub resolver: String,
    /// `rule` or `model`.
    pub origin: String,
    /// Why it did not land (no verification configured, verification failed, ...).
    pub reason: String,
    /// The resolver's explanation, cut to 512 bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explanation: Option<String>,
    /// The end of the verification output, when the verification failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_output: Option<String>,
}

/// Immutable, content-addressed set of changes (Bonsai style). The root changeset of an
/// imported repo has no parents and lists the whole tree.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Changeset {
    pub parents: Vec<String>,
    pub changes: Changes,
    pub meta: Meta,
}

impl Changeset {
    pub fn id(&self) -> String {
        let bytes = serde_json::to_vec(self).expect("changeset serializes");
        hex::encode(Sha256::digest(&bytes))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeState {
    Open,
    Landed,
    Abandoned,
}

impl ChangeState {
    pub fn as_str(self) -> &'static str {
        match self {
            ChangeState::Open => "open",
            ChangeState::Landed => "landed",
            ChangeState::Abandoned => "abandoned",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictKind {
    /// Both sides edited the same lines.
    Content,
    /// Both sides added the file with different content.
    AddAdd,
    /// One side deleted the file, the other edited it.
    ModifyDelete,
    /// Both sides changed the mode differently.
    Mode,
    /// Both sides changed a binary file, symlink or submodule.
    Binary,
}

/// A main changeset that touched a path, for the conflict task.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Touch {
    pub changeset: String,
    pub change: Option<String>,
    pub agent: String,
    pub intent: String,
}

/// A first-class conflict on one path. The change keeps living with it; landing waits until
/// the owner (or a resolver agent) writes the path again or calls `resolve`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Conflict {
    pub path: String,
    pub kind: ConflictKind,
    pub base: Option<Entry>,
    pub ours: Option<Entry>,
    pub theirs: Option<Entry>,
    pub theirs_by: Vec<Touch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposal: Option<Proposal>,
}

/// A mutable pointer with a stable id, owned by one agent. Replaces branches: it points at
/// the latest changeset (`head`) on top of `base`, and survives amend and rebase.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    pub id: String,
    pub state: ChangeState,
    pub agent: String,
    pub model: Option<String>,
    pub session: Option<String>,
    pub intent: String,
    pub base: String,
    /// Equal to `base` while the change is empty; otherwise a changeset whose only parent is `base`.
    pub head: String,
    pub predecessors: Vec<String>,
    pub conflicts: Vec<Conflict>,
    pub landed_as: Option<String>,
    pub created: i64,
    /// Paths (globs) and symbols the owner said it will touch (`open_change` or `declare`).
    #[serde(default, skip_serializing_if = "Intent::is_empty")]
    pub declared: Intent,
    /// The head the owner's writes are relative to, set when the server rebased the change on
    /// its own (continuous rebase). Whole-file writes are then merged onto the new head.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<String>,
    /// Best-of-N: changes that try the same task share a group; `land_one_of` lands one of
    /// them and abandons the others.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// Open changes this one was stacked on (`open_change` `base`, `rebase` `onto`), with theirs:
    /// their lines never hold its land (`undoes`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stacked_on: Vec<String>,
    /// The owner's yes to land although the change removes lines other agents landed
    /// (`land` with `undo` and `reason`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undid: Option<Undid>,
    /// The main changeset this change reverts (`revert`): the lines it puts back are not its
    /// own work, so they never hold another change's land.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverts: Option<String>,
    /// The last land test that passed on this change (`[coordination] land_test`): the command,
    /// the main it was rebased on and the head it tested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tested: Option<Tested>,
    /// The task of the saved plan this change does (`open_change` `task`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    /// Paths whose content the conflict resolver wrote and that the owner has not written since.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved: Option<Resolved>,
}

/// A land test that passed: `command` ran on `head`, the change rebased onto `main`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tested {
    pub command: String,
    pub main: String,
    pub head: String,
    /// Milliseconds the command ran, as the client measured them.
    pub ms: u64,
    /// Unix seconds when the server accepted the proof.
    pub time: i64,
    /// Set when the change landed on a later main than `main` without a new test, because main
    /// had moved only in files the change does not touch (`land_retest_disjoint = false`): the
    /// main it landed on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landed_on: Option<String>,
}

/// A land that removed lines other agents had landed, with the owner's explicit yes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Undid {
    /// The agent of the change that said yes.
    pub by: String,
    pub reason: String,
    /// Unix seconds of the yes.
    pub time: i64,
    /// The change head the yes was given for (queue mode: a later edit needs a new yes).
    pub head: String,
    /// The `undoes` entries that held the land (path, lines, agent, intent, change, text).
    pub undoes: Vec<serde_json::Value>,
}

impl Undid {
    /// Agents whose lines were removed, in order, once each.
    pub fn agents(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for a in self.undoes.iter().filter_map(|e| e["agent"].as_str()) {
            if !out.iter().any(|x| x == a) {
                out.push(a.to_string());
            }
        }
        out
    }
}

/// What an agent declares before it edits: path globs and symbol names (`name` or `path#name`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Intent {
    #[serde(default)]
    pub paths: Vec<String>,
    #[serde(default)]
    pub symbols: Vec<String>,
}

impl Intent {
    pub fn is_empty(&self) -> bool {
        self.paths.is_empty() && self.symbols.is_empty()
    }
}

/// A named point in an open change's history: the head at the time of `checkpoint`. Numbers
/// count from 1 per change; `restore_change` makes a new head with the tree of one of them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkpoint {
    pub id: String,
    pub change: String,
    pub n: i64,
    pub changeset: String,
    pub label: Option<String>,
    pub time: i64,
}
