//! Native Rust plugin worker for `cadre.phone-check`.
//!
//! Serves both the UI contribution (`cadre.phone-check.service`) and the internal
//! inter-plugin ServiceBus contract (`cadre.phone-check.playtest@1`).

use cadre_plugin_sdk::serve;

#[cfg(any(target_os = "macos", windows))]
mod desktop {
    use std::path::PathBuf;
    use std::sync::{Arc, OnceLock};

    use async_trait::async_trait;
    use cadre_plugin_sdk::{
        CallRequest, CallResponse, NativePlugin, PluginContext, PluginError, PluginManifestInfo,
    };
    use cadre_plugin_studio_common::{state_dir, StudioError};
    use cadre_plugin_web_preview::asset_studio::StudioAuthorizer;
    use cadre_plugin_web_preview::ipc_shim;
    use cadre_plugin_web_preview::node_runtime::NodeRuntimeStore;
    use cadre_plugin_web_preview::plugins::packages::ServiceEntry;
    use cadre_plugin_web_preview::web_preview::hidden_playtest::{Router, Store};
    use serde_json::json;

    const PLUGIN_ID: &str = "cadre.phone-check";
    const SERVICE_ID: &str = "cadre.phone-check.service";
    const PLAYTEST_SERVICE_ID: &str = "cadre.phone-check.playtest@1";

    pub struct PhoneCheckPlugin {
        router: OnceLock<Router>,
        node_store: Arc<NodeRuntimeStore>,
    }

    impl PhoneCheckPlugin {
        pub fn new() -> Self {
            Self {
                router: OnceLock::new(),
                node_store: Arc::new(NodeRuntimeStore::new()),
            }
        }

        fn ensure_router(&self) -> Result<&Router, PluginError> {
            if let Some(router) = self.router.get() {
                return Ok(router);
            }
            let config_dir = std::env::var_os("CADRE_CONFIG_DIR")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(state_dir);
            let store = Store::new(&config_dir);
            let machine = std::env::var("CADRE_MACHINE_ID").unwrap_or_else(|_| "local".into());
            let locate: cadre_plugin_web_preview::asset_studio::supervisor::ServiceLocator =
                Arc::new(|| {
                    let pkg = std::env::var_os("CADRE_PLUGIN_PACKAGE_DIR")
                        .filter(|v| !v.is_empty())
                        .map(PathBuf::from)?;
                    let script = pkg.join("service").join("browser-dependencies.mjs");
                    script.is_file().then(|| ServiceEntry {
                        cwd: pkg.join("service"),
                        script,
                    })
                });
            let router = Router::new(
                StudioAuthorizer,
                store,
                Arc::clone(&self.node_store),
                locate,
                machine,
            );
            router.set_enabled(true);
            let _ = self.router.set(router);
            Ok(self.router.get().expect("router initialized"))
        }

        async fn refresh_node(&self, ctx: &PluginContext) {
            if self.node_store.resolve().node.is_some() {
                return;
            }
            if let Ok(res) = ctx
                .call_service("cadre.runtime", "node.resolve", json!({}))
                .await
            {
                if let Some(path) = res.value.get("path").and_then(|v| v.as_str()) {
                    if !path.is_empty() {
                        self.node_store.set_path(PathBuf::from(path));
                    }
                }
            }
        }
    }

    fn studio_err(err: StudioError) -> PluginError {
        if let Some(reason) = err.denial {
            PluginError::new(format!("DENIED:{reason}"), err.message)
        } else if err.recoverable {
            PluginError::new(err.code, err.message).retryable()
        } else {
            PluginError::new(err.code, err.message)
        }
    }

    #[async_trait]
    impl NativePlugin for PhoneCheckPlugin {
        fn info(&self) -> PluginManifestInfo {
            PluginManifestInfo {
                plugin_id: PLUGIN_ID.into(),
                plugin_version: env!("CARGO_PKG_VERSION").into(),
                services: vec![SERVICE_ID.into(), PLAYTEST_SERVICE_ID.into()],
                hooks: Vec::new(),
            }
        }

        async fn call(
            &self,
            ctx: &PluginContext,
            req: CallRequest,
        ) -> Result<CallResponse, PluginError> {
            let router = self.ensure_router()?;
            if matches!(
                req.method.as_str(),
                "start" | "playtest.postbuild.trigger"
            ) {
                self.refresh_node(ctx).await;
            }
            if req.method.starts_with("playtest.") {
                // Only kernel-authorized inter-plugin callers (never webview UI frames)
                // may invoke the internal `cadre.phone-check.playtest@1` surface.
                if req.caller_plugin.is_none() || req.caller.contribution_id.is_some() {
                    return Err(PluginError::new(
                        "DENIED:internal-only",
                        "Playtest bus methods are restricted to authorized sibling plugins.",
                    ));
                }
                if req.method == "playtest.postbuild.trigger"
                    && req.caller_plugin.as_deref() != Some("cadre.game-preview")
                {
                    return Err(PluginError::new(
                        "DENIED:caller-not-allowed",
                        "Only Game Preview may trigger postbuild playtests.",
                    ));
                }
                let value = router
                    .handle_playtest_bus(&req.method, &req.params)
                    .await
                    .map_err(studio_err)?;
                return Ok(CallResponse::json(value));
            }
            let (call, reply_ctx) =
                ipc_shim::from_request(PLUGIN_ID, "cadre.phone-check.editor", &req);
            let generation = router.generation();
            let value = router
                .answer(&call, &reply_ctx, generation)
                .await
                .map_err(studio_err)?;
            Ok(CallResponse::json(value))
        }
    }

    impl Drop for PhoneCheckPlugin {
        fn drop(&mut self) {
            if let Some(router) = self.router.get() {
                router.set_enabled(false);
            }
        }
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod unsupported {
    use async_trait::async_trait;
    use cadre_plugin_sdk::{
        CallRequest, CallResponse, NativePlugin, PluginContext, PluginError, PluginManifestInfo,
    };

    pub struct PhoneCheckPlugin;

    impl PhoneCheckPlugin {
        pub fn new() -> Self {
            Self
        }
    }

    #[async_trait]
    impl NativePlugin for PhoneCheckPlugin {
        fn info(&self) -> PluginManifestInfo {
            PluginManifestInfo {
                plugin_id: "cadre.phone-check".into(),
                plugin_version: env!("CARGO_PKG_VERSION").into(),
                services: vec![
                    "cadre.phone-check.service".into(),
                    "cadre.phone-check.playtest@1".into(),
                ],
                hooks: Vec::new(),
            }
        }

        async fn call(
            &self,
            _ctx: &PluginContext,
            _req: CallRequest,
        ) -> Result<CallResponse, PluginError> {
            Err(PluginError::new(
                "UNSUPPORTED_PLATFORM",
                "Phone Check is only supported on macOS and Windows.",
            ))
        }
    }
}

#[cfg(any(target_os = "macos", windows))]
use desktop::PhoneCheckPlugin;
#[cfg(not(any(target_os = "macos", windows)))]
use unsupported::PhoneCheckPlugin;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    serve(PhoneCheckPlugin::new()).await?;
    Ok(())
}
