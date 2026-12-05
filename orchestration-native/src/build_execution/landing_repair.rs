//! Explicit handoff of a settled checked build to an isolated landing merge.
use super::{
    git_actions::check_thread,
    model::*,
    router::{err, Router, Services},
};
use crate::{
    build_runs::{self, Change, Outcome},
    coordinator::{git, LandingAdmission},
};
use cadre_fs::{requester_of, FsRequester, ReplyContext};
use cadre_protocol::generated::Role;
use std::{
    path::Path,
    sync::{atomic::Ordering, Arc},
};
use uuid::Uuid;

async fn execution_policy(root: &Path) -> Result<()> {
    for pattern in ["^filter\\.", "^merge\\..*\\.driver$"] {
        if git::run(root, &["config", "--get-regexp", pattern])
            .await
            .is_ok()
        {
            return Err("Landing repair refuses configured Git filters or external merge drivers; no checkout/merge program was admitted.".into());
        }
    }
    if !git::run(
        root,
        &["for-each-ref", "--format=%(refname)", "refs/replace/"],
    )
    .await?
    .trim()
    .is_empty()
        || git::run(root, &["rev-parse", "--is-shallow-repository"])
            .await?
            .trim()
            != "false"
    {
        return Err("Landing repair requires the complete original Git graph without replacement refs or shallow history.".into());
    }
    let graft = git::run(
        root,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "info/grafts",
        ],
    )
    .await?;
    if Path::new(graft.trim()).try_exists().map_err(err)? {
        return Err("Landing repair refuses legacy Git grafts; history was retained.".into());
    }
    Ok(())
}
async fn parents(root: &Path, commit: &str) -> Result<Vec<String>> {
    let raw = git::run(
        root,
        &["--no-replace-objects", "cat-file", "commit", commit],
    )
    .await?;
    Ok(raw
        .split("\n\n")
        .next()
        .unwrap_or("")
        .lines()
        .filter_map(|line| line.strip_prefix("parent ").map(str::to_owned))
        .collect())
}
impl Router {
    fn handoff_authority(
        &self,
        record: &Record,
        requester: &FsRequester,
        generation: u64,
        accept_settled_stop: bool,
    ) -> Result<()> {
        if !self.0.enabled.load(Ordering::SeqCst)
            || self.0.generation.load(Ordering::SeqCst) != generation
            || self.0.authorizer.role_of(requester) != Some(Role::Owner)
            || requester
                .identity
                .as_ref()
                .is_none_or(|identity| identity.user_id != record.owner)
            || record.control == Control::Stop && !accept_settled_stop
            || self
                .0
                .actors
                .lock()
                .unwrap()
                .get(&record.id)
                .is_none_or(|cancel| cancel.load(Ordering::SeqCst))
        {
            return Err("Stop, owner authority or plugin generation changed; landing handoff mutation withheld.".into());
        }
        record.root.check()?;
        record.repository.check()?;
        Ok(())
    }
    fn handoff_admission(
        &self,
        services: &Services,
        id: Uuid,
        expected: &LandingRepair,
        requester: FsRequester,
        generation: u64,
        accept_settled_stop: bool,
    ) -> LandingAdmission {
        let router = self.clone();
        let store = services.store.clone();
        let expected = expected.clone();
        Arc::new(move || {
            let record = store.read(id)?;
            router.handoff_authority(&record, &requester, generation, accept_settled_stop)?;
            let repair = record
                .landing_repairs
                .last()
                .ok_or("Missing landing handoff.")?;
            if record.phase != Phase::Paused
                || repair.operation_id != expected.operation_id
                || repair.source != expected.source
                || repair.destination != expected.destination
                || repair.destination_branch != expected.destination_branch
                || repair.stage != expected.stage
                || repair.result != expected.result
            {
                return Err(
                    "The exact retained landing handoff changed; no mutation was admitted.".into(),
                );
            }
            Ok(())
        })
    }
    fn settled_landing(
        &self,
        services: &Services,
        record: &Record,
        accept_settled_stop: bool,
    ) -> Result<()> {
        if record.runtime != self.0.runtime
            || record.intent.is_some()
            || !matches!(record.phase, Phase::ReadyToLand | Phase::Paused)
            || record.control == Control::Stop && !accept_settled_stop
            || record.tasks.iter().any(|task| {
                matches!(
                    task.phase,
                    TaskPhase::Running
                        | TaskPhase::Dispatching
                        | TaskPhase::Settling
                        | TaskPhase::Uncertain
                )
            })
        {
            return Err("Landing handoff needs a settled current-runtime build with no uncertain operation; Stop must fully settle before explicit repair acceptance.".into());
        }
        let run = self.custody(services, record)?;
        if run.phase != build_runs::Phase::Paused {
            return Err("Wait for clean paused native custody before the landing decision.".into());
        }
        Ok(())
    }
    async fn repair_source(&self, record: &Record) -> Result<String> {
        let integration = record
            .integration
            .as_ref()
            .ok_or("Missing integration worktree.")?;
        execution_policy(&record.root.canonical).await?;
        execution_policy(&integration.worktree).await?;
        check_thread(integration).await?;
        git::clean(&integration.worktree).await?;
        git::no_nested(&integration.worktree).await?;
        let source = git::head(&integration.worktree).await?;
        if integration
            .turns
            .last()
            .and_then(|turn| turn.after.as_ref())
            != Some(&source)
            || !record.exact_checks_passed(&source)
        {
            return Err("The exact checkpointed integration needs all configured checks before a landing handoff.".into());
        }
        Ok(source)
    }
    pub(super) async fn prepare_landing_repair(
        &self,
        services: &Services,
        original: &Record,
        operation: Uuid,
        ctx: &dyn ReplyContext,
        generation: u64,
    ) -> Result<Record> {
        if operation.is_nil() {
            return Err("A landing handoff needs an operation identity.".into());
        }
        if let Some(repair) = original
            .landing_repairs
            .iter()
            .find(|repair| repair.operation_id == operation)
        {
            let _ = repair; // Existing identities never execute Git preparation again.
            return services.store.read(original.id);
        }
        self.settled_landing(services, original, false)?;
        if original.pending_landing_repair()
            || original.phase != Phase::ReadyToLand
            || original.landing_repairs.len() >= 8
        {
            return Err("Inspect the retained handoff before another repair; a run retains at most eight landing handoffs.".into());
        }
        let integration = original
            .integration
            .as_ref()
            .ok_or("Missing integration.")?;
        let _source = self
            .0
            .manager
            .exclusive_worktree(&integration.worktree)
            .await?;
        let source = self.repair_source(original).await?;
        let root = &original.root.canonical;
        self.guard(original, ctx, generation).await?;
        let effective = services.coordinator.original_base(root).await?;
        let destination = git::head(root).await?;
        let branch = git::branch(root).await?;
        if destination == original.landing_destination().0 || branch != original.origin_branch {
            return Err("Prepare a landing repair only after the accepted project branch advances; branch switches are not adopted.".into());
        }
        if effective != destination {
            return Err("Complete the explicitly approved first nested conversion before adopting a newer project head.".into());
        }
        git::clean(root).await?;
        let prepared = self.mutate(services, original.id, |record| {
            self.handoff_authority(record, &requester_of(ctx), generation, false)?;
            if record.revision != original.revision || record.pending_landing_repair() { return Err("The landing decision changed; refresh without replay.".into()); }
            record.landing_repairs.push(LandingRepair { operation_id: operation, source: source.clone(), source_thread: integration.clone(), destination: destination.clone(), destination_branch: branch.clone(), stage: LandingRepairStage::Preparing, thread: None, result: None });
            record.phase = Phase::Paused;
            record.event("Exact checked build/newer project handoff persisted before isolated Git preparation. Retrying this identity never replays the merge.")
        }).await?;
        drop(_source); // Coordinator acquires source and destination writer custody itself.
        let admission = self.handoff_admission(
            services,
            original.id,
            prepared.landing_repairs.last().unwrap(),
            requester_of(ctx),
            generation,
            false,
        );
        self.guard(&prepared, ctx, generation).await?;
        let thread = services
            .coordinator
            .repair_admitted(
                root,
                integration.id,
                integration.revision,
                operation,
                Some((&source, &destination)),
                Some(admission.clone()),
            )
            .await?;
        self.guard(&services.store.read(original.id)?, ctx, generation)
            .await?;
        if git::head(root).await? != destination || git::branch(root).await? != branch {
            return Err(
                "The project advanced during preparation; retained worktree requires inspection."
                    .into(),
            );
        }
        self.mutate(services, original.id, |record| {
            admission()?;
            let repair = record.landing_repairs.last_mut().ok_or("Missing handoff.")?;
            if repair.operation_id != operation || repair.stage != LandingRepairStage::Preparing || record.control == Control::Stop { return Err("The handoff changed after preparation; inspect retained work.".into()); }
            repair.thread = Some(thread); repair.stage = LandingRepairStage::Prepared;
            record.event("Landing merge prepared in a separate retained worktree. Inspect, resolve and commit both exact parents manually; the original project is unchanged and the repair is unchecked.")
        }).await
    }
    pub(super) async fn accept_landing_repair(
        &self,
        services: &Services,
        original: &Record,
        ctx: &dyn ReplyContext,
        generation: u64,
    ) -> Result<Record> {
        // This explicit owner action may accept retained work after an earlier Stop
        // has fully settled. It preserves Stop; only a later separate Resume rearms work.
        let accept_settled_stop = original.control == Control::Stop;
        self.settled_landing(services, original, accept_settled_stop)?;
        let repair = original
            .landing_repairs
            .last()
            .filter(|repair| {
                matches!(
                    repair.stage,
                    LandingRepairStage::Prepared | LandingRepairStage::Accepting
                )
            })
            .ok_or("No prepared landing repair is available.")?;
        let thread = repair
            .thread
            .as_ref()
            .ok_or("Repair worktree admission is unavailable; inspect retained preparation.")?;
        let _custody = self.0.manager.exclusive_worktree(&thread.worktree).await?;
        execution_policy(&original.root.canonical).await?;
        execution_policy(&thread.worktree).await?;
        check_thread(thread).await?;
        git::clean(&thread.worktree).await?;
        git::no_nested(&thread.worktree).await?;
        git::operations(&thread.worktree, None).await?;
        let result = git::head(&thread.worktree).await?;
        if parents(&thread.worktree, &result).await?
            != [repair.destination.clone(), repair.source.clone()]
            || repair
                .result
                .as_ref()
                .is_some_and(|expected| expected != &result)
        {
            return Err("Commit the exact retained two-parent landing merge without rewriting either parent.".into());
        }
        self.repair_target(original, repair).await?;
        self.guard(original, ctx, generation).await?;
        if repair.stage == LandingRepairStage::Prepared {
            self.mutate(services, original.id, |record| {
                self.handoff_authority(record, &requester_of(ctx), generation, accept_settled_stop)?;
                if record.revision != original.revision { return Err("The acceptance decision changed; refresh.".into()); }
                let repair = record.landing_repairs.last_mut().unwrap(); repair.stage = LandingRepairStage::Accepting; repair.result = Some(result.clone());
                record.event("Exact landing repair result recorded before checkpoint; interrupted acceptance remains unaccepted until explicitly reverified.")
            }).await?;
        }
        let accepting = services.store.read(original.id)?;
        let admission = self.handoff_admission(
            services,
            original.id,
            accepting.landing_repairs.last().unwrap(),
            requester_of(ctx),
            generation,
            accept_settled_stop,
        );
        drop(_custody);
        let project = services.coordinator.list(&original.root.canonical).await?;
        let current_thread = project
            .threads
            .iter()
            .find(|candidate| candidate.id == thread.id)
            .ok_or("Retained repair thread missing.")?;
        check_thread(current_thread).await?;
        admission()?;
        let checkpoint = if current_thread.phase == crate::coordinator::Phase::Ready
            && current_thread.turns.last().is_some_and(|turn| {
                turn.after.as_deref() == Some(&result) && turn.outcome == "checkpointed-after-stop"
            }) {
            current_thread.clone()
        } else {
            services
                .coordinator
                .checkpoint_admitted(
                    &original.root.canonical,
                    thread.id,
                    current_thread.revision,
                    true,
                    Some(admission.clone()),
                )
                .await?
        };
        let _custody = self
            .0
            .manager
            .exclusive_worktree(&checkpoint.worktree)
            .await?;
        execution_policy(&checkpoint.worktree).await?;
        check_thread(&checkpoint).await?;
        git::clean(&checkpoint.worktree).await?;
        git::no_nested(&checkpoint.worktree).await?;
        git::operations(&checkpoint.worktree, None).await?;
        if git::head(&checkpoint.worktree).await? != result
            || parents(&checkpoint.worktree, &result).await?
                != [repair.destination.clone(), repair.source.clone()]
        {
            return Err("The repair changed during checkpoint; adoption was withheld.".into());
        }
        self.repair_target(original, repair).await?;
        self.guard(&services.store.read(original.id)?, ctx, generation)
            .await?;
        self.mutate(services, original.id, |record| {
            admission()?;
            if record.phase != Phase::Paused || record.control != original.control { return Err("Stop or phase changed during acceptance; repair remains unaccepted.".into()); }
            let current = record.landing_repairs.last_mut().ok_or("Missing handoff.")?;
            if current.operation_id != repair.operation_id || current.stage != LandingRepairStage::Accepting || current.result.as_deref() != Some(&result) { return Err("The exact acceptance intent changed; no repair was adopted.".into()); }
            current.thread = Some(checkpoint.clone()); current.stage = LandingRepairStage::Accepted;
            record.integration_operation = checkpoint.operation_id;
                record.integration = Some(checkpoint); record.review = None; record.reviewed_commit = None;
            record.event("Owner accepted the exact landing merge. Prior check evidence remains on old commits. Resume runs fresh review and configured checks within the original remaining ceiling; repaired landing always needs explicit owner approval.")
        }).await
    }
    async fn repair_target(&self, original: &Record, repair: &LandingRepair) -> Result<()> {
        let root = &original.root.canonical;
        if git::head(root).await? != repair.destination
            || git::branch(root).await? != repair.destination_branch
        {
            return Err(
                "The recorded project destination changed; no newer target was silently adopted."
                    .into(),
            );
        }
        git::clean(root).await?;
        Ok(())
    }
    pub(super) async fn observe_landing(
        &self,
        services: &Services,
        original: &Record,
        ctx: &dyn ReplyContext,
        generation: u64,
    ) -> Result<Record> {
        self.settled_landing(services, original, false)?;
        if original.pending_landing_repair() {
            return Err("Inspect the pending landing repair before recording delivery.".into());
        }
        let integration = original
            .integration
            .as_ref()
            .ok_or("Missing integration.")?;
        let _custody = self
            .0
            .manager
            .exclusive_worktree(&integration.worktree)
            .await?;
        let source = self.repair_source(original).await?;
        if original.reviewed_commit.as_deref() != Some(&source)
            || original
                .review
                .as_ref()
                .is_none_or(|review| !review.complete)
            || !super::scheduler::required_integrated(original)
        {
            return Err("Delivery receipt needs complete lead review and configured checks on this exact integration.".into());
        }
        let root = &original.root.canonical;
        git::clean(root).await?;
        let destination = git::head(root).await?;
        if git::branch(root).await? != original.origin_branch {
            return Err("The accepted project branch changed.".into());
        }
        git::run(
            root,
            &[
                "--no-replace-objects",
                "merge-base",
                "--is-ancestor",
                &source,
                &destination,
            ],
        )
        .await?;
        self.guard(original, ctx, generation).await?;
        let _serial = self.0.serial.lock().await;
        let mut record = services.store.read(original.id)?;
        self.handoff_authority(&record, &requester_of(ctx), generation, false)?;
        if record.revision != original.revision || record.pending_landing_repair() {
            return Err("The delivery decision changed; refresh.".into());
        }
        // Recheck after waiting for publication custody. This records an observation,
        // not containment against another process running with the owner's access.
        if git::head(root).await? != destination
            || git::branch(root).await? != original.origin_branch
        {
            return Err(
                "The project changed during delivery verification; no receipt was published."
                    .into(),
            );
        }
        self.handoff_authority(&record, &requester_of(ctx), generation, false)?;
        let run = self.custody(services, &record)?;
        let revision = record.revision;
        record.landed = Some(source.clone());
        record.observed_delivery = Some(destination.clone());
        record.event("Exact checked source and containing project revision observed; terminal custody publication pending.")?;
        services.store.save(&record, Some(revision))?;
        let closed = services
            .journal
            .change(
                run.fence(),
                Change::Close {
                    active_ms: run.clock.active_sample_ms,
                    outcome: Outcome::CheckedAndLanded,
                    settled_sessions: run.sessions.keys().cloned().collect(),
                },
            )
            .map_err(err)?;
        let revision = record.revision;
        record.landed = Some(source);
        record.observed_delivery = Some(destination);
        record.phase = Phase::Closed;
        record.worked_ms = closed.clock.worked_ms;
        record.event("Owner verified the exact checked build is already in the project history. This receipt performed no Git mutation and does not establish checks on the containing project commit.")?;
        services.store.save(&record, Some(revision))?;
        Ok(record)
    }
}
