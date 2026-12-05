//! Native Rust plugin worker for `cadre.project-coordinator`.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use cadre_plugin_orchestration::asset_studio::StudioAuthorizer;
use cadre_plugin_orchestration::coordinator::router::Router;
use cadre_plugin_orchestration::plugins::ServicePlugin;
use cadre_plugin_orchestration::{ipc_shim, BusSessionClient, SessionHub};
use cadre_plugin_sdk::{
    serve, CallRequest, CallResponse, DeliveredEvent, NativePlugin, PluginContext, PluginError,
    PluginManifestInfo,
};

const PLUGIN_ID: &str = "cadre.project-coordinator";
const DEFAULT_CONTRIBUTION: &str = "cadre.project-coordinator.service";

fn config_dir() -> PathBuf {
    std::env::var_os("CADRE_CONFIG_DIR")
        .or_else(|| std::env::var_os("CADRE_DAEMON_STATE_DIR"))
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("cadre-config"))
}

struct CoordinatorPlugin {
    bus: Arc<BusSessionClient>,
    router: Router,
}

impl CoordinatorPlugin {
    fn new() -> Self {
        let bus = Arc::new(BusSessionClient::new());
        let router = Router::new(
            StudioAuthorizer::bus(Arc::clone(&bus)),
            SessionHub::bus(Arc::clone(&bus)),
            config_dir(),
        );
        router.set_enabled(true);
        Self { bus, router }
    }
}

#[async_trait]
impl NativePlugin for CoordinatorPlugin {
    fn info(&self) -> PluginManifestInfo {
        PluginManifestInfo {
            plugin_id: PLUGIN_ID.to_owned(),
            plugin_version: "0.2.0".to_owned(),
            services: vec![PLUGIN_ID.to_owned()],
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
            if let Some(conn) = event
                .payload
                .get("connectionId")
                .and_then(serde_json::Value::as_str)
            {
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
    if let Err(err) = serve(CoordinatorPlugin::new()).await {
        eprintln!("[cadre-plugin-project-coordinator] fatal: {err}");
        std::process::exit(1);
    }
}
