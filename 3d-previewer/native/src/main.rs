//! Native Rust plugin worker for `cadre.3d-previewer` (Godot scene extraction + fixed Blender tools).

pub mod blender_tools;
pub mod scene_assets;

pub mod godot_play {
    pub use cadre_plugin_studio_common::godot_projects as projects;
}

pub mod node_runtime {
    pub use cadre_plugin_studio_common::{lower_hex, sha256_hex};
}

pub mod paths {
    pub use cadre_plugin_studio_common::read_plugin_config;
}

pub mod asset_studio {
    use std::sync::Arc;

    use cadre_fs::{FsAccess, FsAuthorizer, FsDecision, FsRequester};
    pub use cadre_plugin_studio_common::{StudioError, StudioResult};
    use cadre_protocol::generated::{PluginContextRef, Role};

    pub trait SessionWorkspaces: Send + Sync {
        fn cwd_of(&self, session_id: &str) -> Option<String>;
    }

    #[derive(Clone, Debug)]
    pub struct Workspace {
        pub root: String,
        pub role: Role,
    }

    #[derive(Clone)]
    pub struct StudioAuthorizer {
        sessions: Arc<dyn SessionWorkspaces>,
        fs: Arc<FsAuthorizer>,
        /// When `true` (production IPC worker), trust the kernel-authorized workspace/role passed
        /// inside the IPC v2 `CallRequest` (mapped via `PluginContextRef::workspace_path`).
        trust_kernel_ipc: bool,
    }

    impl StudioAuthorizer {
        pub fn new(sessions: Arc<dyn SessionWorkspaces>, fs: Arc<FsAuthorizer>) -> Self {
            Self {
                sessions,
                fs,
                trust_kernel_ipc: false,
            }
        }

        pub fn kernel_ipc() -> Self {
            struct NoSessions;
            impl SessionWorkspaces for NoSessions {
                fn cwd_of(&self, _: &str) -> Option<String> {
                    None
                }
            }
            let fs = Arc::new(FsAuthorizer::new(
                Arc::new(Vec::new),
                Arc::new(|_| Some(Role::Owner)),
            ));
            Self {
                sessions: Arc::new(NoSessions),
                fs,
                trust_kernel_ipc: true,
            }
        }

        pub async fn resolve_context(
            &self,
            context: &PluginContextRef,
            requester: &FsRequester,
            access: FsAccess,
        ) -> StudioResult<Workspace> {
            if self.trust_kernel_ipc {
                let role = match requester.connection_id.split_once("::role:") {
                    Some((_, "owner")) => Role::Owner,
                    Some((_, "collaborator")) => Role::Collaborator,
                    Some((_, "observer")) => Role::Observer,
                    _ => {
                        return Err(StudioError::denied(
                            "no-policy",
                            "The caller has no authorized role on this machine.",
                        ));
                    }
                };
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
                return Ok(Workspace { root, role });
            }

            let role = self.fs.role_of(requester).ok_or_else(|| {
                StudioError::denied("no-policy", "The caller has no role on this machine.")
            })?;
            if access == FsAccess::Write && role == Role::Observer {
                return Err(StudioError::denied(
                    "read-only",
                    "This session is read-only.",
                ));
            }
            let target = context
                .workspace_path
                .clone()
                .or_else(|| {
                    context
                        .session_id
                        .as_deref()
                        .and_then(|id| self.sessions.cwd_of(id))
                })
                .ok_or_else(|| StudioError::denied("no-workspace", "No workspace selected."))?;
            let decision = self.fs.authorize(requester, &target, access).await;
            match decision {
                FsDecision::Allowed { root, .. } => Ok(Workspace {
                    root: root.path,
                    role,
                }),
                FsDecision::Denied { message, .. } => {
                    Err(StudioError::denied("fs-denied", message))
                }
            }
        }
    }

    pub mod router {
        use cadre_fs::ReplyContext;
        use cadre_protocol::generated::{DaemonEvent, PluginCall, PluginResult};
        use serde_json::{json, Value};

        use super::StudioResult;

        pub fn reply(ctx: &dyn ReplyContext, call: &PluginCall, result: StudioResult<Value>) {
            let payload = match result {
                Ok(value) => json!({ "ok": true, "value": value }),
                Err(err) => json!({ "ok": false, "error": err }),
            };
            ctx.reply(DaemonEvent::PluginResult(PluginResult {
                r#type: PluginResult::TYPE.to_owned(),
                request_id: call.request_id.clone(),
                plugin_id: call.plugin_id.clone(),
                contribution_id: call.contribution_id.clone(),
                instance_id: call.instance_id.clone(),
                context: call.context.clone(),
                result: Some(payload),
            }));
        }

        pub fn reply_unroutable(ctx: &dyn ReplyContext, call: &PluginCall, message: &str) {
            reply(
                ctx,
                call,
                Err(super::StudioError::new("UNROUTABLE", message)),
            );
        }
    }
}

pub mod plugins {
    use std::sync::Arc;

    use cadre_fs::ReplyContext;
    use cadre_protocol::generated::PluginCall;

    pub trait ServicePlugin: Send + Sync {
        fn handle_owned_cancellation(&self, _call: &PluginCall, _ctx: &dyn ReplyContext) -> bool {
            false
        }
        fn generation(&self) -> u64;
        fn set_enabled(&self, enabled: bool);
        fn on_disconnect(&self, _connection_id: &str) {}
        fn handle_authorized(
            &self,
            call: PluginCall,
            ctx: Arc<dyn ReplyContext>,
            generation: u64,
        ) -> futures::future::BoxFuture<'static, ()>;
        fn refuse(&self, ctx: &dyn ReplyContext, call: &PluginCall, message: &str);
    }
}

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use cadre_fs::ReplyContext;
use cadre_plugin_sdk::{
    serve, CallRequest, CallResponse, DeliveredEvent, NativePlugin, PluginContext, PluginError,
    PluginManifestInfo,
};
use cadre_plugin_studio_common::{state_dir, StudioError};
use cadre_protocol::generated::{DaemonEvent, PluginCall, PluginContextRef};
use serde_json::Value;

use crate::plugins::ServicePlugin as _;

const SERVICE_ID: &str = "cadre.3d-previewer.service";

struct CaptureReply {
    connection_id: String,
    result: Mutex<Option<Value>>,
}

impl ReplyContext for CaptureReply {
    fn connection_id(&self) -> &str {
        &self.connection_id
    }

    fn reply(&self, event: DaemonEvent) {
        if let DaemonEvent::PluginResult(res) = event {
            *self.result.lock().unwrap() = res.result;
        }
    }
}

struct ThreeDPreviewerPlugin {
    router: scene_assets::Router,
}

impl ThreeDPreviewerPlugin {
    fn new() -> Self {
        let router =
            scene_assets::Router::new(asset_studio::StudioAuthorizer::kernel_ipc(), state_dir());
        router.set_enabled(true);
        Self { router }
    }
}

#[async_trait]
impl NativePlugin for ThreeDPreviewerPlugin {
    fn info(&self) -> PluginManifestInfo {
        PluginManifestInfo {
            plugin_id: scene_assets::PLUGIN_ID.into(),
            plugin_version: env!("CARGO_PKG_VERSION").into(),
            services: vec![SERVICE_ID.into()],
            hooks: Vec::new(),
        }
    }

    async fn call(
        &self,
        ctx: &PluginContext,
        req: CallRequest,
    ) -> Result<CallResponse, PluginError> {
        let base_conn = req
            .caller
            .connection_id
            .clone()
            .unwrap_or_else(|| "local".into());
        let role = match req.caller.role.as_deref() {
            Some("owner") if req.can_write => "owner",
            Some("collaborator") if req.can_write => "collaborator",
            Some("observer") => "observer",
            Some(_) if !req.can_write => "observer",
            _ => "none",
        };
        let conn = if req.caller.is_relay {
            if base_conn.starts_with("relay:") {
                format!("{base_conn}::role:{role}")
            } else {
                format!("relay:{base_conn}::role:{role}")
            }
        } else {
            format!("{base_conn}::role:{role}")
        };
        let contribution_id = req
            .caller
            .contribution_id
            .clone()
            .unwrap_or_else(|| "cadre.3d-previewer.editor".into());
        let instance_id = req
            .caller
            .instance_id
            .clone()
            .or(Some(base_conn));

        let call = PluginCall {
            r#type: PluginCall::TYPE.to_owned(),
            request_id: Some(req.id.to_string()),
            plugin_id: scene_assets::PLUGIN_ID.to_owned(),
            contribution_id,
            instance_id,
            context: PluginContextRef {
                machine_id: ctx.machine_id().unwrap_or_else(|| "local".into()),
                session_id: req.caller.session_id.clone(),
                workspace_path: Some(req.workspace.clone()),
            },
            method: req.method,
            params: Some(req.params),
        };
        let capture = Arc::new(CaptureReply {
            connection_id: conn,
            result: Mutex::new(None),
        });
        let generation = self.router.generation();
        self.router
            .handle_authorized(call, capture.clone(), generation)
            .await;

        let envelope = capture
            .result
            .lock()
            .unwrap()
            .take()
            .ok_or_else(|| PluginError::new("INTERNAL", "3D Previewer produced no reply"))?;
        if envelope.get("ok").and_then(Value::as_bool) == Some(true) {
            Ok(CallResponse::json(
                envelope.get("value").cloned().unwrap_or(Value::Null),
            ))
        } else if let Some(err_val) = envelope.get("error") {
            let err: StudioError = serde_json::from_value(err_val.clone())
                .unwrap_or_else(|_| StudioError::new("INTERNAL", err_val.to_string()));
            Err(err.into())
        } else {
            Err(PluginError::new("INTERNAL", "Malformed 3D Previewer reply"))
        }
    }

    async fn on_event(&self, _ctx: &PluginContext, event: DeliveredEvent) {
        if event.topic == "connection.closed" {
            if let Some(conn) = event.payload.get("connectionId").and_then(Value::as_str) {
                for role in ["owner", "collaborator", "observer", "none"] {
                    self.router.on_disconnect(&format!("{conn}::role:{role}"));
                    self.router
                        .on_disconnect(&format!("relay:{conn}::role:{role}"));
                }
                self.router.on_disconnect(&format!("relay:{conn}"));
                self.router.on_disconnect(conn);
            }
        }
    }
}

#[tokio::main]
async fn main() {
    if let Err(err) = serve(ThreeDPreviewerPlugin::new()).await {
        eprintln!("[cadre-plugin-3d-previewer] fatal: {err}");
        std::process::exit(1);
    }
}
