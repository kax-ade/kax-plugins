//! Native Rust plugin worker for `cadre.game-build` (`provides: ["cadre.game-build.funding"]`).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use cadre_plugin_orchestration::asset_studio::StudioAuthorizer;
use cadre_plugin_orchestration::build_execution::router::Router;
use cadre_plugin_orchestration::plugins::ServicePlugin;
use cadre_plugin_orchestration::{ipc_shim, BusSessionClient, SessionHub};
use cadre_plugin_sdk::{
    serve, CallRequest, CallResponse, DeliveredEvent, NativePlugin, PluginContext, PluginError,
    PluginManifestInfo,
};
use serde_json::{json, Value};

const PLUGIN_ID: &str = "cadre.game-build";
const PROVIDES_ID: &str = "cadre.game-build.funding";
const DEFAULT_CONTRIBUTION: &str = "cadre.game-build.execution-service";

fn config_dir() -> PathBuf {
    std::env::var_os("CADRE_CONFIG_DIR")
        .or_else(|| std::env::var_os("CADRE_DAEMON_STATE_DIR"))
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("cadre-config"))
}

struct GameBuildPlugin {
    bus: Arc<BusSessionClient>,
    router: Router,
}

impl GameBuildPlugin {
    fn new() -> Self {
        let bus = Arc::new(BusSessionClient::new());
        let cfg = config_dir();
        let router = Router::new(
            StudioAuthorizer::bus(Arc::clone(&bus)),
            SessionHub::bus(Arc::clone(&bus)),
            cfg.clone(),
        );
        #[cfg(any(target_os = "macos", windows))]
        let router = router.with_bus_proofs(
            cadre_plugin_orchestration::build_execution::proofs::HiddenReceiptStore::new(&cfg),
            Arc::clone(&bus),
            Arc::new(cadre_plugin_orchestration::providers::ProvidersStore::new(
                cfg,
            )),
        );
        router.set_enabled(true);
        Self { bus, router }
    }

    async fn handle_funding_bus_call(&self, req: &CallRequest) -> Result<Value, PluginError> {
        let caller = req.caller_plugin.as_deref();
        if caller != Some("cadre.gear-zero-assets") {
            return Err(PluginError::forbidden(
                "cadre.game-build.funding is restricted to cadre.gear-zero-assets",
            ));
        }
        match req.method.as_str() {
            "funding.list" => {
                let root = req
                    .params
                    .get("root")
                    .and_then(Value::as_str)
                    .ok_or_else(|| PluginError::invalid_params("missing `root`"))?;
                let owner = req
                    .params
                    .get("owner")
                    .and_then(Value::as_str)
                    .ok_or_else(|| PluginError::invalid_params("missing `owner`"))?;
                let machine_id = req
                    .params
                    .get("machineId")
                    .and_then(Value::as_str)
                    .ok_or_else(|| PluginError::invalid_params("missing `machineId`"))?;
                let rows = self
                    .router
                    .funding_builds(Path::new(root), owner, machine_id)
                    .map_err(|e| PluginError::new("BUILD_ALLOWANCE_UNAVAILABLE", e))?;
                Ok(json!({ "builds": rows }))
            }
            "funding.resolve" => {
                let root = req
                    .params
                    .get("root")
                    .and_then(Value::as_str)
                    .ok_or_else(|| PluginError::invalid_params("missing `root`"))?;
                let machine_id = req
                    .params
                    .get("machineId")
                    .and_then(Value::as_str)
                    .ok_or_else(|| PluginError::invalid_params("missing `machineId`"))?;
                let is_agent = req
                    .params
                    .get("isAgent")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let resolved = if is_agent {
                    let session = req
                        .params
                        .get("session")
                        .and_then(Value::as_str)
                        .ok_or_else(|| PluginError::invalid_params("missing `session`"))?;
                    self.router
                        .funding_for_agent(Path::new(root), session, machine_id)
                } else {
                    let owner = req
                        .params
                        .get("owner")
                        .and_then(Value::as_str)
                        .ok_or_else(|| PluginError::invalid_params("missing `owner`"))?;
                    let session = req.params.get("session").and_then(Value::as_str);
                    let selected = match req.params.get("selectedRunId") {
                        None | Some(Value::Null) => None,
                        Some(Value::String(s)) if !s.is_empty() => {
                            Some(uuid::Uuid::parse_str(s).map_err(|_| {
                                PluginError::invalid_params("invalid `selectedRunId`")
                            })?)
                        }
                        _ => return Err(PluginError::invalid_params("invalid `selectedRunId`")),
                    };
                    self.router
                        .funding(Path::new(root), session, owner, machine_id, selected)
                }
                .map_err(|e| PluginError::new("BUILD_ALLOWANCE_UNAVAILABLE", e))?;
                let value = resolved.map(|f| {
                    json!({
                        "identity": f.identity,
                        "project": f.project,
                        "title": f.title,
                        "task": f.task,
                        "session": f.session,
                        "cwd": f.cwd,
                    })
                });
                Ok(json!({ "funding": value }))
            }
            "funding.check" => {
                let root = req
                    .params
                    .get("root")
                    .and_then(Value::as_str)
                    .ok_or_else(|| PluginError::invalid_params("missing `root`"))?;
                let machine_id = req
                    .params
                    .get("machineId")
                    .and_then(Value::as_str)
                    .ok_or_else(|| PluginError::invalid_params("missing `machineId`"))?;
                let admit = req
                    .params
                    .get("admit")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let is_agent = req
                    .params
                    .get("isAgent")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let expected_run = match req.params.get("selectedRunId") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(s)) if !s.is_empty() => Some(
                        uuid::Uuid::parse_str(s)
                            .map_err(|_| PluginError::invalid_params("invalid `selectedRunId`"))?,
                    ),
                    _ => return Err(PluginError::invalid_params("invalid `selectedRunId`")),
                };
                let resolved = if is_agent {
                    let session = req
                        .params
                        .get("session")
                        .and_then(Value::as_str)
                        .ok_or_else(|| PluginError::invalid_params("missing `session`"))?;
                    self.router
                        .funding_for_agent(Path::new(root), session, machine_id)
                } else {
                    let owner = req
                        .params
                        .get("owner")
                        .and_then(Value::as_str)
                        .ok_or_else(|| PluginError::invalid_params("missing `owner`"))?;
                    let session = req.params.get("session").and_then(Value::as_str);
                    self.router
                        .funding(Path::new(root), session, owner, machine_id, expected_run)
                }
                .map_err(|e| PluginError::new("BUILD_ALLOWANCE_UNAVAILABLE", e))?;
                let Some(funding) = resolved else {
                    return Err(PluginError::new(
                        "BUILD_ALLOWANCE_UNAVAILABLE",
                        "No matching native build allowance was found.",
                    ));
                };
                if let Some(expected_id) = expected_run {
                    if funding.identity.run != expected_id {
                        return Err(PluginError::new(
                            "BUILD_ALLOWANCE_UNAVAILABLE",
                            "Resolved native build identity does not match expected run.",
                        ));
                    }
                }
                if admit {
                    let _lease = funding
                        .lease()
                        .await
                        .map_err(|e| PluginError::new("BUILD_ALLOWANCE_UNAVAILABLE", e))?;
                    let _dispatch = funding.dispatch_guard();
                    funding
                        .check(true)
                        .map_err(|e| PluginError::new("BUILD_ALLOWANCE_UNAVAILABLE", e))?;
                } else {
                    funding
                        .check(false)
                        .map_err(|e| PluginError::new("BUILD_ALLOWANCE_UNAVAILABLE", e))?;
                }
                Ok(json!({ "ok": true }))
            }
            other => Err(PluginError::unknown_method(other)),
        }
    }
}

#[async_trait]
impl NativePlugin for GameBuildPlugin {
    fn info(&self) -> PluginManifestInfo {
        PluginManifestInfo {
            plugin_id: PLUGIN_ID.to_owned(),
            plugin_version: "0.4.0".to_owned(),
            services: vec![PLUGIN_ID.to_owned(), PROVIDES_ID.to_owned()],
            hooks: Vec::new(),
        }
    }

    async fn call(
        &self,
        ctx: &PluginContext,
        req: CallRequest,
    ) -> Result<CallResponse, PluginError> {
        self.bus.bind(ctx);
        self.bus.refresh_summaries().await;
        if req.method.starts_with("funding.") {
            let value = self.handle_funding_bus_call(&req).await?;
            return Ok(CallResponse::json(value));
        }
        let (call, reply_ctx) =
            ipc_shim::from_request_with_ctx(PLUGIN_ID, DEFAULT_CONTRIBUTION, ctx, &req);
        let reply_ctx = Arc::new(reply_ctx);
        let generation = self.router.generation();
        self.router
            .handle_authorized(
                call,
                Arc::clone(&reply_ctx) as Arc<dyn cadre_fs::ReplyContext>,
                generation,
            )
            .await;
        match reply_ctx.take_result() {
            Ok(value) => Ok(CallResponse::json(value)),
            Err((code, message, recoverable, _denial)) => {
                let mut err = PluginError::new(code, message);
                err.retryable = recoverable;
                Err(err)
            }
        }
    }

    async fn on_event(&self, _ctx: &PluginContext, event: DeliveredEvent) {
        if event.topic == "connection.closed" {
            if let Some(conn) = event.payload.get("connectionId").and_then(Value::as_str) {
                for id in ipc_shim::disconnect_ids(conn) {
                    self.router.on_disconnect(&id);
                }
            }
            return;
        }
        self.bus.deliver_bus_event(&event.topic, &event.payload);
    }
}

#[tokio::main]
async fn main() {
    if let Err(err) = serve(GameBuildPlugin::new()).await {
        eprintln!("[cadre-plugin-game-build] fatal: {err}");
        std::process::exit(1);
    }
}
