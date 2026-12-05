use super::{
    model::*,
    router::{err, Router, Services},
};
use crate::build_runs::{self, Admission, Change, Run, SessionRole};
use crate::coordinator::{git, Create, DirectoryIdentity};
use cadre_fs::ReplyContext;
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use std::path::Path;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use uuid::Uuid;

impl Router {
    pub(super) async fn mutate(
        &self,
        services: &Services,
        id: Uuid,
        edit: impl FnOnce(&mut Record) -> Result<()>,
    ) -> Result<Record> {
        let _serial = self.0.serial.lock().await;
        let mut record = services.store.read(id)?;
        let revision = record.revision;
        edit(&mut record)?;
        services.store.save(&record, Some(revision))?;
        Ok(record)
    }
    pub(super) fn custody(&self, services: &Services, record: &Record) -> Result<Run> {
        services
            .journal
            .list()
            .map_err(err)?
            .into_iter()
            .find(|run| {
                run.admission.operation_id == record.id
                    && run.admission.owner == record.owner
                    && run.admission.purpose == build_runs::Purpose::Build
            })
            .ok_or("Build custody is missing; no execution was admitted.".into())
    }
    #[allow(clippy::too_many_arguments)] // Keep owner/root/input identity and authorization generation explicit at admission.
    pub(super) async fn start(
        &self,
        services: &Arc<Services>,
        root: &Path,
        owner: &str,
        machine: &str,
        conversation: &str,
        request: Request,
        ctx: Arc<dyn ReplyContext>,
        generation: u64,
    ) -> Result<Record> {
        let _serial = self.0.serial.lock().await;
        if let Some(record) = services
            .store
            .list()?
            .into_iter()
            .find(|record| record.id == request.operation_id)
        {
            if record.request != request
                || record.root.canonical != root
                || record.owner != owner
                || record.machine_id != machine
            {
                return Err(
                    "This acceptance identity already has a different frozen build request.".into(),
                );
            }
            return Ok(record);
        }
        services.coordinator.nested().owner(root, owner)?;
        services.coordinator.original_base(root).await?;
        let record = Record {
            version: 1,
            id: request.operation_id,
            revision: 1,
            runtime: self.0.runtime,
            owner: owner.into(),
            machine_id: machine.into(),
            conversation: conversation.into(),
            root: DirectoryIdentity::read(root)?,
            repository: git::repository(root).await?,
            origin_head: git::head(root).await?,
            origin_branch: git::branch(root).await?,
            request,
            phase: Phase::Preparing,
            control: Control::None,
            integration_operation: Uuid::new_v4(),
            integration: None,
            intent: None,
            plan: None,
            plan_accepted: false,
            tasks: vec![],
            evidence: vec![],
            first_passing: None,
            latest_passing: None,
            landed: None,
            observed_delivery: None,
            landing_repairs: vec![],
            reviewed_commit: None,
            review: None,
            judgments: vec![],
            worked_ms: 0,
            message: "Accepted unattended build. Preparing retained worktrees.".into(),
            events: vec![],
            omitted_events: 0,
        };
        self.guard(&record, ctx.as_ref(), generation).await?;
        let snapshot_sha256 = hex(&Sha256::digest(
            serde_json::to_vec(&record.request).map_err(err)?,
        ));
        services
            .journal
            .reserve(Admission {
                purpose: build_runs::Purpose::Build,
                operation_id: record.id,
                owner: record.owner.clone(),
                conversation_session_id: record.conversation.clone(),
                project_root: root.to_string_lossy().into(),
                snapshot_sha256,
                limits: record.request.limits(),
            })
            .map_err(err)?;
        // Publication failure retains reserved custody; no worktree or native side effect follows.
        services.store.save(&record, None)?;
        drop(_serial);
        self.spawn_actor(services.clone(), record.id, ctx, generation)?;
        Ok(record)
    }
    pub(super) fn spawn_actor(
        &self,
        services: Arc<Services>,
        id: Uuid,
        ctx: Arc<dyn ReplyContext>,
        generation: u64,
    ) -> Result<()> {
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let mut actors = self.0.actors.lock().unwrap();
            if actors.contains_key(&id) {
                return Err("This build already has an active scheduler.".into());
            }
            actors.insert(id, cancel.clone());
        }
        let router = self.clone();
        tokio::spawn(async move {
            loop {
                let result = router
                    .drive(&services, id, ctx.clone(), generation, cancel.clone())
                    .await;
                if let Err(error) = result {
                    router.failed_execution(&services, id, &cancel, error).await;
                }
                if !router.retire_actor(&services, id).await {
                    break;
                }
            }
        });
        Ok(())
    }
    /// Stop acceptance and actor retirement share the admission lease. Either this actor sees
    /// the accepted Stop and settles it, or control sees the removed slot and starts settlement.
    pub(super) async fn retire_actor(&self, services: &Services, id: Uuid) -> bool {
        let _admission = self.0.admissions.write().await;
        if services.store.read(id).is_ok_and(|record| {
            record.control == Control::Stop
                && !matches!(
                    record.phase,
                    Phase::Closed | Phase::Paused | Phase::RecoveryRequired
                )
                && !(record.phase == Phase::Conflict
                    && self
                        .custody(services, &record)
                        .is_ok_and(|run| run.phase == build_runs::Phase::Paused))
        }) {
            return true;
        }
        self.0.actors.lock().unwrap().remove(&id);
        false
    }
    async fn failed_execution(
        &self,
        services: &Services,
        id: Uuid,
        cancel: &AtomicBool,
        error: String,
    ) {
        cancel.store(true, Ordering::SeqCst);
        let settlement = self.settle(services, id).await;
        if let Ok(record) = services.store.read(id) {
            if let Ok(run) = self.custody(services, &record) {
                let sample = if matches!(
                    run.phase,
                    build_runs::Phase::Active | build_runs::Phase::WrappingUp
                ) {
                    run.clock
                        .active_sample_ms
                        .saturating_add(run.spendable_ms())
                } else {
                    run.clock.active_sample_ms
                };
                if let Ok(held) = services
                    .journal
                    .change(run.fence(), Change::Hold { active_ms: sample })
                {
                    let _ = self.mutate(services, id, |record| {
                                record.worked_ms = held.clock.worked_ms;
                                record.event("Uncertain active interval charged conservatively; no spending restored.")
                            }).await;
                }
            }
        }
        let message=match settlement {Ok(())=>format!("Execution held: {error}. Settled native work was retained; inspect the journal before recovery."),Err(stop)=>format!("Execution held: {error}. Native settlement remains uncertain: {stop}")};
        let _ = self
            .mutate(services, id, |record| {
                record.phase = Phase::RecoveryRequired;
                record.event(&message)
            })
            .await;
    }
    #[allow(clippy::too_many_arguments)] // Keep the reviewed record, revision, control and current authorization fence distinct.
    pub(super) async fn control(
        &self,
        services: &Arc<Services>,
        original: Record,
        revision: u64,
        method: &str,
        params: &Value,
        ctx: Arc<dyn ReplyContext>,
        generation: u64,
    ) -> Result<Record> {
        let _admission = if matches!(method, "run.stop" | "run.wrap") {
            Some(self.0.admissions.write().await)
        } else {
            None
        };
        if !matches!(method, "run.stop" | "run.wrap") && original.revision != revision {
            return Err("This run changed. Refresh before acting.".into());
        }
        if matches!(
            method,
            "run.repair" | "run.acceptRepair" | "run.observeLanding"
        ) {
            let cancel = Arc::new(AtomicBool::new(false));
            {
                let mut actors = self.0.actors.lock().unwrap();
                if actors.contains_key(&original.id) {
                    return Err(
                        "Wait for the existing scheduler or landing decision to settle.".into(),
                    );
                }
                actors.insert(original.id, cancel);
            }
            let result = match method {
                "run.repair" => match params["operationId"]
                    .as_str()
                    .and_then(|id| Uuid::parse_str(id).ok())
                {
                    Some(operation) => {
                        self.prepare_landing_repair(
                            services,
                            &original,
                            operation,
                            ctx.as_ref(),
                            generation,
                        )
                        .await
                    }
                    None => Err("A landing handoff needs an operation identity.".into()),
                },
                "run.acceptRepair" => {
                    self.accept_landing_repair(services, &original, ctx.as_ref(), generation)
                        .await
                }
                _ => {
                    self.observe_landing(services, &original, ctx.as_ref(), generation)
                        .await
                }
            };
            let _retirement = self.0.admissions.write().await;
            self.0.actors.lock().unwrap().remove(&original.id);
            if services.store.read(original.id).is_ok_and(|record| {
                record.phase == Phase::Stopping && record.control == Control::Stop
            }) {
                self.spawn_actor(services.clone(), original.id, ctx, generation)?;
            }
            return result;
        }
        if method == "run.resume" && original.pending_landing_repair() {
            return Err("Inspect and explicitly accept the retained landing repair before Resume; preparation is never replayed.".into());
        }
        if method == "run.resolve" {
            return self
                .accept_resolution(services, &original, ctx.as_ref(), generation)
                .await;
        }
        if method == "run.land" {
            if original.phase != Phase::ReadyToLand || original.intent.is_some() {
                return Err(
                    "Only the current settled checked integration is ready for landing.".into(),
                );
            }
            let cancel = Arc::new(AtomicBool::new(false));
            {
                let mut actors = self.0.actors.lock().unwrap();
                if actors.contains_key(&original.id) {
                    return Err(
                        "Wait for the current scheduler operation to settle before landing.".into(),
                    );
                }
                actors.insert(original.id, cancel.clone());
            }
            let result = self
                .land(services, &original, ctx.as_ref(), generation, true)
                .await;
            if let Err(error) = &result {
                if services.store.read(original.id)?.intent.is_some() {
                    self.failed_execution(services, original.id, &cancel, error.clone())
                        .await;
                }
            }
            self.0.actors.lock().unwrap().remove(&original.id);
            if result.is_err() {
                let record = services.store.read(original.id)?;
                if record.control == Control::Stop && record.intent.is_none() {
                    self.spawn_actor(services.clone(), original.id, ctx, generation)?;
                }
            }
            result?;
            return services.store.read(original.id);
        }
        if method == "run.recover" || method == "run.abandon" {
            if params["confirmation"].as_str()
                != Some("I stopped every worker process for this project")
            {
                return Err("Confirm manual cleanup of every recorded native and check process before reconciliation.".into());
            }
            if self.0.actors.lock().unwrap().contains_key(&original.id) {
                return Err(
                    "This runtime still owns an operation; stop it and wait for settlement.".into(),
                );
            }
            let _serial = self.0.serial.lock().await;
            let mut record = services.store.read(original.id)?;
            if record.revision != revision {
                return Err("This run changed; refresh before reconciliation.".into());
            }
            let run = self.custody(services, &record)?;
            let mut guards = vec![];
            for task in &record.tasks {
                if let Some(thread) = &task.thread {
                    guards.push(self.0.manager.exclusive_worktree(&thread.worktree).await?);
                }
            }
            if method == "run.recover" {
                if !matches!(record.phase, Phase::Paused | Phase::Conflict)
                    || run.phase != build_runs::Phase::Paused
                    || record.runtime == self.0.runtime
                {
                    return Err("Only a clean pause from an interrupted runtime can preserve its known budget. Active or uncertain interruption must be abandoned.".into());
                }
                services
                    .journal
                    .adopt_paused(run.fence(), run.runtime_owner)
                    .map_err(err)?;
                record.runtime = self.0.runtime;
                record.event("Owner reconciled the old process set. Clean pause adopted with its known budget; no input was replayed.")?;
            } else {
                if run.phase != build_runs::Phase::RecoveryRequired
                    && !(run.phase == build_runs::Phase::Closed
                        && run.outcome == Some(build_runs::Outcome::Abandoned))
                {
                    return Err("Only interrupted uncertain custody can be abandoned here.".into());
                }
                // Inspect fallible Git facts before releasing journal custody. A retry after
                // a record-publication failure may finish an already abandoned journal only.
                let observed_landing = if let Some(intent) = &record.intent {
                    intent.kind == IntentKind::Land
                        && git::head(&record.root.canonical).await? == intent.source
                        && git::branch(&record.root.canonical).await? == intent.branch
                } else {
                    false
                };
                let closed = if run.phase == build_runs::Phase::Closed {
                    run
                } else {
                    services
                        .journal
                        .abandon_interrupted_build(
                            run.fence(),
                            run.runtime_owner,
                            run.sessions.keys().cloned().collect(),
                        )
                        .map_err(err)?
                };
                // Reconcile a completed landing from Git facts without replaying its mutation.
                if observed_landing {
                    record.landed = record.intent.as_ref().map(|intent| intent.source.clone());
                }
                record.worked_ms = closed.clock.worked_ms;
                record.phase = Phase::Closed;
                record.runtime = self.0.runtime;
                record.event("Owner asserted manual process cleanup. Interrupted build abandoned at its full original ceiling; retained Git/check evidence was not replayed.")?;
            }
            services.store.save(&record, Some(revision))?;
            return Ok(record);
        }
        if method == "run.resume" && self.0.actors.lock().unwrap().contains_key(&original.id) {
            return Err(
                "The previous scheduler is still settling. Refresh after it reaches a clean pause."
                    .into(),
            );
        }
        let resume_wrap =
            method == "run.resume" && self.custody(services, &original)?.wrap_requested;
        let next=self.mutate(services,original.id,|record| {
            if !matches!(method,"run.stop"|"run.wrap") && record.revision!=revision{return Err("This run changed. Refresh before acting.".into());}
            if record.runtime!=self.0.runtime{return Err("Reconcile this interrupted runtime before acting.".into());}
            match method {
                "run.stop" if !matches!(record.phase,Phase::Closed|Phase::RecoveryRequired|Phase::Conflict)=>{record.control=Control::Stop;record.phase=Phase::Stopping;record.event("Stop requested. New admissions stopped; waiting for attributed native/check work to settle.")},
                "run.wrap" if record.control!=Control::Stop && !matches!(record.phase,Phase::Closed|Phase::RecoveryRequired|Phase::Paused|Phase::Conflict|Phase::Stopping)=>{record.control=Control::Wrap;record.event("Wrap requested. Finish checked integration within the remaining original ceiling.")},
                "run.approve" if record.phase==Phase::AwaitingPlan=>{record.plan.as_ref().ok_or("The lead plan is unavailable.")?.validate()?;record.plan_accepted=true;record.review=None;record.reviewed_commit=None;record.phase=Phase::Working;record.event("Owner approved the required outcomes and disjoint ownership seams.")},
                "run.resume" if record.phase==Phase::Paused=>{record.control=if resume_wrap { Control::Wrap } else { Control::None };record.phase=Phase::Preparing;
                    for task in &mut record.tasks {
                        if matches!(task.role,TaskRole::Lead|TaskRole::Review)
                            && matches!(task.phase,TaskPhase::Prepared|TaskPhase::Completed) {
                            task.phase=TaskPhase::Failed;
                            task.error=Some("Superseded by a fresh lead after clean pause; prior input was not replayed.".into());
                        }
                    }
                    record.review=None;record.reviewed_commit=None;record.event("Resume accepted. A new attributed lead turn will read the durable digest; prior input is not replayed.")},
                _=>Err("This control is unavailable in the run's current phase.".into()),
            }
        }).await?;
        if method == "run.resume"
            || matches!(method, "run.stop" | "run.wrap")
                && !self.0.actors.lock().unwrap().contains_key(&next.id)
        {
            self.spawn_actor(services.clone(), next.id, ctx, generation)?;
        }
        Ok(next)
    }
    pub(super) async fn task(
        &self,
        services: &Services,
        id: Uuid,
        role: TaskRole,
        part: Option<Part>,
        instruction: String,
    ) -> Result<Task> {
        let snapshot = services.store.read(id)?;
        let task = Task {
            id: Uuid::new_v4(),
            role,
            instruction,
            review_base: if role == TaskRole::Repair {
                snapshot.reviewed_commit.clone()
            } else {
                None
            },
            part,
            thread: None,
            session_id: Some(Uuid::new_v4().to_string()),
            phase: TaskPhase::Prepared,
            input_accepted: false,
            error: None,
        };
        self.mutate(services, id, |record| {
            if record.tasks.len() >= MAX_TURNS {
                return Err("This build reached its retained turn bound.".into());
            }
            record.tasks.push(task.clone());
            record.event(
                "Persisted a new attributed task before creating its worktree or native process.",
            )
        })
        .await?;
        Ok(task)
    }
    #[allow(clippy::too_many_arguments)] // Keep cancellation, authorization generation and spending admission explicit at native launch.
    pub(super) async fn dispatch(
        &self,
        services: &Arc<Services>,
        id: Uuid,
        task: Task,
        ctx: Arc<dyn ReplyContext>,
        generation: u64,
        cancel: Arc<AtomicBool>,
        budget: &super::scheduler::Budget,
    ) -> Result<()> {
        let worker = matches!(task.role, TaskRole::Worker | TaskRole::Repair);
        let budget_check = budget.admission(worker);
        let router = self.clone();
        let admission_services = services.clone();
        let admission_ctx = ctx.clone();
        let admission_cancel = cancel.clone();
        let admit: super::native::Admission = Arc::new(move || {
            let router = router.clone();
            let services = admission_services.clone();
            let ctx = admission_ctx.clone();
            let cancel = admission_cancel.clone();
            let budget_check = budget_check.clone();
            Box::pin(async move {
                let record = services.store.read(id)?;
                router.guard(&record, ctx.as_ref(), generation).await?;
                let record = services.store.read(id)?;
                Ok(!cancel.load(Ordering::SeqCst)
                    && record.control != Control::Stop
                    && (!worker || record.control != Control::Wrap)
                    && budget_check()?)
            })
        });
        if !admit().await? {
            return Ok(());
        }
        let record = services.store.read(id)?;
        self.guard(&record, ctx.as_ref(), generation).await?;
        if cancel.load(Ordering::SeqCst) || record.control == Control::Stop {
            return Ok(());
        }
        let base = if let Some(thread) = &record.integration {
            git::head(&thread.worktree).await?
        } else {
            record.origin_head.clone()
        };
        let thread=services.coordinator.create_from(&record.root.canonical,Create {operation_id:task.id,title:format!("{}: {}",task_label(task.role),record.request.title.chars().take(140).collect::<String>()),vendor:record.request.vendor.clone(),model:record.request.model.clone(),prompt:format!("Execute durable build {} task {}. Its complete immutable native input is retained in the build execution record.",record.id,task.id)},Some(&base)).await?;
        let mut thread = services
            .coordinator
            .reserve_dispatch(&record.root.canonical, thread.id, thread.revision)
            .await?;
        let session = task.session_id.clone().ok_or("Missing native target.")?;
        thread = services
            .coordinator
            .session_started(
                &record.root.canonical,
                thread.id,
                thread.revision,
                session.clone(),
            )
            .await?;
        let mut run = self.custody(services, &record)?;
        if !run.sessions.contains_key(&session) {
            let role = match task.role {
                TaskRole::Worker | TaskRole::Repair => SessionRole::Worker { worker_id: task.id },
                _ if !run
                    .sessions
                    .values()
                    .any(|role| matches!(role, SessionRole::Lead {})) =>
                {
                    SessionRole::Lead {}
                }
                _ => SessionRole::LeadTurn { turn_id: task.id },
            };
            run = services
                .journal
                .change(
                    run.fence(),
                    Change::RecordSession {
                        session_id: session,
                        role,
                    },
                )
                .map_err(err)?;
        }
        if run.phase == build_runs::Phase::Reserved {
            services
                .journal
                .change(run.fence(), Change::Activate)
                .map_err(err)?;
        }
        let record = self
            .mutate(services, id, |record| {
                let target = find_task(record, task.id)?;
                target.thread = Some(thread.clone());
                target.phase = TaskPhase::Dispatching;
                record
                    .event("Concrete native target and custody receipt persisted before dispatch.")
            })
            .await?;
        self.guard(&record, ctx.as_ref(), generation).await?;
        let task = record
            .tasks
            .iter()
            .find(|target| target.id == task.id)
            .unwrap()
            .clone();
        let admission = self.0.admissions.read().await;
        let result = services
            .native
            .launch(&record, &task, &task.instruction, ctx, cancel, admit)
            .await;
        drop(admission);
        let accepted = result.as_ref().is_ok_and(|accepted| *accepted);
        let thread = services
            .coordinator
            .input_outcome(&record.root.canonical, thread.id, thread.revision, accepted)
            .await?;
        self.mutate(services,id,|record|{let target=find_task(record,task.id)?;target.thread=Some(thread);target.input_accepted=accepted;target.phase=match &result {Ok(true)=>TaskPhase::Running,Ok(false)=>TaskPhase::Failed,Err(_)=>TaskPhase::Uncertain};target.error=result.as_ref().err().cloned();record.event(match &result {Ok(true)=>"Native input acceptance observed; waiting for real provider completion.",Ok(false)=>"Stop observed before native input; any spawned process was settled, no input was sent.",Err(_)=>"Native dispatch/input result is uncertain. This input will never be resent."})}).await?;
        result.map(|_| ())
    }
    pub(super) async fn settle(&self, services: &Services, id: Uuid) -> Result<()> {
        self.settle_tasks(services, id, false).await
    }
    pub(super) async fn settle_for_wrap(&self, services: &Services, id: Uuid) -> Result<()> {
        self.settle_tasks(services, id, true).await
    }
    async fn settle_tasks(&self, services: &Services, id: Uuid, wrapping: bool) -> Result<()> {
        let record = services.store.read(id)?;
        let mut errors = vec![];
        for task in &record.tasks {
            // Wrap retires workers, but permits the fresh planning/review turn promised on
            // resume to finish. Stop, cancellation and errors still settle every native turn.
            if wrapping
                && matches!(record.phase, Phase::Preparing | Phase::Planning)
                && matches!(task.role, TaskRole::Lead | TaskRole::Review)
            {
                continue;
            }
            if matches!(
                task.phase,
                TaskPhase::Dispatching
                    | TaskPhase::Running
                    | TaskPhase::Settling
                    | TaskPhase::Uncertain
            ) {
                if let Some(session) = &task.session_id {
                    if let Err(error) = services.native.stop(session).await {
                        errors.push(error);
                        continue;
                    }
                }
                if let Some(thread) = &task.thread {
                    match services
                        .coordinator
                        .checkpoint(&record.root.canonical, thread.id, thread.revision, true)
                        .await
                    {
                        Ok(thread) => {
                            self.mutate(services, id, |record| {
                                let target = find_task(record, task.id)?;
                                target.thread = Some(thread);
                                target.phase = TaskPhase::Failed;
                                target.error = Some(
                                    "Stopped before completion; retained work was not integrated."
                                        .into(),
                                );
                                record.event("Observed native stop and retained its checkpoint.")
                            })
                            .await?;
                        }
                        Err(error) => errors.push(error),
                    }
                }
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }
    pub(super) async fn complete_task(
        &self,
        services: &Services,
        id: Uuid,
        task: &Task,
    ) -> Result<()> {
        let record = services.store.read(id)?;
        self.mutate(services,id,|record|{find_task(record,task.id)?.phase=TaskPhase::Settling;record.event("Provider became idle; requesting observed native process shutdown before inspecting its work.")}).await?;
        services
            .native
            .stop(task.session_id.as_deref().ok_or("Missing native target.")?)
            .await?;
        let thread = task.thread.as_ref().ok_or("Missing worktree.")?;
        let thread = services
            .coordinator
            .checkpoint(&record.root.canonical, thread.id, thread.revision, true)
            .await?;
        self.mutate(services,id,|record|{let target=find_task(record,task.id)?;target.thread=Some(thread);target.phase=TaskPhase::Completed;record.event("Native worker completed and process settlement was observed. Integration and checks remain separate.")}).await?;
        Ok(())
    }
}

fn find_task(record: &mut Record, id: Uuid) -> Result<&mut Task> {
    record
        .tasks
        .iter_mut()
        .find(|task| task.id == id)
        .ok_or("This task is unavailable.".into())
}
fn task_label(role: TaskRole) -> &'static str {
    match role {
        TaskRole::Lead => "Lead plan",
        TaskRole::Review => "Lead review",
        TaskRole::Worker => "Worker",
        TaskRole::Repair => "Repair",
    }
}
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
