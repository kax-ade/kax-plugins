//! Shared native Rust orchestration runtime for `cadre.project-coordinator` and
//! `cadre.game-build`.
//!
//! All live session operations (`list_all`, `worktree.lock`/`unlock`, `spawn_reserved`,
//! `send_input`, `stop_checked`) and vision judge inference (`cadre.inference` `ephemeral.turn`)
//! route strictly through the kernel microkernel `ServiceBus`.

pub mod build_execution;
pub mod build_runs;
pub mod coordinator;

use std::path::Path;
use std::sync::{Arc, Mutex};

use cadre_plugin_sdk::PluginContext;
use cadre_protocol::generated::{
    ClientCommand, DaemonEvent, EventKind, SessionEvent, SessionEventEvent, SessionInputAccepted,
    SessionLifecycle, SessionLifecycleChange, SessionSpawn, SessionSummary,
};
use serde_json::{json, Value};

pub mod prompt_enhance {
    pub const SCRATCH_PREFIX: &str = "cadre-enhance-";
}

pub mod mirror {
    use std::path::{Path, PathBuf};

    #[must_use]
    pub fn claude_projects_root() -> PathBuf {
        std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join(".claude")
            .join("projects")
    }

    pub fn remove_empty_project_dirs(_root: &Path, _name: &str) {}
}

pub mod providers {
    use std::path::PathBuf;

    use cadre_protocol::generated::Vendor;

    #[derive(Clone, Default)]
    pub struct ProvidersStore;

    impl ProvidersStore {
        #[must_use]
        pub fn new(_dir: PathBuf) -> Self {
            Self
        }

        #[must_use]
        pub fn version(&self, _vendor: Vendor) -> String {
            "0".to_owned()
        }
    }
}

pub mod gear_zero_allowance {
    use serde::{Deserialize, Serialize};

    #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
    pub struct Build {
        pub run: uuid::Uuid,
        pub owner: String,
        pub machine: String,
    }
}

pub mod plugins {
    use std::sync::Arc;

    use cadre_fs::ReplyContext;
    use cadre_protocol::generated::PluginCall;
    use futures::future::BoxFuture;

    pub trait ServicePlugin: Send + Sync {
        fn has_active_work(&self) -> bool {
            false
        }
        fn generation(&self) -> u64;
        fn set_enabled(&self, enabled: bool);
        fn handle_authorized(
            &self,
            call: PluginCall,
            ctx: Arc<dyn ReplyContext>,
            generation: u64,
        ) -> BoxFuture<'static, ()>;
        fn refuse(&self, ctx: &dyn ReplyContext, call: &PluginCall, message: &str);
        fn on_disconnect(&self, _connection_id: &str) {}
        fn writes(&self, _method: &str) -> Option<bool> {
            None
        }
    }
}

pub mod asset_studio {
    use std::sync::Arc;

    use cadre_fs::{FsAccess, FsAuthorizer, FsDecision, FsDenialReason, FsRequester};
    pub use cadre_plugin_studio_common::{StudioError, StudioResult};
    use cadre_protocol::generated::{PluginContextRef, PluginScopeLevel, Role};

    pub trait SessionWorkspaces: Send + Sync {
        fn cwd_of(&self, session_id: &str) -> Option<String>;
    }

    pub struct ManagerSessions(pub crate::SessionHub);

    impl SessionWorkspaces for ManagerSessions {
        fn cwd_of(&self, session_id: &str) -> Option<String> {
            self.0
                .list_session_summaries()
                .into_iter()
                .find(|session| session.session_id == session_id)
                .map(|session| session.cwd)
        }
    }

    pub mod router {
        use cadre_fs::ReplyContext;
        use cadre_protocol::generated::{DaemonEvent, PluginCall, PluginError, PluginResult};

        use super::StudioResult;

        pub fn reply(
            ctx: &dyn ReplyContext,
            call: &PluginCall,
            outcome: StudioResult<serde_json::Value>,
        ) {
            let result = match outcome {
                Ok(value) => serde_json::json!({ "ok": true, "value": value }),
                Err(error) => serde_json::json!({ "ok": false, "error": error }),
            };
            ctx.reply(DaemonEvent::PluginResult(PluginResult {
                r#type: PluginResult::TYPE.to_string(),
                request_id: call.request_id.clone(),
                context: call.context.clone(),
                plugin_id: call.plugin_id.clone(),
                contribution_id: call.contribution_id.clone(),
                instance_id: call.instance_id.clone(),
                result: Some(result),
            }));
        }

        pub fn reply_unroutable(ctx: &dyn ReplyContext, call: &PluginCall, message: &str) {
            ctx.reply(DaemonEvent::PluginError(PluginError {
                r#type: PluginError::TYPE.to_string(),
                request_id: call.request_id.clone(),
                context: call.context.clone(),
                plugin_id: call.plugin_id.clone(),
                contribution_id: call.contribution_id.clone(),
                instance_id: call.instance_id.clone(),
                message: message.to_string(),
            }));
        }
    }

    #[derive(Clone, Debug)]
    pub struct Workspace {
        pub root: String,
        pub role: Role,
    }

    impl Workspace {
        #[must_use]
        pub fn can_write(&self) -> bool {
            matches!(self.role, Role::Owner | Role::Collaborator)
        }
    }

    #[derive(Clone)]
    pub enum StudioAuthorizer {
        Local {
            sessions: Arc<dyn SessionWorkspaces>,
            fs: Arc<FsAuthorizer>,
        },
        Bus {
            bus: Arc<crate::BusSessionClient>,
        },
    }

    impl StudioAuthorizer {
        #[must_use]
        pub fn new(sessions: Arc<dyn SessionWorkspaces>, fs: Arc<FsAuthorizer>) -> Self {
            Self::Local { sessions, fs }
        }

        #[must_use]
        pub fn bus(bus: Arc<crate::BusSessionClient>) -> Self {
            Self::Bus { bus }
        }

        pub fn role_of(&self, requester: &FsRequester) -> Option<Role> {
            match self {
                Self::Local { fs, .. } => fs.role_of(requester),
                Self::Bus { .. } => match requester.connection_id.split_once("::role:") {
                    Some((_, "owner")) => Some(Role::Owner),
                    Some((_, "collaborator")) => Some(Role::Collaborator),
                    Some((_, "observer")) => Some(Role::Observer),
                    _ => None,
                },
            }
        }

        async fn resolve_path_local(
            fs: &FsAuthorizer,
            cwd: &str,
            requester: &FsRequester,
            access: FsAccess,
        ) -> StudioResult<Workspace> {
            let Some(role) = fs.role_of(requester) else {
                return Err(StudioError::denied(
                    "no-role",
                    "You have no role on this machine.",
                ));
            };
            match fs.authorize(requester, cwd, access).await {
                FsDecision::Allowed { path, .. } => Ok(Workspace { root: path, role }),
                FsDecision::Denied { reason, .. } => {
                    let (denial, message) = match reason {
                        FsDenialReason::NoRole => ("no-role", "You have no role on this machine."),
                        FsDenialReason::ReadOnlyRole => {
                            ("read-only-role", "Your role on this machine is read-only.")
                        }
                        FsDenialReason::OutsideRoots | FsDenialReason::SymlinkEscape => (
                            "no-workspace",
                            "That directory is not a workspace granted to you.",
                        ),
                        _ => (
                            "no-policy",
                            "This daemon has no plugin policy for that directory.",
                        ),
                    };
                    Err(StudioError::denied(denial, message))
                }
            }
        }

        pub async fn resolve_context(
            &self,
            context: &PluginContextRef,
            requester: &FsRequester,
            access: FsAccess,
        ) -> StudioResult<Workspace> {
            match self {
                Self::Local { sessions, fs } => {
                    if fs.role_of(requester).is_none() {
                        return Err(StudioError::denied(
                            "no-role",
                            "You have no role on this machine.",
                        ));
                    }
                    match cadre_protocol::plugin_anchors::plugin_level_of(context) {
                        PluginScopeLevel::Session => {
                            let sid = context.session_id.as_deref().unwrap_or_default();
                            let Some(cwd) = sessions.cwd_of(sid) else {
                                return Err(StudioError {
                                    denial: Some("session-unknown".into()),
                                    ..StudioError::recoverable(
                                        "WORKSPACE_REQUIRED",
                                        "This daemon does not know that session.",
                                    )
                                });
                            };
                            if cwd.trim().is_empty() {
                                return Err(StudioError {
                                    denial: Some("session-unsupported".into()),
                                    ..StudioError::recoverable(
                                        "WORKSPACE_REQUIRED",
                                        "That session has no workspace on this machine.",
                                    )
                                });
                            }
                            Self::resolve_path_local(fs, &cwd, requester, access).await
                        }
                        PluginScopeLevel::Project => {
                            let cwd = context.workspace_path.as_deref().unwrap_or_default();
                            Self::resolve_path_local(fs, cwd, requester, access).await
                        }
                        PluginScopeLevel::Machine | PluginScopeLevel::App => {
                            Err(StudioError::recoverable(
                                "WORKSPACE_REQUIRED",
                                "This call needs a project directory or a chat.",
                            ))
                        }
                    }
                }
                Self::Bus { .. } => {
                    let role = self.role_of(requester).ok_or_else(|| {
                        StudioError::denied("no-policy", "The caller has no role on this machine.")
                    })?;
                    if access == FsAccess::Write && role == Role::Observer {
                        return Err(StudioError::denied(
                            "read-only",
                            "This session is read-only.",
                        ));
                    }
                    let root = context
                        .workspace_path
                        .clone()
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            StudioError::denied("no-workspace", "No authorized workspace.")
                        })?;
                    Ok(Workspace { root, role })
                }
            }
        }

        pub async fn resolve_retained_root(
            &self,
            canonical: &std::path::Path,
            requester: &FsRequester,
            access: FsAccess,
        ) -> StudioResult<Workspace> {
            match self {
                Self::Local { fs, .. } => {
                    for grant in fs.roots_for(requester) {
                        let Ok(granted) = std::fs::canonicalize(&grant.path) else {
                            continue;
                        };
                        if let Ok(relative) = canonical.strip_prefix(&granted) {
                            let spelled = std::path::Path::new(&grant.path).join(relative);
                            let workspace = Self::resolve_path_local(
                                fs,
                                &spelled.to_string_lossy(),
                                requester,
                                access,
                            )
                            .await?;
                            if std::fs::canonicalize(&workspace.root)
                                .is_ok_and(|root| root == canonical)
                            {
                                return Ok(workspace);
                            }
                        }
                    }
                    Err(StudioError::denied(
                        "no-workspace",
                        "The original project is no longer granted to you.",
                    ))
                }
                Self::Bus { bus } => {
                    let role = self.role_of(requester).ok_or_else(|| {
                        StudioError::denied("no-policy", "The caller has no role on this machine.")
                    })?;
                    if access == FsAccess::Write && role == Role::Observer {
                        return Err(StudioError::denied(
                            "read-only",
                            "This session is read-only.",
                        ));
                    }
                    let ctx = bus.context().map_err(|_| {
                        StudioError::denied("no-workspace", "Authorization service is unavailable.")
                    })?;
                    let access_str = match access {
                        FsAccess::Read => "read",
                        FsAccess::Write => "write",
                    };
                    ctx.call_service(
                        "cadre.authz",
                        "resolve_retained_root",
                        serde_json::json!({
                            "canonicalRoot": canonical.to_string_lossy(),
                            "access": access_str,
                        }),
                    )
                    .await
                    .map_err(|e| StudioError::denied("no-workspace", &e.to_string()))?;
                    Ok(Workspace {
                        root: canonical.to_string_lossy().into_owned(),
                        role,
                    })
                }
            }
        }
    }
}

/// Opaque exclusive-worktree guard held during coordinator/build operations.
pub struct WorktreeGuard {
    _inner: Box<dyn Send + Sync>,
}

struct BusWorktreeLease {
    ctx: PluginContext,
    lease_id: String,
    runtime: tokio::runtime::Handle,
}

impl Drop for BusWorktreeLease {
    fn drop(&mut self) {
        let ctx = self.ctx.clone();
        let lease_id = self.lease_id.clone();
        self.runtime.spawn(async move {
            let _ = ctx
                .call_service(
                    "cadre.sessions",
                    "worktree.unlock",
                    json!({ "leaseId": lease_id }),
                )
                .await;
        });
    }
}

type EventHandler = Arc<dyn Fn(DaemonEvent) + Send + Sync>;

/// Kernel `ServiceBus`-backed session client for live native plugin workers.
pub struct BusSessionClient {
    ctx: Mutex<Option<PluginContext>>,
    cached_summaries: Mutex<Vec<SessionSummary>>,
    listeners: Mutex<Vec<EventHandler>>,
}

impl Default for BusSessionClient {
    fn default() -> Self {
        Self::new()
    }
}

impl BusSessionClient {
    #[must_use]
    pub fn new() -> Self {
        Self {
            ctx: Mutex::new(None),
            cached_summaries: Mutex::new(Vec::new()),
            listeners: Mutex::new(Vec::new()),
        }
    }

    pub fn bind(&self, ctx: &PluginContext) {
        *self
            .ctx
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(ctx.clone());
    }

    pub(crate) fn context(&self) -> Result<PluginContext, String> {
        self.ctx
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .ok_or_else(|| "ServiceBus context is not yet bound.".to_owned())
    }

    /// Refresh the local snapshot of session summaries from `cadre.sessions.list_all`.
    pub async fn refresh_summaries(&self) {
        let Ok(ctx) = self.context() else {
            return;
        };
        if let Ok(resp) = ctx
            .call_service("cadre.sessions", "list_all", json!({}))
            .await
        {
            if let Some(arr) = resp.value.get("sessions") {
                if let Ok(parsed) = serde_json::from_value::<Vec<SessionSummary>>(arr.clone()) {
                    *self
                        .cached_summaries
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = parsed;
                }
            }
        }
    }

    /// Forward a `session.lifecycle` or `session.state` bus event to registered listeners.
    pub fn deliver_bus_event(&self, topic: &str, payload: &Value) {
        let event = match topic {
            "session.lifecycle" => {
                let Some(session_id) = payload.get("sessionId").and_then(Value::as_str) else {
                    return;
                };
                let Some(change) = payload
                    .get("change")
                    .and_then(|v| serde_json::from_value::<SessionLifecycleChange>(v.clone()).ok())
                else {
                    return;
                };
                let summary: Option<SessionSummary> = payload
                    .get("summary")
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .or_else(|| {
                        self.cached_summaries
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .iter()
                            .find(|s| s.session_id == session_id)
                            .cloned()
                    })
                    .or_else(|| {
                        serde_json::from_value(json!({
                            "sessionId": session_id,
                            "vendor": "claude",
                            "state": "stopped",
                            "cwd": "",
                            "createdAt": 0,
                        }))
                        .ok()
                    });
                let Some(summary) = summary else {
                    return;
                };
                DaemonEvent::SessionLifecycle(SessionLifecycle {
                    r#type: SessionLifecycle::TYPE.to_owned(),
                    session_id: session_id.to_owned(),
                    change,
                    request_id: None,
                    summary,
                })
            }
            "session.state" => {
                let Some(session_id) = payload.get("sessionId").and_then(Value::as_str) else {
                    return;
                };
                let kind = match payload.get("kind").and_then(Value::as_str) {
                    Some("error") => EventKind::Error,
                    _ => EventKind::StateUpdate,
                };
                let data = payload
                    .get("state")
                    .and_then(Value::as_str)
                    .map(|s| json!({ "state": s }));
                DaemonEvent::SessionEvent(SessionEvent {
                    r#type: SessionEvent::TYPE.to_owned(),
                    session_id: session_id.to_owned(),
                    seq: 0,
                    ts: String::new(),
                    request_id: None,
                    vendor_timestamp: None,
                    event: SessionEventEvent { kind, data },
                })
            }
            _ => return,
        };
        let handlers: Vec<EventHandler> = self
            .listeners
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        for handler in handlers {
            handler(event.clone());
        }
    }
}

/// Unified session runtime backed by `cadre.sessions` on the `ServiceBus` in live native plugin
/// binaries, or an in-process `cadre_daemon::SessionManager` in crate unit tests.
#[derive(Clone)]
pub enum SessionHub {
    Local(cadre_daemon::SessionManager),
    Bus(Arc<BusSessionClient>),
}

impl From<cadre_daemon::SessionManager> for SessionHub {
    fn from(manager: cadre_daemon::SessionManager) -> Self {
        Self::Local(manager)
    }
}

impl SessionHub {
    #[must_use]
    pub fn bus(client: Arc<BusSessionClient>) -> Self {
        Self::Bus(client)
    }

    pub fn on_event(&self, handler: impl Fn(DaemonEvent) + Send + Sync + 'static) {
        match self {
            Self::Local(m) => {
                let _ = m.on_event(handler);
            }
            Self::Bus(client) => {
                client
                    .listeners
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(Arc::new(handler));
            }
        }
    }

    #[must_use]
    pub fn list_session_summaries(&self) -> Vec<SessionSummary> {
        match self {
            Self::Local(m) => m.list_session_summaries(),
            Self::Bus(client) => client
                .cached_summaries
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
        }
    }

    pub async fn exclusive_worktree(&self, path: &Path) -> Result<WorktreeGuard, String> {
        match self {
            Self::Local(m) => {
                let guard = m.exclusive_worktree(path).await?;
                Ok(WorktreeGuard {
                    _inner: Box::new(guard),
                })
            }
            Self::Bus(client) => {
                let ctx = client.context()?;
                let resp = ctx
                    .call_service(
                        "cadre.sessions",
                        "worktree.lock",
                        json!({ "path": path.to_string_lossy() }),
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                let lease_id = resp
                    .value
                    .get("leaseId")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "cadre.sessions.worktree.lock returned no leaseId".to_owned())?
                    .to_owned();
                Ok(WorktreeGuard {
                    _inner: Box::new(BusWorktreeLease {
                        ctx,
                        lease_id,
                        runtime: tokio::runtime::Handle::current(),
                    }),
                })
            }
        }
    }

    pub async fn spawn_correlated(
        &self,
        command: SessionSpawn,
        ctx: &cadre_daemon::ReplyContext,
    ) -> Option<String> {
        match self {
            Self::Local(m) => m.spawn_correlated(command, ctx).await,
            Self::Bus(_) => {
                self.spawn_correlated_reserved_unique(
                    command,
                    ctx,
                    uuid::Uuid::new_v4().to_string(),
                )
                .await
            }
        }
    }

    pub async fn spawn_correlated_reserved_unique(
        &self,
        spawn: SessionSpawn,
        ctx: &cadre_daemon::ReplyContext,
        session_id: String,
    ) -> Option<String> {
        match self {
            Self::Local(m) => {
                m.spawn_correlated_reserved_unique(spawn, ctx, session_id)
                    .await
            }
            Self::Bus(client) => {
                let bus_ctx = client.context().ok()?;
                let resp = bus_ctx
                    .call_service(
                        "cadre.sessions",
                        "spawn_reserved",
                        json!({
                            "sessionId": session_id,
                            "vendor": spawn.vendor,
                            "cwd": spawn.cwd,
                            "machineId": spawn.machine_id,
                            "requestId": spawn.request_id,
                            "args": spawn.args,
                        }),
                    )
                    .await
                    .ok()?;
                if resp.value.get("started") == Some(&Value::Bool(true)) {
                    resp.value
                        .get("sessionId")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .or(Some(session_id))
                } else {
                    None
                }
            }
        }
    }

    pub async fn stop_checked(&self, session_id: &str) -> Result<(), String> {
        match self {
            Self::Local(m) => m.stop_checked(session_id).await,
            Self::Bus(client) => {
                let ctx = client.context()?;
                ctx.call_service(
                    "cadre.sessions",
                    "stop_checked",
                    json!({ "sessionId": session_id }),
                )
                .await
                .map_err(|e| e.to_string())?;
                Ok(())
            }
        }
    }

    pub async fn handle(&self, command: ClientCommand, reply_ctx: &cadre_daemon::ReplyContext) {
        match self {
            Self::Local(m) => m.handle(command, reply_ctx).await,
            Self::Bus(client) => {
                let ClientCommand::SessionInput(input) = command else {
                    return;
                };
                let emit_err = |msg: String| {
                    (reply_ctx.reply)(DaemonEvent::SessionEvent(SessionEvent {
                        r#type: SessionEvent::TYPE.to_owned(),
                        session_id: input.session_id.clone(),
                        seq: 0,
                        ts: String::new(),
                        request_id: None,
                        vendor_timestamp: None,
                        event: SessionEventEvent {
                            kind: EventKind::Error,
                            data: Some(json!({ "message": msg })),
                        },
                    }));
                };
                let ctx = match client.context() {
                    Ok(c) => c,
                    Err(e) => {
                        emit_err(e);
                        return;
                    }
                };
                let resp = match ctx
                    .call_service(
                        "cadre.sessions",
                        "send_input",
                        json!({
                            "sessionId": input.session_id,
                            "userId": input.user_id,
                            "text": input.text,
                            "clientMsgId": input.client_msg_id,
                            "pluginOrigin": input.plugin_origin,
                        }),
                    )
                    .await
                {
                    Ok(r) => r,
                    Err(e) => {
                        emit_err(e.to_string());
                        return;
                    }
                };
                if resp.value.get("accepted") == Some(&Value::Bool(true)) {
                    (reply_ctx.reply)(DaemonEvent::SessionInputAccepted(SessionInputAccepted {
                        r#type: SessionInputAccepted::TYPE.to_owned(),
                        session_id: input.session_id,
                        client_msg_id: input.client_msg_id,
                        recovery_saved: None,
                    }));
                } else {
                    let msg = resp
                        .value
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("Session rejected input.")
                        .to_owned();
                    emit_err(msg);
                }
            }
        }
    }
}

/// Shared helper to construct an IPC `ReplyContext` + `PluginCall` from a v2 `CallRequest`.
pub mod ipc_shim {
    use std::sync::Mutex;

    use cadre_fs::{CallerIdentity, ReplyContext};
    use cadre_plugin_sdk::CallRequest;
    use cadre_protocol::generated::{BinaryFrameHeader, DaemonEvent, PluginCall, PluginContextRef};

    pub struct IpcReplyContext {
        connection_id: String,
        identity: Option<CallerIdentity>,
        agent_session: Option<String>,
        replies: Mutex<Vec<DaemonEvent>>,
        chunk_target: Option<(cadre_plugin_sdk::PluginContext, u64)>,
    }

    impl IpcReplyContext {
        pub fn take_result(
            &self,
        ) -> Result<serde_json::Value, (String, String, bool, Option<String>)> {
            let events = self
                .replies
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for event in events.iter().rev() {
                match event {
                    DaemonEvent::PluginResult(res) => {
                        let body = res.result.clone().unwrap_or(serde_json::Value::Null);
                        if body.get("ok") == Some(&serde_json::Value::Bool(true)) {
                            return Ok(body
                                .get("value")
                                .cloned()
                                .unwrap_or(serde_json::Value::Null));
                        }
                        if let Some(err) = body.get("error") {
                            let code = err
                                .get("code")
                                .and_then(serde_json::Value::as_str)
                                .unwrap_or("PLUGIN_ERROR")
                                .to_owned();
                            let message = err
                                .get("message")
                                .and_then(serde_json::Value::as_str)
                                .unwrap_or("Plugin call failed.")
                                .to_owned();
                            let recoverable = err
                                .get("recoverable")
                                .and_then(serde_json::Value::as_bool)
                                .unwrap_or(false);
                            let denial = err
                                .get("denial")
                                .and_then(serde_json::Value::as_str)
                                .map(str::to_owned);
                            return Err((code, message, recoverable, denial));
                        }
                        return Ok(body);
                    }
                    DaemonEvent::PluginError(err) => {
                        return Err(("PLUGIN_ERROR".into(), err.message.clone(), false, None));
                    }
                    _ => {}
                }
            }
            Err((
                "NO_REPLY".into(),
                "Plugin router produced no reply.".into(),
                false,
                None,
            ))
        }
    }

    impl ReplyContext for IpcReplyContext {
        fn connection_id(&self) -> &str {
            &self.connection_id
        }

        fn identity(&self) -> Option<&CallerIdentity> {
            self.identity.as_ref()
        }

        fn agent_session(&self) -> Option<&str> {
            self.agent_session.as_deref()
        }

        fn reply(&self, event: DaemonEvent) {
            self.replies
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(event);
        }

        fn reply_binary(&self, header: BinaryFrameHeader, payload: &[u8]) {
            if let Some((ctx, call_id)) = &self.chunk_target {
                let seq = header.seq.and_then(|s| u64::try_from(s).ok()).unwrap_or(0);
                let meta = serde_json::json!({
                    "type": header.r#type,
                    "final": header.r#final.unwrap_or(false),
                    "contentType": header.content_type.unwrap_or_else(|| "application/octet-stream".to_owned()),
                });
                let _ = ctx.send_chunk(*call_id, seq, meta, payload.to_vec());
            }
        }
    }

    /// Return all decorated connection IDs (`::role:*` and `relay:` variants) that correspond
    /// to a raw `connection.closed` `connectionId` so router disconnect cleanup always matches.
    #[must_use]
    pub fn disconnect_ids(raw_conn: &str) -> Vec<String> {
        let mut bases = vec![raw_conn.to_owned()];
        if !raw_conn.starts_with("relay:") {
            bases.push(format!("relay:{raw_conn}"));
        }
        let mut ids = Vec::with_capacity(bases.len() * 5);
        for base in bases {
            ids.push(base.clone());
            for role in ["owner", "collaborator", "observer", "none"] {
                ids.push(format!("{base}::role:{role}"));
            }
        }
        ids
    }

    pub fn from_request(
        plugin_id: &str,
        default_contribution: &str,
        req: &CallRequest,
    ) -> (PluginCall, IpcReplyContext) {
        from_request_inner(plugin_id, default_contribution, None, req)
    }

    pub fn from_request_with_ctx(
        plugin_id: &str,
        default_contribution: &str,
        bus_ctx: &cadre_plugin_sdk::PluginContext,
        req: &CallRequest,
    ) -> (PluginCall, IpcReplyContext) {
        from_request_inner(
            plugin_id,
            default_contribution,
            Some((bus_ctx.clone(), req.id)),
            req,
        )
    }

    fn from_request_inner(
        plugin_id: &str,
        default_contribution: &str,
        chunk_target: Option<(cadre_plugin_sdk::PluginContext, u64)>,
        req: &CallRequest,
    ) -> (PluginCall, IpcReplyContext) {
        let raw_conn = req.caller.connection_id.as_deref().unwrap_or("local");
        let conn_prefix = if req.caller.is_relay && !raw_conn.starts_with("relay:") {
            format!("relay:{raw_conn}")
        } else {
            raw_conn.to_owned()
        };
        let effective_role = match req.caller.role.as_deref() {
            Some("owner") if req.can_write => "owner",
            Some("collaborator") if req.can_write => "collaborator",
            Some("observer") => "observer",
            Some("owner" | "collaborator") => "observer",
            _ => "none",
        };
        let connection_id = format!("{conn_prefix}::role:{effective_role}");
        let identity = req.caller.user_id.as_ref().map(|user_id| CallerIdentity {
            user_id: user_id.clone(),
            name: String::new(),
        });
        let ctx = IpcReplyContext {
            connection_id,
            identity,
            agent_session: req.caller.agent_session_id.clone(),
            replies: Mutex::new(Vec::new()),
            chunk_target,
        };
        let contribution_id = req
            .caller
            .contribution_id
            .clone()
            .unwrap_or_else(|| default_contribution.to_owned());
        let call = PluginCall {
            r#type: PluginCall::TYPE.to_owned(),
            request_id: None,
            context: PluginContextRef {
                machine_id: std::env::var("CADRE_MACHINE_ID").unwrap_or_else(|_| "local".into()),
                session_id: req.caller.session_id.clone(),
                workspace_path: (!req.workspace.is_empty()).then(|| req.workspace.clone()),
            },
            plugin_id: plugin_id.to_owned(),
            contribution_id,
            instance_id: req.caller.instance_id.clone(),
            method: req.method.clone(),
            params: Some(req.params.clone()),
        };
        (call, ctx)
    }
}
