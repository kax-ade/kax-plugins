use super::model::{Record, Result, Task};
use crate::SessionHub as SessionManager;
use cadre_fs::ReplyContext;
use cadre_protocol::generated::{
    ClientCommand, DaemonEvent, EventKind, SessionInput, SessionSpawn, Viewer,
};
use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Activity {
    Starting,
    Running,
    Idle,
    Approval,
    Failed(String),
    Ended,
}
/// Called immediately before spawn and again before input, including fresh authorization,
/// control, and synchronous budget sampling after potentially slow worktree/provider work.
pub type Admission =
    Arc<dyn Fn() -> futures::future::BoxFuture<'static, Result<bool>> + Send + Sync>;

#[async_trait::async_trait]
pub trait Native: Send + Sync {
    /// Intent/session ID must already be durably stored. No implementation may retry a failed call.
    async fn launch(
        &self,
        record: &Record,
        task: &Task,
        prompt: &str,
        ctx: Arc<dyn ReplyContext>,
        cancelled: Arc<AtomicBool>,
        admit: Admission,
    ) -> Result<bool>;
    async fn stop(&self, session: &str) -> Result<()>;
    fn activity(&self, session: &str) -> Activity;
}
#[derive(Clone)]
pub struct ManagerNative {
    pub manager: SessionManager,
    activity: Arc<Mutex<HashMap<String, Activity>>>,
}
impl ManagerNative {
    pub fn new(manager: impl Into<SessionManager>) -> Self {
        let manager = manager.into();
        let activity = Arc::new(Mutex::new(HashMap::new()));
        let weak = Arc::downgrade(&activity);
        // The callback keeps only a weak reference; dropping the service releases its state.
        // Manager's handler roster itself lasts for the daemon runtime.
        manager.on_event(move |event| {
            let Some(activity) = weak.upgrade() else { return };
            let mut states = activity.lock().unwrap();
            match event {
                DaemonEvent::SessionEvent(e) => {
                    let Some(state) = states.get_mut(&e.session_id) else { return };
                    match e.event.kind {
                        EventKind::StateUpdate => {
                            let data=e.event.data.unwrap_or_default();
                            match data["state"].as_str() {
                                Some("running") => *state=Activity::Running,
                                Some("requires_action") => *state=Activity::Approval,
                                Some("idle") if *state != Activity::Starting => *state=Activity::Idle,
                                _=>{},
                            }
                        }
                        EventKind::Error => *state=Activity::Failed("The native provider reported an error; inspect its chat before resuming.".into()),
                        _=>{},
                    }
                }
                DaemonEvent::SessionLifecycle(e) if matches!(e.change,cadre_protocol::generated::SessionLifecycleChange::Ended|cadre_protocol::generated::SessionLifecycleChange::Error) => {
                    if let Some(state)=states.get_mut(&e.session_id) { *state=Activity::Ended; }
                }
                _=>{},
            }
        });
        Self { manager, activity }
    }
}
#[async_trait::async_trait]
impl Native for ManagerNative {
    async fn launch(
        &self,
        record: &Record,
        task: &Task,
        prompt: &str,
        ctx: Arc<dyn ReplyContext>,
        cancelled: Arc<AtomicBool>,
        admit: Admission,
    ) -> Result<bool> {
        if cancelled.load(Ordering::SeqCst) || !admit().await? {
            return Ok(false);
        }
        let session = task
            .session_id
            .as_ref()
            .ok_or("Dispatch has no persisted native target.")?;
        {
            let mut states = self.activity.lock().unwrap();
            if states.contains_key(session) {
                return Err(
                    "This native dispatch identity was already used; input was not replayed."
                        .into(),
                );
            }
            if states.len() >= 4096 {
                return Err(
                    "The native run receipt roster is full; existing records were retained.".into(),
                );
            }
            states.insert(session.clone(), Activity::Starting);
        }
        let mut args = serde_json::json!({});
        if let Some(model) = &record.request.model {
            args["model"] = serde_json::json!(model);
        }
        let worktree_cwd = crate::coordinator::tool_path(
            &task
                .thread
                .as_ref()
                .ok_or("Task worktree was not admitted.")?
                .worktree,
        )?;
        let spawn: SessionSpawn=serde_json::from_value(serde_json::json!({"type":"session.spawn","machineId":record.machine_id,"vendor":record.request.vendor,"cwd":worktree_cwd,"requestId":task.id.to_string(),"args":args})).map_err(|e|e.to_string())?;
        let native_ctx = cadre_daemon::ReplyContext {
            connection_id: ctx.connection_id().into(),
            identity: ctx.identity().map(|who| Viewer {
                user_id: who.user_id.clone(),
                name: who.name.clone(),
                avatar: None,
            }),
            binding_id: None,
            local: true,
            reply: Arc::new(move |event| ctx.reply(event)),
        };
        self.manager
            .spawn_correlated_reserved_unique(spawn, &native_ctx, session.clone())
            .await
            .ok_or("Native spawn completion is uncertain. No retry was attempted.")?;
        let admission = admit().await;
        if cancelled.load(Ordering::SeqCst) || !matches!(admission, Ok(true)) {
            self.manager.stop_checked(session).await?;
            return admission.map(|_| false);
        }
        let input:SessionInput=serde_json::from_value(serde_json::json!({"type":"session.input","sessionId":session,"userId":record.owner,"text":prompt,"clientMsgId":task.id.to_string(),"pluginOrigin":{"pluginId":"cadre.game-build","contributionId":"cadre.game-build.execution-service","name":"Coordinated Game Build"}})).map_err(|e|e.to_string())?;
        let accepted = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let observed = accepted.clone();
        let expected = task.id.to_string();
        let forward = native_ctx.reply.clone();
        let mut input_ctx = native_ctx;
        input_ctx.reply = Arc::new(move |event| {
            if matches!(&event,DaemonEvent::SessionInputAccepted(receipt) if receipt.client_msg_id==expected)
            {
                observed.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            forward(event);
        });
        self.manager
            .handle(ClientCommand::SessionInput(input), &input_ctx)
            .await;
        if !accepted.load(std::sync::atomic::Ordering::SeqCst) {
            return Err("Native input acceptance is uncertain. No input was resent.".into());
        }
        Ok(true)
    }
    async fn stop(&self, session: &str) -> Result<()> {
        self.manager.stop_checked(session).await
    }
    fn activity(&self, session: &str) -> Activity {
        self.activity
            .lock()
            .unwrap()
            .get(session)
            .cloned()
            .unwrap_or(Activity::Failed(
                "This process belongs to another runtime; manual reconciliation is required."
                    .into(),
            ))
    }
}
