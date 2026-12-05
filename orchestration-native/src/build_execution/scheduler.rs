//! One actor owns a run's side effects; controls publish independently and cancel admissions.
use super::{
    model::*,
    native::Activity,
    router::{err, Router, Services},
};
use crate::build_runs::{self, ActiveClock, Change, Outcome, WaitReason};
use crate::coordinator::{git, Create};
use cadre_fs::ReplyContext;
use std::path::Path;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc, Mutex,
};
use std::time::Duration;
use uuid::Uuid;

struct BudgetClock {
    clock: Mutex<ActiveClock>,
    active: AtomicBool,
    sample: AtomicU64,
    deadline: AtomicBool,
    uncertain: AtomicBool,
    wrap_ms: u64,
    before: u64,
    total: u64,
    cancel: Arc<AtomicBool>,
}
impl BudgetClock {
    fn measure(&self, next: Option<bool>) -> Result<u64> {
        let mut clock = self.clock.lock().unwrap();
        let active = next.unwrap_or_else(|| self.active.load(Ordering::SeqCst));
        let elapsed = clock.sample(continuous()?, active).map_err(err)?;
        self.active.store(active, Ordering::SeqCst);
        self.sample.store(elapsed, Ordering::SeqCst);
        if self.before.saturating_add(elapsed) >= self.total {
            self.deadline.store(true, Ordering::SeqCst);
            self.cancel.store(true, Ordering::SeqCst);
        }
        Ok(elapsed)
    }
}
pub(super) struct Budget {
    clock: Arc<BudgetClock>,
    task: tokio::task::JoinHandle<()>,
}
impl Budget {
    fn new(before: u64, total: u64, wrap_ms: u64, cancel: Arc<AtomicBool>) -> Result<Self> {
        let mut clock = ActiveClock::default();
        clock.sample(continuous()?, true).map_err(err)?;
        let clock = Arc::new(BudgetClock {
            clock: Mutex::new(clock),
            active: AtomicBool::new(true),
            sample: AtomicU64::new(0),
            deadline: AtomicBool::new(false),
            uncertain: AtomicBool::new(false),
            wrap_ms,
            before,
            total,
            cancel,
        });
        let observed = clock.clone();
        let task = tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(20)).await;
                if observed.measure(None).is_err() {
                    observed.uncertain.store(true, Ordering::SeqCst);
                    observed.cancel.store(true, Ordering::SeqCst);
                    break;
                }
            }
        });
        Ok(Self { clock, task })
    }
    pub(super) fn remaining(&self) -> u64 {
        if self.clock.measure(None).is_err() {
            self.clock.uncertain.store(true, Ordering::SeqCst);
            self.clock.cancel.store(true, Ordering::SeqCst);
            return 0;
        }
        self.clock.total.saturating_sub(
            self.clock
                .before
                .saturating_add(self.clock.sample.load(Ordering::SeqCst)),
        )
    }
}
impl Budget {
    pub(super) fn admission(&self, worker: bool) -> Arc<dyn Fn() -> Result<bool> + Send + Sync> {
        let clock = self.clock.clone();
        Arc::new(move || {
            let elapsed = clock.measure(None)?;
            if clock.uncertain.load(Ordering::SeqCst) {
                return Err("Build clock is uncertain; execution must be held.".into());
            }
            let remaining = clock
                .total
                .saturating_sub(clock.before.saturating_add(elapsed));
            Ok(remaining > if worker { clock.wrap_ms } else { 0 })
        })
    }
}
impl Drop for Budget {
    fn drop(&mut self) {
        self.task.abort();
    }
}
pub(super) fn continuous() -> Result<Duration> {
    // Darwin CLOCK_MONOTONIC includes system sleep (clock_gettime(3)); Linux needs BOOTTIME.
    #[cfg(target_os = "linux")]
    {
        let sample = rustix::time::clock_gettime(rustix::time::ClockId::Boottime);
        Ok(Duration::new(
            u64::try_from(sample.tv_sec).map_err(err)?,
            u32::try_from(sample.tv_nsec).map_err(err)?,
        ))
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        let sample = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
        Ok(Duration::new(
            u64::try_from(sample.tv_sec).map_err(err)?,
            u32::try_from(sample.tv_nsec).map_err(err)?,
        ))
    }
    #[cfg(windows)]
    {
        cadre_daemon_support::win_job::continuous_uptime().map_err(err)
    }
}
impl Router {
    pub(super) async fn drive(
        &self,
        services: &Arc<Services>,
        id: Uuid,
        ctx: Arc<dyn ReplyContext>,
        generation: u64,
        cancel: Arc<AtomicBool>,
    ) -> Result<()> {
        let initial = services.store.read(id)?;
        let budget = Budget::new(
            initial.worked_ms,
            initial.request.total_ms,
            initial.request.wrap_ms,
            cancel.clone(),
        )?;
        let mut baseline = 0;
        let run = self.custody(services, &initial)?;
        if run.phase == build_runs::Phase::Paused {
            services
                .journal
                .change(run.fence(), Change::Resume)
                .map_err(err)?;
        }
        loop {
            let mut record = services.store.read(id)?;
            if !self.0.enabled.load(Ordering::SeqCst)
                || self.0.generation.load(Ordering::SeqCst) != generation
            {
                cancel.store(true, Ordering::SeqCst);
            }
            if record.phase == Phase::Closed {
                return Ok(());
            }
            if budget.clock.uncertain.load(Ordering::SeqCst) {
                return Err(
                    "Build clock became uncertain; remaining spending was not restored.".into(),
                );
            }
            if record.phase == Phase::Conflict {
                budget.clock.measure(Some(true))?;
                self.charge(services, id, &budget, &mut baseline, true, None)
                    .await?;
                self.settle(services, id).await?;
                self.charge(services, id, &budget, &mut baseline, false, None)
                    .await?;
                let current = services.store.read(id)?;
                let run = self.custody(services, &current)?;
                services
                    .journal
                    .change(
                        run.fence(),
                        Change::Pause {
                            active_ms: run.clock.active_sample_ms,
                        },
                    )
                    .map_err(err)?;
                self.mutate(services,id,|record|record.event("Conflict repair is cleanly paused with all attributed writers settled. Original budget and unresolved merge intent retained for explicit owner resolution.")).await?;
                return Ok(());
            }
            if cancel.load(Ordering::SeqCst) || record.control == Control::Stop {
                budget.clock.measure(Some(true))?;
                self.charge(services, id, &budget, &mut baseline, true, None)
                    .await?;
                self.settle(services, id).await?;
                self.charge(services, id, &budget, &mut baseline, false, None)
                    .await?;
                let record = services.store.read(id)?;
                let run = self.custody(services, &record)?;
                if budget.clock.deadline.load(Ordering::SeqCst) {
                    let closed = services
                        .journal
                        .change(
                            run.fence(),
                            Change::Close {
                                active_ms: if run.phase == build_runs::Phase::Reserved {
                                    budget
                                        .clock
                                        .sample
                                        .load(Ordering::SeqCst)
                                        .saturating_sub(baseline)
                                } else {
                                    run.clock.active_sample_ms
                                },
                                outcome: Outcome::Incomplete,
                                settled_sessions: run.sessions.keys().cloned().collect(),
                            },
                        )
                        .map_err(err)?;
                    self.mutate(services,id,|record|{record.phase=Phase::Closed;record.worked_ms=closed.clock.worked_ms;record.event("Original time ceiling reached. Attributed work settled; incomplete work and check evidence retained.")}).await?;
                } else {
                    let paused = services
                        .journal
                        .change(
                            run.fence(),
                            Change::Pause {
                                active_ms: if run.phase == build_runs::Phase::Reserved {
                                    budget
                                        .clock
                                        .sample
                                        .load(Ordering::SeqCst)
                                        .saturating_sub(baseline)
                                } else {
                                    run.clock.active_sample_ms
                                },
                            },
                        )
                        .map_err(err)?;
                    self.mutate(services,id,|record|{record.phase=Phase::Paused;record.worked_ms=paused.clock.worked_ms;record.event("Clean pause: all attributed native/check work settled. Remaining budget and approved outcomes preserved.")}).await?;
                }
                return Ok(());
            }
            self.guard(&record, ctx.as_ref(), generation).await?;
            let live = record
                .tasks
                .iter()
                .filter(|task| {
                    matches!(
                        task.phase,
                        TaskPhase::Running | TaskPhase::Dispatching | TaskPhase::Settling
                    )
                })
                .collect::<Vec<_>>();
            let approval_only = !live.is_empty()
                && live.iter().all(|task| {
                    task.session_id.as_ref().is_some_and(|session| {
                        services.native.activity(session) == Activity::Approval
                    })
                });
            let inactive = record.phase == Phase::AwaitingPlan
                || approval_only
                || record.phase == Phase::Waiting;
            #[cfg(test)]
            {
                let barrier = {
                    let mut boundary = self.0.clock_boundary.lock().unwrap();
                    if boundary
                        .as_ref()
                        .is_some_and(|(phase, _, _)| *phase == record.phase)
                    {
                        boundary.take()
                    } else {
                        None
                    }
                };
                if let Some((_, reached, released)) = barrier {
                    reached.notify_one();
                    released.notified().await;
                }
            }
            let measured_phase = record.phase;
            self.charge(services, id, &budget, &mut baseline, !inactive, None)
                .await?;
            record = services.store.read(id)?;
            // Owner approval/Stop can change the phase while clock publication awaits the
            // record lease. Resample activity before admitting work from that newer phase.
            if record.phase != measured_phase {
                continue;
            }
            if budget.remaining() <= record.request.wrap_ms && record.control == Control::None {
                self.mutate(services,id,|record|{record.control=Control::Wrap;record.event("Wrap reserve reached. Further workers are blocked; wrapping checked integration within the original ceiling.")}).await?;
                continue;
            }
            if record.integration.is_none() {
                let thread=services.coordinator.create_from(&record.root.canonical,Create {operation_id:record.integration_operation,title:format!("Integration: {}",record.request.title.chars().take(140).collect::<String>()),vendor:record.request.vendor.clone(),model:record.request.model.clone(),prompt:"Daemon-owned integration lane. No native lead or worker may write this worktree.".into()},Some(&record.origin_head)).await?;
                self.mutate(services,id,|record|{record.integration=Some(thread);record.phase=Phase::Planning;record.event("Daemon integration worktree admitted. Preparing a separate lead planning session.")}).await?;
                continue;
            }
            // Never start a replacement input on resume. A fresh lead gets the durable digest.
            if matches!(record.phase, Phase::Preparing | Phase::Planning)
                && !record.tasks.iter().any(|task| {
                    matches!(task.role, TaskRole::Worker | TaskRole::Repair)
                        && task.phase == TaskPhase::Completed
                })
                && !record.tasks.iter().any(|task| {
                    matches!(task.role, TaskRole::Lead | TaskRole::Review)
                        && matches!(
                            task.phase,
                            TaskPhase::Prepared
                                | TaskPhase::Dispatching
                                | TaskPhase::Running
                                | TaskPhase::Settling
                                | TaskPhase::Completed
                        )
                })
            {
                let role = if record.plan.is_some() {
                    TaskRole::Review
                } else {
                    TaskRole::Lead
                };
                let task = self
                    .task(services, id, role, None, lead_prompt(&record, role)?)
                    .await?;
                self.dispatch(
                    services,
                    id,
                    task,
                    ctx.clone(),
                    generation,
                    cancel.clone(),
                    &budget,
                )
                .await?;
                continue;
            }
            let mut completed = false;
            for task in &record.tasks {
                if task.phase == TaskPhase::Running {
                    match services
                        .native
                        .activity(task.session_id.as_deref().ok_or("Missing native target.")?)
                    {
                        Activity::Idle | Activity::Ended => {
                            self.complete_task(services, id, task).await?;
                            completed = true;
                            break;
                        }
                        Activity::Failed(error) => return Err(error),
                        _ => {}
                    }
                }
            }
            if completed {
                continue;
            }
            if record.control == Control::Wrap {
                budget.clock.measure(Some(true))?;
                self.settle_for_wrap(services, id).await?;
                let run = self.custody(services, &record)?;
                if matches!(
                    run.phase,
                    build_runs::Phase::Active | build_runs::Phase::Waiting
                ) {
                    services
                        .journal
                        .change(
                            run.fence(),
                            Change::Wrap {
                                active_ms: run.clock.active_sample_ms,
                            },
                        )
                        .map_err(err)?;
                }
                if record.phase != Phase::WrappingUp
                    && !matches!(
                        record.phase,
                        Phase::Checking | Phase::ReadyToLand | Phase::Preparing | Phase::Planning
                    )
                {
                    self.mutate(services,id,|record|{record.phase=Phase::WrappingUp;record.event("All native writers settled for wrap. Only committed admitted changes can enter checked integration.")}).await?;
                    continue;
                }
            }
            if let Some(task) = record
                .tasks
                .iter()
                .find(|task| task.phase == TaskPhase::Completed)
            {
                match task.role {
                    TaskRole::Lead => {
                        let thread = task.thread.as_ref().ok_or("Missing lead worktree.")?;
                        let plan: Plan = read_json(&thread.worktree, ".cadre-build-plan.json")?;
                        plan.validate()?;
                        // Publish the stable owner decision only after its active interval is
                        // durably paused; clock checkpoints must not immediately stale approval.
                        self.charge(
                            services,
                            id,
                            &budget,
                            &mut baseline,
                            false,
                            Some(WaitReason::OwnerDecision),
                        )
                        .await?;
                        self.mutate(services,id,|record|{record.plan=Some(plan);find_task(record,task.id)?.phase=TaskPhase::Integrated;record.phase=Phase::AwaitingPlan;record.event("Lead proposed required outcomes and file ownership. Review and approve the plan before any worker starts.")}).await?;
                    }
                    TaskRole::Review => {
                        let review: Review = read_json(
                            &task
                                .thread
                                .as_ref()
                                .ok_or("Missing review worktree.")?
                                .worktree,
                            ".cadre-build-review.json",
                        )?;
                        review.validate(record.plan.as_ref().ok_or("No approved plan.")?)?;
                        let head =
                            git::head(&record.integration.as_ref().unwrap().worktree).await?;
                        if task.thread.as_ref().unwrap().base != head {
                            return Err("Integration changed during lead review; its result was not accepted.".into());
                        }
                        if !record.plan_accepted {
                            self.charge(
                                services,
                                id,
                                &budget,
                                &mut baseline,
                                false,
                                Some(WaitReason::OwnerDecision),
                            )
                            .await?;
                        }
                        self.mutate(services,id,|record|{record.review=Some(review);record.reviewed_commit=Some(head);find_task(record,task.id)?.phase=TaskPhase::Integrated;record.phase=if !record.plan_accepted{Phase::AwaitingPlan}else if record.control==Control::Wrap{Phase::WrappingUp}else{Phase::Working};record.event("Observed settled lead review retained for this exact integration revision. Command evidence remains separate.")}).await?;
                    }
                    TaskRole::Worker | TaskRole::Repair => {
                        self.integrate(
                            services,
                            &record,
                            task,
                            ctx.as_ref(),
                            generation,
                            cancel.clone(),
                        )
                        .await?
                    }
                }
                continue;
            }
            if record.phase == Phase::AwaitingPlan || approval_only {
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
            if record.phase == Phase::Waiting {
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
            if record.plan_accepted && record.control == Control::None && record.may_start_worker()
            {
                let plan = record.plan.as_ref().unwrap();
                // Required initial parts are dispatched once; clean resumed work uses a new lead
                // repair request and a new task receipt, never a prior input/session identity.
                let initial = plan.parts.iter().find(|part| {
                    record.review.is_none() && {
                        !record
                            .tasks
                            .iter()
                            .any(|task| task.part.as_ref().is_some_and(|owned| owned.id == part.id))
                    }
                });
                let repair = record.review.as_ref().and_then(|review| {
                    review.repairs.iter().find(|repair| {
                        !record.tasks.iter().any(|task| {
                            task.role == TaskRole::Repair
                                && task.review_base == record.reviewed_commit
                                && task
                                    .part
                                    .as_ref()
                                    .is_some_and(|part| part.id == repair.part_id)
                        })
                    })
                });
                if let Some((role, part, prompt)) = initial
                    .map(|part| (TaskRole::Worker, part.clone(), part.prompt.clone()))
                    .or_else(|| {
                        repair.and_then(|repair| {
                            plan.parts
                                .iter()
                                .find(|part| part.id == repair.part_id)
                                .map(|part| (TaskRole::Repair, part.clone(), repair.prompt.clone()))
                        })
                    })
                {
                    if budget.remaining() <= record.request.wrap_ms {
                        continue;
                    }
                    let task = self
                        .task(
                            services,
                            id,
                            role,
                            Some(part.clone()),
                            worker_prompt(&record, &part, &prompt),
                        )
                        .await?;
                    self.dispatch(
                        services,
                        id,
                        task,
                        ctx.clone(),
                        generation,
                        cancel.clone(),
                        &budget,
                    )
                    .await?;
                    continue;
                }
            }
            if record.tasks.iter().any(|task| {
                matches!(
                    task.phase,
                    TaskPhase::Running | TaskPhase::Dispatching | TaskPhase::Settling
                )
            }) {
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
            let head = git::head(&record.integration.as_ref().unwrap().worktree).await?;
            if !record.exact_checks_passed(&head)
                && !record.request.checks.iter().all(|check| {
                    record
                        .evidence
                        .iter()
                        .any(|evidence| evidence.commit == head && evidence.check_id == check.id)
                })
            {
                self.check_bundle(
                    services,
                    &record,
                    &head,
                    ctx.as_ref(),
                    generation,
                    &budget,
                    cancel.clone(),
                )
                .await?;
                continue;
            }
            if record.control != Control::Wrap && record.reviewed_commit.as_deref() != Some(&head) {
                let task = self
                    .task(
                        services,
                        id,
                        TaskRole::Review,
                        None,
                        lead_prompt(&record, TaskRole::Review)?,
                    )
                    .await?;
                self.dispatch(
                    services,
                    id,
                    task,
                    ctx.clone(),
                    generation,
                    cancel.clone(),
                    &budget,
                )
                .await?;
                continue;
            }
            let complete = required_integrated(&record)
                && record.exact_checks_passed(&head)
                && record.reviewed_commit.as_deref() == Some(&head)
                && record.review.as_ref().is_some_and(|review| review.complete);
            if record.exact_checks_passed(&head) && (complete || record.control == Control::Wrap) {
                if record.request.mode == Mode::Duration && record.control != Control::Wrap {
                    // Accepted duration means stay available until the work budget expires. Rest
                    // consumes the remaining duration but creates no artificial model turns.
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
                self.mutate(services,id,|record|{if record.control==Control::Stop{return Ok(());}record.phase=Phase::ReadyToLand;record.event(if complete{"All required parts integrated; settled lead review and all configured checks passed on this exact revision. Ready for guarded landing."}else{"Wrap retained a passing partial integration. Required outcomes remain incomplete; guarded landing may preserve this checked partial work."})}).await?;
                let ready = services.store.read(id)?;
                if cancel.load(Ordering::SeqCst) || ready.control == Control::Stop {
                    continue;
                }
                // Preparing a nested snapshot permits isolated work only. Its first original
                // conversion always waits for an explicit owner-confirmed run.land call.
                if record.request.automatic_landing
                    && record.landing_repairs.is_empty()
                    && !services
                        .coordinator
                        .nested()
                        .pending(&record.root.canonical)?
                {
                    if let Err(error) = self
                        .land(services, &ready, ctx.as_ref(), generation, false)
                        .await
                    {
                        let current = services.store.read(id)?;
                        if current.intent.is_none()
                            && (cancel.load(Ordering::SeqCst) || current.control == Control::Stop)
                        {
                            continue;
                        }
                        return Err(error);
                    }
                } else {
                    if services
                        .coordinator
                        .nested()
                        .pending(&record.root.canonical)?
                    {
                        self.mutate(services, id, |record| record.event("Owner approval is required for the first nested landing. Original files and .git metadata remain intact; explicit landing will preserve .git.cadre-backup and track the nested files in the parent.")).await?;
                    }
                    self.charge(services, id, &budget, &mut baseline, false, None)
                        .await?;
                    // All attributed writers are settled. Persist a clean pause before the
                    // scheduler retires, including when custody is still WrappingUp.
                    let run = self.custody(services, &services.store.read(id)?)?;
                    services
                        .journal
                        .change(
                            run.fence(),
                            Change::Pause {
                                active_ms: run.clock.active_sample_ms,
                            },
                        )
                        .map_err(err)?;
                }
                return Ok(());
            }
            if record
                .review
                .as_ref()
                .is_some_and(|review| !review.repairs.is_empty())
                && record.may_start_worker()
            {
                continue;
            }
            if record.control == Control::Wrap {
                self.mutate(services, id, |record| record.event("Wrap cannot establish passing checks or required outcomes. Settling into a clean pause with retained evidence; no check was replayed.")).await?;
                cancel.store(true, Ordering::SeqCst);
                continue;
            }
            self.mutate(services,id,|record|{record.phase=Phase::Waiting;record.event("Checked integration or required outcomes remain incomplete. Work is retained; Stop pauses cleanly, Resume then asks a fresh lead to review the durable digest.")}).await?;
        }
    }
    async fn charge(
        &self,
        services: &Services,
        id: Uuid,
        budget: &Budget,
        baseline: &mut u64,
        active: bool,
        wait_reason: Option<WaitReason>,
    ) -> Result<()> {
        let measured = budget.clock.measure(Some(active))?;
        let _serial = self.0.serial.lock().await;
        let mut record = services.store.read(id)?;
        let run = self.custody(services, &record)?;
        if matches!(
            run.phase,
            build_runs::Phase::Reserved
                | build_runs::Phase::Closed
                | build_runs::Phase::RecoveryRequired
        ) {
            return Ok(());
        }
        let sample = measured.saturating_sub(*baseline);
        let run = if active && run.phase == build_runs::Phase::Waiting {
            let next = services
                .journal
                .change(run.fence(), Change::Resume)
                .map_err(err)?;
            *baseline = measured;
            next
        } else if !active && run.phase == build_runs::Phase::Active {
            services
                .journal
                .change(
                    run.fence(),
                    Change::Wait {
                        active_ms: sample,
                        reason: wait_reason.unwrap_or(match record.phase {
                            Phase::AwaitingPlan | Phase::ReadyToLand => WaitReason::OwnerDecision,
                            Phase::Waiting | Phase::Conflict => WaitReason::BuildRepair,
                            _ => WaitReason::Approval,
                        }),
                    },
                )
                .map_err(err)?
        } else if matches!(
            run.phase,
            build_runs::Phase::Active | build_runs::Phase::WrappingUp
        ) && sample != run.clock.active_sample_ms
        {
            services
                .journal
                .change(run.fence(), Change::Checkpoint { active_ms: sample })
                .map_err(err)?
        } else {
            run
        };
        if record.worked_ms != run.clock.worked_ms {
            let revision = record.revision;
            record.worked_ms = run.clock.worked_ms;
            record.event("Active union clock checkpointed.")?;
            services.store.save(&record, Some(revision))?;
        }
        Ok(())
    }
}
pub(super) fn required_integrated(record: &Record) -> bool {
    record.plan.as_ref().is_some_and(|plan| {
        plan.parts.iter().all(|part| {
            record.tasks.iter().any(|task| {
                task.part.as_ref().is_some_and(|owned| owned.id == part.id)
                    && task.phase == TaskPhase::Integrated
            })
        })
    })
}
fn find_task(record: &mut Record, id: Uuid) -> Result<&mut Task> {
    record
        .tasks
        .iter_mut()
        .find(|task| task.id == id)
        .ok_or("Task unavailable.".into())
}
fn read_json<T: serde::de::DeserializeOwned>(root: &Path, name: &str) -> Result<T> {
    #[cfg(unix)]
    {
        use std::io::Read as _;
        use std::os::unix::fs::OpenOptionsExt as _;
        let mut options = std::fs::OpenOptions::new();
        options
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        let file = options.open(root.join(name)).map_err(err)?;
        let metadata = file.metadata().map_err(err)?;
        if !metadata.is_file() || metadata.len() > 128_000 {
            return Err("Lead response must be one bounded regular JSON file.".into());
        }
        let mut bytes = vec![];
        file.take(128_001).read_to_end(&mut bytes).map_err(err)?;
        if bytes.len() > 128_000 {
            return Err("Lead response exceeded its JSON bound.".into());
        }
        serde_json::from_slice(&bytes).map_err(err)
    }
    #[cfg(windows)]
    {
        let bytes = cadre_daemon_support::win_fs::read_bounded(root, Path::new(name), 128_000)
            .map_err(err)?;
        serde_json::from_slice(&bytes).map_err(err)
    }
}
fn lead_prompt(record: &Record, role: TaskRole) -> Result<String> {
    let checks = record.request.checks.iter().map(|check| {
        let latest=record.evidence.iter().rev().find(|evidence| evidence.check_id==check.id);
        serde_json::json!({"id":check.id,"latest":latest.map(|evidence|serde_json::json!({"commit":evidence.commit,"passed":evidence.passed(),"exit":evidence.exit_code,"timedOut":evidence.timed_out,"unchanged":evidence.unchanged,"outputSha256":evidence.output_sha256}))})
    }).collect::<Vec<_>>();
    let digest=serde_json::to_string(&serde_json::json!({"run":record.id,"ownerRequest":record.request.prompt,"workedMs":record.worked_ms,"totalMs":record.request.total_ms,"approvedPlan":record.plan,"tasks":record.tasks.iter().map(|task|serde_json::json!({"id":task.id,"role":task.role,"part":task.part.as_ref().map(|part|&part.id),"phase":task.phase})).collect::<Vec<_>>(),"checks":checks,"firstPassing":record.first_passing,"latestPassing":record.latest_passing,"integration":record.integration.as_ref().map(|thread|serde_json::json!({"worktree":thread.worktree,"acceptedBase":thread.base}))})).map_err(err)?;
    let instruction = if role == TaskRole::Lead {
        "You are the build lead. Plan only; do not modify game files or spawn workers yourself. Write .cadre-build-plan.json as {summary:string,outcomes:string[],parts:[{id:string,title:string,prompt:string,owns:string[],outcomes:string[]}]}. Use 1–16 required outcomes and parts, and at most 16 KiB for the entire JSON plan. Each required outcome needs a part. owns must be disjoint relative ASCII exact file names or directories ending '/', without traversal, .git, or patterns. The owner will review this plan before worker dispatch. All workers must commit their work. Do not claim configured checks, gameplay, visual judge scores or landing occurred."
    } else {
        "You are a fresh build lead reviewing the durable digest and this exact integration revision. Do not modify or commit game files, run checks, or spawn workers. Write .cadre-build-review.json as {complete:boolean,summary:string,repairs:[{partId:string,prompt:string}]}. Inspect every approved required outcome. Repairs may use only the named part's existing ownership seams; never expand them. Request repairs for unfinished parts or defects with concrete evidence. complete may be true only when every required outcome is implemented and no repairs remain. Configured daemon check results are evidence of those commands only; gameplay/visual judge scores remain unmeasured. Prior stopped inputs will not be replayed."
    };
    let prompt = format!("{instruction}\n\nDurable build digest:\n{digest}");
    if prompt.len() > 64_000 {
        return Err("Durable lead digest reached its native input bound; inspect retained evidence instead of truncating required outcomes.".into());
    }
    Ok(prompt)
}
fn worker_prompt(record: &Record, part: &Part, prompt: &str) -> String {
    format!("You are an attributed build worker in a separate retained Git worktree. Owner request: {}\nRequired part: {}\nRequired outcomes: {:?}\nOwned paths: {:?}\nTask: {}\nImplement only these owned exact files/directories. Never edit outside them, spawn other workers, merge/land into the original project, rewrite history or claim daemon check/visual/gameplay results. Commit every change before becoming idle. Uncommitted/untracked files, nested repositories, renamed-from paths outside ownership or scope escapes will be held and cannot integrate.\nRun: {}",record.request.prompt,part.title,part.outcomes,part.owns,prompt,record.id)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn worker_admission_refreshes_time_after_slow_preparation_and_keeps_wrap_for_lead() {
        let budget = Budget::new(0, 400, 350, Arc::new(AtomicBool::new(false))).unwrap();
        let worker = budget.admission(true);
        let lead = budget.admission(false);
        assert!(worker().unwrap());
        tokio::time::sleep(Duration::from_millis(70)).await;
        assert!(!worker().unwrap());
        assert!(lead().unwrap());
        budget.clock.uncertain.store(true, Ordering::SeqCst);
        assert!(lead().unwrap_err().contains("uncertain"));
    }
}
