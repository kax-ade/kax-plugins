//! Local owner admission. An accepted unattended run survives its initiating UI connection.
use super::{
    model::*,
    native::{ManagerNative, Native},
    store::Store,
};
use crate::asset_studio::{StudioAuthorizer, StudioError, StudioResult};
use crate::build_runs::RunStore;
use crate::coordinator::{self, Coordinator};
use cadre_fs::{is_relay_connection, requester_of, FsAccess, ReplyContext};
use cadre_protocol::generated::{PluginCall, Role};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc, Mutex,
};
use uuid::Uuid;

pub const PLUGIN_ID: &str = "cadre.game-build";
const METHODS: &[&str] = &[
    "run.list",
    "run.read",
    "run.report",
    "run.start",
    "run.approve",
    "run.stop",
    "run.resume",
    "run.wrap",
    "run.land",
    "run.repair",
    "run.acceptRepair",
    "run.observeLanding",
    "run.resolve",
    "run.recover",
    "run.abandon",
    "proof.read",
    "proof.frame",
    "proof.play",
    "judge.quote",
    "judge.start",
    "judge.cancel",
];
#[cfg(test)]
type ClockBoundary = (Phase, Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);
#[cfg(all(test, any(target_os = "macos", windows)))]
type JudgeBoundary = (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);
#[derive(Clone)]
pub struct Router(pub(super) Arc<Inner>);
pub(super) struct Inner {
    pub authorizer: StudioAuthorizer,
    pub manager: crate::SessionHub,
    pub authority: PathBuf,
    pub runtime: Uuid,
    pub enabled: AtomicBool,
    pub generation: AtomicU64,
    pub services: Mutex<Option<Arc<Services>>>,
    pub serial: tokio::sync::Mutex<()>,
    pub admissions: tokio::sync::RwLock<()>,
    pub funding_dispatch: Mutex<()>,
    pub actors: Mutex<HashMap<Uuid, Arc<AtomicBool>>>,
    #[cfg(any(target_os = "macos", windows))]
    pub proofs: Option<super::proofs::Proofs>,
    #[cfg(test)]
    pub clock_boundary: Mutex<Option<ClockBoundary>>,
    #[cfg(test)]
    pub landing_clock: Mutex<Option<std::time::Duration>>,
    #[cfg(all(test, any(target_os = "macos", windows)))]
    pub judge_boundary: Mutex<Option<JudgeBoundary>>,
}
pub(super) struct Services {
    pub store: Store,
    pub journal: RunStore,
    pub coordinator: Coordinator,
    pub native: Arc<dyn Native>,
}
impl Router {
    pub fn new(
        authorizer: StudioAuthorizer,
        manager: impl Into<crate::SessionHub>,
        authority: PathBuf,
    ) -> Self {
        Self(Arc::new(Inner {
            authorizer,
            manager: manager.into(),
            authority,
            runtime: Uuid::new_v4(),
            enabled: AtomicBool::new(false),
            generation: AtomicU64::new(0),
            services: Mutex::new(None),
            serial: tokio::sync::Mutex::new(()),
            admissions: tokio::sync::RwLock::new(()),
            funding_dispatch: Mutex::new(()),
            actors: Mutex::new(HashMap::new()),
            #[cfg(any(target_os = "macos", windows))]
            proofs: None,
            #[cfg(test)]
            clock_boundary: Mutex::new(None),
            #[cfg(test)]
            landing_clock: Mutex::new(None),
            #[cfg(all(test, any(target_os = "macos", windows)))]
            judge_boundary: Mutex::new(None),
        }))
    }
    pub(super) fn services(&self) -> Result<Arc<Services>> {
        let mut services = self.0.services.lock().unwrap();
        if let Some(value) = services.as_ref() {
            return Ok(value.clone());
        }
        let value = Arc::new(Services {
            store: Store::open(&self.0.authority.join("build-execution"))?,
            journal: RunStore::open(self.0.authority.join("build-custody"), self.0.runtime)
                .map_err(err)?,
            coordinator: Coordinator::with_native(
                coordinator::Store::open(
                    &self.0.authority.join("build-worktrees"),
                    self.0.runtime,
                )?,
                self.0.manager.clone(),
            ),
            native: Arc::new(ManagerNative::new(self.0.manager.clone())),
        });
        // Exclusive scheduler authority proves the old scheduler is gone, never its children.
        for mut record in value.store.list()? {
            let interrupted_judge = record.judgments.iter_mut().map(|judge| {
                if judge.runtime != self.0.runtime && judge.state == super::judge::State::Running {
                    judge.state = super::judge::State::Uncertain;
                    judge.error = Some("Daemon interrupted during the provider turn; no input was replayed and process exit is unproven.".into());
                    true
                } else { false }
            }).filter(|changed| *changed).count() > 0;
            if interrupted_judge {
                let revision = record.revision;
                record.event(
                    "Interrupted vision appraisal retained as uncertain; no input was replayed.",
                )?;
                value.store.save(&record, Some(revision))?;
            }
            if record.runtime != self.0.runtime && record.phase != Phase::Closed {
                let revision = record.revision;
                value
                    .journal
                    .recover_interrupted(record.runtime)
                    .map_err(err)?;
                let custody = self.custody(&value, &record)?;
                if custody.phase == crate::build_runs::Phase::Closed {
                    if let Some(intent) = record
                        .intent
                        .as_ref()
                        .filter(|intent| intent.kind == IntentKind::Land)
                    {
                        let project = value.coordinator.store.lock(&record.root.canonical)?;
                        let applied = project
                            .project
                            .as_ref()
                            .and_then(|project| {
                                project.threads.iter().find(|thread| {
                                    record
                                        .integration
                                        .as_ref()
                                        .is_some_and(|integration| integration.id == thread.id)
                                        && thread.landing.as_ref().is_some_and(|landing| {
                                            landing.applied
                                                && landing.source == intent.source
                                                && landing.destination == intent.before
                                                && landing.destination_branch == intent.branch
                                        })
                                })
                            })
                            .cloned();
                        if let Some(thread) = applied {
                            record.landed = Some(intent.source.clone());
                            record.integration = Some(thread);
                            record.intent = None;
                        } else if custody.outcome != Some(crate::build_runs::Outcome::Abandoned) {
                            return Err("Closed build landing receipt is unavailable; its intent and custody facts were retained for inspection.".into());
                        }
                    }
                    record.phase = Phase::Closed;
                    record.worked_ms = custody.clock.worked_ms;
                } else if record.phase == Phase::ReadyToLand
                    && custody.phase == crate::build_runs::Phase::Paused
                {
                    // Ready-to-land is a settled owner decision. Reconciliation adopts its
                    // known pause before a fresh review; no Git/native input is replayed.
                    record.phase = Phase::Paused;
                } else if !matches!(record.phase, Phase::Paused | Phase::Conflict)
                    || custody.phase != crate::build_runs::Phase::Paused
                {
                    record.phase = Phase::RecoveryRequired;
                }
                record.event("Interrupted runtime retained. Reconcile every attributed process before recovery; no input was replayed.")?;
                value.store.save(&record, Some(revision))?;
            }
        }
        *services = Some(value.clone());
        Ok(value)
    }
    pub(super) async fn guard(
        &self,
        record: &Record,
        ctx: &dyn ReplyContext,
        generation: u64,
    ) -> Result<()> {
        self.guard_identity(record, ctx, generation).await?;
        self.services()?
            .coordinator
            .nested()
            .owner(&record.root.canonical, &record.owner)
    }
    // Stop/wrap reduce work and must remain available while nested landing holds its
    // exclusive authority lock. Identity, project and local-owner checks still apply.
    async fn guard_identity(
        &self,
        record: &Record,
        ctx: &dyn ReplyContext,
        generation: u64,
    ) -> Result<()> {
        if !self.0.enabled.load(Ordering::SeqCst)
            || self.0.generation.load(Ordering::SeqCst) != generation
        {
            return Err("Game Build was disabled; execution admissions are stopped.".into());
        }
        if is_relay_connection(ctx.connection_id())
            || self.0.authorizer.role_of(&requester_of(ctx)) != Some(Role::Owner)
            || ctx
                .identity()
                .is_none_or(|identity| identity.user_id != record.owner)
        {
            return Err("Coordinated builds require the same local machine owner.".into());
        }
        record.root.check()?;
        record.repository.check()?;
        if coordinator::git::repository(&record.root.canonical).await? != record.repository {
            return Err("The project repository changed; work was retained.".into());
        }
        self.0
            .authorizer
            .resolve_retained_root(&record.root.canonical, &requester_of(ctx), FsAccess::Write)
            .await
            .map_err(|error| error.message)?;
        Ok(())
    }
    async fn answer(
        &self,
        call: &PluginCall,
        ctx: Arc<dyn ReplyContext>,
        generation: u64,
    ) -> StudioResult<Value> {
        if call.plugin_id != PLUGIN_ID
            || !matches!(
                call.contribution_id.as_str(),
                "cadre.game-build.execution-editor" | "cadre.game-build.execution-service"
            )
            || !METHODS.contains(&call.method.as_str())
        {
            return Err(failure("Unknown build execution operation."));
        }
        if !matches!(
            call.method.as_str(),
            "run.list" | "run.read" | "run.report" | "proof.read" | "proof.frame" | "proof.play"
        ) && call.contribution_id != "cadre.game-build.execution-editor"
        {
            return Err(failure("Open Run Game Build and accept this decision in the owner's interface. Model-facing service tools cannot accept settings, plans or execution controls."));
        }
        if is_relay_connection(ctx.connection_id())
            || self.0.authorizer.role_of(&requester_of(ctx.as_ref())) != Some(Role::Owner)
        {
            return Err(failure(
                "Build execution requires this machine's local owner.",
            ));
        }
        let workspace = self
            .0
            .authorizer
            .resolve_context(
                &call.context,
                &requester_of(ctx.as_ref()),
                if matches!(
                    call.method.as_str(),
                    "run.list"
                        | "run.read"
                        | "run.report"
                        | "proof.read"
                        | "proof.frame"
                        | "proof.play"
                ) {
                    FsAccess::Read
                } else {
                    FsAccess::Write
                },
            )
            .await?;
        let root = std::fs::canonicalize(&workspace.root).map_err(|e| failure(&err(e)))?;
        let owner = ctx
            .identity()
            .map(|identity| identity.user_id.clone())
            .ok_or_else(|| failure("Reconnect with a local identity."))?;
        if !self.0.enabled.load(Ordering::SeqCst)
            || self.0.generation.load(Ordering::SeqCst) != generation
        {
            return Err(failure("Game Build was disabled. Refresh before acting."));
        }
        let params = call.params.clone().unwrap_or_else(|| json!({}));
        let services = self.services().map_err(|e| failure(&e))?;
        if call.method == "run.list" {
            let _serial = self.0.serial.lock().await;
            return serde_json::to_value(services.store.list().map_err(|e|failure(&e))?.into_iter().filter(|record|record.root.canonical==root && record.owner==owner).map(|record|json!({"id":record.id,"title":record.request.title,"revision":record.revision,"phase":record.phase,"message":record.message,"workedMs":record.worked_ms,"totalMs":record.request.total_ms})).collect::<Vec<_>>()).map_err(|e|failure(&err(e)));
        }
        if call.method == "run.start" {
            let request: Request = serde_json::from_value(params).map_err(|e| failure(&err(e)))?;
            request.validate().map_err(|e| failure(&e))?;
            let conversation = call
                .context
                .session_id
                .clone()
                .unwrap_or_else(|| format!("build:{}", request.operation_id));
            let result = self
                .start(
                    &services,
                    &root,
                    &owner,
                    &call.context.machine_id,
                    &conversation,
                    request,
                    ctx,
                    generation,
                )
                .await
                .map_err(|e| failure(&e))?;
            return serde_json::to_value(result).map_err(|e| failure(&err(e)));
        }
        let id = uuid(&params, "id").map_err(|e| failure(&e))?;
        if call.method == "run.report" {
            return self
                .report(
                    &services,
                    id,
                    &root,
                    &owner,
                    &call.context.machine_id,
                    generation,
                )
                .map_err(|e| failure(&e));
        }
        let record = services.store.read(id).map_err(|e| failure(&e))?;
        if record.root.canonical != root
            || record.owner != owner
            || record.machine_id != call.context.machine_id
        {
            return Err(failure("This run belongs to another project or owner."));
        }
        if call.method == "run.read" {
            return serde_json::to_value(record).map_err(|e| failure(&err(e)));
        }
        if call.method.starts_with("proof.") || call.method.starts_with("judge.") {
            #[cfg(any(target_os = "macos", windows))]
            return self
                .proof_action(&services, record, call, &params, ctx, generation)
                .await
                .map_err(|e| failure(&e));
            #[cfg(not(any(target_os = "macos", windows)))]
            return Err(failure(
                "Native capture and vision judging require the local macOS or Windows daemon.",
            ));
        }
        let revision = params["revision"]
            .as_u64()
            .ok_or_else(|| failure("Refresh the run before acting."))?;
        if matches!(call.method.as_str(), "run.stop" | "run.wrap") {
            self.guard_identity(&record, ctx.as_ref(), generation).await
        } else {
            self.guard(&record, ctx.as_ref(), generation).await
        }
        .map_err(|e| failure(&e))?;
        // Cancellation becomes visible before waiting for another durable action to settle.
        if call.method == "run.stop" {
            if let Some(cancel) = self.0.actors.lock().unwrap().get(&id) {
                cancel.store(true, Ordering::SeqCst);
            }
        }
        let result = self
            .control(
                &services,
                record,
                revision,
                &call.method,
                &params,
                ctx,
                generation,
            )
            .await
            .map_err(|e| failure(&e))?;
        serde_json::to_value(result).map_err(|e| failure(&err(e)))
    }
}
impl crate::plugins::ServicePlugin for Router {
    fn generation(&self) -> u64 {
        self.0.generation.load(Ordering::SeqCst)
    }
    fn set_enabled(&self, enabled: bool) {
        let _dispatch = self.0.funding_dispatch.lock().unwrap();
        if self.0.enabled.swap(enabled, Ordering::SeqCst) != enabled {
            self.0.generation.fetch_add(1, Ordering::SeqCst);
        }
        if !enabled {
            #[cfg(any(target_os = "macos", windows))]
            if let Some(proofs) = &self.0.proofs {
                proofs.stop();
            }
            for cancel in self.0.actors.lock().unwrap().values() {
                cancel.store(true, Ordering::SeqCst);
            }
        }
    }
    fn on_disconnect(&self, _connection: &str) {} // Explicit unattended acceptance survives UI detach.
    fn writes(&self, method: &str) -> Option<bool> {
        METHODS.contains(&method).then_some(!matches!(
            method,
            "run.list" | "run.read" | "run.report" | "proof.read" | "proof.frame" | "proof.play"
        ))
    }
    fn handle_authorized(
        &self,
        call: PluginCall,
        ctx: Arc<dyn ReplyContext>,
        generation: u64,
    ) -> futures::future::BoxFuture<'static, ()> {
        let router = self.clone();
        Box::pin(async move {
            let task = tokio::spawn(async move {
                let result = router.answer(&call, ctx.clone(), generation).await;
                crate::asset_studio::router::reply(ctx.as_ref(), &call, result);
            });
            let _ = task.await;
        })
    }
    fn refuse(&self, ctx: &dyn ReplyContext, call: &PluginCall, message: &str) {
        crate::asset_studio::router::reply_unroutable(ctx, call, message);
    }
}
pub(super) fn failure(message: &str) -> StudioError {
    StudioError::new("BUILD_EXECUTION_FAILED", message)
}
pub(super) fn err(error: impl std::fmt::Display) -> String {
    error.to_string()
}
pub(super) fn uuid(value: &Value, key: &str) -> Result<Uuid> {
    value[key]
        .as_str()
        .and_then(|value| Uuid::parse_str(value).ok())
        .filter(|id| !id.is_nil())
        .ok_or_else(|| format!("Invalid {key}."))
}

#[cfg(test)]
pub(crate) mod tests;
