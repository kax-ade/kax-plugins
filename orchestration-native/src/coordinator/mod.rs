//! Explicit project working threads. Git facts are never presented as game-health evidence.
mod engine;
pub(crate) mod git;
pub(crate) mod nested;
pub mod router;
mod store;
pub use engine::{Coordinator, Create};

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
pub use store::Store;
use uuid::Uuid;

pub type Result<T> = std::result::Result<T, String>;
pub(crate) type LandingAdmission = std::sync::Arc<dyn Fn() -> Result<()> + Send + Sync>;
const MAX_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DirectoryIdentity {
    pub canonical: PathBuf,
    pub device: u64,
    pub inode: u64,
}
impl DirectoryIdentity {
    pub fn read(path: &Path) -> Result<Self> {
        let canonical = path.canonicalize().map_err(message)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt as _;
            let metadata = std::fs::symlink_metadata(&canonical).map_err(message)?;
            if !metadata.is_dir() {
                return Err("The project directory is unavailable.".into());
            }
            Ok(Self {
                canonical,
                device: metadata.dev(),
                inode: metadata.ino(),
            })
        }
        #[cfg(windows)]
        {
            let id =
                cadre_daemon_support::win_fs::physical_identity(&canonical).map_err(message)?;
            if !id.is_dir {
                return Err("The project directory is unavailable.".into());
            }
            Ok(Self {
                canonical,
                device: id.volume,
                inode: id.file_id,
            })
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = canonical;
            Err("Project Coordinator currently requires macOS, Linux, or Windows.".into())
        }
    }
    pub fn check(&self) -> Result<()> {
        if Self::read(&self.canonical)? != *self {
            return Err("The project directory was replaced. Its threads were retained; register this folder as a new project.".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Phase {
    Preparing,
    Ready,
    Dispatching,
    Working,
    Checkpointing,
    RecoveryRequired,
    Resolved,
    Deleted,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Note {
    pub sequence: u64,
    pub kind: String,
    pub text: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Turn {
    pub id: Uuid,
    pub prompt: String,
    pub before: String,
    pub after: Option<String>,
    pub changed: Vec<String>,
    pub session_id: Option<String>,
    pub outcome: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Landing {
    pub id: Uuid,
    pub destination: String,
    pub destination_branch: String,
    pub source: String,
    pub applied: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Repair {
    pub destination: String,
    pub source: String,
    pub source_thread_id: Uuid,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Thread {
    pub id: Uuid,
    pub operation_id: Uuid,
    pub title: String,
    pub revision: u64,
    pub phase: Phase,
    pub branch: String,
    pub worktree: PathBuf,
    pub worktree_identity: Option<DirectoryIdentity>,
    pub git_dir: Option<DirectoryIdentity>,
    pub repository: DirectoryIdentity,
    pub base: String,
    #[serde(default)]
    pub requested_base: Option<String>,
    pub vendor: String,
    pub model: Option<String>,
    pub turns: Vec<Turn>,
    pub notes: Vec<Note>,
    pub landing: Option<Landing>,
    pub repair: Option<Repair>,
    pub error: Option<String>,
}
impl Thread {
    pub fn change(&mut self) -> Result<()> {
        self.revision = self
            .revision
            .checked_add(1)
            .ok_or("Thread revision exhausted.")?;
        Ok(())
    }
    pub fn expect(&self, revision: u64) -> Result<()> {
        if self.revision != revision {
            return Err("This thread changed. Refresh it before acting.".into());
        }
        Ok(())
    }
    pub fn idle(&self) -> Result<()> {
        if !matches!(self.phase, Phase::Ready | Phase::Resolved) {
            return Err("Stop and checkpoint this thread before this action.".into());
        }
        Ok(())
    }
    pub fn note(&mut self, kind: &str, text: &str) -> Result<()> {
        if !matches!(kind, "progress" | "decision")
            || text.trim().is_empty()
            || text.len() > 4000
            || self.notes.len() >= 128
        {
            return Err(
                "A thread keeps up to 128 progress/decision notes, each up to 4,000 bytes.".into(),
            );
        }
        self.notes.push(Note {
            sequence: self.notes.len() as u64 + 1,
            kind: kind.into(),
            text: text.into(),
        });
        self.change()
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Project {
    pub version: u32,
    pub root: DirectoryIdentity,
    pub repository: DirectoryIdentity,
    pub runtime: Uuid,
    pub threads: Vec<Thread>,
}
impl Project {
    pub fn thread_mut(&mut self, id: Uuid) -> Result<&mut Thread> {
        self.threads
            .iter_mut()
            .find(|t| t.id == id)
            .ok_or_else(|| "This thread is unavailable.".into())
    }
    pub fn validate(&self) -> Result<()> {
        if self.version != 1 || self.runtime.is_nil() || self.threads.len() > 64 {
            return Err("Unsupported or invalid coordinator state.".into());
        }
        let mut ids = std::collections::HashSet::new();
        let mut operations = std::collections::HashSet::new();
        for t in &self.threads {
            if t.id.is_nil()
                || t.operation_id.is_nil()
                || !ids.insert(t.id)
                || !operations.insert(t.operation_id)
                || t.title.trim().is_empty()
                || t.title.len() > 200
                || t.notes.len() > 128
                || t.turns.is_empty()
                || t.turns.len() > 64
                || !matches!(t.vendor.as_str(), "claude" | "codex")
                || !git::sha(&t.base)
                || t.requested_base
                    .as_ref()
                    .is_some_and(|base| !git::sha(base))
                || t.model
                    .as_ref()
                    .is_some_and(|m| m.is_empty() || m.len() > 256)
                || t.branch != format!("cadre/thread/{}", t.id.simple())
            {
                return Err("Invalid committed coordinator thread; no state was replaced.".into());
            }
            let mut turns = std::collections::HashSet::new();
            for turn in &t.turns {
                if turn.id.is_nil()
                    || !turns.insert(turn.id)
                    || !git::sha(&turn.before)
                    || turn.after.as_ref().is_some_and(|s| !git::sha(s))
                    || turn.prompt.trim().is_empty()
                    || turn.prompt.len() > 16000
                    || turn.changed.len() > 4096
                    || turn.changed.iter().any(|path| path.len() > 8192)
                    || turn
                        .session_id
                        .as_ref()
                        .is_some_and(|s| s.is_empty() || s.len() > 256)
                    || !matches!(
                        turn.outcome.as_str(),
                        "prepared"
                            | "dispatch-uncertain"
                            | "input-accepted"
                            | "input-uncertain"
                            | "manually-reconciled"
                            | "checkpointed-after-stop"
                            | "repair-awaiting-commit"
                    )
                {
                    return Err("Invalid coordinator turn; no state was replaced.".into());
                }
            }
            for (index, note) in t.notes.iter().enumerate() {
                if note.sequence != index as u64 + 1
                    || !matches!(note.kind.as_str(), "progress" | "decision")
                    || note.text.trim().is_empty()
                    || note.text.len() > 4000
                {
                    return Err("Invalid coordinator note; no state was replaced.".into());
                }
            }
            if t.landing.as_ref().is_some_and(|l| {
                l.id.is_nil()
                    || !git::sha(&l.source)
                    || !git::sha(&l.destination)
                    || !l.destination_branch.starts_with("refs/heads/")
                    || l.destination_branch.len() > 1024
            }) || t.repair.as_ref().is_some_and(|r| {
                r.source_thread_id.is_nil() || !git::sha(&r.source) || !git::sha(&r.destination)
            }) {
                return Err("Invalid coordinator landing; no state was replaced.".into());
            }
        }
        Ok(())
    }
}
fn message(error: impl std::fmt::Display) -> String {
    error.to_string()
}

pub(crate) fn strip_verbatim_path(path: &Path) -> PathBuf {
    path.to_str()
        .map(cadre_fs::paths::strip_verbatim)
        .map(PathBuf::from)
        .unwrap_or_else(|| path.to_path_buf())
}

pub(crate) fn tool_path(path: &Path) -> Result<String> {
    let raw = path.to_str().ok_or("Path is not valid UTF-8.")?;
    Ok(cadre_fs::paths::strip_verbatim(raw))
}

pub(crate) fn join_relative(base: &Path, relative: &str) -> PathBuf {
    let mut out = base.to_path_buf();
    for segment in relative.split('/') {
        if !segment.is_empty() {
            out.push(segment);
        }
    }
    out
}

#[cfg(all(test, any(unix, windows)))]
mod tests;

#[cfg(all(test, not(any(unix, windows))))]
mod unsupported_platform_tests {
    use super::DirectoryIdentity;

    #[test]
    fn coordinator_refuses_unsupported_platform() {
        let dir = tempfile::tempdir().unwrap();
        let err = DirectoryIdentity::read(dir.path()).unwrap_err();
        assert_eq!(
            err,
            "Project Coordinator currently requires macOS, Linux, or Windows."
        );
    }
}
