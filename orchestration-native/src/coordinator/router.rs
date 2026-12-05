//! Local-owner service. Durable journal custody precedes every Git mutation or native dispatch.
use super::*;
use crate::asset_studio::{StudioAuthorizer, StudioError, StudioResult};
use crate::build_runs::{self, Admission, Change, Limits, Outcome, Run, RunStore, SessionRole};
use cadre_fs::{is_relay_connection, requester_of, FsAccess, ReplyContext};
use cadre_protocol::generated::{
    ClientCommand, PluginCall, Role, SessionInput, SessionSpawn, Viewer,
};
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc, Mutex,
};

pub const PLUGIN_ID: &str = "cadre.project-coordinator";
const METHODS: &[&str] = &[
    "thread.list",
    "thread.create",
    "thread.dispatch",
    "thread.checkpoint",
    "thread.turn",
    "thread.note",
    "thread.resolve",
    "thread.reopen",
    "thread.delete",
    "thread.preview",
    "thread.land",
    "thread.repair",
    "thread.adopt",
    "thread.reconcile",
    "nested.inspect",
    "nested.review",
    "nested.accept",
    "nested.reconcile",
];
#[derive(Clone)]
pub struct Router(Arc<Inner>);
struct Inner {
    authorizer: StudioAuthorizer,
    manager: crate::SessionHub,
    authority: PathBuf,
    runtime: Uuid,
    enabled: AtomicBool,
    generation: AtomicU64,
    services: Mutex<Option<Arc<Services>>>,
    serial: tokio::sync::Mutex<()>,
    pending: Mutex<std::collections::HashMap<Uuid, (String, Arc<AtomicBool>)>>,
}
struct Services {
    engine: Coordinator,
    journal: RunStore,
}
struct Pending {
    inner: Arc<Inner>,
    id: Uuid,
    cancelled: Arc<AtomicBool>,
}
impl Pending {
    fn new(inner: Arc<Inner>, connection: &str) -> Self {
        let id = Uuid::new_v4();
        let cancelled = Arc::new(AtomicBool::new(false));
        inner
            .pending
            .lock()
            .unwrap()
            .insert(id, (connection.into(), cancelled.clone()));
        Self {
            inner,
            id,
            cancelled,
        }
    }
    fn check(&self) -> StudioResult<()> {
        if self.cancelled.load(Ordering::SeqCst) {
            Err(StudioError::new(
                "CONNECTION_CLOSED",
                "The connection closed before this operation was admitted.",
            ))
        } else {
            Ok(())
        }
    }
}
impl Drop for Pending {
    fn drop(&mut self) {
        self.inner.pending.lock().unwrap().remove(&self.id);
    }
}
impl Router {
    pub fn new(
        authorizer: StudioAuthorizer,
        manager: impl Into<crate::SessionHub>,
        config_dir: PathBuf,
    ) -> Self {
        Self(Arc::new(Inner {
            authorizer,
            manager: manager.into(),
            authority: config_dir,
            runtime: Uuid::new_v4(),
            enabled: AtomicBool::new(false),
            generation: AtomicU64::new(0),
            services: Mutex::new(None),
            serial: tokio::sync::Mutex::new(()),
            pending: Mutex::new(std::collections::HashMap::new()),
        }))
    }
    fn admitted(&self, generation: u64, pending: &Pending) -> StudioResult<()> {
        pending.check()?;
        if !self.0.enabled.load(Ordering::SeqCst)
            || self.0.generation.load(Ordering::SeqCst) != generation
        {
            return Err(StudioError::new(
                "PLUGIN_DISABLED",
                "Project Coordinator was disabled. Refresh before acting.",
            ));
        }
        Ok(())
    }
    fn services(&self) -> Result<Arc<Services>> {
        let mut services = self.0.services.lock().unwrap();
        if let Some(value) = services.as_ref() {
            return Ok(value.clone());
        }
        let value = Arc::new(Services {
            engine: Coordinator::with_native(
                Store::open(
                    &self.0.authority.join("project-coordinator"),
                    self.0.runtime,
                )?,
                self.0.manager.clone(),
            ),
            journal: RunStore::open(self.0.authority.join("build-custody"), self.0.runtime)
                .map_err(message)?,
        });
        *services = Some(value.clone());
        Ok(value)
    }
    async fn answer(
        &self,
        call: &PluginCall,
        ctx: Arc<dyn ReplyContext>,
        generation: u64,
        pending: Pending,
    ) -> StudioResult<Value> {
        self.admitted(generation, &pending)?;
        if is_relay_connection(ctx.connection_id())
            || self.0.authorizer.role_of(&requester_of(ctx.as_ref())) != Some(Role::Owner)
        {
            return Err(StudioError::denied(
                "local-owner-required",
                "Project Coordinator requires this machine's local owner.",
            ));
        }
        if call.plugin_id != PLUGIN_ID
            || !matches!(
                call.contribution_id.as_str(),
                "cadre.project-coordinator.editor" | "cadre.project-coordinator.service"
            )
            || !METHODS.contains(&call.method.as_str())
        {
            return Err(StudioError::new(
                "UNKNOWN_METHOD",
                "Unknown coordinator operation.",
            ));
        }
        let explicit_nested = call.contribution_id == "cadre.project-coordinator.editor";
        if matches!(call.method.as_str(), "nested.accept" | "nested.reconcile") && !explicit_nested
        {
            return Err(StudioError::denied("owner-interface-required", "Open Project Coordinator and confirm this exact nested snapshot or recovery decision in the owner's interface. Model-facing tools cannot grant nested consent or reconcile landing."));
        }
        let params = call.params.clone().unwrap_or_else(|| json!({}));
        if !params.is_object() {
            return Err(error("Coordinator parameters must be an object."));
        }
        let workspace = self
            .0
            .authorizer
            .resolve_context(
                &call.context,
                &requester_of(ctx.as_ref()),
                if matches!(call.method.as_str(), "thread.list" | "nested.inspect") {
                    FsAccess::Read
                } else {
                    FsAccess::Write
                },
            )
            .await?;
        let mut root = std::fs::canonicalize(&workspace.root).map_err(|e| error(&message(e)))?;
        let _serial = self.0.serial.lock().await;
        self.admitted(generation, &pending)?;
        let services = self.services().map_err(|e| error(&e))?;
        if services.engine.store.is_managed_path(&root) {
            root = services
                .engine
                .store
                .original_root(&root)
                .map_err(|e| error(&e))?;
            self.0
                .authorizer
                .resolve_retained_root(
                    &root,
                    &requester_of(ctx.as_ref()),
                    if matches!(call.method.as_str(), "thread.list" | "nested.inspect") {
                        FsAccess::Read
                    } else {
                        FsAccess::Write
                    },
                )
                .await?;
        }
        let engine = &services.engine;
        if call.method == "nested.inspect" {
            return serde_json::to_value(
                engine
                    .nested()
                    .inspect(&root)
                    .await
                    .map_err(|e| error(&e))?,
            )
            .map_err(|e| error(&message(e)));
        }
        if call.method == "thread.list" {
            return serde_json::to_value(engine.list(&root).await.map_err(|e| error(&e))?)
                .map_err(|e| error(&message(e)));
        }
        let owner = ctx
            .identity()
            .map(|who| who.user_id.clone())
            .ok_or_else(|| error("Reconnect with your local identity before coordinating work."))?;
        let conversation = call.context.session_id.clone().unwrap_or_else(|| {
            format!(
                "coordinator:{}",
                Sha256::digest(root.as_os_str().as_encoded_bytes())
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect::<String>()
            )
        });
        engine
            .nested()
            .owner(&root, &owner)
            .map_err(|e| error(&e))?;
        if call.method.starts_with("nested.") {
            let _original = self
                .0
                .manager
                .exclusive_worktree(&root)
                .await
                .map_err(|e| error(&e))?;
            let requester = requester_of(ctx.as_ref());
            let admitted = || -> Result<()> {
                self.admitted(generation, &pending).map_err(|e| e.message)?;
                if self.0.authorizer.role_of(&requester) != Some(Role::Owner) {
                    return Err(
                        "The local owner authorization changed before nested admission.".into(),
                    );
                }
                Ok(())
            };
            let authority = engine.nested();
            let result: Result<Value> = async {
                if call.method == "nested.reconcile" {
                    #[derive(Deserialize)]
                    #[serde(rename_all="camelCase", deny_unknown_fields)]
                    struct Reconcile { id: Uuid, outcome: String, confirmation: String }
                    let request: Reconcile = decode(&params)?;
                    if request.confirmation != "I inspected this nested landing and stopped every project worker" {
                        return Err("Manual recovery requires the local owner's explicit assertion that every project worker is stopped and the recorded terminal state was inspected.".into());
                    }
                    return serde_json::to_value(authority.reconcile(&root, &owner, request.id, &request.outcome, &admitted).await?).map_err(message);
                }
                let custody = reserve(&services.journal, self.0.runtime, &root, Uuid::new_v4(), &owner, &conversation, &call.method)?;
                let result = match call.method.as_str() {
                    "nested.review" => {
                        #[derive(Deserialize)] #[serde(deny_unknown_fields)] struct Empty {}
                        let _: Empty = decode(&params)?;
                        authority.review(&root, &owner, &admitted).await
                    },
                    "nested.accept" => {
                        #[derive(Deserialize)] #[serde(deny_unknown_fields)] struct Accept { id: Uuid }
                        let request: Accept = decode(&params)?;
                        authority.accept(&root, &owner, request.id, &admitted).await
                    },
                    _ => Err("Unknown nested adoption operation.".into()),
                };
                close_settled(&services, &root, &custody).await?;
                serde_json::to_value(result?).map_err(message)
            }.await;
            return result.map_err(|e| error(&e));
        }
        let project = engine.list(&root).await.map_err(|e| error(&e))?;
        let method = call.method.as_str();
        let result:Result<Thread>=async {
            if method=="thread.create" {
                let request:Request=decode(&params)?;
                if project.threads.iter().any(|t|t.operation_id==request.operation_id) {return engine.create(&root,Create{operation_id:request.operation_id,title:request.title,vendor:request.vendor,model:request.model,prompt:request.prompt}).await;}
                let operation=request.operation_id;
                let custody=reserve(&services.journal,self.0.runtime,&root,operation,&owner,&conversation,&request.prompt)?;
                self.admitted(generation,&pending).map_err(|e| e.message)?;
                let result=engine.create(&root,Create{operation_id:operation,title:request.title,vendor:request.vendor,model:request.model,prompt:request.prompt}).await;
                close_settled(&services, &root, &custody).await?; return result;
            }
            let id=uuid(&params,"id")?;let revision=number(&params,"revision")?;
            let thread=project.threads.iter().find(|t|t.id==id).ok_or("This working thread is unavailable.")?;
            thread.expect(revision)?;
            if method=="thread.reconcile" {
                if text(&params,"confirmation")? != "I stopped every worker process for this project" {return Err("Explicit local-owner confirmation of manual process cleanup is required.".into());}
                let mut native_guards=Vec::new();
                for t in &project.threads {
                    self.no_extra_writers(t,None)?;
                    native_guards.push(self.0.manager.exclusive_worktree(&t.worktree).await?);
                }
                if let Some(run)=services.journal.list().map_err(message)?.into_iter().find(|run|run.canonical_root==root.to_string_lossy() && run.phase!=build_runs::Phase::Closed) {
                    if run.admission.purpose!=build_runs::Purpose::Coordinator || run.admission.owner!=owner {return Err("Another operation owns this project; coordinator reconciliation cannot release it.".into());}
                    services.journal.reconcile_coordinator(run.fence(),run.runtime_owner,run.sessions.keys().cloned().collect()).map_err(message)?;
                }
                return engine.reconcile_project(&root,id,revision).await;
            }
            let custody = reserve(&services.journal,self.0.runtime,&root,Uuid::new_v4(),&owner,&conversation,&format!("{method}: {id}:{revision}"))?;
            let outcome = match method {
                "thread.dispatch"=>{
                    if thread.phase==Phase::RecoveryRequired {return Err("An interrupted dispatch cannot be resent. Inspect its retained worktree and custody first.".into());}
                    self.no_extra_writers(thread,None)?;
                    let turn=thread.turns.last().ok_or("Missing turn.")?;
                    let mut custody=reserve(&services.journal,self.0.runtime,&root,turn.id,&owner,&conversation,&turn.prompt)?;
                    if custody.phase!=build_runs::Phase::Reserved || custody.sessions.values().any(|role| matches!(role,SessionRole::Worker{worker_id} if worker_id==&turn.id)) {return Err("This turn's custody was already used; it was not resent.".into());}
                    if project.threads.iter().filter(|t|matches!(t.phase,Phase::Working|Phase::Dispatching)).count()>=8 { return Err("This project already has eight active working threads. Stop and checkpoint one before starting another.".into()); }
                    let reserved=engine.reserve_dispatch(&root,id,revision).await?;
                    self.admitted(generation,&pending).map_err(|e| e.message)?;
                    let mut args=json!({}); if let Some(model)=&thread.model {args["model"]=json!(model);}
                    let worktree_cwd = tool_path(&thread.worktree)?;
                    let spawn:SessionSpawn=serde_json::from_value(json!({"type":"session.spawn","machineId":call.context.machine_id,"vendor":thread.vendor,"cwd":worktree_cwd,"requestId":turn.id.to_string(),"args":args})).map_err(message)?;
                    let native_ctx=native_context(ctx.clone());
                    // Both durable stores know the concrete native target before spawning.
                    // A crash or publication failure can never hide an already-running worker.
                    let session=Uuid::new_v4().to_string();
                    let started=engine.session_started(&root,id,reserved.revision,session.clone()).await?;
                    custody=services.journal.change(custody.fence(),Change::RecordSession{session_id:session.clone(),role:SessionRole::Worker{worker_id:turn.id}}).map_err(message)?;
                    self.0.manager.spawn_correlated_reserved_unique(spawn,&native_ctx,session.clone()).await.ok_or_else(||format!("Native worker {session} did not start. Its recorded dispatch was not retried; stop and checkpoint it."))?;
                    if let Err(e)=self.admitted(generation,&pending) {
                        self.0.manager.stop_checked(&session).await.map_err(|stop|format!("{}; native worker {session} did not settle: {stop}",e.message))?;
                        let checkpoint=engine.checkpoint(&root,id,started.revision,true).await?;
                        close_settled(&services,&root,&custody).await?;
                        return Err(format!("{}; worker {session} stopped before input; checkpoint revision {} retained.",e.message,checkpoint.revision));
                    }
                    let input:SessionInput=serde_json::from_value(json!({"type":"session.input","sessionId":session,"userId":owner,"text":turn.prompt,"clientMsgId":turn.id.to_string(),"pluginOrigin":{"pluginId":PLUGIN_ID,"contributionId":"cadre.project-coordinator.service","name":"Project Coordinator"}})).map_err(message)?;
                    let accepted=Arc::new(AtomicBool::new(false)); let observed=accepted.clone(); let forward=native_ctx.reply.clone(); let mut input_ctx=native_ctx;
                    let expected=turn.id.to_string();
                    input_ctx.reply=Arc::new(move |event| {if matches!(&event,cadre_protocol::generated::DaemonEvent::SessionInputAccepted(receipt) if receipt.client_msg_id==expected){observed.store(true,Ordering::SeqCst);}forward(event);});
                    self.0.manager.handle(ClientCommand::SessionInput(input),&input_ctx).await;
                    let submitted=accepted.load(Ordering::SeqCst);
                    let result=engine.input_outcome(&root,id,started.revision,submitted).await?;
                    if !submitted {return Err(format!("Input acceptance is uncertain for native worker {session}. The request was not resent; stop and checkpoint it."));}
                    Ok(result)
                },
                "thread.checkpoint"=>{
                    // A new runtime cannot infer that an old native process has exited merely
                    // because its session is absent from this manager. Keep its custody blocked.
                    if thread.phase==Phase::RecoveryRequired && thread.turns.iter().any(|turn|turn.outcome!="manually-reconciled" && (turn.outcome=="dispatch-uncertain"||turn.session_id.is_some())) {return Err("This worker belongs to an interrupted daemon. Its process must be reconciled explicitly before checkpointing; no input or landing was attempted.".into());}
                    let session=thread.turns.last().and_then(|t|t.session_id.as_deref());
                    self.no_extra_writers(thread,session)?;
                    if let Some(session)=session {self.0.manager.stop_checked(session).await?;}
                    self.no_extra_writers(thread,None)?;
                    let result=engine.checkpoint(&root,id,revision,true).await?;
                    Ok(result)
                },
                "thread.turn"=>engine.begin_turn(&root,id,revision,text(&params,"prompt")?.into(),uuid(&params,"operationId")?).await,
                "thread.note"=>engine.note(&root,id,revision,text(&params,"kind")?,text(&params,"text")?).await,
                "thread.resolve"|"thread.delete"|"thread.reopen"=>engine.lifecycle(&root,id,revision,method.trim_start_matches("thread.")).await,
                "thread.preview"=>{self.no_extra_writers(thread,None)?;engine.preview(&root,id,revision).await},
                "thread.adopt"=>engine.adopt_worktree(&root,id,revision).await,
                "thread.land"|"thread.repair"=>{
                    self.no_extra_writers(thread,None)?;
                    let operation=uuid(&params,if method=="thread.land"{"ticket"}else{"operationId"})?;
                    let custody=reserve(&services.journal,self.0.runtime,&root,operation,&owner,&conversation,&format!("{method}: {id}:{revision}"))?;
                    self.admitted(generation,&pending).map_err(|e| e.message)?;
                    let thread = thread.clone(); let router = self.clone(); let cancelled_landing = pending.cancelled.clone(); let requester = requester_of(ctx.as_ref());
                    let admission: super::LandingAdmission = Arc::new(move || {
                        if cancelled_landing.load(Ordering::SeqCst) { return Err("The connection closed before landing admission.".into()); }
                        if !router.0.enabled.load(Ordering::SeqCst) || router.0.generation.load(Ordering::SeqCst) != generation { return Err("Project Coordinator was disabled before landing admission.".into()); }
                        if router.0.authorizer.role_of(&requester) != Some(Role::Owner) { return Err("The local owner authorization changed before landing.".into()); }
                        router.no_extra_writers(&thread, None)?;
                        Ok(())
                    });
                    let result=if method=="thread.land"{engine.land_admitted(&root,id,revision,operation,true,Some(admission),explicit_nested).await}else{engine.repair(&root,id,revision,operation).await};
                    let _ = custody; result
                },
                _=>Err("Unknown coordinator operation.".into())
            };
            close_settled(&services, &root, &custody).await?;
            outcome
        }.await;
        serde_json::to_value(result.map_err(|e| error(&e))?).map_err(|e| error(&message(e)))
    }
    fn no_extra_writers(&self, thread: &Thread, allowed: Option<&str>) -> Result<()> {
        for session in self.0.manager.list_session_summaries() {
            if Some(session.session_id.as_str()) == allowed {
                continue;
            }
            if std::fs::canonicalize(&session.cwd).is_ok_and(|cwd| cwd == thread.worktree) {
                return Err("Another native session uses this worktree. Stop it in its own chat before checkpointing or landing.".into());
            }
        }
        Ok(())
    }
}
fn native_context(ctx: Arc<dyn ReplyContext>) -> cadre_daemon::ReplyContext {
    cadre_daemon::ReplyContext {
        connection_id: ctx.connection_id().into(),
        identity: ctx.identity().map(|who| Viewer {
            user_id: who.user_id.clone(),
            name: who.name.clone(),
            avatar: None,
        }),
        binding_id: None,
        local: true,
        reply: Arc::new(move |event| ctx.reply(event)),
    }
}
fn reserve(
    journal: &RunStore,
    runtime: Uuid,
    root: &Path,
    operation: Uuid,
    owner: &str,
    conversation: &str,
    prompt: &str,
) -> Result<Run> {
    if let Some(run) = journal.list().map_err(message)?.into_iter().find(|run| {
        run.canonical_root == root.to_string_lossy() && run.phase != build_runs::Phase::Closed
    }) {
        if run.admission.purpose != build_runs::Purpose::Coordinator
            || run.runtime_owner != runtime
            || run.admission.owner != owner
        {
            return Err("This project is held by another unfinished coordinated operation.".into());
        }
        // Only this live runtime may extend its explicit coordinator custody.
        if run.phase != build_runs::Phase::Reserved {
            return Err(
                "Interrupted project custody requires explicit process reconciliation.".into(),
            );
        }
        return journal.confirm_durable(run.fence()).map_err(message);
    }
    let snapshot_sha256 = Sha256::digest(prompt.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let run = journal
        .reserve(Admission {
            purpose: build_runs::Purpose::Coordinator,
            operation_id: operation,
            owner: owner.into(),
            conversation_session_id: conversation.into(),
            project_root: root.to_string_lossy().into(),
            snapshot_sha256,
            limits: Limits {
                working_ms: 86_400_000,
                wrap_ms: 60_000,
                parallel_workers: 8,
            },
        })
        .map_err(message)?;
    // This explicit coordinator uses only reservation/receipts for custody. It does not activate
    // G14's clock, spend time, or present a timed run. Closed retries never authorize side effects.
    if run.phase != build_runs::Phase::Reserved {
        return Err(
            "This operation's custody was already used or needs recovery. It was not retried."
                .into(),
        );
    }
    journal.confirm_durable(run.fence()).map_err(message)
}
async fn close_settled(services: &Services, root: &Path, old: &Run) -> Result<()> {
    let project = services.engine.list(root).await?;
    if project.threads.iter().any(|t| {
        matches!(t.phase, Phase::Dispatching | Phase::Working)
            || t.phase == Phase::RecoveryRequired
                && t.turns
                    .iter()
                    .any(|turn| turn.outcome == "dispatch-uncertain")
    }) {
        return Ok(());
    }
    let run = services
        .journal
        .list()
        .map_err(message)?
        .into_iter()
        .find(|run| run.id == old.id)
        .ok_or("Project custody disappeared.")?;
    for session in run.sessions.keys() {
        if !project.threads.iter().flat_map(|t| &t.turns).any(|turn| {
            turn.session_id.as_ref() == Some(session)
                && turn.after.is_some()
                && turn.outcome == "checkpointed-after-stop"
        }) {
            return Err(
                "A recorded native writer has no settled checkpoint. Project custody was retained."
                    .into(),
            );
        }
    }
    services
        .journal
        .change(
            run.fence(),
            Change::Close {
                active_ms: 0,
                outcome: Outcome::Stopped,
                settled_sessions: run.sessions.keys().cloned().collect(),
            },
        )
        .map(|_| ())
        .map_err(message)
}
fn error(message: &str) -> StudioError {
    StudioError::recoverable("COORDINATOR_REFUSED", message)
}
fn text<'a>(value: &'a Value, key: &str) -> Result<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("Missing {key}."))
}
fn uuid(value: &Value, key: &str) -> Result<Uuid> {
    Uuid::parse_str(text(value, key)?)
        .map_err(message)
        .and_then(|id| {
            if id.is_nil() {
                Err(format!("Invalid {key}."))
            } else {
                Ok(id)
            }
        })
}
fn number(value: &Value, key: &str) -> Result<u64> {
    value
        .get(key)
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("Invalid {key}."))
}
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    operation_id: Uuid,
    title: String,
    vendor: String,
    model: Option<String>,
    prompt: String,
}
fn decode<T: serde::de::DeserializeOwned>(value: &Value) -> Result<T> {
    serde_json::from_value(value.clone()).map_err(message)
}
impl crate::plugins::ServicePlugin for Router {
    fn generation(&self) -> u64 {
        self.0.generation.load(Ordering::SeqCst)
    }
    fn set_enabled(&self, enabled: bool) {
        if self.0.enabled.swap(enabled, Ordering::SeqCst) != enabled {
            self.0.generation.fetch_add(1, Ordering::SeqCst);
        }
    }
    fn on_disconnect(&self, connection: &str) {
        for (owner, cancelled) in self.0.pending.lock().unwrap().values() {
            if owner == connection {
                cancelled.store(true, Ordering::SeqCst);
            }
        }
    }
    fn handle_authorized(
        &self,
        call: PluginCall,
        ctx: Arc<dyn ReplyContext>,
        generation: u64,
    ) -> futures::future::BoxFuture<'static, ()> {
        let pending = Pending::new(self.0.clone(), ctx.connection_id());
        let router = self.clone();
        Box::pin(async move {
            // Once admitted, this task retains the Git operation and its locks through settlement
            // even if the host drops its waiting future. No automatic input replay follows.
            let task = tokio::spawn(async move {
                let result = router.answer(&call, ctx.clone(), generation, pending).await;
                crate::asset_studio::router::reply(ctx.as_ref(), &call, result);
            });
            let _ = task.await;
        })
    }
    fn refuse(&self, ctx: &dyn ReplyContext, call: &PluginCall, message: &str) {
        crate::asset_studio::router::reply_unroutable(ctx, call, message);
    }
    fn writes(&self, method: &str) -> Option<bool> {
        METHODS
            .contains(&method)
            .then_some(!matches!(method, "thread.list" | "nested.inspect"))
    }
}

#[cfg(all(test, any(unix, windows)))]
mod tests;
