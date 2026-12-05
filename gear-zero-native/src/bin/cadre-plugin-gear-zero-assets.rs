//! Native Rust plugin worker for `cadre.gear-zero-assets`.

use std::sync::Arc;

use async_trait::async_trait;
use cadre_plugin_gear_zero::asset_studio::StudioAuthorizer;
use cadre_plugin_gear_zero::build_execution::router::Router as FundingRouter;
use cadre_plugin_gear_zero::gear_zero_assets::Router as AssetsRouter;
use cadre_plugin_gear_zero::gear_zero_sync::Router as SyncRouter;
use cadre_plugin_gear_zero::plugins::ServicePlugin;
use cadre_plugin_gear_zero::{default_state_dir, ipc_shim, BusClient};
use cadre_plugin_sdk::{
    serve, CallRequest, CallResponse, DeliveredEvent, NativePlugin, PluginContext, PluginError,
    PluginManifestInfo,
};

const PLUGIN_ID: &str = "cadre.gear-zero-assets";
const DEFAULT_CONTRIBUTION: &str = "cadre.gear-zero-assets.service";

struct GearZeroAssetsPlugin {
    bus: Arc<BusClient>,
    router: AssetsRouter,
}

impl GearZeroAssetsPlugin {
    fn new() -> Self {
        let bus = Arc::new(BusClient::new());
        let sync = SyncRouter::new(StudioAuthorizer::bus(Arc::clone(&bus)), default_state_dir());
        let router = sync
            .assets_router()
            .with_tripo_bus(Arc::clone(&bus))
            .with_builds(FundingRouter::bus(Arc::clone(&bus)));
        router.set_enabled(true);
        Self { bus, router }
    }
}

#[async_trait]
impl NativePlugin for GearZeroAssetsPlugin {
    fn info(&self) -> PluginManifestInfo {
        PluginManifestInfo {
            plugin_id: PLUGIN_ID.to_owned(),
            plugin_version: "0.6.0".to_owned(),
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
        }
    }
}

#[tokio::main]
async fn main() {
    if let Err(err) = serve(GearZeroAssetsPlugin::new()).await {
        eprintln!("[cadre-plugin-gear-zero-assets] fatal: {err}");
        std::process::exit(1);
    }
}
