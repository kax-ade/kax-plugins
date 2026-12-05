//! Native build membership for the existing Gear Zero generation ledger.
//! Selecting a purse never changes the worker's filesystem authority.
use super::{
    model::{Control, Phase, Record, Result, TaskPhase, TaskRole},
    native::Activity,
    router::Router,
};
use crate::{build_runs, gear_zero_allowance::Build};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::{atomic::Ordering, MutexGuard},
};
use uuid::Uuid;

#[derive(Clone)]
pub struct Funding {
    router: Router,
    pub identity: Build,
    pub project: PathBuf,
    pub title: String,
    pub task: Option<Uuid>,
    pub session: Option<String>,
    pub cwd: PathBuf,
    generation: u64,
}
impl Funding {
    /// Read-only reconciliation deliberately survives stop, restart and build disable.
    pub fn check(&self, admit: bool) -> Result<()> {
        let services = self.router.services()?;
        let record = services.store.read(self.identity.run)?;
        if record.owner != self.identity.owner
            || record.machine_id != self.identity.machine
            || record.root.canonical != self.project
        {
            return Err("The native build identity changed.".into());
        }
        record.root.check()?;
        if let Some(id) = self.task {
            let task = record
                .tasks
                .iter()
                .find(|task| task.id == id)
                .ok_or("This native build task is unavailable.")?;
            if task.session_id != self.session
                || task
                    .thread
                    .as_ref()
                    .is_none_or(|thread| thread.worktree != self.cwd)
            {
                return Err("The native build participant changed.".into());
            }
            // Check directory identity even for a retained worker read; a pathname alone
            // must never make a replacement checkout the original participant.
            let thread = task.thread.as_ref().unwrap();
            thread
                .worktree_identity
                .as_ref()
                .ok_or("The native checkout needs recovery.")?
                .check()?;
            thread
                .git_dir
                .as_ref()
                .ok_or("The native Git checkout needs recovery.")?
                .check()?;
            if admit
                && (task.phase != TaskPhase::Running
                    || services.native.activity(self.session.as_deref().unwrap())
                        != Activity::Running)
            {
                return Err("This native build participant is no longer running.".into());
            }
        } else if self.cwd != self.project {
            return Err("Open the build allowance from its original project.".into());
        }
        if !admit {
            return Ok(());
        }
        if !self.router.0.enabled.load(Ordering::SeqCst)
            || self.router.0.generation.load(Ordering::SeqCst) != self.generation
            || record.runtime != self.router.0.runtime
            || !eligible(&record)
        {
            return Err(
                "This build no longer admits generation. Its requests and holds were retained."
                    .into(),
            );
        }
        let custody = self.router.custody(&services, &record)?;
        if custody.runtime_owner != self.router.0.runtime
            || custody.canonical_root != self.project.to_string_lossy()
            || custody.clock.uncertain
            || !matches!(
                custody.phase,
                build_runs::Phase::Reserved
                    | build_runs::Phase::Active
                    | build_runs::Phase::Waiting
            )
            || custody.wrap_requested
        {
            return Err("The build's native spending custody is stopped or uncertain.".into());
        }
        if let Some(session) = &self.session {
            let task = record
                .tasks
                .iter()
                .find(|task| Some(task.id) == self.task)
                .unwrap();
            let role = custody
                .sessions
                .get(session)
                .ok_or("Native build session custody is unavailable.")?;
            let exact = match (task.role, role) {
                (
                    TaskRole::Worker | TaskRole::Repair,
                    build_runs::SessionRole::Worker { worker_id },
                ) => *worker_id == task.id,
                (
                    TaskRole::Lead | TaskRole::Review,
                    build_runs::SessionRole::LeadTurn { turn_id },
                ) => *turn_id == task.id,
                (TaskRole::Lead | TaskRole::Review, build_runs::SessionRole::Lead {}) => true,
                _ => false,
            };
            if !exact {
                return Err("Native build task custody does not match this session.".into());
            }
        }
        Ok(())
    }
    /// Stop/wrap cannot cross a paid dispatch already admitted under this read lease.
    pub async fn lease(&self) -> Result<tokio::sync::RwLockReadGuard<'_, ()>> {
        let guard = self.router.0.admissions.read().await;
        self.check(true)?;
        Ok(guard)
    }
    /// The synchronous disable hook takes this same short lock. It never waits for HTTP.
    pub fn dispatch_guard(&self) -> MutexGuard<'_, ()> {
        self.router.0.funding_dispatch.lock().unwrap()
    }
}
fn eligible(record: &Record) -> bool {
    record.control == Control::None
        && matches!(
            record.phase,
            Phase::Preparing
                | Phase::Planning
                | Phase::AwaitingPlan
                | Phase::Working
                | Phase::Waiting
        )
}
impl Router {
    pub fn funding_builds(&self, root: &Path, owner: &str, machine: &str) -> Result<Vec<Value>> {
        Ok(self.services()?.store.list()?.into_iter()
            .filter(|record| record.owner == owner && record.machine_id == machine && record.root.canonical == root)
            .map(|record| json!({"id":record.id,"title":record.request.title,"phase":record.phase,"admitting":self.0.enabled.load(Ordering::SeqCst) && record.runtime == self.0.runtime && eligible(&record)}))
            .collect())
    }
    pub fn funding(
        &self,
        root: &Path,
        session: Option<&str>,
        owner: &str,
        machine: &str,
        selected: Option<Uuid>,
    ) -> Result<Option<Funding>> {
        self.resolve_funding(root, session, Some(owner), machine, selected)
    }
    /// Native agent identity is the registered session, not a viewer connection.
    pub fn funding_for_agent(
        &self,
        root: &Path,
        session: &str,
        machine: &str,
    ) -> Result<Option<Funding>> {
        self.resolve_funding(root, Some(session), None, machine, None)
    }
    fn resolve_funding(
        &self,
        root: &Path,
        session: Option<&str>,
        owner: Option<&str>,
        machine: &str,
        selected: Option<Uuid>,
    ) -> Result<Option<Funding>> {
        // Look through all retained records, including closed/old-runtime tasks. A former
        // build participant must fail as that participant, never fall back to a chat purse.
        let services = self.services()?;
        let mut matches = vec![];
        for record in services.store.list()? {
            if let Some(id) = selected {
                if record.id != id {
                    continue;
                }
                if record.root.canonical != root
                    || owner.is_some_and(|owner| record.owner != owner)
                    || record.machine_id != machine
                {
                    return Err("This build belongs to another owner, machine or project.".into());
                }
                matches.push(Funding {
                    router: self.clone(),
                    identity: Build {
                        run: id,
                        owner: record.owner.clone(),
                        machine: machine.into(),
                    },
                    project: record.root.canonical.clone(),
                    title: record.request.title,
                    task: None,
                    session: None,
                    cwd: root.into(),
                    generation: self.0.generation.load(Ordering::SeqCst),
                });
                continue;
            }
            for task in &record.tasks {
                if session.is_none() || task.session_id.as_deref() != session {
                    continue;
                }
                if owner.is_some_and(|owner| record.owner != owner)
                    || record.machine_id != machine
                    || task
                        .thread
                        .as_ref()
                        .is_none_or(|thread| thread.worktree != root)
                {
                    return Err(
                        "This native build session does not match its owner, machine or checkout."
                            .into(),
                    );
                }
                matches.push(Funding {
                    router: self.clone(),
                    identity: Build {
                        run: record.id,
                        owner: record.owner.clone(),
                        machine: machine.into(),
                    },
                    project: record.root.canonical.clone(),
                    title: record.request.title.clone(),
                    task: Some(task.id),
                    session: session.map(str::to_owned),
                    cwd: root.into(),
                    generation: self.0.generation.load(Ordering::SeqCst),
                });
            }
        }
        if matches.len() > 1 {
            return Err("Native build membership is ambiguous; no funds were selected.".into());
        }
        if let Some(binding) = matches.pop() {
            binding.check(false)?;
            return Ok(Some(binding));
        }
        if selected.is_some() || services.coordinator.store.is_managed_path(root) {
            return Err(
                "No retained native build owns this participant or requested build.".into(),
            );
        }
        Ok(None)
    }
}
