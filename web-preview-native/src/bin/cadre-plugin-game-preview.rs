//! Native Rust plugin worker for `cadre.game-preview`.
//!
//! Uses `cadre.sessions` (`worktree.lock` / `worktree.unlock`) for exclusive worktree custody
//! and `cadre.phone-check.playtest@1` for automatic post-build playtest triggers.

use cadre_plugin_sdk::serve;

#[cfg(any(target_os = "macos", windows))]
mod desktop {
    use std::path::Path;
    use std::sync::{Arc, OnceLock};

    use async_trait::async_trait;
    use cadre_plugin_sdk::{
        CallRequest, CallResponse, DeliveredEvent, NativePlugin, PluginContext, PluginError,
        PluginManifestInfo,
    };
    use cadre_plugin_studio_common::StudioError;
    use cadre_plugin_web_preview::asset_studio::StudioAuthorizer;
    use cadre_plugin_web_preview::ipc_shim;
    use cadre_plugin_web_preview::web_preview::router::Router;
    use cadre_plugin_web_preview::{
        PostbuildHook, PostbuildRequest, WorktreeGuard, WorktreeLocker,
    };
    use serde_json::json;

    const PLUGIN_ID: &str = "cadre.game-preview";
    const SERVICE_ID: &str = "cadre.game-preview.service";
    const PLAYTEST_SERVICE_ID: &str = "cadre.phone-check.playtest@1";

    struct KernelWorktreeGuard {
        ctx: PluginContext,
        runtime: tokio::runtime::Handle,
        lease_id: String,
    }

    impl Drop for KernelWorktreeGuard {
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

    struct KernelWorktreeLocker {
        ctx: PluginContext,
    }

    #[async_trait]
    impl WorktreeLocker for KernelWorktreeLocker {
        async fn exclusive_worktree(&self, path: &Path) -> Result<WorktreeGuard, String> {
            let ctx = self.ctx.clone();
            let path_str = path.to_string_lossy().into_owned();
            let runtime = tokio::runtime::Handle::current();
            let (tx, rx) = tokio::sync::oneshot::channel::<Result<String, String>>();
            // Run lock acquisition in a spawned task so that if the caller cancels mid-flight
            // after the kernel already granted a lease, we immediately unlock the orphan lease.
            tokio::spawn(async move {
                let res = ctx
                    .call_service(
                        "cadre.sessions",
                        "worktree.lock",
                        json!({ "path": path_str }),
                    )
                    .await
                    .map_err(|err| err.to_string())
                    .and_then(|res| {
                        res.value
                            .get("leaseId")
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.is_empty())
                            .map(ToOwned::to_owned)
                            .ok_or_else(|| "Kernel worktree.lock returned no leaseId.".to_owned())
                    });
                match res {
                    Ok(lease_id) => {
                        if tx.send(Ok(lease_id.clone())).is_err() {
                            let _ = ctx
                                .call_service(
                                    "cadre.sessions",
                                    "worktree.unlock",
                                    json!({ "leaseId": lease_id }),
                                )
                                .await;
                        }
                    }
                    Err(err) => {
                        let _ = tx.send(Err(err));
                    }
                }
            });
            let lease_id = rx
                .await
                .map_err(|_| "Worktree lock task terminated unexpectedly.".to_owned())??;
            Ok(Box::new(KernelWorktreeGuard {
                ctx: self.ctx.clone(),
                runtime,
                lease_id,
            }))
        }
    }

    struct BusPostbuildHook {
        ctx: PluginContext,
    }

    #[async_trait]
    impl PostbuildHook for BusPostbuildHook {
        async fn trigger_after_build(&self, req: PostbuildRequest) -> Result<(), String> {
            let enabled = match self
                .ctx
                .call_service(
                    PLAYTEST_SERVICE_ID,
                    "playtest.postbuild.enabled",
                    json!({ "workspace": req.workspace }),
                )
                .await
            {
                Ok(res) => res
                    .value
                    .get("enabled")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
                Err(_) => return Ok(()),
            };
            if !enabled {
                return Ok(());
            }
            let params = serde_json::to_value(req).map_err(|e| e.to_string())?;
            self.ctx
                .call_service(PLAYTEST_SERVICE_ID, "playtest.postbuild.trigger", params)
                .await
                .map(|_| ())
                .map_err(|err| err.to_string())
        }
    }

    pub struct GamePreviewPlugin {
        router: OnceLock<Router>,
    }

    impl GamePreviewPlugin {
        pub fn new() -> Self {
            Self {
                router: OnceLock::new(),
            }
        }

        fn ensure_router(&self, ctx: &PluginContext) -> &Router {
            self.router.get_or_init(|| {
                let router = Router::new(StudioAuthorizer)
                    .with_writer_manager(Arc::new(KernelWorktreeLocker { ctx: ctx.clone() }))
                    .with_postbuild_hook(Arc::new(BusPostbuildHook { ctx: ctx.clone() }));
                router.set_enabled(true);
                router
            })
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
    impl NativePlugin for GamePreviewPlugin {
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
            let router = self.ensure_router(ctx);
            let (call, reply_ctx) =
                ipc_shim::from_request(PLUGIN_ID, "cadre.game-preview.editor", &req);
            let value = router
                .call_ipc(&call, &reply_ctx)
                .await
                .map_err(studio_err)?;
            Ok(CallResponse::json(value))
        }

        async fn on_event(&self, _ctx: &PluginContext, event: DeliveredEvent) {
            if event.topic == "connection.closed" {
                if let (Some(router), Some(conn_id)) = (
                    self.router.get(),
                    event.payload.get("connectionId").and_then(|v| v.as_str()),
                ) {
                    router.on_disconnect(conn_id);
                }
            }
        }
    }

    impl Drop for GamePreviewPlugin {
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

    pub struct GamePreviewPlugin;

    impl GamePreviewPlugin {
        pub fn new() -> Self {
            Self
        }
    }

    #[async_trait]
    impl NativePlugin for GamePreviewPlugin {
        fn info(&self) -> PluginManifestInfo {
            PluginManifestInfo {
                plugin_id: "cadre.game-preview".into(),
                plugin_version: env!("CARGO_PKG_VERSION").into(),
                services: vec!["cadre.game-preview.service".into()],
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
                "Game Preview is only supported on macOS and Windows.",
            ))
        }
    }
}

#[cfg(any(target_os = "macos", windows))]
use desktop::GamePreviewPlugin;
#[cfg(not(any(target_os = "macos", windows)))]
use unsupported::GamePreviewPlugin;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    serve(GamePreviewPlugin::new()).await?;
    Ok(())
}
