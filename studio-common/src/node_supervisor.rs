//! Lightweight IPC v1 supervisor for hybrid native plugins that delegate secondary methods to a
//! bundled `service/service.mjs` Node worker inside `CADRE_PLUGIN_PACKAGE_DIR`.

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use cadre_plugin_ipc::{read_frame, write_frame, Frame, ServiceRequest, ServiceResponse};
use cadre_plugin_sdk::PluginContext;
use serde_json::{json, Value};
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::sync::Mutex;

use crate::{filtered_service_env, StudioError, StudioResult};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

/// Locate the bundled Node helper script `<CADRE_PLUGIN_PACKAGE_DIR>/service/<rel_path>`.
pub fn package_service_entry(rel_path: &str) -> StudioResult<(PathBuf, PathBuf)> {
    let pkg_dir = std::env::var_os("CADRE_PLUGIN_PACKAGE_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| {
            StudioError::new(
                "SERVICE_MISSING",
                "CADRE_PLUGIN_PACKAGE_DIR is not set for this plugin worker.",
            )
        })?;
    let service_dir = pkg_dir.join("service");
    let entry = service_dir.join(rel_path);
    if !entry.is_file() {
        return Err(StudioError::new(
            "SERVICE_MISSING",
            format!("Bundled helper script is missing: {}", entry.display()),
        ));
    }
    Ok((service_dir, entry))
}

/// Ask the kernel `cadre.runtime` service for the resolved managed Node executable path.
pub async fn resolve_node_executable(ctx: &PluginContext) -> StudioResult<PathBuf> {
    if let Some(over) = std::env::var_os("CADRE_PLUGIN_NODE").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(over));
    }
    let reply = ctx
        .call_service("cadre.runtime", "node.resolve", json!({}))
        .await
        .map_err(|err| StudioError::new("NODE_UNAVAILABLE", err.to_string()))?;
    let path = reply
        .value
        .get("node")
        .and_then(|n| n.get("path"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            StudioError::new(
                "NODE_UNAVAILABLE",
                "No managed Node.js runtime is configured on this machine.",
            )
        })?;
    Ok(PathBuf::from(path))
}

struct LiveChild {
    child: Child,
    stdin: ChildStdin,
    stdout: ChildStdout,
}

impl Drop for LiveChild {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
    }
}

/// Reply returned by a supervised bundled Node service child.
#[derive(Clone, Debug)]
pub struct NodeServiceReply {
    pub value: Value,
    pub blob: Vec<u8>,
    pub epoch: u64,
}

/// Serialized IPC v1 supervisor for one bundled Node `service/service.mjs` helper.
pub struct NodeServiceSupervisor {
    entry_rel: String,
    next_id: AtomicU64,
    epoch: AtomicU64,
    live: Mutex<Option<LiveChild>>,
}

impl NodeServiceSupervisor {
    #[must_use]
    pub fn new(entry_rel: impl Into<String>) -> Self {
        Self {
            entry_rel: entry_rel.into(),
            next_id: AtomicU64::new(1),
            epoch: AtomicU64::new(0),
            live: Mutex::new(None),
        }
    }

    #[must_use]
    pub fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }

    pub async fn stop(&self) {
        let mut guard = self.live.lock().await;
        if let Some(mut live) = guard.take() {
            let _ = live.child.start_kill();
            let _ = tokio::time::timeout(Duration::from_secs(2), live.child.wait()).await;
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn call(
        &self,
        ctx: &PluginContext,
        op: &str,
        workspace: &str,
        can_write: bool,
        body: Value,
        blob: Vec<u8>,
        secret: Option<String>,
    ) -> StudioResult<NodeServiceReply> {
        let mut guard = self.live.lock().await;
        if guard
            .as_mut()
            .is_some_and(|live| live.child.try_wait().ok().flatten().is_some())
        {
            guard.take();
        }
        if guard.is_none() {
            let node = resolve_node_executable(ctx).await?;
            let (service_dir, entry) = package_service_entry(&self.entry_rel)?;
            let mut cmd = cadre_process::tokio_command(&node);
            cmd.arg(&entry)
                .current_dir(&service_dir)
                .env_clear()
                .envs(filtered_service_env(std::env::vars()))
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::inherit())
                .kill_on_drop(true);
            let mut child = cmd.spawn().map_err(|err| {
                StudioError::new(
                    "SERVICE_SPAWN_FAILED",
                    format!("Failed to start Node helper {}: {err}", entry.display()),
                )
            })?;
            let stdin = child
                .stdin
                .take()
                .ok_or_else(|| StudioError::new("SERVICE_SPAWN_FAILED", "missing stdin"))?;
            let stdout = child
                .stdout
                .take()
                .ok_or_else(|| StudioError::new("SERVICE_SPAWN_FAILED", "missing stdout"))?;
            *guard = Some(LiveChild {
                child,
                stdin,
                stdout,
            });
            self.epoch.fetch_add(1, Ordering::AcqRel);
        }

        let current_epoch = self.epoch.load(Ordering::Acquire);
        let live = guard.as_mut().expect("child just spawned");
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let req = ServiceRequest {
            id,
            activity_protocol: None,
            op: op.to_owned(),
            workspace: workspace.to_owned(),
            can_write,
            body,
            secret,
        };
        let json = serde_json::to_vec(&req)
            .map_err(|err| StudioError::new("SERIALIZE_ERROR", err.to_string()))?;
        let frame = Frame { json, blob };
        if let Err(err) = write_frame(&mut live.stdin, &frame).await {
            guard.take();
            return Err(StudioError::recoverable(
                "SERVICE_IO",
                format!("Failed writing to Node helper: {err}"),
            ));
        }

        let reply_frame =
            match tokio::time::timeout(REQUEST_TIMEOUT, read_frame(&mut live.stdout)).await {
                Ok(Ok(Some(frame))) => frame,
                Ok(Ok(None)) => {
                    guard.take();
                    return Err(StudioError::recoverable(
                        "SERVICE_EXITED",
                        "Node helper exited before answering.",
                    ));
                }
                Ok(Err(err)) => {
                    guard.take();
                    return Err(StudioError::recoverable(
                        "SERVICE_IO",
                        format!("Failed reading Node helper frame: {err}"),
                    ));
                }
                Err(_) => {
                    guard.take();
                    return Err(StudioError::recoverable(
                        "SERVICE_TIMEOUT",
                        "Node helper timed out answering the request.",
                    ));
                }
            };

        let resp: ServiceResponse = serde_json::from_slice(&reply_frame.json).map_err(|err| {
            guard.take();
            StudioError::recoverable(
                "SERVICE_PROTOCOL",
                format!("Malformed Node helper reply: {err}"),
            )
        })?;
        if resp.id != id {
            guard.take();
            return Err(StudioError::recoverable(
                "SERVICE_PROTOCOL",
                "Node helper replied with mismatched request id.",
            ));
        }
        if let Some(err) = resp.err {
            return Err(StudioError {
                code: err.code,
                message: err.message,
                recoverable: err.recoverable,
                denial: err.denial,
            });
        }
        Ok(NodeServiceReply {
            value: resp.ok.map(|ok| ok.value).unwrap_or(Value::Null),
            blob: reply_frame.blob,
            epoch: current_epoch,
        })
    }
}
