//! Conservative joins between application-owned native capture receipts and durable build facts.
use super::{
    judge::CaptureFact,
    model::{Record, TaskPhase},
};
use std::path::Path;

pub fn version(record: &Record, commit: &str) -> bool {
    record
        .tasks
        .iter()
        .filter_map(|task| task.thread.as_ref())
        .any(|thread| {
            thread
                .turns
                .iter()
                .any(|turn| turn.after.as_deref() == Some(commit))
        })
        || commit == record.origin_head
        || record.evidence.iter().any(|e| e.commit == commit)
        || [
            &record.first_passing,
            &record.latest_passing,
            &record.landed,
            &record.reviewed_commit,
        ]
        .into_iter()
        .any(|sha| sha.as_deref() == Some(commit))
        || record.integration.as_ref().is_some_and(|thread| {
            thread
                .turns
                .iter()
                .any(|turn| turn.after.as_deref() == Some(commit))
        })
}

/// A version appraisal must name a retained version and a source actually owned by this run.
/// Matching a caller-provided commit label alone never establishes an association.
pub fn capture(record: &Record, fact: &CaptureFact) -> bool {
    if fact.owner_id != record.owner
        || fact.machine_id != record.machine_id
        || !version(record, &fact.git_commit)
    {
        return false;
    }
    if fact.origin_root != fact.project_root || fact.validate().is_err() {
        return false;
    }
    let root = Path::new(&fact.origin_root);
    if root == record.root.canonical {
        return true;
    }
    if record
        .integration
        .as_ref()
        .is_some_and(|thread| root == thread.worktree)
    {
        return true;
    }
    record.tasks.iter().any(|task| {
        task.session_id.as_ref() == fact.session_id.as_ref()
            && fact.session_id.is_some()
            && task.thread.as_ref().is_some_and(|thread| {
                root == thread.worktree
                    && (thread.base == fact.git_commit
                        || task.review_base.as_ref() == Some(&fact.git_commit)
                        || thread
                            .turns
                            .iter()
                            .any(|turn| turn.after.as_ref() == Some(&fact.git_commit)))
            })
    })
}

/// Live images require the exact native task/session/worktree and a currently running provider.
/// Source content digest may be dirty; it must never be relabeled as a proven Git version.
pub struct ScreenScope<'a> {
    pub owner: &'a str,
    pub machine: &'a str,
    pub root: &'a str,
    pub directory: &'a str,
    pub session: Option<&'a str>,
    pub native_running: bool,
    pub receipt_running: bool,
    pub exact_checkout: bool,
}
pub fn worker(record: &Record, task: uuid::Uuid, scope: ScreenScope<'_>) -> bool {
    scope.owner == record.owner
        && scope.machine == record.machine_id
        && scope.native_running
        && scope.receipt_running
        && record.tasks.iter().any(|candidate| {
            candidate.id == task
                && candidate.phase == TaskPhase::Running
                && candidate.session_id.as_deref() == scope.session
                && scope.session.is_some()
                && candidate.thread.as_ref().is_some_and(|thread| {
                    Path::new(scope.root) == thread.worktree
                        && (Path::new(scope.directory).starts_with(scope.root)
                            || scope.exact_checkout)
                })
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build_execution::{judge::tests::capture as fact, tests::record};
    #[test]
    fn exact_native_owner_root_session_and_retained_version_are_required() {
        let directory = tempfile::tempdir().unwrap();
        let record = record(directory.path());
        let mut fact = fact();
        fact.project_root = record.root.canonical.to_string_lossy().into();
        #[cfg(unix)]
        {
            fact.source_directory = "/private/checkouts/build/dist".into();
        }
        #[cfg(windows)]
        {
            fact.source_directory = r"C:\private\checkouts\build\dist".into();
        }
        fact.origin_root = fact.project_root.clone();
        assert!(capture(&record, &fact));
        fact.git_commit = "9".repeat(40);
        assert!(!capture(&record, &fact));
        fact.git_commit = record.origin_head.clone();
        fact.owner_id = "someone-else".into();
        assert!(!capture(&record, &fact));
        fact.owner_id = record.owner.clone();
        #[cfg(unix)]
        {
            fact.origin_root = "/another-project".into();
        }
        #[cfg(windows)]
        {
            fact.origin_root = r"C:\another-project".into();
        }
        assert!(!capture(&record, &fact));
    }
    #[test]
    fn labels_without_an_actual_running_task_cannot_supply_a_worker_screen() {
        let directory = tempfile::tempdir().unwrap();
        let record = record(directory.path());
        assert!(!worker(
            &record,
            uuid::Uuid::new_v4(),
            ScreenScope {
                owner: &record.owner,
                machine: &record.machine_id,
                root: record.root.canonical.to_str().unwrap(),
                directory: record.root.canonical.to_str().unwrap(),
                session: Some("claimed-session"),
                native_running: true,
                receipt_running: true,
                exact_checkout: false
            }
        ));
    }
    #[test]
    fn live_private_checkout_requires_native_exact_build_custody_and_the_same_task_session() {
        use crate::{
            build_execution::model::{Task, TaskRole},
            coordinator::{Phase, Thread},
        };
        let directory = tempfile::tempdir().unwrap();
        let mut record = record(directory.path());
        let task = uuid::Uuid::new_v4();
        record.tasks.push(Task {
            id: task,
            role: TaskRole::Worker,
            instruction: "Work".into(),
            review_base: None,
            part: None,
            thread: Some(Thread {
                id: uuid::Uuid::new_v4(),
                operation_id: uuid::Uuid::new_v4(),
                title: "Worker".into(),
                revision: 1,
                phase: Phase::Working,
                branch: "refs/heads/worker".into(),
                worktree: record.root.canonical.clone(),
                worktree_identity: None,
                git_dir: None,
                repository: record.repository.clone(),
                base: record.origin_head.clone(),
                requested_base: None,
                vendor: "claude".into(),
                model: None,
                turns: vec![],
                notes: vec![],
                landing: None,
                repair: None,
                error: None,
            }),
            session_id: Some("native-session".into()),
            phase: TaskPhase::Running,
            input_accepted: true,
            error: None,
        });
        let scope = |exact_checkout| ScreenScope {
            owner: &record.owner,
            machine: &record.machine_id,
            root: record.root.canonical.to_str().unwrap(),
            directory: "/private/exact-checkout/dist",
            session: Some("native-session"),
            native_running: true,
            receipt_running: true,
            exact_checkout,
        };
        assert!(!worker(&record, task, scope(false)));
        assert!(worker(&record, task, scope(true)));
        let mut wrong = scope(true);
        wrong.session = Some("other-session");
        assert!(!worker(&record, task, wrong));
        let mut stopped = scope(true);
        stopped.native_running = false;
        assert!(!worker(&record, task, stopped));
    }
}
