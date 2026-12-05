//! Hybrid native Rust plugin worker for `cadre.game-design`.
//!
//! Handles `film.*` (Web move filming with supervised Chrome + Node film worker) natively in Rust
//! and forwards all other Game Design methods to the bundled `service/service.mjs` helper over IPC
//! v1, resolving Node through the kernel `cadre.runtime` service.

pub mod move_films;

use std::path::PathBuf;

use async_trait::async_trait;
use cadre_plugin_sdk::{
    serve, CallRequest, CallResponse, NativePlugin, PluginContext, PluginError, PluginManifestInfo,
};
use cadre_plugin_studio_common::godot_discovery;
use cadre_plugin_studio_common::node_supervisor::{resolve_node_executable, NodeServiceSupervisor};
use cadre_plugin_studio_common::state_dir;
use serde_json::Value;

const PLUGIN_ID: &str = "cadre.game-design";
const SERVICE_ID: &str = "cadre.game-design.service";

struct GameDesignPlugin {
    move_films: move_films::Manager,
    supervisor: NodeServiceSupervisor,
}

impl GameDesignPlugin {
    fn new() -> Self {
        let daemon_state = std::env::var_os("CADRE_DAEMON_STATE_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(state_dir);
        Self {
            move_films: move_films::Manager::new(daemon_state),
            supervisor: NodeServiceSupervisor::new("service.mjs"),
        }
    }
}

#[async_trait]
impl NativePlugin for GameDesignPlugin {
    fn info(&self) -> PluginManifestInfo {
        PluginManifestInfo {
            plugin_id: PLUGIN_ID.into(),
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
        if move_films::Manager::handles(PLUGIN_ID, &req.method) {
            if let Ok(node) = resolve_node_executable(ctx).await {
                self.move_films.set_node_path(node);
            }
            let is_owner = !req.caller.is_relay && req.caller.role.as_deref() == Some("owner");
            let value = self
                .move_films
                .call(&req.workspace, is_owner, &req.method, req.params)
                .await
                .map_err(PluginError::from)?;
            return Ok(CallResponse::json(value));
        }

        let mut config = req.caller.settings.as_object().cloned().unwrap_or_default();
        let has_godot = config
            .get("godotPath")
            .and_then(Value::as_str)
            .is_some_and(|p| !p.trim().is_empty());
        if !has_godot {
            if let Some(godot) = godot_discovery::detect_cached().into_iter().next() {
                config.insert("godotPath".into(), Value::String(godot));
            }
        }
        let can_capture = !req.caller.is_relay && req.caller.role.as_deref() == Some("owner");
        let mut body = serde_json::json!({
            "config": config,
            "params": req.params,
            "canCapture": can_capture,
        });
        if let Some(session_id) = req.caller.session_id.as_deref() {
            body["sessionId"] = Value::String(session_id.to_owned());
        }
        let reply = self
            .supervisor
            .call(
                ctx,
                &req.method,
                &req.workspace,
                req.can_write,
                body,
                req.blob,
                req.secret,
            )
            .await
            .map_err(PluginError::from)?;
        Ok(CallResponse {
            value: reply.value,
            blob: reply.blob,
        })
    }
}

impl Drop for GameDesignPlugin {
    fn drop(&mut self) {
        self.move_films.cancel_all();
    }
}

#[tokio::main]
async fn main() {
    if let Err(err) = serve(GameDesignPlugin::new()).await {
        eprintln!("cadre-plugin-game-design exited with error: {err}");
        std::process::exit(1);
    }
}
