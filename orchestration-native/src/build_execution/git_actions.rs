use super::{
    checks,
    model::*,
    router::{err, Router, Services},
    scheduler::{continuous, Budget},
};
use crate::build_runs::{self, Change, Outcome};
use crate::coordinator::{git, Create, Thread};
use cadre_fs::ReplyContext;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::Duration;
use uuid::Uuid;

impl Router {
    pub(super) async fn integrate(
        &self,
        services: &Services,
        record: &Record,
        task: &Task,
        ctx: &dyn ReplyContext,
        generation: u64,
        cancel: Arc<AtomicBool>,
    ) -> Result<()> {
        self.guard(record, ctx, generation).await?;
        if cancel.load(Ordering::SeqCst) {
            return Ok(());
        }
        let worker = task
            .thread
            .as_ref()
            .ok_or("Worker has no admitted worktree.")?;
        let integration = record
            .integration
            .as_ref()
            .ok_or("Missing integration worktree.")?;
        let part = task
            .part
            .as_ref()
            .ok_or("Worker has no frozen ownership seam.")?;
        let source_guard = self.0.manager.exclusive_worktree(&worker.worktree).await?;
        let integration_guard = self
            .0
            .manager
            .exclusive_worktree(&integration.worktree)
            .await?;
        check_thread(worker).await?;
        check_thread(integration).await?;
        git::clean(&worker.worktree).await?;
        git::no_nested(&worker.worktree).await?;
        git::clean(&integration.worktree).await?;
        git::no_nested(&integration.worktree).await?;
        let source = git::head(&worker.worktree).await?;
        let before = git::head(&integration.worktree).await?;
        git::run(
            &worker.worktree,
            &["merge-base", "--is-ancestor", &worker.base, &source],
        )
        .await?;
        git::run(
            &integration.worktree,
            &["merge-base", "--is-ancestor", &worker.base, &before],
        )
        .await?;
        let paths = git::run(
            &worker.worktree,
            &[
                "diff",
                "--no-renames",
                "--name-only",
                "-z",
                &worker.base,
                &source,
                "--",
            ],
        )
        .await?;
        let names = paths
            .split('\0')
            .filter(|name| !name.is_empty())
            .collect::<Vec<_>>();
        if names.len() > 4096 || names.iter().any(|name| !admitted_path(part, name)) {
            return Err("Worker changed a path outside its owner-reviewed seam. Both deleted/renamed-from and added paths were checked; work is retained and integration is blocked.".into());
        }
        let intent = Intent {
            id: Uuid::new_v4(),
            kind: IntentKind::Merge,
            before: before.clone(),
            source: source.clone(),
            branch: format!("refs/heads/{}", integration.branch),
            task_id: Some(task.id),
            check_id: None,
        };
        let record=self.mutate(services,record.id,|record|{if record.intent.is_some(){return Err("An earlier operation remains uncertain; it was not replayed.".into());}record.intent=Some(intent);record.event("Exact source/destination merge intent persisted before the daemon integration mutation.")}).await?;
        self.guard(&record, ctx, generation).await?;
        if cancel.load(Ordering::SeqCst) {
            self.mutate(services, record.id, |record| {
                record.intent = None;
                record.event("Stop observed before merge admission; no merge command was issued.")
            })
            .await?;
            return Ok(());
        }
        // The original project and all lead worktrees remain separate. Only this daemon-owned
        // lane is mutated; conflicts/uncertain Git results are retained without reset or replay.
        let merged = git::run(
            &integration.worktree,
            &[
                "-c",
                "user.name=Cadre Build",
                "-c",
                "user.email=build@cadre.local",
                "merge",
                "--no-ff",
                "--no-edit",
                "--no-stat",
                &source,
            ],
        )
        .await;
        if let Err(error) = merged {
            let merge_head = git::run(
                &integration.worktree,
                &["rev-parse", "--verify", "MERGE_HEAD"],
            )
            .await;
            let unmerged = git::run(
                &integration.worktree,
                &["diff", "--name-only", "--diff-filter=U", "-z"],
            )
            .await?;
            if merge_head.as_ref().is_ok_and(|head| head.trim() == source)
                && git::head(&integration.worktree).await? == before
                && !unmerged.is_empty()
            {
                self.mutate(services, record.id, |record| {
                    record.phase = Phase::Conflict;
                    record.event("Merge conflict retained in the daemon integration worktree. Writers will settle before owner repair. Resolve and commit this exact merge manually, then accept the repaired integration; no reset or merge replay occurs.")
                }).await?;
                return Ok(());
            }
            return Err(format!("Merge completion is uncertain: {error}"));
        }
        let after = git::head(&integration.worktree).await?;
        git::run(
            &integration.worktree,
            &["merge-base", "--is-ancestor", &source, &after],
        )
        .await?;
        git::clean(&integration.worktree).await?;
        git::no_nested(&integration.worktree).await?;
        drop(integration_guard);
        drop(source_guard);
        let integration = services
            .coordinator
            .checkpoint(
                &record.root.canonical,
                integration.id,
                integration.revision,
                true,
            )
            .await?;
        self.mutate(services,record.id,|record|{record.integration=Some(integration);let target=record.tasks.iter_mut().find(|target|target.id==task.id).ok_or("Missing worker task.")?;target.phase=TaskPhase::Integrated;record.intent=None;record.event("Committed worker changes passed seam admission and integrated. This is not configured-check or gameplay evidence.")}).await?;
        Ok(())
    }
    /// An explicit owner decision accepts a manually committed conflict resolution. No native
    /// model writes the integration worktree, and neither merge nor reset is replayed.
    pub(super) async fn accept_resolution(
        &self,
        services: &Services,
        record: &Record,
        ctx: &dyn ReplyContext,
        generation: u64,
    ) -> Result<Record> {
        self.guard(record, ctx, generation).await?;
        if record.phase != Phase::Conflict || self.0.actors.lock().unwrap().contains_key(&record.id)
        {
            return Err("Wait for every attributed writer to settle in conflict repair.".into());
        }
        let run = self.custody(services, record)?;
        if run.phase != build_runs::Phase::Paused {
            return Err("Conflict custody is not cleanly paused.".into());
        }
        let intent = record
            .intent
            .as_ref()
            .filter(|intent| intent.kind == IntentKind::Merge)
            .ok_or("No exact retained merge intent is available.")?;
        let task = record
            .tasks
            .iter()
            .find(|task| Some(task.id) == intent.task_id)
            .ok_or("The conflicted worker attribution is missing.")?;
        let part = task
            .part
            .as_ref()
            .ok_or("The original ownership seam is missing.")?;
        let integration = record
            .integration
            .as_ref()
            .ok_or("Integration worktree is missing.")?;
        let guard = self
            .0
            .manager
            .exclusive_worktree(&integration.worktree)
            .await?;
        check_thread(integration).await?;
        git::clean(&integration.worktree).await?;
        git::no_nested(&integration.worktree).await?;
        git::operations(&integration.worktree, None).await?;
        let after = git::head(&integration.worktree).await?;
        let parents = git::run(
            &integration.worktree,
            &["show", "-s", "--format=%P", &after],
        )
        .await?;
        if parents.split_whitespace().collect::<Vec<_>>()
            != vec![intent.before.as_str(), intent.source.as_str()]
        {
            return Err("Commit the exact retained two-parent merge without rewriting its source/destination history.".into());
        }
        let paths = git::run(
            &integration.worktree,
            &[
                "diff",
                "--no-renames",
                "--name-only",
                "-z",
                &intent.before,
                &after,
                "--",
            ],
        )
        .await?;
        if paths
            .split('\0')
            .filter(|name| !name.is_empty())
            .any(|name| !admitted_path(part, name))
        {
            return Err("Conflict resolution changed a path outside the original worker ownership; retained work cannot be accepted.".into());
        }
        drop(guard);
        let integration = services
            .coordinator
            .checkpoint(
                &record.root.canonical,
                integration.id,
                integration.revision,
                true,
            )
            .await?;
        let _serial = self.0.serial.lock().await;
        let mut current = services.store.read(record.id)?;
        if current.revision != record.revision {
            return Err("Conflict record changed; refresh before acceptance.".into());
        }
        let revision = current.revision;
        current.integration = Some(integration);
        current
            .tasks
            .iter_mut()
            .find(|target| target.id == task.id)
            .ok_or("Missing worker.")?
            .phase = TaskPhase::Integrated;
        current.intent = None;
        current.phase = Phase::Paused;
        current.control = Control::None;
        current.event("Owner's exact conflict merge accepted within its original seam. Resume starts a fresh lead and checks the new revision; prior inputs and merge are not replayed.")?;
        services.store.save(&current, Some(revision))?;
        Ok(current)
    }
    #[allow(clippy::too_many_arguments)] // Keep exact candidate, owner authority, deadline and cancellation fences explicit.
    pub(super) async fn check_bundle(
        &self,
        services: &Services,
        record: &Record,
        commit: &str,
        ctx: &dyn ReplyContext,
        generation: u64,
        budget: &Budget,
        cancel: Arc<AtomicBool>,
    ) -> Result<()> {
        let integration = record
            .integration
            .as_ref()
            .ok_or("Missing integration worktree.")?;
        let _integration_guard = self
            .0
            .manager
            .exclusive_worktree(&integration.worktree)
            .await?;
        check_thread(integration).await?;
        git::clean(&integration.worktree).await?;
        for check in &record.request.checks {
            if cancel.load(Ordering::SeqCst) || budget.remaining() == 0 {
                return Ok(());
            }
            let current = services.store.read(record.id)?;
            self.guard(&current, ctx, generation).await?;
            if current
                .evidence
                .iter()
                .any(|evidence| evidence.commit == commit && evidence.check_id == check.id)
            {
                continue;
            }
            if current.evidence.len() >= 128 {
                return Err("Configured-check evidence capacity reached. No retained evidence was discarded.".into());
            }
            let intent = Intent {
                id: Uuid::new_v4(),
                kind: IntentKind::Check,
                before: commit.into(),
                source: commit.into(),
                branch: format!("refs/heads/{}", integration.branch),
                task_id: None,
                check_id: Some(check.id.clone()),
            };
            self.mutate(services,record.id,|record|{if record.intent.is_some(){return Err("An earlier mutation/check intent is uncertain.".into());}record.intent=Some(intent.clone());record.phase=Phase::Checking;record.event("Frozen check argv and exact revision intent persisted before creating a fresh check worktree.")}).await?;
            let copy=services.coordinator.create_from(&record.root.canonical,Create {operation_id:intent.id,title:format!("Check: {}",check.title.chars().take(180).collect::<String>()),vendor:record.request.vendor.clone(),model:record.request.model.clone(),prompt:format!("Fresh daemon-only copy for explicit owner check {} on {commit}. No native session may write it.",check.id)},Some(commit)).await?;
            let _copy_guard = self.0.manager.exclusive_worktree(&copy.worktree).await?;
            check_thread(&copy).await?;
            git::no_nested(&copy.worktree).await?;
            let current = services.store.read(record.id)?;
            self.guard(&current, ctx, generation).await?;
            if cancel.load(Ordering::SeqCst) || budget.remaining() == 0 {
                self.mutate(services,record.id,|record|{record.intent=None;record.event("Stop/ceiling observed before check process admission; fresh copy retained.")}).await?;
                return Ok(());
            }
            let evidence = match checks::run(
                &copy.worktree,
                commit,
                check,
                Duration::from_millis(budget.remaining()),
                cancel.clone(),
            )
            .await
            {
                Ok(evidence) => evidence,
                Err(error) if error == checks::STOPPED && cancel.load(Ordering::SeqCst) => {
                    self.mutate(services,record.id,|record|{record.intent=None;record.event("Check cancelled and its owned process group/output readers settled; fresh worktree retained.")}).await?;
                    return Ok(());
                }
                Err(error) => return Err(error),
            };
            if git::head(&integration.worktree).await? != commit {
                return Err("Integration changed during its check bundle. Individual evidence is retained in the check copy; no passing integration claim was published.".into());
            }
            self.mutate(services,record.id,|record|{record.evidence.push(evidence);record.intent=None;record.event("Observed configured command exit, output digest and exact-revision tree check. Gameplay and visual judge scores remain unmeasured.")}).await?;
        }
        let record = services.store.read(record.id)?;
        if record.exact_checks_passed(commit) {
            git::preserve(
                &integration.worktree,
                record.id,
                "build/latest-passing",
                commit,
            )
            .await?;
            if record.first_passing.is_none() {
                git::preserve(
                    &integration.worktree,
                    record.id,
                    "build/first-passing",
                    commit,
                )
                .await?;
            }
            self.mutate(services,record.id,|record|{record.first_passing.get_or_insert_with(||commit.into());record.latest_passing=Some(commit.into());record.event("Every frozen configured check passed on the same exact integration commit. First/latest passing revisions preserved.")}).await?;
        }
        Ok(())
    }
    fn landing_now(&self) -> Result<Duration> {
        #[cfg(test)]
        if let Some(now) = *self.0.landing_clock.lock().unwrap() {
            return Ok(now);
        }
        continuous()
    }

    pub(super) async fn land(
        &self,
        services: &Services,
        original: &Record,
        ctx: &dyn ReplyContext,
        generation: u64,
        explicit_nested: bool,
    ) -> Result<()> {
        self.guard(original, ctx, generation).await?;
        let started = self.landing_now()?;
        let integration = original
            .integration
            .as_ref()
            .ok_or("Missing integration worktree.")?;
        let source = git::head(&integration.worktree).await?;
        if original.phase != Phase::ReadyToLand
            || original.intent.is_some()
            || !original.exact_checks_passed(&source)
            || original.tasks.iter().any(|task| {
                matches!(
                    task.phase,
                    TaskPhase::Running
                        | TaskPhase::Dispatching
                        | TaskPhase::Settling
                        | TaskPhase::Uncertain
                )
            })
        {
            return Err("Landing requires settled native writers and a complete configured-check bundle on the current exact commit.".into());
        }
        if original.pending_landing_repair() {
            return Err(
                "The landing repair is not accepted; old checks cannot authorize this result."
                    .into(),
            );
        }
        let (destination, destination_branch) = original.landing_destination();
        if git::head(&original.root.canonical).await? != destination
            || git::branch(&original.root.canonical).await? != destination_branch
        {
            return Err("The original project branch or revision changed. Checked work is retained; automatic landing cannot replace or rebase owner work.".into());
        }
        let run = self.custody(services, original)?;
        if run.spendable_ms() == 0 {
            return Err("The original time ceiling is exhausted; no landing was admitted.".into());
        }
        if original.control == Control::Stop
            || self
                .0
                .actors
                .lock()
                .unwrap()
                .get(&original.id)
                .is_some_and(|cancel| cancel.load(Ordering::SeqCst))
        {
            return Err("Stop/ceiling observed before landing admission.".into());
        }
        let intent = Intent {
            id: Uuid::new_v4(),
            kind: IntentKind::Land,
            before: destination.into(),
            source: source.clone(),
            branch: destination_branch.into(),
            task_id: None,
            check_id: None,
        };
        self.mutate(services,original.id,|record|{if record.phase!=Phase::ReadyToLand || record.intent.is_some(){return Err("Landing was already admitted or superseded.".into());}record.intent=Some(intent);record.event("Guarded landing intent persisted for the original accepted branch and exact checked commit.")}).await?;
        let preview = services
            .coordinator
            .preview(
                &original.root.canonical,
                integration.id,
                integration.revision,
            )
            .await?;
        let ticket = preview.landing.as_ref().ok_or("Missing landing ticket.")?;
        if ticket.destination != destination
            || ticket.destination_branch != destination_branch
            || ticket.source != source
        {
            return Err("The original accepted landing branch/revision changed during preview; no landing was attempted.".into());
        }
        let current = self
            .mutate(services, original.id, |record| {
                record.integration = Some(preview.clone());
                record
                    .event("Fast-forward landing preview retained for this exact checked revision.")
            })
            .await?;
        self.guard(&current, ctx, generation).await?;
        // A manual landing has no scheduler watchdog. Preview and filesystem inspection can
        // spend its remaining budget or overlap an owner Stop; sample both again at admission.
        let current = services.store.read(original.id)?;
        let elapsed = self
            .landing_now()?
            .checked_sub(started)
            .ok_or("Monotonic landing clock moved backwards.")?;
        if current.phase != Phase::ReadyToLand
            || current.control == Control::Stop
            || elapsed.as_millis() >= u128::from(run.spendable_ms())
            || self
                .0
                .actors
                .lock()
                .unwrap()
                .get(&original.id)
                .is_some_and(|cancel| cancel.load(Ordering::SeqCst))
        {
            return Err("Stop/ceiling or a changed execution phase observed before the guarded Git landing. Its unreplayed intent is retained for inspection.".into());
        }
        let router = self.clone();
        let store = services.store.clone();
        let id = original.id;
        let remaining = run.spendable_ms();
        let requester = cadre_fs::requester_of(ctx);
        let admission: crate::coordinator::LandingAdmission = Arc::new(move || {
            let record = store.read(id)?;
            if !router.0.enabled.load(Ordering::SeqCst)
                || router.0.generation.load(Ordering::SeqCst) != generation
                || router.0.authorizer.role_of(&requester)
                    != Some(cadre_protocol::generated::Role::Owner)
                || record.phase != Phase::ReadyToLand
                || record.control == Control::Stop
                || router
                    .landing_now()?
                    .checked_sub(started)
                    .ok_or("Monotonic landing clock moved backwards.")?
                    .as_millis()
                    >= u128::from(remaining)
                || router
                    .0
                    .actors
                    .lock()
                    .unwrap()
                    .get(&id)
                    .is_some_and(|cancel| cancel.load(Ordering::SeqCst))
            {
                return Err("Stop/ceiling or changed authorization observed at the guarded Git mutation boundary.".into());
            }
            record.root.check()?;
            record.repository.check()?;
            Ok(())
        });
        let landed = services
            .coordinator
            .land_admitted(
                &original.root.canonical,
                preview.id,
                preview.revision,
                preview
                    .landing
                    .as_ref()
                    .ok_or("Missing landing ticket.")?
                    .id,
                true,
                Some(admission),
                explicit_nested,
            )
            .await?;
        if git::head(&original.root.canonical).await? != source {
            return Err("Landing completion is uncertain; inspect the original project and retained intent without retrying.".into());
        }
        let complete = super::scheduler::required_integrated(&current)
            && current.reviewed_commit.as_deref() == Some(&source)
            && current
                .review
                .as_ref()
                .is_some_and(|review| review.complete);
        let _serial = self.0.serial.lock().await;
        let mut record = services.store.read(original.id)?;
        let run = self.custody(services, &record)?;
        let elapsed = u64::try_from(
            self.landing_now()?
                .checked_sub(started)
                .ok_or("Monotonic landing clock moved backwards.")?
                .as_millis(),
        )
        .map_err(err)?;
        let mut run = run;
        if matches!(
            run.phase,
            build_runs::Phase::Waiting | build_runs::Phase::Paused
        ) {
            run = services
                .journal
                .change(run.fence(), Change::Resume)
                .map_err(err)?;
        }
        let closed = services
            .journal
            .change(
                run.fence(),
                Change::Close {
                    active_ms: run.clock.active_sample_ms.saturating_add(elapsed),
                    outcome: if complete {
                        Outcome::CheckedAndLanded
                    } else {
                        Outcome::Incomplete
                    },
                    settled_sessions: run.sessions.keys().cloned().collect(),
                },
            )
            .map_err(err)?;
        let revision = record.revision;
        record.integration = Some(landed);
        record.landed = Some(source);
        record.intent = None;
        record.worked_ms = closed.clock.worked_ms;
        record.phase = Phase::Closed;
        record.event(if complete{"Required parts, settled lead review and configured checks completed; exact checked integration landed by guarded fast-forward. Gameplay/visual judge scores remain unmeasured."}else{"Checked partial integration landed during wrap. Required outcomes remain incomplete; no completed-game claim was recorded."})?;
        services.store.save(&record, Some(revision))?;
        Ok(())
    }
}
pub(super) async fn check_thread(thread: &Thread) -> Result<()> {
    thread
        .worktree_identity
        .as_ref()
        .ok_or("Worktree admission is incomplete.")?
        .check()?;
    thread
        .git_dir
        .as_ref()
        .ok_or("Git administration identity is missing.")?
        .check()?;
    if git::repository(&thread.worktree).await? != thread.repository
        || git::administration(&thread.worktree).await?.canonical
            != thread.git_dir.as_ref().unwrap().canonical
        || git::branch(&thread.worktree).await? != format!("refs/heads/{}", thread.branch)
    {
        return Err("Admitted worktree repository, branch or administration changed; no action was attempted.".into());
    }
    Ok(())
}
