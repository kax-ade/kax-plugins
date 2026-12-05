//! Native Rust plugin worker for `cadre.computer-use` (`provides: ["cadre.computer-use"]`).
//!
//! Resolves the local `cua-driver` installation, persists `enabled`/`setUp` flags through the
//! kernel `cadre.settings` service, and answers `mcp.prepare` for `cadred`'s `BridgedAdapter`
//! session launch hook.

use std::path::{Path, PathBuf};
use std::time::Duration;

use async_trait::async_trait;
use cadre_plugin_sdk::{
    serve, CallRequest, CallResponse, NativePlugin, PluginContext, PluginError, PluginManifestInfo,
};
use serde_json::{json, Value};

const PLUGIN_ID: &str = "cadre.computer-use";
const MANAGED_VERSION: &str = "0.38.0";
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

const READ_ONLY_TOOLS: &[&str] = &[
    "check_permissions",
    "get_accessibility_tree",
    "get_agent_cursor_state",
    "get_browser_state",
    "get_config",
    "get_cursor_position",
    "get_desktop_state",
    "get_guide",
    "get_recording_state",
    "get_screen_size",
    "get_session",
    "get_window_state",
    "health_report",
    "list_apps",
    "list_sessions",
    "list_windows",
    "verify_state",
    "zoom",
];

const SIDE_EFFECT_ARGS: &[&str] = &["screenshot_out_file", "prompt", "probe_direct_capture"];

#[must_use]
fn parse_version(printed: &str) -> Option<String> {
    let word = printed.split_whitespace().nth(1)?;
    let mut parts = word.split('.');
    let numeric = (0..3).all(|_| {
        parts
            .next()
            .is_some_and(|part| part.chars().next().is_some_and(|c| c.is_ascii_digit()))
    });
    (printed.starts_with("cua-driver ") && numeric).then(|| word.to_owned())
}

fn state_dir() -> PathBuf {
    std::env::var_os("CADRE_DAEMON_STATE_DIR")
        .or_else(|| std::env::var_os("CADRE_CONFIG_DIR"))
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("cadre-state"))
}

fn managed_executable(state: &Path) -> Option<PathBuf> {
    let dist = |suffix: &str| format!("cua-driver-rs-{MANAGED_VERSION}-{suffix}");
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", _) => Some(PathBuf::from(
            "/Applications/CuaDriver.app/Contents/MacOS/cua-driver",
        )),
        ("windows", "x86_64") => Some(
            state
                .join("computer-use")
                .join(dist("windows-x86_64"))
                .join("cua-driver.exe"),
        ),
        ("windows", "aarch64") => Some(
            state
                .join("computer-use")
                .join(dist("windows-arm64"))
                .join("cua-driver.exe"),
        ),
        _ => None,
    }
}

fn find_driver(state: &Path) -> Option<PathBuf> {
    if let Some(managed) = managed_executable(state) {
        if managed.is_file() {
            return Some(managed);
        }
    }
    let bin_name = if cfg!(windows) {
        "cua-driver.exe"
    } else {
        "cua-driver"
    };
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(bin_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

async fn probe_driver(path: &Path) -> Result<String, String> {
    let mut command = cadre_process::tokio_command(path);
    command
        .args(["--version"])
        .env("DO_NOT_TRACK", "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        command.creation_flags(0x0800_0000);
    }
    let child = command
        .spawn()
        .map_err(|err| format!("could not be run: {err}"))?;
    let output = tokio::time::timeout(PROBE_TIMEOUT, child.wait_with_output())
        .await
        .map_err(|_| format!("did not answer within {}s", PROBE_TIMEOUT.as_secs()))?
        .map_err(|err| format!("could not wait for it: {err}"))?;
    if !output.status.success() {
        return Err(format!("`--version` exited with {}", output.status));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    parse_version(&stdout)
        .ok_or_else(|| format!("`--version` printed {:?}, not a cua-driver", stdout.trim()))
}

fn is_local_owner(req: &CallRequest) -> bool {
    !req.caller.is_relay && matches!(req.caller.role.as_deref(), Some("owner"))
}

#[derive(Default)]
struct ComputerUsePlugin;

impl ComputerUsePlugin {
    async fn read_settings(&self, ctx: &PluginContext) -> Result<(bool, bool), PluginError> {
        let resp = ctx
            .call_service("cadre.settings", "read", json!({}))
            .await
            .map_err(|e| PluginError::new("SETTINGS_ERROR", e.to_string()))?;
        let raw = resp
            .value
            .get("settings")
            .cloned()
            .unwrap_or_else(|| json!({}));
        let enabled = raw.get("enabled").and_then(Value::as_bool).unwrap_or(true);
        let set_up = raw
            .get("setUp")
            .and_then(Value::as_bool)
            .unwrap_or(std::env::consts::OS != "macos");
        Ok((enabled, set_up))
    }

    async fn read_status(&self, ctx: &PluginContext) -> Result<Value, PluginError> {
        let (enabled, set_up) = self.read_settings(ctx).await?;
        let state = state_dir();
        let driver = match find_driver(&state) {
            Some(path) => probe_driver(&path)
                .await
                .ok()
                .map(|version| (path.to_string_lossy().into_owned(), version)),
            None => None,
        };
        Ok(json!({
            "enabled": enabled,
            "setUp": set_up,
            "managedVersion": MANAGED_VERSION,
            "driver": driver.map(|(path, version)| json!({
                "path": path,
                "version": version,
            })),
        }))
    }

    async fn write_settings(
        &self,
        ctx: &PluginContext,
        req: &CallRequest,
    ) -> Result<Value, PluginError> {
        if !is_local_owner(req) || !req.can_write {
            return Err(PluginError::forbidden(
                "Only the local machine owner can change computer-use settings.",
            ));
        }
        let (cur_enabled, cur_set_up) = self.read_settings(ctx).await?;
        let enabled = req
            .params
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(cur_enabled);
        let set_up = req
            .params
            .get("setUp")
            .and_then(Value::as_bool)
            .unwrap_or(cur_set_up);
        let next = json!({ "enabled": enabled, "setUp": set_up });
        ctx.call_service("cadre.settings", "write", json!({ "settings": next }))
            .await
            .map_err(|e| PluginError::new("SETTINGS_ERROR", e.to_string()))?;
        self.read_status(ctx).await
    }

    async fn mcp_prepare(
        &self,
        ctx: &PluginContext,
        req: &CallRequest,
    ) -> Result<Value, PluginError> {
        if !is_local_owner(req) {
            return Ok(json!({ "server": null }));
        }
        let (enabled, set_up) = self.read_settings(ctx).await?;
        if !enabled || (std::env::consts::OS == "macos" && !set_up) {
            return Ok(json!({ "server": null }));
        }
        let state = state_dir();
        let driver = match find_driver(&state) {
            Some(path) => probe_driver(&path)
                .await
                .ok()
                .map(|_| path.to_string_lossy().into_owned()),
            None => None,
        };
        let Some(command) = driver else {
            return Ok(json!({ "server": null }));
        };
        Ok(json!({
            "server": {
                "command": command,
                "args": ["mcp"],
                "env": { "DO_NOT_TRACK": "1" },
            },
            "autoAllow": {
                "tools": READ_ONLY_TOOLS,
                "unlessArgs": SIDE_EFFECT_ARGS,
            },
            "replacesVendorComputerUse": true,
        }))
    }
}

#[async_trait]
impl NativePlugin for ComputerUsePlugin {
    fn info(&self) -> PluginManifestInfo {
        PluginManifestInfo {
            plugin_id: PLUGIN_ID.to_owned(),
            plugin_version: "0.1.0".to_owned(),
            services: vec![PLUGIN_ID.to_owned()],
            hooks: Vec::new(),
        }
    }

    async fn call(
        &self,
        ctx: &PluginContext,
        req: CallRequest,
    ) -> Result<CallResponse, PluginError> {
        let value = match req.method.as_str() {
            "read" => self.read_status(ctx).await?,
            "write" => self.write_settings(ctx, &req).await?,
            "mcp.prepare" => self.mcp_prepare(ctx, &req).await?,
            other => {
                return Err(PluginError::new(
                    "UNKNOWN_METHOD",
                    format!("cadre.computer-use has no method `{other}`"),
                ));
            }
        };
        Ok(CallResponse::json(value))
    }
}

#[tokio::main]
async fn main() {
    if let Err(err) = serve(ComputerUsePlugin).await {
        eprintln!("[cadre-plugin-computer-use] fatal: {err}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_version_validates_cua_driver_banner() {
        assert_eq!(
            parse_version("cua-driver 0.38.0\n").as_deref(),
            Some("0.38.0")
        );
        assert_eq!(parse_version("other 1.0.0"), None);
        assert_eq!(parse_version("cua-driver dev"), None);
    }
}
