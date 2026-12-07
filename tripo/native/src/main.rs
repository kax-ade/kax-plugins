//! Native Rust plugin worker for `cadre.tripo` (`provides: ["cadre.tripo.coin-gate@1"]`).

pub mod operations;
pub mod tripo;

pub mod gear_zero_operations {
    pub use crate::operations::input;
}

pub mod http {
    pub use cadre_plugin_studio_common::http::{DaemonHttpTransport, DownloadLimits};
}

pub mod node_runtime {
    pub use cadre_plugin_studio_common::{lower_hex, sha256_hex};
}

pub mod toolbox_custody {
    pub use cadre_plugin_studio_common::toolbox_custody::check;
}

pub mod asset_studio {
    use cadre_fs::{FsAccess, FsRequester};
    pub use cadre_plugin_studio_common::{StudioError, StudioResult};
    use cadre_protocol::generated::Role;

    #[derive(Clone, Debug)]
    pub struct Workspace {
        pub root: String,
        pub role: Role,
    }

    #[derive(Clone, Default)]
    pub struct StudioAuthorizer;

    impl StudioAuthorizer {
        pub fn role_of(&self, requester: &FsRequester) -> Option<Role> {
            match requester.connection_id.split_once("::role:") {
                Some((_, "owner")) => Some(Role::Owner),
                Some((_, "collaborator")) => Some(Role::Collaborator),
                Some((_, "observer")) => Some(Role::Observer),
                _ => None,
            }
        }

        pub fn check_session_root(
            &self,
            _session_id: &str,
            requester: &FsRequester,
            expected_root: &str,
        ) -> StudioResult<()> {
            if self.role_of(requester) != Some(Role::Owner) {
                return Err(StudioError::denied(
                    "no-policy",
                    "The caller has no owner role on this machine.",
                ));
            }
            if expected_root.is_empty() || !std::path::Path::new(expected_root).is_dir() {
                return Err(StudioError::recoverable(
                    "TRIPO_SCOPE_CHANGED",
                    "The native workspace is unavailable.",
                ));
            }
            Ok(())
        }

        pub async fn resolve(
            &self,
            _session_id: &str,
            requester: &FsRequester,
            access: FsAccess,
        ) -> StudioResult<Workspace> {
            let role = self.role_of(requester).ok_or_else(|| {
                StudioError::denied("no-policy", "The caller has no role on this machine.")
            })?;
            if access == FsAccess::Write && role == Role::Observer {
                return Err(StudioError::denied(
                    "read-only",
                    "This session is read-only.",
                ));
            }
            let root = requester
                .identity
                .as_ref()
                .map(|id| id.user_id.clone())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| StudioError::denied("no-workspace", "No authorized workspace."))?;
            Ok(Workspace { root, role })
        }
    }
}

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use cadre_fs::{CallerIdentity, ReplyContext};
use cadre_plugin_sdk::{
    serve, CallRequest, CallResponse, DeliveredEvent, NativePlugin, PluginContext, PluginError,
    PluginManifestInfo,
};
use cadre_plugin_studio_common::{require_local_owner, state_dir};
use cadre_protocol::generated::{BinaryFrameHeader, DaemonEvent, PluginCall, PluginContextRef};
use serde_json::Value;

const PLUGIN_ID: &str = "cadre.tripo";
const SERVICE_ID: &str = "cadre.tripo.service";
const PROVIDES_ID: &str = "cadre.tripo.coin-gate";

struct IpcReplyContext {
    connection_id: String,
    identity: Option<CallerIdentity>,
    agent_session: Option<String>,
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

    fn reply(&self, _event: DaemonEvent) {}

    fn reply_binary(&self, _header: BinaryFrameHeader, _payload: &[u8]) {}
}

struct TripoPlugin {
    router: tripo::Router,
}

impl TripoPlugin {
    fn new() -> Self {
        let daemon_state = std::env::var_os("CADRE_DAEMON_STATE_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(state_dir);
        let http = Arc::new(http::DaemonHttpTransport::new());
        let router = tripo::Router::new(asset_studio::StudioAuthorizer, &daemon_state, http);
        router.set_enabled(true);
        Self { router }
    }
}

fn build_context_and_call(req: &CallRequest) -> (PluginCall, IpcReplyContext) {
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
    let identity = (!req.workspace.is_empty()).then(|| CallerIdentity {
        user_id: req.workspace.clone(),
        name: String::new(),
    });
    let ctx = IpcReplyContext {
        connection_id,
        identity,
        agent_session: req.caller.agent_session_id.clone(),
    };
    let contribution_id = req
        .caller
        .contribution_id
        .clone()
        .unwrap_or_else(|| SERVICE_ID.to_owned());
    let call = PluginCall {
        r#type: PluginCall::TYPE.to_owned(),
        request_id: None,
        context: PluginContextRef {
            machine_id: std::env::var("CADRE_MACHINE_ID").unwrap_or_else(|_| "local".into()),
            session_id: req.caller.session_id.clone(),
            workspace_path: (!req.workspace.is_empty()).then(|| req.workspace.clone()),
        },
        plugin_id: PLUGIN_ID.to_owned(),
        contribution_id,
        instance_id: req.caller.instance_id.clone(),
        method: req.method.clone(),
        params: Some(req.params.clone()),
    };
    (call, ctx)
}

fn authorize_coin_gate_call(
    req: &CallRequest,
) -> Result<(PluginCall, IpcReplyContext), PluginError> {
    if let Some(caller_plugin) = req.caller_plugin.as_deref() {
        if caller_plugin != "cadre.gear-zero-assets"
            || req.caller.is_relay
            || req.caller.role.as_deref() != Some("owner")
            || !req.can_write
        {
            return Err(PluginError::new(
                "DENIED:local-only",
                "Tripo coin gate checks require a local owner sibling call from Gear Zero Assets.",
            ));
        }
        let mut synthesized = req.clone();
        if let Some(ctx_obj) = req.params.get("context") {
            if synthesized.caller.session_id.is_none() {
                synthesized.caller.session_id = ctx_obj
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
            }
            if synthesized.workspace.is_empty() {
                if let Some(ws) = ctx_obj.get("workspacePath").and_then(Value::as_str) {
                    synthesized.workspace = ws.to_owned();
                }
            }
        }
        Ok(build_context_and_call(&synthesized))
    } else {
        require_local_owner(
            req,
            "local-only",
            "Tripo membership requires this machine's local owner connection.",
        )?;
        Ok(build_context_and_call(req))
    }
}

fn extract_coin_gate_args(req: &CallRequest) -> Result<(&str, &str, Value), PluginError> {
    let server = req
        .params
        .get("server")
        .and_then(Value::as_str)
        .ok_or_else(|| PluginError::new("INVALID_PARAMS", "missing `server`"))?;
    let zero_account = req
        .params
        .get("zeroAccount")
        .or_else(|| req.params.get("accountId"))
        .and_then(Value::as_str)
        .ok_or_else(|| PluginError::new("INVALID_PARAMS", "missing `zeroAccount`"))?;
    let inner_params = req.params.get("params").cloned().unwrap_or(Value::Null);
    Ok((server, zero_account, inner_params))
}

#[async_trait]
impl NativePlugin for TripoPlugin {
    fn info(&self) -> PluginManifestInfo {
        PluginManifestInfo {
            plugin_id: PLUGIN_ID.into(),
            plugin_version: env!("CARGO_PKG_VERSION").into(),
            services: vec![SERVICE_ID.into(), PROVIDES_ID.into()],
            hooks: Vec::new(),
        }
    }

    async fn call(
        &self,
        _ctx: &PluginContext,
        req: CallRequest,
    ) -> Result<CallResponse, PluginError> {
        if req.method == "coin.gate.check" {
            let (call, reply_ctx) = authorize_coin_gate_call(&req)?;
            let (server, zero_account, inner_params) = extract_coin_gate_args(&req)?;
            let value = match self
                .router
                .coin_gate_verify(&call, &reply_ctx, &inner_params, server, zero_account)
                .await
            {
                Ok(allowed) => allowed,
                Err(err) => serde_json::json!({
                    "allowed": false,
                    "code": err.code,
                    "message": err.message,
                }),
            };
            return Ok(CallResponse::json(value));
        }
        if req.caller_plugin.is_some() {
            return Err(PluginError::new(
                "DENIED:ui-only",
                "Tripo UI methods are restricted to authorized local owner frames.",
            ));
        }
        require_local_owner(
            &req,
            "local-only",
            "Tripo membership requires this machine's local owner connection.",
        )?;
        let (call, reply_ctx) = build_context_and_call(&req);
        let gen = self.router.generation();
        let value = self
            .router
            .answer(&call, &reply_ctx, gen)
            .await
            .map_err(PluginError::from)?;
        Ok(CallResponse::json(value))
    }

    async fn on_event(&self, _ctx: &PluginContext, event: DeliveredEvent) {
        if event.topic == "connection.closed" {
            if let Some(conn) = event.payload.get("connectionId").and_then(Value::as_str) {
                let base = conn.split("::role:").next().unwrap_or(conn);
                let unprefixed = base.strip_prefix("relay:").unwrap_or(base);
                for prefix in [unprefixed.to_owned(), format!("relay:{unprefixed}")] {
                    self.router.on_disconnect(&prefix);
                    for role in ["owner", "collaborator", "observer", "none"] {
                        self.router.on_disconnect(&format!("{prefix}::role:{role}"));
                    }
                }
            }
        }
    }
}

#[tokio::main]
async fn main() {
    if let Err(err) = serve(TripoPlugin::new()).await {
        eprintln!("cadre-plugin-tripo exited with error: {err}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod ipc_tests {
    use super::*;
    use serde_json::json;

    fn sample_req(caller_plugin: Option<&str>) -> CallRequest {
        let mut req = CallRequest {
            id: 1,
            method: "coin.gate.check".into(),
            workspace: "/game".into(),
            can_write: true,
            params: json!({
                "server": "https://gearzero.ai",
                "accountId": "gz-1",
                "params": {"operation": "tripo.text"},
                "context": {"sessionId": "chat-1", "workspacePath": "/game"}
            }),
            blob: Vec::new(),
            secret: None,
            caller_plugin: caller_plugin.map(str::to_owned),
            caller: Default::default(),
        };
        req.caller.session_id = Some("chat-1".into());
        req.caller.connection_id = Some("local-1".into());
        req.caller.instance_id = Some("pane-1".into());
        req.caller.contribution_id = Some("cadre.gear-zero-assets.editor".into());
        req.caller.role = Some("owner".into());
        req
    }

    #[test]
    fn coin_gate_accepts_gear_zero_sibling_with_contribution_id_and_account_id() {
        let req = sample_req(Some("cadre.gear-zero-assets"));
        let (call, _ctx) = authorize_coin_gate_call(&req).expect("sibling authorized");
        assert_eq!(call.context.session_id.as_deref(), Some("chat-1"));
        let (server, zero_account, _) = extract_coin_gate_args(&req).expect("args extracted");
        assert_eq!(server, "https://gearzero.ai");
        assert_eq!(zero_account, "gz-1");
    }

    #[test]
    fn coin_gate_refuses_relay_non_owner_or_other_sibling_plugin() {
        let mut relay = sample_req(Some("cadre.gear-zero-assets"));
        relay.caller.is_relay = true;
        assert_eq!(
            authorize_coin_gate_call(&relay).err().unwrap().code,
            "DENIED:local-only"
        );

        let mut observer = sample_req(Some("cadre.gear-zero-assets"));
        observer.caller.role = Some("observer".into());
        assert_eq!(
            authorize_coin_gate_call(&observer).err().unwrap().code,
            "DENIED:local-only"
        );

        let other = sample_req(Some("cadre.game-design"));
        assert_eq!(
            authorize_coin_gate_call(&other).err().unwrap().code,
            "DENIED:local-only"
        );
    }
}
