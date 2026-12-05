//! Native Rust plugin worker for `cadre.git-panel` (`provides: ["cadre.vcs@1"]`).
//!
//! Serves per-file VCS status (`fileStatus`) as well as full session Git inspection (`summary`,
//! `diff`, `remote`), reading session commit attribution exclusively through the kernel
//! `cadre.history` service on the `ServiceBus`.

pub mod file_status;
pub mod git_view;
pub mod session_commits;

use std::path::Path;

use async_trait::async_trait;
use cadre_plugin_sdk::{
    serve, CallRequest, CallResponse, NativePlugin, PluginContext, PluginError, PluginManifestInfo,
};
use cadre_protocol::generated::{SessionHistoryEvent, VcsDiffCmd, VcsRemoteCmd, VcsSummaryCmd};
use serde_json::{json, Value};

use git_view::GitView;
use session_commits::{committed_shas, SessionEvidence};

const PLUGIN_ID: &str = "cadre.git-panel";
const SERVICE_ID: &str = "cadre.git-panel.status";
const PROVIDES_ID: &str = "cadre.vcs@1";

struct GitPanelPlugin {
    view: GitView,
}

impl GitPanelPlugin {
    fn new() -> Self {
        Self {
            view: GitView::new(),
        }
    }

    async fn read_session_evidence(&self, ctx: &PluginContext) -> Option<SessionEvidence> {
        let reply = ctx
            .call_service("cadre.history", "session.events", json!({}))
            .await
            .ok()?;
        if reply.value.get("available").and_then(Value::as_bool) != Some(true) {
            return None;
        }
        let complete = reply
            .value
            .get("complete")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let events: Vec<SessionHistoryEvent> =
            serde_json::from_value(reply.value.get("events")?.clone()).ok()?;
        let (shas, exhaustive) = committed_shas(&events);
        Some(SessionEvidence {
            shas,
            complete: complete && exhaustive,
        })
    }
}

fn validate_status_root(workspace: &str, requested: Option<&str>) -> Result<String, PluginError> {
    let Some(req_root) = requested.filter(|s| !s.is_empty()) else {
        return Ok(workspace.to_owned());
    };
    let ws_canon = std::fs::canonicalize(Path::new(workspace))
        .map_err(|err| PluginError::new("INVALID_WORKSPACE", err.to_string()))?;
    let req_canon = std::fs::canonicalize(Path::new(req_root))
        .map_err(|err| PluginError::new("INVALID_PARAMS", err.to_string()))?;
    if !req_canon.starts_with(&ws_canon) {
        return Err(PluginError::new(
            "FORBIDDEN",
            "requested fileStatus root escapes authorized workspace",
        ));
    }
    Ok(req_canon.to_string_lossy().into_owned())
}

#[async_trait]
impl NativePlugin for GitPanelPlugin {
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
        ctx: &PluginContext,
        req: CallRequest,
    ) -> Result<CallResponse, PluginError> {
        match req.method.as_str() {
            "fileStatus" => {
                let ignored = req
                    .params
                    .get("ignored")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let root = validate_status_root(
                    &req.workspace,
                    req.params.get("root").and_then(Value::as_str),
                )?;
                let value = file_status::file_status(&root, ignored).await;
                Ok(CallResponse::json(value))
            }
            "summary" => {
                let cmd: VcsSummaryCmd = serde_json::from_value(req.params).map_err(|err| {
                    PluginError::new(
                        "INVALID_PARAMS",
                        format!("invalid vcs.summary params: {err}"),
                    )
                })?;
                let evidence = if req.caller.session_id.is_some() {
                    self.read_session_evidence(ctx).await
                } else {
                    None
                };
                let cwd = (!req.workspace.is_empty()).then_some(req.workspace);
                let result = self.view.summary_for_session(&cmd, cwd, evidence).await;
                let value = serde_json::to_value(result)
                    .map_err(|err| PluginError::new("SERIALIZE_ERROR", err.to_string()))?;
                Ok(CallResponse::json(value))
            }
            "diff" => {
                let cmd: VcsDiffCmd = serde_json::from_value(req.params).map_err(|err| {
                    PluginError::new("INVALID_PARAMS", format!("invalid vcs.diff params: {err}"))
                })?;
                let cwd = (!req.workspace.is_empty()).then_some(req.workspace);
                let result = self.view.diff(&cmd, cwd).await;
                let value = serde_json::to_value(result)
                    .map_err(|err| PluginError::new("SERIALIZE_ERROR", err.to_string()))?;
                Ok(CallResponse::json(value))
            }
            "remote" => {
                let cmd: VcsRemoteCmd = serde_json::from_value(req.params).map_err(|err| {
                    PluginError::new(
                        "INVALID_PARAMS",
                        format!("invalid vcs.remote params: {err}"),
                    )
                })?;
                let is_owner = req.caller.role.as_deref() == Some("owner");
                let result = if !is_owner {
                    git_view::remote_owner_only(&cmd)
                } else {
                    let cwd = (!req.workspace.is_empty()).then_some(req.workspace);
                    self.view.remote(&cmd, cwd).await
                };
                let value = serde_json::to_value(result)
                    .map_err(|err| PluginError::new("SERIALIZE_ERROR", err.to_string()))?;
                Ok(CallResponse::json(value))
            }
            other => Err(PluginError::new(
                "UNKNOWN_METHOD",
                format!("cadre.git-panel has no method `{other}`"),
            )),
        }
    }
}

#[tokio::main]
async fn main() {
    if let Err(err) = serve(GitPanelPlugin::new()).await {
        eprintln!("cadre-plugin-git-panel exited with error: {err}");
        std::process::exit(1);
    }
}
